use super::*;
use rera21_sim::battle::{KIND_BASE, SIDE_ENEMY, SIDE_PLAYER, Unit};

const FIELD: i32 = 64;
const YARD: Rect = (30, 30, 4, 4);
const FOCUS: Cell = (30, 30);
const PAD: Footprint = Footprint {
    w: 1,
    h: 1,
    extra: false,
};

fn field() -> Battle {
    Battle::new(
        FIELD,
        FIELD,
        Vec::new(),
        vec![false; (FIELD * FIELD) as usize],
    )
}

fn area(gap: i32, rects: &[Rect]) -> BaseArea {
    let mut area = BaseArea {
        width: FIELD,
        height: FIELD,
        gap,
        claimed: empty_claims(FIELD, FIELD),
        ..BaseArea::default()
    };
    for (id, &rect) in (0..).zip(rects) {
        area.holdings.push(Holding {
            id,
            side: SIDE_ENEMY,
            rect,
            claims: true,
        });
        area.claim(rect);
    }
    area
}

fn guard(quadrant: i32) -> DefenseChoice {
    DefenseChoice {
        index: 4,
        category: 1,
        quadrant,
    }
}

#[test]
fn a_lost_building_returns_only_the_ground_nobody_else_claims() {
    let annex = (30, 36, 4, 3);
    let plant = (25, 28, 3, 2);
    let mut base = area(1, &[YARD, plant, annex]);
    base.holdings.retain(|h| h.rect != plant);
    base.release(plant, SIDE_ENEMY);
    let mut fresh = area(1, &[YARD, annex]);
    assert_eq!(base.claimed, fresh.claimed);
    // Cells that come back to the rim queue behind the older ones.
    assert_eq!(
        base.rim[..6],
        [(29, 29), (29, 30), (29, 31), (29, 32), (29, 33), (29, 34)]
    );
    assert_eq!(
        base.rim[base.rim.len() - 5..],
        [(34, 35), (34, 36), (34, 37), (34, 38), (34, 39)]
    );
    base.rim.sort_unstable();
    fresh.rim.sort_unstable();
    assert_eq!(base.rim, fresh.rim);
    base.holdings.retain(|h| h.rect != annex);
    base.release(annex, SIDE_ENEMY);
    assert_eq!(base.claimed, area(1, &[YARD]).claimed);
    assert_eq!(base.rim.len(), 20);
}

#[test]
fn guards_cover_the_whole_rim_before_the_base_grows_outward() {
    let b = field();
    let mut base = area(
        1,
        &[
            YARD,
            (25, 28, 3, 2),
            (36, 30, 3, 3),
            (30, 36, 4, 3),
            (24, 33, 3, 3),
        ],
    );
    let expected = [
        (0, (28, 25)),
        (1, (39, 27)),
        (2, (31, 41)),
        (3, (24, 31)),
        (0, (41, 34)),
        (0, (36, 35)),
        (0, (27, 38)),
        (0, (28, 31)),
        (0, (29, 22)),
        (0, (36, 26)),
        (0, (42, 31)),
        (0, (36, 38)),
    ];
    let mut standing = Vec::new();
    for (quadrant, cell) in expected {
        let preference = Preference::Defense(guard(quadrant), &standing);
        let site = base.site(&b, SIDE_ENEMY, FOCUS, PAD, preference);
        assert_eq!(site, Some(cell), "after {} guards", standing.len());
        standing.push(DefenseBuilding {
            cell,
            values: [0, 10, 25],
        });
        base.claim((cell.0, cell.1, 1, 1));
    }
}

#[test]
fn a_new_building_keeps_the_gap_and_the_border_of_its_type() {
    let b = field();
    for (gap, extra) in [(1, false), (1, true), (2, false), (3, true)] {
        let base = area(gap, &[YARD]);
        let foundation = Footprint { w: 4, h: 3, extra };
        let (x, y) = base
            .site(&b, SIDE_ENEMY, FOCUS, foundation, Preference::Center)
            .unwrap();
        let rect = grown((x, y, 4, 3), i32::from(extra));
        assert!(
            !overlaps(rect, grown(YARD, gap)),
            "gap {gap} extra {extra}: {x},{y}"
        );
        assert!(base.touches(x, y, 4, 3));
    }
}

#[test]
fn ground_that_cannot_carry_a_building_is_skipped() {
    let mut b = field();
    let base = area(1, &[YARD]);
    let foundation = Footprint {
        w: 2,
        h: 2,
        extra: false,
    };
    let find = |b: &Battle| base.site(b, SIDE_ENEMY, FOCUS, foundation, Preference::Center);
    let (x, y) = find(&b).unwrap();
    b.set_mineral_present(x + 1, y + 1, true);
    let other = find(&b).unwrap();
    assert_ne!(other, (x, y));
    assert!(b.can_build(other.0, other.1, 2, 2));
}

