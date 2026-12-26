//! Campaign trigger world mutations applied against the live battle.

mod construction;

use std::collections::{HashMap, HashSet};

use super::factory;
use super::field;
use super::support::Support;
use super::{Battle, Rules, Unit, UnitMeta, advance_next_id, configure_techno};
use crate::mission::{Mission, WorldEffect};
use crate::rules::WarheadProfile;
use rera21_sim::battle::CampaignEvent;
use rera21_sim::combat::debris::Blast;

const KIND_INFANTRY: u8 = 0;
const KIND_BUILDING: u8 = 2;
const MOBILITY_FLY: u8 = 2;
const SIDE_PLAYER: u8 = 0;

fn c4_warhead(rules: Option<&Rules>) -> Option<&WarheadProfile> {
    rules.and_then(|r| r.warhead(&r.general.combat.c4_warhead))
}

/// Without a configured warhead, apply absolute damage at the point.
fn scripted_blast(warhead: Option<&WarheadProfile>, damage: i32) -> (Blast, Option<u16>) {
    let mut blast = Blast {
        damage,
        verses: [1000; 11],
        edge_1000: 1000,
        affects_allies: true,
        infantry_death: 1,
        ..Blast::default()
    };
    let Some(warhead) = warhead else {
        return (blast, None);
    };
    for (v, &value) in blast.verses.iter_mut().zip(&warhead.verses) {
        *v = value;
    }
    blast.infantry_death = warhead.infantry_death;
    blast.spread_256 = warhead.spread_256;
    blast.edge_1000 = warhead.edge_1000;
    blast.wall = warhead.wall;
    blast.wall_absolute = warhead.wall_absolute_destroyer;
    blast.wood = warhead.wood;
    (blast, Some(warhead.prone_damage_1000))
}

