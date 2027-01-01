//! Computer houses of a mission send help to their buildings under attack. The simulation
//! reports the hits and moves the helpers. This module knows the types and the teams, and
//! chooses who goes.

use super::scripts::HelpDuty;
use crate::battle::response::{
    Answered, CallSelection, DEFAULT_DELAY, DEFAULT_RESPONSE, combat_speed_lepton, commit,
    defense_score, response_budget,
};
use crate::rules::{Rules, Techno};
use rera21_sim::battle::{Battle, HelpCall, HelpOffer, HelpOrder, HomeBase, KIND_BASE};

/// Of 100 helpers without a team, this many attack. The others guard the building.
const RESCUERS: u32 = 66;

/// A unit of the house that the rules and its team allow to help.
#[derive(Clone, Copy)]
struct Helper {
    id: u32,
    /// Kind and time of arrival.
    rank: (u8, u64),
    threat: i32,
    speed: i32,
    team: Option<HelpOrder>,
}

#[derive(Default)]
pub(super) struct BaseDefense {
    answered: Answered,
    /// Soldiers and then vehicles of one house, each in the order of their arrival.
    roster: Vec<Helper>,
    /// Reused while the battle changes.
    calls: Vec<HelpCall>,
}

impl super::Mission {
    /// Answer the hits of the last step. Runs before triggers and teams give new orders.
    pub(crate) fn defend_bases<'a>(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        lookup: impl Fn(u32) -> Option<&'a Techno>,
    ) {
        for id in battle.take_recalled_helpers() {
            let base = battle
                .mission_house(id)
                .map_or_else(HomeBase::default, |slot| self.relief_base(slot));
            battle.recall_helper(id, base);
        }
        if battle.help_calls().is_empty() {
            return;
        }
        let tick = battle.tick_count();
        let ai = &rules.general.skirmish_ai;
        let factor = ai.defense_response.unwrap_or(DEFAULT_RESPONSE);
        let mut defense = std::mem::take(&mut self.base_defense);
        defense.answered.expire(tick);
        defense.calls.extend_from_slice(battle.help_calls());
        let mut roster_of = None;
        for &call in &defense.calls {
            if defense.answered.contains(call.attacker, tick)
                || !lookup(call.victim).is_some_and(calls_for_help)
            {
                continue;
            }
            let threat = lookup(call.attacker).and_then(|t| t.threat_posed);
            let mut selection = CallSelection::new(response_budget(threat.unwrap_or(0), factor));
            if selection.budget() <= 0 {
                continue;
            }
            if roster_of.replace(call.house) != Some(call.house) {
                self.muster(battle, call.house, &lookup, &mut defense.roster);
            }
            let roster = &defense.roster;
            for helper in roster {
                // A team or a trigger can have changed the mission since the last call.
                if !self.recruits.can_leave(battle, helper.id) {
                    continue;
                }
                match battle.help_offer(helper.id, call) {
                    Some(HelpOffer::Engaged) => selection.engaged(helper.threat),
                    Some(HelpOffer::Free { distance, reach }) => selection.consider(
                        helper.id,
                        defense_score(distance, reach, helper.speed, helper.threat),
                    ),
                    None => {}
                }
                if selection.budget() <= 0 {
                    break;
                }
            }
            let budget = selection.budget();
            let chosen = if budget > 0 { selection.ranked() } else { &[] };
            let sufficient = commit(chosen, budget, |id| {
                let helper = roster.iter().find(|h| h.id == id)?;
                // Every place draws, also for a member of a team.
                let rescue = battle.next_ai_choice(0..=99) < RESCUERS;
                let order = helper.team.unwrap_or(if rescue {
                    HelpOrder::Rescue
                } else {
                    HelpOrder::Guard
                });
                battle.send_helper(id, call, order);
                Some(helper.threat)
            });
            if sufficient {
                let until = tick.saturating_add(ai.defense_delay.unwrap_or(DEFAULT_DELAY));
                defense.answered.insert(call.attacker, until);
            }
        }
        defense.calls.clear();
        self.base_defense = defense;
    }

    fn muster<'a>(
        &self,
        battle: &Battle,
        house: u32,
        lookup: &impl Fn(u32) -> Option<&'a Techno>,
        roster: &mut Vec<Helper>,
    ) {
        roster.clear();
        for (index, unit) in battle.units().iter().enumerate() {
            if unit.hp <= 0
                || unit.kind == KIND_BASE
                || battle.mission_house_at(index) != Some(house)
            {
                continue;
            }
            let duty = match self.recruits.forming_duty(unit.id) {
                HelpDuty::Free => self.scripted.help_duty(unit.id),
                duty => duty,
            };
            let team = match duty {
                HelpDuty::Barred => continue,
                HelpDuty::Free => None,
                HelpDuty::Team(order) => Some(order),
            };
            let Some(techno) = lookup(unit.id).filter(|t| !t.harvester) else {
                continue;
            };
            let threat = techno.threat_posed.unwrap_or(0);
            if threat <= 0 {
                continue;
            }
            roster.push(Helper {
                id: unit.id,
                rank: (unit.kind, battle.sight_visit_order(index)),
                threat,
                speed: combat_speed_lepton(techno.speed),
                team,
            });
        }
        roster.sort_unstable_by_key(|helper| helper.rank);
    }
}

/// Civilian buildings and folded vehicles get no help. Of the vehicles only protected types do.
fn calls_for_help(victim: &Techno) -> bool {
    if victim.search.insignificant {
        return false;
    }
    if victim.kind == KIND_BASE {
        let folded = !victim.undeploys_into.is_empty() && victim.foundation == Some((1, 1));
        !folded
    } else {
        victim.to_protect
    }
}
