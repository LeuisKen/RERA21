use super::*;
use base64::Engine;

fn lzo_literals(payload: &[u8]) -> Vec<u8> {
    // First-byte immediate literals require len >= 5 (opcode >= 22).
    assert!((5..=238).contains(&payload.len()));
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.push(u8::try_from(payload.len() + 17).expect("literal run fits u8"));
    out.extend_from_slice(payload);
    out.extend_from_slice(&[0x11, 0x00, 0x00]);
    out
}

fn format5_chunk(compressed: &[u8], uncompressed: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + compressed.len());
    out.extend_from_slice(&(compressed.len() as u16).to_le_bytes());
    out.extend_from_slice(&(uncompressed as u16).to_le_bytes());
    out.extend_from_slice(compressed);
    out
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn tile_bytes(rx: u16, ry: u16, tile_num: i16, sub: u8, z: u8) -> [u8; 11] {
    let mut row = [0u8; 11];
    row[0..2].copy_from_slice(&rx.to_le_bytes());
    row[2..4].copy_from_slice(&ry.to_le_bytes());
    row[4..6].copy_from_slice(&tile_num.to_le_bytes());
    row[6..8].copy_from_slice(&0i16.to_le_bytes());
    row[8] = sub;
    row[9] = z;
    row
}

fn append_format80_fill(out: &mut Vec<u8>, value: u8, mut total: usize) {
    while total > 0 {
        let n = total.min(32767);
        // Fill opcode: both high bits set, cmd=62 → 0xFE.
        out.push(0xFE);
        out.extend_from_slice(&(n as i16).to_le_bytes());
        out.push(value);
        total -= n;
    }
}

fn format80_fill(value: u8, total: usize) -> Vec<u8> {
    let mut out = Vec::new();
    append_format80_fill(&mut out, value, total);
    out.push(0x80);
    out
}

fn format80_fill_with_patch(fill: u8, len: usize, patch_at: usize, patch: u8) -> Vec<u8> {
    assert!(patch_at < len);
    let mut out = Vec::new();
    if patch_at > 0 {
        append_format80_fill(&mut out, fill, patch_at);
    }
    out.push(0x81);
    out.push(patch);
    let rest = len - patch_at - 1;
    if rest > 0 {
        append_format80_fill(&mut out, fill, rest);
    }
    out.push(0x80);
    out
}

fn map_ini(
    width: usize,
    height: usize,
    theater: &str,
    iso_b64_parts: &[(u32, &str)],
    waypoints: &str,
    overlays: Option<(&str, &str)>,
) -> String {
    let mut text = format!(
        "[Map]\nSize=0,0,{width},{height}\nLocalSize=1,2,3,4\nTheater={theater}\n\n[IsoMapPack5]\n"
    );
    for (k, v) in iso_b64_parts {
        text.push_str(&format!("{k}={v}\n"));
    }
    text.push_str("\n[Waypoints]\n");
    text.push_str(waypoints);
    if let Some((ids, data)) = overlays {
        text.push_str("\n[OverlayPack]\n1=");
        text.push_str(ids);
        text.push_str("\n[OverlayDataPack]\n1=");
        text.push_str(data);
        text.push('\n');
    }
    text
}

#[test]
fn parses_tiles_waypoints_and_padding() {
    // 1x1 grid: one record + 4 pad bytes compressed with LZO.
    let mut raw = Vec::new();
    raw.extend_from_slice(&tile_bytes(1, 1, 7, 2, 3));
    raw.extend_from_slice(&[0, 0, 0, 0]);
    let iso = b64(&format5_chunk(&lzo_literals(&raw), raw.len()));
    // Numeric keys out of order must concatenate sorted.
    let ini = map_ini(
        1,
        1,
        "TEMPERATE",
        &[(2, &iso[iso.len() / 2..]), (1, &iso[..iso.len() / 2])],
        "0=1005\n3=2004\n",
        None,
    );
    let map = Map::parse(ini.as_bytes()).expect("parse");
    assert_eq!(map.width, 1);
    assert_eq!(map.height, 1);
    assert_eq!(map.theater, "TEMPERATE");
    assert_eq!(map.local, [1, 2, 3, 4]);
    assert_eq!(map.tiles.len(), 1);
    assert_eq!(map.tiles[0].index, 7);
    assert_eq!(map.tiles[0].sub, 2);
    assert_eq!(map.tiles[0].z, 3);
    assert_eq!(map.tiles[0].rx, 1);
    assert_eq!(map.tiles[0].ry, 1);
    assert_eq!(map.waypoints.get(&0), Some(&(5, 1)));
    assert_eq!(map.waypoints.get(&3), Some(&(4, 2)));
    assert!(map.overlays.is_empty());
}

