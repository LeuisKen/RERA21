//! A flame shot owns one emitter. The emitter and its children share a visit
//! in the projectile pass, even after the shooter loses its target.
use super::{
    Ballistics, Battle, BlastSite, Flight, GunMount, Order, Projectiles, TARGETS_ALL, guidance,
    scatter, sonic,
};
use crate::battle::{SyncStamp, WarheadEffects};
use alloc::{collections::BTreeMap, string::String, vec::Vec};

#[derive(Clone, Debug, Default)]
pub struct FireProfile {
    pub image: String,
    pub config: FireConfig,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FireConfig {
    pub lifetime: i32,
    pub spawn_frames: i32,
    pub velocity_q16: i32,
    pub deacc_q16: i32,
    pub max_ec: i32,
    pub max_dc: i16,
    pub damage: i32,
    pub verses: [i32; 11],
    pub spread_256: u16,
    pub edge_1000: u16,
    pub effects: WarheadEffects,
    pub wood: bool,
    pub start_state: u8,
    pub end_state: u8,
    pub advance: u8,
    pub normalized: bool,
    pub delete_on_limit: bool,
    pub final_damage_state: u8,
    pub translucency: u8,
    pub fade25: u8,
    pub fade50: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FireParticleSample<'a> {
    pub image: &'a str,
    /// World leptons relative to the centre of the first cell.
    pub position: [i32; 3],
    /// Absolute frame, with the directional strip already applied.
    pub frame: usize,
    pub translucency: u8,
}

#[derive(Default)]
pub(super) struct Streams {
    profiles: Vec<FireProfile>,
    active: Vec<Stream>,
    links: BTreeMap<u32, u64>,
    next_child: u32,
}

#[derive(Default)]
struct Stream {
    id: u64,
    profile: usize,
    owner: u32,
    host: u32,
    target: u32,
    mount: GunMount,
    origin: [i32; 3],
    aim: [i32; 3],
    remaining: i32,
    done: bool,
    children: Vec<Particle>,
}

struct Particle {
    id: u32,
    position: [i32; 3],
    direction: [i32; 3],
    speed: i32,
    remaining: u16,
    damage_left: i16,
    strip: u8,
    state: u8,
    advance: u8,
    translucency: u8,
}

#[derive(Default)]
pub(super) struct Pass {
    read: usize,
    write: usize,
}

impl Pass {
    pub(super) fn owns(&self, streams: &Streams, id: u64) -> bool {
        streams.active.get(self.read).is_some_and(|s| s.id == id)
    }

    pub(super) fn visit(&mut self, battle: &mut Battle, held: bool) -> bool {
        let mut stream = core::mem::take(&mut battle.projectiles.fire.active[self.read]);
        self.read += 1;
        if !held {
            stream.visit(battle);
        }
        if stream.done && stream.children.is_empty() {
            if stream.linked(&battle.projectiles) {
                battle.projectiles.release_fire_link(stream.owner);
            }
            return true;
        }
        battle.projectiles.fire.active[self.write] = stream;
        self.write += 1;
        false
    }

    pub(super) fn finish(self, streams: &mut Streams) {
        debug_assert_eq!(self.read, streams.active.len());
        streams.active.truncate(self.write);
    }
}

impl Projectiles {
    pub(in crate::battle) fn fire_linked(&self, owner: u32) -> bool {
        self.fire.links.contains_key(&owner)
    }

    pub(in crate::battle) fn release_fire_link(&mut self, owner: u32) {
        self.fire.links.remove(&owner);
    }
}

impl Battle {
    pub fn set_fire_profiles(&mut self, profiles: &[FireProfile]) {
        self.projectiles.fire.profiles = profiles.to_vec();
    }

    pub fn fire_particles(&self) -> impl Iterator<Item = FireParticleSample<'_>> + '_ {
        let streams = &self.projectiles.fire;
        streams.active.iter().flat_map(move |stream| {
            let profile = streams.profiles.get(stream.profile);
            stream.children.iter().filter_map(move |p| {
                let profile = profile?;
                Some(FireParticleSample {
                    image: &profile.image,
                    position: p.position,
                    frame: usize::from(p.strip) * usize::from(profile.config.end_state)
                        + usize::from(p.state),
                    translucency: p.translucency,
                })
            })
        })
    }

