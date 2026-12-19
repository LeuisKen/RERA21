//! Campaign trigger world mutations applied against the live battle.

mod construction;

use std::collections::{HashMap, HashSet};

use super::factory;
use super::{Battle, Rules, Unit, UnitMeta, advance_next_id, configure_techno};
use crate::mission::{Mission, WorldEffect};

const KIND_BUILDING: u8 = 2;
const MOBILITY_WATER: u8 = 1;
const MOBILITY_FLY: u8 = 2;
const SIDE_PLAYER: u8 = 0;

/// Drain and apply queued mission effects in order.
pub(super) fn apply(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
) {
    let effects = mission.drain_effects();
    for effect in effects {
        match effect {
            WorldEffect::Destroy(ids) => {
                battle.scenario_destroy(&ids);
            }
            WorldEffect::Transfer { ids, owner, side } => {
                finish_transfer(battle, mission, registered, &ids, &owner, side);
            }
            WorldEffect::Purge { owner, kind } => {
                let ids = purge_targets(battle, rules, meta, mission, &owner, kind);
                battle.scenario_destroy(&ids);
            }
            WorldEffect::TransferHouse { from, owner, side } => {
                let ids = house_targets(battle, mission, &from);
                finish_transfer(battle, mission, registered, &ids, &owner, side);
            }
            WorldEffect::Damage { x, y, amount } => {
                battle.scenario_damage(x, y, amount);
            }
            WorldEffect::Create {
                type_id,
                owner,
                side,
                x,
                y,
            } => {
                let _ = create_building(
                    battle, rules, meta, next_id, mission, registered, &type_id, &owner, side, x, y,
                );
            }
            WorldEffect::Teleport { owner, x, y } => {
                let ids = teleport_targets(battle, rules, meta, mission, &owner);
                let moved = battle.scenario_teleport(&ids, x, y);
                mission.detach_orders(&moved);
            }
            WorldEffect::Restore { owner, side } => {
                restore_bases(
                    battle, rules, meta, next_id, mission, registered, &owner, side,
                );
            }
            WorldEffect::Wake(ids) => {
                // Action 81: only the tagged ids; sim leaves unrelated units alone.
                battle.scenario_wake(&ids);
            }
            WorldEffect::Hunt { owner } => {
                let ids = hunt_targets(battle, mission, &owner);
                mission.detach_orders(&ids);
                battle.scenario_hunt(&ids);
            }
            WorldEffect::Sell(ids) => {
                finish_sale(battle, rules, meta, mission, &ids);
            }
            WorldEffect::FireSale { owner } => {
                let ids = house_building_targets(battle, mission, &owner);
                finish_sale(battle, rules, meta, mission, &ids);
            }
            WorldEffect::Evict(ids) => {
                // Action 111: evacuate only; never sell or grant credits.
                let _ = battle.scenario_evict(&ids);
            }
        }
    }
    construction::update(battle, rules, meta, next_id, mission, registered);
}

