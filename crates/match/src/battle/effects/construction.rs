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
use super::super::gatherers::starts_in_vain;
use super::super::houses::{CampaignCharge, Capacity};
use super::super::live::{LiveBattle, MissionHouses};
use super::{Battle, Rules, UnitMeta};
use super::{BuildingPlacement, create_building};
use crate::mission::{BaseNode, Mission, UnitProdJob};
use crate::rules::Techno;
use rera21_sim::battle::ExitRefusal;

const KIND_BUILDING: u8 = 2;
const RETRY_TICKS: u32 = 15;
/// A factory starts with more than ten credits and collects the price while it
/// works. No factory keeps money back for another one.
const START_FUNDS: u32 = 11;

/// Advance enabled non-player base plans once per tick (including tick 0).
pub(super) fn update(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
) {
    sync_house_diplomacy(battle, mission);
    let tick = battle.tick_count();
    // Action 44/45: when ion duration elapses, snap lighting back (baseline onTick).
    mission.expire_ion_storm_lighting(tick, battle);
    // Actions 71–73 / 142–144: rate/step + ambient/RGB targets → field.
    mission.apply_pending_lighting(battle);
    let Some(rules) = rules else {
        crate::battle::houses::advance(battle, mission, None, meta);
        return;
    };
    let live = &mut LiveBattle::new(battle, rules, meta, next_id);
    let houses = &mut MissionHouses {
        mission,
        registered,
    };
    crate::battle::houses::advance(live.battle, houses.mission, Some(rules), live.meta);
    start_base_jobs(live, houses, tick);
    deliver_free_units(live, houses);
    enqueue_recruit_needs(live.battle, rules, live.meta, houses.mission, tick);
}

// Deliveries must be visible to the current house event pass. Decisions
// about new construction still follow triggers and the economy update.
fn complete_base_jobs(live: &mut LiveBattle<'_>, houses: &mut MissionHouses<'_>, tick: u32) {
    let rules = live.rules;
    let mut plans = mem::take(&mut houses.mission.plans);
    for plan in &mut plans {
        if !plan.enabled || plan.side == 0 || plan.nodes.is_empty() || plan.retry > tick {
            continue;
        }
        if let Some((idx, producer, mut charge)) = plan.job.take() {
            // The yard has taken its turn, even if the order is cancelled.
            plan.retry = tick.saturating_add(1);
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
            let node = &plan.nodes[idx];
            let Some(techno) = rules.get(&node.type_id) else {
                charge.cancel(&mut plan.credits);
                continue;
            };
            if !charge.advance(&mut plan.credits, tick, || {
                let slot = live.battle.mission_house(producer)?;
                houses
                    .mission
                    .houses
                    .capacity(slot as usize)?
                    .duration(rules, techno, P_BUILDING)
            }) {
                plan.job = Some((idx, producer, charge));
                continue;
            }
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
                (node.x, node.y),
                BuildingPlacement::Constructed,
            ) {
                if let Some(slot) = live.battle.mission_house(producer) {
                    houses.mission.record_house_product(slot, techno);
                }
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
        }
    }
    houses.mission.plans = plans;
}

