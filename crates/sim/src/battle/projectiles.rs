//! Delayed and area ballistics for [`Battle`] combat.
//! Parent owns `Agent::ballistics`, `Agent::burst`, `Battle::projectiles`, Shot field wiring,
//! and tick order (`tick_bursts` before `tick_spin` / `resolve_combat`).
//!
//! Special warheads run through [`Battle::warhead_hit`] before ordinary HP splash.
//! Wall / bridge terrain damage, mid-path collision, and shrapnel splits bind via
//! [`Battle::configure_impact`] (kept off [`Ballistics`] so rules loaders stay stable).
//! DrainWeapon attaches via [`Battle::configure_drain_weapon`] + [`Battle::drain_attach`]
//! on fire (no ordinary HP). Cloak / disguise gates use [`Battle::auto_target_visible`].

use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use core::cmp::Reverse;

use crate::combat::{ImpactCollision, ImpactProfile};
mod animation;
mod boarding;
mod clusters;
mod death;
mod fragments;
pub use animation::ImpactTiming;
pub use fragments::{FragmentEffect, FragmentSample};
mod arc;
mod guidance;
mod magnetic;
pub use magnetic::FieldSpan;
mod rocket;
mod sonic;
pub use rocket::RocketRules;
pub use sonic::SonicSpan;
mod lead;
mod terrain;
pub use arc::GunMount;
pub use guidance::MissileSample;
pub(super) use guidance::{SCALE as WAVE_SCALE, bearing as mount_bearing, phase_wave};
mod reflections;
mod scatter;
mod tilt;
pub use tilt::slope_change;
// ImpactProfile lives in public `combat` so callers need no battle.rs re-export.

use super::{
    Battle, MOBILITY_FLY, MOBILITY_LAND, Order, SIDE_PLAYER, Shot, ShotContact, ShotEffect,
    TARGETS_ALL, WeaponRef, kind_stats, mul_millipercent, targets_match,
};

/// Prepared once per type, mount and rank, independent of artwork.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CrashPayload {
    pub effects: super::WarheadEffects,
    pub radiation: Option<(u16, u16)>,
    /// Invisible projectiles scatter only their impact image.
    pub inviso: bool,
    pub blast: crate::combat::debris::Blast,
    pub impact_id: u32,
    pub anim: [u8; 16],
}

/// What a weapon puts into one shot.
pub(super) struct ShotPayload {
    /// Weapon slot that profiles and presentation refer to.
    slot: u8,
    ballistics: Ballistics,
    damage: i32,
    verses: [i32; 11],
    rof: u16,
    targets: u8,
}

impl ShotPayload {
    pub(super) fn new(slot: u8, ballistics: Ballistics, weapon: WeaponRef<'_>) -> Self {
        Self {
            slot,
            ballistics,
            damage: weapon.damage,
            verses: *weapon.verses,
            rof: weapon.rof,
            targets: weapon.targets,
        }
    }
}

/// One shot that leaves its weapon in this step.
struct Launch {
    /// Row in the shot buffer.
    index: usize,
    /// Row that the shot keeps after refused shots have been removed.
    output: usize,
    /// Unit that releases the shot. It is the carrier when a passenger fires.
    shooter: usize,
    target: Option<usize>,
    /// Cell that the shot is aimed at, with or without a target.
    cell: (i32, i32),
    /// Cargo row of the firing passenger.
    rider: Option<usize>,
}

/// Visit the centre first, then the newly exposed rows of each spread
/// ring. Only the first north row runs from east to west. Derive this key
/// from the body cell because occupancy can already hold the next stride.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
struct BlastCell {
    ring: u32,
    row: i32,
    column: i32,
}

impl BlastCell {
    fn new(dx: i32, dy: i32) -> Self {
        let (x, y) = (dx.unsigned_abs(), dy.unsigned_abs());
        let ring = x.max(y) + x.min(y) / 2;
        let column = if ring == 1 && dy == -1 { -dx } else { dx };
        Self {
            ring,
            row: dy,
            column,
        }
    }
}

/// One entry per occupied foundation cell or moving body. Within a cell
/// mobile objects join at the head and the foundation closes the list.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
struct BlastReceiver {
    surface_pass: bool,
    cell: BlastCell,
    layer: u8,
    arrival: Reverse<u32>,
    activation: Reverse<u64>,
    id: u32,
    distance: u32,
}

#[derive(Clone, Copy)]
struct BlastSite {
    x: i32,
    y: i32,
    point: Option<[i32; 3]>,
    radius: u32,
    upper: bool,
    raised: bool,
    wave: bool,
}

/// How an invisible round resolves its first movement at the aim point.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum InstantAim {
    #[default]
    Direct,
    Inaccurate,
    Proximity,
    ArmedProximity,
}

/// Instant / arcing / homing profile bound via [`Battle::configure_ballistics`].
/// `style`: 0 instant, 1 arc, 2 homing. Distances use 256-fixed cells; `edge_1000` is millipercent.
/// `burst` 0/1 = single shot. Longer volleys use the full configured shot count.
/// `burst_delays[i]` is the cooldown after shot `i+1`. Additional intervals are
/// bound by [`Battle::configure_burst_tail`]. Zero draws a 3..=5 tick delay from the scenario.
/// `minimum_256`: Chebyshev×256 below this cannot fire (equal OK). `launch_ticks`: prep before travel;
/// when positive, aim like style 1 at the launch-time ground cell.
/// `acceleration_q8`: missile accel in 1/256 lepton/tick²; 0 = no ramp (immediate speed cap).
/// `beam`: weapon-slot `IsRadBeam` RGB (independent of `RadLevel`); `None` = no beam tracer.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct Ballistics {
    /// Release deals lethal damage to the firing unit instead of launching a round.
    pub suicide: bool,
    /// The firing unit leaves play with the projectile until contact.
    pub limbo_launch: bool,
    /// A committed shot exposes the real body without changing the stored terrain.
    pub disguise_flash_ticks: u16,
    pub terrain_fire: bool,
    /// Infantry object attacks can advertise demolition while still firing a weapon.
    pub sabotage_cursor: bool,
    /// Measure from the firer's cell centre while retaining the target's actual position.
    pub cell_rangefinding: bool,
    /// Ground infantry action frames before a contact weapon is released.
    pub contact_fire_up: u16,
    /// Image discharge stage for this weapon slot, standing and prone.
    /// Animation strip selection is resolved at bind time.
    pub infantry_discharge: [i16; 2],
    pub subject_to_cliffs: bool,
    pub subject_to_walls: bool,
    pub wall: bool,
    pub wall_absolute: bool,
    pub wood: bool,
    /// Vertical acceleration of shells or the first drop of an invisible round.
    pub gravity: u16,
    pub instant: InstantAim,
    pub inviso: bool,
    /// Ordinary rounds iterate Cluster, including the default single burst.
    /// Airburst and direct weapon effects use one separate detonation.
    pub cluster: Option<u32>,
    /// Nonzero on self-propelled guided rounds, in 256ths of a turn.
    pub turn: u8,
    /// Preserve launch height while steering in the horizontal plane.
    pub level: bool,
    /// Delay before the proximity fuse can trigger, in combat ticks.
    pub arm: u16,
    pub mount: GunMount,
    /// One-based optical weapon id; zero uses ordinary projectile presentation.
    pub laser_id: u32,
    pub style: u8,
    pub speed_256: u16,
    pub spread_256: u16,
    pub edge_1000: u16,
    pub affects_allies: bool,
    pub anim: [u8; 16],
    /// One-based warhead key carried by the actual weapon, independent of its host.
    pub payload_id: u32,
    /// Index into the owning match's presentation table. Zero is unconfigured.
    pub impact_id: u32,
    /// One-based index of the weapon's own firing animation list.
    pub muzzle_id: u32,
    pub burst: u8,
    pub burst_delays: [u8; 7],
    pub minimum_256: u32,
    pub launch_ticks: u16,
    pub rocket: Option<RocketRules>,
    pub designate: bool,
    /// This weapon can fire while submerged or cloaked.
    pub silent_fire: bool,
    /// True when the weapon suppresses disclosure to the target house.
    pub concealed_fire: bool,
    /// No hull alignment required for this particular weapon slot.
    pub omni_fire: bool,
    /// A wave with zero ambient damage still travels and refracts the surface.
    pub sonic_damage: Option<i32>,
    /// The shot opens a spark, flame or rail stream at the muzzle.
    pub particle_stream: bool,
    /// The shot opens a magnetic field that lasts as long as the order.
    pub magnetic: bool,
    pub acceleration_q8: u16,
    /// Fire-tracer RGB when the bound weapon slot has `IsRadBeam`; else `None`.
    pub beam: Option<[u8; 3]>,
}

impl Ballistics {
    /// Eight-way flash lists start at screen north and run clockwise.
    /// Other lists use their first entry for every facing.
    pub fn muzzle_index(yaw32: u16, count: usize) -> usize {
        if count != 8 {
            return 0;
        }
        ((45 * 32 - i32::from(yaw32) + 45 * 16).rem_euclid(360 * 32) / (45 * 32)) as usize
    }

    /// Waves and particle streams arm the weapon's own ROF after every shot:
    /// no burst gap, random draw, rank or status modifier applies.
    fn fixed_rearm(&self) -> bool {
        self.sonic_damage.is_some() || self.particle_stream
    }
}

/// Committed multi-shot volley on one attacker. `left == 0` means idle ([`Default`]).
#[derive(Clone, Debug, Default)]
pub(super) struct BurstState {
    /// Shots still owed after the last successful fire.
    left: u8,
    /// Index into `delays` for the cooldown armed after the last fire.
    index: u8,
    /// Target id locked for this volley.
    target: u32,
    /// Base weapon ROF. Apply the firer's modifiers when rearming.
    rof: u16,
    /// Snapshot of inter-shot delays for this volley.
    delays: [u8; 7],
}

impl BurstState {
    pub(super) fn continues_at(&self, target: u32) -> bool {
        self.left != 0 && self.target == target
    }
}

/// Only units with more inter-shot intervals than fit inline need a row.
/// Keep the committed delays stable if the weapon is rebound during a volley.
#[derive(Default)]
struct BurstTail {
    configured: Option<Arc<[u8]>>,
    committed: Option<Arc<[u8]>>,
}

const MIN_FLIGHT: u16 = 1;

/// A ballistic round retained its position for one object visit. The key is
/// stable even if the firer moves, turns, or no longer exists when drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundHold {
    pub launched: u32,
    pub from: u32,
    pub slot: u8,
    pub tick: u32,
}

impl RoundHold {
    pub fn key(self) -> (u32, u32, u8) {
        (self.launched, self.from, self.slot)
    }
}

/// One HP drop for presentation. Attacker identity and position never leave combat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageCue {
    pub tick: u32,
    pub target: u32,
    pub x: i32,
    pub y: i32,
    pub previous: i32,
    pub current: i32,
    pub strength: i32,
    pub side: u8,
    pub kind: u8,
    pub sourced: bool,
    pub single_cell: bool,
}

/// In-flight and per-tick impact / hit buffers. Scratch vecs are reused across detonations.
#[derive(Default)]
pub(super) struct Projectiles {
    payloads: Vec<super::WarheadEffects>,
    pub(super) disclosures: Vec<FireSight>,
    /// Only vehicles with an active stride or turn need a pre-movement pose.
    drive_targets: Vec<lead::DriveTarget>,
    bridge_strength: Option<u16>,
    jitter_rearm: bool,
    burst_tails: BTreeMap<u32, BurstTail>,
    flights: Vec<Flight>,
    landings: Vec<boarding::Landing>,
    waves: Vec<sonic::Wave>,
    fields: Vec<magnetic::Field>,
    wave_rounds: Vec<sonic::Companion>,
    racks: BTreeMap<u32, rocket::Rack>,
    rockets: rocket::Rockets,
    holds: Vec<RoundHold>,
    timings: Vec<ImpactTiming<(u32, u32)>>,
    muzzle_ticks: Vec<alloc::boxed::Box<[Option<u32>]>>,
    local_move_flash_ticks: u32,
    pub(super) infantry_blast_ticks: u32,
    animations: Vec<animation::Animation>,
    ground_contacts: Vec<animation::GroundContact>,
    animation_id: u64,
    fragments: Vec<fragments::Fragment>,
    fragment_effects: Vec<FragmentEffect>,
    debris_profiles: BTreeMap<u32, crate::combat::debris::Profile>,
    pub(super) debris_bursts: Vec<(
        super::CombatVisual,
        crate::combat::debris::Source,
        crate::combat::debris::Loss,
    )>,
    impacts: Vec<Shot>,
    hits: Vec<Shot>,
    /// Ordered damage records shared by combat observers and AI.
    /// Layout: `(victim_id, victim_side, victim_kind, firer_id, firer_side, damage)`.
    wounds: Vec<(u32, u8, u8, u32, u8, i32)>,
    combat_start: usize,
    before_projectiles: bool,
    settled_end: usize,
    damage_cues: Vec<DamageCue>,
    settled_cues: usize,
    candidates: Vec<BlastReceiver>,
    deaths: death::Chain,
    /// Readable campaign HP drops for the current observe window (`is_combat` flag).
    /// Cleared with [`Battle::hits`] at the start of [`Battle::advance_projectiles`].
    health_changes: Vec<(u32, i32, i32, i32, bool)>,
    /// Deferred script HP drops from [`Battle::scenario_damage`] (always `is_combat=false`).
    /// Promoted into `health_changes` on the next [`Battle::advance_projectiles`] cleanup.
    health_pending: Vec<(u32, i32, i32, i32, bool)>,
    /// Sparse per-unit impact overlays (wall / shrapnel / scatter). Sorted by unit id.
    impacts_bound: Vec<BoundImpact>,
    /// DrainWeapon per unit slot (primary/secondary). Sorted by unit id.
    drain_flags: Vec<BoundDrain>,
    /// Reused shrapnel target ids for one detonation.
    shrapnel_ids: Vec<u32>,
    reflection_cells: Vec<(i32, i32, i32, u32)>,
}

#[derive(Clone, Copy)]
struct BoundImpact {
    id: u32,
    slots: [ImpactProfile; 2],
}

#[derive(Clone, Copy)]
struct BoundDrain {
    id: u32,
    /// `[primary, secondary]` DrainWeapon flags.
    slots: [bool; 2],
}

#[derive(Clone, Copy, Default)]
struct Flight {
    boarding: bool,
    /// Row of a newly launched guided round, valid only during this visit.
    launch_row: Option<usize>,
    elite: bool,
    gunner_mode: Option<u8>,
    /// One-based index into the active rocket pool.
    rocket: u32,
    inviso: bool,
    cluster: Option<u32>,
    missile: Option<guidance::Missile>,
    shell: Option<arc::Shell>,
    /// Physical contact or scatter point, independent of target motion.
    contact_point: Option<[i32; 3]>,
    optics: Option<reflections::Optics>,
    due_tick: u32,
    from_id: u32,
    to_id: u32,
    from_x: i32,
    from_y: i32,
    from_air_height: u32,
    aim_x: i32,
    aim_y: i32,
    style: u8,
    flight: u16,
    anim: [u8; 16],
    impact_id: u32,
    damage: i32,
    verses: [i32; 11],
    firer_side: u8,
    targets: u8,
    spread_256: u16,
    edge_1000: u16,
    affects_allies: bool,
    /// Weapon slot used at fire time (warhead / impact profile).
    slot: u8,
    payload_id: u32,
    infantry_death: u8,
    collision: ImpactCollision,
    wall: bool,
    wall_absolute: bool,
    wood: bool,
    shrapnel_count: u8,
    shrapnel_damage: i32,
    shrapnel_range_256: u16,
    shrapnel_speed_256: u16,
    shrapnel_targets: u8,
    /// Child split marker (empty-cell remainder aims only for non-shrapnel parents
    /// when no unit targets remain; shrapnel children skip further splits).
    is_shrapnel: bool,
    /// Weapon `RadLevel` carried from [`ImpactProfile`] (`0` = no site).
    rad_level: u16,
    /// Site radius already as `ceil(CellSpread) + 1` (`0` = skip).
    rad_radius_256: u16,
}

