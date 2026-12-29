use super::*;
use crate::rules::{Rules, Sections};
use rera21_sim::battle::{KIND_INFANTRY, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp};
use std::collections::HashMap;

fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
    let mut map = Sections::new();
    for (name, pairs) in entries {
        map.insert(
            (*name).to_string(),
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }
    map
}

#[test]
fn reward_vehicle_binds_the_named_type_and_pays_the_correct_house() {
    let rules = Rules::new(&sections(&[
        ("VehicleTypes", &[("1", "Scout"), ("2", "Heavy")]),
        ("Scout", &[("Strength", "80"), ("CrateGoodie", "yes")]),
        ("Heavy", &[("Strength", "410"), ("CrateGoodie", "no")]),
        ("CrateRules", &[("UnitCrateType", "Heavy")]),
    ]));
    let mut session = super::super::BattleSession::new();
    let picker = Unit {
        id: 1,
        x: 3,
        y: 3,
        hp: 80,
        side: SIDE_ENEMY,
        kind: KIND_INFANTRY,
    };
    session.battle = Some(Battle::new(7, 7, vec![picker], vec![false; 49]));
    session.rules = Some(rules);
    session.next_id = 2;
    session
        .opponents
        .push(super::super::opponent::Opponent::for_side(
            100, SIDE_ENEMY, 2,
        ));
    session.settlement.players_mut().add_seat(SIDE_ENEMY, 0, 2);
    let credits = session.battle.as_ref().unwrap().credits();
    session.credit_pickup(SIDE_ENEMY, 400);
    assert_eq!(session.opponents[0].credits(), 500);
    assert_eq!(session.settlement.players().seat(SIDE_ENEMY).credits, 500);
    assert_eq!(session.battle.as_ref().unwrap().credits(), credits);
    let grant = CrateGrant {
        picker: 1,
        x: 3,
        y: 3,
        side: SIDE_ENEMY,
        kind: PowerupKind::Unit,
        data: 0,
    };
    session.award_crate_vehicle(grant);
    let b = session.battle.as_ref().unwrap();
    assert_eq!(b.units().len(), 2);
    assert_eq!(b.units()[1].hp, 410);
    assert_eq!(b.units()[1].side, SIDE_ENEMY);
    assert_eq!(session.unit_meta[&2].type_id.as_deref(), Some("Heavy"));
    assert_eq!(b.combat_visuals().len(), 1);
    session.rules.as_mut().unwrap().crate_unit = None;
    let index = session.reward_type(grant).unwrap();
    assert_eq!(
        session
            .rules
            .as_ref()
            .unwrap()
            .get_by_index(index)
            .unwrap()
            .id,
        "Scout"
    );
}

#[test]
fn scripted_crates_and_map_slots_keep_payloads_even_with_zero_random_weight() {
    let rules = Rules::new(&sections(&[
        ("OverlayTypes", &[("1", "Chest")]),
        ("Chest", &[("Crate", "yes")]),
        (
            "CrateRules",
            &[("CrateImg", "Chest"), ("SoloCrateMoney", "654")],
        ),
        (
            "Powerups",
            &[("Speed", "0,Faster,yes,2"), ("Money", "1,Coin,yes,1250.0")],
        ),
    ]));
    let unit = Unit {
        id: 1,
        x: 0,
        y: 0,
        hp: 80,
        side: SIDE_PLAYER,
        kind: KIND_INFANTRY,
    };
    let mut b = Battle::new(5, 1, vec![unit], vec![false; 5]);
    FieldHost::bind(&mut b, Some(&rules), 1, false, 3);
    let mut overlays = vec![(1, 0, 0, 10)];
    seed_crate_overlays(&mut b, &rules, true, &mut overlays);
    assert!(overlays.is_empty());
    assert!(spawn_crate_action(&mut b, 10, 2, 0, false));
    assert!(spawn_crate_action(&mut b, 0, 3, 0, false));
    let rows = b.field_crates();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].data, 2000);
    assert_eq!(rows[1].data, rows[0].data);
    assert_eq!(rows[2].data, 1250);
    assert_eq!(rows[2].fixed_credits, Some(654));
}

