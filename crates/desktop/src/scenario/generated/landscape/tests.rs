use super::*;
use crate::scenario::generated::{configured_preview, materialize, validate_land};
use crate::terrain::{SURFACE_LAND, SURFACE_WATER, Terrain};
use rera21_profiles::seats::SOLO_MAX_SEATS;

fn connected(plan: &Plan) {
    let start = plan.layout.starts[&0];
    let mut reached = vec![false; plan.cells.len()];
    let mut frontier = vec![start];
    reached[plan.packed_cell(start.0, start.1)] = true;
    while let Some((x, y)) = frontier.pop() {
        for (u, v) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
            if !plan.view.contains(u, v, 0, 0) {
                continue;
            }
            let i = plan.packed_cell(u, v);
            let cell = plan.cells[i];
            if reached[i]
                || cell.tree
                || matches!(cell.ground, Ground::Shore(..) | Ground::Water(..))
            {
                continue;
            }
            reached[i] = true;
            frontier.push((u, v));
        }
    }
    for &(x, y) in plan.layout.starts.values() {
        for dx in -6..=6 {
            for dy in -6..=6 {
                let i = plan.packed_cell(x + dx, y + dy);
                assert!(reached[i] && plan.cells[i].stages == 0);
            }
        }
    }
    for (index, cell) in plan.cells.iter().enumerate() {
        if cell.stages > 0 {
            assert!(reached[index] && cell.ground == Ground::Clear && !cell.tree)
        }
    }
}

#[test]
fn random_landscape_connects_every_pad_and_deposit() {
    for players in [2, 3, 8, 12, 30, 64, 159, SOLO_MAX_SEATS] {
        let recipe = RandomMap {
            water: 2,
            woods: 2,
            ore: 2,
            snow: players % 2 == 0,
            ..RandomMap::new(players, players as u32)
        };
        let plan = Plan::new(recipe, Budget::STOCK);
        assert_eq!(plan.layout.starts.len(), players);
        connected(&plan);
        assert!(
            plan.cells
                .iter()
                .any(|c| matches!(c.ground, Ground::Water(..)))
        );
        assert!(plan.cells.iter().any(|c| c.tree));
        assert_eq!(
            plan.cells
                .iter()
                .map(|c| usize::from(c.stages))
                .sum::<usize>(),
            players * Budget::STOCK.max_ore
        );
        assert_eq!(
            plan.preview(),
            configured_preview(&recipe.name(), Budget::STOCK).unwrap()
        );
    }
}

#[test]
fn random_landscape_blends_temperate_beaches_only() {
    let r = RandomMap::new(8, 71);
    let beach = Plan::new(r, Budget::STOCK);
    let snow = Plan::new(RandomMap { snow: true, ..r }, Budget::STOCK);
    assert!(beach.cells.iter().any(|cell| cell.ground == Ground::Fringe));
    for (warm, cold) in beach.cells.iter().zip(&snow.cells) {
        assert!(cold.ground != Ground::Fringe);
        assert_eq!((warm.tree, warm.stages), (cold.tree, cold.stages));
        if matches!(cold.ground, Ground::Water(..) | Ground::Shore(..)) {
            assert!(warm.ground == cold.ground);
        }
    }
}

#[test]
fn random_landscape_controls_do_not_reseed_spawns() {
    let mut recipe = RandomMap {
        water: 0,
        woods: 0,
        ore: 0,
        ..RandomMap::new(8, u32::MAX)
    };
    let open = Plan::new(recipe, Budget::STOCK);
    assert!(
        open.cells
            .iter()
            .all(|c| !c.tree && !matches!(c.ground, Ground::Shore(..) | Ground::Water(..)))
    );
    let mut ore = 0;
    let mut trees = 0;
    for level in 0..=2 {
        recipe.woods = level;
        recipe.ore = level;
        let plan = Plan::new(recipe, Budget::STOCK);
        assert_eq!(open.layout.starts, plan.layout.starts);
        let stages = plan
            .cells
            .iter()
            .map(|cell| usize::from(cell.stages))
            .sum::<usize>();
        let count = plan.cells.iter().filter(|cell| cell.tree).count();
        assert!(stages > ore && (level == 0 || count > trees));
        (ore, trees) = (stages, count);
    }
    recipe.seed = 0;
    assert_ne!(
        open.layout.starts,
        Plan::new(recipe, Budget::STOCK).layout.starts
    );
}

