//! Committed hit points and health bands.
//!
//! Projected incoming damage lives on [`HealthState`] and never changes
//! [`Health::current`]. Damage sources are explicit so sourced combat and
//! unsourced script / environment hits cannot be confused.

/// Band of the committed hit-point ratio.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthLevel {
    Green,
    Yellow,
    Red,
}

/// Who caused a committed HP mutation.
///
/// - [`DamageSource::None`] — script / environment / unsourced (attacker id `0`)
/// - [`DamageSource::Unit`] — real firer / healer unit id
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DamageSource {
    None,
    Unit(u32),
}

impl DamageSource {
    /// Map to the campaign / observe attacker id convention (`0` = unsourced).
    #[inline]
    pub fn attacker_id(self) -> u32 {
        match self {
            DamageSource::None => 0,
            DamageSource::Unit(id) => id,
        }
    }

    #[inline]
    pub fn is_sourced(self) -> bool {
        matches!(self, DamageSource::Unit(_))
    }
}

/// Result of one committed inflict / heal step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HealthChange {
    pub previous: u32,
    pub current: u32,
    /// Positive damage applied (0 on pure heal / no-op).
    pub inflicted: u32,
    /// Positive heal applied (0 on pure damage / no-op).
    pub healed: u32,
    pub source: DamageSource,
}

impl HealthChange {
    #[inline]
    pub fn changed(self) -> bool {
        self.previous != self.current
    }

    #[inline]
    pub fn is_combat_sourced(self) -> bool {
        self.inflicted > 0 && self.source.is_sourced()
    }

    #[inline]
    pub fn is_unsourced_damage(self) -> bool {
        self.inflicted > 0 && !self.source.is_sourced()
    }
}

/// Current, committed hit points. Projected incoming changes are excluded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Health {
    pub current: u32,
    pub maximum: u32,
}

/// Floor applied at the start of projected health recovery.
pub const PROJECTED_FLOOR: i32 = -30;

impl Health {
    /// Full-strength unit at `maximum`.
    #[inline]
    pub fn full(maximum: u32) -> Self {
        Self {
            current: maximum,
            maximum,
        }
    }

    /// Mobile objects with zero authored health still enter play at one HP.
    pub fn from_map_health(authored: u16, maximum: u32) -> Self {
        let mut health = Self::building_from_map_health(authored, maximum);
        if maximum > 0 {
            health.current = health.current.max(1);
        }
        health
    }

    /// A structure may start at zero. Truncate only after applying the actual
    /// strength, then restore a deficit of at most two points to full health.
    pub fn building_from_map_health(authored: u16, maximum: u32) -> Self {
        let scaled = (u64::from(authored.min(256)) * u64::from(maximum) / 256) as u32;
        Self {
            current: if maximum - scaled < 3 {
                maximum
            } else {
                scaled
            },
            maximum,
        }
    }

    /// Band the committed hit-point ratio against yellow/red thresholds.
    /// Thresholds are basis points of `maximum` (1/10000). Invalid ranges
    /// return `None`. Comparison uses widened cross-multiplication only.
    pub fn level(self, yellow_bp: u16, red_bp: u16) -> Option<HealthLevel> {
        if self.maximum == 0 || yellow_bp > 10_000 || red_bp > yellow_bp {
            return None;
        }
        let current = u64::from(self.current.min(self.maximum));
        let maximum = u64::from(self.maximum);
        let scaled = current * 10_000;
        if scaled > maximum * u64::from(yellow_bp) {
            Some(HealthLevel::Green)
        } else if scaled > maximum * u64::from(red_bp) {
            Some(HealthLevel::Yellow)
        } else {
            Some(HealthLevel::Red)
        }
    }

    /// Committed health as basis points of maximum (`0..=10_000`).
    pub fn percent_bp(self) -> u16 {
        if self.maximum == 0 {
            return 0;
        }
        let current = u64::from(self.current.min(self.maximum));
        let maximum = u64::from(self.maximum);
        ((current * 10_000) / maximum) as u16
    }

    /// Clamp and assign committed HP. Returns whether the value changed.
    pub fn set_hit_points(&mut self, hp: u32) -> bool {
        let next = hp.min(self.maximum);
        if next == self.current {
            return false;
        }
        self.current = next;
        true
    }

    /// Apply positive damage. `source` must distinguish combat firers from
    /// unsourced script hits — callers must not invent a firer id.
    pub fn inflict(&mut self, damage: u32, source: DamageSource) -> HealthChange {
        let previous = self.current;
        if damage == 0 || previous == 0 {
            return HealthChange {
                previous,
                current: previous,
                inflicted: 0,
                healed: 0,
                source,
            };
        }
        let next = previous.saturating_sub(damage);
        self.current = next;
        HealthChange {
            previous,
            current: next,
            inflicted: previous - next,
            healed: 0,
            source,
        }
    }

