//! The pages between two missions: the score, and the offer to try again.
use super::{
    BTN_ROWS, Canvas, Config, LOGIC_H, LOGIC_W, Library, NavPhase, RailNav, SLIDE_FRAMES, Skin,
    campaign_catalog::{Closing, Verdict},
    clear_logic,
    dialogs::{Rect, contains, neutral_popup},
    font, load_csf, phase_complete, present_logic,
    results::continue_press,
    skin, slot_frame, to_logic, ui_ticks,
};
use crate::canvas::Image;
use std::{collections::HashMap, time::Instant};

const INK: [u8; 3] = [255, 255, 0];
const SIZE: u32 = 15;
/// Long commendations shrink until they fit their box.
const SMALLEST: u32 = 11;
const LEADING: i32 = 2;
const CONTINUE_ROW: usize = 8;
/// The panel folds down over the backdrop, last sheet first.
const PANEL: (i32, i32) = (80, 0);
const MESSAGE: Rect = (127, 32, 388, 80);
/// The emblem lights up once, then pulses through the rest of its sheet.
const EMBLEM_MS: u128 = 100;
const EMBLEM_LOOP: usize = 29;
/// Longer texts type faster, so that each takes about a second.
const TYPING_TICKS: usize = 30;

type Text = HashMap<String, String>;

fn caption(text: &Text, key: &str, fallback: &str) -> String {
    text.get(&key.to_ascii_lowercase())
        .map_or(fallback, String::as_str)
        .to_owned()
}

fn page_canvas() -> Canvas {
    Canvas {
        labels: Default::default(),
        w: LOGIC_W as usize,
        h: LOGIC_H as usize,
        pixels: vec![0; (LOGIC_W * LOGIC_H * 4) as usize],
    }
}

fn clock(seconds: u32) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

const HINTS: [(Rect, &str); 5] = [
    ((127, 8, 388, 16), "stt:standscoretitle"),
    (MESSAGE, "stt:standscoremessage"),
    ((127, 114, 388, 16), "stt:standscorekills"),
    ((157, 366, 142, 68), "stt:standscorepartime"),
    ((331, 366, 143, 68), "stt:standscoreyourtime"),
];

/// Where the page is in its life after a frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Stage {
    Moving,
    /// The first frame that shows the figures.
    Opened,
    Open,
    Gone,
}

/// The mission's side of the page. The scenario supplies the rest.
pub(crate) struct Tally {
    pub seconds: u32,
    pub destroyed: u32,
}

enum Place {
    Left(i32),
    Center(i32),
}

struct Line {
    text: String,
    place: Place,
    y: i32,
    size: u32,
    /// Glyphs of the same text on earlier lines, and in all of it.
    before: usize,
    total: usize,
}

impl Line {
    fn new(text: String, place: Place, y: i32) -> Self {
        let total = text.chars().count();
        Self {
            text,
            place,
            y,
            size: SIZE,
            before: 0,
            total,
        }
    }

    /// Typed glyphs, counting on past the end while the highlight fades.
    fn typed(&self, ticks: u32) -> usize {
        let pace = (self.total / TYPING_TICKS).max(1);
        (ticks as usize + 1)
            .saturating_mul(pace)
            .saturating_sub(self.before)
    }
}

/// Break a text into lines at the largest size that fits its box.
fn paragraph(
    text: &str,
    (x, y, width, height): Rect,
    width_at: impl Fn(char, u32) -> i32,
) -> Vec<Line> {
    let wrap = |size| font::wrap_plain(text, width, |ch| width_at(ch, size));
    let step = |size: u32| size as i32 + LEADING;
    let size = (SMALLEST..=SIZE)
        .rev()
        .find(|&size| wrap(size).len() as i32 * step(size) <= height)
        .unwrap_or(SMALLEST);
    let total = text.chars().count();
    let mut before = 0;
    wrap(size)
        .into_iter()
        .zip(0..)
        .map(|(row, n)| {
            let line = Line {
                size,
                before,
                total,
                ..Line::new(row, Place::Left(x), y + n * step(size))
            };
            before += line.text.chars().count();
            line
        })
        .collect()
}

pub(crate) struct Score {
    skin: Skin,
    panel: Vec<Image>,
    emblem: Vec<Image>,
    emblem_at: (i32, i32),
    title: String,
    proceed: String,
    proceed_hint: String,
    hints: [String; HINTS.len()],
    lines: Vec<Line>,
    logic: Canvas,
    pressed: bool,
    origin: Option<Instant>,
    age_ms: u128,
    /// Age of the page when the player moved on.
    leaving: Option<u128>,
}

