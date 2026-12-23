//! Live sidebar radar plate: terrain cache, shroud, units, buildings, camera frame.


use rera21_assets::ini::Ini;
use rera21_match::battle::{Power, UnitDto};
use std::collections::HashMap;

use crate::canvas::{Canvas, Image};
use crate::terrain::Terrain;

/// Borrowed vision plane for shroud (avoids depending on a private DTO path).
#[derive(Clone, Copy)]
pub struct VisionSnap<'a> {
    pub width: i32,
    pub height: i32,
    pub revision: u32,
    pub bits: &'a [u8],
}

/// Battlefield view size used to project the camera frame onto the radar.
const VIEW_W: i32 = 1112;
const VIEW_H: i32 = 960;

const COLOR_OWN: [u8; 4] = [57, 252, 57, 255];
const COLOR_ENEMY: [u8; 4] = [252, 57, 57, 255];
const COLOR_NEUTRAL: [u8; 4] = [200, 200, 200, 255];
const COLOR_CAMERA: [u8; 4] = [230, 230, 200, 255];

const RADAR_TYPE_IDS: &[&str] = &["GAAIRC", "AMRADR", "GARADR", "NARADR", "NAPSIS", "YARADR"];

/// Cached shrouded radar plate keyed by vision revision / map size.
#[derive(Default)]
pub struct RadarShroudCache {
    revision: u32,
    width: i32,
    height: i32,
    image: Option<Image>,
    /// Decoded explored plane retained with the shrouded plate (no per-frame alloc).
    explored: ExploredBits,
}

impl RadarShroudCache {
    /// Clear when the HUD / battle is rebuilt.
    pub fn clear(&mut self) {
        self.revision = 0;
        self.width = 0;
        self.height = 0;
        self.image = None;
        self.explored = ExploredBits::default();
    }
}

/// Fallback for snapshots without a session signal. Resolve each building type
/// once per ruleset, including explicit overrides for built-in types.
#[derive(Default)]
pub(super) struct RadarSources(HashMap<String, bool>);

impl RadarSources {
    pub fn online(&mut self, units: &[UnitDto], power: &Power, rules: &Ini) -> bool {
        power.output >= power.drain && units.iter().any(|unit| {
            if unit.side != 0 || unit.hp <= 0 || unit.kind != 2 {
                return false;
            }
            let Some(id) = unit.type_id.as_deref().map(str::trim) else { return false };
            if let Some(&enabled) = self.0.get(id) {
                return enabled;
            }
            let enabled = rules.get(id, "Radar").map_or_else(
                || RADAR_TYPE_IDS.iter().any(|r| r.eq_ignore_ascii_case(id)),
                |raw| {
                    let s = raw.trim();
                    s == "1" || s.eq_ignore_ascii_case("yes") || s.eq_ignore_ascii_case("true")
                },
            );
            self.0.insert(id.to_owned(), enabled);
            enabled
        })
    }
}

/// Minimap blip: neutral gray, then skirmish seat RGB, else campaign own/enemy.
#[cfg(test)]
pub fn radar_unit_rgba(side: u8, seat_colors: &[Option<u8>; 10]) -> [u8; 4] {
    seat_rgba(side, seat_colors, &crate::art::SeatPalette::default(), None)
}

pub(super) fn seat_rgba(
    side: u8, seat_colors: &[Option<u8>; 10], palette: &crate::art::SeatPalette, local: Option<[u8; 4]>,
) -> [u8; 4] {
    if side == 3 {
        return COLOR_NEUTRAL;
    }
    if let Some(idx) = seat_colors.get(usize::from(side)).copied().flatten() {
        return palette.0[usize::from(idx) % palette.0.len()];
    }
    if side == 0 { local.unwrap_or(COLOR_OWN) } else { COLOR_ENEMY }
}

