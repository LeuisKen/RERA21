//! Match loading screen: skirmish SHP/PAL chrome or campaign PNG strip.
//!
//! Paints into an 800×600 logical buffer and presents via the menu 8:5 scaler.
//! All art and CSF strings are resolved once in [`LoadingScreen::new`]; missing
//! art soft-fails. Integrator declares `mod loading` in the parent menu module.

use crate::canvas::{Canvas, Image};
use crate::config::{Config, Seat, Setup, country_count_for_profile};
use crate::library::Library;
use rera21_assets::pal::{Palette, parse_csf};
use rera21_assets::shp::Shp;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

const LOGIC_W: i32 = 800;
const LOGIC_H: i32 = 600;

const PREVIEW_X: i32 = 499;
const PREVIEW_Y: i32 = 379;
const PREVIEW_W: i32 = 216;
const PREVIEW_H: i32 = 166;
const PREVIEW_PAD: i32 = 4;
const LEGACY_MASK: (i32, i32, i32, i32) = (480, 372, 260, 180);
const LEGACY_MASK_RGB: [u8; 4] = [8, 10, 14, 255];

const STATUS_X: i32 = 20;
const STATUS_Y: i32 = 300;
const STATUS_ROW_H: i32 = 16;
const PROGRESS_BAR_W: i32 = 60;
const PROGRESS_BAR_H: i32 = 11;

const CAMPAIGN_PROGRESS_X: i32 = 172;
const CAMPAIGN_PROGRESS_Y: i32 = 572;
const CAMPAIGN_PROGRESS_MAX_W: i32 = 456;
const CAMPAIGN_PROGRESS_H: i32 = 25;

const PANEL_BG: [u8; 4] = [0, 0, 0, 128];
const WHITE: [u8; 4] = [242, 242, 242, 255];

const ALLIED_ACCENT: [u8; 4] = [76, 141, 255, 255];
const SOVIET_ACCENT: [u8; 4] = [239, 91, 74, 255];
const YURI_ACCENT: [u8; 4] = [191, 119, 255, 255];
const ALLIED_TEXT: [u8; 4] = [16, 47, 173, 255];
const SOVIET_TEXT: [u8; 4] = [192, 24, 24, 255];

const COUNTRY_SHP: [&str; 10] = [
    "ls800ustates.shp",
    "ls800france.shp",
    "ls800germany.shp",
    "ls800ukingdom.shp",
    "ls800russia.shp",
    "ls800cuba.shp",
    "ls800libya.shp",
    "ls800iraq.shp",
    "ls800korea.shp",
    "ls800yuri.shp",
];

const COUNTRY_PAL_YR: [&str; 10] = [
    "mplsu.pal",
    "mplsf.pal",
    "mplsg.pal",
    "mplsuk.pal",
    "mplsr.pal",
    "mplsc.pal",
    "mplsl.pal",
    "mplsi.pal",
    "mplsk.pal",
    "mpyls.pal",
];

pub(crate) const COUNTRY_KEYS: [&str; 10] = [
    "Americans",
    "French",
    "Germans",
    "British",
    "Russians",
    "Confederation",
    "Africans",
    "Arabs",
    "Alliance",
    "YuriCountry",
];

const COUNTRY_LABELS: [&str; 10] = [
    "美國",
    "法國",
    "德國",
    "英國",
    "蘇俄",
    "古巴",
    "利比亞",
    "伊拉克",
    "韓國",
    "尤里",
];

/// Stock special-unit / briefing CSF keys keyed by country index 0..9.
const STOCK_LOAD_TEXT: [(&str, &str); 10] = [
    ("Name:Para", "LoadBrief:USA"),
    ("Name:GTGCAN", "LoadBrief:French"),
    ("Name:TNKD", "LoadBrief:Germans"),
    ("Name:SNIPE", "LoadBrief:British"),
    ("Name:TTNK", "LoadBrief:Russia"),
    ("Name:TERROR", "LoadBrief:Cuba"),
    ("Name:DTRUCK", "LoadBrief:Lybia"),
    ("Name:DESO", "LoadBrief:Iraq"),
    ("Name:BEAGLE", "LoadBrief:Korea"),
    ("Name:YURI", "LoadBrief:YuriCountry"),
];

const CPU_LABELS: [&str; 4] = ["開放", "簡單的敵人", "中等", "困難"];