/// Drain and apply queued mission effects in order.
/// Returns true when at least one action-106 tech level actually changed.
pub(super) fn apply(
    battle: &mut Battle,
    mut rules: Option<&mut Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
    support: &mut Support,
) -> bool {
    let mut tech_changed = false;
    let effects = mission.drain_effects();
    for effect in effects {
        match effect {
            WorldEffect::Destroy(mut ids) => {
                // A tag stays on a passenger, but action 32 visits only objects on the map.
                ids.retain(|&id| {
                    super::unit_by_sorted_id(battle.units(), id)
                        .is_some_and(|unit| !unit.in_parasite_limbo())
                });
                let death = c4_warhead(rules.as_deref()).map_or(1, |wh| wh.infantry_death);
                battle.scenario_destroy_with(&ids, death);
            }
            WorldEffect::Transfer { ids, owner, side } => {
                finish_transfer(battle, mission, registered, &ids, &owner, side);
            }
            WorldEffect::Purge { owner, kind } => {
                let ids = purge_targets(battle, rules.as_deref(), meta, mission, &owner, kind);
                let death = c4_warhead(rules.as_deref()).map_or(1, |wh| wh.infantry_death);
                battle.scenario_destroy_with(&ids, death);
            }
            WorldEffect::TransferHouse { from, owner, side } => {
                let ids = house_targets(battle, mission, &from);
                finish_transfer(battle, mission, registered, &ids, &owner, side);
            }
            WorldEffect::Damage { x, y, amount } => {
                let (blast, prone) = scripted_blast(c4_warhead(rules.as_deref()), amount);
                battle.scenario_blast(x, y, blast, prone);
            }
            WorldEffect::Create {
                type_id,
                owner,
                side,
                x,
                y,
            } => {
                let _ = create_building(
                    battle,
                    rules.as_deref(),
                    meta,
                    next_id,
                    mission,
                    registered,
                    &type_id,
                    &owner,
                    side,
                    x,
                    y,
                );
            }
            WorldEffect::Teleport { owner, x, y } => {
                let ids = teleport_targets(battle, rules.as_deref(), meta, mission, &owner);
                let moved = battle.scenario_teleport(&ids, x, y);
                mission.detach_orders(&moved);
            }
            WorldEffect::Restore { owner, side } => {
                restore_bases(
                    battle,
                    rules.as_deref(),
                    meta,
                    next_id,
                    mission,
                    registered,
                    &owner,
                    side,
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
                finish_sale(battle, rules.as_deref(), meta, mission, &ids);
            }
            WorldEffect::FireSale { owner } => {
                let ids = house_building_targets(battle, mission, &owner);
                finish_sale(battle, rules.as_deref(), meta, mission, &ids);
            }
            WorldEffect::Evict(ids) => {
                // Action 111: evacuate only; never sell or grant credits.
                let _ = battle.scenario_evict(&ids);
            }
            WorldEffect::SetObjectTechLevel { type_id, level } => {
                // Unknown / missing rules → consume effect, no invent, no tech_changed.
                if let Some(rules) = rules.as_deref_mut() {
                    if rules.set_object_tech_level(&type_id, level) {
                        tech_changed = true;
                    }
                }
            }
            WorldEffect::SuperWeaponCharge {
                kind,
                rule_index,
                value,
                side,
            } => {
                support.apply_charge_action(kind, rule_index, value, side);
            }
            WorldEffect::TurnPower { ids, on } => {
                // Actions 61 / 62: per-building poweredTrait.setTurnedOn.
                let _ = battle.set_buildings_turned_on(&ids, on);
            }
            WorldEffect::AddSuperWeapon {
                rule_index,
                side,
                one_time,
            } => {
                let _ = support.gift_by_index(side, rule_index, one_time);
            }
            WorldEffect::DetonateWarhead { weapon_id, x, y } => {
                // Action 42: P2 is WeaponTypes ordinal → weapon.damage + warhead verses.
                detonate_warhead_action(battle, rules.as_deref(), weapon_id, x, y);
            }
            WorldEffect::Strike { kind, side, x, y } => {
                apply_strike(
                    support,
                    battle,
                    rules.as_deref(),
                    meta,
                    next_id,
                    kind,
                    side,
                    x,
                    y,
                );
            }
            WorldEffect::CreateCrate { crate_type, x, y } => {
                // Action 108: spawn powerup crate at waypoint cell (no regen in campaign).
                let ty = if crate_type < 0 {
                    u32::MAX
                } else {
                    crate_type as u32
                };
                let _ = field::spawn_crate_action(battle, ty, x, y, false);
            }
            WorldEffect::Cheer { owner } => {
                // Action 113: idle infantry of the house cheer (sim order bank).
                let ids = cheer_targets(battle, mission, &owner);
                let _ = battle.order_cheer(&ids);
            }
            WorldEffect::Alliance { owner, other, form } => {
                if let (Some(a), Some(b)) = (mission.house_slot(&owner), mission.house_slot(&other))
                {
                    battle.set_house_alliance(a, b, form);
                } else {
                    let from = mission.house_effect_side(&owner);
                    let to = mission.house_effect_side(&other);
                    let _ = battle.set_campaign_alliance(from, to, form);
                }
            }
            WorldEffect::IonStorm {
                active,
                duration,
                side,
            } => {
                // Duration latched on Mission; Support lightning needs cell strike
                // (90 / 102). Lighting snaps like MapLightingTrait.setLighting —
                // not ambient-step retint timing (71–73 / 142–144).
                let _ = (duration, side, &support);
                mission.apply_ion_storm_lighting(active, battle);
            }
            WorldEffect::ClearSmudges => {
                // Action 118: remove every map smudge / residue mark.
                battle.field_clear_smudges();
            }
        }
    }
    construction::update(battle, rules.as_deref(), meta, next_id, mission, registered);
    tech_changed
}

/// Spawn a mobile unit beside `(x, y)` for campaign factory exit / recruit fill.
#[allow(clippy::too_many_arguments)]
pub(super) fn create_mobile(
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
) -> Option<u32> {
    let rules = rules?;
    let techno = rules.get(type_id)?;
    if techno.kind == KIND_BUILDING {
        return None;
    }
    if !advance_next_id(battle, meta, next_id) {
        return None;
    }
    let id = *next_id;
    let hp = techno.strength.max(1);
    let kind = techno.kind.min(2);
    let unit = Unit {
        id,
        side,
        x,
        y,
        hp,
        kind,
    };
    if !battle.reinforce_as(unit, techno.mobility) {
        return None;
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
        mission.bind_battle_owner(battle, id, owner);
        registered.insert(id);
    }
    *next_id = next_id.saturating_add(1);
    Some(id)
}

/// Action 42: resolve WeaponTypes ordinal → weapon damage + warhead verses / spread.
/// Skip an unknown weapon or warhead.
fn detonate_warhead_action(
    battle: &mut Battle,
    rules: Option<&Rules>,
    weapon_id: i32,
    x: i32,
    y: i32,
) {
    let Some(rules) = rules else {
        return;
    };
    let Some((damage, wh)) = rules.weapon_by_ordinal(weapon_id) else {
        return;
    };
    let (blast, prone) = scripted_blast(Some(wh), damage);
    battle.scenario_detonate(x, y, blast, prone);
}

/// Map trigger strike actions onto Support force-cast (bypasses charge / ownership).
/// Baseline IronCurtainAt / Nuke / LightningStrike call `activateEffect(..., true)`.
fn apply_strike(
    support: &mut Support,
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    kind: u32,
    side: u8,
    x: i32,
    y: i32,
) {
    let Some(rules) = rules else {
        return;
    };
    for key in strike_aliases(kind) {
        if support.force_activate(side, key, x, y, battle, rules, meta, next_id) {
            return;
        }
    }
}

fn strike_aliases(kind: u32) -> &'static [&'static str] {
    match kind {
        // IronCurtainAt
        109 => &["IronCurtain", "IRONCURTAIN", "IronCurtainSpecial"],
        // NukeStrike
        95 => &["Nuke", "MultiMissile", "NukeDummy", "NuclearMissile"],
        // LightningStrikeLegacy / LightningStrike
        90 | 102 => &["LightningStorm", "Lightning", "WeatherStorm"],
        _ => &[],
    }
}

/// Idle living infantry registered to `owner` (action 113 / Cheer).
fn cheer_targets(battle: &Battle, mission: &Mission, owner: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_INFANTRY {
            continue;
        }
        if !mission.owns(unit.id, owner) {
            continue;
        }
        // Baseline CheerExecutor: only unitOrderTrait.isIdle().
        if !battle.order_is_idle(unit.id) {
            continue;
        }
        ids.push(unit.id);
    }
    ids.sort_unstable();
    ids.dedup();
    ids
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

