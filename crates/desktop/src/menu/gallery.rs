//! Local media gallery: trailer / intro clips via [`super::movie::Clip`], plus
//! profile credits text that scrolls on a black field.
//!
//! Availability uses [`Library::has`] only. Playback borrows the same Library.
//! Missing assets stay disabled. Abort / natural end return to the list so the
//! same item can be opened again.
//!
//! Credits reuse [`super::maps::load_csf`] for `{LABEL}` expansion and lay out
//! tab-separated cells as equal-width columns. Scroll paints only in-view rows.

use super::font;
use super::maps;
use super::movie::Clip;
use crate::canvas::Canvas;
use crate::library::Library;
use std::collections::HashMap;

/// Trailer / intro BIK basenames resolved from the player Library.
pub const TRAILER: &str = "renegade.bik";
pub const INTRO: &str = "a00_f00e.bik";
/// RA2 classic credits text.
pub const CREDITS_RA2: &str = "credits.txt";
/// Yuri's Revenge credits text.
pub const CREDITS_YURI: &str = "creditsmd.txt";

const CREDITS_COLOR: [u8; 4] = super::YELLOW;
const CREDITS_SIZE: u32 = 18;
const CREDITS_LINE_H: i32 = 22;
/// Scroll speed in logical pixels per second (upward).
const CREDITS_PX_PER_SEC: i32 = 28;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slot {
    Trailer,
    Intro,
    Credits,
}

impl Slot {
    pub fn label(self) -> &'static str {
        match self {
            Self::Trailer => "預告片",
            Self::Intro => "片頭動畫",
            Self::Credits => "滾動名單",
        }
    }

    pub fn rail_row(self) -> usize {
        match self {
            Self::Trailer => 0,
            Self::Intro => 1,
            Self::Credits => 2,
        }
    }

    fn from_row(row: usize) -> Option<Self> {
        match row {
            0 => Some(Self::Trailer),
            1 => Some(Self::Intro),
            2 => Some(Self::Credits),
            _ => None,
        }
    }

    fn clip_name(self) -> Option<&'static str> {
        match self {
            Self::Trailer => Some(TRAILER),
            Self::Intro => Some(INTRO),
            Self::Credits => None,
        }
    }
}

/// Credits file for the open profile (`ra2` → credits.txt, else creditsmd.txt).
pub fn credits_name(profile: &str) -> &'static str {
    if profile.eq_ignore_ascii_case("ra2") {
        CREDITS_RA2
    } else {
        CREDITS_YURI
    }
}

/// Decode local credits: UTF-8 when valid, otherwise Western (byte→Latin-1).
/// Normalizes `\r\n` / `\r` to `\n`.
pub fn decode_credits_text(bytes: &[u8]) -> String {
    let raw = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    };
    raw.replace("\r\n", "\n").replace('\r', "\n")
}

