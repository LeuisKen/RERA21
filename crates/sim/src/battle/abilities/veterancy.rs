//! Veterancy ranks, XP, promotion effects, and combat multipliers.
//! Rank progress is accumulated with integer arithmetic and rounded once
//! per award, independently of the host's floating-point environment.

use super::ability_bits;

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

/// Decimal rule multiplier. Apply the scale only after multiplication so
/// exact integer boundaries survive parsing, including short reload timers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VeteranRate(i64);

impl VeteranRate {
    pub const SCALE: i64 = 1_000_000_000;
    pub const ONE: Self = Self(Self::SCALE);

    pub const fn from_parts(parts: i64) -> Self {
        Self(parts)
    }

    pub const fn parts(self) -> i64 {
        self.0
    }

    /// Q16 is a projection for observers, never an intermediate combat value.
    pub fn q16(self) -> i64 {
        (i128::from(self.0) * i128::from(Q16) / i128::from(Self::SCALE)) as i64
    }

    #[inline]
    pub fn apply(self, value: i32) -> i32 {
        if self == Self::ONE {
            return value;
        }
        let scaled = i64::from(value).saturating_mul(self.0) / Self::SCALE;
        scaled.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }

    #[inline]
    pub fn apply_u16(self, value: u16) -> u16 {
        if self == Self::ONE {
            return value;
        }
        self.apply(i32::from(value)).clamp(0, i32::from(u16::MAX)) as u16
    }

    /// A positive incoming hit retains a one-point minimum after armor.
    #[inline]
    pub fn absorb(self, damage: i32) -> i32 {
        if damage <= 0 {
            return 0;
        }
        if self == Self::ONE {
            return damage;
        }
        if self.0 <= 0 {
            return 1;
        }
        let scaled = i64::from(damage) * Self::SCALE / self.0;
        scaled.clamp(1, i64::from(i32::MAX)) as i32
    }
}

/// Battle-wide veteran multipliers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VeteranRules {
    /// Victim value needed for one full rank, relative to the recipient cost.
    pub ratio: VeteranRate,
    pub combat: VeteranRate,
    pub speed: VeteranRate,
    pub sight: VeteranRate,
    pub armor: VeteranRate,
    pub rof: VeteranRate,
    /// Max rank (usually 2 = Elite).
    pub cap: u8,
}

/// Q16 one.
pub const Q16: i64 = 1 << 16;

impl Default for VeteranRules {
    fn default() -> Self {
        Self {
            ratio: VeteranRate(3 * VeteranRate::SCALE),
            combat: VeteranRate::ONE,
            speed: VeteranRate::ONE,
            sight: VeteranRate::ONE,
            armor: VeteranRate::ONE,
            rof: VeteranRate::ONE,
            cap: 2,
        }
    }
}

/// Per-unit veterancy runtime.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VeteranState {
    pub level: VeteranLevel,
    /// Normalized progress, including the earned ranks. The cost can
    /// change when deploying, while the fraction of a rank must survive.
    progress: i64,
    /// An explicit placement or reinforcement rank overrides country bonuses
    /// even when a later roster refresh re-applies the type profile.
    pub(super) authored: bool,
    /// Whole-credit projections for observers, never used as the rank clock.
    pub xp: u32,
    pub thresh: u32,
    pub(super) announced: VeteranLevel,
    pub(super) elite_at: Option<u32>,
    /// Unit purchase / type cost used for XP awards and thresholds.
    pub cost: u32,
    /// False blocks organic / crate XP; scenario ranks still apply.
    pub trainable: bool,
    /// Type veteran ability bits (rank ≥ Veteran).
    pub veteran_bits: u16,
    /// Additional abilities at elite rank. Veteran effects remain active.
    pub elite_bits: u16,
    /// Applied passive bits after the last promotion (SELF_HEAL, CLOAK, …).
    pub granted: u16,
}

