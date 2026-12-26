//! Phase is measured in simulation visits. The moving refractive band is
//! narrower than the set of cells receiving sustained weapon damage.
use super::super::WarheadEffects;
use super::{Battle, BlastSite, Flight, Order, Projectiles, arc, guidance};

const BAND: u8 = 2;
// Weapon range gates launch. A live channel breaks beyond six tile
// diagonals, measured in full 3-D after truncating the distance.
const TRACKING_LIMIT_SQ: i64 = 2 * (6 * 256) * (6 * 256);
const LEVEL: i32 = super::super::LEVEL_HEIGHT as i32;

/// Current segment in world coordinates, with both ends in twentieths.
#[derive(Clone, Copy, Default)]
pub struct SonicSpan {
    pub origin: [i32; 3],
    pub target: [i32; 3],
    pub front: u8,
    pub tail: u8,
    pub age: u8,
}

impl SonicSpan {
    pub const STEPS: u8 = 20;
}

#[derive(Default)]
pub(super) struct Wave {
    id: u64,
    round: Flight,
    span: SonicSpan,
    visible: SonicSpan,
    released: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Companion {
    id: u64,
    body: arc::Shell,
    aim: (i32, i32),
    foundation: Option<u32>,
}

impl Companion {
    fn visit(&mut self, battle: &Battle) -> bool {
        let grid = battle.terrain_grid();
        let deck = self.body.cross_deck(grid);
        let at = self.body.position;
        let (x, y) = surface_cell(at);
        let floor = grid
            .and_then(|g| g.get(x, y))
            .map_or(0, |c| c.surface_z(false, at[0] - x * 256, at[1] - y * 256));
        let clearance = at[2] - floor;
        if deck.is_some() || clearance <= -4 * LEVEL {
            return true;
        }
        let foundation = self
            .foundation
            .and_then(|id| battle.index_of(id))
            .filter(|&i| battle.units[i].hp > 0);
        clearance < 2 * LEVEL && battle.shell_reached_aim((x, y), self.aim, foundation)
    }
}

/// Sparse companion rounds and waves share the same ordered visits as
/// normal projectiles and effects. Removal advances the shared cursor,
/// including when a different object was inserted before this pair.
#[derive(Default)]
pub(super) struct Pass {
    read_round: usize,
    write_round: usize,
    read_wave: usize,
    write_wave: usize,
}

impl Pass {
    pub(super) fn owns(&self, shots: &Projectiles, id: u64) -> bool {
        shots
            .wave_rounds
            .get(self.read_round)
            .is_some_and(|r| r.id == id)
            || shots.waves.get(self.read_wave).is_some_and(|w| w.id == id)
    }

    pub(super) fn visit(&mut self, battle: &mut Battle, id: u64, held: bool) -> bool {
        if let Some(mut round) = battle.projectiles.wave_rounds.get(self.read_round).copied()
            && round.id == id
        {
            self.read_round += 1;
            if !held && round.visit(battle) {
                return true;
            }
            battle.projectiles.wave_rounds[self.write_round] = round;
            self.write_round += 1;
        } else {
            let mut wave = core::mem::take(&mut battle.projectiles.waves[self.read_wave]);
            self.read_wave += 1;
            debug_assert_eq!(wave.id, id);
            // Present the segment at the start of this interval. A held
            // object has identical start and end phases.
            wave.visible = wave.span;
            if !held && !battle.visit_wave(&mut wave) {
                return true;
            }
            battle.projectiles.waves[self.write_wave] = wave;
            self.write_wave += 1;
        }
        false
    }

