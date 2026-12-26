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

fn pack_pattern(block_width: usize, block_height: usize, fill: impl Fn(usize) -> u8) -> Vec<u8> {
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
