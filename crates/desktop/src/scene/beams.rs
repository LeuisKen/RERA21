//! Retained radiation waves and straight optical pulses.
//!
//! State lives on [`crate::art::BeamBag`] per battle `Art` — no process-global bag.
//! Muzzle origin uses fire-time weapon slot + yaw32 with Art Primary/SecondaryFireFLH.

use rera21_match::battle::{LaserDto, ShotDto, UnitDto};

use crate::art::{
    Art, BEAM_LIFE_TICKS, BeamBag, BeamEntry, beam_amplitude, beam_for_each_wave_point,
    beam_muzzle_world3, beam_world3_to_iso,
};
use crate::canvas::Canvas;
use crate::terrain::Terrain;

use super::{Snapshot, VIEW_H, VIEW_W, draw_line, in_battlefield, world_to_screen};

/// Max screen pad for wave lift (lepton amp → iso wy).
const WAVE_VIEW_PAD: i32 = 48;

/// Ingest `beam: Some(rgb)` shots into this battle's bag, then paint.
pub(super) fn sync_and_draw(
    c: &mut Canvas,
    land: &Terrain,
    cam: (i32, i32),
    snap: &Snapshot<'_>,
    art: &mut Art,
) {
    retain(art, land, snap);
    for beam in art.beams.entries.iter().filter(|b| b.laser.is_some()) {
        draw_one(c, land, cam, beam, snap.tick);
    }
    art.paint_trails(c, cam, snap.tick);
    for beam in art.beams.entries.iter().filter(|b| b.laser.is_none()) {
        draw_one(c, land, cam, beam, snap.tick);
    }
}

/// Fast-forward mid-batch retain: admit beams without painting.
pub(super) fn retain(art: &mut Art, land: &Terrain, snap: &Snapshot<'_>) {
    if !begin_tick(&mut art.beams, snap.tick) {
        return;
    }
    for shot in snap.shots {
        if shot.beam.is_none() || snap.tick.wrapping_sub(shot.tick) >= lifetime(shot.laser) {
            continue;
        }
        let (ox, oy, oz) = match shot.laser {
            Some(LaserDto {
                reflected: true, ..
            }) => (0, 0, 0),
            Some(LaserDto {
                support_height: Some(height),
                ..
            }) => (-128, i32::from(height), -128),
            _ if shot.projectile_position.is_some() => {
                let [x, y, z] = shot.projectile_position.unwrap();
                let level = i32::from(land.z_at(shot.x, shot.y)) + i32::from(shot.source_lift);
                (x - shot.x * 256, z - level * 104, y - shot.y * 256)
            }
            _ => muzzle_delta_for(art, snap.units, shot),
        };
        let dx = (ox + 128).div_euclid(256);
        let dy = (oz + 128).div_euclid(256);
        if shot.laser.is_none()
            && (dx != 0 || dy != 0)
            && land.cell_dx_dy(shot.x + dx, shot.y + dy).is_none()
        {
            push_beam(&mut art.beams, shot, 0, 0, 0);
        } else {
            push_beam(&mut art.beams, shot, ox, oy, oz);
        }
        if let Some(side) = shot.laser.and_then(|laser| laser.house) {
            let color = art.beam_house_rgb(side);
            if let Some(entry) = art.beams.entries.last_mut() {
                entry.color = color;
            }
        }
    }
}

/// The same snapshot may be presented more than once, including tick zero.
fn begin_tick(bag: &mut BeamBag, now: u32) -> bool {
    match bag.synced_tick {
        Some(tick) if tick == now => return false,
        Some(tick) if tick > now => bag.clear(),
        _ => expire(bag, now),
    }
    bag.synced_tick = Some(now);
    true
}

