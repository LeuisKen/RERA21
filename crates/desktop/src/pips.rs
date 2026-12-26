//! Selection brackets and health pips from `palette.pal` + `pips.shp` / `pipbrd.shp`.

mod mobile;

use rera21_assets::ini::Ini;
use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;

use crate::canvas::{Canvas, Image};
use crate::library::{Library, ProfileId};

const WHITE: [u8; 4] = [255, 255, 255, 255];
const PAD: i32 = 1;
const DEFAULT_YELLOW: f64 = 0.5;
const DEFAULT_RED: f64 = 0.25;

/// Cached pip / border art. [`Default`] is empty and draws nothing but brackets.
#[derive(Clone, Debug)]
pub struct Pips {
    vehicle_brd: Option<Crop>,
    border_size: (i32, i32),
    offsets: Vec<(String, i32)>,
    mobile: mobile::Mobile,
    resource: Vec<Option<Crop>>,
    building_sheet: Vec<Option<Crop>>,
    wrench: ShpCrops,
    layout: PipLayout,
    elite_flash_ticks: u32,
    infantry_brd: Option<Crop>,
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
            border_size: (0, 0),
            offsets: Vec::new(),
            mobile: mobile::Mobile::default(),
            resource: Vec::new(),
            building_sheet: Vec::new(),
            wrench: ShpCrops::default(),
            layout: PipLayout::for_profile(ProfileId::Ra2),
            elite_flash_ticks: 0,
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
    #[cfg(test)]
    pub(crate) fn test_infantry_strip() -> Self {
        let crop = |w| Crop {
            img: Image::new(w, 1, [0, 255, 0, 255].repeat(w)),
            x: 0,
            y: 0,
        };
        Self {
            infantry_brd: Some(crop(16)),
            unit_green: Some(crop(2)),
            sheet_w: 2,
            sheet_h: 1,
            ..Self::default()
        }
    }

