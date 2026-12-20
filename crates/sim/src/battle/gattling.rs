//! Staged continuous-fire (gattling / spin) for [`Battle`].
//! Parent owns `Agent::spin`, tick order (`tick_bursts` then `tick_spin`), and wiring.
//! Progress accumulates while aimed at a valid in-range target (including ROF cooldown);
//! otherwise it decays. Stage swaps replace active primary/secondary + ballistics only.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{Ballistics, Battle, Order, SIDE_ALLY, SIDE_PLAYER, WeaponSpec, chebyshev};

/// Bound spin profile and live progress for one agent.
#[derive(Clone, Debug)]
pub(super) struct Spin {
    profile: SpinProfile,
    /// Zero-based active stage index.
    stage: u8,
    /// Accumulated spin ticks; capped at the last stage threshold.
    progress: u32,
}

/// Immutable stage ladder + rate pair bound via [`Battle::configure_spin`].
#[derive(Clone, Debug)]
pub struct SpinProfile {
    pub stages: Vec<SpinStage>,
    pub up: u16,
    pub down: u16,
}

/// One spin stage: progress threshold to enter the next stage, plus weapon pair.
#[derive(Clone, Debug)]
pub struct SpinStage {
    pub threshold: u32,
    pub weapons: [WeaponSpec; 2],
    pub ballistics: [Ballistics; 2],
}

impl Battle {
    /// Bind a spin ladder on a living unit that already has a weapon spec.
    /// Rejects invalid profiles without mutating. Applies stage 0 weapons/ballistics;
    /// does not change HP, id, side, or fire cooldown.
    pub fn configure_spin(&mut self, id: u32, profile: SpinProfile) -> bool {
        if !profile_ok(&profile) {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if self.agents[i].spec.is_none() {
            return false;
        }
        apply_stage(&mut self.agents[i], &profile.stages[0]);
        self.agents[i].spin = Some(Box::new(Spin {
            profile,
            stage: 0,
            progress: 0,
        }));
        true
    }

    /// Advance spin progress / stage for every living spun unit.
    /// No heap allocation: only updates existing `Agent::spin` boxes.
    pub(super) fn tick_spin(&mut self) {
        for ui in 0..self.units.len() {
            if self.agents[ui].spin.is_none() {
                continue;
            }
            if self.units[ui].hp <= 0 {
                continue;
            }
            let tracking = self.spin_tracking(ui);
            let hold_stage = self.bursting(ui);

            let apply_idx = match self.agents[ui].spin.as_mut() {
                Some(spin) => {
                    let limit = spin.profile.stages.last().map(|s| s.threshold).unwrap_or(0);
                    if tracking {
                        spin.progress = spin
                            .progress
                            .saturating_add(u32::from(spin.profile.up))
                            .min(limit);
                    } else if spin.profile.down > 0 {
                        spin.progress = spin.progress.saturating_sub(u32::from(spin.profile.down));
                    } else {
                        // rateDown 0 → snap to idle (matches GattlingTrait).
                        spin.progress = 0;
                    }

                    let n = spin.profile.stages.len();
                    let mut next: u8 = 0;
                    while usize::from(next) + 1 < n
                        && spin.progress >= spin.profile.stages[usize::from(next)].threshold
                    {
                        next = next.saturating_add(1);
                    }

                    if next != spin.stage && !hold_stage {
                        spin.stage = next;
                        Some(usize::from(next))
                    } else {
                        None
                    }
                }
                None => None,
            };

            if let Some(idx) = apply_idx {
                let stage = self.agents[ui]
                    .spin
                    .as_ref()
                    .and_then(|s| s.profile.stages.get(idx).cloned());
                if let Some(stage) = stage {
                    apply_stage(&mut self.agents[ui], &stage);
                }
            }
        }
    }

    /// Zero-based spin stage for a living spun unit; `None` if missing / unbound.
    pub fn spin_stage(&self, id: u32) -> Option<u8> {
        let i = self.index_of(id)?;
        self.agents.get(i)?.spin.as_ref().map(|s| s.stage)
    }

    /// Aimed Attack/Guard on a living, engageable, in-range target (cooldown ignored).
    fn spin_tracking(&self, ui: usize) -> bool {
        if ui >= self.units.len() || ui >= self.agents.len() {
            return false;
        }
        if self.units[ui].hp <= 0 {
            return false;
        }
        // Warped-out / temporal victims do not keep spinning up.
        if self.is_warped(self.units[ui].id) {
            return false;
        }
        let target = match self.agents[ui].order {
            Order::Attack { target } | Order::Guard { target } => target,
            _ => return false,
        };
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if self.units[ti].hp <= 0 {
            return false;
        }
        let as_side = self.units[ui].side;
        let ts = self.units[ti].side;
        if self.skirmish_configured() {
            if !self.hostile(as_side, ts) {
                return false;
            }
        } else if ts == as_side || (as_side == SIDE_PLAYER && ts == SIDE_ALLY) {
            return false;
        }
        if !self.can_engage_target(ui, ti) {
            return false;
        }
        let dist = chebyshev(
            self.units[ui].x,
            self.units[ui].y,
            self.units[ti].x,
            self.units[ti].y,
        );
        self.in_attack_range(ui, ti, dist)
    }
}

fn profile_ok(profile: &SpinProfile) -> bool {
    let n = profile.stages.len();
    if !(2..=usize::from(u8::MAX)).contains(&n) {
        return false;
    }
    for i in 1..n {
        if profile.stages[i].threshold <= profile.stages[i - 1].threshold {
            return false;
        }
    }
    true
}

/// Replace active primary + secondary weapon specs and both ballistic slots.
/// Leaves HP, identity, orders, and fire cooldown untouched.
fn apply_stage(agent: &mut super::Agent, stage: &SpinStage) {
    let Some(spec) = agent.spec.as_mut() else {
        return;
    };
    let primary = stage.weapons[0];
    spec.targets = primary.targets;
    spec.range_256 = primary.range_256;
    spec.damage = primary.damage;
    spec.rof = primary.rof;
    spec.verses = primary.verses;
    spec.secondary = Some(stage.weapons[1]);
    agent.ballistics = stage.ballistics;
}

#[cfg(test)]
mod tests {
    use super::super::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, Special, TARGETS_AIR,
        TARGETS_GROUND, Unit, UnitSpec, default_hp,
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

