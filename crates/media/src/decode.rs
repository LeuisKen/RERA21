//! JSON+bytes decode bridge for WASM media ops. Header carries metadata only.

use rera21_assets::{audio, ini, map, pal, shp, tmp, voxel};
use serde_json::{Map, Value, json};

/// Cap binary payload returned beside the JSON header (matches media input budget).
const MAX_OUTPUT: usize = 64 * 1024 * 1024;

/// Decode one file according to `cmd.op`. Returns `(meta_header, binary_payload)`.
pub fn run(cmd: &Value, bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let op = cmd
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing op".to_string())?;
    match op {
        "shp" => decode_shp(cmd, bytes),
        "pal" => decode_pal(cmd, bytes),
        "pcx" => decode_pcx(bytes),
        "tmp" => decode_tmp(cmd, bytes),
        "ini" => decode_ini(bytes),
        "map" => decode_map(bytes),
        "preview" => decode_preview(bytes),
        "vxl" => decode_vxl(bytes),
        "hva" => decode_hva(bytes),
        "csf" => decode_csf(bytes),
        "idx" => decode_idx(bytes),
        "pcm" => decode_pcm_op(cmd, bytes),
        "wav" => decode_wav_op(bytes),
        _ => Err(format!("unsupported op {op}")),
    }
}

fn finish(meta: Value, data: Vec<u8>) -> Result<(Value, Vec<u8>), String> {
    if data.len() > MAX_OUTPUT {
        return Err("decode output too large".into());
    }
    Ok((meta, data))
}

fn opt_usize(cmd: &Value, key: &str, default: usize) -> Result<usize, String> {
    match cmd.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| format!("invalid {key}")),
    }
}

fn team_from_cmd(cmd: &Value) -> Result<Option<[u8; 3]>, String> {
    match cmd.get("team") {
        None => Ok(None),
        Some(Value::Array(items)) if items.len() == 3 => Ok(Some([
            json_u8(&items[0], "team")?,
            json_u8(&items[1], "team")?,
            json_u8(&items[2], "team")?,
        ])),
        Some(_) => Err("invalid team".into()),
    }
}

fn json_u8(value: &Value, label: &str) -> Result<u8, String> {
    value
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .ok_or_else(|| format!("invalid {label}"))
}

fn decode_shp(cmd: &Value, bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let frame_index = opt_usize(cmd, "frame", 0)?;
    let sheet = shp::Shp::parse(bytes)?;
    let frame = sheet.frame(frame_index)?;
    let meta = json!({
        "width": sheet.width,
        "height": sheet.height,
        "count": sheet.frame_count(),
        "x": frame.x,
        "y": frame.y,
        "w": frame.width,
        "h": frame.height,
    });
    finish(meta, frame.pixels)
}

fn decode_pal(cmd: &Value, bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let team = team_from_cmd(cmd)?;
    let palette = pal::Palette::parse(bytes)?;
    let mut data = Vec::with_capacity(1024);
    for index in 0u8..=255 {
        data.extend_from_slice(&palette.rgba(index, team));
    }
    finish(json!({}), data)
}

fn decode_pcx(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let image = pal::Pcx::parse(bytes)?;
    let meta = json!({
        "width": image.width,
        "height": image.height,
    });
    finish(meta, image.rgba)
}

fn decode_tmp(cmd: &Value, bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let sub = opt_usize(cmd, "sub", 0)?;
    let mut file = tmp::Tmp::parse(bytes)?;
    let count = file.tiles.len();
    let width = file.block_width;
    let height = file.block_height;
    let mut tile = file
        .tiles
        .get_mut(sub)
        .and_then(Option::take)
        .ok_or_else(|| "tmp sub missing".to_string())?;
    let meta = json!({
        "width": width,
        "height": height,
        "x": tile.x,
        "y": tile.y,
        "extraX": tile.extra_x,
        "extraY": tile.extra_y,
        "extraWidth": tile.extra_width,
        "extraHeight": tile.extra_height,
        "ramp": tile.ramp,
        "terrain": tile.terrain,
        "elevation": tile.height,
        "count": count,
    });
    let mut data = tile.pixels;
    data.append(&mut tile.extra);
    finish(meta, data)
}

fn decode_ini(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let doc = ini::Ini::parse(bytes)?;
    let mut sections = Map::new();
    for name in doc.names() {
        let pairs = doc
            .section(name)
            .unwrap_or(&[])
            .iter()
            .map(|(k, v)| json!([k, v]))
            .collect::<Vec<_>>();
        sections.insert(name.to_string(), Value::Array(pairs));
    }
    let sets = doc
        .tile_sets()
        .into_iter()
        .map(|set| {
            json!({
                "first": set.first,
                "count": set.count,
                "file": set.file,
                "name": set.name,
            })
        })
        .collect::<Vec<_>>();
    finish(
        json!({
            "sections": sections,
            "sets": sets,
        }),
        Vec::new(),
    )
}

fn decode_map(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let parsed = map::Map::parse(bytes)?;
    let mut waypoints = Map::new();
    for (key, (rx, ry)) in &parsed.waypoints {
        waypoints.insert(key.to_string(), json!([rx, ry]));
    }
    let tiles = parsed
        .tiles
        .iter()
        .map(|t| json!([t.rx, t.ry, t.dx, t.dy, t.index, t.sub, t.z]))
        .collect::<Vec<_>>();
    let overlays = parsed
        .overlays
        .iter()
        .map(|o| json!([o.rx, o.ry, o.id, o.data]))
        .collect::<Vec<_>>();
    finish(
        json!({
            "width": parsed.width,
            "height": parsed.height,
            "local": parsed.local,
            "theater": parsed.theater,
            "waypoints": waypoints,
            "tiles": tiles,
            "overlays": overlays,
        }),
        Vec::new(),
    )
}

