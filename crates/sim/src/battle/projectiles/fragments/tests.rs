use super::*;
use crate::battle::{
    Ballistics, ImpactTiming, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Shot, Unit, UnitAbilityBind,
};
use crate::combat::debris::{Launch, Motion, Profile, SCALE};
use crate::map::{BridgeDeck, Grid};
use alloc::{collections::BTreeMap, vec, vec::Vec};

fn effect(name: &[u8], ticks: u32) -> Effect {
    let mut value = Effect {
        ticks,
        ..Effect::default()
    };
    value.name[..name.len()].copy_from_slice(name);
    value
}

fn flat(width: u16, height: u16, units: Vec<Unit>) -> Battle {
    let n = usize::from(width) * usize::from(height);
    let mut b = Battle::new(width.into(), height.into(), units, vec![false; n]);
    assert!(b.bind_terrain(Grid::from_surface(width, height, &vec![1; n], &vec![2; n]).unwrap()));
    b
}

fn visit(b: &mut Battle, tick: u32) {
    b.tick = tick;
    b.advance_projectiles();
    b.visit_projectiles(0);
}

#[test]
fn lightning_throws_metal_only_for_disturbed_ground_or_exposed_material() {
    use crate::battle::KIND_INFANTRY;
    use crate::combat::debris::Source;

    let profile = Profile {
        pieces: vec![Launch::shp(15_000, 3_500, 900, None)],
        ..Default::default()
    };
    for (kind, damage, expect) in [
        (KIND_TANK, 100, false),
        (KIND_TANK, 300, true),
        (KIND_INFANTRY, 300, false),
    ] {
        let mut b = flat(
            8,
            8,
            vec![Unit {
                id: 2,
                side: SIDE_ENEMY,
                kind,
                x: 3,
                y: 4,
                hp: 300,
            }],
        );
        b.set_campaign(true);
        let site = b.strike_site(3, 4);
        assert_eq!(site.occupant, Some(2));
        b.scenario_damage(3, 4, damage);
        b.finish_lightning(SIDE_PLAYER, 3, 4, site, &profile);
        let burst = b.drain_impact_debris().next();
        assert_eq!(burst.is_some(), expect);
        if let Some((_, source, burst)) = burst {
            assert_eq!(source, Source::Metallic);
            assert!((2..=4).contains(&burst.pieces.len()));
            for (slot, (_, motion)) in burst.pieces.iter().enumerate() {
                let sample = b
                    .fragment_sample(burst.first_piece_id + slot as u64)
                    .unwrap();
                assert_eq!(motion.z, 10 * SCALE);
                assert_eq!(sample.position[2], burst.origin[2] + 10);
            }
        }
    }
    let mut b = flat(4, 4, vec![]);
    let mut surface = [1; 16];
    surface[1] = 11;
    assert!(b.bind_terrain(Grid::from_surface(4, 4, &surface, &[0; 16]).unwrap()));
    for x in [0, 1] {
        let site = b.strike_site(x, 0);
        b.finish_lightning(SIDE_PLAYER, x, 0, site, &profile);
        assert_eq!(b.drain_impact_debris().count(), x as usize);
    }
}

#[test]
fn lightning_sees_the_live_roadway_and_launches_debris_before_the_bridge_falls() {
    use crate::map::terrain::LandKind;
    let profile = Profile {
        pieces: vec![Launch::shp(15_000, 3_500, 900, None)],
        ..Default::default()
    };
    for (id, data, levels) in [(74, 1, 0), (24, 0, 4)] {
        let mut b = flat(8, 8, vec![]);
        b.terrain_grid_mut().unwrap().get_mut(3, 4).unwrap().land = LandKind::Water;
        b.field_seed_bridges(&[(3, 4, id, data)], 1500);
        let point = b.cell_aim_point(3, 4);
        let before = b.strike_site(3, 4);
        assert!(before.loose_material);
        assert_eq!(before.deck, levels);
        assert!(b.field_destroy_bridge_at(3, 4));
        b.finish_lightning(SIDE_PLAYER, 3, 4, before, &profile);
        let (event, _, burst) = b.drain_impact_debris().next().unwrap();
        assert_eq!(event.deck, levels);
        assert_eq!(burst.origin, point);
        let water = b.strike_site(3, 4);
        assert!(!water.loose_material);
        b.finish_lightning(SIDE_PLAYER, 3, 4, water, &profile);
        assert!(b.drain_impact_debris().next().is_none());
    }
}

