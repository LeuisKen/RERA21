//! Integer move cadence. Fixed-speed ground vehicles pay for track samples;
//! walking infantry travel between their actual spots within adjacent cells.
//! `scale == 0` keeps legacy kind / spec move periods.
//! Campaign script Panic / Unpanic doubles infantry pace once on the scaled path.
//! Drive facing holds (bound hull not yet facing the next cell) are queried here;
//! [`Battle::prepare_drive_step`] owns starting the TurnTask.
//! Compact locomotor runtime (`kind` / `zone` / `carry` / `pace` / `flags`) is owned
//! here so nested [`loco`] can bind without a separate Agent field or `battle.rs` edit.

#[path = "locomotion.rs"]
pub(super) mod loco;

mod walking;
pub(in crate::battle) use walking::offset as spot_offset;

use super::{Battle, KIND_INFANTRY, KIND_TANK, MOBILITY_LAND};

use super::projectiles::{WAVE_SCALE, mount_bearing, phase_wave};

/// Clockwise full-turn word from a map delta, with north at zero.
pub fn bearing(dx: i32, dy: i32) -> u16 {
    mount_bearing(-i64::from(dy), i64::from(dx)) as u16
}

/// Quantize once, before projecting. Negative increments floor because
/// coordinates are truncated after adding them to the map position.
pub(in crate::battle) fn displacement(heading: u16, speed: i32) -> (i32, i32) {
    let phase = (16_383 - i32::from(heading as i16)) * 16_384 / 65_534;
    let index = ((phase / 2).rem_euclid(8192) + (phase & 1)).min(8191);
    let (sin, cos) = phase_wave(index as usize);
    let axis = |v: i64| (v * i64::from(speed)).div_euclid(WAVE_SCALE) as i32;
    (axis(cos), axis(-sin))
}

/// Chassis pitch, in milliradians and milliradians per simulation step.
/// Independent of terrain, occupancy, weapon aim and the movement clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Rock {
    pitch: i16,
    rate: i16,
    loaded: bool,
}

impl Rock {
    fn crush_vehicle(&mut self) {
        // At the turning point the rate is zero for a step, but the
        // suspension is still loaded. Repeated contacts cannot restart it.
        if *self == Self::default() {
            self.rate = -50;
        }
    }

    fn approach_wall(&mut self) {
        self.loaded = true;
        self.rate = -50;
    }

    fn release_wall(&mut self) {
        self.loaded = false;
        self.rate += 20;
    }

    #[inline]
    pub(super) fn advance(&mut self) {
        if *self == Self::default() {
            return;
        }
        let old = self.pitch;
        self.pitch += self.rate;
        let limit = if self.loaded { 314 } else { 785 };
        if self.pitch.abs() > limit {
            self.pitch = self.pitch.clamp(-limit, limit);
            self.rate = 0;
        }
        if (old < 0 && self.pitch >= 0) || (old > 0 && self.pitch <= 0) {
            *self = Self::default();
        } else {
            self.rate += if old > 0 { -5 } else { 5 };
        }
    }
}

/// A parachuting foot unit remains in the cell list even when its altitude
/// requires an anti-air weapon. Only types marked as aircraft also participate
/// in the aircraft search pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Descent {
    Cell,
    Tracked,
}

/// Per-agent scaled stride + compact locomotor runtime.
/// `scale == 0` means legacy move periods.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Motion {
    /// Altitude relative to the surface below the unit, in leptons.
    pub air_height: u32,
    pub(super) descent: Option<Descent>,
    /// Remaining height above the floor while falling through a broken span.
    /// This does not reserve an aircraft cell or enable flight controls.
    pub bridge_fall: u16,
    /// One-based index into the battle's immutable jumpjet profiles.
    pub jet: u32,
    /// Per-unit body animation, retained across landing and deployment.
    pub(super) rotor_frame: u32,
    pub(super) flight_action: super::jumpjet::FlightAction,
    pub(super) jet_target_height: u32,
    pub(super) jet_leg: super::jumpjet::FlightLeg,
    /// Map-placed sentries can begin parked, even if they hover after flight.
    pub(super) parked_guard: bool,
    /// Selected by the Guard mission before the first step off the ground.
    pub(super) guard_station: Option<super::jumpjet::HoverStation>,
    /// The movement pass for which a worker is approaching a resource cell.
    pub(super) mining_approach: u32,
    /// Movement scale; 0 disables scaled strides.
    pub scale: u8,
    /// Script Panic flag (fills scale padding; no heap). Cleared on configure.
    pub panic: bool,
    pub(super) posture: super::infantry_fire::Posture,
    /// Bresenham remainder (`u16::MAX` = not primed since configure).
    pub rem: u16,
    /// Last successful step interval while cooling down.
    pub stride: u16,
    /// A foot arrival consumes its own update before the next spot is reserved.
    pub(super) walk_arrival: u32,
    /// A movement scale by itself does not supply a foot locomotor.
    pub(super) walk: Option<walking::Walk>,
    /// [`super::locomotion::LocomotorKind`] as `u8` (Foot = 0).
    pub kind: u8,
    /// [`super::locomotion::MoveZone`] as `u8` (Ground = 0).
    pub zone: u8,
    /// Fixed-speed ground Drive stores a signed track balance (`i16` bits).
    /// Other uses: inertia leptons, warp ticks, altitude or jumpjet speed.
    pub carry: u16,
    /// Kind-dependent current speed (drive/hover/jumpjet/missile) in lepton-scale units.
    pub pace: u16,
    /// Loco flags: bit0 crusher … bit6 step-pending, bit7 accelerates.
    pub flags: u8,
    /// Pre-step cell X when [`loco::FLAG_STEP_PENDING`] is set (see drive hold).
    pub from_x: i16,
    /// Pre-step cell Y when [`loco::FLAG_STEP_PENDING`] is set.
    pub from_y: i16,
    /// Source deck selection before the path updates the destination layer.
    pub from_bridge: bool,
    /// A crushable occupant shares this leg's reservation until arrival.
    /// The flag identifies the reserved physical layer, not a roster index.
    pub crush_layer: Option<bool>,
    /// Distinguishes signed track credit from other locomotor carry units
    /// across a live ground / water or ground / air mobility change.
    pub(super) track_clock: bool,
    /// Last three completed surface samples, newest first. None at rest.
    pub(super) ramp_history: Option<[u8; 3]>,
    pub(super) rock: Rock,
    pub(super) suppress_crush_tilt: bool,
    pub(super) wall_crossing: bool,
    pub(super) track: super::drive::Track,
    pub(super) sail: super::sailing::Sailing,
    /// Drive: AccelerationFactor×1000 (default 30). Hover: accel seconds.
    pub accel: u8,
    /// Hover: brake seconds. Drive unused (0).
    pub brake: u8,
    /// [`loco::WaypointKind`] as `u8`.
    pub wp: u8,
    /// Last non-zero tile speed permille (zero-rate fallback; default 0 → treat as 1000).
    pub last_tile: u16,
}

/// Unprimed remainder sentinel: next successful step loads `den - 1`.
const REM_UNPRIMED: u16 = u16::MAX;

/// Leptons for an orthogonal cell step.
const ORTHO_LEPTONS: u32 = 256;
/// Leptons for a diagonal cell step (≈ √2 × 256).
const DIAG_LEPTONS: u32 = 362;

impl Motion {
    /// Stopping cancels velocity. A fixed track also owns a signed sample
    /// balance which survives idle time until a pivot or a rejected leg.
    pub(super) fn end_run(&mut self) {
        self.pace = 0;
        if !self.track_clock {
            self.carry = 0;
        }
    }
}

impl Battle {
    /// Body-local pitch relative to the supporting surface. Negative lifts the nose.
    pub fn vehicle_pitch_mrad_at(&self, i: usize) -> i16 {
        self.agents.get(i).map_or(0, |a| a.motion.rock.pitch)
    }

    /// The route may arm two straight legs. Only a wall on the actual
    /// destination is reserved for destruction. A bend cannot bypass it.
    pub(super) fn prepare_wall_leg(&mut self, i: usize, at: (i32, i32), ground: bool) -> bool {
        self.agents[i].motion.wall_crossing = false;
        if !ground || !self.fixed_ground_drive(i) {
            return false;
        }
        let profile = self.unit_crush_profile(i);
        if !profile.crusher && !profile.omni_crusher {
            return false;
        }
        let wall = self.can_crush_wall_at(i, at.0, at.1);
        // On the final leg the forward probe continues along the entry
        // direction. It may tilt the chassis but must never remove that wall.
        let u = self.units[i];
        let (x, y) = self
            .ground_path
            .next_floor
            .unwrap_or((2 * at.0 - u.x, 2 * at.1 - u.y));
        let armed = wall || self.can_crush_wall_at(i, x, y);
        self.agents[i].motion.wall_crossing =
            armed && (wall || profile.crush_walls) && !self.agents[i].motion.suppress_crush_tilt;
        armed
    }

    /// A reservation may precede actual track contact by many steps.
    pub(super) fn check_wall_crossing(&mut self, i: usize) {
        if self.track_entered_destination(i) {
            let m = &mut self.agents[i].motion;
            m.wall_crossing = false;
            m.rock.approach_wall();
        }
    }

    /// True while the unit's locomotor is active. A path reservation alone
    /// does not start the engine and a continuous flight has no cell stride.
    pub fn locomotion_active(&self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let a = &self.agents[i];
        if self.units[i].hp <= 0 {
            return false;
        }
        if a.motion.jet != 0 {
            return self.jumpjet_in_motion(i);
        }
        if a.mobility == super::MOBILITY_FLY && self.aircraft_airborne(id) {
            return true;
        }
        (a.motion.kind == super::LocomotorKind::Drive as u8
            && a.body.is_some_and(|body| body.turning))
            || self.ground_motion_active(i)
    }

    fn ground_motion_active(&self, i: usize) -> bool {
        let a = &self.agents[i];
        if self.is_ship_drive(i) {
            a.motion.sail.animation_active()
        } else {
            a.move_cooldown != 0 && a.motion.stride != 0
        }
    }

    /// Visit a ground worker once after locomotion. The visible pose belongs
    /// to the step just processed, before this visit advances the body clock.
    /// Turning counts as movement even when the hull stays on one spot.
    pub fn advance_worker_animation(
        &mut self,
        id: u32,
        walk_rate: u32,
        idle_rate: u32,
    ) -> Option<u32> {
        let i = self.index_of(id)?;
        let agent = &self.agents[i];
        if !agent.worker
            || self.units[i].kind != KIND_TANK
            || self.units[i].hp <= 0
            || agent.motion.jet != 0
            || self.is_warped(id)
        {
            return None;
        }
        let moving = agent.body.is_some_and(|body| body.turning) || self.ground_motion_active(i);
        let step = self.tick.saturating_sub(1);
        let frame = agent.motion.rotor_frame;
        let rate = if moving { walk_rate.max(1) } else { idle_rate };
        if rate != 0 && step.is_multiple_of(rate) {
            self.agents[i].motion.rotor_frame = frame.wrapping_add(1);
        }
        (!moving).then_some(step.wrapping_add(frame))
    }

