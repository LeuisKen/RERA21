//! Unit hit-status clocks for [`Battle`]: berserk, parasite, temporal, Ivan,
//! delayed kill, drain, magnetic lift, electric overcharge, poison.
//!
//! Hit-time installs live in [`super::warheads`]. This module owns stacking,
//! expiry, per-tick damage, and cleanup. Sparse vecs stay empty when unused.
//!
//! Storage lives on [`super::Control`] (`control.status` / `control.warheads`).
//! [`Battle::tick_control`] invokes [`Battle::tick_status`] each tick.
//! Ballistics should call [`Battle::warhead_hit`] on impact; cull should call
//! [`Battle::status_forget`].
//!
//! DoT / fuse HP drops settle wound + reveal once here, keep the firer seat
//! (`wound_firer_side` / Ivan `owner`), and stage campaign health through
//! [`Battle::observe_hit_pre_clear`] so
//! [`Battle::advance_projectiles`] can clear prior wound rows without losing
//! the readable health event.

use alloc::vec::Vec;

use super::super::{
    Battle, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, MOBILITY_LAND, Order, SIDE_ENEMY, SIDE_PLAYER,
    Unit, chebyshev,
};
use super::warheads::{CombatDamage, clear_orders_at};

/// Erase budget multiplier: `10 * max_hp` (baseline TemporalTrait).
const TEMPORAL_HP_FACTOR: i32 = 10;

// Parasites retain their live row for damage, credit and release. Their
// position is absent until they resurface, unlike a flight beyond the map.
const PARASITE_LIMBO: (i32, i32) = (i32::MIN, i32::MIN);

/// A live host can be contested again if a long flight outlasts this reservation.
const BOARDING_WINDOW: u32 = 20;

impl Unit {
    pub fn in_parasite_limbo(&self) -> bool {
        (self.x, self.y) == PARASITE_LIMBO
    }
}

/// Sparse status tables. All lists sorted by primary id where noted.
#[derive(Default)]
pub(super) struct Status {
    berserk: Vec<Berserk>,
    parasites: Vec<Parasite>,
    splashes: u32,
    water: Vec<super::super::WakeSample>,
    /// Attacker → current temporal victim.
    temporal_links: Vec<TemporalLink>,
    /// Victims currently warped (erase budget + attacker count).
    temporal_victims: Vec<TemporalVictim>,
    ivan: Vec<IvanCharge>,
    // Sparse, sorted by detector id. The clock refreshes the whole list together.
    bomb_detectors: Vec<(u32, u16)>,
    bomb_refresh: u8,
    delay_kills: Vec<DelayKill>,
    drains: Vec<DrainLink>,
    magnets: Vec<MagnetLink>,
    lift_bindings: Vec<LiftBinding>,
    poison: Vec<Poison>,
    /// Units that refuse psychedelic / temporal / poison when set.
    immunities: Vec<Immunity>,
    /// Per-unit size / strength / drainable / parasiteable / warpable profile.
    profiles: Vec<UnitProfile>,
    /// Absolute ticks until iron-curtain style invulnerability expires (`None` row = none).
    invuln: Vec<Invuln>,
    combat: CombatDamage,
    /// Scratch for magnet crush victims (reused; cleared each use).
    crush_scratch: Vec<u32>,
    /// Reused temporal tick accumulate: `(victim_id, damage_sum, live_attackers)`.
    temporal_scratch: Vec<(u32, i32, u32)>,
}

#[derive(Clone, Copy)]
struct Berserk {
    id: u32,
    ticks_left: u32,
}

#[derive(Clone, Copy)]
struct Parasite {
    attached: u32,
    roll: i8,
    last_roll: i8,
    host: u32,
    parasite: u32,
    damage: u16,
    period: u16,
    cooldown: u16,
    paralyzes: bool,
    culling: bool,
    rocker: bool,
    being_boarded: bool,
}

/// One grip cycle advances from loose tentacles to ten rocking poses.
/// The final pose stays on screen across each change of direction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GrapplePose {
    pub attacker: u32,
    pub side: u8,
    pub bank: u8,
    pub stage: u8,
    pub roll_mrad: i16,
}

const GRIP_LEAD: u16 = 1 + 10 * 3;

impl Parasite {
    fn grip_phase(self, age: u32) -> (u8, u8, i16) {
        // A release between two draws must never leave a stale arm overlay.
        let elapsed = age.saturating_sub(u32::from(GRIP_LEAD));
        let period = u32::from(self.period) + 1;
        let phase = (elapsed + 1) % period;
        let stage = (phase * 10 / period) as u8;
        let retained = if phase == 0 {
            self.roll
        } else {
            self.last_roll
        };
        if stage == 0 && retained != 0 {
            return (if retained < 0 { 1 } else { 2 }, 9, 0);
        }
        if self.roll == 0 || stage == 0 {
            return (0, (age.saturating_sub(1) / 3).min(9) as u8, 0);
        }
        // pi/4 * sin(stage*pi/10) in milliradians. No platform math in the clock.
        let arc = [0, 243, 462, 635, 747, 785, 747, 635, 462, 243];
        let roll = if self.rocker {
            arc[stage as usize] * i16::from(self.roll)
        } else {
            0
        };
        (if self.roll < 0 { 1 } else { 2 }, stage, roll)
    }
}

#[derive(Clone, Copy)]
struct TemporalLink {
    attacker: u32,
    victim: u32,
    damage: i32,
}

#[derive(Clone, Copy)]
struct TemporalVictim {
    id: u32,
    erase_ticks: i32,
    attackers: u32,
}

#[derive(Clone, Copy)]
struct IvanCharge {
    target: u32,
    /// Remaining fuse ticks (baseline `Timer.activeTicks`), not an absolute clock.
    until: u32,
    attacker: u32,
    owner: u8,
    visible_to_player: bool,
}

#[derive(Clone, Copy)]
struct DelayKill {
    id: u32,
    until: u32,
    attacker: u32,
}

#[derive(Clone, Copy)]
struct DrainLink {
    attacker: u32,
    victim: u32,
    range: i32,
    next_credit: u32,
    stopping: bool,
}

#[derive(Clone, Copy)]
struct MagnetLink {
    attacker: u32,
    victim: u32,
    attached: u32,
    landing: (i32, i32),
    dropping: bool,
    restore_mobility: u8,
    speed: u32,
    samples: [(i16, i16); 2],
}

#[derive(Clone, Copy)]
struct LiftMotion {
    cruise: u32,
    climb: u32,
    speed: u32,
    acceleration: u32,
    crash: u32,
    deviation: u32,
    frequency: u32,
}

impl Default for LiftMotion {
    fn default() -> Self {
        Self {
            cruise: 500,
            climb: 5,
            speed: 14,
            acceleration: 2,
            crash: 5,
            deviation: 40,
            frequency: 150,
        }
    }
}

#[derive(Clone, Copy)]
struct LiftBinding {
    id: u32,
    motion: LiftMotion,
}

#[derive(Clone, Copy)]
struct Poison {
    id: u32,
    remaining: u16,
    per_tick: u16,
    attacker: u32,
}

#[derive(Clone, Copy, Default)]
struct Immunity {
    id: u32,
    psionics: bool,
    poison: bool,
    radiation: bool,
}

#[derive(Clone, Copy)]
struct UnitProfile {
    id: u32,
    size: u8,
    strength: i32,
    parasiteable: bool,
    boarding_infantry: bool,
    drainable: bool,
    refinery: bool,
    generator: bool,
    warpable: bool,
    bombable: bool,
    organic: bool,
}

impl Default for UnitProfile {
    fn default() -> Self {
        Self {
            id: 0,
            size: 1,
            strength: 0,
            parasiteable: true,
            boarding_infantry: false,
            drainable: false,
            refinery: false,
            generator: false,
            warpable: true,
            bombable: true,
            organic: false,
        }
    }
}

#[derive(Clone, Copy)]
struct Invuln {
    id: u32,
    until: u32,
    tint: Option<Curtain>,
}

#[derive(Clone, Copy)]
struct Curtain {
    force: bool,
    stage: u8,
    deadline: u32,
}

impl Curtain {
    fn visit(&mut self, now: u32, remaining: u32, jitter: impl FnOnce() -> u32) {
        if now < self.deadline {
            return;
        }
        let (stage, length) = match self.stage {
            1 => (2, 4),
            2 => (3, 15 + jitter()),
            3 => (4, 8),
            4 => (5, 16),
            5 if remaining >= 54 => (4, 8),
            5 => (6, 0),
            6 if remaining <= 30 => (7, 6),
            7 => (8, 4),
            8 => (9, 20),
            9 => (10, 0),
            _ => return,
        };
        self.stage = stage;
        self.deadline = now.saturating_add(length);
    }

    fn intensity(&self, now: u32) -> u16 {
        let left = self.deadline.saturating_sub(now);
        (match self.stage {
            1 => (12 - left) * 256 / 6,
            2 | 8 => 512,
            3 => 51 + left * 461 / 20,
            4 => (1024 - left * 77) / 8,
            5 => 51 + left * 77 / 16,
            6 => 51,
            7 => (3072 - left * 461) / 6,
            9 => 256 + left * 256 / 20,
            _ => 256,
        }) as u16
    }
}

impl Status {
    pub(super) fn sync_combat(&mut self, combat: CombatDamage) {
        self.combat = combat;
    }
}

impl Battle {
    /// Advance all status clocks. Empty tables are O(1). Safe to call every tick.
    pub fn tick_status(&mut self) {
        self.tick_berserk();
        self.tick_parasites();
        self.tick_temporal();
        self.tick_ivan();
        self.tick_delay_kills();
        self.tick_drains();
        self.tick_magnets();
        self.tick_poison();
        self.tick_invuln();
    }

    /// Bind immunity / size / parasiteable flags on a living unit.
    pub fn configure_status(
        &mut self,
        id: u32,
        size: u8,
        parasiteable: bool,
        drainable: bool,
        warpable: bool,
        bombable: bool,
        organic: bool,
        immune_psionics: bool,
        immune_poison: bool,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let strength = self.agents[i]
            .spec
            .map(|s| s.max_hp)
            .unwrap_or(self.units[i].hp);
        upsert_profile(
            &mut self.control.status.profiles,
            UnitProfile {
                id,
                size: size.max(1),
                strength,
                parasiteable,
                boarding_infantry: false,
                drainable,
                refinery: false,
                generator: false,
                warpable,
                bombable,
                organic,
            },
        );
        upsert_immunity(
            &mut self.control.status.immunities,
            Immunity {
                id,
                psionics: immune_psionics,
                poison: immune_poison,
                radiation: false,
            },
        );
        true
    }

    /// Absolute-tick invulnerability window (Iron Curtain stand-in).
    pub fn status_set_invulnerable(&mut self, id: u32, until: u32) -> bool {
        if self.index_of(id).is_none() {
            return false;
        }
        match self
            .control
            .status
            .invuln
            .binary_search_by_key(&id, |e| e.id)
        {
            Ok(i) => self.control.status.invuln[i].until = until,
            Err(i) => self.control.status.invuln.insert(
                i,
                Invuln {
                    id,
                    until,
                    tint: None,
                },
            ),
        }
        true
    }

    /// The protection timer owns both immunity and its visual envelope.
    pub fn apply_curtain(&mut self, id: u32, duration: u32, force: bool) {
        let Some(i) = self.index_of(id) else { return };
        if duration == 0 || self.units[i].hp <= 0 {
            return;
        }
        if self.units[i].kind == KIND_BASE {
            self.clear_charge(id);
        } else if let Ok(link) = self
            .control
            .status
            .parasites
            .binary_search_by_key(&id, |p| p.host)
        {
            self.uninfest_at(link, false);
        }
        let next = Invuln {
            id,
            until: self.tick.saturating_add(duration),
            tint: Some(Curtain {
                force,
                stage: 1,
                deadline: self.tick.saturating_add(6),
            }),
        };
        let entries = &mut self.control.status.invuln;
        match entries.binary_search_by_key(&id, |entry| entry.id) {
            Ok(i) => entries[i] = next,
            Err(i) => entries.insert(i, next),
        }
    }

