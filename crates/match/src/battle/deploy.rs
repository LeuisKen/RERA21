//! MCV deploy / undeploy for the V2 JSON battle surface.
//! Rule-driven: standard MCVs expand via `DeploysInto` into yards / war factories,
//! and any `General.BaseUnit` vehicle expands into a `ConstructionYard=yes` building.
//! Packing follows the building's `UndeploysInto` (no bidirectional pair required).
//! Relies on `Battle::morph_unit` for atomic occupancy; configures after success.

use std::collections::{HashMap, HashSet};

use super::bindings::SessionBindings;
use super::factory::{self, Factory};
use super::{Battle, Rules, Techno, UnitMeta, configure_techno};

const SIDE_PLAYER: u8 = 0;
const KIND_VEHICLE: u8 = 1;
const KIND_BUILDING: u8 = 2;
/// Skirmish AI MCV parking search when the current cell cannot expand.
const AI_DEPLOY_RADIUS: i32 = 12;

/// Standard MCVs, valid even when a map replaces `BaseUnit`. Modded bases are
/// recognised from rules in [`base_pair`], never by adding ids here.
const ALLOWED_MCVS: &[&str] = &["AMCV", "SMCV", "PCV"];

/// Construction yards (4×4) and war factories (5×3) that custom maps may target.
const ALLOWED_STRUCTURES: &[&str] = &["GACNST", "NACNST", "YACNST", "GAWEAP", "NAWEAP", "YAWEAP"];

/// Hardcoded yard ids when a techno entry is missing from rules.
/// TODO(compat): drop once every living structure always resolves a techno.
const FALLBACK_CONYARD_IDS: &[&str] = &["GACNST", "NACNST", "YACNST"];

impl super::BattleSession {
    /// A mobile resource gatherer uses its own deployment pair. The
    /// construction yard relocation option must not disable harvesting.
    pub fn miner_morph(&self, id: u32) -> Option<bool> {
        let rules = self.rules.as_ref()?;
        let from = super::techno_for(&self.unit_meta, rules, id)?;
        if !crew_master(from, rules) {
            return None;
        }
        let plan = resolve_pair(from, rules)?;
        let b = self.battle.as_ref()?;
        let u = super::unit_by_sorted_id(b.units(), id)?;
        let ready = u.hp > 0
            && u.side == b.human_side()
            && !b.is_controlled(id)
            && b.buildup(id).is_none()
            && b.winner().is_none();
        Some(ready && (!plan.deploying || self.can_deploy_mcv(id)))
    }

    /// Whether a loaded carrier stands where its riders may get out.
    pub fn can_unload_here(&self, id: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| b.unload_ground_ok(id))
    }

    /// Use the same rules and live footprint for the cursor and the order.
    pub fn can_deploy_mcv(&self, id: u32) -> bool {
        let (Some(battle), Some(rules)) = (&self.battle, &self.rules) else {
            return false;
        };
        let Some(plan) = super::techno_for(&self.unit_meta, rules, id)
            .and_then(|from| resolve_pair(from, rules))
            .filter(|p| p.deploying)
        else {
            return false;
        };
        let (w, h) = factory::techno_foundation(plan.target);
        battle.can_unfold(battle.human_side(), id, w, h)
    }

    /// Whether a living vehicle on the map is a base that can expand under the
    /// loaded rules. This is identity only: ownership and a clear site belong to
    /// [`Self::can_deploy_mcv`]. Yards and resource crews return false.
    pub fn is_mobile_base(&self, id: u32) -> bool {
        let (Some(battle), Some(rules)) = (&self.battle, &self.rules) else {
            return false;
        };
        super::unit_by_sorted_id(battle.units(), id)
            .is_some_and(|u| u.hp > 0 && u.kind == KIND_VEHICLE)
            && super::techno_for(&self.unit_meta, rules, id).is_some_and(|from| {
                !crew_master(from, rules) && resolve_pair(from, rules).is_some_and(|p| p.deploying)
            })
    }
}

