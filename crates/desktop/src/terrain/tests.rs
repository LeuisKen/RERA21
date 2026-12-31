use super::*;
use crate::canvas::as_pixels;

fn terrain_with_cells(cells: Vec<(i32, i32, u8, u8)>) -> Terrain {
    terrain_with_map(50, 50, [2, 4, 40, 40], cells)
}

fn terrain_with_map(
    width: i32,
    height: i32,
    local: [i32; 4],
    cells: Vec<(i32, i32, u8, u8)>,
) -> Terrain {
    test_terrain_with_map(width, height, local, cells)
}

#[test]
fn ore_spread_static_surface_leaves_live_land_and_overlays_to_the_simulation() {
    use rera21_match::battle::MineralSurface::{Blocked, Source, Spread};
    let mut land = terrain_with_cells((41..50).map(|x| (x, 50, 0, 1)).collect());
    for cell in &mut land.cells {
        cell.allow_tiberium = cell.rx != 42;
        if cell.rx == 43 {
            cell.ramp = 1;
        }
        if cell.rx == 44 {
            cell.terrain = 9;
        }
        if cell.rx == 45 {
            cell.bridge_column = true;
        }
    }
    land.map.overlays.push(rera21_assets::map::Overlay {
        rx: 46,
        ry: 50,
        id: 1,
        data: 0,
    });
    land.map.overlays.push(rera21_assets::map::Overlay {
        rx: 49,
        ry: 50,
        id: 27,
        data: 3,
    });
    let mut mask = vec![true; 100 * 100];
    mask[5047] = false;
    let cells = land.mineral_surface(100, 100, &mask);
    assert_eq!(
        cells[5040..5050],
        [
            Blocked, Spread, Source, Blocked, Spread, Source, Spread, Source, Spread, Spread,
        ]
    );
}

#[test]
fn impact_marks_follow_flat_morphable_tiles_inside_the_map_diamond() {
    let mut land = terrain_with_cells(vec![
        (1, 50, 0, 13),
        (50, 1, 0, 13),
        (75, 75, 0, 13),
        (50, 50, 0, 13),
        (50, 51, 0, TERRAIN_WATER),
        (51, 50, 0, TERRAIN_ROCK1),
        (51, 1, 0, 13),
        (76, 75, 0, 13),
    ]);
    assert!(!land.in_playable(1, 50));
    for (x, y) in [(1, 50), (50, 1), (75, 75), (50, 50), (51, 50)] {
        assert!(land.accepts_impact_mark(x, y));
    }
    for (x, y) in [(51, 1), (76, 75), (50, 49)] {
        assert!(!land.accepts_impact_mark(x, y));
    }
    for (x, y) in [(50, 50), (50, 51)] {
        let i = land.by_cell.get(&(x, y)).unwrap();
        land.cells[i].morphable = false;
        assert!(!land.accepts_impact_mark(x, y));
        land.cells[i].morphable = true;
        land.cells[i].ramp = 1;
        assert!(!land.accepts_impact_mark(x, y));
    }
}

/// The ground without any cache or index: all cells in painter order through
/// the ordinary blit, and one test per depth sample.
fn draw_reference(
    land: &Terrain,
    c: &mut Canvas,
    cam: (i32, i32),
    gain: impl Fn(&Cell) -> Gain,
) -> occlusion::Surface {
    let (width, height) = c.field_size();
    let mut surface = occlusion::Surface::default();
    surface.reset_for(width as usize, c.h);
    c.clear([0, 0, 0, 255]);
    for cell in &land.cells {
        let art = &land.arts[cell.art];
        let (wx, wy) = world_point(cell.rx, cell.ry, i32::from(cell.z));
        let x = wx - cam.0 + ORIGIN_X - (art.ox + art.bw / 2);
        let y = wy - cam.1 + ORIGIN_Y - (art.oy + art.bh / 2);
        // A tile that starts beyond the field does not reach the sidebar.
        if x > width || y > height {
            continue;
        }
        c.blit_gain(&art.image, x, y, gain(cell));
        surface.tile_reference(art, x, y, cell.z);
    }
    surface.finish();
    surface
}

/// Composed theater art: a plain diamond without depth, one with holes, and
/// one with an irregular extension above and beside its diamond.
fn composed_arts() -> [Art; 3] {
    let mut colors = [[0u8; 3]; 256];
    for (i, color) in colors.iter_mut().enumerate() {
        *color = [i as u8, (i * 7) as u8, (255 - i) as u8];
    }
    let palette = Palette { colors };
    [0usize, 1, 2].map(|kind| {
        let (bw, bh) = (60usize, 30usize);
        let mut pixels = vec![0u8; bw * bh];
        let mut z = vec![0u8; bw * bh];
        for (i, (pixel, z)) in pixels.iter_mut().zip(&mut z).enumerate() {
            let (col, row) = (i % bw, i / bw);
            let reach = 2 * (row.min(bh - 1 - row) + 1);
            let inside = (bw / 2 - reach..bw / 2 + reach).contains(&col);
            if inside && (kind != 1 || !(col * 3 + row * 5).is_multiple_of(11)) {
                *pixel = (1 + (i * 13 + kind * 71) % 255) as u8;
            }
            *z = (bh - 1 - row + kind) as u8;
        }
        let (ew, eh) = if kind == 2 { (48, 37) } else { (0, 0) };
        let extra: Vec<u8> = (0..ew * eh)
            .map(|i| if i % 7 < 2 { 0 } else { (i % 251) as u8 })
            .collect();
        let tile = TmpTile {
            x: 0,
            y: 0,
            extra_x: 21,
            extra_y: -24,
            extra_width: ew,
            extra_height: eh,
            height: 0,
            terrain: kind as u8,
            ramp: 0,
            breakable: false,
            radar_left: [0; 3],
            radar_right: [0; 3],
            pixels,
            extra_z: (0..ew * eh).map(|i| (i / ew + i % 5) as u8).collect(),
            extra,
            z: if kind == 0 { Vec::new() } else { z },
        };
        compose_art(bw, bh, &tile, &palette, 1.0).unwrap()
    })
}

