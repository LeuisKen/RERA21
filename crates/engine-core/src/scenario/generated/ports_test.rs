//! Formal checks that every island start on a temperate archipelago recipe
//! still owns a real naval-yard pad on the generated [`Terrain`], inside the
//! rules adjacency budget, and on water that reaches the outer sea.
use super::{materialize, validate_land};
use crate::library::Library;
use crate::scenario::{load_art_sections_optional, load_rules_sections, section_field};
use crate::terrain::{SURFACE_WATER, Terrain};
use rera21_match::mission::Sections;
use rera21_match::rules::parse_foundation_size;
use rera21_profiles::seats::{Geography, RandomMap};
use std::collections::{HashMap, VecDeque};

const SAMPLE: &str = "rmg-v3-160-71-0111100.rmg";
/// Capacity used for the small-field run of the same geography flags.
const SMALL_ROSTER: usize = 2;
use crate::scenario::{BASE_FOOTPRINT as YARD_EDGE, mcv_pad_top_left};

fn shrink_roster(id: &str, players: usize) -> RandomMap {
    let mut recipe = RandomMap::parse(id).expect("canonical regional recipe");
    assert_eq!(recipe.geography, Geography::Islands);
    assert!(!recipe.snow);
    recipe.players = players;
    recipe
}

fn dock_radius(rules: &Sections) -> i32 {
    section_field(Some(rules), "General", "AINavalYardAdjacency")
        .and_then(|raw| raw.trim().parse().ok())
        .filter(|&n: &i32| n >= 0)
        .unwrap_or(20)
}

fn naval_pad_size(rules: &Sections, art: Option<&Sections>) -> (i32, i32) {
    let listed = section_field(Some(rules), "AI", "BuildNavalYard").expect("naval yard catalogue");
    let mut span = None;
    for name in listed.split(',') {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let image = section_field(Some(rules), name, "Image").unwrap_or(name);
        let text = section_field(Some(rules), name, "Foundation")
            .or_else(|| art.and_then(|ini| section_field(Some(ini), image, "Foundation")))
            .or_else(|| art.and_then(|ini| section_field(Some(ini), name, "Foundation")))
            .unwrap_or("");
        let size = parse_foundation_size(text)
            .unwrap_or_else(|| panic!("{name} missing a usable Foundation (looked up {image})"));
        match span {
            None => span = Some(size),
            Some(prev) => assert_eq!(prev, size, "naval yards disagree on footprint"),
        }
    }
    span.expect("AI BuildNavalYard names at least one shipyard")
}

fn yard_can_reach(yard: (i32, i32), yard_span: (i32, i32), dock: (i32, i32), reach: i32) -> bool {
    let cx = 2 * yard.0 + yard_span.0;
    let cy = 2 * yard.1 + yard_span.1;
    let dx = i64::from(2 * dock.0 + 1 - cx);
    let dy = i64::from(2 * dock.1 + 1 - cy);
    dx * dx + dy * dy <= (2 * i64::from(reach)).saturating_pow(2)
}

fn open_sea_cell(land: &Terrain, x: i32, y: i32) -> bool {
    land.in_playable(x, y) && {
        let (surface, open) = land.surface_tile(x, y);
        surface == SURFACE_WATER && open
    }
}

/// Flood a single outer ocean. A separate bay touching another edge cannot
/// satisfy this check unless ships can reach it from the same ocean.
fn mark_outer_sea(land: &Terrain) -> (HashMap<(i32, i32), usize>, Vec<bool>) {
    let mut at = HashMap::new();
    let mut cells = Vec::new();
    for tile in &land.map.tiles {
        let key = (tile.rx, tile.ry);
        if at.contains_key(&key) {
            continue;
        }
        at.insert(key, cells.len());
        cells.push(key);
    }
    let mut ocean = vec![false; cells.len()];
    let mut queue = VecDeque::new();
    let view = land.view();
    for (i, &(x, y)) in cells.iter().enumerate() {
        if !open_sea_cell(land, x, y) {
            continue;
        }
        let on_rim = !view.contains(x - 1, y, 0, 0)
            || !view.contains(x + 1, y, 0, 0)
            || !view.contains(x, y - 1, 0, 0)
            || !view.contains(x, y + 1, 0, 0)
            || !land.in_playable(x - 1, y)
            || !land.in_playable(x + 1, y)
            || !land.in_playable(x, y - 1)
            || !land.in_playable(x, y + 1);
        if on_rim {
            ocean[i] = true;
            queue.push_back(i);
            break;
        }
    }
    while let Some(i) = queue.pop_front() {
        let (x, y) = cells[i];
        for next in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
            let Some(&j) = at.get(&next) else {
                continue;
            };
            if ocean[j] || !open_sea_cell(land, next.0, next.1) {
                continue;
            }
            ocean[j] = true;
            queue.push_back(j);
        }
    }
    (at, ocean)
}

