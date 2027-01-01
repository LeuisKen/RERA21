//! Controls shared by the scaled shell and the full-resolution battle dialogs.
use super::{Canvas, Library, font, load_pcx};
use crate::audio::Settings;
use crate::canvas::Image;
use crate::game::saves::SaveInfo;
use crate::library::ProfileId;
use chrono::{DateTime, Local, Utc};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[cfg(target_arch = "wasm32")]
use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) type Rect = (i32, i32, i32, i32);
pub(crate) const INK: [u8; 4] = [255, 255, 0, 255];
pub(crate) const TRACK: [u8; 4] = [165, 193, 198, 255];
const FOCUS: [u8; 4] = [245, 0, 0, 255];
const STEP: i32 = 19;

/// Both profiles use the same neutral dialog sprite. Only the expansion
/// supplies a dedicated palette for it, alongside the base game's palette.
pub(crate) fn neutral_popup(profile: ProfileId) -> (&'static str, &'static str) {
    let palette = match profile {
        ProfileId::Ra2 => "dialog.pal",
        ProfileId::Yuri => "dialogn.pal",
    };
    ("pudlgbgn.shp", palette)
}

pub(crate) fn contains((px, py): (i32, i32), (x, y, w, h): Rect) -> bool {
    px >= x && px < x + w && py >= y && py < y + h
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channel {
    Music,
    Effects,
    Voice,
}
impl Channel {
    pub(crate) fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Music => ("gui:musicvolume", "Music Volume"),
            Self::Effects => ("gui:soundvolume", "Sound Volume"),
            Self::Voice => ("gui:voicevolume", "Voice Volume"),
        }
    }
    pub(crate) fn position(self, settings: Settings) -> u8 {
        let n = match self {
            Self::Music => settings.music,
            Self::Effects => settings.effects,
            Self::Voice => settings.voice,
        };
        (n.min(100) + 5) / 10
    }

    pub(crate) fn update(self, settings: &mut Settings, x: i32, bar: Rect) -> bool {
        let value = match self {
            Self::Music => &mut settings.music,
            Self::Effects => &mut settings.effects,
            Self::Voice => &mut settings.voice,
        };
        let span = (bar.2 - 16).max(1);
        let p = (x - bar.0 - 8).clamp(0, span);
        let level = ((p * 10 + span / 2) / span) as u8 * 10;
        let changed = level != *value;
        *value = level;
        changed
    }
}

pub(crate) const SHELL_BARS: [(Channel, Rect); 3] = [
    (Channel::Music, (121, 469, 82, 26)),
    (Channel::Effects, (266, 469, 82, 26)),
    (Channel::Voice, (413, 469, 82, 26)),
];
pub(crate) const GAME_BARS: [(Channel, Rect); 3] = [
    (Channel::Music, (473, 275, 217, 26)),
    (Channel::Effects, (473, 311, 217, 26)),
    (Channel::Voice, (473, 348, 217, 26)),
];
/// Compose the value well once. Its strip has end caps and a repeating
/// center. The red index on the outside of the bevel is a color key.
pub(crate) fn counter(lib: &Library) -> Option<Image> {
    let left = load_pcx(lib, "trofl.pcx")?;
    let mid = load_pcx(lib, "trofm.pcx")?;
    let right = load_pcx(lib, "trofr.pcx")?;
    const W: usize = 50;
    let h = left.h;
    if left.w + right.w > W || mid.w == 0 || mid.h != h || right.h != h {
        return None;
    }
    let mut pixels = Vec::with_capacity(W * h * 4);
    for y in 0..h {
        for x in 0..W {
            let (image, sx) = if x < left.w {
                (&left, x)
            } else if x >= W - right.w {
                (&right, x - (W - right.w))
            } else {
                (&mid, (x - left.w) % mid.w)
            };
            let i = 4 * (y * image.w + sx);
            let color = &image.pixels[i..i + 4];
            pixels.extend_from_slice(if color[..3] == [255, 0, 0] {
                &[0; 4]
            } else {
                color
            });
        }
    }
    Some(Image::new(W, h, pixels))
}

pub(super) fn bevel(c: &mut Canvas, (x, y, w, h): Rect) {
    let shade = [106, 123, 130, 255];
    c.outline(x, y, w - 1, h - 1, TRACK);
    c.outline(x + 1, y + 1, w - 1, h - 1, shade);
}

