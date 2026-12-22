//! Modal battlefield panels. Input and drawing use the same rail and control rectangles.
mod files;
mod keyboard;
mod sound;
use super::*;
use crate::audio::Settings;
use crate::commands::{Chord, Command};
use crate::config::{Config, Setup};
use crate::menu::dialogs::{Channel, GAME_BARS, List, Pick, Slots, Storage};
use crate::menu::{self, font};
use rera21_match::battle::BattleSession;

type Rect = (i32, i32, i32, i32);
const INK: [u8; 4] = [255, 255, 0, 255];
const DISABLED: [u8; 4] = [14, 23, 42, 255];
const TRACK: [u8; 4] = [165, 193, 198, 255];
const SLIDER_X: i32 = 454;
const TRACK_W: i32 = 196;
const RAIL_X: i32 = SIDEBAR_X + (SIDEBAR_W - 125) / 2;
const RAIL_START: i32 = 227;
const RAIL_BACK: i32 = CANVAS_H - 58;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanelPage {
    #[default]
    Options,
    Diplomacy,
    Briefing,
    Controls,
    Abort,
    Keyboard,
    Files(Storage),
    Sound,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanelCommand {
    #[default]
    None,
    Click,
    ToggleTips,
    ShowHidden(bool),
    Resume,
    Leave,
    Restart,
    Lines(bool),
    OpenKeys,
    Assign(Command, Option<Chord>),
    Reset,
    Save,
    Load,
    Delete,
    RefreshSlots,
    OpenSound,
    Listen(usize),
    StopMusic,
    Preview(Settings),
    Persist,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Button {
    Resume,
    Back,
    Controls,
    Abort,
    Leave,
    Restart,
    Speed,
    Scroll,
    Lines,
    Tips,
    ShowHidden,
    Keyboard,
    Key(keyboard::Action),
    Open(Storage),
    Commit,
    Slot(Pick),
    Edit,
    Confirm,
    Cancel,
    Sound,
    Track(Pick),
    Listen,
    Stop,
    Shuffle,
    Repeat,
    Volume(Channel),
}
#[derive(Clone, Copy)]
struct Rail {
    top: i32,
    key: &'static str,
    label: &'static str,
    button: Option<Button>,
}
impl Rail {
    const fn row(row: i32, key: &'static str, label: &'static str, button: Option<Button>) -> Self {
        Self {
            top: if row < 0 {
                RAIL_BACK
            } else {
                RAIL_START + row * 25
            },
            key,
            label,
            button,
        }
    }
    fn contains(self, point: (i32, i32)) -> bool {
        point_in_box(point, (RAIL_X, self.top, 125, 25))
    }
}

const RESUME: Rail = Rail::row(
    -1,
    "gui:resumemission",
    "Resume Mission",
    Some(Button::Resume),
);
const LEAVE: Rail = Rail::row(0, "gui:leave", "Leave", Some(Button::Leave));
const OPTIONS: &[Rail] = &[
    Rail::row(
        0,
        "gui:gamecontrols",
        "Game Controls",
        Some(Button::Controls),
    ),
    Rail::row(
        1,
        "gui:loadgame",
        "Load Game",
        Some(Button::Open(Storage::Load)),
    ),
    Rail::row(
        2,
        "gui:savegame",
        "Save Game",
        Some(Button::Open(Storage::Save)),
    ),
    Rail::row(
        3,
        "gui:deletegame",
        "Delete Game",
        Some(Button::Open(Storage::Delete)),
    ),
    Rail::row(4, "gui:abortmission", "Abort Mission", Some(Button::Abort)),
    RESUME,
];
const DIPLOMACY: &[Rail] = &[Rail::row(-1, "gui:return", "Return", Some(Button::Resume))];
const CONTROLS: &[Rail] = &[
    Rail::row(0, "gui:sound", "Sound", Some(Button::Sound)),
    Rail::row(1, "gui:keyboard", "Keyboard", Some(Button::Keyboard)),
    Rail::row(-1, "gui:back", "Back", Some(Button::Back)),
];
const BACK: &[Rail] = &[Rail::row(-1, "gui:back", "Back", Some(Button::Back))];
const ABORT: &[Rail] = &[LEAVE, RESUME];
const CAMPAIGN_ABORT: &[Rail] = &[
    LEAVE,
    Rail::row(1, "gui:restart", "Restart", Some(Button::Restart)),
    RESUME,
];
const FIELDS: &[(Rect, Button)] = &[
    ((SLIDER_X, 341, TRACK_W, 26), Button::Speed),
    ((SLIDER_X, 391, TRACK_W, 26), Button::Scroll),
    ((373, 516, 178, 18), Button::Lines),
    ((561, 516, 190, 18), Button::Tips),
    ((373, 546, 178, 18), Button::ShowHidden),
];

#[derive(Default)]
struct Graphics {
    background: Option<ShpArt>,
    buttons: Option<ShpArt>,
    grip: Option<Image>,
    counter: Option<Image>,
    popup: Option<ShpArt>,
    backdrop: Option<Image>,
    check: [Option<Image>; 2],
    flags: [Option<Image>; 11],
    button: Option<ShpArt>,
    arrow: Option<Image>,
    up: Option<Image>,
}
impl Graphics {
    fn load(lib: &Library, side: u8) -> Self {
        let background = |img, pal| load_shp_art(lib, img, load_pal(lib, pal).as_ref());
        let back = if side == 2 {
            background("bkgdlgy.shp", "uibkgdy.pal")
        } else {
            None
        };
        Self {
            background: back.or_else(|| background("bkgdlg.shp", "uibkgd.pal")),
            buttons: background("sidebttn.shp", "sidebar.pal"),
            button: background("mnbttn.shp", "mainbttn.pal"),
            arrow: menu::load_pcx(lib, "dnarrowr.pcx"),
            up: menu::load_pcx(lib, "uparrowr.pcx"),
            grip: menu::load_pcx(lib, "trakgrip.pcx"),
            counter: menu::dialogs::counter(lib),
            popup: match side {
                1 => background("pudlgbgs.shp", "dialog.pal"),
                2 => background("pudlgbgy.shp", "dialogy.pal"),
                _ => background("pudlgbga.shp", "dialog.pal"),
            }
            .or_else(|| background("pudlgbgn.shp", "dialogn.pal")),
            backdrop: None,
            check: ["cue_i.pcx", "cce_i.pcx"].map(|file| menu::load_pcx(lib, file)),
            flags: std::array::from_fn(|i| menu::load_pcx(lib, menu::FLAG_FILES[i])),
        }
    }
}
struct Seat {
    side: u8,
    country: u8,
}
pub(super) struct Panel {
    pub(super) page: PanelPage,
    pressed: Option<Button>,
    keyboard: keyboard::Keys,
    files: Slots,
    prompt: Option<files::Prompt>,
    sound: sound::Sound,
    art: Option<Box<Graphics>>,
    campaign: bool,
    seats: Vec<Seat>,
    map_label: String,
    briefing: String,
    local_name: String,
    scroll: u32,
    lines: bool,
    pub(super) tooltips: bool,
    show_hidden: bool,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            page: PanelPage::Options,
            pressed: None,
            keyboard: Default::default(),
            files: Slots::default(),
            prompt: None,
            sound: Default::default(),
            art: None,
            campaign: false,
            seats: Vec::new(),
            map_label: String::new(),
            briefing: String::new(),
            local_name: String::new(),
            scroll: 3,
            lines: true,
            tooltips: true,
            show_hidden: false,
        }
    }
}