#[test]
fn random_landscape_reads_profile_budget_and_rejects_empty_tile_alias() {
    let values = Budget::from_ini(None);
    assert_eq!(
        (values.min_ore, values.max_ore, values.trees),
        (2500, 5500, 500)
    );
    let ini=Ini::parse(b"[General]\nRMGMinimumTiberium=36\nRMGMaximumTiberium=60\nMaxTrees=0\nWaterSet=0\nClearTile=1\n[TileSet0000]\nTilesInSet=0\n[TileSet0001]\nTilesInSet=1\n").unwrap();
    let sets = ini.tile_sets();
    assert!(tiles(&ini, &sets, "WaterSet", 1).is_err());
    assert_eq!(tiles(&ini, &sets, "ClearTile", 1).unwrap(), 0);
    let plan = Plan::new(RandomMap::new(2, 0), Budget::from_ini(Some(&ini)));
    assert!(plan.cells.iter().all(|cell| !cell.tree));
    assert_eq!(
        plan.cells
            .iter()
            .map(|cell| usize::from(cell.stages))
            .sum::<usize>(),
        2 * 48
    );
}

#[test]
#[ignore = "requires both profiles in RERA21_GAME_DIR"]
fn mounted_random_landscape_matches_preview_and_native_surfaces() {
    let root = std::path::PathBuf::from(std::env::var_os("RERA21_GAME_DIR").unwrap());
    for profile in ["ra2", "yuri"] {
        let mut lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
        let budget = Budget::read(&lib, profile);
        assert_eq!(budget, Budget::STOCK);
        let rules = crate::scenario::load_rules_sections(&lib, profile).unwrap();
        for (players, snow) in [
            (2, false),
            (12, true),
            (SOLO_MAX_SEATS, false),
            (SOLO_MAX_SEATS, true),
        ] {
            let recipe = RandomMap {
                snow,
                water: 2,
                woods: 2,
                ..RandomMap::new(players, 71)
            };
            let id = recipe.name();
            let plan = Plan::new(recipe, budget);
            let Generated {
                map,
                terrain,
                preview,
                ..
            } = materialize(&id, &lib, profile, &rules).unwrap();
            assert_eq!(map.waypoints, preview.waypoints);
            assert_eq!(preview, plan.preview());
            lib.select_theater(&map.theater).unwrap();
            let ext = if snow { "sno" } else { "tem" };
            for kind in tree_types(&rules) {
                assert!(lib.has(&format!("{kind}.{ext}")), "missing {kind}.{ext}");
            }
            let land = Terrain::load(&lib, profile, map).unwrap();
            validate_land(&land).unwrap();
            assert_eq!(land.missing, 0);
            let mut wet = 0;
            for (tile, cell) in land.map.tiles.iter().zip(&plan.cells) {
                let (x, y) = (tile.rx, tile.ry);
                let (surface, open_water) = land.surface_tile(x, y);
                match cell.ground {
                    Ground::Water(..) => {
                        assert_eq!((surface, open_water), (SURFACE_WATER, true));
                        wet += 1;
                    }
                    Ground::Shore(..) => assert!(matches!(land.terrain_byte(x, y), 10 | 14)),
                    _ => assert_eq!(surface, SURFACE_LAND),
                }
            }
            assert!(wet > 0);
            let wells = ore_generators(&rules);
            assert!(!wells.is_empty());
            let mut sources = plan
                .sources
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(sources.len(), 2 * players);
            assert_eq!(
                terrain.len(),
                plan.cells.iter().filter(|p| p.tree).count() + sources.len()
            );
            for &((x, y), ref kind) in &terrain {
                let cell = plan.cells[plan.packed_cell(x, y)];
                if wells.contains(&kind.as_str()) {
                    assert!(sources.remove(&(x, y)));
                    assert_eq!(cell.stages, 0);
                    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        assert!(plan.cells[plan.packed_cell(x + dx, y + dy)].stages > 0);
                    }
                } else {
                    assert!(cell.tree)
                }
            }
            assert!(sources.is_empty());
            assert!(
                land.map
                    .overlays
                    .iter()
                    .all(|o| plan.cells[plan.packed_cell(o.rx, o.ry)].stages == o.data + 1)
            );
            connected(&plan);
            eprintln!(
                "{profile} {id} players={players} water={wet} trees={} ore={} missing={}",
                terrain.len(),
                land.map.overlays.len(),
                land.missing
            );
        }
    }
}

#[test]
fn old_inland_fields_and_empty_fields_have_no_ore_generator() {
    let old = RandomMap::parse("rmg-v2-12-71-0111.rmg").unwrap();
    assert!(Plan::new(old, Budget::STOCK).sources.is_empty());
    let empty = Budget {
        min_ore: 0,
        max_ore: 0,
        trees: 0,
    };
    assert!(Plan::new(RandomMap::new(12, 71), empty).sources.is_empty());
}
