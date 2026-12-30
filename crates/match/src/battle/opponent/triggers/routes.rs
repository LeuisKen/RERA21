//! Activity of recruited teams is separate from the production lanes. A
//! completed task force starts its own script and retains its team slot until
//! the route ends or the last member is lost.
mod commands;
mod replacements;
mod voyage;
use super::super::{Battle, Rules, StrategyShare, UnitMeta, live_unit};
use super::{ForceMember, Formation, TriggerEngine};
use crate::rules::ai_plan::Programs;
pub(in crate::battle::opponent) use commands::ScriptContext;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub(super) struct Support {
    pub(super) team: usize,
    pub(super) defending: bool,
    pub(super) created_tick: u32,
    pub(super) force: Vec<ForceMember>,
    assigned: Vec<(u32, usize)>,
}

/// The computer house that recruits a team.
#[derive(Clone, Copy)]
pub(in crate::battle::opponent) struct TeamOwner<'a> {
    pub country: Option<&'a str>,
    pub faction: u8,
    /// Difficulty of the seat.
    pub level: u8,
    pub max_tech: i32,
}

impl Support {
    pub(super) fn accept(&mut self, name: &str, id: u32) -> bool {
        if self.assigned.iter().any(|&(unit, _)| unit == id) {
            return true;
        }
        if let Some((i, row)) = self.force.iter_mut().enumerate().find(|(_, row)| {
            row.count > 0 && row.type_id().is_some_and(|t| t.eq_ignore_ascii_case(name))
        }) {
            row.count -= 1;
            self.assigned.push((id, i));
            return true;
        }
        false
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
    Sail(voyage::Voyage),
    Ready,
    Moving(rera21_sim::battle::TeamDestination),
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
    vacancies: Option<Box<replacements::Vacancies>>,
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
            .find(|team| {
                team.ids.contains(&id) || team.route.as_ref().is_some_and(|route| route.exiting(id))
            })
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
        owner: TeamOwner<'_>,
        mut available: impl FnMut(&super::super::Techno, u32) -> bool,
    ) {
        let row = super::difficulty_row(owner.level);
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
            || def.tech > owner.max_tech
            || (def.max >= 0 && living >= def.max as usize)
            || (def.defending && self.defense_teams >= self.max_defense[row])
            || def
                .house
                .as_ref()
                .is_some_and(|h| !owner.country.is_some_and(|c| h.eq_ignore_ascii_case(c)))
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
                || !(0..=owner.max_tech).contains(&t.tech_level)
                || !rules.available_to_country(t, owner.country)
                || !rules.faction_owns(owner.faction, t)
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
                vacancies: None,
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
                let passage = active.passage;
                self.active = None;
                let next = self.deployed.len();
                self.launch(p, team, Some(slot), defending, &mut assigned);
                if let Some(passage) = passage
                    && let Some(formation) = self.deployed.get_mut(next)
                    && let Some(&carrier) = formation.ids.last()
                    && let Some(route) = formation.route.as_mut()
                {
                    route.phase =
                        Phase::Sail(voyage::Voyage::begin_crossing(passage, carrier, tick));
                }
                self.assigned = assigned;
                changed = true;
            } else if (active.produced == 0 || active.passage.is_some())
                && expired(active.created_tick)
            {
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

    /// Returns true when a team changed the outstanding factory requests.
    pub(in crate::battle::opponent) fn run_scripts(&mut self, ctx: &mut ScriptContext<'_>) -> bool {
        let side = ctx.side;
        if self.deployed.is_empty() || !ctx.b.ai_team_active(side) {
            return false;
        }
        let mut changed = false;
        let mut index = 0;
        while index < self.deployed.len() {
            let group = &mut self.deployed[index];
            let Some(route) = group.route.as_ref() else {
                index += 1;
                continue;
            };
            let count = group.ids.len();
            group.ids.retain(|&id| {
                live_unit(ctx.b, id).is_some_and(|u| u.side == side) || ctx.b.is_carried(id)
            });
            let lost = group.ids.len() != count;
            if !group.ids.is_empty()
                && !matches!(route.phase, Phase::Sail(_))
                && (lost || route.vacancies.is_some())
            {
                changed |= self.replace_members(index, ctx, lost);
            }
            let group = &mut self.deployed[index];
            let route = group.route.as_mut().unwrap();
            let waiting = route.waiting_for_members();
            let responding = group.defending
                && !self.responders.is_empty()
                && group.ids.iter().any(|id| self.responders.contains_key(id));
            let old_team = group.team;
            if !group.ids.is_empty()
                && (waiting || responding || route.step(ctx, &mut group.team, &mut group.ids))
            {
                if group.team != old_team {
                    changed |= route.vacancies.take().is_some();
                }
                index += 1;
                continue;
            }
            changed |= route.vacancies.is_some();
            let outcome = (route.source, route.success);
            let retired = self.deployed.remove(index);
            self.retire(retired.defending);
            if let (Some(slot), success) = outcome {
                self.update_weight(slot, success);
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests;