/// Draw terrain (optionally shrouded), buildings, mobile units, and the camera frame.
#[allow(clippy::too_many_arguments)]
pub fn draw_radar_contents(
    c: &mut Canvas,
    mini: (i32, i32, i32, i32),
    land: &Terrain,
    units: &[UnitDto],
    seat_colors: &[Option<u8>; 10],
    palette: &crate::art::SeatPalette,
    local: Option<[u8; 4]>,
    owners: Option<(&rera21_match::battle::BattleSession, &crate::art::Art)>,
    vision: Option<VisionSnap<'_>>,
    cam: (i32, i32),
    rules: &Ini,
    shroud_cache: &mut RadarShroudCache,
    radar_live: bool,
) {
    if !radar_live {
        return;
    }
    let unit_color = |unit: &UnitDto| {
        if let Some(color) = owners.and_then(|(session, art)| art.campaign_dot(session, unit)) {
            return color;
        }
        seat_rgba(unit.side, seat_colors, palette, local)
    };
    let (mx, my, mw, mh) = mini;
    if mw <= 0 || mh <= 0 {
        return;
    }
    let (fox, foy, fw, fh) = land.radar_fit_rect(mw, mh);
    c.rect(mx, my, mw, mh, [0, 0, 0, 255]);
    let use_vision = match vision {
        Some(v) if v.width > 0 && v.height > 0 => {
            ensure_shrouded_radar(land, v, shroud_cache);
            let plate = shroud_cache.image.as_ref().expect("shroud plate");
            blit_radar_scaled(c, plate, mx + fox, my + foy, fw, fh);
            true
        }
        _ => {
            if shroud_cache.image.is_some() {
                shroud_cache.clear();
            }
            blit_radar_scaled(c, land.radar_image(), mx + fox, my + foy, fw, fh);
            false
        }
    };

    let explored = use_vision.then_some(&shroud_cache.explored);
    let (rw, rh) = land.radar_size();
    let scale = land.radar_scale();
    if rw <= 0 || rh <= 0 || fw <= 0 || fh <= 0 {
        return;
    }

    draw_camera_frame(c, mini, land, cam);
    // Buildings paint full footprints first; mobiles sit on top as 2×2.
    for unit in units {
        if unit.hp <= 0 || unit.kind != 2 {
            continue;
        }
        if !unit_visible_on_radar(unit, explored)
            || unit
                .type_id
                .as_deref()
                .and_then(|id| rules.get(id, "RadarInvisible"))
                .is_some_and(|v| {
                    v.eq_ignore_ascii_case("yes") || v == "1" || v.eq_ignore_ascii_case("true")
                })
        {
            continue;
        }
        let color = unit_color(unit);
        let (bw, bh) = building_footprint(unit, land, rules);
        for dy in 0..bh.max(1) {
            for dx in 0..bw.max(1) {
                let cx = unit.x.saturating_add(dx);
                let cy = unit.y.saturating_add(dy);
                let Some((px, py)) =
                    project_cell(land, scale, rw, rh, mx + fox, my + foy, fw, fh, cx, cy)
                else {
                    continue;
                };
                c.rect(px, py, 2, 2, color);
            }
        }
    }
    for unit in units {
        if unit.hp <= 0 || unit.kind == 2 {
            continue;
        }
        if !unit_visible_on_radar(unit, explored)
            || unit
                .type_id
                .as_deref()
                .and_then(|id| rules.get(id, "RadarInvisible"))
                .is_some_and(|v| {
                    v.eq_ignore_ascii_case("yes") || v == "1" || v.eq_ignore_ascii_case("true")
                })
        {
            continue;
        }
        let Some((px, py)) = project_cell(
            land,
            scale,
            rw,
            rh,
            mx + fox,
            my + foy,
            fw,
            fh,
            unit.x,
            unit.y,
        ) else {
            continue;
        };
        let color = unit_color(unit);
        c.rect(px, py, 2, 2, color);
    }
}

