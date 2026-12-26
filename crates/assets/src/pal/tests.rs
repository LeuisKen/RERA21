use super::*;

fn sample_pal_bytes() -> Vec<u8> {
    let mut bytes = vec![0u8; PAL_BYTES];
    // index 0 → RGB(0,0,0) after *4
    // index 1 → RGB(8,16,24) from 6-bit (2,4,6)
    bytes[3] = 2;
    bytes[4] = 4;
    bytes[5] = 6;
    // index 16 raw ignored when team remaps
    bytes[16 * 3] = 1;
    bytes[16 * 3 + 1] = 2;
    bytes[16 * 3 + 2] = 3;
    bytes
}

#[test]
fn palette_scales_and_remaps_team_shades() {
    let pal = Palette::parse(&sample_pal_bytes()).expect("pal");
    assert_eq!(pal.colors[1], [8, 16, 24]);
    assert_eq!(pal.rgba(0, Some([255, 128, 64])), [0, 0, 0, 0]);
    assert_eq!(pal.rgba(1, None), [8, 16, 24, 255]);
    // index 16 brightness 252
    assert_eq!(pal.rgba(16, Some([255, 255, 255])), [252, 252, 252, 255]);
    // index 23 brightness 148
    assert_eq!(pal.rgba(23, Some([255, 1, 254])), [148, 0, 147, 255]);
    // neighbors of remap band keep stored RGB
    assert_eq!(
        pal.rgba(15, Some([255, 0, 0])),
        [pal.colors[15][0], pal.colors[15][1], pal.colors[15][2], 255]
    );
    assert_eq!(
        pal.rgba(32, Some([255, 0, 0])),
        [pal.colors[32][0], pal.colors[32][1], pal.colors[32][2], 255]
    );
}

#[test]
fn palette_rejects_truncated() {
    assert!(Palette::parse(&[]).is_err());
    assert!(Palette::parse(&vec![0u8; PAL_BYTES - 1]).is_err());
}

fn build_pcx(width: u16, height: u16, indices: &[u8], palette_rgb: &[[u8; 3]; 256]) -> Vec<u8> {
    let bytes_per_line = ((width + 1) & !1) as usize; // even
    let mut header = vec![0u8; PCX_HEADER_LEN];
    header[0] = 0x0A;
    header[1] = 5;
    header[2] = 1; // RLE
    header[3] = 8;
    header[4..6].copy_from_slice(&0u16.to_le_bytes());
    header[6..8].copy_from_slice(&0u16.to_le_bytes());
    header[8..10].copy_from_slice(&(width - 1).to_le_bytes());
    header[10..12].copy_from_slice(&(height - 1).to_le_bytes());
    header[65] = 1;
    header[66..68].copy_from_slice(&(bytes_per_line as u16).to_le_bytes());
    header[68] = 1;

    let mut encoded = Vec::new();
    for y in 0..height as usize {
        let row = &indices[y * width as usize..(y + 1) * width as usize];
        for &pixel in row {
            if pixel < 0xC0 {
                encoded.push(pixel);
            } else {
                encoded.push(0xC1);
                encoded.push(pixel);
            }
        }
        encoded.extend(vec![0u8; bytes_per_line.saturating_sub(width as usize)]);
    }

    let mut out = header;
    out.extend_from_slice(&encoded);
    out.push(PCX_PALETTE_MARKER);
    for color in palette_rgb {
        out.extend_from_slice(color);
    }
    out
}

