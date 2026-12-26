//! Building lamp recipes and object lighting. The battle renderer accumulates
//! signed cell samples before it draws terrain and objects. Preview drawing
//! without a battle light field can use the projected texture path below.

use crate::canvas::{Canvas, Image};
use crate::terrain::Terrain;
use std::cell::RefCell;
use std::collections::HashMap;

use super::{ORIGIN_X, ORIGIN_Y, VIEW_H, VIEW_W};
const HALF_W: f64 = 30.0;
const HALF_H: f64 = 15.0;
/// Leptons per map cell.
pub const CELL_LEPTONS: f64 = 256.0;
const LAMP_TEX: usize = 32;
const LAMP_RADIUS: f64 = 16.0;
/// Total retained projected RGB patterns (never canvas / terrain).
const STAMP_CACHE_BYTES: usize = 24 * 1024 * 1024;
/// Single pattern above this is not retained; blit uses the live sample path.
const STAMP_MAX_BYTES: usize = 10 * 1024 * 1024;
/// Hard cap on retained patterns; never evict to make room (avoids rebake thrash).
const STAMP_CACHE_ENTRIES: usize = 8;

/// One placed ground lamp (pre-resolved texture index).
#[derive(Clone, Debug, PartialEq)]
pub struct Lamp {
    pub rx: f64,
    pub ry: f64,
    /// LightVisibility leptons (radius of the ground plane half-extent).
    pub visibility: f64,
    pub tex: usize,
    pub positive: bool,
    pub sample: rera21_match::battle::LocalLight,
}

/// Pre-baked lamp for a building type (shared sheet + foundation center).
#[derive(Clone, Copy, Debug)]
pub struct LampRecipe {
    pub tex: usize,
    pub visibility: f64,
    pub positive: bool,
    pub sample: rera21_match::battle::LocalLight,
    pub fw: i32,
    pub fh: i32,
}

impl LampRecipe {
    /// Foundation-center cell for a building anchored at `(x, y)`.
    #[inline]
    pub fn center(&self, x: i32, y: i32) -> (f64, f64) {
        let fw = self.fw.max(1);
        let fh = self.fh.max(1);
        (
            f64::from(x) + f64::from(fw - 1) * 0.5,
            f64::from(y) + f64::from(fh - 1) * 0.5,
        )
    }

    #[inline]
    pub fn to_lamp(&self, rx: f64, ry: f64) -> Lamp {
        Lamp {
            rx,
            ry,
            visibility: self.visibility,
            tex: self.tex,
            positive: self.positive,
            sample: self.sample,
        }
    }
}

/// Cached lamp sheets plus placed lamps.
#[derive(Clone, Debug, Default)]
pub struct Lamps {
    pub items: Vec<Lamp>,
    pub textures: Vec<Image>,
    tex_keys: HashMap<u32, usize>,
    /// Projected RGB patterns for (sheet, visibility); hard-capped, lazy.
    stamps: RefCell<StampCache>,
}

/// Recipe key for a projected lamp pattern (sheet index + visibility bits).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct StampKey {
    tex: u32,
    vis_bits: u64,
}

/// Only the projected diamond is stored. Strip black margins at bake time
/// so even a clipped row needs just one contiguous blend.
#[derive(Clone, Debug)]
struct LampRow {
    start: usize,
    left: i32,
    right: i32,
}

#[derive(Clone, Debug)]
struct LampStamp {
    half_h: i64,
    rows: Vec<LampRow>,
    /// Zero in the fourth channel leaves destination alpha unchanged.
    rgb0: Vec<u8>,
}

impl LampStamp {
    #[inline]
    fn bytes(&self) -> usize {
        self.rgb0.len() + self.rows.len() * std::mem::size_of::<LampRow>()
    }

    #[cfg(test)]
    fn sample(&self, lx: i64, ly: i64) -> (u8, u8, u8) {
        let row = &self.rows[(ly + self.half_h) as usize];
        if lx < i64::from(row.left) || lx >= i64::from(row.right) {
            return (0, 0, 0);
        }
        let i = row.start + (lx - i64::from(row.left)) as usize * 4;
        (self.rgb0[i], self.rgb0[i + 1], self.rgb0[i + 2])
    }
}

/// Projected-pattern table with hard byte + entry budgets (admit-only, no eviction).
#[derive(Clone, Debug, Default)]
struct StampCache {
    map: HashMap<StampKey, LampStamp>,
    bytes: usize,
    /// Successful bakes (tests assert admit-full paths do not rebake).
    #[cfg(test)]
    bakes: usize,
}

impl StampCache {
    /// Ensure a projected pattern is retained. `false` → caller must sample live.
    ///
    /// Budget is checked *before* baking. When full, keep existing entries and
    /// fall through to live sampling — never evict/rebuild under pressure.
    fn ensure(&mut self, key: StampKey, tex: &Image, visibility: f64) -> bool {
        if self.map.contains_key(&key) {
            return true;
        }
        let Some((_hw, _hh, need)) = stamp_dims(visibility) else {
            return false;
        };
        if need > STAMP_MAX_BYTES
            || need > STAMP_CACHE_BYTES
            || self.map.len() >= STAMP_CACHE_ENTRIES
            || self.bytes.saturating_add(need) > STAMP_CACHE_BYTES
        {
            return false;
        }
        let Some(stamp) = bake_lamp_stamp(tex, visibility) else {
            return false;
        };
        debug_assert_eq!(stamp.bytes(), need);
        self.bytes = self.bytes.saturating_add(stamp.bytes());
        #[cfg(test)]
        {
            self.bakes += 1;
        }
        self.map.insert(key, stamp);
        true
    }
}

impl Lamps {
    /// Bake a recipe (and sheet) from rules without placing. `None` when no light.
    pub fn recipe_from_rules(
        &mut self,
        rules: &HashMap<String, String>,
        foundation: (i32, i32),
    ) -> Option<LampRecipe> {
        let intensity = rules_f64(rules, "LightIntensity").unwrap_or(0.0);
        if !intensity.is_finite() || intensity == 0.0 {
            return None;
        }
        // Missing LightVisibility defaults to 5000; present non-finite / illegal / ≤0 rejects.
        let visibility = match rules_get(rules, "LightVisibility") {
            None => 5000.0,
            Some(raw) => {
                let s = raw.trim();
                if s.is_empty() {
                    5000.0
                } else {
                    let Ok(v) = s.parse::<f64>() else {
                        return None;
                    };
                    if !v.is_finite() || v <= 0.0 {
                        return None;
                    }
                    v
                }
            }
        };
        let red = rules_f64(rules, "LightRedTint").unwrap_or(1.0);
        let green = rules_f64(rules, "LightGreenTint").unwrap_or(1.0);
        let blue = rules_f64(rules, "LightBlueTint").unwrap_or(1.0);
        if !red.is_finite() || !green.is_finite() || !blue.is_finite() {
            return None;
        }
        let (cr, cg, cb) = lamp_color(red, green, blue, intensity);
        let key = pack_rgb8(cr, cg, cb);
        let tex = if let Some(&id) = self.tex_keys.get(&key) {
            id
        } else {
            let id = self.textures.len();
            self.textures.push(make_lamp_texture(cr, cg, cb));
            self.tex_keys.insert(key, id);
            id
        };
        Some(LampRecipe {
            tex,
            visibility,
            positive: intensity > 0.0,
            sample: rera21_match::battle::LocalLight {
                power: light_units(intensity),
                tint: [red, green, blue].map(light_units),
            },
            fw: foundation.0.max(1),
            fh: foundation.1.max(1),
        })
    }

