//! Independent vehicle / building turret aim and fire gating for [`Battle`].
//! Parent owns `Agent::turret`, aims before `resolve_combat`, turns after, and
//! updates body yaw on cell steps. Callers bind via [`Battle::configure_turret`] /
//! [`Battle::seed_turret`]. Units with fixed weapons aim with the hull.
//!
//! Hull / body turn (`Agent::body`) covers scripted ForceFacing plus ground-drive
//! and non-turret attack facing. Drive holds the cell step until the hull faces
//! the next waypoint (DriveLocomotor TurnTask); attack without a turret gates
//! fire on hull aim. Barrel facing is never force-synced when the hull turns.

use super::{Battle, KIND_BASE, Order};

/// Full circle in 1/32-degree units (360° × 32).
pub(super) const YAW_CIRCLE: u16 = 11_520;
/// Ordinary mobile aim gate: strictly less than 11.25°.
const GATE_NORMAL: u16 = 360;
/// Guided mobile aim gate: strictly less than 45°.
const GATE_GUIDED: u16 = 1_440;
/// Degrees → yaw32.
const YAW_PER_DEG: u16 = 32;
/// Octant → degrees (and yaw32 via `× YAW_PER_DEG`).
const DEG_PER_OCTANT: u16 = 45;

/// Live turret state for one agent. Absent ⇒ no facing gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Turret {
    /// First installation. Rebinding weapons does not restart the mount.
    installed_at: u32,
    /// Visual assembly selected for the active weapon. Its bearing is
    /// independent of the chassis and survives a passenger change.
    pub model: u16,
    /// Hull facing; only advances on displacement (or seed).
    pub body_yaw32: u16,
    /// Current barrel / turret facing.
    pub yaw32: u16,
    /// Aim target for this tick (body when idle / no valid foe).
    pub desired_yaw32: u16,
    /// Max turn per tick in yaw32; `0` snaps instantly after the fire check.
    pub step32: u16,
    /// Per weapon slot: projectile ROT ≠ 0 ⇒ guided gate.
    pub guided: [bool; 2],
    /// Per weapon slot: omni-fire skips the aim gate.
    pub omni: [bool; 2],
    travel: DriveTurn,
    mount_heading: u16,
    /// None skips motion reporting entirely for mounts without a listener.
    reported_turn: Option<bool>,
    aim: Option<VehicleAim>,
    guard_delay: u16,
    last_fire: u32,
}

/// A vehicle aiming at a contact commits to a turn before tracking a new
/// bearing, even while the hull is travelling. Navigation alone has no lock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct VehicleAim {
    destination: u16,
    sight: Option<u16>,
    rotating: bool,
}

impl Turret {
    /// Sample the travel timer before this step can replace the aim point.
    /// Only the untimed vehicle path uses the remaining angular error.
    pub(super) fn motion_edge(&mut self, stationary: bool) -> Option<bool> {
        let prior = self.reported_turn.as_mut()?;
        let moving = self.travel.remaining != 0
            || (!stationary
                && self.aim.is_none()
                && self.step32 != 0
                && self.yaw32 != self.desired_yaw32);
        if *prior == moving {
            return None;
        }
        *prior = moving;
        Some(moving)
    }

    /// A mount changes direction from its current sample. Rounding to the
    /// display angle first can turn a seven-step arc into an eight-step arc.
    fn track_mount(&mut self, heading: u16) {
        if heading == self.mount_heading {
            return;
        }
        let from = self.travel.sample(self.mount_heading);
        self.travel = DriveTurn::begin(from, heading, self.step32);
        self.mount_heading = heading;
        self.desired_yaw32 = DriveTurn::yaw_from_raw(heading);
        if self.travel.remaining == 0 {
            self.yaw32 = self.desired_yaw32;
        }
    }

    fn track_contact(&mut self, sight: Option<u16>) {
        if let Some(aim) = &mut self.aim {
            aim.sight = sight;
        } else {
            self.travel = DriveTurn::default();
            self.aim = Some(VehicleAim {
                destination: DriveTurn::heading(self.yaw32),
                sight,
                rotating: false,
            });
        }
    }

    fn advance_contact(&mut self, tick: u32, idle: bool) {
        let Some(aim) = &mut self.aim else { return };
        let returning = idle
            && self.travel.remaining == 0
            && tick.saturating_sub(self.last_fire) >= u32::from(self.guard_delay) + 5;
        let next = if returning {
            Some(DriveTurn::heading(self.body_yaw32))
        } else if !idle && !aim.rotating {
            aim.sight
        } else {
            None
        };
        if let Some(raw) = next.filter(|&raw| raw != aim.destination) {
            let from = self.travel.sample(aim.destination);
            self.travel = DriveTurn::begin(from, raw, self.step32);
            aim.destination = raw;
        }
        // The fire check precedes rotation. It reads the latch recorded at
        // the previous check, even when the displayed pose has just arrived.
        // The idle return is requested after that latch has been sampled.
        aim.rotating = !returning && self.travel.remaining != 0;
        self.travel.advance();
        self.desired_yaw32 = DriveTurn::yaw_from_raw(aim.destination);
        self.yaw32 = DriveTurn::yaw_from_raw(self.travel.sample(aim.destination));
    }
}

/// A drive turn samples a fixed arc at integer ticks. Keeping the quotient
/// and the time left avoids accumulating rounding errors in display angles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct DriveTurn {
    delta_per_tick: i16,
    remaining: u16,
}

impl DriveTurn {
    // The movement circle runs clockwise. Display yaw runs counterclockwise.
    pub(super) fn heading(yaw32: u16) -> u16 {
        (((u32::from(yaw32) * 256 + 22) / 45) as u16).wrapping_neg()
    }

    pub(super) fn begin(from: u16, to: u16, step32: u16) -> Self {
        // The signed half turn takes the negative arc on the movement circle.
        let diff = to.wrapping_sub(from) as i16;
        let rate = ((u32::from(step32.min(127 * 45)) * 256 + 22) / 45) as u16;
        let remaining = diff.unsigned_abs().checked_div(rate).unwrap_or(0);
        let delta_per_tick = i32::from(diff)
            .checked_div(i32::from(remaining))
            .unwrap_or(0) as i16;
        Self {
            delta_per_tick,
            remaining,
        }
    }

    /// A barrel slewing toward a movement destination breaks an exact
    /// half-turn tie clockwise. The independently steered hull turns left.
    fn barrel(from: u16, to: u16, step32: u16) -> Self {
        let mut arc = Self::begin(from, to, step32);
        if to.wrapping_sub(from) == 32768 {
            arc.delta_per_tick = arc.delta_per_tick.wrapping_neg();
        }
        arc
    }

    pub(super) fn advance(&mut self) {
        self.remaining = self.remaining.saturating_sub(1);
    }

    pub(super) fn sample(self, to: u16) -> u16 {
        to.wrapping_sub((self.delta_per_tick as u16).wrapping_mul(self.remaining))
    }

    fn yaw(self, desired: u16) -> u16 {
        Self::yaw_from_raw(self.sample(Self::heading(desired)))
    }

    pub(super) fn yaw_from_raw(raw: u16) -> u16 {
        (((u32::from(raw.wrapping_neg()) * 45 + 128) / 256) % u32::from(YAW_CIRCLE)) as u16
    }
}

/// Hull facing / scripted body turn. Absent ⇒ no body-turn binding (turret hull
/// may still track displacement via [`Turret::body_yaw32`] alone).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct BodyTurn {
    pub yaw32: u16,
    pub desired_yaw32: u16,
    /// Max turn per tick in yaw32 (`ROT × 45`); `0` snaps immediately.
    pub step32: u16,
    /// Active script turn (TurnTask analogue).
    pub turning: bool,
    /// Script actually changed facing; cleared on move / morph / appear.
    pub scripted: bool,
    /// A standing aim or landing pose holds until the next stride or scripted turn.
    aimed: bool,
    drive: DriveTurn,
}

impl BodyTurn {
    /// An in-place drive pivot retains its destination even while the track
    /// is stopped. Scripted turns and idle weapon aiming have no drive arc.
    pub(super) fn drive_heading(self) -> Option<u16> {
        (self.drive.remaining != 0)
            .then(|| self.drive.sample(DriveTurn::heading(self.desired_yaw32)))
    }
}

/// Stop an in-progress scripted body turn without clearing yaw / scripted overlay.
/// Order loops pass only the agent `body` field (no full `&mut Battle`).
#[inline]
pub(super) fn cancel_body_turning(slot: &mut Option<BodyTurn>) {
    if let Some(body) = slot.as_mut() {
        body.turning = false;
        body.drive = DriveTurn::default();
    }
}

impl Battle {
    /// Bind independent turret turn / gate flags on a living unit.
    /// Does not change HP, weapons, or `Unit` / `UnitSpec`. Default facing is north (0)
    /// until [`Battle::seed_turret`] or a move updates the hull. When a body-turn
    /// binding already recorded a hull yaw, that value seeds the new turret hull
    /// instead of unconditionally forcing north.
    pub fn configure_turret(
        &mut self,
        id: u32,
        step32: u16,
        guided: [bool; 2],
        omni: [bool; 2],
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        match self.agents[i].turret.as_mut() {
            Some(tur) => {
                tur.step32 = step32;
                tur.guided = guided;
                tur.omni = omni;
            }
            None => {
                let hull = self.agents[i].body.map(|b| b.yaw32).unwrap_or(0);
                self.agents[i].turret = Some(Turret {
                    installed_at: self.tick,
                    model: 0,
                    body_yaw32: hull,
                    yaw32: hull,
                    desired_yaw32: hull,
                    step32,
                    guided,
                    omni,
                    travel: DriveTurn::default(),
                    mount_heading: DriveTurn::heading(hull),
                    reported_turn: None,
                    aim: None,
                    guard_delay: 36,
                    last_fire: 0,
                });
            }
        }
        self.agents[i].refresh_gunner_aim();
        true
    }

    /// Subscribe once. Rebinding a weapon while turning preserves the current edge.
    pub fn track_turret_motion(&mut self, id: u32) {
        if let Some(i) = self.index_of(id)
            && let Some(turret) = &mut self.agents[i].turret
        {
            turret.reported_turn.get_or_insert(false);
        }
    }

