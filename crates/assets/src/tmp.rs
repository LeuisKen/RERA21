//! TMP terrain tile reader: grid header, optional slots, isometric main blocks.

use std::collections::HashMap;

const MAX_INPUT: usize = 32 * 1024 * 1024;
const MAX_GRID: usize = 512;
const MAX_BLOCK: usize = 256;
const MAX_EXTRA_AREA: usize = 1024 * 1024;
const MAX_EXPANDED: usize = 64 * 1024 * 1024;
const TILE_HEADER: usize = 52;
const FLAG_EXTRA: u32 = 1;
const FLAG_Z: u32 = 2;
const FLAG_BREAKABLE: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tmp {
    pub width: usize,
    pub height: usize,
    pub block_width: usize,
    pub block_height: usize,
    pub tiles: Vec<Option<Tile>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub x: i32,
    pub y: i32,
    pub extra_x: i32,
    pub extra_y: i32,
    pub extra_width: usize,
    pub extra_height: usize,
    pub height: u8,
    pub terrain: u8,
    pub ramp: u8,
    /// The next variant of the file is the damaged look of this tile.
    pub breakable: bool,
    /// Minimap left-face RGB (header bytes after ramp; raw file octets).
    pub radar_left: [u8; 3],
    /// Minimap right-face RGB (immediately after [`Self::radar_left`]).
    pub radar_right: [u8; 3],
    pub pixels: Vec<u8>,
    pub extra: Vec<u8>,
    pub z: Vec<u8>,
    pub extra_z: Vec<u8>,
}

impl Tmp {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() > MAX_INPUT {
            return Err("tmp input too large".into());
        }
        if data.len() < 16 {
            return Err("tmp header truncated".into());
        }

        let width_i = read_i32(data, 0)?;
        let height_i = read_i32(data, 4)?;
        let block_width_i = read_i32(data, 8)?;
        let block_height_i = read_i32(data, 12)?;

        let width = dim(width_i, "width")?;
        let height = dim(height_i, "height")?;
        let block_width = dim(block_width_i, "block_width")?;
        let block_height = dim(block_height_i, "block_height")?;

        if width > MAX_GRID || height > MAX_GRID {
            return Err("tmp grid too large".into());
        }
        if block_width > MAX_BLOCK || block_height > MAX_BLOCK {
            return Err("tmp block too large".into());
        }
        if block_height < 2 || block_height % 2 != 0 {
            return Err("tmp block_height invalid".into());
        }
        let half = block_height / 2;
        if block_width == 0 || block_width % half != 0 {
            return Err("tmp block_width invalid".into());
        }

        let tile_count = width
            .checked_mul(height)
            .ok_or_else(|| "tmp tile count overflow".to_string())?;
        let table_bytes = tile_count
            .checked_mul(4)
            .ok_or_else(|| "tmp offset table overflow".to_string())?;
        let table_end = 16usize
            .checked_add(table_bytes)
            .ok_or_else(|| "tmp offset table overflow".to_string())?;
        if table_end > data.len() {
            return Err("tmp offset table truncated".into());
        }

        let packed_len = block_width
            .checked_mul(block_height)
            .ok_or_else(|| "tmp block area overflow".to_string())?
            / 2;
        let full_len = block_width
            .checked_mul(block_height)
            .ok_or_else(|| "tmp block area overflow".to_string())?;

        let mut budget = MAX_EXPANDED;
        let mut seen: HashMap<usize, Tile> = HashMap::new();
        let mut tiles = Vec::with_capacity(tile_count);
        for index in 0..tile_count {
            let offset = read_u32(data, 16 + index * 4)? as usize;
            if offset == 0 {
                tiles.push(None);
                continue;
            }
            if offset < table_end
                || offset
                    .checked_add(TILE_HEADER)
                    .is_none_or(|end| end > data.len())
            {
                return Err(format!("tmp tile {index} header outside file"));
            }
            if let Some(cached) = seen.get(&offset) {
                tiles.push(Some(cached.clone()));
                continue;
            }
            let tile = parse_tile(
                data,
                offset,
                block_width,
                block_height,
                packed_len,
                full_len,
                &mut budget,
            )?;
            seen.insert(offset, tile.clone());
            tiles.push(Some(tile));
        }

        Ok(Self {
            width,
            height,
            block_width,
            block_height,
            tiles,
        })
    }
}