#[test]
fn nonlethal_detonations_throw_independent_parts_without_vehicle_loss() {
    let mut b = flat(
        8,
        8,
        vec![Unit {
            id: 2,
            side: SIDE_ENEMY,
            kind: KIND_TANK,
            x: 3,
            y: 4,
            hp: 300,
        }],
    );
    b.set_impact_debris(BTreeMap::from([(
        1,
        Profile {
            min: 1,
            max: 3,
            pieces: vec![Launch::shp(15_000, 3_500, 900, None)],
            ..Default::default()
        },
    )]));
    for _ in 0..2 {
        b.detonate_flight(super::super::Flight {
            from_id: 1,
            firer_side: SIDE_PLAYER,
            to_id: 2,
            aim_x: 3,
            aim_y: 4,
            targets: crate::battle::TARGETS_ALL,
            impact_id: 1,
            damage: 100,
            verses: [1000; 11],
            ..Default::default()
        });
    }
    let bursts: Vec<_> = b.drain_impact_debris().collect();
    assert_eq!(bursts.len(), 2);
    for (event, id, burst) in bursts {
        assert_eq!(
            (event.kind, id),
            (
                CombatVisualKind::ImpactDebris,
                crate::combat::debris::Source::Weapon(1)
            )
        );
        assert!((1..3).contains(&burst.pieces.len()));
        let first = b.fragment_sample(burst.first_piece_id).unwrap();
        assert_eq!(first.position[2], burst.origin[2] + 30);
    }
    assert_eq!(b.units[0].hp, 100);
    assert!(b.combat_loss(2).is_none());
}

fn pending_lethal_hit() -> Battle {
    let tank = |id, side, x| Unit {
        id,
        side,
        x,
        y: 68,
        kind: KIND_TANK,
        hp: 1,
    };
    let mut b = flat(
        60,
        72,
        vec![tank(1, SIDE_PLAYER, 51), tank(2, SIDE_ENEMY, 55)],
    );
    assert!(b.configure_abilities(
        2,
        UnitAbilityBind {
            type_key: 6,
            ..Default::default()
        }
    ));
    b.set_loss_profiles(BTreeMap::from([(
        6,
        Profile {
            min: 3,
            max: 3,
            explosions: 1,
            explosions_ticks: vec![21],
            pieces: vec![Launch::shp(25_000, 25_000, 900, Some((220, 600)))],
            materials: vec![Material {
                expire: effect(b"Landing", 17),
                ..Material::default()
            }],
            ..Profile::default()
        },
    )]));
    b.set_impact_timing(vec![ImpactTiming {
        land: vec![13],
        ..ImpactTiming::default()
    }]);
    assert!(b.configure_ballistics(
        1,
        Ballistics {
            impact_id: 1,
            ..Ballistics::default()
        },
        Ballistics::default()
    ));
    b.tick = 82;
    b.shot_buf.push(Shot {
        from: 1,
        to: 2,
        tick: 82,
        x: 51,
        y: 68,
        tx: 55,
        ty: 68,
        flight: 0,
        style: 0,
        anim: [0; 16],
        slot: 0,
        yaw32: 0,
        hull_yaw32: 0,
        beam: None,
        effect: Default::default(),
    });
    assert!(b.enqueue_shot(0, 0, 0, 1));
    // Resume at the first loss draw, independently of setup and weapon reload.
    b.scenario_rng = crate::time::scenario::ScenarioRng::new(3);
    for _ in 0..443 {
        b.scenario_rng.next_u32();
    }
    assert_eq!(b.scenario_rng.clone().next_u32(), 1_016_953_153);
    b
}