#[test]
fn pcx_decodes_rle_and_magenta_key() {
    let mut palette = [[0u8; 3]; 256];
    palette[0] = [255, 0, 255];
    palette[1] = [255, 0, 0];
    palette[2] = [0, 255, 0];
    let bytes = {
        let width = 2u16;
        let height = 2u16;
        let bytes_per_line = 2usize;
        let mut header = vec![0u8; PCX_HEADER_LEN];
        header[0] = 0x0A;
        header[1] = 5;
        header[2] = 1;
        header[3] = 8;
        header[8..10].copy_from_slice(&(width - 1).to_le_bytes());
        header[10..12].copy_from_slice(&(height - 1).to_le_bytes());
        header[65] = 1;
        header[66..68].copy_from_slice(&(bytes_per_line as u16).to_le_bytes());
        let mut body = Vec::new();
        // row0: literals 0,1
        body.extend_from_slice(&[0, 1]);
        // row1: RLE two greens
        body.extend_from_slice(&[0xC2, 2]);
        let mut out = header;
        out.extend_from_slice(&body);
        out.push(PCX_PALETTE_MARKER);
        for color in &palette {
            out.extend_from_slice(color);
        }
        out
    };

    let pcx = Pcx::parse(&bytes).expect("pcx");
    assert_eq!(pcx.width, 2);
    assert_eq!(pcx.height, 2);
    assert_eq!(
        pcx.rgba,
        vec![
            255, 0, 255, 0, // magenta keyed
            255, 0, 0, 255, // red
            0, 255, 0, 255, // green
            0, 255, 0, 255,
        ]
    );
}

#[test]
fn pcx_rejects_truncated_and_bad_header() {
    assert!(Pcx::parse(&[]).is_err());
    let mut short = build_pcx(1, 1, &[0], &[[0; 3]; 256]);
    short.truncate(PCX_HEADER_LEN + 10);
    assert!(Pcx::parse(&short).is_err());
    let mut bad = build_pcx(1, 1, &[0], &[[0; 3]; 256]);
    bad[0] = 0;
    assert!(Pcx::parse(&bad).is_err());
}

fn put_i32(buf: &mut Vec<u8>, value: i32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn invert_utf16(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in text.encode_utf16() {
        let bytes = unit.to_le_bytes();
        out.push(!bytes[0]);
        out.push(!bytes[1]);
    }
    out
}

fn build_csf(entries: &[(&str, Option<&str>)]) -> Vec<u8> {
    let mut buf = Vec::new();
    put_i32(&mut buf, i32::from_le_bytes(*b"CSF "));
    put_i32(&mut buf, 3);
    put_i32(&mut buf, entries.len() as i32);
    put_i32(
        &mut buf,
        entries.iter().filter(|(_, v)| v.is_some()).count() as i32,
    );
    put_i32(&mut buf, 0);
    put_i32(&mut buf, 0); // language
    for (label, value) in entries {
        put_i32(&mut buf, i32::from_le_bytes(*b"LABL"));
        put_i32(&mut buf, if value.is_some() { 1 } else { 0 });
        put_i32(&mut buf, label.len() as i32);
        buf.extend_from_slice(label.as_bytes());
        if let Some(text) = value {
            put_i32(&mut buf, i32::from_le_bytes(*b" RTS"));
            let inverted = invert_utf16(text);
            put_i32(&mut buf, (inverted.len() / 2) as i32);
            buf.extend_from_slice(&inverted);
        }
    }
    buf
}

#[test]
fn csf_keeps_case_and_decodes_inverted_unicode() {
    let bytes = build_csf(&[
        ("Theme:Intro", Some("开场")),
        ("NAME:Mixed", Some("Hello")),
        ("EMPTY:Key", None),
    ]);
    let map = parse_csf(&bytes).expect("csf");
    assert_eq!(map.get("Theme:Intro").map(String::as_str), Some("开场"));
    assert_eq!(map.get("NAME:Mixed").map(String::as_str), Some("Hello"));
    assert_eq!(map.get("EMPTY:Key").map(String::as_str), Some(""));
    assert!(!map.contains_key("theme:intro"));
}

#[test]
fn csf_rejects_truncated_and_negative_counts() {
    assert!(parse_csf(&[]).is_err());
    let mut bytes = build_csf(&[("A", Some("B"))]);
    bytes.truncate(20);
    assert!(parse_csf(&bytes).is_err());
    let mut bad = Vec::new();
    put_i32(&mut bad, i32::from_le_bytes(*b"CSF "));
    put_i32(&mut bad, 3);
    put_i32(&mut bad, -1);
    put_i32(&mut bad, 0);
    put_i32(&mut bad, 0);
    put_i32(&mut bad, 0);
    assert!(parse_csf(&bad).is_err());
}