fn parse_tile(
    data: &[u8],
    offset: usize,
    block_width: usize,
    block_height: usize,
    packed_len: usize,
    full_len: usize,
    budget: &mut usize,
) -> Result<Tile, String> {
    let x = read_i32(data, offset)?;
    let y = read_i32(data, offset + 4)?;
    let _skip0 = read_i32(data, offset + 8)?;
    let _skip1 = read_i32(data, offset + 12)?;
    let damaged_data_offset = read_i32(data, offset + 16)?;
    let raw_extra_x = read_i32(data, offset + 20)?;
    let raw_extra_y = read_i32(data, offset + 24)?;
    let extra_width_i = read_i32(data, offset + 28)?;
    let extra_height_i = read_i32(data, offset + 32)?;
    let flags = read_u32(data, offset + 36)?;
    let height = data[offset + 40];
    let terrain = data[offset + 41];
    let ramp = data[offset + 42];
    // Radar left/right RGB are stored as three octets each (signed on disk;
    // read as raw bytes so −1 → 255). Three pad bytes follow for alignment.
    let radar_left = [
        data[offset + 43],
        data[offset + 44],
        data[offset + 45],
    ];
    let radar_right = [
        data[offset + 46],
        data[offset + 47],
        data[offset + 48],
    ];
    let mut cursor = offset
        .checked_add(TILE_HEADER)
        .ok_or_else(|| "tmp tile header overflow".to_string())?;

    let has_extra = flags & FLAG_EXTRA != 0;
    let has_z = flags & FLAG_Z != 0;
    let breakable = flags & FLAG_BREAKABLE != 0;

    // Without FLAG_EXTRA the extra fields are often uninitialised fill.
    // Ignore them entirely — do not derive area — or ordinary terrain overflows.
    let (extra_x, extra_y, extra_width, extra_height, extra_area) = if has_extra {
        let extra_width = abs_dim(extra_width_i, "extra_width")?;
        let extra_height = abs_dim(extra_height_i, "extra_height")?;
        let extra_area = (i64::from(extra_width_i))
            .checked_mul(i64::from(extra_height_i))
            .map(i64::unsigned_abs)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| "tmp extra area overflow".to_string())?;
        if extra_area > MAX_EXTRA_AREA {
            return Err("tmp extra area too large".into());
        }
        (
            raw_extra_x,
            raw_extra_y,
            extra_width,
            extra_height,
            extra_area,
        )
    } else {
        (0, 0, 0, 0, 0)
    };

    charge(budget, full_len)?;
    let packed_pixels = take(data, &mut cursor, packed_len, "pixels")?;
    let pixels = expand_diamond(packed_pixels, block_width, block_height, full_len)?;

    let z = if has_z {
        charge(budget, full_len)?;
        let packed_z = take(data, &mut cursor, packed_len, "z")?;
        expand_diamond(packed_z, block_width, block_height, full_len)?
    } else {
        Vec::new()
    };

    let extra = if has_extra {
        charge(budget, extra_area)?;
        take(data, &mut cursor, extra_area, "extra")?.to_vec()
    } else {
        Vec::new()
    };

    let extra_z = if has_z
        && has_extra
        && damaged_data_offset > 0
        && (damaged_data_offset as usize) < data.len()
    {
        charge(budget, extra_area)?;
        take(data, &mut cursor, extra_area, "extra_z")?.to_vec()
    } else {
        Vec::new()
    };

    Ok(Tile {
        x,
        y,
        extra_x,
        extra_y,
        extra_width,
        extra_height,
        height,
        terrain,
        ramp,
        breakable,
        radar_left,
        radar_right,
        pixels,
        extra,
        z,
        extra_z,
    })
}

fn charge(budget: &mut usize, amount: usize) -> Result<(), String> {
    if amount > *budget {
        return Err("tmp expanded pixels exceed budget".into());
    }
    *budget -= amount;
    Ok(())
}

