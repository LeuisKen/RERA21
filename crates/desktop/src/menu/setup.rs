//! Skirmish setup form for the left 632×600 logical menu region.
//!
//! Loads player-local PCX chrome (flags, checkboxes, track grip, arrow) and
//! writes every interaction into the shared [`Config`].

use super::dialogs::{Name, Rect, contains};
use crate::canvas::{Canvas, Image};
use crate::config::{
    Config, RANDOM_COUNTRY, Seat, Setup, country_display_index, country_dropdown_len,
    country_from_dropdown, faction_for_country, seat_country_valid,
};
use crate::library::Library;
use rera21_assets::ini::Ini;
use rera21_assets::pal::{Palette, Pcx};
use rera21_assets::shp::Shp;
use rera21_match::rules::{MpDialog, Sections};

const PANEL_RIGHT: i32 = 632;
const HEADER_Y: i32 = 35;
const ROW0_Y: i32 = 57;
const ROW_H: i32 = 26;

const COL_PLAYER: (i32, i32) = (56, 211);
pub(super) const NAME_RECT: Rect = (COL_PLAYER.0, ROW0_Y, COL_PLAYER.1 - COL_PLAYER.0 + 1, ROW_H);
const COL_FLAG: (i32, i32) = (227, 272);
const COL_COUNTRY: (i32, i32) = (284, 405);
const COL_COLOR: (i32, i32) = (421, 468);
const COL_START: (i32, i32) = (484, 525);
const COL_TEAM: (i32, i32) = (544, 585);

const HEADERS: &[(i32, &str)] = &[
    (56, "玩家"),
    (284, "陣營"),
    (421, "顏色"),
    (485, "位置"),
    (544, "小隊"),
];

pub(crate) const FLAG_FILES: &[&str] = &[
    "usai.pcx", "frai.pcx", "geri.pcx", "gbri.pcx", "rusi.pcx", "lati.pcx", "djbi.pcx", "arbi.pcx",
    "japi.pcx", "yrii.pcx", "rani.pcx",
];

const COUNTRY_NAMES: &[&str] = &[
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
    "???",
];

const CPU_LABELS: &[&str] = &["開放", "簡單的敵人", "中等", "困難"];

const FLAG_LABELS: &[&str] = &[
    "快速遊戲",
    "基地重新部署",
    "升級工具箱",
    "超級武器",
    "於盟友建造場旁建造",
];

/// Checkbox top-left corners: four on the left column, ally-build at (301,371).
const CHECK_POS: [(i32, i32); 5] = [(71, 287), (71, 315), (71, 343), (71, 371), (301, 371)];
const CHECK_SIZE: i32 = 18;
const FLAG_LABEL_W: i32 = 200;
const ALLY_LABEL_W: i32 = 300;

const SLIDER_X0: i32 = 401;
const SLIDER_X1: i32 = 481;
/// Inclusive track width so both end pixels (401 and 481) are hittable / drawable.
const SLIDER_TRACK_W: i32 = SLIDER_X1 - SLIDER_X0 + 1;
const SLIDER_H: i32 = 24;
/// Grip right edge must not pass this x.
const SLIDER_GRIP_RIGHT: i32 = 480;
const SLIDER_YS: [i32; 3] = [298, 325, 352];
const SLIDER_VALUE_X0: i32 = 482;
const SLIDER_VALUE_X1: i32 = 532;
const SLIDER_LABEL_X: i32 = 300;
const SLIDER_LABELS: &[&str] = &["遊戲速度", "資金", "部隊數"];
const SLIDER_LABEL_W: i32 = 96;

const ARROW_BTN_W: i32 = 20;
const ARROW_BTN_H: i32 = 22;
/// Dropdown lists stay above the checkbox / slider block.
const DROP_FLOOR: i32 = 287;

