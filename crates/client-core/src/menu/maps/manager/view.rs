use super::super::{Canvas, HOVER, SELECT, YELLOW, list::Layout, random::button};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use super::store;
use super::{Focus, Manager, Rect, Tab};
use crate::menu::{dialogs::contains, font::label};

const GOLD: [u8; 4] = [247, 212, 144, 255];
const DARK: [u8; 4] = [17, 4, 4, 255];
const TABS: [(Tab, &str, Rect); 3] = [
    (Tab::Library, "我的地圖", (62, 77, 166, 35)),
    (Tab::Disk, "搜尋目錄", (233, 77, 166, 35)),
    (Tab::Web, "線上地圖", (404, 77, 166, 35)),
];
pub(super) const FIELD: Rect = (62, 123, 288, 32);
pub(super) const FILTER: Rect = (70, 173, 288, 22);
const RESET: Rect = (354, 123, 54, 32);
const PICK: Rect = (412, 123, 74, 32);
const GO: Rect = (490, 123, 80, 32);
const PREV: Rect = (62, 462, 86, 30);
const NEXT: Rect = (153, 462, 86, 30);
const REMOVE: Rect = (450, 462, 120, 30);
const LIST: Rect = (62, 169, 508, 281);
const TOP: i32 = 201;
const ROW: i32 = 24;
pub(super) const ROWS: usize = 10;

impl Manager {
    fn first(&self) -> usize {
        self.selected / ROWS * ROWS
    }

