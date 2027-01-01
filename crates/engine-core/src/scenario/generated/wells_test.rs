//! A copy with no initial minerals isolates terrain production from normal
//! spreading. Imported rules, theater artwork and animation rates stay intact.
use crate::{config::parse_from, library::Library, map_export, scenario};
use rera21_match::battle::{BattleResponse, Request, mineral_base_for_id, mineral_image_range};
use rera21_profiles::seats::RandomMap;
use std::collections::BTreeSet;
use std::path::PathBuf;

type Cell = (i32, i32);

fn nearby((x, y): Cell, (a, b): Cell) -> bool {
    x.abs_diff(a).max(y.abs_diff(b)) == 1
}

#[test]
#[ignore = "requires both profiles in RERA21_GAME_DIR"]
fn mounted_wells_seed_mineable_gold_after_export() {
    let root = std::env::var_os("RERA21_GAME_DIR").expect("set RERA21_GAME_DIR");
    for profile in ["ra2", "yuri"] {
        for snow in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut lib = Library::open(&[PathBuf::from(&root)], profile).unwrap();
            let recipe = RandomMap {
                snow,
                ..RandomMap::new(2, 71)
            };
            let id = recipe.name();
            let args = [
                "--direct".to_owned(),
                format!("--profile={profile}"),
                format!("--map={id}"),
                "--seed=71".to_owned(),
            ];
            let mut cfg = parse_from(args, Some(root.clone())).unwrap();
            cfg.setup.rows[0].start = 1;
            cfg.setup.rows[1].start = 2;
            cfg.setup.unit_count = 0;
            lib.select_side(cfg.faction).unwrap();
            let mut scene = scenario::generate(&lib, &id).unwrap();
            let sections = scenario::load_rules_sections(&lib, profile).unwrap();
            let gold = mineral_image_range(scenario::mineral_image(Some(&sections), 0).1)
                .unwrap()
                .0;
            let is_well = |name: &str| {
                scenario::section_field(Some(&sections), name, "SpawnsTiberium")
                    .is_some_and(|v| v.eq_ignore_ascii_case("yes"))
            };
            let wells: BTreeSet<_> = scene
                .terrain
                .iter()
                .filter(|(_, name)| is_well(name))
                .map(|(p, _)| *p)
                .collect();
            assert_eq!(wells.len(), 2 * recipe.players);
            let (sx, sy) = scene.map.waypoints[&0];
            let well = *wells
                .iter()
                .min_by_key(|(x, y)| x.abs_diff(sx) + y.abs_diff(sy))
                .unwrap();
            for &p in &wells {
                assert!(!scene.map.overlays.iter().any(|o| (o.rx, o.ry) == p));
                let ring =
                    scene.map.overlays.iter().filter(|o| {
                        nearby(p, (o.rx, o.ry)) && mineral_base_for_id(o.id) == Some(gold)
                    });
                assert_eq!(ring.count(), 8, "{profile} {id} {p:?}");
            }
            let bound = |s: &rera21_match::battle::BattleSession| {
                s.terrain_animations()
                    .filter_map(|(x, y, n)| (n > 0 && wells.contains(&(x, y))).then_some((x, y)))
                    .collect::<BTreeSet<_>>()
            };
            let opening = scenario::load(&mut lib, &mut cfg).unwrap();
            assert_eq!(bound(&opening.session), wells, "{profile} {id}");
            drop(opening);
            scene
                .map
                .overlays
                .retain(|o| mineral_base_for_id(o.id).is_none());
            // Keep the near well alone. An idle miner can otherwise drive to a
            // second source before the monitored one has animated even once.
            scene
                .terrain
                .retain(|(p, _)| !wells.contains(p) || *p == well);
            let bytes = map_export::encode(
                &scene.map,
                &scene.preview,
                &scene.terrain,
                &scene.occupants,
                "Mineral test",
            )
            .unwrap();
            let map = "wells-test.mpr";
            std::fs::write(dir.path().join(map), bytes).unwrap();
            cfg.map = map.into();
            let mut lib =
                Library::open(&[PathBuf::from(&root), dir.path().to_path_buf()], profile).unwrap();
            lib.select_side(cfg.faction).unwrap();
            let mut truck = 0;
            let truck_type = scenario::section_field(Some(&sections), "General", "HarvesterUnit")
                .unwrap()
                .split(',')
                .next()
                .unwrap()
                .trim();
            let mut session = scenario::load_with_roster(&mut lib, &mut cfg, |req| {
                truck = req.units.iter().map(|u| u.id).max().unwrap() + 1;
                let mut miner = scenario::unit_dto(
                    truck,
                    0,
                    scenario::KIND_TANK,
                    well.0 + (sx - well.0).signum() * 2,
                    well.1 + (sy - well.1).signum() * 2,
                );
                miner.type_id = Some(truck_type.into());
                req.units.push(miner);
            })
            .unwrap()
            .session;
            assert_eq!(
                bound(&session),
                BTreeSet::from([well]),
                "{profile} exported {id}"
            );
            let slot = session
                .terrain_animations()
                .position(|(x, y, _)| (x, y) == well)
                .unwrap();
            let mut seeded = None;
            let mut collected = None;
            for _ in 0..5000 {
                let last = session.terrain_animation_frame(slot).unwrap();
                let BattleResponse::State { tick, .. } = session.step_while(1, &[], || true) else {
                    panic!("failed step")
                };
                let current = session.terrain_animation_frame(slot).unwrap();
                let mut found = None;
                session.drain_mineral_updates(|x, y, kind, data| {
                    if nearby(well, (x, y))
                        && kind.and_then(mineral_base_for_id) == Some(gold)
                        && data == Some(3)
                    {
                        found = Some((x, y));
                    }
                });
                if seeded.is_none()
                    && let Some((x, y)) = found
                {
                    assert!(last > 0 && current == 0, "{profile} {id} {last}->{current}");
                    seeded = Some((tick, x, y));
                    let reply = session.dispatch(Request::Gather {
                        ids: vec![truck],
                        x,
                        y,
                    });
                    assert!(
                        matches!(reply, BattleResponse::State { .. }),
                        "{profile} {id} gather failed"
                    );
                }
                if let Some(m) = session.miner_view(truck)
                    && m.ore > 0
                {
                    assert_eq!(m.gems, 0);
                    collected = Some((tick, m.ore));
                    break;
                }
                let _ = session.drain_life_events();
                session.finish_feedback_frame();
            }
            eprintln!(
                "{profile} {id} source={well:?} deposit={seeded:?} miner={truck_type} cargo={collected:?}"
            );
            assert!(seeded.is_some() && collected.is_some(), "{profile} {id}");
        }
    }
}
