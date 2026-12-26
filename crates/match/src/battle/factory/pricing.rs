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

    /// Selling and survivor allocation must quote the same return value.
    /// An explicit Soylent is the refund itself. Only the country multiplier
    /// applies to it. A separately retained free unit is not sold with its host.
    pub(in crate::battle) fn structure_refund(&self, rules: &Rules, item: &Techno) -> u32 {
        if item.wall {
            return 0;
        }
        self.refund(rules, item, true)
    }

    /// A failed delivery returns the full unit value to the current owner.
    /// Keep the plant product in single precision until the final quote, so
    /// multiple plants do not round the intermediate product to thousandths.
    pub(super) fn free_unit_refund<'a>(
        &self,
        rules: &Rules,
        item: &Techno,
        buildings: impl Iterator<Item = &'a Techno>,
    ) -> u32 {
        let rate = |bonus: &CostBonus| f32::from(self.rate(item, bonus)) / 1000.0;
        let country = rate(&self.country);
        let base = if let Some(amount) = rules.soylent(item) {
            f64::from(amount)
        } else {
            let mut factor = 1.0_f32;
            for building in buildings {
                if let Some(plant) = rules.abilities(building.index).filter(|a| a.factory_plant) {
                    factor *= rate(&plant.cost_bonus);
                }
            }
            f64::from(item.cost) * f64::from(factor)
        };
        (base * f64::from(country)) as u32
    }

    /// An explicit return value is already net of any partial refund.
    pub(in crate::battle) fn refund(&self, rules: &Rules, item: &Techno, player: bool) -> u32 {
        let value = if let Some(amount) = rules.soylent(item) {
            let country = self.rate(item, &self.country);
            i64::from(amount) * i64::from(country) / 1000
        } else {
            let gift = if item.kind == KIND_BUILDING {
                rules.free_unit_of(&item.id).map_or(0, |u| u.cost)
            } else {
                0
            };
            let base = self.adjusted(item, i64::from(item.cost.saturating_sub(gift)));
            if player {
                base * i64::from(rules.general.refund_percent_1000) / 1000
            } else {
                base
            }
        };
        value.clamp(0, i64::from(u32::MAX)) as u32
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sections;

    #[test]
    fn mobile_return_distinguishes_explicit_value_plant_and_player_rates() {
        let mut sections = Sections::new();
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "A".into()), ("1".into(), "B".into())],
        );
        sections.insert(
            "General".into(),
            vec![("RefundPercent".into(), "50%".into())],
        );
        sections.insert(
            "A".into(),
            vec![
                ("Cost".into(), "700".into()),
                ("Soylent".into(), "700".into()),
            ],
        );
        sections.insert("B".into(), vec![("Cost".into(), "700".into())]);
        let rules = Rules::new(&sections);
        let mut book = PriceBook::default();
        book.country.units_1000 = 900;
        book.plants.units_1000 = 800;
        for player in [true, false] {
            assert_eq!(book.refund(&rules, rules.get("A").unwrap(), player), 630);
            assert_eq!(
                book.refund(&rules, rules.get("B").unwrap(), player),
                if player { 252 } else { 504 }
            );
        }
    }

    #[test]
    fn structure_refund_uses_explicit_value_once_and_retains_free_units() {
        let mut sections = Sections::new();
        sections.insert("BuildingTypes".into(), vec![("0".into(), "PLANT".into())]);
        sections.insert("VehicleTypes".into(), vec![("0".into(), "TRUCK".into())]);
        sections.insert("TRUCK".into(), vec![("Cost".into(), "1400".into())]);
        let quote = |explicit: u32, rate: &str, book: PriceBook| {
            let mut scenario = sections.clone();
            scenario.insert(
                "General".into(),
                vec![("RefundPercent".into(), rate.into())],
            );
            scenario.insert(
                "PLANT".into(),
                vec![
                    ("Cost".into(), "2000".into()),
                    ("FreeUnit".into(), "TRUCK".into()),
                    ("Soylent".into(), explicit.to_string()),
                ],
            );
            let rules = Rules::new(&scenario);
            book.structure_refund(&rules, rules.get("PLANT").unwrap())
        };
        let standard = PriceBook::default();
        assert_eq!(quote(300, "50%", standard), 300);
        assert_eq!(quote(2000, "50%", standard), 2000);
        assert_eq!(quote(0, "50%", standard), 300);
        assert_eq!(quote(0, "0%", standard), 0);
        let mut reduced = standard;
        reduced.country.buildings_1000 = 800;
        reduced.plants.buildings_1000 = 500;
        assert_eq!(quote(300, "50%", reduced), 240);
        assert_eq!(quote(0, "50%", reduced), 120);
    }
}