    /// Place a pre-baked recipe at foundation center `(rx, ry)`.
    pub fn push_recipe(&mut self, recipe: LampRecipe, rx: f64, ry: f64) {
        self.items.push(recipe.to_lamp(rx, ry));
    }

    /// Register a lamp from rules fields at foundation center `(rx, ry)`.
    /// No-ops when intensity is zero / non-finite or visibility is non-finite.
    pub fn push_from_rules(&mut self, rules: &HashMap<String, String>, rx: f64, ry: f64) {
        if let Some(recipe) = self.recipe_from_rules(rules, (1, 1)) {
            self.push_recipe(recipe, rx, ry);
        }
    }
}

/// Image name from rules `Image`, else type name; empty/`null` → type name.
pub fn rules_image_name(rules: &HashMap<String, String>, type_name: &str) -> String {
    let raw = rules_get(rules, "Image")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null"))
        .unwrap_or(type_name.trim());
    raw.to_string()
}

/// Pure light post: rules image is exactly `GALITE` and intensity is non-zero.
pub fn is_pure_lightpost(rules: &HashMap<String, String>, type_name: &str) -> bool {
    if rules_image_name(rules, type_name) != "GALITE" {
        return false;
    }
    let intensity = rules_f64(rules, "LightIntensity").unwrap_or(0.0);
    intensity.is_finite() && intensity != 0.0
}

/// InvisibleInGame=yes hides the editor / structure model.
pub fn is_invisible_in_game(rules: &HashMap<String, String>) -> bool {
    flag_yes(rules_get(rules, "InvisibleInGame"))
}

/// Object class used when resolving theater lighting sample mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Overlay,
    Terrain,
    Building,
}

/// Art / rules flags that select [`crate::lighting::Mode`] for a decor sprite.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LightHints {
    pub anim_palette: bool,
    pub no_use_tile_land: bool,
    pub wall: bool,
    pub spawns_tiberium: bool,
    pub veins: bool,
    pub veinhole: bool,
    pub tiberium: bool,
    pub railroad: bool,
    pub crate_flag: bool,
}

/// Mirror engine ObjectArt palette/lighting priority for decor sprites.
///
/// Defaults: overlay/terrain → Full, building → Ambient. Tiberium / veins /
/// ore-tree / AnimPalette → None; walls → Ambient; railroad / crate → Full.
pub(crate) fn resolve_object_mode(kind: ObjectKind, h: &LightHints) -> crate::lighting::Mode {
    use crate::lighting::Mode;

    let mut mode: Option<Mode> = None;

    if matches!(kind, ObjectKind::Overlay) && h.no_use_tile_land {
        mode = Some(Mode::Full);
    }
    if h.anim_palette {
        mode = Some(Mode::None);
    }
    if h.wall && matches!(kind, ObjectKind::Overlay | ObjectKind::Building) {
        mode = Some(Mode::Ambient);
    }
    if h.spawns_tiberium && matches!(kind, ObjectKind::Terrain) {
        mode = Some(Mode::None);
    }
    if matches!(kind, ObjectKind::Overlay) {
        if h.veins || h.veinhole || h.tiberium {
            mode = Some(Mode::None);
        }
        if h.railroad || h.crate_flag {
            mode = Some(Mode::Full);
        }
    }

    mode.unwrap_or(match kind {
        ObjectKind::Overlay | ObjectKind::Terrain => Mode::Full,
        ObjectKind::Building => Mode::Ambient,
    })
}

/// Tint → 0..1 RGB after min lift, intensity scale, max normalize, ×0.9.
pub fn lamp_color(red: f64, green: f64, blue: f64, intensity: f64) -> (f64, f64, f64) {
    let mut r = red;
    let mut g = green;
    let mut b = blue;
    // Subtract min(0,R,G,B) ≡ add abs of the most-negative channel.
    let min_tint = r.min(g).min(b).min(0.0);
    r -= min_tint;
    g -= min_tint;
    b -= min_tint;
    let scale = 1.0 + intensity.abs();
    let mut qr = (1.0 + r) * scale - 1.0;
    let mut qg = (1.0 + g) * scale - 1.0;
    let mut qb = (1.0 + b) * scale - 1.0;
    let max_q = qr.max(qg).max(qb).max(1.0);
    qr = qr / max_q * 0.9;
    qg = qg / max_q * 0.9;
    qb = qb / max_q * 0.9;
    // Extreme finite intensity can overflow to NaN/Inf; keep a unit RGB sample.
    (finite_unit(qr), finite_unit(qg), finite_unit(qb))
}

/// 32×32 center→edge linear radial sheet (outside radius black).
///
/// Channel bounds are applied once up front for the fixed RGB sample so the
/// inner loop does not re-clamp the same 0..255 range on every texel.
pub fn make_lamp_texture(r: f64, g: f64, b: f64) -> Image {
    let r255 = finite_unit(r) * 255.0;
    let g255 = finite_unit(g) * 255.0;
    let b255 = finite_unit(b) * 255.0;
    let mut pixels = vec![0u8; LAMP_TEX * LAMP_TEX * 4];
    for y in 0..LAMP_TEX {
        for x in 0..LAMP_TEX {
            let dx = f64::from(x as i32) + 0.5 - LAMP_RADIUS;
            let dy = f64::from(y as i32) + 0.5 - LAMP_RADIUS;
            let dist = (dx * dx + dy * dy).sqrt();
            let i = (y * LAMP_TEX + x) * 4;
            if dist >= LAMP_RADIUS {
                pixels[i + 3] = 255;
                continue;
            }
            let t = 1.0 - dist / LAMP_RADIUS;
            // t ∈ [0,1) and channels already unit-scaled → byte range without re-clamp.
            pixels[i] = (r255 * t).round() as u8;
            pixels[i + 1] = (g255 * t).round() as u8;
            pixels[i + 2] = (b255 * t).round() as u8;
            pixels[i + 3] = 255;
        }
    }
    Image::new(LAMP_TEX, LAMP_TEX, pixels)
}

