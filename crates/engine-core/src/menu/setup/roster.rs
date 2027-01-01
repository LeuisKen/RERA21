//! Large skirmish rosters keep the classic columns and option controls.
//! Seat numbers are stable across pages. Selection, locks and undo are editor
//! state only and are never sent to the simulation.

use super::{
    COMPACT_ROWS, Config, DROP_BG, Field, OpenDrop, Panel, RANDOM_COLOR, ROW_H, Rect,
    SOLO_MAX_SEATS, Seat, YELLOW, apply_dropdown, contains, row_y, seat_active, seat_number,
    team_limit,
};
use crate::canvas::Canvas;
use crate::menu::{dialogs::bevel, font::label};
use crate::seat_color;
use rera21_profiles::seats::{COLOR_COUNT, MAX_TEAMS, TARGET_TEAM_SIZE};
use std::ops::Range;

const INK: [u8; 4] = [240, 224, 184, 255];
const DIM: [u8; 4] = [157, 157, 147, 255];
const BLACK: [u8; 4] = [10, 6, 6, 255];
const GOLD: [u8; 4] = [255, 174, 33, 255];
const SELECTED: [u8; 4] = [139, 19, 11, 255];

#[derive(Default)]
pub(super) struct Roster {
    page: usize,
    humans: u32,
    color_page: usize,
    digits: Option<usize>,
    wheel_remainder: f32,
    selected: Vec<bool>,
    pub(super) locked: Vec<bool>,
    undo: Option<Vec<Seat>>,
    colors: Vec<u8>,
}

#[derive(Clone, Copy)]
enum Batch {
    Cpu(u8),
    Auto,
    Armies,
    Pairs,
    Free,
    Undo,
    Clear,
}

const INDEX: Rect = (26, 501, 580, 44);
const TOOLS: [(Rect, &str, Batch); 10] = [
    ((105, 407, 92, 25), "簡單", Batch::Cpu(1)),
    ((201, 407, 92, 25), "中等", Batch::Cpu(2)),
    ((297, 407, 92, 25), "困難", Batch::Cpu(3)),
    ((393, 407, 92, 25), "關閉", Batch::Cpu(0)),
    ((497, 407, 108, 25), "撤銷上批", Batch::Undo),
    ((105, 437, 92, 25), "平均分隊", Batch::Auto),
    ((201, 437, 92, 25), "兩軍對壘", Batch::Armies),
    ((297, 437, 92, 25), "雙人組", Batch::Pairs),
    ((393, 437, 92, 25), "自由交戰", Batch::Free),
    ((497, 437, 108, 25), "取消選取", Batch::Clear),
];
const BACK: Rect = (345, 11, 58, 21);
const NEXT: Rect = (548, 11, 58, 21);

fn stamp(row: usize) -> Rect {
    (17, row_y(row) + 1, 35, ROW_H - 2)
}
fn lock(row: usize) -> Rect {
    (590, row_y(row) + 2, 23, ROW_H - 4)
}
fn roster_tab(page: usize, n: usize) -> Rect {
    let (x, y, w, h) = INDEX;
    let edge = |i: usize| i as i32 * w / n.div_ceil(COMPACT_ROWS) as i32;
    (x + edge(page), y, edge(page + 1) - edge(page), h)
}

fn button(c: &mut Canvas, rect: Rect, name: &str, hover: (i32, i32), enabled: bool) {
    let (x, y, w, h) = rect;
    let hot = enabled && contains(hover, rect);
    c.rect(x, y, w, h, BLACK);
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
    label(
        c,
        name,
        x + 2,
        y + (h - 13) / 2,
        w - 4,
        13,
        true,
        if enabled { YELLOW } else { DIM },
    );
}

impl Roster {
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub(super) fn sync_room(&mut self, reset: bool, local: usize, humans: u32) {
        if reset {
            *self = Self {
                page: local / COMPACT_ROWS,
                ..Default::default()
            };
        }
        self.humans = humans;
        self.colors.clear();
    }

