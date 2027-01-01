use super::*;
use crate::canvas::Canvas;
use crate::library::Library;
use rera21_assets::mix;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn td_mix(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    push_u16(&mut bytes, files.len() as u16);
    let data_size: u32 = files.iter().map(|(_, p)| p.len() as u32).sum();
    push_u32(&mut bytes, data_size);
    let mut rel = 0u32;
    for (name, payload) in files {
        push_u32(&mut bytes, mix::hash_filename(name));
        push_u32(&mut bytes, rel);
        push_u32(&mut bytes, payload.len() as u32);
        rel = rel.saturating_add(payload.len() as u32);
    }
    for (_, payload) in files {
        bytes.extend_from_slice(payload);
    }
    bytes
}

fn write_bytes(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut f = File::create(path).unwrap();
    f.write_all(bytes).unwrap();
}

fn temp_root(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "rera21-skin-{}-{}-{}",
        label,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_yuri_lib(root: &Path) -> Library {
    super::super::tests::write_ra2_base(root);
    let nested = td_mix(&[("inside.bin", b"N")]);
    let ra2md = td_mix(&[
        ("cachemd.mix", nested.as_slice()),
        ("ntrlmd.mix", nested.as_slice()),
        ("conqmd.mix", nested.as_slice()),
        ("genermd.mix", nested.as_slice()),
        ("isogenmd.mix", nested.as_slice()),
        ("cameomd.mix", nested.as_slice()),
    ]);
    write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(&root.join("ra2md.mix"), &ra2md);
    write_bytes(&root.join("multimd.mix"), &td_mix(&[("m.ini", b"M")]));
    Library::open(&[root.to_path_buf()], "yuri").expect("open")
}

fn solid_pal(r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut pal = vec![0u8; 768];
    pal[3] = r.min(63);
    pal[4] = g.min(63);
    pal[5] = b.min(63);
    pal
}

fn raw_shp(w: i16, h: i16, frame_count: usize) -> Vec<u8> {
    let pixels = vec![1u8; (w as usize).saturating_mul(h as usize).max(1)];
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0i16.to_le_bytes());
    bytes.extend_from_slice(&w.to_le_bytes());
    bytes.extend_from_slice(&h.to_le_bytes());
    bytes.extend_from_slice(&(frame_count as i16).to_le_bytes());
    let header_end = 8 + frame_count * 24;
    let mut payloads = Vec::new();
    for _ in 0..frame_count {
        let offset = (header_end + payloads.len()) as i32;
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.push(1);
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
        payloads.extend_from_slice(&pixels);
    }
    bytes.extend_from_slice(&payloads);
    bytes
}

