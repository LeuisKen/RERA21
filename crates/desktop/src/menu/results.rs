//! Skirmish standings on the same logical canvas as the rest of the shell.
mod pager;

use super::{
    Canvas, Config, LOGIC_H, LOGIC_W, Library, RailNav, Skin, clear_logic, font, present_logic,
    rail_row_at, setup, to_logic, ui_ticks,
};
use crate::{canvas::Image, library::ProfileId};
use pager::Pager;
use rera21_match::battle::SkirmishResult;
use rera21_profiles::seats::{COMPACT_ROWS, row_for_side};
use std::time::Instant;

const YELLOW: [u8; 4] = [255, 255, 0, 255];
const COL_RIGHT: [i32; 4] = [288, 370, 452, 530];
const FONTSIZE: u32 = 15;
/// Left edge and width of the player name, alone or behind a seat number.
const COL_NAME: (i32, i32) = (99, 113);
const COL_SEAT_NAME: (i32, i32) = (151, 89);
const INK: [u8; 4] = [240, 224, 184, 255];
const OWN_FILL: [u8; 4] = [139, 19, 11, 170];
const OWN_EDGE: [u8; 4] = [255, 174, 33, 255];

struct Line {
    player: String,
    color: [u8; 4],
    fields: [String; 4],
    /// Lobby seat, counted from one.
    seat: Option<usize>,
    own: bool,
}

impl Line {
    /// Seat number and colour swatch, over a highlight for the local player.
    /// Some of the 160 colours are too dark for text. Returns the text colour.
    fn draw_seat(&self, c: &mut Canvas, y: i32) -> [u8; 4] {
        let ink = if self.own { YELLOW } else { INK };
        if self.own {
            c.rect(96, y - 6, 437, 27, OWN_FILL);
            c.outline(96, y - 6, 437, 27, OWN_EDGE);
        }
        let seat = self
            .seat
            .map_or_else(|| "---".to_owned(), |n| format!("{n:03}"));
        font::label(c, &seat, 99, y, 32, FONTSIZE, false, ink);
        c.rect(134, y + 1, 12, 13, self.color);
        c.outline(134, y + 1, 12, 13, [0, 0, 0, 255]);
        ink
    }
}

/// The classic table identifies players by colour alone. That no longer works
/// once a seat beyond the first eight takes part.
fn needs_seat_numbers(standings: &[SkirmishResult]) -> bool {
    standings
        .iter()
        .any(|r| row_for_side(r.side).is_none_or(|row| row >= COMPACT_ROWS))
}

/// The classic dialog shades a single rectangle around the populated
/// controls. The expansion uses one background image per row instead.
enum ScoreTable {
    Classic,
    Strips(Vec<Option<Image>>),
}

impl ScoreTable {
    fn player_y(&self, n: usize) -> i32 {
        let n = n as i32;
        match self {
            Self::Classic => 204 + (n * 65 + 1) / 2,
            Self::Strips(_) => 196 + (n * 110 + 1) / 3,
        }
    }

    fn draw(&self, canvas: &mut Canvas, players: usize) {
        match self {
            Self::Classic => {
                let bottom = self.player_y(players.saturating_sub(1)) + FONTSIZE as i32 + 9;
                canvas.rect(95, 113, 439, bottom - 113, [0, 0, 0, 159]);
            }
            Self::Strips(strips) => {
                for (n, bar) in strips.iter().enumerate() {
                    if let Some(bar) = bar {
                        canvas.blit(bar, 95, 115 + (n as i32 * 110 + 1) / 3);
                    }
                }
            }
        }
    }
}

pub(crate) struct Results {
    skin: Skin,
    table: ScoreTable,
    lines: Vec<Line>,
    numbered: bool,
    /// Own seat and rank for the bottom strip. Empty in the classic table.
    summary: String,
    time: String,
    logic: Canvas,
    pub(crate) rail: ScoreRail,
}

pub(super) const CONTINUE_ROW: usize = 8;

/// Each score screen uses the same rail with a single button, plus the page
/// buttons of a long table. The two slide cues belong to the first presented
/// frame of their respective phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Entering,
    Moving,
    Opened,
    Open,
    Exiting,
    Gone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Enter,
    Ready,
    Leave,
}

#[derive(Default)]
pub(crate) struct ScoreRail {
    origin: Option<Instant>,
    phase: Phase,
    started: Option<u128>,
    pub(super) pressed: bool,
    pager: Pager,
}

pub(super) struct Frame {
    pub(super) stage: Stage,
    pub(super) nav: RailNav,
    pub(super) open_ms: Option<u128>,
    pub(super) closing_ticks: Option<u32>,
}

