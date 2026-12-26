//! Map profiles and live scene lighting in thousandths.
use super::{BattleSession, MissionSections, section_entry};
use rera21_sim::battle::LightingState;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SceneLight {
    pub ambient: i32,
    pub ground: i32,
    pub level: i32,
    pub tint: [i32; 3],
    pub force_tint: bool,
    pub extra_infantry: i32,
    pub extra_vehicle: i32,
    pub extra_air: i32,
}

impl SceneLight {
    pub(super) fn state(self) -> LightingState {
        LightingState {
            ambient: self.ambient,
            red: self.tint[0],
            green: self.tint[1],
            blue: self.tint[2],
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Environment {
    pub snow: bool,
    pub map: SceneLight,
    pub storm: SceneLight,
    pub flash: SceneLight,
    pub dominator: SceneLight,
    /// Map `DominatorAmbientChangeRate` → ticks between ambient steps (min 1).
    pub dominator_interval: u32,
    /// Rules `AmbientChangeStep` milliscale (1000 = 1.0).
    pub ambient_step_1000: i32,
}

impl Default for Environment {
    fn default() -> Self {
        Self::read(None, None)
    }
}

fn milli(src: Option<&MissionSections>, section: &str, key: &str, default: i32) -> i32 {
    src.and_then(|s| section_entry(s, section, key))
        .and_then(|s| s.split(';').next()?.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map_or(default, |v| (v * 1000.0).round() as i32)
}

/// Dominator ambient step: `floor(ticks / interval) * step`, clamped to the target.
pub(super) fn advance_ambient(from: i32, to: i32, ticks: u32, interval: u32, step: i32) -> i32 {
    if step <= 0 {
        return to;
    }
    let reach = i64::from(ticks / interval.max(1)) * i64::from(step);
    let difference = i64::from(to) - i64::from(from);
    (i64::from(from) + difference.clamp(-reach, reach)) as i32
}

impl Environment {
    pub fn read(map: Option<&MissionSections>, rules: Option<&MissionSections>) -> Self {
        let extra = |name| milli(rules, "AudioVisual", name, 0);
        let profile = |prefix: &str, ambient: i32, [r, g, b]: [i32; 3], ground: i32, level: i32| {
            let value = |suffix: &str, default| {
                milli(map, "Lighting", &format!("{prefix}{suffix}"), default)
            };
            SceneLight {
                ambient: value("Ambient", ambient),
                tint: [value("Red", r), value("Green", g), value("Blue", b)],
                ground: value("Ground", ground),
                level: value("Level", level),
                force_tint: !prefix.is_empty(),
                extra_infantry: extra("ExtraInfantryLight"),
                extra_vehicle: extra("ExtraUnitLight"),
                extra_air: extra("ExtraAircraftLight"),
            }
        };
        // Lighting interval: max(1, trunc(1000 * DominatorAmbientChangeRate)), default 0.001 → 1.
        let dominator_interval = map
            .and_then(|s| section_entry(s, "Lighting", "DominatorAmbientChangeRate"))
            .and_then(|s| s.split(';').next()?.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| ((v * 1000.0).trunc() as u32).max(1))
            .unwrap_or(1);
        // AudioVisual AmbientChangeStep; default 0.2 → 200 milli.
        let ambient_step_1000 =
            milli(rules, "AudioVisual", "AmbientChangeStep", 200).max(0) / 10 * 10;
        Self {
            snow: map
                .and_then(|s| section_entry(s, "Map", "Theater"))
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("SNOW")),
            map: profile("", 1000, [1000; 3], 50, 8),
            flash: profile("Nuke", 2000, [1750, 1500, 1250], 100, 100),
            storm: profile("Ion", 870, [300, 400, 750], 0, 0),
            dominator: profile("Dominator", 1500, [850, 200, 300], 0, 0),
            dominator_interval,
            ambient_step_1000,
        }
    }
}

impl BattleSession {
    /// Ordinary / mission field lighting without short-lived superweapon overlays.
    fn base_scene_light(&self) -> SceneLight {
        let env = self.environment;
        let Some(b) = self.battle.as_ref() else {
            return env.map;
        };
        let state = b.field_lighting();
        let mut out = if self
            .mission
            .as_ref()
            .is_some_and(|m| m.ion_storm_active(b.tick_count()))
        {
            env.storm
        } else {
            env.map
        };
        out.ambient = state.ambient;
        out.tint = [state.red, state.green, state.blue];
        out
    }

    /// Presentation overlay only — never writes mission / field lighting targets.
    pub fn scene_light(&self) -> SceneLight {
        let env = self.environment;
        let base = self.base_scene_light();
        let sky = match self.support.sky_overlay() {
            super::support::SkyOverlay::Dominator { ambient, fading } => {
                // Dominator priority over storm. Tint snaps with phase; ambient steps.
                let mut out = if fading { base } else { env.dominator };
                out.ambient = ambient;
                out
            }
            super::support::SkyOverlay::Storm => env.storm,
            super::support::SkyOverlay::None => base,
        };
        let Some(age) = self.battle.as_ref().and_then(|b| b.flash_age()) else {
            return sky;
        };
        let (mut out, from, duration) = if age < 30 {
            (env.flash, sky.ambient, age + 1)
        } else {
            (sky, env.flash.ambient, age - 29)
        };
        out.ambient = advance_ambient(from, out.ambient, duration, 1, env.ambient_step_1000);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lighting_defaults_overrides_and_independent_profiles() {
        let map = MissionSections::from([(
            "lighting".into(),
            vec![
                ("Ambient".into(), ".8".into()),
                ("IonBlue".into(), ".6".into()),
                ("Green".into(), "NaN".into()),
                ("Red".into(), "0.9".into()),
                ("DominatorAmbientChangeRate".into(), "0.009".into()),
            ],
        )]);
        let rules = MissionSections::from([(
            "audiovisual".into(),
            vec![("AmbientChangeStep".into(), ".2".into())],
        )]);
        let e = Environment::read(Some(&map), Some(&rules));
        assert_eq!((e.map.ambient, e.map.ground, e.map.level), (800, 50, 8));
        assert_eq!(e.map.tint, [900, 1000, 1000]);
        assert_eq!(e.storm.tint, [300, 400, 600]);
        assert_eq!(e.dominator.tint, [850, 200, 300]);
        assert!(e.storm.force_tint && e.dominator.force_tint && !e.map.force_tint);
        assert_eq!(e.dominator_interval, 9);
        assert_eq!(e.ambient_step_1000, 200);
    }

    #[test]
    fn ambient_steps_without_hard_cut() {
        assert_eq!(advance_ambient(1000, 1500, 0, 9, 200), 1000);
        assert_eq!(advance_ambient(1000, 1500, 8, 9, 200), 1000);
        assert_eq!(advance_ambient(1000, 1500, 9, 9, 200), 1200);
        assert_eq!(advance_ambient(1000, 1500, 18, 9, 200), 1400);
        assert_eq!(advance_ambient(1000, 1500, 27, 9, 200), 1500);
        assert_eq!(advance_ambient(1500, 1000, 9, 9, 200), 1300);
        assert_eq!(advance_ambient(1000, 1500, 100, 1, 0), 1500);
    }
}