#[derive(Clone, Debug)]
struct SeatLine {
    name: String,
    color: [u8; 4],
    team: String,
    start: String,
    local: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CampaignSide {
    Allied,
    Soviet,
    Other,
}

/// Full-screen loading chrome shown while a match boots.
pub(crate) struct LoadingScreen {
    campaign: bool,
    logic: RefCell<Canvas>,
    background: Option<Image>,
    preview: Option<Image>,
    map_label: String,
    country_heading: String,
    special_unit: String,
    briefing: String,
    loading_text: String,
    accent: [u8; 4],
    seats: Vec<SeatLine>,
    title_art: Option<Image>,
    mission_art: Option<Image>,
    border_art: Option<Image>,
    progress_frame: Option<Image>,
    campaign_title: String,
    campaign_briefing: String,
    campaign_side: CampaignSide,
}

impl LoadingScreen {
    /// Resolve art, CSF strings, seats, and map preview once (never per frame).
    pub(crate) fn new(lib: &Library, cfg: &Config, menu: &super::Menu) -> Self {
        let logic = RefCell::new(Canvas {
            labels: Default::default(),
            w: LOGIC_W as usize,
            h: LOGIC_H as usize,
            pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
        });
        let csf = load_csf(lib, cfg.profile.as_str());
        let campaign = cfg.campaign || menu.maps.campaign;
        let map_label = menu.maps.display_label(false).to_string();
        let preview = menu.maps.preview(false).cloned();

        if campaign {
            return Self::build_campaign(lib, cfg, logic, &csf, map_label, preview);
        }
        let players = menu.maps.players(false).clamp(2, 8);
        Self::build_skirmish(lib, cfg, logic, &csf, map_label, preview, players, &menu.panel.palette)
    }

    /// A save can be opened from a different map or directly from the battle.
    /// Never reuse the menu's last preview, seats, or map label in that case.
    pub(crate) fn from_save(lib: &Library, cfg: &Config) -> Self {
        let logic = RefCell::new(Canvas {
            labels: Default::default(),
            w: LOGIC_W as usize,
            h: LOGIC_H as usize,
            pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
        });
        let csf = load_csf(lib, &cfg.profile);
        let (preview, seats, title) = super::maps::load_preview(lib, &cfg.map, None);
        let label = super::battlefield_label(lib, cfg, &csf, title.as_deref());
        if cfg.campaign {
            Self::build_campaign(lib, cfg, logic, &csf, label, preview)
        } else {
            let rules = super::setup::profile_rules(lib).unwrap_or_default();
            let palette = crate::art::SeatPalette::resolve(&rules);
            Self::build_skirmish(lib, cfg, logic, &csf, label, preview, seats.clamp(2, 8), &palette)
        }
    }

    /// Paint the loading screen into the physical canvas for `percent` (0..=100).
    pub(crate) fn draw(&self, c: &mut Canvas, percent: u8) {
        let pct = percent.min(100);
        let mut logic = self.logic.borrow_mut();
        std::mem::swap(&mut logic.labels, &mut c.labels);
        logic.labels.clear();
        clear_black(&mut logic);
        if self.campaign {
            self.paint_campaign(&mut logic, pct);
        } else {
            self.paint_skirmish(&mut logic, pct);
        }
        super::present_logic(&logic, c);
        std::mem::swap(&mut logic.labels, &mut c.labels);
    }

    fn build_skirmish(
        lib: &Library,
        cfg: &Config,
        logic: RefCell<Canvas>,
        csf: &HashMap<String, String>,
        map_label: String,
        preview: Option<Image>,
        players: usize,
        palette: &crate::art::SeatPalette,
    ) -> Self {
        let countries = skirmish_countries(cfg);
        let local_country = countries[0];
        let accent = accent_for_country(local_country);
        let (shp, pal) = country_assets(local_country, cfg.profile.as_str());
        let background = load_shp_frame(lib, shp, pal, 0);

        let (special_key, brief_key) = STOCK_LOAD_TEXT[local_country as usize];
        let special_unit = lookup_csf(csf, special_key).unwrap_or_default();
        let briefing = lookup_csf(csf, brief_key).unwrap_or_default();
        let country_heading = lookup_csf(
            csf,
            &format!("Name:{}", COUNTRY_KEYS[local_country as usize]),
        )
        .unwrap_or_else(|| COUNTRY_LABELS[local_country as usize].to_string());
        let loading_text = lookup_csf(csf, "GUI:LoadingEx").unwrap_or_else(|| "加载中...".into());

        let seats = collect_seats(cfg, csf, players, palette, lib.local_player_name());
        Self {
            campaign: false,
            logic,
            background,
            preview,
            map_label,
            country_heading,
            special_unit,
            briefing,
            loading_text,
            accent,
            seats,
            title_art: None,
            mission_art: None,
            border_art: None,
            progress_frame: None,
            campaign_title: String::new(),
            campaign_briefing: String::new(),
            campaign_side: CampaignSide::Other,
        }
    }

    fn build_campaign(
        lib: &Library,
        cfg: &Config,
        logic: RefCell<Canvas>,
        csf: &HashMap<String, String>,
        map_label: String,
        preview: Option<Image>,
    ) -> Self {
        let map_path = if cfg.map.is_empty() {
            map_label.clone()
        } else {
            cfg.map.clone()
        };
        let side = campaign_side_of(&map_path);
        let stem = campaign_loading_stem(&map_path);
        let (title_key, brief_key) = campaign_text_keys(&map_path, cfg.profile.as_str());

        // Mission name / briefing come only from CSF when present — never invented.
        let campaign_title = title_key
            .as_deref()
            .and_then(|k| lookup_csf(csf, k))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| map_label.clone());
        let campaign_briefing = brief_key
            .as_deref()
            .and_then(|k| lookup_csf(csf, k))
            .unwrap_or_default();

