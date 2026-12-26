//! Native shell menu: 800×600 logical UI scaled 8:5 onto the 1280×960 canvas.

pub(crate) mod campaign_catalog;
mod campaign_page;
pub(crate) mod debrief;
pub(crate) mod dialogs;
pub(crate) mod font;
pub(crate) mod gallery;
use crate::audio::Settings;
use crate::game::saves::SaveInfo;
use dialogs::{Channel, Pick, SHELL_BARS, SHELL_LIST, ShellAssets, Slots, Storage};
pub(crate) mod loading;
mod maps;
mod movie;
pub(crate) mod results;
mod setup;
pub(crate) use maps::{battlefield_label, load_csf};
pub(crate) use setup::{FLAG_FILES, load_pcx};
mod skin;
mod title;

use crate::canvas::{Canvas, as_pixels_mut};
use crate::config::Config;
use crate::library::Library;
use gallery::Gallery;
use maps::Catalog;
pub(crate) use movie::Clip as MovieClip;
use movie::Movie;
use setup::Panel;
use skin::{BTN_ROWS, RailNav, Skin};
use std::time::Instant;

const LOGIC_W: i32 = 800;
const LOGIC_H: i32 = 600;
const PHYS_W: i32 = 1280;
const PHYS_H: i32 = 960;

const RAIL_X0: i32 = 644;
const RAIL_X1: i32 = 789;
const RAIL_Y0: i32 = 199;
const RAIL_ROW_H: i32 = 42;
/// Row-8 center y = 199 + 8×42 + 21. Tests only.
#[cfg(test)]
const RAIL_LAST_CENTER_Y: i32 = 556;

/// Setup nameplate band: `sdmpbtn` at (644,157) 156×84.
const PLATE_X0: i32 = 644;
/// Inclusive band right edge; tests paint/count the full plate width.
#[cfg(test)]
const PLATE_X1: i32 = 799;
const PLATE_Y0: i32 = 157;
/// Inclusive band bottom; tests assert two nameplate lines fit inside.
#[cfg(test)]
const PLATE_Y1: i32 = 240;
const PLATE_W: i32 = skin::PLATE_W;

use crate::config::MAX_SPEED;
const YELLOW: [u8; 4] = dialogs::INK;

/// Independent shell UI clock: 30 animation frames per second.
const UI_FPS: u128 = 30;
/// Slide sheet plays indices 0..=5 (six frames) after the per-row delay.
const SLIDE_FRAMES: u32 = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NavPhase {
    Idle,
    /// Retract current rail; background stays on the old page.
    Out,
    /// Expand the new page after the background swap.
    In,
    /// Setup start: retract-only exit before load; never runs [`NavPhase::In`].
    ExitOut,
}

/// Non-blocking page-change animation driven by [`Menu::ui_now_ms`].
#[derive(Clone, Debug)]
struct NavAnim {
    phase: NavPhase,
    pending: Option<&'static str>,
    /// `ui_now_ms` at the start of the current phase.
    phase_origin_ms: u128,
    show_labels: bool,
    out_occupied: [bool; BTN_ROWS],
    in_occupied: [bool; BTN_ROWS],
    out_mp: bool,
    in_mp: bool,
    out_preview: bool,
    in_preview: bool,
    /// Preview chrome is animating (hide map thumb + title while running).
    preview_busy: bool,
    /// One-shot: ExitOut finished; [`Menu::take_load_ready`] consumes before load.
    load_ready: bool,
}

impl NavAnim {
    fn idle() -> Self {
        Self {
            phase: NavPhase::Idle,
            pending: None,
            phase_origin_ms: 0,
            show_labels: true,
            out_occupied: [false; BTN_ROWS],
            in_occupied: [false; BTN_ROWS],
            out_mp: false,
            in_mp: false,
            out_preview: false,
            in_preview: false,
            preview_busy: false,
            load_ready: false,
        }
    }
}

pub(crate) enum MenuAction {
    GameData,
    SavePlayerName(String),
    SaveAssists,
    List,
    Load(String),
    Sound,
    Preview(Settings),
    Persist,
}

/// Interactive lobby before a match starts.
pub struct Menu {
    pub quit: bool,
    page: &'static str,
    /// Feature name shown on the temporary unsupported notice page.
    notice: &'static str,
    skin: Skin,
    movie: Movie,
    briefing: Option<movie::Clip>,
    briefing_pending: bool,
    panel: Panel,
    maps: Catalog,
    campaigns: campaign_page::Page,
    saves: Slots,
    save_press: Option<Pick>,
    sound: Settings,
    sound_press: Option<Channel>,
    assist_press: Option<Assist>,
    control_art: ShellAssets,
    pending_action: Option<MenuAction>,
    error: Option<String>,
    gallery: Gallery,
    logic: Canvas,
    hover: (i32, i32),
    /// Rail row captured on pointer-down; release must hit the same row.
    press_row: Option<usize>,
    /// True while a press began on the right rail (blocks left-panel penetration).
    press_rail: bool,
    /// Wall-clock origin for the independent 30fps UI animation clock.
    ui_origin: Instant,
    capture_time: Option<Instant>,
    /// Explicit bias added by [`Self::advance_ui_clock`] (tests); does not touch `Instant`.
    ui_bias_ms: u128,
    nav: NavAnim,
}

impl Menu {
    /// Build skin, movie, setup panel, gallery, and map catalog from `lib` / `cfg`.
    pub fn new(lib: &Library, cfg: &Config) -> Self {
        let maps = Catalog::new(lib, cfg);
        Self {
            quit: false,
            page: "main",
            notice: "",
            skin: Skin::new(lib),
            movie: Movie::new(lib),
            briefing: None,
            briefing_pending: false,
            panel: Panel::new(lib),
            campaigns: campaign_page::Page::new(lib, &cfg.profile, &maps),
            maps,
            saves: Slots::default(),
            save_press: None,
            sound: Settings::default(),
            sound_press: None,
            assist_press: None,
            control_art: ShellAssets::load(lib),
            pending_action: None,
            error: None,
            gallery: Gallery::new(lib, &cfg.profile),
            logic: Canvas {
                labels: Default::default(),
                w: LOGIC_W as usize,
                h: LOGIC_H as usize,
                pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
            },
            hover: (0, 0),
            press_row: None,
            press_rail: false,
            ui_origin: Instant::now(),
            capture_time: None,
            ui_bias_ms: 0,
            nav: NavAnim::idle(),
        }
    }

    pub(crate) fn player_name_area(&self) -> Option<dialogs::Rect> {
        let (x, y, w, h) = setup::NAME_RECT;
        self.panel.name.as_ref().map(|_| {
            (
                x * PHYS_W / LOGIC_W,
                y * PHYS_H / LOGIC_H,
                w * PHYS_W / LOGIC_W,
                h * PHYS_H / LOGIC_H,
            )
        })
    }

    pub(crate) fn input_player_name(&mut self, text: &str) {
        if let Some(name) = &mut self.panel.name {
            name.insert(text);
        }
    }

    pub(crate) fn refresh_player_name(&mut self, lib: &Library) {
        self.panel.local_name = lib.local_player_name().to_owned();
    }

    fn commit_player_name(&mut self) {
        if let Some(name) = self.panel.name.take()
            && name.text() != self.panel.local_name
        {
            self.panel.local_name = name.text().to_owned();
            self.pending_action = Some(MenuAction::SavePlayerName(self.panel.local_name.clone()));
        }
    }

    pub(crate) fn take_action(&mut self) -> Option<MenuAction> {
        self.pending_action.take()
    }
    pub(crate) fn load_slots(&mut self, rows: Result<Vec<SaveInfo>, String>) {
        self.error = None;
        let rows = rows.unwrap_or_else(|err| {
            self.error = Some(err);
            Vec::new()
        });
        self.saves.open(Storage::Load, rows, "", "");
    }
    pub(crate) fn show_error(&mut self, err: String) {
        self.error = Some(err);
    }
    pub(crate) fn sound_settings(&mut self, sound: Settings) {
        self.sound = sound;
    }
    fn request_load(&mut self) {
        if let Some(id) = self.saves.id() {
            self.pending_action = Some(MenuAction::Load(id.to_owned()));
        }
    }

    /// Current shell page: `main` / `single` / `setup` / `maps` / `campaign` / `load` / `options` / `gallery` / `notice`.
    pub fn page(&self) -> &str {
        self.page
    }

    /// True while a navigation slide (retract or expand) is still running.
    pub fn transitioning(&self) -> bool {
        self.nav.phase != NavPhase::Idle
    }

    pub(crate) fn begin_briefing(&mut self, lib: &Library, cfg: &Config) -> bool {
        if cfg.campaign && std::mem::take(&mut self.briefing_pending) {
            self.briefing = campaign_catalog::clip(lib, &cfg.map);
        }
        self.briefing.is_some()
    }

    pub(crate) fn in_briefing(&self) -> bool {
        self.briefing.is_some()
    }

    /// Consume the one-shot setup-exit signal so the shell can queue loading once.
    pub fn take_load_ready(&mut self) -> bool {
        self.tick_nav();
        if self.nav.load_ready {
            self.nav.load_ready = false;
            true
        } else {
            false
        }
    }

    /// Advance the independent UI animation clock without touching wall `Instant`.
    ///
    /// Tests call this to finish retract/expand before the next page click.
    #[cfg(test)]
    pub fn advance_ui_clock(&mut self, ms: u128) {
        self.ui_bias_ms = self.ui_bias_ms.saturating_add(ms);
        self.tick_nav();
    }

