use super::*;
use crate::library::Library;
use rera21_assets::map::Map;
use rera21_match::battle::{BattleResponse, BattleSession};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn td_mix(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    push_u16(&mut bytes, files.len() as u16);
    let data_size: u32 = files.iter().map(|(_, p)| p.len() as u32).sum();
    push_u32(&mut bytes, data_size);
    let mut rel = 0u32;
    for (name, payload) in files {
        push_u32(&mut bytes, rera21_assets::mix::hash_filename(name));
        push_u32(&mut bytes, rel);
        push_u32(&mut bytes, payload.len() as u32);
        rel = rel.saturating_add(payload.len() as u32);
    }
    for (_, payload) in files {
        bytes.extend_from_slice(payload);
    }
    bytes
}

fn write_bytes(path: &std::path::Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut f = File::create(path).unwrap();
    f.write_all(bytes).unwrap();
}

fn temp_root(label: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut dir = std::env::temp_dir();
    dir.push(format!("rera21-fog-{}-{}-{}", label, std::process::id(), n));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_lib() -> (PathBuf, Library) {
    let root = temp_root("fog");
    let nested = td_mix(&[("c.ini", b"1")]);
    write_bytes(
        &root.join("language.mix"),
        &td_mix(&[("cache.mix", nested.as_slice())]),
    );
    write_bytes(
        &root.join("ra2.mix"),
        &td_mix(&[
            ("cache.mix", nested.as_slice()),
            ("load.mix", nested.as_slice()),
            ("local.mix", nested.as_slice()),
            ("neutral.mix", nested.as_slice()),
            ("conquer.mix", nested.as_slice()),
            ("generic.mix", nested.as_slice()),
            ("isogen.mix", nested.as_slice()),
            ("cameo.mix", nested.as_slice()),
        ]),
    );
    write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
    write_bytes(&root.join("isotem.pal"), &[0u8; 768]);
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    (root, lib)
}

fn empty_land(lib: &Library) -> Terrain {
    let map = Map {
        width: 12,
        height: 10,
        theater: "TEMPERATE".into(),
        local: [0, 0, 12, 10],
        tiles: Vec::new(),
        waypoints: BTreeMap::new(),
        overlays: Vec::new(),
    };
    Terrain::load(lib, "ra2", map).expect("terrain")
}

fn shroud_state(player: (i32, i32), sight: u16) -> BattleResponse {
    let mut session = BattleSession::new();
    let body = json!({
        "op": "start",
        "profileId": "ra2",
        "shroud": true,
        "width": 12,
        "height": 10,
        "blocked": [],
        "units": [
            {"id": 1, "side": 0, "kind": 0, "x": player.0, "y": player.1, "hp": 100, "sight": sight},
            {"id": 2, "side": 1, "kind": 0, "x": 11, "y": 9, "hp": 100}
        ]
    });
    session.handle(&serde_json::to_vec(&body).unwrap())
}

fn px(c: &Canvas, x: usize, y: usize) -> [u8; 4] {
    let i = (y * c.w + x) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

fn cam_for_cell(land: &Terrain, x: i32, y: i32) -> (i32, i32) {
    land.world(x, y)
}

/// Synthetic 60×30 shroud sheet: frames 0..=46 (+pad to 47).
fn synthetic_shroud_shp() -> Vec<u8> {
    const W: i16 = 60;
    const H: i16 = 30;
    let n = (SHROUD_FRAME_MAX + 1) as i16;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0i16.to_le_bytes());
    bytes.extend_from_slice(&W.to_le_bytes());
    bytes.extend_from_slice(&H.to_le_bytes());
    bytes.extend_from_slice(&n.to_le_bytes());
    let header_end = 8 + (n as usize) * 24;
    let mut payloads = Vec::new();
    for frame in 0..n {
        let pixels = synthetic_frame_pixels(frame as usize, W as usize, H as usize);
        let offset = (header_end + payloads.len()) as i32;
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&W.to_le_bytes());
        bytes.extend_from_slice(&H.to_le_bytes());
        bytes.push(1);
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
        payloads.extend_from_slice(&pixels);
    }
    bytes.extend_from_slice(&payloads);
    bytes
}