#[test]
fn map_crate_slots_resolve_art_and_pay_a_single_fixed_solo_grant() {
    let rules = Rules::new(&sections(&[
        ("OverlayTypes", &[("1", "Stone"), ("3", "Chest")]),
        ("Chest", &[("Crate", "yes")]),
        (
            "CrateRules",
            &[
                ("CrateImg", "Chest"),
                ("WoodCrateImg", "Chest"),
                ("SilverCrate", "HealBase"),
                ("WoodCrate", "Money"),
                ("SoloCrateMoney", "357"),
            ],
        ),
        (
            "Powerups",
            &[("Veteran", "1,Star,yes,1"), ("Money", "1,Coin,yes,1200")],
        ),
    ]));
    let unit = Unit {
        id: 1,
        x: 0,
        y: 0,
        hp: 80,
        side: SIDE_PLAYER,
        kind: KIND_INFANTRY,
    };
    let mut b = Battle::new(4, 1, vec![unit], vec![false; 4]);
    let _host = FieldHost::bind(&mut b, Some(&rules), 1, false, 3);
    let mut overlays = vec![(0, 0, 1, 0), (1, 0, 1, 14), (2, 0, 0, 3)];
    seed_crate_overlays(&mut b, &rules, true, &mut overlays);
    assert_eq!(overlays, [(2, 0, 0, 3)]);
    assert_eq!(b.field_peek_crate(1, 0), Some(PowerupKind::Veteran));
    assert_eq!(rules.pickup_animation(PowerupKind::Veteran), Some("Star"));
    assert_eq!(b.field_pickup_crate(1), Some(PowerupKind::Money));
    assert_eq!(b.field_pickup_crate(1), None);
    let mut grants = Vec::new();
    b.field_drain_crate_grants(&mut grants);
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].data, 357);
    assert_eq!(b.combat_visuals().len(), 1);
    assert_eq!(
        b.combat_visuals()[0].kind,
        crate::battle::CombatVisualKind::CratePickup(PowerupKind::Money)
    );
}

#[test]
fn seeded_walls_use_overlay_crushability_and_clear_it_on_replacement() {
    let rules = Rules::new(&sections(&[
        (
            "OverlayTypes",
            &[
                ("1", "GASAND"),
                ("2", "CAFNCP"),
                ("3", "HEAVY"),
                ("4", "ORE"),
            ],
        ),
        ("GASAND", &[("Wall", "yes"), ("Crushable", "yes")]),
        ("CAFNCP", &[("Wall", "yes"), ("Crushable", "true")]),
        ("HEAVY", &[("Wall", "yes")]),
        ("ORE", &[("Crushable", "yes")]),
    ]));
    let mut battle = Battle::new(4, 1, vec![], vec![false; 4]);
    let mut grid = rera21_sim::map::Grid::default();
    grid.resize(4, 1);
    assert!(battle.bind_terrain(grid));
    let host = FieldHost::bind(&mut battle, Some(&rules), 1, false, 3);
    host.seed_map(
        &mut battle,
        MapPieces {
            overlays: &[(0, 0, 0, 0), (1, 0, 1, 0), (2, 0, 2, 0), (3, 0, 3, 0)],
            ..MapPieces::default()
        },
    );
    let cells = battle.terrain_grid().unwrap().cells();
    assert!(cells[0].wall_crushable && cells[1].wall_crushable);
    assert!(cells[2].wall && !cells[2].wall_crushable);
    assert!(!cells[3].wall && !cells[3].wall_crushable);
    host.seed_map(
        &mut battle,
        MapPieces {
            overlays: &[(0, 0, 2, 0), (1, 0, 3, 0)],
            ..MapPieces::default()
        },
    );
    let cells = battle.terrain_grid().unwrap().cells();
    assert!(cells[0].wall && !cells[0].wall_crushable);
    assert!(!cells[1].wall && !cells[1].wall_crushable);
}

