use super::*;
use crate::battle::{
    Ballistics, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, TARGETS_GROUND, Unit, UnitAbilityBind, UnitSpec,
};
use alloc::vec;

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side,
        kind,
        x,
        y,
        hp: 400,
    }
}

fn spec(damage: i32, verses: i32) -> UnitSpec {
    UnitSpec {
        max_hp: 400,
        targets: TARGETS_GROUND,
        range_256: 8 * 256,
        damage,
        rof: 60,
        speed: 0,
        armor: 0,
        verses: [verses; 11],
        secondary: None,
    }
}

fn profiles() -> [LaserProfile; 2] {
    [LaserProfile {
        disk: false,
        duration: 15,
        house_color: true,
        color: [255, 0, 0],
        split: None,
    }; 2]
}

fn setup_towers() -> Battle {
    let mut b = Battle::new(
        16,
        12,
        vec![
            unit(1, SIDE_PLAYER, KIND_BASE, 5, 4),
            unit(2, SIDE_PLAYER, KIND_BASE, 1, 5),
            unit(3, SIDE_PLAYER, KIND_BASE, 1, 3),
            unit(4, SIDE_ENEMY, KIND_TANK, 10, 4),
        ],
        vec![false; 192],
    );
    b.set_laser_profiles(
        &profiles(),
        Some(PrismSupport {
            type_key: 7,
            range_256: 8 * 256,
            fire_up: 3,
            animated_fire: false,
            max: 8,
            delay: 60,
            duration: 12,
            height: 420,
            modifier_1000: 1500,
        }),
    );
    for id in 1..=3 {
        assert!(b.configure(id, spec(120, 1000)));
        assert!(b.configure_abilities(
            id,
            UnitAbilityBind {
                type_key: 7,
                ..Default::default()
            }
        ));
        assert!(b.configure_ballistics(
            id,
            Ballistics {
                laser_id: 1,
                ..Default::default()
            },
            Ballistics {
                laser_id: 2,
                ..Default::default()
            }
        ));
    }
    assert!(b.configure(4, spec(0, 1000)));
    b.attack(&[1], 4);
    b
}

#[test]
fn a_delayed_non_optical_head_uses_its_own_delay_and_no_helpers() {
    let mut b = setup_towers();
    b.set_laser_profiles(&[], None);
    for id in 1..=3 {
        assert!(b.configure_ballistics(id, Ballistics::default(), Ballistics::default()));
        assert!(b.configure_quarters(
            id,
            crate::battle::Quarters {
                delayed_fire: 3,
                ..Default::default()
            }
        ));
    }
    for phase in 0..2 {
        b.tick();
        assert!(!b.shots().iter().any(|shot| shot.from == 1));
        assert_eq!(b.prism_charge_elapsed(1), Some(phase));
        assert!(b.abilities.prism_links.is_empty());
    }
    b.tick();
    assert!(b.shots().iter().any(|shot| shot.from == 1 && shot.to == 4));
    assert_eq!(b.prism_charge_elapsed(1), None);
    assert_eq!(b.prism_rotation_elapsed(1), Some(0));
}

#[test]
fn tower_windup_reserves_helpers_then_fires_one_amplified_hit() {
    let mut b = setup_towers();
    for elapsed in 0u32..2 {
        b.tick();
        assert!(b.shots().is_empty());
        assert_eq!(b.prism_charge_elapsed(2), Some(elapsed));
        assert_eq!(b.prism_charge_elapsed(3), elapsed.checked_sub(1));
        assert_eq!(b.prism_charge_elapsed(1), elapsed.checked_sub(2));
    }
    for id in [2, 3] {
        b.tick();
        assert_eq!(b.shots().len(), 1);
        let ray = b.shots()[0];
        let transfer = ray.effect.laser.unwrap();
        assert_eq!(
            (
                ray.from,
                ray.to,
                ray.slot,
                transfer.duration,
                transfer.support_height
            ),
            (id, 1, 1, 12, Some(420))
        );
        assert_eq!(b.prism_charge_elapsed(id), None);
        assert_eq!(b.prism_charge_elapsed(1), Some(id - 2));
        assert_eq!(b.agents[b.index_of(id).unwrap()].cooldown, 60);
        assert_eq!(b.units[b.index_of(4).unwrap()].hp, 400);
    }
    b.tick();
    assert_eq!(b.prism_charge_elapsed(1), None);
    assert_eq!(b.shots().len(), 1);
    let primary = b.shots()[0];
    assert_eq!(
        (primary.from, primary.to, primary.effect.damage),
        (1, 4, 480)
    );
    assert_eq!(primary.effect.laser.unwrap().width, 5);
    assert!(b.index_of(4).is_none());
}

