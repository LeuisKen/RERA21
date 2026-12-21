//! Self-heal, dock repair, auto-repair, powered-unit, and overpower chargers.
//! Baseline: `SelfHealingTrait`, `UnitRepairTrait`, `AutoRepairTrait`,
//! `PoweredUnitTrait`, `OverpoweredTrait`. House self-heal stays in match
//! `facilities` (economy stacking); this module owns per-unit clocks.

/// Dock / wrench repair status.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum RepairStatus {
    #[default]
    Idle = 0,
    Repairing = 1,
}

/// Per-unit self-heal clock (techno SelfHealing=yes or veteran SELF_HEAL).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SelfHealState {
    pub enabled: bool,
    pub cooldown: u16,
    /// Cadence in ticks (RepairRate minutes × 900).
    pub period: u16,
}

impl SelfHealState {
    pub fn bind(&mut self, enabled: bool, period: u16) {
        self.enabled = enabled;
        self.period = period;
        if !enabled {
            self.cooldown = 0;
        }
    }

    /// Returns heal step amount (1 HP) when a tick fires; else 0.
    /// Period 0 pauses healing (rules missing RepairRate).
    /// Baseline `SelfHealingTrait`: on fire, add full `period` then heal; each
    /// later tick decrements. period=2 → fire, wait, wait, fire.
    pub fn tick(&mut self, damaged: bool) -> i32 {
        if !self.enabled || !damaged || self.period == 0 {
            return 0;
        }
        if self.cooldown == 0 {
            // Full cooldown after fire (baseline `cooldownTicks += period`).
            self.cooldown = self.period;
            return 1;
        }
        self.cooldown = self.cooldown.saturating_sub(1);
        0
    }
}

/// Building auto-repair / wrench (starts disabled until player enables).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AutoRepairState {
    pub free: bool,
    pub disabled: bool,
    pub cooldown: u16,
    /// Fractional leftover ×1000 from percent-cost heals.
    pub leftover_1000: u16,
    pub period: u16,
    pub step: u16,
    /// RepairPercent millipercent; 0 = free / flat step.
    pub percent_1000: u16,
}

impl AutoRepairState {
    pub fn bind(&mut self, free: bool, period: u16, step: u16, percent_1000: u16) {
        self.free = free;
        self.period = period;
        self.step = step;
        self.percent_1000 = if free { 0 } else { percent_1000 };
        // Buildings start disabled; mobiles start disabled too until ordered.
        self.disabled = true;
        self.cooldown = 0;
        self.leftover_1000 = 0;
    }

    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
        if disabled {
            self.cooldown = 0;
        }
    }

    /// Compute heal HP and credit cost for one step. `purchase` is unit value.
    /// Returns `(heal_hp, credit_cost)`. `(0,0)` means no work / out of funds.
    pub fn plan_step(
        &self,
        hp: i32,
        max_hp: i32,
        purchase: u32,
        credits: u32,
    ) -> (i32, u32) {
        if self.disabled || hp <= 0 || hp >= max_hp || self.step == 0 {
            return (0, 0);
        }
        let step = i32::from(self.step);
        let percent = self.percent_1000;
        if percent == 0 {
            let room = max_hp.saturating_sub(hp);
            return (step.min(room).max(0), 0);
        }
        if max_hp <= 0 || purchase == 0 {
            return (0, 0);
        }
        // creditsPerHitPoint = percent/1000 * purchase / maxHp
        // cost = min(credits, max(1, floor(creditsPerHitPoint * step)))
        let numer = u64::from(percent).saturating_mul(u64::from(purchase));
        let cphp_num = numer; // / (1000 * max_hp) later
        let denom = 1000u64.saturating_mul(max_hp as u64);
        if denom == 0 {
            return (0, 0);
        }
        // floor(cphp * step) = floor(numer * step / denom)
        let want = (cphp_num.saturating_mul(u64::from(self.step))) / denom;
        let cost = (want.max(1) as u32).min(credits);
        if cost == 0 {
            return (0, 0);
        }
        // heal = floor(cost / cphp) = floor(cost * denom / numer) but numer may be 0
        let heal = if cphp_num == 0 {
            step
        } else {
            let h = (u64::from(cost).saturating_mul(denom)) / cphp_num;
            (h as i32).min(step).max(0)
        };
        let room = max_hp.saturating_sub(hp);
        (heal.min(room).max(0), cost)
    }

    /// Advance cooldown; returns true when a repair step should run.
    pub fn tick_ready(&mut self, damaged: bool) -> bool {
        if self.disabled || self.period == 0 || self.step == 0 {
            return false;
        }
        if !damaged {
            self.disabled = true;
            self.cooldown = 0;
            return false;
        }
        if self.cooldown == 0 {
            self.cooldown = self.period;
            return true;
        }
        self.cooldown = self.cooldown.saturating_sub(1);
        false
    }
}