/// Deploy or undeploy a living player MCV / construction yard. A pending
/// pivot keeps the vehicle intact and returns false until the morph commits.
pub(super) fn try_deploy(
    battle: &mut Battle,
    rules: &Rules,
    factory: &mut Factory,
    meta: &mut HashMap<u32, UnitMeta>,
    id: u32,
) -> Result<bool, &'static str> {
    deploy_player(battle, rules, factory, meta, id, DeployPhase::Order)
}

/// An economic mission uses the same validated type pair and final
/// footprint check as manual deployment, without changing unit ownership.
pub(super) fn morph_crew(
    battle: &mut Battle,
    rules: &Rules,
    factory: &mut Factory,
    meta: &mut HashMap<u32, UnitMeta>,
    id: u32,
) -> bool {
    let Some(unit) = super::unit_by_sorted_id(battle.units(), id).copied() else {
        return false;
    };
    let Some(from) = super::techno_for(meta, rules, id) else {
        return false;
    };
    let Some(plan) = resolve_pair(from, rules) else {
        return false;
    };
    if !crew_master(from, rules) || battle.is_controlled(id) || unit.hp <= 0 {
        return false;
    }
    if unit.side == SIDE_PLAYER {
        return try_deploy(battle, rules, factory, meta, id).is_ok();
    }
    if plan.deploying {
        deploy_ai_vehicle(battle, rules, meta, unit.side, id);
        return true;
    }
    let hp = scale_morph_hp(unit.hp, from.strength.max(1), plan.target.strength.max(1));
    if !battle.pack_ai_base(unit.side, id, hp) {
        return false;
    }
    meta.insert(
        id,
        UnitMeta {
            type_id: Some(plan.target.id.clone()),
            max_hp: Some(plan.target.strength.max(1)),
            sight: Some(plan.target.sight),
        },
    );
    let _ = configure_techno(battle, id, plan.target);
    let _ = battle.set_mobility(id, plan.target.mobility);
    true
}

enum DeployPhase {
    Order,
    Aligned,
}

fn deploy_player(
    battle: &mut Battle,
    rules: &Rules,
    factory: &mut Factory,
    meta: &mut HashMap<u32, UnitMeta>,
    id: u32,
    phase: DeployPhase,
) -> Result<bool, &'static str> {
    if battle.winner().is_some() {
        return Err("invalid_request");
    }
    let unit = super::unit_by_sorted_id(battle.units(), id)
        .copied()
        .ok_or("invalid_request")?;
    if unit.side != battle.human_side() || unit.hp <= 0 {
        return Err("invalid_request");
    }
    let type_id = meta
        .get(&id)
        .and_then(|m| m.type_id.as_deref())
        .ok_or("invalid_request")?;
    let from = rules.get(type_id).ok_or("invalid_request")?;
    let plan = resolve_pair(from, rules).ok_or("invalid_request")?;

    // Completed yards can relocate during production. Losing the final
    // eligible producer settles its queue through the normal factory gates.
    if !plan.deploying {
        if battle.buildup(id).is_some() {
            return Err("busy");
        }
        if !rules.mp.mcv_redeploys && !crew_master(from, rules) {
            return Err("invalid_request");
        }
    }

    let old_max = meta
        .get(&id)
        .and_then(|m| m.max_hp)
        .filter(|&v| v > 0)
        .unwrap_or(from.strength)
        .max(1);
    let new_max = plan.target.strength.max(1);
    let new_hp = scale_morph_hp(unit.hp, old_max, new_max);
    let (w, h) = factory::techno_foundation(plan.target);
    let (nx, ny) = if plan.deploying {
        match phase {
            DeployPhase::Order => {
                if !battle
                    .request_unfold(battle.human_side(), id, w, h, plan.target.deploy_facing)
                    .ok_or("cannot_place")?
                {
                    return Ok(false);
                }
            }
            DeployPhase::Aligned if !battle.can_unfold(battle.human_side(), id, w, h) => {
                return Err("cannot_place");
            }
            DeployPhase::Aligned => {}
        }
        let (dx, dy) = Battle::deployment_pivot(w, h);
        (unit.x.saturating_sub(dx), unit.y.saturating_sub(dy))
    } else {
        let (fw, fh) = battle
            .structure_size(id)
            .unwrap_or_else(|| factory::techno_foundation(from));
        let (dx, dy) = Battle::deployment_pivot(fw, fh);
        (unit.x.saturating_add(dx), unit.y.saturating_add(dy))
    };

    if !battle.morph_unit(id, nx, ny, plan.target.kind, new_hp, w, h) {
        return Err("cannot_place");
    }

    meta.insert(
        id,
        UnitMeta {
            type_id: Some(plan.target.id.clone()),
            max_hp: Some(new_max),
            sight: Some(plan.target.sight),
        },
    );
    let _ = configure_techno(battle, id, plan.target);
    let _ = battle.set_mobility(id, plan.target.mobility);
    if plan.deploying {
        super::construction::Placement::Unfold.begin(battle, id, rules, plan.target);
    }
    factory.refresh_morph(battle, rules, meta);
    Ok(true)
}

