use super::{Command, Entry, Field, Page, Panel, ProfileId, Stage};
use crate::{
    asset_setup::{
        Action, Rect,
        skin::{self, ALERT, Color, DIM, GOLD, Key, LIGHT, RULE, TEXT},
        view::fitted_size,
    },
    canvas::Canvas,
    menu::font::{label, label_wrap, line_width},
};
use std::sync::atomic::Ordering::Relaxed;

const BACK: Rect = (108, 832, 208, 70);
const PLAY: Rect = (802, 832, 370, 70);
const ROWS: usize = 4;

fn readable_bytes(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1048576 => format!("{:.1} KiB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MiB", bytes as f64 / 1048576.0),
    }
}

// Find a suffix whose measured width leaves space for the text caret.
fn field_tail(value: &str, width: i32) -> &str {
    if line_width(value, 22) <= width {
        return value;
    }
    let (mut lo, mut hi) = (0, value.len());
    while lo < hi {
        let mut middle = lo + (hi - lo) / 2;
        while !value.is_char_boundary(middle) {
            middle -= 1;
        }
        if line_width(&value[middle..], 22) > width {
            lo = middle + value[middle..].chars().next().unwrap().len_utf8();
        } else {
            hi = middle;
        }
    }
    &value[lo..]
}

impl Field {
    pub(super) fn rect(self) -> Rect {
        match self {
            Self::Name => (143, 312, 644, 60),
            Self::Version => (810, 312, 325, 60),
        }
    }
}

impl Page {
    pub(in crate::asset_setup) fn mod_heading(&self) -> (&str, &str) {
        if let Some(worker) = &self.mods.worker {
            let title = match worker.stage {
                Stage::Import => self.t("检查 MOD 文件", "Checking mod files"),
                Stage::Install => self.t("安装 MOD", "Installing mod"),
                Stage::Mount | Stage::Restore => self.t("加载游戏资源", "Loading game data"),
                Stage::Remove => self.t("移除 MOD", "Removing mod"),
            };
            return (
                title,
                self.t(
                    "原始文件不会被修改。",
                    "Your original files stay untouched.",
                ),
            );
        }
        match self.mods.panel {
            Panel::List => (
                self.t("MOD 管理", "Mod manager"),
                self.t(
                    "每次启用一个 MOD。可直接拖入文件夹、ZIP、MIX 或多个资源文件。",
                    "Use one mod at a time. Drop a folder, ZIP, MIX or several game files here.",
                ),
            ),
            Panel::Import => (
                self.t("导入 MOD", "Import a mod"),
                self.t(
                    "选择已有的 MOD 包，无需重新打包。",
                    "Choose a mod package. No repacking is needed.",
                ),
            ),
            Panel::Review(_) => (
                self.t("确认 MOD 信息", "Review mod"),
                self.t(
                    "检查名称、版本和基础游戏。点击输入框可修改信息。",
                    "Check the base game. Select the name or version to edit it.",
                ),
            ),
            Panel::Confirm => (
                self.t("移除这个 MOD？", "Remove this mod?"),
                self.t(
                    "原始文件、存档和基础资源会保留。",
                    "Original files, saved games and base game data will be kept.",
                ),
            ),
        }
    }

