use super::*;
use crate::canvas::as_pixels;
use rera21_assets::mix;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn wrench_uses_global_time_at_normal_and_fast_speeds() {
    assert_eq!(
        (1..=10).map(|t| wrench_frame(t, 4)).collect::<Vec<_>>(),
        [0, 0, 1, 2, 3, 3, 4, 5, 6, 0]
    );
    for speed in [6, 9] {
        assert_eq!(wrench_frame(28, speed), 6);
        assert_eq!(wrench_frame(29, speed), 0);
    }
}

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
        push_u32(&mut bytes, mix::hash_filename(name));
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
    dir.push(format!(
        "rera21-pips-{}-{}-{}",
        label,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_ra2(root: &std::path::Path) -> Library {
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
    Library::open(std::slice::from_ref(&root.to_path_buf()), "ra2").expect("open")
}

/// SHP with per-frame crop origin/size (compression 1 = raw).
fn cropped_shp(sheet_w: i16, sheet_h: i16, frames: &[(i16, i16, i16, i16, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0i16.to_le_bytes());
    bytes.extend_from_slice(&sheet_w.to_le_bytes());
    bytes.extend_from_slice(&sheet_h.to_le_bytes());
    bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
    let header_end = 8 + frames.len() * 24;
    let mut payloads = Vec::new();
    for &(x, y, w, h, pixels) in frames {
        let offset = (header_end + payloads.len()) as i32;
        bytes.extend_from_slice(&x.to_le_bytes());
        bytes.extend_from_slice(&y.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.push(1);
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
        payloads.extend_from_slice(pixels);
    }
    bytes.extend_from_slice(&payloads);
    bytes
}

fn solid_pal() -> Vec<u8> {
    let mut pal = vec![0u8; 768];
    // 1 green, 2 yellow, 3 red, 4 border grey, 5 empty dark (6-bit)
    pal[3] = 0;
    pal[4] = 63;
    pal[5] = 0;
    pal[6] = 63;
    pal[7] = 63;
    pal[8] = 0;
    pal[9] = 63;
    pal[10] = 0;
    pal[11] = 0;
    pal[12] = 40;
    pal[13] = 40;
    pal[14] = 40;
    pal[15] = 10;
    pal[16] = 10;
    pal[17] = 10;
    pal
}

fn sample(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
    let i = (y as usize * c.w + x as usize) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

#[test]
fn default_is_empty_and_hp_zero_skips_unit_draw() {
    let pips = Pips::default();
    let mut c = Canvas::new();
    let clear = [7, 8, 9, 255];
    c.clear(clear);
    let before = c.pixels.clone();
    pips.draw_unit(&mut c, (200, 200), 1, "", (0, 240), true, None);
    pips.draw_unit(&mut c, (200, 200), 0, "", (50, 100), false, None);
    assert_eq!(c.pixels, before);
}

#[test]
fn living_pips_and_building_slots_geometry() {
    assert_eq!(living_pips(0, 100, 17), 0);
    assert_eq!(living_pips(100, 100, 17), 17);
    assert_eq!(living_pips(1, 100, 17), 1);
    assert_eq!(living_pips(50, 100, 17), 8);
    assert_eq!(living_pips(i32::MAX, 1, 17), 17);
    assert_eq!(living_pips(1, i32::MAX, 17), 1);
    assert_eq!(building_pip_slots(4), 30);
    assert_eq!(building_pip_slots(2), 15);
    assert_eq!(building_pip_slots(0), 0);
    assert_eq!(unit_pip_slots(36, 2), 17);
    assert_eq!(unit_pip_slots(18, 2), 8);
    assert_eq!(unit_pip_slots(36, 0), 0);
    assert_eq!(unit_pip_slots(2, 2), 0);

    let roof = roof_corners((400, 400), 2, 2, 4);
    assert_eq!(roof.0, (400, 325));
    assert_eq!(roof.1, (460, 355));
    assert_eq!(roof.3, (340, 355));
    assert_eq!(roof.2, (400, 385));
}

#[test]
fn selected_building_edges_straddle_the_body_and_clip_at_floor_depth() {
    let pips = Pips::default();
    let mut c = Canvas::new();
    let body = [10, 20, 30, 255];
    for shape in [(2, 2, 4), (3, 2, 3), (2, 2, 5)] {
        c.clear([0, 0, 0, 255]);
        let at = (400, 400);
        let (back, right, front, left) = roof_corners(at, shape.0, shape.1, shape.2);
        pips.draw_building_rear(&mut c, at, shape);
        assert_eq!(sample(&c, back.0, back.1 + 5), WHITE);
        // A tall opaque sprite crosses a rear stroke and a side post.
        c.rect(left.0, back.1 + 5, right.0 - left.0 + 1, 44, body);
        pips.draw_building(&mut c, at, shape, (100, 100), true);
        assert_eq!(sample(&c, back.0, back.1 + 5), body);
        assert_eq!(sample(&c, left.0, left.1 + 3), WHITE);
        assert_eq!(sample(&c, right.0, right.1 + 3), WHITE);
        assert_eq!(sample(&c, left.0 + 6, left.1 + 3), WHITE);
        assert_eq!(sample(&c, right.0 - 6, right.1 + 3), WHITE);
        for (x, y) in [(0, 0), (-6, -3), (6, -3), (0, 5)] {
            assert_ne!(sample(&c, front.0 + x, front.1 + y), WHITE);
        }
        for point in [left, right, front] {
            let floor = point.1 + 15 * shape.2;
            assert_ne!(sample(&c, point.0, floor - 16), WHITE);
            assert_eq!(sample(&c, point.0, floor - 17) == WHITE, shape.2 == 5);
        }
    }
}

#[test]
fn building_brackets_draw_white_short_corners() {
    let pips = Pips::default();
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    // Positive HP + no pip art → brackets only (no diagonal sprites).
    pips.draw_building_rear(&mut c, (400, 400), (2, 2, 4));
    pips.draw_building(&mut c, (400, 400), (2, 2, 4), (800, 800), true);
    let top = (400, 325);
    assert_eq!(sample(&c, top.0, top.1), WHITE);
    // 1/4 toward right: (30*2/4, 15*2/4) = (15, 7)
    assert_eq!(sample(&c, top.0 + 15, top.1 + 7), WHITE);
    // vertical drop 15*4/4 = 15
    assert_eq!(sample(&c, top.0, top.1 + 15), WHITE);
    // mid-edge (half way to right) must stay empty — not a closed diamond
    assert_ne!(sample(&c, top.0 + 30, top.1 + 15), WHITE);

    let mut c2 = Canvas::new();
    c2.clear([0, 0, 0, 255]);
    let before = c2.pixels.clone();
    pips.draw_building_rear(&mut c2, (400, 400), (2, 2, 0));
    pips.draw_building(&mut c2, (400, 400), (2, 2, 0), (800, 800), true);
    assert_eq!(c2.pixels, before, "H=0 skips brackets");
}

#[test]
fn parse_ratio_accepts_percent_and_fraction() {
    assert!((parse_ratio(Some("50"), 0.5) - 0.5).abs() < 1e-9);
    assert_eq!(parse_ratio(Some("1%"), 0.5), 0.01);
    assert_eq!(parse_ratio(Some("1"), 0.5), 1.0);
    assert_eq!(parse_ratio(Some("105%"), 0.5), 0.5);
    assert!((parse_ratio(Some("25%"), 0.5) - 0.25).abs() < 1e-9);
    assert!((parse_ratio(Some("0.4"), 0.5) - 0.4).abs() < 1e-9);
    assert!((parse_ratio(None, 0.5) - 0.5).abs() < 1e-9);
    assert!((parse_ratio(Some("nope"), 0.5) - 0.5).abs() < 1e-9);
}

#[test]
fn selection_offset_follows_the_type_and_merged_rule_order() {
    let mut rules = Ini::parse(b"[Soldier]\nPixelSelectionBracketDelta=-8\n[Tank]\nPixelSelectionBracketDelta=10\n[Empty]\nPixelSelectionBracketDelta=bad").unwrap();
    rules.merge(
        &Ini::parse(
            b"[soldier]\npixelselectionbracketdelta=9\n[tank]\nPixelSelectionBracketDelta=0",
        )
        .unwrap(),
    );
    assert_eq!(selection_offsets(&rules), vec![("SOLDIER".to_string(), 9)]);
}

#[test]
fn loads_real_crops_and_paints_unit_and_building_pixels() {
    let root = temp_root("full");
    write_bytes(&root.join("palette.pal"), &solid_pal());
    write_bytes(
        &root.join("rules.ini"),
        b"[AudioVisual]\nConditionYellow=50\nConditionRed=25\n[Tall]\nPixelSelectionBracketDelta=-8\n[Short]\nPixelSelectionBracketDelta=9\n",
    );

    let brd_v: Vec<u8> = vec![4u8; 36 * 4];
    let brd_i: Vec<u8> = vec![4u8; 18 * 4];
    write_bytes(
        &root.join("pipbrd.shp"),
        &cropped_shp(
            36,
            4,
            &[
                (0, 0, 36, 4, brd_v.as_slice()),
                (0, 0, 18, 4, brd_i.as_slice()),
            ],
        ),
    );

    // Sheet 16x16. Frames 0..4 building; 15..=17 RA2 unit colors (h!=13).
    let empty: Vec<u8> = vec![5u8; 10 * 7];
    let green: Vec<u8> = vec![1u8; 10 * 7];
    let yellow: Vec<u8> = vec![2u8; 10 * 7];
    let red: Vec<u8> = vec![3u8; 10 * 7];
    let tiny: Vec<u8> = vec![1u8; 2 * 2];
    let occupy: Vec<u8> = vec![1u8; 2 * 2]; // placeholder frames 5..14
    let yel = vec![2u8; 4];
    let rd = vec![3u8; 4];
    let mut frames: Vec<(i16, i16, i16, i16, Vec<u8>)> = vec![
        (3, 5, 10, 7, empty.clone()),
        (3, 5, 10, 7, green.clone()),
        (3, 5, 10, 7, yellow.clone()),
        (3, 5, 10, 7, empty.clone()), // unused 3
        (3, 5, 10, 7, red.clone()),
    ];
    for _ in 5..15 {
        frames.push((0, 0, 2, 2, occupy.clone()));
    }
    // RA2 unit health: 15/16/17 as 2x2 green/yellow/red (h=2 ≠ 13)
    frames.push((7, 6, 2, 2, tiny.clone())); // 15 green
    frames.push((7, 6, 2, 2, yel));
    frames.push((7, 6, 2, 2, rd));

    let refs: Vec<(i16, i16, i16, i16, &[u8])> = frames
        .iter()
        .map(|(x, y, w, h, p)| (*x, *y, *w, *h, p.as_slice()))
        .collect();
    write_bytes(&root.join("pips.shp"), &cropped_shp(16, 16, &refs));

    let lib = open_ra2(&root);
    let pips = Pips::load(&lib, &Ini::parse(&lib.read("rules.ini").unwrap()).unwrap());
    assert!(pips.vehicle_brd.is_some());
    assert!(pips.infantry_brd.is_some());
    assert!(pips.unit_green.is_some());
    assert_eq!(pips.unit_green.as_ref().unwrap().img.w, 2);
    assert_eq!(pips.bld_green.as_ref().unwrap().img.w, 10);
    assert_eq!(pips.bld_green.as_ref().unwrap().img.h, 7);
    assert!((pips.yellow - 0.5).abs() < 1e-9);
    assert!((pips.red - 0.25).abs() < 1e-9);

    // pipbrd index 4 → 6-bit grey 40 → 160 after *4
    const BRD_GREY: [u8; 4] = [160, 160, 160, 255];

    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    pips.draw_unit(&mut c, (300, 300), 1, "", (240, 240), true, None);
    // On the shared 36x4 border sheet the vehicle anchor is (301, 274).
    let bx = 301 - 18;
    let by = 274 - 2;
    assert_ne!(sample(&c, bx + 2, by + 1), [0, 0, 0, 255], "border filled");
    assert_eq!(sample(&c, bx, by), BRD_GREY, "selected keeps pipbrd color");
    assert_ne!(sample(&c, bx, by), WHITE, "no solid white outline over rim");
    // Inner pip green (palette index 1 → 0,252,0)
    assert_eq!(sample(&c, bx + 1, by + 1), [0, 252, 0, 255]);

    // Hover: fill only — no pipbrd rim pixels at the frame corner.
    let mut hover = Canvas::new();
    hover.clear([0, 0, 0, 255]);
    pips.draw_unit(&mut hover, (300, 300), 0, "", (100, 100), false, None);
    let ibx = 311 - 18;
    let iby = 275 - 2;
    assert_eq!(
        sample(&hover, ibx, iby),
        [0, 0, 0, 255],
        "hover omits border"
    );
    assert_eq!(sample(&hover, ibx + 1, iby + 1), [0, 252, 0, 255]);
    assert_ne!(
        sample(&c, bx, by),
        sample(&hover, ibx, iby),
        "selected rim vs hover fill-only must differ"
    );

    // A type override shifts the whole strip, including the fill during hover.
    pips.draw_unit(&mut hover, (100, 100), 0, "tAll", (100, 100), true, None);
    assert_eq!(sample(&hover, 93, 65), BRD_GREY);
    assert_eq!(sample(&hover, 94, 66), [0, 252, 0, 255]);
    pips.draw_unit(&mut hover, (200, 100), 1, "SHORT", (240, 240), false, None);
    assert_eq!(sample(&hover, 183, 81), [0, 0, 0, 255]);
    assert_eq!(sample(&hover, 184, 82), [0, 252, 0, 255]);

    // Group numbers track the same type offsets as the bar.
    let badge = Image::new(10, 13, [32, 96, 221, 255].repeat(10 * 13));
    let blue = [32, 96, 221, 255];
    pips.draw_unit(
        &mut hover,
        (100, 100),
        0,
        "Tall",
        (100, 100),
        true,
        Some(&badge),
    );
    assert_eq!(sample(&hover, 83, 65), blue);
    assert_eq!(sample(&hover, 92, 77), blue);
    assert_eq!(sample(&hover, 93, 65), BRD_GREY);
    pips.draw_unit(
        &mut hover,
        (200, 100),
        1,
        "Short",
        (240, 240),
        false,
        Some(&badge),
    );
    assert_ne!(sample(&hover, 183, 85), blue);
    pips.draw_unit(
        &mut hover,
        (200, 100),
        1,
        "Short",
        (240, 240),
        true,
        Some(&badge),
    );
    assert_eq!(sample(&hover, 183, 84), BRD_GREY);
    assert_eq!(sample(&hover, 183, 85), blue);
    assert_eq!(sample(&hover, 192, 97), blue);

    // Building diagonal green pip near roof+(2,3) with crop offset.
    // Roof top for at.y=500, H=4: 500 - 15 - 60 = 425.
    let mut b = Canvas::new();
    b.clear([0, 0, 0, 255]);
    pips.draw_building(&mut b, (500, 500), (2, 2, 4), (800, 800), false);
    let start = (500 + 2, 425 + 3);
    // blit at start + (3,5) - (8,8) = start + (-5, -3)
    let px = start.0 - 5;
    let py = start.1 - 3;
    assert_eq!(sample(&b, px, py), [0, 252, 0, 255]);

    // Damaged building uses red band (ratio ≤ 0.25)
    let mut dmg = Canvas::new();
    dmg.clear([0, 0, 0, 255]);
    pips.draw_building(&mut dmg, (500, 500), (2, 2, 4), (100, 800), false);
    assert_eq!(sample(&dmg, px, py), [252, 0, 0, 255]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[ignore = "requires standard archives in RERA21_ASSETS"]
fn mounted_profile_badges_and_health() {
    let root = std::path::PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
    let load = |profile| {
        let lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
        Pips::load(&lib, &Ini::default())
    };
    let classic = load("ra2");
    let expanded = load("yuri");
    for pips in [&classic, &expanded] {
        assert!(pips.wrench.frames.len() >= 7);
        assert!(pips.wrench.frames[..7].iter().all(Option::is_some));
    }
    let symbols = |p: &Pips| {
        let sheet = &p.building_sheet;
        let pl = p.layout;
        let image = |s: &Option<Crop>| {
            let img = &s.as_ref().unwrap().img;
            assert!(as_pixels(&img.pixels).iter().any(|p| p[3] != 0));
            (img.w, img.h, img.pixels.clone())
        };
        [
            image(&sheet[pl.ranks[0]]),
            image(&sheet[pl.ranks[1]]),
            image(&sheet[pl.heal]),
            image(&p.resource[pl.round]),
            image(&p.unit_green),
            image(&p.unit_yellow),
            image(&p.unit_red),
        ]
    };
    let a = symbols(&classic);
    assert_eq!(a, symbols(&expanded));
    assert_ne!(a[0], a[1]);
    assert_ne!(a[4], a[6]);
    assert!(classic.layout.repair.is_none());
    assert!(expanded.building_sheet[expanded.layout.repair.unwrap()].is_some());
}

#[test]
fn profile_uses_fixed_slots_even_with_resized_or_broken_art() {
    let root = temp_root("yuri");
    write_bytes(&root.join("palette.pal"), &solid_pal());
    let mut frames: Vec<(i16, i16, i16, i16, Vec<u8>)> = Vec::new();
    let pad = vec![1u8; 2 * 2];
    for _ in 0..15 {
        frames.push((0, 0, 2, 2, pad.clone()));
    }
    // Custom elite symbol, deliberately not the stock dimensions.
    frames.push((0, 0, 2, 10, vec![1u8; 2 * 10]));
    let g = vec![1u8; 4];
    let y = vec![2u8; 4];
    let r = vec![3u8; 4];
    frames.push((0, 0, 2, 2, g)); // 16
    frames.push((0, 0, 2, 2, y)); // 17
    frames.push((0, 0, 2, 2, r)); // 18
    let refs: Vec<(i16, i16, i16, i16, &[u8])> = frames
        .iter()
        .map(|(x, y, w, h, p)| (*x, *y, *w, *h, p.as_slice()))
        .collect();
    write_bytes(&root.join("pips.shp"), &cropped_shp(16, 16, &refs));
    let brd = vec![4u8; 36 * 4];
    write_bytes(
        &root.join("pipbrd.shp"),
        &cropped_shp(36, 4, &[(0, 0, 36, 4, brd.as_slice())]),
    );
    let mut sheet = cropped_shp(16, 16, &refs);
    sheet[8 + 10 * 24 + 8] = 99; // unsupported compression in a passenger slot
    write_bytes(&root.join("pips.shp"), &sheet);
    let classic = Pips::load(&open_ra2(&root), &Ini::default());
    assert_eq!(classic.unit_green.as_ref().unwrap().img.h, 10);
    for name in ["langmd.mix", "ra2md.mix", "multimd.mix"] {
        write_bytes(&root.join(name), &td_mix(&[("m.ini", b"1")]));
    }
    let lib = Library::open(std::slice::from_ref(&root), "yuri").unwrap();
    let pips = Pips::load(&lib, &Ini::default());
    assert!(pips.building_sheet[10].is_none());
    assert_eq!(pips.building_sheet[15].as_ref().unwrap().img.h, 10);
    assert_eq!(
        &pips.unit_green.as_ref().unwrap().img.pixels[..4],
        &[0, 252, 0, 255]
    );
    assert_eq!(
        &pips.unit_red.as_ref().unwrap().img.pixels[..4],
        &[252, 0, 0, 255]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn elite_pulse_uses_the_remaining_scenario_clock_only() {
    let pips = Pips {
        elite_flash_ticks: 6,
        ..Default::default()
    };
    assert_eq!(pips.highlight(None), 0);
    assert_eq!(
        (0..8).map(|t| pips.highlight(Some(t))).collect::<Vec<_>>(),
        [128, 0, 0, 128, 128, 0, 0, 0]
    );
}

#[test]
fn missing_assets_do_not_invent_pixels() {
    let root = temp_root("empty");
    let lib = open_ra2(&root);
    let pips = Pips::load(&lib, &Ini::default());
    let mut c = Canvas::new();
    let clear = [11, 22, 33, 255];
    c.clear(clear);
    let before = c.pixels.clone();
    pips.draw_unit(&mut c, (100, 100), 1, "", (100, 100), true, None);
    // Building without art still may draw brackets when selected.
    pips.draw_building(&mut c, (100, 100), (1, 1, 0), (100, 100), false);
    assert_eq!(c.pixels, before);
    let _ = fs::remove_dir_all(&root);
}
