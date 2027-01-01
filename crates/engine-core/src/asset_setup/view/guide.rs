use super::*;
use crate::asset_setup::catalog;
use ProfileId::{Ra2, Yuri};

impl Page {
    pub(super) fn found_heading(&self) -> (&'static str, &'static str) {
        if self.guide.selected(Ra2).is_none() {
            (
                self.t("还需要红色警戒 2", "Red Alert 2 is required"),
                self.t(
                    "已找到《尤里的复仇》。请选择红警 2 的文件夹或 ZIP，之后会自动配对。",
                    "Yuri’s Revenge found. Choose a Red Alert 2 folder or ZIP to use with it.",
                ),
            )
        } else {
            let title = if self.guide.selected(Yuri).is_some() {
                self.t("已找到两个版本", "Both games found")
            } else {
                self.t("已找到红色警戒 2", "Red Alert 2 found")
            };
            (
                title,
                self.t(
                    "开始游戏时会记住下方位置。文件夹直接使用，ZIP 会解压导入。",
                    "Play to remember these locations. Folders are used in place and ZIPs are imported.",
                ),
            )
        }
    }

    fn link_field(y: i32) -> Rect {
        (152, y + 42, 682, 68)
    }

    pub(in crate::asset_setup) fn download_input_rect(&self, id: ProfileId) -> Option<Rect> {
        let Discovery::Online(data, Some(profile)) = &self.discovery else {
            return None;
        };
        self.review_rows(data, *profile)
            .find(|(row, _)| *row == id)
            .map(|(_, y)| Self::link_field(y))
    }

    fn review_rows(
        &self,
        data: &catalog::Catalog,
        profile: ProfileId,
    ) -> impl Iterator<Item = (ProfileId, i32)> {
        let single = profile == Ra2 || self.guide.bundled_base(data, profile);
        [(Ra2, 294), (Yuri, 474)]
            .into_iter()
            .filter_map(move |(id, y)| {
                if single {
                    (id == profile).then_some((id, 340))
                } else {
                    Some((id, y))
                }
            })
    }

    pub(super) fn guide_controls(&self, add: &mut impl FnMut(Action, Rect, &str, bool)) {
        use Action::*;
        let back = (108, 832, 228, 70);
        let primary = (770, 832, 402, 70);
        let mut get = None;
        let mut local = None;
        let home = self.guide.first_run && !self.guide.from_manager;
        match &self.discovery {
            Discovery::Prompt => {
                add(
                    AllowScan,
                    (154, 316, 560, 84),
                    self.t("自动查找本机游戏", "Find games on this computer"),
                    false,
                );
                local = Some((154, 484, 560));
                get = Some((386, 625, 328, 62));
            }
            Discovery::Inspecting(_) | Discovery::Searching(_) => {
                add(Cancel, back, self.t("取消", "Cancel"), false);
                return;
            }
            Discovery::Help => {
                add(Cancel, back, self.t("返回", "Back"), false);
                add(More, primary, self.t("更多选项", "More options"), false);
            }
            Discovery::Found => {
                let ra = self.guide.selected(Ra2).is_some();
                let md = self.guide.selected(Yuri).is_some();
                if ra {
                    let first = if md { self.profile } else { Ra2 };
                    let play = |id| {
                        if id == Yuri {
                            self.t("开始《尤里的复仇》", "Play Yuri’s Revenge")
                        } else {
                            self.t("开始《红色警戒 2》", "Play Red Alert 2")
                        }
                    };
                    add(Play(first), primary, play(first), false);
                    if md {
                        let other = if first == Ra2 { Yuri } else { Ra2 };
                        add(Play(other), (361, 832, 386, 70), play(other), false);
                    }
                }
                for (id, y) in [(Ra2, 324), (Yuri, 440)] {
                    if self.guide.multiple(id) {
                        add(
                            Cycle(id),
                            (920, y, 202, 56),
                            self.t("换一个目录", "Next source"),
                            false,
                        );
                    }
                }
                if ra && md {
                    add(
                        SkipExpansion,
                        (
                            920,
                            if self.guide.multiple(Yuri) { 502 } else { 460 },
                            202,
                            50,
                        ),
                        self.t("暂不添加", "Skip expansion"),
                        false,
                    );
                } else {
                    local = Some((152, 626, 606));
                    get = Some((778, 626, 344, 62));
                }
                add(Cancel, back, self.t("重新选择", "Choose again"), false);
            }
            Discovery::Online(catalog, selected) => {
                if let Some(profile) = selected {
                    for (id, y) in self.review_rows(catalog, *profile) {
                        if self.guide.download_needed(catalog, *profile, id) {
                            add(DownloadField(id), Self::link_field(y), "", false);
                            add(
                                PasteDownload(id),
                                (848, y + 42, 112, 68),
                                self.t("粘贴", "Paste"),
                                false,
                            );
                            add(
                                ResetDownload(id),
                                (974, y + 42, 148, 68),
                                self.t("恢复默认", "Reset"),
                                false,
                            );
                        }
                    }
                    add(
                        Download,
                        primary,
                        self.t("确认下载并启动", "Download and play"),
                        false,
                    );
                } else {
                    for (id, y) in [(Ra2, 345), (Yuri, 508)] {
                        if self.guide.can_offer(catalog, id) {
                            add(
                                PickDownload(id),
                                (198, y, 884, 94),
                                self.profile_name(id),
                                false,
                            );
                        }
                    }
                }
                add(Cancel, back, self.t("返回", "Back"), false);
            }
            Discovery::Idle => return,
        }
        if let Some((x, y, w)) = local {
            let half = (w - 16) / 2;
            add(
                Folder,
                (x, y, half, 66),
                self.t("选择游戏文件夹", "Choose folder"),
                false,
            );
            add(
                File,
                (x + half + 16, y, half, 66),
                self.t("导入 ZIP 压缩包", "Import ZIP"),
                false,
            );
        }
        if let Some(rect) = get {
            add(
                GetFiles,
                rect,
                if catalog::configured() {
                    self.t("获取游戏文件", "Get game files")
                } else {
                    self.t("查看获取方法", "How to get files")
                },
                false,
            );
        }
        if matches!(self.discovery, Discovery::Prompt) {
            if home {
                add(
                    More,
                    (856, 832, 316, 70),
                    self.t("更多选项", "More options"),
                    false,
                );
                add(Back, back, self.t("退出", "Quit"), false);
            } else {
                add(Cancel, back, self.t("返回", "Back"), false);
            }
        }
        add(
            Language,
            (1000, 42, 172, 48),
            self.t("English", "中文"),
            false,
        );
    }