const BORDER: [u8; 4] = [140, 200, 230, 255];
use super::YELLOW;
const FILL: [u8; 4] = [12, 20, 36, 220];
const FILL_HOT: [u8; 4] = [28, 44, 72, 230];
const DROP_BG: [u8; 4] = [8, 14, 28, 245];
const RED_ARROW: [u8; 4] = [220, 24, 24, 255];
const VALUE_BG: [u8; 4] = [8, 0, 0, 255];
const VALUE_EDGE: [u8; 4] = [180, 24, 24, 255];
const TEXT_SIZE: u32 = 14;
const VALUE_SIZE: u32 = 12;
const HEADER_SIZE: u32 = 14;
const DROP_ITEM_H: i32 = 18;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Field {
    Cpu,
    Country,
    Color,
    Start,
    Team,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SliderKind {
    Speed,
    Credits,
    Units,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct OpenDrop {
    pub(super) row: usize,
    pub(super) field: Field,
}

const DIALOG: &str = "MultiplayerDialogSettings";

pub(super) fn profile_rules(lib: &Library) -> Option<Ini> {
    // Use the first usable rules file for this profile, even if it omits the dialog.
    lib.rules_ini_names().iter().find_map(|name| {
        let ini = Ini::parse(&lib.read(name).ok()?).ok()?;
        let populated = ini.names().next().is_some();
        populated.then_some(ini)
    })
}

pub(super) fn map_dialog(bytes: &[u8]) -> Option<Vec<(String, String)>> {
    // Most maps have no overrides. Only parse a matching INI while its preview
    // bytes are already available, and retain just the dialog section.
    if !bytes.split(|&b| b == b'[').skip(1).any(|section| {
        section
            .get(..DIALOG.len())
            .is_some_and(|name| name.eq_ignore_ascii_case(DIALOG.as_bytes()))
    }) {
        return None;
    }
    Some(Ini::parse(bytes).ok()?.section(DIALOG)?.to_vec())
}

fn dialog_rules(base: Option<&[(String, String)]>, overlay: &[(String, String)]) -> MpDialog {
    // Missing keys retain the classic menu settings. Explicit zero units is valid.
    let mut rows = vec![
        ("UnitCount".into(), Setup::default().unit_count.to_string()),
        ("MoneyIncrement".into(), "1000".into()),
    ];
    if let Some(base) = base {
        // The match overlays existing rule sections, with the last key winning.
        rows.extend_from_slice(base);
        rows.extend_from_slice(overlay);
    }
    let mut mp = MpDialog::from_sections(&Sections::from([(DIALOG.to_owned(), rows)]));
    mp.max_money = mp.max_money.max(mp.min_money);
    mp.max_unit_count = mp.max_unit_count.max(mp.min_unit_count);
    mp.money_increment = mp.money_increment.max(1);
    mp
}

/// Interactive skirmish seat / option panel (left 632 px).
pub struct Panel {
    pub(super) local_name: String,
    pub flags: [Option<Image>; 11],
    pub check_on: Option<Image>,
    pub check_off: Option<Image>,
    pub grip: Option<Image>,
    /// Resting down-arrow chrome (`dnarrowr.pcx`), ~20×22.
    pub arrow: Option<Image>,
    /// Pressed down-arrow chrome (`dnarrowp.pcx`).
    pub arrow_press: Option<Image>,
    pub(super) open: Option<OpenDrop>,
    pub(super) drag: Option<SliderKind>,
    pub(super) name: Option<Name>,
    base_dialog: Option<Vec<(String, String)>>,
    pub(super) palette: crate::art::SeatPalette,
    dialog: MpDialog,
}

impl Panel {
    /// Decode local PCX/SHP chrome used by the skirmish form.
    pub fn new(lib: &Library) -> Self {
        let mut flags: [Option<Image>; 11] = Default::default();
        for (i, name) in FLAG_FILES.iter().enumerate() {
            flags[i] = load_pcx(lib, name);
        }
        let arrow = load_pcx(lib, "dnarrowr.pcx")
            .or_else(|| load_shp_frame(lib, "dnarrow.shp", "shell.pal", 0))
            .or_else(|| Some(make_red_arrow()));
        let arrow_press = load_pcx(lib, "dnarrowp.pcx").or_else(|| arrow.clone());
        let rules = profile_rules(lib).unwrap_or_default();
        let base_dialog = rules.section(DIALOG).map(<[_]>::to_vec);
        Self {
            local_name: lib.local_player_name().to_owned(),
            palette: crate::art::SeatPalette::resolve(&rules),
            dialog: dialog_rules(base_dialog.as_deref(), &[]),
            base_dialog,
            flags,
            check_on: load_pcx(lib, "cce_i.pcx"),
            check_off: load_pcx(lib, "cue_i.pcx"),
            grip: load_pcx(lib, "trakgrip.pcx"),
            arrow,
            arrow_press,
            open: None,
            drag: None,
            name: None,
        }
    }

    pub(super) fn prepare(&mut self, cfg: &mut Config, overlay: &[(String, String)]) {
        self.dialog = dialog_rules(self.base_dialog.as_deref(), overlay);
        let mp = &self.dialog;
        let setup = &mut cfg.setup;
        if !setup.skirmish_sliders_initialized {
            let initial = Setup::default();
            if setup.credits == initial.credits {
                setup.credits = mp.money;
            }
            if setup.unit_count == initial.unit_count {
                setup.unit_count = mp.unit_count;
            }
            setup.skirmish_sliders_initialized = true;
        }
        setup.credits = setup.credits.clamp(mp.min_money, mp.max_money);
        setup.unit_count = setup.unit_count.clamp(mp.min_unit_count, mp.max_unit_count);
    }

    pub(super) fn draw_checkbox(&self, c: &mut Canvas, cx: i32, cy: i32, on: bool) {
        let img = if on {
            self.check_on.as_ref()
        } else {
            self.check_off.as_ref()
        };
        if let Some(img) = img {
            blit_fit(c, img, cx, cy, CHECK_SIZE, CHECK_SIZE);
        } else {
            c.outline(cx, cy, CHECK_SIZE, CHECK_SIZE, BORDER);
            if on {
                c.rect(cx + 3, cy + 3, CHECK_SIZE - 6, CHECK_SIZE - 6, YELLOW);
            }
        }
    }

    /// Paint headers, seats, flags, checkboxes, and sliders into an 800×600 canvas.
    pub fn draw(&mut self, c: &mut Canvas, cfg: &Config, players: usize, hover: (i32, i32)) {
        let n = seat_count(players);
        for &(x, title) in HEADERS {
            super::font::label(c, title, x, HEADER_Y, 80, HEADER_SIZE, false, YELLOW);
        }

        for (row, &seat) in cfg.setup.rows[..n].iter().enumerate() {
            let y = row_y(row);
            let active = seat_active(row, seat);
            draw_cell_border(c, COL_PLAYER.0, y, COL_PLAYER.1 - COL_PLAYER.0 + 1, ROW_H);
            draw_cell_border(c, COL_FLAG.0, y, COL_FLAG.1 - COL_FLAG.0 + 1, ROW_H);
            draw_cell_border(
                c,
                COL_COUNTRY.0,
                y,
                COL_COUNTRY.1 - COL_COUNTRY.0 + 1,
                ROW_H,
            );
            draw_cell_border(c, COL_COLOR.0, y, COL_COLOR.1 - COL_COLOR.0 + 1, ROW_H);
            draw_cell_border(c, COL_START.0, y, COL_START.1 - COL_START.0 + 1, ROW_H);
            draw_cell_border(c, COL_TEAM.0, y, COL_TEAM.1 - COL_TEAM.0 + 1, ROW_H);

            if row == 0
                && let Some(name) = &self.name
            {
                name.draw(c);
            } else {
                let player_text = if row == 0 {
                    self.local_name.as_str()
                } else {
                    CPU_LABELS[seat.cpu.min(3) as usize]
                };
                fill_if_hot(c, COL_PLAYER, y, hover, self.open_is(row, Field::Cpu));
                super::font::label(
                    c,
                    player_text,
                    COL_PLAYER.0 + 4,
                    y + 5,
                    COL_PLAYER.1 - COL_PLAYER.0 - 18,
                    TEXT_SIZE,
                    false,
                    YELLOW,
                );
            }
            if row > 0 {
                blit_arrow_btn(
                    c,
                    self.arrow.as_ref(),
                    self.arrow_press.as_ref(),
                    COL_PLAYER.1 - ARROW_BTN_W + 1,
                    y + (ROW_H - ARROW_BTN_H) / 2,
                    self.open_is(row, Field::Cpu),
                );
            }

            if active {
                let flag_idx = country_display_index(cfg.profile.as_str(), seat.country);
                if let Some(img) = self.flags[flag_idx].as_ref() {
                    blit_fit(
                        c,
                        img,
                        COL_FLAG.0 + 1,
                        y + 1,
                        COL_FLAG.1 - COL_FLAG.0 - 1,
                        ROW_H - 2,
                    );
                }
            }

            let country = if active {
                COUNTRY_NAMES[country_display_index(cfg.profile.as_str(), seat.country)]
            } else {
                ""
            };
            if active {
                fill_if_hot(c, COL_COUNTRY, y, hover, self.open_is(row, Field::Country));
                super::font::label(
                    c,
                    country,
                    COL_COUNTRY.0 + 4,
                    y + 5,
                    COL_COUNTRY.1 - COL_COUNTRY.0 - ARROW_BTN_W - 2,
                    TEXT_SIZE,
                    false,
                    YELLOW,
                );
                blit_arrow_btn(
                    c,
                    self.arrow.as_ref(),
                    self.arrow_press.as_ref(),
                    COL_COUNTRY.1 - ARROW_BTN_W + 1,
                    y + (ROW_H - ARROW_BTN_H) / 2,
                    self.open_is(row, Field::Country),
                );
            }

            if active {
                fill_if_hot(c, COL_COLOR, y, hover, self.open_is(row, Field::Color));
                draw_color_swatch(
                    c,
                    &self.palette,
                    seat.color,
                    COL_COLOR.0 + 4,
                    y + 5,
                    (COL_COLOR.1 - COL_COLOR.0 - ARROW_BTN_W - 4).max(12),
                    16,
                );
                blit_arrow_btn(
                    c,
                    self.arrow.as_ref(),
                    self.arrow_press.as_ref(),
                    COL_COLOR.1 - ARROW_BTN_W + 1,
                    y + (ROW_H - ARROW_BTN_H) / 2,
                    self.open_is(row, Field::Color),
                );
            }

            if active {
                fill_if_hot(c, COL_START, y, hover, self.open_is(row, Field::Start));
                let start_txt = start_label(seat.start);
                super::font::label(
                    c,
                    start_txt,
                    COL_START.0 + 2,
                    y + 5,
                    COL_START.1 - COL_START.0 - ARROW_BTN_W,
                    TEXT_SIZE,
                    true,
                    YELLOW,
                );
                blit_arrow_btn(
                    c,
                    self.arrow.as_ref(),
                    self.arrow_press.as_ref(),
                    COL_START.1 - ARROW_BTN_W + 1,
                    y + (ROW_H - ARROW_BTN_H) / 2,
                    self.open_is(row, Field::Start),
                );
            }

            if active {
                fill_if_hot(c, COL_TEAM, y, hover, self.open_is(row, Field::Team));
                let team_txt = team_label(seat.team);
                super::font::label(
                    c,
                    team_txt,
                    COL_TEAM.0 + 2,
                    y + 5,
                    COL_TEAM.1 - COL_TEAM.0 - ARROW_BTN_W,
                    TEXT_SIZE,
                    true,
                    YELLOW,
                );
                blit_arrow_btn(
                    c,
                    self.arrow.as_ref(),
                    self.arrow_press.as_ref(),
                    COL_TEAM.1 - ARROW_BTN_W + 1,
                    y + (ROW_H - ARROW_BTN_H) / 2,
                    self.open_is(row, Field::Team),
                );
            }
        }

        for (i, &(cx, cy)) in CHECK_POS.iter().enumerate() {
            self.draw_checkbox(c, cx, cy, cfg.setup.flags[i]);
            let label_w = if i == 4 { ALLY_LABEL_W } else { FLAG_LABEL_W };
            super::font::label(
                c,
                FLAG_LABELS[i],
                cx + CHECK_SIZE + 6,
                cy + 1,
                label_w,
                TEXT_SIZE,
                false,
                YELLOW,
            );
        }

        for (i, &cy) in SLIDER_YS.iter().enumerate() {
            let track_y = cy - SLIDER_H / 2;
            super::font::label(
                c,
                SLIDER_LABELS[i],
                SLIDER_LABEL_X,
                track_y + 4,
                SLIDER_LABEL_W,
                TEXT_SIZE,
                false,
                YELLOW,
            );
            c.outline(SLIDER_X0, track_y, SLIDER_TRACK_W, SLIDER_H, BORDER);
            let (value, t) = match i {
                0 => (cfg.speed, cfg.speed as f32 / super::MAX_SPEED as f32),
                1 => (
                    cfg.setup.credits,
                    slider_position(
                        cfg.setup.credits,
                        self.dialog.min_money,
                        self.dialog.max_money,
                    ),
                ),
                _ => (
                    cfg.setup.unit_count,
                    slider_position(
                        cfg.setup.unit_count,
                        self.dialog.min_unit_count,
                        self.dialog.max_unit_count,
                    ),
                ),
            };
            let gw = self.grip.as_ref().map(|g| g.w as i32).unwrap_or(10);
            let gx = slider_grip_x(t.clamp(0.0, 1.0), gw);
            if let Some(grip) = self.grip.as_ref() {
                let gh = grip.h as i32;
                c.blit(grip, gx - gw / 2, cy - gh / 2);
            } else {
                c.rect(gx - 5, cy - 6, 10, 12, YELLOW);
                c.outline(gx - 5, cy - 6, 10, 12, BORDER);
            }
            let label = if i == 0 {
                crate::config::speed_label(value)
            } else {
                value.to_string()
            };
            let vw = (SLIDER_VALUE_X1 - SLIDER_VALUE_X0)
                .max(super::font::line_width(&label, VALUE_SIZE) + 2);
            c.rect(SLIDER_VALUE_X0, track_y, vw, SLIDER_H, VALUE_BG);
            c.outline(SLIDER_VALUE_X0, track_y, vw, SLIDER_H, VALUE_EDGE);
            super::font::label(
                c,
                &label,
                SLIDER_VALUE_X0 + 1,
                track_y + 4,
                vw - 2,
                VALUE_SIZE,
                true,
                YELLOW,
            );
        }

        if let Some(open) = self.open {
            self.draw_dropdown(c, cfg, n, open, hover);
        }
    }

    /// Handle `move` / `down` / `up` / `right` in 800-space. Returns whether consumed.
    pub fn pointer(
        &mut self,
        action: &str,
        x: i32,
        y: i32,
        cfg: &mut Config,
        players: usize,
    ) -> bool {
        let n = seat_count(players);
        match action {
            "right" => {
                if self.open.is_some() {
                    self.open = None;
                    return true;
                }
                false
            }
            "up" => self.drag.take().is_some(),
            "move" => {
                if let Some(kind) = self.drag {
                    apply_slider(cfg, &self.dialog, kind, x);
                    return true;
                }
                false
            }
            "down" => self.pointer_down(x, y, cfg, n),
            _ => false,
        }
    }

    /// Clear temporary input state when leaving the form.
    pub fn close(&mut self) {
        self.open = None;
        self.drag = None;
        self.name = None;
    }

    fn pointer_down(&mut self, x: i32, y: i32, cfg: &mut Config, n: usize) -> bool {
        if !(0..PANEL_RIGHT).contains(&x) {
            if self.open.take().is_some() {
                return true;
            }
            return false;
        }

        if let Some(open) = self.open {
            if let Some(choice) = hit_dropdown_option(open, x, y, n, cfg.profile.as_str()) {
                apply_dropdown(cfg, open, choice, n);
                self.open = None;
                return true;
            }
            // Click outside the list closes; may still hit another control below.
            self.open = None;
        }

        if contains((x, y), NAME_RECT) {
            if let Some(name) = &mut self.name {
                name.click(x);
            } else {
                let mut name = Name::new(NAME_RECT, TEXT_SIZE, None);
                name.select_initial(&self.local_name);
                self.name = Some(name);
            }
            return true;
        }

        for (i, &(cx, cy)) in CHECK_POS.iter().enumerate() {
            if hit(x, y, cx, cy, CHECK_SIZE, CHECK_SIZE) {
                cfg.setup.flags[i] = !cfg.setup.flags[i];
                return true;
            }
        }

        for (i, &cy) in SLIDER_YS.iter().enumerate() {
            let track_y = cy - SLIDER_H / 2;
            if hit(x, y, SLIDER_X0, track_y, SLIDER_TRACK_W, SLIDER_H) {
                let kind = match i {
                    0 => SliderKind::Speed,
                    1 => SliderKind::Credits,
                    _ => SliderKind::Units,
                };
                apply_slider(cfg, &self.dialog, kind, x);
                self.drag = Some(kind);
                return true;
            }
        }

        for (row, &seat) in cfg.setup.rows[..n].iter().enumerate() {
            let ry = row_y(row);
            let active = seat_active(row, seat);

            if row > 0 && hit_col(x, y, COL_PLAYER, ry) {
                self.open = Some(OpenDrop {
                    row,
                    field: Field::Cpu,
                });
                return true;
            }
            if active && hit_col(x, y, COL_COUNTRY, ry) {
                self.open = Some(OpenDrop {
                    row,
                    field: Field::Country,
                });
                return true;
            }
            if active && hit_col(x, y, COL_COLOR, ry) {
                self.open = Some(OpenDrop {
                    row,
                    field: Field::Color,
                });
                return true;
            }
            if active && hit_col(x, y, COL_START, ry) {
                self.open = Some(OpenDrop {
                    row,
                    field: Field::Start,
                });
                return true;
            }
            if active && hit_col(x, y, COL_TEAM, ry) {
                self.open = Some(OpenDrop {
                    row,
                    field: Field::Team,
                });
                return true;
            }
        }

        // Consume leftover clicks inside the left panel so they do not fall through.
        x < PANEL_RIGHT
    }

    fn open_is(&self, row: usize, field: Field) -> bool {
        self.open == Some(OpenDrop { row, field })
    }

    fn draw_dropdown(
        &self,
        c: &mut Canvas,
        cfg: &Config,
        n: usize,
        open: OpenDrop,
        hover: (i32, i32),
    ) {
        let (x0, x1) = field_col(open.field);
        let options = dropdown_options(open.field, n, cfg.profile.as_str());
        let w = x1 - x0 + 1;
        let h = options as i32 * DROP_ITEM_H;
        let y0 = dropdown_y(open.row, h);
        c.labels.cover(x0, y0, w, h, c.w as i32);
        c.rect(x0, y0, w, h, DROP_BG);
        c.outline(x0, y0, w, h, BORDER);
        let color_n = n.min(8);
        let country_n = country_dropdown_len(cfg.profile.as_str());
        for i in 0..options {
            let iy = y0 + i as i32 * DROP_ITEM_H;
            let hot = hit(hover.0, hover.1, x0, iy, w, DROP_ITEM_H);
            if hot {
                c.rect(x0 + 1, iy + 1, w - 2, DROP_ITEM_H - 2, FILL_HOT);
            }
            match open.field {
                Field::Cpu => {
                    super::font::label(
                        c,
                        CPU_LABELS[i],
                        x0 + 4,
                        iy + 2,
                        w - 8,
                        TEXT_SIZE,
                        false,
                        YELLOW,
                    );
                }
                Field::Country => {
                    // Last row is always random chrome; earlier rows stay in-pool.
                    let show = if i + 1 >= country_n { 10 } else { i };
                    if let Some(img) = self.flags.get(show).and_then(|f| f.as_ref()) {
                        blit_fit(c, img, x0 + 2, iy + 1, 20, DROP_ITEM_H - 2);
                    }
                    super::font::label(
                        c,
                        COUNTRY_NAMES[show],
                        x0 + 26,
                        iy + 2,
                        w - 30,
                        TEXT_SIZE,
                        false,
                        YELLOW,
                    );
                }
                Field::Color => {
                    if i >= color_n {
                        super::font::label(
                            c,
                            "???",
                            x0 + 2,
                            iy + 2,
                            w - 4,
                            TEXT_SIZE,
                            true,
                            YELLOW,
                        );
                    } else {
                        draw_color_swatch(
                            c,
                            &self.palette,
                            i as u8,
                            x0 + 6,
                            iy + 3,
                            28,
                            DROP_ITEM_H - 6,
                        );
                    }
                }
                Field::Start => {
                    let text = if i == 0 { "???" } else { START_NUM[i.min(8)] };
                    super::font::label(c, text, x0 + 2, iy + 2, w - 4, TEXT_SIZE, true, YELLOW);
                }
                Field::Team => {
                    let text = if i == 0 { "-" } else { TEAM_NUM[i.min(4)] };
                    super::font::label(c, text, x0 + 2, iy + 2, w - 4, TEXT_SIZE, true, YELLOW);
                }
            }
        }
    }
}

const START_NUM: &[&str] = &["???", "1", "2", "3", "4", "5", "6", "7", "8"];
const TEAM_NUM: &[&str] = &["-", "1", "2", "3", "4"];

fn seat_count(players: usize) -> usize {
    players.clamp(2, 8)
}

fn row_y(row: usize) -> i32 {
    ROW0_Y + row as i32 * ROW_H
}

fn seat_active(row: usize, seat: Seat) -> bool {
    row == 0 || seat.cpu > 0
}

fn field_col(field: Field) -> (i32, i32) {
    match field {
        Field::Cpu => COL_PLAYER,
        Field::Country => COL_COUNTRY,
        Field::Color => COL_COLOR,
        Field::Start => COL_START,
        Field::Team => COL_TEAM,
    }
}

fn dropdown_options(field: Field, n: usize, profile: &str) -> usize {
    let seats = n.clamp(2, 8);
    match field {
        Field::Cpu => 4,
        // Concrete pool + shared random sentinel (RA2 omits Yuri).
        Field::Country => country_dropdown_len(profile),
        // TODO(compat): color list is seat-count capped only; taken-color filtering
        // (hide already-claimed swatches) is not ported yet.
        Field::Color => seats.min(8) + 1,
        // Random plus one start slot per player.
        Field::Start => seats + 1,
        // None plus teams 1..=min(4, seats).
        Field::Team => seats.min(4) + 1,
    }
}

fn dropdown_y(row: usize, list_h: i32) -> i32 {
    let below = row_y(row) + ROW_H;
    if below + list_h > DROP_FLOOR {
        (row_y(row) - list_h).max(HEADER_Y)
    } else {
        below
    }
}

fn start_label(start: u8) -> &'static str {
    START_NUM[start.min(8) as usize]
}

fn team_label(team: u8) -> &'static str {
    TEAM_NUM[team.min(4) as usize]
}