/// Unpack the isometric diamond into a row-major `block_width * block_height` buffer.
///
/// For the common 60×30 block, row lengths are 4,8,…,60 then 56,…,4,0 (900 samples).
fn expand_diamond(
    packed: &[u8],
    block_width: usize,
    block_height: usize,
    full_len: usize,
) -> Result<Vec<u8>, String> {
    if packed.len() != block_width * block_height / 2 {
        return Err("tmp packed length mismatch".into());
    }
    let half = block_height / 2;
    let step = block_width / half;
    let mut out = vec![0u8; full_len];
    let mut src = 0usize;
    for y in 0..block_height {
        let row_w = if y < half {
            step.checked_mul(y + 1)
                .ok_or_else(|| "tmp row width overflow".to_string())?
        } else {
            step.checked_mul(block_height - 1 - y)
                .ok_or_else(|| "tmp row width overflow".to_string())?
        };
        if row_w > block_width || (block_width - row_w) % 2 != 0 {
            return Err("tmp diamond row invalid".into());
        }
        let start_x = (block_width - row_w) / 2;
        for x in 0..row_w {
            let sample = *packed
                .get(src)
                .ok_or_else(|| "tmp packed data truncated".to_string())?;
            out[y * block_width + start_x + x] = sample;
            src += 1;
        }
    }
    if src != packed.len() {
        return Err("tmp packed data leftover".into());
    }
    Ok(out)
}

fn take<'a>(
    data: &'a [u8],
    cursor: &mut usize,
    len: usize,
    what: &str,
) -> Result<&'a [u8], String> {
    let end = cursor
        .checked_add(len)
        .ok_or_else(|| format!("tmp {what} overflow"))?;
    if end > data.len() {
        return Err(format!("tmp {what} truncated"));
    }
    let slice = &data[*cursor..end];
    *cursor = end;
    Ok(slice)
}

fn dim(value: i32, name: &str) -> Result<usize, String> {
    usize::try_from(value).map_err(|_| format!("tmp {name} negative"))
}

fn abs_dim(value: i32, name: &str) -> Result<usize, String> {
    usize::try_from(value.unsigned_abs()).map_err(|_| format!("tmp {name} overflow"))
}

