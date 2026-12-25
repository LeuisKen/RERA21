//! Building light sources are sampled in map space before material selection.
//! They share the ground lighting pass with radiation. Alpha sprites still
//! composite against the finished scene and do not contribute a cell sample.
use super::lighting::Lamp;
use super::{BattleResponse, BattleSession, Decor, Terrain, live_building_key};
use crate::lighting::FrameLight;
use rera21_match::battle::LocalLight;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct CellLights {
    cells: HashMap<(i32, i32), LocalLight>,
    revision: u64,
}

impl CellLights {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn at(&self, x: i32, y: i32) -> Option<LocalLight> {
        (!self.cells.is_empty())
            .then(|| self.cells.get(&(x, y)).copied())
            .flatten()
    }

    fn add_lamp(&mut self, lamp: &Lamp, limit: i64) {
        let radius = i64::from(lamp.visibility as i32);
        if radius <= 0 {
            return;
        }
        // Both the emitting foundation and the receiving cell use their centers.
        // The common half-cell offset cancels, including even foundations.
        let cx = (lamp.rx * 256.) as i64;
        let cy = (lamp.ry * 256.) as i64;
        let bounds = |center: i64| {
            (center - radius).div_euclid(256).max(0)..=(center + radius).div_euclid(256).min(limit)
        };
        let scale = |n: i32, weight: i64| (i64::from(n) * weight / 1000) as i32;
        for y in bounds(cy) {
            let dy = (y * 256 - cy).abs();
            if dy >= radius {
                continue;
            }
            let span = (radius * radius - dy * dy).isqrt();
            let start = (cx - span + 255).div_euclid(256).max(0);
            let end = (cx + span).div_euclid(256).min(limit);
            for x in start..=end {
                let dx = x * 256 - cx;
                let distance = (dx * dx + dy * dy).isqrt();
                let weight = (radius - distance) * 1000 / radius;
                if weight == 0 {
                    continue;
                }
                let dest = self.cells.entry((x as i32, y as i32)).or_default();
                dest.power = dest.power.saturating_add(scale(lamp.sample.power, weight));
                for (channel, value) in dest.tint.iter_mut().zip(lamp.sample.tint) {
                    *channel = channel.saturating_add(scale(value, weight));
                }
            }
        }
    }
}

impl Decor {
    pub(crate) fn frame_light<'a>(&'a self, session: Option<&'a BattleSession>) -> FrameLight<'a> {
        FrameLight::new(session).with_lamps(&self.cell_lights)
    }

    pub(crate) fn prepare_lights(&mut self, land: &Terrain, state: &BattleResponse) {
        if self.lamp_recipes.is_empty()
            && self.alpha_recipes.is_empty()
            && self.lamps.items.is_empty()
        {
            return;
        }
        let BattleResponse::State { units, .. } = state else {
            return;
        };
        let key = live_building_key(units);
        let live = self.live_lamps.get_mut();
        if live.key == Some(key) {
            return;
        }
        live.key = Some(key);
        live.alphas.clear();
        let scratch = &mut self.next_lamps;
        scratch.clear();
        for unit in units.iter().filter(|u| u.kind == 2 && u.hp > 0) {
            let Some(id) = unit.type_id.as_deref().map(str::trim) else {
                continue;
            };
            // An independent map emitter can also have a tactical proxy.
            // Revealing that proxy through shroud must not add a second light.
            if self
                .static_emitters
                .get(&(unit.x, unit.y))
                .is_some_and(|name| name.eq_ignore_ascii_case(id))
            {
                continue;
            }
            let key = id.to_ascii_lowercase();
            if let Some(recipe) = self.lamp_recipes.get(&key) {
                let (x, y) = recipe.center(unit.x, unit.y);
                scratch.push(recipe.to_lamp(x, y));
            }
            if let Some(recipe) = self.alpha_recipes.get(&key) {
                let (x, y) = recipe.center(unit.x, unit.y);
                live.alphas.push(recipe.to_sprite(x, y));
            }
        }
        if self.cell_lights.revision != 0 && *scratch == live.items {
            return;
        }
        std::mem::swap(&mut live.items, scratch);
        let limit = land
            .map
            .width
            .saturating_add(land.map.height)
            .min(i32::MAX as usize) as i64;
        self.cell_lights.cells.clear();
        for lamp in self.lamps.items.iter().chain(&live.items) {
            self.cell_lights.add_lamp(lamp, limit);
        }
        self.cell_lights.revision = self.cell_lights.revision.wrapping_add(1).max(1);
    }
}

#[cfg(test)]
mod tests {
    use super::super::lighting::Lamps;
    use super::*;

    #[test]
    fn contributions_use_cell_distance_and_keep_signed_intensity_separate_from_tint() {
        let mut lamps = Lamps::default();
        let fields = HashMap::from([
            ("LightVisibility".into(), "512".into()),
            ("LightIntensity".into(), "-0.15".into()),
            ("LightRedTint".into(), "0.1".into()),
            ("LightGreenTint".into(), "0,01".into()),
            ("LightBlueTint".into(), "70%".into()),
        ]);
        let recipe = lamps.recipe_from_rules(&fields, (1, 1)).unwrap();
        let mut grid = CellLights::default();
        grid.add_lamp(&recipe.to_lamp(7., 7.), 20);
        assert_eq!(
            grid.at(7, 7),
            Some(LocalLight {
                power: -149,
                tint: [100, 0, 700]
            })
        );
        assert_eq!(
            grid.at(7, 8),
            Some(LocalLight {
                power: -74,
                tint: [50, 0, 350]
            })
        );
        assert_eq!(grid.at(9, 7), None);
        grid.add_lamp(&recipe.to_lamp(7., 8.), 20);
        assert_eq!(grid.at(7, 8).unwrap().tint, [150, 0, 1050]);
    }

    #[test]
    fn fractional_centers_are_symmetric_and_unbounded_input_is_clipped_by_map() {
        let mut lamps = Lamps::default();
        let fields = HashMap::from([
            ("LightVisibility".into(), "2147483647".into()),
            ("LightIntensity".into(), "0.2".into()),
        ]);
        let recipe = lamps.recipe_from_rules(&fields, (2, 2)).unwrap();
        let mut grid = CellLights::default();
        let (x, y) = recipe.center(1, 1);
        grid.add_lamp(&recipe.to_lamp(x, y), 3);
        assert_eq!(grid.cells.len(), 16);
        assert_eq!(grid.at(1, 1), grid.at(2, 2));
    }
}
