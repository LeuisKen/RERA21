//! Native right-side battlefield HUD: sidebar chrome, production, radar, menu.

mod cameo;
pub(crate) use cameo::new_construction_options;
mod clocks;
mod counter;
mod indicators;
mod notices;
mod panel;
pub(crate) use panel::{PanelCommand, PanelPage};
mod radar;
mod radar_events;
mod saved;
mod transmission;
pub(crate) use saved::SavedSidebar;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use cameo::{
    CameoRulesMeta, CameoStripOrder, TAB_DEFENSE, TAB_INFANTRY, TAB_STRUCTURES, TAB_VEHICLE,
    build_cameo_title, cameo_clock_frame, cameo_queue_overlay, cameo_status_word,
    clamp_cameo_page_offset, ensure_cameo_rules_meta, fallback_sort_key, guess_cameo_shp,
    normalize_type_id, quantity_label_offset, reconcile_catalog_items, resolve_cameo_shp_name,
    same_type_id, show_cameo_quantity, sort_key_for_card, status_label_offset, support_cameo_title,
    support_display_name,
};
use indicators::{PowerMeter, RadarCover, power_title};
pub(crate) use radar::camera_over;
use radar::{RadarScreen, RadarSources, VisionSnap};
use radar_events::{CUE_RADAR_EVENT, RadarEventState};

use rera21_assets::ini::Ini;
use rera21_assets::pal::{Palette, parse_csf};
use rera21_assets::shp::Shp;
#[cfg(test)]
use rera21_match::battle::UnitDto;
use rera21_match::battle::support::SupportView;
use rera21_match::battle::{
    BattleResponse, BridgeRepairCue, Card, Current, Power, QueueView, Request,
};
use rera21_match::mission::MissionStatus;

use crate::canvas::{Canvas, Image};
use crate::input::{Input, Mode};
use crate::library::Library;
use crate::terrain::Terrain;

const CANVAS_W: i32 = 1280;
const CANVAS_H: i32 = 960;
const BATTLE_W: i32 = 1112;
const SIDEBAR_W: i32 = 168;
const SIDEBAR_X: i32 = BATTLE_W;

/// Contract probe points for the top chrome pair (allied layout).
#[cfg(test)]
const BRIEFING_CONTRACT_X: i32 = 1145;
#[cfg(test)]
const BRIEFING_CONTRACT_Y: i32 = 35;
#[cfg(test)]
const OPTIONS_CONTRACT_X: i32 = 1234;
#[cfg(test)]
const OPTIONS_CONTRACT_Y: i32 = 34;
const DIPLO_FALLBACK_W: i32 = 72;
const DIPLO_FALLBACK_H: i32 = 24;
const OPT_FALLBACK_W: i32 = 72;
const OPT_FALLBACK_H: i32 = 24;
const CREDITS_FALLBACK_H: i32 = 28;

const CAMEO_COLUMNS: usize = 2;
const CAMEO_COLUMN_GAP: i32 = 3;
const CAMEO_ROW_GAP: i32 = 2;
const SIDEBAR_CARD_X: i32 = 22;
const SIDEBAR_CARD_Y: i32 = 1;
const PAGE_BUTTON_X: i32 = 38;
const PAGE_BUTTON_Y: i32 = 7;
/// Top left of the small map window inside the radar art.
const RADAR_WINDOW: (i32, i32) = (16, 1);
/// Margins of a transmission inside the radar art.
const FILM_INSET_LEFT: i32 = 13;
const FILM_INSET_RIGHT: i32 = 15;
const CAMEO_FALLBACK_W: i32 = 60;
const CAMEO_FALLBACK_H: i32 = 48;
const CREDITS_TEXT_LEFT: i32 = 15;
const CLOCK_TEXT_RIGHT: i32 = 10;
use crate::config::MAX_SPEED as SLIDER_MAX_SPEED;
const CUE_TAB: u32 = 114;
const CUE_ICON_FLASH: u32 = 115;

const COLOR_GOLD: [u8; 4] = [231, 216, 120, 255];
const COLOR_HOVER: [u8; 4] = [255, 240, 160, 255];
/// Cameo clock overlay opacity numerator/denominator (source α × 1/2).
const CLOCK_ALPHA_NUM: u16 = 1;
const CLOCK_ALPHA_DEN: u16 = 2;
// One line box for both scripts. The status uses a full ideograph, while
// the narrower production counter shares its background and vertical centre.
const CAMEO_STATUS_SIZE: u32 = 16;
const CAMEO_COUNT_SIZE: u32 = 12;
const CAMEO_BADGE_LINE: i32 = 17;
const TIP_FONT_SIZE: u32 = 15;
const TIP_PAD_X: i32 = 4;
const TIP_PAD_Y: i32 = 2;
const TIP_SHOW_DELAY: Duration = Duration::from_secs(1);
const TIP_HIDE_AFTER: Duration = Duration::from_secs(10);

