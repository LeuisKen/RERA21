//! GABA v2 audio.idx parsing, BAG PCM/ADPCM decode, and RIFF WAVE decode.

const MAX_INPUT: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const MAX_SAMPLES: usize = 32 * 1024 * 1024;
const IDX_HEADER_LEN: usize = 12;
const IDX_ENTRY_LEN: usize = 36;
const NAME_LEN: usize = 16;
const FLAG_STEREO: u32 = 1;
const FLAG_PCM: u32 = 2;
const FLAG_ADPCM: u32 = 8;
const WAVE_FMT_PCM: u16 = 1;
const WAVE_FMT_IMA_ADPCM: u16 = 17;
const WAVE_FMT_CORE_LEN: usize = 16;

const IMA_INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// One GABA idx record. `name` already includes the `.wav` suffix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioEntry {
    pub name: String,
    pub offset: u32,
    pub length: u32,
    pub sample_rate: u32,
    pub flags: u32,
    pub chunk_size: u32,
}

/// Parse a GABA v2 `audio.idx` blob into entry metadata.
pub fn parse_idx(bytes: &[u8]) -> Result<Vec<AudioEntry>, String> {
    if bytes.len() > MAX_INPUT {
        return Err("audio idx input too large".into());
    }
    if bytes.len() < IDX_HEADER_LEN {
        return Err("audio idx truncated header".into());
    }
    if &bytes[0..4] != b"GABA" {
        return Err("audio idx bad magic".into());
    }
    let version = read_i32(bytes, 4)?;
    if version != 2 {
        return Err(format!("audio idx unsupported version {version}"));
    }
    let entry_count_raw = read_i32(bytes, 8)?;
    if entry_count_raw < 0 {
        return Err("audio idx negative entry count".into());
    }
    let entry_count = entry_count_raw as usize;
    if entry_count > MAX_ENTRIES {
        return Err("audio idx too many entries".into());
    }
    let table_bytes = entry_count
        .checked_mul(IDX_ENTRY_LEN)
        .ok_or_else(|| "audio idx table overflow".to_string())?;
    let end = IDX_HEADER_LEN
        .checked_add(table_bytes)
        .ok_or_else(|| "audio idx table overflow".to_string())?;
    if bytes.len() < end {
        return Err("audio idx truncated entries".into());
    }

    let mut entries = Vec::with_capacity(entry_count);
    for index in 0..entry_count {
        let at = IDX_HEADER_LEN + index * IDX_ENTRY_LEN;
        let name = read_name(&bytes[at..at + NAME_LEN])?;
        let offset = read_u32(bytes, at + 16)?;
        let length = read_u32(bytes, at + 20)?;
        let sample_rate = read_u32(bytes, at + 24)?;
        let flags = read_u32(bytes, at + 28)?;
        let chunk_size = read_u32(bytes, at + 32)?;
        offset
            .checked_add(length)
            .ok_or_else(|| format!("audio idx entry {name} offset overflow"))?;
        entries.push(AudioEntry {
            name,
            offset,
            length,
            sample_rate,
            flags,
            chunk_size,
        });
    }
    Ok(entries)
}

/// Decode one BAG audio slice to interleaved little-endian PCM16 samples.
///
/// `flags` bit0 = stereo, bit1 = PCM, bit3 = IMA ADPCM. Real files use 6/7 for PCM and
/// 12/13 for ADPCM with 512/1024-byte blocks. Partial trailing ADPCM blocks are decoded.
pub fn decode_pcm(bytes: &[u8], flags: u32, chunk_size: u32) -> Result<Vec<i16>, String> {
    if bytes.len() > MAX_INPUT {
        return Err("audio pcm input too large".into());
    }
    let channels = if flags & FLAG_STEREO != 0 {
        2usize
    } else {
        1usize
    };
    if flags & FLAG_PCM != 0 {
        decode_raw_pcm(bytes, channels)
    } else if flags & FLAG_ADPCM != 0 {
        decode_ima_adpcm(bytes, channels, chunk_size)
    } else {
        Err(format!("audio unsupported flags {flags}"))
    }
}

