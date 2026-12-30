//! Capacity picker for a generated skirmish. The seed belongs to the map,
//! independently of the match random stream and the active lobby roster.
use super::super::dialogs::{Rect, contains};
use super::super::font::label;
use super::list::Layout;
use super::{Canvas, Image, YELLOW, generated, preview_to_image};
use rera21_profiles::seats::{
    CLASSIC_MAX_SEATS, Geography, ONLINE_INITIAL_SEATS, ONLINE_MAX_SEATS, RandomMap, SOLO_MAX_SEATS,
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

pub(super) fn nameplate(name: &str, players: usize) -> String {
    let label = match RandomMap::parse(name) {
        Some(map) if map.geography == Geography::Islands => "隨機群島",
        Some(map) if map.geography == Geography::Continent => "隨機大陸",
        Some(map) if map.geography == Geography::River => "隨機河谷",
        Some(map) if map.hills == 2 => "隨機山地",
        Some(map) if map.snow => "隨機雪地",
        Some(_) => "隨機溫帶",
        None => "隨機平原",
    };
    format!("{label} ({players})")
}

pub(super) fn image(name: &str, budget: generated::Budget) -> Option<Image> {
    let p = generated::configured_preview(name, budget)?;
    preview_to_image(&p, p.waypoints.len())
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Action {
    Browse,
    Set(usize),
    Change(RandomMap),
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
    pub map: RandomMap,
    legacy: bool,
    layout: Layout,
    players: usize,
    count: String,
    code: String,
    pub draft: Option<String>,
    controls: Vec<Control>,
}

impl Panel {
    fn frame(layout: Layout) -> Rect {
        let (x, y, _, h) = layout.mode;
        let (rx, _, rw, _) = layout.maps;
        (x, y + (h - 410) / 2 - 26, rx + rw - x, 410)
    }

    pub fn new(layout: Layout, map: RandomMap, legacy: bool) -> Self {
        let RandomMap { players, seed, .. } = map;
        let (x, y, w, _) = Self::frame(layout);
        let mid = x + w / 2;
        let mut controls = Vec::with_capacity(PRESETS.len() + 32);
        if !legacy {
            let water: &[&str] = match map.geography {
                Geography::Inland => &["無", "池塘", "湖泊"],
                Geography::River => &["窄河", "中河", "寬河"],
                _ => &["少", "適中", "多"],
            };
            for (row, (values, selected)) in [
                (&["內陸", "群島", "大陸", "河谷"][..], map.geography as u8),
                (&["溫帶", "雪地"][..], u8::from(map.snow)),
                (water, map.water),
                (&["平地", "丘陵", "山地"][..], map.hills),
                (&["無", "疏林", "密林"][..], map.woods),
                (&["少", "適中", "豐富"][..], map.ore),
                (&["無", "小鎮", "城區"][..], map.towns),
                (&["無", "少量", "豐富"][..], map.technology),
                (&["關閉", "開啟"][..], u8::from(map.population)),
            ]
            .into_iter()
            .enumerate()
            {
                let width = 296 / values.len() as i32;
                for (col, text) in values.iter().enumerate() {
                    let mut next = map;
                    let value = col as u8;
                    match row {
                        0 => next.geography = Geography::CHOICES[col],
                        1 => next.snow = value != 0,
                        2 => next.water = value,
                        3 => next.hills = value,
                        4 => next.woods = value,
                        5 => next.ore = value,
                        6 => {
                            next.towns = value;
                            if value == 0 {
                                next.population = false;
                            }
                        }
                        7 => next.technology = value,
                        _ => {
                            next.population = value != 0;
                            if next.population {
                                next.towns = next.towns.max(1);
                            }
                        }
                    }
                    controls.push(Control {
                        rect: (
                            mid - 105 + width * col as i32,
                            y + 9 + row as i32 * 27,
                            width - 4,
                            24,
                        ),
                        text: (*text).into(),
                        action: Action::Change(next),
                        active: value == selected,
                    });
                }
            }
        }
        for (offset, delta, text) in [
            (-187, -10, "-10"),
            (-127, -1, "-"),
            (73, 1, "+"),
            (133, 10, "+10"),
        ] {
            controls.push(Control {
                rect: (mid + offset, y + 262, 54, 29),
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
                        mid - 187 + i as i32 % 6 * 63,
                        y + 299 + i as i32 / 6 * 32,
                        59,
                        28,
                    ),
                    action: Action::Set(n),
                    active: n == players,
                    text: n.to_string(),
                });
            }
        }
        controls.push(Control {
            rect: (mid + 58, y + 370, 129, 29),
            action: Action::Browse,
            active: false,
            text: "返回地圖列表".into(),
        });
        Self {
            map,
            legacy,
            layout,
            players,
            count: format!("{players} 席"),
            code: seed.to_string(),
            draft: None,
            controls,
        }
    }

    pub fn seed_rect(&self) -> Rect {
        let (x, y, w, _) = Self::frame(self.layout);
        (x + w / 2 - 108, y + 370, 145, 29)
    }

    pub fn edit(&mut self, xy: (i32, i32)) -> bool {
        self.draft = None;
        if !self.legacy && contains(xy, self.seed_rect()) {
            self.draft = Some(String::new());
            return true;
        }
        false
    }

    pub fn pick(&self, xy: (i32, i32)) -> Option<Action> {
        self.controls
            .iter()
            .find(|control| contains(xy, control.rect))
            .map(|control| control.action)
            .filter(|a| {
                !matches!(a,Action::Set(n) if *n == self.players)
                    && !matches!(a,Action::Change(map) if *map==self.map)
            })
    }

    pub fn draw(&self, c: &mut Canvas, hover: (i32, i32)) {
        let frame = Self::frame(self.layout);
        let (x, y, w, h) = frame;
        let mid = x + w / 2;
        let top = if self.legacy { y + 250 } else { y };
        label(c, "隨機地圖", x, top - 31, w, 21, true, YELLOW);
        let outer = (x, top, w, y + h - top);
        c.rect(x, top, w, y + h - top, [16, 3, 3, 255]);
        self.layout.frame(c, outer);
        if !self.legacy {
            for (row, text) in [
                "地形",
                "氣候",
                "水域",
                "起伏",
                "植被",
                "礦藏",
                "城鎮",
                "科技建築",
                "平民車輛",
            ]
            .into_iter()
            .enumerate()
            {
                label(
                    c,
                    text,
                    mid - 187,
                    y + 14 + 27 * row as i32,
                    76,
                    15,
                    true,
                    GOLD,
                );
            }
            c.rect(mid - 187, y + 255, 374, 1, [141, 48, 24, 255]);
        }
        label(c, &self.count, mid - 68, y + 265, 136, 22, true, YELLOW);
        c.rect(mid - 187, y + 364, 374, 1, [141, 48, 24, 255]);
        label(c, "地圖種子", mid - 187, y + 377, 76, 15, false, GOLD);
        let rect = self.seed_rect();
        if !self.legacy {
            self.layout.frame(c, rect);
            if self.draft.is_some() || contains(hover, rect) {
                c.outline(rect.0 + 2, rect.1 + 2, rect.2 - 4, rect.3 - 4, YELLOW);
            }
        }
        let seed = self.draft.as_ref().unwrap_or(&self.code);
        label(
            c,
            if seed.is_empty() { "_" } else { seed },
            rect.0 + 4,
            y + 377,
            rect.2 - 8,
            15,
            true,
            YELLOW,
        );
        for control in &self.controls {
            let rect = control.rect;
            let (x, y, w, h) = rect;
            let active = control.active;
            let disabled = !active && matches!(control.action,Action::Set(n) if n == self.players);
            button(
                c,
                self.layout,
                (x, y, w, h),
                &control.text,
                hover,
                active,
                disabled,
            );
        }
        label(
            c,
            if self.draft.is_some() {
                "輸入 0 到 4294967295，Enter 套用，Esc 取消。"
            } else {
                "按「隨機地圖」更換種子，按「使用地圖」確認。"
            },
            x,
            y + h + 16,
            w,
            14,
            true,
            GOLD,
        );
    }
}

pub(super) fn button(
    c: &mut Canvas,
    layout: Layout,
    rect: Rect,
    text: &str,
    hover: (i32, i32),
    active: bool,
    disabled: bool,
) {
    let (x, y, w, h) = rect;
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
    layout.frame(c, rect);
    if active && !disabled {
        c.outline(x + 2, y + 2, w - 4, h - 4, YELLOW);
    }
    label(
        c,
        text,
        x + 3,
        y + (h - 15) / 2,
        w - 6,
        15,
        true,
        if disabled { DIM } else { YELLOW },
    );
}
