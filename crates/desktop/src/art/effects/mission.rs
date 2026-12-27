//! Scenario effects are born at a waypoint, not attached to a combat target.
//! Cue delivery may cover several simulation steps or repeat on a redraw.
use super::{
    AnimationKey, Art, Canvas, Clip, DamageFireClip, Effects, Ini, Library, OnceCell, Rc, View,
    fire_clip, paint_at, particles::SparkStyle, running::Runner,
};
use rera21_match::{mission::MissionCue, rules::effect_rows};

#[derive(Default)]
struct Registry(OnceCell<Vec<usize>>);

impl Registry {
    fn name<'a>(&self, rules: &'a Ini, section: &str, index: usize) -> Option<&'a str> {
        let rows = rules.section(section)?;
        let ids = self
            .0
            .get_or_init(|| effect_rows(rows.iter()).map(|(row, _)| row).collect());
        Some(rows[*ids.get(index)?].1.trim())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer {
    Ground,
    Objects,
    Top,
}

struct Marker {
    id: u32,
    born: u32,
    cell: (i32, i32),
    world: (i32, i32),
    clip: Rc<Clip>,
    timing: DamageFireClip,
    layer: Layer,
}

#[derive(Default)]
pub(super) struct Markers {
    animations: Registry,
    systems: Registry,
    last: u32,
    active: Vec<Marker>,
}

fn timing(ini: &Ini, clip: &Clip, speed: u32) -> DamageFireClip {
    let mut plan = fire_clip(ini, &clip.name, (clip.first + clip.frames.len()) as u32);
    plan.ticks_per_frame = clip.playback_interval(speed);
    // Scenario animations store their remaining loop count in one byte.
    plan.loops = match plan.loops as u8 {
        u8::MAX => -1,
        n => i32::from(n.max(1)),
    };
    plan
}

impl Art {
    pub(crate) fn update_waypoint_cues(
        &mut self,
        lib: &Library,
        view: &View<'_>,
        cues: &[MissionCue],
    ) {
        for cue in cues {
            if cue.seq <= self.effects.markers.last {
                continue;
            }
            self.effects.markers.last = cue.seq;
            let (Some(x), Some(y)) = (cue.x, cue.y) else {
                continue;
            };
            if cue.kind == 89 {
                self.stop_cell_sparks(x, y, cue.tick);
                continue;
            }
            if !matches!(cue.kind, 41 | 88) {
                continue;
            }
            let Ok(index) = cue.value.parse::<usize>() else {
                continue;
            };
            let origin = |deck: u8| {
                let z = i32::from(view.land.z_at(x, y)) * 104
                    + if deck == 0 {
                        view.land.rise(x, y, 0, 0)
                    } else {
                        i32::from(deck) * 104
                    };
                [x * 256, y * 256, z]
            };
            let registry = &self.effects.markers;
            if cue.kind == 88 {
                // Smoke already runs on the battle's particle clock. A spark
                // fountain only needs a deterministic local set of paths.
                if let Some(style) = registry
                    .systems
                    .name(&self.rules, "ParticleSystems", index)
                    .and_then(|id| SparkStyle::system(&self.rules, id))
                {
                    // A particle system starts on the floor even under a bridge.
                    let at = origin(0);
                    self.throw_sparks(&style, cue.seq, cue.tick, at, at[2]);
                }
                continue;
            }
            let Some(name) = registry.animations.name(&self.rules, "Animations", index) else {
                continue;
            };
            let clip = match self.effects.clips.get(name) {
                Some(cached) => cached.clone(),
                None => {
                    let name = name.to_owned();
                    self.clip(lib, &name)
                }
            };
            let Some(clip) = clip else {
                continue;
            };
            let deck = view
                .session
                .and_then(|s| s.bridge_height(x, y))
                .unwrap_or_default();
            if clip.running_frames > 0 {
                self.effects.runners.push(Runner::new(
                    clip,
                    cue.tick,
                    cue.seq,
                    origin(deck),
                    view.land,
                ));
                continue;
            }
            let layer = if clip.above_fog {
                Layer::Top
            } else if self
                .art_ini
                .get(&clip.name, "Layer")
                .is_some_and(|l| l.trim().eq_ignore_ascii_case("Ground"))
            {
                Layer::Ground
            } else {
                Layer::Objects
            };
            self.effects.markers.active.push(Marker {
                id: cue.seq,
                born: cue.tick,
                cell: (x, y),
                world: view.land.world_lifted(x, y, deck),
                timing: timing(&self.art_ini, &clip, self.animation_speed),
                clip,
                layer,
            });
        }
    }
}