fn tiny_iso_b64() -> String {
    let mut raw = vec![0u8; 15];
    raw[..11].copy_from_slice(&tile_bytes(1, 1, 0, 0, 0));
    b64(&format5_chunk(&lzo_literals(&raw), raw.len()))
}

#[test]
fn skips_negative_waypoints_keeps_zero_or_one_valid() {
    let iso = tiny_iso_b64();
    // Real maps carry non-spawn negatives (e.g. 81=-13844); 0 valid cells still parse.
    let none_valid = map_ini(
        1,
        1,
        "TEMPERATE",
        &[(1, &iso)],
        "81=-13844\n50=-2872\n203=-5915\n",
        None,
    );
    let map = Map::parse(none_valid.as_bytes()).expect("negatives skipped");
    assert!(map.waypoints.is_empty());

    // One valid cell among multiple negatives; negatives must not become origin or wrap.
    let one_valid = map_ini(
        1,
        1,
        "TEMPERATE",
        &[(1, &iso)],
        "81=-13844\n0=1005\n50=-2872\n203=-5915\n",
        None,
    );
    let map = Map::parse(one_valid.as_bytes()).expect("one valid kept");
    assert_eq!(map.waypoints.len(), 1);
    assert_eq!(map.waypoints.get(&0), Some(&(5, 1)));
    assert!(!map.waypoints.contains_key(&81));
    assert!(!map.waypoints.contains_key(&50));
    assert!(!map.waypoints.contains_key(&203));
}

#[test]
fn rejects_waypoint_positive_overflow() {
    let iso = tiny_iso_b64();
    let overflow = map_ini(
        1,
        1,
        "TEMPERATE",
        &[(1, &iso)],
        &format!("1={}\n", i64::from(i32::MAX)),
        None,
    );
    let err = Map::parse(overflow.as_bytes()).expect_err("i32::MAX overflow");
    assert!(err.contains("waypoint cell out of range"));
}

#[test]
fn fills_empty_slots_and_clamps_negative_tile_index() {
    // width=2 height=1 => 3 cells. On-grid dx=0,dy=0 uses rx=1,ry=2.
    let mut raw = vec![0u8; 11 * 3 + 4];
    raw[..11].copy_from_slice(&tile_bytes(1, 2, -5, 4, 9));
    let iso = b64(&format5_chunk(&lzo_literals(&raw), raw.len()));
    let ini = map_ini(2, 1, "SNOW", &[(0, &iso)], "", None);
    let map = Map::parse(ini.as_bytes()).expect("parse");
    assert_eq!(map.tiles.len(), 3);
    let placed = map
        .tiles
        .iter()
        .find(|t| t.dx == 0 && t.dy == 0)
        .expect("placed");
    assert_eq!(placed.index, 0);
    assert_eq!(placed.sub, 4);
    assert_eq!(placed.z, 9);
    assert!(map.tiles.iter().any(|t| t.index == 0 && t.z == 0));
}

#[test]
fn rejects_tile_dx_at_grid_width_instead_of_aliasing_next_row() {
    // width=2 height=2 => grid_w=3, 6 slots. rx-ry == width yields
    // dx = 2*width-1 = grid_w, which must be rejected rather than written
    // into column 0 of the next row (slot 3).
    let mut raw = vec![0u8; 11 * 6 + 4];
    raw[..11].copy_from_slice(&tile_bytes(3, 1, 9, 4, 9));
    let iso = b64(&format5_chunk(&lzo_literals(&raw), raw.len()));
    let ini = map_ini(2, 2, "SNOW", &[(0, &iso)], "", None);
    let map = Map::parse(ini.as_bytes()).expect("parse");
    assert_eq!(map.tiles.len(), 6);
    assert!(map.tiles.iter().all(|t| t.dx < 3 && t.index != 9));
    // Slot 3 (row 1, column 0) keeps its canonical empty-slot fill.
    assert_eq!(
        map.tiles[3],
        MapTile {
            rx: 2,
            ry: 3,
            dx: 0,
            dy: 2,
            index: 0,
            sub: 0,
            z: 0,
        }
    );
}

#[test]
fn decodes_overlays_via_format80() {
    let mut raw = vec![0u8; 15];
    raw[..11].copy_from_slice(&tile_bytes(1, 1, 0, 0, 0));
    let iso = b64(&format5_chunk(&lzo_literals(&raw), raw.len()));

    // Overlay at rx=1, ry=1 → plane index 1 + 512 * 1 = 513.
    let ids_pack = b64(&overlay_plane_with_cell(255, 513, 42));
    let data_pack = b64(&overlay_plane_with_cell(0, 513, 9));
    let ini = map_ini(
        1,
        1,
        "URBAN",
        &[(1, &iso)],
        "",
        Some((&ids_pack, &data_pack)),
    );
    let map = Map::parse(ini.as_bytes()).expect("parse");
    assert_eq!(map.overlays.len(), 1);
    assert_eq!(
        map.overlays[0],
        Overlay {
            rx: 1,
            ry: 1,
            id: 42,
            data: 9
        }
    );
}

