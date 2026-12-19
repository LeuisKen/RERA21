//! Selection brackets and health pips from `palette.pal` + `pips.shp` / `pipbrd.shp`.

use rera21_assets::ini::Ini;
use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;

use crate::canvas::{Canvas, Image};
use crate::library::Library;

const WHITE: [u8; 4] = [255, 255, 255, 255];
const PAD: i32 = 1;
const DEFAULT_YELLOW: f64 = 0.5;
const DEFAULT_RED: f64 = 0.25;

/// Cached pip / border art. [`Default`] is empty and draws nothing but brackets.
#[derive(Clone, Debug)]
pub struct Pips {
    vehicle_brd: Option<Image>,
    resource: Vec<Crop>,
    infantry_brd: Option<Image>,
    unit_green: Option<Crop>,
    unit_yellow: Option<Crop>,
    unit_red: Option<Crop>,
    bld_empty: Option<Crop>,
    bld_green: Option<Crop>,
    bld_yellow: Option<Crop>,
    bld_red: Option<Crop>,
    sheet_w: i32,
    sheet_h: i32,
    yellow: f64,
    red: f64,
}

#[derive(Clone, Debug)]
struct Crop {
    img: Image,
    x: i32,
    y: i32,
}

impl Default for Pips {
    fn default() -> Self {
        Self {
            vehicle_brd: None,
            resource: Vec::new(),
            infantry_brd: None,
            unit_green: None,
            unit_yellow: None,
            unit_red: None,
            bld_empty: None,
            bld_green: None,
            bld_yellow: None,
            bld_red: None,
            sheet_w: 0,
            sheet_h: 0,
            yellow: DEFAULT_YELLOW,
            red: DEFAULT_RED,
        }
    }
}

impl Pips {
    /// Load palette + SHPs and AudioVisual thresholds once. Missing assets soft-fail.
    pub fn load(lib: &Library, profile: &str) -> Self {
        let (yellow, red) = load_conditions(lib, profile);
        let Some(pal) = load_pal(lib, "palette.pal") else {
            return Self {
                yellow,
                red,
                ..Self::default()
            };
        };

        let brd = load_shp_crops(lib, "pipbrd.shp", &pal);
        let vehicle_brd = brd.frames.first().map(|c| c.img.clone());
        let infantry_brd = brd.frames.get(1).map(|c| c.img.clone());

        let pips = load_shp_crops(lib, "pips.shp", &pal);
        let (g, y, r) = unit_pip_indices(&pips);
        let unit_green = pips.frames.get(g).cloned();
        let unit_yellow = pips.frames.get(y).cloned();
        let unit_red = pips.frames.get(r).cloned();

        Self {
            vehicle_brd,
            resource: load_shp_crops(lib,"pips2.shp",&pal).frames,
            infantry_brd,
            unit_green,
            unit_yellow,
            unit_red,
            bld_empty: pips.frames.first().cloned(),
            bld_green: pips.frames.get(1).cloned(),
            bld_yellow: pips.frames.get(2).cloned(),
            bld_red: pips.frames.get(4).cloned(),
            sheet_w: pips.sheet_w,
            sheet_h: pips.sheet_h,
            yellow,
            red,
        }
    }

    pub fn draw_resources(&self,c:&mut Canvas,at:(i32,i32),mine:rera21_match::battle::MinerView) {
        let (Some(empty), Some(brd)) = (self.resource.first(),self.vehicle_brd.as_ref()) else {return;};
        if mine.capacity==0 {return;}
        let filled=|load:u32| load.saturating_mul(5).checked_div(mine.capacity).unwrap_or(0).min(5) as i32;
        let gem=filled(mine.gems);
        let ore=filled(mine.ore);
        let left=at.0-brd.w as i32/2;
        for slot in 0..5 {
            let index=if slot<gem {5} else if slot<gem+ore {2} else {0};
            let pip=self.resource.get(index).unwrap_or(empty);
            c.blit(&pip.img, left + slot*empty.img.w as i32,at.1+3);
        }
    }

