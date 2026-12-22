//! Per-house construction order. A slot consumes one live building, including
//! its buildup phase. A lost building reopens its slot without rerolling the plan.
use super::*;
use crate::rules::ai_plan::PlanRules;
use crate::rules::{CountrySide, PrereqCategory};

#[derive(Default)]
pub(super) struct BuildPlan {
    // An unresolved slot selects a defense when this house reaches it.
    slots: Vec<(Option<u16>, Option<DefenseChoice>)>,
    live: Vec<u32>,
    remaining: Vec<u32>,
    generated: bool,
}

impl BuildPlan {
    pub(super) fn refresh(&mut self) {
        self.live.fill(0);
    }

    pub(super) fn note(&mut self, id: u16) {
        let i = usize::from(id);
        if i >= self.live.len() {
            self.live.resize(i + 1, 0);
        }
        self.live[i] += 1;
    }

    pub(super) fn count(&self, id: u16) -> u32 {
        self.live.get(usize::from(id)).copied().unwrap_or(0)
    }

    fn consume(&mut self, id: u16) -> bool {
        if let Some(n) = self.remaining.get_mut(usize::from(id)) {
            if *n > 0 {
                *n -= 1;
                return true;
            }
        }
        false
    }
}

impl Opponent {
    pub(super) fn house_faction(&self, rules: &Rules, yard: Option<u8>) -> u8 {
        match self
            .country
            .as_deref()
            .and_then(|id| rules.country(id))
            .map(|c| c.side)
        {
            Some(CountrySide::Gdi) => 0,
            Some(CountrySide::Nod) => 1,
            Some(CountrySide::Third) => 2,
            _ => yard.unwrap_or(self.faction),
        }
    }

    pub(super) fn admits_building(&self, rules: &Rules, plan: &PlanRules, t: &Techno) -> bool {
        t.kind == KIND_BUILDING
            && plan.allows(t.index, self.faction)
            && rules.available_to_country(t, self.country.as_deref())
            && self.country.as_deref().map_or_else(
                || rules.faction_owns(self.faction, t),
                |country| t.owner.is_empty() || t.owner.iter().any(|owner| eq_id(owner, country)),
            )
    }

