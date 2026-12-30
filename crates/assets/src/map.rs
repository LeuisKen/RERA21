//! Scenario maps, generated skirmish export and lightweight preview RGB extraction.

use base64::Engine;
use std::collections::BTreeMap;

mod export;
pub use export::{NeutralRoster, encode_populated_map, encode_skirmish, exported_seats};

const MAX_INPUT: usize = 32 * 1024 * 1024;
const MAX_DIM: usize = 1000;
const MAX_PREVIEW_DIM: usize = 4096;
const MAX_PREVIEW_PIXELS: usize = 4 * 1024 * 1024;
const OVERLAY_EDGE: usize = 512;
const OVERLAY_PLANE: usize = OVERLAY_EDGE * OVERLAY_EDGE;
const TILE_RECORD: usize = 11;
const MAX_FORMAT5_CHUNK: usize = 65535;

/// One isometric map cell after pack decode and empty-slot fill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapTile {
    pub rx: i32,
    pub ry: i32,
    pub dx: i32,
    pub dy: i32,
    pub index: usize,
    pub sub: usize,
    pub z: u8,
}

/// Overlay cell; `id == 255` is never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlay {
    pub rx: i32,
    pub ry: i32,
    pub id: u8,
    pub data: u8,
}

/// Parsed map geometry, theater name, waypoints, and overlays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Map {
    pub width: usize,
    pub height: usize,
    pub theater: String,
    pub local: [i32; 4],
    pub tiles: Vec<MapTile>,
    pub waypoints: BTreeMap<u32, (i32, i32)>,
    pub overlays: Vec<Overlay>,
}

/// Embedded map preview image plus scenario metadata (no terrain/overlay decode).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
    pub map_width: usize,
    pub map_height: usize,
    /// Comma-separated filter tags for maps without a catalog entry.
    pub game_mode: Option<String>,
    pub local: [i32; 4],
    pub theater: String,
    pub waypoints: BTreeMap<u32, (i32, i32)>,
}

#[derive(Clone, Copy)]
enum PackCodec {
    Lzo,
    Format80,
}

/// Extract `[Preview]`/`[PreviewPack]` RGB and `[Map]`/`[Waypoints]` metadata.
/// Absent preview yields `width == 0`, `height == 0`, empty `rgb`. Does not decode
/// IsoMapPack5 or overlays.
pub fn preview(data: &[u8]) -> Result<Preview, String> {
    preview_with_name(data).map(|(preview, _)| preview)
}

/// Decode the preview and optional scenario title in the same pass. Loose
/// skirmish maps often have no entry in the installation's mission catalog.
pub fn preview_with_name(data: &[u8]) -> Result<(Preview, Option<String>), String> {
    if data.len() > MAX_INPUT {
        return Err("map input too large".into());
    }
    let sections = parse_ini_sections(data)?;
    let (map_width, map_height, local, theater) = parse_map_header(&sections)?;
    let waypoints = match section_entries(&sections, "Waypoints") {
        Some(entries) => decode_waypoints(entries)?,
        None => BTreeMap::new(),
    };
    let (width, height, rgb) = decode_preview_image(&sections)?;
    let name = scenario_title(&sections);
    let preview = Preview {
        width,
        height,
        rgb,
        map_width,
        map_height,
        game_mode: section_entries(&sections, "Basic")
            .and_then(|rows| entry_value(rows, "GameMode"))
            .map(str::to_owned),
        local,
        theater,
        waypoints,
    };
    Ok((preview, name))
}

/// Legacy maps widen each byte independently. Keep readable UTF-8 when
/// possible, without changing any other INI fields or binary sections.
fn scenario_title(sections: &BTreeMap<String, Vec<(String, String)>>) -> Option<String> {
    let value = entry_value(section_entries(sections, "Basic")?, "Name")?;
    if value.is_empty() {
        return None;
    }
    if value.is_ascii() {
        return Some(value.to_owned());
    }
    let bytes = value.chars().map(|c| c as u8).collect();
    Some(String::from_utf8(bytes).unwrap_or_else(|_| value.to_owned()))
}