    pub(super) fn draw_pages(&self, c: &mut Canvas, n: usize, hover: (i32, i32), english: bool) {
        let range = self.visible(n);
        button(
            c,
            BACK,
            if english { "Prev" } else { "上一页" },
            hover,
            range.start > 0,
        );
        button(
            c,
            NEXT,
            if english { "Next" } else { "下一页" },
            hover,
            range.end < n,
        );
        label(
            c,
            if english {
                "Type a slot number and press Enter"
            } else {
                "输入席位编号并按回车键定位"
            },
            53,
            14,
            286,
            13,
            false,
            INK,
        );
        for row in range.clone() {
            label(
                c,
                seat_number((row + 1) as u8, ""),
                17,
                row_y(row) + 5,
                35,
                13,
                true,
                INK,
            );
        }
        let pages = match self.digits {
            Some(number) => format!("{number} / {n}    Enter"),
            None => format!("{} - {} / {n}", range.start + 1, range.end),
        };
        label(c, &pages, 404, 14, 143, 13, true, INK);
    }

    pub(super) fn visible(&self, n: usize) -> Range<usize> {
        let first = self.page.min(n.saturating_sub(1) / COMPACT_ROWS) * COMPACT_ROWS;
        first..(first + COMPACT_ROWS).min(n)
    }

    pub(super) fn invalidate_undo(&mut self) {
        self.undo = None;
        self.colors.clear();
    }

    pub(super) fn preview_colors(&mut self, setup: &super::Setup, n: usize) {
        if self.colors.len() != n {
            let palette = setup.resolved_colors();
            self.colors.clear();
            self.colors.extend(
                (0..n).map(|i| {
                    palette[super::Setup::side_for_row(i) as usize].unwrap_or(RANDOM_COLOR)
                }),
            );
        }
    }

    pub(super) fn color(&self, row: usize) -> u8 {
        self.colors[row]
    }

    pub(super) fn protected_at(&self, xy: (i32, i32), n: usize) -> bool {
        self.visible(n).any(|i| {
            Self::marked(&self.locked, i)
                && contains(
                    xy,
                    (
                        super::COL_PLAYER.0,
                        row_y(i),
                        super::COL_TEAM.1 - super::COL_PLAYER.0 + 1,
                        ROW_H,
                    ),
                )
        })
    }

    fn marked(bits: &[bool], row: usize) -> bool {
        bits.get(row).copied().unwrap_or_default()
    }

    fn scoped(&self) -> bool {
        self.selected.contains(&true)
    }

    fn editable_by_batch(&self, row: usize, scoped: bool) -> bool {
        !Self::marked(&self.locked, row) && (!scoped || Self::marked(&self.selected, row))
    }

    fn apply(&mut self, batch: Batch, rows: &mut [Seat]) {
        self.colors.clear();
        let scoped = self.scoped();
        match batch {
            Batch::Undo => {
                if let Some(previous) = self.undo.take().filter(|prev| prev.len() == rows.len()) {
                    rows.copy_from_slice(&previous);
                }
                return;
            }
            Batch::Clear => {
                self.selected.clear();
                return;
            }
            _ => {}
        }
        let previous = rows.to_vec();
        if let Batch::Cpu(cpu) = batch {
            for (i, seat) in rows.iter_mut().enumerate().skip(1) {
                if self.editable_by_batch(i, scoped) {
                    super::set_cpu(seat, cpu);
                }
            }
        } else {
            let count = rows
                .iter()
                .enumerate()
                .filter(|&(i, &s)| seat_active(i, s))
                .count();
            let teams = match batch {
                Batch::Auto => count.div_ceil(TARGET_TEAM_SIZE).max(2),
                Batch::Armies => 2,
                Batch::Pairs => count / 2,
                _ => 0,
            }
            .min(MAX_TEAMS);
            // Account for protected members before filling the smallest teams.
            // A tie always goes to the lower numbered team.
            let mut sizes = [0usize; MAX_TEAMS + 1];
            for (i, &seat) in rows.iter().enumerate() {
                if !self.editable_by_batch(i, scoped) && seat_active(i, seat) {
                    sizes[seat.team as usize] += 1;
                }
            }
            for (i, seat) in rows.iter_mut().enumerate() {
                if !seat_active(i, *seat) || !self.editable_by_batch(i, scoped) {
                    continue;
                }
                let id = (1..=teams)
                    .min_by_key(|&t| sizes[t])
                    .filter(|&t| !matches!(batch, Batch::Pairs) || sizes[t] < 2)
                    .unwrap_or_default();
                seat.team = id as u8;
                sizes[id] += 1;
            }
        }
        if rows != previous.as_slice() {
            self.undo = Some(previous);
        }
    }