fn synthetic_frame_pixels(frame: usize, w: usize, h: usize) -> Vec<u8> {
    let mut px = vec![254u8; w * h];
    match frame {
        0 => {}
        15 => px.fill(1),
        // North edge: dark band on the top half, clear below — soft mid row.
        1 => {
            for y in 0..h {
                let idx = if y < h / 3 {
                    1u8
                } else if y < (h * 2) / 3 {
                    40u8
                } else {
                    200u8
                };
                for x in 0..w {
                    px[y * w + x] = idx;
                }
            }
        }
        _ => {
            // Mild partial so unused frames still decode.
            for y in 0..h {
                for x in 0..w {
                    px[y * w + x] = if (x + y) % 5 == 0 { 40 } else { 200 };
                }
            }
        }
    }
    px
}

fn test_lib_with_shroud() -> (PathBuf, Library) {
    let (root, _) = test_lib();
    write_bytes(&root.join(SHROUD_FILE), &synthetic_shroud_shp());
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    (root, lib)
}

#[test]
fn row_bounds_and_mask_match_full_scan_for_all_alphas_and_clipped_views() {
    let w = VIEW_W as usize;
    let mut fog = Fog {
        mask: vec![255; mask_len()],
        ..Fog::default()
    };
    fog.mask[w..2 * w].fill(0);
    fog.mask[2 * w + 7] = 254;
    fog.mask[2 * w + 950] = 1;
    fog.mask[4 * w - 1] = 128;
    fog.mask[4 * w] = 0;
    for y in 5..261 {
        for a in 0..256 {
            fog.mask[y * w + 31 + a] = a as u8;
        }
    }
    fog.index_rows(0..VIEW_H as usize, None);
    assert_eq!(fog.visible_rows().len(), VIEW_H as usize);
    assert_eq!(
        &fog.visible_rows()[..6],
        &[(0, 0), (0, 1112), (7, 951), (1111, 1112), (0, 1), (31, 286)]
    );
    for (width, height) in [(0, 10), (6, 3), (140, 261), (w, 261), (1280, 961)] {
        let mut actual = Canvas {
            labels: Default::default(),
            w: width,
            h: height,
            pixels: Vec::with_capacity(width * height * 4),
        };
        for y in 0..height {
            let v = y.wrapping_sub(5) as u8;
            for x in 0..width {
                actual.pixels.extend_from_slice(&[v, !v, x as u8, 73]);
            }
        }
        let mut expected = actual.clone();
        apply_mask_reference(&mut expected, &fog.mask);
        fog.apply(&mut actual);
        assert!(
            actual.pixels == expected.pixels,
            "mask mismatch at {width}x{height}"
        );
    }
}