/// Location and viewer fixed at discharge, before any ownership or damage effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FireSight {
    pub viewer: u8,
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Battle {
    /// Bind the match's immutable payload table before any shots are launched.
    pub fn set_projectile_payloads(&mut self, payloads: &[super::WarheadEffects]) {
        self.projectiles.payloads.clear();
        self.projectiles.payloads.extend_from_slice(payloads);
    }

    /// An occupant, passenger or alternate weapon can fire through a host
    /// whose own slot differs or changes before impact. Standalone callers
    /// without a rules table can still bind effects directly to a slot.
    fn projectile_effects(&self, payload: u32, from: u32, slot: u8) -> super::WarheadEffects {
        payload
            .checked_sub(1)
            .and_then(|i| self.projectiles.payloads.get(i as usize))
            .copied()
            .unwrap_or_else(|| self.warhead_effects(from, slot))
    }

    fn flight_effects(&self, shot: &Flight) -> super::WarheadEffects {
        self.projectile_effects(shot.payload_id, shot.from_id, shot.slot)
    }

    pub fn fire_sight(&self) -> &[FireSight] {
        &self.projectiles.disclosures
    }

    pub(super) fn stamp_projectile_payloads(&self, stamp: &mut super::SyncStamp) {
        stamp.word(self.projectiles.flights.len() as u32);
        for flight in &self.projectiles.flights {
            stamp.word(flight.from_id);
            stamp.word(flight.to_id);
            stamp.word(flight.due_tick);
            stamp.word(flight.payload_id);
        }
    }

    pub(super) fn disclose_fire(&mut self, source: usize, target: usize, concealed: bool) {
        let viewer = self.units[target].side;
        if concealed
            || viewer == self.units[source].side
            || viewer == super::SIDE_NEUTRAL
            || self.computer_controlled(target)
        {
            return;
        }
        let [x, y, z] = self.object_center_256(source);
        self.projectiles.disclosures.push(FireSight {
            viewer,
            x: (x + 128).div_euclid(256),
            y: (y + 128).div_euclid(256),
            z,
        });
    }

    /// Bind primary / secondary ballistics on a living unit. Does not change HP or weapon spec.
    pub fn configure_ballistics(
        &mut self,
        id: u32,
        primary: Ballistics,
        secondary: Ballistics,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        self.bind_rails(id, primary.rocket.or(secondary.rocket));
        self.agents[i].ballistics = [primary, secondary];
        if !self.projectiles.burst_tails.is_empty() {
            self.set_burst_tail(i, &[]);
        }
        true
    }

    /// Bind the unit's extra BurstDelay entries, starting at the eighth gap.
    /// Both weapon slots use the same unit-level delay list.
    pub fn configure_burst_tail(&mut self, id: u32, tail: &[u8]) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        self.set_burst_tail(i, tail);
        true
    }

    fn set_burst_tail(&mut self, i: usize, tail: &[u8]) {
        let id = self.units[i].id;
        let rows = &mut self.projectiles.burst_tails;
        if tail.is_empty() {
            if self.agents[i].burst.left == 0 {
                rows.remove(&id);
            } else if let Some(row) = rows.get_mut(&id) {
                row.configured = None;
            }
        } else {
            let row = rows.entry(id).or_default();
            if row.configured.as_deref() != Some(tail) {
                row.configured = Some(Arc::from(tail));
            }
        }
    }

    pub(super) fn forget_burst_tail(&mut self, id: u32) {
        self.projectiles.burst_tails.remove(&id);
    }

    /// Bind wall / scatter / shrapnel overlay on a living unit's weapon slot (`0`/`1`).
    pub fn configure_impact(&mut self, id: u32, slot: u8, profile: ImpactProfile) -> bool {
        if slot > 1 {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let slot = usize::from(slot);
        let mut profile = profile;
        if profile.shrapnel_targets == 0 {
            profile.shrapnel_targets = TARGETS_ALL;
        }
        match self
            .projectiles
            .impacts_bound
            .binary_search_by_key(&id, |b| b.id)
        {
            Ok(idx) => {
                self.projectiles.impacts_bound[idx].slots[slot] = profile;
            }
            Err(idx) => {
                let mut slots = [ImpactProfile::default(); 2];
                slots[slot] = profile;
                self.projectiles
                    .impacts_bound
                    .insert(idx, BoundImpact { id, slots });
            }
        }
        true
    }

    /// Bound impact overlay for `id` / slot, or default (no wall / shrapnel).
    pub fn impact_profile(&self, id: u32, slot: u8) -> ImpactProfile {
        if slot > 1 {
            return ImpactProfile::default();
        }
        let slot = usize::from(slot);
        match self
            .projectiles
            .impacts_bound
            .binary_search_by_key(&id, |b| b.id)
        {
            Ok(idx) => self.projectiles.impacts_bound[idx].slots[slot],
            Err(_) => ImpactProfile::default(),
        }
    }

    /// Bind DrainWeapon flags for a living unit's primary / secondary slots.
    /// When set, [`Battle::fire_shot`] attaches via [`Battle::drain_attach`] and
    /// skips ordinary HP / splash (baseline Weapon.fire DrainWeapon path).
    pub fn configure_drain_weapon(&mut self, id: u32, primary: bool, secondary: bool) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let slots = [primary, secondary];
        match self
            .projectiles
            .drain_flags
            .binary_search_by_key(&id, |b| b.id)
        {
            Ok(idx) => {
                if primary || secondary {
                    self.projectiles.drain_flags[idx].slots = slots;
                } else {
                    self.projectiles.drain_flags.remove(idx);
                }
            }
            Err(idx) => {
                if primary || secondary {
                    self.projectiles
                        .drain_flags
                        .insert(idx, BoundDrain { id, slots });
                }
            }
        }
        true
    }

    /// Whether `id` / slot is a DrainWeapon (default false).
    pub fn is_drain_weapon(&self, id: u32, slot: u8) -> bool {
        if slot > 1 {
            return false;
        }
        let slot = usize::from(slot);
        match self
            .projectiles
            .drain_flags
            .binary_search_by_key(&id, |b| b.id)
        {
            Ok(idx) => self.projectiles.drain_flags[idx].slots[slot],
            Err(_) => false,
        }
    }

    /// Whether unit index `ui` still owes shots in a committed burst volley.
    pub(super) fn bursting(&self, ui: usize) -> bool {
        self.agents.get(ui).is_some_and(|a| a.burst.left > 0)
    }

    /// Drop invalid committed bursts and restore weapon ROF (no free skip of remaining reload).
    /// Called before `tick_spin` / `resolve_combat`. Stance clears burst without touching cooldown.
    pub(super) fn tick_bursts(&mut self) {
        self.check_bursts_in(0..self.units.len());
    }

    pub(super) fn check_bursts_in(&mut self, actors: core::ops::Range<usize>) {
        for ui in actors {
            if self.agents[ui].burst.left == 0 || self.agents[ui].scan.visited_release {
                continue;
            }
            if self.burst_still_valid(ui) {
                continue;
            }
            let rof = self.agents[ui].burst.rof;
            self.agents[ui].burst = BurstState::default();
            self.agents[ui].cooldown = self.effective_rof_delay(self.units[ui].id, rof);
        }
    }

    /// Preserve only the suffix added by the host after the last simulation step.
    pub(super) fn begin_wound_tick(&mut self) {
        let p = &mut self.projectiles;
        p.wounds.drain(..p.settled_end);
        p.damage_cues.drain(..p.settled_cues);
        p.settled_cues = 0;
        p.settled_end = 0;
        p.combat_start = 0;
        p.impacts.clear();
        p.hits.clear();
        p.before_projectiles = true;
    }

    pub(super) fn finish_wound_tick(&mut self) {
        self.projectiles.settled_end = self.projectiles.wounds.len();
        self.projectiles.settled_cues = self.projectiles.damage_cues.len();
    }

    pub fn damage_cues(&self) -> &[DamageCue] {
        &self.projectiles.damage_cues
    }

    /// Presentation may consume host damage immediately. AI keeps its own read window.
    pub fn clear_damage_cues(&mut self) {
        self.projectiles.damage_cues.clear();
        self.projectiles.settled_cues = 0;
    }

    /// Reset the combat view while keeping earlier damage for this tick's AI update.
    pub(super) fn advance_projectiles(&mut self) {
        // Early damage (charges, radiation and powers) can already have
        // detonated death weapons. Keep those events for this step.
        if !core::mem::take(&mut self.projectiles.before_projectiles) {
            self.projectiles.impacts.clear();
            self.projectiles.hits.clear();
        }
        self.projectiles.holds.clear();
        self.projectiles.fragment_effects.clear();
        self.projectiles.combat_start = self.projectiles.wounds.len();
        // Same-tick cleanup as hits: drop prior readable campaign HP events, then
        // promote deferred script damage into the readable buffer (Vec reuse).
        self.projectiles.health_changes.clear();
        core::mem::swap(
            &mut self.projectiles.health_changes,
            &mut self.projectiles.health_pending,
        );
        self.resolve_landings();
    }

    pub fn round_holds(&self) -> &[RoundHold] {
        &self.projectiles.holds
    }

    fn removed_vehicles_since(&self, first: usize) -> usize {
        self.combat_visuals[first..]
            .iter()
            .filter(|row| row.kind == super::CombatVisualKind::VehicleDeath)
            .count()
    }

    /// Visit rounds in insertion order, including fragments appended during
    /// this pass. Removing a slot moves its successor into the slot just
    /// visited. Keep that successor for the next tick. Compact in one pass.
    pub(super) fn visit_projectiles(&mut self, start: usize) {
        if start == self.projectiles.flights.len() && self.projectiles.animations.is_empty() {
            self.projectiles.ground_contacts.clear();
            return;
        }
        self.ensure_occupancy();
        let mut read = start;
        let mut write = start;
        let mut skipped = 0usize;
        let mut read_piece = 0;
        let mut write_piece = 0;
        let mut smoke = super::smoke::SmokePass::default();
        let mut ground = animation::GroundPass::default();
        let mut sonic = sonic::Pass::default();
        let mut read_fx = 0;
        let mut write_fx = 0;
        while read < self.projectiles.flights.len() || read_fx < self.projectiles.animations.len() {
            // Both arrays keep insertion order. Store the flight prefix on each
            // animation so a timer never needs a full projectile-sized slot.
            if let Some(mut fx) = self.projectiles.animations.get(read_fx).copied()
                && fx.before <= read
            {
                read_fx += 1;
                let held = skipped != 0;
                skipped = skipped.saturating_sub(1);
                // Fragment ids are a sparse, ordered subset of animation ids.
                // Both vectors can grow during this pass and compact in place.
                let done = if let Some(mut piece) =
                    self.projectiles.fragments.get(read_piece).copied()
                    && piece.id == fx.id
                {
                    read_piece += 1;
                    let first = self.combat_visuals.len();
                    let done = !held && piece.visit(self);
                    skipped += self.removed_vehicles_since(first);
                    if !done {
                        self.projectiles.fragments[write_piece] = piece;
                        write_piece += 1;
                    }
                    done
                } else if sonic.owns(&self.projectiles, fx.id) {
                    let first = self.combat_visuals.len();
                    let done = sonic.visit(self, fx.id, held);
                    skipped += self.removed_vehicles_since(first);
                    done
                } else if smoke.owns(&self.damage_smoke, fx.id) {
                    smoke.visit(self, held)
                } else {
                    fx.finished(held)
                };
                ground.visit(self, fx, done, held);
                if done {
                    skipped += 1;
                } else {
                    fx.before = write;
                    self.projectiles.animations[write_fx] = fx;
                    write_fx += 1;
                }
                continue;
            }
            let mut flight = self.projectiles.flights[read];
            read += 1;
            let row = flight.launch_row.take();
            let course = if skipped != 0 {
                skipped -= 1;
                if flight.style == 1 && !flight.is_shrapnel {
                    self.projectiles.holds.push(RoundHold {
                        launched: flight.due_tick.saturating_sub(u32::from(flight.flight)),
                        from: flight.from_id,
                        slot: flight.slot,
                        tick: self.tick,
                    });
                    flight.flight = flight.flight.saturating_add(1);
                }
                flight.due_tick = flight.due_tick.saturating_add(1);
                guidance::Course::Flying
            } else {
                if flight.rocket != 0 {
                    self.fly_rocket(&mut flight)
                } else {
                    self.guide_missile(&mut flight)
                }
            };
            let removed = !matches!(course, guidance::Course::Flying);
            skipped += usize::from(removed);
            if let Some(index) = row {
                let tracer = &mut self.shot_buf[index];
                if removed {
                    tracer.flight = 0;
                    tracer.style = 0;
                } else {
                    tracer.style = 2;
                    tracer.flight = flight.flight.max(1);
                }
            }
            match course {
                guidance::Course::Flying => {
                    self.projectiles.flights[write] = flight;
                    write += 1;
                }
                guidance::Course::Expired if flight.boarding => {
                    self.boarding_contact(flight, false)
                }
                guidance::Course::Impact => {
                    // Vehicles already had their turn. Each removal before
                    // the cursor also moves a successor behind that cursor.
                    let first = self.combat_visuals.len();
                    self.resolve_clusters(flight);
                    skipped += self.removed_vehicles_since(first);
                }
                guidance::Course::Expired => {}
            }
        }
        self.projectiles.flights.truncate(write);
        self.projectiles.animations.truncate(write_fx);
        debug_assert_eq!(read_piece, self.projectiles.fragments.len());
        self.projectiles.fragments.truncate(write_piece);
        smoke.finish(&mut self.damage_smoke);
        ground.finish(self);
        sonic.finish(&mut self.projectiles);
    }

    #[cfg(test)]
    pub(super) fn fire_shot(&mut self, index: usize, ai: usize, ti: usize) -> bool {
        let start = self.projectiles.flights.len();
        let fired = self.enqueue_shot(index, index, ai, ti);
        self.visit_projectiles(start);
        fired
    }

    /// Commit the weapon and its cooldown before the projectile pass.
    pub(super) fn enqueue_shot(
        &mut self,
        index: usize,
        output: usize,
        ai: usize,
        ti: usize,
    ) -> bool {
        self.enqueue_aim(index, output, ai, Some(ti))
    }

    /// Cell fire uses the same weapon, dispersion, flight and detonation as
    /// object fire. Only a real target can acquire a lock or provide a lead.
    pub(super) fn enqueue_aim(
        &mut self,
        index: usize,
        output: usize,
        ai: usize,
        ti: Option<usize>,
    ) -> bool {
        if index >= self.shot_buf.len() || ai >= self.units.len() || self.units[ai].hp <= 0 {
            return false;
        }
        if ti.is_some_and(|i| {
            i >= self.units.len() || self.units[i].hp <= 0 || !self.tracked_target_visible(ai, i)
        }) {
            return false;
        }
        let cell = ti.map_or((self.shot_buf[index].tx, self.shot_buf[index].ty), |i| {
            (self.units[i].x, self.units[i].y)
        });
        let Some(payload) = self.shot_payload(ai, ti, cell) else {
            return false;
        };
        if self.agents[ai].area_slot == Some(payload.slot) {
            return self.enqueue_area(index, output, ai);
        }
        let launch = Launch {
            index,
            output,
            shooter: ai,
            target: ti,
            cell,
            rider: None,
        };
        self.launch_payload(launch, payload)
    }

    /// Area fire targets the firer's own cell. It has no contact to track,
    /// but shares the normal fire, reload, impact and animation pipeline.
    pub(super) fn enqueue_area(&mut self, index: usize, output: usize, ai: usize) -> bool {
        let agent = &self.agents[ai];
        let (Some(slot), Some(spec)) = (agent.area_slot, agent.spec.as_ref()) else {
            return false;
        };
        let weapon = match slot {
            0 => super::primary_weapon(spec),
            1 if spec.secondary.is_some() => {
                super::secondary_weapon(spec.secondary.as_ref().unwrap())
            }
            _ => return false,
        };
        // A moving unit may already own the next cell. Resolve AreaFire
        // from the body at discharge, not its movement reservation.
        let ([px, py, _], _) = self.surface_position_at(ai);
        let cell = ((px + 128).div_euclid(256), (py + 128).div_euclid(256));
        self.shot_buf[index].to = 0;
        self.shot_buf[index].x = cell.0;
        self.shot_buf[index].y = cell.1;
        self.shot_buf[index].tx = cell.0;
        self.shot_buf[index].ty = cell.1;
        let payload = ShotPayload::new(slot, agent.ballistics[slot as usize], weapon);
        let launch = Launch {
            index,
            output,
            shooter: ai,
            target: None,
            cell,
            rider: None,
        };
        self.launch_payload(launch, payload)
    }

    /// A passenger fires from its carrier's position. The weapon, cooldown,
    /// veterancy and projectile owner remain those of the passenger.
    pub(super) fn enqueue_rider_shot(
        &mut self,
        carrier: usize,
        target: usize,
        rider: usize,
        id: u32,
        payload: ShotPayload,
    ) {
        let victim = self.units[target];
        let index = self.shot_buf.len();
        self.collect_shot(carrier, victim.id, victim.x, victim.y);
        self.shot_buf[index].from = id;
        let launch = Launch {
            index,
            output: index,
            shooter: carrier,
            target: Some(target),
            cell: (victim.x, victim.y),
            rider: Some(rider),
        };
        if !self.launch_payload(launch, payload) {
            self.shot_buf.pop();
        }
    }

    fn launch_payload(&mut self, launch: Launch, payload: ShotPayload) -> bool {
        let Launch {
            index,
            output,
            shooter: ai,
            target: ti,
            cell,
            rider,
        } = launch;
        let ShotPayload {
            slot,
            mut ballistics,
            mut damage,
            verses,
            rof,
            targets,
        } = payload;
        let boarding = ballistics.limbo_launch
            && rider.is_none()
            && self.warhead_effects(self.units[ai].id, slot).parasite
            && ti.is_some_and(|i| self.units[i].kind == super::KIND_INFANTRY);
        if boarding && ti.is_none_or(|i| !self.parasite_target_ok(i)) {
            return false;
        }
        if ballistics.suicide && rider.is_none() {
            self.suicide_release(ai);
            return false;
        }
        if damage == 0 {
            return false;
        }

        // Use the recorded origin for both the launch and the impact.
        let from_x = self.shot_buf[index].x;
        let from_y = self.shot_buf[index].y;
        let from_id = rider.map_or(self.units[ai].id, |_| self.shot_buf[index].from);
        let to_id = ti.map_or(0, |i| self.units[i].id);
        let rail = if let Some(kind) = ballistics.rocket {
            let Some(index) = self
                .available_rail(from_id)
                .filter(|&n| n < usize::from(kind.count))
            else {
                return false;
            };
            (index + 1) as u8
        } else {
            0
        };
        // The stored index names the preceding gap. Mirror the lateral
        // component before rotating this shot, never the bound weapon.
        let passenger = rider.map(|i| self.transport.rider_combat(i));
        let volley = passenger.map_or(&self.agents[ai].burst, |(_, a)| &a.burst);
        if !ballistics.mount.hull_fixed
            && volley.left != 0
            && volley.target == to_id
            && volley.index % 2 == 0
        {
            ballistics.mount.flh[1] = ballistics.mount.flh[1].saturating_neg();
        }
        let firer_side = self.units[ai].side;
        // Snapshot the firing unit’s current modifiers at release, including passengers.
        let firepower = passenger.map_or_else(
            || self.veteran_damage_at(ai),
            |(r, _)| {
                r.effective_rate(
                    super::ability_bits::FIREPOWER,
                    &self.abilities.globals.veteran,
                )
            },
        );
        // A restorative dose is authored outright. No bonus enlarges it.
        if damage > 0 && firepower != super::VeteranRate::ONE {
            damage = firepower.apply(damage);
            if damage <= 0 {
                return false;
            }
        }
        let (mut yaw32, hull_yaw32) = self.fire_bearings(ai, cell);
        if rider.is_some() {
            yaw32 = super::turret::yaw32_from_delta(cell.0 - from_x, cell.1 - from_y);
        }
        let rotary_pair = passenger
            .map_or(&self.agents[ai], |(_, a)| a)
            .spin
            .as_deref()
            .map(super::gattling::Spin::firing_pair);
        let elite = passenger.map_or_else(
            || {
                self.abilities
                    .rows
                    .get(ai)
                    .is_some_and(|r| r.veteran.level == super::VeteranLevel::Elite)
            },
            |(r, _)| r.veteran.level == super::VeteranLevel::Elite,
        );
        let shooter = passenger.map_or(&self.agents[ai], |(_, a)| a);
        let gunner_mode = shooter.gunner_mode();
        let source = passenger.map_or_else(
            || self.abilities.rows.get(ai).map_or(0, |row| row.type_key),
            |(row, _)| row.type_key,
        );
        // A shelter owns the projectile but the infantryman at the current
        // firing port owns its report. The queue rotates immediately after launch.
        let shelter = shooter
            .quarters
            .as_deref()
            .filter(|q| rider.is_none() && q.firing_count != 0);
        let crew = if let Some(q) = shelter.filter(|q| !q.building_reports) {
            self.transport
                .firing_occupant(from_id, q.firing_port)
                .map(|i| self.transport.rider_combat(i))
        } else {
            None
        };
        let report = Some(crew.map_or((source, shooter.report_variant), |(r, a)| {
            (r.type_key, a.report_variant)
        }));
        let occupied = shelter.is_some();
        let occupant_elite = crew.map(|(r, _)| r.veteran.level == super::VeteranLevel::Elite);
        let laser = self.focus_laser(ai, ballistics.laser_id, slot, &mut damage);
        let effect = ShotEffect {
            report,
            occupant_elite,
            animation_id: 0,
            rotary_pair,
            elite,
            gunner_mode,
            arc: None,
            projectile_position: None,
            laser,
            source_air_height: self.agents[ai].motion.air_height,
            target_air_height: ti.map_or(0, |i| self.agents[i].motion.air_height),
            profile: ballistics.impact_id,
            damage,
            contact: ShotContact::Fired,
        };

        // DrainWeapon: attach power drain and skip ordinary HP / flights.
        if let Some(target) = ti {
            self.disclose_fire(ai, target, ballistics.concealed_fire);
        }
        if let Some(ti) = ti
            && self.is_drain_weapon(from_id, slot)
        {
            let range_cells = self
                .select_engage_weapon(ai, ti)
                .map(|(_, w)| w.range_256.saturating_add(255).div_euclid(256))
                .unwrap_or(0);
            self.rearm_weapon(ai, rider, from_id, to_id, &ballistics, rof);
            let _ = self.drain_attach(from_id, to_id, range_cells);
            // Tracer still records a zero-flight shot for UI / feedback.
            if index < self.shot_buf.len() {
                self.shot_buf[index].flight = 0;
                self.shot_buf[index].style = 0;
                self.shot_buf[index].anim = ballistics.anim;
                self.shot_buf[index].effect = effect;
                self.shot_buf[index].beam = ballistics.beam;
                self.shot_buf[index].slot = slot;
                self.shot_buf[index].yaw32 = yaw32;
                self.shot_buf[index].hull_yaw32 = hull_yaw32;
            }
            let _ = (damage, verses, targets, firer_side, from_x, from_y);
            return true;
        }

        let mut impact = self.impact_profile(from_id, slot);
        impact.subject_to_walls |= ballistics.subject_to_walls;
        impact.wall |= ballistics.wall;
        impact.wall_absolute |= ballistics.wall_absolute;
        impact.wood |= ballistics.wood;

        let (mut aim_x, mut aim_y) = cell;
        let mut scattered = self.flak_aim(
            ai,
            ti,
            cell,
            ballistics,
            (yaw32, hull_yaw32),
            impact.flak_scatter_256,
        );
        if let Some([x, y, _]) = scattered {
            aim_x = x.saturating_add(128).div_euclid(256);
            aim_y = y.saturating_add(128).div_euclid(256);
        } else if impact.inaccurate && impact.scatter_256 > 0 {
            let (sx, sy) = scatter_delta(from_id, self.tick, impact.scatter_256);
            aim_x = aim_x.saturating_add(sx);
            aim_y = aim_y.saturating_add(sy);
        }

        // launch_ticks > 0 (spawned missiles): aim at launch-time ground cell like style 1.
        let style = if ballistics.launch_ticks > 0 {
            1
        } else {
            match ballistics.style {
                1 | 2 => ballistics.style,
                _ => 0,
            }
        };
        let powered = style != 0 && ballistics.speed_256 > 0;

        let ballistic = style == 1 && ballistics.launch_ticks == 0 && ballistics.gravity > 0;
        let foundation = ti
            .filter(|&i| {
                ballistic
                    && ballistics.turn == 0
                    && scattered.is_none()
                    && !impact.inaccurate
                    && self.units[i].kind == super::KIND_BASE
            })
            .map(|i| self.object_center_256(i));
        if let Some(point) = foundation {
            [aim_x, aim_y] = lead::cell(point);
        }

        // SubjectToWalls: clip path onto the first living wall; detonate there.
        let mut collision = if ti.is_some() && self.unit_on_bridge(to_id) && scattered.is_none() {
            ImpactCollision::OnBridge
        } else {
            ImpactCollision::None
        };
        let mut flight_aim_x = aim_x;
        let mut flight_aim_y = aim_y;
        if impact.subject_to_walls
            && let Some((wx, wy)) = self.first_wall_on_path(from_x, from_y, aim_x, aim_y)
        {
            flight_aim_x = wx;
            flight_aim_y = wy;
            scattered = None;
            collision = ImpactCollision::Wall;
        }

        let mut effect = effect;
        let mut travelling = None;
        let guided = (style == 2 && ballistics.turn != 0 && powered).then(|| {
            let victim = ti.filter(|_| collision != ImpactCollision::Wall);
            self.launch_missile(
                ai,
                ballistics,
                yaw32,
                hull_yaw32,
                (victim, flight_aim_x, flight_aim_y),
            )
        });
        let flight = if ballistic {
            let (flight, step) = if let Some(position) = scattered {
                let base = self.missile_target(Some(ai), 0, 0);
                let offset = self.mount_offset(ai, ballistics.mount, yaw32, hull_yaw32);
                let delta =
                    |i: usize| i64::from(position[i]) - i64::from(base[i]) - i64::from(offset[i]);
                arc::solve(delta(0), delta(1), delta(2), i64::from(ballistics.gravity))
            } else if let Some(ti) = ti
                && !impact.inaccurate
                && collision != ImpactCollision::Wall
                && let Some((shell, estimate, [x, y])) = match foundation {
                    Some(point) => self.foundation_launch(ai, point, ballistics, yaw32, hull_yaw32),
                    None => self.drive_launch(ai, ti, ballistics, yaw32, hull_yaw32),
                }
            {
                // Intercept alters the velocity, never the saved target cell.
                flight_aim_x = x;
                flight_aim_y = y;
                travelling = Some(shell);
                (estimate, shell.step)
            } else {
                self.launch_arc(
                    ai,
                    ti,
                    (flight_aim_x, flight_aim_y),
                    ballistics.mount,
                    (yaw32, hull_yaw32),
                    ballistics.gravity,
                )
            };
            effect.arc = Some(step);
            flight
        } else if let Some((_, _, _, Some(estimate))) = &guided {
            *estimate
        } else if powered {
            let d256 = dist_256(from_x, from_y, flight_aim_x, flight_aim_y);
            flight_ticks(
                d256,
                ballistics.speed_256,
                ballistics.launch_ticks,
                ballistics.acceleration_q8,
            )
        } else {
            0
        };

        let delayed = flight != 0;
        self.shot_buf[index].flight = flight;
        self.shot_buf[index].style = if delayed { style } else { 0 };
        self.shot_buf[index].anim = ballistics.anim;
        self.shot_buf[index].effect = effect;
        if delayed && style == 1 {
            let tracer = &mut self.shot_buf[index];
            if travelling.is_some() {
                tracer.tx = flight_aim_x;
                tracer.ty = flight_aim_y;
            } else if (tracer.tx, tracer.ty) != (flight_aim_x, flight_aim_y) {
                tracer.effect.contact = ShotContact::Redirected {
                    intended_x: tracer.tx,
                    intended_y: tracer.ty,
                };
                tracer.tx = flight_aim_x;
                tracer.ty = flight_aim_y;
                tracer.effect.target_air_height = 0;
            }
        }
        self.shot_buf[index].beam = self
            .laser_profile(ballistics.laser_id)
            .map(|profile| profile.color)
            .or(ballistics.beam);
        self.shot_buf[index].slot = slot;
        self.shot_buf[index].yaw32 = yaw32;
        self.shot_buf[index].hull_yaw32 = hull_yaw32;
        // One successful fire consumes one burst slot; cooldown is inter-shot delay or ROF.
        self.rearm_weapon(ai, rider, from_id, to_id, &ballistics, rof);

        // Berserk fire hits friendlies (WeaponTargeting) — snapshot into splash gate.
        let affects_allies = ballistics.affects_allies || self.is_berserk(from_id);

        let missile = guided.map(|(missile, origin, bearing, _)| {
            self.shot_buf[index].effect.projectile_position = Some(origin);
            self.shot_buf[index].yaw32 = bearing;
            missile
        });
        let shell = if let Some(shell) = travelling {
            self.shot_buf[index].effect.projectile_position = Some(shell.position);
            Some(shell)
        } else if let Some(step) = effect.arc {
            let position = self.shell_origin(ai, ballistics.mount, yaw32, hull_yaw32);
            self.shot_buf[index].effect.projectile_position = Some(position);
            (!self.field_bridge_pieces().is_empty()).then_some(arc::Shell {
                position,
                step,
                lead: None,
            })
        } else {
            None
        };
        if ((rider.is_some() || occupied || ballistics.particle_stream || self.body_tilted(ai))
            && self.shot_buf[index].effect.projectile_position.is_none())
            || (!delayed && ballistics.burst > 1 && ballistics.mount.flh[1] != 0)
        {
            // Invisible rounds have no in-flight sample. Their muzzle flashes
            // and sparks still need the launch socket of this particular shot,
            // and only the simulation knows how the body leaned at release.
            let position = self.shell_origin(ai, ballistics.mount, yaw32, hull_yaw32);
            self.shot_buf[index].effect.projectile_position = Some(position);
        }
        let rocket = if let Some(kind) = ballistics.rocket {
            // Spawn sockets are attached to the hull. The second socket is
            // selected by the physical rack slot, including partial reloads.
            let mut mount = ballistics.mount;
            if rail % 2 == 0 && ballistics.burst > 1 {
                for (component, delta) in mount.flh.iter_mut().zip(kind.second_offset) {
                    *component = component.saturating_add(delta);
                }
            }
            let mut origin = self.shell_origin(ai, mount, hull_yaw32, hull_yaw32);
            origin[2] = origin[2].saturating_add(10);
            if kind.raise != 0 {
                origin[0] = origin[0].saturating_sub(40);
                origin[1] = origin[1].saturating_sub(40);
            }
            let floor = self.missile_target(Some(ai), 0, 0)[2];
            let mut target = self.missile_target(None, flight_aim_x, flight_aim_y);
            if collision == ImpactCollision::None
                && let Some(fp) = self.footprint(to_id)
            {
                target[0] = target[0].saturating_add((fp.w - 1).saturating_mul(128));
                target[1] = target[1].saturating_add((fp.h - 1).saturating_mul(128));
                flight_aim_x = (target[0] + 128).div_euclid(256);
                flight_aim_y = (target[1] + 128).div_euclid(256);
            }
            if collision == ImpactCollision::OnBridge {
                target[2] = self.missile_target(ti, flight_aim_x, flight_aim_y)[2];
            }
            self.shot_buf[index].effect.projectile_position = Some(origin);
            self.fire_rail(from_id, usize::from(rail - 1), kind);
            self.launch_rocket(kind, ballistics, origin, target, hull_yaw32, floor)
        } else {
            0
        };
        let record = Flight {
            boarding,
            rocket,
            launch_row: missile.map(|_| output),
            elite,
            gunner_mode,
            inviso: ballistics.inviso,
            cluster: ballistics.cluster,
            shell,
            missile,
            contact_point: scattered,
            optics: laser.map(|_| reflections::Optics {
                id: ballistics.laser_id,
                firepower,
            }),
            due_tick: self.tick.saturating_add(u32::from(flight)),
            from_id,
            to_id,
            from_x,
            from_y,
            from_air_height: effect.source_air_height,
            aim_x: flight_aim_x,
            aim_y: flight_aim_y,
            style: if delayed { style } else { 0 },
            flight,
            anim: ballistics.anim,
            impact_id: ballistics.impact_id,
            damage,
            verses,
            firer_side,
            targets,
            spread_256: ballistics.spread_256,
            edge_1000: ballistics.edge_1000,
            affects_allies,
            slot,
            payload_id: ballistics.payload_id,
            infantry_death: self
                .projectile_effects(ballistics.payload_id, from_id, slot)
                .infantry_death,
            collision,
            wall: impact.wall,
            wall_absolute: impact.wall_absolute,
            wood: impact.wood,
            shrapnel_count: impact.shrapnel_count,
            shrapnel_damage: impact.shrapnel_damage,
            shrapnel_range_256: impact.shrapnel_range_256,
            shrapnel_speed_256: impact.shrapnel_speed_256,
            shrapnel_targets: if impact.shrapnel_targets == 0 {
                TARGETS_ALL
            } else {
                impact.shrapnel_targets
            },
            is_shrapnel: false,
            rad_level: impact.rad_level,
            rad_radius_256: impact.rad_radius_256,
        };

        if let Some(ambient) = ballistics.sonic_damage
            && (ti.is_some()
                || matches!(self.weapon_order(ai),
                Order::AttackGround { x, y, .. } if (x, y) == cell))
        {
            self.shot_buf[index].flight = 0;
            self.shot_buf[index].style = 0;
            let round = Flight {
                damage: ambient,
                affects_allies: affects_allies
                    || (ti.is_some() && self.sonic_rescue(from_id, to_id)),
                // A cell order retains its own coordinates even when a projectile
                // would scatter or strike an intervening obstacle.
                aim_x: cell.0,
                aim_y: cell.1,
                ..record
            };
            self.emit_wave(round, ai, ti, ballistics.gravity);
        } else {
            if boarding {
                self.start_boarding(ai, to_id);
            }
            self.projectiles.flights.push(record);
        }
        if ballistics.magnetic {
            self.open_field(from_id, to_id, cell);
        }
        // This animation follows the round in object order. Its removal can
        // postpone the first visit of a later round, even with no image.
        if let Some(duration) = ballistics
            .muzzle_id
            .checked_sub(1)
            .and_then(|i| self.projectiles.muzzle_ticks.get(i as usize))
            .and_then(|frames| frames.get(Ballistics::muzzle_index(yaw32, frames.len())))
            .copied()
            .flatten()
        {
            let clock = self.queue_animation(duration);
            self.shot_buf[index].effect.animation_id = clock;
        }
        true
    }

    /// Impacts from the latest combat phase (includes misses). Cleared in [`Self::advance_projectiles`].
    pub fn impacts(&self) -> &[Shot] {
        &self.projectiles.impacts
    }

    /// Actual HP deductions from the latest combat phase; `to` is the victim id.
    pub fn hits(&self) -> &[Shot] {
        &self.projectiles.hits
    }

    /// Damage since the latest projectile phase began.
    /// Same clear cadence as [`Self::hits`]. Tuple:
    /// `(victim_id, victim_side, victim_kind, firer_id, firer_side, damage)`.
    pub fn combat_wounds(&self) -> &[(u32, u8, u8, u32, u8, i32)] {
        &self.projectiles.wounds[self.projectiles.combat_start..]
    }

    /// Stable damage input for every seat in the last completed tick. Host
    /// effects applied after that boundary enter the next tick in source order.
    pub fn settled_wounds(&self) -> &[(u32, u8, u8, u32, u8, i32)] {
        &self.projectiles.wounds[..self.projectiles.settled_end]
    }

    /// Campaign HP drops for trigger observe: `(id, prev_hp, new_hp, max_hp, is_combat)`.
    ///
    /// Combat detonations (`is_combat=true`) land in this buffer the same tick as
    /// [`Self::hits`] and clear with them. Script cell damage
    /// ([`Self::scenario_damage`], `is_combat=false`) waits in a pending Vec and is
    /// promoted on the next [`Self::advance_projectiles`] cleanup so post-observe
    /// script calls are not lost or duplicated.
    ///
    /// Pre-clear combat (mind-control overload via [`Self::tick_control`]) also stages
    /// through pending with `is_combat=true` so the same-tick promote keeps the event
    /// without double-fire or loss when `tick_control` runs before buffer clear.
    ///
    /// Non-campaign battles never push here (empty slice, no scan).
    ///
    /// TODO(compat): other HP mutation paths (heal / production cap / garrison /
    /// charges / pure remove) are not wired yet — only real positive combat,
    /// overload combat, and scenario cell damage that actually reduce HP are recorded.
    pub fn campaign_health_changes(&self) -> &[(u32, i32, i32, i32, bool)] {
        &self.projectiles.health_changes
    }

    /// Seat for a wound packet. `firer_id == 0` is source-free (seat 0) and must
    /// not be confused with a living player-0 unit (`firer_id != 0`, side 0).
    /// Missing / dead firers also resolve to source-free seat 0.
    pub(super) fn wound_firer_side(&self, firer_id: u32) -> u8 {
        if firer_id == 0 {
            return 0;
        }
        match self.index_of(firer_id) {
            Some(i) if self.units[i].hp > 0 => self.units[i].side,
            _ => 0,
        }
    }

    /// Record one skirmish / threat wound packet (all battles).
    /// `firer_id == 0` keeps source-free seat provenance for superweapons;
    /// a real player-0 firer keeps `firer_id != 0` with `firer_side == 0`.
    pub(super) fn push_combat_wound(
        &mut self,
        victim_id: u32,
        firer_id: u32,
        firer_side: u8,
        damage: i32,
    ) {
        if damage <= 0 {
            return;
        }
        let Some(vi) = self.index_of(victim_id) else {
            return;
        };
        self.record_wound(vi, firer_id, firer_side, damage);
    }

    fn record_wound(&mut self, vi: usize, firer_id: u32, firer_side: u8, damage: i32) {
        self.fear_on_hit(vi, firer_id != 0);
        let u = self.units[vi];
        self.projectiles
            .wounds
            .push((u.id, u.side, u.kind, firer_id, firer_side, damage));
    }

    /// A real source, a source-free combat effect (zero), and a scenario change
    /// (none) have distinct alert and campaign semantics.
    fn observe_hp_change(
        &mut self,
        ui: usize,
        before: i32,
        after: i32,
        source: Option<u32>,
        pending: bool,
    ) {
        self.observe_damage_smoke(ui, before, after);
        if after >= before || before <= 0 {
            return;
        }
        let u = self.units[ui];
        let (w, h) = if u.kind == super::KIND_BASE {
            self.structure_size(u.id).unwrap_or((1, 1))
        } else {
            (1, 1)
        };
        let strength = self.unit_max_hp(ui);
        self.projectiles.damage_cues.push(DamageCue {
            tick: self.tick,
            target: u.id,
            x: u.x + w / 2,
            y: u.y + h / 2,
            previous: before,
            current: after,
            strength,
            side: u.side,
            kind: u.kind,
            sourced: source.is_some_and(|id| id != 0),
            single_cell: (w, h) == (1, 1),
        });
        if self.campaign {
            let event = (
                u.id,
                before.clamp(0, strength),
                after.clamp(0, strength),
                strength,
                source.is_some(),
            );
            if pending {
                self.projectiles.health_pending.push(event);
            } else {
                self.projectiles.health_changes.push(event);
            }
        }
    }

    pub(super) fn observe_hit(&mut self, ui: usize, before: i32, after: i32, attacker: u32) {
        self.observe_hp_change(
            ui,
            before,
            after,
            Some(attacker),
            self.projectiles.before_projectiles,
        );
    }

    pub(super) fn observe_hit_pre_clear(
        &mut self,
        ui: usize,
        before: i32,
        after: i32,
        attacker: u32,
    ) {
        self.observe_hp_change(ui, before, after, Some(attacker), true);
    }

    /// Source-free damage or a scripted change. Scripts survive the next combat reset.
    pub(super) fn push_campaign_health_change(
        &mut self,
        id: u32,
        ui: usize,
        before: i32,
        after: i32,
        combat: bool,
    ) {
        debug_assert_eq!(id, self.units[ui].id);
        self.observe_hp_change(ui, before, after, combat.then_some(0), !combat);
    }

    /// Promote source-free pre-combat changes once when projectile processing begins.
    pub(super) fn push_campaign_health_change_pre_clear(
        &mut self,
        id: u32,
        ui: usize,
        before: i32,
        after: i32,
        combat: bool,
    ) {
        debug_assert_eq!(id, self.units[ui].id);
        self.observe_hp_change(ui, before, after, combat.then_some(0), true);
    }

    /// Initialize the shared sequence once when loading a scenario. An
    /// active battle cannot be rewound by rebinding weapons or movement.
    pub fn seed_scenario(&mut self, seed: u32) {
        if self.tick == 0 {
            self.scenario_rng = crate::time::scenario::ScenarioRng::new(seed);
            self.projectiles.jitter_rearm = true;
        }
    }

    /// A full reload varies the base delay before applying veteran and
    /// status multipliers. Inter-shot gaps have their own timing.
    pub(super) fn full_rearm(&mut self, id: u32, rider: Option<usize>, rof: u16) -> u16 {
        let base = if self.projectiles.jitter_rearm {
            rof.saturating_add(self.scenario_rng.range(0..=2) as u16)
        } else {
            rof
        };
        if let Some(i) = rider {
            let (row, _) = self.transport.rider_combat(i);
            let delay = row
                .veteran
                .multiplier(super::ability_bits::ROF, &self.abilities.globals.veteran)
                .apply_u16(base);
            self.status_weapon_delay(id, delay)
        } else {
            self.effective_rof_delay(id, base)
        }
    }

    fn burst_inter_delay(&mut self, configured: u8) -> u16 {
        if configured == 0 {
            self.scenario_rng.range(3..=5) as u16
        } else {
            u16::from(configured)
        }
    }

    /// Planting uses the secondary weapon's rearm timer without firing
    /// a projectile or consuming a shot from a pending volley.
    pub(super) fn rearm_after_sabotage(&mut self, ui: usize) {
        let agent = &self.agents[ui];
        let Some(secondary) = agent.spec.and_then(|spec| spec.secondary) else {
            self.agents[ui].cooldown = 1;
            return;
        };
        let index = usize::from(agent.burst.index);
        let shot = &agent.ballistics[1];
        let delay = if index < usize::from(shot.burst.max(1)) {
            let configured = if (1..=4).contains(&index) {
                shot.burst_delays[index - 1]
            } else {
                0
            };
            self.burst_inter_delay(configured)
        } else {
            self.full_rearm(self.units[ui].id, None, secondary.rof)
        };
        self.agents[ui].cooldown = delay;
    }

    /// Update `Agent::burst` / cooldown after a shot that actually fires.
    fn apply_burst_after_fire(&mut self, ai: usize, to_id: u32, ballistics: &Ballistics, rof: u16) {
        if ballistics.disguise_flash_ticks != 0
            && let Some(row) = self.abilities.rows.get_mut(ai)
            && row.disguise.when_still
        {
            row.disguise.flash_until = self
                .tick
                .saturating_add(u32::from(ballistics.disguise_flash_ticks));
        }
        let mut burst = core::mem::take(&mut self.agents[ai].burst);
        let mut delay =
            self.advance_volley(&mut burst, self.units[ai].id, None, to_id, ballistics, rof);
        if !ballistics.fixed_rearm()
            && burst.left == 0
            && let Some(q) = self.agents[ai]
                .quarters
                .as_deref()
                .filter(|q| q.firing_count > 0)
        {
            // The random rearm and veteran modifiers apply before the
            // integer division among occupied seats. Scale only full reloads.
            let shared = delay / u16::from(q.firing_count);
            delay = (u32::from(shared) * 1000 / q.occupy_rof_1000.max(1)).min(u32::from(u16::MAX))
                as u16;
        }
        self.agents[ai].cooldown = delay;
        self.agents[ai].burst = burst;
    }

    fn rearm_weapon(
        &mut self,
        ai: usize,
        rider: Option<usize>,
        from_id: u32,
        to_id: u32,
        gun: &Ballistics,
        rof: u16,
    ) {
        let Some(i) = rider else {
            self.apply_burst_after_fire(ai, to_id, gun, rof);
            return;
        };
        let mut burst = core::mem::take(&mut self.transport.rider_combat_mut(i).1.burst);
        let delay = self.advance_volley(&mut burst, from_id, Some(i), to_id, gun, rof);
        let (_, agent) = self.transport.rider_combat_mut(i);
        agent.cooldown = delay;
        agent.burst = burst;
    }

    fn advance_volley(
        &mut self,
        burst: &mut BurstState,
        unit_id: u32,
        rider: Option<usize>,
        to_id: u32,
        ballistics: &Ballistics,
        rof: u16,
    ) -> u16 {
        let mut reload = rof;
        if burst.continues_at(to_id) {
            burst.left -= 1;
            burst.index = burst.index.saturating_add(1);
            if burst.left == 0 {
                reload = burst.rof;
                *burst = BurstState::default();
            }
        } else if ballistics.burst > 1 {
            let left = ballistics.burst - 1;
            *burst = BurstState {
                left,
                index: 0,
                target: to_id,
                rof,
                delays: ballistics.burst_delays,
            };
            if usize::from(left) > burst.delays.len()
                && let Some(row) = self.projectiles.burst_tails.get_mut(&unit_id)
            {
                row.committed.clone_from(&row.configured);
            }
        } else {
            *burst = BurstState::default();
        }
        if ballistics.fixed_rearm() {
            return rof;
        }
        if burst.left == 0 {
            return self.full_rearm(unit_id, rider, reload);
        }
        let index = usize::from(burst.index);
        let configured = if index < burst.delays.len() {
            burst.delays[index]
        } else {
            self.projectiles
                .burst_tails
                .get(&unit_id)
                .and_then(|row| row.committed.as_deref())
                .and_then(|tail| tail.get(index - burst.delays.len()))
                .copied()
                .unwrap_or(0)
        };
        let delay = self.burst_inter_delay(configured);
        self.status_weapon_delay(unit_id, delay)
    }

    fn burst_still_valid(&self, ui: usize) -> bool {
        if ui >= self.units.len() || self.units[ui].hp <= 0 {
            return false;
        }
        if !self.has_weapon(ui) {
            return false;
        }
        let target = match self.agents[ui].order {
            Order::AttackGround { x, y, scenery } => {
                return self.agents[ui].burst.target == 0
                    && (!scenery || self.has_scenery(x, y))
                    && self.ground_weapon(ui, x, y).is_some();
            }
            Order::Attack { target } | Order::Guard { target } => target,
            _ => return false,
        };
        if target != self.agents[ui].burst.target {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if self.units[ti].hp <= 0 {
            return false;
        }
        // Skirmish / campaign: keep volley while combat targeting still allows it.
        if !self.combat_may_target(ui, ti) && !self.directed_fire(ui, ti) {
            return false;
        }
        if !self.can_engage_target(ui, ti) {
            return false;
        }
        if self.hit_damage(ui, ti) <= 0 {
            return false;
        }
        true
    }

    fn shot_payload(&self, ai: usize, ti: Option<usize>, cell: (i32, i32)) -> Option<ShotPayload> {
        match self.agents[ai].spec.as_ref() {
            Some(_) => {
                let (slot, weapon) = match ti {
                    Some(ti) => self.tracked_weapon(ai, ti)?,
                    None => self.ground_weapon(ai, cell.0, cell.1)?,
                };
                let ballistics = self.agents[ai].ballistics[usize::from(slot)];
                // Deploy moves the alternate ballistics to the primary
                // position. Profiles and presentation still use the source
                // weapon slot, even if the shooter packs up before impact.
                let source = self.stance_weapon_source(ai, slot);
                Some(ShotPayload::new(source, ballistics, weapon))
            }
            None => {
                let stats = kind_stats(self.units[ai].kind);
                Some(ShotPayload {
                    slot: 0,
                    ballistics: self.agents[ai].ballistics[0],
                    damage: stats.damage,
                    verses: [1000; 11],
                    rof: stats.cooldown,
                    targets: TARGETS_ALL,
                })
            }
        }
    }

    /// Sample once while the attacker and the target are still indexed.
    fn fire_bearings(&self, ai: usize, cell: (i32, i32)) -> (u16, u16) {
        let agent = &self.agents[ai];
        if agent.mobility == MOBILITY_FLY
            && let Some(yaw) = self.airfield.yaw(self.units[ai].id)
        {
            return (yaw, yaw);
        }
        if let Some(turret) = agent.turret {
            let hull = agent.body.map_or(turret.body_yaw32, |body| body.yaw32);
            return (turret.yaw32, hull);
        }
        let facing = agent.body.map_or_else(
            || {
                let dx = cell.0 - self.units[ai].x;
                let dy = cell.1 - self.units[ai].y;
                super::turret::yaw32_from_delta(dx, dy)
            },
            |body| body.yaw32,
        );
        (facing, facing)
    }

    pub(super) fn detonate_wreck(
        &mut self,
        unit: super::Unit,
        position: [i32; 3],
        deck: bool,
        payload: CrashPayload,
    ) {
        self.queue_blast(unit, position, deck, payload);
        self.resolve_death_chain();
    }

    fn death_round(
        unit: super::Unit,
        position: [i32; 3],
        deck: bool,
        payload: CrashPayload,
    ) -> Flight {
        let blast = payload.blast;
        let (rad_level, rad_radius_256) = payload.radiation.unwrap_or_default();
        Flight {
            rad_level,
            rad_radius_256,
            from_id: unit.id,
            firer_side: unit.side,
            from_x: unit.x,
            from_y: unit.y,
            aim_x: unit.x,
            aim_y: unit.y,
            contact_point: Some(position),
            inviso: payload.inviso,
            collision: if deck {
                ImpactCollision::OnBridge
            } else {
                ImpactCollision::None
            },
            anim: payload.anim,
            impact_id: payload.impact_id,
            targets: TARGETS_ALL,
            damage: blast.damage,
            verses: blast.verses,
            spread_256: blast.spread_256,
            edge_1000: blast.edge_1000,
            infantry_death: blast.infantry_death,
            affects_allies: blast.affects_allies,
            wall: blast.wall,
            wall_absolute: blast.wall_absolute,
            wood: blast.wood,
            ..Flight::default()
        }
    }

    fn detonate_flight(&mut self, flight: Flight) {
        self.detonate_at(flight, None);
    }

    fn detonate_at(&mut self, flight: Flight, offset_origin: Option<[i32; 3]>) {
        let (impact_x, impact_y, homing_alive) = self.impact_cell(&flight);
        let position = flight.missile.map(|m| m.position).or(flight.contact_point);
        let impact_index = self.open_impact(&flight, impact_x, impact_y, homing_alive);

        // Destruction and any wreck parts precede the weapon's own
        // presentation and debris. The latter keep the physical hit point.
        self.apply_contact(flight, impact_x, impact_y, homing_alive, impact_index);
        if let Some(point) = offset_origin {
            self.offset_impact_image(impact_index, point);
        }
        if !self.projectiles.debris_profiles.is_empty() {
            self.admit_impact_debris(&flight, position.or(offset_origin), impact_x, impact_y);
        }
    }

    /// Roll once per invisible contact regardless of visibility or mounted art.
    /// Damage, radiation and debris keep the original centre.
    fn offset_impact_image(&mut self, index: usize, point: [i32; 3]) {
        let direction = self.scenario_rng.next_u32() as u8;
        let offset = self.radial_point(point, 32, direction);
        self.projectiles.impacts[index].effect.projectile_position = Some(offset);
    }

    fn open_impact(
        &mut self,
        flight: &Flight,
        impact_x: i32,
        impact_y: i32,
        homing_alive: bool,
    ) -> usize {
        let airborne_target = self.index_of(flight.to_id).filter(|&ti| {
            (self.agents[ti].mobility == MOBILITY_FLY || self.parachuting_at(ti))
                && (homing_alive || (self.units[ti].x, self.units[ti].y) == (impact_x, impact_y))
        });
        let position = flight.missile.map(|m| m.position).or(flight.contact_point);
        let target_air_height = if let Some(point) = position {
            let floor = self.missile_target(None, impact_x, impact_y)[2];
            point[2].saturating_sub(floor).max(0) as u32
        } else {
            airborne_target.map_or(0, |ti| self.agents[ti].motion.air_height)
        };
        let impact_index = self.projectiles.impacts.len();
        let contact = if self.cell_is_water(impact_x, impact_y)
            && flight.collision != ImpactCollision::OnBridge
            && airborne_target.is_none()
            && (flight.contact_point.is_none() || target_air_height == 0)
        {
            ShotContact::Water
        } else {
            ShotContact::Impact
        };
        self.projectiles.impacts.push(Shot {
            from: flight.from_id,
            to: flight.to_id,
            x: flight.from_x,
            y: flight.from_y,
            tx: impact_x,
            ty: impact_y,
            tick: self.tick,
            flight: flight.flight,
            style: flight.style,
            anim: flight.anim,
            effect: ShotEffect {
                report: None,
                occupant_elite: None,
                animation_id: 0,
                rotary_pair: None,
                elite: flight.elite,
                gunner_mode: flight.gunner_mode,
                arc: None,
                projectile_position: position,
                laser: None,
                source_air_height: flight.from_air_height,
                target_air_height,
                profile: flight.impact_id,
                damage: flight.damage,
                contact,
            },
            beam: None,
            slot: flight.slot,
            yaw32: 0,
            hull_yaw32: 0,
        });

        impact_index
    }

    fn apply_contact(
        &mut self,
        flight: Flight,
        impact_x: i32,
        impact_y: i32,
        homing_alive: bool,
        impact_index: usize,
    ) {
        if flight.boarding {
            if flight.to_id != 0 {
                self.boarding_contact(flight, flight.collision != ImpactCollision::Wall);
            }
            return;
        }
        if flight.damage < 0 {
            self.restore_health(flight.to_id, flight.damage.saturating_neg());
            return;
        }
        // Splits inspect the occupied impact cell before a lethal hit or
        // terrain change can remove the target. Their rounds visit later.
        if let Some(optics) = flight.optics {
            self.reflect_laser(&flight, optics, impact_x, impact_y);
        }

        // Weapon RadLevel → radiation site at the impact cell (baseline Warhead.detonate).
        // Shrapnel children skip; parent detonation covers the epicenter once.
        if !flight.is_shrapnel && flight.rad_level > 0 && flight.rad_radius_256 > 0 {
            let _ = self.create_rad_site_256(
                impact_x,
                impact_y,
                flight.rad_level,
                flight.rad_radius_256,
            );
        }

        // The gas payload is a status duration, not damage to a primary
        // victim. A cell detonation also applies when the centre is empty.
        let effects = self.flight_effects(&flight);
        if flight.spread_256 != 0 && effects.psychedelic {
            self.resolve_blast(
                &flight,
                (impact_x, impact_y),
                homing_alive,
                false,
                Some(impact_index),
            );
            return;
        }

        // Special warhead on the aimed primary before ordinary splash / terrain.
        // Consuming warheads skip HP splash and terrain (baseline detonateNormally=false).
        let mut detonate_normally = true;
        let mut delay_kill_primary = false;
        if flight.collision != ImpactCollision::Wall
            && let Some((primary_id, _)) =
                self.direct_victim(&flight, impact_x, impact_y, homing_alive)
            && let (Some(ai), Some(ti)) = (self.index_of(flight.from_id), self.index_of(primary_id))
            && self.units[ai].hp > 0
            && self.units[ti].hp > 0
            && effects.any()
        {
            let hit = self.warhead_hit(ai, ti, flight.damage, flight.slot, Some(effects));
            detonate_normally = hit.detonate_normally;
            delay_kill_primary =
                effects.causes_delay_kill && self.units[ti].kind == super::KIND_BASE;
        }

        if !detonate_normally {
            self.spawn_shrapnel(&flight, impact_x, impact_y);
            return;
        }

        self.resolve_blast(
            &flight,
            (impact_x, impact_y),
            homing_alive,
            delay_kill_primary,
            Some(impact_index),
        );
        self.spawn_shrapnel(&flight, impact_x, impact_y);
    }

    /// A falling part can detonate a warhead at a physical coordinate
    /// without creating a weapon shot or a second impact animation.
    fn resolve_blast(
        &mut self,
        flight: &Flight,
        (impact_x, impact_y): (i32, i32),
        homing_alive: bool,
        delay_kill_primary: bool,
        impact_index: Option<usize>,
    ) {
        self.resolve_blast_from(
            flight,
            (impact_x, impact_y),
            homing_alive,
            delay_kill_primary,
            impact_index,
            None,
        );
    }

    /// Resolve an externally triggered warhead without inventing a primary
    /// target, reading the launcher's gun, or creating another impact sprite.
    pub fn detonate_power(
        &mut self,
        side: u8,
        firer: u32,
        cell: (i32, i32),
        blast: crate::combat::debris::Blast,
        effects: super::WarheadEffects,
    ) {
        self.ensure_occupancy();
        let (x, y) = cell;
        let flight = Flight {
            from_id: firer,
            firer_side: side,
            from_x: x,
            from_y: y,
            aim_x: x,
            aim_y: y,
            contact_point: Some(self.missile_target(None, x, y)),
            targets: TARGETS_ALL,
            damage: blast.damage,
            verses: blast.verses,
            spread_256: blast.spread_256,
            edge_1000: blast.edge_1000,
            infantry_death: blast.infantry_death,
            affects_allies: blast.affects_allies,
            wall: blast.wall,
            wall_absolute: blast.wall_absolute,
            wood: blast.wood,
            ..Flight::default()
        };
        self.resolve_blast_from(&flight, cell, false, false, None, Some(effects));
    }

    fn resolve_blast_from(
        &mut self,
        flight: &Flight,
        (impact_x, impact_y): (i32, i32),
        homing_alive: bool,
        delay_kill_primary: bool,
        impact_index: Option<usize>,
        power: Option<super::WarheadEffects>,
    ) {
        let effects = power.unwrap_or_else(|| self.flight_effects(flight));
        let mut receivers =
            self.blast_receivers(flight, (impact_x, impact_y), homing_alive, effects);
        let base = receivers.start;
        let primary_hurt = self.damage_receivers(
            flight,
            &mut receivers,
            effects,
            delay_kill_primary,
            impact_index,
        );
        self.projectiles.candidates.truncate(base);
        // Finish direct and area damage on the original layer. A collapse
        // removes ground victims and detaches actors from the deck.
        if !effects.psychedelic && !effects.psychic_damage {
            self.apply_terrain_damage(flight, impact_x, impact_y);
        }
        if primary_hurt {
            self.retaliate_from_primary(flight);
        }
    }

    fn blast_receivers(
        &mut self,
        flight: &Flight,
        (impact_x, impact_y): (i32, i32),
        homing_alive: bool,
        effects: super::WarheadEffects,
    ) -> core::ops::Range<usize> {
        self.blast_scenery(flight, (impact_x, impact_y), effects);
        let base = self.projectiles.candidates.len();
        if flight.collision == ImpactCollision::Wall && flight.spread_256 == 0 {
            // Wall clip with no CellSpread: no phantom unit hit beyond the wall.
        } else if flight.spread_256 == 0 {
            if let Some((victim_id, dist)) =
                self.direct_victim(flight, impact_x, impact_y, homing_alive)
            {
                self.projectiles.candidates.push(BlastReceiver {
                    id: victim_id,
                    distance: dist,
                    ..Default::default()
                });
            }
        } else {
            self.area_receivers(flight, (impact_x, impact_y), homing_alive);
        }
        base..self.projectiles.candidates.len()
    }

    /// Hits of a scripted detonation at a physical point, in visit order.
    /// Without CellSpread it reaches the structure in that cell and actors
    /// that stand exactly on the point.
    pub(super) fn scripted_hits(
        &mut self,
        point: [i32; 3],
        blast: crate::combat::debris::Blast,
        prone: Option<u16>,
    ) -> alloc::vec::Vec<(u32, i32)> {
        let cell = (
            (point[0] + 128).div_euclid(256),
            (point[1] + 128).div_euclid(256),
        );
        let flight = Flight {
            contact_point: Some(point),
            targets: TARGETS_ALL,
            damage: blast.damage,
            verses: blast.verses,
            spread_256: blast.spread_256,
            edge_1000: blast.edge_1000,
            affects_allies: true,
            wall: blast.wall,
            wall_absolute: blast.wall_absolute,
            wood: blast.wood,
            ..Flight::default()
        };
        self.blast_scenery(&flight, cell, super::WarheadEffects::default());
        let base = self.projectiles.candidates.len();
        self.area_receivers(&flight, cell, false);
        let mut hits = alloc::vec::Vec::new();
        for i in base..self.projectiles.candidates.len() {
            let BlastReceiver { id, distance, .. } = self.projectiles.candidates[i];
            let Some(vi) = self.index_of(id) else {
                continue;
            };
            if !self.splash_eligible(&flight, vi, false) || self.status_invulnerable(id) {
                continue;
            }
            let armor = self.agents[vi].spec.map_or(0, |s| s.armor.min(10));
            let raw = self.infantry_raw_damage(vi, flight.damage, prone);
            let applied = self.veteran_armor_at(vi).absorb(scatter::damage(
                raw,
                distance,
                flight.spread_256,
                flight.edge_1000,
                flight.verses[usize::from(armor)],
            ));
            if applied > 0 {
                hits.push((id, applied));
            }
        }
        self.projectiles.candidates.truncate(base);
        hits
    }

    fn blast_scenery(
        &mut self,
        flight: &Flight,
        (impact_x, impact_y): (i32, i32),
        effects: super::WarheadEffects,
    ) {
        if !effects.psychedelic && flight.wood && flight.damage > 0 {
            self.scenery_blast(flight, impact_x, impact_y);
        }
        if !effects.psychedelic && (flight.wall || flight.wall_absolute || flight.wood) {
            let damage = if flight.wall_absolute {
                -1
            } else {
                flight.damage
            };
            self.wall_blast(
                (impact_x, impact_y),
                flight.spread_256,
                damage,
                !flight.wall && !flight.wall_absolute,
            );
        }
    }

    fn area_receivers(
        &mut self,
        flight: &Flight,
        (impact_x, impact_y): (i32, i32),
        homing_alive: bool,
    ) {
        let base = self.projectiles.candidates.len();
        self.collect_spread_candidates(flight, impact_x, impact_y);
        // During a stride the reserved cell can be one cell ahead of the
        // target. A confirmed physical contact still receives full damage.
        if homing_alive
            && (flight.missile.is_some() || flight.live_shell())
            && self
                .index_of(flight.to_id)
                .is_some_and(|i| self.units[i].kind != super::KIND_BASE)
        {
            if let Some(hit) = self.projectiles.candidates[base..]
                .iter_mut()
                .find(|r| r.id == flight.to_id)
            {
                hit.distance = 0;
            } else {
                self.projectiles.candidates.push(BlastReceiver {
                    id: flight.to_id,
                    ..Default::default()
                });
            }
        }
        // Preserve spread order for casualties, follow-up animations
        // and their random draws. Duplicate reservations share one key.
        let rows = &mut self.projectiles.candidates;
        rows[base..].sort_unstable();
        if base == 0 {
            rows.dedup_by_key(|r| (r.cell, r.id));
        } else {
            // A child blast must leave its caller's receiver list untouched.
            let mut write = base;
            for read in base..rows.len() {
                let row = rows[read];
                if write > base && (rows[write - 1].cell, rows[write - 1].id) == (row.cell, row.id)
                {
                    continue;
                }
                rows[write] = row;
                write += 1;
            }
            rows.truncate(write);
        }
    }

    fn damage_receivers(
        &mut self,
        flight: &Flight,
        receivers: &mut core::ops::Range<usize>,
        effects: super::WarheadEffects,
        delay_kill_primary: bool,
        impact_index: Option<usize>,
    ) -> bool {
        let source = if effects.psychedelic {
            self.index_of(flight.from_id)
        } else {
            None
        };
        let mut primary_hurt = false;
        for i in receivers {
            let BlastReceiver {
                id: victim_id,
                distance: dist_256,
                ..
            } = self.projectiles.candidates[i];
            let Some(vi) = self.index_of(victim_id) else {
                continue;
            };
            if self.units[vi].hp <= 0 {
                continue;
            }
            if !self.splash_eligible(flight, vi, effects.psychedelic) {
                continue;
            }
            // Iron curtain / temporal warp: no ordinary HP from this detonation.
            if self.status_invulnerable(victim_id) {
                if let Some(index) = impact_index {
                    self.projectiles.impacts[index].effect.contact = ShotContact::Nullified;
                }
                continue;
            }
            let armor = self.agents[vi].spec.map(|s| s.armor.min(10)).unwrap_or(0);
            let verse = flight.verses[usize::from(armor)];
            let raw = self.infantry_raw_damage(vi, flight.damage, effects.prone_damage_1000);
            // Distance gates inclusion in the cloud. Once admitted, the
            // timer uses the centre damage for this armour class.
            if effects.psychedelic {
                let duration = scatter::damage(raw, 0, flight.spread_256, flight.edge_1000, verse);
                self.psychedelic_hit(flight.firer_side, source, vi, duration);
                continue;
            }
            let mut applied =
                scatter::damage(raw, dist_256, flight.spread_256, flight.edge_1000, verse);
            if applied == 0 {
                continue;
            }
            if effects.psychic_damage && self.status_immune_psionics(victim_id) {
                continue;
            }
            // Veteran STRONGER divides received damage (baseline Warhead.computeDamage).
            applied = self.veteran_armor_at(vi).absorb(applied);
            if applied == 0 {
                continue;
            }
            // Delay-kill buildings: leave 1 HP when this hit would finish them.
            if delay_kill_primary && victim_id == flight.to_id && applied >= self.units[vi].hp {
                applied = self.units[vi].hp.saturating_sub(1);
                if applied == 0 {
                    continue;
                }
            }
            let before = self.units[vi].hp;
            self.units[vi].hp = self.units[vi].hp.saturating_sub(applied);
            let after = self.units[vi].hp;
            // All battles: wound packet for skirmish threat (firer seat snapshot).
            if applied > 0 && before > after {
                if after > 0 {
                    self.scatter_on_wound(vi, flight.from_id, flight.firer_side);
                }
                self.record_wound(
                    vi,
                    flight.from_id,
                    flight.firer_side,
                    before.saturating_sub(after),
                );
                if self.projectiles.before_projectiles {
                    self.abilities_on_wound(vi, before.saturating_sub(after));
                }
            }
            self.observe_hit(vi, before, after, flight.from_id);
            // First living→dead combat kill only; attacker is flight firer (splash included).
            // Mutual exclusion: already-dead victims skipped above; non-lethal skips here.
            if before > 0 && after <= 0 {
                self.combat_fell_by(vi, flight.infantry_death, flight.firer_side);
                self.record_combat_loss(victim_id, flight.from_id, Some(flight.firer_side));
                let _ = self.abilities_note_kill(flight.from_id, victim_id, false);
            }
            if victim_id == flight.to_id {
                primary_hurt = true;
                // Friendly fire (affects_allies / allied firer) must not arm player retaliate.
                if self.units[vi].side == SIDE_PLAYER
                    && self
                        .retaliation_source(vi, flight.from_id, flight.firer_side)
                        .is_some()
                {
                    self.agents[vi].retaliate = true;
                }
            }
            let vx = self.units[vi].x;
            let vy = self.units[vi].y;
            self.projectiles.hits.push(Shot {
                from: flight.from_id,
                to: victim_id,
                x: flight.from_x,
                y: flight.from_y,
                tx: vx,
                ty: vy,
                tick: self.tick,
                flight: flight.flight,
                style: flight.style,
                anim: flight.anim,
                effect: ShotEffect {
                    target_air_height: self.agents[vi].motion.air_height,
                    ..impact_index
                        .map(|i| self.projectiles.impacts[i].effect)
                        .unwrap_or_else(|| ShotEffect {
                            projectile_position: flight.contact_point,
                            elite: flight.elite,
                            gunner_mode: flight.gunner_mode,
                            damage: flight.damage,
                            contact: ShotContact::Impact,
                            ..ShotEffect::default()
                        })
                },
                beam: None,
                slot: flight.slot,
                yaw32: 0,
                hull_yaw32: 0,
            });
            if !self.projectiles.deaths.pending.is_empty() {
                break;
            }
        }

        primary_hurt
    }

    fn impact_cell(&self, flight: &Flight) -> (i32, i32, bool) {
        if let Some(position) = flight
            .missile
            .map(|m| m.position)
            .or_else(|| flight.contact_point.filter(|_| flight.live_shell()))
        {
            let [mx, my, _] = position;
            let x = mx.saturating_add(128).div_euclid(256);
            let y = my.saturating_add(128).div_euclid(256);
            // A lost lock or an obstacle cannot teleport the explosion
            // to a target which has moved beyond the contact cell.
            let hit = self.index_of(flight.to_id).is_some_and(|i| {
                self.units[i].hp > 0
                    && !self.units[i].in_parasite_limbo()
                    && (self.missile_target(Some(i), x, y) == position
                        || (flight.live_shell()
                            && self.units[i].kind == super::KIND_BASE
                            && self.unit_covers_cell(i, x, y)))
            });
            return (x, y, hit);
        }
        match flight.style {
            2 => {
                if let Some(ti) = self.index_of(flight.to_id)
                    && self.units[ti].hp > 0
                    && !self.units[ti].in_parasite_limbo()
                {
                    return (self.units[ti].x, self.units[ti].y, true);
                }
                (flight.aim_x, flight.aim_y, false)
            }
            // Arc and instant land on the aimed cell (instant aims at fire-time target cell).
            _ => (flight.aim_x, flight.aim_y, false),
        }
    }

    fn direct_victim(
        &self,
        flight: &Flight,
        impact_x: i32,
        impact_y: i32,
        homing_alive: bool,
    ) -> Option<(u32, u32)> {
        let ti = self.index_of(flight.to_id)?;
        if self.units[ti].hp <= 0 {
            return None;
        }
        match flight.style {
            1 if flight.live_shell() => return homing_alive.then_some((flight.to_id, 0)),
            1 => {
                // Arc: no phantom hit if the target left the aimed cell.
                if !self.unit_covers_cell(ti, flight.aim_x, flight.aim_y) {
                    return None;
                }
            }
            2 => {
                if !homing_alive {
                    return None;
                }
            }
            _ => {
                // Instant: must still occupy the impact cell recorded at fire.
                if !self.unit_covers_cell(ti, impact_x, impact_y) {
                    return None;
                }
            }
        }
        let dist = if flight.missile.is_some() && homing_alive {
            0
        } else {
            self.unit_dist_256(ti, impact_x, impact_y)
        };
        Some((flight.to_id, dist))
    }

    fn collect_spread_candidates(&mut self, flight: &Flight, impact_x: i32, impact_y: i32) {
        let radius_cells = spread_scan_radius(flight.spread_256);
        if radius_cells == 0 && flight.contact_point.is_none() {
            return;
        }
        let point = flight.missile.map(|m| m.position).or(flight.contact_point);
        let tile = self.terrain_grid().and_then(|g| g.get(impact_x, impact_y));
        let floor = tile.map_or(0, |c| c.surface_z(false, 0, 0));
        let height = point.map(|p| p[2].saturating_sub(floor));
        // The impact selects one connected surface, even if the other
        // traffic layer is geometrically within the sphere.
        let site = BlastSite {
            x: impact_x,
            y: impact_y,
            point,
            // Truncate CellSpread + 0.99 in 256-fixed cells.
            radius: (u32::from(flight.spread_256) + 253) / 256,
            upper: tile.is_some_and(|c| c.is_high_bridge())
                && height.map_or(flight.collision == ImpactCollision::OnBridge, |h| h > 128),
            raised: height.is_some_and(|h| h > 0),
            wave: false,
        };
        // Airborne fixed-wing targets use half the physical blast distance.
        // Leave one more cell for a moving target's reserved position.
        let scan_air = !self.air_occ.is_empty();
        let r = if scan_air && flight.contact_point.is_some() && targets_match(flight.targets, true)
        {
            radius_cells * 2 + 1
        } else if point.is_some() {
            radius_cells + 1
        } else {
            radius_cells
        };
        for dy in -r..=r {
            for dx in -r..=r {
                let cx = impact_x.saturating_add(dx);
                let cy = impact_y.saturating_add(dy);
                let Some(ci) = self.cell_index(cx, cy) else {
                    continue;
                };
                self.collect_surface_occupants(flight, site, (cx, cy), ci);
                if scan_air {
                    self.push_spread_mark(
                        flight,
                        site,
                        (cx, cy),
                        self.layer_mark(ci, MOBILITY_FLY),
                    );
                    if !self.air_transit.is_empty() {
                        let mut i = 0;
                        while let Some(&mark) = self.air_transit.get(&ci).and_then(|v| v.get(i)) {
                            self.push_spread_mark(flight, site, (cx, cy), mark);
                            i += 1;
                        }
                    }
                }
            }
        }
    }

    /// Shared ground/deck lookup for radial blasts and swept cell contacts.
    fn collect_surface_occupants(
        &mut self,
        flight: &Flight,
        site: BlastSite,
        (cx, cy): (i32, i32),
        ci: usize,
    ) {
        if site.upper {
            if let Some(deck) = self.deck_traffic.get(&ci) {
                let slots = *deck.slots.slots();
                let top = self.deck_mark(ci, true);
                self.push_spread_stack(flight, site, (cx, cy), top, slots);
                if let Some(i) = self.covered_crush_target(ci, true) {
                    self.push_spread_mark(flight, site, (cx, cy), i as u32 + 1);
                }
            }
        } else {
            let top = self.layer_mark(ci, MOBILITY_LAND);
            if top != 0 {
                if let Some(slots) = self.occ_subs.sub_slots(cx, cy) {
                    self.push_spread_stack(flight, site, (cx, cy), top, *slots.slots());
                } else {
                    self.push_spread_mark(flight, site, (cx, cy), top);
                }
                if let Some(i) = self.covered_crush_target(ci, false) {
                    self.push_spread_mark(flight, site, (cx, cy), i as u32 + 1);
                }
            }
        }
    }

    /// A cell's top mark represents only one actor. Inspect the other
    /// infantry in place without allocating or rescanning the roster.
    fn push_spread_stack(
        &mut self,
        flight: &Flight,
        site: BlastSite,
        cell: (i32, i32),
        top: u32,
        slots: [u32; 5],
    ) {
        self.push_spread_mark(flight, site, cell, top);
        let top_id = top
            .checked_sub(1)
            .and_then(|i| self.units.get(i as usize))
            .map_or(0, |u| u.id);
        for id in slots {
            if id != 0
                && id != top_id
                && let Some(i) = self.index_of(id)
            {
                self.push_spread_mark(flight, site, cell, i as u32 + 1);
            }
        }
    }

    fn push_spread_mark(&mut self, flight: &Flight, site: BlastSite, cell: (i32, i32), mark: u32) {
        if mark == 0 {
            return;
        }
        let ui = mark.saturating_sub(1) as usize;
        if ui >= self.units.len() || self.units[ui].hp <= 0 {
            return;
        }
        let id = self.units[ui].id;
        let BlastSite {
            x: impact_x,
            y: impact_y,
            point: contact,
            ..
        } = site;
        let mut physical_cell = cell;
        let foundation = self.units[ui].kind == super::KIND_BASE;
        let dist = if site.wave {
            // Travelling hulls reserve ahead; hover height does not move
            // an occupant to a different cell or onto the bridge deck.
            if !foundation {
                physical_cell = sonic::surface_cell(self.surface_position_at(ui).0);
            }
            if physical_cell != (impact_x, impact_y) {
                return;
            }
            0
        } else if foundation {
            let point = contact.unwrap_or_else(|| self.missile_target(None, impact_x, impact_y));
            let ground = self.missile_target(None, cell.0, cell.1);
            if cell == (impact_x, impact_y) {
                // The centre receiver absorbs the first two levels of
                // impact height. Adjacent cells keep the full 3D distance.
                let allowance = 2 * super::LEVEL_HEIGHT;
                if point[2] <= ground[2].saturating_add(allowance as i32) {
                    0
                } else {
                    scatter::distance(point, ground).saturating_sub(allowance)
                }
            } else {
                scatter::distance(point, ground)
            }
        } else if let Some(position) = contact {
            let target = self.missile_target(Some(ui), impact_x, impact_y);
            physical_cell = (
                target[0].saturating_add(128).div_euclid(256),
                target[1].saturating_add(128).div_euclid(256),
            );
            let physical = scatter::distance(position, target);
            if flight.contact_point.is_some()
                && self.agents[ui].motion.air_height >= super::AIR_TARGET_HEIGHT
                && (self.aircraft_airborne(id) || self.rocket_aircraft_at(ui))
            {
                physical / 2
            } else {
                physical
            }
        } else {
            let planar = self.unit_dist_256(ui, impact_x, impact_y);
            if self.deck_traffic.is_empty() {
                planar
            } else {
                let impact_deck = flight.collision == ImpactCollision::OnBridge;
                let victim_deck = self.unit_on_bridge(id);
                if impact_deck == victim_deck {
                    planar
                } else {
                    let z = |x, y, deck| {
                        self.terrain_grid()
                            .and_then(|g| g.get(x, y))
                            .map_or(0, |c| c.surface_z(deck, 0, 0))
                    };
                    let u = self.units[ui];
                    let dz = z(impact_x, impact_y, impact_deck).abs_diff(z(u.x, u.y, victim_deck));
                    (u64::from(planar).pow(2) + u64::from(dz).pow(2)).isqrt() as u32
                }
            }
        };
        if dist <= u32::from(flight.spread_256) {
            let cell = BlastCell::new(physical_cell.0 - impact_x, physical_cell.1 - impact_y);
            let agent = &self.agents[ui];
            let flying = agent.mobility == MOBILITY_FLY;
            if !flying && cell.ring > site.radius {
                return;
            }
            self.projectiles.candidates.push(BlastReceiver {
                surface_pass: !(flying && site.raised),
                cell,
                layer: if flying { 2 } else { u8::from(foundation) },
                arrival: Reverse(agent.motion.walk_arrival),
                activation: Reverse(agent.activation),
                id,
                distance: dist,
            });
        }
    }

    fn splash_eligible(&self, flight: &Flight, vi: usize, psychedelic: bool) -> bool {
        let victim = self.units[vi];
        if victim.id == flight.from_id {
            return false;
        }
        // Fire-time firer_side + Battle::allied: no FF unless affects_allies
        // (also set when the firer was berserk at launch).
        // Snapshot side ignores later control / death of the firer unit.
        // A psychedelic receiver checks its own house declaration below.
        if !psychedelic && !flight.affects_allies && self.allied(flight.firer_side, victim.side) {
            return false;
        }
        // TypeImmune belongs to the receiver. It compares the live owners
        // and techno classes at impact, independent of alliance treaties.
        if let Some(receiver) = self.abilities.rows.get(vi)
            && receiver.type_immune
            && flight.damage >= 0
            && receiver.type_key != 0
            && let Some(ai) = self.index_of(flight.from_id)
            && self
                .abilities
                .rows
                .get(ai)
                .is_some_and(|a| a.type_key == receiver.type_key)
            && self.same_owner(ai, vi)
        {
            return false;
        }
        let air = self.air_target(vi);
        if self.rocket_aircraft_at(vi) && !air {
            return false;
        }
        targets_match(flight.targets, air)
    }

    fn retaliate_from_primary(&mut self, flight: &Flight) {
        let Some(ti) = self.index_of(flight.to_id) else {
            return;
        };
        let idle = matches!(self.agents[ti].order, Order::Idle);
        if !idle && self.agents[ti].motion.jet == 0 {
            return;
        }
        let Some(ai) = self.retaliation_source(ti, flight.from_id, flight.firer_side) else {
            return;
        };
        if !self.has_weapon(ti) || !self.can_engage_target(ti, ai) {
            return;
        }
        let attacker_id = flight.from_id;
        if !idle {
            self.answer_hover_fire(ti, attacker_id);
            return;
        }
        // A round may arrive after its firer moved. A unit holding its
        // position never turns a delayed hit into a chase order.
        let holding = self.agents[ti].maneuver == super::maneuvers::Maneuver::Hold;
        if holding && !self.fires_from_here(ti, ai) {
            return;
        }
        if holding || (self.base_ai && !self.campaign) {
            self.agents[ti].order = Order::Guard {
                target: attacker_id,
            };
        } else {
            self.begin_counterattack(ti, attacker_id);
        }
        // No search would keep these contacts for the unit under fire.
        if self.units[ai].side == super::SIDE_NEUTRAL || !self.acquisition_candidate(ti, ai) {
            self.agents[ti].explicit_fire = Some(super::ExplicitFire::Answer);
        }
    }

    fn unit_covers_cell(&self, ui: usize, x: i32, y: i32) -> bool {
        let u = self.units[ui];
        if let Some(fp) = self.footprint(u.id) {
            x >= u.x && x < u.x.saturating_add(fp.w) && y >= u.y && y < u.y.saturating_add(fp.h)
        } else {
            u.x == x && u.y == y
        }
    }

    fn unit_dist_256(&self, ui: usize, ix: i32, iy: i32) -> u32 {
        let u = self.units[ui];
        if let Some(fp) = self.footprint(u.id) {
            let mut best = u32::MAX;
            let mut dy = 0;
            while dy < fp.h {
                let mut dx = 0;
                while dx < fp.w {
                    let d = dist_256(ix, iy, u.x.saturating_add(dx), u.y.saturating_add(dy));
                    if d < best {
                        best = d;
                    }
                    dx = dx.saturating_add(1);
                }
                dy = dy.saturating_add(1);
            }
            best
        } else {
            dist_256(ix, iy, u.x, u.y)
        }
    }

    /// First living wall cell on the inclusive line from `(fx,fy)` toward `(tx,ty)`.
    /// Skips the firer's own cell. Returns `None` when the path is clear.
    fn first_wall_on_path(&self, fx: i32, fy: i32, tx: i32, ty: i32) -> Option<(i32, i32)> {
        let grid = self.terrain_grid()?;
        let steps = (tx - fx).unsigned_abs().max((ty - fy).unsigned_abs());
        if steps == 0 {
            return None;
        }
        let steps_i = i32::try_from(steps).unwrap_or(i32::MAX);
        let mut i = 1;
        while i <= steps_i {
            let x = fx + ((tx - fx).saturating_mul(i)) / steps_i;
            let y = fy + ((ty - fy).saturating_mul(i)) / steps_i;
            if let Some(cell) = grid.get(x, y)
                && cell.wall
                && cell.wall_hp > 0
            {
                return Some((x, y));
            }
            i = i.saturating_add(1);
        }
        None
    }

    /// A disabled match rule suppresses projectile damage, including absolute
    /// wall destruction. Scripted demolition remains a separate operation.
    pub fn configure_bridge_damage(&mut self, enabled: bool, strength: u16) {
        self.projectiles.bridge_strength = Some(if enabled { strength.max(1) } else { 0 });
    }

    pub(super) fn bridge_damage_enabled(&self) -> bool {
        self.projectiles.bridge_strength != Some(0)
    }

    fn admits_bridge_hit(&mut self, flight: &Flight, x: i32, y: i32) -> bool {
        if !flight.wall || flight.damage <= 0 {
            return false;
        }
        let Some(cell) = self.terrain_grid().and_then(|g| g.get(x, y)) else {
            return false;
        };
        if !cell.has_bridge() {
            return false;
        }
        if cell.is_high_bridge() {
            let deck_z = cell.surface_z(true, 0, 0);
            let impact_z = flight
                .missile
                .map(|m| m.position)
                .or(flight.contact_point)
                .map_or_else(
                    || cell.surface_z(flight.collision == ImpactCollision::OnBridge, 0, 0),
                    |p| p[2],
                );
            if impact_z <= deck_z - 208 || impact_z > deck_z + 104 {
                return false;
            }
        }
        match self.projectiles.bridge_strength {
            Some(0) => false,
            Some(strength) => {
                self.scenario_rng.range(1..=u32::from(strength)) < flight.damage as u32
            }
            None => true,
        }
    }

    fn scenery_blast(&mut self, flight: &Flight, x: i32, y: i32) {
        let Some(grid) = self.terrain_grid() else {
            return;
        };
        if grid.objects().is_empty() {
            return;
        }
        let point = flight
            .missile
            .map(|m| m.position)
            .or(flight.contact_point)
            .unwrap_or_else(|| self.missile_target(None, x, y));
        let floor = self.missile_target(None, x, y);
        if grid.get(x, y).is_some_and(|c| c.is_high_bridge())
            && (flight.collision == ImpactCollision::OnBridge
                || point[2] > floor[2].saturating_add(128))
        {
            return;
        }
        let radius = (i32::from(flight.spread_256) + 253) / 256;
        let mut opened = false;
        for cy in y.saturating_sub(radius)..=y.saturating_add(radius) {
            for cx in x.saturating_sub(radius)..=x.saturating_add(radius) {
                let Some(piece) = self.terrain_grid().and_then(|g| g.object_at(cx, cy)) else {
                    continue;
                };
                if piece.immune || piece.nearest(x, y) != (cx, cy) {
                    continue;
                }
                let dist = if (x, y) == (cx, cy)
                    && point[2] <= floor[2].saturating_add(2 * super::LEVEL_HEIGHT as i32)
                {
                    0
                } else {
                    scatter::distance(point, self.missile_target(None, cx, cy))
                };
                if dist > u32::from(flight.spread_256) {
                    continue;
                }
                let verse = flight.verses[usize::from(piece.armor.min(10))];
                let damage = scatter::damage(
                    flight.damage,
                    dist,
                    flight.spread_256,
                    flight.edge_1000,
                    verse,
                );
                // Only a destroyed object changes traversal. Invalidate once per blast.
                if damage > 0
                    && let Some(grid) = self.ground_path.terrain.as_mut()
                {
                    opened |= grid.hurt_object(cx, cy, damage);
                }
            }
        }
        if opened {
            self.invalidate_path_caches();
        }
    }

    fn apply_terrain_damage(&mut self, flight: &Flight, x: i32, y: i32) {
        if !flight.wall && !flight.wall_absolute && !flight.wood {
            return;
        }
        if self.admits_bridge_hit(flight, x, y) {
            self.field_damage_bridge_cell(x, y);
        }
        let has_wall = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .is_some_and(|c| c.wall && c.wall_hp > 0);
        // Authored materials already took their stage hit in the blast walk.
        if !has_wall
            || self
                .field_wall(x, y)
                .and_then(|o| self.wall_type(o.overlay_id))
                .is_some()
        {
            return;
        }
        let damage = if flight.wall_absolute {
            u16::MAX
        } else {
            u16::try_from(flight.damage.max(0)).unwrap_or(u16::MAX)
        };
        let _ = self.damage_terrain_wall(x, y, damage);
    }

    /// Spawn child split flights toward nearby hostile units (deterministic id order).
    fn spawn_shrapnel(&mut self, parent: &Flight, impact_x: i32, impact_y: i32) {
        if parent.optics.is_some() {
            return;
        }
        let count = parent.shrapnel_count;
        if count == 0 || parent.shrapnel_damage <= 0 {
            return;
        }
        let range = u32::from(parent.shrapnel_range_256.max(256));
        let targets_mask = if parent.shrapnel_targets == 0 {
            TARGETS_ALL
        } else {
            parent.shrapnel_targets
        };
        self.projectiles.shrapnel_ids.clear();
        for (ui, u) in self.units.iter().enumerate() {
            if u.hp <= 0 || u.id == parent.from_id {
                continue;
            }
            if !self.hostile(parent.firer_side, u.side) {
                continue;
            }
            let air = self.air_target(ui);
            if !targets_match(targets_mask, air) {
                continue;
            }
            let d = self.unit_dist_256(ui, impact_x, impact_y);
            if d == 0 || d > range {
                continue;
            }
            self.projectiles.shrapnel_ids.push(u.id);
        }
        self.projectiles.shrapnel_ids.sort_unstable();
        self.projectiles.shrapnel_ids.dedup();
        // Detach ids so child detonations can reuse the scratch buffer.
        let mut pending = core::mem::take(&mut self.projectiles.shrapnel_ids);
        let from_air_height = self.air_height(parent.to_id);

        let mut spawned = 0u8;
        let mut pi = 0;
        while pi < pending.len() {
            if spawned >= count {
                break;
            }
            let tid = pending[pi];
            pi = pi.saturating_add(1);
            let Some(ti) = self.index_of(tid) else {
                continue;
            };
            if self.units[ti].hp <= 0 {
                continue;
            }
            let tx = self.units[ti].x;
            let ty = self.units[ti].y;
            let d256 = dist_256(impact_x, impact_y, tx, ty);
            // `shrapnel_speed_256 == 0` → instant child (same-tick detonation).
            let flight_t = if parent.shrapnel_speed_256 == 0 {
                0
            } else {
                flight_ticks(d256, parent.shrapnel_speed_256, 0, 0)
            };
            let delayed = flight_t > 0;
            let child = Flight {
                boarding: false,
                launch_row: None,
                elite: parent.elite,
                gunner_mode: parent.gunner_mode,
                inviso: false,
                cluster: None,
                rocket: 0,
                missile: None,
                shell: None,
                contact_point: None,
                optics: None,
                due_tick: self.tick.saturating_add(u32::from(flight_t)),
                from_id: parent.from_id,
                to_id: tid,
                from_x: impact_x,
                from_y: impact_y,
                from_air_height,
                aim_x: tx,
                aim_y: ty,
                style: if delayed { 1 } else { 0 },
                flight: flight_t,
                anim: parent.anim,
                impact_id: parent.impact_id,
                damage: parent.shrapnel_damage,
                verses: parent.verses,
                firer_side: parent.firer_side,
                targets: targets_mask,
                spread_256: 0,
                edge_1000: 1000,
                affects_allies: false,
                slot: parent.slot,
                payload_id: parent.payload_id,
                infantry_death: parent.infantry_death,
                collision: ImpactCollision::None,
                wall: false,
                wall_absolute: false,
                wood: false,
                // One generation of splits unless the child profile re-binds count.
                shrapnel_count: 0,
                shrapnel_damage: 0,
                shrapnel_range_256: 0,
                shrapnel_speed_256: 0,
                shrapnel_targets: 0,
                is_shrapnel: true,
                rad_level: 0,
                rad_radius_256: 0,
            };
            if delayed {
                self.projectiles.flights.push(child);
            } else {
                self.detonate_flight(child);
            }
            spawned = spawned.saturating_add(1);
        }
        pending.clear();
        self.projectiles.shrapnel_ids = pending;
        // Remaining count → deterministic empty-cell aims (primary detonation only;
        // shrapnel children do not fan into further empty tiles).
        if parent.is_shrapnel {
            return;
        }
        while spawned < count {
            let n = u32::from(spawned);
            let (dx, dy) = scatter_delta(
                parent.from_id.wrapping_add(n).wrapping_add(parent.to_id),
                self.tick.wrapping_add(n),
                parent.shrapnel_range_256.max(256),
            );
            let tx = impact_x.saturating_add(dx);
            let ty = impact_y.saturating_add(dy);
            let d256 = dist_256(impact_x, impact_y, tx, ty);
            let flight_t = if parent.shrapnel_speed_256 == 0 {
                0
            } else {
                flight_ticks(d256, parent.shrapnel_speed_256, 0, 0)
            };
            let child = Flight {
                boarding: false,
                launch_row: None,
                elite: parent.elite,
                gunner_mode: parent.gunner_mode,
                inviso: false,
                cluster: None,
                rocket: 0,
                missile: None,
                shell: None,
                contact_point: None,
                optics: None,
                due_tick: self.tick.saturating_add(u32::from(flight_t)),
                from_id: parent.from_id,
                to_id: 0,
                from_x: impact_x,
                from_y: impact_y,
                from_air_height,
                aim_x: tx,
                aim_y: ty,
                style: if flight_t > 0 { 1 } else { 0 },
                flight: flight_t,
                anim: parent.anim,
                impact_id: parent.impact_id,
                damage: parent.shrapnel_damage,
                verses: parent.verses,
                firer_side: parent.firer_side,
                targets: targets_mask,
                spread_256: 0,
                edge_1000: 1000,
                affects_allies: false,
                slot: parent.slot,
                payload_id: parent.payload_id,
                infantry_death: parent.infantry_death,
                collision: ImpactCollision::None,
                wall: false,
                wall_absolute: false,
                wood: false,
                shrapnel_count: 0,
                shrapnel_damage: 0,
                shrapnel_range_256: 0,
                shrapnel_speed_256: 0,
                shrapnel_targets: 0,
                is_shrapnel: true,
                rad_level: 0,
                rad_radius_256: 0,
            };
            if flight_t > 0 {
                self.projectiles.flights.push(child);
            } else {
                self.detonate_flight(child);
            }
            spawned = spawned.saturating_add(1);
        }
    }
}

