//! Production quotes. The host building and its bundled unit use different rates.
use super::{KIND_BUILDING, KIND_INFANTRY, KIND_VEHICLE, Rules, Techno};
use crate::rules::CostBonus;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::battle) struct PriceBook {
    country: CostBonus,
    plants: CostBonus,
}

impl PriceBook {
    pub(in crate::battle) fn add_plant(&mut self, bonus: CostBonus) {
        let fold =
            |a: u16, b: u16| ((u32::from(a) * u32::from(b) / 1000).min(u32::from(u16::MAX))) as u16;
        self.plants.infantry_1000 = fold(self.plants.infantry_1000, bonus.infantry_1000);
        self.plants.units_1000 = fold(self.plants.units_1000, bonus.units_1000);
        self.plants.aircraft_1000 = fold(self.plants.aircraft_1000, bonus.aircraft_1000);
        self.plants.buildings_1000 = fold(self.plants.buildings_1000, bonus.buildings_1000);
        self.plants.defences_1000 = fold(self.plants.defences_1000, bonus.defences_1000);
    }

    fn rate(&self, item: &Techno, v: &CostBonus) -> u16 {
        match item.kind {
            KIND_INFANTRY => v.infantry_1000,
            KIND_VEHICLE => {
                if item.mobility == 2 && item.body_turn.is_none() {
                    v.aircraft_1000
                } else {
                    v.units_1000
                }
            }
            KIND_BUILDING => {
                if item.build_cat.eq_ignore_ascii_case("Combat") {
                    v.defences_1000
                } else {
                    v.buildings_1000
                }
            }
            _ => 1000,
        }
    }

    fn adjusted(&self, item: &Techno, base: i64) -> i64 {
        let country = self.rate(item, &self.country);
        let plant = self.rate(item, &self.plants);
        (i128::from(base) * i128::from(country) * i128::from(plant) / 1_000_000) as i64
    }

    pub(in crate::battle) fn price(&self, rules: &Rules, item: &Techno) -> u32 {
        let gift = (item.kind == KIND_BUILDING)
            .then(|| rules.free_unit_of(&item.id))
            .flatten();
        let base = i64::from(item.cost) - gift.map_or(0, |unit| i64::from(unit.cost));
        let bundled = gift.map_or(0, |unit| self.adjusted(unit, i64::from(unit.cost)));
        (self.adjusted(item, base) + bundled).clamp(0, i64::from(u32::MAX)) as u32
    }

    pub(in crate::battle) fn for_country(rules: &Rules, country: Option<&str>) -> Self {
        Self {
            country: country
                .and_then(|id| rules.country(id))
                .map(|c| c.cost_mult)
                .unwrap_or_default(),
            plants: CostBonus::default(),
        }
    }

    pub(in crate::battle) fn reset_plants(&mut self) {
        self.plants = CostBonus::default();
    }

    pub(in crate::battle) fn consider(&mut self, rules: &Rules, building: &Techno) {
        if let Some(plant) = rules.abilities(building.index).filter(|a| a.factory_plant) {
            self.add_plant(plant.cost_bonus);
        }
    }
}
