//! Player-local SHP+PAL menu chrome for the 800×600 logical menu canvas.

use crate::canvas::{Canvas, Image};
use crate::library::Library;
use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;

const LOGIC_W: i32 = 800;
const LOGIC_H: i32 = 600;

const BG_W: i32 = 632;
const BG_H: i32 = 568;
const BOTTOM_Y: i32 = 568;

const RAIL_X: i32 = 632;
const RAIL_W: i32 = 168;
const SDTP_H: i32 = 199;

/// Closed-rail warning loop (`sdwrnanm`), not the preview barrier sheet.
const WARN_X: i32 = 670;
const WARN_Y: i32 = 48;
const WARN_W: i32 = 92;
const WARN_H: i32 = 53;

/// Preview hole inside open `sdtp`: (644,40) 146×112.
const PREVIEW_X0: i32 = 644;
const PREVIEW_Y0: i32 = 40;
const PREVIEW_W: i32 = 146;
const PREVIEW_H: i32 = 112;

/// Setup nameplate (`sdmpbtn`) full sheet: (644,157) 156×84.
const PLATE_X: i32 = 644;
const PLATE_Y: i32 = 157;
pub(crate) const PLATE_W: i32 = 156;
pub(crate) const PLATE_H: i32 = 84;

/// `sdwrntmp` transition barrier: full 168×177 framed at rail origin.
const PREVIEW_TMP_W: i32 = 168;
const PREVIEW_TMP_H: i32 = 177;

const BTN_Y0: i32 = 199;
const BTN_ROW_H: i32 = 42;
pub const BTN_ROWS: usize = 9;
const BTN_OVERLAY_X: i32 = 644;
/// Residual footer after 9×42 button rows: 600 − (199 + 378) = 23.
pub(crate) const SDBTM_REMAIN_H: i32 = 23;

const TITLE_SIZE: u32 = 16;
const BTN_TEXT_SIZE: u32 = 15;
const HINT_SIZE: u32 = 15;
use super::YELLOW;
const BLACK: [u8; 4] = [0, 0, 0, 255];

const FRAME_DISABLED: usize = 1;
const FRAME_NORMAL: usize = 2;
const FRAME_HOT: usize = 4;

/// `sdbtnanm` needs indices 0..=16 for occupied/empty slides.
pub const BTN_NAV_FRAME_COUNT: usize = 17;
/// `sdmpbtn` retract uses 1..=6 (needs index 6).
pub const MP_NAV_FRAME_COUNT: usize = 7;
/// `sdwrntmp` open/close uses 0..=5.
pub const PREVIEW_NAV_FRAME_COUNT: usize = 6;

/// `sdwrnanm` advances at the shell UI clock (30 Hz).
const WARN_FRAME_MS: u128 = 1000 / 30;

/// Per-draw navigation overlay for sidebar slide transitions.
#[derive(Clone, Copy, Debug)]
pub struct RailNav {
    /// The page's presentation clock, including fixed-step capture.
    pub elapsed_ms: u128,
    /// Resolve occupied and empty slide frames against the actual page buttons.
    pub(super) slide: Option<super::Slide>,
    /// Draw button labels (hidden while leaving / until expand finishes).
    pub show_labels: bool,
    /// Draw the page title on the rail top.
    pub show_title: bool,
    /// Use a contrasting label on the bright multiplayer highlight sheet.
    pub(super) lan_room: bool,
    /// Forced `sdmpbtn` frame for the setup nameplate; `None` keeps idle frame 0.
    pub mp_frame: Option<usize>,
    /// When set, blit this `sdwrntmp` frame and suppress the normal preview hole fill cue.
    pub preview_anim_frame: Option<usize>,
    /// `sdtp.shp` frame: closed=0, open=1.
    pub sdtp_open: bool,
}

impl Default for RailNav {
    fn default() -> Self {
        Self {
            elapsed_ms: 0,
            slide: None,
            show_labels: true,
            show_title: true,
            lan_room: false,
            mp_frame: None,
            preview_anim_frame: None,
            sdtp_open: false,
        }
    }
}

