//! Shipyard gates, water adjacency, and naval exit anchors for production.

use std::collections::HashMap;

#[cfg(test)]
use super::SIDE_PLAYER;
use super::catalog::{
    P_AIR, P_BUILDING, P_INFANTRY, P_SHIP, P_WAR, PrimaryState, compatible_owners,
    is_aircraft_factory, is_pad_aircraft,
};
use super::{
    Battle, FACTORY_BUILDING, FACTORY_INFANTRY, FACTORY_UNIT, KIND_BUILDING, KIND_INFANTRY,
    KIND_VEHICLE, Rules, Techno, Unit, UnitMeta, eq_id, live_foundation,
};
use crate::battle::foundation::Foundation;
use crate::rules::within_build_reach as rects_within;

/// Sim water mobility (`MOBILITY_WATER`).
pub(super) const MOBILITY_WATER: u8 = 1;

/// Vehicles that exit a naval yard: `Naval=yes` or water mobility (incl. hover amphibs).
pub(super) fn needs_shipyard(techno: &Techno) -> bool {
    techno.kind == KIND_VEHICLE && (techno.naval.naval || techno.mobility == MOBILITY_WATER)
}

pub(super) fn is_shipyard(techno: &Techno) -> bool {
    eq_id(&techno.factory, FACTORY_UNIT) && techno.water_bound
}

pub(super) fn is_war_factory(techno: &Techno) -> bool {
    eq_id(&techno.factory, FACTORY_UNIT) && !techno.water_bound
}

/// Own side always; other sides only under ally-build + living alliance.
fn placement_anchor_side(b: &Battle, side: u8, ally_build: bool) -> bool {
    if side == b.human_side() {
        return true;
    }
    ally_build && b.allied(side, b.human_side())
}

/// A normal own building grants reach directly. With ally building
/// enabled, eligible structures grant it independently of BaseNormal.
pub(super) fn adjacent_to_own(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    site: Foundation,
    adjacent: i32,
    ally_build: bool,
) -> bool {
    for unit in b.units() {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        if !placement_anchor_side(b, unit.side, ally_build) {
            continue;
        }
        let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
        let provider = tid.and_then(|id| rules.get(id));
        let own_base =
            unit.side == b.human_side() && provider.is_none_or(|t| rules.base_normal(t.index));
        let shared_base =
            ally_build && provider.is_some_and(|t| rules.allows_ally_placement(t.index));
        if !own_base && !shared_base {
            continue;
        }
        let (w, h) = live_foundation(b, unit.id, tid);
        let base = (unit.x, unit.y, w, h);
        if rects_within((site.x, site.y, site.w, site.h), base, adjacent) {
            return true;
        }
    }
    false
}

pub(super) fn shipyard_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    primary: &PrimaryState,
    rallies: Option<&super::RallyBook>,
    product: &Techno,
) -> Option<(i32, i32, u32)> {
    find_preferred_anchor(
        b,
        meta,
        rules,
        b.human_side(),
        primary.get(P_SHIP),
        |t| is_shipyard(t) && compatible_owners(rules, t, product),
        |u, tid, _| {
            let (w, h) = live_foundation(b, u.id, Some(tid));
            b.shipyard_exit_for(
                (u.x, u.y, w, h),
                rallies.and_then(|book| book.assigned(u.id)),
                product.mobility,
                product.speed_class,
            )
        },
    )
}

/// Why no yard can launch a ship. A finished yard without open water in reach
/// refuses it. One that is still under construction keeps it waiting.
pub(super) fn launch_refusal(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    side: u8,
) -> &'static str {
    let open = find_preferred_anchor(b, meta, rules, side, None, is_shipyard, |u, _, _| {
        Some((u.x, u.y))
    });
    if open.is_some() {
        super::EXIT_SEALED
    } else {
        "cannot_place"
    }
}

/// Factory exit / reinforce origin `(x, y, producer_id)`.
/// Naval products require a shipyard with a free water exit; never falls back to `(0,0)`.
/// Prefers the crowned primary when it still qualifies.
pub(super) fn find_factory_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    product: &Techno,
    primary: &PrimaryState,
) -> Option<(i32, i32, u32)> {
    match product.kind {
        KIND_INFANTRY => find_preferred_anchor(
            b,
            meta,
            rules,
            b.human_side(),
            primary.get(P_INFANTRY),
            |t| eq_id(&t.factory, FACTORY_INFANTRY) && compatible_owners(rules, t, product),
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_VEHICLE if is_pad_aircraft(rules, product) => find_preferred_anchor(
            b,
            meta,
            rules,
            b.human_side(),
            primary.get(P_AIR),
            |t| is_aircraft_factory(t) && compatible_owners(rules, t, product),
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_VEHICLE if needs_shipyard(product) => {
            shipyard_anchor(b, meta, rules, primary, None, product)
        }
        KIND_VEHICLE => find_preferred_anchor(
            b,
            meta,
            rules,
            b.human_side(),
            primary.get(P_WAR),
            |t| is_war_factory(t) && compatible_owners(rules, t, product),
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_BUILDING => find_preferred_anchor(
            b,
            meta,
            rules,
            b.human_side(),
            primary.get(P_BUILDING),
            |t| eq_id(&t.factory, FACTORY_BUILDING) && compatible_owners(rules, t, product),
            |u, _, _| Some((u.x, u.y)),
        ),
        _ => None,
    }
}

pub(super) fn find_preferred_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    side: u8,
    prefer: Option<u32>,
    ok: impl Fn(&Techno) -> bool,
    exit_at: impl Fn(&Unit, &str, &Techno) -> Option<(i32, i32)>,
) -> Option<(i32, i32, u32)> {
    let mut best: Option<(u32, i32, i32)> = None;
    let mut preferred: Option<(u32, i32, i32)> = None;
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(techno) = rules.get(tid) else {
            continue;
        };
        // A foundation grants its production queue immediately, but
        // delivery still needs a completed exit.
        if !ok(techno) || b.buildup(unit.id).is_some() {
            continue;
        }
        let Some((ex, ey)) = exit_at(unit, tid, techno) else {
            continue;
        };
        if prefer == Some(unit.id) {
            preferred = Some((unit.id, ex, ey));
        }
        match best {
            Some((id, _, _)) if unit.id >= id => {}
            _ => best = Some((unit.id, ex, ey)),
        }
    }
    preferred.or(best).map(|(id, x, y)| (x, y, id))
}

#[cfg(test)]
mod tests;
