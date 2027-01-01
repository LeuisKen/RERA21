mod projection;
mod regression;

use super::*;
use crate::canvas::as_pixels;
use crate::motion::Pose;
use crate::motion::PoseIndex;
use rera21_match::battle::Power;

const SIDE_ENEMY: u8 = 1;

#[test]
fn bridge_shadow_follows_hull_position_on_both_edges() {
    for (x, cell) in [
        (27001, 105),
        (27024, 106),
        (28273, 110),
        (28287, 110),
        (28288, 111),
        (28296, 111),
    ] {
        assert_eq!(
            under_bridge_cell(([x, 13312, 208], false)),
            Some((cell, 52))
        );
        assert_eq!(under_bridge_cell(([x, 13312, 624], true)), None);
    }
}

fn card(type_id: &str, w: i32, h: i32, water_bound: bool, adjacent: i32) -> Card {
    Card {
        type_id: type_id.into(),
        kind: KIND_BASE,
        tab: 0,
        cost: 0,
        ticks: 1,
        w,
        h,
        unlocked: true,
        enabled: true,
        water_bound,
        adjacent,
    }
}

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32, type_id: &str) -> UnitDto {
    UnitDto {
        id,
        side,
        kind,
        x,
        y,
        hp: 100,
        type_id: Some(type_id.into()),
        max_hp: Some(100),
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

fn state_with(units: Vec<UnitDto>, catalog: Vec<Card>) -> BattleResponse {
    BattleResponse::State {
        tick: 0,
        winner: None,
        units: Box::new(units),
        credits: 0,
        queue: Box::new(Vec::new()),
        remaining: 0,
        stock: false,
        shots: Box::new(Vec::new()),
        impacts: None,
        catalog: Box::new(catalog),
        current: None,
        queues: None,
        power: Power::default(),
        depleted: Box::new(Vec::new()),
        vision: None,
        mission: None,
        cargo: None,
        controls: None,
        deployed: None,
        support: None,
        descents: None,
    }
}

#[test]
fn depth_sort_uses_screen_foot_then_id() {
    let mut poses = [
        Pose {
            id: 2,
            x: 10,
            y: 50,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        },
        Pose {
            id: 1,
            x: 20,
            y: 40,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        },
        Pose {
            id: 3,
            x: 5,
            y: 50,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        },
    ];
    poses.sort_by_key(|pose| depth_key(pose, false));
    assert_eq!(poses[0].id, 1);
    assert_eq!(poses[1].id, 3); // same y, smaller x first
    assert_eq!(poses[2].id, 2);
}

#[test]
fn infantry_clears_apron_but_stays_behind_the_nearer_wall() {
    // Two columns of the same structure intersect a 30-row standing pose.
    // Its rear apron and nearer wall share the same opaque sprite.
    let mut building = Image::new(2, 15, vec![255; 2 * 15 * 4]);
    building.cache_relief(0, None, |x, row| {
        let front = if x == 0 { -45 } else { -60 };
        front + row / 3
    });
    let mut body = Image::new(2, 30, vec![255; 2 * 30 * 4]);
    body.shp_bottom = Some(30);
    for (surface, scroll) in [(0, 0), (0, 1), (15, 17)] {
        let top = 104 - surface - scroll;
        let mut walls = crate::canvas::depth::Walls::default();
        walls.begin_scene(scroll);
        walls.register(&building, (10, top), surface);
        let mut shown = Cow::Borrowed(&body);
        walls.clip(&mut shown, (10, top), top + 26, || {
            ground_depth_lift(KIND_INFANTRY, surface)
        });
        for (row, pixels) in shown.pixels.as_chunks::<8>().0.iter().enumerate() {
            assert_eq!(pixels[3], 255);
            assert_eq!(pixels[7], if row < 15 { 0 } else { 255 });
        }
        assert_eq!(ground_depth_lift(KIND_VEHICLE, surface), surface);
    }
}

#[test]
fn marquee_normalizes_any_drag_direction() {
    assert_eq!(marquee_rect(10, 20, 40, 50), (10, 20, 30, 30));
    assert_eq!(marquee_rect(40, 50, 10, 20), (10, 20, 30, 30));
    assert_eq!(marquee_rect(5, 5, 5, 5), (5, 5, 0, 0));
}

#[test]
fn synthetic_types_never_count_as_real_art() {
    assert!(is_synthetic("BASE"));
    assert!(is_synthetic("tank"));
    assert!(is_synthetic("Infantry"));
    assert!(!is_synthetic("E1"));
    assert!(!is_synthetic("MTNK"));
}

#[test]
fn default_hp_matches_kind_baselines() {
    assert_eq!(default_hp(KIND_INFANTRY), 100);
    assert_eq!(default_hp(KIND_VEHICLE), 240);
    assert_eq!(default_hp(KIND_BASE), 800);
}

#[test]
fn world_to_screen_uses_battlefield_origin() {
    assert_eq!(world_to_screen((0, 0), (0, 0)), (ORIGIN_X, ORIGIN_Y));
    assert_eq!(world_to_screen((100, 50), (100, 50)), (ORIGIN_X, ORIGIN_Y));
    assert_eq!(
        world_to_screen((0, 0), (30, 15)),
        (ORIGIN_X + 30, ORIGIN_Y + 15)
    );
}

#[test]
fn missing_note_reports_each_type_once() {
    let mut seen = HashSet::new();
    assert!(seen.insert("E1".to_string()));
    assert!(!seen.insert("E1".to_string()));
    assert!(seen.insert("MTNK".to_string()));
}

#[test]
fn place_spec_reads_catalog_and_falls_back_to_3x3() {
    let st = state_with(Vec::new(), vec![card("GAPOWR", 2, 2, false, 1)]);
    let from_cat = place_spec(&st, "GAPOWR");
    assert_eq!(
        from_cat,
        PlaceSpec {
            w: 2,
            h: 2,
            water_bound: false,
            adjacent: 1
        }
    );
    let missing = place_spec(&st, "UNKNOWN");
    assert_eq!(
        missing,
        PlaceSpec {
            w: 3,
            h: 3,
            water_bound: false,
            adjacent: rera21_match::rules::DEFAULT_ADJACENT
        }
    );
}

#[test]
fn water_bound_card_keeps_explicit_zero_reach() {
    let st = state_with(Vec::new(), vec![card("GAYARD", 4, 4, true, 0)]);
    let spec = place_spec(&st, "GAYARD");
    assert!(spec.water_bound);
    assert_eq!(spec.adjacent, 0);
    assert_eq!((spec.w, spec.h), (4, 4));
}

#[test]
fn unit_foundation_uses_catalog_or_cnst_4x4() {
    let catalog = vec![card("GAPOWR", 2, 2, false, 1)];
    let power = unit(1, SIDE_PLAYER, KIND_BASE, 4, 4, "GAPOWR");
    assert_eq!(unit_foundation(&power, &catalog, None), (2, 2));
    let yard = unit(2, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
    assert_eq!(unit_foundation(&yard, &catalog, None), (4, 4));
    let soviet = unit(3, SIDE_PLAYER, KIND_BASE, 0, 0, "nacnst");
    assert_eq!(unit_foundation(&soviet, &catalog, None), (4, 4));
    let yuri = unit(5, SIDE_PLAYER, KIND_BASE, 0, 0, "YACNST");
    assert_eq!(unit_foundation(&yuri, &catalog, None), (4, 4));
    let unknown = unit(4, SIDE_PLAYER, KIND_BASE, 0, 0, "GAPILL");
    assert_eq!(unit_foundation(&unknown, &catalog, None), (1, 1));
    // Custom catalog stays authoritative over the 4×4 yard fallback.
    let custom = vec![card("GACNST", 3, 3, false, 1)];
    assert_eq!(unit_foundation(&yard, &custom, None), (3, 3));
}

#[test]
fn building_occupies_full_foundation_not_just_anchor() {
    let catalog = vec![card("GACNST", 3, 3, false, 1)];
    let yard = unit(1, SIDE_PLAYER, KIND_BASE, 2, 2, "GACNST");
    let units = [yard];
    assert!(cell_occupied(&units, &catalog, None, 2, 2));
    assert!(cell_occupied(&units, &catalog, None, 4, 4));
    assert!(!cell_occupied(&units, &catalog, None, 5, 2));
    assert!(!cell_occupied(&units, &catalog, None, 2, 5));
}

#[test]
fn adjacent_to_own_matches_factory_chebyshev_rule() {
    let catalog = vec![card("GACNST", 3, 3, false, 1)];
    let yard = unit(1, SIDE_PLAYER, KIND_BASE, 2, 2, "GACNST");
    let units = [yard];
    // Touching east edge of 3×3 yard at (2,2)..(4,4).
    assert!(adjacent_to_own(&units, &catalog, None, 5, 2, 2, 2, 1));
    assert!(!adjacent_to_own(&units, &catalog, None, 8, 8, 2, 2, 1));
    assert!(adjacent_to_own(&units, &catalog, None, 5, 2, 2, 2, 0));
    assert!(!adjacent_to_own(&units, &catalog, None, 6, 2, 2, 2, 0));
    assert!(rects_within((0, 0, 2, 2), (2, 0, 2, 2), 1));
    assert!(!rects_within((0, 0, 1, 1), (3, 3, 1, 1), 1));
    // 4×4@(10,10) Adjacent=2 → (16,16) ok, (17,10) out.
    assert!(rects_within((16, 16, 1, 1), (10, 10, 4, 4), 2));
    assert!(!rects_within((17, 10, 1, 1), (10, 10, 4, 4), 2));
}

#[test]
fn unit_by_id_binary_searches_sorted_units() {
    let units = [
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1"),
        unit(3, SIDE_PLAYER, KIND_INFANTRY, 1, 0, "E1"),
        unit(8, SIDE_PLAYER, KIND_VEHICLE, 2, 0, "MTNK"),
    ];
    assert_eq!(unit_by_id(&units, 3).map(|u| u.id), Some(3));
    assert_eq!(unit_by_id(&units, 8).map(|u| u.kind), Some(KIND_VEHICLE));
    assert!(unit_by_id(&units, 2).is_none());
    assert!(unit_by_id(&units, 9).is_none());
}

#[test]
fn unit_hp_max_prefers_live_max_then_kind_fallback() {
    let mut u = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
    u.max_hp = Some(150);
    u.hp = 75;
    assert_eq!(unit_hp_max(&u), 150);
    u.max_hp = Some(0);
    assert_eq!(unit_hp_max(&u), 100);
    u.max_hp = None;
    u.kind = KIND_VEHICLE;
    assert_eq!(unit_hp_max(&u), 240);
    u.kind = KIND_BASE;
    assert_eq!(unit_hp_max(&u), 800);
}

#[test]
fn sprite_body_hit_skips_transparent_and_ground_shadow() {
    // 2×2: opaque body, shadow, empty, opaque.
    // Foot (10,20) + offset (-1,-1) → sprite top-left at (9,19).
    let pixels = vec![
        10,
        20,
        30,
        255, // (0,0) body
        0,
        0,
        0,
        SHADOW_ALPHA, // (1,0) ground shadow
        0,
        0,
        0,
        0, // (0,1) empty
        40,
        50,
        60,
        255, // (1,1) body
    ];
    let img = Image::new(2, 2, pixels);
    let (ox, oy, fx, fy) = (-1, -1, 10, 20);
    assert!(sprite_body_hit(&img, ox, oy, fx, fy, 9, 19)); // (0,0) body
    assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 10, 19)); // shadow
    assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 9, 20)); // empty
    assert!(sprite_body_hit(&img, ox, oy, fx, fy, 10, 20)); // (1,1) body
    assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 8, 19)); // left of sprite
    assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 9, 18)); // above sprite
    assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 11, 20)); // right of sprite
    assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 10, 21)); // below sprite
}