    pub(in crate::asset_setup) fn mod_controls(
        &self,
        add: &mut impl FnMut(Action, Rect, &str, bool),
    ) {
        use Command::*;
        let mut button =
            |cmd, rect, title: &str, selected| add(Action::Mod(cmd), rect, title, selected);
        if let Some(worker) = &self.mods.worker {
            if worker.stage != Stage::Remove {
                button(Back, BACK, self.t("取消", "Cancel"), false);
            }
            return;
        }
        if self.mods.modal() {
            button(Back, BACK, self.t("取消", "Cancel"), false);
        }
        match &self.mods.panel {
            Panel::List => {
                let index = self.mods.selected;
                let len = self.mods.entries.len();
                let start = index / ROWS * ROWS;
                if index > 0 {
                    button(
                        Previous,
                        (326, 358, 90, 45),
                        self.t("上一项", "Prev"),
                        false,
                    );
                }
                if index + 1 < len {
                    button(Next, (424, 358, 90, 45), self.t("下一项", "Next"), false);
                }
                for i in start..len.min(start + ROWS) {
                    button(
                        Row(i),
                        (136, 418 + (i - start) as i32 * 76, 378, 71),
                        "",
                        i == index,
                    );
                }
                button(
                    Import,
                    (328, 832, 196, 70),
                    self.t("导入 MOD", "Import mod"),
                    false,
                );
                button(
                    Restore,
                    (536, 832, 254, 70),
                    self.t("恢复原版", "Play base game"),
                    false,
                );
                if let Some(entry) = self.mods.selection() {
                    button(
                        Open,
                        (562, 657, 268, 58),
                        if cfg!(target_os = "macos") {
                            self.t("在访达中显示", "Show in Finder")
                        } else {
                            self.t("打开目录", "Open folder")
                        },
                        false,
                    );
                    if !self.mods.active(entry) {
                        button(
                            Remove,
                            (850, 657, 285, 58),
                            if entry.managed() {
                                self.t("删除副本", "Remove copy")
                            } else {
                                self.t("解除关联", "Unlink folder")
                            },
                            false,
                        );
                    }
                    let text = if self.mods.failed(entry) {
                        self.t("重新加载", "Try again")
                    } else if self.mods.active(entry) {
                        self.t("继续游戏", "Play current mod")
                    } else if entry.extensions.is_empty() {
                        self.t("启用并启动", "Enable and play")
                    } else {
                        self.t("仅载入兼容内容", "Play compatible content")
                    };
                    button(Play, PLAY, text, false);
                }
            }
            Panel::Import => {
                button(
                    Folder,
                    (204, 578, 407, 74),
                    self.t("选择文件夹", "Choose folder"),
                    false,
                );
                button(
                    Files,
                    (669, 578, 407, 74),
                    self.t("选择文件", "Choose files"),
                    false,
                );
            }
            Panel::Review(review) => {
                let entry = &review.package.entry;
                for field in [super::Field::Name, super::Field::Version] {
                    button(Field(field), field.rect(), "", false);
                }
                self.profile_options((352, 406, 783, 62), 17, |profile, rect, title| {
                    button(Profile(profile), rect, title, entry.profile == profile);
                });
                if review.folder.is_some() {
                    button(
                        Link(true),
                        (352, 495, 383, 62),
                        self.t("直接关联", "Use in place"),
                        !entry.managed(),
                    );
                    button(
                        Link(false),
                        (752, 495, 383, 62),
                        self.t("导入副本", "Import copy"),
                        entry.managed(),
                    );
                }
                if self.mods.duplicate(entry).is_some() {
                    button(
                        Install,
                        PLAY,
                        self.t("查看已安装的 MOD", "Show installed mod"),
                        false,
                    );
                } else {
                    button(
                        Install,
                        (472, 832, 316, 70),
                        self.t("仅安装", "Install only"),
                        false,
                    );
                    if self.has_base(entry.profile) {
                        button(
                            InstallPlay,
                            PLAY,
                            if entry.extensions.is_empty() {
                                self.t("安装并启动", "Install and play")
                            } else {
                                self.t("安装并试用兼容内容", "Install and try compatible data")
                            },
                            false,
                        );
                    }
                }
            }
            Panel::Confirm => {
                button(Confirm, PLAY, self.t("确认移除", "Confirm removal"), false);
            }
        }
    }

    fn has_base(&self, profile: ProfileId) -> bool {
        (self.mods.original == profile && !self.return_roots.is_empty())
            || self.entries.iter().any(|e| e.profile == profile)
    }

    fn summary(&self, entry: &Entry) -> String {
        let unit = self.t("个文件", "files");
        let count = if self.zh || entry.files != 1 {
            unit
        } else {
            "file"
        };
        let size = readable_bytes(entry.bytes);
        format!("{} {count}    /    {size}", entry.files)
    }

    fn content(&self, entry: &Entry) -> String {
        let parts: Vec<_> = entry
            .content
            .iter()
            .map(|s| match s.as_str() {
                "Art" => self.t("美术", "Art"),
                "CSF" => self.t("语言", "Text"),
                "Maps" => self.t("地图", "Maps"),
                "Campaign" => self.t("战役", "Campaign"),
                "Audio" => self.t("音频", "Audio"),
                other => other,
            })
            .collect();
        parts.join("  ·  ")
    }