impl Score {
    pub(crate) fn new(lib: &Library, cfg: &Config, closing: &Closing, tally: &Tally) -> Self {
        let (stem, pal, emblem_at) = match cfg.faction {
            1 => ("sscr", "sscore.pal", (103, 130)),
            2 => ("sycr", "yscore.pal", (103, 131)),
            _ => ("ascr", "ascore.pal", (104, 142)),
        };
        let palette = skin::load_pal(lib, pal);
        let sheet = |part| skin::load_frames(lib, &format!("{stem}{part}md.shp"), palette.as_ref());
        let text = load_csf(lib, &cfg.profile);
        let par = closing.par[cfg.difficulty as usize];
        let verdict = if tally.seconds <= par {
            &closing.within_par
        } else {
            &closing.over_par
        };
        Self {
            skin: Skin::with_backdrop(lib, Some((&format!("{stem}bkmd.shp"), pal))),
            panel: sheet("t"),
            emblem: sheet("a"),
            emblem_at,
            title: caption(&text, "gui:standalonescore", "Mission Score"),
            proceed: caption(&text, "gui:continue", "Continue"),
            proceed_hint: caption(&text, "stt:standscorebuttonreturn", ""),
            hints: HINTS.map(|(_, key)| caption(&text, key, "")),
            lines: Self::lines(&text, verdict, par, tally),
            logic: page_canvas(),
            pressed: false,
            origin: None,
            age_ms: 0,
            leaving: None,
        }
    }

    fn lines(text: &Text, verdict: &Verdict, par: u32, tally: &Tally) -> Vec<Line> {
        let x = MESSAGE.0;
        let mut lines = vec![Line::new(
            caption(text, &verdict.title, ""),
            Place::Left(x),
            8,
        )];
        lines.extend(paragraph(
            &caption(text, &verdict.message, ""),
            MESSAGE,
            |ch, size| font::line_width(ch.encode_utf8(&mut [0; 4]), size),
        ));
        lines.extend([
            Line::new(
                caption(text, "gui:headstaken", "Enemies Destroyed"),
                Place::Left(x),
                114,
            ),
            Line::new(tally.destroyed.to_string(), Place::Left(299), 114),
            Line::new(
                caption(text, "gui:partime", "Par Time"),
                Place::Center(229),
                383,
            ),
            Line::new(clock(par), Place::Center(229), 401),
            Line::new(
                caption(text, "gui:yourtime", "Your Time"),
                Place::Center(404),
                383,
            ),
            Line::new(clock(tally.seconds), Place::Center(404), 401),
        ]);
        lines
    }

    /// Time since the rail finished unfolding, while the page is open.
    fn open_ms(&self) -> Option<u128> {
        if self.leaving.is_some() {
            return None;
        }
        let delay = if self.skin.can_nav_anim() {
            u128::from(CONTINUE_ROW as u32 + SLIDE_FRAMES) * 1000 / super::UI_FPS
        } else {
            0
        };
        self.age_ms.checked_sub(delay)
    }

    /// Fold the page up again.
    fn leave(&mut self) -> bool {
        self.leaving = Some(self.age_ms);
        true
    }

    pub(crate) fn cancel_press(&mut self) {
        self.pressed = false;
    }

    /// True when this ends the player's visit to the page.
    pub(crate) fn pointer(&mut self, action: &str, x: i32, y: i32) -> bool {
        self.open_ms().is_some() && continue_press(&mut self.pressed, action, x, y) && self.leave()
    }

    pub(crate) fn proceed(&mut self) -> bool {
        self.open_ms().is_some() && self.leave()
    }

    fn hint(&self, at: (i32, i32)) -> &str {
        if super::rail_row_at(at.0, at.1) == Some(CONTINUE_ROW) {
            return &self.proceed_hint;
        }
        HINTS
            .iter()
            .position(|(rect, _)| contains(at, *rect))
            .map_or("", |n| &self.hints[n])
    }