/// Project camera view corners onto the radar and outline the resulting AABB.
pub fn draw_camera_frame(
    c: &mut Canvas,
    mini: (i32, i32, i32, i32),
    land: &Terrain,
    cam: (i32, i32),
) {
    let (mx, my, mw, mh) = mini;
    let (rw, rh) = land.radar_size();
    if mw <= 0 || mh <= 0 || rw <= 0 || rh <= 0 {
        return;
    }
    let (fox, foy, fw, fh) = land.radar_fit_rect(mw, mh);
    if fw <= 0 || fh <= 0 {
        return;
    }
    let scale = land.radar_scale();
    if land.map.tiles.is_empty() {
        return;
    }
    // Project the full viewport, including corners outside the map. The packed
    // map origin is offset by the map width, with two radar samples per tile.
    let origin = land.map.width as f64;
    let x = |wx: i32| {
        ((f64::from(wx) / 30.0 + origin - 1.0) * scale * f64::from(fw) / f64::from(rw)).round()
            as i32
    };
    let y = |wy: i32| {
        ((f64::from(wy) / 15.0 - origin - 1.0) * scale * f64::from(fh) / f64::from(rh)).round()
            as i32
    };
    let (l, r) = (
        x(cam.0.saturating_sub(VIEW_W / 2)).max(0),
        x(cam.0.saturating_add(VIEW_W / 2)).min(fw - 1),
    );
    let (t, b) = (
        y(cam.1.saturating_sub(VIEW_H / 2)).max(0),
        y(cam.1.saturating_add(VIEW_H / 2)).min(fh - 1),
    );
    if l <= r && t <= b {
        c.outline(
            mx + fox + l,
            my + foy + t,
            r - l + 1,
            b - t + 1,
            COLOR_CAMERA,
        );
    }
}

fn project_cell(
    land: &Terrain,
    scale: f64,
    rw: i32,
    rh: i32,
    mx: i32,
    my: i32,
    mw: i32,
    mh: i32,
    rx: i32,
    ry: i32,
) -> Option<(i32, i32)> {
    let (dx, dy) = land.cell_dx_dy(rx, ry)?;
    if dx < 0 || dy < 0 {
        return None;
    }
    let ux = mx + ((dx as f64 * scale) as i32).saturating_mul(mw) / rw;
    let uy = my + ((dy as f64 * scale) as i32).saturating_mul(mh) / rh;
    Some((ux, uy))
}

fn unit_visible_on_radar(unit: &UnitDto, explored: Option<&ExploredBits>) -> bool {
    let Some(bits) = explored else {
        return true;
    };
    // Friendly / ally / neutral always show; hostile needs an explored anchor.
    if unit.side == 0 || unit.side == 2 || unit.side == 3 {
        return true;
    }
    bits.is_explored(unit.x, unit.y)
}

fn building_footprint(unit: &UnitDto, land: &Terrain, rules: &Ini) -> (i32, i32) {
    if let Some(sz) = land.site_size(unit.x, unit.y) {
        return sz;
    }
    let Some(tid) = unit.type_id.as_deref() else {
        return (1, 1);
    };
    let id = normalize_type_id(tid);
    if let Some(raw) = rules
        .get(&id, "Foundation")
        .or_else(|| rules.get(tid, "Foundation"))
    {
        if let Some(fh) = parse_foundation(raw) {
            return fh;
        }
    }
    known_building_foundation(&id)
}

fn parse_foundation(text: &str) -> Option<(i32, i32)> {
    rera21_match::rules::parse_foundation_size(text)
}

fn known_building_foundation(type_id: &str) -> (i32, i32) {
    match type_id {
        "GACNST" | "NACNST" | "YACNST" => (4, 4),
        "GAPOWR" | "YAPOWR" => (2, 2),
        "NAPOWR" => (3, 2),
        "GAPILE" => (3, 2),
        "NAHAND" => (2, 2),
        "YABRCK" => (2, 3),
        "GAREFN" | "NAREFN" => (4, 3),
        "YAREFN" => (2, 2),
        "GAWEAP" | "NAWEAP" | "YAWEAP" => (5, 3),
        "GAYARD" | "NAYARD" | "YAYARD" => (4, 4),
        "GAAIRC" | "AMRADR" => (3, 2),
        "NARADR" | "GARADR" | "YARADR" | "NAPSIS" => (2, 2),
        "GATECH" | "YATECH" => (3, 2),
        "NATECH" => (3, 3),
        "GADEPT" | "NADEPT" | "YADEPT" => (3, 3),
        "YAPSYT" => (3, 3),
        "NANRCT" => (4, 4),
        "YAGRND" => (3, 3),
        _ => (1, 1),
    }
}