impl Effects {
    pub(super) fn paint_markers(&mut self, c: &mut Canvas, view: &View<'_>, layer: Layer) {
        self.markers.active.retain(|m| {
            if m.layer != layer {
                return true;
            }
            let Some(age) = view.tick.checked_sub(m.born) else {
                return true;
            };
            let Some(frame) = m.timing.frame_at(age) else {
                return false;
            };
            let at = view.on_canvas(m.world);
            let lit = Some((view, view.ground(m.cell.0, m.cell.1)));
            paint_at(c, &mut self.drawn, &m.clip, m.id, frame, at, lit);
            self.sounds
                .push((AnimationKey::Mission(m.id), Rc::clone(&m.clip), at));
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::test_terrain_with_map;

    #[test]
    fn waypoint_animation_ordinals_ignore_keys_but_keep_missing_art_slots() {
        let rules = Ini::parse(b"[Animations]\n1=Glow\n3=glow\n7=Missing\n8=Pointer\n").unwrap();
        let registry = Registry::default();
        let names = [0, 1, 2, 3].map(|i| registry.name(&rules, "Animations", i));
        assert_eq!(
            names,
            [Some("Glow"), Some("Missing"), Some("Pointer"), None]
        );
    }

    #[test]
    fn waypoint_animation_repeats_only_the_authored_loop_then_plays_the_tail() {
        let ini = Ini::parse(b"[Marker]\nRate=450\nLoopCount=2\nLoopStart=1\nLoopEnd=4\n").unwrap();
        let schedule = fire_clip(&ini, "Marker", 5);
        assert_eq!(
            [0, 1, 6, 8, 10, 12, 14, 16].map(|age| schedule.frame_at(age)),
            [
                Some(0),
                Some(0),
                Some(3),
                Some(1),
                Some(2),
                Some(3),
                Some(4),
                None
            ]
        );
    }

    #[test]
    #[ignore = "requires a local game data directory in RERA21_ASSETS"]
    fn mounted_waypoint_arrows_use_the_correct_table_and_redraw_without_restarting() {
        let root = std::path::PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        let mut canvas = Canvas::new();
        for (profile, ordinal) in [("ra2", 479), ("yuri", 483)] {
            let lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
            let rules = crate::art::load_ini_chain(&lib, lib.rules_ini_names());
            let mut art = Art::new(&lib, profile, "urban", rules);
            art.enable_effect_report();
            let cue = |seq| MissionCue {
                seq,
                kind: 41,
                tick: 200,
                value: ordinal.to_string(),
                x: Some(8),
                y: Some(8),
                camera_offset: (0, 0),
                duration: None,
            };
            let batch = [cue(6), cue(7)];
            for age in [0, 0, 2, 8] {
                let view = View::unlit(&land, (0, 0), 200 + age);
                art.reset_effect_report();
                art.update_waypoint_cues(&lib, &view, &batch);
                art.paint_top_effects(&mut canvas, &view);
                assert_eq!(art.effects.markers.active.len(), 2);
                let arrow = &art.effects.markers.active[0];
                assert_eq!(arrow.clip.name, "ARRWSE", "{profile}");
                assert!(arrow.layer == Layer::Top);
                assert_eq!(arrow.timing.frame_at(age), Some(((age / 2) % 4) as usize));
            }
            let view = View::unlit(&land, (0, 0), 300);
            art.paint_top_effects(&mut canvas, &view);
            art.update_waypoint_cues(&lib, &view, &batch);
            assert!(art.effects.markers.active.is_empty());
        }
    }
}
