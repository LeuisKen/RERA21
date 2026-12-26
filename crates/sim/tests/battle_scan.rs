//! Auto-acquire regression for [`rera21_sim::battle::Battle`] via public shots.
//! Walk the cells directly to verify indexed selection across 32-cell bucket edges.

use rera21_sim::battle::{
    Battle, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, SIDE_ALLY, SIDE_ENEMY, SIDE_PLAYER, Unit,
    UnitSpec, WeaponSpec, default_hp,
};

fn chebyshev(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs().max((ay - by).abs())
}

/// These fixtures have identical targets and no threat coefficients. Walk
/// each ring in order, independently of the spatial index and entity ids.
fn scan_nearest(ax: i32, ay: i32, range: i32, candidates: &[(u32, i32, i32)]) -> Option<u32> {
    let at = |x, y| {
        candidates
            .iter()
            .find(|&&(_, a, b)| (x, y) == (a, b))
            .map(|t| t.0)
    };
    for r in 0..=range {
        for x in ax - r..=ax + r {
            if let Some(id) = at(x, ay - r).or_else(|| at(x, ay + r)) {
                return Some(id);
            }
        }
        for y in ay - r + 1..ay + r {
            if let Some(id) = at(ax - r, y).or_else(|| at(ax + r, y)) {
                return Some(id);
            }
        }
    }
    None
}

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

fn open_map(w: i32, h: i32) -> Vec<bool> {
    vec![false; (w as usize).saturating_mul(h as usize)]
}

/// KIND_BASE default Chebyshev weapon reach.
const BASE_RANGE: i32 = 5;
/// KIND_INFANTRY default Chebyshev weapon reach.
const INFANTRY_RANGE: i32 = 3;

fn armed_base(range_cells: i32) -> UnitSpec {
    UnitSpec {
        max_hp: 800,
        range_256: range_cells.saturating_mul(256),
        damage: 20,
        // Rof 1 so the next tick can fire; avoids cooldown masking range checks.
        rof: 1,
        speed: 0,
        armor: 0,
        verses: [1000; 11],
        targets: 3,
        secondary: None,
    }
}

fn ground_only(range_cells: i32) -> UnitSpec {
    UnitSpec {
        max_hp: 800,
        range_256: range_cells.saturating_mul(256),
        damage: 20,
        rof: 1,
        speed: 0,
        armor: 0,
        verses: [1000; 11],
        targets: 1,
        secondary: None,
    }
}

fn ground_primary_air_secondary(primary_cells: i32, secondary_cells: i32) -> UnitSpec {
    UnitSpec {
        max_hp: 800,
        range_256: primary_cells.saturating_mul(256),
        damage: 20,
        rof: 1,
        speed: 0,
        armor: 0,
        verses: [1000; 11],
        targets: 1,
        secondary: Some(WeaponSpec {
            targets: 2,
            range_256: secondary_cells.saturating_mul(256),
            damage: 20,
            rof: 1,
            verses: [1000; 11],
        }),
    }
}

fn campaign_with(units: Vec<Unit>, w: i32, h: i32) -> Battle {
    let mut b = Battle::new(w, h, units, open_map(w, h));
    b.set_campaign(true);
    b
}

fn shot_targets_from(b: &Battle, from: u32) -> Vec<u32> {
    b.shots()
        .iter()
        .filter(|s| s.from == from)
        .map(|s| s.to)
        .collect()
}