#[test]
fn wall_crush_keeps_the_contact_cell_and_overlay_name_after_removal() {
    use super::super::{BattleSession, CombatVisualKind, VisionState};
    use rera21_sim::battle::KIND_TANK;

    let rules = Rules::new(&sections(&[
        (
            "OverlayTypes",
            &[("4", "Rock"), ("6", "ROCK"), ("8", "Panel")],
        ),
        ("Panel", &[("Wall", "yes"), ("Crushable", "yes")]),
        ("BuildingTypes", &[("1", "Post")]),
        ("Post", &[("Wall", "yes"), ("ToOverlay", "Panel")]),
    ]));
    let tank = Unit {
        id: 1,
        x: 0,
        y: 1,
        hp: 100,
        side: SIDE_PLAYER,
        kind: KIND_TANK,
    };
    let mut battle = Battle::new(4, 3, vec![tank], vec![false; 12]);
    let mut grid = rera21_sim::map::Grid::default();
    grid.resize(4, 3);
    assert!(battle.bind_terrain(grid));
    let host = FieldHost::bind(&mut battle, Some(&rules), 1, false, 3);
    host.seed_map(
        &mut battle,
        MapPieces {
            overlays: &[(1, 1, 1, 0), (2, 1, 1, 0)],
            ..MapPieces::default()
        },
    );
    assert!(battle.configure_loco_flags(1, true, false, false, false, false));
    battle.on_cell_entered(0, (0, 1), (1, 1));
    battle.on_cell_entered(0, (1, 1), (2, 1));
    assert!(battle.field_overlays().is_empty());
    assert_eq!(battle.combat_visuals().len(), 2);

    let mut session = BattleSession::new();
    let mut vision = VisionState::new(4, 3);
    vision.apply_effect(crate::mission::SightEffect::Reveal {
        x: 1,
        y: 1,
        radius: 0,
    });
    session.vision = Some(vision);
    session.battle = Some(battle);
    session.rules = Some(rules);
    session.collect_tick_fx(&mut Vec::new(), &mut Vec::new());
    let mut events = session.drain_combat_visuals();
    let (event, section) = events.next().unwrap();
    assert_eq!(event.kind, CombatVisualKind::WallCrushed { overlay: 1 });
    assert_eq!((event.x, event.y), (1, 1));
    assert_eq!(section.as_deref(), Some("Panel"));
    assert!(events.next().is_none());
}

#[test]
fn overlay_walls_follow_list_order_and_leave_minerals_walkable() {
    let mut ini = sections(&[("BARRIER", &[("Wall", "yes"), ("Strength", "900")])]);
    let mut names: Vec<_> = (1..=26)
        .map(|i| (i.to_string(), format!("SCENERY{i}")))
        .collect();
    names.push(("27".into(), "barrier".into()));
    names.push(("28".into(), "BARRIER".into()));
    names.push(("29".into(), "GEMS".into()));
    ini.insert("OverlayTypes".into(), names);
    let rules = Rules::new(&ini);
    let mut battle = Battle::new(8, 8, vec![], vec![false; 64]);
    let host = FieldHost::bind(&mut battle, Some(&rules), 1, false, 3);
    host.seed_map(
        &mut battle,
        MapPieces {
            overlays: &[(1, 1, 26, 0), (2, 1, 27, 11)],
            ..MapPieces::default()
        },
    );
    let overlays = battle.field_overlays();
    assert_eq!(overlays[0].wall_hp, 900);
    assert_eq!(overlays[1].wall_hp, 0);
}