/// Complete pivots before other match effects, using live occupancy and
/// damage. A blocked vehicle stays mobile. No second order receipt is sent.
#[cfg(test)]
pub(super) fn finish_unfolds(
    battle: &mut Battle,
    rules: &Rules,
    factory: &mut Factory,
    meta: &mut HashMap<u32, UnitMeta>,
) {
    finish_human_unfolds(
        battle,
        rules,
        factory,
        meta,
        &mut std::collections::BTreeMap::new(),
    );
}

pub(super) fn finish_human_unfolds(
    battle: &mut Battle,
    rules: &Rules,
    factory: &mut Factory,
    meta: &mut HashMap<u32, UnitMeta>,
    humans: &mut std::collections::BTreeMap<u8, super::humans::Human>,
) {
    battle.visit_unfolds(|battle, side, id| {
        if let Some(human) = humans.get_mut(&side) {
            battle.select_human(side);
            let _ = deploy_player(
                battle,
                rules,
                &mut human.factory,
                meta,
                id,
                DeployPhase::Aligned,
            );
            battle.select_human(SIDE_PLAYER);
        } else if side == SIDE_PLAYER {
            if super::unit_by_sorted_id(battle.units(), id).is_some_and(|u| u.kind == KIND_VEHICLE)
            {
                let _ = deploy_player(battle, rules, factory, meta, id, DeployPhase::Aligned);
            }
        } else if battle.is_campaign()
            || super::techno_for(meta, rules, id).is_some_and(|t| crew_master(t, rules))
            || !side_has_construction_yard(battle, rules, meta, side)
        {
            deploy_ai_vehicle(battle, rules, meta, side, id);
        }
    });
}

/// Configured skirmish AI: expand the first idle BaseUnit with `DeploysInto` when this
/// side has no construction yard. Never touches the player [`Factory`].
///
/// On a free cell: morph via [`Battle::deploy_ai_base`], then meta / configure / mobility.
/// When blocked: issue [`Battle::ai_move_for`] toward a nearer legal parking cell (radius
/// 1..=12); later idle ticks retry. Does not teleport.
pub(super) fn deploy_idle_ai(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    side: u8,
) {
    if !b.skirmish_configured() || side == SIDE_PLAYER || !b.is_combatant(side) {
        return;
    }
    if side_has_construction_yard(b, rules, meta, side) {
        return;
    }

    if let Some(id) = find_idle_base_unit(b, rules, meta, side) {
        deploy_ai_vehicle(b, rules, meta, side, id);
    }
}

