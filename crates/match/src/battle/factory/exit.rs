//! Weapons-factory apron registration, roof launch and ground exits.

use std::collections::HashMap;

use super::naval::{is_shipyard, needs_shipyard};
use super::{
    Battle, KIND_BUILDING, KIND_VEHICLE, Rules, Techno, Unit, UnitMeta, advance_next_id,
    configure_techno, live_foundation,
};
use crate::battle::live::LiveBattle;
use crate::rules::FactoryLane;

/// Register aprons for every living building that has a Bib factory lane.
/// Visible to `crate::battle` so the parent may re-export without E0364.
pub(in crate::battle) fn register_starting_aprons(
    b: &mut Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
) {
    // Registration updates occupancy but never adds or removes units.
    for i in 0..b.units().len() {
        let u = b.units()[i];
        if u.hp > 0
            && u.kind == KIND_BUILDING
            && let Some(building) = super::super::techno_for(meta, rules, u.id)
        {
            super::super::construction::register_access(b, u.id, rules, building);
        }
    }
}

/// Outcome of a precise war-factory land exit attempt.
pub(in crate::battle) enum WarExit {
    /// Unit spawned; meta / configure / `next_id` already applied.
    Spawned { vehicle: u32 },
    /// Every open producer is still releasing an earlier product.
    Busy,
    /// Lane producers exist, but none of them has opened its door yet.
    Blocked,
    /// No lane producer in this ruleset.
    Compat,
}

/// Door and roof share a producer reservation but take different paths out.
///
/// Prefers the crowned primary war factory when it has a free lane; otherwise
/// walks producers in id order. Traffic at the door does not matter here: the
/// product is held inside until its lane is clear.
///
/// The delivery owns an explicit rally. Without one, the arriving
/// vehicle chooses an open cell from the live occupancy at the door.
pub(in crate::battle) fn spawn_via_war_factory(
    live: &mut LiveBattle<'_>,
    product: &Techno,
    owner: u8,
    prefer: Option<u32>,
    rallies: Option<&super::RallyBook>,
) -> WarExit {
    let rules = live.rules;
    if product.kind != KIND_VEHICLE || needs_shipyard(product) {
        return WarExit::Compat;
    }
    // ConsideredAircraft is a targeting/category flag. The movement
    // profile determines whether a vehicle actually needs vertical launch.
    let vertical = product.jumpjet.is_some();

    let mut saw_lane = false;
    let mut busy = false;
    let n = live.battle.units().len();

    // A campaign factory order is bound to one named house's producer.
    // A skirmish primary can fall back to the rest of its side's factories.
    let passes = if owner != live.battle.human_side()
        && prefer
            .and_then(|id| live.battle.mission_house(id))
            .is_some()
    {
        1
    } else {
        2
    };
    for pass in u8::from(prefer.is_none())..passes {
        for i in 0..n {
            let (id, fx, fy, side, hp, kind) = {
                let u = &live.battle.units()[i];
                (u.id, u.x, u.y, u.side, u.hp, u.kind)
            };
            if side != owner || hp <= 0 || kind != KIND_BUILDING {
                continue;
            }
            if pass == 0 {
                if prefer != Some(id) {
                    continue;
                }
            } else if prefer == Some(id) {
                continue;
            }
            let Some(tid) = live.meta.get(&id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let Some(factory_t) = rules.get(tid) else {
                continue;
            };
            if is_shipyard(factory_t)
                || factory_t.water_bound
                || !super::catalog::compatible_owners(rules, factory_t, product)
            {
                continue;
            }
            let Some(lane) = rules.factory_lane(factory_t.index) else {
                continue;
            };
            // Real lane producer present — never Compat from here on.
            saw_lane = true;
            if live.battle.buildup(id).is_some() {
                continue;
            }
            if live.battle.factory_delivery(id).is_some() {
                busy = true;
                continue;
            }
            let Some(cand) = candidate_from(live.battle, id, fx, fy, tid, lane) else {
                continue;
            };
            if !advance_next_id(live.battle, live.meta, live.next_id) {
                return WarExit::Blocked;
            }
            let spawn_id = *live.next_id;
            let hp = product.strength.max(1);
            let unit = Unit {
                id: spawn_id,
                side,
                x: cand.start_x,
                y: cand.start_y,
                hp,
                kind: KIND_VEHICLE,
            };
            // A mobile depot's crew manager takes over at the door. The
            // factory waypoint is for ordinary products, not a harvest order.
            let rally = rallies.and_then(|book| book.assigned(id)).filter(|_| {
                vertical
                    || product.deploys_into.is_empty()
                    || !rules
                        .abilities(product.index)
                        .is_some_and(|a| !a.enslaves.is_empty() && a.slaves_number > 0)
            });
            let admitted = if vertical {
                let destination = rally.unwrap_or_else(|| {
                    let edge = if product.jumpjet.is_some_and(|profile| profile.balloon_hover) {
                        cand.far_y
                    } else {
                        fy
                    };
                    (cand.end_x + 1, edge)
                });
                live.battle.spawn_factory_aircraft(
                    unit,
                    id,
                    cand.delay,
                    lane.unload_rate,
                    destination,
                )
            } else {
                live.battle.spawn_factory_vehicle_on_ramp(
                    unit,
                    product.mobility,
                    id,
                    lane.rest,
                    (cand.delay, lane.unload_rate),
                    rally,
                )
            };
            if !admitted {
                continue;
            }
            live.meta.insert(
                spawn_id,
                UnitMeta {
                    type_id: Some(product.id.clone()),
                    max_hp: Some(hp),
                    sight: Some(product.sight),
                },
            );
            let _ = configure_techno(live.battle, spawn_id, product);
            live.battle.face_factory_exit(spawn_id);
            *live.next_id = live.next_id.saturating_add(1);
            live.battle.note_unit_created(id, spawn_id);
            return WarExit::Spawned { vehicle: spawn_id };
        }
    }
    if busy {
        WarExit::Busy
    } else if saw_lane {
        WarExit::Blocked
    } else {
        WarExit::Compat
    }
}

struct Candidate {
    start_x: i32,
    start_y: i32,
    end_x: i32,
    far_y: i32,
    delay: u32,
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
        start_x,
        start_y,
        end_x,
        far_y: fy.checked_add(h - 1)?,
        delay: lane.delay,
    })
}