#[test]
fn scenery_feedback_uses_revealed_footprints_and_live_weapons() {
    use super::super::{BattleSession, TerrainObject, VisionState};
    use SceneryAction::*;
    use rera21_sim::battle::{KIND_BASE, KIND_TANK};
    use rera21_sim::map::terrain::Grid;
    let actor = |id, kind| Unit {
        id,
        x: 1,
        y: id as i32,
        hp: 100,
        side: SIDE_PLAYER,
        kind,
    };
    let enemy = Unit {
        side: SIDE_ENEMY,
        x: 7,
        ..actor(3, KIND_TANK)
    };
    let army = vec![actor(1, KIND_TANK), actor(2, KIND_BASE), enemy];
    let mut battle = Battle::new(8, 8, army, vec![false; 64]);
    let mut grid = Grid::default();
    grid.resize(8, 8);
    let piece = TerrainObject {
        x: 3,
        y: 1,
        width: 2,
        height: 1,
        mask: 0,
        hp: 50,
        armor: 6,
        immune: false,
        legal_target: false,
    };
    assert!(grid.place_object(piece));
    assert!(grid.place_object(TerrainObject {
        y: 2,
        immune: true,
        ..piece
    }));
    assert!(grid.place_object(TerrainObject {
        y: 3,
        legal_target: true,
        ..piece
    }));
    assert!(battle.bind_terrain(grid));
    let mut session = BattleSession::new();
    session.width = 8;
    session.height = 8;
    session.battle = Some(battle);
    assert_eq!(session.scenery_action(&[], 3, 1, false), None);
    assert_eq!(session.scenery_action(&[1], 2, 1, false), None);
    assert_eq!(session.scenery_action(&[1], 4, 1, false), Some(Approach));
    assert_eq!(session.scenery_action(&[2], 3, 1, false), Some(NoAction));
    assert_eq!(
        session.scenery_action(&[1], 3, 1, true),
        Some(Attack { in_range: true })
    );
    assert_eq!(session.scenery_action(&[1], 3, 2, true), Some(Approach));
    assert_eq!(
        session.scenery_action(&[1], 3, 3, false),
        Some(Attack { in_range: true })
    );
    session.vision = Some(VisionState::new(8, 8));
    assert_eq!(session.scenery_action(&[1], 3, 1, false), None);
    assert_eq!(session.scenery_action(&[1], 3, 3, true), None);
}

#[test]
fn wall_overlay_follows_live_terrain_only_for_bound_walls() {
    let rules = Rules::new(&sections(&[
        ("OverlayTypes", &[("0", "FENCE"), ("1", "ROCK")]),
        ("FENCE", &[("Wall", "yes"), ("Strength", "100")]),
    ]));
    let mut session = super::super::BattleSession::new();
    let mut battle = Battle::new(4, 4, vec![], vec![false; 16]);
    let mut grid = rera21_sim::map::terrain::Grid::default();
    grid.resize(4, 4);
    assert!(battle.bind_terrain(grid));
    let field = FieldHost::bind(&mut battle, Some(&rules), 1, false, 1);
    field.seed_map(
        &mut battle,
        MapPieces {
            overlays: &[(1, 1, 0, 0), (2, 1, 1, 0)],
            ..MapPieces::default()
        },
    );
    session.bindings.field = field;
    session.width = 4;
    session.height = 4;
    session.battle = Some(battle);
    assert_eq!(session.wall_overlay(1, 1, 0), Some(true));
    assert_eq!(session.wall_overlay(2, 1, 1), None);
    assert_eq!(session.wall_overlay(1, 1, 2), None);
    assert_eq!(session.wall_overlay(-1, 1, 0), None);
    assert!(
        !session
            .battle
            .as_mut()
            .unwrap()
            .damage_terrain_wall(1, 1, 99)
    );
    assert_eq!(session.wall_overlay(1, 1, 0), Some(true));
    assert!(
        session
            .battle
            .as_mut()
            .unwrap()
            .damage_terrain_wall(1, 1, 1)
    );
    assert_eq!(session.wall_overlay(1, 1, 0), Some(false));
}