    /// An attached system keeps its own weapon rearming. Trying the
    /// other weapon during the burn instead drops the incompatible target.
    pub(in crate::battle) fn stream_blocks_weapon(&mut self, ai: usize, slot: u8) -> bool {
        let owner = self.units[ai].id;
        let gun = &self.agents[ai].ballistics[usize::from(slot)];
        if !self.projectiles.fire_linked(owner) {
            return gun.fire_profile != 0 && matches!(self.agents[ai].order, Order::Move { .. });
        }
        if gun.fire_profile == 0 {
            self.projectiles.release_fire_link(owner);
            self.release_weapon_contact(ai);
        }
        true
    }

    pub(super) fn stream_aim(&self, ti: Option<usize>, cell: (i32, i32)) -> [i32; 3] {
        if let Some(ti) = ti
            && self.units[ti].kind == crate::battle::KIND_BASE
        {
            self.object_center_256(ti)
        } else {
            self.missile_target(ti, cell.0, cell.1)
        }
    }

    pub(super) fn emit_fire_stream(
        &mut self,
        ai: usize,
        shot: &Flight,
        gun: Ballistics,
        origin: [i32; 3],
        aim: [i32; 3],
    ) {
        let profile = (gun.fire_profile - 1) as usize;
        let Some(cfg) = self
            .projectiles
            .fire
            .profiles
            .get(profile)
            .map(|p| p.config)
        else {
            return;
        };
        if cfg.max_ec == 0 {
            return;
        }
        let id = self.queue_animation(u32::MAX);
        let fire = &mut self.projectiles.fire;
        fire.links.insert(shot.from_id, id);
        fire.active.push(Stream {
            id,
            profile,
            owner: shot.from_id,
            host: self.units[ai].id,
            target: shot.to_id,
            mount: gun.mount,
            origin,
            aim,
            remaining: cfg.lifetime,
            ..Stream::default()
        });
    }

    pub(in crate::battle) fn stamp_fire_particles(&self, stamp: &mut SyncStamp) {
        let fire = &self.projectiles.fire;
        if fire.active.is_empty() && fire.next_child == 0 {
            return;
        }
        stamp.word(fire.next_child);
        stamp.word(fire.active.len() as u32);
        if fire.active.is_empty() {
            return;
        }
        // Absolute animation ids do not matter, but a removed predecessor
        // can defer the next emitter, changing both damage and random draws.
        let mut active = fire.active.iter().peekable();
        stamp.word(self.projectiles.animations.len() as u32);
        for fx in &self.projectiles.animations {
            fx.stamp_timing(stamp);
            let Some(stream) = active.next_if(|s| s.id == fx.id) else {
                stamp.word(0);
                continue;
            };
            stamp.word(stream.profile as u32 + 1);
            stamp.word(stream.owner);
            stamp.word(stream.host);
            // The outstanding turn can change the next emission even when
            // both peers agree on the current muzzle and target coordinates.
            if let Some(ui) = self.index_of(stream.host) {
                self.stamp_stream_mount(ui, stamp);
            }
            stamp.word(stream.target);
            stamp.word(stream.linked(&self.projectiles).into());
            stamp.word(stream.remaining as u32);
            stamp.word(stream.done.into());
            for &v in stream.origin.iter().chain(&stream.aim) {
                stamp.word(v as u32);
            }
            for v in stream
                .mount
                .flh
                .into_iter()
                .chain([stream.mount.pivot])
                .chain(stream.mount.turret_xy)
            {
                stamp.word(v as u32);
            }
            stamp.word(stream.mount.hull_fixed.into());
            stamp.word(stream.mount.building.into());
            stamp.word(stream.mount.voxel.into());
            stamp.word(stream.children.len() as u32);
            for p in &stream.children {
                stamp.word(p.id);
                stamp.word(p.speed as u32);
                stamp.word(u32::from(p.remaining) | (u32::from(p.damage_left as u16) << 16));
                stamp.word(u32::from(p.state) | (u32::from(p.advance) << 8));
                for &v in p.direction.iter().chain(&p.position) {
                    stamp.word(v as u32);
                }
            }
        }
        debug_assert!(active.next().is_none());
    }
}

impl Stream {
    fn linked(&self, projectiles: &Projectiles) -> bool {
        projectiles.fire.links.get(&self.owner) == Some(&self.id)
    }

