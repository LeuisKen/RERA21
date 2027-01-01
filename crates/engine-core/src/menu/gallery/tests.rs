use super::*;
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
fn push_i32(buf: &mut Vec<u8>, v: i32) {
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
        "rera21-gallery-{}-{}-{}",
        label,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn invert_utf16(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in text.encode_utf16() {
        let [lo, hi] = unit.to_le_bytes();
        out.push(!lo);
        out.push(!hi);
    }
    out
}

/// Minimal CSF blob for synthetic profile labels (matches assets decode).
fn build_csf(entries: &[(&str, Option<&str>)]) -> Vec<u8> {
    let mut buf = Vec::new();
    push_i32(&mut buf, i32::from_le_bytes(*b"CSF "));
    push_i32(&mut buf, 3);
    push_i32(&mut buf, entries.len() as i32);
    push_i32(
        &mut buf,
        entries.iter().filter(|(_, v)| v.is_some()).count() as i32,
    );
    push_i32(&mut buf, 0);
    push_i32(&mut buf, 0);
    for (label, value) in entries {
        push_i32(&mut buf, i32::from_le_bytes(*b"LABL"));
        push_i32(&mut buf, if value.is_some() { 1 } else { 0 });
        push_i32(&mut buf, label.len() as i32);
        buf.extend_from_slice(label.as_bytes());
        if let Some(text) = value {
            push_i32(&mut buf, i32::from_le_bytes(*b" RTS"));
            let inverted = invert_utf16(text);
            push_i32(&mut buf, (inverted.len() / 2) as i32);
            buf.extend_from_slice(&inverted);
        }
    }
    buf
}

fn open_lib(root: &Path, profile: &str, media: &[(&str, &[u8])]) -> Library {
    let nested = td_mix(&[("inside.bin", b"N")]);
    if profile.eq_ignore_ascii_case("ra2") {
        let side = td_mix(&[("radar.shp", b"R")]);
        let ra2 = td_mix(&[
            ("cache.mix", nested.as_slice()),
            ("load.mix", nested.as_slice()),
            ("local.mix", nested.as_slice()),
            ("neutral.mix", nested.as_slice()),
            ("conquer.mix", nested.as_slice()),
            ("generic.mix", nested.as_slice()),
            ("isogen.mix", nested.as_slice()),
            ("cameo.mix", nested.as_slice()),
            ("sidec01.mix", side.as_slice()),
            ("sidec02.mix", side.as_slice()),
        ]);
        let mut lang: Vec<(&str, &[u8])> = vec![("lang.ini", b"L")];
        lang.extend_from_slice(media);
        write_bytes(&root.join("language.mix"), &td_mix(&lang));
        write_bytes(&root.join("ra2.mix"), &ra2);
        write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"M")]));
    } else {
        super::super::tests::write_ra2_base(root);
        let ra2md = td_mix(&[
            ("cachemd.mix", nested.as_slice()),
            ("ntrlmd.mix", nested.as_slice()),
            ("conqmd.mix", nested.as_slice()),
            ("genermd.mix", nested.as_slice()),
            ("isogenmd.mix", nested.as_slice()),
            ("cameomd.mix", nested.as_slice()),
        ]);
        let mut lang: Vec<(&str, &[u8])> = vec![("lang.ini", b"L")];
        lang.extend_from_slice(media);
        write_bytes(&root.join("langmd.mix"), &td_mix(&lang));
        write_bytes(&root.join("ra2md.mix"), &ra2md);
        write_bytes(&root.join("multimd.mix"), &td_mix(&[("m.ini", b"M")]));
    }
    Library::open(&[root.to_path_buf()], profile).expect("open")
}

#[test]
fn credits_name_follows_profile() {
    assert_eq!(credits_name("yuri"), CREDITS_YURI);
    assert_eq!(credits_name("YURI"), CREDITS_YURI);
    assert_eq!(credits_name("ra2"), CREDITS_RA2);
    assert_eq!(credits_name("RA2"), CREDITS_RA2);
}

#[test]
fn decode_credits_utf8_and_western_newlines() {
    assert_eq!(decode_credits_text(b"A\nB"), "A\nB");
    assert_eq!(decode_credits_text(b"A\r\nB\rC"), "A\nB\nC");
    // 0xE9 is Latin-1 'é', invalid as UTF-8 alone after ASCII.
    let western = [b'C', b'a', b'f', 0xE9, b'\r', b'\n', b'X'];
    let s = decode_credits_text(&western);
    assert_eq!(s, "Café\nX");
}

#[test]
fn expand_labels_and_tab_columns() {
    let mut csf = HashMap::new();
    csf.insert("creditstitle".into(), "制作人员".into());
    csf.insert("programming".into(), "程序".into());
    assert_eq!(
        expand_credits_labels("{CREDITSTitle} — done", &csf),
        "制作人员 — done"
    );
    assert_eq!(expand_credits_labels("{Missing}", &csf), "");
    assert_eq!(expand_credits_labels("open {", &csf), "open {");

    let rows = parse_credits_rows(
        "{CREDITSTitle}\n{Programming}\nAda\tBob\tCara\n\nSolo",
        &csf,
    );
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].cells, vec!["制作人员".to_string()]);
    assert_eq!(rows[1].cells, vec!["程序".to_string()]);
    assert_eq!(
        rows[2].cells,
        vec!["Ada".to_string(), "Bob".to_string(), "Cara".to_string()]
    );
    assert!(rows[3].is_blank());
    assert_eq!(rows[4].cells, vec!["Solo".to_string()]);
}

