use super::*;
use crate::{
    ini::Ini,
    map::{MapTile, preview, preview_with_name},
};
use base64::{Engine, engine::general_purpose::STANDARD};

fn sample(w: usize, h: usize, seats: usize) -> (Map, Preview) {
    let mut tiles = Vec::new();
    for row in 0..h as i32 {
        for dx in 0..2 * w as i32 - 1 {
            let dy = row * 2 + dx % 2;
            let rx = 1 + (dx + dy) / 2;
            tiles.push(MapTile {
                dx,
                dy,
                rx,
                ry: dy + w as i32 + 1 - rx,
                index: (dx + dy) as usize % 100,
                sub: dx as usize % 3,
                z: (dy % 5) as u8,
            });
        }
    }
    let starts: Starts = tiles
        .iter()
        .step_by(tiles.len() / seats)
        .take(seats)
        .enumerate()
        .map(|(n, t)| (n as u32, (t.rx, t.ry)))
        .collect();
    let local = [0, 0, w as i32, h as i32];
    let map = Map {
        width: w,
        height: h,
        theater: "TEMPERATE".into(),
        local,
        tiles,
        waypoints: starts.clone(),
        overlays: Vec::new(),
    };
    let preview = Preview {
        width: w * 2,
        height: h,
        rgb: (0..6 * w * h).map(|n| n as u8).collect(),
        map_width: w,
        map_height: h,
        game_mode: Some("standard,unholy".into()),
        local,
        theater: map.theater.clone(),
        waypoints: starts,
    };
    (map, preview)
}

#[test]
fn small_map_is_independently_playable_without_extension() {
    let (mut map, image) = sample(16, 26, 8);
    for i in 0..70 {
        let tile = &map.tiles[(i / 31 * 31) + 30 - i % 31];
        map.overlays.push(Overlay {
            rx: tile.rx,
            ry: tile.ry,
            id: i as u8,
            data: (255 - i) as u8,
        });
    }
    let terrain = [((11, 15), "TREE01".to_owned())];
    let bytes = encode_skirmish(&map, &image, &terrain, "群岛").unwrap();
    assert_eq!(exported_seats(&bytes), Some(8));
    assert_eq!(
        bytes,
        encode_skirmish(&map, &image, &terrain, "群岛").unwrap()
    );
    let text = std::str::from_utf8(&bytes).unwrap();
    let classic = &text.as_bytes()[text.find("[Basic]").unwrap()..];
    assert_eq!(exported_seats(classic), None);
    assert_eq!(Map::parse(classic).unwrap(), map);
    assert_eq!(
        preview_with_name(classic).unwrap(),
        (image, Some("群岛".into()))
    );
    let ini = Ini::parse(classic).unwrap();
    assert_eq!(ini.get("Terrain", "15011"), Some("TREE01"));
    assert_eq!(ini.get("Basic", "NewINIFormat"), Some("4"));
    assert!(ini.section(EXTRA).is_none());
    for section in [
        "IsoMapPack5",
        "OverlayPack",
        "OverlayDataPack",
        "PreviewPack",
    ] {
        let rows = ini.section(section).unwrap();
        assert!(rows.iter().all(|(_, v)| v.len() <= 70));
        let first = STANDARD.decode(&rows[0].1[..8]).unwrap();
        if section != "PreviewPack" {
            let n = u16::from_le_bytes([first[2], first[3]]) as usize;
            assert_eq!(n, 8192.min(map.tiles.len() * 11 + 4));
        }
    }
}

