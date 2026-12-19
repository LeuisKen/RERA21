//! Per-unit stride tracking and screen poses for the native desktop client.
//!
//! Tracks authoritative `stride` / `stride_age` between adjacent cells with linear
//! map lerp (no per-cell brake). Non-adjacent jumps snap. Facing is 8-way
//! clockwise with 0 = north and 2 = east.

use crate::terrain::Terrain;
use rera21_match::battle::{BattleResponse, UnitDto};
use std::collections::HashMap;

const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
const FACINGS: u8 = 8;
// TODO(compat): fixed 6-frame walk rhythm; SHP Walk sequences with frames>6 truncate to
// this clock (art also clamps frame≤6). Static idle-turn is not driven — facing only
// updates on cell travel. Replace when authored walk length / turn sequences are wired.
const WALK_FRAMES: u32 = 6;

/// Screen footpoint pose for one living unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pose {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub facing: u8,
    pub frame: u32,
}

#[derive(Clone, Debug)]
struct Track {
    cell_x: i32,
    cell_y: i32,
    from_x: f64,
    from_y: f64,
    start_tick: u32,
    stride_dur: u16,
    facing: u8,
    moving: bool,
    kind: u8,
    type_id: String,
}

/// Motion tracker: call [`Motion::update`] on each battle snapshot, then
/// [`Motion::poses`] for interpolated screen feet.
#[derive(Default, Debug)]
pub struct Motion {
    tracks: HashMap<u32, Track>,
    /// Raw map facings `0..255` for scenario units; removed on first Track create.
    initial_facings: HashMap<u32, u8>,
}

impl Motion {
    /// Build a tracker that applies each id's raw map facing once, on first Track.
    pub fn with_initial_facings(initial_facings: HashMap<u32, u8>) -> Self {
        Self {
            tracks: HashMap::new(),
            initial_facings,
        }
    }

    /// Sync tracks from the latest battle snapshot (stride / age / cell).
    pub fn update(&mut self, state: &BattleResponse) {
        let BattleResponse::State { tick, units, .. } = state else {
            return;
        };
        let tick = *tick;
        let mut live = HashMap::with_capacity(units.len());
        for unit in units.iter() {
            live.insert(unit.id, ());
            self.sync_unit(tick, unit);
        }
        self.tracks.retain(|id, _| live.contains_key(id));
    }

    /// Interpolated screen footpoints using master-clock `alpha` in `0..1`.
    pub fn poses(
        &self,
        state: &BattleResponse,
        land: &Terrain,
        cam: (i32, i32),
        alpha: f64,
    ) -> Vec<Pose> {
        let BattleResponse::State { tick, units, .. } = state else {
            return Vec::new();
        };
        let tick = *tick;
        let frac = clamp01(alpha);
        let mut out = Vec::with_capacity(units.len());
        for unit in units.iter() {
            if unit.hp <= 0 {
                continue;
            }
            let (mx, my, facing, frame) = match self.tracks.get(&unit.id) {
                Some(track) => sample_track(track, tick, frac, unit),
                None => (f64::from(unit.x), f64::from(unit.y), 0u8, 0u32),
            };
            let (sx, sy) = map_to_screen(land, mx, my, cam);
            out.push(Pose {
                id: unit.id,
                x: sx,
                y: sy,
                facing,
                frame,
            });
        }
        out
    }

