//! AI building-site search: expanding boxes around own foundations.
//! Keeps the legacy (y, x) min pick while skipping already-failed interiors and
//! suppressing identical full misses until the field layout changes.

use std::collections::HashMap;

use super::super::factory::live_foundation;
use super::defense::{DefenseBuilding, DefenseChoice};
use super::{Battle, UnitMeta};

const KIND_BUILDING: u8 = 2;

/// Max Chebyshev expansion from own foundations when searching a build site.
pub(super) const PLACE_RADIUS: i32 = 12;

/// Frames to wait before re-scanning an unchanged sealed layout.
const PLACE_MISS_GAP: u32 = 8;

/// Negative-cache gate for sealed-base placement probes.
#[derive(Clone, Debug, Default)]
pub(super) struct SiteMiss {
    retry_at: u32,
    key: u64,
}

impl SiteMiss {
    fn clear(&mut self) {
        self.retry_at = 0;
        self.key = 0;
    }
}

/// First free adjacent site in expansion order, or `None` when the radius is sealed.
/// `clock` / `miss` suppress repeat full walks while the layout key is unchanged;
/// any unit move, spawn, death, or foundation change invalidates the gate.
pub(super) fn find_site(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    w: i32,
    h: i32,
    side: u8,
    clock: u32,
    miss: &mut SiteMiss,
    policy: Option<(&super::Rules, Spacing)>,
) -> Option<(i32, i32)> {
    let (anchors, layout_key, defenses) = collect_anchors(b, meta, w, h, side, policy);
    if anchors.is_empty() {
        miss.clear();
        return None;
    }
    let layout_key = match policy {
        Some((_, s)) => layout_key ^ (s.gap as u64).rotate_left(29) ^ u64::from(s.extra).rotate_left(57),
        None => layout_key,
    };
    let layout_key = layout_key ^ b.construction_revision().rotate_left(17);
    if clock < miss.retry_at && layout_key == miss.key {
        return None;
    }
    let found = match policy {
        Some((_, spacing)) => perimeter_site(b, &anchors, w, h, spacing, &defenses, side),
        None => search_site(b, &anchors, w, h, side),
    };
    if found.is_some() {
        miss.clear();
    } else {
        miss.key = layout_key;
        miss.retry_at = clock.saturating_add(PLACE_MISS_GAP);
    }
    found
}

fn collect_anchors(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    w: i32,
    h: i32,
    side: u8,
    policy: Option<(&super::Rules, Spacing)>,
) -> (Vec<(i32, i32, i32, i32)>, u64, Vec<DefenseBuilding>) {
    let mut defenses = Vec::new();
    let mut anchors = Vec::new();
    // Layout stamp folds every living unit so movers open the miss gate without
    // waiting out the cooldown (build speed when a cell frees stays immediate).
    let mut key = (w as u64) | ((h as u64) << 16) | ((side as u64) << 32);
    for unit in b.units() {
        key = key
            .wrapping_mul(0x1000_0000_01b3)
            .wrapping_add(unit.id as u64)
            .wrapping_add((unit.x as u64).wrapping_mul(0x1_0003))
            .wrapping_add((unit.y as u64).wrapping_mul(0x1_0000_03))
            .wrapping_add((unit.hp.max(0) as u64) << 8)
            .wrapping_add(u64::from(unit.kind));
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
        let (ow, oh) = live_foundation(b, unit.id, tid);
        let mut pad = 0;
        if let Some((rules, spacing)) = policy && let Some(plan) = rules.ai_plan.as_ref() {
            let building = tid.and_then(|name| rules.get(name));
            // Coverage includes one-cell emplacements even if they cannot extend the base.
            if spacing.defense.is_some()
                && spacing.center != Some((unit.x, unit.y))
                && let Some(t) = building
                && let Some(row) = DefenseBuilding::new((unit.x, unit.y), plan.defense(t.index))
            {
                defenses.push(row);
            }
            if let Some(t) = building
                && !plan.reserves_base(t.index, ow == 1 && oh == 1, rules.resource_flags(t.index).gatherer)
            {
                continue;
            }
            // The house reserves the existing building's border even when
            // the candidate is allowed to reduce its own search margin.
            pad = plan.spacing.min(b.map_width().max(b.map_height()));
        }
        anchors.push((unit.x - pad, unit.y - pad, ow + 2 * pad, oh + 2 * pad));
    }
    if anchors.is_empty() {
        return (anchors, key, defenses);
    }
    anchors.sort_by_key(|&(x, y, _, _)| (y, x));
    for &(x, y, ow, oh) in &anchors {
        key = key
            .wrapping_mul(0x9e37_79b9)
            .wrapping_add((x as u64) & 0xffff)
            .wrapping_add(((y as u64) & 0xffff) << 16)
            .wrapping_add(((ow as u64) & 0xff) << 32)
            .wrapping_add(((oh as u64) & 0xff) << 40);
    }
    (anchors, key, defenses)
}

