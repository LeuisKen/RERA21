use super::*;
use crate::scenario::generated::{Budget, Library, RandomMap, theater_ini};
use rera21_assets::tmp::Tmp;
use rera21_match::battle::ramp_rise;
use std::collections::BTreeMap;

#[test]
fn random_landscape_hill_seams_agree_with_movement_heights() {
    let mut rng = Random::from_seed(154);
    let mut shapes = [false; 13];
    for _ in 0..256 {
        let hill = Knoll::draw_axes(&mut rng, 2);
        for y in -hill.south..hill.south {
            for x in -hill.east..hill.east {
                let (base, grade) = hill.facet(x, y);
                shapes[usize::from(grade)] = true;
                for (i, j) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    let rise = ramp_rise(grade as u8, 256 * i - 128, 256 * j - 128);
                    let difference = hill.vertex(x + i, y + j) - base;
                    assert!((rise - 104 * i32::from(difference)).abs() <= 1);
                }
            }
        }
    }
    assert!(shapes.into_iter().all(|used| used));
}

#[test]
fn random_landscape_relief_respects_safe_cells_and_is_reproducible() {
    for players in [2, 12, 160] {
        let r = RandomMap {
            water: 0,
            woods: 0,
            ..RandomMap::new(players, 91)
        };
        let mut first = Plan::new(r, Budget::STOCK);
        let mut second = Plan::new(r, Budget::STOCK);
        let original = first.cells.clone();
        first.raise_cliffs(0);
        first.sculpt(0);
        assert!(first.cells.iter().all(|c| c.rise == 0 && c.incline == 0));
        first.raise_cliffs(2);
        second.raise_cliffs(2);
        first.sculpt(2);
        second.sculpt(2);
        assert!(first.cells.iter().any(|c| c.rise != 0));
        for ((left, right), saved) in first.cells.iter().zip(second.cells).zip(original) {
            assert_eq!((left.rise, left.incline), (right.rise, right.incline));
            if saved.protected || saved.tree || saved.stages != 0 || saved.ground != Ground::Clear {
                assert_eq!((left.rise, left.incline), (0, 0));
            }
        }
    }
}

#[test]
fn random_landscape_relief_fits_between_coast_and_start() {
    for n in [2, 12] {
        for seed in [0, 1, 27, 71, 197] {
            let plan = Plan::new(
                RandomMap {
                    geography: Geography::Islands,
                    water: 2,
                    hills: 2,
                    ..RandomMap::new(n, seed)
                },
                Budget::STOCK,
            );
            assert!(
                plan.cells.iter().any(|c| c.incline != 0),
                "seats {n} seed {seed}"
            );
            for tile in plan.cells {
                if tile.incline != 0 || tile.rise != 0 {
                    assert!(
                        tile.protected
                            && !tile.tree
                            && tile.stages == 0
                            && tile.ground == Ground::Clear
                    );
                }
            }
        }
    }
}

#[test]
fn random_landscape_keeps_mountains_and_districts_together() {
    for (players, seed, geography) in [
        (12, 71, Geography::River),
        (12, 197, Geography::Continent),
        (160, 71, Geography::River),
        (160, 197, Geography::Islands),
    ] {
        let plan = Plan::new(
            RandomMap {
                geography,
                snow: seed == 197,
                water: if seed == 197 { 2 } else { 1 },
                hills: 2,
                towns: 2,
                technology: 2,
                ..RandomMap::new(players, seed)
            },
            Budget::STOCK,
        );
        assert!(!plan.lots.is_empty());
        if geography == Geography::Islands {
            for &(x, y) in plan.layout.starts.values() {
                let summit = (-ISLAND_RADIUS..=ISLAND_RADIUS).any(|offset| {
                    let extent = ISLAND_RADIUS - offset.abs();
                    (-extent..=extent).any(|across| {
                        let (u, v) = (x + offset, y + across);
                        plan.visible(u, v) && plan.cells[plan.packed_cell(u, v)].rise >= 3
                    })
                });
                assert!(summit);
            }
        } else {
            assert!(plan.cells.iter().any(|p| p.rise == LEDGE));
            assert!(plan.cells.iter().any(|p| p.incline >= CUT));
        }
        for p in plan.cells {
            if p.rise != 0 || p.incline != 0 {
                assert!(
                    p.ground == Ground::Clear
                        && p.stages == 0
                        && p.paving.unpaved()
                        && p.protected
                        && !p.tree
                );
            }
        }
    }
}

