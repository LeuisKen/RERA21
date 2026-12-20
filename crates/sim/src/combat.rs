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
    /// Radius in 1/256 cells, including the one-cell margin.
    pub rad_radius_256: u16,
}

/// Preserve fractional spread in the native distance scale. A zero spread
/// disables the site even for weapons with a nonzero epicenter strength.
pub fn rad_site_radius_256(spread_256: u16) -> u16 {
    if spread_256 == 0 {
        0
    } else {
        spread_256.saturating_add(256)
    }
}

#[cfg(test)]
mod rad_site_radius_tests {
    use super::rad_site_radius_256;
    #[test]
    fn fractional_spreads_keep_their_fraction() {
        assert_eq!(rad_site_radius_256(0), 0);
        assert_eq!(rad_site_radius_256(77), 333);
        assert_eq!(rad_site_radius_256(384), 640);
        assert_eq!(rad_site_radius_256(256), 512);
        assert_eq!(rad_site_radius_256(8 * 256), 9 * 256);
        assert_eq!(rad_site_radius_256(u16::MAX), u16::MAX);
    }
}