    /// Infantry (`kind==0`) or vehicle health strip at footpoint. No yellow corner frame.
    ///
    /// Hover (`selected == false`) draws fill only. Selected blits the real `pipbrd.shp`
    /// frame (transparent / shaded rim) — never a solid white outline over that art.
    pub fn draw_unit(
        &self,
        c: &mut Canvas,
        at: (i32, i32),
        kind: u8,
        health: (i32, i32),
        selected: bool,
    ) {
        let (hp, max_hp) = health;
        if hp <= 0 {
            return;
        }
        let infantry = kind == 0;
        let brd = if infantry {
            self.infantry_brd.as_ref()
        } else {
            self.vehicle_brd.as_ref()
        };
        let Some(brd) = brd else {
            return;
        };
        let bw = brd.w as i32;
        let bh = brd.h as i32;
        if bw <= 0 || bh <= 0 {
            return;
        }
        let cx = at.0.saturating_sub(1);
        let cy = at.1.saturating_sub(30);
        let bx = cx.saturating_sub(bw / 2);
        let by = cy.saturating_sub(bh / 2);

        // Selection level alone shows the pipbrd rim; hover keeps fill without it.
        if selected {
            c.blit(brd, bx, by);
        }

        let pip_w = self
            .unit_green
            .as_ref()
            .or(self.unit_yellow.as_ref())
            .or(self.unit_red.as_ref())
            .map(|p| p.img.w as i32)
            .unwrap_or(0);
        let total = unit_pip_slots(bw, pip_w);
        if total <= 0 {
            return;
        }
        let filled = living_pips(hp, max_hp, total);
        if filled > 0 {
            let ratio = filled as f64 / total as f64;
            let pip = self.unit_pip_for(ratio);
            if let Some(pip) = pip {
                let step = pip.img.w as i32;
                if step <= 0 {
                    return;
                }
                let ix = bx.saturating_add(PAD);
                let iy = by.saturating_add(PAD);
                for i in 0..filled {
                    let x = ix.saturating_add(i.saturating_mul(step));
                    c.blit(&pip.img, x, iy);
                }
            }
        }
    }

    /// Building roof brackets (when selected) and diagonal health pips.
    ///
    /// `shape` = `(foundation_w, foundation_h, art_height_H)`. `at` is first-cell center.
    pub fn draw_building(
        &self,
        c: &mut Canvas,
        at: (i32, i32),
        shape: (i32, i32, i32),
        health: (i32, i32),
        selected: bool,
    ) {
        let (w, h, height) = shape;
        let roof = roof_corners(at, w, h, height);
        if selected && height >= 1 {
            draw_building_brackets(c, roof, height);
        }

        let (hp, max_hp) = health;
        if hp <= 0 || max_hp <= 0 {
            return;
        }
        let slots = building_pip_slots(h);
        if slots <= 0 {
            return;
        }
        let filled = living_pips(hp, max_hp, slots);
        let ratio = (hp as f64 / max_hp as f64).clamp(0.0, 1.0);
        let color = self.building_pip_for(ratio);
        let empty = self.bld_empty.as_ref();
        let start = (roof.0.0.saturating_add(2), roof.0.1.saturating_add(3));
        // Draw empty→filled along the diagonal so nearer black seams stay crisp.
        for i in 0..slots {
            let ox = i.saturating_mul(-4);
            let oy = i.saturating_mul(2);
            let base = (start.0.saturating_add(ox), start.1.saturating_add(oy));
            let sprite = if i < filled { color.or(empty) } else { empty };
            if let Some(sp) = sprite {
                blit_centered_crop(c, sp, base, self.sheet_w, self.sheet_h);
            }
        }
    }

    fn unit_pip_for(&self, ratio: f64) -> Option<&Crop> {
        if ratio > self.yellow {
            self.unit_green.as_ref()
        } else if ratio > self.red {
            self.unit_yellow.as_ref()
        } else {
            self.unit_red.as_ref()
        }
    }