const CHROME_NAMES: &[&str] = &[
    "credits.shp",
    "top.shp",
    "radar.shp",
    "radary.shp",
    "side1.shp",
    "side2.shp",
    "side2b.shp",
    "side3.shp",
    "addon.shp",
    "tab00.shp",
    "tab01.shp",
    "tab02.shp",
    "tab03.shp",
    "diplobtn.shp",
    "optbtn.shp",
    "repair.shp",
    "sell.shp",
    "r-up.shp",
    "r-dn.shp",
    "powerp.shp",
    "gclock2.shp",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SidebarReadout {
    Funds,
    Elapsed(u32),
    Both(u32),
}

impl SidebarReadout {
    pub(crate) fn for_seat(observer: bool, show_clock: bool, seconds: u32) -> Self {
        match (observer, show_clock) {
            (true, _) => Self::Elapsed(seconds),
            (false, true) => Self::Both(seconds),
            (false, false) => Self::Funds,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum BattleAlert {
    Base = 3,
    Harvester = 4,
    UnitLost = 7,
    UnitRepaired = 8,
    Infiltration = 9,
    BuildingCaptured = 10,
    StructureAbandoned = 15,
}

/// Right-side HUD with pause / menu overlays and production controls.
#[derive(Default)]
pub struct Hud {
    pub paused: bool,
    pub menu: bool,
    panel: panel::Panel,
    defeat_notices: Vec<(u8, String)>,
    notices: Vec<notices::Notice>,
    transmission: transmission::Queue,
    mission_revision: Option<u32>,
    pub return_to_menu: bool,
    pub(crate) active_tab: u8,
    page_offset: usize,
    catalog_tab_ready: bool,
    tab_held_by_cue: bool,
    assets: Option<HudAssets>,
    hits: Vec<HitRegion>,
    catalog_grid: Option<CatalogGrid>,
    // A repeated press before the next presentation must not cancel a new hold.
    pending_pause: HashSet<String>,
    tip: String,
    /// Last painted tip plate in canvas pixels; `None` while tip is hidden.
    tip_bounds: Option<(i32, i32, i32, i32)>,
    /// Stable hover identity (ignores live title text such as timers).
    tip_hover_id: TipHoverId,
    tip_hover_at: Option<Instant>,
    tip_shown_at: Option<Instant>,
    tip_last_pos: Option<(i32, i32)>,
    /// After click / 10s auto-hide: stay quiet until the pointer moves.
    tip_suppress: bool,
    /// Scripted capture time. Interactive play uses the monotonic clock.
    ui_clock: Option<Instant>,
    notice_epoch: Option<Instant>,
    icon_flashes: HashMap<String, u32>,
    last_cue_seq: u32,
    side: u8,
    /// Skirmish seat color index `0..7` by raw unit `side`; empty seats stay `None`.
    /// Absent / all-`None` keeps campaign radar greens and reds.
    seat_colors: [Option<u8>; 10],
    seat_palette: crate::art::SeatPalette,
    /// Small-map colour of civilian objects without a campaign house.
    civilian_dot: [u8; 4],
    campaign_ink: Option<[u8; 4]>,
    radar_screen: RadarScreen,
    radar_signal: Option<bool>,
    radar_sources: RadarSources,
    radar_cover: RadarCover,
    power_meter: PowerMeter,
    grid_caption: Option<(Power, String)>,
    /// Mission cue 55 radar alerts (dedupe / expiry / visibility).
    radar_events: RadarEventState,
    /// Support list keys cached only when the live list identity changes.
    support_keys: Vec<String>,
    target_prompt: bool,
    tactical_timers: clocks::Panel,
    support_order: Vec<usize>,
    /// Retained production strip order per sidebar tab (survivors keep seats).
    cameo_strips: CameoStripOrder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitKind {
    Briefing,
    Options,
    Repair,
    Sell,
    Tab(u8),
    PageUp,
    PageDown,
    Radar,
    Build {
        ready: bool,
        paused: bool,
        is_head: bool,
        queued: bool,
        quantity: usize,
        enabled: bool,
    },
    /// Sidebar support cameo by live list index; key resolved at click time.
    Support {
        index: usize,
        ready: bool,
        paused: bool,
        remaining: u32,
    },
    Consume,
}

#[derive(Clone, Debug)]
struct HitRegion {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    kind: HitKind,
    type_id: String,
    title: String,
    catch_all: bool,
}

/// Tip hover identity without per-frame `format!` / normalize allocations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum TipHoverId {
    #[default]
    None,
    Build(String),
    Support(usize),
    Other(i32, i32),
    Field(u32),
}

/// A press follows the control that was actually shown, not whichever
/// control later occupies the release pixel. Queue progress can change.
pub(crate) struct PressedControl {
    identity: TipHoverId,
    kind: std::mem::Discriminant<HitKind>,
    menu: bool,
}

impl PressedControl {
    /// Queue orders use the press edge. Other controls confirm on release.
    pub(crate) fn on_press(&self) -> bool {
        !self.menu && matches!(self.identity, TipHoverId::Build(_))
    }
}

struct ShpArt {
    w: i32,
    h: i32,
    frames: Vec<Image>,
    copies: Vec<Option<Box<[SheetSpan]>>>,
}

/// A decoded sidebar frame has immutable binary coverage. Keep only opaque
/// stretches. Clipped, translucent and fragmented frames use the normal blitter.
struct SheetSpan {
    row: u16,
    x: u16,
    len: u16,
}

fn sheet_spans(img: &Image) -> Option<Box<[SheetSpan]>> {
    if img.w == 0 || img.w > u16::MAX as usize || img.h > u16::MAX as usize {
        return None;
    }
    let mut runs = Vec::new();
    for (y, row) in img.pixels.chunks_exact(img.w * 4).enumerate() {
        let mut x = 0;
        while x < img.w {
            match row[x * 4 + 3] {
                0 => x += 1,
                255 => {
                    let start = x;
                    x += 1;
                    while x < img.w && row[x * 4 + 3] == 255 {
                        x += 1;
                    }
                    // Never spend more on indexing than the source plane.
                    if runs.len() >= img.pixels.len() / std::mem::size_of::<SheetSpan>() {
                        return None;
                    }
                    runs.push(SheetSpan {
                        row: y as u16,
                        x: start as u16,
                        len: (x - start) as u16,
                    });
                }
                _ => return None,
            }
        }
    }
    Some(runs.into_boxed_slice())
}

impl ShpArt {
    fn blit(&self, c: &mut Canvas, frame: usize, x: i32, y: i32) {
        let index = if frame < self.frames.len() { frame } else { 0 };
        let Some(img) = self.frames.get(index) else {
            return;
        };
        if let Some(Some(spans)) = self.copies.get(index)
            && x >= 0
            && y >= 0
            && x as usize + img.w <= c.w
            && y as usize + img.h <= c.h
        {
            let dst = y as usize * c.w + x as usize;
            for span in spans {
                let col = usize::from(span.x);
                let row = usize::from(span.row);
                let bytes = usize::from(span.len) * 4;
                let src = (row * img.w + col) * 4;
                let out = (dst + row * c.w + col) * 4;
                c.pixels[out..out + bytes].copy_from_slice(&img.pixels[src..src + bytes]);
            }
        } else {
            c.blit(img, x, y);
        }
    }
}

struct HudAssets {
    game_font: Option<counter::GameFont>,
    cameo_pal: Option<Palette>,
    unavailable: Option<Image>,
    sheets: HashMap<String, ShpArt>,
    // Each variant is loaded at first use, including negative lookups.
    cameos: [HashMap<String, Option<Image>>; 2],
    cameo_size: Option<(i32, i32)>,
    art_ini: Ini,
    rules_ini: Ini,
    message_delay: Duration,
    /// Lowercase CSF keys → localized strings (UIName / Name:… for cameos).
    csf: HashMap<String, String>,
    /// Rules + CSF derived cameo sort / hover labels; filled once per type id.
    cameo_meta: HashMap<String, CameoRulesMeta>,
    /// TXT_READY from the language table (English fallback when missing).
    ready_label: String,
    /// TXT_HOLD from the language table (English fallback when missing).
    hold_label: String,
}

impl Hud {
    /// None indicates a snapshot without authoritative radar state.
    pub(crate) fn set_radar_signal(&mut self, online: Option<bool>) {
        self.radar_signal = online;
    }

    /// Bind sidebar chrome / cameo sort side once at battle start (0 Allied, 1 Soviet, 2 Yuri).
    /// Opening faction owns the skin; capture / E1 must not retune chrome or strip order.
    pub fn set_side(&mut self, faction: u8) {
        let side = if faction > 2 { 0 } else { faction };
        if self.side != side {
            self.cameo_strips = CameoStripOrder::default();
            self.radar_cover = RadarCover::default();
            self.power_meter = PowerMeter::default();
            self.side = side;
            if let Some(numbers) = self.assets.as_mut().and_then(|a| a.game_font.as_mut()) {
                numbers.tint(sidebar_ink(side));
            }
        }
    }

    pub(crate) fn set_campaign_ink(&mut self, ink: [u8; 4]) {
        self.campaign_ink = Some(ink);
    }

    pub(crate) fn seat_ink(&self, side: u8) -> Option<[u8; 4]> {
        let index = self.seat_colors.get(usize::from(side)).copied().flatten()?;
        self.seat_palette.0.get(usize::from(index)).copied()
    }

    /// Bind minimap ownership colors by raw side for skirmish.
    /// Index is the unit `side` (`0..9`); value is palette index `0..7`; empty seats are `None`.
    pub fn set_seat_colors(&mut self, colors: [Option<u8>; 10]) {
        self.campaign_ink = None;
        let mut out = [None; 10];
        for (i, slot) in colors.into_iter().enumerate() {
            out[i] = slot.map(|c| c % (crate::art::PLAYER_COLORS.len() as u8));
        }
        self.seat_colors = out;
    }

    #[cfg(test)]
    /// Draw sidebar chrome, production, radar, mission tips, and menu overlay.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        state: &BattleResponse,
        input: &Input,
        speed: u32,
        land: &Terrain,
        cam: (i32, i32),
    ) {
        let _ = self.draw_battle(
            c,
            lib,
            state,
            input,
            speed,
            land,
            cam,
            None,
            SidebarReadout::Funds,
            None,
        );
    }

    /// Draw the sidebar and report a new radar opening (true) or closing (false).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_battle(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        state: &BattleResponse,
        input: &Input,
        speed: u32,
        land: &Terrain,
        cam: (i32, i32),
        hovered: Option<u32>,
        readout: SidebarReadout,
        owners: Option<(&rera21_match::battle::BattleSession, &crate::art::Art)>,
    ) -> Option<bool> {
        self.ensure_assets(lib);
        self.pending_pause.clear();
        self.hits.clear();
        self.catalog_grid = None;
        if self.menu {
            self.draw_panel(
                c,
                lib,
                input.hover,
                speed,
                owners.map(|(session, _)| session),
            );
            return None;
        }

        let BattleResponse::State {
            tick,
            units,
            credits,
            catalog,
            current,
            queues,
            power,
            vision,
            mission,
            support,
            ..
        } = state
        else {
            self.draw_fallback_strip(c);
            return None;
        };

        // Side is fixed at startup via `set_side`; never re-guess from live units.
        self.radar_events.animate(land.radar(), *tick);
        self.apply_mission_cues(mission, *tick);

        let sx = SIDEBAR_X;
        let credits_h = self.art_h("credits.shp", CREDITS_FALLBACK_H);
        let top_h = self.art_h("top.shp", 32);
        let now = self.ui_now();
        let radar_name = if self.side == 2 && self.sheet("radary.shp").is_some() {
            "radary.shp"
        } else {
            "radar.shp"
        };
        let radar_h = self.art_h(radar_name, 110);
        let side1_h = self.art_h("side1.shp", 48);
        let side2_h = self.art_h("side2.shp", 50).max(1);
        let side3_h = self.art_h("side3.shp", 24);

        let radar_y = credits_h + top_h;
        let sidebar_start_y = radar_y + radar_h;
        let first_repeater_y = sidebar_start_y + side1_h;
        let repeater_count = ((CANVAS_H - first_repeater_y - side3_h) / side2_h).max(0) as usize;
        let sidebar_end_y = first_repeater_y + side2_h * repeater_count as i32;
        let power_column_h = (sidebar_end_y - first_repeater_y).max(0);

        self.blit_sheet(c, "credits.shp", 0, sx, 0);
        self.blit_sheet(c, "top.shp", 0, sx, credits_h);

        let mission_offline = mission.as_ref().is_some_and(|m| m.radar_offline);
        let empty_rules = Ini::default();
        let rules = self
            .assets
            .as_ref()
            .map(|a| &a.rules_ini)
            .unwrap_or(&empty_rules);
        let available = !mission_offline
            && self
                .radar_signal
                .unwrap_or_else(|| self.radar_sources.online(units, power, rules));
        let frames = self.sheet(radar_name).map_or(0, |art| art.frames.len());
        let radar_change = self
            .radar_cover
            .update(available, frames, now)
            .then_some(available);
        let radar_live = self.radar_cover.live();
        self.blit_sheet(c, radar_name, self.radar_cover.frame, sx, radar_y);

        self.blit_sheet(c, "side1.shp", 0, sx, sidebar_start_y);
        for i in 0..repeater_count {
            let y = first_repeater_y + side2_h * i as i32;
            self.blit_sheet(c, "side2b.shp", 0, sx, y);
            self.blit_sheet(c, "side2.shp", 0, sx, y);
        }
        self.blit_sheet(c, "side3.shp", 0, sx, sidebar_end_y);
        self.blit_sheet(c, "addon.shp", 0, sx, sidebar_end_y + side3_h);

        let shown = owners.map_or(*credits, |(session, _)| session.displayed_credits());
        self.draw_credits_clock(c, credits_h, shown, readout);

        let film = film_window(sx, radar_y, self.art_w(radar_name, SIDEBAR_W), radar_h);
        let transmitting = self.draw_transmission(c, lib, film, now);
        let window = (sx + RADAR_WINDOW.0, radar_y + RADAR_WINDOW.1);
        self.radar_events.animate(land.radar(), *tick);
        if radar_live && !transmitting {
            let assets = self.assets.as_ref();
            let rules = assets.map_or(&empty_rules, |a| &a.rules_ini);
            let vision = vision.as_ref().map(|v| VisionSnap {
                width: v.width,
                height: v.height,
                revision: v.revision,
                bits: v.bits.packed(),
            });
            let scene = radar::Scene {
                window,
                land,
                units,
                owners,
                vision,
                tick: *tick,
                cam,
                rules,
                trim: sidebar_ink(self.side),
            };
            let (seats, palette, local) =
                (&self.seat_colors, &self.seat_palette, self.campaign_ink);
            let civilian = self.civilian_dot;
            self.radar_screen
                .draw(c, &scene, &self.radar_events, |side| match side {
                    3 => civilian,
                    _ => radar::seat_rgba(side, seats, palette, local),
                });
        }
        let (ppx, ppy) = side_power_pos(self.side);
        let column = (sx + ppx, first_repeater_y, power_column_h + ppy);
        self.draw_power_column(c, column, power, input.hover, now);
        if radar_live && !transmitting {
            self.push_hit(region(
                window.0,
                window.1,
                crate::terrain::radar::WINDOW.0,
                crate::terrain::radar::WINDOW.1,
                HitKind::Radar,
                "",
                "",
            ));
        } else {
            self.push_hit(region(
                film.0,
                film.1,
                film.2,
                film.3,
                HitKind::Consume,
                "",
                if available {
                    ""
                } else if mission_offline {
                    "雷达离线"
                } else {
                    "需要雷达/电力"
                },
            ));
        }

        let (dip_x, dip_y) = side_diplo_pos(self.side);
        let diplo_x = sx + dip_x;
        let diplo_y = credits_h + dip_y;
        let diplo_w = self.art_w("diplobtn.shp", DIPLO_FALLBACK_W).max(1);
        let diplo_h = self.art_h("diplobtn.shp", DIPLO_FALLBACK_H).max(1);
        let opt_x = diplo_x + diplo_w;
        let opt_w = self.art_w("optbtn.shp", OPT_FALLBACK_W).max(1);
        let opt_h = self.art_h("optbtn.shp", OPT_FALLBACK_H).max(1);
        let top_band_y = credits_h;
        let top_band_h = top_h.max(1);
        // Opaque SHP bounds clipped to the top strip — dead chrome must not claim briefing/options.
        let menu_box = clip_hit_to_band(
            visible_sheet_hit(
                self.sheet("diplobtn.shp"),
                0,
                diplo_x,
                diplo_y,
                diplo_w,
                diplo_h,
            ),
            sx,
            top_band_y,
            SIDEBAR_W,
            top_band_h,
        );
        let pause_box = clip_hit_to_band(
            visible_sheet_hit(self.sheet("optbtn.shp"), 0, opt_x, diplo_y, opt_w, opt_h),
            sx,
            top_band_y,
            SIDEBAR_W,
            top_band_h,
        );
        let menu_hot = point_in_box(input.hover, menu_box);
        let pause_hot = point_in_box(input.hover, pause_box);
        let diplo_frame = usize::from(menu_hot);
        let opt_frame = usize::from(pause_hot);
        self.blit_sheet(c, "diplobtn.shp", diplo_frame, diplo_x, diplo_y);
        self.blit_sheet(c, "optbtn.shp", opt_frame, opt_x, diplo_y);
        if menu_box.2 > 0 && menu_box.3 > 0 {
            self.push_hit(region(
                menu_box.0,
                menu_box.1,
                menu_box.2,
                menu_box.3,
                HitKind::Briefing,
                "",
                self.briefing_tip(),
            ));
        }
        if pause_box.2 > 0 && pause_box.3 > 0 {
            self.push_hit(region(
                pause_box.0,
                pause_box.1,
                pause_box.2,
                pause_box.3,
                HitKind::Options,
                "",
                self.panel_text("tip:optionsbutton", "选项"),
            ));
        }

        let (rx, ry) = side_repair_pos(self.side);
        let repair_x = sx + rx;
        let repair_y = sidebar_start_y + ry;
        let repair_frame = usize::from(matches!(input.mode, Mode::Repair));
        self.blit_sheet(c, "repair.shp", repair_frame, repair_x, repair_y);
        let repair_w = self.art_w("repair.shp", 30).max(1);
        let repair_h = self.art_h("repair.shp", 24).max(1);
        let sell_x = repair_x + repair_w;
        let sell_frame = usize::from(matches!(input.mode, Mode::Sell));
        self.blit_sheet(c, "sell.shp", sell_frame, sell_x, repair_y);
        let sell_w = self.art_w("sell.shp", 30).max(1);

        let support_list = support.as_ref().map(|s| s.as_ref()).unwrap_or(&[]);
        let has_catalog = !catalog.is_empty();
        let has_support = !support_list.is_empty();
        self.sync_support_cache(support_list);
        self.sync_active_tab(has_catalog, has_support);

        let tab_names = ["tab00.shp", "tab01.shp", "tab02.shp", "tab03.shp"];
        let tab_titles = ["建筑", "防御", "步兵", "载具"];
        let (tx0, ty0) = side_tab_pos(self.side);
        let tab_spacing = i32::from(self.side == 0);
        let tab0_h = self.art_h("tab00.shp", 22);
        let mut tab_x = sx + tx0;
        let tab_y = first_repeater_y - tab0_h + ty0;
        for i in 0..4u8 {
            let name = tab_names[i as usize];
            let frame = usize::from(self.active_tab == i);
            self.blit_sheet(c, name, frame, tab_x, tab_y);
            let tw = self.art_w(name, 36);
            let th = self.art_h(name, 22);
            self.push_hit(region(
                tab_x,
                tab_y,
                tw,
                th,
                HitKind::Tab(i),
                "",
                tab_titles[i as usize],
            ));
            tab_x += tw + tab_spacing;
        }

        let slots = 2 * repeater_count;
        let card_ox = sx + SIDEBAR_CARD_X;
        let card_oy = first_repeater_y + SIDEBAR_CARD_Y;
        let (cw, ch) = self.cameo_cell_size();
        let grid = CatalogGrid {
            first: self.hits.len(),
            slots,
            origin: (card_ox, card_oy),
            size: (cw, ch),
            tab: self.active_tab,
            page: self.page_offset,
        };
        self.layout_catalog(
            Some((c, lib)),
            grid,
            catalog,
            queues.as_deref(),
            current.as_deref(),
            support_list,
            *tick,
            owners.map(|(session, _)| session),
        );

        let can_page = has_catalog || (has_support && self.active_tab == TAB_DEFENSE);
        let pg_y = sidebar_end_y + PAGE_BUTTON_Y;
        let pg_dn_x = sx + PAGE_BUTTON_X;
        self.blit_sheet(c, "r-dn.shp", 0, pg_dn_x, pg_y);
        let dn_w = self.art_w("r-dn.shp", 24);
        let dn_h = self.art_h("r-dn.shp", 18);
        self.push_hit(region(
            pg_dn_x,
            pg_y,
            dn_w,
            dn_h,
            if can_page {
                HitKind::PageDown
            } else {
                HitKind::Consume
            },
            "",
            if can_page { "下翻" } else { "" },
        ));
        self.blit_sheet(c, "r-up.shp", 0, pg_dn_x + dn_w, pg_y);
        let up_w = self.art_w("r-up.shp", 24);
        self.push_hit(region(
            pg_dn_x + dn_w,
            pg_y,
            up_w,
            dn_h,
            if can_page {
                HitKind::PageUp
            } else {
                HitKind::Consume
            },
            "",
            if can_page { "上翻" } else { "" },
        ));

        // After slots so repair/sell win over overlapping empty cameo hits.
        self.push_hit(region(
            repair_x,
            repair_y,
            repair_w,
            repair_h,
            HitKind::Repair,
            "",
            "修理",
        ));
        self.push_hit(region(
            sell_x,
            repair_y,
            sell_w,
            repair_h,
            HitKind::Sell,
            "",
            "出售",
        ));

        self.push_hit(HitRegion {
            x: sx,
            y: 0,
            w: SIDEBAR_W,
            h: CANVAS_H,
            kind: HitKind::Consume,
            type_id: String::new(),
            title: String::new(),
            catch_all: true,
        });

        self.draw_tactical_timers(c, owners, mission.as_deref());
        if self.paused && !self.menu {
            c.text("PAUSED", 24, 24, 18, COLOR_GOLD);
        }

        // Hover outline always; tip text waits real-time delay / auto-hide.
        // Geometry only here — identity / title resolved inside update without
        // per-frame format, normalize, or title clone unless they actually change.
        let tip_geom = self
            .hit_at(input.hover.0, input.hover.1)
            .filter(|_| input.drag.is_none())
            .and_then(|h| {
                if h.catch_all || h.title.is_empty() {
                    None
                } else {
                    let edge = match h.kind {
                        HitKind::Build { .. } | HitKind::Support { .. } => {
                            Some(sidebar_ink(self.side))
                        }
                        HitKind::Consume
                        | HitKind::Radar
                        | HitKind::Briefing
                        | HitKind::Options => None,
                        _ => Some(COLOR_HOVER),
                    };
                    Some((h.x, h.y, h.w, h.h, edge))
                }
            });
        // The hover rim sits above the clock but below the status and count plates.
        if let Some((x, y, w, h, Some(ink))) = tip_geom {
            c.outline(x, y, w, h, ink);
        }
        self.draw_build_badges(c);
        if let Some((hx, hy, hw, hh, _)) = tip_geom {
            if self.panel.tooltips {
                self.update_hover_tip(c, input.hover, hx, hy, hw, hh);
            }
        } else if self.panel.tooltips
            && !self.menu
            && !self.paused
            && let Some(id) = hovered
            && let Ok(i) = units.binary_search_by_key(&id, |u| u.id)
            && units[i].hp > 0
            && let Some(key) = units[i].type_id.as_deref()
        {
            self.draw_field_tip(c, input.hover, id, key);
        } else {
            self.clear_hover_tip_state();
        }

        match &input.mode {
            Mode::Repair => c.text("REPAIR", BATTLE_W / 2 - 40, 8, 14, COLOR_GOLD),
            Mode::Sell => c.text("SELL", BATTLE_W / 2 - 24, 8, 14, COLOR_GOLD),
            Mode::Place(id) => {
                let label = format!("PLACE {id}");
                c.text(&label, 16, 8, 12, COLOR_GOLD);
            }
            Mode::AttackMove => c.text("ATTACK MOVE", BATTLE_W / 2 - 60, 8, 14, COLOR_GOLD),
            Mode::Normal | Mode::Support(_) | Mode::ChronoTarget { .. } => {}
        }
        radar_change
    }

    pub(crate) fn scroll_sidebar(&mut self, up: bool) {
        if up {
            self.page_offset = self.page_offset.saturating_sub(CAMEO_COLUMNS);
        } else {
            self.page_offset = self.page_offset.saturating_add(CAMEO_COLUMNS);
        }
    }

    pub(crate) fn begin_control(&mut self, x: i32, y: i32) -> Option<PressedControl> {
        if !self.menu && self.hits.is_empty() {
            self.seed_contract_hits();
        }
        let hit = self.hit_at(x, y).filter(|hit| !hit.catch_all)?;
        Some(PressedControl {
            identity: tip_hover_id_from(hit),
            kind: std::mem::discriminant(&hit.kind),
            menu: self.menu,
        })
    }

    pub(crate) fn still_over_control(&self, press: &PressedControl, x: i32, y: i32) -> bool {
        self.menu == press.menu
            && self.hit_at(x, y).is_some_and(|hit| {
                !hit.catch_all
                    && std::mem::discriminant(&hit.kind) == press.kind
                    && tip_hover_matches(&press.identity, hit)
            })
    }

    pub(crate) fn take_target_prompt(&mut self) -> bool {
        std::mem::take(&mut self.target_prompt)
    }

    /// Handle a left click on HUD / menu. May mutate modes, camera, speed, flags.
    #[allow(clippy::too_many_arguments)]
    pub fn click(
        &mut self,
        x: i32,
        y: i32,
        state: &BattleResponse,
        input: &mut Input,
        speed: &mut u32,
        land: &Terrain,
        cam: &mut (i32, i32),
    ) -> Option<Request> {
        input.hover = (x, y);
        if self.menu {
            self.panel_pointer("down", x, y, speed);
            match self.panel_pointer("up", x, y, speed) {
                PanelCommand::Resume => {
                    self.dismiss_panel();
                    self.paused = false;
                }
                PanelCommand::Leave => {
                    self.dismiss_panel();
                    self.return_to_menu = true;
                }
                _ => {}
            }
            return None;
        } else if self.hits.is_empty() {
            self.seed_contract_hits();
        }

        let hit = self.clicked_hit(x, y)?;
        self.handle_hit(&hit, state, input, speed, land, cam, x, y)
    }

    // A hit identifies the card that was presented. Multiple inputs can
    // change the production state before the next redraw.
    fn live_build<'a>(
        &self,
        state: &'a BattleResponse,
        type_id: &str,
    ) -> Option<(&'a Card, cameo::CameoQueueOverlay<'a>)> {
        let BattleResponse::State {
            catalog,
            queues,
            current,
            ..
        } = state
        else {
            return None;
        };
        let card = catalog.iter().find(|c| same_type_id(&c.type_id, type_id))?;
        if cameo::sidebar_tab(card.tab) != self.active_tab {
            return None;
        }
        let overlay = cameo_queue_overlay(
            queues.as_deref().unwrap_or_default(),
            current.as_deref(),
            self.active_tab,
            type_id,
        );
        Some((card, overlay))
    }

    pub fn right_click(
        &mut self,
        x: i32,
        y: i32,
        state: &BattleResponse,
        shift: bool,
        input: &mut Input,
    ) -> Option<Request> {
        input.hover = (x, y);
        if self.menu {
            return None;
        }
        if self.hits.is_empty() {
            self.seed_contract_hits();
        }
        let hit = self.clicked_hit(x, y)?;
        let HitKind::Build { .. } = hit.kind else {
            return None;
        };
        let type_id = hit.type_id;
        if type_id.is_empty() {
            return None;
        }

        let (_, overlay) = self.live_build(state, &type_id)?;
        if !overlay.is_head && overlay.queued_count == 0 {
            return None;
        }
        if self.pending_pause.contains(&type_id) {
            return None;
        }

        // In-progress head (not paused, not ready): pause this card only.
        if overlay.is_head && !overlay.paused && !overlay.head.map(|h| h.ready).unwrap_or(false) {
            self.pending_pause.insert(type_id.clone());
            return Some(Request::PauseBuild { type_id });
        }

        // Ready / paused / queued extras: cancel the matching type.
        if matches!(&input.mode, Mode::Place(id) if same_type_id(id, &type_id)) {
            input.mode = Mode::Normal;
        }
        if shift {
            Some(Request::CancelAllBuild { type_id })
        } else {
            Some(Request::CancelBuild {
                type_id: Some(type_id),
            })
        }
    }
}

impl Hud {
    pub(crate) fn last_alert(&self) -> Option<(i32, i32)> {
        self.radar_events.active().last().map(|a| (a.x, a.y))
    }

    /// Keyboard tab commands also pick up a completed structure, even on the
    /// current tab or when the ready button is scrolled out of view.
    /// Returns true only when starting a new placement gesture.
    pub(crate) fn tab_hotkey(
        &mut self,
        tab: u8,
        state: &BattleResponse,
        input: &mut Input,
    ) -> bool {
        let BattleResponse::State {
            catalog,
            queues,
            current,
            support,
            ..
        } = state
        else {
            return false;
        };
        let queues = queues.as_deref().unwrap_or_default();
        let current = current.as_deref();
        let has_support = support.as_deref().is_some_and(|items| !items.is_empty());
        if !(tab == TAB_DEFENSE && has_support)
            && !catalog
                .iter()
                .any(|c| cameo::card_visible(c, tab, queues, current))
        {
            return false;
        }
        self.sync_active_tab(!catalog.is_empty(), has_support);
        self.sidebar_command(crate::commands::Command::Tab(tab), input);
        if !matches!(tab, TAB_STRUCTURES | TAB_DEFENSE) || matches!(input.mode, Mode::Place(_)) {
            return false;
        }
        // The single-head view is only authoritative for snapshots without queues.
        let ready = if queues.is_empty() {
            current.filter(|head| head.ready)
        } else {
            queues
                .iter()
                .find(|q| q.tab == tab && q.head.ready)
                .map(|q| &q.head)
        };
        let Some(card) = ready.and_then(|head| {
            catalog
                .iter()
                .find(|c| c.tab == tab && same_type_id(&c.type_id, &head.type_id))
        }) else {
            return false;
        };
        self.pending_pause.remove(&card.type_id);
        Self::begin_placement(input, card.type_id.clone());
        true
    }

    fn begin_placement(input: &mut Input, type_id: String) {
        input.replace_selection([]);
        input.mode = Mode::Place(type_id);
    }

    pub(crate) fn sidebar_command(&mut self, cmd: crate::commands::Command, input: &mut Input) {
        use crate::commands::Command;
        match cmd {
            Command::ToggleSell | Command::ToggleRepair => {
                let mode = if cmd == Command::ToggleSell {
                    Mode::Sell
                } else {
                    Mode::Repair
                };
                if input.mode == mode {
                    input.mode = Mode::Normal;
                } else {
                    input.replace_selection([]);
                    input.mode = mode;
                }
            }
            Command::Tab(tab) if self.active_tab != tab => {
                self.active_tab = tab;
                self.page_offset = 0;
            }
            Command::SidebarUp | Command::SidebarDown => {
                self.scroll_sidebar(cmd == Command::SidebarUp)
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_hit(
        &mut self,
        hit: &HitRegion,
        state: &BattleResponse,
        input: &mut Input,
        _speed: &mut u32,
        land: &Terrain,
        cam: &mut (i32, i32),
        x: i32,
        y: i32,
    ) -> Option<Request> {
        match hit.kind {
            HitKind::Briefing => {
                self.show_panel(self.briefing_page());
                None
            }
            HitKind::Options => {
                self.show_panel(PanelPage::Options);
                None
            }
            HitKind::Repair | HitKind::Sell | HitKind::Tab(_) => {
                use crate::commands::Command;
                self.sidebar_command(
                    match hit.kind {
                        HitKind::Tab(n) => Command::Tab(n),
                        HitKind::Repair => Command::ToggleRepair,
                        _ => Command::ToggleSell,
                    },
                    input,
                );
                None
            }
            HitKind::PageUp | HitKind::PageDown => {
                self.scroll_sidebar(hit.kind == HitKind::PageUp);
                None
            }
            HitKind::Radar => {
                if self.radar_cover.live()
                    && self.radar_signal != Some(false)
                    && let Some(spot) = self.radar_spot(land, x, y)
                {
                    *cam = radar::camera_over(land, spot.cell);
                }
                None
            }
            HitKind::Build { .. } => {
                let type_id = hit.type_id.clone();
                let (card, overlay) = self.live_build(state, &type_id)?;
                self.pending_pause.remove(&type_id);
                let ready = overlay.is_head && overlay.head.is_some_and(|h| h.ready);
                if ready {
                    Self::begin_placement(input, type_id);
                    return None;
                }
                // Start / resume leaves placement (ready card re-enters Place later).
                if matches!(input.mode, Mode::Place(_)) {
                    input.mode = Mode::Normal;
                }
                if !card.enabled && !(overlay.is_head && overlay.paused) {
                    return None;
                }
                Some(Request::Build { type_id })
            }
            HitKind::Support {
                index,
                ready,
                paused,
                remaining,
            } => {
                // Snapshot gate first; live state.support validates key + availability.
                if !(ready && !paused && remaining == 0) {
                    return None;
                }
                let BattleResponse::State {
                    support: Some(items),
                    ..
                } = state
                else {
                    return None;
                };
                let item = items.get(index)?;
                // Refuse when list order drifted since the last draw cache refresh.
                if self.support_keys.get(index).map(String::as_str) != Some(item.key.as_str()) {
                    return None;
                }
                if !(item.ready && !item.paused && item.remaining == 0) {
                    return None;
                }
                self.target_prompt = true;
                input.mode = Mode::Support(item.key.clone());
                None
            }
            HitKind::Consume => None,
        }
    }

    fn seed_contract_hits(&mut self) {
        self.hits.clear();
        self.catalog_grid = None;
        // Allied fallback strip: (1145,35) briefing, (1234,34) options — sprite-sized, not half-sidebar.
        let (dip_x, dip_y) = side_diplo_pos(0);
        let diplo_x = SIDEBAR_X + dip_x;
        let diplo_y = CREDITS_FALLBACK_H + dip_y;
        self.push_hit(region(
            diplo_x,
            diplo_y,
            DIPLO_FALLBACK_W,
            DIPLO_FALLBACK_H,
            HitKind::Briefing,
            "",
            self.briefing_tip(),
        ));
        self.push_hit(region(
            diplo_x + DIPLO_FALLBACK_W,
            diplo_y,
            OPT_FALLBACK_W,
            OPT_FALLBACK_H,
            HitKind::Options,
            "",
            self.panel_text("tip:optionsbutton", "选项"),
        ));
        self.push_hit(HitRegion {
            x: SIDEBAR_X,
            y: 0,
            w: SIDEBAR_W,
            h: CANVAS_H,
            kind: HitKind::Consume,
            type_id: String::new(),
            title: String::new(),
            catch_all: true,
        });
    }

    /// Read the painted controls only for explicit automation snapshots.
    pub(crate) fn report_controls(&self) -> serde_json::Value {
        let (ready_label, hold_label) = self
            .assets
            .as_ref()
            .map(|a| (a.ready_label.as_str(), a.hold_label.as_str()))
            .unwrap_or(("READY", "HOLD"));
        let cards: Vec<_> = self
            .hits
            .iter()
            .filter_map(|h| {
                let HitKind::Build {
                    ready,
                    paused,
                    is_head,
                    queued,
                    quantity,
                    enabled,
                } = h.kind
                else {
                    return None;
                };
                Some(serde_json::json!({
                    "type": h.type_id,
                    "name": h.title,
                    "label": h.title.lines().next().unwrap_or(""),
                    "center": [h.x + h.w / 2, h.y + h.h / 2],
                    "ready": ready,
                    "paused": paused,
                    "head": is_head,
                    "queued": queued,
                    "quantity": quantity,
                    "enabled": enabled
                }))
            })
            .collect();
        serde_json::json!({
            "dialog": self.panel_report(),
            "tab": self.active_tab,
            "side": self.side,
            "ready_label": ready_label,
            "hold_label": hold_label,
            "radar": {
                "frame": self.radar_cover.frame,
                "transitioning": self.radar_cover.transitioning(),
                "live": self.radar_cover.live()
            },
            "power": {
                "red_yellow_green": self.power_meter.counts(),
                "highlighted": self.power_meter.highlighted
            },
            "cards": cards,
            "tip": self.tip,
            "tip_bounds": self.tip_bounds.map(|(x, y, w, h)| vec![x, y, w, h])
        })
    }

    fn push_hit(&mut self, hit: HitRegion) {
        self.hits.push(hit);
    }

    pub(crate) fn set_capture_time(&mut self, time: Instant) {
        self.ui_clock = Some(time);
    }

    pub(crate) fn ui_now(&self) -> Instant {
        self.ui_clock.unwrap_or_else(Instant::now)
    }

    pub(crate) fn clear_hover_tip_state(&mut self) {
        self.tip.clear();
        self.tip_bounds = None;
        self.tip_hover_id = TipHoverId::None;
        self.tip_hover_at = None;
        self.tip_shown_at = None;
        self.tip_last_pos = None;
        self.tip_suppress = false;
    }

    // A move and button press can arrive between presentations. Anchor dismissal
    // to the clicked control so the next draw doesn't rearm its tooltip.
    fn clicked_hit(&mut self, x: i32, y: i32) -> Option<HitRegion> {
        let hit = self.hit_at(x, y).cloned();
        self.tip.clear();
        self.tip_bounds = None;
        self.tip_shown_at = None;
        self.tip_last_pos = Some((x, y));
        if let Some(h) = hit
            .as_ref()
            .filter(|h| !tip_hover_matches(&self.tip_hover_id, h))
        {
            self.tip_hover_id = tip_hover_id_from(h);
        }
        self.tip_suppress = true;
        hit
    }

    /// Only a target from the current visible battlefield can arm a name.
    /// A moving target can change under a stationary pointer.
    fn draw_field_tip(&mut self, c: &mut Canvas, hover: (i32, i32), id: u32, key: &str) {
        let next = TipHoverId::Field(id);
        let changed = (self.tip_hover_id != next).then_some(next);
        if !self.tip_ready(hover, changed) {
            return;
        }
        if self.tip.is_empty() {
            let Some(a) = self.assets.as_ref() else {
                return;
            };
            self.tip = cameo::techno_display_name(Some(&a.rules_ini), Some(&a.csf), key);
            if self.tip.is_empty() {
                self.tip_suppress = true;
                return;
            }
        }
        let face = self.assets.as_ref().and_then(|a| a.game_font.as_ref());
        let panel = TextPanel::new(&self.tip, face);
        self.tip_bounds = Some(panel.pointer(
            c,
            hover,
            BATTLE_W,
            crate::game::BAR_Y0,
            sidebar_ink(self.side),
        ));
    }

    fn tip_ready(&mut self, hover: (i32, i32), new_id: Option<TipHoverId>) -> bool {
        let now = self.ui_now();
        let moved = self.tip_last_pos != Some(hover);
        // Pointer move or new control restarts the real-time delay / hide window.
        if moved || new_id.is_some() {
            self.tip_suppress = false;
            self.tip_last_pos = Some(hover);
            if let Some(id) = new_id {
                self.tip_hover_id = id;
            }
            self.tip_hover_at = Some(now);
            self.tip_shown_at = None;
            self.tip.clear();
            self.tip_bounds = None;
        }

        if self.tip_suppress {
            return false;
        }

        let hover_at = self.tip_hover_at.unwrap_or(now);
        if now.saturating_duration_since(hover_at) < TIP_SHOW_DELAY {
            return false;
        }

        let shown_at = match self.tip_shown_at {
            Some(t) => t,
            None => {
                self.tip_shown_at = Some(now);
                now
            }
        };
        if now.saturating_duration_since(shown_at) >= TIP_HIDE_AFTER {
            self.tip.clear();
            self.tip_bounds = None;
            self.tip_shown_at = None;
            self.tip_suppress = true;
            return false;
        }

        true
    }

    fn update_hover_tip(
        &mut self,
        c: &mut Canvas,
        hover: (i32, i32),
        hx: i32,
        hy: i32,
        hw: i32,
        hh: i32,
    ) {
        let new_id = match self.hit_at(hover.0, hover.1) {
            Some(h) if !h.catch_all && !h.title.is_empty() => {
                if tip_hover_matches(&self.tip_hover_id, h) {
                    None
                } else {
                    Some(tip_hover_id_from(h))
                }
            }
            _ => Some(TipHoverId::None),
        };
        if !self.tip_ready(hover, new_id) {
            return;
        }
        // Title may refresh (support timer) without resetting the stay window.
        // Clone only when the visible text actually changes.
        let title_update = match self.hit_at(hover.0, hover.1) {
            Some(h) if !h.catch_all && !h.title.is_empty() => {
                if self.tip == h.title {
                    None
                } else {
                    Some(h.title.clone())
                }
            }
            _ => {
                self.clear_hover_tip_state();
                return;
            }
        };
        if let Some(title) = title_update {
            self.tip = title;
        }
        let face = self.assets.as_ref().and_then(|a| a.game_font.as_ref());
        let panel = TextPanel::new(&self.tip, face);
        let ink = sidebar_ink(self.side);
        self.tip_bounds = Some(match self.tip_hover_id {
            TipHoverId::Build(_) | TipHoverId::Support(_) => {
                // Card tips follow the slot even if the cursor moves within it.
                let x = (hx + hw - 5).clamp(0, CANVAS_W - panel.w);
                let y = (hy + hh - 5).clamp(0, CANVAS_H - panel.h);
                panel.draw(c, x, y, ink)
            }
            _ => panel.pointer(c, hover, CANVAS_W, CANVAS_H, ink),
        });
    }

    fn hit_at(&self, x: i32, y: i32) -> Option<&HitRegion> {
        // Prefer production cards over repair/sell when tiny chrome overlaps cameos;
        // repair/sell still beat empty Consume slots.
        let mut best: Option<&HitRegion> = None;
        let mut best_rank = 0u8;
        for hit in self.hits.iter().rev() {
            if !contains(hit, x, y) {
                continue;
            }
            let rank = hit_priority(hit);
            if best.is_none() || rank > best_rank {
                best = Some(hit);
                best_rank = rank;
            }
        }
        best
    }

    fn ensure_assets(&mut self, lib: &Library) {
        if self.assets.is_some() {
            return;
        }
        self.load_assets(lib, load_ini_chain(lib, lib.rules_ini_names()));
    }

    pub(crate) fn load_assets(&mut self, lib: &Library, rules_ini: Ini) {
        self.notices.clear();
        self.transmission = transmission::Queue::default();
        self.mission_revision = None;
        self.notice_epoch = None;
        self.tactical_timers = clocks::Panel::default();
        self.radar_cover = RadarCover::default();
        self.radar_events.clear();
        self.radar_sources = RadarSources::default();
        self.power_meter = PowerMeter::default();
        self.grid_caption = None;
        self.radar_screen = RadarScreen::new(lib.uses_yuri_radar_events());
        let sidebar_pal = load_pal(lib, "sidebar.pal");
        let cameo_pal = load_pal(lib, "cameo.pal");
        let radar_pal = load_pal(lib, "radaryuri.pal");
        // Profile owns classic/md priority; missing names fall through the chain.
        let art_ini = load_ini_chain(lib, lib.art_ini_names());
        let csf = load_hud_csf(lib);
        let ready_label = cameo_status_word(Some(&csf), "TXT_READY", "READY");
        let hold_label = cameo_status_word(Some(&csf), "TXT_HOLD", "HOLD");
        self.radar_events
            .configure(lib.uses_yuri_radar_events(), &rules_ini);
        let mut sheets = HashMap::new();
        for name in CHROME_NAMES {
            let pal = if *name == "radary.shp" {
                radar_pal.as_ref().or(sidebar_pal.as_ref())
            } else {
                sidebar_pal.as_ref()
            };
            if let Some(mut art) = load_shp_art(lib, name, pal) {
                // Bake 0.5 source α once; draw path only blits cached frames.
                if *name == "gclock2.shp" {
                    for frame in &mut art.frames {
                        scale_image_alpha(frame, CLOCK_ALPHA_NUM, CLOCK_ALPHA_DEN);
                    }
                }
                art.copies = art.frames.iter().map(sheet_spans).collect();
                sheets.insert((*name).to_string(), art);
            }
        }
        if let Some(art) = load_shp_art(lib, "grfxtxt.shp", load_pal(lib, "grfxtxt.pal").as_ref()) {
            sheets.insert("grfxtxt.shp".into(), art);
        }
        self.seat_palette = crate::art::SeatPalette::resolve(&rules_ini);
        self.civilian_dot = crate::art::civilian_dot(&rules_ini).unwrap_or(radar::COLOR_NEUTRAL);
        self.assets = Some(HudAssets {
            game_font: lib
                .read("game.fnt")
                .ok()
                .and_then(|font| counter::GameFont::decode(font, sidebar_ink(self.side))),
            cameo_pal,
            unavailable: load_slot_mask(lib),
            sheets,
            cameos: Default::default(),
            cameo_size: None,
            art_ini,
            message_delay: notices::message_delay(rules_ini.get("AudioVisual", "MessageDelay")),
            rules_ini,
            csf,
            cameo_meta: HashMap::new(),
            ready_label,
            hold_label,
        });
    }

    pub(crate) fn announce_defeats(&mut self, sides: &[u8]) {
        self.defeat_notices.clear();
        for &side in sides {
            let name = self.skirmish_player_name(side);
            let template = self.panel_text("txt_player_defeated", "%s has been defeated!");
            let message = template.replacen("%s", name, 1);
            self.defeat_notices.push((side, message));
        }
    }

    pub(crate) fn draw_outcome(
        &self,
        c: &mut Canvas,
        result: u8,
        mission: bool,
        width: i32,
        height: i32,
    ) {
        use crate::menu::font;
        for (row, (side, message)) in self.defeat_notices.iter().enumerate() {
            let y = row as i32 * 18;
            if y >= height {
                break;
            }
            let w = font::line_width(message, 15).min(width - 4);
            let color = if *side == 0 {
                [255, 255, 0, 255]
            } else {
                radar::seat_rgba(
                    *side,
                    &self.seat_colors,
                    &self.seat_palette,
                    self.campaign_ink,
                )
            };
            c.rect(0, y, w + 4, 18, [0, 0, 0, 255]);
            font::label(c, message, 2, y, w, 15, false, color);
        }
        // The first pair belongs to missions. Multiplayer uses frames 2 and 3.
        let first = if mission { 0 } else { 2 };
        if let Some(image) = self
            .sheet("grfxtxt.shp")
            .and_then(|sheet| sheet.frames.get(first + usize::from(result)))
        {
            c.blit(
                image,
                (width - image.w as i32) / 2,
                (height - image.h as i32) / 2,
            );
            return;
        }
        let caption = match (mission, result) {
            (true, 0) => self.panel_text("txt_scenario_won", "Mission Accomplished"),
            (true, _) => self.panel_text("txt_scenario_lost", "Mission Failed"),
            (false, 0) => self.panel_text("txt_victorious", "Victory"),
            (false, _) => self.panel_text("txt_lost", "Game Over"),
        };
        crate::menu::font::label(
            c,
            caption,
            0,
            height / 2 - 16,
            width,
            32,
            true,
            [255, 255, 255, 255],
        );
    }

    fn sheet(&self, name: &str) -> Option<&ShpArt> {
        self.assets.as_ref()?.sheets.get(name)
    }

    fn cameo_status_labels(&self) -> (&str, &str) {
        self.assets
            .as_ref()
            .map_or(("READY", "HOLD"), |a| (&a.ready_label, &a.hold_label))
    }

    fn draw_build_badges(&self, c: &mut Canvas) {
        let (ready_word, hold_word) = self.cameo_status_labels();
        let font = self.assets.as_ref().and_then(|a| a.game_font.as_ref());
        for hit in &self.hits {
            let (ready, paused, count) = match hit.kind {
                HitKind::Build {
                    ready,
                    paused,
                    quantity,
                    is_head,
                    ..
                } => (
                    ready,
                    paused,
                    show_cameo_quantity(quantity, is_head).then_some(quantity),
                ),
                HitKind::Support { ready, paused, .. } => (ready, paused, None),
                _ => continue,
            };
            let status = if ready {
                Some(ready_word)
            } else {
                paused.then_some(hold_word)
            };
            if status.is_some() || count.is_some() {
                let slot = CameoSlot {
                    x: hit.x,
                    y: hit.y,
                    w: hit.w,
                    h: hit.h,
                    side: self.side,
                };
                slot.badges(c, status, count, font);
            }
        }
    }

    pub(crate) fn rules_ini(&self) -> Option<&Ini> {
        self.assets.as_ref().map(|a| &a.rules_ini)
    }

    fn art_w(&self, name: &str, fallback: i32) -> i32 {
        self.sheet(name).map(|a| a.w).unwrap_or(fallback)
    }

    fn art_h(&self, name: &str, fallback: i32) -> i32 {
        self.sheet(name).map(|a| a.h).unwrap_or(fallback)
    }

    fn blit_sheet(&self, c: &mut Canvas, name: &str, frame: usize, x: i32, y: i32) {
        let Some(art) = self.sheet(name) else {
            return;
        };
        art.blit(c, frame, x, y);
    }

    fn cameo_cell_size(&self) -> (i32, i32) {
        self.assets
            .as_ref()
            .and_then(|assets| assets.cameo_size)
            .unwrap_or((CAMEO_FALLBACK_W, CAMEO_FALLBACK_H))
    }

    fn sync_active_tab(&mut self, has_catalog: bool, has_support: bool) {
        if has_catalog {
            if !self.catalog_tab_ready {
                if !self.tab_held_by_cue {
                    self.active_tab = TAB_STRUCTURES;
                    self.page_offset = 0;
                }
                self.catalog_tab_ready = true;
            }
            return;
        }
        self.catalog_tab_ready = false;
        let allow_defense = has_support && self.active_tab == TAB_DEFENSE;
        if self.active_tab != TAB_INFANTRY && self.active_tab != TAB_VEHICLE && !allow_defense {
            self.active_tab = TAB_INFANTRY;
            self.page_offset = 0;
        }
        if !has_support {
            self.page_offset = 0;
        }
    }

    /// Refresh support key cache only when the live list identity changes.
    fn sync_support_cache(&mut self, support: &[SupportView]) {
        let same = self.support_keys.len() == support.len()
            && self
                .support_keys
                .iter()
                .zip(support.iter())
                .all(|(k, s)| k == &s.key);
        if same {
            return;
        }
        self.support_keys.clear();
        self.support_keys
            .extend(support.iter().map(|s| s.key.clone()));
        // Keep original indices for input dispatch, even when a shorter
        // recharge moves a later registration to the front of the strip.
        self.support_order.clear();
        self.support_order.extend(0..support.len());
        let assets = self.assets.as_ref();
        self.support_order.sort_by_cached_key(|&index| {
            let item = &support[index];
            let name = assets
                .map(|a| support_display_name(Some(&a.rules_ini), Some(&a.csf), &item.key))
                .unwrap_or_else(|| item.key.clone());
            (
                item.total,
                name.encode_utf16().collect::<Vec<_>>(),
                std::cmp::Reverse(index),
            )
        });
    }

    fn draw_fallback_strip(&mut self, c: &mut Canvas) {
        c.rect(SIDEBAR_X, 0, SIDEBAR_W, CANVAS_H, [32, 32, 40, 255]);
        c.text("HUD", SIDEBAR_X + 8, 12, 14, COLOR_GOLD);
        self.seed_contract_hits();
    }

    fn draw_credits_clock(
        &self,
        c: &mut Canvas,
        height: i32,
        credits: u32,
        readout: SidebarReadout,
    ) {
        let y = height / 2 - 3;
        let numbers = self.assets.as_ref().and_then(|a| a.game_font.as_ref());
        if let (SidebarReadout::Funds, Some(numbers)) = (readout, numbers) {
            numbers.draw(c, credits, SIDEBAR_X + SIDEBAR_W / 2, true);
            return;
        }
        let ink = sidebar_ink(self.side);
        let label = |canvas: &mut Canvas, text: &str, right: Option<i32>| {
            let left = |width| right.map_or(SIDEBAR_X + (SIDEBAR_W - width) / 2, |x| x - width);
            if let Some(font) = numbers {
                if let Some(width) = font.width(text) {
                    font.line(canvas, text, left(width), 2, ink);
                    return;
                }
            }
            canvas.text(text, left(text_width(text, 12)), y, 12, ink);
        };
        let text = match readout {
            SidebarReadout::Funds => credits.to_string(),
            SidebarReadout::Elapsed(seconds) => {
                let template = self
                    .assets
                    .as_ref()
                    .and_then(|a| a.csf.get("txt_time_format_hours"))
                    .map(String::as_str);
                observer_time(seconds, template)
            }
            SidebarReadout::Both(seconds) => {
                let clock = compact_time(seconds);
                let right = SIDEBAR_X + SIDEBAR_W - CLOCK_TEXT_RIGHT;
                if let Some(numbers) = numbers {
                    numbers.draw(c, credits, SIDEBAR_X + CREDITS_TEXT_LEFT, false);
                } else {
                    c.text(
                        &credits.to_string(),
                        SIDEBAR_X + CREDITS_TEXT_LEFT,
                        y,
                        12,
                        ink,
                    );
                }
                label(c, &clock, Some(right));
                return;
            }
        };
        label(c, &text, None);
    }

    /// The selected building's readout stays attached to its projected footprint
    /// when the pointer moves away. It has no hit region or hover delay.
    pub(crate) fn draw_structure_readout(
        &mut self,
        c: &mut Canvas,
        session: &rera21_match::battle::BattleSession,
        id: u32,
        poses: &[crate::motion::Pose],
        power: &Power,
        ink: [u8; 4],
    ) {
        use rera21_match::battle::StructureReadout;
        let Some(kind) = session.structure_readout(id) else {
            return;
        };
        let Some((fw, _)) = session.structure_size(id) else {
            return;
        };
        let Some(pose) = crate::input::pose_by_id(poses, id) else {
            return;
        };
        let Some(assets) = self.assets.as_ref() else {
            return;
        };
        let title = match kind {
            StructureReadout::Primary => {
                let key = if fw == 1 { "txt_pri" } else { "txt_primary" };
                assets.csf.get(key).map_or("主要", String::as_str)
            }
            StructureReadout::Grid => {
                if self
                    .grid_caption
                    .as_ref()
                    .is_none_or(|(previous, _)| previous != power)
                {
                    let format = assets.csf.get("txt_power_drain2").map(String::as_str);
                    let title = power_title(format, power).replace(['\r', '\n'], " ");
                    self.grid_caption = Some((power.clone(), title));
                }
                let Some((_, title)) = &self.grid_caption else {
                    return;
                };
                title.as_str()
            }
        };
        let panel = TextPanel::new(title, assets.game_font.as_ref());
        // The caption follows the projected object anchor. The artwork may
        // have an asymmetric foundation without moving the readout.
        let x = pose.x - panel.w / 2;
        let y = pose.y - panel.h + TIP_PAD_Y * 2;
        if x < BATTLE_W && x + panel.w > 0 && y < CANVAS_H && y + panel.h > 0 {
            panel.draw(c, x, y, ink);
        }
    }

    fn draw_power_column(
        &mut self,
        c: &mut Canvas,
        (x, y, height): (i32, i32, i32),
        power: &Power,
        hover: (i32, i32),
        now: Instant,
    ) {
        let Some(assets) = self.assets.as_ref() else {
            return;
        };
        let Some(art) = assets.sheets.get("powerp.shp") else {
            let label = format!("PWR {}/{}", power.output, power.drain);
            c.text(&label, x, y + height.max(0) / 2, 10, COLOR_GOLD);
            return;
        };
        if height <= 0 || art.frames.is_empty() {
            return;
        }
        self.power_meter.update(power, height, art.h.max(1), now);
        self.power_meter.draw(c, art, x, y, height);
        let w = art.w;
        if point_in_box(hover, (x, y, w, height)) {
            let format = assets.csf.get("txt_power_drain").map(String::as_str);
            let title = power_title(format, power);
            self.push_hit(region(x, y, w, height, HitKind::Consume, "", &title));
        }
    }

    /// Tab and paging commands can precede the next presentation. Refresh only
    /// the existing slots, using the same ordering and geometry as painting.
    pub(crate) fn sync_catalog_input(&mut self, state: &BattleResponse) {
        let Some(grid) = self.catalog_grid else {
            return;
        };
        if self.menu || (grid.tab, grid.page) == (self.active_tab, self.page_offset) {
            return;
        }
        let BattleResponse::State {
            catalog,
            queues,
            current,
            support,
            tick,
            ..
        } = state
        else {
            return;
        };
        let support = support.as_deref().unwrap_or_default();
        self.sync_support_cache(support);
        self.layout_catalog(
            None,
            grid,
            catalog,
            queues.as_deref(),
            current.as_deref(),
            support,
            *tick,
            None,
        );
    }

    fn set_slot(&mut self, at: usize, hit: HitRegion) {
        if at == self.hits.len() {
            self.push_hit(hit);
        } else {
            self.hits[at] = hit;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_catalog(
        &mut self,
        mut paint: Option<(&mut Canvas, &Library)>,
        grid: CatalogGrid,
        catalog: &[Card],
        queues: Option<&[QueueView]>,
        current: Option<&Current>,
        support: &[SupportView],
        tick: u32,
        session: Option<&rera21_match::battle::BattleSession>,
    ) {
        let CatalogGrid {
            first,
            slots,
            origin: (origin_x, origin_y),
            size: (cw, ch),
            ..
        } = grid;
        let support_items: &[SupportView] = if self.active_tab == TAB_DEFENSE {
            support
        } else {
            &[]
        };
        let tab = self.active_tab;
        // Non-empty `queues` owns tab state (multi-record same tab ok). Empty/absent keeps
        // legacy `current` fallback so other-tab current cannot paint onto recorded tabs.
        let queue_slice = queues.unwrap_or(&[]);
        let player_side = self.side;
        let items = {
            if let Some(assets) = self.assets.as_mut() {
                if assets.cameo_meta.is_empty() && !catalog.is_empty() {
                    self.cameo_strips = CameoStripOrder::default();
                }
                ensure_cameo_rules_meta(
                    &mut assets.cameo_meta,
                    &assets.rules_ini,
                    &assets.csf,
                    catalog,
                );
            }
            let meta = self.assets.as_ref().map(|a| &a.cameo_meta);
            reconcile_catalog_items(
                &mut self.cameo_strips,
                catalog,
                tab,
                queue_slice,
                current,
                |card| {
                    if let Some(map) = meta {
                        if let Some(entry) = map.get(&normalize_type_id(&card.type_id)) {
                            return sort_key_for_card(card, entry, player_side);
                        }
                    }
                    fallback_sort_key(card)
                },
            )
        };
        let total = support_items.len() + items.len();
        self.page_offset = clamp_cameo_page_offset(self.page_offset, total, slots, CAMEO_COLUMNS);
        self.catalog_grid = Some(CatalogGrid {
            tab,
            page: self.page_offset,
            ..grid
        });
        for slot in 0..slots {
            let col = (slot % CAMEO_COLUMNS) as i32;
            let row = (slot / CAMEO_COLUMNS) as i32;
            let x = origin_x + (CAMEO_COLUMN_GAP + i32::from(self.side != 0) + cw) * col;
            let y = origin_y + (CAMEO_ROW_GAP + ch) * row;
            let cell = CameoSlot {
                x,
                y,
                w: cw,
                h: ch,
                side: self.side,
            };
            let index = self.page_offset + slot;
            if index < support_items.len() {
                let key = self.support_order[index];
                let item = &support_items[key];
                if let Some((c, lib)) = paint.as_mut() {
                    self.blit_cameo_or_label(c, lib, &item.icon, false, x, y, cw, ch);
                    if !item.ready {
                        self.blit_cameo_clock(c, x, y, item.remaining, item.total);
                    }
                }
                self.set_slot(first + slot, self.support_hit(cell, key, item));
                continue;
            }
            let Some(item) = items.get(index - support_items.len()) else {
                self.set_slot(first + slot, region(x, y, cw, ch, HitKind::Consume, "", ""));
                continue;
            };
            let type_id = item.type_id.clone();
            let overlay = cameo_queue_overlay(queue_slice, current, tab, &type_id);
            let is_head = overlay.is_head;
            let paused = overlay.paused;
            let queued_count = overlay.queued_count;
            let ready = overlay.head.is_some_and(|h| h.ready);
            if let Some((c, lib)) = paint.as_mut() {
                let alternate = session.is_some_and(|s| s.veteran_cameo(&type_id));
                self.blit_cameo_or_label(c, lib, &type_id, alternate, x, y, cw, ch);
                if icon_flash_active(&mut self.icon_flashes, &type_id, tick) {
                    let flash = if tick & 4 == 0 {
                        [255, 240, 160, 110]
                    } else {
                        [255, 240, 160, 30]
                    };
                    c.rect(x, y, cw, ch, flash);
                }
                // The linked factory owns this slot until placement or delivery.
                // Disabled neighbours use the original mask, never the ready item.
                if !is_head && !item.enabled {
                    if let Some(mask) = self.assets.as_ref().and_then(|a| a.unavailable.as_ref()) {
                        c.blit(mask, x, y);
                    }
                }
                if let Some(h) = overlay.head.filter(|h| !h.ready) {
                    self.blit_cameo_clock(c, x, y, h.remaining, h.total);
                }
            }
            // Tip uses tech unlock, not queue-busy `enabled` (busy unlocked must not say 未解锁).
            let title = {
                let localized = self
                    .assets
                    .as_ref()
                    .and_then(|a| a.cameo_meta.get(&normalize_type_id(&type_id)))
                    .map(|m| m.name.as_str())
                    .filter(|n| !n.is_empty());
                let label = localized.unwrap_or(type_id.as_str());
                build_cameo_title(
                    label,
                    item.cost,
                    item.unlocked,
                    ready,
                    self.cameo_status_labels().0,
                )
            };
            self.set_slot(
                first + slot,
                HitRegion {
                    x,
                    y,
                    w: cw,
                    h: ch,
                    kind: HitKind::Build {
                        ready,
                        paused,
                        is_head,
                        queued: queued_count > 0,
                        quantity: queued_count,
                        enabled: item.enabled,
                    },
                    type_id,
                    title,
                    catch_all: false,
                },
            );
        }
    }

    fn support_hit(&self, cell: CameoSlot, index: usize, item: &SupportView) -> HitRegion {
        let CameoSlot {
            x, y, w: cw, h: ch, ..
        } = cell;
        let (ready_word, hold_word) = self.cameo_status_labels();
        let title = {
            let (rules, csf) = self
                .assets
                .as_ref()
                .map(|a| (&a.rules_ini, &a.csf))
                .map_or((None, None), |(r, c)| (Some(r), Some(c)));
            support_cameo_title(rules, csf, item, ready_word, hold_word)
        };
        // Index + availability only — key lives in the support cache, not per hit.
        HitRegion {
            x,
            y,
            w: cw,
            h: ch,
            kind: HitKind::Support {
                index,
                ready: item.ready,
                paused: item.paused,
                remaining: item.remaining,
            },
            type_id: String::new(),
            title,
            catch_all: false,
        }
    }

    /// Blit cached `gclock2.shp` progress frame (0.5 α baked at load). No solid rect fallback.
    fn blit_cameo_clock(&self, c: &mut Canvas, x: i32, y: i32, remaining: u32, total: u32) {
        if total == 0 {
            return;
        }
        let Some(art) = self.sheet("gclock2.shp") else {
            return;
        };
        if art.frames.is_empty() {
            return;
        }
        let frame = cameo_clock_frame(remaining, total, art.frames.len());
        if frame == 0 {
            return;
        }
        if let Some(img) = art.frames.get(frame) {
            c.blit(img, x, y);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_cameo_or_label(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        type_id: &str,
        alternate: bool,
        x: i32,
        y: i32,
        cw: i32,
        ch: i32,
    ) {
        let key = type_id.trim();
        if let Some(assets) = self.assets.as_mut().filter(|_| !key.is_empty()) {
            for variant in (0..=usize::from(alternate)).rev() {
                let cache = &mut assets.cameos[variant];
                let image = if let Some(slot) = cache.get(key) {
                    slot
                } else {
                    let name = if variant == 1 {
                        cameo::resolve_cameo_field(
                            &assets.art_ini,
                            &assets.rules_ini,
                            key,
                            "AltCameo",
                        )
                    } else {
                        resolve_cameo_shp_name(&assets.art_ini, &assets.rules_ini, key)
                            .or_else(|| guess_cameo_shp(key))
                    };
                    let decoded = name
                        .and_then(|file| load_shp_art(lib, &file, assets.cameo_pal.as_ref()))
                        .and_then(|sheet| sheet.frames.into_iter().next());
                    cache.entry(key.to_owned()).or_insert(decoded)
                };
                if let Some(img) = image {
                    assets
                        .cameo_size
                        .get_or_insert((img.w as i32, img.h as i32));
                    c.blit(img, x, y);
                    return;
                }
            }
        }
        draw_cameo_placeholder(c, type_id, x, y, cw, ch);
    }

    /// What the small map shows at a canvas position.
    pub(crate) fn radar_spot(&self, land: &Terrain, x: i32, y: i32) -> Option<radar::Spot> {
        let hit = self
            .hit_at(x, y)
            .filter(|hit| matches!(hit.kind, HitKind::Radar))?;
        self.radar_screen.spot(land, (x - hit.x, y - hit.y))
    }

    /// Blink one of the player's units on the small map.
    pub(crate) fn flash_dot(&mut self, id: u32, tick: u32) {
        self.radar_screen.flash(id, tick);
    }

    pub(crate) fn battle_alert(&mut self, kind: BattleAlert, x: i32, y: i32, tick: u32) -> bool {
        self.radar_events.notify(kind as u8, x, y, tick)
    }

    pub(crate) fn bridge_repair_alert(&mut self, cue: BridgeRepairCue) -> bool {
        cue.local_alert.is_some_and(|(x, y)| {
            self.radar_events
                .notify(BridgeRepairCue::EVENT_TYPE, x, y, cue.tick)
        })
    }

    fn apply_mission_cues(&mut self, mission: &Option<Box<MissionStatus>>, tick: u32) {
        // Rewind clears alerts and restores lower cue-seq consumption.
        if self.radar_events.note_tick(tick) {
            self.transmission = transmission::Queue::default();
            self.last_cue_seq = 0;
            self.radar_cover = RadarCover::default();
            self.power_meter = PowerMeter::default();
            self.radar_screen.clear();
        }
        // Live alerts also exist outside scripted missions.
        self.radar_events.expire(tick);
        let Some(mission) = mission else {
            self.last_cue_seq = 0;
            return;
        };
        for cue in &mission.cues {
            if cue.seq <= self.last_cue_seq {
                continue;
            }
            self.last_cue_seq = self.last_cue_seq.max(cue.seq);
            if cue.kind == 100 {
                if let Ok(slot) = cue.value.trim().parse::<usize>() {
                    self.transmission.push(slot);
                }
            } else if cue.kind == CUE_TAB {
                if let Some(tab) = parse_mission_tab_slot(&cue.value) {
                    self.active_tab = tab;
                    self.page_offset = 0;
                    self.tab_held_by_cue = true;
                }
            } else if cue.kind == CUE_ICON_FLASH {
                if let Some((type_id, until)) =
                    parse_mission_icon_flash(&cue.value, cue.duration, Some(cue.tick.max(tick)))
                {
                    self.icon_flashes.insert(type_id, until);
                }
            } else if cue.kind == CUE_RADAR_EVENT {
                let (Some(x), Some(y)) = (cue.x, cue.y) else {
                    continue;
                };
                // Original cue.tick as start_tick; age vs live battle tick.
                self.radar_events.ingest_cue(&cue.value, x, y, cue.tick);
            }
        }
    }
}

fn region(x: i32, y: i32, w: i32, h: i32, kind: HitKind, type_id: &str, title: &str) -> HitRegion {
    HitRegion {
        x,
        y,
        w,
        h,
        kind,
        type_id: type_id.to_string(),
        title: title.to_string(),
        catch_all: false,
    }
}

fn draw_cameo_placeholder(c: &mut Canvas, type_id: &str, x: i32, y: i32, cw: i32, ch: i32) {
    c.rect(x, y, cw, ch, [26, 26, 24, 255]);
    c.outline(x, y, cw, ch, [58, 58, 54, 255]);
    c.text(
        &truncate_label(type_id, 6),
        x + 2,
        y + ch / 2 - 4,
        10,
        COLOR_GOLD,
    );
}

fn sidebar_ink(side: u8) -> [u8; 4] {
    if side == 0 {
        [164, 210, 255, 255]
    } else {
        [255, 255, 0, 255]
    }
}

#[derive(Clone, Copy)]
struct CatalogGrid {
    first: usize,
    slots: usize,
    origin: (i32, i32),
    size: (i32, i32),
    tab: u8,
    page: usize,
}

#[derive(Clone, Copy)]
struct CameoSlot {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    side: u8,
}

impl CameoSlot {
    fn label_metrics<'a>(
        &self,
        label: &str,
        preferred: u32,
        count_x: Option<i32>,
        font: Option<&'a counter::GameFont>,
    ) -> (i32, u32, Option<&'a counter::GameFont>) {
        let max_width = (self.w - 4).max(0);
        let limit = count_x.map_or(max_width, |x| x - 6);
        if let Some(font) = font
            && let Some(width) = font.width(label)
            && width <= max_width
            && font.height() <= self.h - 2
        {
            return (width, font.height() as u32, Some(font));
        }
        let mut size = preferred;
        loop {
            let width = text_width(label, size);
            if width <= limit || size == 10 {
                return (width.min(max_width), size, None);
            }
            size -= 1;
        }
    }

    fn badges(
        &self,
        c: &mut Canvas,
        status: Option<&str>,
        count: Option<usize>,
        font: Option<&counter::GameFont>,
    ) {
        let line = font.map_or(CAMEO_BADGE_LINE, |f| f.height() + 1);
        let count_x = count.map(|n| {
            let mut digits = [0; usize::MAX.ilog10() as usize + 1];
            let label = queue_digits(n, &mut digits);
            let metrics = self.label_metrics(label, CAMEO_COUNT_SIZE, None, font);
            // Packed advances include the trailing blank column. A system
            // font measures only its own advance, so reserve that column too.
            let advance = metrics.0 + i32::from(metrics.2.is_none());
            let pos = quantity_label_offset(self.w, advance);
            self.badge(c, label, metrics, pos, line);
            pos.0
        });
        if let Some(label) = status {
            let metrics = self.label_metrics(label, CAMEO_STATUS_SIZE, count_x, font);
            let (ox, oy) = status_label_offset(self.w, self.h, metrics.0, line, count_x);
            if count_x.is_none_or(|x| oy > 1 || ox + metrics.0 + 4 <= x) {
                self.badge(c, label, metrics, (ox, oy), line);
            }
        }
    }

    fn badge(
        &self,
        c: &mut Canvas,
        label: &str,
        (tw, size, font): (i32, u32, Option<&counter::GameFont>),
        (ox, oy): (i32, i32),
        line: i32,
    ) {
        let tx = self.x + ox;
        let ty = self.y + oy + (line - size as i32) / 2;
        let left = (ox - 2).max(0);
        let right = (ox + tw + 2).min(self.w);
        let height = (line + 2).min(self.h + 1 - oy);
        c.rect(
            self.x + left,
            self.y + oy - 1,
            right - left,
            height,
            [0, 0, 0, 175],
        );
        let ink = sidebar_ink(self.side);
        if let Some(font) = font {
            font.line(c, label, tx, ty, ink);
        } else {
            crate::menu::font::label(c, label, tx, ty, tw, size, false, ink);
        }
    }
}

fn queue_digits(mut count: usize, digits: &mut [u8; usize::MAX.ilog10() as usize + 1]) -> &str {
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + (count % 10) as u8;
        count /= 10;
        if count == 0 {
            return std::str::from_utf8(&digits[start..]).expect("decimal digits are ASCII");
        }
    }
}

/// The same framed text appears at the pointer, at a card corner or above a
/// selected building. Keep measurement and drawing on the same font and spacing.
struct TextPanel<'a> {
    text: &'a str,
    face: Option<&'a counter::GameFont>,
    w: i32,
    h: i32,
}

impl<'a> TextPanel<'a> {
    fn new(text: &'a str, face: Option<&'a counter::GameFont>) -> Self {
        const MAX_WIDTH: i32 = 280 - TIP_PAD_X * 2;
        if let Some(face) = face
            && let Some((w, h)) = text.lines().try_fold((0i32, 0i32), |(w, h), line| {
                Some((w.max(face.width(line.trim())?), h + face.height() + 1))
            })
            && w <= MAX_WIDTH
            && h <= crate::game::BAR_Y0 - TIP_PAD_Y * 2
        {
            return Self {
                text,
                face: Some(face),
                w: w + TIP_PAD_X * 2,
                h: h + TIP_PAD_Y * 2,
            };
        }
        // A mod may supply localized text outside the installed glyph table.
        let (w, h) = crate::menu::font::measure_wrap(text, MAX_WIDTH, TIP_FONT_SIZE);
        Self {
            text,
            face: None,
            w: w.min(MAX_WIDTH) + TIP_PAD_X * 2,
            h: (h + TIP_PAD_Y * 2).min(crate::game::BAR_Y0),
        }
    }

    fn pointer(
        &self,
        c: &mut Canvas,
        hover: (i32, i32),
        right: i32,
        bottom: i32,
        ink: [u8; 4],
    ) -> (i32, i32, i32, i32) {
        let x = hover.0.clamp(0, right - self.w);
        let y = if hover.1 + 16 + self.h <= bottom {
            hover.1 + 16
        } else {
            (hover.1 - 16 - self.h).max(0)
        };
        self.draw(c, x, y, ink)
    }

    fn draw(&self, c: &mut Canvas, x: i32, y: i32, ink: [u8; 4]) -> (i32, i32, i32, i32) {
        c.labels.cover(x, y, self.w, self.h, c.w as i32);
        c.rect(x, y, self.w, self.h, [0, 0, 0, 255]);
        c.outline(x, y, self.w, self.h, ink);
        if let Some(face) = self.face {
            let mut row = y + TIP_PAD_Y;
            for line in self.text.lines() {
                face.line(c, line.trim(), x + TIP_PAD_X, row, ink);
                row += face.height() + 1;
            }
        } else {
            crate::menu::font::label_wrap(
                c,
                self.text,
                x + TIP_PAD_X,
                y + TIP_PAD_Y,
                self.w - TIP_PAD_X * 2,
                self.h - TIP_PAD_Y * 2,
                TIP_FONT_SIZE,
                ink,
            );
        }
        (x, y, self.w, self.h)
    }
}

fn scale_image_alpha(img: &mut Image, num: u16, den: u16) {
    if den == 0 {
        return;
    }
    for px in img.pixels.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        px[3] = ((a * num) / den) as u8;
    }
}

fn contains(hit: &HitRegion, x: i32, y: i32) -> bool {
    x >= hit.x && y >= hit.y && x < hit.x + hit.w && y < hit.y + hit.h
}

/// Stable tip identity — ignores live title text (cost / timer lines).
fn tip_hover_id_from(hit: &HitRegion) -> TipHoverId {
    match hit.kind {
        HitKind::Build { .. } => TipHoverId::Build(hit.type_id.clone()),
        HitKind::Support { index, .. } => TipHoverId::Support(index),
        _ => TipHoverId::Other(hit.x, hit.y),
    }
}

fn tip_hover_matches(id: &TipHoverId, hit: &HitRegion) -> bool {
    match (id, &hit.kind) {
        (TipHoverId::Build(stored), HitKind::Build { .. }) => same_type_id(stored, &hit.type_id),
        (TipHoverId::Support(stored), HitKind::Support { index, .. }) => *stored == *index,
        (TipHoverId::Other(x, y), kind)
            if !matches!(kind, HitKind::Build { .. } | HitKind::Support { .. }) =>
        {
            *x == hit.x && *y == hit.y
        }
        _ => false,
    }
}

fn point_in_box(p: (i32, i32), box_: (i32, i32, i32, i32)) -> bool {
    let (x, y, w, h) = box_;
    w > 0 && h > 0 && p.0 >= x && p.1 >= y && p.0 < x + w && p.1 < y + h
}

/// Hit box from opaque SHP pixels when readable; else full frame.
fn visible_sheet_hit(
    art: Option<&ShpArt>,
    frame: usize,
    draw_x: i32,
    draw_y: i32,
    fallback_w: i32,
    fallback_h: i32,
) -> (i32, i32, i32, i32) {
    let Some(art) = art else {
        return (draw_x, draw_y, fallback_w.max(1), fallback_h.max(1));
    };
    let img = art.frames.get(frame).or_else(|| art.frames.first());
    if let Some(img) = img {
        if let Some((min_x, min_y, max_x, max_y)) = opaque_bounds(img) {
            return (
                draw_x + min_x,
                draw_y + min_y,
                (max_x - min_x + 1).max(1),
                (max_y - min_y + 1).max(1),
            );
        }
    }
    (draw_x, draw_y, art.w.max(1), art.h.max(1))
}

fn opaque_bounds(img: &Image) -> Option<(i32, i32, i32, i32)> {
    if img.w == 0 || img.h == 0 || img.pixels.len() < img.w * img.h * 4 {
        return None;
    }
    let mut min_x = img.w;
    let mut min_y = img.h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut any = false;
    for y in 0..img.h {
        for x in 0..img.w {
            let a = img.pixels[(y * img.w + x) * 4 + 3];
            if a == 0 {
                continue;
            }
            any = true;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if !any {
        return None;
    }
    Some((min_x as i32, min_y as i32, max_x as i32, max_y as i32))
}

fn clip_hit_to_band(
    box_: (i32, i32, i32, i32),
    band_x: i32,
    band_y: i32,
    band_w: i32,
    band_h: i32,
) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = box_;
    let x0 = x.max(band_x);
    let y0 = y.max(band_y);
    let x1 = (x + w).min(band_x + band_w);
    let y1 = (y + h).min(band_y + band_h);
    if x1 <= x0 || y1 <= y0 {
        return (x0, y0, 0, 0);
    }
    (x0, y0, x1 - x0, y1 - y0)
}

fn hit_priority(hit: &HitRegion) -> u8 {
    if hit.catch_all {
        return 1;
    }
    match hit.kind {
        HitKind::Build { .. } | HitKind::Support { .. } => 5,
        HitKind::Repair | HitKind::Sell => 4,
        HitKind::Consume => 2,
        _ => 3,
    }
}

/// Transmissions fill the height of the radar art.
fn film_window(sx: i32, top: i32, radar_w: i32, radar_h: i32) -> (i32, i32, i32, i32) {
    let w = (radar_w - FILM_INSET_LEFT - FILM_INSET_RIGHT).max(1);
    (sx + FILM_INSET_LEFT, top, w, radar_h.max(1))
}

fn side_diplo_pos(side: u8) -> (i32, i32) {
    if side == 0 { (12, 4) } else { (14, 5) }
}

fn side_repair_pos(side: u8) -> (i32, i32) {
    if side == 0 { (20, 8) } else { (34, 7) }
}

fn side_tab_pos(side: u8) -> (i32, i32) {
    if side == 0 { (26, -3) } else { (20, -2) }
}

fn side_power_pos(side: u8) -> (i32, i32) {
    if side == 0 { (5, 2) } else { (0, 0) }
}

fn observer_time(seconds: u32, template: Option<&str>) -> String {
    let t = seconds.min(100 * 3600 - 1);
    let time = format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60);
    match template.and_then(|s| s.split_once("%02d:%02d:%02d")) {
        Some((prefix, suffix)) => format!("{prefix}{time}{suffix}"),
        None => time,
    }
}

fn compact_time(seconds: u32) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h}:{:02}:{:02}", m, s)
    } else {
        format!("{m}:{:02}", s)
    }
}

fn text_width(s: &str, size: u32) -> i32 {
    crate::menu::font::line_width(s, size)
}

fn truncate_label(s: &str, max: usize) -> String {
    let u = normalize_type_id(s);
    if u.chars().count() <= max {
        u
    } else {
        u.chars().take(max).collect()
    }
}

fn load_pal(lib: &Library, name: &str) -> Option<Palette> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Palette::parse(&bytes).ok()
}

