use super::*;
use rera21_sim::battle::{KIND_INFANTRY, Unit, UnitSpec, default_hp};

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side,
        x,
        y,
        hp: default_hp(kind),
        kind,
    }
}

fn battle(units: Vec<Unit>) -> Battle {
    let mut b = Battle::new(40, 40, units, vec![false; 40 * 40]);
    b.set_campaign(true);
    b
}

fn armed(damage: i32) -> UnitSpec {
    UnitSpec {
        max_hp: 800,
        targets: 1,
        range_256: 5 * 256,
        damage,
        rof: 15,
        speed: 0,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    }
}

#[test]
fn sparse_ordinal_and_negative_param_yield_no_target() {
    let b = battle(vec![
        unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
        unit(10, SIDE_PLAYER, KIND_BASE, 5, 0),
        unit(11, SIDE_PLAYER, KIND_BASE, 8, 0),
    ]);
    // Sparse registration: only ordinals 0 and 2 exist; index 1 is a hole.
    let mut ordinals = HashMap::new();
    ordinals.insert(10, 0);
    ordinals.insert(11, 2);
    let waypoints = HashMap::new();
    assert_eq!(
        choose(
            &b,
            SIDE_ENEMY,
            &[1],
            Action {
                kind: ACT_ATTACK_ENEMY_BUILDING,
                param: 1
            },
            &waypoints,
            &ordinals
        ),
        None
    );
    assert_eq!(
        choose(
            &b,
            SIDE_ENEMY,
            &[1],
            Action {
                kind: ACT_MOVE_TO_ENEMY_BUILDING,
                param: -1
            },
            &waypoints,
            &ordinals
        ),
        None
    );
    assert_eq!(
        choose(
            &b,
            SIDE_ENEMY,
            &[1],
            Action {
                kind: ACT_MOVE_TO_OWN_BUILDING,
                param: -65_536
            },
            &waypoints,
            &ordinals
        ),
        None
    );
}

#[test]
fn only_a_named_type_reaches_neutral_buildings() {
    let b = battle(vec![
        unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
        unit(2, SIDE_NEUTRAL, KIND_BASE, 1, 0),
        unit(3, SIDE_ALLY, KIND_BASE, 2, 0),
        unit(4, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
    ]);
    let mut ordinals = HashMap::new();
    ordinals.insert(2, 0);
    ordinals.insert(3, 0);
    let waypoints = HashMap::new();
    let named = |side, member, param| {
        choose(
            &b,
            side,
            &[member],
            Action {
                kind: ACT_ATTACK_ENEMY_BUILDING,
                param,
            },
            &waypoints,
            &ordinals,
        )
        .map(|t| t.0)
    };
    let nearest = (PREF_NEAREST * PREF_STRIDE) as i32;
    assert_eq!(named(SIDE_ENEMY, 1, nearest), Some(2));
    // The player's side is allied to building 3 but not to the neutral one.
    assert_eq!(named(SIDE_PLAYER, 4, nearest), Some(2));
    assert_eq!(named(SIDE_ENEMY, 1, nearest + 1), None);
    assert_eq!(
        choose(
            &b,
            SIDE_ENEMY,
            &[1],
            Action {
                kind: super::super::ACT_GATHER_ENEMY,
                param: 0
            },
            &waypoints,
            &ordinals
        ),
        None
    );
}

#[test]
fn preference_nearest_farthest_and_threat_with_stable_id() {
    let mut b = battle(vec![
        unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
        unit(10, SIDE_PLAYER, KIND_BASE, 3, 0),
        unit(11, SIDE_PLAYER, KIND_BASE, 9, 0),
        unit(12, SIDE_PLAYER, KIND_BASE, 3, 0), // same cell as 10 — id breaks ties
    ]);
    assert!(b.configure(10, armed(5)));
    assert!(b.configure(11, armed(50)));
    assert!(b.configure(12, armed(5)));
    let mut ordinals = HashMap::new();
    // Insert in non-id order so selection must not follow HashMap iteration.
    ordinals.insert(11, 0);
    ordinals.insert(12, 0);
    ordinals.insert(10, 0);
    let waypoints = HashMap::new();

    let nearest = choose(
        &b,
        SIDE_ENEMY,
        &[1],
        Action {
            kind: ACT_ATTACK_ENEMY_BUILDING,
            param: (PREF_NEAREST * PREF_STRIDE) as i32,
        },
        &waypoints,
        &ordinals,
    );
    assert_eq!(nearest.map(|t| t.0), Some(10));

    let farthest = choose(
        &b,
        SIDE_ENEMY,
        &[1],
        Action {
            kind: ACT_MOVE_TO_ENEMY_BUILDING,
            param: (PREF_FARTHEST * PREF_STRIDE) as i32,
        },
        &waypoints,
        &ordinals,
    );
    assert_eq!(farthest.map(|t| t.0), Some(11));

    let t10 = b.script_threat(10);
    let t11 = b.script_threat(11);
    assert_ne!(t10, t11, "configured damages must diverge script_threat");
    let least = choose(
        &b,
        SIDE_ENEMY,
        &[1],
        Action {
            kind: ACT_ATTACK_ENEMY_BUILDING,
            param: (PREF_LEAST_THREAT * PREF_STRIDE) as i32,
        },
        &waypoints,
        &ordinals,
    );
    let greatest = choose(
        &b,
        SIDE_ENEMY,
        &[1],
        Action {
            kind: ACT_ATTACK_ENEMY_BUILDING,
            param: (PREF_GREATEST_THREAT * PREF_STRIDE) as i32,
        },
        &waypoints,
        &ordinals,
    );
    if t10 < t11 {
        assert_eq!(least.map(|t| t.0), Some(10));
        assert_eq!(greatest.map(|t| t.0), Some(11));
    } else {
        assert_eq!(least.map(|t| t.0), Some(11));
        assert_eq!(greatest.map(|t| t.0), Some(10));
    }
}

#[test]
fn own_building_gather_and_waypoint_footprint_cover() {
    let mut b = battle(vec![
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
        unit(20, SIDE_PLAYER, KIND_BASE, 2, 2),
        unit(21, SIDE_PLAYER, KIND_BASE, 8, 8),
        unit(30, SIDE_ENEMY, KIND_BASE, 5, 5),
    ]);
    assert!(b.reserve_structure(20, 3, 3)); // covers (2..4, 2..4)
    let mut ordinals = HashMap::new();
    ordinals.insert(20, 7);
    ordinals.insert(21, 7);
    ordinals.insert(30, 7);
    let mut waypoints = HashMap::new();
    waypoints.insert(3, (4, 3)); // inside 20's footprint, not the anchor
    waypoints.insert(4, (9, 9)); // uncovered

    let own = choose(
        &b,
        SIDE_PLAYER,
        &[1],
        Action {
            kind: ACT_MOVE_TO_OWN_BUILDING,
            param: (PREF_NEAREST * PREF_STRIDE + 7) as i32,
        },
        &waypoints,
        &ordinals,
    );
    assert_eq!(own, Some((20, 2, 2)));

    let gather_own = choose(
        &b,
        SIDE_PLAYER,
        &[1],
        Action {
            kind: super::super::ACT_GATHER_BASE,
            param: 0,
        },
        &waypoints,
        &ordinals,
    );
    assert_eq!(gather_own, None);

    let gather_enemy = choose(
        &b,
        SIDE_PLAYER,
        &[1],
        Action {
            kind: super::super::ACT_GATHER_ENEMY,
            param: 0,
        },
        &waypoints,
        &ordinals,
    );
    assert_eq!(gather_enemy, None);

    let covered = choose(
        &b,
        SIDE_PLAYER,
        &[1],
        Action {
            kind: ACT_ATTACK_BUILDING_AT_WAYPOINT,
            param: 3,
        },
        &waypoints,
        &ordinals,
    );
    assert_eq!(covered.map(|t| t.0), Some(20));
    assert_eq!(
        choose(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_ATTACK_BUILDING_AT_WAYPOINT,
                param: 4
            },
            &waypoints,
            &ordinals
        ),
        None
    );
    assert_eq!(
        choose(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_ATTACK_BUILDING_AT_WAYPOINT,
                param: -2
            },
            &waypoints,
            &ordinals
        ),
        None
    );
}