        let title_art = load_png_asset(lib, &cfg.roots, "campaign/ui/loading-title-large.png");
        let border_art = load_png_asset(lib, &cfg.roots, "campaign/ui/loading-border-large.png");
        let progress_frame =
            load_png_asset(lib, &cfg.roots, "campaign/ui/loading-progress-frame.png");
        let mission_art = stem
            .as_ref()
            .and_then(|s| load_png_asset(lib, &cfg.roots, &format!("campaign/ui/loading/{s}.png")));

        Self {
            campaign: true,
            logic,
            background: None,
            preview,
            map_label,
            country_heading: String::new(),
            special_unit: String::new(),
            briefing: String::new(),
            loading_text: String::new(),
            accent: match side {
                CampaignSide::Soviet => SOVIET_TEXT,
                _ => ALLIED_TEXT,
            },
            seats: Vec::new(),
            title_art,
            mission_art,
            border_art,
            progress_frame,
            campaign_title,
            campaign_briefing,
            campaign_side: side,
        }
    }

    fn paint_skirmish(&self, c: &mut Canvas, percent: u8) {
        if let Some(bg) = self.background.as_ref() {
            blit_cover(c, bg);
        }

        if !self.special_unit.is_empty() {
            super::font::label(c, &self.special_unit, 20, 94, 400, 16, false, WHITE);
        }
        if !self.briefing.is_empty() {
            fill_rect(c, 20, 220, 400, 52, PANEL_BG);
            // Skirmish briefing box: width 394, ~46px tall (3 lines); stop above loading row.
            super::font::label_wrap(c, &self.briefing, 23, 223, 394, 46, 14, self.accent);
        }
        fill_rect(c, 20, 280, 200, 18, PANEL_BG);
        super::font::label(c, &self.loading_text, 23, 282, 194, 14, false, self.accent);

        let status_h = (self.seats.len() as i32).saturating_mul(STATUS_ROW_H) + 6;
        if status_h > 0 {
            fill_rect(c, STATUS_X, STATUS_Y, 520, status_h, PANEL_BG);
        }
        for (i, seat) in self.seats.iter().enumerate() {
            let y = STATUS_Y + 3 + i as i32 * STATUS_ROW_H;
            let load = if seat.local { percent } else { 100 };
            paint_seat_row(c, seat, STATUS_X + 3, y, load);
        }

        fill_rect(c, 20, LOGIC_H - 36, 360, 20, PANEL_BG);
        super::font::label(
            c,
            &self.map_label,
            23,
            LOGIC_H - 34,
            354,
            14,
            false,
            self.accent,
        );
        super::font::label(
            c,
            &self.country_heading,
            520,
            LOGIC_H - 34,
            200,
            14,
            false,
            self.accent,
        );

        // Older flag art needs a solid mask behind the preview slot.
        fill_rect(
            c,
            LEGACY_MASK.0,
            LEGACY_MASK.1,
            LEGACY_MASK.2,
            LEGACY_MASK.3,
            LEGACY_MASK_RGB,
        );
        c.outline(PREVIEW_X, PREVIEW_Y, PREVIEW_W, PREVIEW_H, self.accent);
        fill_rect(
            c,
            PREVIEW_X + 1,
            PREVIEW_Y + 1,
            PREVIEW_W - 2,
            PREVIEW_H - 2,
            LEGACY_MASK_RGB,
        );
        if let Some(img) = self.preview.as_ref() {
            let inner_x = PREVIEW_X + PREVIEW_PAD;
            let inner_y = PREVIEW_Y + PREVIEW_PAD;
            let inner_w = PREVIEW_W - PREVIEW_PAD * 2;
            let inner_h = PREVIEW_H - PREVIEW_PAD * 2;
            blit_contain(c, img, inner_x, inner_y, inner_w, inner_h);
        }
    }