    pub(crate) fn draw(&mut self, dest: &mut Canvas, hover: (i32, i32), now: Instant) -> Stage {
        let before = self.origin.and_then(|_| self.open_ms());
        let origin = *self.origin.get_or_insert(now);
        self.age_ms = now.saturating_duration_since(origin).as_millis();
        let open = self.open_ms();
        let leaving = self.leaving.is_some();
        let ticks = ui_ticks(self.age_ms - self.leaving.unwrap_or(0));
        let hover = to_logic(hover.0, hover.1);
        let hint = if open.is_some() {
            self.hint(hover).to_owned()
        } else {
            String::new()
        };

        let c = &mut self.logic;
        std::mem::swap(&mut c.labels, &mut dest.labels);
        c.labels.clear();
        clear_logic(c);
        self.skin.base(c, "results");
        let fold = if leaving {
            ticks as usize
        } else {
            self.panel
                .len()
                .saturating_sub(1)
                .saturating_sub(ticks as usize)
        };
        if let Some(panel) = self.panel.get(fold) {
            c.blit(panel, PANEL.0, PANEL.1);
        }
        if let Some(ms) = open {
            let ticks = ui_ticks(ms);
            if let Some(emblem) =
                emblem_frame(ms, self.emblem.len()).and_then(|n| self.emblem.get(n))
            {
                c.blit(emblem, self.emblem_at.0, self.emblem_at.1);
            }
            for line in &self.lines {
                let x = match line.place {
                    Place::Left(x) => x,
                    Place::Center(x) => x - font::line_width(&line.text, line.size) / 2,
                };
                font::typed_line(
                    c,
                    &line.text,
                    x,
                    line.y,
                    LOGIC_W - x,
                    line.size,
                    line.typed(ticks),
                    INK,
                );
            }
        }
        let nav = RailNav {
            elapsed_ms: self.age_ms,
            slot_frames: open.is_none().then(|| {
                std::array::from_fn(|row| {
                    slot_frame(ticks, row as u32, leaving, row == CONTINUE_ROW)
                })
            }),
            show_labels: open.is_some(),
            show_title: open.is_some(),
            ..RailNav::default()
        };
        self.skin.rail(
            c,
            "results",
            &self.title,
            &[(CONTINUE_ROW, &self.proceed, true)],
            hover,
            self.pressed,
            &hint,
            nav,
        );
        present_logic(c, dest);
        std::mem::swap(&mut c.labels, &mut dest.labels);
        match open {
            Some(_) if before.is_none() => Stage::Opened,
            Some(_) => Stage::Open,
            None if leaving
                && (!self.skin.can_nav_anim()
                    || phase_complete(ticks, NavPhase::Out, false, false)) =>
            {
                Stage::Gone
            }
            None => Stage::Moving,
        }
    }
}

fn emblem_frame(ms: u128, count: usize) -> Option<usize> {
    let step = (ms / EMBLEM_MS) as usize;
    if step < count {
        return Some(step);
    }
    let start = EMBLEM_LOOP.min(count.checked_sub(1)?);
    Some(start + (step - count) % (count - start))
}

const POPUP: (i32, i32) = (173, 136);
const QUESTION: Rect = (235, 203, 330, 80);
const YES: Rect = (486, 389, 126, 25);
const NO: Rect = (486, 421, 126, 25);

/// The question after a failed mission.
pub(crate) struct Replay {
    skin: Skin,
    popup: Option<Image>,
    button: Vec<Image>,
    question: String,
    answers: [(Rect, String); 2],
    logic: Canvas,
    pressed: Option<usize>,
    origin: Option<Instant>,
}

impl Replay {
    pub(crate) fn new(lib: &Library, cfg: &Config) -> Self {
        let text = load_csf(lib, &cfg.profile);
        let sheet = |shp, pal| skin::load_frames(lib, shp, skin::load_pal(lib, pal).as_ref());
        let (popup, palette) = neutral_popup(lib.profile());
        Self {
            skin: Skin::new(lib),
            popup: sheet(popup, palette).into_iter().next(),
            button: sheet("mnbttn.shp", "mainbttn.pal"),
            question: caption(
                &text,
                "txt_to_replay",
                "Would you like to replay this mission?",
            ),
            answers: [
                (YES, caption(&text, "txt_yes", "Yes")),
                (NO, caption(&text, "txt_no", "No")),
            ],
            logic: page_canvas(),
            pressed: None,
            origin: None,
        }
    }

    pub(crate) fn cancel_press(&mut self) {
        self.pressed = None;
    }

    fn hit(&self, at: (i32, i32)) -> Option<usize> {
        self.answers
            .iter()
            .position(|(rect, _)| contains(at, *rect))
    }

    /// The answer, once a press and its release agree on one.
    pub(crate) fn pointer(&mut self, action: &str, x: i32, y: i32) -> Option<bool> {
        let hit = self.hit(to_logic(x, y));
        answer(&mut self.pressed, hit, action)
    }

