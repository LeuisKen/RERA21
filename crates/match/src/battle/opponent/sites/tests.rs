use std::collections::HashMap;

use super::*;
use rera21_sim::battle::{KIND_BASE, KIND_INFANTRY, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp};

fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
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
    vec![false; (w * h) as usize]
}

fn meta_yard(id: u32, type_id: &str) -> HashMap<u32, UnitMeta> {
    let mut meta = HashMap::new();
    meta.insert(
        id,
        UnitMeta {
            type_id: Some(type_id.to_string()),
            max_hp: None,
            sight: None,
        },
    );
    meta
}

/// Brute full-rectangle search (legacy body) for order parity checks.
fn legacy_search(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    anchors: &[(i32, i32, i32, i32)],
    w: i32,
    h: i32,
    side: u8,
) -> Option<(i32, i32)> {
    for r in 1..=PLACE_RADIUS {
        let mut best: Option<(i32, i32)> = None;
        for &(ax, ay, ow, oh) in anchors {
            let x0 = ax.saturating_sub(r);
            let y0 = ay.saturating_sub(r);
            let x1 = ax.saturating_add(ow).saturating_add(r);
            let y1 = ay.saturating_add(oh).saturating_add(r);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    if b.can_build(x, y, w, h) && adjacent_to_own(b, meta, x, y, w, h, side) {
                        match best {
                            Some((bx, by)) if (y, x) >= (by, bx) => {}
                            _ => best = Some((x, y)),
                        }
                    }
                    x = x.saturating_add(1);
                }
                y = y.saturating_add(1);
            }
        }
        if best.is_some() {
            return best;
        }
    }
    None
}

#[test]
fn keep_the_refinery_approach_open_unless_it_is_the_only_site() {
    let mut blocked = vec![true; 16 * 16];
    for y in 5..8 {
        for x in 4..7 {
            blocked[y * 16 + x] = false;
        }
    }
    blocked[6 * 16 + 7] = false;
    blocked[8 * 16 + 5] = false;
    let mut b = Battle::new(
        16,
        16,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 5),
        ],
        blocked,
    );
    assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
    assert!(b.reserve_structure(2, 3, 3));
    assert!(b.set_factory_apron(2));
    assert!(!b.ai_exit_assist());
    assert!(b.set_refinery_access(2, true));
    let meta = meta_yard(2, "GAREFN");
    let check = |b: &Battle, site| {
        let mut miss = SiteMiss::default();
        assert_eq!(
            find_site(b, &meta, 1, 1, SIDE_ENEMY, 0, &mut miss),
            Some(site)
        );
    };
    check(&b, (7, 6));
    b.set_ai_exit_assist(true);
    check(&b, (5, 8));
    b.set_mineral_present(5, 8, true);
    check(&b, (7, 6));
    b.set_ai_exit_assist(false);
    check(&b, (7, 6));
}

#[test]
fn exit_assist_checks_real_access_without_redirecting_guards() {
    use rera21_sim::map::terrain::Grid;
    let mut b = Battle::new(
        16,
        16,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 5),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 6),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 12, 6),
        ],
        open_map(16, 16),
    );
    assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
    assert!(b.reserve_structure(2, 3, 3));
    assert!(b.set_factory_apron(2));
    assert!(!b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1));
    b.set_ai_exit_assist(true);
    assert!(!b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1), "no ore queue");
    assert!(b.set_refinery_access(2, true));
    assert!(b.ai_site_blocks_exit(SIDE_ENEMY, 8, 5, 2));
    assert!(!b.ai_site_blocks_exit(SIDE_ENEMY, 8, 5, 1));
    assert!(!b.ai_site_blocks_exit(SIDE_PLAYER, 8, 6, 1));
    assert!(b.order_idle(3) && b.order_idle(4));
    assert!(!b.can_build(7, 6, 1, 1));
    assert_eq!(b.ai_team_attack(SIDE_ENEMY, &[3], 4), 1);
    assert!(b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1));
    assert!(b.ai_team_attacking(SIDE_ENEMY, 3, 4));
    b.ai_team_stop(SIDE_ENEMY, &[3]);
    b.set_worker(3, true);
    assert!(b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1));
    assert!(b.order_idle(3));
    let mut levels = vec![0; 256];
    levels[6 * 16 + 7] = 3;
    assert!(b.set_ground_levels(levels));
    assert!(
        !b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1),
        "disconnected queue"
    );

    let grid = Grid::from_surface(16, 16, &[13; 256], &[0; 256]).unwrap();
    assert!(b.bind_terrain(grid));
    b.terrain_grid_mut().unwrap().get_mut(7, 6).unwrap().ramp = 1;
    b.set_mineral_present(7, 6, true);
    assert!(
        b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1),
        "driveable ramp and ore"
    );
    b.set_mineral_present(9, 10, true);
    b.terrain_grid_mut().unwrap().get_mut(11, 10).unwrap().ramp = 1;
    assert!(b.can_build(10, 10, 1, 1));
    assert!(!b.ai_site_blocks_exit(SIDE_ENEMY, 10, 10, 1));
    assert!(b.set_skirmish_seats([(SIDE_PLAYER, 0, false), (SIDE_ENEMY, 0, false)]));
    assert!(!b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1));
}