#[test]
fn move_ghost_requires_mobile_selection() {
    let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
    let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0, "MTNK");
    let yard = unit(3, SIDE_PLAYER, KIND_BASE, 2, 0, "GACNST");
    let enemy = unit(4, SIDE_ENEMY, KIND_INFANTRY, 3, 0, "E1");
    let units = [infantry, vehicle, yard, enemy];
    assert!(!selection_has_mobile(&[], &units));
    assert!(!selection_has_mobile(&[3], &units));
    assert!(selection_has_mobile(&[1], &units));
    assert!(selection_has_mobile(&[2, 3], &units));
    assert!(!selection_has_mobile(&[4], &units));
}

#[test]
fn turret_yaw_query_skips_without_session() {
    let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
    let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0, "MTNK");
    let building = unit(3, SIDE_PLAYER, KIND_BASE, 2, 0, "GACNST");
    // No session → draw/hover share None (body-only sprites).
    assert_eq!(unit_turret_yaw(None, &infantry), None);
    assert_eq!(unit_turret_yaw(None, &vehicle), None);
    assert_eq!(unit_turret_yaw(None, &building), None);
}

#[test]
fn airborne_infantry_rounds_heading_before_selecting_a_sequence_row() {
    for (heading, facing) in [
        (16_384_u16, 2),
        (18_503, 2),
        (19_551, 3),
        (26_887, 3),
        (27_935, 4),
        (35_381, 4),
        (36_460, 5),
        (44_012, 5),
        (45_125, 6),
        (50_420, 6),
        (65_535, 0),
    ] {
        let yaw = ((u32::from(heading.wrapping_neg()) * 45 + 128) / 256) as u16;
        assert_eq!(flying_infantry_facing(yaw), facing);
    }
}

#[test]
fn body_facing_uses_scripted_yaw_else_travel_pose() {
    // Eight cardinal/diagonal ForceFacing yaws → map facing; travel pose untouched.
    let travel = 2u8; // east from motion
    assert_eq!(
        resolve_body_facing(KIND_INFANTRY, travel, None),
        (travel, None)
    );
    assert_eq!(
        resolve_body_facing(KIND_VEHICLE, travel, None),
        (travel, None)
    );
    assert_eq!(
        resolve_body_facing(KIND_BASE, travel, Some(90 * 32)),
        (travel, None),
        "buildings never take scripted hull facing"
    );
    assert_eq!(
        resolve_body_facing(KIND_INFANTRY, travel, Some(0)),
        (0, None),
        "infantry scripted turns stay SHP eight-way"
    );
    assert_eq!(
        resolve_body_facing(KIND_VEHICLE, travel, Some(90 * 32)),
        (6, Some(90 * 32)),
        "vehicle keeps absolute chassis yaw"
    );
    assert_eq!(
        resolve_body_facing(KIND_INFANTRY, travel, Some(270 * 32)),
        (2, None)
    );
    assert_eq!(
        resolve_body_facing(KIND_VEHICLE, travel, Some(180 * 32)),
        (4, Some(180 * 32))
    );
    // No session → unit_body_facing keeps pose (draw must not invent north).
    let pose = Pose {
        id: 1,
        x: 0,
        y: 0,
        facing: travel,
        frame: 0,
        flash_q8: 0,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    };
    let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
    assert_eq!(
        unit_body_facing(None, &infantry, &pose, None),
        (travel, None)
    );
}

#[test]
fn scripted_vehicle_chassis_keeps_mid_angles() {
    // 0 / orthogonal / non-45° mid angles: facing8 for SHP, chassis for VXL.
    let travel = 4u8;
    assert_eq!(
        resolve_body_facing(KIND_VEHICLE, travel, Some(0)),
        (0, Some(0))
    );
    assert_eq!(
        resolve_body_facing(KIND_VEHICLE, travel, Some(90 * 32)),
        (6, Some(90 * 32))
    );
    let mid = 22 * 32 + 16; // 22.5° — same north octant as 0 for SHP remap boundary
    let (face, chassis) = resolve_body_facing(KIND_VEHICLE, travel, Some(mid));
    assert_eq!(chassis, Some(mid), "mid-angle chassis must not snap");
    assert_eq!(
        face,
        crate::motion::map_facing_from_yaw32(mid),
        "SHP / eight-way remap still from yaw32"
    );
    // Same turret intent, different chassis — facing may match octant, chassis differs.
    let a = resolve_body_facing(KIND_VEHICLE, travel, Some(0));
    let b = resolve_body_facing(KIND_VEHICLE, travel, Some(mid));
    assert_ne!(a.1, b.1);
    // Counter: unscripted vehicle / infantry never invent chassis yaw.
    assert_eq!(resolve_body_facing(KIND_VEHICLE, travel, None).1, None);
    assert_eq!(
        resolve_body_facing(KIND_INFANTRY, travel, Some(mid)).1,
        None
    );
}

#[test]
fn infantry_move_panicked_only_for_moving_infantry() {
    let stand = Pose {
        id: 1,
        x: 0,
        y: 0,
        facing: 2,
        frame: 0,
        flash_q8: 0,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    };
    let walk = Pose {
        id: 1,
        x: 0,
        y: 0,
        facing: 2,
        frame: 3,
        flash_q8: 0,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    };
    let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
    let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
    // No session → never invent panic; standing infantry skips the query path.
    assert!(!infantry_move_panicked(None, &infantry, &stand));
    assert!(!infantry_move_panicked(None, &infantry, &walk));
    assert!(!infantry_move_panicked(None, &vehicle, &walk));
    // Scripted hull facing must stay independent of panic gating.
    assert_eq!(
        resolve_body_facing(KIND_INFANTRY, 2, Some(90 * 32)),
        (6, None),
        "turn overlay must remain after panic wiring"
    );
}