/// Only sold player structures refund credits. Capture their ownership before removal.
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
    let mut owned = Vec::new();
    for &id in ids {
        if super::unit_by_sorted_id(battle.units(), id)
            .is_some_and(|u| u.side == SIDE_PLAYER && u.kind == KIND_BUILDING && u.hp > 0)
        {
            owned.push(id);
        }
    }
    owned.sort_unstable();
    let mut owner = owned.into_iter().peekable();
    let prices = factory::PriceBook::default();
    let mut refund = 0u32;
    // Both streams are ordered by id. The sale outcome also deduplicates mission tags.
    for id in battle.scenario_sell(ids) {
        while owner.peek().is_some_and(|&candidate| candidate < id) {
            owner.next();
        }
        if owner.peek() == Some(&id)
            && let Some(rules) = rules
            && let Some(t) = super::techno_for(meta, rules, id)
        {
            refund = refund.saturating_add(prices.structure_refund(rules, t));
        }
        battle.record_campaign_event(CampaignEvent::Sold { id });
        mission.forget_sale(id);
        meta.remove(&id);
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
            // Permanent house flip only; unknown / same house / empty skip the event.
            if mission.known_owner_differs(id, owner) {
                battle.record_campaign_event(CampaignEvent::OwnerChanged { id });
            }
            mission.bind_battle_owner(battle, id, owner);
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
        if unit.hp <= 0
            || (kind != 119 && unit.in_parasite_limbo())
            || !mission.owns(unit.id, owner)
        {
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
        .is_some_and(|techno| techno.naval.naval)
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
    if !battle.can_build(x, y, w, h) {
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
    if placed.is_none_or(|u| u.x != x || u.y != y) || !battle.reserve_structure(id, w, h) {
        // Roll back placement without firing a death weapon or reporting a loss.
        let _ = battle.scenario_sell(&[id]);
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
        mission.bind_battle_owner(battle, id, owner);
        registered.insert(id);
    }
    *next_id = next_id.saturating_add(1);
    true
}

impl super::BattleSession {
    /// Select the panic strip for a visible, living infantryman reacting to
    /// fear or to a script. Hidden actors never expose this action.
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
        battle.panic_animation(id)
    }

    /// Visible attack sequence, including the recovery cels after release.
    pub fn infantry_fire_stage(&self, id: u32) -> Option<u16> {
        self.infantry_fire_pose(id).map(|pose| pose.0)
    }

    /// Current stage, weapon slot and stance for a visible infantry attack.
    pub fn infantry_fire_pose(&self, id: u32) -> Option<(u16, u8, bool)> {
        let battle = self.battle.as_ref()?;
        let stage = battle.infantry_fire_pose(id)?;
        let unit = super::unit_by_sorted_id(battle.units(), id)?;
        (unit.kind == KIND_INFANTRY
            && unit.hp > 0
            && super::unit_visible(unit, self.vision.as_ref(), battle))
        .then_some(stage)
    }

    pub fn infantry_posture(&self, id: u32) -> Option<(bool, u32)> {
        let battle = self.battle.as_ref()?;
        let posture = battle.infantry_posture(id)?;
        let unit = super::unit_by_sorted_id(battle.units(), id)?;
        super::unit_visible(unit, self.vision.as_ref(), battle).then_some(posture)
    }

    /// Rotor and landing transitions use the same visibility gate as other unit poses.
    pub fn rotor_pose(&self, id: u32) -> Option<(u32, Option<(bool, u32)>)> {
        let battle = self.battle.as_ref()?;
        let state = battle.rotor_pose(id)?;
        let unit = super::unit_by_sorted_id(battle.units(), id)?;
        super::unit_visible(unit, self.vision.as_ref(), battle).then_some(state)
    }

    /// Living, visible infantry deploy / undeploy age for native sprites.
    ///
    /// Probes sim `Battle::infantry_stance` first so never-swapped ids exit after
    /// one lookup; living / kind gates stay inside sim, then this session still
    /// withholds fogged ids. Includes undeploy transitions (`deployed == false`)
    /// after a successful swap; never-swapped units stay `None`.
    pub fn infantry_stance(&self, id: u32) -> Option<super::InfantryStance> {
        let battle = self.battle.as_ref()?;
        let stance = battle.infantry_stance(id)?;
        let unit = super::unit_by_sorted_id(battle.units(), id)?;
        if unit.hp <= 0 {
            return None;
        }
        if !super::unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        Some(stance)
    }
}

#[cfg(test)]
mod scripted_loss_tests {
    use super::super::{BattleResponse, BattleSession};
    use rera21_sim::battle::{CampaignEvent, CombatVisualKind};
    use rera21_sim::combat::debris::Profile;
    use serde_json::json;

    #[test]
    fn trigger_losses_reach_the_battle_and_the_presentation_batch() {
        for action in [32, 42, 63, 119, 121] {
            let request = json!({
                "op": "start", "profileId": "ra2", "campaign": true,
                "width": 16, "height": 8, "blocked": [],
                "units": [
                    {"id": 1, "side": 1, "kind": 1, "hp": 240, "x": 3, "y": 3},
                    {"id": 2, "side": 0, "kind": 1, "hp": 240, "x": 5, "y": 3},
                    {"id": 3, "side": 0, "kind": 1, "hp": 240, "x": 13, "y": 3}
                ],
                "types": {"1": "Truck", "2": "Heavy", "3": "Heavy"},
                "owners": {"1": "Soviets", "2": "Greece", "3": "Greece"},
                "objectTags": {"1": "marked"},
                "rules": {
                    "VehicleTypes": [["0", "Truck"], ["1", "Heavy"]],
                    "Truck": [["Strength", "75"], ["Explodes", "yes"], ["DeathWeapon", "Burst"]],
                    "Heavy": [["Strength", "1000"], ["Armor", "heavy"]],
                    "Burst": [["Damage", "300"], ["Warhead", "Heat"], ["RadLevel", "100"],
                              ["Projectile", "Hidden"]],
                    "Hidden": [["Inviso", "yes"]],
                    "Heat": [["CellSpread", "8"], ["PercentAtMax", ".1"], ["AnimList", "FLASH"],
                             ["Verses", "100%,100%,100%,100%,50%,50%,100%,100%,100%,100%,100%"]],
                    "General": [["DropPodWeapon", "Strike"]],
                    "Strike": [["Damage", "100"], ["Warhead", "Direct"]],
                    "CombatDamage": [["C4Warhead", "Direct"]],
                    "Direct": [["Verses", "100%"]]
                },
                "scenario": {
                    "Basic": [["Player", "Greece"]],
                    "Houses": [["0", "Greece"], ["1", "Soviets"]],
                    "Greece": [["Country", "Greeks"]], "Soviets": [["Country", "Russians"]],
                    "Tags": [["marked", "0,Marked,trigger"]],
                    "Triggers": [["trigger", "Soviets,<none>,Trigger,0,1,1,1,0"]],
                    "Events": [["trigger", "1,13,0,1"]],
                    "Actions": [["trigger", format!("1,{action},0,{},0,0,0,0,A", u8::from(action >= 119))]],
                    "Waypoints": [["0", "3003"]]
                }
            });
            let mut session = BattleSession::new();
            let start = session.handle(&serde_json::to_vec(&request).unwrap());
            assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
            session.configure_impact_timing(|_| 12);
            session.configure_vehicle_losses(|_, _| Profile {
                explosions: 1,
                explosions_ticks: vec![12],
                ..Default::default()
            });
            assert!(matches!(
                session.step(8, &[]),
                BattleResponse::State { tick: 8, .. }
            ));
            let BattleResponse::State {
                units,
                impacts,
                shots,
                ..
            } = session.step(7, &[])
            else {
                panic!("missing state for action {action}");
            };
            let hp: Vec<_> = units.iter().map(|u| (u.id, u.hp)).collect();
            assert_eq!(hp, [(2, 884), (3, 1000)], "action {action}");
            assert!(shots.is_empty());
            let impacts = impacts.unwrap();
            assert_eq!(impacts.len(), 1);
            assert_eq!((impacts[0].from, impacts[0].tx, impacts[0].ty), (1, 3, 3));
            let [x, y, _] = impacts[0].projectile_position.unwrap();
            let distance = (x - 3 * 256).pow(2) + (y - 3 * 256).pow(2);
            assert!((30 * 30..=34 * 34).contains(&distance));
            let battle = session.battle.as_ref().unwrap();
            assert_eq!(battle.rad_site_level_at(3, 3), 100);
            assert_eq!(
                battle.campaign_events(),
                &[CampaignEvent::Destroyed { id: 1, attacker: 0 }]
            );
            let wrecks: Vec<_> = session
                .drain_combat_effects()
                .filter(|(event, _, _)| event.kind == CombatVisualKind::VehicleDeath)
                .collect();
            assert_eq!(wrecks.len(), 1);
            assert_eq!(wrecks[0].0.target, 1);
            let wreck = wrecks[0].2.as_ref().unwrap();
            assert_eq!(wreck.explosion, Some(0));
            assert_eq!(wreck.origin[..2], [3 * 256, 3 * 256]);
            assert!(impacts[0].animation_id > 0 && impacts[0].animation_id < wreck.explosion_id);
        }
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

#[cfg(test)]
mod infantry_stance_tests {
    use super::super::{BattleResponse, BattleSession, InfantryStance};
    use serde_json::json;

    fn handle(session: &mut BattleSession, value: &serde_json::Value) -> BattleResponse {
        session.handle(&serde_json::to_vec(value).unwrap())
    }

    fn assert_state(resp: &BattleResponse) {
        assert!(
            matches!(resp, BattleResponse::State { .. }),
            "expected start state, got {resp:?}"
        );
    }

    fn deployed_ids(state: &BattleResponse) -> Vec<u32> {
        match state {
            BattleResponse::State {
                deployed: Some(ids),
                ..
            } => ids.to_vec(),
            BattleResponse::State { deployed: None, .. } => Vec::new(),
            other => panic!("expected state, got {other:?}"),
        }
    }

    /// Two brace GIs + vehicle filler + fogged enemy infantry + own yard.
    fn brace_start(shroud: bool) -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 14,
            "height": 12,
            "blocked": [],
            "faction": 0,
            "campaign": shroud,
            "shroud": shroud,
            "infantryDeployTiming": {"GI": {"deploy": 0, "undeploy": 2, "fire": 6}},
            "rules": {
                "InfantryTypes": [["0", "GI"]],
                "VehicleTypes": [["0", "HTK"]],
                "BuildingTypes": [["0", "GACNST"]],
                "GI": [
                    ["Strength", "125"],
                    ["Speed", "4"],
                    ["Sight", "5"],
                    ["Armor", "none"],
                    ["Primary", "M60"],
                    ["Secondary", "Para"],
                    ["Deployer", "yes"],
                    ["DeployFire", "yes"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"],
                    ["Armor", "heavy"],
                    ["Primary", "105mm"]
                ],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Power", "0"],
                    ["Sight", "8"],
                    ["Armor", "concrete"],
                    ["Factory", "BuildingType"],
                    ["ConstructionYard", "yes"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"]
                ],
                "M60": [
                    ["Damage", "15"],
                    ["Range", "4"],
                    ["ROF", "20"],
                    ["Warhead", "SA"]
                ],
                "Para": [
                    ["Damage", "20"],
                    ["Range", "5"],
                    ["ROF", "40"],
                    ["Warhead", "SA"]
                ],
                "105mm": [
                    ["Damage", "40"],
                    ["Range", "4"],
                    ["ROF", "40"],
                    ["Warhead", "AP"]
                ],
                "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
                "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
            },
            "types": {
                "1": "GI",
                "2": "GI",
                "3": "HTK",
                "4": "GI",
                "9": "GACNST"
            },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100, "sight": 5},
                {"id": 2, "side": 0, "kind": 0, "x": 3, "y": 2, "hp": 100, "sight": 5},
                {"id": 3, "side": 0, "kind": 1, "x": 4, "y": 4, "hp": 240, "sight": 6},
                {"id": 4, "side": 1, "kind": 0, "x": 12, "y": 10, "hp": 100},
                {"id": 9, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800, "sight": 1}
            ]
        })
    }

    #[test]
    fn infantry_stance_deploy_selected_batch_retract_move_timing_and_gates() {
        let mut session = BattleSession::new();
        assert_state(&handle(&mut session, &brace_start(false)));

        // No battle / missing / non-infantry / never-swapped → None.
        assert_eq!(BattleSession::new().infantry_stance(1), None);
        assert_eq!(session.infantry_stance(99), None);
        assert_eq!(session.infantry_stance(3), None, "vehicle never has stance");
        assert_eq!(session.infantry_stance(1), None, "configure starts empty");
        assert_eq!(session.infantry_stance(2), None);

        // Multi-infantry DeploySelected expands both; snapshot ids match display.
        let expanded = handle(
            &mut session,
            &json!({"op": "deploySelected", "ids": [1, 3, 99, 2, 1]}),
        );
        assert_state(&expanded);
        let braced = deployed_ids(&expanded);
        assert!(braced.contains(&1), "{braced:?}");
        assert!(braced.contains(&2), "{braced:?}");
        assert!(
            !braced.contains(&3),
            "non-infantry must not appear in deployed: {braced:?}"
        );
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );
        assert_eq!(
            session.infantry_stance(2),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );
        assert_eq!(session.infantry_stance(3), None);

        // Idle step ages both stances together.
        assert_state(&handle(&mut session, &json!({"op": "step", "ticks": 2})));
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 2
            })
        );
        assert_eq!(
            session.infantry_stance(2),
            Some(InfantryStance {
                deployed: true,
                elapsed: 2
            })
        );
        assert_eq!(
            deployed_ids(&handle(&mut session, &json!({"op": "state"}))),
            braced,
            "deployed_snapshot stays synced while idle"
        );

        // Pack both via DeploySelected; undeploy transition must still be readable.
        let packed = handle(
            &mut session,
            &json!({"op": "deploySelected", "ids": [2, 1]}),
        );
        assert_state(&packed);
        assert!(deployed_ids(&packed).is_empty(), "both retracted");
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 0
            }),
            "undeploy transition must reach display"
        );
        assert_eq!(
            session.infantry_stance(2),
            Some(InfantryStance {
                deployed: false,
                elapsed: 0
            })
        );

        // Re-expand one, then move auto-undeploys with age reset.
        assert_state(&handle(
            &mut session,
            &json!({"op": "deploySelected", "ids": [1]}),
        ));
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );
        assert_state(&handle(&mut session, &json!({"op": "step", "ticks": 3})));
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 3
            })
        );
        let moved = handle(
            &mut session,
            &json!({"op": "move", "ids": [1], "x": 6, "y": 2}),
        );
        assert_state(&moved);
        assert!(!deployed_ids(&moved).contains(&1));
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 0
            }),
            "move leave is a successful swap for Undeploy anim"
        );

        // Illegal-only batch rejects without clearing existing stance age.
        assert_state(&handle(&mut session, &json!({"op": "step", "ticks": 1})));
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 1
            })
        );
        let before = handle(&mut session, &json!({"op": "state"}));
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "deploySelected", "ids": [99, 3, 4]})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 1
            })
        );

        // Fresh start resets stance reads.
        assert_state(&handle(&mut session, &brace_start(false)));
        assert_eq!(session.infantry_stance(1), None);
        assert_eq!(session.infantry_stance(2), None);
        assert!(deployed_ids(&handle(&mut session, &json!({"op": "state"}))).is_empty());
    }

    #[test]
    fn infantry_stance_withholds_fogged_enemy_and_dead() {
        let mut session = BattleSession::new();
        assert_state(&handle(&mut session, &brace_start(true)));

        // Own GI expands under shroud; fogged far enemy never swapped → None.
        assert_state(&handle(
            &mut session,
            &json!({"op": "deploySelected", "ids": [1]}),
        ));
        assert_eq!(
            session.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );
        assert_eq!(session.infantry_stance(4), None, "enemy never swapped");

        // Force a swap on the fogged GI via temporary player ownership, then
        // return it to the enemy seat — sim keeps stance; session must not leak.
        {
            let battle = session.battle.as_mut().unwrap();
            assert_eq!(battle.scenario_transfer(&[4], 0), vec![4]);
            assert!(battle.toggle_stance(4));
            assert_eq!(
                battle.infantry_stance(4),
                Some(InfantryStance {
                    deployed: true,
                    elapsed: 0
                })
            );
            assert_eq!(battle.scenario_transfer(&[4], 1), vec![4]);
            assert_eq!(
                battle.infantry_stance(4),
                Some(InfantryStance {
                    deployed: true,
                    elapsed: 0
                })
            );
        }
        assert_eq!(
            session.infantry_stance(4),
            None,
            "fogged stance must not leak"
        );
        assert!(!deployed_ids(&handle(&mut session, &json!({"op": "state"}))).contains(&4));

        // Destroy braced GI → session gate hides stance.
        {
            let battle = session.battle.as_mut().unwrap();
            battle.scenario_destroy(&[1]);
        }
        assert_eq!(
            session.infantry_stance(1),
            None,
            "destroyed id is not living"
        );
        assert!(!deployed_ids(&handle(&mut session, &json!({"op": "state"}))).contains(&1));
    }
}

