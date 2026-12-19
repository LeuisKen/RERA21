//! Independent vehicle / building turret aim and fire gating for [`Battle`].
//! Parent owns `Agent::turret`, aims before `resolve_combat`, turns after, and
//! updates body yaw on cell steps. Callers bind via [`Battle::configure_turret`] /
//! [`Battle::seed_turret`]; units without a turret keep legacy fire behaviour.
//!
//! Hull / body turn (`Agent::body`) covers scripted ForceFacing plus ground-drive
//! and non-turret attack facing. Drive holds the cell step until the hull faces
//! the next waypoint (DriveLocomotor TurnTask); attack without a turret gates
//! fire on hull aim. Barrel facing is never force-synced when the hull turns.

use super::{Battle, Order};

/// Full circle in 1/32-degree units (360° × 32).
pub(super) const YAW_CIRCLE: u16 = 11_520;
/// Ordinary aim gate: strictly less than 11.25°.
const GATE_NORMAL: u16 = 360;
/// Guided (projectile ROT ≠ 0) aim gate: strictly less than 45°.
const GATE_GUIDED: u16 = 1_440;
/// Degrees → yaw32.
const YAW_PER_DEG: u16 = 32;
/// Octant → degrees (and yaw32 via `× YAW_PER_DEG`).
const DEG_PER_OCTANT: u16 = 45;

/// Live turret state for one agent. Absent ⇒ no facing gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Turret {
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
}

/// A drive turn samples a fixed arc at integer ticks. Keeping the quotient
/// and the time left avoids accumulating rounding errors in display angles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct DriveTurn {
    delta_per_tick: i16,
    remaining: u16,
}

impl DriveTurn {
    // The movement circle runs clockwise. Display yaw runs counterclockwise.
    fn heading(yaw32: u16) -> u16 {
        (((u32::from(yaw32) * 256 + 22) / 45) as u16).wrapping_neg()
    }

