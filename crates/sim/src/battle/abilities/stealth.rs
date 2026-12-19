//! Cloak, disguise, and condition health bands (残员).
//! Baseline: `CloakableTrait`, `DisguiseTrait`, `HealthTrait.level`.
//!
//! Detection *pierce* (sensor cell counts, disguise sets) lives in
//! [`crate::battle::detection`]; this module owns cloak / disguise *state*
//! and the pure visibility predicates consumers share.

/// Condition band from HP percent vs yellow / red thresholds.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum HealthBand {
    #[default]
    Green = 0,
    Yellow = 1,
    /// ConditionRed — crippled / 残员 band used by garrison abandon & engineer AI.
    Red = 2,
}

impl HealthBand {
    /// `hp_percent` is 0..=100 scaled hit-point percent.
    /// Thresholds are millipercent of full (500 = 50%).
    pub fn from_percent(hp_percent: u16, yellow_1000: u16, red_1000: u16) -> Self {
        // Baseline: health > 100*yellow → Green; else > 100*red → Yellow; else Red.
        // With millipercent: green if percent*10 > yellow_1000.
        let p = u32::from(hp_percent).saturating_mul(10);
        if p > u32::from(yellow_1000) {
            Self::Green
        } else if p > u32::from(red_1000) {
            Self::Yellow
        } else {
            Self::Red
        }
    }

    #[inline]
    pub fn is_crippled(self) -> bool {
        self == Self::Red
    }
}

/// Cloak runtime for cloakable / veteran-CLOAK units.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CloakState {
    pub enabled: bool,
    pub active: bool,
    /// Ticks until auto-cloak may engage.
    pub cooldown: u16,
    /// Decloak → recloak delay (from General.CloakDelay minutes × 900).
    pub delay_ticks: u16,
    /// Submerged vehicles may cloak only while underwater (naval dive gate).
    pub needs_submerge: bool,
}

impl CloakState {
    pub fn bind(&mut self, cloakable: bool, delay_ticks: u16, needs_submerge: bool) {
        self.enabled = cloakable;
        self.delay_ticks = delay_ticks;
        self.needs_submerge = needs_submerge;
        if !cloakable {
            self.active = false;
            self.cooldown = 0;
        } else if self.cooldown == 0 && !self.active {
            self.reset_cooldown();
        }
    }

    pub fn reset_cooldown(&mut self) {
        self.cooldown = self.delay_ticks;
    }

    pub fn uncloak(&mut self) -> bool {
        let was = self.active;
        self.reset_cooldown();
        self.active = false;
        was
    }

    /// Tick once. Returns true when cloak just engaged.
    /// Delay 0 means immediate cloak when eligible (still respects may_cloak).
    /// Baseline `CloakableTrait`: decrement first, then engage on the same step
    /// cooldown reaches 0 (delay=3 → three waits, engage on the third).
    pub fn tick(&mut self, may_cloak: bool) -> bool {
        if !self.enabled {
            return false;
        }
        if self.cooldown > 0 {
            self.cooldown = self.cooldown.saturating_sub(1);
        }
        if self.cooldown > 0 || self.active || !may_cloak {
            return false;
        }
        self.active = true;
        true
    }
}

/// Disguise kind: infantry perma / mirage terrain / none.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum DisguiseKind {
    #[default]
    None = 0,
    /// Looks like another infantry type (spy / perma).
    Infantry = 1,
    /// Mirage terrain tree/bush while still.
    Terrain = 2,
}

/// Disguise runtime.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisguiseState {
    pub can_disguise: bool,
    pub when_still: bool,
    pub perma: bool,
    pub active: bool,
    pub kind: DisguiseKind,
    /// Packed disguise type index (match resolves name → index). 0 = unset.
    pub as_type: u16,
    /// House side used for default infantry disguise (0=GDI, 1=Nod, 4=Third).
    pub house_side: u8,
    /// Blink / reveal cooldown (InfantryBlinkDisguiseTime ticks).
    pub cooldown: u16,
    pub blink_ticks: u16,
}

impl DisguiseState {
    pub fn bind(
        &mut self,
        can_disguise: bool,
        when_still: bool,
        perma: bool,
        blink_ticks: u16,
        house_side: u8,
    ) {
        self.can_disguise = can_disguise;
        self.when_still = when_still;
        self.perma = perma;
        self.blink_ticks = blink_ticks;
        self.house_side = house_side;
        if !can_disguise {
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        self.active = false;
        self.kind = DisguiseKind::None;
        self.as_type = 0;
        self.cooldown = 0;
    }

    pub fn is_disguised(self) -> bool {
        self.active
    }

    pub fn has_terrain(self) -> bool {
        self.active && self.kind == DisguiseKind::Terrain
    }

    /// Reveal and start blink cooldown. Returns true if was active.
    pub fn reveal(&mut self) -> bool {
        let was = self.active;
        self.cooldown = self.blink_ticks;
        self.active = false;
        // Keep `as_type` / kind for perma re-apply; mirage clears type.
        if self.kind == DisguiseKind::Terrain {
            self.kind = DisguiseKind::None;
            self.as_type = 0;
        }
        was
    }

    /// Apply an infantry disguise (spy / perma default).
    pub fn disguise_infantry(&mut self, type_index: u16) {
        self.as_type = type_index;
        self.kind = DisguiseKind::Infantry;
        self.active = true;
        self.cooldown = 0;
    }

    /// Apply a mirage terrain disguise.
    pub fn disguise_terrain(&mut self, type_index: u16) {
        self.as_type = type_index;
        self.kind = DisguiseKind::Terrain;
        self.active = true;
        self.cooldown = 0;
    }

    /// Spawn hook: perma infantry gets default house disguise when type known.
    pub fn on_spawn(&mut self, default_type: u16) {
        if !self.can_disguise || !self.perma || self.as_type != 0 || default_type == 0 {
            return;
        }
        self.disguise_infantry(default_type);
    }

    /// Tick: moving / firing reveals; idle + when_still recloaks as mirage.
    /// `mirage_type` is a pre-rolled terrain type index (0 = skip engage).
    pub fn tick(&mut self, idle: bool, just_fired: bool, mirage_type: u16) -> DisguisePulse {
        if !self.can_disguise || self.perma {
            return DisguisePulse::None;
        }
        if just_fired || !idle {
            return if self.reveal() {
                DisguisePulse::Revealed
            } else {
                DisguisePulse::None
            };
        }
        if self.cooldown > 0 {
            self.cooldown = self.cooldown.saturating_sub(1);
            return DisguisePulse::None;
        }
        if !self.active && self.when_still && mirage_type != 0 {
            self.disguise_terrain(mirage_type);
            return DisguisePulse::Engaged;
        }
        DisguisePulse::None
    }
}

/// Disguise change observed this tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisguisePulse {
    None,
    Engaged,
    Revealed,
}

