//! Native right-side battlefield HUD: sidebar chrome, production, radar, menu.

mod radar_events;

use std::collections::HashMap;

use radar_events::{CUE_RADAR_EVENT, RadarEventState, marker_flash_color};

use rera21_assets::ini::Ini;
use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;
use rera21_match::battle::support::SupportView;
use rera21_match::battle::{BattleResponse, Card, Current, Power, QueueView, Request, UnitDto};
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
const MENU_CONTRACT_X: i32 = 1145;
#[cfg(test)]
const MENU_CONTRACT_Y: i32 = 35;
#[cfg(test)]
const PAUSE_CONTRACT_X: i32 = 1234;
#[cfg(test)]
const PAUSE_CONTRACT_Y: i32 = 34;
const DIPLO_FALLBACK_W: i32 = 72;
const DIPLO_FALLBACK_H: i32 = 24;
const OPT_FALLBACK_W: i32 = 72;
const OPT_FALLBACK_H: i32 = 24;
const CREDITS_FALLBACK_H: i32 = 28;

const TICKS_PER_SECOND: u32 = 15;
const TAB_STRUCTURES: u8 = 0;
const TAB_DEFENSE: u8 = 1;
const TAB_INFANTRY: u8 = 2;
const TAB_VEHICLE: u8 = 3;
const CAMEO_COLUMNS: usize = 2;
const CAMEO_COLUMN_GAP: i32 = 3;
const CAMEO_ROW_GAP: i32 = 2;
const SIDEBAR_CARD_X: i32 = 22;
const SIDEBAR_CARD_Y: i32 = 1;
const PAGE_BUTTON_X: i32 = 38;
const PAGE_BUTTON_Y: i32 = 7;
const RADAR_INSET_LEFT: i32 = 13;
const RADAR_INSET_RIGHT: i32 = 15;
const RADAR_CAP: i32 = 256;
const CAMEO_CACHE_CAP: usize = 96;
const CAMEO_FALLBACK_W: i32 = 60;
const CAMEO_FALLBACK_H: i32 = 48;
const CREDITS_TEXT_LEFT: i32 = 15;
const CLOCK_TEXT_RIGHT: i32 = 10;
const MAX_SPEED: u32 = 9;
const MIN_SPEED: u32 = 1;
const CUE_TAB: u32 = 114;
const CUE_ICON_FLASH: u32 = 115;
const MAX_ICON_FLASHES: usize = 8;
const MAX_ICON_FLASH_TICKS: u32 = 3600;
/// Canvas ping half-size in radar pixels (rule colors only; not a substitute art asset).
const RADAR_EVENT_MARK_HALF: i32 = 3;

const COLOR_GOLD: [u8; 4] = [231, 216, 120, 255];
const COLOR_HOVER: [u8; 4] = [255, 240, 160, 255];
const COLOR_PANEL: [u8; 4] = [24, 28, 36, 230];
const COLOR_PANEL_EDGE: [u8; 4] = [180, 170, 120, 255];
const COLOR_TEXT: [u8; 4] = [230, 230, 220, 255];
const COLOR_DISABLED: [u8; 4] = [0, 0, 0, 140];
/// Cameo clock overlay opacity numerator/denominator (source α × 1/2).
const CLOCK_ALPHA_NUM: u16 = 1;
const CLOCK_ALPHA_DEN: u16 = 2;
const COLOR_OWN: [u8; 4] = [57, 252, 57, 255];
const COLOR_ENEMY: [u8; 4] = [252, 57, 57, 255];
const COLOR_NEUTRAL: [u8; 4] = [200, 200, 200, 255];
const COLOR_SELECT: [u8; 4] = [255, 255, 255, 255];

const RADAR_TYPE_IDS: &[&str] = &["GAAIRC", "AMRADR", "GARADR", "NARADR", "NAPSIS", "YARADR"];

const CAMEO_ALIASES: &[(&str, &str)] = &[
    ("NABRCK", "NAHAND"),
    ("GARADR", "GAAIRC"),
    ("YARADR", "NAPSIS"),
];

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