    /// Live altitude above terrain or deck, in leptons. Ground units return zero.
    pub fn air_height(&self, id: u32) -> u32 {
        self.index_of(id)
            .map_or(0, |ui| self.agents[ui].motion.air_height)
    }

    /// Height above the underlying terrain, in leptons, during bridge collapse.
    pub fn bridge_fall_height(&self, id: u32) -> Option<u32> {
        let ui = self.index_of(id)?;
        let height = self.agents[ui].motion.bridge_fall;
        (self.units[ui].hp > 0 && height != 0).then_some(u32::from(height))
    }

    /// Recent ground contacts and the suspension decide where the rounds of
    /// a vehicle start. A level vehicle at rest on its springs adds nothing.
    pub(super) fn stamp_attitudes(&self, state: &mut super::SyncStamp) {
        for (unit, agent) in self.units.iter().zip(&self.agents) {
            let ramps = agent.motion.ramp_history.filter(|ramps| *ramps != [0; 3]);
            let rock = agent.motion.rock;
            if ramps.is_none() && rock == Rock::default() {
                continue;
            }
            state.word(unit.id);
            state.optional(ramps.map(|[a, b, c]| u32::from_be_bytes([0, a, b, c])));
            state.word(u32::from(rock.pitch as u16) << 16 | u32::from(rock.rate as u16));
            state.word(rock.loaded.into());
        }
    }

    /// External flight controllers own their altitude, but cannot raise a
    /// grounded craft without claiming its air cell first.
    pub fn set_air_height(&mut self, id: u32, height: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0
            || (height != 0 && self.agents[ui].mobility != super::MOBILITY_FLY)
        {
            return false;
        }
        self.agents[ui].motion.air_height = height;
        true
    }

    /// Ground Drive shares one classification for turning and stride timing.
    pub(super) fn is_ground_drive(&self, ui: usize) -> bool {
        let a = &self.agents[ui];
        a.motion.scale == 65
            && a.motion.kind == loco::LocomotorKind::Drive as u8
            && a.motion.zone == loco::MoveZone::Ground as u8
            && a.mobility == MOBILITY_LAND
            && self.units[ui].kind == KIND_TANK
    }

    pub(super) fn fixed_ground_drive(&self, ui: usize) -> bool {
        self.is_ground_drive(ui)
            && self.agents[ui].motion.flags & loco::FLAG_ACCELERATES == 0
            && self.agents[ui].naval.ship.is_none()
    }

    /// Bind movement scale on a living unit. Resets remainder, last stride, panic,
    /// and move cooldown so the next cell step is immediate (morph / first move).
    pub fn configure_motion(&mut self, id: u32, scale: u8) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        self.cancel_crush_stride(i);
        let rem = if scale == 0 { 0 } else { REM_UNPRIMED };
        let kind = self.agents[i].motion.kind;
        let zone = self.agents[i].motion.zone;
        let flags = self.agents[i].motion.flags
            & !(loco::FLAG_STEP_PENDING)
            & (loco::FLAG_CRUSHER
                | loco::FLAG_OMNI_CRUSHER
                | loco::FLAG_CRUSH_WALLS
                | loco::FLAG_BALLOON
                | loco::FLAG_LANDABLE
                | loco::FLAG_ON_BRIDGE
                | loco::FLAG_ACCELERATES);
        let accel = self.agents[i].motion.accel;
        let brake = self.agents[i].motion.brake;
        let last_tile = self.agents[i].motion.last_tile;
        self.agents[i].motion = Motion {
            air_height: self.agents[i].motion.air_height,
            descent: self.agents[i].motion.descent,
            bridge_fall: self.agents[i].motion.bridge_fall,
            jet: self.agents[i].motion.jet,
            rotor_frame: self.agents[i].motion.rotor_frame,
            flight_action: self.agents[i].motion.flight_action,
            jet_target_height: self.agents[i].motion.jet_target_height,
            jet_leg: Default::default(),
            parked_guard: false,
            guard_station: None,
            mining_approach: 0,
            scale,
            panic: false,
            posture: self.agents[i].motion.posture,
            rem,
            stride: 0,
            walk_arrival: 0,
            walk: self.agents[i].motion.walk.map(|_| Default::default()),
            kind,
            zone,
            carry: 0,
            pace: 0,
            flags,
            from_x: 0,
            from_y: 0,
            from_bridge: false,
            crush_layer: None,
            track_clock: false,
            ramp_history: None,
            rock: self.agents[i].motion.rock,
            suppress_crush_tilt: self.agents[i].motion.suppress_crush_tilt,
            wall_crossing: false,
            track: super::drive::Track::default(),
            sail: Default::default(),
            accel,
            brake,
            wp: loco::WaypointKind::None as u8,
            last_tile,
        };
        self.agents[i].move_cooldown = 0;
        true
    }

    /// Campaign script Panic / Unpanic for same-side living infantry.
    /// Rejects non-campaign, ended battles, wrong side, dead, non-infantry, and
    /// missing ids. Flips the flag only (no stride / cooldown reset; no auto-clear).
    /// When the flag changes under a primed scaled remainder, rescales `rem` so
    /// `(rem + 1) / den` stays equivalent across the new pace denominator.
    pub fn set_script_panic(&mut self, side: u8, id: u32, panic: bool) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let u = self.units[i];
        if u.side != side || u.hp <= 0 || u.kind != KIND_INFANTRY {
            return false;
        }
        let old_panic = self.agents[i].motion.panic;
        if old_panic == panic {
            // Repeat set must not restack pace or churn rem.
            return true;
        }
        let scale = self.agents[i].motion.scale;
        let rem = self.agents[i].motion.rem;
        if scale != 0 && rem != REM_UNPRIMED {
            let base = match self.agents[i].spec {
                Some(spec) => spec.speed,
                None => 0,
            };
            let old_den = pace_den(scale, effective_speed(base, old_panic));
            let new_den = pace_den(scale, effective_speed(base, panic));
            self.agents[i].motion.rem = rescale_rem(rem, old_den, new_den);
        }
        self.agents[i].motion.panic = panic;
        if let Some(walk) = &mut self.agents[i].motion.walk {
            walk.restart_action(self.tick);
        }
        true
    }

    /// Whether unit `id` currently holds the script Panic flag.
    /// Missing ids return false (never fabricated).
    pub fn unit_panicked(&self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        self.agents[i].motion.panic
    }

    /// Last full step interval while this unit is in move cooldown.
    /// Old mode (`scale == 0`), idle / ready to step, or unknown id → 0.
    pub fn stride_ticks(&self, id: u32) -> u16 {
        let Some(i) = self.index_of(id) else {
            return 0;
        };
        let a = &self.agents[i];
        if a.motion.scale == 0 || a.move_cooldown == 0 {
            return 0;
        }
        a.motion.stride
    }

    /// Whole ticks already elapsed in the current move stride while cooling down.
    /// Equals effective stride minus remaining `move_cooldown`; 0 when idle,
    /// unknown, legacy scale, or no active stride.
    pub fn stride_age(&self, id: u32) -> u16 {
        let Some(i) = self.index_of(id) else {
            return 0;
        };
        let a = &self.agents[i];
        if a.motion.scale == 0 || a.move_cooldown == 0 {
            return 0;
        }
        let stride = a.motion.stride;
        if stride == 0 {
            return 0;
        }
        stride.saturating_sub(a.move_cooldown)
    }

    /// True when a bound hull does not yet face cell step `(dx,dy)`.
    /// Unbound bodies never block (legacy snap-on-commit). Used by drive hold and tests.
    /// Foot / Chrono / Missile skip the hold (see nested loco facing gate).
    /// Continuous turn: with momentum (`pace > 0`) and a gentle bend,
    /// the step is allowed while the hull keeps turning (Drive curve / Hover lead).
    ///
    /// When the step is allowed (`false`), stashes the current cell so
    /// [`Self::commit_move_stride`] can run crush / sub-cell / terrain hooks after
    /// `resolve_movement` writes the new coordinates (real entry; no `battle.rs` edit).
    pub(super) fn drive_facing_blocks(&mut self, ui: usize, dx: i32, dy: i32) -> bool {
        if dx == 0 && dy == 0 {
            return false;
        }
        if self.loco_facing_blocks(ui, dx, dy) {
            if self.fixed_ground_drive(ui) {
                // A pivot ends this run. Replacing the destination during
                // a committed stride, on its own, spends no track credit.
                self.agents[ui].motion.pace = 0;
                self.agents[ui].motion.carry = 0;
            }
            return true;
        }
        // A rolling bend starts on commit in note_turret_body_step.
        if let Some(u) = self.units.get(ui) {
            let a = &mut self.agents[ui];
            a.motion.from_x = u.x as i16;
            a.motion.from_y = u.y as i16;
            a.motion.from_bridge = a.motion.flags & loco::FLAG_ON_BRIDGE != 0;
            a.motion.flags |= loco::FLAG_STEP_PENDING;
            if let super::Order::Move { x, y } = a.order {
                let next = (u.x + dx, u.y + dy);
                let prior = loco::WaypointKind::from_u8(a.motion.wp);
                a.motion.wp = loco::classify_waypoint(next, (x, y), prior) as u8;
            }
        }
        false
    }

    /// After a successful cell step: set last stride and return move cooldown.
    /// `diagonal` selects the longer cell traversal.
    /// Script Panic doubles effective speed once on the scaled path (FootLocomotor).
    /// Drive/Hover inertia updates `pace`/`carry` via acceleration rules (not a fixed Δ).
    /// Applies terrain speed stretch, then crush / infantry sub-cell via pending from-cell.
    pub(super) fn commit_move_stride(&mut self, ui: usize, diagonal: bool) -> u16 {
        self.commit_travel_stride(ui, diagonal, false)
    }

    pub(super) fn commit_travel_stride(
        &mut self,
        ui: usize,
        diagonal: bool,
        coasting: bool,
    ) -> u16 {
        let ticks = if self.has_hover_travel(ui)
            && self.agents[ui].motion.flags & loco::FLAG_STEP_PENDING != 0
        {
            self.start_hover(ui)
        } else if self.is_ship_drive(ui)
            && self.agents[ui].motion.flags & loco::FLAG_STEP_PENDING != 0
        {
            self.start_ship(ui)
        } else if self.agents[ui].motion.jet != 0 {
            self.jumpjet_stride(
                ui,
                if diagonal {
                    DIAG_LEPTONS
                } else {
                    ORTHO_LEPTONS
                },
                coasting,
            )
        } else {
            self.start_stride_clock(ui, diagonal)
        };
        self.finish_cell_step(ui);
        ticks
    }

    pub(super) fn finish_cell_step(&mut self, ui: usize) {
        self.abilities.rows[ui].entered_cell_at = self.tick;
        // Crush / sub-cell / drive carry — real resolve_movement entry.
        let to = (self.units[ui].x, self.units[ui].y);
        let from = if self.agents[ui].motion.flags & loco::FLAG_STEP_PENDING != 0 {
            self.agents[ui].motion.flags &= !loco::FLAG_STEP_PENDING;
            (
                i32::from(self.agents[ui].motion.from_x),
                i32::from(self.agents[ui].motion.from_y),
            )
        } else {
            to
        };
        self.on_cell_entered(ui, from, to);
        self.advance_waypoint_after_commit(ui, to);
    }

    pub(super) fn ground_track_pace(&self, ui: usize, speed: u16) -> u16 {
        let base = (speed.min(100) * 256 / 100).min(255);
        self.drive_track_pace(ui, self.veteran_speed_at(ui).apply_u16(base))
    }

    /// Account for one step at the destination. A restored passenger already
    /// owns a sub-cell and needs the clock without a second cell-entry event.
    pub(super) fn start_stride_clock(&mut self, ui: usize, diagonal: bool) -> u16 {
        let scale = self.agents[ui].motion.scale;
        let raw_speed = self.agents[ui].spec.map_or(0, |s| s.speed);
        let track_clock = raw_speed > 0 && self.fixed_ground_drive(ui);
        let motion = &mut self.agents[ui].motion;
        if motion.track_clock != track_clock {
            motion.track_clock = track_clock;
            motion.track.handoff_tick = 0;
            motion.pace = 0;
            motion.carry = 0;
        }
        if track_clock {
            // Convert the type speed first. Rank and terrain act on the
            // resulting per-tick value, never on a rounded cell interval.
            let pace = self.ground_track_pace(ui, raw_speed);
            let motion = &mut self.agents[ui].motion;
            // A successful admission spends the current tick immediately,
            // including the tick on which a pivot finishes. Consecutive
            // legs share the payment that just finished the previous leg.
            let entering = motion.flags & loco::FLAG_STEP_PENDING != 0;
            let fresh = entering && motion.track.handoff_tick != self.tick;
            let (ticks, balance) = motion.track.start_leg(motion.carry as i16, pace, diagonal);
            motion.track.paid_on_entry = fresh;
            let remaining = ticks - u16::from(fresh);
            motion.track.handoff_tick = if entering {
                self.tick.saturating_add(u32::from(remaining))
            } else {
                0
            };
            motion.carry = balance as u16;
            motion.pace = pace;
            motion.stride = ticks;
            return remaining;
        }
        let kind = loco::LocomotorKind::from_u8(self.agents[ui].motion.kind);
        let inertia = matches!(
            kind,
            loco::LocomotorKind::Drive | loco::LocomotorKind::Hover
        ) && (self.agents[ui].motion.flags & loco::FLAG_ACCELERATES != 0
            || self.agents[ui].motion.pace > 0
            || self.agents[ui].motion.carry > 0);

        let ticks = if scale == 0 {
            // 零倍率 (scale==0): legacy kind/spec periods. Panic doubling stays on the
            // scaled path only — verified against FootLocomotor when scale is bound.
            self.agents[ui].motion.stride = 0;
            if inertia {
                self.apply_inertia_pace(ui);
            }
            self.unit_move_period(ui)
        } else if inertia {
            self.commit_inertia_stride(ui, scale, diagonal)
        } else {
            let mut speed = raw_speed;
            // Veteran FASTER multiplies tile speed (baseline MoveTrait).
            if speed > 0 {
                speed = self.veteran_speed_at(ui).apply_u16(speed);
            }
            if self.agents[ui].motion.panic {
                speed = speed.saturating_mul(2);
            }
            if speed == 0 {
                self.agents[ui].motion.stride = 0;
                self.unit_move_period(ui)
            } else {
                let ticks = take_stride(&mut self.agents[ui].motion.rem, scale, speed, diagonal);
                self.agents[ui].motion.stride = ticks;
                ticks
            }
        };

        // Terrain permille stretch when scaled (zero-rate uses last_tile fallback).
        if ticks != 0 && scale != 0 {
            let permille = self.tile_speed_permille(ui);
            let stretched = crate::movement::stretch_ticks(ticks, permille);
            self.agents[ui].motion.stride = stretched;
            stretched
        } else {
            ticks
        }
    }

    /// Drive/Hover scaled stride: accelerate pace, spend carry, Bresenham rem.
    fn commit_inertia_stride(&mut self, ui: usize, scale: u8, diagonal: bool) -> u16 {
        let speed = self.apply_inertia_pace(ui);
        if speed == 0 {
            self.agents[ui].motion.stride = 0;
            return self.unit_move_period(ui);
        }
        let carry = self.agents[ui].motion.carry;
        if carry > 0 {
            let (ticks, next_carry) = crate::movement::inertia_cell_ticks(speed, carry, diagonal);
            self.agents[ui].motion.carry = next_carry;
            let _ = take_stride(&mut self.agents[ui].motion.rem, scale, speed, diagonal);
            let ticks = ticks.max(1);
            self.agents[ui].motion.stride = ticks;
            return ticks;
        }
        let ticks = take_stride(&mut self.agents[ui].motion.rem, scale, speed, diagonal);
        let cost = crate::movement::cell_leptons(diagonal);
        if ticks <= 1 {
            let budget = u32::from(speed);
            if budget > cost {
                self.agents[ui].motion.carry =
                    (budget.saturating_sub(cost)).min(u32::from(u16::MAX)) as u16;
            }
        }
        self.agents[ui].motion.stride = ticks;
        ticks
    }

    /// Update Drive/Hover `pace` from acceleration rules; returns effective speed.
    pub(super) fn apply_inertia_pace(&mut self, ui: usize) -> u16 {
        let mut base = match self.agents[ui].spec {
            Some(spec) => spec.speed,
            None => 0,
        };
        if base > 0 {
            base = self.veteran_speed_at(ui).apply_u16(base);
        }
        if self.agents[ui].motion.panic {
            base = base.saturating_mul(2);
        }
        if base == 0 {
            self.agents[ui].motion.pace = 0;
            return 0;
        }
        let kind = loco::LocomotorKind::from_u8(self.agents[ui].motion.kind);
        let wp = loco::WaypointKind::from_u8(self.agents[ui].motion.wp);
        let accelerates = self.agents[ui].motion.flags & loco::FLAG_ACCELERATES != 0;
        let pace = match kind {
            loco::LocomotorKind::Hover => {
                let accel_secs = u16::from(self.agents[ui].motion.accel.max(1));
                let brake_secs = u16::from(self.agents[ui].motion.brake.max(1));
                let accel = loco::hover_rate(base, accel_secs);
                let decel = loco::hover_rate(base, brake_secs);
                let cur = self.agents[ui].motion.pace;
                match wp {
                    loco::WaypointKind::Single => (base / 2).max(1),
                    loco::WaypointKind::End => cur.saturating_sub(decel).max(1),
                    loco::WaypointKind::Start => accel.min(base),
                    _ => cur.saturating_add(accel).min(base),
                }
            }
            loco::LocomotorKind::Drive if accelerates => {
                let cur = self.agents[ui].motion.pace;
                // accel byte = AccelerationFactor×1000; 0 with flag = 零倍率 (no ramp).
                let factor = u16::from(self.agents[ui].motion.accel);
                match wp {
                    loco::WaypointKind::Single => (base / 2).max(1),
                    loco::WaypointKind::End => loco::drive_decelerate(base, 500),
                    loco::WaypointKind::Start => loco::drive_accelerate(0, base, factor, 1000),
                    _ => loco::drive_accelerate(cur, base, factor, 1000),
                }
            }
            loco::LocomotorKind::Drive => base,
            _ => base,
        };
        self.agents[ui].motion.pace = pace;
        pace
    }

    fn advance_waypoint_after_commit(&mut self, ui: usize, at: (i32, i32)) {
        let kind = loco::LocomotorKind::from_u8(self.agents[ui].motion.kind);
        if !matches!(
            kind,
            loco::LocomotorKind::Drive | loco::LocomotorKind::Hover
        ) {
            return;
        }
        let a = &mut self.agents[ui];
        match a.order {
            super::Order::Move { x, y } if at != (x, y) => return,
            super::Order::Attack { .. }
            | super::Order::AttackGround { .. }
            | super::Order::Repair { .. }
                if a.motion.track_clock =>
            {
                // A chase can continue straight through the next centre.
            }
            _ => a.motion.end_run(),
        }
        a.motion.wp = loco::WaypointKind::None as u8;
    }
}