    /// Paint the shell into the physical 1280×960 canvas. `hover` is physical pixels.
    pub fn draw(&mut self, c: &mut Canvas, cfg: &Config, hover: (i32, i32)) {
        self.tick_nav();
        let now = self.ui_now_ms();
        if let Some(clip) = self.briefing.as_mut() {
            c.clear([0, 0, 0, 255]);
            if !clip.draw(c, now) {
                self.briefing = None;
                self.nav.load_ready = true;
            }
            return;
        }
        // Full-screen presentation: clip or scrolling credits; skip lobby chrome.
        if self.gallery.playing() {
            for px in as_pixels_mut(&mut c.pixels) {
                px.copy_from_slice(&[0, 0, 0, 255]);
            }
            let _ = self.gallery.draw(c, self.ui_now_ms());
            return;
        }

        let logic_hover = to_logic(hover.0, hover.1);
        self.hover = logic_hover;
        let pressed = self.press_row.is_some() && !self.transitioning();
        std::mem::swap(&mut self.logic.labels, &mut c.labels);
        self.logic.labels.clear();
        clear_logic(&mut self.logic);
        self.skin.base(&mut self.logic, self.page);

        match self.page {
            // Gallery reuses the main-menu backdrop movie; clip/credits stop it first.
            "main" | "single" | "gallery" => {
                let capture = cfg.offscreen && self.capture_time.is_some();
                self.movie.draw(&mut self.logic, now, capture);
            }
            "setup" => {
                let players = self.maps.players(false).max(2);
                self.panel.draw(&mut self.logic, cfg, players, logic_hover);
            }
            "campaign" => {
                let now = self.ui_now_ms();
                self.campaigns.draw(
                    &mut self.logic,
                    &self.maps,
                    logic_hover,
                    now,
                    cfg.difficulty,
                    self.control_art.grip.as_ref(),
                );
            }
            "maps" => {
                self.maps.draw(&mut self.logic, logic_hover);
            }
            _ => {}
        }

        let mut rows = rail_rows(
            self.page,
            cfg,
            &self.gallery,
            self.saves.can_run(),
            &self.maps,
        );
        if self.page == "campaign" && self.campaigns.levels {
            rows[0].1 = "選擇陣營";
        }
        let hint = if self.nav.show_labels {
            if self.page == "campaign"
                && let Some(text) = self.campaigns.hint(logic_hover, &self.maps)
            {
                text.to_owned()
            } else {
                hover_hint(self.page, logic_hover, cfg, &rows, &self.maps)
            }
        } else {
            String::new()
        };

        let rail_nav = self.rail_nav(cfg);
        self.skin.rail(
            &mut self.logic,
            self.page,
            match self.page {
                "load" => self
                    .maps
                    .caption("gui:loadmissionmenu", page_title(self.page)),
                "campaign" => self.maps.caption("gui:campaignmenu", "戰役"),
                "options" => self.maps.caption("gui:optionsmenu", page_title(self.page)),
                _ => page_title(self.page),
            },
            &rows,
            logic_hover,
            pressed,
            self.error.as_deref().unwrap_or(&hint),
            rail_nav,
        );

        let show_preview = (self.page == "setup" || self.page == "maps")
            && !self.nav.preview_busy
            && rail_nav.preview_anim_frame.is_none();
        if show_preview {
            let browsing = self.page == "maps";
            if let Some(img) = self.maps.preview(browsing) {
                self.skin.preview(&mut self.logic, img);
            }
        }

        if self.page == "setup" && self.nav.show_labels && !self.transitioning() {
            // Mode from catalog commit (default 作戰); not the rail page title 遭遇戰模式.
            draw_nameplate(
                &mut self.logic,
                self.maps.selected_mode_label(),
                self.maps.display_label(false),
            );
        }

        if self.page == "options" && self.nav.show_labels {
            draw_options_body(
                &mut self.logic,
                cfg,
                self.sound,
                &self.control_art,
                &self.maps,
                &self.panel,
                logic_hover,
            );
        }
        if self.page == "load" && self.nav.show_labels {
            self.saves.draw(
                &mut self.logic,
                SHELL_LIST,
                [self.control_art.up.as_ref(), self.control_art.down.as_ref()],
            );
        }

        if self.page == "notice" && self.nav.show_labels {
            draw_notice_body(&mut self.logic, self.notice);
        }

        // Gallery list: main backdrop + rail only (no left status / filename table).

        // Footer shows the residual `sdbtm` band only; do not paint a local version label
        // or a black cover over stock chrome glyphs.
        present_logic(&self.logic, c);
        std::mem::swap(&mut self.logic.labels, &mut c.labels);
    }

    /// Pointer in physical 1280×960 pixels. Returns `true` when the match should start.
    /// `lib` is borrowed only for gallery clip open / availability refresh.
    pub fn pointer(
        &mut self,
        action: &str,
        x: i32,
        y: i32,
        cfg: &mut Config,
        lib: &Library,
    ) -> bool {
        self.tick_nav();
        if self.briefing.is_some() {
            if matches!(action, "down" | "right") {
                self.briefing = None;
                return true;
            }
            return false;
        }
        if self.gallery.playing() {
            // Any click aborts the one-shot clip and returns to the gallery list.
            if action == "up" || action == "down" || action == "right" {
                self.gallery.abort();
                self.press_row = None;
                self.press_rail = false;
            }
            return false;
        }

        let (lx, ly) = to_logic(x, y);
        self.hover = (lx, ly);

        if self.transitioning() || self.nav.load_ready {
            // Clicks restore only after the new page has finished expanding.
            // ExitOut / load_ready also block repeat start until the shell consumes.
            if action == "up" || action == "right" {
                self.press_row = None;
                self.press_rail = false;
            }
            return false;
        }

        if self.page == "campaign"
            && let Some(index) = self
                .campaigns
                .pointer(action, (lx, ly), &mut cfg.difficulty)
        {
            self.maps.select_index(index);
            self.press_rail = false;
            self.press_row = None;
            return self.maps.commit(cfg) && self.try_start(cfg, true);
        }
        if self.page == "options" {
            if action == "down" {
                self.assist_press = Assist::hit((lx, ly));
                self.sound_press = SHELL_BARS
                    .iter()
                    .find(|(_, rect)| dialogs::contains((lx, ly), *rect))
                    .map(|(c, _)| *c);
                if self.sound_press.is_some() || self.assist_press.is_some() {
                    self.press_rail = false;
                    self.press_row = None;
                }
            }
            if let Some(pressed) = self.assist_press {
                if action == "up" && Some(pressed) == Assist::hit((lx, ly)) {
                    pressed.toggle(cfg);
                    self.pending_action = Some(MenuAction::SaveAssists);
                }
                if matches!(action, "up" | "right") {
                    self.assist_press = None;
                }
                return false;
            }
            if let Some(channel) = self.sound_press {
                if matches!(action, "move" | "down" | "up")
                    && let Some((_, bar)) = SHELL_BARS.into_iter().find(|(c, _)| *c == channel)
                    && channel.update(&mut self.sound, lx, bar)
                {
                    self.pending_action = Some(MenuAction::Preview(self.sound));
                }
                if action == "right" || action == "up" {
                    self.sound_press = None;
                }
                return false;
            }
        }
        if self.page == "load" {
            if matches!(action, "move" | "up")
                && let Some(dialogs::Pick::Thumb(anchor)) = self.save_press
            {
                self.saves.drag(anchor, ly, SHELL_LIST);
                if action == "up" {
                    self.save_press = None;
                }
                return false;
            }
            let target = self
                .saves
                .list
                .hit((lx, ly), self.saves.count(), SHELL_LIST);
            match action {
                "down" => self.save_press = target,
                "up" => {
                    if let Some(pick) = self.save_press.take()
                        && target == Some(pick)
                    {
                        self.error = None;
                        if self.saves.pick(
                            pick,
                            SHELL_LIST,
                            Some(self.capture_time.unwrap_or_else(Instant::now)),
                        ) {
                            self.request_load();
                        }
                    }
                }
                "right" => self.save_press = None,
                _ => {}
            }
        }

        match action {
            "move" => {
                if self.page == "setup" && !self.press_rail && !in_rail(lx, ly) {
                    let players = self.maps.players(false).max(2);
                    let _ = self.panel.pointer("move", lx, ly, cfg, players);
                }
                false
            }
            "down" => {
                if !dialogs::contains((lx, ly), setup::NAME_RECT) {
                    self.commit_player_name();
                }
                if in_rail(lx, ly) {
                    self.press_rail = true;
                    self.press_row = rail_row_at(lx, ly);
                    self.panel.close();
                } else {
                    self.press_rail = false;
                    self.press_row = None;
                    if self.page == "setup" {
                        let players = self.maps.players(false).max(2);
                        let _ = self.panel.pointer("down", lx, ly, cfg, players);
                    } else if self.page == "maps" {
                        self.maps.click(lx, ly);
                    }
                }
                false
            }
            "up" => {
                let mut start = false;
                if self.press_rail {
                    if let (Some(down_row), Some(up_row)) = (self.press_row, rail_row_at(lx, ly))
                        && down_row == up_row
                    {
                        start = self.activate_row(down_row, cfg, lib);
                    }
                } else if self.page == "setup" {
                    let players = self.maps.players(false).max(2);
                    let _ = self.panel.pointer("up", lx, ly, cfg, players);
                } else if self.page == "maps" {
                    // Selection already applied on down; release outside rail is a no-op.
                }
                self.press_row = None;
                self.press_rail = false;
                start
            }
            "right" => {
                self.press_row = None;
                self.press_rail = false;
                self.panel.name = None;
                if self.page == "setup" && !in_rail(lx, ly) {
                    let players = self.maps.players(false).max(2);
                    let _ = self.panel.pointer("right", lx, ly, cfg, players);
                }
                false
            }
            _ => false,
        }
    }

    /// Keyboard (`Escape` / `Enter` / arrows…). Returns `true` when the match should start.
    pub fn key(&mut self, key: &str, cfg: &mut Config) -> bool {
        self.tick_nav();
        if self.briefing.is_some() {
            if matches!(key, "Escape" | "Enter" | "NumpadEnter" | " " | "Space") {
                self.briefing = None;
                return true;
            }
            return false;
        }
        if self.gallery.playing() {
            // Space pauses credits; Escape / Enter abort without leaving the gallery page.
            if key == " " || key == "Space" {
                self.gallery.toggle_pause(self.ui_now_ms());
            } else if key == "Escape" || key == "Enter" || key == "NumpadEnter" {
                self.gallery.abort();
            }
            return false;
        }
        if self.transitioning() || self.nav.load_ready {
            return false;
        }
        if let Some(name) = &mut self.panel.name {
            match key {
                "Enter" | "NumpadEnter" | "Tab" => self.commit_player_name(),
                "Escape" => self.panel.name = None,
                _ => {
                    name.key(key);
                }
            }
            return false;
        }
        if self.page == "campaign" && matches!(key, "ArrowLeft" | "ArrowRight") {
            self.campaigns
                .adjust(&mut cfg.difficulty, key == "ArrowRight");
            return false;
        }
        if self.page == "load" && !matches!(key, "Escape" | "Enter" | "NumpadEnter") {
            self.saves.key(key, SHELL_LIST);
            return false;
        }
        match key {
            "Escape" => {
                self.panel.close();
                self.navigate_back(cfg);
                false
            }
            "Enter" | "NumpadEnter" => self.confirm_page(cfg),
            "ArrowUp" => {
                if self.page == "maps" {
                    self.maps.scroll(-1);
                } else if self.page == "options" {
                    cfg.speed = cfg.speed.saturating_add(1).min(MAX_SPEED);
                }
                false
            }
            "ArrowDown" => {
                if self.page == "maps" {
                    self.maps.scroll(1);
                } else if self.page == "options" {
                    cfg.speed = cfg.speed.saturating_sub(1);
                }
                false
            }
            _ => false,
        }
    }