impl Panel {
    fn rail(&self) -> &'static [Rail] {
        match self.page {
            PanelPage::Options => OPTIONS,
            PanelPage::Keyboard | PanelPage::Sound => BACK,
            PanelPage::Files(mode) => files::rail(mode),
            PanelPage::Briefing | PanelPage::Diplomacy => DIPLOMACY,
            PanelPage::Controls => CONTROLS,
            PanelPage::Abort if self.campaign => CAMPAIGN_ABORT,
            PanelPage::Abort => ABORT,
        }
    }
    fn hit(&self, xy: (i32, i32)) -> Option<Button> {
        if let Some(prompt) = &self.prompt {
            return prompt.hit(xy);
        }
        if let PanelPage::Files(_) = self.page
            && let Some(button) = self.file_hit(xy)
        {
            return Some(button);
        }
        if self.page == PanelPage::Sound
            && let Some(button) = self.sound.hit(xy)
        {
            return Some(button);
        }
        if self.page == PanelPage::Controls {
            for &(rect, button) in FIELDS {
                if point_in_box(xy, rect) {
                    return Some(button);
                }
            }
        }
        if self.page == PanelPage::Keyboard
            && let Some(key) = self.keyboard.hit(xy)
        {
            return Some(Button::Key(key));
        }
        self.rail()
            .iter()
            .find(|row| row.contains(xy))
            .and_then(|r| self.active(*r))
    }
    // The button stays at rest on hover. Its help string belongs on the message strip.
    fn hint(&self, hover: (i32, i32)) -> Option<&'static str> {
        let button = self.hit(hover)?;
        Some(match (self.page, button) {
            (PanelPage::Options, Button::Controls) => "stt:igsingleoptbuttoncontrols",
            (PanelPage::Options, Button::Abort) => "stt:igsingleoptbuttonabort",
            (PanelPage::Options, Button::Resume) => "stt:igsingleoptbuttonback",
            (PanelPage::Abort, Button::Leave) => "stt:confirmexitbuttonleave",
            (PanelPage::Abort, Button::Restart) => "stt:confirmexitbuttonrestart",
            (PanelPage::Abort, Button::Resume) => "stt:confirmexitbuttonresume",
            (PanelPage::Briefing, Button::Resume) => "stt:briefingbuttonreturn",
            (PanelPage::Diplomacy, Button::Resume) => "stt:diplomacybuttonreturn",
            (PanelPage::Controls, Button::Speed) => "stt:iggameoptsliderspeed",
            (PanelPage::Controls, Button::Scroll) => "stt:iggameoptsliderscroll",
            (PanelPage::Controls, Button::Lines) => "stt:iggameoptcboxtargetlines",
            (PanelPage::Controls, Button::ShowHidden) => "stt:iggameoptcboxhidden",
            (PanelPage::Controls, Button::Tips) => "stt:iggameoptcboxtooltips",
            (PanelPage::Controls, Button::Sound) => "stt:iggameoptbuttonsound",
            (PanelPage::Sound, b) => return sound::hint(b),
            (_, Button::Open(Storage::Save)) => "stt:igsingleoptbuttonsave",
            (_, Button::Open(Storage::Load)) => "stt:igsingleoptbuttonload",
            (_, Button::Open(Storage::Delete)) => "stt:igsingleoptbuttondelete",
            (PanelPage::Files(mode), b) => return files::hint(mode, b),
            (PanelPage::Controls, Button::Keyboard) => "stt:iggameoptbuttonkeyboard",
            (PanelPage::Controls, Button::Back) => "stt:iggameoptbuttonback",
            (PanelPage::Keyboard, Button::Back) => "stt:keyboardbuttonback",
            _ => return None,
        })
    }

    fn set_slider(&mut self, x: i32, speed: &mut u32) -> PanelCommand {
        if let Some(Button::Volume(channel)) = self.pressed {
            return self.sound.adjust(channel, x);
        }
        let grip = self
            .art
            .as_ref()
            .and_then(|a| a.grip.as_ref())
            .map_or(12, |img| img.w as i32);
        let span = (TRACK_W - grip - 4).max(1);
        let coord = (x - SLIDER_X - 2 - grip / 2).clamp(0, span);
        let value = |limit: i32| ((coord * limit + span / 2) / span) as u32;
        match self.pressed {
            Some(Button::Speed) => *speed = value(SLIDER_MAX_SPEED as i32),
            Some(Button::Scroll) => self.scroll = value(6),
            _ => {}
        }
        PanelCommand::None
    }
    fn activate(&mut self, action: Button, x: i32, now: Instant) -> PanelCommand {
        match action {
            Button::Resume => return PanelCommand::Resume,
            Button::Leave => return PanelCommand::Leave,
            Button::Restart => return PanelCommand::Restart,
            Button::Controls => self.page = PanelPage::Controls,
            Button::Abort => self.page = PanelPage::Abort,
            Button::Keyboard => {
                self.page = PanelPage::Keyboard;
                self.keyboard = Default::default();
                return PanelCommand::OpenKeys;
            }
            Button::Key(key) => return self.keyboard.action(key),
            Button::Back if self.page == PanelPage::Keyboard => {
                self.page = PanelPage::Controls;
            }
            Button::Back if self.page == PanelPage::Sound => {
                self.page = PanelPage::Controls;
                return PanelCommand::Persist;
            }
            Button::Back => self.page = PanelPage::Options,
            Button::Sound => return PanelCommand::OpenSound,
            Button::Track(_)
            | Button::Listen
            | Button::Stop
            | Button::Repeat
            | Button::Shuffle
            | Button::Volume(_) => return self.sound.command(action, now),
            Button::Open(_)
            | Button::Commit
            | Button::Edit
            | Button::Slot(_)
            | Button::Confirm
            | Button::Cancel => {
                let command = self.file_command(action, x, now);
                return if command == PanelCommand::None
                    && matches!(
                        action,
                        Button::Open(_) | Button::Commit | Button::Confirm | Button::Cancel
                    ) {
                    PanelCommand::Click
                } else {
                    command
                };
            }
            Button::Lines => {
                self.lines = !self.lines;
                return PanelCommand::Lines(self.lines);
            }
            Button::ShowHidden => {
                self.show_hidden = !self.show_hidden;
                return PanelCommand::ShowHidden(self.show_hidden);
            }
            Button::Tips => {
                self.tooltips = !self.tooltips;
                return PanelCommand::ToggleTips;
            }
            Button::Speed | Button::Scroll => return PanelCommand::None,
        }
        PanelCommand::Click
    }
}