#[derive(Clone, Copy)]
pub(super) struct Spacing {
    pub center: Option<(i32, i32)>,
    pub gap: i32,
    pub extra: bool,
    pub defense: Option<DefenseChoice>,
}

mod perimeter;
use perimeter::perimeter_site;

fn search_site(
    b: &Battle,
    anchors: &[(i32, i32, i32, i32)],
    w: i32,
    h: i32,
    side: u8,
) -> Option<(i32, i32)> {
    let mut fallback = None;
    // These are all unpadded own foundations. Beyond the larger dimension
    // no adjacent top-left corner can first appear in an expansion band.
    for r in 1..=PLACE_RADIUS.min(w.max(h)) {
        let mut best = None;
        for &(ax, ay, ow, oh) in anchors {
            visit_expansion_band(ax, ay, ow, oh, r, |x, y| {
                if best.is_some_and(|(bx, by)| (y, x) >= (by, bx))
                    || !b.can_build(x, y, w, h)
                    || !anchors.iter().any(|&a| rects_adjacent((x, y, w, h), a))
                {
                    return;
                }
                if b.ai_site_blocks_exit(side, x, y, h) {
                    let key = (r, y, x);
                    if fallback.is_none_or(|old| key < old) {
                        fallback = Some(key);
                    }
                } else {
                    best = Some((x, y));
                }
            });
        }
        if best.is_some() {
            return best;
        }
    }
    fallback.map(|(_, y, x)| (x, y))
}

/// Cells in the r-expanded box that were not covered at r−1 (full box when r==1).
fn visit_expansion_band(
    ax: i32,
    ay: i32,
    ow: i32,
    oh: i32,
    r: i32,
    mut visit: impl FnMut(i32, i32),
) {
    let x0 = ax.saturating_sub(r);
    let y0 = ay.saturating_sub(r);
    let x1 = ax.saturating_add(ow).saturating_add(r);
    let y1 = ay.saturating_add(oh).saturating_add(r);
    if r <= 1 {
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                visit(x, y);
                x = x.saturating_add(1);
            }
            y = y.saturating_add(1);
        }
        return;
    }
    let ix0 = ax.saturating_sub(r.saturating_sub(1));
    let iy0 = ay.saturating_sub(r.saturating_sub(1));
    let ix1 = ax.saturating_add(ow).saturating_add(r.saturating_sub(1));
    let iy1 = ay.saturating_add(oh).saturating_add(r.saturating_sub(1));
    // Top strip [y0, iy0) × [x0, x1)
    let mut y = y0;
    while y < iy0 && y < y1 {
        let mut x = x0;
        while x < x1 {
            visit(x, y);
            x = x.saturating_add(1);
        }
        let next = y.saturating_add(1);
        if next == y {
            break;
        }
        y = next;
    }
    // Bottom strip [iy1, y1) × [x0, x1)
    y = iy1.max(y0);
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            visit(x, y);
            x = x.saturating_add(1);
        }
        let next = y.saturating_add(1);
        if next == y {
            break;
        }
        y = next;
    }
    // Left / right mid strips: y in [iy0, iy1) ∩ [y0, y1)
    let mid_y0 = iy0.max(y0);
    let mid_y1 = iy1.min(y1);
    y = mid_y0;
    while y < mid_y1 {
        let mut x = x0;
        while x < ix0 && x < x1 {
            visit(x, y);
            let next = x.saturating_add(1);
            if next == x {
                break;
            }
            x = next;
        }
        x = ix1.max(x0);
        while x < x1 {
            visit(x, y);
            let next = x.saturating_add(1);
            if next == x {
                break;
            }
            x = next;
        }
        let next = y.saturating_add(1);
        if next == y {
            break;
        }
        y = next;
    }
}

#[cfg(test)]
fn adjacent_to_own(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    side: u8,
) -> bool {
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
        let (ow, oh) = live_foundation(b, unit.id, tid);
        if rects_adjacent((x, y, w, h), (unit.x, unit.y, ow, oh)) {
            return true;
        }
    }
    false
}