fn start_base_jobs(live: &mut LiveBattle<'_>, houses: &mut MissionHouses<'_>, tick: u32) {
    let rules = live.rules;
    let mut plans = mem::take(&mut houses.mission.plans);
    for plan in &mut plans {
        if plan.job.is_some()
            || !plan.enabled
            || plan.side == 0
            || plan.nodes.is_empty()
            || plan.retry > tick
        {
            continue;
        }
        // IQ enables production at map load, but starts no job until the first
        // house visit. An explicit start also reviews the plan on activation.
        if !mem::take(&mut plan.start_requested) && !houses.mission.houses.production_turn(tick) {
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
            // A site can clear during production. Check the footprint in
            // create_building when the factory is ready to place the product.
            if plan.credits < techno.cost {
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
        grant_unit(live, houses, id, unit.side);
        false
    });
    houses.mission.pending_free = pending;
}

/// Credit a failed grant and register a successful one to the building's
/// current house, including when several houses share the same side.
pub(super) fn grant_unit(
    live: &mut LiveBattle<'_>,
    houses: &mut MissionHouses<'_>,
    id: u32,
    side: u8,
) {
    let Some(owner) = live.battle.mission_house(id) else {
        return;
    };
    let mission = &mut *houses.mission;
    let Some((index, country)) = mission.houses.sale_account(owner) else {
        return;
    };
    let before = live.battle.units().len();
    factory::deliver_free_unit(
        live,
        id,
        &mut factory::FreeCredit::Ai {
            side,
            country: Some(country),
            balance: &mut mission.plans[index].credits,
        },
    );
    if let Some(&child) = live.battle.units().get(before) {
        let child = child.id;
        live.battle.assign_mission_house(child, owner);
        mission.register_house_slot(child, owner);
        houses.registered.insert(child);
    }
}

pub(super) fn deliver_products(
    live: &mut LiveBattle<'_>,
    houses: &mut MissionHouses<'_>,
    factory: &mut factory::Factory,
    tick: u32,
) {
    let rules = live.rules;
    let mut jobs = mem::take(&mut houses.mission.recruit_jobs);
    // A factory that delivered this turn has already acted. It may take
    // another product on its next visit, even when its house decides each step.
    let busy = &mut houses.mission.recruit_busy_scratch;
    busy.clear();
    busy.extend(jobs.iter().map(|job| job.producer_id));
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
            houses
                .mission
                .houses
                .finished(job.house_slot, job.type_idx, tick);
            return false;
        }
        let plan = &mut houses.mission.plans[index];
        if tick < job.retry
            || !job.charge.advance(&mut plan.credits, tick, || {
                houses
                    .mission
                    .houses
                    .capacity(job.house_slot as usize)?
                    .duration(rules, product, lane)
            })
        {
            return true;
        }
        let base = houses.mission.recruit_base(job.house_slot);
        let mut register = |battle: &mut Battle, id| {
            battle.assign_mission_house(id, job.house_slot);
            houses
                .mission
                .register_delivery(id, job.house_slot, job.type_idx);
            houses.registered.insert(id);
        };
        let result = factory.release_campaign_product(
            live,
            product,
            job.producer_id,
            lane,
            base,
            &mut register,
        );
        if let Ok(id) = result {
            register(live.battle, id);
        }
        // A busy barracks has not yet accepted the handoff. Other producers
        // release the house choice even when their exit needs another visit.
        if lane != factory::catalog::P_INFANTRY || result != Err(ExitRefusal::Busy) {
            houses
                .mission
                .houses
                .finished(job.house_slot, job.type_idx, tick);
        }
        let id = match result {
            Ok(id) => id,
            Err(ExitRefusal::Busy) => {
                job.retry = tick.saturating_add(rules.general.placement_delay);
                return true;
            }
            Err(ExitRefusal::Sealed) => {
                job.charge.cancel(&mut houses.mission.plans[index].credits);
                return false;
            }
        };
        houses.mission.record_house_product(job.house_slot, product);
        houses
            .mission
            .houses
            .note_ore_candidate(id, || Some(&product.id));
        houses.mission.plans[index].credits -= job.charge.unpaid();
        if starts_in_vain(rules, product) {
            let mission = &mut *houses.mission;
            mission
                .houses
                .note_ore_shortage(live.battle, rules, live.meta, job.house_slot);
        }
        false
    });
    houses.mission.recruit_jobs = jobs;
    complete_base_jobs(live, houses, tick);
}