    pub(super) fn draw_guide(&self, c: &mut Canvas) {
        match &self.discovery {
            Discovery::Prompt => {
                label(
                    c,
                    self.t(
                        "仅在本机查找，不上传文件，可随时取消。",
                        "Local search only. No uploads. Cancel anytime.",
                    ),
                    144,
                    416,
                    580,
                    21,
                    true,
                    TEXT,
                );
                label(
                    c,
                    self.t(
                        "也可以把文件夹或 ZIP 拖到这里。",
                        "Or drop a folder or ZIP here.",
                    ),
                    144,
                    569,
                    580,
                    21,
                    true,
                    TEXT,
                );
                c.rect(154, 604, 560, 1, RULE);
                label(
                    c,
                    self.t("电脑上没有游戏？", "No files yet?"),
                    154,
                    645,
                    222,
                    22,
                    false,
                    TEXT,
                );
            }
            Discovery::Help => {
                label(
                    c,
                    self.t("已购买游戏", "Already own the game?"),
                    152,
                    328,
                    575,
                    28,
                    false,
                    GOLD,
                );
                label_wrap(
                    c,
                    self.t(
                        "在 Steam 或 EA app 安装游戏，返回后点击「自动查找本机游戏」。",
                        "Install the game with Steam or the EA app. Then return here to find it on this computer.",
                    ),
                    152,382,560,118,23,TEXT,
                );
                label(
                    c,
                    self.t("已有游戏备份", "Have a backup?"),
                    152,
                    516,
                    575,
                    28,
                    false,
                    GOLD,
                );
                label_wrap(
                    c,
                    self.t(
                        "返回后直接拖入文件夹或 ZIP。若已有下载直链，请在更多选项中选择「从网址下载」。",
                        "Drop a folder or ZIP on the previous screen. For a direct ZIP link, open More options and select Download from URL.",
                    ),
                    152,566,560,143,23,TEXT,
                );
            }
            Discovery::Inspecting(check) => {
                label_wrap(
                    c,
                    if check.online {
                        self.t(
                            "正在检查来源、签名和有效期…",
                            "Checking the source, signature and expiry…",
                        )
                    } else {
                        self.t(
                            "正在检查游戏版本和必需文件…",
                            "Checking the game version and required files…",
                        )
                    },
                    152,
                    420,
                    560,
                    130,
                    28,
                    LIGHT,
                );
            }
            Discovery::Found => {
                for (profile, y) in [(Ra2, 304), (Yuri, 440)] {
                    let name = self.profile_name(profile);
                    let Some(choice) = self.guide.selected(profile) else {
                        label(c, name, 152, y, 710, 26, false, DIM);
                        label(
                            c,
                            if profile == Ra2 {
                                self.t("请在下方添加基础游戏", "Add the base game below")
                            } else {
                                self.t("可在下方添加资料片", "Optional expansion. Add it below.")
                            },
                            152,
                            y + 49,
                            924,
                            23,
                            false,
                            TEXT,
                        );
                        continue;
                    };
                    let origin = choice
                        .origin
                        .map_or_else(|| self.t("已选择", "Selected"), |o| self.source_label(o));
                    label(
                        c,
                        &format!("{name}   ·   {origin}"),
                        152,
                        y,
                        750,
                        26,
                        false,
                        GOLD,
                    );
                    label_wrap(
                        c,
                        &choice.path.to_string_lossy(),
                        152,
                        y + 42,
                        if self.guide.multiple(profile) || profile == Yuri {
                            740
                        } else {
                            970
                        },
                        76,
                        21,
                        TEXT,
                    );
                }
                c.rect(152, 423, 970, 1, RULE);
                c.rect(152, 564, 970, 1, RULE);
                if self.guide.selected(Ra2).is_some() && self.guide.selected(Yuri).is_some() {
                    label_wrap(
                        c,
                        self.t(
                            "请确认两个位置都正确。启动后，可在主菜单的「游戏资源」中切换版本或更换目录。",
                            "Check both locations. You can switch games and manage files from Game data on the main menu.",
                        ),
                        152,623,970,82,23,TEXT,
                    );
                }
            }
            Discovery::Online(data, None) => {
                for (id, y) in [(Ra2, 377), (Yuri, 540)] {
                    if !self.guide.can_offer(data, id) {
                        let msg = if self.guide.selected(id).is_some() {
                            self.t("已选择本地文件", "Local files selected")
                        } else {
                            self.t("当前没有可用的配套下载", "No compatible download available")
                        };
                        label(
                            c,
                            &format!("{}   ·   {msg}", self.profile_name(id)),
                            152,
                            y,
                            970,
                            23,
                            true,
                            TEXT,
                        );
                    }
                }
            }
            Discovery::Online(data, Some(profile)) => {
                let mut bytes = 0;
                let mut custom = false;
                for (id, y) in self.review_rows(data, *profile) {
                    let game = self.profile_name(id);
                    if let Some(choice) = self.guide.selected(id) {
                        let local = self.t("使用本地文件", "Using local files");
                        label(
                            c,
                            &format!("{game}   ·   {local}"),
                            152,
                            y,
                            970,
                            26,
                            false,
                            GOLD,
                        );
                        label_wrap(
                            c,
                            &choice.path.to_string_lossy(),
                            152,
                            y + 45,
                            970,
                            90,
                            22,
                            TEXT,
                        );
                        continue;
                    }
                    let Some(pkg) = data.package(id) else {
                        continue;
                    };
                    let url = self.guide.download_url(id);
                    let changed = pkg.is_custom(url);
                    let (name, info) = if changed {
                        custom = true;
                        (
                            self.t("自定义地址", "Custom link"),
                            self.t(
                                "自定义地址不使用资源清单校验，请确认来源可信。",
                                "Custom links skip catalog verification. Use a trusted source.",
                            )
                            .to_owned(),
                        )
                    } else {
                        bytes += pkg.bytes;
                        let source = if url.trim() == pkg.default_url() {
                            pkg.host()
                        } else {
                            self.t("清单内镜像", "Catalog mirror")
                        };
                        let mirrors = if pkg.has_fallback() {
                            self.t("   ·   含备用镜像", "   ·   Backup mirrors available")
                        } else {
                            ""
                        };
                        (
                            pkg.name.as_str(),
                            format!("{source}   ·   {}{mirrors}", download_size(pkg.bytes)),
                        )
                    };
                    let heading = format!("{game}   ·   {name}");
                    label(
                        c,
                        &heading,
                        152,
                        y,
                        970,
                        fitted_size(&heading, 970, 26),
                        false,
                        GOLD,
                    );
                    label(
                        c,
                        &info,
                        152,
                        y + 123,
                        970,
                        22,
                        false,
                        if changed { ALERT } else { TEXT },
                    );
                    if id == Yuri && self.guide.bundled_base(data, *profile) {
                        let note = if changed {
                            self.t(
                                "此 ZIP 必须包含《红色警戒 2》基础游戏文件。",
                                "This ZIP must also contain the Red Alert 2 base files.",
                            )
                        } else {
                            self.t(
                                "已包含《红色警戒 2》基础游戏文件，无需单独下载。",
                                "Includes Red Alert 2. No separate download needed.",
                            )
                        };
                        label(c, note, 152, y + 164, 970, 22, false, LIGHT);
                    }
                }
                c.rect(152, 640, 970, 1, RULE);
                let total = if custom {
                    self.t("本次下载大小未知", "Total download size unknown")
                        .to_owned()
                } else {
                    format!(
                        "{}   {}",
                        self.t("本次下载", "Download size"),
                        download_size(bytes)
                    )
                };
                label(c, &total, 152, 667, 970, 26, false, GOLD);
            }
            _ => {}
        }
    }
}

fn download_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1048576.)
    }
}