/// Decoded menu skin sheets cached from the player Library.
pub struct Skin {
    mnscrnl: Option<Image>,
    setup_bg: Option<Image>,
    maps_bg: Option<Image>,
    lwscrnl: Option<Image>,
    sdtp: Vec<Image>,
    sdwrntmp: Vec<Image>,
    sdwrnanm: Vec<Image>,
    sdmpbtn: Vec<Image>,
    sdbtnbkgd: Option<Image>,
    sdbtnanm: Vec<Image>,
    sdbtm: Option<Image>,
}

impl Skin {
    /// Decode and cache the shell SHP/PAL sheets needed by the native menu.
    pub fn new(lib: &Library) -> Self {
        Self::with_backdrop(lib, None)
    }

    /// Replace the menu backdrop with another sheet and its palette.
    pub(super) fn with_backdrop(lib: &Library, results: Option<(&str, &str)>) -> Self {
        let shell = load_pal(lib, "shell.pal");
        let shell2 = load_pal(lib, "shell2.pal");
        let btn_pal = load_pal(lib, "sdbtnanm.pal");
        let panel = |stem: &str| {
            let pal = load_pal(lib, &format!("{stem}.pal"))?;
            load_frame(lib, &format!("{stem}.shp"), Some(&pal), 0)
        };

        Self {
            mnscrnl: if let Some((sheet, pal)) = results {
                load_frame(lib, sheet, load_pal(lib, pal).as_ref(), 0)
            } else {
                load_frame(lib, "mnscrnl.shp", shell.as_ref(), 0)
            },
            setup_bg: results
                .is_none()
                .then(|| panel("mnscrnlcoopgamesetup"))
                .flatten(),
            maps_bg: results
                .is_none()
                .then(|| panel("mnscrnlcustomizebattle"))
                .flatten(),
            lwscrnl: load_frame(lib, "lwscrnl.shp", shell.as_ref(), 0),
            sdtp: load_frames(lib, "sdtp.shp", shell.as_ref()),
            sdwrntmp: load_frames(lib, "sdwrntmp.shp", shell.as_ref()),
            sdwrnanm: load_frames(lib, "sdwrnanm.shp", shell2.as_ref()),
            sdmpbtn: load_frames(lib, "sdmpbtn.shp", shell.as_ref()),
            sdbtnbkgd: load_frame(lib, "sdbtnbkgd.shp", shell2.as_ref(), 0),
            sdbtnanm: load_frames(lib, "sdbtnanm.shp", btn_pal.as_ref()),
            sdbtm: load_frame(lib, "sdbtm.shp", shell.as_ref(), 0),
        }
    }

    /// True when `sdbtnanm` has the retract/expand sheet (frames 0..=16).
    pub fn can_nav_anim(&self) -> bool {
        self.sdbtnanm.len() >= BTN_NAV_FRAME_COUNT
    }

    /// True when `sdmpbtn` can play 1..=6 retract / reverse expand.
    pub fn can_mp_anim(&self) -> bool {
        self.sdmpbtn.len() >= MP_NAV_FRAME_COUNT
    }

    /// True when `sdwrntmp` can play preview open 5→0 / close 0→5.
    pub fn can_preview_anim(&self) -> bool {
        self.sdwrntmp.len() >= PREVIEW_NAV_FRAME_COUNT
    }

    /// Draw the page backdrop (left panel + bottom strip) for `page`.
    pub fn base(&mut self, c: &mut Canvas, page: &str) {
        let bg = if page == "setup" {
            self.setup_bg.as_ref().or(self.mnscrnl.as_ref())
        } else if page == "maps" {
            self.maps_bg.as_ref().or(self.mnscrnl.as_ref())
        } else {
            self.mnscrnl.as_ref()
        };
        if let Some(img) = bg {
            blit_abs(
                c,
                img,
                SrcRect {
                    x: 0,
                    y: 0,
                    w: BG_W,
                    h: BG_H,
                },
                0,
                0,
            );
        }
        if let Some(img) = self.lwscrnl.as_ref() {
            blit_abs(
                c,
                img,
                SrcRect {
                    x: 0,
                    y: 0,
                    w: img.w as i32,
                    h: img.h as i32,
                },
                0,
                BOTTOM_Y,
            );
        }
    }

