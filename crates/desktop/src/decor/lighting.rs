//! Ground lamps from map Structures light rules.
//!
//! Texture cache is keyed by quantized RGB. Blit uses dst±src*dst with finite
//! clamps, viewport clip only (never HUD strip), and no per-pixel heap alloc.

use crate::canvas::{Canvas, Image};
use crate::terrain::Terrain;
use std::collections::HashMap;

const VIEW_W: i32 = 1112;
const VIEW_H: i32 = 960;
const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
const HALF_W: f64 = 30.0;
const HALF_H: f64 = 15.0;
/// Leptons per map cell.
pub const CELL_LEPTONS: f64 = 256.0;
const LAMP_TEX: usize = 32;
const LAMP_RADIUS: f64 = 16.0;

/// One placed ground lamp (pre-resolved texture index).
#[derive(Clone, Debug)]
pub struct Lamp {
    pub rx: f64,
    pub ry: f64,
    /// LightVisibility leptons (radius of the ground plane half-extent).
    pub visibility: f64,
    pub tex: usize,
    pub positive: bool,
}

/// Cached lamp sheets plus placed lamps.
#[derive(Clone, Debug, Default)]
pub struct Lamps {
    pub items: Vec<Lamp>,
    pub textures: Vec<Image>,
    tex_keys: HashMap<u32, usize>,
}

impl Lamps {
    /// Register a lamp from rules fields at foundation center `(rx, ry)`.
    /// No-ops when intensity is zero / non-finite or visibility is non-finite.
    pub fn push_from_rules(&mut self, rules: &HashMap<String, String>, rx: f64, ry: f64) {
        let intensity = rules_f64(rules, "LightIntensity").unwrap_or(0.0);
        if !intensity.is_finite() || intensity == 0.0 {
            return;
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
                        return;
                    };
                    if !v.is_finite() || v <= 0.0 {
                        return;
                    }
                    v
                }
            }
        };
        let red = rules_f64(rules, "LightRedTint").unwrap_or(1.0);
        let green = rules_f64(rules, "LightGreenTint").unwrap_or(1.0);
        let blue = rules_f64(rules, "LightBlueTint").unwrap_or(1.0);
        if !red.is_finite() || !green.is_finite() || !blue.is_finite() {
            return;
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
        self.items.push(Lamp {
            rx,
            ry,
            visibility,
            tex,
            positive: intensity > 0.0,
        });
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

/// Project lamps onto the battlefield viewport; never writes `x >= VIEW_W`.
pub fn draw_lamps(lamps: &Lamps, c: &mut Canvas, land: &Terrain, cam: (i32, i32)) {
    if lamps.items.is_empty() {
        return;
    }
    for lamp in &lamps.items {
        let Some(tex) = lamps.textures.get(lamp.tex) else {
            continue;
        };
        blit_lamp(c, land, cam, lamp, tex);
    }
}

fn blit_lamp(c: &mut Canvas, land: &Terrain, cam: (i32, i32), lamp: &Lamp, tex: &Image) {
    let (wx, wy) = project_flat(land, lamp.rx, lamp.ry);
    // i64 screen math avoids i32::MAX+1 wrap when visibility/extents are extreme.
    let cx = i64::from(wx) - i64::from(cam.0) + i64::from(ORIGIN_X);
    let cy = i64::from(wy) - i64::from(cam.1) + i64::from(ORIGIN_Y);
    let r_cells = lamp.visibility / CELL_LEPTONS;
    if !r_cells.is_finite() || r_cells <= 0.0 {
        return;
    }
    // Iso AABB of the ±r ground square (60/30 px per cell).
    let half_w_f = (60.0 * r_cells).ceil() + 1.0;
    let half_h_f = (30.0 * r_cells).ceil() + 1.0;
    if !half_w_f.is_finite() || !half_h_f.is_finite() || half_w_f <= 0.0 || half_h_f <= 0.0 {
        return;
    }
    let (x0, y0, x1, y1) = lamp_view_rect(cx, cy, half_w_f, half_h_f);
    // Distant / miss: do not walk the battle viewport for this lamp.
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let inv_span = 1.0 / (2.0 * lamp.visibility);
    if !inv_span.is_finite() {
        return;
    }
    let cw = c.w;
    for sy in y0..y1 {
        let row = sy as usize * cw * 4;
        for sx in x0..x1 {
            let dwx = f64::from(sx as i32 + cam.0 - ORIGIN_X - wx);
            let dwy = f64::from(sy as i32 + cam.1 - ORIGIN_Y - wy);
            let a = dwx / HALF_W;
            let b = dwy / HALF_H;
            let drx = (a + b) * 0.5;
            let dry = (b - a) * 0.5;
            let u = drx * CELL_LEPTONS * inv_span + 0.5;
            let v = dry * CELL_LEPTONS * inv_span + 0.5;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            // Half-open UV can still round to LAMP_TEX; saturate into the fixed sheet.
            let tx = ((u * f64::from(LAMP_TEX as i32)).floor() as usize).min(LAMP_TEX - 1);
            let ty = ((v * f64::from(LAMP_TEX as i32)).floor() as usize).min(LAMP_TEX - 1);
            let si = (ty * LAMP_TEX + tx) * 4;
            let sr = tex.pixels[si];
            let sg = tex.pixels[si + 1];
            let sb = tex.pixels[si + 2];
            if sr | sg | sb == 0 {
                continue;
            }
            let di = row + sx as usize * 4;
            let dst = &mut c.pixels[di..di + 4];
            blend_lamp(dst, sr, sg, sb, lamp.positive);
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

fn blend_lamp(dst: &mut [u8], sr: u8, sg: u8, sb: u8, positive: bool) {
    for (i, s) in [sr, sg, sb].into_iter().enumerate() {
        let sf = f64::from(s) / 255.0;
        let df = f64::from(dst[i]) / 255.0;
        let out = if positive { df + sf * df } else { df - sf * df };
        if !out.is_finite() {
            continue;
        }
        dst[i] = (out.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

fn project_flat(land: &Terrain, rx: f64, ry: f64) -> (i32, i32) {
    let x0 = rx.floor() as i32;
    let y0 = ry.floor() as i32;
    let fx = (rx - f64::from(x0)).clamp(0.0, 1.0);
    let fy = (ry - f64::from(y0)).clamp(0.0, 1.0);
    if fx == 0.0 && fy == 0.0 {
        return land.world(x0, y0);
    }
    let p00 = land.world(x0, y0);
    let p10 = land.world(x0 + 1, y0);
    let p01 = land.world(x0, y0 + 1);
    let p11 = land.world(x0 + 1, y0 + 1);
    let x = lerp(
        lerp(f64::from(p00.0), f64::from(p10.0), fx),
        lerp(f64::from(p01.0), f64::from(p11.0), fx),
        fy,
    );
    let y = lerp(
        lerp(f64::from(p00.1), f64::from(p10.1), fx),
        lerp(f64::from(p01.1), f64::from(p11.1), fx),
        fy,
    );
    (x.round() as i32, y.round() as i32)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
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

fn rules_get<'a>(rules: &'a HashMap<String, String>, key: &str) -> Option<&'a String> {
    if let Some(v) = rules.get(key) {
        return Some(v);
    }
    rules
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn rules_f64(rules: &HashMap<String, String>, key: &str) -> Option<f64> {
    let s = rules_get(rules, key)?.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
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
}