impl VeteranState {
    /// A placed rank suppresses country bonuses on subsequent rebinds.
    /// Keep the full signed rank clock, including fractions lost in the UI.
    pub(in crate::battle) fn stamp(&self, state: &mut crate::battle::SyncStamp) {
        state.word(
            u32::from(self.level.as_u8())
                | (u32::from(self.authored) << 2)
                | (u32::from(self.progress != 0) << 3)
                | (u32::from(self.granted) << 16),
        );
        if self.progress != 0 {
            state.wide(self.progress as u64);
        }
    }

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
        self.granted = 0;
        self.thresh = promotion_thresh(cost, rules.ratio);
        self.xp = self.banked_credits();
    }

    #[inline]
    pub fn is_elite(&self) -> bool {
        self.level == VeteranLevel::Elite
    }

    #[inline]
    pub fn is_max(&self, rules: &VeteranRules) -> bool {
        self.level.as_u8() >= rules.cap.min(VeteranLevel::Elite.as_u8())
    }

    /// Whether organic kill XP may accumulate.
    pub fn can_gain(&self, rules: &VeteranRules) -> bool {
        self.trainable && !self.is_max(rules) && self.level < VeteranLevel::Elite
    }

    /// Active ability bit mask for the current rank.
    pub fn active_bits(&self) -> u16 {
        match self.level {
            VeteranLevel::None => 0,
            VeteranLevel::Veteran => self.veteran_bits,
            VeteranLevel::Elite => self.veteran_bits | self.elite_bits,
        }
    }

    /// Whether the current rank grants `bit`.
    pub fn has_ability(&self, bit: u16) -> bool {
        self.active_bits() & bit != 0
    }

    /// Multiplier for a numeric veteran ability (FASTER / STRONGER / …).
    pub fn multiplier(&self, bit: u16, rules: &VeteranRules) -> VeteranRate {
        if !self.has_ability(bit) {
            return VeteranRate::ONE;
        }
        match bit {
            ability_bits::FASTER => rules.speed,
            ability_bits::STRONGER => rules.armor,
            ability_bits::FIREPOWER => rules.combat,
            ability_bits::ROF => rules.rof,
            ability_bits::SIGHT => rules.sight,
            _ => VeteranRate::ONE,
        }
    }

    /// Set the exact scenario rank before binding passives. Team level zero
    /// starts a quarter rank below an ordinary rookie.
    pub(super) fn place(&mut self, percent: i32, rules: &VeteranRules) {
        self.authored = true;
        self.store(
            (i128::from(percent.clamp(-25, 200)) * i128::from(ONE) / 100) as i64,
            rules,
        );
        self.announced = self.level;
    }

    /// A factory bonus can raise an existing starting rank.
    pub(super) fn seed(&mut self, percent: u32, rules: &VeteranRules) {
        let requested = (i128::from(percent.min(200)) * i128::from(ONE)) / 100;
        self.store(self.progress.max(requested as i64), rules);
        self.announced = self.level;
    }

    /// Training directly assigns a rank. A recruit below rookie level
    /// first earns veteran status. A regular or veteran graduates elite.
    pub(crate) fn graduate(&mut self, rules: &VeteranRules) {
        self.authored = true;
        self.store(if self.progress < 0 { ONE } else { 2 * ONE }, rules);
    }

    fn banked_credits(&self) -> u32 {
        let fraction = self.progress.max(0) % ONE;
        let scaled = i128::from(fraction) * i128::from(self.thresh);
        ((scaled + i128::from(ONE / 2)) / i128::from(ONE)) as u32
    }

    fn store(&mut self, raw: i64, rules: &VeteranRules) -> u8 {
        let before = self.level.as_u8();
        let cap = i64::from(rules.cap.min(2)) * ONE;
        let raw = raw.min(cap);
        self.progress = raw.signum() * rounded_progress(raw.unsigned_abs()) as i64;
        self.level = VeteranLevel::from_u8((self.progress / ONE) as u8);
        self.xp = self.banked_credits();
        self.level.as_u8().saturating_sub(before)
    }
}

// Two whole ranks fit in this fixed-point accumulator. Snap each positive
// sample to 24 significant bits, resolving halfway results to an even digit.
const ONE: i64 = 1 << 61;
fn rounded_progress(raw: u64) -> u64 {
    let discard = (u64::BITS - raw.leading_zeros()).saturating_sub(24);
    if discard == 0 {
        return raw;
    }
    let unit = 1_u64 << discard;
    let integral = raw >> discard;
    let residue = raw % unit;
    let up = residue > unit / 2 || (residue == unit / 2 && !integral.is_multiple_of(2));
    (integral + u64::from(up)) << discard
}

/// Minimum whole target value required to cross one rank in one award.
pub fn promotion_thresh(cost: u32, ratio: VeteranRate) -> u32 {
    let product = u128::from(cost) * (ratio.0.max(0) as u128);
    product
        .div_ceil(VeteranRate::SCALE as u128)
        .min(u128::from(u32::MAX)) as u32
}

/// XP awarded for destroying a target of `cost` at `target_level`.
pub fn kill_xp(cost: u32, target_level: VeteranLevel) -> u32 {
    cost.saturating_mul(u32::from(target_level.as_u8()).saturating_add(1))
}

