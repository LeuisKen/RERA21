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
mod tests {
    use super::*;

    fn put_i16(buf: &mut Vec<u8>, value: i16) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn put_i32(buf: &mut Vec<u8>, value: i32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn put_u32(buf: &mut Vec<u8>, value: u32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn put_f32(buf: &mut Vec<u8>, value: f32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn pad_name(name: &str) -> [u8; 16] {
        let mut out = [0u8; 16];
        let bytes = name.as_bytes();
        let n = bytes.len().min(15);
        out[..n].copy_from_slice(&bytes[..n]);
        out
    }

    fn sample_shp() -> Vec<u8> {
        let mut bytes = Vec::new();
        put_i16(&mut bytes, 0);
        put_i16(&mut bytes, 4);
        put_i16(&mut bytes, 4);
        put_i16(&mut bytes, 1);
        put_i16(&mut bytes, -1);
        put_i16(&mut bytes, 2);
        put_i16(&mut bytes, 2);
        put_i16(&mut bytes, 2);
        bytes.push(1);
        bytes.extend_from_slice(&[0, 0, 0]);
        put_i32(&mut bytes, 0);
        put_i32(&mut bytes, 0);
        put_i32(&mut bytes, 32);
        bytes.extend_from_slice(&[10, 11, 12, 13]);
        bytes
    }

    fn sample_pal() -> Vec<u8> {
        let mut bytes = vec![0u8; 768];
        bytes[3] = 2;
        bytes[4] = 4;
        bytes[5] = 6;
        bytes
    }

    /// FLAG_EXTRA sample: 8×4 main diamond + 1×2 extra at offset (1, 2).
    fn sample_tmp() -> Vec<u8> {
        let bw = 8usize;
        let bh = 4usize;
        let half = bh / 2;
        let step = bw / half;
        let mut packed = Vec::new();
        for y in 0..bh {
            let row_w = if y < half {
                step * (y + 1)
            } else {
                step * (bh - 1 - y)
            };
            packed.extend(std::iter::repeat_n(9u8, row_w));
        }
        let mut file = Vec::new();
        put_i32(&mut file, 1);
        put_i32(&mut file, 1);
        put_i32(&mut file, bw as i32);
        put_i32(&mut file, bh as i32);
        put_u32(&mut file, 20);
        put_i32(&mut file, 3);
        put_i32(&mut file, -4);
        put_i32(&mut file, 0);
        put_i32(&mut file, 0);
        put_i32(&mut file, 0);
        put_i32(&mut file, 1);
        put_i32(&mut file, 2);
        put_i32(&mut file, 1);
        put_i32(&mut file, 2);
        put_u32(&mut file, 1); // FLAG_EXTRA
        file.push(7);
        file.push(9);
        file.push(2);
        file.extend_from_slice(&[0; 9]);
        file.extend_from_slice(&packed);
        file.extend_from_slice(&[11, 22]);
        file
    }

    /// No FLAG_EXTRA: reserved extra fields hold fill; parser must zero dims.
    fn sample_tmp_no_extra_flag() -> Vec<u8> {
        const FILL: i32 = -842_150_451;
        let bw = 8usize;
        let bh = 4usize;
        let half = bh / 2;
        let step = bw / half;
        let mut packed = Vec::new();
        for y in 0..bh {
            let row_w = if y < half {
                step * (y + 1)
            } else {
                step * (bh - 1 - y)
            };
            packed.extend(std::iter::repeat_n(9u8, row_w));
        }
        let mut file = Vec::new();
        put_i32(&mut file, 1);
        put_i32(&mut file, 1);
        put_i32(&mut file, bw as i32);
        put_i32(&mut file, bh as i32);
        put_u32(&mut file, 20);
        put_i32(&mut file, 3);
        put_i32(&mut file, -4);
        put_i32(&mut file, 0);
        put_i32(&mut file, 0);
        put_i32(&mut file, 0);
        put_i32(&mut file, FILL);
        put_i32(&mut file, FILL);
        put_i32(&mut file, FILL);
        put_i32(&mut file, FILL);
        put_u32(&mut file, 0); // no FLAG_EXTRA
        file.push(7);
        file.push(9);
        file.push(2);
        file.extend_from_slice(&[0; 9]);
        file.extend_from_slice(&packed);
        file
    }

    fn sample_vxl() -> Vec<u8> {
        let mut body = Vec::new();
        put_i32(&mut body, -1);
        put_i32(&mut body, 0);
        put_i32(&mut body, -1);
        put_i32(&mut body, 0);
        body.push(0);
        body.push(1);
        body.push(7);
        body.push(3);
        body.push(1);
        body.push(1);
        body.push(0);
        body.push(0);

        let mut out = Vec::new();
        out.extend_from_slice(&pad_name("unit"));
        put_u32(&mut out, 1);
        put_u32(&mut out, 1);
        put_u32(&mut out, 1);
        put_u32(&mut out, body.len() as u32);
        out.push(0);
        out.push(255);
        out.extend_from_slice(&[0u8; 768]);
        out.extend_from_slice(&pad_name("turret"));
        put_u32(&mut out, 0);
        put_u32(&mut out, 0);
        put_u32(&mut out, 0);
        out.extend_from_slice(&body);
        put_u32(&mut out, 0);
        put_u32(&mut out, 8);
        put_u32(&mut out, 16);
        put_f32(&mut out, 0.25);
        for i in 0..12 {
            put_f32(&mut out, i as f32 * 0.5);
        }
        put_f32(&mut out, -1.0);
        put_f32(&mut out, -2.0);
        put_f32(&mut out, -3.0);
        put_f32(&mut out, 4.0);
        put_f32(&mut out, 5.0);
        put_f32(&mut out, 6.0);
        out.extend_from_slice(&[2, 1, 2, 2]);
        out
    }

    fn sample_hva() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&pad_name("anim"));
        put_i32(&mut out, 1);
        put_i32(&mut out, 1);
        out.extend_from_slice(&pad_name("body"));
        for i in 0..12 {
            put_f32(&mut out, i as f32);
        }
        out
    }

    fn sample_csf() -> Vec<u8> {
        let mut buf = Vec::new();
        put_i32(&mut buf, i32::from_le_bytes(*b"CSF "));
        put_i32(&mut buf, 3);
        put_i32(&mut buf, 1);
        put_i32(&mut buf, 1);
        put_i32(&mut buf, 0);
        put_i32(&mut buf, 0);
        put_i32(&mut buf, i32::from_le_bytes(*b"LABL"));
        put_i32(&mut buf, 1);
        put_i32(&mut buf, 3);
        buf.extend_from_slice(b"Hi!");
        put_i32(&mut buf, i32::from_le_bytes(*b" RTS"));
        let units: Vec<u16> = "Ok".encode_utf16().collect();
        put_i32(&mut buf, units.len() as i32);
        for unit in units {
            let bytes = unit.to_le_bytes();
            buf.push(!bytes[0]);
            buf.push(!bytes[1]);
        }
        buf
    }

    #[test]
    fn shp_returns_canvas_crop_and_indices() {
        let (meta, data) = run(&json!({ "op": "shp" }), &sample_shp()).expect("shp");
        assert_eq!(meta["width"], 4);
        assert_eq!(meta["height"], 4);
        assert_eq!(meta["count"], 1);
        assert_eq!(meta["x"], -1);
        assert_eq!(meta["y"], 2);
        assert_eq!(meta["w"], 2);
        assert_eq!(meta["h"], 2);
        assert_eq!(data, vec![10, 11, 12, 13]);
    }

    #[test]
    fn pal_emits_1024_rgba_and_rejects_unknown_op() {
        let (meta, data) = run(&json!({ "op": "pal" }), &sample_pal()).expect("pal");
        assert_eq!(meta, json!({}));
        assert_eq!(data.len(), 1024);
        assert_eq!(&data[0..4], &[0, 0, 0, 0]);
        assert_eq!(&data[4..8], &[8, 16, 24, 255]);
        let err = run(&json!({ "op": "nope" }), &[]).unwrap_err();
        assert!(err.contains("unsupported"), "{err}");
    }

    #[test]
    fn tmp_sub_concatenates_main_and_extra_meta() {
        let (meta, data) = run(&json!({ "op": "tmp", "sub": 0 }), &sample_tmp()).expect("tmp");
        assert_eq!(meta["width"], 8);
        assert_eq!(meta["height"], 4);
        assert_eq!(meta["x"], 3);
        assert_eq!(meta["y"], -4);
        assert_eq!(meta["extraX"], 1);
        assert_eq!(meta["extraY"], 2);
        assert_eq!(meta["extraWidth"], 1);
        assert_eq!(meta["extraHeight"], 2);
        assert_eq!(meta["elevation"], 7);
        assert_eq!(meta["terrain"], 9);
        assert_eq!(meta["ramp"], 2);
        assert_eq!(meta["count"], 1);
        assert_eq!(data.len(), 32 + 2);
        assert!(data[..32].contains(&9));
        assert_eq!(&data[32..], &[11, 22]);
    }

    #[test]
    fn tmp_without_flag_extra_returns_zero_extra_dims() {
        let (meta, data) = run(
            &json!({ "op": "tmp", "sub": 0 }),
            &sample_tmp_no_extra_flag(),
        )
        .expect("tmp");
        assert_eq!(meta["extraX"], 0);
        assert_eq!(meta["extraY"], 0);
        assert_eq!(meta["extraWidth"], 0);
        assert_eq!(meta["extraHeight"], 0);
        assert_eq!(data.len(), 32);
        assert!(data.contains(&9));
    }

    fn sample_pcx() -> Vec<u8> {
        let mut header = vec![0u8; 128];
        header[0] = 0x0A;
        header[2] = 1;
        header[3] = 8;
        header[8..10].copy_from_slice(&0u16.to_le_bytes()); // xmax
        header[10..12].copy_from_slice(&0u16.to_le_bytes()); // ymax → 1x1
        header[65] = 1;
        header[66..68].copy_from_slice(&2u16.to_le_bytes()); // bytes_per_line
        let mut out = header;
        out.extend_from_slice(&[1, 0]); // row: index 1 + pad
        out.push(0x0C);
        let mut palette = vec![0u8; 768];
        palette[3] = 255;
        palette[4] = 0;
        palette[5] = 0;
        out.extend_from_slice(&palette);
        out
    }

    #[test]
    fn ini_pcx_vxl_hva_csf_headers_and_map_reject() {
        let ini_bytes =
            b"[TileSet0000]\nFileName=a.tem\nTilesInSet=2\nSetName=First\n[General]\nName=A\n";
        let (ini_meta, ini_data) = run(&json!({ "op": "ini" }), ini_bytes).expect("ini");
        assert!(ini_data.is_empty());
        assert_eq!(ini_meta["sections"]["General"][0], json!(["Name", "A"]));
        assert_eq!(ini_meta["sets"][0]["file"], "a.tem");
        assert_eq!(ini_meta["sets"][0]["first"], 0);
        assert_eq!(ini_meta["sets"][0]["count"], 2);

        let (pcx_meta, pcx_data) = run(&json!({ "op": "pcx" }), &sample_pcx()).expect("pcx");
        assert_eq!(pcx_meta["width"], 1);
        assert_eq!(pcx_meta["height"], 1);
        assert_eq!(pcx_data, vec![255, 0, 0, 255]);

        assert!(run(&json!({ "op": "map" }), b"[Map]\nSize=0,0,1,1\n").is_err());

        let (vxl_meta, vxl_data) = run(&json!({ "op": "vxl" }), &sample_vxl()).expect("vxl");
        assert_eq!(vxl_meta["sections"][0]["name"], "turret");
        assert_eq!(vxl_meta["sections"][0]["normalsMode"], 2);
        assert_eq!(vxl_meta["sections"][0]["count"], 1);
        assert_eq!(vxl_data, vec![1, 0, 0, 7, 3]);

        let (hva_meta, hva_data) = run(&json!({ "op": "hva" }), &sample_hva()).expect("hva");
        assert!(hva_data.is_empty());
        assert_eq!(hva_meta["names"][0], "body");
        assert_eq!(hva_meta["frames"][0][0][0], 0.0);

        let (csf_meta, csf_data) = run(&json!({ "op": "csf" }), &sample_csf()).expect("csf");
        assert!(csf_data.is_empty());
        assert_eq!(csf_meta["strings"]["Hi!"], "Ok");
    }

    #[test]
    fn missing_op_and_tmp_hole_are_errors() {
        assert_eq!(run(&json!({}), &[]).unwrap_err(), "missing op");
        assert_eq!(
            run(&json!({ "op": "tmp", "sub": 1 }), &sample_tmp()).unwrap_err(),
            "tmp sub missing"
        );
    }

    fn sample_gaba_idx() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GABA");
        put_i32(&mut out, 2);
        put_i32(&mut out, 1);
        out.extend_from_slice(&pad_name("beep"));
        put_u32(&mut out, 0);
        put_u32(&mut out, 4);
        put_u32(&mut out, 22_050);
        put_u32(&mut out, 6);
        put_u32(&mut out, 0);
        out
    }