fn ensure_shrouded_radar<'a>(
    land: &'a Terrain,
    vision: VisionSnap<'_>,
    cache: &'a mut RadarShroudCache,
) -> &'a Image {
    let rev = vision.revision;
    let vw = vision.width;
    let vh = vision.height;
    if cache.image.is_some() && cache.revision == rev && cache.width == vw && cache.height == vh {
        return cache.image.as_ref().expect("checked is_some");
    }
    let src = land.radar_image();
    let rw = src.w as i32;
    let rh = src.h as i32;
    let scale = land.radar_scale();
    // Reuse the previous shroud buffer when the plate size matches.
    let mut out = cache
        .image
        .take()
        .filter(|img| img.w == src.w && img.h == src.h)
        .map(|img| img.pixels)
        .unwrap_or_else(|| vec![0u8; src.pixels.len()]);
    out.fill(0);
    if out.len() != src.pixels.len() {
        out.resize(src.pixels.len(), 0);
    }
    let bits = ExploredBits { width: vw, height: vh, bits: vision.bits.to_vec() };
    for tile in &land.map.tiles {
        if !bits.is_explored(tile.rx, tile.ry) {
            continue;
        }
        let x0 = ((tile.dx as f64 * scale) as i32).clamp(0, rw - 1);
        let x1 = (((tile.dx as f64 + 1.0) * scale) as i32).clamp(0, rw - 1);
        let y = ((tile.dy as f64 * scale) as i32).clamp(0, rh - 1);
        let x_end = x1.max(x0);
        for sx in x0..=x_end {
            let i = ((y as usize) * src.w + (sx as usize)) * 4;
            if i + 3 < src.pixels.len() && i + 3 < out.len() {
                out[i..i + 4].copy_from_slice(&src.pixels[i..i + 4]);
            }
        }
    }
    cache.revision = rev;
    cache.width = vw;
    cache.height = vh;
    cache.explored = bits;
    cache.image = Some(Image::new(src.w, src.h, out));
    cache.image.as_ref().expect("just inserted")
}

/// Nearest-neighbour stretch of the radar plate into a fitted inset rect.
///
/// Writes canvas pixels directly (no per-pixel `rect` / heap traffic).
fn blit_radar_scaled(c: &mut Canvas, src: &Image, mx: i32, my: i32, mw: i32, mh: i32) {
    if src.w == 0 || src.h == 0 || mw <= 0 || mh <= 0 {
        return;
    }
    let sw = src.w as i32;
    let sh = src.h as i32;
    let cw = c.w as i32;
    let ch = c.h as i32;
    let x0 = mx.max(0);
    let y0 = my.max(0);
    let x1 = (mx + mw).min(cw);
    let y1 = (my + mh).min(ch);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for py in y0..y1 {
        let src_y = (((py - my) as i64 * sh as i64) / mh as i64) as usize;
        if src_y >= src.h {
            continue;
        }
        let src_row = src_y * src.w;
        let dst_row = (py as usize) * c.w;
        for px in x0..x1 {
            let src_x = (((px - mx) as i64 * sw as i64) / mw as i64) as usize;
            if src_x >= src.w {
                continue;
            }
            let si = (src_row + src_x) * 4;
            let di = (dst_row + px as usize) * 4;
            if si + 3 >= src.pixels.len() || di + 3 >= c.pixels.len() {
                continue;
            }
            if src.pixels[si + 3] == 0 {
                c.pixels[di] = 0;
                c.pixels[di + 1] = 0;
                c.pixels[di + 2] = 0;
                c.pixels[di + 3] = 255;
            } else {
                c.pixels[di..di + 4].copy_from_slice(&src.pixels[si..si + 4]);
            }
        }
    }
}

fn normalize_type_id(type_id: &str) -> String {
    type_id.trim().to_ascii_uppercase()
}

/// Cached row-major LSB-first explored plane.
#[derive(Clone, Default)]
struct ExploredBits {
    width: i32,
    height: i32,
    bits: Vec<u8>,
}

