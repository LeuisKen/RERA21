//! LAN browser, host and guest controls in the 800 × 600 shell.
use super::{ADDRESS, Field, LIST, Lobby, PASSWORD, PLAYER, TEXT, ready};
use crate::lan::Room;
use crate::menu::{
    Canvas, Panel, ShellAssets, YELLOW,
    dialogs::{Rect, TRACK, bevel, contains},
    font::{label, label_wrap},
    rail_row_at,
};
use rera21_profiles::seats::SessionKind;

const PANEL: Rect = (34, 28, 564, 510);
const PAPER: [u8; 4] = [239, 228, 200, 255];
const BACKGROUND: [u8; 4] = [8, 5, 6, 226];

impl Lobby {
    pub(in crate::menu) fn rows(
        &self,
        page: &str,
        has_map: bool,
    ) -> Vec<(usize, &'static str, bool)> {
        if page == "multiplayer" {
            return vec![
                (0, self.t("局域网联机", "LAN Game"), true),
                (1, self.t("IP 直连", "Direct IP"), true),
                (8, self.t("主選單", "Main Menu"), true),
            ];
        }
        let idle = !self.view.busy;
        vec![
            (0, self.t("创建房间", "Create Game"), idle && has_map),
            (
                1,
                self.t("加入房间", "Join Game"),
                idle && !self.address.text().is_empty(),
            ),
            (2, self.t("刷新列表", "Refresh"), idle),
            (3, self.t("粘贴地址", "Paste Address"), idle),
            (8, self.t("上一頁", "Back"), true),
        ]
    }

    pub(in crate::menu) fn room_rows(&self, room: &Room) -> Vec<(usize, &'static str, bool)> {
        let mut rows = if room.local == 0 {
            let ready =
                room.players.len() > 1 && room.players.iter().all(|p| p.row == 0 || p.ready);
            vec![
                (
                    1,
                    self.t("开始游戏", "Start Game"),
                    ready && !self.view.busy,
                ),
                (2, self.t("选择地图", "Change Map"), !self.view.busy),
                (
                    3,
                    self.t("合作对抗 AI", "Co-op vs AI"),
                    !self.view.busy && room.players.len() < room.capacity,
                ),
            ]
        } else {
            let text = if ready(room) {
                self.t("取消准备", "Not Ready")
            } else {
                self.t("准备", "Ready")
            };
            vec![(1, text, !self.view.busy)]
        };
        rows.push((8, self.t("离开房间", "Leave Game"), true));
        rows
    }

    pub(in crate::menu) fn hint(
        &self,
        page: &str,
        hover: (i32, i32),
        room: Option<&Room>,
    ) -> Option<String> {
        let row = rail_row_at(hover.0, hover.1);
        let text = match (page, row) {
            #[cfg(not(target_arch = "wasm32"))]
            ("main", Some(1)) => self.t(
                "通过局域网或 IP 地址联机",
                "Play on a local network or connect by IP address.",
            ),
            ("multiplayer", Some(0)) => self.t(
                "查找或创建局域网房间",
                "Find or host a game on your local network.",
            ),
            ("multiplayer", Some(1)) => self.t(
                "输入房主的 IPv4 或 IPv6 地址",
                "Enter the host's IPv4 or IPv6 address.",
            ),
            ("lan", Some(0)) => self.t(
                "使用当前地图创建房间，进入后可更改地图和规则",
                "Host a game. You can change the map and rules in the room.",
            ),
            ("lan", Some(1)) => self.t(
                "选择房间或输入主机地址后加入",
                "Select a game or enter an address to join.",
            ),
            ("lan", Some(2)) => self.t(
                "重新搜索同一网络内的房间",
                "Search again for games on this network.",
            ),
            ("lan", Some(3)) => self.t(
                "从剪贴板粘贴主机地址",
                "Paste the host address from the clipboard.",
            ),
            ("lan" | "multiplayer", Some(8)) => {
                self.t("返回上一页", "Return to the previous menu.")
            }
            ("setup", Some(3)) if room.is_some_and(|r| r.local == 0) => self.t(
                "所有玩家加入第 1 队，其余席位由第 2 队的 AI 填满",
                "Put all players on team 1 and fill the remaining slots with AI on team 2.",
            ),
            ("setup", Some(8)) if room.is_some() => self.t(
                "退出当前房间，返回局域网列表",
                "Leave this game and return to the LAN list.",
            ),
            ("setup", Some(1)) if room.is_some_and(|r| r.local == 0) => self.t(
                "至少需要一名其他玩家，所有玩家准备后开始",
                "Start when at least one guest has joined and all guests are ready.",
            ),
            ("setup", Some(1)) if room.is_some() => {
                self.t("切换准备状态", "Toggle your ready status.")
            }
            _ => return None,
        };
        Some(text.into())
    }