/// Sensor / detect-disguise probe result.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DetectProfile {
    pub sensors: bool,
    pub sensor_range: u16,
    pub detect_disguise: bool,
    pub detect_disguise_range: u16,
    pub radar_invisible: bool,
}

impl DetectProfile {
    pub fn can_see_cloak(self, chebyshev: u16) -> bool {
        self.sensors && (self.sensor_range == 0 || chebyshev <= self.sensor_range)
    }

    pub fn can_see_disguise(self, chebyshev: u16) -> bool {
        self.detect_disguise
            && (self.detect_disguise_range == 0 || chebyshev <= self.detect_disguise_range)
    }

    pub fn has_any_probe(self) -> bool {
        (self.sensors && self.sensor_range > 0)
            || (self.detect_disguise && self.detect_disguise_range > 0)
    }
}

/// Sprite / targeting visibility for a cloaked unit as seen by one viewer.
/// Allies and observers always pierce; otherwise `sensor_hit` must be true.
#[inline]
pub fn cloak_visible_to(cloaked: bool, allied_or_observer: bool, sensor_hit: bool) -> bool {
    !cloaked || allied_or_observer || sensor_hit
}

/// Match / targeting gate for disguise (terrain mirage still occupies the cell).
#[inline]
pub fn disguise_visible_to(disguised: bool, allied_or_observer: bool, detected: bool) -> bool {
    !disguised || allied_or_observer || detected
}

/// Combined combat-visibility predicate (shroud already passed).
#[inline]
pub fn stealth_combat_visible(
    cloaked: bool,
    cloak_detected: bool,
    disguised: bool,
    disguise_detected: bool,
) -> bool {
    cloak_visible_to(cloaked, false, cloak_detected)
        && disguise_visible_to(disguised, false, disguise_detected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_band_crippled_at_red() {
        // yellow 50%, red 25%
        assert_eq!(HealthBand::from_percent(100, 500, 250), HealthBand::Green);
        assert_eq!(HealthBand::from_percent(40, 500, 250), HealthBand::Yellow);
        assert_eq!(HealthBand::from_percent(20, 500, 250), HealthBand::Red);
        assert!(HealthBand::from_percent(10, 500, 250).is_crippled());
    }

    #[test]
    fn cloak_engages_after_cooldown() {
        let mut c = CloakState::default();
        c.bind(true, 3, false);
        assert_eq!(c.cooldown, 3);
        // Same-tick engage when countdown hits 0 (baseline decrement-then-check).
        assert!(!c.tick(true));
        assert_eq!(c.cooldown, 2);
        assert!(!c.active);
        assert!(!c.tick(true));
        assert_eq!(c.cooldown, 1);
        assert!(!c.active);
        assert!(c.tick(true));
        assert_eq!(c.cooldown, 0);
        assert!(c.active);
        assert!(!c.tick(true), "already cloaked stays quiet");
        assert!(c.uncloak());
        assert!(!c.active);
        assert_eq!(c.cooldown, 3);
    }

    #[test]
    fn delay_zero_cloaks_immediately_when_eligible() {
        let mut c = CloakState::default();
        c.bind(true, 0, false);
        assert!(c.tick(true));
        assert!(c.active);
        assert!(!cloak_visible_to(true, false, false));
        assert!(cloak_visible_to(true, true, false));
        assert!(cloak_visible_to(true, false, true));
    }

    #[test]
    fn mirage_reveals_on_move_and_recloaks_when_still() {
        let mut d = DisguiseState::default();
        d.bind(true, true, false, 2, 0);
        assert_eq!(d.tick(true, false, 7), DisguisePulse::Engaged);
        assert!(d.has_terrain());
        assert_eq!(d.tick(false, false, 0), DisguisePulse::Revealed);
        assert!(!d.active);
        assert_eq!(d.tick(true, false, 7), DisguisePulse::None); // blink cooldown
        assert_eq!(d.tick(true, false, 7), DisguisePulse::None);
        assert_eq!(d.tick(true, false, 7), DisguisePulse::Engaged);
        assert!(stealth_combat_visible(false, false, true, false) == false);
        assert!(stealth_combat_visible(false, false, true, true));
    }

    #[test]
    fn detect_profile_range_gates() {
        let p = DetectProfile {
            sensors: true,
            sensor_range: 3,
            detect_disguise: true,
            detect_disguise_range: 2,
            radar_invisible: false,
        };
        assert!(p.can_see_cloak(3));
        assert!(!p.can_see_cloak(4));
        assert!(p.can_see_disguise(2));
        assert!(!p.can_see_disguise(3));
        assert!(p.has_any_probe());
    }
}