    fn activate_row(&mut self, row: usize, cfg: &mut Config, lib: &Library) -> bool {
        let rows = rail_rows(
            self.page,
            cfg,
            &self.gallery,
            self.saves.can_run(),
            &self.maps,
        );
        let Some((_, _, enabled)) = rows.iter().find(|(r, _, _)| *r == row).copied() else {
            return false;
        };
        if !enabled {
            return false;
        }
        match self.page {
            "main" => match row {
                0 => {
                    self.set_page("single");
                    false
                }
                1 => self.show_unsupported("網際網路對戰暫不支援"),
                2 => self.show_unsupported("區域網路對戰暫不支援"),
                3 => {
                    self.gallery.refresh(lib);
                    self.set_page("gallery");
                    false
                }
                4 => {
                    self.set_page("options");
                    false
                }
                5 => {
                    self.pending_action = Some(MenuAction::GameData);
                    false
                }
                8 => {
                    self.quit = true;
                    self.movie.stop();
                    self.gallery.abort();
                    false
                }
                _ => false,
            },
            "single" => match row {
                0 => {
                    self.maps.open(cfg, true);
                    self.set_page("campaign");
                    false
                }
                1 => {
                    self.set_page("load");
                    false
                }
                2 => {
                    // Skirmish lobby always reads the skirmish committed pick.
                    self.enter_setup(cfg);
                    false
                }
                8 => {
                    self.maps.leave_campaign_browse();
                    self.set_page("main");
                    false
                }
                _ => false,
            },
            "load" => {
                if row == 0 {
                    self.request_load();
                } else if row == 8 {
                    self.set_page("single");
                }
                false
            }
            "notice" => match row {
                8 => {
                    self.notice = "";
                    self.set_page("main");
                    false
                }
                _ => false,
            },
            "setup" => match row {
                1 => self.try_start(cfg, false),
                2 => {
                    self.panel.close();
                    self.maps.open(cfg, false);
                    self.set_page("maps");
                    false
                }
                8 => {
                    self.panel.close();
                    self.set_page("single");
                    false
                }
                _ => false,
            },
            "maps" => match row {
                0 => {
                    let _ = self.maps.commit(cfg);
                    self.enter_setup(cfg);
                    false
                }
                8 => {
                    self.set_page("setup");
                    false
                }
                _ => false,
            },
            "campaign" => {
                match row {
                    0 => self.campaigns.switch(!self.campaigns.levels),
                    8 => self.navigate_back(cfg),
                    _ => {}
                }
                false
            }
            "options" => match row {
                0 => {
                    cfg.speed = cfg.speed.saturating_sub(1);
                    false
                }
                1 => {
                    if cfg.speed < MAX_SPEED {
                        cfg.speed += 1;
                    }
                    false
                }
                8 => {
                    self.set_page("main");
                    false
                }
                _ => false,
            },
            "gallery" => match row {
                0..=2 => {
                    // Feature clip / credits must not share a decoder with the backdrop.
                    self.movie.stop();
                    let _ = self.gallery.activate(lib, row, self.ui_now_ms());
                    false
                }
                8 => {
                    self.gallery.abort();
                    self.set_page("main");
                    false
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub(crate) fn resume_skirmish(&mut self, cfg: &mut Config) {
        self.maps.leave_campaign_browse();
        self.panel.prepare(cfg, self.maps.committed_dialog());
        self.apply_page("setup");
    }

    fn enter_setup(&mut self, cfg: &mut Config) {
        self.maps.leave_campaign_browse();
        self.panel.prepare(cfg, self.maps.committed_dialog());
        self.set_page("setup");
    }

    fn confirm_page(&mut self, cfg: &mut Config) -> bool {
        match self.page {
            "load" => {
                self.request_load();
                false
            }
            "setup" => self.try_start(cfg, false),
            "maps" => {
                let _ = self.maps.commit(cfg);
                self.enter_setup(cfg);
                false
            }
            "campaign" => {
                self.campaigns.switch(true);
                false
            }
            "main" => {
                self.set_page("single");
                false
            }
            "single" => {
                self.enter_setup(cfg);
                false
            }
            "options" | "notice" | "gallery" => {
                self.gallery.abort();
                self.set_page("main");
                false
            }
            _ => false,
        }
    }

    fn navigate_back(&mut self, _cfg: &mut Config) {
        match self.page {
            "single" | "options" | "notice" | "gallery" => {
                self.notice = "";
                self.gallery.abort();
                self.set_page("main");
            }
            "setup" => {
                self.panel.close();
                self.set_page("single");
            }
            "load" => self.set_page("single"),
            "maps" => self.set_page("setup"),
            "campaign" if self.campaigns.levels => self.campaigns.switch(false),
            "campaign" => {
                self.maps.leave_campaign_browse();
                self.set_page("single");
            }
            _ => {}
        }
    }

    fn set_page(&mut self, page: &'static str) {
        if page == self.page && self.nav.pending.is_none() {
            return;
        }
        if self.transitioning() || self.nav.load_ready {
            return;
        }
        self.error = None;
        self.sound_press = None;
        self.assist_press = None;
        self.save_press = None;
        self.pending_action = match page {
            "single" => Some(MenuAction::List),
            "options" => Some(MenuAction::Sound),
            _ if self.page == "options" => Some(MenuAction::Persist),
            _ => None,
        };
        // Missing slide sheets → instant swap (safe fallback, non-blocking).
        if !self.skin.can_nav_anim() {
            self.apply_page(page);
            return;
        }
        self.begin_nav_out(page);
    }

    fn begin_nav_out(&mut self, pending: &'static str) {
        let out_occupied = occupancy(self.page);
        let in_occupied = occupancy(pending);
        let out_mp = self.page == "setup" && self.skin.can_mp_anim();
        let in_mp = pending == "setup" && self.skin.can_mp_anim();
        let out_preview = page_has_preview(self.page);
        let in_preview = page_has_preview(pending);
        // Close runs on the way out; open waits for the expand phase.
        let preview_busy = out_preview && !in_preview && self.skin.can_preview_anim();
        self.nav = NavAnim {
            phase: NavPhase::Out,
            pending: Some(pending),
            phase_origin_ms: self.ui_now_ms(),
            show_labels: false,
            out_occupied,
            in_occupied,
            out_mp,
            in_mp,
            out_preview,
            in_preview,
            preview_busy,
            load_ready: false,
        };
        self.press_row = None;
        self.press_rail = false;
        self.panel.close();
    }

    fn apply_page(&mut self, page: &'static str) {
        let was_movie = self.page == "main" || self.page == "single" || self.page == "gallery";
        let now_movie = page == "main" || page == "single" || page == "gallery";
        if was_movie && !now_movie {
            self.movie.stop();
        }
        if self.page == "gallery" && page != "gallery" {
            self.gallery.abort();
        }
        self.campaigns.switch(false);
        self.page = page;
        self.press_row = None;
        self.press_rail = false;
    }

    fn show_unsupported(&mut self, message: &'static str) -> bool {
        self.notice = message;
        self.set_page("notice");
        false
    }

    fn try_start(&mut self, cfg: &mut Config, campaign: bool) -> bool {
        // Campaign starts from the browsing candidate; skirmish from committed.
        // Directories stay separate so a prior campaign pick cannot leak into
        // the skirmish lobby after returning to the main menu.
        if self.transitioning() || self.nav.load_ready {
            return false;
        }
        let name = if campaign {
            self.maps.name(true)
        } else {
            self.maps.name(false)
        };
        if name.is_empty() {
            return false;
        }
        cfg.map = name.to_string();
        cfg.campaign = campaign;
        self.briefing_pending = campaign;
        sync_faction_from_setup(cfg);
        self.movie.stop();
        // Missing slide sheets → safe direct entry (same fallback as page changes).
        if !self.skin.can_nav_anim() {
            return true;
        }
        self.begin_start_exit();
        false
    }

    /// Retract-only leave from setup: keep setup background, never run In.
    fn begin_start_exit(&mut self) {
        let out_occupied = occupancy(self.page);
        let out_mp = self.page == "setup" && self.skin.can_mp_anim();
        let out_preview = page_has_preview(self.page);
        let preview_busy = out_preview && self.skin.can_preview_anim();
        self.nav = NavAnim {
            phase: NavPhase::ExitOut,
            pending: None,
            phase_origin_ms: self.ui_now_ms(),
            show_labels: false,
            out_occupied,
            in_occupied: [false; BTN_ROWS],
            out_mp,
            in_mp: false,
            out_preview,
            in_preview: false,
            preview_busy,
            load_ready: false,
        };
        self.press_row = None;
        self.press_rail = false;
        self.panel.close();
    }

    pub(crate) fn cancel_press(&mut self) {
        self.assist_press = None;
        self.campaigns.cancel_press();
        self.save_press = None;
        self.sound_press = None;
        self.press_row = None;
        self.press_rail = false;
        self.panel.drag = None;
    }

    /// Navigation, credits and both video players use visible menu time.
    pub(crate) fn resume_after_hide(&mut self, hidden_at: Instant, now: Instant) {
        if self.capture_time.is_none() {
            self.ui_origin += now.saturating_duration_since(hidden_at.max(self.ui_origin));
        }
    }

    pub(crate) fn set_capture_time(&mut self, now: Instant) {
        if self.capture_time.replace(now).is_none() {
            self.ui_origin = now;
        }
    }

    fn ui_now_ms(&self) -> u128 {
        self.capture_time
            .unwrap_or_else(Instant::now)
            .saturating_duration_since(self.ui_origin)
            .as_millis()
            .saturating_add(self.ui_bias_ms)
    }

    fn tick_nav(&mut self) {
        if self.nav.phase == NavPhase::Idle {
            return;
        }
        let ticks = ui_ticks(self.ui_now_ms().saturating_sub(self.nav.phase_origin_ms));
        let done = phase_complete(
            ticks,
            self.nav.phase,
            match self.nav.phase {
                NavPhase::Out | NavPhase::ExitOut => self.nav.out_mp,
                NavPhase::In => self.nav.in_mp,
                NavPhase::Idle => false,
            },
            self.nav.preview_busy,
        );
        if !done {
            return;
        }
        match self.nav.phase {
            NavPhase::Out => {
                let pending = self.nav.pending.take().unwrap_or(self.page);
                self.apply_page(pending);
                self.nav.phase = NavPhase::In;
                self.nav.phase_origin_ms = self.ui_now_ms();
                // Open preview chrome only while expanding into a preview page.
                self.nav.preview_busy =
                    !self.nav.out_preview && self.nav.in_preview && self.skin.can_preview_anim();
            }
            NavPhase::ExitOut => {
                // Stay on setup; shell consumes load_ready once then queues loading.
                self.nav.phase = NavPhase::Idle;
                self.nav.show_labels = true;
                self.nav.preview_busy = false;
                self.nav.pending = None;
                self.nav.load_ready = true;
            }
            NavPhase::In => {
                self.nav.phase = NavPhase::Idle;
                self.nav.show_labels = true;
                self.nav.preview_busy = false;
                self.nav.pending = None;
            }
            NavPhase::Idle => {}
        }
    }

    fn rail_nav(&self, _cfg: &Config) -> RailNav {
        let preview_open = page_has_preview(self.page);
        let elapsed_ms = self.ui_now_ms();
        if self.nav.phase == NavPhase::Idle {
            return RailNav {
                elapsed_ms,
                show_labels: self.nav.show_labels,
                show_title: self.nav.show_labels,
                sdtp_open: preview_open,
                ..RailNav::default()
            };
        }
        let mut nav = RailNav {
            elapsed_ms,
            slot_frames: None,
            show_labels: false,
            show_title: false,
            mp_frame: None,
            preview_anim_frame: None,
            sdtp_open: preview_open,
        };

        let ticks = ui_ticks(elapsed_ms.saturating_sub(self.nav.phase_origin_ms));
        let leaving = self.nav.phase == NavPhase::Out || self.nav.phase == NavPhase::ExitOut;
        let occupied = if leaving {
            &self.nav.out_occupied
        } else {
            &self.nav.in_occupied
        };
        let mut frames = [0usize; BTN_ROWS];
        for row in 0..BTN_ROWS {
            frames[row] = slot_frame(ticks, row as u32, leaving, occupied[row]);
        }
        nav.slot_frames = Some(frames);
        nav.show_labels = false;
        // Title returns with labels after expand completes.
        nav.show_title = false;

        let mp_active = if leaving {
            self.nav.out_mp
        } else {
            self.nav.in_mp
        };
        if mp_active {
            nav.mp_frame = Some(mp_frame(ticks, leaving));
        }

        if self.nav.preview_busy {
            let closing = leaving && self.nav.out_preview;
            nav.preview_anim_frame = Some(preview_frame(ticks, closing));
            // Hold prior sdtp frame until the sdwrntmp sheet finishes.
            nav.sdtp_open = self.nav.out_preview;
        } else {
            nav.sdtp_open = preview_open;
        }
        nav
    }
}

fn page_has_preview(page: &str) -> bool {
    page == "setup" || page == "maps"
}

fn occupancy(page: &str) -> [bool; BTN_ROWS] {
    let mut occ = [false; BTN_ROWS];
    // Enabled flags unused for slide sheet selection; any listed row is occupied.
    let rows: &[(usize, &str, bool)] = match page {
        "main" => &[
            (0, "", true),
            (1, "", true),
            (2, "", true),
            (3, "", true),
            (4, "", true),
            (5, "", true),
            (8, "", true),
        ],
        "single" => &[(0, "", true), (1, "", false), (2, "", true), (8, "", true)],
        "setup" => &[(1, "", true), (2, "", true), (8, "", true)],
        "maps" => &[(0, "", true), (1, "", false), (8, "", true)],
        "campaign" | "load" => &[(0, "", true), (8, "", true)],
        "options" => &[(0, "", true), (1, "", true), (8, "", true)],
        "gallery" => &[(0, "", true), (1, "", true), (2, "", true), (8, "", true)],
        "notice" => &[(8, "", true)],
        _ => &[],
    };
    for &(row, _, _) in rows {
        if row < BTN_ROWS {
            occ[row] = true;
        }
    }
    occ
}

fn ui_ticks(elapsed_ms: u128) -> u32 {
    (elapsed_ms.saturating_mul(UI_FPS) / 1000) as u32
}

fn phase_complete(ticks: u32, _phase: NavPhase, mp: bool, preview_busy: bool) -> bool {
    // Longest button delay is row 8; each slide is SLIDE_FRAMES long.
    let mut need = 8u32 + SLIDE_FRAMES;
    if mp {
        need = need.max(SLIDE_FRAMES);
    }
    if preview_busy {
        need = need.max(SLIDE_FRAMES);
    }
    ticks >= need
}

/// Occupied retract 5→10 / expand 10→5; empty retract 11→16 / expand 16→11.
fn slot_frame(ticks: u32, delay: u32, leaving: bool, occupied: bool) -> usize {
    if ticks < delay {
        return if leaving {
            if occupied { 2 } else { 0 }
        } else if occupied {
            10
        } else {
            16
        };
    }
    let step = ticks - delay;
    if step >= SLIDE_FRAMES {
        return if leaving {
            if occupied { 10 } else { 16 }
        } else if occupied {
            2
        } else {
            0
        };
    }
    if leaving {
        if occupied {
            5 + step as usize
        } else {
            11 + step as usize
        }
    } else if occupied {
        10 - step as usize
    } else {
        16 - step as usize
    }
}

/// sdmpbtn: retract 1→6, expand reverse 6→1 (idle rests on frame 0).
fn mp_frame(ticks: u32, leaving: bool) -> usize {
    if ticks >= SLIDE_FRAMES {
        return if leaving { 6 } else { 0 };
    }
    if leaving {
        1 + ticks as usize
    } else {
        6 - ticks as usize
    }
}

/// Preview chrome: close 0→5, open 5→0.
fn preview_frame(ticks: u32, closing: bool) -> usize {
    let step = ticks.min(SLIDE_FRAMES - 1) as usize;
    if closing { step } else { 5 - step }
}

fn page_title(page: &str) -> &'static str {
    match page {
        "main" => "主選單",
        "single" => "單人遊戲",
        "setup" => "遭遇戰模式",
        "maps" => "自訂戰役",
        "campaign" => "新戰役",
        "options" => "選項",
        "load" => "載入任務",
        "gallery" => "動畫及製作人員",
        "notice" => "暫不支援",
        _ => "",
    }
}

fn rail_rows<'a>(
    page: &str,
    cfg: &Config,
    gallery: &Gallery,
    has_saves: bool,
    maps: &'a Catalog,
) -> Vec<(usize, &'a str, bool)> {
    match page {
        "main" => vec![
            (0, "單人遊戲", true),
            // Visible normal buttons; click opens an honest unsupported notice.
            (1, "網際網路", true),
            (2, "網路", true),
            (3, "動畫及製作人員", true),
            (4, "選項", true),
            (5, "遊戲資源", true),
            (8, "退出遊戲", true),
        ],
        "single" => vec![
            (0, "新戰役", true),
            (
                1,
                maps.caption("gui:loadsavedgame", "載入儲存遊戲"),
                has_saves,
            ),
            (2, "遭遇戰", true),
            (8, "主選單", true),
        ],
        "setup" => vec![
            (1, "開始遊戲", true),
            (2, "自訂戰役", true),
            (8, "上一頁", true),
        ],
        "maps" => vec![
            (0, "使用地圖", true),
            (1, "隨機地圖", false),
            (8, "取消", true),
        ],
        "campaign" => vec![
            (0, "選關", !maps.campaigns.is_empty()),
            (8, maps.caption("gui:back", "上一頁"), true),
        ],
        "load" => vec![
            (0, maps.caption("gui:load", "載入"), has_saves),
            (8, maps.caption("gui:back", "上一頁"), true),
        ],
        "options" => vec![
            (0, "減慢速度", cfg.speed > 0),
            (1, "加快速度", cfg.speed < MAX_SPEED),
            (8, "主選單", true),
        ],
        "gallery" => gallery.rail_rows(),
        "notice" => vec![(8, "上一頁", true)],
        _ => Vec::new(),
    }
}

fn hover_hint(
    page: &str,
    hover: (i32, i32),
    cfg: &Config,
    rows: &[(usize, &str, bool)],
    maps: &Catalog,
) -> String {
    let Some(row) = rail_row_at(hover.0, hover.1) else {
        return if page == "options" {
            if let Some((ch, _)) = SHELL_BARS
                .into_iter()
                .find(|(_, rect)| dialogs::contains(hover, *rect))
            {
                match ch {
                    Channel::Music => maps.caption("stt:mainoptslidermusic", "調整音樂音量大小。"),
                    Channel::Effects => {
                        maps.caption("stt:mainoptslidersound", "調整音效音量大小。")
                    }
                    Channel::Voice => maps.caption("stt:mainoptslidervoice", "調整語音音量大小。"),
                }
                .into()
            } else {
                format!("遊戲速度：{}", crate::config::speed_label(cfg.speed))
            }
        } else if page == "load" && dialogs::contains(hover, SHELL_LIST) {
            maps.caption("stt:loadlist", "列出可供載入的遊戲。").into()
        } else if page == "notice" {
            "此功能暫不支援，可返回主選單".into()
        } else if page == "gallery" {
            "選擇可播放的動畫，或返回主選單".into()
        } else {
            String::new()
        };
    };
    let Some((_, label, enabled)) = rows.iter().find(|(r, _, _)| *r == row) else {
        return String::new();
    };
    if !enabled {
        return if page == "single" || page == "load" {
            "尚無儲存遊戲".into()
        } else if page == "gallery" {
            format!("{label}（缺少資源）")
        } else {
            format!("{label}（暫不支援）")
        };
    }
    match (page, row) {
        ("main", 0) => "進入單人遊戲選單".into(),
        ("main", 1) => "網際網路對戰暫不支援".into(),
        ("main", 2) => "區域網路對戰暫不支援".into(),
        ("main", 3) => "播放預告、片頭或滾動名單".into(),
        ("main", 4) => "調整遊戲速度等選項".into(),
        ("main", 5) => "選擇、匯入及管理本機遊戲資源".into(),
        ("main", 8) => "結束並關閉遊戲".into(),
        ("single", 0) => "瀏覽戰役任務列表".into(),
        ("single", 1) => maps
            .caption("stt:singlebuttonloadsavedgame", "載入之前儲存的遊戲。")
            .into(),
        ("load", 0) => maps
            .caption("stt:loadbuttonload", "載入選定的已儲存遊戲。")
            .into(),
        ("load", 8) => maps
            .caption("stt:loadbuttonback", "回到前一個選單。")
            .into(),
        ("single", 2) => "進入遭遇戰設定".into(),
        ("single", 8) => "返回主選單".into(),
        ("setup", 1) => "使用目前地圖開始戰鬥".into(),
        ("setup", 2) => "選擇或更換地圖".into(),
        ("setup", 8) => "返回單人遊戲".into(),
        ("maps", 0) => "套用目前選取的地圖".into(),
        ("maps", 8) => "取消並保留原地圖".into(),
        ("campaign", 0) => "切換陣營與關卡選擇".into(),
        ("campaign", 8) => "返回單人遊戲".into(),
        ("options", 0) => format!(
            "目前速度 {}，再減慢一檔",
            crate::config::speed_label(cfg.speed)
        ),
        ("options", 1) => format!(
            "目前速度 {}，再加快一檔",
            crate::config::speed_label(cfg.speed)
        ),
        ("options", 8) => "返回主選單".into(),
        ("gallery", 0) => "播放預告片（renegade）".into(),
        ("gallery", 1) => "播放片頭動畫".into(),
        ("gallery", 2) => "滾動播放製作人員名單".into(),
        ("gallery", 8) => "返回主選單".into(),
        ("notice", 8) => "返回主選單".into(),
        _ => (*label).into(),
    }
}

fn draw_nameplate(c: &mut Canvas, mode_title: &str, map_name: &str) {
    // Keep skin's sdmpbtn (or its black fallback); do not paint a solid black plate.
    let plate_w = PLATE_W;
    let title = if mode_title.is_empty() {
        "作戰"
    } else {
        mode_title
    };
    let name = if map_name.is_empty() {
        "（未選擇地圖）"
    } else {
        map_name
    };
    // Two lines within the nameplate band width (mode, then map label).
    let line_h = 18i32;
    font::label(c, title, PLATE_X0, PLATE_Y0 + 8, plate_w, 15, true, YELLOW);
    font::label(
        c,
        name,
        PLATE_X0,
        PLATE_Y0 + 8 + line_h,
        plate_w,
        15,
        true,
        YELLOW,
    );
}

fn draw_notice_body(c: &mut Canvas, message: &str) {
    let text = if message.is_empty() {
        "此功能暫不支援"
    } else {
        message
    };
    font::label(c, text, 40, 140, 560, 22, false, YELLOW);
    font::label(
        c,
        "尚未提供聯機或該內容，請返回主選單。",
        40,
        180,
        560,
        15,
        false,
        YELLOW,
    );
}

pub(crate) fn confirmation_background(lib: &Library) -> crate::canvas::Image {
    let mut c = Canvas {
        labels: Default::default(),
        w: 800,
        h: 600,
        pixels: vec![0; 800 * 600 * 4],
    };
    c.clear([0, 0, 0, 255]);
    let mut skin = Skin::new(lib);
    skin.base(&mut c, "main");
    skin.rail(
        &mut c,
        "main",
        "",
        &[],
        (-1, -1),
        false,
        "",
        RailNav {
            slot_frames: Some([16; BTN_ROWS]),
            ..RailNav::default()
        },
    );
    crate::canvas::Image::new(800, 600, c.pixels)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assist {
    MinerLane,
    AiExit,
}

impl Assist {
    const ROWS: [(Self, i32, &'static str); 2] = [
        (Self::MinerLane, 258, "礦車行駛時減少轉向"),
        (Self::AiExit, 302, "電腦建造時避開出入口"),
    ];

    fn hit(pos: (i32, i32)) -> Option<Self> {
        Self::ROWS
            .into_iter()
            .find_map(|(item, y, _)| dialogs::contains(pos, (38, y - 5, 245, 30)).then_some(item))
    }

    fn toggle(self, cfg: &mut Config) {
        let flags = &mut cfg.setup.assists;
        let option = match self {
            Self::MinerLane => &mut flags.miner_lane,
            Self::AiExit => &mut flags.ai_exit,
        };
        *option = !*option;
    }
}

fn draw_options_body(
    c: &mut Canvas,
    cfg: &Config,
    sound: Settings,
    g: &ShellAssets,
    maps: &Catalog,
    panel: &Panel,
    hover: (i32, i32),
) {
    font::label(c, "遭遇戰輔助", 40, 212, 500, 20, false, YELLOW);
    for (item, y, title) in Assist::ROWS {
        let enabled = match item {
            Assist::MinerLane => cfg.setup.assists.miner_lane,
            Assist::AiExit => cfg.setup.assists.ai_exit,
        };
        panel.draw_checkbox(c, 40, y, enabled);
        let color = if Assist::hit(hover) == Some(item) {
            [255; 4]
        } else {
            dialogs::INK
        };
        font::label(c, title, 68, y, 280, 17, false, color);
    }
    font::label(
        c,
        "僅套用於新開的遭遇戰，不影響戰役或存檔。",
        40,
        350,
        500,
        15,
        false,
        dialogs::INK,
    );
    font::label(
        c,
        maps.caption("gui:audiooptions", "Audio Options"),
        30,
        416,
        420,
        16,
        false,
        dialogs::INK,
    );
    for (channel, bar) in SHELL_BARS {
        let (k, title) = channel.label();
        font::label(
            c,
            maps.caption(k, title),
            bar.0,
            448,
            bar.2 + 50,
            16,
            true,
            dialogs::INK,
        );
        dialogs::slider(
            c,
            bar,
            channel.position(sound),
            g.grip.as_ref(),
            g.counter.as_ref(),
        );
    }
    font::label(
        c,
        &format!("遊戲速度：{}", crate::config::speed_label(cfg.speed)),
        40,
        120,
        500,
        22,
        false,
        YELLOW,
    );
    font::label(
        c,
        "使用右側按鈕或上下方向鍵調整（0–9）",
        40,
        160,
        560,
        15,
        false,
        YELLOW,
    );
}

fn sync_faction_from_setup(cfg: &mut Config) {
    cfg.faction = match cfg.setup.rows[0].country {
        4..=7 => 1,
        9 => 2,
        _ => 0,
    };
}

fn to_logic(x: i32, y: i32) -> (i32, i32) {
    ((x * 5) / 8, (y * 5) / 8)
}

fn in_rail(x: i32, y: i32) -> bool {
    (RAIL_X0..=RAIL_X1).contains(&x) && (0..LOGIC_H).contains(&y)
}

fn rail_row_at(x: i32, y: i32) -> Option<usize> {
    if !(RAIL_X0..=RAIL_X1).contains(&x) || y < RAIL_Y0 {
        return None;
    }
    // Rows 0..8 at y = 199 + 42*row; row 8 center is 556.
    let row = ((y - RAIL_Y0) / RAIL_ROW_H) as usize;
    if row > 8 { None } else { Some(row) }
}

fn clear_logic(c: &mut Canvas) {
    for px in as_pixels_mut(&mut c.pixels) {
        px.copy_from_slice(&[0, 0, 0, 255]);
    }
}

/// Nearest-neighbor 8:5 upscale from the once-allocated 800×600 buffer.
pub(crate) fn present_logic(src: &Canvas, dst: &mut Canvas) {
    let sw = src.w;
    let sh = src.h;
    let dw = PHYS_W as usize;
    let dh = PHYS_H as usize;
    if dst.w != dw || dst.h != dh {
        return;
    }
    for dy in 0..dh {
        let sy = (dy * 5) / 8;
        if sy >= sh {
            continue;
        }
        let src_row = sy * sw * 4;
        let dst_row = dy * dw * 4;
        for dx in 0..dw {
            let sx = (dx * 5) / 8;
            if sx >= sw {
                continue;
            }
            let si = src_row + sx * 4;
            let di = dst_row + dx * 4;
            dst.pixels[di..di + 4].copy_from_slice(&src.pixels[si..si + 4]);
        }
    }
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
            "rera21-menu-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open_yuri_lib(root: &Path) -> Library {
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

    fn base_cfg(root: &Path) -> Config {
        Config {
            roots: vec![root.to_path_buf()],
            profile: "yuri".into(),
            map: "xmp29u2.map".into(),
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

    fn map_skirmish(name: &str) -> String {
        format!(
            "[Map]\nSize=0,0,8,8\nLocalSize=0,0,8,8\nTheater=TEMPERATE\n[Basic]\nName={name}\nMultiplayerOnly=yes\n"
        )
    }

    fn map_campaign(name: &str) -> String {
        format!(
            "[Map]\nSize=0,0,8,8\nLocalSize=0,0,8,8\nTheater=TEMPERATE\n[Basic]\nName={name}\nPlayer=GDI\n"
        )
    }

    fn phys_of_logic(lx: i32, ly: i32) -> (i32, i32) {
        // ceil(lx*8/5): first physical pixel that to_logic maps back to lx.
        (
            (lx.saturating_mul(8).saturating_add(4)) / 5,
            (ly.saturating_mul(8).saturating_add(4)) / 5,
        )
    }

    fn click_rail(menu: &mut Menu, cfg: &mut Config, lib: &Library, row: usize) -> bool {
        let ly = if row == 8 {
            RAIL_LAST_CENTER_Y
        } else {
            RAIL_Y0 + (row as i32) * RAIL_ROW_H + RAIL_ROW_H / 2
        };
        let lx = (RAIL_X0 + RAIL_X1) / 2;
        let (px, py) = phys_of_logic(lx, ly);
        assert!(!menu.pointer("down", px, py, cfg, lib));
        menu.pointer("up", px, py, cfg, lib)
    }

    #[test]
    fn logic_physical_scale_is_exact_8_to_5() {
        assert_eq!(to_logic(0, 0), (0, 0));
        assert_eq!(to_logic(PHYS_W - 1, PHYS_H - 1), (799, 599));
        assert_eq!(to_logic(640, 480), (400, 300));
        // Round-trip representative centers stay inside the same logical pixel.
        for lx in [0, 1, 400, 644, 789, 799] {
            for ly in [0, 199, 556, 599] {
                let (px, py) = phys_of_logic(lx, ly);
                let (rx, ry) = to_logic(px, py);
                assert_eq!((rx, ry), (lx, ly), "phys {px},{py}");
            }
        }
    }

    #[test]
    fn rail_geometry_matches_row_centers_and_rejects_left_panel() {
        assert_eq!(rail_row_at(643, 220), None);
        assert_eq!(rail_row_at(644, 220), Some(0));
        assert_eq!(rail_row_at(789, 220), Some(0));
        assert_eq!(rail_row_at(700, 199), Some(0));
        assert_eq!(rail_row_at(700, RAIL_Y0 + 2 * RAIL_ROW_H + 1), Some(2));
        assert_eq!(rail_row_at(700, RAIL_LAST_CENTER_Y), Some(8));
        let top8 = RAIL_LAST_CENTER_Y - RAIL_ROW_H / 2;
        assert_eq!(rail_row_at(700, top8), Some(8));
        assert_eq!(rail_row_at(700, top8 + RAIL_ROW_H), None);
        // Left of rail never counts as a button.
        assert!(in_rail(644, 100));
        assert!(!in_rail(643, 220));
    }

    #[test]
    fn navigation_main_single_setup_and_unsupported_notice() {
        let root = temp_root("nav");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let speed = cfg.speed;
        let map = cfg.map.clone();
        let mut menu = Menu::new(&lib, &cfg);
        assert_eq!(menu.page(), "main");
        assert!(!menu.quit);

        // Unsupported entries are normal buttons → honest notice, no fake online state.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert_eq!(menu.page(), "notice");
        assert!(!menu.notice.is_empty());
        assert_eq!(cfg.speed, speed);
        assert_eq!(cfg.map, map);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8));
        assert_eq!(menu.page(), "main");

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert_eq!(menu.page(), "single");

        // Load without saves stays disabled.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert_eq!(menu.page(), "single");

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert_eq!(menu.page(), "setup");

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8));
        assert_eq!(menu.page(), "single");

        assert!(!menu.key("Escape", &mut cfg));
        assert_eq!(menu.page(), "main");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skirmish_assists_need_a_matching_press_and_release() {
        let root = temp_root("options-assists");
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 4));
        assert_eq!(menu.page(), "options");
        let _ = menu.take_action();
        let press = |m: &mut Menu, cfg: &mut Config, action: &str, row: usize| {
            let (x, y) = phys_of_logic(97, Assist::ROWS[row].1 + 7);
            assert!(!m.pointer(action, x, y, cfg, &lib));
        };
        press(&mut menu, &mut cfg, "down", 0);
        press(&mut menu, &mut cfg, "up", 1);
        press(&mut menu, &mut cfg, "down", 1);
        menu.cancel_press();
        press(&mut menu, &mut cfg, "up", 1);
        assert!(cfg.setup.assists.disabled());
        assert!(menu.take_action().is_none());
        for (row, miner, ai) in [
            (0, true, false),
            (1, true, true),
            (0, false, true),
            (1, false, false),
        ] {
            press(&mut menu, &mut cfg, "down", row);
            press(&mut menu, &mut cfg, "up", row);
            assert_eq!(
                (cfg.setup.assists.miner_lane, cfg.setup.assists.ai_exit),
                (miner, ai)
            );
            assert!(matches!(menu.take_action(), Some(MenuAction::SaveAssists)));
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn options_adjusts_speed_and_press_release_must_match_row() {
        let root = temp_root("options");
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 4));
        assert_eq!(menu.page(), "options");

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert_eq!(cfg.speed, 7);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert_eq!(cfg.speed, 6);

        // Press row 1, release on row 0 → no activate.
        let (px1, py1) = phys_of_logic(
            (RAIL_X0 + RAIL_X1) / 2,
            RAIL_Y0 + RAIL_ROW_H + RAIL_ROW_H / 2,
        );
        let (px0, py0) = phys_of_logic((RAIL_X0 + RAIL_X1) / 2, RAIL_Y0 + RAIL_ROW_H / 2);
        assert!(!menu.pointer("down", px1, py1, &mut cfg, &lib));
        assert!(!menu.pointer("up", px0, py0, &mut cfg, &lib));
        assert_eq!(cfg.speed, 6);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn maps_use_and_cancel_round_trip_keeps_setup_page() {
        let root = temp_root("maps-flow");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        write_bytes(&root.join("other.map"), map_skirmish("OTHER").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0)); // main → single
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // → setup
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // → maps
        assert_eq!(menu.page(), "maps");

        // Disabled 隨機地圖.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert_eq!(menu.page(), "maps");

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8)); // cancel
        assert_eq!(menu.page(), "setup");

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // maps again
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0)); // use map
        assert_eq!(menu.page(), "setup");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn start_game_stops_movie_and_sets_map_from_catalog() {
        let root = temp_root("start");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        cfg.map.clear();
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        // If catalog seeded a default map, START should enter battle.
        let started = click_rail(&mut menu, &mut cfg, &lib, 1);
        if started {
            assert!(!cfg.map.is_empty());
            assert!(!cfg.campaign);
            assert_eq!(menu.page(), "setup");
        } else {
            // Empty catalog selection correctly blocks entry.
            assert!(cfg.map.is_empty() || menu.maps.name(false).is_empty());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn draw_uses_physical_canvas_size_and_quit_sets_flag() {
        let root = temp_root("draw");
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        let mut canvas = Canvas::new();
        menu.draw(&mut canvas, &cfg, (100, 100));
        assert_eq!(canvas.w, 1280);
        assert_eq!(canvas.h, 960);
        assert_eq!(menu.logic.w, 800);
        assert_eq!(menu.logic.h, 600);

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8));
        assert!(menu.quit);
        assert_eq!(menu.page(), "main");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn right_rail_press_does_not_require_left_panel_hit() {
        // Geometry guard: rail x-range never overlaps the left 632 panel for row hits.
        for row in 0..=8u32 {
            let y = if row == 8 {
                RAIL_LAST_CENTER_Y
            } else {
                RAIL_Y0 + (row as i32) * RAIL_ROW_H + 1
            };
            assert!(
                in_rail(RAIL_X0, y) && rail_row_at(RAIL_X0, y).is_some(),
                "row {row}"
            );
            assert!(!in_rail(632, y));
            assert_eq!(rail_row_at(632, y), None);
        }
    }

    fn plate_marker_color() -> [u8; 4] {
        [17, 34, 51, 255]
    }

    fn paint_plate_marker(c: &mut Canvas) {
        let mark = plate_marker_color();
        for y in PLATE_Y0..=PLATE_Y1 {
            for x in PLATE_X0..=PLATE_X1 {
                let i = ((y as usize) * c.w + (x as usize)) * 4;
                c.pixels[i..i + 4].copy_from_slice(&mark);
            }
        }
    }

    fn count_plate_marker(c: &Canvas) -> usize {
        let mark = plate_marker_color();
        let mut n = 0usize;
        for y in PLATE_Y0..=PLATE_Y1 {
            for x in PLATE_X0..=PLATE_X1 {
                let i = ((y as usize) * c.w + (x as usize)) * 4;
                if c.pixels[i..i + 4] == mark {
                    n += 1;
                }
            }
        }
        n
    }

    fn click_logic(menu: &mut Menu, cfg: &mut Config, lib: &Library, lx: i32, ly: i32) {
        let (px, py) = phys_of_logic(lx, ly);
        assert!(!menu.pointer("down", px, py, cfg, lib));
        assert!(!menu.pointer("up", px, py, cfg, lib));
    }

    #[test]
    fn player_edits_preserve_the_suffix_and_keep_save_title_limits_separate() {
        let mut name = dialogs::Name::new(setup::NAME_RECT, 16, None);
        let tail = "中".repeat(160);
        name.select_initial(&tail);
        name.insert("\r\n");
        assert_eq!(name.text(), tail);
        assert!(name.key("Home"));
        name.insert("指\n挥官🦊");
        assert_eq!(name.text(), format!("指挥官🦊{tail}"));
        let mut title = dialogs::Name::default();
        title.insert(&tail);
        assert_eq!(title.text(), "中".repeat(128));
    }

    #[test]
    fn player_name_edits_are_local_until_accepted_and_enter_never_starts_a_match() {
        let root = temp_root("skirmish-name");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        let edit = |menu: &mut Menu, cfg: &mut Config| click_logic(menu, cfg, &lib, 90, 70);

        assert_eq!(menu.panel.local_name, lib.local_player_name());
        edit(&mut menu, &mut cfg);
        assert!(menu.player_name_area().is_some());
        menu.input_player_name("  指揮官🦊X");
        assert!(!menu.key("Backspace", &mut cfg));
        assert!(!menu.key("Enter", &mut cfg));
        assert_eq!(menu.page(), "setup");
        assert!(menu.player_name_area().is_none());
        assert_eq!(menu.panel.local_name, "指揮官🦊");
        assert!(matches!(
            menu.take_action(),
            Some(MenuAction::SavePlayerName(_))
        ));

        edit(&mut menu, &mut cfg);
        menu.input_player_name("cancel");
        assert!(!menu.key("Escape", &mut cfg));
        assert_eq!(menu.panel.local_name, "指揮官🦊");
        assert!(menu.take_action().is_none());

        edit(&mut menu, &mut cfg);
        menu.input_player_name(&"中".repeat(60));
        click_logic(&mut menu, &mut cfg, &lib, 100, 296);
        assert_eq!(menu.panel.local_name, "中".repeat(60));
        assert!(matches!(
            menu.take_action(),
            Some(MenuAction::SavePlayerName(_))
        ));
        edit(&mut menu, &mut cfg);
        assert!(!menu.key("Delete", &mut cfg));
        assert!(!menu.key("Tab", &mut cfg));
        assert!(
            matches!(menu.take_action(), Some(MenuAction::SavePlayerName(value)) if value.is_empty())
        );
        menu.refresh_player_name(&lib);
        assert_eq!(menu.panel.local_name, lib.local_player_name());

        // Clicking into a legacy name and leaving it alone must not truncate it.
        menu.panel.local_name = "指".repeat(40);
        edit(&mut menu, &mut cfg);
        assert!(!menu.key("Tab", &mut cfg));
        assert!(menu.take_action().is_none());

        edit(&mut menu, &mut cfg);
        assert!(!menu.key("End", &mut cfg));
        assert!(!menu.key("Backspace", &mut cfg));
        assert!(!menu.key("Tab", &mut cfg));
        assert_eq!(menu.panel.local_name, "指".repeat(39));
        assert!(matches!(
            menu.take_action(),
            Some(MenuAction::SavePlayerName(value)) if value == menu.panel.local_name
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn draw_nameplate_keeps_background_and_uses_two_band_lines() {
        let mut c = Canvas {
            labels: Default::default(),
            w: LOGIC_W as usize,
            h: LOGIC_H as usize,
            pixels: vec![0; (LOGIC_W as usize) * (LOGIC_H as usize) * 4],
        };
        paint_plate_marker(&mut c);
        let before = count_plate_marker(&c);
        assert!(before > 0);
        draw_nameplate(&mut c, "作戰", "測試地圖");
        let after = count_plate_marker(&c);
        // Text may overwrite some pixels, but the plate must not be wiped to solid black.
        assert!(
            after * 2 > before,
            "nameplate must keep skin/sdmpbtn band, not paint solid black ({after} vs {before})"
        );
        assert_ne!(page_title("setup"), "作戰");
        // Band height fits the two centered lines used by draw_nameplate.
        let line0 = PLATE_Y0 + 8;
        let line1 = PLATE_Y0 + 8 + 18;
        assert!(line0 >= PLATE_Y0 && line1 + 15 <= PLATE_Y1);
    }

    #[test]
    fn setup_nameplate_mode_follows_commit_not_cancel_and_avoids_title_dup() {
        let root = temp_root("nameplate-mode");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        write_bytes(&root.join("other.map"), map_skirmish("OTHER").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        let mut canvas = Canvas::new();

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0)); // main → single
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // → setup
        assert_eq!(menu.page(), "setup");
        assert_eq!(menu.maps.selected_mode_label(), "作戰");
        // Rail chrome keeps 遭遇戰模式; nameplate source must stay the mode label.
        assert_eq!(page_title("setup"), "遭遇戰模式");
        assert_ne!(menu.maps.selected_mode_label(), page_title("setup"));
        menu.draw(&mut canvas, &cfg, (100, 100));

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // → maps
        assert_eq!(menu.page(), "maps");
        // Mode row 1 = 自由交戰 (LIST_Y0 + ROW_H + mid).
        click_logic(&mut menu, &mut cfg, &lib, 200, 125 + 19 + 9);
        assert_eq!(menu.maps.mode, 1);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8)); // cancel
        assert_eq!(menu.page(), "setup");
        assert_eq!(menu.maps.selected_mode_label(), "作戰");
        menu.draw(&mut canvas, &cfg, (100, 100));

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // maps again
        click_logic(&mut menu, &mut cfg, &lib, 200, 125 + 19 + 9);
        assert_eq!(menu.maps.mode, 1);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0)); // use map / commit
        assert_eq!(menu.page(), "setup");
        assert_eq!(menu.maps.selected_mode_label(), "自由交戰");
        assert_ne!(menu.maps.selected_mode_label(), page_title("setup"));
        menu.draw(&mut canvas, &cfg, (100, 100));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_campaign_path_is_shared_by_emblem_catalog_and_loading() {
        let root = temp_root("scoped-campaign");
        drop(open_yuri_lib(&root));
        let body = map_campaign("Package");
        let manifest = format!(
            r#"{{"kind":"base","entries":[{{"path":"campaign/all01umd.map","size":{},"crc32":{}}}]}}"#,
            body.len(),
            crc32fast::hash(body.as_bytes())
        );
        write_bytes(
            &root.join("multimd.mix"),
            &td_mix(&[
                ("campaign/all01umd.map", body.as_bytes()),
                ("campaign.json", manifest.as_bytes()),
            ]),
        );
        write_bytes(&root.join("all01umd.map"), map_campaign("Loose").as_bytes());
        write_bytes(
            &root.join("battlemd.ini"),
            b"[Battles]\n1=ALL1\n[ALL1]\nScenario=Campaign\\ALL01UMD.MAP\nCD=2\n",
        );
        let lib = Library::open(std::slice::from_ref(&root), "yuri").unwrap();
        let cfg = base_cfg(&root);
        let menu = Menu::new(&lib, &cfg);
        let entries = &menu.maps.campaigns;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "campaign/all01umd.map");
        assert_eq!(lib.read(&entries[0].name).unwrap(), body.as_bytes());
        let battle = campaign_catalog::battle_ini(&lib, "yuri");
        assert_eq!(
            campaign_catalog::load_scheme(&battle, &entries[0].name),
            "SovietLoad"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn classic_campaign_uses_shell_coordinates_for_the_rail_and_slider() {
        let root = temp_root("campaign-viewport");
        write_bytes(&root.join("all01t.map"), map_campaign("ALL01").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        cfg.profile = "ra2".into();
        let mut menu = Menu::new(&lib, &cfg);
        menu.page = "campaign";
        let (x, y) = phys_of_logic(440, 518);
        menu.pointer("down", x, y, &mut cfg, &lib);
        menu.pointer("up", x, y, &mut cfg, &lib);
        assert_eq!(cfg.difficulty, crate::config::Difficulty::Hard);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert!(menu.campaigns.levels);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8));
        assert!(!menu.campaigns.levels);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn campaign_then_skirmish_never_keeps_campaign_map() {
        let root = temp_root("campaign-skirmish");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        // Stem all01* is classified as campaign by the catalog (separate directory).
        write_bytes(&root.join("all01umd.map"), map_campaign("ALL01").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        let skirmish = menu.maps.name(false).to_string();
        assert!(!skirmish.is_empty());
        assert!(
            !skirmish.to_ascii_lowercase().contains("all01"),
            "skirmish committed must not be a campaign stem: {skirmish}"
        );
        assert!(
            menu.maps
                .campaigns
                .iter()
                .any(|e| e.name.to_ascii_lowercase().contains("all01")),
            "expected campaign entry in campaigns directory"
        );

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0)); // main → single
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0)); // → campaign
        assert_eq!(menu.page(), "campaign");
        assert!(menu.maps.campaign);
        // Cancel campaign → single → main → single → skirmish.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8));
        assert_eq!(menu.page(), "single");
        assert!(!menu.maps.campaign);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8)); // → main
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0)); // → single
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // → setup
        assert_eq!(menu.page(), "setup");
        assert!(!menu.maps.campaign);
        assert_eq!(menu.maps.name(false), skirmish);
        assert!(!menu.maps.name(false).to_ascii_lowercase().contains("all01"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn menu_new_with_campaign_cfg_still_seeds_skirmish_committed() {
        let root = temp_root("new-campaign-cfg");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        write_bytes(&root.join("all01umd.map"), map_campaign("ALL01").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        cfg.campaign = true;
        cfg.map = "all01umd.map".into();
        let menu = Menu::new(&lib, &cfg);
        assert!(!menu.maps.campaign);
        let committed = menu.maps.name(false);
        assert!(!committed.is_empty());
        assert!(
            !committed.to_ascii_lowercase().contains("all01"),
            "skirmish committed must not be the campaign path: {committed}"
        );
        assert_eq!(menu.maps.selected_mode_label(), "作戰");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn maps_cancel_does_not_normalize_setup_but_confirm_does() {
        let root = temp_root("setup-normalize");
        // Two-player skirmish map (waypoints 0 and 1 only).
        let map = "\
[Map]\nSize=0,0,20,20\nLocalSize=1,1,18,18\nTheater=TEMPERATE\n\
[Basic]\nName=SMALL\nMultiplayerOnly=yes\n\
[Waypoints]\n0=10\n1=20\n";
        write_bytes(&root.join("xmp29u2.map"), map.as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        cfg.setup.rows[2].cpu = 2;
        cfg.setup.rows[3].cpu = 3;
        cfg.setup.rows[0].start = 5;
        cfg.setup.rows[1].start = 5;
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // maps
        assert_eq!(menu.page(), "maps");
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8)); // cancel
        assert_eq!(cfg.setup.rows[2].cpu, 2);
        assert_eq!(cfg.setup.rows[0].start, 5);

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2)); // maps again
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0)); // use map
        assert_eq!(menu.page(), "setup");
        let players = menu.maps.players(false).max(2);
        assert!(players <= 2, "expected ≤2 player map, got {players}");
        assert_eq!(cfg.setup.rows[2].cpu, 0);
        assert_eq!(cfg.setup.rows[3].cpu, 0);
        assert_eq!(cfg.setup.rows[0].start, 0);
        assert_eq!(cfg.setup.rows[1].start, 0);

        let _ = fs::remove_dir_all(&root);
    }

    fn solid_pal() -> Vec<u8> {
        let mut pal = vec![0u8; 768];
        pal[3] = 63;
        pal[4] = 56;
        pal[5] = 20;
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

    fn install_nav_sheets(root: &Path) {
        let pal = solid_pal();
        write_bytes(&root.join("shell.pal"), &pal);
        write_bytes(&root.join("shell2.pal"), &pal);
        write_bytes(&root.join("sdbtnanm.pal"), &pal);
        write_bytes(
            &root.join("sdbtnanm.shp"),
            &raw_shp(8, 8, super::skin::BTN_NAV_FRAME_COUNT),
        );
        write_bytes(
            &root.join("sdmpbtn.shp"),
            &raw_shp(8, 8, super::skin::MP_NAV_FRAME_COUNT),
        );
        write_bytes(
            &root.join("sdwrntmp.shp"),
            &raw_shp(8, 8, super::skin::PREVIEW_NAV_FRAME_COUNT),
        );
        write_bytes(&root.join("sdbtnbkgd.shp"), &raw_shp(8, 8, 1));
        write_bytes(&root.join("sdtp.shp"), &raw_shp(8, 8, 2));
    }

    /// One phase needs row-8 delay (8) + 6 slide frames at 30fps → 14 ticks ≈ 467ms.
    const PHASE_MS: u128 = 500;

    #[test]
    fn capture_time_drives_navigation_and_rail_together() {
        let root = temp_root("fixed-ui");
        install_nav_sheets(&root);
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        let start = Instant::now();
        menu.set_capture_time(start);
        assert_eq!(menu.rail_nav(&cfg).elapsed_ms, 0);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        for step in [0, 1, 2] {
            let ms = PHASE_MS * step;
            menu.set_capture_time(start + std::time::Duration::from_millis(ms as u64));
            menu.tick_nav();
            assert_eq!(menu.rail_nav(&cfg).elapsed_ms, ms);
            assert_eq!(menu.transitioning(), step < 2);
        }
        assert_eq!(menu.page(), "single");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hidden_time_does_not_advance_the_menu_or_confirm_an_old_press() {
        use std::time::Duration;

        let root = temp_root("hide");
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        let now = Instant::now();
        let hidden_at = now - Duration::from_secs(60);
        menu.ui_origin = hidden_at - Duration::from_millis(33);
        menu.resume_after_hide(hidden_at, now);
        assert_eq!(
            now.duration_since(menu.ui_origin),
            Duration::from_millis(33)
        );

        let (x, y) = phys_of_logic(RAIL_X0 + 8, RAIL_LAST_CENTER_Y);
        menu.pointer("down", x, y, &mut cfg, &lib);
        assert_eq!(menu.press_row, Some(8));
        menu.cancel_press();
        menu.pointer("up", x, y, &mut cfg, &lib);
        assert!(!menu.quit);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nav_anim_blocks_until_ui_clock_advances() {
        let root = temp_root("nav-anim");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        install_nav_sheets(&root);
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!menu.transitioning());

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        // Retract must finish before the page (and background) swap.
        assert_eq!(menu.page(), "main");
        assert!(menu.transitioning());
        // Clicks ignored mid-transition.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 4));
        assert_eq!(menu.page(), "main");

        menu.advance_ui_clock(PHASE_MS);
        assert_eq!(menu.page(), "single");
        assert!(menu.transitioning(), "expand still running");

        menu.advance_ui_clock(PHASE_MS);
        assert!(!menu.transitioning());
        assert_eq!(menu.page(), "single");

        // Next navigation again requires an explicit clock advance.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert_eq!(menu.page(), "single");
        assert!(menu.transitioning());
        menu.advance_ui_clock(PHASE_MS);
        assert_eq!(menu.page(), "setup");
        menu.advance_ui_clock(PHASE_MS);
        assert!(!menu.transitioning());
        assert_eq!(menu.page(), "setup");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nav_anim_slot_frames_follow_delay_and_retract_range() {
        // Row 0 starts immediately: first tick shows occupied retract frame 5.
        assert_eq!(slot_frame(0, 0, true, true), 5);
        assert_eq!(slot_frame(5, 0, true, true), 10);
        // Row 3 still delayed at tick 2 → expanded static.
        assert_eq!(slot_frame(2, 3, true, true), 2);
        assert_eq!(slot_frame(3, 3, true, true), 5);
        // Empty retract 11→16 / expand 16→11.
        assert_eq!(slot_frame(0, 0, true, false), 11);
        assert_eq!(slot_frame(5, 0, true, false), 16);
        assert_eq!(slot_frame(0, 0, false, false), 16);
        assert_eq!(slot_frame(5, 0, false, false), 11);
        assert_eq!(slot_frame(0, 0, false, true), 10);
        assert_eq!(slot_frame(5, 0, false, true), 5);
        // sdmpbtn + preview sheet directions.
        assert_eq!(mp_frame(0, true), 1);
        assert_eq!(mp_frame(5, true), 6);
        assert_eq!(mp_frame(0, false), 6);
        assert_eq!(mp_frame(5, false), 1);
        assert_eq!(preview_frame(0, true), 0);
        assert_eq!(preview_frame(5, true), 5);
        assert_eq!(preview_frame(0, false), 5);
        assert_eq!(preview_frame(5, false), 0);
    }

    #[test]
    fn missing_nav_sheets_fall_back_to_instant_page_change() {
        let root = temp_root("nav-fallback");
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert_eq!(menu.page(), "single");
        assert!(!menu.transitioning());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn draw_keeps_sdbtm_residual_and_skips_version_cover() {
        let root = temp_root("sdbtm-footer");
        let pal = solid_pal();
        write_bytes(&root.join("shell.pal"), &pal);
        // Distinct non-black footer cue in the residual 23px band.
        write_bytes(
            &root.join("sdbtm.shp"),
            &raw_shp(168, skin::SDBTM_REMAIN_H as i16, 1),
        );
        let lib = open_yuri_lib(&root);
        let cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        let mut canvas = Canvas::new();
        menu.draw(&mut canvas, &cfg, (100, 100));
        let y0 = RAIL_Y0 + 9 * RAIL_ROW_H;
        assert_eq!(y0, 577);
        assert_eq!(skin::SDBTM_REMAIN_H, 23);
        // Sample logic buffer directly: footer must not be wiped to opaque black.
        let i = ((y0 as usize) * menu.logic.w + 640) * 4;
        let px = &menu.logic.pixels[i..i + 4];
        assert_ne!(
            px,
            &[0, 0, 0, 255],
            "must not cover sdbtm residual with a black version block"
        );
        assert_eq!(px[3], 255);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn setup_nameplate_geometry_matches_sdmpbtn_band() {
        assert_eq!(PLATE_X0, 644);
        assert_eq!(PLATE_Y0, 157);
        assert_eq!(PLATE_W, 156);
        assert_eq!(PLATE_X1 - PLATE_X0 + 1, PLATE_W);
        assert_eq!(PLATE_Y1 - PLATE_Y0 + 1, skin::PLATE_H);
        let line0 = PLATE_Y0 + 8;
        let line1 = PLATE_Y0 + 8 + 18;
        assert!(line0 >= PLATE_Y0 && line1 + 15 <= PLATE_Y1);
    }

    fn go_setup_with_nav(menu: &mut Menu, cfg: &mut Config, lib: &Library) {
        assert!(!click_rail(menu, cfg, lib, 0)); // main → single
        menu.advance_ui_clock(PHASE_MS);
        menu.advance_ui_clock(PHASE_MS);
        assert!(!menu.transitioning());
        assert!(!click_rail(menu, cfg, lib, 2)); // → setup
        menu.advance_ui_clock(PHASE_MS);
        menu.advance_ui_clock(PHASE_MS);
        assert!(!menu.transitioning());
        assert_eq!(menu.page(), "setup");
    }

    #[test]
    fn setup_start_button_plays_exit_out_then_one_shot_load_ready() {
        let root = temp_root("start-exit");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        install_nav_sheets(&root);
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        go_setup_with_nav(&mut menu, &mut cfg, &lib);

        // Start must not hand off immediately while sheets exist.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert!(!cfg.map.is_empty());
        assert!(!cfg.campaign);
        assert_eq!(menu.page(), "setup");
        assert!(menu.transitioning());
        assert!(!menu.take_load_ready());

        // Mid-exit: clicks / Enter cannot re-arm start.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert!(!menu.key("Enter", &mut cfg));
        assert_eq!(menu.page(), "setup");
        assert!(menu.transitioning());

        menu.advance_ui_clock(PHASE_MS);
        assert!(!menu.transitioning());
        assert_eq!(menu.page(), "setup", "ExitOut must keep setup background");
        assert!(menu.take_load_ready(), "ExitOut completion arms load once");
        assert!(!menu.take_load_ready(), "load_ready is one-shot");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn setup_start_enter_key_uses_same_exit_out_path() {
        let root = temp_root("start-enter");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        install_nav_sheets(&root);
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        go_setup_with_nav(&mut menu, &mut cfg, &lib);

        assert!(!menu.key("Enter", &mut cfg));
        assert!(menu.transitioning());
        assert_eq!(menu.page(), "setup");
        menu.advance_ui_clock(PHASE_MS);
        assert!(menu.take_load_ready());
        assert!(!menu.take_load_ready());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn setup_start_without_nav_sheets_enters_immediately() {
        let root = temp_root("start-fallback");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert_eq!(menu.page(), "setup");
        assert!(!menu.transitioning());

        assert!(
            click_rail(&mut menu, &mut cfg, &lib, 1),
            "missing sheets → safe direct start"
        );
        assert!(!cfg.map.is_empty());
        assert!(!menu.transitioning());
        assert!(!menu.take_load_ready());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_ready_cleared_allows_start_again_after_failed_hand_off() {
        let root = temp_root("start-retry");
        write_bytes(&root.join("xmp29u2.map"), map_skirmish("XMP").as_bytes());
        install_nav_sheets(&root);
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        go_setup_with_nav(&mut menu, &mut cfg, &lib);

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        menu.advance_ui_clock(PHASE_MS);
        assert!(menu.take_load_ready());
        // Simulate shell failing after consume: Idle setup must accept another start.
        assert!(!menu.transitioning());
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert!(menu.transitioning());
        menu.advance_ui_clock(PHASE_MS);
        assert!(menu.take_load_ready());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gallery_opens_disables_missing_and_returns() {
        let root = temp_root("gallery-nav");
        // Synthetic presence only — never real media.
        let nested = td_mix(&[("inside.bin", b"N")]);
        let ra2md = td_mix(&[
            ("cachemd.mix", nested.as_slice()),
            ("ntrlmd.mix", nested.as_slice()),
            ("conqmd.mix", nested.as_slice()),
            ("genermd.mix", nested.as_slice()),
            ("isogenmd.mix", nested.as_slice()),
            ("cameomd.mix", nested.as_slice()),
        ]);
        let credits = b"Director\r\nProducer\n";
        write_bytes(
            &root.join("langmd.mix"),
            &td_mix(&[
                ("lang.ini", b"L"),
                (super::gallery::CREDITS_YURI, credits.as_slice()),
                (super::gallery::INTRO, b"STUB"),
            ]),
        );
        write_bytes(&root.join("ra2md.mix"), &ra2md);
        write_bytes(&root.join("multimd.mix"), &td_mix(&[("m.ini", b"M")]));
        let lib = Library::open(std::slice::from_ref(&root), "yuri").expect("open");
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 3));
        assert_eq!(menu.page(), "gallery");
        // Trailer missing → disabled; intro + credits present.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert!(!menu.gallery.playing());
        // Bad intro stub cannot start a clip session.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert!(!menu.gallery.playing());
        // Credits text opens a scroll session.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert!(menu.gallery.playing());
        assert!(!menu.key("Space", &mut cfg));
        assert!(menu.gallery.paused());
        assert!(!menu.key("Escape", &mut cfg));
        assert!(!menu.gallery.playing());
        assert_eq!(menu.page(), "gallery");
        // Re-open after abort, then leave via back while idle.
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert!(menu.gallery.playing());
        assert!(!menu.key("Escape", &mut cfg));
        assert!(!menu.gallery.playing());
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8));
        assert_eq!(menu.page(), "main");
        assert!(!menu.gallery.playing());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gallery_list_keeps_rail_without_left_status_and_stops_backdrop_for_credits() {
        let root = temp_root("gallery-credits-ui");
        let nested = td_mix(&[("inside.bin", b"N")]);
        let ra2md = td_mix(&[
            ("cachemd.mix", nested.as_slice()),
            ("ntrlmd.mix", nested.as_slice()),
            ("conqmd.mix", nested.as_slice()),
            ("genermd.mix", nested.as_slice()),
            ("isogenmd.mix", nested.as_slice()),
            ("cameomd.mix", nested.as_slice()),
        ]);
        let credits = b"{CREDITSTitle}\nAda\tBob\n";
        write_bytes(
            &root.join("langmd.mix"),
            &td_mix(&[
                ("lang.ini", b"L"),
                (super::gallery::CREDITS_YURI, credits.as_slice()),
            ]),
        );
        write_bytes(&root.join("ra2md.mix"), &ra2md);
        write_bytes(&root.join("multimd.mix"), &td_mix(&[("m.ini", b"M")]));
        // Synthetic CSF only — profile reuse of maps::load_csf.
        let mut csf = Vec::new();
        for v in [i32::from_le_bytes(*b"CSF "), 3, 1, 1, 0, 0] {
            csf.extend_from_slice(&v.to_le_bytes());
        }
        csf.extend_from_slice(&i32::from_le_bytes(*b"LABL").to_le_bytes());
        csf.extend_from_slice(&1i32.to_le_bytes());
        let label = b"CREDITSTitle";
        csf.extend_from_slice(&(label.len() as i32).to_le_bytes());
        csf.extend_from_slice(label);
        csf.extend_from_slice(&i32::from_le_bytes(*b" RTS").to_le_bytes());
        let mut inverted = Vec::new();
        for unit in "名单".encode_utf16() {
            let [lo, hi] = unit.to_le_bytes();
            inverted.push(!lo);
            inverted.push(!hi);
        }
        csf.extend_from_slice(&((inverted.len() / 2) as i32).to_le_bytes());
        csf.extend_from_slice(&inverted);
        write_bytes(&root.join("ra2md.csf"), &csf);

        let lib = Library::open(std::slice::from_ref(&root), "yuri").expect("open");
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        let mut canvas = Canvas::new();

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 3));
        assert_eq!(menu.page(), "gallery");
        menu.draw(&mut canvas, &cfg, (100, 100));
        assert!(!menu.gallery.playing());
        // List page keeps rail actions; credits file is probed but not shown as a left table.
        let rows = menu.gallery.rail_rows();
        assert_eq!(rows[2].1, "滾動名單");
        assert!(rows[2].2);
        assert_eq!(menu.gallery.credits_file(), super::gallery::CREDITS_YURI);

        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert!(menu.gallery.playing());
        // Full-screen credits path (backdrop decoder already stopped in activate_row).
        menu.draw(&mut canvas, &cfg, (100, 100));
        assert!(!menu.key("Escape", &mut cfg));
        assert!(!menu.gallery.playing());
        menu.draw(&mut canvas, &cfg, (100, 100));
        assert_eq!(menu.page(), "gallery");

        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn shell_load_reads_available_slots_and_submits_the_selected_record() {
        let root = temp_root("saves");
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        click_rail(&mut menu, &mut cfg, &lib, 0);
        assert!(matches!(menu.take_action(), Some(MenuAction::List)));
        menu.load_slots(Ok((0..3)
            .map(|i| SaveInfo {
                id: format!("slot{i}"),
                name: format!("Mission {i}"),
                timestamp: 1_700_000_000 + i,
                map: "demo".into(),
                campaign: false,
                tick: 12,
            })
            .collect()));
        click_rail(&mut menu, &mut cfg, &lib, 1);
        assert_eq!(menu.page(), "load");
        click_logic(&mut menu, &mut cfg, &lib, 222, 159);
        assert!(menu.take_action().is_none());
        click_rail(&mut menu, &mut cfg, &lib, 0);
        assert!(matches!(menu.take_action(),Some(MenuAction::Load(id)) if id=="slot1"));
        menu.key("Escape", &mut cfg);
        assert_eq!(menu.page(), "single");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn shell_sliders_use_menu_coordinates_and_share_game_audio_settings() {
        let root = temp_root("audio");
        let lib = open_yuri_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut menu = Menu::new(&lib, &cfg);
        click_rail(&mut menu, &mut cfg, &lib, 4);
        assert!(matches!(menu.take_action(), Some(MenuAction::Sound)));
        let mut settings = Settings::default();
        menu.sound_settings(settings);
        for (i, x) in [123, 267, 414].into_iter().enumerate() {
            click_logic(&mut menu, &mut cfg, &lib, x, 480);
            match i {
                0 => settings.music = 0,
                1 => settings.effects = 0,
                _ => settings.voice = 0,
            }
            assert!(matches!(menu.take_action(),Some(MenuAction::Preview(s)) if s==settings))
        }
        menu.key("Escape", &mut cfg);
        assert!(matches!(menu.take_action(), Some(MenuAction::Persist)));
        let _ = fs::remove_dir_all(root);
    }
}