fn composed_land() -> Terrain {
    let mut land = terrain_with_cells(
        (6..=44)
            .flat_map(|x| {
                (7..=43).map(move |y| (x, y, ((x * 7 + y * 3) % 4) as u8, ((x + 2 * y) % 3) as u8))
            })
            .collect(),
    );
    let mut arts = composed_arts();
    // The fixture numbers its art in order of appearance.
    arts.sort_by_key(|art| land.arts.iter().position(|old| old.terrain == art.terrain));
    land.arts = arts.into();
    // Cells of a loaded map are in painter order.
    land.cells
        .sort_by_key(|cell| (cell.order, cell.rx, cell.ry));
    land.by_cell = CellIndex::build(&land.cells);
    land.buckets.clear();
    for (i, cell) in land.cells.iter().enumerate() {
        let bucket = land.buckets.entry(bucket_key(cell.rx, cell.ry));
        bucket.or_default().push(i);
    }
    land
}

#[test]
fn opaque_runs_and_depth_spans_match_the_plain_loops_at_every_edge() {
    let mut arts = Vec::from(composed_arts());
    assert!(arts.iter().all(|art| !art.runs.is_empty()));
    // A translucent pixel sends the whole tile through the ordinary blit.
    let mut glass = composed_arts().into_iter().nth(1).unwrap();
    let mut alphas = glass.image.pixels.iter().skip(3).step_by(4);
    let at = alphas.position(|&a| a == 255).unwrap();
    glass.image.pixels[at * 4 + 3] = 140;
    glass.runs = raster::Runs::index(&glass.image);
    assert!(glass.runs.is_empty());
    arts.push(glass);

    let (w, h) = (168 + 70, 50);
    let mut before = Canvas::new();
    before.resize(w, h);
    for (i, byte) in before.pixels.iter_mut().enumerate() {
        *byte = if i % 4 == 3 { 255 } else { (i * 31) as u8 };
    }
    let field = before.field_width();
    for art in &arts {
        let (iw, ih) = (art.image.w as i32, art.image.h as i32);
        let xs = [-iw, 1 - iw, -13, 0, 5, field - 9, w as i32 - 1, w as i32];
        let ys = [-ih, 1 - ih, -11, 0, 3, h as i32 - 1, h as i32];
        for (x, y) in xs.into_iter().flat_map(|x| ys.map(|y| (x, y))) {
            for gain in [
                [4096; 3],
                [4095, 4096, 4097],
                [0; 3],
                [787, 8192, 2048],
                [65535; 3],
            ] {
                let (mut actual, mut expected) = (before.clone(), before.clone());
                art.runs.blit(&mut actual, &art.image, (x, y), gain);
                expected.blit_gain(&art.image, x, y, gain);
                assert!(actual.pixels == expected.pixels, "{gain:?} at {x},{y}");
            }
            let mut actual = occlusion::Surface::default();
            actual.reset_for(field as usize, h);
            let mut expected = actual.clone();
            // The second pass meets samples both above and below its own.
            for (shift, level) in [(0, 2), (7, 1), (-4, 3)] {
                actual.tile(art, x + shift, y, level);
                expected.tile_reference(art, x + shift, y, level);
            }
            actual.finish();
            expected.finish();
            assert!(actual == expected, "depth at {x},{y}");
        }
    }
}

