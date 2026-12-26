//! Map selection catalog for the 800×600 logical menu (left 632 only).
//!
//! Loads MultiMaps from profile `missions*.pkt`, CSF labels, and loose / campaign
//! paths from [`Library::maps`]. Keeps small preview images with spawn markers;
//! never retains raw map bytes or decodes the full battlefield.

use crate::canvas::{Canvas, Image};
use crate::config::{Config, default_map_for_profile};
use crate::library::Library;
use rera21_assets::ini::Ini;
use rera21_assets::map;
use rera21_assets::pal::{Pcx, parse_csf};
use std::collections::{BTreeMap, HashMap, HashSet};

type MapDialogs = HashMap<String, Vec<(String, String)>>;

const LEFT_W: i32 = 632;
const TITLE_X: i32 = 280;
const TITLE_Y: i32 = 32;
const MODE_HDR_X: i32 = 181;
const MAP_HDR_X: i32 = 407;
const HDR_Y: i32 = 98;

const MODE_X0: i32 = 114;
const MODE_X1: i32 = 312;
const MAP_X0: i32 = 336;
const MAP_X1: i32 = 534;
const LIST_Y0: i32 = 125;
const LIST_Y1: i32 = 474;
const MAP_TEXT_X1: i32 = 514;
const SCROLL_X0: i32 = 514;
const SCROLL_X1: i32 = 534;

const ROW_H: i32 = 19;
const TEXT_SIZE: u32 = 15;
const TITLE_SIZE: u32 = 18;

const LINE: [u8; 4] = [140, 190, 230, 255];
const SELECT: [u8; 4] = [180, 24, 24, 255];
const HOVER: [u8; 4] = [120, 36, 36, 255];
use super::YELLOW;
const SCROLL_BG: [u8; 4] = [40, 56, 72, 255];
const SCROLL_EDGE: [u8; 4] = [190, 190, 200, 255];
const SCROLL_RED: [u8; 4] = [200, 24, 24, 255];

/// Logical preview box (upper-right). Markers are baked at this scale.
const PREVIEW_MAX_W: usize = 146;
const PREVIEW_MAX_H: usize = 112;
/// Spawn badge diameter on the logical preview image (16..=18).
const MARKER_DIAM: i32 = 17;
const MARKER_FILL: [u8; 4] = [140, 8, 16, 255];
/// Bright gold fill for spawn digits (solid after full black outline pass).
const MARKER_GOLD: [u8; 4] = [255, 230, 48, 255];
const MARKER_OUTLINE: [u8; 4] = [40, 8, 8, 255];
const DIGIT_INK: [u8; 4] = [0, 0, 0, 255];

const MODE_LABELS: [&str; 3] = ["作戰", "自由交戰", "小隊聯盟"];
/// GameMode tags matching common MultiMaps entries (real filter strings).
const MODE_TAGS: [&str; 3] = ["standard", "meatgrind", "unholyalliance"];

const SCROLL_UP_NAMES: &[&str] = &["uparrowr.pcx"];
const SCROLL_DOWN_NAMES: &[&str] = &["dnarrowr.pcx"];
const SCROLL_GRIP_NAMES: &[&str] = &["sbgrip.pcx", "sbgripr.pcx", "sbgrip01.pcx"];

/// One catalog row: logical map path, localized label, modes, seats, preview.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub label: String,
    pub modes: Vec<String>,
    pub players: usize,
    pub preview: Option<Image>,
}

/// Browse / commit map selection for skirmish or campaign.
#[derive(Debug)]
pub struct Catalog {
    captions: HashMap<&'static str, String>,
    pub campaign: bool,
    pub opened: bool,
    pub mode: usize,
    pub scroll: i32,
    pub selected: usize,
    pub skirmish: Vec<Entry>,
    dialogs: MapDialogs,
    pub campaigns: Vec<Entry>,
    pub filtered: Vec<usize>,
    pub candidate_name: String,
    pub candidate_label: String,
    pub candidate_players: usize,
    pub candidate_preview: Option<Image>,
    pub committed_name: String,
    pub committed_label: String,
    pub committed_players: usize,
    pub committed_preview: Option<Image>,
    /// Last committed game-mode index (nameplate / cancel rollback).
    committed_mode: usize,
    scroll_up: Image,
    scroll_down: Image,
    scroll_grip: Image,
}

impl Catalog {
    /// Build skirmish + campaign lists from MIX / loose assets; seed from `cfg`.
    pub fn new(lib: &Library, cfg: &Config) -> Self {
        let profile = cfg.profile.as_str();
        let mut csf = load_csf(lib, profile);
        let mut dialogs = MapDialogs::new();
        let campaigns = collect_campaign(lib, profile, &csf);
        let mut skirmish = collect_skirmish(lib, profile, &csf, &mut dialogs);
        let campaign_names: HashSet<_> = campaigns
            .iter()
            .map(|entry| basename_key(&entry.name))
            .collect();
        skirmish.retain(|entry| !campaign_names.contains(&basename_key(&entry.name)));
        let (scroll_up, scroll_down, scroll_grip) = load_scroll_chrome(lib);

        let captions = [
            "gui:loadingex",
            "gui:campaignmenu",
            "gui:difficulty",
            "txt_easy",
            "txt_normal",
            "txt_hard",
            "stt:campaignanimallied",
            "stt:campaignanimtutorial",
            "stt:campaignanimsoviet",
            "stt:alliedcampaignicon",
            "stt:sovietcampaignicon",
            "stt:campaignsliderdifficulty",
            "gui:audiooptions",
            "gui:loadmissionmenu",
            "gui:musicvolume",
            "gui:soundvolume",
            "gui:voicevolume",
            "gui:loadsavedgame",
            "gui:load",
            "gui:back",
            "gui:optionsmenu",
            "stt:mainoptslidermusic",
            "stt:mainoptslidersound",
            "stt:mainoptslidervoice",
            "stt:loadlist",
            "stt:singlebuttonloadsavedgame",
            "stt:loadbuttonload",
            "stt:loadbuttonback",
        ]
        .into_iter()
        .filter_map(|k| csf.remove(k).map(|text| (k, text)))
        .collect();

        // Always seed the skirmish directory + committed pick first. A campaign
        // launch cfg must not poison the skirmish lobby after returning to menu.
        let mut cat = Self {
            captions,
            campaign: false,
            opened: false,
            mode: 0,
            scroll: 0,
            selected: 0,
            skirmish,
            dialogs,
            campaigns,
            filtered: Vec::new(),
            candidate_name: String::new(),
            candidate_label: String::new(),
            candidate_players: 0,
            candidate_preview: None,
            committed_name: String::new(),
            committed_label: String::new(),
            committed_players: 0,
            committed_preview: None,
            committed_mode: 0,
            scroll_up,
            scroll_down,
            scroll_grip,
        };
        cat.rebuild_filter();
        if cfg.campaign {
            // Mission maps stay on cfg; skirmish lobby seeds the profile default.
            cat.apply_name(default_map_for_profile(profile), true);
        } else if !cfg.map.is_empty() {
            cat.apply_name(&cfg.map, true);
        } else {
            cat.apply_name(default_map_for_profile(profile), true);
        }
        cat.opened = false;
        cat
    }

    pub(super) fn caption<'a>(&'a self, key: &str, fallback: &'a str) -> &'a str {
        self.captions
            .get(key)
            .map(String::as_str)
            .unwrap_or(fallback)
    }

