//! Fixed logical pixels match the rest of the desktop shell. Both rendering
//! and hit testing consume the same controls, including the confirmation page.
use super::manager::Command as Mod;
use super::skin::{self, ALERT, DIM, GOLD, Key, LIGHT, RULE, TEXT};
use super::{Action, Canvas, Discovery, Page, ProfileId, Rect, Relaxed, Tab, contains};
use crate::branding::{Contact, CopyNotice, LICENSE, RIGHTS};
use crate::menu::font::{label, label_wrap, line_width};
use std::sync::LazyLock;

pub(super) const FIELD: Rect = (148, 510, 816, 68);

pub(super) fn fitted_size(text: &str, width: i32, max: u32) -> u32 {
    (16..=max)
        .rev()
        .find(|&s| line_width(text, s) <= width)
        .unwrap_or(16)
}

fn draw_notices(c: &mut Canvas, zh: bool, hover: Option<(i32, i32)>, notice: Option<CopyNotice>) {
    let lines = if zh {
        ["“RERA21”只是游戏引擎，", "需要依赖游戏美术资源导入"]
    } else {
        ["RERA21 is an engine.", "Import game artwork to play."]
    };
    let (x, y, w, h) = skin::NOTICE;
    let size = lines
        .iter()
        .map(|line| fitted_size(line, w - 16, 20))
        .min()
        .unwrap();
    for (line, offset) in lines.into_iter().zip([-12, 12]) {
        label(
            c,
            line,
            x + 8,
            y + (h - size as i32) / 2 - 1 + offset,
            w - 16,
            size,
            true,
            GOLD,
        );
    }

    let f = footer(zh);
    let size = f.size;
    let y = 919 - size as i32 / 2;
    label(
        c,
        f.rights,
        MARGIN,
        y,
        f.links[0].1.0 - MARGIN - 12,
        size,
        false,
        TEXT,
    );
    for (contact, rect @ (x, _, w, _)) in f.links {
        let message = notice.filter(|m| m.contact == contact);
        let text = message.map_or_else(|| contact.label(zh), |m| m.message(zh));
        let color = match message {
            Some(m) if !m.ok => ALERT,
            Some(_) => LIGHT,
            None if hover.is_some_and(|at| contains(at, rect)) => LIGHT,
            None => GOLD,
        };
        label(c, text, x, y, w + 2, size, message.is_some(), color);
        if hover.is_some_and(|at| contains(at, rect)) {
            c.rect(x, y + size as i32 + 2, w, 1, color);
        }
    }
}

const MARGIN: i32 = 108;

struct Footer {
    rights: &'static str,
    size: u32,
    links: [(Contact, Rect); 2],
}

fn footer(zh: bool) -> &'static Footer {
    static ZH: LazyLock<Footer> = LazyLock::new(|| layout(true));
    static EN: LazyLock<Footer> = LazyLock::new(|| layout(false));
    if zh { &ZH } else { &EN }
}

fn layout(zh: bool) -> Footer {
    static ZH_NOTICE: LazyLock<String> = LazyLock::new(|| format!("{RIGHTS}。{LICENSE}。"));
    let rights = if zh {
        ZH_NOTICE.as_str()
    } else {
        "RERA21 developers and contributors hold the engine rights. You may modify it under the MIT License."
    };
    let right = crate::present::CONTENT_WIDTH as i32 - MARGIN;
    let gap = 20;
    let size = (8..=18)
        .rev()
        .find(|&s| {
            line_width(rights, s)
                + line_width(Contact::Project.label(zh), s)
                + line_width(Contact::Group.label(zh), s)
                + gap * 2
                <= right - MARGIN
        })
        .unwrap_or(8);
    let url = line_width(Contact::Project.label(zh), size);
    let group = line_width(Contact::Group.label(zh), size);
    Footer {
        rights,
        size,
        links: [
            (Contact::Project, (right - group - gap - url, 906, url, 27)),
            (Contact::Group, (right - group, 906, group, 27)),
        ],
    }
}