    fn building_pip_for(&self, ratio: f64) -> Option<&Crop> {
        if ratio > self.yellow {
            self.bld_green.as_ref()
        } else if ratio > self.red {
            self.bld_yellow.as_ref()
        } else {
            self.bld_red.as_ref()
        }
    }
}

/// Roof diamond: top, right, bottom, left.
type Roof = ((i32, i32), (i32, i32), (i32, i32), (i32, i32));

fn roof_corners(at: (i32, i32), w: i32, h: i32, height: i32) -> Roof {
    let top = (
        at.0,
        at.1.saturating_sub(15)
            .saturating_sub(15i32.saturating_mul(height)),
    );
    let right = (
        top.0.saturating_add(30i32.saturating_mul(w)),
        top.1.saturating_add(15i32.saturating_mul(w)),
    );
    let left = (
        top.0.saturating_sub(30i32.saturating_mul(h)),
        top.1.saturating_add(15i32.saturating_mul(h)),
    );
    let bottom = (
        top.0
            .saturating_add(30i32.saturating_mul(w))
            .saturating_sub(30i32.saturating_mul(h)),
        top.1
            .saturating_add(15i32.saturating_mul(w))
            .saturating_add(15i32.saturating_mul(h)),
    );
    (top, right, bottom, left)
}

fn draw_building_brackets(c: &mut Canvas, roof: Roof, height: i32) {
    let (top, right, bottom, left) = roof;
    let drop = 15i32.saturating_mul(height) / 4;
    corner_bracket(c, top, right, left, drop);
    corner_bracket(c, right, top, bottom, drop);
    corner_bracket(c, bottom, right, left, drop);
    corner_bracket(c, left, top, bottom, drop);
}

fn corner_bracket(c: &mut Canvas, p: (i32, i32), a: (i32, i32), b: (i32, i32), drop: i32) {
    let da = ((a.0.saturating_sub(p.0)) / 4, (a.1.saturating_sub(p.1)) / 4);
    let db = ((b.0.saturating_sub(p.0)) / 4, (b.1.saturating_sub(p.1)) / 4);
    draw_line(
        c,
        p.0,
        p.1,
        p.0.saturating_add(da.0),
        p.1.saturating_add(da.1),
        WHITE,
    );
    draw_line(
        c,
        p.0,
        p.1,
        p.0.saturating_add(db.0),
        p.1.saturating_add(db.1),
        WHITE,
    );
    if drop > 0 {
        draw_line(c, p.0, p.1, p.0, p.1.saturating_add(drop), WHITE);
    }
}

fn building_pip_slots(foundation_h: i32) -> i32 {
    if foundation_h <= 0 {
        return 0;
    }
    // floor(7.5 * h) via integer math.
    foundation_h.saturating_mul(15) / 2
}

/// Slot count from cropped border / pip body widths (vehicle 36→17, infantry 18→8).
fn unit_pip_slots(border_w: i32, pip_w: i32) -> i32 {
    if pip_w <= 0 || border_w <= 2 * PAD {
        return 0;
    }
    (border_w - 2 * PAD) / pip_w
}

fn living_pips(hp: i32, max_hp: i32, total: i32) -> i32 {
    if hp <= 0 || max_hp <= 0 || total <= 0 {
        return 0;
    }
    let product = (total as i64).saturating_mul(i64::from(hp));
    let filled = (product / i64::from(max_hp)) as i32;
    filled.max(1).min(total)
}

fn blit_centered_crop(c: &mut Canvas, crop: &Crop, base: (i32, i32), sheet_w: i32, sheet_h: i32) {
    let cx = sheet_w / 2;
    let cy = sheet_h / 2;
    let dx = base.0.saturating_add(crop.x).saturating_sub(cx);
    let dy = base.1.saturating_add(crop.y).saturating_sub(cy);
    c.blit(&crop.img, dx, dy);
}