    /// The post-fire hold shares the guard-area targeting delay.
    pub fn configure_turret_dwell(&mut self, id: u32, guard_area_targeting_delay: u16) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        let Some(tur) = &mut self.agents[ui].turret else {
            return false;
        };
        tur.guard_delay = guard_area_targeting_delay;
        true
    }

    pub(super) fn note_turret_fire(&mut self, ui: usize) {
        if let Some(tur) = &mut self.agents[ui].turret {
            tur.last_fire = self.tick;
        }
        if self.timed_mount(ui) {
            self.agents[ui].scan.fire_at = self.tick.saturating_add(1);
        }
    }

    fn timed_mount(&self, ui: usize) -> bool {
        let agent = &self.agents[ui];
        self.units[ui].kind == KIND_BASE
            && self.guard_aa_ticks.is_some()
            && (agent.turret.is_some()
                || agent
                    .quarters
                    .as_ref()
                    .is_some_and(|q| q.can_fire && q.firing_count != 0))
    }

    fn waiting_for_mount_visit(&self, ui: usize, target: u32) -> bool {
        let scan = &self.agents[ui].scan;
        scan.firing_at_id == target && self.tick < scan.fire_at
    }

    /// The attack mission samples aim and readiness together. Rotation still
    /// advances every step. A successful discharge shortens the next visit.
    pub(super) fn visit_mount(&mut self, ui: usize, target: u32) -> bool {
        if !self.timed_mount(ui) {
            return true;
        }
        if self.waiting_for_mount_visit(ui, target) {
            return false;
        }
        let scan = &mut self.agents[ui].scan;
        scan.firing_at_id = target;
        scan.fire_at = self.tick.saturating_add(2);
        true
    }

    /// Bind hull turn rate on a living unit. Preserves any prior yaw; does not
    /// force north or sync the barrel. `step32` is already-converted `ROT × 45`.
    pub fn configure_body_turn(&mut self, id: u32, step32: u16) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        match self.agents[i].body.as_mut() {
            Some(body) => {
                body.step32 = step32;
            }
            None => {
                let yaw = self.agents[i].turret.map(|t| t.body_yaw32).unwrap_or(0);
                self.agents[i].body = Some(BodyTurn {
                    yaw32: yaw,
                    desired_yaw32: yaw,
                    step32,
                    turning: false,
                    scripted: false,
                    aimed: false,
                    drive: DriveTurn::default(),
                });
            }
        }
        true
    }

    /// The apron faces west. A vehicle delivered on nearby ground faces southwest.
    pub fn orient_free_vehicle(&mut self, id: u32, on_apron: bool) {
        const WEST: u8 = 192;
        const SOUTHWEST: u8 = 160;
        let Some(i) = self.index_of(id) else { return };
        let heading = if on_apron { WEST } else { SOUTHWEST };
        self.set_rolling_heading(i, yaw32_from_raw_facing(heading));
        self.place_turret(id, heading);
    }

    /// Start a throttle-controlled ground drive at the reinforcement heading.
    /// The rolling track and its mounted weapon share the initial bearing.
    pub fn orient_rolling_arrival(&mut self, id: u32, heading: u8) {
        let Some(i) = self.index_of(id) else { return };
        if !self.is_ground_drive(i) || !self.is_ship_drive(i) || self.units[i].hp <= 0 {
            return;
        }
        self.set_rolling_heading(i, yaw32_from_raw_facing(heading));
        self.place_turret(id, heading);
    }

    /// Tick-0 only: set hull yaw from map facing byte `0..=255`.
    /// Raw is a 256-step clockwise circle (0N/64E/128S/192W); sim yaw32 is CCW, so
    /// `yaw32 = wrapping_neg(raw) × 45`. Does not move the barrel. Requires a prior
    /// [`Battle::configure_body_turn`].
    pub fn seed_body_yaw(&mut self, id: u32, raw: u8) -> bool {
        if self.tick != 0 {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let yaw = yaw32_from_raw_facing(raw);
        if self.airfield.seed_yaw(id, yaw) {
            return true;
        }
        {
            let Some(body) = self.agents[i].body.as_mut() else {
                return false;
            };
            body.yaw32 = yaw;
            body.desired_yaw32 = yaw;
            body.turning = false;
            body.drive = DriveTurn::default();
            body.scripted = false;
        }
        if let Some(tur) = self.agents[i].turret.as_mut() {
            tur.body_yaw32 = yaw;
        }
        true
    }

    /// Initial pose at a door, in either campaign or skirmish. A completed step
    /// returns control to the walking animation, as for a scripted facing.
    pub fn face_exiting_infantry(&mut self, id: u32, dx: i32, dy: i32) {
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].kind != super::KIND_INFANTRY || self.units[i].hp <= 0 || (dx, dy) == (0, 0)
        {
            return;
        }
        let yaw = yaw32_from_delta(dx, dy);
        if let Some(body) = self.agents[i].body.as_mut() {
            body.yaw32 = yaw;
            body.desired_yaw32 = yaw;
            body.turning = false;
            body.drive = DriveTurn::default();
            body.scripted = true;
            self.sync_turret_hull(i, yaw);
        }
    }

    /// Explicit hull facing for presentation until movement takes over.
    pub fn scripted_body_yaw32(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        let body = self.agents.get(i)?.body?;
        if body.scripted {
            Some(body.yaw32)
        } else {
            None
        }
    }

    /// Walkers normally face their displacement. A flight infantryman can
    /// already be tracking a target on the ground and keeps that facing
    /// between the last firing cel and the beginning of lift.
    pub fn infantry_body_yaw32(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        let a = &self.agents[i];
        if self.units[i].kind != super::KIND_INFANTRY {
            return None;
        }
        if a.motion.jet != 0
            && (a.motion.air_height != 0
                || matches!(a.order, Order::Guard { .. } | Order::Attack { .. }))
        {
            return self.body_yaw32(id);
        }
        a.body
            .filter(|body| body.scripted || body.aimed)
            .map(|body| body.yaw32)
    }

    /// True when the unit has no active scripted body turn (missing / idle).
    pub fn body_turn_idle(&self, id: u32) -> bool {
        match self.index_of(id).and_then(|i| self.agents.get(i)?.body) {
            Some(body) => !body.turning,
            None => true,
        }
    }

    /// Campaign ForceFacing: map octant (low 3 bits, clockwise) → sim yaw32
    /// (counter-clockwise, 0 north). `step32 == 0` snaps; positive steps use
    /// [`turn_toward`]. Does not force-sync the barrel.
    pub fn script_force_facing(&mut self, side: u8, ids: &[u32], facing: i32) {
        if !self.campaign || self.winner.is_some() {
            return;
        }
        self.turn_hulls(side, ids, facing);
    }

    /// A vehicle at a berth still turns with its drive. Repeated enter
    /// visits must not restart the same timed turn.
    pub fn face_worker(&mut self, side: u8, id: u32, facing: i32) {
        if self.winner.is_some() {
            return;
        }
        let Some(i) = self.index_of(id) else { return };
        if !self.agents[i].worker || self.units[i].side != side || self.units[i].hp <= 0 {
            return;
        }
        let Some(body) = self.agents[i].body else {
            return;
        };
        if !self.is_ground_drive(i) {
            self.turn_hulls(side, &[id], facing);
            return;
        }
        let desired = yaw32_from_facing_octant(facing);
        if body.drive.remaining != 0 && body.desired_yaw32 == desired {
            return;
        }
        self.begin_drive_turn(i, desired, false);
    }

    fn turn_hulls(&mut self, side: u8, ids: &[u32], facing: i32) {
        let desired = yaw32_from_facing_octant(facing);
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.units[i].side != side || self.units[i].hp <= 0 {
                continue;
            }
            if self.agents[i].body.is_none() {
                let yaw = self.agents[i].turret.map(|t| t.body_yaw32).unwrap_or(0);
                self.agents[i].body = Some(BodyTurn {
                    yaw32: yaw,
                    desired_yaw32: yaw,
                    step32: 0,
                    turning: false,
                    scripted: false,
                    aimed: false,
                    drive: DriveTurn::default(),
                });
            }
            let (step32, yaw_now) = match self.agents[i].body {
                Some(b) => (b.step32, b.yaw32),
                None => continue,
            };
            let mut sync_hull = None;
            if let Some(body) = self.agents[i].body.as_mut() {
                body.drive = DriveTurn::default();
                body.desired_yaw32 = desired;
                if step32 == 0 {
                    if yaw_now != desired {
                        body.yaw32 = desired;
                        body.scripted = true;
                        sync_hull = Some(desired);
                    }
                    body.turning = false;
                } else if yaw_now == desired {
                    // Already facing: TurnTask completes on the first check.
                    body.turning = false;
                } else {
                    body.turning = true;
                    body.scripted = true;
                }
            }
            if let Some(yaw) = sync_hull {
                self.sync_turret_hull(i, yaw);
            }
        }
    }

    /// Tick-0 only: set hull and turret from map facing byte `0..=255`.
    /// That byte is a 256-step clockwise circle (not degrees, not octants); sim yaw32
    /// is CCW so `yaw32 = wrapping_neg(raw) × 45` (0N/64E/128S/192W).
    /// Requires a prior [`Battle::configure_turret`].
    pub fn seed_turret(&mut self, id: u32, raw: u8) -> bool {
        if self.tick != 0 {
            return false;
        }
        self.place_turret(id, raw)
    }

    fn place_turret(&mut self, id: u32, raw: u8) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let Some(tur) = self.agents[i].turret.as_mut() else {
            return false;
        };
        let yaw = yaw32_from_raw_facing(raw);
        tur.body_yaw32 = yaw;
        tur.yaw32 = yaw;
        tur.desired_yaw32 = yaw;
        tur.travel = DriveTurn::default();
        tur.mount_heading = DriveTurn::heading(yaw);
        tur.aim = None;
        true
    }

    /// Absolute turret facing in yaw32 (`0` north; west/south/east = `90°/180°/270° × 32`).
    pub fn turret_yaw32(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        self.agents.get(i)?.turret.map(|t| t.yaw32)
    }

    /// One snapshot for rendering a vehicle turret independently of its hull.
    pub fn vehicle_mount(&self, id: u32) -> Option<(u16, u16)> {
        let turret = self.agents.get(self.index_of(id)?)?.turret?;
        Some((turret.yaw32, turret.model))
    }

    /// Yaw and elapsed simulation steps since the mount was installed.
    pub fn turret_pose(&self, id: u32) -> Option<(u16, u32)> {
        let i = self.index_of(id)?;
        let turret = self.agents.get(i)?.turret?;
        let age = self
            .rotary_frame_at(i)
            .unwrap_or_else(|| self.tick.saturating_sub(turret.installed_at));
        Some((turret.yaw32, age))
    }

    /// Absolute hull facing in yaw32 when a body-turn binding is present.
    pub fn body_yaw32(&self, id: u32) -> Option<u16> {
        self.body_yaw_at(self.index_of(id)?)
    }

    /// A stationary pivot is visited at the start of a turn and painted
    /// at its end. Sample the arc without consuming the next movement visit.
    /// A rolling bend already advances with the stride.
    pub fn render_body_yaw32(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        let agent = &self.agents[i];
        if let Some(body) = agent.body
            && body.turning
            && body.drive.remaining != 0
            && !body.scripted
            && agent.move_cooldown == 0
            && self.is_ground_drive(i)
        {
            let mut arc = body.drive;
            arc.advance();
            return Some(arc.yaw(body.desired_yaw32));
        }
        self.body_yaw_at(i)
    }

    fn body_yaw_at(&self, i: usize) -> Option<u16> {
        let agent = &self.agents[i];
        if agent.mobility == super::MOBILITY_FLY {
            if let Some(yaw) = self.airfield.yaw(self.units[i].id) {
                return Some(yaw);
            }
        }
        if self.units[i].kind == super::KIND_INFANTRY
            && agent.motion.jet != 0
            && !agent.body.is_some_and(|b| b.scripted && b.turning)
        {
            // A hovering gunner can strafe sideways. Sample the target from
            // the current position without steering the flight or fire gate.
            let contact = match agent.order {
                Order::Attack { target } | Order::Guard { target } => Some(target),
                _ => self.arrival_fire_target(i),
            };
            if let Some(target) = contact
                && self.units[i].hp > 0
                && let Some(ti) = self.index_of(target)
                && self.units[ti].hp > 0
            {
                let offset = self.jumpjet_samples(i).map_or((0, 0), |pair| pair[0]);
                if let Some(raw) = self.target_bearing_from(i, ti, offset) {
                    return Some(DriveTurn::yaw_from_raw(raw));
                }
            }
            if agent.motion.air_height != 0
                && let Some(heading) = agent.motion.jet_leg.station_heading()
            {
                return Some(heading.yaw());
            }
        }
        agent.body.map(|b| b.yaw32)
    }

    /// Keep a physical turn when replacing the destination. A scripted
    /// facing or standing attack aim yields to a new movement order.
    pub(super) fn accept_move_facing(&mut self, ui: usize) {
        if matches!(self.agents[ui].order, Order::Unfold { .. }) {
            cancel_body_turning(&mut self.agents[ui].body);
        }
        if let Some(body) = self.agents[ui].body.as_mut() {
            if body.drive.remaining == 0 {
                body.turning = false;
                body.scripted = false;
            }
        }
    }

    /// Advance once before choosing the next cell. No new path search or
    /// change of turn destination is needed while the chassis is turning.
    pub(super) fn waiting_for_drive_turn(&mut self, ui: usize) -> bool {
        let Some(body) = self.agents[ui].body.as_mut() else {
            return false;
        };
        if body.drive.remaining == 0 {
            return false;
        }
        body.drive.remaining -= 1;
        body.yaw32 = body.drive.yaw(body.desired_yaw32);
        body.turning = body.drive.remaining != 0;
        let (yaw, pending) = (body.yaw32, body.turning);
        self.sync_turret_hull(ui, yaw);
        pending
    }

    fn begin_drive_turn(&mut self, ui: usize, desired: u16, rolling: bool) {
        let Some(body) = self.agents[ui].body.as_mut() else {
            return;
        };
        body.drive = DriveTurn::begin(
            DriveTurn::heading(body.yaw32),
            DriveTurn::heading(desired),
            body.step32,
        );
        // On a track boundary this tick already covers the terminal sample.
        // From rest the first sample is at elapsed time zero.
        if rolling {
            body.drive.advance();
        }
        body.desired_yaw32 = desired;
        body.yaw32 = body.drive.yaw(desired);
        body.turning = body.drive.remaining != 0;
        body.scripted = false;
        let yaw = body.yaw32;
        self.sync_turret_hull(ui, yaw);
    }

    /// Turn a parked hull with its own turn rate. Returns at once.
    pub(super) fn turn_parked_hull(&mut self, ui: usize, yaw: u16) {
        if self.is_ground_drive(ui) {
            if self.agents[ui].body.is_some_and(|body| body.yaw32 != yaw) {
                self.begin_drive_turn(ui, yaw, false);
            }
            return;
        }
        let Some(body) = self.agents[ui].body.as_mut() else {
            return;
        };
        if body.step32 == 0 {
            self.set_rolling_heading(ui, yaw);
            return;
        }
        body.desired_yaw32 = yaw;
        body.turning = body.yaw32 != yaw;
        body.scripted |= body.turning;
    }

    /// The destination structure supplies the required hull orientation.
    /// Use the same signed arc and whole-tick timing as a stationary pivot.
    pub(super) fn face_for_unfold(&mut self, ui: usize, facing: u8) -> bool {
        let desired = yaw32_from_facing_octant(i32::from(facing));
        let Some(body) = self.agents[ui].body else {
            return true;
        };
        if body.drive.remaining == 0 && body.yaw32 != desired {
            self.begin_drive_turn(ui, desired, false);
        }
        self.agents[ui]
            .body
            .is_some_and(|b| b.yaw32 == desired && !b.turning)
    }

    /// A fresh drive turn uses this tick for facing, even for a sub-tick
    /// angle. The first aligned check can then admit the vehicle.
    pub(super) fn prepare_drive_step(&mut self, ui: usize, dx: i32, dy: i32) -> bool {
        // A fixed ground track already paid for its terminal point. A
        // stationary pivot starts at elapsed zero, just as it does at rest.
        let rolling = self.agents[ui].motion.pace > 0 && !self.fixed_ground_drive(ui);
        if !self.drive_facing_blocks(ui, dx, dy) {
            return true;
        }
        let (step32, scripted_turn) = match self.agents[ui].body {
            Some(b) => (b.step32, b.scripted && b.turning),
            None => return true,
        };
        // ForceFacing owns desired — hold the step, do not retarget the hull.
        if scripted_turn {
            return false;
        }
        let desired = yaw32_from_delta(dx, dy);
        if self.is_ground_drive(ui) || self.is_ship_drive(ui) {
            self.begin_drive_turn(ui, desired, rolling);
            return false;
        }
        if step32 == 0 {
            if let Some(body) = self.agents[ui].body.as_mut() {
                body.yaw32 = desired;
                body.desired_yaw32 = desired;
                body.turning = false;
            }
            self.sync_turret_hull(ui, desired);
            return true;
        }
        if let Some(body) = self.agents[ui].body.as_mut() {
            body.desired_yaw32 = desired;
            body.turning = true;
        }
        false
    }

    /// Set desired facing from Attack/Guard target, or return to hull when idle / invalid.
    fn turret_target_delta(&self, ui: usize, ti: usize) -> (i32, i32) {
        let from = &self.units[ui];
        let to = &self.units[ti];
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        if from.kind != KIND_BASE {
            return (dx, dy);
        }
        // Work in half cells so even foundations retain their true center.
        let (w, h) = self.footprint(from.id).map_or((1, 1), |f| (f.w, f.h));
        let (tw, th) = if to.kind == KIND_BASE {
            self.footprint(to.id).map_or((1, 1), |f| (f.w, f.h))
        } else {
            (1, 1)
        };
        (2 * dx + tw - w, 2 * dy + th - h)
    }

    fn building_aim(&self, ui: usize, ti: usize) -> Option<u16> {
        let center = self.turret_target_delta(ui, ti);
        let offset = self
            .drive_offsets_256(self.units[ti].id)
            .map_or((0, 0), |samples| samples[0]);
        // Both sockets share the same fixed pivot, even for towers whose
        // primary or secondary slot is empty.
        let slots = &self.agents[ui].ballistics;
        let mount = if slots[0].mount.building {
            slots[0].mount
        } else {
            slots[1].mount
        };
        stationary_bearing(center, offset, mount.aim_offset())
    }

    /// A rolling hull may already have reserved the next cell. Use the
    /// physical firing position and keep the full angle through the slew.
    fn vehicle_bearing(&self, ui: usize, tx: i32, ty: i32) -> Option<u16> {
        let [x, y, _] = self.surface_position_at(ui).0;
        let (dx, dy) = (i64::from(tx) - i64::from(x), i64::from(ty) - i64::from(y));
        (dx != 0 || dy != 0).then(|| super::projectiles::mount_bearing(-dy, dx) as u16)
    }

    fn contact_bearing(&self, ui: usize, ti: usize) -> Option<u16> {
        let [mut x, mut y, _] = self.fire_target_position(ui, ti);
        if self.units[ti].kind == KIND_BASE
            && let Some(f) = self.footprint(self.units[ti].id)
        {
            x += (f.w - 1) * 128;
            y += (f.h - 1) * 128;
        }
        self.vehicle_bearing(ui, x, y)
    }

    fn target_bearing_from(&self, ui: usize, ti: usize, offset: (i16, i16)) -> Option<u16> {
        let from = self.units[ui];
        let to = self.units[ti];
        let (ox, oy) = if to.kind == KIND_BASE {
            self.footprint(to.id).map_or((0, 0), |f| {
                ((i64::from(f.w) - 1) * 128, (i64::from(f.h) - 1) * 128)
            })
        } else {
            self.drive_offsets_256(to.id).map_or((0, 0), |samples| {
                (i64::from(samples[0].0), i64::from(samples[0].1))
            })
        };
        let dx = i64::from(to.x - from.x) * 256 + ox - i64::from(offset.0);
        let dy = i64::from(to.y - from.y) * 256 + oy - i64::from(offset.1);
        (dx != 0 || dy != 0).then(|| super::projectiles::mount_bearing(-dy, dx) as u16)
    }

    /// Runs once per tick before combat so the fire gate sees pre-turn facing.
    /// Hull-only (no turret) units in range also start a body turn toward the target.
    pub(super) fn aim_turrets(&mut self) {
        self.aim_weapons_in(0..self.units.len());
    }

    pub(super) fn aim_weapons_in(&mut self, actors: core::ops::Range<usize>) {
        for ui in actors {
            if self.units[ui].hp <= 0 || self.agents[ui].scan.visited_release {
                continue;
            }
            if let Some(turret) = self.agents[ui].turret {
                let drive = self.is_ground_drive(ui);
                let parked = drive
                    && self.agents[ui].move_cooldown == 0
                    && !matches!(self.agents[ui].order, Order::Move { .. });
                // A stationary mount keeps its last aim when the order ends.
                // Only mobile turrets have a chassis to realign to.
                let rest = if self.units[ui].kind == KIND_BASE {
                    None
                } else {
                    Some(turret.body_yaw32)
                };
                let next = match self.weapon_order(ui) {
                    Order::Attack { target }
                    | Order::Guard { target }
                    | Order::Repair { target } => match self.index_of(target) {
                        Some(ti)
                            if self.units[ti].hp > 0
                                && if self.mending(ui) {
                                    self.repair_weapon(ui, ti).is_some()
                                } else {
                                    self.combat_may_target(ui, ti) || self.directed_fire(ui, ti)
                                } =>
                        {
                            if self.units[ui].kind == KIND_BASE {
                                if (!self.timed_mount(ui)
                                    || !self.waiting_for_mount_visit(ui, target))
                                    && let Some(raw) = self.building_aim(ui, ti)
                                    && let Some(tur) = &mut self.agents[ui].turret
                                {
                                    tur.track_mount(raw);
                                }
                                continue;
                            } else if drive {
                                let omni = turret.omni;
                                let free = omni.contains(&true)
                                    && self
                                        .tracked_weapon(ui, ti)
                                        .is_some_and(|(slot, _)| omni[usize::from(slot.min(1))]);
                                let sight = if free {
                                    None
                                } else {
                                    self.contact_bearing(ui, ti)
                                };
                                if let Some(tur) = &mut self.agents[ui].turret {
                                    tur.track_contact(sight);
                                }
                                continue;
                            } else {
                                let (dx, dy) = self.turret_target_delta(ui, ti);
                                (dx != 0 || dy != 0).then(|| yaw32_from_delta(dx, dy))
                            }
                        }
                        _ => rest,
                    },
                    Order::AttackGround { x, y, .. } => {
                        let u = self.units[ui];
                        let (dx, dy) = (x - u.x, y - u.y);
                        if u.kind == KIND_BASE {
                            let (w, h) = self.footprint(u.id).map_or((1, 1), |f| (f.w, f.h));
                            let slots = &self.agents[ui].ballistics;
                            let mount = if slots[0].mount.building {
                                slots[0].mount
                            } else {
                                slots[1].mount
                            };
                            let center = (2 * dx + 1 - w, 2 * dy + 1 - h);
                            if let Some(raw) =
                                stationary_bearing(center, (0, 0), mount.aim_offset())
                                && let Some(tur) = &mut self.agents[ui].turret
                            {
                                tur.track_mount(raw);
                            }
                            continue;
                        }
                        if drive {
                            let sight = self
                                .ground_weapon(ui, x, y)
                                .filter(|(slot, _)| !turret.omni[usize::from(*slot)])
                                .and_then(|_| self.vehicle_bearing(ui, x * 256, y * 256));
                            if let Some(tur) = &mut self.agents[ui].turret {
                                tur.track_contact(sight);
                            }
                            continue;
                        }
                        (dx != 0 || dy != 0).then(|| yaw32_from_delta(dx, dy))
                    }
                    Order::Move { x, y } if drive => {
                        // The turret follows a new move target immediately, even
                        // while the chassis must finish the committed track.
                        let unit = &self.units[ui];
                        let delta = (x - unit.x, y - unit.y);
                        if delta == (0, 0) {
                            rest
                        } else {
                            Some(yaw32_from_delta(delta.0, delta.1))
                        }
                    }
                    Order::Idle | Order::AreaUnload | Order::Move { .. } | Order::Unfold { .. } => {
                        rest
                    }
                };
                if let (Some(yaw), Some(tur)) = (next, self.agents[ui].turret.as_mut()) {
                    if tur.aim.is_some() {
                        if parked {
                            tur.track_contact(None);
                            continue;
                        }
                        tur.aim = None;
                        tur.travel = DriveTurn::default();
                    }
                    if tur.desired_yaw32 != yaw {
                        tur.travel = DriveTurn::default();
                        tur.desired_yaw32 = yaw;
                    }
                }
                continue;
            }
            // No turret: hull faces the target only while standing in weapon range
            // (chase / drive still own waypoint facing via prepare_drive_step).
            // Scripted ForceFacing TurnTask owns desired yaw until it completes —
            // do not hijack across north / half-circle with attack aim.
            let Some(body) = self.agents[ui].body else {
                continue;
            };
            // A fixed naval mount follows a moving contact during an in-place
            // turn. An active crossing or script still owns the hull.
            let vessel =
                self.agents[ui].mobility == super::MOBILITY_WATER && self.is_ship_drive(ui);
            if (body.scripted && body.turning)
                || (!vessel && body.drive.remaining != 0)
                || (vessel && self.agents[ui].motion.sail.underway())
            {
                continue;
            }
            let arrival = self.arrival_fire_target(ui);
            let (x, y, target_index) =
                if let Order::AttackGround { x, y, .. } = self.agents[ui].order {
                    if !self.in_ground_range(ui, x, y)
                        || self.ground_weapon(ui, x, y).is_some_and(|(slot, _)| {
                            self.agents[ui].ballistics[usize::from(slot)].omni_fire
                        })
                    {
                        continue;
                    }
                    (x, y, None)
                } else {
                    let target = match self.agents[ui].order {
                        Order::Attack { target }
                        | Order::Guard { target }
                        | Order::Repair { target } => target,
                        Order::Move { .. } => {
                            let Some(id) = arrival else { continue };
                            id
                        }
                        _ => continue,
                    };
                    let Some(ti) = self.index_of(target) else {
                        continue;
                    };
                    if self.hull_free_fire(ui, ti) {
                        continue;
                    }
                    let contact = matches!(self.agents[ui].order, Order::Attack { .. })
                        && self.charge_weapon_vs(ui, ti);
                    if self.units[ti].hp <= 0
                        || (!contact
                            && !self.mending(ui)
                            && !self.combat_may_target(ui, ti)
                            && !self.directed_fire(ui, ti))
                    {
                        continue;
                    }
                    let dist = super::chebyshev(
                        self.units[ui].x,
                        self.units[ui].y,
                        self.units[ti].x,
                        self.units[ti].y,
                    );
                    // A sapper at the footprint edge can be several cells from the anchor.
                    let in_reach = if contact {
                        self.ivan_in_range(ui, ti)
                    } else if self.mending(ui) {
                        self.mends_from_here(ui, ti)
                    } else {
                        self.in_attack_range(ui, ti, dist)
                    };
                    if !in_reach {
                        continue;
                    }
                    (self.units[ti].x, self.units[ti].y, Some(ti))
                };
            if vessel {
                let Some(heading) = self.hull_bearing(ui, target_index, x, y) else {
                    continue;
                };
                let desired = DriveTurn::yaw_from_raw(heading);
                if (body.drive.remaining == 0 && body.yaw32 != desired)
                    || (body.drive.remaining != 0 && body.desired_yaw32 != desired)
                {
                    self.begin_drive_turn(ui, desired, false);
                }
                continue;
            }
            let dx = x - self.units[ui].x;
            let dy = y - self.units[ui].y;
            if dx == 0 && dy == 0 {
                continue;
            }
            let desired = yaw32_from_delta(dx, dy);
            if self.units[ui].kind == super::KIND_INFANTRY
                && self.agents[ui].motion.jet == 0
                && let Some(hull) = self.agents[ui].body.as_mut()
            {
                hull.aimed = true;
            }
            let step32 = body.step32;
            let yaw_now = body.yaw32;
            if yaw_now == desired {
                if let Some(b) = self.agents[ui].body.as_mut() {
                    b.desired_yaw32 = desired;
                }
                continue;
            }
            // A foot soldier starts the ground firing sequence facing its
            // target. JumpjetTurnRate applies to the airborne body.
            let grounded = self.units[ui].kind == super::KIND_INFANTRY
                && self.agents[ui].motion.jet != 0
                && self.agents[ui].motion.air_height == 0;
            // The firing action faces its own contact. The approach keeps
            // steering independently toward the reserved subcell.
            if step32 == 0 || grounded || arrival.is_some() {
                if let Some(b) = self.agents[ui].body.as_mut() {
                    b.yaw32 = desired;
                    b.desired_yaw32 = desired;
                    b.turning = false;
                }
            } else if let Some(b) = self.agents[ui].body.as_mut() {
                b.desired_yaw32 = desired;
                b.turning = true;
            }
        }
    }

    /// One shortest-arc turret step after the fire check, then one body-turn step
    /// (TurnTask / FacingUtil) on the same living unit. Body runs even without a
    /// turret; unbound / idle units take only the `turning` gate (no yaw math).
    /// Body completes only on a later check once already facing — arrival tick
    /// stays `turning`.
    pub(super) fn turn_turrets(&mut self) {
        for ui in 0..self.units.len() {
            if self.units[ui].hp <= 0 {
                continue;
            }
            let travel =
                matches!(self.agents[ui].order, Order::Move { .. }) && self.is_ground_drive(ui);
            let stationary = self.units[ui].kind == KIND_BASE;
            let idle = matches!(self.weapon_order(ui), Order::Idle);
            if let Some(tur) = self.agents[ui].turret.as_mut() {
                if tur.aim.is_some() {
                    tur.advance_contact(self.tick, idle);
                } else if stationary {
                    tur.travel.advance();
                    tur.yaw32 = DriveTurn::yaw_from_raw(tur.travel.sample(tur.mount_heading));
                } else if travel && tur.yaw32 != tur.desired_yaw32 {
                    if tur.travel.remaining == 0 {
                        tur.travel = DriveTurn::barrel(
                            DriveTurn::heading(tur.yaw32),
                            DriveTurn::heading(tur.desired_yaw32),
                            tur.step32,
                        );
                    } else {
                        tur.travel.advance();
                    }
                    tur.yaw32 = tur.travel.yaw(tur.desired_yaw32);
                } else {
                    tur.travel = DriveTurn::default();
                    tur.yaw32 = turn_toward(tur.yaw32, tur.desired_yaw32, tur.step32);
                }
            }
            let Some(body) = self.agents[ui].body else {
                continue;
            };
            if !body.turning || body.drive.remaining != 0 {
                continue;
            }
            if body.yaw32 == body.desired_yaw32 {
                if let Some(b) = self.agents[ui].body.as_mut() {
                    b.turning = false;
                }
                continue;
            }
            let next = turn_toward(body.yaw32, body.desired_yaw32, body.step32);
            if let Some(b) = self.agents[ui].body.as_mut() {
                b.yaw32 = next;
            }
            self.sync_turret_hull(ui, next);
        }
    }

    pub(super) fn set_rolling_heading(&mut self, ui: usize, yaw: u16) {
        if let Some(body) = self.agents[ui].body.as_mut() {
            body.yaw32 = yaw;
            body.desired_yaw32 = yaw;
            body.turning = false;
            body.scripted = false;
            body.aimed = false;
            body.drive = DriveTurn::default();
        }
        self.sync_turret_hull(ui, yaw);
    }

    /// A landing has no stride from which to recover the inherited heading.
    /// Keep it visible at rest until movement or a new aim takes over.
    pub(super) fn set_landed_heading(&mut self, ui: usize, yaw: u16) {
        self.set_rolling_heading(ui, yaw);
        if self.units[ui].kind == super::KIND_INFANTRY
            && let Some(body) = self.agents[ui].body.as_mut()
        {
            body.aimed = true;
        }
    }

    /// Update hull facing after a successful cell step (`dx`,`dy` of that step).
    pub(super) fn note_turret_body_step(&mut self, ui: usize, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        if self.agents[ui].motion.track.bending() {
            return;
        }
        let yaw = yaw32_from_delta(dx, dy);
        if self.is_ground_drive(ui) && self.agents[ui].body.is_some_and(|body| body.yaw32 != yaw) {
            // A rolling bend admitted by the drive advances alongside the stride.
            self.begin_drive_turn(ui, yaw, true);
            return;
        }
        self.set_rolling_heading(ui, yaw);
    }

    /// Clear scripted body overlay (move / morph).
    /// TODO(compat): factory-exit / reinforce "appear" should also clear when that
    /// delivery path owns the same living agent; new spawns already start with
    /// `body: None`.
    pub(super) fn clear_scripted_body(&mut self, ui: usize) {
        if let Some(body) = self.agents[ui].body.as_mut() {
            body.scripted = false;
            body.aimed = false;
            body.turning = false;
            body.drive = DriveTurn::default();
        }
    }

    /// Write hull yaw into the turret body slot only — never the barrel.
    fn sync_turret_hull(&mut self, ui: usize, yaw: u16) {
        if let Some(tur) = self.agents[ui].turret.as_mut() {
            tur.body_yaw32 = yaw;
        }
    }

    /// Fire-aim gate for a selected engage pair. No turret / omni ⇒ allow.
    /// Building mounts use a wrapped bearing independent of projectile steering.
    pub(super) fn turret_may_fire(&self, ui: usize, ti: usize) -> bool {
        self.agents[ui].turret.is_none()
            || self
                .tracked_weapon(ui, ti)
                .is_none_or(|(slot, _)| self.turret_slot_ready(ui, slot))
    }

    pub(super) fn turret_slot_ready(&self, ui: usize, slot: u8) -> bool {
        let Some(tur) = self.agents[ui].turret else {
            return true;
        };
        let slot = usize::from(slot.min(1));
        if let Some(aim) = tur.aim {
            let guided = tur.guided[slot];
            if aim.rotating && !guided && !self.bursting(ui) {
                return false;
            }
            if tur.omni[slot] {
                return true;
            }
            let current = tur.travel.sample(aim.destination);
            return within_fire_arc(current, aim.sight.unwrap_or(current), guided);
        }
        if tur.omni[slot] {
            return true;
        }
        if self.units[ui].kind == KIND_BASE {
            let mount = self.agents[ui].ballistics[slot].mount;
            let tolerance = if mount.voxel { 0 } else { GATE_NORMAL };
            return stationary_error(tur.desired_yaw32, tur.yaw32) <= tolerance;
        }
        let gate = if tur.guided[slot] {
            GATE_GUIDED
        } else {
            GATE_NORMAL
        };
        plain_abs_yaw(tur.desired_yaw32, tur.yaw32) < gate
    }

    fn hull_free_fire(&self, ui: usize, ti: usize) -> bool {
        let guns = &self.agents[ui].ballistics;
        (guns[0].omni_fire || guns[1].omni_fire)
            && self
                .tracked_weapon(ui, ti)
                .is_some_and(|(slot, _)| guns[usize::from(slot)].omni_fire)
    }

    /// Check the fixed weapon before the hull turns. A turret checks its own bearing.
    pub(super) fn body_may_fire(&self, ui: usize, ti: usize) -> bool {
        let a = &self.agents[ui];
        if a.turret.is_some() || a.body.is_none() {
            return true;
        }
        let slot = self.tracked_weapon(ui, ti).map_or(0, |(slot, _)| slot);
        self.hull_permits_fire(ui, slot, Some(ti), self.units[ti].x, self.units[ti].y)
    }

    pub(super) fn body_facing_cell(&self, ui: usize, slot: u8, x: i32, y: i32) -> bool {
        self.hull_permits_fire(ui, slot, None, x, y)
    }

    fn hull_bearing(&self, ui: usize, target: Option<usize>, x: i32, y: i32) -> Option<u16> {
        if self.agents[ui].mobility == super::MOBILITY_WATER && self.is_ship_drive(ui) {
            return match target {
                Some(ti) => self.contact_bearing(ui, ti),
                None => self.vehicle_bearing(ui, x * 256, y * 256),
            };
        }
        let dx = x - self.units[ui].x;
        let dy = y - self.units[ui].y;
        (dx != 0 || dy != 0)
            .then(|| super::projectiles::mount_bearing(-i64::from(dy), i64::from(dx)) as u16)
    }

    fn hull_permits_fire(
        &self,
        ui: usize,
        slot: u8,
        target: Option<usize>,
        x: i32,
        y: i32,
    ) -> bool {
        let gun = &self.agents[ui].ballistics[usize::from(slot)];
        if self.agents[ui].turret.is_some() || gun.omni_fire {
            return true;
        }
        let Some(body) = self.agents[ui].body else {
            return true;
        };
        let Some(desired) = self.hull_bearing(ui, target, x, y) else {
            return true;
        };
        within_fire_arc(DriveTurn::heading(body.yaw32), desired, gun.turn != 0)
    }
}

