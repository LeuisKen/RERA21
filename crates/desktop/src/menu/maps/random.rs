//! Capacity picker for a generated skirmish. The seed belongs to the map,
//! independently of the match random stream and the active lobby roster.
use super::super::dialogs::{Rect, contains};
use super::super::font::label;
use super::list::Layout;
use super::{Canvas, Image, YELLOW, generated, preview_to_image};
use rera21_profiles::seats::{
    CLASSIC_MAX_SEATS, ONLINE_INITIAL_SEATS, ONLINE_MAX_SEATS, SOLO_MAX_SEATS,
};

const PRESETS: [usize; 12] = [
    2,
    4,
    CLASSIC_MAX_SEATS,
    ONLINE_INITIAL_SEATS,
    16,
    24,
    ONLINE_MAX_SEATS,
    48,
    64,
    80,
    120,
    SOLO_MAX_SEATS,
];
const GOLD: [u8; 4] = [247, 212, 144, 255];
const DIM: [u8; 4] = [135, 118, 104, 255];

pub(super) fn inland_label(players: usize) -> String {
    format!("隨機平原 ({players})")
}

pub(super) fn image(name: &str) -> Option<Image> {
    let p = generated::preview(name)?;
    preview_to_image(&p, p.waypoints.len())
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Action {
    Browse,
    Set(usize),
}

#[derive(Debug)]
struct Control {
    rect: Rect,
    text: String,
    action: Action,
    active: bool,
}

#[derive(Debug)]
pub(super) struct Panel {
    pub seed: u32,
    layout: Layout,
    players: usize,
    count: String,
    code: String,
    controls: Vec<Control>,
}

impl Panel {
    fn frame(layout: Layout) -> Rect {
        let (x, y, _, h) = layout.mode;
        let (rx, _, rw, _) = layout.maps;
        (x, y + (h - 264) / 2, rx + rw - x, 264)
    }

    pub fn new(layout: Layout, players: usize, seed: u32) -> Self {
        let (x, y, w, _) = Self::frame(layout);
        let mid = x + w / 2;
        let mut controls = Vec::with_capacity(PRESETS.len() + 5);
        for (offset, delta, text) in [
            (-187, -10, "-10"),
            (-127, -1, "-"),
            (73, 1, "+"),
            (133, 10, "+10"),
        ] {
            controls.push(Control {
                rect: (mid + offset, y + 39, 54, 35),
                action: Action::Set(
                    players
                        .saturating_add_signed(delta)
                        .clamp(2, SOLO_MAX_SEATS),
                ),
                active: false,
                text: text.into(),
            });
        }
        for (i, n) in PRESETS.into_iter().enumerate() {
            if n <= SOLO_MAX_SEATS {
                controls.push(Control {
                    rect: (
                        mid - 187 + i as i32 % 4 * 95,
                        y + 93 + i as i32 / 4 * 37,
                        89,
                        31,
                    ),
                    action: Action::Set(n),
                    active: n == players,
                    text: n.to_string(),
                });
            }
        }
        controls.push(Control {
            rect: (mid + 58, y + 218, 129, 29),
            action: Action::Browse,
            active: false,
            text: "返回地圖列表".into(),
        });
        Self {
            seed,
            layout,
            players,
            count: format!("{players} 席"),
            code: format!("地圖種子   {seed:08X}"),
            controls,
        }
    }

    pub fn pick(&self, xy: (i32, i32)) -> Option<Action> {
        self.controls
            .iter()
            .find(|control| contains(xy, control.rect))
            .map(|control| control.action)
            .filter(|a| !matches!(a,Action::Set(n) if *n == self.players))
    }

    pub fn draw(&self, c: &mut Canvas, hover: (i32, i32)) {
        let frame = Self::frame(self.layout);
        let (x, y, w, h) = frame;
        let mid = x + w / 2;
        label(c, "隨機地圖", x, y - 66, w, 21, true, YELLOW);
        label(
            c,
            "溫帶平原    全陸地    每席雙礦",
            x,
            y - 31,
            w,
            15,
            true,
            GOLD,
        );
        c.rect(x, y, w, h, [16, 3, 3, 255]);
        self.layout.frame(c, frame);
        label(c, "地圖容量", x, y + 11, w, 15, true, GOLD);
        label(c, &self.count, mid - 68, y + 42, 136, 24, true, YELLOW);
        for offset in [82, 207] {
            c.rect(mid - 187, y + offset, 374, 1, [141, 48, 24, 255]);
        }
        label(c, &self.code, mid - 187, y + 225, 235, 15, false, GOLD);
        for control in &self.controls {
            let rect = control.rect;
            let (x, y, w, h) = rect;
            let active = control.active;
            let disabled = !active && matches!(control.action,Action::Set(n) if n == self.players);
            let hot = !disabled && contains(hover, rect);
            let red = if disabled {
                28
            } else if hot {
                188
            } else if active {
                146
            } else {
                78
            };
            for dy in 1..h - 1 {
                let light = red * (h - (2 * dy - h).abs()) / h;
                c.rect(
                    x + 1,
                    y + dy,
                    w - 2,
                    1,
                    [
                        (red / 3 + light) as u8,
                        if hot { (light * 2 / 3) as u8 } else { 5 },
                        4,
                        255,
                    ],
                );
            }
            self.layout.frame(c, rect);
            if active && !disabled {
                c.outline(x + 2, y + 2, w - 4, h - 4, YELLOW);
            }
            label(
                c,
                &control.text,
                x + 3,
                y + (h - 15) / 2,
                w - 6,
                15,
                true,
                if disabled { DIM } else { YELLOW },
            );
        }
        label(
            c,
            "按「隨機地圖」重新生成，按「使用地圖」確認。",
            x,
            y + h + 16,
            w,
            14,
            true,
            GOLD,
        );
    }
}
