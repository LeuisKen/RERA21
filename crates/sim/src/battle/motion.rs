//! Integer move cadence: fixed-point scale / min(speed, scale) with remainder.
//! Orthogonal cells cost 256 leptons; diagonal cells cost 362.
//! `scale == 0` keeps legacy kind / spec move periods.
//! Campaign script Panic / Unpanic doubles infantry pace once on the scaled path.
//! Drive facing holds (bound hull not yet facing the next cell) are queried here;
//! [`Battle::prepare_drive_step`] owns starting the TurnTask.
//! Compact locomotor runtime (`kind` / `zone` / `carry` / `pace` / `flags`) is owned
//! here so nested [`loco`] can bind without a separate Agent field or `battle.rs` edit.

#[path = "locomotion.rs"]
pub(super) mod loco;

use super::{Battle, KIND_INFANTRY};

/// Per-agent scaled stride + compact locomotor runtime.
/// `scale == 0` means legacy move periods.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Motion {
    /// Movement scale; 0 disables scaled strides.
    pub scale: u8,
    /// Script Panic flag (fills scale padding; no heap). Cleared on configure.
    pub panic: bool,
    /// Bresenham remainder (`u16::MAX` = not primed since configure).
    pub rem: u16,
    /// Last successful step interval while cooling down.
    pub stride: u16,
    /// [`super::locomotion::LocomotorKind`] as `u8` (Foot = 0).
    pub kind: u8,
    /// [`super::locomotion::MoveZone`] as `u8` (Ground = 0).
    pub zone: u8,
    /// Kind-dependent: drive/hover carry-over leptons, chrono warp ticks left,
    /// missile altitude, or jumpjet horizontal speed.
    pub carry: u16,
    /// Kind-dependent current speed (drive/hover/jumpjet/missile) in lepton-scale units.
    pub pace: u16,
    /// Loco flags: bit0 crusher … bit6 step-pending, bit7 accelerates.
    pub flags: u8,
    /// Pre-step cell X when [`loco::FLAG_STEP_PENDING`] is set (see drive hold).
    pub from_x: i16,
    /// Pre-step cell Y when [`loco::FLAG_STEP_PENDING`] is set.
    pub from_y: i16,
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

impl Battle {
    /// Bind movement scale on a living unit. Resets remainder, last stride, panic,
    /// and move cooldown so the next cell step is immediate (morph / first move).
    pub fn configure_motion(&mut self, id: u32, scale: u8) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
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
            scale,
            panic: false,
            rem,
            stride: 0,
            kind,
            zone,
            carry: 0,
            pace: 0,
            flags,
            from_x: 0,
            from_y: 0,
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
    /// Continuous turn: with momentum (`pace > 0`) and a gentle bend (under 90°),
    /// the step is allowed while the hull keeps turning (Drive curve / Hover lead).
    ///
    /// When the step is allowed (`false`), stashes the current cell so
    /// [`Self::commit_move_stride`] can run crush / sub-cell / terrain hooks after
    /// `resolve_movement` writes the new coordinates (real entry; no `battle.rs` edit).
    pub(super) fn drive_facing_blocks(&mut self, ui: usize, dx: i32, dy: i32) -> bool {
        if dx == 0 && dy == 0 {
            return false;
        }
        let kind = self.agents.get(ui).map(|a| a.motion.kind).unwrap_or(0);
        let skip_hold = kind == loco::LocomotorKind::Foot as u8
            || kind == loco::LocomotorKind::Chrono as u8
            || kind == loco::LocomotorKind::Missile as u8;
        let blocks = if skip_hold {
            false
        } else {
            match self.agents.get(ui).and_then(|a| a.body) {
                Some(body) => {
                    // Scripted ForceFacing TurnTask owns desired until complete;
                    // do not bend it toward a drive waypoint (incl. north wrap).
                    if body.scripted && body.turning {
                        true
                    } else {
                        let desired = super::turret::yaw32_from_delta(dx, dy);
                        if body.yaw32 == desired {
                            false
                        } else if self.agents[ui].motion.pace > 0 {
                            // Continuous turn with momentum: under 90° of yaw32 arc.
                            // yaw32 is 1/32°; 90° = 2880. Arc is modular (cross-north).
                            if yaw32_arc_abs(body.yaw32, desired) < 2880 {
                                if let Some(b) = self.agents[ui].body.as_mut() {
                                    b.desired_yaw32 = desired;
                                    b.turning = true;
                                }
                                false
                            } else {
                                true
                            }
                        } else {
                            true
                        }
                    }
                }
                None => false,
            }
        };
        if !blocks {
            // About to commit: remember from-cell for on_cell_entered; classify waypoint.
            if ui < self.units.len() {
                let ux = self.units[ui].x;
                let uy = self.units[ui].y;
                self.agents[ui].motion.from_x = ux as i16;
                self.agents[ui].motion.from_y = uy as i16;
                self.agents[ui].motion.flags |= loco::FLAG_STEP_PENDING;
                let next = (ux + dx, uy + dy);
                if let super::Order::Move { x, y } = self.agents[ui].order {
                    let prior = loco::WaypointKind::from_u8(self.agents[ui].motion.wp);
                    let wp = loco::classify_waypoint(next, (x, y), prior);
                    self.agents[ui].motion.wp = wp as u8;
                }
            }
        }
        blocks
    }

