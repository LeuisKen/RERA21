//! Campaign MissionStatus camera cues (actions 48 / 112).
//!
//! Presentation-only: wall-clock smooth pan for 48, immediate center for 112.
//! Does not touch the battle clock. Parent `game` wires `mod camera`.

use crate::terrain::{SURFACE_VOID, Terrain};
use rera21_match::mission::{MissionCue, MissionStatus};

/// Battlefield half-cell Y used when centering on a tile midpoint
/// (`tile3dToScreen(rx+0.5, ry+0.5, z)` vs cell corner world).
const TILE_CENTER_DY: i32 = 15;

/// Cue kinds consumed here (MoveCamera / CenterCamera).
const CUE_MOVE: u32 = 48;
const CUE_CENTER: u32 = 112;

/// Verified MoveCamera duration (ms): `max(180, 1100 - max(1, speed) * 180)`.
pub(super) fn pan_duration_ms(speed: i32) -> u32 {
    let paced = 1_100i32.saturating_sub(speed.max(1).saturating_mul(180));
    paced.max(180) as u32
}

/// Smoothstep ease `t²(3-2t)` for script pan progress in `0..=1`.
fn ease_smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp_i32(a: i32, b: i32, t: f64) -> i32 {
    let v = f64::from(a) + (f64::from(b) - f64::from(a)) * t;
    v.round() as i32
}

fn parse_speed(value: &str) -> i32 {
    value.trim().parse::<i32>().unwrap_or(0)
}

/// Camera target for a map cell: world of cell corner + half-cell Y (tile center).
pub(super) fn cam_from_cell(land: &Terrain, x: i32, y: i32) -> Option<(i32, i32)> {
    if land.surface(x, y) == SURFACE_VOID {
        return None;
    }
    let (wx, wy) = land.world(x, y);
    Some((wx, wy.saturating_add(TILE_CENTER_DY)))
}

fn clamp_cam(lim: ((i32, i32), (i32, i32)), cam: (i32, i32)) -> (i32, i32) {
    let ((min_x, min_y), (max_x, max_y)) = lim;
    (
        cam.0.clamp(min_x.min(max_x), min_x.max(max_x)),
        cam.1.clamp(min_y.min(max_y), min_y.max(max_y)),
    )
}

#[derive(Clone, Copy, Debug)]
struct SmoothPan {
    from: (i32, i32),
    to: (i32, i32),
    elapsed_ms: f64,
    duration_ms: f64,
}

/// Consumes real MissionStatus cues 48 / 112 into the live camera.
#[derive(Debug, Default)]
pub(super) struct CampaignCamera {
    last_seq: u32,
    pan: Option<SmoothPan>,
}

impl CampaignCamera {
    /// Drop in-flight pan and seq cursor (leave / reopen / fresh deliver).
    pub(super) fn clear(&mut self) {
        self.last_seq = 0;
        self.pan = None;
    }

    /// Player / HUD moved the view: abort script pan, keep seq so cues stay once.
    pub(super) fn cancel_manual(&mut self) {
        self.pan = None;
    }

    /// True while a MoveCamera ease is still running.
    ///
    /// Test-only helper; production path observes `pan` via [`Self::apply`].
    #[cfg(test)]
    pub(super) fn animating(&self) -> bool {
        self.pan.is_some()
    }

    /// Apply new cues then advance any smooth pan. Returns the camera to use.
    ///
    /// `dt_ms` is wall-clock presentation time (capped by caller); never steps sim.
    pub(super) fn apply(
        &mut self,
        cam: (i32, i32),
        lim: ((i32, i32), (i32, i32)),
        land: &Terrain,
        mission: Option<&MissionStatus>,
        dt_ms: f64,
    ) -> (i32, i32) {
        let mut cam = cam;
        if let Some(mission) = mission {
            cam = self.consume(cam, lim, land, mission);
        }
        self.tick(cam, lim, dt_ms)
    }

    fn consume(
        &mut self,
        mut cam: (i32, i32),
        lim: ((i32, i32), (i32, i32)),
        land: &Terrain,
        mission: &MissionStatus,
    ) -> (i32, i32) {
        for cue in &mission.cues {
            if cue.seq == 0 || cue.seq <= self.last_seq {
                continue;
            }
            self.last_seq = self.last_seq.max(cue.seq);
            cam = self.apply_cue(cam, lim, land, cue);
        }
        cam
    }

    fn apply_cue(
        &mut self,
        cam: (i32, i32),
        lim: ((i32, i32), (i32, i32)),
        land: &Terrain,
        cue: &MissionCue,
    ) -> (i32, i32) {
        match cue.kind {
            CUE_CENTER => self.apply_center(cam, lim, land, cue),
            CUE_MOVE => self.apply_move(cam, lim, land, cue),
            _ => cam,
        }
    }