/// Expand `{LABEL}` tokens via a CSF map (keys already lowercased by [`maps::load_csf`]).
/// Unknown labels become empty. Unclosed `{` is left as literal text.
pub fn expand_credits_labels(line: &str, csf: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        let Some(end) = rest.find('}') else {
            out.push('{');
            break;
        };
        let key = &rest[..end];
        if let Some(val) = csf.get(&key.to_ascii_lowercase()) {
            out.push_str(val);
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// One credits row: either a single centered run or equal-width tab columns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreditRow {
    pub cells: Vec<String>,
}

impl CreditRow {
    fn from_expanded(expanded: &str) -> Self {
        if expanded.contains('\t') {
            Self {
                cells: expanded.split('\t').map(|s| s.to_string()).collect(),
            }
        } else {
            Self {
                cells: vec![expanded.to_string()],
            }
        }
    }

    fn is_blank(&self) -> bool {
        self.cells.iter().all(|c| c.is_empty())
    }
}

/// Parse decoded credits text into rows with CSF `{LABEL}` and tab columns.
pub fn parse_credits_rows(text: &str, csf: &HashMap<String, String>) -> Vec<CreditRow> {
    text.split('\n')
        .map(|line| CreditRow::from_expanded(&expand_credits_labels(line, csf)))
        .collect()
}

enum Present {
    Clip(Clip),
    Credits(CreditsRoll),
}

struct CreditsRoll {
    lines: Vec<CreditRow>,
    /// Scroll pixels accumulated before the current running segment.
    base_px: i32,
    /// `ui_now_ms` at start / last resume.
    origin_ms: u128,
    paused: bool,
}

impl CreditsRoll {
    fn scroll_px(&self, now_ms: u128) -> i32 {
        if self.paused {
            return self.base_px;
        }
        let dt = now_ms.saturating_sub(self.origin_ms);
        let delta = ((dt as i64) * i64::from(CREDITS_PX_PER_SEC) / 1000) as i32;
        self.base_px.saturating_add(delta)
    }

    fn toggle_pause(&mut self, now_ms: u128) {
        if self.paused {
            self.origin_ms = now_ms;
            self.paused = false;
        } else {
            self.base_px = self.scroll_px(now_ms);
            self.paused = true;
        }
    }

    /// Paint and advance. Returns `false` when the last line has left the top.
    fn draw(&mut self, c: &mut Canvas, now_ms: u128) -> bool {
        let scroll = self.scroll_px(now_ms);
        let ch = c.h as i32;
        let cw = c.w as i32;
        let content_h = (self.lines.len() as i32).saturating_mul(CREDITS_LINE_H);
        // Start just below the bottom; finish once the last line clears the top.
        if scroll >= content_h.saturating_add(ch) {
            return false;
        }
        let margin = 80i32;
        let text_w = (cw - margin).max(1);
        let x0 = margin / 2;
        let n = self.lines.len();
        if n == 0 {
            return true;
        }
        // Only walk rows that can intersect the viewport.
        let first = if scroll > ch {
            ((scroll - ch) / CREDITS_LINE_H) as usize
        } else {
            0
        };
        let last = ((scroll + CREDITS_LINE_H - 1) / CREDITS_LINE_H) as usize;
        let last = last.min(n.saturating_sub(1));
        let first = first.min(last);
        for i in first..=last {
            let y = ch
                .saturating_add((i as i32).saturating_mul(CREDITS_LINE_H))
                .saturating_sub(scroll);
            if y + CREDITS_LINE_H < 0 || y >= ch {
                continue;
            }
            let row = &self.lines[i];
            if row.is_blank() {
                continue;
            }
            draw_credit_row(c, row, x0, y, text_w);
        }
        true
    }
}

fn draw_credit_row(c: &mut Canvas, row: &CreditRow, x0: i32, y: i32, text_w: i32) {
    let cells = &row.cells;
    if cells.len() <= 1 {
        let line = cells.first().map(String::as_str).unwrap_or("");
        if !line.is_empty() {
            font::label(c, line, x0, y, text_w, CREDITS_SIZE, true, CREDITS_COLOR);
        }
        return;
    }
    let n = cells.len() as i32;
    let col_w = (text_w / n).max(1);
    for (i, cell) in cells.iter().enumerate() {
        if cell.is_empty() {
            continue;
        }
        let cx = x0.saturating_add((i as i32).saturating_mul(col_w));
        font::label(c, cell, cx, y, col_w, CREDITS_SIZE, true, CREDITS_COLOR);
    }
}

/// Right-rail media list plus an optional presentation (clip or credits).
pub struct Gallery {
    profile: String,
    credits_file: &'static str,
    trailer: bool,
    intro: bool,
    credits: bool,
    present: Option<Present>,
}

impl Gallery {
    /// Probe presence only; does not open clips or read credits bodies.
    pub fn new(lib: &Library, profile: &str) -> Self {
        let mut g = Self {
            profile: profile.to_string(),
            credits_file: credits_name(profile),
            trailer: false,
            intro: false,
            credits: false,
            present: None,
        };
        g.refresh(lib);
        g
    }

    #[cfg(test)]
    pub fn credits_file(&self) -> &'static str {
        self.credits_file
    }

    /// Re-read which assets the Library can resolve.
    pub fn refresh(&mut self, lib: &Library) {
        self.trailer = lib.has(TRAILER);
        self.intro = lib.has(INTRO);
        self.credits = lib.has(self.credits_file);
    }

    pub fn available(&self, slot: Slot) -> bool {
        match slot {
            Slot::Trailer => self.trailer,
            Slot::Intro => self.intro,
            Slot::Credits => self.credits,
        }
    }

    /// True while a clip or credits session is held.
    pub fn playing(&self) -> bool {
        self.present.is_some()
    }

    #[cfg(test)]
    pub fn paused(&self) -> bool {
        matches!(&self.present, Some(Present::Credits(r)) if r.paused)
    }

    /// Rail rows: three media slots + back. Disabled when missing.
    pub fn rail_rows(&self) -> Vec<(usize, &'static str, bool)> {
        vec![
            (
                Slot::Trailer.rail_row(),
                Slot::Trailer.label(),
                self.trailer,
            ),
            (Slot::Intro.rail_row(), Slot::Intro.label(), self.intro),
            (
                Slot::Credits.rail_row(),
                Slot::Credits.label(),
                self.credits,
            ),
            (8, "上一頁", true),
        ]
    }

    /// Start trailer / intro / credits. Returns `false` when missing or open fails.
    pub fn play(&mut self, lib: &Library, slot: Slot, now_ms: u128) -> bool {
        if !self.available(slot) {
            return false;
        }
        self.abort();
        match slot {
            Slot::Trailer | Slot::Intro => {
                let name = slot.clip_name().expect("clip slot");
                match Clip::open(lib, name) {
                    Ok(clip) => {
                        self.present = Some(Present::Clip(clip));
                        true
                    }
                    Err(_) => false,
                }
            }
            Slot::Credits => match load_credits_rows(lib, &self.profile, self.credits_file) {
                Ok(lines) => {
                    self.present = Some(Present::Credits(CreditsRoll {
                        lines,
                        base_px: 0,
                        origin_ms: now_ms,
                        paused: false,
                    }));
                    true
                }
                Err(_) => false,
            },
        }
    }

    /// Activate a gallery rail row. Row 8 is back (caller navigates).
    pub fn activate(&mut self, lib: &Library, row: usize, now_ms: u128) -> Option<bool> {
        let Some(slot) = Slot::from_row(row) else {
            return None;
        };
        Some(self.play(lib, slot, now_ms))
    }

    /// Space toggles credits pause; no-op for clips / idle.
    pub fn toggle_pause(&mut self, now_ms: u128) {
        if let Some(Present::Credits(roll)) = self.present.as_mut() {
            roll.toggle_pause(now_ms);
        }
    }

    /// Stop presentation and reclaim resources (Drop path).
    pub fn abort(&mut self) {
        self.present = None;
    }

    /// Draw the active presentation. `now_ms` drives credits scroll (menu UI clock).
    /// Returns `true` while still presenting; clears and returns `false` when done.
    pub fn draw(&mut self, c: &mut Canvas, now_ms: u128) -> bool {
        match self.present.as_mut() {
            Some(Present::Clip(clip)) => {
                if clip.draw(c, now_ms) {
                    return true;
                }
                self.present = None;
                false
            }
            Some(Present::Credits(roll)) => {
                if roll.draw(c, now_ms) {
                    return true;
                }
                self.present = None;
                false
            }
            None => false,
        }
    }
}