/// Profile CSF for cameo UIName / Name:… labels.
/// Primary table wins; later files fill missing keys only.
fn load_hud_csf(lib: &Library) -> HashMap<String, String> {
    let files: &[&str] = if lib.uses_yuri_radar_events() {
        &["ra2md.csf", "ra2.csf", "stringtable00.csf"]
    } else {
        &["ra2.csf", "stringtable00.csf"]
    };
    let mut out = HashMap::new();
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
        absorb_csf_entries(&mut out, map);
    }
    out
}

/// Merge one CSF map into `out`: existing keys keep the primary value.
fn absorb_csf_entries(
    out: &mut HashMap<String, String>,
    map: impl IntoIterator<Item = (String, String)>,
) {
    for (k, v) in map {
        if v.is_empty() {
            continue;
        }
        out.entry(k.to_ascii_lowercase()).or_insert(v);
    }
}

fn load_ini_chain(lib: &Library, names: &[&str]) -> Ini {
    for name in names {
        if !lib.has(name) {
            continue;
        }
        if let Ok(bytes) = lib.read(name) {
            if let Ok(ini) = Ini::parse(&bytes) {
                return ini;
            }
        }
    }
    Ini::default()
}

fn load_slot_mask(lib: &Library) -> Option<Image> {
    if !lib.has("darken.shp") {
        return None;
    }
    let bytes = lib.read("darken.shp").ok()?;
    let shp = Shp::parse(&bytes).ok()?;
    let fr = shp.frame(0).ok()?;
    Some(slot_mask(&fr))
}