#[test]
fn bind_seeds_milliscale_factor_and_rad_deploy() {
    let rules = Rules::new(&sections(&[
        ("InfantryTypes", &[("0", "RADU")]),
        (
            "RADU",
            &[
                ("Primary", "Beam"),
                ("Secondary", "Erupt"),
                ("Deployer", "yes"),
                ("DeployFire", "yes"),
                ("UndeployDelay", "0"),
            ],
        ),
        (
            "Beam",
            &[
                ("Damage", "10"),
                ("Range", "3"),
                ("ROF", "20"),
                ("Warhead", "SA"),
            ],
        ),
        (
            "Erupt",
            &[
                ("Damage", "1"),
                ("Range", "1"),
                ("ROF", "50"),
                ("Warhead", "RadWh"),
                ("AreaFire", "yes"),
                ("RadLevel", "120"),
            ],
        ),
        ("SA", &[("Verses", "100%")]),
        ("RadWh", &[("Verses", "100%"), ("CellSpread", "2")]),
        (
            "Radiation",
            &[
                ("RadLevelFactor", "0.2"),
                ("RadApplicationDelay", "8"),
                ("RadDurationMultiple", "2"),
                ("RadLevelDelay", "16"),
            ],
        ),
    ]));
    assert_eq!(rules.radiation.level_factor, 200);
    let spec = rules.rad_deploy_of("RADU").expect("rad deploy");
    assert_eq!(spec.level, 120);
    assert_eq!(spec.radius_256, 2 * 256 + 128);

    // Must keep a living opponent: Battle::new runs refresh_winner, and a
    // player-only roster sets winner immediately — toggle_stance then refuses
    // (same gate as brace) even though can_toggle_stance still looks eligible.
    let mut battle = Battle::new(
        6,
        4,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 9,
                side: SIDE_ENEMY,
                x: 5,
                y: 3,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            },
        ],
        vec![false; 24],
    );
    assert!(battle.winner().is_none());
    let host = FieldHost::bind(&mut battle, Some(&rules), 1, false, 1);
    let mut meta = HashMap::new();
    meta.insert(
        1,
        UnitMeta {
            type_id: Some("RADU".into()),
            max_hp: None,
            sight: None,
        },
    );
    host.bind_unit_flags(&mut battle, &meta, Some(&rules));
    assert!(battle.has_rad_deploy(1));
    assert!(battle.can_toggle_stance(1));
    assert!(battle.toggle_stance(1));
    assert!(battle.is_deployed(1));

    // Prepare the first area-fire pulse and bind its physical extent.
    for _ in 0..16 {
        battle.tick_field();
    }
    assert!(battle.rad_site_level_at(2, 2) >= 120);
    assert!(battle.radiation_active());
}