    pub(super) fn committed_dialog(&self) -> &[(String, String)] {
        self.dialogs
            .get(&self.committed_name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Leave campaign browse without touching the skirmish committed pick.
    pub(super) fn leave_campaign_browse(&mut self) {
        self.campaign = false;
        self.opened = false;
        self.clear_candidate();
    }

    /// Enter browse mode. Re-open restores the already-committed skirmish pick / mode.
    /// Preview-only: does not rewrite `committed_*` (cancel keeps skirmish pick).
    pub fn open(&mut self, cfg: &Config, campaign: bool) {
        self.campaign = campaign;
        self.opened = true;
        self.scroll = 0;
        if campaign {
            // Campaign UI does not rewrite skirmish mode / committed slots.
            self.mode = 0;
            self.rebuild_filter();
            let want = if cfg.campaign && !cfg.map.is_empty() {
                cfg.map.clone()
            } else {
                String::new()
            };
            self.apply_name(&want, false);
        } else {
            self.mode = self.committed_mode.min(MODE_LABELS.len().saturating_sub(1));
            self.rebuild_filter();
            // Prefer the skirmish committed path; never re-apply a campaign cfg.map.
            let want = if !self.committed_name.is_empty() {
                self.committed_name.clone()
            } else if !cfg.campaign {
                cfg.map.clone()
            } else {
                String::new()
            };
            self.apply_name(&want, false);
        }
    }

    /// Paint titles, mode list, map list, and scrollbar into the left 632.
    pub fn draw(&mut self, c: &mut Canvas, hover: (i32, i32)) {
        if !self.opened {
            return;
        }
        super::font::label(
            c,
            "選擇地圖",
            TITLE_X,
            TITLE_Y,
            200,
            TITLE_SIZE,
            false,
            YELLOW,
        );
        super::font::label(
            c,
            "遊戲類型",
            MODE_HDR_X,
            HDR_Y,
            120,
            TEXT_SIZE,
            false,
            YELLOW,
        );
        super::font::label(
            c,
            "遊戲地圖",
            MAP_HDR_X,
            HDR_Y,
            120,
            TEXT_SIZE,
            false,
            YELLOW,
        );

        c.outline(MODE_X0, LIST_Y0, MODE_X1 - MODE_X0, LIST_Y1 - LIST_Y0, LINE);
        c.outline(MAP_X0, LIST_Y0, MAP_X1 - MAP_X0, LIST_Y1 - LIST_Y0, LINE);

        let hover_mode = hit_mode(hover.0, hover.1);
        for (i, label) in MODE_LABELS.iter().enumerate() {
            let y = LIST_Y0 + i as i32 * ROW_H;
            if i == self.mode {
                c.rect(MODE_X0 + 1, y, MODE_X1 - MODE_X0 - 2, ROW_H, SELECT);
            } else if hover_mode == Some(i) {
                c.rect(MODE_X0 + 1, y, MODE_X1 - MODE_X0 - 2, ROW_H, HOVER);
            }
            super::font::label(
                c,
                label,
                MODE_X0 + 6,
                y + 2,
                MODE_X1 - MODE_X0 - 12,
                TEXT_SIZE,
                false,
                YELLOW,
            );
        }

        let visible = visible_rows();
        let hover_map = hit_map_row(hover.0, hover.1, self.scroll, self.filtered.len());
        let start = self.scroll.max(0) as usize;
        for row in 0..visible {
            let idx = start + row;
            if idx >= self.filtered.len() {
                break;
            }
            let y = LIST_Y0 + row as i32 * ROW_H;
            if idx == self.selected {
                c.rect(MAP_X0 + 1, y, MAP_TEXT_X1 - MAP_X0 - 1, ROW_H, SELECT);
            } else if hover_map == Some(idx) {
                c.rect(MAP_X0 + 1, y, MAP_TEXT_X1 - MAP_X0 - 1, ROW_H, HOVER);
            }
            let entry = self.entry_at(idx);
            let text = entry.map(|e| e.label.as_str()).unwrap_or("");
            super::font::label(
                c,
                text,
                MAP_X0 + 6,
                y + 2,
                MAP_TEXT_X1 - MAP_X0 - 12,
                TEXT_SIZE,
                false,
                YELLOW,
            );
        }

        self.draw_scroll(c);
    }

    /// Click mode / map / scrollbar in logical 800 coords (ignore x ≥ 632).
    pub fn click(&mut self, x: i32, y: i32) {
        if !self.opened || !(0..LEFT_W).contains(&x) {
            return;
        }
        if let Some(mode) = hit_mode(x, y) {
            if mode != self.mode {
                self.mode = mode;
                self.scroll = 0;
                let keep = self.candidate_name.clone();
                self.rebuild_filter();
                if !self.apply_name(&keep, false) {
                    self.select_index(0);
                }
            }
            return;
        }
        if (SCROLL_X0..SCROLL_X1).contains(&x) && (LIST_Y0..LIST_Y1).contains(&y) {
            self.click_scroll(y);
            return;
        }
        if let Some(idx) = hit_map_row(x, y, self.scroll, self.filtered.len()) {
            self.select_index(idx);
        }
    }

    /// Positive `delta` moves the list downward (higher indices).
    pub fn scroll(&mut self, delta: i32) {
        if !self.opened || delta == 0 {
            return;
        }
        let max = self.max_scroll();
        self.scroll = (self.scroll + delta).clamp(0, max);
    }

    /// Apply the browsing candidate to `cfg`. Returns false when nothing to commit.
    ///
    /// Skirmish commits update the skirmish `committed_*` slots and normalize
    /// `cfg.setup` for the new seat count. Campaign commits only set `cfg.map` /
    /// `cfg.campaign` so the skirmish lobby pick stays intact.
    pub fn commit(&mut self, cfg: &mut Config) -> bool {
        if self.candidate_name.is_empty() {
            return false;
        }
        cfg.map = self.candidate_name.clone();
        cfg.campaign = self.campaign;
        if self.campaign {
            return true;
        }
        self.committed_name = self.candidate_name.clone();
        self.committed_label = self.candidate_label.clone();
        self.committed_players = self.candidate_players;
        self.committed_preview = self.candidate_preview.clone();
        self.committed_mode = self.mode.min(MODE_LABELS.len().saturating_sub(1));
        normalize_setup(cfg, self.committed_players);
        true
    }

    /// Chinese name of the last applied game mode (default 作戰).
    /// Cancel does not change this; commit updates it from the browsing selection.
    pub(super) fn selected_mode_label(&self) -> &str {
        MODE_LABELS
            .get(self.committed_mode)
            .copied()
            .unwrap_or("作戰")
    }

    /// `browsing == true` → candidate path; `false` → last committed path.
    pub fn name(&self, browsing: bool) -> &str {
        if browsing {
            self.candidate_name.as_str()
        } else {
            self.committed_name.as_str()
        }
    }

    /// Localized label for candidate (`true`) or committed (`false`) map.
    /// Paths stay on [`Self::name`].
    pub fn display_label(&self, browsing: bool) -> &str {
        if browsing {
            self.candidate_label.as_str()
        } else {
            self.committed_label.as_str()
        }
    }

    /// Seat count for candidate (`true`) or committed (`false`) map.
    pub fn players(&self, browsing: bool) -> usize {
        if browsing {
            self.candidate_players
        } else {
            self.committed_players
        }
    }

    /// Preview image for skin scaling; spawn markers are already baked in.
    pub fn preview(&self, browsing: bool) -> Option<&Image> {
        if browsing {
            self.candidate_preview.as_ref()
        } else {
            self.committed_preview.as_ref()
        }
    }

    fn draw_scroll(&self, c: &mut Canvas) {
        let track_h = LIST_Y1 - LIST_Y0;
        let sw = SCROLL_X1 - SCROLL_X0;
        c.rect(SCROLL_X0, LIST_Y0, sw, track_h, SCROLL_BG);
        c.outline(SCROLL_X0, LIST_Y0, sw, track_h, LINE);
        let total = self.filtered.len();
        let visible = visible_rows();
        if total <= visible {
            return;
        }
        let ah = self.arrow_h();
        blit_in_slot(c, &self.scroll_up, SCROLL_X0, LIST_Y0, sw, ah);
        blit_in_slot(c, &self.scroll_down, SCROLL_X0, LIST_Y1 - ah, sw, ah);

        let inner_y0 = LIST_Y0 + ah;
        let inner_h = (track_h - 2 * ah).max(1);
        let max = self.max_scroll().max(1);
        let grip_h = self.scroll_grip.h.max(1) as i32;
        let thumb_h = ((inner_h as usize * visible) / total)
            .max(grip_h as usize)
            .max(10) as i32;
        let thumb_h = thumb_h.min(inner_h);
        let travel = (inner_h - thumb_h).max(1);
        let thumb_y = inner_y0 + self.scroll * travel / max;
        blit_in_slot(c, &self.scroll_grip, SCROLL_X0, thumb_y, sw, thumb_h);
    }

    fn click_scroll(&mut self, y: i32) {
        let max = self.max_scroll();
        if max <= 0 {
            self.scroll = 0;
            return;
        }
        let ah = self.arrow_h();
        if y < LIST_Y0 + ah {
            self.scroll = (self.scroll - 1).clamp(0, max);
            return;
        }
        if y >= LIST_Y1 - ah {
            self.scroll = (self.scroll + 1).clamp(0, max);
            return;
        }
        let inner_h = (LIST_Y1 - LIST_Y0 - 2 * ah).max(1);
        let rel = (y - LIST_Y0 - ah).clamp(0, inner_h - 1);
        self.scroll = rel * max / (inner_h - 1).max(1);
    }

    fn arrow_h(&self) -> i32 {
        let track_h = LIST_Y1 - LIST_Y0;
        let h = self.scroll_up.h.max(self.scroll_down.h).clamp(1, 16) as i32;
        h.min(track_h / 4).max(10)
    }

    fn max_scroll(&self) -> i32 {
        let visible = visible_rows() as i32;
        let n = self.filtered.len() as i32;
        (n - visible).max(0)
    }

    fn rebuild_filter(&mut self) {
        self.filtered.clear();
        let tag = MODE_TAGS.get(self.mode).copied().unwrap_or("standard");
        let source = if self.campaign {
            &self.campaigns
        } else {
            &self.skirmish
        };
        for (i, entry) in source.iter().enumerate() {
            if self.campaign || mode_matches(&entry.modes, tag) {
                self.filtered.push(i);
            }
        }
        if self.selected >= self.filtered.len() {
            self.selected = 0;
        }
        let max = self.max_scroll();
        if self.scroll > max {
            self.scroll = max;
        }
    }

    fn entry_at(&self, filtered_idx: usize) -> Option<&Entry> {
        let src_idx = *self.filtered.get(filtered_idx)?;
        let source = if self.campaign {
            &self.campaigns
        } else {
            &self.skirmish
        };
        source.get(src_idx)
    }

    pub(super) fn select_index(&mut self, filtered_idx: usize) {
        if filtered_idx >= self.filtered.len() {
            self.clear_candidate();
            return;
        }
        self.selected = filtered_idx;
        self.ensure_selected_visible();
        let Some((name, label, players, preview)) = self.entry_at(filtered_idx).map(|entry| {
            (
                entry.name.clone(),
                entry.label.clone(),
                entry.players,
                entry.preview.clone(),
            )
        }) else {
            self.clear_candidate();
            return;
        };
        self.candidate_name = name;
        self.candidate_label = label;
        self.candidate_players = players;
        self.candidate_preview = preview;
    }

    fn ensure_selected_visible(&mut self) {
        let visible = visible_rows();
        let sel = self.selected as i32;
        if sel < self.scroll {
            self.scroll = sel;
        } else if sel >= self.scroll + visible as i32 {
            self.scroll = sel - visible as i32 + 1;
        }
        let max = self.max_scroll();
        self.scroll = self.scroll.clamp(0, max);
    }

    pub(super) fn apply_name(&mut self, name: &str, commit: bool) -> bool {
        let key = basename_key(name);
        if key.is_empty() && self.filtered.is_empty() {
            self.clear_candidate();
            if commit {
                self.committed_name.clear();
                self.committed_label.clear();
                self.committed_players = 0;
                self.committed_preview = None;
            }
            return false;
        }
        let requested = name.replace('\\', "/");
        for (fi, &si) in self.filtered.iter().enumerate() {
            let source = if self.campaign {
                &self.campaigns
            } else {
                &self.skirmish
            };
            let Some(entry) = source.get(si) else {
                continue;
            };
            if entry.name.eq_ignore_ascii_case(&requested)
                || (!requested.contains('/') && basename_key(&entry.name) == key)
            {
                self.select_index(fi);
                if commit {
                    self.committed_name = self.candidate_name.clone();
                    self.committed_label = self.candidate_label.clone();
                    self.committed_players = self.candidate_players;
                    self.committed_preview = self.candidate_preview.clone();
                }
                return true;
            }
        }
        // Explicit / already-selected / mission paths must not be silently swapped.
        if !key.is_empty() {
            self.selected = 0;
            self.candidate_name = name.to_string();
            self.candidate_label = basename_display(name);
            self.candidate_players = 0;
            self.candidate_preview = None;
            if commit {
                self.committed_name = self.candidate_name.clone();
                self.committed_label = self.candidate_label.clone();
                self.committed_players = self.candidate_players;
                self.committed_preview = None;
            }
            return false;
        }
        if !self.filtered.is_empty() {
            self.select_index(0);
            if commit {
                self.committed_name = self.candidate_name.clone();
                self.committed_label = self.candidate_label.clone();
                self.committed_players = self.candidate_players;
                self.committed_preview = self.candidate_preview.clone();
            }
            return !self.candidate_name.is_empty();
        }
        self.clear_candidate();
        false
    }

    fn clear_candidate(&mut self) {
        self.selected = 0;
        self.candidate_name.clear();
        self.candidate_label.clear();
        self.candidate_players = 0;
        self.candidate_preview = None;
    }
}

fn visible_rows() -> usize {
    ((LIST_Y1 - LIST_Y0) / ROW_H).max(1) as usize
}

fn hit_mode(x: i32, y: i32) -> Option<usize> {
    if !(MODE_X0..MODE_X1).contains(&x) || !(LIST_Y0..LIST_Y1).contains(&y) {
        return None;
    }
    let row = ((y - LIST_Y0) / ROW_H) as usize;
    if row < MODE_LABELS.len() {
        Some(row)
    } else {
        None
    }
}

fn hit_map_row(x: i32, y: i32, scroll: i32, len: usize) -> Option<usize> {
    if !(MAP_X0..MAP_TEXT_X1).contains(&x) || !(LIST_Y0..LIST_Y1).contains(&y) {
        return None;
    }
    let row = ((y - LIST_Y0) / ROW_H) as usize;
    let idx = scroll.max(0) as usize + row;
    if idx < len { Some(idx) } else { None }
}

fn mode_matches(modes: &[String], tag: &str) -> bool {
    // Loose / unknown maps (no GameMode) appear under every UI mode.
    if modes.is_empty() {
        return true;
    }
    modes.iter().any(|m| m.eq_ignore_ascii_case(tag))
}

fn promote_default_map(order: &mut [String], profile: &str) {
    let prefer = basename_key(default_map_for_profile(profile));
    if let Some(pos) = order.iter().position(|n| basename_key(n) == prefer) {
        order[..=pos].rotate_right(1);
    }
}

fn catalog_entries(pkt: &Ini) -> impl Iterator<Item = (u32, &str)> {
    pkt.section("MultiMaps")
        .unwrap_or_default()
        .iter()
        .filter_map(|(index, value)| {
            let n = index.parse().ok()?;
            let stem = value.trim();
            is_valid_multimap_stem(stem).then_some((n, stem))
        })
}

fn skirmish_modes(pkt: &Ini, stem: &str, path: &str) -> Option<Vec<String>> {
    let modes = parse_modes(pkt.get(stem, "GameMode").unwrap_or(""));
    (!is_coop_only_modes(&modes) && !is_coop_map(path)).then_some(modes)
}

fn collect_skirmish(
    lib: &Library,
    profile: &str,
    csf: &HashMap<String, String>,
    dialogs: &mut MapDialogs,
) -> Vec<Entry> {
    let exts = map_exts(profile);
    let mut order: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut meta: HashMap<String, (String, Vec<String>, usize)> = HashMap::new();

    if let Some(pkt) = read_missions(lib, profile) {
        let mut keys: Vec<_> = catalog_entries(&pkt).collect();
        keys.sort_by_key(|(n, _)| *n);
        for (_, stem) in keys {
            let Some(path) = resolve_stem(lib, stem, exts) else {
                continue;
            };
            let key = basename_key(&path);
            if seen.contains(&key) {
                continue;
            }
            let Some(modes) = skirmish_modes(&pkt, stem, &path) else {
                continue;
            };
            let label = catalog_title(&pkt, stem, &path, csf);
            let players = pkt
                .get(stem, "MaxPlayers")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0)
                .min(8);
            seen.insert(key.clone());
            order.push(path.clone());
            meta.insert(path, (label, modes, players));
        }
    }

    for name in lib.maps() {
        let key = basename_key(&name);
        if seen.contains(&key) {
            continue;
        }
        if is_coop_map(&name) || is_campaign_path(&name, profile) {
            continue;
        }
        if !lib.has(&name) {
            continue;
        }
        seen.insert(key);
        order.push(name.clone());
        meta.insert(name.clone(), (String::new(), Vec::new(), 0));
    }

    promote_default_map(&mut order, profile);

    order
        .into_iter()
        .filter_map(|name| {
            let (label, modes, mut players) = meta.remove(&name)?;
            let (preview, seats, embedded) = load_preview(lib, &name, Some(&mut *dialogs));
            let label = if label.is_empty() {
                loose_title(&name, embedded.as_deref(), csf)
            } else {
                label
            };
            if seats > 0 {
                players = seats;
            }
            Some(Entry {
                name,
                label,
                modes,
                players,
                preview,
            })
        })
        .collect()
}

fn collect_campaign(lib: &Library, profile: &str, csf: &HashMap<String, String>) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mission = super::campaign_catalog::mission_ini(lib, profile);
    let battle = super::campaign_catalog::battle_ini(lib, profile);
    let registrations = super::campaign_catalog::scenarios(&battle);
    // Resolve registered paths before loose names can claim their display slot.
    let candidates = registrations.iter().cloned().chain(
        lib.maps()
            .into_iter()
            .filter(|name| !registrations.contains(name)),
    );
    for name in candidates {
        let key = basename_key(&name);
        let exact = registrations.contains(&name);
        let registered = exact || registrations.contains(&key);
        if !registered && !is_campaign_path(&name, profile) {
            continue;
        }
        if is_coop_map(&name) {
            continue;
        }
        let section = super::campaign_catalog::mission_section(&mission, &name);
        if !registered
            && mission.section(section).is_none()
            && !name.to_ascii_lowercase().contains("campaign/")
            && (profile == "yuri") != is_yuri_exclusive_campaign(&name)
        {
            continue;
        }
        if !lib.has(&name) || (!seen.insert(key) && !exact) {
            continue;
        }
        let label = mission
            .get(section, "UIName")
            .and_then(|k| csf.get(&k.to_ascii_lowercase()))
            .cloned()
            .unwrap_or_else(|| campaign_label(&name, profile, csf));
        let (preview, players) = (None, 1);
        out.push(Entry {
            name,
            label,
            modes: Vec::new(),
            players,
            preview,
        });
    }
    out.sort_by_key(|a| campaign_ord(&a.name));
    out
}