#[test]
fn large_map_keeps_every_start_and_overlays_across_both_plane_edges() {
    let (mut map, image) = sample(328, 328, 160);
    // (528,321) would alias (16,322) with a flattened-only bounds test.
    let cells = [
        (16, 322),
        (511, 324),
        (512, 321),
        (528, 321),
        (321, 512),
        (321, 528),
    ];
    for (i, &(rx, ry)) in cells.iter().enumerate() {
        map.overlays.push(Overlay {
            rx,
            ry,
            id: (i + 101) as u8,
            data: (i * 11) as u8,
        });
    }
    map.overlays
        .sort_unstable_by_key(|o| ((o.rx + o.ry - 329) / 2, o.ry - o.rx));
    let terrain = [
        ((513, 326), "TREE12".to_string()),
        ((301, 551), "TREE04".to_string()),
    ];
    let bytes = encode_skirmish(&map, &image, &terrain, "Large").unwrap();
    assert_eq!(exported_seats(&bytes), Some(160));
    let parsed = Map::parse(&bytes).unwrap();
    assert_eq!(parsed.waypoints, map.waypoints);
    assert_eq!(parsed.overlays, map.overlays);
    assert!(parsed.tiles == map.tiles);
    assert!(preview(&bytes).unwrap() == image);
    let ini = Ini::parse(&bytes).unwrap();
    assert_eq!(ini.get(HEADER, "ExtraOverlays"), Some("4"));
    assert_eq!(ini.get("Terrain", "326513"), Some("TREE12"));
    assert_eq!(ini.get("Terrain", "551301"), Some("TREE04"));
}

#[test]
fn damaged_metadata_cannot_add_players_or_overwrite_standard_plane() {
    let (map, image) = sample(6, 4, 2);
    let text = String::from_utf8(encode_skirmish(&map, &image, &[], "Test").unwrap()).unwrap();
    for damaged in [
        text.replace("Seats=2", "Seats=160"),
        text.replace("Version=1", "Version=2"),
        text.replace("0=6001", "8=6001"),
        text.replace("0=6001", "0=0"),
        text.replace("0=6001", "0=8003"),
    ] {
        assert_eq!(exported_seats(damaged.as_bytes()), None);
        assert!(Map::parse(damaged.as_bytes()).is_err());
    }
    let extra = text.replace("ExtraOverlays=0", "ExtraOverlays=1");
    assert!(Map::parse(extra.as_bytes()).is_err());
    for row in ["6001=2,1", "6001=255,1", "999999=1,1"] {
        let damaged = format!("{extra}[{EXTRA}]\n{row}\n");
        assert!(Map::parse(damaged.as_bytes()).is_err());
    }
}

#[test]
fn invalid_export_data_cannot_inject_ini_or_silently_drop_cells() {
    let (mut map, image) = sample(6, 4, 2);
    assert!(encode_skirmish(&map, &image, &[], "x\n[Map]").is_err());
    let tree = ((1, 6), "TREE".to_string());
    assert!(encode_skirmish(&map, &image, &[tree.clone(), tree], "Test").is_err());
    map.overlays.push(Overlay {
        rx: 1,
        ry: 6,
        id: 255,
        data: 1,
    });
    assert!(encode_skirmish(&map, &image, &[], "Test").is_err());
    map.overlays[0].id = 1;
    map.overlays.push(map.overlays[0].clone());
    assert!(encode_skirmish(&map, &image, &[], "Test").is_err());
    map.overlays.clear();
    map.tiles[0].sub = 256;
    assert!(encode_skirmish(&map, &image, &[], "Test").is_err());
}

#[test]
fn empty_or_truncated_tile_stream_rejected_but_legacy_sparse_map_survives() {
    let header = b"[Map]\nTheater=SNOW\nSize=0,0,2,1\nLocalSize=0,0,2,1\n[IsoMapPack5]\n1=";
    assert!(Map::parse(&[&header[..], b"AAAAAA=="].concat()).is_err());
    let row = [1, 0, 2, 0, 3, 0, 0, 0, 0, 0, 0];
    let mut packed = String::new();
    pack::lzo(
        &mut packed,
        "IsoMapPack5",
        &row,
        &mut lzokay::compress::Dict::new(),
    )
    .unwrap();
    let (_, payload) = packed.split_once("1=").unwrap();
    let map = Map::parse(&[&header[..], payload.as_bytes()].concat()).unwrap();
    assert_eq!(map.tiles.len(), 3);
    assert_eq!(map.tiles[0].index, 3);
}
