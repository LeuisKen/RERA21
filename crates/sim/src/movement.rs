//! Shared movement primitives: facing arcs, reusable path-search scratch,
//! and integer inertia helpers (carry-over leptons, not fixed point deltas).
//! Battle locomotor modes live in `battle::motion::loco`; this module stays free of
//! battle state so path / facing helpers can be reused from routes and tests.

pub mod facing;
pub mod search;

pub use facing::Facing;
pub use search::{PathResult, PathSearch, SearchNode, SearchScratch};

/// Cardinal edge cost (×1000 integer scale of a tile edge).
pub const COST_ORTH: u32 = 1000;
/// Diagonal edge cost (≈1000·√2).
pub const COST_DIAG: u32 = 1414;
/// √2−1 scaled by 1000 for octile heuristic (`max·1000 + min·414`).
pub const OCTILE_DIAG_EXTRA: u32 = 414;

/// Leptons for an orthogonal cell step (matches battle motion).
pub const ORTHO_LEPTONS: u32 = 256;
/// Leptons for a diagonal cell step (≈ √2 × 256).
pub const DIAG_LEPTONS: u32 = 362;

/// Cell step lepton cost.
#[inline]
pub fn cell_leptons(diagonal: bool) -> u32 {
    if diagonal {
        DIAG_LEPTONS
    } else {
        ORTHO_LEPTONS
    }
}

/// Apply carry-over inertia for one committed cell.
///
/// `speed` is the current lepton budget this tick (pace after accel / tile stretch).
/// When `carry > 0`, that leftover replaces pace for this step (Drive/Hover surplus).
/// Returns `(ticks, next_carry)` where ticks is `ceil(cost / budget)` clamped to u16,
/// and next_carry is surplus leptons when budget exceeds the cell cost.
///
/// Zero budget → `(0, 0)` (caller keeps legacy period). Never invents a fixed Δpace.
pub fn inertia_cell_ticks(speed: u16, carry: u16, diagonal: bool) -> (u16, u16) {
    let cost = cell_leptons(diagonal);
    let budget = if carry > 0 {
        u32::from(carry)
    } else {
        u32::from(speed)
    };
    if budget == 0 {
        return (0, 0);
    }
    if budget >= cost {
        let next = budget.saturating_sub(cost);
        return (1, next.min(u32::from(u16::MAX)) as u16);
    }
    // ceil(cost / budget)
    let ticks = cost.div_ceil(budget);
    (ticks.min(u32::from(u16::MAX)) as u16, 0)
}

/// Tile-speed stretch of a stride: `ceil(ticks * 1000 / permille)`.
/// Zero or full (1000) permille leaves ticks unchanged (zero-rate uses last-tile fallback upstream).
#[inline]
pub fn stretch_ticks(ticks: u16, permille: u16) -> u16 {
    if ticks == 0 || permille == 0 || permille == 1000 {
        return ticks;
    }
    let stretched =
        (u32::from(ticks).saturating_mul(1000) + u32::from(permille) - 1) / u32::from(permille);
    stretched.min(u32::from(u16::MAX)) as u16
}

/// Octile heuristic between cell indices on a row-major grid of width `w`.
#[inline]
pub fn octile_h(from: u32, to: u32, w: u32) -> u32 {
    if w == 0 {
        return 0;
    }
    let fx = from % w;
    let fy = from / w;
    let tx = to % w;
    let ty = to / w;
    let dx = fx.abs_diff(tx);
    let dy = fy.abs_diff(ty);
    let (max, min) = if dx >= dy { (dx, dy) } else { (dy, dx) };
    max.saturating_mul(COST_ORTH)
        .saturating_add(min.saturating_mul(OCTILE_DIAG_EXTRA))
}

/// Edge cost between two neighbour cells (orth 1000 / diag 1414).
#[inline]
pub fn neighbour_edge(from: u32, to: u32, w: u32) -> u32 {
    if w == 0 {
        return COST_ORTH;
    }
    let fx = from % w;
    let fy = from / w;
    let tx = to % w;
    let ty = to / w;
    let dx = fx.abs_diff(tx);
    let dy = fy.abs_diff(ty);
    if dx != 0 && dy != 0 {
        COST_DIAG
    } else {
        COST_ORTH
    }
}

/// Push the 8-neighbour cell ids of `cell` on a `w×h` row-major grid into `out`.
pub fn expand8(cell: u32, w: u32, h: u32, out: &mut alloc::vec::Vec<u32>) {
    if w == 0 || h == 0 {
        return;
    }
    let x = (cell % w) as i32;
    let y = (cell / w) as i32;
    let wi = w as i32;
    let hi = h as i32;
    for (dx, dy) in [
        (0, -1),
        (1, 0),
        (0, 1),
        (-1, 0),
        (1, -1),
        (1, 1),
        (-1, 1),
        (-1, -1),
    ] {
        let nx = x + dx;
        let ny = y + dy;
        if nx < 0 || ny < 0 || nx >= wi || ny >= hi {
            continue;
        }
        out.push((ny as u32).saturating_mul(w).saturating_add(nx as u32));
    }
}

/// Push the 4-neighbour (NESW) cell ids of `cell` into `out`.
pub fn expand4(cell: u32, w: u32, h: u32, out: &mut alloc::vec::Vec<u32>) {
    if w == 0 || h == 0 {
        return;
    }
    let x = (cell % w) as i32;
    let y = (cell / w) as i32;
    let wi = w as i32;
    let hi = h as i32;
    for (dx, dy) in [(0, -1), (1, 0), (0, 1), (-1, 0)] {
        let nx = x + dx;
        let ny = y + dy;
        if nx < 0 || ny < 0 || nx >= wi || ny >= hi {
            continue;
        }
        out.push((ny as u32).saturating_mul(w).saturating_add(nx as u32));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inertia_cell_ticks_uses_carry_not_fixed_delta() {
        // Fast pace exceeds ortho cost → 1 tick + surplus carry.
        let (t, c) = inertia_cell_ticks(400, 0, false);
        assert_eq!(t, 1);
        assert_eq!(c, 144);
        // Carry replaces pace for the next cell.
        let (t2, c2) = inertia_cell_ticks(10, 144, false);
        assert_eq!(t2, 2); // ceil(256/144)=2
        assert_eq!(c2, 0);
        // Zero budget stays zero (legacy period path).
        assert_eq!(inertia_cell_ticks(0, 0, false), (0, 0));
    }

    #[test]
    fn stretch_ticks_zero_and_full_permille() {
        assert_eq!(stretch_ticks(9, 0), 9);
        assert_eq!(stretch_ticks(9, 1000), 9);
        assert_eq!(stretch_ticks(9, 500), 18);
    }
}
