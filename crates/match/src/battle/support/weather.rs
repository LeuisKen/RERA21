//! LightningStorm: deferment → manifest → cloud bolts with scatter.

use rera21_sim::battle::{Battle, PowerPhase};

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
/// Announcements repeat every fifteen game seconds of the countdown.
const WARNING_INTERVAL: u32 = 15 * 15;

#[derive(Clone, Debug, Default)]
pub(super) struct WeatherGlobals {
    pub deferment: u32,
    pub print_text: bool,
    pub duration: u32,
    pub damage: i32,
    pub hit_delay: u32,
    pub scatter_delay: u32,
    pub cell_spread: i32,
    pub separation: i32,
    pub warhead: String,
    pub cloud_ticks: Vec<u32>,
    pub strike_ticks: Vec<u32>,
    pub bolt_count: usize,
    pub bolt_ticks: Vec<u32>,
    pub sound_count: usize,
    pub explosion_ticks: u32,
    pub metallic: rera21_sim::combat::debris::Profile,
    pub cloud_lift: u16,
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
            print_text: true,
            duration: duration.unwrap_or(DEFAULT_DURATION).max(1),
            damage: damage.unwrap_or(DEFAULT_DAMAGE).max(0),
            hit_delay: hit_delay.unwrap_or(DEFAULT_HIT_DELAY).max(1),
            scatter_delay: scatter_delay.unwrap_or(DEFAULT_SCATTER_DELAY).max(1),
            cell_spread: cell_spread.unwrap_or(DEFAULT_CELL_SPREAD).max(0),
            separation: separation.unwrap_or(DEFAULT_SEPARATION).max(0),
            warhead: warhead.to_string(),
            cloud_ticks: Vec::new(),
            strike_ticks: Vec::new(),
            bolt_count: 0,
            bolt_ticks: Vec::new(),
            sound_count: 0,
            explosion_ticks: 0,
            metallic: Default::default(),
            cloud_lift: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct Cloud {
    x: i32,
    y: i32,
    animation: u64,
    strike_at: Option<u32>,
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

            clouds: Vec::new(),
        }
    }

    /// Returns true when finished.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        _rules: &Rules,
        globals: &PowerGlobals,
        _powers: &mut Powers,
    ) -> bool {
        let g = &globals.weather;
        if !self.visible() {
            if self.start_left > 0 {
                // Only countdown transitions issue warnings. The initial value
                // has not yet been reached by a transition, even for exact multiples.
                if g.print_text
                    && self.start_left < g.deferment
                    && self.start_left.is_multiple_of(WARNING_INTERVAL)
                {
                    battle.power_visual(self.side, self.x, self.y, PowerPhase::StormApproaching);
                }
                self.start_left -= 1;
                return false;
            }
            self.state = StormState::Manifesting;
            if g.deferment > 0 {
                battle.begin_storm_outage(self.side, self.end_left);
            }
            if g.print_text {
                battle.power_visual(self.side, self.x, self.y, PowerPhase::StormStart);
            }
        }

        self.clouds
            .retain(|cloud| battle.impact_logic_age(cloud.animation).is_some());
        self.end_left == 0 && self.clouds.is_empty()
    }

    /// The weather pass precedes the world object pass. A cloud which
    /// crossed its middle during the last visit discharges exactly once.
    pub(super) fn discharge(&mut self, battle: &mut Battle, rules: &Rules, g: &WeatherGlobals) {
        for cloud in self.clouds.iter_mut().rev() {
            let Some(strike) = cloud.strike_at else {
                continue;
            };
            if !battle
                .impact_logic_age(cloud.animation)
                .is_some_and(|age| age >= strike)
            {
                continue;
            }
            cloud.strike_at = None;
            let (x, y) = (cloud.x, cloud.y);
            let variant = (g.bolt_count > 0).then(|| battle.power_variant(g.bolt_count) as u16);
            let ticks = variant
                .and_then(|i| g.bolt_ticks.get(usize::from(i)))
                .copied()
                .unwrap_or(0);
            let animation = battle.admit_power_animation(ticks);
            // Selection is part of the world stream, even when audio is muted.
            let sound = (g.sound_count > 0).then(|| battle.power_variant(g.sound_count) as u16);
            battle.power_visual(
                self.side,
                x,
                y,
                PowerPhase::StormBolt {
                    variant,
                    sound,
                    animation,
                },
            );
            let animation = battle.admit_power_animation(g.explosion_ticks);
            battle.power_visual(self.side, x, y, PowerPhase::StormImpact { animation });
            if let Some(wh) = rules.warhead(&g.warhead) {
                let before = battle.strike_site(x, y);
                super::strikes::power_blast(battle, self.side, 0, x, y, g.damage, wh);
                battle.finish_lightning(self.side, x, y, before, &g.metallic);
            }
        }
        // The environment visits the outgoing world frame before actors.
        // Resolve all mature bolts before consuming the next cloud's draws.
        // Inserting it here also gives it its first animation visit this step.
        if !self.visible() || self.end_left == 0 {
            return;
        }
        self.end_left -= 1;
        let frame = battle.tick_count().saturating_sub(1);
        if frame.is_multiple_of(g.hit_delay.max(1)) {
            self.spawn_cloud(self.x, self.y, g, battle);
        }
        if g.scatter_delay != 0
            && g.cell_spread > 0
            && frame.is_multiple_of(g.scatter_delay)
            && let Some((x, y)) = self.pick_scatter(battle, g)
        {
            self.spawn_cloud(x, y, g, battle);
        }
    }

    fn spawn_cloud(&mut self, x: i32, y: i32, g: &WeatherGlobals, battle: &mut Battle) {
        let (index, duration) = if g.cloud_ticks.is_empty() {
            (0, DEFAULT_CLOUD_TICKS)
        } else {
            let i = battle.power_variant(g.cloud_ticks.len());
            (i, g.cloud_ticks[i])
        };
        if duration == 0 {
            return;
        }
        let strike_at = g
            .strike_ticks
            .get(index)
            .copied()
            .unwrap_or(duration / 2 + 1);
        let animation = battle.admit_power_animation(duration);
        self.clouds.push(Cloud {
            x,
            y,
            animation,
            strike_at: Some(strike_at),
        });
        battle.power_visual(
            self.side,
            x,
            y,
            PowerPhase::StormCloud {
                variant: index as u16,
                lift: g.cloud_lift,
                animation,
            },
        );
    }

    fn pick_scatter(&self, battle: &mut Battle, g: &WeatherGlobals) -> Option<(i32, i32)> {
        let half = (g.cell_spread / 2) as u32;
        for _ in 0..3 {
            let x = self.x.saturating_add(battle.power_scatter(half));
            let y = self.y.saturating_add(battle.power_scatter(half));
            if battle.power_in_bounds(x, y)
                && self
                    .clouds
                    .iter()
                    .all(|c| (c.x - x).abs() + (c.y - y).abs() >= g.separation)
            {
                return Some((x, y));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::powers::{PowerGlobals, Powers};
    use super::*;
    use crate::rules::Rules;
    use rera21_sim::battle::Battle;
    use std::collections::BTreeMap;

    #[test]
    fn strike_is_consumed_once_before_object_visits_and_dispatches_sound_with_the_bolt() {
        use rera21_sim::battle::CombatVisualKind;
        let g = WeatherGlobals {
            cloud_ticks: vec![6],
            strike_ticks: vec![2],
            bolt_count: 1,
            bolt_ticks: vec![4],
            sound_count: 1,
            explosion_ticks: 6,
            ..Default::default()
        };
        let rules = Rules::new(&BTreeMap::new());
        let mut battle = Battle::new(4, 4, vec![], vec![false; 16]);
        battle.set_campaign(true);
        let mut fx = LightningEffect::new(0, 2, 2, &g);
        fx.spawn_cloud(2, 2, &g, &mut battle);
        for step in 1..=6 {
            battle.tick_with_environment(|b| fx.discharge(b, &rules, &g));
            let phases: Vec<_> = battle
                .combat_visuals()
                .iter()
                .filter_map(|event| {
                    if let CombatVisualKind::Power(phase) = event.kind {
                        Some(phase)
                    } else {
                        None
                    }
                })
                .collect();
            if step == 4 {
                let [
                    PowerPhase::StormBolt {
                        variant: Some(0),
                        sound: Some(0),
                        animation: bolt,
                    },
                    PowerPhase::StormImpact { animation: hit },
                ] = phases[..]
                else {
                    panic!("unexpected strike events {phases:?}");
                };
                assert!(bolt > 0 && hit > bolt);
                assert_eq!(battle.impact_age(bolt), Some(0));
                assert_eq!(battle.impact_age(hit), Some(0));
            } else {
                assert!(phases.is_empty());
            }
        }
    }

    #[test]
    fn warning_edges_follow_countdown_without_affecting_the_storm() {
        use rera21_sim::battle::CombatVisualKind;
        fn phases(delay: u32, print_text: bool) -> Vec<(u32, PowerPhase)> {
            let rules = Rules::new(&BTreeMap::new());
            let weather = WeatherGlobals {
                deferment: delay,
                print_text,
                duration: 10,
                hit_delay: u32::MAX,
                ..Default::default()
            };
            let mut fx = LightningEffect::new(0, 2, 2, &weather);
            let globals = PowerGlobals {
                weather,
                ..Default::default()
            };
            let mut powers = Powers::default();
            let mut battle = Battle::new(4, 4, vec![], vec![false; 16]);
            let mut seen = Vec::new();
            for step in 1..=delay + 2 {
                battle.tick();
                fx.tick(&mut battle, &rules, &globals, &mut powers);
                assert_eq!(fx.visible(), step > delay);
                for event in battle.combat_visuals() {
                    if let CombatVisualKind::Power(phase) = event.kind {
                        seen.push((event.tick, phase));
                    }
                }
            }
            seen
        }
        use PowerPhase::{StormApproaching, StormStart};
        assert_eq!(
            phases(250, true),
            [(26, StormApproaching), (251, StormStart)]
        );
        assert_eq!(
            phases(451, true),
            [
                (2, StormApproaching),
                (227, StormApproaching),
                (452, StormStart)
            ]
        );
        assert_eq!(phases(225, true), [(226, StormStart)]);
        assert_eq!(phases(0, true), [(1, StormStart)]);
        assert!(phases(250, false).is_empty());
    }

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
        battle.set_campaign(true);
        assert!(fx.clouds.is_empty());
        battle.tick_with_environment(|b| fx.discharge(b, &rules, &globals.weather));
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
        let cloud = fx.clouds[0].animation;
        assert_eq!(battle.impact_age(cloud), Some(0));
        for _ in 1..DEFAULT_CLOUD_TICKS {
            battle.tick_with_environment(|b| fx.discharge(b, &rules, &globals.weather));
            assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
        }
        assert!(battle.impact_age(cloud).is_some());
        assert!(fx.visible());
        assert!((0..16).any(|_| {
            battle.tick_with_environment(|b| fx.discharge(b, &rules, &globals.weather));
            fx.tick(&mut battle, &rules, &globals, &mut powers)
        }));
        assert_eq!(battle.impact_age(cloud), None);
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

        battle.set_campaign(true);
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
        assert!(fx.visible());
        assert!(fx.clouds.is_empty());
        assert_eq!(fx.end_left, 1);
        battle.tick_with_environment(|b| fx.discharge(b, &rules, &globals.weather));
        assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
        assert_eq!(fx.clouds.len(), 1);
        let animation = fx.clouds[0].animation;
        assert_eq!(fx.end_left, 0);
        assert_eq!(battle.impact_age(animation), Some(0));
        assert!(fx.clouds[0].strike_at.is_some());
        for age in 1..4 {
            battle.tick_with_environment(|b| fx.discharge(b, &rules, &globals.weather));
            assert!(!fx.tick(&mut battle, &rules, &globals, &mut powers));
            assert_eq!(battle.impact_age(animation), Some(age));
            assert!(fx.clouds[0].strike_at.is_some());
        }
        battle.tick_with_environment(|b| fx.discharge(b, &rules, &globals.weather));
        assert!(fx.tick(&mut battle, &rules, &globals, &mut powers));
        assert_eq!(battle.impact_age(animation), None);
        assert!(fx.clouds.is_empty());
        assert_eq!(fx.end_left, 0);
    }
}