#[cfg(test)]
mod set_object_tech_level_tests {
    use std::collections::{BTreeMap, HashMap, HashSet};

    use super::Support;
    use super::apply;
    use super::{Battle, Rules};
    use crate::mission::{Mission, Sections, WorldEffect};

    fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, entries) in rows {
            map.insert(
                (*name).to_string(),
                entries
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    #[test]
    fn scripted_detonation_obeys_configured_radius_beyond_sixteen_cells() {
        use rera21_sim::battle::{KIND_TANK, SIDE_ENEMY, Unit};

        let rules = Rules::new(&sections(&[
            ("General", &[("DropPodWeapon", "Detonator")]),
            ("Detonator", &[("Warhead", "Wide"), ("Damage", "20")]),
            (
                "Wide",
                &[
                    ("CellSpread", "19"),
                    ("PercentAtMax", "100%"),
                    ("Verses", "100%"),
                ],
            ),
        ]));
        let units = [19, 20]
            .into_iter()
            .map(|x| Unit {
                id: x as u32,
                side: SIDE_ENEMY,
                kind: KIND_TANK,
                x,
                y: 3,
                hp: 100,
            })
            .collect();
        let mut battle = Battle::new(32, 8, units, vec![false; 32 * 8]);
        battle.set_campaign(true);
        super::detonate_warhead_action(&mut battle, Some(&rules), 0, 0, 3);
        assert_eq!(battle.units()[0].hp, 80);
        assert_eq!(battle.units()[1].hp, 100);
    }

    fn tech_mission() -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,99")]),
            ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        mission
    }

    fn tech_rules() -> Rules {
        Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "E1")]),
            ("BuildingTypes", &[("0", "GAPILL")]),
            (
                "E1",
                &[("TechLevel", "1"), ("Cost", "200"), ("Strength", "125")],
            ),
            (
                "GAPILL",
                &[
                    ("TechLevel", "2"),
                    ("Cost", "300"),
                    ("Strength", "400"),
                    ("Owner", "Americans"),
                ],
            ),
        ]))
    }

    fn set_tech(type_id: &str, level: i32) -> WorldEffect {
        WorldEffect::SetObjectTechLevel {
            type_id: type_id.into(),
            level,
        }
    }

    #[test]
    fn apply_set_tech_level_change_repeat_unknown_and_none_rules() {
        let mut battle = Battle::new(8, 8, vec![], vec![false; 64]);
        let mut rules = tech_rules();
        let mut meta = HashMap::new();
        let mut next_id = 1;
        let mut registered = HashSet::new();
        let mut mission = tech_mission();

        assert_eq!(rules.get("E1").unwrap().tech_level, 1);

        // Negative disable.
        mission.push_effect_for_test(set_tech("E1", -1));
        assert!(apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert_eq!(rules.get("E1").unwrap().tech_level, -1);

        // Unlock.
        mission.push_effect_for_test(set_tech("E1", 2));
        assert!(apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert_eq!(rules.get("E1").unwrap().tech_level, 2);

        // Repeat same level → false; effect still consumed.
        mission.push_effect_for_test(set_tech("E1", 2));
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert!(mission.drain_effects().is_empty());

        // Unknown object: consume, do not invent.
        mission.push_effect_for_test(set_tech("NOPE", 5));
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert!(rules.get("NOPE").is_none());

        // Disable another indexed techno.
        mission.push_effect_for_test(set_tech("GAPILL", -1));
        assert!(apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert_eq!(rules.get("GAPILL").unwrap().tech_level, -1);

        // Mixed with a no-op destroy: both consumed; tech change still reports true.
        mission.push_effect_for_test(WorldEffect::Destroy(vec![]));
        mission.push_effect_for_test(set_tech("E1", 3));
        assert!(apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert_eq!(rules.get("E1").unwrap().tech_level, 3);
        assert!(mission.drain_effects().is_empty());

        // None rules: effect drained, session rules untouched.
        mission.push_effect_for_test(set_tech("E1", 9));
        assert!(!apply(
            &mut battle,
            None,
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert_eq!(rules.get("E1").unwrap().tech_level, 3);
        assert!(mission.drain_effects().is_empty());
    }
}

#[cfg(test)]
mod superweapon_charge_apply_tests {
    use std::collections::{BTreeMap, HashMap, HashSet};

    use rera21_sim::battle::{KIND_BASE, SIDE_PLAYER, Unit};

    use super::Support;
    use super::apply;
    use super::{Battle, UnitMeta};
    use crate::mission::{Mission, Sections, WorldEffect};
    use crate::rules::Rules;

    fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, entries) in rows {
            map.insert(
                (*name).to_string(),
                entries
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    #[test]
    fn apply_charge_actions_cover_overlay_reset_and_reject_bad_side() {
        let secs = sections(&[
            ("SuperWeaponTypes", &[("0", "ParaDrop")]),
            (
                "ParaDrop",
                &[
                    ("Type", "ParaDrop"),
                    ("RechargeTime", "10"),
                    ("SidebarImage", "PARAICON"),
                    ("IsPowered", "no"),
                ],
            ),
            ("BuildingTypes", &[("0", "GAPAD")]),
            (
                "GAPAD",
                &[("Strength", "1000"), ("SuperWeapon", "ParaDrop")],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            ("E1", &[("Strength", "125")]),
            (
                "General",
                &[
                    ("AllyParaDropInf", "E1"),
                    ("AllyParaDropNum", "1"),
                    ("SovParaDropInf", "E1"),
                    ("SovParaDropNum", "1"),
                    ("YuriParaDropInf", "E1"),
                    ("YuriParaDropNum", "1"),
                    ("AmerParaDropInf", "E1"),
                    ("AmerParaDropNum", "1"),
                ],
            ),
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,99")]),
            ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut support = Support::new(Some(&secs), 0);
        let mut battle = Battle::new(
            8,
            8,
            vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            }],
            vec![false; 64],
        );
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GAPAD".into()),
                max_hp: None,
                sight: None,
            },
        );
        support.sync(&battle, &meta, true);
        assert_eq!(support.view().unwrap()[0].remaining, 9000);

        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        let mut rules = Rules::new(&secs);
        let mut next_id = 2;
        let mut registered = HashSet::new();

        mission.push_effect_for_test(WorldEffect::SuperWeaponCharge {
            kind: 132,
            rule_index: 0,
            value: 4500,
            side: SIDE_PLAYER,
        });
        mission.push_effect_for_test(WorldEffect::SuperWeaponCharge {
            kind: 129,
            rule_index: 0,
            value: 90,
            side: SIDE_PLAYER,
        });
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut support,
        ));
        assert_eq!(support.view().unwrap()[0].total, 4500);
        assert_eq!(support.view().unwrap()[0].remaining, 451);

        // Enemy side must not clear the player overlay.
        mission.push_effect_for_test(WorldEffect::SuperWeaponCharge {
            kind: 133,
            rule_index: 0,
            value: 0,
            side: 1,
        });
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut support,
        ));
        assert_eq!(support.view().unwrap()[0].total, 4500);

        mission.push_effect_for_test(WorldEffect::SuperWeaponCharge {
            kind: 133,
            rule_index: 0,
            value: 0,
            side: SIDE_PLAYER,
        });
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut support,
        ));
        assert_eq!(support.view().unwrap()[0].total, 9000);
        assert_eq!(support.view().unwrap()[0].remaining, 451);
    }
}