    fn paint_campaign(&self, c: &mut Canvas, percent: u8) {
        let text = match self.campaign_side {
            CampaignSide::Soviet => SOVIET_TEXT,
            _ => ALLIED_TEXT,
        };
        if let Some(img) = self.title_art.as_ref() {
            blit_dest(c, img, 0, 0, LOGIC_W, 40);
        }
        if let Some(img) = self.mission_art.as_ref() {
            blit_dest(c, img, 0, 40, LOGIC_W, 520);
        }
        if let Some(img) = self.border_art.as_ref() {
            blit_dest(c, img, 0, 560, LOGIC_W, 40);
        }

        fill_rect(c, 10, 10, 780, 22, PANEL_BG);
        super::font::label(c, &self.campaign_title, 18, 12, 764, 14, false, text);
        if !self.campaign_briefing.is_empty() {
            fill_rect(c, 20, 62, 750, 80, PANEL_BG);
            // Campaign briefing: width 730, ~70px tall; keep clear of the progress rim.
            super::font::label_wrap(c, &self.campaign_briefing, 30, 68, 730, 70, 14, text);
        }

        let fill_w = campaign_progress_width(percent);
        if fill_w > 0 {
            if let Some(frame) = self.progress_frame.as_ref() {
                blit_cropped(c, frame, CAMPAIGN_PROGRESS_X, CAMPAIGN_PROGRESS_Y, fill_w);
            } else {
                // TODO(compat): solid accent fill when loading-progress-frame.png is absent.
                // Replace once the local progress-frame asset is always mounted beside the UI PNGs.
                fill_rect(
                    c,
                    CAMPAIGN_PROGRESS_X,
                    CAMPAIGN_PROGRESS_Y,
                    fill_w,
                    CAMPAIGN_PROGRESS_H,
                    text,
                );
            }
        }
    }
}

fn paint_seat_row(c: &mut Canvas, seat: &SeatLine, x: i32, y: i32, load: u8) {
    let mut cx = x;
    super::font::label(c, &seat.team, cx, y, 72, 12, false, WHITE);
    cx += 78;
    super::font::label(c, &seat.start, cx, y, 56, 12, false, WHITE);
    cx += 62;
    c.outline(cx, y + 2, PROGRESS_BAR_W, PROGRESS_BAR_H, seat.color);
    let inner = i32::from(load).saturating_mul(PROGRESS_BAR_W - 4) / 100;
    if inner > 0 {
        fill_rect(c, cx + 2, y + 4, inner, PROGRESS_BAR_H - 4, seat.color);
    }
    cx += PROGRESS_BAR_W + 6;
    let pct = format!("{load}%");
    super::font::label(c, &pct, cx, y, 36, 12, false, seat.color);
    cx += 40;
    super::font::label(c, &seat.name, cx, y, 200, 12, false, seat.color);
}

fn collect_seats(
    cfg: &Config,
    csf: &HashMap<String, String>,
    players: usize,
    palette: &crate::art::SeatPalette,
    local_name: &str,
) -> Vec<SeatLine> {
    let n = players.clamp(2, 8);
    let colors = cfg.setup.resolved_colors();
    let mut out = Vec::new();
    for (row, &seat) in cfg.setup.rows[..n].iter().enumerate() {
        if !seat_active(row, seat) {
            continue;
        }
        let side = Setup::side_for_row(row) as usize;
        let color_idx = colors
            .get(side)
            .copied()
            .flatten()
            .unwrap_or(seat.color.min(7)) as usize
            % palette.0.len();
        let name = if row == 0 {
            local_name.to_owned()
        } else {
            CPU_LABELS[seat.cpu.min(3) as usize].to_string()
        };
        let team = if seat.team == 0 {
            lookup_csf(csf, "GUI:LoadingTeamUnknown").unwrap_or_else(|| "小队: --".into())
        } else {
            lookup_csf(csf, "GUI:LoadingTeamNo")
                .map(|t| {
                    t.replace("%d", &seat.team.to_string())
                        .replace("%s", &seat.team.to_string())
                })
                .filter(|t| !t.contains('%'))
                .unwrap_or_else(|| format!("小队: {}", seat.team))
        };
        let start = if seat.start == 0 {
            lookup_csf(csf, "GUI:LoadingPositionUnknown").unwrap_or_else(|| "位置: --".into())
        } else {
            lookup_csf(csf, "GUI:LoadingPositionNo")
                .map(|t| {
                    t.replace("%d", &seat.start.to_string())
                        .replace("%s", &seat.start.to_string())
                })
                .filter(|t| !t.contains('%'))
                .unwrap_or_else(|| format!("位置: {}", seat.start))
        };
        out.push(SeatLine {
            name,
            color: palette.0[color_idx],
            team,
            start,
            local: row == 0,
        });
    }
    out
}

fn seat_active(row: usize, seat: Seat) -> bool {
    row == 0 || seat.cpu > 0
}

/// Same one-shot match-seed draw as scenario / battle (idempotent if already concrete).
fn skirmish_countries(cfg: &Config) -> [u8; 8] {
    cfg.setup.resolve_random_countries(
        cfg.match_seed(),
        country_count_for_profile(&cfg.profile),
    )
}

fn country_assets(country: u8, profile: &str) -> (&'static str, &'static str) {
    let idx = (country.min(9)) as usize;
    let shp = COUNTRY_SHP[idx];
    let pal = if profile == "ra2" {
        "mpls.pal"
    } else {
        COUNTRY_PAL_YR[idx]
    };
    (shp, pal)
}