/// Project an arbitrary lamp slice using sheets owned by `lamps`.
pub fn draw_lamp_items(
    lamps: &Lamps,
    items: &[Lamp],
    c: &mut Canvas,
    land: &Terrain,
    cam: (i32, i32),
    visible_rows: &[(u16, u16)],
) {
    for lamp in items {
        let Some(tex) = lamps.textures.get(lamp.tex) else {
            continue;
        };
        let (wx, wy) = super::project_point(land, lamp.rx, lamp.ry);
        let cx = i64::from(wx) - i64::from(cam.0) + i64::from(ORIGIN_X);
        let cy = i64::from(wy) - i64::from(cam.1) + i64::from(ORIGIN_Y);
        blit_clipped_lamp(c, cx, cy, lamp, tex, Some(&lamps.stamps), visible_rows);
    }
}

#[cfg(test)]
fn blit_lamp_at(
    c: &mut Canvas,
    cx: i64,
    cy: i64,
    lamp: &Lamp,
    tex: &Image,
    stamps: Option<&RefCell<StampCache>>,
) {
    blit_clipped_lamp(c, cx, cy, lamp, tex, stamps, &[]);
}

struct LampArea<'a> {
    bounds: (i64, i64, i64, i64),
    visible_rows: &'a [(u16, u16)],
}

impl LampArea<'_> {
    // A hidden center can still illuminate the far side of a shroud edge.
    // Only trim the fully opaque ends of each row, preserving soft edges.
    fn span(&self, y: i64) -> (i64, i64) {
        let (left, _, right, _) = self.bounds;
        match self.visible_rows.get(y as usize) {
            Some(&(a, b)) => (left.max(i64::from(a)), right.min(i64::from(b))),
            None => (left, right),
        }
    }
}

/// Shared blit at a resolved screen center. `stamps = None` forces live sampling.
fn blit_clipped_lamp(
    c: &mut Canvas,
    cx: i64,
    cy: i64,
    lamp: &Lamp,
    tex: &Image,
    stamps: Option<&RefCell<StampCache>>,
    visible_rows: &[(u16, u16)],
) {
    let Some((half_w_f, half_h_f, inv_span)) = lamp_extent(lamp.visibility) else {
        return;
    };
    let (x0, y0, x1, y1) = lamp_view_rect(cx, cy, half_w_f, half_h_f);
    // Distant / miss: do not walk the battle viewport for this lamp.
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let area = LampArea {
        bounds: (x0, y0, x1, y1),
        visible_rows,
    };
    if !visible_rows.is_empty()
        && !(y0..y1).any(|y| {
            let (left, right) = area.span(y);
            left < right
        })
    {
        return;
    }
    if let Some(cell) = stamps {
        let key = StampKey {
            tex: lamp.tex as u32,
            vis_bits: lamp.visibility.to_bits(),
        };
        // Bake under a short mutable borrow, then release before writing the canvas.
        let hit = cell.borrow_mut().ensure(key, tex, lamp.visibility);
        if hit {
            let cache = cell.borrow();
            if let Some(stamp) = cache.map.get(&key) {
                blit_lamp_stamp(c, cx, cy, &area, stamp, lamp.positive);
                return;
            }
        }
    }
    blit_lamp_live(c, cx, cy, &area, tex, inv_span, lamp.positive);
}

fn lamp_extent(visibility: f64) -> Option<(f64, f64, f64)> {
    let r_cells = visibility / CELL_LEPTONS;
    if !r_cells.is_finite() || r_cells <= 0.0 {
        return None;
    }
    // Iso AABB of the ±r ground square (60/30 px per cell).
    let half_w_f = (60.0 * r_cells).ceil() + 1.0;
    let half_h_f = (30.0 * r_cells).ceil() + 1.0;
    if !half_w_f.is_finite() || !half_h_f.is_finite() || half_w_f <= 0.0 || half_h_f <= 0.0 {
        return None;
    }
    let inv_span = 1.0 / (2.0 * visibility);
    if !inv_span.is_finite() {
        return None;
    }
    Some((half_w_f, half_h_f, inv_span))
}

/// Same UV + bilinear recipe as the live path, for one local pixel offset.
#[inline]
fn sample_lamp_local(tex: &Image, inv_span: f64, lx: i64, ly: i64) -> (u8, u8, u8) {
    let dwx = lx as f64 + 0.5;
    let dwy = ly as f64 + 0.5;
    let a = dwx / HALF_W;
    let b = dwy / HALF_H;
    let drx = (a + b) * 0.5;
    let dry = (b - a) * 0.5;
    let u = drx * CELL_LEPTONS * inv_span + 0.5;
    let v = dry * CELL_LEPTONS * inv_span + 0.5;
    if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
        return (0, 0, 0);
    }
    sample_lamp_bilinear(tex, u, v)
}

/// Byte size of a projected pattern without allocating pixels.
fn stamp_dims(visibility: f64) -> Option<(i64, i64, usize)> {
    let (half_w_f, half_h_f, _) = lamp_extent(visibility)?;
    // Past this, extents already collapse to the full view — do not retain.
    let huge = f64::from(i32::MAX / 2);
    if half_w_f >= huge || half_h_f >= huge {
        return None;
    }
    let half_w = half_w_f as i64;
    let half_h = half_h_f as i64;
    if half_w <= 0 || half_h <= 0 {
        return None;
    }
    // On each side of the center there are n non-empty rows, with
    // half-widths w - 1, w - 3, ... summing to n * (w - n).
    let w = usize::try_from(half_w).ok()?;
    let n = w / 2;
    let pixels = n.checked_mul(w - n)?.checked_mul(4)?;
    let rows = usize::try_from(2 * half_h).ok()?;
    let need = pixels
        .checked_mul(4)?
        .checked_add(rows.checked_mul(std::mem::size_of::<LampRow>())?)?;
    if need > STAMP_MAX_BYTES || need > STAMP_CACHE_BYTES {
        return None;
    }
    Some((half_w, half_h, need))
}

fn bake_lamp_stamp(tex: &Image, visibility: f64) -> Option<LampStamp> {
    let (half_w, half_h, need) = stamp_dims(visibility)?;
    let (_, _, inv_span) = lamp_extent(visibility)?;
    let row_count = (2 * half_h) as usize;
    let mut rows = Vec::with_capacity(row_count);
    let mut rgb0 = vec![0; need - row_count * std::mem::size_of::<LampRow>()];
    let mut cursor = 0;
    for ly in -half_h..half_h {
        // Texture coordinates bound |x + 0.5| + 2|y + 0.5|.
        let reach = (half_w - (2 * ly + 1).abs()).max(0);
        let mut left = reach;
        let mut right = -reach;
        for lx in -reach..reach {
            let (sr, sg, sb) = sample_lamp_local(tex, inv_span, lx, ly);
            if sr | sg | sb != 0 {
                let i = cursor + ((lx + reach) as usize) * 4;
                rgb0[i..i + 4].copy_from_slice(&[sr, sg, sb, 0]);
                left = left.min(lx);
                right = lx + 1;
            }
        }
        rows.push(LampRow {
            start: cursor + (left + reach) as usize * 4,
            left: left as i32,
            right: right.max(left) as i32,
        });
        cursor += reach as usize * 8;
    }
    debug_assert_eq!(cursor, rgb0.len());
    Some(LampStamp { half_h, rows, rgb0 })
}