fn rects_adjacent(
    (ax, ay, aw, ah): (i32, i32, i32, i32),
    (bx, by, bw, bh): (i32, i32, i32, i32),
) -> bool {
    let a_x1 = ax.saturating_sub(1);
    let a_y1 = ay.saturating_sub(1);
    let a_x2 = ax.saturating_add(aw);
    let a_y2 = ay.saturating_add(ah);
    let b_x1 = bx;
    let b_y1 = by;
    let b_x2 = bx.saturating_add(bw.saturating_sub(1));
    let b_y2 = by.saturating_add(bh.saturating_sub(1));
    a_x1 <= b_x2 && b_x1 <= a_x2 && a_y1 <= b_y2 && b_y1 <= a_y2
}

#[cfg(test)]
mod tests {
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
        let anchors = [(4, 5, 3, 3)];
        let policy = Spacing {
            center: Some((6, 6)),
            gap: 0,
            extra: false,
            defense: None,
        };
        let check = |b: &Battle, site| {
            let mut miss = SiteMiss::default();
            assert_eq!(
                find_site(b, &meta, 1, 1, SIDE_ENEMY, 0, &mut miss, None),
                Some(site)
            );
            assert_eq!(
                perimeter_site(b, &anchors, 1, 1, policy, &[], SIDE_ENEMY),
                Some(site)
            );
        };
        check(&b, (7, 6));
        b.set_ai_exit_assist(true);
        check(&b, (5, 8));
        let east = Spacing {
            defense: Some(DefenseChoice { index: 4, category: 1, quadrant: 1 }),
            ..policy
        };
        assert_eq!(
            perimeter_site(&b, &anchors, 1, 1, east, &[], SIDE_ENEMY),
            Some((7, 6)),
            "the best defense direction still wins"
        );
        let tied = Spacing {
            defense: Some(DefenseChoice { index: 4, category: 1, quadrant: -1 }),
            ..policy
        };
        assert_eq!(
            perimeter_site(&b, &anchors, 1, 1, tied, &[], SIDE_ENEMY),
            Some((5, 8)),
            "equal defense scores prefer the clear site"
        );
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
        assert!(!b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1), "disconnected queue");

        let grid = Grid::from_surface(16, 16, &[13; 256], &[0; 256]).unwrap();
        assert!(b.bind_terrain(grid));
        b.terrain_grid_mut().unwrap().get_mut(7, 6).unwrap().ramp = 1;
        b.set_mineral_present(7, 6, true);
        assert!(b.ai_site_blocks_exit(SIDE_ENEMY, 8, 6, 1), "driveable ramp and ore");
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
        let (anchors, _, _) = collect_anchors(&b, &meta, 2, 2, SIDE_ENEMY, None);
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
        assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, 1, &mut miss, None).is_none());
        assert!(miss.retry_at > 1, "miss must arm a retry clock");
        let armed = miss.retry_at;
        let key = miss.key;
        // Same layout before retry: no site, gate stays armed.
        assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, 2, &mut miss, None).is_none());
        assert_eq!(miss.retry_at, armed);
        assert_eq!(miss.key, key);
        // After the gap, a fresh sealed scan is allowed and re-arms.
        assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, armed, &mut miss, None).is_none());
        assert!(miss.retry_at >= armed.saturating_add(PLACE_MISS_GAP));
    }

    #[test]
    fn layout_key_change_invalidates_miss_gate_immediately() {
        // Terrain-sealed yard: adjacency exists but no free pad.
        let mut blocked = open_map(8, 8);
        for i in 0..(8 * 8) {
            blocked[i] = true;
        }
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
        assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, 1, &mut miss, None).is_none());
        let old_key = miss.key;
        assert!(miss.retry_at > 1);
        // New living unit changes the layout stamp → probe before retry_at.
        assert!(b.reinforce(u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 7)));
        assert!(find_site(&b, &meta, 2, 2, SIDE_ENEMY, 2, &mut miss, None).is_none());
        assert_ne!(miss.key, old_key, "roster change must refresh the miss key");
        assert_eq!(miss.retry_at, 2u32.saturating_add(PLACE_MISS_GAP));
    }

    #[test]
    fn defensive_sites_follow_the_weak_direction_and_live_coverage() {
        let mut b = Battle::new(40, 40, Vec::new(), vec![false; 1600]);
        let anchors = [(17, 17, 7, 7)];
        let mut policy = Spacing {
            center: Some((20, 20)), gap: 0, extra: false,
            defense: Some(DefenseChoice { index: 4, category: 1, quadrant: 0 }),
        };
        let north = perimeter_site(&b, &anchors, 1, 1, policy, &[], SIDE_ENEMY).unwrap();
        assert_eq!(north, (20, 16));
        policy.defense.as_mut().unwrap().quadrant = 1;
        let east = perimeter_site(&b, &anchors, 1, 1, policy, &[], SIDE_ENEMY).unwrap();
        assert_eq!(east, (24, 20));
        let covered = [DefenseBuilding { cell: east, values: [0, 20, 10] }];
        let other = perimeter_site(&b, &anchors, 1, 1, policy, &covered, SIDE_ENEMY).unwrap();
        assert_ne!(other, east);
        let (x, y) = perimeter_site(&b, &anchors, 2, 2, policy, &[], SIDE_ENEMY).unwrap();
        b.set_mineral_present(x + 1, y + 1, true);
        let alternative = perimeter_site(&b, &anchors, 2, 2, policy, &[], SIDE_ENEMY).unwrap();
        assert_ne!(alternative, (x, y));
        assert!(b.can_build(alternative.0, alternative.1, 2, 2));
    }

    #[test]
    fn clear_perimeter_respects_the_plan_gap_and_the_protected_border() {
        let mut b = Battle::new(
            36, 36,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 15, 15),
            ], open_map(36, 36),
        );
        assert!(b.reserve_structure(2, 4, 4));
        for (gap, extra) in [(0, false), (1, false), (1, true), (3, false)] {
            let anchors = [(15-gap,15-gap,4+2*gap,4+2*gap)];
            let policy = Spacing { center: Some((17, 17)), gap, extra, defense: None };
            let (x, y) = perimeter_site(&b, &anchors, 4, 3, policy, &[], SIDE_ENEMY).unwrap();
            let margin = gap + i32::from(extra);
            assert!(b.can_place(x-margin, y-margin, 4+2*margin, 3+2*margin));
            assert!(x+4 <= 15-gap || y+3 <= 15-gap || x >= 19+gap || y >= 19+gap);
            assert_eq!(
                perimeter_site(&b, &anchors, 4, 3, policy, &[], SIDE_ENEMY),
                Some((x, y))
            );
        }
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
        };
        let site = find_site(&b, &meta, 2, 2, SIDE_ENEMY, 1, &mut miss, None);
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
}

