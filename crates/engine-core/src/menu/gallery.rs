//! Local media gallery: trailer / intro clips via [`super::movie::Clip`], plus
//! profile credits text that scrolls on a black field.
//!
//! Availability and playback resolve the same movie regions.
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
    Clip(Box<Clip>),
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
        for (i, row) in self.lines.iter().enumerate().take(last + 1).skip(first) {
            let y = ch
                .saturating_add((i as i32).saturating_mul(CREDITS_LINE_H))
                .saturating_sub(scroll);
            if y + CREDITS_LINE_H < 0 || y >= ch {
                continue;
            }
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
        self.trailer = lib.movie_region(TRAILER).is_ok();
        self.intro = lib.movie_region(INTRO).is_ok();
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
    pub fn rail_rows(
        &self,
        t: impl Fn(&'static str, &'static str) -> &'static str,
    ) -> Vec<(usize, &'static str, bool)> {
        vec![
            (
                Slot::Trailer.rail_row(),
                t(Slot::Trailer.label(), "Trailer"),
                self.trailer,
            ),
            (
                Slot::Intro.rail_row(),
                t(Slot::Intro.label(), "Intro"),
                self.intro,
            ),
            (
                Slot::Credits.rail_row(),
                t(Slot::Credits.label(), "Credits"),
                self.credits,
            ),
            (8, t("上一頁", "Back"), true),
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
                        self.present = Some(Present::Clip(Box::new(clip)));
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
        let slot = Slot::from_row(row)?;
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
    pub fn draw(&mut self, c: &mut Canvas, now_ms: u128, movie_zh: bool) -> bool {
        match self.present.as_mut() {
            Some(Present::Clip(clip)) => {
                if clip.draw(c, now_ms, movie_zh) {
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
mod tests;
