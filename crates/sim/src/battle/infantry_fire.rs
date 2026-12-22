//! Ground infantry commit their next volley at the authored action stage.
//! Only a continuous, eligible attack on the same target and weapon can
//! finish a windup. Range, aim, and rearm remain ordinary combat checks.

use super::Battle;

impl Battle {
    pub(super) fn ground_infantry_ready(
        &mut self,
        ui: usize,
        target: u32,
        slot: u8,
        previous: (u32, u32),
        previous_slot: Option<u8>,
    ) -> bool {
        let agent = &self.agents[ui];
        let weapon = &agent.ballistics[usize::from(slot)];
        // A deployed weapon, a designator and the remaining rounds in a
        // committed burst each have their own timing. Deployment is not prone.
        if weapon.designate
            || agent.burst.continues_at(target)
            || self.is_braced(ui)
            || self.changing_deployment(ui)
        {
            return true;
        }
        // The movement model only supplies standing infantry at present.
        // Negative release stages cannot match a forward-running action.
        let Ok(delay) = u16::try_from(weapon.infantry_discharge[0]) else {
            return false;
        };
        if delay == 0 {
            return true;
        }
        let prior = if previous_slot == Some(slot) {
            previous
        } else {
            (0, 0)
        };
        self.agents[ui].scan.discharge_slot = Some(slot);
        self.infantry_release_ready(ui, target, prior, delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        Ballistics, KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, TARGETS_GROUND, Unit,
        UnitSpec, WeaponSpec,
    };
    use alloc::vec;

    fn scene() -> Battle {
        let mut b = Battle::new(
            8,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 1,
                    hp: 100,
                    kind: KIND_INFANTRY,
                },
                Unit {
                    id: 2,
                    side: SIDE_ENEMY,
                    x: 2,
                    y: 1,
                    hp: 100,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 3,
                    side: SIDE_ENEMY,
                    x: 2,
                    y: 2,
                    hp: 100,
                    kind: KIND_TANK,
                },
            ],
            vec![false; 32],
        );
        let mut primary = [1000; 11];
        primary[1] = 0;
        let spec = UnitSpec {
            max_hp: 100,
            range_256: 3 * 256,
            damage: 10,
            rof: 10,
            armor: 0,
            speed: 4,
            targets: TARGETS_GROUND,
            verses: primary,
            secondary: Some(WeaponSpec {
                range_256: 3 * 256,
                damage: 20,
                rof: 10,
                verses: [1000; 11],
                targets: TARGETS_GROUND,
            }),
        };
        assert!(b.configure(1, spec));
        for (id, armor) in [(2, 0), (3, 1)] {
            assert!(b.configure(
                id,
                UnitSpec {
                    damage: 0,
                    targets: 0,
                    armor,
                    secondary: None,
                    ..spec
                }
            ));
        }
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                infantry_discharge: [2, 0],
                ..Default::default()
            },
            Ballistics {
                infantry_discharge: [7, 1],
                ..Default::default()
            },
        ));
        b
    }

    fn sentry() -> Battle {
        let mut b = scene();
        b.set_campaign(true);
        b.set_passive_search(9, None);
        b.set_infantry_attack_ticks(14);
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Foot));
        assert!(b.configure_motion(1, 100));
        b.scenario_ground_guard(1, 26);
        b
    }

    #[test]
    fn explicit_kill_returns_a_foot_sentry_to_its_original_search() {
        let mut b = sentry();
        b.units[1].hp = 1;
        b.attack(&[1], 2);
        let mut hits = alloc::vec::Vec::new();
        for _ in 0..70 {
            b.tick();
            hits.extend(b.shots().iter().filter(|s| s.from == 1).map(|s| s.to));
        }
        assert!(hits.starts_with(&[2, 3]), "targets {hits:?}");
        assert_eq!((b.units[0].x, b.units[0].y), (1, 1));
    }

    #[test]
    fn stop_cancels_the_windup_without_disabling_sentry_searches() {
        let mut b = sentry();
        b.attack(&[1], 3);
        b.tick();
        assert!(b.infantry_fire_pose(1).is_some());
        b.order_stop(&[1]);
        for _ in 1..46 {
            b.tick();
            assert!(b.shots().is_empty());
        }
        // Search deadline is unaffected by the explicit order and stop.
        assert_eq!(b.infantry_fire_pose(1), Some((0, 0, false)));
        b.tick();
        b.tick();
        assert!(b.shots().iter().any(|s| s.from == 1 && s.to == 2));
    }

    #[test]
    fn ground_infantry_release_matches_the_selected_strip_every_volley() {
        for (id, slot, delay) in [(2, 0, 2), (3, 1, 7)] {
            let mut b = scene();
            b.attack(&[1], id);
            let mut releases = 0;
            let mut stage = 0;
            for _ in 0..42 {
                b.tick();
                if let Some(pose) = b.infantry_fire_pose(1) {
                    assert_eq!(pose, (stage, slot, false));
                    assert_eq!(b.infantry_fire_frame(1), Some(stage));
                    if stage == delay {
                        let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
                        assert_eq!((shot.to, shot.slot, shot.tick), (id, slot, b.tick));
                        releases += 1;
                        stage = 0;
                        if releases == 2 {
                            break;
                        }
                        continue;
                    }
                    stage += 1;
                }
                assert!(b.shots().is_empty());
            }
            assert_eq!(releases, 2);
        }
    }

    #[test]
    fn ground_windup_is_cancelled_by_a_new_order_or_lost_reach() {
        let mut b = scene();
        b.attack(&[1], 3);
        b.tick();
        assert_eq!(b.infantry_fire_pose(1), Some((0, 1, false)));
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.infantry_fire_pose(1), Some((0, 0, false)));
        b.tick();
        // Evaluate just the firing pass with reach lost on the due step.
        // Do not let a movement visit reacquire range before this check.
        b.agents[0].spec.as_mut().unwrap().range_256 = 32;
        b.tick += 1;
        b.resolve_combat();
        assert_eq!(b.infantry_fire_pose(1), None);
        assert!(b.shots().is_empty());
        b.agents[0].spec.as_mut().unwrap().range_256 = 3 * 256;
        b.tick();
        assert_eq!(b.infantry_fire_pose(1), Some((0, 0, false)));
        b.order_stop(&[1]);
        b.tick += 1;
        b.resolve_combat();
        assert!(b.shots().is_empty());
        assert_eq!(b.infantry_fire_pose(1), None);
    }

    #[test]
    fn switching_weapon_on_the_same_object_restarts_the_ground_action() {
        let mut b = scene();
        b.attack(&[1], 2);
        b.tick();
        b.tick();
        b.agents[1].spec.as_mut().unwrap().armor = 1;
        b.tick();
        assert!(b.shots().is_empty());
        assert_eq!(b.infantry_fire_pose(1), Some((0, 1, false)));
    }
}
