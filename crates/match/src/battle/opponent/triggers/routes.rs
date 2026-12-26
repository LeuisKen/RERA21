//! Activity of recruited teams is separate from the production lanes. A
//! completed task force starts its own script and retains its team slot until
//! the route ends or the last member is lost.
mod commands;
use super::super::{Battle, Rules, StrategyShare, UnitMeta, live_unit};
use super::{ForceMember, Formation, TriggerEngine};
use crate::rules::ai_plan::Programs;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub(super) struct Support {
    pub(super) team: usize,
    pub(super) defending: bool,
    pub(super) created_tick: u32,
    pub(super) force: Vec<ForceMember>,
    assigned: Vec<(u32, usize)>,
}

impl Support {
    pub(super) fn accept(&mut self, name: &str, id: u32) {
        if self.assigned.iter().any(|&(unit, _)| unit == id) {
            return;
        }
        if let Some((i, row)) = self.force.iter_mut().enumerate().find(|(_, row)| {
            row.count > 0 && row.type_id().is_some_and(|t| t.eq_ignore_ascii_case(name))
        }) {
            row.count -= 1;
            self.assigned.push((id, i));
        }
    }
    pub(super) fn repair_roster(&mut self, alive: impl Fn(u32) -> bool) -> bool {
        let before = self.assigned.len();
        self.assigned.retain(|&(id, index)| {
            if alive(id) {
                return true;
            }
            self.force[index].count += 1;
            false
        });
        self.assigned.len() != before
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Ready,
    Moving(rera21_sim::battle::TeamDestination),
    Scattering,
    Deploying,
    Attacking(u32),
    Guard(u32),
    Mission(i32),
}

#[derive(Clone, Debug)]
pub(super) struct Route {
    source: Option<usize>,
    program: usize,
    pc: usize,
    phase: Phase,
    success: bool,
    detach: Vec<u32>,
    #[cfg(test)]
    pub(super) attack: Option<(u32, usize)>,
    #[cfg(test)]
    pub(super) assembled: usize,
}

impl TriggerEngine {
    pub(in crate::battle::opponent) fn controller_team(&self, id: u32) -> Option<usize> {
        if self.assigned.iter().any(|&(unit, _)| unit == id)
            && let Some(team) = &self.active
        {
            return self.triggers.get(team.trigger_slot).map(|t| t.team);
        }
        if let Some(team) = &self.support
            && team.assigned.iter().any(|&(unit, _)| unit == id)
        {
            return Some(team.team);
        }
        self.deployed
            .iter()
            .find(|team| team.ids.contains(&id))
            .map(|team| team.team)
    }

    pub(in crate::battle::opponent) fn response_roles(&self, slots: &mut Vec<(u32, bool)>) {
        slots.clear();
        if let Some(team) = &self.active {
            slots.extend(self.assigned.iter().map(|&(id, _)| (id, team.base_defense)));
        }
        if let Some(team) = &self.support {
            slots.extend(team.assigned.iter().map(|&(id, _)| (id, team.defending)));
        }
        for team in &self.deployed {
            slots.extend(team.ids.iter().map(|&id| (id, team.defending)));
        }
        slots.sort_unstable();
    }

    pub(in crate::battle::opponent) fn respond(
        &mut self,
        b: &mut Battle,
        side: u8,
        id: u32,
        attacker: u32,
        building: u32,
        defending: bool,
    ) -> bool {
        if b.ai_team_attack(side, &[id], attacker) == 0 {
            return false;
        }
        // Each assigned member consumes a scenario draw, including a guard team.
        let rescue = b.next_ai_choice(0..=99) < 66 && !defending;
        self.responders.insert(
            id,
            super::Response {
                attacker,
                building,
                rescue,
            },
        );
        true
    }

    pub(in crate::battle::opponent) fn settle_responses(&mut self, b: &mut Battle, side: u8) {
        self.responders.retain(|&id, response| {
            if b.ai_team_attacking(side, id, response.attacker)
                && b.ai_team_target(side, response.attacker)
            {
                return true;
            }
            if b.can_ai_attack_move(side, id) {
                if response.rescue
                    && live_unit(b, response.building).is_some_and(|u| u.side == side)
                {
                    b.ai_team_coordinate(
                        side,
                        &[id],
                        rera21_sim::battle::TeamDestination::Building(response.building),
                        0,
                        true,
                        true,
                    );
                } else {
                    b.ai_area_guard(side, id);
                }
            }
            false
        });
    }