/// Fire-time muzzle lepton delta from Art FLH + shot slot/yaw. No type → feet (0,0,0).
pub(super) fn muzzle_delta_for(
    art: &mut Art,
    units: &[UnitDto],
    shot: &ShotDto,
) -> (i32, i32, i32) {
    let Some(unit) = super::unit_by_id(units, shot.from).filter(|_| shot.from != 0) else {
        return (0, 0, 0);
    };
    let Some(type_id) = unit
        .type_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (0, 0, 0);
    };
    let mount = art.beam_mount(type_id);
    let slot = usize::from(shot.slot != 0);
    let fixed =
        mount.fixed_pixels[slot].filter(|_| unit.kind == super::KIND_BASE && shot.laser.is_some());
    let (forward, lateral, vertical) = match (mount.sockets[slot], fixed) {
        (Some(flh), _) => flh,
        (None, Some(_)) => (0, 0, 0),
        (None, None) => return (0, 0, 0),
    };
    let gun = rera21_match::battle::GunMount {
        flh: [forward as i16, lateral as i16, vertical as i16],
        pivot: mount.turret as i16,
        building: unit.kind == super::KIND_BASE,
        turret_xy: mount.turret_xy,
        ..Default::default()
    };
    let [mut x, mut y, height] = gun.offset(shot.yaw32, shot.hull_yaw32);
    if let Some([sx, sy]) = fixed {
        // A fixed building's screen correction is applied after FLH. Invert
        // the 60x30 tile projection once so the correction never rotates.
        let (sx, sy) = (i32::from(sx), i32::from(sy));
        x += (2 * sy + sx) * 128 / 30;
        y += (2 * sy - sx) * 128 / 30;
    }
    (x, height, y)
}

/// Admit without scanning the bag (caller gates redraw via `synced_tick`).
fn push_beam(bag: &mut BeamBag, shot: &ShotDto, ox: i32, oy: i32, oz: i32) {
    let Some(color) = shot.beam else {
        return;
    };
    bag.entries.push(BeamEntry {
        laser: shot.laser,
        source_air_height: shot.source_air_height,
        target_air_height: shot.target_air_height,
        from: shot.from,
        to: shot.to,
        fire_tick: shot.tick,
        source_lift: shot.source_lift,
        target_lift: shot.target_lift,
        x: shot.x,
        y: shot.y,
        tx: shot.tx,
        ty: shot.ty,
        ox,
        oy,
        oz,
        color,
    });
}

fn lifetime(laser: Option<LaserDto>) -> u32 {
    laser.map_or(BEAM_LIFE_TICKS, |s| u32::from(s.duration))
}

fn expire(bag: &mut BeamBag, now: u32) {
    bag.entries
        .retain(|beam| now.wrapping_sub(beam.fire_tick) < lifetime(beam.laser));
}