fn hit(x: i32, y: i32, rx: i32, ry: i32, rw: i32, rh: i32) -> bool {
    x >= rx && y >= ry && x < rx + rw && y < ry + rh
}

fn hit_col(x: i32, y: i32, col: (i32, i32), row_y: i32) -> bool {
    hit(x, y, col.0, row_y, col.1 - col.0 + 1, ROW_H)
}

fn hit_dropdown_option(
    open: OpenDrop,
    x: i32,
    y: i32,
    seats: usize,
    profile: &str,
) -> Option<usize> {
    let (x0, x1) = field_col(open.field);
    let n = dropdown_options(open.field, seats, profile);
    let w = x1 - x0 + 1;
    let h = n as i32 * DROP_ITEM_H;
    let y0 = dropdown_y(open.row, h);
    if !hit(x, y, x0, y0, w, h) {
        return None;
    }
    let idx = ((y - y0) / DROP_ITEM_H) as usize;
    if idx < n { Some(idx) } else { None }
}

fn draw_cell_border(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32) {
    c.outline(x, y, w, h, BORDER);
}

fn fill_if_hot(c: &mut Canvas, col: (i32, i32), y: i32, hover: (i32, i32), open: bool) {
    let w = col.1 - col.0 + 1;
    if open || hit_col(hover.0, hover.1, col, y) {
        c.rect(
            col.0 + 1,
            y + 1,
            w - 2,
            ROW_H - 2,
            if open { FILL_HOT } else { FILL },
        );
    }
}