fn slot_mask(frame: &rera21_assets::shp::Frame) -> Image {
    let w = CAMEO_FALLBACK_W as usize;
    let h = CAMEO_FALLBACK_H as usize;
    let mut pixels = vec![0u8; w * h * 4];

    let fx = frame.x;
    let fy = frame.y;
    let fw = frame.width as i32;
    let fh = frame.height as i32;

    for sy in 0..h as i32 {
        let fy_src = sy - fy;
        if fy_src < 0 || fy_src >= fh {
            continue;
        }
        for sx in 0..w as i32 {
            let fx_src = sx - fx;
            if fx_src < 0 || fx_src >= fw {
                continue;
            }
            let idx = (fy_src * fw + fx_src) as usize;
            if frame.pixels.get(idx).is_some_and(|&index| index != 0) {
                pixels[(sy as usize * w + sx as usize) * 4 + 3] = 128;
            }
        }
    }
    Image::new(w, h, pixels)
}

fn load_shp_art(lib: &Library, name: &str, pal: Option<&Palette>) -> Option<ShpArt> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    let shp = Shp::parse(&bytes).ok()?;
    let pal = pal?;
    let mut frames = Vec::with_capacity(shp.frame_count());
    for i in 0..shp.frame_count() {
        let fr = shp.frame(i).ok()?;
        frames.push(frame_to_image(&fr, shp.width, shp.height, pal));
    }
    if frames.is_empty() {
        return None;
    }
    Some(ShpArt {
        copies: Vec::new(),
        w: shp.width as i32,
        h: shp.height as i32,
        frames,
    })
}