    fn begin(from: u16, to: u16, step32: u16) -> Self {
        // The signed half turn takes the negative arc on the movement circle.
        let diff = to.wrapping_sub(from) as i16;
        let rate = ((u32::from(step32.min(127 * 45)) * 256 + 22) / 45) as u16;
        let remaining = diff.unsigned_abs().checked_div(rate).unwrap_or(0);
        let delta_per_tick = i32::from(diff).checked_div(i32::from(remaining)).unwrap_or(0) as i16;
        Self { delta_per_tick, remaining }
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

    fn advance(&mut self) {
        self.remaining = self.remaining.saturating_sub(1);
    }

    fn sample(self, to: u16) -> u16 {
        to.wrapping_sub((self.delta_per_tick as u16).wrapping_mul(self.remaining))
    }

    fn yaw(self, desired: u16) -> u16 {
        let raw = self.sample(Self::heading(desired));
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
    drive: DriveTurn,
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
                    body_yaw32: hull,
                    yaw32: hull,
                    desired_yaw32: hull,
                    step32,
                    guided,
                    omni,
                    travel: DriveTurn::default(),
                });
            }
        }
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
                    drive: DriveTurn::default(),
                });
            }
        }
        true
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
        if self.units[i].kind != super::KIND_INFANTRY || self.units[i].hp <= 0 || (dx, dy) == (0, 0) {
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
        self.turn_hulls(side,ids,facing);
    }

    /// A worker arriving at a berth must turn in all match modes.
    pub fn face_worker(&mut self, side:u8,id:u32,facing:i32) {
        if self.winner.is_some() {return;}
        let Some(i) = self.index_of(id) else {return;};
        if self.agents[i].worker && self.agents[i].body.is_some() {
            self.turn_hulls(side,&[id],facing);
        }
    }

    fn turn_hulls(&mut self, side:u8, ids:&[u32],facing:i32) {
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
        true
    }

    /// Absolute turret facing in yaw32 (`0` north; west/south/east = `90°/180°/270° × 32`).
    pub fn turret_yaw32(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        self.agents.get(i)?.turret.map(|t| t.yaw32)
    }

    /// Absolute hull facing in yaw32 when a body-turn binding is present.
    pub fn body_yaw32(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        self.agents.get(i)?.body.map(|b| b.yaw32)
    }

    /// Keep a physical turn when replacing the destination. A scripted
    /// facing or standing attack aim yields to a new movement order.
    pub(super) fn accept_move_facing(&mut self, ui: usize) {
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
        let Some(body) = self.agents[ui].body.as_mut() else { return false };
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
        let Some(body) = self.agents[ui].body.as_mut() else { return };
        body.drive = DriveTurn::begin(
            DriveTurn::heading(body.yaw32), DriveTurn::heading(desired), body.step32,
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

    /// A fresh drive turn uses this tick for facing, even for a sub-tick
    /// angle. The first aligned check can then admit the vehicle.
    pub(super) fn prepare_drive_step(&mut self, ui: usize, dx: i32, dy: i32) -> bool {
        let rolling = self.agents[ui].motion.pace > 0;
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
        if self.is_ground_drive(ui) {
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
    /// Runs once per tick before combat so the fire gate sees pre-turn facing.
    /// Hull-only (no turret) units in range also start a body turn toward the target.
    pub(super) fn aim_turrets(&mut self) {
        for ui in 0..self.units.len() {
            if self.units[ui].hp <= 0 {
                continue;
            }
            if self.agents[ui].turret.is_some() {
                let body = self.agents[ui].turret.map(|t| t.body_yaw32).unwrap_or(0);
                let next = match self.agents[ui].order {
                    Order::Attack { target } | Order::Guard { target } => match self.index_of(target) {
                        Some(ti)
                            if self.units[ti].hp > 0
                                && self.hostile(self.units[ui].side, self.units[ti].side) =>
                        {
                            let dx = self.units[ti].x - self.units[ui].x;
                            let dy = self.units[ti].y - self.units[ui].y;
                            if dx == 0 && dy == 0 {
                                None
                            } else {
                                Some(yaw32_from_delta(dx, dy))
                            }
                        }
                        _ => Some(body),
                    },
                    Order::Move { x, y } if self.is_ground_drive(ui) => {
                        // The turret follows a new move target immediately, even
                        // while the chassis must finish the committed track.
                        let unit = &self.units[ui];
                        let delta = (x - unit.x, y - unit.y);
                        if delta == (0, 0) {
                            Some(body)
                        } else {
                            Some(yaw32_from_delta(delta.0, delta.1))
                        }
                    }
                    Order::Idle | Order::Move { .. } => Some(body),
                };
                if let (Some(yaw), Some(tur)) = (next, self.agents[ui].turret.as_mut()) {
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
            if body.drive.remaining != 0 || (body.scripted && body.turning) {
                continue;
            }
            let target = match self.agents[ui].order {
                Order::Attack { target } | Order::Guard { target } => target,
                _ => continue,
            };
            let Some(ti) = self.index_of(target) else {
                continue;
            };
            let planting = matches!(self.agents[ui].order, Order::Attack { .. })
                && self.ivan_weapon_vs(ui, ti);
            if self.units[ti].hp <= 0
                || (!planting && !self.hostile(self.units[ui].side, self.units[ti].side))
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
            if !(if planting { self.ivan_in_range(ui, ti) } else { self.in_attack_range(ui, ti, dist) }) {
                continue;
            }
            let dx = self.units[ti].x - self.units[ui].x;
            let dy = self.units[ti].y - self.units[ui].y;
            if dx == 0 && dy == 0 {
                continue;
            }
            let desired = yaw32_from_delta(dx, dy);
            let step32 = body.step32;
            let yaw_now = body.yaw32;
            if yaw_now == desired {
                if let Some(b) = self.agents[ui].body.as_mut() {
                    b.desired_yaw32 = desired;
                }
                continue;
            }
            if step32 == 0 {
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
            let travel = matches!(self.agents[ui].order, Order::Move { .. }) && self.is_ground_drive(ui);
            if let Some(tur) = self.agents[ui].turret.as_mut() {
                if travel && tur.yaw32 != tur.desired_yaw32 {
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
            body.drive = DriveTurn::default();
        }
        self.sync_turret_hull(ui, yaw);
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
        if self.is_ground_drive(ui)
            && self.agents[ui].body.is_some_and(|body| body.yaw32 != yaw)
        {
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
    /// Uses plain absolute yaw difference (not modular arc). Cooldown still tracks aim.
    pub(super) fn turret_may_fire(&self, ui: usize, ti: usize) -> bool {
        let Some(tur) = self.agents[ui].turret else {
            return true;
        };
        let Some((slot, _)) = self.select_engage_weapon(ui, ti) else {
            return true;
        };
        let slot = usize::from(slot.min(1));
        if tur.omni[slot] {
            return true;
        }
        let gate = if tur.guided[slot] {
            GATE_GUIDED
        } else {
            GATE_NORMAL
        };
        plain_abs_yaw(tur.desired_yaw32, tur.yaw32) < gate
    }

    /// Hull fire gate for units without a turret. Turret / unbound / omni ⇒ allow.
    /// Same plain-abs / ordinary gate as the non-guided turret path; judge before turn.
    pub(super) fn body_may_fire(&self, ui: usize, ti: usize) -> bool {
        if self.agents[ui].turret.is_some() {
            return true;
        }
        let Some(body) = self.agents[ui].body else {
            return true;
        };
        let dx = self.units[ti].x - self.units[ui].x;
        let dy = self.units[ti].y - self.units[ui].y;
        if dx == 0 && dy == 0 {
            return true;
        }
        let desired = yaw32_from_delta(dx, dy);
        plain_abs_yaw(desired, body.yaw32) < GATE_NORMAL
    }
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
        KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, SIDE_PLAYER, TARGETS_AIR,
        TARGETS_GROUND, Unit, UnitSpec, WeaponSpec, default_hp,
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
    fn drive_heading_uses_remaining_time_and_signed_half_turn() {
        for (octants, ticks) in [(1, 6), (2, 12), (3, 19), (4, 25)] {
            let mut arc = DriveTurn::begin(0, 8192 * octants, 5 * 45);
            assert_eq!(arc.remaining, ticks);
            arc.remaining = 0;
            assert_eq!(arc.sample(8192 * octants), 8192 * octants);
        }
        for (from, to, start, next) in [
            (0, 16384, 4, 1369), (0, 49152, 65532, 64167),
            (16384, 49152, 16366, 15056), (16385, 49152, 16402, 17712),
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
        let mut b = Battle::new(12, 18, vec![
            u(1, SIDE_PLAYER, KIND_TANK, 5, 9),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 11, 17),
        ], open_map(12, 18));
        let mut spec = armed(1, 0, 30);
        spec.speed = 7;
        assert!(b.configure(1, spec));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 225));
        assert!(b.configure_turret(1, 225, [false; 2], [false; 2]));
        b.move_to(&[1], 5, 5);
        for _ in 0..21 { b.tick(); }
        assert_eq!(b.units()[0].y, 6);
        b.move_to(&[1], 5, 12);
        for elapsed in 0..=33 {
            b.tick();
            let bin = |yaw: u16| ((yaw + 180) / 360) % 32;
            let steps = |n: u16| (n.min(25) * 16 + 12) / 25;
            assert_eq!(bin(b.turret_yaw32(1).unwrap()), (32 - steps(elapsed)) % 32);
            assert_eq!(bin(b.body_yaw32(1).unwrap()), steps(elapsed.saturating_sub(8)));
            assert_eq!(b.units()[0].y, if elapsed < 33 { 6 } else { 7 });
        }
    }

    #[test]
    fn replacing_a_drive_order_preserves_the_turn_and_skips_old_destination() {
        let mut b = Battle::new(20, 5, vec![
            u(1, SIDE_PLAYER, KIND_TANK, 9, 2),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 19, 4),
        ], open_map(20, 5));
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
                assert!(matches!(b.player_order_target(1), Some(super::super::OrderTarget::Move { x: 2, y: 2 })));
            }
            b.tick();
            assert_eq!(b.units()[0].x, 9);
            let yaw = DriveTurn::begin(0, 16384, 225);
            assert_eq!(b.body_yaw32(1), Some(DriveTurn { remaining: 12 - frame, ..yaw }.yaw(8640)));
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