#[test]
fn local_light_and_scrolling_match_an_uncached_ground_pixel_for_pixel() {
    let land = composed_land();
    let mut cache = GroundFrame::default();
    let (mut actual, mut expected) = (Canvas::new(), Canvas::new());
    let plain = [4096; 3];
    let dusk = [2900, 3100, 4300];
    // Cell (25, 25) is close to the centre of this small field.
    let steps = [
        (436, 1140, plain, None::<(i32, i32)>),
        (436, 1140, plain, Some((25, 25))),
        (436, 1140, plain, Some((26, 23))),
        // A lamp out of view, then the same while the view moves.
        (436, 1140, plain, Some((8, 40))),
        (436, 1140, plain, Some((40, 8))),
        (439, 1133, plain, Some((8, 40))),
        (430, 1138, plain, None),
        // A lamp in view while the view moves, and after it stopped.
        (433, 1141, plain, Some((25, 25))),
        (433, 1141, plain, Some((24, 26))),
        (433, 1141, dusk, Some((24, 26))),
        (420, 1150, dusk, Some((24, 26))),
        (420, 1150, dusk, None),
        // Tiles across the sidebar edge and the corners of the field.
        (420, 1150, dusk, Some((27, 23))),
        (420, 1150, dusk, Some((28, 27))),
        (420, 1150, dusk, Some((22, 22))),
        (421, 1150, dusk, Some((22, 28))),
        (421, 1149, plain, Some((22, 28))),
        // Beyond the map and back.
        (4000, 1149, plain, None),
        (421, 1149, plain, Some((25, 25))),
    ];
    for (w, h) in [(168 + 240, 180), (168 + 201, 143)] {
        actual.resize(w, h);
        expected.resize(w, h);
        for (step, &(x, y, ambient, lamp)) in steps.iter().enumerate() {
            let gain = |cell: &Cell| match lamp {
                Some((lx, ly)) if (cell.rx - lx).abs() + (cell.ry - ly).abs() <= 1 => {
                    [6100, 2500, 4096 + 300 * u32::from(cell.z)]
                }
                _ => ambient,
            };
            // Nothing of the previous contents may show through.
            actual.clear([255, 0, 255, 7]);
            cache.paint_lit(
                &mut actual,
                &land,
                (x, y),
                (None, step as u64, w as u64),
                gain,
            );
            let surface = draw_reference(&land, &mut expected, (x, y), gain);
            assert!(
                actual.pixels == expected.pixels,
                "ground diverged in step {step} at width {w}"
            );
            assert!(*cache.surface == surface, "depth diverged in step {step}");
            // The cache itself has to hold the same frame.
            actual.clear([255, 0, 255, 7]);
            cache.paint_lit(
                &mut actual,
                &land,
                (x, y),
                (None, step as u64, w as u64),
                gain,
            );
            assert!(
                actual.pixels == expected.pixels,
                "stale cache in step {step}"
            );
        }
    }
}

#[test]
fn only_tiles_with_another_light_are_drawn_again() {
    let land = composed_land();
    let (cam, field) = ((436, 1140), (240, 180));
    let size = (168 + 240, 180);
    let lit = |x: i32, y: i32| {
        move |cell: &Cell| -> Gain {
            if (cell.rx, cell.ry) == (x, y) {
                [5000; 3]
            } else {
                [4096; 3]
            }
        }
    };
    let tiles = |x: i32, y: i32| land.tiles(field, cam, None, &lit(x, y)).collect::<Vec<_>>();
    let mut gains = vec![[0; 3]; land.cells.len()];
    let dark = tiles(-1, -1);
    assert!(relit_area(&dark, &gains, size).is_some());
    record(&mut gains, &dark);
    assert_eq!(relit_area(&dark, &gains, size), None);
    // Out of view.
    assert_eq!(relit_area(&tiles(8, 40), &gains, size), None);
    let area = |x: i32, y: i32| {
        let index = land.by_cell.get(&(x, y)).unwrap();
        let tile = dark.iter().find(|tile| tile.cell == index).unwrap();
        raster::meet(tile.area, (0, 0, size.0, size.1))
    };
    assert!(area(25, 25).is_some());
    assert_eq!(relit_area(&tiles(25, 25), &gains, size), area(25, 25));
}

#[test]
fn scrolling_ground_matches_clean_redraw_over_edges_and_jumps() {
    let mut land = terrain_with_cells(
        (6..=44)
            .flat_map(|x| (7..=43).map(move |y| (x, y, 0, (x % 3) as u8)))
            .collect(),
    );
    for (i, art) in land.arts.iter_mut().enumerate() {
        art.image = Image::new(49, 26, [86, 140, 172, 155 + 50 * i as u8].repeat(49 * 26));
        art.depth = vec![(i + 1) as u8; 49 * 26].into();
        art.bw = 49;
        art.bh = 26;
    }
    let mut cache = GroundFrame::default();
    let mut actual = Canvas::new();
    let mut expected = Canvas::new();
    let mut prev = None;
    let mut prior_pixels = Vec::new();
    let mut prior_gain = None;
    for (x, y, ambient) in [
        (0, 750, 0),
        (1, 750, 0),
        (1, 750, 0),
        (0, 750, 0),
        (7, 750, 0),
        (7, 738, 0),
        (-14, 752, 0),
        (-44, 722, 0),
        (-44, 722, 650),
        (-44, 722, 1000),
        (-44, 722, 0),
        (0, 750, 0),
        (555, 1200, 0),
        (0, 750, 0),
        (1210, 610, 0),
        (0, 750, 0),
        (44, 722, 650),
        (44, 721, 650),
        (44, 721, 650),
        (44, 722, 1000),
    ] {
        let cam = (x, y);
        let light = if ambient == 0 {
            crate::lighting::FrameLight::default()
        } else {
            crate::lighting::FrameLight::test_ambient(ambient)
        };
        let retained = (prev == Some(cam)).then(|| cache.surface.clone());
        // The fixture is flat. Default lighting and full ambient both have unit gain.
        let gain = light.at(0, 0, 0, crate::lighting::Mode::Full, 0);
        actual.clear([255, 0, 0, 255]);
        cache.paint(&mut actual, &land, cam, light);
        if let Some(before) = retained {
            assert!(std::sync::Arc::ptr_eq(&before, &cache.surface));
            assert_eq!(actual.pixels != prior_pixels, prior_gain != Some(gain));
        }
        prior_pixels.clone_from(&actual.pixels);
        prev = Some(cam);
        prior_gain = Some(gain);
        expected.clear([0, 0, 0, 255]);
        let surface = draw_reference(&land, &mut expected, cam, |cell| {
            light.at(cell.rx, cell.ry, cell.z, crate::lighting::Mode::Full, 0)
        });
        assert!(
            *cache.surface == surface,
            "cached terrain depth drifted at {cam:?}"
        );
        assert!(as_pixels(&expected.pixels).iter().any(|p| p[0] != 0));
        assert!(
            expected.pixels == actual.pixels,
            "ground diverged at {cam:?}"
        );
    }
}