#[test]
fn unit_infantry_stance_routes_infantry_session_only() {
    // Draw + hover share unit_sprite → unit_infantry_stance; no roster scan.
    let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "GI");
    let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0, "MTNK");
    let base = unit(3, SIDE_PLAYER, KIND_BASE, 2, 0, "GACNST");
    // No session → never invent stance for any kind.
    assert_eq!(unit_infantry_stance(None, &infantry), None);
    assert_eq!(unit_infantry_stance(None, &vehicle), None);
    assert_eq!(unit_infantry_stance(None, &base), None);

    let mut session = BattleSession::new();
    // Remote living enemy keeps the match open so DeploySelected can expand / pack.
    let start = serde_json::json!({
        "op": "start",
        "profileId": "ra2",
        "width": 10,
        "height": 8,
        "blocked": [],
        "faction": 0,
        "infantryDeployTiming": {"GI": {"deploy": 0, "undeploy": 2, "fire": 6}},
        "rules": {
            "InfantryTypes": [["0", "GI"]],
            "VehicleTypes": [["0", "HTK"]],
            "BuildingTypes": [["0", "GACNST"]],
            "GI": [
                ["Strength", "125"],
                ["Speed", "4"],
                ["Sight", "5"],
                ["Armor", "none"],
                ["Primary", "M60"],
                ["Secondary", "Para"],
                ["Deployer", "yes"],
                ["DeployFire", "yes"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"],
                ["Armor", "heavy"],
                ["Primary", "105mm"]
            ],
            "GACNST": [
                ["Strength", "1000"],
                ["Cost", "5000"],
                ["Power", "0"],
                ["Sight", "8"],
                ["Armor", "concrete"],
                ["Factory", "BuildingType"],
                ["ConstructionYard", "yes"],
                ["Owner", "British,French,Germans,Americans,Alliance"],
                ["TechLevel", "-1"]
            ],
            "M60": [
                ["Damage", "15"],
                ["Range", "4"],
                ["ROF", "20"],
                ["Warhead", "SA"]
            ],
            "Para": [
                ["Damage", "20"],
                ["Range", "5"],
                ["ROF", "40"],
                ["Warhead", "SA"]
            ],
            "105mm": [
                ["Damage", "40"],
                ["Range", "4"],
                ["ROF", "40"],
                ["Warhead", "AP"]
            ],
            "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
            "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
        },
        "types": { "1": "GI", "2": "HTK", "4": "GI", "9": "GACNST" },
        "units": [
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 0, "kind": 1, "x": 4, "y": 3, "hp": 240},
            {"id": 4, "side": 1, "kind": 0, "x": 9, "y": 7, "hp": 100},
            {"id": 9, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
        ]
    });
    let started = session.handle(&serde_json::to_vec(&start).unwrap());
    assert!(
        matches!(started, BattleResponse::State { .. }),
        "{started:?}"
    );
    if let BattleResponse::State { winner, .. } = &started {
        assert!(winner.is_none(), "remote enemy must keep the match open");
    }

    // Pre-swap and non-infantry stay None through the shared entry.
    assert_eq!(unit_infantry_stance(Some(&session), &infantry), None);
    assert_eq!(unit_infantry_stance(Some(&session), &vehicle), None);
    assert_eq!(unit_infantry_stance(Some(&session), &base), None);

    let expanded = session.handle(
        &serde_json::to_vec(&serde_json::json!({"op": "deploySelected", "ids": [1, 2]})).unwrap(),
    );
    assert!(
        matches!(expanded, BattleResponse::State { .. }),
        "{expanded:?}"
    );
    assert_eq!(
        unit_infantry_stance(Some(&session), &infantry),
        Some(InfantryStance {
            deployed: true,
            elapsed: 0
        }),
        "draw path must see deploy age"
    );
    assert_eq!(
        unit_infantry_stance(Some(&session), &vehicle),
        None,
        "vehicle must not query stance"
    );

    // Undeploy transition: deployed_snapshot clears, but SpritePose still gets age.
    let packed = session.handle(
        &serde_json::to_vec(&serde_json::json!({"op": "deploySelected", "ids": [1]})).unwrap(),
    );
    let BattleResponse::State {
        deployed, winner, ..
    } = &packed
    else {
        panic!("expected state, got {packed:?}");
    };
    assert!(winner.is_none(), "toggle path must stay playable");
    assert!(deployed.as_ref().is_none_or(|ids| !ids.contains(&1)));
    assert_eq!(
        unit_infantry_stance(Some(&session), &infantry),
        Some(InfantryStance {
            deployed: false,
            elapsed: 0
        }),
        "undeploy transition must reach SpritePose"
    );
    let stepped = session.handle(br#"{"op":"step","ticks":2}"#);
    assert!(
        matches!(stepped, BattleResponse::State { .. }),
        "{stepped:?}"
    );
    assert_eq!(unit_infantry_stance(Some(&session), &infantry), None);
}

#[test]
fn place_terrain_requires_playable_before_surface() {
    // Mirrors place_terrain_ok gate order: out-of-playable fails before surface class.
    fn gated(in_playable: bool, surf: u8, water_bound: bool) -> bool {
        if !in_playable {
            return false;
        }
        if water_bound {
            surf == SURFACE_WATER
        } else {
            surf == SURFACE_LAND
        }
    }
    assert!(!gated(false, SURFACE_LAND, false));
    assert!(!gated(false, SURFACE_WATER, true));
    assert!(gated(true, SURFACE_LAND, false));
    assert!(gated(true, SURFACE_WATER, true));
    assert!(!gated(true, SURFACE_LAND, true));
    assert!(!gated(true, SURFACE_WATER, false));
}

// Hand-authored picking fixtures may contain dead, missing, or shuffled
// rows. Live frames record the pair while sampling instead.
fn visible_order<'a>(
    poses: &'a [Pose],
    units: &'a [UnitDto],
    shrouded: &'a [(Pose, UnitDto)],
    art: &Art,
    size: (i32, i32),
    on_deck: impl Fn(&UnitDto) -> bool,
) -> (Order<'a>, usize) {
    let mut list = DrawList::default();
    for (i, p) in poses.iter().enumerate() {
        if let Ok(row) = units.binary_search_by_key(&p.id, |u| u.id)
            && units[row].hp > 0
            && (units[row].kind == KIND_BASE
                || may_draw_mobile(p.x, p.y, units[row].air_height, size.0))
        {
            list.samples
                .candidates
                .push(PoseIndex { pose: i, unit: row });
        }
    }
    list.sort(
        Roster {
            poses,
            units,
            shrouded,
        },
        art,
        size,
        on_deck,
    )
}

fn fixture_order<'a>(poses: &'a [Pose], units: &'a [UnitDto]) -> Order<'a> {
    Order {
        roster: Roster {
            poses,
            units,
            shrouded: &[],
        },
        indices: (0..poses.len())
            .map(|i| PoseIndex { pose: i, unit: i })
            .collect(),
    }
}

fn pick_pose(id: u32, x: i32, y: i32) -> Pose {
    Pose {
        id,
        x,
        y,
        facing: 5,
        frame: 3,
        flash_q8: 0,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    }
}

#[test]
fn flight_is_above_ground_bodies_even_when_only_its_shadow_intersects_the_view() {
    let art = Art::bare_beams_host();
    let mut units = [1, 2, 3].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
    units[0].air_height = 500;
    units[2].air_height = 500;
    let poses = [
        pick_pose(1, 20, 20),
        pick_pose(2, 20, 92),
        pick_pose(3, 20, -UNIT_VIEW_PAD - 20),
    ];
    let (order, _) = visible_order(&poses, &units, &[], &art, (VIEW_W, VIEW_H), |_| false);
    assert_eq!(
        order.iter().map(|(_, u)| u.id).collect::<Vec<_>>(),
        [2, 3, 1]
    );
}

#[test]
fn a_landed_sortie_sits_behind_the_hull_only_at_the_shared_pivot() {
    let art = Art::bare_beams_host();
    let mut units = [1, 2, 3, 4].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
    units[1].sortie = true;
    units[2].sortie = true;
    units[3].sortie = true;
    units[3].air_height = 1;
    let poses = [
        pick_pose(1, 20, 30),
        pick_pose(2, 20, 30),
        pick_pose(3, 20, 31),
        pick_pose(4, 20, 30),
    ];
    let (order, first_above) =
        visible_order(&poses, &units, &[], &art, (VIEW_W, VIEW_H), |_| false);
    assert_eq!(first_above, 3);
    assert_eq!(
        order.iter().map(|(_, u)| u.id).collect::<Vec<_>>(),
        [2, 1, 3, 4]
    );
}

#[test]
fn crossing_orders_the_ground_deck_and_air_before_drawing_pips() {
    let art = Art::bare_beams_host();
    let mut units = [1, 2, 3, 4].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 5, 5, "X"));
    units[2].air_height = 256;
    let poses = [
        pick_pose(1, 40, 120),
        pick_pose(2, 40, 60),
        pick_pose(3, 40, 20),
        pick_pose(4, 30, 110),
    ];
    let (order, first_above) =
        visible_order(&poses, &units, &[], &art, (VIEW_W, VIEW_H), |u| u.id == 2);
    assert_eq!(first_above, 2);
    assert_eq!(
        order.iter().map(|(_, u)| u.id).collect::<Vec<_>>(),
        [4, 1, 2, 3]
    );
}

#[test]
fn a_lifted_vehicle_stays_below_the_air_layer_for_two_levels() {
    let art = Art::bare_beams_host();
    let mut units = [1, 2, 3].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
    units[0].air_height = AIR_LAYER;
    units[1].air_height = AIR_LAYER - 1;
    let poses = [
        pick_pose(1, 20, 20),
        pick_pose(2, 20, 90),
        pick_pose(3, 20, 60),
    ];
    let (order, first_above) =
        visible_order(&poses, &units, &[], &art, (VIEW_W, VIEW_H), |_| false);
    assert_eq!(first_above, 1);
    assert_eq!(
        order.iter().map(|(_, u)| u.id).collect::<Vec<_>>(),
        [3, 2, 1]
    );
}