#[cfg(test)]
mod campaign_owner_sale_tests {
    use std::collections::{BTreeMap, HashMap, HashSet};

    use rera21_sim::battle::{CampaignEvent, KIND_BASE, KIND_INFANTRY, Unit, default_hp};

    use super::Support;
    use super::apply;
    use super::{Battle, Rules};
    use crate::mission::{Mission, Sections, WorldEffect};

    fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, entries) in rows {
            map.insert(
                (*name).to_string(),
                entries
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    fn house_mission() -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Cuba", &[("Country", "Cubans"), ("Allies", "Soviets")]),
            (
                "Houses",
                &[("0", "Greece"), ("1", "Soviets"), ("2", "Cuba")],
            ),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,99")]),
            ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        mission
    }

    fn sell_rules() -> Rules {
        Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "PROP")]),
            (
                "PROP",
                &[("Strength", "200"), ("Cost", "400"), ("Sight", "2")],
            ),
        ]))
    }

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    #[test]
    fn tags_skip_passengers_and_house_destruction_obeys_the_selected_class() {
        use rera21_sim::battle::{CombatVisualKind, KIND_TANK};
        let mut battle = Battle::new(
            10,
            5,
            vec![
                unit(1, 0, KIND_INFANTRY, 1, 1),
                unit(2, 0, KIND_TANK, 2, 1),
                unit(3, 0, KIND_BASE, 4, 1),
                unit(4, 0, KIND_TANK, 7, 1),
            ],
            vec![false; 50],
        );
        battle.set_campaign(true);
        assert!(battle.board(&[(1, 1)], 2, 2, 1));
        battle.clear_campaign_events();
        let mut mission = house_mission();
        for id in 1..=4 {
            mission.register_owner(id, "Greece");
        }
        let mut rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "LandingCraft")]),
            ("LandingCraft", &[("Naval", "yes"), ("SpeedType", "Hover")]),
        ]));
        let mut meta = HashMap::from([(
            4,
            super::UnitMeta {
                type_id: Some("LandingCraft".into()),
                ..Default::default()
            },
        )]);
        let targets =
            |kind| super::purge_targets(&battle, Some(&rules), &meta, &mission, "Greece", kind);
        assert_eq!(targets(119), [1, 2, 3, 4]);
        assert_eq!(targets(120), [3]);
        assert_eq!(targets(121), [2]);
        assert_eq!(targets(122), [4]);
        mission.push_effect_for_test(WorldEffect::Destroy(vec![1]));
        for kind in [120, 122] {
            mission.push_effect_for_test(WorldEffect::Purge {
                kind,
                owner: "Greece".into(),
            });
        }
        let mut next_id = 5;
        apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut HashSet::new(),
            &mut Support::default(),
        );
        assert!(battle.is_carried(1));
        assert_eq!(
            battle.campaign_events(),
            &[
                CampaignEvent::Destroyed { id: 3, attacker: 0 },
                CampaignEvent::Destroyed { id: 4, attacker: 0 },
            ]
        );
        assert!(
            battle
                .combat_visuals()
                .iter()
                .any(|v| v.kind == CombatVisualKind::BuildingDeath)
        );
        assert!(
            battle
                .combat_visuals()
                .iter()
                .any(|v| v.kind == CombatVisualKind::VehicleDeath)
        );
    }

    #[test]
    fn campaign_sale_uses_rules_for_owned_structures_only() {
        let mut b = Battle::new(
            8,
            8,
            vec![
                unit(1, 0, super::KIND_BUILDING, 1, 1),
                unit(2, 1, super::KIND_BUILDING, 5, 5),
            ],
            vec![false; 64],
        );
        b.set_campaign(true);
        b.set_economy(1000);
        let rules = Rules::new(&sections(&[
            ("General", &[("RefundPercent", "30%")]),
            ("BuildingTypes", &[("0", "POST")]),
            (
                "POST",
                &[("Strength", "200"), ("Cost", "700"), ("Unsellable", "yes")],
            ),
        ]));
        let mut meta = HashMap::new();
        for id in [1, 2] {
            meta.insert(
                id,
                super::UnitMeta {
                    type_id: Some("POST".into()),
                    max_hp: Some(200),
                    sight: Some(2),
                },
            );
        }
        let mut mission = house_mission();
        super::finish_sale(
            &mut b,
            Some(&rules),
            &mut meta,
            &mut mission,
            &[2, 1, 1, 99],
        );
        assert_eq!(b.credits(), 1210);
        assert!(meta.is_empty());
    }

    #[test]
    fn finish_sale_records_sold_once_skips_misses_and_forgets() {
        let mut battle = Battle::new(
            8,
            8,
            vec![
                unit(1, 0, KIND_BASE, 1, 1),
                unit(2, 1, KIND_BASE, 3, 1),
                unit(3, 1, KIND_INFANTRY, 5, 1),
            ],
            vec![false; 64],
        );
        battle.set_campaign(true);
        let mut rules = sell_rules();
        let mut meta = HashMap::new();
        meta.insert(
            1,
            super::UnitMeta {
                type_id: Some("PROP".into()),
                max_hp: Some(200),
                sight: Some(2),
            },
        );
        meta.insert(
            2,
            super::UnitMeta {
                type_id: Some("PROP".into()),
                max_hp: Some(200),
                sight: Some(2),
            },
        );
        let mut next_id = 10;
        let mut registered = HashSet::new();
        let mut mission = house_mission();
        mission.register_owner(1, "Greece");
        mission.register_owner(2, "Soviets");

        // Duplicate + missing + non-building ids; only real sells emit Sold.
        mission.push_effect_for_test(WorldEffect::Sell(vec![1, 99, 1, 3, 2]));
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert_eq!(
            battle.campaign_events(),
            &[CampaignEvent::Sold { id: 1 }, CampaignEvent::Sold { id: 2 },]
        );
        assert!(!meta.contains_key(&1));
        assert!(!meta.contains_key(&2));
        assert!(!battle.units().iter().any(|u| u.id == 1 && u.hp > 0));
        assert!(!battle.units().iter().any(|u| u.id == 2 && u.hp > 0));
        // Infantry left alone.
        assert!(battle.units().iter().any(|u| u.id == 3 && u.hp > 0));
    }

    #[test]
    fn finish_transfer_owner_changed_only_on_known_house_flip() {
        let mut battle = Battle::new(
            8,
            8,
            vec![
                unit(1, 1, KIND_INFANTRY, 1, 1),
                unit(2, 1, KIND_INFANTRY, 2, 1),
                unit(3, 1, KIND_INFANTRY, 3, 1),
            ],
            vec![false; 64],
        );
        battle.set_campaign(true);
        let mut rules = sell_rules();
        let mut meta = HashMap::new();
        let mut next_id = 10;
        let mut registered = HashSet::new();
        let mut mission = house_mission();
        // 1: Soviets → Greece (emit). 2: already Greece (no). 3: unregistered (no).
        mission.register_owner(1, "Soviets");
        mission.register_owner(2, "Greece");

        mission.push_effect_for_test(WorldEffect::Transfer {
            ids: vec![1, 2, 3],
            owner: "Greece".into(),
            side: 0,
        });
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert_eq!(
            battle.campaign_events(),
            &[CampaignEvent::OwnerChanged { id: 1 }]
        );
        assert!(mission.owns(1, "Greece"));
        assert!(mission.owns(2, "Greece"));
        assert!(mission.owns(3, "Greece"));
        assert!(registered.contains(&1));
        assert!(registered.contains(&2));
        assert!(registered.contains(&3));
        assert_eq!(battle.units()[0].side, 0);
        assert_eq!(battle.units()[1].side, 0);
        assert_eq!(battle.units()[2].side, 0);
    }

    #[test]
    fn finish_transfer_same_side_different_house_and_empty_owner() {
        let mut battle = Battle::new(
            8,
            8,
            vec![
                unit(1, 1, KIND_INFANTRY, 1, 1),
                unit(2, 1, KIND_INFANTRY, 2, 1),
            ],
            vec![false; 64],
        );
        battle.set_campaign(true);
        let mut rules = sell_rules();
        let mut meta = HashMap::new();
        let mut next_id = 10;
        let mut registered = HashSet::new();
        let mut mission = house_mission();
        mission.register_owner(1, "Soviets");
        mission.register_owner(2, "Soviets");

        // Same side, different House must still raise OwnerChanged.
        mission.push_effect_for_test(WorldEffect::Transfer {
            ids: vec![1],
            owner: "Cuba".into(),
            side: 1,
        });
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert_eq!(
            battle.campaign_events(),
            &[CampaignEvent::OwnerChanged { id: 1 }]
        );
        assert!(mission.owns(1, "Cuba"));
        assert_eq!(battle.units()[0].side, 1);

        battle.clear_campaign_events();
        // Empty owner: side may change, but no house event / register.
        mission.push_effect_for_test(WorldEffect::Transfer {
            ids: vec![2],
            owner: String::new(),
            side: 0,
        });
        assert!(!apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        ));
        assert!(battle.campaign_events().is_empty());
        assert!(mission.owns(2, "Soviets"));
        assert_eq!(battle.units()[1].side, 0);
    }

    #[test]
    fn non_campaign_finish_sale_and_transfer_stay_silent() {
        let mut battle = Battle::new(
            8,
            8,
            vec![unit(1, 0, KIND_BASE, 1, 1), unit(2, 1, KIND_INFANTRY, 2, 1)],
            vec![false; 64],
        );
        // campaign off — record_campaign_event is a no-op.
        let mut rules = sell_rules();
        let mut meta = HashMap::new();
        meta.insert(
            1,
            super::UnitMeta {
                type_id: Some("PROP".into()),
                max_hp: Some(200),
                sight: Some(2),
            },
        );
        let mut next_id = 10;
        let mut registered = HashSet::new();
        let mut mission = house_mission();
        mission.register_owner(1, "Greece");
        mission.register_owner(2, "Soviets");

        mission.push_effect_for_test(WorldEffect::Sell(vec![1]));
        mission.push_effect_for_test(WorldEffect::Transfer {
            ids: vec![2],
            owner: "Greece".into(),
            side: 0,
        });
        let _ = apply(
            &mut battle,
            Some(&mut rules),
            &mut meta,
            &mut next_id,
            &mut mission,
            &mut registered,
            &mut Support::default(),
        );
        // scenario_sell / scenario_transfer no-op off campaign → no Sold / OwnerChanged.
        assert!(battle.campaign_events().is_empty());
    }
}
