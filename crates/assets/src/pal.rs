//! Palette (.pal), PCX image, and CSF string-table readers.

use std::collections::BTreeMap;

const MAX_INPUT: usize = 16 * 1024 * 1024;
const MAX_DIM: usize = 8192;
const MAX_PIXELS: usize = 4 * 1024 * 1024;
const PAL_BYTES: usize = 768;
const PCX_HEADER_LEN: usize = 128;
const PCX_PALETTE_MARKER: u8 = 0x0C;
const PCX_PALETTE_TAIL: usize = 1 + PAL_BYTES;
const MAX_CSF_LABELS: usize = 65_536;
const MAX_CSF_NAME_LEN: usize = 1024;
const MAX_CSF_VALUE_UNITS: usize = 1_048_576;
const TEAM_REMAP_START: u8 = 16;
/// Full-brightness multipliers for remappable indices 16..=31 (`level * 4`).
const TEAM_BRIGHTNESS: [u8; 16] = [
    252, 236, 220, 208, 192, 176, 164, 148, 132, 120, 104, 88, 76, 60, 44, 32,
];
/// Little-endian FourCC for trailing wide-string values (`STRW`).
const STRW_MAGIC: i32 = 0x5354_5257;

/// Fixed 256-entry RGB palette. Stored channels are already scaled to 8-bit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub colors: [[u8; 3]; 256],
}

impl Palette {
    /// Parses 256 packed 6-bit RGB triples (768 bytes), scaling each channel by 4.
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() > MAX_INPUT {
            return Err("pal input too large".into());
        }
        if data.len() < PAL_BYTES {
            return Err("pal truncated".into());
        }
        let mut colors = [[0u8; 3]; 256];
        for (index, slot) in colors.iter_mut().enumerate() {
            let at = index * 3;
            slot[0] = data[at].saturating_mul(4);
            slot[1] = data[at + 1].saturating_mul(4);
            slot[2] = data[at + 2].saturating_mul(4);
        }
        Ok(Self { colors })
    }

    /// Builds RGBA for one entry. Index 0 is transparent; indices 16..=31 remap to
    /// `team` when provided. Transparency is decided by index only.
    pub fn rgba(&self, index: u8, team: Option<[u8; 3]>) -> [u8; 4] {
        let alpha = if index == 0 { 0 } else { 255 };
        let rgb = match team {
            Some(team) if (TEAM_REMAP_START..=31).contains(&index) => {
                let level = TEAM_BRIGHTNESS[usize::from(index - TEAM_REMAP_START)];
                [
                    scale_channel(team[0], level),
                    scale_channel(team[1], level),
                    scale_channel(team[2], level),
                ]
            }
            _ => self.colors[usize::from(index)],
        };
        [rgb[0], rgb[1], rgb[2], alpha]
    }
}

fn scale_channel(channel: u8, level: u8) -> u8 {
    ((u16::from(channel) * u16::from(level)) / 255) as u8
}

/// Decoded 8-bit PCX with trailing VGA palette, expanded to RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pcx {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

impl Pcx {
    /// Decodes a 256-color PCX (RLE or raw), applying magenta color-key transparency.
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() > MAX_INPUT {
            return Err("pcx input too large".into());
        }
        if data.len() < PCX_HEADER_LEN + PCX_PALETTE_TAIL {
            return Err("pcx truncated".into());
        }
        if data[0] != 0x0A {
            return Err("pcx invalid manufacturer".into());
        }
        let encoding = data[2];
        if encoding > 1 {
            return Err("pcx unsupported encoding".into());
        }
        let bits_per_pixel = data[3];
        let xmin = read_u16(data, 4)?;
        let ymin = read_u16(data, 6)?;
        let xmax = read_u16(data, 8)?;
        let ymax = read_u16(data, 10)?;
        if xmax < xmin || ymax < ymin {
            return Err("pcx invalid window".into());
        }
        let width = usize::from(xmax - xmin) + 1;
        let height = usize::from(ymax - ymin) + 1;
        if width > MAX_DIM || height > MAX_DIM {
            return Err("pcx dimension too large".into());
        }
        let nplanes = usize::from(data[65]);
        let bytes_per_line = usize::from(read_u16(data, 66)?);
        if bits_per_pixel != 8 || nplanes != 1 {
            return Err("pcx unsupported pixel format".into());
        }
        if bytes_per_line < width {
            return Err("pcx bytes-per-line too small".into());
        }
        let pixel_count = width
            .checked_mul(height)
            .ok_or_else(|| "pcx pixel count overflow".to_string())?;
        if pixel_count > MAX_PIXELS {
            return Err("pcx too many pixels".into());
        }
        let row_bytes = bytes_per_line
            .checked_mul(nplanes)
            .ok_or_else(|| "pcx row size overflow".to_string())?;
        let decoded_len = row_bytes
            .checked_mul(height)
            .ok_or_else(|| "pcx decode size overflow".to_string())?;

        let palette_at = data
            .len()
            .checked_sub(PCX_PALETTE_TAIL)
            .ok_or_else(|| "pcx truncated palette".to_string())?;
        if data[palette_at] != PCX_PALETTE_MARKER {
            return Err("pcx missing palette marker".into());
        }
        let palette = &data[palette_at + 1..palette_at + 1 + PAL_BYTES];
        let encoded = &data[PCX_HEADER_LEN..palette_at];
        let indices = if encoding == 1 {
            decode_pcx_rle(encoded, decoded_len)?
        } else {
            if encoded.len() < decoded_len {
                return Err("pcx truncated raw pixels".into());
            }
            encoded[..decoded_len].to_vec()
        };