#[test]
fn fixed_map_shots_match_full_scan_across_bucket_edges() {
    // 64×64 spans four 32-cell spatial buckets; targets sit on and across edges.
    let w = 64;
    let h = 64;
    let players: [(u32, i32, i32); 6] = [
        (1, 31, 31),
        (2, 32, 31),
        (3, 31, 32),
        (4, 32, 32),
        (5, 30, 30),
        (8, 40, 40),
    ];
    let ally = (20u32, 33i32, 33i32);
    let other_enemy = (30u32, 29i32, 29i32);
    let scanner = 100u32;

    // Probes sit beside the 32-cell seams without overlapping fixed occupants.
    let probe_positions: [(i32, i32); 10] = [
        (30, 31),
        (33, 31),
        (31, 30),
        (31, 34),
        (34, 32),
        (28, 28),
        (35, 35),
        (0, 0),
        (63, 63),
        (16, 48),
    ];

    for &(ax, ay) in &probe_positions {
        let mut units = vec![
            unit(ally.0, SIDE_ALLY, KIND_INFANTRY, ally.1, ally.2),
            unit(
                other_enemy.0,
                SIDE_ENEMY,
                KIND_INFANTRY,
                other_enemy.1,
                other_enemy.2,
            ),
            unit(scanner, SIDE_ENEMY, KIND_BASE, ax, ay),
        ];
        for &(id, x, y) in &players {
            units.push(unit(id, SIDE_PLAYER, KIND_INFANTRY, x, y));
        }

        let expected = scan_nearest(ax, ay, BASE_RANGE, &players);
        let mut b = campaign_with(units, w, h);
        assert!(b.configure(scanner, armed_base(BASE_RANGE)));
        b.tick();

        let got = shot_targets_from(&b, scanner);
        match expected {
            None => assert!(
                got.is_empty(),
                "probe ({ax},{ay}): full-scan empty, shots={got:?}"
            ),
            Some(id) => {
                assert_eq!(
                    got,
                    vec![id],
                    "probe ({ax},{ay}): full-scan={id}, shots={got:?}"
                );
                assert!(
                    b.shots()
                        .iter()
                        .all(|s| s.to != ally.0 && s.to != other_enemy.0),
                    "probe ({ax},{ay}): must not target ally or same-side"
                );
            }
        }
    }
}

#[test]
fn chebyshev_diagonal_range_includes_corner_and_rejects_beyond() {
    // Infantry reach 3: diagonal (3,3) is in; (4,4) is out.
    let enemy = 10u32;
    let in_id = 1u32;
    let out_id = 2u32;

    let mut inside = campaign_with(
        vec![
            unit(in_id, SIDE_PLAYER, KIND_INFANTRY, 13, 13),
            unit(enemy, SIDE_ENEMY, KIND_INFANTRY, 10, 10),
        ],
        32,
        32,
    );
    assert_eq!(chebyshev(10, 10, 13, 13), INFANTRY_RANGE);
    inside.tick();
    assert_eq!(shot_targets_from(&inside, enemy), vec![in_id]);
    assert_eq!(
        scan_nearest(10, 10, INFANTRY_RANGE, &[(in_id, 13, 13)]),
        Some(in_id)
    );

    let mut outside = campaign_with(
        vec![
            unit(out_id, SIDE_PLAYER, KIND_INFANTRY, 14, 14),
            unit(enemy, SIDE_ENEMY, KIND_INFANTRY, 10, 10),
        ],
        32,
        32,
    );
    assert_eq!(chebyshev(10, 10, 14, 14), INFANTRY_RANGE + 1);
    outside.tick();
    assert!(shot_targets_from(&outside, enemy).is_empty());
    assert_eq!(
        scan_nearest(10, 10, INFANTRY_RANGE, &[(out_id, 14, 14)]),
        None
    );
}

#[test]
fn equal_threat_visits_rows_before_columns() {
    // South is visited before east despite the lower id on the east.
    // (23,23) is Chebyshev 3 from (20,20); (22,22) would be only 2.
    let enemy = 50u32;
    let players = [
        (7u32, 20i32, 23i32),
        (3u32, 23i32, 20i32),
        (9u32, 23i32, 23i32),
    ];
    for &(id, x, y) in &players {
        assert_eq!(chebyshev(20, 20, x, y), 3, "id={id}");
    }
    let expected = scan_nearest(20, 20, BASE_RANGE, &players);
    assert_eq!(expected, Some(7));

    let mut b = campaign_with(
        vec![
            unit(7, SIDE_PLAYER, KIND_INFANTRY, 20, 23),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 23, 20),
            unit(9, SIDE_PLAYER, KIND_INFANTRY, 23, 23),
            unit(enemy, SIDE_ENEMY, KIND_BASE, 20, 20),
        ],
        48,
        48,
    );
    assert!(b.configure(enemy, armed_base(BASE_RANGE)));
    b.tick();
    assert_eq!(shot_targets_from(&b, enemy), vec![7]);
}