/// Half-angles of 1/16 and 1/32 turn on the same wrapped circle as the sight.
pub(super) fn within_fire_arc(current: u16, desired: u16, guided: bool) -> bool {
    let tolerance = if guided { 4_096 } else { 2_048 };
    (current.wrapping_sub(desired) as i16).unsigned_abs() <= tolerance
}

fn stationary_error(a: u16, b: u16) -> u16 {
    let delta = a.abs_diff(b);
    delta.min(YAW_CIRCLE - delta)
}

/// The aim pivot is relative to the foundation centre, whereas the muzzle
/// is relative to the anchor cell. Keep the moving target's sub-cell offset
/// until after the bearing has been calculated.
fn stationary_bearing(center: (i32, i32), offset: (i16, i16), pivot: [i32; 2]) -> Option<u16> {
    let dx = i64::from(center.0) * 128 + i64::from(offset.0) - i64::from(pivot[0]);
    let dy = i64::from(center.1) * 128 + i64::from(offset.1) - i64::from(pivot[1]);
    if dx == 0 && dy == 0 {
        return None;
    }
    Some(super::projectiles::mount_bearing(-dy, dx) as u16)
}

/// Map facing `0..=255` → yaw32 (CCW, 0 north).
///
/// Map bytes are a 256-step clockwise circle (0N/64E/128S/192W). Sim facing is the
/// same circle read counter-clockwise, so negate over the 256 period then scale:
/// `yaw32 = wrapping_neg(raw) × 45` (not `raw × 45`, not `× 32`).
fn yaw32_from_raw_facing(raw: u8) -> u16 {
    u16::from(raw.wrapping_neg()) * 45
}