fn blit_lamp_stamp(
    c: &mut Canvas,
    cx: i64,
    cy: i64,
    area: &LampArea<'_>,
    stamp: &LampStamp,
    positive: bool,
) {
    let (_, y0, _, y1) = area.bounds;
    for sy in y0..y1 {
        let (x0, x1) = area.span(sy);
        let row = &stamp.rows[(sy - cy + stamp.half_h) as usize];
        let row_left = cx + i64::from(row.left);
        let left = x0.max(row_left);
        let right = x1.min(cx + i64::from(row.right));
        if left >= right {
            continue;
        }
        let width = (right - left) as usize;
        let start = row.start + (left - row_left) as usize * 4;
        let offset = (sy as usize * c.w + left as usize) * 4;
        let src = &stamp.rgb0[start..start + width * 4];
        let dst = &mut c.pixels[offset..offset + width * 4];
        if positive {
            blend_row::<true>(dst, src);
        } else {
            blend_row::<false>(dst, src);
        }
    }
}

// A zero channel is an identity operation for either polarity. Keep the
// inner loop branch-free, with one bounds check per clipped row.
fn blend_row<const ADD: bool>(dst: &mut [u8], src: &[u8]) {
    for (channel, &light) in dst.iter_mut().zip(src) {
        *channel = blend_channel(*channel, light, ADD);
    }
}

fn blit_lamp_live(
    c: &mut Canvas,
    cx: i64,
    cy: i64,
    area: &LampArea<'_>,
    tex: &Image,
    inv_span: f64,
    positive: bool,
) {
    let cw = c.w;
    let (_, y0, _, y1) = area.bounds;
    for sy in y0..y1 {
        let (x0, x1) = area.span(sy);
        let row = sy as usize * cw * 4;
        for sx in x0..x1 {
            let lx = sx - cx;
            let ly = sy - cy;
            let (sr, sg, sb) = sample_lamp_local(tex, inv_span, lx, ly);
            if sr | sg | sb == 0 {
                continue;
            }
            let di = row + sx as usize * 4;
            let dst = &mut c.pixels[di..di + 4];
            blend_lamp(dst, sr, sg, sb, positive);
        }
    }
}

/// Clip lamp iso AABB to the finite battle viewport `[0, VIEW_W) × [0, VIEW_H)`.
///
/// Extreme half-extents collapse to the full view (still lepton-tested inside).
/// Empty rect means the lamp cannot touch the view — caller must not scan pixels.
fn lamp_view_rect(cx: i64, cy: i64, half_w_f: f64, half_h_f: f64) -> (i64, i64, i64, i64) {
    let view_w = i64::from(VIEW_W);
    let view_h = i64::from(VIEW_H);
    // Past this, saturating i64 extents still cover any on-screen sample.
    let huge = f64::from(i32::MAX / 2);
    if half_w_f >= huge || half_h_f >= huge {
        return (0, 0, view_w, view_h);
    }
    let half_w = half_w_f as i64;
    let half_h = half_h_f as i64;
    let x0 = cx.saturating_sub(half_w).clamp(0, view_w);
    let y0 = cy.saturating_sub(half_h).clamp(0, view_h);
    let x1 = cx.saturating_add(half_w).clamp(0, view_w);
    let y1 = cy.saturating_add(half_h).clamp(0, view_h);
    (x0, y0, x1, y1)
}

#[inline]
fn blend_lamp(dst: &mut [u8], sr: u8, sg: u8, sb: u8, positive: bool) {
    for (i, s) in [sr, sg, sb].into_iter().enumerate() {
        dst[i] = blend_channel(dst[i], s, positive);
    }
}

#[inline]
fn blend_channel(v: u8, s: u8, positive: bool) -> u8 {
    let amount = ((u16::from(v) * u16::from(s) + 127) / 255) as u8;
    if positive {
        v.saturating_add(amount)
    } else {
        v.saturating_sub(amount)
    }
}

/// Pixel-center bilinear fetch from a fixed 32×32 lamp sheet.
///
/// Continuous UV maps through `u * N - 0.5` so integer texel centers match the
/// authored `x + 0.5` radial bake. Four-tap interpolation — no per-pixel
/// sqrt / heap / unbounded work.
fn sample_lamp_bilinear(tex: &Image, u: f64, v: f64) -> (u8, u8, u8) {
    let max_i = (LAMP_TEX - 1) as f64;
    let fx = (u * f64::from(LAMP_TEX as i32) - 0.5).clamp(0.0, max_i);
    let fy = (v * f64::from(LAMP_TEX as i32) - 0.5).clamp(0.0, max_i);
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let x1 = (x0 + 1).min(LAMP_TEX - 1);
    let y1 = (y0 + 1).min(LAMP_TEX - 1);
    let tx = fx - f64::from(x0 as i32);
    let ty = fy - f64::from(y0 as i32);
    let p00 = lamp_texel(tex, x0, y0);
    let p10 = lamp_texel(tex, x1, y0);
    let p01 = lamp_texel(tex, x0, y1);
    let p11 = lamp_texel(tex, x1, y1);
    (
        bilerp_u8(p00.0, p10.0, p01.0, p11.0, tx, ty),
        bilerp_u8(p00.1, p10.1, p01.1, p11.1, tx, ty),
        bilerp_u8(p00.2, p10.2, p01.2, p11.2, tx, ty),
    )
}

#[inline]
fn lamp_texel(tex: &Image, x: usize, y: usize) -> (u8, u8, u8) {
    let i = (y * LAMP_TEX + x) * 4;
    (tex.pixels[i], tex.pixels[i + 1], tex.pixels[i + 2])
}

#[inline]
fn bilerp_u8(p00: u8, p10: u8, p01: u8, p11: u8, tx: f64, ty: f64) -> u8 {
    let top = f64::from(p00) + (f64::from(p10) - f64::from(p00)) * tx;
    let bot = f64::from(p01) + (f64::from(p11) - f64::from(p01)) * tx;
    (top + (bot - top) * ty).round().clamp(0.0, 255.0) as u8
}

fn pack_rgb8(r: f64, g: f64, b: f64) -> u32 {
    let r8 = (finite_unit(r) * 255.0).round() as u32;
    let g8 = (finite_unit(g) * 255.0).round() as u32;
    let b8 = (finite_unit(b) * 255.0).round() as u32;
    (r8 << 16) | (g8 << 8) | b8
}

/// Finite values → `[0, 1]`; non-finite → `0`.
fn finite_unit(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(super) fn rules_get<'a>(rules: &'a HashMap<String, String>, key: &str) -> Option<&'a String> {
    if let Some(v) = rules.get(key) {
        return Some(v);
    }
    rules
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn light_units(value: f64) -> i32 {
    (value * 1000.0 + 0.1) as i32
}