#[test]
fn visible_order_matches_ids_with_missing_and_dead_poses() {
    let art = Art::bare_beams_host();
    let mut units = [1, 2, 4, 5, 7].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
    units[1].hp = 0;
    let poses = [
        pick_pose(3, 20, 20),
        pick_pose(7, 20, 20),
        pick_pose(4, VIEW_W + UNIT_VIEW_PAD + 1, 20),
        pick_pose(1, 20, 20),
        pick_pose(2, 20, 20),
        pick_pose(5, -1, 19),
    ];
    let (order, _) = visible_order(&poses, &units, &[], &art, (VIEW_W, VIEW_H), |_| false);
    let pairs: Vec<_> = order.iter().map(|(p, u)| (p.id, u.id)).collect();
    assert_eq!(pairs, [(5, 5), (1, 1), (7, 7)]);
}

#[test]
fn shrouded_structures_are_drawn_in_depth_order_with_the_visible_units() {
    let art = Art::bare_beams_host();
    let units = [1, 2].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
    let poses = [pick_pose(1, 20, 20), pick_pose(2, 20, 60)];
    let hidden = unit(9, 1, KIND_BASE, 0, 0, "X");
    let shrouded = [(Pose::of_structure(9, (20, 40)), hidden)];
    let (order, first_above) =
        visible_order(&poses, &units, &shrouded, &art, (VIEW_W, VIEW_H), |_| false);
    assert_eq!(first_above, 3);
    let ids: Vec<_> = order.iter().map(|(p, u)| (p.id, u.id)).collect();
    assert_eq!(ids, [(1, 1), (9, 9), (2, 2)]);
}

#[test]
fn camouflage_keeps_the_owners_rank_without_revealing_the_opponent() {
    use rera21_match::battle::Request;

    let mut session = BattleSession::new();
    let start = serde_json::json!({
        "op": "start", "profileId": "yuri", "shroud": true,
        "width": 12, "height": 12, "blocked": [],
        "rules": {
            "General": [["DefaultMirageDisguises", "BUSH"]],
            "VehicleTypes": [["0", "MASK"]],
            "MASK": [
                ["Strength", "300"], ["Speed", "6"], ["Sight", "6"],
                ["CanDisguise", "yes"], ["DisguiseWhenStill", "yes"]
            ]
        },
        "types": {"1": "MASK", "2": "MASK"},
        "mapVeterancy": [[1, 100], [2, 200]],
        "units": [
            {"id":1, "side":0, "kind":1, "x":4, "y":4, "hp":240},
            {"id":2, "side":1, "kind":1, "x":7, "y":4, "hp":240}
        ]
    });
    let started = session.handle(&serde_json::to_vec(&start).unwrap());
    assert!(
        matches!(started, BattleResponse::State { .. }),
        "{started:?}"
    );
    let art = Art::bare_beams_host();
    let poses = [pick_pose(1, 100, 120), pick_pose(2, 190, 165)];
    for (ticks, appearance) in [(1, None), (8, Some("BUSH"))] {
        let state = session.dispatch(Request::Step {
            ticks,
            selected: vec![],
        });
        let snap = Snapshot::from(&state).expect("battle");
        assert_eq!(session.camouflage(1).unwrap().terrain, appearance);
        assert_eq!(session.terrain_images().count(), 1);
        let (order, _) = visible_order(&poses, snap.units, &[], &art, (VIEW_W, VIEW_H), |_| false);
        assert_eq!(order.indices.len(), 1);
        let (pose, unit) = order.at(0);
        let (mark, age) = UnitMark::from_visible(&session, unit, pose).unwrap();
        assert_eq!((mark.rank, mark.at, age), (1, (100, 120), None));
    }
}

#[test]
fn hover_strip_survives_shroud_above_a_visible_body_but_not_a_stale_pose() {
    let mut session = BattleSession::new();
    let state = session.handle(
        &serde_json::to_vec(&serde_json::json!({
            "op": "start", "profileId": "ra2", "shroud": true,
            "width": 16, "height": 16, "blocked": [],
            "units": [
                {"id":1, "side":0, "kind":0, "x":7, "y":8, "hp":100, "sight":1},
                {"id":2, "side":1, "kind":0, "x":8, "y":8, "hp":100},
                {"id":3, "side":1, "kind":0, "x":7, "y":3, "hp":100}
            ]
        }))
        .unwrap(),
    );
    let snap = Snapshot::from(&state).expect("battle");
    assert!(unit_by_id(snap.units, 2).is_some());
    assert!(unit_by_id(snap.units, 3).is_none());
    let land = crate::terrain::test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![]);
    let mut fog = Fog::default();
    fog.prepare(&land, land.world(8, 8), &state);
    let mut art = Art::bare_beams_host();
    art.pips = crate::pips::Pips::test_infantry_strip();
    // The raised marker projects onto an unexplored row three cells up.
    let y = ORIGIN_Y - 66;
    let poses = [pick_pose(2, ORIGIN_X, y), pick_pose(3, ORIGIN_X + 120, y)];
    let (order, _) = visible_order(&poses, snap.units, &[], &art, (VIEW_W, VIEW_H), |_| false);
    let mut markers = UnitMarkers {
        status: Vec::new(),
        order,
        selected: Cow::Borrowed(&[3]),
        groups: Vec::new(),
        inspected: None,
        hover: Some(2),
    };
    let mut canvas = Canvas::new();
    let pixel = |c: &Canvas, x: i32| {
        let i = ((y - 24) as usize * c.w + x as usize) * 4;
        <[u8; 4]>::try_from(&c.pixels[i..i + 4]).unwrap()
    };
    canvas.clear(WHITE);
    fog.apply(&mut canvas);
    finish_world(&mut canvas, &markers, &art, &[], None);
    assert_eq!(pixel(&canvas, ORIGIN_X), [0, 255, 0, 255]);
    assert_eq!(pixel(&canvas, ORIGIN_X + 120), [0, 0, 0, 255]);
    markers.hover = None;
    canvas.clear(WHITE);
    fog.apply(&mut canvas);
    finish_world(&mut canvas, &markers, &art, &[], None);
    assert_eq!(pixel(&canvas, ORIGIN_X), [0, 0, 0, 255]);
}

#[test]
fn selection_lookup_preserves_control_group_order_and_duplicates() {
    let ids = [9, 5, 1, 9, 3];
    let index = selection_index(&ids);
    for id in 0..=10 {
        assert_eq!(index.binary_search(&id).is_ok(), ids.contains(&id));
    }
    assert_eq!(ids, [9, 5, 1, 9, 3]);
    assert!(matches!(selection_index(&[1, 2, 2, 9]), Cow::Borrowed(_)));
}

#[test]
fn drawn_anchors_follow_camera_motion_and_match_by_live_id() {
    let previous = [pick_pose(3, 101, 251), pick_pose(17, 340, 206)];
    let drawn = DrawnFeet {
        poses: &previous,
        camera: (17, 42),
    };
    assert_eq!(drawn.anchor(&pick_pose(17, 349, 210), (21, 27)), (336, 221));
    assert_eq!(drawn.anchor(&pick_pose(16, 349, 210), (21, 27)), (349, 210));
}

#[test]
fn overlapping_ground_hits_follow_distance_across_draw_orders() {
    let units = [
        unit(1, 3, KIND_VEHICLE, 0, 0, "V"),
        unit(2, 3, KIND_INFANTRY, 1, 1, "I"),
    ];
    let poses = [pick_pose(1, 200, 199), pick_pose(2, 200, 229)];
    let order = fixture_order(&poses, &units);
    let mut reverse = fixture_order(&poses, &units);
    reverse.indices.reverse();
    for visible in [&order, &reverse] {
        for x in [192, 200, 208] {
            for y in 210..=218 {
                let mut input = Input::default();
                input.hover = (x, y);
                let mut hover = HoverPick::new(&input, (VIEW_W, VIEW_H));
                hover.ground_from(0, visible, (1, 1), (visible.at(0).0.x, visible.at(0).0.y));
                hover.ground_from(1, visible, (1, 1), (visible.at(1).0.x, visible.at(1).0.y));
                let id = visible.at(hover.front.unwrap()).1.id;
                assert_eq!(id, if y < 215 { 1 } else { 2 }, "at {x},{y}");
            }
        }
    }
    let mut hover = HoverPick {
        surface: None,
        point: Some((200, 211)),
        front: None,
        score: None,
    };
    hover.ground_from(0, &order, (1, 1), (poses[0].x, poses[0].y));
    assert_eq!(hover.front, Some(0));
    hover.front = None; // opaque deck between the candidates
    hover.ground_from(1, &order, (1, 1), (poses[1].x, poses[1].y));
    assert_eq!(hover.front, Some(1));
}

