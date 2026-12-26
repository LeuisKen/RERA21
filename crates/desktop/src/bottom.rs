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
mod tests {
    use super::*;
    use rera21_assets::mix;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn td_mix(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_u16(&mut bytes, files.len() as u16);
        let data_size: u32 = files.iter().map(|(_, p)| p.len() as u32).sum();
        push_u32(&mut bytes, data_size);
        let mut rel = 0u32;
        for (name, payload) in files {
            push_u32(&mut bytes, mix::hash_filename(name));
            push_u32(&mut bytes, rel);
            push_u32(&mut bytes, payload.len() as u32);
            rel = rel.saturating_add(payload.len() as u32);
        }
        for (_, payload) in files {
            bytes.extend_from_slice(payload);
        }
        bytes
    }

    fn write_bytes(path: &std::path::Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut f = File::create(path).unwrap();
        f.write_all(bytes).unwrap();
    }

    fn raw_shp(w: i16, h: i16, frames: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
        let header_end = 8 + frames.len() * 24;
        let mut payloads = Vec::new();
        for pixels in frames {
            let offset = (header_end + payloads.len()) as i32;
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&w.to_le_bytes());
            bytes.extend_from_slice(&h.to_le_bytes());
            bytes.push(1);
            bytes.extend_from_slice(&[0, 0, 0]);
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&offset.to_le_bytes());
            payloads.extend_from_slice(pixels);
        }
        bytes.extend_from_slice(&payloads);
        bytes
    }

    fn solid_pal() -> Vec<u8> {
        let mut pal = vec![0u8; 768];
        // index 1 = yellow (6-bit)
        pal[3] = 63;
        pal[4] = 56;
        pal[5] = 20;
        // index 2 = cyan for hover frame
        pal[6] = 0;
        pal[7] = 63;
        pal[8] = 63;
        pal
    }

    fn temp_root(label: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "rera21-bottom-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open_ra2(root: &std::path::Path) -> Library {
        let nested = td_mix(&[("c.ini", b"1")]);
        write_bytes(
            &root.join("language.mix"),
            &td_mix(&[("cache.mix", nested.as_slice())]),
        );
        write_bytes(
            &root.join("ra2.mix"),
            &td_mix(&[
                ("cache.mix", nested.as_slice()),
                ("load.mix", nested.as_slice()),
                ("local.mix", nested.as_slice()),
                ("neutral.mix", nested.as_slice()),
                ("conquer.mix", nested.as_slice()),
                ("generic.mix", nested.as_slice()),
                ("isogen.mix", nested.as_slice()),
                ("cameo.mix", nested.as_slice()),
            ]),
        );
        write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
        Library::open(std::slice::from_ref(&root.to_path_buf()), "ra2").expect("open")
    }

    fn sample(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
        let i = (y as usize * c.w + x as usize) * 4;
        [
            c.pixels[i],
            c.pixels[i + 1],
            c.pixels[i + 2],
            c.pixels[i + 3],
        ]
    }

    #[test]
    fn missing_assets_draw_nothing_and_hit_none() {
        let root = temp_root("empty");
        let lib = open_ra2(&root);
        let bar = Bar::new(&lib);
        let mut c = Canvas::new();
        let clear = [9, 18, 27, 255];
        c.clear(clear);
        let before = c.pixels.clone();
        bar.draw(&mut c, (40, 940));
        assert_eq!(
            c.pixels, before,
            "must not invent chrome when SHPs are absent"
        );
        assert!(bar.hit(40, 940).is_none());
        assert!(bar.hit(0, 928).is_none());
        assert!(bar.hit(100, 100).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn message_strip_uses_closed_caps_and_does_not_tile_the_command_background() {
        let root = temp_root("dialog");
        write_bytes(&root.join("sidebar.pal"), &solid_pal());
        let open = [1; 4];
        let closed = [2; 4];
        write_bytes(
            &root.join("lendcap.shp"),
            &raw_shp(2, 2, &[&open, &open, &closed]),
        );
        write_bytes(&root.join("rendcap.shp"), &raw_shp(2, 2, &[&open]));
        write_bytes(&root.join("lspacer.shp"), &raw_shp(2, 2, &[&open]));
        write_bytes(&root.join("bttnbkgd.shp"), &raw_shp(2, 2, &[&closed]));
        let bar = Bar::new(&open_ra2(&root));
        let mut canvas = Canvas::new();
        canvas.clear([0, 0, 0, 255]);
        bar.draw_message_strip(&mut canvas);
        assert_eq!(sample(&canvas, 0, BAR_Y0), [252, 224, 80, 255]);
        assert_eq!(sample(&canvas, 2, BAR_Y0), [0, 0, 0, 255]);
        assert_eq!(sample(&canvas, BATTLE_W - 4, BAR_Y0), [0, 252, 252, 255]);
        assert_eq!(sample(&canvas, BATTLE_W - 2, BAR_Y0), [252, 224, 80, 255]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn draws_real_chrome_and_maps_hits_to_keys() {
        let root = temp_root("full");
        write_bytes(&root.join("sidebar.pal"), &solid_pal());

        const CAP_H: i16 = 32;
        const TILE_W: i16 = 52;
        const TILE_H: i16 = 32;
        let cap_px = vec![1u8; (CAP_W as usize) * (CAP_H as usize)];
        let tile_px = vec![1u8; (TILE_W as usize) * (TILE_H as usize)];
        let btn0 = vec![1u8; (BTN_W * BTN_H) as usize];
        let btn1 = vec![2u8; (BTN_W * BTN_H) as usize];

        write_bytes(
            &root.join("lendcap.shp"),
            &raw_shp(CAP_W as i16, CAP_H, &[&cap_px]),
        );
        write_bytes(
            &root.join("rendcap.shp"),
            &raw_shp(CAP_W as i16, CAP_H, &[&cap_px]),
        );
        write_bytes(
            &root.join("bttnbkgd.shp"),
            &raw_shp(TILE_W, TILE_H, &[&tile_px]),
        );
        for (name, _) in BUTTONS {
            write_bytes(
                &root.join(name),
                &raw_shp(BTN_W as i16, BTN_H as i16, &[&btn0, &btn1]),
            );
        }

        let lib = open_ra2(&root);
        let bar = Bar::new(&lib);
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        bar.draw(&mut c, (-1, -1));

        // Left end cap and first button must paint opaque palette colors.
        assert_ne!(sample(&c, 1, BAR_Y0 + 1), [0, 0, 0, 255]);
        assert_ne!(sample(&c, CAP_W + 1, BAR_Y0 + 1), [0, 0, 0, 255]);
        assert_ne!(sample(&c, BATTLE_W - 2, BAR_Y0 + 1), [0, 0, 0, 255]);

        let expected = [
            Command::Team(Team::Select, 1),
            Command::Team(Team::Select, 2),
            Command::TypeSelect,
            Command::DeployObject,
            Command::GuardObject,
            Command::PlanningMode,
        ];
        for (i, key) in expected.iter().enumerate() {
            let x = CAP_W + (i as i32) * BTN_W + BTN_W / 2;
            let y = BAR_Y0 + BTN_H / 2;
            assert_eq!(bar.hit(x, y), Some(*key), "slot {i}");
        }

        // Decorative strip / outside battle width: no command.
        assert!(bar.hit(CAP_W / 2, BAR_Y0 + 1).is_none());
        assert!(bar.hit(BATTLE_W - CAP_W / 2, BAR_Y0 + 1).is_none());
        assert!(bar.hit(CAP_W + 6 * BTN_W + 10, BAR_Y0 + 1).is_none());
        assert!(bar.hit(40, 10).is_none());

        // Press swaps to the second frame (cyan vs yellow).
        let idle = sample(&c, CAP_W + 1, BAR_Y0 + 1);
        let mut hovered = Canvas::new();
        hovered.clear([0, 0, 0, 255]);
        bar.draw(&mut hovered, (CAP_W + 1, BAR_Y0 + 1));
        let hot = sample(&hovered, CAP_W + 1, BAR_Y0 + 1);
        assert_ne!(
            idle, hot,
            "hover must use the second SHP frame when present"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_missing_button_without_shifting_fake_hits() {
        let root = temp_root("partial");
        write_bytes(&root.join("sidebar.pal"), &solid_pal());
        const CAP_H: i16 = 32;
        let cap_px = vec![1u8; (CAP_W as usize) * (CAP_H as usize)];
        let btn0 = vec![1u8; (BTN_W * BTN_H) as usize];
        write_bytes(
            &root.join("lendcap.shp"),
            &raw_shp(CAP_W as i16, CAP_H, &[&cap_px]),
        );
        // Only first and third icons present; others stay absent.
        write_bytes(
            &root.join("button00.shp"),
            &raw_shp(BTN_W as i16, BTN_H as i16, &[&btn0]),
        );
        write_bytes(
            &root.join("button03.shp"),
            &raw_shp(BTN_W as i16, BTN_H as i16, &[&btn0]),
        );

        let lib = open_ra2(&root);
        let bar = Bar::new(&lib);
        // Packed layout: Digit1 then KeyT (missing slots do not invent placeholders).
        assert_eq!(
            bar.hit(CAP_W + BTN_W / 2, BAR_Y0 + 1),
            Some(Command::Team(Team::Select, 1))
        );
        assert_eq!(
            bar.hit(CAP_W + BTN_W + BTN_W / 2, BAR_Y0 + 1),
            Some(Command::TypeSelect)
        );
        assert!(bar.hit(CAP_W + 2 * BTN_W + BTN_W / 2, BAR_Y0 + 1).is_none());

        let mut c = Canvas::new();
        let clear = [3, 4, 5, 255];
        c.clear(clear);
        bar.draw(&mut c, (-1, -1));
        // No rendcap / tile / remaining buttons → those pixels stay cleared.
        assert_eq!(sample(&c, BATTLE_W - 2, BAR_Y0 + 1), clear);
        let _ = fs::remove_dir_all(&root);
    }
}
