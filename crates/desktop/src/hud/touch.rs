//! Landscape sidebar. Controls, radar and production all use the same screen rectangles.
mod skin;
#[cfg(test)]
mod tests;
use super::{Canvas, HitKind, Hud, Mode, SidebarReadout, as_pixels_mut, compact_time, region};
use crate::menu::font::label;
use crate::terrain::radar::WINDOW;
use rera21_client::touch::Point;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Rect {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) w: i32,
    pub(super) h: i32,
}
impl Rect {
    fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    fn contains(self, (x, y): Point) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }
    pub(super) fn tuple(self) -> (i32, i32, i32, i32) {
        (self.x, self.y, self.w, self.h)
    }
    fn line<const N: usize>(x: i32, y: i32, w: i32, h: i32) -> [Rect; N] {
        let step = w / N as i32;
        std::array::from_fn(|i| Self::new(x + i as i32 * step, y, step, h))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Panel {
    width: i32,
    pub(crate) safe: [i32; 4],
    hidden: bool,
    pub(crate) folded: bool,
}
impl Panel {
    pub(crate) fn width(self) -> i32 {
        self.width
    }
    pub(crate) fn new(width: i32, hidden: bool, folded: bool) -> Self {
        #[cfg(target_os = "ios")]
        let safe = crate::host_hooks::touch_insets();
        #[cfg(not(target_os = "ios"))]
        let safe = [0; 4];
        Self {
            width,
            safe,
            hidden,
            folded,
        }
    }
    pub(crate) fn reserve(self) -> i32 {
        if self.hidden {
            0
        } else {
            400.min(self.width / 3) + self.safe[2]
        }
    }
    pub(crate) fn handle(self) -> (i32, i32, i32, i32) {
        (self.width - self.safe[2] - 42, self.safe[1] + 150, 42, 210)
    }
    pub(crate) fn reopen(self, p: Point) -> bool {
        let (x, y, w, h) = self.handle();
        self.hidden && Rect::new(x - 16, y, w + 16, h).contains(p)
    }
}

// The map toggle releases its entire band. The bottom row of controls never moves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Geometry {
    pub(super) body: Rect,
    pub(super) header: Rect,
    pub(super) top: [Rect; 3],
    pub(super) radar: Option<Rect>,
    pub(super) fold: Rect,
    pub(super) tools: [Rect; 2],
    pub(super) tabs: [Rect; 4],
    pub(super) grid: Rect,
    pub(super) pages: [Rect; 2],
    pub(super) nav: [Rect; 2],
}
impl Geometry {
    fn new(p: Panel) -> Self {
        let x = p.width - p.reserve();
        let w = p.reserve() - p.safe[2];
        let y = p.safe[1];
        let bottom = super::CANVAS_H - p.safe[3];
        let body = Rect::new(x, 0, p.reserve(), bottom);
        // Reserve a complete production row before assigning space to the radar.
        let room = bottom - y;
        let full = 348 + WINDOW.1 * 2 + 44 + 108;
        let scale = if room >= full { 2 } else { 1 };
        let chrome = (room - WINDOW.1 * scale - 44 - 108).clamp(200, 348);
        let unit = |v: i32| v * chrome / 348;
        let header = Rect::new(x, y, w, unit(48));
        let top = Rect::line(x + 8, y + header.h, w - 16, unit(76));
        let start = y + header.h + top[0].h;
        let radar = (!p.folded).then(|| {
            Rect::new(
                x + (w - WINDOW.0 * scale) / 2,
                start + 22,
                WINDOW.0 * scale,
                WINDOW.1 * scale,
            )
        });
        let tools_y = start + radar.map_or(0, |r| r.h + 44);
        let fold = Rect::new(x, start + 4, 40, radar.map_or(unit(160) - 8, |r| r.h + 32));
        let inset = if p.folded { 42 } else { 8 };
        let tools = Rect::line(x + inset, tools_y, w - inset - 8, unit(80));
        let tabs = Rect::line(x + inset, tools_y + unit(80), w - inset - 8, unit(80));
        let pages = Rect::line(x + 8, bottom - unit(64), w - 16, unit(64));
        let grid_y = tools_y + unit(80) * 2;
        let grid = Rect::new(x, grid_y, w, pages[0].y - grid_y);
        let nav_h = ((grid.h - 24) / 2).clamp(0, 112);
        let nav = std::array::from_fn(|i| {
            Rect::new(x + w - 82, grid.y + 8 + i as i32 * (nav_h + 8), 76, nav_h)
        });
        Self {
            body,
            header,
            top,
            radar,
            fold,
            tools,
            tabs,
            grid,
            pages,
            nav,
        }
    }
    pub(super) fn radar_scale(self) -> i32 {
        self.radar.map_or(1, |r| r.w / WINDOW.0)
    }
    pub(super) fn slots(self, ch: i32) -> usize {
        ((self.grid.h - 6 + 2 * super::CAMEO_ROW_GAP).max(0)
            / (2 * (ch + super::CAMEO_ROW_GAP)).max(1)) as usize
            * super::CAMEO_COLUMNS
    }
}