#[test]
fn airborne_body_and_shadow_follow_the_subcell_on_a_slope() {
    let mut land = test_terrain_with_map(12, 12, [0, 0, 12, 12], vec![(5, 5, 2, 0)]);
    let i = land.by_cell.get(&(5, 5)).unwrap();
    land.cells[i].ramp = 17;
    let ((x, y), drop) = crate::motion::infantry_projection(&land, (5, 5), 0., (0., 0.), 500);
    assert_eq!((x, y), (0, 150 - 110));
    assert_eq!((x, y + drop), (0, 150 - 37));
    land.cells[i].ramp = 1;
    for dx in [-95, 0, 100] {
        let offset = (f64::from(dx), 0.);
        let ((x, y), drop) = crate::motion::infantry_projection(&land, (5, 5), 0., offset, 500);
        let floor = 208 + land.rise(5, 5, dx, 0);
        let contact = crate::motion::project_leptons(1280. + offset.0, 1280., f64::from(floor));
        assert_eq!((x, y + drop), contact);
    }
}

#[test]
fn cell_corners_follow_the_ramp_direction_and_height() {
    let mut land = test_terrain_with_map(12, 12, [0, 0, 12, 12], vec![(5, 5, 2, 0)]);
    let i = land.by_cell.get(&(5, 5)).unwrap();
    let base = (0, (10 - 2) * HALF_H);
    for (ramp, lifts) in [
        (0, [0, 0, 0, 0]),
        (1, [0, 15, 15, 0]),
        (2, [0, 0, 15, 15]),
        (3, [15, 0, 0, 15]),
        (4, [15, 15, 0, 0]),
        (5, [0, 0, 15, 0]),
        (15, [30, 15, 0, 15]),
    ] {
        land.cells[i].ramp = ramp;
        assert_eq!(land.surface_corners(5, 5), (base, lifts), "ramp {ramp}");
    }
}

#[test]
fn pointer_column_resolves_the_front_edge_on_a_descending_slope() {
    let mut land = terrain_with_cells(
        (37..=43)
            .flat_map(|x| (37..=43).map(move |y| (x, y, (43 - x) as u8, 0)))
            .collect(),
    );
    for cell in &mut land.cells {
        cell.ramp = 3;
    }
    let (x, y) = world_point(40, 40, 3);
    assert_eq!(land.world(40, 40), (x, y - 8));
    let center = Some(SurfaceCell {
        xy: (40, 40),
        lift: 0,
    });
    let pick = |dx, dy| land.column_contact(x + dx, y + dy, |_, _| None);
    // Both sides touch the raised model. Only the side above lower
    // terrain continues to own the strip in front of the base tile.
    for dx in [-20, 20] {
        assert_ne!(pick(dx, -7), center);
        assert_eq!(pick(dx, -3), center);
        assert_eq!(pick(dx, 1), center);
    }
    assert_ne!(pick(-20, 5), center);
    assert_eq!(pick(20, 11), center);
    assert_eq!(pick(-15, 6), center);
    assert_ne!(pick(-15, 11), center);
}

/// Water with a high bridge of four cells across, numbered from its back.
fn bridge_over_water(along_x: bool) -> (Terrain, impl Fn(i32, i32) -> Option<HighBridge>) {
    let land = terrain_with_cells(
        (30..=50)
            .flat_map(|x| (30..=50).map(move |y| (x, y, 0, TERRAIN_WATER)))
            .collect(),
    );
    let bridge = move |x: i32, y: i32| {
        let across = if along_x { y } else { x } - 38;
        (0..4).contains(&across).then_some(HighBridge {
            along_x: Some(along_x),
            road: across != 0,
        })
    };
    (land, bridge)
}

fn surface(x: i32, y: i32, lift: u8) -> Option<SurfaceCell> {
    Some(SurfaceCell { xy: (x, y), lift })
}

#[test]
fn pointer_on_a_bridge_means_its_road_and_a_removed_bridge_shows_the_water() {
    let (land, bridge) = bridge_over_water(true);
    let (x, y) = land.world(40, 41);
    assert_eq!(land.column_contact(x, y - 60, &bridge), surface(40, 41, 4));
    assert_eq!(
        land.column_contact(x, y - 60, |_, _| None),
        surface(38, 39, 0)
    );
    // The strip at the back carries no road. The view continues behind it.
    let (x, y) = land.world(40, 38);
    assert_eq!(land.column_contact(x, y - 60, &bridge), surface(38, 36, 0));
}