    pub(super) fn compatibility(&self, entry: &Entry) -> (&str, Color) {
        if !self.has_base(entry.profile) {
            (self.t("缺少依赖", "Missing base game"), ALERT)
        } else if self.mods.failed(entry) {
            (self.t("加载失败", "Load failed"), ALERT)
        } else if !entry.extensions.is_empty() {
            (self.t("部分兼容", "Partly compatible"), ALERT)
        } else if self.mods.active(entry) {
            (self.t("可运行", "Ready to play"), GOLD)
        } else {
            (self.t("未验证", "Unverified"), TEXT)
        }
    }

    pub(super) fn diagnostics(&self, entry: &Entry) -> String {
        if !entry.extensions.is_empty() {
            let names = entry.extensions.join(" / ");
            return if self.zh {
                format!("检测到 {names} 依赖，正在火速适配中。仅载入兼容内容，扩展功能暂不可用。")
            } else {
                format!("{names} detected. Support is in progress. Only compatible data will load.")
            };
        }
        if !self.has_base(entry.profile) {
            return self
                .t(
                    "请先在「本地资源」中导入对应版本的基础游戏。",
                    "Import the matching base game in Local files before playing.",
                )
                .into();
        }
        if self.mods.failed(entry) {
            return self
                .t(
                    "请检查文件是否丢失或变更，或恢复原版后重新导入。",
                    "Check for missing or changed files, or restore the base game and reimport.",
                )
                .into();
        }
        if self.mods.active(entry) {
            return self
                .t(
                    "已通过加载检查。可恢复原版或切换到其他 MOD。",
                    "Loaded successfully. You can switch mods or play the base game.",
                )
                .into();
        }
        if entry.detected.is_none() {
            return self
                .t(
                    "未能自动识别游戏版本，请确认所选基础游戏。",
                    "Base game not detected. Check your choice before playing.",
                )
                .into();
        }
        if entry.detected != Some(entry.profile) {
            return self
                .t(
                    "手动指定的版本与识别结果不同，请确认基础游戏。",
                    "Your selection differs from the detected game. Check the base game.",
                )
                .into();
        }
        self.t(
            "启动时会校验 MOD 与基础资源。",
            "Mod and base files will be checked on launch.",
        )
        .into()
    }