impl ScoreRail {
    pub(crate) fn resume_after_hide(&mut self, hidden_at: Instant, now: Instant) {
        if let Some(origin) = &mut self.origin {
            *origin += now.saturating_duration_since(hidden_at.max(*origin));
        }
    }

    pub(crate) fn transitioning(&self) -> bool {
        self.phase != Phase::Ready
    }

    pub(crate) fn cancel_press(&mut self) {
        self.pressed = false;
        self.pager.cancel();
    }

    /// Signal the click sound on press. Only a matching release starts the exit.
    pub(crate) fn pointer(&mut self, action: &str, x: i32, y: i32) -> bool {
        if self.transitioning() {
            return false;
        }
        let paging = self.pager.pointer(action, x, y);
        let held = self.pressed;
        if continue_press(&mut self.pressed, action, x, y) {
            self.proceed();
        }
        paging || (!held && self.pressed)
    }

    pub(crate) fn proceed(&mut self) -> bool {
        if self.transitioning() {
            return false;
        }
        self.cancel_press();
        self.phase = Phase::Leave;
        self.started = None;
        true
    }

    pub(super) fn frame(&mut self, now: Instant, animated: bool) -> Frame {
        let origin = *self.origin.get_or_insert(now);
        let elapsed_ms = now.saturating_duration_since(origin).as_millis();
        let first = self.started.is_none();
        let start = *self.started.get_or_insert(elapsed_ms);
        let ticks = ui_ticks(elapsed_ms.saturating_sub(start));
        let leaving = self.phase == Phase::Leave;
        let stage = if self.phase == Phase::Ready {
            Stage::Open
        } else if !animated || ticks >= super::NAV_TICKS {
            if leaving {
                Stage::Gone
            } else {
                self.phase = Phase::Ready;
                self.started = Some(elapsed_ms);
                Stage::Opened
            }
        } else if !first {
            Stage::Moving
        } else if leaving {
            Stage::Exiting
        } else {
            Stage::Entering
        };
        let open = self.phase == Phase::Ready;
        let nav = RailNav {
            elapsed_ms,
            slide: (animated && !open).then_some(super::Slide { ticks, leaving }),
            show_labels: open,
            show_title: open,
            ..RailNav::default()
        };
        Frame {
            stage,
            nav,
            open_ms: self
                .started
                .filter(|_| open)
                .map(|at| elapsed_ms.saturating_sub(at)),
            closing_ticks: leaving.then_some(ticks),
        }
    }
}

fn clock(elapsed: u32) -> String {
    format!(
        "時間:{:02}:{:02}:{:02}",
        elapsed / 3600,
        elapsed / 60 % 60,
        elapsed % 60
    )
}

fn aligned(canvas: &mut Canvas, text: &str, right: i32, y: i32, color: [u8; 4]) {
    let width = font::line_width(text, FONTSIZE);
    font::label(
        canvas,
        text,
        right - width,
        y,
        width + 1,
        FONTSIZE,
        false,
        color,
    );
}

fn continue_press(pressed: &mut bool, action: &str, x: i32, y: i32) -> bool {
    let (x, y) = to_logic(x, y);
    let hit = rail_row_at(x, y) == Some(CONTINUE_ROW);
    match action {
        "down" => *pressed = hit,
        "right" => *pressed = false,
        "up" => return std::mem::take(pressed) && hit,
        _ => {}
    }
    false
}

impl Results {
    pub(crate) fn new(
        lib: &Library,
        cfg: &Config,
        hud: &crate::hud::Hud,
        elapsed: u32,
        standings: &[SkirmishResult],
    ) -> Self {
        let stem = match cfg.faction {
            1 => "mpsscrn",
            2 => "mpyscrn",
            _ => "mpascrn",
        };
        let numbered = needs_seat_numbers(standings);

        let lines: Vec<_> = standings
            .iter()
            .map(|r| {
                let color = hud.seat_ink(r.side);
                Line {
                    player: hud.skirmish_player_name(r.side).to_owned(),
                    color: color.unwrap_or(YELLOW),
                    fields: [r.killed, r.lost, r.built, r.score].map(|n| n.to_string()),
                    seat: row_for_side(r.side).map(|row| row + 1),
                    own: r.side == 0,
                }
            })
            .collect();
        let own = lines.iter().position(|line| line.own);
        let summary = match own {
            Some(n) if numbered => format!(
                "您的席位 {:03}    第 {} / {} 名",
                lines[n].seat.unwrap_or_default(),
                n + 1,
                lines.len()
            ),
            _ => String::new(),
        };
        let table = match lib.profile() {
            ProfileId::Ra2 => ScoreTable::Classic,
            ProfileId::Yuri => ScoreTable::Strips(
                (1..=lines.len().min(COMPACT_ROWS) + 2)
                    .map(|n| setup::load_pcx(lib, &format!("{stem}lbar{n:02}.pcx")))
                    .collect(),
            ),
        };
        Self {
            skin: Skin::with_backdrop(lib, Some((&format!("{stem}l.shp"), &format!("{stem}.pal")))),
            table,
            rail: ScoreRail {
                pager: Pager::new(lines.len(), own),
                ..ScoreRail::default()
            },
            lines,
            numbered,
            summary,
            time: clock(elapsed),
            logic: Canvas {
                labels: Default::default(),
                w: LOGIC_W as usize,
                h: LOGIC_H as usize,
                pixels: vec![0; (LOGIC_W * LOGIC_H * 4) as usize],
            },
        }
    }

