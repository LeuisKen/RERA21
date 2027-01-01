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
    resource_size: (i32, i32),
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
            resource_size: (0, 0),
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

    /// Resolved once from the same scenario as the health bars.
    pub(crate) fn damage_thresholds(&self) -> (f64, f64) {
        (self.yellow, self.red)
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
        let resource = load_shp_crops(lib, "pips2.shp", &pal);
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
            resource_size: (resource.sheet_w, resource.sheet_h),
            resource: resource.frames,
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
    occupant_colors: bool,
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
                occupant_colors: false,
                health: [15, 16, 17],
                ranks: [13, 14],
                heal: 12,
                repair: None,
                round: 12,
            },
            ProfileId::Yuri => Self {
                occupant_colors: true,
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
    let raw = raw.trim();
    let s = raw.strip_suffix('%').unwrap_or(raw).trim();
    let Ok(n) = s.parse::<f64>() else {
        return fallback;
    };
    if !n.is_finite() || n < 0.0 {
        return fallback;
    }
    let ratio = if raw.ends_with('%') || n > 1.0 {
        n / 100.0
    } else {
        n
    };
    if ratio <= 1.0 { ratio } else { fallback }
}

#[cfg(test)]
mod tests;