fn draw_line(c: &mut Canvas, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
    // Bresenham; public Canvas API only exposes axis-aligned fills.
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        c.rect(x0, y0, 1, 1, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn unit_pip_indices(pips: &ShpCrops) -> (usize, usize, usize) {
    // Yuri: frame 15 is a tall occupy pip (h≈13) → health colors at 16/17/18.
    // RA2: health colors at 15/16/17.
    let yuri = pips.frames.get(15).map(|f| f.img.h == 13).unwrap_or(false);
    if yuri { (16, 17, 18) } else { (15, 16, 17) }
}

struct ShpCrops {
    sheet_w: i32,
    sheet_h: i32,
    frames: Vec<Crop>,
}

fn load_shp_crops(lib: &Library, name: &str, pal: &Palette) -> ShpCrops {
    if !lib.has(name) {
        return ShpCrops {
            sheet_w: 0,
            sheet_h: 0,
            frames: Vec::new(),
        };
    }
    let Ok(bytes) = lib.read(name) else {
        return ShpCrops {
            sheet_w: 0,
            sheet_h: 0,
            frames: Vec::new(),
        };
    };
    let Ok(shp) = Shp::parse(&bytes) else {
        return ShpCrops {
            sheet_w: 0,
            sheet_h: 0,
            frames: Vec::new(),
        };
    };
    let mut frames = Vec::with_capacity(shp.frame_count());
    for i in 0..shp.frame_count() {
        let Ok(fr) = shp.frame(i) else {
            continue;
        };
        frames.push(frame_to_crop(&fr, pal));
    }
    ShpCrops {
        sheet_w: shp.width as i32,
        sheet_h: shp.height as i32,
        frames,
    }
}

fn frame_to_crop(fr: &rera21_assets::shp::Frame, pal: &Palette) -> Crop {
    let w = fr.width.max(1);
    let h = fr.height.max(1);
    let mut pixels = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    if fr.width > 0 && fr.height > 0 && fr.pixels.len() >= fr.width.saturating_mul(fr.height) {
        for row in 0..fr.height {
            for col in 0..fr.width {
                let idx = fr.pixels[row * fr.width + col];
                if idx == 0 {
                    continue;
                }
                let rgba = pal.rgba(idx, None);
                if rgba[3] == 0 {
                    continue;
                }
                let di = (row * w + col) * 4;
                pixels[di..di + 4].copy_from_slice(&rgba);
            }
        }
    }
    Crop {
        img: Image::new(w, h, pixels),
        x: fr.x,
        y: fr.y,
    }
}

fn load_pal(lib: &Library, name: &str) -> Option<Palette> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Palette::parse(&bytes).ok()
}

fn load_conditions(lib: &Library, profile: &str) -> (f64, f64) {
    let is_ra2 = profile.eq_ignore_ascii_case("ra2");
    let names: &[&str] = if is_ra2 {
        &["rules.ini", "rulesmd.ini"]
    } else {
        &["rulesmd.ini", "rules.ini"]
    };
    let ini = load_ini_chain(lib, names);
    let yellow = parse_ratio(ini.get("AudioVisual", "ConditionYellow"), DEFAULT_YELLOW);
    let red = parse_ratio(ini.get("AudioVisual", "ConditionRed"), DEFAULT_RED);
    (yellow, red)
}

fn load_ini_chain(lib: &Library, names: &[&str]) -> Ini {
    for name in names {
        if !lib.has(name) {
            continue;
        }
        if let Ok(bytes) = lib.read(name) {
            if let Ok(ini) = Ini::parse(&bytes) {
                return ini;
            }
        }
    }
    Ini::default()
}

fn parse_ratio(raw: Option<&str>, fallback: f64) -> f64 {
    let Some(raw) = raw else {
        return fallback;
    };
    let s = raw.trim().trim_end_matches('%').trim();
    let Ok(n) = s.parse::<f64>() else {
        return fallback;
    };
    if !n.is_finite() || n < 0.0 {
        return fallback;
    }
    if n > 1.0 { n / 100.0 } else { n }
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

    fn temp_root(label: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "rera21-pips-{}-{}-{}",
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

    /// SHP with per-frame crop origin/size (compression 1 = raw).
    fn cropped_shp(sheet_w: i16, sheet_h: i16, frames: &[(i16, i16, i16, i16, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&sheet_w.to_le_bytes());
        bytes.extend_from_slice(&sheet_h.to_le_bytes());
        bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
        let header_end = 8 + frames.len() * 24;
        let mut payloads = Vec::new();
        for &(x, y, w, h, pixels) in frames {
            let offset = (header_end + payloads.len()) as i32;
            bytes.extend_from_slice(&x.to_le_bytes());
            bytes.extend_from_slice(&y.to_le_bytes());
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
        // 1 green, 2 yellow, 3 red, 4 border grey, 5 empty dark (6-bit)
        pal[3] = 0;
        pal[4] = 63;
        pal[5] = 0;
        pal[6] = 63;
        pal[7] = 63;
        pal[8] = 0;
        pal[9] = 63;
        pal[10] = 0;
        pal[11] = 0;
        pal[12] = 40;
        pal[13] = 40;
        pal[14] = 40;
        pal[15] = 10;
        pal[16] = 10;
        pal[17] = 10;
        pal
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
    fn default_is_empty_and_hp_zero_skips_unit_draw() {
        let pips = Pips::default();
        let mut c = Canvas::new();
        let clear = [7, 8, 9, 255];
        c.clear(clear);
        let before = c.pixels.clone();
        pips.draw_unit(&mut c, (200, 200), 1, (0, 240), true);
        pips.draw_unit(&mut c, (200, 200), 0, (50, 100), false);
        assert_eq!(c.pixels, before);
    }

    #[test]
    fn living_pips_and_building_slots_geometry() {
        assert_eq!(living_pips(0, 100, 17), 0);
        assert_eq!(living_pips(100, 100, 17), 17);
        assert_eq!(living_pips(1, 100, 17), 1);
        assert_eq!(living_pips(50, 100, 17), 8);
        assert_eq!(living_pips(i32::MAX, 1, 17), 17);
        assert_eq!(living_pips(1, i32::MAX, 17), 1);
        assert_eq!(building_pip_slots(4), 30);
        assert_eq!(building_pip_slots(2), 15);
        assert_eq!(building_pip_slots(0), 0);
        assert_eq!(unit_pip_slots(36, 2), 17);
        assert_eq!(unit_pip_slots(18, 2), 8);
        assert_eq!(unit_pip_slots(36, 0), 0);
        assert_eq!(unit_pip_slots(2, 2), 0);

        let roof = roof_corners((400, 400), 2, 2, 4);
        assert_eq!(roof.0, (400, 325));
        assert_eq!(roof.1, (460, 355));
        assert_eq!(roof.3, (340, 355));
        assert_eq!(roof.2, (400, 385));
    }

    #[test]
    fn building_brackets_draw_white_short_corners() {
        let pips = Pips::default();
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        // Positive HP + no pip art → brackets only (no diagonal sprites).
        pips.draw_building(&mut c, (400, 400), (2, 2, 4), (800, 800), true);
        let top = (400, 325);
        assert_eq!(sample(&c, top.0, top.1), WHITE);
        // 1/4 toward right: (30*2/4, 15*2/4) = (15, 7)
        assert_eq!(sample(&c, top.0 + 15, top.1 + 7), WHITE);
        // vertical drop 15*4/4 = 15
        assert_eq!(sample(&c, top.0, top.1 + 15), WHITE);
        // mid-edge (half way to right) must stay empty — not a closed diamond
        assert_ne!(sample(&c, top.0 + 30, top.1 + 15), WHITE);

        let mut c2 = Canvas::new();
        c2.clear([0, 0, 0, 255]);
        let before = c2.pixels.clone();
        pips.draw_building(&mut c2, (400, 400), (2, 2, 0), (800, 800), true);
        assert_eq!(c2.pixels, before, "H=0 skips brackets");
    }

    #[test]
    fn parse_ratio_accepts_percent_and_fraction() {
        assert!((parse_ratio(Some("50"), 0.5) - 0.5).abs() < 1e-9);
        assert!((parse_ratio(Some("25%"), 0.5) - 0.25).abs() < 1e-9);
        assert!((parse_ratio(Some("0.4"), 0.5) - 0.4).abs() < 1e-9);
        assert!((parse_ratio(None, 0.5) - 0.5).abs() < 1e-9);
        assert!((parse_ratio(Some("nope"), 0.5) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn loads_real_crops_and_paints_unit_and_building_pixels() {
        let root = temp_root("full");
        write_bytes(&root.join("palette.pal"), &solid_pal());
        write_bytes(
            &root.join("rules.ini"),
            b"[AudioVisual]\nConditionYellow=50\nConditionRed=25\n",
        );

        let brd_v: Vec<u8> = vec![4u8; 36 * 4];
        let brd_i: Vec<u8> = vec![4u8; 18 * 4];
        write_bytes(
            &root.join("pipbrd.shp"),
            &cropped_shp(
                36,
                4,
                &[
                    (0, 0, 36, 4, brd_v.as_slice()),
                    (0, 0, 18, 4, brd_i.as_slice()),
                ],
            ),
        );

        // Sheet 16x16. Frames 0..4 building; 15..=17 RA2 unit colors (h!=13).
        let empty: Vec<u8> = vec![5u8; 10 * 7];
        let green: Vec<u8> = vec![1u8; 10 * 7];
        let yellow: Vec<u8> = vec![2u8; 10 * 7];
        let red: Vec<u8> = vec![3u8; 10 * 7];
        let tiny: Vec<u8> = vec![1u8; 2 * 2];
        let occupy: Vec<u8> = vec![1u8; 2 * 2]; // placeholder frames 5..14
        let yel = vec![2u8; 4];
        let rd = vec![3u8; 4];
        let mut frames: Vec<(i16, i16, i16, i16, Vec<u8>)> = vec![
            (3, 5, 10, 7, empty.clone()),
            (3, 5, 10, 7, green.clone()),
            (3, 5, 10, 7, yellow.clone()),
            (3, 5, 10, 7, empty.clone()), // unused 3
            (3, 5, 10, 7, red.clone()),
        ];
        for _ in 5..15 {
            frames.push((0, 0, 2, 2, occupy.clone()));
        }
        // RA2 unit health: 15/16/17 as 2x2 green/yellow/red (h=2 ≠ 13)
        frames.push((0, 0, 2, 2, tiny.clone())); // 15 green
        frames.push((0, 0, 2, 2, yel));
        frames.push((0, 0, 2, 2, rd));

        let refs: Vec<(i16, i16, i16, i16, &[u8])> = frames
            .iter()
            .map(|(x, y, w, h, p)| (*x, *y, *w, *h, p.as_slice()))
            .collect();
        write_bytes(&root.join("pips.shp"), &cropped_shp(16, 16, &refs));

        let lib = open_ra2(&root);
        let pips = Pips::load(&lib, "ra2");
        assert!(pips.vehicle_brd.is_some());
        assert!(pips.infantry_brd.is_some());
        assert!(pips.unit_green.is_some());
        assert_eq!(pips.unit_green.as_ref().unwrap().img.w, 2);
        assert_eq!(pips.bld_green.as_ref().unwrap().img.w, 10);
        assert_eq!(pips.bld_green.as_ref().unwrap().img.h, 7);
        assert!((pips.yellow - 0.5).abs() < 1e-9);
        assert!((pips.red - 0.25).abs() < 1e-9);

        // pipbrd index 4 → 6-bit grey 40 → 160 after *4
        const BRD_GREY: [u8; 4] = [160, 160, 160, 255];

        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        pips.draw_unit(&mut c, (300, 300), 1, (240, 240), true);
        // Border centered at (299, 270): top-left (299-18, 270-2) = (281, 268)
        let bx = 299 - 18;
        let by = 270 - 2;
        assert_ne!(sample(&c, bx + 2, by + 1), [0, 0, 0, 255], "border filled");
        assert_eq!(sample(&c, bx, by), BRD_GREY, "selected keeps pipbrd color");
        assert_ne!(sample(&c, bx, by), WHITE, "no solid white outline over rim");
        // Inner pip green (palette index 1 → 0,252,0)
        assert_eq!(sample(&c, bx + 1, by + 1), [0, 252, 0, 255]);

        // Hover: fill only — no pipbrd rim pixels at the frame corner.
        let mut hover = Canvas::new();
        hover.clear([0, 0, 0, 255]);
        pips.draw_unit(&mut hover, (300, 300), 0, (100, 100), false);
        let ibx = 299 - 9;
        let iby = 270 - 2;
        assert_eq!(
            sample(&hover, ibx, iby),
            [0, 0, 0, 255],
            "hover omits border"
        );
        assert_eq!(sample(&hover, ibx + 1, iby + 1), [0, 252, 0, 255]);
        assert_ne!(
            sample(&c, bx, by),
            sample(&hover, ibx, iby),
            "selected rim vs hover fill-only must differ"
        );

        // Building diagonal green pip near roof+(2,3) with crop offset.
        // Roof top for at.y=500, H=4: 500 - 15 - 60 = 425.
        let mut b = Canvas::new();
        b.clear([0, 0, 0, 255]);
        pips.draw_building(&mut b, (500, 500), (2, 2, 4), (800, 800), false);
        let start = (500 + 2, 425 + 3);
        // blit at start + (3,5) - (8,8) = start + (-5, -3)
        let px = start.0 - 5;
        let py = start.1 - 3;
        assert_eq!(sample(&b, px, py), [0, 252, 0, 255]);

        // Damaged building uses red band (ratio ≤ 0.25)
        let mut dmg = Canvas::new();
        dmg.clear([0, 0, 0, 255]);
        pips.draw_building(&mut dmg, (500, 500), (2, 2, 4), (100, 800), false);
        assert_eq!(sample(&dmg, px, py), [252, 0, 0, 255]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn yuri_frame15_height_13_selects_16_based_colors() {
        let root = temp_root("yuri");
        write_bytes(&root.join("palette.pal"), &solid_pal());
        let mut frames: Vec<(i16, i16, i16, i16, Vec<u8>)> = Vec::new();
        let pad = vec![1u8; 2 * 2];
        for _ in 0..15 {
            frames.push((0, 0, 2, 2, pad.clone()));
        }
        // frame 15: tall occupy pip → Yuri
        frames.push((0, 0, 2, 13, vec![1u8; 2 * 13]));
        let g = vec![1u8; 4];
        let y = vec![2u8; 4];
        let r = vec![3u8; 4];
        frames.push((0, 0, 2, 2, g)); // 16
        frames.push((0, 0, 2, 2, y)); // 17
        frames.push((0, 0, 2, 2, r)); // 18
        let refs: Vec<(i16, i16, i16, i16, &[u8])> = frames
            .iter()
            .map(|(x, y, w, h, p)| (*x, *y, *w, *h, p.as_slice()))
            .collect();
        write_bytes(&root.join("pips.shp"), &cropped_shp(16, 16, &refs));
        let brd = vec![4u8; 36 * 4];
        write_bytes(
            &root.join("pipbrd.shp"),
            &cropped_shp(36, 4, &[(0, 0, 36, 4, brd.as_slice())]),
        );
        let lib = open_ra2(&root);
        let pips = Pips::load(&lib, "ra2");
        assert_eq!(pips.unit_green.as_ref().unwrap().img.h, 2);
        // Ensure index 16 was chosen (not the tall frame 15)
        assert_ne!(pips.unit_green.as_ref().unwrap().img.h, 13);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_assets_do_not_invent_pixels() {
        let root = temp_root("empty");
        let lib = open_ra2(&root);
        let pips = Pips::load(&lib, "ra2");
        let mut c = Canvas::new();
        let clear = [11, 22, 33, 255];
        c.clear(clear);
        let before = c.pixels.clone();
        pips.draw_unit(&mut c, (100, 100), 1, (100, 100), true);
        // Building without art still may draw brackets when selected.
        pips.draw_building(&mut c, (100, 100), (1, 1, 0), (100, 100), false);
        assert_eq!(c.pixels, before);
        let _ = fs::remove_dir_all(&root);
    }
}