#[test]
fn missing_assets_disable_all_media_rows() {
    let root = temp_root("none");
    let lib = open_lib(&root, "yuri", &[]);
    let mut g = Gallery::new(&lib, "yuri");
    assert_eq!(g.credits_file(), CREDITS_YURI);
    assert!(!g.available(Slot::Trailer));
    assert!(!g.available(Slot::Intro));
    assert!(!g.available(Slot::Credits));
    let rows = g.rail_rows(|zh, _| zh);
    assert_eq!(rows.len(), 4);
    assert!(!rows[0].2 && !rows[1].2 && !rows[2].2);
    assert!(rows[3].2);
    assert_eq!(
        g.rail_rows(|_, en| en),
        [
            (0, "Trailer", false),
            (1, "Intro", false),
            (2, "Credits", false),
            (8, "Back", true)
        ]
    );
    assert!(!g.playing());
    assert!(!g.play(&lib, Slot::Intro, 0));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn present_stubs_enable_matching_slots_yuri_creditsmd() {
    let root = temp_root("partial");
    let lib = open_lib(
        &root,
        "yuri",
        &[(INTRO, b"STUB"), (CREDITS_YURI, b"Line A\nLine B")],
    );
    let g = Gallery::new(&lib, "yuri");
    assert!(!g.available(Slot::Trailer));
    assert!(g.available(Slot::Intro));
    assert!(g.available(Slot::Credits));
    assert!(!g.available(Slot::Trailer));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ra2_profile_probes_credits_txt() {
    let root = temp_root("ra2-credits");
    let lib = open_lib(&root, "ra2", &[(CREDITS_RA2, b"Westwood\r\nStudios")]);
    let g = Gallery::new(&lib, "ra2");
    assert_eq!(g.credits_file(), CREDITS_RA2);
    assert!(g.available(Slot::Credits));
    assert!(!g.available(Slot::Trailer));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn credits_resolve_csf_labels_from_profile() {
    let root = temp_root("csf-credits");
    let body = b"{CREDITSTitle}\nPat\tSam\n";
    let csf = build_csf(&[("CREDITSTitle", Some("制作名单"))]);
    write_bytes(&root.join("ra2md.csf"), &csf);
    let lib = open_lib(&root, "yuri", &[(CREDITS_YURI, body.as_slice())]);
    let mut g = Gallery::new(&lib, "yuri");
    assert!(g.play(&lib, Slot::Credits, 0));
    assert!(g.playing());
    let mut c = Canvas {
        labels: Default::default(),
        w: 200,
        h: 100,
        pixels: vec![0; 200 * 100 * 4],
    };
    // Mid-scroll so both rows can enter the viewport.
    assert!(g.draw(&mut c, 3_000, false));
    g.abort();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn credits_visible_rows_only_survives_tall_roll() {
    let root = temp_root("visible-rows");
    let mut body = String::new();
    for i in 0..80 {
        body.push_str(&format!("Row{i}\n"));
    }
    let lib = open_lib(&root, "yuri", &[(CREDITS_YURI, body.as_bytes())]);
    let mut g = Gallery::new(&lib, "yuri");
    assert!(g.play(&lib, Slot::Credits, 0));
    let mut c = Canvas {
        labels: Default::default(),
        w: 160,
        h: 80,
        pixels: vec![0; 160 * 80 * 4],
    };
    // Early: only bottom-entering rows; must not finish.
    assert!(g.draw(&mut c, 500, false));
    assert!(g.playing());
    // Far future → natural end.
    assert!(!g.draw(&mut c, 200_000, false));
    assert!(!g.playing());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn clip_stub_rejects_without_holding_session() {
    let root = temp_root("bad-play");
    let lib = open_lib(&root, "yuri", &[(TRAILER, b"STUB")]);
    let mut g = Gallery::new(&lib, "yuri");
    assert!(g.available(Slot::Trailer));
    assert!(!g.play(&lib, Slot::Trailer, 0));
    assert!(!g.playing());
    assert_eq!(g.activate(&lib, 0, 0), Some(false));
    assert_eq!(g.activate(&lib, 8, 0), None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn credits_scroll_pause_abort_and_reopen() {
    let root = temp_root("credits-roll");
    let body = b"Alpha\r\nBravo\nCharlie";
    let lib = open_lib(&root, "yuri", &[(CREDITS_YURI, body)]);
    let mut g = Gallery::new(&lib, "yuri");
    assert!(g.play(&lib, Slot::Credits, 0));
    assert!(g.playing());
    assert!(!g.paused());

    let mut c = Canvas {
        labels: Default::default(),
        w: 200,
        h: 100,
        pixels: vec![0; 200 * 100 * 4],
    };
    assert!(g.draw(&mut c, 0, false));
    g.toggle_pause(100);
    assert!(g.paused());
    // While paused, more time does not finish the roll.
    assert!(g.draw(&mut c, 50_000, false));
    g.toggle_pause(50_000);
    assert!(!g.paused());

    g.abort();
    assert!(!g.playing());
    // Re-open after abort.
    assert!(g.play(&lib, Slot::Credits, 0));
    assert!(g.playing());
    // Far enough in the future → natural end, session cleared.
    let end_ms = 120_000u128;
    assert!(!g.draw(&mut c, end_ms, false));
    assert!(!g.playing());
    // Can open again after natural end.
    assert!(g.play(&lib, Slot::Credits, 0));
    assert!(g.playing());
    g.abort();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn asset_names_match_acceptance() {
    assert_eq!(TRAILER, "renegade.bik");
    assert_eq!(INTRO, "a00_f00e.bik");
    assert_eq!(Slot::Trailer.clip_name(), Some("renegade.bik"));
    assert_eq!(Slot::Intro.clip_name(), Some("a00_f00e.bik"));
    assert_eq!(Slot::Credits.clip_name(), None);
}