    fn visit(&mut self, battle: &mut Battle) {
        let Some(cfg) = battle
            .projectiles
            .fire
            .profiles
            .get(self.profile)
            .map(|p| p.config)
        else {
            self.done = true;
            self.children.clear();
            return;
        };
        for p in self.children.iter_mut().rev() {
            if !p.visit(battle, &cfg, self.host) {
                p.remaining = 0;
            }
        }
        self.children.retain(|p| p.remaining != 0);
        if !self.linked(&battle.projectiles) {
            self.done = true;
            return;
        }
        let Some(sweeping) = self.track(battle) else {
            battle.projectiles.release_fire_link(self.owner);
            self.done = true;
            return;
        };
        if self.done {
            return;
        }
        let frame = battle.tick as i32;
        if frame.checked_rem(cfg.spawn_frames) == Some(0) || (sweeping && frame % 3 == 0) {
            self.spawn(battle, &cfg);
        }
        self.remaining = self.remaining.wrapping_sub(1);
        self.done = self.remaining == 0;
    }

    fn track(&mut self, battle: &Battle) -> Option<bool> {
        let ai = battle.index_of(self.host)?;
        let host = battle.units[ai];
        if self.owner != self.host
            && !battle
                .transport
                .open_rider(self.owner)
                .is_some_and(|(_, id, _)| id == self.host)
        {
            return None;
        }
        if host.hp <= 0 || matches!(battle.agents[ai].order, Order::Move { .. }) {
            return None;
        }
        let destination = match battle.weapon_order(ai) {
            Order::Attack { target } | Order::Guard { target } => {
                let ti = battle.index_of(target)?;
                if battle.units[ti].hp <= 0 {
                    return None;
                }
                if target != self.target {
                    let victim = battle.units[ti];
                    let cells = (host.x - victim.x).abs().max((host.y - victim.y).abs());
                    if !battle.in_attack_range(ai, ti, cells) {
                        return None;
                    }
                    self.target = target;
                }
                battle.stream_aim(Some(ti), (0, 0))
            }
            Order::AttackGround { x, y, .. } => {
                if !battle.in_ground_range(ai, x, y) {
                    return None;
                }
                self.target = 0;
                battle.ground_aim_point(x, y)
            }
            _ if self.owner != self.host => {
                let ti = battle.index_of(self.target)?;
                if battle.units[ti].hp <= 0 {
                    return None;
                }
                battle.stream_aim(Some(ti), (0, 0))
            }
            _ => return None,
        };
        // Released particles keep their headings. A rotating body sweeps
        // the remaining stream at the current range instead of homing it.
        let Some(yaw) = battle.stream_sweep_yaw(ai) else {
            return Some(false);
        };
        let source = battle.missile_target(Some(ai), 0, 0);
        let length = guidance::length(core::array::from_fn(|i| {
            i64::from(destination[i]) - i64::from(source[i])
        }));
        let (dx, dy) = crate::battle::turret::flight_vector(yaw, length as i32);
        self.aim = [source[0] + dx, source[1] + dy, source[2]];
        let socket = if self.mount.building && battle.agents[ai].turret.is_none() {
            battle.fixed_socket_yaw(ai, destination)
        } else {
            yaw
        };
        self.origin = battle.shell_origin(ai, self.mount, socket, yaw);
        Some(true)
    }