#[test]
fn bind_applies_rad_site_warhead_verses_to_field_damage() {
    let rules = Rules::new(&sections(&[
        (
            "Radiation",
            &[
                ("RadLevelFactor", "1.0"),
                ("RadApplicationDelay", "0"),
                ("RadSiteWarhead", "RadSite"),
            ],
        ),
        ("Warheads", &[("0", "RadSite"), ("1", "SA")]),
        (
            "RadSite",
            &[
                ("Verses", "100%,100%,100%,50%,10%,10%,0%,0%,0%,100%,100%"),
                ("Radiation", "yes"),
            ],
        ),
        ("InfantryTypes", &[("0", "E1")]),
        ("E1", &[("Primary", "M60")]),
        (
            "M60",
            &[
                ("Damage", "15"),
                ("Range", "4"),
                ("ROF", "20"),
                ("Warhead", "SA"),
            ],
        ),
        ("SA", &[("Verses", "100%")]),
    ]));
    assert_eq!(rules.general.radiation.site_warhead, "RadSite");
    let wh = rules.warhead("RadSite").expect("RadSite warhead");
    assert_eq!(wh.verses[3], 500);
    assert_eq!(wh.verses[6], 0);
    assert!(wh.radiation);

    let mut battle = Battle::new(
        4,
        4,
        vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 1,
                y: 1,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 9,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            },
        ],
        vec![false; 16],
    );
    FieldHost::bind(&mut battle, Some(&rules), 1, false, 3);
    // Light armor (3) takes 50% of level×factor.
    assert!(battle.configure(
        1,
        rera21_sim::battle::UnitSpec {
            max_hp: default_hp(KIND_INFANTRY),
            targets: 1,
            range_256: 256,
            damage: 0,
            rof: 15,
            speed: 4,
            armor: 3,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(battle.create_rad_site(1, 1, 100, 1));
    // A site already present on the first frame is eligible immediately.
    battle.tick_field();
    let hp = battle
        .units()
        .iter()
        .find(|u| u.id == 1)
        .map(|u| u.hp)
        .unwrap_or(0);
    assert_eq!(
        default_hp(KIND_INFANTRY) - hp,
        50,
        "RadSite light armor verse halves the cell dose"
    );
    battle.tick_field();
    let after = battle
        .units()
        .iter()
        .find(|u| u.id == 1)
        .map_or(0, |u| u.hp);
    assert_eq!(hp - after, 50, "one complete packet on every field step");
}

#[test]
fn rad_deploy_toggle_rejects_after_winner() {
    let rules = Rules::new(&sections(&[
        ("InfantryTypes", &[("0", "RADU")]),
        (
            "RADU",
            &[
                ("Primary", "Beam"),
                ("Secondary", "Erupt"),
                ("Deployer", "yes"),
                ("DeployFire", "yes"),
                ("UndeployDelay", "0"),
            ],
        ),
        (
            "Beam",
            &[
                ("Damage", "10"),
                ("Range", "3"),
                ("ROF", "20"),
                ("Warhead", "SA"),
            ],
        ),
        (
            "Erupt",
            &[
                ("Damage", "1"),
                ("Range", "1"),
                ("ROF", "50"),
                ("Warhead", "RadWh"),
                ("AreaFire", "yes"),
                ("RadLevel", "80"),
            ],
        ),
        ("SA", &[("Verses", "100%")]),
        ("RadWh", &[("Verses", "100%"), ("CellSpread", "1")]),
        (
            "Radiation",
            &[("RadLevelFactor", "0.2"), ("RadApplicationDelay", "8")],
        ),
    ]));
    let mut battle = Battle::new(
        4,
        4,
        vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: default_hp(KIND_INFANTRY),
            kind: KIND_INFANTRY,
        }],
        vec![false; 16],
    );
    assert!(battle.winner().is_some(), "solo roster ends the battle");
    let host = FieldHost::bind(&mut battle, Some(&rules), 1, false, 2);
    let mut meta = HashMap::new();
    meta.insert(
        1,
        UnitMeta {
            type_id: Some("RADU".into()),
            max_hp: None,
            sight: None,
        },
    );
    host.bind_unit_flags(&mut battle, &meta, Some(&rules));
    assert!(battle.has_rad_deploy(1));
    assert!(
        !battle.toggle_stance(1),
        "winner gate must block rad deploy toggle"
    );
    assert!(!battle.is_deployed(1));
}