impl Map {
    /// Parse a scenario buffer. Non-UTF8 bytes are kept as Latin-1 so ASCII structure survives.
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        Self::parse_with_name(data).map(|(map, _)| map)
    }

    /// Read the same display title used by the preview while loading the battlefield.
    pub fn parse_with_name(data: &[u8]) -> Result<(Self, Option<String>), String> {
        if data.len() > MAX_INPUT {
            return Err("map input too large".into());
        }
        let sections = parse_ini_sections(data)?;
        let (width, height, local, theater) = parse_map_header(&sections)?;

        let iso = section_entries(&sections, "IsoMapPack5")
            .ok_or_else(|| "map missing [IsoMapPack5]".to_string())?;
        let iso_bytes = decode_pack_section(iso)?;
        let exported = export::has_header(&sections);
        let tiles = decode_tiles(&iso_bytes, width, height, exported)?;

        let waypoints = match section_entries(&sections, "Waypoints") {
            Some(entries) => decode_waypoints(entries)?,
            None => BTreeMap::new(),
        };

        let mut overlays = match section_entries(&sections, "OverlayPack") {
            None if exported => return Err("skirmish map missing overlays".into()),
            None => Vec::new(),
            Some(pack) => {
                let data_pack = section_entries(&sections, "OverlayDataPack")
                    .ok_or_else(|| "map OverlayPack without OverlayDataPack".to_string())?;
                decode_overlays(pack, data_pack, width, height, exported)?
            }
        };
        export::decode_extra_overlays(&sections, width, height, &waypoints, &mut overlays)?;

        let map = Self {
            width,
            height,
            theater,
            local,
            tiles,
            waypoints,
            overlays,
        };
        Ok((map, scenario_title(&sections)))
    }
}

fn parse_map_header(
    sections: &BTreeMap<String, Vec<(String, String)>>,
) -> Result<(usize, usize, [i32; 4], String), String> {
    let map_entries =
        section_entries(sections, "Map").ok_or_else(|| "map missing [Map]".to_string())?;

    let size = number_list(map_entries, "Size")?;
    if size.len() < 4 {
        return Err("map Size needs four numbers".into());
    }
    let width = dim_usize(size[2], "width")?;
    let height = dim_usize(size[3], "height")?;
    if width == 0 || height == 0 {
        return Err("map dimensions must be positive".into());
    }
    if width > MAX_DIM || height > MAX_DIM {
        return Err("map dimensions exceed 1000".into());
    }

    let local_vals = number_list(map_entries, "LocalSize")?;
    if local_vals.len() < 4 {
        return Err("map LocalSize needs four numbers".into());
    }
    let local = [local_vals[0], local_vals[1], local_vals[2], local_vals[3]];

    let theater = entry_value(map_entries, "Theater")
        .ok_or_else(|| "map missing Theater".to_string())?
        .trim()
        .to_string();
    if theater.is_empty() {
        return Err("map Theater empty".into());
    }
    Ok((width, height, local, theater))
}

fn decode_preview_image(
    sections: &BTreeMap<String, Vec<(String, String)>>,
) -> Result<(usize, usize, Vec<u8>), String> {
    let Some(preview_entries) = section_entries(sections, "Preview") else {
        return Ok((0, 0, Vec::new()));
    };
    let Ok(size) = number_list(preview_entries, "Size") else {
        return Ok((0, 0, Vec::new()));
    };
    if size.len() < 4 {
        return Err("map preview Size needs four numbers".into());
    }
    let width = dim_usize(size[2], "preview width")?;
    let height = dim_usize(size[3], "preview height")?;
    if width == 0 || height == 0 {
        return Ok((0, 0, Vec::new()));
    }
    if width > MAX_PREVIEW_DIM || height > MAX_PREVIEW_DIM {
        return Err("map preview dimensions exceed 4096".into());
    }
    let pixels = width
        .checked_mul(height)
        .ok_or_else(|| "map preview pixel count overflow".to_string())?;
    if pixels > MAX_PREVIEW_PIXELS {
        return Err("map preview exceeds 4M pixels".into());
    }
    let rgb_len = pixels
        .checked_mul(3)
        .ok_or_else(|| "map preview rgb length overflow".to_string())?;

    let pack = section_entries(sections, "PreviewPack")
        .ok_or_else(|| "map preview Size set without [PreviewPack]".to_string())?;
    let compressed = decode_pack_section(pack)?;
    if compressed.is_empty() {
        return Err("map preview pack empty".into());
    }
    let mut rgb = vec![0u8; rgb_len];
    let written = format5_decode(&compressed, &mut rgb, PackCodec::Lzo)?;
    if written != rgb_len {
        return Err("map preview length mismatch".into());
    }
    Ok((width, height, rgb))
}

