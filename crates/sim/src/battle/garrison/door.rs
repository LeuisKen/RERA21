//! Shared garrison door geometry: one preferred perimeter cell for enter / exit.
//!
//! Ring order matches south-first RadialTileFinder (bottom → right → top → left).
//! Normal unload paces one occupant per [`EXIT_GAP_TICKS`] when the door is free;
//! blocked doors wait (no alternate scatter dump).

use super::super::{Battle, MOBILITY_LAND};

/// Minimum logical ticks between successive normal door exits.
pub(super) const EXIT_GAP_TICKS: u32 = 1;

/// Preferred common door: first terrain-passable Chebyshev-1 ring cell (occupancy ignored).
pub(super) fn preferred_door(
    battle: &Battle,
    bx: i32,
    by: i32,
    w: i32,
    h: i32,
    mode: u8,
) -> Option<(i32, i32)> {
    each_ring_cell(bx, by, w, h, |x, y| {
        if battle.terrain_passable(x, y, mode) {
            Some((x, y))
        } else {
            None
        }
    })
}

/// Whether `mode` can stand on `(x, y)` right now (terrain + empty layer).
pub(super) fn door_clear(battle: &Battle, x: i32, y: i32, mode: u8) -> bool {
    battle.terrain_passable(x, y, mode)
        && battle
            .cell_index(x, y)
            .is_some_and(|i| battle.layer_mark(i, mode) == 0)
}

/// First free ring cell (south-first). Used by urgent full dump only.
pub(super) fn first_free_ring(
    battle: &Battle,
    bx: i32,
    by: i32,
    w: i32,
    h: i32,
    mode: u8,
) -> Option<(i32, i32)> {
    each_ring_cell(bx, by, w, h, |x, y| {
        if door_clear(battle, x, y, mode) {
            Some((x, y))
        } else {
            None
        }
    })
}

/// One step off the shared door so the next occupant can use it.
///
/// Prefers the outward ray from the footprint center, then any other free ring
/// cell. Never returns the door itself — callers that unload the last occupant
/// keep them on the door without calling this.
pub(super) fn outward_step(
    battle: &Battle,
    bx: i32,
    by: i32,
    w: i32,
    h: i32,
    door_x: i32,
    door_y: i32,
    mode: u8,
) -> Option<(i32, i32)> {
    let cx = bx.saturating_add(w.saturating_sub(1) / 2);
    let cy = by.saturating_add(h.saturating_sub(1) / 2);
    let sx = (door_x - cx).signum();
    let sy = (door_y - cy).signum();
    let candidates = [
        (door_x.saturating_add(sx), door_y.saturating_add(sy)),
        (door_x.saturating_add(sx), door_y),
        (door_x, door_y.saturating_add(sy)),
        (door_x.saturating_add(1), door_y),
        (door_x, door_y.saturating_add(1)),
        (door_x.saturating_sub(1), door_y),
        (door_x, door_y.saturating_sub(1)),
    ];
    for &(x, y) in &candidates {
        if (x, y) == (door_x, door_y) {
            continue;
        }
        if dist_to_rect(x, y, bx, by, w, h) == 0 {
            continue;
        }
        if door_clear(battle, x, y, mode) {
            return Some((x, y));
        }
    }
    // Preferred ray sealed: any other free ring cell still clears the door.
    each_ring_cell(bx, by, w, h, |x, y| {
        if (x, y) == (door_x, door_y) {
            return None;
        }
        if door_clear(battle, x, y, mode) {
            Some((x, y))
        } else {
            None
        }
    })
}

/// Chebyshev distance from a point to a footprint rectangle.
pub(super) fn dist_to_rect(px: i32, py: i32, bx: i32, by: i32, w: i32, h: i32) -> i32 {
    let x2 = bx.saturating_add(w).saturating_sub(1);
    let y2 = by.saturating_add(h).saturating_sub(1);
    let cx = if px < bx {
        bx
    } else if px > x2 {
        x2
    } else {
        px
    };
    let cy = if py < by {
        by
    } else if py > y2 {
        y2
    } else {
        py
    };
    let dx = (px - cx).abs();
    let dy = (py - cy).abs();
    dx.max(dy)
}

/// Land-mode preferred door for a shelter footprint.
#[inline]
pub(super) fn shelter_door(battle: &Battle, bx: i32, by: i32, w: i32, h: i32) -> Option<(i32, i32)> {
    preferred_door(battle, bx, by, w, h, MOBILITY_LAND)
}

fn each_ring_cell<R>(
    bx: i32,
    by: i32,
    w: i32,
    h: i32,
    mut f: impl FnMut(i32, i32) -> Option<R>,
) -> Option<R> {
    let min_rx = bx.saturating_sub(1);
    let min_ry = by.saturating_sub(1);
    let max_rx = bx.saturating_add(w);
    let max_ry = by.saturating_add(h);
    let on_ring = |x: i32, y: i32| dist_to_rect(x, y, bx, by, w, h) == 1;

    // Bottom edge east → west (includes corners).
    let mut rx = max_rx;
    loop {
        if on_ring(rx, max_ry) {
            if let Some(hit) = f(rx, max_ry) {
                return Some(hit);
            }
        }
        if rx <= min_rx {
            break;
        }
        let next = rx.saturating_sub(1);
        if next == rx {
            break;
        }
        rx = next;
    }
    // Right edge south → north (skip bottom corner).
    if max_ry > min_ry {
        let mut ry = max_ry.saturating_sub(1);
        loop {
            if on_ring(max_rx, ry) {
                if let Some(hit) = f(max_rx, ry) {
                    return Some(hit);
                }
            }
            if ry <= min_ry {
                break;
            }
            let next = ry.saturating_sub(1);
            if next == ry {
                break;
            }
            ry = next;
        }
    }
    // Top edge west → east (skip right corner).
    rx = min_rx;
    while rx < max_rx {
        if on_ring(rx, min_ry) {
            if let Some(hit) = f(rx, min_ry) {
                return Some(hit);
            }
        }
        let next = rx.saturating_add(1);
        if next == rx {
            break;
        }
        rx = next;
    }
    // Left edge north → south (skip corners owned by top/bottom).
    let mut ry = min_ry.saturating_add(1);
    while ry < max_ry {
        if on_ring(min_rx, ry) {
            if let Some(hit) = f(min_rx, ry) {
                return Some(hit);
            }
        }
        let next = ry.saturating_add(1);
        if next == ry {
            break;
        }
        ry = next;
    }
    None
}
