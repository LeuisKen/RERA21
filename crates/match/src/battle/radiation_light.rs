//! Sparse presentation samples. The surface light clock and its planar
//! falloff are independent of the damage pass and terrain elevation.
use super::BattleSession;
use rera21_sim::battle::{RadSite, RadiationRules};
use std::collections::HashMap;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LocalLight {
    pub power: i32,
    pub tint: [i32; 3],
}

/// Built only for rendered sessions. Each cell has a single additive sample.
/// Table order is never used for rendering, targeting or simulation.
pub struct RadiationField {
    cells: HashMap<(i32, i32), LocalLight>,
    revision: u64,
    next: u32,
}

impl BattleSession {
    pub(super) fn reset_radiation_field(&mut self) {
        self.radiation_field.take();
        self.light_revision = self.light_revision.wrapping_add(1).max(1);
    }

    pub(super) fn expire_radiation_field(&mut self) {
        if let (Some(field), Some(b)) = (self.radiation_field.get(), &self.battle) {
            if field.revision != b.radiation_revision() || b.tick_count() >= field.next {
                self.reset_radiation_field();
            }
        }
    }

    pub fn radiation_field(&self) -> Option<(&RadiationField, u64)> {
        let b = self.battle.as_ref()?;
        let sources = b.rad_sites();
        if sources.is_empty() {
            return None;
        }
        let color = self.rules.as_ref()?.general.radiation.color;
        let field = self.radiation_field.get_or_init(|| {
            RadiationField::build(
                sources,
                b.tick_count(),
                b.radiation_rules(),
                color,
                self.environment.snow,
                b.radiation_revision(),
            )
        });
        Some((field, self.light_revision))
    }
}

impl RadiationField {
    pub fn at(&self, x: i32, y: i32) -> Option<LocalLight> {
        self.cells.get(&(x, y)).copied()
    }

    fn build(
        sites: &[RadSite],
        tick: u32,
        rules: RadiationRules,
        color: [u8; 3],
        snow: bool,
        revision: u64,
    ) -> Self {
        let mut field = Self {
            cells: HashMap::new(),
            revision,
            next: u32::MAX,
        };
        let delay = u32::from(rules.light_delay.max(1));
        let mut channels = color.map(i32::from);
        if snow {
            channels[0] = -128;
            channels[2] = -128;
        }
        let base =
            channels.map(|c| ((c * 1000 / 255) * i32::from(rules.tint_factor) / 1000).min(2000));
        for site in sites {
            let remaining = site.light_remaining(tick, rules);
            if remaining == 0 {
                continue;
            }
            let until = site.duration - remaining + delay.min(remaining);
            field.next = field.next.min(site.created_at.saturating_add(until));
            let tint = base
                .map(|v| (i64::from(v) * i64::from(remaining) / i64::from(site.duration)) as i32);
            let power = i32::from(site.light_intensity(tick, rules));
            let extent = i32::from(site.radius_256 / 256);
            let radius = extent * 256 + 128;
            for dy in -extent..=extent {
                for dx in -extent..=extent {
                    let squared = (i64::from(dx * dx + dy * dy)) << 16;
                    if squared >= i64::from(radius).pow(2) {
                        continue;
                    }
                    let weight = (radius - squared.isqrt() as i32) * 1000 / radius;
                    let key = (i32::from(site.x) + dx, i32::from(site.y) + dy);
                    let sample = field.cells.entry(key).or_default();
                    sample.power = sample.power.saturating_add(power * weight / 1000);
                    for (c, value) in sample.tint.iter_mut().zip(tint) {
                        *c = c.saturating_add(value * weight / 1000);
                    }
                }
            }
        }
        field
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn site(x: i16, level: u16) -> RadSite {
        RadSite {
            x,
            y: 3,
            radius_256: 8 * 256 + 128,
            level,
            initial_level: level,
            created_at: 40,
            duration: u32::from(level),
        }
    }
    fn sample(sites: &[RadSite], tick: u32, snow: bool) -> RadiationField {
        let rules = RadiationRules {
            light_factor: 100,
            light_delay: 10,
            level_delay: 15,
            ..Default::default()
        };
        RadiationField::build(sites, tick, rules, [0, 255, 0], snow, 1)
    }

    #[test]
    fn tint_is_independent_of_yield_and_damage_clock() {
        let a = site(3, 100);
        let b = site(3, 500);
        let first = sample(&[a], 49, false);
        assert_eq!(first.next, 50);
        assert_eq!(
            first.at(3, 3),
            Some(LocalLight {
                power: 10,
                tint: [0, 1000, 0]
            })
        );
        assert_eq!(
            sample(&[b], 49, false).at(3, 3),
            Some(LocalLight {
                power: 50,
                tint: [0, 1000, 0]
            })
        );
        assert_eq!(
            sample(&[a], 50, false).at(3, 3),
            Some(LocalLight {
                power: 9,
                tint: [0, 900, 0]
            })
        );
        assert_eq!(sample(&[a], 140, false).at(3, 3), None);
        assert_eq!(first.at(11, 3).unwrap().tint[1], 58);
        assert_eq!(first.at(12, 3), None);
        assert_eq!(
            sample(&[a], 49, true).at(3, 3).unwrap().tint,
            [-501, 1000, -501]
        );
    }

    #[test]
    fn overlapping_lamps_accumulate_before_clipping() {
        let a = site(3, 100);
        let b = site(4, 500);
        let shared = sample(&[a, b], 40, false).at(3, 3);
        assert_eq!(shared, sample(&[b, a], 40, false).at(3, 3));
        assert_eq!(
            shared,
            Some(LocalLight {
                power: 54,
                tint: [0, 1882, 0]
            })
        );
    }
}