    fn apply_center(
        &mut self,
        cam: (i32, i32),
        lim: ((i32, i32), (i32, i32)),
        land: &Terrain,
        cue: &MissionCue,
    ) -> (i32, i32) {
        let (Some(x), Some(y)) = (cue.x, cue.y) else {
            return cam;
        };
        let Some(target) = cam_from_cell(land, x, y) else {
            return cam;
        };
        // Immediate center replaces any in-flight MoveCamera.
        self.pan = None;
        clamp_cam(lim, target)
    }

    fn apply_move(
        &mut self,
        cam: (i32, i32),
        lim: ((i32, i32), (i32, i32)),
        land: &Terrain,
        cue: &MissionCue,
    ) -> (i32, i32) {
        let (Some(x), Some(y)) = (cue.x, cue.y) else {
            return cam;
        };
        let Some(target) = cam_from_cell(land, x, y) else {
            return cam;
        };
        let to = clamp_cam(lim, target);
        let speed = parse_speed(&cue.value);
        let duration_ms = f64::from(pan_duration_ms(speed));
        // Newer MoveCamera overrides an older in-flight pan from the live cam.
        self.pan = Some(SmoothPan {
            from: cam,
            to,
            elapsed_ms: 0.0,
            duration_ms,
        });
        cam
    }