pub(super) fn deploy_ai_vehicle(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    side: u8,
    id: u32,
) {
    let Some(from) = super::techno_for(meta, rules, id) else {
        return;
    };
    let Some(target) = rules.get(&from.deploys_into) else {
        return;
    };
    if target.kind != KIND_BUILDING {
        return;
    }

    let (w, h) = factory::techno_foundation(target);
    let Some(unit) = super::unit_by_sorted_id(b.units(), id).copied() else {
        return;
    };
    if unit.hp <= 0 || unit.side != side || unit.kind != KIND_VEHICLE {
        return;
    }

    let old_max = meta
        .get(&id)
        .and_then(|m| m.max_hp)
        .filter(|&v| v > 0)
        .unwrap_or(from.strength)
        .max(1);
    let new_max = target.strength.max(1);
    let new_hp = scale_morph_hp(unit.hp, old_max, new_max);

    let (vx, vy) = (unit.x, unit.y);
    if b.can_deploy_ai_at(side, id, vx, vy, w, h) {
        if b.prepare_unfold(side, id, w, h, target.deploy_facing, false) != Some(true)
            || !b.deploy_ai_base(side, id, new_hp, w, h)
        {
            return;
        }
        meta.insert(
            id,
            UnitMeta {
                type_id: Some(target.id.clone()),
                max_hp: Some(new_max),
                sight: Some(target.sight),
            },
        );
        let _ = configure_techno(b, id, target);
        let _ = b.set_mobility(id, target.mobility);
        super::construction::Placement::Unfold.begin(b, id, rules, target);
        return;
    }

    if let Some((nx, ny)) = find_ai_deploy_parking(b, side, id, (vx, vy), (w, h)) {
        b.ai_move_for(side, &[id], nx, ny);
    }
}

/// First living idle BaseUnit on `side` with a non-empty `DeploysInto` target.
fn find_idle_base_unit(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    side: u8,
) -> Option<u32> {
    for (_, unit) in b.units_on_side(side) {
        if unit.hp <= 0 || unit.kind != KIND_VEHICLE {
            continue;
        }
        if !b.order_idle(unit.id) {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        if !is_base_unit(rules, tid) {
            continue;
        }
        let Some(from) = rules.get(tid) else {
            continue;
        };
        if from.deploys_into.is_empty() {
            continue;
        }
        return Some(unit.id);
    }
    None
}

fn side_has_construction_yard(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    side: u8,
) -> bool {
    for (_, unit) in b.units_on_side(side) {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        if is_construction_yard(rules, tid) {
            return true;
        }
    }
    false
}

fn is_construction_yard(rules: &Rules, type_id: &str) -> bool {
    if let Some(t) = rules.get(type_id) {
        return t.construction_yard;
    }
    // TODO(compat): hardcoded yard ids when techno entry is missing.
    FALLBACK_CONYARD_IDS.iter().any(|&id| eq_id(type_id, id))
}

fn is_base_unit(rules: &Rules, type_id: &str) -> bool {
    rules.base_units.iter().any(|id| eq_id(id, type_id))
}

/// First parking cell on rings 1..=12 where an AI yard would fit.
///
/// Visit order matches RadialTileFinder for a 1×1 foundation: each Chebyshev
/// ring walks max-y right-to-left, then max-x top-to-bottom (excluding the
/// corner already visited), then min-y left-to-right (excluding max-x), then
/// min-x bottom-to-top (excluding both corners). Returns the first probe that
/// passes [`Battle::can_deploy_ai_at`]; does not prefer same-ring min(y, x).
fn find_ai_deploy_parking(
    b: &Battle,
    side: u8,
    id: u32,
    (ox, oy): (i32, i32),
    (w, h): (i32, i32),
) -> Option<(i32, i32)> {
    for r in 1..=AI_DEPLOY_RADIUS {
        let Some(min_rx) = ox.checked_sub(r) else {
            continue;
        };
        let Some(max_rx) = ox.checked_add(r) else {
            continue;
        };
        let Some(min_ry) = oy.checked_sub(r) else {
            continue;
        };
        let Some(max_ry) = oy.checked_add(r) else {
            continue;
        };

        // max-y edge: rx = max_rx … min_rx
        let mut rx = max_rx;
        loop {
            if b.can_deploy_ai_at(side, id, rx, max_ry, w, h) {
                return Some((rx, max_ry));
            }
            if rx == min_rx {
                break;
            }
            rx -= 1;
        }
        // max-x edge: ry = max_ry-1 … min_ry
        let mut ry = max_ry - 1;
        loop {
            if b.can_deploy_ai_at(side, id, max_rx, ry, w, h) {
                return Some((max_rx, ry));
            }
            if ry == min_ry {
                break;
            }
            ry -= 1;
        }
        // min-y edge: rx = min_rx … max_rx-1
        rx = min_rx;
        while rx < max_rx {
            if b.can_deploy_ai_at(side, id, rx, min_ry, w, h) {
                return Some((rx, min_ry));
            }
            rx += 1;
        }
        // min-x edge: ry = min_ry+1 … max_ry-1
        ry = min_ry + 1;
        while ry < max_ry {
            if b.can_deploy_ai_at(side, id, min_rx, ry, w, h) {
                return Some((min_rx, ry));
            }
            ry += 1;
        }
    }
    None
}

struct DeployPlan<'a> {
    target: &'a Techno,
    /// `true` = vehicle → building (expand); `false` = building → vehicle (pack).
    deploying: bool,
}