fn overlay_plane_with_cell(fill: u8, index: usize, value: u8) -> Vec<u8> {
    let mut packed = Vec::new();
    let mut offset = 0usize;
    while offset < OVERLAY_PLANE {
        let chunk = (OVERLAY_PLANE - offset).min(MAX_FORMAT5_CHUNK);
        let body = if index >= offset && index < offset + chunk {
            format80_fill_with_patch(fill, chunk, index - offset, value)
        } else {
            format80_fill(fill, chunk)
        };
        packed.extend_from_slice(&format5_chunk(&body, chunk));
        offset += chunk;
    }
    packed
}

#[test]
fn format80_relative_overlap_and_bounds() {
    // Literal A, then relative copy distance 1 length 3 → AAAA, then end.
    let input = vec![0x81, b'A', 0x00, 0x01, 0x80];
    let mut output = [0u8; 8];
    let written = format80_decode(&input, &mut output).expect("decode");
    assert_eq!(written, 4);
    assert_eq!(&output[..4], b"AAAA");

    let mut tiny = [0u8; 2];
    assert!(format80_decode(&input, &mut tiny).is_err());
    assert!(format80_decode(&[0x80], &mut [0u8; 1]).is_ok());
    assert!(format80_decode(&[0x82, b'A'], &mut [0u8; 4]).is_err());
}

#[test]
fn format80_single_fill_and_end() {
    // One fill command (0xFE) of length 5 with value 0xAB, then end (0x80).
    let input = vec![0xFE, 0x05, 0x00, 0xAB, 0x80];
    let mut output = [0u8; 8];
    let written = format80_decode(&input, &mut output).expect("decode");
    assert_eq!(written, 5);
    assert_eq!(&output[..5], &[0xAB; 5]);
}

#[test]
fn rejects_truncated_and_abnormal_inputs() {
    assert!(Map::parse(b"").is_err());
    assert!(Map::parse(b"[Map]\nSize=0,0,1,1\n").is_err());

    let raw = {
        let mut r = vec![0u8; 15];
        r[..11].copy_from_slice(&tile_bytes(1, 1, 0, 0, 0));
        r
    };
    let iso = b64(&format5_chunk(&lzo_literals(&raw), raw.len()));

    // Truncated Format5 payload.
    let mut bad_chunk = format5_chunk(&lzo_literals(&raw), raw.len());
    bad_chunk.truncate(6);
    let bad_iso = b64(&bad_chunk);
    let truncated = map_ini(1, 1, "TEMPERATE", &[(1, &bad_iso)], "", None);
    assert!(Map::parse(truncated.as_bytes()).is_err());

    // Oversized dimensions.
    let huge = map_ini(1001, 1, "TEMPERATE", &[(1, &iso)], "", None);
    assert!(Map::parse(huge.as_bytes()).is_err());

    // Non-UTF8 high bytes around ASCII structure must still parse.
    let mut mixed = map_ini(1, 1, "TEMPERATE", &[(1, &iso)], "1=1001\n", None).into_bytes();
    mixed.extend_from_slice(&[0xFF, 0xFE, b'\n', b'[', b'M', b'a', b'p', b']', b'\n']);
    let map = Map::parse(&mixed).expect("ascii regions kept");
    assert_eq!(map.theater, "TEMPERATE");

    // OverlayPack without data pack.
    let orphan = format!(
        "[Map]\nSize=0,0,1,1\nLocalSize=0,0,1,1\nTheater=X\n[IsoMapPack5]\n1={iso}\n[OverlayPack]\n1=AA==\n"
    );
    assert!(Map::parse(orphan.as_bytes()).is_err());
}

fn preview_meta_ini(extra: &str) -> String {
    format!(
        "[Map]\nSize=0,0,2,3\nLocalSize=1,2,3,4\nTheater=TEMPERATE\n[Waypoints]\n0=1005\n2=2004\n{extra}"
    )
}

fn preview_rgb_pack(rgb: &[u8]) -> String {
    b64(&format5_chunk(&lzo_literals(rgb), rgb.len()))
}