    pub(in crate::menu::maps) fn press(
        &mut self,
        xy: (i32, i32),
        committed: &str,
        candidate: &str,
    ) {
        if self.busy() {
            return;
        }
        self.focus = None;
        if contains(xy, REMOVE) && self.tab == Tab::Library {
            self.remove(committed, candidate);
            return;
        }
        if self.confirming {
            self.confirming = false;
            self.notice.clear();
        }
        for (tab, _, rect) in TABS {
            if contains(xy, rect) {
                self.switch(tab);
                return;
            }
        }
        if contains(xy, FILTER) && !self.items.is_empty() {
            self.focus = Some(Focus::Filter);
            return;
        }
        if contains(xy, GO) {
            self.search();
        } else if contains(xy, PICK) {
            #[cfg(any(target_os = "ios", target_os = "android"))]
            match self.tab {
                Tab::Library | Tab::Disk => {
                    self.selection = crate::host_hooks::pick_map(self.tab == Tab::Disk);
                    if self.selection.is_none() {
                        self.notice = "無法開啟檔案選擇器".into();
                    }
                }
                Tab::Web => {
                    if let Some(text) = crate::host_hooks::read_clipboard() {
                        self.sources.server.clear();
                        self.focus = Some(Focus::Source);
                        self.input(text.trim());
                    }
                }
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            match self.tab {
                Tab::Library => {
                    if let Err(e) =
                        store::directory(self.profile).and_then(crate::asset_setup::open_folder)
                    {
                        self.notice = e;
                    }
                }
                Tab::Disk =>
                {
                    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        self.sources.folder = path.to_string_lossy().into_owned();
                        self.search();
                    }
                }
                Tab::Web => {
                    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                    if let Ok(text) = arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                        self.sources.server.clear();
                        self.focus = Some(Focus::Source);
                        self.input(text.trim());
                    }
                }
            }
        } else if self.tab != Tab::Library && contains(xy, RESET) {
            self.clear_results();
            self.field().clear();
            self.focus = Some(Focus::Source);
        } else if self.tab != Tab::Library && contains(xy, FIELD) {
            self.focus = Some(Focus::Source);
        } else if contains(xy, PREV) && self.first() > 0 {
            self.scroll(-(ROWS as isize));
        } else if contains(xy, NEXT) && self.first() + ROWS < self.matches.len() {
            self.scroll(ROWS as isize);
        } else if contains(xy, LIST) && xy.1 >= TOP {
            let row = ((xy.1 - TOP) / ROW) as usize;
            let idx = self.first() + row;
            if row < ROWS && idx < self.matches.len() {
                self.jump(idx);
            }
        }
    }

    pub(in crate::menu::maps) fn draw_notice(&self, c: &mut Canvas) {
        label(c, &self.notice, 42, 524, 552, 14, true, YELLOW);
    }

    pub(in crate::menu::maps) fn draw(&self, c: &mut Canvas, layout: Layout, hover: (i32, i32)) {
        let title = if self.profile == crate::library::ProfileId::Yuri {
            "地圖管理   /   尤里的復仇"
        } else {
            "地圖管理   /   紅色警戒 2"
        };
        label(c, title, 62, 37, 508, 21, true, YELLOW);
        let mut control = |rect, text: &str, active, disabled| {
            button(
                c,
                layout,
                rect,
                text,
                hover,
                active,
                self.busy() || disabled,
            )
        };
        for (tab, name, rect) in TABS {
            control(rect, name, tab == self.tab, false);
        }
        let local = self.tab == Tab::Library;
        if !local {
            control(RESET, "清除", false, false);
        }
        control(
            PICK,
            match self.tab {
                Tab::Library if cfg!(any(target_os = "ios", target_os = "android")) => "匯入檔案",
                Tab::Disk if cfg!(any(target_os = "ios", target_os = "android")) => "選擇目錄",
                Tab::Library => "開啟目錄",
                Tab::Disk => "選擇",
                Tab::Web => "貼上",
            },
            false,
            false,
        );
        control(GO, if local { "重新整理" } else { "搜尋" }, false, false);
        control(PREV, "上一頁", false, self.first() == 0);
        control(
            NEXT,
            "下一頁",
            false,
            self.first() + ROWS >= self.matches.len(),
        );
        let item = self.current();
        if local {
            control(
                REMOVE,
                if self.confirming {
                    "確認移除"
                } else {
                    "移除副本"
                },
                self.confirming,
                !item.is_some_and(|i| i.installed()),
            );
        }
        if local {
            label(
                c,
                if cfg!(any(target_os = "ios", target_os = "android")) {
                    "匯入單張地圖，或到「搜尋目錄」選資料夾。"
                } else {
                    "可直接放入地圖檔，選取時保留原件。"
                },
                62,
                131,
                342,
                15,
                false,
                GOLD,
            );
        } else {
            let (x, y, w, h) = FIELD;
            c.rect(x, y, w, h, DARK);
            layout.frame(c, FIELD);
            if self.focus == Some(Focus::Source) {
                c.outline(x + 2, y + 2, w - 4, h - 4, YELLOW);
            }
            let hint = if self.tab == Tab::Disk {
                "輸入或選擇地圖目錄"
            } else {
                "https://…/maps/manifest.json"
            };
            let source = self.source();
            let start = source.char_indices().rev().nth(28).map_or(0, |(i, _)| i);
            label(
                c,
                if source.is_empty() {
                    hint
                } else {
                    &source[start..]
                },
                x + 7,
                y + 8,
                w - 14,
                14,
                false,
                if source.is_empty() { GOLD } else { YELLOW },
            );
        }
        let (x, y, w, h) = LIST;
        c.rect(x, y, w, h, DARK);
        layout.frame(c, LIST);
        if self.items.is_empty() {
            label(c, "地圖名稱", 72, y + 8, 280, 14, false, GOLD);
        } else {
            let (x, y, w, h) = FILTER;
            let focus = self.focus == Some(Focus::Filter);
            c.outline(x, y, w, h, if focus { YELLOW } else { [120, 63, 45, 255] });
            let text = if !self.filter.is_empty() {
                &self.filter
            } else if focus {
                "_"
            } else {
                "按名稱或檔名篩選…"
            };
            label(
                c,
                text,
                x + 6,
                y + 4,
                w - 12,
                14,
                false,
                if focus { YELLOW } else { GOLD },
            );
        }
        for (text, x) in [("席位", 382), ("大小", 449)] {
            label(c, text, x, y + 8, 90, 14, false, GOLD);
        }
        c.rect(70, TOP - 3, 492, 1, [160, 47, 25, 255]);
        for (row, &idx) in self
            .matches
            .iter()
            .skip(self.first())
            .take(ROWS)
            .enumerate()
        {
            let item = &self.items[idx];
            let y = TOP + ROW * row as i32;
            if self.first() + row == self.selected {
                c.rect(66, y, w - 8, ROW, SELECT);
            } else if contains(hover, (66, y, w - 8, ROW)) {
                c.rect(66, y, w - 8, ROW, HOVER);
            }
            let seats = if item.players == 0 {
                "—".into()
            } else {
                item.players.to_string()
            };
            let size = if item.size == 0 {
                "—".into()
            } else {
                format!("{} KiB", item.size.div_ceil(1024))
            };
            label(c, &item.title, 72, y + 4, 302, 15, false, YELLOW);
            label(c, &seats, 382, y + 4, 56, 15, false, GOLD);
            label(c, &size, 449, y + 4, 110, 15, false, GOLD);
        }
        if !self.items.is_empty() && self.matches.is_empty() {
            label(c, "沒有符合條件的地圖", x, 304, w, 15, true, GOLD);
        }
        if self.items.is_empty() && !self.busy() {
            let hint = match self.tab {
                Tab::Library => "將隨機地圖存進地圖庫，或從其他來源匯入。",
                Tab::Disk => "搜尋所選資料夾與子資料夾中的遭遇戰地圖。",
                Tab::Web => "輸入地圖伺服器或清單網址，按「搜尋」檢視列表。",
            };
            label(c, hint, x + 8, 304, w - 16, 15, true, GOLD);
        }
        let page = format!(
            "{} / {}    共 {} 張",
            self.first() / ROWS + 1,
            self.matches.len().div_ceil(ROWS).max(1),
            self.matches.len()
        );
        label(c, &page, 243, 469, 198, 14, true, GOLD);
        if !self.notice.is_empty() {
            self.draw_notice(c);
        } else if let Some(item) = item {
            label(c, &item.location, 58, 505, 516, 13, false, GOLD);
            label(
                c,
                if item.installed() {
                    "按「選取地圖」加入候選。"
                } else {
                    "按「匯入並選取」將副本儲存至「我的地圖」。"
                },
                58,
                530,
                516,
                14,
                true,
                YELLOW,
            );
        }
    }
}