fn read_i32(data: &[u8], at: usize) -> Result<i32, String> {
    let bytes = data
        .get(at..at + 4)
        .ok_or_else(|| "tmp truncated".to_string())?;
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u32(data: &[u8], at: usize) -> Result<u32, String> {
    let bytes = data
        .get(at..at + 4)
        .ok_or_else(|| "tmp truncated".to_string())?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_i32(buf: &mut Vec<u8>, value: i32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, value: u32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn diamond_lens(block_width: usize, block_height: usize) -> Vec<usize> {
        let half = block_height / 2;
        let step = block_width / half;
        (0..block_height)
            .map(|y| {
                if y < half {
                    step * (y + 1)
                } else {
                    step * (block_height - 1 - y)
                }
            })
            .collect()
    }

    fn pack_pattern(
        block_width: usize,
        block_height: usize,
        fill: impl Fn(usize) -> u8,
    ) -> Vec<u8> {
        let mut packed = Vec::new();
        let mut i = 0usize;
        for row_w in diamond_lens(block_width, block_height) {
            for _ in 0..row_w {
                packed.push(fill(i));
                i += 1;
            }
        }
        packed
    }

    struct TileHeaderSpec {
        x: i32,
        y: i32,
        damaged: i32,
        extra_x: i32,
        extra_y: i32,
        extra_w: i32,
        extra_h: i32,
        flags: u32,
        height: u8,
        terrain: u8,
        ramp: u8,
        radar_left: [u8; 3],
        radar_right: [u8; 3],
    }

    fn tile_header(spec: TileHeaderSpec) -> Vec<u8> {
        let mut h = Vec::with_capacity(TILE_HEADER);
        push_i32(&mut h, spec.x);
        push_i32(&mut h, spec.y);
        push_i32(&mut h, 0);
        push_i32(&mut h, 0);
        push_i32(&mut h, spec.damaged);
        push_i32(&mut h, spec.extra_x);
        push_i32(&mut h, spec.extra_y);
        push_i32(&mut h, spec.extra_w);
        push_i32(&mut h, spec.extra_h);
        push_u32(&mut h, spec.flags);
        h.push(spec.height);
        h.push(spec.terrain);
        h.push(spec.ramp);
        h.extend_from_slice(&spec.radar_left);
        h.extend_from_slice(&spec.radar_right);
        h.extend_from_slice(&[0; 3]);
        assert_eq!(h.len(), TILE_HEADER);
        h
    }

    #[test]
    fn parse_expands_diamond_and_keeps_empty_slot() {
        let bw = 8usize;
        let bh = 4usize;
        let packed = pack_pattern(bw, bh, |i| (i as u8).wrapping_add(1));
        assert_eq!(packed.len(), 16);

        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 2);
        push_i32(&mut file, bw as i32);
        push_i32(&mut file, bh as i32);
        let table_end = 16 + 2 * 4;
        push_u32(&mut file, table_end as u32);
        push_u32(&mut file, 0);

        file.extend(tile_header(TileHeaderSpec {
            x: 3,
            y: -4,
            damaged: 0,
            extra_x: 1,
            extra_y: 2,
            extra_w: 0,
            extra_h: 0,
            flags: 0,
            height: 7,
            terrain: 9,
            ramp: 2,
            radar_left: [10, 20, 30],
            radar_right: [40, 50, 60],
        }));
        file.extend_from_slice(&packed);

        let tmp = Tmp::parse(&file).expect("valid tmp");
        assert_eq!(tmp.width, 1);
        assert_eq!(tmp.height, 2);
        assert_eq!(tmp.block_width, bw);
        assert_eq!(tmp.block_height, bh);
        assert_eq!(tmp.tiles.len(), 2);
        assert!(tmp.tiles[1].is_none());

        let tile = tmp.tiles[0].as_ref().expect("present tile");
        assert_eq!(tile.x, 3);
        assert_eq!(tile.y, -4);
        assert_eq!(tile.height, 7);
        assert_eq!(tile.terrain, 9);
        assert_eq!(tile.ramp, 2);
        assert_eq!(tile.radar_left, [10, 20, 30]);
        assert_eq!(tile.radar_right, [40, 50, 60]);
        assert_eq!(tile.extra_x, 0);
        assert_eq!(tile.extra_y, 0);
        assert_eq!(tile.pixels.len(), bw * bh);
        assert!(tile.z.is_empty());
        assert!(tile.extra.is_empty());
        assert!(tile.extra_z.is_empty());

        // Row lengths 4,8,4,0 centred in 8-wide rows.
        assert_eq!(&tile.pixels[0..8], &[0, 0, 1, 2, 3, 4, 0, 0]);
        assert_eq!(&tile.pixels[8..16], &[5, 6, 7, 8, 9, 10, 11, 12]);
        assert_eq!(&tile.pixels[16..24], &[0, 0, 13, 14, 15, 16, 0, 0]);
        assert_eq!(&tile.pixels[24..32], &[0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn parse_sixty_by_thirty_row_budget_is_nine_hundred() {
        let lenses = diamond_lens(60, 30);
        assert_eq!(lenses.first().copied(), Some(4));
        assert_eq!(lenses[14], 60);
        assert_eq!(lenses[15], 56);
        assert_eq!(lenses[28], 4);
        assert_eq!(lenses[29], 0);
        assert_eq!(lenses.iter().sum::<usize>(), 900);

        let packed = pack_pattern(60, 30, |_| 0xAB);
        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 1);
        push_i32(&mut file, 60);
        push_i32(&mut file, 30);
        push_u32(&mut file, 20);
        file.extend(tile_header(TileHeaderSpec {
            x: 0,
            y: 0,
            damaged: 0,
            extra_x: 0,
            extra_y: 0,
            extra_w: 0,
            extra_h: 0,
            flags: 0,
            height: 0,
            terrain: 0,
            ramp: 0,
            radar_left: [0, 0, 0],
            radar_right: [0, 0, 0],
        }));
        file.extend_from_slice(&packed);

        let tmp = Tmp::parse(&file).expect("60x30 tmp");
        let tile = tmp.tiles[0].as_ref().unwrap();
        assert_eq!(tile.pixels.len(), 1800);
        assert_eq!(tile.pixels[28], 0xAB);
        assert_eq!(tile.pixels[27], 0);
        assert_eq!(tile.pixels[14 * 60], 0xAB);
        assert_eq!(tile.pixels[29 * 60 + 30], 0);
    }

    #[test]
    fn parse_keeps_z_extra_and_extra_z() {
        let bw = 8usize;
        let bh = 4usize;
        let packed = pack_pattern(bw, bh, |_| 1);
        let packed_z = pack_pattern(bw, bh, |_| 2);
        let extra = vec![3u8, 4, 5, 6];
        let extra_z = vec![7u8, 8, 9, 10];

        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 1);
        push_i32(&mut file, bw as i32);
        push_i32(&mut file, bh as i32);
        push_u32(&mut file, 20);
        // damaged offset must be in-range and positive to retain extra_z.
        file.extend(tile_header(TileHeaderSpec {
            x: 0,
            y: 0,
            damaged: 20,
            extra_x: -1,
            extra_y: -2,
            extra_w: 2,
            extra_h: 2,
            flags: FLAG_EXTRA | FLAG_Z,
            height: 1,
            terrain: 2,
            ramp: 3,
            radar_left: [1, 2, 3],
            radar_right: [4, 5, 6],
        }));
        file.extend_from_slice(&packed);
        file.extend_from_slice(&packed_z);
        file.extend_from_slice(&extra);
        file.extend_from_slice(&extra_z);

        let tile = Tmp::parse(&file).unwrap().tiles[0].clone().unwrap();
        assert_eq!(tile.radar_left, [1, 2, 3]);
        assert_eq!(tile.radar_right, [4, 5, 6]);
        assert_eq!(tile.extra_x, -1);
        assert_eq!(tile.extra_y, -2);
        assert_eq!(tile.extra_width, 2);
        assert_eq!(tile.extra_height, 2);
        assert_eq!(tile.extra, extra);
        assert_eq!(tile.extra_z, extra_z);
        assert_eq!(tile.z.iter().filter(|&&b| b == 2).count(), 16);
        assert_eq!(tile.z.iter().filter(|&&b| b == 0).count(), 16);
    }

    /// Synthetic stand-in for clear01.tem: FLAG_Z only, extra fields contain uninitialised data.
    #[test]
    fn parse_ignores_uninit_extra_fields_without_flag_extra() {
        const FILL: i32 = -842_150_451;
        let flags = (-842_150_454i32) as u32;
        assert_eq!(flags & FLAG_EXTRA, 0);
        assert_eq!(flags & FLAG_Z, FLAG_Z);

        let bw = 8usize;
        let bh = 4usize;
        let packed = pack_pattern(bw, bh, |_| 1);
        let packed_z = pack_pattern(bw, bh, |_| 2);

        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 1);
        push_i32(&mut file, bw as i32);
        push_i32(&mut file, bh as i32);
        push_u32(&mut file, 20);
        file.extend(tile_header(TileHeaderSpec {
            x: 0,
            y: 0,
            damaged: 0,
            extra_x: FILL,
            extra_y: FILL,
            extra_w: FILL,
            extra_h: FILL,
            flags,
            height: 0,
            terrain: 0,
            ramp: 0,
            radar_left: [0, 0, 0],
            radar_right: [0, 0, 0],
        }));
        file.extend_from_slice(&packed);
        file.extend_from_slice(&packed_z);

        let tile = Tmp::parse(&file)
            .expect("fill extra without FLAG_EXTRA must not overflow")
            .tiles[0]
            .clone()
            .unwrap();
        assert_eq!(tile.extra_x, 0);
        assert_eq!(tile.extra_y, 0);
        assert_eq!(tile.extra_width, 0);
        assert_eq!(tile.extra_height, 0);
        assert!(tile.extra.is_empty());
        assert!(tile.extra_z.is_empty());
        assert_eq!(tile.z.iter().filter(|&&b| b == 2).count(), 16);
    }

    #[test]
    fn parse_rejects_extra_area_overflow_when_flag_set() {
        let bw = 8usize;
        let bh = 4usize;
        let packed = pack_pattern(bw, bh, |_| 1);

        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 1);
        push_i32(&mut file, bw as i32);
        push_i32(&mut file, bh as i32);
        push_u32(&mut file, 20);
        file.extend(tile_header(TileHeaderSpec {
            x: 0,
            y: 0,
            damaged: 0,
            extra_x: -842_150_451,
            extra_y: -842_150_451,
            extra_w: -842_150_451,
            extra_h: -842_150_451,
            flags: FLAG_EXTRA,
            height: 0,
            terrain: 0,
            ramp: 0,
            radar_left: [0, 0, 0],
            radar_right: [0, 0, 0],
        }));
        file.extend_from_slice(&packed);

        let err = Tmp::parse(&file).unwrap_err();
        assert!(
            err.contains("extra") || err.contains("overflow") || err.contains("too large"),
            "{err}"
        );
    }

    #[test]
    fn parse_reuses_duplicate_offsets_without_reexpand() {
        let bw = 8usize;
        let bh = 4usize;
        let packed = pack_pattern(bw, bh, |i| (i as u8).wrapping_add(3));

        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 2);
        push_i32(&mut file, bw as i32);
        push_i32(&mut file, bh as i32);
        let table_end = 16 + 2 * 4;
        push_u32(&mut file, table_end as u32);
        push_u32(&mut file, table_end as u32);
        file.extend(tile_header(TileHeaderSpec {
            x: 5,
            y: 6,
            damaged: 0,
            extra_x: 0,
            extra_y: 0,
            extra_w: 0,
            extra_h: 0,
            flags: 0,
            height: 1,
            terrain: 2,
            ramp: 3,
            radar_left: [7, 8, 9],
            radar_right: [10, 11, 12],
        }));
        file.extend_from_slice(&packed);

        let tmp = Tmp::parse(&file).expect("shared offset tmp");
        let a = tmp.tiles[0].as_ref().unwrap();
        let b = tmp.tiles[1].as_ref().unwrap();
        assert_eq!(a, b);
        assert_eq!(a.x, 5);
        assert_eq!(a.pixels.len(), bw * bh);
    }

    #[test]
    fn parse_rejects_truncated_offset_table() {
        let mut file = Vec::new();
        push_i32(&mut file, 2);
        push_i32(&mut file, 2);
        push_i32(&mut file, 8);
        push_i32(&mut file, 4);
        push_u32(&mut file, 1);
        let err = Tmp::parse(&file).unwrap_err();
        assert!(err.contains("truncated") || err.contains("offset"), "{err}");
    }

    #[test]
    fn parse_rejects_truncated_tile_pixels() {
        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 1);
        push_i32(&mut file, 8);
        push_i32(&mut file, 4);
        push_u32(&mut file, 20);
        file.extend(tile_header(TileHeaderSpec {
            x: 0,
            y: 0,
            damaged: 0,
            extra_x: 0,
            extra_y: 0,
            extra_w: 0,
            extra_h: 0,
            flags: 0,
            height: 0,
            terrain: 0,
            ramp: 0,
            radar_left: [0, 0, 0],
            radar_right: [0, 0, 0],
        }));
        file.extend_from_slice(&[1, 2, 3]);
        let err = Tmp::parse(&file).unwrap_err();
        assert!(err.contains("truncated") || err.contains("pixels"), "{err}");
    }

    #[test]
    fn parse_keeps_signed_radar_octets_as_rgb_bytes() {
        // Disk Int8 −1 / −128 round-trip as unsigned 255 / 128.
        let bw = 8usize;
        let bh = 4usize;
        let packed = pack_pattern(bw, bh, |_| 1);
        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 1);
        push_i32(&mut file, bw as i32);
        push_i32(&mut file, bh as i32);
        push_u32(&mut file, 20);
        file.extend(tile_header(TileHeaderSpec {
            x: 0,
            y: 0,
            damaged: 0,
            extra_x: 0,
            extra_y: 0,
            extra_w: 0,
            extra_h: 0,
            flags: 0,
            height: 0,
            terrain: 0,
            ramp: 0,
            radar_left: [255, 128, 0],
            radar_right: [1, 2, 254],
        }));
        file.extend_from_slice(&packed);
        let tile = Tmp::parse(&file).unwrap().tiles[0].clone().unwrap();
        assert_eq!(tile.radar_left, [255, 128, 0]);
        assert_eq!(tile.radar_right, [1, 2, 254]);
    }

    #[test]
    fn parse_rejects_header_outside_file() {
        let mut file = Vec::new();
        push_i32(&mut file, 1);
        push_i32(&mut file, 1);
        push_i32(&mut file, 8);
        push_i32(&mut file, 4);
        push_u32(&mut file, 4);
        let err = Tmp::parse(&file).unwrap_err();
        assert!(err.contains("outside"), "{err}");
    }

    #[test]
    fn parse_rejects_negative_dimensions() {
        let mut file = Vec::new();
        push_i32(&mut file, -1);
        push_i32(&mut file, 1);
        push_i32(&mut file, 8);
        push_i32(&mut file, 4);
        let err = Tmp::parse(&file).unwrap_err();
        assert!(err.contains("width"), "{err}");
    }
}