        let mut rgba = Vec::with_capacity(
            pixel_count
                .checked_mul(4)
                .ok_or_else(|| "pcx rgba size overflow".to_string())?,
        );
        for y in 0..height {
            let row = y
                .checked_mul(row_bytes)
                .ok_or_else(|| "pcx row offset overflow".to_string())?;
            for x in 0..width {
                let index = usize::from(
                    *indices
                        .get(row + x)
                        .ok_or_else(|| "pcx index out of range".to_string())?,
                );
                let at = index * 3;
                let r = palette[at];
                let g = palette[at + 1];
                let b = palette[at + 2];
                let a = if r == 255 && g == 0 && b == 255 {
                    0
                } else {
                    255
                };
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }

        Ok(Self {
            width,
            height,
            rgba,
        })
    }
}

fn decode_pcx_rle(input: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    let mut output = Vec::with_capacity(expected);
    let mut offset = 0usize;
    while output.len() < expected {
        let flag = *input
            .get(offset)
            .ok_or_else(|| "pcx truncated rle".to_string())?;
        offset += 1;
        if flag >= 0xC0 {
            let count = usize::from(flag & 0x3F);
            if count == 0 {
                return Err("pcx empty rle run".into());
            }
            let value = *input
                .get(offset)
                .ok_or_else(|| "pcx truncated rle value".to_string())?;
            offset += 1;
            if output.len().saturating_add(count) > expected {
                return Err("pcx rle exceeds image".into());
            }
            output.extend(std::iter::repeat_n(value, count));
        } else {
            output.push(flag);
        }
    }
    Ok(output)
}

/// Parses a CSF string table into label → value pairs. Labels keep their original case;
/// value bytes are bitwise-inverted UTF-16LE (including CJK).
pub fn parse_csf(data: &[u8]) -> Result<BTreeMap<String, String>, String> {
    if data.len() > MAX_INPUT {
        return Err("csf input too large".into());
    }
    if data.len() < 24 {
        return Err("csf truncated header".into());
    }
    let mut offset = 0usize;
    let _magic = read_i32(data, offset)?;
    offset += 4;
    let _version = read_i32(data, offset)?;
    offset += 4;
    let label_count = read_count(data, offset, MAX_CSF_LABELS, "csf label count")?;
    offset += 4;
    let _num_values = read_i32(data, offset)?;
    offset += 4;
    let _unused = read_i32(data, offset)?;
    offset += 4;
    let _language = read_i32(data, offset)?;
    offset += 4;

    let mut map = BTreeMap::new();
    for _ in 0..label_count {
        if offset
            .checked_add(8)
            .map(|end| end > data.len())
            .unwrap_or(true)
        {
            return Err("csf truncated label header".into());
        }
        let _label_magic = read_i32(data, offset)?;
        offset += 4;
        let value_count = read_i32(data, offset)?;
        offset += 4;
        let name_len = read_count(data, offset, MAX_CSF_NAME_LEN, "csf label name")?;
        offset += 4;
        let name_bytes = take_bytes(data, &mut offset, name_len, "csf label name")?;
        let label = bytes_to_latin1(name_bytes);

        if value_count & 1 != 0 {
            if offset
                .checked_add(8)
                .map(|end| end > data.len())
                .unwrap_or(true)
            {
                return Err("csf truncated value header".into());
            }
            let value_magic = read_i32(data, offset)?;
            offset += 4;
            let unit_count = read_count(data, offset, MAX_CSF_VALUE_UNITS, "csf value length")?;
            offset += 4;
            let byte_len = unit_count
                .checked_mul(2)
                .ok_or_else(|| "csf value length overflow".to_string())?;
            let value_bytes = take_bytes(data, &mut offset, byte_len, "csf value")?;
            let value = decode_inverted_utf16(value_bytes);
            if value_magic == STRW_MAGIC {
                let extra_len = read_count(data, offset, MAX_CSF_NAME_LEN, "csf extra")?;
                offset += 4;
                let _extra = take_bytes(data, &mut offset, extra_len, "csf extra")?;
            }
            map.insert(label, value);
        } else {
            map.insert(label, String::new());
        }
    }
    Ok(map)
}

fn decode_inverted_utf16(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for &[lo, hi] in bytes.as_chunks::<2>().0 {
        units.push(u16::from_le_bytes([!lo, !hi]));
    }
    String::from_utf16_lossy(&units)
}

fn bytes_to_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn take_bytes<'a>(
    data: &'a [u8],
    offset: &mut usize,
    len: usize,
    label: &str,
) -> Result<&'a [u8], String> {
    let end = offset
        .checked_add(len)
        .ok_or_else(|| format!("{label} span overflow"))?;
    let slice = data
        .get(*offset..end)
        .ok_or_else(|| format!("{label} truncated"))?;
    *offset = end;
    Ok(slice)
}

fn read_count(data: &[u8], at: usize, max: usize, label: &str) -> Result<usize, String> {
    let value = read_i32(data, at)?;
    if value < 0 {
        return Err(format!("{label} negative"));
    }
    let value = value as usize;
    if value > max {
        return Err(format!("{label} too large"));
    }
    Ok(value)
}

fn read_u16(data: &[u8], at: usize) -> Result<u16, String> {
    let bytes = data
        .get(at..at + 2)
        .ok_or_else(|| "truncated u16".to_string())?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_i32(data: &[u8], at: usize) -> Result<i32, String> {
    let bytes = data
        .get(at..at + 4)
        .ok_or_else(|| "truncated i32".to_string())?;
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests;