fn draw_color_swatch(
    c: &mut Canvas,
    palette: &crate::art::SeatPalette,
    color: u8,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    if color >= 8 {
        // Random: striped hint.
        for i in 0..4 {
            let slice = w / 4;
            c.rect(x + i * slice, y, slice.max(1), h, palette.0[i as usize]);
        }
        c.outline(x, y, w, h, BORDER);
        return;
    }
    c.rect(x, y, w, h, palette.0[color as usize]);
    c.outline(x, y, w, h, BORDER);
}

fn blit_arrow_btn(
    c: &mut Canvas,
    rest: Option<&Image>,
    press: Option<&Image>,
    x: i32,
    y: i32,
    pressed: bool,
) {
    let img = if pressed {
        press.or(rest)
    } else {
        rest.or(press)
    };
    if let Some(img) = img {
        blit_fit(c, img, x, y, ARROW_BTN_W, ARROW_BTN_H);
    } else {
        // Procedural ~20×22 down chevron when chrome is missing.
        c.outline(x, y, ARROW_BTN_W, ARROW_BTN_H, BORDER);
        let cx = x + ARROW_BTN_W / 2;
        let top = y + 6;
        for dy in 0..7 {
            let half = dy;
            c.rect(cx - half, top + dy, half * 2 + 1, 1, RED_ARROW);
        }
    }
}

fn blit_fit(c: &mut Canvas, img: &Image, x: i32, y: i32, w: i32, h: i32) {
    if img.w == 0 || img.h == 0 || w <= 0 || h <= 0 {
        return;
    }
    let mut dw = img.w as i32;
    let mut dh = img.h as i32;
    if dw > w {
        dh = dh.saturating_mul(w) / dw.max(1);
        dw = w;
    }
    if dh > h {
        dw = dw.saturating_mul(h) / dh.max(1);
        dh = h;
    }
    dw = dw.max(1);
    dh = dh.max(1);
    let ox = x + (w - dw) / 2;
    let oy = y + (h - dh) / 2;
    blit_scaled(c, img, ox, oy, dw, dh);
}

