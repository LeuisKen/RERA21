use super::*;
use crate::scenario::generated::landscape::Budget;
use rera21_profiles::seats::{Geography, RandomMap, SOLO_MAX_SEATS};

/// Count only the corridors reserved before trees and settlements. A pass
/// through unreserved cells could disappear under different vegetation.
fn walkable_bank(plan: &Plan, decks: bool) -> Vec<bool> {
    let mut open = plan
        .cells
        .iter()
        .map(|c| {
            c.protected && !c.tree && !matches!(c.ground, Ground::Shore(..) | Ground::Water(..))
        })
        .collect::<Vec<_>>();
    for &((x, y), _) in &plan.huts {
        let i = plan.packed_cell(x, y);
        assert!(open[i] && plan.cells[i].stages == 0);
        open[i] = false;
    }
    if decks {
        for o in &plan.spans {
            let i = plan.packed_cell(o.rx, o.ry);
            assert!(plan.cells[i].protected && plan.cells[i].stages == 0 && !plan.cells[i].tree);
            open[i] = true;
        }
    }
    let start = plan.layout.starts[&0];
    let mut seen = vec![false; open.len()];
    let mut wave = vec![start];
    seen[plan.packed_cell(start.0, start.1)] = true;
    while let Some((x, y)) = wave.pop() {
        for next in [(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)] {
            if !plan.visible(next.0, next.1) {
                continue;
            }
            let index = plan.packed_cell(next.0, next.1);
            if !seen[index] && open[index] {
                seen[index] = true;
                wave.push(next);
            }
        }
    }
    seen
}

#[test]
fn random_river_requires_a_deck_and_connects_all_starts_and_mines() {
    for players in [2, 3, 8, 12, 30, 64, SOLO_MAX_SEATS] {
        for water in 0..=2 {
            let recipe = RandomMap {
                geography: Geography::River,
                woods: 2,
                ore: 2,
                water,
                snow: water == 1,
                ..RandomMap::new(players, (players as u32).wrapping_mul(0x9e3779b9))
            };
            let plan = Plan::new(recipe, Budget::STOCK);
            let cut = walkable_bank(&plan, false);
            let joined = walkable_bank(&plan, true);
            let mut cells = plan
                .layout
                .starts
                .values()
                .map(|&(x, y)| plan.packed_cell(x, y));
            assert!(cells.clone().any(|i| !cut[i]));
            assert!(cells.all(|i| joined[i]));
            assert!(
                plan.cells
                    .iter()
                    .enumerate()
                    .all(|(i, c)| c.stages == 0 || joined[i])
            );
        }
    }
}

#[test]
fn random_river_writes_complete_cross_sections_and_pairs_the_huts() {
    let recipe = RandomMap {
        geography: Geography::River,
        ..RandomMap::new(SOLO_MAX_SEATS, u32::MAX)
    };
    let plan = Plan::new(recipe, Budget::STOCK);
    let repeat = Plan::new(
        RandomMap {
            snow: true,
            ..recipe
        },
        Budget::STOCK,
    );
    assert_eq!(plan.spans, repeat.spans);
    assert_eq!(plan.huts, repeat.huts);
    assert!(plan.huts.len() >= 4);
    let (spans, remainder) = plan.spans.as_chunks::<3>();
    assert!(remainder.is_empty());
    let mut ends = plan.huts.iter();
    for lanes in spans {
        let middle = &lanes[1];
        let along_x = matches!(middle.id, 74..=77 | 92 | 94);
        assert!(along_x || matches!(middle.id, 83..=86 | 96 | 98));
        for (n, lane) in lanes.iter().enumerate() {
            let offset = n as i32 - 1;
            let (dx, dy) = if along_x { (0, offset) } else { (offset, 0) };
            assert_eq!(
                (lane.rx, lane.ry, lane.id, lane.data),
                (middle.rx + dx, middle.ry + dy, middle.id, n as u8)
            );
            assert!((0..512).contains(&lane.rx) && (0..512).contains(&lane.ry));
        }
        if middle.id >= 92 {
            let &((hx, hy), _) = ends.next().unwrap();
            assert!(hx.abs_diff(middle.rx).max(hy.abs_diff(middle.ry)) <= 3);
        }
    }
    assert!(ends.next().is_none());
}

#[test]
fn random_river_resolves_repair_huts_from_registered_rules() {
    let mut huts = [((3, 4), String::new())];
    let mut rules = Sections::from([
        ("BuildingTypes".into(), vec![("0".into(), "Station".into())]),
        (
            "Depot".into(),
            vec![("BridgeRepairHut".into(), "yes".into())],
        ),
        (
            "Station".into(),
            vec![("BridgeRepairHut".into(), "no".into())],
        ),
    ]);
    assert!(bind_huts(&mut huts, &rules).is_err());
    rules
        .get_mut("Station")
        .unwrap()
        .push(("bridgerepairhut".into(), "true".into()));
    bind_huts(&mut huts, &rules).unwrap();
    assert_eq!(huts[0].1, "Station");
}

#[test]
#[ignore = "requires both profiles in RERA21_GAME_DIR"]
fn mounted_random_landscape_river_binds_three_lanes_and_repair_huts() {
    use crate::{config::parse_from, library::Library, scenario::load};
    let root = std::env::var_os("RERA21_GAME_DIR").unwrap();
    for profile in ["ra2", "yuri"] {
        for (players, snow) in [(12, false), (SOLO_MAX_SEATS, true)] {
            let recipe = RandomMap {
                geography: Geography::River,
                water: u8::from(snow) * 2,
                hills: 2,
                towns: 1,
                snow,
                ..RandomMap::new(players, 71)
            };
            let mut cfg = parse_from(
                [
                    "--direct".into(),
                    format!("--profile={profile}"),
                    format!("--map={}", recipe.name()),
                    "--seed=22".into(),
                ],
                Some(root.clone()),
            )
            .unwrap();
            let mut lib = Library::open(&cfg.roots, profile).unwrap();
            lib.select_side(cfg.faction).unwrap();
            let plan = Plan::new(recipe, Budget::read(&lib, profile));
            let scenario = load(&mut lib, &mut cfg).unwrap();
            assert_eq!(scenario.land.missing, 0);
            assert_eq!(scenario.session.skirmish_census().len(), players);
            assert!(!plan.spans.is_empty() && !plan.huts.is_empty());
            for o in &plan.spans {
                assert_eq!(scenario.session.bridge_height(o.rx, o.ry), Some(0));
                if o.data == 1 {
                    assert_eq!(
                        scenario.session.bridge_overlay(o.rx, o.ry),
                        Some((u16::from(o.id), 1, true))
                    );
                }
            }
            for &((x, y), _) in &plan.huts {
                assert_eq!(
                    scenario.land.site_size(x, y),
                    Some((1, 1)),
                    "{profile} {players} missing hut at {x},{y}"
                );
            }
            eprintln!(
                "{profile} {} bridges={} lanes={} huts={}",
                recipe.name(),
                plan.huts.len() / 2,
                plan.spans.len(),
                plan.huts.len()
            );
        }
    }
}
