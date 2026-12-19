//! Observations used only when a house has an opportunity to form a team.

use super::{Battle, Opponent, Rules, SIDE_NEUTRAL, StrategyShare, TriggerObs, UnitMeta};
use super::{FACTORY_INFANTRY, FACTORY_UNIT, KIND_INFANTRY, KIND_VEHICLE};
use super::{legal_produce_with, meets_prerequisites, techno_armed};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HouseSample {
    pub(super) credits: u32,
    pub(super) power: i32,
    pub(super) iron: bool,
    pub(super) chrono: bool,
}

impl Opponent {
    pub(in crate::battle) fn set_country(&mut self, country: &str) {
        self.country = Some(country.into());
    }

    /// Sample all seats before the first can spend money this tick. No AI
    /// may see a different balance just because it runs later in seat order.
    pub(in crate::battle) fn sample_houses(
        share: &mut StrategyShare,
        ais: &[Self],
        b: &Battle,
        income: &[u32; 256],
        factory: &super::super::factory::Factory,
        support: &super::super::support::Support,
    ) {
        if b.tick_count() % super::SKIRMISH_PLAN_MOD != 0 {
            return;
        }
        let last = ais.iter().map(|ai| ai.side).max().unwrap_or(0);
        share
            .houses
            .resize(usize::from(last) + 1, HouseSample::default());
        share.houses[0] = HouseSample {
            credits: b.credits(),
            power: factory.power_balance(),
            ..HouseSample::default()
        };
        for ai in ais {
            let side = ai.side;
            let iron = support.team_super_gate(side, true);
            let chrono = support.team_super_gate(side, false);
            share.houses[usize::from(side)] = HouseSample {
                credits: ai.credits.saturating_add(income[usize::from(side)]),
                power: ai.power_out.saturating_sub(ai.power_drain),
                iron: iron.ready || iron.nearly,
                chrono: chrono.ready || chrono.nearly,
            };
        }
    }

    #[cfg(test)]
    pub(super) fn advance_triggers(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        self.recruit(b, rules, meta, &StrategyShare::default());
    }