fn pad_on_outer_sea(
    land: &Terrain,
    at: &HashMap<(i32, i32), usize>,
    ocean: &[bool],
    origin: (i32, i32),
    span: (i32, i32),
) -> bool {
    let (w, h) = (span.0 + 2, span.1 + 2);
    (0..h).all(|dy| {
        (0..w).all(|dx| {
            let cell = (origin.0 + dx, origin.1 + dy);
            at.get(&cell)
                .is_some_and(|&i| ocean[i] && open_sea_cell(land, cell.0, cell.1))
        })
    })
}

fn each_island_has_harbor(land: &Terrain, pad: (i32, i32), reach: i32) {
    let (at, ocean) = mark_outer_sea(land);
    assert!(
        ocean.iter().any(|&wet| wet),
        "archipelago terrain produced no rim-connected open water"
    );
    let yard_span = (YARD_EDGE, YARD_EDGE);
    for (&id, &start) in &land.map.waypoints {
        let yard = mcv_pad_top_left(start.0, start.1);
        let found = (-reach..=reach).any(|dy| {
            (-reach..=reach).any(|dx| {
                let dock = (start.0 + dx, start.1 + dy);
                yard_can_reach(yard, yard_span, dock, reach)
                    && pad_on_outer_sea(land, &at, &ocean, dock, pad)
            })
        });
        assert!(
            found,
            "start {} at {:?} has no {}x{} shipyard berth within adjacency {} on outer sea",
            id + 1,
            start,
            pad.0,
            pad.1,
            reach
        );
    }
}

#[test]
fn temperate_island_recipe_keeps_geography_when_roster_shrinks() {
    let recipe = shrink_roster(SAMPLE, SMALL_ROSTER);
    assert_eq!(recipe.players, SMALL_ROSTER);
    assert_eq!(recipe.seed, 71);
    assert_eq!(
        (recipe.snow, recipe.water, recipe.woods, recipe.ore),
        (false, 1, 1, 1)
    );
    assert_eq!(
        (recipe.geography, recipe.hills, recipe.towns),
        (Geography::Islands, 0, 0)
    );
    assert_eq!(
        recipe.name(),
        format!("rmg-v3-{SMALL_ROSTER}-71-0111100.rmg")
    );
}

#[test]
#[ignore = "requires both profiles in RERA21_GAME_DIR"]
fn mounted_island_ports_keep_outer_sea_berths_for_both_profiles() {
    let root = std::path::PathBuf::from(std::env::var_os("RERA21_GAME_DIR").unwrap());
    let recipe = shrink_roster(SAMPLE, SMALL_ROSTER);

    for profile in ["ra2", "yuri"] {
        let mut lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
        let rules = load_rules_sections(&lib, profile).unwrap();
        let art = load_art_sections_optional(&lib, profile);
        let reach = dock_radius(&rules);
        let pad = naval_pad_size(&rules, art.as_ref());
        assert_eq!(pad, (4, 4), "{profile} shipyard foundation");
        assert!(reach > 0, "{profile} AINavalYardAdjacency");

        for selection in [
            recipe,
            RandomMap::parse(SAMPLE).unwrap(),
            RandomMap::parse("rmg-v3-160-197-122212221.rmg").unwrap(),
        ] {
            let id = selection.name();
            let generated = materialize(&id, &lib, profile, &rules).unwrap();
            lib.select_theater(&generated.map.theater).unwrap();
            let land = Terrain::load(&lib, profile, generated.map).unwrap();
            validate_land(&land).unwrap();
            assert_eq!(land.missing, 0, "{profile} {id}");
            assert_eq!(land.map.waypoints.len(), selection.players);
            each_island_has_harbor(&land, pad, reach);
            eprintln!(
                "{profile} {id} pad={}x{} reach={} starts={}",
                pad.0,
                pad.1,
                reach,
                land.map.waypoints.len()
            );
        }
    }
}