#[derive(Default)]
pub(super) struct Sidebar {
    panel: Panel,
    pub(super) layout: Option<Geometry>,
    skin: skin::Skin,
    funds: String,
    last_amount: Option<u32>,
}
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum Button {
    Map,
    Fold,
    Home,
    Event,
}

impl Sidebar {
    pub(super) fn reset_skin(&mut self) {
        self.skin = skin::Skin::default();
    }
}

impl Hud {
    pub(crate) fn set_touch_panel(&mut self, panel: Option<Panel>) {
        if let Some(p) = panel {
            self.touch.get_or_insert_with(Box::default).panel = p;
        } else {
            self.touch = None;
        }
    }
    pub(crate) fn touch_button(&self, p: Point) -> Option<Button> {
        let g = self.touch.as_ref()?.layout?;
        [
            (g.top[1], Button::Map),
            (g.fold, Button::Fold),
            (g.nav[0], Button::Home),
            (g.nav[1], Button::Event),
        ]
        .into_iter()
        .find_map(|(r, b)| r.contains(p).then_some(b))
    }
    pub(crate) fn touch_radar(&self, p: Point) -> bool {
        self.touch
            .as_ref()
            .and_then(|s| s.layout)
            .and_then(|g| g.radar)
            .is_some_and(|r| r.contains(p))
    }
    pub(crate) fn transmitting(&self) -> bool {
        self.transmission.busy()
    }
    pub(super) fn draw_touch_pages(&mut self, c: &mut Canvas, g: &Geometry, enabled: [bool; 2]) {
        let campaign = matches!(self.briefing_page(), super::PanelPage::Briefing);
        if let (Some(sidebar), Some(style)) = (&mut self.touch, self.touch_style.get()) {
            let art = super::theme::Artwork {
                style,
                assets: self.assets.as_ref(),
                cover: self.radar_cover.frame,
                campaign,
            };
            sidebar.skin.pages(c, g, &art, enabled);
        }
    }

    pub(super) fn control_ink(&self) -> [u8; 4] {
        if self.touch.is_some()
            && let Some(style) = self.touch_style.get()
        {
            return style.theme.accent;
        }
        super::sidebar_ink(self.side)
    }