fn frame_to_image(
    fr: &rera21_assets::shp::Frame,
    sheet_w: usize,
    sheet_h: usize,
    pal: &Palette,
) -> Image {
    let w = sheet_w.max(1);
    let h = sheet_h.max(1);
    let mut pixels = vec![0u8; w * h * 4];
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

fn parse_mission_tab_slot(value: &str) -> Option<u8> {
    let t = value.trim();
    if t.len() != 1 {
        return None;
    }
    match t.as_bytes()[0] {
        b'0' => Some(0),
        b'1' => Some(1),
        b'2' => Some(2),
        b'3' => Some(3),
        _ => None,
    }
}

fn parse_mission_icon_flash(
    value: &str,
    duration: Option<u32>,
    tick: Option<u32>,
) -> Option<(String, u32)> {
    let t = value.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("<none>") {
        return None;
    }
    let type_id = normalize_type_id(t);
    if type_id.is_empty() {
        return None;
    }
    let dur = duration.filter(|&d| d > 0)?;
    let start = tick.unwrap_or(0);
    let until = start.saturating_add(dur);
    if until == 0 {
        return None;
    }
    Some((type_id, until))
}

fn icon_flash_active(flashes: &mut HashMap<String, u32>, type_id: &str, tick: u32) -> bool {
    let key = normalize_type_id(type_id);
    let Some(&until) = flashes.get(&key) else {
        return false;
    };
    if tick >= until {
        flashes.remove(&key);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::cameo::{TAB_AIRCRAFT, cameo_page_max_offset, sidebar_tab, type_in_tab_queues};
    use super::*;
    use crate::input::Input;
    use rera21_assets::map::Map;
    use rera21_match::battle::Power;
    use rera21_match::mission::MissionCue;
    use std::collections::BTreeMap;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    /// Arm wall-clock tip timing so tests do not sleep a real second.
    fn settle_hover_tip(
        hud: &mut Hud,
        canvas: &mut Canvas,
        lib: &Library,
        state: &BattleResponse,
        input: &Input,
        land: &Terrain,
    ) {
        let t0 = hud.ui_clock.unwrap_or_else(Instant::now);
        hud.ui_clock = Some(t0);
        hud.draw(canvas, lib, state, input, 4, land, (0, 0));
        assert!(
            hud.tip.is_empty(),
            "tip must stay hidden during the 1s delay"
        );
        hud.ui_clock = Some(t0 + TIP_SHOW_DELAY);
        *canvas = Canvas::new();
        hud.draw(canvas, lib, state, input, 4, land, (0, 0));
    }

    /// Slot count for the 8×8 chrome sheets produced by [`test_lib`].
    fn test_lib_cameo_slots() -> usize {
        let credits_h = CREDITS_FALLBACK_H;
        let top_h = 32;
        let radar_h = 8;
        let side1_h = 8;
        let side2_h = 8;
        let side3_h = 8;
        let first_repeater_y = credits_h + top_h + radar_h + side1_h;
        let repeater_count = ((CANVAS_H - first_repeater_y - side3_h) / side2_h).max(0) as usize;
        2 * repeater_count
    }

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
            push_u32(&mut bytes, rera21_assets::mix::hash_filename(name));
            push_u32(&mut bytes, rel);
            push_u32(&mut bytes, payload.len() as u32);
            rel = rel.saturating_add(payload.len() as u32);
        }
        for (_, payload) in files {
            bytes.extend_from_slice(payload);
        }
        bytes
    }

    fn write_bytes(path: &std::path::Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut f = File::create(path).unwrap();
        f.write_all(bytes).unwrap();
    }

    fn raw_shp(w: i16, h: i16, frames: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
        let header_end = 8 + frames.len() * 24;
        let mut payloads = Vec::new();
        for pixels in frames {
            let offset = (header_end + payloads.len()) as i32;
            // frame header
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&w.to_le_bytes());
            bytes.extend_from_slice(&h.to_le_bytes());
            bytes.push(1); // compression raw
            bytes.extend_from_slice(&[0, 0, 0]);
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&offset.to_le_bytes());
            payloads.extend_from_slice(pixels);
        }
        bytes.extend_from_slice(&payloads);
        bytes
    }

    fn solid_pal() -> Vec<u8> {
        let mut pal = vec![0u8; 768];
        // index 1 = yellow-ish (6-bit channels)
        pal[3] = 63;
        pal[4] = 56;
        pal[5] = 20;
        pal
    }

    fn temp_root(label: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!("rera21-hud-{}-{}-{}", label, std::process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_lib() -> (PathBuf, Library) {
        let root = temp_root("hud");
        let nested = td_mix(&[("c.ini", b"1")]);
        write_bytes(
            &root.join("language.mix"),
            &td_mix(&[("cache.mix", nested.as_slice())]),
        );
        write_bytes(
            &root.join("ra2.mix"),
            &td_mix(&[
                ("cache.mix", nested.as_slice()),
                ("load.mix", nested.as_slice()),
                ("local.mix", nested.as_slice()),
                ("neutral.mix", nested.as_slice()),
                ("conquer.mix", nested.as_slice()),
                ("generic.mix", nested.as_slice()),
                ("isogen.mix", nested.as_slice()),
                ("cameo.mix", nested.as_slice()),
            ]),
        );
        write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));

        let pal = solid_pal();
        write_bytes(&root.join("sidebar.pal"), &pal);
        write_bytes(&root.join("cameo.pal"), &pal);
        write_bytes(&root.join("isotem.pal"), &pal);
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );

        let px = vec![1u8; 8 * 8];
        let shp = raw_shp(8, 8, &[&px]);
        for name in [
            "side1.shp",
            "side2.shp",
            "side2b.shp",
            "side3.shp",
            "addon.shp",
            "tab00.shp",
            "tab01.shp",
            "tab02.shp",
            "tab03.shp",
            "repair.shp",
            "sell.shp",
            "r-up.shp",
            "r-dn.shp",
            "powerp.shp",
        ] {
            write_bytes(&root.join(name), &shp);
        }
        // Credits + top strip tall enough for contract probes (1145,35) / (1234,34).
        let credits_px = vec![1u8; 168 * CREDITS_FALLBACK_H as usize];
        write_bytes(
            &root.join("credits.shp"),
            &raw_shp(168, CREDITS_FALLBACK_H as i16, &[&credits_px]),
        );
        let top_px = vec![1u8; 168 * 32];
        write_bytes(&root.join("top.shp"), &raw_shp(168, 32, &[&top_px]));
        // Offline emblem frame 0 + blank online last frame.
        let radar_two = raw_shp(8, 8, &[&px, &px]);
        write_bytes(&root.join("radar.shp"), &radar_two);
        // Top chrome buttons: two frames (idle / hover-or-paused), real hit size.
        let btn_px = vec![1u8; (DIPLO_FALLBACK_W * DIPLO_FALLBACK_H) as usize];
        let diplo_two = raw_shp(
            DIPLO_FALLBACK_W as i16,
            DIPLO_FALLBACK_H as i16,
            &[&btn_px, &btn_px],
        );
        write_bytes(&root.join("diplobtn.shp"), &diplo_two);
        write_bytes(&root.join("optbtn.shp"), &diplo_two);
        // two-frame sell / repair / tabs feedback
        let two = raw_shp(8, 8, &[&px, &px]);
        write_bytes(&root.join("sell.shp"), &two);
        write_bytes(&root.join("repair.shp"), &two);
        for tab in ["tab00.shp", "tab01.shp", "tab02.shp", "tab03.shp"] {
            write_bytes(&root.join(tab), &two);
        }

        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        (root, lib)
    }

    fn empty_land(lib: &Library) -> Terrain {
        let map = Map {
            width: 4,
            height: 4,
            theater: "TEMPERATE".into(),
            local: [0, 0, 4, 4],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: Vec::new(),
        };
        Terrain::load(lib, "ra2", map).expect("terrain")
    }

    fn state_with(credits: u32, tick: u32, catalog: Vec<Card>) -> BattleResponse {
        BattleResponse::State {
            tick,
            winner: None,
            units: Box::new(vec![]),
            credits,
            queue: Box::new(vec![]),
            remaining: 0,
            stock: false,
            shots: Box::new(vec![]),
            impacts: None,
            catalog: Box::new(catalog),
            current: None,
            queues: None,
            power: Power {
                output: 200,
                drain: 50,
            },
            depleted: Box::new(vec![]),
            vision: None,
            mission: None,
            cargo: None,
            controls: None,
            deployed: None,
            support: None,
            descents: None,
        }
    }

    #[test]
    fn sheet_runs_preserve_transparency_clipping_and_frame_fallback() {
        let mut image = Image::new(12, 4, vec![]);
        for (i, pixel) in image.pixels.chunks_exact_mut(4).enumerate() {
            if (3..16).contains(&i) || i > 38 {
                pixel.copy_from_slice(&[i as u8, 29, 14, 255]);
            }
        }
        let mut faded = image.clone();
        faded.pixels[15] = 127;
        let frames = vec![image, faded];
        let sheet = ShpArt {
            w: 12,
            h: 4,
            copies: frames.iter().map(sheet_spans).collect(),
            frames,
        };
        assert!(sheet.copies[0].is_some() && sheet.copies[1].is_none());
        let mut a = Canvas::new();
        let mut b = Canvas::new();
        for (x, y, frame) in [
            (12, 17, 0),
            (130, 90, 1),
            (-3, 8, 0),
            (1277, 958, 0),
            (27, 14, 9),
        ] {
            a.blit(&sheet.frames[if frame == 1 { 1 } else { 0 }], x, y);
            sheet.blit(&mut b, frame, x, y);
            assert!(a.pixels == b.pixels);
        }
    }

    #[test]
    fn sidebar_clock_uses_elapsed_seconds_for_the_current_seat() {
        assert_eq!(
            SidebarReadout::for_seat(false, false, 95),
            SidebarReadout::Funds
        );
        assert_eq!(
            SidebarReadout::for_seat(false, true, 95),
            SidebarReadout::Both(95)
        );
        for show_clock in [false, true] {
            assert_eq!(
                SidebarReadout::for_seat(true, show_clock, 95),
                SidebarReadout::Elapsed(95)
            );
        }
        assert_eq!(compact_time(0), "0:00");
        assert_eq!(compact_time(95), "1:35");
        assert_eq!(compact_time(3600), "1:00:00");
        assert_eq!(observer_time(95, None), "00:01:35");
        assert_eq!(observer_time(3600, Some("[%02d:%02d:%02d]")), "[01:00:00]");
        assert_eq!(observer_time(360000, None), "99:59:59");
    }

    #[test]
    fn funds_and_observer_time_each_occupy_the_center_unless_both_are_requested() {
        for side in [0, 1, 2] {
            let hud = Hud {
                side,
                ..Hud::default()
            };
            let mut canvas = Canvas::new();
            let mut ink = |readout, credits| {
                canvas.rect(SIDEBAR_X, 0, SIDEBAR_W, CREDITS_FALLBACK_H, [0, 0, 0, 255]);
                hud.draw_credits_clock(&mut canvas, CREDITS_FALLBACK_H, credits, readout);
                let mut span = (SIDEBAR_W, 0);
                for y in 0..CREDITS_FALLBACK_H {
                    for x in 0..SIDEBAR_W {
                        let offset = (y * CANVAS_W + SIDEBAR_X + x) as usize * 4;
                        if canvas.pixels[offset..offset + 4] == sidebar_ink(side) {
                            span = (span.0.min(x), span.1.max(x));
                        }
                    }
                }
                span
            };
            let (x, right) = ink(SidebarReadout::Funds, 1000);
            assert!(x > 40 && x < SIDEBAR_W / 2 && right > SIDEBAR_W / 2 && right < 128);
            let observer = ink(SidebarReadout::Elapsed(65), 1000);
            assert_eq!(observer, ink(SidebarReadout::Elapsed(65), 0));
            assert!(observer.0 < x && observer.1 > right);
            let (left, end) = ink(SidebarReadout::Both(65), 1000);
            assert!(left < 32 && end > SIDEBAR_W - 32);
        }
    }

    #[test]
    fn sidebar_scroll_uses_rows_and_stops_at_the_top() {
        let mut hud = Hud::default();
        hud.scroll_sidebar(false);
        assert_eq!(hud.page_offset, CAMEO_COLUMNS);
        hud.scroll_sidebar(true);
        hud.scroll_sidebar(true);
        assert_eq!(hud.page_offset, 0);
    }

    #[test]
    fn pressing_one_control_does_not_activate_a_neighbour_or_replacement() {
        let mut hud = Hud::default();
        let press = hud.begin_control(1145, 35).expect("menu");
        assert!(!press.on_press());
        assert!(hud.still_over_control(&press, 1145, 35));
        assert!(!hud.still_over_control(&press, 1234, 34));
        hud.hits.clear();
        hud.push_hit(region(1130, 25, 30, 30, HitKind::Sell, "", ""));
        assert!(!hud.still_over_control(&press, 1145, 35));
    }

    #[test]
    fn top_chrome_opens_diplomacy_and_options() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = state_with(1000, 30, Vec::new());
        let mut hud = Hud::default();
        let mut input = Input::default();
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let mut canvas = Canvas::new();

        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let menu = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Briefing))
            .cloned()
            .expect("menu hit");
        assert_eq!(menu.title, "外交");
        assert!(
            contains(&menu, BRIEFING_CONTRACT_X, BRIEFING_CONTRACT_Y),
            "contract (1145,35) must stay inside the real menu hit"
        );
        assert!(
            hud.click(
                BRIEFING_CONTRACT_X,
                BRIEFING_CONTRACT_Y,
                &state,
                &mut input,
                &mut speed,
                &land,
                &mut cam
            )
            .is_none()
        );
        assert!(hud.menu);
        assert!(hud.paused);

        // Continue from overlay.
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        assert_eq!(hud.panel.page, PanelPage::Diplomacy);
        let cont_x = 1195;
        let cont_y = 915;
        assert!(
            hud.click(
                cont_x, cont_y, &state, &mut input, &mut speed, &land, &mut cam
            )
            .is_none()
        );
        assert!(!hud.menu);
        assert!(!hud.paused);

        // The other crest opens options.
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let pause = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Options))
            .cloned()
            .expect("options hit");
        assert_eq!(pause.title, "选项");
        assert!(
            contains(&pause, OPTIONS_CONTRACT_X, OPTIONS_CONTRACT_Y),
            "contract (1234,34) must stay inside the real options hit"
        );
        assert!(
            hud.click(
                OPTIONS_CONTRACT_X,
                OPTIONS_CONTRACT_Y,
                &state,
                &mut input,
                &mut speed,
                &land,
                &mut cam
            )
            .is_none()
        );
        assert!(hud.menu && hud.paused);
        assert_eq!(hud.panel.page, PanelPage::Options);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn top_chrome_gutter_does_not_claim_menu_or_pause() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = state_with(0, 0, Vec::new());
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        // Dead chrome beside the real buttons must not invent briefing/options ops.
        let gutter = hud
            .hit_at(SIDEBAR_X + 2, CREDITS_FALLBACK_H + 2)
            .expect("sidebar absorb");
        assert!(
            matches!(gutter.kind, HitKind::Consume),
            "gutter must consume, not briefing/options"
        );
        assert!(!matches!(gutter.kind, HitKind::Briefing | HitKind::Options));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn top_buttons_show_different_tooltips() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = state_with(0, 0, Vec::new());
        let mut hud = Hud::default();
        let mut input = Input::default();
        let mut canvas = Canvas::new();

        input.hover = (BRIEFING_CONTRACT_X, BRIEFING_CONTRACT_Y);
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert_eq!(hud.tip, "外交");

        input.hover = (OPTIONS_CONTRACT_X, OPTIONS_CONTRACT_Y);
        canvas = Canvas::new();
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert_eq!(hud.tip, "选项");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn seed_contract_hits_cover_both_dialog_probes() {
        let mut hud = Hud::default();
        hud.seed_contract_hits();
        assert!(matches!(
            hud.hit_at(BRIEFING_CONTRACT_X, BRIEFING_CONTRACT_Y)
                .map(|h| &h.kind),
            Some(HitKind::Briefing)
        ));
        assert!(matches!(
            hud.hit_at(OPTIONS_CONTRACT_X, OPTIONS_CONTRACT_Y)
                .map(|h| &h.kind),
            Some(HitKind::Options)
        ));
        assert!(
            matches!(
                hud.hit_at(SIDEBAR_X + 2, CREDITS_FALLBACK_H + 2)
                    .map(|h| &h.kind),
                Some(HitKind::Consume)
            ),
            "gutter beside buttons must not be briefing/options"
        );
    }

    #[test]
    fn speed_slider_and_explicit_abort_confirmation() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = state_with(0, 0, Vec::new());
        let mut hud = Hud::default();
        let mut input = Input::default();
        let mut cam = (0, 0);
        let mut speed = 4;
        let mut click = |hud: &mut Hud, speed: &mut u32, x, y| {
            hud.click(x, y, &state, &mut input, speed, &land, &mut cam)
        };
        for (x, y) in [
            (OPTIONS_CONTRACT_X, OPTIONS_CONTRACT_Y),
            (1195, 237),
            (455, 350),
        ] {
            let _ = click(&mut hud, &mut speed, x, y);
        }
        assert_eq!(hud.panel.page, PanelPage::Controls);
        assert_eq!(speed, 0);
        let _ = click(&mut hud, &mut speed, 649, 350);
        assert_eq!(speed, SLIDER_MAX_SPEED);
        for (x, y) in [(1195, 914), (1195, 336)] {
            let _ = click(&mut hud, &mut speed, x, y);
        }
        assert_eq!(hud.panel.page, PanelPage::Abort);
        assert!(!hud.return_to_menu);
        let _ = click(&mut hud, &mut speed, 1195, 238);
        assert!(hud.return_to_menu && !hud.menu);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_cameo_titles_mark_ready_and_disabled() {
        assert_eq!(
            build_cameo_title("GAPOWR", 600, true, true, "就绪"),
            "GAPOWR 就绪\n$600"
        );
        assert_eq!(
            build_cameo_title("GACNST", 0, false, false, "就绪"),
            "GACNST 未解锁"
        );
        assert_eq!(
            build_cameo_title("GAPOWR", 600, true, false, "就绪"),
            "GAPOWR\n$600"
        );
        // Unlocked + busy (enabled false in live catalog) must still show cost, not 未解锁.
        assert!(!build_cameo_title("GAPOWR", 600, true, false, "就绪").contains("未解锁"));
    }

    fn sample_rgba(canvas: &Canvas, x: i32, y: i32) -> [u8; 4] {
        let i = (y as usize * canvas.w + x as usize) * 4;
        [
            canvas.pixels[i],
            canvas.pixels[i + 1],
            canvas.pixels[i + 2],
            canvas.pixels[i + 3],
        ]
    }

    fn radar_building_unit() -> UnitDto {
        UnitDto {
            id: 1,
            side: 0,
            kind: 2,
            x: 30,
            y: 30,
            hp: 800,
            type_id: Some("GAAIRC".into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    #[test]
    fn native_mission_message_wraps_before_the_sidebar_and_keeps_timer() {
        let mut mission = mission_radar_offline(false);
        mission.texts = vec!["First line\n".to_owned() + &"long message ".repeat(35)];
        mission.timer_seconds = Some(90);
        let mut c = Canvas::new();
        c.labels.begin();
        let mut hud = Hud::default();
        mission.revision = 1;
        mission.draw_revision = 1;
        hud.post_mission_texts(Some(&mission));
        hud.advance_notices();
        hud.draw_notices(&mut c);
        hud.draw_tactical_timers(&mut c, None, Some(&mission));
        let mut overlay = crate::menu::font::Overlay::new(1280, 960);
        overlay.update(&c.labels);
        let frame = overlay.capture(&c);
        let bar = crate::game::BAR_Y0 as usize;
        let (mut message, mut timer) = (0, 0);
        for (y, row) in frame.pixels.chunks_exact(frame.w * 4).enumerate() {
            assert!(
                row[BATTLE_W as usize * 4..]
                    .chunks_exact(4)
                    .all(|p| p[..3] == [0; 3])
            );
            // The countdown is written in the player's color on the bottom edge.
            let written = row.chunks_exact(4).rposition(|p| p[1] > 125);
            if (bar - 20..bar).contains(&y) {
                timer += usize::from(written.is_some_and(|x| x > BATTLE_W as usize - 12));
            } else {
                message += usize::from(written.is_some());
            }
        }
        assert!(message > 16 && timer > 6, "{message} {timer}");
    }

    #[test]
    fn mission_continuation_rows_do_not_start_another_typewriter() {
        let mut m = mission_radar_offline(false);
        m.texts = vec!["one\ntwo".into()];
        m.revision = 1;
        m.draw_revision = 1;
        let mut hud = Hud::default();
        hud.post_mission_texts(Some(&m));
        assert_eq!(hud.notices.len(), 2);
        assert_eq!(hud.advance_notices(), 1);
    }

    #[test]
    fn repeated_mission_labels_post_once_per_action_and_expire_on_ui_time() {
        let mut m = mission_radar_offline(false);
        m.texts = vec!["orders".into()];
        m.revision = 1;
        let mut hud = Hud::default();
        let at = Instant::now();
        hud.set_capture_time(at);
        hud.post_mission_texts(Some(&m));
        assert!(hud.notices.is_empty());
        m.draw_revision = 1;
        hud.post_mission_texts(Some(&m));
        hud.post_mission_texts(Some(&m));
        assert_eq!(hud.notices.len(), 1);
        m.revision = 4;
        m.draw_revision = 3;
        m.texts
            .extend(["orders".into(), "orders".into(), "next".into()]);
        hud.post_mission_texts(Some(&m));
        assert_eq!(hud.notices.len(), 3);
        hud.set_capture_time(at + Duration::from_millis(8640));
        hud.advance_notices();
        assert_eq!(hud.notices.len(), 3);
        hud.set_capture_time(at + Duration::from_millis(8641));
        hud.advance_notices();
        hud.post_mission_texts(Some(&m));
        assert!(hud.notices.is_empty());
    }

    pub(super) fn mission_radar_offline(offline: bool) -> MissionStatus {
        MissionStatus {
            winner: None,
            timer_seconds: None,
            timer_label: None,
            texts: Vec::new(),
            revision: 0,
            draw_revision: 0,
            cues: Vec::new(),
            input_locked: false,
            chrono_white: 0,
            radar_offline: offline,
        }
    }

    fn mission_with_cues(cues: Vec<MissionCue>, offline: bool) -> MissionStatus {
        MissionStatus {
            winner: None,
            timer_seconds: None,
            timer_label: None,
            texts: Vec::new(),
            revision: 0,
            draw_revision: 0,
            cues,
            input_locked: false,
            chrono_white: 0,
            radar_offline: offline,
        }
    }

    fn radar_cue(seq: u32, tick: u32, value: &str, x: i32, y: i32) -> MissionCue {
        MissionCue {
            seq,
            tick,
            kind: CUE_RADAR_EVENT,
            value: value.into(),
            x: Some(x),
            y: Some(y),
            camera_offset: (0, 0),
            duration: None,
        }
    }

    /// Level land with the cells around (30, 30) in the middle of the open area.
    fn radar_land() -> Terrain {
        let cells = (0..80)
            .flat_map(|y| (0..80).map(move |x| (x, y, 0u8, 0u8)))
            .filter(|&(x, y, ..)| {
                (0..79).contains(&(x - y + 39)) && (0..80).contains(&(x + y - 41))
            });
        crate::terrain::test_terrain_with_map(40, 40, [2, 2, 36, 32], cells.collect())
    }

    /// Pixels of the cyan alert frame inside the small map.
    fn alert_pixels(canvas: &Canvas) -> usize {
        let (w, h) = crate::terrain::radar::WINDOW;
        let hit = |x: i32, y: i32| {
            let [r, g, b, _] = sample_rgba(canvas, x, y);
            r == 0 && g == b && g >= 128
        };
        (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                hit(
                    SIDEBAR_X + RADAR_WINDOW.0 + x,
                    CREDITS_FALLBACK_H + 32 + RADAR_WINDOW.1 + y,
                )
            })
            .count()
    }

    #[test]
    fn build_ready_enters_place_mode() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let catalog = vec![Card {
            type_id: "GAPOWR".into(),
            kind: 2,
            tab: 0,
            cost: 600,
            ticks: 10,
            w: 1,
            h: 1,
            unlocked: true,
            enabled: true,
            water_bound: false,
            adjacent: 1,
        }];
        let mut state = state_with(5000, 0, catalog);
        if let BattleResponse::State {
            current, queues, ..
        } = &mut state
        {
            *current = Some(Box::new(Current {
                type_id: "GAPOWR".into(),
                remaining: 0,
                total: 10,
                ready: true,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            }));
            *queues = Some(
                vec![QueueView {
                    tab: 0,
                    head: Current {
                        type_id: "GAPOWR".into(),
                        remaining: 0,
                        total: 10,
                        ready: true,
                        w: 1,
                        h: 1,
                        water_bound: false,
                        adjacent: 1,
                    },
                    paused: false,
                    items: vec!["GAPOWR".into()],
                }]
                .into_boxed_slice(),
            );
        }
        let mut hud = Hud {
            active_tab: TAB_STRUCTURES,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

        // Use the real drawn ready GAPOWR cameo, not a point that lands on Repair.
        let card = hud
            .hits
            .iter()
            .find(|h| {
                matches!(h.kind, HitKind::Build { ready: true, .. })
                    && same_type_id(&h.type_id, "GAPOWR")
            })
            .cloned()
            .expect("visible ready GAPOWR cameo");
        assert!(card.w >= 1 && card.h >= 1);
        let x = card.x + card.w / 2;
        let y = card.y + card.h / 2;
        assert!(
            matches!(
                hud.hit_at(x, y).map(|h| &h.kind),
                Some(HitKind::Build { ready: true, .. })
            ),
            "ready cameo center must hit Build, not Repair"
        );
        let req = hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam);
        assert!(req.is_none());
        assert_eq!(input.mode, Mode::Place("GAPOWR".into()));

        // Esc / right-click cancel leaves Place.
        input.cancel();
        assert_eq!(input.mode, Mode::Normal);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn radar_stays_offline_without_building_no_bright_map() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        // Opening: power surplus but no radar structure, no vision shroud.
        let state = state_with(0, 0, Vec::new());
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        assert!(
            !hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)),
            "unready radar must not accept locate clicks"
        );
        let absorb = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Consume) && h.title.contains("雷达"))
            .expect("offline radar absorb hit");
        assert_eq!(absorb.title, "需要雷达/电力");
        assert!(!absorb.catch_all);

        // Offline keeps SHP emblem only — must not blit the live terrain plate.
        let cx = absorb.x + absorb.w / 2;
        let cy = absorb.y + absorb.h / 2;
        let offline_px = sample_rgba(&canvas, cx, cy);
        assert_ne!(
            offline_px,
            [48, 140, 48, 255],
            "opening without radar must not show a bright live map"
        );
        assert!(!RadarSources::default().online(
            &[],
            &Power {
                output: 200,
                drain: 50,
            },
            &Ini::default()
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn radar_transition_paints_intermediate_art_before_accepting_clicks() {
        let (root, _) = test_lib();
        let off = vec![1u8; 168 * 110];
        let middle = vec![2u8; 168 * 110];
        let on = vec![3u8; 168 * 110];
        write_bytes(
            &root.join("radar.shp"),
            &raw_shp(168, 110, &[&off, &middle, &on]),
        );
        let mut pal = solid_pal();
        pal[6..12].copy_from_slice(&[8, 16, 24, 32, 40, 48]);
        write_bytes(&root.join("sidebar.pal"), &pal);
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen");
        let land = radar_land();
        let mut state = state_with(0, 10, Vec::new());
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        let now = Instant::now();
        let x = SIDEBAR_X + 80;
        let y = CREDITS_FALLBACK_H + 32 + 50;
        let mut sounds = Vec::new();
        let mut paint = |hud: &mut Hud, state: &BattleResponse, ms, speed| {
            hud.ui_clock = Some(now + Duration::from_millis(ms));
            if let Some(online) = hud.draw_battle(
                &mut canvas,
                &lib,
                state,
                &input,
                speed,
                &land,
                (0, 0),
                None,
                SidebarReadout::Funds,
                None,
            ) {
                sounds.push((ms, online));
            }
            let hit = hud.hit_at(x, y).expect("radar region");
            (sample_rgba(&canvas, x, y), hit.kind)
        };
        hud.set_radar_signal(Some(false));
        assert_eq!(
            paint(&mut hud, &state, 0, 6),
            ([252, 224, 80, 255], HitKind::Consume)
        );
        // The session can grant free radar without a local radar structure.
        hud.set_radar_signal(Some(true));
        assert_eq!(
            paint(&mut hud, &state, 1, 6),
            ([32, 64, 96, 255], HitKind::Consume)
        );
        assert_eq!(
            paint(&mut hud, &state, 63, 9),
            ([32, 64, 96, 255], HitKind::Consume)
        );
        assert_eq!(
            paint(&mut hud, &state, 64, 6),
            ([48, 140, 48, 255], HitKind::Radar)
        );
        if let BattleResponse::State { mission, .. } = &mut state {
            *mission = Some(Box::new(mission_radar_offline(true)));
        }
        assert_eq!(
            paint(&mut hud, &state, 65, 6),
            ([128, 160, 192, 255], HitKind::Consume)
        );
        assert_eq!(
            paint(&mut hud, &state, 128, 6),
            ([32, 64, 96, 255], HitKind::Consume)
        );
        assert_eq!(
            paint(&mut hud, &state, 192, 6),
            ([252, 224, 80, 255], HitKind::Consume)
        );
        assert_eq!(sounds, [(1, true), (65, false)]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn powered_radar_building_enables_locate_and_mission_can_block() {
        let (root, lib) = test_lib();
        let land = radar_land();
        let mut state = state_with(0, 0, Vec::new());
        if let BattleResponse::State { units, power, .. } = &mut state {
            **units = vec![radar_building_unit()];
            *power = Power {
                output: 200,
                drain: 50,
            };
        }
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(
            hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)),
            "powered GAAIRC must open live radar locate"
        );
        let radar = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Radar))
            .cloned()
            .expect("radar hit");
        let cx = radar.x + radar.w / 2;
        let cy = radar.y + radar.h / 2;
        assert_eq!(sample_rgba(&canvas, cx, cy), [48, 140, 48, 255]);

        // Mission blackout: chrome only, not clickable, no live plate.
        if let BattleResponse::State { mission, .. } = &mut state {
            *mission = Some(Box::new(mission_radar_offline(true)));
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(!hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)));
        let absorb = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Consume) && h.title == "雷达离线")
            .expect("mission offline absorb");
        // Offline path must not re-blit the live black plate over chrome.
        let offline_px = sample_rgba(&canvas, absorb.x + absorb.w / 2, absorb.y + absorb.h / 2);
        assert_ne!(offline_px, [0, 0, 0, 255]);

        // Low power: building present but not live.
        let rules = Ini::default();
        assert!(!RadarSources::default().online(
            &[radar_building_unit()],
            &Power {
                output: 10,
                drain: 50,
            },
            &rules
        ));
        assert!(RadarSources::default().online(
            &[radar_building_unit()],
            &Power {
                output: 200,
                drain: 50,
            },
            &rules
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cue_55_consumes_beacon_and_paints_on_live_radar() {
        let (root, lib) = test_lib();
        let land = radar_land();
        let mut state = state_with(0, 10, Vec::new());
        if let BattleResponse::State {
            units,
            power,
            mission,
            tick,
            ..
        } = &mut state
        {
            *tick = 10;
            **units = vec![radar_building_unit()];
            *power = Power {
                output: 200,
                drain: 50,
            };
            // Classic RA2 test lib: Action 55 is one-based, so "2" → GenericNonCombat.
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 10, "2", 30, 30)],
                false,
            )));
        }
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        assert_eq!(hud.radar_events.active().len(), 1);
        assert_eq!(hud.radar_events.active()[0].event_type, 1);
        assert_eq!(hud.last_cue_seq, 1);
        let markers = hud.radar_events.visible_markers(10);
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].high, [0, 255, 255, 255]);
        assert!(
            hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)),
            "live radar must accept locate while cue markers are active"
        );
        assert!(alert_pixels(&canvas) > 0, "a live radar shows the frame");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cue_55_hidden_when_radar_offline_but_state_retained() {
        let (root, lib) = test_lib();
        let land = radar_land();
        let mut state = state_with(0, 5, Vec::new());
        if let BattleResponse::State {
            units,
            power,
            mission,
            tick,
            ..
        } = &mut state
        {
            *tick = 5;
            **units = vec![radar_building_unit()];
            *power = Power {
                output: 200,
                drain: 50,
            };
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 5, "2", 29, 29)],
                true,
            )));
        }
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        assert_eq!(hud.radar_events.active().len(), 1, "ingest ignores offline");
        assert!(
            !hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)),
            "offline mission must not open locate"
        );
        let absorb = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Consume) && h.title == "雷达离线")
            .cloned()
            .expect("offline absorb");
        // No live plate → no marker paint path (terrain colour must not appear).
        let mid = sample_rgba(&canvas, absorb.x + absorb.w / 2, absorb.y + absorb.h / 2);
        assert_ne!(mid, [48, 140, 48, 255]);
        assert_eq!(alert_pixels(&canvas), 0, "an offline radar shows no frame");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cue_55_dedupe_and_battle_restart_clear() {
        let (root, lib) = test_lib();
        let land = radar_land();
        let mut state = state_with(0, 20, Vec::new());
        if let BattleResponse::State {
            units,
            power,
            mission,
            tick,
            ..
        } = &mut state
        {
            *tick = 20;
            **units = vec![radar_building_unit()];
            *power = Power {
                output: 200,
                drain: 50,
            };
            // Classic unique types 0..=5: two near GenericCombat cues → one kept.
            // One cell apart, within the default suppression distance.
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 20, "1", 30, 30), radar_cue(2, 20, "1", 30, 31)],
                false,
            )));
        }
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.radar_events.active().len(), 1);
        assert_eq!(hud.last_cue_seq, 2);

        // Tick rewind (session restart) clears alerts and restores seq consumption
        // without manually clearing last_cue_seq.
        if let BattleResponse::State { mission, tick, .. } = &mut state {
            *tick = 0;
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 0, "1", 29, 29)],
                false,
            )));
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.radar_events.active().len(), 1);
        assert_eq!(hud.radar_events.active()[0].x, 29);
        assert_eq!(hud.last_cue_seq, 1);

        let _ = fs::remove_dir_all(&root);
    }

    /// `Hud.apply_mission_cues` via draw: late cues keep remaining visibility;
    /// expired late cues skip; multi-step age uses original cue.tick.
    #[test]
    fn cue_55_late_and_expired_follow_battle_tick_not_receive_time() {
        let (root, lib) = test_lib();
        let land = radar_land();
        let mut state = state_with(0, 100, Vec::new());
        if let BattleResponse::State {
            units,
            power,
            mission,
            tick,
            ..
        } = &mut state
        {
            *tick = 100;
            **units = vec![radar_building_unit()];
            *power = Power {
                output: 200,
                drain: 50,
            };
            // Classic "2" → GenericNonCombat: visibility 200, duration 400 (Yuri table).
            // cue.tick=50 with battle=100 → age 50, remaining visible window.
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 50, "2", 30, 30)],
                false,
            )));
        }
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.radar_events.active().len(), 1);
        assert_eq!(hud.radar_events.active()[0].start_tick, 50);
        assert_eq!(hud.radar_events.visible_markers(100).len(), 1);
        assert!(alert_pixels(&canvas) > 0);

        // Cross-step: same cue already consumed; age still from start_tick 50.
        if let BattleResponse::State { tick, .. } = &mut state {
            *tick = 150;
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.radar_events.active().len(), 1);
        assert_eq!(hud.radar_events.active()[0].start_tick, 50);
        assert_eq!(hud.radar_events.visible_markers(150).len(), 1);

        // Both the old alert and a new expired late cue are over. The lifetime
        // counts from the moment the frame comes to rest.
        if let BattleResponse::State { mission, tick, .. } = &mut state {
            *tick = 700;
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 50, "2", 30, 30), radar_cue(2, 50, "2", 29, 29)],
                false,
            )));
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(
            hud.radar_events.active().is_empty(),
            "expired late cues must not restart at receive time"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// Mixed loose rulesmd.ini must not flip RA2 cue indexing; Yuri stays zero-based.
    #[test]
    fn cue_55_type_base_follows_profile_across_mixed_ini_switch() {
        let (root, _) = test_lib();
        // Both editions present so file-presence inference would mis-classify RA2.
        write_bytes(
            &root.join("rules.ini"),
            b"[General]\nRadarEventDurations=400\nRadarEventVisibilityDurations=200\nRadarEventSuppressionDistances=8\n",
        );
        write_bytes(
            &root.join("rulesmd.ini"),
            b"[General]\nRadarEventDurations=999\nRadarEventVisibilityDurations=200\nRadarEventSuppressionDistances=8\n",
        );
        write_bytes(&root.join("art.ini"), b"[Animations]\nTag=ra2\n");
        write_bytes(&root.join("artmd.ini"), b"[Animations]\nTag=md\n");
        // Yuri required packs so the same tree can reopen as either profile.
        let nested = td_mix(&[("c.ini", b"1")]);
        write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
        write_bytes(
            &root.join("ra2md.mix"),
            &td_mix(&[
                ("cachemd.mix", nested.as_slice()),
                ("ntrlmd.mix", nested.as_slice()),
                ("conqmd.mix", nested.as_slice()),
                ("genermd.mix", nested.as_slice()),
                ("isogenmd.mix", nested.as_slice()),
                ("cameomd.mix", nested.as_slice()),
            ]),
        );
        write_bytes(&root.join("multimd.mix"), &td_mix(&[("m.ini", b"1")]));

        let ra2 = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen ra2");
        assert!(ra2.has("rulesmd.ini"));
        assert!(!ra2.uses_yuri_radar_events());
        assert_eq!(ra2.rules_ini_names()[0], "rules.ini");
        assert_eq!(ra2.art_ini_names()[0], "art.ini");
        let land = radar_land();
        let mut state = state_with(0, 10, Vec::new());
        if let BattleResponse::State {
            units,
            power,
            mission,
            tick,
            ..
        } = &mut state
        {
            *tick = 10;
            **units = vec![radar_building_unit()];
            *power = Power {
                output: 200,
                drain: 50,
            };
            // Classic one-based: "1"→0, "2"→1.
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 10, "1", 30, 30), radar_cue(2, 10, "2", 29, 30)],
                false,
            )));
        }
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &ra2, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.radar_events.active().len(), 2);
        assert_eq!(hud.radar_events.active()[0].event_type, 0);
        assert_eq!(hud.radar_events.active()[1].event_type, 1);
        // RA2 must bind classic rules.ini first despite rulesmd.ini being present.
        assert_eq!(
            hud.rules_ini()
                .and_then(|i| i.get("General", "RadarEventDurations")),
            Some("400")
        );

        let yuri = Library::open(std::slice::from_ref(&root), "yuri").expect("reopen yuri");
        assert!(yuri.uses_yuri_radar_events());
        assert_eq!(yuri.rules_ini_names()[0], "rulesmd.ini");
        assert_eq!(yuri.art_ini_names()[0], "artmd.ini");
        let land = radar_land();
        if let BattleResponse::State { mission, tick, .. } = &mut state {
            *tick = 10;
            // Yuri zero-based: "0"→0, "1"→1.
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 10, "0", 30, 30), radar_cue(2, 10, "1", 29, 30)],
                false,
            )));
        }
        let mut hud = Hud::default();
        canvas = Canvas::new();
        hud.draw(&mut canvas, &yuri, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.radar_events.active().len(), 2);
        assert_eq!(hud.radar_events.active()[0].event_type, 0);
        assert_eq!(hud.radar_events.active()[1].event_type, 1);
        assert_eq!(
            hud.rules_ini()
                .and_then(|i| i.get("General", "RadarEventDurations")),
            Some("999")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn repair_and_sell_toggle_modes() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = state_with(0, 0, Vec::new());
        let mut hud = Hud::default();
        let mut input = Input::default();
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

        let repair = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Repair))
            .cloned()
            .expect("repair hit");
        assert!(repair.w >= 1 && repair.h >= 1);
        let _ = hud.click(
            repair.x, repair.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(input.mode, Mode::Repair);

        let sell = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Sell))
            .cloned()
            .expect("sell hit");
        assert!(sell.w >= 1 && sell.h >= 1);
        assert!(
            sell.x >= repair.x + repair.w || repair.x >= sell.x + sell.w,
            "repair/sell hot zones must not overlap"
        );
        let _ = hud.click(
            sell.x, sell.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(input.mode, Mode::Sell);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cameo_name_prefers_art_cameo_field() {
        let art = Ini::parse(b"[GAPOWR]\nCameo=gapowricon\n[GAAIRC]\nCameo=gaairicon\n").unwrap();
        let rules = Ini::default();
        assert_eq!(
            resolve_cameo_shp_name(&art, &rules, "GAPOWR").as_deref(),
            Some("gapowricon.shp")
        );
        assert_eq!(
            resolve_cameo_shp_name(&art, &rules, "GARADR").as_deref(),
            Some("gaairicon.shp")
        );
    }

    fn structures_card(type_id: &str) -> Card {
        Card {
            type_id: type_id.into(),
            kind: 2,
            tab: 0,
            cost: 600,
            ticks: 10,
            w: 1,
            h: 1,
            unlocked: true,
            enabled: true,
            water_bound: false,
            adjacent: 1,
        }
    }

    fn state_with_queue(
        catalog: Vec<Card>,
        head: Current,
        paused: bool,
        items: Vec<String>,
    ) -> BattleResponse {
        let mut state = state_with(5000, 0, catalog);
        if let BattleResponse::State {
            current, queues, ..
        } = &mut state
        {
            *current = Some(Box::new(head.clone()));
            *queues = Some(
                vec![QueueView {
                    tab: 0,
                    head,
                    paused,
                    items,
                }]
                .into_boxed_slice(),
            );
        }
        state
    }

    fn find_build_hit(hud: &Hud, type_id: &str) -> HitRegion {
        hud.hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Build { .. }) && same_type_id(&h.type_id, type_id))
            .cloned()
            .expect("build cameo hit")
    }

    #[test]
    fn changing_tabs_between_paints_rebinds_controls_before_mouse_capture() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = state_with(
            1000,
            1,
            vec![
                structures_card("PLANT"),
                Card {
                    tab: TAB_DEFENSE,
                    ..structures_card("FORT")
                },
            ],
        );
        let mut hud = Hud::default();
        let mut input = Input::default();
        let mut cam = (0, 0);
        let mut speed = 5;
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let count = hud.hits.len();
        let cell = find_build_hit(&hud, "PLANT");
        let (x, y) = (cell.x + cell.w / 2, cell.y + cell.h / 2);
        let previous = hud.begin_control(x, y).unwrap();
        assert!(previous.on_press());
        hud.sidebar_command(crate::commands::Command::Tab(TAB_DEFENSE), &mut input);
        hud.sync_catalog_input(&state);
        assert!(!hud.still_over_control(&previous, x, y));
        let current = hud.begin_control(x, y).unwrap();
        assert!(hud.still_over_control(&current, x, y));
        assert!(matches!(
            hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam),
            Some(Request::Build { type_id }) if type_id == "FORT"
        ));
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        assert_eq!(hud.hits.len(), count);
        assert!(hud.still_over_control(&current, x, y));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn production_pause_resume_cancel_and_empty_consume() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let catalog = vec![structures_card("GAPOWR")];
        let mut state = state_with_queue(
            catalog,
            Current {
                type_id: "GAPOWR".into(),
                remaining: 5,
                total: 10,
                ready: false,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            false,
            vec!["GAPOWR".into()],
        );
        let mut hud = Hud {
            active_tab: TAB_STRUCTURES,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        input.selected = vec![42];
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

        let card = find_build_hit(&hud, "GAPOWR");
        assert!(card.w >= 1 && card.h >= 1);
        let x = card.x + card.w / 2;
        let y = card.y + card.h / 2;
        assert!(
            matches!(
                hud.hit_at(x, y).map(|h| &h.kind),
                Some(HitKind::Build {
                    ready: false,
                    paused: false,
                    is_head: true,
                    queued: true,
                    ..
                })
            ),
            "cameo center must hit the in-progress Build card"
        );

        // Move onto a shown tooltip and right-click between two presentations.
        input.hover = (x + 1, y);
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert!(!hud.tip.is_empty());
        let pause = hud.right_click(x, y, &state, false, &mut input);
        assert!(hud.tip.is_empty() && hud.tip_bounds.is_none());
        assert!(matches!(
            pause,
            Some(Request::PauseBuild { type_id }) if same_type_id(&type_id, "GAPOWR")
        ));
        assert_eq!(input.selected, vec![42], "selection preserved on pause");

        // Reflect paused queue and left-click resume.
        if let BattleResponse::State {
            current, queues, ..
        } = &mut state
        {
            *current = Some(Box::new(Current {
                type_id: "GAPOWR".into(),
                remaining: 5,
                total: 10,
                ready: false,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            }));
            *queues = Some(
                vec![QueueView {
                    tab: 0,
                    head: Current {
                        type_id: "GAPOWR".into(),
                        remaining: 5,
                        total: 10,
                        ready: false,
                        w: 1,
                        h: 1,
                        water_bound: false,
                        adjacent: 1,
                    },
                    paused: true,
                    items: vec!["GAPOWR".into()],
                }]
                .into_boxed_slice(),
            );
        }
        assert!(hud.right_click(x, y, &state, false, &mut input).is_none());
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        hud.ui_clock = Some(hud.ui_now() + TIP_SHOW_DELAY);
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        assert!(
            hud.tip.is_empty(),
            "pause stays quiet until the pointer moves"
        );
        let resume = hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam);
        assert!(matches!(
            resume,
            Some(Request::Build { type_id }) if same_type_id(&type_id, "GAPOWR")
        ));
        assert_eq!(input.selected, vec![42]);

        // Right-click paused head → cancel.
        let cancel = hud.right_click(x, y, &state, false, &mut input);
        assert!(matches!(
            cancel,
            Some(Request::CancelBuild { type_id: Some(ref id) }) if same_type_id(id, "GAPOWR")
        ));
        assert_eq!(input.selected, vec![42]);

        // Empty slot right-click consumes (no production request).
        let empty = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Consume) && !h.catch_all && h.w >= 8)
            .cloned()
            .expect("empty cameo slot");
        let ex = empty.x + empty.w / 2;
        let ey = empty.y + empty.h / 2;
        assert!(hud.right_click(ex, ey, &state, false, &mut input).is_none());
        assert_eq!(
            input.selected,
            vec![42],
            "empty sidebar must not clear selection"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ready_right_click_cancels_and_leaves_place() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let catalog = vec![structures_card("GAPOWR")];
        let state = state_with_queue(
            catalog,
            Current {
                type_id: "GAPOWR".into(),
                remaining: 0,
                total: 10,
                ready: true,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            false,
            vec!["GAPOWR".into()],
        );
        let mut hud = Hud {
            active_tab: TAB_STRUCTURES,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        input.mode = Mode::Place("GAPOWR".into());
        input.selected = vec![7];
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        let card = find_build_hit(&hud, "GAPOWR");
        let x = card.x + card.w / 2;
        let y = card.y + card.h / 2;
        assert!(matches!(
            hud.hit_at(x, y).map(|h| &h.kind),
            Some(HitKind::Build {
                ready: true,
                queued: true,
                ..
            })
        ));
        let req = hud.right_click(x, y, &state, false, &mut input);
        assert!(matches!(
            req,
            Some(Request::CancelBuild { type_id: Some(ref id) }) if same_type_id(id, "GAPOWR")
        ));
        assert_eq!(input.mode, Mode::Normal);
        assert_eq!(input.selected, vec![7]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn locked_catalog_cards_hidden_unlocked_and_queued_compact_from_first_slot() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let mut locked = structures_card("GACNST");
        locked.enabled = false;
        locked.unlocked = false;
        let mut locked2 = structures_card("GAPILE");
        locked2.enabled = false;
        locked2.unlocked = false;
        let mut locked3 = structures_card("GAWEAP");
        locked3.enabled = false;
        locked3.unlocked = false;
        let mut queued_locked = structures_card("GAREFN");
        queued_locked.enabled = false;
        queued_locked.unlocked = false;
        let mut busy = structures_card("GAPOWR");
        busy.enabled = false;
        let catalog = vec![locked, locked2, locked3, busy, queued_locked];
        let state = state_with_queue(
            catalog,
            Current {
                type_id: "GAREFN".into(),
                remaining: 4,
                total: 10,
                ready: false,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            true,
            vec!["GAREFN".into()],
        );
        let mut hud = Hud {
            active_tab: TAB_STRUCTURES,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let build_hits: Vec<&HitRegion> = hud
            .hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .collect();
        assert_eq!(
            build_hits.len(),
            2,
            "only unlocked GAPOWR and queued GAREFN must show"
        );
        assert!(same_type_id(&build_hits[0].type_id, "GAPOWR"));
        assert!(same_type_id(&build_hits[1].type_id, "GAREFN"));

        let first = &build_hits[0];
        let second = &build_hits[1];
        assert_eq!(first.y, second.y, "two cards share the first row");
        assert!(
            first.x < second.x,
            "unlocked power plant must lead from slot 0"
        );
        assert!(
            matches!(
                second.kind,
                HitKind::Build {
                    is_head: true,
                    queued: true,
                    paused: true,
                    enabled: false,
                    ..
                }
            ),
            "queued locked card stays for pause/cancel"
        );
        // Busy unlocked power plant tip must keep cost, never the locked mark.
        assert!(
            !first.title.contains("未解锁"),
            "busy unlocked cameo must not read as locked: {}",
            first.title
        );
        assert!(
            first.title.contains('$') || first.title.contains("GAPOWR"),
            "busy unlocked tip keeps identity/cost"
        );
        let tip_title = first.title.clone();
        let tip_hit = (first.x, first.y, first.w, first.h);

        input.hover = (tip_hit.0 + 1, tip_hit.1 + 1);
        canvas = Canvas::new();
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert_eq!(hud.tip, tip_title);
        let (bx, by, bw, _) = hud.tip_bounds.expect("tip plate bounds");
        assert_eq!(bx, (tip_hit.0 + tip_hit.2 - 5).min(CANVAS_W - bw));
        assert_eq!(by, tip_hit.1 + tip_hit.3 - 5);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn field_names_wait_for_the_same_object_and_stay_inside_the_view() {
        let mut hud = Hud::default();
        let mut c = Canvas::new();
        let t = Instant::now();
        let pos = (BATTLE_W - 2, crate::game::BAR_Y0 - 2);
        hud.set_capture_time(t);
        hud.draw_field_tip(&mut c, pos, 7, "A");
        assert!(hud.tip_bounds.is_none());
        hud.set_capture_time(t + TIP_SHOW_DELAY);
        hud.tip = "Sample".into();
        hud.draw_field_tip(&mut c, pos, 7, "A");
        let (x, y, w, h) = hud.tip_bounds.unwrap();
        assert!(x >= 0 && y >= 0 && x + w <= BATTLE_W && y + h <= pos.1);
        hud.draw_field_tip(&mut c, pos, 8, "B");
        assert!(hud.tip.is_empty() && hud.tip_bounds.is_none());
        hud.set_capture_time(t + TIP_SHOW_DELAY * 2);
        assert!(hud.tip_ready(pos, None));
        hud.set_capture_time(t + TIP_SHOW_DELAY * 2 + TIP_HIDE_AFTER);
        assert!(!hud.tip_ready(pos, None));
        assert!(hud.tip_suppress);
        hud.clear_hover_tip_state();
        assert!(!hud.tip_suppress);
    }

    #[test]
    fn dual_column_tips_follow_card_corners_and_fit_the_screen() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let catalog = vec![vehicle_card("MTNK", true), vehicle_card("HTNK", true)];
        let state = state_with_queues(catalog, None, Vec::new());
        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let builds: Vec<_> = hud
            .hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .cloned()
            .collect();
        assert!(builds.len() >= 2, "need both cameo columns");
        let left = &builds[0];
        let right = &builds[1];
        assert!(left.x < right.x, "column 0 then column 1");
        assert_eq!(right.x - left.x, left.w + CAMEO_COLUMN_GAP);

        for card in [left, right] {
            input.hover = (card.x + 1, card.y + 1);
            canvas = Canvas::new();
            settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
            let (x, y, w, h) = hud.tip_bounds.expect("card tip");
            assert_eq!(x, (card.x + card.w - 5).min(CANVAS_W - w));
            assert_eq!(y, card.y + card.h - 5);
            assert!(w < 200 && y + h <= CANVAS_H);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn radar_unit_rgba_neutral_seat_and_campaign() {
        use radar::radar_unit_rgba;
        let mut seats = [None; 10];
        seats[0] = Some(0);
        seats[1] = Some(1);
        seats[4] = Some(5);

        let rgb = crate::art::PLAYER_COLORS[1];
        assert_eq!(
            radar_unit_rgba(1, &seats),
            [rgb[0], rgb[1], rgb[2], 255],
            "the seat color also applies while selected"
        );
        assert_eq!(radar_unit_rgba(3, &seats), [200, 200, 200, 255]);
        assert_eq!(
            radar_unit_rgba(0, &seats),
            [
                crate::art::PLAYER_COLORS[0][0],
                crate::art::PLAYER_COLORS[0][1],
                crate::art::PLAYER_COLORS[0][2],
                255
            ]
        );
        assert_eq!(
            radar_unit_rgba(4, &seats),
            [
                crate::art::PLAYER_COLORS[5][0],
                crate::art::PLAYER_COLORS[5][1],
                crate::art::PLAYER_COLORS[5][2],
                255
            ]
        );

        let campaign = [None; 10];
        assert_eq!(radar_unit_rgba(0, &campaign), [57, 252, 57, 255]);
        assert_eq!(radar_unit_rgba(1, &campaign), [252, 57, 57, 255]);
        assert_eq!(radar_unit_rgba(3, &campaign), [200, 200, 200, 255]);
    }

    #[test]
    fn set_seat_colors_normalizes_palette_indices() {
        let mut hud = Hud::default();
        let mut colors = [None; 10];
        colors[0] = Some(9); // wraps to index 1
        colors[4] = Some(2);
        hud.set_seat_colors(colors);
        assert_eq!(hud.seat_colors[0], Some(1));
        assert_eq!(hud.seat_colors[4], Some(2));
        assert_eq!(hud.seat_colors[1], None);
    }

    #[test]
    fn live_radar_paints_ground_buildings_and_frames() {
        let (root, lib) = test_lib();
        let land = radar_land();
        let mut state = state_with(0, 0, Vec::new());
        if let BattleResponse::State { units, power, .. } = &mut state {
            **units = vec![radar_building_unit()];
            *power = Power {
                output: 200,
                drain: 50,
            };
        }
        let mut hud = Hud::default();
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(
            &mut canvas,
            &lib,
            &state,
            &input,
            4,
            &land,
            land.world(24, 24),
        );
        let radar = land.radar();
        let (left, top) = (
            SIDEBAR_X + RADAR_WINDOW.0 + radar.origin().0,
            CREDITS_FALLBACK_H + 32 + RADAR_WINDOW.1 + radar.origin().1,
        );
        let (px, py) = radar.point(30 * 256 + 128, 30 * 256 + 128);
        let at = |x: i32, y: i32| sample_rgba(&canvas, left + x, top + y);
        assert_eq!(at(px, py), [57, 252, 57, 255]);
        assert_eq!(at(px + 12, py), [48, 140, 48, 255]);
        let (w, h) = (radar.plate().w as i32, radar.plate().h as i32);
        let trim = sidebar_ink(0);
        for (x, y) in [(-1, -1), (w, h), (-1, h / 2), (w / 2, h)] {
            assert_eq!(at(x, y), trim, "border {x},{y}");
        }
        assert_ne!(at(-3, h / 2), trim);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn slot_mask_clips_offset_and_preserves_transparent_indices() {
        let mut frame = rera21_assets::shp::Frame {
            x: -2,
            y: 1,
            width: 4,
            height: 2,
            pixels: vec![0, 1, 2, 0, 4, 5, 0, 7],
        };
        let img = slot_mask(&frame);
        assert_eq!((img.w, img.h), (60, 48));
        assert_eq!(&img.pixels[240..248], &[0, 0, 0, 128, 0, 0, 0, 0]);
        assert_eq!(&img.pixels[480..488], &[0, 0, 0, 0, 0, 0, 0, 128]);
        frame.x = 59;
        frame.y = 47;
        frame.pixels[0] = 1;
        assert_eq!(
            slot_mask(&frame).pixels.iter().filter(|&&v| v != 0).count(),
            1
        );
    }

    #[test]
    fn cameo_clock_frame_integer_progress_edges() {
        // n=8 → span=7; progress 0 → frame 1; mid; near-complete; ready callers skip draw.
        assert_eq!(cameo_clock_frame(10, 10, 8), 1);
        assert_eq!(cameo_clock_frame(5, 10, 8), 4);
        assert_eq!(cameo_clock_frame(1, 10, 8), 7);
        assert_eq!(cameo_clock_frame(0, 10, 8), 7);
        assert_eq!(cameo_clock_frame(0, 0, 8), 0);
        assert_eq!(cameo_clock_frame(3, 10, 0), 0);
        assert_eq!(cameo_clock_frame(0, 1, 1), 0);
        // Real gclock2: 55 frames, frame 0 empty — index uses full count, never truncates.
        assert_eq!(cameo_clock_frame(10, 10, 55), 1);
        assert_eq!(cameo_clock_frame(0, 10, 55), 54);
    }

    #[test]
    fn show_cameo_quantity_hides_lone_one_on_head_only() {
        assert!(!show_cameo_quantity(0, true));
        assert!(!show_cameo_quantity(1, true));
        assert!(show_cameo_quantity(2, true));
        assert!(show_cameo_quantity(1, false));
        assert!(show_cameo_quantity(3, false));
    }

    // Probe below the localized status plate and the placeholder title.
    const CLOCK_MARKER_Y: i32 = 40;

    /// Each transparent clock frame lights a single marker in its own column.
    fn write_marker_gclock(root: &std::path::Path, frames: usize) {
        let w = frames.max(1) as i16;
        let h = (CLOCK_MARKER_Y + 1) as i16;
        let mut frame_bufs: Vec<Vec<u8>> = Vec::with_capacity(frames);
        for i in 0..frames {
            let mut px = vec![0u8; (w as usize) * (h as usize)];
            if i < w as usize {
                px[CLOCK_MARKER_Y as usize * w as usize + i] = 1;
            }
            frame_bufs.push(px);
        }
        let refs: Vec<&[u8]> = frame_bufs.iter().map(|b| b.as_slice()).collect();
        write_bytes(&root.join("gclock2.shp"), &raw_shp(w, h, &refs));
    }

    fn expected_half_blend_on_opaque(dst_rgb: [u8; 3], src_rgb: [u8; 3]) -> [u8; 4] {
        // Bake α=127 (255/2), then opaque-dst Porter-Duff.
        let sa = 127u32;
        let inv = 255 - sa;
        [
            ((u32::from(src_rgb[0]) * sa + u32::from(dst_rgb[0]) * inv) / 255) as u8,
            ((u32::from(src_rgb[1]) * sa + u32::from(dst_rgb[1]) * inv) / 255) as u8,
            ((u32::from(src_rgb[2]) * sa + u32::from(dst_rgb[2]) * inv) / 255) as u8,
            255,
        ]
    }

    #[test]
    fn gclock_overlay_pixels_progress_hold_ready_missing() {
        let (root, _) = test_lib();
        // 8 fully-decoded frames; frame 0 marker unused (not drawn).
        write_marker_gclock(&root, 8);
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen");
        let land = empty_land(&lib);
        let catalog = vec![structures_card("GAPOWR")];
        let mut hud = Hud {
            active_tab: TAB_STRUCTURES,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let input = Input::default();

        // Decode-all: every frame present after ensure, half-α baked, no per-draw clone path.
        hud.ensure_assets(&lib);
        let clock = hud.sheet("gclock2.shp").expect("gclock2 loaded");
        assert_eq!(clock.frames.len(), 8, "must decode every gclock2 frame");
        assert!(
            clock
                .frames
                .iter()
                .all(|f| f.pixels.chunks_exact(4).any(|p| p[3] == 0)),
            "transparent source pixels must stay α=0"
        );
        let marker = clock.frames[3]
            .pixels
            .chunks_exact(4)
            .find(|p| p[3] != 0)
            .expect("frame 3 marker");
        assert_eq!(marker[3], 127, "0.5 source α baked once at load");

        let src_rgb = [252u8, 224, 80]; // solid_pal index 1 → ×4
        let cameo_fallback = [26u8, 26, 24];

        // Progress 0 (remaining==total): frame 1.
        // Sample interior row (below 1px outline) on the in-progress head — no disabled dim.
        let state0 = state_with_queue(
            catalog.clone(),
            Current {
                type_id: "GAPOWR".into(),
                remaining: 10,
                total: 10,
                ready: false,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            false,
            vec!["GAPOWR".into()],
        );
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state0, &input, 4, &land, (0, 0));
        let card = find_build_hit(&hud, "GAPOWR");
        let row = card.y + CLOCK_MARKER_Y;
        assert_eq!(
            sample_rgba(&canvas, card.x + 1, row),
            expected_half_blend_on_opaque(cameo_fallback, src_rgb)
        );
        // Frame 1 marks column 1. The next column must keep the cameo fill.
        assert_eq!(
            sample_rgba(&canvas, card.x + 2, row),
            [cameo_fallback[0], cameo_fallback[1], cameo_fallback[2], 255],
            "clock transparent texels must not paint"
        );

        // Mid progress → frame 4 at x+4.
        let state_mid = state_with_queue(
            catalog.clone(),
            Current {
                type_id: "GAPOWR".into(),
                remaining: 5,
                total: 10,
                ready: false,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            false,
            vec!["GAPOWR".into()],
        );
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state_mid, &input, 4, &land, (0, 0));
        let card = find_build_hit(&hud, "GAPOWR");
        assert_eq!(
            sample_rgba(&canvas, card.x + 4, card.y + CLOCK_MARKER_Y),
            expected_half_blend_on_opaque(cameo_fallback, src_rgb)
        );

        // Near complete → frame 7.
        let state_near = state_with_queue(
            catalog.clone(),
            Current {
                type_id: "GAPOWR".into(),
                remaining: 1,
                total: 10,
                ready: false,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            false,
            vec!["GAPOWR".into()],
        );
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state_near, &input, 4, &land, (0, 0));
        let card = find_build_hit(&hud, "GAPOWR");
        assert_eq!(
            sample_rgba(&canvas, card.x + 7, card.y + CLOCK_MARKER_Y),
            expected_half_blend_on_opaque(cameo_fallback, src_rgb)
        );

        // Paused: same clock frame still drawn (HOLD above overlay).
        let state_hold = state_with_queue(
            catalog.clone(),
            Current {
                type_id: "GAPOWR".into(),
                remaining: 5,
                total: 10,
                ready: false,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            true,
            vec!["GAPOWR".into()],
        );
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state_hold, &input, 4, &land, (0, 0));
        let card = find_build_hit(&hud, "GAPOWR");
        assert_eq!(
            sample_rgba(&canvas, card.x + 4, card.y + CLOCK_MARKER_Y),
            expected_half_blend_on_opaque(cameo_fallback, src_rgb),
            "paused head keeps clock overlay"
        );
        assert!(
            matches!(
                card.kind,
                HitKind::Build {
                    paused: true,
                    is_head: true,
                    ..
                }
            ),
            "pause hit semantics unchanged"
        );

        // Ready: no clock markers on any frame column.
        let state_ready = state_with_queue(
            catalog.clone(),
            Current {
                type_id: "GAPOWR".into(),
                remaining: 0,
                total: 10,
                ready: true,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            false,
            vec!["GAPOWR".into()],
        );
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state_ready, &input, 4, &land, (0, 0));
        let card = find_build_hit(&hud, "GAPOWR");
        for dx in 1..8 {
            let pix = sample_rgba(&canvas, card.x + dx, card.y + CLOCK_MARKER_Y);
            assert_eq!(
                [pix[0], pix[1], pix[2]],
                cameo_fallback,
                "ready must not blit clock frame {dx}"
            );
        }

        // Missing gclock2: no solid progress rect (no COLOR_DIM cover).
        let (root_miss, lib_miss) = test_lib();
        assert!(!root_miss.join("gclock2.shp").exists());
        let land_miss = empty_land(&lib_miss);
        let mut hud_miss = Hud {
            active_tab: TAB_STRUCTURES,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let state_miss = state_with_queue(
            catalog,
            Current {
                type_id: "GAPOWR".into(),
                remaining: 5,
                total: 10,
                ready: false,
                w: 1,
                h: 1,
                water_bound: false,
                adjacent: 1,
            },
            false,
            vec!["GAPOWR".into()],
        );
        canvas = Canvas::new();
        hud_miss.draw(
            &mut canvas,
            &lib_miss,
            &state_miss,
            &input,
            4,
            &land_miss,
            (0, 0),
        );
        let card = find_build_hit(&hud_miss, "GAPOWR");
        // Fallback cameo fill only — not a black α=140 progress slab.
        assert_eq!(
            sample_rgba(&canvas, card.x + card.w / 2, card.y + CLOCK_MARKER_Y),
            [cameo_fallback[0], cameo_fallback[1], cameo_fallback[2], 255]
        );
        assert!(hud_miss.sheet("gclock2.shp").is_none());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&root_miss);
    }

    #[test]
    fn support_slot_uses_same_clock_rule() {
        let (root, _) = test_lib();
        write_marker_gclock(&root, 8);
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen");
        let land = empty_land(&lib);
        let mut state = state_with(0, 0, Vec::new());
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                vec![SupportView {
                    key: "ParaDrop".into(),
                    kind: "paradrop",
                    icon: "GAPOWR".into(),
                    remaining: 5,
                    total: 10,
                    ready: false,
                    paused: true,
                }]
                .into_boxed_slice(),
            );
        }
        let mut hud = Hud {
            active_tab: TAB_DEFENSE,
            catalog_tab_ready: false,
            ..Hud::default()
        };
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        let slot = support_hit_for(&hud, "ParaDrop");
        let src_rgb = [252u8, 224, 80];
        let cameo_fallback = [26u8, 26, 24];
        assert_eq!(
            sample_rgba(&canvas, slot.x + 4, slot.y + CLOCK_MARKER_Y),
            expected_half_blend_on_opaque(cameo_fallback, src_rgb),
            "support progress shares cameo clock frames"
        );
        let _ = fs::remove_dir_all(&root);
    }

    fn support_view(
        key: &str,
        icon: &str,
        remaining: u32,
        total: u32,
        ready: bool,
        paused: bool,
    ) -> SupportView {
        SupportView {
            key: key.into(),
            kind: "paradrop",
            icon: icon.into(),
            remaining,
            total,
            ready,
            paused,
        }
    }

    fn support_hit_for(hud: &Hud, key: &str) -> HitRegion {
        let index = hud
            .support_keys
            .iter()
            .position(|k| k == key)
            .unwrap_or_else(|| panic!("cached support key {key}"));
        hud.hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Support { index: i, .. } if i == index))
            .cloned()
            .unwrap_or_else(|| panic!("support hit for {key}"))
    }

    #[test]
    fn support_recharge_order_preserves_original_click_indices() {
        let mut hud = Hud::default();
        let support = [
            support_view("Longest", "A", 0, 9000, true, false),
            support_view("Short", "B", 0, 4500, true, false),
            support_view("Another", "C", 0, 4500, true, false),
        ];
        hud.sync_support_cache(&support);
        assert_eq!(hud.support_order, [2, 1, 0]);
        assert_eq!(hud.support_keys, ["Longest", "Short", "Another"]);
    }

    #[test]
    fn support_ready_hit_arms_mode_unready_and_paused_block() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let mut state = state_with(0, 0, Vec::new());
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                vec![
                    support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                    support_view("AmerParaDrop", "GAPILE", 3, 10, false, false),
                    support_view("ChronoLegion", "GACNST", 0, 10, false, true),
                ]
                .into_boxed_slice(),
            );
        }
        let mut hud = Hud {
            active_tab: TAB_DEFENSE,
            catalog_tab_ready: false,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

        // Sorting changes visual order only. List indices remain the dispatch keys.
        let ready = support_hit_for(&hud, "ParaDrop");
        assert!(matches!(
            ready.kind,
            HitKind::Support {
                index: 0,
                ready: true,
                paused: false,
                remaining: 0
            }
        ));
        let charging = support_hit_for(&hud, "AmerParaDrop");
        let paused = support_hit_for(&hud, "ChronoLegion");

        assert!(matches!(
            charging.kind,
            HitKind::Support {
                index: 1,
                ready: false,
                remaining: 3,
                ..
            }
        ));
        assert!(matches!(
            paused.kind,
            HitKind::Support {
                index: 2,
                ready: false,
                paused: true,
                remaining: 0
            }
        ));

        let _ = hud.click(
            charging.x, charging.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(input.mode, Mode::Normal, "charging must not arm");
        assert!(!hud.take_target_prompt());

        let _ = hud.click(
            paused.x, paused.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(input.mode, Mode::Normal, "paused must not arm");
        assert!(!hud.take_target_prompt());

        let _ = hud.click(
            ready.x, ready.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(
            input.mode,
            Mode::Support("ParaDrop".into()),
            "ready hit arms with live key"
        );

        assert!(hud.take_target_prompt());
        assert!(!hud.take_target_prompt());
        // Same-screen second ready power keeps its own key (no name guess).
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                vec![
                    support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                    support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
                ]
                .into_boxed_slice(),
            );
        }
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let other = support_hit_for(&hud, "AmerParaDrop");
        let _ = hud.click(
            other.x, other.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(input.mode, Mode::Support("AmerParaDrop".into()));

        // HUD hit → map click → one Request::Support with the armed key.
        let poses: Vec<crate::motion::Pose> = Vec::new();
        input.down(40, 40);
        let req = input.up(40, 40, false, false, &state, &poses, Some((5, 6)));
        assert!(matches!(
            req,
            Some(Request::Support {
                ref key,
                x: 5,
                y: 6
            }) if key == "AmerParaDrop"
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn support_hud_draw_click_map_release_chain_cancel_and_stale() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let mut state = state_with(0, 0, Vec::new());
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                vec![
                    support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                    support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
                ]
                .into_boxed_slice(),
            );
        }
        let mut hud = Hud {
            active_tab: TAB_DEFENSE,
            catalog_tab_ready: false,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let mut canvas = Canvas::new();
        let poses: Vec<crate::motion::Pose> = Vec::new();

        // Real Hud.draw → first support click → map release emits once.
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let first = support_hit_for(&hud, "ParaDrop");
        let _ = hud.click(
            first.x, first.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(input.mode, Mode::Support("ParaDrop".into()));
        input.down(30, 30);
        let fired = input.up(30, 30, false, false, &state, &poses, Some((4, 5)));
        assert!(matches!(
            fired,
            Some(Request::Support {
                ref key,
                x: 4,
                y: 5
            }) if key == "ParaDrop"
        ));

        // Esc cancel: subsequent map release must not emit a support command.
        input.cancel();
        assert_eq!(input.mode, Mode::Normal);
        input.down(30, 30);
        assert!(
            input
                .up(30, 30, false, false, &state, &poses, Some((4, 5)))
                .is_none(),
            "Esc cancel must drop stale support release"
        );

        // Re-arm then right-click cancel: same no-emit guarantee.
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let again = support_hit_for(&hud, "ParaDrop");
        let _ = hud.click(
            again.x, again.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(input.mode, Mode::Support("ParaDrop".into()));
        input.cancel();
        assert_eq!(input.mode, Mode::Normal);
        input.down(30, 30);
        assert!(
            input
                .up(30, 30, false, false, &state, &poses, Some((8, 9)))
                .is_none(),
            "RMB cancel must drop stale support release"
        );

        // Stale availability: drawn ready, live state unready → click must not arm.
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let stale_slot = support_hit_for(&hud, "ParaDrop");
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                vec![
                    support_view("ParaDrop", "GAPOWR", 4, 10, false, false),
                    support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
                ]
                .into_boxed_slice(),
            );
        }
        let _ = hud.click(
            stale_slot.x,
            stale_slot.y,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert_eq!(input.mode, Mode::Normal, "unready live state must not arm");

        // Stale order: drawn [Para, Amer], live swapped without redraw → refuse wrong key.
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                vec![
                    support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                    support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
                ]
                .into_boxed_slice(),
            );
        }
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let para_slot = support_hit_for(&hud, "ParaDrop");
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                vec![
                    support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
                    support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                ]
                .into_boxed_slice(),
            );
        }
        let _ = hud.click(
            para_slot.x,
            para_slot.y,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert_eq!(
            input.mode,
            Mode::Normal,
            "list reorder must not arm a different support"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn aircraft_share_vehicle_panel_but_keep_their_own_queue() {
        let queues = [QueueView {
            tab: TAB_AIRCRAFT,
            head: head_current("ORCA", 6, 20, false),
            paused: false,
            items: vec!["ORCA".into()],
        }];
        assert_eq!(sidebar_tab(TAB_AIRCRAFT), TAB_VEHICLE);
        assert!(type_in_tab_queues(&queues, TAB_VEHICLE, "orca"));
        assert!(!type_in_tab_queues(&queues, TAB_VEHICLE, "MTNK"));
        assert!(!type_in_tab_queues(&queues, TAB_INFANTRY, "ORCA"));
    }

    fn vehicle_card(type_id: &str, enabled: bool) -> Card {
        Card {
            type_id: type_id.into(),
            kind: 1,
            tab: TAB_VEHICLE,
            cost: 700,
            ticks: 20,
            w: 1,
            h: 1,
            unlocked: enabled,
            enabled,
            water_bound: false,
            adjacent: 1,
        }
    }

    fn head_current(type_id: &str, remaining: u32, total: u32, ready: bool) -> Current {
        Current {
            type_id: type_id.into(),
            remaining,
            total,
            ready,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        }
    }

    fn state_with_queues(
        catalog: Vec<Card>,
        current: Option<Current>,
        queues: Vec<QueueView>,
    ) -> BattleResponse {
        let mut state = state_with(5000, 0, catalog);
        if let BattleResponse::State {
            current: cur,
            queues: qs,
            ..
        } = &mut state
        {
            *cur = current.map(Box::new);
            *qs = if queues.is_empty() {
                None
            } else {
                Some(queues.into_boxed_slice())
            };
        }
        state
    }

    #[test]
    fn tab_hotkey_picks_the_right_ready_queue_without_replacing_a_live_placement() {
        let state = state_with_queues(
            vec![
                structures_card("GAPOWR"),
                Card {
                    tab: TAB_DEFENSE,
                    unlocked: false,
                    enabled: false,
                    ..structures_card("GAWALL")
                },
            ],
            Some(head_current("GAPOWR", 0, 10, true)),
            vec![
                QueueView {
                    tab: TAB_STRUCTURES,
                    head: head_current("GAPOWR", 0, 10, true),
                    paused: false,
                    items: vec!["GAPOWR".into()],
                },
                QueueView {
                    tab: TAB_DEFENSE,
                    head: head_current("GAWALL", 0, 10, true),
                    paused: false,
                    items: vec!["GAWALL".into()],
                },
            ],
        );
        let mut hud = Hud::default();
        let mut input = Input::default();
        input.replace_selection([5]);
        assert!(hud.tab_hotkey(TAB_DEFENSE, &state, &mut input));
        assert_eq!(hud.active_tab, TAB_DEFENSE);
        assert_eq!(input.mode, Mode::Place("GAWALL".into()));
        assert!(input.selected.is_empty());
        assert!(!hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input));
        assert_eq!(hud.active_tab, TAB_STRUCTURES);
        assert_eq!(input.mode, Mode::Place("GAWALL".into()));
        input.cancel();
        hud.page_offset = 2;
        assert!(hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input));
        assert_eq!(hud.page_offset, 2);
        assert_eq!(input.mode, Mode::Place("GAPOWR".into()));
    }

    #[test]
    fn tab_hotkey_ignores_stale_current_and_only_places_matching_legacy_head() {
        let mut state = state_with_queues(
            vec![
                structures_card("GAPOWR"),
                Card {
                    tab: TAB_DEFENSE,
                    ..structures_card("GAWALL")
                },
            ],
            Some(head_current("GAPOWR", 0, 10, true)),
            vec![QueueView {
                tab: TAB_STRUCTURES,
                head: head_current("GAPOWR", 2, 10, false),
                paused: true,
                items: vec!["GAPOWR".into()],
            }],
        );
        let mut hud = Hud::default();
        let mut input = Input::default();
        hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input);
        assert_eq!(input.mode, Mode::Normal);
        if let BattleResponse::State { queues, .. } = &mut state {
            *queues = None;
        }
        hud.tab_hotkey(TAB_DEFENSE, &state, &mut input);
        assert_eq!(input.mode, Mode::Normal);
        hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input);
        assert_eq!(input.mode, Mode::Place("GAPOWR".into()));
    }

    #[test]
    fn tab_hotkey_only_navigates_populated_mobile_and_support_tabs() {
        let mut state = state_with_queues(
            vec![
                aircraft_card("ORCA", true),
                Card {
                    kind: 0,
                    tab: TAB_INFANTRY,
                    ..vehicle_card("E1", true)
                },
            ],
            None,
            vec![],
        );
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(Box::new([support_view(
                "ParaDrop", "PDROP", 0, 10, true, false,
            )]));
        }
        let mut hud = Hud::default();
        let mut input = Input::default();
        input.replace_selection([5]);
        for tab in [TAB_INFANTRY, TAB_VEHICLE, TAB_DEFENSE] {
            hud.tab_hotkey(tab, &state, &mut input);
            assert_eq!(hud.active_tab, tab);
            assert_eq!(input.mode, Mode::Normal);
            assert_eq!(input.selected, [5]);
        }
        hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input);
        assert_eq!(hud.active_tab, TAB_DEFENSE);
    }

    #[test]
    fn production_plate_uses_full_line_for_status_and_counter() {
        let mut canvas = Canvas::new();
        let white = [255; 4];
        let shaded = [80, 80, 80, 255];
        canvas.rect(0, 0, 128, 100, white);
        let cell = CameoSlot {
            x: 10,
            y: 10,
            w: 60,
            h: 48,
            side: 0,
        };
        let (ox, oy) = status_label_offset(60, 48, 32, CAMEO_BADGE_LINE, None);
        cell.badge(
            &mut canvas,
            "就绪",
            (32, CAMEO_STATUS_SIZE, None),
            (ox, oy),
            CAMEO_BADGE_LINE,
        );
        for dx in 0..60 {
            let color = if (12..48).contains(&dx) {
                shaded
            } else {
                white
            };
            assert_eq!(sample_rgba(&canvas, 10 + dx, 10), color);
        }
        let cell = CameoSlot { y: 60, ..cell };
        cell.badges(&mut canvas, Some("HOLD"), Some(12), None);
        for y in 60..79 {
            assert_eq!(sample_rgba(&canvas, 10, y), shaded);
        }
        assert_eq!(sample_rgba(&canvas, 68, 60), shaded);
        assert_eq!(sample_rgba(&canvas, 70, 60), white);
        assert_eq!(sample_rgba(&canvas, 10, 79), white);
        let mut digits = [0; usize::MAX.ilog10() as usize + 1];
        for n in [0, 1, 12, 101, usize::MAX] {
            assert_eq!(queue_digits(n, &mut digits), n.to_string());
        }
    }

    #[test]
    fn hovered_queue_rim_covers_the_clock_but_not_the_quantity_plate() {
        let (root, _) = test_lib();
        let pixels = [1u8; 60 * 48];
        write_bytes(&root.join("darken.shp"), &raw_shp(60, 48, &[&pixels]));
        write_bytes(
            &root.join("gclock2.shp"),
            &raw_shp(60, 48, &[&pixels, &pixels]),
        );
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen");
        let land = empty_land(&lib);
        let mut items = vec!["MTNK".to_owned(); 12];
        items.push("HTNK".into());
        let state = state_with_queues(
            vec![vehicle_card("MTNK", false), vehicle_card("HTNK", false)],
            None,
            vec![QueueView {
                tab: TAB_VEHICLE,
                head: head_current("MTNK", 5, 10, false),
                paused: true,
                items,
            }],
        );
        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        let head = find_build_hit(&hud, "MTNK");
        let tail = find_build_hit(&hud, "HTNK");
        assert!(matches!(
            head.kind,
            HitKind::Build {
                paused: true,
                quantity: 12,
                ..
            }
        ));
        assert!(matches!(
            tail.kind,
            HitKind::Build {
                paused: false,
                quantity: 1,
                ..
            }
        ));
        assert_eq!(
            sample_rgba(&canvas, head.x + 40, head.y + 36),
            expected_half_blend_on_opaque([26, 26, 24], [252, 224, 80])
        );
        assert_eq!(
            sample_rgba(&canvas, tail.x + 40, tail.y + 36),
            [12, 12, 11, 255]
        );
        for card in [&head, &tail] {
            input.hover = (card.x + 30, card.y + 24);
            hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
            assert!(hud.tip.is_empty());
            let ink = sidebar_ink(hud.side);
            let dark = sample_rgba(&canvas, card.x + card.w - 1, card.y);
            assert_eq!(dark, [51, 65, 80, 255]);
            for dx in 0..card.w {
                assert_eq!(sample_rgba(&canvas, card.x + dx, card.y + card.h - 1), ink);
            }
            for dy in 0..card.h {
                let (left, right) = if dy < CAMEO_BADGE_LINE + 2 {
                    (if card.x == head.x { dark } else { ink }, dark)
                } else {
                    (ink, ink)
                };
                assert_eq!(sample_rgba(&canvas, card.x, card.y + dy), left);
                assert_eq!(
                    sample_rgba(&canvas, card.x + card.w - 1, card.y + dy),
                    right
                );
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn multi_queue_same_tab_progress_pause_quantity_and_isolation() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let catalog = vec![
            vehicle_card("MTNK", true),
            vehicle_card("DEST", true),
            vehicle_card("HTNK", true),
        ];
        // War factory + shipyard share tab 3 with independent clocks / pause.
        let state = state_with_queues(
            catalog,
            Some(head_current("MTNK", 3, 10, false)),
            vec![
                QueueView {
                    tab: TAB_VEHICLE,
                    head: head_current("MTNK", 3, 10, false),
                    paused: false,
                    items: vec!["MTNK".into(), "MTNK".into(), "HTNK".into()],
                },
                QueueView {
                    tab: TAB_VEHICLE,
                    head: head_current("DEST", 7, 14, false),
                    paused: true,
                    items: vec!["DEST".into()],
                },
            ],
        );
        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        input.selected = vec![9];
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let mtnk = find_build_hit(&hud, "MTNK");
        let dest = find_build_hit(&hud, "DEST");
        let htnk = find_build_hit(&hud, "HTNK");
        assert!(matches!(
            mtnk.kind,
            HitKind::Build {
                ready: false,
                paused: false,
                is_head: true,
                queued: true,
                quantity: 2,
                enabled: true,
            }
        ));
        assert!(matches!(
            dest.kind,
            HitKind::Build {
                ready: false,
                paused: true,
                is_head: true,
                queued: true,
                quantity: 1,
                enabled: true,
            }
        ));
        assert!(matches!(
            htnk.kind,
            HitKind::Build {
                ready: false,
                paused: false,
                is_head: false,
                queued: true,
                quantity: 1,
                enabled: true,
            }
        ));
        assert!(
            show_cameo_quantity(2, true),
            "Only the two MTNK jobs, including the active head, count toward this badge"
        );
        assert!(
            show_cameo_quantity(1, false),
            "queued HTNK still shows quantity 1"
        );

        // Shipyard hold resume and war-factory produce stay independent hit targets.
        let mx = mtnk.x + mtnk.w / 2;
        let my = mtnk.y + mtnk.h / 2;
        let dx = dest.x + dest.w / 2;
        let dy = dest.y + dest.h / 2;
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let resume = hud.click(dx, dy, &state, &mut input, &mut speed, &land, &mut cam);
        assert!(matches!(
            resume,
            Some(Request::Build { type_id }) if same_type_id(&type_id, "DEST")
        ));
        let produce = hud.click(mx, my, &state, &mut input, &mut speed, &land, &mut cam);
        assert!(matches!(
            produce,
            Some(Request::Build { type_id }) if same_type_id(&type_id, "MTNK")
        ));
        assert_eq!(input.selected, vec![9]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn multi_queue_same_tab_full_queue_locked_keep_and_other_tab_untouched() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let mut locked_ship = vehicle_card("DEST", false);
        locked_ship.enabled = false;
        let mut locked_idle = vehicle_card("APOC", false);
        locked_idle.enabled = false;
        let catalog = vec![
            vehicle_card("MTNK", true),
            locked_ship,
            locked_idle,
            structures_card("GAPOWR"),
        ];
        let full_items = vec![
            "MTNK".into(),
            "MTNK".into(),
            "MTNK".into(),
            "MTNK".into(),
            "MTNK".into(),
        ];
        let state = state_with_queues(
            catalog,
            Some(head_current("GAPOWR", 2, 8, false)),
            vec![
                QueueView {
                    tab: TAB_STRUCTURES,
                    head: head_current("GAPOWR", 2, 8, false),
                    paused: false,
                    items: vec!["GAPOWR".into()],
                },
                QueueView {
                    tab: TAB_VEHICLE,
                    head: head_current("MTNK", 1, 10, false),
                    paused: false,
                    items: full_items,
                },
                QueueView {
                    tab: TAB_VEHICLE,
                    head: head_current("DEST", 4, 10, false),
                    paused: true,
                    items: vec!["DEST".into()],
                },
            ],
        );

        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let vehicle_hits: Vec<&HitRegion> = hud
            .hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .collect();
        assert_eq!(
            vehicle_hits.len(),
            2,
            "unlocked MTNK + locked queued DEST; idle locked APOC stays hidden"
        );
        assert!(same_type_id(&vehicle_hits[0].type_id, "MTNK"));
        assert!(same_type_id(&vehicle_hits[1].type_id, "DEST"));
        assert!(matches!(
            vehicle_hits[0].kind,
            HitKind::Build {
                is_head: true,
                queued: true,
                paused: false,
                ..
            }
        ));
        assert!(matches!(
            vehicle_hits[1].kind,
            HitKind::Build {
                is_head: true,
                queued: true,
                paused: true,
                enabled: false,
                ..
            }
        ));

        // Structures tab keeps its own queue; vehicle multi-queue must not leak pause/head.
        hud.active_tab = TAB_STRUCTURES;
        hud.page_offset = 0;
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        let power = find_build_hit(&hud, "GAPOWR");
        assert!(matches!(
            power.kind,
            HitKind::Build {
                is_head: true,
                paused: false,
                queued: true,
                ready: false,
                enabled: true,
                ..
            }
        ));
        assert!(
            hud.hits
                .iter()
                .filter(|h| matches!(h.kind, HitKind::Build { .. }))
                .all(|h| same_type_id(&h.type_id, "GAPOWR")),
            "vehicle queue heads must not appear on structures tab"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_queues_falls_back_to_current_without_tab_pollution() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        // Absent queues → legacy current overlay on the matching card.
        let state_legacy = state_with_queues(
            vec![structures_card("GAPOWR"), vehicle_card("MTNK", true)],
            Some(head_current("GAPOWR", 5, 10, false)),
            Vec::new(),
        );
        let mut hud = Hud {
            active_tab: TAB_STRUCTURES,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state_legacy, &input, 4, &land, (0, 0));
        let power = find_build_hit(&hud, "GAPOWR");
        assert!(matches!(
            power.kind,
            HitKind::Build {
                is_head: true,
                paused: false,
                ready: false,
                queued: false,
                enabled: true,
                ..
            }
        ));

        // Non-empty queues on another tab: vehicle tab must stay idle (no current bleed).
        let state_isolated = state_with_queues(
            vec![structures_card("GAPOWR"), vehicle_card("MTNK", true)],
            Some(head_current("GAPOWR", 5, 10, false)),
            vec![QueueView {
                tab: TAB_STRUCTURES,
                head: head_current("GAPOWR", 5, 10, false),
                paused: true,
                items: vec!["GAPOWR".into()],
            }],
        );
        hud.active_tab = TAB_VEHICLE;
        hud.page_offset = 0;
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state_isolated, &input, 4, &land, (0, 0));
        let tank = find_build_hit(&hud, "MTNK");
        assert!(matches!(
            tank.kind,
            HitKind::Build {
                is_head: false,
                paused: false,
                queued: false,
                ready: false,
                enabled: true,
                ..
            }
        ));

        let _ = fs::remove_dir_all(&root);
    }

    fn aircraft_card(type_id: &str, unlocked: bool) -> Card {
        Card {
            type_id: type_id.into(),
            kind: 1,
            tab: TAB_AIRCRAFT,
            cost: 1000,
            ticks: 30,
            w: 1,
            h: 1,
            unlocked,
            enabled: unlocked,
            water_bound: false,
            adjacent: 1,
        }
    }

    #[test]
    fn vehicle_panel_sorts_land_before_aircraft_with_independent_clocks() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        // Air listed first in catalog; panel order must still be land → air.
        let catalog = vec![
            aircraft_card("ORCA", true),
            vehicle_card("DEST", true),
            vehicle_card("MTNK", true),
        ];
        let state = state_with_queues(
            catalog,
            None,
            vec![
                QueueView {
                    tab: TAB_VEHICLE,
                    head: head_current("MTNK", 2, 10, false),
                    paused: false,
                    items: vec!["MTNK".into(), "MTNK".into()],
                },
                QueueView {
                    tab: TAB_VEHICLE,
                    head: head_current("DEST", 5, 12, false),
                    paused: true,
                    items: vec!["DEST".into()],
                },
                QueueView {
                    tab: TAB_AIRCRAFT,
                    head: head_current("ORCA", 8, 20, false),
                    paused: false,
                    items: vec!["ORCA".into(), "ORCA".into(), "ORCA".into()],
                },
            ],
        );
        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let builds: Vec<&HitRegion> = hud
            .hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .collect();
        assert_eq!(builds.len(), 3);
        assert!(same_type_id(&builds[0].type_id, "DEST"));
        assert!(same_type_id(&builds[1].type_id, "MTNK"));
        assert!(same_type_id(&builds[2].type_id, "ORCA"));
        assert!(matches!(
            builds[0].kind,
            HitKind::Build {
                is_head: true,
                paused: true,
                queued: true,
                ..
            }
        ));
        assert!(matches!(
            builds[1].kind,
            HitKind::Build {
                is_head: true,
                paused: false,
                queued: true,
                ..
            }
        ));
        assert!(matches!(
            builds[2].kind,
            HitKind::Build {
                is_head: true,
                paused: false,
                queued: true,
                ..
            }
        ));
        assert!(show_cameo_quantity(2, true));
        assert!(show_cameo_quantity(3, true));

        // Hover outline tip for production card.
        input.hover = (builds[1].x + 1, builds[1].y + 1);
        canvas = Canvas::new();
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert!(
            hud.tip.contains("MTNK"),
            "hovered production cameo must set tip"
        );

        // Resume shipyard hold must not touch war-factory / aircraft queues.
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let dest = find_build_hit(&hud, "DEST");
        let resume = hud.click(
            dest.x + dest.w / 2,
            dest.y + dest.h / 2,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert!(matches!(
            resume,
            Some(Request::Build { type_id }) if same_type_id(&type_id, "DEST")
        ));
        let orca = find_build_hit(&hud, "ORCA");
        let produce_air = hud.click(
            orca.x + orca.w / 2,
            orca.y + orca.h / 2,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert!(matches!(
            produce_air,
            Some(Request::Build { type_id }) if same_type_id(&type_id, "ORCA")
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn catalog_native_order_and_hover_use_cached_rules_names() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        // Catalog index / id letters would put HTNK before MTNK; native keys must win.
        let catalog = vec![
            aircraft_card("ORCA", true),
            vehicle_card("DEST", true),
            vehicle_card("HTNK", true),
            vehicle_card("MTNK", true),
        ];
        let state = state_with_queues(catalog, None, Vec::new());
        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            side: 0,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        // First draw: empty rules/CSF must keep catalog index (not DEST < MTNK letters).
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        let empty_order: Vec<&str> = hud
            .hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .map(|h| h.type_id.as_str())
            .collect();
        assert_eq!(empty_order, ["DEST", "HTNK", "MTNK", "ORCA"]);

        let rules = Ini::parse(
            b"[MTNK]\nAIBasePlanningSide=0\nTechLevel=2\nCost=700\nUIName=Name:MTNK\n\
              [DEST]\nAIBasePlanningSide=0\nNaval=yes\nTechLevel=2\nCost=1000\nUIName=Name:DEST\n\
              [ORCA]\nAIBasePlanningSide=0\nTechLevel=3\nCost=1000\nUIName=Name:ORCA\n\
              [HTNK]\nAIBasePlanningSide=1\nTechLevel=2\nCost=800\nUIName=Name:HTNK\n",
        )
        .unwrap();
        if let Some(assets) = hud.assets.as_mut() {
            assets.rules_ini = rules;
            assets.csf.clear();
            assets.csf.insert("name:mtnk".into(), "Grizzly Tank".into());
            assets.csf.insert("name:dest".into(), "Destroyer".into());
            assets.csf.insert("name:orca".into(), "Harrier".into());
            assets.csf.insert("name:htnk".into(), "Rhino Tank".into());
            assets.cameo_meta.clear();
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let builds: Vec<&HitRegion> = hud
            .hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .collect();
        assert_eq!(builds.len(), 4);
        assert!(same_type_id(&builds[0].type_id, "MTNK"));
        assert!(same_type_id(&builds[1].type_id, "ORCA"));
        assert!(same_type_id(&builds[2].type_id, "DEST"));
        assert!(same_type_id(&builds[3].type_id, "HTNK"));
        assert!(builds[0].title.contains("Grizzly Tank"));
        assert!(!builds[0].title.contains("MTNK"));
        assert!(builds[2].title.contains("Destroyer"));
        let hover_mtnk = (builds[0].x + 1, builds[0].y + 1);

        // Meta cache must survive a second draw (no per-frame INI/CSF refill).
        let cached = hud.assets.as_ref().map(|a| a.cameo_meta.len()).unwrap_or(0);
        assert!(cached >= 4);
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(
            hud.assets.as_ref().map(|a| a.cameo_meta.len()).unwrap_or(0),
            cached
        );

        input.hover = hover_mtnk;
        canvas = Canvas::new();
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert!(hud.tip.contains("Grizzly Tank"));
        assert!(!hud.tip.contains("MTNK"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn support_hover_tip_shows_ready_hold_and_timer() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let mut state = state_with(0, 0, Vec::new());
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                vec![
                    support_view("ParaDrop", "GAPOWR", 0, 150, true, false),
                    support_view("Nuke", "GAPOWR", 45, 150, false, true),
                    support_view("IronCurtain", "GAPOWR", 30, 150, false, false),
                ]
                .into_boxed_slice(),
            );
        }
        let mut hud = Hud {
            active_tab: TAB_DEFENSE,
            catalog_tab_ready: false,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let ready = support_hit_for(&hud, "ParaDrop");
        assert_eq!(ready.title, "ParaDrop\nREADY");
        let hold = support_hit_for(&hud, "Nuke");
        assert_eq!(hold.title, "Nuke\nHOLD 0:03");
        let charge = support_hit_for(&hud, "IronCurtain");
        assert_eq!(charge.title, "IronCurtain\n0:02");

        input.hover = (hold.x + 1, hold.y + 1);
        canvas = Canvas::new();
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert_eq!(hud.tip, "Nuke\nHOLD 0:03");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pause_quantity_hold_and_chinese_hover_tip_beside_card() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let catalog = vec![vehicle_card("MTNK", true)];
        let state = state_with_queues(
            catalog,
            Some(head_current("MTNK", 5, 10, false)),
            vec![QueueView {
                tab: TAB_VEHICLE,
                head: head_current("MTNK", 5, 10, false),
                paused: true,
                items: vec!["MTNK".into(), "MTNK".into(), "MTNK".into()],
            }],
        );
        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let mtnk = find_build_hit(&hud, "MTNK");
        assert!(matches!(
            mtnk.kind,
            HitKind::Build {
                paused: true,
                is_head: true,
                queued: true,
                ..
            }
        ));
        assert!(show_cameo_quantity(3, true));
        let tw = text_width("HOLD", 10);
        let count_x = quantity_label_offset(mtnk.w, text_width("3", 10)).0;
        let (ox, oy) = status_label_offset(mtnk.w, mtnk.h, tw, 10, Some(count_x));
        assert_eq!((ox, oy), (2, 1), "paused + quantity keeps HOLD top-left");

        if let Some(assets) = hud.assets.as_mut() {
            assets.csf.insert("name:mtnk".into(), "灰熊坦克".into());
            assets.rules_ini = Ini::parse(b"[MTNK]\nUIName=Name:MTNK\nCost=700\n").unwrap();
            assets.cameo_meta.clear();
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        let mtnk = find_build_hit(&hud, "MTNK");
        assert!(mtnk.title.contains("灰熊坦克"));
        assert!(
            mtnk.title.contains('\n'),
            "name and price stay on separate lines"
        );
        assert!(mtnk.title.contains("$700"));
        assert!(!mtnk.title.contains("未解锁"));
        assert!(!mtnk.title.contains("MTNK"));
        let tip_hit = (mtnk.x, mtnk.y, mtnk.w, mtnk.h);

        input.hover = (tip_hit.0 + 1, tip_hit.1 + 1);
        canvas = Canvas::new();
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert!(hud.tip.contains("灰熊坦克"));
        assert!(hud.tip.contains('\n'));
        let (tx, ty, tip_w, tip_h) = hud.tip_bounds.expect("measured tip plate");
        assert_eq!(tx, (tip_hit.0 + tip_hit.2 - 5).min(CANVAS_W - tip_w));
        assert_eq!(ty, tip_hit.1 + tip_hit.3 - 5);
        assert!(tip_w < 200 && ty + tip_h <= CANVAS_H);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn opening_side_ignores_captured_e1_and_keeps_allied_chrome_sort() {
        // Old per-frame type guessing treated player-owned E1 as Soviet and
        // flipped chrome offsets + own-side sort after a capture.
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let catalog = vec![vehicle_card("HTNK", true), vehicle_card("MTNK", true)];
        let mut state = state_with_queues(catalog, None, Vec::new());
        if let BattleResponse::State { units, .. } = &mut state {
            **units = vec![UnitDto {
                id: 7,
                side: 0,
                kind: 0,
                x: 3,
                y: 3,
                hp: 100,
                type_id: Some("E1".into()),
                max_hp: None,
                sight: None,
                sortie: false,
                stride: 0,
                stride_age: 0,
                air_height: 0,
                shared_control: false,
                flash_until: 0,
            }];
        }
        let mut hud = Hud::default();
        hud.set_side(0);
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        let rules = Ini::parse(
            b"[MTNK]\nAIBasePlanningSide=0\nTechLevel=2\nCost=700\nName=Grizzly\n\
              [HTNK]\nAIBasePlanningSide=1\nTechLevel=2\nCost=800\nName=Rhino\n",
        )
        .unwrap();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        if let Some(assets) = hud.assets.as_mut() {
            assets.rules_ini = rules;
            assets.cameo_meta.clear();
        }
        hud.active_tab = TAB_VEHICLE;
        hud.catalog_tab_ready = true;
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let repair = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Repair))
            .expect("repair");
        assert_eq!(
            repair.x,
            SIDEBAR_X + 20,
            "allied repair offset must survive player-owned E1"
        );

        let builds: Vec<&str> = hud
            .hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .map(|h| h.type_id.as_str())
            .collect();
        assert_eq!(builds, ["MTNK", "HTNK"], "own-side sort must stay Allied");

        // Hover tip copies title only when it changes (no whole-HitRegion clone).
        let mtnk = find_build_hit(&hud, "MTNK");
        input.hover = (mtnk.x + 1, mtnk.y + 1);
        canvas = Canvas::new();
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert!(!hud.tip.is_empty());
        assert_eq!(
            hud.hits
                .iter()
                .find(|h| matches!(h.kind, HitKind::Repair))
                .map(|h| h.x),
            Some(SIDEBAR_X + 20)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn report_controls_exposes_side_status_words_and_quantity() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let catalog = vec![vehicle_card("MTNK", true)];
        let state = state_with_queues(
            catalog,
            Some(head_current("MTNK", 5, 10, false)),
            vec![QueueView {
                tab: TAB_VEHICLE,
                head: head_current("MTNK", 5, 10, false),
                paused: true,
                items: vec!["MTNK".into(), "MTNK".into(), "MTNK".into()],
            }],
        );
        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        hud.set_side(1);
        let input = Input::default();
        let mut canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        if let Some(assets) = hud.assets.as_mut() {
            assets.csf.insert("txt_ready".into(), "就绪".into());
            assets.csf.insert("txt_hold".into(), "暂停".into());
            assets.csf.insert("name:mtnk".into(), "灰熊坦克".into());
            assets.rules_ini = Ini::parse(b"[MTNK]\nUIName=Name:MTNK\nCost=700\n").unwrap();
            assets.ready_label = "就绪".into();
            assets.hold_label = "暂停".into();
            assets.cameo_meta.clear();
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

        let report = hud.report_controls();
        assert_eq!(report["side"], 1);
        assert_eq!(report["ready_label"], "就绪");
        assert_eq!(report["hold_label"], "暂停");
        let cards = report["cards"].as_array().expect("cards");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["quantity"], 3);
        assert_eq!(cards[0]["label"], "灰熊坦克");
        assert!(cards[0]["name"].as_str().unwrap_or("").contains('\n'));
        assert!(cards[0]["paused"].as_bool().unwrap_or(false));

        // Missing language words fall back to English.
        assert_eq!(cameo_status_word(None, "TXT_READY", "READY"), "READY");
        assert_eq!(cameo_status_word(None, "TXT_HOLD", "HOLD"), "HOLD");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn csf_secondary_table_fills_missing_keys_only() {
        let mut out = HashMap::new();
        absorb_csf_entries(
            &mut out,
            HashMap::from([
                ("Name:MTNK".into(), "灰熊坦克".into()),
                ("Name:DEST".into(), String::new()),
            ]),
        );
        absorb_csf_entries(
            &mut out,
            HashMap::from([
                ("Name:MTNK".into(), "Grizzly Tank".into()),
                ("Name:DEST".into(), "Destroyer".into()),
                ("Name:ORCA".into(), "Harrier".into()),
            ]),
        );
        assert_eq!(out.get("name:mtnk").map(String::as_str), Some("灰熊坦克"));
        assert_eq!(out.get("name:dest").map(String::as_str), Some("Destroyer"));
        assert_eq!(out.get("name:orca").map(String::as_str), Some("Harrier"));
    }

    #[test]
    fn set_side_clamps_and_resets_strips_once() {
        let mut hud = Hud::default();
        hud.set_side(1);
        hud.cameo_strips = {
            let mut strips = CameoStripOrder::default();
            let _ = reconcile_catalog_items(
                &mut strips,
                &[vehicle_card("MTNK", true)],
                TAB_VEHICLE,
                &[],
                None,
                fallback_sort_key,
            );
            strips
        };
        assert!(!hud.cameo_strips.strip(TAB_VEHICLE).is_empty());
        hud.set_side(1);
        assert!(
            !hud.cameo_strips.strip(TAB_VEHICLE).is_empty(),
            "same side must keep retained strip"
        );
        hud.set_side(9);
        assert!(
            hud.cameo_strips.strip(TAB_VEHICLE).is_empty(),
            "clamp-to-allied side change clears strips"
        );
    }

    #[test]
    fn dual_column_last_odd_card_pages_into_view() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let slots = test_lib_cameo_slots();
        assert!(slots >= 4 && slots % 2 == 0);
        let total = slots + 1;
        let catalog: Vec<Card> = (0..total)
            .map(|i| vehicle_card(&format!("V{i:03}"), true))
            .collect();
        let last_id = format!("V{:03}", total - 1);
        let state = state_with_queues(catalog, None, Vec::new());
        let mut hud = Hud {
            active_tab: TAB_VEHICLE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let input = Input::default();
        let mut canvas = Canvas::new();

        let max = cameo_page_max_offset(total, slots, CAMEO_COLUMNS);
        assert_eq!(max, 2, "odd overflow must ceil-align to one column step");

        hud.page_offset = 0;
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(
            hud.hits
                .iter()
                .filter(|h| matches!(h.kind, HitKind::Build { .. }))
                .all(|h| !same_type_id(&h.type_id, &last_id)),
            "last odd card must start off-page"
        );

        hud.page_offset = max;
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.page_offset, max);
        assert!(
            hud.hits
                .iter()
                .any(|h| matches!(h.kind, HitKind::Build { .. })
                    && same_type_id(&h.type_id, &last_id)),
            "page-down must reveal the last odd production card"
        );

        hud.page_offset = max + CAMEO_COLUMNS;
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(
            hud.page_offset, max,
            "overscroll clamps to reachable offset"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mixed_support_production_odd_page_and_tip_timing() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let slots = test_lib_cameo_slots();
        let support_n = 3;
        let prod_n = slots - support_n + 1; // total = slots + 1 (odd overflow)
        let catalog: Vec<Card> = (0..prod_n)
            .map(|i| {
                let mut card = structures_card(&format!("B{i:03}"));
                card.tab = TAB_DEFENSE;
                card
            })
            .collect();
        let last_prod = format!("B{:03}", prod_n - 1);
        let mut state = state_with_queues(catalog, None, Vec::new());
        if let BattleResponse::State { support, .. } = &mut state {
            *support = Some(
                (0..support_n)
                    .map(|i| {
                        support_view(
                            &format!("S{i}"),
                            "GAPOWR",
                            if i == 1 { 45 } else { 0 },
                            150,
                            i == 0,
                            i == 1,
                        )
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            );
        }
        let mut hud = Hud {
            active_tab: TAB_DEFENSE,
            catalog_tab_ready: true,
            ..Hud::default()
        };
        let mut input = Input::default();
        let mut canvas = Canvas::new();
        let mut speed = 4u32;
        let mut cam = (0, 0);

        let total = support_n + prod_n;
        let max = cameo_page_max_offset(total, slots, CAMEO_COLUMNS);
        assert_eq!(max, 2);

        hud.page_offset = max;
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(
            hud.hits
                .iter()
                .any(|h| matches!(h.kind, HitKind::Build { .. })
                    && same_type_id(&h.type_id, &last_prod)),
            "mixed strip must page the last odd production card"
        );

        // Tip timing uses the on-page support row (page back to the head).
        hud.page_offset = 0;
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        let hold = support_hit_for(&hud, "S1");
        input.hover = (hold.x + 2, hold.y + 2);
        let t0 = Instant::now();
        hud.ui_clock = Some(t0);
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(hud.tip.is_empty());
        assert!(hud.tip_bounds.is_none());

        hud.ui_clock = Some(t0 + TIP_SHOW_DELAY);
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(hud.tip.contains("HOLD"));
        let bounds = hud.tip_bounds.expect("support tip plate");
        assert_eq!(bounds.0, (hold.x + hold.w - 5).min(CANVAS_W - bounds.2));
        assert_eq!(bounds.1, hold.y + hold.h - 5);

        let report = hud.report_controls();
        assert_eq!(report["tip"], hud.tip);
        assert_eq!(
            report["tip_bounds"],
            serde_json::json!([bounds.0, bounds.1, bounds.2, bounds.3])
        );

        // Move restarts the delay.
        input.hover = (hold.x + 3, hold.y + 2);
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(hud.tip.is_empty(), "pointer move must hide and retime");

        hud.ui_clock = Some(t0 + TIP_SHOW_DELAY + Duration::from_millis(500));
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(hud.tip.is_empty(), "retime still inside 1s delay");

        hud.ui_clock = Some(t0 + TIP_SHOW_DELAY * 2);
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(!hud.tip.is_empty());

        // 10s auto-hide from show time.
        let shown = hud.tip_shown_at.expect("shown");
        hud.ui_clock = Some(shown + TIP_HIDE_AFTER);
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(hud.tip.is_empty());
        assert!(hud.tip_bounds.is_none());
        assert!(hud.tip_suppress);

        // Click hide while tip is visible again.
        input.hover = (hold.x + 4, hold.y + 2);
        hud.ui_clock = Some(shown + TIP_HIDE_AFTER + Duration::from_millis(10));
        canvas = Canvas::new();
        settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        assert!(!hud.tip.is_empty());
        let _ = hud.click(
            hold.x + 4,
            hold.y + 2,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert!(hud.tip.is_empty());
        assert!(hud.tip_bounds.is_none());
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(hud.tip.is_empty(), "click suppress holds until move");

        let _ = fs::remove_dir_all(&root);
    }
}
