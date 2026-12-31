//! Resolve the same range for the placement cursor, nearby buildings and
//! a selected structure. Tactical presentation never mutates weapon state.
use super::{BattleSession, weapon_pair};
use crate::rules::{Rules, Techno};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RadialIndicator {
    pub cells: i32,
    pub show_selected: bool,
    pub concentric: bool,
}

impl BattleSession {
    pub fn radial_indicator(&self, type_id: &str, placed: Option<u32>) -> Option<RadialIndicator> {
        let rules = self.rules.as_ref()?;
        let ty = rules.get(type_id)?;
        let live = if let Some(id) = placed {
            let battle = self.battle.as_ref()?;
            if battle.is_warped(id) {
                return None;
            }
            battle.current_weapon_range_256(id)
        } else {
            None
        };
        resolve(rules, ty, live)
    }
}

fn resolve(rules: &Rules, ty: &Techno, live: Option<i32>) -> Option<RadialIndicator> {
    let ability = rules.abilities(ty.index)?;
    let cells = if ability.psychic_detection_radius > 0 {
        i32::from(ability.psychic_detection_radius)
    } else if ability.gap_generator {
        i32::from(ability.gap_radius_cells)
    } else if let Some(radius) = ability.cloak_field_radius {
        i32::from(radius)
    } else {
        let range = live.or_else(|| weapon_pair(ty).0.map(|weapon| weapon.range_256))?;
        if range == i32::MAX {
            return None;
        }
        range / 256
    };
    (cells > 0).then_some(RadialIndicator {
        cells,
        show_selected: ability.radial_indicator,
        concentric: ability.concentric_indicator,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sections;

    #[test]
    fn coverage_uses_rules_priorities_and_live_weapon() {
        let mut sections = Sections::new();
        for (key, values) in [
            (
                "BuildingTypes",
                &[
                    ("0", "Gun"),
                    ("1", "Silent"),
                    ("2", "Array"),
                    ("3", "Gap"),
                    ("4", "Marked"),
                ][..],
            ),
            (
                "Gun",
                &[
                    ("Primary", "Cannon"),
                    ("BuildCat", "Combat"),
                    ("IsBaseDefense", "yes"),
                ][..],
            ),
            (
                "Marked",
                &[("Primary", "Cannon"), ("HasRadialIndicator", "yes")][..],
            ),
            (
                "Silent",
                &[
                    ("Primary", "Cannon"),
                    ("IsBaseDefense", "yes"),
                    ("HasRadialIndicator", "no"),
                ][..],
            ),
            (
                "Cannon",
                &[("Damage", "30"), ("Range", "5.75"), ("ROF", "60")][..],
            ),
            (
                "Array",
                &[
                    ("PsychicDetectionRadius", "15"),
                    ("SensorArray", "yes"),
                    ("CloakRadiusInCells", "7"),
                    ("HasRadialIndicator", "yes"),
                    ("ConcentricRadialIndicator", "yes"),
                ][..],
            ),
            (
                "Gap",
                &[("GapGenerator", "yes"), ("GapRadiusInCells", "10")][..],
            ),
        ] {
            sections.insert(
                key.to_owned(),
                values
                    .iter()
                    .map(|&(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
            );
        }
        let rules = Rules::new(&sections);
        let coverage = |name, weapon| resolve(&rules, rules.get(name).unwrap(), weapon);
        let gun = coverage("Gun", None).unwrap();
        assert!(!gun.show_selected);
        assert!(coverage("Marked", None).unwrap().show_selected);
        assert_eq!(gun.cells, 5);
        assert_eq!(coverage("Gun", Some(8 * 256)).unwrap().cells, 8);
        assert!(coverage("Gun", Some(i32::MAX)).is_none());
        assert!(!coverage("Silent", None).unwrap().show_selected);
        assert_eq!(coverage("Gap", Some(5 * 256)).unwrap().cells, 10);
        assert_eq!(
            coverage("Array", Some(5 * 256)),
            Some(RadialIndicator {
                cells: 15,
                show_selected: true,
                concentric: true
            })
        );
    }
}