/// Right-side HUD with pause / menu overlays and production controls.
#[derive(Default)]
pub struct Hud {
    pub paused: bool,
    pub menu: bool,
    pub return_to_menu: bool,
    active_tab: u8,
    page_offset: usize,
    catalog_tab_ready: bool,
    tab_held_by_cue: bool,
    assets: Option<HudAssets>,
    hits: Vec<HitRegion>,
    tip: String,
    icon_flashes: HashMap<String, u32>,
    last_cue_seq: u32,
    side: u8,
    /// Skirmish seat color index `0..7` by raw unit `side`; empty seats stay `None`.
    /// Absent / all-`None` keeps campaign radar greens and reds.
    seat_colors: [Option<u8>; 10],
    /// `(rx, ry) → (dx, dy)` built once on first live radar draw this battle.
    radar_dx: Option<HashMap<(i32, i32), (i32, i32)>>,
    /// Cached isometric `(max_dx, max_dy)` shared by unit/event radar draws.
    /// Cleared only when the HUD is rebuilt (same lifetime as `radar_dx`).
    radar_extent: Option<(i32, i32)>,
    /// Mission cue 55 radar alerts (dedupe / expiry / visibility).
    radar_events: RadarEventState,
    /// Support list keys cached only when the live list identity changes.
    support_keys: Vec<String>,
    /// Support tip icons parallel to `support_keys` (no per-hit string copy).
    support_icons: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitKind {
    Menu,
    Pause,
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
        enabled: bool,
    },
    /// Sidebar support cameo by live list index; key resolved at click time.
    Support {
        index: usize,
        ready: bool,
        paused: bool,
        remaining: u32,
    },
    SpeedDown,
    SpeedUp,
    Continue,
    ReturnMenu,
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

struct ShpArt {
    w: i32,
    h: i32,
    frames: Vec<Image>,
}

struct HudAssets {
    cameo_pal: Option<Palette>,
    sheets: HashMap<String, ShpArt>,
    cameos: HashMap<String, Option<Image>>,
    cameo_order: Vec<String>,
    art_ini: Ini,
    rules_ini: Ini,
}

impl Hud {
    /// Bind minimap ownership colors by raw side for skirmish.
    /// Index is the unit `side` (`0..9`); value is palette index `0..7`; empty seats are `None`.
    pub fn set_seat_colors(&mut self, colors: [Option<u8>; 10]) {
        let mut out = [None; 10];
        for (i, slot) in colors.into_iter().enumerate() {
            out[i] = slot.map(|c| c % (crate::art::PLAYER_COLORS.len() as u8));
        }
        self.seat_colors = out;
    }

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
        _cam: (i32, i32),
    ) {
        self.ensure_assets(lib);
        self.hits.clear();
        self.tip.clear();

        let BattleResponse::State {
            tick,
            units,
            credits,
            catalog,
            current,
            queues,
            power,
            vision: _,
            mission,
            support,
            ..
        } = state
        else {
            self.draw_fallback_strip(c);
            return;
        };

        self.side = detect_side(units, self.side);
        self.apply_mission_cues(mission, *tick);

        let sx = SIDEBAR_X;
        let credits_h = self.art_h("credits.shp", CREDITS_FALLBACK_H);
        let top_h = self.art_h("top.shp", 32);
        let radar_name = if self.side == 2 {
            "radary.shp"
        } else {
            "radar.shp"
        };
        let radar_h = self.art_h(radar_name, 0).max(self.art_h("radar.shp", 168));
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
        let rules = self.rules_ini().unwrap_or(&empty_rules);
        // No !vision_active shortcut: opening without a powered radar stays offline chrome.
        let radar_live = !mission_offline && radar_display_online(units, power, rules);
        // Real radar SHP: frame 0 = offline emblem; last frame = blank online plate.
        let radar_frame = if radar_live {
            self.online_radar_frame(radar_name)
        } else {
            0
        };
        // Gap: when side-specific radar SHP is missing from the mounted mix,
        // fall back to radar.shp; no substitute ping art is invented here.
        if self.sheet(radar_name).is_some() {
            self.blit_sheet(c, radar_name, radar_frame, sx, radar_y);
        } else {
            self.blit_sheet(c, "radar.shp", radar_frame, sx, radar_y);
        }

        self.blit_sheet(c, "side1.shp", 0, sx, sidebar_start_y);
        for i in 0..repeater_count {
            let y = first_repeater_y + side2_h * i as i32;
            self.blit_sheet(c, "side2b.shp", 0, sx, y);
            self.blit_sheet(c, "side2.shp", 0, sx, y);
        }
        self.blit_sheet(c, "side3.shp", 0, sx, sidebar_end_y);
        self.blit_sheet(c, "addon.shp", 0, sx, sidebar_end_y + side3_h);

        let (ppx, ppy) = side_power_pos(self.side);
        self.draw_power_column(c, sx + ppx, first_repeater_y + ppy, power_column_h, power);
        self.draw_credits_clock(c, sx, 0, SIDEBAR_W, credits_h, *credits, *tick);

        let radar_w = self
            .art_w(radar_name, 0)
            .max(self.art_w("radar.shp", SIDEBAR_W));
        let mini = layout_minimap(sx, radar_y, radar_w, radar_h);
        self.draw_radar_units(c, mini, land, units, &input.selected, radar_live);
        // Offline / unpowered radar hides the plate; markers follow the same gate.
        self.draw_radar_event_markers(c, mini, land, *tick, radar_live);
        if radar_live {
            self.push_hit(region(
                mini.0,
                mini.1,
                mini.2,
                mini.3,
                HitKind::Radar,
                "",
                "雷达定位",
            ));
        } else {
            self.push_hit(region(
                mini.0,
                mini.1,
                mini.2,
                mini.3,
                HitKind::Consume,
                "",
                if mission_offline {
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
        // Opaque SHP bounds clipped to the top strip — dead chrome must not claim menu/pause.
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
            visible_sheet_hit(
                self.sheet("optbtn.shp"),
                usize::from(self.paused),
                opt_x,
                diplo_y,
                opt_w,
                opt_h,
            ),
            sx,
            top_band_y,
            SIDEBAR_W,
            top_band_h,
        );
        let menu_hot = point_in_box(input.hover, menu_box);
        let pause_hot = point_in_box(input.hover, pause_box);
        // Real hover highlight via SHP frame 1 when present; paused latch still wins on opt.
        let diplo_frame = usize::from(menu_hot);
        let opt_frame = if self.paused {
            1
        } else {
            usize::from(pause_hot)
        };
        self.blit_sheet(c, "diplobtn.shp", diplo_frame, diplo_x, diplo_y);
        self.blit_sheet(c, "optbtn.shp", opt_frame, opt_x, diplo_y);
        if menu_box.2 > 0 && menu_box.3 > 0 {
            self.push_hit(region(
                menu_box.0,
                menu_box.1,
                menu_box.2,
                menu_box.3,
                HitKind::Menu,
                "",
                "暂停菜单",
            ));
        }
        if pause_box.2 > 0 && pause_box.3 > 0 {
            self.push_hit(region(
                pause_box.0,
                pause_box.1,
                pause_box.2,
                pause_box.3,
                HitKind::Pause,
                "",
                "暂停/继续",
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
        if has_catalog {
            self.draw_catalog_cameos(
                c,
                lib,
                card_ox,
                card_oy,
                slots,
                cw,
                ch,
                catalog,
                queues.as_deref(),
                current.as_deref(),
                support_list,
                *tick,
            );
        } else if has_support && self.active_tab == TAB_DEFENSE {
            self.draw_support_cameos(c, lib, card_ox, card_oy, slots, cw, ch, support_list);
        } else {
            self.draw_empty_slots(card_ox, card_oy, slots, cw, ch);
        }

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

        self.draw_mission_texts(c, mission.as_deref());
        if self.paused && !self.menu {
            c.text("PAUSED", 24, 24, 18, COLOR_GOLD);
        }
        if self.menu {
            self.draw_menu_overlay(c, speed, input.hover);
        }

        if let Some(hit) = self.hit_at(input.hover.0, input.hover.1) {
            if !hit.catch_all {
                c.outline(hit.x, hit.y, hit.w, hit.h, COLOR_HOVER);
                let tip_src = match hit.kind {
                    HitKind::Support { index, .. } => self
                        .support_icons
                        .get(index)
                        .map(String::as_str)
                        .unwrap_or(""),
                    _ => hit.title.as_str(),
                };
                if !tip_src.is_empty() {
                    if self.tip != tip_src {
                        self.tip = tip_src.to_string();
                    }
                    c.text(&self.tip, 16, CANVAS_H - 28, 12, COLOR_GOLD);
                }
            }
        }

        match &input.mode {
            Mode::Repair => c.text("REPAIR", BATTLE_W / 2 - 40, 8, 14, COLOR_GOLD),
            Mode::Sell => c.text("SELL", BATTLE_W / 2 - 24, 8, 14, COLOR_GOLD),
            Mode::Place(id) => {
                let label = format!("PLACE {id}");
                c.text(&label, 16, 8, 12, COLOR_GOLD);
            }
            Mode::AttackMove => c.text("ATTACK MOVE", BATTLE_W / 2 - 60, 8, 14, COLOR_GOLD),
            Mode::Normal | Mode::Support(_) => {}
        }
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
            if !self
                .hits
                .iter()
                .any(|h| matches!(h.kind, HitKind::Continue))
            {
                self.rebuild_menu_hits(*speed);
            }
            if let Some(hit) = self.hit_at(x, y).cloned() {
                return self.handle_hit(&hit, state, input, speed, land, cam, x, y);
            }
            return None;
        }

        if self.hits.is_empty() {
            self.seed_contract_hits();
        }

        let hit = self.hit_at(x, y).cloned()?;
        self.handle_hit(&hit, state, input, speed, land, cam, x, y)
    }

    /// Right-click on HUD: pause / cancel queued production; otherwise consume.
    /// Never issues ground orders; selection is left intact by the caller.
    pub fn right_click(&mut self, x: i32, y: i32, input: &mut Input) -> Option<Request> {
        input.hover = (x, y);
        if self.menu {
            return None;
        }
        if self.hits.is_empty() {
            self.seed_contract_hits();
        }
        let hit = self.hit_at(x, y).cloned()?;
        match hit.kind {
            HitKind::Build {
                ready,
                paused,
                is_head,
                queued,
                ..
            } => {
                let type_id = hit.type_id.clone();
                if type_id.is_empty() || !queued {
                    return None;
                }
                // In-progress head (not paused, not ready): pause this card only.
                if is_head && !paused && !ready {
                    return Some(Request::PauseBuild { type_id });
                }
                // Ready / paused / queued extras: cancel the matching type.
                if matches!(&input.mode, Mode::Place(id) if same_type_id(id, &type_id)) {
                    input.mode = Mode::Normal;
                }
                Some(Request::CancelBuild {
                    type_id: Some(type_id),
                })
            }
            _ => None,
        }
    }
}

impl Hud {
    #[allow(clippy::too_many_arguments)]
    fn handle_hit(
        &mut self,
        hit: &HitRegion,
        state: &BattleResponse,
        input: &mut Input,
        speed: &mut u32,
        land: &Terrain,
        cam: &mut (i32, i32),
        x: i32,
        y: i32,
    ) -> Option<Request> {
        match hit.kind {
            HitKind::Menu => {
                self.menu = true;
                self.paused = true;
                self.rebuild_menu_hits(*speed);
                None
            }
            HitKind::Pause => {
                self.paused = !self.paused;
                None
            }
            HitKind::Continue => {
                self.menu = false;
                self.paused = false;
                None
            }
            HitKind::ReturnMenu => {
                self.menu = false;
                self.return_to_menu = true;
                None
            }
            HitKind::SpeedDown => {
                *speed = (*speed).saturating_sub(1).max(MIN_SPEED);
                self.rebuild_menu_hits(*speed);
                None
            }
            HitKind::SpeedUp => {
                *speed = (*speed).saturating_add(1).min(MAX_SPEED);
                self.rebuild_menu_hits(*speed);
                None
            }
            HitKind::Repair => {
                input.mode = if matches!(input.mode, Mode::Repair) {
                    Mode::Normal
                } else {
                    Mode::Repair
                };
                None
            }
            HitKind::Sell => {
                input.mode = if matches!(input.mode, Mode::Sell) {
                    Mode::Normal
                } else {
                    Mode::Sell
                };
                None
            }
            HitKind::Tab(tab) => {
                if self.active_tab != tab {
                    self.active_tab = tab;
                    self.page_offset = 0;
                }
                None
            }
            HitKind::PageUp => {
                self.page_offset = self.page_offset.saturating_sub(CAMEO_COLUMNS);
                None
            }
            HitKind::PageDown => {
                self.page_offset = self.page_offset.saturating_add(CAMEO_COLUMNS);
                None
            }
            HitKind::Radar => {
                let lx = x - hit.x;
                let ly = y - hit.y;
                if let Some((cx, cy)) = pick_radar_cell(land, lx, ly, hit.w, hit.h) {
                    *cam = land.world(cx, cy);
                }
                None
            }
            HitKind::Build {
                ready,
                paused,
                is_head,
                enabled,
                ..
            } => {
                let type_id = hit.type_id.clone();
                if type_id.is_empty() {
                    return None;
                }
                if ready {
                    input.mode = Mode::Place(type_id);
                    return None;
                }
                // Start / resume leaves placement (ready card re-enters Place later).
                if matches!(input.mode, Mode::Place(_)) {
                    input.mode = Mode::Normal;
                }
                if is_head && paused {
                    return Some(Request::Build { type_id });
                }
                if !enabled {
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
                input.mode = Mode::Support(item.key.clone());
                None
            }
            HitKind::Consume => None,
        }
    }

    fn seed_contract_hits(&mut self) {
        self.hits.clear();
        // Allied fallback strip: (1145,35) menu, (1234,34) pause — sprite-sized, not half-sidebar.
        let (dip_x, dip_y) = side_diplo_pos(0);
        let diplo_x = SIDEBAR_X + dip_x;
        let diplo_y = CREDITS_FALLBACK_H + dip_y;
        self.push_hit(region(
            diplo_x,
            diplo_y,
            DIPLO_FALLBACK_W,
            DIPLO_FALLBACK_H,
            HitKind::Menu,
            "",
            "暂停菜单",
        ));
        self.push_hit(region(
            diplo_x + DIPLO_FALLBACK_W,
            diplo_y,
            OPT_FALLBACK_W,
            OPT_FALLBACK_H,
            HitKind::Pause,
            "",
            "暂停/继续",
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

    fn push_hit(&mut self, hit: HitRegion) {
        self.hits.push(hit);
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
        let sidebar_pal = load_pal(lib, "sidebar.pal");
        let cameo_pal = load_pal(lib, "cameo.pal");
        let radar_pal = load_pal(lib, "radaryuri.pal");
        // Profile owns classic/md priority; missing names fall through the chain.
        let art_ini = load_ini_chain(lib, lib.art_ini_names());
        let rules_ini = load_ini_chain(lib, lib.rules_ini_names());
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
                sheets.insert((*name).to_string(), art);
            }
        }
        self.assets = Some(HudAssets {
            cameo_pal,
            sheets,
            cameos: HashMap::new(),
            cameo_order: Vec::new(),
            art_ini,
            rules_ini,
        });
    }

    fn sheet(&self, name: &str) -> Option<&ShpArt> {
        self.assets.as_ref()?.sheets.get(name)
    }

    fn rules_ini(&self) -> Option<&Ini> {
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
        if let Some(img) = art.frames.get(frame).or_else(|| art.frames.first()) {
            c.blit(img, x, y);
        }
    }

    fn online_radar_frame(&self, name: &str) -> usize {
        let Some(art) = self.sheet(name).or_else(|| self.sheet("radar.shp")) else {
            return 0;
        };
        art.frames.len().saturating_sub(1)
    }

    fn cameo_cell_size(&self) -> (i32, i32) {
        if let Some(img) = self
            .assets
            .as_ref()
            .and_then(|assets| assets.cameos.values().flatten().next())
        {
            return (img.w as i32, img.h as i32);
        }
        (CAMEO_FALLBACK_W, CAMEO_FALLBACK_H)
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

    /// Refresh support tip/key cache only when the live list identity changes.
    fn sync_support_cache(&mut self, support: &[SupportView]) {
        let same = self.support_keys.len() == support.len()
            && self
                .support_keys
                .iter()
                .zip(support.iter())
                .all(|(k, s)| k == &s.key)
            && self
                .support_icons
                .iter()
                .zip(support.iter())
                .all(|(icon, s)| icon == &s.icon);
        if same {
            return;
        }
        self.support_keys.clear();
        self.support_icons.clear();
        self.support_keys
            .extend(support.iter().map(|s| s.key.clone()));
        self.support_icons
            .extend(support.iter().map(|s| s.icon.clone()));
    }

    fn draw_fallback_strip(&mut self, c: &mut Canvas) {
        c.rect(SIDEBAR_X, 0, SIDEBAR_W, CANVAS_H, [32, 32, 40, 255]);
        c.text("HUD", SIDEBAR_X + 8, 12, 14, COLOR_GOLD);
        self.seed_contract_hits();
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_credits_clock(
        &self,
        c: &mut Canvas,
        sx: i32,
        sy: i32,
        width: i32,
        height: i32,
        credits: u32,
        tick: u32,
    ) {
        let mid_y = sy + height / 2 - 3;
        c.text(
            &credits.to_string(),
            sx + CREDITS_TEXT_LEFT,
            mid_y,
            12,
            COLOR_GOLD,
        );
        let clock = format_sim_clock(tick);
        let clock_x = sx + width - CLOCK_TEXT_RIGHT - text_width(&clock, 12);
        c.text(&clock, clock_x, mid_y, 12, COLOR_GOLD);
    }

    fn draw_power_column(&self, c: &mut Canvas, x: i32, y: i32, column_h: i32, power: &Power) {
        let Some(art) = self.sheet("powerp.shp") else {
            let label = format!("PWR {}/{}", power.output, power.drain);
            c.text(&label, x, y + column_h.max(0) / 2, 10, COLOR_GOLD);
            return;
        };
        let pip_h = art.h.max(1);
        let spacing = pip_h + 1;
        let height = column_h.max(pip_h);
        if let Some(img) = art.frames.first() {
            let mut py = height - pip_h;
            loop {
                c.blit(img, x, y + py);
                if py <= 0 {
                    break;
                }
                py = (py - pip_h).max(0);
            }
        }
        let max_power = power.output.max(power.drain).max(0);
        if max_power <= 0 {
            return;
        }
        let power_fraction = (power.drain as f64 / max_power as f64).clamp(0.0, 1.0);
        let yellow_fraction =
            ((power.output - power.drain).clamp(0, 100) as f64 / max_power as f64).clamp(0.0, 1.0);
        let used = compute_power_bar_height(max_power, height);
        let red_count = ((power_fraction * used as f64) / spacing as f64)
            .floor()
            .max(1.0) as i32;
        let yellow_count = ((yellow_fraction * used as f64) / spacing as f64).floor() as i32;
        let green_count = (((1.0 - power_fraction - yellow_fraction).max(0.0) * used as f64)
            / spacing as f64)
            .floor() as i32;
        let green_frame = 1.min(art.frames.len().saturating_sub(1));
        let yellow_frame = 2.min(art.frames.len().saturating_sub(1));
        let red_frame = 3.min(art.frames.len().saturating_sub(1));
        let mut target_y = height - pip_h;
        for _ in 0..red_count {
            if target_y < 0 {
                break;
            }
            if let Some(img) = art.frames.get(red_frame) {
                c.blit(img, x, y + target_y);
            }
            target_y -= spacing;
        }
        for _ in 0..yellow_count {
            if target_y < 0 {
                break;
            }
            if let Some(img) = art.frames.get(yellow_frame) {
                c.blit(img, x, y + target_y);
            }
            target_y -= spacing;
        }
        for _ in 0..green_count {
            if target_y < 0 {
                break;
            }
            if let Some(img) = art.frames.get(green_frame) {
                c.blit(img, x, y + target_y);
            }
            target_y -= spacing;
        }
    }

    fn draw_radar_units(
        &mut self,
        c: &mut Canvas,
        mini: (i32, i32, i32, i32),
        land: &Terrain,
        units: &[UnitDto],
        selected: &[u32],
        radar_live: bool,
    ) {
        if !radar_live {
            return;
        }
        let (mx, my, mw, mh) = mini;
        c.rect(mx, my, mw, mh, [8, 12, 8, 255]);
        let (max_dx, max_dy) = *self
            .radar_extent
            .get_or_insert_with(|| map_dx_dy_extent(&land.map));
        let grid_w = (max_dx + 1)
            .max((land.map.width as i32).saturating_mul(2))
            .max(1);
        let grid_h = (max_dy + 1)
            .max((land.map.height as i32).saturating_mul(2))
            .max(1);
        let scale = (RADAR_CAP as f64 / grid_w.max(grid_h) as f64).min(1.0);
        let rw = ((grid_w as f64) * scale).ceil().max(1.0) as i32;
        let rh = ((grid_h as f64) * scale).ceil().max(1.0) as i32;
        let index = self
            .radar_dx
            .get_or_insert_with(|| build_dx_index(&land.map));
        for unit in units {
            if unit.hp <= 0 {
                continue;
            }
            let Some(&(dx, dy)) = index.get(&(unit.x, unit.y)) else {
                continue;
            };
            let ux = mx + ((dx as f64 * scale) as i32).saturating_mul(mw) / rw;
            let uy = my + ((dy as f64 * scale) as i32).saturating_mul(mh) / rh;
            let color = radar_unit_rgba(unit.side, selected.contains(&unit.id), &self.seat_colors);
            c.rect(ux, uy, 2, 2, color);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_catalog_cameos(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        origin_x: i32,
        origin_y: i32,
        slots: usize,
        cw: i32,
        ch: i32,
        catalog: &[Card],
        queues: Option<&[QueueView]>,
        current: Option<&Current>,
        support: &[SupportView],
        tick: u32,
    ) {
        let support_items: &[SupportView] = if self.active_tab == TAB_DEFENSE {
            support
        } else {
            &[]
        };
        let tab = self.active_tab;
        // Non-empty `queues` owns tab state (multi-record same tab ok). Empty/absent keeps
        // legacy `current` fallback so other-tab current cannot paint onto recorded tabs.
        let queue_slice = queues.unwrap_or(&[]);
        let queues_nonempty = !queue_slice.is_empty();
        // Hide locked cards; keep unlocked + in-queue (building/ready/paused) compact from slot 0.
        let items: Vec<&Card> = catalog
            .iter()
            .filter(|card| card.tab == tab)
            .filter(|card| {
                if card.enabled {
                    return true;
                }
                let id = card.type_id.as_str();
                if queues_nonempty {
                    return type_in_tab_queues(queue_slice, tab, id);
                }
                current
                    .map(|h| same_type_id(&h.type_id, id))
                    .unwrap_or(false)
            })
            .collect();
        let total = support_items.len() + items.len();
        let max_offset = total.saturating_sub(slots);
        if self.page_offset > max_offset {
            self.page_offset = max_offset - (max_offset % CAMEO_COLUMNS);
        }

        for slot in 0..slots {
            let col = (slot % CAMEO_COLUMNS) as i32;
            let row = (slot / CAMEO_COLUMNS) as i32;
            let x = origin_x + (CAMEO_COLUMN_GAP + cw) * col;
            let y = origin_y + (CAMEO_ROW_GAP + ch) * row;
            let index = self.page_offset + slot;
            if index < support_items.len() {
                self.paint_support_slot(c, lib, x, y, cw, ch, index, &support_items[index]);
                continue;
            }
            let Some(item) = items.get(index - support_items.len()) else {
                self.push_hit(region(x, y, cw, ch, HitKind::Consume, "", ""));
                continue;
            };
            let type_id = item.type_id.clone();
            self.blit_cameo_or_label(c, lib, &type_id, x, y, cw, ch);
            if icon_flash_active(&mut self.icon_flashes, &type_id, tick) {
                let flash = if tick & 4 == 0 {
                    [255, 240, 160, 110]
                } else {
                    [255, 240, 160, 30]
                };
                c.rect(x, y, cw, ch, flash);
            }
            let matched = if queues_nonempty {
                queue_for_type(queue_slice, tab, &type_id)
            } else {
                None
            };
            let (is_head, paused, head_ref, queued_count) = if let Some(q) = matched {
                let is_head = same_type_id(&q.head.type_id, &type_id);
                let queued_count = count_queued_type(&q.items, &type_id);
                (is_head, q.paused, Some(&q.head), queued_count)
            } else if !queues_nonempty {
                // Legacy single `current` when queues absent/empty (items stay empty).
                let is_head = current
                    .map(|h| same_type_id(&h.type_id, &type_id))
                    .unwrap_or(false);
                (is_head, false, current, 0)
            } else {
                (false, false, None, 0)
            };
            let head_busy = is_head && head_ref.map(|h| !h.ready).unwrap_or(false);
            // Queue head already uses the clock; skip a second disabled dim pass.
            if !item.enabled && !head_busy {
                c.rect(x, y, cw, ch, COLOR_DISABLED);
            }
            if is_head {
                if let Some(h) = head_ref {
                    if !h.ready {
                        self.blit_cameo_clock(c, x, y, h.remaining, h.total);
                    }
                    // READY / HOLD sit above the clock overlay.
                    if h.ready {
                        draw_centered_label(c, "READY", (x, y, cw, ch), 10, COLOR_GOLD);
                    } else if paused {
                        draw_hold_label(c, x, y, cw, ch, queued_count);
                    }
                }
            }
            if show_cameo_quantity(queued_count, is_head) {
                let q = format!("{}", queued_count.min(99));
                c.text(&q, x + cw - 12, y + 2, 10, COLOR_GOLD);
            }
            let ready = is_head && head_ref.map(|h| h.ready).unwrap_or(false);
            let title = build_cameo_title(&type_id, item.cost, item.enabled, ready);
            self.push_hit(HitRegion {
                x,
                y,
                w: cw,
                h: ch,
                kind: HitKind::Build {
                    ready,
                    paused: is_head && paused,
                    is_head,
                    queued: queued_count > 0,
                    enabled: item.enabled,
                },
                type_id,
                title,
                catch_all: false,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_support_cameos(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        origin_x: i32,
        origin_y: i32,
        slots: usize,
        cw: i32,
        ch: i32,
        support: &[SupportView],
    ) {
        let max_offset = support.len().saturating_sub(slots);
        if self.page_offset > max_offset {
            self.page_offset = max_offset - (max_offset % CAMEO_COLUMNS);
        }
        for slot in 0..slots {
            let col = (slot % CAMEO_COLUMNS) as i32;
            let row = (slot / CAMEO_COLUMNS) as i32;
            let x = origin_x + (CAMEO_COLUMN_GAP + cw) * col;
            let y = origin_y + (CAMEO_ROW_GAP + ch) * row;
            let index = self.page_offset + slot;
            if let Some(item) = support.get(index) {
                self.paint_support_slot(c, lib, x, y, cw, ch, index, item);
            } else {
                self.push_hit(region(x, y, cw, ch, HitKind::Consume, "", ""));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_support_slot(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        x: i32,
        y: i32,
        cw: i32,
        ch: i32,
        index: usize,
        item: &SupportView,
    ) {
        self.blit_cameo_or_label(c, lib, &item.icon, x, y, cw, ch);
        if !item.ready {
            self.blit_cameo_clock(c, x, y, item.remaining, item.total);
        }
        // READY / HOLD sit above the clock overlay (same rule as production).
        if item.ready {
            draw_centered_label(c, "READY", (x, y, cw, ch), 10, COLOR_GOLD);
        } else if item.paused {
            draw_hold_label(c, x, y, cw, ch, 1);
        }
        // Index + availability only — key/icon live in the support cache, not per hit.
        self.push_hit(HitRegion {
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
            title: String::new(),
            catch_all: false,
        });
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

    fn draw_empty_slots(&mut self, origin_x: i32, origin_y: i32, slots: usize, cw: i32, ch: i32) {
        for slot in 0..slots {
            let col = (slot % CAMEO_COLUMNS) as i32;
            let row = (slot / CAMEO_COLUMNS) as i32;
            let x = origin_x + (CAMEO_COLUMN_GAP + cw) * col;
            let y = origin_y + (CAMEO_ROW_GAP + ch) * row;
            self.push_hit(region(x, y, cw, ch, HitKind::Consume, "", ""));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_cameo_or_label(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        type_id: &str,
        x: i32,
        y: i32,
        cw: i32,
        ch: i32,
    ) {
        if let Some(img) = self.load_cameo(lib, type_id) {
            c.blit(&img, x, y);
        } else {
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
    }

    fn load_cameo(&mut self, lib: &Library, type_or_icon: &str) -> Option<Image> {
        let key = normalize_type_id(type_or_icon);
        if key.is_empty() {
            return None;
        }
        if let Some(assets) = self.assets.as_ref() {
            if let Some(hit) = assets.cameos.get(&key) {
                return hit.clone();
            }
        }
        let (shp_name, pal) = {
            let assets = self.assets.as_ref()?;
            let name = resolve_cameo_shp_name(&assets.art_ini, &assets.rules_ini, &key)
                .or_else(|| guess_cameo_shp(&key))?;
            (name, assets.cameo_pal.clone())
        };
        let img =
            load_shp_art(lib, &shp_name, pal.as_ref()).and_then(|a| a.frames.into_iter().next());
        if let Some(assets) = self.assets.as_mut() {
            if assets.cameo_order.len() >= CAMEO_CACHE_CAP {
                if let Some(old) = assets.cameo_order.first().cloned() {
                    assets.cameos.remove(&old);
                    assets.cameo_order.remove(0);
                }
            }
            assets.cameo_order.push(key.clone());
            assets.cameos.insert(key, img.clone());
        }
        img
    }

    fn draw_mission_texts(&self, c: &mut Canvas, mission: Option<&MissionStatus>) {
        let Some(mission) = mission else {
            return;
        };
        let mut y = 48i32;
        for text in mission.texts.iter().take(4) {
            if text.is_empty() {
                continue;
            }
            c.text(text, 16, y, 12, COLOR_TEXT);
            y += 16;
        }
        if let Some(secs) = mission.timer_seconds {
            let label = mission.timer_label.as_deref().unwrap_or("TIMER");
            let clock = format!("{label} {}", format_timer_secs(secs));
            c.text(&clock, 16, y, 12, COLOR_GOLD);
        }
    }

    fn draw_menu_overlay(&mut self, c: &mut Canvas, speed: u32, hover: (i32, i32)) {
        c.rect(0, 0, BATTLE_W, CANVAS_H, [0, 0, 0, 120]);
        let pw = 320i32;
        let ph = 220i32;
        let px = (BATTLE_W - pw) / 2;
        let py = (CANVAS_H - ph) / 2;
        c.rect(px, py, pw, ph, COLOR_PANEL);
        c.outline(px, py, pw, ph, COLOR_PANEL_EDGE);
        c.text("MENU", px + 24, py + 20, 18, COLOR_GOLD);

        let row_y = py + 70;
        let minus = (px + 40, row_y, 36, 28);
        let plus = (px + pw - 76, row_y, 36, 28);
        let cont = (px + 40, py + 120, pw - 80, 32);
        let ret = (px + 40, py + 164, pw - 80, 32);
        draw_button(c, minus, "-", hover);
        let speed_label = format!("SPEED {speed}");
        c.text(
            &speed_label,
            px + pw / 2 - text_width(&speed_label, 14) / 2,
            row_y + 6,
            14,
            COLOR_TEXT,
        );
        draw_button(c, plus, "+", hover);
        draw_button(c, cont, "CONTINUE", hover);
        draw_button(c, ret, "RETURN TO MENU", hover);
        self.rebuild_menu_hits(speed);
    }

    fn rebuild_menu_hits(&mut self, _speed: u32) {
        let pw = 320i32;
        let px = (BATTLE_W - pw) / 2;
        let py = (CANVAS_H - 220) / 2;
        self.hits
            .retain(|h| matches!(h.kind, HitKind::Menu | HitKind::Pause));
        let row_y = py + 70;
        self.push_hit(region(
            px + 40,
            row_y,
            36,
            28,
            HitKind::SpeedDown,
            "",
            "减速",
        ));
        self.push_hit(region(
            px + pw - 76,
            row_y,
            36,
            28,
            HitKind::SpeedUp,
            "",
            "加速",
        ));
        self.push_hit(region(
            px + 40,
            py + 120,
            pw - 80,
            32,
            HitKind::Continue,
            "",
            "继续",
        ));
        self.push_hit(region(
            px + 40,
            py + 164,
            pw - 80,
            32,
            HitKind::ReturnMenu,
            "",
            "返回主菜单",
        ));
        self.push_hit(HitRegion {
            x: 0,
            y: 0,
            w: CANVAS_W,
            h: CANVAS_H,
            kind: HitKind::Consume,
            type_id: String::new(),
            title: String::new(),
            catch_all: true,
        });
    }

    fn apply_mission_cues(&mut self, mission: &Option<Box<MissionStatus>>, tick: u32) {
        // Rewind clears alerts and restores lower cue-seq consumption.
        if self.radar_events.note_tick(tick) {
            self.last_cue_seq = 0;
        }
        let Some(mission) = mission else {
            self.radar_events.clear();
            self.last_cue_seq = 0;
            return;
        };
        self.radar_events.expire(tick);
        for cue in &mission.cues {
            if cue.seq <= self.last_cue_seq {
                continue;
            }
            self.last_cue_seq = self.last_cue_seq.max(cue.seq);
            if cue.kind == CUE_TAB {
                if let Some(tab) = parse_mission_tab_slot(&cue.value) {
                    self.active_tab = tab;
                    self.page_offset = 0;
                    self.tab_held_by_cue = true;
                }
            } else if cue.kind == CUE_ICON_FLASH {
                if let Some((type_id, until)) =
                    parse_mission_icon_flash(&cue.value, cue.duration, Some(cue.tick.max(tick)))
                {
                    if self.icon_flashes.len() >= MAX_ICON_FLASHES
                        && !self.icon_flashes.contains_key(&type_id)
                    {
                        if let Some(oldest) = self.icon_flashes.keys().next().cloned() {
                            self.icon_flashes.remove(&oldest);
                        }
                    }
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

    fn draw_radar_event_markers(
        &mut self,
        c: &mut Canvas,
        mini: (i32, i32, i32, i32),
        land: &Terrain,
        tick: u32,
        radar_live: bool,
    ) {
        if !radar_live || !self.radar_events.has_visible_marker(tick) {
            return;
        }
        let (mx, my, mw, mh) = mini;
        let (max_dx, max_dy) = *self
            .radar_extent
            .get_or_insert_with(|| map_dx_dy_extent(&land.map));
        let grid_w = (max_dx + 1)
            .max((land.map.width as i32).saturating_mul(2))
            .max(1);
        let grid_h = (max_dy + 1)
            .max((land.map.height as i32).saturating_mul(2))
            .max(1);
        let scale = (RADAR_CAP as f64 / grid_w.max(grid_h) as f64).min(1.0);
        let rw = ((grid_w as f64) * scale).ceil().max(1.0) as i32;
        let rh = ((grid_h as f64) * scale).ceil().max(1.0) as i32;
        // Insert first so later borrows of radar_events + radar_dx stay disjoint.
        self.radar_dx
            .get_or_insert_with(|| build_dx_index(&land.map));
        let index = self.radar_dx.as_ref().expect("radar dx just ensured");
        // Production path: no Vec collect; tests still use visible_markers().
        self.radar_events.for_each_visible_marker(tick, |marker| {
            let Some(&(dx, dy)) = index.get(&(marker.x, marker.y)) else {
                return;
            };
            let ux = mx + ((dx as f64 * scale) as i32).saturating_mul(mw) / rw;
            let uy = my + ((dy as f64 * scale) as i32).saturating_mul(mh) / rh;
            let color = marker_flash_color(&marker, tick);
            let half = RADAR_EVENT_MARK_HALF;
            c.outline(ux - half, uy - half, half * 2 + 1, half * 2 + 1, color);
        });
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

fn draw_centered_label(
    c: &mut Canvas,
    label: &str,
    box_: (i32, i32, i32, i32),
    size: u32,
    color: [u8; 4],
) {
    let (x, y, cw, ch) = box_;
    let tw = text_width(label, size);
    let tx = x + (cw - tw) / 2;
    let ty = y + ch / 2 - (size as i32) / 2;
    c.text(label, tx, ty, size, color);
}

/// HOLD marker for a paused queue head; sit left when quantity > 1 so the count stays readable.
fn draw_hold_label(c: &mut Canvas, x: i32, y: i32, cw: i32, _ch: i32, quantity: usize) {
    let label = "HOLD";
    let size = 10u32;
    let tw = text_width(label, size);
    let tx = if quantity > 1 {
        x + 1
    } else {
        x + (cw - tw) / 2
    };
    c.text(label, tx, y + 1, size, COLOR_GOLD);
}

/// Production / support clock frame: `max(1, ceil(progress * (n-1))) % n`, progress=(total-remaining)/total.
/// Frame 0 means "do not draw". Integer-only; empty / zero-total callers skip before this.
fn cameo_clock_frame(remaining: u32, total: u32, frame_count: usize) -> usize {
    if total == 0 || frame_count == 0 {
        return 0;
    }
    let done = u64::from(total.saturating_sub(remaining));
    let span = (frame_count as u64).saturating_sub(1);
    let ceil = if span == 0 || done == 0 {
        0usize
    } else {
        (done * span).div_ceil(u64::from(total)) as usize
    };
    ceil.max(1) % frame_count
}

/// Head (started / hold / ready) hides a lone "1"; other queued rows still show quantity 1.
fn show_cameo_quantity(queued_count: usize, is_head: bool) -> bool {
    if queued_count == 0 {
        return false;
    }
    if is_head { queued_count > 1 } else { true }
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

fn point_in_box(p: (i32, i32), box_: (i32, i32, i32, i32)) -> bool {
    let (x, y, w, h) = box_;
    w > 0 && h > 0 && p.0 >= x && p.1 >= y && p.0 < x + w && p.1 < y + h
}

fn build_cameo_title(type_id: &str, cost: u32, enabled: bool, ready: bool) -> String {
    if ready {
        if cost > 0 {
            format!("{type_id} 就绪 ${cost}")
        } else {
            format!("{type_id} 就绪")
        }
    } else if !enabled {
        format!("{type_id} 未解锁")
    } else if cost > 0 {
        format!("{type_id} ${cost}")
    } else {
        type_id.to_string()
    }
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

fn draw_button(c: &mut Canvas, box_: (i32, i32, i32, i32), label: &str, hover: (i32, i32)) {
    let (x, y, w, h) = box_;
    let hot = hover.0 >= x && hover.0 < x + w && hover.1 >= y && hover.1 < y + h;
    c.rect(
        x,
        y,
        w,
        h,
        if hot {
            [48, 52, 64, 255]
        } else {
            [36, 40, 52, 255]
        },
    );
    c.outline(x, y, w, h, if hot { COLOR_HOVER } else { COLOR_PANEL_EDGE });
    let tx = x + (w - text_width(label, 12)) / 2;
    c.text(label, tx, y + h / 2 - 4, 12, COLOR_TEXT);
}

fn layout_minimap(sx: i32, radar_top: i32, radar_w: i32, radar_h: i32) -> (i32, i32, i32, i32) {
    let x = sx + RADAR_INSET_LEFT;
    let y = radar_top;
    let w = (radar_w - RADAR_INSET_LEFT - RADAR_INSET_RIGHT).max(1);
    let h = radar_h.max(1);
    (x, y, w, h)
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

fn detect_side(units: &[UnitDto], fallback: u8) -> u8 {
    for unit in units {
        if unit.side != 0 || unit.hp <= 0 {
            continue;
        }
        let Some(id) = unit.type_id.as_deref() else {
            continue;
        };
        let u = id.to_ascii_uppercase();
        if u.starts_with('Y') {
            return 2;
        }
        if u.starts_with('N') || u.starts_with("HTNK") || u == "E1" || u == "CONSCRIPT" {
            return 1;
        }
        if u.starts_with('G') || u == "GI" || u == "MTNK" || u == "GTNK" {
            return 0;
        }
    }
    fallback
}

fn radar_display_online(units: &[UnitDto], power: &Power, rules: &Ini) -> bool {
    if power.output <= 0 || power.output < power.drain {
        return false;
    }
    for unit in units {
        if unit.side != 0 || unit.hp <= 0 {
            continue;
        }
        let Some(type_id) = unit.type_id.as_deref() else {
            continue;
        };
        let id = normalize_type_id(type_id);
        if RADAR_TYPE_IDS.iter().any(|r| *r == id) {
            return true;
        }
        if unit.kind == 2 {
            let raw = rules
                .get(&id, "Radar")
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if raw == "yes" || raw == "true" || raw == "1" {
                return true;
            }
        }
    }
    false
}

fn build_dx_index(map: &rera21_assets::map::Map) -> HashMap<(i32, i32), (i32, i32)> {
    let mut out = HashMap::new();
    for tile in &map.tiles {
        out.insert((tile.rx, tile.ry), (tile.dx, tile.dy));
    }
    out
}

/// Minimap blip: selection first, neutral gray, then skirmish seat RGB, else campaign own/enemy.
fn radar_unit_rgba(side: u8, selected: bool, seat_colors: &[Option<u8>; 10]) -> [u8; 4] {
    if selected {
        return COLOR_SELECT;
    }
    if side == 3 {
        return COLOR_NEUTRAL;
    }
    if let Some(idx) = seat_colors.get(usize::from(side)).copied().flatten() {
        let rgb = crate::art::PLAYER_COLORS[usize::from(idx) % crate::art::PLAYER_COLORS.len()];
        return [rgb[0], rgb[1], rgb[2], 255];
    }
    if side == 0 { COLOR_OWN } else { COLOR_ENEMY }
}

fn map_dx_dy_extent(map: &rera21_assets::map::Map) -> (i32, i32) {
    let mut max_dx = 0;
    let mut max_dy = 0;
    for tile in &map.tiles {
        max_dx = max_dx.max(tile.dx);
        max_dy = max_dy.max(tile.dy);
    }
    (max_dx, max_dy)
}

fn pick_radar_cell(
    land: &Terrain,
    local_x: i32,
    local_y: i32,
    mini_w: i32,
    mini_h: i32,
) -> Option<(i32, i32)> {
    if mini_w <= 0 || mini_h <= 0 || land.map.tiles.is_empty() {
        return None;
    }
    let (max_dx, max_dy) = map_dx_dy_extent(&land.map);
    let grid_w = (max_dx + 1)
        .max((land.map.width as i32).saturating_mul(2))
        .max(1);
    let grid_h = (max_dy + 1)
        .max((land.map.height as i32).saturating_mul(2))
        .max(1);
    let scale = (RADAR_CAP as f64 / grid_w.max(grid_h) as f64).min(1.0);
    let rw = ((grid_w as f64) * scale).ceil().max(1.0) as i32;
    let rh = ((grid_h as f64) * scale).ceil().max(1.0) as i32;
    let mut rx_pix = ((local_x as f64 / mini_w as f64) * rw as f64) as i32;
    let mut ry_pix = ((local_y as f64 / mini_h as f64) * rh as f64) as i32;
    rx_pix = rx_pix.clamp(0, rw - 1);
    ry_pix = ry_pix.clamp(0, rh - 1);

    let mut by_dxdy: HashMap<(i32, i32), (i32, i32)> = HashMap::new();
    for tile in &land.map.tiles {
        by_dxdy.insert((tile.dx, tile.dy), (tile.rx, tile.ry));
    }

    if (scale - 1.0).abs() < f64::EPSILON {
        if let Some(cell) = by_dxdy.get(&(rx_pix, ry_pix)) {
            return Some(*cell);
        }
        return by_dxdy.get(&(rx_pix - 1, ry_pix)).copied();
    }

    let approx_dx = ((rx_pix as f64) / scale).round() as i32;
    let approx_dy = ((ry_pix as f64) / scale).round() as i32;
    let radius = ((1.0 / scale).ceil() as i32 + 1).max(1);
    let mut best = None;
    let mut best_dist = f64::INFINITY;
    for dy in (approx_dy - radius).max(0)..=(approx_dy + radius).min(max_dy) {
        if ((dy as f64) * scale) as i32 != ry_pix {
            continue;
        }
        for dx in (approx_dx - radius).max(0)..=(approx_dx + radius).min(max_dx) {
            if ((dx as f64) * scale) as i32 != rx_pix {
                continue;
            }
            let Some(&(rx, ry)) = by_dxdy.get(&(dx, dy)) else {
                continue;
            };
            let ddx = dx as f64 - rx_pix as f64 / scale;
            let ddy = dy as f64 - ry_pix as f64 / scale;
            let dist = ddx * ddx + ddy * ddy;
            if dist < best_dist {
                best_dist = dist;
                best = Some((rx, ry));
            }
        }
    }
    best
}

fn format_sim_clock(tick: u32) -> String {
    let seconds = tick / TICKS_PER_SECOND;
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h}:{:02}:{:02}", m, s)
    } else {
        format!("{m}:{:02}", s)
    }
}

fn format_timer_secs(secs: u32) -> String {
    let m = secs / 60;
    let s = secs % 60;
    format!("{m}:{:02}", s)
}

fn text_width(s: &str, size: u32) -> i32 {
    let adv = (size as i32 * 6) / 7;
    s.chars().count() as i32 * adv.max(1)
}

fn truncate_label(s: &str, max: usize) -> String {
    let u = normalize_type_id(s);
    if u.chars().count() <= max {
        u
    } else {
        u.chars().take(max).collect()
    }
}

fn normalize_type_id(type_id: &str) -> String {
    type_id.trim().to_ascii_uppercase()
}

fn same_type_id(a: &str, b: &str) -> bool {
    normalize_type_id(a) == normalize_type_id(b)
}

/// Match a cameo to its production queue among same-tab records (head first, else items).
fn queue_for_type<'a>(queues: &'a [QueueView], tab: u8, type_id: &str) -> Option<&'a QueueView> {
    let mut item_hit = None;
    for q in queues {
        if q.tab != tab {
            continue;
        }
        if same_type_id(&q.head.type_id, type_id) {
            return Some(q);
        }
        if item_hit.is_none() && q.items.iter().any(|id| same_type_id(id, type_id)) {
            item_hit = Some(q);
        }
    }
    item_hit
}

fn type_in_tab_queues(queues: &[QueueView], tab: u8, type_id: &str) -> bool {
    queue_for_type(queues, tab, type_id).is_some()
}

fn count_queued_type(items: &[String], type_id: &str) -> usize {
    items.iter().filter(|id| same_type_id(id, type_id)).count()
}

fn compute_power_bar_height(power: i32, height: i32) -> i32 {
    let p = power.max(100) as f64;
    let t = ((p / 100.0 + 5.0) / 5e7_f64).log10() / (p / 100.0 + 3.0) + 2.0;
    let t = (t / 2.0).clamp(0.0, 1.0);
    (t * height as f64) as i32
}

fn load_pal(lib: &Library, name: &str) -> Option<Palette> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Palette::parse(&bytes).ok()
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

fn resolve_cameo_shp_name(art_ini: &Ini, rules_ini: &Ini, type_id: &str) -> Option<String> {
    let id = normalize_type_id(type_id);
    if id.is_empty() {
        return None;
    }
    let alias = CAMEO_ALIASES
        .iter()
        .find(|(k, _)| *k == id)
        .map(|(_, v)| (*v).to_string());
    let mut image = alias.clone().unwrap_or_else(|| id.clone());
    if let Some(redirected) = rules_ini.get(&id, "Image") {
        let redirected = redirected.trim();
        if !redirected.is_empty()
            && !redirected.eq_ignore_ascii_case("none")
            && !redirected.eq_ignore_ascii_case("null")
        {
            image = redirected.to_string();
        } else if let Some(alias) = &alias {
            if let Some(alias_image) = rules_ini.get(alias, "Image") {
                let alias_image = alias_image.trim();
                if !alias_image.is_empty()
                    && !alias_image.eq_ignore_ascii_case("none")
                    && !alias_image.eq_ignore_ascii_case("null")
                {
                    image = alias_image.to_string();
                } else {
                    image = alias.clone();
                }
            } else {
                image = alias.clone();
            }
        }
    }

    let cameo = art_ini
        .get(&image, "Cameo")
        .or_else(|| alias.as_ref().and_then(|a| art_ini.get(a, "Cameo")))
        .or_else(|| art_ini.get(&id, "Cameo"))
        .unwrap_or("")
        .trim();
    if cameo.is_empty() || cameo.eq_ignore_ascii_case("none") || cameo.eq_ignore_ascii_case("null")
    {
        return None;
    }
    let base = cameo.trim_end_matches(".shp").trim_end_matches(".SHP");
    if base.is_empty() {
        return None;
    }
    Some(format!("{}.shp", base.to_ascii_lowercase()))
}

fn guess_cameo_shp(type_or_icon: &str) -> Option<String> {
    let lower = type_or_icon.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.ends_with(".shp") {
        return Some(lower);
    }
    if lower.ends_with("icon") {
        return Some(format!("{lower}.shp"));
    }
    Some(format!("{lower}icon.shp"))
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
    let dur = duration.filter(|&d| d > 0)?.min(MAX_ICON_FLASH_TICKS);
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
    fn sim_clock_splits_at_hour() {
        assert_eq!(format_sim_clock(0), "0:00");
        assert_eq!(format_sim_clock(15), "0:01");
        assert_eq!(format_sim_clock(15 * 60), "1:00");
        assert_eq!(format_sim_clock(15 * 3600), "1:00:00");
    }

    #[test]
    fn menu_and_pause_contract_regions_toggle() {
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
            .find(|h| matches!(h.kind, HitKind::Menu))
            .cloned()
            .expect("menu hit");
        assert_eq!(menu.title, "暂停菜单");
        assert!(
            contains(&menu, MENU_CONTRACT_X, MENU_CONTRACT_Y),
            "contract (1145,35) must stay inside the real menu hit"
        );
        assert!(
            hud.click(
                MENU_CONTRACT_X,
                MENU_CONTRACT_Y,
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
        let cont_x = (BATTLE_W - 320) / 2 + 50;
        let cont_y = (CANVAS_H - 220) / 2 + 130;
        assert!(
            hud.click(
                cont_x, cont_y, &state, &mut input, &mut speed, &land, &mut cam
            )
            .is_none()
        );
        assert!(!hud.menu);
        assert!(!hud.paused);

        // Pause / continue contract point.
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let pause = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Pause))
            .cloned()
            .expect("pause hit");
        assert_eq!(pause.title, "暂停/继续");
        assert!(
            contains(&pause, PAUSE_CONTRACT_X, PAUSE_CONTRACT_Y),
            "contract (1234,34) must stay inside the real pause hit"
        );
        assert!(
            hud.click(
                PAUSE_CONTRACT_X,
                PAUSE_CONTRACT_Y,
                &state,
                &mut input,
                &mut speed,
                &land,
                &mut cam
            )
            .is_none()
        );
        assert!(hud.paused);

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

        // Dead chrome beside the real buttons must not invent menu/pause ops.
        let gutter = hud
            .hit_at(SIDEBAR_X + 2, CREDITS_FALLBACK_H + 2)
            .expect("sidebar absorb");
        assert!(
            matches!(gutter.kind, HitKind::Consume),
            "gutter must consume, not menu/pause"
        );
        assert!(!matches!(gutter.kind, HitKind::Menu | HitKind::Pause));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn menu_pause_hover_shows_clear_titles() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = state_with(0, 0, Vec::new());
        let mut hud = Hud::default();
        let mut input = Input::default();
        let mut canvas = Canvas::new();

        input.hover = (MENU_CONTRACT_X, MENU_CONTRACT_Y);
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.tip, "暂停菜单");

        input.hover = (PAUSE_CONTRACT_X, PAUSE_CONTRACT_Y);
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.tip, "暂停/继续");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn seed_contract_hits_cover_menu_pause_probes() {
        let mut hud = Hud::default();
        hud.seed_contract_hits();
        assert!(matches!(
            hud.hit_at(MENU_CONTRACT_X, MENU_CONTRACT_Y)
                .map(|h| &h.kind),
            Some(HitKind::Menu)
        ));
        assert!(matches!(
            hud.hit_at(PAUSE_CONTRACT_X, PAUSE_CONTRACT_Y)
                .map(|h| &h.kind),
            Some(HitKind::Pause)
        ));
        assert!(
            matches!(
                hud.hit_at(SIDEBAR_X + 2, CREDITS_FALLBACK_H + 2)
                    .map(|h| &h.kind),
                Some(HitKind::Consume)
            ),
            "gutter beside buttons must not be menu/pause"
        );
    }

    #[test]
    fn speed_buttons_and_return_to_menu() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = state_with(0, 0, Vec::new());
        let mut hud = Hud::default();
        let mut input = Input::default();
        let mut speed = 4u32;
        let mut cam = (0, 0);
        let mut canvas = Canvas::new();

        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let _ = hud.click(
            MENU_CONTRACT_X,
            MENU_CONTRACT_Y,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

        let px = (BATTLE_W - 320) / 2;
        let py = (CANVAS_H - 220) / 2;
        let _ = hud.click(
            px + 50,
            py + 80,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert_eq!(speed, 3);
        let _ = hud.click(
            px + 260,
            py + 80,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert_eq!(speed, 4);

        // Local extreme gear reaches MAX_SPEED=9 and clamps.
        speed = 8;
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let _ = hud.click(
            px + 260,
            py + 80,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert_eq!(speed, 9);
        let _ = hud.click(
            px + 260,
            py + 80,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert_eq!(speed, MAX_SPEED);

        let _ = hud.click(
            px + 50,
            py + 170,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam,
        );
        assert!(hud.return_to_menu);
        assert!(!hud.menu);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_cameo_titles_mark_ready_and_disabled() {
        assert_eq!(
            build_cameo_title("GAPOWR", 600, true, true),
            "GAPOWR 就绪 $600"
        );
        assert_eq!(
            build_cameo_title("GACNST", 0, false, false),
            "GACNST 未解锁"
        );
        assert_eq!(build_cameo_title("GAPOWR", 600, true, false), "GAPOWR $600");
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
        // (6,6) on W=8 → dx=7,dy=3 (positive); (1,1) packs to negative dy.
        UnitDto {
            id: 1,
            side: 0,
            kind: 2,
            x: 6,
            y: 6,
            hp: 800,
            type_id: Some("GAAIRC".into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            flash_until: 0,
        }
    }

    fn mission_radar_offline(offline: bool) -> MissionStatus {
        MissionStatus {
            winner: None,
            timer_seconds: None,
            timer_label: None,
            texts: Vec::new(),
            revision: 0,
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
            duration: None,
        }
    }

    /// Synthetic land for radar-cue tests: packed dx/dy, no theater TMP load.
    ///
    /// `dx = rx - ry + W - 1`, `dy = rx + ry - W - 1`. Prefer cells with
    /// non-negative dy (e.g. (6,6)→dx=7,dy=3); (0,0)/(1,1)/(2,2) pack negative.
    fn land_with_radar_cell(rx: i32, ry: i32) -> Terrain {
        let width = 8_i32;
        let height = 8_i32;
        assert!(rx >= 0 && ry >= 0 && rx < width && ry < height);
        let dx = rx - ry + width - 1;
        let dy = rx + ry - width - 1;
        assert!(
            dx >= 0 && dy >= 0,
            "radar fixture ({rx},{ry}) packs dx={dx} dy={dy}; use in-map positive cells"
        );
        let mut cells = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                cells.push((x, y, 0u8, 0u8));
            }
        }
        crate::terrain::test_terrain_with_map(width, height, [0, 0, width, height], cells)
    }

    /// Pixel under a radar event outline edge for `(rx,ry)` on the live plate.
    fn radar_event_outline_pixel(
        land: &Terrain,
        mini: (i32, i32, i32, i32),
        rx: i32,
        ry: i32,
    ) -> (i32, i32) {
        let (mx, my, mw, mh) = mini;
        let (max_dx, max_dy) = map_dx_dy_extent(&land.map);
        let grid_w = (max_dx + 1)
            .max((land.map.width as i32).saturating_mul(2))
            .max(1);
        let grid_h = (max_dy + 1)
            .max((land.map.height as i32).saturating_mul(2))
            .max(1);
        let scale = (RADAR_CAP as f64 / grid_w.max(grid_h) as f64).min(1.0);
        let rw = ((grid_w as f64) * scale).ceil().max(1.0) as i32;
        let rh = ((grid_h as f64) * scale).ceil().max(1.0) as i32;
        let index = build_dx_index(&land.map);
        let &(dx, dy) = index.get(&(rx, ry)).expect("fixture cell in dx index");
        let ux = mx + ((dx as f64 * scale) as i32).saturating_mul(mw) / rw;
        let uy = my + ((dy as f64 * scale) as i32).saturating_mul(mh) / rh;
        // Hollow outline: sample the top edge, not the plate center.
        (ux, uy - RADAR_EVENT_MARK_HALF)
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
        assert!(input.key("Escape", &state).is_none());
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

        // Live radar paints a solid [8,12,8] plate; offline keeps SHP emblem only.
        let cx = absorb.x + absorb.w / 2;
        let cy = absorb.y + absorb.h / 2;
        assert_ne!(
            sample_rgba(&canvas, cx, cy),
            [8, 12, 8, 255],
            "opening without radar must not show a bright live map"
        );
        assert!(!radar_display_online(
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
    fn powered_radar_building_enables_locate_and_mission_can_block() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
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
        assert_eq!(sample_rgba(&canvas, cx, cy), [8, 12, 8, 255]);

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
        assert_ne!(
            sample_rgba(&canvas, absorb.x + absorb.w / 2, absorb.y + absorb.h / 2),
            [8, 12, 8, 255]
        );

        // Low power: building present but not live.
        let rules = Ini::default();
        assert!(!radar_display_online(
            &[radar_building_unit()],
            &Power {
                output: 10,
                drain: 50,
            },
            &rules
        ));
        assert!(radar_display_online(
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
        // (6,6) → dx=7 dy=3 on W=8; old (2,2) packed negative dy.
        let land = land_with_radar_cell(6, 6);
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
                vec![radar_cue(1, 10, "2", 6, 6)],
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
        let radar = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Radar))
            .cloned()
            .expect("live radar hit");
        let mini = (radar.x, radar.y, radar.w, radar.h);
        let (px, py) = radar_event_outline_pixel(&land, mini, 6, 6);
        assert_eq!(
            sample_rgba(&canvas, px, py),
            [0, 255, 255, 255],
            "live path must paint marker pixels at legal (6,6)"
        );
        assert!(hud.radar_extent.is_some(), "extent cached on live draw");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cue_55_hidden_when_radar_offline_but_state_retained() {
        let (root, lib) = test_lib();
        // Nearby diagonal legal cell (5,5)→dx=7 dy=1.
        let land = land_with_radar_cell(5, 5);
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
                vec![radar_cue(1, 5, "2", 5, 5)],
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
        // No live plate → no marker paint path.
        assert_ne!(
            sample_rgba(&canvas, absorb.x + absorb.w / 2, absorb.y + absorb.h / 2),
            [8, 12, 8, 255]
        );
        let mini = (absorb.x, absorb.y, absorb.w, absorb.h);
        let (px, py) = radar_event_outline_pixel(&land, mini, 5, 5);
        assert_ne!(
            sample_rgba(&canvas, px, py),
            [0, 255, 255, 255],
            "offline path must not paint event marker pixels"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cue_55_dedupe_and_battle_restart_clear() {
        let (root, lib) = test_lib();
        let land = land_with_radar_cell(6, 6);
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
            // (6,6) and (6,7) are legal; dist 1 within default suppression.
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 20, "1", 6, 6), radar_cue(2, 20, "1", 6, 7)],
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
                vec![radar_cue(1, 0, "1", 5, 5)],
                false,
            )));
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.radar_events.active().len(), 1);
        assert_eq!(hud.radar_events.active()[0].x, 5);
        assert_eq!(hud.last_cue_seq, 1);

        let _ = fs::remove_dir_all(&root);
    }

    /// `Hud.apply_mission_cues` via draw: late cues keep remaining visibility;
    /// expired late cues skip; multi-step age uses original cue.tick.
    #[test]
    fn cue_55_late_and_expired_follow_battle_tick_not_receive_time() {
        let (root, lib) = test_lib();
        let land = land_with_radar_cell(6, 6);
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
                vec![radar_cue(1, 50, "2", 6, 6)],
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
        assert_eq!(hud.radar_events.visible_markers(249).len(), 1);
        assert!(hud.radar_events.visible_markers(250).is_empty());
        let radar = hud
            .hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Radar))
            .cloned()
            .expect("live radar");
        let (px, py) = radar_event_outline_pixel(&land, (radar.x, radar.y, radar.w, radar.h), 6, 6);
        assert_eq!(sample_rgba(&canvas, px, py), [0, 255, 255, 255]);

        // Cross-step: same cue already consumed; age still from start_tick 50.
        if let BattleResponse::State { tick, .. } = &mut state {
            *tick = 150;
        }
        canvas = Canvas::new();
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.radar_events.active().len(), 1);
        assert_eq!(hud.radar_events.active()[0].start_tick, 50);
        assert_eq!(hud.radar_events.visible_markers(150).len(), 1);

        // New expired late cue (age 450 >= duration 400) must not revive.
        if let BattleResponse::State { mission, tick, .. } = &mut state {
            *tick = 500;
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 50, "2", 6, 6), radar_cue(2, 50, "2", 5, 5)],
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
        let land = land_with_radar_cell(6, 6);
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
            // Classic one-based: "1"→0, "2"→1. Legal cells (6,6)/(5,6).
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 10, "1", 6, 6), radar_cue(2, 10, "2", 5, 6)],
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
        let land = land_with_radar_cell(6, 6);
        if let BattleResponse::State { mission, tick, .. } = &mut state {
            *tick = 10;
            // Yuri zero-based: "0"→0, "1"→1.
            *mission = Some(Box::new(mission_with_cues(
                vec![radar_cue(1, 10, "0", 6, 6), radar_cue(2, 10, "1", 5, 6)],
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

        // Right-click in-progress head → pause.
        let pause = hud.right_click(x, y, &mut input);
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
        hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
        let resume = hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam);
        assert!(matches!(
            resume,
            Some(Request::Build { type_id }) if same_type_id(&type_id, "GAPOWR")
        ));
        assert_eq!(input.selected, vec![42]);

        // Right-click paused head → cancel.
        let cancel = hud.right_click(x, y, &mut input);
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
        assert!(hud.right_click(ex, ey, &mut input).is_none());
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
        let req = hud.right_click(x, y, &mut input);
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
        let mut locked2 = structures_card("GAPILE");
        locked2.enabled = false;
        let mut locked3 = structures_card("GAWEAP");
        locked3.enabled = false;
        let mut queued_locked = structures_card("GAREFN");
        queued_locked.enabled = false;
        let catalog = vec![
            locked,
            locked2,
            locked3,
            structures_card("GAPOWR"),
            queued_locked,
        ];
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
        let input = Input::default();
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

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn radar_unit_rgba_selection_neutral_seat_and_campaign() {
        let mut seats = [None; 10];
        seats[0] = Some(0);
        seats[1] = Some(1);
        seats[4] = Some(5);

        assert_eq!(
            radar_unit_rgba(1, true, &seats),
            COLOR_SELECT,
            "selection beats seat tint"
        );
        assert_eq!(radar_unit_rgba(3, false, &seats), COLOR_NEUTRAL);
        assert_eq!(
            radar_unit_rgba(0, false, &seats),
            [
                crate::art::PLAYER_COLORS[0][0],
                crate::art::PLAYER_COLORS[0][1],
                crate::art::PLAYER_COLORS[0][2],
                255
            ]
        );
        assert_eq!(
            radar_unit_rgba(4, false, &seats),
            [
                crate::art::PLAYER_COLORS[5][0],
                crate::art::PLAYER_COLORS[5][1],
                crate::art::PLAYER_COLORS[5][2],
                255
            ]
        );

        let campaign = [None; 10];
        assert_eq!(radar_unit_rgba(0, false, &campaign), COLOR_OWN);
        assert_eq!(radar_unit_rgba(1, false, &campaign), COLOR_ENEMY);
        assert_eq!(radar_unit_rgba(3, false, &campaign), COLOR_NEUTRAL);
    }

    #[test]
    fn set_seat_colors_normalizes_and_radar_dx_caches_once() {
        let mut hud = Hud::default();
        let mut colors = [None; 10];
        colors[0] = Some(9); // wraps to index 1
        colors[4] = Some(2);
        hud.set_seat_colors(colors);
        assert_eq!(hud.seat_colors[0], Some(1));
        assert_eq!(hud.seat_colors[4], Some(2));
        assert_eq!(hud.seat_colors[1], None);

        use rera21_assets::map::MapTile;
        let map = Map {
            width: 2,
            height: 2,
            theater: "TEMPERATE".into(),
            local: [0, 0, 2, 2],
            tiles: vec![
                MapTile {
                    rx: 1,
                    ry: 2,
                    dx: 3,
                    dy: 4,
                    index: 0,
                    sub: 0,
                    z: 0,
                },
                MapTile {
                    rx: 5,
                    ry: 6,
                    dx: 7,
                    dy: 8,
                    index: 1,
                    sub: 0,
                    z: 0,
                },
            ],
            waypoints: BTreeMap::new(),
            overlays: Vec::new(),
        };
        assert!(hud.radar_dx.is_none());
        assert!(hud.radar_extent.is_none());
        {
            let first = hud.radar_dx.get_or_insert_with(|| build_dx_index(&map));
            assert_eq!(first.get(&(1, 2)), Some(&(3, 4)));
            assert_eq!(first.get(&(5, 6)), Some(&(7, 8)));
            assert_eq!(first.len(), 2);
        }
        let extent = *hud
            .radar_extent
            .get_or_insert_with(|| map_dx_dy_extent(&map));
        assert_eq!(extent, (7, 8));
        // Live radar keeps the first build; a second ensure must not rebuild.
        let _ = hud
            .radar_dx
            .get_or_insert_with(|| panic!("radar dx must stay cached"));
        let _ = hud
            .radar_extent
            .get_or_insert_with(|| panic!("radar extent must stay cached"));
        assert_eq!(hud.radar_dx.as_ref().map(|m| m.len()), Some(2));
        assert_eq!(hud.radar_extent, Some((7, 8)));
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

    /// Multi-frame transparent gclock2: each frame i lights only pixel (i, 1)
    /// (row 1 stays inside the cameo fill, below the 1px outline).
    fn write_marker_gclock(root: &std::path::Path, frames: usize) {
        let w = frames.max(1) as i16;
        let h = 2i16;
        let mut frame_bufs: Vec<Vec<u8>> = Vec::with_capacity(frames);
        for i in 0..frames {
            let mut px = vec![0u8; (w as usize) * (h as usize)];
            if i < w as usize {
                px[w as usize + i] = 1; // opaque index 1 at (i, 1); rest α=0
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
        let row = card.y + 1;
        assert_eq!(
            sample_rgba(&canvas, card.x + 1, row),
            expected_half_blend_on_opaque(cameo_fallback, src_rgb)
        );
        // Frame 1 lights (1,1); hole at (2,1) is α=0 — must keep cameo fill (not outline at x+0).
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
            sample_rgba(&canvas, card.x + 4, card.y + 1),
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
            sample_rgba(&canvas, card.x + 7, card.y + 1),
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
            sample_rgba(&canvas, card.x + 4, card.y + 1),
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
            let pix = sample_rgba(&canvas, card.x + dx, card.y + 1);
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
            sample_rgba(&canvas, card.x + card.w / 2, card.y + 1),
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
            sample_rgba(&canvas, slot.x + 4, slot.y + 1),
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

        // First support icon is ParaDrop at list index 0.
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

        let _ = hud.click(
            paused.x, paused.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(input.mode, Mode::Normal, "paused must not arm");

        let _ = hud.click(
            ready.x, ready.y, &state, &mut input, &mut speed, &land, &mut cam,
        );
        assert_eq!(
            input.mode,
            Mode::Support("ParaDrop".into()),
            "ready hit arms with live key"
        );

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
        assert!(input.key("Escape", &state).is_none());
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

    fn vehicle_card(type_id: &str, enabled: bool) -> Card {
        Card {
            type_id: type_id.into(),
            kind: 1,
            tab: TAB_VEHICLE,
            cost: 700,
            ticks: 20,
            w: 1,
            h: 1,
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
                enabled: true,
            }
        ));
        assert!(
            show_cameo_quantity(3, true),
            "MTNK head quantity 3 must render"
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
            }
        ));

        let _ = fs::remove_dir_all(&root);
    }
}