    fn sample_pcm_mono_le() -> Vec<u8> {
        let mut out = Vec::new();
        put_i16(&mut out, 0x0100);
        put_i16(&mut out, -2);
        out
    }

    fn sample_pcm_stereo_le() -> Vec<u8> {
        let mut out = Vec::new();
        put_i16(&mut out, 1);
        put_i16(&mut out, -1);
        put_i16(&mut out, 2);
        put_i16(&mut out, -2);
        out
    }

    #[test]
    fn idx_returns_camel_case_entries_with_wav_suffix() {
        let (meta, data) = run(&json!({ "op": "idx" }), &sample_gaba_idx()).expect("idx");
        assert!(data.is_empty());
        assert_eq!(meta["entries"].as_array().map(Vec::len), Some(1));
        let entry = &meta["entries"][0];
        assert_eq!(entry["name"], "beep.wav");
        assert_eq!(entry["offset"], 0);
        assert_eq!(entry["length"], 4);
        assert_eq!(entry["sampleRate"], 22_050);
        assert_eq!(entry["flags"], 6);
        assert_eq!(entry["chunkSize"], 0);
    }

    #[test]
    fn pcm_emits_le_bytes_meta_and_rejects_bad_params() {
        let (meta, data) = run(
            &json!({ "op": "pcm", "flags": 6, "chunkSize": 0, "sampleRate": 22_050 }),
            &sample_pcm_mono_le(),
        )
        .expect("pcm mono");
        assert_eq!(meta["sampleRate"], 22_050);
        assert_eq!(meta["channels"], 1);
        assert_eq!(meta["frames"], 2);
        assert_eq!(data, vec![0x00, 0x01, 0xFE, 0xFF]);

        let (stereo_meta, stereo_data) = run(
            &json!({ "op": "pcm", "flags": 7, "chunkSize": 0, "sampleRate": 44_100 }),
            &sample_pcm_stereo_le(),
        )
        .expect("pcm stereo");
        assert_eq!(stereo_meta["channels"], 2);
        assert_eq!(stereo_meta["frames"], 2);
        assert_eq!(stereo_meta["sampleRate"], 44_100);
        assert_eq!(
            stereo_data,
            vec![0x01, 0x00, 0xFF, 0xFF, 0x02, 0x00, 0xFE, 0xFF]
        );

        assert!(
            run(
                &json!({ "op": "pcm", "flags": 6.5, "chunkSize": 0, "sampleRate": 1 }),
                &sample_pcm_mono_le(),
            )
            .unwrap_err()
            .contains("flags")
        );
        assert!(
            run(
                &json!({ "op": "pcm", "flags": 6, "chunkSize": 0, "sampleRate": 0 }),
                &sample_pcm_mono_le(),
            )
            .unwrap_err()
            .contains("sampleRate")
        );
        assert!(run(&json!({ "op": "pcm", "flags": 6, "chunkSize": 0 }), &[]).is_err());
    }

