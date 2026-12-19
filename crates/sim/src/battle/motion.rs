//! Integer move cadence: fixed-point scale / min(speed, scale) with remainder.
//! Orthogonal cells cost 256 leptons; diagonal cells cost 362.
//! `scale == 0` keeps legacy kind / spec move periods.

use super::Battle;

/// Per-agent scaled stride state. `scale == 0` means legacy move periods.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Motion {
    /// Movement scale; 0 disables scaled strides.
    pub scale: u8,
    /// Bresenham remainder (`u16::MAX` = not primed since configure).
    pub rem: u16,
    /// Last successful step interval while cooling down.
    pub stride: u16,
}

/// Unprimed remainder sentinel: next successful step loads `den - 1`.
const REM_UNPRIMED: u16 = u16::MAX;

/// Leptons for an orthogonal cell step.
const ORTHO_LEPTONS: u32 = 256;
/// Leptons for a diagonal cell step (≈ √2 × 256).
const DIAG_LEPTONS: u32 = 362;

impl Battle {
    /// Bind movement scale on a living unit. Resets remainder, last stride, and
    /// move cooldown so the next cell step is immediate (morph / first move).
    pub fn configure_motion(&mut self, id: u32, scale: u8) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let rem = if scale == 0 { 0 } else { REM_UNPRIMED };
        self.agents[i].motion = Motion {
            scale,
            rem,
            stride: 0,
        };
        self.agents[i].move_cooldown = 0;
        true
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

    /// After a successful cell step: set last stride and return move cooldown.
    /// `diagonal` selects 362-lepton cost; false keeps the 256-lepton orthogonal series.
    pub(super) fn commit_move_stride(&mut self, ui: usize, diagonal: bool) -> u16 {
        let scale = self.agents[ui].motion.scale;
        if scale == 0 {
            self.agents[ui].motion.stride = 0;
            return self.unit_move_period(ui);
        }
        let speed = match self.agents[ui].spec {
            Some(spec) => spec.speed,
            None => 0,
        };
        if speed == 0 {
            // Scaled mode without a usable speed: keep legacy period, do not touch rem.
            self.agents[ui].motion.stride = 0;
            return self.unit_move_period(ui);
        }
        let ticks = take_stride(&mut self.agents[ui].motion.rem, scale, speed, diagonal);
        self.agents[ui].motion.stride = ticks;
        ticks
    }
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
        Battle, KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, TARGETS_ALL, Unit, UnitSpec,
        default_hp,
    };
    use super::{DIAG_LEPTONS, ORTHO_LEPTONS, take_stride};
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
}
