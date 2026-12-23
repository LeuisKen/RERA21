//! Self-heal, dock repair, building repair, powered-unit and overpower chargers.
//! House self-heal remains in match facilities. Innate and veteran healing
//! share the building repair clock. Dock repairs use a separate cadence.

/// Dock / wrench repair status.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum RepairStatus {
    #[default]
    Idle = 0,
    Repairing = 1,
}

/// SelfHealing=yes or a rank with SELF_HEAL grants eligibility.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SelfHealState {
    pub enabled: bool,
}

/// The service pad can spend the remaining balance on a partial mobile repair.
pub(super) fn dock_repair_step(
    hp: i32,
    max_hp: i32,
    purchase: u32,
    credits: u32,
    step: u16,
    percent: u16,
) -> (i32, u32) {
    if hp <= 0 || hp >= max_hp || step == 0 {
        return (0, 0);
    }
    let room = max_hp - hp;
    if percent == 0 {
        return (i32::from(step).min(room), 0);
    }
    if purchase == 0 {
        return (0, 0);
    }
    let numer = u64::from(percent) * u64::from(purchase);
    let denom = 1000 * max_hp as u64;
    let want = numer.saturating_mul(u64::from(step)) / denom;
    let cost = want.max(1).min(u64::from(credits));
    let heal = cost.saturating_mul(denom) / numer;
    ((heal.min(u64::from(step)) as i32).min(room), cost as u32)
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
    pub self_heal_period: u32,
    pub repair_step: u16,
    pub repair_percent_1000: u16,
    pub u_repair_period: u16,
    pub i_repair_period: u16,
    pub i_repair_step: u16,
    pub reload_period: u16,
}

impl RepairGlobals {
    /// The simulation increments its tick before visiting frame zero.
    /// Being damaged, promoted or unloaded never restarts this cadence.
    pub(in crate::battle) fn self_heal_due(&self, tick: u32) -> bool {
        self.self_heal_period != 0 && tick != 0 && (tick - 1).is_multiple_of(self.self_heal_period)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_heal_fires_on_period() {
        let mut rules = RepairGlobals::default();
        assert!(!rules.self_heal_due(1));
        rules.self_heal_period = 2;
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(|tick| rules.self_heal_due(tick)),
            [false, true, false, true, false, true]
        );
        rules.self_heal_period = 90_000;
        assert!(!rules.self_heal_due(65_536));
        assert!(rules.self_heal_due(90_001));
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