    pub(super) fn press(&mut self, xy: (i32, i32), rows: &mut [Seat]) -> bool {
        let n = rows.len();
        self.digits = None;
        if contains(xy, BACK) {
            self.page = self.page.saturating_sub(1);
            return true;
        }
        if contains(xy, NEXT) {
            self.page = (self.page + 1).min((n - 1) / COMPACT_ROWS);
            return true;
        }
        // LAN guests own their seats. Batch editing, locks and undo are
        // offline-only controls, including their old hit areas.
        if self.humans != 0 {
            return false;
        }
        for row in self.visible(n) {
            let bits = if contains(xy, stamp(row)) {
                &mut self.selected
            } else if contains(xy, lock(row)) {
                self.undo = None;
                &mut self.locked
            } else {
                continue;
            };
            bits.resize(n, false);
            bits[row] = !bits[row];
            return true;
        }
        if contains(xy, INDEX) {
            if let Some(i) = (0..n.div_ceil(COMPACT_ROWS)).find(|&i| contains(xy, roster_tab(i, n)))
            {
                self.page = i;
            }
            return true;
        }
        if let Some(&(_, _, batch)) = TOOLS.iter().find(|(r, _, _)| contains(xy, *r)) {
            self.apply(batch, rows);
            return true;
        }
        false
    }