#[test]
fn a_rocket_starts_its_blast_before_wreckage_but_a_shell_follows_it() {
    for powered in [false, true] {
        let mut b = pending_lethal_hit();
        let mut contact = b.projectiles.flights.pop().unwrap();
        contact.rocket = u32::from(powered);
        // The trajectory has already completed when the warhead starts.
        b.resolve_clusters(contact);
        let loss = b.vehicle_loss(2).unwrap();
        let blast = b.impacts()[0].effect.animation_id;
        assert_ne!(blast, 0);
        assert_eq!(blast < loss.first_piece_id, powered);
        assert_eq!(blast < loss.explosion_id, powered);
        assert_eq!(
            b.projectiles
                .animations
                .iter()
                .filter(|row| row.id == blast)
                .count(),
            1
        );
    }
}

fn lethal_hit() -> Battle {
    let mut b = pending_lethal_hit();
    b.visit_projectiles(0);
    b
}

#[test]
fn three_fragments_and_their_landing_clocks_follow_the_shared_visit_order() {
    // Absolute heights observed after each visit pass, starting at tick 82.
    // Unvisited sprites first appear ten leptons below their flight origin.
    let heights: [&[i32]; 3] = [
        &[
            228, 266, 293, 319, 344, 367, 388, 408, 427, 445, 461, 475, 488, 500, 511, 520, 527,
            533, 538, 542, 544, 544, 543, 541, 538, 533, 526, 518, 509, 499, 487, 473, 458, 442,
            425, 406, 385, 363, 340, 316, 290, 262, 233,
        ],
        &[
            228, 263, 287, 310, 332, 352, 370, 387, 403, 418, 431, 442, 452, 461, 469, 475, 479,
            482, 484, 485, 484, 481, 477, 472, 466, 458, 448, 437, 425, 412, 397, 380, 362, 343,
            323, 301, 277, 252, 226,
        ],
        &[
            275, 311, 346, 379, 411, 442, 471, 499, 525, 550, 574, 596, 617, 636, 654, 671, 686,
            700, 712, 723, 733, 741, 748, 753, 757, 760, 761, 761, 759, 756, 752, 746, 739, 730,
            720, 709, 696, 682, 666, 666, 649, 631, 611, 611, 590, 567, 543, 518, 491, 463, 433,
            402, 370, 336, 301, 264, 226,
        ],
    ];
    let mut b = lethal_hit();
    let loss = b.vehicle_loss(2).unwrap();
    assert_eq!(loss.origin, [14080, 17408, 208]);
    assert_eq!(loss.pieces.len(), 3);
    let first = loss.first_piece_id;
    let explosion = loss.explosion_id;
    let contact = b.impacts()[0].effect.animation_id;
    let mut landings = [0; 3];
    for tick in 82..=157 {
        if tick != 82 {
            visit(&mut b, tick);
        }
        let elapsed = tick - 82;
        assert_eq!(b.impact_age(explosion), (tick < 103).then_some(elapsed));
        assert_eq!(b.impact_age(contact), (tick < 95).then_some(elapsed));
        let last_age = elapsed + 1 - u32::from(tick >= 121) - u32::from(tick >= 125);
        for (i, (vx, vy, age)) in [(-2, -10, elapsed), (-18, 9, elapsed), (-3, -18, last_age)]
            .into_iter()
            .enumerate()
        {
            let sample = b.fragment_sample(first + i as u64);
            let Some(&height) = heights[i].get(elapsed as usize) else {
                assert_eq!(sample, None, "piece {i} t{tick}");
                continue;
            };
            let p = sample.unwrap();
            assert_eq!(
                (p.age, p.floor, p.delay),
                (age, 208, 1),
                "piece {i} t{tick}"
            );
            let n = age as i32;
            let z = height + if age == 0 { 10 } else { 0 };
            assert_eq!(
                p.position,
                [14080 + vx * n, 17408 + vy * n, z],
                "piece {i} t{tick}"
            );
        }
        let landing = match tick {
            121 => Some((0, [13378, 17759, 208])),
            125 => Some((1, [13994, 16978, 208])),
            139 => Some((2, [13912, 16400, 208])),
            _ => None,
        };
        if let Some((i, point)) = landing {
            let [fx] = b.fragment_effects() else {
                panic!("expected one landing at t{tick}")
            };
            assert_eq!((fx.tick, fx.target, fx.position), (tick, 2, point));
            assert_eq!(fx.name, effect(b"Landing", 17).name);
            assert!(fx.on_ground);
            landings[i] = fx.animation_id;
        } else {
            assert!(b.fragment_effects().is_empty(), "stale effect at t{tick}");
        }
        // The second clock loses visits on 138 and 139, the third on 144.
        let expected = [
            (121..=137).contains(&tick).then(|| tick - 121),
            (125..=143)
                .contains(&tick)
                .then(|| tick - 125 - u32::from(tick >= 138) - u32::from(tick >= 139)),
            (139..=156)
                .contains(&tick)
                .then(|| tick - 139 - u32::from(tick >= 144)),
        ];
        assert_eq!(landings.map(|id| b.impact_age(id)), expected, "t{tick}");
    }
    assert!(b.projectiles.animations.is_empty());
    assert!(b.projectiles.fragments.is_empty());
}