fn decode_tiles(
    compressed: &[u8],
    width: usize,
    height: usize,
    complete: bool,
) -> Result<Vec<MapTile>, String> {
    let grid_w = width
        .checked_mul(2)
        .and_then(|w| w.checked_sub(1))
        .ok_or_else(|| "map tile grid overflow".to_string())?;
    let tile_count = grid_w
        .checked_mul(height)
        .ok_or_else(|| "map tile count overflow".to_string())?;
    let raw_len = tile_count
        .checked_mul(TILE_RECORD)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(|| "map tile buffer overflow".to_string())?;
    let mut raw = vec![0u8; raw_len];
    let written = format5_decode(compressed, &mut raw, PackCodec::Lzo)?;
    if written < TILE_RECORD || (complete && written != raw_len) {
        return Err("map tile pack incomplete".into());
    }

    let mut slots: Vec<Option<MapTile>> = vec![None; tile_count];
    let width_i = i32::try_from(width).map_err(|_| "map width cast".to_string())?;
    let height_i = i32::try_from(height).map_err(|_| "map height cast".to_string())?;

    for index in 0..written / TILE_RECORD {
        let at = index * TILE_RECORD;
        let rx = i32::from(read_u16(&raw, at)?);
        let ry = i32::from(read_u16(&raw, at + 2)?);
        let tile_num = read_i16(&raw, at + 4)?;
        let _unused = read_i16(&raw, at + 6)?;
        let sub = usize::from(raw[at + 8]);
        let z = raw[at + 9];
        let index_tile = if tile_num < 0 {
            0usize
        } else {
            usize::try_from(tile_num).unwrap_or(0)
        };

        let dx = rx - ry + width_i - 1;
        let dy = rx + ry - width_i - 1;
        if dx < 0 || dy < 0 {
            continue;
        }
        // dx == grid_w would alias into column 0 of the next row via index_of,
        // so the row bound is grid_w, not 2 * width.
        if dx >= grid_w as i32 || dy >= height_i.saturating_mul(2) {
            continue;
        }
        let slot = index_of(dx as usize, (dy as usize) / 2, grid_w)?;
        if let Some(slot) = slots.get_mut(slot) {
            *slot = Some(MapTile {
                rx,
                ry,
                dx,
                dy,
                index: index_tile,
                sub,
                z,
            });
        }
    }

    for y in 0..height {
        for x in 0..=grid_w.saturating_sub(1) {
            let slot = index_of(x, y, grid_w)?;
            if slots[slot].is_some() {
                continue;
            }
            if complete {
                return Err("skirmish map missing a tile".into());
            }
            let dy = 2 * y + (x % 2);
            let rx = (x + dy) / 2 + 1;
            let ry = dy + width + 1 - rx;
            let dx_i = i32::try_from(x).map_err(|_| "map dx cast".to_string())?;
            let dy_i = i32::try_from(dy).map_err(|_| "map dy cast".to_string())?;
            let rx_i = i32::try_from(rx).map_err(|_| "map rx cast".to_string())?;
            let ry_i = i32::try_from(ry).map_err(|_| "map ry cast".to_string())?;
            slots[slot] = Some(MapTile {
                rx: rx_i,
                ry: ry_i,
                dx: dx_i,
                dy: dy_i,
                index: 0,
                sub: 0,
                z: 0,
            });
        }
    }

    let mut tiles = Vec::with_capacity(tile_count);
    for slot in slots {
        tiles.push(slot.ok_or_else(|| "map tile slot unfilled".to_string())?);
    }
    Ok(tiles)
}

fn decode_waypoints(entries: &[(String, String)]) -> Result<BTreeMap<u32, (i32, i32)>, String> {
    let mut out = BTreeMap::new();
    for (key, value) in entries {
        let Ok(number) = key.trim().parse::<u32>() else {
            continue;
        };
        let Ok(cell) = value.trim().parse::<i64>() else {
            continue;
        };
        // Non-spawn negative cells appear in real maps; skip rather than reject the map
        // or remapping to origin / unsigned wrap. Positive overflow still errors.
        if cell < 0 {
            continue;
        }
        if !(0..i64::from(i32::MAX)).contains(&cell) {
            return Err("map waypoint cell out of range".into());
        }
        let cell = cell as i32;
        let ry = cell / 1000;
        let rx = cell - ry * 1000;
        out.insert(number, (rx, ry));
    }
    Ok(out)
}