fn rules_f64(rules: &HashMap<String, String>, key: &str) -> Option<f64> {
    let s = rules_get(rules, key)?.trim();
    if s.is_empty() {
        return None;
    }
    // The scalar reader consumes the first decimal token. A comma ends it.
    let token = s.split_once([',', '%', ' ', '\t']).map_or(s, |(v, _)| v);
    let value = f64::from(token.parse::<f32>().ok()?);
    value
        .is_finite()
        .then(|| if s.contains('%') { value * 0.01 } else { value })
}

fn flag_yes(value: Option<&String>) -> bool {
    match value {
        Some(v) => {
            let s = v.trim().to_ascii_lowercase();
            s == "yes" || s == "true" || s == "1" || s == "on"
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_blend_matches_all_channel_pairs() {
        for d in 0..=255u8 {
            for s in 0..=255u8 {
                for add in [false, true] {
                    let mut pixel = [d, d, d, 255];
                    blend_lamp(&mut pixel, s, s, s, add);
                    let factor = f64::from(s) / 255.0;
                    let v = f64::from(d) * if add { 1.0 + factor } else { 1.0 - factor };
                    assert_eq!(
                        pixel,
                        [v.round() as u8, v.round() as u8, v.round() as u8, 255]
                    );
                }
            }
        }
    }

    #[test]
    fn lamp_color_lifts_negative_tints_and_scales() {
        let (r, g, b) = lamp_color(-0.5, 0.0, 1.0, 1.0);
        assert!(r >= 0.0 && g >= 0.0 && b >= 0.0);
        assert!(r <= 0.9 && g <= 0.9 && b <= 0.9);
        // Blue channel dominates after normalize ×0.9.
        assert!(b > r && b > g);
    }

    #[test]
    fn pure_lightpost_requires_galite_and_nonzero_intensity() {
        let mut rules = HashMap::new();
        rules.insert("Image".into(), "GALITE".into());
        rules.insert("LightIntensity".into(), "0.02".into());
        assert!(is_pure_lightpost(&rules, "GALITE"));
        rules.insert("LightIntensity".into(), "0".into());
        assert!(!is_pure_lightpost(&rules, "GALITE"));
        rules.insert("Image".into(), "CABHUT".into());
        rules.insert("LightIntensity".into(), "0.02".into());
        assert!(!is_pure_lightpost(&rules, "CABHUT"));
    }

    #[test]
    fn texture_center_brighter_than_edge() {
        let img = make_lamp_texture(0.9, 0.45, 0.1);
        let c = (16 * 32 + 16) * 4;
        // Top-left texel is byte index 0 (not (0*32+0)*4 — that trips erasing_op).
        let e = 0;
        assert!(img.pixels[c] > img.pixels[e]);
        assert_eq!(img.pixels[e], 0);
    }

    #[test]
    fn bilinear_pixel_center_smooths_between_texels() {
        let img = make_lamp_texture(0.9, 0.45, 0.1);
        let n = f64::from(LAMP_TEX as i32);
        // Exact texel center UV for (16,16): (16.5/32, 16.5/32).
        let u_c = (16.0 + 0.5) / n;
        let v_c = (16.0 + 0.5) / n;
        let (cr, cg, cb) = sample_lamp_bilinear(&img, u_c, v_c);
        let nearest = lamp_texel(&img, 16, 16);
        assert_eq!(
            (cr, cg, cb),
            nearest,
            "sample at texel center equals that texel"
        );

        // Half-way between adjacent texels (8,16) and (9,16) — different radii.
        let u_mid = 9.0 / n;
        let (mr, _, _) = sample_lamp_bilinear(&img, u_mid, v_c);
        let a = lamp_texel(&img, 8, 16).0;
        let b = lamp_texel(&img, 9, 16).0;
        assert_ne!(a, b, "adjacent radial texels must differ");
        let expected = ((f64::from(a) + f64::from(b)) * 0.5).round() as u8;
        assert_eq!(mr, expected, "equal blend of adjacent texel centers");
        // Nearest at UV 9/32 floors to texel 9; linear must not always equal that.
        assert_ne!(expected, b, "fixture requires average ≠ nearest snap");

        // Outside the radial disk stays black (edge texels authored black).
        let (zr, zg, zb) = sample_lamp_bilinear(&img, 0.0, 0.0);
        assert_eq!((zr, zg, zb), (0, 0, 0));
    }

    #[test]
    fn push_from_rules_rejects_invalid_visibility_and_reads_any_case() {
        let mut lamps = Lamps::default();
        let mut rules = HashMap::new();
        rules.insert("LightIntensity".into(), "0.2".into());
        // Present non-finite must reject — never treat as "missing → 5000".
        rules.insert("LightVisibility".into(), "nan".into());
        lamps.push_from_rules(&rules, 1.0, 1.0);
        assert!(lamps.items.is_empty(), "NaN visibility must drop");

        rules.insert("LightVisibility".into(), "inf".into());
        lamps.push_from_rules(&rules, 1.0, 1.0);
        assert!(lamps.items.is_empty(), "+inf visibility must drop");

        rules.insert("LightVisibility".into(), "-inf".into());
        lamps.push_from_rules(&rules, 1.0, 1.0);
        assert!(lamps.items.is_empty(), "-inf visibility must drop");

        rules.insert("LightVisibility".into(), "-1".into());
        lamps.push_from_rules(&rules, 1.0, 1.0);
        assert!(lamps.items.is_empty(), "negative visibility must drop");

        rules.insert("LightVisibility".into(), "0".into());
        lamps.push_from_rules(&rules, 1.0, 1.0);
        assert!(lamps.items.is_empty(), "zero visibility must drop");

        // Absent field keeps the 5000 lepton default (unlike present NaN/inf).
        rules.remove("LightVisibility");
        lamps.push_from_rules(&rules, 1.0, 1.0);
        assert_eq!(lamps.items.len(), 1);
        assert!((lamps.items[0].visibility - 5000.0).abs() < f64::EPSILON);
        lamps.items.clear();

        // Mixed-case keys still resolve (engine INI is case-insensitive).
        let mut mixed = HashMap::new();
        mixed.insert("lightintensity".into(), "0.1".into());
        mixed.insert("lightvisibility".into(), "256".into());
        mixed.insert("lightredtint".into(), "1".into());
        mixed.insert("lightgreentint".into(), "1".into());
        mixed.insert("lightbluetint".into(), "1".into());
        lamps.push_from_rules(&mixed, 2.0, 3.0);
        assert_eq!(lamps.items.len(), 1);
        assert!((lamps.items[0].visibility - 256.0).abs() < f64::EPSILON);
    }

    #[test]
    fn lamp_view_rect_empty_for_distant_and_full_for_huge() {
        let (x0, y0, x1, y1) = lamp_view_rect(10_000, 10_000, 8.0, 8.0);
        assert!(x0 >= x1 || y0 >= y1, "far lamp must miss the view");

        let (x0, y0, x1, y1) = lamp_view_rect(100, 100, 40.0, 40.0);
        assert!(x0 < x1 && y0 < y1);
        assert!(x0 >= 0 && y0 >= 0);
        assert!(x1 <= i64::from(VIEW_W) && y1 <= i64::from(VIEW_H));

        // Extreme half-extent: clip to the finite battle viewport only.
        let (x0, y0, x1, y1) = lamp_view_rect(0, 0, f64::from(i32::MAX), f64::from(i32::MAX));
        assert_eq!(
            (x0, y0, x1, y1),
            (0, 0, i64::from(VIEW_W), i64::from(VIEW_H))
        );

        // Near i32 edge centers must not wrap via i32::MAX+1 style overflow.
        let (x0, y0, x1, y1) = lamp_view_rect(i64::from(i32::MAX), i64::from(i32::MAX), 2.0, 2.0);
        assert!(x0 >= x1 || y0 >= y1);

        // Negative extreme centers also miss without wrapping into the view.
        let (x0, y0, x1, y1) = lamp_view_rect(i64::from(i32::MIN), i64::from(i32::MIN), 4.0, 4.0);
        assert!(x0 >= x1 || y0 >= y1);
    }

    #[test]
    fn same_color_reuses_sheet_and_clamps_channels_once() {
        let mut lamps = Lamps::default();
        let mut rules = HashMap::new();
        rules.insert("LightIntensity".into(), "0.2".into());
        rules.insert("LightVisibility".into(), "256".into());
        rules.insert("LightRedTint".into(), "1".into());
        rules.insert("LightGreenTint".into(), "1".into());
        rules.insert("LightBlueTint".into(), "1".into());
        lamps.push_from_rules(&rules, 1.0, 1.0);
        lamps.push_from_rules(&rules, 4.0, 5.0);
        assert_eq!(
            lamps.textures.len(),
            1,
            "same RGB must share one 32×32 sheet"
        );
        assert_eq!(lamps.items[0].tex, lamps.items[1].tex);

        // Out-of-range / non-finite channels still yield a valid fixed sheet.
        let img = make_lamp_texture(2.0, -0.5, f64::NAN);
        assert_eq!(img.w, LAMP_TEX);
        assert_eq!(img.h, LAMP_TEX);
        assert_eq!(img.pixels.len(), LAMP_TEX * LAMP_TEX * 4);
        assert_eq!(img.pixels[0], 0);
        assert_eq!(img.pixels[1], 0);
        assert_eq!(img.pixels[2], 0);
        assert_eq!(img.pixels[3], 255);
    }

    #[test]
    fn lamp_color_extreme_finite_stays_unit() {
        let (r, g, b) = lamp_color(1.0, 1.0, 1.0, 1e300);
        assert!(r.is_finite() && g.is_finite() && b.is_finite());
        assert!((0.0..=1.0).contains(&r));
        assert!((0.0..=1.0).contains(&g));
        assert!((0.0..=1.0).contains(&b));
    }

    #[test]
    fn recipe_reuses_sheet_and_centers_foundation() {
        let mut lamps = Lamps::default();
        let mut rules = HashMap::new();
        rules.insert("LightIntensity".into(), "0.2".into());
        rules.insert("LightVisibility".into(), "512".into());
        rules.insert("LightRedTint".into(), "1".into());
        rules.insert("LightGreenTint".into(), "1".into());
        rules.insert("LightBlueTint".into(), "1".into());
        let a = lamps.recipe_from_rules(&rules, (2, 3)).expect("recipe");
        let b = lamps.recipe_from_rules(&rules, (2, 3)).expect("recipe");
        assert_eq!(lamps.textures.len(), 1);
        assert_eq!(a.tex, b.tex);
        assert_eq!(a.fw, 2);
        assert_eq!(a.fh, 3);
        let (rx, ry) = a.center(4, 5);
        assert!((rx - 4.5).abs() < f64::EPSILON);
        assert!((ry - 6.0).abs() < f64::EPSILON);
        lamps.push_recipe(a, rx, ry);
        assert_eq!(lamps.items.len(), 1);
        assert!((lamps.items[0].visibility - 512.0).abs() < f64::EPSILON);
    }

    #[test]
    fn object_mode_defaults_and_overrides() {
        use crate::lighting::Mode;

        let bare = LightHints::default();
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &bare), Mode::Full);
        assert_eq!(resolve_object_mode(ObjectKind::Terrain, &bare), Mode::Full);
        assert_eq!(
            resolve_object_mode(ObjectKind::Building, &bare),
            Mode::Ambient
        );

        let mut ore = LightHints::default();
        ore.tiberium = true;
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &ore), Mode::None);

        let mut wall = LightHints::default();
        wall.wall = true;
        assert_eq!(
            resolve_object_mode(ObjectKind::Overlay, &wall),
            Mode::Ambient
        );
        assert_eq!(
            resolve_object_mode(ObjectKind::Building, &wall),
            Mode::Ambient
        );

        // Wall after AnimPalette: Ambient wins (engine apply order).
        let mut wall_anim = wall;
        wall_anim.anim_palette = true;
        assert_eq!(
            resolve_object_mode(ObjectKind::Overlay, &wall_anim),
            Mode::Ambient
        );

        // Tiberium after wall: None wins.
        let mut wall_ore = wall;
        wall_ore.tiberium = true;
        assert_eq!(
            resolve_object_mode(ObjectKind::Overlay, &wall_ore),
            Mode::None
        );

        let mut tree = LightHints::default();
        tree.spawns_tiberium = true;
        assert_eq!(resolve_object_mode(ObjectKind::Terrain, &tree), Mode::None);
        // SpawnsTiberium only applies to terrain objects.
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &tree), Mode::Full);

        let mut veins = LightHints::default();
        veins.veins = true;
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &veins), Mode::None);

        let mut crate_land = LightHints::default();
        crate_land.crate_flag = true;
        assert_eq!(
            resolve_object_mode(ObjectKind::Overlay, &crate_land),
            Mode::Full
        );

        let mut rail = LightHints::default();
        rail.railroad = true;
        assert_eq!(resolve_object_mode(ObjectKind::Overlay, &rail), Mode::Full);

        let mut anim = LightHints::default();
        anim.anim_palette = true;
        assert_eq!(resolve_object_mode(ObjectKind::Building, &anim), Mode::None);
    }

    fn fill_view(c: &mut Canvas, rgb: [u8; 3]) {
        for y in 0..VIEW_H as usize {
            for x in 0..VIEW_W as usize {
                let i = (y * c.w + x) * 4;
                c.pixels[i] = rgb[0];
                c.pixels[i + 1] = rgb[1];
                c.pixels[i + 2] = rgb[2];
                c.pixels[i + 3] = 255;
            }
        }
    }

    fn sample_fixture_lamp(visibility: f64, positive: bool) -> (Image, Lamp) {
        let tex = make_lamp_texture(0.9, 0.45, 0.1);
        let lamp = Lamp {
            rx: 0.0,
            ry: 0.0,
            visibility,
            tex: 0,
            sample: Default::default(),
            positive,
        };
        (tex, lamp)
    }

    #[test]
    fn projected_stamp_matches_live_local_samples() {
        for radius in [0.25, 37.0, 256.0, 257.5, 517.0] {
            let (tex, lamp) = sample_fixture_lamp(radius, true);
            let (half_w, half_h, bytes) = stamp_dims(radius).unwrap();
            let stamp = bake_lamp_stamp(&tex, lamp.visibility).expect("small stamp");
            assert_eq!(stamp.bytes(), bytes);
            let inv_span = 1.0 / (2.0 * lamp.visibility);
            for ly in -half_h..half_h {
                for lx in -half_w..half_w {
                    let live = sample_lamp_local(&tex, inv_span, lx, ly);
                    assert_eq!(stamp.sample(lx, ly), live, "r={radius} lx={lx} ly={ly}");
                }
            }
        }
    }

    #[test]
    fn clipped_lamp_rows_match_live_sampling_at_edges_and_fractional_radii() {
        let mut live = Canvas::new();
        for (i, channel) in live.pixels.iter_mut().enumerate() {
            *channel = (i ^ (i >> 11)) as u8;
        }
        let mut cached = Canvas::new();
        cached.pixels.copy_from_slice(&live.pixels);
        let stamps = RefCell::new(StampCache::default());
        for (x, y, radius, positive) in [
            (300, 480, 0.25, true),
            (1, 1, 1031.5, false),
            (-45, 831, 511.875, true),
            (1113, 75, 2050.0, true),
            (555, 960, 2048.0, false),
            (558, 444, 1111.0, true),
        ] {
            let (mut tex, lamp) = sample_fixture_lamp(radius, positive);
            // Keep nonzero texels even at the extreme corners of the sheet.
            tex.pixels.fill(219);
            blit_lamp_at(&mut live, x, y, &lamp, &tex, None);
            blit_lamp_at(&mut cached, x, y, &lamp, &tex, Some(&stamps));
            assert!(
                cached.pixels == live.pixels,
                "center=({x},{y}) radius={radius}"
            );
        }
        assert_eq!(stamps.borrow().bakes, 6);
    }

    #[test]
    fn lamp_outside_visible_span_still_reaches_the_soft_boundary() {
        let (tex, lamp) = sample_fixture_lamp(1024.0, true);
        let stamps = RefCell::new(StampCache::default());
        let mut visible = vec![(0, 0); VIEW_H as usize];
        let mut baseline = Canvas::new();
        blit_clipped_lamp(
            &mut baseline,
            200,
            200,
            &lamp,
            &tex,
            Some(&stamps),
            &visible,
        );
        assert_eq!(
            stamps.borrow().bakes,
            0,
            "fully hidden lamps need no pattern"
        );
        visible[200] = (220, 241);
        fill_view(&mut baseline, [40, 80, 120]);
        let mut expected = baseline.pixels.clone();
        blit_lamp_at(&mut baseline, 200, 200, &lamp, &tex, None);
        let offset = (200 * baseline.w + 220) * 4;
        let span = offset..offset + 21 * 4;
        assert_ne!(expected[span.clone()], baseline.pixels[span.clone()]);
        expected[span.clone()].copy_from_slice(&baseline.pixels[span]);
        for cache in [None, Some(&stamps)] {
            let mut result = Canvas::new();
            fill_view(&mut result, [40, 80, 120]);
            blit_clipped_lamp(&mut result, 200, 200, &lamp, &tex, cache, &visible);
            assert!(result.pixels == expected);
        }
    }

    #[test]
    fn stamp_blit_matches_live_canvas_pixels() {
        let (tex, lamp) = sample_fixture_lamp(256.0, true);
        let cx = 200i64;
        let cy = 200i64;
        let mut live_c = Canvas::new();
        let mut stamp_c = Canvas::new();
        fill_view(&mut live_c, [40, 50, 60]);
        fill_view(&mut stamp_c, [40, 50, 60]);
        blit_lamp_at(&mut live_c, cx, cy, &lamp, &tex, None);
        let stamps = RefCell::new(StampCache::default());
        blit_lamp_at(&mut stamp_c, cx, cy, &lamp, &tex, Some(&stamps));
        assert_eq!(
            live_c.pixels[..VIEW_H as usize * live_c.w * 4],
            stamp_c.pixels[..VIEW_H as usize * stamp_c.w * 4],
            "stamp path must match live sampling byte-for-byte in the battle view"
        );
        assert_eq!(stamps.borrow().map.len(), 1);
        // Second draw reuses the same recipe entry.
        blit_lamp_at(&mut stamp_c, cx + 10, cy + 4, &lamp, &tex, Some(&stamps));
        assert_eq!(stamps.borrow().map.len(), 1);
    }

    #[test]
    fn positive_then_negative_blend_order_matches_with_stamp() {
        let tex = make_lamp_texture(0.9, 0.45, 0.1);
        let pos = Lamp {
            rx: 0.0,
            ry: 0.0,
            visibility: 256.0,
            tex: 0,
            sample: Default::default(),
            positive: true,
        };
        let neg = Lamp {
            positive: false,
            ..pos.clone()
        };
        let cx = 300i64;
        let cy = 300i64;
        let mut live_c = Canvas::new();
        let mut stamp_c = Canvas::new();
        fill_view(&mut live_c, [180, 120, 90]);
        fill_view(&mut stamp_c, [180, 120, 90]);
        blit_lamp_at(&mut live_c, cx, cy, &pos, &tex, None);
        blit_lamp_at(&mut live_c, cx, cy, &neg, &tex, None);
        let stamps = RefCell::new(StampCache::default());
        blit_lamp_at(&mut stamp_c, cx, cy, &pos, &tex, Some(&stamps));
        blit_lamp_at(&mut stamp_c, cx, cy, &neg, &tex, Some(&stamps));
        assert_eq!(
            live_c.pixels[..VIEW_H as usize * live_c.w * 4],
            stamp_c.pixels[..VIEW_H as usize * stamp_c.w * 4]
        );
        // One pattern shared by +/−; polarity is applied only at blend time.
        assert_eq!(stamps.borrow().map.len(), 1);
    }

    #[test]
    fn same_recipe_reuses_stamp_across_placements() {
        let mut lamps = Lamps::default();
        let mut rules = HashMap::new();
        rules.insert("LightIntensity".into(), "0.2".into());
        rules.insert("LightVisibility".into(), "256".into());
        rules.insert("LightRedTint".into(), "1".into());
        rules.insert("LightGreenTint".into(), "1".into());
        rules.insert("LightBlueTint".into(), "1".into());
        let recipe = lamps.recipe_from_rules(&rules, (1, 1)).expect("recipe");
        lamps.push_recipe(recipe, 1.0, 1.0);
        lamps.push_recipe(recipe, 8.0, 9.0);
        let tex = &lamps.textures[recipe.tex];
        let a = recipe.to_lamp(1.0, 1.0);
        let b = recipe.to_lamp(8.0, 9.0);
        let mut c = Canvas::new();
        fill_view(&mut c, [20, 20, 20]);
        blit_lamp_at(&mut c, 100, 100, &a, tex, Some(&lamps.stamps));
        blit_lamp_at(&mut c, 400, 400, &b, tex, Some(&lamps.stamps));
        assert_eq!(lamps.stamps.borrow().map.len(), 1);
        // Dynamic remove / re-add must not require a new pattern.
        lamps.items.pop();
        lamps.push_recipe(recipe, 3.0, 4.0);
        blit_lamp_at(
            &mut c,
            220,
            220,
            &lamps.items[1],
            &lamps.textures[recipe.tex],
            Some(&lamps.stamps),
        );
        assert_eq!(lamps.stamps.borrow().map.len(), 1);
    }

    #[test]
    fn oversized_visibility_skips_stamp_keeps_live_pixels() {
        let (tex, lamp) = sample_fixture_lamp(f64::from(i32::MAX), true);
        assert!(
            bake_lamp_stamp(&tex, lamp.visibility).is_none(),
            "huge visibility must not retain a pattern"
        );
        let mut live_c = Canvas::new();
        let mut stamp_c = Canvas::new();
        fill_view(&mut live_c, [10, 20, 30]);
        fill_view(&mut stamp_c, [10, 20, 30]);
        let cx = 100i64;
        let cy = 100i64;
        blit_lamp_at(&mut live_c, cx, cy, &lamp, &tex, None);
        let stamps = RefCell::new(StampCache::default());
        blit_lamp_at(&mut stamp_c, cx, cy, &lamp, &tex, Some(&stamps));
        assert!(stamps.borrow().map.is_empty());
        assert_eq!(
            live_c.pixels[..VIEW_H as usize * live_c.w * 4],
            stamp_c.pixels[..VIEW_H as usize * stamp_c.w * 4],
            "fallback live path must still paint"
        );
    }

    #[test]
    fn stamp_dims_accounts_5000_before_bake() {
        let (_, _, need) = stamp_dims(5000.0).expect("5000 dims");
        assert!(need <= STAMP_MAX_BYTES);
        assert!(need * 4 <= STAMP_CACHE_BYTES, "four 5000 patterns must fit");
        assert!(
            need * 5 > STAMP_CACHE_BYTES,
            "five 5000 patterns must exceed the hard byte budget"
        );
    }

    #[test]
    fn large_lamps_admit_without_evict_thrash() {
        // Five distinct 5000-radius sheets: budget admits a prefix, rest stay live.
        let mut lamps = Lamps::default();
        let colors = [
            (0.9, 0.1, 0.1),
            (0.1, 0.9, 0.1),
            (0.1, 0.1, 0.9),
            (0.9, 0.9, 0.1),
            (0.9, 0.1, 0.9),
        ];
        let mut items = Vec::new();
        for (i, &(r, g, b)) in colors.iter().enumerate() {
            let mut rules = HashMap::new();
            rules.insert("LightIntensity".into(), "0.2".into());
            rules.insert("LightVisibility".into(), "5000".into());
            rules.insert("LightRedTint".into(), r.to_string());
            rules.insert("LightGreenTint".into(), g.to_string());
            rules.insert("LightBlueTint".into(), b.to_string());
            let recipe = lamps.recipe_from_rules(&rules, (1, 1)).expect("recipe");
            assert_eq!(recipe.tex, i, "each tint must own a sheet");
            items.push(recipe.to_lamp(f64::from(i as i32), 0.0));
        }
        let (_, _, need) = stamp_dims(5000.0).expect("dims");
        let admit = STAMP_CACHE_BYTES / need;
        assert_eq!(admit, 4);

        let mut live_c = Canvas::new();
        let mut stamp_c = Canvas::new();
        fill_view(&mut live_c, [32, 32, 32]);
        fill_view(&mut stamp_c, [32, 32, 32]);
        for (i, lamp) in items.iter().enumerate() {
            let tex = &lamps.textures[lamp.tex];
            let cx = 180i64 + (i as i64) * 40;
            let cy = 200i64;
            blit_lamp_at(&mut live_c, cx, cy, lamp, tex, None);
            blit_lamp_at(&mut stamp_c, cx, cy, lamp, tex, Some(&lamps.stamps));
        }
        let cache = lamps.stamps.borrow();
        assert_eq!(cache.map.len(), admit);
        assert_eq!(cache.bakes, admit);
        assert!(cache.bytes + need > STAMP_CACHE_BYTES);
        assert_eq!(
            live_c.pixels[..VIEW_H as usize * live_c.w * 4],
            stamp_c.pixels[..VIEW_H as usize * stamp_c.w * 4]
        );

        // Re-draw the rejected large lamp: no eviction, no extra bake.
        let rejected = &items[admit];
        let tex = &lamps.textures[rejected.tex];
        drop(cache);
        blit_lamp_at(&mut stamp_c, 500, 500, rejected, tex, Some(&lamps.stamps));
        let cache = lamps.stamps.borrow();
        assert_eq!(cache.map.len(), admit);
        assert_eq!(cache.bakes, admit, "full budget must not rebake");
    }

    #[test]
    fn entry_cap_skips_bake_without_eviction() {
        let mut cache = StampCache::default();
        let tex = make_lamp_texture(0.8, 0.4, 0.2);
        // Tiny patterns so the entry cap binds before the byte budget.
        for i in 0..STAMP_CACHE_ENTRIES {
            let vis = 64.0 + f64::from(i as u32);
            let key = StampKey {
                tex: 0,
                vis_bits: vis.to_bits(),
            };
            assert!(cache.ensure(key, &tex, vis), "admit {i}");
        }
        assert_eq!(cache.map.len(), STAMP_CACHE_ENTRIES);
        assert_eq!(cache.bakes, STAMP_CACHE_ENTRIES);
        let bytes_before = cache.bytes;
        let overflow_vis = 64.0 + f64::from(STAMP_CACHE_ENTRIES as u32);
        let overflow = StampKey {
            tex: 0,
            vis_bits: overflow_vis.to_bits(),
        };
        assert!(!cache.ensure(overflow, &tex, overflow_vis));
        assert_eq!(cache.map.len(), STAMP_CACHE_ENTRIES);
        assert_eq!(cache.bytes, bytes_before);
        assert_eq!(
            cache.bakes, STAMP_CACHE_ENTRIES,
            "entry cap must not thrash"
        );
    }
}