pub(super) fn load_preview(
    lib: &Library,
    name: &str,
    dialogs: Option<&mut MapDialogs>,
) -> (Option<Image>, usize, Option<String>) {
    let Ok(bytes) = lib.read(name) else {
        return (None, 0, None);
    };
    if let Some(dialogs) = dialogs
        && let Some(rows) = super::setup::map_dialog(&bytes)
    {
        dialogs.insert(name.to_owned(), rows);
    }
    let Ok((p, title)) = map::preview_with_name(&bytes) else {
        return (None, 0, None);
    };
    let seats = consecutive_starts(&p.waypoints);
    let img = preview_to_image(&p);
    (img, seats, title)
}

fn preview_to_image(p: &map::Preview) -> Option<Image> {
    if p.width == 0 || p.height == 0 || p.rgb.len() < p.width * p.height * 3 {
        return None;
    }
    let (dst_w, dst_h) = fit_preview_size(p.width, p.height);
    let mut pixels = vec![0u8; dst_w * dst_h * 4];
    for y in 0..dst_h {
        let sy = y * p.height / dst_h;
        for x in 0..dst_w {
            let sx = x * p.width / dst_w;
            let si = (sy * p.width + sx) * 3;
            let di = (y * dst_w + x) * 4;
            pixels[di] = p.rgb[si];
            pixels[di + 1] = p.rgb[si + 1];
            pixels[di + 2] = p.rgb[si + 2];
            pixels[di + 3] = 255;
        }
    }
    let starts = consecutive_start_map(&p.waypoints);
    blit_spawn_markers(
        &mut pixels,
        dst_w,
        dst_h,
        p.width,
        p.height,
        p.map_width,
        p.map_height,
        p.local,
        &starts,
    );
    Some(Image::new(dst_w, dst_h, pixels))
}