fn launch(b: &mut Battle, x: i32, height: i32, vx: i32, vz: i32, material: Material) -> u64 {
    let id = b.queue_animation(u32::MAX);
    let motion = Motion {
        z: height * SCALE,
        vx: vx * SCALE,
        vz: vz * SCALE,
        delay: 1,
        ..Motion::default()
    };
    b.projectiles.fragments.push(Fragment {
        id,
        target: 9,
        side: SIDE_ENEMY,
        age: 0,
        flight: Flight::new(motion, x, 0, 208),
        floor: 208,
        material,
    });
    id
}

#[test]
fn lossless_bounces_require_a_finite_lifetime() {
    for (elasticity, duration, rebounds) in [(SCALE, 0, false), (SCALE, 22, true), (800, 0, true)] {
        let mut b = flat(1, 1, vec![]);
        let material = Material {
            elasticity,
            duration,
            expire: effect(b"Landing", 1),
            ..Material::default()
        };
        let id = launch(&mut b, 0, 30, 0, 0, material);
        b.projectiles.fragments[0].flight = Flight::new(
            Motion {
                vz: 3500,
                ..Motion::default()
            },
            0,
            0,
            238,
        );
        let mut contacts = 0;
        for t in 1..=128 {
            visit(&mut b, t);
            if t == 9 {
                assert_eq!(b.fragment_sample(id).is_some(), rebounds);
            }
            for fx in b.fragment_effects() {
                assert_eq!(fx.name, material.expire.name);
                contacts += 1;
                if !rebounds {
                    assert_eq!((fx.tick, fx.position, fx.on_ground), (9, [0, 0, 208], true));
                }
            }
        }
        assert_eq!(contacts, 1);
        assert!(b.projectiles.fragments.is_empty());
        assert!(b.projectiles.animations.is_empty());
    }
}

#[test]
fn trail_emits_once_per_interval_and_contact_replaces_the_last_puff() {
    let mut b = flat(2, 1, vec![]);
    let material = Material {
        interval: 2,
        trailer: effect(b"Trail", 1),
        expire: effect(b"Landing", 2),
        ..Material::default()
    };
    let id = launch(&mut b, 0, 10, 0, 3, material);
    for tick in 1..=7 {
        visit(&mut b, tick);
        assert_eq!(b.fragment_sample(id).is_some(), tick < 6);
        if tick % 2 != 0 {
            assert!(b.fragment_effects().is_empty());
            continue;
        }
        let [fx] = b.fragment_effects() else {
            panic!("expected one emission at t{tick}")
        };
        assert_eq!((fx.tick, fx.target, fx.on_ground), (tick, 9, tick == 6));
        assert_eq!(
            fx.name,
            if tick == 6 {
                material.expire.name
            } else {
                material.trailer.name
            }
        );
        assert_eq!(
            fx.position,
            [0, 0, [219, 216, 208][(tick / 2 - 1) as usize]]
        );
        assert_eq!(b.impact_age(fx.animation_id), Some(0));
    }
}

