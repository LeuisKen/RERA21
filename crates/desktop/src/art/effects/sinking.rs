//! Waterlines belong to the renderer. A first visible draw records the
//! composite hull extent; subsequent draws can pitch and move below it.
use super::{Art, BattleSession, Canvas, FrameLight, HashMap, Library};
use crate::art::{Incline, KIND_VEHICLE, SpritePose};
use crate::motion::{map_facing_from_yaw32, project_leptons};
use crate::scene::{unit_near_view, world_to_screen};

#[derive(Default)]
pub(super) struct Waterlines {
    rows: HashMap<(u32, u32), i32>,
    // These are projected pivots only. Detached bodies never regain
    // selection handles, weapon eligibility or an occupied map cell.
    drawn: Vec<(i32, i32)>,
    drawing: Vec<(i32, i32)>,
}

impl Waterlines {
    fn begin_frame(&mut self) {
        std::mem::swap(&mut self.drawn, &mut self.drawing);
        self.drawing.clear();
    }

    fn covers(&self, cam: (i32, i32), point: (i32, i32)) -> bool {
        self.drawn.iter().any(|&world| {
            crate::input::body_hit(world_to_screen(cam, world), point.0, point.1).is_some()
        })
    }

    fn clip(&mut self, id: u32, start: u32, world_bottom: i32, screen_shift: i32) -> Option<i32> {
        use std::collections::hash_map::Entry;
        match self.rows.entry((id, start)) {
            Entry::Occupied(entry) => Some(entry.get() + screen_shift),
            Entry::Vacant(entry) => {
                if world_bottom > 0 {
                    entry.insert(world_bottom);
                }
                None
            }
        }
    }
}

impl Art {
    pub(crate) fn over_sinking_body(&self, cam: (i32, i32), point: (i32, i32)) -> bool {
        self.effects.waterlines.covers(cam, point)
    }

    pub(crate) fn paint_sinking(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        session: Option<&BattleSession>,
        cam: (i32, i32),
        light: FrameLight<'_>,
        scene: &mut crate::canvas::depth::Walls,
    ) {
        self.effects.waterlines.begin_frame();
        let Some((session, oldest)) = session.and_then(|s| Some((s, s.oldest_sinking_tick()?)))
        else {
            self.effects.waterlines.rows.clear();
            return;
        };
        let mut lines = std::mem::take(&mut self.effects.waterlines);
        lines.rows.retain(|&(_, tick), _| tick >= oldest);
        for (body, tid) in session.visible_sinking() {
            let [x, y, z] = body.position;
            let world = project_leptons(x.into(), y.into(), z.into());
            let at = world_to_screen(cam, world);
            if !unit_near_view(at.0, at.1) {
                continue;
            }
            let pose = SpritePose {
                kind: KIND_VEHICLE,
                owner: self.owner_for_slot(body.side, body.house),
                facing: map_facing_from_yaw32(body.yaw),
                frame: 0,
                chassis_yaw32: Some(body.yaw),
                turret_yaw32: body.mount.map(|m| m.0),
                turret_model: body.mount.map_or(0, |m| m.1),
                incline: Incline::default()
                    .with_roll(-body.roll_mrad)
                    .with_pitch(body.pitch_mrad),
                panicked: false,
                stance: None,
                idle: None,
            };
            let empty = body
                .empty_launcher
                .then(|| self.empty_hull(lib, tid))
                .flatten();
            let animation = rera21_match::battle::VehicleAnimation {
                frame: body.frame,
                ..Default::default()
            };
            let Some((image, ox, oy)) = self.sprite_for_unit(
                lib,
                empty.as_deref().unwrap_or(tid),
                body.id,
                body.started,
                pose,
                None,
                None,
                None,
                animation,
            ) else {
                continue;
            };
            lines
                .drawing
                .push(project_leptons(x.into(), y.into(), body.previous_z.into()));
            let bottom = image
                .model_bottom
                .unwrap_or_else(|| oy + image.shp_bottom.unwrap_or(image.h as i32));
            let line = lines.clip(body.id, body.started, world.1 + bottom, at.1 - world.1);
            let cell = (
                (x + 128).div_euclid(256),
                (y + 128).div_euclid(256),
                (body.floor / 104).clamp(0, 255) as u8,
            );
            // Project the absolute height, just as for the pivot above.
            // Negative elevations must use the same truncation on both paths.
            let lift = crate::motion::height_pixels(z.into());
            scene.blit_sinking(
                c,
                image,
                (at.0 + ox, at.1 + oy),
                (at.1 + bottom, line),
                lift,
                light.falling_vehicle(cell, false),
            );
        }
        self.effects.waterlines = lines;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_pivots_use_the_drawn_body_score_and_follow_camera_motion() {
        let mut lines = Waterlines::default();
        let camera = (20, 30);
        let point = (80, 70);
        let (x, y) = world_to_screen(camera, point);
        lines.drawing.push(point);
        assert!(!lines.covers(camera, (x, y)));
        lines.begin_frame();
        assert!(lines.covers(camera, (x + 14, y)));
        assert!(!lines.covers(camera, (x + 15, y)));
        assert!(lines.covers(camera, (x, y - 19)));
        assert!(!lines.covers(camera, (x, y - 20)));
        assert!(!lines.covers((camera.0 + 30, camera.1), (x, y)));
        assert!(lines.covers((camera.0 + 30, camera.1), (x - 30, y)));
        lines.begin_frame();
        assert!(!lines.covers(camera, (x, y)));
    }

    #[test]
    fn first_composite_bottom_stays_in_world_space_across_pitch_scroll_and_id_reuse() {
        let mut lines = Waterlines::default();
        assert_eq!(lines.clip(7, 9, 100, 40), None);
        assert_eq!(lines.clip(7, 9, 115, 40), Some(140));
        assert_eq!(lines.clip(7, 9, 140, -30), Some(70));
        assert_eq!(lines.clip(7, 19, 156, 40), None);
        assert_eq!(lines.clip(7, 19, 159, 40), Some(196));
    }
}