    pub fn curtain_tint(&self, id: u32) -> Option<(bool, u16)> {
        let entries = &self.control.status.invuln;
        let e = entries.get(entries.binary_search_by_key(&id, |e| e.id).ok()?)?;
        let tint = e.tint?;
        (self.tick < e.until).then(|| (tint.force, tint.intensity(self.tick)))
    }

    pub fn is_berserk(&self, id: u32) -> bool {
        let entries = &self.control.status.berserk;
        entries
            .binary_search_by_key(&id, |e| e.id)
            .is_ok_and(|i| entries[i].ticks_left > 0)
    }

    #[inline]
    pub(in crate::battle) fn grip_blocks_action(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.gripped || self.tick < a.disabled_until || self.units[i].in_parasite_limbo()
    }

    pub fn reentry_age_at(&self, i: usize) -> Option<u32> {
        self.tick.checked_sub(self.agents.get(i)?.reentered?.get())
    }

    pub fn grapple_pose(&self, host: u32) -> Option<GrapplePose> {
        let links = &self.control.status.parasites;
        if links.is_empty() {
            return None;
        }
        let link = &links[links.binary_search_by_key(&host, |e| e.host).ok()?];
        if !link.paralyzes || link.parasite == 0 {
            return None;
        }
        let attacker = &self.units[self.index_of(link.parasite)?];
        let age = self.tick.saturating_sub(link.attached);
        let (bank, stage, roll_mrad) = link.grip_phase(age);
        Some(GrapplePose {
            attacker: attacker.id,
            side: attacker.side,
            bank,
            stage,
            roll_mrad,
        })
    }

    /// Grapple animations are attached to the hull, never to the hidden attacker.
    pub fn grapple_age(&self, host: u32) -> Option<u32> {
        let links = &self.control.status.parasites;
        let link = links.get(links.binary_search_by_key(&host, |e| e.host).ok()?)?;
        (link.paralyzes && link.parasite != 0).then(|| self.tick.saturating_sub(link.attached))
    }

    pub fn is_infested(&self, id: u32) -> bool {
        self.parasite_attached(id)
    }

    pub(in crate::battle) fn parasite_target_ok(&self, ti: usize) -> bool {
        let target = self.units[ti];
        target.hp > 0
            && target.kind != KIND_BASE
            && !target.in_parasite_limbo()
            && !self.status_invulnerable(target.id)
            && profile_of(&self.control.status.profiles, target.id).is_none_or(|p| p.parasiteable)
            && !self.parasite_attached(target.id)
    }

    pub(in crate::battle) fn start_boarding(&mut self, ai: usize, host: u32) {
        let id = self.units[ai].id;
        self.status_parasite_boarding(host, true);
        self.set_boarding_infantry(id, true);
        self.interrupt_move(id);
        self.agents[ai].scan.ordered();
        self.agents[ai].firing_goal = None;
        self.agents[ai].reentered = None;
        self.occ_clear_unit_cells(ai);
        (self.units[ai].x, self.units[ai].y) = PARASITE_LIMBO;
        self.invalidate_targeting_index();
    }

    pub(in crate::battle) fn set_boarding_infantry(&mut self, id: u32, active: bool) {
        let profiles = &mut self.control.status.profiles;
        if let Ok(i) = profiles.binary_search_by_key(&id, |row| row.id) {
            profiles[i].boarding_infantry = active;
        }
    }

    /// Temporary absence for an infantry attack is distinct from cargo or a grip.
    pub fn boarding_infantry_type(&self, id: u32, owner: u8) -> Option<u16> {
        let i = self.index_of(id)?;
        let u = self.units[i];
        if u.side != owner
            || u.hp <= 0
            || !u.in_parasite_limbo()
            || !profile_of(&self.control.status.profiles, id)?.boarding_infantry
        {
            return None;
        }
        self.agents[i].catalog_index
    }

    pub(in crate::battle) fn finish_boarding(&mut self, host: u32, launched: u32) {
        let links = &mut self.control.status.parasites;
        if let Ok(i) = links.binary_search_by_key(&host, |e| e.host)
            && links[i].parasite == 0
            && links[i].attached == launched
        {
            links.remove(i);
        }
    }

    pub fn is_warped(&self, id: u32) -> bool {
        self.control
            .status
            .temporal_victims
            .binary_search_by_key(&id, |e| e.id)
            .is_ok()
    }

    pub fn has_ivan_charge(&self, id: u32) -> bool {
        self.ivan_ticks_left(id).is_some()
    }

