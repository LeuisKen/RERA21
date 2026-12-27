//! Campaign AI base rebuild from mission `BasePlan` nodes.
//! Also mirrors house preferred-target cells and dynamic allies onto [`Battle`]
//! diplomacy so auto-acquire / hostility see MakeAlly and SetPreferredTargetCell.
//!
//! After base plans, drains house-ordered recruit fill rows into same-house
//! factory fills: pay from plan credits, track under-construction jobs, exit and
//! register so the recruiter can attach living members. Rows are read by index
//! ([`Mission::recruit_production_row`]) — no whole-table scratch copy.

use std::collections::{HashMap, HashSet};
use std::mem;

use super::super::factory;
use super::super::factory::catalog::{P_BUILDING, producer_slot};
use super::super::houses::CampaignCharge;
use super::super::live::{LiveBattle, MissionHouses};
use super::create_building;
use super::{Battle, Rules, UnitMeta};
use crate::mission::{BaseNode, Mission, UnitProdJob};
use crate::rules::Techno;

const KIND_BUILDING: u8 = 2;
const RETRY_TICKS: u32 = 15;

/// Advance enabled non-player base plans once per tick (including tick 0).
pub(super) fn update(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
    factory: &mut factory::Factory,
) {
    sync_house_diplomacy(battle, mission);
    let tick = battle.tick_count();
    // Action 44/45: when ion duration elapses, snap lighting back (baseline onTick).
    mission.expire_ion_storm_lighting(tick, battle);
    // Actions 71–73 / 142–144: rate/step + ambient/RGB targets → field.
    mission.apply_pending_lighting(battle);
    crate::battle::houses::advance(battle, mission, rules);
    let Some(rules) = rules else {
        return;
    };
    let live = &mut LiveBattle::new(battle, rules, meta, next_id);
    let houses = &mut MissionHouses {
        mission,
        registered,
    };
    update_base_plans(live, houses, tick);
    deliver_free_units(live, houses);
    complete_recruit_jobs(live, houses, factory, tick);
    enqueue_recruit_needs(live.battle, rules, live.meta, houses.mission, tick);
}

fn production_turn(tick: u32) -> bool {
    tick.checked_sub(1)
        .is_some_and(rera21_sim::battle::houses::CampaignHouse::production_turn)
}

fn update_base_plans(live: &mut LiveBattle<'_>, houses: &mut MissionHouses<'_>, tick: u32) {
    let rules = live.rules;
    let mut plans = mem::take(&mut houses.mission.plans);
    for plan in &mut plans {
        if !plan.enabled || plan.side == 0 || plan.nodes.is_empty() || plan.retry > tick {
            continue;
        }
        if let Some((idx, producer, mut charge)) = plan.job.take() {
            if !producer_available(
                live.battle,
                live.meta,
                houses.mission,
                &plan.owner,
                rules,
                producer,
                P_BUILDING,
            ) {
                charge.cancel(&mut plan.credits);
                continue;
            }
            if !charge.advance(&mut plan.credits, tick) {
                plan.job = Some((idx, producer, charge));
                continue;
            }
            let node = &plan.nodes[idx];
            let Some(techno) = rules.get(&node.type_id) else {
                charge.cancel(&mut plan.credits);
                continue;
            };
            if node_present(live.battle, live.meta, houses.mission, &plan.owner, node) {
                charge.cancel(&mut plan.credits);
                continue;
            }
            if let Some(id) = create_building(
                live,
                houses,
                &node.type_id,
                &plan.owner,
                plan.side,
                node.x,
                node.y,
            ) {
                plan.credits -= charge.unpaid();
                super::super::construction::Placement::Computer.begin(
                    live.battle,
                    id,
                    rules,
                    techno,
                );
                if factory::free_unit_for(rules, &node.type_id).is_some() {
                    houses.mission.pending_free.push(id);
                }
            } else {
                plan.job = Some((idx, producer, charge));
                plan.retry = tick.saturating_add(RETRY_TICKS);
            }
            continue;
        }
        if !production_turn(tick) {
            continue;
        }
        for (idx, node) in plan.nodes.iter().enumerate() {
            let Some(techno) = rules.get(&node.type_id) else {
                continue;
            };
            if techno.kind != KIND_BUILDING
                || node_present(live.battle, live.meta, houses.mission, &plan.owner, node)
            {
                continue;
            }
            let (w, h) = factory::techno_foundation(techno);
            if plan.credits < techno.cost || !live.battle.can_build(node.x, node.y, w, h) {
                break;
            }
            if let Some(site) = find_product_producer_free(
                live.battle,
                live.meta,
                houses.mission,
                &plan.owner,
                rules,
                techno,
                &[],
            ) {
                plan.job = Some((idx, site.id, site.charge(rules, techno, tick)));
            }
            break;
        }
        if plan.job.is_none() {
            plan.retry = tick.saturating_add(RETRY_TICKS);
        }
    }
    houses.mission.plans = plans;
}