impl ExploredBits {
    fn is_explored(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        let w = usize::try_from(self.width).unwrap_or(0);
        if w == 0 {
            return false;
        }
        let i = (y as usize).saturating_mul(w).saturating_add(x as usize);
        let byte = i / 8;
        let bit = i % 8;
        self.bits.get(byte).is_some_and(|b| b & (1 << bit) != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seat_radar_uses_the_resolved_rule_and_preserves_named_mission_paint() {
        let rules = Ini::parse(b"[Colors]\nDarkGreen=81,200,210\nDarkSky=131,200,230\n").unwrap();
        let palette = crate::art::SeatPalette::resolve(&rules);
        let mut seats = [None; 10];
        let local = [53, 191, 115, 255];
        assert_eq!(seat_rgba(0, &seats, &palette, Some(local)), local);
        seats[0] = Some(2);
        seats[4] = Some(6);
        assert_eq!(seat_rgba(0, &seats, &palette, None), palette.0[2]);
        assert_ne!(seat_rgba(0, &seats, &palette, None), local);
        assert_eq!(seat_rgba(4, &seats, &palette, None), palette.0[6]);
        assert_eq!(seat_rgba(3, &seats, &palette, None), COLOR_NEUTRAL);
    }

    #[test]
    fn radar_unit_rgba_neutral_seat_and_campaign() {
        let mut seats = [None; 10];
        assert_eq!(radar_unit_rgba(1, &seats), COLOR_ENEMY);
        assert_eq!(radar_unit_rgba(3, &seats), COLOR_NEUTRAL);
        assert_eq!(radar_unit_rgba(0, &seats), COLOR_OWN);
        seats[4] = Some(2);
        let rgb = crate::art::PLAYER_COLORS[2];
        assert_eq!(
            radar_unit_rgba(4, &seats),
            [rgb[0], rgb[1], rgb[2], 255]
        );
        let campaign = [None; 10];
        assert_eq!(radar_unit_rgba(0, &campaign), COLOR_OWN);
        assert_eq!(radar_unit_rgba(1, &campaign), COLOR_ENEMY);
        assert_eq!(radar_unit_rgba(3, &campaign), COLOR_NEUTRAL);
    }

    #[test]
    fn shroud_cache_keeps_unexplored_black_and_copies_explored() {
        let land = crate::terrain::test_terrain_with_map(
            8,
            8,
            [0, 0, 8, 8],
            vec![(6, 6, 0, 0), (5, 5, 0, 9)],
        );
        let src = land.radar_image();
        assert!(src.w > 0 && src.h > 0);
        // Explore only (6,6). Pack bits: cell index = 6 + 6*8 = 54 → byte 6 bit 6.
        let mut bits = vec![0u8; 8];
        bits[6] |= 1 << 6;
        let vision = VisionSnap {
            width: 8,
            height: 8,
            revision: 1,
            bits: &bits,
        };
        let mut cache = RadarShroudCache::default();
        let (dx, dy) = land.cell_dx_dy(6, 6).expect("explored cell");
        let scale = land.radar_scale();
        let x = ((dx as f64 * scale) as i32).clamp(0, src.w as i32 - 1) as usize;
        let y = ((dy as f64 * scale) as i32).clamp(0, src.h as i32 - 1) as usize;
        let (dx2, dy2) = land.cell_dx_dy(5, 5).expect("other cell");
        let x2 = ((dx2 as f64 * scale) as i32).clamp(0, src.w as i32 - 1) as usize;
        let y2 = ((dy2 as f64 * scale) as i32).clamp(0, src.h as i32 - 1) as usize;
        let len = {
            let shrouded = ensure_shrouded_radar(&land, vision, &mut cache);
            let i = (y * shrouded.w + x) * 4;
            assert_eq!(&shrouded.pixels[i..i + 3], &src.pixels[i..i + 3]);
            // Unexplored (5,5) must stay black on the shrouded plate.
            let j = (y2 * shrouded.w + x2) * 4;
            assert_eq!(&shrouded.pixels[j..j + 3], &[0, 0, 0]);
            shrouded.pixels.len()
        };
        // Same revision hits the cache without rebuilding.
        let again = ensure_shrouded_radar(&land, vision, &mut cache);
        assert_eq!(again.pixels.len(), len);
        assert_eq!(cache.revision, 1);
    }

    #[test]
    fn radar_offline_gate_requires_power_and_building() {
        let rules = Ini::default();
        let unit = UnitDto {
            id: 1,
            side: 0,
            kind: 2,
            x: 0,
            y: 0,
            hp: 800,
            type_id: Some("GAAIRC".into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        };
        assert!(!RadarSources::default().online(
            &[unit.clone()],
            &Power {
                output: 10,
                drain: 50
            },
            &rules
        ));
        assert!(RadarSources::default().online(
            std::slice::from_ref(&unit),
            &Power {
                output: 200,
                drain: 50
            },
            &rules
        ));
        let rules = Ini::parse(b"[GAAIRC]\nRadar=no\n[Custom]\nRadar=Yes\n").unwrap();
        let mut sources = RadarSources::default();
        let mut unit = unit;
        let power = Power { output: 50, drain: 50 };
        assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
        unit.type_id = Some("Custom".into());
        assert!(sources.online(std::slice::from_ref(&unit), &power, &rules));
        unit.kind = 1;
        assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
        unit.kind = 2;
        unit.side = 1;
        assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
        unit.side = 0;
        unit.hp = 0;
        assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
        assert!(!RadarSources::default().online(
            &[],
            &Power {
                output: 200,
                drain: 50
            },
            &rules
        ));
    }

    #[test]
    fn camera_frame_outlines_when_pick_resolves() {
        let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], {
            let mut cells = Vec::new();
            for y in 0..8 {
                for x in 0..8 {
                    cells.push((x, y, 0u8, 0u8));
                }
            }
            cells
        });
        let mut c = Canvas::new();
        let mini = (10, 10, 80, 80);
        let cam = land.world(4, 4);
        draw_camera_frame(&mut c, mini, &land, cam);
        // At least one camera-outline pixel must differ from the cleared canvas.
        let mut hit = false;
        for y in mini.1..mini.1 + mini.3 {
            for x in mini.0..mini.0 + mini.2 {
                let i = ((y as usize) * c.w + (x as usize)) * 4;
                if c.pixels[i..i + 3] != [0, 0, 0] {
                    hit = true;
                    break;
                }
            }
            if hit {
                break;
            }
        }
        assert!(hit, "camera frame must paint inside the minimap inset");
    }

    #[test]
    fn building_footprint_reads_rules_and_known_table() {
        let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(4, 4, 0, 0)]);
        let unit = UnitDto {
            id: 1,
            side: 0,
            kind: 2,
            x: 4,
            y: 4,
            hp: 800,
            type_id: Some("GACNST".into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        };
        assert_eq!(building_footprint(&unit, &land, &Ini::default()), (4, 4));
        let rules = Ini::parse(b"[GAPOWR]\nFoundation=2x2\n").expect("ini");
        let power = UnitDto {
            type_id: Some("GAPOWR".into()),
            ..unit
        };
        assert_eq!(building_footprint(&power, &land, &rules), (2, 2));
    }