/// Decode a RIFF WAVE blob to interleaved PCM16.
///
/// Supports format 1 (PCM16) and 17 (IMA ADPCM). Only the `data` payload is decoded;
/// trailing non-`data` chunks are ignored. Optional `fact` truncates sample frames.
pub fn decode_wav(bytes: &[u8]) -> Result<(u32, u32, Vec<i16>), String> {
    if bytes.len() > MAX_INPUT {
        return Err("audio wav input too large".into());
    }
    if bytes.len() < 12 {
        return Err("audio wav truncated riff".into());
    }
    if &bytes[0..4] != b"RIFF" {
        return Err("audio wav bad riff".into());
    }
    if &bytes[8..12] != b"WAVE" {
        return Err("audio wav bad wave".into());
    }
    let riff_size = read_u32(bytes, 4)? as usize;
    let riff_end = 8usize
        .checked_add(riff_size)
        .ok_or_else(|| "audio wav riff size overflow".to_string())?;
    if riff_size < 4 {
        return Err("audio wav riff too small".into());
    }
    // Bound chunk walks to the declared RIFF payload; ignore bytes past it.
    let end = bytes.len().min(riff_end);
    if end < 12 {
        return Err("audio wav truncated wave".into());
    }

    let mut fmt: Option<Vec<u8>> = None;
    let mut data: Option<&[u8]> = None;
    let mut fact_samples: Option<u32> = None;
    let mut at = 12usize;
    while at + 8 <= end {
        let id = &bytes[at..at + 4];
        let size = read_u32(bytes, at + 4)? as usize;
        let data_at = at + 8;
        let data_end = data_at
            .checked_add(size)
            .ok_or_else(|| "audio wav chunk overflow".to_string())?;
        if data_end > end {
            return Err("audio wav truncated chunk".into());
        }
        let payload = &bytes[data_at..data_end];
        match id {
            b"fmt " if fmt.is_none() => {
                if payload.len() < WAVE_FMT_CORE_LEN {
                    return Err("audio wav fmt too small".into());
                }
                fmt = Some(payload.to_vec());
            }
            b"data" if data.is_none() => {
                data = Some(payload);
            }
            b"fact" if fact_samples.is_none() => {
                if payload.len() < 4 {
                    return Err("audio wav fact too small".into());
                }
                fact_samples = Some(read_u32(payload, 0)?);
            }
            _ => {}
        }
        let mut next = data_end;
        // Odd-sized chunks pad to 2 bytes when another byte remains in the RIFF body.
        if size % 2 == 1 && next < end {
            next += 1;
        }
        at = next;
    }

    let fmt = fmt.ok_or_else(|| "audio wav missing fmt".to_string())?;
    let data = data.ok_or_else(|| "audio wav missing data".to_string())?;

    let format = read_u16(&fmt, 0)?;
    let channels_u16 = read_u16(&fmt, 2)?;
    if channels_u16 != 1 && channels_u16 != 2 {
        return Err(format!("audio wav unsupported channels {channels_u16}"));
    }
    let channels = u32::from(channels_u16);
    let sample_rate = read_u32(&fmt, 4)?;
    if sample_rate == 0 {
        return Err("audio wav invalid sample rate".into());
    }
    let block_align = u32::from(read_u16(&fmt, 12)?);
    let bits_per_sample = read_u16(&fmt, 14)?;

    let (flags, chunk_size) = match format {
        WAVE_FMT_PCM => {
            if bits_per_sample != 16 {
                return Err(format!("audio wav pcm bits {bits_per_sample}"));
            }
            let frame = channels
                .checked_mul(2)
                .ok_or_else(|| "audio wav pcm frame overflow".to_string())?;
            if block_align != frame {
                return Err("audio wav pcm block align".into());
            }
            if data.len() % frame as usize != 0 {
                return Err("audio wav pcm truncated frame".into());
            }
            let flags = FLAG_PCM | if channels == 2 { FLAG_STEREO } else { 0 };
            (flags, 0u32)
        }
        WAVE_FMT_IMA_ADPCM => {
            if bits_per_sample != 4 {
                return Err(format!("audio wav adpcm bits {bits_per_sample}"));
            }
            if fmt.len() < WAVE_FMT_CORE_LEN + 4 {
                return Err("audio wav adpcm fmt extension missing".into());
            }
            let cb_size = read_u16(&fmt, 16)?;
            if cb_size < 2 {
                return Err("audio wav adpcm cbSize".into());
            }
            let samples_per_block = u32::from(read_u16(&fmt, 18)?);
            let header = 4u32
                .checked_mul(channels)
                .ok_or_else(|| "audio wav adpcm header overflow".to_string())?;
            if block_align <= header {
                return Err("audio wav adpcm blockAlign".into());
            }
            let expected = adpcm_samples_per_block(block_align, channels, bits_per_sample)?;
            if samples_per_block != expected {
                return Err("audio wav adpcm samplesPerBlock".into());
            }
            let flags = FLAG_ADPCM | if channels == 2 { FLAG_STEREO } else { 0 };
            (flags, block_align)
        }
        other => return Err(format!("audio wav unsupported format {other}")),
    };

    let mut samples = decode_pcm(data, flags, chunk_size)?;
    if let Some(fact) = fact_samples {
        let channels_usize = channels as usize;
        let max_interleaved = (fact as usize)
            .checked_mul(channels_usize)
            .ok_or_else(|| "audio wav fact overflow".to_string())?;
        if max_interleaved > MAX_SAMPLES {
            return Err("audio wav fact too large".into());
        }
        if samples.len() > max_interleaved {
            samples.truncate(max_interleaved);
        }
    }
    if samples.len() > MAX_SAMPLES {
        return Err("audio wav output too large".into());
    }
    Ok((sample_rate, channels, samples))
}

