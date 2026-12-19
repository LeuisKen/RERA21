//! Campaign AI base rebuild from mission `BasePlan` nodes.

use std::collections::{HashMap, HashSet};
use std::mem;

use super::super::factory;
use super::create_building;
use super::{Battle, Rules, UnitMeta};
use crate::mission::{BaseNode, Mission};

const KIND_BUILDING: u8 = 2;
const FACTORY_BUILDING: &str = "BuildingType";
const RETRY_TICKS: u32 = 15;

/// Advance enabled non-player base plans once per tick (including tick 0).
pub(super) fn update(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
) {
    let Some(rules) = rules else {
        return;
    };
    let tick = battle.tick_count();
    let mut plans = mem::take(&mut mission.plans);
    for plan in &mut plans {
        // Inactive / player plans: no unit scan.
        if !plan.enabled || plan.side == 0 {
            continue;
        }

        if let Some((node_idx, producer_id, done_tick)) = plan.job {
            if !producer_ok(battle, meta, mission, &plan.owner, producer_id, rules) {
                plan.job = None;
                plan.retry = tick.saturating_add(RETRY_TICKS);
                continue;
            }
            // Pending construction: only the producer check above.
            if tick < done_tick {
                continue;
            }
            if plan.retry > tick {
                continue;
            }
            let Some(node) = plan.nodes.get(node_idx).cloned() else {
                plan.job = None;
                continue;
            };
            if node_present(battle, meta, mission, &plan.owner, &node) {
                plan.job = None;
                continue;
            }
            let Some(techno) = rules.get(&node.type_id) else {
                plan.job = None;
                continue;
            };
            if techno.kind != KIND_BUILDING {
                plan.job = None;
                continue;
            }
            let cost = techno.cost;
            if plan.credits < cost {
                plan.retry = tick.saturating_add(RETRY_TICKS);
                continue;
            }
            let placed = create_building(
                battle,
                Some(rules),
                meta,
                next_id,
                mission,
                registered,
                &node.type_id,
                &plan.owner,
                plan.side,
                node.x,
                node.y,
            );
            if placed {
                plan.credits = plan.credits.saturating_sub(cost);
                plan.job = None;
            } else {
                plan.retry = tick.saturating_add(RETRY_TICKS);
            }
            continue;
        }

        if plan.retry > tick {
            continue;
        }

        let mut missing = false;
        let mut started = false;
        for (idx, node) in plan.nodes.iter().enumerate() {
            let Some(techno) = rules.get(&node.type_id) else {
                continue;
            };
            if techno.kind != KIND_BUILDING {
                continue;
            }
            if node_present(battle, meta, mission, &plan.owner, node) {
                continue;
            }
            missing = true;
            let Some(producer_id) = find_producer(battle, meta, mission, &plan.owner, rules) else {
                plan.retry = tick.saturating_add(RETRY_TICKS);
                break;
            };
            let cost = techno.cost;
            if plan.credits < cost {
                plan.retry = tick.saturating_add(RETRY_TICKS);
                break;
            }
            let (w, h) = factory::techno_foundation(techno);
            if !battle.can_place(node.x, node.y, w, h) {
                plan.retry = tick.saturating_add(RETRY_TICKS);
                break;
            }
            let done = tick.saturating_add(factory::ticks_for(cost));
            plan.job = Some((idx, producer_id, done));
            started = true;
            break;
        }
        if !started && !missing {
            plan.retry = tick.saturating_add(RETRY_TICKS);
        }
    }
    mission.plans = plans;
}

fn node_present(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    node: &BaseNode,
) -> bool {
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        if unit.x != node.x || unit.y != node.y {
            continue;
        }
        if !mission.owns(unit.id, owner) {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        if tid.eq_ignore_ascii_case(&node.type_id) {
            return true;
        }
    }
    false
}

fn find_producer(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    rules: &Rules,
) -> Option<u32> {
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        if !mission.owns(unit.id, owner) {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        if rules
            .get(tid)
            .is_some_and(|t| t.factory.eq_ignore_ascii_case(FACTORY_BUILDING))
        {
            return Some(unit.id);
        }
    }
    None
}

fn producer_ok(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    producer_id: u32,
    rules: &Rules,
) -> bool {
    let Some(unit) = battle.units().iter().find(|u| u.id == producer_id) else {
        return false;
    };
    if unit.hp <= 0 || unit.kind != KIND_BUILDING {
        return false;
    }
    if !mission.owns(producer_id, owner) {
        return false;
    }
    let Some(tid) = meta.get(&producer_id).and_then(|m| m.type_id.as_deref()) else {
        return false;
    };
    rules
        .get(tid)
        .is_some_and(|t| t.factory.eq_ignore_ascii_case(FACTORY_BUILDING))
}