    fn group_member<'a>(
        &self,
        rules: &'a Rules,
        plan: &PlanRules,
        category: PrereqCategory,
    ) -> Option<&'a Techno> {
        plan.group(category)
            .iter()
            .filter_map(|&id| rules.get_by_index(id))
            .find(|t| self.admits_building(rules, plan, t) && legal_produce_with(&self.kit, t))
    }

    pub(super) fn refinery<'a>(&self, rules: &'a Rules) -> Option<&'a Techno> {
        match rules.ai_plan.as_ref() {
            Some(plan) => self.group_member(rules, plan, PrereqCategory::Proc),
            None => rules.buildable_refinery_for(self.faction),
        }
    }

    pub(super) fn economy_costs(&self, rules: &Rules) -> (Option<u32>, Option<u32>, Option<u32>) {
        let miner = rules.standard_miner_for(self.faction);
        let refinery = self.refinery(rules);
        if let Some(plan) = &rules.ai_plan {
            return (
                refinery.map(|t| t.cost),
                miner.map(|t| t.cost),
                self.group_member(rules, plan, PrereqCategory::Factory)
                    .map(|t| t.cost),
            );
        }
        let chain = build_chain(self.faction);
        (
            refinery.or_else(|| rules.get(chain[1])).map(|t| t.cost),
            miner
                .or_else(|| harvester_type(self.faction).and_then(|id| rules.get(id)))
                .map(|t| t.cost),
            rules.get(chain[3]).map(|t| t.cost),
        )
    }

    pub(super) fn prerequisites_met(&self, rules: &Rules, t: &Techno) -> bool {
        match &rules.ai_plan {
            Some(plan) => plan.prerequisites(t.index, false, |i| self.build_plan.count(i) != 0),
            None => meets_prerequisites(&self.owned, t),
        }
    }

    fn generate_plan(&self, b: &mut Battle, rules: &Rules, plan: &PlanRules) -> Vec<Option<u16>> {
        use PrereqCategory::{Barracks, Factory, Power, Proc};
        let mut order = Vec::new();
        if let Some(yard) = plan.yards.iter().copied().find(|&i| {
            self.build_plan.count(i) > 0
                && rules
                    .get_by_index(i)
                    .is_some_and(|t| self.admits_building(rules, plan, t))
        }) {
            order.push(Some(yard));
        }
        if let Some(plant) = self.group_member(rules, plan, Power) {
            order.push(Some(plant.index));
        }
        let mut pending: Vec<_> = plan
            .ordered
            .iter()
            .copied()
            .filter(|&id| {
                !order.contains(&Some(id))
                    && rules.get_by_index(id).is_some_and(|t| {
                        !t.construction_yard
                            && self.admits_building(rules, plan, t)
                            && legal_produce_with(&self.kit, t)
                    })
            })
            .collect();
        for (slot, category) in [Barracks, Factory].into_iter().enumerate() {
            if slot >= pending.len() {
                break;
            }
            if let Some(seed) = self.group_member(rules, plan, category) {
                if let Some(pos) = pending.iter().position(|&id| id == seed.index) {
                    pending.swap(slot, pos);
                }
            }
        }
        // Freeze the dependency frontier per pass. A late entry must not
        // overtake its peers just because its parent appeared earlier in a file.
        while !pending.is_empty() {
            let frontier = order.len();
            pending.retain(|&id| {
                if !plan.prerequisites(id, true, |i| order[..frontier].contains(&Some(i))) {
                    return true;
                }
                order.push(Some(id));
                false
            });
            if order.len() == frontier {
                break;
            }
        }
        let row = difficulty_row(self.level);
        if let Some(refinery) = self.group_member(rules, plan, Proc) {
            let slot = Some(refinery.index);
            if let Some(first) = order
                .iter()
                .position(|&s| s == slot)
                .filter(|&i| i + 1 < order.len())
            {
                let extra = if rules.standard_miner_for(self.faction).is_some() {
                    plan.extra_refineries[row]
                } else {
                    rules.ai_slave_miner_number[row].saturating_sub(1)
                };
                insert_slots(b, &mut order, first, extra, slot);
            }
        }
        let side = usize::from(self.faction);
        if !plan.defenses[side].is_empty() {
            insert_slots(b, &mut order, 3, plan.defense_counts[side][row], None);
        }
        order
    }

    fn generator<'a>(&self, rules: &'a Rules, plan: &PlanRules) -> Option<&'a Techno> {
        let primary = plan.generators[usize::from(self.faction)].or_else(|| {
            self.group_member(rules, plan, PrereqCategory::Power)
                .map(|t| t.index)
        });
        let advanced = if self.faction == 1 {
            plan.advanced_power
        } else {
            None
        };
        [advanced, primary]
            .into_iter()
            .flatten()
            .filter_map(|id| rules.get_by_index(id))
            .find(|t| {
                t.power > 0
                    && self.admits_building(rules, plan, t)
                    && self.prerequisites_met(rules, t)
                    && legal_produce_with(&self.kit, t)
                    && self.within_build_limit(rules, t)
            })
    }

    pub(super) fn within_build_limit(&self, rules: &Rules, t: &Techno) -> bool {
        self.build_plan.count(t.index) < rules.build_limit_of(t).unsigned_abs()
    }

    pub(super) fn plan_building(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        share: &StrategyShare,
    ) -> bool {
        let Some(plan) = &rules.ai_plan else {
            // Small catalogs can supply a conventional faction without AI data.
            for &tid in build_chain(self.faction) {
                if self.owns(tid)
                    || (rules.has_skirmish_teams
                        && !rules
                            .get(tid)
                            .is_some_and(|t| self.kit.admits_tech(t.tech_level)))
                {
                    continue;
                }
                self.try_start(rules, tid);
                return true;
            }
            return self.expand_technology(rules);
        };
        if !self.has_construction_yard(rules) {
            return false;
        }
        if !self.build_plan.generated {
            self.build_plan.slots = self.generate_plan(b, rules, plan)
                .into_iter().map(|id| (id, None)).collect();
            self.build_plan.generated = true;
        }
        self.build_plan.remaining.clone_from(&self.build_plan.live);
        for i in 0..self.build_plan.slots.len() {
            let t = match self.build_plan.slots[i].0 {
                Some(id) => {
                    if self.build_plan.consume(id) {
                        continue;
                    }
                    let Some(t) = rules.get_by_index(id) else {
                        continue;
                    };
                    t
                }
                None => {
                    let Some(choice) = self.select_defense(b, rules, meta, share) else {
                        continue;
                    };
                    let Some(t) = rules.get_by_index(choice.index) else {
                        continue;
                    };
                    self.build_plan.slots[i] = (Some(t.index), Some(choice));
                    t
                }
            };
            if t.construction_yard
                || !self.prerequisites_met(rules, t)
                || !self.within_build_limit(rules, t)
                || !legal_produce_with(&self.kit, t)
                || !rules.meets_stolen_tech(t, self.stolen_mask)
            {
                continue;
            }
            if t.water_bound
                && self
                    .water_sites
                    .find(b, rules, meta, t, self.side)
                    .is_none()
            {
                continue;
            }
            let projected = self
                .power_out
                .saturating_add(t.power)
                .saturating_sub(self.power_drain);
            if t.power < 0
                && projected < plan.surplus
                && !b.grid_drained(self.side)
                && self.blackout_remain == 0
            {
                if let Some(plant) = self.generator(rules, plan) {
                    return self.try_start(rules, &plant.id);
                }
            }
            let started = self.try_start(rules, &t.id);
            if started && let Some(job) = self.job.as_mut() {
                job.defense = self.build_plan.slots[i].1;
            }
            return started;
        }
        false
    }
}

fn insert_slots(
    b: &mut Battle,
    order: &mut Vec<Option<u16>>,
    first: usize,
    count: u32,
    slot: Option<u16>,
) {
    // Only representable plan counts are valid. Reject an overflowing value
    // before drawing or mutating the list.
    let Ok(count) = u16::try_from(count) else {
        return;
    };
    for _ in 0..count {
        let at = if first + 1 < order.len() {
            1 + b.next_ai_choice(first as u32..=order.len() as u32 - 1) as usize
        } else {
            order.len()
        };
        order.insert(at, slot);
    }
}

#[cfg(test)]
mod tests;