    pub(super) fn draw(&self, c: &mut Canvas, rows: &[Seat], hover: (i32, i32)) {
        let n = rows.len();
        let range = self.visible(n);
        let mut present = 0;
        let mut teams = [false; MAX_TEAMS + 1];
        let mut locked = 0;
        let mut selected = 0;
        let scoped = self.scoped();
        let mut changed = 0;
        for (i, &seat) in rows.iter().enumerate() {
            if seat_active(i, seat) {
                present += 1;
                teams[seat.team as usize] = true;
            }
            locked += usize::from(Self::marked(&self.locked, i));
            selected += usize::from(Self::marked(&self.selected, i));
            changed += usize::from(i != 0 && self.editable_by_batch(i, scoped));
        }
        let team_count = teams[1..].iter().filter(|&&t| t).count();
        let status = format!(
            "參戰  {present} / {n}     電腦  {}     小隊  {team_count}",
            present - 1
        );
        label(c, &status, 23, 14, 317, 14, false, YELLOW);
        button(c, BACK, "上一頁", hover, range.start > 0);
        button(c, NEXT, "下一頁", hover, range.end < n);
        let at = if let Some(num) = self.digits {
            if (1..=n).contains(&num) {
                format!("定位  {num}  Enter")
            } else {
                format!("請輸入 1 - {n}")
            }
        } else {
            format!("第 {:03} - {:03} 席", range.start + 1, range.end)
        };
        label(c, &at, 404, 14, 143, 13, true, INK);
        label(c, "選取", 17, 35, 35, 13, true, YELLOW);
        label(c, "鎖", 590, 35, 23, 13, true, YELLOW);
        for i in range.clone() {
            let (x, y, w, h) = stamp(i);
            let hot = contains(hover, stamp(i));
            if Self::marked(&self.selected, i) || hot {
                c.rect(x, y, w, h, SELECTED);
                c.outline(x, y, w, h, GOLD);
            }
            label(
                c,
                &format!("{:03}", i + 1),
                x,
                y + 5,
                w,
                13,
                true,
                if i == 0 || hot { YELLOW } else { INK },
            );
            let (x, y, w, h) = lock(i);
            let locked = Self::marked(&self.locked, i);
            let ink = if locked || contains(hover, lock(i)) {
                GOLD
            } else {
                DIM
            };
            c.outline(x + if locked { 7 } else { 11 }, y + 3, 9, 9, ink);
            c.rect(
                x + 5,
                y + 9,
                w - 10,
                h - 12,
                if locked { ink } else { BLACK },
            );
            c.outline(x + 5, y + 9, w - 10, h - 12, ink);
            if locked {
                c.rect(x + 10, y + 11, 3, 5, BLACK);
            }
        }
        c.rect(17, 400, 598, 154, [5, 1, 1, 209]);
        bevel(c, (17, 400, 598, 154));
        label(c, "填滿電腦", 26, 413, 77, 14, true, YELLOW);
        label(c, "小隊編制", 26, 443, 77, 14, true, YELLOW);
        for (rect, text, batch) in TOOLS {
            let enabled = match batch {
                Batch::Undo => self.undo.is_some(),
                Batch::Clear => scoped,
                Batch::Cpu(_) => changed > 0,
                _ => true,
            };
            button(c, rect, text, hover, enabled);
        }
        let detail = if let Some(i) = range.clone().find(|&i| {
            contains(hover, (super::COL_COLOR.0, row_y(i), 48, ROW_H)) && seat_active(i, rows[i])
        }) {
            let color = self.color(i);
            let mode = if rows[i].color == RANDOM_COLOR {
                "自動配色"
            } else {
                "指定顏色"
            };
            format!("第 {} 席    {mode}  {}", i + 1, color_name(color))
        } else if self.protected_at(hover, n) || range.clone().any(|i| contains(hover, lock(i))) {
            "已鎖定的席位不參與修改，點選右側鎖頭切換".to_owned()
        } else if let Some(i) =
            (0..n.div_ceil(COMPACT_ROWS)).find(|&i| contains(hover, roster_tab(i, n)))
        {
            let a = i * COMPACT_ROWS;
            format!(
                "查看第 {} - {} 席    亮格為已參戰席位",
                a + 1,
                (a + COMPACT_ROWS).min(n)
            )
        } else {
            format!(
                "已選 {selected}    已鎖 {locked}    可填入 {changed} 名電腦    點編號多選，直接輸入席號定位"
            )
        };
        label(c, &detail, 27, 473, 578, 13, false, INK);
        for (i, page) in rows.chunks(COMPACT_ROWS).enumerate() {
            let r = roster_tab(i, n);
            let (x, y, w, h) = r;
            let current = i == range.start / COMPACT_ROWS;
            c.rect(x, y, w - 1, h, if current { SELECTED } else { BLACK });
            c.outline(
                x,
                y,
                w - 1,
                h,
                if current || contains(hover, r) {
                    GOLD
                } else {
                    [94, 80, 69, 255]
                },
            );
            label(
                c,
                seat_number((i * COMPACT_ROWS + 1) as u8, ""),
                x,
                y + 4,
                w - 1,
                12,
                true,
                if current { YELLOW } else { INK },
            );
            for (j, &seat) in page.iter().enumerate() {
                let id = i * COMPACT_ROWS + j;
                let ink = if Self::marked(&self.selected, id) {
                    YELLOW
                } else if id == 0 {
                    GOLD
                } else if seat.cpu == 0 {
                    [69, 53, 53, 255]
                } else {
                    super::BORDER
                };
                let cell = (w - 5) / 4;
                c.rect(
                    x + 2 + (j % 4) as i32 * cell,
                    y + 23 + (j / 4) as i32 * 8,
                    cell - 1,
                    6,
                    ink,
                );
            }
        }
    }
}