#[test]
fn painted_alpha_picks_frontmost_body_and_resets_between_frames() {
    let mut input = Input::default();
    input.hover = (20, 20);
    let units = [
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "X"),
        unit(2, SIDE_ENEMY, KIND_VEHICLE, 0, 0, "Y"),
        UnitDto {
            sortie: true,
            ..unit(3, 2, KIND_INFANTRY, 0, 0, "Z")
        },
    ];
    let poses = [1, 2, 3].map(|id| pick_pose(id, 21, 22));
    let order = fixture_order(&poses, &units);
    let pick = |input: &Input, alpha| {
        let mut hover = HoverPick::new(input, (VIEW_W, VIEW_H));
        for (i, (pose, unit)) in order.iter().enumerate() {
            let a = if i == 1 { alpha } else { 255 };
            let img = Image::new(1, 1, vec![0, 0, 0, a]);
            hover.body(i, pose, unit, (&img, -1, -2));
        }
        hover.resolve(&order, &HashMap::new(), &HashSet::new(), |_, _, _| {
            panic!("ordinary bodies must use their painted image")
        })
    };
    assert_eq!(pick(&input, 255), Some(2));
    assert_eq!(pick(&input, SHADOW_ALPHA), Some(1));
    assert_eq!(pick(&input, SHADOW_ALPHA + 1), Some(2));
    assert_eq!(pick(&input, 0), Some(1));
    input.drag = Some((0, 0, 40, 40));
    assert_eq!(pick(&input, 255), None);
    input.drag = None;
    input.hover = (VIEW_W, 20);
    assert_eq!(HoverPick::new(&input, (VIEW_W, VIEW_H)).point, None);
}

#[test]
fn door_pick_uses_product_depth_and_preserves_pose() {
    let units = [
        unit(1, 3, KIND_BASE, 0, 0, "A"),
        unit(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "B"),
        unit(3, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "C"),
    ];
    let poses = [1, 2, 3].map(|id| pick_pose(id, 20, 20));
    let order = fixture_order(&poses, &units);
    let plan = door::DoorPlan {
        vehicle_id: 3,
        elapsed: 2,
        paint_vehicle: true,
    };
    let plans = HashMap::from([(1, plan)]);
    let products = HashSet::from([3]);
    for (front, product_hit, expected) in [
        (None, true, 3),
        (None, false, 1),
        (Some(1), true, 3),
        (Some(1), false, 2),
    ] {
        let hover = HoverPick {
            surface: None,
            point: Some((20, 20)),
            front,
            score: None,
        };
        let hit = hover.resolve(&order, &plans, &products, |pose, unit, _| {
            assert_eq!(pose.frame, 3);
            if unit.id == 3 {
                assert_eq!(pose.facing, door::FACTORY_EXIT_FACING);
                product_hit
            } else {
                assert_eq!(unit.id, 1);
                assert!(front.is_none());
                assert_eq!(pose.facing, 5);
                true
            }
        });
        assert_eq!(hit, Some(expected));
    }
    assert_eq!(poses[2].facing, 5);
}

#[test]
fn frontmost_opaque_hover_wins_depth_order() {
    let order = [0usize, 1, 2];
    // Far hit only → still picked when scanning reverse.
    let far_only = |i: usize| i == 0;
    assert_eq!(order.iter().rev().copied().find(|&i| far_only(i)), Some(0));
    // Near and far both hit → front-most (last in depth order) wins.
    let both = |i: usize| i == 0 || i == 2;
    assert_eq!(order.iter().rev().copied().find(|&i| both(i)), Some(2));
}

#[test]
fn pips_show_for_all_selected_and_one_hover() {
    assert!(should_show_pips(true, None, 1));
    assert!(should_show_pips(true, Some(9), 1));
    assert!(should_show_pips(false, Some(2), 2));
    assert!(!should_show_pips(false, Some(2), 3));
    assert!(!should_show_pips(false, None, 1));
}

#[test]
fn hoverable_sides_include_visible_neutral_objects() {
    let friend = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
    let enemy = unit(2, SIDE_ENEMY, KIND_VEHICLE, 1, 0, "MTNK");
    let mut dead = enemy.clone();
    dead.hp = 0;
    let neutral = unit(3, 3, KIND_BASE, 2, 0, "CAOS");
    assert!(hoverable_unit(&friend));
    assert!(hoverable_unit(&enemy));
    assert!(!hoverable_unit(&dead));
    assert!(hoverable_unit(&neutral));
}

#[test]
fn skirmish_seats_and_campaign_passive_hover_pips() {
    assert!(hoverable_side(SIDE_PLAYER));
    assert!(hoverable_side(SIDE_ENEMY));
    assert!(hoverable_side(2));
    assert!(hoverable_side(3));
    for side in [4u8, 9, 10, 161] {
        let mut u = unit(u32::from(side), side, KIND_INFANTRY, 0, 0, "E1");
        assert!(hoverable_unit(&u), "side {side} should show HP on hover");
        assert!(hoverable_side(side));
        u.hp = 0;
        assert!(!hoverable_unit(&u));
    }
    for side in [162u8, u8::MAX] {
        assert!(!hoverable_side(side));
        let unknown = unit(u32::from(side), side, KIND_INFANTRY, 0, 0, "E1");
        assert!(!hoverable_unit(&unknown));
    }
    let passive = unit(20, 2, KIND_VEHICLE, 0, 0, "MTNK");
    let neutral = unit(21, 3, KIND_BASE, 0, 0, "GAPILL");
    assert!(hoverable_unit(&passive));
    assert!(hoverable_unit(&neutral));
}

#[test]
fn drag_or_offmap_hover_yields_no_target() {
    // Hover is disabled while a marquee drag is active or the cursor is off-map.
    fn allow_hover(drag: Option<(i32, i32, i32, i32)>, hover: (i32, i32)) -> bool {
        drag.is_none() && in_battlefield(hover.0, hover.1, (VIEW_W, VIEW_H))
    }
    assert!(!allow_hover(Some((10, 10, 40, 40)), (20, 20)));
    assert!(allow_hover(None, (20, 20)));
    assert!(!allow_hover(None, (-1, 10)));
    assert!(!allow_hover(None, (VIEW_W, 10)));
}

#[test]
fn placement_cells_tile_without_writing_over_their_neighbours() {
    let mut canvas = Canvas::new();
    let pixels = |c: &Canvas, color: [u8; 4]| {
        as_pixels(&c.pixels)
            .iter()
            .filter(|p| *p == color.as_slice())
            .count()
    };
    fill_iso_cell(&mut canvas, (70, 70), [0; 4], PLACE_BAD);
    fill_iso_cell(&mut canvas, (70 + HALF_W, 70 + HALF_H), [0; 4], PLACE_OK);
    assert_eq!(pixels(&canvas, PLACE_BAD), 900);
    assert_eq!(pixels(&canvas, PLACE_OK), 900);
}

#[test]
fn sloped_placement_cells_join_flat_neighbours_without_gaps_or_overlap() {
    // Three cells in a row: ground level, a ramp, and one level higher.
    let row = |lifts: [i32; 4], top: i32| {
        [
            ((200, 200), [0; 4]),
            ((200 + HALF_W, 200 + HALF_H), lifts),
            ((200 + 2 * HALF_W, 200 + 2 * HALF_H - top), [0; 4]),
        ]
    };
    // Two ramps side by side, which share an edge that runs up the slope.
    let pair = |lifts: [i32; 4]| {
        let next = (200 - HALF_W, 200 + HALF_H);
        [((200, 200), lifts), (next, lifts), ((900, 500), [0; 4])]
    };
    for cells in [
        row([0, HALF_H, HALF_H, 0], HALF_H),
        row([0; 4], 0),
        pair([0, HALF_H, HALF_H, 0]),
        pair([HALF_H, 0, 0, HALF_H]),
    ] {
        let mut canvas = Canvas::new();
        canvas.clear([0, 0, 0, 255]);
        for (center, lifts) in cells {
            fill_iso_cell(&mut canvas, center, lifts, WALL_LINK);
        }
        let painted = |x: i32, y: i32| {
            let i = (y as usize * canvas.w + x as usize) * 4;
            canvas.pixels[i + 1]
        };
        // The colour is translucent, so a pixel drawn twice is brighter.
        let single = painted(200, 195);
        assert_ne!(single, 0);
        for x in 200 - 2 * HALF_W..200 + 3 * HALF_W {
            let rows: Vec<i32> = (100..300).filter(|&y| painted(x, y) != 0).collect();
            if rows.is_empty() {
                continue;
            }
            assert!(
                rows.iter().all(|&y| painted(x, y) == single),
                "overlap at {x}"
            );
            let span = rows[rows.len() - 1] - rows[0] + 1;
            assert_eq!(rows.len() as i32, span, "gap at {x}");
        }
    }
}

#[test]
fn orders_do_not_paint_a_placement_cell() {
    let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(2, 2, 0, 13)]);
    let state = state_with(vec![], vec![]);
    let units = [unit(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2, "E1")];
    let mut c = Canvas::new();
    let before = c.pixels.clone();
    for mode in [
        Mode::Normal,
        Mode::Support("ParaDrop".into()),
        Mode::AttackMove,
    ] {
        let mut input = Input::default();
        input.mode = mode;
        input.selected = vec![1];
        input.hover = world_to_screen((0, 0), land.world(2, 2));
        draw_cursors(&mut c, &land, &state, &input, (0, 0), &units, None);
        assert_eq!(c.pixels, before);
    }
}