impl Hud {
    pub(crate) fn show_hidden(&self) -> bool {
        self.panel.show_hidden
    }

    pub(crate) fn configure_panel(&mut self, lib: &Library, cfg: &Config, lines: bool) {
        self.ensure_assets(lib);
        let mut panel = Panel {
            campaign: cfg.campaign,
            lines,
            ..Panel::default()
        };
        let file = if cfg.profile.eq_ignore_ascii_case("yuri") {
            "ra2md.ini"
        } else {
            "ra2.ini"
        };
        if let Some(ini) = lib.read(file).ok().and_then(|data| Ini::parse(&data).ok()) {
            if let Some(rate) = ini
                .get("Options", "ScrollRate")
                .and_then(|v| v.trim().parse::<u32>().ok())
            {
                panel.scroll = 6 - rate.min(6);
            }
            panel.show_hidden = crate::art::flag_yes(ini.get("Options", "ShowHidden"));
            panel.tooltips = ini.get("Options", "ToolTips").is_none_or(|s| {
                !matches!(
                    s.trim().to_ascii_lowercase().as_str(),
                    "0" | "no" | "false" | "off"
                )
            });
            if let Some(handle) = ini.get("MultiPlayer", "Handle") {
                panel.local_name = decode_handle(handle);
            }
        }
        if let Some(enabled) = lib.hidden_preference() {
            panel.show_hidden = enabled;
        }
        if let Some(assets) = self.assets.as_ref() {
            if cfg.campaign {
                let (title, brief) = menu::loading::campaign_text_keys(&cfg.map, &cfg.profile);
                let get = |s: Option<String>| {
                    s.and_then(|key| assets.csf.get(&key.to_ascii_lowercase()).cloned())
                        .unwrap_or_default()
                };
                panel.map_label = get(title);
                let main = brief
                    .as_ref()
                    .and_then(|s| s.strip_prefix("Load"))
                    .map(str::to_owned);
                panel.briefing = get(main);
                if panel.briefing.is_empty() {
                    panel.briefing = get(brief);
                }
                // A space between two line breaks in localized mission text
                // represents a blank paragraph, not a word to soft-wrap.
                panel.briefing = panel
                    .briefing
                    .lines()
                    .map(str::trim_end)
                    .collect::<Vec<_>>()
                    .join("\n");
            } else {
                panel.map_label = menu::battlefield_label(lib, cfg, &assets.csf);
                for (row, seat) in cfg.setup.rows.iter().enumerate() {
                    if row == 0 || seat.cpu > 0 {
                        panel.seats.push(Seat {
                            side: Setup::side_for_row(row),
                            country: seat.country,
                        });
                    }
                }
            }
        }
        self.panel = panel;
    }
    pub(crate) fn panel_text<'a>(&'a self, key: &str, fallback: &'a str) -> &'a str {
        self.assets
            .as_ref()
            .and_then(|a| a.csf.get(key))
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback)
    }
    pub(crate) fn skirmish_player_name(&self, side: u8) -> &str {
        if side != 0 {
            self.panel_text("gui:aiplayers", "Computer")
        } else if self.panel.local_name.is_empty() {
            self.panel_text("gui:player", "Player")
        } else {
            &self.panel.local_name
        }
    }
    pub(super) fn briefing_tip(&self) -> &str {
        if self.panel.campaign {
            self.panel_text("tip:briefingbutton", "简报")
        } else {
            self.panel_text("tip:diplomacybutton", "外交")
        }
    }
    pub(crate) fn briefing_page(&self) -> PanelPage {
        if self.panel.campaign {
            PanelPage::Briefing
        } else {
            PanelPage::Diplomacy
        }
    }
    pub(crate) fn panel_scroll_rate(&self) -> usize {
        6usize.saturating_sub(self.panel.scroll as usize)
    }
    pub(crate) fn show_panel(&mut self, page: PanelPage) {
        self.menu = true;
        self.paused = true;
        self.panel.page = page;
        self.panel.prompt = None;
        self.panel.pressed = None;
        self.hits.clear();
        self.clear_hover_tip_state();
    }
    pub(crate) fn dismiss_panel(&mut self) {
        self.panel.pressed = None;
        self.menu = false;
        self.hits.clear();
        self.clear_hover_tip_state();
    }
    pub(crate) fn panel_back(&mut self) -> bool {
        self.panel.pressed = None;
        if self.panel.prompt.is_some() {
            self.panel.dismiss_prompt();
            return true;
        }
        if matches!(self.panel.page, PanelPage::Files(_)) {
            self.panel.page = PanelPage::Options;
            return true;
        }
        if self.panel.page == PanelPage::Sound {
            self.panel.page = PanelPage::Controls;
            return true;
        }
        if self.panel.page == PanelPage::Keyboard {
            if !self.panel.keyboard.back() {
                self.panel.page = PanelPage::Controls;
            }
            return true;
        }
        if matches!(self.panel.page, PanelPage::Controls | PanelPage::Abort) {
            self.panel.page = PanelPage::Options;
            true
        } else {
            false
        }
    }
    pub(crate) fn cancel_panel_press(&mut self) {
        self.panel.pressed = None;
    }
    pub(crate) fn panel_pointer(
        &mut self,
        action: &str,
        x: i32,
        y: i32,
        speed: &mut u32,
    ) -> PanelCommand {
        if !self.menu {
            return PanelCommand::None;
        }
        if matches!(action, "move" | "up") {
            let p = &mut self.panel;
            match p.pressed {
                Some(Button::Slot(Pick::Thumb(anchor))) => {
                    p.files.drag(anchor, y, p.files.mode.bounds())
                }
                Some(Button::Track(Pick::Thumb(anchor))) => p.sound.drag(anchor, y),
                _ => {}
            }
        }
        match action {
            "down" => {
                self.panel.pressed = self.panel.hit((x, y));
                return self.panel.set_slider(x, speed);
            }
            "move" => return self.panel.set_slider(x, speed),
            "up" => {
                let update = self.panel.set_slider(x, speed);
                if matches!(self.panel.pressed, Some(Button::Volume(_))) {
                    self.panel.pressed = None;
                    return update;
                }
                if let Some(origin) = self.panel.pressed.take()
                    && self.panel.hit((x, y)) == Some(origin)
                {
                    return self.panel.activate(origin, x, self.ui_now());
                }
            }
            "right" | "rightdown" => self.cancel_panel_press(),
            _ => {}
        }
        PanelCommand::None
    }
    pub(super) fn panel_report(&self) -> serde_json::Value {
        if !self.menu {
            return serde_json::Value::Null;
        }
        serde_json::json!({"page":format!("{:?}",self.panel.page),"scroll":self.panel.scroll,
            "action_lines":self.panel.lines,"show_hidden":self.panel.show_hidden,"tooltips":self.panel.tooltips,
            "records":self.panel.files.rows.len(),"selected":self.panel.files.list.index,
            "name":self.panel.files.name(),"prompt":self.panel.prompt.as_ref().map(files::Prompt::tag),
            "volume":self.panel.sound.report()})
    }

    /// Draw over the already cleared command strip. No world labels or live radar
    /// are allowed through the transparent parts of the native background sheet.
    pub(crate) fn draw_panel(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        hover: (i32, i32),
        speed: u32,
        session: Option<&BattleSession>,
    ) {
        self.ensure_assets(lib);
        let side = self.side;
        self.panel
            .art
            .get_or_insert_with(|| Box::new(Graphics::load(lib, side)));
        if matches!(self.panel.prompt, Some(files::Prompt::Delete)) {
            self.panel
                .art
                .as_mut()
                .unwrap()
                .backdrop
                .get_or_insert_with(|| menu::confirmation_background(lib));
        }
        let gfx = self.panel.art.as_ref().unwrap();
        c.labels.cover(0, 0, CANVAS_W, CANVAS_H, c.w as i32);
        c.rect(0, 0, BATTLE_W, 928, [0, 0, 0, 255]);
        c.rect(SIDEBAR_X, 0, SIDEBAR_W, CANVAS_H, [0, 0, 0, 255]);
        if let Some(img) = gfx.background.as_ref().and_then(|art| art.frames.first()) {
            c.blit(img, 0, 0);
        }
        let radar = if side == 2 && self.sheet("radary.shp").is_some() {
            "radary.shp"
        } else {
            "radar.shp"
        };
        let mut y = 0;
        for name in ["credits.shp", "top.shp", radar, "side1.shp"] {
            self.blit_sheet(c, name, 0, SIDEBAR_X, y);
            y += self.art_h(name, 0);
        }
        let end = CANVAS_H - self.art_h("side3.shp", 0);
        let h = self.art_h("side2b.shp", 0);
        while h > 0 && y + h <= end {
            self.blit_sheet(c, "side2b.shp", 0, SIDEBAR_X, y);
            y += h;
        }
        self.blit_sheet(c, "side3.shp", 0, SIDEBAR_X, y);
        self.blit_sheet(c, "addon.shp", 0, SIDEBAR_X, y + self.art_h("side3.shp", 0));
        for item in self.panel.rail() {
            let enabled = self.panel.active(*item).is_some();
            let hot = self.panel.prompt.is_none() && enabled && item.contains(hover);
            let pressed = hot && self.panel.pressed == item.button;
            let frame = usize::from(pressed);
            if let Some(img) = gfx
                .buttons
                .as_ref()
                .and_then(|art| art.frames.get(frame).or_else(|| art.frames.first()))
            {
                c.blit(img, RAIL_X, item.top);
            }
            let color = if enabled { INK } else { DISABLED };
            font::label(
                c,
                self.panel_text(item.key, item.label),
                RAIL_X + 1,
                item.top + 5 + i32::from(pressed),
                123,
                15,
                true,
                color,
            );
        }
        if let Some(key) = self.panel.hint(hover) {
            font::label(c, self.panel_text(key, ""), 10, 939, 835, 15, false, INK);
        }
        match self.panel.page {
            PanelPage::Options => {}
            PanelPage::Keyboard => self.panel.keyboard.draw(c, self, gfx, hover),
            PanelPage::Files(mode) => self.draw_files(c, gfx, mode),
            PanelPage::Sound => self.panel.sound.draw(c, self, gfx, hover),
            PanelPage::Abort => font::label(
                c,
                self.panel_text("gui:askabortmission", "Abort mission?"),
                116,
                451,
                880,
                16,
                true,
                INK,
            ),
            PanelPage::Briefing => {
                let text = if self.panel.briefing.is_empty() {
                    &self.panel.map_label
                } else {
                    &self.panel.briefing
                };
                font::label_wrap(c, text, 331, 253, 451, 424, 16, INK);
            }
            PanelPage::Diplomacy => {
                for (x, k, f) in [
                    (405, "gui:player", "Player"),
                    (579, "gui:allies", "Allies"),
                    (714, "gui:kills", "Kills"),
                ] {
                    font::label(c, self.panel_text(k, f), x, 266, 120, 16, false, INK);
                }
                for (n, seat) in self.panel.seats.iter().enumerate() {
                    let y = 289 + n as i32 * 32;
                    if let Some(Some(icon)) = gfx.flags.get(usize::from(seat.country)) {
                        c.blit(icon, 344, y);
                    }
                    let color = radar::seat_rgba(seat.side, &self.seat_colors, &self.seat_palette, self.campaign_ink);
                    let name = self.skirmish_player_name(seat.side);
                    font::label(c, name, 405, y + 2, 165, 16, false, color);
                    if let Some(session) = session {
                        if seat.side != 0 {
                            gfx.checkbox(c, 579, y + 2, session.skirmish_allied(seat.side));
                        }
                        font::label(
                            c,
                            &session.skirmish_kills(seat.side).to_string(),
                            714,
                            y + 3,
                            65,
                            13,
                            false,
                            color,
                        );
                    }
                }
                font::label(c, &self.panel.map_label, 343, 608, 410, 16, false, INK);
            }
            PanelPage::Controls => {
                for (y, k, title, v, limit) in [
                    (341, "gui:gamespeed", "Game Speed", speed, SLIDER_MAX_SPEED),
                    (391, "gui:scrollrate", "Scroll Rate", self.panel.scroll, 6),
                ] {
                    let caption = self.panel_text(k, title);
                    let width = font::line_width(caption, 16).clamp(0, 118);
                    font::label(c, caption, 449 - width, y, width, 16, false, INK);
                    c.outline(SLIDER_X, y, TRACK_W, 26, TRACK);
                    if let Some(grip) = gfx.grip.as_ref() {
                        let span = (TRACK_W - 4 - grip.w as i32).max(1);
                        let x = SLIDER_X
                            + 2
                            + (span * v.min(limit) as i32 + (limit / 2) as i32) / limit as i32;
                        c.blit(grip, x, y + (26 - grip.h as i32) / 2);
                    }
                    let (key, label) = [
                        ("gui:slowest", "Slowest"),
                        ("gui:slower", "Slower"),
                        ("gui:slow", "Slow"),
                        ("txt_medium", "Medium"),
                        ("gui:fast", "Fast"),
                        ("gui:faster", "Faster"),
                        ("gui:fastest", "Fastest"),
                    ][v.min(6) as usize];
                    let text = if v > 6 {
                        v.to_string()
                    } else {
                        self.panel_text(key, label).to_owned()
                    };
                    font::label(c, &text, 657, y, 150, 16, false, INK);
                }
                for (x, y, k, f, checked, enabled) in [
                    (
                        373,
                        516,
                        "gui:targetlines",
                        "Target Lines",
                        self.panel.lines,
                        true,
                    ),
                    (
                        561,
                        516,
                        "gui:tooltips",
                        "Tooltips",
                        self.panel.tooltips,
                        true,
                    ),
                    (373, 546, "gui:showhidden", "Show Hidden", self.panel.show_hidden, true),
                ] {
                    gfx.checkbox(c, x, y, checked);
                    font::label(
                        c,
                        self.panel_text(k, f),
                        x + 25,
                        y,
                        159,
                        16,
                        false,
                        if enabled { INK } else { TRACK },
                    );
                }
            }
        }
        if let Some(prompt) = &self.panel.prompt {
            prompt.draw(c, self, gfx, hover)
        }
    }
}

