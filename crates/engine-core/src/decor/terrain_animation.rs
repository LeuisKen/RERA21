//! Resolve the length of an authored terrain animation from the same
//! theater image used for drawing. No view, palette, or camera is needed.
use super::*;
use rera21_match::battle::TerrainAnimation;

pub(crate) fn terrain_animations(
    lib: &Library,
    profile: &str,
    theater: &str,
    map: &Ini,
    rules: &Ini,
    art: Option<&Ini>,
) -> Vec<TerrainAnimation> {
    let Some(entries) = map.section("Terrain") else {
        return Vec::new();
    };
    let Some(theater) = resolve_theater(&theater.trim().to_ascii_lowercase(), profile) else {
        return Vec::new();
    };
    let empty = Ini::default();
    let art = art.unwrap_or(&empty);
    let mut types = HashMap::new();
    let mut result = Vec::new();
    for (key, value) in entries {
        let Ok(packed) = key.trim().parse::<i32>() else {
            continue;
        };
        let name = value.trim();
        if packed <= 0 || name.is_empty() {
            continue;
        }
        let spec = types.entry(name).or_insert_with(|| {
            rules.get(name, "IsAnimated")?;
            let fields = section_map(rules, name);
            if !flag_yes(lighting::rules_get(&fields, "IsAnimated")) {
                return None;
            }
            let object = resolve_object_art(art, name, Kind::Terrain, &fields);
            let file = resolve_shp(lib, &object, &theater)?;
            let bytes = lib.read(&file).ok()?;
            // Animated terrain has one shadow for each body frame. Whether
            // the renderer shows the shadow does not change the play time.
            let frames = u16::try_from(Shp::parse(&bytes).ok()?.frame_count() / 2).ok()?;
            let rate = rules
                .get(name, "AnimationRate")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or_default();
            let probability = rules
                .get(name, "AnimationProbability")
                .map(str::trim)
                .and_then(|s| {
                    let value = s.trim_end_matches('%').parse::<f64>().ok()?;
                    value.is_finite().then_some(if s.ends_with('%') {
                        (value / 100.0) as f32
                    } else {
                        value as f32
                    })
                })
                .unwrap_or_default();
            Some(TerrainAnimation {
                x: 0,
                y: 0,
                frames,
                rate,
                probability,
                spawns_tiberium: flag_yes(lighting::rules_get(&fields, "SpawnsTiberium")),
            })
        });
        if let Some(clip) = *spec {
            result.push(TerrainAnimation {
                x: packed % 1000,
                y: packed / 1000,
                ..clip
            });
        }
    }
    result
}