pub(super) fn button(c: &mut Canvas, rect: Rect, name: &str, hover: (i32, i32), enabled: bool) {
    let (x, y, w, h) = rect;
    let hot = enabled && contains(hover, rect);
    c.rect(x, y, w, h, [10, 6, 6, 255]);
    bevel(c, rect);
    let red = if hot {
        218
    } else if enabled {
        144
    } else {
        39
    };
    for dy in 2..h - 2 {
        let light = red * (h - (h - 1 - 2 * dy).abs()) / h;
        c.rect(
            x + 3,
            y + dy,
            w - 6,
            1,
            [
                (red / 6 + light) as u8,
                if hot { (light / 3) as u8 } else { 5 },
                4,
                255,
            ],
        );
    }
    font::label(
        c,
        name,
        x + 2,
        y + (h - 13) / 2,
        w - 4,
        13,
        true,
        if enabled { INK } else { [157, 157, 147, 255] },
    );
}

pub(crate) fn slider(
    c: &mut Canvas,
    bar: Rect,
    value: u8,
    grip: Option<&Image>,
    counter: Option<&Image>,
) {
    let (x, y, w, h) = bar;
    bevel(c, (x, y, w, h));
    if let Some(img) = grip {
        let span = (w - 4 - img.w as i32).max(1);
        c.blit(
            img,
            x + 2 + (span * i32::from(value) + 5) / 10,
            y + (h - img.h as i32) / 2,
        );
    }
    let left = x + w - 2;
    bevel(c, (left, y, 52, h));
    if let Some(img) = counter {
        c.blit(img, left + 1, y + (h - img.h as i32) / 2);
    }
    let text = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10"][usize::from(value.min(10))];
    font::label(c, text, left, y + 7, 52, 12, true, INK);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Storage {
    Save,
    #[default]
    Load,
    Delete,
}
impl Storage {
    fn blank(self) -> usize {
        usize::from(self == Self::Save)
    }
    pub(crate) fn bounds(self) -> Rect {
        match self {
            Self::Save => (357, 309, 402, 259),
            Self::Load => (357, 305, 402, 307),
            Self::Delete => (356, 302, 402, 307),
        }
    }
}
pub(crate) const SHELL_LIST: Rect = (117, 125, 402, 307);
pub(crate) const EDIT: Rect = (359, 592, 403, 26);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Row(usize),
    Thumb(i32),
    Up,
    Down,
    PageUp,
    PageDown,
}
#[derive(Default)]
pub(crate) struct List {
    pub(crate) index: usize,
    start: usize,
    prior: Option<(Instant, usize)>,
}
impl List {
    pub(crate) fn visible(rect: Rect) -> usize {
        ((rect.3 - 3) / STEP) as usize
    }
    fn max_start(len: usize, rect: Rect) -> usize {
        len.saturating_sub(Self::visible(rect))
    }
    pub(crate) fn reveal(&mut self, len: usize, rect: Rect) {
        self.index = self.index.min(len.saturating_sub(1));
        self.start = self
            .start
            .min(self.index)
            .min(Self::max_start(len, rect))
            .max((self.index + 1).saturating_sub(Self::visible(rect)));
    }
    pub(crate) fn hit(&self, xy: (i32, i32), len: usize, rect: Rect) -> Option<Pick> {
        if !contains(xy, rect) {
            return None;
        }
        let (x, y, w, h) = rect;
        let offset = xy.1 - y;
        if len > Self::visible(rect) && xy.0 >= x + w - 21 {
            let thumb = self.knob(len, rect);
            return Some(if offset < 23 {
                Pick::Up
            } else if offset >= h - 23 {
                Pick::Down
            } else if offset < thumb {
                Pick::PageUp
            } else if offset < thumb + 10 {
                Pick::Thumb(offset - thumb)
            } else {
                Pick::PageDown
            });
        }
        let n = ((offset - 2).max(0) / STEP) as usize;
        (n < Self::visible(rect) && self.start + n < len).then_some(Pick::Row(self.start + n))
    }
    fn knob(&self, len: usize, rect: Rect) -> i32 {
        23 + ((rect.3 - 57) as usize * self.start / Self::max_start(len, rect).max(1)) as i32
    }
    pub(crate) fn drag(&mut self, anchor: i32, y: i32, len: usize, rect: Rect) {
        let travel = (rect.3 - 57).max(1);
        let offset = (y - rect.1 - 23 - anchor).clamp(0, travel) as usize;
        self.start = (offset * Self::max_start(len, rect) + travel as usize / 2) / travel as usize;
        self.prior = None;
    }
    pub(crate) fn scroll(&mut self, pick: Pick, len: usize, rect: Rect) {
        let max = Self::max_start(len, rect);
        let step = Self::visible(rect).saturating_sub(1);
        self.prior = None;
        self.start = match pick {
            Pick::Up => self.start.saturating_sub(1),
            Pick::Down => (self.start + 1).min(max),
            Pick::PageUp => self.start.saturating_sub(step),
            Pick::PageDown => (self.start + step).min(max),
            Pick::Row(_) | Pick::Thumb(_) => self.start,
        };
    }
    pub(crate) fn move_key(&self, key: &str, len: usize, rect: Rect) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let step = Self::visible(rect).saturating_sub(1);
        let row = match key {
            "ArrowUp" => self.index.saturating_sub(1),
            "ArrowDown" => self.index + 1,
            "PageDown" => self.index + step,
            "PageUp" => self.index.saturating_sub(step),
            "Home" => 0,
            "End" => len - 1,
            _ => return None,
        };
        Some(row.min(len - 1))
    }
    pub(crate) fn choose(
        &mut self,
        row: usize,
        len: usize,
        rect: Rect,
        at: Option<Instant>,
    ) -> bool {
        let double = self.prior.zip(at).is_some_and(|((then, n), now)| {
            row == n && now.saturating_duration_since(then) < Duration::from_millis(500)
        });
        self.index = row;
        self.prior = at.map(|t| (t, row));
        self.reveal(len, rect);
        double
    }
    pub(crate) fn draw(
        &self,
        c: &mut Canvas,
        rect: Rect,
        len: usize,
        arrows: [Option<&Image>; 2],
        row: impl FnMut(&mut Canvas, usize, i32, i32, i32),
    ) {
        self.draw_selection(c, rect, len, arrows, Some(self.index), row)
    }
    pub(super) fn draw_selection(
        &self,
        c: &mut Canvas,
        rect: Rect,
        len: usize,
        arrows: [Option<&Image>; 2],
        selected: Option<usize>,
        mut row: impl FnMut(&mut Canvas, usize, i32, i32, i32),
    ) {
        let (x, y, w, h) = rect;
        let visible = Self::visible(rect);
        let scrolling = len > visible;
        let width = if scrolling { w - 21 } else { w };
        bevel(c, (x, y, w, h));
        for i in self.start..(self.start + visible).min(len) {
            let top = y + 2 + (i - self.start) as i32 * STEP;
            if selected == Some(i) {
                c.rect(x + 2, top, width - 4, STEP, FOCUS)
            }
            row(c, i, x + 4, top + 1, width - 8);
        }
        if scrolling {
            let left = x + width;
            c.outline(left, y, w - width, h, TRACK);
            if let Some(up) = arrows[0] {
                c.blit(up, left + 1, y + 1)
            }
            if let Some(down) = arrows[1] {
                c.blit(down, left + 1, y + h - down.h as i32 - 1)
            }
            c.rect(left + 2, y + self.knob(len, rect), w - width - 4, 10, TRACK);
        }
    }
}