#[test]
fn power_interruption_restarts_windup_and_cancels_unpowered_helpers() {
    let mut b = setup_towers();
    b.tick();
    b.abilities.rows[0].turned_on = false;
    b.tick();
    assert_eq!(b.prism_charge_elapsed(2), None);
    b.abilities.rows[0].turned_on = true;
    b.attack(&[1], 4);
    b.tick();
    assert_eq!(b.prism_charge_elapsed(2), Some(0));
    b.abilities.rows[1].turned_on = false;
    b.abilities.rows[2].turned_on = false;
    for _ in 0..2 {
        b.tick();
    }
    assert_eq!(b.shots().len(), 1);
    assert_eq!(b.shots()[0].effect.laser.unwrap().width, 3);
    assert_eq!(b.units[b.index_of(4).unwrap()].hp, 280);
}

#[test]
fn charge_counts_the_start_visit_for_each_support_count() {
    for count in 0..=2 {
        let mut b = setup_towers();
        let support = b.abilities.prism_support.as_mut().unwrap();
        support.fire_up = 28;
        support.max = count;
        for visit in 1..=28 + u32::from(count) {
            b.tick();
            if visit < 28 {
                assert!(b.shots().is_empty());
            } else {
                assert_eq!(b.shots().len(), 1);
                let ray = b.shots()[0];
                let primary = visit == 28 + u32::from(count);
                assert_eq!(ray.to, if primary { 4 } else { 1 });
                assert_eq!(ray.from, if primary { 1 } else { 2 + visit - 28 });
            }
        }
    }
}

#[test]
fn heads_restart_individually_and_keep_phase_after_detachment() {
    let mut b = setup_towers();
    b.set_campaign(true);
    let rule = b.abilities.prism_support.as_mut().unwrap();
    rule.animated_fire = true;
    rule.fire_up = 28;
    for tick in 0u32..=40 {
        if tick != 0 {
            b.tick();
        }
        for (id, start) in [(2, 1), (3, 2), (1, 3)] {
            let restored = start + 27;
            let charging = (start..restored).contains(&tick);
            let age = if tick < start {
                tick.saturating_sub(1)
            } else {
                tick.saturating_sub(restored)
            };
            assert_eq!(
                b.prism_rotation_elapsed(id),
                (!charging).then_some(age),
                "tower {id} tick {tick}"
            );
            assert_eq!(
                b.prism_charge_elapsed(id),
                charging.then(|| tick - start),
                "tower {id} tick {tick}"
            );
        }
    }
    assert!(b.abilities.prism_heads.is_empty());
}

#[test]
fn first_visit_after_construction_and_rebinding_preserve_local_time() {
    let mut b = setup_towers();
    b.set_campaign(true);
    b.units[3].hp = 0;
    b.abilities.prism_support.as_mut().unwrap().animated_fire = true;
    assert!(b.begin_buildup(2, 3));
    for tick in 0u32..=12 {
        if tick != 0 {
            b.tick();
        }
        if tick == 7 {
            assert!(b.configure_abilities(
                2,
                UnitAbilityBind {
                    type_key: 7,
                    ..Default::default()
                }
            ));
        }
        assert_eq!(b.prism_rotation_elapsed(1), Some(tick.saturating_sub(1)));
        assert_eq!(b.prism_rotation_elapsed(2), tick.checked_sub(4));
    }
    assert!(b.begin_buildup(2, 1));
    b.tick();
    assert_eq!(b.prism_rotation_elapsed(2), None);
    b.tick();
    assert_eq!(b.prism_rotation_elapsed(2), Some(0));
    assert_eq!(b.prism_rotation_elapsed(1), Some(13));
}

#[test]
fn interrupted_charge_releases_the_head_before_winding_up_again() {
    let mut b = setup_towers();
    let rule = b.abilities.prism_support.as_mut().unwrap();
    rule.animated_fire = true;
    rule.fire_up = 28;
    rule.max = 0;
    b.tick();
    b.tick();
    assert_eq!(b.prism_charge_elapsed(1), Some(1));
    assert!(b.set_building_turned_on(1, false));
    b.tick();
    assert_eq!(b.prism_charge_elapsed(1), None);
    assert_eq!(b.prism_rotation_elapsed(1), Some(0));
    assert!(b.set_building_turned_on(1, true));
    b.attack(&[1], 4);
    b.tick();
    assert_eq!(b.prism_charge_elapsed(1), Some(0));
    assert_eq!(b.prism_rotation_elapsed(1), None);
}