fn decode_overlays(
    pack: &[(String, String)],
    data_pack: &[(String, String)],
    width: usize,
    height: usize,
    complete: bool,
) -> Result<Vec<Overlay>, String> {
    let ids_bytes = decode_pack_section(pack)?;
    let data_bytes = decode_pack_section(data_pack)?;
    let mut ids = vec![255u8; OVERLAY_PLANE];
    let mut values = vec![0u8; OVERLAY_PLANE];
    let id_count = format5_decode(&ids_bytes, &mut ids, PackCodec::Format80)?;
    let data_count = format5_decode(&data_bytes, &mut values, PackCodec::Format80)?;
    if complete && (id_count != OVERLAY_PLANE || data_count != OVERLAY_PLANE) {
        return Err("map overlay pack incomplete".into());
    }

    let grid_w = width
        .checked_mul(2)
        .and_then(|w| w.checked_sub(1))
        .ok_or_else(|| "map overlay grid overflow".to_string())?;
    let mut overlays = Vec::new();
    for y in 0..height {
        for x in (0..=grid_w.saturating_sub(1)).rev() {
            let dy = 2 * y + (x % 2);
            let rx = (x + dy) / 2 + 1;
            let ry = dy + width + 1 - rx;
            // A large x would otherwise wrap onto a different row.
            if rx >= OVERLAY_EDGE || ry >= OVERLAY_EDGE {
                continue;
            }
            let plane = rx + ry * OVERLAY_EDGE;
            let id = ids[plane];
            if id == 255 {
                continue;
            }
            let rx_i = i32::try_from(rx).map_err(|_| "map overlay rx".to_string())?;
            let ry_i = i32::try_from(ry).map_err(|_| "map overlay ry".to_string())?;
            overlays.push(Overlay {
                rx: rx_i,
                ry: ry_i,
                id,
                data: values[plane],
            });
        }
    }
    Ok(overlays)
}

fn decode_pack_section(entries: &[(String, String)]) -> Result<Vec<u8>, String> {
    let mut numeric: Vec<(u32, &str)> = Vec::new();
    for (key, value) in entries {
        if let Ok(n) = key.trim().parse::<u32>() {
            numeric.push((n, value.as_str()));
        }
    }
    numeric.sort_by_key(|(n, _)| *n);
    let mut concat = String::new();
    for (_, value) in numeric {
        for ch in value.chars() {
            if ch.is_ascii() {
                concat.push(ch);
            }
        }
    }
    concat.retain(|c| !c.is_ascii_whitespace());
    if concat.is_empty() {
        return Ok(Vec::new());
    }
    base64::engine::general_purpose::STANDARD
        .decode(concat.as_bytes())
        .map_err(|_| "map pack base64 invalid".to_string())
}

fn format5_decode(input: &[u8], output: &mut [u8], codec: PackCodec) -> Result<usize, String> {
    let mut input_offset = 0usize;
    let mut output_offset = 0usize;
    while output_offset < output.len() {
        if input_offset == input.len() {
            break;
        }
        if input.len() - input_offset < 4 {
            return Err("map format5 truncated header".into());
        }
        let compressed_size =
            u16::from_le_bytes([input[input_offset], input[input_offset + 1]]) as usize;
        let uncompressed_size =
            u16::from_le_bytes([input[input_offset + 2], input[input_offset + 3]]) as usize;
        input_offset += 4;
        if compressed_size == 0 || uncompressed_size == 0 {
            break;
        }
        if compressed_size > MAX_FORMAT5_CHUNK || uncompressed_size > MAX_FORMAT5_CHUNK {
            return Err("map format5 chunk too large".into());
        }
        let src_end = input_offset
            .checked_add(compressed_size)
            .ok_or_else(|| "map format5 chunk overflow".to_string())?;
        if src_end > input.len() {
            return Err("map format5 truncated payload".into());
        }
        let remaining = output.len() - output_offset;
        if uncompressed_size > remaining {
            return Err("map format5 output overflow".into());
        }
        let src = &input[input_offset..src_end];
        let dst = &mut output[output_offset..output_offset + uncompressed_size];
        match codec {
            PackCodec::Lzo => {
                let written = lzokay::decompress::decompress(src, dst)
                    .map_err(|_| "map lzo decompress failed".to_string())?;
                if written < uncompressed_size {
                    return Err("map lzo short output".into());
                }
            }
            PackCodec::Format80 => {
                // Short writes keep the pre-filled destination tail (ids=255, data=0).
                let _written = format80_decode(src, dst)?;
            }
        }
        input_offset = src_end;
        output_offset += uncompressed_size;
    }
    Ok(output_offset)
}