fn enqueue_recruit_needs(
    battle: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    mission: &mut Mission,
    tick: u32,
) {
    let turn = mission.houses.production_turn(tick);
    let gatherers: Vec<_> = mission.houses.ordered_gatherers(turn).collect();
    let n_rows = if turn {
        mission.recruit_production_row_count()
    } else {
        0
    };
    if n_rows == 0 && gatherers.is_empty() {
        return;
    }
    let mut busy = mem::take(&mut mission.recruit_busy_scratch);
    for (house_slot, type_idx) in gatherers {
        // The house can decide before its production begins. The order then
        // starts in the same step as the production.
        if !mission.recruit_production_begun(house_slot) {
            continue;
        }
        let order = (house_slot, type_idx);
        if !start_product(battle, rules, meta, mission, order, tick, &mut busy) {
            mission.houses.postpone_gatherer(house_slot);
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
        start_product(
            battle,
            rules,
            meta,
            mission,
            (house_slot, type_idx),
            tick,
            &mut busy,
        );
    }
    mission.recruit_busy_scratch = busy;
}

/// Start the product that a house has decided on, given as house slot and type
/// index. Returns whether a factory has taken the order.
fn start_product(
    battle: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    mission: &mut Mission,
    (house_slot, type_idx): (u32, u32),
    tick: u32,
    busy: &mut Vec<u32>,
) -> bool {
    let name = mission.recruit_type_name(type_idx);
    let Some(product) = name.and_then(|name| rules.get(name)) else {
        return false;
    };
    let Some(owner) = mission.recruit_house_for_slot(house_slot) else {
        return false;
    };
    let Some(i) = plan_index_of(mission, owner) else {
        return false;
    };
    if mission.plans[i].side == 0 || mission.plans[i].credits < START_FUNDS {
        return false;
    }
    // A house picks a product once. Each idle producer starts its own job.
    // Include busy sites in the same pass for power and build speed.
    let occupied = busy.len();
    let Some(site) = visit_product_producers(battle, meta, mission, owner, rules, product, |id| {
        if !busy[..occupied].contains(&id) {
            busy.push(id);
        }
    }) else {
        return false;
    };
    if busy.len() == occupied {
        return false;
    }
    let charge = site.charge(rules, product, tick);
    for &producer_id in &busy[occupied..] {
        mission.recruit_jobs.push(UnitProdJob {
            owner: mission.plans[i].owner.clone(),
            type_id: product.id.clone(),
            house_slot,
            type_idx,
            producer_id,
            charge,
            retry: 0,
        });
    }
    mission.houses.started(house_slot, type_idx);
    true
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
    lane: usize,
    capacity: Capacity,
}

impl ProductionSite {
    fn charge(&self, rules: &Rules, product: &Techno, tick: u32) -> CampaignCharge {
        let duration = self.capacity.duration(rules, product, self.lane);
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
    let mut selected = None;
    let mut site = visit_product_producers(battle, meta, mission, owner, rules, product, |id| {
        if selected.is_none() && !busy.contains(&id) {
            selected = Some(id);
        }
    })?;
    site.id = selected?;
    Some(site)
}

fn visit_product_producers(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    rules: &Rules,
    product: &Techno,
    mut visit: impl FnMut(u32),
) -> Option<ProductionSite> {
    let lane = factory::campaign_slot(rules, product)?;
    let mut site = ProductionSite {
        lane,
        ..Default::default()
    };
    let mut consider = |unit: &rera21_sim::battle::Unit| {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING || !mission.owns(unit.id, owner) {
            return;
        }
        let Some(producer) = super::super::techno_for(meta, rules, unit.id) else {
            return;
        };
        if site
            .capacity
            .include(&mission.houses.supply, battle, unit, producer)
            == Some(lane)
            && (lane != factory::catalog::P_AIR
                || factory::available_pad(battle, rules, product, unit.side, Some(unit.id))
                    .is_some())
        {
            visit(unit.id);
        }
    };
    if let Some(buildings) = mission
        .production_house_slot(owner)
        .and_then(|slot| mission.houses.buildings(slot))
    {
        for &id in buildings {
            if let Some(unit) = factory::live_unit(battle, id) {
                consider(&unit);
            }
        }
    } else {
        // Standalone missions can have plans without a strategic house roster.
        battle.units().iter().for_each(consider);
    }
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