fn blit_scaled(c: &mut Canvas, img: &Image, dst_x: i32, dst_y: i32, dst_w: i32, dst_h: i32) {
    if dst_w <= 0 || dst_h <= 0 || img.w == 0 || img.h == 0 {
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

fn slider_grip_x(t: f32, grip_w: i32) -> i32 {
    // Return grip center so blit left = center - gw/2 keeps the right edge ≤ 480.
    let gw = grip_w.max(1);
    let left_min = SLIDER_X0;
    let left_max = (SLIDER_GRIP_RIGHT - gw).max(left_min);
    let left = left_min + (t.clamp(0.0, 1.0) * (left_max - left_min) as f32).round() as i32;
    left + gw / 2
}

fn slider_position(value: u32, min: u32, max: u32) -> f32 {
    (value.clamp(min, max) - min) as f32 / (max - min).max(1) as f32
}

fn slider_value(x: i32, min: u32, max: u32, increment: u32) -> u32 {
    // Snap to the nearest legal value, including a possibly shorter last step.
    // Keep sub-step precision until the comparison, even for a full u32 range.
    let pixels = (SLIDER_X1 - SLIDER_X0) as u64;
    let distance = (x.clamp(SLIDER_X0, SLIDER_X1) - SLIDER_X0) as u64;
    let target = distance * u64::from(max - min);
    let step = pixels * u64::from(increment);
    let lower = target / step * step;
    let upper = (lower + step).min(pixels * u64::from(max - min));
    let nearest = if target - lower < upper - target {
        lower
    } else {
        upper
    };
    min + (nearest / pixels) as u32
}

fn apply_slider(cfg: &mut Config, mp: &MpDialog, kind: SliderKind, x: i32) {
    match kind {
        SliderKind::Speed => {
            cfg.speed = slider_value(x, 0, super::MAX_SPEED, 1);
        }
        SliderKind::Credits => {
            cfg.setup.credits = slider_value(x, mp.min_money, mp.max_money, mp.money_increment);
        }
        SliderKind::Units => {
            cfg.setup.unit_count = slider_value(x, mp.min_unit_count, mp.max_unit_count, 1);
        }
    }
}

fn apply_dropdown(cfg: &mut Config, open: OpenDrop, choice: usize, n: usize) {
    let row = open.row;
    if row >= 8 {
        return;
    }
    match open.field {
        Field::Cpu => {
            if row == 0 {
                return;
            }
            let prev = cfg.setup.rows[row].cpu;
            let cpu = choice.min(3) as u8;
            if cpu == 0 {
                // Closing an AI seat clears that player entirely.
                cfg.setup.rows[row] = Seat::default();
                return;
            }
            cfg.setup.rows[row].cpu = cpu;
            // Newly opened AI seat: random country/color/start, no team.
            if prev == 0 {
                cfg.setup.rows[row].country = 10;
                cfg.setup.rows[row].color = 8;
                cfg.setup.rows[row].start = 0;
                cfg.setup.rows[row].team = 0;
            }
        }
        Field::Country => {
            let country = country_from_dropdown(cfg.profile.as_str(), choice);
            cfg.setup.rows[row].country = country;
            if row == 0 {
                // Korea (8) is Allied; only Yuri (9) is side 2.
                cfg.faction = faction_for_country(country);
            }
        }
        Field::Color => {
            let color_n = n.min(8);
            let color = if choice >= color_n {
                8
            } else {
                choice.min(7) as u8
            };
            assign_color(cfg, row, color, n);
        }
        Field::Start => {
            let start = if choice == 0 { 0 } else { choice.min(n) as u8 };
            assign_start(cfg, row, start, n);
        }
        Field::Team => {
            let max_team = n.min(4);
            cfg.setup.rows[row].team = choice.min(max_team) as u8;
        }
    }
}

fn assign_color(cfg: &mut Config, row: usize, color: u8, n: usize) {
    // TODO(compat): occupied-color swap is a partial stand-in. Full replacement
    // needs taken-color option filtering plus the recorded swap/pick rules.
    if color < 8 {
        if let Some(other) = find_color_owner(cfg, color, row, n) {
            let prev = cfg.setup.rows[row].color;
            cfg.setup.rows[other].color = prev;
        }
    }
    cfg.setup.rows[row].color = color;
}

fn assign_start(cfg: &mut Config, row: usize, start: u8, n: usize) {
    if start > 0 {
        if let Some(other) = find_start_owner(cfg, start, row, n) {
            let prev = cfg.setup.rows[row].start;
            cfg.setup.rows[other].start = prev;
        }
    }
    cfg.setup.rows[row].start = start;
}

fn find_color_owner(cfg: &Config, color: u8, except: usize, n: usize) -> Option<usize> {
    for (i, &seat) in cfg.setup.rows[..n].iter().enumerate() {
        if i == except {
            continue;
        }
        if seat_active(i, seat) && seat.color == color {
            return Some(i);
        }
    }
    None
}

fn find_start_owner(cfg: &Config, start: u8, except: usize, n: usize) -> Option<usize> {
    for (i, &seat) in cfg.setup.rows[..n].iter().enumerate() {
        if i == except {
            continue;
        }
        if seat_active(i, seat) && seat.start == start {
            return Some(i);
        }
    }
    None
}

pub(crate) fn load_pcx(lib: &Library, name: &str) -> Option<Image> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    let pcx = Pcx::parse(&bytes).ok()?;
    Some(Image::new(pcx.width, pcx.height, pcx.rgba))
}

fn load_shp_frame(lib: &Library, shp_name: &str, pal_name: &str, index: usize) -> Option<Image> {
    if !lib.has(shp_name) || !lib.has(pal_name) {
        return None;
    }
    let shp_bytes = lib.read(shp_name).ok()?;
    let pal_bytes = lib.read(pal_name).ok()?;
    let shp = Shp::parse(&shp_bytes).ok()?;
    let pal = Palette::parse(&pal_bytes).ok()?;
    let fr = shp.frame(index).ok()?;
    let w = shp.width.max(1);
    let h = shp.height.max(1);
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
            let i = (dy as usize * w + dx as usize) * 4;
            pixels[i..i + 4].copy_from_slice(&rgba);
        }
    }
    Some(Image::new(w, h, pixels))
}

fn make_red_arrow() -> Image {
    let w = ARROW_BTN_W as usize;
    let h = ARROW_BTN_H as usize;
    let mut pixels = vec![0u8; w * h * 4];
    // Thin silver frame + red down chevron approximating dnarrowr.pcx.
    for x in 0..w {
        put_px(&mut pixels, w, x, 0, BORDER);
        put_px(&mut pixels, w, x, h - 1, BORDER);
    }
    for y in 1..h - 1 {
        put_px(&mut pixels, w, 0, y, BORDER);
        put_px(&mut pixels, w, w - 1, y, BORDER);
    }
    let cx = w / 2;
    let top = 6usize;
    for dy in 0..7 {
        let half = dy;
        let x0 = cx.saturating_sub(half);
        let x1 = (cx + half).min(w - 2);
        for x in x0..=x1 {
            put_px(&mut pixels, w, x, top + dy, RED_ARROW);
        }
    }
    Image::new(w, h, pixels)
}

