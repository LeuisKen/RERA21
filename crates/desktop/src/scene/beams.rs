//! Pulsed waveform combat beams from `ShotDto.beam` RGB.
//!
//! State lives on [`crate::art::BeamBag`] per battle `Art` — no process-global bag.
//! Muzzle origin uses fire-time weapon slot + yaw32 with Art Primary/SecondaryFireFLH.

use rera21_match::battle::{ShotDto, UnitDto};

use crate::art::{
    Art, BEAM_LIFE_TICKS, BeamBag, BeamEntry, beam_amplitude, beam_for_each_wave_point,
    beam_muzzle_world3, beam_muzzle_world_delta, beam_world3_to_iso,
};
use crate::canvas::Canvas;
use crate::terrain::Terrain;

use super::{VIEW_H, VIEW_W, Snapshot, draw_line, in_battlefield, world_to_screen};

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
    for beam in &art.beams.entries {
        draw_one(c, land, cam, beam, snap.tick);
    }
}

/// Fast-forward mid-batch retain: admit beams without painting.
pub(super) fn retain(art: &mut Art, land: &Terrain, snap: &Snapshot<'_>) {
    if !begin_tick(&mut art.beams, snap.tick) {
        return;
    }
    for shot in snap.shots {
        if shot.beam.is_none() || snap.tick.wrapping_sub(shot.tick) >= BEAM_LIFE_TICKS {
            continue;
        }
        let (ox, oy, oz) = muzzle_delta_for(art, snap.units, shot);
        let dx = (ox + 128).div_euclid(256);
        let dy = (oz + 128).div_euclid(256);
        if (dx != 0 || dy != 0) && land.cell_dx_dy(shot.x + dx, shot.y + dy).is_none() {
            push_beam(&mut art.beams, shot, 0, 0, 0);
        } else {
            push_beam(&mut art.beams, shot, ox, oy, oz);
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
pub(super) fn muzzle_delta_for(art: &mut Art, units: &[UnitDto], shot: &ShotDto) -> (i32, i32, i32) {
    let Some(type_id) = unit_type_id(units, shot.from) else {
        return (0, 0, 0);
    };
    let mount = art.beam_mount(type_id);
    let Some((forward, lateral, vertical)) = mount.sockets[usize::from(shot.slot != 0)] else {
        return (0, 0, 0);
    };
    beam_muzzle_world_delta(
        forward,
        lateral,
        vertical,
        shot.yaw32,
        mount.turret,
        shot.hull_yaw32,
    )
}

fn unit_type_id(units: &[UnitDto], id: u32) -> Option<&str> {
    if id == 0 {
        return None;
    }
    super::unit_by_id(units, id)
        .and_then(|u| u.type_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Admit without scanning the bag (caller gates redraw via `synced_tick`).
fn push_beam(bag: &mut BeamBag, shot: &ShotDto, ox: i32, oy: i32, oz: i32) {
    let Some(color) = shot.beam else {
        return;
    };
    bag.entries.push(BeamEntry {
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

fn expire(bag: &mut BeamBag, now: u32) {
    bag.entries
        .retain(|beam| now.saturating_sub(beam.fire_tick) < BEAM_LIFE_TICKS);
}

fn draw_one(c: &mut Canvas, land: &Terrain, cam: (i32, i32), beam: &BeamEntry, now: u32) {
    let src_z = land.z_at(beam.x, beam.y).saturating_add(beam.source_lift);
    let dst_z = land.z_at(beam.tx, beam.ty).saturating_add(beam.target_lift);
    let source = beam_muzzle_world3(beam.x, beam.y, src_z, beam.ox, beam.oy, beam.oz);
    let target = beam_muzzle_world3(beam.tx, beam.ty, dst_z, 0, 0, 0);
    let src_iso = beam_world3_to_iso(source.0, source.1, source.2);
    let dst_iso = beam_world3_to_iso(target.0, target.1, target.2);
    let src_scr = world_to_screen(cam, src_iso);
    let dst_scr = world_to_screen(cam, dst_iso);
    if !segment_may_show(src_scr, dst_scr) {
        return;
    }

    let elapsed = now.saturating_sub(beam.fire_tick);
    let amplitude = beam_amplitude(elapsed);
    // Flat foot endpoints (zero FLH) must match `Terrain::world`.
    if beam.ox == 0 && beam.oy == 0 && beam.oz == 0 {
        debug_assert_eq!(src_iso, land.world_lifted(beam.x, beam.y, beam.source_lift));
    }
    debug_assert_eq!(dst_iso, land.world_lifted(beam.tx, beam.ty, beam.target_lift));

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
            target_lift: 0,
        }
    }

    fn shot_tracer(tick: u32) -> ShotDto {
        ShotDto {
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
        let mut art = Art::bare_beams_with_art_ini(
            Ini::parse(b"[GUN]\nPrimaryFireFLH=100,0,0\n").unwrap(),
        );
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
        assert_eq!(art.beams.entries.capacity(), cap, "steady redraw keeps capacity");
    }
}