#[test]
fn bridge_crossing_selects_the_live_deck_or_the_water_below_it() {
    for (height, deck) in [(418, true), (2, false)] {
        let mut b = flat(2, 1, vec![]);
        b.set_surfaces(vec![false, true], vec![]);
        assert!(b.set_terrain_bridge(1, 0, BridgeDeck::High, 4, None));
        let material = Material {
            elasticity: if deck { 0 } else { 800 },
            expire: effect(b"Hit", 1),
            splash: effect(b"Splash", 1),
            ..Material::default()
        };
        let id = launch(&mut b, 125, height, 8, -4, material);
        visit(&mut b, 1);
        assert!(b.fragment_sample(id).is_none());
        let [fx] = b.fragment_effects() else {
            panic!("missing surface impact")
        };
        assert_eq!(fx.position, [133, 0, if deck { 624 } else { 208 }]);
        assert_eq!(
            fx.name,
            if deck {
                material.expire.name
            } else {
                material.splash.name
            }
        );
        assert!(!fx.on_ground);
    }
}

#[test]
fn a_collapsed_span_cannot_catch_a_falling_piece() {
    let mut b = flat(2, 1, vec![]);
    b.set_surfaces(vec![false, true], vec![]);
    assert!(b.set_terrain_bridge(1, 0, BridgeDeck::High, 4, None));
    let id = launch(&mut b, 256, 422, 0, 0, Material::default());
    visit(&mut b, 1);
    assert_eq!(b.fragment_sample(id).unwrap().floor, 624);
    assert!(b.destroy_terrain_bridge(1, 0));
    visit(&mut b, 2);
    visit(&mut b, 3);
    let p = b.fragment_sample(id).unwrap();
    assert_eq!((p.position, p.floor), ([256, 0, 621], 208));
}

#[test]
fn ground_contact_uses_the_subcell_ramp_height_at_the_landing_point() {
    let mut b = flat(2, 1, vec![]);
    b.terrain_grid_mut().unwrap().get_mut(1, 0).unwrap().ramp = 1;
    let material = Material {
        expire: effect(b"Hit", 1),
        ..Material::default()
    };
    let id = launch(&mut b, 312, 79, 8, -4, material);
    visit(&mut b, 1);
    assert!(b.fragment_sample(id).is_none());
    let [fx] = b.fragment_effects() else {
        panic!("missing slope impact")
    };
    assert_eq!(fx.position, [320, 0, 286]);
    assert!(fx.on_ground);
}

