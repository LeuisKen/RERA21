use super::*;
use crate::battle::{KIND_BASE, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, UnitAbilityBind};
use crate::combat::debris::Blast;
use alloc::vec;

fn unit(id: u32, x: i32, y: i32) -> Unit {
    Unit {
        id,
        x,
        y,
        kind: KIND_TANK,
        side: SIDE_PLAYER,
        hp: 100,
    }
}

fn payload(damage: i32, radius: u16) -> CrashPayload {
    CrashPayload {
        blast: Blast {
            damage,
            spread_256: radius * 256,
            edge_1000: 1000,
            verses: [1000; 11],
            affects_allies: true,
            ..Default::default()
        },
        impact_id: 13,
        anim: [1; 16],
        ..Default::default()
    }
}

fn bind(b: &mut Battle, id: u32, explodes: bool) {
    assert!(b.configure_abilities(
        id,
        UnitAbilityBind {
            type_key: 1,
            explodes,
            ..Default::default()
        }
    ));
}

#[test]
fn foundation_blast_uses_its_true_center_and_creates_one_radiation_site() {
    let plant = Unit {
        kind: KIND_BASE,
        ..unit(1, 1, 1)
    };
    let mut b = Battle::new(
        9,
        7,
        vec![plant, unit(2, 5, 3), unit(3, 8, 3)],
        vec![false; 63],
    );
    b.set_campaign(true);
    assert!(b.reserve_structure(1, 4, 4));
    bind(&mut b, 1, true);
    let mut p = payload(50, 3);
    p.radiation = Some((500, 768));
    b.bind_death_payloads(1, 0, [Some(p); 2]);
    b.detonate_power(
        SIDE_ENEMY,
        0,
        (1, 1),
        payload(150, 1).blast,
        WarheadEffects::default(),
    );
    assert_eq!(b.units[1].hp, 50);
    assert_eq!(b.units[2].hp, 100);
    assert_eq!(b.rad_site_level_at(3, 3), 500);
    assert_eq!(b.rad_site_level_at(1, 1), 0);
    assert_eq!(b.impacts().len(), 1);
    let hit = b.impacts()[0];
    assert_eq!((hit.from, hit.tx, hit.ty, hit.anim), (1, 3, 3, p.anim));
    assert_eq!(hit.effect.projectile_position.unwrap()[..2], [640, 640]);
    assert_eq!((hit.effect.profile, hit.effect.damage), (13, 50));
}

#[test]
fn lethal_power_before_movement_keeps_the_detonation_and_wounds_for_one_tick() {
    let mut b = Battle::new(
        5,
        1,
        vec![unit(1, 0, 0), unit(2, 1, 0), unit(3, 4, 0)],
        vec![false; 5],
    );
    b.set_campaign(true);
    bind(&mut b, 1, true);
    b.bind_death_payloads(1, 0, [Some(payload(50, 1)); 2]);
    b.tick_with_environment(|b| {
        b.detonate_power(
            SIDE_ENEMY,
            0,
            (0, 0),
            payload(150, 1).blast,
            WarheadEffects::default(),
        );
    });
    assert!(b.impacts().iter().any(|s| s.from == 1));
    assert!(b.hits().iter().any(|s| s.from == 1 && s.to == 2));
    assert!(b.campaign_health_changes().iter().any(|v| v.0 == 2));
    b.tick();
    assert!(!b.impacts().iter().any(|s| s.from == 1));
}