fn color_name(id: u8) -> &'static str {
    static COLORS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        (0..COLOR_COUNT)
            .map(|i| seat_color::label(i as u8, true))
            .collect()
    });
    COLORS.get(id as usize).map_or("隨機", String::as_str)
}

const COLOR_PAGE: usize = 30;

impl Panel {
    fn navigate_roster(&mut self, n: usize, key: &str) -> bool {
        let color = self.open.is_some_and(|d| d.field == Field::Color);
        let (at, last) = if color {
            (&mut self.roster.color_page, (COLOR_COUNT - 1) / COLOR_PAGE)
        } else {
            if self.open.is_some() {
                return true;
            }
            (&mut self.roster.page, (n - 1) / COMPACT_ROWS)
        };
        *at = match key {
            "Home" => 0,
            "End" => last,
            "PageDown" | "ArrowDown" | "ArrowRight" => (*at + 1).min(last),
            "PageUp" | "ArrowUp" | "ArrowLeft" => at.saturating_sub(1),
            _ => return false,
        };
        self.roster.digits = None;
        true
    }

    pub(in crate::menu) fn wheel(&mut self, lines: f32, players: usize) -> bool {
        if players <= COMPACT_ROWS || self.name.is_some() || self.drag.is_some() {
            return false;
        }
        self.roster.wheel_remainder += lines;
        if self.roster.wheel_remainder.abs() >= 1.0 {
            let key = if self.roster.wheel_remainder > 0.0 {
                "PageUp"
            } else {
                "PageDown"
            };
            self.roster.wheel_remainder = self.roster.wheel_remainder.fract();
            self.navigate_roster(super::seat_count(players), key);
        }
        true
    }

    pub(in crate::menu) fn roster_key(&mut self, key: &str, players: usize) -> bool {
        if players <= COMPACT_ROWS {
            return false;
        }
        let n = super::seat_count(players);
        if let Some(num) = self.roster.digits {
            match key {
                "Enter" | "NumpadEnter" => {
                    if (1..=n).contains(&num) {
                        self.roster.page = (num - 1) / COMPACT_ROWS;
                        self.roster.selected.resize(n, false);
                        self.roster.selected[num - 1] = true;
                    }
                    self.roster.digits = None;
                    return true;
                }
                "Escape" => {
                    self.roster.digits = None;
                    return true;
                }
                "Backspace" => {
                    self.roster.digits = (num >= 10).then_some(num / 10);
                    return true;
                }
                _ => {}
            }
        }
        if self.open.is_none()
            && let Some(digit) = key
                .strip_prefix("Digit")
                .or_else(|| key.strip_prefix("Numpad"))
                .unwrap_or(key)
                .parse::<usize>()
                .ok()
                .filter(|v| *v < 10)
        {
            let prefix = self.roster.digits.filter(|&v| v < 100).unwrap_or(0);
            self.roster.digits = Some(prefix * 10 + digit);
            return true;
        }
        if self.open.is_some() && matches!(key, "Enter" | "NumpadEnter") {
            self.open = None;
            return true;
        }
        self.navigate_roster(n, key)
    }
}

const SHEET: Rect = (26, 65, 580, 406);
const CANCEL: Rect = (518, 78, 72, 25);
const RESET: Rect = (429, 78, 80, 25);
const PREV_COLOR: Rect = (41, 427, 81, 27);
const NEXT_COLOR: Rect = (510, 427, 81, 27);