fn accent_for_country(country: u8) -> [u8; 4] {
    match country {
        0..=3 | 8 => ALLIED_ACCENT,
        4..=7 => SOVIET_ACCENT,
        9 => YURI_ACCENT,
        _ => ALLIED_ACCENT,
    }
}

fn campaign_progress_width(percent: u8) -> i32 {
    let pct = i32::from(percent.min(100));
    (CAMPAIGN_PROGRESS_MAX_W.saturating_mul(pct)) / 100
}

/// Loading PNG stem for known allied/soviet chapters (`ls800a01` / `ls800s01`).
fn campaign_loading_stem(map: &str) -> Option<String> {
    let base = map
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(map)
        .to_ascii_lowercase();
    let stem = base.split('.').next().unwrap_or(&base);
    let bytes = stem.as_bytes();
    if bytes.len() < 5 || !stem.is_char_boundary(3) {
        return None;
    }
    let side = match &stem[..3] {
        "all" => 'a',
        "sov" => 's',
        _ => return None,
    };
    let digits: String = stem[3..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.len() < 2 {
        return None;
    }
    let n: u32 = digits.parse().ok()?;
    if !(1..=12).contains(&n) {
        return None;
    }
    Some(format!("ls800{side}{n:02}"))
}

fn campaign_side_of(map: &str) -> CampaignSide {
    let base = map
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(map)
        .to_ascii_lowercase();
    if base.starts_with("sov") {
        CampaignSide::Soviet
    } else if base.starts_with("all") {
        CampaignSide::Allied
    } else {
        CampaignSide::Other
    }
}

pub(crate) fn campaign_text_keys(map: &str, profile: &str) -> (Option<String>, Option<String>) {
    let base = map
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(map)
        .to_ascii_uppercase();
    let stem = base.split('.').next().unwrap_or(&base);
    let bytes = stem.as_bytes();
    if bytes.len() < 5 || !stem.is_char_boundary(3) {
        return (None, None);
    }
    let side = &stem[..3];
    if side != "ALL" && side != "SOV" && side != "TRN" {
        return (None, None);
    }
    let digits: String = stem[3..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.len() < 2 {
        return (None, None);
    }
    let code = format!("{side}{digits}");
    let key_stem = if profile == "yuri" && side != "TRN" {
        format!("{code}MD")
    } else {
        code
    };
    let title = Some(format!("LoadMsg:{key_stem}"));
    let brief = if side == "TRN" {
        None
    } else {
        Some(format!("LoadBrief:{key_stem}"))
    };
    (title, brief)
}

fn load_csf(lib: &Library, profile: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let files: &[&str] = if profile == "ra2" {
        &["ra2.csf"]
    } else {
        &["ra2md.csf", "ra2.csf"]
    };
    for name in files {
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

fn lookup_csf(csf: &HashMap<String, String>, key: &str) -> Option<String> {
    csf.get(&key.to_ascii_lowercase()).cloned()
}

fn load_pal(lib: &Library, name: &str) -> Option<Palette> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Palette::parse(&bytes).ok()
}

fn load_shp_frame(lib: &Library, shp_name: &str, pal_name: &str, index: usize) -> Option<Image> {
    let pal = load_pal(lib, pal_name)?;
    if !lib.has(shp_name) {
        return None;
    }
    let bytes = lib.read(shp_name).ok()?;
    let shp = Shp::parse(&bytes).ok()?;
    let fr = shp.frame(index).ok()?;
    Some(frame_to_image(&fr, shp.width, shp.height, &pal))
}

fn frame_to_image(
    fr: &rera21_assets::shp::Frame,
    sheet_w: usize,
    sheet_h: usize,
    pal: &Palette,
) -> Image {
    let w = sheet_w.max(1);
    let h = sheet_h.max(1);
    let mut pixels = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    for row in 0..fr.height {
        let dy = fr.y + row as i32;
        if dy < 0 || dy as usize >= h {
            continue;
        }
        for col in 0..fr.width {
            let dx = fr.x + col as i32;
            if dx < 0 || dx as usize >= w {
                continue;
            }
            let idx = fr.pixels[row * fr.width + col];
            if idx == 0 {
                continue;
            }
            let rgba = pal.rgba(idx, None);
            if rgba[3] == 0 {
                continue;
            }
            let di = (dy as usize * w + dx as usize) * 4;
            pixels[di..di + 4].copy_from_slice(&rgba);
        }
    }
    Image::new(w, h, pixels)
}

fn load_png_asset(lib: &Library, roots: &[PathBuf], logical: &str) -> Option<Image> {
    if let Ok(bytes) = lib.read(logical) {
        if let Some(img) = decode_png(&bytes) {
            return Some(img);
        }
    }
    let bytes = read_roots(roots, logical)?;
    decode_png(&bytes)
}

fn read_roots(roots: &[PathBuf], logical: &str) -> Option<Vec<u8>> {
    let key = logical.replace('\\', "/");
    if key.contains("..") {
        return None;
    }
    for root in roots {
        let path = join_logical(root, &key)?;
        if path.is_file() {
            return std::fs::read(&path).ok();
        }
    }
    None
}

fn join_logical(root: &Path, logical: &str) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    for part in logical.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        out.push(part);
    }
    Some(out)
}

fn decode_png(bytes: &[u8]) -> Option<Image> {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let buf_len = reader.output_buffer_size()?;
    let mut buf = vec![0; buf_len];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width as usize;
    let h = info.height as usize;
    if w == 0 || h == 0 {
        return None;
    }
    let used = info.buffer_size();
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..used].to_vec(),
        png::ColorType::Rgb => {
            let src = &buf[..used];
            let mut out = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
            for (i, chunk) in src.chunks_exact(3).enumerate() {
                let o = i * 4;
                out[o] = chunk[0];
                out[o + 1] = chunk[1];
                out[o + 2] = chunk[2];
                out[o + 3] = 255;
            }
            out
        }
        png::ColorType::Grayscale => {
            let src = &buf[..used];
            let mut out = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
            for (i, g) in src.iter().enumerate() {
                let o = i * 4;
                out[o] = *g;
                out[o + 1] = *g;
                out[o + 2] = *g;
                out[o + 3] = 255;
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let src = &buf[..used];
            let mut out = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
            for (i, chunk) in src.chunks_exact(2).enumerate() {
                let o = i * 4;
                out[o] = chunk[0];
                out[o + 1] = chunk[0];
                out[o + 2] = chunk[0];
                out[o + 3] = chunk[1];
            }
            out
        }
        _ => return None,
    };
    Some(Image::new(w, h, rgba))
}

