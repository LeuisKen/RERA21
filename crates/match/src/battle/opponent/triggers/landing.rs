//! Adapt an ordinary ground assault to a divided skirmish map. The
//! transport is a real factory order and rides with one formation.
use super::super::{Battle, Opponent, P_SHIP, Rules, Techno, UnitMeta, threat};
use super::{ForceMember, TriggerEngine};
use crate::rules::SkirmishTeam;
use rera21_sim::battle::{MOBILITY_AMPHIBIOUS, MOBILITY_LAND, SyncStamp};
use rera21_sim::map::terrain::{IslandKey, SpeedClass, WallPass};
use std::collections::HashMap;

type Cell = (i32, i32);

#[derive(Clone, Copy, Debug)]
pub(in crate::battle::opponent) struct Passage {
    pub(super) enemy: u8,
    pub(super) pickup: Cell,
    pub(super) beach: Cell,
}

impl Passage {
    pub(super) fn append_route_stamp(self, state: &mut SyncStamp) {
        state.word(u32::from(self.enemy));
        for (x, y) in [self.pickup, self.beach] {
            state.word(x as u32);
            state.word(y as u32);
        }
    }
}

pub(in crate::battle::opponent) struct Crossing<'a> {
    lift: Option<(&'a Techno, Passage)>,
}

fn ground(speed: SpeedClass) -> IslandKey<WallPass> {
    IslandKey {
        speed,
        infantry: false,
        crush_walls: WallPass::All,
    }
}

// Choose the cleared area facing the opposite coast. Check both the path
// of the vehicle and the region its passengers have to reach on foot.
fn staging(
    b: &mut Battle,
    base: Cell,
    toward: Cell,
    range: i32,
    speed: SpeedClass,
) -> Option<Cell> {
    let distance = (toward.0 - base.0)
        .abs()
        .max((toward.1 - base.1).abs())
        .max(1);
    let radius = range.clamp(0, distance / 2);
    let mut best = None;
    for y in (base.1 - radius).max(1)..=(base.1 + radius).min(b.map_height() - 2) {
        for x in (base.0 - radius).max(1)..=(base.0 + radius).min(b.map_width() - 2) {
            let rank = (
                i64::from(x - toward.0).pow(2) + i64::from(y - toward.1).pow(2),
                y,
                x,
            );
            if best.is_some_and(|old| old <= rank) || !b.can_place(x - 1, y - 1, 3, 3) {
                continue;
            }
            let point = Some((x, y));
            if b.same_base_region(Some(base), point, ground(SpeedClass::Track))
                && b.same_base_region(Some(base), point, ground(speed))
            {
                best = Some(rank);
            }
        }
    }
    best.map(|(_, y, x)| (x, y))
}

impl Opponent {
    pub(in crate::battle::opponent) fn crossing<'a>(
        &self,
        b: &mut Battle,
        rules: &'a Rules,
        water: bool,
        enemy: Option<u8>,
    ) -> Option<Crossing<'a>> {
        let plan = rules.ai_plan.as_ref()?;
        let enemy = enemy?;
        let home = self.base_focus(b)?;
        let rival = threat::base_center(b, enemy)?;
        if !b.needs_sea_crossing(home, rival) {
            return None;
        }
        let lift = (|| {
            if !water {
                return None;
            }
            let ferry = rules
                .iter()
                .filter(|t| {
                    t.passengers > 0
                        && t.mobility == MOBILITY_AMPHIBIOUS
                        && t.naval.naval
                        && rules.faction_owns(self.faction, t)
                        && self
                            .production_slot(rules, t)
                            .is_some_and(|(s, _)| s == P_SHIP)
                })
                .min_by_key(|t| (t.cost, t.index))?;
            let speed = ferry.speed_class.unwrap_or(SpeedClass::Hover);
            if !b.same_base_region(Some(home), Some(rival), ground(speed)) {
                return None;
            }
            // Limit landing searches to the same coast the yard can serve.
            let radius = plan.dock_reach.clamp(0, 32);
            let pickup = staging(b, home, rival, radius, speed)?;
            let beach = staging(b, rival, home, radius, speed)?;
            if !b.same_base_region(
                Some(pickup),
                Some(beach),
                IslandKey {
                    crush_walls: WallPass::Blocked,
                    ..ground(speed)
                },
            ) {
                return None;
            }
            Some((
                ferry,
                Passage {
                    enemy,
                    pickup,
                    beach,
                },
            ))
        })();
        Some(Crossing { lift })
    }
}

