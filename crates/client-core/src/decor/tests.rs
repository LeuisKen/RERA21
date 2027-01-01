use super::*;
use crate::canvas::as_pixels;
use rera21_assets::map::{Map, Overlay};
use rera21_assets::mix;
use rera21_match::battle::{LocalLight, Power};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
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

fn write_bytes(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut f = File::create(path).unwrap();
    f.write_all(bytes).unwrap();
}

fn raw_shp(w: i16, h: i16, frames: &[&[u8]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0i16.to_le_bytes());
    bytes.extend_from_slice(&w.to_le_bytes());
    bytes.extend_from_slice(&h.to_le_bytes());
    bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
    let header_end = 8 + frames.len() * 24;
    let mut payloads = Vec::new();
    for pixels in frames {
        let offset = (header_end + payloads.len()) as i32;
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&0i16.to_le_bytes());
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

fn solid_pal() -> [u8; 768] {
    // Index 1 → warm brown (legacy fixtures).
    rgb_pal(63, 56, 20)
}

/// 6-bit RGB for palette index 1 (scaled ×4 when parsed).
fn rgb_pal(r: u8, g: u8, b: u8) -> [u8; 768] {
    let mut pal = [0u8; 768];
    pal[3] = r;
    pal[4] = g;
    pal[5] = b;
    pal
}

fn rgba8(r6: u8, g6: u8, b6: u8) -> [u8; 4] {
    [
        r6.saturating_mul(4),
        g6.saturating_mul(4),
        b6.saturating_mul(4),
        255,
    ]
}

fn temp_root(label: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "rera21-decor-{}-{}-{}",
        label,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_ra2_mixes(root: &Path) {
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
}

pub(super) fn bare_land(theater: &str, overlays: Vec<(i32, i32, u8, u8)>) -> Terrain {
    let map = Map {
        width: 8,
        height: 8,
        theater: theater.into(),
        local: [0, 0, 8, 8],
        tiles: Vec::new(),
        waypoints: BTreeMap::new(),
        overlays: overlays
            .into_iter()
            .map(|(rx, ry, id, data)| Overlay { rx, ry, id, data })
            .collect(),
    };
    let root = temp_root("land");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &solid_pal());
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    let land = Terrain::load(&lib, "ra2", map).expect("empty terrain");
    let _ = fs::remove_dir_all(&root);
    land
}

impl Decor {
    /// Paint the scenery without light, shroud or a running battle.
    fn draw(&self, c: &mut Canvas, land: &Terrain, cam: (i32, i32), state: &BattleResponse) {
        let BattleResponse::State { tick, .. } = state else {
            panic!("{state:?}");
        };
        let view = View::unlit(land, cam, *tick);
        self.paint_items(c, &view, state, None, &[])
            .paint_before(c, i32::MAX, None);
    }
}

fn state_depleted(cells: Vec<[i32; 2]>) -> BattleResponse {
    state_at_tick(0, cells)
}

fn state_with_units(units: Vec<UnitDto>) -> BattleResponse {
    let mut state = state_at_tick(0, vec![]);
    if let BattleResponse::State { units: slot, .. } = &mut state {
        **slot = units;
    }
    state
}

fn base_unit(id: u32, x: i32, y: i32, hp: i32, type_id: &str) -> UnitDto {
    UnitDto {
        id,
        side: 0,
        kind: 2,
        x,
        y,
        hp,
        type_id: Some(type_id.to_string()),
        max_hp: Some(800),
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

fn state_at_tick(tick: u32, cells: Vec<[i32; 2]>) -> BattleResponse {
    BattleResponse::State {
        tick,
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
        power: Power::default(),
        depleted: Box::new(cells),
        vision: None,
        mission: None,
        cargo: None,
        controls: None,
        deployed: None,
        support: None,
        descents: None,
    }
}

fn fixture_lib() -> (PathBuf, Library) {
    fixture_lib_with_art(None)
}

/// Distinct index-1 colors: iso red, overlay green, unit blue, anim yellow, custom magenta.
fn fixture_lib_with_art(extra_art: Option<&str>) -> (PathBuf, Library) {
    let root = temp_root("decor");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
    write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
    write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
    write_bytes(&root.join("anim.pal"), &rgb_pal(63, 63, 0));
    write_bytes(&root.join("custom.pal"), &rgb_pal(63, 0, 63));
    write_bytes(&root.join("libtem.pal"), &rgb_pal(0, 63, 63));
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );

    // OverlayTypes: id 27 = CRUENTUS (gem), id 10 = GAWALL.
    let mut rules = String::from("[OverlayTypes]\n");
    for i in 0..40 {
        if i == 27 {
            rules.push_str(&format!("{i}=CRUENTUS\n"));
        } else if i == 10 {
            rules.push_str(&format!("{i}=GAWALL\n"));
        } else {
            rules.push_str(&format!("{i}=OV{i}\n"));
        }
    }
    rules.push_str("[CRUENTUS]\nImage=CRUENTUS\nTiberium=yes\n");
    rules.push_str("[GAWALL]\nImage=GAWALL\nWall=yes\nDamageLevels=1\n");
    rules.push_str("[TREE01]\nImage=TREE01\n");
    rules.push_str("[ORETREE]\nImage=ORETREE\nSpawnsTiberium=yes\n");
    rules.push_str("[CABHUT]\nImage=CABHUT\n");
    rules.push_str("[GACNST]\nImage=GACNST\n");
    rules.push_str("[RAIL1]\nImage=RAIL1\nLand=Railroad\n");
    rules.push_str("[CRATE1]\nImage=CRATE1\nCrate=yes\n");
    write_bytes(&root.join("rules.ini"), rules.as_bytes());

    let mut art = String::from(
        "[CRUENTUS]\nImage=CRUENTUS\nTheater=yes\n\
[GAWALL]\nImage=GAWALL\nTheater=yes\n\
[TREE01]\nImage=TREE01\nTheater=yes\nShadow=yes\n\
[ORETREE]\nImage=ORETREE\nTheater=yes\nShadow=yes\n\
[CABHUT]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[GACNST]\nImage=GACNST\nFoundation=4x4\n\
[RAIL1]\nImage=RAIL1\nTheater=yes\n\
[CRATE1]\nImage=CRATE1\nTheater=yes\n\
[OVISO]\nImage=OVISO\nTheater=yes\nTerrainPalette=yes\n\
[OVANIM]\nImage=OVANIM\nTheater=yes\nAnimPalette=yes\n\
[OVCUST]\nImage=OVCUST\nTheater=yes\nPalette=custom\n\
[OVALT]\nImage=OVALT\nTheater=yes\nAltPalette=yes\n\
",
    );
    if let Some(extra) = extra_art {
        art.push_str(extra);
    }
    write_bytes(&root.join("art.ini"), art.as_bytes());

    let px = [1u8; 16];
    // Body + shadow halves (2 frames).
    let shp2 = raw_shp(4, 4, &[&px, &px]);
    for name in [
        "cruentus.tem",
        "gawall.tem",
        "tree01.tem",
        "oretree.tem",
        "cabhut.shp",
        "gacnst.shp",
        "rail1.tem",
        "crate1.tem",
        "oviso.tem",
        "ovanim.tem",
        "ovcust.tem",
        "ovalt.tem",
    ] {
        write_bytes(&root.join(name), &shp2);
    }

    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    (root, lib)
}

fn first_non_bg_pixel(c: &Canvas, bg: [u8; 4]) -> Option<[u8; 4]> {
    as_pixels(&c.pixels).iter().find_map(|p| {
        let pix = [p[0], p[1], p[2], p[3]];
        if pix != bg { Some(pix) } else { None }
    })
}

fn bare_art() -> ObjectArt {
    ObjectArt {
        image: "X".into(),
        theater: true,
        terrain_palette: false,
        should_use_cell_drawer: false,
        anim_palette: false,
        alt_palette: false,
        custom_palette: None,
        has_shadow: false,
        foundation: "1x1".into(),
    }
}

fn ensure_ra2_theater_assets(root: &Path, theater: &str) {
    let key = theater.trim().to_ascii_lowercase();
    let spec = resolve_theater(&key, "ra2").expect("theater");
    write_bytes(&root.join(spec.overlay), &rgb_pal(0, 63, 0));
    write_bytes(&root.join(spec.iso), &rgb_pal(63, 0, 0));
    write_bytes(&root.join(spec.unit), &rgb_pal(0, 0, 63));
    let ini = match key.as_str() {
        "temperate" => "temperat.ini",
        "snow" => "snow.ini",
        "urban" => "urban.ini",
        _ => panic!("ra2 theater {theater}"),
    };
    write_bytes(
        &root.join(ini),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );
    let shp = raw_shp(4, 4, &[&[1u8; 16], &[1u8; 16]]);
    write_bytes(&root.join(format!("cruentus{}", spec.ext)), &shp);
    write_bytes(&root.join(format!("gawall{}", spec.ext)), &shp);
}

#[test]
fn default_is_empty_and_draw_is_noop() {
    let decor = Decor::default();
    assert!(decor.items.is_empty());
    let land = bare_land("TEMPERATE", vec![]);
    let mut c = Canvas::new();
    c.clear([10, 20, 30, 255]);
    let before = c.pixels.clone();
    decor.draw(&mut c, &land, (0, 0), &state_depleted(vec![]));
    assert_eq!(c.pixels, before);
}

#[test]
fn load_ore_terrain_and_neutral_skips_campaign_house() {
    let (root, lib) = fixture_lib();
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![Overlay {
                rx: 2,
                ry: 3,
                id: 27,
                data: 0,
            }],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    let map_ini = Ini::parse(
        b"[Terrain]\n5005=TREE01\n\
[Structures]\n0=Neutral,CABHUT,256,4,5,0\n1=Americans,GACNST,256,6,6,0\n",
    )
    .expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    // Gem overlay + tree + neutral hut; Americans yard skipped (campaign unit).
    assert_eq!(decor.items.len(), 3);
    assert!(
        decor
            .items
            .iter()
            .any(|i| i.ore && i.cell_rx == 2 && i.cell_ry == 3)
    );
    assert!(
        decor
            .items
            .iter()
            .any(|i| !i.ore && i.cell_rx == 5 && i.cell_ry == 5)
    );
    assert!(decor.items.iter().any(|i| i.cell_rx == 4 && i.cell_ry == 5));
    assert!(!decor.items.iter().any(|i| i.cell_rx == 6 && i.cell_ry == 6));
    assert!(!decor.frames.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn depleted_cells_borrow_ordered_snapshots_and_accept_unsorted_duplicates() {
    let sorted = state_depleted(vec![[-1, 7], [2, 3], [2, 3], [2, 9], [8, 1]]);
    let unordered = state_depleted(vec![[2, 9], [8, 1], [-1, 7], [2, 3], [2, 3]]);
    let ordered_index = DepletedCells::from_state(&sorted);
    let external_index = DepletedCells::from_state(&unordered);
    let BattleResponse::State { depleted, .. } = &sorted else {
        unreachable!();
    };
    assert!(matches!(
        &ordered_index,
        DepletedCells::Sorted(cells) if cells.as_ptr() == depleted.as_ptr()
    ));
    for cell in [[-1, 7], [2, 3], [2, 9], [8, 1], [3, 2], [2, 8], [8, 0]] {
        let expected = depleted.contains(&cell);
        assert_eq!(ordered_index.contains(cell), expected);
        assert_eq!(external_index.contains(cell), expected);
    }
    assert!(!DepletedCells::from_state(&state_depleted(Vec::new())).contains([2, 3]));
}

#[test]
fn depleted_ore_skips_blit_tree_remains() {
    let (root, lib) = fixture_lib();
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![Overlay {
                rx: 0,
                ry: 0,
                id: 27,
                data: 1,
            }],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    // Tree on a different cell so we can tell them apart.
    let map_ini = Ini::parse(b"[Terrain]\n1000=TREE01\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.len(), 2);

    let mut c = Canvas::new();
    c.clear([40, 40, 40, 255]);
    // Cam centered so (0,0) world projects near origin.
    let cam = land.world(0, 0);
    decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
    let with_ore = c.pixels.iter().filter(|&&b| b != 40).count();

    c.clear([40, 40, 40, 255]);
    decor.draw(&mut c, &land, cam, &state_depleted(vec![[0, 0]]));
    let without_ore = c.pixels.iter().filter(|&&b| b != 40).count();
    assert!(
        with_ore > without_ore,
        "ore should add pixels ({with_ore} vs {without_ore})"
    );
    assert!(without_ore > 0, "tree should still draw");
    let expected = c.pixels.clone();
    c.clear([40, 40, 40, 255]);
    decor.draw(
        &mut c,
        &land,
        cam,
        &state_depleted(vec![[6, 3], [0, 0], [0, 0]]),
    );
    assert!(
        c.pixels == expected,
        "unordered depletion must draw the same world"
    );
    c.clear([40, 40, 40, 255]);
    decor.draw(&mut c, &land, cam, &state_depleted(vec![[6, 3]]));
    assert_eq!(c.pixels.iter().filter(|&&b| b != 40).count(), with_ore);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_shp_does_not_panic_or_invent() {
    let (root, lib) = fixture_lib();
    let land = {
        let map = Map {
            width: 4,
            height: 4,
            theater: "TEMPERATE".into(),
            local: [0, 0, 4, 4],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![Overlay {
                rx: 1,
                ry: 1,
                id: 5, // OV5 — no SHP on disk
                data: 0,
            }],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    // OV5 is not wall/gem/ore → skipped. Missing tree SHP also skipped.
    let map_ini = Ini::parse(b"[Terrain]\n2001=MISSINGTREE\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(decor.items.is_empty());
    let mut c = Canvas::new();
    decor.draw(&mut c, &land, (0, 0), &state_depleted(vec![]));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn theater_and_overlay_helpers() {
    assert!(resolve_theater("temperate", "ra2").is_some());
    assert!(resolve_theater("desert", "ra2").is_none());
    assert!(resolve_theater("desert", "yuri").is_some());
    assert!(is_gem_overlay(27));
    assert!(is_ore_overlay(110));
    assert!(!is_ore_overlay(10));
    assert!(is_neutral_owner("Neutral"));
    assert!(!is_neutral_owner("Americans"));
    assert_eq!(parse_foundation("2x3"), (2, 3));
    assert_eq!(floor_div(-17, 16), -2);
}

#[test]
fn six_theater_overlay_palette_defaults() {
    let cases = [
        ("temperate", "ra2", "temperat.pal"),
        ("snow", "ra2", "snow.pal"),
        ("urban", "ra2", "urban.pal"),
        ("newurban", "yuri", "urbann.pal"),
        ("desert", "yuri", "desert.pal"),
        ("lunar", "yuri", "lunar.pal"),
    ];
    for (theater, profile, overlay_pal) in cases {
        let spec = resolve_theater(theater, profile).expect(theater);
        assert_eq!(spec.overlay, overlay_pal);
        let name = resolve_palette_name(
            &spec,
            spec.unit,
            &bare_art(),
            &HashMap::new(),
            Kind::Overlay,
        );
        assert_eq!(name, overlay_pal, "{theater} overlay default");
        let terrain = resolve_palette_name(
            &spec,
            spec.unit,
            &bare_art(),
            &HashMap::new(),
            Kind::Terrain,
        );
        assert_eq!(terrain, spec.iso, "{theater} terrain default iso");
        let building = resolve_palette_name(
            &spec,
            spec.unit,
            &bare_art(),
            &HashMap::new(),
            Kind::Building,
        );
        assert_eq!(building, spec.unit, "{theater} building default unit");
    }
}

#[test]
fn palette_priority_overrides() {
    let spec = resolve_theater("temperate", "ra2").unwrap();
    let unit = spec.unit;

    let mut art = bare_art();
    art.terrain_palette = true;
    assert_eq!(
        resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
        "isotem.pal"
    );

    art = bare_art();
    art.should_use_cell_drawer = true;
    assert_eq!(
        resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
        "isotem.pal"
    );

    art = bare_art();
    art.anim_palette = true;
    assert_eq!(
        resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
        "anim.pal"
    );

    art = bare_art();
    art.custom_palette = Some("custom".into());
    assert_eq!(
        resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
        "custom.pal"
    );
    assert_eq!(
        resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Building),
        "customtem.pal"
    );

    art = bare_art();
    art.custom_palette = Some("lib".into());
    assert_eq!(
        resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
        "libtem.pal"
    );

    art = bare_art();
    art.alt_palette = true;
    assert_eq!(
        resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
        unit
    );

    // Wall wins over TerrainPalette.
    art = bare_art();
    art.terrain_palette = true;
    let mut rules = HashMap::new();
    rules.insert("Wall".into(), "yes".into());
    assert_eq!(
        resolve_palette_name(&spec, unit, &art, &rules, Kind::Overlay),
        unit
    );

    // Ore tree.
    rules = HashMap::new();
    rules.insert("SpawnsTiberium".into(), "yes".into());
    assert_eq!(
        resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Terrain),
        unit
    );

    // Railroad / crate → iso.
    rules = HashMap::new();
    rules.insert("Land".into(), "Railroad".into());
    assert_eq!(
        resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Overlay),
        "isotem.pal"
    );
    rules = HashMap::new();
    rules.insert("Crate".into(), "yes".into());
    assert_eq!(
        resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Overlay),
        "isotem.pal"
    );

    // Tiberium does not change palette (overlay default).
    rules = HashMap::new();
    rules.insert("Tiberium".into(), "yes".into());
    assert_eq!(
        resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Overlay),
        "temperat.pal"
    );

    // Gate → unit on terrain.
    rules = HashMap::new();
    rules.insert("Gate".into(), "yes".into());
    assert_eq!(
        resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Terrain),
        unit
    );
}

#[test]
fn bucket_cull_skips_far_cells() {
    let (root, lib) = fixture_lib();
    let land = {
        let map = Map {
            width: 64,
            height: 64,
            theater: "TEMPERATE".into(),
            local: [0, 0, 64, 64],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![Overlay {
                rx: 50,
                ry: 50,
                id: 27,
                data: 0,
            }],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    let map_ini = Ini::default();
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.len(), 1);
    let mut c = Canvas::new();
    c.clear([7, 7, 7, 255]);
    // Camera at (0,0) world — cell 50,50 is far outside the 1112×960 view.
    decor.draw(&mut c, &land, (0, 0), &state_depleted(vec![]));
    assert!(
        as_pixels(&c.pixels).iter().all(|p| *p == [7, 7, 7, 255]),
        "far overlay must be culled"
    );

    // Same object with camera on its cell must appear (positive cull check).
    c.clear([7, 7, 7, 255]);
    let cam = land.world(50, 50);
    decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
    assert!(
        as_pixels(&c.pixels).iter().any(|p| *p != [7, 7, 7, 255]),
        "overlay in viewport must draw"
    );
    // Both the bucket query and per-sprite culling must reach a newly exposed corner.
    c.resize(1900, 1240);
    c.clear([7, 7, 7, 255]);
    let corner = (cam.0 + ORIGIN_X - 1700, cam.1 + ORIGIN_Y - 1210);
    decor.draw(&mut c, &land, corner, &state_depleted(vec![]));
    assert!(
        as_pixels(&c.pixels)
            .chunks_exact(c.w)
            .skip(1160)
            .any(|row| row[1650..1732].iter().any(|p| *p != [7, 7, 7, 255]))
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pixel_ore_wall_tree_and_ore_tree_use_distinct_palettes() {
    let (root, lib) = fixture_lib();
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![
                Overlay {
                    rx: 0,
                    ry: 0,
                    id: 27,
                    data: 0,
                },
                Overlay {
                    rx: 1,
                    ry: 0,
                    id: 10,
                    data: 0,
                },
            ],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    let map_ini = Ini::parse(b"[Terrain]\n2000=TREE01\n3000=ORETREE\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.len(), 4);

    let bg = [1, 2, 3, 255];
    let sample = |rx: i32, ry: i32| {
        let mut c = Canvas::new();
        c.clear(bg);
        // Draw only the matching cell by culling others via camera on that cell
        // and checking the body frame color baked at load time.
        let item = decor
            .items
            .iter()
            .find(|i| i.cell_rx == rx && i.cell_ry == ry)
            .expect("item");
        let body = &decor.frames[item.body];
        as_pixels(&body.pixels).iter().find_map(|p| {
            if p[3] > 0 {
                Some([p[0], p[1], p[2], p[3]])
            } else {
                None
            }
        })
    };

    assert_eq!(sample(0, 0), Some(rgba8(0, 63, 0)), "ore → overlay pal");
    assert_eq!(sample(1, 0), Some(rgba8(0, 0, 63)), "wall → unit pal");
    let wall = decor.items.iter().find(|item| item.cell_rx == 1).unwrap();
    assert_eq!(wall.overlay, OverlayState::Wall(10));
    for height in [60, 64, 66, 70, 74, 100] {
        assert_eq!(wall.anchor.top(100, height) + height / 2, 88);
    }
    assert!(decor.frames[wall.body].has_relief());
    for session in [None, Some(&BattleSession::new())] {
        let frame = decor
            .live_frame(wall, session)
            .expect("preview retains map wall");
        assert_eq!((frame.body, frame.shadow), (wall.body, wall.shadow));
    }
    assert_eq!(sample(0, 2), Some(rgba8(63, 0, 0)), "tree → iso pal");
    assert_eq!(sample(0, 3), Some(rgba8(0, 0, 63)), "ore tree → unit pal");

    // Live blit of a gem-only map paints overlay green (not iso red).
    let gem_land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![Overlay {
                rx: 0,
                ry: 0,
                id: 27,
                data: 0,
            }],
        };
        Terrain::load(&lib, "ra2", map).expect("gem land")
    };
    let gem_decor = Decor::load(&lib, "ra2", &gem_land, &Ini::default());
    let mut c = Canvas::new();
    c.clear(bg);
    let cam = gem_land.world(0, 0);
    gem_decor.draw(&mut c, &gem_land, cam, &state_depleted(vec![]));
    let pix = first_non_bg_pixel(&c, bg).expect("drawn");
    assert_eq!(pix, rgba8(0, 63, 0), "blit uses overlay palette");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pixel_explicit_art_palette_overrides() {
    let (root, lib) = fixture_lib();
    // Remap gem art entries via type alias sections already in art.ini;
    // place overlays that use OV* art by temporarily pointing CRUENTUS Image.
    // Direct frame bake through resolve + warm path: load four decor items
    // using Terrain types that carry explicit palette flags.
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: Vec::new(),
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    // Register override types as Terrain so they load without wall/ore filter.
    let map_ini = Ini::parse(
        b"[Terrain]\n\
1000=OVISO\n\
2000=OVANIM\n\
3000=OVCUST\n\
4000=OVALT\n",
    )
    .expect("ini");
    // Terrain rules need Image + art; OVISO etc. are in art.ini. Add rules stubs.
    // rules.ini already lacks these — rules_for_placed_type still finds art via type name.
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.len(), 4);
    let color = |rx: i32, ry: i32| {
        let item = decor
            .items
            .iter()
            .find(|i| i.cell_rx == rx && i.cell_ry == ry)
            .expect("item");
        as_pixels(&decor.frames[item.body].pixels)
            .iter()
            .find_map(|p| {
                if p[3] > 0 {
                    Some([p[0], p[1], p[2], p[3]])
                } else {
                    None
                }
            })
    };
    assert_eq!(color(0, 1), Some(rgba8(63, 0, 0)), "TerrainPalette → iso");
    assert_eq!(color(0, 2), Some(rgba8(63, 63, 0)), "AnimPalette → anim");
    assert_eq!(color(0, 3), Some(rgba8(63, 0, 63)), "Palette=custom");
    assert_eq!(color(0, 4), Some(rgba8(0, 0, 63)), "AltPalette → unit");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pixel_snow_and_urban_ore_use_theater_overlay_pal() {
    for theater in ["SNOW", "URBAN"] {
        let root = temp_root("theater");
        write_ra2_mixes(&root);
        // Reuse temperate rules/art/shp from fixture pattern.
        let (base, _) = fixture_lib();
        for name in [
            "rules.ini",
            "art.ini",
            "cruentus.tem",
            "gawall.tem",
            "tree01.tem",
            "oretree.tem",
            "cabhut.shp",
            "gacnst.shp",
            "anim.pal",
            "custom.pal",
            "libtem.pal",
        ] {
            if base.join(name).exists() {
                fs::copy(base.join(name), root.join(name)).unwrap();
            }
        }
        ensure_ra2_theater_assets(&root, theater);
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: theater.into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![Overlay {
                    rx: 0,
                    ry: 0,
                    id: 27,
                    data: 0,
                }],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        let decor = Decor::load(&lib, "ra2", &land, &Ini::default());
        assert_eq!(decor.items.len(), 1, "{theater}");
        let body = &decor.frames[decor.items[0].body];
        let pix = as_pixels(&body.pixels).iter().find_map(|p| {
            if p[3] > 0 {
                Some([p[0], p[1], p[2], p[3]])
            } else {
                None
            }
        });
        assert_eq!(pix, Some(rgba8(0, 63, 0)), "{theater} ore overlay pal");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&base);
    }
}

#[test]
fn shroud_culling_keeps_partial_edges_and_clipped_sprites() {
    let rows = [(0, 0), (6, 13), (3, 18), (0, 0)];
    assert!(!shrouded(&[], 0, 0, 30, 4, 40));
    assert!(shrouded(&rows, 0, -1, 6, 3, 40));
    assert!(!shrouded(&rows, 0, -1, 7, 3, 40));
    assert!(!shrouded(&rows, 17, 2, 5, 3, 40));
    assert!(shrouded(&rows, 18, 2, 5, 3, 40));
    assert!(!shrouded(&rows, 18, 2, 5, 3, 22));
    assert!(shrouded(&rows, -5, 3, 14, 7, 40));
    assert!(!shrouded(&rows, -5, 2, 14, 7, 40));
}

#[test]
fn frame_cache_key_separates_palette() {
    assert_ne!(
        frame_key("a.tem", 0, "body", "temperat.pal"),
        frame_key("a.tem", 0, "body", "isotem.pal")
    );
    assert_eq!(
        frame_key("A.TEM", 1, "body", "UnitTem.PAL"),
        frame_key("a.tem", 1, "body", "unittem.pal")
    );
}

#[test]
fn flat_and_sloped_patterns_use_map_coordinates_and_species() {
    assert_eq!(mineral_pattern(27, 53, 68, 0), Some(31));
    assert_eq!(mineral_pattern(31, 54, 68, 0), Some(27));
    assert_eq!(mineral_pattern(27, 54, 67, 0), Some(33));
    assert_eq!(mineral_pattern(102, 51, 69, 0), Some(105));
    assert_eq!(mineral_pattern(104, 51, 70, 0), Some(108));
    assert_eq!(mineral_pattern(113, 52, 70, 0), Some(106));
    assert_eq!(mineral_pattern(102, 51, 69, 1), Some(115));
    assert_eq!(mineral_pattern(102, 51, 69, 4), Some(121));
    assert_eq!(mineral_pattern(127, 51, 69, 4), Some(146));
    assert_eq!(mineral_pattern(147, 51, 69, 4), Some(166));
    assert_eq!(mineral_pattern(27, 51, 69, 4), None);
    assert_eq!(mineral_pattern(122, 51, 69, 0), None);
}

#[test]
fn theater_yes_prefers_theater_ext_undeclared_prefers_shp() {
    let root = temp_root("shp-prio");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &solid_pal());
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );
    let px = [1u8; 16];
    let shp = raw_shp(4, 4, &[&px, &px]);
    // Both extensions present for THEATORE / PLAINORE.
    write_bytes(&root.join("theatore.tem"), &shp);
    write_bytes(&root.join("theatore.shp"), &shp);
    write_bytes(&root.join("plainore.tem"), &shp);
    write_bytes(&root.join("plainore.shp"), &shp);
    // Only theater file for FALLBACKORE.
    write_bytes(&root.join("fallbackore.tem"), &shp);
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    let theater = resolve_theater("temperate", "ra2").unwrap();

    let mut yes = bare_art();
    yes.image = "THEATORE".into();
    yes.theater = true;
    assert_eq!(
        resolve_shp(&lib, &yes, &theater).as_deref(),
        Some("theatore.tem")
    );

    let mut no = bare_art();
    no.image = "PLAINORE".into();
    no.theater = false;
    assert_eq!(
        resolve_shp(&lib, &no, &theater).as_deref(),
        Some("plainore.shp")
    );

    let mut only_tem = bare_art();
    only_tem.image = "FALLBACKORE".into();
    only_tem.theater = false;
    assert_eq!(
        resolve_shp(&lib, &only_tem, &theater).as_deref(),
        Some("fallbackore.tem"),
        "undeclared keeps theater-ext compat fallback"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tiberium_pattern_remaps_by_cell_keeps_data_frame() {
    let root = temp_root("ore-pattern");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
    write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
    write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );

    let mut rules = String::from("[OverlayTypes]\n");
    for i in 0..40 {
        if (27..=38).contains(&i) {
            rules.push_str(&format!("{i}=GEM{i}\n"));
        } else {
            rules.push_str(&format!("{i}=OV{i}\n"));
        }
    }
    for i in 27..=38 {
        rules.push_str(&format!("[GEM{i}]\nImage=GEM{i}\nTiberium=yes\n"));
    }
    write_bytes(&root.join("rules.ini"), rules.as_bytes());

    // Shadow=no keeps both SHP frames as body (ore path already uses
    // shadow_hint=0; avoid accidental half-sheet shadow split).
    let mut art = String::new();
    for i in 27..=38 {
        art.push_str(&format!("[GEM{i}]\nImage=GEM{i}\nTheater=yes\nShadow=no\n"));
    }
    write_bytes(&root.join("art.ini"), art.as_bytes());

    // Two recognizable body frames per pattern: index 0 is transparent;
    // frame0 marks variant slot, frame1 marks variant+8 (mod 16).
    // Expected: gem33 → slots 6 / 14; gem27 → slots 0 / 8.
    for i in 27..=38 {
        let mark = (i as usize - 27).min(15);
        let mut frame0 = [0u8; 16];
        let mut frame1 = [0u8; 16];
        frame0[mark] = 1;
        frame1[(mark + 8) % 16] = 1;
        let file = raw_shp(4, 4, &[&frame0, &frame1]);
        write_bytes(&root.join(format!("gem{i}.tem")), &file);
    }

    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![
                // Same original id 27; pattern ids differ by cell (36 vs 31).
                Overlay {
                    rx: 0,
                    ry: 0,
                    id: 27,
                    data: 1,
                },
                Overlay {
                    rx: 2,
                    ry: 3,
                    id: 27,
                    data: 1,
                },
                // Same cell (2,3), id 30 → same Cruentus pattern 33; data=1
                // reuses the same cached body frame as id 27 above.
                Overlay {
                    rx: 2,
                    ry: 3,
                    id: 30,
                    data: 1,
                },
                // Same variant 31, data=0 → different body frame index.
                Overlay {
                    rx: 2,
                    ry: 3,
                    id: 30,
                    data: 0,
                },
            ],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    let mut decor = Decor::load(&lib, "ra2", &land, &Ini::default());
    assert_eq!(decor.items.len(), 4);

    let bodies_at = |rx: i32, ry: i32| -> Vec<usize> {
        decor
            .items
            .iter()
            .filter(|i| i.cell_rx == rx && i.cell_ry == ry && i.ore)
            .map(|i| i.body)
            .collect()
    };
    let a = bodies_at(0, 0);
    let b = bodies_at(2, 3);
    assert_eq!(a.len(), 1);
    assert_eq!(b.len(), 3);
    // body is a per-frame cache index, not a file id.
    // (0,0)→27 data=1 and (2,3)→33 data=1 use different pattern frames.
    assert_ne!(a[0], b[0]);
    // Same cell, ids 27/30 both remap to pattern 33 with data=1 → same frame.
    assert_eq!(b[0], b[1]);
    // data=0 keeps the same variant SHP but a distinct frame index.
    assert_ne!(b[0], b[2]);

    let overlay_green = rgba8(0, 63, 0);
    let opaque_slots = |body: usize| -> Vec<(usize, [u8; 4])> {
        as_pixels(&decor.frames[body].pixels)
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                if p[3] == 0 {
                    None
                } else {
                    Some((i, [p[0], p[1], p[2], p[3]]))
                }
            })
            .collect()
    };
    // Pattern 27 / data=1 → opaque only at slot 8 (not shadow cover).
    let pix27 = opaque_slots(a[0]);
    assert_eq!(pix27, vec![(8, overlay_green)]);
    // Pattern 33 / data=1 → opaque only at slot 14.
    let pix33_d1 = opaque_slots(b[0]);
    assert_eq!(pix33_d1, vec![(14, overlay_green)]);
    assert_eq!(opaque_slots(b[1]), pix33_d1);
    // Pattern 33 / data=0 → opaque only at slot 6.
    let pix33_d0 = opaque_slots(b[2]);
    assert_eq!(pix33_d0, vec![(6, overlay_green)]);
    assert_ne!(pix27, pix33_d1);
    assert_ne!(pix33_d0, pix33_d1);
    decor.apply_mineral_update(3, 2, Some(38), Some(1));
    assert_eq!(decor.items.len(), 5);
    assert_eq!(decor.items[4].body, b[0]);
    assert!(decor.buckets[&bucket_key(3, 2)].contains(&4));
    decor.apply_mineral_update(3, 2, None, None);
    assert!(decor.items[4].ore_gone);
    decor.apply_mineral_update(3, 2, Some(27), Some(0));
    assert_eq!(decor.items.len(), 5);
    assert!(!decor.items[4].ore_gone);
    assert_eq!(decor.items[4].body, b[2]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_pattern_art_falls_back_to_original() {
    let (root, lib) = fixture_lib();
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![Overlay {
                rx: 3,
                ry: 3,
                id: 27,
                data: 0,
            }],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    // Pattern id 36 has no SHP in fixture_lib → must keep CRUENTUS.
    let decor = Decor::load(&lib, "ra2", &land, &Ini::default());
    assert_eq!(decor.items.len(), 1);
    assert!(decor.items[0].ore);
    assert!(!decor.frames.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn apply_ore_update_swaps_pixels_none_hides_keeps_neighbors() {
    let root = temp_root("ore-update");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
    write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
    write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );

    let mut rules = String::from("[OverlayTypes]\n");
    for i in 0..40 {
        if i == 27 {
            rules.push_str("27=CRUENTUS\n");
        } else {
            rules.push_str(&format!("{i}=OV{i}\n"));
        }
    }
    rules.push_str("[CRUENTUS]\nImage=CRUENTUS\nTiberium=yes\n");
    rules.push_str("[TREE01]\nImage=TREE01\n");
    write_bytes(&root.join("rules.ini"), rules.as_bytes());
    write_bytes(
        &root.join("art.ini"),
        b"[CRUENTUS]\nImage=CRUENTUS\nTheater=yes\nShadow=no\n\
[TREE01]\nImage=TREE01\nTheater=yes\nShadow=no\n",
    );

    // 12 body frames; frame n paints only slot n (unique pixel fingerprint).
    let mut frames: Vec<[u8; 16]> = Vec::new();
    let mut frame_refs: Vec<&[u8]> = Vec::new();
    for i in 0..12 {
        let mut px = [0u8; 16];
        px[i] = 1;
        frames.push(px);
    }
    for px in &frames {
        frame_refs.push(px.as_slice());
    }
    let ore_shp = raw_shp(4, 4, &frame_refs);
    write_bytes(&root.join("cruentus.tem"), &ore_shp);
    // Distinct tree mark at slot 15 so same-cell tree stays visible after ore None.
    let mut tree_px = [0u8; 16];
    tree_px[15] = 1;
    write_bytes(
        &root.join("tree01.tem"),
        &raw_shp(4, 4, &[&tree_px, &tree_px]),
    );

    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![
                Overlay {
                    rx: 0,
                    ry: 0,
                    id: 27,
                    data: 5,
                },
                Overlay {
                    rx: 1,
                    ry: 0,
                    id: 27,
                    data: 7,
                },
            ],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    // Tree shares (0,0) with ore — update must not clear it.
    let map_ini = Ini::parse(b"[Terrain]\n0=TREE01\n").expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.iter().filter(|i| i.ore).count(), 2);
    assert!(
        decor
            .items
            .iter()
            .any(|i| !i.ore && i.cell_rx == 0 && i.cell_ry == 0)
    );
    // Shared sheet prewarms 0..=11 once for both cells.
    assert_eq!(decor.ore_sheets.len(), 1);
    assert_eq!(decor.ore_sheets[0].len(), 12);

    let overlay_green = rgba8(0, 63, 0);
    let opaque_slots = |decor: &Decor, body: usize| -> Vec<(usize, [u8; 4])> {
        as_pixels(&decor.frames[body].pixels)
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                if p[3] == 0 {
                    None
                } else {
                    Some((i, [p[0], p[1], p[2], p[3]]))
                }
            })
            .collect()
    };
    fn ore_at(decor: &Decor, rx: i32, ry: i32) -> &DrawItem {
        decor
            .items
            .iter()
            .find(|i| i.ore && i.cell_rx == rx && i.cell_ry == ry)
            .expect("ore")
    }

    assert_eq!(
        opaque_slots(&decor, ore_at(&decor, 0, 0).body),
        vec![(5, overlay_green)]
    );
    assert_eq!(
        opaque_slots(&decor, ore_at(&decor, 1, 0).body),
        vec![(7, overlay_green)]
    );

    let neighbor_body_before = ore_at(&decor, 1, 0).body;
    let tree_body_before = decor
        .items
        .iter()
        .find(|i| !i.ore && i.cell_rx == 0 && i.cell_ry == 0)
        .expect("tree")
        .body;

    decor.apply_mineral_update(0, 0, None, Some(3));
    assert!(!ore_at(&decor, 0, 0).ore_gone);
    assert_eq!(
        opaque_slots(&decor, ore_at(&decor, 0, 0).body),
        vec![(3, overlay_green)]
    );
    assert_eq!(ore_at(&decor, 1, 0).body, neighbor_body_before);
    assert_eq!(
        decor
            .items
            .iter()
            .find(|i| !i.ore && i.cell_rx == 0 && i.cell_ry == 0)
            .expect("tree")
            .body,
        tree_body_before
    );

    // Some(0) must remain drawable.
    decor.apply_mineral_update(0, 0, None, Some(0));
    assert!(!ore_at(&decor, 0, 0).ore_gone);
    assert_eq!(
        opaque_slots(&decor, ore_at(&decor, 0, 0).body),
        vec![(0, overlay_green)]
    );

    let bg = [9, 9, 9, 255];
    let mut c = Canvas::new();
    c.clear(bg);
    let cam = land.world(0, 0);
    decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
    assert!(
        as_pixels(&c.pixels).contains(&overlay_green),
        "Some(0) must still blit ore"
    );

    decor.apply_mineral_update(0, 0, None, None);
    assert!(ore_at(&decor, 0, 0).ore_gone);
    assert!(!ore_at(&decor, 1, 0).ore_gone);

    c.clear(bg);
    decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
    // Tree (iso red) remains on the cleared ore cell; neighbor ore untouched.
    let tree_red = rgba8(63, 0, 0);
    assert!(
        as_pixels(&c.pixels).contains(&tree_red),
        "same-cell tree must remain after ore None"
    );
    assert_eq!(
        opaque_slots(&decor, ore_at(&decor, 1, 0).body),
        vec![(7, overlay_green)]
    );

    // Neighbor still draws when camera is on its cell.
    c.clear(bg);
    let cam1 = land.world(1, 0);
    decor.draw(&mut c, &land, cam1, &state_depleted(vec![]));
    assert!(
        as_pixels(&c.pixels).contains(&overlay_green),
        "neighbor ore must keep drawing"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn apply_ore_update_clamps_past_sheet_and_ignores_non_ore_cells() {
    let (root, lib) = fixture_lib();
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![Overlay {
                rx: 2,
                ry: 2,
                id: 27,
                data: 0,
            }],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    let map_ini = Ini::parse(b"[Terrain]\n3003=TREE01\n").expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    let tree_body = decor
        .items
        .iter()
        .find(|i| !i.ore && i.cell_rx == 3 && i.cell_ry == 3)
        .expect("tree")
        .body;
    let ore_body = decor.items.iter().find(|i| i.ore).expect("ore").body;
    // Fixture SHP has 2 body frames → sheet length 2; out-of-range clamps.
    decor.apply_mineral_update(2, 2, None, Some(200));
    let ore = decor.items.iter().find(|i| i.ore).expect("ore");
    assert!(!ore.ore_gone);
    assert_ne!(ore.body, ore_body);
    assert_eq!(decor.ore_sheets.first().map(|s| s.len()), Some(2));
    // Non-ore cell update is a no-op.
    decor.apply_mineral_update(3, 3, None, None);
    assert_eq!(
        decor
            .items
            .iter()
            .find(|i| !i.ore && i.cell_rx == 3 && i.cell_ry == 3)
            .expect("tree")
            .body,
        tree_body
    );
    let _ = fs::remove_dir_all(&root);
}

fn fixture_lib_with_lights() -> (PathBuf, Library) {
    let (root, _) = fixture_lib();
    // Rebuild library after appending light rules / art / SHP.
    let mut rules = fs::read_to_string(root.join("rules.ini")).unwrap();
    rules.push_str(
        "[BuildingTypes]\n0=GALITE\n1=POSLAMP\n2=NEGLAMP\n3=INVISLIT\n4=MAPLIT\n\
[GALITE]\nImage=GALITE\nInvisibleInGame=yes\nLightVisibility=5000\n\
LightIntensity=0.05\nLightRedTint=1\nLightGreenTint=1\nLightBlueTint=1\n\
[POSLAMP]\nImage=CABHUT\nLightVisibility=512\nLightIntensity=0.2\n\
LightRedTint=1\nLightGreenTint=0.5\nLightBlueTint=0.25\n\
[NEGLAMP]\nImage=CABHUT\nLightVisibility=512\nLightIntensity=-0.2\n\
LightRedTint=1\nLightGreenTint=1\nLightBlueTint=1\n\
[INVISLIT]\nImage=CABHUT\nInvisibleInGame=yes\nLightVisibility=512\n\
LightIntensity=0.15\n\
[MAPLIT]\nImage=GALITE\nInvisibleInGame=yes\nLightVisibility=256\n\
LightIntensity=0.01\nLightRedTint=1\nLightGreenTint=1\nLightBlueTint=1\n",
    );
    write_bytes(&root.join("rules.ini"), rules.as_bytes());
    let mut art = fs::read_to_string(root.join("art.ini")).unwrap();
    art.push_str(
        "[GALITE]\nImage=GALITE\nFoundation=1x1\n\
[POSLAMP]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[NEGLAMP]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[INVISLIT]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[MAPLIT]\nImage=GALITE\nFoundation=1x1\n",
    );
    write_bytes(&root.join("art.ini"), art.as_bytes());
    let shp = raw_shp(4, 4, &[&[1u8; 16], &[1u8; 16]]);
    write_bytes(&root.join("galite.shp"), &shp);
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    (root, lib)
}

fn pixel_at(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
    let i = (y as usize * c.w + x as usize) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

/// Light of one cell once the living buildings of `state` are known.
fn cell_light(
    decor: &mut Decor,
    land: &Terrain,
    state: &BattleResponse,
    (x, y): (i32, i32),
) -> Option<LocalLight> {
    decor.prepare_lights(land, state);
    decor.cell_lights.at(x, y)
}

#[test]
fn map_override_changes_light_intensity_and_tint() {
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    let base = Ini::parse(b"[Structures]\n0=Neutral,MAPLIT,256,2,2,0\n").expect("ini");
    let over = Ini::parse(
        b"[MAPLIT]\nLightIntensity=0.4\nLightRedTint=2\nLightGreenTint=0\nLightBlueTint=0\n\
[Structures]\n0=Neutral,MAPLIT,256,2,2,0\n",
    )
    .expect("ini");
    let decor_base = Decor::load(&lib, "ra2", &land, &base);
    let decor_over = Decor::load(&lib, "ra2", &land, &over);
    let light = |decor: &Decor| {
        assert_eq!(decor.lamps.len(), 1);
        decor.lamps[0].sample
    };
    assert_eq!(
        light(&decor_base),
        LocalLight {
            power: 10,
            tint: [1000; 3]
        }
    );
    assert_eq!(
        light(&decor_over),
        LocalLight {
            power: 400,
            tint: [2000, 0, 0]
        }
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn positive_and_negative_lamps_brighten_or_darken() {
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    let state = state_depleted(vec![]);
    for (lamp, power) in [("POSLAMP", 200), ("NEGLAMP", -199)] {
        let map = format!("[Structures]\n0=Neutral,{lamp},256,1,1,0\n");
        let map_ini = Ini::parse(map.as_bytes()).expect("ini");
        let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
        let light = cell_light(&mut decor, &land, &state, (1, 1)).unwrap();
        assert_eq!(light.power, power);
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn galite_and_invisible_lights_have_no_model_pixels() {
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(
        b"[Structures]\n0=Neutral,GALITE,256,3,3,0\n1=Neutral,INVISLIT,256,4,4,0\n\
2=Americans,GALITE,256,5,5,0\n",
    )
    .expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    // Three lamps (all Structures), zero body items (pure / invisible).
    assert_eq!(decor.lamps.len(), 3);
    assert!(decor.items.is_empty());
    assert!(decor.frames.is_empty());

    let mut c = Canvas::new();
    let bg = [40u8, 40, 40, 255];
    c.clear(bg);
    let cam = land.world(3, 3);
    let state = state_depleted(vec![]);
    decor.draw(&mut c, &land, cam, &state);
    assert!(
        as_pixels(&c.pixels).iter().all(|p| *p == bg),
        "pure/invisible lamps must not blit structure SHP pixels"
    );
    assert!(cell_light(&mut decor, &land, &state, (3, 3)).is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn map_can_make_a_light_visible_without_changing_its_image() {
    let (root, lib) = fixture_lib_with_lights();
    let mut land = bare_land("TEMPERATE", vec![]);
    land.mark_site(3, 3, 1, 1);
    let map =
        Ini::parse(b"[GALITE]\ninvisibleingame=no\n[Structures]\n0=Neutral,GALITE,256,3,3,0\n")
            .unwrap();
    let mut decor = Decor::load(&lib, "ra2", &land, &map);
    assert!(decor.lamps.is_empty());
    let alive = state_with_units(vec![base_unit(1, 3, 3, 600, "GALITE")]);
    assert!(cell_light(&mut decor, &land, &alive, (3, 3)).is_some());
    let destroyed = state_depleted(vec![]);
    assert_eq!(cell_light(&mut decor, &land, &destroyed, (3, 3)), None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn site_size_skips_static_model_keeps_other_decor_and_lamps() {
    let (root, lib) = fixture_lib_with_lights();
    let mut land = bare_land("TEMPERATE", vec![]);
    // Synthetic map: entityized hut at (4,5), plain hut at (7,7), tree, glowing hut.
    land.mark_site(4, 5, 1, 1);
    let map_ini = Ini::parse(
        b"[Terrain]\n5005=TREE01\n\
[Structures]\n0=Neutral,CABHUT,256,4,5,0\n1=Neutral,CABHUT,256,7,7,0\n\
2=Neutral,POSLAMP,256,2,2,0\n3=Neutral,GALITE,256,3,3,0\n",
    )
    .expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        !decor.items.iter().any(|i| i.cell_rx == 4 && i.cell_ry == 5),
        "site_size anchor must not keep a static building ghost"
    );
    assert!(
        decor
            .items
            .iter()
            .any(|i| !i.ore && i.cell_rx == 7 && i.cell_ry == 7),
        "unmarked neutral hut must still draw"
    );
    assert!(
        decor
            .items
            .iter()
            .any(|i| !i.ore && i.cell_rx == 5 && i.cell_ry == 5),
        "terrain tree must not be dropped"
    );
    // Visible glowing building keeps its SHP body; pure GALITE does not.
    assert!(
        decor.items.iter().any(|i| i.cell_rx == 2 && i.cell_ry == 2),
        "visible lit building must keep its entity art"
    );
    assert!(
        !decor.items.iter().any(|i| i.cell_rx == 3 && i.cell_ry == 3),
        "pure light post must stay model-less"
    );
    assert_eq!(decor.lamps.len(), 2, "POSLAMP + GALITE lamps");
    // mark_site must not be treated as path / surface mutation by decor.
    assert_eq!(land.site_size(4, 5), Some((1, 1)));
    assert_eq!(land.site_size(7, 7), None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn site_size_lit_building_lamp_follows_live_unit() {
    let (root, lib) = fixture_lib_with_lights();
    let mut land = bare_land("TEMPERATE", vec![]);
    land.mark_site(2, 2, 1, 1);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,POSLAMP,256,2,2,0\n").expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        decor.lamps.is_empty(),
        "entityized lit building must not keep a static orphan lamp"
    );
    assert!(
        decor.items.is_empty(),
        "entityized lit building must not leave a static SHP double"
    );
    assert!(
        decor.lamp_recipes.contains_key("poslamp"),
        "recipe must stay for live sync"
    );

    let alive = state_with_units(vec![base_unit(1, 2, 2, 800, "POSLAMP")]);
    let lit = cell_light(&mut decor, &land, &alive, (2, 2));
    assert!(
        lit.is_some(),
        "living building must light its foundation center"
    );
    let sold = state_depleted(vec![]);
    let gone = cell_light(&mut decor, &land, &sold, (2, 2));
    assert_eq!(gone, None, "destroyed / sold building must drop its lamp");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn live_build_adds_lamp_without_touching_independent_posts() {
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    // Independent GALITE stays static; POSLAMP only appears when a unit lives.
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,GALITE,256,1,1,0\n").expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.lamps.len(), 1, "independent post stays map-static");
    assert!(decor.lamp_recipes.contains_key("poslamp"));

    // Measure the independent post first. Its light also reaches (4,4).
    let none = state_depleted(vec![]);
    let post = cell_light(&mut decor, &land, &none, (4, 4));
    assert!(post.is_some());
    let built = state_with_units(vec![base_unit(9, 4, 4, 800, "POSLAMP")]);
    let lit = cell_light(&mut decor, &land, &built, (4, 4));
    assert_ne!(lit, post, "newly built building must add light");
    // The same buildings must not add the light twice.
    assert_eq!(cell_light(&mut decor, &land, &built, (4, 4)), lit);
    assert_eq!(decor.live_lamps.items.len(), 1);

    // hp<=0 (wreck) drops the live lamp; the independent post still shines.
    let wrecked = state_with_units(vec![base_unit(9, 4, 4, 0, "POSLAMP")]);
    assert_eq!(cell_light(&mut decor, &land, &wrecked, (4, 4)), post);
    assert!(decor.live_lamps.items.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn player_map_structure_skips_static_lamp_uses_live() {
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    // Non-neutral lit building is a battle unit — no static orphan.
    let map_ini = Ini::parse(b"[Structures]\n0=Americans,POSLAMP,256,3,3,0\n").expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        decor.lamps.is_empty(),
        "player structure lamp must not be baked as permanent decor"
    );
    let alive = state_with_units(vec![base_unit(2, 3, 3, 500, "POSLAMP")]);
    assert!(cell_light(&mut decor, &land, &alive, (3, 3)).is_some());
    let _ = fs::remove_dir_all(&root);
}

/// Neutral flagpole-style art: static body + ActiveAnim sheet with independent
/// NewTheater swap, Rate timing, X/Y anchor, and AnimPalette.
fn fixture_lib_with_loop_anims() -> (PathBuf, Library) {
    let root = temp_root("decor-anims");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
    write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
    write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
    write_bytes(&root.join("anim.pal"), &rgb_pal(63, 63, 0));
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );
    write_bytes(
        &root.join("rules.ini"),
        b"[CAPOLE]\nImage=CAPOLE\n\
[CAWAVE]\nImage=CAWAVE\n\
[CAGLOW]\nImage=CAGLOW\n\
[CAMISS]\nImage=CAMISS\n\
[GAPOLE]\nImage=GAPOLE\n\
",
    );
    // CAPOLE body: NewTheater=no — only cabody.shp (no ct* swap file).
    // CAWAVE: NewTheater=yes — only ctwave.shp (temperate letter swap).
    // CAGLOW: AnimPalette + Rate=450 + ActiveAnimX/Y; plain caglow_a.shp.
    // CAMISS: ActiveAnim points at missing sheet — body must still load.
    // GAPOLE: second flagpole family with own ActiveAnim (no name special-case).
    write_bytes(
        &root.join("art.ini"),
        b"[CAPOLE]\nImage=CAPOLE\nFoundation=1x1\nNewTheater=no\nShadow=no\n\
ActiveAnim=CAWAVE\nActiveAnimX=0\nActiveAnimY=0\n\
[CAWAVE]\nImage=CAWAVE\nNewTheater=yes\nLoopEnd=4\nLoopCount=-1\nRate=900\nShadow=no\n\
[CAGLOW]\nImage=CAGLOW\nFoundation=1x1\nNewTheater=no\nShadow=no\n\
ActiveAnim=CAGLOW_A\nActiveAnimX=3\nActiveAnimY=-5\n\
[CAGLOW_A]\nImage=CAGLOW_A\nNewTheater=no\nLoopEnd=2\nLoopCount=-1\nRate=450\n\
AnimPalette=yes\nUseNormalLight=yes\nShadow=no\n\
[CAMISS]\nImage=CAMISS\nFoundation=1x1\nNewTheater=no\nShadow=no\n\
ActiveAnim=CAMISS_A\n\
[CAMISS_A]\nImage=CAMISS_A\nNewTheater=yes\nLoopEnd=2\nRate=900\nShadow=no\n\
[GAPOLE]\nImage=GAPOLE\nFoundation=1x1\nNewTheater=no\nShadow=no\n\
ActiveAnim=GAPOLE_A\n\
[GAPOLE_A]\nImage=GAPOLE_A\nNewTheater=no\nLoopEnd=3\nLoopCount=-1\nRate=900\nShadow=no\n\
",
    );

    // Distinct body colours so tick swaps are observable: frame i lights slot i.
    // A transparent body edge leaves the waving pixels distinguishable.
    let mut rod = [0u8; 16];
    rod[14] = 1;
    let pole = raw_shp(4, 4, &[&rod]);
    write_bytes(&root.join("capole.shp"), &pole);
    write_bytes(&root.join("caglow.shp"), &pole);
    write_bytes(&root.join("camiss.shp"), &pole);
    write_bytes(&root.join("gapole.shp"), &pole);

    let mut wave_frames: Vec<[u8; 16]> = Vec::new();
    let mut wave_refs: Vec<&[u8]> = Vec::new();
    for i in 0..4 {
        let mut px = [0u8; 16];
        px[i] = 1;
        wave_frames.push(px);
    }
    for px in &wave_frames {
        wave_refs.push(px.as_slice());
    }
    // Temperate NewTheater swap of CAWAVE → ctwave.shp only (no cawave.shp).
    write_bytes(&root.join("ctwave.shp"), &raw_shp(4, 4, &wave_refs));

    let mut glow_frames: Vec<[u8; 16]> = Vec::new();
    let mut glow_refs: Vec<&[u8]> = Vec::new();
    for i in 0..2 {
        let mut px = [0u8; 16];
        px[i + 8] = 1;
        glow_frames.push(px);
    }
    for px in &glow_frames {
        glow_refs.push(px.as_slice());
    }
    write_bytes(&root.join("caglow_a.shp"), &raw_shp(4, 4, &glow_refs));

    let mut ga_frames: Vec<[u8; 16]> = Vec::new();
    let mut ga_refs: Vec<&[u8]> = Vec::new();
    for i in 0..3 {
        let mut px = [0u8; 16];
        px[i + 4] = 1;
        ga_frames.push(px);
    }
    for px in &ga_frames {
        ga_refs.push(px.as_slice());
    }
    write_bytes(&root.join("gapole_a.shp"), &raw_shp(4, 4, &ga_refs));

    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    (root, lib)
}

#[test]
fn mirage_map_list_loads_terrain_without_a_static_instance() {
    let (root, lib) = fixture_lib();
    let land = bare_land("TEMPERATE", vec![]);
    let map = Ini::parse(b"[General]\nDefaultMirageDisguises=TREE01, TREE01,MISSING\n").unwrap();
    let decor = Decor::load(&lib, "ra2", &land, &map);
    assert!(decor.items.is_empty());
    assert_eq!(decor.disguises.len(), 1);
    let sprite = &decor.disguises["TREE01"];
    assert!(sprite.body < decor.frames.len());
    let mut canvas = Canvas::new();
    let form = rera21_match::battle::TerrainImage {
        x: 2,
        y: 2,
        lift: 0,
        type_id: "TREE01",
    };
    assert!(decor.paint_disguise(
        &mut canvas,
        &View::unlit(&land, (0, 0), 0),
        form,
        (60, 50),
        255
    ));
    assert!(
        as_pixels(&canvas.pixels)
            .iter()
            .any(|pixel| pixel[..3] != [0; 3])
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn crate_lid_picks_the_body_without_its_padding_or_shadow() {
    let mut pixels = vec![0; 4 * 5 * 12];
    pixels[4 * 2 + 3] = 255;
    let image = Image::new(5, 12, pixels);
    let center = (100, 90);
    // The top row is already outside the 15-pixel ground diamond.
    assert!(crate_hit(&image, center, (100, 72)));
    assert!(!crate_hit(&image, center, (99, 72)));
    assert!(!crate_hit(&image, center, (97, 72)));
    assert!(!crate_hit(&image, center, (100, 84)));
    assert!(!crate_hit(&image, center, (100, 90)));
}

#[test]
fn terrain_uses_integer_canvas_center_and_ore_spawner_lift() {
    assert_eq!(Anchor::terrain(false).top(100, 101), 50);
    assert_eq!(Anchor::terrain(false).top(100, 133), 34);
    assert_eq!(Anchor::terrain(true).top(100, 56), 56);
    assert_eq!(Anchor::Overlay.top(100, 60), 55);
    for height in [48, 60, 71] {
        assert_eq!(Anchor::CELL_OBJECT.top(100, height) + height / 2, 88);
    }
}

#[test]
fn neutral_active_anim_loads_new_theater_sheet_not_body_flag() {
    let (root, lib) = fixture_lib_with_loop_anims();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CAPOLE,256,3,3,0\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.len(), 1);
    let item = &decor.items[0];
    assert_eq!(item.anchor, Anchor::Foundation);
    assert_eq!(item.anims.len(), 1);
    assert_eq!(
        item.light,
        crate::lighting::Mode::Ambient,
        "neutral building samples Ambient"
    );
    let layer = &decor.anim_layers[item.anims[0]];
    assert_eq!(
        layer.bodies.len(),
        4,
        "LoopEnd=4 yields four playable frames"
    );
    assert_eq!(layer.interval(3), 1);
    assert!(!layer.normal_light);
    // Body NewTheater=no must still draw; anim NewTheater=yes resolved ctwave.
    assert!(item.body < decor.frames.len());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn active_anim_advances_by_battle_tick_rate() {
    let (root, lib) = fixture_lib_with_loop_anims();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CAPOLE,256,2,2,0\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    let layer = &decor.anim_layers[decor.items[0].anims[0]];
    // The first step shows the first frame.
    for (tick, frame) in [(0, 0), (1, 0), (2, 1), (4, 3), (5, 0)] {
        assert_eq!(
            anim_rel_frame(layer.bodies.len(), layer.interval(3), false, -1, tick),
            frame
        );
    }
    // Two ticks per frame, and a zero delay that never advances.
    for (tick, frame) in [(1, 0), (2, 0), (3, 1), (4, 1), (5, 0)] {
        assert_eq!(anim_rel_frame(2, 2, false, -1, tick), frame);
    }
    assert_eq!(anim_rel_frame(2, 0, false, -1, 99), 0);

    let cam = land.world(2, 2);
    let mut c0 = Canvas::new();
    c0.clear([0, 0, 0, 255]);
    decor.draw(&mut c0, &land, cam, &state_at_tick(0, vec![]));
    let mut c1 = Canvas::new();
    c1.clear([0, 0, 0, 255]);
    decor.draw(&mut c1, &land, cam, &state_at_tick(2, vec![]));
    assert!(
        c0.pixels != c1.pixels,
        "tick must pick a different ActiveAnim frame"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn active_anim_anchor_and_anim_palette_are_independent() {
    let (root, lib) = fixture_lib_with_loop_anims();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CAGLOW,256,4,4,0\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.len(), 1);
    let layer = &decor.anim_layers[decor.items[0].anims[0]];
    assert_eq!(layer.x, 3);
    assert_eq!(layer.y, -5);
    assert_eq!(layer.interval(3), 2);
    assert!(
        layer.normal_light,
        "UseNormalLight=yes must opt the layer out of building ambient"
    );
    // AnimPalette → yellow; body stays unit blue. Sample a non-zero anim pixel.
    let frame0 = &decor.frames[layer.bodies[0]];
    let yellow = as_pixels(&frame0.pixels)
        .iter()
        .find(|p| p[3] > 0)
        .map(|p| [p[0], p[1], p[2], p[3]]);
    assert_eq!(yellow, Some(rgba8(63, 63, 0)));
    let body = &decor.frames[decor.items[0].body];
    let blue = as_pixels(&body.pixels)
        .iter()
        .find(|p| p[3] > 0)
        .map(|p| [p[0], p[1], p[2], p[3]]);
    assert_eq!(blue, Some(rgba8(0, 0, 63)));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_active_anim_keeps_body_other_poles_still_loop() {
    let (root, lib) = fixture_lib_with_loop_anims();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(
        b"[Structures]\n0=Neutral,CAMISS,256,1,1,0\n1=Neutral,GAPOLE,256,5,5,0\n\
2=Americans,CAPOLE,256,6,6,0\n",
    )
    .expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    // Missing anim sheet: body only. Second pole: body + ActiveAnim.
    // Americans row skipped (live entity — no decor double).
    assert_eq!(decor.items.len(), 2);
    let miss = decor
        .items
        .iter()
        .find(|i| i.cell_rx == 1 && i.cell_ry == 1)
        .expect("miss body");
    assert!(miss.anims.is_empty());
    // A missing loop must not shift the body from its foundation to an
    // unrelated overlay origin or discard its occluding pixels.
    assert_eq!(miss.anchor, Anchor::Foundation);
    assert!(decor.frames[miss.body].has_relief());
    let other = decor
        .items
        .iter()
        .find(|i| i.cell_rx == 5 && i.cell_ry == 5)
        .expect("other pole");
    assert_eq!(other.anims.len(), 1);
    assert_eq!(other.anchor, miss.anchor);
    assert_eq!(decor.anim_layers[other.anims[0]].bodies.len(), 3);
    assert!(!decor.items.iter().any(|i| i.cell_rx == 6 && i.cell_ry == 6));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn site_bound_structure_skips_body_and_active_anim() {
    let (root, lib) = fixture_lib_with_loop_anims();
    let mut land = bare_land("TEMPERATE", vec![]);
    land.mark_site(3, 3, 1, 1);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CAPOLE,256,3,3,0\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        decor.items.is_empty() && decor.anim_layers.is_empty(),
        "entityized site must not keep a static pole or ActiveAnim ghost"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn lone_active_anim_three_without_active_anim_still_loads() {
    let root = temp_root("decor-crane");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
    write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
    write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );
    write_bytes(&root.join("rules.ini"), b"[CRANE]\nImage=CRANE\n");
    write_bytes(
        &root.join("art.ini"),
        b"[CRANE]\nImage=CRANE\nFoundation=1x1\nShadow=no\n\
ActiveAnimThree=CRANE_C\nActiveAnimThreeX=2\nActiveAnimThreeY=-4\n\
[CRANE_C]\nImage=CRANE_C\nLoopEnd=2\nLoopCount=-1\nRate=900\nShadow=no\n",
    );
    let px = [1u8; 16];
    let px2 = {
        let mut p = [1u8; 16];
        p[0] = 0;
        p[1] = 1;
        p
    };
    write_bytes(&root.join("crane.shp"), &raw_shp(4, 4, &[&px]));
    write_bytes(&root.join("crane_c.shp"), &raw_shp(4, 4, &[&px, &px2]));
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CRANE,256,2,2,0\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.len(), 1);
    assert_eq!(decor.items[0].anims.len(), 1);
    let layer = &decor.anim_layers[decor.items[0].anims[0]];
    assert_eq!(layer.x, 2);
    assert_eq!(layer.y, -4);
    assert_eq!(layer.bodies.len(), 2);
    assert!(!layer.normal_light, "unset UseNormalLight stays false");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn explicit_normal_light_property_overrides_inherited_lighting() {
    let root = temp_root("decor-normallight-no");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
    write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
    write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );
    write_bytes(
        &root.join("rules.ini"),
        b"[LAMPP]\nImage=LAMPP\n[GLOWP]\nImage=GLOWP\n",
    );
    write_bytes(
        &root.join("art.ini"),
        b"[LAMPP]\nImage=LAMPP\nFoundation=1x1\nShadow=no\n\
ActiveAnim=LAMPP_A\n\
[LAMPP_A]\nImage=LAMPP_A\nLoopEnd=1\nLoopCount=-1\nRate=900\n\
UseNormalLight=no\nShadow=no\n\
[GLOWP]\nImage=GLOWP\nFoundation=1x1\nShadow=no\n\
ActiveAnim=GLOWP_A\n\
[GLOWP_A]\nImage=GLOWP_A\nLoopEnd=1\nLoopCount=-1\nRate=900\n\
UseNormalLight=yes\nShadow=no\n",
    );
    let px = [1u8; 16];
    write_bytes(&root.join("lampp.shp"), &raw_shp(4, 4, &[&px]));
    write_bytes(&root.join("lampp_a.shp"), &raw_shp(4, 4, &[&px]));
    write_bytes(&root.join("glowp.shp"), &raw_shp(4, 4, &[&px]));
    write_bytes(&root.join("glowp_a.shp"), &raw_shp(4, 4, &[&px]));
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini =
        Ini::parse(b"[Structures]\n0=Neutral,LAMPP,256,2,2,0\n1=Neutral,GLOWP,256,4,4,0\n")
            .expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.items.len(), 2);
    let lamp = decor
        .items
        .iter()
        .find(|i| i.cell_rx == 2 && i.cell_ry == 2)
        .expect("lamp");
    let glow = decor
        .items
        .iter()
        .find(|i| i.cell_rx == 4 && i.cell_ry == 4)
        .expect("glow");
    assert!(
        !decor.anim_layers[lamp.anims[0]].normal_light,
        "explicit UseNormalLight=no keeps building ambient"
    );
    assert!(
        decor.anim_layers[glow.anims[0]].normal_light,
        "UseNormalLight=yes still opts out"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn decor_light_modes_match_object_art_rules() {
    use crate::lighting::Mode;

    let (root, lib) = fixture_lib();
    // Gem (Tiberium), wall, tree, ore-tree, neutral hut.
    let land = bare_land("TEMPERATE", vec![(2, 2, 27, 0), (3, 3, 10, 0)]);
    let map_ini = Ini::parse(
        b"[Terrain]\n4004=TREE01\n5005=ORETREE\n\
[Structures]\n0=Neutral,CABHUT,256,6,6,0\n",
    )
    .expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);

    let mode_at = |rx: i32, ry: i32| {
        decor
            .items
            .iter()
            .find(|i| i.cell_rx == rx && i.cell_ry == ry)
            .map(|i| i.light)
    };
    assert_eq!(mode_at(2, 2), Some(Mode::None), "Tiberium gem → None");
    assert_eq!(mode_at(3, 3), Some(Mode::Ambient), "wall → Ambient");
    assert_eq!(mode_at(4, 4), Some(Mode::Full), "terrain tree → Full");
    assert_eq!(
        mode_at(5, 5),
        Some(Mode::None),
        "SpawnsTiberium tree → None"
    );
    assert_eq!(mode_at(6, 6), Some(Mode::Ambient), "building → Ambient");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn map_zero_intensity_disables_prebake_without_structure() {
    // Map overlay LightIntensity=0 clears BuildingTypes bake even when no
    // Structure of that type is pre-placed (mid-game builds stay dark).
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(
        b"[POSLAMP]\nLightIntensity=0\n\
[Structures]\n0=Neutral,GALITE,256,1,1,0\n",
    )
    .expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        !decor.lamp_recipes.contains_key("poslamp"),
        "map intensity 0 must drop the prebake recipe"
    );
    assert!(decor.lamp_recipes.contains_key("galite"));
    // GALITE at (1,1) still reaches (4,4).
    let none = state_depleted(vec![]);
    let post = cell_light(&mut decor, &land, &none, (4, 4));
    assert!(post.is_some());
    let built = state_with_units(vec![base_unit(3, 4, 4, 800, "POSLAMP")]);
    assert_eq!(
        cell_light(&mut decor, &land, &built, (4, 4)),
        post,
        "disabled recipe must not add a live lamp"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn map_structure_zero_intensity_clears_recipe_and_static_lamp() {
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(
        b"[POSLAMP]\nLightIntensity=0\n\
[Structures]\n0=Neutral,POSLAMP,256,2,2,0\n",
    )
    .expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        !decor.lamp_recipes.contains_key("poslamp"),
        "placed structure with intensity 0 must remove the recipe"
    );
    assert!(
        decor.lamps.is_empty(),
        "disabled light must not place a static lamp"
    );
    let alive = state_with_units(vec![base_unit(1, 2, 2, 800, "POSLAMP")]);
    assert_eq!(
        cell_light(&mut decor, &land, &alive, (2, 2)),
        None,
        "live unit of a disabled type must stay dark"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mid_build_without_preplaced_peer_uses_map_merged_prebake() {
    // No Structure of POSLAMP on the map; BuildingTypes + map tint still bake.
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(
        b"[POSLAMP]\nLightRedTint=2\nLightGreenTint=0\nLightBlueTint=0\n\
[Structures]\n0=Neutral,GALITE,256,1,1,0\n",
    )
    .expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        decor.lamp_recipes.contains_key("poslamp"),
        "absent Structure must still keep BuildingTypes+map recipe"
    );
    assert_eq!(decor.lamp_recipes["poslamp"].sample.tint, [2000, 0, 0]);
    let none = state_depleted(vec![]);
    let post = cell_light(&mut decor, &land, &none, (5, 5));
    let built = state_with_units(vec![base_unit(8, 5, 5, 800, "POSLAMP")]);
    assert_ne!(
        cell_light(&mut decor, &land, &built, (5, 5)),
        post,
        "mid-game build without a pre-placed peer must still light"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn engineer_repair_makes_a_missing_bridge_section_visible_and_occluding() {
    use rera21_match::battle::{NativeOpening, Request};
    let root = temp_root("decor-bridge-repair");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
    let mut rules = String::from("[OverlayTypes]\n");
    for i in 0..24 {
        rules.push_str(&format!("{i}=OV{i}\n"));
    }
    rules.push_str("24=HIBRDG\n[HIBRDG]\nImage=HIBRDG\n");
    write_bytes(&root.join("rules.ini"), rules.as_bytes());
    write_bytes(
        &root.join("art.ini"),
        b"[HIBRDG]\nImage=HIBRDG\nTheater=yes\nShadow=no\n",
    );
    let px = [1u8; 16];
    write_bytes(&root.join("hibrdg.tem"), &raw_shp(4, 4, &[&px[..]; 9]));
    let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
    let land = bare_land(
        "TEMPERATE",
        vec![(3, 3, 24, 0), (4, 3, 24, 8), (6, 3, 24, 7), (7, 3, 24, 0)],
    );
    let req = serde_json::from_value(serde_json::json!({
        "profileId": "ra2", "width": 8, "height": 8, "blocked": [],
        "rules": {
            "InfantryTypes": [["0", "ENG"]], "VehicleTypes": [["0", "HTK"]],
            "BuildingTypes": [["0", "CABHUT"]],
            "ENG": [["Strength","100"],["Engineer","yes"],["Speed","4"],["Sight","5"]],
            "HTK": [["Strength","300"],["Speed","6"]],
            "CABHUT": [["Strength","800"],["BridgeRepairHut","yes"],["Repairable","yes"]]
        },
        "types": {"1":"ENG", "2":"HTK", "3":"CABHUT"},
        "owners": {"3":"Neutral"}, "foundations": {"3":[1,1]},
        "units": [
            {"id":1, "side":0, "kind":0, "x":0, "y":3, "hp":100},
            {"id":2, "side":1, "kind":1, "x":7, "y":7, "hp":300},
            {"id":3, "side":3, "kind":2, "x":1, "y":3, "hp":800}
        ]
    }))
    .unwrap();
    let mut session = BattleSession::new();
    let state = session.start_native(
        req,
        NativeOpening {
            playable: vec![true; 64],
            ground_levels: vec![0; 64],
            facings: &HashMap::new(),
            terrain: vec![],
            ramps: vec![],
            terrain_objects: vec![],
            smudges: vec![],
            bridges: vec![],
            overlays: land
                .map
                .overlays
                .iter()
                .map(|o| (o.rx, o.ry, o.id.into(), o.data))
                .collect(),
        },
    );
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    assert!(session.bridge_gaps().eq([(5, 3, 24, 0)]));
    let decor = Decor::load_with_session(&lib, "ra2", &land, &Ini::default(), Some(&session));
    // Keep the same repair and omit every authored section from the art
    // index. The gap alone must supply its sheet and dormant draw item.
    let empty = bare_land("TEMPERATE", vec![]);
    let gaps_only = Decor::load_with_session(&lib, "ra2", &empty, &Ini::default(), Some(&session));
    let mut canvas = Canvas::new();
    let mut visible = |decor: &Decor, session: Option<&BattleSession>, state: &BattleResponse| {
        let cam = project_point(&land, 5.0, 3.0);
        let point = (ORIGIN_X, ORIGIN_Y + bridges::origin_y(24));
        let bg = [7, 7, 7, 255];
        canvas.clear(bg);
        let view = View {
            session,
            ..View::unlit(&land, cam, 0)
        };
        let mut decks = decor.paint_items(&mut canvas, &view, state, None, &[]);
        let covered = decks.paint_before(&mut canvas, i32::MAX, Some(point));
        assert_eq!(pixel_at(&canvas, point.0, point.1) != bg, covered);
        covered
    };
    assert!(!visible(&decor, None, &state));
    assert!(!visible(&decor, Some(&session), &state));
    assert!(!visible(&gaps_only, Some(&session), &state));
    let order = session
        .contextual_order(&[1], 3)
        .expect("engineer can repair the span");
    assert!(matches!(
        session.dispatch(order),
        BattleResponse::State { .. }
    ));
    assert_eq!(session.drain_bridge_repairs().count(), 0);
    let state = session.dispatch(Request::Step {
        ticks: 1,
        selected: vec![],
    });
    assert_eq!(session.bridge_overlay(5, 3), Some((24, 0, true)));
    assert!(visible(&decor, Some(&session), &state));
    assert!(visible(&gaps_only, Some(&session), &state));
    assert!(!visible(&decor, None, &state));
    let mut repairs = session.drain_bridge_repairs();
    let cue = repairs.next().expect("the repaired span emits one cue");
    assert_eq!(cue.hut, (1, 3));
    assert_eq!(cue.local_alert, Some((0, 3)));
    assert!(repairs.next().is_none());
    let mut hud = crate::hud::Hud::default();
    assert!(hud.bridge_repair_alert(cue));
    assert!(!hud.bridge_repair_alert(cue));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn high_bridge_samples_deck_elev_low_and_ground_do_not() {
    let root = temp_root("decor-bridge-light");
    write_ra2_mixes(&root);
    write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
    write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
    write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );
    // id 24 = high concrete, id 74 = low wood (extend OverlayTypes past fixture).
    let mut rules = String::from("[OverlayTypes]\n");
    for i in 0..80 {
        if i == 24 {
            rules.push_str("24=HIBRDG\n");
        } else if i == 74 {
            rules.push_str("74=LOBRDG\n");
        } else if i == 27 {
            rules.push_str("27=CRUENTUS\n");
        } else if i == 10 {
            rules.push_str("10=GAWALL\n");
        } else {
            rules.push_str(&format!("{i}=OV{i}\n"));
        }
    }
    rules.push_str("[HIBRDG]\nImage=HIBRDG\n[LOBRDG]\nImage=LOBRDG\n");
    rules.push_str("[CRUENTUS]\nImage=CRUENTUS\nTiberium=yes\n");
    rules.push_str("[GAWALL]\nImage=GAWALL\nWall=yes\n");
    write_bytes(&root.join("rules.ini"), rules.as_bytes());
    write_bytes(
        &root.join("art.ini"),
        b"[HIBRDG]\nImage=HIBRDG\nTheater=yes\nShadow=no\n\
[LOBRDG]\nImage=LOBRDG\nTheater=yes\nShadow=no\n\
[CRUENTUS]\nImage=CRUENTUS\nTheater=yes\n\
[GAWALL]\nImage=GAWALL\nTheater=yes\n",
    );
    let px = [1u8; 16];
    // Low bridge draws frame 1; high uses data (0) → need ≥2 frames on low sheet.
    let shp1 = raw_shp(4, 4, &[&px]);
    let shp2 = raw_shp(4, 4, &[&px, &px]);
    write_bytes(&root.join("hibrdg.tem"), &shp1);
    write_bytes(&root.join("lobrdg.tem"), &shp2);
    write_bytes(&root.join("cruentus.tem"), &shp1);
    write_bytes(&root.join("gawall.tem"), &shp1);
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    let land = {
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: vec![
                Overlay {
                    rx: 2,
                    ry: 2,
                    id: 24,
                    data: 0,
                },
                Overlay {
                    rx: 4,
                    ry: 4,
                    id: 74,
                    data: 1, // low-bridge pieces only draw when data == 1
                },
                Overlay {
                    rx: 3,
                    ry: 3,
                    id: 10,
                    data: 0,
                },
            ],
        };
        Terrain::load(&lib, "ra2", map).expect("land")
    };
    let mut decor = Decor::load(&lib, "ra2", &land, &Ini::parse(b"").expect("ini"));
    let high = decor
        .items
        .iter()
        .find(|i| i.cell_rx == 2 && i.cell_ry == 2)
        .expect("high bridge");
    let low = decor
        .items
        .iter()
        .find(|i| i.cell_rx == 4 && i.cell_ry == 4)
        .expect("low bridge");
    let wall = decor
        .items
        .iter()
        .find(|i| i.cell_rx == 3 && i.cell_ry == 3)
        .expect("wall");
    assert_eq!(high.deck_elev, HIGH_BRIDGE_DECK_ELEV);
    assert_eq!(low.deck_elev, 0, "ordinary bridge stays at ground z");
    assert_eq!(wall.deck_elev, 0, "ground overlay stays at ground z");
    assert_eq!(
        item_light_z(&land, high),
        land.z_at(2, 2).saturating_add(HIGH_BRIDGE_DECK_ELEV)
    );
    assert_eq!(item_light_z(&land, low), land.z_at(4, 4));
    assert_eq!(item_light_z(&land, wall), land.z_at(3, 3));
    assert_eq!(high.light, crate::lighting::Mode::Full);
    assert_eq!(low.light, crate::lighting::Mode::Full);

    // ISO art is red, the ordinary overlay palette is green. Only the
    // high body waits for units travelling below it to be painted.
    let mut c = Canvas::new();
    let ground = [0, 0, 80, 255];
    c.clear(ground);
    let cam = land.world(2, 2);
    let state = state_depleted(vec![]);
    let mut decks = decor.paint_items(&mut c, &View::unlit(&land, cam, 0), &state, None, &[]);
    let (sx, sy) = (ORIGIN_X, ORIGIN_Y - 16);
    let (lx, ly) = land.world(4, 4);
    assert_eq!(
        pixel_at(&c, ORIGIN_X + lx - cam.0, ORIGIN_Y + ly - cam.1),
        rgba8(63, 0, 0)
    );
    assert_eq!(pixel_at(&c, sx, sy), ground);
    assert!(!decks.paint_before(&mut c, ORIGIN_Y, Some((sx, sy))));
    let vehicle = Image::new(1, 1, vec![30, 60, 90, 255]);
    c.blit(&vehicle, sx, sy);
    assert!(decks.paint_before(&mut c, i32::MAX, Some((sx, sy))));
    assert_eq!(pixel_at(&c, sx, sy), rgba8(63, 0, 0));
    c.blit(&vehicle, sx, sy);
    assert!(!decks.paint_before(&mut c, i32::MAX, Some((sx, sy))));
    assert_eq!(pixel_at(&c, sx, sy), [30, 60, 90, 255]);

    // The depth plane counts its rows from the top of the opening view.
    decor.set_depth_origin(cam);
    for scroll in [0, 7, -13] {
        let cam = (cam.0, cam.1 + scroll);
        let view = View::unlit(&land, cam, 0);
        let decks = decor.paint_items(&mut c, &view, &state, None, &[]);
        assert_eq!(decks.scroll_y, scroll);
    }
    let _ = fs::remove_dir_all(&root);
}

fn fixture_lib_with_alphas() -> (PathBuf, Library) {
    let (root, _) = fixture_lib();
    let mut rules = fs::read_to_string(root.join("rules.ini")).unwrap();
    rules.push_str(
        "[BuildingTypes]\n0=ALPHUT\n1=NOALPHA\n2=MISSALPHA\n\
[ALPHUT]\nImage=CABHUT\nAlphaImage=AGLOW\n\
[NOALPHA]\nImage=CABHUT\n\
[MISSALPHA]\nImage=CABHUT\nAlphaImage=NOSUCH\n\
[TREE01]\nImage=TREE01\nAlphaImage=AGLOW\n",
    );
    write_bytes(&root.join("rules.ini"), rules.as_bytes());
    let mut art = fs::read_to_string(root.join("art.ini")).unwrap();
    art.push_str(
        "[ALPHUT]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[NOALPHA]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[MISSALPHA]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n",
    );
    write_bytes(&root.join("art.ini"), art.as_bytes());
    // Full-sheet bright alpha (index 200) so screen-center samples hit.
    let frame = vec![200u8; 16];
    write_bytes(&root.join("aglow.shp"), &raw_shp(4, 4, &[&frame]));
    // Second distinct sheet for map-override tests (full white).
    let other = vec![255u8; 16];
    write_bytes(&root.join("aglow2.shp"), &raw_shp(4, 4, &[&other]));
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    (root, lib)
}

#[test]
fn terrain_and_building_share_cached_alpha_sheet() {
    let (root, lib) = fixture_lib_with_alphas();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(
        b"[Terrain]\n1001=TREE01\n\
[Structures]\n0=Neutral,ALPHUT,256,3,3,0\n",
    )
    .expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(
        decor.alphas.frames.len(),
        1,
        "terrain + building must share one AGLOW sheet"
    );
    assert_eq!(decor.alphas.items.len(), 2);
    assert!(decor.alpha_recipes.contains_key("alphut"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_alpha_art_is_skipped_without_recipe() {
    let (root, lib) = fixture_lib_with_alphas();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,MISSALPHA,256,2,2,0\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        !decor.alpha_recipes.contains_key("missalpha"),
        "missing AlphaImage SHP must not bake a recipe"
    );
    assert!(
        decor.alphas.items.is_empty(),
        "missing AlphaImage must place no sprite"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn map_override_swaps_alpha_image_and_blank_clears() {
    let (root, lib) = fixture_lib_with_alphas();
    let land = bare_land("TEMPERATE", vec![]);
    let over = Ini::parse(
        b"[ALPHUT]\nAlphaImage=AGLOW2\n\
[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n",
    )
    .expect("ini");
    let decor_over = Decor::load(&lib, "ra2", &land, &over);
    assert_eq!(decor_over.alphas.items.len(), 1);
    let base = Ini::parse(b"[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n").expect("ini");
    let decor_base = Decor::load(&lib, "ra2", &land, &base);
    let fo = decor_over.alphas.items[0].frame;
    let fb = decor_base.alphas.items[0].frame;
    assert_ne!(
        decor_over.alphas.frames[fo].pixels, decor_base.alphas.frames[fb].pixels,
        "map AlphaImage override must bake a different sheet"
    );

    let cleared = Ini::parse(
        b"[ALPHUT]\nAlphaImage=\n\
[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n",
    )
    .expect("ini");
    let decor_cleared = Decor::load(&lib, "ra2", &land, &cleared);
    assert!(
        !decor_cleared.alpha_recipes.contains_key("alphut"),
        "blank AlphaImage must clear the prebake"
    );
    assert!(decor_cleared.alphas.items.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn alpha_brightens_destination_and_skips_hud() {
    let (root, lib) = fixture_lib_with_alphas();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n").expect("ini");
    let decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert_eq!(decor.alphas.items.len(), 1);

    let cam = land.world(2, 2);
    let bg = [80u8, 80, 80, 255];
    let mut c = Canvas::new();
    c.clear(bg);
    decor.draw_alpha_layer(&mut c, &View::unlit(&land, cam, 0));
    let (wx, wy) = land.world(2, 2);
    // Sprite center after diamond-top lift.
    let sx = wx - cam.0 + ORIGIN_X;
    let sy = wy - cam.1 + ORIGIN_Y - alpha::ALPHA_LIFT;
    let lit = pixel_at(&c, sx, sy);
    assert!(
        lit[0] > bg[0] || lit[1] > bg[1] || lit[2] > bg[2],
        "AlphaImage must brighten destination color"
    );
    // The HUD strip must stay the clear color.
    let hud = pixel_at(&c, c.field_width(), sy.clamp(0, c.h as i32 - 1));
    assert_eq!(hud, bg, "AlphaImage must not paint the HUD strip");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn live_building_alpha_follows_create_and_destroy() {
    let (root, lib) = fixture_lib_with_alphas();
    let land = bare_land("TEMPERATE", vec![]);
    // No pre-placed ALPHUT structure — only BuildingTypes prebake.
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,NOALPHA,256,1,1,0\n").expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    assert!(
        decor.alpha_recipes.contains_key("alphut"),
        "BuildingTypes must prebake AlphaImage for mid-game builds"
    );
    assert!(
        decor.alphas.items.is_empty(),
        "NOALPHA structure must not place an AlphaImage sprite"
    );

    let cam = land.world(4, 4);
    let mut paint = |state: &BattleResponse| {
        decor.prepare_lights(&land, state);
        let mut c = Canvas::new();
        c.clear([70, 70, 70, 255]);
        decor.draw_alpha_layer(&mut c, &View::unlit(&land, cam, 0));
        c.pixels
    };
    let before = paint(&state_depleted(vec![]));
    let built = state_with_units(vec![base_unit(9, 4, 4, 800, "ALPHUT")]);
    let after = paint(&built);
    assert!(
        after != before,
        "newly built building must add AlphaImage light"
    );
    assert!(paint(&built) == after, "must not double-stack AlphaImage");
    let wrecked = state_with_units(vec![base_unit(9, 4, 4, 0, "ALPHUT")]);
    assert!(
        paint(&wrecked) == before,
        "destroyed building must remove AlphaImage light"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scenery_leaves_alpha_sprites_to_their_own_layer() {
    let (root, lib) = fixture_lib_with_alphas();
    let land = bare_land("TEMPERATE", vec![]);
    let map_ini = Ini::parse(b"[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n").expect("ini");
    let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
    let cam = land.world(2, 2);
    let state = state_depleted(vec![]);
    let paint = |decor: &Decor| {
        let mut c = Canvas::new();
        c.clear([60, 60, 60, 255]);
        decor.draw(&mut c, &land, cam, &state);
        c
    };
    let mut c = paint(&decor);
    let scenery = c.pixels.clone();
    decor.draw_alpha_layer(&mut c, &View::unlit(&land, cam, 0));
    assert!(c.pixels != scenery);
    decor.alphas.items.clear();
    assert!(paint(&decor).pixels == scenery);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn maritime_zero_health_structure_has_neither_scenery_nor_lamp() {
    let (root, lib) = fixture_lib_with_lights();
    let land = bare_land("TEMPERATE", vec![]);
    let map = Ini::parse(b"[Structures]\n0=Neutral,POSLAMP,0,2,2,0\n1=Neutral,POSLAMP,64,6,6,0\n")
        .unwrap();
    let decor = Decor::load(&lib, "ra2", &land, &map);
    assert_eq!(decor.lamps.len(), 1);
    assert!(!decor.items.iter().any(|i| (i.cell_rx, i.cell_ry) == (2, 2)));
    assert!(decor.items.iter().any(|i| (i.cell_rx, i.cell_ry) == (6, 6)));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn animated_terrain_shares_its_clock_with_the_first_mineral_on_a_bare_map() {
    use rera21_match::battle::{MineralSurface, NativeOpening, TerrainObject};
    let root = temp_root("terrain-clock");
    write_ra2_mixes(&root);
    let mut rules = String::from("[OverlayTypes]\n");
    for id in 0..114 {
        rules.push_str(&format!("{id}=O{id}\n"));
    }
    for id in 102..114 {
        rules.push_str(&format!("[O{id}]\nImage=ORE\nTiberium=yes\n"));
    }
    rules.push_str("[TerrainTypes]\n0=SOURCE\n[SOURCE]\nIsAnimated=yes\nSpawnsTiberium=yes\nAnimationRate=2\nAnimationProbability=100%\n");
    let art = b"[SOURCE]\nTheater=yes\nImage=ROTOR\n[ORE]\nTheater=yes\n";
    write_bytes(&root.join("rules.ini"), rules.as_bytes());
    write_bytes(&root.join("art.ini"), art);
    write_bytes(&root.join("unittem.pal"), &solid_pal());
    write_bytes(&root.join("temperat.pal"), &solid_pal());
    write_bytes(&root.join("isotem.pal"), &solid_pal());
    let px = [1; 16];
    let mut alt = px;
    alt[2] = 0;
    write_bytes(
        &root.join("rotor.tem"),
        &raw_shp(4, 4, &[&px, &alt, &alt, &px]),
    );
    write_bytes(&root.join("ore.tem"), &raw_shp(4, 4, &[&px[..]; 4]));
    let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
    let map = Ini::parse(b"[Terrain]\n3003=SOURCE\n").unwrap();
    let clips = terrain_animations(
        &lib,
        "ra2",
        "TEMPERATE",
        &map,
        &Ini::parse(rules.as_bytes()).unwrap(),
        Some(&Ini::parse(art).unwrap()),
    );
    assert_eq!(clips.len(), 1);
    assert_eq!(
        (clips[0].frames, clips[0].rate, clips[0].probability),
        (2, 2, 1.0)
    );
    let mut session = BattleSession::new();
    let req = serde_json::from_value(serde_json::json!({
        "profileId":"ra2","width":8,"height":8,"blocked":[],
        "units":[{"id":1,"side":0,"kind":1,"x":0,"y":0,"hp":100},
                 {"id":2,"side":1,"kind":1,"x":7,"y":7,"hp":100}]
    }))
    .unwrap();
    let response = session.start_native(
        req,
        NativeOpening {
            playable: vec![true; 64],
            ground_levels: vec![0; 64],
            facings: &HashMap::new(),
            terrain: vec![],
            ramps: vec![],
            overlays: vec![],
            smudges: vec![],
            bridges: vec![],
            terrain_objects: vec![TerrainObject {
                x: 3,
                y: 3,
                width: 1,
                height: 1,
                mask: 7,
                hp: 50,
                armor: 0,
                immune: true,
                legal_target: false,
            }],
        },
    );
    assert!(
        matches!(response, BattleResponse::State { .. }),
        "{response:?}"
    );
    assert!(session.configure_minerals(&[], vec![MineralSurface::Spread; 64]));
    let mut prices = [None; 256];
    prices[102] = Some(34);
    assert!(session.configure_terrain_animations(&clips, &prices));
    let land = bare_land("TEMPERATE", vec![]);
    let mut decor = Decor::load_with_session(&lib, "ra2", &land, &map, Some(&session));
    assert_eq!(decor.items.len(), 1);
    let first = decor.live_frame(&decor.items[0], Some(&session)).unwrap();
    assert!(session.advance_saved(3, &[]));
    let next = decor.live_frame(&decor.items[0], Some(&session)).unwrap();
    assert_ne!(first.body, next.body);
    assert_ne!(first.shadow, next.shadow);
    assert!(session.advance_saved(2, &[]));
    session.drain_mineral_updates(|x, y, id, data| decor.apply_mineral_update(x, y, id, data));
    assert_eq!(decor.items.len(), 2);
    assert!(decor.items[1].ore);
    assert_eq!(
        decor
            .live_frame(&decor.items[0], Some(&session))
            .unwrap()
            .body,
        first.body
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn map_building_shadow_reaches_open_ground_but_not_a_neighboring_facade() {
    let (root, _) = fixture_lib();
    let mut body = [0; 80 * 40];
    let mut shadow = [0; 80 * 40];
    body[20 * 80 + 40] = 1;
    // One cell towards the back, spanning a body pixel and bare ground.
    shadow[5 * 80 + 10..5 * 80 + 12].fill(1);
    write_bytes(
        &root.join("cabhut.shp"),
        &raw_shp(80, 40, &[&body, &shadow]),
    );
    // The asset index stores byte ranges. Reopen after changing the sheet size.
    let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
    let land = bare_land("TEMPERATE", vec![]);
    let map = Ini::parse(b"[Structures]\n0=Neutral,CABHUT,256,3,3,0\n1=Neutral,CABHUT,256,4,3,0\n")
        .unwrap();
    let decor = Decor::load(&lib, "ra2", &land, &map);
    assert_eq!(decor.items.len(), 2);
    assert_eq!(decor.frames[decor.items[0].body].w, 80);
    let mut c = Canvas::new();
    let ground = [200, 200, 200, 255];
    c.clear(ground);
    decor.draw(&mut c, &land, land.world(3, 3), &state_depleted(vec![]));
    let i = (ORIGIN_Y - BUILDING_TOP_DY) as usize * c.w + ORIGIN_X as usize;
    let pixels = as_pixels(&c.pixels);
    assert_ne!(pixels[i], ground);
    assert_eq!(pixels[i], pixels[i + c.w * 15 + 30]);
    assert!(pixels[i + 1][0] < ground[0]);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn rock_art_uses_scenario_slots_and_theater_colors_independently_of_speed() {
    let base = Ini::parse(b"[OverlayTypes]\n12=HILL\n15=hill\n17=Post\n").unwrap();
    let map = Ini::parse(
        b"[OverlayTypes]\n12=post\n15=Slab\n[Slab]\nisaRock=yes\nNoUseTileLandType=no\n",
    )
    .unwrap();
    let names = build_overlay_names(&base, &map);
    assert_eq!(names.len(), 3);
    assert_eq!(names[&2], "Slab");
    let fields = rules_for_placed_type(&base, &map, &names[&2]);
    let spec = resolve_theater("snow", "yuri").unwrap();
    assert_eq!(
        resolve_palette_name(&spec, spec.unit, &bare_art(), &fields, Kind::Overlay),
        spec.iso
    );
}