    pub(crate) fn draw(&mut self, dest: &mut Canvas, hover: (i32, i32), now: Instant) {
        let elapsed_ms = now
            .saturating_duration_since(*self.origin.get_or_insert(now))
            .as_millis();
        let hot = self.hit(to_logic(hover.0, hover.1));
        let c = &mut self.logic;
        std::mem::swap(&mut c.labels, &mut dest.labels);
        c.labels.clear();
        clear_logic(c);
        self.skin.base(c, "main");
        let nav = RailNav {
            elapsed_ms,
            slot_frames: Some([16; BTN_ROWS]),
            ..RailNav::default()
        };
        self.skin.rail(c, "main", "", &[], (-1, -1), false, "", nav);
        if let Some(popup) = &self.popup {
            c.blit(popup, POPUP.0, POPUP.1);
        }
        let ink = [INK[0], INK[1], INK[2], 255];
        let (x, y, w, h) = QUESTION;
        font::label_wrap(c, &self.question, x, y, w, h, SIZE, ink);
        for (n, ((x, y, w, _), text)) in self.answers.iter().enumerate() {
            let frame = usize::from(hot == Some(n));
            if let Some(button) = self.button.get(frame).or(self.button.first()) {
                c.blit(button, *x, *y);
            }
            font::label(c, text, *x, y + 5, *w, SIZE, true, ink);
        }
        present_logic(c, dest);
        std::mem::swap(&mut c.labels, &mut dest.labels);
    }
}

fn answer(pressed: &mut Option<usize>, hit: Option<usize>, action: &str) -> Option<bool> {
    match action {
        "down" => *pressed = hit,
        "right" => *pressed = None,
        "up" => return pressed.take().filter(|&n| hit == Some(n)).map(|n| n == 0),
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emblem_lights_once_and_then_pulses() {
        let at = |ms| emblem_frame(ms, 44);
        assert_eq!(
            [at(0), at(99), at(100), at(4_399)],
            [Some(0), Some(0), Some(1), Some(43)]
        );
        assert_eq!(
            [at(4_400), at(5_899), at(5_900)],
            [Some(29), Some(43), Some(29)]
        );
        assert_eq!(emblem_frame(500, 0), None);
        assert_eq!(emblem_frame(500, 3), Some(2));
    }

    #[test]
    fn a_text_types_on_from_line_to_line_and_takes_about_a_second() {
        let short = Line::new("Par Time".into(), Place::Left(0), 0);
        assert_eq!([short.typed(0), short.typed(7)], [1, 8]);
        let rows = paragraph(&["word"; 32].join(" "), (0, 10, 400, 80), |_, size| {
            size as i32 / 2
        });
        assert_eq!(
            rows.iter().map(|r| (r.y, r.size)).collect::<Vec<_>>(),
            [(10, 15), (27, 15), (44, 15)]
        );
        // Nothing of a line shows before the one above it is complete.
        let first = rows[0].text.chars().count();
        let turn = (0..).find(|&t| rows[1].typed(t) > 0).unwrap();
        assert!(rows[0].typed(turn - 1) <= first && rows[2].typed(turn) == 0);
        assert!(rows[2].typed(32) >= rows[2].text.chars().count());
    }

    #[test]
    fn a_long_text_shrinks_to_stay_inside_its_box() {
        let text = ["word"; 60].join(" ");
        let rows = paragraph(&text, (0, 0, 400, 80), |_, size| size as i32 / 2);
        let last = rows.last().unwrap();
        assert!(last.size < SIZE && last.y + last.size as i32 <= 80);
        assert_eq!(
            rows.iter()
                .map(|r| r.text.split_whitespace().count())
                .sum::<usize>(),
            60
        );
    }

    #[test]
    fn the_verdict_follows_the_par_time_and_every_figure_is_listed() {
        let text: Text = [("won", "Colonel"), ("slow", "Private"), ("m", "one two")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into();
        let verdict = Verdict {
            title: "WON".into(),
            message: "M".into(),
        };
        let rows = Score::lines(
            &text,
            &verdict,
            1200,
            &Tally {
                seconds: 3_719,
                destroyed: 42,
            },
        );
        let rows: Vec<_> = rows.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            rows,
            [
                "Colonel",
                "one two",
                "Enemies Destroyed",
                "42",
                "Par Time",
                "00:20:00",
                "Your Time",
                "01:01:59"
            ]
        );
    }

    #[test]
    fn an_answer_needs_a_press_and_release_on_the_same_button() {
        let mut pressed = None;
        let mut click = |down, up| {
            assert_eq!(answer(&mut pressed, down, "down"), None);
            answer(&mut pressed, up, "up")
        };
        assert_eq!(click(Some(0), Some(0)), Some(true));
        assert_eq!(click(Some(1), Some(1)), Some(false));
        assert_eq!(click(Some(0), Some(1)), None);
        assert_eq!(click(None, Some(0)), None);
        assert_eq!(answer(&mut pressed, Some(0), "up"), None);
    }
}
