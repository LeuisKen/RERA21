//! AI building-site search. A house with a build plan places along the rim of
//! the ground it claims, see [`BaseArea`]. Small catalogs without AI data use
//! expanding boxes around own foundations: the (y, x) min pick, skipping
//! already-failed interiors and suppressing identical full misses until the
//! field layout changes.

use std::collections::HashMap;

use super::super::factory::live_foundation;
use super::{Battle, UnitMeta};

mod area;
pub(super) use area::{BaseArea, Footprint, Preference};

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
    anchors: Vec<(i32, i32, i32, i32)>,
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
) -> Option<(i32, i32)> {
    collect_anchors(b, meta, side, &mut miss.anchors);
    if miss.anchors.is_empty() {
        miss.clear();
        return None;
    }
    // A successful first placement requires only this house's anchors.
    // Compute the global layout stamp only to arm or validate a miss.
    let stamp = || layout_key(b, w, h, side, &miss.anchors);
    let previous = (clock < miss.retry_at).then(stamp);
    if previous == Some(miss.key) {
        return None;
    }
    let found = search_site(b, &miss.anchors, w, h, side);
    if found.is_some() {
        miss.clear();
    } else {
        miss.key = previous.unwrap_or_else(stamp);
        miss.retry_at = clock.saturating_add(PLACE_MISS_GAP);
    }
    found
}

fn collect_anchors(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    side: u8,
    anchors: &mut Vec<(i32, i32, i32, i32)>,
) {
    anchors.clear();
    for (_, unit) in b.units_on_side(side) {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
        let (ow, oh) = live_foundation(b, unit.id, tid);
        anchors.push((unit.x, unit.y, ow, oh));
    }
    anchors.sort_by_key(|&(x, y, _, _)| (y, x));
}

fn layout_key(b: &Battle, w: i32, h: i32, side: u8, anchors: &[(i32, i32, i32, i32)]) -> u64 {
    // Layout stamp folds every living unit so movers open the miss gate without
    // waiting out the cooldown (build speed when a cell frees stays immediate).
    let mut key = (w as u64) | ((h as u64) << 16) | ((side as u64) << 32);
    for unit in b.units() {
        key = key
            .wrapping_mul(0x1000_0000_01b3)
            .wrapping_add(unit.id as u64)
            .wrapping_add((unit.x as u64).wrapping_mul(0x1_0003))
            .wrapping_add((unit.y as u64).wrapping_mul(0x100_0003))
            .wrapping_add((unit.hp.max(0) as u64) << 8)
            .wrapping_add(u64::from(unit.kind));
    }
    for &(x, y, ow, oh) in anchors {
        key = key
            .wrapping_mul(0x9e37_79b9)
            .wrapping_add((x as u64) & 0xffff)
            .wrapping_add(((y as u64) & 0xffff) << 16)
            .wrapping_add(((ow as u64) & 0xff) << 32)
            .wrapping_add(((oh as u64) & 0xff) << 40);
    }
    key ^ b.construction_revision().rotate_left(17)
}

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
mod tests;