    pub(super) fn recruit(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        share: &StrategyShare,
    ) {
        self.triggers
            .bind_teams(rules, self.country.as_deref(), self.level);
        if !self.triggers.is_authored() && !self.triggers.has_catalog() {
            let (inf, veh) = super::army_types(self.faction);
            self.triggers.ensure_default_assault(
                inf,
                veh,
                rules.get(inf).map_or(200, |t| t.cost),
                rules.get(veh).map_or(700, |t| t.cost),
                self.faction.min(2),
            );
        }
        self.detect_building_losses(b, meta);
        if self.triggers.update_rosters(b, self.side) {
            self.refresh_recruit_needs();
        }
        let enemy = self.threat.enemy();
        let own = share
            .houses
            .get(usize::from(self.side))
            .copied()
            .unwrap_or_default();
        let rival = enemy
            .and_then(|side| share.houses.get(usize::from(side)))
            .copied()
            .unwrap_or_default();
        let obs = TriggerObs {
            credits: self.credits.min(i32::MAX as u32) as i32,
            power_surplus: self.power_out.saturating_sub(self.power_drain),
            iron_nearly: own.iron,
            chrono_nearly: own.chrono,
            country_side: self.faction.min(2),
            team_total: self.triggers.total_team_count(),
            team_defense: self.triggers.defense_team_count(),
            enemy_credits: rival.credits.min(i32::MAX as u32) as i32,
            enemy_power: rival.power,
            ..TriggerObs::default()
        };
        let tick = b.tick_count().max(self.ai_clock);
        self.triggers
            .arm_opening(b, self.side, self.level, &rules.general);
        if !self.triggers.due(tick) {
            return;
        }
        let ratio_roll = {
            let mut x = u32::from(self.side).wrapping_mul(53).wrapping_add(tick);
            x ^= x >> 11;
            1 + (x % 100)
        };
        let factory_inf = self.has_factory(rules, FACTORY_INFANTRY);
        let factory_veh = self.has_factory(rules, FACTORY_UNIT);
        let counts = &mut self.observed_types;
        let mut counted = false;
        let choose = self.triggers.tick_observed(
            tick,
            self.level,
            obs,
            enemy.is_some(),
            ratio_roll,
            |idx, live, o| {
                let team = &rules.skirmish_teams[idx];
                if team.max > 0 && live >= team.max as usize
                    || team.tech_level > self.kit.max_tech
                    || team.team_tech_level > self.kit.max_tech
                {
                    return false;
                }
                // Do not strand the production queue on an unavailable factory
                // or an unbuildable member. Each row is checked as a whole.
                let mut armed = false;
                for m in &team.members {
                    let Some(t) = m.index.and_then(|i| rules.get_by_index(i)) else {
                        return false;
                    };
                    if t.harvester
                        || !legal_produce_with(&self.kit, t)
                        || !rules.faction_owns(self.faction, t)
                        || !rules.meets_stolen_tech(t, self.stolen_mask)
                        || !meets_prerequisites(&self.owned, t)
                        || !(match t.kind {
                            KIND_INFANTRY => factory_inf,
                            KIND_VEHICLE => factory_veh && !t.naval.naval && t.wing.is_none(),
                            _ => false,
                        })
                    {
                        return false;
                    }
                    armed |= !t.special.engineer && !t.no_passive && techno_armed(t);
                }
                if !armed && !team.team_base_defense && !team.base_defense {
                    return false;
                }
                if let Some(object) = team.object.as_deref() {
                    if !counted {
                        counts.fill([0; 3]);
                        for u in b.units().iter().filter(|u| u.hp > 0) {
                            let col = if u.side == self.side {
                                0
                            } else if Some(u.side) == enemy {
                                1
                            } else if u.side == SIDE_NEUTRAL || !b.is_combatant(u.side) {
                                2
                            } else {
                                continue;
                            };
                            let Some(t) = meta
                                .get(&u.id)
                                .and_then(|m| m.type_id.as_deref())
                                .and_then(|name| rules.get(name))
                            else {
                                continue;
                            };
                            let i = usize::from(t.index);
                            if counts.len() <= i {
                                counts.resize(i + 1, [0; 3]);
                            }
                            counts[i][col] += 1;
                        }
                        counted = true;
                    }
                    let Some(t) = rules.get(object) else {
                        return false;
                    };
                    let [ours, theirs, neutral] = counts
                        .get(usize::from(t.index))
                        .copied()
                        .unwrap_or_default();
                    o.own_type_count = ours;
                    o.enemy_type_count = theirs;
                    o.neutral_type_count = neutral;
                }
                true
            },
        );
        if choose.is_some() {
            self.refresh_recruit_needs();
        }
    }
}

impl Opponent {
    /// Resolve additional tech from the active rules, including national
    /// alternatives. Do not keep ordering a second copy during buildup.
    pub(super) fn expand_technology(&mut self, rules: &Rules) -> bool {
        use crate::rules::PrereqCategory::{Power, Radar, Tech};
        if !rules.has_skirmish_teams {
            return false;
        }
        let allowed = |ai: &Self, id: &str| {
            rules.get(id).is_some_and(|t| {
                t.kind == super::KIND_BUILDING
                    && rules.faction_owns(ai.faction, t)
                    && rules.available_to_country(t, ai.country.as_deref())
                    && ai.can_afford(rules, id)
            })
        };
        for group in [Radar, Tech] {
            let list = rules.general.prereq_list(group);
            if list.iter().any(|id| self.owns(id)) {
                continue;
            }
            if list
                .iter()
                .any(|id| self.expanding.iter().any(|x| super::eq_id(x, id)))
            {
                return true;
            }
            let Some(id) = list.iter().find(|id| allowed(self, id)) else {
                continue;
            };
            let power = rules.get(id).map_or(0, |t| t.power);
            if self.power_out.saturating_add(power) < self.power_drain {
                let generators = rules.general.prereq_list(Power);
                if generators
                    .iter()
                    .any(|id| self.expanding.iter().any(|x| super::eq_id(x, id)))
                {
                    return true;
                }
                if let Some(g) = generators
                    .iter()
                    .find(|id| allowed(self, id) && rules.get(id).is_some_and(|t| t.power > 0))
                {
                    return self.try_start(rules, g);
                }
            }
            return self.try_start(rules, id);
        }
        false
    }
}
