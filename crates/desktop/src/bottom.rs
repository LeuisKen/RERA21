//! Battlefield bottom command bar: end caps, tiled chrome, and hotkey buttons.

use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;

use crate::canvas::{Canvas, Image};
use crate::commands::{Command, Team};
use crate::library::Library;

const BATTLE_W: i32 = 1112;
const BAR_X0: i32 = 0;
const BAR_Y0: i32 = 928;
const BAR_H: i32 = 32;
const CAP_W: i32 = 28;
const BTN_W: i32 = 52;
const BTN_H: i32 = 32;

/// Icon file and logical action. Remapping keys never changes the buttons.
const BUTTONS: &[(&str, Command)] = &[
    ("button00.shp", Command::Team(Team::Select, 1)),
    ("button01.shp", Command::Team(Team::Select, 2)),
    ("button03.shp", Command::TypeSelect),
    ("button04.shp", Command::DeployObject),
    ("button06.shp", Command::GuardObject),
    ("button09.shp", Command::PlanningMode),
];

/// Bottom action bar drawn across the battle strip (`0..1112`, `928..960`).
pub struct Bar {
    lendcap: Option<Image>,
    closed_cap: Option<Image>,
    spacer: Option<Image>,
    rendcap: Option<Image>,
    bttnbkgd: Option<Image>,
    buttons: Vec<Option<ButtonArt>>,
}

struct ButtonArt {
    frames: Vec<Image>,
    command: Command,
}

type ButtonLayoutItem<'a> = ((i32, i32, i32, i32), &'a ButtonArt);

impl Bar {
    /// Load end caps, tile chrome, and command buttons from `sidebar.pal` + SHPs.
    ///
    /// Missing or undecodable assets stay `None`; nothing is invented.
    pub fn new(lib: &Library) -> Self {
        let pal = load_pal(lib, "sidebar.pal");
        let mut caps = load_frames(lib, "lendcap.shp", pal.as_ref()).into_iter();
        let lendcap = caps.next();
        let closed_cap = caps.nth(1);
        let spacer = load_first_frame(lib, "lspacer.shp", pal.as_ref());
        let rendcap = load_first_frame(lib, "rendcap.shp", pal.as_ref());
        let bttnbkgd = load_first_frame(lib, "bttnbkgd.shp", pal.as_ref());
        let mut buttons = Vec::with_capacity(BUTTONS.len());
        for &(name, command) in BUTTONS {
            let frames = load_frames(lib, name, pal.as_ref());
            if frames.is_empty() {
                buttons.push(None);
            } else {
                buttons.push(Some(ButtonArt { frames, command }));
            }
        }
        Self {
            lendcap,
            closed_cap,
            spacer,
            rendcap,
            bttnbkgd,
            buttons,
        }
    }

    /// The message plate does not repeat across a wider display. Its two
    /// command-strip end caps close together at the sidebar edge.
    pub(crate) fn draw_message_strip(&self, c: &mut Canvas) {
        if let Some(img) = &self.spacer {
            c.blit(img, BAR_X0, BAR_Y0);
        }
        let mut x = BATTLE_W;
        for img in [&self.rendcap, &self.closed_cap].into_iter().flatten() {
            x -= img.w as i32;
            c.blit(img, x, BAR_Y0);
        }
    }

    fn draw_chrome(&self, c: &mut Canvas) {
        let left_w = self
            .lendcap
            .as_ref()
            .map(|img| img.w as i32)
            .unwrap_or(CAP_W);
        let right_w = self
            .rendcap
            .as_ref()
            .map(|img| img.w as i32)
            .unwrap_or(CAP_W);

        if let Some(img) = &self.lendcap {
            c.blit(img, BAR_X0, BAR_Y0);
        }

        if let Some(tile) = &self.bttnbkgd {
            let span = (BATTLE_W - left_w - right_w).max(0);
            let tw = tile.w as i32;
            let th = tile.h as i32;
            if tw > 0 && th > 0 && span > 0 {
                let full = span / tw;
                let partial = span % tw;
                let mut x = BAR_X0 + left_w;
                for _ in 0..full {
                    c.blit(tile, x, BAR_Y0);
                    x += tw;
                }
                if partial > 0 {
                    blit_src(
                        c,
                        tile,
                        SrcRect {
                            x: 0,
                            y: 0,
                            w: partial,
                            h: th,
                        },
                        x,
                        BAR_Y0,
                    );
                }
            }
        }

        if let Some(img) = &self.rendcap {
            c.blit(img, BATTLE_W - right_w, BAR_Y0);
        }
    }

    #[cfg(test)]
    fn draw(&self, c: &mut Canvas, hover: (i32, i32)) {
        self.draw_commands(c, hover, false);
    }

    pub(crate) fn draw_commands(&self, c: &mut Canvas, held: (i32, i32), planning: bool) {
        self.draw_chrome(c);
        for (rect, art) in self.button_layout() {
            let pressed = if art.command == Command::PlanningMode {
                planning
            } else {
                point_in(held, rect)
            };
            let frame = if pressed && art.frames.len() > 1 {
                1
            } else {
                0
            };
            if let Some(img) = art.frames.get(frame).or_else(|| art.frames.first()) {
                c.blit(img, rect.0, rect.1);
            }
        }
    }