#[test]
fn enter_leave_range_and_dead_target_cull_before_global_aggro() {
    // Campaign local acquire (no skirmish aggro delay / no tick-count asserts).
    let enemy = 10u32;
    let player = 1u32;
    // Extra HP so move-cooldown wait under fire cannot cull before leave asserts.
    let mut b = campaign_with(
        vec![
            Unit {
                id: player,
                side: SIDE_PLAYER,
                x: 32,
                y: 38,
                hp: 800,
                kind: KIND_INFANTRY,
            },
            unit(enemy, SIDE_ENEMY, KIND_BASE, 32, 32),
        ],
        64,
        64,
    );
    assert!(b.configure(enemy, armed_base(BASE_RANGE)));

    // Still outside base reach (dist 6 > 5).
    assert_eq!(chebyshev(32, 38, 32, 32), BASE_RANGE + 1);
    b.tick();
    assert!(shot_targets_from(&b, enemy).is_empty());
    assert!(b.order_idle(enemy));

    // One step closer: movement runs after aggression, so acquire waits one tick.
    b.move_to(&[player], 32, 37);
    b.tick();
    let p = b.units().iter().find(|u| u.id == player).unwrap();
    assert_eq!((p.x, p.y), (32, 37));
    assert!(shot_targets_from(&b, enemy).is_empty());

    // Now in range → auto-acquire and fire.
    b.tick();
    assert_eq!(shot_targets_from(&b, enemy), vec![player]);
    assert!(!b.order_idle(enemy));

    // Step back out of reach: prior move sets cooldown, so leave is not immediate.
    b.move_to(&[player], 32, 38);
    let mut left = false;
    for _ in 0..32 {
        b.tick();
        let Some(p) = b.units().iter().find(|u| u.id == player) else {
            panic!("player must survive until leave-range assert");
        };
        if (p.x, p.y) == (32, 38) {
            left = true;
            break;
        }
    }
    assert!(left, "player must reach (32,38) within bounded ticks");
    assert!(shot_targets_from(&b, enemy).is_empty());

    // Dead target cull + reacquire nearest living (equal dist → min id first).
    let mut b = campaign_with(
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 32,
                y: 33,
                hp: 1,
                kind: KIND_INFANTRY,
            },
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 33, 32),
            unit(enemy, SIDE_ENEMY, KIND_BASE, 32, 32),
        ],
        64,
        64,
    );
    assert!(b.configure(enemy, armed_base(BASE_RANGE)));
    assert_eq!(
        scan_nearest(32, 32, BASE_RANGE, &[(1, 32, 33), (2, 33, 32)]),
        Some(1)
    );
    b.tick();
    assert_eq!(shot_targets_from(&b, enemy), vec![1]);
    assert!(b.units().iter().all(|u| u.id != 1), "lethal shot must cull");
    assert!(
        b.order_idle(enemy),
        "vanished attack target must clear order"
    );

    b.tick();
    assert_eq!(shot_targets_from(&b, enemy), vec![2]);
    assert!(b.shots().iter().all(|s| s.to != 1));
}