    /// After a successful cell step: set last stride and return move cooldown.
    /// `diagonal` selects 362-lepton cost; false keeps the 256-lepton orthogonal series.
    /// Script Panic doubles effective speed once on the scaled path (FootLocomotor).
    /// Drive/Hover inertia updates `pace`/`carry` via acceleration rules (not a fixed Δ).
    /// Applies terrain speed stretch, then crush / infantry sub-cell via pending from-cell.
    pub(super) fn commit_move_stride(&mut self, ui: usize, diagonal: bool) -> u16 {
        let ticks = self.start_stride_clock(ui, diagonal);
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
        ticks
    }

    /// Account for one step at the destination. A restored passenger already
    /// owns a sub-cell and needs the clock without a second cell-entry event.
    pub(super) fn start_stride_clock(&mut self, ui: usize, diagonal: bool) -> u16 {
        let scale = self.agents[ui].motion.scale;
        let kind = loco::LocomotorKind::from_u8(self.agents[ui].motion.kind);
        let inertia = matches!(kind, loco::LocomotorKind::Drive | loco::LocomotorKind::Hover)
            && (self.agents[ui].motion.flags & loco::FLAG_ACCELERATES != 0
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
            let mut speed = match self.agents[ui].spec {
                Some(spec) => spec.speed,
                None => 0,
            };
            // Veteran FASTER multiplies tile speed (baseline MoveTrait).
            if speed > 0 {
                let id = self.units[ui].id;
                let sq = self.veteran_speed_q16(id);
                if sq != super::abilities::Q16 {
                    speed = Self::scale_u16_q16(speed, sq);
                }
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
            let id = self.units[ui].id;
            let sq = self.veteran_speed_q16(id);
            if sq != super::abilities::Q16 {
                base = Self::scale_u16_q16(base, sq);
            }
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
        if !matches!(kind, loco::LocomotorKind::Drive | loco::LocomotorKind::Hover) {
            return;
        }
        let goal = match self.agents[ui].order {
            super::Order::Move { x, y } => (x, y),
            _ => {
                // Stop / arrival cleared Move — drop momentum.
                self.agents[ui].motion.wp = loco::WaypointKind::None as u8;
                self.agents[ui].motion.pace = 0;
                self.agents[ui].motion.carry = 0;
                return;
            }
        };
        if at == goal {
            self.agents[ui].motion.wp = loco::WaypointKind::None as u8;
            self.agents[ui].motion.pace = 0;
            self.agents[ui].motion.carry = 0;
        }
    }
}

/// Absolute shortest yaw32 arc on the 11520-unit circle.
#[inline]
fn yaw32_arc_abs(from: u16, to: u16) -> u16 {
    const CIRCLE: u16 = 11_520;
    let a = from % CIRCLE;
    let b = to % CIRCLE;
    let raw = if a >= b {
        a - b
    } else {
        b - a
    };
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
        Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, Quarters, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER,
        TARGETS_ALL, Unit, UnitSpec, default_hp,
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
        assert!(
            !b.drive_facing_blocks(i, 1, 0),
            "unbound never blocks"
        );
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
        assert!(!b.drive_facing_blocks(i, 1, -1), "gentle bend with momentum");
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
        assert!(b.stride_ticks(2) > 0, "ingress step must bind a scaled stride");
        assert_eq!(b.stride_age(2), 0);
    }
}