fn format80_decode(input: &[u8], output: &mut [u8]) -> Result<usize, String> {
    let mut ip = 0usize;
    let mut op = 0usize;
    loop {
        let control = *input
            .get(ip)
            .ok_or_else(|| "map format80 truncated control".to_string())?;
        ip += 1;
        if control & 0x80 == 0 {
            let src_low = *input
                .get(ip)
                .ok_or_else(|| "map format80 truncated relative copy".to_string())?;
            ip += 1;
            let length = 3 + ((usize::from(control) & 0x70) >> 4);
            let distance = ((usize::from(control) & 0x0f) << 8) + usize::from(src_low);
            if distance == 0 || distance > op {
                return Err("map format80 relative copy out of range".into());
            }
            let src = op - distance;
            copy_overlap(output, op, src, length)?;
            op += length;
        } else if control & 0x40 == 0 {
            let length = usize::from(control & 0x3f);
            if length == 0 {
                return Ok(op);
            }
            let end = ip
                .checked_add(length)
                .ok_or_else(|| "map format80 literal overflow".to_string())?;
            if end > input.len() {
                return Err("map format80 truncated literal".into());
            }
            if op
                .checked_add(length)
                .map(|e| e > output.len())
                .unwrap_or(true)
            {
                return Err("map format80 literal exceeds output".into());
            }
            output[op..op + length].copy_from_slice(&input[ip..end]);
            ip = end;
            op += length;
        } else {
            let cmd = control & 0x3f;
            if cmd == 62 {
                let length = usize::try_from(read_i16_at(input, &mut ip)?)
                    .map_err(|_| "map format80 fill length invalid".to_string())?;
                let value = *input
                    .get(ip)
                    .ok_or_else(|| "map format80 truncated fill value".to_string())?;
                ip += 1;
                if op
                    .checked_add(length)
                    .map(|e| e > output.len())
                    .unwrap_or(true)
                {
                    return Err("map format80 fill exceeds output".into());
                }
                output[op..op + length].fill(value);
                op += length;
            } else if cmd == 63 {
                let length = usize::try_from(read_i16_at(input, &mut ip)?)
                    .map_err(|_| "map format80 long copy length invalid".to_string())?;
                let src = usize::try_from(read_i16_at(input, &mut ip)?)
                    .map_err(|_| "map format80 long copy source invalid".to_string())?;
                absolute_copy(output, &mut op, src, length)?;
            } else {
                let length = 3 + usize::from(cmd);
                let src = usize::try_from(read_i16_at(input, &mut ip)?)
                    .map_err(|_| "map format80 medium copy source invalid".to_string())?;
                absolute_copy(output, &mut op, src, length)?;
            }
        }
        if op > output.len() {
            return Err("map format80 output overrun".into());
        }
    }
}

fn absolute_copy(
    output: &mut [u8],
    op: &mut usize,
    src: usize,
    length: usize,
) -> Result<(), String> {
    if src >= *op {
        return Err("map format80 absolute copy source invalid".into());
    }
    copy_overlap(output, *op, src, length)?;
    *op += length;
    Ok(())
}

fn copy_overlap(output: &mut [u8], dest: usize, src: usize, length: usize) -> Result<(), String> {
    if src > dest {
        return Err("map format80 copy source after dest".into());
    }
    let end = dest
        .checked_add(length)
        .ok_or_else(|| "map format80 copy overflow".to_string())?;
    if end > output.len() {
        return Err("map format80 copy exceeds output".into());
    }
    if dest - src == 1 {
        let value = output[dest - 1];
        output[dest..end].fill(value);
    } else {
        for i in 0..length {
            output[dest + i] = output[src + i];
        }
    }
    Ok(())
}

fn index_of(dx: usize, row: usize, grid_w: usize) -> Result<usize, String> {
    row.checked_mul(grid_w)
        .and_then(|b| b.checked_add(dx))
        .ok_or_else(|| "map tile index overflow".to_string())
}

type MapSections = BTreeMap<String, Vec<(String, String)>>;

fn parse_ini_sections(data: &[u8]) -> Result<MapSections, String> {
    parse_selected_sections(data, |_| true)
}