#[test]
fn auto_scan_never_selects_ally_or_friendly() {
    let enemy = 10u32;
    let player = 1u32;
    let ally = 2u32;
    let friend = 11u32;

    // Ally is strictly closer than the only player; same-side friend sits adjacent.
    assert!(chebyshev(32, 32, 32, 33) < chebyshev(32, 32, 32, 35));
    let mut b = campaign_with(
        vec![
            unit(player, SIDE_PLAYER, KIND_INFANTRY, 32, 35),
            unit(ally, SIDE_ALLY, KIND_INFANTRY, 32, 33),
            unit(friend, SIDE_ENEMY, KIND_INFANTRY, 33, 32),
            unit(enemy, SIDE_ENEMY, KIND_BASE, 32, 32),
        ],
        64,
        64,
    );
    assert!(b.configure(enemy, armed_base(BASE_RANGE)));
    b.tick();
    assert_eq!(shot_targets_from(&b, enemy), vec![player]);
    assert!(b.shots().iter().all(|s| s.to != ally && s.to != friend));
    assert!(b.shots().iter().all(|s| s.from != ally), "ally never fires");

    // Player attack admission rejects ally; explicit order must not produce ally shots.
    let ally_hp = b.units().iter().find(|u| u.id == ally).unwrap().hp;
    b.attack(&[player], ally);
    b.tick();
    assert!(b.shots().iter().all(|s| s.to != ally));
    assert_eq!(b.units().iter().find(|u| u.id == ally).unwrap().hp, ally_hp);
}

#[test]
fn nearest_invalid_skips_to_farther_valid_via_shots() {
    // Ground-only base: near flyer is illegal; farther land unit is the acquire target.
    let enemy = 10u32;
    let flyer = 1u32;
    let land = 2u32;
    let mut b = campaign_with(
        vec![
            unit(flyer, SIDE_PLAYER, KIND_INFANTRY, 32, 33),
            unit(land, SIDE_PLAYER, KIND_INFANTRY, 32, 35),
            unit(enemy, SIDE_ENEMY, KIND_BASE, 32, 32),
        ],
        64,
        64,
    );
    assert!(b.set_mobility(flyer, MOBILITY_FLY));
    assert!(b.configure(enemy, ground_only(BASE_RANGE)));
    assert!(chebyshev(32, 32, 32, 33) < chebyshev(32, 32, 32, 35));
    b.tick();
    assert_eq!(shot_targets_from(&b, enemy), vec![land]);
    assert!(b.shots().iter().all(|s| s.to != flyer));
}

#[test]
fn secondary_only_covers_air_target_via_shots() {
    // Primary ground reach 2; secondary AA reach 5. Flyer at dist 4 is secondary-only.
    let enemy = 10u32;
    let flyer = 1u32;
    let mut b = campaign_with(
        vec![
            unit(flyer, SIDE_PLAYER, KIND_INFANTRY, 36, 32),
            unit(enemy, SIDE_ENEMY, KIND_BASE, 32, 32),
        ],
        64,
        64,
    );
    assert_eq!(chebyshev(32, 32, 36, 32), 4);
    assert!(b.set_mobility(flyer, MOBILITY_FLY));
    assert!(b.configure(enemy, ground_primary_air_secondary(2, 5)));
    b.tick();
    assert_eq!(shot_targets_from(&b, enemy), vec![flyer]);
}

#[test]
fn secondary_max_radius_matches_across_bucket_via_shots() {
    // Secondary AA outranges primary across the 32-cell seam; nearer flyer wins.
    let enemy = 10u32;
    let near = 2u32;
    let far = 1u32;
    let mut b = campaign_with(
        vec![
            unit(far, SIDE_PLAYER, KIND_INFANTRY, 35, 0),
            unit(near, SIDE_PLAYER, KIND_INFANTRY, 33, 0),
            unit(enemy, SIDE_ENEMY, KIND_BASE, 31, 0),
        ],
        64,
        4,
    );
    assert!(b.set_mobility(far, MOBILITY_FLY));
    assert!(b.set_mobility(near, MOBILITY_FLY));
    assert!(b.configure(enemy, ground_primary_air_secondary(1, 4)));
    assert_eq!(chebyshev(31, 0, 33, 0), 2);
    assert_eq!(chebyshev(31, 0, 35, 0), 4);
    b.tick();
    assert_eq!(shot_targets_from(&b, enemy), vec![near]);
}
