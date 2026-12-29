//! Shared garrison exit geometry for normal unload and cancelled ingress.
//!
//! Choose the threshold once, before releasing any passengers.

use super::super::ground_path::MoverFacts;
use super::super::{Battle, KIND_BASE, MOBILITY_LAND};

/// Anchor for cancelled ingress, independent of any temporary traffic.
pub(super) fn preferred_door(
    battle: &Battle,
    bx: i32,
    by: i32,
    w: i32,
    h: i32,
    mode: u8,
) -> Option<(i32, i32)> {
    each_ring_cell(bx, by, w, h, |x, y| {
        let cell = battle.cell_index(x, y)?;
        if !battle.terrain_passable_at(cell, mode) {
            return None;
        }
        let mark = battle.layer_mark(cell, mode);
        if mark != 0
            && battle
                .units
                .get(mark as usize - 1)
                .is_some_and(|u| u.kind == KIND_BASE && u.hp > 0)
        {
            return None;
        }
        Some((x, y))
    })
}

/// The first walker chooses a threshold for the whole party. A friendly
/// infantry group can share it when a walking position is still available.
pub(super) fn first_free_ring(
    battle: &Battle,
    bx: i32,
    by: i32,
    w: i32,
    h: i32,
    mover: &MoverFacts,
) -> Option<(i32, i32)> {
    // From the south corner try the two near walls, then both far walls.
    let east = bx.saturating_add(w);
    let south = by.saturating_add(h);
    let west = bx.saturating_sub(1);
    let north = by.saturating_sub(1);
    (north..=south)
        .rev()
        .map(|y| (east, y))
        .chain((west..east).rev().map(|x| (x, south)))
        .chain((bx..east).map(|x| (x, north)))
        .chain((by..south).map(|y| (west, y)))
        .find(|&(x, y)| {
            battle.cell_playable(x, y)
                && battle.field_wall(x, y).is_none()
                && battle
                    .cell_index(x, y)
                    .is_some_and(|cell| battle.ground_cell_ok_at(cell, false, mover))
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
pub(super) fn shelter_door(
    battle: &Battle,
    bx: i32,
    by: i32,
    w: i32,
    h: i32,
) -> Option<(i32, i32)> {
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
        if on_ring(rx, max_ry)
            && let Some(hit) = f(rx, max_ry)
        {
            return Some(hit);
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
            if on_ring(max_rx, ry)
                && let Some(hit) = f(max_rx, ry)
            {
                return Some(hit);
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
        if on_ring(rx, min_ry)
            && let Some(hit) = f(rx, min_ry)
        {
            return Some(hit);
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
        if on_ring(min_rx, ry)
            && let Some(hit) = f(min_rx, ry)
        {
            return Some(hit);
        }
        let next = ry.saturating_add(1);
        if next == ry {
            break;
        }
        ry = next;
    }
    None
}