/// Deterministic aim offset in cells from a 256-fixed scatter budget.
fn scatter_delta(seed_a: u32, seed_b: u32, scatter_256: u16) -> (i32, i32) {
    if scatter_256 == 0 {
        return (0, 0);
    }
    let cells = i32::from(scatter_256 / 256).max(1);
    let h = seed_a
        .wrapping_mul(0x9E37_79B9)
        .wrapping_add(seed_b.wrapping_mul(0x85EB_CA6B));
    let dx = (h % (2 * cells as u32 + 1)) as i32 - cells;
    let dy = ((h / 7) % (2 * cells as u32 + 1)) as i32 - cells;
    (dx, dy)
}

pub(super) fn spread_scan_radius(spread_256: u16) -> i32 {
    i32::from(spread_256.div_ceil(256))
}

/// Prep plus travel in simulation ticks. Only the public shot clock's
/// representation bounds the duration. Compute distance without ticking ahead.
fn flight_ticks(dist_256: u32, speed_256: u16, launch_ticks: u16, acceleration_q8: u16) -> u16 {
    let speed = speed_256.max(1);
    let travel = if acceleration_q8 > 0 {
        accel_travel_ticks(dist_256, speed, acceleration_q8, u16::MAX - launch_ticks)
    } else {
        let ticks = dist_256.div_ceil(u32::from(speed));
        u16::try_from(ticks).unwrap_or(u16::MAX).max(MIN_FLIGHT)
    };
    launch_ticks.saturating_add(travel)
}