/// A refinery can change hands or disappear before construction finishes.
fn deliver_free_units(live: &mut LiveBattle<'_>, houses: &mut MissionHouses<'_>) {
    if houses.mission.pending_free.is_empty() {
        return;
    }
    let mut pending = mem::take(&mut houses.mission.pending_free);
    pending.retain(|&id| {
        let Some(unit) = factory::live_unit(live.battle, id) else {
            return false;
        };
        if live.battle.buildup(id).is_some() {
            return true;
        }
        let Some(owner) = live.battle.mission_house(id) else {
            return false;
        };
        let Some(index) =
            houses.mission.plans.iter().position(|p| {
                houses.mission.production_house_slot(&p.owner) == Some(owner as usize)
            })
        else {
            return false;
        };
        let first = *live.next_id;
        factory::deliver_free_unit(
            live,
            id,
            &mut factory::FreeCredit::Ai {
                side: unit.side,
                country: None,
                balance: &mut houses.mission.plans[index].credits,
            },
        );
        if *live.next_id > first {
            let child = *live.next_id - 1;
            live.battle.assign_mission_house(child, owner);
            houses.mission.register_house_slot(child, owner);
            houses.registered.insert(child);
        }
        false
    });
    houses.mission.pending_free = pending;
}

fn complete_recruit_jobs(
    live: &mut LiveBattle<'_>,
    houses: &mut MissionHouses<'_>,
    factory: &mut factory::Factory,
    tick: u32,
) {
    let rules = live.rules;
    let mut jobs = mem::take(&mut houses.mission.recruit_jobs);
    jobs.retain_mut(|job| {
        let Some(index) = plan_index_of(houses.mission, &job.owner) else {
            return false;
        };
        let Some(product) = rules.get(&job.type_id) else {
            return false;
        };
        let Some(lane) = factory::campaign_slot(rules, product) else {
            return false;
        };
        if !producer_available(
            live.battle,
            live.meta,
            houses.mission,
            &job.owner,
            rules,
            job.producer_id,
            lane,
        ) {
            job.charge.cancel(&mut houses.mission.plans[index].credits);
            return false;
        }
        let plan = &mut houses.mission.plans[index];
        if tick < job.retry || !job.charge.advance(&mut plan.credits, tick) {
            return true;
        }
        let side = plan.side;
        let base = houses.mission.recruit_base(job.house_slot);
        let Some(id) =
            factory.release_campaign_product(live, product, side, job.producer_id, lane, base)
        else {
            job.retry = tick.saturating_add(RETRY_TICKS);
            return true;
        };
        houses.mission.plans[index].credits -= job.charge.unpaid();
        houses.assign(live.battle, id, &job.owner);
        false
    });
    houses.mission.recruit_jobs = jobs;
}

fn enqueue_recruit_needs(
    battle: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    mission: &mut Mission,
    tick: u32,
) {
    let n_rows = mission.recruit_production_row_count();
    if n_rows == 0 || !production_turn(tick) {
        return;
    }
    mission.recruit_budget_scratch.clear();
    mission
        .recruit_budget_scratch
        .extend(mission.plans.iter().map(|plan| plan.credits));
    mission.recruit_busy_scratch.clear();
    for job in &mission.recruit_jobs {
        mission.recruit_busy_scratch.push(job.producer_id);
        if let Some(i) = plan_index_of(mission, &job.owner) {
            let budget = &mut mission.recruit_budget_scratch[i];
            *budget = budget.saturating_sub(job.charge.unpaid());
        }
    }
    for ri in 0..n_rows {
        let ri = mission.houses.production_row(ri);
        let Some((house_slot, type_idx, count)) = mission.recruit_production_row(ri) else {
            break;
        };
        let Some(name) = mission.recruit_type_name(type_idx) else {
            continue;
        };
        let Some(product) = rules.get(name) else {
            continue;
        };
        if count == 0
            || product.kind == KIND_BUILDING
            || !mission
                .houses
                .chose(house_slot, name, type_idx, product.tech_level)
        {
            continue;
        }
        let Some(owner) = mission.recruit_house_for_slot(house_slot) else {
            continue;
        };
        let Some(i) = plan_index_of(mission, owner) else {
            continue;
        };
        if mission.plans[i].side == 0 || mission.recruit_budget_scratch[i] < product.cost {
            continue;
        }
        // A class runs one queue per house. Multiple producers speed up its clock.
        let lane = factory::campaign_slot(rules, product);
        if mission.recruit_jobs.iter().any(|job| {
            job.house_slot == house_slot
                && rules
                    .get(&job.type_id)
                    .and_then(|p| factory::campaign_slot(rules, p))
                    == lane
        }) {
            continue;
        }
        let Some(site) = find_product_producer_free(
            battle,
            meta,
            mission,
            owner,
            rules,
            product,
            &mission.recruit_busy_scratch,
        ) else {
            continue;
        };
        let job = UnitProdJob {
            owner: owner.to_owned(),
            type_id: product.id.clone(),
            house_slot,
            type_idx,
            producer_id: site.id,
            charge: site.charge(rules, product, tick),
            retry: 0,
        };
        mission.recruit_busy_scratch.push(site.id);
        mission.recruit_budget_scratch[i] -= product.cost;
        mission.houses.started(house_slot, type_idx);
        mission.recruit_jobs.push(job);
    }
}