#[test]
fn random_landscape_relief_requires_real_tile_sets() {
    let ini = Ini::parse(b"[General]\nRampBase=0\nCliffSet=1\nCliffRamps=2\n[TileSet0000]\nTilesInSet=20\n[TileSet0001]\nTilesInSet=0\n[TileSet0002]\nTilesInSet=10\n").unwrap();
    let sets = ini.tile_sets();
    assert_eq!(resolve_grade(&ini, &sets, 12), Ok((11, 0)));
    assert!(resolve_grade(&ini, &sets, WALL + 16).is_err());
    assert!(resolve_grade(&ini, &sets, 0).is_err());
    assert_eq!(resolve_grade(&ini, &sets, CUT + 16 * 3 + 9), Ok((22, 9)));
}

#[test]
#[ignore = "requires both game profiles in RERA21_GAME_DIR"]
fn mounted_random_landscape_relief_matches_tmp_shapes_and_subtiles() {
    let root = std::path::PathBuf::from(std::env::var_os("RERA21_GAME_DIR").unwrap());
    let mut plan = Plan::new(RandomMap::new(2, 991), Budget::STOCK);
    let mut rng = Random::from_seed(71);
    let mid = (plan.view.map.0, plan.view.map.1);
    let mut grades = BTreeMap::new();
    let mut layouts = Vec::new();
    for _ in 0..48 {
        plan.cells.fill(Default::default());
        let (w, h) = (rng.range_i32(8, 14), rng.range_i32(8, 14));
        let seed = rng;
        plan.ledge_with_access(mid, w, h, &mut rng);
        layouts.push((w, h, seed));
        for cell in &plan.cells {
            if cell.incline >= WALL
                && let Some(old) = grades.insert(cell.incline, cell.rise)
            {
                assert_eq!(old, cell.rise);
            }
        }
    }
    for i in 1..=12 {
        grades.insert(i, 0);
    }
    for profile in ["ra2", "yuri"] {
        let mut lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
        for (theater, ext) in [("TEMPERATE", "tem"), ("SNOW", "sno")] {
            lib.select_theater(theater).unwrap();
            let ini = theater_ini(&lib, profile, theater).unwrap();
            let sets = ini.tile_sets();
            let mut grades_to_ramps = BTreeMap::new();
            for (&code, &rise) in &grades {
                let (i, sub) = resolve_grade(&ini, &sets, code).unwrap();
                let set = sets
                    .iter()
                    .find(|set| (set.first..set.first + set.count).contains(&i))
                    .unwrap();
                let name = format!("{}{:02}.{ext}", set.file, i - set.first + 1);
                let tmp = Tmp::parse(&lib.read(&name).unwrap()).unwrap();
                let tile = tmp.tiles[sub].as_ref().unwrap();
                assert_eq!(tile.height, rise, "{profile} {name} sub {sub}");
                if tile.terrain == 13 {
                    grades_to_ramps.insert(code, tile.ramp);
                }
                if code < WALL {
                    assert_eq!(tile.ramp, u8::try_from(code).unwrap());
                } else if code < CUT {
                    assert_eq!(tile.terrain, 15);
                }
            }
            for &(w, h, mut seed) in &layouts {
                plan.ledge_with_access(mid, w, h, &mut seed);
                let lanes = |east: bool| {
                    let (length, depth, grade) = if east { (h, w, 3) } else { (w, h, 4) };
                    (1..length - 1)
                        .filter(|&along| {
                            (0..4).all(|step| {
                                let across = depth - 2 + step;
                                let (x, y) = if east {
                                    (across, along)
                                } else {
                                    (along, across)
                                };
                                let c = plan.cells[plan.packed_cell(mid.0 + x, mid.1 + y)];
                                c.rise == 3 - step as u8
                                    && grades_to_ramps.get(&c.incline) == Some(&grade)
                            })
                        })
                        .count()
                };
                assert!(
                    (2..=4).contains(&(lanes(true) + lanes(false))),
                    "{profile} {theater} blocked approach"
                );
            }
        }
    }
}
