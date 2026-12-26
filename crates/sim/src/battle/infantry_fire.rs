//! Ground infantry commit their next volley at the authored action stage.
//! Only a continuous, eligible attack on the same target and weapon can
//! finish a windup. Range, aim, and rearm remain ordinary combat checks.

use super::{Battle, KIND_INFANTRY, Order};

// Fear is a simulation clock. Animation reads the last accepted change,
// including the tick where a new firing action interrupts Down or Up.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Posture {
    fear: u16,
    crawls: bool,
    fraidycat: bool,
    pub(super) prone: bool,
    changed: u32,
}

const FEAR_LIMIT: u16 = 300;
const HIT_FEAR: u16 = 100;
const PANIC_THRESHOLD: u16 = 200;
const PRONE_THRESHOLD: u16 = 50;

impl Battle {
    /// Scripted running and a fear reaction can both select the panic strip.
    /// The latter does not change the mission's configured travel speed.
    pub fn panic_animation(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|i| {
            let motion = &self.agents[i].motion;
            motion.panic || motion.posture.fear >= PANIC_THRESHOLD
        })
    }

    pub fn configure_infantry_posture(&mut self, id: u32, crawls: bool, fraidycat: bool) {
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].kind != KIND_INFANTRY {
            return;
        }
        let p = &mut self.agents[i].motion.posture;
        p.crawls = crawls;
        p.fraidycat = fraidycat;
    }

    /// A positive infantry hit can cause fear even when the payload changes
    /// allegiance rather than HP. Source-free hits use the health bands.
    pub(super) fn fear_on_hit(&mut self, i: usize, sourced: bool) {
        let unit = self.units[i];
        if unit.kind != KIND_INFANTRY || unit.hp <= 0 {
            return;
        }
        let p = self.agents[i].motion.posture;
        let latch = sourced && p.fear < HIT_FEAR;
        if !(latch && p.fraidycat) && self.abilities.rows.get(i).is_some_and(|r| r.fearless) {
            return;
        }
        let fear = if latch {
            if p.fraidycat { FEAR_LIMIT } else { HIT_FEAR }
        } else {
            let hp = i64::from(unit.hp) * 1000;
            let max = i64::from(self.unit_max_hp(i));
            let g = &self.abilities.globals;
            let mut add = if hp > max * i64::from(g.condition_red_1000) {
                25
            } else {
                50
            };
            if hp > max * i64::from(g.condition_yellow_1000) {
                add /= 2;
            }
            (p.fear + add).min(FEAR_LIMIT)
        };
        let m = &mut self.agents[i].motion;
        if !m.panic
            && p.fear < PANIC_THRESHOLD
            && fear >= PANIC_THRESHOLD
            && let Some(walk) = &mut m.walk
        {
            walk.restart_action(self.tick);
        }
        m.posture.fear = fear;
    }

    pub(super) fn visit_infantry_posture(&mut self, i: usize) {
        let a = &self.agents[i];
        let mut p = a.motion.posture;
        if p.fear == 0 && !p.prone {
            return;
        }
        p.fear = p.fear.saturating_sub(1);
        let deployed = self.is_braced(i)
            || self.changing_deployment(i)
            || self.is_rad_deployed_unit(self.units[i].id);
        let moving = a.move_cooldown != 0
            || matches!(a.order, Order::Move { .. })
            || a.firing_goal.is_some();
        let prone = p.crawls
            && !p.fraidycat
            && p.fear >= PRONE_THRESHOLD
            && !deployed
            && a.motion.jet == 0
            && a.motion.air_height == 0
            && (p.prone || !moving || self.computer_controlled(i));
        if p.prone != prone {
            p.prone = prone;
            p.changed = if deployed { 0 } else { self.tick };
            // A standing windup cannot release a round on a prone frame.
            let scan = &mut self.agents[i].scan;
            scan.firing_at_id = 0;
            scan.fire_at = 0;
            scan.discharge_slot = None;
        }
        let m = &mut self.agents[i].motion;
        if (m.posture.prone != p.prone
            || (!m.panic && m.posture.fear >= PANIC_THRESHOLD && p.fear < PANIC_THRESHOLD))
            && let Some(walk) = &mut m.walk
        {
            walk.restart_action(self.tick);
        }
        m.posture = p;
    }

    /// Current ground posture and ticks since the last Down/Up action.
    pub fn infantry_posture(&self, id: u32) -> Option<(bool, u32)> {
        let i = self.index_of(id)?;
        let p = self.agents[i].motion.posture;
        (self.units[i].hp > 0 && p.changed != 0)
            .then_some((p.prone, self.tick.saturating_sub(p.changed)))
    }

    /// ProneDamage acts on positive raw damage before armour and distance.
    pub(super) fn infantry_raw_damage(&self, i: usize, raw: i32, factor: Option<u16>) -> i32 {
        if raw > 0
            && self.agents[i].motion.posture.prone
            && let Some(factor) = factor
        {
            return (i64::from(raw) * i64::from(factor) / 1000).clamp(1, i64::from(i32::MAX))
                as i32;
        }
        raw
    }

    /// A scheduled fire frame consumes ammunition and starts rearm during
    /// this actor's turn, before the next actor rolls its mission interval.
    /// The projectile still participates in the ordinary impact pass.
    pub(super) fn visit_infantry_discharge(&mut self, ui: usize) {
        let scan = &self.agents[ui].scan;
        if self.units[ui].kind != super::KIND_INFANTRY
            || scan.discharge_slot.is_none()
            || scan.fire_at != self.tick
        {
            return;
        }
        self.visit_weapon_release(ui);
    }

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
        // A direct-fire stance uses the active gun's release stage. Designators
        // and subsequent rounds in a burst have their own timing.
        let deployed = self.is_braced(ui);
        if weapon.designate
            || agent.burst.continues_at(target)
            || (deployed && self.foot_deployment(ui).is_none_or(|p| p.fire_frames == 0))
            || self.changing_deployment(ui)
        {
            return true;
        }
        // Negative release stages cannot match a forward-running action.
        let prone = !deployed && agent.motion.posture.prone;
        let Ok(delay) = u16::try_from(weapon.infantry_discharge[usize::from(prone)]) else {
            return false;
        };
        if delay == 0 && !prone {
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
    fn discharge_precedes_the_next_mission_but_damage_waits_for_impact() {
        let mut b = sentry();
        b.seed_scenario(3);
        b.attack(&[1], 2);
        b.tick();
        let due = b.agents[0].scan.fire_at;
        assert!(due > b.tick);
        b.tick = due;
        let mut stream = b.scenario_rng.clone();
        let reload = 10 + stream.range(0..=2) as u16;
        b.visit_mobile_mission(0, &|_, _, _| true);
        assert_eq!(b.agents[0].cooldown, reload);
        assert_eq!(b.scenario_rng.next_u32(), stream.next_u32());
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.units[1].hp, 100);
        b.visit_infantry_discharge(0);
        b.resolve_combat();
        assert_eq!(b.shots().len(), 1);
        assert!(!b.agents[0].scan.visited_release);
        b.visit_projectiles(0);
        assert_eq!(b.units[1].hp, 90);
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
    fn gas_forces_a_ground_infantryman_to_fire_on_the_prone_release_stage() {
        let mut b = scene();
        b.configure_infantry_posture(1, true, false);
        let health = b.units[0].hp;
        b.psychedelic_hit(SIDE_ENEMY, Some(1), 0, 600);
        assert_eq!(b.units[0].hp, health);
        assert!(b.is_berserk(1));
        b.tick();
        assert_eq!(b.infantry_posture(1), Some((true, 0)));
        assert_eq!(b.infantry_fire_pose(1), Some((0, 0, true)));
        let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
        assert_eq!((shot.to, shot.slot, shot.tick), (2, 0, b.tick));
        assert_eq!(b.units[1].hp, 90);
    }

    #[test]
    fn prone_discharge_respects_secondary_strip_and_resets_an_old_standing_action() {
        let mut b = scene();
        b.configure_infantry_posture(1, true, false);
        b.attack(&[1], 3);
        b.tick();
        assert_eq!(b.infantry_fire_pose(1), Some((0, 1, false)));
        b.fear_on_hit(0, true);
        b.tick();
        assert_eq!(b.infantry_fire_pose(1), Some((0, 1, true)));
        assert!(b.shots().is_empty());
        b.tick();
        assert_eq!(b.infantry_fire_pose(1), Some((1, 1, true)));
        assert_eq!(b.shots()[0].slot, 1);
        assert_eq!(b.units[2].hp, 80);
    }

    #[test]
    fn fear_repeated_hits_use_health_bands_and_recover_below_fifty() {
        let mut b = scene();
        b.configure_infantry_posture(1, true, false);
        b.fear_on_hit(0, true);
        for tick in 1..=50 {
            b.tick = tick;
            b.visit_infantry_posture(0);
            assert!(b.agents[0].motion.posture.prone);
        }
        assert_eq!(b.infantry_raw_damage(0, 5, Some(3000)), 15);
        assert_eq!(b.infantry_raw_damage(0, 5, Some(500)), 2);
        assert_eq!(b.infantry_raw_damage(0, 1, Some(0)), 1);
        assert_eq!(b.infantry_raw_damage(0, 0, Some(1000)), 0);
        b.tick += 1;
        b.visit_infantry_posture(0);
        assert_eq!(b.infantry_posture(1), Some((false, 0)));
        assert_eq!(b.infantry_raw_damage(0, 5, Some(3000)), 5);
        b.fear_on_hit(0, true);
        assert_eq!(b.agents[0].motion.posture.fear, 100);
        for (hp, expected) in [
            (100, 112),
            (50, 137),
            (25, 187),
            (25, 237),
            (25, 287),
            (25, 300),
        ] {
            b.units[0].hp = hp;
            b.fear_on_hit(0, false);
            assert_eq!(b.agents[0].motion.posture.fear, expected);
        }
    }

    #[test]
    fn only_eligible_foot_units_go_down_and_human_navigation_delays_down() {
        let mut b = scene();
        b.configure_infantry_posture(1, true, false);
        b.tick = 1;
        b.abilities.rows[0].fearless = true;
        b.fear_on_hit(0, true);
        assert_eq!(b.agents[0].motion.posture.fear, 0);
        b.configure_infantry_posture(1, true, true);
        b.fear_on_hit(0, true);
        assert_eq!(b.agents[0].motion.posture.fear, 300);
        assert!(b.panic_animation(1));
        assert!(!b.unit_panicked(1));
        b.visit_infantry_posture(0);
        assert_eq!(b.infantry_posture(1), None);
        b.abilities.rows[0].fearless = false;
        b.configure_infantry_posture(1, false, false);
        b.visit_infantry_posture(0);
        assert_eq!(b.infantry_posture(1), None);
        b.configure_infantry_posture(1, true, false);
        b.agents[0].order = Order::Move { x: 6, y: 3 };
        b.visit_infantry_posture(0);
        assert_eq!(b.infantry_posture(1), None);
        b.agents[0].order = Order::Idle;
        b.visit_infantry_posture(0);
        assert_eq!(b.infantry_posture(1), Some((true, 0)));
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