    /// Map a pointer to the command key for the button under `(x, y)`.
    ///
    /// Decorative chrome (caps / tiles / empty strip) returns `None`.
    pub fn hit(&self, x: i32, y: i32) -> Option<Command> {
        if !(BAR_Y0..BAR_Y0 + BAR_H).contains(&y) || !(BAR_X0..BATTLE_W).contains(&x) {
            return None;
        }
        for (rect, art) in self.button_layout() {
            if point_in((x, y), rect) {
                return Some(art.command);
            }
        }
        None
    }

    fn button_layout(&self) -> impl Iterator<Item = ButtonLayoutItem<'_>> {
        let left_w = self
            .lendcap
            .as_ref()
            .map(|img| img.w as i32)
            .unwrap_or(CAP_W);
        let mut x = BAR_X0 + left_w;
        self.buttons.iter().flatten().map(move |art| {
            let img = art.frames.first();
            let w = img.map(|i| i.w as i32).unwrap_or(BTN_W);
            let h = img.map(|i| i.h as i32).unwrap_or(BTN_H);
            let y = BAR_Y0 + ((BAR_H - h).max(0) / 2);
            let item = ((x, y, w, h), art);
            x += w;
            item
        })
    }
}

fn point_in(p: (i32, i32), r: (i32, i32, i32, i32)) -> bool {
    p.0 >= r.0 && p.1 >= r.1 && p.0 < r.0 + r.2 && p.1 < r.1 + r.3
}

fn load_pal(lib: &Library, name: &str) -> Option<Palette> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Palette::parse(&bytes).ok()
}

fn load_frames(lib: &Library, name: &str, pal: Option<&Palette>) -> Vec<Image> {
    let Some(pal) = pal else {
        return Vec::new();
    };
    if !lib.has(name) {
        return Vec::new();
    }
    let Ok(bytes) = lib.read(name) else {
        return Vec::new();
    };
    let Ok(shp) = Shp::parse(&bytes) else {
        return Vec::new();
    };
    let mut frames = Vec::with_capacity(shp.frame_count());
    for i in 0..shp.frame_count() {
        let Ok(fr) = shp.frame(i) else {
            continue;
        };
        frames.push(frame_to_image(&fr, shp.width, shp.height, pal));
    }
    frames
}

fn load_first_frame(lib: &Library, name: &str, pal: Option<&Palette>) -> Option<Image> {
    load_frames(lib, name, pal).into_iter().next()
}

fn frame_to_image(
    fr: &rera21_assets::shp::Frame,
    sheet_w: usize,
    sheet_h: usize,
    pal: &Palette,
) -> Image {
    let w = sheet_w.max(1);
    let h = sheet_h.max(1);
    let mut pixels = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    for row in 0..fr.height {
        let dy = fr.y + row as i32;
        if dy < 0 || dy as usize >= h {
            continue;
        }
        for col in 0..fr.width {
            let dx = fr.x + col as i32;
            if dx < 0 || dx as usize >= w {
                continue;
            }
            let idx = fr.pixels[row * fr.width + col];
            if idx == 0 {
                continue;
            }
            let rgba = pal.rgba(idx, None);
            if rgba[3] == 0 {
                continue;
            }
            let di = (dy as usize * w + dx as usize) * 4;
            pixels[di..di + 4].copy_from_slice(&rgba);
        }
    }
    Image::new(w, h, pixels)
}

struct SrcRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn blit_src(c: &mut Canvas, img: &Image, src: SrcRect, dst_x: i32, dst_y: i32) {
    if img.w == 0 || img.h == 0 || src.w <= 0 || src.h <= 0 {
        return;
    }
    let iw = img.w as i32;
    let ih = img.h as i32;
    let sx0 = src.x.max(0);
    let sy0 = src.y.max(0);
    let sx1 = (src.x + src.w).min(iw);
    let sy1 = (src.y + src.h).min(ih);
    if sx0 >= sx1 || sy0 >= sy1 {
        return;
    }

    let dx0 = dst_x + (sx0 - src.x);
    let dy0 = dst_y + (sy0 - src.y);
    let copy_w = sx1 - sx0;
    let copy_h = sy1 - sy0;

    let cw = c.w as i32;
    let ch = c.h as i32;
    let clip_x0 = dx0.max(0);
    let clip_y0 = dy0.max(0);
    let clip_x1 = (dx0 + copy_w).min(cw);
    let clip_y1 = (dy0 + copy_h).min(ch);
    if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
        return;
    }

    let src_off_x = sx0 + (clip_x0 - dx0);
    let src_off_y = sy0 + (clip_y0 - dy0);

    for row in 0..(clip_y1 - clip_y0) {
        let sy = (src_off_y + row) as usize;
        let dy = (clip_y0 + row) as usize;
        for col in 0..(clip_x1 - clip_x0) {
            let sx = (src_off_x + col) as usize;
            let dx = (clip_x0 + col) as usize;
            let si = (sy * img.w + sx) * 4;
            if img.pixels[si + 3] == 0 {
                continue;
            }
            let di = (dy * c.w + dx) * 4;
            c.pixels[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
        }
    }
}

#[cfg(test)]
mod tests;