#[test]
fn exit_assist_only_decides_between_equal_sites() {
    let blocked = (0..256).map(|i| {
        let (x, y) = (i % 16, i / 16);
        !((4..7).contains(&x) && (5..8).contains(&y)) && (x, y) != (7, 6) && (x, y) != (5, 8)
    });
    let refinery = Unit {
        id: 2,
        side: SIDE_ENEMY,
        x: 4,
        y: 5,
        hp: 1000,
        kind: KIND_BASE,
    };
    let yard = Unit {
        id: 1,
        side: SIDE_PLAYER,
        x: 0,
        y: 0,
        ..refinery
    };
    let mut b = Battle::new(16, 16, vec![yard, refinery], blocked.collect());
    assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
    assert!(b.reserve_structure(2, 3, 3));
    assert!(b.set_factory_apron(2));
    assert!(b.set_refinery_access(2, true));
    let mut base = area(0, &[]);
    (base.width, base.height) = (16, 16);
    base.claimed = empty_claims(16, 16);
    base.claim((4, 5, 3, 3));
    let find = |b: &Battle, focus, preference| base.site(b, SIDE_ENEMY, focus, PAD, preference);
    let queue = (7, 6);
    let clear = (5, 8);
    assert_eq!(find(&b, queue, Preference::Center), Some(queue));
    b.set_ai_exit_assist(true);
    assert_eq!(find(&b, queue, Preference::Center), Some(clear));
    let east = Preference::Defense(guard(1), &[]);
    assert_eq!(
        find(&b, (5, 6), east),
        Some(queue),
        "the weak direction still wins"
    );
    let any = Preference::Defense(guard(-1), &[]);
    assert_eq!(find(&b, (5, 6), any), Some(clear));
    b.set_mineral_present(clear.0, clear.1, true);
    assert_eq!(
        find(&b, queue, Preference::Center),
        Some(queue),
        "the only site is used"
    );
}

#[test]
fn claims_allocate_only_occupied_blocks_and_clip_at_the_edge() {
    let mut a = BaseArea {
        width: 1025,
        height: 1023,
        claimed: empty_claims(1025, 1023),
        ..BaseArea::default()
    };
    let rects = [(31, 31, 2, 2), (1024, 1022, 4, 4), (-1, -1, 4, 4)];
    for r in rects {
        a.mark(r, true);
    }
    assert_eq!(a.claimed.iter().flatten().count(), 5);
    for y in -1..=a.height {
        for x in -1..=a.width {
            assert_eq!(
                a.is_claimed(x, y),
                x >= 0
                    && y >= 0
                    && x < a.width
                    && y < a.height
                    && rects.iter().any(|&r| overlaps(r, (x, y, 1, 1))),
                "({x},{y})"
            );
        }
    }
    for r in rects {
        a.mark(r, false);
    }
    assert!(a.claimed.iter().all(Option::is_none));
}

#[test]
fn building_cursor_tracks_insertions_removals_and_captures_in_one_visit() {
    let rules = Rules::new(&crate::rules::Sections::from([
        ("BuildingTypes".into(), vec![("0".into(), "Yard".into())]),
        (
            "Yard".into(),
            vec![("Factory".into(), "BuildingType".into())],
        ),
        ("AI".into(), vec![("BuildConst".into(), "Yard".into())]),
    ]));
    let plan = rules.ai_plan.as_ref().unwrap();
    let mut base = BaseArea::default();
    let mut full = area(plan.spacing, &[]);
    let mut update = |base: &mut BaseArea, rows: &[(u32, u8, i32)], indexed: bool| {
        let units = rows
            .iter()
            .map(|&(id, side, x)| Unit {
                id,
                side,
                x,
                y: 20,
                hp: 100,
                kind: KIND_BASE,
            })
            .collect();
        let mut b = Battle::new(FIELD, FIELD, units, vec![false; (FIELD * FIELD) as usize]);
        if indexed {
            b.prepare_side_rows();
        }
        base.sync(&b, &rules, plan, &HashMap::new(), SIDE_ENEMY);
        let current: Vec<_> = base
            .holdings
            .iter()
            .map(|h| (h.id, h.side, h.rect.0))
            .collect();
        assert_eq!(current, rows);

        // Compare against a full set difference, independent of sorted-prefix
        // matching. Ownership alone neither raises nor removes a foundation.
        let old = std::mem::take(&mut full.holdings);
        full.holdings = rows
            .iter()
            .map(|&(id, side, x)| Holding {
                id,
                side,
                rect: (x, 20, 1, 1),
                claims: true,
            })
            .collect();
        let contains =
            |set: &[Holding], h: Holding| set.iter().any(|v| (v.id, v.rect) == (h.id, h.rect));
        for &h in &old {
            if h.side == SIDE_ENEMY && !contains(&full.holdings, h) {
                full.release(h.rect, SIDE_ENEMY);
            }
        }
        for i in 0..full.holdings.len() {
            let h = full.holdings[i];
            if h.side == SIDE_ENEMY && !contains(&old, h) {
                full.claim(h.rect);
            }
        }
        assert_eq!(base.claimed, full.claimed);
        assert_eq!(base.rim, full.rim);
    };
    update(
        &mut base,
        &[(2, 1, 4), (4, 0, 16), (6, 1, 28), (8, 1, 40)],
        false,
    );
    let changed = [(1, 0, 2), (3, 1, 8), (4, 1, 16), (6, 1, 32), (9, 1, 48)];
    update(&mut base, &changed, true);
    for x in [8, 32, 48] {
        assert!(base.is_claimed(x, 20));
    }
    assert!(
        !base.is_claimed(16, 20),
        "a capture must not extend the rim"
    );
    let rim = base.rim.clone();
    update(&mut base, &changed, false);
    assert_eq!(base.rim, rim);
    let mut tail = changed.to_vec();
    tail.push((10, 1, 56));
    update(&mut base, &tail, true);
    tail[4].1 = 0;
    update(&mut base, &tail, false);
    tail[4].1 = 1;
    update(&mut base, &tail, true);
    tail[4].2 = 46;
    tail[5].2 = 54;
    update(&mut base, &tail, true);
    tail.insert(4, (7, 1, 38));
    update(&mut base, &tail, true);
    tail.truncate(4);
    update(&mut base, &tail, false);
    update(&mut base, &[], true);
    assert!(base.rim.is_empty());
}