/// All numeric choices are visible together. Color sheets are paged so that
/// the swatch, name (or RGB value) and reservation state can be read together.
pub(super) struct Picker {
    open: OpenDrop,
    humans: u32,
    n: usize,
    values: Range<usize>,
    columns: usize,
    title: &'static str,
}

impl Roster {
    pub(super) fn reveal_color(&mut self, color: u8) {
        self.color_page = if color == RANDOM_COLOR {
            0
        } else {
            color as usize / COLOR_PAGE
        };
    }

    pub(super) fn picker_grid(&self, open: OpenDrop, n: usize) -> Option<Picker> {
        if n <= COMPACT_ROWS {
            return None;
        }
        let (values, columns, title) = match open.field {
            Field::Color => {
                let first = self.color_page * COLOR_PAGE;
                (first..(first + COLOR_PAGE).min(COLOR_COUNT), 5, "顏色")
            }
            Field::Start => (1..n + 1, 16, "起始位置"),
            Field::Team => (1..team_limit(n) + 1, 10, "小隊"),
            _ => return None,
        };
        Some(Picker {
            open,
            humans: self.humans,
            n,
            values,
            columns,
            title,
        })
    }
}

impl Picker {
    fn cell(&self, value: usize) -> Rect {
        let index = value - self.values.start;
        let step = match self.open.field {
            Field::Color => 51,
            Field::Start => 30,
            _ => 38,
        };
        let width = 550 / self.columns as i32;
        (
            41 + (index % self.columns) as i32 * width,
            113 + (index / self.columns) as i32 * step,
            width - 3,
            step - 3,
        )
    }

    fn hit(&self, xy: (i32, i32)) -> Option<usize> {
        self.values.clone().find(|&v| contains(xy, self.cell(v)))
    }

    fn current(&self, rows: &[Seat]) -> usize {
        let seat = rows[self.open.row];
        (match self.open.field {
            Field::Color => seat.color,
            Field::Start => seat.start,
            Field::Team => seat.team,
            _ => unreachable!(),
        }) as usize
    }

    fn owners(&self, rows: &[Seat]) -> [usize; SOLO_MAX_SEATS + 1] {
        let mut taken = [0; SOLO_MAX_SEATS + 1];
        for (i, &seat) in rows.iter().enumerate() {
            if !seat_active(i, seat) && !super::human(self.humans, i) {
                continue;
            }
            match self.open.field {
                Field::Color if seat.color != RANDOM_COLOR && i != self.open.row => {
                    taken[seat.color as usize] = i + 1
                }
                Field::Start if seat.start != 0 && i != self.open.row => {
                    taken[seat.start as usize] = i + 1
                }
                Field::Team => taken[seat.team as usize] += 1,
                _ => {}
            }
        }
        taken
    }