/// Cumulative Q8 distance after `n` post-launch ticks.
/// Tick `k` speed = min(speed_256·256, k·acceleration_q8); accel 0 uses the cap every tick.
fn missile_travel_q8(n: u64, speed_256: u16, acceleration_q8: u16) -> u64 {
    if n == 0 || speed_256 == 0 {
        return 0;
    }
    let cap = u64::from(speed_256).saturating_mul(256);
    if acceleration_q8 == 0 {
        return n.saturating_mul(cap);
    }
    let a = u64::from(acceleration_q8);
    // Last tick still on the linear ramp (speed = k·a ≤ cap).
    let k_full = cap / a;
    if k_full == 0 {
        return n.saturating_mul(cap);
    }
    if n <= k_full {
        let tri = n.saturating_mul(n.saturating_add(1)) / 2;
        return a.saturating_mul(tri);
    }
    let tri = k_full.saturating_mul(k_full.saturating_add(1)) / 2;
    let sum_ramp = a.saturating_mul(tri);
    let rest = n - k_full;
    sum_ramp.saturating_add(rest.saturating_mul(cap))
}

/// First travel tick whose Q8 distance reaches the target, or the last
/// tick representable after preparation.
fn accel_travel_ticks(dist_256: u32, speed_256: u16, acceleration_q8: u16, max_travel: u16) -> u16 {
    let need = u64::from(dist_256).saturating_mul(256);
    if need == 0 {
        return MIN_FLIGHT;
    }
    let speed = speed_256.max(1);
    if max_travel == 0 {
        return MIN_FLIGHT;
    }
    if missile_travel_q8(u64::from(max_travel), speed, acceleration_q8) < need {
        return max_travel;
    }
    // The interval shrinks on every iteration, including at the u16 boundary.
    let mut lo: u16 = 1;
    let mut hi: u16 = max_travel;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if missile_travel_q8(u64::from(mid), speed, acceleration_q8) >= need {
            hi = mid;
        } else {
            lo = mid.saturating_add(1);
        }
    }
    lo.max(MIN_FLIGHT)
}

/// Euclidean cell distance in 256ths: floor(sqrt(dx²+dy²) * 256).
fn dist_256(ax: i32, ay: i32, bx: i32, by: i32) -> u32 {
    let dx = i64::from(ax).saturating_sub(i64::from(bx));
    let dy = i64::from(ay).saturating_sub(i64::from(by));
    let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
    if dist_sq <= 0 {
        return 0;
    }
    // floor(sqrt(dist_sq * 65536)) == floor(sqrt(dist_sq) * 256)
    let sq = (dist_sq as u64).saturating_mul(65_536);
    isqrt_u64(sq) as u32
}

fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = x.saturating_add(1) / 2;
    while y < x {
        x = y;
        y = x.saturating_add(n / x) / 2;
    }
    x
}