fn plan_index_of(mission: &Mission, owner: &str) -> Option<usize> {
    mission
        .plans
        .iter()
        .position(|p| p.owner.eq_ignore_ascii_case(owner))
}

/// Push mission preferred cells / quarry type + house alliances into sim diplomacy.
/// Cell packing is always `y * 1000 + x` (CellTags), never map width.
fn sync_house_diplomacy(battle: &mut Battle, mission: &Mission) {
    let houses = mission.diplomacy_sync_houses();
    for (owner, side) in &houses {
        sync_house_preferred(battle, mission, owner, *side);
    }
    // Named declarations are seeded once and updated by mission actions.
    // Multiple owners share a tactical side, so projecting their pairs here
    // would make an unrelated owner's declaration override the whole side.
}

fn sync_house_preferred(battle: &mut Battle, mission: &Mission, owner: &str, side: u8) {
    // Action 35 PreferredTarget quarry type.
    battle.set_preferred_target(side, mission.preferred_target_type(owner));
    // Actions 135 / 136: preferred cell only — never fall back to base center.
    match mission.preferred_target_cell(owner) {
        Some(cell) => {
            let (x, y) = Mission::preferred_cell_xy(cell);
            battle.set_preferred_target_cell(side, Some((x, y)));
        }
        None => {
            battle.set_preferred_target_cell(side, None);
        }
    }
    // Action 137: alternate base center, stored separately from preferred cell.
    match mission.base_center_cell(owner) {
        Some(cell) => {
            let (x, y) = Mission::preferred_cell_xy(cell);
            battle.set_base_center_cell(side, Some((x, y)));
        }
        None => {
            battle.set_base_center_cell(side, None);
        }
    }
}

fn node_present(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    node: &BaseNode,
) -> bool {
    let Some(id) = battle.power_occupant(node.x, node.y) else {
        return false;
    };
    let matches = |unit: &rera21_sim::battle::Unit| {
        unit.kind == KIND_BUILDING
            && unit.hp > 0
            && unit.x == node.x
            && unit.y == node.y
            && mission.owns(unit.id, owner)
            && meta
                .get(&unit.id)
                .and_then(|m| m.type_id.as_deref())
                .is_some_and(|tid| tid.eq_ignore_ascii_case(&node.type_id))
    };
    // A ground stack can obscure a building at its anchor. Occupied nodes
    // normally need only the grid and one sorted-id lookup.
    factory::live_unit(battle, id).as_ref().is_some_and(matches)
        || battle.units().iter().any(matches)
}

#[derive(Default)]
struct ProductionSite {
    id: u32,
    factories: u32,
    output: i32,
    drain: i32,
}

impl ProductionSite {
    fn charge(&self, rules: &Rules, product: &Techno, tick: u32) -> CampaignCharge {
        let duration = rules.build_rate.as_ref().map(|rate| {
            rate.charge_ticks(
                &product.id,
                product.cost,
                self.factories,
                self.output,
                self.drain,
            )
        });
        CampaignCharge::new(product.cost, duration, tick)
    }
}

/// Derive the lane from the product catalog. Only the producer declares Factory.
fn find_product_producer_free(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    rules: &Rules,
    product: &Techno,
    busy: &[u32],
) -> Option<ProductionSite> {
    let lane = factory::campaign_slot(rules, product)?;
    let mut site = ProductionSite::default();
    let mut selected = None;
    for unit in battle.units() {
        if unit.hp <= 0
            || unit.kind != KIND_BUILDING
            || !mission.owns(unit.id, owner)
            || battle.buildup(unit.id).is_some()
            || !battle.is_building_turned_on(unit.id)
        {
            continue;
        }
        let Some(producer) = super::super::techno_for(meta, rules, unit.id) else {
            continue;
        };
        if producer.power > 0 {
            site.output = site.output.saturating_add(producer.power);
        } else {
            site.drain = site.drain.saturating_sub(producer.power);
        }
        if producer_slot(producer) == Some(lane) {
            site.factories += 1;
            if selected.is_none()
                && !busy.contains(&unit.id)
                && (lane != factory::catalog::P_AIR
                    || factory::available_pad(battle, rules, product, unit.side, Some(unit.id))
                        .is_some())
            {
                selected = Some(unit.id);
            }
        }
    }
    site.id = selected?;
    Some(site)
}

fn producer_available(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    rules: &Rules,
    producer: u32,
    lane: usize,
) -> bool {
    factory::live_unit(battle, producer).is_some_and(|u| u.kind == KIND_BUILDING)
        && mission.owns(producer, owner)
        && super::super::techno_for(meta, rules, producer).and_then(producer_slot) == Some(lane)
}

#[cfg(test)]
mod tests;