/// A straight run pays seven units per sample, including its terminal
/// sample. The budget must strictly exceed the cost to take a sample.
/// At the terminal the shorter axial gap refunds five units and the
/// longer diagonal gap charges three. A diagonal can leave a debt of two.
pub(super) fn drive_track_stride(balance: i16, pace: u16, diagonal: bool) -> (u16, i16) {
    let (samples, adjustment) = if diagonal { (32, -3) } else { (24, 5) };
    track_budget(balance, pace, samples * 7, adjustment)
}

pub(super) fn track_budget(balance: i16, pace: u16, cost: i32, adjustment: i32) -> (u16, i16) {
    let budget = i32::from(balance);
    let rate = i32::from(pace);
    let ticks = (cost - budget).max(0) / rate + 1;
    let next = budget + ticks * rate - cost + adjustment;
    // The cell scheduler can commit at most one cell in a tick. Discard
    // excess whole strides at extreme speeds rather than banking them.
    (ticks as u16, next.min(cost) as i16)
}

/// Absolute shortest yaw32 arc on the 11520-unit circle.
#[inline]
fn yaw32_arc_abs(from: u16, to: u16) -> u16 {
    const CIRCLE: u16 = 11_520;
    let a = from % CIRCLE;
    let b = to % CIRCLE;
    let raw = a.abs_diff(b);
    raw.min(CIRCLE.saturating_sub(raw))
}

/// Effective move speed after an optional single Panic doubling.
fn effective_speed(base: u16, panic: bool) -> u16 {
    if panic { base.saturating_mul(2) } else { base }
}

/// Bresenham denominator `min(speed, scale) * 256` (0 when pace is 0).
fn pace_den(scale: u8, speed: u16) -> u32 {
    let pace = u32::from(speed.min(u16::from(scale)));
    pace.saturating_mul(ORTHO_LEPTONS)
}

/// Keep fractional phase `(rem + 1) / old_den` when the pace denominator changes.
/// Unprimed / zero dens leave `rem` untouched.
fn rescale_rem(rem: u16, old_den: u32, new_den: u32) -> u16 {
    if rem == REM_UNPRIMED || old_den == 0 || new_den == 0 || old_den == new_den {
        return rem;
    }
    let mapped = (u32::from(rem) + 1).saturating_mul(new_den) / old_den;
    mapped.saturating_sub(1) as u16
}

/// One successful cell: accumulate `distance * scale` against `pace * 256`.
/// Successive intervals share one remainder so N steps total
/// `ceil(sum(distance) * scale / (pace * 256))` (no per-step re-rounding).
pub(super) fn take_stride(rem: &mut u16, scale: u8, speed: u16, diagonal: bool) -> u16 {
    let scale = u16::from(scale);
    let pace = speed.min(scale);
    if pace == 0 {
        return 0;
    }
    let dist = if diagonal {
        DIAG_LEPTONS
    } else {
        ORTHO_LEPTONS
    };
    let den = u32::from(pace).saturating_mul(ORTHO_LEPTONS);
    if den == 0 {
        return 0;
    }
    let add = dist.saturating_mul(u32::from(scale));
    if *rem == REM_UNPRIMED {
        // den ∈ [256, 255·256]; den − 1 fits u16.
        *rem = (den - 1) as u16;
    }
    let sum = u32::from(*rem).saturating_add(add);
    let ticks = (sum / den) as u16;
    *rem = (sum % den) as u16;
    ticks
}