    /// Draw the right rail: top chrome, rows, bottom crop, title, and hint.
    #[allow(clippy::too_many_arguments)]
    pub fn rail(
        &mut self,
        c: &mut Canvas,
        page: &str,
        title: &str,
        rows: &[(usize, &str, bool)],
        hover: (i32, i32),
        pressed: bool,
        hint: &str,
        nav: RailNav,
    ) {
        let preview_pages = page == "setup" || page == "maps";
        let warn_pages = matches!(
            page,
            "main"
                | "single"
                | "gallery"
                | "multiplayer"
                | "lan"
                | "results"
                | "options"
                | "display"
                | "load"
                | "campaign"
        );
        let preview_hole = preview_pages
            && (nav.preview_anim_frame.is_none() || nav.slide.is_some_and(|s| !s.leaving));

        let sdtp_frame = if nav.sdtp_open { 1usize } else { 0usize };
        if let Some(img) = self.sdtp.get(sdtp_frame).or_else(|| self.sdtp.first()) {
            blit_abs(
                c,
                img,
                SrcRect {
                    x: 0,
                    y: 0,
                    w: RAIL_W,
                    h: SDTP_H,
                },
                RAIL_X,
                0,
            );
        }

        // Transition only: full `sdwrntmp` barrier at rail origin (not the 92×53 warn crop).
        if let Some(frame) = nav.preview_anim_frame
            && let Some(img) = self.sdwrntmp.get(frame)
        {
            blit_abs(
                c,
                img,
                SrcRect {
                    x: 0,
                    y: 0,
                    w: PREVIEW_TMP_W.min(img.w as i32),
                    h: PREVIEW_TMP_H.min(img.h as i32),
                },
                RAIL_X,
                0,
            );
        }

        if preview_hole {
            // The thumbnail is aspect-fitted. Mask the shutter behind its letterbox.
            fill_rect(c, PREVIEW_X0, PREVIEW_Y0, PREVIEW_W, PREVIEW_H, BLACK);
        }

        if warn_pages && nav.preview_anim_frame.is_none() && !self.sdwrnanm.is_empty() {
            let n = self.sdwrnanm.len();
            let idx = ((nav.elapsed_ms / WARN_FRAME_MS) as usize) % n;
            if let Some(img) = self.sdwrnanm.get(idx) {
                blit_abs(
                    c,
                    img,
                    SrcRect {
                        x: 0,
                        y: 0,
                        w: WARN_W.min(img.w as i32),
                        h: WARN_H.min(img.h as i32),
                    },
                    WARN_X,
                    WARN_Y,
                );
            }
        }

        let mut occupied = [false; BTN_ROWS];
        let mut labels: [&str; BTN_ROWS] = [""; BTN_ROWS];
        let mut enabled = [false; BTN_ROWS];
        for &(row, text, on) in rows {
            if row >= BTN_ROWS {
                continue;
            }
            occupied[row] = true;
            labels[row] = text;
            enabled[row] = on;
        }

        let hot_row = hit_row(hover);

        for row in 0..BTN_ROWS {
            let y = BTN_Y0 + (row as i32) * BTN_ROW_H;
            if let Some(img) = self.sdbtnbkgd.as_ref() {
                // Empty rows (and underlays) tile the real sdbtnbkgd sheet.
                blit_tiled(c, img, RAIL_X, y, RAIL_W, BTN_ROW_H);
            }
            let forced = nav
                .slide
                .map(|s| super::slot_frame(s.ticks, row as u32, s.leaving, occupied[row]));
            if forced.is_none() && !occupied[row] {
                continue;
            }
            // Idle: frame 1 disabled, 2 normal, 4 pressed/highlight.
            // Nav: explicit sheet indices (occupied 5→10 / 10→5, empty 11→16 / 16→11).
            let hovered = hot_row == Some(row);
            let frame = forced.unwrap_or_else(|| button_frame(enabled[row], hovered, pressed));
            if let Some(img) = self.sdbtnanm.get(frame).or_else(|| self.sdbtnanm.first()) {
                blit_abs(
                    c,
                    img,
                    SrcRect {
                        x: 0,
                        y: 0,
                        w: img.w as i32,
                        h: BTN_ROW_H.min(img.h as i32),
                    },
                    BTN_OVERLAY_X,
                    y,
                );
            }
            if nav.show_labels && occupied[row] {
                let menu_highlight = nav.lan_room
                    || matches!(page, "main" | "single" | "gallery" | "multiplayer" | "lan");
                let ink = if menu_highlight && frame == FRAME_HOT && self.sdbtnanm.len() > FRAME_HOT
                {
                    [59, 12, 0, 255]
                } else if menu_highlight && !enabled[row] {
                    super::dialogs::TRACK
                } else {
                    YELLOW
                };
                super::font::label(
                    c,
                    labels[row],
                    RAIL_X,
                    y + (BTN_ROW_H - BTN_TEXT_SIZE as i32) / 2,
                    RAIL_W,
                    BTN_TEXT_SIZE,
                    true,
                    ink,
                );
            }
        }

        // Nameplate after row underlays so empty slots cannot cover sdmpbtn.
        if page == "setup" {
            fill_rect(c, PLATE_X, PLATE_Y, PLATE_W, PLATE_H, BLACK);
            let mp_idx = nav.mp_frame.unwrap_or(0);
            if let Some(img) = self.sdmpbtn.get(mp_idx).or_else(|| self.sdmpbtn.first()) {
                blit_abs(
                    c,
                    img,
                    SrcRect {
                        x: 0,
                        y: 0,
                        w: PLATE_W.min(img.w as i32),
                        h: PLATE_H.min(img.h as i32),
                    },
                    PLATE_X,
                    PLATE_Y,
                );
            }
        }

        let buttons_bottom = BTN_Y0 + (BTN_ROWS as i32) * BTN_ROW_H;
        if buttons_bottom < LOGIC_H {
            let remain = (LOGIC_H - buttons_bottom).min(SDBTM_REMAIN_H);
            if let Some(img) = self.sdbtm.as_ref() {
                blit_abs(
                    c,
                    img,
                    SrcRect {
                        x: 0,
                        y: 0,
                        w: RAIL_W.min(img.w as i32),
                        h: remain.min(img.h as i32),
                    },
                    RAIL_X,
                    buttons_bottom,
                );
            }
        }

        if nav.show_title {
            let title_y = if nav.sdtp_open { 8 } else { 12 };
            super::font::label(c, title, RAIL_X, title_y, RAIL_W, TITLE_SIZE, true, YELLOW);
        }

        if nav.show_labels && !hint.is_empty() {
            super::font::label(
                c,
                hint,
                8,
                BOTTOM_Y + 6,
                BG_W - 16,
                HINT_SIZE,
                false,
                YELLOW,
            );
        }
    }