    fn sync_unit(&mut self, tick: u32, unit: &UnitDto) {
        let type_id = unit_type_id(unit);
        let kind = unit.kind;
        if let Some(track) = self.tracks.get_mut(&unit.id) {
            if track.type_id != type_id || track.kind != kind {
                // Morph / recycle: snap pose; do not re-apply consumed scene facing.
                *track = Track::snap(unit, type_id, 0);
                return;
            }
            if track.cell_x == unit.x && track.cell_y == unit.y {
                // Same cell: drop walk once the authoritative stride cooldown ends.
                if unit.stride == 0 {
                    track.moving = false;
                    track.stride_dur = 0;
                }
                return;
            }
            let dx = unit.x - track.cell_x;
            let dy = unit.y - track.cell_y;
            if is_stride_teleport(dx, dy) {
                // Snap position with no lerp (same as true teleports). Facing uses
                // the overall map delta so multi-cell host batches do not reset to 0.
                // TODO(compat): cannot tell chronoshift/true teleport from multi-cell
                // batch steps; replace once a teleport flag or per-step history exists.
                if dx != 0 || dy != 0 {
                    track.facing = facing_from_delta(dx, dy);
                }
                track.cell_x = unit.x;
                track.cell_y = unit.y;
                track.from_x = f64::from(unit.x);
                track.from_y = f64::from(unit.y);
                track.start_tick = 0;
                track.stride_dur = 0;
                track.moving = false;
                track.kind = kind;
                track.type_id = type_id;
                return;
            }
            let old_x = track.cell_x;
            let old_y = track.cell_y;
            if dx != 0 || dy != 0 {
                track.facing = facing_from_delta(dx, dy);
            }
            if unit.stride > 0 {
                // Authoritative stride: always old cell → new cell; age anchors start.
                track.from_x = f64::from(old_x);
                track.from_y = f64::from(old_y);
                track.cell_x = unit.x;
                track.cell_y = unit.y;
                track.start_tick = stride_step_start_tick(tick, unit.stride_age);
                track.stride_dur = unit.stride;
                track.moving = true;
            } else {
                // Legacy one-tick blend: catch visual to old cell, then blend.
                let prior = if track.stride_dur > 0 {
                    stride_progress(tick, track.start_tick, track.stride_dur, 0.0)
                } else {
                    1.0
                };
                if prior >= 1.0 {
                    track.from_x = f64::from(old_x);
                    track.from_y = f64::from(old_y);
                } else {
                    let caught = stride_map_point(
                        track.from_x,
                        track.from_y,
                        f64::from(old_x),
                        f64::from(old_y),
                        prior,
                    );
                    track.from_x = caught.0;
                    track.from_y = caught.1;
                }
                track.cell_x = unit.x;
                track.cell_y = unit.y;
                track.start_tick = tick;
                track.stride_dur = 1;
                track.moving = true;
            }
            track.kind = kind;
            track.type_id = type_id;
        } else {
            // First Track only: consume raw scene facing so fogged ids cannot steal
            // it early, and re-visible units do not reset to the authored value.
            let facing = self
                .initial_facings
                .remove(&unit.id)
                .map(map_facing_from_raw)
                .unwrap_or(0);
            self.tracks
                .insert(unit.id, Track::snap(unit, type_id, facing));
        }
    }
}

impl Track {
    fn snap(unit: &UnitDto, type_id: String, facing: u8) -> Self {
        Self {
            cell_x: unit.x,
            cell_y: unit.y,
            from_x: f64::from(unit.x),
            from_y: f64::from(unit.y),
            start_tick: 0,
            stride_dur: 0,
            // TODO(compat): factory-trained units have no scene facing entry and
            // default north here. Replace when production facing is supplied.
            facing,
            moving: false,
            kind: unit.kind,
            type_id,
        }
    }
}

fn sample_track(track: &Track, tick: u32, frac: f64, unit: &UnitDto) -> (f64, f64, u8, u32) {
    let dur = if track.stride_dur > 0 {
        track.stride_dur
    } else {
        1
    };
    let active = track.moving || track.stride_dur > 0;
    let t = if active {
        stride_progress(tick, track.start_tick, dur, frac)
    } else {
        1.0
    };
    let (mx, my) = stride_map_point(
        track.from_x,
        track.from_y,
        f64::from(track.cell_x),
        f64::from(track.cell_y),
        t,
    );
    let moving = track.moving && t < 1.0;
    // Persist last travel facing through stop / stride cooldown (UnitDto has no face yet).
    let facing = track.facing;
    let frame = walk_frame(t, moving || (unit.stride > 0 && t < 1.0));
    (mx, my, facing, frame)
}

fn walk_frame(progress: f64, moving: bool) -> u32 {
    if !moving || progress >= 1.0 {
        return 0;
    }
    1 + ((progress * f64::from(WALK_FRAMES)).floor() as u32) % WALK_FRAMES
}

fn unit_type_id(unit: &UnitDto) -> String {
    unit.type_id
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase()
}