fn adpcm_samples_per_block(
    block_align: u32,
    channels: u32,
    bits_per_sample: u16,
) -> Result<u32, String> {
    let header = 4u32
        .checked_mul(channels)
        .ok_or_else(|| "audio wav adpcm header overflow".to_string())?;
    let body = block_align
        .checked_sub(header)
        .ok_or_else(|| "audio wav adpcm blockAlign".to_string())?;
    let bits = u32::from(bits_per_sample)
        .checked_mul(channels)
        .ok_or_else(|| "audio wav adpcm bits overflow".to_string())?;
    if bits == 0 {
        return Err("audio wav adpcm bits".into());
    }
    let nibbles = body
        .checked_mul(8)
        .ok_or_else(|| "audio wav adpcm body overflow".to_string())?;
    let frames = nibbles
        .checked_div(bits)
        .ok_or_else(|| "audio wav adpcm samplesPerBlock".to_string())?;
    frames
        .checked_add(1)
        .ok_or_else(|| "audio wav adpcm samplesPerBlock overflow".to_string())
}

fn decode_raw_pcm(bytes: &[u8], channels: usize) -> Result<Vec<i16>, String> {
    if bytes.len() % 2 != 0 {
        return Err("audio pcm truncated sample".into());
    }
    let samples = bytes.len() / 2;
    if samples > MAX_SAMPLES {
        return Err("audio pcm output too large".into());
    }
    if channels == 2 && samples % 2 != 0 {
        return Err("audio pcm truncated frame".into());
    }
    let mut out = Vec::with_capacity(samples);
    for at in (0..bytes.len()).step_by(2) {
        out.push(read_i16(bytes, at)?);
    }
    Ok(out)
}

fn decode_ima_adpcm(bytes: &[u8], channels: usize, chunk_size: u32) -> Result<Vec<i16>, String> {
    let header_size = 4 * channels;
    let chunk = chunk_size as usize;
    if chunk < header_size {
        return Err("audio adpcm chunk too small".into());
    }

    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < bytes.len() {
        let remaining = bytes.len() - offset;
        let block_len = remaining.min(chunk);
        if block_len < header_size {
            return Err("audio adpcm truncated block header".into());
        }
        decode_ima_block(&bytes[offset..offset + block_len], channels, &mut out)?;
        offset = offset
            .checked_add(block_len)
            .ok_or_else(|| "audio adpcm offset overflow".to_string())?;
        if out.len() > MAX_SAMPLES {
            return Err("audio adpcm output too large".into());
        }
    }
    if out.len() > MAX_SAMPLES {
        return Err("audio adpcm output too large".into());
    }
    Ok(out)
}