    /// Turn pages with the keyboard. Takes `Chord::index` and returns whether
    /// the page changed. Enter and Escape stay with the caller.
    pub(crate) fn key(&mut self, code: usize) -> bool {
        !self.rail.transitioning() && self.rail.pager.key(code)
    }

    /// Turn pages with the wheel, up for the previous one.
    pub(crate) fn wheel(&mut self, lines: f32) -> bool {
        !self.rail.transitioning() && self.rail.pager.wheel(lines)
    }

    pub(crate) fn cancel_press(&mut self) {
        self.rail.cancel_press();
    }

    pub(crate) fn draw(&mut self, dest: &mut Canvas, hover: (i32, i32), now: Instant) -> Stage {
        let frame = self.rail.frame(now, self.skin.can_nav_anim());
        let c = &mut self.logic;
        std::mem::swap(&mut c.labels, &mut dest.labels);
        c.labels.clear();
        clear_logic(c);
        self.skin.base(c, "results");
        // The standings appear after entry and remain while only the
        // command rail retracts over the existing score screen.
        let mut nav = frame.nav;
        nav.show_title |= frame.closing_ticks.is_some();
        if nav.show_title {
            self.table.draw(c, self.lines.len().min(COMPACT_ROWS));
            font::label(c, "遊戲:1", 99, 123, 174, FONTSIZE, false, YELLOW);
            aligned(c, &self.time, 530, 123, YELLOW);
            if let Some(caption) = self.rail.pager.caption() {
                font::label(c, &caption, 170, 123, 250, FONTSIZE, true, YELLOW);
            }
            let header = match self.table {
                ScoreTable::Classic => 163,
                ScoreTable::Strips(_) => 159,
            };
            let (name_x, name_w) = if self.numbered {
                font::label(c, "席位", 99, header, 45, FONTSIZE, false, YELLOW);
                COL_SEAT_NAME
            } else {
                COL_NAME
            };
            font::label(c, "玩家", name_x, header, name_w, FONTSIZE, false, YELLOW);
            for (text, right) in ["摧毀數", "損失數", "建造數", "分數"]
                .into_iter()
                .zip(COL_RIGHT)
            {
                aligned(c, text, right, header, YELLOW);
            }
            let page = &self.lines[self.rail.pager.visible()];
            for (n, line) in page.iter().enumerate() {
                let y = self.table.player_y(n);
                let ink = if self.numbered {
                    line.draw_seat(c, y)
                } else {
                    line.color
                };
                font::label(c, &line.player, name_x, y, name_w, FONTSIZE, false, ink);
                for (text, right) in line.fields.iter().zip(COL_RIGHT) {
                    aligned(c, text, right, y, ink);
                }
            }
        }
        let mut buttons = self.rail.pager.buttons();
        buttons.push((CONTINUE_ROW, "繼續", true));
        self.skin.rail(
            c,
            "results",
            "遭遇戰積分",
            &buttons,
            to_logic(hover.0, hover.1),
            self.rail.pressed,
            &self.summary,
            nav,
        );
        present_logic(c, dest);
        std::mem::swap(&mut c.labels, &mut dest.labels);
        frame.stage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continue_requires_a_fresh_press_and_release_on_the_last_row() {
        let mut down = false;
        assert!(!continue_press(&mut down, "up", 1140, 890));
        assert!(!continue_press(&mut down, "down", 1140, 890));
        assert!(!continue_press(&mut down, "up", 1140, 810));
        assert!(!continue_press(&mut down, "down", 500, 890));
        assert!(!continue_press(&mut down, "up", 1140, 890));
        assert!(!continue_press(&mut down, "down", 1140, 890));
        assert!(continue_press(&mut down, "up", 1140, 890));
        assert!(!continue_press(&mut down, "up", 1140, 890));
    }

    #[test]
    fn score_rail_runs_both_slides_and_consumes_one_complete_press() {
        use std::time::Duration;
        let now = Instant::now();
        let full = Duration::from_millis(
            (u128::from(super::super::NAV_TICKS) * 1000).div_ceil(super::super::UI_FPS) as u64,
        );
        let mut rail = ScoreRail::default();
        let enter = rail.frame(now, true);
        assert_eq!(enter.stage, Stage::Entering);
        assert!(!enter.nav.show_title && !enter.nav.show_labels);
        assert!(enter.nav.slide.is_some());
        assert!(!rail.proceed());
        assert!(!rail.pointer("down", 1140, 890));
        assert_eq!(rail.frame(now + full / 2, true).stage, Stage::Moving);
        assert_eq!(rail.frame(now + full, true).stage, Stage::Opened);
        assert_eq!(rail.frame(now + full, true).stage, Stage::Open);
        assert!(!rail.pointer("up", 1140, 890));
        assert!(rail.pointer("down", 1140, 890));
        assert!(!rail.pointer("down", 1140, 890));
        rail.cancel_press();
        assert!(!rail.pointer("up", 1140, 890));
        assert!(rail.pointer("down", 1140, 890));
        assert!(!rail.pointer("up", 1140, 810));
        assert!(!rail.transitioning());
        assert!(rail.pointer("down", 1140, 890));
        assert!(!rail.pointer("up", 1140, 890));
        assert!(rail.transitioning());
        assert!(!rail.proceed());
        let leave = now + full * 3;
        assert_eq!(rail.frame(leave, true).stage, Stage::Exiting);
        let hidden = Duration::from_secs(8);
        rail.resume_after_hide(leave, leave + hidden);
        assert_eq!(
            rail.frame(leave + hidden + full / 2, true).stage,
            Stage::Moving
        );
        assert_eq!(rail.frame(leave + hidden + full, true).stage, Stage::Gone);
    }

    #[test]
    fn scores_without_slide_art_do_not_wait_or_issue_slide_events() {
        let now = Instant::now();
        let mut rail = ScoreRail::default();
        let opened = rail.frame(now, false);
        assert_eq!(opened.stage, Stage::Opened);
        assert!(opened.nav.show_title && opened.nav.show_labels);
        assert!(opened.nav.slide.is_none());
        assert!(rail.proceed());
        assert!(!rail.proceed());
        assert_eq!(rail.frame(now, false).stage, Stage::Gone);
    }

    #[test]
    fn page_buttons_share_the_rail_without_leaving_the_score_screen() {
        let now = Instant::now();
        let mut rail = ScoreRail {
            pager: Pager::new(160, Some(159)),
            ..ScoreRail::default()
        };
        // The entry slide accepts no input.
        assert!(!rail.pointer("down", 1140, 822));
        rail.frame(now, false);
        assert!(rail.pointer("down", 1140, 822));
        assert!(!rail.pointer("up", 1140, 822));
        assert_eq!(rail.pager.visible(), 8..16);
        assert!(!rail.transitioning());
        // A press on one button never fires another one.
        assert!(rail.pointer("down", 1140, 822));
        assert!(!rail.pointer("up", 1140, 890));
        assert!(rail.pointer("down", 1140, 890));
        assert!(!rail.pointer("up", 1140, 822));
        assert_eq!(rail.pager.visible(), 8..16);
        assert!(!rail.transitioning());
        rail.pointer("down", 1140, 890);
        rail.pointer("up", 1140, 890);
        assert!(rail.transitioning());
    }

    #[test]
    fn seat_numbers_appear_with_the_ninth_seat_even_in_a_short_table() {
        let result = |side| SkirmishResult {
            side,
            won: false,
            killed: 0,
            lost: 0,
            built: 0,
            score: 0,
        };
        let classic: Vec<_> = [0, 1, 4, 5, 6, 7, 8, 9].map(result).to_vec();
        assert!(!needs_seat_numbers(&classic));
        assert!(needs_seat_numbers(&[result(0), result(10)]));
        assert!(needs_seat_numbers(&[result(161), result(0)]));
    }

    #[test]
    fn time_has_independent_hours_minutes_and_seconds() {
        assert_eq!(clock(31), "時間:00:00:31");
        assert_eq!(clock(3_719), "時間:01:01:59");
    }
}
