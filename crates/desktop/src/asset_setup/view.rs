//! Fixed logical pixels match the rest of the desktop shell. Both rendering
//! and hit testing consume the same controls, including the confirmation page.
use super::{Action, Canvas, Page, ProfileId, Rect, Relaxed, Tab, contains};
use crate::menu::font::{label, label_wrap, line_width};

type Color = [u8; 4];
const INK: Color = [236, 243, 249, 255];
const MUTED: Color = [156, 176, 192, 255];
const DIM: Color = [109, 135, 150, 255];
const MINT: Color = [104, 225, 198, 255];
const DARK: Color = [8, 23, 30, 255];
const RULE: Color = [48, 69, 83, 255];
const RED: Color = [255, 143, 122, 255];
const SHEET: Color = [18, 32, 44, 255];
pub(super) const FIELD: Rect = (148, 510, 816, 68);
pub(super) struct Button {
    pub id: Action,
    pub rect: Rect,
    title: String,
    selected: bool,
}

impl Page {
    pub(super) fn buttons(&self) -> Vec<Button> {
        use Action::*;
        let mut controls = Vec::with_capacity(14);
        let mut add = |id, rect, title: &str, selected| {
            controls.push(Button {
                id,
                rect,
                title: title.into(),
                selected,
            })
        };
        let primary = (802, 832, 370, 70);
        let back = (108, 832, 208, 70);
        let item = self.entries.get(self.index);
        let managed = item.is_some_and(|e| e.managed());
        if self.job.is_some() || self.confirm {
            add(Cancel, back, self.t("取消", "Cancel"), false);
            if self.confirm {
                add(
                    Confirm,
                    primary,
                    if managed {
                        self.t("确认删除副本", "Delete imported copy")
                    } else {
                        self.t("确认解除关联", "Unlink folder")
                    },
                    false,
                );
            }
            return controls;
        }
        add(
            Language,
            (1000, 42, 172, 48),
            self.t("English", "中文"),
            false,
        );
        for (i, (tab, title)) in [
            (
                super::Tab::Local,
                self.t("本地资源", "Local files").to_owned(),
            ),
            (
                super::Tab::Web,
                self.t("从网址下载", "Download from URL").into(),
            ),
            (
                super::Tab::Storage,
                format!(
                    "{}  ({})",
                    self.t("资源管理", "Storage"),
                    self.entries.len()
                ),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            add(
                Tab(tab),
                (108 + i as i32 * 355, 266, 354, 74),
                &title,
                self.tab == tab,
            );
        }
        add(
            Back,
            back,
            if self.return_roots.is_empty() {
                self.t("退出", "Quit")
            } else {
                self.t("返回主菜单", "Back to menu")
            },
            false,
        );
        if self.tab == super::Tab::Storage {
            if item.is_some() {
                if self.index > 0 {
                    add(
                        Previous,
                        (878, 376, 120, 52),
                        self.t("上一个", "Previous"),
                        false,
                    );
                }
                if self.index + 1 < self.entries.len() {
                    add(Next, (1010, 376, 122, 52), self.t("下一个", "Next"), false);
                }
                add(
                    Verify,
                    (148, 644, 214, 60),
                    self.t("校验文件", "Verify files"),
                    false,
                );
                add(
                    Remove,
                    (384, 644, 264, 60),
                    if managed {
                        self.t("移除副本", "Remove copy")
                    } else {
                        self.t("解除关联", "Unlink folder")
                    },
                    false,
                );
                add(Launch, primary, self.t("使用并启动", "Use and play"), false);
            }
            return controls;
        }
        add(
            Profile(ProfileId::Ra2),
            (392, 374, 364, 58),
            self.t("红色警戒 2", "Red Alert 2"),
            self.profile == ProfileId::Ra2,
        );
        add(
            Profile(ProfileId::Yuri),
            (768, 374, 364, 58),
            self.t("尤里的复仇", "Yuri’s Revenge"),
            self.profile == ProfileId::Yuri,
        );
        add(Field, FIELD, "", self.editing);
        add(Paste, (978, 510, 154, 68), self.t("粘贴", "Paste"), false);
        if self.tab == super::Tab::Local {
            add(
                Folder,
                (148, 598, 214, 60),
                self.t("选择文件夹", "Choose folder"),
                false,
            );
            add(
                File,
                (374, 598, 220, 60),
                self.t("选择文件", "Choose file"),
                false,
            );
            if !self.is_zip() {
                add(
                    Link,
                    (694, 598, 214, 60),
                    self.t("直接使用", "Use in place"),
                    !self.copy,
                );
            }
            add(
                Copy,
                (918, 598, 214, 60),
                self.t("导入副本", "Import copy"),
                self.copy || self.is_zip(),
            );
            add(
                Launch,
                primary,
                if self.copy || self.is_zip() {
                    self.t("导入并启动", "Import and play")
                } else {
                    self.t("校验并启动", "Verify and play")
                },
                false,
            );
        } else {
            add(
                Launch,
                primary,
                self.t("下载并启动", "Download and play"),
                false,
            );
        }
        controls
    }

    pub(super) fn draw(&self, c: &mut Canvas) {
        backdrop(c);
        let text = |c: &mut Canvas, s: &str, x, y, w, size, color| {
            label(c, s, x, y, w, size, false, color)
        };
        text(c, "RERA21", 172, 48, 256, 30, INK);
        let storage = self.tab == Tab::Storage;
        let (title, subtitle) = if self.confirm {
            if self.entries[self.index].managed() {
                (
                    self.t("移除已导入的副本？", "Remove this copy?"),
                    self.t(
                        "将删除下面的游戏副本。原始文件、存档和设置会保留。",
                        "Only the imported files below will be deleted. Original files, saves and settings are kept.",
                    ),
                )
            } else {
                (
                    self.t("解除文件夹关联？", "Unlink this folder?"),
                    self.t(
                        "只会从列表中移除该路径，原文件会保留。",
                        "This removes the saved location. The original files stay where they are.",
                    ),
                )
            }
        } else if storage {
            (
                self.t("资源管理", "Storage"),
                self.t(
                    "切换游戏资源，检查文件或移除不再使用的副本。",
                    "Switch game data, verify files or remove an imported copy.",
                ),
            )
        } else {
            (
                self.t("游戏资源", "Game data"),
                self.t(
                    "选择你拥有的游戏文件。验证通过后，下次启动会自动载入。",
                    "Choose game files you own. Once verified, they’ll load automatically next time.",
                ),
            )
        };
        text(c, title, 108, 128, 1030, 54, INK);
        text(c, subtitle, 110, 205, 1040, 23, MUTED);
        c.rect(108, 266, 1064, 474, SHEET);
        c.outline(108, 266, 1064, 474, RULE);
        if let Some(job) = &self.job {
            let downloading = job.progress.downloading.load(Relaxed);
            let bytes = job.progress.bytes.load(Relaxed);
            let title = if downloading {
                self.t("正在下载 ZIP 文件…", "Downloading ZIP…")
            } else {
                self.t("正在处理游戏资源…", "Checking game files…")
            };
            text(c, title, 158, 402, 950, 36, INK);
            text(
                c,
                &format!("{:.1} MiB", bytes as f64 / 1048576.0),
                158,
                485,
                950,
                27,
                MINT,
            );
            text(
                c,
                self.t(
                    "验证完成前不会更改当前资源。",
                    "Your current files stay in use until verification completes.",
                ),
                158,
                573,
                950,
                22,
                MUTED,
            );
        } else if storage {
            let managed = self
                .entries
                .iter()
                .filter(|e| e.managed())
                .map(|e| e.bytes)
                .sum::<u64>();
            if let Some(e) = self.entries.get(self.index) {
                let kind = if e.managed() {
                    self.t("已导入", "Imported")
                } else {
                    self.t("已关联", "Linked")
                };
                text(
                    c,
                    &format!(
                        "{:02} / {:02}     {}     ·     {:.1} MiB",
                        self.index + 1,
                        self.entries.len(),
                        kind,
                        e.bytes as f64 / 1048576.0
                    ),
                    148,
                    387,
                    726,
                    22,
                    MINT,
                );
                let name = if e.profile == ProfileId::Ra2 {
                    self.t("红色警戒 2", "Red Alert 2")
                } else {
                    self.t("尤里的复仇", "Yuri’s Revenge")
                };
                text(c, name, 148, 459, 984, 35, INK);
                if let Some(base) = &self.base
                    && let Ok(path) = e.path(base)
                {
                    label_wrap(c, &path.to_string_lossy(), 148, 519, 984, 72, 21, MUTED);
                }
                text(
                    c,
                    &e.profile.required().join("    /    "),
                    148,
                    595,
                    986,
                    20,
                    DIM,
                );
                if self.confirm {
                    text(
                        c,
                        self.t("确认操作", "Confirm removal"),
                        148,
                        293,
                        936,
                        24,
                        RED,
                    );
                    c.rect(148, 344, 984, 1, RULE);
                }
            } else {
                text(
                    c,
                    self.t("还没有保存的资源", "No saved game data"),
                    148,
                    448,
                    972,
                    34,
                    INK,
                );
                text(
                    c,
                    self.t(
                        "选择「本地资源」来关联游戏目录或导入 ZIP 包。",
                        "Choose Local files to link a folder or import a ZIP.",
                    ),
                    148,
                    518,
                    972,
                    23,
                    MUTED,
                );
            }
            if !self.confirm {
                text(
                    c,
                    &format!(
                        "{}   {:.1} MiB",
                        self.t("导入文件总计", "Total imports"),
                        managed as f64 / 1048576.0
                    ),
                    724,
                    661,
                    410,
                    22,
                    MUTED,
                );
            }
        } else {
            text(
                c,
                self.t("游戏版本", "Game version"),
                148,
                389,
                220,
                23,
                INK,
            );
            text(
                c,
                &format!(
                    "{}    {}",
                    self.t("所需文件", "Required"),
                    self.profile.required().join("    /    ")
                ),
                148,
                457,
                980,
                21,
                MUTED,
            );
            let note = if self.tab == Tab::Web {
                text(
                    c,
                    self.t(
                        "输入你有权使用的 HTTPS ZIP 直链。",
                        "Enter a direct HTTPS link to a ZIP you have permission to use.",
                    ),
                    148,
                    614,
                    984,
                    23,
                    INK,
                );
                self.t(
                    "仅在点击下载时联网。不会保存网址。压缩包和导入文件各限 1 GiB。",
                    "The URL is never saved. The ZIP and extracted files are each limited to 1 GiB.",
                )
            } else if self.copy || self.is_zip() {
                self.t(
                    "只复制上方列出的文件，原始文件保持不变。导入上限为 1 GiB。",
                    "Only the listed files are copied. Originals are left untouched. Imports are limited to 1 GiB.",
                )
            } else {
                self.t(
                    "直接读取原文件，不占用额外空间。也可以将文件夹或 ZIP 拖到窗口中。",
                    "Read files without copying. You can also drop a folder or ZIP onto this window.",
                )
            };
            text(c, note, 148, 685, 986, 21, MUTED);
        }
        for btn in self.buttons() {
            self.button(c, btn);
        }
        if let Some((msg, error)) = &self.status {
            label_wrap(
                c,
                msg,
                110,
                756,
                1060,
                64,
                22,
                if *error { RED } else { MINT },
            );
        }
    }

    fn button(&self, c: &mut Canvas, b: Button) {
        let (x, y, w, h) = b.rect;
        let hot = self.hover.is_some_and(|pt| contains(pt, b.rect));
        let down = hot && self.pressed == Some(b.id);
        let tab = matches!(b.id, Action::Tab(_));
        let primary = matches!(b.id, Action::Launch | Action::Confirm);
        let accent = if matches!(b.id, Action::Remove | Action::Confirm) {
            RED
        } else {
            MINT
        };
        let fill = if primary {
            if hot { INK } else { accent }
        } else if b.id == Action::Field {
            DARK
        } else if b.selected {
            [27, 60, 66, 255]
        } else if hot {
            [40, 61, 76, 255]
        } else if tab {
            [13, 24, 34, 255]
        } else {
            [25, 43, 57, 255]
        };
        c.rect(x, y, w, h, if down { MUTED } else { fill });
        if !primary {
            if tab && b.selected {
                c.rect(x, y, w, 4, MINT);
            } else if !tab {
                c.outline(x, y, w, h, if b.selected || hot { accent } else { RULE });
            }
        }
        if b.id == Action::Field {
            let width = w - 40;
            let value = self.text();
            let mut tail = value;
            if let Some((i, _)) = tail.char_indices().rev().nth(120) {
                tail = &tail[i..];
            }
            while line_width(tail, 22) > width - 6 && !tail.is_empty() {
                tail = &tail[tail.chars().next().unwrap().len_utf8()..];
            }
            let used = line_width(tail, 22);
            if self.select_all {
                c.rect(x + 17, y + 15, used + 6, 38, [53, 98, 124, 255]);
            }
            let shown = if !value.is_empty() {
                tail
            } else if self.tab == Tab::Web {
                "https://…/assets.zip"
            } else {
                self.t(
                    "选择或拖入游戏目录、MIX 文件或 ZIP 包",
                    "Select or drop a folder, MIX file or ZIP",
                )
            };
            label(
                c,
                shown,
                x + 20,
                y + 21,
                width,
                22,
                false,
                if value.is_empty() { DIM } else { INK },
            );
            if self.editing {
                c.rect(x + 20 + used, y + 18, 2, 32, MINT);
            }
            return;
        }
        let size = if primary || tab { 24 } else { 21 };
        let ink = if primary || down {
            DARK
        } else if b.selected || b.id == Action::Remove {
            accent
        } else if tab {
            MUTED
        } else {
            INK
        };
        label(
            c,
            &b.title,
            x + 6,
            y + (h - size) / 2 - 2,
            w - 12,
            size as u32,
            true,
            ink,
        );
    }
}

fn backdrop(c: &mut Canvas) {
    c.clear([9, 18, 27, 255]);
    for i in (0..1280).step_by(48) {
        c.rect(i, 0, 1, 960, [13, 25, 35, 255]);
    }
    for j in (0..960).step_by(48) {
        c.rect(0, j, 1280, 1, [13, 25, 35, 255]);
    }
    // A small, self-drawn chevron mark and range rings need no game artwork.
    for i in 0..38i32 {
        let y = 52 + (19 - i).abs() / 2;
        c.rect(109 + i, y, 1, 7, MINT);
        c.rect(109 + i, y + 13, 1, 7, MINT);
    }
    for radius in [76i32, 104, 132, 160, 188] {
        for dx in -radius..=radius {
            let dy = ((radius * radius - dx * dx) as f32).sqrt().round() as i32;
            for sign in [-1, 1] {
                c.rect(1070 + dx, 266 + dy * sign, 1, 1, [29, 57, 67, 255]);
                c.rect(1070 + dy * sign, 266 + dx, 1, 1, [29, 57, 67, 255]);
            }
        }
    }
    c.rect(108, 105, 1064, 1, RULE);
    c.rect(108, 105, 112, 2, MINT);
}