    pub(in crate::battle::opponent) fn request_support(
        &mut self,
        slot: usize,
        tick: u32,
        rules: &Rules,
        country: Option<&str>,
        faction: u8,
        level: u8,
        max_tech: i32,
        mut available: impl FnMut(&super::super::Techno, u32) -> bool,
    ) {
        let row = super::difficulty_row(level);
        if self.support.is_some() || self.total_teams >= self.total_cap[row] {
            return;
        }
        let Some(plan) = rules.ai_plan.as_ref() else {
            return;
        };
        let Some(team) = self
            .triggers
            .get(slot)
            .and_then(|t| t.rule)
            .and_then(|i| rules.skirmish_teams[i].secondary_team.as_deref())
            .and_then(|id| plan.programs.team(id))
        else {
            return;
        };
        let def = &plan.programs.teams[team];
        let living = self.deployed.iter().filter(|d| d.team == team).count()
            + usize::from(self.triggers[slot].team == team);
        if def.script.is_none()
            || def.members.is_empty()
            || def.tech > max_tech
            || (def.max >= 0 && living >= def.max as usize)
            || (def.defending && self.defense_teams >= self.max_defense[row])
            || def
                .house
                .as_ref()
                .is_some_and(|h| !country.is_some_and(|c| h.eq_ignore_ascii_case(c)))
        {
            return;
        }
        let mut force = Vec::with_capacity(def.members.len());
        for member in &def.members {
            let Some(t) = member.index.and_then(|id| rules.get_by_index(id)) else {
                return;
            };
            if t.harvester
                || t.cost == 0
                || !(0..=max_tech).contains(&t.tech_level)
                || !rules.available_to_country(t, country)
                || !rules.faction_owns(faction, t)
                || !available(t, member.count)
            {
                return;
            }
            force.push(
                ForceMember {
                    class: super::super::production::recruit_class(rules, t),
                    count: member.count,
                    cost: t.cost,
                    ..ForceMember::default()
                }
                .with_type(&t.id),
            );
        }
        self.support = Some(Support {
            team,
            created_tick: tick,
            defending: def.defending,
            force,
            assigned: Vec::new(),
        });
        self.total_teams += 1;
        self.defense_teams += u32::from(def.defending);
    }

    pub(super) fn retire(&mut self, defending: bool) {
        self.total_teams = self.total_teams.saturating_sub(1);
        if defending {
            self.defense_teams = self.defense_teams.saturating_sub(1);
        }
    }

    fn launch(
        &mut self,
        programs: &Programs,
        team: usize,
        source: Option<usize>,
        defending: bool,
        assigned: &mut Vec<(u32, usize)>,
    ) {
        let Some(program) = programs.teams.get(team).and_then(|team| team.script) else {
            self.retire(defending);
            assigned.clear();
            if let Some(slot) = source {
                self.update_weight(slot, false);
            }
            return;
        };
        assigned.sort_unstable_by_key(|&(id, row)| (row, id));
        #[cfg(test)]
        let assembled = assigned.len();
        let ids = assigned.drain(..).map(|(id, _)| id).collect();
        self.deployed.push(Formation {
            team,
            defending,
            ids,
            route: Some(Route {
                source,
                program,
                pc: 0,
                phase: Phase::Ready,
                success: false,
                detach: Vec::new(),
                #[cfg(test)]
                attack: None,
                #[cfg(test)]
                assembled,
            }),
        });
    }

    pub(in crate::battle::opponent) fn launch_ready(&mut self, rules: &Rules, b: &Battle) -> bool {
        let Some(plan) = rules.ai_plan.as_ref() else {
            return false;
        };
        let p = &plan.programs;
        let tick = b.tick_count();
        // Keep each completed roster intact while its last recruits walk out.
        // The first script action may stop a member already in gathering range.
        let released =
            |roster: &[(u32, usize)]| roster.iter().all(|&(id, _)| !b.awaiting_factory_exit(id));
        let expired = |at: u32| p.dissolve_delay > 0 && tick.saturating_sub(at) >= p.dissolve_delay;
        let mut changed = false;
        if let Some(active) = &self.active {
            if active.produced >= active.desired && released(&self.assigned) {
                let slot = active.trigger_slot;
                let team = self.triggers[slot].team;
                let defending = active.base_defense;
                let mut assigned = core::mem::take(&mut self.assigned);
                self.active = None;
                self.launch(p, team, Some(slot), defending, &mut assigned);
                self.assigned = assigned;
                changed = true;
            } else if active.produced == 0 && expired(active.created_tick) {
                self.record_outcome(false);
                changed = true;
            }
        }
        if let Some(wing) = &self.support {
            if wing.force.iter().all(|m| m.count == 0) && released(&wing.assigned) {
                let mut wing = self.support.take().unwrap();
                self.launch(p, wing.team, None, wing.defending, &mut wing.assigned);
                changed = true;
            } else if wing.assigned.is_empty() && expired(wing.created_tick) {
                let old = self.support.take().unwrap();
                self.retire(old.defending);
                changed = true;
            }
        }
        changed
    }

    pub(in crate::battle::opponent) fn run_scripts(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        programs: &Programs,
        meta: &mut HashMap<u32, UnitMeta>,
        side: u8,
        enemy: Option<u8>,
        share: &StrategyShare,
        powers: &mut crate::battle::support::Support,
    ) {
        if self.deployed.is_empty() || !b.ai_team_active(side) {
            return;
        }
        let mut ctx = commands::Context {
            b,
            rules,
            programs,
            meta,
            side,
            enemy,
            share,
            powers,
        };
        let mut index = 0;
        while index < self.deployed.len() {
            let group = &mut self.deployed[index];
            let Some(route) = group.route.as_mut() else {
                index += 1;
                continue;
            };
            group.ids.retain(|&id| {
                live_unit(ctx.b, id).is_some_and(|u| u.side == side) || ctx.b.is_carried(id)
            });
            let responding = group.defending
                && !self.responders.is_empty()
                && group.ids.iter().any(|id| self.responders.contains_key(id));
            if responding
                || (!group.ids.is_empty() && route.step(&mut ctx, &mut group.team, &mut group.ids))
            {
                index += 1;
                continue;
            }
            let outcome = (route.source, route.success);
            let retired = self.deployed.remove(index);
            self.retire(retired.defending);
            if let (Some(slot), success) = outcome {
                self.update_weight(slot, success);
            }
        }
    }
}

#[cfg(test)]
mod tests;