    pub(super) fn finish(self, shots: &mut Projectiles) {
        debug_assert_eq!(self.read_round, shots.wave_rounds.len());
        debug_assert_eq!(self.read_wave, shots.waves.len());
        shots.wave_rounds.truncate(self.write_round);
        shots.waves.truncate(self.write_wave);
    }
}

pub(super) fn surface_cell([x, y, _]: [i32; 3]) -> (i32, i32) {
    ((x + 128).div_euclid(256), (y + 128).div_euclid(256))
}

impl Battle {
    pub(in crate::battle) fn stamp_sonic(&self, stamp: &mut crate::battle::SyncStamp) {
        let shots = &self.projectiles;
        stamp.word(shots.waves.len() as u32);
        stamp.word(shots.wave_rounds.len() as u32);
        if shots.waves.is_empty() && shots.wave_rounds.is_empty() {
            return;
        }
        // A predecessor expiring can hold the next visit. Record the merged
        // sequence without hashing absolute animation ids or a rendered pose.
        let mut waves = shots.waves.iter().peekable();
        let mut bodies = shots.wave_rounds.iter().peekable();
        stamp.word(shots.animations.len() as u32);
        for fx in &shots.animations {
            fx.stamp_timing(stamp);
            if let Some(body) = bodies.next_if(|b| b.id == fx.id) {
                stamp.word(1);
                stamp.point(body.aim);
                stamp.word(body.foundation.unwrap_or(0));
                for &v in body.body.position.iter().chain(&body.body.step) {
                    stamp.word(v as u32);
                }
            } else if let Some(wave) = waves.next_if(|w| w.id == fx.id) {
                stamp.word(2);
                let round = &wave.round;
                stamp.word(round.from_id);
                stamp.word(round.to_id);
                if round.to_id == 0 {
                    stamp.point((round.aim_x, round.aim_y));
                }
                stamp.word(round.firer_side.into());
                stamp.word(round.slot.into());
                stamp.word(round.targets.into());
                stamp.word(round.affects_allies.into());
                stamp.word(round.damage as u32);
                for v in round.verses {
                    stamp.word(v as u32);
                }
                stamp.word(wave.released.into());
                stamp.word(wave.span.front.into());
                stamp.word(wave.span.tail.into());
                stamp.word(wave.span.age.into());
                for &v in wave.span.origin.iter().chain(&wave.span.target) {
                    stamp.word(v as u32);
                }
            } else {
                stamp.word(0);
            }
        }
        debug_assert!(waves.next().is_none() && bodies.next().is_none());
    }

    pub fn sonic_waves(&self) -> impl Iterator<Item = (u32, u32, SonicSpan)> + '_ {
        self.projectiles
            .waves
            .iter()
            .map(|w| (w.round.from_id, w.round.to_id, w.visible))
    }