#[derive(Clone, Copy)]
pub(in crate::battle::opponent) enum Journey<'a> {
    Direct,
    Carry(&'a Techno, Passage),
}

impl<'a> Crossing<'a> {
    pub(in crate::battle::opponent) fn assess(
        &self,
        rules: &Rules,
        team: &SkirmishTeam,
    ) -> Option<Journey<'a>> {
        if team.team_base_defense || team.base_defense {
            return Some(Journey::Direct);
        }
        let mut ground_party = false;
        let mut largest = 0;
        let mut portable = true;
        let mut lift = false;
        for row in &team.members {
            let t = rules.get_by_index(row.index?)?;
            if t.mobility == MOBILITY_LAND {
                ground_party |= row.count != 0;
                largest = largest.max(t.size);
            } else {
                lift |= t.passengers > 0;
                portable = false;
            }
        }
        if !ground_party {
            return Some(Journey::Direct);
        }
        // Respect explicitly scripted airlifts, sea transports and chronoshifts.
        let programs = &rules.ai_plan.as_ref()?.programs;
        let recipe = &programs.teams[programs.team(&team.primary_team)?];
        let orders = programs.actions.get(recipe.script?)?;
        if orders
            .iter()
            .any(|a| matches!(a.kind, 56 | 57) || (lift && a.kind == 14))
        {
            return Some(Journey::Direct);
        }
        if !portable
            || !orders.iter().any(|a| matches!(a.kind, 0 | 46))
            || orders
                .iter()
                .any(|a| !matches!(a.kind, 0 | 46 | 49 | 53 | 54 | 55 | 63 | 5 | 6))
        {
            return None;
        }
        let (ferry, passage) = self.lift?;
        (largest <= ferry.passengers && largest <= ferry.size_limit)
            .then_some(Journey::Carry(ferry, passage))
    }
}

impl TriggerEngine {
    pub(in crate::battle::opponent) fn reserve_lift(
        &mut self,
        crossing: &Crossing<'_>,
        b: &Battle,
        rules: &Rules,
        side: u8,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let Some(row) = self.triggers[active.trigger_slot].rule else {
            return;
        };
        let Some(Journey::Carry(ferry, passage)) =
            crossing.assess(rules, &rules.skirmish_teams[row])
        else {
            return;
        };
        let idle = b
            .units_on_side(side)
            .map(|(_, u)| u)
            .filter(|u| {
                u.hp > 0
                    && b.free_for_task(u.id)
                    && !b.is_controlled(u.id)
                    && b.script_carrier(u.id)
                    && b.cargo_count(u.id) == 0
                    && self.controller_team(u.id).is_none()
                    && crate::battle::techno_for(meta, rules, u.id)
                        .is_some_and(|t| t.index == ferry.index)
            })
            .map(|u| u.id)
            .min();
        let active = self.active.as_mut().unwrap();
        active.passage = Some(passage);
        active.desired += 1;
        active.force.push(
            ForceMember {
                class: super::super::production::recruit_class(rules, ferry),
                count: 1,
                cost: ferry.cost,
                ..Default::default()
            }
            .with_type(&ferry.id),
        );
        if let Some(id) = idle {
            self.accept_delivery(&ferry.id, false, id);
        }
    }

    pub(in crate::battle::opponent) fn stranded(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.passage.is_some() && a.force.last().is_some_and(|m| m.count != 0))
    }
}