fn put_px(pixels: &mut [u8], w: usize, x: usize, y: usize, c: [u8; 4]) {
    let i = (y * w + x) * 4;
    if i + 4 <= pixels.len() {
        pixels[i..i + 4].copy_from_slice(&c);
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
            "rera21-setup-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_pcx(r: u8, g: u8, b: u8) -> Vec<u8> {
        const HDR: usize = 128;
        let mut header = vec![0u8; HDR];
        header[0] = 0x0A;
        header[1] = 5;
        header[2] = 1;
        header[3] = 8;
        header[8..10].copy_from_slice(&1u16.to_le_bytes()); // xmax = 1 → width 2
        header[10..12].copy_from_slice(&1u16.to_le_bytes());
        header[65] = 1;
        header[66..68].copy_from_slice(&2u16.to_le_bytes());
        let mut body = vec![1u8, 1u8, 1u8, 1u8];
        let mut out = header;
        out.append(&mut body);
        out.push(0x0C);
        let mut pal = vec![0u8; 768];
        pal[0..3].copy_from_slice(&[255, 0, 255]); // magenta key
        pal[3..6].copy_from_slice(&[r, g, b]);
        out.extend_from_slice(&pal);
        out
    }

    fn open_lib(root: &Path) -> Library {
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
        for name in FLAG_FILES {
            write_bytes(&root.join(name), &sample_pcx(20, 40, 200));
        }
        write_bytes(&root.join("cce_i.pcx"), &sample_pcx(40, 200, 40));
        write_bytes(&root.join("cue_i.pcx"), &sample_pcx(80, 80, 80));
        write_bytes(&root.join("trakgrip.pcx"), &sample_pcx(220, 200, 40));
        write_bytes(&root.join("dnarrowr.pcx"), &sample_pcx(220, 24, 24));
        write_bytes(&root.join("dnarrowp.pcx"), &sample_pcx(180, 16, 16));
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

    fn logic_canvas() -> Canvas {
        Canvas {
            labels: Default::default(),
            w: 800,
            h: 600,
            pixels: vec![0; 800 * 600 * 4],
        }
    }

    #[test]
    fn loose_map_title_is_displayed_without_changing_the_load_path() {
        let root = temp_root("loose-map");
        let mut cfg = base_cfg(&root);
        cfg.map = "pass.mpr".into();
        write_bytes(
            &root.join(&cfg.map),
            "[Map]\nSize=0,0,2,3\nLocalSize=0,0,2,3\nTheater=TEMPERATE\n[Basic]\nName=雪山隘口 (4)\n".as_bytes(),
        );
        let lib = open_lib(&root);
        let catalog = crate::menu::maps::Catalog::new(&lib, &cfg);
        assert_eq!(catalog.name(false), "pass.mpr");
        assert_eq!(catalog.display_label(false), "雪山隘口 (4)");
        let (_, _, title) = crate::menu::maps::load_preview(&lib, &cfg.map, None);
        let label = |cfg: &Config, name| {
            crate::menu::battlefield_label(&lib, cfg, &Default::default(), name)
        };
        assert_eq!(label(&cfg, title.as_deref()), "雪山隘口 (4)");
        cfg.campaign = true;
        assert_eq!(label(&cfg, title.as_deref()), label(&cfg, None));
        assert_eq!(cfg.map, "pass.mpr");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn setup_and_battle_share_the_local_name_without_importing_asset_identity() {
        let root = temp_root("local-name");
        write_bytes(
            &root.join("ra2md.ini"),
            b"[MultiPlayer]\nHandle=Imported Asset Player\n",
        );
        let lib = open_lib(&root);
        let cfg = base_cfg(&root);
        let panel = Panel::new(&lib);
        let mut hud = crate::hud::Hud::default();
        hud.configure_panel(&lib, &cfg, None);
        assert_ne!(panel.local_name, "Imported Asset Player");
        assert_eq!(hud.skirmish_player_name(0), panel.local_name);
        assert_ne!(hud.skirmish_player_name(1), panel.local_name);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dropdown_country_and_color_conflict_write_config() {
        let root = temp_root("country-color");
        let lib = open_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut panel = Panel::new(&lib);
        assert!(panel.flags[0].is_some());
        assert!(panel.check_on.is_some());
        assert!(panel.grip.is_some());
        assert!(panel.arrow.is_some());
        assert!(panel.arrow_press.is_some());
        assert_eq!(CPU_LABELS[1], "簡單的敵人");
        assert_eq!(FLAG_LABELS[4], "於盟友建造場旁建造");
        assert_eq!(SLIDER_LABELS[2], "部隊數");

        // Open country dropdown on human row and pick Russia (index 4).
        let cy = row_y(0);
        assert!(panel.pointer("down", COL_COUNTRY.0 + 8, cy + 4, &mut cfg, 4));
        assert!(panel.open.is_some());
        let country_h = dropdown_options(Field::Country, 4, "yuri") as i32 * DROP_ITEM_H;
        let country_y0 = dropdown_y(0, country_h);
        let opt_y = country_y0 + 4 * DROP_ITEM_H + 2;
        assert!(panel.pointer("down", COL_COUNTRY.0 + 8, opt_y, &mut cfg, 4));
        assert_eq!(cfg.setup.rows[0].country, 4);
        assert_eq!(cfg.faction, 1);
        assert!(panel.open.is_none());

        // Seat1 takes color 0 while human already has 0 → human is swapped away.
        // With 4 players the color list is 4 swatches + ???.
        cfg.setup.rows[0].color = 0;
        cfg.setup.rows[1].color = 8;
        assert!(panel.pointer("down", COL_COLOR.0 + 4, row_y(1) + 4, &mut cfg, 4));
        let color_h = dropdown_options(Field::Color, 4, "yuri") as i32 * DROP_ITEM_H;
        let color_y0 = dropdown_y(1, color_h);
        assert!(panel.pointer("down", COL_COLOR.0 + 4, color_y0 + 2, &mut cfg, 4));
        assert_eq!(cfg.setup.rows[1].color, 0);
        assert_ne!(cfg.setup.rows[0].color, 0);

        // Start conflict swaps (??? + 1..=4 → index 3 is start 3).
        cfg.setup.rows[0].start = 3;
        cfg.setup.rows[1].start = 0;
        assert!(panel.pointer("down", COL_START.0 + 4, row_y(1) + 4, &mut cfg, 4));
        let start_h = dropdown_options(Field::Start, 4, "yuri") as i32 * DROP_ITEM_H;
        let start_y0 = dropdown_y(1, start_h);
        assert!(panel.pointer(
            "down",
            COL_START.0 + 4,
            start_y0 + 3 * DROP_ITEM_H + 2,
            &mut cfg,
            4
        ));
        assert_eq!(cfg.setup.rows[1].start, 3);
        assert_eq!(cfg.setup.rows[0].start, 0);

        // Player-count caps: 2 seats → 3 color choices, 3 starts, 3 teams.
        assert_eq!(dropdown_options(Field::Color, 2, "yuri"), 3);
        assert_eq!(dropdown_options(Field::Start, 2, "yuri"), 3);
        assert_eq!(dropdown_options(Field::Team, 2, "yuri"), 3);
        assert_eq!(dropdown_options(Field::Color, 8, "yuri"), 9);
        assert_eq!(dropdown_options(Field::Start, 8, "yuri"), 9);
        assert_eq!(dropdown_options(Field::Team, 8, "yuri"), 5);
        assert_eq!(dropdown_options(Field::Country, 4, "yuri"), 11);
        assert_eq!(dropdown_options(Field::Country, 4, "ra2"), 10);

        // Grip right edge never past 480; runtime paint must fit "10000" in the value box.
        let gx = slider_grip_x(1.0, 10);
        assert!(gx - 5 + 10 <= SLIDER_GRIP_RIGHT);
        cfg.setup.credits = 10_000;
        let mut value_canvas = logic_canvas();
        panel.draw(&mut value_canvas, &cfg, 4, (0, 0));
        let credit_label = format!("{}", cfg.setup.credits);
        assert_eq!(credit_label.as_str(), "10000");
        let value_inner = SLIDER_VALUE_X1 - SLIDER_VALUE_X0 - 2;
        assert!(value_inner >= (credit_label.len() as i32) * 9);
        let track_y = SLIDER_YS[1] - SLIDER_H / 2;
        let mut lit = 0usize;
        for y in (track_y + 1)..(track_y + SLIDER_H - 1) {
            for x in (SLIDER_VALUE_X0 + 1)..(SLIDER_VALUE_X1 - 1) {
                let i = (y as usize * value_canvas.w + x as usize) * 4;
                // Glyphs may alpha-blend onto VALUE_BG; accept bright yellow-ish ink.
                if value_canvas.pixels[i] > 180 && value_canvas.pixels[i + 1] > 120 {
                    lit += 1;
                }
            }
        }
        assert!(lit > 20, "max-credit digits must paint into the value box");

        panel.close();
        assert!(panel.open.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skirmish_sliders_follow_profile_bounds_and_retain_player_choices() {
        let root = temp_root("dialog");
        write_bytes(
            &root.join("rules.ini"),
            b"[MultiplayerDialogSettings]\nMaxUnitCount=2\n",
        );
        write_bytes(
            &root.join("rulesmd.ini"),
            b"[MultiplayerDialogSettings]\nMinUnitCount=8\nUnitCount=320\nMaxUnitCount=512\n\
              MinMoney=2000\nMoney=13750\nMaxMoney=22000\nMoneyIncrement=250\n",
        );
        let lib = open_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut panel = Panel::new(&lib);
        panel.prepare(&mut cfg, &[]);
        assert_eq!((cfg.setup.unit_count, cfg.setup.credits), (320, 13_750));
        let mid = (SLIDER_X0 + SLIDER_X1) / 2;
        for (x, count, money) in [
            (SLIDER_X0, 8, 2_000),
            (mid, 260, 12_000),
            (SLIDER_X1, 512, 22_000),
        ] {
            for y in [SLIDER_YS[1], SLIDER_YS[2]] {
                assert!(panel.pointer("down", x, y, &mut cfg, 2));
                assert!(panel.pointer("up", x, y, &mut cfg, 2));
            }
            assert_eq!((cfg.setup.unit_count, cfg.setup.credits), (count, money));
        }
        assert_eq!(slider_position(260, 8, 512), 0.5);
        assert!(panel.pointer("down", SLIDER_X0, SLIDER_YS[1], &mut cfg, 2));
        assert!(panel.pointer("move", SLIDER_X0 + 1, SLIDER_YS[1], &mut cfg, 2));
        assert!(panel.pointer("up", SLIDER_X0 + 1, SLIDER_YS[1], &mut cfg, 2));
        let mut reopened = Panel::new(&lib);
        reopened.prepare(&mut cfg, &[]);
        assert_eq!((cfg.setup.unit_count, cfg.setup.credits), (512, 2_250));
        let rows = map_dialog(b"[multiplayerdialogsettings]\nMaxUnitCount=48\n").unwrap();
        reopened.prepare(&mut cfg, &rows);
        assert_eq!((cfg.setup.unit_count, cfg.setup.credits), (48, 2_250));
        let mut restored = base_cfg(&root);
        restored.setup.unit_count = 299;
        restored.setup.credits = 8_000;
        restored.setup.seed = Some(17);
        restored.speed = 7;
        reopened.prepare(&mut restored, &[]);
        assert_eq!(
            (restored.setup.unit_count, restored.setup.credits),
            (299, 8_000)
        );
        assert_eq!((restored.setup.seed, restored.speed), (Some(17), 7));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skirmish_sliders_handle_zero_fixed_and_wide_ranges() {
        let classic = dialog_rules(None, &[]);
        assert_eq!((classic.unit_count, classic.money_increment), (10, 1_000));
        let rows = map_dialog(
            b"[MultiplayerDialogSettings]\nUnitCount=0\nMaxUnitCount=0\n\
              MinMoney=8000\nMaxMoney=5000\nMoneyIncrement=0\n",
        )
        .unwrap();
        let mp = dialog_rules(Some(&[]), &rows);
        assert_eq!((mp.unit_count, mp.max_unit_count), (0, 0));
        assert_eq!(
            (mp.min_money, mp.max_money, mp.money_increment),
            (8_000, 8_000, 1)
        );
        assert_eq!(slider_position(0, 0, 0), 0.0);
        assert_eq!(slider_value(SLIDER_X1, 0, 0, 1), 0);
        assert_eq!(slider_value(SLIDER_X1, 100, 550, 200), 550);
        assert_eq!(slider_value(i32::MIN, 10, u32::MAX, 1), 10);
        assert_eq!(slider_value(i32::MAX, 10, u32::MAX, 1), u32::MAX);
        assert_eq!(slider_value(SLIDER_X1, 10, u32::MAX, u32::MAX), u32::MAX);
    }

    #[test]
    fn checkboxes_and_sliders_update_unique_config() {
        let root = temp_root("checks-sliders");
        let lib = open_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut panel = Panel::new(&lib);
        assert_eq!(cfg.setup.flags, [true, true, true, false, true]);

        let (cx, cy) = CHECK_POS[3];
        assert!(panel.pointer("down", cx + 2, cy + 2, &mut cfg, 2));
        assert_eq!(cfg.setup.flags, [true; 5]);

        let (cx, cy) = CHECK_POS[0];
        assert!(panel.pointer("down", cx + 2, cy + 2, &mut cfg, 2));
        assert!(!cfg.setup.flags[0]);
        let (cx, cy) = CHECK_POS[4];
        assert!(panel.pointer("down", cx + 2, cy + 2, &mut cfg, 2));
        assert!(!cfg.setup.flags[4]);

        // Click left end of speed track → 0; drag to right → 9; release past edge keeps max.
        assert!(panel.pointer("down", SLIDER_X0, SLIDER_YS[0], &mut cfg, 2));
        assert_eq!(cfg.speed, 0);
        assert!(panel.pointer("move", SLIDER_X1, SLIDER_YS[0], &mut cfg, 2));
        assert_eq!(cfg.speed, 9);
        assert!(panel.pointer("move", SLIDER_X1 + 40, SLIDER_YS[0] - 80, &mut cfg, 2));
        assert_eq!(cfg.speed, 9);
        assert!(panel.pointer("up", SLIDER_X1 + 40, SLIDER_YS[0] - 80, &mut cfg, 2));
        assert!(panel.drag.is_none());
        assert_eq!(cfg.speed, 9);

        // Inclusive ends: click SLIDER_X0 / SLIDER_X1 directly for min / max credits.
        assert!(panel.pointer("down", SLIDER_X0, SLIDER_YS[1], &mut cfg, 2));
        assert_eq!(cfg.setup.credits, 5_000);
        assert!(panel.pointer("up", SLIDER_X0, SLIDER_YS[1], &mut cfg, 2));
        assert!(panel.pointer("down", SLIDER_X1, SLIDER_YS[1], &mut cfg, 2));
        assert_eq!(cfg.setup.credits, 10_000);
        assert!(panel.pointer("up", SLIDER_X1, SLIDER_YS[1], &mut cfg, 2));

        assert!(panel.pointer("down", SLIDER_X0, SLIDER_YS[2], &mut cfg, 2));
        assert_eq!(cfg.setup.unit_count, 0);
        assert!(panel.pointer("up", SLIDER_X0, SLIDER_YS[2], &mut cfg, 2));
        assert!(panel.pointer("down", SLIDER_X1, SLIDER_YS[2], &mut cfg, 2));
        assert_eq!(cfg.setup.unit_count, 10);
        assert!(panel.pointer("up", SLIDER_X1, SLIDER_YS[2], &mut cfg, 2));
        assert!(panel.drag.is_none());

        let mut canvas = logic_canvas();
        panel.draw(&mut canvas, &cfg, 4, (COL_COUNTRY.0 + 2, row_y(0) + 2));
        assert_eq!(canvas.w, 800);
        assert_eq!(canvas.h, 600);

        // AI difficulty dropdown on seat 1.
        assert!(panel.pointer("down", COL_PLAYER.0 + 4, row_y(1) + 4, &mut cfg, 4));
        assert!(panel.pointer(
            "down",
            COL_PLAYER.0 + 4,
            row_y(1) + ROW_H + 3 * DROP_ITEM_H + 2,
            &mut cfg,
            4
        ));
        assert_eq!(cfg.setup.rows[1].cpu, 3);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ai_slot_close_reopen_resets_start_after_player_takes_old_point() {
        let root = temp_root("ai-close-reopen");
        let lib = open_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut panel = Panel::new(&lib);

        // Seat 1 starts open with a fixed start that the human can later claim.
        cfg.setup.rows[1].cpu = 2;
        cfg.setup.rows[1].country = 4;
        cfg.setup.rows[1].color = 1;
        cfg.setup.rows[1].start = 3;
        cfg.setup.rows[1].team = 2;

        // Close AI slot → player cleared.
        assert!(panel.pointer("down", COL_PLAYER.0 + 4, row_y(1) + 4, &mut cfg, 4));
        let cpu_h = dropdown_options(Field::Cpu, 4, "yuri") as i32 * DROP_ITEM_H;
        let cpu_y0 = dropdown_y(1, cpu_h);
        assert!(panel.pointer("down", COL_PLAYER.0 + 4, cpu_y0 + 2, &mut cfg, 4));
        assert_eq!(cfg.setup.rows[1], Seat::default());

        // Human occupies the old start point while the AI seat is closed.
        cfg.setup.rows[0].start = 3;
        assert_eq!(cfg.setup.rows[1].start, 0);

        // Reopen as medium: random country/color/start, no team — no start clash.
        assert!(panel.pointer("down", COL_PLAYER.0 + 4, row_y(1) + 4, &mut cfg, 4));
        assert!(panel.pointer(
            "down",
            COL_PLAYER.0 + 4,
            cpu_y0 + 2 * DROP_ITEM_H + 2,
            &mut cfg,
            4
        ));
        assert_eq!(cfg.setup.rows[1].cpu, 2);
        assert_eq!(cfg.setup.rows[1].country, 10);
        assert_eq!(cfg.setup.rows[1].color, 8);
        assert_eq!(cfg.setup.rows[1].start, 0);
        assert_eq!(cfg.setup.rows[1].team, 0);
        assert_eq!(cfg.setup.rows[0].start, 3);
        assert!(find_start_owner(&cfg, 3, 0, 4).is_none());

        // Korea (country=8) is Allied, not Yuri.
        apply_dropdown(
            &mut cfg,
            OpenDrop {
                row: 0,
                field: Field::Country,
            },
            8,
            4,
        );
        assert_eq!(cfg.setup.rows[0].country, 8);
        assert_eq!(cfg.faction, 0);
        apply_dropdown(
            &mut cfg,
            OpenDrop {
                row: 0,
                field: Field::Country,
            },
            9,
            4,
        );
        assert_eq!(cfg.setup.rows[0].country, 9);
        assert_eq!(cfg.faction, 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ai_slot_difficulty_change_keeps_other_options() {
        let root = temp_root("ai-difficulty-keep");
        let lib = open_lib(&root);
        let mut cfg = base_cfg(&root);
        let mut panel = Panel::new(&lib);

        cfg.setup.rows[1] = Seat {
            cpu: 1,
            country: 5,
            color: 3,
            start: 2,
            team: 1,
        };

        // Change easy → hard; country/color/start/team stay put.
        assert!(panel.pointer("down", COL_PLAYER.0 + 4, row_y(1) + 4, &mut cfg, 4));
        let cpu_h = dropdown_options(Field::Cpu, 4, "yuri") as i32 * DROP_ITEM_H;
        let cpu_y0 = dropdown_y(1, cpu_h);
        assert!(panel.pointer(
            "down",
            COL_PLAYER.0 + 4,
            cpu_y0 + 3 * DROP_ITEM_H + 2,
            &mut cfg,
            4
        ));
        assert_eq!(cfg.setup.rows[1].cpu, 3);
        assert_eq!(cfg.setup.rows[1].country, 5);
        assert_eq!(cfg.setup.rows[1].color, 3);
        assert_eq!(cfg.setup.rows[1].start, 2);
        assert_eq!(cfg.setup.rows[1].team, 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ra2_country_pool_hides_yuri_for_human_and_ai() {
        let root = temp_root("ra2-country-pool");
        let lib = open_lib(&root);
        let mut cfg = base_cfg(&root);
        cfg.profile = "ra2".into();
        let mut panel = Panel::new(&lib);

        assert_eq!(dropdown_options(Field::Country, 4, "ra2"), 10);
        assert_eq!(COUNTRY_NAMES[9], "尤里");
        assert_eq!(COUNTRY_NAMES[10], "???");

        // Human: last RA2 option is random sentinel 10, never Yuri index 9.
        let country_h = dropdown_options(Field::Country, 4, "ra2") as i32 * DROP_ITEM_H;
        let country_y0 = dropdown_y(0, country_h);
        assert!(panel.pointer("down", COL_COUNTRY.0 + 8, row_y(0) + 4, &mut cfg, 4));
        assert!(panel.pointer(
            "down",
            COL_COUNTRY.0 + 8,
            country_y0 + 9 * DROP_ITEM_H + 2,
            &mut cfg,
            4
        ));
        assert_eq!(cfg.setup.rows[0].country, RANDOM_COUNTRY);
        assert_eq!(cfg.faction, 0);
        assert!(seat_country_valid("ra2", cfg.setup.rows[0].country));
        assert_eq!(country_display_index("ra2", cfg.setup.rows[0].country), 10);
        assert_eq!(
            COUNTRY_NAMES[country_display_index("ra2", cfg.setup.rows[0].country)],
            "???"
        );

        // Korea (index 8) stays Allied on RA2; there is no 9th concrete country.
        apply_dropdown(
            &mut cfg,
            OpenDrop {
                row: 0,
                field: Field::Country,
            },
            8,
            4,
        );
        assert_eq!(cfg.setup.rows[0].country, 8);
        assert_eq!(cfg.faction, 0);
        assert_eq!(country_display_index("ra2", 8), 8);
        assert_eq!(COUNTRY_NAMES[8], "韓國");

        // AI seat uses the same pool: last click writes RANDOM_COUNTRY.
        assert!(panel.pointer("down", COL_COUNTRY.0 + 8, row_y(1) + 4, &mut cfg, 4));
        let ai_y0 = dropdown_y(1, country_h);
        assert!(panel.pointer(
            "down",
            COL_COUNTRY.0 + 8,
            ai_y0 + 9 * DROP_ITEM_H + 2,
            &mut cfg,
            4
        ));
        assert_eq!(cfg.setup.rows[1].country, RANDOM_COUNTRY);
        assert!(seat_country_valid("ra2", cfg.setup.rows[1].country));

        // Out-of-pool Yuri index must not paint as Yuri under RA2.
        cfg.setup.rows[0].country = 9;
        assert_eq!(country_display_index("ra2", 9), 10);
        assert_eq!(COUNTRY_NAMES[country_display_index("ra2", 9)], "???");

        let _ = fs::remove_dir_all(&root);
    }
}