fn resolve_pair<'a>(from: &'a Techno, rules: &'a Rules) -> Option<DeployPlan<'a>> {
    if crew_master(from, rules) {
        let deploying = from.kind == KIND_VEHICLE;
        let (key, kind) = if deploying {
            (&from.deploys_into, KIND_BUILDING)
        } else if from.kind == KIND_BUILDING {
            (&from.undeploys_into, KIND_VEHICLE)
        } else {
            return None;
        };
        let target = rules.get(key)?;
        let master = rules.abilities(from.index)?;
        let peer = rules.abilities(target.index)?;
        return (target.kind == kind
            && peer.slaves_number > 0
            && peer.enslaves.eq_ignore_ascii_case(&master.enslaves))
        .then_some(DeployPlan { target, deploying });
    }
    // The live form picks the link. A stray opposite key must not hide it.
    match from.kind {
        // Expand: no reverse link required.
        KIND_VEHICLE => {
            let target = rules.get(&from.deploys_into)?;
            base_pair(from, target, rules).then_some(DeployPlan {
                target,
                deploying: true,
            })
        }
        // Pack: the yard names its own vehicle, which may differ from the deployer.
        KIND_BUILDING => {
            let target = rules.get(&from.undeploys_into)?;
            base_pair(target, from, rules).then_some(DeployPlan {
                target,
                deploying: false,
            })
        }
        _ => None,
    }
}

/// Whether `mobile` and `structure` are two forms of one base. Standard ids
/// stay valid without `BaseUnit` or `ConstructionYard`. Any other pair needs
/// both: a configured base vehicle and a real construction yard.
fn base_pair(mobile: &Techno, structure: &Techno, rules: &Rules) -> bool {
    if mobile.kind != KIND_VEHICLE || structure.kind != KIND_BUILDING {
        return false;
    }
    (is_allowed_mcv(&mobile.id) && is_allowed_structure(&structure.id))
        || (structure.construction_yard
            && is_base_unit(rules, &mobile.id)
            && !rules.aircraft_type(mobile.index))
}

fn crew_master(t: &Techno, rules: &Rules) -> bool {
    rules
        .abilities(t.index)
        .is_some_and(|a| !a.enslaves.is_empty() && a.slaves_number != 0)
}

fn is_allowed_mcv(id: &str) -> bool {
    ALLOWED_MCVS.iter().any(|&v| eq_id(id, v))
}