fn timestamp(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(|s| DateTime::<Utc>::from_timestamp(s, 0))
        .map(|t| {
            t.with_timezone(&Local)
                .format("%-m/%-d/%Y  %-I:%M:%S %p")
                .to_string()
        })
        .unwrap_or_default()
}

/// Single-line UTF-8 editor shared by the save dialog and the skirmish lobby.
pub(super) struct Name {
    value: String,
    at: usize,
    first: usize,
    all: bool,
    rect: Rect,
    size: u32,
    limit: Option<usize>,
    masked: bool,
}

impl Default for Name {
    fn default() -> Self {
        Self::new(EDIT, 16, Some(128))
    }
}

impl Name {
    pub(super) fn new(rect: Rect, size: u32, limit: Option<usize>) -> Self {
        Self {
            value: String::new(),
            at: 0,
            first: 0,
            all: false,
            rect,
            size,
            limit,
            masked: false,
        }
    }

    pub(super) fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    fn width(&self, character: &str) -> i32 {
        font::line_width(if self.masked { "*" } else { character }, self.size)
    }

    pub(super) fn text(&self) -> &str {
        if self.masked {
            &self.value
        } else {
            self.value.trim()
        }
    }

    pub(super) fn select_initial(&mut self, text: &str) {
        self.fill(text);
        self.key("Ctrl+KeyA");
    }

