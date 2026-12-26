//! Light sources of buildings, and the kind of light that map objects take.

use rera21_match::battle::LocalLight;
use std::collections::HashMap;

/// One placed light source.
#[derive(Clone, Debug, PartialEq)]
pub struct Lamp {
    pub rx: f64,
    pub ry: f64,
    /// LightVisibility leptons (radius of the ground plane half-extent).
    pub visibility: f64,
    pub sample: LocalLight,
}

/// The light source that every building of one type carries.
#[derive(Clone, Copy, Debug)]
pub struct LampRecipe {
    pub visibility: f64,
    pub sample: LocalLight,
    pub fw: i32,
    pub fh: i32,
}

impl LampRecipe {
    /// Foundation-center cell for a building anchored at `(x, y)`.
    #[inline]
    pub fn center(&self, x: i32, y: i32) -> (f64, f64) {
        let fw = self.fw.max(1);
        let fh = self.fh.max(1);
        (
            f64::from(x) + f64::from(fw - 1) * 0.5,
            f64::from(y) + f64::from(fh - 1) * 0.5,
        )
    }

    #[inline]
    pub fn to_lamp(self, rx: f64, ry: f64) -> Lamp {
        Lamp {
            rx,
            ry,
            visibility: self.visibility,
            sample: self.sample,
        }
    }

    /// Read the light of a building type. `None` when it has no light.
    pub fn from_rules(rules: &HashMap<String, String>, foundation: (i32, i32)) -> Option<Self> {
        let intensity = rules_f64(rules, "LightIntensity").unwrap_or(0.0);
        if intensity == 0.0 {
            return None;
        }
        // A missing LightVisibility is 5000. A value that is not a positive
        // finite number leaves the type without light.
        let visibility = match rules_get(rules, "LightVisibility").map(|raw| raw.trim()) {
            None | Some("") => 5000.0,
            Some(raw) => raw
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)?,
        };
        let tint = ["LightRedTint", "LightGreenTint", "LightBlueTint"]
            .map(|key| light_units(rules_f64(rules, key).unwrap_or(1.0)));
        Some(Self {
            visibility,
            sample: LocalLight {
                power: light_units(intensity),
                tint,
            },
            fw: foundation.0.max(1),
            fh: foundation.1.max(1),
        })
    }
}

/// Image name from rules `Image`, else type name; empty/`null` → type name.
pub fn rules_image_name(rules: &HashMap<String, String>, type_name: &str) -> String {
    let raw = rules_get(rules, "Image")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null"))
        .unwrap_or(type_name.trim());
    raw.to_string()
}

/// Pure light post: rules image is exactly `GALITE` and intensity is non-zero.
pub fn is_pure_lightpost(rules: &HashMap<String, String>, type_name: &str) -> bool {
    if rules_image_name(rules, type_name) != "GALITE" {
        return false;
    }
    let intensity = rules_f64(rules, "LightIntensity").unwrap_or(0.0);
    intensity.is_finite() && intensity != 0.0
}

/// InvisibleInGame=yes hides the editor / structure model.
pub fn is_invisible_in_game(rules: &HashMap<String, String>) -> bool {
    flag_yes(rules_get(rules, "InvisibleInGame"))
}

/// Object class used when resolving theater lighting sample mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Overlay,
    Terrain,
    Building,
}

/// Art / rules flags that select [`crate::lighting::Mode`] for a decor sprite.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LightHints {
    pub anim_palette: bool,
    pub no_use_tile_land: bool,
    pub wall: bool,
    pub spawns_tiberium: bool,
    pub veins: bool,
    pub veinhole: bool,
    pub tiberium: bool,
    pub railroad: bool,
    pub crate_flag: bool,
}

/// Mirror engine ObjectArt palette/lighting priority for decor sprites.
///
/// Defaults: overlay/terrain → Full, building → Ambient. Tiberium / veins /
/// ore-tree / AnimPalette → None; walls → Ambient; railroad / crate → Full.
pub(crate) fn resolve_object_mode(kind: ObjectKind, h: &LightHints) -> crate::lighting::Mode {
    use crate::lighting::Mode;

    let mut mode: Option<Mode> = None;

    if matches!(kind, ObjectKind::Overlay) && h.no_use_tile_land {
        mode = Some(Mode::Full);
    }
    if h.anim_palette {
        mode = Some(Mode::None);
    }
    if h.wall && matches!(kind, ObjectKind::Overlay | ObjectKind::Building) {
        mode = Some(Mode::Ambient);
    }
    if h.spawns_tiberium && matches!(kind, ObjectKind::Terrain) {
        mode = Some(Mode::None);
    }
    if matches!(kind, ObjectKind::Overlay) {
        if h.veins || h.veinhole || h.tiberium {
            mode = Some(Mode::None);
        }
        if h.railroad || h.crate_flag {
            mode = Some(Mode::Full);
        }
    }

    mode.unwrap_or(match kind {
        ObjectKind::Overlay | ObjectKind::Terrain => Mode::Full,
        ObjectKind::Building => Mode::Ambient,
    })
}

pub(super) fn rules_get<'a>(rules: &'a HashMap<String, String>, key: &str) -> Option<&'a String> {
    if let Some(v) = rules.get(key) {
        return Some(v);
    }
    rules
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn light_units(value: f64) -> i32 {
    (value * 1000.0 + 0.1) as i32
}

