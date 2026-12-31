//! An incoming shot affects automatic target choice before it deals damage.
//! The estimate belongs to the target. Losing a lock never restores the
//! estimate immediately, and an explicit order does not consult it.

use super::super::{Battle, mul_millipercent};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VhpScan {
    #[default]
    None,
    Normal,
    Strong,
}

impl Battle {
    pub(super) fn scan_score(&self, ai: usize, ti: usize, score: i128) -> Option<i128> {
        let mode = self.agents[ai].search.vhp_scan;
        if mode == VhpScan::None {
            return Some(score);
        }
        let hp = self.units[ti].hp;
        let left = self.agents[ti].estimate.value(hp).unwrap_or(hp);
        match mode {
            VhpScan::Strong if left <= 0 => None,
            VhpScan::Normal if left <= 0 => Some(score / 2),
            VhpScan::Normal if left <= self.unit_max_hp(ti) / 2 => Some(score * 4),
            _ => Some(score),
        }
    }

    /// The weapon has already applied its firing bonus. Estimate a direct
    /// hit on the chosen armor. Splash and posture are resolved at impact.
    fn projected_hit(&self, target: usize, damage: i32, verses: &[i32; 11]) -> i32 {
        let armor = self.agents[target]
            .spec
            .as_ref()
            .map_or(0, |spec| usize::from(spec.armor.min(10)));
        mul_millipercent(self.veteran_armor_at(target).absorb(damage), verses[armor])
    }

    pub(in crate::battle) fn account_incoming(
        &mut self,
        target: usize,
        damage: i32,
        verses: &[i32; 11],
    ) {
        let amount = self.projected_hit(target, damage, verses);
        self.agents[target]
            .estimate
            .reserve(self.units[target].hp, amount);
    }

    /// A new passive contact and a later discharge are separate predictions.
    /// Accepting a pending guard contact does not count as a new search.
    pub(super) fn acquire_contact(&mut self, ui: usize) -> Option<u32> {
        self.acquire_in_block(ui, None)
    }

    pub(super) fn acquire_in_block(
        &mut self,
        ui: usize,
        block: Option<&super::DefenseBlock>,
    ) -> Option<u32> {
        let id = match block.and_then(|b| b.choose(self, ui)) {
            Some(contact) => contact?,
            None => self.nearest_hostile_in_weapon_range(ui)?,
        };
        self.watch_new_contact(ui, id);
        if let Some(ti) = self.index_of(id)
            && let Some((slot, gun)) = self.select_engage_weapon(ui, ti)
            && self.agents[ui].ballistics[usize::from(slot)].predicts_damage()
            && !self.impact_profile(self.units[ui].id, slot).inaccurate
        {
            let raw = self.veteran_damage_at(ui).apply(gun.damage);
            let amount = self.projected_hit(ti, raw, gun.verses);
            self.agents[ti].estimate.reserve(self.units[ti].hp, amount);
        }
        Some(id)
    }
}
