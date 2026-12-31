use super::*;
use crate::{
    config::parse_from,
    map_export,
    scenario::{generate, load},
};

#[test]
#[ignore = "requires both profiles in RERA21_GAME_DIR"]
fn mounted_districts_survive_export_and_load() {
    let root = std::env::var_os("RERA21_GAME_DIR").unwrap();
    for id in [
        "rmg-v3-12-71-011132221.rmg",
        "rmg-v3-12-197-122222221.rmg",
        "rmg-v3-160-71-011132221.rmg",
        "rmg-v3-160-197-122212221.rmg",
        "rmg-v3-160-197-122222221.rmg",
        "rmg-v3-2-71-011112221.rmg",
        "rmg-v3-12-197-122212221.rmg",
    ] {
        for profile in ["ra2", "yuri"] {
            let mut cfg = parse_from(
                [
                    "--direct".into(),
                    format!("--profile={profile}"),
                    format!("--map={id}"),
                    "--seed=71".into(),
                ],
                Some(root.clone()),
            )
            .unwrap();
            let mut lib = Library::open(&cfg.roots, profile).unwrap();
            lib.select_side(cfg.faction).unwrap();
            let scene = generate(&lib, id).unwrap();
            let roster = &scene.occupants;
            let bytes =
                map_export::encode(&scene.map, &scene.preview, &scene.terrain, roster, id).unwrap();
            if let Some(path) = std::env::var_os("RERA21_MAP_SAMPLES") {
                let dir = std::path::PathBuf::from(path).join(profile);
                std::fs::create_dir_all(&dir).unwrap();
                map_export::write_new(&dir.join(id.replace(".rmg", ".map")), &bytes).unwrap();
            }
            let ini = Ini::parse(&bytes).unwrap();
            for (section, items) in roster.placements(&scene.map).unwrap() {
                assert_eq!(ini.section(&section).unwrap_or_default(), items.as_slice());
            }
            let (map, _) = Map::parse_with_name(&bytes).unwrap();
            assert!(map == scene.map, "{profile} {id} grid");
            let loaded = load(&mut lib, &mut cfg).unwrap();
            assert_eq!(loaded.land.missing, 0);
            assert_eq!(loaded.session.skirmish_census().len(), map.waypoints.len());
            let mut pedestrians = 0;
            let mut traffic = 0;
            for (u, _, _) in loaded
                .session
                .skirmish_roster(super::super::sites::SIDE_NEUTRAL)
            {
                match u.kind {
                    super::super::KIND_INFANTRY => pedestrians += 1,
                    super::super::KIND_TANK => traffic += 1,
                    _ => {}
                }
            }
            assert_eq!(
                (pedestrians, traffic),
                (roster.infantry.len(), roster.vehicles.len()),
                "{profile} {id}"
            );
            let missing: Vec<_> = roster
                .structures
                .iter()
                .filter(|((x, y), _)| loaded.land.site_size(*x, *y).is_none())
                .collect();
            eprintln!(
                "{profile} {id} buildings={} vehicles={} infantry={} missing={} bytes={}",
                roster.structures.len(),
                roster.vehicles.len(),
                roster.infantry.len(),
                missing.len(),
                bytes.len()
            );
            assert!(
                missing.is_empty(),
                "{profile} {id} first missing {:?}",
                missing.first()
            );
        }
    }
}
