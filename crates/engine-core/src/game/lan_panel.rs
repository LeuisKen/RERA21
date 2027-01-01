//! The LAN monitor belongs to the battle HUD. Use public lobby numbers here,
//! independently of the order of simulation sides on the local machine.
use super::{Canvas, Capture, Game};
use crate::lan::Monitor;
use crate::menu::{
    dialogs::{Rect, TRACK, contains},
    font::{label, label_wrap},
};

const TOP: i32 = 12;
const WIDTH: i32 = 528;
const ROW: i32 = 23;
const INK: [u8; 4] = [239, 241, 225, 255];
const LOCAL: [u8; 4] = [124, 240, 196, 255];
const ALERT: [u8; 4] = [255, 199, 88, 255];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Hit {
    Toggle,
    Transfer,
    Cancel,
    Confirm,
    Table,
}

#[derive(Default)]
pub(super) struct Panel {
    english: bool,
    open: bool,
    confirming: bool,
    error: Option<String>,
}

struct Layout {
    bounds: Rect,
    toggle: Rect,
    transfer: Option<Rect>,
    confirm: Option<Rect>,
}

impl Layout {
    fn hit(&self, point: (i32, i32)) -> Option<Hit> {
        if contains(point, self.toggle) {
            Some(Hit::Toggle)
        } else if self.confirm.is_some_and(|r| contains(point, r)) {
            Some(Hit::Confirm)
        } else if self.transfer.is_some_and(|r| contains(point, r)) {
            Some(if self.confirm.is_some() {
                Hit::Cancel
            } else {
                Hit::Transfer
            })
        } else {
            contains(point, self.bounds).then_some(Hit::Table)
        }
    }
}

impl Game {
    pub(super) fn lan_panel_hit(&self) -> Option<Hit> {
        let monitor = self.lan.monitor()?;
        if !self.battle_surface() || self.settled_skirmish() {
            return None;
        }
        self.lan_panel
            .layout(monitor, self.viewport.field.width)
            .hit(self.hover?)
    }

    // A click is valid only if press and release hit the same live control.
    // Losing host status while pressed invalidates a pending confirmation.
    pub(super) fn lan_panel_pointer(&mut self, action: &str) -> bool {
        let hit = self.lan_panel_hit();
        if let Some(Capture::Lan(pressed)) = self.press_origin {
            if action == "up" {
                self.press_origin = None;
                if hit == Some(pressed) && self.lan_panel.activate(pressed) {
                    self.lan_panel.error = self.lan.handoff().err();
                }
            }
            return true;
        }
        let Some(hit) = hit else {
            if matches!(action, "down" | "rightdown" | "right") {
                self.lan_panel.cancel_confirmation();
            }
            return false;
        };
        self.input.hover = (-1, -1);
        if action == "down" && self.press_origin.is_none() {
            self.mouse_scroll.stop();
            self.hud.clear_hover_tip_state();
            self.press_origin = Some(Capture::Lan(hit));
        } else if matches!(action, "up" | "rightup") {
            // Releasing a field press on the table cannot target the unit under it.
            self.abort_field_gesture();
        }
        true
    }

    pub(super) fn draw_lan_panel(&mut self, c: &mut Canvas) {
        if let Some(monitor) = self.lan.monitor()
            && !self.settled_skirmish()
        {
            self.lan_panel
                .draw(c, monitor, self.viewport.field.width, self.hover);
        }
    }
}

impl Panel {
    pub(super) fn new(english: bool) -> Self {
        Self {
            english,
            ..Self::default()
        }
    }

    pub(super) fn cancel_confirmation(&mut self) {
        self.confirming = false;
    }

    fn activate(&mut self, hit: Hit) -> bool {
        self.error = None;
        self.confirming = hit == Hit::Transfer;
        if hit == Hit::Toggle {
            self.open = !self.open;
        }
        hit == Hit::Confirm
    }

    fn layout(&self, m: &Monitor, width: i32) -> Layout {
        let right = width - 12;
        let toggle = (right - 136, TOP, 136, 32);
        let bounds = if self.open {
            (right - WIDTH, TOP, WIDTH, 96 + ROW * m.rows.len() as i32)
        } else {
            toggle
        };
        let host = self.open && m.host == m.local && !m.migrating && m.rows.len() > 1;
        Layout {
            bounds,
            toggle,
            transfer: host.then_some((right - 308, TOP, 164, 32)),
            confirm: (host && self.confirming).then_some((right - WIDTH + 4, TOP, 208, 32)),
        }
    }