fn parse_selected_sections(
    data: &[u8],
    include: impl Fn(&str) -> bool,
) -> Result<MapSections, String> {
    let text = latin1_ascii_preserve(data);
    let mut sections = MapSections::new();
    let mut current: Option<&mut Vec<(String, String)>> = None;
    let mut numeric = crate::ini::NumericKeys::new(true);

    for raw_line in text.split('\n') {
        // Each character still represents a byte here. In particular 0x85
        // and 0xA0 may be the last byte of a UTF-8 title, not whitespace.
        let line = raw_line.trim_ascii();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if let Some(end) = line.find(']') {
                let name = line[1..end].trim().to_string();
                if name.is_empty() {
                    continue;
                }
                current = if include(&name) {
                    let entries = sections.entry(name).or_default();
                    numeric = crate::ini::NumericKeys::new(entries.is_empty());
                    Some(entries)
                } else {
                    None
                };
            }
            continue;
        }
        let Some(entries) = current.as_mut() else {
            continue;
        };
        let Some((key, value)) = split_key_value(strip_inline_section_comment(line)) else {
            continue;
        };
        if !numeric.unseen(&key)
            && let Some(existing) = entries
                .iter_mut()
                .find(|(k, _)| k.eq_ignore_ascii_case(&key))
        {
            existing.1 = value;
        } else {
            entries.push((key, value));
        }
    }
    Ok(sections)
}

fn latin1_ascii_preserve(data: &[u8]) -> String {
    let start = if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        3
    } else {
        0
    };
    data[start..]
        .iter()
        .map(|&b| if b == b'\r' { '\n' } else { char::from(b) })
        .collect()
}

fn strip_inline_section_comment(line: &str) -> &str {
    if let Some(bracket) = line.find(']') {
        let head = &line[..=bracket];
        let rest = line[bracket + 1..].trim_start();
        if rest.starts_with(';') || rest.starts_with('#') || rest.starts_with("//") {
            return head.trim();
        }
    }
    line
}

fn split_key_value(line: &str) -> Option<(String, String)> {
    let eq = line.find('=')?;
    let key = unescape_ini_token(&line[..eq]);
    let value = unescape_ini_token(&line[eq + 1..]);
    if key.is_empty() {
        return None;
    }
    Some((key, value))
}

fn unescape_ini_token(raw: &str) -> String {
    let trimmed = raw.trim_ascii();
    if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    let mut out = String::new();
    let mut escaped = false;
    for ch in trimmed.chars() {
        if escaped {
            if matches!(ch, '\\' | ';' | '#') {
                out.push(ch);
            } else {
                out.push('\\');
                out.push(ch);
            }
            escaped = false;
        } else if ch == ';' {
            break;
        } else if ch == '\\' {
            escaped = true;
        } else {
            out.push(ch);
        }
    }
    if escaped {
        out.push('\\');
    }
    out.trim_ascii().to_string()
}

fn section_entries<'a>(
    sections: &'a BTreeMap<String, Vec<(String, String)>>,
    name: &str,
) -> Option<&'a [(String, String)]> {
    sections
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_slice())
}

fn entry_value<'a>(entries: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entries
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn number_list(entries: &[(String, String)], key: &str) -> Result<Vec<i32>, String> {
    let raw = entry_value(entries, key).ok_or_else(|| format!("map missing {key}"))?;
    let mut out = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let value = part
            .parse::<i32>()
            .map_err(|_| format!("map invalid number in {key}"))?;
        out.push(value);
    }
    Ok(out)
}

fn dim_usize(value: i32, label: &str) -> Result<usize, String> {
    if value < 0 {
        return Err(format!("map negative {label}"));
    }
    usize::try_from(value).map_err(|_| format!("map {label} cast"))
}

fn read_u16(data: &[u8], at: usize) -> Result<u16, String> {
    let bytes = data
        .get(at..at + 2)
        .ok_or_else(|| "map truncated u16".to_string())?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_i16(data: &[u8], at: usize) -> Result<i16, String> {
    let bytes = data
        .get(at..at + 2)
        .ok_or_else(|| "map truncated i16".to_string())?;
    Ok(i16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_i16_at(data: &[u8], ip: &mut usize) -> Result<i16, String> {
    let value = read_i16(data, *ip)?;
    *ip += 2;
    Ok(value)
}

#[cfg(test)]
mod tests;