    fn fill(&mut self, text: &str) {
        self.value.clear();
        self.at = 0;
        self.first = 0;
        self.all = false;
        self.insert(text);
    }
    pub(super) fn insert(&mut self, text: &str) {
        let filtered: String;
        let mut text = if text.chars().any(char::is_control) {
            filtered = text.chars().filter(|ch| !ch.is_control()).collect();
            filtered.as_str()
        } else {
            text
        };
        if text.is_empty() {
            return;
        }
        if self.all {
            self.value.clear();
            self.at = 0;
            self.first = 0;
            self.all = false
        }
        if let Some(limit) = self.limit {
            let left = limit.saturating_sub(self.value.chars().count());
            if let Some((end, _)) = text.char_indices().nth(left) {
                text = &text[..end];
            }
        }
        self.value.insert_str(self.at, text);
        self.at += text.len();
        self.reveal();
    }
    pub(super) fn key(&mut self, key: &str) -> bool {
        if self.all && matches!(key, "Backspace" | "Delete") {
            self.fill("");
            return true;
        }
        let prev = self.value[..self.at]
            .char_indices()
            .next_back()
            .map(|x| x.0)
            .unwrap_or(0);
        match key {
            "Ctrl+KeyA" => {
                self.all = true;
                self.at = self.value.len();
                self.reveal();
                return true;
            }
            "ArrowLeft" => self.at = if self.all { 0 } else { prev },
            "ArrowRight" => {
                self.at = if self.all {
                    self.value.len()
                } else {
                    self.at
                        + self.value[self.at..]
                            .chars()
                            .next()
                            .map_or(0, char::len_utf8)
                }
            }
            "Home" => self.at = 0,
            "End" => self.at = self.value.len(),
            "Backspace" if self.at > 0 => {
                self.value.remove(prev);
                self.at = prev;
            }
            "Delete" if self.at < self.value.len() => {
                self.value.remove(self.at);
            }
            _ => return false,
        }
        self.all = false;
        self.reveal();
        true
    }

    // Scroll on edits rather than remeasuring every prefix while the dialog
    // is idle. Both byte offsets always land on UTF-8 boundaries.
    fn reveal(&mut self) {
        let mut remaining = self.rect.2 - 12;
        self.first = self.at;
        for (i, ch) in self.value[..self.at].char_indices().rev() {
            remaining -= self.width(&self.value[i..i + ch.len_utf8()]);
            if remaining < 0 {
                break;
            }
            self.first = i;
        }
    }
    pub(super) fn click(&mut self, x: i32) {
        let start = self.first;
        let visible = &self.value[start..];
        self.all = false;
        self.at = start;
        let mut last = 0;
        for (n, ch) in visible.char_indices() {
            let stop = n + ch.len_utf8();
            let right = last + self.width(&visible[n..stop]);
            if x - self.rect.0 - 4 < (right + last) / 2 {
                break;
            }
            self.at = start + stop;
            last = right;
        }
    }
    pub(super) fn draw(&self, c: &mut Canvas) {
        let (x, y, w, h) = self.rect;
        bevel(c, (x, y, w, h));
        let start = self.first;
        if self.all {
            c.rect(x + 2, y + 2, w - 4, h - 4, FOCUS)
        }
        let mask;
        let (display, cursor) = if self.masked {
            mask = "*".repeat(self.value[start..].chars().count());
            (mask.as_str(), self.value[start..self.at].chars().count())
        } else {
            (&self.value[start..], self.at - start)
        };
        font::label(c, display, x + 4, y + 4, w - 8, self.size, false, INK);
        let at = font::line_width(&display[..cursor], self.size);
        c.rect(x + 4 + at, y + 3, 1, h - 6, [255; 4]);
    }
}