    pub(in crate::asset_setup) fn draw_mods(&self, c: &mut Canvas) {
        let text = |c: &mut Canvas, s: &str, x, y, w, size, color| {
            label(c, s, x, y, w, size, false, color)
        };
        if let Some(worker) = &self.mods.worker {
            let loading = match worker.stage {
                Stage::Import => self.t("正在识别 MOD 内容…", "Inspecting mod data…"),
                Stage::Install => self.t("正在核对 MOD 文件…", "Verifying mod files…"),
                Stage::Mount | Stage::Restore => {
                    self.t("正在验证并载入资源…", "Verifying and loading…")
                }
                Stage::Remove => self.t("正在核对安装记录…", "Checking installation…"),
            };
            text(c, loading, 158, 363, 570, 34, GOLD);
            if worker.stage != Stage::Remove {
                let bytes = worker.progress.bytes.load(Relaxed);
                text(c, &readable_bytes(bytes), 158, 441, 570, 28, LIGHT);
                let note = self.t(
                    "点击取消可停止操作。启动成功前不会切换当前游戏。",
                    "You can cancel now. The current game stays selected until launch succeeds.",
                );
                label_wrap(c, note, 158, 525, 564, 110, 22, TEXT);
            }
            return;
        }
        match &self.mods.panel {
            Panel::List => {
                if let Some(entry) = self.mods.selection() {
                    c.rect(537, 360, 1, 355, RULE);
                    text(
                        c,
                        &format!(
                            "{}   {:02} / {:02}",
                            self.t("已安装", "Mods"),
                            self.mods.selected + 1,
                            self.mods.entries.len()
                        ),
                        139,
                        371,
                        176,
                        21,
                        GOLD,
                    );
                    let size = fitted_size(&entry.name, 573, 31);
                    text(
                        c,
                        &entry.name,
                        562,
                        363 + (31 - size as i32) / 2,
                        573,
                        size,
                        GOLD,
                    );
                    let mode = if entry.managed() {
                        self.t("副本", "Copy")
                    } else {
                        self.t("关联", "Linked")
                    };
                    text(
                        c,
                        &format!(
                            "{}    /    {mode}    /    {}",
                            self.profile_name(entry.profile),
                            self.summary(entry)
                        ),
                        562,
                        414,
                        573,
                        20,
                        TEXT,
                    );
                    label_wrap(c, &self.content(entry), 562, 450, 573, 50, 20, LIGHT);
                    c.rect(562, 506, 573, 1, RULE);
                    let (state, color) = self.compatibility(entry);
                    text(c, state, 562, 522, 573, 24, color);
                    label_wrap(c, &self.diagnostics(entry), 562, 562, 573, 84, 21, TEXT);
                } else {
                    label(
                        c,
                        self.t("尚未安装 MOD", "No mods installed"),
                        148,
                        427,
                        984,
                        36,
                        true,
                        GOLD,
                    );
                    label(
                        c,
                        self.t(
                            "把 MOD 拖到这里，或选择下方的「导入 MOD」。",
                            "Drop a mod here or select Import mod below.",
                        ),
                        148,
                        505,
                        984,
                        24,
                        true,
                        TEXT,
                    );
                    label(
                        c,
                        self.t(
                            "安装 MOD 不会覆盖原版游戏。",
                            "Your base game files will stay intact.",
                        ),
                        148,
                        554,
                        984,
                        21,
                        true,
                        DIM,
                    );
                }
            }
            Panel::Import => {
                label(
                    c,
                    self.t("将 MOD 拖到这里", "Drop a mod here"),
                    148,
                    332,
                    984,
                    37,
                    true,
                    GOLD,
                );
                label(
                    c,
                    self.t(
                        "支持 ZIP、MIX、资源文件夹，也可以一次选择多个独立文件。",
                        "Choose a ZIP, MIX, folder or several individual game files.",
                    ),
                    148,
                    417,
                    984,
                    23,
                    true,
                    TEXT,
                );
                label(
                    c,
                    self.t(
                        "文件夹可直接关联。压缩包与单独的文件将导入为副本。",
                        "Folders can be linked. Archives and individual files are copied.",
                    ),
                    148,
                    466,
                    984,
                    22,
                    true,
                    TEXT,
                );
                c.rect(204, 536, 872, 1, RULE);
            }
            Panel::Review(review) => {
                let e = &review.package.entry;
                text(c, self.t("MOD 名称", "Mod name"), 144, 277, 644, 21, TEXT);
                text(c, self.t("版本", "Version"), 811, 277, 320, 21, TEXT);
                text(c, self.t("基础游戏", "Base game"), 144, 423, 193, 23, GOLD);
                text(c, self.t("存储方式", "Storage"), 144, 512, 193, 23, GOLD);
                if review.folder.is_none() {
                    text(
                        c,
                        self.t(
                            "导入为独立副本，保留原始文件。",
                            "Install a separate copy and keep the original files.",
                        ),
                        367,
                        514,
                        768,
                        21,
                        TEXT,
                    );
                }
                c.rect(144, 581, 991, 1, RULE);
                let (state, color) = self.compatibility(e);
                text(c, state, 144, 600, 205, 21, color);
                text(c, &self.summary(e), 367, 600, 279, 20, TEXT);
                text(c, &self.content(e), 646, 600, 490, 19, LIGHT);
                let duplicate = self.mods.duplicate(e).is_some();
                let details = if duplicate {
                    self.t(
                        "相同内容的 MOD 已经安装。取消后可以重新选择。",
                        "Identical content is already installed. Cancel to choose another package.",
                    )
                    .into()
                } else {
                    self.diagnostics(e)
                };
                label_wrap(
                    c,
                    &details,
                    144,
                    650,
                    991,
                    75,
                    22,
                    if duplicate || !e.extensions.is_empty() {
                        ALERT
                    } else {
                        TEXT
                    },
                );
            }
            Panel::Confirm => {
                if let Some(entry) = self.mods.selection() {
                    let size = fitted_size(&entry.name, 960, 36);
                    text(c, &entry.name, 155, 345, 960, size, GOLD);
                    text(
                        c,
                        &format!(
                            "{}    /    {}",
                            self.profile_name(entry.profile),
                            self.summary(entry)
                        ),
                        155,
                        415,
                        960,
                        22,
                        TEXT,
                    );
                    c.rect(155, 478, 970, 1, RULE);
                    let note = if entry.managed() {
                        self.t(
                            "将删除 RERA21 管理的 MOD 副本。若检测到其他内容，将仅移除安装记录。",
                            "RERA21 will delete the managed copy. If unexpected files are found, only the installation record will be removed.",
                        )
                    } else {
                        self.t(
                            "只会解除关联，原始 MOD 文件夹中的所有内容都会保留。",
                            "Only the link will be removed. All files in the original mod folder will be kept.",
                        )
                    };
                    label_wrap(c, note, 155, 531, 970, 126, 24, LIGHT);
                }
            }
        }
    }