/// On-map living non-buildings registered to `owner` (action 6 / AllToHunt).
fn hunt_targets(battle: &Battle, mission: &Mission, owner: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind == KIND_BUILDING {
            continue;
        }
        if mission.owns(unit.id, owner) {
            ids.push(unit.id);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// On-map living buildings registered to `owner` (action 9 / FireSale).
fn house_building_targets(battle: &Battle, mission: &Mission, owner: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        if mission.owns(unit.id, owner) {
            ids.push(unit.id);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Scripted sell: sim filters; refund half cost only for pre-sale player buildings.
fn finish_sale(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    mission: &mut Mission,
    ids: &[u32],
) {
    if ids.is_empty() {
        return;
    }
    // Snapshot side + cost before scenario_sell drops units; drop the units borrow first.
    let mut pretax: HashMap<u32, (u8, u32)> = HashMap::new();
    {
        let units = battle.units();
        for &id in ids {
            let Some(unit) = units.iter().find(|u| u.id == id) else {
                continue;
            };
            if unit.hp <= 0 {
                continue;
            }
            let cost = meta
                .get(&id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| rules.and_then(|r| r.get(tid)))
                .map(|t| t.cost)
                .unwrap_or(0);
            pretax.insert(id, (unit.side, cost));
        }
    }

    let sold = battle.scenario_sell(ids);
    let mut refund = 0u32;
    for &id in &sold {
        mission.forget_sale(id);
        meta.remove(&id);
        if let Some(&(side, cost)) = pretax.get(&id) {
            if side == SIDE_PLAYER {
                refund = refund.saturating_add(cost / 2);
            }
        }
    }
    if refund > 0 {
        battle.grant(refund);
    }
}

fn finish_transfer(
    battle: &mut Battle,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
    ids: &[u32],
    owner: &str,
    side: u8,
) {
    let transferred = battle.scenario_transfer(ids, side);
    if !owner.is_empty() {
        for &id in &transferred {
            mission.register_owner(id, owner);
            registered.insert(id);
        }
    }
    mission.detach_orders(&transferred);
}

fn purge_targets(
    battle: &Battle,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    kind: u32,
) -> Vec<u32> {
    let mut ids = Vec::new();
    for unit in battle.units() {
        if unit.hp <= 0 || !mission.owns(unit.id, owner) {
            continue;
        }
        if purge_match(unit, rules, meta, kind) {
            ids.push(unit.id);
        }
    }
    // Scope 119 includes limbo passengers; other scopes stay on-map only.
    if kind == 119 {
        for (_, unit) in battle.passengers() {
            if unit.hp <= 0 || !mission.owns(unit.id, owner) {
                continue;
            }
            if purge_match(unit, rules, meta, kind) {
                ids.push(unit.id);
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn house_targets(battle: &Battle, mission: &Mission, from: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    for unit in battle.units() {
        if unit.hp > 0 && mission.owns(unit.id, from) {
            ids.push(unit.id);
        }
    }
    for (_, unit) in battle.passengers() {
        if unit.hp > 0 && mission.owns(unit.id, from) {
            ids.push(unit.id);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn purge_match(
    unit: &Unit,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
    kind: u32,
) -> bool {
    let building = unit.kind == KIND_BUILDING;
    let naval = is_naval(unit.id, rules, meta);
    match kind {
        119 => true,
        120 => building,
        121 => !building && !naval,
        122 => !building && naval,
        _ => false,
    }
}

fn is_naval(id: u32, rules: Option<&Rules>, meta: &HashMap<u32, UnitMeta>) -> bool {
    let Some(tid) = meta.get(&id).and_then(|m| m.type_id.as_deref()) else {
        return false;
    };
    rules
        .and_then(|rules| rules.get(tid))
        .is_some_and(|techno| techno.mobility == MOBILITY_WATER)
}

fn is_flyer(id: u32, rules: Option<&Rules>, meta: &HashMap<u32, UnitMeta>) -> bool {
    let Some(tid) = meta.get(&id).and_then(|m| m.type_id.as_deref()) else {
        return false;
    };
    rules
        .and_then(|rules| rules.get(tid))
        .is_some_and(|techno| techno.mobility == MOBILITY_FLY)
}

/// Registered-owner infantry / vehicles on the map; buildings and flyers stay put.
fn teleport_targets(
    battle: &Battle,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
) -> Vec<u32> {
    let mut ids = Vec::new();
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind == KIND_BUILDING {
            continue;
        }
        if !mission.owns(unit.id, owner) {
            continue;
        }
        if is_flyer(unit.id, rules, meta) {
            continue;
        }
        ids.push(unit.id);
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids
}

/// Heal same-side same-type bases in place; rebuild only when the anchor is clear.
#[allow(clippy::too_many_arguments)]
fn restore_bases(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
    owner: &str,
    side: u8,
) {
    for (type_id, x, y) in mission.starting_bases(owner) {
        let resident = battle
            .units()
            .iter()
            .find(|u| u.hp > 0 && u.kind == KIND_BUILDING && u.x == x && u.y == y)
            .map(|u| (u.id, u.side));
        if let Some((id, unit_side)) = resident {
            let same_type = meta
                .get(&id)
                .and_then(|m| m.type_id.as_deref())
                .is_some_and(|tid| tid.eq_ignore_ascii_case(&type_id));
            if unit_side == side && same_type && mission.owns(id, owner) {
                let _ = battle.scenario_heal_base(id);
            }
            continue;
        }
        let _ = create_building(
            battle, rules, meta, next_id, mission, registered, &type_id, owner, side, x, y,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn create_building(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
    type_id: &str,
    owner: &str,
    side: u8,
    x: i32,
    y: i32,
) -> bool {
    let Some(rules) = rules else {
        return false;
    };
    let Some(techno) = rules.get(type_id) else {
        return false;
    };
    if techno.kind != KIND_BUILDING {
        return false;
    }
    let (w, h) = factory::techno_foundation(techno);
    if !battle.can_place(x, y, w, h) {
        return false;
    }
    if !advance_next_id(battle, meta, next_id) {
        return false;
    }
    let id = *next_id;
    let hp = techno.strength.max(1);
    let unit = Unit {
        id,
        side,
        x,
        y,
        hp,
        kind: KIND_BUILDING,
    };
    if !battle.reinforce_as(unit, 0) {
        return false;
    }
    let placed = battle.units().iter().find(|u| u.id == id);
    if placed.map(|u| u.x != x || u.y != y).unwrap_or(true) {
        battle.scenario_destroy(&[id]);
        meta.remove(&id);
        return false;
    }
    if !battle.reserve_structure(id, w, h) {
        battle.scenario_destroy(&[id]);
        meta.remove(&id);
        return false;
    }
    meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(battle, id, techno);
    if !owner.is_empty() {
        mission.register_owner(id, owner);
        registered.insert(id);
    }
    *next_id = next_id.saturating_add(1);
    true
}

impl super::BattleSession {
    /// Whether living unit `id` holds script Panic, visible under the session shroud.
    ///
    /// Same living-unit + shroud gate as [`super::BattleSession::scripted_body_yaw32`]:
    /// missing / dead / fogged ids never leak panic. Forwards to sim
    /// `Battle::unit_panicked` otherwise.
    pub fn unit_panicked(&self, id: u32) -> bool {
        let Some(battle) = self.battle.as_ref() else {
            return false;
        };
        let Some(unit) = super::unit_by_sorted_id(battle.units(), id) else {
            return false;
        };
        if unit.hp <= 0 {
            return false;
        }
        if !super::unit_visible(unit, self.vision.as_ref(), battle) {
            return false;
        }
        battle.unit_panicked(id)
    }
}

#[cfg(test)]
mod unit_panicked_tests {
    use super::super::BattleSession;
    use serde_json::json;

    fn handle(session: &mut BattleSession, value: &serde_json::Value) {
        let resp = session.handle(&serde_json::to_vec(value).unwrap());
        assert!(
            matches!(resp, super::super::BattleResponse::State { .. }),
            "expected start state, got {resp:?}"
        );
    }

    #[test]
    fn unit_panicked_gates_alive_visible_and_forwards() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "campaign": true,
            "shroud": true,
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100, "sight": 3},
                {"id": 2, "side": 0, "kind": 1, "x": 2, "y": 1, "hp": 240, "sight": 3},
                {"id": 3, "side": 1, "kind": 0, "x": 7, "y": 5, "hp": 100},
                {"id": 9, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800, "sight": 1}
            ]
        });
        handle(&mut session, &body);

        // No battle / missing id → false (never fabricated).
        assert!(!BattleSession::new().unit_panicked(1));
        assert!(!session.unit_panicked(99));

        {
            let battle = session.battle.as_mut().unwrap();
            assert!(battle.set_script_panic(0, 1, true));
            // Vehicles reject script panic in sim; session must still report false.
            assert!(!battle.set_script_panic(0, 2, true));
            assert!(battle.set_script_panic(1, 3, true));
        }

        assert!(session.unit_panicked(1), "visible own infantry panic");
        assert!(!session.unit_panicked(2), "non-infantry never panicked");
        // Fogged enemy: sim holds the flag; session withholds.
        assert!(session.battle.as_ref().unwrap().unit_panicked(3));
        assert!(!session.unit_panicked(3), "fogged panic must not leak");

        // Destroyed / missing ids never report panic through the session gate.
        {
            let battle = session.battle.as_mut().unwrap();
            battle.scenario_destroy(&[1]);
        }
        assert!(!session.unit_panicked(1), "destroyed id is not living");
    }

    #[test]
    fn unit_panicked_false_when_cleared_or_no_shroud_all_visible() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "campaign": true,
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100},
                {"id": 9, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
            ]
        });
        handle(&mut session, &body);
        {
            let battle = session.battle.as_mut().unwrap();
            assert!(battle.set_script_panic(0, 1, true));
            assert!(battle.set_script_panic(1, 2, true));
        }
        // Shroud off → every living unit is visible to the reader.
        assert!(session.unit_panicked(1));
        assert!(session.unit_panicked(2));
        {
            let battle = session.battle.as_mut().unwrap();
            assert!(battle.set_script_panic(0, 1, false));
        }
        assert!(!session.unit_panicked(1), "Unpanic clears the session read");
        assert!(session.unit_panicked(2));
    }
}