    fn draw(&mut self, c: &mut Canvas, m: &Monitor, width: i32, hover: Option<(i32, i32)>) {
        let layout = self.layout(m, width);
        if layout.transfer.is_none() {
            self.confirming = false;
            self.error = None;
        }
        let t = |zh, en| if self.english { en } else { zh };
        let (x, y, w, h) = layout.bounds;
        c.labels.cover(x, y, w, h, c.w as i32);
        c.rect(x, y, w, h, [5, 13, 17, 232]);
        c.outline(x, y, w, h, TRACK);
        let toggle = if m.migrating {
            t("移交房主中", "Migrating...")
        } else if self.open {
            t("收起网络面板", "Hide LAN")
        } else {
            t("网络状态  +", "LAN Stats +")
        };
        let button = |c: &mut Canvas, rect: Rect, text: &str, warn: bool| {
            let (x, y, w, h) = rect;
            let hot = hover.is_some_and(|pt| contains(pt, rect));
            let color = if warn {
                ALERT
            } else if hot {
                LOCAL
            } else {
                INK
            };
            c.rect(
                x,
                y,
                w,
                h,
                if hot {
                    [32, 68, 74, 255]
                } else {
                    [13, 32, 40, 255]
                },
            );
            c.outline(x, y, w, h, if hot || warn { color } else { TRACK });
            label(c, text, x + 4, y + 8, w - 8, 16, true, color);
        };
        button(c, layout.toggle, toggle, m.migrating);
        if !self.open {
            return;
        }
        if let Some(rect) = layout.confirm {
            button(c, rect, t("确认移交并留在对局", "Confirm & stay"), true);
        } else {
            let title = format!(
                "{} #{}    {} {}",
                t("房主", "Host"),
                m.host + 1,
                t("窗口", "Window"),
                m.window
            );
            label(c, &title, x + 10, y + 8, 204, 16, false, INK);
        }
        if let Some(rect) = layout.transfer {
            let text = if self.confirming {
                t("取消", "Cancel")
            } else {
                t("移交房主", "Transfer host")
            };
            button(c, rect, text, false);
        }

        if let Some(reason) = &self.error {
            label_wrap(c, reason, x + 10, y + 40, w - 20, 16, 15, ALERT);
        } else if let Some(me) = m.rows.iter().find(|row| row.row == m.local) {
            let summary = format!(
                "{} #{}    {} {}/s    {} {}/s",
                t("本机", "Local"),
                m.local + 1,
                t("发送", "TX"),
                rate(me.tx_bps),
                t("接收", "RX"),
                rate(me.rx_bps)
            );
            label(c, &summary, x + 10, y + 40, w - 20, 16, false, LOCAL);
        }

        c.rect(x + 1, y + 63, w - 2, ROW, [25, 44, 53, 255]);
        let columns = [(176, 72), (250, 86), (338, 90), (430, 90)];
        label(
            c,
            t("玩家", "Player"),
            x + 10,
            y + 67,
            164,
            15,
            false,
            TRACK,
        );
        let headings = [
            "RTT ms",
            t("落后步数", "Lag (ticks)"),
            t("发送/s", "TX/s"),
            t("接收/s", "RX/s"),
        ];
        for ((dx, span), heading) in columns.into_iter().zip(headings) {
            label(c, heading, x + dx, y + 67, span, 15, true, TRACK);
        }
        for (idx, row) in m.rows.iter().enumerate() {
            let top = y + 63 + (idx as i32 + 1) * ROW;
            let local = row.row == m.local;
            if local {
                c.rect(x + 1, top, w - 2, ROW, [18, 63, 57, 255]);
            }
            let ink = if local { LOCAL } else { INK };
            let seat = format!("#{}", row.row + 1);
            label(c, &seat, x + 10, top + 4, 36, 16, false, ink);
            // One bounded line even on platforms using the bitmap fallback.
            label_wrap(c, &row.name, x + 48, top + 4, 126, 17, 16, ink);
            let values = [
                (row.rtt_ms.to_string(), ink),
                (
                    row.lag.to_string(),
                    if row.lag > m.window { ALERT } else { ink },
                ),
                (rate(row.tx_bps), ink),
                (rate(row.rx_bps), ink),
            ];
            for ((dx, span), (text, color)) in columns.into_iter().zip(values) {
                label(c, &text, x + dx, top + 4, span, 16, true, color);
            }
        }
    }
}

fn rate(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["kB", "MB", "GB", "TB", "PB", "EB"] {
        if value < 999.5 {
            break;
        }
        unit = next;
        value /= 1000.;
    }
    if bytes >= 1000 && value < 99.95 {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.0} {unit}")
    }
}

#[cfg(test)]
mod tests;