/// Accumulate one fraction of a rank at the current house's quoted cost.
/// Occupied structures pay the designated infantryman independently of the
/// infantry type's Trainable flag. The rank cap still applies.
pub fn gain_xp(
    state: &mut VeteranState,
    amount: u32,
    cost: u32,
    occupant: bool,
    rules: &VeteranRules,
) -> u8 {
    if amount == 0
        || cost == 0
        || rules.ratio.0 <= 0
        || state.is_max(rules)
        || (!occupant && !state.trainable)
    {
        return 0;
    }
    let divisor = i128::from(cost) * i128::from(rules.ratio.0);
    let increment =
        (i128::from(amount) * i128::from(VeteranRate::SCALE) * i128::from(ONE)) / divisor;
    let next = i128::from(state.progress) + increment;
    state.store(next.min(i128::from(2 * ONE)) as i64, rules)
}

/// Promote by whole ranks while preserving any fractional credit.
pub fn promote(state: &mut VeteranState, steps: u8, rules: &VeteranRules) -> u8 {
    if steps == 0 || !state.can_gain(rules) {
        return 0;
    }
    state.store(
        state.progress.saturating_add(i64::from(steps.min(2)) * ONE),
        rules,
    )
}

pub fn set_level(state: &mut VeteranState, level: VeteranLevel, rules: &VeteranRules) {
    state.store(i64::from(level.as_u8()) * ONE, rules);
    state.announced = state.level;
}

/// Bits newly granted by promotion that need side effects (SELF_HEAL / CLOAK / …).
pub fn fresh_passive_bits(state: &VeteranState) -> u16 {
    let want = state.active_bits()
        & (ability_bits::SELF_HEAL
            | ability_bits::CLOAK
            | ability_bits::EXPLODES
            | ability_bits::RADAR_INVISIBLE
            | ability_bits::SENSORS
            | ability_bits::C4
            | ability_bits::GUARD_AREA
            | ability_bits::CRUSHER);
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
        s.bind(
            100,
            true,
            ability_bits::FASTER,
            ability_bits::SELF_HEAL,
            &rules,
        );
        assert_eq!(s.thresh, 300);
        assert_eq!(gain_xp(&mut s, 300, 100, false, &rules), 1);
        assert_eq!(s.level, VeteranLevel::Veteran);
        assert_eq!(s.xp, 0);
        assert!(s.has_ability(ability_bits::FASTER));
        assert!(!s.has_ability(ability_bits::SELF_HEAL));
        assert_eq!(gain_xp(&mut s, 300, 100, false, &rules), 1);
        assert_eq!(s.level, VeteranLevel::Elite);
        assert!(s.has_ability(ability_bits::FASTER));
        assert!(s.has_ability(ability_bits::SELF_HEAL));
    }

    #[test]
    fn a_third_is_stored_each_time_and_exact_thresholds_promote() {
        let rules = VeteranRules::default();
        let mut s = VeteranState::default();
        s.bind(100, true, 0, 0, &rules);
        for i in 1..=6 {
            let gained = gain_xp(&mut s, 100, 100, false, &rules);
            assert_eq!(gained, u8::from(i == 3 || i == 6));
        }
        assert_eq!(s.level, VeteranLevel::Elite);
        assert_eq!(gain_xp(&mut s, u32::MAX, 100, false, &rules), 0);
    }

    #[test]
    fn untrained_reinforcement_needs_an_extra_quarter_rank() {
        let rules = VeteranRules::default();
        let mut s = VeteranState::default();
        s.place(-25, &rules);
        s.bind(100, true, 0, 0, &rules);
        assert_eq!(s.xp, 0);
        assert_eq!(gain_xp(&mut s, 300, 100, false, &rules), 0);
        assert_eq!(gain_xp(&mut s, 75, 100, false, &rules), 1);
    }

    #[test]
    fn fractional_bonus_and_rebind_keep_the_earned_portion() {
        let rules = VeteranRules {
            ratio: VeteranRate(1_500_000_000),
            ..Default::default()
        };
        let mut s = VeteranState::default();
        s.bind(101, true, 0, 0, &rules);
        assert_eq!(s.thresh, 152);
        s.seed(75, &rules);
        s.bind(200, true, 0, 0, &rules);
        assert_eq!(gain_xp(&mut s, 74, 200, false, &rules), 0);
        assert_eq!(gain_xp(&mut s, 1, 200, false, &rules), 1);
        assert_eq!(s.level, VeteranLevel::Veteran);
    }
}