fn draw_one(c: &mut Canvas, land: &Terrain, cam: (i32, i32), beam: &BeamEntry, now: u32) {
    let src_z = land.z_at(beam.x, beam.y).saturating_add(beam.source_lift);
    let dst_z = land.z_at(beam.tx, beam.ty).saturating_add(beam.target_lift);
    let mut source = beam_muzzle_world3(beam.x, beam.y, src_z, beam.ox, beam.oy, beam.oz);
    let support = beam.laser.and_then(|s| s.support_height);
    let corner = if support.is_some() { -128 } else { 0 };
    let mut target = beam_muzzle_world3(
        beam.tx,
        beam.ty,
        dst_z,
        corner,
        i32::from(support.unwrap_or(0)),
        corner,
    );
    source.1 += f64::from(beam.source_air_height) + f64::from(land.rise(beam.x,beam.y,0,0));
    target.1 += f64::from(beam.target_air_height) + f64::from(land.rise(beam.tx,beam.ty,0,0));
    let src_iso = beam_world3_to_iso(source.0, source.1, source.2);
    let dst_iso = beam_world3_to_iso(target.0, target.1, target.2);
    let src_scr = world_to_screen(cam, src_iso);
    let dst_scr = world_to_screen(cam, dst_iso);
    if !segment_may_show(src_scr, dst_scr) {
        return;
    }

    let elapsed = now.saturating_sub(beam.fire_tick);
    if let Some(laser) = beam.laser {
        draw_laser(c, src_scr, dst_scr, beam.color, laser, elapsed);
        return;
    }
    let amplitude = beam_amplitude(elapsed);
    // Flat foot endpoints (zero FLH) must match `Terrain::world`.
    if beam.ox == 0 && beam.oy == 0 && beam.oz == 0 && beam.source_air_height == 0 {
        debug_assert_eq!(src_iso, land.world_lifted(beam.x, beam.y, beam.source_lift));
    }
    if beam.target_air_height == 0 {
        debug_assert_eq!(
            dst_iso,
            land.world_lifted(beam.tx, beam.ty, beam.target_lift)
        );
    }

    let color = [beam.color[0], beam.color[1], beam.color[2], 255];
    let mut prev: Option<(i32, i32)> = None;
    beam_for_each_wave_point(source, target, amplitude, |x, y, z| {
        let screen = world_to_screen(cam, beam_world3_to_iso(x, y, z));
        if let Some((px, py)) = prev {
            if in_battlefield(px, py)
                || in_battlefield(screen.0, screen.1)
                || segment_may_show((px, py), screen)
            {
                draw_line(c, px, py, screen.0, screen.1, color);
            }
        }
        prev = Some(screen);
    });
}

/// The capture link flashes on acquisition. The owner colour and a white
/// highlight travel along the arc while either end remains selected.
pub(super) fn draw_control(c: &mut Canvas, a: (i32, i32), b: (i32, i32), rgb: [u8; 3], age: u32) {
    if a == b { return; }
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let lift = ((i64::from(dx).pow(2) + i64::from(dy).pow(2)).isqrt() / 2) as i32;
    if !segment_may_show((a.0, a.1 - lift), b) && !segment_may_show(a, (b.0, b.1 - lift)) {
        return;
    }
    let mut last = a;
    for i in 1..=64 {
        let point = (a.0 + dx * i / 64, a.1 + dy * i / 64 - lift * i * (64 - i) / 1024);
        let pulse = (i as u32).wrapping_sub(age) & 63;
        let k = pulse.abs_diff(32);
        let [r,g,b] = rgb.map(|v| (u32::from(v) + (255-u32::from(v))*k/32) as u8);
        draw_line(c, last.0, last.1, point.0, point.1, [r,g,b,255]);
        last = point;
    }
}

/// An energized magnetic field has a luminous band between its moving
/// endpoints. The wave is sampled across its width, never in the simulation.
pub(super) fn draw_field(c: &mut Canvas, a: (i32, i32), b: (i32, i32), rgb: [u8; 3], age: u32) {
    if !segment_may_show(a, b) || a == b { return; }
    let steep = a.0.abs_diff(b.0) < a.1.abs_diff(b.1);
    let axes = |(x,y)| if steep { (y,x) } else { (x,y) };
    let (mut start, mut end) = (axes(a), axes(b));
    if start.0 > end.0 { core::mem::swap(&mut start, &mut end); }
    let (w,h) = axes((VIEW_W.min(c.w as i32), VIEW_H.min(c.h as i32)));
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let radius = 1 + (beam_amplitude(age) * 15.0 / 208.0).round() as i32;
    for x in start.0.max(0)..=end.0.min(w - 1) {
        let center = start.1 + (dy * (x-start.0) + dx / 2).div_euclid(dx);
        for y in (center-radius).max(0)..=(center+radius).min(h-1) {
            let (sx,sy) = axes((x,y));
            let i = (sy as usize * c.w + sx as usize) * 4;
            let phi = (age.wrapping_add(x as u32) ^ y as u32) & 7;
            let alpha = (160 + (radius-center.abs_diff(y) as i32) * 15) as u32 + phi * 5;
            for (dst, src) in c.pixels[i..i+3].iter_mut().zip(rgb) {
                *dst = ((u32::from(*dst) * (255 - alpha) + u32::from(src) * alpha) / 255) as u8;
            }
        }
    }
}

