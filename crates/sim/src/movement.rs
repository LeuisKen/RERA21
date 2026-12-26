//! Shared movement primitives: facing arcs and integer inertia helpers
//! (carry-over leptons, not fixed point deltas).
//! Battle locomotor modes live in `battle::motion::loco`; this module stays free of
//! battle state so path / facing helpers can be reused from routes and tests.

pub mod facing;

pub use facing::Facing;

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