/// Cache shoreline candidates across production opportunities, but recheck
/// unit occupancy at queue and placement time. A new base anchor changes reach.
#[derive(Default)]
pub(super) struct WaterSites {
    kind: Option<u16>,
    anchors: Vec<(i32, i32, i32, i32)>,
    scratch: Vec<(i32, i32, i32, i32)>,
    candidates: Vec<(i32, i32, i32)>,
}

impl WaterSites {
    pub(super) fn find(
        &mut self,
        b: &Battle,
        rules: &super::Rules,
        meta: &HashMap<u32, UnitMeta>,
        t: &super::Techno,
        side: u8,
    ) -> Option<(i32, i32)> {
        self.scratch.clear();
        for unit in b.units() {
            if unit.hp <= 0 || unit.side != side || unit.kind != KIND_BUILDING {
                continue;
            }
            let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
            if tid.and_then(|id| rules.get(id)).is_some_and(|ty| !rules.base_normal(ty.index)) {
                continue;
            }
            let (w, h) = live_foundation(b, unit.id, tid);
            self.scratch.push((unit.x, unit.y, w, h));
        }
        let (w, h) = super::techno_foundation(t);
        if self.kind != Some(t.index) || self.scratch != self.anchors {
            self.kind = Some(t.index);
            core::mem::swap(&mut self.scratch, &mut self.anchors);
            self.candidates.clear();
            let reach = t.adjacent.min(b.map_width().max(b.map_height()));
            for &(ax, ay, aw, ah) in &self.anchors {
                let x0 = ax.saturating_sub(w).saturating_sub(reach).max(0);
                let x1 = ax.saturating_add(aw).saturating_add(reach).min(b.map_width() - w);
                let y0 = ay.saturating_sub(h).saturating_sub(reach).max(0);
                let y1 = ay.saturating_add(ah).saturating_add(reach).min(b.map_height() - h);
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        if !crate::rules::within_build_reach((x,y,w,h), (ax,ay,aw,ah), reach)
                            || !b.placement_cell_clear(x, y, true, |_| false)
                        {
                            continue;
                        }
                        let distance = (ax - x - w).max(x - ax - aw).max(ay - y - h).max(y - ay - ah);
                        self.candidates.push((distance, y, x));
                    }
                }
            }
            self.candidates.sort_unstable();
            self.candidates.dedup();
        }
        self.candidates.iter().find_map(|&(_, y, x)| {
            b.can_place_water(x, y, w, h).then_some((x, y))
        })
    }
}