/// Sample only a narrow band along the dominant axis. Additive falloff
/// keeps terrain detail and lets rays brighten where they overlap.
fn draw_laser(
    c: &mut Canvas,
    a: (i32, i32),
    b: (i32, i32),
    rgb: [u8; 3],
    laser: LaserDto,
    elapsed: u32,
) {
    let duration = u32::from(laser.duration);
    if elapsed >= duration || a == b {
        return;
    }
    let steep = a.0.abs_diff(b.0) < a.1.abs_diff(b.1);
    let axes = |(x, y)| if steep { (y, x) } else { (x, y) };
    let (mut start, mut end) = (axes(a), axes(b));
    if end.0 < start.0 {
        core::mem::swap(&mut start, &mut end);
    }
    let (width, height) = axes((VIEW_W.min(c.w as i32), VIEW_H.min(c.h as i32)));
    let dx = i64::from(end.0 - start.0);
    let dy = i64::from(end.1 - start.1);
    let radius = i32::from(laser.width.max(1));
    let core = radius.saturating_sub(3).max(0);
    let light = rgb.map(|v| (u32::from(v) * (duration - elapsed) / duration) as u16);
    for x in start.0.max(0)..=end.0.min(width - 1) {
        let center = start.1 + (dy * i64::from(x - start.0) + dx / 2).div_euclid(dx) as i32;
        for y in (center - radius).max(0)..=(center + radius).min(height - 1) {
            let distance = (center - y).abs();
            let falloff = (distance - core).clamp(0, 8);
            let (sx, sy) = axes((x, y));
            let i = (sy as usize * c.w + sx as usize) * 4;
            let pixel = &mut c.pixels[i..i + 3];
            let mut sum = [0; 3];
            let mut peak = 0;
            for channel in 0..3 {
                // The halo loses half its light at each pixel. A focused
                // pulse carries an additional bright central band.
                let value = light[channel];
                let extra = if distance < core { value * 3 / 4 } else { 0 };
                sum[channel] = u16::from(pixel[channel]) + (value >> falloff) + extra;
                peak = peak.max(sum[channel]);
            }
            // Saturated channels lift neighbouring components towards white.
            let spill = peak.saturating_sub(255) / 2;
            for (channel, value) in pixel.iter_mut().zip(sum) {
                *channel = (value + spill).min(255) as u8;
            }
        }
    }
}