/// Docked unit-repair pad on a building.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DockRepairState {
    /// Columns starting at the west edge that remain solid to vehicles.
    pub impassable_rows: Option<u16>,
    pub first_visit: u32,
    pub arm: Option<(bool, u32)>,
    pub offset: Option<crate::battle::AirfieldSlot>,
    pub enabled: bool,
    /// UnitReload → use reload period; else u_repair period.
    pub reload_mode: bool,
    pub status: RepairStatus,
    pub cooldown: u16,
    pub period: u16,
    pub step: u16,
    pub percent_1000: u16,
    pub last_ok: bool,
    /// Requires powered building online.
    pub needs_power: bool,
}

impl DockRepairState {
    pub fn bind(
        &mut self,
        enabled: bool,
        reload_mode: bool,
        period: u16,
        step: u16,
        percent_1000: u16,
        needs_power: bool,
    ) {
        self.enabled = enabled;
        self.reload_mode = reload_mode;
        self.period = period;
        self.step = step;
        self.percent_1000 = percent_1000;
        self.needs_power = needs_power;
        if !enabled {
            self.status = RepairStatus::Idle;
            self.cooldown = 0;
        }
    }

    pub fn tick_ready(&mut self, has_docked: bool, powered: bool) -> bool {
        if !self.enabled || self.period == 0 {
            return false;
        }
        if !has_docked || (self.needs_power && !powered) {
            self.status = RepairStatus::Idle;
            return false;
        }
        if self.cooldown == 0 {
            self.cooldown = self.period;
            return true;
        }
        self.cooldown = self.cooldown.saturating_sub(1);
        false
    }

    pub fn finish_pass(&mut self, repaired: bool) {
        self.last_ok = repaired;
        self.status = if repaired {
            RepairStatus::Repairing
        } else {
            RepairStatus::Idle
        };
    }
}

/// PoweredUnit= vehicles offline without an operational PowersUnit= center.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PoweredUnitState {
    pub enabled: bool,
    pub offline: bool,
    /// Lowercased PowersUnit match key hash / type index of *this* vehicle.
    pub type_key: u16,
}

impl PoweredUnitState {
    pub fn bind(&mut self, enabled: bool, type_key: u16) {
        self.enabled = enabled;
        self.type_key = type_key;
        if !enabled {
            self.offline = false;
        }
    }

    /// Update offline flag. Returns true when the flag changed.
    pub fn set_offline(&mut self, offline: bool) -> bool {
        if !self.enabled {
            if self.offline {
                self.offline = false;
                return true;
            }
            return false;
        }
        if self.offline == offline {
            return false;
        }
        self.offline = offline;
        true
    }
}

/// Building that can power a PoweredUnit type (`PowersUnit=`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PowerCenter {
    pub building: u32,
    /// Type key of the vehicle class this center powers.
    pub powers_key: u16,
    pub ready: bool,
    pub powered: bool,
    pub warped: bool,
}

