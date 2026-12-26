//! Pure combat helpers shared by battle and match layers.
//!
//! Hit-point bands, sourced vs unsourced damage events, projected damage, and
//! impact overlays (wall / shrapnel / scatter) live here. Weapon selection, aim,
//! ballistics travel, and detonation stay on [`crate::battle`].

pub mod debris;
pub mod health;

pub use health::{DamageSource, Health, HealthChange, HealthLevel, HealthState, PROJECTED_FLOOR};

/// Detonation-zone collision class (aligned with baseline CollisionType ordinals).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ImpactCollision {
    #[default]
    None = 0,
    Ground = 1,
    Wall = 2,
    Cliff = 3,
    OnBridge = 4,
    UnderBridge = 5,
    Shore = 6,
}

/// Wall / scatter / shrapnel / inaccurate / radiation overlay for one weapon slot.
/// Bound via [`crate::battle::Battle::configure_impact`] beside ballistics.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ImpactProfile {
    /// Homing / arc path clips on the first living wall cell.
    pub subject_to_walls: bool,
    /// Warhead may damage walls and bridges at the impact cell.
    pub wall: bool,
    /// Instantly clear wall HP (WallAbsoluteDestroyer).
    pub wall_absolute: bool,
    /// Damage wood-armor walls without a full `wall` flag.
    pub wood: bool,
    /// Offset the aimed cell by a deterministic scatter before travel.
    pub inaccurate: bool,
    /// Max Chebyshev×256 scatter when [`Self::inaccurate`].
    pub scatter_256: u16,
    /// Maximum radial scatter at nominal range, in 1/256 cells.
    pub flak_scatter_256: u32,
    /// Child split count after detonation (`0` = none).
    pub shrapnel_count: u8,
    pub shrapnel_damage: i32,
    /// Search radius (256-fixed cells) for split retargets.
    pub shrapnel_range_256: u16,
    pub shrapnel_speed_256: u16,
    /// Target layer mask for splits (`0` at bind → all layers).
    pub shrapnel_targets: u8,
    /// Weapon `RadLevel` epicenter strength (`0` = no site on hit).
    pub rad_level: u16,
    /// Radius in 1/256 cells, measured from the center of the source cell.
    pub rad_radius_256: u16,
}

/// Radiation reaches the outer edge of the last whole cell. Zero spread
/// still irradiates the impact cell itself.
pub fn rad_site_radius_256(spread_256: u16) -> u16 {
    (spread_256 / 256) * 256 + 128
}

#[cfg(test)]
mod rad_site_radius_tests {
    use super::rad_site_radius_256;
    #[test]
    fn radius_reaches_the_outer_edge_of_the_last_whole_cell() {
        for (spread, radius) in [
            (0, 128),
            (77, 128),
            (384, 384),
            (256, 384),
            (8 * 256, 8 * 256 + 128),
            (u16::MAX, 255 * 256 + 128),
        ] {
            assert_eq!(rad_site_radius_256(spread), radius);
        }
    }
}