#[test]
fn preview_decodes_rgb_and_metadata() {
    // 2x2 RGB (12 bytes) fits the LZO literal helper (>=5).
    let rgb = [10u8, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
    let pack = preview_rgb_pack(&rgb);
    let ini = preview_meta_ini(&format!(
        "[Preview]\nSize=0,0,2,2\n[PreviewPack]\n2={}\n1={}\n",
        &pack[pack.len() / 2..],
        &pack[..pack.len() / 2],
    ));
    let preview = preview(ini.as_bytes()).expect("preview");
    assert_eq!(preview.width, 2);
    assert_eq!(preview.height, 2);
    assert_eq!(preview.rgb, rgb);
    assert_eq!(preview.map_width, 2);
    assert_eq!(preview.map_height, 3);
    assert_eq!(preview.local, [1, 2, 3, 4]);
    assert_eq!(preview.theater, "TEMPERATE");
    assert_eq!(preview.waypoints.get(&0), Some(&(5, 1)));
    assert_eq!(preview.waypoints.get(&2), Some(&(4, 2)));
}

#[test]
fn preview_preserves_utf8_and_legacy_title_bytes() {
    // The final bytes of 沙漠 and 内 are 0xA0 and 0x85 respectively.
    for title in ["雪山隘口 (4)", "沙漠", "内"] {
        let data = preview_meta_ini(&format!("[basic]\nname= {title} ; map title\n"));
        let (image, name) = super::preview_with_name(data.as_bytes()).unwrap();
        assert_eq!(name.as_deref(), Some(title));
        assert_eq!(image, preview(data.as_bytes()).unwrap());
    }
    for (title, expected) in [(b"".as_slice(), None), (b"Caf\xe9", Some("Café"))] {
        let mut data = preview_meta_ini("").into_bytes();
        data.extend_from_slice(b"\n[Basic]\nName=");
        data.extend_from_slice(title);
        assert_eq!(
            super::preview_with_name(&data).unwrap().1.as_deref(),
            expected
        );
    }
}

#[test]
fn preview_without_image_keeps_metadata() {
    let ini = preview_meta_ini("");
    let absent = preview(ini.as_bytes()).expect("no preview image");
    assert_eq!(absent.width, 0);
    assert_eq!(absent.height, 0);
    assert!(absent.rgb.is_empty());
    assert_eq!(absent.map_width, 2);
    assert_eq!(absent.map_height, 3);
    assert_eq!(absent.theater, "TEMPERATE");
    assert_eq!(absent.waypoints.len(), 2);

    // Zero Size is treated as absent image, not an error.
    let zero = preview_meta_ini("[Preview]\nSize=0,0,0,0\n");
    let zero_size = preview(zero.as_bytes()).expect("zero size");
    assert_eq!((zero_size.width, zero_size.height), (0, 0));
    assert!(zero_size.rgb.is_empty());
}

#[test]
fn preview_rejects_truncated_and_corrupt_packs() {
    let rgb = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    let mut bad_chunk = format5_chunk(&lzo_literals(&rgb), rgb.len());
    bad_chunk.truncate(6);
    let bad = preview_meta_ini(&format!(
        "[Preview]\nSize=0,0,2,2\n[PreviewPack]\n1={}\n",
        b64(&bad_chunk)
    ));
    assert!(preview(bad.as_bytes()).is_err());

    // Declared size without pack is corrupt.
    let missing_pack = preview_meta_ini("[Preview]\nSize=0,0,2,2\n");
    assert!(preview(missing_pack.as_bytes()).is_err());

    // Short decode (claims 2x2 but only 6 RGB bytes) must reject.
    let short_rgb = [1u8, 2, 3, 4, 5, 6];
    let short = preview_meta_ini(&format!(
        "[Preview]\nSize=0,0,2,2\n[PreviewPack]\n1={}\n",
        preview_rgb_pack(&short_rgb)
    ));
    let err = preview(short.as_bytes()).expect_err("length mismatch");
    assert!(
        err.contains("length") || err.contains("overflow") || err.contains("lzo"),
        "unexpected err: {err}"
    );
}

#[test]
fn preview_rejects_oversized_dimensions() {
    let over_dim = preview_meta_ini("[Preview]\nSize=0,0,4097,1\n[PreviewPack]\n1=AA==\n");
    let err = preview(over_dim.as_bytes()).expect_err("dim cap");
    assert!(err.contains("4096"));

    // 2049*2048 = 4_196_352 > 4M pixel cap (2048*2048 == 4M is still allowed).
    let over_pixels = preview_meta_ini("[Preview]\nSize=0,0,2049,2048\n[PreviewPack]\n1=AA==\n");
    let err = preview(over_pixels.as_bytes()).expect_err("pixel cap");
    assert!(err.contains("4M"));
}