#[test]
fn guard_recognizes_an_exploding_enemy_without_chasing_its_dead_body() {
    use crate::battle::{CombatDamage, Order};
    for (source_side, can_reply, scatter) in [
        (SIDE_PLAYER, true, false),
        (SIDE_PLAYER, false, true),
        (SIDE_ENEMY, true, true),
    ] {
        let source = Unit {
            side: source_side,
            ..unit(1, 2, 4)
        };
        let guard = Unit {
            side: SIDE_ENEMY,
            ..unit(2, 4, 4)
        };
        let mut b = Battle::new(9, 9, vec![source, guard, unit(3, 8, 8)], vec![false; 81]);
        b.set_campaign(true);
        b.scenario_ground_guard(2, 26);
        b.set_combat_damage(CombatDamage {
            mission_responses: crate::battle::MissionResponses::default().with(
                crate::battle::RecruitMission::Guard,
                true,
                can_reply,
            ),
            ..Default::default()
        });
        bind(&mut b, 1, true);
        b.bind_death_payloads(1, 0, [Some(payload(20, 3)); 2]);
        b.detonate_power(
            SIDE_ENEMY,
            0,
            (2, 4),
            payload(150, 1).blast,
            WarheadEffects::default(),
        );
        assert_eq!(b.units[1].hp, 80);
        assert_eq!(b.retaliation_source(1, 1, source_side), None);
        assert_eq!(matches!(b.agents[1].order, Order::Move { .. }), scatter);
        if !scatter {
            assert_eq!(b.agents[1].order, Order::Idle);
            b.scatter_on_wound(1, 1, source_side);
            assert!(matches!(b.agents[1].order, Order::Move { .. }));
        }
    }
}

#[test]
fn chain_reactions_resume_the_outer_blast_and_never_revisit_dead_units() {
    let units = (0..256).map(|x| unit(x as u32 + 1, x, 0)).collect();
    let mut b = Battle::new(256, 1, units, vec![false; 256]);
    b.set_campaign(true);
    for id in 1..=256 {
        bind(&mut b, id, true);
    }
    b.bind_death_payloads(1, 0, [Some(payload(100, 1)); 2]);
    b.detonate_power(
        SIDE_ENEMY,
        0,
        (0, 0),
        payload(150, 2).blast,
        WarheadEffects::default(),
    );
    assert!(b.units.iter().all(|u| u.hp <= 0));
    assert_eq!(b.impacts().len(), 256);
    assert!(
        b.impacts()
            .iter()
            .enumerate()
            .all(|(i, s)| s.from == i as u32 + 1)
    );
    assert_eq!(b.hits().len(), 256);
    assert!(b.projectiles.candidates.is_empty());
    assert!(b.projectiles.deaths.pending.is_empty());
    assert!(b.projectiles.deaths.suspended.is_empty());
}

#[test]
fn suicide_is_a_self_hit_not_a_second_blast_on_the_aimed_cell() {
    let mut b = Battle::new(
        5,
        1,
        vec![unit(1, 1, 0), unit(2, 2, 0), unit(3, 4, 0)],
        vec![false; 5],
    );
    b.set_campaign(true);
    bind(&mut b, 1, false);
    bind(&mut b, 2, false);
    b.bind_death_payloads(1, 0, [Some(payload(150, 1)); 2]);
    b.agents[0].ballistics[0].suicide = true;
    b.agents[1].ballistics[1].suicide = true;
    b.suicide_release(0);
    assert!(b.units[0].hp <= 0 && b.units[1].hp <= 0);
    assert_eq!(b.units[2].hp, 100);
    assert_eq!(b.impacts().len(), 1);
    assert_eq!((b.impacts()[0].from, b.impacts()[0].tx), (1, 1));
    assert!(b.projectiles.flights.is_empty());
}

/// Infantry `ids` standing one cell apart. Type 1 carries a weapon that
/// arms charges, and a charge does 90 damage within a cell and a half.
fn bombers(ids: &[(u32, u8)], bomber: impl Fn(u32) -> bool) -> Battle {
    let units = ids
        .iter()
        .enumerate()
        .map(|(x, &(id, side))| Unit {
            kind: KIND_INFANTRY,
            side,
            ..unit(id, x as i32, 0)
        })
        .collect::<Vec<_>>();
    let width = units.len();
    let mut b = Battle::new(width as i32, 1, units, vec![false; width]);
    b.set_campaign(true);
    let mut arming = payload(400, 0);
    arming.effects.ivan_bomb = true;
    b.bind_death_payloads(1, 0, [Some(arming); 2]);
    b.set_combat_damage(crate::battle::CombatDamage {
        ivan_damage: 90,
        ..Default::default()
    });
    let mut charge = payload(0, 1);
    charge.blast.spread_256 = 384;
    charge.blast.edge_1000 = 250;
    charge.impact_id = 7;
    b.set_charge_payload(charge);
    for &(id, _) in ids {
        bind(&mut b, id, bomber(id));
    }
    b
}