    fn wpn(targets: u8, range_cells: i32, damage: i32, rof: u16) -> WeaponSpec {
        WeaponSpec {
            targets,
            range_256: range_cells * 256,
            damage,
            rof,
            verses: [1000; 11],
        }
    }

    fn bal(tag: u8) -> Ballistics {
        let mut anim = [0u8; 16];
        anim[0] = tag;
        Ballistics {
            anim,
            edge_1000: 1000,
            ..Ballistics::default()
        }
    }

    fn stage(threshold: u32, ground_dmg: i32, air_dmg: i32, tag: u8) -> SpinStage {
        SpinStage {
            threshold,
            weapons: [
                wpn(TARGETS_GROUND, 5, ground_dmg, 8),
                wpn(TARGETS_AIR, 5, air_dmg, 8),
            ],
            ballistics: [bal(tag), bal(tag.wrapping_add(1))],
        }
    }

    /// Three-stage ladder: thresholds 10 / 20 / 30, rateUp 10 → one tracking tick per stage.
    fn ladder3(up: u16, down: u16) -> SpinProfile {
        SpinProfile {
            stages: vec![
                stage(10, 10, 11, b'A'),
                stage(20, 20, 21, b'B'),
                stage(30, 30, 31, b'C'),
            ],
            up,
            down,
        }
    }

    fn base_spec() -> UnitSpec {
        UnitSpec {
            max_hp: 800,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 10,
            rof: 8,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(wpn(TARGETS_AIR, 5, 11, 8)),
        }
    }

    fn tank_spec() -> UnitSpec {
        UnitSpec {
            max_hp: 240,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(wpn(TARGETS_AIR, 5, 11, 8)),
        }
    }

    fn primary_damage(b: &Battle, id: u32) -> i32 {
        let i = b.index_of(id).unwrap();
        b.agents[i].spec.as_ref().unwrap().damage
    }

    fn primary_anim0(b: &Battle, id: u32) -> u8 {
        let i = b.index_of(id).unwrap();
        b.agents[i].ballistics[0].anim[0]
    }

    #[test]
    fn configure_rejects_invalid_profiles_atomically() {
        let mut b = Battle::new(
            6,
            4,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(6, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.agents[b.index_of(1).unwrap()].spin.is_none());

        // Too few stages.
        assert!(!b.configure_spin(
            1,
            SpinProfile {
                stages: vec![stage(10, 10, 11, b'A')],
                up: 1,
                down: 1,
            }
        ));
        assert!(b.spin_stage(1).is_none());

        // Non-increasing thresholds.
        assert!(!b.configure_spin(
            1,
            SpinProfile {
                stages: vec![stage(10, 10, 11, b'A'), stage(10, 20, 21, b'B')],
                up: 1,
                down: 1,
            }
        ));
        assert!(b.spin_stage(1).is_none());

        // Decreasing.
        assert!(!b.configure_spin(
            1,
            SpinProfile {
                stages: vec![stage(20, 10, 11, b'A'), stage(10, 20, 21, b'B')],
                up: 1,
                down: 1,
            }
        ));

        // Nine ascending thresholds are valid.
        let mut stages = Vec::new();
        for i in 0..9u32 {
            stages.push(stage(10 * (i + 1), 10, 11, b'X'));
        }
        assert!(b.configure_spin(
            1,
            SpinProfile {
                stages,
                up: 1,
                down: 1
            }
        ));
        assert!(b.spin_stage(1).is_some());

        // Missing unit / dead / no spec.
        assert!(!b.configure_spin(99, ladder3(10, 5)));
        let mut bare = Battle::new(
            4,
            4,
            vec![u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(4, 4),
        );
        assert!(!bare.configure_spin(2, ladder3(10, 5)));
        let di = b.index_of(1).unwrap();
        b.units[di].hp = 0;
        assert!(!b.configure_spin(1, ladder3(10, 5)));
    }

    #[test]
    fn configure_applies_stage_zero_without_resetting_cooldown() {
        let mut b = Battle::new(
            6,
            4,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(6, 4),
        );
        assert!(b.configure(1, tank_spec()));
        let i = b.index_of(1).unwrap();
        b.agents[i].cooldown = 12;
        assert!(b.configure_spin(1, ladder3(10, 5)));
        assert_eq!(b.spin_stage(1), Some(0));
        assert_eq!(primary_damage(&b, 1), 10);
        assert_eq!(primary_anim0(&b, 1), b'A');
        assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 12);
        assert_eq!(b.units[b.index_of(1).unwrap()].id, 1);
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, default_hp(KIND_TANK));
    }