#[test]
fn retiring_charge_delays_only_the_immediate_successor() {
    for helpers in 0..=2 {
        let mut b = setup_towers();
        // Keep the visit loop running after the last target dies.
        b.set_campaign(true);
        let support = b.abilities.prism_support.as_mut().unwrap();
        support.fire_up = 28;
        support.animated_fire = true;
        support.max = helpers;
        for _ in 0..28 + helpers {
            b.tick();
        }
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].to, 4);
        let hp = |b: &Battle| b.index_of(4).map_or(0, |i| b.units[i].hp);
        assert_eq!(hp(&b), [400, 100, 0][helpers as usize]);
        b.tick();
        assert_eq!(hp(&b), [280, 100, 0][helpers as usize]);
        for _ in 0..4 {
            b.tick();
        }
        assert!(
            b.abilities.prism_heads.is_empty(),
            "{helpers} supporting towers"
        );
    }
}

#[test]
fn reflected_rays_launch_at_impact_and_use_fragment_payload() {
    for kind in [KIND_TANK, KIND_BASE] {
        let mut b = Battle::new(
            12,
            10,
            vec![
                unit(1, SIDE_PLAYER, KIND_TANK, 1, 4),
                unit(2, SIDE_ENEMY, kind, 6, 4),
                unit(3, SIDE_ENEMY, KIND_TANK, 7, 4),
                unit(4, SIDE_ENEMY, KIND_TANK, 6, 5),
                unit(5, SIDE_PLAYER, KIND_TANK, 5, 4),
            ],
            vec![false; 120],
        );
        let mut table = profiles();
        table[0].split = Some(LaserSplit {
            count: 5,
            inviso: true,
            cluster: Some(1),
            weapon: WeaponSpec {
                targets: TARGETS_GROUND,
                range_256: 768,
                damage: 30,
                rof: 120,
                verses: [500; 11],
            },
            child: 2,
            impact_id: 7,
            anim: [0; 16],
            payload_id: 0,
            infantry_death: 4,
            minimum_256: 0,
            subject_to_walls: false,
        });
        b.set_laser_profiles(&table, None);
        assert!(b.configure(1, spec(100, 500)));
        for id in 2..=5 {
            assert!(b.configure(id, spec(0, 1000)));
        }
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                laser_id: 1,
                ..Default::default()
            },
            Ballistics::default()
        ));
        b.attack(&[1], 2);
        // Reproduce the stream at the instant of contact, independently
        // of how long a guard takes to spot and turn to the target.
        b.scenario_rng = crate::time::scenario::ScenarioRng::new(3);
        for _ in 0..376 {
            b.scenario_rng.next_u32();
        }
        b.tick();
        assert_eq!(b.units[1].hp, 350);
        if kind == KIND_BASE {
            assert_eq!(b.shots().len(), 1);
            continue;
        }
        assert_eq!(b.shots().len(), 6);
        let rays: Vec<_> = b.shots()[1..].iter().map(|s| (s.to, s.tx, s.ty)).collect();
        assert_eq!(
            rays,
            [(3, 7, 4), (4, 6, 5), (0, 8, 5), (0, 5, 3), (0, 7, 2)]
        );
        let contacts = |world: &Battle| {
            world
                .impacts()
                .iter()
                .map(|s| (s.tx, s.ty))
                .collect::<Vec<_>>()
        };
        assert_eq!(contacts(&b), [(6, 4), (6, 5), (5, 3)]);
        for ray in &b.shots()[1..] {
            assert_eq!((ray.from, ray.x, ray.y, ray.effect.profile), (1, 6, 4, 7));
            assert!(ray.effect.laser.unwrap().reflected);
        }
        assert_eq!((b.units[2].hp, b.units[3].hp), (400, 385));
        b.tick();
        assert!(b.shots().is_empty());
        assert_eq!(contacts(&b), [(7, 4), (7, 2)]);
        b.tick();
        assert_eq!(contacts(&b), [(8, 5)]);
        assert_eq!(
            (b.units[2].hp, b.units[3].hp, b.units[4].hp),
            (385, 385, 400)
        );
    }
}