impl PowerCenter {
    pub fn operational(self) -> bool {
        self.ready && self.powered && !self.warped
    }
}

/// Prism-style overpower chargers on a building.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OverpowerState {
    pub enabled: bool,
    /// Living charger unit ids (sparse; max 8 tracked).
    pub chargers: [u32; 8],
    pub charger_len: u8,
    /// Building needs full power; unpowered raises the charger threshold by 2.
    pub needs_full_power: bool,
    pub powered_full: bool,
}

impl OverpowerState {
    pub fn bind(&mut self, enabled: bool, needs_full_power: bool) {
        self.enabled = enabled;
        self.needs_full_power = needs_full_power;
        if !enabled {
            self.clear_chargers();
        }
    }

    pub fn clear_chargers(&mut self) {
        self.chargers = [0; 8];
        self.charger_len = 0;
    }

    pub fn charger_count(self) -> u8 {
        self.charger_len
    }

    /// Threshold: 1 when fully powered, else 3 (baseline `e += 2`).
    pub fn threshold(self) -> u8 {
        if !self.needs_full_power || self.powered_full {
            1
        } else {
            3
        }
    }

    pub fn is_overpowered(self) -> bool {
        self.enabled && self.charger_len >= self.threshold()
    }

    pub fn has_chargers_to_power_on(self) -> bool {
        self.charger_len >= 2
    }

    pub fn charge_from(&mut self, charger: u32) -> bool {
        if !self.enabled || charger == 0 {
            return false;
        }
        for i in 0..self.charger_len as usize {
            if self.chargers[i] == charger {
                return false;
            }
        }
        if self.charger_len as usize >= self.chargers.len() {
            return false;
        }
        self.chargers[self.charger_len as usize] = charger;
        self.charger_len = self.charger_len.saturating_add(1);
        true
    }

    /// Drop dead / wrong-owner / retargeted chargers. `alive` returns true if still valid.
    pub fn prune(&mut self, mut alive: impl FnMut(u32) -> bool) -> bool {
        let mut changed = false;
        let mut w = 0u8;
        for i in 0..self.charger_len {
            let id = self.chargers[i as usize];
            if alive(id) {
                self.chargers[w as usize] = id;
                w = w.saturating_add(1);
            } else {
                changed = true;
            }
        }
        for i in w as usize..self.chargers.len() {
            self.chargers[i] = 0;
        }
        self.charger_len = w;
        changed
    }
}

/// Global repair cadences bound once from rules.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RepairGlobals {
    /// SelfHealing / building RepairRate ticks.
    pub self_heal_period: u16,
    pub repair_step: u16,
    pub repair_percent_1000: u16,
    pub u_repair_period: u16,
    pub i_repair_period: u16,
    pub i_repair_step: u16,
    pub reload_period: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_heal_fires_on_period() {
        let mut s = SelfHealState::default();
        s.bind(true, 2);
        // Fire immediately, then wait the full period before the next fire.
        assert_eq!(s.tick(true), 1);
        assert_eq!(s.cooldown, 2);
        assert_eq!(s.tick(true), 0);
        assert_eq!(s.cooldown, 1);
        assert_eq!(s.tick(true), 0);
        assert_eq!(s.cooldown, 0);
        assert_eq!(s.tick(true), 1);
        assert_eq!(s.cooldown, 2);
        // Full health freezes the clock (baseline short-circuits when health==100).
        assert_eq!(s.tick(false), 0);
        assert_eq!(s.cooldown, 2);
    }

    #[test]
    fn overpower_threshold_rises_without_power() {
        let mut o = OverpowerState::default();
        o.bind(true, true);
        o.powered_full = false;
        assert_eq!(o.threshold(), 3);
        assert!(o.charge_from(1));
        assert!(o.charge_from(2));
        assert!(!o.is_overpowered());
        assert!(o.charge_from(3));
        assert!(o.is_overpowered());
    }
}
