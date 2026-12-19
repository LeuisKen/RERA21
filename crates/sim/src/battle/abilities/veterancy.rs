//! Veterancy ranks, XP, promotion effects, and combat multipliers.
//! Mirrors baseline `VeteranTrait` / `VeteranAbility` / `VeteranLevel` without
//! script objects: packed bits, Q16 multipliers, deterministic promotion.

use super::AbilityBits;

/// Rank ladder: None → Veteran → Elite (cap usually 2).
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum VeteranLevel {
    #[default]
    None = 0,
    Veteran = 1,
    Elite = 2,
}

impl VeteranLevel {
    #[inline]
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Veteran,
            2..=u8::MAX => Self::Elite,
            _ => Self::None,
        }
    }

    #[inline]
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Battle-wide veteran multipliers (Q16; 1.0 = [`Q16`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VeteranRules {
    /// Cost × ratio + 1 → promotion threshold.
    pub ratio_q16: i64,
    pub combat_q16: i64,
    pub speed_q16: i64,
    pub sight_q16: i64,
    pub armor_q16: i64,
    pub rof_q16: i64,
    /// Max rank (usually 2 = Elite).
    pub cap: u8,
}

/// Q16 one.
pub const Q16: i64 = 1 << 16;

impl Default for VeteranRules {
    fn default() -> Self {
        Self {
            ratio_q16: 3 * Q16,
            combat_q16: Q16,
            speed_q16: Q16,
            sight_q16: Q16,
            armor_q16: Q16,
            rof_q16: Q16,
            cap: 2,
        }
    }
}

/// Per-unit veterancy runtime.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VeteranState {
    pub level: VeteranLevel,
    /// Banked XP toward the next promotion threshold.
    pub xp: u32,
    /// Threshold = cost × ratio_q16 / Q16 + 1 (cached at bind).
    pub thresh: u32,
    /// Unit purchase / type cost used for XP awards and thresholds.
    pub cost: u32,
    /// False blocks organic / crate XP; scenario ranks still apply.
    pub trainable: bool,
    /// Type veteran ability bits (rank ≥ Veteran).
    pub veteran_bits: u16,
    /// Type elite ability bits (rank ≥ Elite); usually supersets veteran.
    pub elite_bits: u16,
    /// Applied passive bits after the last promotion (SELF_HEAL, CLOAK, …).
    pub granted: u16,
}

impl VeteranState {
    /// Bind cost / trainable / ability tables and refresh the threshold.
    pub fn bind(
        &mut self,
        cost: u32,
        trainable: bool,
        veteran_bits: u16,
        elite_bits: u16,
        rules: &VeteranRules,
    ) {
        self.cost = cost;
        self.trainable = trainable;
        self.veteran_bits = veteran_bits;
        self.elite_bits = elite_bits;
        self.thresh = promotion_thresh(cost, rules.ratio_q16);
    }

    #[inline]
    pub fn is_elite(self) -> bool {
        self.level == VeteranLevel::Elite
    }

    #[inline]
    pub fn is_max(self, rules: &VeteranRules) -> bool {
        self.level.as_u8() >= rules.cap.min(VeteranLevel::Elite.as_u8())
    }

    /// Whether organic kill XP may accumulate.
    pub fn can_gain(self, rules: &VeteranRules) -> bool {
        self.trainable && !self.is_max(rules) && self.level < VeteranLevel::Elite
    }

    /// Active ability bit mask for the current rank.
    pub fn active_bits(self) -> u16 {
        match self.level {
            VeteranLevel::None => 0,
            VeteranLevel::Veteran => self.veteran_bits,
            VeteranLevel::Elite => self.elite_bits,
        }
    }

    /// Whether the current rank grants `bit`.
    pub fn has_ability(self, bit: u16) -> bool {
        self.active_bits() & bit != 0
    }

    /// Multiplier for a numeric veteran ability (FASTER / STRONGER / …).
    pub fn multiplier(self, bit: u16, rules: &VeteranRules) -> i64 {
        if !self.has_ability(bit) {
            return Q16;
        }
        match bit {
            AbilityBits::FASTER => rules.speed_q16,
            AbilityBits::STRONGER => rules.armor_q16,
            AbilityBits::FIREPOWER => rules.combat_q16,
            AbilityBits::ROF => rules.rof_q16,
            AbilityBits::SIGHT => rules.sight_q16,
            _ => Q16,
        }
    }

    /// Experience rank including banked XP (garrison / limbo preview).
    pub fn experience_rank(self, rules: &VeteranRules) -> VeteranLevel {
        if self.thresh == 0 || self.xp < self.thresh {
            return self.level;
        }
        let gained = self.xp / self.thresh;
        let next = u32::from(self.level.as_u8()).saturating_add(gained);
        let cap = u32::from(rules.cap.min(VeteranLevel::Elite.as_u8()));
        VeteranLevel::from_u8(next.min(cap) as u8)
    }
}

/// Promotion threshold: `floor(cost × ratio) + 1`.
pub fn promotion_thresh(cost: u32, ratio_q16: i64) -> u32 {
    if cost == 0 {
        return 1;
    }
    let scaled = (i64::from(cost).saturating_mul(ratio_q16)) / Q16;
    let base = if scaled < 0 {
        0u32
    } else if scaled > i64::from(u32::MAX - 1) {
        u32::MAX - 1
    } else {
        scaled as u32
    };
    base.saturating_add(1)
}

/// XP awarded for destroying a target of `cost` at `target_level`.
pub fn kill_xp(cost: u32, target_level: VeteranLevel) -> u32 {
    cost.saturating_mul(u32::from(target_level.as_u8()).saturating_add(1))
}

/// Apply XP; returns how many ranks were gained (0 if none / blocked).
pub fn gain_xp(state: &mut VeteranState, amount: u32, rules: &VeteranRules) -> u8 {
    if amount == 0 || !state.can_gain(rules) {
        return 0;
    }
    state.xp = state.xp.saturating_add(amount);
    promote_from_bank(state, rules)
}

/// Scenario / map relative XP (ignores trainable gate).
pub fn gain_xp_unchecked(state: &mut VeteranState, amount: u32, rules: &VeteranRules) -> u8 {
    if amount == 0 || state.is_max(rules) {
        return 0;
    }
    state.xp = state.xp.saturating_add(amount);
    promote_from_bank(state, rules)
}

/// Promote by `steps` ranks (crate / script). Returns actual ranks gained.
pub fn promote(state: &mut VeteranState, steps: u8, rules: &VeteranRules) -> u8 {
    if steps == 0 || !state.can_gain(rules) {
        return 0;
    }
    let cap = rules.cap.min(VeteranLevel::Elite.as_u8());
    let before = state.level.as_u8();
    let next = before.saturating_add(steps).min(cap);
    let gained = next.saturating_sub(before);
    if gained == 0 {
        return 0;
    }
    state.level = VeteranLevel::from_u8(next);
    gained
}

/// Set an absolute rank (transfer / scenario). Does not spend XP.
pub fn set_level(state: &mut VeteranState, level: VeteranLevel, rules: &VeteranRules) {
    let cap = rules.cap.min(VeteranLevel::Elite.as_u8());
    state.level = VeteranLevel::from_u8(level.as_u8().min(cap));
}

fn promote_from_bank(state: &mut VeteranState, rules: &VeteranRules) -> u8 {
    if state.thresh == 0 {
        return 0;
    }
    let next = state.experience_rank(rules);
    let gained = next.as_u8().saturating_sub(state.level.as_u8());
    if gained == 0 {
        return 0;
    }
    state.xp = state
        .xp
        .saturating_sub(u32::from(gained).saturating_mul(state.thresh));
    state.level = next;
    gained
}

/// Bits newly granted by promotion that need side effects (SELF_HEAL / CLOAK / …).
pub fn fresh_passive_bits(state: &VeteranState) -> u16 {
    let want = state.active_bits()
        & (AbilityBits::SELF_HEAL
            | AbilityBits::CLOAK
            | AbilityBits::EXPLODES
            | AbilityBits::RADAR_INVISIBLE
            | AbilityBits::SENSORS
            | AbilityBits::FEARLESS
            | AbilityBits::C4
            | AbilityBits::GUARD_AREA
            | AbilityBits::CRUSHER);
    want & !state.granted
}

/// Mark passive bits as applied after side effects run.
pub fn mark_granted(state: &mut VeteranState, bits: u16) {
    state.granted |= bits;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_xp_scales_with_target_rank() {
        assert_eq!(kill_xp(100, VeteranLevel::None), 100);
        assert_eq!(kill_xp(100, VeteranLevel::Veteran), 200);
        assert_eq!(kill_xp(100, VeteranLevel::Elite), 300);
    }

    #[test]
    fn promotion_consumes_threshold_batches() {
        let rules = VeteranRules::default();
        let mut s = VeteranState::default();
        s.bind(100, true, AbilityBits::FASTER, AbilityBits::FASTER | AbilityBits::SELF_HEAL, &rules);
        // thresh = 100*3+1 = 301
        assert_eq!(s.thresh, 301);
        assert_eq!(gain_xp(&mut s, 301, &rules), 1);
        assert_eq!(s.level, VeteranLevel::Veteran);
        assert_eq!(s.xp, 0);
        assert!(s.has_ability(AbilityBits::FASTER));
        assert!(!s.has_ability(AbilityBits::SELF_HEAL));
        assert_eq!(gain_xp(&mut s, 301, &rules), 1);
        assert_eq!(s.level, VeteranLevel::Elite);
        assert!(s.has_ability(AbilityBits::SELF_HEAL));
    }
}