fn map_to_screen(land: &Terrain, rx: f64, ry: f64, cam: (i32, i32)) -> (i32, i32) {
    let (wx, wy) = project_map_frac(|x, y| land.world(x, y), rx, ry);
    (
        (wx.round() as i32) - cam.0 + ORIGIN_X,
        (wy.round() as i32) - cam.1 + ORIGIN_Y,
    )
}

/// Bilinear map→world via cell-corner `world` samples (continuous under frac).
fn project_map_frac(world: impl Fn(i32, i32) -> (i32, i32), rx: f64, ry: f64) -> (f64, f64) {
    let x0 = rx.floor() as i32;
    let y0 = ry.floor() as i32;
    let fx = clamp01(rx - f64::from(x0));
    let fy = clamp01(ry - f64::from(y0));
    let p00 = world(x0, y0);
    let p10 = world(x0 + 1, y0);
    let p01 = world(x0, y0 + 1);
    let p11 = world(x0 + 1, y0 + 1);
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
    (x, y)
}

fn stride_progress(tick: u32, start_tick: u32, duration_ticks: u16, tick_frac: f64) -> f64 {
    let dur = u32::from(duration_ticks.max(1));
    let elapsed = tick.saturating_sub(start_tick);
    let frac = clamp01(tick_frac);
    clamp01((f64::from(elapsed) + frac) / f64::from(dur))
}

fn stride_step_start_tick(tick: u32, stride_age: u16) -> u32 {
    tick.saturating_sub(u32::from(stride_age))
}

fn stride_map_point(px: f64, py: f64, x: f64, y: f64, progress: f64) -> (f64, f64) {
    let t = clamp01(progress);
    (lerp(px, x, t), lerp(py, y, t))
}

fn is_stride_teleport(dx: i32, dy: i32) -> bool {
    dx.abs().max(dy.abs()) > 1
}

/// Map step (dx, dy) → 8-way facing: 0 = north (−y), 2 = east (+x), clockwise.
fn facing_from_delta(dx: i32, dy: i32) -> u8 {
    if dx == 0 && dy == 0 {
        return 0;
    }
    // atan2(dx, −dy): 0 at north, +π/2 at east.
    let angle = (f64::from(dx)).atan2(-f64::from(dy));
    let step = std::f64::consts::FRAC_PI_4;
    let mut f = (angle / step).round() as i32 % i32::from(FACINGS);
    if f < 0 {
        f += i32::from(FACINGS);
    }
    f as u8
}