fn kill(b: &mut Battle, id: u32) {
    let ui = b.index_of(id).unwrap();
    b.units[ui].hp = 0;
    b.combat_fell(ui, 1);
}

fn health(b: &Battle) -> Vec<i32> {
    b.units.iter().map(|u| u.hp).collect()
}

fn attached(b: &Battle) -> usize {
    let armed = |v: &&crate::battle::CombatVisual| v.kind == CombatVisualKind::ChargeAttached;
    b.combat_visuals().iter().filter(armed).count()
}

#[test]
fn a_dying_bomber_goes_off_with_the_charge_damage_and_spares_nobody() {
    let row = [
        (1, SIDE_PLAYER),
        (2, SIDE_PLAYER),
        (3, SIDE_ENEMY),
        (4, SIDE_ENEMY),
        (5, SIDE_ENEMY),
    ];
    for elite in [false, true] {
        let mut b = bombers(&row, |id| id == 3);
        if elite {
            b.abilities.rows[2].veteran.level = VeteranLevel::Elite;
        }
        kill(&mut b, 3);
        // 90 falls to a quarter at a cell and a half, so half at one cell.
        assert_eq!(health(&b), [100, 55, 0, 55, 100]);
        let [blast] = b.impacts() else {
            panic!("one explosion")
        };
        assert_eq!(
            (
                blast.from,
                blast.tx,
                blast.effect.profile,
                blast.effect.damage
            ),
            (3, 2, 7, 90)
        );
        assert_eq!(attached(&b), 1);
        assert!(!b.has_ivan_charge(3));
    }
}

#[test]
fn only_infantry_can_arm_a_charge_with_its_death_weapon() {
    let mut b = bombers(&[(1, SIDE_PLAYER), (2, SIDE_ENEMY)], |id| id == 1);
    b.units[0].kind = KIND_TANK;
    kill(&mut b, 1);
    assert_eq!(health(&b), [0, 100]);
    assert!(b.impacts().is_empty());
    assert_eq!(attached(&b), 0);
}

fn plant(b: &mut Battle, planter: u32, host: u32) {
    let (ai, ti) = (b.index_of(planter).unwrap(), b.index_of(host).unwrap());
    let arm = WarheadEffects {
        ivan_bomb: true,
        ..Default::default()
    };
    assert!(b.warhead_hit(ai, ti, 0, 0, Some(arm)).applied_special);
    assert!(b.has_ivan_charge(host));
}

#[test]
fn a_bomber_carrying_a_charge_explodes_once_when_shot_and_twice_when_its_fuse_burns_down() {
    let row = [(1, SIDE_ENEMY), (2, SIDE_PLAYER), (3, SIDE_PLAYER)];
    let mut b = bombers(&row, |id| id == 2);
    plant(&mut b, 1, 2);
    kill(&mut b, 2);
    // The planter is not hurt by its own charge.
    assert_eq!(health(&b), [100, 0, 55]);
    assert_eq!(b.impacts().len(), 1);
    assert_eq!(attached(&b), 0);

    let mut b = bombers(&row, |id| id == 2);
    plant(&mut b, 1, 2);
    b.units[1].hp = 90;
    for _ in 0..b.combat_damage_rules().ivan_timed_delay {
        b.tick_status();
    }
    // The host drops the first charge before it goes off, so its death
    // arms another. That one belongs to the host.
    assert_eq!(health(&b), [55, 0, 10]);
    assert_eq!(
        b.impacts().iter().map(|s| s.from).collect::<Vec<_>>(),
        [1, 2]
    );
}

#[test]
fn a_blast_that_uses_up_other_charges_does_not_skip_a_fuse() {
    let row = [
        (1, SIDE_PLAYER),
        (2, SIDE_ENEMY),
        (3, SIDE_ENEMY),
        (4, SIDE_ENEMY),
        (5, SIDE_ENEMY),
    ];
    let mut b = bombers(&row, |_| false);
    for host in [2, 3, 5] {
        plant(&mut b, 1, host);
    }
    b.units[1].hp = 1;
    b.units[2].hp = 1;
    let delay = b.combat_damage_rules().ivan_timed_delay;
    for _ in 1..delay {
        b.tick_status();
    }
    assert_eq!(b.ivan_ticks_left(5), Some(1));
    b.tick_status();
    assert!([2, 3, 5].iter().all(|&id| !b.has_ivan_charge(id)));
    assert_eq!(b.impacts().len(), 3);
}