impl Graphics {
    fn checkbox(&self, c: &mut Canvas, x: i32, y: i32, checked: bool) {
        if let Some(icon) = self.check[usize::from(checked)].as_ref() {
            c.blit(icon, x, y)
        }
    }
}

fn decode_handle(value: &str) -> String {
    let value = value.trim();
    if !value.contains(',') {
        return value.to_owned();
    }
    value
        .split(',')
        .take(32)
        .map(str::trim)
        .take_while(|part| !part.is_empty() && *part != "0")
        .map(|part| u16::from_str_radix(part, 16))
        .collect::<Result<Vec<_>, _>>()
        .ok()
        .and_then(|units| String::from_utf16(&units).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tap(h: &mut Hud, x: i32, y: i32) -> PanelCommand {
        let mut speed = 6;
        h.panel_pointer("down", x, y, &mut speed);
        h.panel_pointer("up", x, y, &mut speed)
    }

    #[test]
    fn defeat_notice_uses_each_seat_name_once_in_elimination_order() {
        let mut h = Hud::default();
        h.panel.local_name = "Test Pilot".into();
        h.announce_defeats(&[1, 0]);
        assert_eq!(h.defeat_notices[0].1, "Computer has been defeated!");
        assert_eq!(h.defeat_notices[1].1, "Test Pilot has been defeated!");
        h.announce_defeats(&[0]);
        assert_eq!(h.defeat_notices.len(), 1);
    }

    #[test]
    fn extended_host_speed_survives_control_panel_navigation() {
        let mut h = Hud::default();
        let mut speed = 9;
        h.show_panel(PanelPage::Options);
        assert_eq!(
            h.panel.hint((1182, 238)),
            Some("stt:igsingleoptbuttoncontrols")
        );
        h.panel_pointer("down", 1182, 238, &mut speed);
        h.panel_pointer("up", 1182, 238, &mut speed);
        h.panel_pointer("move", 650, 350, &mut speed);
        assert_eq!(speed, 9);
        for step in 0..=6 {
            let x = 462 + step * 30;
            h.panel_pointer("down", x, 350, &mut speed);
            h.panel_pointer("up", x, 350, &mut speed);
            assert_eq!(speed, step as u32);
        }
    }

    #[test]
    fn diplomacy_and_briefing_share_only_the_return_command() {
        let mut h = Hud::default();
        assert_eq!(h.briefing_page(), PanelPage::Diplomacy);
        h.show_panel(h.briefing_page());
        assert_eq!(tap(&mut h, 587, 329), PanelCommand::None);
        assert_eq!(tap(&mut h, 1190, 914), PanelCommand::Resume);
        h.panel.campaign = true;
        h.show_panel(h.briefing_page());
        assert_eq!(h.panel.page, PanelPage::Briefing);
        assert_eq!(tap(&mut h, 1190, 914), PanelCommand::Resume);
        assert_eq!(decode_handle("a9,b6,"), "©¶");
        assert_eq!(decode_handle("4e2d,6587,0,"), "中文");
    }

    #[test]
    fn departure_requires_a_complete_click_in_the_confirmation_page() {
        let mut h = Hud::default();
        let mut speed = 6;
        h.show_panel(PanelPage::Options);
        for y in [260, 310] {
            assert_eq!(tap(&mut h, 1189, y), PanelCommand::None);
        }
        assert_eq!(h.panel.page, PanelPage::Options);
        h.panel_pointer("down", 1190, 340, &mut speed);
        assert_eq!(
            h.panel_pointer("up", 1190, 233, &mut speed),
            PanelCommand::None
        );
        assert_eq!(h.panel.page, PanelPage::Options);
        assert_eq!(tap(&mut h, 1190, 340), PanelCommand::Click);
        assert_eq!(h.panel.page, PanelPage::Abort);
        assert_eq!(tap(&mut h, 1190, 261), PanelCommand::None);
        assert!(h.panel_back());
        assert_eq!(h.panel.page, PanelPage::Options);
        h.panel.campaign = true;
        tap(&mut h, 1190, 340);
        assert_eq!(tap(&mut h, 1190, 261), PanelCommand::Restart);
        h.panel_pointer("down", 1190, 233, &mut speed);
        h.cancel_panel_press();
        assert_eq!(
            h.panel_pointer("up", 1190, 233, &mut speed),
            PanelCommand::None
        );
        assert_eq!(tap(&mut h, 1190, 233), PanelCommand::Leave);
    }

    #[test]
    fn slider_capture_and_nested_back_do_not_affect_an_order() {
        let mut h = Hud::default();
        let mut speed = 6;
        h.show_panel(PanelPage::Controls);
        h.panel_pointer("down", 470, 353, &mut speed);
        h.panel_pointer("move", 900, 610, &mut speed);
        assert_eq!(speed, SLIDER_MAX_SPEED);
        assert_eq!(
            h.panel_pointer("up", 1180, 915, &mut speed),
            PanelCommand::None
        );
        assert_eq!(h.panel.page, PanelPage::Controls);
        assert_eq!(tap(&mut h, 380, 525), PanelCommand::Lines(false));
        assert_eq!(tap(&mut h, 572, 525), PanelCommand::ToggleTips);
        assert!(!h.panel.tooltips);
        assert_eq!(tap(&mut h, 380, 554), PanelCommand::ShowHidden(true));
        assert!(h.show_hidden());
        assert_eq!(tap(&mut h, 380, 554), PanelCommand::ShowHidden(false));
        assert!(!h.show_hidden());
        assert_eq!(tap(&mut h, 1184, 265), PanelCommand::OpenKeys);
        assert!(h.panel_back());
        assert_eq!(h.panel.page, PanelPage::Controls);
        assert!(h.panel_back());
        assert_eq!(h.panel.page, PanelPage::Options);
        assert!(!h.panel_back());
    }

    #[test]
    fn keyboard_changes_are_staged_until_assigned_and_reset_requires_confirmation() {
        let mut h = Hud::default();
        let chord = Chord::script("Ctrl+KeyJ").unwrap();
        h.show_panel(PanelPage::Keyboard);
        h.load_keyboard(vec![(Command::NextObject, None)], None);
        assert!(h.panel_chord(chord));
        assert_eq!(tap(&mut h, 600, 591), PanelCommand::None);
        tap(&mut h, 630, 317);
        assert!(h.panel_chord(chord));
        assert_eq!(
            tap(&mut h, 600, 591),
            PanelCommand::Assign(Command::NextObject, Some(chord))
        );
        assert_eq!(tap(&mut h, 610, 645), PanelCommand::None);
        assert!(h.panel_back());
        assert_eq!(h.panel.page, PanelPage::Keyboard);
        assert_eq!(tap(&mut h, 610, 645), PanelCommand::None);
        assert_eq!(tap(&mut h, 410, 604), PanelCommand::Reset);
        h.dismiss_panel();
        assert!(!h.panel_chord(chord));
    }
}