fn decode_ima_block(block: &[u8], channels: usize, out: &mut Vec<i16>) -> Result<(), String> {
    let header_size = 4 * channels;
    if block.len() < header_size {
        return Err("audio adpcm truncated block header".into());
    }

    let mut predictors = [0i32; 2];
    let mut step_indices = [0i32; 2];
    for ch in 0..channels {
        let at = ch * 4;
        predictors[ch] = i32::from(read_i16(block, at)?);
        let step = u32::from(
            *block
                .get(at + 2)
                .ok_or_else(|| "audio adpcm truncated step".to_string())?,
        );
        if step > 88 {
            return Err("audio adpcm step index out of range".into());
        }
        step_indices[ch] = step as i32;
    }

    // Initial predictor sample(s), interleaved for stereo.
    for &predictor in &predictors[..channels] {
        push_sample(out, predictor as i16)?;
    }

    let mut body = &block[header_size..];
    if channels == 1 {
        while let Some((&byte, rest)) = body.split_first() {
            body = rest;
            decode_nibble(byte & 0x0F, &mut predictors[0], &mut step_indices[0]);
            push_sample(out, predictors[0] as i16)?;
            decode_nibble(byte >> 4, &mut predictors[0], &mut step_indices[0]);
            push_sample(out, predictors[0] as i16)?;
        }
        return Ok(());
    }

    // Stereo: 4 bytes left, then 4 bytes right, low nibble first; emit L/R frames.
    while body.len() >= 8 {
        let (left_bytes, rest) = body.split_at(4);
        let (right_bytes, rest) = rest.split_at(4);
        body = rest;
        let left = decode_nibble_bytes(left_bytes, &mut predictors[0], &mut step_indices[0])?;
        let right = decode_nibble_bytes(right_bytes, &mut predictors[1], &mut step_indices[1])?;
        for index in 0..8 {
            push_sample(out, left[index])?;
            push_sample(out, right[index])?;
        }
    }
    // Trailing incomplete stereo group: ignore leftover bytes of a truncated block.
    Ok(())
}

fn decode_nibble_bytes(
    bytes: &[u8],
    predictor: &mut i32,
    step_index: &mut i32,
) -> Result<[i16; 8], String> {
    if bytes.len() != 4 {
        return Err("audio adpcm stereo group size".into());
    }
    let mut samples = [0i16; 8];
    let mut written = 0usize;
    for &byte in bytes {
        decode_nibble(byte & 0x0F, predictor, step_index);
        samples[written] = *predictor as i16;
        written += 1;
        decode_nibble(byte >> 4, predictor, step_index);
        samples[written] = *predictor as i16;
        written += 1;
    }
    Ok(samples)
}

fn decode_nibble(nibble: u8, predictor: &mut i32, step_index: &mut i32) {
    let nibble = nibble & 0x0F;
    let step = IMA_STEP_TABLE[*step_index as usize];
    let mut diff = step >> 3;
    if nibble & 1 != 0 {
        diff += step >> 2;
    }
    if nibble & 2 != 0 {
        diff += step >> 1;
    }
    if nibble & 4 != 0 {
        diff += step;
    }
    if nibble & 8 != 0 {
        *predictor -= diff;
    } else {
        *predictor += diff;
    }
    *predictor = (*predictor).clamp(-32768, 32767);
    *step_index += i32::from(IMA_INDEX_TABLE[nibble as usize]);
    *step_index = (*step_index).clamp(0, 88);
}

fn push_sample(out: &mut Vec<i16>, sample: i16) -> Result<(), String> {
    if out.len() >= MAX_SAMPLES {
        return Err("audio output too large".into());
    }
    out.push(sample);
    Ok(())
}