pub(super) fn contact_at(zh: bool, point: (i32, i32)) -> Option<Contact> {
    footer(zh)
        .links
        .into_iter()
        .find(|(_, area)| contains(point, *area))
        .map(|(id, _)| id)
}

#[test]
fn both_footer_links_fit_and_ignore_the_gap() {
    for zh in [true, false] {
        let f = footer(zh);
        let [(_, url), (_, group)] = f.links;
        assert!(MARGIN + line_width(f.rights, f.size) <= url.0);
        assert!(url.0 + url.2 < group.0);
        assert_eq!(contact_at(zh, (group.0 - 1, 919)), None);
        for (expected, (x, y, w, h)) in f.links {
            assert_eq!(contact_at(zh, (x + w / 2, y + h / 2)), Some(expected));
            assert_eq!(contact_at(zh, (x + w, y)), None);
        }
    }
}

pub(super) struct Button {
    pub id: Action,
    pub rect: Rect,
    title: String,
    selected: bool,
}

impl Page {
    pub(super) fn profile_name(&self, profile: ProfileId) -> &str {
        match profile {
            ProfileId::Ra2 => self.t("红色警戒 2", "Red Alert 2"),
            ProfileId::Yuri => self.t("尤里的复仇", "Yuri’s Revenge"),
        }
    }