fn clear_black(c: &mut Canvas) {
    for px in c.pixels.chunks_exact_mut(4) {
        px.copy_from_slice(&[0, 0, 0, 255]);
    }
}

fn fill_rect(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
    c.rect(x, y, w, h, color);
}

fn blit_cover(c: &mut Canvas, img: &Image) {
    blit_dest(c, img, 0, 0, LOGIC_W, LOGIC_H);
}

fn blit_dest(c: &mut Canvas, img: &Image, dst_x: i32, dst_y: i32, dst_w: i32, dst_h: i32) {
    if img.w == 0 || img.h == 0 || dst_w <= 0 || dst_h <= 0 {
        return;
    }
    let cw = c.w as i32;
    let ch = c.h as i32;
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + dst_w).min(cw);
    let y1 = (dst_y + dst_h).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for dy in y0..y1 {
        let sy = ((dy - dst_y) as usize).saturating_mul(img.h) / dst_h as usize;
        let sy = sy.min(img.h - 1);
        for dx in x0..x1 {
            let sx = ((dx - dst_x) as usize).saturating_mul(img.w) / dst_w as usize;
            let sx = sx.min(img.w - 1);
            let si = (sy * img.w + sx) * 4;
            if img.pixels[si + 3] == 0 {
                continue;
            }
            let di = (dy as usize * c.w + dx as usize) * 4;
            c.pixels[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
        }
    }
}

fn blit_contain(c: &mut Canvas, img: &Image, box_x: i32, box_y: i32, box_w: i32, box_h: i32) {
    if img.w == 0 || img.h == 0 || box_w <= 0 || box_h <= 0 {
        return;
    }
    let iw = img.w as i32;
    let ih = img.h as i32;
    let (dw, dh) = if iw.saturating_mul(box_h) <= ih.saturating_mul(box_w) {
        let dh = box_h;
        let dw = iw.saturating_mul(box_h) / ih.max(1);
        (dw.max(1), dh)
    } else {
        let dw = box_w;
        let dh = ih.saturating_mul(box_w) / iw.max(1);
        (dw, dh.max(1))
    };
    let ox = box_x + (box_w - dw) / 2;
    let oy = box_y + (box_h - dh) / 2;
    blit_dest(c, img, ox, oy, dw, dh);
}