#[test]
fn pointer_on_the_ground_below_a_front_edge_means_the_cell_before_the_bridge() {
    for along_x in [true, false] {
        let (land, bridge) = bridge_over_water(along_x);
        let cell = |along, across| {
            if along_x {
                (along, across)
            } else {
                (across, along)
            }
        };
        let before = cell(40, 42);
        for across in [41, 42] {
            let (x, y) = cell(40, across);
            let (x, y) = land.world(x, y);
            assert_eq!(
                land.column_contact(x, y, &bridge),
                surface(before.0, before.1, 0),
                "along x {along_x}, row {across}"
            );
        }
        // Between the road and the ground of the edge cell there is only the
        // open side of the bridge. It still belongs to the road.
        let edge = cell(40, 41);
        let (x, y) = land.world(edge.0, edge.1);
        assert_eq!(
            land.column_contact(x, y - 20, &bridge),
            surface(edge.0, edge.1, 4)
        );
    }
}

#[test]
fn a_bridge_that_ends_over_the_water_has_a_front_edge_there_but_a_bank_has_none() {
    let (mut land, bridge) = bridge_over_water(true);
    let torn = |x: i32, y: i32| bridge(x, y).filter(|_| x <= 40);
    let (x, y) = land.world(40, 40);
    assert_eq!(land.column_contact(x, y, torn), surface(41, 40, 0));
    // A bank at road level stands before the end and hides the ground.
    for cell in land.cells.iter_mut().filter(|cell| cell.rx > 40) {
        cell.z = 4;
    }
    land.max_z = 4;
    let (x, y) = land.world(40, 40);
    assert_ne!(land.column_contact(x, y, torn), surface(41, 40, 0));
    assert_eq!(
        land.before_bridge((40, 40), torn(40, 40).unwrap(), &torn),
        None
    );
}

#[test]
fn slope_centres_pick_and_deck_projection_filters_the_front_bank() {
    let mut land = test_terrain_with_map(
        12,
        12,
        [0, 0, 12, 12],
        vec![(5, 5, 2, 0), (7, 7, 6, 0), (9, 6, 2, 0)],
    );
    let (wx, wy) = land.world(5, 5);
    assert_eq!(land.pick(wx, wy), Some((7, 7)));
    assert_eq!(
        land.pick_where(wx, wy, |x, y| (x, y) == (5, 5)),
        Some((5, 5))
    );
    let i = land.by_cell.get(&(9, 6)).unwrap();
    land.cells[i].ramp = 3;
    assert_eq!(land.rise(9, 6, 0, 0), 52);
    let (sx, sy) = land.world(9, 6);
    assert_eq!(land.pick(sx, sy), Some((9, 6)));
}

#[test]
fn cliff_back_probes_only_change_supported_terrain_at_a_four_level_drop() {
    let mut land = test_terrain_with_map(
        12,
        12,
        [0, 0, 12, 12],
        vec![(5, 5, 2, 0), (5, 4, 6, 0), (7, 7, 3, 0), (7, 6, 6, 0)],
    );
    land.apply_cliff_back(0);
    assert_eq!(land.terrain_byte(5, 5), 0);
    land.apply_cliff_back(2);
    assert_eq!(land.terrain_byte(5, 5), TERRAIN_ROCK1);
    assert_eq!(land.terrain_byte(7, 7), 0);
}

#[test]
fn world_matches_iso_formula_with_height() {
    let land = terrain_with_cells(vec![(3, 1, 2, 13)]);
    assert_eq!(land.world(3, 1), ((3 - 1) * 30, (3 + 1 - 2) * 15));
    assert_eq!(land.world(0, 0), (0, 0));
}

#[test]
fn max_z_exposes_load_time_height_cap() {
    let land = terrain_with_cells(vec![(0, 0, 0, 13), (1, 0, 3, 13), (2, 0, 1, 13)]);
    assert_eq!(land.max_z(), 3);
    let empty = terrain_with_cells(Vec::new());
    assert_eq!(empty.max_z(), 0);
}

#[test]
fn surface_classifies_void_land_water_blocked() {
    let land = terrain_with_cells(vec![
        (1, 1, 0, 13),             // Clear → land
        (2, 1, 0, TERRAIN_WATER),  // water
        (3, 1, 0, TERRAIN_ROCK1),  // blocked
        (4, 1, 0, TERRAIN_CLIFF),  // blocked
        (5, 1, 0, TERRAIN_TUNNEL), // blocked
    ]);
    assert_eq!(land.surface(0, 0), SURFACE_VOID);
    assert_eq!(land.surface(1, 1), SURFACE_LAND);
    assert_eq!(land.surface(2, 1), SURFACE_WATER);
    assert_eq!(land.surface(3, 1), SURFACE_BLOCKED);
    assert_eq!(land.surface(4, 1), SURFACE_BLOCKED);
    assert_eq!(land.surface(5, 1), SURFACE_BLOCKED);
}

#[test]
fn pick_hits_cell_at_its_world_point() {
    let land = terrain_with_cells(vec![(4, 2, 0, 13), (5, 2, 1, 13)]);
    let (wx, wy) = land.world(4, 2);
    assert_eq!(land.pick(wx, wy), Some((4, 2)));
    let (wx2, wy2) = land.world(5, 2);
    assert_eq!(land.pick(wx2, wy2), Some((5, 2)));
    assert_eq!(land.pick(10_000, 10_000), None);
}

#[test]
fn pad2_and_stable_index_match_land_rules() {
    assert_eq!(pad2(1), "01");
    assert_eq!(pad2(10), "10");
    assert_eq!(pad2(100), "100");
    assert_eq!(stable_index(0, 0, 1), 0);
    assert_eq!(stable_index(1, 2, 3), {
        let mut n = imul(1, 374_761_393) ^ imul(2, 668_265_263);
        n ^= n >> 13;
        (n as u32 as usize) % 3
    });
}