#[test]
fn the_death_weapon_precedes_an_attached_charge_inside_a_chain() {
    let row = [
        (1, SIDE_ENEMY),
        (2, SIDE_PLAYER),
        (3, SIDE_PLAYER),
        (4, SIDE_PLAYER),
    ];
    let mut b = bombers(&row, |id| id == 2 || id == 3);
    b.bind_death_payloads(1, 0, [Some(payload(100, 1)); 2]);
    plant(&mut b, 1, 3);
    kill(&mut b, 2);
    let order: Vec<_> = b
        .impacts()
        .iter()
        .map(|s| (s.from, s.effect.profile))
        .collect();
    assert_eq!(order, [(2, 13), (3, 13), (1, 7)]);
    assert!(b.projectiles.deaths.pending.is_empty() && b.projectiles.deaths.suspended.is_empty());
}

#[test]
fn scripted_losses_chain_once_and_keep_the_actual_attacker() {
    use crate::battle::CampaignEvent;
    let mut b = Battle::new(
        6,
        1,
        vec![unit(1, 0, 0), unit(2, 1, 0), unit(3, 2, 0)],
        vec![false; 6],
    );
    b.set_campaign(true);
    for id in [1, 2] {
        bind(&mut b, id, true);
    }
    b.units[2].hp = 180;
    b.bind_death_payloads(1, 0, [Some(payload(100, 1)); 2]);
    b.scenario_destroy(&[2, 1, 1]);
    assert_eq!(health(&b), [80]);
    assert_eq!(
        b.impacts().iter().map(|s| s.from).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(b.campaign_events().len(), 2);
    assert!(
        b.campaign_events()
            .contains(&CampaignEvent::Destroyed { id: 1, attacker: 0 })
    );
    assert!(
        b.campaign_events()
            .contains(&CampaignEvent::Destroyed { id: 2, attacker: 1 })
    );
    assert!(b.campaign_health_changes().is_empty());
    b.tick();
    let wounds: Vec<_> = b
        .campaign_health_changes()
        .iter()
        .map(|w| (w.0, w.4))
        .collect();
    assert_eq!(wounds, [(1, false), (2, true), (3, true)]);
    b.tick();
    assert!(b.campaign_health_changes().is_empty());
}

#[test]
fn invisible_death_weapon_offsets_the_image_once_even_without_art() {
    for inviso in [false, true] {
        let mut b = Battle::new(5, 5, vec![unit(1, 2, 2)], vec![false; 25]);
        b.set_campaign(true);
        bind(&mut b, 1, true);
        let mut weapon = payload(100, 1);
        weapon.inviso = inviso;
        b.bind_death_payloads(1, 0, [Some(weapon); 2]);
        let mut expected = b.scenario_rng.clone();
        let centre = b.object_center_256(0);
        let image = if inviso {
            b.radial_point(centre, 32, expected.next_u32() as u8)
        } else {
            centre
        };
        b.scenario_destroy(&[1]);
        assert_eq!(b.scenario_rng, expected);
        assert_eq!(b.impacts()[0].effect.projectile_position, Some(image));
        assert_eq!(b.impacts()[0].effect.animation_id, 0);
    }
}

#[test]
fn a_vehicle_launches_pieces_before_its_payload_and_selects_the_hull_afterwards() {
    use crate::battle::ImpactTiming;
    use crate::combat::debris::{Launch, Profile, pick_explosion};
    let profile = Profile {
        min: 0,
        max: 4,
        explosions: 3,
        explosions_ticks: vec![8; 3],
        pieces: vec![Launch {
            horizontal: 80,
            vertical: (20, 60),
            spin: (0, 90),
            voxel: true,
            delay: (1, 1),
        }],
        voxel_maximums: vec![4],
        ..Default::default()
    };
    for seed in 0..12 {
        let mut b = Battle::new(5, 5, vec![unit(1, 2, 2)], vec![false; 25]);
        b.set_campaign(true);
        b.seed_scenario(seed);
        bind(&mut b, 1, true);
        b.set_impact_timing(vec![ImpactTiming {
            land: vec![8],
            ..Default::default()
        }]);
        let mut weapon = payload(100, 1);
        weapon.inviso = true;
        weapon.impact_id = 1;
        b.bind_death_payloads(1, 0, [Some(weapon); 2]);
        let mut rng = b.scenario_rng.clone();
        let pieces = profile.roll_pieces(&mut || rng.next_u32());
        let point = b.radial_point(b.object_center_256(0), 32, rng.next_u32() as u8);
        let hull = pick_explosion(profile.explosions, false, &mut || rng.next_u32());
        b.set_loss_profiles([(1, profile.clone())].into());
        b.scenario_destroy(&[1]);
        let loss = b.vehicle_loss(1).unwrap();
        let effect = b.impacts()[0].effect;
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(loss.pieces, pieces.pieces);
        assert_eq!(effect.projectile_position, Some(point));
        assert_eq!(loss.explosion, hull);
        assert_eq!(loss.first_piece_id == 0, loss.pieces.is_empty());
        assert!(
            loss.first_piece_id < effect.animation_id && effect.animation_id < loss.explosion_id
        );
    }
}

#[test]
fn nested_death_animation_clocks_follow_blast_then_body_for_each_loss() {
    use crate::battle::ImpactTiming;
    use crate::combat::debris::Profile;
    let mut b = Battle::new(5, 3, vec![unit(1, 1, 1), unit(2, 2, 1)], vec![false; 15]);
    b.set_campaign(true);
    b.set_impact_timing(vec![ImpactTiming {
        land: vec![8],
        ..Default::default()
    }]);
    b.set_loss_profiles(
        [(
            1,
            Profile {
                explosions: 1,
                explosions_ticks: vec![8],
                ..Default::default()
            },
        )]
        .into(),
    );
    for id in [1, 2] {
        bind(&mut b, id, true);
    }
    let mut weapon = payload(100, 1);
    weapon.impact_id = 1;
    b.bind_death_payloads(1, 0, [Some(weapon); 2]);
    b.scenario_destroy(&[1]);
    let clocks = [
        b.impacts()[1].effect.animation_id,
        b.vehicle_loss(2).unwrap().explosion_id,
        b.impacts()[0].effect.animation_id,
        b.vehicle_loss(1).unwrap().explosion_id,
    ];
    assert!(clocks[0] > 0 && clocks.windows(2).all(|pair| pair[0] < pair[1]));
    for age in [0, 0, 1, 2] {
        for clock in clocks {
            assert_eq!(b.impact_age(clock), Some(age));
        }
        b.tick();
    }
}

#[test]
fn scripted_carrier_loss_never_detonates_a_hidden_passenger() {
    for (forced, explosive) in [(true, true), (true, false), (false, true), (false, false)] {
        let passenger = Unit {
            kind: KIND_INFANTRY,
            ..unit(1, 1, 1)
        };
        let mut b = Battle::new(
            6,
            4,
            vec![passenger, unit(2, 2, 1), unit(3, 3, 1)],
            vec![false; 24],
        );
        b.set_campaign(true);
        bind(&mut b, 1, true);
        bind(&mut b, 2, explosive);
        b.bind_death_payloads(1, 0, [Some(payload(40, 2)); 2]);
        assert!(b.board(&[(1, 1)], 2, 2, 1));
        b.clear_campaign_events();
        if forced {
            b.scenario_destroy(&[2]);
        } else {
            b.scenario_detonate(2, 1, payload(100, 0).blast, Default::default());
        }
        assert_eq!(b.carried_count(), 0);
        assert_eq!(b.index_of(1).is_some(), !forced && !explosive);
        assert_eq!(
            b.campaign_events().len(),
            if forced || explosive { 2 } else { 1 }
        );
        assert_eq!(b.impacts().len(), usize::from(explosive));
        if explosive {
            assert_eq!(b.impacts()[0].from, 2);
        }
        assert_eq!(
            b.units[b.index_of(3).unwrap()].hp,
            if explosive { 60 } else { 100 }
        );
    }
}

#[test]
fn purged_riders_cannot_escape_a_transport_lost_to_a_chain_reaction() {
    use crate::battle::CampaignEvent;
    for listed in [false, true] {
        let rider = Unit {
            kind: KIND_INFANTRY,
            ..unit(3, 3, 1)
        };
        let mut b = Battle::new(
            6,
            4,
            vec![unit(1, 1, 1), unit(2, 2, 1), rider],
            vec![false; 24],
        );
        b.set_campaign(true);
        bind(&mut b, 1, true);
        bind(&mut b, 3, true);
        b.bind_death_payloads(1, 0, [Some(payload(100, 1)); 2]);
        assert!(b.board(&[(3, 1)], 2, 2, 1));
        b.clear_campaign_events();
        b.scenario_destroy(if listed { &[1, 2, 3] } else { &[1, 2] });
        assert_eq!(b.carried_count(), 0);
        assert_eq!(b.index_of(3).is_none(), listed);
        assert_eq!(b.impacts().len(), 1);
        assert!(
            b.campaign_events()
                .contains(&CampaignEvent::Destroyed { id: 2, attacker: 1 })
        );
        assert_eq!(
            b.campaign_events()
                .contains(&CampaignEvent::Destroyed { id: 3, attacker: 0 }),
            listed
        );
    }
}

#[test]
fn script_deletion_removes_both_the_death_weapon_and_the_attached_charge() {
    let mut b = bombers(
        &[(1, SIDE_ENEMY), (2, SIDE_PLAYER), (3, SIDE_PLAYER)],
        |id| id == 2,
    );
    plant(&mut b, 1, 2);
    b.script_delete(SIDE_PLAYER, &[2]);
    assert_eq!(health(&b), [100, 100]);
    assert!(b.impacts().is_empty());
    assert!(!b.has_ivan_charge(2));
}

#[test]
fn a_crushed_bomber_and_the_charge_on_it_stay_silent() {
    use crate::battle::LossCause;
    for charged in [false, true] {
        let mut b = bombers(
            &[(1, SIDE_ENEMY), (2, SIDE_PLAYER), (3, SIDE_PLAYER)],
            |id| id == 2,
        );
        if charged {
            plant(&mut b, 1, 2);
        }
        b.units[1].hp = 0;
        b.record_fall(1, 0, SIDE_PLAYER, LossCause::Crush);
        b.cull_dead();
        assert_eq!(health(&b), [100, 100]);
        assert!(b.impacts().is_empty());
    }
}

#[test]
fn a_body_that_drops_into_water_only_sets_off_an_attached_charge() {
    use crate::battle::LossCause;
    let row = [(1, SIDE_ENEMY), (2, SIDE_PLAYER), (3, SIDE_PLAYER)];
    for (charged, spared) in [(false, 100), (true, 55)] {
        let mut b = bombers(&row, |id| id == 2);
        if charged {
            plant(&mut b, 1, 2);
        }
        b.units[1].hp = 0;
        b.record_fall(1, 0, SIDE_PLAYER, LossCause::Drowned);
        assert_eq!(health(&b), [100, 0, spared]);
    }
}

#[test]
fn a_row_of_bombers_goes_off_in_one_step_in_the_same_order_every_time() {
    let row: Vec<_> = (1..=9).map(|id| (id, SIDE_ENEMY)).collect();
    let run = || {
        let mut b = bombers(&row, |_| true);
        for u in &mut b.units {
            u.hp = 40;
        }
        kill(&mut b, 5);
        assert!(health(&b).iter().all(|&hp| hp <= 0));
        (
            b.impacts().iter().map(|s| s.from).collect::<Vec<_>>(),
            b.sync_stamp(),
        )
    };
    let (order, stamp) = run();
    assert_eq!(order.len(), 9);
    assert_eq!(run(), (order, stamp));
}

fn fuse_line(count: u32, spacing: i32) -> Battle {
    let width = (count as i32 - 1) * spacing + 1;
    let buildings = (1..=count)
        .map(|id| Unit {
            kind: KIND_BASE,
            hp: 1,
            ..unit(id, (id as i32 - 1) * spacing, 0)
        })
        .collect();
    let mut b = Battle::new(width, 1, buildings, vec![false; width as usize]);
    b.set_campaign(true);
    let mut p = payload(150, 4);
    p.effects = WarheadEffects {
        causes_delay_kill: true,
        delay_kill_frames: 5,
        delay_kill_at_max_1000: 7000,
        ..Default::default()
    };
    for id in 1..=count {
        assert!(b.reserve_structure(id, 1, 1));
        assert!(b.configure_abilities(
            id,
            UnitAbilityBind {
                type_key: 1,
                explodes: true,
                eligible_for_delay_kill: true,
                ..Default::default()
            }
        ));
    }
    b.bind_death_payloads(1, 0, [Some(p); 2]);
    b
}

#[test]
fn one_hp_buildings_detonate_in_waves_without_extending_an_existing_fuse() {
    let mut b = fuse_line(6, 2);
    b.detonate_power(
        SIDE_ENEMY,
        0,
        (0, 0),
        payload(10, 1).blast,
        WarheadEffects::default(),
    );
    for tick in 0..=90 {
        b.tick = tick;
        b.tick_status();
        let expected = [0, 20, 35, 55, 70, 90]
            .iter()
            .filter(|&&t| t <= tick)
            .count();
        assert_eq!(
            b.units.iter().filter(|u| u.hp <= 0).count(),
            expected,
            "step {tick}"
        );
        assert_eq!(b.impacts().len(), expected);
    }
}

#[test]
fn delayed_death_requires_a_lethal_hit_and_an_eligible_receiver() {
    let mut b = fuse_line(3, 1);
    b.abilities.rows[1].eligible_for_delay_kill = false;
    for row in &mut b.abilities.rows {
        row.explodes = false;
    }
    b.units[2].hp = 200;
    let effects = WarheadEffects {
        causes_delay_kill: true,
        delay_kill_frames: 8,
        delay_kill_at_max_1000: 2000,
        ..Default::default()
    };
    b.detonate_power(SIDE_ENEMY, 0, (0, 0), payload(100, 2).blast, effects);
    assert_eq!(b.units[0].hp, 1);
    assert!(b.units[1].hp <= 0);
    assert_eq!(b.units[2].hp, 100);
    let stamp = b.sync_stamp();
    b.status_delay_kill(1, 50, 0, SIDE_ENEMY);
    assert_eq!(b.sync_stamp(), stamp);
    b.status_delay_kill(1, 3, 0, SIDE_ENEMY);
    assert_ne!(b.sync_stamp(), stamp);
    b.tick = 3;
    b.tick_status();
    assert_eq!(b.units[0].hp, 0);
    b.tick = 64;
    b.tick_status();
    assert_eq!(b.units[2].hp, 100);
}

#[test]
fn fuse_interpolation_uses_whole_cell_span_and_truncates_once() {
    let e = WarheadEffects {
        causes_delay_kill: true,
        delay_kill_frames: 5,
        delay_kill_at_max_1000: 7000,
        ..Default::default()
    };
    assert_eq!(e.delay_at(0, 0), 5);
    assert_eq!(e.delay_at(256, 4 * 256), 12);
    assert_eq!(e.delay_at(768, 4 * 256), 27);
    assert_eq!(e.delay_at(512, 4 * 256 + 64), 20);
}

#[test]
fn retiring_building_displaces_only_its_actual_active_successor() {
    for (order, missed) in [([2, 1, 3], true), ([2, 3, 1], false), ([1, 2, 3], false)] {
        let mut b = fuse_line(3, 1);
        b.start_object_visits(&order.map(|id| (id, 0)));
        for row in &mut b.abilities.rows {
            row.explodes = false;
        }
        b.status_delay_kill(2, 3, 0, SIDE_ENEMY);
        b.status_delay_kill(1, 4, 0, SIDE_ENEMY);
        b.tick = 3;
        b.tick_status();
        assert_eq!(b.units[1].hp, 0);
        b.tick = 4;
        b.tick_status();
        assert_eq!(b.units[0].hp > 0, missed, "{order:?}");
        b.tick = 5;
        b.tick_status();
        assert_eq!(b.units[0].hp, 0);
    }
}