/// TeamType ForceFacing octant (clockwise low 3 bits) → sim yaw32 (CCW, 0 north).
fn yaw32_from_facing_octant(facing: i32) -> u16 {
    let oct = (facing & 7) as u16;
    let deg = ((8 - oct) % 8) * DEG_PER_OCTANT;
    deg.wrapping_mul(YAW_PER_DEG) % YAW_CIRCLE
}

/// Target / step facing: `(-round(atan2(dy,dx)°) - 90)` normalized, in yaw32.
pub(super) fn yaw32_from_delta(dx: i32, dy: i32) -> u16 {
    if dx == 0 && dy == 0 {
        return 0;
    }
    let world = atan2_deg_rounded(dy, dx);
    let facing = (-world - 90).rem_euclid(360) as u16;
    facing.wrapping_mul(YAW_PER_DEG) % YAW_CIRCLE
}

fn plain_abs_yaw(a: u16, b: u16) -> u16 {
    a.abs_diff(b)
}

/// Shortest-arc turn: snap when arc `< step`; 180° ties go positive; `step == 0` snaps.
/// Modular on [`YAW_CIRCLE`] so arcs that cross north stay continuous (no snap-to-fixed).
pub(super) fn turn_toward(facing: u16, desired: u16, step32: u16) -> u16 {
    let facing = facing % YAW_CIRCLE;
    let desired = desired % YAW_CIRCLE;
    if facing == desired {
        return facing;
    }
    if step32 == 0 {
        return desired;
    }
    let cw = (desired + YAW_CIRCLE - facing) % YAW_CIRCLE;
    let ccw = (facing + YAW_CIRCLE - desired) % YAW_CIRCLE;
    let min_arc = cw.min(ccw);
    if min_arc < step32 {
        return desired;
    }
    if cw <= ccw {
        (facing + step32) % YAW_CIRCLE
    } else {
        (facing + YAW_CIRCLE - step32) % YAW_CIRCLE
    }
}

/// `round(atan2(y,x)` in degrees) matching ECMAScript `Math.round` on the degree value.
fn atan2_deg_rounded(y: i32, x: i32) -> i32 {
    if x == 0 && y == 0 {
        return 0;
    }
    let ax = i64::from(x.unsigned_abs());
    let ay = i64::from(y.unsigned_abs());
    let a = if ax == 0 {
        90
    } else {
        // Half-degree gate for rounded degree `n`: tan((2n−1)/2°) ≤ ay/ax < tan((2n+1)/2°).
        // Binary-search the smallest `n` whose upper half-boundary exceeds ay/ax.
        let mut lo = 0i32;
        let mut hi = 90i32;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if mid < 90 && ratio_ge(ay, ax, (2 * mid + 1) as usize) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    };
    if x > 0 {
        if y >= 0 { a } else { -a }
    } else if x < 0 {
        if y >= 0 { 180 - a } else { -180 + a }
    } else if y > 0 {
        90
    } else {
        -90
    }
}

/// cos(k/2°) via complementary sin: cos θ = sin(90° − θ) ⇒ index `180 − half`.
#[inline]
fn cos_half(half: usize) -> i64 {
    SIN_HALF[180 - half]
}

/// Project a flight heading into the grid without rounding to a sprite octant.
pub(super) fn flight_vector(yaw: u16, speed: i32) -> (i32, i32) {
    let half = (usize::from(yaw) + 8) / 16 % 720;
    let s = SIN_HALF[half % 180];
    let c = cos_half(half % 180);
    let (dx, dy) = match half / 180 {
        0 => (-s, -c),
        1 => (-c, s),
        2 => (s, c),
        _ => (c, -s),
    };
    let project = |v: i64| (i64::from(speed) * v).div_euclid(1_000_000_000_000) as i32;
    (project(dx), project(dy))
}