    /// Minimal PCM16 mono RIFF WAVE; trailing junk after `data` must be ignored by decode_wav.
    fn sample_wav_pcm16_mono() -> Vec<u8> {
        let pcm = sample_pcm_mono_le();
        let mut fmt = Vec::new();
        put_i16(&mut fmt, 1); // PCM
        put_i16(&mut fmt, 1); // mono
        put_u32(&mut fmt, 22_050);
        put_u32(&mut fmt, 44_100); // byte rate
        put_i16(&mut fmt, 2); // block align
        put_i16(&mut fmt, 16); // bits

        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        put_u32(&mut out, 0); // patched below
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        put_u32(&mut out, fmt.len() as u32);
        out.extend_from_slice(&fmt);
        out.extend_from_slice(b"data");
        put_u32(&mut out, pcm.len() as u32);
        out.extend_from_slice(&pcm);
        // Trailing non-audio chunk / junk after data — must not reach the decoder body.
        out.extend_from_slice(b"LIST");
        put_u32(&mut out, 4);
        out.extend_from_slice(b"INFO");
        out.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

        let riff_size = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&riff_size.to_le_bytes());
        out
    }

    /// Synthetic IMA ADPCM mono WAVE matching real speech layout (codec 17, blockAlign 512).
    fn sample_wav_adpcm_mono() -> Vec<u8> {
        let mut block = vec![0u8; 512];
        block[0] = 0xE8;
        block[1] = 0x03; // predictor 1000
        block[2] = 0;
        block[3] = 0;

        let mut fmt = Vec::new();
        put_i16(&mut fmt, 17); // IMA ADPCM
        put_i16(&mut fmt, 1);
        put_u32(&mut fmt, 22_050);
        put_u32(&mut fmt, 11_025); // approx byte rate for 4-bit mono
        put_i16(&mut fmt, 512); // block align
        put_i16(&mut fmt, 4); // bits
        put_i16(&mut fmt, 2); // cbSize
        put_i16(&mut fmt, 1017); // samplesPerBlock

        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        put_u32(&mut out, 0);
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        put_u32(&mut out, fmt.len() as u32);
        out.extend_from_slice(&fmt);
        out.extend_from_slice(b"fact");
        put_u32(&mut out, 4);
        put_u32(&mut out, 1017);
        out.extend_from_slice(b"data");
        put_u32(&mut out, block.len() as u32);
        out.extend_from_slice(&block);
        // Extra chunk after data (real samples also have trailing chunks).
        out.extend_from_slice(b"cue ");
        put_u32(&mut out, 4);
        put_u32(&mut out, 0);

        let riff_size = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&riff_size.to_le_bytes());
        out
    }

    #[test]
    fn wav_emits_same_shape_as_pcm_for_synthetic_inputs() {
        let (meta, data) = run(&json!({ "op": "wav" }), &sample_wav_pcm16_mono()).expect("wav pcm");
        assert_eq!(meta["sampleRate"], 22_050);
        assert_eq!(meta["channels"], 1);
        assert_eq!(meta["frames"], 2);
        assert_eq!(data, vec![0x00, 0x01, 0xFE, 0xFF]);

        let (adpcm_meta, adpcm_data) =
            run(&json!({ "op": "wav" }), &sample_wav_adpcm_mono()).expect("wav adpcm");
        assert_eq!(adpcm_meta["sampleRate"], 22_050);
        assert_eq!(adpcm_meta["channels"], 1);
        assert_eq!(adpcm_meta["frames"], 1017);
        assert_eq!(adpcm_data.len(), 1017 * 2);
        assert_eq!(&adpcm_data[0..2], &1000i16.to_le_bytes());
    }

    #[test]
    fn wav_rejects_invalid_input() {
        assert!(run(&json!({ "op": "wav" }), &[]).is_err());
        assert!(run(&json!({ "op": "wav" }), b"not a riff wave").is_err());
        let mut truncated = sample_wav_pcm16_mono();
        truncated.truncate(20);
        assert!(run(&json!({ "op": "wav" }), &truncated).is_err());
    }

    /// Map metadata only — no `[Preview]` / `[PreviewPack]`.
    fn sample_map_meta_only() -> Vec<u8> {
        b"[Map]\nSize=0,0,10,8\nLocalSize=1,2,3,4\nTheater=TEMPERATE\n\n[Waypoints]\n0=1005\n3=2004\n"
            .to_vec()
    }

    /// 2×1 RGB `[10,20,30,40,50,60]` as Format5 LZO in `[PreviewPack]`.
    fn sample_map_with_preview() -> Vec<u8> {
        // Precomputed: format5(lzo_literals([10,20,30,40,50,60])).
        let pack = "CgAGABcKFB4oMjwRAAA=";
        format!(
            "[Map]\nSize=0,0,10,8\nLocalSize=1,2,3,4\nTheater=SNOW\n\
             [Preview]\nSize=0,0,2,1\n\
             [PreviewPack]\n1={pack}\n\
             [Waypoints]\n0=1005\n"
        )
        .into_bytes()
    }

    #[test]
    fn preview_returns_camel_case_keys_empty_rgb_without_pack() {
        let (meta, data) =
            run(&json!({ "op": "preview" }), &sample_map_meta_only()).expect("preview meta");
        assert!(data.is_empty());
        assert_eq!(meta["width"], 0);
        assert_eq!(meta["height"], 0);
        assert_eq!(meta["mapWidth"], 10);
        assert_eq!(meta["mapHeight"], 8);
        assert_eq!(meta["local"], json!([1, 2, 3, 4]));
        assert_eq!(meta["theater"], "TEMPERATE");
        assert_eq!(meta["waypoints"]["0"], json!([5, 1]));
        assert_eq!(meta["waypoints"]["3"], json!([4, 2]));
        for key in [
            "width",
            "height",
            "mapWidth",
            "mapHeight",
            "local",
            "theater",
            "waypoints",
        ] {
            assert!(meta.get(key).is_some(), "missing key {key}");
        }
        // Full map decode still requires IsoMapPack5.
        assert!(run(&json!({ "op": "map" }), &sample_map_meta_only()).is_err());
    }

    #[test]
    fn preview_returns_rgb_length_and_rejects_bad_input() {
        let (meta, data) =
            run(&json!({ "op": "preview" }), &sample_map_with_preview()).expect("preview rgb");
        assert_eq!(meta["width"], 2);
        assert_eq!(meta["height"], 1);
        assert_eq!(meta["mapWidth"], 10);
        assert_eq!(meta["mapHeight"], 8);
        assert_eq!(meta["theater"], "SNOW");
        assert_eq!(meta["waypoints"]["0"], json!([5, 1]));
        assert_eq!(data.len(), 6);
        assert_eq!(data, vec![10, 20, 30, 40, 50, 60]);

        assert!(run(&json!({ "op": "preview" }), &[]).is_err());
        assert!(run(&json!({ "op": "preview" }), b"[Map]\nSize=0,0,1,1\n").is_err());
        let size_without_pack = b"[Map]\nSize=0,0,2,2\nLocalSize=0,0,1,1\nTheater=X\n\
             [Preview]\nSize=0,0,2,2\n";
        assert!(run(&json!({ "op": "preview" }), size_without_pack).is_err());
    }
}