pub(super) fn can_pack(from: &Techno, rules: &Rules) -> bool {
    (rules.mp.mcv_redeploys || crew_master(from, rules))
        && resolve_pair(from, rules).is_some_and(|p| !p.deploying)
}

fn is_allowed_structure(id: &str) -> bool {
    ALLOWED_STRUCTURES.iter().any(|&s| eq_id(id, s))
}

fn eq_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn scale_morph_hp(hp: i32, old_max: i32, new_max: i32) -> i32 {
    if hp <= 0 {
        return 0;
    }
    if old_max <= 0 || new_max <= 0 {
        return hp.max(1);
    }
    let scaled = (i64::from(hp) * i64::from(new_max)) / i64::from(old_max);
    scaled.clamp(1, i64::from(new_max)) as i32
}

/// Campaign TeamType Deploy (opcode 9) vehicle→building morph context.
///
/// Holds the outer-layer Rules / Factory / UnitMeta borrows for one mission tick.
/// Re-exported by the glue station; constructed only with real session state.
pub(crate) struct ScriptDeploy<'a> {
    rules: &'a Rules,
    factory: &'a mut Factory,
    meta: &'a mut HashMap<u32, UnitMeta>,
    bindings: &'a mut SessionBindings,
}

impl<'a> ScriptDeploy<'a> {
    /// Borrow the session state shared by scripted vehicle changes.
    pub(super) fn new(
        rules: &'a Rules,
        factory: &'a mut Factory,
        meta: &'a mut HashMap<u32, UnitMeta>,
        bindings: &'a mut SessionBindings,
    ) -> Self {
        Self {
            rules,
            factory,
            meta,
            bindings,
        }
    }

    /// Supply trucks change form in place. Preserve the live hull, movement
    /// and damage while changing its catalog entry, sight and crew profile.
    pub(crate) fn set_truck_load(
        &mut self,
        battle: &mut Battle,
        side: u8,
        members: &[u32],
        loaded: bool,
    ) {
        let (from, to) = if loaded {
            ("TRUCKA", "TRUCKB")
        } else {
            ("TRUCKB", "TRUCKA")
        };
        let Some(target) = self
            .rules
            .get(to)
            .filter(|t| t.kind == KIND_VEHICLE && !self.rules.aircraft_type(t.index))
        else {
            return;
        };
        let spec = super::techno_to_spec(target);
        for &id in members {
            let Some(meta) = self.meta.get_mut(&id) else {
                continue;
            };
            let Some(current) = meta.type_id.as_mut() else {
                continue;
            };
            if !current.eq_ignore_ascii_case(from)
                || !super::unit_by_sorted_id(battle.units(), id)
                    .is_some_and(|u| u.kind == KIND_VEHICLE && u.side == side && u.hp > 0)
                || battle.is_controlled(id)
            {
                continue;
            }
            if battle.configure_catalog_unit(id, Some(target.index), spec) {
                current.clone_from(&target.id);
                meta.max_hp = Some(spec.max_hp);
                meta.sight = Some(target.sight);
                self.bindings
                    .bind_unit(battle, Some(self.rules), self.meta, id);
            }
        }
    }