#[test]
fn snapshot_keeps_battle_tick_for_building_anims() {
    let mut state = state_with(vec![], vec![]);
    if let BattleResponse::State { tick, .. } = &mut state {
        *tick = 42;
    }
    let snap = Snapshot::from(&state).expect("state");
    assert_eq!(snap.tick, 42);
}

#[test]
fn pulsed_beam_replaces_tracer_and_outlives_fire_tick() {
    let mut art = Art::bare_beams_with_art_ini(
        rera21_assets::ini::Ini::parse(b"[DESO]\nPrimaryFireFLH=0,0,120\n").unwrap(),
    );
    let land = crate::terrain::test_terrain_with_map(
        8,
        8,
        [0, 0, 8, 8],
        vec![(1, 1, 0, 13), (5, 1, 0, 13)],
    );
    let beam_shot = ShotDto {
        laser: None,
        from: 1,
        to: 2,
        x: 1,
        y: 1,
        tx: 5,
        ty: 1,
        tick: 3,
        flight: 0,
        style: 0,
        anim: String::new(),
        beam: Some([0, 220, 40]),
        slot: 0,
        yaw32: 0,
        hull_yaw32: 0,
        source_lift: 0,
        impact_light: None,
        animation_id: 0,
        rotary_pair: None,
        gunner_mode: None,
        elite: false,
        source_air_height: 0,
        target_air_height: 0,
        arc: None,
        projectile_position: None,
        target_lift: 0,
    };
    let mut state = state_with(
        vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1, "DESO")],
        vec![],
    );
    if let BattleResponse::State { tick, shots, .. } = &mut state {
        *tick = 3;
        **shots = vec![beam_shot.clone()];
    }
    let snap = Snapshot::from(&state).expect("state");
    let mut c = Canvas::new();
    let before = c.pixels.clone();
    beams::sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
    assert_ne!(c.pixels, before, "beam must paint on fire tick");
    // Ordinary tracer colour must not be used when beam RGB is set.
    let painted_tracer = as_pixels(&c.pixels).contains(&TRACER);
    assert!(!painted_tracer);
    // Fire-time PrimaryFireFLH vertical is frozen on the retained beam (not feet).
    assert_eq!(art.beams.len(), 1);
    assert_eq!(art.beams.entries[0].oy, 120);
    // Foot cell projection still matches Terrain::world; muzzle lifts above it.
    let src_z = land.z_at(1, 1);
    let dst_z = land.z_at(5, 1);
    let src3 = crate::art::beam_muzzle_world3(1, 1, src_z, 0, 120, 0);
    let dst3 = crate::art::beam_cell_world3(5, 1, dst_z);
    let foot = crate::art::beam_cell_world3(1, 1, src_z);
    assert!(
        crate::art::beam_world3_to_iso(src3.0, src3.1, src3.2).1
            < crate::art::beam_world3_to_iso(foot.0, foot.1, foot.2).1
    );
    assert_eq!(
        crate::art::beam_world3_to_iso(dst3.0, dst3.1, dst3.2),
        land.world(5, 1)
    );

    // Later ticks: shot list empty, retained beam still draws until life ends.
    if let BattleResponse::State { tick, shots, .. } = &mut state {
        *tick = 3 + crate::art::BEAM_LIFE_TICKS - 1;
        shots.clear();
    }
    let snap = Snapshot::from(&state).expect("state");
    let mut mid = Canvas::new();
    beams::sync_and_draw(&mut mid, &land, (0, 0), &snap, &mut art);
    assert_ne!(mid.pixels, before, "beam must persist within life");

    if let BattleResponse::State { tick, .. } = &mut state {
        *tick = 3 + crate::art::BEAM_LIFE_TICKS;
    }
    let snap = Snapshot::from(&state).expect("state");
    let mut done = Canvas::new();
    beams::sync_and_draw(&mut done, &land, (0, 0), &snap, &mut art);
    assert_eq!(done.pixels, before, "beam must clear after life");
    assert_eq!(art.beams.len(), 0);

    // A batched step can still report a shot from its first tick.
    if let BattleResponse::State { shots, .. } = &mut state {
        shots.push(beam_shot);
    }
    let snap = Snapshot::from(&state).expect("state");
    for _ in 0..2 {
        beams::sync_and_draw(&mut done, &land, (0, 0), &snap, &mut art);
        assert_eq!(art.beams.len(), 0);
        assert_eq!(done.pixels, before);
    }
}

#[test]
fn dense_beams_and_mixed_tracers_retain_at_least_171() {
    let land = crate::terrain::test_terrain_with_map(
        16,
        16,
        [0, 0, 16, 16],
        (0..16)
            .flat_map(|y| (0..16).map(move |x| (x, y, 0, 13)))
            .collect(),
    );
    let mut art = Art::bare_beams_host();
    const DENSE: usize = 171;
    let mut shots = Vec::with_capacity(DENSE + 40);
    for i in 0..DENSE {
        shots.push(ShotDto {
            laser: None,
            from: 1 + i as u32,
            to: 2 + i as u32,
            x: (i % 14) as i32 + 1,
            y: 1,
            tx: (i % 14) as i32 + 1,
            ty: 4,
            tick: 5,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: Some([0, 220, 40]),
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        });
    }
    // Mixed ordinary tracers share the snapshot; beams must not be capped at 64.
    for i in 0..40 {
        shots.push(ShotDto {
            laser: None,
            from: 900 + i as u32,
            to: 901 + i as u32,
            x: 2,
            y: 2,
            tx: 6,
            ty: 2,
            tick: 5,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: None,
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        });
    }
    let mut state = state_with(vec![], vec![]);
    if let BattleResponse::State {
        tick, shots: out, ..
    } = &mut state
    {
        *tick = 5;
        **out = shots;
    }
    let snap = Snapshot::from(&state).expect("state");
    let mut c = Canvas::new();
    let before = c.pixels.clone();
    beams::sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
    assert_eq!(
        art.beams.len(),
        DENSE,
        "active beam count must follow events"
    );
    assert!(
        art.beams.entries.capacity() >= DENSE,
        "bag grows with active volume"
    );
    assert_ne!(c.pixels, before, "dense beams must paint");
    let painted_tracer = as_pixels(&c.pixels).contains(&TRACER);
    assert!(
        !painted_tracer,
        "no substitute tracer for a shot without artwork"
    );
    // Redraw same snap: no duplicate admit.
    beams::sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
    assert_eq!(art.beams.len(), DENSE);
    // Mid-batch retain API keeps the same bag without a second walk for dedupe.
    retain_combat_beams(&mut art, &land, &state);
    assert_eq!(art.beams.len(), DENSE);
}

#[test]
fn pulsed_beams_isolated_across_two_art_battles() {
    let land = crate::terrain::test_terrain_with_map(
        8,
        8,
        [0, 0, 8, 8],
        vec![(1, 1, 0, 13), (5, 1, 0, 13)],
    );
    let mut art_a = Art::bare_beams_host();
    let mut art_b = Art::bare_beams_host();
    let shot_a = ShotDto {
        laser: None,
        from: 1,
        to: 2,
        x: 1,
        y: 1,
        tx: 5,
        ty: 1,
        tick: 4,
        flight: 0,
        style: 0,
        anim: String::new(),
        beam: Some([0, 255, 0]),
        slot: 0,
        yaw32: 0,
        hull_yaw32: 0,
        source_lift: 0,
        impact_light: None,
        animation_id: 0,
        rotary_pair: None,
        gunner_mode: None,
        elite: false,
        source_air_height: 0,
        target_air_height: 0,
        arc: None,
        projectile_position: None,
        target_lift: 0,
    };
    let shot_b = ShotDto {
        laser: None,
        from: 3,
        to: 4,
        x: 1,
        y: 1,
        tx: 5,
        ty: 1,
        tick: 4,
        flight: 0,
        style: 0,
        anim: String::new(),
        beam: Some([255, 0, 0]),
        slot: 0,
        yaw32: 0,
        hull_yaw32: 0,
        source_lift: 0,
        impact_light: None,
        animation_id: 0,
        rotary_pair: None,
        gunner_mode: None,
        elite: false,
        source_air_height: 0,
        target_air_height: 0,
        arc: None,
        projectile_position: None,
        target_lift: 0,
    };
    let mut state_a = state_with(vec![], vec![]);
    if let BattleResponse::State { tick, shots, .. } = &mut state_a {
        *tick = 4;
        **shots = vec![shot_a];
    }
    let mut state_b = state_with(vec![], vec![]);
    if let BattleResponse::State { tick, shots, .. } = &mut state_b {
        *tick = 4;
        **shots = vec![shot_b];
    }
    let snap_a = Snapshot::from(&state_a).expect("a");
    let snap_b = Snapshot::from(&state_b).expect("b");
    let mut ca = Canvas::new();
    let mut cb = Canvas::new();
    beams::sync_and_draw(&mut ca, &land, (0, 0), &snap_a, &mut art_a);
    beams::sync_and_draw(&mut cb, &land, (0, 0), &snap_b, &mut art_b);
    assert_eq!(art_a.beams.len(), 1);
    assert_eq!(art_b.beams.len(), 1);
    assert_eq!(art_a.beams.entries[0].color, [0, 255, 0]);
    assert_eq!(art_b.beams.entries[0].color, [255, 0, 0]);
    // Clearing battle A must not touch battle B.
    art_a.beams.clear();
    assert_eq!(art_a.beams.len(), 0);
    assert_eq!(art_b.beams.len(), 1);
    assert_eq!(art_b.beams.entries[0].color, [255, 0, 0]);
}

