use super::{BattleSession, DamageFireClip, DamageFireSample, KIND_BASE};
use crate::rules::{general_animations, parse_millipercent};

fn threshold(raw: Option<&str>, default: u16) -> u16 {
    raw.and_then(parse_millipercent)
        .filter(|v| (0..=1000).contains(v))
        .map_or(default, |v| v as u16)
}

/// Resolve each slot once, preserving duplicates and missing sprite positions.
pub(super) fn catalog(
    section: &str,
    scenario: Option<&super::MissionSections>,
    rules: Option<&super::MissionSections>,
) -> Vec<String> {
    let lookup = |data| super::section_entry(data, section, "DamageFireTypes");
    let raw = scenario
        .and_then(lookup)
        .filter(|list| !list.trim().is_empty())
        .or_else(|| rules.and_then(lookup));
    general_animations("DamageFireTypes", raw.unwrap_or_default())
        .map(str::to_owned)
        .collect()
}

impl BattleSession {
    /// Use the live technology level, including mission changes. Capacity
    /// limits admission, but does not select the building's damage artwork.
    pub fn occupiable_level(&self, type_id: &str) -> Option<i32> {
        let ty = self.rules.as_ref()?.get(type_id)?;
        ty.can_be_occupied.then_some(ty.tech_level)
    }

    pub fn damage_fire_types(&self) -> impl ExactSizeIterator<Item = &str> {
        self.damage_fire_types.iter().map(String::as_str)
    }

    /// Install the merged scenario's fire catalog and damage bands once.
    /// Both display and sound query the same live animation samples.
    pub fn configure_damage_fires<'a>(
        &mut self,
        get: impl Fn(&str, &str) -> Option<&'a str>,
        clip: impl FnMut(&str) -> DamageFireClip,
        mut offsets: impl FnMut(&str) -> Vec<(i32, i32)>,
    ) {
        let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules) else {
            return;
        };
        battle.set_damage_fire_clips(
            self.damage_fire_types
                .iter()
                .map(String::as_str)
                .map(clip)
                .collect(),
        );
        let yellow = threshold(get("AudioVisual", "ConditionYellow"), 500);
        let red = threshold(get("AudioVisual", "ConditionRed"), 250);
        for building in rules.iter().filter(|unit| unit.kind == KIND_BASE) {
            let key = self.bindings.abilities.type_key_of(&building.id);
            let band = if building.can_be_occupied {
                red
            } else {
                yellow
            };
            battle.bind_damage_fires(key, band, offsets(&building.id));
        }
    }

    pub fn configure_structure_loops(&mut self, mut loops: impl FnMut(&str) -> usize) {
        let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules) else {
            return;
        };
        for building in rules.iter().filter(|u| u.kind == KIND_BASE) {
            let key = self.bindings.abilities.type_key_of(&building.id);
            battle.bind_structure_loops(key, loops(&building.id));
        }
    }

    pub fn damage_fires(&self, id: u32) -> impl Iterator<Item = DamageFireSample> + '_ {
        self.battle
            .iter()
            .flat_map(move |battle| battle.damage_fires(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fire_catalog_inherits_blank_overrides_only_within_the_selected_section() {
        use rera21_profiles::classic::{RA2, YURI};
        let ra2 = RA2.module.damage_fire_section;
        let yuri = YURI.module.damage_fire_section;
        let entries = |name: &str| vec![("DamageFireTypes".to_owned(), name.to_owned())];
        let rules = [("AudioVisual".to_owned(), entries("FireA,FireB"))].into();
        let mut map = super::super::MissionSections::new();
        map.insert("General".into(), entries(""));
        assert_eq!(catalog(ra2, Some(&map), Some(&rules)), ["FireA", "FireB"]);
        assert!(catalog(yuri, None, Some(&rules)).is_empty());
        map.insert("General".into(), entries("Other"));
        map.insert("audiovisual".into(), entries("MapFire"));
        assert_eq!(catalog(ra2, Some(&map), Some(&rules)), ["MapFire"]);
        assert_eq!(catalog(yuri, Some(&map), Some(&rules)), ["Other"]);
        map.insert("audiovisual".into(), entries(""));
        assert_eq!(catalog(ra2, Some(&map), Some(&rules)), ["FireA", "FireB"]);
        let defaults = [("General".to_owned(), entries("FireC"))].into();
        map.insert("General".into(), entries(" "));
        assert_eq!(catalog(yuri, Some(&map), Some(&defaults)), ["FireC"]);
        assert!(catalog(ra2, Some(&map), Some(&defaults)).is_empty());
    }

    #[test]
    fn damage_bands_accept_percent_and_ratio_and_keep_invalid_values_out() {
        assert_eq!(threshold(Some("45%"), 500), 450);
        assert_eq!(threshold(Some(".2"), 250), 200);
        assert_eq!(threshold(Some("bogus"), 250), 250);
        assert_eq!(threshold(None, 500), 500);
    }
}