    #[test]
    fn blit_aspect_fit_letterboxes_and_keeps_black_gutters() {
        let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(6, 6, 0, 0)]);
        let (rw, rh) = land.radar_size();
        assert!(rw > 0 && rh > 0);
        // Wide inset relative to a non-square plate → horizontal letterbox.
        let mini = (10, 20, 120, 40);
        let (fox, foy, fw, fh) = land.radar_fit_rect(mini.2, mini.3);
        assert!(fw > 0 && fh > 0);
        assert!(fox >= 0 && foy >= 0);
        assert!(fox + fw <= mini.2);
        assert!(foy + fh <= mini.3);
        let mut c = Canvas::new();
        blit_radar_scaled(
            &mut c,
            land.radar_image(),
            mini.0 + fox,
            mini.1 + foy,
            fw,
            fh,
        );
        // Gutter outside the fitted rect stays cleared (black/zero).
        if fox > 0 {
            let gx = mini.0;
            let gy = mini.1 + fh / 2;
            let i = ((gy as usize) * c.w + (gx as usize)) * 4;
            assert_eq!(&c.pixels[i..i + 3], &[0, 0, 0]);
        }
    }

    #[test]
    fn shroud_cache_reuses_buffer_on_same_revision() {
        let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(6, 6, 0, 0)]);
        let mut bits = vec![0u8; 8];
        bits[6] |= 1 << 6;
        let vision = VisionSnap {
            width: 8,
            height: 8,
            revision: 3,
            bits: &bits,
        };
        let mut cache = RadarShroudCache::default();
        let ptr1 = {
            let img = ensure_shrouded_radar(&land, vision, &mut cache);
            img.pixels.as_ptr()
        };
        let ptr2 = {
            let img = ensure_shrouded_radar(&land, vision, &mut cache);
            img.pixels.as_ptr()
        };
        assert_eq!(ptr1, ptr2, "same revision must reuse the plate buffer");
        assert_eq!(cache.explored.width, 8);
        assert!(cache.explored.is_explored(6, 6));
    }
}