#[test]
fn tile_looks_repeat_every_four_cells() {
    let row = |y, count| {
        (0..5)
            .map(|x| variant_index((x, y), 0, (1, 1), count))
            .collect::<Vec<_>>()
    };
    assert_eq!(row(0, 4), [0, 1, 2, 3, 0]);
    assert_eq!(row(1, 4), [3, 2, 1, 0, 3]);
    assert_eq!(row(6, 2), [0, 1, 0, 1, 0]);
    // The last cells of a two by two tile at (6, 4) count as place (3, 2).
    let tile = |sub, dx, dy| variant_index((6 + dx, 4 + dy), sub, (2, 2), 4);
    assert_eq!([tile(1, 1, 0), tile(2, 0, 1), tile(3, 1, 1)], [1; 3]);
    assert_eq!(tile(0, 0, 0), 2);
}

#[test]
fn find_set_covers_index_ranges() {
    let sets = vec![
        TileSet {
            morphable: false,
            allow_tiberium: false,
            first: 0,
            count: 4,
            file: "clear".into(),
            name: "Clear".into(),
        },
        TileSet {
            morphable: false,
            allow_tiberium: false,
            first: 4,
            count: 2,
            file: "water".into(),
            name: "Water".into(),
        },
    ];
    assert_eq!(find_set(&sets, 0).unwrap().file, "clear");
    assert_eq!(find_set(&sets, 3).unwrap().file, "clear");
    assert_eq!(find_set(&sets, 4).unwrap().file, "water");
    assert!(find_set(&sets, 6).is_none());
}

