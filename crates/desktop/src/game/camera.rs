//! Mission camera commands are dated by simulation step. Rendering a frame
//! twice must not move the view, and a batch may contain several commands.

use super::{BAR_Y0, BATTLE_W, clamp_cam, field_centered_camera};
use crate::motion::project_leptons;
use crate::terrain::{SURFACE_VOID, Terrain};
use rera21_match::mission::MissionCue;
use serde::{Deserialize, Serialize};

type Point = (i32, i32);
type Limits = (Point, Point);

const MOVE: u32 = 48;
const CENTER: u32 = 112;
/// Fraction of the original distance travelled per simulation step.
const RATES: [f32; 5] = [0.0015, 0.003, 0.0075, 0.03, 0.06];

pub(super) fn limits(land: &Terrain) -> Limits {
    let (min, max) = land.campaign_camera_limits(BATTLE_W, BAR_Y0);
    (field_centered_camera(min), field_centered_camera(max))
}

/// A waypoint is already at the centre of its cell. A team can be partway
/// through a stride when the script captures its position.
pub(super) fn focus(land: &Terrain, (x, y): Point, (dx, dy): Point, deck: u8) -> Option<Point> {
    if land.surface(x, y) == SURFACE_VOID {
        return None;
    }
    let floor = (i32::from(land.z_at(x, y)) + i32::from(deck)) * 104 + land.rise(x, y, dx, dy);
    Some(project_leptons(
        f64::from(x * 256 + dx),
        f64::from(y * 256 + dy),
        f64::from(floor),
    ))
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Pan {
    from: Point,
    to: Point,
    tick: u32,
    speed: u8,
    progress: f32,
}

impl Pan {
    fn advance(&mut self, tick: u32) -> Point {
        let rate = RATES[usize::from(self.speed)];
        // Preserve per-step rounding across a skipped paint. At the slowest
        // setting even a very large jump takes at most 667 additions.
        while self.tick < tick && self.progress < 1.0 {
            self.progress += rate;
            self.tick += 1;
        }
        if self.progress >= 1.0 {
            return self.to;
        }
        let t = f64::from(self.progress);
        let interpolate = |a, b| (f64::from(a) * (1.0 - t) + f64::from(b) * t) as i32;
        (
            interpolate(self.from.0, self.to.0),
            interpolate(self.from.1, self.to.1),
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(super) struct CampaignCamera {
    last_seq: u32,
    pan: Option<Pan>,
}

impl CampaignCamera {
    pub(super) fn valid(&self, tick: u32) -> bool {
        self.pan.is_none_or(|pan| {
            pan.tick <= tick
                && usize::from(pan.speed) < RATES.len()
                && (0.0..1.0).contains(&pan.progress)
        })
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn apply(
        &mut self,
        mut cam: Point,
        bounds: Limits,
        tick: u32,
        cues: &[MissionCue],
        focus: impl Fn(Point, Point) -> Option<Point>,
    ) -> Point {
        for cue in cues {
            if cue.seq <= self.last_seq || cue.tick > tick {
                continue;
            }
            self.last_seq = cue.seq;
            if !matches!(cue.kind, MOVE | CENTER) {
                continue;
            }
            let (Some(x), Some(y)) = (cue.x, cue.y) else {
                continue;
            };
            let Some(world) = focus((x, y), cue.camera_offset) else {
                continue;
            };
            let target = field_centered_camera(world);
            cam = self.advance(cam, bounds, cue.tick);
            if cue.kind == CENTER {
                // A direct reposition, like manual scrolling, changes the live
                // view without discarding a pan scheduled for subsequent steps.
                cam = clamp_cam(bounds, target);
            } else {
                let speed = cue.value.trim().parse::<i32>().unwrap_or_default();
                self.pan = Some(Pan {
                    from: cam,
                    to: target,
                    speed: speed.clamp(0, RATES.len() as i32 - 1) as u8,
                    tick: cue.tick,
                    progress: 0.0,
                });
            }
        }
        self.advance(cam, bounds, tick)
    }

    fn advance(&mut self, cam: Point, bounds: Limits, tick: u32) -> Point {
        let Some(pan) = &mut self.pan else {
            return cam;
        };
        if tick <= pan.tick {
            return cam;
        }
        // The path runs toward the actual focus, even beyond the playable
        // rectangle. Clipping the destination first changes the whole path.
        let next = clamp_cam(bounds, pan.advance(tick));
        if pan.progress >= 1.0 {
            self.pan = None;
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::test_terrain_with_map;

    const WIDE: Limits = ((-20_000, 0), (20_000, 20_000));

    fn cue(seq: u32, tick: u32, kind: u32, speed: &str, at: Point) -> MissionCue {
        MissionCue {
            seq,
            tick,
            kind,
            value: speed.into(),
            x: Some(at.0),
            y: Some(at.1),
            camera_offset: (0, 0),
            duration: None,
        }
    }

    // Supply synthetic world points for tests of timing and command order.
    fn world(at: Point, _: Point) -> Option<Point> {
        Some(at)
    }

    #[test]
    fn opening_and_center_use_the_visible_field_and_full_edges() {
        let land = test_terrain_with_map(
            80,
            90,
            [4, 7, 60, 50],
            vec![(66, 67, 2, 13), (110, 104, 0, 13)],
        );
        let bounds = limits(&land);
        assert_eq!(bounds, ((-1604, 1800), (884, 2507)));
        let at = (66, 67);
        let target = focus(&land, at, (0, 0), 0).unwrap();
        assert_eq!(target, (-30, 1965));
        let mut camera = CampaignCamera::default();
        let project = |cell, offset| focus(&land, cell, offset, 0);
        let center = cue(1, 9, CENTER, "37", at);
        let cam = camera.apply(bounds.0, bounds, 9, &[center], project);
        assert_eq!(cam, field_centered_camera(target));
        let south = cue(2, 9, CENTER, "", (110, 104));
        assert_eq!(camera.apply(cam, bounds, 9, &[south], project), (180, 2507));
        assert!(camera.pan.is_none());

        let small = test_terrain_with_map(20, 20, [2, 4, 12, 8], vec![]);
        let (min, max) = limits(&small);
        assert_eq!(min, max);
    }

    #[test]
    fn all_speeds_advance_by_step_and_stop_at_the_exact_destination() {
        let from = (0, 320);
        let to = (10_001, 304);
        for (speed, after_ten, duration) in [
            ("0", 150, 667),
            ("1", 300, 334),
            ("2", 750, 134),
            ("3", 3000, 34),
            ("4", 6000, 17),
        ] {
            let mut camera = CampaignCamera::default();
            let commands = [cue(1, 25, MOVE, speed, to)];
            assert_eq!(camera.apply(from, WIDE, 25, &commands, world), from);
            let at_ten = camera.apply(from, WIDE, 35, &commands, world);
            assert_eq!(at_ten, (after_ten, 320));
            assert_eq!(camera.apply(at_ten, WIDE, 35, &commands, world), at_ten);
            let before = camera.apply(at_ten, WIDE, 25 + duration - 1, &[], world);
            assert!(before.0 < to.0);
            assert!(camera.pan.is_some());
            let end = camera.apply(before, WIDE, 25 + duration, &[], world);
            assert_eq!(end, (to.0, 320));
            assert!(camera.pan.is_none());
        }
    }

    #[test]
    fn negative_coordinates_truncate_after_interpolation_and_survive_save() {
        let mut camera = CampaignCamera::default();
        let pan = [cue(1, 7, MOVE, "0", (-521, 1264))];
        let start = (-1000, 1280);
        let before = camera.apply(start, WIDE, 107, &pan, world);
        assert_eq!(before, (-928, 1280));
        let mut restored: CampaignCamera =
            serde_json::from_slice(&serde_json::to_vec(&camera).unwrap()).unwrap();
        assert!(restored.valid(107));
        assert!(!restored.valid(106));
        let after = restored.apply(before, WIDE, 207, &pan, world);
        assert_eq!(after, (-856, 1280));
        assert_eq!(after, camera.apply(before, WIDE, 207, &[], world));
    }

    #[test]
    fn edge_clips_the_sample_instead_of_shortening_the_path() {
        let mut camera = CampaignCamera::default();
        let bounds = ((0, 0), (350, 500));
        let cmds = [cue(1, 0, MOVE, "3", (1001, 585))];
        let early = camera.apply((0, 0), bounds, 10, &cmds, world);
        assert_eq!(early, (300, 180));
        let edge = camera.apply(early, bounds, 20, &[], world);
        assert_eq!(edge, (350, 360));
        assert_eq!(camera.apply(edge, bounds, u32::MAX, &[], world), bounds.1);
        assert!(camera.pan.is_none());
    }

    #[test]
    fn manual_scroll_and_instant_centre_leave_the_script_clock_running() {
        let mut camera = CampaignCamera::default();
        let pan = [cue(1, 0, MOVE, "4", (1001, 184))];
        let start = (0, 200);
        assert_eq!(camera.apply(start, WIDE, 3, &pan, world), (180, 200));
        let manual = (-40, 290);
        assert_eq!(camera.apply(manual, WIDE, 3, &pan, world), manual);
        assert_eq!(camera.apply(manual, WIDE, 4, &pan, world), (240, 200));
        let center = [cue(2, 5, CENTER, "", (900, 444))];
        let jump = camera.apply((240, 200), WIDE, 5, &center, world);
        assert_eq!(jump, (900, 460));
        assert_eq!(camera.apply(jump, WIDE, 6, &center, world), (360, 200));
    }

    #[test]
    fn replacement_in_a_batch_starts_from_the_intermediate_camera() {
        let cmds = [
            cue(1, 12, MOVE, "2", (1001, 184)),
            cue(2, 32, MOVE, "4", (2151, 184)),
        ];
        let mut camera = CampaignCamera::default();
        let mut single = CampaignCamera::default();
        let mut cam = (0, 200);
        for tick in 12..=42 {
            cam = single.apply(cam, WIDE, tick, &cmds, world);
        }
        assert_eq!(cam, (1350, 200));
        assert_eq!(camera.apply((0, 200), WIDE, 42, &cmds, world), cam);
        camera.clear();
        assert_eq!(
            camera.apply((0, 200), WIDE, 32, &cmds[..1], world),
            (150, 200)
        );
    }

    #[test]
    fn team_focus_keeps_subcell_and_bridge_height_and_invalid_targets_are_ignored() {
        let land = test_terrain_with_map(64, 60, [2, 4, 58, 50], vec![(40, 42, 1, 13)]);
        let mut camera = CampaignCamera::default();
        let mut team = cue(1, 12, MOVE, "4", (40, 42));
        team.camera_offset = (64, -64);
        let invalid = cue(2, 14, CENTER, "", (40, 46));
        let cam = camera.apply((0, 800), WIDE, 30, &[team, invalid], |at, offset| {
            focus(&land, at, offset, 4)
        });
        assert_eq!(cam, (-45, 1171));
        assert_eq!(camera.last_seq, 2);
    }
}