/// Raw map facing `0..255` (256 = full turn, 32 = one of eight) → map facing 0..7.
///
/// Degrees use clockwise map encoding. Infantry SHP index matches
/// `round(((direction - 45 + 360) % 360) / 45) % 8`; invert the existing SHP
/// remap `[7,6,5,4,3,2,1,0]` once so Motion stores map facing (0=north) and art
/// can apply that remap without a second mirror on the raw value.
fn map_facing_from_raw(raw: u8) -> u8 {
    let direction = f64::from(raw) * (360.0 / 256.0);
    let shifted = (direction - 45.0).rem_euclid(360.0);
    let shp = (shifted / 45.0).round() as i32;
    let shp = shp.rem_euclid(i32::from(FACINGS));
    (i32::from(FACINGS) - 1 - shp) as u8
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn clamp01(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    v.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facing_north_and_east() {
        assert_eq!(facing_from_delta(0, -1), 0);
        assert_eq!(facing_from_delta(1, -1), 1);
        assert_eq!(facing_from_delta(1, 0), 2);
        assert_eq!(facing_from_delta(1, 1), 3);
        assert_eq!(facing_from_delta(0, 1), 4);
        assert_eq!(facing_from_delta(-1, 1), 5);
        assert_eq!(facing_from_delta(-1, 0), 6);
        assert_eq!(facing_from_delta(-1, -1), 7);
    }

    #[test]
    fn raw_map_facing_cardinals_and_wrap() {
        // 0/32/64/128/192/255 → map facing after infantry formula + SHP remap invert.
        assert_eq!(map_facing_from_raw(0), 0);
        assert_eq!(map_facing_from_raw(32), 7);
        assert_eq!(map_facing_from_raw(64), 6);
        assert_eq!(map_facing_from_raw(128), 4);
        assert_eq!(map_facing_from_raw(192), 2);
        assert_eq!(map_facing_from_raw(255), 0);
    }

    #[test]
    fn initial_facings_apply_once_then_travel_overrides() {
        let mut initials = HashMap::new();
        initials.insert(1, 0u8);
        initials.insert(2, 32u8);
        initials.insert(3, 64u8);
        initials.insert(4, 128u8);
        initials.insert(5, 192u8);
        initials.insert(6, 255u8);
        let mut motion = Motion::with_initial_facings(initials);
        let first = vec![
            infantry(1, 2, 2),
            infantry(2, 3, 2),
            infantry(3, 4, 2),
            infantry(4, 5, 2),
            infantry(5, 6, 2),
            infantry(6, 7, 2),
        ];
        motion.update(&state_with(0, first.clone()));
        assert_eq!(motion.tracks.get(&1).expect("1").facing, 0);
        assert_eq!(motion.tracks.get(&2).expect("2").facing, 7);
        assert_eq!(motion.tracks.get(&3).expect("3").facing, 6);
        assert_eq!(motion.tracks.get(&4).expect("4").facing, 4);
        assert_eq!(motion.tracks.get(&5).expect("5").facing, 2);
        assert_eq!(motion.tracks.get(&6).expect("6").facing, 0);
        assert!(motion.initial_facings.is_empty());

        // Travel east: overrides scene facing; default Motion path unchanged.
        let mut u1 = first[0].clone();
        u1.x = 3;
        u1.stride = 4;
        u1.stride_age = 0;
        motion.update(&state_with(1, vec![u1]));
        assert_eq!(motion.tracks.get(&1).expect("moved").facing, 2);

        // Drop track (e.g. left snapshot), then reappear: must not restore raw 0.
        motion.update(&state_with(2, vec![]));
        assert!(!motion.tracks.contains_key(&1));
        motion.update(&state_with(3, vec![infantry(1, 3, 2)]));
        assert_eq!(motion.tracks.get(&1).expect("reappear").facing, 0);
        assert!(!motion.initial_facings.contains_key(&1));
    }

    #[test]
    fn fogged_id_does_not_consume_until_first_track() {
        let mut initials = HashMap::new();
        initials.insert(9, 192u8);
        let mut motion = Motion::with_initial_facings(initials);
        // Other units visible first: id 9 stays pending (no shroud grab).
        motion.update(&state_with(0, vec![infantry(1, 0, 0)]));
        assert!(motion.initial_facings.contains_key(&9));
        assert_eq!(motion.tracks.get(&1).expect("other").facing, 0);
        motion.update(&state_with(1, vec![infantry(9, 4, 4)]));
        assert_eq!(motion.tracks.get(&9).expect("reveal").facing, 2);
        assert!(!motion.initial_facings.contains_key(&9));
    }

    #[test]
    fn default_motion_without_initials_stays_north_until_travel() {
        let mut motion = Motion::default();
        motion.update(&state_with(0, vec![infantry(8, 1, 1)]));
        assert_eq!(motion.tracks.get(&8).expect("spawn").facing, 0);
        let mut u = infantry(8, 1, 1);
        u.y = 2;
        u.stride = 3;
        motion.update(&state_with(1, vec![u]));
        assert_eq!(motion.tracks.get(&8).expect("south").facing, 4);
    }

    #[test]
    fn teleport_vs_adjacent() {
        assert!(!is_stride_teleport(1, 0));
        assert!(!is_stride_teleport(-1, 0));
        assert!(!is_stride_teleport(1, 1));
        assert!(is_stride_teleport(2, 0));
        assert!(is_stride_teleport(0, -3));
    }

    #[test]
    fn stride_map_point_is_linear_no_brake() {
        let start = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.0);
        assert_eq!(start, (3.0, 4.0));
        let end = stride_map_point(3.0, 4.0, 4.0, 4.0, 1.0);
        assert_eq!(end, (4.0, 4.0));
        let mid = stride_map_point(0.0, 0.0, 10.0, 0.0, 0.5);
        assert!((mid.0 - 5.0).abs() < 1e-12);
        let q = stride_map_point(0.0, 0.0, 1.0, 0.0, 0.25);
        assert!((q.0 - 0.25).abs() < 1e-12);
    }

    #[test]
    fn adjacent_strides_keep_uniform_velocity() {
        let before = stride_map_point(0.0, 0.0, 1.0, 0.0, 0.9);
        let at_end = stride_map_point(0.0, 0.0, 1.0, 0.0, 1.0);
        let at_start = stride_map_point(1.0, 0.0, 2.0, 0.0, 0.0);
        let after = stride_map_point(1.0, 0.0, 2.0, 0.0, 0.1);
        assert!((at_end.0 - 1.0).abs() < 1e-12);
        assert!((at_start.0 - 1.0).abs() < 1e-12);
        assert!((at_end.0 - before.0 - (after.0 - at_start.0)).abs() < 1e-12);

        let dur = 4u16;
        let mut samples = Vec::new();
        for cell in 0..3 {
            let start_tick = cell * u32::from(dur);
            for e in 0..u32::from(dur) {
                for &alpha in &[0.0, 0.5] {
                    let p = stride_progress(start_tick + e, start_tick, dur, alpha);
                    let pt = stride_map_point(f64::from(cell), 0.0, f64::from(cell + 1), 0.0, p);
                    samples.push(pt.0);
                }
            }
        }
        for i in 1..samples.len() {
            assert!(
                samples[i] + 1e-12 >= samples[i - 1],
                "monotonic {} → {}",
                samples[i - 1],
                samples[i]
            );
        }
        let d0 = samples[1] - samples[0];
        let d1 = samples[3] - samples[2];
        assert!((d0 - d1).abs() < 1e-12);
    }

    #[test]
    fn stride_age_anchors_mid_batch_progress() {
        // Moved at tick 10 (stride 10), drawn at tick 14 (age 4) → progress 0.4.
        let hitch_start = stride_step_start_tick(14, 4);
        assert_eq!(hitch_start, 10);
        let hitch_p = stride_progress(14, hitch_start, 10, 0.0);
        assert!((hitch_p - 0.4).abs() < 1e-12);
        let hitch_x = stride_map_point(3.0, 0.0, 4.0, 0.0, hitch_p).0;
        assert!((hitch_x - 3.4).abs() < 1e-12);
        assert!(hitch_x > 3.0 + 1e-9);
    }

    #[test]
    fn project_frac_continuous_at_cell_joint() {
        let flat = |x: i32, y: i32| ((x - y) * 30, (x + y) * 15);
        let map_end = stride_map_point(2.0, 4.0, 3.0, 4.0, 1.0);
        let map_start = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.0);
        let a = project_map_frac(flat, map_end.0, map_end.1);
        let b = project_map_frac(flat, map_start.0, map_start.1);
        assert!((a.0 - b.0).abs() < 1e-9);
        assert!((a.1 - b.1).abs() < 1e-9);

        let mid_map = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.5);
        let mid_screen = project_map_frac(flat, mid_map.0, mid_map.1);
        let p3 = flat(3, 4);
        let p4 = flat(4, 4);
        let expected_x = (f64::from(p3.0) + f64::from(p4.0)) * 0.5;
        let expected_y = (f64::from(p3.1) + f64::from(p4.1)) * 0.5;
        assert!((mid_screen.0 - expected_x).abs() < 1e-9);
        assert!((mid_screen.1 - expected_y).abs() < 1e-9);
    }

    #[test]
    fn motion_update_tracks_stride_and_facing_east() {
        let mut motion = Motion::default();
        let u0 = UnitDto {
            id: 1,
            side: 0,
            kind: 0,
            x: 3,
            y: 4,
            hp: 100,
            type_id: Some("E1".into()),
            max_hp: Some(100),
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            flash_until: 0,
        };
        let s0 = state_with(0, vec![u0.clone()]);
        motion.update(&s0);
        let mut u1 = u0.clone();
        u1.x = 4;
        u1.stride = 8;
        u1.stride_age = 2;
        let s1 = state_with(12, vec![u1]);
        motion.update(&s1);
        let track = motion.tracks.get(&1).expect("track");
        assert_eq!(track.cell_x, 4);
        assert_eq!(track.cell_y, 4);
        assert_eq!(track.from_x, 3.0);
        assert_eq!(track.from_y, 4.0);
        assert_eq!(track.start_tick, 10); // 12 - 2
        assert_eq!(track.stride_dur, 8);
        assert_eq!(track.facing, 2); // +x = east
        assert!(track.moving);

        // Mid-stride progress at tick 12 age 2 → (2+0)/8 = 0.25
        let p = stride_progress(12, track.start_tick, track.stride_dur, 0.0);
        assert!((p - 0.25).abs() < 1e-12);
        let pt = stride_map_point(track.from_x, track.from_y, 4.0, 4.0, p);
        assert!((pt.0 - 3.25).abs() < 1e-12);
    }

    #[test]
    fn motion_teleport_snaps_without_lerp() {
        let mut motion = Motion::default();
        let u0 = UnitDto {
            id: 7,
            side: 0,
            kind: 1,
            x: 1,
            y: 1,
            hp: 240,
            type_id: Some("MTNK".into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            flash_until: 0,
        };
        motion.update(&state_with(0, vec![u0.clone()]));
        let mut u1 = u0;
        u1.x = 5;
        u1.y = 1;
        u1.stride = 10;
        motion.update(&state_with(5, vec![u1]));
        let track = motion.tracks.get(&7).expect("track");
        assert_eq!(track.from_x, 5.0);
        assert_eq!(track.cell_x, 5);
        assert!(!track.moving);
        assert_eq!(track.stride_dur, 0);
        // Multi-cell snap still records travel facing from overall delta (+x).
        assert_eq!(track.facing, 2);
    }

    #[test]
    fn eight_way_travel_then_stop_keeps_facing_and_zeros_walk_frame() {
        let steps: [(i32, i32, u8); 8] = [
            (0, -1, 0),
            (1, -1, 1),
            (1, 0, 2),
            (1, 1, 3),
            (0, 1, 4),
            (-1, 1, 5),
            (-1, 0, 6),
            (-1, -1, 7),
        ];
        for (i, &(dx, dy, want_face)) in steps.iter().enumerate() {
            let mut motion = Motion::default();
            let id = 10 + i as u32;
            let u0 = infantry(id, 8, 8);
            motion.update(&state_with(0, vec![u0.clone()]));
            let mut u1 = u0.clone();
            u1.x = 8 + dx;
            u1.y = 8 + dy;
            u1.stride = 6;
            u1.stride_age = 1;
            motion.update(&state_with(4, vec![u1.clone()]));
            {
                let track = motion.tracks.get(&id).expect("moving track");
                assert_eq!(track.facing, want_face);
                assert!(track.moving);
                let (mx, my, face, frame) = sample_track(track, 4, 0.0, &u1);
                assert_eq!(face, want_face);
                assert!(frame > 0, "walk frame while moving");
                assert!((mx - f64::from(8)).abs() > 1e-9 || (my - f64::from(8)).abs() > 1e-9);
            }
            // Stop: same cell, stride cooldown cleared → idle stand.
            let mut u2 = u1;
            u2.stride = 0;
            u2.stride_age = 0;
            motion.update(&state_with(20, vec![u2.clone()]));
            let track = motion.tracks.get(&id).expect("idle track");
            assert!(!track.moving);
            assert_eq!(track.stride_dur, 0);
            assert_eq!(track.facing, want_face, "idle keeps last travel face");
            let (_mx, _my, face, frame) = sample_track(track, 20, 0.0, &u2);
            assert_eq!(face, want_face);
            assert_eq!(frame, 0, "walk frame resets on stand");
            assert_eq!(track.facing, want_face);
            assert_eq!(walk_frame(1.0, false), 0);
        }
    }

    #[test]
    fn walk_frame_uses_fixed_six_and_stops_at_zero() {
        assert_eq!(WALK_FRAMES, 6);
        assert_eq!(walk_frame(0.0, true), 1);
        assert_eq!(walk_frame(0.5, true), 4);
        assert_eq!(walk_frame(0.999, true), 6);
        assert_eq!(walk_frame(1.0, true), 0);
        assert_eq!(walk_frame(0.25, false), 0);
    }

    #[test]
    fn stride_gap_same_cell_keeps_facing_without_walk() {
        let mut motion = Motion::default();
        let u0 = infantry(3, 2, 5);
        motion.update(&state_with(0, vec![u0.clone()]));
        let mut u1 = u0.clone();
        u1.x = 3;
        u1.y = 5;
        u1.stride = 8;
        u1.stride_age = 0;
        motion.update(&state_with(1, vec![u1.clone()]));
        assert_eq!(motion.tracks.get(&3).expect("east").facing, 2);

        // Same cell while stride still live: facing held across the cooldown gap.
        let mut u_cool = u1.clone();
        u_cool.stride = 3;
        u_cool.stride_age = 5;
        motion.update(&state_with(6, vec![u_cool.clone()]));
        {
            let track = motion.tracks.get(&3).expect("cooldown");
            assert_eq!(track.cell_x, 3);
            assert_eq!(track.facing, 2);
            let (_mx, _my, face, _) = sample_track(track, 6, 0.0, &u_cool);
            assert_eq!(face, 2);
        }

        // Empty stride window: still on cell, stride 0 → stand, face unchanged.
        let mut u_idle = u_cool;
        u_idle.stride = 0;
        u_idle.stride_age = 0;
        motion.update(&state_with(10, vec![u_idle.clone()]));
        let track = motion.tracks.get(&3).expect("gap");
        assert!(!track.moving);
        assert_eq!(track.stride_dur, 0);
        assert_eq!(track.facing, 2);
        let (_mx, _my, face, frame) = sample_track(track, 10, 0.0, &u_idle);
        assert_eq!(face, 2);
        assert_eq!(frame, 0);
    }

    #[test]
    fn batched_multi_cell_step_snaps_but_keeps_travel_facing() {
        let mut motion = Motion::default();
        let u0 = infantry(9, 4, 4);
        motion.update(&state_with(0, vec![u0.clone()]));
        // Host batch skipped intermediate cells: +2 east in one snapshot.
        let mut u1 = u0;
        u1.x = 6;
        u1.y = 4;
        u1.stride = 8;
        u1.stride_age = 2;
        motion.update(&state_with(8, vec![u1.clone()]));
        let track = motion.tracks.get(&9).expect("batch");
        assert_eq!(track.cell_x, 6);
        assert_eq!(track.cell_y, 4);
        assert_eq!(track.from_x, 6.0);
        assert_eq!(track.from_y, 4.0);
        assert!(!track.moving);
        assert_eq!(track.stride_dur, 0);
        assert_eq!(track.facing, 2);
        let (mx, my, face, frame) = sample_track(track, 8, 0.0, &u1);
        assert_eq!((mx, my), (6.0, 4.0));
        assert_eq!(face, 2);
        assert_eq!(frame, 0);
        assert!(is_stride_teleport(2, 0));

        // Diagonal multi-cell batch → NE facing from overall delta.
        let mut u2 = u1;
        u2.x = 8;
        u2.y = 2;
        motion.update(&state_with(9, vec![u2]));
        let track = motion.tracks.get(&9).expect("diag batch");
        assert_eq!(track.facing, 1);
        assert_eq!(track.from_x, 8.0);
        assert!(!track.moving);
    }

    fn infantry(id: u32, x: i32, y: i32) -> UnitDto {
        UnitDto {
            id,
            side: 0,
            kind: 0,
            x,
            y,
            hp: 100,
            type_id: Some("E1".into()),
            max_hp: Some(100),
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            flash_until: 0,
        }
    }

    fn state_with(tick: u32, units: Vec<UnitDto>) -> BattleResponse {
        BattleResponse::State {
            tick,
            winner: None,
            units: Box::new(units),
            credits: 0,
            queue: Box::new(Vec::new()),
            remaining: 0,
            stock: false,
            shots: Box::new(Vec::new()),
            impacts: None,
            catalog: Box::new(Vec::new()),
            current: None,
            queues: None,
            power: rera21_match::battle::Power::default(),
            depleted: Box::new(Vec::new()),
            vision: None,
            mission: None,
            cargo: None,
            controls: None,
            deployed: None,
            support: None,
            descents: None,
        }
    }
}