    /// Visible targets in stable id order. Does not expose hidden enemy charges.
    pub fn detected_ivan_targets(&self) -> impl Iterator<Item = u32> + '_ {
        self.control
            .status
            .ivan
            .iter()
            .filter(|e| e.visible_to_player)
            .map(|e| e.target)
    }

    /// The overlay and the local disarm cursor share the last detection pass.
    pub fn visible_ivan_ticks(&self, id: u32) -> Option<u32> {
        let charges = &self.control.status.ivan;
        let i = charges.binary_search_by_key(&id, |e| e.target).ok()?;
        charges[i].visible_to_player.then_some(charges[i].until)
    }

    pub fn configure_bomb_sight(&mut self, id: u32, cells: u16) {
        let detectors = &mut self.control.status.bomb_detectors;
        match detectors.binary_search_by_key(&id, |e| e.0) {
            Ok(i) if cells == 0 => {
                detectors.remove(i);
            }
            Ok(i) => detectors[i].1 = cells,
            Err(i) if cells > 0 => detectors.insert(i, (id, cells)),
            Err(_) => {}
        }
    }

    /// Remaining fuse ticks on `id`, if a charge is planted.
    pub fn ivan_ticks_left(&self, id: u32) -> Option<u32> {
        self.control
            .status
            .ivan
            .binary_search_by_key(&id, |e| e.target)
            .ok()
            .map(|i| self.control.status.ivan[i].until)
    }

    pub fn configure_drain_target(&mut self, id: u32, refinery: bool, generator: bool) {
        let profiles = &mut self.control.status.profiles;
        if let Ok(i) = profiles.binary_search_by_key(&id, |row| row.id) {
            profiles[i].refinery = refinery;
            profiles[i].generator = generator;
        }
    }

    /// A vehicle on its way down no longer hangs on its emitter.
    pub(in crate::battle) fn magnet_released(&self, attacker: u32, victim: u32) -> bool {
        self.control
            .status
            .magnets
            .iter()
            .any(|row| row.dropping && (row.attacker, row.victim) == (attacker, victim))
    }

    /// Cell-targeted vertical weapons stop at the outer edge of their
    /// reach. Flying into the foundation instead adds the roof height and
    /// moves both the craft and the source of the attached effect.
    pub(in crate::battle) fn drain_station(
        &self,
        ai: usize,
        ti: usize,
        slot: u8,
    ) -> Option<(i32, i32)> {
        if self.agents[ai].mobility != MOBILITY_FLY
            || self.units[ti].kind != KIND_BASE
            || !self.is_drain_weapon(self.units[ai].id, slot)
            || !self.drainable_target(ti)
        {
            return None;
        }
        let unit = self.units[ti];
        let agent = &self.agents[ai];
        if agent.ballistics[usize::from(slot)].cell_rangefinding
            && let Some(spec) = agent.spec.as_ref()
        {
            let range = if slot == 0 {
                spec.range_256
            } else {
                spec.secondary.as_ref()?.range_256
            };
            // The upper corner of the foundation projects to the roof.
            // Resolve the diagonal offset in weapon units, before rounding
            // to the grid, so shorter-ranged drains can still target the cell.
            let squared = i64::from(range.max(0)).pow(2);
            let offset = (squared / 2).isqrt() as i32 / 256;
            let offset = offset.min(unit.x).min(unit.y);
            return Some((unit.x - offset, unit.y - offset));
        }
        let (w, h) = self.structure_size(unit.id).unwrap_or((1, 1));
        Some((unit.x + w / 2, unit.y + h / 2))
    }

    pub fn drain_links(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.control
            .status
            .drains
            .iter()
            .filter(|d| !d.stopping)
            .map(|d| (d.attacker, d.victim))
    }

    pub fn grid_drained(&self, side: u8) -> bool {
        self.control.status.drains.iter().any(|d| {
            !d.stopping
                && profile_of(&self.control.status.profiles, d.victim).is_some_and(|p| p.generator)
                && self
                    .index_of(d.victim)
                    .is_some_and(|i| self.units[i].hp > 0 && self.units[i].side == side)
        })
    }

    pub(in crate::battle) fn drainable_target(&self, ti: usize) -> bool {
        let u = self.units[ti];
        u.kind == KIND_BASE
            && profile_of(&self.control.status.profiles, u.id).is_some_and(|p| p.drainable)
    }

    pub fn is_draining(&self, attacker: u32) -> bool {
        self.control
            .status
            .drains
            .iter()
            .any(|e| e.attacker == attacker)
    }

    pub fn is_drain_victim(&self, id: u32) -> bool {
        self.control.status.drains.iter().any(|e| e.victim == id)
    }

    pub fn configure_magnetic_motion(&mut self, id: u32, controls: [u32; 7]) {
        let [
            cruise,
            climb,
            speed,
            acceleration,
            crash,
            deviation,
            frequency,
        ] = controls;
        let motion = LiftMotion {
            cruise,
            climb: climb.max(1),
            speed: speed.max(1),
            acceleration: acceleration.max(1),
            crash,
            deviation,
            frequency,
        };
        let rows = &mut self.control.status.lift_bindings;
        match rows.binary_search_by_key(&id, |r| r.id) {
            Ok(i) => rows[i].motion = motion,
            Err(i) => rows.insert(i, LiftBinding { id, motion }),
        }
    }

    pub(in crate::battle) fn carried_by_magnet(&self, id: u32) -> bool {
        self.control.status.magnets.iter().any(|m| m.victim == id)
    }

    pub(in crate::battle) fn magnet_samples(&self, id: u32) -> Option<[(i16, i16); 2]> {
        self.control
            .status
            .magnets
            .iter()
            .find(|m| m.victim == id)
            .map(|m| m.samples)
    }

    pub(in crate::battle) fn holding_magnet(&self, id: u32, victim: u32) -> bool {
        self.control
            .status
            .magnets
            .iter()
            .any(|m| m.attacker == id && m.victim == victim && !m.dropping)
    }

    pub fn is_magnet_lifted(&self, id: u32) -> bool {
        self.control
            .status
            .magnets
            .iter()
            .any(|e| e.victim == id || e.attacker == id)
    }

    pub fn status_invulnerable(&self, id: u32) -> bool {
        if self.is_warped(id) {
            return true;
        }
        match self
            .control
            .status
            .invuln
            .binary_search_by_key(&id, |e| e.id)
        {
            Ok(i) => self.tick < self.control.status.invuln[i].until,
            Err(_) => false,
        }
    }

    fn status_immunity(&self, id: u32) -> Option<&Immunity> {
        let rows = &self.control.status.immunities;
        rows.binary_search_by_key(&id, |e| e.id)
            .ok()
            .map(|i| &rows[i])
    }

    pub(in crate::battle) fn status_immune_psionics(&self, id: u32) -> bool {
        self.status_immunity(id).is_some_and(|e| e.psionics)
    }

    pub(in crate::battle) fn status_immune_poison(&self, id: u32) -> bool {
        self.status_immunity(id).is_some_and(|e| e.poison)
    }

    pub(in crate::battle) fn psychedelic_hit(
        &mut self,
        side: u8,
        source: Option<usize>,
        ti: usize,
        duration: i32,
    ) {
        let unit = self.units[ti];
        if duration <= 0 || unit.kind == KIND_BASE {
            return;
        }
        // A receiver checks its own declaration. Distinct map houses can
        // share a side, and passive owners need not be allied to the firer.
        let allied = match source {
            Some(i) if self.campaign && self.units[i].side == side => self.declared_ally(ti, i),
            _ => self.allied(unit.side, side),
        };
        if !allied && !self.status_immune_psionics(unit.id) {
            self.status_berserk_start(ti, duration as u32);
            self.fear_on_hit(ti, source.is_some());
        }
    }

    /// Start / refresh berserk. Duration is warhead damage points (baseline).
    pub(in crate::battle) fn status_berserk_start(&mut self, ti: usize, duration: u32) -> bool {
        if ti >= self.units.len() || duration == 0 {
            return false;
        }
        let id = self.units[ti].id;
        match self
            .control
            .status
            .berserk
            .binary_search_by_key(&id, |e| e.id)
        {
            Ok(i) => {
                // A second dose resets only the timer, preserving the current hunt.
                self.control.status.berserk[i].ticks_left = duration;
                return true;
            }
            Err(i) => self.control.status.berserk.insert(
                i,
                Berserk {
                    id,
                    ticks_left: duration,
                },
            ),
        }
        // Start searching on the next visit. A pending guard contact
        // belongs to the old allegiance and cannot survive the switch.
        clear_orders_at(self, ti);
        self.agents[ti].scan.retarget(self.tick.saturating_add(1));
        self.agents[ti].firing_goal = None;
        self.agents[ti].hunting = self.has_weapon(ti) && !self.agents[ti].worker;
        true
    }

    /// Mark projectile boarding in flight (parasite warhead pre-limbo).
    pub fn status_parasite_boarding(&mut self, host: u32, boarding: bool) -> bool {
        match self
            .control
            .status
            .parasites
            .binary_search_by_key(&host, |e| e.host)
        {
            Ok(i) if !boarding && self.control.status.parasites[i].parasite == 0 => {
                self.control.status.parasites.remove(i);
                true
            }
            Ok(i) => {
                self.control.status.parasites[i].being_boarded = boarding;
                true
            }
            Err(i) if boarding => {
                self.control.status.parasites.insert(
                    i,
                    Parasite {
                        attached: self.tick,
                        roll: 0,
                        last_roll: 0,
                        host,
                        parasite: 0,
                        damage: 0,
                        period: 0,
                        cooldown: 0,
                        paralyzes: false,
                        culling: false,
                        rocker: false,
                        being_boarded: true,
                    },
                );
                true
            }
            Err(_) => false,
        }
    }

    pub(super) fn status_infest(
        &mut self,
        ai: usize,
        ti: usize,
        damage: u16,
        period: u16,
        paralyzes: bool,
        culling: bool,
        rocker: bool,
    ) -> bool {
        if ai >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        let host = self.units[ti].id;
        let parasite = self.units[ai].id;
        if let Some(profile) = profile_of(&self.control.status.profiles, host) {
            if !profile.parasiteable {
                return false;
            }
        }
        if self.status_invulnerable(host)
            || self.units[ai].in_parasite_limbo()
            || self
                .control
                .status
                .parasites
                .binary_search_by_key(&host, |e| e.host)
                .is_ok_and(|j| self.control.status.parasites[j].parasite != 0)
        {
            return false;
        }
        self.interrupt_move(parasite);
        clear_orders_at(self, ai);
        self.agents[ai].reentered = None;
        (self.units[ai].x, self.units[ai].y) = PARASITE_LIMBO;
        self.occ_dirty = true;
        let link = Parasite {
            attached: self.tick,
            roll: 0,
            last_roll: 0,
            host,
            parasite,
            damage,
            period: period.max(1),
            cooldown: if paralyzes {
                period.saturating_add(GRIP_LEAD)
            } else {
                period
            },
            paralyzes,
            culling,
            rocker,
            being_boarded: false,
        };
        let entries = &mut self.control.status.parasites;
        match entries.binary_search_by_key(&host, |e| e.host) {
            Ok(i) => entries[i] = link,
            Err(i) => entries.insert(i, link),
        }
        if paralyzes {
            self.interrupt_move(host);
            clear_orders_at(self, ti);
            self.agents[ti].gripped = true;
        }
        true
    }

    pub(super) fn status_temporal_acquire(&mut self, ai: usize, ti: usize) -> bool {
        if ai >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        let attacker = self.units[ai].id;
        let victim = self.units[ti].id;
        if let Some(p) = profile_of(&self.control.status.profiles, victim) {
            if !p.warpable {
                return false;
            }
        }
        if self.status_invulnerable(victim) && !self.is_warped(victim) {
            return false;
        }
        let damage = self
            .agents
            .get(ai)
            .and_then(|a| a.spec.as_ref())
            .map(|s| s.damage)
            .unwrap_or(1)
            .max(1);
        // Release previous victim of this attacker.
        if let Some(old) = self
            .control
            .status
            .temporal_links
            .iter()
            .find(|l| l.attacker == attacker)
            .map(|l| l.victim)
        {
            if old != victim {
                self.temporal_release_attacker(attacker);
            }
        }
        let max_hp = self.unit_max_hp(ti).max(1);
        let first = !self.is_warped(victim);
        match self
            .control
            .status
            .temporal_links
            .binary_search_by_key(&attacker, |l| l.attacker)
        {
            Ok(i) => {
                // Refreshing the same beam changes its strength, not its owner count.
                self.control.status.temporal_links[i].damage = damage;
                return true;
            }
            Err(i) => self.control.status.temporal_links.insert(
                i,
                TemporalLink {
                    attacker,
                    victim,
                    damage,
                },
            ),
        }
        match self
            .control
            .status
            .temporal_victims
            .binary_search_by_key(&victim, |v| v.id)
        {
            Ok(i) => {
                self.control.status.temporal_victims[i].attackers += 1;
            }
            Err(i) => {
                self.control.status.temporal_victims.insert(
                    i,
                    TemporalVictim {
                        id: victim,
                        erase_ticks: max_hp.saturating_mul(TEMPORAL_HP_FACTOR),
                        attackers: 1,
                    },
                );
            }
        }
        if first {
            self.temporal_release_attacker(victim);
            // Free the victim's outgoing links before immobilizing it.
            if self.is_controlling(victim) {
                self.release_owner_links(victim);
            }
            clear_orders_at(self, ti);
        }
        true
    }

    pub(in crate::battle) fn status_magnetic_acquire(
        &mut self,
        ai: usize,
        ti: usize,
        strength: i32,
    ) -> bool {
        if ai >= self.units.len() || ti >= self.units.len() || strength <= 0 {
            return false;
        }
        let attacker = self.units[ai].id;
        let victim = self.units[ti].id;
        if self.units[ti].kind == KIND_BASE || self.units[ti].kind == KIND_INFANTRY {
            return false;
        }
        if self.agents[ti].mobility == MOBILITY_FLY {
            return false;
        }
        if let Some(p) = profile_of(&self.control.status.profiles, victim) {
            if p.organic {
                return false;
            }
        }
        if self.status_invulnerable(victim) || self.is_magnet_lifted(victim) {
            return false;
        }
        // Already lifted as a source holding someone else blocks re-acquire.
        if self.is_magnet_lifted(attacker) {
            return false;
        }
        let size = profile_of(&self.control.status.profiles, victim)
            .map(|p| i32::from(p.size))
            .unwrap_or(1);
        if strength <= size {
            return false;
        }
        // A sustained pull takes the vehicle across the emitter, then
        // deposits it in the neighboring cell on the far side.
        let source = self.units[ai];
        let target = self.units[ti];
        let dx = source.x - target.x;
        let dy = source.y - target.y;
        let major = dx.abs().max(dy.abs()).max(1);
        let axis = |d: i32| if d.abs() * 2 >= major { d.signum() } else { 0 };
        let landing = (source.x + axis(dx), source.y + axis(dy));
        let restore_mobility = self.agents[ti].mobility;
        if !self.set_mobility(victim, MOBILITY_FLY) {
            return false;
        }
        self.interrupt_move(victim);
        self.control.status.magnets.push(MagnetLink {
            attacker,
            victim,
            restore_mobility,
            attached: self.tick,
            landing,
            dropping: false,
            speed: 0,
            samples: [(0, 0); 2],
        });
        true
    }

    pub(super) fn status_electric_charge(&mut self, ai: usize, ti: usize) -> bool {
        if ai >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        if self.units[ti].kind != KIND_BASE {
            return false;
        }
        // Same owner only (baseline electricAssault → OverpoweredTrait).
        if self.units[ai].side != self.units[ti].side {
            return false;
        }
        let building = self.units[ti].id;
        let charger = self.units[ai].id;
        self.abilities.ensure_len(self.units.len());
        if ti >= self.abilities.rows.len() {
            return false;
        }
        // Auto-enable prism overpower when first charged (Overpowerable parse is match-side).
        if !self.abilities.rows[ti].overpower.enabled {
            let needs_power = self.agents[ti].special.powered;
            self.abilities.rows[ti].overpower.bind(true, needs_power);
        }
        self.overpower_charge(building, charger)
    }

    /// MakesDisguise: firer copies target appearance (same class; baseline Projectile).
    pub(super) fn status_mark_disguise(&mut self, ai: usize, ti: usize) -> bool {
        if ai >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        let firer = self.units[ai];
        let target = self.units[ti];
        if firer.hp <= 0 || target.hp <= 0 {
            return false;
        }
        // Source infantry/vehicle only; target must match class.
        if firer.kind == KIND_BASE || firer.kind != target.kind {
            return false;
        }
        self.abilities.ensure_len(self.units.len());
        if ai >= self.abilities.rows.len() || !self.abilities.rows[ai].disguise.can_disguise {
            return false;
        }
        let (key, side, house) = if let Some(form) = self.infantry_disguise_at(ti) {
            let Ok(key) = u16::try_from(form.as_type) else {
                return false;
            };
            (key, form.as_side, form.as_house)
        } else {
            (
                self.abilities.rows[ti].type_key,
                Some(target.side),
                self.controlling_house(ti),
            )
        };
        if !self.abilities_disguise_as(
            firer.id,
            super::super::abilities::DisguiseKind::Infantry,
            key,
        ) {
            return false;
        }
        let form = &mut self.abilities.rows[ai].disguise;
        form.as_side = side;
        form.as_house = house;
        true
    }

    pub(in crate::battle) fn charge_target_open(&self, target: u32) -> bool {
        !self.status_invulnerable(target)
            && !self.has_ivan_charge(target)
            && profile_of(&self.control.status.profiles, target).is_none_or(|p| p.bombable)
    }

    pub(super) fn status_plant_ivan(&mut self, ai: usize, ti: usize, delay: u32) -> bool {
        if ai >= self.units.len() || ti >= self.units.len() || delay == 0 {
            return false;
        }
        let target = self.units[ti].id;
        if !self.charge_target_open(target) {
            return false;
        }
        // Countdown remaining ticks (baseline Timer.setActiveFor), not absolute clock.
        // `tick_status` alone must advance the fuse without requiring Battle::tick.
        let attacker = self.units[ai].id;
        let owner = self.units[ai].side;
        match self
            .control
            .status
            .ivan
            .binary_search_by_key(&target, |e| e.target)
        {
            Ok(_) => false,
            Err(i) => {
                self.control.status.ivan.insert(
                    i,
                    IvanCharge {
                        target,
                        until: delay,
                        attacker,
                        owner,
                        visible_to_player: false,
                    },
                );
                // An attachment schedules the second subsequent update for
                // all charges, including those already on the field.
                self.control.status.bomb_refresh = 1;
                true
            }
        }
    }

    pub(super) fn status_clear_ivan(&mut self, id: u32) -> bool {
        match self
            .control
            .status
            .ivan
            .binary_search_by_key(&id, |e| e.target)
        {
            Ok(i) => {
                self.control.status.ivan.remove(i);
                true
            }
            Err(_) => false,
        }
    }

    pub(super) fn status_delay_kill(&mut self, ti: usize, frames: u16, attacker: u32) -> bool {
        if ti >= self.units.len() || frames == 0 {
            return false;
        }
        let id = self.units[ti].id;
        if self.control.status.delay_kills.iter().any(|e| e.id == id) {
            return false;
        }
        // Leave 1 HP for the delayed fuse.
        if self.units[ti].hp > 1 {
            let before = self.units[ti].hp;
            self.units[ti].hp = 1;
            self.observe_hit(ti, before, 1, attacker);
        }
        let until = self.tick.saturating_add(u32::from(frames));
        match self
            .control
            .status
            .delay_kills
            .binary_search_by_key(&id, |e| e.id)
        {
            Ok(_) => false,
            Err(i) => {
                self.control.status.delay_kills.insert(
                    i,
                    DelayKill {
                        id,
                        until,
                        attacker,
                    },
                );
                true
            }
        }
    }

    pub(super) fn status_poison(&mut self, ti: usize, total: u16, attacker: u32) -> bool {
        if ti >= self.units.len() || total == 0 {
            return false;
        }
        let id = self.units[ti].id;
        // Stack: refresh remaining; per-tick = max(1, total/15).
        let per = (total / 15).max(1);
        match self
            .control
            .status
            .poison
            .binary_search_by_key(&id, |e| e.id)
        {
            Ok(i) => {
                self.control.status.poison[i].remaining = self.control.status.poison[i]
                    .remaining
                    .saturating_add(total);
                self.control.status.poison[i].per_tick =
                    self.control.status.poison[i].per_tick.max(per);
                self.control.status.poison[i].attacker = attacker;
            }
            Err(i) => self.control.status.poison.insert(
                i,
                Poison {
                    id,
                    remaining: total,
                    per_tick: per,
                    attacker,
                },
            ),
        }
        true
    }

    /// Attach a drain-power link (DrainWeapon fire). `range` is Chebyshev cells.
    pub fn drain_attach(&mut self, attacker: u32, victim: u32, range: i32) -> bool {
        let Some(ai) = self.index_of(attacker) else {
            return false;
        };
        let Some(ti) = self.index_of(victim) else {
            return false;
        };
        if self.units[ai].hp <= 0 || self.units[ti].hp <= 0 {
            return false;
        }
        if self.units[ti].kind != KIND_BASE {
            return false;
        }
        if self.units[ai].side == self.units[ti].side {
            return false;
        }
        if let Some(p) = profile_of(&self.control.status.profiles, victim) {
            if !p.drainable {
                return false;
            }
        }
        if self
            .control
            .status
            .drains
            .iter()
            .any(|d| !d.stopping && d.attacker == attacker && d.victim == victim)
        {
            return true;
        }
        // FreeAll: release outgoing MC held by the drain victim.
        if self.is_controlling(victim) {
            self.release_owner_links(victim);
        }
        self.control
            .status
            .drains
            .retain(|d| d.attacker != attacker);
        let delay = self.control.status.combat.drain_money_frame_delay;
        let next = if delay == 0 {
            0
        } else {
            self.tick.saturating_add(delay)
        };
        self.control.status.drains.push(DrainLink {
            attacker,
            victim,
            range: range.max(0),
            next_credit: next,
            stopping: false,
        });
        true
    }

    /// Player Stop cancels an active drain from `attacker`.
    pub fn drain_stop(&mut self, attacker: u32) -> bool {
        let mut found = false;
        for d in &mut self.control.status.drains {
            if d.attacker == attacker {
                d.stopping = true;
                found = true;
            }
        }
        found
    }

    /// Drop every status row that references `id` (cull / reinforce reuse).
    /// Planted charges on `id` detonate before drop. Charges planted *by* `id`
    /// stay armed (planter death does not disarm); attacker id is cleared to 0.
    pub fn status_forget(&mut self, id: u32) {
        self.configure_bomb_sight(id, 0);
        self.control.status.berserk.retain(|e| e.id != id);
        if let Some(i) = self
            .control
            .status
            .parasites
            .iter()
            .position(|e| e.host == id || e.parasite == id)
        {
            self.uninfest_at(i, false);
        }
        self.temporal_forget(id);
        // Death / cull of a charged unit: explode before the row is dropped.
        if let Ok(i) = self
            .control
            .status
            .ivan
            .binary_search_by_key(&id, |e| e.target)
        {
            if let Some(ti) = self.index_of(id) {
                self.detonate_attached_charge(i, ti);
            } else {
                self.control.status.ivan.remove(i);
            }
        }
        // Planter death: keep the fuse, drop only the living attacker handle.
        for e in &mut self.control.status.ivan {
            if e.attacker == id {
                e.attacker = 0;
            }
        }
        self.control.status.delay_kills.retain(|e| e.id != id);
        self.control
            .status
            .drains
            .retain(|e| e.attacker != id && e.victim != id);
        self.control.status.magnets.retain(|e| e.victim != id);
        for row in &mut self.control.status.magnets {
            if row.attacker == id {
                row.attacker = 0;
            }
        }
        let slots = &mut self.control.status.lift_bindings;
        if let Ok(i) = slots.binary_search_by_key(&id, |row| row.id) {
            slots.remove(i);
        }
        self.control.status.poison.retain(|e| e.id != id);
        if let Ok(i) = self
            .control
            .status
            .immunities
            .binary_search_by_key(&id, |e| e.id)
        {
            self.control.status.immunities.remove(i);
        }
        if let Ok(i) = self
            .control
            .status
            .profiles
            .binary_search_by_key(&id, |e| e.id)
        {
            self.control.status.profiles.remove(i);
        }
        if let Ok(i) = self
            .control
            .status
            .invuln
            .binary_search_by_key(&id, |e| e.id)
        {
            self.control.status.invuln.remove(i);
        }
        self.warheads_forget(id);
    }

    /// Whether demolition / fuse should skip destroy (invulnerable / warped).
    pub(in super::super) fn status_blocks_demolition(&self, id: u32) -> bool {
        self.status_invulnerable(id)
    }

    // --- per-tick ---

    fn tick_berserk(&mut self) {
        if self.control.status.berserk.is_empty() {
            return;
        }
        let mut w = 0usize;
        for i in 0..self.control.status.berserk.len() {
            let mut row = self.control.status.berserk[i];
            if row.ticks_left == 0 {
                continue;
            }
            row.ticks_left -= 1;
            if row.ticks_left == 0 {
                if let Some(ui) = self.index_of(row.id) {
                    clear_orders_at(self, ui);
                    self.agents[ui].firing_goal = None;
                    self.agents[ui].scan.retarget(self.tick);
                    // Human units return to Guard. Resolve the current controller
                    // at expiry, as ownership can change while a dose is active.
                    self.agents[ui].hunting = self.computer_controlled(ui)
                        && !self.agents[ui].worker
                        && (self.agents[ui].special.engineer || self.has_weapon(ui));
                }
                continue;
            }
            self.control.status.berserk[w] = row;
            w += 1;
        }
        self.control.status.berserk.truncate(w);
    }

    /// A charge can kill an earlier row, another host or its own planter.
    /// Consume it before applying splash, then check again in target id order.
    /// Leave living timers alone. Only the regular status pass advances them.
    pub(in crate::battle) fn resolve_lost_attachments(&mut self) {
        loop {
            self.release_lost_hosts();
            let dead = self
                .control
                .status
                .ivan
                .iter()
                .enumerate()
                .find_map(|(i, row)| {
                    let ti = self.index_of(row.target)?;
                    (self.units[ti].hp <= 0).then_some((i, ti))
                });
            let Some((i, ti)) = dead else { return };
            self.detonate_attached_charge(i, ti);
        }
    }

    fn release_lost_hosts(&mut self) {
        let mut i = 0;
        while let Some(link) = self.control.status.parasites.get(i) {
            let dead = |id| self.index_of(id).is_none_or(|j| self.units[j].hp <= 0);
            if dead(link.host) || (link.parasite != 0 && dead(link.parasite)) {
                self.uninfest_at(i, false);
            } else {
                i += 1;
            }
        }
    }

    pub fn set_water_impact_count(&mut self, count: usize) {
        self.control.status.splashes = u32::try_from(count).unwrap_or(u32::MAX);
    }

    pub(in crate::battle) fn grapple_water(&self) -> &[super::super::WakeSample] {
        &self.control.status.water
    }

    // Local displacement rotates with the deck. Draws belong to the battle
    // stream and are independent of visibility, sound and rendering.
    fn disturb_water(&mut self, hi: usize, impact: bool) {
        use super::super::{WakeSample, turret::flight_vector};
        let count = self.control.status.splashes;
        if impact && count == 0 {
            return;
        }
        let from = self.units[hi].id;
        let yaw = self.body_yaw32(from).unwrap_or(0);
        let [cx, cy, z] = self.surface_position_at(hi).0;
        for station in -1..=1 {
            let (along, across, splash) = if impact {
                let lateral = if self.scenario_rng.range(0..=1) == 0 {
                    64
                } else {
                    -64
                };
                (
                    station * 128,
                    lateral,
                    Some(self.scenario_rng.range(0..=count - 1)),
                )
            } else {
                (
                    self.scenario_rng.range(0..=360) as i32 - 180,
                    self.scenario_rng.range(0..=128) as i32 - 64,
                    None,
                )
            };
            let (dx, dy) = flight_vector(yaw, along);
            let (sx, sy) = flight_vector((yaw + 2880) % 11520, across);
            let position = [cx + dx + sx, cy + dy + sy, z];
            self.control.status.water.push(WakeSample {
                tick: self.tick,
                from,
                position,
                splash,
            });
        }
    }

    fn tick_parasites(&mut self) {
        self.control.status.water.clear();
        if self.control.status.parasites.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.control.status.parasites.len() {
            let row = self.control.status.parasites[i];
            if row.being_boarded && row.parasite == 0 {
                if self.tick.saturating_sub(row.attached) >= BOARDING_WINDOW {
                    self.control.status.parasites.remove(i);
                } else {
                    i += 1;
                }
                continue;
            }
            let Some(hi) = self.index_of(row.host) else {
                self.control.status.parasites.remove(i);
                continue;
            };
            if self.units[hi].hp <= 0 {
                self.uninfest_at(i, false);
                continue;
            }
            let Some(pi) = self.index_of(row.parasite) else {
                self.control.status.parasites.remove(i);
                continue;
            };
            if self.units[pi].hp <= 0 {
                self.uninfest_at(i, false);
                continue;
            }
            if row.paralyzes && (row.cooldown == row.period && row.roll == 0 || row.cooldown == 0) {
                if row.cooldown == 0 {
                    self.disturb_water(hi, true);
                }
                // Zero selects the positive roll and third bank. Draw exactly
                // once when the entrance ends or the preceding impact completes.
                let next = if self.scenario_rng.range(0..=1) == 0 {
                    1
                } else {
                    -1
                };
                let link = &mut self.control.status.parasites[i];
                link.last_roll = link.roll;
                link.roll = next;
                self.disturb_water(hi, false);
            }
            if row.cooldown > 0 {
                self.control.status.parasites[i].cooldown -= 1;
                i += 1;
                continue;
            }
            let mut dmg = i32::from(row.damage);
            // Veteran FIREPOWER scales parasite weapon damage (baseline VeteranTrait).
            if dmg > 0 {
                dmg = self.veteran_damage_at(pi).apply(dmg);
            }
            if row.culling {
                let max_hp = self.unit_max_hp(hi).max(1);
                let hp = self.units[hi].hp;
                // Elite parasites cull at ConditionYellow; otherwise ConditionRed.
                let elite = self
                    .abilities
                    .rows
                    .get(pi)
                    .map(|r| r.veteran.is_elite())
                    .unwrap_or(false);
                let thr = if elite {
                    i32::from(self.control.status.combat.condition_yellow_1000)
                } else {
                    i32::from(self.control.status.combat.condition_red_1000)
                };
                // Baseline: health percent ≤ 100*threshold (millipercent: hp*1000 ≤ max*thr).
                if hp.saturating_mul(1000) <= max_hp.saturating_mul(thr) {
                    dmg = hp;
                }
            }
            if dmg > 0 {
                let before = self.units[hi].hp;
                let after = (before - dmg).max(0);
                self.units[hi].hp = after;
                let dealt = before.saturating_sub(after);
                if dealt > 0 {
                    // DoT keeps parasite seat; firer_id 0 would be source-free.
                    let seat = self.wound_firer_side(row.parasite);
                    self.push_combat_wound(row.host, row.parasite, seat, dealt);
                    // Reveal once here; advance_projectiles clears this wound row.
                    self.abilities_on_wound(hi, dealt);
                }
                // Pre-clear: tick_status runs before advance_projectiles wipe.
                self.observe_hit_pre_clear(hi, before, after, row.parasite);
                if before > 0 && after == 0 {
                    // The parasite lets go before the wreck explodes.
                    self.defer_death_chain(|b| {
                        b.combat_fell(hi, 0);
                        b.record_campaign_event(super::super::CampaignEvent::Destroyed {
                            id: row.host,
                            attacker: row.parasite,
                        });
                        let organic = b.abilities.rows.get(hi).is_some_and(|r| r.organic);
                        let _ = b.abilities_note_kill(row.parasite, row.host, organic);
                        b.uninfest_at(i, false);
                    });
                    continue;
                }
            }
            self.control.status.parasites[i].cooldown = row.period.max(1);
            i += 1;
        }
    }

    pub(in crate::battle) fn release_recycled_host(&mut self, host: u32) -> u32 {
        let Some(index) = self
            .control
            .status
            .parasites
            .iter()
            .position(|link| link.host == host && link.parasite != 0)
        else {
            return 0;
        };
        let id = self.control.status.parasites[index].parasite;
        let Some(pi) = self.index_of(id).filter(|&i| self.units[i].hp > 0) else {
            return 0;
        };
        let refund = self.roster_recycling_value(pi);
        self.uninfest_at(index, false);
        const FORCED_RELEASE_TICKS: u32 = 50;
        let until = self.tick.saturating_add(FORCED_RELEASE_TICKS);
        self.agents[pi].disabled_until = self.agents[pi].disabled_until.max(until);
        refund
    }

    fn uninfest_at(&mut self, index: usize, sonic: bool) {
        use super::super::turret::DriveTurn;
        let link = self.control.status.parasites.remove(index);
        let Some(hi) = self.index_of(link.host) else {
            return;
        };
        self.agents[hi].gripped = false;
        let Some(pi) = self.index_of(link.parasite) else {
            return;
        };
        if self.units[pi].hp <= 0 {
            return;
        }

        let heading = DriveTurn::heading(self.body_yaw32(link.host).unwrap_or(0));
        let octant = (heading.wrapping_add(4096) >> 13) as usize;
        let side = if octant <= 2 {
            heading.wrapping_add(16384)
        } else {
            heading.wrapping_sub(16384)
        };
        let first = (side.wrapping_add(4096) >> 13) as usize;
        let (x, y) = (self.units[hi].x, self.units[hi].y);
        self.ensure_occupancy();
        if self.units[hi].hp <= 0 {
            // Culling normally frees this cell later in the same step.
            self.occ_clear_unit_cells(hi);
        }
        let free = |(cx, cy)| self.in_bounds(cx, cy) && self.passable_for(cx, cy, link.parasite);
        const DIR: [(i32, i32); 8] = [
            (0, -1),
            (1, -1),
            (1, 0),
            (1, 1),
            (0, 1),
            (-1, 1),
            (-1, 0),
            (-1, -1),
        ];
        let destination = if self.units[hi].hp <= 0 && free((x, y)) {
            Some((x, y))
        } else {
            (0..8)
                .map(|j| DIR[(first + j) % 8])
                .map(|(dx, dy)| (x + dx, y + dy))
                .find(|&cell| free(cell))
                .or_else(|| self.nearest_open_toward(x, y, link.parasite))
        };
        let Some(cell) = destination else {
            self.units[pi].hp = 0;
            return;
        };
        (self.units[pi].x, self.units[pi].y) = cell;
        self.occ_dirty = true;
        self.set_rolling_heading(pi, DriveTurn::yaw_from_raw(side));
        self.agents[pi].reentered = core::num::NonZeroU32::new(self.tick);
        self.emerge(link.parasite);
        if sonic && link.paralyzes {
            let rof = self.agents[pi].spec.map_or(0, |spec| spec.rof);
            self.agents[pi].disabled_until = self.tick.saturating_add(u32::from(rof) * 3);
        }
    }

    fn tick_temporal(&mut self) {
        if self.control.status.temporal_victims.is_empty() {
            return;
        }
        // One pass over links (sorted by attacker): keep only living aimers,
        // accumulate damage into temporal_scratch by victim — no per-victim link rescan.
        self.control.status.temporal_scratch.clear();
        let mut w = 0usize;
        let n = self.control.status.temporal_links.len();
        for i in 0..n {
            let l = self.control.status.temporal_links[i];
            let Some(ai) = self.index_of(l.attacker) else {
                continue;
            };
            if self.units[ai].hp <= 0 || self.chrono_frozen(ai) {
                continue;
            }
            let Some(vi) = self.index_of(l.victim) else {
                continue;
            };
            if self.units[vi].hp <= 0 {
                continue;
            }
            // Baseline TemporalTrait: release when attacker no longer aims this victim.
            // Lost aim drops the link with no erase damage this tick (expire warp only).
            let aiming = matches!(
                self.agents[ai].order,
                Order::Attack { target } if target == l.victim
            ) || matches!(
                self.agents[ai].order,
                Order::Guard { target } if target == l.victim
            );
            if !aiming {
                continue;
            }
            self.control.status.temporal_links[w] = l;
            w = w.saturating_add(1);
            // Upsert scratch by victim id (sorted).
            match self
                .control
                .status
                .temporal_scratch
                .binary_search_by_key(&l.victim, |e| e.0)
            {
                Ok(j) => {
                    self.control.status.temporal_scratch[j].1 =
                        self.control.status.temporal_scratch[j]
                            .1
                            .saturating_add(l.damage.max(0));
                    self.control.status.temporal_scratch[j].2 =
                        self.control.status.temporal_scratch[j].2.saturating_add(1);
                }
                Err(j) => self
                    .control
                    .status
                    .temporal_scratch
                    .insert(j, (l.victim, l.damage.max(0), 1)),
            }
        }
        self.control.status.temporal_links.truncate(w);

        let mut i = 0;
        while i < self.control.status.temporal_victims.len() {
            let victim_id = self.control.status.temporal_victims[i].id;
            let Some(vi) = self.index_of(victim_id) else {
                self.temporal_drop_victim(victim_id);
                continue;
            };
            if self.units[vi].hp <= 0 {
                self.temporal_drop_victim(victim_id);
                continue;
            }
            let scratch = self
                .control
                .status
                .temporal_scratch
                .binary_search_by_key(&victim_id, |e| e.0)
                .ok()
                .map(|j| self.control.status.temporal_scratch[j]);
            let Some((_, total, live_attackers)) = scratch else {
                self.temporal_drop_victim(victim_id);
                continue;
            };
            if live_attackers == 0 {
                self.temporal_drop_victim(victim_id);
                continue;
            }
            self.control.status.temporal_victims[i].attackers = live_attackers;
            self.control.status.temporal_victims[i].erase_ticks =
                self.control.status.temporal_victims[i]
                    .erase_ticks
                    .saturating_sub(total);
            if self.control.status.temporal_victims[i].erase_ticks <= 0 {
                self.emit_visual(vi, super::super::CombatVisualKind::WarpAway);
                // Erasure removes the victim whole. Its death weapon stays
                // silent, and an attached charge vanishes with it.
                self.take_charge(victim_id);
                let before = self.units[vi].hp;
                self.units[vi].hp = 0;
                if before > 0 {
                    let attacker = self
                        .control
                        .status
                        .temporal_links
                        .iter()
                        .find(|l| l.victim == victim_id)
                        .map(|l| l.attacker)
                        .unwrap_or(0);
                    let seat = self.wound_firer_side(attacker);
                    self.push_combat_wound(victim_id, attacker, seat, before);
                    self.abilities_on_damage(vi);
                    self.observe_hit_pre_clear(vi, before, 0, attacker);
                    self.record_campaign_event(super::super::CampaignEvent::Destroyed {
                        id: victim_id,
                        attacker,
                    });
                    let _ = self.abilities_note_kill(attacker, victim_id, true);
                }
                self.temporal_drop_victim(victim_id);
                continue;
            }
            i += 1;
        }
    }

    fn temporal_drop_victim(&mut self, victim: u32) {
        self.control
            .status
            .temporal_victims
            .retain(|v| v.id != victim);
        self.control
            .status
            .temporal_links
            .retain(|l| l.victim != victim);
    }

    fn temporal_forget(&mut self, id: u32) {
        // Single in-place walk: no scratch collect / second link scan.
        let mut i = 0;
        while i < self.control.status.temporal_links.len() {
            let link = self.control.status.temporal_links[i];
            if link.attacker != id && link.victim != id {
                i += 1;
                continue;
            }
            let dec_victim = (link.attacker == id).then_some(link.victim);
            self.control.status.temporal_links.remove(i);
            if let Some(v) = dec_victim {
                if let Ok(vi) = self
                    .control
                    .status
                    .temporal_victims
                    .binary_search_by_key(&v, |e| e.id)
                {
                    let left = self.control.status.temporal_victims[vi]
                        .attackers
                        .saturating_sub(1);
                    if left == 0 {
                        self.control.status.temporal_victims.remove(vi);
                    } else {
                        self.control.status.temporal_victims[vi].attackers = left;
                    }
                }
            }
        }
        if let Ok(vi) = self
            .control
            .status
            .temporal_victims
            .binary_search_by_key(&id, |e| e.id)
        {
            self.control.status.temporal_victims.remove(vi);
        }
    }

    fn temporal_release_attacker(&mut self, attacker: u32) {
        let victim = self
            .control
            .status
            .temporal_links
            .iter()
            .find(|l| l.attacker == attacker)
            .map(|l| l.victim);
        self.control
            .status
            .temporal_links
            .retain(|l| l.attacker != attacker);
        if let Some(v) = victim {
            if let Ok(i) = self
                .control
                .status
                .temporal_victims
                .binary_search_by_key(&v, |e| e.id)
            {
                let left = self.control.status.temporal_victims[i]
                    .attackers
                    .saturating_sub(1);
                if left == 0 {
                    self.control.status.temporal_victims.remove(i);
                } else {
                    self.control.status.temporal_victims[i].attackers = left;
                }
            }
        }
    }

    /// Live centre in leptons, relative to the centre of map cell (0, 0).
    pub fn object_center(&self, id: u32) -> Option<[i32; 3]> {
        let i = self.index_of(id)?;
        let unit = &self.units[i];
        (unit.hp > 0 && !unit.in_parasite_limbo()).then(|| self.object_center_256(i))
    }

    pub(in crate::battle) fn object_center_256(&self, ui: usize) -> [i32; 3] {
        let (mut pos, _) = self.surface_position_at(ui);
        pos[2] += self.agents[ui].motion.air_height.min(i32::MAX as u32 / 2) as i32;
        if self.units[ui].kind == KIND_BASE
            && let Some((width, height)) = self.structure_size(self.units[ui].id)
        {
            pos[0] += (width - 1) * 128;
            pos[1] += (height - 1) * 128;
        }
        pos
    }

    fn player_detects_charge(&self, ti: usize) -> bool {
        let point = self.object_center_256(ti);
        self.control
            .status
            .bomb_detectors
            .iter()
            .any(|&(id, sight)| {
                let Some(ui) = self.index_of(id) else {
                    return false;
                };
                if self.units[ui].hp <= 0 || self.units[ui].side != SIDE_PLAYER {
                    return false;
                }
                let detector = self.object_center_256(ui);
                let distance2 = (0..3)
                    .map(|axis| {
                        let d = i64::from(point[axis]) - i64::from(detector[axis]);
                        d * d
                    })
                    .sum::<i64>();
                distance2 < (i64::from(sight) * 256).pow(2)
            })
    }

    fn detonate_attached_charge(&mut self, i: usize, ti: usize) {
        // The host lets go of its charge first. A bomber that dies in this
        // blast can still arm one of its own.
        let row = self.control.status.ivan.remove(i);
        if self.status_blocks_demolition(row.target) {
            return;
        }
        self.queue_charge(ti, row.attacker, row.owner);
        self.resolve_death_chain();
    }

    /// Take the charge off its host. Returns the planter and its side.
    pub(in crate::battle) fn take_charge(&mut self, host: u32) -> Option<(u32, u8)> {
        let rows = &mut self.control.status.ivan;
        let i = rows.binary_search_by_key(&host, |e| e.target).ok()?;
        let row = rows.remove(i);
        Some((row.attacker, row.owner))
    }

    fn tick_ivan(&mut self) {
        if self.control.status.ivan.is_empty() {
            return;
        }
        let refresh = self.control.status.bomb_refresh == 0;
        if refresh {
            self.control.status.bomb_refresh = 45;
        } else {
            self.control.status.bomb_refresh -= 1;
        }
        let mut i = 0;
        while i < self.control.status.ivan.len() {
            let row = self.control.status.ivan[i];
            let Some(ti) = self.index_of(row.target) else {
                self.control.status.ivan.remove(i);
                continue;
            };
            if self.units[ti].hp <= 0 {
                // Death (non-plant) detonates splash via the bound charge warhead.
                self.detonate_attached_charge(i, ti);
                i = self.next_charge(row.target);
                continue;
            }
            if refresh {
                let visible = row.owner == SIDE_PLAYER || self.player_detects_charge(ti);
                self.control.status.ivan[i].visible_to_player = visible;
            }
            // Timer.tick: decrement then fire when remaining hits 0 this step.
            let left = row.until.saturating_sub(1);
            self.control.status.ivan[i].until = left;
            if left > 0 {
                i += 1;
                continue;
            }
            self.detonate_attached_charge(i, ti);
            i = self.next_charge(row.target);
        }
    }

    /// A blast can use up charges on either side of the one that caused it.
    fn next_charge(&self, host: u32) -> usize {
        self.control
            .status
            .ivan
            .partition_point(|row| row.target <= host)
    }

    fn tick_delay_kills(&mut self) {
        if self.control.status.delay_kills.is_empty() {
            return;
        }
        let now = self.tick;
        let mut i = 0;
        while i < self.control.status.delay_kills.len() {
            let row = self.control.status.delay_kills[i];
            let Some(ti) = self.index_of(row.id) else {
                self.control.status.delay_kills.remove(i);
                continue;
            };
            if self.units[ti].hp <= 0 {
                self.control.status.delay_kills.remove(i);
                continue;
            }
            if now < row.until {
                i += 1;
                continue;
            }
            if self.status_invulnerable(row.id) {
                // Hold fuse while invulnerable; retry next tick.
                i += 1;
                continue;
            }
            self.control.status.delay_kills.remove(i);
            let before = self.units[ti].hp;
            self.units[ti].hp = 0;
            if before > 0 {
                let seat = self.wound_firer_side(row.attacker);
                self.push_combat_wound(row.id, row.attacker, seat, before);
                self.abilities_on_damage(ti);
                self.observe_hit_pre_clear(ti, before, 0, row.attacker);
                self.combat_fell(ti, 0);
                self.record_campaign_event(super::super::CampaignEvent::Destroyed {
                    id: row.id,
                    attacker: row.attacker,
                });
                let _ = self.abilities_note_kill(row.attacker, row.id, false);
            }
        }
    }

    fn tick_drains(&mut self) {
        if self.control.status.drains.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.control.status.drains.len() {
            let row = self.control.status.drains[i];
            let drop = row.stopping
                || match (self.index_of(row.attacker), self.index_of(row.victim)) {
                    (Some(ai), Some(ti))
                        if self.units[ai].hp > 0
                            && self.units[ti].hp > 0
                            && self.units[ai].side != self.units[ti].side =>
                    {
                        let dist = chebyshev(
                            self.units[ai].x,
                            self.units[ai].y,
                            self.units[ti].x,
                            self.units[ti].y,
                        );
                        let station = self.drain_station(ai, ti, 1);
                        if let Some(spot) = station {
                            spot != (self.units[ai].x, self.units[ai].y)
                                || !matches!(self.agents[ai].order,
                                    Order::Attack { target } | Order::Guard { target } if target == row.victim)
                        } else {
                            dist > row.range
                        }
                    }
                    _ => true,
                };
            if drop {
                self.control.status.drains.remove(i);
                continue;
            }
            let amount = self.control.status.combat.drain_money_amount;
            let delay = self.control.status.combat.drain_money_frame_delay;
            if amount > 0 && delay > 0 && self.tick >= row.next_credit {
                // Baseline: siphon only when victim is a refinery (drainable).
                // Player ledger is the only cash store on Battle; multi-seat house
                // credits remain a cross-card gap beyond player↔enemy.
                let ai = self.index_of(row.attacker).unwrap();
                let ti = self.index_of(row.victim).unwrap();
                let drainable = profile_of(&self.control.status.profiles, row.victim)
                    .map(|p| p.drainable && p.refinery)
                    .unwrap_or(false);
                if drainable {
                    let as_side = self.units[ai].side;
                    let vs_side = self.units[ti].side;
                    if as_side == SIDE_PLAYER && vs_side == SIDE_ENEMY {
                        self.grant(amount);
                    } else if as_side == SIDE_ENEMY && vs_side == SIDE_PLAYER {
                        let take = self.credits().min(amount);
                        let _ = self.spend(take);
                    }
                    self.control.status.drains[i].next_credit = self.tick.saturating_add(delay);
                }
            }
            i += 1;
        }
    }

    fn tick_magnets(&mut self) {
        let mut i = 0;
        while i < self.control.status.magnets.len() {
            let mut row = self.control.status.magnets[i];
            let Some(vi) = self
                .index_of(row.victim)
                .filter(|&vi| self.units[vi].hp > 0)
            else {
                self.control.status.magnets.remove(i);
                continue;
            };
            let bindings = &self.control.status.lift_bindings;
            let motion = bindings
                .binary_search_by_key(&row.victim, |slot| slot.id)
                .map(|index| bindings[index].motion)
                .unwrap_or_default();
            row.samples[0] = row.samples[1];
            if !row.dropping {
                let source = self.index_of(row.attacker).filter(|&ai| {
                    self.units[ai].hp > 0
                        && matches!(self.agents[ai].order,
                        Order::Attack { target } | Order::Guard { target } if target == row.victim)
                });
                if source.is_none_or(|_| self.pull_magnetic(vi, motion, &mut row)) {
                    row.dropping = true;
                    // The first free-fall step includes the ongoing descent.
                    // Released vehicles accelerate by one lepton per tick,
                    // independently of projectile gravity.
                    row.speed = motion.crash.saturating_add(motion.climb);
                }
            } else {
                let h = &mut self.agents[vi].motion.air_height;
                *h = h.saturating_sub(row.speed);
                row.speed = row.speed.saturating_add(1);
                if *h == 0 {
                    self.control.status.magnets.remove(i);
                    self.magnet_land(vi, row);
                    continue;
                }
            }
            self.control.status.magnets[i] = row;
            i += 1;
        }
    }

    /// Horizontal acceleration starts after clearing half the cruising
    /// altitude. Move in leptons and preserve offsets across cell boundaries.
    fn pull_magnetic(&mut self, vi: usize, motion: LiftMotion, row: &mut MagnetLink) -> bool {
        let v = self.units[vi];
        let (ox, oy) = row.samples[1];
        let dx = (row.landing.0 - v.x) * 256 - i32::from(ox);
        let dy = (row.landing.1 - v.y) * 256 - i32::from(oy);
        let distance = (i64::from(dx).pow(2) + i64::from(dy).pow(2)).isqrt();
        if distance == 0 {
            return true;
        }
        // Only slow down once the remaining straight-line run reaches
        // stopping distance plus the half-cell approach to the anchor.
        let braking =
            i64::from(motion.speed).saturating_pow(2) / (2 * i64::from(motion.acceleration));
        let approach = distance <= braking + 128;
        let entered = self.index_of(row.attacker).is_some_and(|i| {
            let src = self.units[i];
            (src.x, src.y) == (v.x, v.y)
        });
        // Crossing the field source requires clearance above its body.
        // Do not apply the cruise ceiling to the climb toward that obstacle.
        let clearance = if entered {
            crate::battle::LEVEL_HEIGHT / 2
        } else if distance <= 2 * 256 + 128 && !approach {
            crate::battle::LEVEL_HEIGHT
        } else {
            0
        };
        let elapsed = self.tick.saturating_sub(row.attached);
        let period = u64::from(crate::time::BASE_TICKS_PER_SECOND) * 1000;
        let phase = (u64::from(elapsed) * u64::from(motion.frequency)) % period;
        let (wave, _) = crate::battle::projectiles::phase_wave((phase * 8192 / period) as usize);
        let wobble = wave * i64::from(motion.deviation) / crate::battle::projectiles::WAVE_SCALE;
        let target = if approach {
            motion.cruise - motion.cruise / 4
        } else {
            (i64::from(motion.cruise) + i64::from(clearance) + wobble)
                .clamp(i64::from(motion.cruise / 2), i64::from(u32::MAX)) as u32
        };
        let h = &mut self.agents[vi].motion.air_height;
        *h = if *h < target {
            h.saturating_add(motion.climb).min(target)
        } else {
            h.saturating_sub(motion.climb).max(target)
        };
        if *h <= motion.cruise / 2 && row.speed == 0 {
            return false;
        }
        if approach {
            let half = motion.speed.div_ceil(2);
            row.speed = if row.speed > half {
                row.speed
                    .saturating_sub(motion.acceleration.saturating_mul(3).div_ceil(2))
                    .max(1)
            } else {
                half
            };
        } else {
            row.speed = row
                .speed
                .saturating_add(motion.acceleration)
                .min(motion.speed);
        }
        let pace = if distance <= i64::from(motion.speed) * 2 {
            distance
        } else {
            i64::from(row.speed).min(distance)
        };
        let step =
            |d: i32| ((i64::from(d.abs()) * pace + distance / 2) / distance) as i32 * d.signum();
        let x = i32::from(ox) + step(dx);
        let y = i32::from(oy) + step(dy);
        let (cx, cy) = ((x + 128).div_euclid(256), (y + 128).div_euclid(256));
        if (cx, cy) != (0, 0) {
            let Some(next) = self.cell_index(v.x + cx, v.y + cy) else {
                return true;
            };
            if self.layer_mark(next, MOBILITY_FLY) != 0 {
                return true;
            }
            self.occ_clear_unit_cells(vi);
            self.set_layer_mark(next, MOBILITY_FLY, vi as u32 + 1);
            self.units[vi].x += cx;
            self.units[vi].y += cy;
            self.invalidate_targeting_index();
        }
        row.samples = [
            (
                (i32::from(ox) - cx * 256) as i16,
                (i32::from(oy) - cy * 256) as i16,
            ),
            ((x - cx * 256) as i16, (y - cy * 256) as i16),
        ];
        pace >= distance
    }

    fn magnet_land(&mut self, vi: usize, row: MagnetLink) {
        clear_orders_at(self, vi);
        // Crush infantry on the landing cell. As under a set of tracks, their
        // death weapons and attached charges do not go off.
        let (x, y) = (self.units[vi].x, self.units[vi].y);
        self.control.status.crush_scratch.clear();
        if self
            .cell_index(x, y)
            .is_some_and(|c| self.mark_is_living_infantry(self.layer_mark(c, MOBILITY_LAND)))
        {
            for (ui, u) in self.units.iter().enumerate() {
                if ui != vi
                    && u.hp > 0
                    && u.x == x
                    && u.y == y
                    && u.kind == KIND_INFANTRY
                    && self.agents[ui].mobility != MOBILITY_FLY
                {
                    self.control.status.crush_scratch.push(u.id);
                }
            }
        }
        let attacker = self.units[vi].id;
        let seat = self.units[vi].side;
        let mut ids = core::mem::take(&mut self.control.status.crush_scratch);
        for &id in ids.iter() {
            if let Some(ti) = self.index_of(id) {
                let before = self.units[ti].hp;
                self.units[ti].hp = 0;
                if before > 0 {
                    self.occ_clear_unit_cells(ti);
                    self.push_combat_wound(id, attacker, seat, before);
                    self.abilities_on_damage(ti);
                    self.observe_hit_pre_clear(ti, before, 0, attacker);
                    self.take_charge(id);
                    self.record_campaign_event(super::super::CampaignEvent::Destroyed {
                        id,
                        attacker,
                    });
                    let _ = self.abilities_note_kill(attacker, id, false);
                }
            }
        }
        ids.clear();
        self.control.status.crush_scratch = ids;
        let victim = self.units[vi];
        if !self.set_mobility(victim.id, row.restore_mobility) {
            self.occ_clear_unit_cells(vi);
            self.units[vi].hp = 0;
            let side = self
                .index_of(row.attacker)
                .map_or(super::super::SIDE_NEUTRAL, |i| self.units[i].side);
            self.push_combat_wound(victim.id, row.attacker, side, victim.hp);
            self.observe_hit_pre_clear(vi, victim.hp, 0, row.attacker);
            self.record_campaign_event(super::super::CampaignEvent::Destroyed {
                id: victim.id,
                attacker: row.attacker,
            });
            self.abilities_note_kill(row.attacker, victim.id, false);
        }
    }

    fn tick_poison(&mut self) {
        if self.control.status.poison.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.control.status.poison.len() {
            let row = self.control.status.poison[i];
            let Some(ui) = self.index_of(row.id) else {
                self.control.status.poison.remove(i);
                continue;
            };
            if self.units[ui].hp <= 0 || self.status_immune_poison(row.id) {
                self.control.status.poison.remove(i);
                continue;
            }
            let tick_dmg = i32::from(row.per_tick.min(row.remaining));
            if tick_dmg > 0 {
                let before = self.units[ui].hp;
                let after = (before - tick_dmg).max(0);
                self.units[ui].hp = after;
                let dealt = before.saturating_sub(after);
                if dealt > 0 {
                    // Continuous poison keeps source seat while attacker lives.
                    let seat = self.wound_firer_side(row.attacker);
                    self.push_combat_wound(row.id, row.attacker, seat, dealt);
                    self.abilities_on_wound(ui, dealt);
                }
                self.observe_hit_pre_clear(ui, before, after, row.attacker);
                if before > 0 && after == 0 {
                    self.combat_fell(ui, 0);
                    self.record_campaign_event(super::super::CampaignEvent::Destroyed {
                        id: row.id,
                        attacker: row.attacker,
                    });
                    let _ = self.abilities_note_kill(row.attacker, row.id, false);
                }
            }
            let left = row.remaining.saturating_sub(row.per_tick);
            if left == 0 || self.units[ui].hp <= 0 {
                self.control.status.poison.remove(i);
                continue;
            }
            self.control.status.poison[i].remaining = left;
            i += 1;
        }
    }

    fn tick_invuln(&mut self) {
        if self.control.status.invuln.is_empty() {
            return;
        }
        let now = self.tick;
        let rng = &mut self.scenario_rng;
        self.control.status.invuln.retain_mut(|e| {
            if now >= e.until {
                return false;
            }
            if let Some(tint) = &mut e.tint {
                tint.visit(now, e.until - now, || rng.range(0..=10));
            }
            true
        });
    }

    pub(in super::super) fn parasite_attached(&self, host: u32) -> bool {
        self.control
            .status
            .parasites
            .binary_search_by_key(&host, |e| e.host)
            .is_ok()
    }

    pub(in crate::battle) fn status_sonic_hit(&mut self, ai: usize, ti: usize) -> bool {
        let Some(host) = self.units.get(ti).map(|u| u.id) else {
            return false;
        };
        let links = &self.control.status.parasites;
        let Ok(i) = links.binary_search_by_key(&host, |e| e.host) else {
            return false;
        };
        if links[i].parasite == 0 {
            return false;
        }
        self.uninfest_at(i, true);
        if ai < self.agents.len()
            && matches!(self.agents[ai].order,
            Order::Attack { target } | Order::Guard { target } if target == host)
        {
            clear_orders_at(self, ai);
            self.agents[ai].explicit_fire = None;
        }
        true
    }
}