fn rules_f64(rules: &HashMap<String, String>, key: &str) -> Option<f64> {
    let s = rules_get(rules, key)?.trim();
    if s.is_empty() {
        return None;
    }
    // The scalar reader consumes the first decimal token. A comma ends it.
    let token = s.split_once([',', '%', ' ', '\t']).map_or(s, |(v, _)| v);
    let value = f64::from(token.parse::<f32>().ok()?);
    value
        .is_finite()
        .then(|| if s.contains('%') { value * 0.01 } else { value })
}

fn flag_yes(value: Option<&String>) -> bool {
    match value {
        Some(v) => {
            let s = v.trim().to_ascii_lowercase();
            s == "yes" || s == "true" || s == "1" || s == "on"
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_lightpost_requires_galite_and_nonzero_intensity() {
        let mut rules = HashMap::new();
        rules.insert("Image".into(), "GALITE".into());
        rules.insert("LightIntensity".into(), "0.02".into());
        assert!(is_pure_lightpost(&rules, "GALITE"));
        rules.insert("LightIntensity".into(), "0".into());
        assert!(!is_pure_lightpost(&rules, "GALITE"));
        rules.insert("Image".into(), "CABHUT".into());
        rules.insert("LightIntensity".into(), "0.02".into());
        assert!(!is_pure_lightpost(&rules, "CABHUT"));
    }

    #[test]
    fn a_light_needs_a_positive_finite_visibility_and_reads_keys_in_any_case() {
        let mut rules = HashMap::from([("LightIntensity".into(), "0.2".into())]);
        for invalid in ["nan", "inf", "-inf", "-1", "0"] {
            rules.insert("LightVisibility".into(), invalid.into());
            assert!(
                LampRecipe::from_rules(&rules, (1, 1)).is_none(),
                "{invalid}"
            );
        }
        // Only a missing or an empty value falls back to the default.
        for default in [None, Some("")] {
            match default {
                Some(raw) => rules.insert("LightVisibility".into(), raw.into()),
                None => rules.remove("LightVisibility"),
            };
            let recipe = LampRecipe::from_rules(&rules, (1, 1)).unwrap();
            assert_eq!(recipe.visibility, 5000.0);
            assert_eq!(recipe.sample.tint, [1000; 3]);
        }
        let mixed = HashMap::from([
            ("lightintensity".into(), "0.1".into()),
            ("lightvisibility".into(), "256".into()),
        ]);
        let recipe = LampRecipe::from_rules(&mixed, (1, 1)).unwrap();
        assert_eq!(recipe.visibility, 256.0);
    }

    #[test]
    fn a_light_sits_at_the_center_of_the_foundation() {
        let rules = HashMap::from([
            ("LightIntensity".into(), "0.2".into()),
            ("LightVisibility".into(), "512".into()),
        ]);
        let recipe = LampRecipe::from_rules(&rules, (2, 3)).unwrap();
        assert_eq!((recipe.fw, recipe.fh), (2, 3));
        let (rx, ry) = recipe.center(4, 5);
        assert_eq!((rx, ry), (4.5, 6.0));
        assert_eq!(recipe.to_lamp(rx, ry).visibility, 512.0);
    }

    #[test]
    fn object_mode_defaults_and_overrides() {
        use crate::lighting::Mode;

        let bare = LightHints::default();
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &bare), Mode::Full);
        assert_eq!(resolve_object_mode(ObjectKind::Terrain, &bare), Mode::Full);
        assert_eq!(
            resolve_object_mode(ObjectKind::Building, &bare),
            Mode::Ambient
        );

        let mut ore = LightHints::default();
        ore.tiberium = true;
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &ore), Mode::None);

        let mut wall = LightHints::default();
        wall.wall = true;
        assert_eq!(
            resolve_object_mode(ObjectKind::Overlay, &wall),
            Mode::Ambient
        );
        assert_eq!(
            resolve_object_mode(ObjectKind::Building, &wall),
            Mode::Ambient
        );

        // Wall after AnimPalette: Ambient wins (engine apply order).
        let mut wall_anim = wall;
        wall_anim.anim_palette = true;
        assert_eq!(
            resolve_object_mode(ObjectKind::Overlay, &wall_anim),
            Mode::Ambient
        );

        // Tiberium after wall: None wins.
        let mut wall_ore = wall;
        wall_ore.tiberium = true;
        assert_eq!(
            resolve_object_mode(ObjectKind::Overlay, &wall_ore),
            Mode::None
        );

        let mut tree = LightHints::default();
        tree.spawns_tiberium = true;
        assert_eq!(resolve_object_mode(ObjectKind::Terrain, &tree), Mode::None);
        // SpawnsTiberium only applies to terrain objects.
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &tree), Mode::Full);

        let mut veins = LightHints::default();
        veins.veins = true;
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &veins), Mode::None);

        let mut crate_land = LightHints::default();
        crate_land.crate_flag = true;
        assert_eq!(
            resolve_object_mode(ObjectKind::Overlay, &crate_land),
            Mode::Full
        );

        let mut rail = LightHints::default();
        rail.railroad = true;
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &rail), Mode::Full);

        let mut anim = LightHints::default();
        anim.anim_palette = true;
        assert_eq!(resolve_object_mode(ObjectKind::Building, &anim), Mode::None);
    }
}