/// Blit the left `width` columns of `img` (progress-frame crop by real pixel width).
fn blit_cropped(c: &mut Canvas, img: &Image, dst_x: i32, dst_y: i32, width: i32) {
    if img.w == 0 || img.h == 0 || width <= 0 {
        return;
    }
    let copy_w = width.min(img.w as i32).min(CAMPAIGN_PROGRESS_MAX_W);
    let copy_h = (img.h as i32).min(CAMPAIGN_PROGRESS_H);
    let cw = c.w as i32;
    let ch = c.h as i32;
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + copy_w).min(cw);
    let y1 = (dst_y + copy_h).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for row in 0..(y1 - y0) {
        let sy = row as usize;
        if sy >= img.h {
            break;
        }
        let dy = (y0 + row) as usize;
        for col in 0..(x1 - x0) {
            let sx = (col + (x0 - dst_x)) as usize;
            if sx >= img.w {
                break;
            }
            let si = (sy * img.w + sx) * 4;
            if img.pixels[si + 3] == 0 {
                continue;
            }
            let dx = (x0 + col) as usize;
            let di = (dy * c.w + dx) * 4;
            c.pixels[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn country_assets_follow_index_and_ra2_shared_palette() {
        let (shp0, pal_y) = country_assets(0, "yuri");
        assert_eq!(shp0, "ls800ustates.shp");
        assert_eq!(pal_y, "mplsu.pal");
        let (shp9, pal9) = country_assets(9, "yuri");
        assert_eq!(shp9, "ls800yuri.shp");
        assert_eq!(pal9, "mpyls.pal");
        let (_, pal_ra2) = country_assets(5, "ra2");
        assert_eq!(pal_ra2, "mpls.pal");
        let (shp_hi, _) = country_assets(99, "yuri");
        assert_eq!(shp_hi, "ls800yuri.shp");
    }

    #[test]
    fn campaign_progress_width_clamps_and_scales_to_456() {
        assert_eq!(campaign_progress_width(0), 0);
        assert_eq!(campaign_progress_width(50), 228);
        assert_eq!(campaign_progress_width(100), 456);
        assert_eq!(campaign_progress_width(200), 456);
    }

    #[test]
    fn campaign_loading_stem_maps_allied_soviet_only() {
        assert_eq!(
            campaign_loading_stem("campaign/all01t.map").as_deref(),
            Some("ls800a01")
        );
        assert_eq!(
            campaign_loading_stem("SOV07SMD.MAP").as_deref(),
            Some("ls800s07")
        );
        assert_eq!(
            campaign_loading_stem("all12s.map").as_deref(),
            Some("ls800a12")
        );
        assert!(campaign_loading_stem("trn01t.map").is_none());
        assert!(campaign_loading_stem("xmp29u2.map").is_none());
    }

    #[test]
    fn campaign_text_keys_prefer_loadmsg_without_inventing_body() {
        let (t, b) = campaign_text_keys("all03u.map", "ra2");
        assert_eq!(t.as_deref(), Some("LoadMsg:ALL03"));
        assert_eq!(b.as_deref(), Some("LoadBrief:ALL03"));
        let (ty, by) = campaign_text_keys("sov02smd.map", "yuri");
        assert_eq!(ty.as_deref(), Some("LoadMsg:SOV02MD"));
        assert_eq!(by.as_deref(), Some("LoadBrief:SOV02MD"));
        let (tt, bt) = campaign_text_keys("trn01t.map", "ra2");
        assert_eq!(tt.as_deref(), Some("LoadMsg:TRN01"));
        assert!(bt.is_none());
    }

    #[test]
    fn seat_active_keeps_human_and_cpu_only() {
        let human = Seat {
            cpu: 0,
            country: 0,
            color: 0,
            start: 1,
            team: 1,
        };
        let closed = Seat::default();
        let ai = Seat {
            cpu: 2,
            country: 4,
            color: 1,
            start: 2,
            team: 0,
        };
        assert!(seat_active(0, human));
        assert!(!seat_active(1, closed));
        assert!(seat_active(1, ai));
    }

    #[test]
    fn accents_split_allied_soviet_yuri() {
        assert_eq!(accent_for_country(0), ALLIED_ACCENT);
        assert_eq!(accent_for_country(8), ALLIED_ACCENT);
        assert_eq!(accent_for_country(4), SOVIET_ACCENT);
        assert_eq!(accent_for_country(9), YURI_ACCENT);
    }

    fn skirmish_config() -> Config {
        Config {
            roots: vec![],
            profile: "yuri".into(),
            map: "load.map".into(),
            campaign: false,
            faction_pinned: false,
            faction: 0,
            speed: 6,
            direct: false,
            offscreen: false,
            frames: None,
            snapshot: None,
            script: None,
            setup: Setup::default(),
        }
    }

    #[test]
    fn loading_name_changes_only_the_local_label() {
        let mut cfg = skirmish_config();
        cfg.setup.rows[1].cpu = 2;
        let seed = cfg.match_seed();
        let countries = skirmish_countries(&cfg);
        for name in ["RERA2100042", "Test Pilot"] {
            let seats = collect_seats(&cfg, &HashMap::new(), 2, &Default::default(), name);
            assert_eq!(seats.len(), 2);
            assert_eq!(seats[0].name, name);
            assert_eq!(seats[1].name, CPU_LABELS[2]);
            assert_eq!(cfg.match_seed(), seed);
            assert_eq!(skirmish_countries(&cfg), countries);
        }
    }

    #[test]
    fn skirmish_countries_follow_match_seed_not_seat_row() {
        let mut cfg = skirmish_config();
        cfg.setup.seed = Some(77);
        cfg.setup.rows[0].country = crate::config::RANDOM_COUNTRY;
        cfg.setup.rows[1].country = crate::config::RANDOM_COUNTRY;
        let a = skirmish_countries(&cfg);
        let b = skirmish_countries(&cfg);
        assert_eq!(a, b);
        assert_ne!(a[0], crate::config::RANDOM_COUNTRY);
        assert!(a[0] < 10);
        assert!(a[1] < 10);
        // Not locked to seat index.
        let mut differed = false;
        for seed in 1..40u32 {
            cfg.setup.seed = Some(seed);
            let c = skirmish_countries(&cfg);
            if c[1] != 1 {
                differed = true;
                break;
            }
        }
        assert!(differed);
    }

    #[test]
    fn briefing_wrap_boxes_fit_cjk_latin_newline_and_long_word() {
        let adv = |ch: char| {
            if ch == ' ' {
                4
            } else if ch == '\n' || ch == '\r' {
                0
            } else if (ch as u32) > 0x7f {
                14
            } else {
                8
            }
        };
        // Skirmish 394×~46: CJK wraps by glyph (28 glyphs × 14px > 394).
        let skirmish = "这是一段会在遭遇战说明区域按像素宽度折行的中文加载简介文字";
        let sk = super::super::font::wrap_plain(skirmish, 394, adv);
        assert!(sk.len() >= 2, "expected CJK wrap inside 394, got {sk:?}");
        for line in &sk {
            let w: i32 = line.chars().map(adv).sum();
            assert!(w <= 394, "skirmish line wider than 394: {line:?} ({w})");
        }
        // ~46px / 15px line step → about 3 visible rows before the loading strip.
        assert!(
            sk.len() <= 3,
            "skirmish box holds about 3 lines, got {}",
            sk.len()
        );

        // Campaign 730×~70: preserve CSF newline; Latin wraps on words.
        let campaign =
            "任务目标：摧毁敌军基地。\nDestroy the enemy base before reinforcements arrive.";
        let camp = super::super::font::wrap_plain(campaign, 730, adv);
        assert!(camp.iter().any(|l| l.contains("摧毁")));
        assert!(camp.iter().any(|l| l.contains("Destroy")));
        assert!(
            camp.len() >= 2,
            "CSF newline must yield separate runs: {camp:?}"
        );

        // Overlong token splits per character inside the campaign width.
        let long = "A".repeat(200);
        let broken = super::super::font::wrap_plain(&long, 730, adv);
        assert!(broken.len() >= 2);
        for line in &broken {
            let w: i32 = line.chars().map(adv).sum();
            assert!(w <= 730, "long-word line wider than 730: {w}");
        }
    }

    #[test]
    fn empty_skirmish_draw_presents_without_art() {
        let screen = LoadingScreen {
            campaign: false,
            logic: RefCell::new(Canvas {
                labels: Default::default(),
                w: LOGIC_W as usize,
                h: LOGIC_H as usize,
                pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
            }),
            background: None,
            preview: None,
            map_label: "Test Map".into(),
            country_heading: "美國".into(),
            special_unit: String::new(),
            briefing: String::new(),
            loading_text: "加载中...".into(),
            accent: ALLIED_ACCENT,
            seats: vec![SeatLine {
                name: "Test Pilot".into(),
                color: crate::art::SeatPalette::default().0[0],
                team: "小队: --".into(),
                start: "位置: --".into(),
                local: true,
            }],
            title_art: None,
            mission_art: None,
            border_art: None,
            progress_frame: None,
            campaign_title: String::new(),
            campaign_briefing: String::new(),
            campaign_side: CampaignSide::Other,
        };
        let mut phys = Canvas::new();
        screen.draw(&mut phys, 37);
        // Local percent must paint into the logical buffer path (non-empty canvas).
        assert!(phys.pixels.iter().any(|b| *b != 0));
        screen.draw(&mut phys, 100);
    }

    #[test]
    fn campaign_draw_crops_progress_by_frame_width() {
        let mut frame_px = vec![0u8; 456 * 25 * 4];
        for px in frame_px.chunks_exact_mut(4) {
            px.copy_from_slice(&[200, 40, 40, 255]);
        }
        let screen = LoadingScreen {
            campaign: true,
            logic: RefCell::new(Canvas {
                labels: Default::default(),
                w: LOGIC_W as usize,
                h: LOGIC_H as usize,
                pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
            }),
            background: None,
            preview: None,
            map_label: "ALL01".into(),
            country_heading: String::new(),
            special_unit: String::new(),
            briefing: String::new(),
            loading_text: String::new(),
            accent: ALLIED_TEXT,
            seats: Vec::new(),
            title_art: None,
            mission_art: None,
            border_art: None,
            progress_frame: Some(Image::new(456, 25, frame_px)),
            campaign_title: "mission".into(),
            campaign_briefing: String::new(),
            campaign_side: CampaignSide::Allied,
        };
        let mut phys = Canvas::new();
        screen.draw(&mut phys, 25);
        assert_eq!(campaign_progress_width(25), 114);
        assert!(phys.pixels.iter().any(|b| *b != 0));
    }
}
