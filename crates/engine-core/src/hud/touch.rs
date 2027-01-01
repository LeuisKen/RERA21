//! Landscape sidebar. Controls, radar and production all use the same screen rectangles.
mod skin;
#[cfg(test)]
mod tests;
use super::CameoSlot;
use super::{
    CAMEO_COLUMNS, CAMEO_FALLBACK_H, CAMEO_FALLBACK_W, Canvas, HitKind, Hud, Mode, SidebarReadout,
    as_pixels_mut, compact_time, region,
};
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Panel {
    width: i32,
    pub(crate) safe: [i32; 4],
    hidden: bool,
    pub(crate) folded: bool,
    columns: usize,
}
impl Default for Panel {
    fn default() -> Self {
        Self::new(0, false, false)
    }
}
impl Panel {
    pub(crate) fn width(self) -> i32 {
        self.width
    }
    pub(crate) fn new(width: i32, hidden: bool, folded: bool) -> Self {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let safe = crate::host_hooks::touch_insets();
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let safe = [0; 4];
        Self {
            width,
            safe,
            hidden,
            folded,
            columns: CAMEO_COLUMNS,
        }
    }
    pub(crate) fn with_columns(mut self, columns: u8) -> Self {
        self.columns = usize::from(columns.clamp(1, 3));
        self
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

const NAV_INSET: i32 = 82;
const POWER_INSET: i32 = 6;
fn card_height(w: i32) -> i32 {
    (w * CAMEO_FALLBACK_H + CAMEO_FALLBACK_W / 2) / CAMEO_FALLBACK_W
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
    pub(super) columns: usize,
    pub(super) pages: [Rect; 2],
    pub(super) nav: [Rect; 2],
}
impl Geometry {
    fn new(p: Panel) -> Self {
        let x = p.width - p.reserve();
        let w = p.reserve() - p.safe[2];
        let y = p.safe[1];
        let bottom = super::CANVAS_H;
        let body = Rect::new(x, 0, p.reserve(), bottom);
        // Reserve enough height for one complete row even with the narrowest
        // power strip. The actual card width is determined from the artwork.
        let room = bottom - y;
        let widest = (w - NAV_INSET - POWER_INSET) / p.columns as i32;
        let minimum = card_height(widest);
        let full = 348 + WINDOW.1 * 2 + 44 + minimum;
        let scale = if room >= full { 2 } else { 1 };
        let chrome = (room - WINDOW.1 * scale - 44 - minimum).clamp(200, 348);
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
            Rect::new(
                x + w - NAV_INSET,
                grid.y + 8 + i as i32 * (nav_h + 8),
                76,
                nav_h,
            )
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
            columns: p.columns,
            pages,
            nav,
        }
    }
    pub(super) fn radar_scale(self) -> i32 {
        self.radar.map_or(1, |r| r.w / WINDOW.0)
    }
    pub(super) fn power(self, art_width: i32) -> Rect {
        Rect::new(
            self.grid.x + POWER_INSET,
            self.grid.y + 8,
            art_width.clamp(1, 12),
            (self.grid.h - 16) / 2,
        )
    }

    /// The strip width sets the scale of every row. Only complete rows count
    /// towards a page, so the final cropped item can always scroll into view.
    pub(super) fn cards(self, power: Rect) -> (usize, Rect) {
        let right = self.nav[0].x;
        let w = (right - (power.x + 2 * power.w)) / self.columns as i32;
        let h = card_height(w);
        if w < CAMEO_FALLBACK_W || h > self.grid.h {
            return (0, Rect::default());
        }
        let first = Rect::new(right - w * self.columns as i32, self.grid.y, w, h);
        ((self.grid.h / h) as usize * self.columns, first)
    }
}

#[derive(Default)]
pub(super) struct Sidebar {
    panel: Panel,
    pub(super) layout: Option<Geometry>,
    skin: skin::Skin,
    card: Option<Canvas>,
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
    /// Include empty and clipped cells, but exclude the power meter, navigation and footer.
    pub(crate) fn touch_grid(&self, p: Point) -> bool {
        let (Some(grid), Some(g)) = (
            self.catalog_grid,
            self.touch.as_ref().and_then(|s| s.layout),
        ) else {
            return false;
        };
        let (x, y) = grid.origin;
        Rect::new(x, y, grid.size.0 * g.columns as i32, g.grid.h).contains(p)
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

// A native-size surface keeps even a one-pixel preview from writing behind
// the page buttons. Reuse it for every card including its clock and badges.
fn card_canvas() -> Canvas {
    let (w, h) = (CAMEO_FALLBACK_W as usize, CAMEO_FALLBACK_H as usize);
    Canvas {
        w,
        h,
        labels: Default::default(),
        pixels: vec![0; w * h * 4],
    }
}

impl Hud {
    pub(super) fn paint_card(
        &mut self,
        c: &mut Canvas,
        cell: CameoSlot,
        full_height: i32,
        kind: &HitKind,
        draw: impl FnOnce(&mut Self, &mut Canvas, CameoSlot),
    ) {
        let Some(sidebar) = self.touch.as_mut().filter(|s| s.layout.is_some()) else {
            draw(self, c, cell);
            return;
        };
        let mut card = sidebar.card.take().unwrap_or_else(card_canvas);
        let native = CameoSlot {
            x: 0,
            y: 0,
            w: CAMEO_FALLBACK_W,
            h: CAMEO_FALLBACK_H,
            side: cell.side,
        };
        card.clear(self.touch_theme().0.base);
        draw(self, &mut card, native);
        self.draw_card_badge(&mut card, native, kind);
        expand_card(
            &card,
            c,
            Rect::new(cell.x, cell.y, cell.w, cell.h),
            full_height,
        );
        self.touch.as_mut().unwrap().card = Some(card);
    }
}

/// Sample only the visible prefix, using the same scale as a complete card.
fn expand_card(src: &Canvas, c: &mut Canvas, r: Rect, full_height: i32) {
    const W: usize = CAMEO_FALLBACK_W as usize;
    const H: usize = CAMEO_FALLBACK_H as usize;
    if r.x < 0
        || r.y < 0
        || r.w < W as i32
        || r.h <= 0
        || full_height < H as i32
        || r.x + r.w > c.w as i32
        || r.y + r.h > c.h as i32
    {
        return;
    }
    let (x, y, w, h) = (r.x as usize, r.y as usize, r.w as usize, r.h as usize);
    let pixels = as_pixels_mut(&mut c.pixels);
    let mut top = 0;
    let (rows, _) = crate::canvas::as_pixels(&src.pixels).as_chunks::<W>();
    for (row, line) in rows.iter().enumerate() {
        let bottom = (((row + 1) * full_height as usize + H / 2) / H).min(h);
        let dst = (y + top) * c.w + x;
        let mut left = 0;
        for (col, &color) in line.iter().enumerate() {
            let right = ((col + 1) * w + W / 2) / W;
            pixels[dst + left..dst + right].fill(color);
            left = right;
        }
        for copy in top + 1..bottom {
            pixels.copy_within(dst..dst + w, (y + copy) * c.w + x);
        }
        if bottom == h {
            break;
        }
        top = bottom;
    }
}