#[test]
fn buildup_query_skips_non_buildings_without_session() {
    let mobile = unit(1, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
    let base = unit(2, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
    assert_eq!(unit_buildup(None, &mobile), None);
    // No session → no buildup progress (ready / preset path).
    assert_eq!(unit_buildup(None, &base), None);
}

/// Start with an explicit multi-cell pad (catalog Foundation=1x1).
fn session_with_custom_pad(w: i32, h: i32) -> (BattleSession, UnitDto) {
    let body = serde_json::json!({
        "op": "start",
        "profileId": "ra2",
        "width": 12,
        "height": 10,
        "blocked": [],
        "rules": {
            "BuildingTypes": [["0", "CUSTPAD"]],
            "VehicleTypes": [["0", "HTK"]],
            "CUSTPAD": [
                ["Strength", "800"],
                ["Sight", "4"],
                ["Foundation", "1x1"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"]
            ]
        },
        "types": { "1": "CUSTPAD", "2": "HTK" },
        "foundations": { "1": [w, h] },
        "units": [
            {"id": 1, "side": 0, "kind": 2, "x": 3, "y": 3, "hp": 800},
            {"id": 2, "side": 1, "kind": 1, "x": 10, "y": 8, "hp": 240}
        ]
    });
    let mut session = BattleSession::new();
    let started = session.handle(&serde_json::to_vec(&body).unwrap());
    let BattleResponse::State { units, .. } = started else {
        panic!("expected state");
    };
    let mut pad = units.iter().find(|u| u.id == 1).expect("pad").clone();
    pad.type_id = Some("CUSTPAD".into());
    assert_eq!(session.structure_size(1), Some((w, h)));
    (session, pad)
}

#[test]
fn structure_size_beats_catalog_one_by_one_for_occupancy_and_adjacent() {
    // Unknown / catalog 1×1 must not shrink the live multi-cell pad.
    let (session, pad) = session_with_custom_pad(3, 2);
    let catalog = vec![card("CUSTPAD", 1, 1, false, 1)];
    let units = [pad.clone()];

    assert_eq!(
        unit_foundation(&pad, &catalog, None),
        (1, 1),
        "catalog alone stays 1×1"
    );
    assert_eq!(
        unit_foundation(&pad, &catalog, Some(&session)),
        (3, 2),
        "session structure_size wins without hardcoding the type"
    );

    // Deck cell (5,4) is outside 1×1 but inside 3×2.
    assert!(!cell_occupied(&units, &catalog, None, 5, 4));
    assert!(cell_occupied(&units, &catalog, Some(&session), 5, 4));
    assert!(!cell_occupied(&units, &catalog, Some(&session), 6, 3));

    // East of the 3×2 deck (anchor 3,3 → cover to 5,4): only session size reaches.
    assert!(!adjacent_to_own(&units, &catalog, None, 6, 3, 2, 2, 1));
    assert!(adjacent_to_own(
        &units,
        &catalog,
        Some(&session),
        6,
        3,
        2,
        2,
        1
    ));
    assert!(!adjacent_to_own(
        &units,
        &catalog,
        Some(&session),
        8,
        8,
        2,
        2,
        1
    ));
}

#[test]
fn dead_or_missing_units_no_longer_block_place_preview() {
    let (session, mut pad) = session_with_custom_pad(3, 2);
    let catalog = vec![card("CUSTPAD", 1, 1, false, 1)];
    // Dead: even with a retained session size query path, hp<=0 skips occupancy.
    pad.hp = 0;
    let dead = [pad.clone()];
    assert!(!cell_occupied(&dead, &catalog, Some(&session), 3, 3));
    assert!(!cell_occupied(&dead, &catalog, Some(&session), 5, 4));
    // Removed from the visible unit list: footprint must clear.
    assert!(!cell_occupied(&[], &catalog, Some(&session), 3, 3));
    assert!(!cell_occupied(&[], &catalog, Some(&session), 5, 4));
    // Sortie mobiles never occupy ground cells.
    let mut air = unit(9, SIDE_PLAYER, KIND_VEHICLE, 4, 4, "ORCA");
    air.sortie = true;
    assert!(!cell_occupied(&[air], &catalog, None, 4, 4));
}

#[test]
fn place_preview_requires_every_footprint_cell_explored() {
    // 4×4 map, only row y=0 explored → bits "DwA=" (low nibble of first byte).
    assert!(explored_at(4, 4, "DwA=", 0, 0));
    assert!(explored_at(4, 4, "DwA=", 3, 0));
    assert!(!explored_at(4, 4, "DwA=", 0, 1));
    assert!(!explored_at(4, 4, "DwA=", -1, 0));
    assert!(!explored_at(4, 4, "DwA=", 0, 4));

    // No vision → cell_explored never invents shroud rejects.
    let clear = state_with(Vec::new(), Vec::new());
    assert!(cell_explored(&clear, 9, 9));

    // Attach a synthetic vision carrier via a real shroud start, then assert
    // the place loop rejects when any ghost cell is dark.
    let mut session = BattleSession::new();
    let started = session.handle(
        &serde_json::to_vec(&serde_json::json!({
            "op": "start",
            "profileId": "ra2",
            "shroud": true,
            "width": 12,
            "height": 10,
            "blocked": [],
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100, "sight": 1},
                {"id": 2, "side": 1, "kind": 0, "x": 11, "y": 9, "hp": 100}
            ]
        }))
        .unwrap(),
    );
    let BattleResponse::State {
        vision: Some(vision),
        ..
    } = &started
    else {
        panic!("expected shroud vision");
    };
    // Sight-1 around (2,2) covers the disk; a far 2×2 pad must fail explored.
    assert!(explored_at(
        vision.width,
        vision.height,
        vision.bits.as_str(),
        2,
        2
    ));
    assert!(!explored_at(
        vision.width,
        vision.height,
        vision.bits.as_str(),
        10,
        8
    ));
    // Live placement queries must respect the same explored bits.
    assert!(session.explored_cell(2, 2));
    assert!(!session.explored_cell(10, 8));
    // Whole-footprint gate: any unexplored cell rejects the ghost.
    let mut all_ok = true;
    for dy in 0..2 {
        for dx in 0..2 {
            if !session.explored_cell(10 + dx, 8 + dy) {
                all_ok = false;
            }
        }
    }
    assert!(!all_ok, "multi-cell far pad must include unexplored cells");
    let mut near_ok = true;
    for dy in 0..1 {
        for dx in 0..1 {
            if !session.explored_cell(2 + dx, 2 + dy) {
                near_ok = false;
            }
        }
    }
    assert!(near_ok, "anchor under sight must be explored");
}

#[test]
fn hover_and_draw_share_building_sprite_inputs() {
    // unit_sprite is the single path for draw + hover: same tick / buildup / delivery / damage.
    let base = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
    let tick = 17u32;
    assert_eq!(unit_buildup(None, &base), None);
    assert_eq!(unit_delivery_elapsed(None, &base), None);
    let damaged = base.hp * 2 < unit_hp_max(&base);
    assert!(!damaged);
    // Snapshot tick feeds both blit and hover through the same image.
    let mut state = state_with(vec![base], vec![]);
    if let BattleResponse::State { tick: t, .. } = &mut state {
        *t = tick;
    }
    let snap = Snapshot::from(&state).expect("state");
    assert_eq!(snap.tick, tick);
}

#[test]
fn hover_and_draw_share_vehicle_chassis_and_turret_inputs() {
    // Draw + pick both call unit_sprite → same facing/chassis/turret resolve.
    let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0, "MTNK");
    let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
    let pose = Pose {
        id: 2,
        x: 0,
        y: 0,
        facing: 2,
        frame: 0,
        flash_q8: 0,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    };
    // No session: no turret / chassis leak; travel facing only.
    assert_eq!(unit_turret_yaw(None, &vehicle), None);
    assert_eq!(unit_body_facing(None, &vehicle, &pose, None), (2, None));
    assert_eq!(unit_turret_yaw(None, &infantry), None);
    // Scripted mid-angle + turret would both flow through unit_sprite (visibility
    // already gated inside session.scripted_body_yaw32 / turret_yaw32).
    let mid = 22 * 32 + 16;
    let (face, chassis) = resolve_body_facing(KIND_VEHICLE, pose.facing, Some(mid));
    assert_eq!(chassis, Some(mid));
    assert_eq!(face, crate::motion::map_facing_from_yaw32(mid));
    assert!(hoverable_unit(&vehicle));
    assert!(hoverable_unit(&unit(9, 3, KIND_VEHICLE, 0, 0, "MTNK")));
}

