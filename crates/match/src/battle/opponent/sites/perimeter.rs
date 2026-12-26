//! Resolve land foundations along the edge of the occupied base.
use super::super::defense::{coverage_influence, site_weight};
use super::{Battle, DefenseBuilding, Spacing};

type Rect = (i32, i32, i32, i32);

fn outward(anchors: &[Rect], x: i32, y: i32) -> Option<(i32, i32)> {
    let mut mask = 0_u16;
    for &(left, top, width, height) in anchors {
        let right = left + width - 1;
        let bottom = top + height - 1;
        if x < left - 1 || x > right + 1 || y < top - 1 || y > bottom + 1 {
            continue;
        }
        if (left..=right).contains(&x) && (top..=bottom).contains(&y) {
            return None;
        }
        for row in top.max(y - 1)..=bottom.min(y + 1) {
            for col in left.max(x - 1)..=right.min(x + 1) {
                mask |= 1 << ((row - y + 1) * 3 + col - x + 1);
            }
        }
    }
    let (mut dx, mut dy) = (0_i32, 0_i32);
    while mask != 0 {
        let i = mask.trailing_zeros() as i32;
        dx += 1 - i % 3;
        dy += 1 - i / 3;
        mask &= mask - 1;
    }
    if (dx, dy) == (0, 0) {
        return None;
    }
    // Nearest octant, including a straight approach along a long wall.
    let (ax, ay) = (dx.abs(), dy.abs());
    Some((
        if ax * ax + 2 * ax * ay < ay * ay {
            0
        } else {
            dx.signum()
        },
        if ay * ay + 2 * ax * ay < ax * ax {
            0
        } else {
            dy.signum()
        },
    ))
}

pub(super) fn perimeter_site(
    b: &Battle,
    anchors: &[Rect],
    w: i32,
    h: i32,
    policy: Spacing,
    defenses: &[DefenseBuilding],
    owner: u8,
) -> Option<(i32, i32)> {
    let &(ax, ay, aw, ah) = anchors.first()?;
    let (cx, cy) = policy.center.unwrap_or((ax + aw / 2, ay + ah / 2));
    let height = |x, y| {
        b.terrain_grid()
            .and_then(|g| g.get(x, y))
            .map_or(0, |cell| cell.height(false))
    };
    let level = height(cx, cy);
    let mut rim = Vec::new();
    for &(x, y, fw, fh) in anchors {
        let mut add = |x: i32, y: i32| rim.push((cx.abs_diff(x).max(cy.abs_diff(y)), y, x));
        for col in x - 1..=x + fw {
            add(col, y - 1);
            add(col, y + fh);
        }
        for row in y..y + fh {
            add(x - 1, row);
            add(x + fw, row);
        }
    }
    rim.sort_unstable();
    rim.dedup();
    let mut best: Option<((i32, bool), (i32, i32))> = None;
    let extra = i32::from(policy.extra);
    let margin = policy.gap.checked_add(extra)?;
    let full_w = w.checked_add(margin.checked_mul(2)?)?;
    let full_h = h.checked_add(margin.checked_mul(2)?)?;
    for (_, py, px) in rim {
        let Some((dx, dy)) = outward(anchors, px, py) else {
            continue;
        };
        let x = px
            .saturating_add(dx * margin)
            .saturating_sub(if dx < 0 { w - 1 } else { 0 });
        let y = py
            .saturating_add(dy * margin)
            .saturating_sub(if dy < 0 { h - 1 } else { 0 })
            .saturating_add(i32::from(dy > 0));
        // Move along the tangent. The second strip is one cell closer to
        // the base and keeps the clearance requested by the type itself.
        for (back, pad, rw, rh) in [
            (0, margin, full_w, full_h),
            (1, extra, w + 2 * extra, h + 2 * extra),
        ] {
            for side in [-1, 0, 1] {
                let tx = x.saturating_add(-back * dx - side * dy);
                let ty = y.saturating_add(-back * dy + side * dx);
                let (left, top) = (tx.saturating_sub(pad), ty.saturating_sub(pad));
                if (pad == 0 || b.can_place(left, top, rw, rh))
                    && b.can_build(tx, ty, w, h)
                    && !anchors.iter().any(|&(x, y, width, height)| {
                        x < left + rw && y < top + rh && left < x + width && top < y + height
                    })
                    && level.abs_diff(height(tx, ty)) < 3
                {
                    let cell = (tx, ty);
                    let score = policy.defense.map_or(0, |choice| {
                        let coverage = coverage_influence(defenses, cell, choice.category);
                        site_weight(cell, (cx, cy), coverage, choice.quadrant)
                    });
                    // Keep defense priorities authoritative. A clear exit
                    // breaks ties only, and a blocked site remains legal.
                    if best.is_some_and(|((cost, blocked), _)| {
                        score > cost || (score == cost && !blocked)
                    }) {
                        continue;
                    }
                    let blocked = b.ai_site_blocks_exit(owner, tx, ty, h);
                    let rank = (score, blocked);
                    if rank == (0, false) {
                        return Some(cell);
                    }
                    if best.is_none_or(|(weight, _)| rank < weight) {
                        best = Some((rank, cell));
                    }
                }
            }
        }
    }
    best.map(|(_, cell)| cell)
}