fn read_name(raw: &[u8]) -> Result<String, String> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let base = std::str::from_utf8(&raw[..end]).map_err(|_| "audio idx name not utf-8")?;
    Ok(format!("{base}.wav"))
}

fn read_u32(data: &[u8], at: usize) -> Result<u32, String> {
    let end = at
        .checked_add(4)
        .ok_or_else(|| "audio u32 overflow".to_string())?;
    let bytes = data
        .get(at..end)
        .ok_or_else(|| "audio truncated u32".to_string())?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_i32(data: &[u8], at: usize) -> Result<i32, String> {
    Ok(read_u32(data, at)? as i32)
}

fn read_i16(data: &[u8], at: usize) -> Result<i16, String> {
    let end = at
        .checked_add(2)
        .ok_or_else(|| "audio i16 overflow".to_string())?;
    let bytes = data
        .get(at..end)
        .ok_or_else(|| "audio truncated i16".to_string())?;
    Ok(i16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u16(data: &[u8], at: usize) -> Result<u16, String> {
    let end = at
        .checked_add(2)
        .ok_or_else(|| "audio u16 overflow".to_string())?;
    let bytes = data
        .get(at..end)
        .ok_or_else(|| "audio truncated u16".to_string())?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_u32(buf: &mut Vec<u8>, value: u32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn push_i32(buf: &mut Vec<u8>, value: i32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn push_name(buf: &mut Vec<u8>, name: &str) {
        let mut raw = [0u8; NAME_LEN];
        let bytes = name.as_bytes();
        assert!(bytes.len() <= NAME_LEN);
        raw[..bytes.len()].copy_from_slice(bytes);
        buf.extend_from_slice(&raw);
    }

    fn idx_with_entries(entries: &[(&str, u32, u32, u32, u32, u32)]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GABA");
        push_i32(&mut buf, 2);
        push_i32(&mut buf, entries.len() as i32);
        for &(name, offset, length, sample_rate, flags, chunk_size) in entries {
            push_name(&mut buf, name);
            push_u32(&mut buf, offset);
            push_u32(&mut buf, length);
            push_u32(&mut buf, sample_rate);
            push_u32(&mut buf, flags);
            push_u32(&mut buf, chunk_size);
        }
        buf
    }

    #[test]
    fn parse_idx_reads_gaba_v2_and_appends_wav() {
        let bytes = idx_with_entries(&[
            ("hello", 10, 20, 22050, 6, 0),
            ("stereo", 40, 8, 44100, 7, 0),
        ]);
        let entries = parse_idx(&bytes).expect("idx");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "hello.wav");
        assert_eq!(entries[0].offset, 10);
        assert_eq!(entries[0].length, 20);
        assert_eq!(entries[0].sample_rate, 22050);
        assert_eq!(entries[0].flags, 6);
        assert_eq!(entries[0].chunk_size, 0);
        assert_eq!(entries[1].name, "stereo.wav");
        assert_eq!(entries[1].flags, 7);
    }

    #[test]
    fn parse_idx_rejects_bad_magic_version_truncation_and_overflow() {
        assert!(parse_idx(b"XXXX").unwrap_err().contains("truncated"));
        let mut bad_magic = idx_with_entries(&[]);
        bad_magic[0] = b'X';
        assert!(parse_idx(&bad_magic).unwrap_err().contains("magic"));

        let mut bad_ver = Vec::new();
        bad_ver.extend_from_slice(b"GABA");
        push_i32(&mut bad_ver, 1);
        push_i32(&mut bad_ver, 0);
        assert!(parse_idx(&bad_ver).unwrap_err().contains("version"));

        let mut truncated = idx_with_entries(&[("a", 0, 1, 22050, 6, 0)]);
        truncated.truncate(IDX_HEADER_LEN + 10);
        assert!(parse_idx(&truncated).unwrap_err().contains("truncated"));

        let overflow = idx_with_entries(&[("big", u32::MAX, 1, 22050, 6, 0)]);
        assert!(parse_idx(&overflow).unwrap_err().contains("overflow"));

        let mut neg = Vec::new();
        neg.extend_from_slice(b"GABA");
        push_i32(&mut neg, 2);
        push_i32(&mut neg, -1);
        assert!(parse_idx(&neg).unwrap_err().contains("negative"));
    }

    #[test]
    fn decode_pcm_mono_and_stereo_raw() {
        let mono = decode_pcm(&[0x34, 0x12, 0x78, 0x56], 6, 0).expect("mono pcm");
        assert_eq!(mono, vec![0x1234, 0x5678]);

        let stereo =
            decode_pcm(&[0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00], 7, 0).expect("stereo");
        assert_eq!(stereo, vec![1, 2, 3, 4]);

        assert!(decode_pcm(&[0x00], 6, 0).unwrap_err().contains("truncated"));
        assert!(decode_pcm(&[], 0, 0).unwrap_err().contains("unsupported"));
    }

    #[test]
    fn decode_adpcm_synthetic_predictor_mono_chunk() {
        // step_index 0 -> step 7; nibble 0 changes predictor by 0, so all samples stay at predictor.
        let mut block = vec![0u8; 512];
        block[0] = 0xE8;
        block[1] = 0x03; // predictor 1000
        block[2] = 0; // step index
        block[3] = 0;
        let samples = decode_pcm(&block, 12, 512).expect("adpcm mono");
        assert_eq!(samples.len(), 1017);
        assert!(samples.iter().all(|&s| s == 1000));
    }

    #[test]
    fn decode_adpcm_stereo_interleaved_and_trailing_short_block() {
        // One full stereo group after headers: chunk 16 bytes.
        let mut block = vec![0u8; 16];
        block[0] = 0x10;
        block[1] = 0x00; // left predictor 16
        block[2] = 0;
        block[3] = 0;
        block[4] = 0x20;
        block[5] = 0x00; // right predictor 32
        block[6] = 0;
        block[7] = 0;
        // bytes 8..12 left nibbles 0, 12..16 right nibbles 0
        let samples = decode_pcm(&block, 13, 16).expect("adpcm stereo");
        // 1 predictor frame + 8 data frames, interleaved
        assert_eq!(samples.len(), 18);
        assert_eq!(samples[0], 16);
        assert_eq!(samples[1], 32);
        for frame in 1..9 {
            assert_eq!(samples[frame * 2], 16, "left frame {frame}");
            assert_eq!(samples[frame * 2 + 1], 32, "right frame {frame}");
        }

        // Two chunks: full 16 then truncated header+body (only predictors).
        let mut bytes = block.clone();
        bytes.extend_from_slice(&[0x11, 0x00, 0, 0, 0x22, 0x00, 0, 0]); // 8-byte short block
        let samples = decode_pcm(&bytes, 13, 16).expect("trailing");
        assert_eq!(samples.len(), 18 + 2);
        assert_eq!(samples[18], 0x11);
        assert_eq!(samples[19], 0x22);
    }

    #[test]
    fn decode_adpcm_rejects_truncated_header_and_bad_step() {
        assert!(
            decode_pcm(&[0, 0, 0], 12, 512)
                .unwrap_err()
                .contains("truncated")
        );
        let mut block = vec![0u8; 8];
        block[2] = 89;
        assert!(decode_pcm(&block, 12, 512).unwrap_err().contains("step"));
        assert!(decode_pcm(&[], 12, 2).unwrap_err().contains("chunk"));
    }

    #[test]
    fn decode_adpcm_nibble_moves_predictor() {
        // step_index 0, nibble 4 => diff=7, predictor 0->7, step_index->2 (step=9);
        // high nibble 0 still adds 9>>3=1, so next sample is 8.
        let mut block = vec![0u8; 6];
        block[0] = 0;
        block[1] = 0;
        block[2] = 0;
        block[3] = 0;
        block[4] = 0x04; // low nibble 4, high nibble 0
        block[5] = 0x00;
        let samples = decode_pcm(&block, 12, 6).expect("nibble");
        // predictor, after low nibble 4, after high 0, after next byte's two zeros
        assert_eq!(samples[0], 0);
        assert_eq!(samples[1], 7);
        assert_eq!(samples[2], 8);
    }

    fn push_u16(buf: &mut Vec<u8>, value: u16) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn push_chunk(buf: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
        buf.extend_from_slice(id);
        push_u32(buf, data.len() as u32);
        buf.extend_from_slice(data);
        if data.len() % 2 == 1 {
            buf.push(0);
        }
    }

    fn wrap_riff(chunks: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"RIFF");
        push_u32(&mut buf, (4 + chunks.len()) as u32);
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(chunks);
        buf
    }

    fn pcm16_fmt(channels: u16, sample_rate: u32) -> Vec<u8> {
        let mut fmt = Vec::new();
        push_u16(&mut fmt, WAVE_FMT_PCM);
        push_u16(&mut fmt, channels);
        push_u32(&mut fmt, sample_rate);
        let block = u32::from(channels) * 2;
        push_u32(&mut fmt, sample_rate * block);
        push_u16(&mut fmt, block as u16);
        push_u16(&mut fmt, 16);
        fmt
    }

    fn ima_fmt(
        channels: u16,
        sample_rate: u32,
        block_align: u16,
        samples_per_block: u16,
    ) -> Vec<u8> {
        let mut fmt = Vec::new();
        push_u16(&mut fmt, WAVE_FMT_IMA_ADPCM);
        push_u16(&mut fmt, channels);
        push_u32(&mut fmt, sample_rate);
        let spb = u32::from(samples_per_block).max(1);
        push_u32(
            &mut fmt,
            sample_rate.saturating_mul(u32::from(block_align)) / spb,
        );
        push_u16(&mut fmt, block_align);
        push_u16(&mut fmt, 4);
        push_u16(&mut fmt, 2); // cbSize
        push_u16(&mut fmt, samples_per_block);
        fmt
    }

    #[test]
    fn decode_wav_pcm16_mono_and_stereo() {
        let mut body = Vec::new();
        push_chunk(&mut body, b"fmt ", &pcm16_fmt(1, 22050));
        push_chunk(&mut body, b"data", &[0x34, 0x12, 0x78, 0x56]);
        let (rate, ch, samples) = decode_wav(&wrap_riff(&body)).expect("pcm mono");
        assert_eq!((rate, ch, samples), (22050, 1, vec![0x1234, 0x5678]));

        let mut stereo = Vec::new();
        push_chunk(&mut stereo, b"fmt ", &pcm16_fmt(2, 44100));
        push_chunk(
            &mut stereo,
            b"data",
            &[0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00],
        );
        let (rate, ch, samples) = decode_wav(&wrap_riff(&stereo)).expect("pcm stereo");
        assert_eq!((rate, ch, samples), (44100, 2, vec![1, 2, 3, 4]));
    }

    #[test]
    fn decode_wav_ima_ignores_trailing_chunk_and_clips_fact() {
        // Matches real speech shape: codec 17 / mono / 22050 / align 512 / spb 1017.
        let mut block = vec![0u8; 512];
        block[0] = 0xE8;
        block[1] = 0x03; // predictor 1000
        block[2] = 0;
        block[3] = 0;
        let mut data = Vec::new();
        data.extend_from_slice(&block);
        data.extend_from_slice(&block); // two full blocks → 2034 samples before fact

        let mut body = Vec::new();
        push_chunk(&mut body, b"fmt ", &ima_fmt(1, 22050, 512, 1017));
        push_chunk(&mut body, b"fact", &1000u32.to_le_bytes());
        push_chunk(&mut body, b"data", &data);
        push_chunk(&mut body, b"JUNK", b"x"); // odd-sized trailing junk after data
        // Bytes past the RIFF size must not be decoded as audio either.
        let mut bytes = wrap_riff(&body);
        bytes.extend_from_slice(b"OUTSIDE");

        let (rate, ch, samples) = decode_wav(&bytes).expect("ima wav");
        assert_eq!(rate, 22050);
        assert_eq!(ch, 1);
        assert_eq!(samples.len(), 1000);
        assert!(samples.iter().all(|&s| s == 1000));
    }

    #[test]
    fn decode_wav_odd_chunk_alignment_and_stereo_adpcm() {
        let mut body = Vec::new();
        // Odd-sized LIST-like prefix before fmt; pad byte must be skipped.
        push_chunk(&mut body, b"LIST", b"abc"); // len 3 → pad
        push_chunk(&mut body, b"fmt ", &pcm16_fmt(1, 8000));
        push_chunk(&mut body, b"data", &[0x00, 0x10]);
        let (rate, ch, samples) = decode_wav(&wrap_riff(&body)).expect("odd align");
        assert_eq!((rate, ch, samples), (8000, 1, vec![0x1000]));

        // Stereo IMA: blockAlign 1024 → samplesPerBlock 1017.
        let mut block = vec![0u8; 1024];
        block[0] = 0x10;
        block[1] = 0x00; // L predictor 16
        block[2] = 0;
        block[3] = 0;
        block[4] = 0x20;
        block[5] = 0x00; // R predictor 32
        block[6] = 0;
        block[7] = 0;
        let mut stereo = Vec::new();
        push_chunk(&mut stereo, b"fmt ", &ima_fmt(2, 22050, 1024, 1017));
        push_chunk(&mut stereo, b"data", &block);
        let (rate, ch, samples) = decode_wav(&wrap_riff(&stereo)).expect("stereo ima");
        assert_eq!(rate, 22050);
        assert_eq!(ch, 2);
        assert_eq!(samples[0], 16);
        assert_eq!(samples[1], 32);
        assert_eq!(samples.len(), 1017 * 2);
    }

    #[test]
    fn decode_wav_rejects_truncation_illegal_format_and_bad_adpcm_fmt() {
        assert!(decode_wav(b"RIFF").unwrap_err().contains("truncated"));
        assert!(decode_wav(b"XXXXWAVE????").unwrap_err().contains("riff"));

        let mut bad_fmt = Vec::new();
        let mut fmt = pcm16_fmt(1, 22050);
        fmt[0] = 99; // illegal format tag
        fmt[1] = 0;
        push_chunk(&mut bad_fmt, b"fmt ", &fmt);
        push_chunk(&mut bad_fmt, b"data", &[0, 0]);
        assert!(
            decode_wav(&wrap_riff(&bad_fmt))
                .unwrap_err()
                .contains("format")
        );

        let mut short_data = Vec::new();
        push_chunk(&mut short_data, b"fmt ", &pcm16_fmt(1, 22050));
        short_data.extend_from_slice(b"data");
        push_u32(&mut short_data, 8); // claims 8 payload bytes
        short_data.extend_from_slice(&[1, 2, 3, 4]); // only 4 present
        assert!(
            decode_wav(&wrap_riff(&short_data))
                .unwrap_err()
                .contains("truncated")
        );

        let mut bad_spb = Vec::new();
        push_chunk(&mut bad_spb, b"fmt ", &ima_fmt(1, 22050, 512, 100)); // wrong spb
        push_chunk(&mut bad_spb, b"data", &vec![0u8; 512]);
        assert!(
            decode_wav(&wrap_riff(&bad_spb))
                .unwrap_err()
                .contains("samplesPerBlock")
        );

        let mut no_data = Vec::new();
        push_chunk(&mut no_data, b"fmt ", &pcm16_fmt(1, 22050));
        assert!(
            decode_wav(&wrap_riff(&no_data))
                .unwrap_err()
                .contains("missing data")
        );

        let mut pcm_odd = Vec::new();
        push_chunk(&mut pcm_odd, b"fmt ", &pcm16_fmt(1, 22050));
        push_chunk(&mut pcm_odd, b"data", &[0x00]); // not frame aligned
        assert!(
            decode_wav(&wrap_riff(&pcm_odd))
                .unwrap_err()
                .contains("truncated")
        );
    }
}