fn profile_of(profiles: &[UnitProfile], id: u32) -> Option<UnitProfile> {
    profiles
        .binary_search_by_key(&id, |e| e.id)
        .ok()
        .map(|i| profiles[i])
}

fn upsert_profile(profiles: &mut Vec<UnitProfile>, row: UnitProfile) {
    match profiles.binary_search_by_key(&row.id, |e| e.id) {
        Ok(i) => profiles[i] = row,
        Err(i) => profiles.insert(i, row),
    }
}

fn upsert_immunity(immunities: &mut Vec<Immunity>, row: Immunity) {
    match immunities.binary_search_by_key(&row.id, |e| e.id) {
        Ok(i) => immunities[i] = row,
        Err(i) => immunities.insert(i, row),
    }
}

#[cfg(test)]
mod tests {
    use super::super::warheads::{CombatDamage, WarheadEffects};
    use super::*;
    use crate::battle::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit, UnitSpec, default_hp,
    };
    use alloc::vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    #[test]
    fn uniform_copies_the_apparent_house_and_rank_follows_the_viewer() {
        use crate::battle::{UnitAbilityBind, VeteranLevel};
        let units = [SIDE_PLAYER, SIDE_ENEMY, 5, 4, SIDE_PLAYER]
            .into_iter()
            .enumerate()
            .map(|(i, side)| Unit {
                id: i as u32 + 1,
                side,
                kind: if i == 4 { KIND_BASE } else { KIND_INFANTRY },
                hp: 100,
                x: i as i32 + 1,
                y: 2,
            })
            .collect();
        let mut b = Battle::new(12, 8, units, open(12, 8));
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 1), (SIDE_ENEMY, 2), (5, 2), (4, 1)]));
        b.abilities.globals.infantry_disguise[1] = 9;
        for id in 1..=4 {
            let spy = matches!(id, 2 | 3);
            assert!(b.configure_abilities(
                id,
                UnitAbilityBind {
                    can_disguise: spy,
                    perma_disguise: spy,
                    house_side: 1,
                    type_key: id as u16 + 10,
                    trainable: true,
                    cost: 100,
                    initial_level: VeteranLevel::Elite,
                    ..Default::default()
                }
            ));
        }
        // A default uniform belongs to the actual owner. It does not pass as our side.
        assert_eq!(b.infantry_uniform(2).unwrap().as_type, 9);
        assert_eq!(b.disclosed_infantry_type(SIDE_PLAYER, 1), Some(9));
        assert_eq!(b.disclosed_infantry_type(5, 1), None);
        assert!(b.insignia_for(SIDE_PLAYER, 2).is_some());
        assert!(b.status_mark_disguise(1, 0));
        assert_eq!(b.infantry_uniform(2).unwrap().as_side, Some(SIDE_PLAYER));
        assert_eq!(b.infantry_uniform(2).unwrap().as_type, 11);
        assert!(b.insignia_for(SIDE_ENEMY, 2).is_some());
        assert!(b.insignia_for(5, 2).is_some());
        assert!(b.insignia_for(4, 2).is_none());
        assert!(b.insignia_for(SIDE_PLAYER, 2).is_none());
        assert!(b.body_visible_at(SIDE_PLAYER, 1));
        assert!(b.status_mark_disguise(2, 1));
        assert_eq!(b.infantry_uniform(3).unwrap().as_side, Some(SIDE_PLAYER));
        assert_eq!(b.infantry_uniform(3).unwrap().as_type, 11);
        assert!(b.insignia_for(SIDE_PLAYER, 3).is_none());
        assert!(b.configure_sensors(5, false, 0, true, 5, false, 1, 1));
        b.tick_detection();
        assert!(b.disguise_detected_by(SIDE_PLAYER, 2));
        assert!(b.insignia_for(SIDE_PLAYER, 2).is_some());
        assert_eq!(b.disclosed_infantry_type(SIDE_PLAYER, 1), Some(11));
    }

    #[test]
    fn an_ineligible_member_does_not_block_later_units() {
        let mut units: Vec<_> = (1..=182)
            .map(|id| {
                u(
                    id,
                    SIDE_PLAYER,
                    KIND_TANK,
                    (id % 32) as i32,
                    (id / 32) as i32,
                )
            })
            .collect();
        units.push(u(183, SIDE_ENEMY, KIND_INFANTRY, 95, 95));
        let mut b = Battle::new(96, 96, units, open(96, 96));
        let ids: Vec<_> = (1..=182).collect();
        assert!(b.status_berserk_start(127, 10));
        assert_eq!(b.order_move(&ids, 60, 60, false), 181);
        assert!(!matches!(b.agents[127].order, Order::Move { .. }));
        assert!(matches!(b.agents[181].order, Order::Move { .. }));
        assert_eq!(b.order_move(&ids, 62, 62, true), 181);
        assert_eq!(b.unit_order_depth(128), 0);
        assert_eq!(b.unit_order_depth(182), 1);
    }

    #[test]
    fn magnetic_lift_moves_air_reservation_and_restores_original_drive() {
        use crate::battle::MOBILITY_AMPHIBIOUS;
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_TANK, 1, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 6, 1),
            ],
            open(10, 4),
        );
        assert!(b.set_mobility(2, MOBILITY_AMPHIBIOUS));
        b.configure_magnetic_motion(2, [24, 8, 32, 8, 4, 0, 0]);
        b.agents[0].order = Order::Attack { target: 2 };
        assert!(b.status_magnetic_acquire(0, 1, 5000));
        assert_eq!(b.order_move(&[2], 7, 1, false), 0);
        for _ in 0..3 {
            b.tick_status();
        }
        assert_eq!(b.air_height(2), 24);
        assert_eq!(b.units[1].x, 6);
        for _ in 0..7 {
            b.tick_status();
        }
        assert_eq!(b.units[1].x, 5);
        let dest = b.cell_index(5, 1).unwrap();
        assert_eq!(b.layer_mark(dest, MOBILITY_FLY), 2);
        assert_eq!(b.layer_mark(dest, MOBILITY_LAND), 0);
        b.agents[0].order = Order::Idle;
        for _ in 0..8 {
            b.tick_status();
        }
        assert_eq!(b.air_height(2), 0);
        assert_eq!(b.agents[1].mobility, MOBILITY_AMPHIBIOUS);
        assert_eq!(b.layer_mark(dest, MOBILITY_FLY), 0);
        assert_eq!(b.layer_mark(dest, MOBILITY_LAND), 2);
    }

    #[test]
    fn magnetic_pull_accelerates_while_climbing_and_crosses_the_emitter() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 6, 1),
            ],
            open(10, 4),
        );
        b.configure_magnetic_motion(2, [500, 5, 14, 2, 5, 40, 150]);
        b.agents[0].order = Order::Attack { target: 2 };
        assert!(b.status_magnetic_acquire(0, 1, 5000));
        for _ in 0..50 {
            b.tick_status();
        }
        assert_eq!(b.air_height(2), 250);
        assert_eq!(b.magnet_samples(2).unwrap()[1], (0, 0));
        b.tick_status();
        assert_eq!(b.air_height(2), 255);
        assert_eq!(b.magnet_samples(2).unwrap()[1], (-2, 0));
        for _ in 0..180 {
            b.tick_status();
        }
        assert_eq!((b.units[1].x, b.units[1].y), (1, 1));
        assert_eq!(b.air_height(2), 0);
        assert!(!b.is_magnet_lifted(2));
    }

    #[test]
    fn berserk_expires_and_clears_orders() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 1),
            ],
            open(6, 4),
        );
        let ti = b.index_of(2).unwrap();
        b.agents[ti].order = Order::Attack { target: 1 };
        assert!(b.status_berserk_start(ti, 3));
        assert!(b.is_berserk(2));
        assert!(matches!(b.agents[ti].order, Order::Idle));
        assert!(
            b.agents[ti].hunting,
            "a new berserk mission starts on the next visit"
        );
        b.tick_status();
        b.tick_status();
        assert!(b.is_berserk(2));
        b.agents[ti].order = Order::Attack { target: 1 };
        b.agents[ti].scan.firing_at_id = 1;
        b.tick_status();
        assert!(!b.is_berserk(2));
        assert!(b.agents[ti].hunting);
        assert_eq!(b.agents[ti].order, Order::Idle);
        assert_eq!(b.agents[ti].scan.firing_at_id, 0);
        assert_eq!(b.agents[ti].scan.visit, b.tick);
        assert!(matches!(
            b.agents[ti].maneuver,
            crate::battle::maneuvers::Maneuver::None
        ));
    }

    #[test]
    fn repeated_gas_refreshes_time_and_expiry_consults_the_current_controller() {
        use crate::battle::SIDE_NEUTRAL;
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, 4, KIND_TANK, 2, 0),
                u(4, SIDE_NEUTRAL, KIND_INFANTRY, 3, 0),
                u(5, 4, KIND_TANK, 4, 0),
            ],
            open(5, 1),
        );
        assert!(b.set_skirmish_seats([
            (SIDE_PLAYER, 1, false),
            (SIDE_ENEMY, 2, false),
            (4, 2, true)
        ]));
        for i in 1..5 {
            b.psychedelic_hit(SIDE_PLAYER, Some(0), i, 2);
            assert!(b.is_berserk(b.units[i].id));
        }
        b.tick_status();
        b.agents[1].order = Order::Attack { target: 3 };
        b.agents[1].scan.visit = 27;
        b.psychedelic_hit(SIDE_PLAYER, Some(0), 1, 3);
        assert_eq!(b.agents[1].order, Order::Attack { target: 3 });
        assert_eq!(b.agents[1].scan.visit, 27);
        b.units[4].side = SIDE_ENEMY;
        b.tick_status();
        assert!(b.agents[2].hunting, "computer seat resumes Hunt");
        assert!(!b.agents[3].hunting, "passive map owner");
        assert!(!b.agents[4].hunting, "transferred to a human");
        b.tick_status();
        assert!(b.is_berserk(2));
        b.tick_status();
        assert!(!b.is_berserk(2));
        assert!(!b.agents[1].hunting, "remote human returns to Guard");
        assert_eq!(b.agents[1].order, Order::Idle);
    }

    #[test]
    fn gas_receiver_checks_its_own_house_link_and_immunity() {
        use crate::battle::SIDE_NEUTRAL;
        let mut b = Battle::new(
            7,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_NEUTRAL, KIND_INFANTRY, 1, 0),
                u(3, SIDE_NEUTRAL, KIND_INFANTRY, 2, 0),
                u(4, SIDE_ENEMY, KIND_BASE, 3, 0),
                u(5, SIDE_ENEMY, KIND_TANK, 4, 0),
                u(6, SIDE_PLAYER, KIND_TANK, 5, 0),
                u(7, SIDE_ENEMY, KIND_TANK, 6, 0),
            ],
            open(7, 1),
        );
        b.set_campaign(true);
        b.configure_mission_houses(Some(10), [(20, 10), (10, 30)]);
        b.assign_mission_house(2, 20);
        b.assign_mission_house(3, 30);
        assert!(b.configure_status(5, 1, true, false, true, true, false, true, false));
        for i in 0..7 {
            b.psychedelic_hit(SIDE_PLAYER, Some(0), i, 300);
            assert_eq!(
                b.is_berserk(b.units[i].id),
                matches!(i, 2 | 6),
                "receiver {i}"
            );
        }
        // The vehicle that fired has since changed sides.
        b.units[0].side = SIDE_ENEMY;
        b.psychedelic_hit(SIDE_PLAYER, Some(0), 5, 300);
        assert!(!b.is_berserk(6));
    }

    #[test]
    fn temporal_link_drops_when_attacker_stops_aiming() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 1),
            ],
            open(8, 4),
        );
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 5 * 256,
                damage: 50,
                rof: 1,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        // Real spawn HP (tank default); do not rewrite unit HP to mask interrupt bugs.
        let hp_spawn = b.units[ti].hp;
        assert!(hp_spawn > 0);
        b.agents[ai].order = Order::Attack { target: 2 };
        assert!(b.status_temporal_acquire(ai, ti));
        assert!(b.is_warped(2));
        assert_eq!(
            b.units[ti].hp, hp_spawn,
            "warp acquire must not change hit points"
        );
        // One erase tick burns budget only; HP stays at the real pre-interrupt value.
        b.tick_status();
        assert!(b.is_warped(2));
        assert_eq!(b.units[ti].hp, hp_spawn);
        let hp_before_interrupt = b.units[ti].hp;
        // Interrupt: attacker goes Idle → link must release next tick without HP change.
        b.agents[ai].order = Order::Idle;
        b.tick_status();
        assert!(
            !b.is_warped(2),
            "chrono link must interrupt when aim is lost"
        );
        assert_eq!(
            b.units[ti].hp, hp_before_interrupt,
            "interrupt must keep real pre-interrupt HP"
        );
    }

    #[test]
    fn a_target_of_a_chrono_weapon_cannot_be_repaired() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 1),
            ],
            open(8, 4),
        );
        b.units[1].hp = 20;
        b.restore_health(2, 5);
        assert_eq!(b.units[1].hp, 25);
        assert!(b.status_temporal_acquire(0, 1));
        assert!(b.is_warped(2));
        b.restore_health(2, 5);
        assert_eq!(b.units[1].hp, 25);
    }

    #[test]
    fn temporal_erases_after_budget() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 1),
            ],
            open(8, 4),
        );
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 5 * 256,
                damage: 50,
                rof: 1,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 10,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        b.agents[ai].order = Order::Attack { target: 2 };
        assert!(b.status_temporal_acquire(ai, ti));
        assert!(b.is_warped(2));
        // erase = 10 * 10 = 100; damage 50 → 2 ticks.
        b.tick_status();
        assert!(b.units[b.index_of(2).unwrap()].hp > 0);
        b.tick_status();
        assert!(
            b.combat_visuals()
                .iter()
                .any(|e| e.target == 2 && e.kind == crate::battle::CombatVisualKind::WarpAway)
        );
        assert!(
            b.index_of(2).is_none() || b.units[b.index_of(2).unwrap()].hp == 0,
            "temporal erase should kill"
        );
    }

    #[test]
    fn erasure_takes_an_attached_charge_with_it() {
        let units = [(1, SIDE_PLAYER), (2, SIDE_ENEMY), (3, SIDE_ENEMY)].map(|(id, side)| Unit {
            id,
            side,
            kind: KIND_INFANTRY,
            hp: 100,
            x: id as i32,
            y: 0,
        });
        let mut b = Battle::new(5, 1, units.to_vec(), vec![false; 5]);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 5 * 256,
                damage: 500,
                rof: 1,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        let arm = WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        };
        assert!(b.warhead_hit(0, 1, 0, 0, Some(arm)).applied_special);
        b.agents[0].order = Order::Attack { target: 2 };
        assert!(b.status_temporal_acquire(0, 1));
        // Ten times the strength goes in two steps, long before the fuse.
        b.tick_status();
        assert!(b.units[1].hp > 0 && b.has_ivan_charge(2));
        b.tick_status();
        assert_eq!(b.units[1].hp, 0);
        assert!(!b.has_ivan_charge(2));
        b.cull_dead();
        assert_eq!(
            b.units.iter().map(|u| (u.id, u.hp)).collect::<Vec<_>>(),
            [(1, 100), (3, 100)]
        );
        assert!(b.impacts().is_empty());
    }

    #[test]
    fn a_vehicle_eaten_from_inside_fires_its_death_weapon_at_the_parasite() {
        use crate::battle::{CrashPayload, UnitAbilityBind};
        use crate::combat::debris::Blast;
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 1),
                u(3, SIDE_ENEMY, KIND_TANK, 2, 1),
                u(4, SIDE_ENEMY, KIND_TANK, 7, 1),
            ],
            open(8, 4),
        );
        let blast = Blast {
            damage: 10_000,
            verses: [1000; 11],
            spread_256: 512,
            edge_1000: 1000,
            affects_allies: true,
            ..Blast::default()
        };
        b.bind_death_payloads(
            1,
            0,
            [Some(CrashPayload {
                blast,
                ..Default::default()
            }); 2],
        );
        let bind = UnitAbilityBind {
            type_key: 1,
            explodes: true,
            ..Default::default()
        };
        assert!(b.configure_abilities(2, bind));
        assert!(b.status_infest(0, 1, 10_000, 1, false, false, false));
        for _ in 0..4 {
            b.tick_status();
        }
        assert_eq!(
            b.units.iter().map(|u| u.hp > 0).collect::<Vec<_>>(),
            [false, false, false, true]
        );
        assert_eq!(b.impacts().len(), 1);
        assert!(b.combat_visuals().iter().any(
            |v| v.target == 2 && v.kind == super::super::super::CombatVisualKind::VehicleDeath
        ));
    }

    #[test]
    fn warhead_and_status_ivan_fuse() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 1, 1),
            ],
            open(6, 4),
        );
        b.set_combat_damage(CombatDamage {
            ivan_timed_delay: 2,
            ivan_damage: 10_000,
            ..CombatDamage::default()
        });
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        let r = b.warhead_hit(
            ai,
            ti,
            0,
            0,
            Some(WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            }),
        );
        assert!(!r.detonate_normally);
        assert!(b.has_ivan_charge(2));
        b.tick_status();
        assert!(b.has_ivan_charge(2));
        b.tick_status();
        assert!(!b.has_ivan_charge(2));
        assert!(
            b.index_of(2).is_none_or(|i| b.units[i].hp <= 0),
            "ivan fuse destroys"
        );
    }

    #[test]
    fn early_damage_survives_the_combat_view_reset() {
        let mut b = Battle::new(
            16,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 15, 0),
            ],
            open(16, 2),
        );
        b.set_campaign(true);
        let ti = b.index_of(2).unwrap();
        assert!(b.status_poison(ti, 45, 1));
        let before = b.units[ti].hp;
        b.tick();
        assert!(b.combat_wounds().is_empty());
        let damage = before - b.units[b.index_of(2).unwrap()].hp;
        assert!(damage > 0);
        assert_eq!(
            b.settled_wounds(),
            &[(2, SIDE_ENEMY, KIND_INFANTRY, 1, SIDE_PLAYER, damage)]
        );
    }

    /// Cross-tick poison: seat kept, wound cleared by advance_projectiles, health once.
    #[test]
    fn poison_keeps_source_seat_pre_clear_survives_advance() {
        let mut b = Battle::new(
            4,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open(4, 2),
        );
        b.set_campaign(true);
        let ti = b.index_of(2).unwrap();
        b.units[ti].hp = 80;
        let max = b.unit_max_hp(ti);
        assert!(b.status_poison(ti, 45, 1));
        b.tick_status();
        let w = b.combat_wounds();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].3, 1);
        assert_eq!(w[0].4, SIDE_PLAYER);
        let hp_after = b.units[b.index_of(2).unwrap()].hp;
        assert!(hp_after < 80);
        // Only projectile advance — no second status tick — clears wound + promotes.
        b.advance_projectiles();
        assert!(
            b.combat_wounds().is_empty(),
            "status wound cleared by advance: {:?}",
            b.combat_wounds()
        );
        let ch = b.campaign_health_changes();
        assert_eq!(ch.len(), 1, "poison health once: {ch:?}");
        assert_eq!(ch[0], (2, 80.min(max), hp_after.min(max), max, true));
    }
}