    pub(super) fn draw(&self, c: &mut Canvas, rows: &[Seat], hover: (i32, i32), locked: &[bool]) {
        let (x, y, w, h) = SHEET;
        c.labels.cover(x, y, w, h, c.w as i32);
        c.rect(x, y, w, h, BLACK);
        bevel(c, SHEET);
        c.outline(x + 4, y + 4, w - 8, h - 8, [147, 27, 22, 255]);
        label(
            c,
            &format!("第 {:03} 席     {}", self.open.row + 1, self.title),
            x + 17,
            y + 15,
            340,
            17,
            false,
            YELLOW,
        );
        button(
            c,
            RESET,
            if self.open.field == Field::Team {
                "無隊"
            } else {
                "隨機"
            },
            hover,
            true,
        );
        button(c, CANCEL, "取消", hover, true);
        let current = self.current(rows);
        let taken = self.owners(rows);
        let hot = self.hit(hover);
        for id in self.values.clone() {
            let (x, y, w, h) = self.cell(id);
            let disabled = taken[id] > 0
                && (self.open.field == Field::Color
                    || (self.open.field == Field::Start
                        && (self.humans != 0 || Roster::marked(locked, taken[id] - 1))));
            let hovered = hot == Some(id) && !disabled;
            let edge = if hovered {
                YELLOW
            } else if id == current {
                GOLD
            } else {
                [107, 70, 66, 255]
            };
            c.rect(
                x,
                y,
                w,
                h,
                if hovered || id == current {
                    SELECTED
                } else {
                    DROP_BG
                },
            );
            c.outline(x, y, w, h, edge);
            if self.open.field == Field::Color {
                c.rect(x + 5, y + 5, w - 10, 17, seat_color::rgba(id as u8));
                let used;
                let text = if disabled {
                    used = format!("第 {} 席", taken[id]);
                    &used
                } else {
                    color_name(id as u8)
                };
                label(
                    c,
                    text,
                    x + 2,
                    y + 26,
                    w - 4,
                    13,
                    true,
                    if disabled { DIM } else { YELLOW },
                );
            } else {
                let ink = if disabled {
                    DIM
                } else if taken[id] > 0 {
                    GOLD
                } else {
                    YELLOW
                };
                label(
                    c,
                    seat_number(id as u8, ""),
                    x,
                    y + (h - 14) / 2,
                    w,
                    14,
                    true,
                    ink,
                );
                if taken[id] > 0 {
                    c.rect(x + 3, y + h - 4, w - 6, 2, GOLD);
                }
            }
        }
        match self.open.field {
            Field::Color => {
                button(c, PREV_COLOR, "上一頁", hover, self.values.start > 0);
                button(
                    c,
                    NEXT_COLOR,
                    "下一頁",
                    hover,
                    self.values.end < COLOR_COUNT,
                );
                let info = format!(
                    "{} - {}   /   {}       已用顏色標示席號",
                    self.values.start + 1,
                    self.values.end,
                    COLOR_COUNT
                );
                label(c, &info, 128, 433, 376, 13, true, INK);
            }
            Field::Start => {
                let info = match hot.filter(|&id| taken[id] != 0) {
                    Some(id) if Roster::marked(locked, taken[id] - 1) => {
                        format!("第 {} 席已鎖定，請先解鎖", taken[id])
                    }
                    Some(id) => format!("選擇後與第 {} 席交換位置", taken[id]),
                    None => "底線標示已選位置，選擇該位置可與對方交換".into(),
                };
                label(c, &info, 41, 433, 550, 14, true, INK);
            }
            Field::Team => {
                let info = match hot {
                    Some(id) => format!("第 {id} 隊    目前 {} 人", taken[id]),
                    None => "底線標示現有小隊，選擇空隊可建立新小隊".into(),
                };
                label(c, &info, 41, 433, 550, 14, true, INK);
            }
            _ => unreachable!(),
        }
    }
}

impl Panel {
    pub(super) fn pick_cell(&mut self, picker: Picker, cfg: &mut Config, xy: (i32, i32)) {
        if picker.open.field == Field::Color {
            if contains(xy, PREV_COLOR) {
                self.navigate_roster(picker.n, "PageUp");
                return;
            }
            if contains(xy, NEXT_COLOR) {
                self.navigate_roster(picker.n, "PageDown");
                return;
            }
        }
        let choice = if contains(xy, RESET) {
            if picker.open.field == Field::Color {
                RANDOM_COLOR as usize
            } else {
                0
            }
        } else if let Some(id) = picker.hit(xy) {
            let taken = picker.owners(&cfg.setup.rows[..picker.n])[id];
            if taken > 0
                && (picker.open.field == Field::Color
                    || (picker.open.field == Field::Start
                        && (self.room.is_some() || Roster::marked(&self.roster.locked, taken - 1))))
            {
                return;
            }
            id
        } else {
            if contains(xy, CANCEL) || !contains(xy, SHEET) {
                self.open = None;
            }
            return;
        };
        self.roster.invalidate_undo();
        apply_dropdown(cfg, picker.open, choice, picker.n);
        self.open = None;
    }
}