/// Sine and cosine for a 32-way socket, scaled by 10^12.
pub(super) fn socket_direction(dir: usize) -> (i64, i64) {
    let sine = |quarter: usize| {
        let half = quarter * 45 / 2;
        if quarter % 2 == 0 {
            SIN_HALF[half]
        } else {
            (SIN_HALF[half] + SIN_HALF[half + 1]) / 2
        }
    };
    let (s, c) = (sine(dir % 8), sine(8 - dir % 8));
    match dir / 8 {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// `ay/ax >= tan(half_deg_index / 2)` using only [`SIN_HALF`].
fn ratio_ge(ay: i64, ax: i64, half: usize) -> bool {
    let s = SIN_HALF[half];
    let c = cos_half(half);
    i128::from(ay) * i128::from(c) >= i128::from(ax) * i128::from(s)
}

/// sin(k/2 °) × 10^12 for k = 0..=180 (half-degree samples for round(atan2) gates).
const SIN_HALF: [i64; 181] = [
    0,
    8_726_535_498,
    17_452_406_437,
    26_176_948_308,
    34_899_496_703,
    43_619_387_365,
    52_335_956_243,
    61_048_539_535,
    69_756_473_744,
    78_459_095_728,
    87_155_742_748,
    95_845_752_520,
    104_528_463_268,
    113_203_213_768,
    121_869_343_405,
    130_526_192_220,
    139_173_100_960,
    147_809_411_130,
    156_434_465_040,
    165_047_605_861,
    173_648_177_667,
    182_235_525_492,
    190_808_995_377,
    199_367_934_417,
    207_911_690_818,
    216_439_613_938,
    224_951_054_344,
    233_445_363_856,
    241_921_895_600,
    250_380_004_054,
    258_819_045_103,
    267_238_376_078,
    275_637_355_817,
    284_015_344_704,
    292_371_704_723,
    300_705_799_504,
    309_016_994_375,
    317_304_656_405,
    325_568_154_457,
    333_806_859_234,
    342_020_143_326,
    350_207_381_259,
    358_367_949_545,
    366_501_226_724,
    374_606_593_416,
    382_683_432_365,
    390_731_128_489,
    398_749_068_925,
    406_736_643_076,
    414_693_242_656,
    422_618_261_741,
    430_511_096_808,
    438_371_146_789,
    446_197_813_110,
    453_990_499_740,
    461_748_613_235,
    469_471_562_786,
    477_158_760_260,
    484_809_620_246,
    492_423_560_103,
    500_000_000_000,
    507_538_362_961,
    515_038_074_910,
    522_498_564_716,
    529_919_264_233,
    537_299_608_347,
    544_639_035_015,
    551_936_985_312,
    559_192_903_471,
    566_406_236_925,
    573_576_436_351,
    580_702_955_711,
    587_785_252_292,
    594_822_786_751,
    601_815_023_152,
    608_761_429_009,
    615_661_475_326,
    622_514_636_638,
    629_320_391_050,
    636_078_220_278,
    642_787_609_687,
    649_448_048_330,
    656_059_028_991,
    662_620_048_216,
    669_130_606_359,
    675_590_207_616,
    681_998_360_062,
    688_354_575_694,
    694_658_370_459,
    700_909_264_300,
    707_106_781_187,
    713_250_449_154,
    719_339_800_339,
    725_374_371_012,
    731_353_701_619,
    737_277_336_810,
    743_144_825_477,
    748_955_720_789,
    754_709_580_223,
    760_405_965_600,
    766_044_443_119,
    771_624_583_388,
    777_145_961_457,
    782_608_156_852,
    788_010_753_607,
    793_353_340_291,
    798_635_510_047,
    803_856_860_617,
    809_016_994_375,
    814_115_518_356,
    819_152_044_289,
    824_126_188_622,
    829_037_572_555,
    833_885_822_067,
    838_670_567_945,
    843_391_445_813,
    848_048_096_156,
    852_640_164_354,
    857_167_300_702,
    861_629_160_442,
    866_025_403_784,
    870_355_695_940,
    874_619_707_139,
    878_817_112_662,
    882_947_592_859,
    887_010_833_178,
    891_006_524_188,
    894_934_361_602,
    898_794_046_299,
    902_585_284_350,
    906_307_787_037,
    909_961_270_877,
    913_545_457_643,
    917_060_074_385,
    920_504_853_452,
    923_879_532_511,
    927_183_854_567,
    930_417_567_982,
    933_580_426_497,
    936_672_189_248,
    939_692_620_786,
    942_641_491_092,
    945_518_575_599,
    948_323_655_206,
    951_056_516_295,
    953_716_950_748,
    956_304_755_963,
    958_819_734_868,
    961_261_695_938,
    963_630_453_209,
    965_925_826_289,
    968_147_640_378,
    970_295_726_276,
    972_369_920_398,
    974_370_064_785,
    976_296_007_120,
    978_147_600_734,
    979_924_704_621,
    981_627_183_448,
    983_254_907_564,
    984_807_753_012,
    986_285_601_537,
    987_688_340_595,
    989_015_863_362,
    990_268_068_742,
    991_444_861_374,
    992_546_151_641,
    993_571_855_677,
    994_521_895_368,
    995_396_198_367,
    996_194_698_092,
    996_917_333_733,
    997_564_050_260,
    998_134_798_422,
    998_629_534_755,
    999_048_221_582,
    999_390_827_019,
    999_657_324_976,
    999_847_695_156,
    999_961_923_064,
    1_000_000_000_000,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        Ballistics, GunMount, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, SIDE_PLAYER,
        TARGETS_AIR, TARGETS_GROUND, Unit, UnitSpec, WeaponSpec, default_hp,
    };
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

    fn armed(range_cells: i32, damage: i32, rof: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 240,
            targets: TARGETS_GROUND,
            range_256: range_cells * 256,
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn dual_ground_air() -> UnitSpec {
        UnitSpec {
            max_hp: 240,
            targets: TARGETS_GROUND,
            range_256: 6 * 256,
            damage: 10,
            rof: 20,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_AIR,
                range_256: 6 * 256,
                damage: 10,
                rof: 20,
                verses: [1000; 11],
            }),
        }
    }

    fn unarmed() -> UnitSpec {
        UnitSpec {
            max_hp: 800,
            targets: TARGETS_GROUND,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    /// ROT 8 → step32 = 8 × 45 = 360 (11.25° per tick).
    const STEP_ROT8: u16 = 8 * 45;

    #[test]
    fn docking_and_departure_use_the_same_ground_turn_clock() {
        let mut b = Battle::new(
            10,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 2, 5),
                u(2, SIDE_ENEMY, KIND_TANK, 9, 1),
            ],
            open_map(10, 8),
        );
        assert!(b.configure(
            1,
            UnitSpec {
                speed: 4,
                ..unarmed()
            }
        ));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 5 * 45));
        assert!(b.seed_body_yaw(1, 32));
        b.set_worker(1, true);
        b.face_worker(SIDE_ENEMY, 1, 2);
        assert!(b.body_turn_idle(1));
        for facing in [2, 3] {
            let start = b.body_yaw32(1).unwrap();
            b.face_worker(SIDE_PLAYER, 1, facing);
            assert_eq!(b.body_yaw32(1), Some(start));
            for elapsed in 1..=6 {
                b.tick();
                assert_eq!(b.body_yaw32(1), Some(start - elapsed * 240));
                assert_eq!(b.body_turn_idle(1), elapsed == 6);
                if elapsed == 2 {
                    b.face_worker(SIDE_PLAYER, 1, facing);
                }
            }
        }
        assert_eq!(b.body_yaw32(1), Some(225 * 32));
    }

    fn parked_vehicle(distance: i32, guided: bool) -> Battle {
        let mut b = Battle::new(
            10,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 2, 5),
                u(2, SIDE_ENEMY, KIND_TANK, 2 + distance, 5),
                u(3, SIDE_ENEMY, KIND_TANK, 2, 1),
            ],
            open_map(10, 8),
        );
        assert!(b.configure(1, armed(6, 10, 50)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_turret(1, 5 * 45, [guided, false], [false; 2]));
        assert!(b.configure_turret_dwell(1, 36));
        assert!(b.seed_turret(1, 192));
        assert!(b.is_ground_drive(0));
        b
    }

    #[test]
    fn parked_vehicle_commits_the_full_turn_before_firing() {
        for distance in [4, 5] {
            let mut b = parked_vehicle(distance, false);
            if distance == 4 {
                let shell = Ballistics {
                    style: 1,
                    gravity: 6,
                    speed_256: 74,
                    ..Ballistics::default()
                };
                assert!(b.configure_ballistics(1, shell, Ballistics::default()));
            }
            for _ in 0..45 {
                b.tick();
            }
            b.attack(&[1], 2);
            for step in 1..=25 {
                b.tick();
                let tur = b.agents[0].turret.unwrap();
                let aim = tur.aim.unwrap();
                // Rounding east to the nearest degree would reverse this turn.
                assert_eq!(aim.destination, 16_383);
                assert_eq!(tur.travel.remaining, 25 - step);
                assert!(aim.rotating);
                assert_eq!(
                    ((tur.yaw32 + 180) / 360) % 32,
                    (40 - (step * 16 + 12) / 25) % 32
                );
                assert!(b.shots().is_empty());
            }
            assert_eq!(b.turret_yaw32(1), Some(8_640));
            b.tick();
            assert_eq!(b.tick_count(), 71);
            assert!(!b.agents[0].turret.unwrap().aim.unwrap().rotating);
            assert!(b.shots().is_empty());
            b.tick();
            let shot = b.shots().first().unwrap();
            assert_eq!(
                (shot.tick, shot.from, shot.to, shot.yaw32),
                (72, 1, 2, 8_640)
            );
            b.stop(&[1]);
            for _ in 0..40 {
                b.tick();
                assert_eq!(b.turret_yaw32(1), Some(8_640));
            }
            b.tick();
            assert_eq!(b.tick_count(), 113);
            assert!(b.turret_yaw32(1).unwrap() > 8_640);
        }
    }

    #[test]
    fn opportunity_fire_tracks_the_contact_while_the_hull_keeps_driving() {
        let mut b = Battle::new(
            32,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 5, 2),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 2),
            ],
            open_map(32, 5),
        );
        assert!(b.configure(1, armed(30, 15, 20)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_turret(1, 5 * 45, [false, true], [false; 2]));
        assert!(b.seed_turret(1, 64));
        b.set_worker(1, true);
        b.agents[0].opportunity_fire = true;
        b.set_passive_search(27, None);
        for _ in 0..30 {
            b.tick();
        }
        b.move_to(&[1], 30, 2);
        for step in 31..=71 {
            b.tick();
            assert!(b.shots().is_empty());
            if step < 46 {
                continue;
            }
            let tur = b.agents[0].turret.unwrap();
            let aim = tur.aim.unwrap();
            assert_eq!(aim.destination, 49_153);
            assert_eq!(aim.rotating, step < 71);
            if step == 46 {
                // An east-facing gun aiming due west turns through north.
                assert!(tur.yaw32 > 8_640);
            }
            if step == 70 {
                // Inside the aim cone. Only the guided slot can fire now.
                assert!(!b.turret_slot_ready(0, 0));
                assert!(b.turret_slot_ready(0, 1));
            }
        }
        b.tick();
        let shot = b.shots().first().unwrap();
        assert_eq!(
            (shot.tick, shot.from, shot.to, shot.yaw32),
            (72, 1, 2, 2_880)
        );
        assert_eq!(b.agents[0].order, Order::Move { x: 30, y: 2 });
        assert!(b.surface_position_at(0).0[0] > 5 * 256);
    }

    #[test]
    fn parked_guided_weapon_uses_its_own_cone_and_configured_dwell() {
        let mut b = parked_vehicle(5, true);
        assert!(b.configure_turret_dwell(1, 2));
        b.attack(&[1], 2);
        for _ in 0..22 {
            b.tick();
            assert!(b.shots().is_empty());
        }
        b.tick();
        assert_eq!(b.shots()[0].tick, 23);
        assert!(b.agents[0].turret.unwrap().aim.unwrap().rotating);
        b.stop(&[1]);
        for _ in 0..6 {
            b.tick();
        }
        assert_eq!(b.turret_yaw32(1), Some(8_640));
        b.tick();
        assert!(b.turret_yaw32(1).unwrap() > 8_640);
    }

    #[test]
    fn parked_turn_holds_across_retarget_but_yields_to_drive() {
        let mut b = parked_vehicle(5, false);
        b.attack(&[1], 2);
        b.tick();
        b.attack(&[1], 3);
        for _ in 0..25 {
            b.tick();
            assert!(b.shots().is_empty());
            assert_eq!(b.agents[0].turret.unwrap().aim.unwrap().destination, 16_383);
        }
        b.tick();
        assert!(b.shots().is_empty());
        assert_eq!(b.agents[0].turret.unwrap().aim.unwrap().destination, 0);
        b.move_to(&[1], 1, 5);
        b.tick();
        assert!(b.agents[0].turret.unwrap().aim.is_none());
    }

    #[test]
    fn mount_age_starts_on_install_and_survives_weapon_changes() {
        let unit = u(1, SIDE_PLAYER, KIND_BASE, 0, 0);
        let mut b = Battle::new(2, 2, vec![unit], open_map(2, 2));
        b.tick = 77;
        assert_eq!(b.turret_pose(1), None);
        assert!(b.configure_turret(1, 360, [true; 2], [false; 2]));
        assert_eq!(b.turret_pose(1), Some((0, 0)));
        b.tick += 3;
        assert!(b.configure_turret(1, 180, [false; 2], [false; 2]));
        assert_eq!(b.turret_pose(1), Some((0, 3)));
    }

    #[test]
    fn stationary_air_defense_tracks_then_launches_without_a_move_order() {
        let mut b = Battle::new(
            5,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 5),
                u(3, SIDE_ENEMY, KIND_TANK, 2, 1),
            ],
            open_map(5, 7),
        );
        let mut launcher = armed(6, 10, 30);
        launcher.speed = 0;
        launcher.targets = TARGETS_AIR;
        assert!(b.configure(1, launcher));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.configure_turret(1, STEP_ROT8, [true, false], [false, false]));
        let mut weapon = Ballistics::default();
        weapon.mount.building = true;
        weapon.mount.voxel = true;
        assert!(b.configure_ballistics(1, weapon, Ballistics::default()));
        b.set_passive_search(27, Some(14));
        b.agents[0].order = Order::Guard { target: 2 };
        // Due south is one heading unit short of a half-turn. The barrel
        // turns clockwise in fifteen samples. Fire waits for visit seventeen.
        for step in 1..=16 {
            b.tick();
            let raw = 32_767 - 2_184 * (15 - step.min(15));
            assert_eq!(b.turret_yaw32(1), Some(DriveTurn::yaw_from_raw(raw)));
            assert!(b.shots().is_empty());
        }
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!((b.shots()[0].from, b.shots()[0].to), (1, 2));
        assert_eq!(b.shots()[0].yaw32, 180 * 32);
        assert_eq!((b.units()[0].x, b.units()[0].y), (1, 1));
    }

    #[test]
    fn building_gate_depends_on_mount_not_projectile_turn_rate() {
        let mut b = Battle::new(
            7,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 1),
            ],
            open_map(7, 4),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [true; 2], [false; 2]));
        let mount = GunMount {
            building: true,
            voxel: true,
            flh: [90, 50, 100],
            ..Default::default()
        };
        b.agents[0].ballistics[0].mount = mount;
        b.agents[0].order = Order::Guard { target: 2 };
        b.aim_turrets();
        for _ in 0..7 {
            assert!(!b.turret_may_fire(0, 1));
            b.turn_turrets();
        }
        assert!(b.turret_may_fire(0, 1));
        assert_eq!(b.turret_yaw32(1), Some(8640));
        let moving = DriveTurn::yaw_from_raw(
            stationary_bearing((8, -2), (-13, 53), mount.aim_offset()).unwrap(),
        );
        assert_eq!(moving, 8994);
        assert_eq!(mount.offset(moving, 0), [-50, -194, 100]);

        let turret = b.agents[0].turret.as_mut().unwrap();
        turret.desired_yaw32 = 0;
        turret.yaw32 = YAW_CIRCLE - GATE_NORMAL;
        assert!(!b.turret_may_fire(0, 1));
        b.agents[0].ballistics[0].mount.voxel = false;
        assert!(b.turret_may_fire(0, 1));
        b.agents[0].turret.as_mut().unwrap().yaw32 -= 1;
        assert!(!b.turret_may_fire(0, 1));
    }

    #[test]
    fn offset_tower_finishes_its_turn_before_the_shell_leaves() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 8, 1),
            ],
            open_map(10, 4),
        );
        assert!(b.reserve_structure(1, 2, 2));
        assert!(b.configure(1, armed(12, 10, 90)));
        assert!(b.configure(2, unarmed()));
        let mount = GunMount {
            building: true,
            voxel: true,
            flh: [250, 0, 230],
            turret_xy: [3, 28],
            ..Default::default()
        };
        let shell = Ballistics {
            style: 1,
            gravity: 6,
            instant: Default::default(),
            speed_256: 101,
            mount,
            ..Default::default()
        };
        assert!(b.configure_ballistics(1, shell, Ballistics::default()));
        assert!(b.configure_turret(1, 45, [false; 2], [false; 2]));
        assert_eq!(
            b.building_aim(0, 1).map(DriveTurn::yaw_from_raw),
            Some(9079)
        );
        b.agents[0].order = Order::Guard { target: 2 };
        b.track_turret_motion(1);
        let mut edges = Vec::new();
        for step in 1..=55 {
            if step == 12 {
                b.track_turret_motion(1);
            }
            b.tick();
            for event in b.combat_visuals() {
                if let crate::battle::CombatVisualKind::TurretMotion { turning } = event.kind {
                    edges.push((event.tick, event.target, turning));
                }
            }
            if step < 55 {
                assert!(b.shots().is_empty());
            }
        }
        assert_eq!(edges, [(2, 1, true), (55, 1, false)]);
        let shot = b.shots()[0];
        assert_eq!(shot.yaw32, 9079);
        assert_eq!(mount.offset(shot.yaw32, 0), [368, 50, 230]);
        assert_eq!(shot.effect.arc, Some([96, -3, 28, 6]));
        assert_eq!(shot.flight, 13);
    }

    #[test]
    fn stationary_mount_aims_from_foundation_center_and_keeps_bearing() {
        let mut b = Battle::new(
            9,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 1, 5),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 6, 2),
            ],
            open_map(9, 8),
        );
        assert!(b.reserve_structure(1, 2, 2));
        assert!(b.reserve_structure(2, 4, 2));
        assert_eq!(b.turret_target_delta(0, 1), (2, 8));
        assert_eq!(b.turret_target_delta(0, 2), (9, 1));
        assert!(b.configure_turret(1, 0, [false; 2], [false; 2]));
        b.agents[0].order = Order::Guard { target: 3 };
        b.aim_turrets();
        b.turn_turrets();
        assert_eq!(b.turret_yaw32(1), Some(8462));
        b.agents[0].order = Order::Idle;
        b.aim_turrets();
        b.turn_turrets();
        assert_eq!(b.turret_yaw32(1), Some(8462));
    }

    #[test]
    fn ordinary_rot8_south_fires_on_t17() {
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        b.attack(&[1], 2);

        b.tick();
        assert_eq!(b.turret_yaw32(1), Some(360), "T1 end 11.25°");
        assert!(b.shots().is_empty());

        for _ in 0..7 {
            b.tick();
        }
        assert_eq!(b.turret_yaw32(1), Some(8 * 360), "T8 end 90°");
        assert!(b.shots().is_empty());

        for _ in 0..8 {
            b.tick();
        }
        assert_eq!(b.turret_yaw32(1), Some(16 * 360), "T16 end 180°");
        assert!(b.shots().is_empty(), "T16 aimed but must not fire yet");

        b.tick();
        assert_eq!(b.turret_yaw32(1), Some(16 * 360));
        assert_eq!(b.shots().len(), 1, "T17 ordinary first shot");
        assert_eq!(b.shots()[0].from, 1);
        assert_eq!(b.shots()[0].to, 2);
    }

    #[test]
    fn guided_rot8_south_fires_on_t14() {
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [true, false], [false, false]));
        b.attack(&[1], 2);

        for _ in 0..13 {
            b.tick();
            assert!(b.shots().is_empty());
        }
        b.tick();
        assert_eq!(b.shots().len(), 1, "guided T14 may fire");
        assert_eq!(b.turret_yaw32(1), Some(14 * 360));
    }

    #[test]
    fn non_octant_delta_sets_exact_desired_yaw() {
        assert_eq!(yaw32_from_delta(0, 1), 180 * 32);
        assert_eq!(yaw32_from_delta(2, 1), 243 * 32);
        assert_eq!(yaw32_from_delta(5, 2), 248 * 32);
        assert_eq!(yaw32_from_delta(1, 0), 270 * 32);
        assert_eq!(yaw32_from_delta(-1, 0), 90 * 32);

        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 2),
            ],
            open_map(8, 4),
        );
        assert!(b.configure(1, armed(6, 1, 40)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        b.attack(&[1], 2);
        // Aim only: desired 243°; short arc from 0 is negative → first step 11160.
        b.aim_turrets();
        let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
        assert_eq!(tur.desired_yaw32, 243 * 32);
        b.turn_turrets();
        assert_eq!(b.turret_yaw32(1), Some(11_160));
    }

    #[test]
    fn raw_facing_byte_is_256_circle_not_octant() {
        // Clockwise map raw → CCW yaw32 via 256-period negate (0N/64E/128S/192W).
        assert_eq!(yaw32_from_raw_facing(0), 0);
        assert_eq!(yaw32_from_raw_facing(64), 192 * 45); // 8640 = 270° east
        assert_eq!(yaw32_from_raw_facing(128), 128 * 45); // 5760 = 180° south
        assert_eq!(yaw32_from_raw_facing(192), 64 * 45); // 2880 = 90° west
        assert_eq!(yaw32_from_raw_facing(255), 45);
        // Non-cardinal samples: still 256-step scale, never octant×90°×32.
        assert_eq!(yaw32_from_raw_facing(2), 254 * 45);
        assert_eq!(yaw32_from_raw_facing(42), 214 * 45);
        assert_ne!(yaw32_from_raw_facing(2), 90u16 * 32);
        assert_ne!(yaw32_from_raw_facing(42), 90u16 * 32);
        // Full byte domain: negate is involution and never uses raw×45.
        for raw in 0u8..=255 {
            let yaw = yaw32_from_raw_facing(raw);
            assert_eq!(yaw, u16::from(raw.wrapping_neg()) * 45);
            assert_eq!(yaw % YAW_CIRCLE, yaw);
            if raw != 0 && raw != 128 {
                assert_ne!(
                    yaw,
                    u16::from(raw) * 45,
                    "raw {raw} must not positive-scale"
                );
            }
        }
    }

    #[test]
    fn short_arc_across_zero_is_continuous() {
        // From 11160 toward 360°, short arc is +720 and crosses 0.
        assert_eq!(turn_toward(11_160, 360, STEP_ROT8), 0);
        assert_eq!(turn_toward(0, 360, STEP_ROT8), 360);
        // Negative short arc from east-of-north toward west-of-north crosses 0.
        let desired = YAW_CIRCLE - 100;
        assert_eq!(turn_toward(400, desired, STEP_ROT8), 40);
        assert_eq!(turn_toward(40, desired, STEP_ROT8), desired);
    }

    #[test]
    fn dual_weapon_omni_secondary_skips_gate() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 3),
            ],
            open_map(6, 4),
        );
        assert!(b.configure(1, dual_ground_air()));
        assert!(b.configure(2, unarmed()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        // Primary needs aim; secondary (AA) is omni.
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, true]));
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.shots().len(), 1, "omni secondary fires without waiting");
        assert_eq!(b.turret_yaw32(1), Some(360), "still turns after the check");
    }

    #[test]
    fn cooldown_still_tracks_new_bearing() {
        let mut b = Battle::new(
            5,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 4),
            ],
            open_map(5, 6),
        );
        assert!(b.configure(1, armed(6, 10, 20)));
        assert!(b.configure(2, unarmed()));
        // Instant snap so the first shot lands on T2 (judge then snap).
        assert!(b.configure_turret(1, 0, [false, false], [false, false]));
        b.attack(&[1], 2);
        b.tick();
        assert!(b.shots().is_empty());
        assert_eq!(b.turret_yaw32(1), Some(180 * 32));
        b.tick();
        assert_eq!(b.shots().len(), 1);
        let ai = b.index_of(1).unwrap();
        assert!(b.agents[ai].cooldown > 0);

        // Shift target east while cooling; turret must keep tracking.
        let ti = b.index_of(2).unwrap();
        b.units[ti].x = 4;
        b.tick();
        assert!(b.shots().is_empty(), "cooldown must block fire");
        assert_eq!(
            b.turret_yaw32(1),
            Some(yaw32_from_delta(2, 3)),
            "cooldown still tracks"
        );
    }

    #[test]
    fn idle_returns_turret_to_body() {
        // Unarmed foe stays present; base_ai off so Idle player tanks do not re-Guard.
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        b.attack(&[1], 2);
        for _ in 0..8 {
            b.tick();
        }
        assert_eq!(b.turret_yaw32(1), Some(90 * 32));
        b.stop(&[1]);
        assert!(b.order_idle(1));
        assert!(b.units().iter().any(|u| u.id == 2 && u.hp > 0));
        // Body still north; shortest arc from 90° is negative.
        b.tick();
        assert!(b.order_idle(1), "must stay idle without auto re-lock");
        assert_eq!(b.turret_yaw32(1), Some(7 * 360));
        for _ in 0..7 {
            b.tick();
        }
        assert!(b.order_idle(1));
        assert!(b.units().iter().any(|u| u.id == 2 && u.hp > 0));
        assert_eq!(b.turret_yaw32(1), Some(0));
    }

    #[test]
    fn zero_step_snaps_after_gate() {
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, 0, [false, false], [false, false]));
        b.attack(&[1], 2);
        b.tick();
        assert!(b.shots().is_empty());
        assert_eq!(b.turret_yaw32(1), Some(180 * 32), "0 ROT snaps after check");
        b.tick();
        assert_eq!(b.shots().len(), 1);
    }

    #[test]
    fn seed_turret_tick0_sets_body_and_barrel() {
        // A second living side is required: one-side Battle::new auto-wins and
        // tick() would not advance, so the post-tick seed gate could not be tested.
        let mut b = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            ],
            open_map(3, 3),
        );
        assert!(
            b.configure(2, unarmed()),
            "foe present only to keep the match open"
        );
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        // Raw 128 → 180° south (self-inverse under 256 negate; not octant index 4).
        assert!(b.seed_turret(1, 128));
        assert_eq!(b.turret_yaw32(1), Some(128 * 45));
        let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
        assert_eq!(tur.body_yaw32, 180 * 32);
        assert_eq!(tur.yaw32, tur.body_yaw32, "seed aligns barrel with hull");
        assert_eq!(b.tick_count(), 0);
        assert_eq!(b.winner(), None);
        b.tick();
        assert_eq!(b.tick_count(), 1);
        assert!(!b.seed_turret(1, 64), "seed only on tick 0");
        assert_eq!(
            b.turret_yaw32(1),
            Some(128 * 45),
            "idle seed facing must hold"
        );
    }

    #[test]
    fn without_turret_fires_immediately() {
        let mut b = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(3, 3),
        );
        assert!(b.configure(1, armed(4, 10, 30)));
        assert!(b.configure(2, unarmed()));
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.turret_yaw32(1), None);
    }

    #[test]
    fn body_follows_displacement_only() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 3),
        );
        assert!(b.configure(1, armed(1, 0, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        b.move_to(&[1], 3, 1);
        b.tick();
        let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
        assert_eq!(tur.body_yaw32, 270 * 32, "step east faces east");
    }

    #[test]
    fn zero_step_body_snaps_without_blocking_move() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        assert!(b.configure_body_turn(1, 0));
        assert!(b.seed_body_yaw(1, 0));
        assert_eq!(b.scripted_body_yaw32(1), None);
        // Octant 2 → west/east web 270° → yaw32 8640.
        b.script_force_facing(SIDE_PLAYER, &[1], 2);
        assert!(b.body_turn_idle(1));
        assert_eq!(b.scripted_body_yaw32(1), Some(270 * 32));
        b.script_move(SIDE_PLAYER, &[1], 4, 1);
        assert!(!b.order_idle(1), "zero-ROT snap must not block later move");
        b.tick();
        let u = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_ne!((u.x, u.y), (1, 1), "infantry must advance after snap");
        assert_eq!(
            b.scripted_body_yaw32(1),
            None,
            "move clears scripted overlay"
        );
    }

    #[test]
    fn slow_body_turn_crosses_north_and_half_circle_forward() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        b.set_campaign(true);
        // ROT 1 → step32 = 45 (1.40625°/tick).
        const STEP_ROT1: u16 = 45;
        assert!(b.configure_body_turn(1, STEP_ROT1));
        assert!(b.seed_body_yaw(1, 0));
        // Half circle: octant 4 → south 180°.
        b.script_force_facing(SIDE_PLAYER, &[1], 4);
        assert!(!b.body_turn_idle(1));
        b.tick();
        let yaw = b.scripted_body_yaw32(1).unwrap();
        assert_eq!(yaw, STEP_ROT1, "180° tie turns positive");
        // Cross north: start near 359°, face octant 1 (315° web? wait octant 1 → 315°).
        // Reset via seed is tick-0 only; snap with step 0 then reconfigure.
        assert!(b.configure_body_turn(1, 0));
        b.script_force_facing(SIDE_PLAYER, &[1], 0);
        // Set near-circle via raw-equivalent: octant stay, write yaw by slow path.
        // Use large step to place at 11_160 then turn toward 360 (octant faces east? 2→270).
        // Place at 11_160 (348.75°) facing octant with desired 360 yaw32 (11.25°).
        assert!(b.configure_body_turn(1, STEP_ROT8));
        {
            let i = b.index_of(1).unwrap();
            let body = b.agents[i].body.as_mut().unwrap();
            body.yaw32 = 11_160;
            body.desired_yaw32 = 11_160;
            body.turning = false;
            body.drive = DriveTurn::default();
            body.scripted = false;
            body.step32 = STEP_ROT8;
        }
        // Desired 360: from 11160 short arc crosses 0.
        {
            let i = b.index_of(1).unwrap();
            let body = b.agents[i].body.as_mut().unwrap();
            body.desired_yaw32 = 360;
            body.turning = true;
            body.scripted = true;
        }
        b.tick();
        assert_eq!(b.scripted_body_yaw32(1), Some(0));
        b.tick();
        assert_eq!(b.scripted_body_yaw32(1), Some(360));
        b.tick();
        assert!(b.body_turn_idle(1), "completes on next check after arrival");
    }

    #[test]
    fn body_turn_keeps_turret_barrel_independent() {
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_turret(1, 0));
        assert!(b.seed_body_yaw(1, 0));
        let barrel_before = b.turret_yaw32(1).unwrap();
        // Turret tracks the southern foe; hull ForceFacing turns east (octant 2).
        b.attack(&[1], 2);
        b.script_force_facing(SIDE_PLAYER, &[1], 2);
        b.tick();
        let barrel = b.turret_yaw32(1).unwrap();
        let body = b.scripted_body_yaw32(1).unwrap();
        assert_ne!(barrel, body, "barrel must not force-sync to hull");
        assert_eq!(
            barrel,
            barrel_before + STEP_ROT8,
            "turret still turns toward foe"
        );
        // East (270°) shortest arc from north is westward → 11160 after one ROT8 step.
        assert_eq!(
            body,
            YAW_CIRCLE - STEP_ROT8,
            "hull turns toward east independently"
        );
        let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
        assert_eq!(tur.body_yaw32, body, "hull slot tracks scripted body");
        assert_ne!(tur.yaw32, tur.body_yaw32);
    }

    #[test]
    fn unscripted_unit_has_no_scripted_body_yaw() {
        let mut b = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            ],
            open_map(3, 3),
        );
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_body_yaw(1, 64));
        assert_eq!(b.scripted_body_yaw32(1), None, "seed alone is not scripted");
        assert_eq!(b.tick_count(), 0);
        b.tick();
        assert!(!b.seed_body_yaw(1, 128), "seed_body_yaw only on tick 0");
    }

    #[test]
    fn facing_octant_conversion_is_counterclockwise() {
        assert_eq!(yaw32_from_facing_octant(0), 0);
        assert_eq!(yaw32_from_facing_octant(2), 270 * 32);
        assert_eq!(yaw32_from_facing_octant(4), 180 * 32);
        assert_eq!(yaw32_from_facing_octant(6), 90 * 32);
        assert_eq!(yaw32_from_facing_octant(1), 315 * 32);
        assert_eq!(yaw32_from_facing_octant(8), 0, "low 3 bits only");
    }

    #[test]
    fn raw_64_192_same_facing_idle_opposite_turns_hull_not_barrel() {
        // raw 64 → east; raw 192 → west. Octant 2 = east, 6 = west (unchanged converter).
        assert_eq!(yaw32_from_raw_facing(64), yaw32_from_facing_octant(2));
        assert_eq!(yaw32_from_raw_facing(192), yaw32_from_facing_octant(6));
        assert_eq!(yaw32_from_raw_facing(42), 214 * 45);
        assert_eq!(yaw32_from_raw_facing(2), 254 * 45);

        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(1, 0, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_turret(1, 64));
        assert!(b.seed_body_yaw(1, 64));
        {
            let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
            assert_eq!(tur.body_yaw32, 270 * 32);
            assert_eq!(tur.yaw32, 270 * 32);
        }

        // Same bearing as seed: TurnTask completes immediately; barrel untouched.
        let barrel_before = b.turret_yaw32(1).unwrap();
        b.script_force_facing(SIDE_PLAYER, &[1], 2);
        assert!(b.body_turn_idle(1), "raw 64 already faces octant 2");
        assert_eq!(b.scripted_body_yaw32(1), None);
        assert_eq!(b.turret_yaw32(1), Some(barrel_before));

        // Opposite bearing needs a hull turn; barrel stays independent.
        b.script_force_facing(SIDE_PLAYER, &[1], 6);
        assert!(!b.body_turn_idle(1), "raw 64 vs octant 6 must turn");
        assert_eq!(b.scripted_body_yaw32(1), Some(270 * 32));
        b.tick();
        let body = b.scripted_body_yaw32(1).unwrap();
        let barrel = b.turret_yaw32(1).unwrap();
        assert_ne!(body, 270 * 32, "hull advances toward west");
        assert_eq!(
            barrel, barrel_before,
            "idle barrel does not follow hull step"
        );
        let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
        assert_eq!(tur.body_yaw32, body);

        // Fresh seed west + travel east: hull adopts step facing (east).
        let mut w = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 3),
        );
        w.set_campaign(true);
        assert!(w.configure(1, armed(1, 0, 30)));
        assert!(w.configure(2, unarmed()));
        assert!(w.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        assert!(w.configure_body_turn(1, STEP_ROT8));
        assert!(w.seed_turret(1, 192));
        assert!(w.seed_body_yaw(1, 192));
        {
            let tur = w.agents[w.index_of(1).unwrap()].turret.unwrap();
            assert_eq!(tur.body_yaw32, 90 * 32);
            assert_eq!(tur.yaw32, 90 * 32);
        }
        w.script_force_facing(SIDE_PLAYER, &[1], 6);
        assert!(w.body_turn_idle(1), "raw 192 already faces octant 6");
        w.script_force_facing(SIDE_PLAYER, &[1], 2);
        assert!(!w.body_turn_idle(1), "raw 192 vs octant 2 must turn");
        // Move cancels the script turn; drive TurnTask holds the cell until east.
        w.move_to(&[1], 3, 1);
        w.tick();
        let u = w.units().iter().find(|x| x.id == 1).unwrap();
        assert_eq!((u.x, u.y), (1, 1), "bound ROT holds step while turning");
        let yaw_mid = w.body_yaw32(1).unwrap();
        assert_ne!(yaw_mid, 90 * 32, "hull advances toward east");
        assert_ne!(yaw_mid, 270 * 32, "not snapped on the hold tick");
        let mut stepped = false;
        for _ in 0..32 {
            w.tick();
            let u = w.units().iter().find(|x| x.id == 1).unwrap();
            if (u.x, u.y) != (1, 1) {
                stepped = true;
                break;
            }
        }
        assert!(stepped, "drive resumes after facing the waypoint");
        assert_eq!(w.body_yaw32(1), Some(270 * 32), "hull faces east on commit");
    }

    #[test]
    fn stationary_pivot_paints_the_end_of_the_turn_without_committing_it() {
        let mut b = Battle::new(
            12,
            18,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 5, 9),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 11, 17),
            ],
            open_map(12, 18),
        );
        assert!(b.configure(1, armed(1, 0, 30)));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 225));
        let i = b.index_of(1).unwrap();
        for target in [180 * 32, 270 * 32, 0] {
            b.begin_drive_turn(i, target, false);
            while !b.body_turn_idle(1) {
                let before = b.agents[i].body;
                let drawn = b.render_body_yaw32(1);
                assert_eq!(b.render_body_yaw32(1), drawn);
                assert_eq!(b.agents[i].body, before);
                b.waiting_for_drive_turn(i);
                assert_eq!(drawn, b.body_yaw32(1));
            }
            assert_eq!(b.render_body_yaw32(1), Some(target));
        }
        b.begin_drive_turn(i, 90 * 32, true);
        b.agents[i].move_cooldown = 1;
        assert_eq!(b.render_body_yaw32(1), b.body_yaw32(1));
    }

    #[test]
    fn drive_heading_uses_remaining_time_and_signed_half_turn() {
        for (octants, ticks) in [(1, 6), (2, 12), (3, 19), (4, 25)] {
            let mut arc = DriveTurn::begin(0, 8192 * octants, 5 * 45);
            assert_eq!(arc.remaining, ticks);
            arc.remaining = 0;
            assert_eq!(arc.sample(8192 * octants), 8192 * octants);
        }
        for (from, to, start, next) in [
            (0, 16384, 4, 1369),
            (0, 49152, 65532, 64167),
            (16384, 49152, 16366, 15056),
            (16385, 49152, 16402, 17712),
        ] {
            let mut arc = DriveTurn::begin(from, to, 5 * 45);
            assert_eq!(arc.sample(to), start);
            arc.remaining -= 1;
            assert_eq!(arc.sample(to), next);
        }
        assert_eq!(DriveTurn::begin(16385, 16384, 225).remaining, 0);
        assert_eq!(DriveTurn::begin(0, 16384, 0).sample(16384), 16384);
    }

    #[test]
    fn rolling_reversal_turns_the_barrel_first_and_finishes_the_current_stride() {
        let mut b = Battle::new(
            12,
            18,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 5, 9),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 11, 17),
            ],
            open_map(12, 18),
        );
        let mut spec = armed(1, 0, 30);
        spec.speed = 7;
        assert!(b.configure(1, spec));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 225));
        assert!(b.configure_turret(1, 225, [false; 2], [false; 2]));
        b.move_to(&[1], 5, 5);
        for _ in 0..21 {
            b.tick();
        }
        assert_eq!(b.units()[0].y, 6);
        b.move_to(&[1], 5, 12);
        for elapsed in 0..=33 {
            b.tick();
            let bin = |yaw: u16| ((yaw + 180) / 360) % 32;
            let steps = |n: u16| (n.min(25) * 16 + 12) / 25;
            assert_eq!(bin(b.turret_yaw32(1).unwrap()), (32 - steps(elapsed)) % 32);
            assert_eq!(
                bin(b.body_yaw32(1).unwrap()),
                steps(elapsed.saturating_sub(8))
            );
            assert_eq!(b.units()[0].y, if elapsed < 33 { 6 } else { 7 });
        }
    }

    #[test]
    fn replacing_a_drive_order_preserves_the_turn_and_skips_old_destination() {
        let mut b = Battle::new(
            20,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 9, 2),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 19, 4),
            ],
            open_map(20, 5),
        );
        let mut stats = armed(1, 0, 30);
        stats.speed = 7;
        assert!(b.configure(1, stats));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 5 * 45));
        assert!(b.seed_body_yaw(1, 0));
        b.move_to(&[1], 15, 2);
        for frame in 0..12 {
            if frame == 4 || frame == 7 {
                b.move_to(&[1], 2, 2);
                assert!(matches!(
                    b.player_order_target(1),
                    Some(super::super::OrderTarget::Move { x: 2, y: 2 })
                ));
            }
            b.tick();
            assert_eq!(b.units()[0].x, 9);
            let yaw = DriveTurn::begin(0, 16384, 225);
            assert_eq!(
                b.body_yaw32(1),
                Some(
                    DriveTurn {
                        remaining: 12 - frame,
                        ..yaw
                    }
                    .yaw(8640)
                )
            );
        }
        for _ in 0..25 {
            b.tick();
            assert_eq!(b.units()[0].x, 9);
        }
        b.tick();
        assert_eq!(b.units()[0].x, 8);
        assert_eq!(b.body_yaw32(1), Some(2880));
    }

    #[test]
    fn drive_turn_blocks_step_until_hull_faces_waypoint() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            ],
            open_map(8, 3),
        );
        assert!(b.configure(1, armed(1, 0, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_body_yaw(1, 0)); // north
        b.move_to(&[1], 4, 1);
        b.tick();
        let u = b.units().iter().find(|x| x.id == 1).unwrap();
        assert_eq!((u.x, u.y), (1, 1), "first tick turns only");
        assert!(b.drive_facing_blocks(b.index_of(1).unwrap(), 1, 0));
        assert!(!b.body_turn_idle(1));
        let mut left = (1, 1);
        for _ in 0..40 {
            b.tick();
            let u = b.units().iter().find(|x| x.id == 1).unwrap();
            if (u.x, u.y) != left {
                left = (u.x, u.y);
                break;
            }
        }
        assert_ne!(left, (1, 1), "steps once facing east");
        assert_eq!(b.body_yaw32(1), Some(270 * 32));
    }

    #[test]
    fn unbound_body_steps_without_drive_hold() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 3),
        );
        assert!(b.configure(1, armed(1, 0, 30)));
        assert!(b.configure(2, unarmed()));
        // No configure_body_turn: unbound.
        assert!(b.body_yaw32(1).is_none());
        b.move_to(&[1], 3, 1);
        b.tick();
        let u = b.units().iter().find(|x| x.id == 1).unwrap();
        assert_ne!((u.x, u.y), (1, 1), "unbound advances immediately");
    }

    #[test]
    fn infantry_faces_its_last_shot_until_the_next_stride() {
        let mut b = Battle::new(
            3,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 6),
            ],
            open_map(3, 8),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(6, 1000, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_body_yaw(1, 0));
        b.attack(&[1], 2);
        for _ in 0..80 {
            b.tick();
        }
        assert!(b.index_of(2).is_none());
        assert_eq!(b.infantry_body_yaw32(1), Some(180 * 32));
        assert_eq!(b.scripted_body_yaw32(1), None);
        b.move_to(&[1], 2, 1);
        for _ in 0..48 {
            b.tick();
        }
        assert_eq!(b.units[0].x, 2);
        assert_eq!(b.infantry_body_yaw32(1), None);
    }

    #[test]
    fn body_and_turret_can_turn_on_an_ally_only_with_fire_permission() {
        for kind in [KIND_INFANTRY, KIND_TANK] {
            let mut b = Battle::new(
                3,
                8,
                vec![
                    u(1, SIDE_PLAYER, kind, 1, 1),
                    u(2, SIDE_PLAYER, KIND_TANK, 1, 5),
                ],
                open_map(3, 8),
            );
            b.set_campaign(true);
            assert!(b.configure(1, armed(6, 10, 20)));
            assert!(b.configure(2, unarmed()));
            if kind == KIND_TANK {
                assert!(b.configure_turret(1, STEP_ROT8, [false; 2], [false; 2]));
                assert!(b.seed_turret(1, 0));
            } else {
                assert!(b.configure_body_turn(1, STEP_ROT8));
                assert!(b.seed_body_yaw(1, 0));
            }
            // A stale target after a team change must not authorize friendly fire.
            b.agents[0].order = Order::Attack { target: 2 };
            let hp = b.units[1].hp;
            b.tick();
            assert!(b.shots().is_empty());
            assert_eq!(b.units[1].hp, hp);
            assert!(!b.combat_may_target(0, 1));
            assert!(b.status_berserk_start(0, 80));
            let fired = (0..48).any(|_| {
                b.tick();
                b.shots().iter().any(|s| s.from == 1 && s.to == 2)
            });
            assert!(fired, "an authorized attacker must turn before firing");
        }
    }

    #[test]
    fn fire_arc_includes_its_endpoints_across_north() {
        for (guided, edge) in [(false, 2_048u16), (true, 4_096u16)] {
            for delta in [edge, edge.wrapping_neg()] {
                assert!(within_fire_arc(delta, 0, guided));
                assert!(within_fire_arc(0, delta, guided));
            }
            assert!(!within_fire_arc(edge + 1, 0, guided));
            assert!(!within_fire_arc(0, edge + 1, guided));
            assert!(!within_fire_arc(0, 32_768, guided));
        }
    }

    #[test]
    fn fixed_naval_weapon_tracks_physical_contacts_and_keeps_ground_aim_separate() {
        use crate::battle::{LocomotorKind, MOBILITY_WATER, NavalProfile, ShipRules, TARGETS_ALL};
        let mut b = Battle::new(
            9,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 3, 6),
                u(2, SIDE_ENEMY, KIND_TANK, 4, 4),
                u(3, SIDE_ENEMY, KIND_BASE, 3, 2),
            ],
            open_map(9, 9),
        );
        assert!(b.configure(
            1,
            UnitSpec {
                targets: TARGETS_ALL,
                ..armed(6, 10, 20)
            }
        ));
        assert!(b.configure(2, unarmed()));
        assert!(b.reserve_structure(3, 3, 1));
        assert!(b.set_mobility(1, MOBILITY_WATER));
        assert!(b.set_mobility(2, MOBILITY_WATER));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                ship: Some(ShipRules::new(true, 30_000, 2_000, 500)),
                naval: true,
                floats: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_locomotor(1, LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_body_yaw(1, 0));

        // Only a quarter of the way into the cell, still in the forward arc.
        let mover = &mut b.agents[1];
        mover.motion.from_x = 3;
        mover.motion.from_y = 4;
        mover.motion.stride = 12;
        mover.move_cooldown = 9;
        assert!(b.body_may_fire(0, 1));
        assert!(!b.body_facing_cell(0, 0, 4, 4));
        assert!(!b.body_may_fire(0, 2));
        assert!(b.body_facing_cell(0, 0, 3, 2));

        // During a turn, only a changed bearing starts a new arc.
        assert!(b.seed_body_yaw(1, 128));
        b.agents[0].order = Order::Guard { target: 2 };
        b.aim_turrets();
        let first = b.agents[0].body.unwrap();
        assert!(first.turning);
        assert!(b.waiting_for_drive_turn(0));
        let underway = b.agents[0].body.unwrap();
        b.aim_turrets();
        assert_eq!(b.agents[0].body.unwrap(), underway);
        b.agents[1].move_cooldown = 3;
        b.aim_turrets();
        let changed = b.agents[0].body.unwrap();
        assert_ne!(changed.desired_yaw32, first.desired_yaw32);
        assert_eq!(
            changed.desired_yaw32,
            DriveTurn::yaw_from_raw(b.contact_bearing(0, 1).unwrap())
        );
    }

    #[test]
    fn fixed_weapon_uses_selected_projectile_turn_for_unit_and_cell_fire() {
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 4),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, dual_ground_air()));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        b.agents[0].ballistics[1].turn = 1;
        assert!(b.seed_body_yaw(1, 16));
        assert!(!b.body_may_fire(0, 1));
        assert!(!b.body_facing_cell(0, 0, 1, 1));
        assert!(b.body_facing_cell(0, 1, 1, 1));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.body_may_fire(0, 1));
        assert!(b.seed_body_yaw(1, 17));
        assert!(!b.body_may_fire(0, 1));
        b.agents[0].ballistics[1].omni_fire = true;
        assert!(b.body_may_fire(0, 1));
    }

    #[test]
    fn attack_without_turret_gates_fire_on_hull_facing() {
        let mut b = Battle::new(
            3,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 6),
            ],
            open_map(3, 8),
        );
        assert!(b.configure(1, armed(6, 10, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_body_yaw(1, 0)); // north; foe is south
        b.attack(&[1], 2);
        b.tick();
        assert!(b.shots().is_empty(), "fire waits for hull aim");
        assert!(!b.body_turn_idle(1));
        let mut fired = false;
        for _ in 0..48 {
            b.tick();
            if !b.shots().is_empty() {
                fired = true;
                break;
            }
        }
        assert!(fired, "fires after hull faces the target");
        let yaw = b.body_yaw32(1).unwrap();
        let south = 180 * 32;
        assert!(
            plain_abs_yaw(yaw, south) < GATE_NORMAL || yaw == south,
            "hull near south when firing"
        );
    }

    #[test]
    fn attack_with_turret_ignores_hull_fire_gate() {
        let mut b = Battle::new(
            3,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 6),
            ],
            open_map(3, 8),
        );
        assert!(b.configure(1, armed(6, 10, 1)));
        assert!(b.configure(2, unarmed()));
        // Instant turret aim + body still north: turret gate alone decides.
        assert!(b.configure_turret(1, 0, [false, false], [false, false]));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_turret(1, 0));
        assert!(b.seed_body_yaw(1, 0));
        b.attack(&[1], 2);
        b.tick();
        // step32 0 snaps turret to desired after fire check; first tick aims only.
        b.tick();
        assert!(
            !b.shots().is_empty() || b.turret_yaw32(1).is_some(),
            "turret path remains live"
        );
        // Hull may still face north — body_may_fire must not block turret units.
        assert_eq!(b.body_yaw32(1), Some(0));
        let mut fired = false;
        for _ in 0..8 {
            if !b.shots().is_empty() {
                fired = true;
                break;
            }
            b.tick();
        }
        assert!(fired, "turret unit fires without waiting for hull");
    }

    #[test]
    fn stop_mid_drive_turn_preserves_yaw_then_resume() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(1, 0, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_body_yaw(1, 0));
        b.move_to(&[1], 5, 1);
        b.tick();
        b.tick();
        let yaw_mid = b.body_yaw32(1).unwrap();
        assert_ne!(yaw_mid, 0);
        assert_ne!(yaw_mid, 270 * 32);
        let pos = {
            let u = b.units().iter().find(|x| x.id == 1).unwrap();
            (u.x, u.y)
        };
        assert_eq!(pos, (1, 1), "still turning in place");
        b.script_stop(SIDE_PLAYER, &[1]);
        assert!(b.order_idle(1));
        assert!(b.body_turn_idle(1), "stop cancels turning flag");
        assert_eq!(b.body_yaw32(1), Some(yaw_mid), "yaw preserved");
        b.move_to(&[1], 5, 1);
        b.tick();
        let yaw_resume = b.body_yaw32(1).unwrap();
        // Continues from mid yaw toward east — not reset to north.
        assert_ne!(yaw_resume, 0, "resume does not snap north");
        assert!(
            plain_abs_yaw(yaw_resume, 270 * 32) <= plain_abs_yaw(yaw_mid, 270 * 32),
            "resume progresses toward waypoint facing"
        );
    }

    #[test]
    fn order_change_cancels_drive_turn_for_attack_reaim() {
        let mut b = Battle::new(
            8,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 6),
            ],
            open_map(8, 8),
        );
        assert!(b.configure(1, armed(6, 10, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_body_turn(1, STEP_ROT8));
        assert!(b.seed_body_yaw(1, 0));
        b.move_to(&[1], 6, 1); // east drive turn
        b.tick();
        assert!(!b.body_turn_idle(1));
        b.attack(&[1], 2); // cancels drive turn; in-range south reaim
        assert!(b.body_turn_idle(1), "attack order clears drive turning");
        b.tick();
        assert!(!b.body_turn_idle(1), "attack aim starts hull turn south");
        assert!(b.shots().is_empty());
    }
}