    fn tick(&mut self, cam: (i32, i32), lim: ((i32, i32), (i32, i32)), dt_ms: f64) -> (i32, i32) {
        let Some(pan) = self.pan.as_mut() else {
            return cam;
        };
        let dt = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms
        } else {
            0.0
        };
        pan.elapsed_ms += dt;
        let duration = pan.duration_ms.max(1.0);
        let progress = (pan.elapsed_ms / duration).clamp(0.0, 1.0);
        let eased = ease_smoothstep(progress);
        let next = (
            lerp_i32(pan.from.0, pan.to.0, eased),
            lerp_i32(pan.from.1, pan.to.1, eased),
        );
        let next = clamp_cam(lim, next);
        if progress >= 1.0 {
            let to = pan.to;
            self.pan = None;
            return clamp_cam(lim, to);
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::test_terrain_with_map;

    fn land_grid() -> Terrain {
        // Wide map so clamp leaves room for edge targets.
        let mut cells = Vec::new();
        for ry in 0..40 {
            for rx in 0..40 {
                cells.push((rx, ry, 0u8, 0u8));
            }
        }
        test_terrain_with_map(50, 50, [2, 4, 40, 40], cells)
    }

    fn lim_for(land: &Terrain) -> ((i32, i32), (i32, i32)) {
        land.camera_limits(1112, 960)
    }

    fn cue(seq: u32, kind: u32, value: &str, x: Option<i32>, y: Option<i32>) -> MissionCue {
        MissionCue {
            seq,
            tick: 0,
            kind,
            value: value.to_string(),
            x,
            y,
            duration: None,
        }
    }

    fn status(cues: Vec<MissionCue>) -> MissionStatus {
        MissionStatus {
            winner: None,
            timer_seconds: None,
            timer_label: None,
            texts: Vec::new(),
            revision: 0,
            draw_revision: 0,
            cues,
            input_locked: false,
            chrono_white: 0,
            radar_offline: false,
        }
    }

    #[test]
    fn pan_duration_matches_verified_speed_curve() {
        assert_eq!(pan_duration_ms(0), 920);
        assert_eq!(pan_duration_ms(1), 920);
        assert_eq!(pan_duration_ms(2), 740);
        assert_eq!(pan_duration_ms(5), 200);
        assert_eq!(pan_duration_ms(6), 180);
        assert_eq!(pan_duration_ms(99), 180);
    }

    #[test]
    fn center_112_jumps_immediately_and_clamps() {
        let land = land_grid();
        let lim = lim_for(&land);
        let mut cam_ctl = CampaignCamera::default();
        let start = (0_i32, 0_i32);
        let mission = status(vec![cue(1, CUE_CENTER, "", Some(1), Some(1))]);
        let cam = cam_ctl.apply(start, lim, &land, Some(&mission), 0.0);
        let expect = clamp_cam(lim, cam_from_cell(&land, 1, 1).unwrap());
        assert_eq!(cam, expect);
        assert!(!cam_ctl.animating());
    }

    #[test]
    fn move_48_smooths_from_live_cam_and_completes() {
        let land = land_grid();
        let lim = lim_for(&land);
        let mut cam_ctl = CampaignCamera::default();
        // Same-diagonal cells share world X and both clamp to min Y → identical
        // cams. Use distinct (rx-ry) columns so clamped endpoints differ.
        let start = clamp_cam(lim, cam_from_cell(&land, 8, 2).unwrap());
        let target = clamp_cam(lim, cam_from_cell(&land, 2, 18).unwrap());
        assert_ne!(start, target, "clamped move endpoints must differ");
        let mission = status(vec![cue(1, CUE_MOVE, "5", Some(2), Some(18))]);
        let mid = cam_ctl.apply(start, lim, &land, Some(&mission), 0.0);
        assert_eq!(mid, start, "first frame only arms the pan");
        assert!(cam_ctl.animating());
        // Half duration of speed 5 → 100ms into 200ms.
        let half = cam_ctl.apply(mid, lim, &land, Some(&status(vec![])), 100.0);
        assert_ne!(half, start);
        assert_ne!(half, target);
        // Large dt (frame skip) finishes without overshoot past clamped target.
        let done = cam_ctl.apply(half, lim, &land, Some(&status(vec![])), 10_000.0);
        assert_eq!(done, target);
        assert!(!cam_ctl.animating());
    }

    #[test]
    fn invalid_coords_ignored_manual_seq_still_advances() {
        let land = land_grid();
        let lim = lim_for(&land);
        let mut cam_ctl = CampaignCamera::default();
        let start = (100_i32, 200_i32);
        let mission = status(vec![
            cue(1, CUE_CENTER, "", None, Some(1)),
            cue(2, CUE_MOVE, "1", Some(9999), Some(9999)),
            cue(3, CUE_CENTER, "", Some(2), Some(2)),
        ]);
        let cam = cam_ctl.apply(start, lim, &land, Some(&mission), 0.0);
        let expect = clamp_cam(lim, cam_from_cell(&land, 2, 2).unwrap());
        assert_eq!(cam, expect);
        // Same cues again: dedupe, no re-apply.
        let again = cam_ctl.apply(cam, lim, &land, Some(&mission), 0.0);
        assert_eq!(again, cam);
    }

    #[test]
    fn later_cue_overrides_in_flight_pan() {
        let land = land_grid();
        let lim = lim_for(&land);
        let mut cam_ctl = CampaignCamera::default();
        let start = clamp_cam(lim, cam_from_cell(&land, 4, 4).unwrap());
        let first = status(vec![cue(1, CUE_MOVE, "1", Some(30), Some(30))]);
        let _ = cam_ctl.apply(start, lim, &land, Some(&first), 0.0);
        assert!(cam_ctl.animating());
        // Cross-step batch: 112 cancels the smooth pan.
        let second = status(vec![
            cue(1, CUE_MOVE, "1", Some(30), Some(30)),
            cue(2, CUE_CENTER, "", Some(8), Some(8)),
        ]);
        let cam = cam_ctl.apply(start, lim, &land, Some(&second), 16.0);
        assert!(!cam_ctl.animating());
        assert_eq!(cam, clamp_cam(lim, cam_from_cell(&land, 8, 8).unwrap()));
    }

    #[test]
    fn edge_cell_clamped_and_restart_clears() {
        let land = land_grid();
        let lim = lim_for(&land);
        let mut cam_ctl = CampaignCamera::default();
        let start = (0_i32, 0_i32);
        // Far corner still clamps inside lim.
        let mission = status(vec![cue(1, CUE_CENTER, "", Some(39), Some(39))]);
        let cam = cam_ctl.apply(start, lim, &land, Some(&mission), 0.0);
        let raw = cam_from_cell(&land, 39, 39).unwrap();
        assert_eq!(cam, clamp_cam(lim, raw));
        assert_ne!(cam, raw);
        let _ = cam_ctl.apply(
            cam,
            lim,
            &land,
            Some(&status(vec![cue(2, CUE_MOVE, "0", Some(10), Some(10))])),
            0.0,
        );
        assert!(cam_ctl.animating());
        cam_ctl.clear();
        assert!(!cam_ctl.animating());
        assert_eq!(cam_ctl.last_seq, 0);
        // After reopen clear, same seq 1 applies again.
        let again = cam_ctl.apply(start, lim, &land, Some(&mission), 0.0);
        assert_eq!(again, cam);
    }

    #[test]
    fn manual_cancel_keeps_seq_without_breaking_live_cam() {
        let land = land_grid();
        let lim = lim_for(&land);
        let mut cam_ctl = CampaignCamera::default();
        let start = clamp_cam(lim, cam_from_cell(&land, 3, 3).unwrap());
        let mission = status(vec![cue(1, CUE_MOVE, "2", Some(25), Some(25))]);
        let _ = cam_ctl.apply(start, lim, &land, Some(&mission), 0.0);
        assert!(cam_ctl.animating());
        cam_ctl.cancel_manual();
        assert!(!cam_ctl.animating());
        // Manual cam stays where the player left it; cue 1 not replayed.
        let held = (123_i32, 456_i32);
        let out = cam_ctl.apply(held, lim, &land, Some(&mission), 50.0);
        assert_eq!(out, held);
    }
}