#[test]
fn follow_friendly_side_house_and_no_peer() {
    let b = battle(vec![
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
        unit(2, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
        unit(3, SIDE_PLAYER, KIND_BASE, 5, 5),
        unit(4, SIDE_ALLY, KIND_INFANTRY, 1, 1), // other side — never follow
        unit(5, SIDE_PLAYER, KIND_INFANTRY, 8, 0),
    ]);
    let waypoints = HashMap::new();
    let ordinals = HashMap::new();
    // Side-only: lowest id peer outside the team (building 3 beats infantry 5).
    assert_eq!(
        choose(
            &b,
            SIDE_PLAYER,
            &[1, 2],
            Action {
                kind: ACT_FOLLOW_FRIENDLIES,
                param: 0
            },
            &waypoints,
            &ordinals
        ),
        Some((3, 5, 5))
    );
    // House table: only house-1 peers; id 5 shares house with member 1.
    let mut owners = HashMap::new();
    owners.insert(1, 1);
    owners.insert(2, 0);
    owners.insert(3, 0);
    owners.insert(5, 1);
    assert_eq!(
        choose_with_owners(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_FOLLOW_FRIENDLIES,
                param: 0
            },
            &waypoints,
            &ordinals,
            Some(&owners)
        ),
        Some((5, 8, 0))
    );
    // Lone team — no peer.
    assert_eq!(
        choose(
            &b,
            SIDE_ALLY,
            &[4],
            Action {
                kind: ACT_FOLLOW_FRIENDLIES,
                param: 0
            },
            &waypoints,
            &ordinals
        ),
        None
    );
}

#[test]
fn only_scout_selects_a_nearest_enemy_building() {
    let b = battle(vec![
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
        unit(10, SIDE_ENEMY, KIND_BASE, 4, 0),
        unit(11, SIDE_ENEMY, KIND_INFANTRY, 2, 0), // not a building
        unit(12, SIDE_ALLY, KIND_BASE, 1, 0),
    ]);
    let waypoints = HashMap::new();
    let ordinals = HashMap::new();
    let scout = choose(
        &b,
        SIDE_PLAYER,
        &[1],
        Action {
            kind: ACT_SCOUT,
            param: 0,
        },
        &waypoints,
        &ordinals,
    );
    let gather = choose(
        &b,
        SIDE_PLAYER,
        &[1],
        Action {
            kind: super::super::ACT_GATHER_ENEMY,
            param: 0,
        },
        &waypoints,
        &ordinals,
    );
    assert_eq!(scout, Some((10, 4, 0)));
    assert_eq!(gather, None);
    // Ally team has no enemy building pool.
    assert_eq!(
        choose(
            &b,
            SIDE_ALLY,
            &[1],
            Action {
                kind: ACT_SCOUT,
                param: 0
            },
            &waypoints,
            &ordinals
        ),
        None
    );
}