impl Drop for Gallery {
    fn drop(&mut self) {
        self.abort();
    }
}

fn load_credits_rows(lib: &Library, profile: &str, name: &str) -> Result<Vec<CreditRow>, String> {
    if !lib.has(name) {
        return Err(format!("gallery credits: missing {name}"));
    }
    let bytes = lib.read(name)?;
    let text = decode_credits_text(&bytes);
    let csf = maps::load_csf(lib, profile);
    Ok(parse_credits_rows(&text, &csf))
}

#[cfg(test)]
mod tests {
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
        let rows = g.rail_rows();
        assert_eq!(rows.len(), 4);
        assert!(!rows[0].2 && !rows[1].2 && !rows[2].2);
        assert!(rows[3].2);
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
        assert!(g.draw(&mut c, 3_000));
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
        assert!(g.draw(&mut c, 500));
        assert!(g.playing());
        // Far future → natural end.
        assert!(!g.draw(&mut c, 200_000));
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
        assert!(g.draw(&mut c, 0));
        g.toggle_pause(100);
        assert!(g.paused());
        // While paused, more time does not finish the roll.
        assert!(g.draw(&mut c, 50_000));
        g.toggle_pause(50_000);
        assert!(!g.paused());

        g.abort();
        assert!(!g.playing());
        // Re-open after abort.
        assert!(g.play(&lib, Slot::Credits, 0));
        assert!(g.playing());
        // Far enough in the future → natural end, session cleared.
        let end_ms = 120_000u128;
        assert!(!g.draw(&mut c, end_ms));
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
}