/// Fit into 146×112; upscale when the source is smaller, downscale when larger.
fn fit_preview_size(src_w: usize, src_h: usize) -> (usize, usize) {
    if src_w == 0 || src_h == 0 {
        return (1, 1);
    }
    let by_w_h = (src_h * PREVIEW_MAX_W) / src_w.max(1);
    if by_w_h <= PREVIEW_MAX_H && by_w_h > 0 {
        return (PREVIEW_MAX_W, by_w_h.max(1));
    }
    let by_h_w = (src_w * PREVIEW_MAX_H) / src_h.max(1);
    (by_h_w.max(1), PREVIEW_MAX_H)
}

fn consecutive_starts(wp: &BTreeMap<u32, (i32, i32)>) -> usize {
    consecutive_start_map(wp).len()
}

fn consecutive_start_map(wp: &BTreeMap<u32, (i32, i32)>) -> BTreeMap<u32, (i32, i32)> {
    let mut out = BTreeMap::new();
    for i in 0..8u32 {
        match wp.get(&i) {
            Some(&pt) => {
                out.insert(i, pt);
            }
            None => break,
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn blit_spawn_markers(
    pixels: &mut [u8],
    dst_w: usize,
    dst_h: usize,
    preview_w: usize,
    preview_h: usize,
    map_w: usize,
    map_h: usize,
    local: [i32; 4],
    starts: &BTreeMap<u32, (i32, i32)>,
) {
    if preview_w == 0 || preview_h == 0 || map_w == 0 {
        return;
    }
    for (&idx, &(cx, cy)) in starts {
        let Some((preview_x, preview_y)) =
            waypoint_to_preview_xy(cx, cy, preview_w, preview_h, map_w, map_h, local)
        else {
            continue;
        };
        let dx = preview_x * dst_w as i32 / preview_w as i32;
        let dy = preview_y * dst_h as i32 / preview_h as i32;
        let digit = ((idx + 1) % 10) as u8;
        draw_spawn_badge(pixels, dst_w, dst_h, dx, dy, digit);
    }
}

/// Project a Waypoints cell through LocalSize / native full-preview rules.
fn waypoint_to_preview_xy(
    cx: i32,
    cy: i32,
    preview_w: usize,
    preview_h: usize,
    map_w: usize,
    map_h: usize,
    local: [i32; 4],
) -> Option<(i32, i32)> {
    if preview_w == 0 || preview_h == 0 || map_w == 0 {
        return None;
    }
    let local_x = local[0];
    let local_y = local[1];
    let local_w = local[2];
    let local_h = local[3];
    if local_w <= 0 || local_h <= 0 {
        return None;
    }
    let native_full = map_h > 0 && preview_w == 2 * map_w && preview_h == map_h;
    let origin_x = if native_full { 0 } else { local_x };
    let origin_y = if native_full { 0 } else { local_y };
    let proj_w = if native_full { map_w as i32 } else { local_w };
    let proj_h = if native_full { map_h as i32 } else { local_h };
    if proj_w <= 0 || proj_h <= 0 {
        return None;
    }
    let preview_x = ((cx - cy + map_w as i32 - 2 * origin_x) * preview_w as i32) / (2 * proj_w);
    let preview_y = ((cx + cy - map_w as i32 - 2 * origin_y) * preview_h as i32) / (2 * proj_h);
    if preview_x < 0
        || preview_y < 0
        || preview_x as usize > preview_w
        || preview_y as usize > preview_h
    {
        return None;
    }
    Some((preview_x, preview_y))
}

fn draw_spawn_badge(pixels: &mut [u8], w: usize, h: usize, cx: i32, cy: i32, digit: u8) {
    let diam = MARKER_DIAM.clamp(16, 18);
    let r = diam / 2;
    let r2 = r * r;
    for oy in -r..=r {
        for ox in -r..=r {
            let d2 = ox * ox + oy * oy;
            if d2 > r2 {
                continue;
            }
            let color = if d2 >= (r - 1) * (r - 1) {
                MARKER_OUTLINE
            } else {
                MARKER_FILL
            };
            put_px(pixels, w, h, cx + ox, cy + oy, color);
        }
    }
    draw_digit(pixels, w, h, cx, cy, digit, MARKER_GOLD);
}

fn draw_digit(pixels: &mut [u8], w: usize, h: usize, cx: i32, cy: i32, digit: u8, color: [u8; 4]) {
    let glyph = DIGITS[digit as usize % 10];
    // scale 2 → 6×10 body, close to a normal digit inside the 17px badge.
    let scale = 2i32;
    let gw = 3i32 * scale;
    let gh = 5i32 * scale;
    let x0 = cx - gw / 2;
    let y0 = cy - gh / 2;
    // Pass 1: full black outline for every body pixel (must not interleave with fill).
    for gy in 0..5 {
        for gx in 0..3 {
            let bit = glyph[gy as usize] & (1 << (2 - gx));
            if bit == 0 {
                continue;
            }
            for sy in 0..scale {
                for sx in 0..scale {
                    let px = x0 + gx * scale + sx;
                    let py = y0 + gy * scale + sy;
                    for oy in -1i32..=1 {
                        for ox in -1i32..=1 {
                            if ox == 0 && oy == 0 {
                                continue;
                            }
                            put_px(pixels, w, h, px + ox, py + oy, DIGIT_INK);
                        }
                    }
                }
            }
        }
    }
    // Pass 2: solid bright gold body (overwrites any outline that landed on body).
    for gy in 0..5 {
        for gx in 0..3 {
            let bit = glyph[gy as usize] & (1 << (2 - gx));
            if bit == 0 {
                continue;
            }
            for sy in 0..scale {
                for sx in 0..scale {
                    let px = x0 + gx * scale + sx;
                    let py = y0 + gy * scale + sy;
                    put_px(pixels, w, h, px, py, color);
                }
            }
        }
    }
}

/// Count solid glyph body pixels for a digit at the badge scale (effective gold area).
#[cfg(test)]
fn digit_body_pixel_count(digit: u8) -> usize {
    let glyph = DIGITS[digit as usize % 10];
    let scale = 2usize;
    let mut bits = 0usize;
    for row in glyph {
        bits += row.count_ones() as usize;
    }
    bits * scale * scale
}

/// Shrink / repair skirmish seats when confirming a map with fewer player slots.
///
/// - Seats beyond `players` are closed (`cpu = 0`).
/// - Starts outside `1..=players` or duplicated among active seats become random.
/// - Colors / teams that still fit the new seat count are kept; invalid ones reset.
fn normalize_setup(cfg: &mut Config, players: usize) {
    let n = players.clamp(2, 8);
    for seat in &mut cfg.setup.rows[n..8] {
        seat.cpu = 0;
    }
    let max_color = n.min(8) as u8;
    let max_team = n.min(4) as u8;
    for seat in &mut cfg.setup.rows[..n] {
        if seat.start > n as u8 {
            seat.start = 0;
        }
        if seat.color < 8 && seat.color >= max_color {
            seat.color = 8;
        }
        if seat.team > max_team {
            seat.team = 0;
        }
    }
    let mut used = [false; 9];
    for (i, seat) in cfg.setup.rows[..n].iter_mut().enumerate() {
        let active = i == 0 || seat.cpu > 0;
        if !active {
            continue;
        }
        let start = seat.start;
        if start == 0 {
            continue;
        }
        let idx = start as usize;
        if idx >= used.len() || used[idx] {
            seat.start = 0;
        } else {
            used[idx] = true;
        }
    }
}

fn put_px(pixels: &mut [u8], w: usize, h: usize, x: i32, y: i32, c: [u8; 4]) {
    if x < 0 || y < 0 {
        return;
    }
    let x = x as usize;
    let y = y as usize;
    if x >= w || y >= h {
        return;
    }
    let i = (y * w + x) * 4;
    pixels[i..i + 4].copy_from_slice(&c);
}

/// 3×5 bit glyphs for digits 0–9 (rows top→bottom, MSB = left).
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// Resolve a direct launch without loading every preview from the catalog.
pub(crate) fn battlefield_label(
    lib: &Library,
    cfg: &Config,
    csf: &HashMap<String, String>,
    embedded: Option<&str>,
) -> String {
    let pkt = read_missions(lib, &cfg.profile);
    let stem = stem_of(&cfg.map);
    if cfg.campaign {
        let desc = pkt
            .as_ref()
            .and_then(|ini| ini.get(&stem, "Description"))
            .unwrap_or("");
        return resolve_label(desc, &cfg.map, csf, true);
    }
    if let Some(pkt) = pkt.as_ref()
        && catalog_entries(pkt).any(|(_, name)| name.eq_ignore_ascii_case(&stem))
        && skirmish_modes(pkt, &stem, &cfg.map).is_some()
        && resolve_stem(lib, &stem, map_exts(&cfg.profile))
            .is_some_and(|name| basename_key(&name) == basename_key(&cfg.map))
    {
        return catalog_title(pkt, &stem, &cfg.map, csf);
    }
    loose_title(&cfg.map, embedded, csf)
}

fn display_text(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()
        && !value.contains(char::is_control)
        && !value.contains(char::REPLACEMENT_CHARACTER))
    .then_some(value)
}

fn catalog_title(pkt: &Ini, stem: &str, path: &str, csf: &HashMap<String, String>) -> String {
    if let Some(title) = pkt.get(stem, "DescriptionText").and_then(display_text) {
        return title.to_owned();
    }
    resolve_label(pkt.get(stem, "Description").unwrap_or(""), path, csf, false)
}

/// Loose maps carry a literal title. The display name is never used as a path.
fn loose_title(path: &str, embedded: Option<&str>, csf: &HashMap<String, String>) -> String {
    match embedded.and_then(display_text) {
        Some(title) => title.to_owned(),
        None => {
            let fallback = skirmish_fallback_label(path, csf);
            if fallback == basename_display(path)
                && path.rsplit_once('.').is_some_and(|(_, ext)| {
                    ext.eq_ignore_ascii_case("yrm") || ext.eq_ignore_ascii_case("mpr")
                })
            {
                return "No Name".to_owned();
            }
            fallback
        }
    }
}

fn read_missions(lib: &Library, profile: &str) -> Option<Ini> {
    let name = missions_pkt(profile);
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Ini::parse(&bytes).ok()
}

pub(crate) fn load_csf(lib: &Library, profile: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for name in csf_files(profile) {
        if !lib.has(name) {
            continue;
        }
        let Ok(bytes) = lib.read(name) else {
            continue;
        };
        let Ok(map) = parse_csf(&bytes) else {
            continue;
        };
        for (k, v) in map {
            if v.is_empty() {
                continue;
            }
            out.entry(k.to_ascii_lowercase()).or_insert(v);
        }
        if !out.is_empty() {
            break;
        }
    }
    out
}

fn resolve_label(desc: &str, path: &str, csf: &HashMap<String, String>, campaign: bool) -> String {
    let raw = desc.trim();
    if !raw.is_empty() {
        if let Some(text) = lookup_csf(csf, raw) {
            return text;
        }
        let stripped = raw.trim_start_matches('$');
        if let Some(text) = lookup_csf(csf, stripped) {
            return text;
        }
        if !stripped.to_ascii_lowercase().starts_with("name:")
            && let Some(text) = lookup_csf(csf, &format!("Name:{stripped}"))
        {
            return text;
        }
        if raw.chars().any(|c| c.is_whitespace() || !c.is_ascii())
            || !raw
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '$' | '-'))
        {
            return raw.to_string();
        }
    }
    if campaign {
        campaign_label(path, "", csf)
    } else {
        skirmish_fallback_label(path, csf)
    }
}

