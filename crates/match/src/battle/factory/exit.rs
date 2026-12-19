//! Ground war-factory apron registration and precise land-vehicle exit.

use std::collections::HashMap;

use super::naval::{is_shipyard, needs_shipyard};
use super::{
    Battle, KIND_BUILDING, KIND_VEHICLE, Rules, SIDE_PLAYER, Techno, Unit, UnitMeta,
    advance_next_id, configure_techno, live_foundation,
};
use crate::rules::FactoryLane;

/// After a successful `reserve_structure`, mark Bib apron when rules expose one.
pub(super) fn register_apron_if_needed(
    b: &mut Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    id: u32,
) {
    let Some(lane) = lane_for_unit(b, rules, meta, id) else {
        return;
    };
    if lane.apron {
        let _ = b.set_factory_apron(id);
    }
}

/// Register aprons for every living building that has a Bib factory lane.
/// Visible to `crate::battle` so the parent may re-export without E0364.
pub(in crate::battle) fn register_starting_aprons(
    b: &mut Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
) {
    let ids: Vec<u32> = b
        .units()
        .iter()
        .filter(|u| u.hp > 0 && u.kind == KIND_BUILDING)
        .map(|u| u.id)
        .collect();
    for id in ids {
        register_apron_if_needed(b, rules, meta, id);
    }
}

/// Outcome of a precise war-factory land exit attempt.
pub(super) enum WarExit {
    /// Unit spawned; meta / configure / `next_id` already applied.
    Spawned,
    /// Lane producers exist but none could spawn — keep the paid queue head.
    Blocked,
    /// No `factory_lane` producer (or product is naval / considered aircraft).
    Compat,
}

/// Precise war-factory delivery for a land (non-naval, non-aircraft) vehicle.
///
/// Walks `Battle::units()` in id order (already sorted). Any living ground
/// WeaponsFactory with a lane counts as a real producer: under construction,
/// missing footprint, overflow, delay, or a blocked door all keep the queue
/// head (`Blocked`) instead of falling back to spiral reinforce.
pub(super) fn spawn_via_war_factory(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    product: &Techno,
) -> WarExit {
    if product.kind != KIND_VEHICLE || needs_shipyard(product) {
        return WarExit::Compat;
    }
    if rules.considered_aircraft(product.index) {
        return WarExit::Compat;
    }

    let mut saw_lane = false;
    let n = b.units().len();
    for i in 0..n {
        let (id, fx, fy, side, hp, kind) = {
            let u = &b.units()[i];
            (u.id, u.x, u.y, u.side, u.hp, u.kind)
        };
        if side != SIDE_PLAYER || hp <= 0 || kind != KIND_BUILDING {
            continue;
        }
        let Some(tid) = meta.get(&id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(factory_t) = rules.get(tid) else {
            continue;
        };
        if is_shipyard(factory_t) || factory_t.water_bound {
            continue;
        }
        let Some(lane) = rules.factory_lane(factory_t.index) else {
            continue;
        };
        // Real lane producer present — never Compat from here on.
        saw_lane = true;
        if b.buildup(id).is_some() {
            continue;
        }
        let Some(cand) = candidate_from(b, id, fx, fy, tid, lane) else {
            continue;
        };
        if !advance_next_id(b, meta, next_id) {
            return WarExit::Blocked;
        }
        let spawn_id = *next_id;
        let hp = product.strength.max(1);
        let unit = Unit {
            id: spawn_id,
            side: SIDE_PLAYER,
            x: cand.start_x,
            y: cand.start_y,
            hp,
            kind: KIND_VEHICLE,
        };
        if !b.spawn_factory_vehicle(
            unit,
            product.mobility,
            cand.producer,
            cand.end_x,
            cand.delay,
        ) {
            continue;
        }
        meta.insert(
            spawn_id,
            UnitMeta {
                type_id: Some(product.id.clone()),
                max_hp: Some(hp),
                sight: Some(product.sight),
            },
        );
        let _ = configure_techno(b, spawn_id, product);
        *next_id = next_id.saturating_add(1);
        return WarExit::Spawned;
    }
    if saw_lane {
        WarExit::Blocked
    } else {
        WarExit::Compat
    }
}

struct Candidate {
    producer: u32,
    start_x: i32,
    start_y: i32,
    end_x: i32,
    delay: u32,
}

fn lane_for_unit(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    id: u32,
) -> Option<FactoryLane> {
    let idx = b.units().binary_search_by_key(&id, |u| u.id).ok()?;
    let unit = &b.units()[idx];
    if unit.hp <= 0 || unit.kind != KIND_BUILDING {
        return None;
    }
    let tid = meta.get(&id).and_then(|m| m.type_id.as_deref())?;
    let techno = rules.get(tid)?;
    rules.factory_lane(techno.index)
}

fn candidate_from(
    b: &Battle,
    producer: u32,
    fx: i32,
    fy: i32,
    tid: &str,
    lane: FactoryLane,
) -> Option<Candidate> {
    let (w, h) = match b.structure_size(producer) {
        Some(size) if size.0 > 0 && size.1 > 0 => size,
        _ => {
            let (fw, fh) = live_foundation(b, producer, Some(tid));
            if fw <= 0 || fh <= 0 {
                return None;
            }
            (fw, fh)
        }
    };
    let (ox, oy) = lane.offset.unwrap_or((w / 2, h / 2));
    let start_x = fx.checked_add(ox)?;
    let start_y = fy.checked_add(oy)?;
    let end_x = fx.checked_add(w)?.checked_sub(i32::from(lane.apron))?;
    Some(Candidate {
        producer,
        start_x,
        start_y,
        end_x,
        delay: lane.delay,
    })
}