    /// Heal by `amount` toward maximum.
    pub fn heal_by(&mut self, amount: u32, source: DamageSource) -> HealthChange {
        let previous = self.current;
        if amount == 0 || previous >= self.maximum {
            return HealthChange {
                previous,
                current: previous,
                inflicted: 0,
                healed: 0,
                source,
            };
        }
        let next = previous.saturating_add(amount).min(self.maximum);
        self.current = next;
        HealthChange {
            previous,
            current: next,
            inflicted: 0,
            healed: next - previous,
            source,
        }
    }

    /// Restore to full strength.
    pub fn heal_to_full(&mut self, source: DamageSource) -> HealthChange {
        let gap = self.maximum.saturating_sub(self.current);
        self.heal_by(gap, source)
    }
}

/// A unit with no outstanding prediction follows its actual health.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EstimatedHealth(i32);

impl Default for EstimatedHealth {
    fn default() -> Self {
        Self(i32::MAX)
    }
}

impl EstimatedHealth {
    pub(crate) fn value(self, hp: i32) -> Option<i32> {
        (self.0 < hp).then_some(self.0)
    }

    pub(crate) fn reserve(&mut self, hp: i32, amount: i32) {
        if amount > 0 {
            self.0 = self.0.min(hp).saturating_sub(amount);
        }
    }

    pub(crate) fn heal(&mut self, restored: i32, hp: i32) {
        if self.0 != i32::MAX {
            self.0 = self.0.saturating_add(restored);
            if self.0 >= hp {
                *self = Self::default();
            }
        }
    }

    pub(crate) fn visit(&mut self, hp: i32, tick: u32) {
        if self.0 == i32::MAX {
            return;
        }
        // Recovery runs during the upper half of each eight-step cycle.
        // Even a large overestimate cannot suppress a target indefinitely.
        if tick & 4 != 0 && self.0 < hp {
            self.0 = self.0.max(PROJECTED_FLOOR) + 1;
        }
        if self.0 >= hp || hp <= 0 {
            *self = Self::default();
        }
    }
}

/// Committed health and the outstanding prediction for this object.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HealthState {
    pub health: Health,
    /// Predicted HP after queued damage. May be negative until it recovers.
    pub projected: i32,
}

impl HealthState {
    #[inline]
    pub fn full(maximum: u32) -> Self {
        let health = Health::full(maximum);
        let projected = i32::try_from(health.current).unwrap_or(i32::MAX);
        Self { health, projected }
    }

    #[inline]
    pub fn from_health(health: Health) -> Self {
        let projected = i32::try_from(health.current).unwrap_or(i32::MAX);
        Self { health, projected }
    }

    #[inline]
    pub fn from_map_health(authored: u16, maximum: u32) -> Self {
        Self::from_health(Health::from_map_health(authored, maximum))
    }

    /// Apply damage to committed HP and clamp projected down.
    pub fn inflict(&mut self, damage: u32, source: DamageSource) -> HealthChange {
        let change = self.health.inflict(damage, source);
        if change.changed() {
            let cur_i = i32::try_from(self.health.current).unwrap_or(0);
            if self.projected > cur_i {
                self.projected = cur_i;
            }
        }
        change
    }

    pub fn heal_by(&mut self, amount: u32, source: DamageSource) -> HealthChange {
        let change = self.health.heal_by(amount, source);
        if change.healed > 0 {
            let restored = i32::try_from(change.healed).unwrap_or(i32::MAX);
            self.update_estimate(|estimate, hp| estimate.heal(restored, hp));
        }
        change
    }

    pub fn heal_to_full(&mut self, source: DamageSource) -> HealthChange {
        let change = self.health.heal_to_full(source);
        if change.healed > 0 {
            self.projected = i32::try_from(self.health.current).unwrap_or(i32::MAX);
        }
        change
    }

    /// Queue predicted damage without mutating committed HP.
    pub fn project_damage(&mut self, damage: u32) {
        let amount = i32::try_from(damage).unwrap_or(i32::MAX);
        self.update_estimate(|estimate, hp| estimate.reserve(hp, amount));
    }

    /// Advance the estimate on the same object clock as passive targeting.
    pub fn tick_projected(&mut self, tick: u32) {
        self.update_estimate(|estimate, hp| estimate.visit(hp, tick));
    }

    fn update_estimate(&mut self, update: impl FnOnce(&mut EstimatedHealth, i32)) {
        let hp = i32::try_from(self.health.current).unwrap_or(i32::MAX);
        let mut estimate = EstimatedHealth(self.projected);
        update(&mut estimate, hp);
        self.projected = estimate.value(hp).unwrap_or(hp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_recovers_in_visits_and_partial_repairs_preserve_outstanding_damage() {
        let mut state = HealthState::full(100);
        state.project_damage(150);
        state.tick_projected(3);
        assert_eq!(state.projected, -50);
        for tick in 4..=8 {
            state.tick_projected(tick);
        }
        assert_eq!(state.projected, -26);
        state.inflict(20, DamageSource::None);
        state.heal_by(5, DamageSource::None);
        assert_eq!((state.health.current, state.projected), (85, -21));
    }
}