/// Bridge `map::preview`: RGB bytes in `data`, camelCase map metadata in the header.
fn decode_preview(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let preview = map::preview(bytes)?;
    let mut waypoints = Map::new();
    for (key, (rx, ry)) in &preview.waypoints {
        waypoints.insert(key.to_string(), json!([rx, ry]));
    }
    finish(
        json!({
            "width": preview.width,
            "height": preview.height,
            "mapWidth": preview.map_width,
            "mapHeight": preview.map_height,
            "local": preview.local,
            "theater": preview.theater,
            "waypoints": waypoints,
        }),
        preview.rgb,
    )
}

fn decode_vxl(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let parsed = voxel::Vxl::parse(bytes)?;
    let mut data = Vec::new();
    let mut sections = Vec::with_capacity(parsed.sections.len());
    for section in &parsed.sections {
        let need = section
            .voxels
            .len()
            .checked_mul(5)
            .ok_or_else(|| "vxl data overflow".to_string())?;
        if data.len().saturating_add(need) > MAX_OUTPUT {
            return Err("decode output too large".into());
        }
        for voxel in &section.voxels {
            data.extend_from_slice(&[voxel.x, voxel.y, voxel.z, voxel.color, voxel.normal]);
        }
        sections.push(json!({
            "name": &section.name,
            "min": section.min,
            "max": section.max,
            "size": section.size,
            "scale": section.scale,
            "transform": section.transform,
            "normalsMode": section.normals_mode,
            "count": section.voxels.len(),
        }));
    }
    finish(json!({ "sections": sections }), data)
}

fn decode_hva(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let parsed = voxel::Hva::parse(bytes)?;
    finish(
        json!({
            "names": parsed.names,
            "frames": parsed.frames,
        }),
        Vec::new(),
    )
}

fn decode_csf(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let strings = pal::parse_csf(bytes)?;
    finish(json!({ "strings": strings }), Vec::new())
}

fn decode_idx(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    if bytes.len() > MAX_OUTPUT {
        return Err("decode input too large".into());
    }
    let entries = audio::parse_idx(bytes)?;
    let listed = entries
        .into_iter()
        .map(|entry| {
            json!({
                "name": ensure_wav_name(&entry.name),
                "offset": entry.offset,
                "length": entry.length,
                "sampleRate": entry.sample_rate,
                "flags": entry.flags,
                "chunkSize": entry.chunk_size,
            })
        })
        .collect::<Vec<_>>();
    finish(json!({ "entries": listed }), Vec::new())
}

fn decode_pcm_op(cmd: &Value, bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    if bytes.len() > MAX_OUTPUT {
        return Err("decode input too large".into());
    }
    let flags = req_u32(cmd, "flags")?;
    let chunk_size = req_u32(cmd, "chunkSize")?;
    let sample_rate = req_u32(cmd, "sampleRate")?;
    let samples = audio::decode_pcm(bytes, flags, chunk_size)?;
    let channels: u32 = if (flags & 1) != 0 { 2 } else { 1 };
    pcm16_le_output(sample_rate, channels, samples)
}

fn decode_wav_op(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    if bytes.len() > MAX_OUTPUT {
        return Err("decode input too large".into());
    }
    let (sample_rate, channels, samples) = audio::decode_wav(bytes)?;
    pcm16_le_output(sample_rate, channels, samples)
}

/// Shared PCM16 LE framing for `pcm` and `wav` ops: meta + little-endian sample bytes.
fn pcm16_le_output(
    sample_rate: u32,
    channels: u32,
    samples: Vec<i16>,
) -> Result<(Value, Vec<u8>), String> {
    if sample_rate == 0 {
        return Err("invalid sampleRate".into());
    }
    let channels_usize = usize::try_from(channels).map_err(|_| "invalid channels".to_string())?;
    if channels_usize == 0 || !samples.len().is_multiple_of(channels_usize) {
        return Err("pcm sample count not divisible by channels".into());
    }
    let frames = samples.len() / channels_usize;
    let byte_len = samples
        .len()
        .checked_mul(2)
        .ok_or_else(|| "pcm output overflow".to_string())?;
    if byte_len > MAX_OUTPUT {
        return Err("decode output too large".into());
    }

    let mut data = Vec::with_capacity(byte_len);
    for sample in samples {
        data.extend_from_slice(&sample.to_le_bytes());
    }
    finish(
        json!({
            "sampleRate": sample_rate,
            "channels": channels,
            "frames": frames,
        }),
        data,
    )
}

fn req_u32(cmd: &Value, key: &str) -> Result<u32, String> {
    match cmd.get(key) {
        None => Err(format!("missing or invalid {key}")),
        Some(value) => value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| format!("missing or invalid {key}")),
    }
}

fn ensure_wav_name(name: &str) -> String {
    if name.len() >= 4 && name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".wav") {
        name.to_string()
    } else {
        format!("{name}.wav")
    }
}

#[cfg(test)]
mod tests;