#[test]
fn no_vision_skips_and_leaves_canvas() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut fog = Fog::default();
    let mut c = Canvas::new();
    c.clear([40, 50, 60, 255]);
    let state = BattleResponse::State {
        tick: 0,
        winner: None,
        units: Box::new(Vec::new()),
        credits: 0,
        queue: Box::new(Vec::new()),
        remaining: 0,
        stock: false,
        shots: Box::new(Vec::new()),
        impacts: None,
        catalog: Box::new(Vec::new()),
        current: None,
        queues: None,
        power: rera21_match::battle::Power::default(),
        depleted: Box::new(Vec::new()),
        vision: None,
        mission: None,
        cargo: None,
        controls: None,
        deployed: None,
        support: None,
        descents: None,
    };
    fog.draw(&mut c, &land, (0, 0), &state);
    assert_eq!(fog.rebuilds, 0);
    assert!(fog.mask.is_empty());
    assert!(fog.visible_rows().is_empty());
    fog.prepare(&land, (0, 0), &shroud_state((2, 2), 1));
    assert_eq!(fog.visible_rows().len(), VIEW_H as usize);
    fog.prepare(&land, (0, 0), &state);
    assert!(fog.visible_rows().is_empty());
    fog.apply(&mut c);
    assert_eq!(px(&c, 100, 100), [40, 50, 60, 255]);
    assert_eq!(px(&c, 1200, 10), [40, 50, 60, 255]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn top_boundary_keeps_hud_and_can_fog_y0() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    // Sight at bottom-left leaves the top of the map fogged.
    let state = shroud_state((1, 8), 1);
    assert!(matches!(
        &state,
        BattleResponse::State {
            vision: Some(_),
            ..
        }
    ));
    let cam = cam_for_cell(&land, 2, 0);
    let mut fog = Fog::default();
    let mut c = Canvas::new();
    c.clear([90, 80, 70, 255]);
    // Sentinel HUD column.
    for y in 0..960 {
        let i = (y * c.w + 1200) * 4;
        c.pixels[i..i + 4].copy_from_slice(&[1, 2, 3, 255]);
    }
    fog.draw(&mut c, &land, cam, &state);
    assert!(fog.rebuilds >= 1);
    // Top battle row must be dark somewhere (unexplored projects to view).
    let mut top_dark = false;
    for x in 0..(VIEW_W as usize) {
        let p = px(&c, x, 0);
        if p[0] < 40 && p[1] < 40 && p[2] < 40 {
            top_dark = true;
            break;
        }
    }
    assert!(top_dark, "expected fog on top battle edge");
    assert_eq!(px(&c, 1200, 0), [1, 2, 3, 255], "HUD must stay clear");
    assert_eq!(px(&c, 1200, 480), [1, 2, 3, 255]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scroll_rebuilds_mask_and_shifts_fog() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let state = shroud_state((2, 2), 1);
    let cam_a = cam_for_cell(&land, 2, 2);
    let cam_b = (cam_a.0 + 120, cam_a.1 + 60);
    let mut fog = Fog::default();
    let mut c = Canvas::new();
    c.clear([200, 200, 200, 255]);
    fog.draw(&mut c, &land, cam_a, &state);
    let first = fog.rebuilds;
    let sample_a = px(&c, 556, 480);
    c.clear([200, 200, 200, 255]);
    fog.draw(&mut c, &land, cam_b, &state);
    assert!(fog.rebuilds > first, "camera pan must rebuild mask");
    let sample_b = px(&c, 556, 480);
    // Center cell was explored under cam_a; after pan the same screen point
    // looks at a different world cell and should not match the prior sample.
    assert_ne!(sample_a, sample_b);
    // Height cap is Terrain::max_z (load-time); Fog does not re-scan tiles.
    assert_eq!(land.max_z(), 0);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mask_cache_reuses_same_vision_and_camera() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let state = shroud_state((3, 3), 2);
    let cam = cam_for_cell(&land, 3, 3);
    let mut fog = Fog::default();
    let mut c = Canvas::new();
    c.clear([30, 30, 30, 255]);
    fog.draw(&mut c, &land, cam, &state);
    let after_first = fog.rebuilds;
    assert!(after_first >= 1);
    let mask_snapshot = fog.mask.clone();
    let cached_rows = fog.visible_rows().as_ptr();
    c.clear([30, 30, 30, 255]);
    fog.draw(&mut c, &land, cam, &state);
    assert_eq!(
        fog.rebuilds, after_first,
        "unchanged cam/revision must hit cache"
    );
    assert_eq!(fog.mask, mask_snapshot);
    assert_eq!(fog.visible_rows().as_ptr(), cached_rows);
    // Explored pocket under the camera must not be solid black.
    let center = px(&c, 556, 480);
    assert!(
        center[0] + center[1] + center[2] > 0,
        "explored cell must stay lit"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cell_screen_matches_terrain_iso_projection() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let cam = (40, -20);
    // Empty map → z=0; same formula as `Terrain::world`: ((x-y)*30, (x+y)*15).
    for (rx, ry) in [(0, 0), (2, 5), (7, 3), (11, 9)] {
        let (wx, wy) = land.world(rx, ry);
        assert_eq!(wx, (rx - ry) * HALF_W);
        assert_eq!(wy, (rx + ry) * HALF_H);
        let (sx, sy) = cell_screen(&land, rx, ry, cam);
        assert_eq!(sx, wx - cam.0 + ORIGIN_X);
        assert_eq!(sy, wy - cam.1 + ORIGIN_Y);
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn diamond_patch_keeps_opaque_core_and_soft_rim() {
    let patch = diamond_patch();
    assert!(patch.w > 0 && patch.h > 0);
    assert_eq!(patch.alphas.len(), (patch.w as usize) * (patch.h as usize));
    let core = patch.alphas[(patch.oy as usize) * (patch.w as usize) + (patch.ox as usize)];
    assert_eq!(core, 255, "diamond center must be opaque");
    let mut soft = 0u32;
    let mut hard = 0u32;
    for &a in &patch.alphas {
        if a == 255 {
            hard += 1;
        } else if a > 0 {
            soft += 1;
        }
    }
    assert!(hard > 0, "need solid diamond body");
    assert!(soft > 0, "soft rim alphas must remain");
}

#[test]
fn horizontal_pan_keeps_relative_blocks_only_for_intact_visible_spans() {
    let w = VIEW_W as usize;
    let mut row = vec![255; w];
    for dx in [-33, -1, 1, 33] {
        row.fill(255);
        let shift = |x: i32| (x - dx) as u16;
        let bounds = |row: &[u8], old| Fog::shifted_bounds(old, row, dx, 31);
        assert_eq!(bounds(&row, (0, 0)), Some((0, 0)));
        row[shift(197) as usize..shift(302) as usize].fill(0);
        row[shift(229) as usize] = 127;
        assert_eq!(bounds(&row, (197, 302)), Some((shift(197), shift(302))));
        // A span cut off at one edge, or within reach of a stamp at the
        // other, needs a fresh index even when the new strip is opaque.
        assert_eq!(bounds(&row, (0, 302)), None);
        assert_eq!(bounds(&row, (197, VIEW_W as u16)), None);
        row[if dx > 0 { w - 1 } else { 0 }] = 254;
        assert_eq!(bounds(&row, (197, 302)), None);
        assert_eq!(bounds(&row, (0, 0)), None);
    }
}

#[test]
fn panning_preserves_every_alpha_and_shaded_block_in_both_directions() {
    let (root, lib) = test_lib_with_shroud();
    let land = empty_land(&lib);
    let state = shroud_state((4, 3), 3);
    let bits = [
        0xad, 0x73, 0xff, 0xf0, 0x88, 0xa3, 0x6f, 0x23, 0x43, 0x90, 0x9a, 0xff, 0x0f, 0x2a, 0x78,
    ];
    for frames in [
        None,
        load_shroud_frames(&lib),
        Some(vec![
            ShroudFrame {
                w: 123,
                h: 47,
                alphas: (0..123 * 47).map(|n| (n * 19) as u8).collect(),
            };
            SHROUD_FRAME_MAX + 1
        ]),
    ] {
        let mut fog = Fog {
            frames: frames.clone(),
            ..Default::default()
        };
        let mut cam = cam_for_cell(&land, 5, 4);
        for (dx, dy) in [
            (0, 0),
            (1, 0),
            (-1, 0),
            (32, 0),
            (-31, 0),
            (-9, 0),
            (0, 7),
            (0, -1),
            (17, 19),
            (-43, -26),
            (38, -15),
            (-3, 41),
            (501, 420),
            (-138, -110),
            (30, 0),
            (-512, -412),
            (-300, 0),
            (0, 330),
            (413, -430),
            (1010, 1),
            (-990, -5),
        ] {
            cam.0 += dx;
            cam.1 += dy;
            fog.prepare_projected(&land, cam, &state, Some((1, &bits)));
            let mut full = Fog {
                frames: frames.clone(),
                ..Default::default()
            };
            full.prepare_projected(&land, cam, &state, Some((1, &bits)));
            assert!(fog.mask == full.mask, "alpha at {cam:?} after {dx},{dy}");
            assert!(fog.rows == full.rows, "bounds at {cam:?}");
            assert!(fog.shaded == full.shaded, "blocks at {cam:?}");
            if dy == 0 && matches!(dx, -1 | 1) {
                let mut actual = Canvas::new();
                actual.clear([19, 72, 217, 153]);
                let mut expected = actual.clone();
                fog.apply(&mut actual);
                apply_mask_reference(&mut expected, &full.mask);
                assert!(actual.pixels == expected.pixels, "pixels at {cam:?}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn incremental_rows_equal_full_redraw_for_reveals_hides_and_camera_moves() {
    let (root, lib) = test_lib_with_shroud();
    let land = empty_land(&lib);
    let state = shroud_state((2, 2), 2);
    let mut deltas = [0u8; 15];
    let mut canvas = Canvas::new();
    let mut expected = Canvas::new();
    for frames in [
        None,
        load_shroud_frames(&lib),
        Some(vec![
            ShroudFrame {
                w: 37,
                h: 123,
                alphas: (0..37 * 123).map(|i| (i % 256) as u8).collect(),
            };
            SHROUD_FRAME_MAX + 1
        ]),
    ] {
        let mut fog = Fog {
            frames: frames.clone(),
            ..Fog::default()
        };
        deltas.fill(0);
        let mut cam = cam_for_cell(&land, 5, 4);
        let mut buffers = None;
        for rev in 1..=18 {
            match rev {
                4 => deltas.fill(255),
                6 => cam.1 += 458,
                9 => cam.1 -= 931,
                12 => cam.0 += 90,
                13 => cam = cam_for_cell(&land, 5, 4),
                14 => deltas.fill(0),
                16 => deltas.fill(0x55),
                18 => {}
                _ => {
                    let cell = (rev as usize * 47) % 120;
                    deltas[cell / 8] ^= 1 << (cell % 8);
                }
            }
            let mut full = Fog {
                frames: frames.clone(),
                ..Fog::default()
            };
            full.prepare_projected(&land, cam, &state, Some((rev, &deltas)));
            let prior = fog.rebuilds;
            fog.prepare_projected(&land, cam, &state, Some((rev, &deltas)));
            if rev == 18 {
                assert_eq!(fog.rebuilds, prior);
            }
            let ptrs = (
                fog.mask.as_ptr(),
                fog.bits.as_ptr(),
                fog.shaded.as_ptr(),
                fog.rows.as_ptr(),
            );
            assert_eq!(*buffers.get_or_insert(ptrs), ptrs);
            assert!(fog.mask == full.mask, "mask revision {rev}");
            assert!(
                fog.visible_rows() == full.visible_rows(),
                "bounds revision {rev}"
            );
            canvas.clear([48, 107, 239, 71]);
            expected.clear([48, 107, 239, 71]);
            fog.apply(&mut canvas);
            apply_mask_reference(&mut expected, &full.mask);
            assert!(canvas.pixels == expected.pixels, "pixels revision {rev}");
        }
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn clipped_opaque_diamonds_keep_the_half_pixel_test() {
    let w = VIEW_W as usize;
    let mut actual = vec![71; w * 71];
    let mut expected = actual.clone();
    for (cx, cy) in [(-20, 2), (320, 31), (1111, 71), (460, 68), (340, 45)] {
        stamp_solid_diamond(VIEW_W, &mut actual, cx, cy);
        for (i, alpha) in expected.iter_mut().enumerate() {
            let dx = ((i % w) as f32 + 0.5 - cx as f32).abs() / SEAL_HW;
            let dy = ((i / w) as f32 + 0.5 - cy as f32).abs() / SEAL_HH;
            if dx + dy <= 1.0 {
                *alpha = 255;
            }
        }
    }
    assert!(actual == expected);
}

#[test]
fn changed_rows_ignore_padding_and_include_the_diagonal_neighbours() {
    let fog = Fog {
        width: 9,
        height: 1,
        bits: vec![0, 0],
        ..Fog::default()
    };
    let center = ORIGIN_Y + 8 * HALF_H;
    let reach = 2 * HALF_H + 61;
    let expected = (center - reach) as usize..(center + reach) as usize;
    assert_eq!(fog.changed_rows(&[0, 1], (0, 0), 61), expected);
    assert!(fog.changed_rows(&[0, 254], (0, 0), 61).is_empty());
    assert!(fog.changed_rows(&[255, 255], (0, 3000), 61).is_empty());
}

#[test]
fn adjacent_flat_masks_cover_the_entire_view_without_height_seams() {
    let mut mask = vec![0u8; mask_len()];
    for y in -4..=4 {
        for x in -4..=4 {
            stamp_solid_diamond(
                VIEW_W,
                &mut mask,
                400 + (x - y) * HALF_W,
                400 + (x + y) * HALF_H,
            );
        }
    }
    for y in 340..460 {
        let start = y * VIEW_W as usize + 300;
        assert!(mask[start..start + 200].iter().all(|&a| a == 255));
    }
}

#[test]
fn fog_new_loads_shroud_frames_and_default_falls_back() {
    let (root, lib) = test_lib_with_shroud();
    let fog = Fog::new(&lib);
    let frames = fog.frames.as_ref().expect("shroud frames");
    assert_eq!(frames.len(), SHROUD_FRAME_MAX + 1);
    assert_eq!(frames[0].w, 60);
    assert_eq!(frames[0].h, 30);
    assert!(frames[0].alphas.iter().all(|&a| a == 0), "frame 0 clear");
    assert!(
        frames[15].alphas.iter().filter(|&&a| a == 255).count() > 100,
        "frame 15 sealed black"
    );
    // Mid palette index 40 → partial fog alpha.
    assert!(palette_fog_alpha(40) > 0 && palette_fog_alpha(40) < 255);
    assert_eq!(palette_fog_alpha(0), 0);
    assert_eq!(palette_fog_alpha(254), 0);
    assert_eq!(palette_fog_alpha(1), 255);
    assert_eq!(palette_fog_alpha(127), 0);
    let fallback = Fog::default();
    assert!(fallback.frames.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fog_new_without_shroud_keeps_fallback() {
    let (root, lib) = test_lib();
    let fog = Fog::new(&lib);
    assert!(fog.frames.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn shroud_frame_index_matches_neighbourhood_rules() {
    assert_eq!(shroud_frame_index(true, [false; 4], [false; 4]), 15);
    assert_eq!(shroud_frame_index(false, [false; 4], [false; 4]), 0);
    assert_eq!(
        shroud_frame_index(false, [true, false, false, false], [false; 4]),
        1
    );
    assert_eq!(
        shroud_frame_index(false, [false; 4], [true, true, true, true]),
        46
    );
    // North+east claim NE; leftover SW → frame 18.
    assert_eq!(
        shroud_frame_index(false, [true, true, false, false], [true, true, true, true]),
        18
    );
    // North edge + SE corner only → 16.
    assert_eq!(
        shroud_frame_index(
            false,
            [true, false, false, false],
            [false, false, true, false]
        ),
        16
    );
}

#[test]
fn shp_path_stamps_soft_edge_on_explored_border() {
    let (root, lib) = test_lib_with_shroud();
    let land = empty_land(&lib);
    // Sight 1 around (2,2): neighbour cells stay explored with shrouded edges.
    let state = shroud_state((2, 2), 1);
    let cam = cam_for_cell(&land, 2, 2);
    let mut fog = Fog::new(&lib);
    assert!(fog.frames.is_some());
    let mut c = Canvas::new();
    c.clear([180, 180, 180, 255]);
    let mut expected = c.clone();
    fog.prepare(&land, cam, &state);
    apply_mask_reference(&mut expected, &fog.mask);
    fog.apply(&mut c);
    assert!(c.pixels == expected.pixels, "soft shroud edges changed");
    assert!(fog.rebuilds >= 1);
    // Explored pocket stays lit at camera centre.
    let center = px(&c, 556, 480);
    assert!(
        center[0] + center[1] + center[2] > 0,
        "explored centre must stay lit"
    );
    // Mask must carry soft (non-0/255) alphas from edge frames somewhere.
    let soft = fog.mask.iter().filter(|&&a| a > 0 && a < 255).count();
    assert!(soft > 0, "SHP edge frames must leave soft mask alphas");
    // Unexplored far from the pocket stays fully dark in the mask.
    let dark = fog.mask.iter().filter(|&&a| a == 255).count();
    assert!(dark > 0, "unexplored cells must seal opaque");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn object_picking_rejects_only_solid_shroud_at_the_displayed_world_point() {
    let mut fog = Fog {
        cam: Some((20, 15)),
        mask: vec![0; mask_len()],
        ..Fog::default()
    };
    fog.mask[VIEW_W as usize + 3] = 255;
    fog.mask[VIEW_W as usize + 4] = 254;
    assert!(fog.obscures_pick((20, 15), (3, 1)));
    assert!(!fog.obscures_pick((20, 15), (4, 1)));
    assert!(fog.obscures_pick((18, 16), (5, 0)));
    assert!(!fog.obscures_pick((20, 15), (-1, 2)));
    fog.release();
    assert!(!fog.obscures_pick((20, 15), (3, 1)));
}