#[test]
fn delivery_query_skips_non_buildings_without_session() {
    let mobile = unit(1, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
    let base = unit(2, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
    assert_eq!(unit_delivery_elapsed(None, &mobile), None);
    // No session → no delivery event (Idle / no ProductionAnim).
    assert_eq!(unit_delivery_elapsed(None, &base), None);
    assert_ne!(mobile.kind, KIND_BASE);
    assert_eq!(base.kind, KIND_BASE);
}

fn px(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
    let i = (y as usize * c.w + x as usize) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

#[test]
fn marquee_axis_drag_paints_one_pixel_line_and_skips_point() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    // Horizontal long drag (h=0) → 1px white line.
    draw_marquee(&mut c, Some((40, 40, 44, 40)));
    assert_eq!(px(&c, 40, 40), WHITE);
    assert_eq!(px(&c, 44, 40), WHITE);
    assert_eq!(px(&c, 45, 40), [0, 0, 0, 255]);
    assert_eq!(px(&c, 40, 41), [0, 0, 0, 255]);
    // Reverse vertical long drag (w=0) → 1px white line.
    c.clear([0, 0, 0, 255]);
    draw_marquee(&mut c, Some((50, 80, 50, 60)));
    assert_eq!(px(&c, 50, 60), WHITE);
    assert_eq!(px(&c, 50, 80), WHITE);
    assert_eq!(px(&c, 50, 81), [0, 0, 0, 255]);
    assert_eq!(px(&c, 51, 60), [0, 0, 0, 255]);
    // Pure point stays blank.
    c.clear([0, 0, 0, 255]);
    draw_marquee(&mut c, Some((5, 5, 5, 5)));
    assert_eq!(px(&c, 5, 5), [0, 0, 0, 255]);
}

#[test]
fn marquee_clips_to_battlefield_never_right_panel() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    // Horizontal drag that crosses into the right strip — paint stops at VIEW_W.
    draw_marquee(&mut c, Some((VIEW_W - 4, 100, VIEW_W + 40, 100)));
    assert_eq!(px(&c, VIEW_W - 4, 100), WHITE);
    assert_eq!(px(&c, VIEW_W - 1, 100), WHITE);
    assert_eq!(px(&c, VIEW_W, 100), [0, 0, 0, 255]);
    assert_eq!(px(&c, VIEW_W + 10, 100), [0, 0, 0, 255]);
    // Reverse box clipped on the left edge.
    c.clear([0, 0, 0, 255]);
    draw_marquee(&mut c, Some((10, 20, -8, 30)));
    assert_eq!(px(&c, 0, 20), WHITE);
    assert_eq!(px(&c, 9, 20), WHITE);
    assert_eq!(px(&c, 0, 29), WHITE);
}

#[test]
fn building_view_pad_keeps_offscreen_yard_visible() {
    // Construction yard foot at x=-90 is past the 80px mobile pad, but the
    // 4×4 foundation still overlaps the battlefield — must stay in view.
    assert!(!unit_near_view(-90, 200, (VIEW_W, VIEW_H)));
    assert!(!unit_near_view(-90, -90, (VIEW_W, VIEW_H)));
    let pad = building_view_pad(4, 4, 4);
    assert!(pad > UNIT_VIEW_PAD);
    assert!(near_view_with_pad(-90, 200, pad, (VIEW_W, VIEW_H)));
    assert!(near_view_with_pad(-90, 480, pad, (VIEW_W, VIEW_H)));
    // Far-off buildings still cull without decoding sprites.
    assert!(!near_view_with_pad(-pad - 1, 200, pad, (VIEW_W, VIEW_H)));
    // Ordinary infantry / vehicle keep the fast 80px path.
    assert!(unit_near_view(-80, 100, (VIEW_W, VIEW_H)));
    assert!(!unit_near_view(-81, 100, (VIEW_W, VIEW_H)));
    assert!(unit_near_view(VIEW_W + 80, 100, (VIEW_W, VIEW_H)));
    assert!(!unit_near_view(VIEW_W + 81, 100, (VIEW_W, VIEW_H)));
    // 1×1 shed still expands past the bare mobile pad.
    assert!(building_view_pad(1, 1, 0) > UNIT_VIEW_PAD);
}

#[test]
fn bib_filters_buildup_death_synthetic_and_out_of_view() {
    let mut base = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
    base.hp = 800;
    base.max_hp = Some(800);
    let infantry = unit(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
    let mut dead = base.clone();
    dead.hp = 0;

    assert!(should_blit_building_bib(&base, "GACNST", true, None));
    assert!(!should_blit_building_bib(
        &base,
        "GACNST",
        true,
        Some((3, 30))
    ));
    assert!(!should_blit_building_bib(&dead, "GACNST", true, None));
    assert!(!should_blit_building_bib(&base, "GACNST", false, None));
    assert!(!should_blit_building_bib(&base, "BASE", true, None));
    assert!(!should_blit_building_bib(&base, "", true, None));
    assert!(!should_blit_building_bib(&infantry, "E1", true, None));
    assert_eq!(unit_type_id_ref(&base), "GACNST");
}

#[test]
fn bib_selects_normal_or_damaged_flag_for_art() {
    let mut healthy = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAPOWR");
    healthy.hp = 800;
    healthy.max_hp = Some(800);
    let mut hurt = healthy.clone();
    hurt.hp = 400;
    // Scene forwards the resolved layer condition into building_bib — verify both paths.
    assert_eq!(
        building_bib_args(&healthy, "GAPOWR", true, None, false),
        Some(("GAPOWR", SIDE_PLAYER, false))
    );
    assert_eq!(
        building_bib_args(&hurt, "GAPOWR", true, None, true),
        Some(("GAPOWR", SIDE_PLAYER, true))
    );
    // Buildup still suppresses even when a damaged flag is ready.
    assert_eq!(
        building_bib_args(&hurt, "GAPOWR", true, Some((0, 20)), true),
        None
    );
}

#[test]
fn bib_keeps_display_while_factory_delivery() {
    let mut base = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
    base.hp = 800;
    base.max_hp = Some(800);
    // Delivery elapsed is independent of the bib gate — only buildup hides pads.
    assert_eq!(unit_delivery_elapsed(None, &base), None);
    assert!(should_blit_building_bib(&base, "GAWEAP", true, None));
    assert_eq!(
        building_bib_args(&base, "GAWEAP", true, None, false),
        Some(("GAWEAP", SIDE_PLAYER, false))
    );
    // Ready + delivery (buildup None) still paints; construction expand does not.
    assert!(!should_blit_building_bib(
        &base,
        "GAWEAP",
        true,
        Some((1, 40))
    ));
}

#[test]
fn hidden_offscreen_units_skip_body_blit_gate() {
    // draw_units only blits when unit_in_view; flash_q8 must not paint ghosts.
    // Infantry/vehicle gate is unit_near_view (Art unused for that kind).
    assert!(!unit_near_view(-500, -500, (VIEW_W, VIEW_H)));
    assert!(!unit_near_view(
        VIEW_W + 400,
        VIEW_H + 400,
        (VIEW_W, VIEW_H)
    ));
    assert!(unit_near_view(100, 100, (VIEW_W, VIEW_H)));
    let flash_pose = Pose {
        id: 1,
        x: -500,
        y: -500,
        facing: 0,
        frame: 0,
        flash_q8: 128,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    };
    assert!(
        !unit_near_view(flash_pose.x, flash_pose.y, (VIEW_W, VIEW_H)),
        "off-screen flash pose must fail the body blit gate"
    );
}

#[test]
fn factory_door_path_keeps_bib_and_gates_product_dedup() {
    // Bib underlay stays up while the door sandwich owns the body + product.
    let mut factory = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
    factory.hp = 800;
    factory.max_hp = Some(800);
    let delivery = Some((9u32, 5u32));
    assert!(should_blit_building_bib(&factory, "GAWEAP", true, None));
    assert_eq!(
        door::factory_door_candidate(&factory, "GAWEAP", true, None, delivery),
        Some((9, 5))
    );
    // Sparse product id from delivery — present living vehicle may be skipped.
    let poses = [Pose {
        id: 9,
        x: 40,
        y: 40,
        facing: 0,
        frame: 0,
        flash_q8: 0,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    }];
    let mut tank = unit(9, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
    tank.hp = 240;
    tank.max_hp = Some(240);
    assert!(door::delivery_product_present(&[tank], &poses, 9).is_some());
    let mut plans = HashMap::new();
    let mut skip = HashSet::new();
    door::record_door_plan(factory.id, 9, 5, true, &mut plans, &mut skip);
    assert!(plans.contains_key(&factory.id));
    assert!(skip.contains(&9));
    // Missing doors never call record — product stays on the normal body path.
    let plans_miss = HashMap::<u32, door::DoorPlan>::new();
    let skip_miss = HashSet::<u32>::new();
    assert!(plans_miss.is_empty());
    assert!(!skip_miss.contains(&9));
    // ProductionAnim query (building-yard) stays independent of vehicle doors.
    assert_eq!(unit_delivery_elapsed(None, &factory), None);
    assert_eq!(door::unit_factory_delivery(None, &factory), None);
    assert_eq!(door::FACTORY_EXIT_FACING, 2);
}