    /// Center the build identifier over the existing bottom cap.
    pub(super) fn build_label(c: &mut Canvas) {
        let size = 14;
        let width = super::font::line_width(crate::BUILD_LABEL, size).min(RAIL_W);
        super::font::label(
            c,
            crate::BUILD_LABEL,
            RAIL_X + (RAIL_W - width) / 2,
            LOGIC_H - (SDBTM_REMAIN_H + size as i32) / 2,
            width,
            size,
            false,
            YELLOW,
        );
    }

    /// Scale `img` into the upper-right preview box (setup/maps).
    /// Fits the available box (up or down) while keeping aspect ratio and centering;
    /// the fit box is hard-capped above the setup nameplate so thumbs never cover it.
    pub fn preview(&self, c: &mut Canvas, img: &Image) {
        if img.w == 0 || img.h == 0 {
            return;
        }
        let box_w = PREVIEW_W;
        let box_h = PREVIEW_H.min(PLATE_Y - PREVIEW_Y0);
        if box_w <= 0 || box_h <= 0 {
            return;
        }

        let iw = img.w as i32;
        let ih = img.h as i32;
        // Choose the more constrained axis so the whole image stays visible (no crop).
        let (dw, dh) = if iw.saturating_mul(box_h) <= ih.saturating_mul(box_w) {
            let dh = box_h;
            let dw = iw.saturating_mul(box_h) / ih.max(1);
            (dw.max(1), dh)
        } else {
            let dw = box_w;
            let dh = ih.saturating_mul(box_w) / iw.max(1);
            (dw, dh.max(1))
        };

        let ox = PREVIEW_X0 + (box_w - dw) / 2;
        let oy = PREVIEW_Y0 + (box_h - dh) / 2;
        blit_scaled(c, img, ox, oy, dw, dh);
    }
}