#[cfg(test)]
mod tests {
    use super::super::{
        CampaignEvent, KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, SIDE_ALLY, SIDE_ENEMY,
        SIDE_PLAYER, StatusBind, TARGETS_AIR, TARGETS_ALL, TARGETS_GROUND, Unit, UnitSpec,
        WeaponSpec, default_hp,
    };
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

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

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn gunner(damage: i32, rof: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 200,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn unarmed() -> UnitSpec {
        UnitSpec {
            max_hp: 500,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    fn instant_burst(burst: u8, delays: [u8; 7], anim: [u8; 16]) -> Ballistics {
        Ballistics {
            arm: 0,
            turn: 0,
            gravity: 0,
            instant: Default::default(),
            mount: Default::default(),
            laser_id: 0,
            impact_id: 0,
            style: 0,
            speed_256: 0,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim,
            burst,
            burst_delays: delays,
            minimum_256: 0,
            launch_ticks: 0,
            acceleration_q8: 0,
            beam: None,
            ..Default::default()
        }
    }

    fn arc_burst(burst: u8, delays: [u8; 7]) -> Ballistics {
        Ballistics {
            arm: 0,
            turn: 0,
            gravity: 0,
            instant: Default::default(),
            mount: Default::default(),
            laser_id: 0,
            impact_id: 0,
            style: 1,
            speed_256: 256,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim: *b"ARCSHOT\0\0\0\0\0\0\0\0\0",
            burst,
            burst_delays: delays,
            minimum_256: 0,
            launch_ticks: 0,
            acceleration_q8: 0,
            beam: None,
            ..Default::default()
        }
    }

    fn hp(b: &Battle, id: u32) -> i32 {
        b.units().iter().find(|u| u.id == id).unwrap().hp
    }

    fn ai(b: &Battle, id: u32) -> usize {
        b.index_of(id).unwrap()
    }

    fn crossing_vehicle(shooter: u32, mover: u32) -> Battle {
        let target = u(mover, SIDE_PLAYER, KIND_TANK, 1, 2);
        let mut b = Battle::new(
            10,
            8,
            vec![target, u(shooter, SIDE_ENEMY, KIND_TANK, 3, 5)],
            open_map(10, 8),
        );
        assert!(b.configure(
            mover,
            UnitSpec {
                max_hp: target.hp,
                speed: 6,
                ..unarmed()
            }
        ));
        assert!(b.configure(shooter, gunner(35, 60)));
        for id in [mover, shooter] {
            assert!(b.configure_motion(id, 65));
            assert!(b.configure_locomotor(id, crate::battle::LocomotorKind::Drive));
            assert!(b.configure_drive_accel(id, false, 30));
        }
        assert!(b.configure_body_turn(mover, 5 * 45));
        assert!(b.seed_body_yaw(mover, 64));
        let mut gun = arc_burst(1, [0; 7]);
        gun.mount.flh = [0, 0, 100];
        gun.gravity = 6;
        assert!(b.configure_ballistics(shooter, gun, Ballistics::default()));
        let firer = ai(&b, shooter);
        b.agents[firer].sleeping = true;
        b.move_to(&[mover], 8, 2);
        b.tick();
        b
    }

    #[test]
    fn earlier_shooter_sees_the_prior_drive_but_later_shooter_sees_this_tick() {
        for (shooter, mover) in [(1, 2), (2, 1)] {
            let mut b = crossing_vehicle(shooter, mover);
            let (from, to) = (ai(&b, shooter), ai(&b, mover));
            let prior = b.surface_position_at(to).0;
            b.tick_cooldowns();
            let current = b.surface_position_at(to).0;
            assert_ne!(prior, current);
            assert_eq!(
                b.fire_target_position(from, to),
                if from < to { prior } else { current }
            );
            b.finish_drive_aim();
            assert_eq!(b.fire_target_position(from, to), current);
        }
    }

    fn shoot_across_track() -> Battle {
        let mut b = crossing_vehicle(2, 1);
        let tick = b.tick;
        b.shot_buf.push(Shot {
            from: 2,
            to: 1,
            tick,
            x: 3,
            y: 5,
            tx: 2,
            ty: 2,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
            effect: Default::default(),
        });
        assert!(b.fire_shot(0, 1, 0));
        b
    }

    #[test]
    fn live_shell_lands_on_the_crossing_vehicle_after_it_leaves_the_aim_cell() {
        let mut b = shoot_across_track();
        let health = hp(&b, 1);
        let shot = b.shots()[0];
        assert_eq!((shot.tx, shot.ty), (1, 2));
        // The 824-lepton intercept resolves to phase 381 of 8192.
        // A speed of 80 therefore produces a vertical component of 23.0466.
        assert_eq!(shot.effect.arc, Some([-29, -72, 23, 6]));
        assert_eq!(
            b.missile_samples().next().unwrap().position,
            [739, 1208, 117]
        );
        for _ in 0..8 {
            b.tick();
            assert!(b.impacts().is_empty());
            assert_eq!(hp(&b, 1), health);
        }
        b.tick();
        assert_eq!(b.missile_samples().count(), 0);
        let hit = b.impacts()[0];
        assert_eq!(hit.flight, 9);
        assert_eq!((hit.tx, hit.ty), (2, 2));
        assert_eq!(
            hit.effect.projectile_position,
            Some(b.surface_position_at(0).0)
        );
        assert_eq!(hp(&b, 1), health - 35);
    }

    #[test]
    fn missed_shell_keeps_flying_beyond_the_estimate_until_ground_contact() {
        let mut b = shoot_across_track();
        let mut grid = crate::map::terrain::Grid::default();
        grid.resize(10, 8);
        for x in 0..10 {
            for y in 0..8 {
                grid.get_mut(x, y).unwrap().z = 2;
            }
        }
        assert!(b.bind_terrain(grid));
        let mut flight = b.projectiles.flights[0];
        let mut shell = flight.shell.unwrap();
        shell.position = [874, 1174, 308];
        shell.step = [61, -41, 42, 6];
        shell.lead.as_mut().unwrap().fractional_z = true;
        flight.shell = Some(shell);
        flight.aim_x = 6;
        flight.aim_y = 2;
        flight.to_id = 0;
        flight.due_tick = b.tick;
        for n in 1..=21 {
            assert_eq!(
                b.guide_missile(&mut flight),
                guidance::Course::Flying,
                "{n}"
            );
            if n == 19 {
                assert_eq!(flight.shell.unwrap().position, [2033, 395, -33]);
            }
            b.tick += 1;
        }
        assert_eq!(b.guide_missile(&mut flight), guidance::Course::Impact);
        assert_eq!(flight.contact_point, Some([2216, 272, 208]));
        assert_eq!(flight.flight, 21);
        assert_eq!(b.direct_victim(&flight, 9, 1, false), None);
    }

    #[test]
    fn retiring_animation_defers_the_next_shell_without_replacing_its_launch() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.configure(1, gunner(35, 50)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(1, arc_burst(1, [0; 7]), Ballistics::default()));
        let animation = b.admit_animation(1);
        b.attack(&[1], 2);
        b.tick();
        let launch = b.shots()[0];
        assert_eq!(b.impact_age(animation), Some(0));
        assert!(b.round_holds().is_empty());
        b.tick();
        assert_eq!(b.impact_age(animation), None);
        assert_eq!(
            b.round_holds(),
            &[RoundHold {
                launched: launch.tick,
                from: launch.from,
                slot: launch.slot,
                tick: launch.tick + 1,
            }]
        );
        for _ in 1..launch.flight {
            b.tick();
            assert!(b.round_holds().is_empty());
        }
        assert!(b.impacts().is_empty());
        b.tick();
        let impact = b.impacts()[0];
        assert_eq!(impact.flight, launch.flight + 1);
        assert_eq!(impact.tick - u32::from(impact.flight), launch.tick);
    }

    #[test]
    fn scattered_arc_preserves_aim_for_shroud_and_traces_actual_landing() {
        let mut battle = Battle::new(
            8,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(2, SIDE_ENEMY, KIND_TANK, 4, 2),
            ],
            open_map(8, 5),
        );
        assert!(battle.configure(1, gunner(35, 50)));
        assert!(battle.configure(2, unarmed()));
        assert!(battle.configure_ballistics(1, arc_burst(1, [0; 7]), Ballistics::default()));
        assert!(battle.configure_impact(
            1,
            0,
            ImpactProfile {
                inaccurate: true,
                scatter_256: 256,
                ..Default::default()
            }
        ));
        let hp_before = hp(&battle, 2);
        battle.attack(&[1], 2);
        battle.tick();
        let launch = battle.shots()[0];
        assert_eq!((launch.from, launch.to, launch.x, launch.y), (1, 2, 1, 2));
        assert_eq!(
            launch.effect.contact,
            ShotContact::Redirected {
                intended_x: 4,
                intended_y: 2
            }
        );
        assert_ne!((launch.tx, launch.ty), (4, 2));
        for _ in 0..launch.flight {
            battle.tick();
        }
        let contact = battle.impacts()[0];
        assert_eq!((launch.tx, launch.ty), (contact.tx, contact.ty));
        assert_eq!(hp(&battle, 2), hp_before);
    }

    #[test]
    fn delayed_infantry_hit_uses_the_released_weapon_after_a_slot_change() {
        use crate::battle::{CombatVisualKind, WarheadEffects};

        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        let round = WarheadEffects {
            infantry_death: 2,
            prone_damage_1000: Some(500),
            ..Default::default()
        };
        b.set_projectile_payloads(&[round, WarheadEffects::default()]);
        assert!(b.configure(1, gunner(2000, 50)));
        assert!(b.configure(2, unarmed()));
        let mut shell = arc_burst(1, [0; 7]);
        shell.payload_id = 1;
        assert!(b.configure_ballistics(1, shell, Ballistics::default()));
        b.attack(&[1], 2);
        b.tick();
        let delay = b.shots()[0].flight;
        assert!(delay > 0);
        shell.payload_id = 2;
        assert!(b.configure_ballistics(1, shell, Ballistics::default()));
        assert_eq!(b.flight_effects(&b.projectiles.flights[0]), round);
        for _ in 0..delay {
            b.tick();
        }
        assert!(b.combat_visuals().iter().any(|event| event.target == 2
            && matches!(event.kind, CombatVisualKind::InfantryDeath { code: 2, .. })));
    }

    #[test]
    fn delayed_contact_keeps_original_profile_and_pre_armor_payload() {
        let mut battle = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            ],
            open_map(6, 1),
        );
        let mut gun = gunner(90, 50);
        gun.verses = [500; 11];
        assert!(battle.configure(1, gun));
        assert!(battle.configure(2, unarmed()));
        let mut shell = arc_burst(1, [0; 7]);
        shell.impact_id = 7;
        assert!(battle.configure_ballistics(1, shell, Ballistics::default()));
        let hp_before = hp(&battle, 2);
        battle.attack(&[1], 2);
        battle.tick();
        let launch = battle.shots()[0];
        assert_eq!(launch.beam, None);
        assert_eq!((launch.yaw32, launch.hull_yaw32), (270 * 32, 270 * 32));
        assert_eq!(launch.effect.contact, ShotContact::Fired);
        assert_eq!(launch.effect.damage, 90);
        assert!(launch.flight > 0 && battle.impacts().is_empty());
        shell.impact_id = 19;
        assert!(battle.configure_ballistics(1, shell, Ballistics::default()));
        for _ in 0..launch.flight {
            battle.tick();
        }
        assert_eq!(battle.impacts().len(), 1);
        let impact = battle.impacts()[0];
        assert_eq!(impact.effect.profile, 7);
        assert_eq!(impact.effect.damage, 90);
        assert_eq!(impact.effect.contact, ShotContact::Impact);
        assert_eq!(hp(&battle, 2), hp_before - 45);
        battle.tick();
        assert!(battle.impacts().is_empty());
    }

    #[test]
    fn berserk_halves_burst_gaps_and_the_full_reload_including_jitter() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 0),
            ],
            open_map(4, 1),
        );
        b.seed_scenario(3);
        assert!(b.status_berserk_start(0, 600));
        let mut expected = b.scenario_rng.clone();
        let burst = instant_burst(2, [5, 0, 0, 0, 0, 0, 0], [0; 16]);
        for _ in 0..8 {
            b.apply_burst_after_fire(0, 2, &burst, 60);
            assert_eq!(b.agents[0].cooldown, 2);
            assert_eq!(b.scenario_rng, expected);
            b.apply_burst_after_fire(0, 2, &burst, 60);
            assert_eq!(
                b.agents[0].cooldown,
                (60 + expected.range(0..=2) as u16) / 2
            );
            assert_eq!(b.scenario_rng, expected);
        }
    }

    #[test]
    fn sonic_rearm_preserves_random_stream_and_advances_burst_without_rate_modifiers() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 0),
            ],
            open_map(4, 1),
        );
        b.seed_scenario(7);
        assert!(b.status_berserk_start(0, 600));
        let mut expected = b.scenario_rng.clone();
        let mut weapon = instant_burst(3, [5, 0, 0, 0, 0, 0, 0], [0; 16]);
        weapon.sonic_damage = Some(0);
        for left in [2, 1, 0] {
            b.apply_burst_after_fire(0, 2, &weapon, 40);
            assert_eq!(b.agents[0].burst.left, left);
            assert_eq!(b.agents[0].cooldown, 40);
            assert_eq!(b.scenario_rng, expected);
        }
        weapon.sonic_damage = None;
        weapon.burst = 1;
        b.apply_burst_after_fire(0, 2, &weapon, 40);
        assert_eq!(
            b.agents[0].cooldown,
            (40 + expected.range(0..=2) as u16) / 2
        );
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn sonic_fire_repeats_on_configured_ticks_across_seeds() {
        for seed in [3, 7, 23] {
            let mut b = Battle::new(
                4,
                1,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                    u(2, SIDE_ENEMY, KIND_TANK, 2, 0),
                ],
                open_map(4, 1),
            );
            b.seed_scenario(seed);
            let pulse = Ballistics {
                sonic_damage: Some(1),
                ..splash_ballistics(26)
            };
            assert!(b.configure(1, gunner(1, 37)));
            assert!(b.configure(2, unarmed()));
            assert!(b.configure_ballistics(1, pulse, Ballistics::default()));
            b.attack(&[1], 2);
            let mut fired = Vec::new();
            for _ in 0..90 {
                b.tick();
                if !b.shots().is_empty() {
                    fired.push(b.tick_count());
                }
            }
            assert_eq!(fired.len(), 3);
            assert!(fired.windows(2).all(|pair| pair[1] - pair[0] == 37));
        }
    }

    #[test]
    fn seeded_rearm_is_reproducible_and_does_not_extend_burst_gaps() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 0),
            ],
            open_map(4, 1),
        );
        b.seed_scenario(7);
        let mut expected = crate::time::scenario::ScenarioRng::new(7);
        let burst = instant_burst(2, [4, 0, 0, 0, 0, 0, 0], [0; 16]);
        for _ in 0..12 {
            b.apply_burst_after_fire(0, 2, &burst, 40);
            assert_eq!(b.agents[0].cooldown, 4);
            b.apply_burst_after_fire(0, 2, &burst, 40);
            assert_eq!(b.agents[0].cooldown, 40 + expected.range(0..=2) as u16);
        }
    }

    #[test]
    fn burst_zero_or_one_keeps_weapon_rof() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(10, 9)));
        assert!(b.configure(2, unarmed()));
        let anim = *b"SINGLE\0\0\0\0\0\0\0\0\0\0";
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [3, 0, 0, 0, 0, 0, 0], anim),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].anim, anim);
        let i = ai(&b, 1);
        assert!(!b.bursting(i));
        assert_eq!(b.agents[i].cooldown, 9);

        assert!(b.configure_ballistics(
            1,
            instant_burst(0, [3, 0, 0, 0, 0, 0, 0], anim),
            Ballistics::default(),
        ));
        b.agents[i].cooldown = 0;
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, 9);
    }

    #[test]
    fn burst_three_fires_on_delay_then_restores_rof() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        const ROF: u16 = 20;
        const D0: u8 = 3;
        const D1: u8 = 5;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        let anim = *b"BURST3\0\0\0\0\0\0\0\0\0\0";
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [D0, D1, 0, 0, 0, 0, 0], anim),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);

        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].anim, anim);
        assert_eq!(b.shots()[0].style, 0);
        let t0 = b.tick_count();
        let i = ai(&b, 1);
        assert!(b.bursting(i));
        assert_eq!(b.agents[i].cooldown, u16::from(D0));
        let hp1 = hp(&b, 2);

        for _ in 0..usize::from(D0) {
            b.tick();
        }
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.tick_count(), t0 + u32::from(D0));
        assert_eq!(b.shots()[0].anim, anim);
        assert_eq!(hp(&b, 2), hp1 - 10);
        assert!(b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, u16::from(D1));
        let t1 = b.tick_count();
        let hp2 = hp(&b, 2);

        for _ in 0..usize::from(D1) {
            b.tick();
        }
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.tick_count(), t1 + u32::from(D1));
        assert_eq!(b.shots()[0].anim, anim);
        assert_eq!(hp(&b, 2), hp2 - 10);
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
    }

    #[test]
    fn missing_burst_delay_uses_the_scenario_sequence() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(10, 15)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(2, [0; 7], *b"RNDDLY\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        b.seed_scenario(3);
        let mut sequence = b.scenario_rng.clone();
        let expected = sequence.range(3..=5) as u16;
        b.attack(&[1], 2);
        b.tick();
        assert!((3..=5).contains(&expected));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, expected);
        assert!(b.bursting(ai(&b, 1)));
        assert_eq!(b.scenario_rng, sequence);
    }

    #[test]
    fn only_unspecified_gaps_and_full_reload_draw_during_long_volleys() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)],
            open_map(4, 1),
        );
        b.seed_scenario(3);
        let mut sequence = b.scenario_rng.clone();
        let weapon = arc_burst(10, [7, 0, 1, 2, 3, 4, 5]);
        assert!(b.configure_burst_tail(1, &[0, 8]));
        for gap in [7, 0, 1, 2, 3, 4, 5, 0, 8] {
            b.apply_burst_after_fire(0, 2, &weapon, 30);
            let expected = if gap == 0 {
                sequence.range(3..=5) as u16
            } else {
                gap
            };
            assert_eq!(b.agents[0].cooldown, expected);
            assert_eq!(b.scenario_rng, sequence);
        }
        b.apply_burst_after_fire(0, 2, &weapon, 30);
        assert_eq!(b.agents[0].cooldown, 30 + sequence.range(0..=2) as u16);
        assert_eq!(b.scenario_rng, sequence);
    }

    #[test]
    fn alternating_sockets_move_both_arc_and_instant_flashes() {
        for mut weapon in [arc_burst(4, [1; 7]), instant_burst(4, [1; 7], [0; 16])] {
            let mut b = Battle::new(
                6,
                1,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                    u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
                ],
                open_map(6, 1),
            );
            weapon.mount.flh = [190, 25, 120];
            if weapon.style == 1 {
                weapon.gravity = 6;
            }
            assert!(b.configure(1, gunner(1, 2)));
            assert!(b.configure(2, unarmed()));
            assert!(b.configure_ballistics(1, weapon, Ballistics::default()));
            b.attack(&[1], 2);
            let mut positions = Vec::new();
            for _ in 0..6 {
                b.tick();
                for shot in b.shots() {
                    let [x, y, z] = shot.effect.projectile_position.unwrap();
                    assert_eq!((x, z), (190, 120));
                    positions.push((shot.tick, y));
                    if weapon.style == 1 {
                        let [_, dy, _, _] = shot.effect.arc.unwrap();
                        assert!(dy * y < 0);
                    }
                }
            }
            assert_eq!(positions, [(1, -25), (2, 25), (3, -25), (4, 25), (6, -25)]);
            assert_eq!(b.agents[ai(&b, 1)].ballistics[0].mount.flh, [190, 25, 120]);
        }
    }

    #[test]
    fn retiring_muzzle_can_delay_the_next_round_at_its_socket() {
        for (image_lifetime, gap, skip) in
            [(0, 1, true), (0, 3, false), (4, 1, false), (4, 4, true)]
        {
            let mut b = Battle::new(
                6,
                1,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                    u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
                ],
                open_map(6, 1),
            );
            let mut weapon = arc_burst(2, [gap; 7]);
            weapon.gravity = 6;
            weapon.mount.flh = [190, 25, 120];
            weapon.muzzle_id = 1;
            b.set_muzzle_timing(vec![vec![Some(image_lifetime)].into_boxed_slice()]);
            assert!(b.configure(1, gunner(1, 40)));
            assert!(b.configure(2, unarmed()));
            assert!(b.configure_ballistics(1, weapon, Ballistics::default()));
            b.attack(&[1], 2);
            b.tick();
            let id = b.shots()[0].effect.animation_id;
            assert_ne!(id, 0);
            assert_eq!(b.impact_age(id), (image_lifetime != 0).then_some(0));
            for _ in 0..gap {
                b.tick();
            }
            assert_eq!(b.shots().len(), 1);
            let launch = b.shots()[0].tick;
            assert_eq!(launch, 1 + u32::from(gap));
            assert_eq!(b.round_holds().len(), usize::from(skip));
            if skip {
                assert_eq!(b.round_holds()[0].launched, launch);
                assert_eq!(b.round_holds()[0].tick, launch);
            }
        }
    }

    #[test]
    fn long_arc_volley_uses_each_gap_and_keeps_its_snapshot() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.configure(1, gunner(5, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(1, arc_burst(10, [2; 7]), Ballistics::default()));
        assert!(b.configure_burst_tail(1, &[9, 7]));
        assert!(!b.configure_burst_tail(99, &[1]));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);
        let mut fired = Vec::new();
        for tick in 1..=31 {
            b.tick();
            if tick == 1 {
                assert_eq!(b.agents[ai(&b, 1)].burst.left, 9);
                // This replacement only applies to the next volley.
                assert!(b.configure_burst_tail(1, &[1, 1]));
            }
            for shot in b.shots() {
                assert_eq!(shot.style, 1);
                assert!(shot.flight > 0);
                fired.push(tick);
            }
        }
        assert_eq!(fired, [1, 3, 5, 7, 9, 11, 13, 15, 24, 31]);
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, 30);
        assert!(b.configure_burst_tail(1, &[]));
        assert!(b.projectiles.burst_tails.is_empty());
    }

    #[test]
    fn burst_counter_reaches_the_last_representable_gap_without_wrapping() {
        let mut b = Battle::new(
            2,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(2, 1),
        );
        let weapon = arc_burst(u8::MAX, [1; 7]);
        let mut tail = [1; 247];
        tail[246] = 19;
        assert!(b.configure_burst_tail(1, &tail));
        let i = ai(&b, 1);
        for shot in 1..=u8::MAX {
            b.apply_burst_after_fire(i, 2, &weapon, 40);
            let delay = match shot {
                254 => 19,
                255 => 40,
                _ => 1,
            };
            assert_eq!(b.agents[i].cooldown, delay);
            assert_eq!(b.agents[i].burst.left, u8::MAX - shot);
        }
    }

    #[test]
    fn target_death_cancels_remaining_burst_and_applies_rof() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        const ROF: u16 = 18;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(4, [4, 4, 4, 0, 0, 0, 0], *b"CANCEL\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, 4);

        // Target dies while inter-shot delay remains — must not free-fire the rest.
        b.units[ti].hp = 0;
        b.tick();
        assert!(b.index_of(2).is_none());
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
        assert_eq!(b.shots().len(), 0);
    }

    #[test]
    fn control_change_preserves_elapsed_reload_without_committing_a_second_salvo() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.configure(1, gunner(10, 22)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [6, 6, 0, 0, 0, 0, 0], [0; 16]),
            Ballistics::default()
        ));
        b.attack(&[1], 2);
        b.tick();
        let i = ai(&b, 1);
        assert!(b.bursting(i));
        let timer = b.agents[i].cooldown;
        assert!(timer > 0 && timer < 22);
        b.rider_control(2, SIDE_ENEMY, i);
        b.check_bursts_in(i..i + 1);
        assert!(!b.bursting(i));
        assert_eq!(b.agents[i].cooldown, timer);
        b.hunt_after_control(1);
        assert!(b.agents[i].hunting);
        assert_eq!(b.agents[i].scan.visit, b.tick_count() + 1);
    }

    #[test]
    fn target_switch_cancels_remaining_burst_and_applies_rof() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(5, 1),
        );
        const ROF: u16 = 22;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [6, 6, 0, 0, 0, 0, 0], *b"SWITCH\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let t2 = ai(&b, 2);
        b.units[t2].hp = 500;
        let t3 = ai(&b, 3);
        b.units[t3].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].burst.target, 2);

        // Retarget before the next burst shot.
        let i = ai(&b, 1);
        b.agents[i].order = Order::Attack { target: 3 };
        b.tick();
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
    }

    #[test]
    fn launcher_regenerates_independently_of_live_ordnance() {
        // Both rounds deliver the same primary hit. The area round also
        // clips neighboring cells of the 3x2 structure from its actual
        // impact point. Neither receiver count nor spread affects reload.
        check_launcher_regeneration(0, 0);
        check_launcher_regeneration(256, 12);
    }

    fn check_launcher_regeneration(spread_256: u16, fringe_damage: i32) {
        let mut b = Battle::new(
            14,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 10, 1),
            ],
            open_map(14, 4),
        );
        assert!(b.reserve_structure(2, 3, 2));
        let mut gun = gunner(20, 5);
        gun.range_256 = 12 * 256;
        assert!(b.configure(1, gun));
        assert!(b.configure(2, unarmed()));
        let rules = super::RocketRules {
            count: 1,
            pause: 0,
            tilt: 60,
            initial: 430,
            final_pitch: 1024,
            turn: 65,
            altitude: 768,
            body: 256,
            lazy: true,
            regen: 40,
            alternate: true,
            raise: 0,
            release: 60,
            second_offset: [0; 3],
            strength: 50,
            ..Default::default()
        };
        let shot = Ballistics {
            style: 1,
            speed_256: 38,
            acceleration_q8: 102,
            spread_256,
            edge_1000: 250,
            launch_ticks: 60,
            rocket: Some(rules),
            ..Default::default()
        };
        assert!(b.configure_ballistics(1, Ballistics::default(), shot));
        assert_eq!(b.rocket_rack(1), Some((0, 1, true)));
        for _ in 0..40 {
            b.tick();
        }
        assert_eq!(b.rocket_rack(1), Some((1, 1, true)));
        assert!(b.configure_ballistics(1, shot, Ballistics::default()));
        assert_eq!(b.rocket_rack(1), Some((1, 1, true)));
        b.attack(&[1], 2);
        b.tick();
        let start = b.missile_samples().next().unwrap();
        assert_eq!(b.rocket_rack(1), Some((0, 1, true)));
        let health = hp(&b, 2);
        for _ in 0..30 {
            b.tick();
        }
        let tilt = b.missile_samples().next().unwrap();
        assert_eq!(start.position, tilt.position);
        assert!(start.velocity[2] < tilt.velocity[2]);
        b.order_stop(&[1]);
        let mut high = 0;
        for age in 31..=330 {
            b.tick();
            assert_eq!(b.rocket_rack(1), Some((usize::from(age >= 100), 1, true)));
            if !b.impacts().is_empty() {
                break;
            }
            assert!(b.shots().is_empty());
            let sample = b.missile_samples().next().unwrap();
            assert_eq!(sample.motor_age, (age as u32).checked_sub(60));
            high = high.max(sample.position[2]);
        }
        assert!(high >= 768);
        assert_eq!(b.impacts().len(), 1);
        let wounds = b.combat_wounds();
        assert!(wounds.iter().all(|w| w.0 == 2 && w.3 == 1));
        assert_eq!(wounds.iter().filter(|w| w.5 == 20).count(), 1);
        assert_eq!(
            wounds.iter().filter(|w| w.5 < 20).map(|w| w.5).sum::<i32>(),
            fringe_damage
        );
        assert_eq!(hp(&b, 2), health - 20 - fringe_damage);
        assert_eq!(b.rocket_rack(1), Some((1, 1, true)));
        assert!(b.missile_samples().next().is_none());
    }

    #[test]
    fn rocket_interception_uses_aircraft_armor_and_stops_the_original_payload() {
        let run = |verse: i32| {
            let mut b = Battle::new(
                24,
                7,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 2, 2),
                    u(2, SIDE_ENEMY, KIND_BASE, 18, 2),
                    u(3, SIDE_ENEMY, KIND_BASE, 12, 4),
                ],
                open_map(24, 7),
            );
            b.set_campaign(true);
            let mut next = 30;
            b.sync_flight_ids(&mut next);
            assert!(b.configure(
                1,
                UnitSpec {
                    range_256: 20 * 256,
                    ..gunner(200, 500)
                }
            ));
            assert!(b.configure(2, unarmed()));
            let mut aa = UnitSpec {
                targets: TARGETS_AIR,
                range_256: 12 * 256,
                damage: 75,
                rof: 55,
                ..unarmed()
            };
            aa.verses[10] = verse;
            assert!(b.configure(3, aa));
            assert!(b.configure_ballistics(
                3,
                Ballistics {
                    style: 2,
                    turn: 80,
                    speed_256: 255,
                    arm: 2,
                    spread_256: 76,
                    edge_1000: 1000,
                    mount: GunMount {
                        flh: [0, 0, 180],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Ballistics::default()
            ));
            let rocket = RocketRules {
                strength: 50,
                armor: 10,
                count: 1,
                regen: 80,
                release: 80,
                height_gated: true,
                initial: 2048,
                final_pitch: 2048,
                turn: 130,
                altitude: 768,
                body: 128,
                raise: 1,
                pause: 20,
                tilt: 100,
                ..Default::default()
            };
            assert!(b.configure_ballistics(
                1,
                Ballistics {
                    style: 1,
                    speed_256: 51,
                    acceleration_q8: 256,
                    spread_256: 384,
                    edge_1000: 250,
                    launch_ticks: 120,
                    rocket: Some(rocket),
                    ..Default::default()
                },
                Ballistics::default()
            ));
            for _ in 0..40 {
                b.tick();
            }
            let health = hp(&b, 2);
            b.attack(&[1], 2);
            b.tick();
            assert!(b.missile_samples().next().is_some());
            b.order_stop(&[1]);
            let mut payload = None;
            let mut acquired = false;
            let mut climbed = false;
            let mut history = Vec::new();
            for _ in 0..400 {
                b.tick();
                history.push(b.save_stamp());
                if let Some(i) = b.index_of(30) {
                    assert!(b.rocket_aircraft_at(i));
                    if !b.rocket_is_high(i) && !acquired {
                        climbed = true;
                    }
                }
                for shot in b.shots().iter().filter(|s| s.from == 3) {
                    assert_eq!(shot.to, 30);
                    assert!(shot.effect.target_air_height >= crate::battle::AIR_TARGET_HEIGHT);
                    acquired = true;
                }
                for hit in b.impacts().iter().filter(|s| s.from == 1) {
                    assert!(payload.replace(*hit).is_none());
                }
            }
            b.sync_flight_ids(&mut next);
            assert_eq!(next, 31);
            assert!(climbed);
            assert!(b.index_of(30).is_none());
            assert!(b.missile_samples().next().is_none());
            let hit = payload.expect("one payload detonation");
            if verse == 0 {
                assert_eq!(hit.to, 2);
                assert!(hp(&b, 2) < health);
            } else {
                assert!(acquired);
                assert_eq!(hit.to, 0);
                assert!(hit.tx < 18);
                assert!(hit.effect.target_air_height > 0);
                assert_eq!(hp(&b, 2), health);
            }
            history
        };
        let intercepted = run(1000);
        assert_eq!(intercepted, run(1000));
        assert_ne!(intercepted, run(0));
    }

    #[test]
    fn campaign_defense_needs_an_owner_hostility_power_reach_and_a_lethal_intercept() {
        use crate::battle::Special;

        // The defended building and the battery share a display side but
        // have distinct owners. Only the battery's declaration controls fire.
        let run = |owner: Option<u32>, friendly: bool, balance: i32, range: i32, damage: i32| {
            let mut b = Battle::new(
                24,
                7,
                vec![
                    u(1, SIDE_ENEMY, KIND_TANK, 2, 2),
                    u(2, SIDE_ALLY, KIND_BASE, 18, 2),
                    u(3, SIDE_ALLY, KIND_BASE, 12, 4),
                ],
                open_map(24, 7),
            );
            b.set_campaign(true);
            b.configure_mission_houses(Some(0), [(1, 3)]);
            b.assign_mission_house(1, 1);
            b.assign_mission_house(2, 2);
            if let Some(slot) = owner {
                b.assign_mission_house(3, slot);
            }
            if friendly {
                b.set_house_alliance(3, 1, true);
            }
            b.begin_house_grid();
            b.add_house_power(2, 200);
            b.add_house_power(3, balance);
            b.set_passive_search(27, Some(5));
            let mut next = 30;
            b.sync_flight_ids(&mut next);
            assert!(b.configure(
                1,
                UnitSpec {
                    range_256: 20 * 256,
                    ..gunner(200, 500)
                }
            ));
            assert!(b.configure_guard(1, 0, true));
            assert!(b.configure(2, unarmed()));
            assert!(b.configure(
                3,
                UnitSpec {
                    targets: TARGETS_AIR,
                    range_256: range * 256,
                    damage,
                    rof: 55,
                    verses: [1000; 11],
                    ..unarmed()
                }
            ));
            assert!(b.configure_special(
                3,
                Special {
                    powered: true,
                    ..Special::default()
                }
            ));
            assert!(b.configure_ballistics(
                3,
                Ballistics {
                    style: 2,
                    turn: 80,
                    speed_256: 255,
                    arm: 2,
                    spread_256: 76,
                    edge_1000: 1000,
                    mount: GunMount {
                        flh: [0, 0, 180],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Ballistics::default()
            ));
            assert!(b.configure_ballistics(
                1,
                Ballistics {
                    style: 1,
                    speed_256: 51,
                    acceleration_q8: 256,
                    spread_256: 384,
                    edge_1000: 250,
                    launch_ticks: 120,
                    rocket: Some(RocketRules {
                        strength: 75,
                        armor: 10,
                        count: 1,
                        regen: 80,
                        release: 80,
                        initial: 2048,
                        final_pitch: 2048,
                        turn: 130,
                        altitude: 768,
                        body: 128,
                        raise: 1,
                        pause: 20,
                        tilt: 100,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                Ballistics::default()
            ));
            for _ in 0..40 {
                b.tick();
            }
            let health = hp(&b, 2);
            b.script_attack(SIDE_ENEMY, &[1], 2);
            b.tick();
            assert!(b.missile_samples().next().is_some());
            b.script_stop(SIDE_ENEMY, &[1]);
            let mut launched = false;
            let mut hit = false;
            for _ in 0..400 {
                b.tick();
                launched |= b.shots().iter().any(|s| s.from == 3 && s.to == 30);
                hit |= b
                    .combat_wounds()
                    .iter()
                    .any(|w| w.0 == 30 && w.3 == 3 && w.5 > 0);
                if let Some(payload) = b.impacts().iter().find(|s| s.from == 1) {
                    assert_eq!(payload.to == 2, hp(&b, 2) < health);
                    return (launched, hit, payload.to == 2);
                }
            }
            panic!("missing payload detonation");
        };
        assert_eq!(run(Some(3), false, 0, 12, 75), (true, true, false));
        assert_eq!(run(Some(3), false, 0, 12, 1), (true, true, true));
        assert_eq!(run(Some(3), true, 0, 12, 75), (false, false, true));
        assert_eq!(run(None, false, 0, 12, 75), (false, false, true));
        assert_eq!(run(Some(3), false, -1, 12, 75), (false, false, true));
        assert_eq!(run(Some(3), false, 0, 1, 75), (false, false, true));
    }

    #[test]
    fn missile_pod_prep_plus_flight_hits_after_94_ticks() {
        // Type=Pod Speed=32, distance 8, Pause+Tilt 20+10 → 64 travel + 30 prep = 94.
        // Damage 200 × 50% verses → 100 HP.
        let mut b = Battle::new(
            10,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 8, 0),
            ],
            open_map(10, 1),
        );
        let mut verses = [1000; 11];
        verses[0] = 500;
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 400,
                targets: TARGETS_GROUND,
                range_256: 10 * 256,
                damage: 200,
                rof: 40,
                speed: 0,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                arm: 0,
                turn: 0,
                gravity: 0,
                instant: Default::default(),
                mount: Default::default(),
                laser_id: 0,
                impact_id: 0,
                style: 1,
                speed_256: 32,
                spread_256: 0,
                edge_1000: 1000,
                affects_allies: false,
                anim: *b"POD\0\0\0\0\0\0\0\0\0\0\0\0\0",
                burst: 1,
                burst_delays: [0; 7],
                minimum_256: 0,
                launch_ticks: 30,
                acceleration_q8: 0,
                beam: None,
                ..Default::default()
            },
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        let hp0 = hp(&b, 2);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].style, 1);
        assert_eq!(b.shots()[0].flight, 94);
        assert_eq!(b.impacts().len(), 0);
        assert_eq!(hp(&b, 2), hp0);
        for _ in 0..93 {
            b.tick();
            assert_eq!(hp(&b, 2), hp0, "must not detonate before due tick");
        }
        b.tick();
        assert_eq!(hp(&b, 2), hp0 - 100);
        assert_eq!(b.impacts().len(), 1);
        assert_eq!(b.impacts()[0].flight, 94);
    }

    #[test]
    fn long_flight_preserves_travel_and_preparation() {
        assert_eq!(flight_ticks(32 * 400, 32, 1, 0), 401);
        assert_eq!(flight_ticks(32 * 400, 32, 0, 0), 400);
        assert_eq!(flight_ticks(32 * 400, 32, 2400, 0), 2800);
        assert_eq!(flight_ticks(8 * 256, 32, 30, 0), 94);
    }

    #[test]
    fn missile_zero_accel_synthetic_speed81_flight56() {
        // Speed=32 → speed_256=floor(32*256/100)=81; accel 0 → immediate cap.
        assert_eq!(flight_ticks(8 * 256, 81, 30, 0), 56);
        assert_eq!(missile_travel_q8(26, 81, 0), u64::from(26u32 * 81 * 256));
        assert!(missile_travel_q8(25, 81, 0) < u64::from(8u32 * 256 * 256));
        assert!(missile_travel_q8(26, 81, 0) >= u64::from(8u32 * 256 * 256));
    }

    #[test]
    fn missile_accel_one_rules_unit_flight94() {
        // Acceleration=1 → acceleration_q8=round(1*256)=256; travel 64 + prep 30 = 94.
        assert_eq!(flight_ticks(8 * 256, 81, 30, 256), 94);
        let need = u64::from(8u32 * 256).saturating_mul(256);
        assert!(missile_travel_q8(63, 81, 256) < need);
        assert!(missile_travel_q8(64, 81, 256) >= need);
    }

    #[test]
    fn missile_slow_accel_needs_more_travel_than_zero_accel() {
        // Tiny ramp stays below the zero-accel ceil path for the same cap.
        let zero = flight_ticks(8 * 256, 81, 30, 0);
        let slow = flight_ticks(8 * 256, 81, 30, 1);
        assert!(slow > zero);
        let expected = u64::from(8u32 * 256 * 256);
        assert!(missile_travel_q8(u64::from(slow - 30), 81, 1) >= expected);
        assert!(missile_travel_q8(u64::from(slow - 31), 81, 1) < expected);
    }

    #[test]
    fn missile_accel_boundary_zero_dist_and_launch_only() {
        assert_eq!(flight_ticks(0, 81, 30, 256), 31); // prep + MIN_FLIGHT
        assert_eq!(flight_ticks(0, 81, 0, 0), 1);
        assert_eq!(accel_travel_ticks(0, 81, 256, 100), 1);
        assert_eq!(flight_ticks(8 * 256, 81, 0, 256), 64);
        assert_eq!(flight_ticks(210 * 256, 1, 0, u16::MAX), 53_760);
        assert_eq!(flight_ticks(210 * 256, 1, 0, 0), 53_760);
        assert_eq!(flight_ticks(300 * 256, 1, 0, u16::MAX), u16::MAX);
        assert_eq!(flight_ticks(300 * 256, 1, 0, 0), u16::MAX);
        assert_eq!(flight_ticks(1, 1, u16::MAX, 1), u16::MAX);
    }

    #[test]
    fn missile_accel_max_values_no_overflow() {
        let far = u32::from(u16::MAX).saturating_mul(256);
        let ticks = flight_ticks(far, u16::MAX, 0, 0);
        assert_eq!(ticks, 256);
        assert_eq!(flight_ticks(u32::MAX, u16::MAX, 0, 0), u16::MAX);
        let missile = flight_ticks(far, u16::MAX, 1, u16::MAX);
        let need = u64::from(far) * 256;
        assert!(missile_travel_q8(u64::from(missile - 1), u16::MAX, u16::MAX) >= need);
        assert!(missile_travel_q8(u64::from(missile - 2), u16::MAX, u16::MAX) < need);
        // Saturating Q8 sum must not panic and must be finite.
        let q8 = missile_travel_q8(1800, u16::MAX, u16::MAX);
        assert!(q8 > 0);
        assert_eq!(q8, missile_travel_q8(1800, u16::MAX, u16::MAX));
        // Cap reached on first tick when accel ≥ speed_256·256.
        assert_eq!(missile_travel_q8(1, 1, u16::MAX), 256);
        assert_eq!(missile_travel_q8(3, 1, u16::MAX), 768);
    }

    #[test]
    fn idle_order_cancels_burst_without_extra_damage() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        const ROF: u16 = 12;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [5, 5, 0, 0, 0, 0, 0], *b"IDLEOK\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        let after_first = hp(&b, 2);
        assert!(b.bursting(ai(&b, 1)));

        let i = ai(&b, 1);
        b.agents[i].order = Order::Idle;
        b.tick();
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
        assert_eq!(hp(&b, 2), after_first);
        assert!(b.shots().is_empty());
    }

    fn splash_spec(damage: i32, targets: u8) -> UnitSpec {
        UnitSpec {
            max_hp: 400,
            targets,
            range_256: 6 * 256,
            damage,
            rof: 20,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn splash_ballistics(spread_256: u16) -> Ballistics {
        Ballistics {
            arm: 0,
            turn: 0,
            gravity: 0,
            instant: Default::default(),
            mount: Default::default(),
            laser_id: 0,
            impact_id: 0,
            style: 0,
            speed_256: 0,
            spread_256,
            edge_1000: 1000,
            affects_allies: false,
            anim: *b"SPLASH\0\0\0\0\0\0\0\0\0\0",
            burst: 1,
            burst_delays: [0; 7],
            minimum_256: 0,
            launch_ticks: 0,
            acceleration_q8: 0,
            beam: None,
            ..Default::default()
        }
    }

    #[test]
    fn wave_contacts_the_cell_below_a_hovering_hull_without_a_radial_blast() {
        use crate::battle::LocomotorKind;
        for (height, spread, ambient, verse) in [
            (false, 26, 10, 800),
            (true, 26, 10, 1000),
            (true, 0, 15, 800),
            (true, 512, 10, 1000),
            (true, 26, 0, 1000),
        ] {
            let mut b = Battle::new(
                7,
                5,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 5, 1),
                    u(2, SIDE_ENEMY, KIND_TANK, 1, 3),
                    u(3, SIDE_ENEMY, KIND_TANK, 1, 4),
                ],
                open_map(7, 5),
            );
            b.set_campaign(true);
            for id in 1..=3 {
                b.configure(id, unarmed());
            }
            if height {
                b.set_hover_suspension(120 << 16, (2 << 16) / 5, 36 << 32, 6);
                assert!(b.configure_locomotor(2, LocomotorKind::Hover));
                for _ in 0..32 {
                    b.tick();
                }
                assert!(b.hover_clearances().next().unwrap().1 > 26);
            }
            let mut gun = gunner(4, 120);
            gun.verses = [verse; 11];
            b.configure(1, gun);
            let pulse = Ballistics {
                sonic_damage: Some(ambient),
                ..splash_ballistics(spread)
            };
            b.configure_ballistics(1, pulse, Ballistics::default());
            let (initial, other) = (hp(&b, 2), hp(&b, 3));
            b.attack(&[1], 2);
            let mut seen = false;
            let mut hits = 0;
            for _ in 0..48 {
                let before = hp(&b, 2);
                b.tick();
                seen |= b.sonic_waves().next().is_some();
                if hp(&b, 2) < before {
                    hits += 1;
                    assert_eq!(before - hp(&b, 2), ambient * verse / 1000);
                }
            }
            assert!(seen);
            assert_eq!(hits, if ambient == 0 { 0 } else { 5 });
            assert_eq!(hp(&b, 2), initial - 5 * ambient * verse / 1000);
            assert_eq!(hp(&b, 3), other);
        }
    }

    #[test]
    fn type_immunity_follows_campaign_house_and_live_control_for_direct_and_area_hits() {
        use crate::battle::{Special, UnitAbilityBind};

        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_TANK, 2, 0),
                u(3, SIDE_ENEMY, KIND_TANK, 4, 0),
            ],
            open_map(5, 1),
        );
        b.set_campaign(true);
        b.configure_mission_houses(Some(4), [(4, 5), (5, 4)]);
        b.assign_mission_house(1, 4);
        b.assign_mission_house(2, 5);
        b.assign_mission_house(3, 7);
        for id in [1, 2] {
            assert!(b.configure(id, unarmed()));
            assert!(b.configure_abilities(
                id,
                UnitAbilityBind {
                    type_key: 1,
                    type_immune: true,
                    ..Default::default()
                }
            ));
        }
        let hit = |b: &mut Battle, spread_256| {
            let before = hp(b, 2);
            b.detonate_flight(Flight {
                from_id: 1,
                to_id: 2,
                aim_x: 2,
                firer_side: SIDE_PLAYER,
                targets: TARGETS_GROUND,
                damage: 10,
                verses: [1000; 11],
                affects_allies: true,
                spread_256,
                edge_1000: 1000,
                ..Default::default()
            });
            before - hp(b, 2)
        };
        // Two allied houses on one tactical side still damage each other.
        assert_eq!(hit(&mut b, 0), 10);
        assert_eq!(hit(&mut b, 128), 10);
        b.assign_mission_house(2, 4);
        assert_eq!(hit(&mut b, 0), 0);
        assert_eq!(hit(&mut b, 128), 0);
        let repair = Flight {
            from_id: 1,
            to_id: 2,
            firer_side: SIDE_PLAYER,
            affects_allies: true,
            targets: TARGETS_GROUND,
            damage: -10,
            ..Default::default()
        };
        assert!(b.splash_eligible(&repair, ai(&b, 2), false));

        assert!(b.configure(3, gunner(1, 12)));
        assert!(b.configure_special(
            3,
            Special {
                capacity: 1,
                ..Default::default()
            }
        ));
        assert!(b.control_fire(ai(&b, 3), ai(&b, 2)));
        assert_eq!(b.mission_house(2), Some(7));
        assert_eq!(hit(&mut b, 0), 10);
        b.detach_scenario_control(&[3]);
        assert_eq!(b.mission_house(2), Some(4));
        assert_eq!(hit(&mut b, 128), 0);
    }

    #[test]
    fn wave_immunity_checks_the_receivers_type_and_owner_without_stopping_the_wave() {
        use crate::battle::UnitAbilityBind;

        for (owner, type_key, immune, affects_allies, loss) in [
            (SIDE_PLAYER, 1, true, true, 0),
            (SIDE_PLAYER, 1, false, true, 150),
            (SIDE_PLAYER, 2, true, true, 150),
            (SIDE_ALLY, 1, true, true, 150),
            (SIDE_ENEMY, 1, true, true, 150),
            (SIDE_PLAYER, 2, false, false, 0),
        ] {
            let mut b = Battle::new(
                7,
                5,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 5, 1),
                    Unit {
                        hp: 500,
                        ..u(2, owner, KIND_TANK, 3, 2)
                    },
                    Unit {
                        hp: 500,
                        ..u(3, SIDE_ENEMY, KIND_TANK, 1, 3)
                    },
                ],
                open_map(7, 5),
            );
            b.configure(1, gunner(4, 120));
            b.configure(2, unarmed());
            b.configure(3, unarmed());
            assert!(b.configure_abilities(
                1,
                UnitAbilityBind {
                    type_key: 1,
                    type_immune: true,
                    ..Default::default()
                }
            ));
            assert!(b.configure_abilities(
                2,
                UnitAbilityBind {
                    type_key,
                    type_immune: immune,
                    ..Default::default()
                }
            ));
            let pulse = Ballistics {
                sonic_damage: Some(10),
                gravity: 6,
                affects_allies,
                ..splash_ballistics(26)
            };
            b.configure_ballistics(1, pulse, Ballistics::default());
            b.attack(&[1], 3);
            for _ in 0..48 {
                b.tick();
            }
            assert_eq!(
                500 - hp(&b, 2),
                loss,
                "owner={owner} type={type_key} immune={immune}"
            );
            assert_eq!(500 - hp(&b, 3), 50);
        }
    }

    #[test]
    fn sonic_cell_order_sweeps_each_crossed_foundation_cell_on_every_visit() {
        use crate::orders::{OrderFocus, OrderKind, OrderSpec};
        let mut b = Battle::new(
            7,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                Unit {
                    hp: 500,
                    ..u(2, SIDE_ENEMY, KIND_BASE, 1, 1)
                },
            ],
            open_map(7, 7),
        );
        assert!(b.reserve_structure(2, 3, 3));
        let mut gun = gunner(4, 120);
        gun.range_256 = 6 * 256;
        assert!(b.configure(1, gun));
        assert!(b.configure(2, unarmed()));
        let pulse = Ballistics {
            sonic_damage: Some(10),
            gravity: 6,
            ..splash_ballistics(26)
        };
        assert!(b.configure_ballistics(1, pulse, Ballistics::default()));
        let order = OrderSpec::immediate(OrderKind::ForceAttack, OrderFocus::Cell { x: 4, y: 4 });
        assert_eq!(b.issue_player_orders(&[1], order), 1);
        let before = hp(&b, 2);
        let mut visits = [0; 4];
        for _ in 0..32 {
            let previous = hp(&b, 2);
            b.tick();
            if let Some((source, target, span)) = b.sonic_waves().next() {
                assert_eq!((source, target), (1, 0));
                assert_eq!(span.target, [4 * 256, 4 * 256, 0]);
            }
            let loss = previous - hp(&b, 2);
            assert_eq!(loss % 10, 0);
            visits[(loss / 10) as usize] += 1;
        }
        // The diagonal enters the three occupied cells at phases 3, 8
        // and 13. The last damaging visit repeats the full segment.
        assert_eq!(&visits[1..], &[5, 5, 10]);
        assert_eq!(before - hp(&b, 2), 450);
        assert!(b.sonic_waves().next().is_none());
    }

    #[test]
    fn sonic_cell_order_uses_water_rules_and_releases_on_a_different_cell_or_stop() {
        use crate::battle::NavalProfile;
        for stop in [false, true] {
            let mut b = Battle::new(
                7,
                3,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                    u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
                ],
                open_map(7, 3),
            );
            let mut water = vec![true; 21];
            water[6] = false;
            b.set_surfaces(water, vec![false; 21]);
            assert!(b.configure_naval(
                1,
                NavalProfile {
                    land: 1,
                    sea: 5,
                    ..Default::default()
                }
            ));
            assert!(b.configure(1, gunner(4, 120)));
            assert!(b.configure(2, unarmed()));
            let pulse = Ballistics {
                sonic_damage: Some(10),
                ..splash_ballistics(26)
            };
            assert!(b.configure_ballistics(1, pulse, Ballistics::default()));
            assert_eq!(b.ground_attack_reach(&[1], 6, 0), None);
            assert!(b.order_ground_one(1, 5, 0));
            let before = hp(&b, 2);
            for _ in 0..6 {
                b.tick();
            }
            assert_eq!(b.sonic_waves().next().unwrap().2.target, [5 * 256, 0, 0]);
            if stop {
                b.order_stop(&[1]);
            } else {
                assert!(b.order_ground_one(1, 4, 1));
            }
            for _ in 0..20 {
                b.tick();
            }
            assert!(b.sonic_waves().next().is_none());
            assert_eq!(hp(&b, 2), before);
        }
    }

    #[test]
    fn sonic_cell_order_uses_deck_height_for_reach_and_emitter_height_for_damage() {
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
        let mut b = Battle::new(
            7,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 0),
            ],
            open_map(7, 1),
        );
        let mut grid = Grid::default();
        grid.resize(7, 1);
        for cell in grid.cells_mut() {
            cell.z = 2;
        }
        for x in [2, 4, 5] {
            assert!(grid.set_bridge(x, 0, BridgeDeck::High, 4, Some(LandKind::Road)));
        }
        assert!(b.bind_terrain(grid));
        assert!(b.configure(1, gunner(4, 120)));
        assert!(b.configure(2, unarmed()));
        let pulse = Ballistics {
            sonic_damage: Some(10),
            ..splash_ballistics(26)
        };
        assert!(b.configure_ballistics(1, pulse, Ballistics::default()));
        assert_eq!(b.ground_attack_reach(&[1], 5, 0), Some(false));
        assert_eq!(b.ground_attack_reach(&[1], 4, 0), Some(true));
        assert!(b.order_ground_one(1, 4, 0));
        let before = hp(&b, 2);
        b.tick();
        let span = b.sonic_waves().next().unwrap().2;
        assert_eq!(span.origin[2], 2 * 104);
        assert_eq!(span.target[2], 6 * 104);
        for _ in 0..20 {
            b.tick();
        }
        assert!(hp(&b, 2) < before);
    }

    #[test]
    fn wave_and_level_round_share_visits_across_gravity_settings() {
        for (gravity, skipped_visit) in [(3, 16), (6, 12), (12, 8)] {
            let mut b = Battle::new(
                7,
                5,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 5, 1),
                    Unit {
                        hp: 500,
                        ..u(2, SIDE_ENEMY, KIND_TANK, 3, 2)
                    },
                    Unit {
                        hp: 500,
                        ..u(3, SIDE_ENEMY, KIND_TANK, 1, 3)
                    },
                ],
                open_map(7, 5),
            );
            b.configure(1, gunner(4, 120));
            b.configure(2, unarmed());
            b.configure(3, unarmed());
            let pulse = Ballistics {
                sonic_damage: Some(10),
                gravity,
                ..splash_ballistics(26)
            };
            b.configure_ballistics(1, pulse, Ballistics::default());
            b.attack(&[1], 3);
            let mut visit = 0;
            let initial = (hp(&b, 2), hp(&b, 3));
            for _ in 0..48 {
                let before = (hp(&b, 2), hp(&b, 3));
                b.tick();
                if visit == 0 && b.sonic_waves().next().is_none() {
                    continue;
                }
                visit += 1;
                let crossed = visit >= 7 && visit != skipped_visit;
                assert_eq!(
                    before.0 - hp(&b, 2),
                    if crossed { 10 } else { 0 },
                    "g={gravity} step={visit}"
                );
                assert_eq!(before.1 - hp(&b, 3), if visit >= 18 { 10 } else { 0 });
                if b.sonic_waves().next().is_none() {
                    break;
                }
            }
            assert_eq!(visit, 22);
            assert_eq!(initial.0 - hp(&b, 2), 150);
            assert_eq!(initial.1 - hp(&b, 3), 50);
        }
    }

    #[test]
    fn wave_stops_advancing_when_the_firer_retargets() {
        let mut b = Battle::new(
            6,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 1),
                u(3, SIDE_ENEMY, KIND_TANK, 1, 5),
            ],
            open_map(6, 6),
        );
        b.configure(1, gunner(4, 120));
        b.configure(2, unarmed());
        b.configure(3, unarmed());
        let pulse = Ballistics {
            sonic_damage: Some(10),
            ..splash_ballistics(26)
        };
        b.configure_ballistics(1, pulse, Ballistics::default());
        let initial = hp(&b, 2);
        b.attack(&[1], 2);
        for _ in 0..8 {
            b.tick();
        }
        let front = b.sonic_waves().next().unwrap().2.front;
        b.attack(&[1], 3);
        b.tick();
        assert_eq!(b.sonic_waves().next().unwrap().2.front, front + 1);
        b.tick();
        assert!(b.sonic_waves().next().is_none());
        for _ in 0..24 {
            b.tick();
        }
        assert!(b.sonic_waves().next().is_none());
        assert_eq!(hp(&b, 2), initial);
    }

    #[test]
    fn wave_reaches_intervening_hulls_before_its_target_without_direct_damage() {
        let mut b = Battle::new(
            7,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 0),
                u(3, SIDE_ENEMY, KIND_TANK, 4, 0),
                u(4, SIDE_ENEMY, KIND_TANK, 6, 0),
            ],
            open_map(7, 1),
        );
        b.configure(1, gunner(4, 120));
        for id in 2..=4 {
            b.configure(id, unarmed());
        }
        let pulse = Ballistics {
            sonic_damage: Some(10),
            silent_fire: true,
            ..splash_ballistics(26)
        };
        b.configure_ballistics(1, pulse, Ballistics::default());
        let initial = hp(&b, 3);
        b.attack(&[1], 3);
        for _ in 0..7 {
            b.tick();
        }
        assert_eq!(hp(&b, 3), initial);
        assert!(hp(&b, 2) < initial);
        assert_eq!(b.sonic_waves().count(), 1);
        for _ in 0..20 {
            b.tick();
        }
        assert!(hp(&b, 3) < initial);
        assert_eq!(hp(&b, 4), initial);
        assert_eq!(b.sonic_waves().count(), 0);
    }

    #[test]
    fn simultaneous_underwater_wounds_all_trigger_surface() {
        let units = (1..=80)
            .map(|id| u(id, SIDE_PLAYER, KIND_TANK, id as i32, 0))
            .collect();
        let mut b = Battle::new(81, 1, units, open_map(81, 1));
        for id in 1..=80 {
            let profile = super::super::NavalProfile {
                underwater: true,
                cloaking_speed: 1,
                cloak_delay: 18,
                ..Default::default()
            };
            assert!(b.configure_naval(id, profile));
            b.projectiles
                .wounds
                .push((id, SIDE_PLAYER, KIND_TANK, 0, SIDE_ENEMY, 5));
        }
        b.tick_dives();
        assert!((1..=80).all(|id| !b.is_submerged(id)));
    }

    #[test]
    fn arcs_enter_a_live_foundation_from_the_side_only_below_two_levels() {
        let mut b = Battle::new(
            12,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 3),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 2),
            ],
            open_map(12, 9),
        );
        assert!(b.reserve_structure(2, 5, 3));
        assert_eq!(arc::solve(1002, 128, -100, 6).1, [78, 9, 30, 6]);
        let centre = b.object_center_256(1);
        assert_eq!(lead::cell(centre), [6, 3]);
        for (height, aim_x, hit) in [(207, 6, true), (208, 6, false), (207, 9, false)] {
            let shell = arc::Shell {
                position: [4 * 256 - 140, 3 * 256, height],
                step: [78, 0, -12, 6],
                lead: Some(lead::Travel {
                    launched: 0,
                    fractional_z: false,
                }),
            };
            let mut f = Flight {
                to_id: 2,
                aim_x,
                aim_y: 3,
                shell: Some(shell),
                style: 1,
                ..Flight::default()
            };
            let result = b.guide_missile(&mut f);
            assert_eq!(matches!(result, guidance::Course::Impact), hit);
            if hit {
                assert_eq!(b.impact_cell(&f), (4, 3, true));
            }
        }
    }

    #[test]
    fn direct_fire_and_subcell_blasts_hit_a_large_building_only_once() {
        for spread in [0, 77, 128] {
            let mut b = Battle::new(
                10,
                8,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                    u(2, SIDE_ENEMY, KIND_BASE, 3, 3),
                ],
                open_map(10, 8),
            );
            assert!(b.reserve_structure(2, 3, 3));
            let before = hp(&b, 2);
            b.detonate_flight(Flight {
                from_id: 1,
                firer_side: SIDE_PLAYER,
                to_id: 2,
                aim_x: 4,
                aim_y: 4,
                contact_point: Some([4 * 256, 4 * 256, 0]),
                targets: TARGETS_GROUND,
                damage: 30,
                verses: [1000; 11],
                spread_256: spread,
                edge_1000: 500,
                ..Flight::default()
            });
            assert_eq!(hp(&b, 2), before - 30);
            assert_eq!(b.combat_wounds().len(), 1);
        }
    }

    #[test]
    fn spread_rings_open_north_east_then_sweep_rows() {
        let mut cells: Vec<_> = (-10..=10)
            .flat_map(|y| (-10..=10).map(move |x| (x, y)))
            .collect();
        cells.sort_unstable_by_key(|&(x, y)| BlastCell::new(x, y));
        assert_eq!(
            &cells[..9],
            &[
                (0, 0),
                (1, -1),
                (0, -1),
                (-1, -1),
                (-1, 0),
                (1, 0),
                (-1, 1),
                (0, 1),
                (1, 1)
            ]
        );
        for (radius, count) in [1, 9, 21, 37, 61, 89, 121, 161, 205, 253, 309]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                cells.partition_point(|&(x, y)| BlastCell::new(x, y).ring <= radius as u32),
                count
            );
        }
    }

    fn power_wound_order(b: &mut Battle, cell: (i32, i32), radius: u16) -> Vec<u32> {
        b.detonate_power(
            SIDE_PLAYER,
            0,
            cell,
            crate::combat::debris::Blast {
                damage: 10,
                spread_256: radius * 256,
                edge_1000: 1000,
                verses: [1000; 11],
                affects_allies: true,
                ..Default::default()
            },
            Default::default(),
        );
        b.combat_wounds().iter().map(|w| w.0).collect()
    }

    #[test]
    fn area_wounds_follow_body_cells_instead_of_reservations_or_ids() {
        let mut b = crossing_vehicle(2, 1);
        // The moving hull still occupies (1,2), in ring three. Its
        // reservation (2,2) would be ahead of (3,5) in ring two.
        assert_eq!((b.units[0].x, b.units[0].y), (2, 2));
        assert_eq!(power_wound_order(&mut b, (4, 3), 4), [2, 1]);
    }

    #[test]
    fn clustered_infantry_receive_one_wound_each_in_cell_insertion_order() {
        let mut b = Battle::new(
            8,
            8,
            vec![
                u(1, SIDE_ENEMY, KIND_TANK, 3, 4),
                u(2, SIDE_ENEMY, KIND_TANK, 4, 3),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
                u(4, SIDE_ENEMY, KIND_TANK, 3, 3),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
                u(6, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(8, 8),
        );
        b.set_campaign(true);
        let placements = [(5, 0), (3, 2), (6, 3)];
        b.start_object_visits(&placements);
        b.seed_infantry_spots(&placements);
        assert_eq!(power_wound_order(&mut b, (3, 3), 2), [4, 6, 3, 5, 2, 1]);
    }

    #[test]
    fn wide_blast_chooses_a_single_traffic_layer_at_a_high_bridge() {
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            ],
            vec![false, true, true, false],
        );
        b.set_campaign(true);
        b.set_surfaces(vec![false, true, true, false], vec![false; 4]);
        let mut grid = Grid::default();
        grid.resize(4, 1);
        grid.cells_mut()[0].z = 4;
        grid.cells_mut()[3].z = 4;
        for x in [1, 2] {
            grid.cells_mut()[x as usize].land = LandKind::Water;
            assert!(grid.set_bridge(x, 0, BridgeDeck::High, 4, Some(LandKind::Road)));
        }
        assert!(b.bind_terrain(grid));
        assert!(b.set_mobility(2, super::super::MOBILITY_WATER));
        assert_eq!(b.settle_chrono(1, 1, 0, None), None);
        for (height, expected) in [(0, 2), (128, 2), (129, 1), (416, 1)] {
            b.projectiles.candidates.clear();
            b.collect_spread_candidates(
                &Flight {
                    spread_256: 3 * 256,
                    contact_point: Some([256, 0, height]),
                    targets: TARGETS_ALL,
                    ..Default::default()
                },
                1,
                0,
            );
            assert_eq!(b.projectiles.candidates.len(), 1);
            assert_eq!(b.projectiles.candidates[0].id, expected);
        }
    }

    #[test]
    fn blast_visits_each_occupied_foundation_cell_but_not_the_diagonal_outside_the_radius() {
        let mut b = Battle::new(
            10,
            8,
            vec![
                u(1, SIDE_ENEMY, KIND_BASE, 2, 2),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 2),
            ],
            open_map(10, 8),
        );
        assert!(b.reserve_structure(1, 2, 2));
        let building = hp(&b, 1);
        let tank = hp(&b, 2);
        b.detonate_power(
            SIDE_PLAYER,
            0,
            (2, 2),
            crate::combat::debris::Blast {
                damage: 20,
                spread_256: 256,
                edge_1000: 500,
                verses: [1000; 11],
                ..Default::default()
            },
            Default::default(),
        );
        assert_eq!(hp(&b, 1), building - 20 - 10 - 10);
        assert_eq!(hp(&b, 2), tank - 10);
        let ids: Vec<_> = b.combat_wounds().iter().map(|w| w.0).collect();
        assert_eq!(ids, [1, 2, 1, 1]);
    }

    #[test]
    fn power_splash_crossing_multiple_cells_records_only_one_lethal_hit() {
        let mut b = Battle::new(
            16,
            16,
            vec![
                Unit {
                    hp: 750,
                    ..u(1, SIDE_ENEMY, KIND_BASE, 8, 8)
                },
                u(2, SIDE_PLAYER, KIND_TANK, 0, 0),
            ],
            open_map(16, 16),
        );
        assert!(b.reserve_structure(1, 2, 2));
        b.detonate_power(
            SIDE_PLAYER,
            2,
            (5, 9),
            crate::combat::debris::Blast {
                damage: 600,
                spread_256: 2560,
                edge_1000: 20,
                verses: [600; 11],
                ..Default::default()
            },
            Default::default(),
        );
        assert!(hp(&b, 1) <= 0);
        assert_eq!(b.combat_wounds().iter().filter(|w| w.0 == 1).count(), 4);
    }

    #[test]
    fn splash_scans_both_layers_and_dedups_by_id() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(20, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 200;
        b.units[a].hp = 200;
        let hp_g = hp(&b, 2);
        let hp_a = hp(&b, 3);
        let hp_far = hp(&b, 9);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(hp(&b, 2), hp_g - 20, "ground layer candidate");
        assert_eq!(hp(&b, 3), hp_a - 20, "air layer candidate");
        assert_eq!(hp(&b, 9), hp_far, "out of spread untouched");
        let hit_ids: Vec<_> = b.hits().iter().map(|s| s.to).collect();
        assert_eq!(hit_ids, vec![2, 3], "ground contact first, each id once");
    }

    #[test]
    fn instant_rounds_share_one_physical_position_for_damage_and_visuals() {
        for (gravity, lost) in [(0, 60), (6, 58), (12, 57), (24, 54)] {
            let mut b = Battle::new(
                12,
                8,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 2, 4),
                    u(2, SIDE_ENEMY, KIND_INFANTRY, 8, 4),
                ],
                open_map(12, 8),
            );
            let mut spec = splash_spec(40, TARGETS_AIR);
            spec.range_256 = 12 * 256;
            spec.verses[0] = 1500;
            assert!(b.set_mobility(2, MOBILITY_FLY));
            assert!(b.set_air_height(2, 500));
            assert!(b.configure(1, spec));
            assert!(b.configure(2, unarmed()));
            let mut shot = splash_ballistics(256);
            shot.edge_1000 = 100;
            shot.gravity = gravity;
            shot.instant = InstantAim::Inaccurate;
            assert!(b.configure_ballistics(1, shot, Ballistics::default()));
            let before = hp(&b, 2);
            b.attack(&[1], 2);
            b.tick();
            let hit = b.impacts()[0];
            assert_eq!(
                hit.effect.projectile_position,
                Some([2048, 1024, 500 - i32::from(gravity)])
            );
            assert_eq!(before - hp(&b, 2), lost);
            let ti = ai(&b, 2);
            let ai = ai(&b, 1);
            let target = b.missile_target(Some(ti), 0, 0);
            shot.instant = InstantAim::ArmedProximity;
            assert_eq!(
                b.flak_aim(ai, Some(ti), (0, 0), shot, (0, 0), 512),
                Some(target)
            );
        }
    }

    #[test]
    fn flak_scatter_drives_same_cell_instant_splash_and_impact_together() {
        let fire = |seed, limit| {
            let mut b = Battle::new(
                12,
                8,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 2, 4),
                    u(2, SIDE_ENEMY, KIND_INFANTRY, 8, 4),
                ],
                open_map(12, 8),
            );
            b.seed_scenario(seed);
            let mut spec = splash_spec(40, TARGETS_AIR);
            spec.range_256 = 12 * 256;
            spec.verses[0] = 1500;
            assert!(b.set_mobility(2, MOBILITY_FLY));
            assert!(b.configure(1, spec));
            assert!(b.configure(2, unarmed()));
            let mut shell = splash_ballistics(256);
            shell.edge_1000 = 100;
            assert!(b.configure_ballistics(1, shell, Ballistics::default()));
            assert!(b.configure_impact(
                1,
                0,
                ImpactProfile {
                    flak_scatter_256: limit,
                    ..Default::default()
                }
            ));
            let before = hp(&b, 2);
            b.attack(&[1], 2);
            b.tick();
            assert_eq!(b.impacts().len(), 1);
            let hit = b.impacts()[0];
            assert_eq!(hit.flight, 0);
            let point = hit.effect.projectile_position.unwrap();
            let target = b.missile_target(Some(ai(&b, 2)), 0, 0);
            let distance = scatter::distance(target, point);
            assert_eq!(hit.tx, (point[0] + 128).div_euclid(256));
            assert_eq!(hit.ty, (point[1] + 128).div_euclid(256));
            if limit == 200 {
                assert_eq!((hit.tx, hit.ty), (8, 4));
                assert!((1..128).contains(&distance));
            } else {
                assert_ne!((hit.tx, hit.ty), (8, 4));
            }
            let applied = before - hp(&b, 2);
            assert_eq!(applied, scatter::damage(40, distance, 256, 100, 1500));
            assert!((1..60).contains(&applied));
            (point, applied)
        };
        // At half range 200 keeps the impact inside the target cell.
        // Wider scatter can land across a boundary and still deal splash.
        assert_eq!(fire(7, 200), fire(7, 200));
        assert_ne!(fire(7, 200), fire(3, 200));
        fire(7, 512);
    }

    #[test]
    fn splash_respects_ag_aa_filters_per_layer() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(15, TARGETS_GROUND)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(256), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 200;
        b.units[a].hp = 200;
        let hp_g = hp(&b, 2);
        let hp_a = hp(&b, 3);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(hp(&b, 2), hp_g - 15);
        assert_eq!(hp(&b, 3), hp_a, "AA-ineligible flyer spared");

        // Retarget with air-only splash from a fresh firer setup.
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(15, TARGETS_AIR)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(256), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 200;
        b.units[a].hp = 200;
        let hp_g = hp(&b, 2);
        let hp_a = hp(&b, 3);
        b.attack(&[1], 3);
        b.tick();
        assert_eq!(hp(&b, 2), hp_g, "AG-ineligible ground spared");
        assert_eq!(hp(&b, 3), hp_a - 15);
    }

    /// Three-seat skirmish: same-team seat 4 spared; independent hostile damaged.
    /// Ally and hostile sit on adjacent cells so ground occupancy does not cover either.
    #[test]
    fn skirmish_splash_spares_teammate_hurts_hostile() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, 4, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        // Player + seat 4 share team 1; seat 1 is independent hostile.
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 0), (4, 1)]));
        assert!(b.configure(1, splash_spec(20, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let ei = ai(&b, 2);
        let mate = ai(&b, 3);
        b.units[ei].hp = 200;
        b.units[mate].hp = 200;
        let hp_enemy = hp(&b, 2);
        let hp_mate = hp(&b, 3);
        // Direct fire_shot: impact on hostile; teammate adjacent inside spread.
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        assert_eq!(hp(&b, 2), hp_enemy - 20, "hostile primary takes splash");
        assert_eq!(
            hp(&b, 3),
            hp_mate,
            "same-team seat 4 spared without affects_allies"
        );
        assert!(!b.hits().iter().any(|s| s.to == 3));
    }

    #[test]
    fn skirmish_affects_allies_allows_same_team_splash() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, 4, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 0), (4, 1)]));
        assert!(b.configure(1, splash_spec(20, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        let mut ballistics = splash_ballistics(512);
        ballistics.affects_allies = true;
        assert!(b.configure_ballistics(1, ballistics, Ballistics::default()));
        let ei = ai(&b, 2);
        let ti = ai(&b, 3);
        b.units[ei].hp = 200;
        b.units[ti].hp = 200;
        let hp_enemy = hp(&b, 2);
        let hp_mate = hp(&b, 3);
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        assert_eq!(hp(&b, 2), hp_enemy - 20);
        assert_eq!(
            hp(&b, 3),
            hp_mate - 20,
            "affects_allies explicitly allows teammate splash"
        );
    }

    #[test]
    fn skirmish_hostile_side4_retaliates_allied_primary_does_not() {
        // Hostile seat 4 idle gunner counters a primary hit.
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, 4, KIND_INFANTRY, 1, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        assert!(b.configure(1, gunner(10, 9)));
        assert!(b.configure(2, gunner(5, 9)));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"RET4\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        assert!(b.configure_ballistics(
            2,
            instant_burst(1, [0; 7], *b"IDLE\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        b.agents[ti].order = Order::Idle;
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 1,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, ai(&b, 1), ti));
        assert!(
            matches!(b.agents[ai(&b, 2)].order, Order::Attack { target: 1 }),
            "hostile seat 4 must counter primary hit"
        );

        // Same-team primary with affects_allies: no counter-fire.
        // Distant independent seat 1 keeps skirmish config valid (not all same team).
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, 4, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 0), (4, 1)]));
        assert!(b.configure(1, gunner(10, 9)));
        assert!(b.configure(2, gunner(5, 9)));
        assert!(b.configure(3, unarmed()));
        let mut ballistics = instant_burst(1, [0; 7], *b"FF\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        ballistics.affects_allies = true;
        assert!(b.configure_ballistics(1, ballistics, Ballistics::default()));
        assert!(b.configure_ballistics(
            2,
            instant_burst(1, [0; 7], *b"IDLE\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        b.agents[ti].order = Order::Idle;
        let hp0 = hp(&b, 2);
        let hp_far = hp(&b, 3);
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 1,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, ai(&b, 1), ti));
        assert_eq!(
            hp(&b, 2),
            hp0 - 10,
            "affects_allies still damages allied primary"
        );
        assert_eq!(
            hp(&b, 3),
            hp_far,
            "distant seat 1 stays out of the primary hit"
        );
        // An allied computer sentry can leave the impact area but must
        // neither shoot the ally nor schedule a deferred counterattack.
        let victim = &b.agents[ai(&b, 2)];
        assert!(matches!(victim.order, Order::Move { .. }));
        assert_eq!(
            victim.maneuver,
            crate::battle::maneuvers::Maneuver::GuardMove
        );
        assert!(!victim.retaliate);
        assert!(!b.agents[ai(&b, 1)].retaliate);
    }

    #[test]
    fn firer_side_snapshot_ignores_later_control_or_death() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                // Extra player so killing the firer cannot end the match mid-flight.
                u(9, SIDE_PLAYER, KIND_INFANTRY, 7, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                // Adjacent ally (not same cell) so splash occupancy still sees both.
                u(3, SIDE_ALLY, KIND_INFANTRY, 4, 0),
            ],
            open_map(8, 1),
        );
        assert!(b.configure(1, splash_spec(20, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                arm: 0,
                turn: 0,
                gravity: 0,
                instant: Default::default(),
                mount: Default::default(),
                laser_id: 0,
                impact_id: 0,
                style: 1,
                speed_256: 256,
                spread_256: 512,
                edge_1000: 1000,
                affects_allies: false,
                anim: *b"SNAP\0\0\0\0\0\0\0\0\0\0\0\0",
                burst: 1,
                burst_delays: [0; 7],
                minimum_256: 0,
                launch_ticks: 0,
                acceleration_q8: 0,
                beam: None,
                ..Default::default()
            },
            Ballistics::default(),
        ));
        let ei = ai(&b, 2);
        let ai_ally = ai(&b, 3);
        b.units[ei].hp = 200;
        b.units[ai_ally].hp = 200;
        let hp_enemy = hp(&b, 2);
        let hp_ally = hp(&b, 3);
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 3,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        assert_eq!(b.projectiles.flights.len(), 1);
        assert_eq!(b.projectiles.flights[0].firer_side, SIDE_PLAYER);
        // Contaminate living firer after commit: flip side then kill.
        let fi = ai(&b, 1);
        b.units[fi].side = SIDE_ENEMY;
        b.units[fi].hp = 0;
        let flight = b.projectiles.flights[0].flight;
        for _ in 0..usize::from(flight) {
            b.tick();
        }
        assert_eq!(
            hp(&b, 2),
            hp_enemy - 20,
            "enemy still hit from fire-time side"
        );
        assert_eq!(
            hp(&b, 3),
            hp_ally,
            "campaign ally still spared via fire-time firer_side"
        );
    }

    #[test]
    fn burst_cancels_when_target_no_longer_hostile() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        const ROF: u16 = 16;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [4, 4, 0, 0, 0, 0, 0], *b"HOST\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.bursting(ai(&b, 1)));
        // Target flips to firer side → no longer hostile → remaining burst drops.
        b.units[ti].side = SIDE_PLAYER;
        b.tick();
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
    }

    #[test]
    fn pickup_modifiers_affect_live_weapon_damage_and_movement_without_stacking() {
        use crate::battle::{PowerupKind, PowerupWeight};
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(30, 8)));
        assert!(b.configure(2, unarmed()));
        let hp = b.units[1].hp;
        let awards = [
            (PowerupKind::Speed, 1200, 1),
            (PowerupKind::Firepower, 2000, 1),
            (PowerupKind::Armor, 1500, 2),
        ];
        b.field_set_powerups(&awards.map(|(kind, data, _)| PowerupWeight {
            kind,
            data,
            shares: 1,
            water_ok: true,
        }));
        for (kind, _, id) in awards {
            assert!(b.field_seed_crate(id as i32 - 1, 0, Some(kind), false, None));
            assert_eq!(b.field_pickup_crate(id), Some(kind));
        }
        assert_eq!(b.veteran_speed_at(0).apply_u16(100), 120);
        assert_eq!(b.veteran_speed_at(1).apply_u16(100), 100);
        assert!(b.field_seed_crate(0, 0, Some(PowerupKind::Speed), false, None));
        assert_eq!(b.field_pickup_crate(1), Some(PowerupKind::Money));
        assert_eq!(b.veteran_speed_at(0).apply_u16(100), 120);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.units[1].hp, hp - 40);
    }

    #[test]
    fn projectile_survivor_takes_cover_unless_fearless() {
        for fearless in [false, true] {
            let mut b = Battle::new(
                4,
                1,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                    u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                ],
                open_map(4, 1),
            );
            assert!(b.configure(1, gunner(10, 8)));
            assert!(b.configure(2, unarmed()));
            b.configure_infantry_posture(2, true, false);
            let victim = ai(&b, 2);
            b.abilities.rows[victim].fearless = fearless;
            b.attack(&[1], 2);
            b.tick();
            assert_eq!(b.combat_wounds().len(), 1);
            assert!(b.units[victim].hp > 0);
            b.tick();
            assert_eq!(
                b.infantry_posture(2).map(|p| p.0),
                (!fearless).then_some(true)
            );
        }
    }

    #[test]
    fn combat_wounds_record_firer_side_even_outside_campaign() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(!b.campaign);
        assert!(b.configure(1, gunner(40, 8)));
        assert!(b.configure(2, unarmed()));
        let before = b.units[ai(&b, 2)].hp;
        b.attack(&[1], 2);
        b.tick();
        let wounds = b.combat_wounds();
        assert!(
            !wounds.is_empty(),
            "non-campaign battles must still emit wound packets"
        );
        let (vid, vside, _vkind, firer, fside, dmg) = wounds[0];
        assert_eq!(vid, 2);
        assert_eq!(vside, SIDE_ENEMY);
        assert_eq!(firer, 1);
        assert_eq!(fside, SIDE_PLAYER);
        assert!(dmg > 0);
        assert!(b.units[ai(&b, 2)].hp < before);
        // Next combat phase clears prior wounds with hits.
        b.tick();
        // May be empty if no further fire, or replaced — never retain the prior tick alone
        // without a clear; advance_projectiles always clears first.
        let _ = b.combat_wounds();
    }

    #[test]
    fn campaign_health_records_lethal_combat_including_splash() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let near = ai(&b, 3);
        b.units[g].hp = 40;
        b.units[near].hp = 40;
        let max2 = b.unit_max_hp(g);
        let max3 = b.unit_max_hp(near);
        b.attack(&[1], 2);
        b.tick();
        // Both victims recorded before cull; lethal after=0 keeps the id.
        let ch = b.campaign_health_changes();
        assert_eq!(ch.len(), 2);
        assert_eq!(ch[0], (2, 40.min(max2), 0, max2, true));
        assert_eq!(ch[1], (3, 40.min(max3), 0, max3, true));
        assert!(b.index_of(2).is_none());
        assert!(b.index_of(3).is_none());
        assert_eq!(b.hits().len(), 2);
    }

    #[test]
    fn campaign_health_continuous_injury_then_clears_with_hits() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(10, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"HPSEQ\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        let max = b.unit_max_hp(ti);
        b.attack(&[1], 2);

        b.tick();
        let ch1 = b.campaign_health_changes();
        assert_eq!(ch1.len(), 1);
        assert_eq!(ch1[0], (2, 200.min(max), 190.min(max), max, true));
        assert_eq!(b.hits().len(), 1);

        b.tick();
        let ch2 = b.campaign_health_changes();
        assert_eq!(ch2.len(), 1, "prior tick events cleared with hits");
        assert_eq!(ch2[0], (2, 190.min(max), 180.min(max), max, true));
        assert_eq!(b.hits().len(), 1);

        // Idle firer: next advance clears readable buffer with no new combat.
        let fi = ai(&b, 1);
        b.agents[fi].order = Order::Idle;
        b.tick();
        assert!(b.campaign_health_changes().is_empty());
        assert!(b.hits().is_empty());
        assert_eq!(hp(&b, 2), 180);
    }

    /// One splash: each wounded id appears once; lethal and surviving both recorded.
    #[test]
    fn campaign_health_splash_once_per_wounded_lethal_and_survive() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 40;
        b.units[a].hp = 200;
        let max2 = b.unit_max_hp(g);
        let max3 = b.unit_max_hp(a);
        b.attack(&[1], 2);
        b.tick();
        let ch = b.campaign_health_changes();
        assert_eq!(ch.len(), 2, "each wounded id once (dual-layer same cell)");
        assert_eq!(ch[0], (2, 40.min(max2), 0, max2, true));
        assert_eq!(ch[1], (3, 200.min(max3), 150.min(max3), max3, true));
        assert!(b.index_of(2).is_none(), "lethal victim culled");
        assert_eq!(hp(&b, 3), 150, "survivor keeps reduced hp");
        assert_eq!(b.hits().len(), 2);
        let ids: Vec<_> = ch.iter().map(|e| e.0).collect();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn non_campaign_combat_creates_no_health_events() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(10, 9)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"NOCAMP\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        let before = hp(&b, 2);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(hp(&b, 2), before - 10);
        assert_eq!(b.hits().len(), 1, "shots/hits unchanged");
        assert!(
            b.campaign_health_changes().is_empty(),
            "non-campaign must not allocate health events"
        );
        assert!(b.projectiles.health_pending.is_empty());
    }

    /// Pre-clear combat (overload-shaped) promotes once with warhead; script stays false.
    #[test]
    fn pre_clear_combat_promotes_with_warhead_script_stays_false_no_replay() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            open_map(5, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(10, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"PRECLR\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let mid = ai(&b, 2);
        let far = ai(&b, 3);
        b.units[mid].hp = 80;
        b.units[far].hp = 90;
        let max2 = b.unit_max_hp(mid);
        let max3 = b.unit_max_hp(far);

        // Staged before clear: combat=true must not be lost when advance clears.
        b.units[mid].hp = 50;
        b.push_campaign_health_change_pre_clear(2, mid, 80, 50, true);
        assert!(b.campaign_health_changes().is_empty());
        assert_eq!(b.projectiles.health_pending.len(), 1);

        // Pure script stays false and also stages through pending.
        b.units[far].hp = 70;
        b.push_campaign_health_change(3, far, 90, 70, false);
        assert_eq!(b.projectiles.health_pending.len(), 2);
        assert_eq!(b.damage_cues().len(), 2);
        assert!(b.damage_cues().iter().all(|e| !e.sourced));
        assert_eq!(b.damage_cues()[0].current, 50);
        assert_eq!(b.damage_cues()[1].current, 70);

        b.attack(&[1], 2);
        b.tick();
        let ch = b.campaign_health_changes();
        assert!(
            ch.iter()
                .any(|e| e.0 == 2 && e.1 == 80.min(max2) && e.2 == 50.min(max2) && e.4),
            "pre-clear combat promoted: {ch:?}"
        );
        assert!(
            ch.iter()
                .any(|e| e.0 == 3 && e.1 == 90.min(max3) && e.2 == 70.min(max3) && !e.4),
            "script remains is_combat=false: {ch:?}"
        );
        assert_eq!(
            ch.iter().filter(|e| e.0 == 2 && e.4).count(),
            2,
            "pre-clear combat + same-tick warhead: {ch:?}"
        );
        assert!(
            ch.iter()
                .any(|e| e.0 == 2 && e.1 == 50.min(max2) && e.2 == 40.min(max2) && e.4),
            "warhead combat after pre-clear: {ch:?}"
        );

        let fi = ai(&b, 1);
        b.agents[fi].order = Order::Idle;
        b.tick();
        assert!(
            !b.campaign_health_changes()
                .iter()
                .any(|e| e.0 == 2 && e.1 == 80),
            "pre-clear combat must not replay next tick"
        );
        assert!(b.projectiles.health_pending.is_empty());
    }

    #[test]
    fn lethal_contact_defers_only_the_pieces_shifted_behind_the_cursor() {
        use crate::battle::UnitAbilityBind;
        use crate::combat::debris::{Launch, Profile};

        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(50, 9)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                type_key: 6,
                ..Default::default()
            }
        ));
        b.set_loss_profiles(BTreeMap::from([(
            6,
            Profile {
                min: 3,
                max: 4,
                pieces: vec![Launch::shp(25_000, 25_000, 900, None)],
                explosions_ticks: vec![21],
                explosions: 1,
                ..Profile::default()
            },
        )]));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], [0; 16]),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 40;
        b.attack(&[1], 2);
        b.tick();
        let loss = b.vehicle_loss(2).unwrap();
        assert_eq!(loss.pieces.len(), 3);
        let first = loss.first_piece_id;
        assert_ne!(first, 0);
        assert_eq!(b.fragment_sample(first).unwrap().age, 0);
        assert_eq!(b.fragment_sample(first + 1).unwrap().age, 0);
        assert_eq!(b.fragment_sample(first + 2).unwrap().age, 1);
        assert_eq!(b.impact_age(loss.explosion_id), Some(0));
        assert_eq!(b.hits().len(), 1);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }]
        );
    }

    #[test]
    fn campaign_destroyed_records_direct_kill_with_flight_firer() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(50, 9)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"KILL1\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 40;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.index_of(2).is_none());
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }]
        );
        assert_eq!(b.hits().len(), 1);
        assert_eq!(b.hits()[0].from, 1);
        assert_eq!(b.hits()[0].to, 2);
        // Observer clear reuses capacity; next non-lethal must not resurrect Destroyed.
        b.clear_campaign_events();
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn campaign_destroyed_splash_uses_firer_not_aim_or_nearest() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let near = ai(&b, 3);
        b.units[g].hp = 40;
        b.units[near].hp = 40;
        b.attack(&[1], 2);
        b.tick();
        // Primary + splash victim both die; attacker is flight.from_id for both.
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Destroyed { id: 2, attacker: 1 },
                CampaignEvent::Destroyed { id: 3, attacker: 1 },
            ]
        );
        assert!(b.index_of(2).is_none());
        assert!(b.index_of(3).is_none());
        assert_eq!(b.hits().len(), 2);
        assert!(b.hits().iter().all(|s| s.from == 1));
    }

    #[test]
    fn campaign_destroyed_skips_nonlethal_then_records_once_on_death() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(10, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"WOUND\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 25;
        b.attack(&[1], 2);

        b.tick();
        assert_eq!(hp(&b, 2), 15);
        assert!(
            b.campaign_events().is_empty(),
            "non-lethal must not raise Destroyed"
        );
        assert_eq!(b.campaign_health_changes().len(), 1);

        b.tick();
        assert_eq!(hp(&b, 2), 5);
        assert!(b.campaign_events().is_empty());

        b.tick();
        assert!(b.index_of(2).is_none());
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }],
            "exactly one Destroyed on first living→dead"
        );

        // Idle firer: no duplicate Destroyed after cull.
        let fi = ai(&b, 1);
        b.agents[fi].order = Order::Idle;
        b.tick();
        assert_eq!(
            b.campaign_events().len(),
            1,
            "Destroyed accumulates until observer clear; no duplicate kill"
        );
    }

    #[test]
    fn campaign_destroyed_splash_lethal_and_survive_once_each() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 40;
        b.units[a].hp = 200;
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }],
            "survivor must not get Destroyed"
        );
        assert!(b.index_of(2).is_none());
        assert_eq!(hp(&b, 3), 150);
        assert_eq!(b.hits().len(), 2);
        assert_eq!(b.campaign_health_changes().len(), 2);
    }

    #[test]
    fn non_campaign_combat_creates_no_destroyed_events() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(50, 9)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"NOCD\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 40;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.index_of(2).is_none(), "lethal still culls");
        assert_eq!(b.hits().len(), 1);
        assert!(
            b.campaign_events().is_empty(),
            "non-campaign must not record Destroyed"
        );
    }

    #[test]
    fn campaign_destroyed_mutual_exclusion_same_victim_one_event() {
        // Two instant splash firers aimed so both wound the same low-HP victim
        // in one tick via fire_shot; only the first lethal application records.
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(4, SIDE_PLAYER, KIND_TANK, 5, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(4, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        assert!(b.configure_ballistics(4, splash_ballistics(512), Ballistics::default()));
        let ei = ai(&b, 2);
        b.units[ei].hp = 30;
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 4,
            to: 2,
            x: 5,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        // Victim already dead: second shot must not fire or re-record.
        assert!(!b.fire_shot(1, ai(&b, 4), ei));
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }]
        );
        assert_eq!(
            b.campaign_events()
                .iter()
                .filter(|e| matches!(e, CampaignEvent::Destroyed { id: 2, .. }))
                .count(),
            1
        );
    }

    #[test]
    fn vehicle_area_deploy_rearms_between_visits_and_stop_cancels_it() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        b.seed_scenario(3);
        b.set_unload_ticks(27);
        assert!(b.configure(1, gunner(10, 20)));
        assert!(b.configure(2, unarmed()));
        b.configure_area_deploy(1, Some(0));
        assert!(b.toggle_stance(1));
        assert_eq!(b.agents[0].order, Order::AreaUnload);
        let mut expected = b.scenario_rng.clone();
        let mut visit = 1;
        let mut rearmed = 1;
        let mut fired = Vec::new();
        for tick in 1..=22 {
            if tick == rearmed {
                rearmed = tick + 20 + expected.range(0..=2);
                fired.push(tick);
            }
            if tick == visit {
                visit = tick + 14 + expected.range(0..=2);
            }
            b.tick();
            assert_eq!(b.shots().len(), usize::from(fired.last() == Some(&tick)));
            for shot in b.shots() {
                assert_eq!((shot.x, shot.y), (shot.tx, shot.ty));
            }
            assert_eq!(b.agents[0].scan.visit, visit);
            assert_eq!(b.scenario_rng, expected);
        }
        // Reload completes on tick 22, between the second and third visits.
        assert_eq!(fired, [1, 22]);
        b.order_stop(&[1]);
        for _ in 0..30 {
            b.tick();
            assert!(b.shots().is_empty());
        }
    }

    #[test]
    fn area_discharge_is_centered_on_firer_and_uses_each_victims_armor() {
        use super::super::control::WarheadEffects;
        for confusion in [false, true] {
            let mut b = Battle::new(
                10,
                5,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 2, 2),
                    u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 2),
                    u(3, SIDE_ENEMY, KIND_TANK, 4, 2),
                    u(4, SIDE_ENEMY, KIND_INFANTRY, 2, 3),
                    u(5, SIDE_ENEMY, KIND_INFANTRY, 7, 2),
                ],
                open_map(10, 5),
            );
            b.configure(1, gunner(10, 45));
            for id in 2..=5 {
                b.configure(id, unarmed());
            }
            b.configure_status(
                4,
                StatusBind {
                    immune_psionics: true,
                    ..Default::default()
                },
            );
            b.configure_warhead(
                1,
                0,
                WarheadEffects {
                    psychedelic: confusion,
                    psychic_damage: !confusion,
                    ..Default::default()
                },
            );
            b.configure_ballistics(
                1,
                Ballistics {
                    spread_256: 3 * 256,
                    edge_1000: 1000,
                    ..Default::default()
                },
                Ballistics::default(),
            );
            b.configure_area_deploy(1, Some(0));
            let before = b.units.clone();
            assert!(b.toggle_stance(1));
            assert!(!b.toggle_stance(1));
            b.tick();
            assert_eq!(b.shots().len(), 1);
            assert_eq!((b.shots()[0].tx, b.shots()[0].ty), (2, 2));
            assert!(!b.can_toggle_stance(1));
            for unit in before {
                let near = matches!(unit.id, 2 | 3);
                assert_eq!(b.is_berserk(unit.id), near && confusion);
                let loss = if near && !confusion { 10 } else { 0 };
                assert_eq!(b.units[ai(&b, unit.id)].hp, unit.hp - loss);
            }
        }
    }

    #[test]
    fn moving_area_fire_shares_the_body_cell_across_shot_impact_and_receivers() {
        use super::super::control::WarheadEffects;
        let mut b = crossing_vehicle(2, 1);
        assert_eq!((b.units[0].x, b.units[0].y), (2, 2));
        assert!(b.configure(
            1,
            UnitSpec {
                speed: 6,
                ..gunner(600, 45)
            }
        ));
        assert!(b.configure_warhead(
            1,
            0,
            WarheadEffects {
                psychedelic: true,
                ..Default::default()
            }
        ));
        // (3,5) is inside this radius from the reserved cell but outside
        // from the cell under the body.
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                spread_256: 3 * 256 + 100,
                edge_1000: 1000,
                omni_fire: true,
                ..Default::default()
            },
            Ballistics::default()
        ));
        b.configure_area_deploy(1, Some(0));
        assert!(b.toggle_stance(1));
        b.tick();
        let ([x, y, _], _) = b.surface_position_at(0);
        assert_eq!(((x + 128) / 256, (y + 128) / 256), (1, 2));
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.impacts().len(), 1);
        for event in [&b.shots()[0], &b.impacts()[0]] {
            assert_eq!((event.x, event.y), (1, 2));
            assert_eq!((event.tx, event.ty), (1, 2));
            assert_eq!(event.tick, b.tick);
        }
        assert!(!b.is_berserk(2));
    }

    #[test]
    fn gas_spread_gates_range_but_duration_uses_full_armour_adjusted_dose() {
        use super::super::control::WarheadEffects;
        let mut b = Battle::new(
            10,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 4, 2),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 2),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 2),
                u(4, SIDE_ENEMY, KIND_TANK, 3, 2),
                u(5, SIDE_ENEMY, KIND_TANK, 8, 2),
            ],
            open_map(10, 5),
        );
        let mut gun = gunner(600, 45);
        gun.verses[1] = 500;
        assert!(b.configure(1, gun));
        for id in 2..=5 {
            assert!(b.configure(
                id,
                UnitSpec {
                    armor: u8::from(id != 3),
                    ..unarmed()
                }
            ));
        }
        assert!(b.configure_status(
            4,
            StatusBind {
                immune_psionics: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_warhead(
            1,
            0,
            WarheadEffects {
                psychedelic: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                spread_256: 3 * 256,
                edge_1000: 0,
                omni_fire: true,
                ..Default::default()
            },
            Ballistics::default()
        ));
        b.configure_area_deploy(1, Some(0));
        assert!(b.toggle_stance(1));
        b.tick();
        assert!(!b.is_berserk(4) && !b.is_berserk(5));
        for _ in 0..299 {
            b.tick_status();
        }
        assert!(b.is_berserk(2) && b.is_berserk(3));
        b.tick_status();
        assert!(!b.is_berserk(2) && b.is_berserk(3));
        for _ in 0..299 {
            b.tick_status();
        }
        assert!(b.is_berserk(3));
        b.tick_status();
        assert!(!b.is_berserk(3));
    }

    #[test]
    fn deployed_cloud_repeats_until_stopped_and_confused_guards_hit_their_own_side() {
        use super::super::control::WarheadEffects;
        let mut b = Battle::new(
            10,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 2, 2),
                u(2, SIDE_ENEMY, KIND_TANK, 4, 2),
                u(3, SIDE_ENEMY, KIND_TANK, 4, 3),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 3),
            ],
            open_map(10, 5),
        );
        b.configure(1, gunner(100, 8));
        b.configure_guard(1, 0, true);
        for id in 2..=3 {
            b.configure(id, gunner(4, 6));
        }
        b.configure(4, unarmed());
        b.configure_warhead(
            1,
            0,
            WarheadEffects {
                psychedelic: true,
                ..Default::default()
            },
        );
        b.configure_ballistics(
            1,
            Ballistics {
                spread_256: 3 * 256,
                edge_1000: 1000,
                affects_allies: true,
                omni_fire: true,
                ..Default::default()
            },
            Ballistics::default(),
        );
        b.configure_area_deploy(1, Some(0));
        assert!(b.toggle_stance(1));
        let mut clouds = 0;
        let mut friendly_fire = false;
        for _ in 0..24 {
            b.tick();
            for shot in b.shots() {
                if shot.from == 1 {
                    assert_eq!((shot.tx, shot.ty), (2, 2));
                    clouds += 1;
                }
                friendly_fire |= matches!((shot.from, shot.to), (2, 3) | (3, 2));
            }
            assert!(!b.is_berserk(4));
        }
        assert!(clouds > 1 && friendly_fire);
        b.order_stop(&[1]);
        for _ in 0..16 {
            b.tick();
            assert!(b.shots().iter().all(|s| s.from != 1));
        }
    }

    #[test]
    fn generator_drain_is_not_refinery_income_and_stop_releases_the_grid() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 3),
        );
        b.configure_status(
            2,
            StatusBind {
                parasiteable: false,
                drainable: true,
                warpable: false,
                ..Default::default()
            },
        );
        b.configure_drain_target(2, false, true);
        let initial = b.credits();
        assert!(b.drain_attach(1, 2, 2));
        assert!(b.grid_drained(SIDE_ENEMY));
        assert!(!b.grid_drained(SIDE_PLAYER));
        for _ in 0..64 {
            b.tick = b.tick.saturating_add(1);
            b.tick_status();
        }
        assert_eq!(b.credits(), initial);
        assert!(b.drain_stop(1));
        b.tick_status();
        assert!(!b.grid_drained(SIDE_ENEMY));
        assert!(!b.is_drain_victim(2));
    }

    #[test]
    fn warhead_hit_consumes_ordinary_splash_hp() {
        use super::super::control::WarheadEffects;
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(40, 8)));
        assert!(b.configure(2, unarmed()));
        // Psychedelic consumes detonation (no HP) but still goes through fire_shot
        // (unlike mind-control Special.capacity which short-circuits collect).
        assert!(b.configure_warhead(
            1,
            0,
            WarheadEffects {
                psychedelic: true,
                ..WarheadEffects::default()
            },
        ));
        let before = b.units[ai(&b, 2)].hp;
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(
            b.units[ai(&b, 2)].hp,
            before,
            "consuming warhead must skip ordinary HP"
        );
        assert!(b.hits().is_empty(), "no ordinary hit packets");
        assert!(b.is_berserk(2), "psychedelic still applies its special");
    }

    #[test]
    fn impact_wall_absolute_clears_terrain_wall() {
        use crate::combat::ImpactProfile;
        use crate::map::terrain::Grid;
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        let mut g = Grid::default();
        g.resize(4, 1);
        assert!(g.set_wall(1, 0, 80));
        assert!(b.bind_terrain(g));
        assert!(b.configure(1, gunner(40, 8)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_impact(
            1,
            0,
            ImpactProfile {
                subject_to_walls: true,
                wall: true,
                wall_absolute: true,
                ..ImpactProfile::default()
            },
        ));
        // Arc so the path crosses the wall cell before the target.
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                arm: 0,
                turn: 0,
                gravity: 0,
                instant: Default::default(),
                mount: Default::default(),
                laser_id: 0,
                impact_id: 0,
                style: 1,
                speed_256: 256,
                spread_256: 0,
                edge_1000: 1000,
                affects_allies: false,
                anim: [0; 16],
                burst: 1,
                burst_delays: [0; 7],
                minimum_256: 0,
                launch_ticks: 0,
                acceleration_q8: 0,
                beam: None,
                ..Default::default()
            },
            Ballistics::default(),
        ));
        b.attack(&[1], 2);
        // Flight due next tick(s); advance until impact.
        let mut traced = false;
        for _ in 0..8 {
            b.tick();
            if let Some(shot) = b.shots().first() {
                assert_eq!((shot.from, shot.to, shot.x, shot.y), (1, 2, 0, 0));
                assert_eq!((shot.tx, shot.ty), (1, 0));
                assert_eq!(
                    shot.effect.contact,
                    ShotContact::Redirected {
                        intended_x: 3,
                        intended_y: 0
                    }
                );
                traced = true;
            }
            if b.terrain_grid()
                .and_then(|g| g.get(1, 0))
                .is_some_and(|c| !c.wall || c.wall_hp == 0)
            {
                break;
            }
        }
        let wall_gone = b
            .terrain_grid()
            .and_then(|g| g.get(1, 0))
            .is_some_and(|c| !c.wall || c.wall_hp == 0);
        assert!(traced);
        assert_eq!((b.impacts()[0].tx, b.impacts()[0].ty), (1, 0));
        assert!(wall_gone, "wall-absolute impact must clear the wall cell");
    }

    #[test]
    fn shrapnel_spawns_sourced_child_hits() {
        use crate::combat::ImpactProfile;
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(8, 1),
        );
        assert!(b.configure(1, gunner(10, 8)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_impact(
            1,
            0,
            ImpactProfile {
                shrapnel_count: 2,
                shrapnel_damage: 15,
                shrapnel_range_256: 4 * 256,
                shrapnel_speed_256: 0, // instant children
                shrapnel_targets: TARGETS_ALL,
                ..ImpactProfile::default()
            },
        ));
        let hp3_before = b.units[ai(&b, 3)].hp;
        b.attack(&[1], 2);
        b.tick();
        assert!(
            b.units[ai(&b, 3)].hp < hp3_before,
            "shrapnel must wound a nearby foe with firer-sourced damage"
        );
        assert!(
            b.combat_wounds()
                .iter()
                .any(|&(vid, _, _, firer, _, dmg)| vid == 3 && firer == 1 && dmg > 0),
            "shrapnel wounds stay sourced to the parent firer"
        );
    }

    #[test]
    fn drain_weapon_attaches_without_hp_damage() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 1),
            ],
            open_map(6, 3),
        );
        assert!(b.configure(1, gunner(25, 8)));
        assert!(b.configure_drain_weapon(1, true, false));
        assert!(b.configure_status(
            2,
            StatusBind {
                parasiteable: false,
                drainable: true,
                warpable: false,
                bombable: false,
                ..Default::default()
            }
        ));
        let ei = ai(&b, 2);
        let hp_before = b.units[ei].hp;
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 1,
            y: 1,
            tx: 3,
            ty: 1,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        assert_eq!(b.units[ei].hp, hp_before, "DrainWeapon must not deal HP");
        assert!(b.is_draining(1), "drain_attach must arm the link");
        assert!(b.is_drain_victim(2));
        // The victim stops working but its own supply is not cut.
        assert!(!b.weapon_powered(ei));
        assert_eq!(b.building_operational(2, false), Some(false));
        assert_eq!(b.building_supplied(2, false), Some(true));
        assert_eq!(b.building_supplied(2, true), Some(false), "never captured");
    }

    #[test]
    fn fire_shot_refuses_undetected_cloak() {
        use super::super::abilities::UnitAbilityBind;
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(8, 3),
        );
        b.abilities.ensure_len(b.units().len());
        assert!(b.configure(1, gunner(40, 8)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                cloakable: true,
                ..UnitAbilityBind::default()
            },
        ));
        b.tick_abilities();
        assert!(b.is_cloaked(2));
        let ei = ai(&b, 2);
        let hp_before = b.units[ei].hp;
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 1,
            y: 1,
            tx: 3,
            ty: 1,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(
            !b.fire_shot(0, ai(&b, 1), ei),
            "undetected cloak must block fire_shot"
        );
        assert_eq!(b.units[ei].hp, hp_before);
    }

    #[test]
    fn bridge_projectile_uses_field_half_collapse_not_fixed_wipe() {
        use super::super::overlay_ids;
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.field_add_bridge(1, 0, overlay_ids::LOW_WOOD_MIN + 8, 100));
        assert!(b.configure(1, gunner(40, 8)));
        use crate::combat::ImpactProfile;
        assert!(b.configure_impact(
            1,
            0,
            ImpactProfile {
                wall: true,
                ..ImpactProfile::default()
            },
        ));
        // Aim at empty bridge cell via inaccurate? Direct flight aim at bridge.
        let flight = Flight {
            boarding: false,
            launch_row: None,
            elite: false,
            gunner_mode: None,
            inviso: false,
            cluster: None,
            rocket: 0,
            missile: None,
            shell: None,
            contact_point: None,
            optics: None,
            impact_id: 0,
            payload_id: 0,
            infantry_death: 1,
            due_tick: 0,
            from_id: 1,
            to_id: 2,
            from_x: 0,
            from_y: 0,
            from_air_height: 0,
            aim_x: 1,
            aim_y: 0,
            style: 0,
            flight: 0,
            anim: [0; 16],
            damage: 40,
            verses: [1000; 11],
            firer_side: SIDE_PLAYER,
            targets: TARGETS_ALL,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            slot: 0,
            collision: ImpactCollision::None,
            wall: true,
            wall_absolute: false,
            wood: false,
            shrapnel_count: 0,
            shrapnel_damage: 0,
            shrapnel_range_256: 0,
            shrapnel_speed_256: 0,
            shrapnel_targets: TARGETS_ALL,
            is_shrapnel: false,
            rad_level: 0,
            rad_radius_256: 0,
        };
        b.apply_terrain_damage(&flight, 1, 0);
        let pieces = b.field_bridge_pieces();
        let piece = pieces
            .iter()
            .find(|p| p.x == 1 && p.y == 0)
            .expect("bridge piece");
        assert!(piece.hp > 0, "first hit only halves — deck survives");
        assert_eq!(piece.hp, 50, "half of max_hp=100");
        b.apply_terrain_damage(&flight, 1, 0);
        assert!(
            b.field_bridge_pieces()
                .iter()
                .all(|p| !(p.x == 1 && p.y == 0 && p.hp > 0)),
            "second hit collapses via field state"
        );
    }

    /// Cross-tick: status DoT wound is cleared by advance_projectiles; campaign
    /// health promotes once via pre_clear; firer seat stays the living attacker.
    #[test]
    fn status_dot_cleared_by_advance_health_promotes_seat_kept() {
        use super::super::control::WarheadEffects;
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, unarmed()));
        assert!(b.configure(2, unarmed()));
        let ai_i = ai(&b, 1);
        let ti = ai(&b, 2);
        b.units[ti].hp = 100;
        let max = b.unit_max_hp(ti);
        // Real warhead apply path (poison overlay) — do not widen status_poison.
        let hit = b.warhead_hit(
            ai_i,
            ti,
            30,
            0,
            Some(WarheadEffects {
                poison: true,
                ..WarheadEffects::default()
            }),
        );
        assert!(hit.applied_special, "poison warhead must install DoT");
        // Mid-status: wound present with player seat before projectile clear.
        b.tick_status();
        let mid = b.combat_wounds();
        assert_eq!(mid.len(), 1);
        assert_eq!(mid[0].0, 2);
        assert_eq!(mid[0].3, 1);
        assert_eq!(mid[0].4, SIDE_PLAYER, "DoT keeps living firer seat");
        assert!(mid[0].5 > 0);
        let after_status = hp(&b, 2);
        assert!(after_status < 100);

        // Clear only — no second status tick — so health promotes exactly once.
        b.advance_projectiles();
        assert!(
            b.combat_wounds().is_empty(),
            "prior status wound must not survive advance_projectiles clear"
        );
        let ch = b.campaign_health_changes();
        assert_eq!(ch.len(), 1, "pre-clear DoT health once: {ch:?}");
        assert_eq!(ch[0], (2, 100.min(max), after_status.min(max), max, true));

        // Next advance with no pending: no replay.
        b.advance_projectiles();
        assert!(b.campaign_health_changes().is_empty());
    }

    /// Source-free (`firer_id == 0`) stays distinct from a living player-0 firer.
    #[test]
    fn source_free_and_player_zero_firer_seats_differ_by_id() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert_eq!(b.wound_firer_side(0), 0, "source-free seat");
        assert_eq!(b.wound_firer_side(1), SIDE_PLAYER, "living player-0 unit");
        assert!(b.power_damage(2, 5, 0, 0, true) > 0);
        let free = b
            .combat_wounds()
            .last()
            .copied()
            .expect("source-free wound");
        assert_eq!(free.3, 0);
        assert_eq!(free.4, 0);
        assert!(b.power_damage(2, 5, 1, SIDE_PLAYER, true) > 0);
        let sourced = b.combat_wounds().last().copied().expect("sourced wound");
        assert_eq!(sourced.3, 1, "player-0 keeps non-zero firer id");
        assert_eq!(sourced.4, SIDE_PLAYER);
        assert_ne!(
            free.3, sourced.3,
            "source-free and player-0 must not collapse"
        );
    }

    /// Two reveal passes over the same wound buffer stay idempotent (instant-after-reveal).
    #[test]
    fn damage_cues_record_each_hit_without_consuming_ai_wounds() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        let start = b.units()[1].hp;
        assert_eq!(b.power_damage(2, 0, 1, SIDE_PLAYER, true), 0);
        assert_eq!(b.power_damage(2, 3, 1, SIDE_PLAYER, true), 3);
        b.finish_wound_tick();
        assert_eq!(b.power_damage(2, 2, 0, SIDE_PLAYER, true), 2);
        let hits = b.damage_cues();
        assert_eq!(hits.len(), 2);
        assert_eq!(
            (hits[0].previous, hits[0].current, hits[0].sourced),
            (start, start - 3, true)
        );
        assert_eq!(
            (hits[1].previous, hits[1].current, hits[1].sourced),
            (start - 3, start - 5, false)
        );
        b.clear_damage_cues();
        assert_eq!(b.combat_wounds().len(), 2);
        b.begin_wound_tick();
        assert!(b.damage_cues().is_empty());
        assert_eq!(b.combat_wounds().len(), 1);
        b.power_damage(2, 1, 1, SIDE_PLAYER, true);
        b.finish_wound_tick();
        b.begin_wound_tick();
        assert!(b.damage_cues().is_empty());
    }

    #[test]
    fn combat_wound_reveal_passes_are_idempotent() {
        use super::super::abilities::UnitAbilityBind;
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                cloakable: true,
                ..UnitAbilityBind::default()
            },
        ));
        // Direct wound + dual reveal (mirrors delayed then instant passes).
        b.push_combat_wound(2, 1, SIDE_PLAYER, 7);
        b.abilities_on_combat_wounds();
        b.abilities_on_combat_wounds();
        assert_eq!(
            b.combat_wounds().len(),
            1,
            "reveal must not duplicate wounds"
        );
        assert_eq!(b.combat_wounds()[0].5, 7);
    }

    /// Instant fire with RadLevel impact → site at the aimed cell.
    #[test]
    fn spread_does_not_stop_at_eight_cells() {
        assert_eq!(spread_scan_radius(0), 0);
        assert_eq!(spread_scan_radius(10 * 256), 10);
        assert_eq!(spread_scan_radius(10 * 256 + 1), 11);
        assert_eq!(spread_scan_radius(u16::MAX), 256);
    }

    #[test]
    fn instant_hit_creates_rad_site_from_impact_profile() {
        use crate::combat::ImpactProfile;
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.configure(1, gunner(10, 5)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(1, Ballistics::default(), Ballistics::default()));
        assert!(b.configure_impact(
            1,
            0,
            ImpactProfile {
                rad_level: 120,
                rad_radius_256: 2 * 256,
                ..ImpactProfile::default()
            },
        ));
        assert_eq!(b.rad_site_level_at(3, 0), 0);
        b.attack(&[1], 2);
        b.tick();
        assert!(
            b.rad_site_level_at(3, 0) >= 120,
            "instant hit must seed rad site"
        );
        assert!(b.radiation_active());
    }

    /// Arc projectile: site appears on impact tick, not at fire time.
    #[test]
    fn ballistic_hit_creates_rad_site_on_detonation() {
        use crate::combat::ImpactProfile;
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            open_map(8, 1),
        );
        assert!(b.configure(1, gunner(10, 5)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                style: 1,
                speed_256: 64,
                edge_1000: 1000,
                ..Ballistics::default()
            },
            Ballistics::default(),
        ));
        assert!(b.configure_impact(
            1,
            0,
            ImpactProfile {
                rad_level: 90,
                rad_radius_256: 3 * 256,
                ..ImpactProfile::default()
            },
        ));
        b.attack(&[1], 2);
        b.tick();
        // Still in flight — no site yet.
        assert_eq!(b.rad_site_level_at(4, 0), 0, "site waits for detonation");
        for _ in 0..32 {
            b.tick();
            if b.rad_site_level_at(4, 0) >= 90 {
                break;
            }
        }
        assert!(
            b.rad_site_level_at(4, 0) >= 90,
            "arc detonation must create rad site at aim cell"
        );
    }

    /// The next hit renews the same epicenter with its remaining strength.
    #[test]
    fn rad_hit_same_cell_combines_remaining_level() {
        use crate::combat::ImpactProfile;
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.configure(1, gunner(5, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(1, Ballistics::default(), Ballistics::default()));
        assert!(b.configure_impact(
            1,
            0,
            ImpactProfile {
                rad_level: 50,
                rad_radius_256: 256,
                ..ImpactProfile::default()
            },
        ));
        let victim = ai(&b, 2);
        b.units[victim].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.rad_site_level_at(2, 0), 50);
        let shooter = ai(&b, 1);
        b.agents[shooter].cooldown = 0;
        b.tick();
        // One of the initial 50 lifetime ticks has elapsed.
        assert_eq!(b.rad_site_level_at(2, 0), 49 + 50);
        assert_eq!(b.rad_sites().len(), 1);
        assert_eq!(b.rad_sites()[0].created_at, b.tick_count());
        assert_eq!(b.rad_sites()[0].duration, 99);
    }

    /// Zero radius or zero level leaves the map clean.
    #[test]
    fn rad_hit_skipped_when_level_or_radius_zero() {
        use crate::combat::ImpactProfile;
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(10, 5)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(1, Ballistics::default(), Ballistics::default()));
        assert!(b.configure_impact(
            1,
            0,
            ImpactProfile {
                rad_level: 100,
                rad_radius_256: 0,
                ..ImpactProfile::default()
            },
        ));
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.rad_site_level_at(1, 0), 0);
        assert!(!b.radiation_active());
    }

    #[test]
    fn rad_beam_copies_from_fired_weapon_slot_independent_of_rad_level() {
        use crate::combat::ImpactProfile;
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            open_map(6, 1),
        );
        // Dual weapons: primary rad-beam, secondary plain (and AA flyer path below).
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 200,
                targets: TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 15,
                rof: 5,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(WeaponSpec {
                    targets: TARGETS_AIR,
                    range_256: 5 * 256,
                    damage: 12,
                    rof: 5,
                    verses: [1000; 11],
                }),
            },
        ));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        let primary = Ballistics {
            edge_1000: 1000,
            beam: Some([17, 190, 224]),
            ..Ballistics::default()
        };
        let secondary = Ballistics {
            edge_1000: 1000,
            beam: Some([9, 8, 7]),
            ..Ballistics::default()
        };
        assert!(b.configure_ballistics(1, primary, secondary));
        // No RadLevel site — beam must still appear.
        assert!(b.configure_impact(1, 0, ImpactProfile::default()));
        assert!(b.configure_impact(1, 1, ImpactProfile::default()));

        let shooter = ai(&b, 1);
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        let hp0 = hp(&b, 2);
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, shooter, ti));
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].beam, Some([17, 190, 224]));
        assert_eq!(b.shots()[0].slot, 0, "primary slot recorded");
        // Target east of firer → yaw32 east = 270° × 32 when unbound.
        assert_eq!(b.shots()[0].yaw32, 270 * 32);
        assert!(hp(&b, 2) < hp0, "ballistics damage still applies");
        assert_eq!(b.rad_site_level_at(2, 0), 0);

        // Unrelated (no beam) weapon slot leaves beam None.
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                edge_1000: 1000,
                beam: None,
                ..Ballistics::default()
            },
            secondary,
        ));
        b.agents[shooter].cooldown = 0;
        b.shot_buf.clear();
        let ti3 = ai(&b, 3);
        b.units[ti3].hp = 200;
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 3,
            x: 0,
            y: 0,
            tx: 4,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, shooter, ti3));
        assert_eq!(b.shots()[0].beam, None);

        // Secondary slot colour when AA engage picks secondary.
        let mut flyer = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(6, 1),
        );
        assert!(flyer.configure(
            1,
            UnitSpec {
                max_hp: 200,
                targets: TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 15,
                rof: 5,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(WeaponSpec {
                    targets: TARGETS_AIR,
                    range_256: 5 * 256,
                    damage: 12,
                    rof: 5,
                    verses: [1000; 11],
                }),
            },
        ));
        assert!(flyer.configure(2, unarmed()));
        assert!(flyer.configure_ballistics(1, primary, secondary));
        assert!(flyer.set_mobility(2, MOBILITY_FLY));
        let fi = flyer.index_of(2).unwrap();
        flyer.units[fi].hp = 200;
        let hp_f = hp(&flyer, 2);
        flyer.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(flyer.fire_shot(0, flyer.index_of(1).unwrap(), fi));
        assert_eq!(flyer.shots()[0].beam, Some([9, 8, 7]));
        assert_eq!(flyer.shots()[0].slot, 1, "secondary AA slot recorded");
        assert_eq!(flyer.shots()[0].yaw32, 270 * 32);
        assert!(hp(&flyer, 2) < hp_f);
    }

    #[test]
    fn fire_shot_records_turret_yaw_when_bound() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(20, 4)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                edge_1000: 1000,
                beam: Some([1, 2, 3]),
                ..Ballistics::default()
            },
            Ballistics::default(),
        ));
        assert!(b.configure_turret(1, 0, [false, false], [true, true]));
        assert!(b.seed_turret(1, 0)); // north
        let shooter = ai(&b, 1);
        let ti = ai(&b, 2);
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, shooter, ti));
        assert_eq!(
            b.shots()[0].yaw32,
            0,
            "bound turret north wins over aim delta"
        );
        assert_eq!(b.shots()[0].slot, 0);
        assert_eq!(b.shots()[0].beam, Some([1, 2, 3]));
    }
}