#[cfg(test)]
mod tests {
    use super::super::{
        Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, Quarters, SIDE_ENEMY, SIDE_NEUTRAL,
        SIDE_PLAYER, TARGETS_ALL, Unit, UnitSpec, default_hp,
    };
    use super::{DIAG_LEPTONS, ORTHO_LEPTONS, rescale_rem, take_stride};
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

    fn open_map(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn mobile_spec(speed: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: 3 * 256,
            damage: 12,
            rof: 8,
            speed,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn ground_vehicle(speed: u16, hp: i32) -> Battle {
        let mut tank = u(1, SIDE_PLAYER, KIND_TANK, 1, 1);
        tank.hp = hp;
        let mut b = Battle::new(
            16,
            16,
            vec![tank, u(2, SIDE_ENEMY, KIND_BASE, 15, 15)],
            open_map(16, 16),
        );
        assert!(b.configure(1, mobile_spec(speed)));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_locomotor(1, super::loco::LocomotorKind::Drive));
        assert!(b.configure_drive_accel(1, false, 30));
        b
    }

    fn wall_run(tilt: bool, end: i32) -> Battle {
        let mut b = ground_vehicle(4, 100);
        let mut grid = crate::map::terrain::Grid::default();
        grid.resize(16, 16);
        assert!(b.bind_terrain(grid));
        assert!(b.configure_loco_flags(1, true, true, true, false, false));
        assert!(b.set_tilts_when_crushing(1, tilt));
        assert!(b.field_add_overlay(crate::battle::FieldOverlay {
            x: 3,
            y: 1,
            overlay_id: 2,
            value: 0,
            wall_hp: 300,
        }));
        assert_eq!(b.order_move(&[1], end, 1, false), 1);
        b
    }

    #[test]
    fn wall_contact_uses_two_crossings_and_one_recoil() {
        for tilt in [true, false] {
            let mut b = wall_run(tilt, 5);
            let mut pitches = alloc::vec::Vec::new();
            let mut destroyed = None;
            for step in 0..55 {
                b.tick();
                let wall = b.terrain_grid().unwrap().get(3, 1).unwrap().wall;
                assert_eq!(wall, !b.field_overlays().is_empty());
                if !wall {
                    destroyed.get_or_insert(step);
                }
                pitches.push(b.vehicle_pitch_mrad_at(0));
            }
            let hit = destroyed.unwrap();
            if tilt {
                assert_eq!(
                    &pitches[hit - 8..=hit + 4],
                    &[
                        -250, -295, -314, -309, -299, -284, -264, -239, -209, -154, -94, -29, 0
                    ]
                );
            } else {
                assert!(pitches[..=hit].iter().all(|&p| p == 0));
                assert_eq!(&pitches[hit + 1..=hit + 7], &[20, 45, 65, 80, 90, 95, 95]);
            }
            assert_eq!(pitches.last(), Some(&0));
        }
    }

    #[test]
    fn approaching_a_wall_is_not_permission_to_destroy_it() {
        for stop in [false, true] {
            let mut b = wall_run(true, if stop { 5 } else { 2 });
            let mut lifted = false;
            let mut cancelled = false;
            for _ in 0..50 {
                b.tick();
                lifted |= b.vehicle_pitch_mrad_at(0) < 0;
                if stop && !cancelled && b.agents[0].motion.crush_layer.is_some() {
                    assert!(b.interrupt_move(1));
                    cancelled = true;
                }
            }
            assert!(lifted);
            assert_eq!(stop, cancelled);
            assert_eq!(b.vehicle_pitch_mrad_at(0), 0);
            assert_eq!(b.units[0].x, 2);
            assert_eq!(b.field_overlays().len(), 1);
            assert!(b.terrain_grid().unwrap().get(3, 1).unwrap().wall);
        }
    }

    #[test]
    fn another_contact_does_not_restart_pitch_even_at_the_apex() {
        let mut rock = super::Rock::default();
        rock.crush_vehicle();
        let mut uninterrupted = rock;
        for _ in 0..21 {
            rock.crush_vehicle();
            rock.advance();
            uninterrupted.advance();
            assert_eq!(rock, uninterrupted);
        }
        assert_eq!(rock, Default::default());
        rock.crush_vehicle();
        rock.advance();
        assert_eq!(rock.pitch, -50);
    }

    #[test]
    fn crushing_waits_for_track_contact_across_speeds_and_rebuilds() {
        for speed in [4, 8, 14] {
            let mut b = crush_leg(speed);
            let remaining = b.agents[0].move_cooldown;
            for _ in 1..remaining {
                assert!(b.surface_position_at(0).0[0] < 256);
                assert_eq!(b.units[1].hp, default_hp(KIND_TANK));
                assert_eq!(b.abilities.rows[0].veteran.xp, 0);
                assert_eq!(b.agents[0].motion.rock, Default::default());
                b.tick();
            }
            assert_eq!(b.units[1].hp, default_hp(KIND_TANK));
            b.tick();
            assert_eq!(b.surface_position_at(0).0[0], 256);
            assert!(b.index_of(2).is_none());
            assert_eq!(b.abilities.rows[0].veteran.xp, 20);
            assert_eq!(b.deck_mark(1, false), 1);
            assert!(b.occ_covered.is_empty());
            assert_eq!(b.vehicle_pitch_mrad_at(0), 0);
            b.tick();
            assert_eq!(b.vehicle_pitch_mrad_at(0), -50);
            assert_eq!(b.abilities.rows[0].veteran.xp, 20);
        }
    }

    fn crush_leg(speed: u16) -> Battle {
        use crate::battle::{LocomotorKind, UnitAbilityBind};
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            UnitSpec {
                targets: 0,
                damage: 0,
                ..mobile_spec(speed)
            }
        ));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_locomotor(1, LocomotorKind::Drive));
        assert!(b.configure_drive_accel(1, false, 30));
        for (id, cost) in [(1, 100), (2, 320)] {
            assert!(b.configure_abilities(
                id,
                UnitAbilityBind {
                    trainable: true,
                    cost,
                    ..Default::default()
                }
            ));
        }
        assert!(b.configure_loco_flags(1, true, true, true, false, false));
        assert_eq!(b.order_force_move(&[1], 1, 0, false), 1);
        b.tick();
        assert_eq!(b.agents[0].motion.crush_layer, Some(false));
        assert!(b.agents[0].move_cooldown > 1);
        b.rebuild_occupancy();
        assert_eq!(b.deck_mark(1, false), 1);
        assert_eq!(b.occ_covered.get(&1), Some(&2));
        b
    }

    #[test]
    fn cancelled_crush_preserves_the_other_vehicle_and_its_mark() {
        for interrupt in [true, false] {
            let mut b = crush_leg(6);
            if interrupt {
                assert!(b.interrupt_move(1));
            } else {
                assert!(b.status_set_invulnerable(2, 100));
            }
            for _ in 0..24 {
                b.tick();
                assert_eq!(b.agents[0].motion.rock, Default::default());
            }
            assert_eq!(b.units[1].hp, default_hp(KIND_TANK));
            assert_eq!(b.abilities.rows[0].veteran.xp, 0);
            assert_eq!((b.deck_mark(0, false), b.deck_mark(1, false)), (1, 2));
            assert!(b.occ_covered.is_empty());
        }
        let mut b = crush_leg(6);
        b.units[0].hp = 0;
        b.tick();
        assert_eq!(b.units[0].id, 2);
        assert_eq!(b.deck_mark(1, false), 1);
        assert!(b.occ_covered.is_empty());
    }

    #[test]
    fn escaping_before_contact_releases_the_covered_mark() {
        let mut b = crush_leg(6);
        b.agents[1].order = super::super::Order::Move { x: 2, y: 0 };
        for _ in 0..24 {
            b.tick();
        }
        assert_eq!(b.units[1].hp, default_hp(KIND_TANK));
        assert_eq!(b.abilities.rows[0].veteran.xp, 0);
        assert_eq!((b.deck_mark(1, false), b.deck_mark(2, false)), (1, 2));
        assert!(b.occ_covered.is_empty());
    }

    #[test]
    fn sight_advances_on_arrival_even_when_the_next_stride_starts_immediately() {
        let mut b = ground_vehicle(7, 100);
        let mut grid = crate::map::terrain::Grid::default();
        grid.resize(16, 16);
        grid.get_mut(1, 1).unwrap().z = 2;
        grid.get_mut(2, 1).unwrap().z = 3;
        grid.get_mut(3, 1).unwrap().z = 3;
        assert!(b.bind_terrain(grid));
        b.move_to(&[1], 3, 1);
        b.tick();
        assert_eq!(b.stride_age(1), 1);
        for _ in 1..b.stride_ticks(1) {
            assert_eq!(b.units()[0].x, 2);
            assert_eq!(b.sight_origin(0), Some([1, 1, 208]));
            b.tick();
        }
        assert_eq!(b.units()[0].x, 3);
        assert_eq!(b.sight_origin(0), Some([2, 1, 312]));
        for _ in 0..b.stride_ticks(1) {
            b.tick();
        }
        assert_eq!(b.sight_origin(0), Some([3, 1, 312]));
    }

    #[test]
    fn ground_drive_first_and_continuous_cell_times() {
        for (dy, expected) in [(0, [10, 10, 10, 9, 10, 9]), (1, [14, 13, 13, 14, 13, 13])] {
            let mut b = ground_vehicle(7, 100);
            b.move_to(&[1], 7, 1 + 6 * dy);
            b.tick();
            for (n, interval) in expected.into_iter().enumerate() {
                let pos = (2 + n as i32, 1 + (n as i32 + 1) * dy);
                assert_eq!(b.stride_ticks(1), interval);
                for elapsed in u16::from(n == 0)..interval {
                    let tank = b.units()[0];
                    assert_eq!((tank.x, tank.y), pos);
                    assert_eq!(b.stride_age(1), elapsed);
                    b.tick();
                }
            }
            assert_eq!(b.stride_ticks(1), 0);
            // Six cells paid at speed 17, including the terminal adjustment.
            assert_eq!(
                b.agents[0].motion.carry as i16,
                if dy == 0 { 8 } else { -2 }
            );
            assert_eq!(b.agents[0].motion.pace, 0);
        }
    }

    #[test]
    fn rendered_drive_joins_consecutive_cells_without_pauses_or_jumps() {
        for dy in [0, 1] {
            let mut b = ground_vehicle(7, 100);
            b.move_to(&[1], 7, 1 + 6 * dy);
            let mut previous = (256, 256);
            for _ in 0..100 {
                b.tick();
                let Some(samples) = b.drive_samples(1) else {
                    break;
                };
                let u = b.units()[0];
                let [from, to] = samples
                    .offsets
                    .map(|(x, y)| (u.x * 256 + i32::from(x), u.y * 256 + i32::from(y)));
                assert_eq!(from, previous, "discontinuity at tick {}", b.tick_count());
                let distance = to.0 - from.0;
                assert_eq!(to.1 - from.1, dy * distance);
                let ticks = b.stride_ticks(1) - u16::from(u.x == 2);
                let ideal = 256 / i32::from(ticks);
                assert!((ideal..=ideal + 1).contains(&distance));
                previous = to;
            }
            assert_eq!(previous, (7 * 256, (1 + 6 * dy) * 256));
        }
    }

    #[test]
    fn fixed_track_pays_on_admission_and_once_per_tick_through_a_handoff() {
        for (facing, turn) in [(64, 0), (192, 25)] {
            let mut b = ground_vehicle(6, 100);
            assert!(b.configure_body_turn(1, 5 * 45));
            assert!(b.seed_body_yaw(1, facing));
            b.move_to(&[1], 12, 1);
            for _ in 0..turn {
                b.tick();
                assert_eq!(b.surface_position(1).unwrap().0[0], 256);
            }
            for (tick, x) in [(1, 23), (2, 47), (3, 70), (11, 253), (12, 282), (13, 306)] {
                while b.tick_count() < turn + tick {
                    b.tick();
                }
                assert_eq!(b.surface_position(1).unwrap().0[0], 256 + x, "step {tick}");
                if tick == 2 {
                    b.move_to(&[1], 14, 1);
                    b.move_to(&[1], 13, 1);
                }
            }
        }
    }

    #[test]
    fn diagonal_restarts_retain_sample_credit_without_banking_idle_ticks() {
        let mut b = ground_vehicle(5, 100);
        for (cell, offset, wait) in [(1, 13, 10), (2, 14, 13), (3, 16, 2)] {
            b.move_to(&[1], cell + 1, cell + 1);
            b.tick();
            assert_eq!(b.surface_position(1).unwrap().0[0], cell * 256 + offset);
            for _ in 1..19 {
                b.tick();
            }
            assert_eq!(b.surface_position(1).unwrap().0[0], (cell + 1) * 256);
            b.stop(&[1]);
            for _ in 0..wait {
                b.tick();
            }
            assert_eq!(b.agents[0].motion.carry, cell as u16);
            assert_eq!(b.agents[0].motion.pace, 0);
        }
    }

    #[test]
    fn diagonal_restarts_settle_debt_and_failed_admissions_discard_it() {
        let mut b = ground_vehicle(6, 100);
        b.move_to(&[1], 2, 2);
        for _ in 0..20 {
            b.tick();
        }
        assert_eq!(b.agents[0].motion.carry as i16, -2);
        b.move_to(&[1], 3, 3);
        b.tick();
        assert_eq!(b.stride_ticks(1), 16);
        for _ in 0..20 {
            b.tick();
        }
        assert_eq!(b.agents[0].motion.carry, 11);
        assert!(b.apply_path_wrap(1, super::super::routes::PathWrapResult::Blocked));
        assert_eq!(b.agents[0].motion.carry, 0);
    }

    #[test]
    fn ground_drive_strict_terminal_cost_and_signed_debt() {
        // 168 is insufficient to pay the last axial point. 169 pays
        // for the entire track and leaves one plus the five-unit refund.
        assert_eq!(super::drive_track_stride(0, 1, false), (169, 6));
        assert_eq!(super::drive_track_stride(0, 1, true), (225, -2));
        let mut b = ground_vehicle(6, 100);
        b.move_to(&[1], 6, 6);
        b.tick();
        assert_eq!(b.stride_ticks(1), 15);
        assert_eq!(b.agents[0].motion.carry as i16, -2);
        for _ in 0..15 {
            b.tick();
        }
        assert_eq!(b.stride_ticks(1), 16);
        assert_eq!(b.agents[0].motion.carry, 11);
    }

    #[test]
    fn ground_drive_retarget_keeps_credit_until_a_pivot_or_stop() {
        let mut b = ground_vehicle(7, 100);
        assert!(b.configure_body_turn(1, 5 * 45));
        assert!(b.seed_body_yaw(1, 64));
        b.move_to(&[1], 10, 1);
        b.tick();
        assert_eq!(b.agents[0].motion.carry, 7);
        b.move_to(&[1], 11, 1);
        for _ in 0..10 {
            b.tick();
        }
        assert_eq!(b.units()[0].x, 3);
        assert_eq!(b.agents[0].motion.carry, 14);
        b.move_to(&[1], 0, 1);
        assert_eq!(b.agents[0].motion.carry, 14);
        for _ in 0..10 {
            b.tick();
        }
        assert_eq!(b.units()[0].x, 3);
        assert_eq!(b.agents[0].motion.carry, 0);
        assert_eq!(b.agents[0].motion.pace, 0);
    }

    #[test]
    fn crate_contact_follows_the_last_cell_handoff_for_all_three_sources() {
        use crate::battle::{PowerupKind, PowerupWeight};
        for source in 0..3 {
            let mut b = ground_vehicle(7, 100);
            b.field_set_powerups(&[PowerupWeight {
                kind: PowerupKind::Money,
                data: 2000,
                shares: 1,
                water_ok: false,
            }]);
            assert!(match source {
                0 => b.field_seed_crate(5, 1, Some(PowerupKind::Money), false, Some(5000)),
                1 => b.field_spawn_scripted_crate(5, 1, PowerupKind::Money, false, false),
                _ => b.field_spawn_random_crate(5, 1, false, true),
            });
            b.move_to(&[1], 5, 1);
            for _ in 0..29 {
                b.tick();
                assert_eq!(b.field_crates().len(), 1);
            }
            let x = b.surface_position(1).unwrap().0[0];
            assert_eq!(x - 256, 765);
            b.tick();
            assert!(b.field_crates().is_empty());
            assert_eq!(b.units()[0].x, 5);
            assert!(b.surface_position(1).unwrap().0[0] < 5 * 256);
            let mut grants = alloc::vec::Vec::new();
            b.field_drain_crate_grants(&mut grants);
            assert_eq!(grants.len(), 1);
            assert_eq!(grants[0].kind, PowerupKind::Money);
            if source == 0 {
                assert_eq!(grants[0].data, 5000);
            } else {
                assert!((2000..=2900).contains(&grants[0].data));
            }
        }
    }

    #[test]
    fn crate_speed_applies_to_the_first_paid_sample_of_the_prize_leg() {
        use crate::battle::{CombatVisualKind, PowerupKind};
        for facing in [64, 192] {
            let mut b = ground_vehicle(7, 100);
            assert!(b.configure_body_turn(1, 225));
            assert!(b.seed_body_yaw(1, facing));
            assert!(b.field_spawn_crate(2, 1, PowerupKind::Speed, 2000, false, false));
            b.move_to(&[1], 3, 1);
            for _ in 0..32 {
                b.tick();
                if b.units()[0].x == 2 {
                    break;
                }
                assert_eq!(b.field_peek_crate(2, 1), Some(PowerupKind::Speed));
                assert_eq!(b.field_crate_bonuses(1).speed_1000, 1000);
            }
            assert_eq!(b.units()[0].x, 2);
            assert_eq!(b.field_peek_crate(2, 1), None);
            assert_eq!(b.agents[0].motion.track.speed(), 34);
            assert_eq!(b.stride_ticks(1), 5);
            let mut visuals = b
                .combat_visuals()
                .iter()
                .filter(|e| e.kind == CombatVisualKind::CratePickup(PowerupKind::Speed));
            let event = visuals.next().unwrap();
            assert_eq!((event.x, event.y), (2, 1));
            assert!(visuals.next().is_none());
        }
    }

    fn bending_vehicle() -> Battle {
        let mut blocked = vec![true; 24];
        for (x, y) in [(0, 0), (1, 0), (2, 1), (3, 1), (4, 2), (5, 3)] {
            blocked[y * 6 + x] = false;
        }
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 5, 3),
            ],
            blocked,
        );
        assert!(b.configure(1, mobile_spec(7)));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 225));
        assert!(b.seed_body_yaw(1, 64));
        b.move_to(&[1], 4, 2);
        b
    }

    #[test]
    fn crate_vehicle_reserves_a_bend_exit_before_the_second_leg() {
        use crate::battle::PowerupKind;
        let mut b = bending_vehicle();
        assert!(b.field_seed_crate(2, 1, Some(PowerupKind::Unit), false, None));
        for _ in 0..9 {
            b.tick();
            assert!(b.agents[0].motion.track.bending());
            assert_eq!(b.field_peek_crate(2, 1), Some(PowerupKind::Unit));
        }
        b.tick();
        assert!(!b.agents[0].motion.track.bending());
        assert_eq!((b.units()[0].x, b.units()[0].y), (1, 0));
        assert_eq!(b.field_peek_crate(2, 1), None);
        assert!(!b.field_seed_crate(2, 1, Some(PowerupKind::Money), false, None));
        let mut grants = alloc::vec::Vec::new();
        b.field_drain_crate_grants(&mut grants);
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].kind, PowerupKind::Unit);
        assert!(b.reinforce(u(3, SIDE_PLAYER, KIND_TANK, 2, 1)));
    }

    #[test]
    fn ground_drive_retarget_during_a_bend_keeps_its_exit_but_not_the_rest_of_the_path() {
        let mut b = bending_vehicle();
        b.tick();
        assert_eq!(b.stride_ticks(1), 10);
        assert!(b.agents[0].motion.track.bending());
        b.move_to(&[1], 0, 0);
        assert_eq!(b.stride_age(1), 1);
        for _ in 1..10 {
            b.tick();
        }
        assert_eq!((b.units()[0].x, b.units()[0].y), (2, 1));
        assert_eq!(b.stride_ticks(1), 13);
        assert!(b.agents[0].motion.track.exiting());
        for _ in 0..13 {
            assert_eq!(b.sight_origin(0), Some([0, 0, 0]));
            b.tick();
        }
        assert_eq!(b.sight_origin(0), Some([2, 1, 0]));
        assert!(!b.agents[0].motion.track.bending());
        assert_eq!((b.units()[0].x, b.units()[0].y), (2, 1));
        assert!(matches!(
            b.agents[0].order,
            super::super::Order::Move { x: 0, y: 0 }
        ));
    }

    #[test]
    fn ground_drive_uses_destination_grade_and_damage_before_rounding() {
        use crate::map::terrain::{Grid, LandKind};
        for (hp, expected_pace, expected_ticks) in [(51, 16, 11), (50, 12, 15)] {
            let mut b = ground_vehicle(7, hp);
            let mut grid = Grid::default();
            grid.resize(16, 16);
            grid.get_mut(1, 1).unwrap().z = 1;
            grid.get_mut(2, 1).unwrap().land = LandKind::Beach;
            assert!(b.bind_terrain(grid));
            b.move_to(&[1], 3, 1);
            b.tick();
            assert_eq!((b.units()[0].x, b.units()[0].y), (2, 1));
            assert_eq!(b.agents[0].motion.pace, expected_pace);
            assert_eq!(b.stride_ticks(1), expected_ticks);
        }
    }

    #[test]
    fn ground_drive_clock_is_isolated_from_other_locomotors() {
        use super::loco::LocomotorKind;
        let mut b = ground_vehicle(6, 100);
        assert_eq!(b.start_stride_clock(0, true), 15);
        assert!(b.set_mobility(1, super::super::MOBILITY_WATER));
        assert!(!b.is_ground_drive(0));
        assert_eq!(b.start_stride_clock(0, false), 11);
        assert_eq!(b.agents[0].motion.carry, 0);
        assert!(b.set_mobility(1, super::super::MOBILITY_LAND));
        assert_eq!(b.start_stride_clock(0, true), 15);
        assert!(b.configure_drive_accel(1, true, 30));
        assert!(!b.fixed_ground_drive(0));
        assert_eq!(b.agents[0].motion.carry, 0);
        assert_eq!(b.agents[0].motion.pace, 0);
        assert!(b.configure_drive_accel(1, false, 30));
        for kind in [
            LocomotorKind::Hover,
            LocomotorKind::Chrono,
            LocomotorKind::Foot,
        ] {
            assert!(b.configure_locomotor(1, kind));
            assert!(b.configure_motion(1, 65));
            assert!(!b.is_ground_drive(0));
            assert_eq!(b.start_stride_clock(0, false), 11);
        }
        assert!(b.configure_locomotor(1, LocomotorKind::Drive));
        assert!(b.configure_motion(1, 100));
        assert!(!b.is_ground_drive(0));
        assert_eq!(b.start_stride_clock(0, false), 17);
    }

    fn ceil_total(distances: &[u32], scale: u8, speed: u16) -> u32 {
        let scale_u = u32::from(scale);
        let pace = u32::from(speed.min(u16::from(scale)));
        let den = pace * ORTHO_LEPTONS;
        let mut sum_d = 0u32;
        for &d in distances {
            sum_d = sum_d.saturating_add(d);
        }
        let num = sum_d.saturating_mul(scale_u);
        num.div_ceil(den)
    }

    #[test]
    fn stride_series_matches_ceil_total() {
        // 100/12 → three orthogonal steps total 25 (9+8+8).
        let mut rem = u16::MAX;
        let mut total = 0u32;
        for _ in 0..3 {
            total += u32::from(take_stride(&mut rem, 100, 12, false));
        }
        assert_eq!(total, 25);

        // 65/6 → six orthogonal steps total 65.
        rem = u16::MAX;
        total = 0;
        for _ in 0..6 {
            total += u32::from(take_stride(&mut rem, 65, 6, false));
        }
        assert_eq!(total, 65);
    }

    #[test]
    fn mixed_ortho_diag_shares_remainder_ceil_total() {
        let scale = 100u8;
        let speed = 12u16;
        let path = [ORTHO_LEPTONS, DIAG_LEPTONS, ORTHO_LEPTONS, DIAG_LEPTONS];
        let expected = ceil_total(&path, scale, speed);

        let mut rem = u16::MAX;
        let mut total = 0u32;
        for (i, _) in path.iter().enumerate() {
            let diag = i % 2 == 1;
            total += u32::from(take_stride(&mut rem, scale, speed, diag));
        }
        assert_eq!(total, expected);
        assert_eq!(expected, 41);
    }

    #[test]
    fn all_diagonal_series_matches_ceil_total() {
        let scale = 100u8;
        let speed = 12u16;
        let n = 5u32;
        let path: alloc::vec::Vec<u32> = (0..n).map(|_| DIAG_LEPTONS).collect();
        let expected = ceil_total(&path, scale, speed);

        let mut rem = u16::MAX;
        let mut total = 0u32;
        for _ in 0..n {
            total += u32::from(take_stride(&mut rem, scale, speed, true));
        }
        assert_eq!(total, expected);
        // 5 × 362 × 100 / (12 × 256) → ceil(58.919) = 59.
        assert_eq!(expected, 59);
    }

    #[test]
    fn configure_motion_rejects_illegal_and_dead() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            ],
            open_map(4, 1),
        );
        assert!(!b.configure_motion(99, 100));
        assert_eq!(b.stride_ticks(99), 0);

        let i = b.units().iter().position(|x| x.id == 2).unwrap();
        b.units[i].hp = 0;
        assert!(!b.configure_motion(2, 65));
    }

    fn foot_at_center() -> Battle {
        let mut b = Battle::new(
            8,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 6, 0)],
            open_map(8, 1),
        );
        b.set_campaign(true);
        b.seed_scenario(0);
        assert!(b.configure(1, mobile_spec(4)));
        assert!(b.configure_motion(1, 100));
        b.seed_infantry_spots(&[(1, 1)]);
        assert_eq!(b.unit_sub_cell(1), Some(0));
        b
    }

    #[test]
    fn speed_crate_reduces_walk_time_even_below_one_whole_speed_point() {
        let travel = |bonus| {
            let mut b = foot_at_center();
            if bonus {
                assert!(b.field_spawn_crate(
                    5,
                    0,
                    crate::battle::PowerupKind::Speed,
                    1200,
                    false,
                    false
                ));
            }
            b.move_to(&[1], 1, 0);
            for tick in 1..200 {
                b.tick();
                if b.units[0].x == 1 {
                    assert_eq!(
                        b.field_crate_bonuses(1).speed_1000,
                        if bonus { 1200 } else { 1000 }
                    );
                    return tick;
                }
            }
            panic!("infantry did not reach the destination");
        };
        let normal = travel(false);
        let boosted = travel(true);
        assert!(
            boosted < normal,
            "{boosted} ticks with the crate, {normal} without"
        );
    }

    #[test]
    fn water_pose_follows_the_current_foot_contact_in_both_directions() {
        let mut b = foot_at_center();
        b.move_to(&[1], 2, 0);
        b.tick();
        assert_eq!(b.units[0].x, 5);
        let mut water = vec![false; 8];
        water[5] = true;
        b.set_surfaces(water, vec![false; 8]);
        assert!(!b.swimming(1));
        for _ in 0..19 {
            b.tick();
        }
        assert!(b.swimming(1));
        b.tick();
        assert_eq!(b.units[0].x, 4);
        assert!(b.swimming(1));
        for _ in 0..25 {
            b.tick();
        }
        assert!(!b.swimming(1));
    }

    #[test]
    fn walk_action_crosses_waypoints_and_resets_on_arrival() {
        let mut b = foot_at_center();
        assert_eq!(b.walk_action(1), None);
        b.move_to(&[1], 4, 0);
        for elapsed in 0..45 {
            b.tick();
            assert_eq!(b.walk_action(1).map(|s| s.0), Some(elapsed));
            if elapsed == 19 {
                assert_eq!(b.stride_ticks(1), 0);
            }
        }
        b.tick();
        assert_eq!(b.walk_action(1), None);
        b.move_to(&[1], 3, 0);
        b.tick();
        assert_eq!(b.walk_action(1), Some((0, 6)));
    }

    #[test]
    fn variable_foot_stride_finishes_before_starting_the_next_step() {
        let mut b = foot_at_center();
        b.move_to(&[1], 2, 0);
        b.tick();
        assert_eq!(b.stride_ticks(1), 19);
        assert_eq!(b.units[0].x, 5);
        assert_eq!(b.surface_position_at(0).0[..2], [6 * 256, 0]);
        for _ in 0..19 {
            b.tick();
            assert_eq!(b.units[0].x, 5);
        }
        assert_eq!(b.surface_position_at(0).0[..2], [5 * 256 + 64, 64]);
        b.tick();
        assert_eq!(b.units[0].x, 4);
        assert_eq!(b.stride_ticks(1), 25);
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert_eq!(b.stride_ticks(1), 25);
        for _ in 0..26 {
            b.tick();
        }
        assert_eq!(b.units[0].x, 3);
        assert_eq!(b.stride_ticks(1), 13);
        assert!(b.configure_motion(1, 100));
        assert!(!b.unit_panicked(1));
        assert_eq!(b.stride_ticks(1), 0);
        assert_eq!(b.agents[0].motion.walk_arrival, 0);
        b.tick();
        assert_eq!(b.units[0].x, 2);
        assert_eq!(b.stride_ticks(1), 25);
    }

    #[test]
    fn walk_redirect_does_not_restart_the_cycle_and_stop_at_waypoint_ends_it() {
        let mut b = foot_at_center();
        b.move_to(&[1], 5, 0);
        for _ in 0..8 {
            b.tick();
        }
        b.move_to(&[1], 2, 0);
        for _ in 0..12 {
            b.tick();
        }
        assert_eq!(b.stride_ticks(1), 0);
        assert_eq!(b.walk_action(1).map(|s| s.0), Some(19));
        b.stop(&[1]);
        assert_eq!(b.walk_action(1), None);
        b.tick();
        b.move_to(&[1], 2, 0);
        b.tick();
        assert_eq!(b.walk_action(1).map(|s| s.0), Some(0));
    }

    #[test]
    fn blocked_walk_keeps_the_original_spot_and_first_stride() {
        let mut b = foot_at_center();
        b.blocked[5] = true;
        b.move_to(&[1], 0, 0);
        for _ in 0..12 {
            b.tick();
            assert_eq!(b.stride_ticks(1), 0);
            assert_eq!(b.unit_sub_cell(1), Some(0));
            assert_eq!(b.walk_action(1), None);
            assert_eq!(b.agents[0].motion.walk_arrival, 0);
        }
        b.blocked[5] = false;
        b.move_to(&[1], 1, 0);
        b.tick();
        assert_eq!(b.unit_sub_cell(1), Some(4));
        assert_eq!(b.stride_ticks(1), 19);
    }

    #[test]
    fn scaled_move_first_step_immediate_and_stride_while_cooling() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 0),
            ],
            open_map(8, 1),
        );
        // Exercise the whole-cell stride accumulator without foot spot travel.
        assert!(b.configure_locomotor(1, super::loco::LocomotorKind::Hover));
        assert!(b.configure(1, mobile_spec(12)));
        assert!(b.configure_motion(1, 100));
        assert_eq!(b.stride_ticks(1), 0);

        b.move_to(&[1], 3, 0);
        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 1);
        // First scaled interval is ceil(100/12) = 9.
        assert_eq!(b.stride_ticks(1), 9);

        let mut total = 9u32;
        let mut steps = 1u32;
        let mut last_x = 1i32;
        for _ in 0..80 {
            b.tick();
            let x = b.units().iter().find(|u| u.id == 1).unwrap().x;
            if x != last_x {
                steps += 1;
                total += u32::from(b.stride_ticks(1));
                last_x = x;
                if steps == 3 {
                    break;
                }
            }
        }
        assert_eq!(steps, 3);
        assert_eq!(total, 25);
        assert_eq!(last_x, 3);
    }

    #[test]
    fn legacy_scale_zero_keeps_period_and_zero_stride() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 0),
            ],
            open_map(8, 1),
        );
        // No configure_motion: scale stays 0.
        b.move_to(&[1], 7, 0);
        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 1);
        assert_eq!(b.stride_ticks(1), 0);
        for _ in 0..4 {
            b.tick();
            assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 1);
            assert_eq!(b.stride_ticks(1), 0);
        }
        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 2);
    }

    #[test]
    fn blocked_search_does_not_consume_remainder() {
        let mut blocked = open_map(8, 1);
        blocked[3] = true;
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 0),
            ],
            blocked,
        );
        // Exercise the whole-cell stride accumulator without foot spot travel.
        assert!(b.configure_locomotor(1, super::loco::LocomotorKind::Hover));
        assert!(b.configure(1, mobile_spec(12)));
        assert!(b.configure_motion(1, 100));
        b.move_to(&[1], 7, 0);
        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 1);
        assert_eq!(b.stride_ticks(1), 9);

        // Reach the cell before the wall (second success → interval 8).
        let mut saw_second = false;
        for _ in 0..40 {
            b.tick();
            if b.units().iter().find(|x| x.id == 1).unwrap().x == 2 {
                assert_eq!(b.stride_ticks(1), 8);
                saw_second = true;
                break;
            }
        }
        assert!(saw_second);

        let i = b.units().iter().position(|x| x.id == 1).unwrap();
        // Far goal keeps Move while sealed by terrain (dist > 4).
        b.agents[i].order = super::super::Order::Move { x: 7, y: 0 };
        b.agents[i].move_cooldown = 0;
        let rem_before = b.agents[i].motion.rem;
        for _ in 0..12 {
            b.resolve_movement();
            assert_eq!(b.units[i].x, 2);
            assert_eq!(b.agents[i].motion.rem, rem_before);
            b.agents[i].move_cooldown = 0;
            b.agents[i].order = super::super::Order::Move { x: 7, y: 0 };
        }

        // Open the wall; next success continues the series (third interval = 8).
        b.blocked[3] = false;
        b.agents[i].move_cooldown = 0;
        b.agents[i].order = super::super::Order::Move { x: 7, y: 0 };
        b.resolve_movement();
        assert_eq!(b.units[i].x, 3);
        assert_eq!(b.agents[i].motion.stride, 8);
    }

    #[test]
    fn reconfigure_resets_remainder_for_fresh_series() {
        let mut b = Battle::new(
            10,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 9, 0),
            ],
            open_map(10, 1),
        );
        // Exercise the whole-cell stride accumulator without foot spot travel.
        assert!(b.configure_locomotor(1, super::loco::LocomotorKind::Hover));
        assert!(b.configure(1, mobile_spec(6)));
        assert!(b.configure_motion(1, 65));
        b.move_to(&[1], 8, 0);
        b.tick();
        assert_eq!(b.stride_ticks(1), 11);

        // Morph / reconfigure: remainder and stride restart; next step immediate.
        assert!(b.configure_motion(1, 65));
        assert_eq!(b.stride_ticks(1), 0);
        let i = b.units().iter().position(|x| x.id == 1).unwrap();
        assert_eq!(b.agents[i].move_cooldown, 0);
        // Six cells remain from x=1 → 7.
        b.move_to(&[1], 7, 0);

        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 2);
        assert_eq!(b.stride_ticks(1), 11);

        let mut total = 11u32;
        let mut steps = 1u32;
        let mut last_x = 2i32;
        for _ in 0..120 {
            b.tick();
            let x = b.units().iter().find(|u| u.id == 1).unwrap().x;
            if x != last_x {
                steps += 1;
                total += u32::from(b.stride_ticks(1));
                last_x = x;
                if steps == 6 {
                    break;
                }
            }
        }
        assert_eq!(steps, 6);
        assert_eq!(total, 65);
        assert_eq!(last_x, 7);
    }

    #[test]
    fn speed_cap_uses_min_pace_one_tick_when_speed_ge_scale() {
        let mut rem = u16::MAX;
        for _ in 0..5 {
            assert_eq!(take_stride(&mut rem, 100, 200, false), 1);
        }
        // Diagonal with pace == scale still shares rem; each step is longer than 256.
        rem = u16::MAX;
        let mut total = 0u32;
        for _ in 0..3 {
            total += u32::from(take_stride(&mut rem, 100, 200, true));
        }
        assert_eq!(total, ceil_total(&[DIAG_LEPTONS; 3], 100, 200));
        // First diagonal alone is 2 ticks when speed ≥ scale.
        rem = u16::MAX;
        assert_eq!(take_stride(&mut rem, 100, 200, true), 2);
    }

    #[test]
    fn commit_move_stride_diag_and_reconfigure_reset() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 3),
            ],
            open_map(4, 4),
        );
        assert!(b.configure(1, mobile_spec(12)));
        assert!(b.configure_motion(1, 100));
        let i = b.index_of(1).unwrap();

        let t0 = b.commit_move_stride(i, false);
        assert_eq!(t0, 9);
        let t1 = b.commit_move_stride(i, true);
        let t2 = b.commit_move_stride(i, false);
        assert_eq!(
            u32::from(t0) + u32::from(t1) + u32::from(t2),
            ceil_total(&[ORTHO_LEPTONS, DIAG_LEPTONS, ORTHO_LEPTONS], 100, 12)
        );

        // Reconfigure clears rem; next orthogonal is again the first-of-series 9.
        assert!(b.configure_motion(1, 100));
        let i = b.index_of(1).unwrap();
        assert_eq!(b.commit_move_stride(i, false), 9);
        assert_eq!(b.commit_move_stride(i, true), t1);
    }

    #[test]
    fn stride_age_tracks_elapsed_ticks_resets_when_idle() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 0),
            ],
            open_map(8, 1),
        );
        assert_eq!(b.stride_age(99), 0);
        assert!(b.configure(1, mobile_spec(12)));
        assert!(b.configure_motion(1, 100));
        assert_eq!(b.stride_age(1), 0);

        // One-cell goal → Idle after landing so cooldown can drain without a second step.
        b.move_to(&[1], 1, 0);
        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 1);
        assert_eq!(b.stride_ticks(1), 9);
        // Just landed: full cooldown remains → age 0.
        assert_eq!(b.stride_age(1), 0);

        // Four cooling ticks without another cell step → age 4.
        for expected in 1u16..=4 {
            b.tick();
            assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 1);
            assert_eq!(b.stride_ticks(1), 9);
            assert_eq!(b.stride_age(1), expected);
        }

        // Drain the rest of the stride while Idle → age 0.
        for _ in 0..5 {
            b.tick();
        }
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 1);
        assert_eq!(b.stride_ticks(1), 0);
        assert_eq!(b.stride_age(1), 0);
    }

    #[test]
    fn legacy_and_unmoved_stride_age_stay_zero() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 0),
            ],
            open_map(8, 1),
        );
        b.move_to(&[1], 7, 0);
        b.tick();
        assert_eq!(b.stride_ticks(1), 0);
        assert_eq!(b.stride_age(1), 0);
        for _ in 0..4 {
            b.tick();
            assert_eq!(b.stride_age(1), 0);
        }
    }

    #[test]
    fn script_panic_permissions_reject_and_read_is_honest() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            open_map(6, 1),
        );
        // Non-campaign: reject; read stays false (not fabricated).
        assert!(!b.set_script_panic(SIDE_PLAYER, 1, true));
        assert!(!b.unit_panicked(1));
        assert!(!b.unit_panicked(99));

        b.set_campaign(true);
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert!(b.unit_panicked(1));
        // Wrong side cannot clear; flag remains.
        assert!(!b.set_script_panic(SIDE_ENEMY, 1, false));
        assert!(b.unit_panicked(1));
        // Tank / wrong id / dead.
        assert!(!b.set_script_panic(SIDE_ENEMY, 2, true));
        assert!(!b.unit_panicked(2));
        assert!(!b.set_script_panic(SIDE_PLAYER, 99, true));
        assert!(!b.unit_panicked(99));
        let di = b.index_of(3).unwrap();
        b.units[di].hp = 0;
        assert!(!b.set_script_panic(SIDE_ENEMY, 3, true));
        assert!(!b.unit_panicked(3));

        assert!(b.set_script_panic(SIDE_PLAYER, 1, false));
        assert!(!b.unit_panicked(1));
        // Repeat toggles.
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert!(b.unit_panicked(1));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, false));
        assert!(!b.unit_panicked(1));

        // Ended campaign rejects set/clear; stored flag remains readable.
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        b.end_campaign(SIDE_PLAYER);
        assert!(!b.set_script_panic(SIDE_PLAYER, 1, false));
        assert!(b.unit_panicked(1));
    }

    #[test]
    fn panic_doubles_scaled_stride_ortho_diag_and_real_move() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 3),
            ],
            open_map(8, 4),
        );
        // Exercise the whole-cell stride accumulator without foot spot travel.
        assert!(b.configure_locomotor(1, super::loco::LocomotorKind::Hover));
        b.set_campaign(true);
        assert!(b.configure(1, mobile_spec(12)));
        assert!(b.configure_motion(1, 100));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));

        let i = b.index_of(1).unwrap();
        // speed 12 → 24; first ortho ceil(100/24) = 5.
        assert_eq!(b.commit_move_stride(i, false), 5);
        let d0 = b.commit_move_stride(i, true);
        let o1 = b.commit_move_stride(i, false);
        assert_eq!(
            5u32 + u32::from(d0) + u32::from(o1),
            ceil_total(&[ORTHO_LEPTONS, DIAG_LEPTONS, ORTHO_LEPTONS], 100, 24)
        );

        // Fresh series on the real move path (three cells → total 13).
        assert!(b.configure_motion(1, 100));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        b.move_to(&[1], 3, 0);
        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 1);
        assert_eq!(b.stride_ticks(1), 5);

        let mut total = 5u32;
        let mut steps = 1u32;
        let mut last_x = 1i32;
        for _ in 0..40 {
            b.tick();
            let x = b.units().iter().find(|u| u.id == 1).unwrap().x;
            if x != last_x {
                steps += 1;
                total += u32::from(b.stride_ticks(1));
                last_x = x;
                if steps == 3 {
                    break;
                }
            }
        }
        assert_eq!(steps, 3);
        assert_eq!(total, 13);
        assert_eq!(last_x, 3);
    }

    #[test]
    fn panic_zero_speed_cap_legacy_cooldown_and_reconfigure_clear() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 0),
            ],
            open_map(8, 1),
        );
        // Exercise the whole-cell stride accumulator without foot spot travel.
        assert!(b.configure_locomotor(1, super::loco::LocomotorKind::Hover));
        b.set_campaign(true);

        // Zero speed: panic still cannot invent a pace (spec period → 0).
        assert!(b.configure(1, mobile_spec(0)));
        assert!(b.configure_motion(1, 100));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        let i = b.index_of(1).unwrap();
        assert_eq!(b.commit_move_stride(i, false), 0);
        assert_eq!(b.agents[i].motion.stride, 0);

        // Speed cap: panicked 60 → 120 clamped by scale 100 → one-tick ortho.
        assert!(b.configure(1, mobile_spec(60)));
        assert!(b.configure_motion(1, 100));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        let i = b.index_of(1).unwrap();
        assert_eq!(b.commit_move_stride(i, false), 1);

        // Non-panic path unchanged after clear.
        assert!(b.configure_motion(1, 100));
        assert!(b.configure(1, mobile_spec(12)));
        let i = b.index_of(1).unwrap();
        assert_eq!(b.commit_move_stride(i, false), 9);

        // Existing cooldown + committed stride preserved across toggle; rem keeps
        // fractional phase under the new den (not the raw pre-toggle integer).
        assert!(b.configure_motion(1, 100));
        b.move_to(&[1], 4, 0);
        b.tick();
        assert_eq!(b.stride_ticks(1), 9);
        let cool_before = b.agents[b.index_of(1).unwrap()].move_cooldown;
        let rem_before = b.agents[b.index_of(1).unwrap()].motion.rem;
        // speed 12 → den 3072; panic 24 → den 6144.
        let rem_phase = rescale_rem(rem_before, 12 * ORTHO_LEPTONS, 24 * ORTHO_LEPTONS);
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert_eq!(b.agents[b.index_of(1).unwrap()].move_cooldown, cool_before);
        assert_eq!(b.agents[b.index_of(1).unwrap()].motion.rem, rem_phase);
        assert_eq!(b.stride_ticks(1), 9);
        // Drain committed cooldown; next success uses panicked pace + phase rem.
        let i = b.index_of(1).unwrap();
        b.agents[i].move_cooldown = 0;
        b.agents[i].order = super::super::Order::Move { x: 4, y: 0 };
        b.resolve_movement();
        assert_eq!(b.units[i].x, 2);
        assert_eq!(b.agents[i].motion.stride, 4);

        // Morph / reconfigure clears panic.
        assert!(b.unit_panicked(1));
        assert!(b.configure_motion(1, 100));
        assert!(!b.unit_panicked(1));

        // Legacy scale-0 path ignores panic (see TODO(compat) at commit).
        // Period = 20/speed with speed=4 → 5; destination must not be enemy-owned.
        assert!(b.configure(1, mobile_spec(4)));
        assert!(b.configure_motion(1, 0));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert!(b.unit_panicked(1));
        let start_x = b.units().iter().find(|x| x.id == 1).unwrap().x;
        b.move_to(&[1], 5, 0);
        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, start_x + 1);
        assert_eq!(b.stride_ticks(1), 0);
        for _ in 0..4 {
            b.tick();
            assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, start_x + 1);
        }
        b.tick();
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, start_x + 2);
    }

    #[test]
    fn panic_toggle_preserves_phase_five_ten_five() {
        // base speed=10, scale=100: panic ortho → 5 / rem=5119; clear → 10; panic → 5.
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 0),
            ],
            open_map(8, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, mobile_spec(10)));
        assert!(b.configure_motion(1, 100));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        let i = b.index_of(1).unwrap();

        assert_eq!(b.commit_move_stride(i, false), 5);
        assert_eq!(b.agents[i].motion.rem, 5119);

        let cool = b.agents[i].move_cooldown;
        let stride = b.agents[i].motion.stride;
        assert!(b.set_script_panic(SIDE_PLAYER, 1, false));
        assert_eq!(b.agents[i].move_cooldown, cool);
        assert_eq!(b.agents[i].motion.stride, stride);
        // (5119+1)*2560/5120 - 1 = 2559; next ortho must be 10, not 11.
        assert_eq!(b.agents[i].motion.rem, 2559);
        assert_eq!(b.commit_move_stride(i, false), 10);

        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert_eq!(b.agents[i].motion.rem, 5119);
        assert_eq!(b.commit_move_stride(i, false), 5);
    }

    #[test]
    fn panic_repeat_set_does_not_stack_pace() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, mobile_spec(10)));
        assert!(b.configure_motion(1, 100));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        let i = b.index_of(1).unwrap();
        assert_eq!(b.commit_move_stride(i, false), 5);
        let rem_after = b.agents[i].motion.rem;
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert_eq!(b.agents[i].motion.rem, rem_after);
        // Still single doubling (pace 20): next ortho stays 5, not a 4× pace.
        assert_eq!(b.commit_move_stride(i, false), 5);
    }

    #[test]
    fn panic_toggle_mid_series_ortho_diag_keeps_phase() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 3),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.configure(1, mobile_spec(10)));
        assert!(b.configure_motion(1, 100));
        let i = b.index_of(1).unwrap();

        let t0 = b.commit_move_stride(i, false);
        assert_eq!(t0, 10);
        let rem_after_ortho = b.agents[i].motion.rem;
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        let rem_panic = rescale_rem(rem_after_ortho, 10 * ORTHO_LEPTONS, 20 * ORTHO_LEPTONS);
        assert_eq!(b.agents[i].motion.rem, rem_panic);
        let d0 = b.commit_move_stride(i, true);
        assert!(b.set_script_panic(SIDE_PLAYER, 1, false));
        let o1 = b.commit_move_stride(i, false);

        // Manual phase-preserving reference: ortho@10, diag@20, ortho@10.
        let mut rem = u16::MAX;
        let mut expect = u32::from(take_stride(&mut rem, 100, 10, false));
        rem = rescale_rem(rem, 10 * ORTHO_LEPTONS, 20 * ORTHO_LEPTONS);
        expect += u32::from(take_stride(&mut rem, 100, 20, true));
        rem = rescale_rem(rem, 20 * ORTHO_LEPTONS, 10 * ORTHO_LEPTONS);
        expect += u32::from(take_stride(&mut rem, 100, 10, false));
        assert_eq!(u32::from(t0) + u32::from(d0) + u32::from(o1), expect);
    }

    #[test]
    fn panic_speed_cap_clips_at_scale() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        // 60 → panic 120, pace clipped to scale 100 → one-tick ortho like speed≥scale.
        assert!(b.configure(1, mobile_spec(60)));
        assert!(b.configure_motion(1, 100));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        let i = b.index_of(1).unwrap();
        assert_eq!(b.commit_move_stride(i, false), 1);
        // Clear panic: rem maps back to den-1 for pace 60 → first non-panic interval 2.
        assert!(b.set_script_panic(SIDE_PLAYER, 1, false));
        assert_eq!(b.agents[i].motion.rem, (60 * ORTHO_LEPTONS - 1) as u16);
        assert_eq!(b.commit_move_stride(i, false), 2);
        assert_eq!(b.commit_move_stride(i, false), 2);
        assert_eq!(b.commit_move_stride(i, false), 1);
    }

    #[test]
    fn panic_clear_before_first_move_keeps_unprimed_series() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, mobile_spec(10)));
        assert!(b.configure_motion(1, 100));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, true));
        assert!(b.set_script_panic(SIDE_PLAYER, 1, false));
        let i = b.index_of(1).unwrap();
        assert_eq!(b.agents[i].motion.rem, u16::MAX);
        // Never committed under panic: first ortho is the plain speed-10 interval.
        assert_eq!(b.commit_move_stride(i, false), 10);
        assert!(!b.unit_panicked(1));
    }

    #[test]
    fn drive_facing_blocks_only_when_bound_hull_mismatches_step() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 3),
        );
        let i = b.index_of(1).unwrap();
        assert!(!b.drive_facing_blocks(i, 1, 0), "unbound never blocks");
        assert!(b.configure_body_turn(1, 8 * 45));
        assert!(b.seed_body_yaw(1, 0));
        assert!(b.drive_facing_blocks(i, 1, 0), "north vs east step");
        assert!(!b.drive_facing_blocks(i, 0, -1), "north vs north step");
        assert!(!b.drive_facing_blocks(i, 0, 0), "zero delta never blocks");
    }

    #[test]
    fn drive_inertia_ramps_pace_not_fixed_delta() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 0),
            ],
            open_map(8, 1),
        );
        assert!(b.configure(1, mobile_spec(100)));
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_locomotor(1, super::loco::LocomotorKind::Drive));
        assert!(b.configure_drive_accel(1, true, 30));
        let i = b.index_of(1).unwrap();
        b.agents[i].order = super::super::Order::Move { x: 5, y: 0 };
        // First step: Start waypoint → accel from 0.
        assert!(!b.drive_facing_blocks(i, 1, 0));
        b.units[i].x = 1;
        let t0 = b.commit_move_stride(i, false);
        assert!(t0 > 0);
        let pace0 = b.agents[i].motion.pace;
        assert!(pace0 > 0, "pace must ramp via AccelerationFactor");
        // Second step continues ramp (not a fixed +1).
        assert!(!b.drive_facing_blocks(i, 1, 0));
        b.units[i].x = 2;
        let _ = b.commit_move_stride(i, false);
        let pace1 = b.agents[i].motion.pace;
        assert!(pace1 >= pace0);
        // Zero-rate accel keeps pace stuck.
        assert!(b.configure_drive_accel(1, true, 0));
        b.agents[i].motion.pace = 40;
        b.agents[i].motion.wp = super::loco::WaypointKind::Normal as u8;
        let stuck = b.apply_inertia_pace(i);
        assert_eq!(stuck, 40);
    }

    #[test]
    fn continuous_turn_allows_gentle_bend_with_momentum() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 3),
        );
        assert!(b.configure_body_turn(1, 8 * 45));
        assert!(b.seed_body_yaw(1, 0)); // north
        let i = b.index_of(1).unwrap();
        b.agents[i].motion.pace = 50; // momentum
        // South is 180° from north — still blocks (no pending stash).
        assert!(b.drive_facing_blocks(i, 0, 1), "sharp reverse still blocks");
        // NE is 45° from north — continuous, must not block.
        assert!(
            !b.drive_facing_blocks(i, 1, -1),
            "gentle bend with momentum"
        );
    }

    #[test]
    fn garrison_ingress_step_commits_scaled_stride() {
        // Move-Inside onto a 1×1 shelter publishes a real stride (not a zero-tick snap).
        let mut b = Battle::new(
            8,
            8,
            vec![
                u(1, SIDE_NEUTRAL, KIND_BASE, 4, 4),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 7),
            ],
            open_map(8, 8),
        );
        assert!(b.reserve_structure(1, 1, 1));
        assert!(b.configure_quarters(
            1,
            Quarters {
                capacity: 2,
                ..Quarters::default()
            }
        ));
        assert!(b.configure_quarters(
            2,
            Quarters {
                occupier: true,
                ..Quarters::default()
            }
        ));
        assert!(b.configure(2, mobile_spec(12)));
        assert!(b.configure_motion(2, 100));
        assert!(b.garrison(&[2], 1));
        assert!(!b.is_carried(2));
        // One sim tick: Move-Inside step onto the shelter; embark waits out the stride.
        b.tick();
        assert!(!b.is_carried(2), "landing stride must finish before embark");
        assert_eq!(
            (
                b.units[b.index_of(2).unwrap()].x,
                b.units[b.index_of(2).unwrap()].y
            ),
            (4, 4)
        );
        assert!(
            b.stride_ticks(2) > 0,
            "ingress step must bind a scaled stride"
        );
        assert_eq!(b.stride_age(2), 0);
    }
}