#[derive(Default)]
pub(crate) struct Slots {
    pub(crate) mode: Storage,
    pub(crate) rows: Vec<SaveInfo>,
    pub(crate) list: List,
    times: Vec<String>,
    new_time: String,
    blank: String,
    new_game: String,
    draft: Name,
}
impl Slots {
    pub(crate) fn open(&mut self, mode: Storage, rows: Vec<SaveInfo>, blank: &str, initial: &str) {
        self.rows = rows;
        self.blank = blank.into();
        self.new_game = initial.into();
        self.times.clear();
        self.times
            .extend(self.rows.iter().map(|r| timestamp(r.timestamp)));
        self.switch(mode);
    }
    pub(crate) fn switch(&mut self, mode: Storage) {
        self.mode = mode;
        self.list = List::default();
        if mode == Storage::Save {
            self.new_time = timestamp(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            );
            self.draft.fill(&self.new_game)
        }
    }
    pub(crate) fn count(&self) -> usize {
        self.rows.len() + self.mode.blank()
    }
    pub(crate) fn selected(&self) -> Option<&SaveInfo> {
        self.rows
            .get(self.list.index.checked_sub(self.mode.blank())?)
    }
    pub(crate) fn id(&self) -> Option<&str> {
        self.selected().map(|s| s.id.as_str())
    }
    pub(crate) fn name(&self) -> &str {
        self.draft.text()
    }
    pub(crate) fn can_run(&self) -> bool {
        if self.mode == Storage::Save {
            !self.name().is_empty()
        } else {
            self.selected().is_some()
        }
    }
    pub(crate) fn pick(&mut self, pick: Pick, rect: Rect, at: Option<Instant>) -> bool {
        let Pick::Row(n) = pick else {
            self.list.scroll(pick, self.count(), rect);
            return false;
        };
        if n >= self.count() {
            return false;
        }
        let double = self.list.choose(n, self.count(), rect, at);
        if self.mode == Storage::Save {
            let name = if n == 0 {
                &self.new_game
            } else {
                &self.rows[n - 1].name
            };
            self.draft.fill(name)
        }
        double
    }
    pub(crate) fn drag(&mut self, anchor: i32, y: i32, rect: Rect) {
        self.list.drag(anchor, y, self.count(), rect)
    }
    pub(crate) fn click_edit(&mut self, x: i32) {
        self.draft.click(x)
    }
    pub(crate) fn insert(&mut self, text: &str) {
        if self.mode == Storage::Save {
            self.draft.insert(text)
        }
    }
    pub(crate) fn key(&mut self, key: &str, rect: Rect) {
        if self.mode == Storage::Save && self.draft.key(key) {
            return;
        }
        if let Some(n) = self.list.move_key(key, self.count(), rect) {
            self.pick(Pick::Row(n), rect, None);
        }
    }
    pub(crate) fn draw(&self, c: &mut Canvas, rect: Rect, arrows: [Option<&Image>; 2]) {
        self.list
            .draw(c, rect, self.count(), arrows, |c, n, x, y, w| {
                let (label, time) = if n < self.mode.blank() {
                    (&self.blank, &self.new_time)
                } else {
                    let row = n - self.mode.blank();
                    (&self.rows[row].name, &self.times[row])
                };
                // Leave room for a two-digit hour and the AM/PM suffix when a
                // long list gives up the rightmost column to the scrollbar.
                let column = (w - 150).min(252);
                font::label(c, label, x, y, column - 5, 16, false, INK);
                font::label(c, time, x + column, y + 1, w - column, 12, false, INK);
            });
        if self.mode == Storage::Save {
            self.draft.draw(c)
        }
    }
}

#[derive(Default)]
pub(crate) struct ShellAssets {
    pub(crate) grip: Option<Image>,
    pub(crate) counter: Option<Image>,
    pub(crate) up: Option<Image>,
    pub(crate) down: Option<Image>,
}
impl ShellAssets {
    pub(crate) fn load(lib: &Library) -> Self {
        Self {
            grip: load_pcx(lib, "trakgrip.pcx"),
            counter: counter(lib),
            up: load_pcx(lib, "uparrowr.pcx"),
            down: load_pcx(lib, "dnarrowr.pcx"),
        }
    }
}