fn segment_may_show(a: (i32, i32), b: (i32, i32)) -> bool {
    let min_x = a.0.min(b.0) - WAVE_VIEW_PAD;
    let max_x = a.0.max(b.0) + WAVE_VIEW_PAD;
    let min_y = a.1.min(b.1) - WAVE_VIEW_PAD;
    let max_y = a.1.max(b.1) + WAVE_VIEW_PAD;
    max_x >= 0 && min_x < VIEW_W && max_y >= 0 && min_y < VIEW_H
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::art::{BEAM_LEPTONS_PER_TILE, beam_trunc1};
    use crate::canvas::Canvas;
    use rera21_assets::ini::Ini;

    fn shot_beam(tick: u32, from: u32, color: [u8; 3]) -> ShotDto {
        ShotDto {
            laser: None,
            from,
            to: from + 1,
            x: 1,
            y: 1,
            tx: 4,
            ty: 1,
            tick,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: Some(color),
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        }
    }

    fn shot_tracer(tick: u32) -> ShotDto {
        ShotDto {
            laser: None,
            from: 9,
            to: 10,
            x: 0,
            y: 0,
            tx: 1,
            ty: 0,
            tick,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: None,
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        }
    }

    fn unit(id: u32, type_id: Option<&str>) -> UnitDto {
        UnitDto {
            id,
            side: 0,
            kind: 0,
            x: 1,
            y: 1,
            hp: 100,
            type_id: type_id.map(str::to_string),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    #[test]
    fn retain_expire_and_rewind() {
        let mut bag = BeamBag::default();
        let a = shot_beam(10, 1, [0, 255, 0]);
        push_beam(&mut bag, &a, 0, 0, 0);
        push_beam(&mut bag, &shot_tracer(10), 0, 0, 0);
        assert_eq!(bag.len(), 1);

        expire(&mut bag, 10 + BEAM_LIFE_TICKS - 1);
        assert_eq!(bag.len(), 1);
        expire(&mut bag, 10 + BEAM_LIFE_TICKS);
        assert_eq!(bag.len(), 0);

        push_beam(&mut bag, &shot_beam(20, 2, [255, 0, 0]), 0, 0, 0);
        assert!(begin_tick(&mut bag, 20));
        assert_eq!(bag.len(), 1);
        assert!(begin_tick(&mut bag, 0));
        assert_eq!(bag.len(), 0);
        assert!(!begin_tick(&mut bag, 0));
        assert!(begin_tick(&mut BeamBag::default(), 0));
    }

    #[test]
    fn optical_pulse_fades_additively_and_clips_at_the_sidebar() {
        let mut c = Canvas::new();
        let ray = LaserDto {
            duration: 10,
            width: 3,
            ..LaserDto::default()
        };
        let x = VIEW_W - 2;
        let offset = |x: i32, y: i32| (y as usize * 1280 + x as usize) * 4;
        let center = offset(x, 20);
        let edge = offset(x, 21);
        for (elapsed, green) in [(0, 255), (5, 180), (10, 80)] {
            c.clear([20, 80, 0, 255]);
            draw_laser(
                &mut c,
                (x - 4, 20),
                (x + 12, 20),
                [0, 200, 80],
                ray,
                elapsed,
            );
            assert_eq!(c.pixels[center + 1], green);
            assert_eq!(c.pixels[center], if elapsed == 0 { 32 } else { 20 });
            assert_eq!(c.pixels[offset(VIEW_W, 20) + 1], 80);
            if elapsed < 10 {
                assert!(c.pixels[edge + 1] > 80 && c.pixels[edge + 1] < green);
            }
        }
    }

    #[test]
    fn optical_halo_is_symmetric_and_boosted_only_in_the_core() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        let mut ray = LaserDto {
            duration: 15,
            width: 3,
            ..LaserDto::default()
        };
        draw_laser(&mut c, (10, 10), (30, 30), [0, 192, 64], ray, 0);
        let green = |c: &Canvas, x: usize, y: usize| c.pixels[(y * c.w + x) * 4 + 1];
        for (n, value) in [192, 96, 48, 24, 0].into_iter().enumerate() {
            assert_eq!(green(&c, 20, 20 - n), value);
            assert_eq!(green(&c, 20, 20 + n), value);
        }
        ray.width = 5;
        draw_laser(&mut c, (40, 10), (40, 30), [0, 192, 64], ray, 0);
        assert_eq!(green(&c, 40, 20), 255);
        assert_eq!(green(&c, 42, 20), 192);
        assert_eq!(green(&c, 45, 20), 24);
        assert_eq!(green(&c, 46, 20), 0);
    }

    #[test]
    fn fixed_building_pixels_apply_per_socket_after_flh_only_for_optics() {
        let mut art = Art::bare_beams_with_art_ini(Ini::parse(
            b"[POST]\nPrimaryFireFLH=0,0,378\nPrimaryFirePixelOffset=0,-4\nSecondaryFirePixelOffset=15,0\n"
        ).unwrap());
        let mut source = unit(1, Some("POST"));
        source.kind = super::super::KIND_BASE;
        let mut shot = shot_beam(1, 1, [0, 200, 100]);
        let units = [source];
        assert_eq!(muzzle_delta_for(&mut art, &units, &shot), (-128, 378, -128));
        shot.laser = Some(LaserDto::default());
        let (x, y, z) = muzzle_delta_for(&mut art, &units, &shot);
        assert_eq!(beam_world3_to_iso(x.into(), y.into(), z.into()), (0, -73));
        shot.slot = 1;
        let (x, y, z) = muzzle_delta_for(&mut art, &units, &shot);
        assert_eq!(beam_world3_to_iso(x.into(), y.into(), z.into()), (15, -15));
    }

    #[test]
    fn optical_and_wave_beams_expire_independently() {
        let mut bag = BeamBag::default();
        let mut ray = shot_beam(8, 1, [255, 0, 0]);
        ray.laser = Some(LaserDto {
            duration: 4,
            width: 2,
            ..LaserDto::default()
        });
        ray.source_air_height = 79;
        ray.target_air_height = 281;
        push_beam(&mut bag, &ray, 0, 0, 0);
        push_beam(&mut bag, &shot_beam(8, 2, [0, 255, 0]), 0, 0, 0);
        expire(&mut bag, 11);
        assert_eq!(bag.len(), 2);
        assert_eq!(
            (
                bag.entries[0].source_air_height,
                bag.entries[0].target_air_height
            ),
            (79, 281)
        );
        expire(&mut bag, 12);
        assert_eq!(bag.len(), 1);
        assert!(bag.entries[0].laser.is_none());
    }

    #[test]
    fn bag_grows_with_active_events() {
        let mut bag = BeamBag::default();
        let n = 512;
        for i in 0..(n as u32) {
            push_beam(&mut bag, &shot_beam(5, i, [1, 2, 3]), 0, 0, 0);
        }
        assert_eq!(bag.len(), n);
        assert!(bag.entries.capacity() >= n);
    }

    #[test]
    fn expire_before_ingest_drops_stale_then_keeps_new() {
        let mut bag = BeamBag::default();
        push_beam(&mut bag, &shot_beam(1, 1, [9, 9, 9]), 0, 0, 0);
        assert_eq!(bag.len(), 1);
        expire(&mut bag, 1 + BEAM_LIFE_TICKS);
        assert_eq!(bag.len(), 0);
        push_beam(&mut bag, &shot_beam(20, 2, [1, 2, 3]), 0, 0, 0);
        assert_eq!(bag.len(), 1);
        assert_eq!(bag.entries[0].fire_tick, 20);
    }

    #[test]
    fn two_bags_stay_isolated() {
        let mut a = BeamBag::default();
        let mut b = BeamBag::default();
        push_beam(&mut a, &shot_beam(3, 1, [0, 255, 0]), 0, 0, 0);
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 0);
        push_beam(&mut b, &shot_beam(7, 2, [255, 0, 0]), 0, 0, 0);
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 1);
        assert_eq!(a.entries[0].color, [0, 255, 0]);
        assert_eq!(b.entries[0].color, [255, 0, 0]);
        a.clear();
        assert_eq!(a.len(), 0);
        assert_eq!(b.len(), 1);
    }

    #[test]
    fn offscreen_segment_rejected() {
        assert!(!segment_may_show((-200, -200), (-100, -100)));
        assert!(segment_may_show((0, 0), (10, 10)));
        assert!(segment_may_show((-10, 100), (10, 100)));
    }

    #[test]
    fn amplitude_matches_art_helper_across_life() {
        assert_eq!(beam_amplitude(0), 0.0);
        assert!(beam_amplitude(BEAM_LIFE_TICKS / 2) > 0.0);
        assert_eq!(
            beam_amplitude(BEAM_LIFE_TICKS),
            beam_trunc1(BEAM_LEPTONS_PER_TILE / 6.0)
        );
    }

    #[test]
    fn muzzle_falls_back_without_type_or_flh_and_lifts_with_primary() {
        let mut art = Art::bare_beams_with_art_ini(
            Ini::parse(b"[DESO]\nPrimaryFireFLH=0,0,120\nSecondaryFireFLH=0,0,40\n").unwrap(),
        );
        let units = [unit(1, Some("DESO"))];
        let mut primary = shot_beam(1, 1, [0, 255, 0]);
        primary.slot = 0;
        primary.yaw32 = 0;
        let (ox, oy, oz) = muzzle_delta_for(&mut art, &units, &primary);
        assert_eq!((ox, oy, oz), (0, 120, 0), "primary vertical FLH");

        let mut secondary = primary.clone();
        secondary.slot = 1;
        assert_eq!(
            muzzle_delta_for(&mut art, &units, &secondary),
            (0, 40, 0),
            "secondary slot FLH"
        );

        // Unassigned type_id → foot sample.
        assert_eq!(
            muzzle_delta_for(&mut art, &[unit(1, None)], &primary),
            (0, 0, 0)
        );
        // Fog-cleared from id.
        let mut fog = primary.clone();
        fog.from = 0;
        assert_eq!(muzzle_delta_for(&mut art, &units, &fog), (0, 0, 0));
        // Missing art key → foot.
        assert_eq!(
            muzzle_delta_for(&mut art, &[unit(1, Some("E1"))], &primary),
            (0, 0, 0)
        );

        // Ingest freezes muzzle offsets for the beam lifetime.
        let mut bag = BeamBag::default();
        push_beam(&mut bag, &primary, ox, oy, oz);
        assert_eq!(bag.entries[0].oy, 120);
        assert_eq!(bag.entries[0].ox, 0);
    }

    #[test]
    fn barrel_rotates_independently_from_hull_mount() {
        let mut art = Art::bare_beams_with_art_ini(
            Ini::parse(b"[GUN]\nPrimaryFireFLH=100,0,40\nTurretOffset=20\n").unwrap(),
        );
        let mut shot = shot_beam(1, 2, [1, 1, 1]);
        shot.yaw32 = 270 * 32;
        shot.hull_yaw32 = 180 * 32;
        let units = [unit(2, Some("GUN"))];
        assert_eq!(muzzle_delta_for(&mut art, &units, &shot), (100, 40, 20));
    }

    #[test]
    fn muzzle_direction_rotates_forward_with_yaw() {
        let mut art =
            Art::bare_beams_with_art_ini(Ini::parse(b"[GUN]\nPrimaryFireFLH=100,0,0\n").unwrap());
        let units = [unit(2, Some("GUN"))];
        let mut north = shot_beam(1, 2, [1, 1, 1]);
        north.yaw32 = 0;
        assert_eq!(muzzle_delta_for(&mut art, &units, &north), (0, 0, -100));
        let mut east = north.clone();
        east.yaw32 = 270 * 32;
        let e = muzzle_delta_for(&mut art, &units, &east);
        assert_eq!(e.0, 100);
        assert_eq!(e.1, 0);
        assert!(e.2.abs() <= 1);
    }

    #[test]
    fn redraw_same_tick_does_not_duplicate_without_dedupe_scan() {
        let land = crate::terrain::test_terrain_with_map(
            8,
            8,
            [0, 0, 8, 8],
            vec![(1, 1, 0, 13), (4, 1, 0, 13)],
        );
        let mut art = Art::bare_beams_host();
        let shots = vec![shot_beam(3, 1, [0, 255, 0]), shot_beam(3, 2, [255, 0, 0])];
        let units = [unit(1, None), unit(2, None)];
        let snap = Snapshot {
            tick: 3,
            units: &units,
            shots: &shots,
            impacts: &[],
        };
        let mut c = Canvas::new();
        sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
        assert_eq!(art.beams.len(), 2);
        let cap = art.beams.entries.capacity();
        sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
        assert_eq!(art.beams.len(), 2, "redraw must not double-admit");
        assert_eq!(
            art.beams.entries.capacity(),
            cap,
            "steady redraw keeps capacity"
        );
    }
}