/// One 4x2 block per slot. `None` leaves the slot empty.
fn tmp_file(slots: &[Option<(u8, u8)>]) -> Vec<u8> {
    let mut file = Vec::new();
    for v in [1, slots.len() as i32, 4, 2] {
        file.extend(v.to_le_bytes());
    }
    let mut blocks = Vec::new();
    for slot in slots {
        let at = 16 + 4 * slots.len() + blocks.len();
        file.extend((if slot.is_some() { at as u32 } else { 0 }).to_le_bytes());
        let Some((terrain, ramp)) = slot else {
            continue;
        };
        blocks.extend([0; 40]);
        blocks.extend([0, *terrain, *ramp, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        blocks.extend([1; 4]);
    }
    file.extend(blocks);
    file
}

/// Loads one row of cells, given as (tile index, sub-tile, height).
fn load_row(general: &str, cells: &[(usize, usize, u8)]) -> Terrain {
    use rera21_assets::mix::hash_filename;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let mix = |names: &[&str], body: &[u8]| {
        let mut out = (names.len() as u16).to_le_bytes().to_vec();
        out.extend(((names.len() * body.len()) as u32).to_le_bytes());
        for (i, name) in names.iter().enumerate() {
            out.extend(hash_filename(name).to_le_bytes());
            out.extend(((i * body.len()) as u32).to_le_bytes());
            out.extend((body.len() as u32).to_le_bytes());
        }
        out.extend(body.repeat(names.len()));
        out
    };
    let nested = mix(&["c.ini"], b"1");
    let ini = format!(
        "[General]\n{general}\n\
             [TileSet0000]\nSetName=Clear\nFileName=clear\nTilesInSet=1\nMorphable=true\nAllowTiberium=true\n\
             [TileSet0001]\nSetName=Road\nFileName=road\nTilesInSet=2\nMarbleMadness=2\n\
             [TileSet0002]\nSetName=Grid Road\nFileName=grid\nTilesInSet=2\nNonMarbleMadness=1\n\
             [TileSet0003]\nSetName=Sand\nFileName=sand\nTilesInSet=1\n"
    );
    let files: [(&str, Vec<u8>); 10] = [
        ("language.mix", mix(&["cache.mix"], &nested)),
        (
            "ra2.mix",
            mix(
                &[
                    "cache.mix",
                    "load.mix",
                    "local.mix",
                    "neutral.mix",
                    "conquer.mix",
                    "generic.mix",
                    "isogen.mix",
                    "cameo.mix",
                ],
                &nested,
            ),
        ),
        ("multi.mix", mix(&["m.ini"], b"1")),
        ("isotem.pal", vec![8; 768]),
        ("temperat.ini", ini.into_bytes()),
        ("clear01.tem", tmp_file(&[Some((13, 0))])),
        ("road01.tem", tmp_file(&[Some((11, 3)), None])),
        ("road02.tem", tmp_file(&[Some((11, 0))])),
        ("grid02.tem", tmp_file(&[Some((12, 0))])),
        ("sand01.tem", tmp_file(&[Some((14, 0))])),
    ];
    let root = std::env::temp_dir().join(format!(
        "rera21-terrain-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&root).unwrap();
    for (name, bytes) in files {
        std::fs::write(root.join(name), bytes).unwrap();
    }
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    let tiles = cells
        .iter()
        .zip(1..)
        .map(|(&(index, sub, z), i)| MapTile {
            rx: i,
            ry: 9 - i,
            dx: 2 * i - 2,
            dy: 0,
            index,
            sub,
            z,
        })
        .collect();
    let map = Map {
        width: 8,
        height: 8,
        theater: "TEMPERATE".into(),
        local: [0, 0, 8, 8],
        tiles,
        waypoints: Default::default(),
        overlays: Vec::new(),
    };
    let land = Terrain::load(&lib, "ra2", map);
    let _ = std::fs::remove_dir_all(&root);
    land.expect("land")
}

/// Terrain byte, ramp, height, craters, ore spread.
fn ground(land: &Terrain, x: i32) -> (u8, u8, u8, bool, bool) {
    let cell = &land.cells[land.by_cell.get(&(x, 9 - x)).unwrap()];
    (
        cell.terrain,
        cell.ramp,
        cell.z,
        cell.morphable,
        cell.allow_tiberium,
    )
}

#[test]
fn a_tile_without_a_picture_is_clear_ground_at_its_own_height() {
    let land = load_row(
        "ClearTile=0",
        &[
            (1, 0, 2),  // has a picture
            (3, 0, 2),  // no file, although the set names a set that has one
            (99, 0, 3), // beyond the last set
            (1, 1, 4),  // empty slot
            (1, 7, 5),  // beyond the last slot
            (4, 0, 0),  // a grid tile that has a file
        ],
    );
    let clear = |z| (13, 0, z, true, true);
    assert_eq!(
        (1..=6).map(|x| ground(&land, x)).collect::<Vec<_>>(),
        [
            (11, 3, 2, false, false),
            clear(2),
            clear(3),
            clear(4),
            clear(5),
            (12, 0, 0, false, false),
        ]
    );
    assert_eq!(land.missing, 0);
}

#[test]
fn the_theater_names_the_clear_ground() {
    assert_eq!(
        ground(&load_row("ClearTile=3", &[(3, 0, 1)]), 1),
        (14, 0, 1, false, false)
    );
    for general in ["", "ClearTile=9"] {
        assert_eq!(
            ground(&load_row(general, &[(3, 0, 1)]), 1),
            (13, 0, 1, true, true),
            "{general}"
        );
    }
}

#[test]
fn theater_resolve_rejects_unknown_and_ra2_only_gaps() {
    assert!(resolve_theater("TEMPERATE", "yuri").is_ok());
    assert!(resolve_theater("desert", "yuri").is_ok());
    assert!(resolve_theater("desert", "ra2").is_err());
    assert!(resolve_theater("bogus", "yuri").is_err());
}

#[test]
fn compose_art_applies_palette_and_extra_offset() {
    let mut colors = [[0u8; 3]; 256];
    colors[1] = [10, 20, 30];
    colors[2] = [40, 50, 60];
    let pal = Palette { colors };
    let tile = TmpTile {
        x: 2,
        y: 2,
        extra_x: 0,
        extra_y: 0,
        extra_width: 2,
        extra_height: 1,
        height: 0,
        terrain: 13,
        ramp: 0,
        breakable: false,
        radar_left: [100, 120, 80],
        radar_right: [90, 110, 70],
        pixels: vec![1, 0, 0, 1],
        extra: vec![2, 2],
        z: vec![3, 4, 5, 6],
        extra_z: vec![7, 8],
    };
    let art = compose_art(2, 2, &tile, &pal, 1.0).expect("compose");
    assert_eq!(art.terrain, 13);
    assert_eq!(art.ox, 2);
    assert_eq!(art.oy, 2);
    assert!(art.image.w >= 2);
    assert!(art.image.h >= 2);
    // Main pixel (0,0) lands at (ox,oy) with palette index 1.
    let o = ((art.oy as usize) * art.image.w + art.ox as usize) * 4;
    assert_eq!(&art.image.pixels[o..o + 4], &[10, 20, 30, 255]);
    assert_eq!(&art.depth[..2], &[7, 8]);
    assert_eq!(art.depth[o / 4], 3);
    assert_eq!(art.depth[o / 4 + 1], u8::MAX);
    let mut overlap = tile;
    overlap.extra_x = overlap.x;
    overlap.extra_y = overlap.y;
    overlap.extra = vec![0, 2];
    let shared = compose_art(2, 2, &overlap, &pal, 0.8).unwrap();
    assert_eq!(&*shared.depth, &[3, 8, u8::MAX, 6]);
    // The small map halves the header colour, after the theater's gain.
    assert_eq!(art.radar, [50, 60, 40]);
    assert_eq!(shared.radar, [40, 48, 32]);
}

#[test]
fn floor_div_handles_negatives_for_buckets() {
    assert_eq!(floor_div(15, 16), 0);
    assert_eq!(floor_div(16, 16), 1);
    assert_eq!(floor_div(-1, 16), -1);
    assert_eq!(floor_div(-16, 16), -1);
    assert_eq!(floor_div(-17, 16), -2);
}

#[test]
fn in_playable_edge_cells_inclusive_and_void_outside() {
    // Invert dx=rx-ry+W-1, dy=rx+ry-W-1 → rx=(dx+dy)/2+1, ry=dy+W+1-rx.
    // Diamond cells need even dx+dy; use min corner and max-x on same dy.
    let width = 50_i32;
    let view = MapView::new((width, 50), [2, 4, 40, 40]);
    struct Edges {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    }
    let b = Edges {
        x: 2 * view.x,
        y: 2 * view.y,
        w: 2 * view.w - 2,
        h: 2 * view.h + 1,
    };
    let to_rx_ry = |dx: i32, dy: i32| {
        let rx = (dx + dy) / 2 + 1;
        let ry = dy + width + 1 - rx;
        (rx, ry)
    };
    let dy_edge = b.y; // same parity as b.x for a real cell
    let (rx_min, ry_min) = to_rx_ry(b.x, dy_edge);
    let (rx_max, ry_max) = to_rx_ry(b.x + b.w, dy_edge);
    let (rx_out, ry_out) = to_rx_ry(b.x - 2, dy_edge);
    let mid_dx = b.x + (b.w / 2) / 2 * 2; // keep even offset from b.x
    let mid_dy = b.y + (b.h / 2) / 2 * 2;
    let (rx_mid, ry_mid) = to_rx_ry(mid_dx, mid_dy);
    let land = terrain_with_map(
        width,
        50,
        [2, 4, 40, 40],
        vec![
            (rx_min, ry_min, 0, 13),
            (rx_max, ry_max, 0, 13),
            (rx_out, ry_out, 0, 13),
            (rx_mid, ry_mid, 0, 13),
        ],
    );
    assert!(land.in_playable(rx_min, ry_min), "min x inclusive");
    assert!(land.in_playable(rx_max, ry_max), "max x inclusive");
    assert!(!land.in_playable(rx_out, ry_out), "outside B");
    assert!(land.in_playable(rx_mid, ry_mid));
    assert!(!land.in_playable(0, 0), "missing cell");
    assert!(!land.in_playable(99, 99));
    // z lifts dy-z below B.y (use dy=b.y+2 so parity matches b.x).
    let (rx_z, ry_z) = to_rx_ry(b.x, b.y + 2);
    let land_z = terrain_with_map(width, 50, [2, 4, 40, 40], vec![(rx_z, ry_z, 3, 13)]);
    // dy-z = (b.y+2)-3 = b.y-1 → outside below min y.
    assert!(!land_z.in_playable(rx_z, ry_z));
}

#[test]
fn reopening_moves_orders_camera_and_small_map_together() {
    let cells = (0..120)
        .flat_map(|y| (0..120).map(move |x| (x, y, 0, 13)))
        .filter(|&(x, y, ..)| (0..99).contains(&(x - y + 49)) && (0..140).contains(&(x + y - 51)));
    let mut land = terrain_with_map(50, 70, [4, 10, 40, 20], cells.collect());
    let (north, south) = ((36, 36), (60, 60));
    let seen = |land: &Terrain| {
        [north, south].map(|(x, y)| {
            assert_eq!(land.in_playable(x, y), land.radar().contains(x, y));
            land.in_playable(x, y)
        })
    };
    assert_eq!(seen(&land), [true, false]);
    let before = land.camera_limits((1112, 928));
    land.reopen(MapView::new((50, 70), [4, 32, 40, 30]));
    assert_eq!(seen(&land), [false, true]);
    assert_ne!(land.camera_limits((1112, 928)), before);
}

#[test]
fn mark_site_records_anchor_size_without_touching_surface() {
    let mut land = terrain_with_cells(vec![(8, 8, 0, 13), (9, 8, 0, TERRAIN_WATER)]);
    assert_eq!(land.site_size(8, 8), None);
    land.mark_site(8, 8, 2, 3);
    assert_eq!(land.site_size(8, 8), Some((2, 3)));
    assert_eq!(land.site_size(9, 8), None);
    // Non-positive footprints are ignored.
    land.mark_site(9, 8, 0, 4);
    land.mark_site(9, 8, 4, -1);
    assert_eq!(land.site_size(9, 8), None);
    // Surface unchanged (sites are not path blockers).
    assert_eq!(land.surface(8, 8), SURFACE_LAND);
    assert_eq!(land.surface(9, 8), SURFACE_WATER);
    // Overwrite same anchor.
    land.mark_site(8, 8, 4, 4);
    assert_eq!(land.site_size(8, 8), Some((4, 4)));
    // Extreme but positive sizes store without overflow panic.
    land.mark_site(1, 1, i32::MAX, i32::MAX);
    assert_eq!(land.site_size(1, 1), Some((i32::MAX, i32::MAX)));
}

#[test]
fn projection_index_matches_last_cell_in_painter_order() {
    let mut land = terrain_with_cells(vec![(2, 3, 0, 1), (3, 3, 1, 1), (3, 4, 2, 1)]);
    for gap in [1, 2000] {
        land.cells[0].rx = -1;
        land.cells[1].rx = -1;
        land.cells[2].rx = gap;
        land.by_cell = CellIndex::build(&land.cells);
        assert_eq!(matches!(land.by_cell, CellIndex::Grid { .. }), gap == 1);
        for x in [i32::MIN, -2, -1, 0, 1, gap, gap + 1, i32::MAX] {
            for y in [i32::MIN, 2, 3, 4, 5, i32::MAX] {
                let expected = land.cells.iter().rposition(|c| (c.rx, c.ry) == (x, y));
                assert_eq!(land.by_cell.get(&(x, y)), expected);
            }
        }
    }
    assert_eq!(CellIndex::build(&[]).get(&(0, 0)), None);
    land.cells[0].rx = i32::MIN;
    land.cells[1].rx = i32::MAX;
    let extreme = CellIndex::build(&land.cells);
    assert_eq!(extreme.get(&(i32::MAX, 3)), Some(1));
}
