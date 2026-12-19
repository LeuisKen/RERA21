//! LightningStorm: deferment → manifest → cloud bolts with scatter.

use rera21_sim::battle::Battle;

use super::powers::{PowerGlobals, Powers};
use crate::rules::Rules;

const DEFAULT_DEFERMENT: u32 = 50;
const DEFAULT_DURATION: u32 = 300;
const DEFAULT_DAMAGE: i32 = 250;
const DEFAULT_HIT_DELAY: u32 = 15;
const DEFAULT_SCATTER_DELAY: u32 = 20;
const DEFAULT_CELL_SPREAD: i32 = 8;
const DEFAULT_SEPARATION: i32 = 3;
const DEFAULT_CLOUD_TICKS: u32 = 60;

#[derive(Clone, Debug, Default)]
pub(super) struct WeatherGlobals {
    pub deferment: u32,
    pub duration: u32,
    pub damage: i32,
    pub hit_delay: u32,
    pub scatter_delay: u32,
    pub cell_spread: i32,
    pub separation: i32,
    pub warhead: String,
    pub cloud_ticks: Vec<u32>,
}

impl WeatherGlobals {
    pub(super) fn parse(
        deferment: Option<u32>,
        duration: Option<u32>,
        damage: Option<i32>,
        hit_delay: Option<u32>,
        scatter_delay: Option<u32>,
        cell_spread: Option<i32>,
        separation: Option<i32>,
        warhead: &str,
    ) -> Self {
        Self {
            deferment: deferment.unwrap_or(DEFAULT_DEFERMENT),
            duration: duration.unwrap_or(DEFAULT_DURATION).max(1),
            damage: damage.unwrap_or(DEFAULT_DAMAGE).max(0),
            hit_delay: hit_delay.unwrap_or(DEFAULT_HIT_DELAY).max(1),
            scatter_delay: scatter_delay.unwrap_or(DEFAULT_SCATTER_DELAY).max(1),
            cell_spread: cell_spread.unwrap_or(DEFAULT_CELL_SPREAD).max(0),
            separation: separation.unwrap_or(DEFAULT_SEPARATION).max(0),
            warhead: warhead.to_string(),
            cloud_ticks: Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
struct Cloud {
    x: i32,
    y: i32,
    duration: u32,
    left: u32,
}

enum StormState {
    Approaching,
    Manifesting,
}

pub(super) struct LightningEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
    state: StormState,
    start_left: u32,
    end_left: u32,
    next_direct: u32,
    next_scatter: u32,
    clouds: Vec<Cloud>,
}

impl LightningEffect {
    pub(super) fn visible(&self) -> bool {
        matches!(self.state, StormState::Manifesting)
    }

    pub(super) fn new(side: u8, x: i32, y: i32, g: &WeatherGlobals) -> Self {
        Self {
            side,
            x,
            y,
            state: StormState::Approaching,
            start_left: g.deferment,
            end_left: g.duration,
            next_direct: 0,
            next_scatter: 0,
            clouds: Vec::new(),
        }
    }

    /// Returns true when finished.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        globals: &PowerGlobals,
        powers: &mut Powers,
    ) -> bool {
        let g = &globals.weather;
        match self.state {
            StormState::Approaching => {
                if self.start_left > 0 {
                    self.start_left -= 1;
                } else {
                    self.state = StormState::Manifesting;
                }
            }
            StormState::Manifesting => {}
        }
        if matches!(self.state, StormState::Manifesting) {
            if self.end_left > 0 {
                self.end_left -= 1;
                if self.next_direct > 0 {
                    self.next_direct -= 1;
                }
                if self.next_direct == 0 {
                    self.next_direct = g.hit_delay;
                    self.spawn_cloud(self.x, self.y, g, powers);
                }
                if self.next_scatter > 0 {
                    self.next_scatter -= 1;
                }
                if self.next_scatter == 0 {
                    self.next_scatter = g.scatter_delay;
                    if let Some((sx, sy)) = self.pick_scatter(battle, g, powers) {
                        self.spawn_cloud(sx, sy, g, powers);
                    }
                }
            }
            let damage = self.resolve_damage(rules, g);
            let mut i = 0;
            while i < self.clouds.len() {
                if self.clouds[i].left == 0 {
                    self.clouds.swap_remove(i);
                    continue;
                }
                self.clouds[i].left -= 1;
                if self.clouds[i].left == self.clouds[i].duration / 2 {
                    let (cx, cy) = (self.clouds[i].x, self.clouds[i].y);
                    let tick = battle.tick_count();
                    let verses = rules
                        .warhead(&g.warhead)
                        .map(|wh| wh.verses.as_slice())
                        .unwrap_or(&[]);
                    if let Some(id) = battle.power_occupant(cx, cy) {
                        // allows_hit dedups same victim within the tick; firer
                        // unit id stays 0 (no cloud techno). Side is storm owner.
                        if powers.allows_hit(id, tick) {
                            let _ = battle.power_damage_versed(
                                id, damage, 0, self.side, verses,
                            );
                        }
                    }
                }
                // Drop on the expiry tick so the last cloud does not hold the
                // ion sky for an extra zero-life frame.
                if self.clouds[i].left == 0 {
                    self.clouds.swap_remove(i);
                } else {
                    i += 1;
                }
            }
            if self.clouds.is_empty() && self.end_left == 0 {
                return true;
            }
        }
        false
    }

    fn resolve_damage(&self, rules: &Rules, g: &WeatherGlobals) -> i32 {
        if g.warhead.is_empty() {
            return g.damage;
        }
        // Prefer warhead-only path: damage stays from LightningDamage.
        let _ = rules.warhead(&g.warhead);
        g.damage
    }

    fn spawn_cloud(&mut self, x: i32, y: i32, g: &WeatherGlobals, powers: &mut Powers) {
        let duration = match g.cloud_ticks.as_slice() {
            [] => DEFAULT_CLOUD_TICKS,
            [v] => *v,
            ticks => ticks[powers.next_rand((ticks.len()-1) as u32) as usize],
        };
        self.clouds.push(Cloud {
            x,
            y,
            duration,
            left: duration,
        });
    }

    fn pick_scatter(
        &self,
        battle: &Battle,
        g: &WeatherGlobals,
        powers: &mut Powers,
    ) -> Option<(i32, i32)> {
        let half = g.cell_spread / 2;
        if half <= 0 {
            return None;
        }
        // Up to 16 attempts with deterministic RNG.
        for _ in 0..16 {
            let dx = powers.next_rand((half * 2) as u32) as i32 - half;
            let dy = powers.next_rand((half * 2) as u32) as i32 - half;
            let x = self.x.saturating_add(dx);
            let y = self.y.saturating_add(dy);
            if !battle.power_in_bounds(x, y) {
                continue;
            }
            let sep = g.separation;
            let far = self.clouds.iter().all(|c| {
                (c.x - x).abs().max((c.y - y).abs()) >= sep
            });
            if far {
                return Some((x, y));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::powers::{PowerGlobals, Powers};
    use crate::rules::Rules;
    use rera21_sim::battle::Battle;
    use std::collections::BTreeMap;

    #[test]
    fn lighting_waits_for_manifest_not_deferment() {
        let g = WeatherGlobals::parse(
            Some(3),
            Some(5),
            Some(10),
            Some(2),
            Some(4),
            Some(2),
            Some(1),
            "",
        );
        let mut fx = LightningEffect::new(0, 2, 2, &g);
        assert!(!fx.visible(), "approaching must not tint the sky");
        let blocked = vec![false; 16];
        let mut battle = Battle::new(4, 4, vec![], blocked);
        let rules = Rules::new(&BTreeMap::new());
        let globals = PowerGlobals {
            weather: g.clone(),
            ..PowerGlobals::default()
        };
        let mut powers = Powers::default();
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers)); // 3→2
        assert!(!fx.visible());
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers)); // 2→1
        assert!(!fx.visible());
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers)); // 1→0
        assert!(!fx.visible(), "still approaching at zero deferment");
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers)); // → manifest
        assert!(fx.visible(), "manifest starts ion sky profile");
        assert_eq!(fx.clouds[0].duration, DEFAULT_CLOUD_TICKS);
        for _ in 0..DEFAULT_CLOUD_TICKS-1 {
            assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
        }
        assert!(fx.visible());
        assert!((0..8).any(|_| fx.tick(&mut battle,&rules,&globals,&mut powers)));
    }

    #[test]
    fn last_cloud_expires_and_restores_sky_same_tick() {
        // One short cloud, no follow-up bolts: end_left drains on the spawn tick.
        let mut g = WeatherGlobals::parse(
            Some(0),
            Some(1),
            Some(10),
            Some(99),
            Some(99),
            Some(0),
            Some(1),
            "",
        );
        g.cloud_ticks = vec![4];
        let mut fx = LightningEffect::new(0, 2, 2, &g);
        let blocked = vec![false; 16];
        let mut battle = Battle::new(4, 4, vec![], blocked);
        let rules = Rules::new(&BTreeMap::new());
        let globals = PowerGlobals {
            weather: g,
            ..PowerGlobals::default()
        };
        let mut powers = Powers::default();

        // Deferment 0 → manifest + spawn on first tick; cloud left 4→3, end_left→0.
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
        assert!(fx.visible());
        assert_eq!(fx.clouds.len(), 1);
        assert_eq!(fx.clouds[0].left, 3);
        assert_eq!(fx.end_left, 0);

        // Still alive while left counts down (3→2→1).
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
        assert_eq!(fx.clouds[0].left, 2);
        assert!(fx.visible());
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
        assert_eq!(fx.clouds[0].left, 1);
        assert!(fx.visible());

        // Expiry tick: left 1→0 removes the last cloud and finishes — sky restores now,
        // not one zero-life frame later.
        assert!(
            fx.tick(&mut battle, &rules, &globals, &mut powers),
            "last cloud expiry must finish the storm on the same tick"
        );
        assert!(fx.clouds.is_empty());
        assert_eq!(fx.end_left, 0);
    }
}