fn px(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
    let i = (y as usize * c.w + x as usize) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

#[test]
fn rail_layout_constants_match_checked_chrome() {
    assert_eq!(PREVIEW_X0, 644);
    assert_eq!(PREVIEW_Y0, 40);
    assert_eq!(PREVIEW_W, 146);
    assert_eq!(PREVIEW_H, 112);
    assert_eq!(PLATE_X, 644);
    assert_eq!(PLATE_Y, 157);
    assert_eq!(PLATE_W, 156);
    assert_eq!(PLATE_H, 84);
    assert_eq!(PREVIEW_TMP_W, 168);
    assert_eq!(PREVIEW_TMP_H, 177);
    assert_eq!(WARN_X, 670);
    assert_eq!(WARN_Y, 48);
    assert_eq!(WARN_W, 92);
    assert_eq!(WARN_H, 53);
    assert_eq!(WARN_FRAME_MS, 33);
    assert_eq!(
        SDBTM_REMAIN_H,
        LOGIC_H - (BTN_Y0 + (BTN_ROWS as i32) * BTN_ROW_H)
    );
    assert_eq!(SDBTM_REMAIN_H, 23);
    // Nameplate overlaps row 0; it must be painted after empty underlays.
    assert_eq!(PLATE_Y + PLATE_H - BTN_Y0, BTN_ROW_H);
}

#[test]
fn sdwrntmp_transition_uses_full_rail_frame_not_warn_crop() {
    let root = temp_root("sdwrntmp");
    write_bytes(&root.join("shell.pal"), &solid_pal(63, 0, 0));
    write_bytes(&root.join("shell2.pal"), &solid_pal(0, 63, 0));
    write_bytes(
        &root.join("sdwrntmp.shp"),
        &raw_shp(
            PREVIEW_TMP_W as i16,
            PREVIEW_TMP_H as i16,
            PREVIEW_NAV_FRAME_COUNT,
        ),
    );
    write_bytes(
        &root.join("sdwrnanm.shp"),
        &raw_shp(WARN_W as i16, WARN_H as i16, 2),
    );
    write_bytes(&root.join("sdbtnbkgd.shp"), &raw_shp(8, 8, 1));
    write_bytes(
        &root.join("sdtp.shp"),
        &raw_shp(RAIL_W as i16, SDTP_H as i16, 2),
    );
    let lib = open_yuri_lib(&root);
    let mut skin = Skin::new(&lib);
    let mut c = Canvas {
        labels: Default::default(),
        w: LOGIC_W as usize,
        h: LOGIC_H as usize,
        pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
    };
    let nav = RailNav {
        preview_anim_frame: Some(0),
        ..Default::default()
    };
    skin.rail(&mut c, "setup", "", &[], (0, 0), false, "", nav);
    let barrier = px(&c, RAIL_X, 0);
    assert_eq!(barrier[3], 255, "full sdwrntmp must land at rail origin");
    assert!(barrier[0] > 200, "sdwrntmp uses shell.pal red cue");
    let mid = px(&c, WARN_X, WARN_Y);
    assert_eq!(mid[3], 255);
    assert!(mid[0] > 200, "barrier sheet covers warn origin while open");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn setup_nameplate_stays_above_empty_slot_underlay() {
    let root = temp_root("nameplate-z");
    write_bytes(&root.join("shell.pal"), &solid_pal(63, 40, 0));
    write_bytes(&root.join("shell2.pal"), &solid_pal(0, 0, 63));
    write_bytes(
        &root.join("sdmpbtn.shp"),
        &raw_shp(PLATE_W as i16, PLATE_H as i16, MP_NAV_FRAME_COUNT),
    );
    write_bytes(
        &root.join("sdbtnbkgd.shp"),
        &raw_shp(RAIL_W as i16, BTN_ROW_H as i16, 1),
    );
    write_bytes(
        &root.join("sdtp.shp"),
        &raw_shp(RAIL_W as i16, SDTP_H as i16, 2),
    );
    let lib = open_yuri_lib(&root);
    let mut skin = Skin::new(&lib);
    let mut c = Canvas {
        labels: Default::default(),
        w: LOGIC_W as usize,
        h: LOGIC_H as usize,
        pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
    };
    skin.rail(
        &mut c,
        "setup",
        "",
        &[],
        (0, 0),
        false,
        "",
        RailNav::default(),
    );
    let sample = px(&c, PLATE_X + 8, BTN_Y0 + 4);
    assert_eq!(sample[3], 255);
    assert!(
        sample[0] > sample[2],
        "sdmpbtn (shell.pal amber) must cover empty sdbtnbkgd underlay"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn sdbtm_draws_only_residual_footer_band() {
    let root = temp_root("sdbtm");
    write_bytes(&root.join("shell.pal"), &solid_pal(20, 20, 63));
    write_bytes(&root.join("shell2.pal"), &solid_pal(20, 20, 63));
    write_bytes(&root.join("sdbtm.shp"), &raw_shp(RAIL_W as i16, 40, 1));
    write_bytes(
        &root.join("sdtp.shp"),
        &raw_shp(RAIL_W as i16, SDTP_H as i16, 2),
    );
    let lib = open_yuri_lib(&root);
    let mut skin = Skin::new(&lib);
    let mut c = Canvas {
        labels: Default::default(),
        w: LOGIC_W as usize,
        h: LOGIC_H as usize,
        pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
    };
    skin.rail(
        &mut c,
        "main",
        "",
        &[],
        (0, 0),
        false,
        "",
        RailNav::default(),
    );
    let y0 = BTN_Y0 + (BTN_ROWS as i32) * BTN_ROW_H;
    assert_eq!(y0, 577);
    assert_eq!(px(&c, RAIL_X + 4, y0)[3], 255);
    assert_eq!(px(&c, RAIL_X + 4, y0 + SDBTM_REMAIN_H - 1)[3], 255);
    assert_eq!(y0 + SDBTM_REMAIN_H, LOGIC_H);
    let _ = fs::remove_dir_all(&root);
}