#[test]
fn overlay_land_follows_deduplicated_slots_and_restores_the_tile() {
    use rera21_sim::map::terrain::{Grid, LandKind, SpeedClass};
    let rules = Rules::new(&sections(&[
        (
            "OverlayTypes",
            &[
                ("10", "Boulder"),
                ("11", "BOULDER"),
                ("14", "Gravel"),
                ("20", "Marker"),
                ("23", "Block"),
            ],
        ),
        (
            "Boulder",
            &[
                ("Land", "rOcK"),
                ("NoUseTileLandType", "true"),
                ("IsARock", "yes"),
            ],
        ),
        ("Gravel", &[("Land", "Rough"), ("NoUseTileLandType", "yes")]),
        ("Marker", &[("Land", "Rock"), ("NoUseTileLandType", "no")]),
        ("Block", &[("Wall", "yes")]),
    ]));
    let mut b = Battle::new(4, 1, vec![], vec![false; 4]);
    let mut grid = Grid::default();
    grid.resize(4, 1);
    grid.get_mut(0, 0).unwrap().terrain = 11;
    grid.get_mut(0, 0).unwrap().land = LandKind::Road;
    assert!(b.bind_terrain(grid));
    let host = FieldHost::bind(&mut b, Some(&rules), 1, false, 3);
    let seed = |b: &mut Battle, id| {
        host.seed_map(
            b,
            MapPieces {
                overlays: &[(0, 0, id, 0), (1, 0, 1, 0), (2, 0, 2, 0)],
                ..MapPieces::default()
            },
        )
    };
    seed(&mut b, 0);
    let grid = b.terrain_grid().unwrap();
    let first = grid.generation();
    assert_eq!(grid.cells()[0].land, LandKind::Rock);
    assert_eq!(grid.cells()[1].land, LandKind::Rough);
    assert_eq!(grid.cells()[2].land, LandKind::Clear);
    assert_eq!(
        grid.passable_speed(0, 0, SpeedClass::Track, false, false, true),
        0
    );
    seed(&mut b, 0);
    assert_eq!(b.terrain_grid().unwrap().generation(), first);
    seed(&mut b, 3);
    assert_eq!(b.terrain_grid().unwrap().cells()[0].land, LandKind::Wall);
    seed(&mut b, 0);
    assert_eq!(b.terrain_grid().unwrap().cells()[0].land, LandKind::Rock);
    assert!(b.field_clear_overlay(0, 0));
    assert!(b.field_overlay_at(0, 0).is_none());
    assert_eq!(b.terrain_grid().unwrap().cells()[0].land, LandKind::Road);
    assert_ne!(b.terrain_grid().unwrap().generation(), first);
}

#[test]
fn a_wall_click_splits_the_group_without_forcing_the_launchers_payload() {
    use super::super::{BattleSession, Request};
    use rera21_sim::battle::{Ballistics, KIND_TANK, OrderTarget, WallMaterial};
    use rera21_sim::map::terrain::Grid;
    let actor = |id, side| Unit {
        id,
        side,
        kind: KIND_TANK,
        x: 1,
        y: id as i32,
        hp: 100,
    };
    let mut b = Battle::new(
        10,
        10,
        vec![
            actor(1, SIDE_PLAYER),
            actor(2, SIDE_PLAYER),
            actor(3, SIDE_ENEMY),
        ],
        vec![false; 100],
    );
    let mut grid = Grid::default();
    grid.resize(10, 10);
    assert!(b.bind_terrain(grid));
    let wall = WallMaterial {
        overlay: 1,
        strength: 200,
        ..Default::default()
    };
    b.bind_wall_types(&[WallMaterial::default(), wall]);
    let gun = Ballistics {
        wall: true,
        ..Default::default()
    };
    assert!(b.configure_ballistics(1, gun, Ballistics::default()));
    assert!(b.configure_ballistics(
        2,
        Ballistics {
            launcher_wall: Some((false, false)),
            ..gun
        },
        Ballistics::default()
    ));
    assert!(b.build_wall(wall, SIDE_ENEMY, 5, 1));
    let mut session = BattleSession::new();
    session.width = 10;
    session.height = 10;
    session.battle = Some(b);
    let step = session
        .plan_order(Request::AttackTerrain {
            ids: vec![1, 2],
            x: 5,
            y: 1,
            force: false,
        })
        .unwrap();
    assert_eq!(step.ids(), &[1]);
    assert_eq!(step.cell(), Some((5, 1)));
    assert!(session.player_order_target(2).is_none());
    assert!(
        session
            .plan_order(Request::AttackTerrain {
                ids: vec![2],
                x: 5,
                y: 1,
                force: false,
            })
            .is_err()
    );
    session.dispatch(Request::AttackTerrain {
        ids: vec![1, 2],
        x: 5,
        y: 1,
        force: false,
    });
    assert_eq!(
        session.player_order_target(1),
        Some(OrderTarget::AttackGround { x: 5, y: 1 })
    );
    assert!(matches!(
        session.player_order_target(2),
        Some(OrderTarget::Move { .. })
    ));
    session.dispatch(Request::AttackGround {
        ids: vec![2],
        x: 5,
        y: 1,
    });
    assert_eq!(
        session.player_order_target(2),
        Some(OrderTarget::AttackGround { x: 5, y: 1 })
    );
}