    pub(in crate::asset_setup) fn draw_mod_control(
        &self,
        c: &mut Canvas,
        command: Command,
        rect: Rect,
        hot: bool,
        down: bool,
    ) -> bool {
        let (x, y, w, h) = rect;
        match command {
            Command::Row(i) => {
                let entry = &self.mods.entries[i];
                let selected = i == self.mods.selected;
                let active = self.mods.active(entry);
                c.rect(
                    x,
                    y,
                    w,
                    h,
                    if selected {
                        [100, 16, 6, 245]
                    } else if hot {
                        [64, 13, 7, 245]
                    } else {
                        [8, 5, 4, 210]
                    },
                );
                c.outline(
                    x,
                    y,
                    w,
                    h,
                    if down || hot {
                        LIGHT
                    } else if selected {
                        GOLD
                    } else {
                        RULE
                    },
                );
                if selected {
                    c.rect(x + 1, y + 1, 4, h - 2, GOLD);
                }
                let size = fitted_size(&entry.name, w - 32, 22);
                label(
                    c,
                    &entry.name,
                    x + 17,
                    y + 9 + (22 - size as i32) / 2,
                    w - 32,
                    size,
                    false,
                    if selected { GOLD } else { TEXT },
                );
                let version = if entry.version.is_empty() {
                    self.t("版本未知", "Unknown version")
                } else {
                    &entry.version
                };
                let (state, color) = if active && !self.mods.failed(entry) {
                    (self.t("已启用", "Active"), GOLD)
                } else {
                    self.compatibility(entry)
                };
                let status_width = line_width(state, 17).min(170);
                label(
                    c,
                    version,
                    x + 17,
                    y + 41,
                    w - 49 - status_width,
                    17,
                    false,
                    DIM,
                );
                label(
                    c,
                    state,
                    x + w - status_width - 17,
                    y + 41,
                    status_width + 3,
                    17,
                    false,
                    color,
                );
            }
            Command::Field(field) => {
                let Panel::Review(review) = &self.mods.panel else {
                    return false;
                };
                let focus = review.focus == Some(field);
                skin::key(c, rect, Key::Field, hot, down, focus);
                let name = field == Field::Name;
                let entry = &review.package.entry;
                let value = if name { &entry.name } else { &entry.version };
                let tail = field_tail(value, w - 42);
                let used = line_width(tail, 22);
                if focus && review.select_all {
                    c.rect(x + 15, y + 12, used + 6, h - 24, [134, 36, 15, 255]);
                }
                if value.is_empty() {
                    label(
                        c,
                        if name {
                            self.t("输入名称", "Enter name")
                        } else {
                            self.t("未知，可选填", "Optional")
                        },
                        x + 18,
                        y + 18,
                        w - 36,
                        22,
                        false,
                        DIM,
                    );
                } else {
                    label(c, tail, x + 18, y + 18, w - 36, 22, false, GOLD);
                }
                if focus {
                    c.rect(x + 18 + used, y + 14, 2, h - 28, GOLD);
                }
            }
            _ => return false,
        }
        true
    }
}