    pub fn sonic_rescue(&self, id: u32, target: u32) -> bool {
        if !self.parasite_attached(target) {
            return false;
        }
        let (Some(i), Some(t)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        self.allied(self.units[i].side, self.units[t].side)
            && self.select_engage_weapon(i, t).is_some_and(|(slot, _)| {
                self.agents[i].ballistics[usize::from(slot)]
                    .sonic_damage
                    .is_some()
                    && self.warhead_effects(id, slot).sonic
            })
    }

    fn wave_point(&self, i: usize) -> [i32; 3] {
        let mut position = self.object_center_256(i);
        position[2] += self.hover_clearance_at(i);
        position
    }

    // The cell endpoint follows the deck while damage in each crossed
    // cell selects its layer from the emitter's height.
    pub(in crate::battle) fn sonic_cell_point(&self, x: i32, y: i32) -> [i32; 3] {
        let z = self
            .terrain_grid()
            .and_then(|grid| grid.get(x, y))
            .map_or(0, |tile| tile.surface_z(tile.is_high_bridge(), 0, 0));
        [x * 256, y * 256, z]
    }

    pub(super) fn emit_wave(&mut self, round: Flight, ai: usize, ti: Option<usize>, gravity: u16) {
        let origin = self.wave_point(ai);
        let target = match ti {
            Some(ti) => self.wave_point(ti),
            None => self.sonic_cell_point(round.aim_x, round.aim_y),
        };
        // A level projectile leaves the muzzle horizontally. Its body falls
        // independently of the wave, towards the original, fixed aim cell.
        if gravity > 0 {
            let dx = i64::from(target[0] - origin[0]);
            let dy = i64::from(target[1] - origin[1]);
            let distance = guidance::length([dx, dy, 0]);
            let speed = arc::muzzle_speed(distance, gravity.into());
            let (north, east) = guidance::wave(guidance::bearing(-dy, dx));
            let component = |v: i64| (v * speed).div_euclid(guidance::SCALE) as i32;
            let step = [component(east), component(-north), 0, i32::from(gravity)];
            let id = self.queue_animation(u32::MAX);
            self.projectiles.wave_rounds.push(Companion {
                id,
                body: arc::Shell {
                    position: origin,
                    step,
                    lead: None,
                },
                aim: surface_cell(target),
                foundation: ti
                    .filter(|&i| self.units[i].kind == super::super::KIND_BASE)
                    .map(|i| self.units[i].id),
            });
        }
        // Establish the first segment at emission, before the first visit.
        let id = self.queue_animation(u32::MAX);
        let span = SonicSpan {
            origin,
            target,
            front: 1,
            tail: 0,
            age: 1,
        };
        self.projectiles.waves.push(Wave {
            id,
            round,
            span,
            visible: span,
            released: false,
        });
    }

    fn visit_wave(&mut self, wave: &mut Wave) -> bool {
        // On expiry the last occupied cells remain active for one final
        // visit. Reconstruct that ray and query the *current* occupants.
        let prior = wave.span;
        let prior_released = wave.released;
        let Wave {
            round,
            span,
            released,
            ..
        } = wave;
        let Some(ai) = self.index_of(round.from_id) else {
            return false;
        };
        if self.units[ai].hp <= 0 {
            return false;
        }
        let receiver = if round.to_id == 0 {
            None
        } else {
            let Some(ti) = self.index_of(round.to_id) else {
                return false;
            };
            if self.units[ti].hp <= 0 {
                return false;
            }
            Some(ti)
        };
        if !*released {
            let source = self.wave_point(ai);
            let order = self.weapon_order(ai);
            let (target, tracking) = match receiver {
                Some(ti) => (
                    self.wave_point(ti),
                    matches!(order, Order::Attack { target } | Order::Guard { target }
                        if target == round.to_id),
                ),
                None => (
                    self.sonic_cell_point(round.aim_x, round.aim_y),
                    matches!(order, Order::AttackGround { x, y, .. }
                        if (x, y) == (round.aim_x, round.aim_y)),
                ),
            };
            let distance = guidance::length(core::array::from_fn(|axis| {
                i64::from(source[axis]) - i64::from(target[axis])
            }));
            if distance * distance > TRACKING_LIMIT_SQ || !tracking {
                *released = true;
            } else {
                span.origin = source;
                span.target = target;
                span.front = (span.front + 1).min(SonicSpan::STEPS);
            }
        }
        span.age += 1;
        span.tail = span.age.saturating_sub(BAND).min(span.front);
        let active = span.tail < span.front;
        let (span, decaying) = if active {
            (*span, *released)
        } else {
            (prior, prior_released)
        };
        let effects = self.flight_effects(round);
        let mut previous = surface_cell(span.origin);
        // A stopped emitter no longer energises cells behind its trailing edge.
        let start = if decaying { span.tail.max(1) } else { 1 };
        for j in start..=span.front {
            // On an exact boundary the sweep enters the next cell in
            // either direction, including a westward or northward ray.
            let axis_cell = |axis: usize| {
                let d = span.target[axis] - span.origin[axis];
                let n = i32::from(SonicSpan::STEPS);
                ((span.origin[axis] + 128) * n + d * i32::from(j) - i32::from(d < 0))
                    .div_euclid(256 * n)
            };
            let cell = (axis_cell(0), axis_cell(1));
            if cell == previous {
                continue;
            }
            previous = cell;
            *released |= self.wave_cell(round, ai, cell, span.origin[2], effects);
        }
        active
    }

    fn wave_cell(
        &mut self,
        round: &Flight,
        ai: usize,
        (x, y): (i32, i32),
        z: i32,
        effects: WarheadEffects,
    ) -> bool {
        let upper = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .is_some_and(|tile| tile.is_high_bridge() && z >= tile.surface_z(true, 0, 0));
        let site = BlastSite {
            x,
            y,
            point: None,
            upper,
            radius: 0,
            raised: false,
            wave: true,
        };
        let first = self.projectiles.candidates.len();
        // Only motion reservations can lie outside the swept cell. The
        // surface collector admits bodies physically inside it, exactly once.
        for cy in y - 1..=y + 1 {
            for cx in x - 1..=x + 1 {
                if let Some(ci) = self.cell_index(cx, cy) {
                    self.collect_surface_occupants(round, site, (cx, cy), ci);
                }
            }
        }
        let rows = &mut self.projectiles.candidates;
        if rows.len() == first {
            return false;
        }
        rows[first..].sort_unstable();
        let mut end = first;
        for i in first..rows.len() {
            if end == first || rows[end - 1].id != rows[i].id {
                rows[end] = rows[i];
                end += 1;
            }
        }
        let mut released = false;
        if effects.sonic {
            for i in first..end {
                let id = self.projectiles.candidates[i].id;
                if self.parasite_attached(id)
                    && let Some(vi) = self.index_of(id)
                    && self.splash_eligible(round, vi, false)
                    && !self.status_invulnerable(id)
                    && self.status_sonic_hit(ai, vi)
                {
                    released |= id == round.to_id;
                }
            }
        }
        let hurt = self.damage_receivers(round, &mut (first..end), effects, false, None);
        self.projectiles.candidates.truncate(first);
        if hurt {
            self.retaliate_from_primary(round);
        }
        released
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit};
    use alloc::vec;

    fn launch(preceding: bool) -> Battle {
        let unit = |id, side, x| Unit {
            id,
            side,
            x,
            y: 0,
            kind: KIND_TANK,
            hp: 200,
        };
        let mut b = Battle::new(
            6,
            1,
            vec![unit(1, SIDE_PLAYER, 0), unit(2, SIDE_ENEMY, 4)],
            vec![false; 6],
        );
        if preceding {
            b.queue_animation(1);
        }
        b.emit_wave(
            Flight {
                from_id: 1,
                to_id: 2,
                damage: 10,
                ..Default::default()
            },
            0,
            Some(1),
            6,
        );
        if !preceding {
            b.queue_animation(1);
        }
        b
    }

    #[test]
    fn last_sweep_uses_the_previous_ray_and_live_occupants() {
        for (prior_x, loss) in [(3, 0), (4, 10), (5, 10)] {
            let mut b = launch(false);
            b.attack(&[1], 2);
            b.ensure_occupancy();
            let mut wave = b.projectiles.waves.pop().unwrap();
            wave.round.targets = crate::battle::TARGETS_GROUND;
            wave.round.verses = [1000; 11];
            wave.round.firer_side = SIDE_PLAYER;
            wave.span.target[0] = prior_x * 256;
            wave.span.front = SonicSpan::STEPS;
            wave.span.tail = SonicSpan::STEPS - 1;
            wave.span.age = SonicSpan::STEPS + BAND - 1;
            assert!(!b.visit_wave(&mut wave));
            assert_eq!(b.units[1].hp, 200 - loss);
        }
    }

    #[test]
    fn only_a_targeted_foundation_stops_the_companion_at_its_edge() {
        let mut b = launch(false);
        b.units[1].kind = crate::battle::KIND_BASE;
        assert!(b.reserve_structure(2, 2, 1));
        let mut shell = b.projectiles.wave_rounds[0];
        shell.aim = (5, 0);
        shell.body.position = [3 * 256, 0, 0];
        shell.body.step = [256, 0, 0, 0];
        let mut fixed = shell;
        shell.foundation = Some(2);
        assert!(shell.visit(&b));
        assert!(!fixed.visit(&b));
        assert!(fixed.visit(&b));
    }

    #[test]
    fn wave_sync_stamp_covers_visit_order_carrier_and_release_without_advancing_rng() {
        let mut b = launch(true);
        let other = launch(false);
        let save = b.save_stamp();
        let sync = b.sync_stamp();
        assert_eq!(save, other.save_stamp());
        assert_ne!(sync, other.sync_stamp());
        assert_eq!(sync, b.sync_stamp());
        b.projectiles.waves[0].visible.front += 1;
        assert_eq!(sync, b.sync_stamp());
        b.projectiles.waves[0].released = true;
        assert_ne!(sync, b.sync_stamp());
        b.projectiles.waves[0].released = false;
        b.projectiles.wave_rounds[0].body.step[2] -= 1;
        assert_ne!(sync, b.sync_stamp());
        assert_eq!(save, b.save_stamp());
        let mut expected = launch(true);
        assert_eq!(b.scenario_rng.next_u32(), expected.scenario_rng.next_u32());
    }
}