    fn spawn(&mut self, battle: &mut Battle, cfg: &FireConfig) {
        let mut origin = self.origin;
        origin[2] = origin[2].saturating_add(1);
        let aim = deflected(self.origin, self.aim, battle.tick);
        let roll = (battle.scenario_rng.next_u32() as i32).unsigned_abs();
        let remaining = cfg
            .max_ec
            .wrapping_add((roll % cfg.max_ec.unsigned_abs()) as i32) as u16;
        let id = &mut battle.projectiles.fire.next_child;
        *id = id.wrapping_add(1);
        let mut p = Particle::new(*id, cfg, remaining, origin, aim);
        p.position[2] = p.position[2].max(battle.shell_floor(origin));
        // A small tail shuffle controls both painter order and the sequence
        // of random draws in the next reverse simulation walk.
        let draw = (battle.scenario_rng.next_u32() as i32).unsigned_abs();
        let back = draw as usize % (self.children.len() + 1).min(4);
        self.children.insert(self.children.len() - back, p);
    }
}

// Unit vector in Q20, velocity and deceleration in Q16 leptons per visit.
// The signed jitter is applied before truncation to an integer world step.
const UNIT: i64 = 1 << 20;
fn step(direction: i32, speed: i32, percent: i32) -> i32 {
    (i64::from(direction) * i64::from(speed) * i64::from(percent) / (UNIT * 65_536 * 100)) as i32
}

fn octant(dx: i64, dy: i64) -> usize {
    // The boundary planes are at multiples of 45 degrees plus 22.5 degrees.
    let (sin, cos) = guidance::phase_wave(512);
    if dx == 0 || dx.abs() * cos <= dy.abs() * sin {
        if dy < 0 { 0 } else { 4 }
    } else if dy.abs() * cos < dx.abs() * sin {
        if dx > 0 { 2 } else { 6 }
    } else {
        match (dx > 0, dy > 0) {
            (true, false) => 1,
            (true, true) => 3,
            (false, true) => 5,
            (false, false) => 7,
        }
    }
}

fn projected([x, y, z]: [i32; 3]) -> (i64, i64) {
    let x = i64::from(x) + 128;
    let y = i64::from(y) + 128;
    let height = (i64::from(z) * 143_503_601 + 500_000_000) / 1_000_000_000 + i64::from(z >= 728);
    ((x - y) * 30 / 256, (x + y) * 15 / 256 - height)
}

fn deflected(origin: [i32; 3], mut aim: [i32; 3], tick: u32) -> [i32; 3] {
    let delta = core::array::from_fn(|i| i64::from(aim[i]) - i64::from(origin[i]));
    // One eighth radian per scenario step, sampled in half bins. The
    // displacement repeats with the shared 500-entry wave cycle.
    let phase = (i64::from(tick % 500) * 325_949_323 / 1_000_000) as i32;
    let (sin, _) = guidance::half_bin_wave(phase);
    let scale = if guidance::length(delta) < 200 { 3 } else { 1 };
    let step = ((sin * 1200 + 49 * guidance::SCALE) / (100 * guidance::SCALE)) as i32 * 4 / scale;
    let octant = octant(delta[0], delta[1]);
    let (dx, dy) = [
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
    ][octant];
    aim[0] = aim[0].saturating_add(dx * step);
    aim[1] = aim[1].saturating_add(dy * step);
    aim
}

impl Particle {
    fn new(id: u32, cfg: &FireConfig, remaining: u16, origin: [i32; 3], aim: [i32; 3]) -> Self {
        let delta: [i64; 3] = core::array::from_fn(|i| i64::from(aim[i]) - i64::from(origin[i]));
        let squared = delta
            .iter()
            .map(|&v| i128::from(v).pow(2) as u128)
            .sum::<u128>();
        let length_q16 = (squared << 32).isqrt().max(1) as i64;
        let direction = delta.map(|v| (v * UNIT * 65_536 / length_q16) as i32);
        let (sx, sy) = projected(origin);
        let (tx, ty) = projected(aim);
        let strip = (octant(tx - sx, ty - sy) & 3) as u8;
        let advance = if cfg.normalized {
            // Count visits using the truncated nominal per-axis steps. Only
            // horizontal motion affects the progress of the flame artwork.
            let ticks = (0..2)
                .filter_map(|i| {
                    let v = i64::from(step(direction[i], cfg.velocity_q16, 100)).abs();
                    delta[i].abs().checked_div(v)
                })
                .min()
                .unwrap_or(9999);
            let span = i64::from(cfg.final_damage_state as i8) + 1;
            ticks.checked_div(span).map_or(0, |n| (1 + n) as u8)
        } else {
            cfg.advance
        };
        Particle {
            id,
            position: origin,
            direction,
            speed: cfg.velocity_q16,
            remaining,
            damage_left: cfg.max_dc,
            strip,
            state: cfg.start_state,
            advance,
            translucency: cfg.translucency,
        }
    }

