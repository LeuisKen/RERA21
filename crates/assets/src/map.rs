//! Map scenario decoder: INI sections, IsoMapPack5 (LZO), overlay packs (Format80),
//! and lightweight map preview RGB extraction.

use base64::Engine;
use std::collections::BTreeMap;

const MAX_INPUT: usize = 32 * 1024 * 1024;
const MAX_DIM: usize = 1000;
const MAX_PREVIEW_DIM: usize = 4096;
const MAX_PREVIEW_PIXELS: usize = 4 * 1024 * 1024;
const OVERLAY_PLANE: usize = 1 << 18;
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
        let tiles = decode_tiles(&iso_bytes, width, height)?;

        let waypoints = match section_entries(&sections, "Waypoints") {
            Some(entries) => decode_waypoints(entries)?,
            None => BTreeMap::new(),
        };

        let overlays = match section_entries(&sections, "OverlayPack") {
            None => Vec::new(),
            Some(pack) => {
                let data_pack = section_entries(&sections, "OverlayDataPack")
                    .ok_or_else(|| "map OverlayPack without OverlayDataPack".to_string())?;
                decode_overlays(pack, data_pack, width, height)?
            }
        };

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

fn decode_tiles(compressed: &[u8], width: usize, height: usize) -> Result<Vec<MapTile>, String> {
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
    let _ = format5_decode(compressed, &mut raw, PackCodec::Lzo)?;

    let mut slots: Vec<Option<MapTile>> = vec![None; tile_count];
    let width_i = i32::try_from(width).map_err(|_| "map width cast".to_string())?;
    let height_i = i32::try_from(height).map_err(|_| "map height cast".to_string())?;

    for index in 0..tile_count {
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
) -> Result<Vec<Overlay>, String> {
    let ids_bytes = decode_pack_section(pack)?;
    let data_bytes = decode_pack_section(data_pack)?;
    let mut ids = vec![255u8; OVERLAY_PLANE];
    let mut values = vec![0u8; OVERLAY_PLANE];
    let _ = format5_decode(&ids_bytes, &mut ids, PackCodec::Format80)?;
    let _ = format5_decode(&data_bytes, &mut values, PackCodec::Format80)?;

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
            let plane = rx
                .checked_add(
                    ry.checked_mul(512)
                        .ok_or_else(|| "map overlay index overflow".to_string())?,
                )
                .ok_or_else(|| "map overlay index overflow".to_string())?;
            if plane >= OVERLAY_PLANE {
                continue;
            }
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

fn parse_ini_sections(data: &[u8]) -> Result<BTreeMap<String, Vec<(String, String)>>, String> {
    let text = latin1_ascii_preserve(data);
    let mut sections: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut current: Option<String> = None;

    for raw_line in text.split('\n') {
        // Each character still represents a byte here. In particular 0x85
        // and 0xA0 may be the last byte of a UTF-8 title, not whitespace.
        let line = strip_inline_section_comment(raw_line.trim_ascii());
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if let Some(end) = line.find(']') {
                let name = line[1..end].trim().to_string();
                if name.is_empty() {
                    continue;
                }
                sections.entry(name.clone()).or_default();
                current = Some(name);
            }
            continue;
        }
        let Some(section) = current.as_ref() else {
            continue;
        };
        let Some((key, value)) = split_key_value(line) else {
            continue;
        };
        let entries = sections.entry(section.clone()).or_default();
        if let Some(existing) = entries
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
mod tests {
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
        let over_pixels =
            preview_meta_ini("[Preview]\nSize=0,0,2049,2048\n[PreviewPack]\n1=AA==\n");
        let err = preview(over_pixels.as_bytes()).expect_err("pixel cap");
        assert!(err.contains("4M"));
    }
}