    #[test]
    fn idle_without_target_stays_stage_zero() {
        let mut b = Battle::new(
            6,
            4,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(6, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.configure_spin(1, ladder3(10, 5)));
        for _ in 0..5 {
            b.tick_spin();
        }
        assert_eq!(b.spin_stage(1), Some(0));
        assert_eq!(primary_damage(&b, 1), 10);
    }

    #[test]
    fn tracking_raises_stages_and_swaps_weapons() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.configure_spin(1, ladder3(10, 5)));
        b.attack(&[1], 9);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 9 }
        ));

        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(1));
        assert_eq!(primary_damage(&b, 1), 20);
        assert_eq!(primary_anim0(&b, 1), b'B');

        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(2));
        assert_eq!(primary_damage(&b, 1), 30);
        assert_eq!(primary_anim0(&b, 1), b'C');

        // Cap at last threshold; stage stays max.
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(2));
        assert_eq!(primary_damage(&b, 1), 30);
    }

    #[test]
    fn cooldown_does_not_block_spin_up() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.configure_spin(1, ladder3(10, 5)));
        b.attack(&[1], 9);
        let i = b.index_of(1).unwrap();
        b.agents[i].cooldown = 99;
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(1));
        assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 99);
    }

    #[test]
    fn stop_attack_decays_back_to_first_stage() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.configure_spin(1, ladder3(10, 5)));
        b.attack(&[1], 9);
        b.tick_spin();
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(2));

        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Idle;
        // progress 20, down 5 → four ticks to 0.
        for _ in 0..4 {
            b.tick_spin();
        }
        assert_eq!(b.spin_stage(1), Some(0));
        assert_eq!(primary_damage(&b, 1), 10);
        assert_eq!(primary_anim0(&b, 1), b'A');
    }

    #[test]
    fn rate_down_zero_snaps_progress_when_not_tracking() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.configure_spin(1, ladder3(10, 0)));
        b.attack(&[1], 9);
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(1));
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Idle;
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(0));
        assert_eq!(primary_damage(&b, 1), 10);
    }

    #[test]
    fn power_loss_stops_spin_up_and_decays() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.configure(1, base_spec()));
        assert!(b.configure_special(
            1,
            Special {
                powered: true,
                ..Special::default()
            }
        ));
        assert!(b.configure_spin(1, ladder3(10, 5)));
        b.set_control_power(true);
        b.attack(&[1], 9);
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(1));

        b.set_control_power(false);
        // Unpowered: not tracking → decay.
        for _ in 0..3 {
            b.tick_spin();
        }
        assert_eq!(b.spin_stage(1), Some(0));
        assert_eq!(primary_damage(&b, 1), 10);
    }

    #[test]
    fn ground_air_retarget_keeps_tracking_when_in_range() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(8, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            ],
            open_map(10, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.configure_spin(1, ladder3(10, 5)));
        // Air target.
        let air = b.index_of(9).unwrap();
        b.agents[air].mobility = MOBILITY_FLY;

        b.attack(&[1], 8);
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(1));

        // Switch to air target still in AA range — keep spinning up.
        b.attack(&[1], 9);
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(2));
        // Stage swap still writes the ground primary slot for this ladder rung.
        assert_eq!(primary_damage(&b, 1), 30);

        // Move air target out of range → decay path.
        let air_i = b.index_of(9).unwrap();
        b.units[air_i].x = 9;
        b.tick_spin();
        // progress was 20, down 5 → still stage 1 (threshold 10).
        assert_eq!(b.spin_stage(1), Some(1));
    }

    #[test]
    fn out_of_range_target_does_not_spin_up() {
        let mut b = Battle::new(
            12,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 10, 1),
            ],
            open_map(12, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.configure_spin(1, ladder3(10, 5)));
        // Force Attack even though out of range (attack() filters engage, not range).
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Attack { target: 9 };
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(0));
    }

    #[test]
    fn eight_stage_strict_ladder_accepted() {
        let mut stages = Vec::new();
        for i in 0..8u32 {
            stages.push(stage(10 * (i + 1), 10 + i as i32, 11, b'0' + i as u8));
        }
        let mut b = Battle::new(
            4,
            4,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)],
            open_map(4, 4),
        );
        assert!(b.configure(1, tank_spec()));
        assert!(b.configure_spin(
            1,
            SpinProfile {
                stages,
                up: 1,
                down: 1,
            }
        ));
        assert_eq!(b.spin_stage(1), Some(0));
    }
}