    pub(super) fn profile_options(
        &self,
        (x, y, width, h): Rect,
        gap: i32,
        mut add: impl FnMut(ProfileId, Rect, &str),
    ) {
        let profiles = [ProfileId::Ra2, ProfileId::Yuri];
        let stride = (width + gap) / profiles.len() as i32;
        for (index, profile) in profiles.into_iter().enumerate() {
            let rect = (x + index as i32 * stride, y, stride - gap, h);
            add(profile, rect, self.profile_name(profile));
        }
    }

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
        match &self.discovery {
            Discovery::Prompt(_) => {
                // Keep the consent and subsequent launch hit targets disjoint.
                add(
                    Cancel,
                    (108, 832, 280, 70),
                    self.t("手动选择", "Choose manually"),
                    false,
                );
                add(
                    AllowScan,
                    primary,
                    self.t("允许自动查找", "Allow automatic search"),
                    false,
                );
                return controls;
            }
            Discovery::Searching(_) => {
                add(Cancel, back, self.t("取消扫描", "Cancel scan"), false);
                return controls;
            }
            Discovery::Found {
                folders,
                index,
                profile,
            } => {
                let folder = &folders[*index];
                if *index > 0 {
                    add(
                        Previous,
                        (848, 302, 132, 54),
                        self.t("上一个", "Previous"),
                        false,
                    );
                }
                if *index + 1 < folders.len() {
                    add(Next, (994, 302, 136, 54), self.t("下一个", "Next"), false);
                }
                if folder.ra2 {
                    add(
                        Profile(ProfileId::Ra2),
                        (392, 542, 364, 58),
                        self.t("红色警戒 2", "Red Alert 2"),
                        *profile == ProfileId::Ra2,
                    );
                }
                if folder.yuri {
                    add(
                        Profile(ProfileId::Yuri),
                        (768, 542, 364, 58),
                        self.t("尤里的复仇", "Yuri’s Revenge"),
                        *profile == ProfileId::Yuri,
                    );
                }
                add(
                    Cancel,
                    (108, 832, 280, 70),
                    self.t("手动选择", "Choose manually"),
                    false,
                );
                add(
                    UseFound,
                    (748, 637, 384, 70),
                    self.t("校验并启动", "Verify and play"),
                    false,
                );
                return controls;
            }
            Discovery::Idle => {}
        }
        if self.tab == super::Tab::Mods && self.mods.modal() {
            self.mod_controls(&mut add);
            return controls;
        }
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
            (super::Tab::Mods, self.t("MOD 管理", "Mods").into()),
        ]
        .into_iter()
        .enumerate()
        {
            add(
                Tab(tab),
                (108 + i as i32 * 266, 266, 265, 74),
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
        if self.tab == super::Tab::Mods {
            self.mod_controls(&mut add);
            return controls;
        }
        if self.tab == super::Tab::Storage {
            self.profile_options((148, 370, 716, 60), 12, |profile, rect, name| {
                let slot = self.slot(profile);
                let state = if slot.ready {
                    self.t("已挂载", "Ready")
                } else if slot.index.is_some() {
                    self.t("缺少文件", "Check files")
                } else {
                    self.t("添加", "Add")
                };
                add(
                    Profile(profile),
                    rect,
                    &format!("{name} · {state}"),
                    slot.index.is_some() && self.profile == profile,
                );
            });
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
                let name = self.profile_name(self.profile);
                let label = if self.zh {
                    format!("启动{name}")
                } else {
                    format!("Play {name}")
                };
                add(Launch, primary, &label, false);
            }
            return controls;
        }
        self.profile_options((392, 374, 740, 58), 12, |profile, rect, title| {
            add(Profile(profile), rect, title, self.profile == profile);
        });
        add(
            Mount,
            (610, 832, 180, 70),
            self.t("仅挂载", "Mount only"),
            false,
        );
        add(Field, FIELD, "", self.editing);
        add(Paste, (978, 510, 154, 68), self.t("粘贴", "Paste"), false);
        if self.tab == super::Tab::Local {
            if self.interactive {
                add(
                    AskScan,
                    (338, 832, 260, 70),
                    self.t("扫描本机…", "Scan computer…"),
                    false,
                );
            }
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

    pub(super) fn draw(&mut self, c: &mut Canvas) {
        let scope = matches!(
            self.discovery,
            Discovery::Prompt(_) | Discovery::Searching(_)
        ) || self.job.is_some()
            || (self.tab == Tab::Mods && self.mods.busy());
        self.backdrop.paint(c, scope);
        let text = |c: &mut Canvas, s: &str, x, y, w, size, color| {
            label(c, s, x, y, w, size, false, color)
        };
        let notice = self
            .notice
            .filter(|(_, until)| std::time::Instant::now() < *until)
            .map(|(m, _)| m);
        draw_notices(c, self.zh, self.hover, notice);
        let storage = self.tab == Tab::Storage;
        let (title, subtitle) = match self.discovery {
            Discovery::Prompt(_) => (
                self.t("要在本机查找游戏资源吗？", "Search for game files?"),
                self.t(
                    "RERA21 可以帮你找到已安装的《红色警戒 2》和《尤里的复仇》。",
                    "RERA21 can locate your existing Red Alert 2 or Yuri’s Revenge installation.",
                ),
            ),
            Discovery::Searching(_) => (
                self.t("正在查找游戏资源…", "Searching for game files…"),
                self.t(
                    "依次检查安装记录、常用游戏位置和个人文件夹。",
                    "Checking installation records, game folders and personal folders.",
                ),
            ),
            Discovery::Found { .. } => (
                self.t("找到本地游戏资源", "Game files found"),
                self.t(
                    "确认游戏目录和版本后，即可直接使用原文件。",
                    "Check the folder and game version before using these files in place.",
                ),
            ),
            Discovery::Idle if self.confirm => {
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
            }
            Discovery::Idle if self.tab == Tab::Mods => self.mod_heading(),
            Discovery::Idle if storage => (
                self.t("资源管理", "Storage"),
                self.t(
                    "选择游戏版本后点击启动。两个版本可以共用同一目录，也可以分别挂载。",
                    "Select a game and press Play. Both games can share one folder or use separate folders.",
                ),
            ),
            Discovery::Idle if self.profile == ProfileId::Yuri => (
                self.t("游戏资源", "Game data"),
                self.t(
                    "尤里的复仇需要红色警戒 2。若资源分开放，请先挂载红色警戒 2，再挂载尤里的复仇。",
                    "Yuri’s Revenge requires Red Alert 2. For separate folders, mount Red Alert 2 first.",
                ),
            ),
            Discovery::Idle => (
                self.t("游戏资源", "Game data"),
                self.t(
                    "选择你拥有的游戏文件。验证通过后，下次启动会自动载入。",
                    "Choose game files you own. Once verified, they’ll load automatically next time.",
                ),
            ),
        };
        text(c, title, 110, 131, 1060, 49, [0, 0, 0, 245]);
        text(c, title, 108, 128, 1060, 49, GOLD);
        text(c, subtitle, 110, 199, 1060, 22, TEXT);
        if self.discovery.active() {
            self.draw_discovery(c);
        } else if let Some(job) = &self.job {
            let downloading = job.progress.downloading.load(Relaxed);
            let bytes = job.progress.bytes.load(Relaxed);
            let title = if downloading {
                self.t("正在下载 ZIP 文件…", "Downloading ZIP…")
            } else {
                self.t("正在处理游戏资源…", "Checking game files…")
            };
            text(c, title, 158, 362, 570, 34, GOLD);
            text(
                c,
                &format!("{:.1} MiB", bytes as f64 / 1048576.0),
                158,
                438,
                560,
                27,
                GOLD,
            );
            label_wrap(
                c,
                self.t(
                    "验证完成前不会更改当前资源。",
                    "Your current files stay in use until verification completes.",
                ),
                158,
                541,
                564,
                110,
                22,
                TEXT,
            );
        } else if self.tab == Tab::Mods {
            self.draw_mods(c);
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
                        "{}     ·     {:02} / {:02}     {}     ·     {:.1} MiB",
                        self.profile_name(self.profile),
                        self.index + 1,
                        self.entries.len(),
                        kind,
                        e.bytes as f64 / 1048576.0
                    ),
                    148,
                    456,
                    984,
                    24,
                    GOLD,
                );
                if let Some(base) = &self.base
                    && let Ok(path) = e.path(base)
                {
                    label_wrap(c, &path.to_string_lossy(), 148, 500, 984, 62, 21, TEXT);
                }
                text(
                    c,
                    &self.profile.required().join("    /    "),
                    148,
                    562,
                    986,
                    20,
                    DIM,
                );
                let hint =
                    if self.slot(ProfileId::Ra2).index == Some(self.index)
                        && self.slot(ProfileId::Yuri).index == Some(self.index)
                    {
                        self.t(
                            "两个版本共用此来源。移除后会同时影响两个版本。",
                            "Both games share this source. Removing it affects both games.",
                        )
                    } else if self.slot(ProfileId::Yuri).paired
                        && self.slot(ProfileId::Ra2).index == Some(self.index)
                    {
                        self.t("尤里的复仇依赖此来源。移除后需重新挂载基础资源。",
                        "Yuri’s Revenge uses this source. If removed, mount a replacement to play.")
                    } else if self.slot(self.profile).index != Some(self.index) {
                        self.t(
                            "这是历史来源。启动后将优先使用此来源。",
                            "Play to use this saved location by default.",
                        )
                    } else if !self.slot(self.profile).ready {
                        self.t(
                            "文件不完整。点击“校验文件”查看详情。",
                            "Incomplete installation. Select Verify files for details.",
                        )
                    } else if self.slot(self.profile).paired {
                        self.t(
                            "已配对上方红色警戒 2 的基础资源。",
                            "Paired with the mounted Red Alert 2 files.",
                        )
                    } else {
                        self.t(
                            "此目录包含当前版本所需的全部基础文件。",
                            "This folder contains all required files for this game.",
                        )
                    };
                text(c, hint, 148, 599, 984, 20, TEXT);
                if self.confirm {
                    text(
                        c,
                        self.t("确认操作", "Confirm removal"),
                        148,
                        293,
                        936,
                        24,
                        ALERT,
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
                    GOLD,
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
                    TEXT,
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
                    TEXT,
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
                GOLD,
            );
            text(
                c,
                &format!(
                    "{}  {}      {}  {}",
                    self.t("所需文件", "Required"),
                    self.profile.required().join(" / "),
                    self.t("战役可选", "Campaign"),
                    self.profile.campaign_archives().join(" / ")
                ),
                148,
                457,
                980,
                21,
                TEXT,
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
                    GOLD,
                );
                self.t(
                    "仅在点击下载时联网。不会保存网址。压缩包和导入文件各限 1 GiB。",
                    "The URL is never saved. The ZIP and extracted files are each limited to 1 GiB.",
                )
            } else if self.copy || self.is_zip() {
                self.t(
                    "复制基础资源和可用的战役包、已登记的关卡。若 game 与 maps 同级，请选择它们的上级目录。导入上限 1 GiB。",
                    "Copies game data and available campaigns. For separate game and maps folders, select their parent. Limit 1 GiB.",
                )
            } else {
                self.t(
                    "直接使用原文件。若 game 与 maps 同级，请选择包含这两个文件夹的目录。没有战役包仍可玩遭遇战。",
                    "Reads in place. Select the folder containing both game and maps. Skirmish works without campaign files.",
                )
            };
            label_wrap(c, note, 148, 678, 986, 52, 21, TEXT);
        }
        for btn in self.buttons() {
            self.button(c, btn);
        }
        if let Some((msg, error)) = &self.status {
            label_wrap(
                c,
                msg,
                110,
                753,
                1060,
                50,
                21,
                if *error { ALERT } else { GOLD },
            );
        }
    }

    fn source_label(&self, origin: super::scan::Origin) -> &'static str {
        use super::scan::Origin::*;
        match origin {
            History => self.t("历史目录", "Previously used"),
            #[cfg(windows)]
            Registry => self.t("Windows 注册表", "Windows registry"),
            Steam => "Steam",
            Ea => "EA",
            Common => self.t("常用安装位置", "Game folders"),
            #[cfg(any(windows, target_os = "macos", test))]
            Index => {
                if cfg!(windows) {
                    "Windows Search"
                } else {
                    "Spotlight"
                }
            }
            Personal => self.t("用户目录", "Personal folders"),
        }
    }

    fn draw_discovery(&self, c: &mut Canvas) {
        if let Discovery::Searching(worker) = &self.discovery {
            let state = &worker.progress;
            let origin = state.stage.lock().map(|v| *v).unwrap_or_default();
            let checked = state.checked.load(Relaxed);
            let hits = state.hits.load(Relaxed);
            let counts = if self.zh {
                format!("已检查 {checked} 个目录，找到 {hits} 个可用目录")
            } else {
                format!("{checked} folders checked, {hits} installations found")
            };
            label(c, self.source_label(origin), 152, 348, 590, 32, false, GOLD);
            label_wrap(c, &counts, 152, 416, 590, 90, 24, LIGHT);
            label_wrap(c, self.t("可随时取消扫描。仅保存你选定且通过校验的目录。", "You can cancel at any time. Only a folder you choose and verify will be saved."), 152, 536, 568, 120, 22, TEXT);
            return;
        }
        if let Discovery::Found { folders, index, .. } = &self.discovery {
            let count = format!(
                "{}   {} / {}     ·     {}",
                self.t("游戏目录", "Game folder"),
                index + 1,
                folders.len(),
                self.source_label(folders[*index].origin)
            );
            label(c, &count, 152, 316, 680, 26, false, GOLD);
            c.rect(150, 382, 980, 1, RULE);
            label_wrap(
                c,
                &folders[*index].path.to_string_lossy(),
                152,
                411,
                970,
                106,
                23,
                TEXT,
            );
            label(
                c,
                self.t("游戏版本", "Game version"),
                152,
                556,
                218,
                23,
                false,
                GOLD,
            );
            label_wrap(
                c,
                if folders[*index].managed.is_some() {
                    self.t(
                        "将重新校验已导入的副本。",
                        "The imported copy will be verified again.",
                    )
                } else {
                    self.t(
                        "校验通过后会记住此目录。可在「资源管理」中解除关联。",
                        "Saves this location after verification. Unlink it in Storage at any time.",
                    )
                },
                152,
                642,
                564,
                76,
                21,
                TEXT,
            );
            return;
        }
        let records = if cfg!(windows) {
            self.t(
                "检查以前用过的目录和 Windows 注册表，\n再查询 Steam 和 EA 的安装记录。",
                "Check saved folders and the Windows registry, then Steam and EA installations.",
            )
        } else if cfg!(target_os = "macos") {
            self.t(
                "先检查以前用过的资源目录，\n再查询 Steam 和 EA 的安装记录。",
                "Check saved folders, then look for games installed through Steam and EA.",
            )
        } else {
            self.t(
                "检查以前用过的目录和 Steam 游戏库。",
                "Check saved folders and Steam libraries.",
            )
        };
        let folders = if cfg!(any(windows, target_os = "macos")) {
            self.t(
                "查找常用游戏目录和系统索引，\n再检查桌面、下载、文档和解压目录。",
                "Search game folders and the system index, then Desktop, Downloads and Documents.",
            )
        } else {
            self.t(
                "查找常用游戏目录，再检查桌面、下载、\n文档和解压目录。",
                "Search game folders, Desktop, Downloads, Documents and unpacked files.",
            )
        };
        let rows = [
            (self.t("优先查找安装记录", "Installation records"), records),
            (self.t("查找游戏文件", "Game files"), folders),
            (
                self.t("由你选择", "You decide"),
                self.t(
                    "仅在本机读取文件，不上传或修改。\n你可以随时取消扫描，自行选择要使用的目录。",
                    "No files are changed or uploaded. Cancel at any time. You choose which folder to use.",
                ),
            ),
        ];
        for (i, (heading, note)) in rows.into_iter().enumerate() {
            let y = 303 + i as i32 * 145;
            if i != 0 {
                c.rect(146, y - 24, 573, 1, RULE);
            }
            skin::step(c, 147, y - 5, i as i32 + 1);
            label(c, heading, 210, y, 521, 26, false, GOLD);
            label_wrap(c, note, 148, y + 44, 571, 74, 22, TEXT);
        }
    }

    fn button(&self, c: &mut Canvas, b: Button) {
        let (x, y, w, h) = b.rect;
        let hot = self.hover.is_some_and(|pt| contains(pt, b.rect));
        let down = hot && self.pressed == Some(b.id);
        if let Action::Mod(command) = b.id
            && self.draw_mod_control(c, command, b.rect, hot, down)
        {
            return;
        }
        let tab = matches!(b.id, Action::Tab(_));
        let primary = matches!(
            b.id,
            Action::Launch
                | Action::Confirm
                | Action::AllowScan
                | Action::UseFound
                | Action::Mod(Mod::Play | Mod::InstallPlay | Mod::Import)
        );
        let kind = match b.id {
            Action::Field => Key::Field,
            Action::Remove | Action::Confirm | Action::Mod(Mod::Remove | Mod::Confirm) => {
                Key::Destructive
            }
            _ if b.selected => Key::Selected,
            _ if primary => Key::Primary,
            _ => Key::Normal,
        };
        let focus = matches!(self.discovery, Discovery::Prompt(Some(action)) if action == b.id)
            || (b.id == Action::Field && self.editing);
        let ink = skin::key(c, b.rect, kind, hot, down, focus);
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
                c.rect(x + 17, y + 15, used + 6, 38, [134, 36, 15, 255]);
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
                if value.is_empty() { DIM } else { GOLD },
            );
            if self.editing {
                c.rect(x + 20 + used, y + 18, 2, 32, GOLD);
            }
            return;
        }
        let limit = w - if b.selected { 52 } else { 24 };
        let max = if primary || tab { 25 } else { 22 };
        let size = fitted_size(&b.title, limit, max);
        label(
            c,
            &b.title,
            x + (w - limit) / 2 + i32::from(down),
            y + (h - size as i32) / 2 - 1 + i32::from(down),
            limit,
            size,
            true,
            ink,
        );
    }
}