    pub(super) fn draw_touch_base(
        &mut self,
        c: &mut Canvas,
        input: &super::Input,
        credits: u32,
        readout: SidebarReadout,
        tick: u32,
    ) -> Option<Geometry> {
        let mut panel = self.touch.as_ref()?.panel;
        if panel.hidden {
            self.touch.as_mut()?.layout = None;
            return None;
        }
        panel.folded &= !self.transmitting();
        let g = Geometry::new(panel);
        let style = self
            .touch_style
            .get_or_init(|| Box::new(super::TouchStyle::load(self)));
        let (theme, zh) = (style.theme, style.zh);
        let art = super::theme::Artwork {
            style,
            assets: self.assets.as_ref(),
            cover: self.radar_cover.frame,
            campaign: matches!(self.briefing_page(), super::PanelPage::Briefing),
        };
        let frames = std::array::from_fn(|i| match i {
            0 => usize::from(matches!(input.mode, Mode::Repair)),
            1 => usize::from(matches!(input.mode, Mode::Sell)),
            _ => self.tabs.frame(i as u8 - 2, self.active_tab, tick),
        });
        let state = self.touch.as_mut()?;
        state.layout = Some(g);
        state.skin.draw(c, &g, &art, frames);
        let h = g.header;
        if state.last_amount != Some(credits) {
            use std::fmt::Write;
            state.funds.clear();
            let _ = write!(state.funds, "{credits}");
            state.last_amount = Some(credits);
        }
        let text = |c: &mut Canvas, s: &str, x: i32, w: i32| {
            let size = (h.h - 8).min(34);
            label(
                c,
                s,
                x,
                h.y + (h.h - size) / 2,
                w,
                size as u32,
                true,
                theme.ink,
            )
        };
        match readout {
            SidebarReadout::Funds => text(c, &state.funds, h.x, h.w),
            SidebarReadout::Elapsed(t) => text(c, &compact_time(t), h.x, h.w),
            SidebarReadout::Both(t) => {
                text(c, &state.funds, h.x, h.w / 2);
                text(c, &compact_time(t), h.x + h.w / 2, h.w / 2);
            }
        }
        for (i, r) in g.nav.into_iter().enumerate() {
            let vertical = zh && r.h >= 80;
            let lines = match (i, zh, vertical) {
                (0, true, true) => ["回", "家"],
                (_, true, true) => ["事", "件"],
                (0, true, false) => ["回家", ""],
                (_, true, false) => ["事件", ""],
                (0, false, _) => ["Base", ""],
                _ => ["Alert", ""],
            };
            let ink = theme.ink;
            c.rect(r.x, r.y, r.w, r.h, theme.base);
            c.outline(r.x, r.y, r.w, r.h, ink);
            for (j, s) in lines.into_iter().enumerate().filter(|(_, s)| !s.is_empty()) {
                let line_h = if vertical { r.h / 2 } else { r.h };
                let size = (line_h - 4).min(if vertical { 36 } else { 24 });
                label(
                    c,
                    s,
                    r.x,
                    r.y + (line_h - size) / 2 + j as i32 * line_h,
                    r.w,
                    size as u32,
                    true,
                    ink,
                );
            }
        }
        Some(g)
    }

    pub(super) fn touch_controls(&mut self, g: Geometry) {
        let mut add = |r: Rect, k| self.push_hit(region(r.x, r.y, r.w, r.h, k, "", ""));
        add(g.top[0], HitKind::Briefing);
        add(g.top[2], HitKind::Options);
        add(g.tools[0], HitKind::Repair);
        add(g.tools[1], HitKind::Sell);
        for (i, r) in g.tabs.into_iter().enumerate() {
            let kind = if self.tabs.has_items(i as u8) {
                HitKind::Tab(i as u8)
            } else {
                HitKind::Consume
            };
            self.push_hit(region(r.x, r.y, r.w, r.h, kind, "", ""));
        }
    }
}

// Expand only dynamic pixels in place. Work backward because the source is the
// upper-left quadrant of its destination. Labels and trim stay at native resolution.
pub(super) fn double(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32) {
    if x < 0 || y < 0 || w <= 0 || h <= 0 || x + 2 * w > c.w as i32 || y + 2 * h > c.h as i32 {
        return;
    }
    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    let pixels = as_pixels_mut(&mut c.pixels);
    for line in (0..h).rev() {
        let src = (y + line) * c.w + x;
        let dst = (y + line * 2) * c.w + x;
        for col in (0..w).rev() {
            let color = pixels[src + col];
            pixels[dst + col * 2] = color;
            pixels[dst + col * 2 + 1] = color;
        }
        pixels.copy_within(dst..dst + 2 * w, dst + c.w);
    }
}