#[test]
fn band_search_matches_legacy_full_rect_order() {
    let mut b = Battle::new(
        16,
        16,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 8, 8),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 15, 15),
        ],
        open_map(16, 16),
    );
    assert!(b.reserve_structure(2, 2, 2));
    let meta = meta_yard(2, "GACNST");
    let mut anchors = Vec::new();
    collect_anchors(&b, &meta, SIDE_ENEMY, &mut anchors);
    assert!(!anchors.is_empty());
    let band = search_site(&b, &anchors, 2, 2, SIDE_ENEMY);
    let legacy = legacy_search(&b, &meta, &anchors, 2, 2, SIDE_ENEMY);
    assert_eq!(band, legacy);
    assert!(band.is_some(), "open yard must admit a 2×2");
}

#[test]
fn sealed_miss_skips_identical_layout_until_gap() {
    let mut blocked = open_map(8, 8);
    for y in 0..8 {
        for x in 0..8 {
            blocked[(y * 8 + x) as usize] = true;
        }
    }
    // Leave only the yard footprint unblocked so adjacency exists but no pad fits.
    for dy in 0..2 {
        for dx in 0..2 {
            blocked[((2 + dy) * 8 + (2 + dx)) as usize] = false;
        }
    }
    let b = Battle::new(
        8,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 2),
        ],
        blocked,
    );
    let meta = meta_yard(2, "GACNST");
    let mut miss = SiteMiss::default();
    assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, 1, &mut miss).is_none());
    assert!(miss.retry_at > 1, "miss must arm a retry clock");
    let armed = miss.retry_at;
    let key = miss.key;
    // Same layout before retry: no site, gate stays armed.
    assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, 2, &mut miss).is_none());
    assert_eq!(miss.retry_at, armed);
    assert_eq!(miss.key, key);
    // After the gap, a fresh sealed scan is allowed and re-arms.
    assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, armed, &mut miss).is_none());
    assert!(miss.retry_at >= armed.saturating_add(PLACE_MISS_GAP));
}

#[test]
fn layout_key_change_invalidates_miss_gate_immediately() {
    // Terrain-sealed yard: adjacency exists but no free pad.
    let mut blocked = vec![true; 8 * 8];
    for dy in 0..2 {
        for dx in 0..2 {
            blocked[((2 + dy) * 8 + (2 + dx)) as usize] = false;
        }
    }
    // Remote free cell so a later reinforce can change the roster stamp.
    blocked[7 * 8 + 7] = false;
    let mut b = Battle::new(
        8,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 2),
        ],
        blocked,
    );
    let meta = meta_yard(2, "GACNST");
    let mut miss = SiteMiss::default();
    assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, 1, &mut miss).is_none());
    let old_key = miss.key;
    assert!(miss.retry_at > 1);
    // New living unit changes the layout stamp → probe before retry_at.
    assert!(b.reinforce(u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 7)));
    assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, 2, &mut miss).is_none());
    assert_ne!(miss.key, old_key, "roster change must refresh the miss key");
    assert_eq!(miss.retry_at, 2u32.saturating_add(PLACE_MISS_GAP));
}

#[test]
fn open_site_clears_miss_gate() {
    let mut b = Battle::new(
        12,
        12,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 4),
        ],
        open_map(12, 12),
    );
    assert!(b.reserve_structure(2, 2, 2));
    let meta = meta_yard(2, "GACNST");
    let mut miss = SiteMiss {
        retry_at: 99,
        key: 0xdead,
        ..SiteMiss::default()
    };
    let site = find_site(&b, &meta, 2, 2, SIDE_ENEMY, 1, &mut miss);
    assert!(site.is_some());
    assert_eq!(miss.retry_at, 0);
    assert_eq!(miss.key, 0);
}

#[test]
fn band_visits_match_full_rect_set() {
    let mut full = Vec::new();
    let mut band = Vec::new();
    for &(ax, ay, ow, oh) in &[(3_i32, 3_i32, 2, 2), (0, 0, 1, 1), (1, 0, 2, 1)] {
        for r in 1..=5 {
            full.clear();
            band.clear();
            let x0 = ax.saturating_sub(r);
            let y0 = ay.saturating_sub(r);
            let x1 = ax.saturating_add(ow).saturating_add(r);
            let y1 = ay.saturating_add(oh).saturating_add(r);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    full.push((x, y));
                    x += 1;
                }
                y += 1;
            }
            // Union of bands 1..=r must equal the full r rectangle.
            for br in 1..=r {
                visit_expansion_band(ax, ay, ow, oh, br, |x, y| band.push((x, y)));
            }
            full.sort_unstable();
            band.sort_unstable();
            band.dedup();
            assert_eq!(band, full, "anchor=({ax},{ay},{ow},{oh}) r={r}");
        }
    }
}