    pub(in crate::menu) fn draw(
        &self,
        c: &mut Canvas,
        art: &ShellAssets,
        panel: &Panel,
        hover: (i32, i32),
    ) {
        let (x, y, w, h) = PANEL;
        c.rect(x, y, w, h, BACKGROUND);
        bevel(c, PANEL);
        label(
            c,
            self.t("局域网联机", "Local Network"),
            52,
            44,
            528,
            20,
            true,
            YELLOW,
        );
        label(
            c,
            self.t("玩家名称", "Player Name"),
            53,
            82,
            119,
            TEXT,
            false,
            PAPER,
        );
        label(c, self.t("房主", "Host"), 56, 129, 179, TEXT, false, YELLOW);
        label(c, self.t("地图", "Map"), 241, 129, 225, TEXT, false, YELLOW);
        label(
            c,
            self.t("人数", "Players"),
            474,
            129,
            79,
            TEXT,
            true,
            YELLOW,
        );
        label(
            c,
            self.t("主机地址", "Host Address"),
            53,
            374,
            119,
            TEXT,
            false,
            PAPER,
        );
        label(
            c,
            self.t("密码（可选）", "Password"),
            53,
            415,
            119,
            TEXT,
            false,
            PAPER,
        );
        for (rect, field, value) in [
            (PLAYER, panel.name.as_ref(), panel.local_name.as_str()),
            (
                ADDRESS,
                (self.field == Some(Field::Address)).then_some(&self.address),
                self.address.text(),
            ),
            (
                PASSWORD,
                (self.field == Some(Field::Password)).then_some(&self.password),
                "",
            ),
        ] {
            let (x, y, w, h) = rect;
            c.rect(x, y, w, h, [7, 7, 10, 255]);
            if let Some(editor) = field {
                editor.draw(c);
            } else {
                bevel(c, rect);
                if contains(hover, rect) {
                    c.outline(x, y, w, h, YELLOW);
                }
                let (value, ink) = if rect == ADDRESS && value.is_empty() {
                    (
                        self.t("IPv4 或 IPv6，可带端口", "IPv4 or IPv6, optional port"),
                        TRACK,
                    )
                } else if rect == PASSWORD {
                    if self.password.text().is_empty() {
                        (
                            self.t("无密码请留空", "Leave blank for an open game"),
                            TRACK,
                        )
                    } else {
                        ("********", YELLOW)
                    }
                } else {
                    (value, YELLOW)
                };
                label(c, value, x + 5, y + 5, w - 10, TEXT, false, ink);
            }
        }
        let servers = &self.view.servers;
        let arrows = [art.up.as_ref(), art.down.as_ref()];
        let selected = servers
            .iter()
            .position(|s| s.address == self.address.text());
        self.list
            .draw_selection(c, LIST, servers.len(), arrows, selected, |c, i, x, y, _| {
                let server = &servers[i];
                label(c, &server.name, x, y, 180, 14, false, YELLOW);
                label(c, &server.map, 241, y, 225, 14, false, YELLOW);
                let count = format!("{} / {}", server.players, server.capacity);
                label(c, &count, 474, y, 79, 14, true, YELLOW);
            });
        if servers.is_empty() && !self.view.busy {
            label(
                c,
                self.t("未发现房间", "No games found"),
                60,
                220,
                512,
                17,
                true,
                PAPER,
            );
            label(
                c,
                self.t(
                    "可以创建房间，或输入主机地址直接加入",
                    "Host a game or join by entering the host address.",
                ),
                60,
                250,
                512,
                14,
                true,
                TRACK,
            );
        }
        let hint = if self.view.busy {
            self.t(
                "正在连接房主，按「上一页」取消。",
                "Connecting to the host. Select Back to cancel.",
            )
        } else if self.view.status.is_empty() {
            self.t(
                "双击房间即可加入。请确保所有玩家使用相同的游戏版本、地图和 MOD。",
                "Double-click a game to join. All players need the same game version, map and mod.",
            )
        } else {
            &self.view.status
        };
        label_wrap(c, hint, 53, 459, 526, 68, 15, PAPER);
    }

    pub(in crate::menu) fn draw_room(&self, c: &mut Canvas, room: &Room) {
        c.rect(30, 403, 570, 148, BACKGROUND);
        bevel(c, (30, 403, 570, 148));
        let humans = SessionKind::Online.capacity(room.capacity, room.capacity);
        let cpu = room
            .setup
            .rows
            .iter()
            .take(room.capacity)
            .filter(|seat| seat.cpu != 0)
            .count();
        let group = format!(
            "{}   {} / {humans}      AI   {cpu}",
            self.t("玩家", "Players"),
            room.players.len(),
        );
        label(c, &group, 46, 417, 245, 15, false, YELLOW);
        let who = room.players.iter().find(|p| p.row == room.local);
        if let Some(me) = who {
            let name = format!(
                "{}   {}  {}",
                self.t("我的席位", "My slot"),
                room.local + 1,
                me.name
            );
            label(c, &name, 297, 417, 286, 15, false, YELLOW);
        }
        // Keep each socket address intact so guests can transcribe it. The
        // transport reports up to two IPv4 addresses and one IPv6 address.
        label(c, self.t("主机地址", "Host"), 46, 443, 65, 14, false, PAPER);
        let (v6, v4): (Vec<_>, Vec<_>) = room
            .address
            .split_whitespace()
            .partition(|address| address.starts_with('['));
        if v4.is_empty() && v6.is_empty() {
            label(
                c,
                self.t("未检测到地址", "No address detected"),
                116,
                443,
                467,
                14,
                false,
                TRACK,
            );
        } else {
            for (i, addresses) in [v4, v6].iter().filter(|list| !list.is_empty()).enumerate() {
                label(
                    c,
                    &addresses.join("    "),
                    116,
                    443 + i as i32 * 19,
                    467,
                    14,
                    false,
                    PAPER,
                );
            }
        }
        let status = if !self.view.status.is_empty() {
            &self.view.status
        } else if room.local == 0 {
            self.t("将主机地址发给其他玩家。更换地图或修改规则后，玩家需要重新准备。", "Share the address with other players. Changing the map or rules resets guest readiness.")
        } else if ready(room) {
            self.t(
                "已准备，正在等待房主开始游戏。",
                "Ready. Waiting for the host to start.",
            )
        } else {
            self.t(
                "选择自己的阵营、颜色、位置和小队，然后按「准备」。",
                "Choose your country, color, start and team, then select Ready.",
            )
        };
        label_wrap(c, status, 46, 490, 537, 54, 15, TRACK);
    }
}
