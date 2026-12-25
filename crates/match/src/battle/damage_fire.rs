use super::{BattleSession, DamageFireClip, DamageFireSample, KIND_BASE};
use crate::rules::{general_animations, parse_millipercent};

fn threshold(raw: Option<&str>, default: u16) -> u16 {
    raw.and_then(parse_millipercent)
        .filter(|v| (0..=1000).contains(v))
        .map_or(default, |v| v as u16)
}

/// Resolve one catalog for both simulation slots and the matching sprites.
/// An explicit General entry (even an empty one) overrides the visual defaults.
pub fn damage_fire_types<'a>(get: impl Fn(&str, &str) -> Option<&'a str>) -> &'a str {
    get("General", "DamageFireTypes")
        .or_else(|| get("AudioVisual", "DamageFireTypes"))
        .unwrap_or_default()
}

impl BattleSession {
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
        let raw = damage_fire_types(&get);
        battle.set_damage_fire_clips(
            general_animations("DamageFireTypes", raw)
                .map(clip)
                .collect(),
        );
        if raw.trim().is_empty() {
            return;
        }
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
    fn fire_catalog_respects_overrides_and_explicit_empty_values() {
        let read = |override_value| {
            damage_fire_types(|section, key| match (section, key) {
                ("General", "DamageFireTypes") => override_value,
                ("AudioVisual", "DamageFireTypes") => Some("FireA,FireB"),
                _ => None,
            })
        };
        assert_eq!(read(None), "FireA,FireB");
        assert_eq!(read(Some("Other")), "Other");
        assert_eq!(read(Some("")), "");
        assert_eq!(damage_fire_types(|_, _| None), "");
    }

    #[test]
    fn damage_bands_accept_percent_and_ratio_and_keep_invalid_values_out() {
        assert_eq!(threshold(Some("45%"), 500), 450);
        assert_eq!(threshold(Some(".2"), 250), 200);
        assert_eq!(threshold(Some("bogus"), 250), 250);
        assert_eq!(threshold(None, 500), 500);
    }
}