    fn visit(&mut self, battle: &mut Battle, cfg: &FireConfig, owner: u32) -> bool {
        if self.speed <= 0 {
            return false;
        }
        let jitter = 90 + (battle.scenario_rng.next_u32() as i32 % 10) * 2;
        let delta = self.direction.map(|v| step(v, self.speed, jitter));
        if (self.state as i8) < cfg.end_state as i8 {
            let age = (self.id as i32)
                .wrapping_add(cfg.max_ec)
                .wrapping_sub(i32::from(self.remaining));
            let interval = i32::from(self.advance as i8) + (self.id & 1) as i32;
            if age.checked_rem(interval) == Some(0) {
                self.state = self.state.wrapping_add(1);
                if self.state == cfg.fade25 {
                    self.translucency = 25;
                }
                if self.state == cfg.fade50 {
                    self.translucency = 50;
                }
                if self.state == cfg.end_state && cfg.delete_on_limit {
                    return false;
                }
            }
        }
        self.speed = self.speed.saturating_sub(cfg.deacc_q16);
        self.damage_left = self.damage_left.wrapping_sub(1);
        if self.damage_left == 0
            && cfg.damage != 0
            && (self.state as i8) <= cfg.final_damage_state as i8
        {
            self.damage_left = cfg.max_dc;
            battle.burn_cell(self.position, owner, cfg);
        }
        self.remaining = self.remaining.wrapping_sub(1);
        if self.remaining == 0 {
            return false;
        }
        if self.speed > 0 {
            let old = self.position;
            self.position = core::array::from_fn(|i| old[i].saturating_add(delta[i]));
            if battle.shell_floor(self.position) > battle.shell_floor(old) {
                return false;
            }
        }
        true
    }
}

impl Battle {
    /// Contact tests the occupied cell before movement, not the target of
    /// the initial shot. The particle supplies its own warhead and has no
    /// retaliatory attacker. Its owner is exempt, but other allies are not.
    fn burn_cell(&mut self, point: [i32; 3], owner: u32, cfg: &FireConfig) {
        let (x, y) = sonic::surface_cell(point);
        if !self.in_bounds(x, y) {
            return;
        }
        let upper = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .is_some_and(|c| c.is_high_bridge() && point[2] >= c.surface_z(true, 0, 0));
        let site = BlastSite {
            x,
            y,
            point: None,
            upper,
            radius: 0,
            raised: false,
            wave: true,
        };
        let hit = Flight {
            damage: cfg.damage,
            targets: TARGETS_ALL,
            affects_allies: true,
            verses: cfg.verses,
            spread_256: cfg.spread_256,
            edge_1000: cfg.edge_1000,
            infantry_death: cfg.effects.infantry_death,
            contact_point: Some(point),
            ..Flight::default()
        };
        let first = self.projectiles.candidates.len();
        // A moving hull or infantry subslot can reserve the next cell.
        // Surface collection rejects adjacent bodies and the other deck.
        for cy in y - 1..=y + 1 {
            for cx in x - 1..=x + 1 {
                if let Some(ci) = self.cell_index(cx, cy) {
                    self.collect_surface_occupants(&hit, site, (cx, cy), ci);
                }
            }
        }
        self.projectiles.candidates[first..].sort_unstable();
        let mut end = first;
        for i in first..self.projectiles.candidates.len() {
            let mut row = self.projectiles.candidates[i];
            if row.id == owner || (end > first && self.projectiles.candidates[end - 1].id == row.id)
            {
                continue;
            }
            let Some(ui) = self.index_of(row.id) else {
                continue;
            };
            if cfg.effects.poison && self.status_immune_poison(row.id) {
                continue;
            }
            row.distance = scatter::distance(point, self.surface_position_at(ui).0) / 10;
            self.projectiles.candidates[end] = row;
            end += 1;
        }
        if first != end {
            self.damage_receivers_with_credit(&hit, &mut (first..end), cfg.effects, None, None);
        }
        self.projectiles.candidates.truncate(first);
        if !upper
            && cfg.wood
            && let Some(piece) = self.terrain_grid().and_then(|g| g.object_at(x, y))
            && !piece.immune
        {
            let distance = scatter::distance(point, self.missile_target(None, x, y)) / 10;
            let verse = cfg.verses[usize::from(piece.armor.min(10))];
            let damage =
                scatter::damage(cfg.damage, distance, cfg.spread_256, cfg.edge_1000, verse);
            if damage > 0
                && let Some(grid) = self.ground_path.terrain.as_mut()
                && grid.hurt_object(x, y, damage)
            {
                self.invalidate_path_caches();
            }
        }
    }
}