    /// Load palette + SHPs and AudioVisual thresholds once. Missing assets soft-fail.
    pub fn load(lib: &Library, rules: &Ini) -> Self {
        let yellow = parse_ratio(rules.get("AudioVisual", "ConditionYellow"), DEFAULT_YELLOW);
        let red = parse_ratio(rules.get("AudioVisual", "ConditionRed"), DEFAULT_RED);
        let wrench = load_pal(lib, "mousepal.pal")
            .map(|pal| load_shp_crops(lib, "wrench.shp", &pal))
            .unwrap_or_default();
        let Some(pal) = load_pal(lib, "palette.pal") else {
            return Self {
                yellow,
                red,
                wrench,
                ..Self::default()
            };
        };

        let brd = load_shp_crops(lib, "pipbrd.shp", &pal);
        let vehicle_brd = brd.frames.first().cloned().flatten();
        let infantry_brd = brd.frames.get(1).cloned().flatten();

        let pips = load_shp_crops(lib, "pips.shp", &pal);
        let layout = PipLayout::for_profile(lib.profile());
        let [g, y, r] = layout.health;
        let unit_green = pips.frames.get(g).cloned().flatten();
        let unit_yellow = pips.frames.get(y).cloned().flatten();
        let unit_red = pips.frames.get(r).cloned().flatten();

        Self {
            vehicle_brd,
            border_size: (brd.sheet_w, brd.sheet_h),
            offsets: selection_offsets(rules),
            mobile: mobile::Mobile::load(rules),
            resource: load_shp_crops(lib, "pips2.shp", &pal).frames,
            infantry_brd,
            unit_green,
            unit_yellow,
            unit_red,
            bld_empty: pips.frames.first().cloned().flatten(),
            bld_green: pips.frames.get(1).cloned().flatten(),
            bld_yellow: pips.frames.get(2).cloned().flatten(),
            bld_red: pips.frames.get(4).cloned().flatten(),
            building_sheet: pips.frames,
            wrench,
            layout,
            elite_flash_ticks: rules
                .get("AudioVisual", "EliteFlashTimer")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0),
            sheet_w: pips.sheet_w,
            sheet_h: pips.sheet_h,
            yellow,
            red,
        }
    }

    pub(crate) fn highlight(&self, age: Option<u32>) -> u8 {
        let remaining = age.map_or(0, |elapsed| self.elite_flash_ticks.saturating_sub(elapsed));
        if remaining & 2 != 0 { 128 } else { 0 }
    }

    pub(crate) fn draw_rank(&self, c: &mut Canvas, (x, y): (i32, i32), infantry: bool, rank: u8) {
        if matches!(rank, 1 | 2)
            && let Some(Some(frame)) = self
                .building_sheet
                .get(self.layout.ranks[usize::from(rank - 1)])
        {
            let center = if infantry {
                (x + 5, y + 2)
            } else {
                (x + 10, y + 6)
            };
            blit_centered_crop(c, frame, center, self.sheet_w, self.sheet_h);
        }
    }

    pub(crate) fn draw_wrench(&self, c: &mut Canvas, center: (i32, i32), frame: usize) {
        let sheet = &self.wrench;
        if let Some(Some(crop)) = sheet.frames.get(frame) {
            blit_centered_crop(c, crop, center, sheet.sheet_w, sheet.sheet_h);
        }
    }

    pub(crate) fn draw_repair(
        &self,
        c: &mut Canvas,
        (x, y): (i32, i32),
        infantry: bool,
        organic: bool,
        dim: bool,
    ) {
        let slot = if organic {
            Some(self.layout.heal)
        } else {
            self.layout.repair
        };
        if let Some(frame) = slot.and_then(|i| self.building_sheet.get(i)?.as_ref()) {
            let (dx, dy) = if infantry { (15, -25) } else { (23, -22) };
            let left = x + dx + frame.x - self.sheet_w / 2;
            let top = y + dy + frame.y - self.sheet_h / 2;
            if dim {
                c.blit_faded(&frame.img, left, top, [4096u32; 3], 128);
            } else {
                c.blit(&frame.img, left, top);
            }
        }
    }

    pub(crate) fn strip_baseline(&self, foot: i32, kind: u8, type_id: &str) -> i32 {
        let delta = self
            .offsets
            .binary_search_by(|(id, _)| {
                id.bytes()
                    .cmp(type_id.bytes().map(|b| b.to_ascii_uppercase()))
            })
            .map(|i| self.offsets[i].1)
            .unwrap_or(0);
        foot.saturating_sub(if kind == 0 { 25 } else { 26 })
            .saturating_add(delta)
    }

    /// Infantry (`kind==0`) or vehicle health strip at footpoint. No yellow corner frame.
    ///
    /// Hover (`selected == false`) draws fill only. Selected blits the real `pipbrd.shp`
    /// frame (transparent / shaded rim) — never a solid white outline over that art.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_unit(
        &self,
        c: &mut Canvas,
        at: (i32, i32),
        kind: u8,
        type_id: &str,
        health: (i32, i32),
        selected: bool,
        badge: Option<&Image>,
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
        // The two border frames share a canvas but have different cropped widths.
        // Selection height comes from the logical type, independent of its image alias.
        let (border_x, fill_x) = if infantry { (11, -5) } else { (1, -15) };
        let baseline = self.strip_baseline(at.1, kind, type_id);
        if selected {
            let origin = (at.0.saturating_add(border_x), baseline);
            blit_centered_crop(c, brd, origin, self.border_size.0, self.border_size.1);
            if let Some(badge) = badge {
                // Infantry labels sit beside the strip. Wider vehicle bars
                // keep the label below their left edge.
                let left = origin.0 + brd.x - self.border_size.0 / 2;
                let top = origin.1 + brd.y - self.border_size.1 / 2;
                let (x, y) = if infantry {
                    (left - badge.w as i32, top)
                } else {
                    (left, top + brd.img.h as i32)
                };
                c.blit(badge, x, y);
            }
        }

        let pip_w = self
            .unit_green
            .as_ref()
            .or(self.unit_yellow.as_ref())
            .or(self.unit_red.as_ref())
            .map(|p| p.img.w as i32)
            .unwrap_or(0);
        let total = unit_pip_slots(brd.img.w as i32, pip_w);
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
                let ix = at.0.saturating_add(fill_x);
                let iy = baseline.saturating_add(PAD);
                for i in 0..filled {
                    let x = ix.saturating_add(i.saturating_mul(step));
                    blit_centered_crop(c, pip, (x, iy), self.sheet_w, self.sheet_h);
                }
            }
        }
    }

    /// Paint the rear of a selected building's box before its body and doors.
    pub(crate) fn draw_building_rear(
        &self,
        c: &mut Canvas,
        at: (i32, i32),
        (w, h, height): (i32, i32, i32),
    ) {
        if height > 0 {
            draw_building_brackets(c, roof_corners(at, w, h, height), height, Layer::Rear);
        }
    }

    /// Front selection edges and diagonal health pips after the body.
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
            draw_building_brackets(c, roof, height, Layer::Front);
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

    pub(crate) fn health_band(&self, hp: i32, max: i32) -> u8 {
        let ratio = f64::from(hp) / f64::from(max.max(1));
        if ratio > self.yellow {
            2
        } else if ratio > self.red {
            1
        } else {
            0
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

/// The seven wrench poses share a global clock, independent of repair payments.
pub(crate) fn wrench_frame(tick: u32, speed: u32) -> usize {
    let period = (crate::art::normalized_delay(14, speed) / 4).max(2);
    // Snapshots count completed updates. The first update paints phase zero.
    let phase = tick.saturating_sub(1) % period;
    (phase * 6 / (period - 1)) as usize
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

enum Layer {
    Rear,
    Front,
}

/// A projected point and its height above the flat foundation, in pixels.
#[derive(Clone, Copy)]
struct Corner {
    x: i32,
    y: i32,
    rise: i32,
}

impl Corner {
    fn floor(self) -> Self {
        Self {
            x: self.x,
            y: self.y.saturating_add(self.rise),
            rise: 0,
        }
    }

    /// Stroke only the first quarter of an oriented box edge. Horizontal
    /// edges have constant depth relative to the foundation. On a vertical
    /// edge the screen y and rise change in opposite directions.
    fn stroke(self, c: &mut Canvas, other: Self) {
        let quarter = |a: i32, b: i32| a.saturating_add(b.saturating_sub(a).div_euclid(4));
        let end_x = quarter(self.x, other.x);
        let end_y = quarter(self.y, other.y);
        // In the depth convention shared with flat decks, a line uses
        // 14 - rise and the supporting plane uses -2. Equal depth is hidden.
        const LINE_DEPTH: i32 = 14;
        const PLANE_DEPTH: i32 = -2;
        if self.rise == other.rise {
            if LINE_DEPTH - self.rise < PLANE_DEPTH {
                draw_line(c, self.x, self.y, end_x, end_y, WHITE);
            }
            return;
        }
        debug_assert_eq!(self.x, other.x);
        let last_y = self.floor().y.saturating_sub(LINE_DEPTH - PLANE_DEPTH + 1);
        if self.y.min(end_y) <= last_y {
            draw_line(
                c,
                self.x,
                self.y.min(last_y),
                end_x,
                end_y.min(last_y),
                WHITE,
            );
        }
    }

    fn edge(self, c: &mut Canvas, other: Self) {
        self.stroke(c, other);
        other.stroke(c, self);
    }
}

fn draw_building_brackets(c: &mut Canvas, roof: Roof, height: i32, layer: Layer) {
    let rise = 15i32.saturating_mul(height);
    let corner = |(x, y)| Corner { x, y, rise };
    let (back, right, front, left) = (
        corner(roof.0),
        corner(roof.1),
        corner(roof.2),
        corner(roof.3),
    );
    match layer {
        Layer::Rear => {
            back.edge(c, back.floor());
            for side in [left, right] {
                back.edge(c, side);
                back.floor().edge(c, side.floor());
            }
        }
        Layer::Front => {
            // The three edges meeting at the front of the roof are
            // single-ended. Their strokes start at the opposite vertices.
            for side in [left, right] {
                side.floor().edge(c, front.floor());
                side.edge(c, side.floor());
                side.stroke(c, front);
            }
            front.floor().stroke(c, front);
        }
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

/// Both sheets insert a purple passenger before the edition-specific symbols.
#[derive(Clone, Copy, Debug)]
struct PipLayout {
    health: [usize; 3],
    ranks: [usize; 2],
    heal: usize,
    repair: Option<usize>,
    round: usize,
}

impl PipLayout {
    const fn for_profile(profile: ProfileId) -> Self {
        match profile {
            ProfileId::Ra2 => Self {
                health: [15, 16, 17],
                ranks: [13, 14],
                heal: 12,
                repair: None,
                round: 12,
            },
            ProfileId::Yuri => Self {
                health: [16, 17, 18],
                ranks: [14, 15],
                heal: 13,
                repair: Some(20),
                round: 13,
            },
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ShpCrops {
    sheet_w: i32,
    sheet_h: i32,
    frames: Vec<Option<Crop>>,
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
    // Preserve slot numbers even if a single image cannot be decoded.
    let frames = (0..shp.frame_count())
        .map(|i| shp.frame(i).ok().map(|fr| frame_to_crop(&fr, pal)))
        .collect();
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

/// The active scenario already contains profile, expansion and map overrides.
/// Resolve sparse offsets once and keep per-unit drawing free of INI scans.
fn selection_offsets(rules: &Ini) -> Vec<(String, i32)> {
    let mut values: Vec<_> = rules
        .sections()
        .filter_map(|(id, entries)| {
            let (_, raw) = entries
                .iter()
                .rev()
                .find(|(key, _)| key.eq_ignore_ascii_case("PixelSelectionBracketDelta"))?;
            let delta = raw.trim().parse::<i32>().ok()?;
            (delta != 0).then(|| (id.to_ascii_uppercase(), delta))
        })
        .collect();
    values.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    values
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
    use crate::canvas::as_pixels;
    use rera21_assets::mix;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn wrench_uses_global_time_at_normal_and_fast_speeds() {
        assert_eq!(
            (1..=10).map(|t| wrench_frame(t, 4)).collect::<Vec<_>>(),
            [0, 0, 1, 2, 3, 3, 4, 5, 6, 0]
        );
        for speed in [6, 9] {
            assert_eq!(wrench_frame(28, speed), 6);
            assert_eq!(wrench_frame(29, speed), 0);
        }
    }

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
        pips.draw_unit(&mut c, (200, 200), 1, "", (0, 240), true, None);
        pips.draw_unit(&mut c, (200, 200), 0, "", (50, 100), false, None);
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
    fn selected_building_edges_straddle_the_body_and_clip_at_floor_depth() {
        let pips = Pips::default();
        let mut c = Canvas::new();
        let body = [10, 20, 30, 255];
        for shape in [(2, 2, 4), (3, 2, 3), (2, 2, 5)] {
            c.clear([0, 0, 0, 255]);
            let at = (400, 400);
            let (back, right, front, left) = roof_corners(at, shape.0, shape.1, shape.2);
            pips.draw_building_rear(&mut c, at, shape);
            assert_eq!(sample(&c, back.0, back.1 + 5), WHITE);
            // A tall opaque sprite crosses a rear stroke and a side post.
            c.rect(left.0, back.1 + 5, right.0 - left.0 + 1, 44, body);
            pips.draw_building(&mut c, at, shape, (100, 100), true);
            assert_eq!(sample(&c, back.0, back.1 + 5), body);
            assert_eq!(sample(&c, left.0, left.1 + 3), WHITE);
            assert_eq!(sample(&c, right.0, right.1 + 3), WHITE);
            assert_eq!(sample(&c, left.0 + 6, left.1 + 3), WHITE);
            assert_eq!(sample(&c, right.0 - 6, right.1 + 3), WHITE);
            for (x, y) in [(0, 0), (-6, -3), (6, -3), (0, 5)] {
                assert_ne!(sample(&c, front.0 + x, front.1 + y), WHITE);
            }
            for point in [left, right, front] {
                let floor = point.1 + 15 * shape.2;
                assert_ne!(sample(&c, point.0, floor - 16), WHITE);
                assert_eq!(sample(&c, point.0, floor - 17) == WHITE, shape.2 == 5);
            }
        }
    }

    #[test]
    fn building_brackets_draw_white_short_corners() {
        let pips = Pips::default();
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        // Positive HP + no pip art → brackets only (no diagonal sprites).
        pips.draw_building_rear(&mut c, (400, 400), (2, 2, 4));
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
        pips.draw_building_rear(&mut c2, (400, 400), (2, 2, 0));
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
    fn selection_offset_follows_the_type_and_merged_rule_order() {
        let mut rules = Ini::parse(b"[Soldier]\nPixelSelectionBracketDelta=-8\n[Tank]\nPixelSelectionBracketDelta=10\n[Empty]\nPixelSelectionBracketDelta=bad").unwrap();
        rules.merge(
            &Ini::parse(
                b"[soldier]\npixelselectionbracketdelta=9\n[tank]\nPixelSelectionBracketDelta=0",
            )
            .unwrap(),
        );
        assert_eq!(selection_offsets(&rules), vec![("SOLDIER".to_string(), 9)]);
    }

    #[test]
    fn loads_real_crops_and_paints_unit_and_building_pixels() {
        let root = temp_root("full");
        write_bytes(&root.join("palette.pal"), &solid_pal());
        write_bytes(
            &root.join("rules.ini"),
            b"[AudioVisual]\nConditionYellow=50\nConditionRed=25\n[Tall]\nPixelSelectionBracketDelta=-8\n[Short]\nPixelSelectionBracketDelta=9\n",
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
        frames.push((7, 6, 2, 2, tiny.clone())); // 15 green
        frames.push((7, 6, 2, 2, yel));
        frames.push((7, 6, 2, 2, rd));

        let refs: Vec<(i16, i16, i16, i16, &[u8])> = frames
            .iter()
            .map(|(x, y, w, h, p)| (*x, *y, *w, *h, p.as_slice()))
            .collect();
        write_bytes(&root.join("pips.shp"), &cropped_shp(16, 16, &refs));

        let lib = open_ra2(&root);
        let pips = Pips::load(&lib, &Ini::parse(&lib.read("rules.ini").unwrap()).unwrap());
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
        pips.draw_unit(&mut c, (300, 300), 1, "", (240, 240), true, None);
        // On the shared 36x4 border sheet the vehicle anchor is (301, 274).
        let bx = 301 - 18;
        let by = 274 - 2;
        assert_ne!(sample(&c, bx + 2, by + 1), [0, 0, 0, 255], "border filled");
        assert_eq!(sample(&c, bx, by), BRD_GREY, "selected keeps pipbrd color");
        assert_ne!(sample(&c, bx, by), WHITE, "no solid white outline over rim");
        // Inner pip green (palette index 1 → 0,252,0)
        assert_eq!(sample(&c, bx + 1, by + 1), [0, 252, 0, 255]);

        // Hover: fill only — no pipbrd rim pixels at the frame corner.
        let mut hover = Canvas::new();
        hover.clear([0, 0, 0, 255]);
        pips.draw_unit(&mut hover, (300, 300), 0, "", (100, 100), false, None);
        let ibx = 311 - 18;
        let iby = 275 - 2;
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

        // A type override shifts the whole strip, including the fill during hover.
        pips.draw_unit(&mut hover, (100, 100), 0, "tAll", (100, 100), true, None);
        assert_eq!(sample(&hover, 93, 65), BRD_GREY);
        assert_eq!(sample(&hover, 94, 66), [0, 252, 0, 255]);
        pips.draw_unit(&mut hover, (200, 100), 1, "SHORT", (240, 240), false, None);
        assert_eq!(sample(&hover, 183, 81), [0, 0, 0, 255]);
        assert_eq!(sample(&hover, 184, 82), [0, 252, 0, 255]);

        // Group numbers track the same type offsets as the bar.
        let badge = Image::new(10, 13, [32, 96, 221, 255].repeat(10 * 13));
        let blue = [32, 96, 221, 255];
        pips.draw_unit(
            &mut hover,
            (100, 100),
            0,
            "Tall",
            (100, 100),
            true,
            Some(&badge),
        );
        assert_eq!(sample(&hover, 83, 65), blue);
        assert_eq!(sample(&hover, 92, 77), blue);
        assert_eq!(sample(&hover, 93, 65), BRD_GREY);
        pips.draw_unit(
            &mut hover,
            (200, 100),
            1,
            "Short",
            (240, 240),
            false,
            Some(&badge),
        );
        assert_ne!(sample(&hover, 183, 85), blue);
        pips.draw_unit(
            &mut hover,
            (200, 100),
            1,
            "Short",
            (240, 240),
            true,
            Some(&badge),
        );
        assert_eq!(sample(&hover, 183, 84), BRD_GREY);
        assert_eq!(sample(&hover, 183, 85), blue);
        assert_eq!(sample(&hover, 192, 97), blue);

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
    #[ignore = "requires standard archives in RERA21_ASSETS"]
    fn mounted_profile_badges_and_health() {
        let root = std::path::PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        let load = |profile| {
            let lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
            Pips::load(&lib, &Ini::default())
        };
        let classic = load("ra2");
        let expanded = load("yuri");
        for pips in [&classic, &expanded] {
            assert!(pips.wrench.frames.len() >= 7);
            assert!(pips.wrench.frames[..7].iter().all(Option::is_some));
        }
        let symbols = |p: &Pips| {
            let sheet = &p.building_sheet;
            let pl = p.layout;
            let image = |s: &Option<Crop>| {
                let img = &s.as_ref().unwrap().img;
                assert!(as_pixels(&img.pixels).iter().any(|p| p[3] != 0));
                (img.w, img.h, img.pixels.clone())
            };
            [
                image(&sheet[pl.ranks[0]]),
                image(&sheet[pl.ranks[1]]),
                image(&sheet[pl.heal]),
                image(&p.resource[pl.round]),
                image(&p.unit_green),
                image(&p.unit_yellow),
                image(&p.unit_red),
            ]
        };
        let a = symbols(&classic);
        assert_eq!(a, symbols(&expanded));
        assert_ne!(a[0], a[1]);
        assert_ne!(a[4], a[6]);
        assert!(classic.layout.repair.is_none());
        assert!(expanded.building_sheet[expanded.layout.repair.unwrap()].is_some());
    }

    #[test]
    fn profile_uses_fixed_slots_even_with_resized_or_broken_art() {
        let root = temp_root("yuri");
        write_bytes(&root.join("palette.pal"), &solid_pal());
        let mut frames: Vec<(i16, i16, i16, i16, Vec<u8>)> = Vec::new();
        let pad = vec![1u8; 2 * 2];
        for _ in 0..15 {
            frames.push((0, 0, 2, 2, pad.clone()));
        }
        // Custom elite symbol, deliberately not the stock dimensions.
        frames.push((0, 0, 2, 10, vec![1u8; 2 * 10]));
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
        let mut sheet = cropped_shp(16, 16, &refs);
        sheet[8 + 10 * 24 + 8] = 99; // unsupported compression in a passenger slot
        write_bytes(&root.join("pips.shp"), &sheet);
        let classic = Pips::load(&open_ra2(&root), &Ini::default());
        assert_eq!(classic.unit_green.as_ref().unwrap().img.h, 10);
        for name in ["langmd.mix", "ra2md.mix", "multimd.mix"] {
            write_bytes(&root.join(name), &td_mix(&[("m.ini", b"1")]));
        }
        let lib = Library::open(std::slice::from_ref(&root), "yuri").unwrap();
        let pips = Pips::load(&lib, &Ini::default());
        assert!(pips.building_sheet[10].is_none());
        assert_eq!(pips.building_sheet[15].as_ref().unwrap().img.h, 10);
        assert_eq!(
            &pips.unit_green.as_ref().unwrap().img.pixels[..4],
            &[0, 252, 0, 255]
        );
        assert_eq!(
            &pips.unit_red.as_ref().unwrap().img.pixels[..4],
            &[252, 0, 0, 255]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn elite_pulse_uses_the_remaining_scenario_clock_only() {
        let pips = Pips {
            elite_flash_ticks: 6,
            ..Default::default()
        };
        assert_eq!(pips.highlight(None), 0);
        assert_eq!(
            (0..8).map(|t| pips.highlight(Some(t))).collect::<Vec<_>>(),
            [128, 0, 0, 128, 128, 0, 0, 0]
        );
    }

    #[test]
    fn missing_assets_do_not_invent_pixels() {
        let root = temp_root("empty");
        let lib = open_ra2(&root);
        let pips = Pips::load(&lib, &Ini::default());
        let mut c = Canvas::new();
        let clear = [11, 22, 33, 255];
        c.clear(clear);
        let before = c.pixels.clone();
        pips.draw_unit(&mut c, (100, 100), 1, "", (100, 100), true, None);
        // Building without art still may draw brackets when selected.
        pips.draw_building(&mut c, (100, 100), (1, 1, 0), (100, 100), false);
        assert_eq!(c.pixels, before);
        let _ = fs::remove_dir_all(&root);
    }
}