    /// Try a `DeploysInto` expand for vehicle `id` owned by `side`.
    ///
    /// - `None` — not a retry candidate (no usable pair, dead, wrong owner, controlled, gone).
    /// - `Some(false)` — waiting for a clear foundation or the end of the hull turn.
    /// - `Some(true)` — morph committed; meta / techno / mobility / buildup / factory refreshed.
    ///
    /// Expand only (packing stays on player [`try_deploy`]). Placement uses
    /// [`Battle::script_deploy_vehicle`] at the live cell origin — no teleport.
    pub(crate) fn attempt(&mut self, battle: &mut Battle, side: u8, id: u32) -> Option<bool> {
        if battle.winner().is_some() {
            return None;
        }
        let unit = super::unit_by_sorted_id(battle.units(), id).copied()?;
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_VEHICLE {
            return None;
        }
        if battle.is_controlled(id) {
            return None;
        }
        let type_id = self.meta.get(&id).and_then(|m| m.type_id.as_deref())?;
        let from = self.rules.get(type_id)?;
        let plan = resolve_pair(from, self.rules)?;
        // Script Deploy is vehicle→building only; yards pack via player try_deploy.
        if !plan.deploying {
            return None;
        }

        let old_max = self
            .meta
            .get(&id)
            .and_then(|m| m.max_hp)
            .filter(|&v| v > 0)
            .unwrap_or(from.strength)
            .max(1);
        let new_max = plan.target.strength.max(1);
        let new_hp = scale_morph_hp(unit.hp, old_max, new_max);
        let (w, h) = factory::techno_foundation(plan.target);

        // Eligibility already proven; a false return is a retryable placement refuse.
        if battle.prepare_unfold(side, id, w, h, plan.target.deploy_facing, true) != Some(true)
            || !battle.script_deploy_vehicle(side, id, new_hp, w, h)
        {
            return Some(false);
        }

        self.meta.insert(
            id,
            UnitMeta {
                type_id: Some(plan.target.id.clone()),
                max_hp: Some(new_max),
                sight: Some(plan.target.sight),
            },
        );
        let _ = configure_techno(battle, id, plan.target);
        let _ = battle.set_mobility(id, plan.target.mobility);
        super::construction::Placement::Unfold.begin(battle, id, self.rules, plan.target);
        self.factory.refresh(battle, self.rules, self.meta);
        Some(true)
    }
}

/// DeploySelected plan action frozen from shared pre-exec state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeploySelectedAction {
    /// Brace / deployerTrait-style toggle (prefer undeployed; else pack all).
    Toggle,
    /// MCV↔yard morph via [`try_deploy`].
    Morph,
    /// Loaded transport / shelter evacuate (soft: Gunner IFVs keep the last rider).
    Unload,
}

/// True when a living player unit has a resolvable MCV expand / yard pack pair.
/// Uses an already-resolved roster unit (no second id lookup).
pub(super) fn can_morph_unit(
    battle: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    unit: &rera21_sim::battle::Unit,
) -> bool {
    if battle.winner().is_some() {
        return false;
    }
    if unit.side != battle.human_side() || unit.hp <= 0 {
        return false;
    }
    let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
        return false;
    };
    let Some(from) = rules.get(type_id) else {
        return false;
    };
    resolve_pair(from, rules)
        .is_some_and(|plan| plan.deploying || rules.mp.mcv_redeploys || crew_master(from, rules))
}

/// Split classified DeploySelected rows: passthrough first, then filtered toggles.
/// Relative order within each class follows the input (stable selection order).
/// One scan records whether any toggle is undeployed, then appends kept toggles
/// in place — no parallel id tables / HashSet filter.
pub(super) fn order_deploy_selected(
    classified: &[(u32, DeploySelectedAction)],
    toggle_undeployed: impl Fn(u32) -> bool,
) -> Vec<(u32, DeploySelectedAction)> {
    let mut out = Vec::with_capacity(classified.len());
    let mut any_undeployed_toggle = false;
    for &(id, action) in classified {
        match action {
            DeploySelectedAction::Toggle => {
                if toggle_undeployed(id) {
                    any_undeployed_toggle = true;
                }
            }
            DeploySelectedAction::Morph | DeploySelectedAction::Unload => {
                out.push((id, action));
            }
        }
    }
    for &(id, action) in classified {
        if action != DeploySelectedAction::Toggle {
            continue;
        }
        if !any_undeployed_toggle || toggle_undeployed(id) {
            out.push((id, action));
        }
    }
    out
}

/// Deduplicate ids while preserving first-seen selection order.
pub(super) fn dedupe_stable(ids: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(ids.len());
    let mut seen = HashSet::with_capacity(ids.len());
    for &id in ids {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

#[cfg(test)]
mod tests;