fn skirmish_fallback_label(path: &str, csf: &HashMap<String, String>) -> String {
    let stem = stem_of(path);
    if let Some(text) = lookup_csf(csf, &stem) {
        return text;
    }
    if let Some(text) = lookup_csf(csf, &format!("Name:{stem}")) {
        return text;
    }
    basename_display(path)
}

fn campaign_label(path: &str, profile: &str, csf: &HashMap<String, String>) -> String {
    let base = basename_display(path);
    if let Some(key) = campaign_csf_key(&base, profile)
        && let Some(text) = lookup_csf(csf, &key)
    {
        return text;
    }
    let stem = stem_of(path);
    if let Some(rest) = stem.strip_prefix("all") {
        let n: u32 = rest
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .unwrap_or(0);
        if n > 0 {
            return format!("盟军第{n}关");
        }
    }
    if let Some(rest) = stem.strip_prefix("sov") {
        let n: u32 = rest
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .unwrap_or(0);
        if n > 0 {
            return format!("苏军第{n}关");
        }
    }
    base
}

fn campaign_csf_key(base: &str, profile: &str) -> Option<String> {
    let upper = base.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or(&upper);
    let bytes = stem.as_bytes();
    if bytes.len() < 5 {
        return None;
    }
    let side = &stem[..3];
    if side != "ALL" && side != "SOV" {
        return None;
    }
    let digits: String = stem[3..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.len() < 2 {
        return None;
    }
    let code = format!("{side}{digits}");
    if profile == "yuri" {
        Some(format!("Name:{code}MD"))
    } else {
        Some(format!("Name:{code}"))
    }
}

fn lookup_csf(csf: &HashMap<String, String>, key: &str) -> Option<String> {
    csf.get(&key.to_ascii_lowercase()).cloned()
}

fn parse_modes(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn is_coop_only_modes(modes: &[String]) -> bool {
    if modes.is_empty() {
        return false;
    }
    modes.iter().all(|m| m == "cooperative" || m == "coop")
}

fn is_coop_map(name: &str) -> bool {
    let stem = stem_of(name);
    if stem.len() >= 6 {
        let b = stem.as_bytes();
        if b[0] == b'c'
            && (b'1'..=b'4').contains(&b[1])
            && b[2].is_ascii_alphabetic()
            && stem.ends_with("md")
            && stem[3..stem.len().saturating_sub(2)]
                .chars()
                .all(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    if stem.len() >= 5 && stem.as_bytes()[0] == b'c' {
        let mut chars = stem.chars().skip(1);
        let mut saw_digit = false;
        while let Some(c) = chars.next() {
            if c.is_ascii_digit() {
                saw_digit = true;
                continue;
            }
            if c == 'm' && saw_digit {
                let mut nums = false;
                while let Some(d) = chars.next() {
                    if d.is_ascii_digit() {
                        nums = true;
                        continue;
                    }
                    return nums && matches!(d, 'a' | 'b' | 'c') && chars.next().is_none();
                }
            }
            break;
        }
    }
    false
}

fn is_campaign_path(name: &str, _profile: &str) -> bool {
    let lower = name.to_ascii_lowercase().replace('\\', "/");
    if lower.contains("campaign/") {
        return true;
    }
    let stem = stem_of(&lower);
    campaign_side_number(&stem).is_some()
}

fn campaign_side_number(stem: &str) -> Option<(u8, u32)> {
    let (side, rest) = stem
        .strip_prefix("all")
        .map(|r| (0u8, r))
        .or_else(|| stem.strip_prefix("sov").map(|r| (1u8, r)))
        .or_else(|| stem.strip_prefix("trn").map(|r| (2u8, r)))?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let n = digits.parse::<u32>().ok()?;
    Some((side, n))
}

fn is_yuri_exclusive_campaign(name: &str) -> bool {
    let stem = stem_of(name);
    let rest = if let Some(r) = stem.strip_prefix("all") {
        r
    } else if let Some(r) = stem.strip_prefix("sov") {
        r
    } else if let Some(r) = stem.strip_prefix("trn") {
        r
    } else {
        return false;
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return false;
    }
    let tail = &rest[digits.len()..];
    let mut chars = tail.chars();
    matches!(
        (chars.next(), chars.as_str()),
        (Some(c), md) if c.is_ascii_alphabetic() && md.eq_ignore_ascii_case("md")
    )
}

fn campaign_ord(name: &str) -> (u8, u32, String) {
    let stem = stem_of(name);
    if let Some((side, n)) = campaign_side_number(&stem) {
        return (side, n, stem);
    }
    (2, 0, stem)
}

fn missions_pkt(profile: &str) -> &'static str {
    if profile == "ra2" {
        "missions.pkt"
    } else {
        "missionsmd.pkt"
    }
}

fn csf_files(profile: &str) -> &'static [&'static str] {
    if profile == "ra2" {
        &["ra2.csf"]
    } else {
        &["ra2md.csf", "ra2.csf"]
    }
}

fn map_exts(profile: &str) -> &'static [&'static str] {
    if profile == "ra2" {
        &["map", "mpr"]
    } else {
        &["map", "mpr", "yrm"]
    }
}

fn is_valid_multimap_stem(stem: &str) -> bool {
    if stem.is_empty() || stem.contains(['/', '\\', '.']) || stem.contains("..") {
        return false;
    }
    stem.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn resolve_stem(lib: &Library, stem: &str, exts: &[&str]) -> Option<String> {
    for ext in exts {
        let path = format!("{}.{}", stem.to_ascii_lowercase(), ext);
        if lib.has(&path) {
            return Some(path);
        }
    }
    None
}

fn stem_of(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    match base.rfind('.') {
        Some(i) => base[..i].to_string(),
        None => base,
    }
}

fn basename_key(name: &str) -> String {
    name.rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase()
}

fn basename_display(name: &str) -> String {
    name.rsplit(['/', '\\']).next().unwrap_or(name).to_string()
}

fn load_scroll_chrome(lib: &Library) -> (Image, Image, Image) {
    let up =
        load_first_pcx(lib, SCROLL_UP_NAMES, 20, 20).unwrap_or_else(|| make_scroll_arrow(true));
    let down =
        load_first_pcx(lib, SCROLL_DOWN_NAMES, 20, 20).unwrap_or_else(|| make_scroll_arrow(false));
    let grip = load_first_pcx(lib, SCROLL_GRIP_NAMES, 20, 48).unwrap_or_else(make_scroll_grip);
    (up, down, grip)
}

fn load_first_pcx(lib: &Library, names: &[&str], max_w: usize, max_h: usize) -> Option<Image> {
    for name in names {
        if let Some(img) = load_pcx(lib, name)
            && img.w > 0
            && img.h > 0
            && img.w <= max_w
            && img.h <= max_h
        {
            return Some(img);
        }
    }
    None
}

fn load_pcx(lib: &Library, name: &str) -> Option<Image> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    let pcx = Pcx::parse(&bytes).ok()?;
    Some(Image::new(pcx.width, pcx.height, pcx.rgba))
}

/// Thin silver-edged red up/down arrow (~16×16) for the map list scrollbar.
fn make_scroll_arrow(up: bool) -> Image {
    let w = 16usize;
    let h = 16usize;
    let mut pixels = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let edge = x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            let i = (y * w + x) * 4;
            if edge {
                pixels[i..i + 4].copy_from_slice(&SCROLL_EDGE);
            } else {
                pixels[i..i + 4].copy_from_slice(&[24, 24, 32, 255]);
            }
        }
    }
    let tip_y = if up { 3i32 } else { 12i32 };
    let dir = if up { 1i32 } else { -1i32 };
    for step in 0..5 {
        let y = tip_y + step * dir;
        let half = step;
        let x0 = 8 - half;
        let x1 = 8 + half;
        for x in x0..=x1 {
            put_px(&mut pixels, w, h, x, y, SCROLL_RED);
            put_px(&mut pixels, w, h, x, y + dir, SCROLL_RED);
        }
    }
    Image::new(w, h, pixels)
}