fn hit_row(hover: (i32, i32)) -> Option<usize> {
    let (hx, hy) = hover;
    if !(RAIL_X..LOGIC_W).contains(&hx) {
        return None;
    }
    if hy < BTN_Y0 {
        return None;
    }
    let row = ((hy - BTN_Y0) / BTN_ROW_H) as usize;
    if row >= BTN_ROWS { None } else { Some(row) }
}

fn button_frame(enabled: bool, hovered: bool, pressed: bool) -> usize {
    if !enabled {
        FRAME_DISABLED
    } else if hovered {
        // Pressed and hover share the highlight sheet frame.
        let _ = pressed;
        FRAME_HOT
    } else {
        FRAME_NORMAL
    }
}

pub(super) fn load_pal(lib: &Library, name: &str) -> Option<Palette> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Palette::parse(&bytes).ok()
}

pub(super) fn load_frames(lib: &Library, shp_name: &str, pal: Option<&Palette>) -> Vec<Image> {
    let Some(pal) = pal else {
        return Vec::new();
    };
    if !lib.has(shp_name) {
        return Vec::new();
    }
    let Ok(bytes) = lib.read(shp_name) else {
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

fn load_frame(lib: &Library, shp_name: &str, pal: Option<&Palette>, index: usize) -> Option<Image> {
    let frames = load_frames(lib, shp_name, pal);
    frames.into_iter().nth(index)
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

/// Repeat `img` across a destination rectangle (empty button-row underlay).
fn blit_tiled(c: &mut Canvas, img: &Image, dst_x: i32, dst_y: i32, dst_w: i32, dst_h: i32) {
    if img.w == 0 || img.h == 0 || dst_w <= 0 || dst_h <= 0 {
        return;
    }
    let tw = img.w as i32;
    let th = img.h as i32;
    let mut ty = dst_y;
    while ty < dst_y + dst_h {
        let slice_h = th.min(dst_y + dst_h - ty);
        let mut tx = dst_x;
        while tx < dst_x + dst_w {
            let slice_w = tw.min(dst_x + dst_w - tx);
            blit_abs(
                c,
                img,
                SrcRect {
                    x: 0,
                    y: 0,
                    w: slice_w,
                    h: slice_h,
                },
                tx,
                ty,
            );
            tx += tw;
        }
        ty += th;
    }
}

struct SrcRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// Absolute source crop → destination blit; skips transparent source pixels and
/// clips hard against the canvas bounds.
fn blit_abs(c: &mut Canvas, img: &Image, src: SrcRect, dst_x: i32, dst_y: i32) {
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

fn blit_scaled(c: &mut Canvas, img: &Image, dst_x: i32, dst_y: i32, dst_w: i32, dst_h: i32) {
    if dst_w <= 0 || dst_h <= 0 || img.w == 0 || img.h == 0 {
        return;
    }
    let cw = c.w as i32;
    let ch = c.h as i32;
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + dst_w).min(cw);
    let y1 = (dst_y + dst_h).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for dy in y0..y1 {
        let sy = ((dy - dst_y) as usize).saturating_mul(img.h) / dst_h as usize;
        let sy = sy.min(img.h - 1);
        for dx in x0..x1 {
            let sx = ((dx - dst_x) as usize).saturating_mul(img.w) / dst_w as usize;
            let sx = sx.min(img.w - 1);
            let si = (sy * img.w + sx) * 4;
            if img.pixels[si + 3] == 0 {
                continue;
            }
            let di = (dy as usize * c.w + dx as usize) * 4;
            c.pixels[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
        }
    }
}

fn fill_rect(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
    if w <= 0 || h <= 0 {
        return;
    }
    let cw = c.w as i32;
    let ch = c.h as i32;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = x.saturating_add(w).min(cw);
    let y1 = y.saturating_add(h).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for py in y0..y1 {
        let row = py as usize * c.w * 4;
        for px in x0..x1 {
            let i = row + px as usize * 4;
            c.pixels[i..i + 4].copy_from_slice(&color);
        }
    }
}

#[cfg(test)]
mod tests;