#[test]
fn contact_damage_uses_physical_distance_armor_and_warhead_spread_without_an_extra_shot() {
    use crate::battle::UnitSpec;
    use crate::combat::debris::Blast;
    for (dx, dy, water, damage) in [
        (-114, -5, false, 3),
        (18, 88, false, 4),
        (129, 0, false, 0),
        (18, 88, true, 0),
    ] {
        let mut b = flat(
            4,
            4,
            vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                x: 1,
                y: 1,
                hp: 400,
            }],
        );
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 400,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 5,
                verses: [0; 11],
                secondary: None,
            }
        ));
        let material = Material {
            blast: Some(Blast {
                damage: 20,
                spread_256: 128,
                edge_1000: 500,
                verses: [1000, 1000, 1000, 700, 700, 350, 750, 400, 200, 800, 1000],
                affects_allies: true,
                ..Blast::default()
            }),
            expire: effect(b"Contact", 17),
            splash: effect(b"Splash", 17),
            ..Material::default()
        };
        if water {
            let mut surface = vec![false; 16];
            surface[5] = true;
            b.set_surfaces(surface, vec![]);
        }
        launch(&mut b, 256 + dx, 1, 0, -2, material);
        b.projectiles.fragments[0].flight = Flight::new(
            Motion {
                vz: -2 * SCALE,
                ..Motion::default()
            },
            256 + dx,
            256 + dy,
            209,
        );
        visit(&mut b, 131);
        assert_eq!(b.units[0].hp, 400 - damage);
        assert_eq!(b.hits().len(), usize::from(damage != 0));
        assert!(b.impacts().is_empty());
        assert_eq!(b.fragment_effects().len(), 1);
        let effect = if water {
            material.splash
        } else {
            material.expire
        };
        assert_eq!(b.fragment_effects()[0].name, effect.name);
        visit(&mut b, 132);
        assert_eq!(b.units[0].hp, 400 - damage);
        assert!(b.hits().is_empty());
        assert!(b.fragment_effects().is_empty());
    }
}

#[test]
fn stationary_debris_uses_an_animation_slot_without_a_ballistic_draw() {
    let material = Material {
        stationary: true,
        duration: 1,
        ..Material::default()
    };
    let profile = Profile {
        min: 1,
        max: 2,
        pieces: vec![Launch::shp(15_000, 3_500, 900, None)],
        materials: vec![material],
        ..Profile::default()
    };
    let mut unexpected = || panic!("one fixed-rate, non-bouncing animation");
    let motion = profile.roll_pieces(&mut unexpected).pieces[0].1;
    assert_eq!(motion.z, 20 * SCALE);
    assert_eq!(profile.roll_surface(1, &mut unexpected).pieces[0].1.z, 0);
    let mut b = flat(8, 8, vec![]);
    let id = b.launch_fragment(0, SIDE_PLAYER, [512, 512, 208], motion, material);
    visit(&mut b, 1);
    let sample = b.fragment_sample(id).unwrap();
    assert!(sample.stationary);
    assert_eq!(sample.position, [512, 512, 228]);
    visit(&mut b, 2);
    assert_eq!(b.fragment_sample(id), None);
}

#[test]
fn fragment_contact_uses_a_live_foundation_and_not_the_displayed_roof() {
    use crate::battle::{KIND_BASE, Quarters};

    let foundation = |kind, width, mobile| {
        let mut b = flat(
            4,
            2,
            vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                kind,
                x: 1,
                y: 0,
                hp: 400,
            }],
        );
        if kind == KIND_BASE {
            assert!(b.reserve_structure(1, width, 1));
            b.set_structure_roof(1, 9);
            assert!(b.configure_quarters(
                1,
                Quarters {
                    undeploys_to_vehicle: mobile,
                    ..Quarters::default()
                }
            ));
        }
        b
    };
    let effect = Material {
        expire: effect(b"Hit", 1),
        ..Material::default()
    };
    for (kind, width, mobile, x, removed, catches) in [
        (KIND_BASE, 2, false, 512, false, true),
        (KIND_BASE, 2, true, 512, false, true),
        (KIND_BASE, 2, false, 512, true, false),
        (KIND_BASE, 2, false, 768, false, false),
        (KIND_BASE, 1, false, 256, false, true),
        (KIND_BASE, 1, true, 256, false, false),
        (KIND_TANK, 1, false, 256, false, false),
    ] {
        let mut b = foundation(kind, width, mobile);
        let id = launch(&mut b, x, 152, 0, 0, effect);
        visit(&mut b, 1);
        assert!(b.fragment_sample(id).is_some());
        if removed {
            assert!(b.remove_structure(1));
        }
        visit(&mut b, 2);
        assert_eq!(b.fragment_sample(id).is_none(), catches);
        if catches {
            assert_eq!(b.fragment_effects()[0].position, [x, 0, 208]);
        }
    }
}
