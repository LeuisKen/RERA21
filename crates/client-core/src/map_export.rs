//! Freeze a generated skirmish into a standalone map for another installation.
use rera21_assets::map::{Map, NeutralRoster, Preview, encode_populated_map};
use rera21_profiles::seats::SOLO_MAX_SEATS;
use std::path::Path;

pub(crate) fn encode(
    map: &Map,
    preview: &Preview,
    terrain: &[((i32, i32), String)],
    occupants: &NeutralRoster,
    name: &str,
) -> Result<Vec<u8>, String> {
    if map.waypoints.len() > SOLO_MAX_SEATS {
        return Err("too many skirmish starts".into());
    }
    encode_populated_map(map, preview, terrain, occupants, name)
}

/// Publish only after the entire map is written, without replacing a file
/// even if another process creates it after the save dialog closes.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.file_name().is_none() {
        return Err("Choose a map filename".into());
    }
    let Some(ext) = path.extension() else {
        return crate::map_store::publish(&path.with_extension("map"), bytes);
    };
    if !ext.to_str().is_some_and(|ext| {
        ["map", "mpr", "yrm"]
            .iter()
            .any(|suffix| ext.eq_ignore_ascii_case(suffix))
    }) {
        return Err("Choose a .map, .mpr or .yrm filename".into());
    }
    crate::map_store::publish(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{library::Library, scenario::generate, terrain::Terrain};
    use rera21_assets::{
        ini::Ini,
        map::{exported_seats, preview_with_name},
    };
    use rera21_profiles::seats::{CLASSIC_MAX_SEATS, RandomMap};

    #[test]
    fn write_new_keeps_existing_maps_and_defaults_to_map() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["北岸.map", "inland.MpR", "lake.yrm", "forest"] {
            let path = dir.path().join(name);
            let target = if name == "forest" {
                dir.path().join("forest.map")
            } else {
                path.clone()
            };
            write_new(&path, b"first").unwrap();
            assert!(write_new(&path, b"second").is_err());
            assert!(write_new(&target, b"third").is_err());
            assert_eq!(std::fs::read(target).unwrap(), b"first");
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 4);
    }

    #[test]
    fn write_new_refuses_other_extensions_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["rules.ini", "level.map.exe", "game.mix", "level."] {
            assert!(write_new(&dir.path().join(name), b"ignored").is_err());
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    #[ignore = "requires standard maps and archives in RERA21_ASSETS"]
    fn mounted_random_map_exports_round_trip_both_theaters_and_profiles() {
        let root = std::path::PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        for profile in ["ra2", "yuri"] {
            let mut lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
            for players in [CLASSIC_MAX_SEATS, SOLO_MAX_SEATS] {
                for snow in [false, true] {
                    let recipe = RandomMap {
                        snow,
                        woods: 2,
                        ..RandomMap::new(players, 32123)
                    };
                    let id = recipe.name();
                    let generated = generate(&lib, &id).unwrap();
                    let title = format!("{profile} · {players}");
                    let bytes = encode(
                        &generated.map,
                        &generated.preview,
                        &generated.terrain,
                        &generated.occupants,
                        &title,
                    )
                    .unwrap();
                    assert_eq!(exported_seats(&bytes), Some(players));
                    let (image, caption) = preview_with_name(&bytes).unwrap();
                    assert_eq!(caption.as_deref(), Some(title.as_str()));
                    assert!(image == generated.preview, "{profile} {id} preview");
                    let (map, name) = Map::parse_with_name(&bytes).unwrap();
                    assert_eq!(name, caption);
                    assert_eq!(map.theater, if snow { "SNOW" } else { "TEMPERATE" });
                    assert_eq!(map.waypoints, generated.map.waypoints);
                    assert!(!map.overlays.is_empty());
                    assert!(
                        map.overlays == generated.map.overlays,
                        "{profile} {id} overlays"
                    );
                    assert!(map == generated.map, "{profile} {id} grid");
                    let ini = Ini::parse(&bytes).unwrap();
                    let trees = ini.section("Terrain").unwrap();
                    assert!(!trees.is_empty());
                    assert_eq!(trees.len(), generated.terrain.len());
                    for ((cell, kind), ((x, y), expected)) in trees.iter().zip(&generated.terrain) {
                        assert_eq!(cell.parse::<i32>().unwrap(), y * 1000 + x);
                        assert_eq!(kind, expected);
                    }
                    let outside = map
                        .overlays
                        .iter()
                        .filter(|o| o.rx >= 512 || o.ry >= 512)
                        .count();
                    assert_eq!(outside > 0, players > CLASSIC_MAX_SEATS);
                    eprintln!(
                        "{profile} {id} bytes={} starts={} tiles={} trees={} overlays={} outside={outside}",
                        bytes.len(),
                        map.waypoints.len(),
                        map.tiles.len(),
                        trees.len(),
                        map.overlays.len()
                    );
                    lib.select_theater(&map.theater).unwrap();
                    let land = Terrain::load(&lib, profile, map).unwrap();
                    for &(x, y) in land.map.waypoints.values() {
                        assert!(land.in_playable(x, y), "{profile} {id} ({x},{y})");
                    }
                }
            }
        }
    }
}