fn make_scroll_grip() -> Image {
    let w = 14usize;
    let h = 24usize;
    let mut pixels = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let edge = x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            let i = (y * w + x) * 4;
            if edge {
                pixels[i..i + 4].copy_from_slice(&SCROLL_EDGE);
            } else if y % 3 == 1 {
                pixels[i..i + 4].copy_from_slice(&SCROLL_RED);
            } else {
                pixels[i..i + 4].copy_from_slice(&[48, 16, 16, 255]);
            }
        }
    }
    Image::new(w, h, pixels)
}

fn blit_in_slot(c: &mut Canvas, img: &Image, x: i32, y: i32, slot_w: i32, slot_h: i32) {
    if img.w == 0 || img.h == 0 || slot_w <= 0 || slot_h <= 0 {
        return;
    }
    let iw = img.w as i32;
    let ih = img.h as i32;
    let ox = x + (slot_w - iw).max(0) / 2;
    let oy = y + (slot_h - ih).max(0) / 2;
    if iw <= slot_w && ih <= slot_h {
        c.blit(img, ox, oy);
        return;
    }
    // Clip oversized chrome into the slot by blitting at top-left of the slot.
    c.blit(img, x, y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{as_pixels, as_pixels_mut};

    fn empty_catalog() -> Catalog {
        Catalog {
            captions: HashMap::new(),
            campaign: false,
            opened: false,
            mode: 0,
            scroll: 0,
            selected: 0,
            skirmish: Vec::new(),
            dialogs: MapDialogs::new(),
            campaigns: Vec::new(),
            filtered: Vec::new(),
            candidate_name: "maps/alpha.map".into(),
            candidate_label: "阿尔法".into(),
            candidate_players: 2,
            candidate_preview: None,
            committed_name: "maps/beta.map".into(),
            committed_label: "贝塔".into(),
            committed_players: 4,
            committed_preview: None,
            committed_mode: 0,
            scroll_up: make_scroll_arrow(true),
            scroll_down: make_scroll_arrow(false),
            scroll_grip: make_scroll_grip(),
        }
    }

    fn px_at(pixels: &[u8], w: usize, x: i32, y: i32) -> [u8; 4] {
        let i = (y as usize * w + x as usize) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    }

    fn count_color(pixels: &[u8], want: [u8; 4]) -> usize {
        as_pixels(pixels)
            .iter()
            .filter(|c| *c == want.as_slice())
            .count()
    }

    fn test_cfg() -> Config {
        Config {
            roots: Vec::new(),
            profile: "yuri".into(),
            map: String::new(),
            campaign: false,
            difficulty: Default::default(),
            mission_globals: 0,
            faction_pinned: false,
            faction: 0,
            speed: 6,
            direct: false,
            offscreen: false,
            frames: None,
            snapshot: None,
            script: None,
            setup: Default::default(),
        }
    }

    #[test]
    fn catalog_skips_invalid_indices_stems_and_coop_only_modes() {
        let pkt = Ini::parse(
            b"[MultiMaps]\n1= A \n7=B\nkey=C\n8=map.yrm\n9=../B\n[A]\nGameMode=coop,standard\n[B]\nGameMode=cooperative\n",
        ).unwrap();
        assert_eq!(
            catalog_entries(&pkt).collect::<Vec<_>>(),
            [(1, "A"), (7, "B")]
        );
        assert!(skirmish_modes(&pkt, "A", "A.yrm").is_some());
        assert!(skirmish_modes(&pkt, "B", "B.yrm").is_none());
    }

    #[test]
    fn loose_titles_are_literals_and_catalog_descriptions_are_localized() {
        let csf = HashMap::from([("name:snow".to_owned(), "雪山".to_owned())]);
        for title in [
            "Wide Open Spaces",
            "Tributaries",
            "Name:Snow",
            "$Name:Snow",
            "New Map",
        ] {
            assert_eq!(loose_title("test.yrm", Some(title), &csf), title);
        }
        for name in [None, Some(""), Some("x\ny"), Some("�")] {
            assert_eq!(loose_title("test.mpr", name, &csf), "No Name");
        }
        assert_eq!(loose_title("snow.yrm", None, &csf), "雪山");
        let pkt = Ini::parse(
            b"[A]\nDescription=$Name:Snow\nDescriptionText=Literal\n[B]\nDescription=Name:Snow\n",
        )
        .unwrap();
        assert_eq!(catalog_title(&pkt, "A", "A.map", &csf), "Literal");
        assert_eq!(catalog_title(&pkt, "B", "B.map", &csf), "雪山");
    }

    #[test]
    fn display_label_follows_browsing_flag_while_name_keeps_path() {
        let cat = empty_catalog();
        assert_eq!(cat.name(true), "maps/alpha.map");
        assert_eq!(cat.display_label(true), "阿尔法");
        assert_eq!(cat.name(false), "maps/beta.map");
        assert_eq!(cat.display_label(false), "贝塔");
    }

    #[test]
    fn profile_default_map_matches_cli_and_is_preferred_basename() {
        assert_eq!(default_map_for_profile("yuri"), "XMP29U2.map");
        assert_eq!(default_map_for_profile("ra2"), "MP29U2.map");
        assert_eq!(basename_key(default_map_for_profile("yuri")), "xmp29u2.map");
        assert_eq!(basename_key(default_map_for_profile("ra2")), "mp29u2.map");
        // Catalog reorder uses the same key the CLI / direct start would pick.
        let mut order: Vec<String> = vec![
            "maps/other.map".into(),
            "maps/MP29U2.map".into(),
            "maps/XMP29U2.map".into(),
        ];
        promote_default_map(&mut order, "ra2");
        assert_eq!(basename_key(&order[0]), "mp29u2.map");
        assert_eq!(order[1], "maps/other.map");
        promote_default_map(&mut order, "yuri");
        assert_eq!(basename_key(&order[0]), "xmp29u2.map");
        assert_eq!(order[1], "maps/MP29U2.map");
        promote_default_map(&mut order[1..], "yuri");
        assert_eq!(order[1], "maps/MP29U2.map");
    }

    #[test]
    fn apply_name_keeps_explicit_path_instead_of_silent_catalog_swap() {
        let mut cat = empty_catalog();
        cat.skirmish = vec![
            Entry {
                name: "maps/first.map".into(),
                label: "第一".into(),
                modes: Vec::new(),
                players: 2,
                preview: None,
            },
            Entry {
                name: "maps/second.map".into(),
                label: "第二".into(),
                modes: Vec::new(),
                players: 4,
                preview: None,
            },
        ];
        cat.rebuild_filter();
        // Unmatched explicit / mission / already-selected path must stay put.
        assert!(!cat.apply_name("maps/custom.mpr", true));
        assert_eq!(cat.committed_name, "maps/custom.mpr");
        assert_eq!(cat.candidate_name, "maps/custom.mpr");
        assert_ne!(cat.committed_name, "maps/first.map");
        assert!(!cat.apply_name("campaign/first.map", false));
        assert_eq!(cat.candidate_name, "campaign/first.map");
        // Empty name may fall back to the first filtered row.
        assert!(cat.apply_name("", true));
        assert_eq!(cat.committed_name, "maps/first.map");
        // Already-selected path that is in the list still wins over defaults.
        assert!(cat.apply_name("maps/second.map", true));
        assert_eq!(cat.committed_name, "maps/second.map");
        assert_eq!(cat.committed_players, 4);
    }

    #[test]
    fn fit_preview_upscales_small_and_caps_at_146x112() {
        let (w, h) = fit_preview_size(73, 56);
        assert_eq!((w, h), (146, 112));
        let (w2, h2) = fit_preview_size(292, 224);
        assert!(w2 <= 146 && h2 <= 112);
        assert!(w2 == 146 || h2 == 112);
        let (w3, h3) = fit_preview_size(146, 50);
        assert_eq!(w3, 146);
        assert!(h3 <= 112);
        assert!(h3 >= 50);
    }

    #[test]
    fn waypoint_projection_uses_local_size() {
        // Non-native preview: origin = LocalSize xy, projection = LocalSize wh.
        let (px, py) = waypoint_to_preview_xy(30, 25, 100, 80, 50, 40, [2, 1, 40, 30]).unwrap();
        // px: (30-25+50-4)*100/80 = 63; py: (30+25-50-2)*80/60 = 4
        assert_eq!((px, py), (63, 4));
        // Outside projection → rejected.
        assert!(waypoint_to_preview_xy(0, 0, 100, 80, 50, 40, [2, 1, 40, 30]).is_none());
    }

    #[test]
    fn hit_helpers_use_half_open_ranges() {
        assert!(hit_mode(MODE_X0, LIST_Y0).is_some());
        assert!(hit_mode(MODE_X1, LIST_Y0).is_none());
        assert!(hit_map_row(MAP_X0, LIST_Y0, 0, 3).is_some());
        assert!(hit_map_row(MAP_TEXT_X1, LIST_Y0, 0, 3).is_none());
    }

    #[test]
    fn campaign_side_number_accepts_allied_and_soviet() {
        assert_eq!(campaign_side_number("all01"), Some((0, 1)));
        assert_eq!(campaign_side_number("sov12md"), Some((1, 12)));
        assert_eq!(campaign_side_number("xmp01"), None);
    }

    #[test]
    fn scroll_arrow_fallback_is_16px_with_silver_edge() {
        let up = make_scroll_arrow(true);
        assert_eq!((up.w, up.h), (16, 16));
        // Corner pixel is silver edge.
        assert_eq!(&up.pixels[0..4], &SCROLL_EDGE);
    }

    #[test]
    fn selected_mode_label_defaults_to_combat_and_tracks_commit() {
        let mut cat = empty_catalog();
        assert_eq!(MODE_LABELS[0], "作戰");
        assert_eq!(MODE_LABELS[1], "自由交戰");
        assert_eq!(MODE_LABELS[2], "小隊聯盟");
        assert_eq!(MODE_TAGS.len(), MODE_LABELS.len());
        assert_eq!(cat.selected_mode_label(), MODE_LABELS[0]);
        cat.mode = 1;
        // Browsing change alone must not rewrite the applied label (cancel path).
        assert_eq!(cat.selected_mode_label(), MODE_LABELS[0]);
        let mut cfg = test_cfg();
        // commit needs a non-empty candidate (empty_catalog already has one).
        assert!(cat.commit(&mut cfg));
        assert_eq!(cat.selected_mode_label(), MODE_LABELS[1]);
        assert_eq!(cfg.map, "maps/alpha.map");
        assert!(!cfg.campaign);
        cat.mode = 2;
        cat.open(&cfg, false);
        // Re-open restores committed mode; cancel would keep 自由交戰.
        assert_eq!(cat.mode, 1);
        assert_eq!(cat.selected_mode_label(), MODE_LABELS[1]);
    }

    #[test]
    fn mode_filter_uses_matching_tag_for_each_label() {
        let mut cat = empty_catalog();
        cat.skirmish = vec![
            Entry {
                name: "a.map".into(),
                label: "A".into(),
                modes: vec!["standard".into()],
                players: 2,
                preview: None,
            },
            Entry {
                name: "b.map".into(),
                label: "B".into(),
                modes: vec!["meatgrind".into()],
                players: 2,
                preview: None,
            },
            Entry {
                name: "c.map".into(),
                label: "C".into(),
                modes: vec!["unholyalliance".into()],
                players: 2,
                preview: None,
            },
        ];
        for (mode, expect_name) in [(0usize, "a.map"), (1, "b.map"), (2, "c.map")] {
            cat.mode = mode;
            cat.rebuild_filter();
            assert_eq!(
                cat.filtered.len(),
                1,
                "mode {} ({})",
                mode,
                MODE_LABELS[mode]
            );
            let entry = cat.entry_at(0).expect("filtered entry");
            assert_eq!(entry.name, expect_name);
            assert!(mode_matches(&entry.modes, MODE_TAGS[mode]));
        }
    }

    #[test]
    fn campaign_commit_does_not_overwrite_skirmish_committed() {
        let mut cat = empty_catalog();
        let skirmish_name = cat.committed_name.clone();
        let skirmish_label = cat.committed_label.clone();
        let skirmish_players = cat.committed_players;
        cat.campaigns.push(Entry {
            name: "campaign/all01umd.map".into(),
            label: "盟军任务1".into(),
            modes: Vec::new(),
            players: 1,
            preview: None,
        });
        cat.campaign = true;
        cat.rebuild_filter();
        assert!(cat.apply_name("campaign/all01umd.map", false));
        let mut cfg = test_cfg();
        cfg.setup.rows[2].cpu = 2;
        cfg.setup.rows[0].start = 7;
        assert!(cat.commit(&mut cfg));
        assert_eq!(cfg.map, "campaign/all01umd.map");
        assert!(cfg.campaign);
        // Skirmish committed slots and setup must stay untouched.
        assert_eq!(cat.committed_name, skirmish_name);
        assert_eq!(cat.committed_label, skirmish_label);
        assert_eq!(cat.committed_players, skirmish_players);
        assert_eq!(cat.selected_mode_label(), MODE_LABELS[0]);
        assert_eq!(cfg.setup.rows[2].cpu, 2);
        assert_eq!(cfg.setup.rows[0].start, 7);
        cat.leave_campaign_browse();
        assert!(!cat.campaign);
        assert_eq!(cat.name(false), skirmish_name);
    }

    #[test]
    fn confirm_map_normalizes_setup_cancel_does_not() {
        let mut cat = empty_catalog();
        cat.skirmish.push(Entry {
            name: "maps/alpha.map".into(),
            label: "阿尔法".into(),
            modes: Vec::new(),
            players: 2,
            preview: None,
        });
        cat.candidate_players = 2;
        let mut cfg = test_cfg();
        // Simulate a prior 4-player layout with illegal starts for a 2p map.
        cfg.setup.rows[1].cpu = 1;
        cfg.setup.rows[2].cpu = 2;
        cfg.setup.rows[3].cpu = 3;
        cfg.setup.rows[0].start = 5; // out of range for 2p
        cfg.setup.rows[1].start = 5; // duplicate / also OOB
        cfg.setup.rows[0].color = 3; // invalid fixed color when only 2 seats
        cfg.setup.rows[0].team = 4; // invalid team when only 2 seats
        cfg.setup.rows[1].color = 0;
        cfg.setup.rows[1].team = 1; // still valid
        let before = cfg.setup.clone();

        // Cancel path: browsing / leave must not rewrite setup.
        cat.mode = 1;
        cat.open(&cfg, false);
        assert_eq!(cfg.setup, before);
        cat.leave_campaign_browse();
        assert_eq!(cfg.setup, before);

        // Confirm with a 2-player candidate.
        cat.campaign = false;
        cat.candidate_name = "maps/alpha.map".into();
        cat.candidate_label = "阿尔法".into();
        cat.candidate_players = 2;
        assert!(cat.commit(&mut cfg));
        assert_eq!(cfg.setup.rows[2].cpu, 0);
        assert_eq!(cfg.setup.rows[3].cpu, 0);
        assert_eq!(cfg.setup.rows[0].start, 0);
        assert_eq!(cfg.setup.rows[1].start, 0);
        assert_eq!(cfg.setup.rows[0].color, 8);
        assert_eq!(cfg.setup.rows[0].team, 0);
        assert_eq!(cfg.setup.rows[1].color, 0);
        assert_eq!(cfg.setup.rows[1].team, 1);
        // Human + first AI stay enabled.
        assert_eq!(cfg.setup.rows[0].cpu, 0);
        assert_eq!(cfg.setup.rows[1].cpu, 1);
    }

    #[test]
    fn normalize_setup_keeps_first_unique_start_resets_duplicate() {
        let mut cfg = test_cfg();
        cfg.setup.rows[1].cpu = 1;
        cfg.setup.rows[0].start = 1;
        cfg.setup.rows[1].start = 1;
        normalize_setup(&mut cfg, 4);
        assert_eq!(cfg.setup.rows[0].start, 1);
        assert_eq!(cfg.setup.rows[1].start, 0);
        cfg.setup.rows[1].start = 2;
        normalize_setup(&mut cfg, 4);
        assert_eq!(cfg.setup.rows[0].start, 1);
        assert_eq!(cfg.setup.rows[1].start, 2);
    }

    #[test]
    fn spawn_digits_keep_effective_gold_pixels_after_outline() {
        // Digits 1 and 2 were nearly invisible when outline overwrote fill mid-pass.
        for digit in [1u8, 2u8] {
            let w = 32usize;
            let h = 32usize;
            let mut pixels = vec![0u8; w * h * 4];
            // Red badge-like backdrop.
            for p in as_pixels_mut(&mut pixels) {
                p.copy_from_slice(&MARKER_FILL);
            }
            let cx = 16i32;
            let cy = 16i32;
            draw_digit(&mut pixels, w, h, cx, cy, digit, MARKER_GOLD);
            let expect_gold = digit_body_pixel_count(digit);
            let gold = count_color(&pixels, MARKER_GOLD);
            let ink = count_color(&pixels, DIGIT_INK);
            assert_eq!(
                gold, expect_gold,
                "digit {digit}: gold body must survive outline pass"
            );
            assert!(
                ink >= 12,
                "digit {digit}: black outline must remain around the body (got {ink})"
            );
            // Sample center body pixel of the 6×10 glyph (must be solid gold, not ink).
            assert_eq!(px_at(&pixels, w, cx, cy), MARKER_GOLD);
        }
        // Digit 1 is sparse; still needs a clear gold footprint on red.
        assert!(digit_body_pixel_count(1) >= 24);
        assert!(digit_body_pixel_count(2) >= 36);
    }
}
