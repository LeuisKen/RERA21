//! MCV deploy / undeploy for the V2 JSON battle surface.
//! Rule-driven: known MCVs expand via `DeploysInto` into yards / war factories;
//! packing follows the building's `UndeploysInto` (no bidirectional pair required).
//! Relies on `Battle::morph_unit` for atomic occupancy; configures after success.

use std::collections::{HashMap, HashSet};

use super::factory::{self, Factory};
use super::{Battle, Rules, Techno, UnitMeta, configure_techno};

const SIDE_PLAYER: u8 = 0;
const KIND_VEHICLE: u8 = 1;
const KIND_BUILDING: u8 = 2;
/// Skirmish AI MCV parking search when the current cell cannot expand.
const AI_DEPLOY_RADIUS: i32 = 12;

/// Known mobile construction vehicles that may expand via `DeploysInto`.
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
            && u.side == SIDE_PLAYER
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
        battle.can_unfold(SIDE_PLAYER, id, w, h)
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
    if unit.side != SIDE_PLAYER || unit.hp <= 0 {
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
                    .request_unfold(SIDE_PLAYER, id, w, h, plan.target.deploy_facing)
                    .ok_or("cannot_place")?
                {
                    return Ok(false);
                }
            }
            DeployPhase::Aligned if !battle.can_unfold(SIDE_PLAYER, id, w, h) => {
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
pub(super) fn finish_unfolds(
    battle: &mut Battle,
    rules: &Rules,
    factory: &mut Factory,
    meta: &mut HashMap<u32, UnitMeta>,
) {
    battle.visit_unfolds(|battle, side, id| {
        if side == SIDE_PLAYER {
            if super::unit_by_sorted_id(battle.units(), id).is_some_and(|u| u.kind == KIND_VEHICLE)
            {
                let _ = deploy_player(battle, rules, factory, meta, id, DeployPhase::Aligned);
            }
        } else if super::techno_for(meta, rules, id).is_some_and(|t| crew_master(t, rules))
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
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_VEHICLE {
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
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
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
    // Expand: known MCV → `DeploysInto` target (no reverse-link required).
    if !from.deploys_into.is_empty() {
        if !is_allowed_mcv(&from.id) || from.kind != KIND_VEHICLE {
            return None;
        }
        let target = rules.get(&from.deploys_into)?;
        if target.kind != KIND_BUILDING || !is_allowed_structure(&target.id) {
            return None;
        }
        return Some(DeployPlan {
            target,
            deploying: true,
        });
    }
    // Pack: structure → its `UndeploysInto` (empty forbidden; may differ from deployer).
    if !from.undeploys_into.is_empty() {
        if !is_allowed_structure(&from.id) || from.kind != KIND_BUILDING {
            return None;
        }
        let target = rules.get(&from.undeploys_into)?;
        if target.kind != KIND_VEHICLE || !is_allowed_mcv(&target.id) {
            return None;
        }
        return Some(DeployPlan {
            target,
            deploying: false,
        });
    }
    None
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
}

impl<'a> ScriptDeploy<'a> {
    /// Borrow the live rules, player factory, and unit meta for script Deploy attempts.
    pub(super) fn new(
        rules: &'a Rules,
        factory: &'a mut Factory,
        meta: &'a mut HashMap<u32, UnitMeta>,
    ) -> Self {
        Self {
            rules,
            factory,
            meta,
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

/// Soft or force evacuate a living player transport / shelter.
///
/// - Soft (`force=false`): DeploySelected / player unload / EvacuateTransportTask
///   with `soft=true`. Gunner IFVs keep the last rider when the hold started with
///   more than one (`Battle::unload`).
/// - Force (`force=true`): script clear / sell-style full empty (`Battle::unload_all`),
///   including the last Gunner rider so empty-hold weapon mode can restore.
///
/// Shelters always use [`Battle::evacuate`]. Returns `Err` without mutating on
/// ownership / empty gates.
pub(super) fn unload_transport(
    battle: &mut Battle,
    id: u32,
    force: bool,
) -> Result<(), &'static str> {
    if battle.winner().is_some() {
        return Err("invalid_request");
    }
    let unit = super::unit_by_sorted_id(battle.units(), id)
        .copied()
        .ok_or("invalid_transport")?;
    if unit.side != SIDE_PLAYER || unit.hp <= 0 {
        return Err("invalid_transport");
    }
    let ok = if battle.is_shelter(id) {
        battle.evacuate(id)
    } else if force {
        battle.unload_all(id)
    } else {
        battle.unload(id)
    };
    if !ok {
        return Err("invalid_transport");
    }
    Ok(())
}

/// Player DeploySelected / UI unload — soft Gunner hold.
pub(super) fn unload_transport_soft(battle: &mut Battle, id: u32) -> Result<(), &'static str> {
    unload_transport(battle, id, false)
}

/// Script / sell / empty-weapon restore — force-clear the hold.
pub(super) fn unload_transport_force(battle: &mut Battle, id: u32) -> Result<(), &'static str> {
    unload_transport(battle, id, true)
}

/// Whether DeploySelected should classify `id` as a loaded transport unload.
/// True when the unit is a living player carrier / shelter with limbo cargo.
pub(super) fn can_unload_transport(battle: &Battle, id: u32) -> bool {
    if battle.winner().is_some() {
        return false;
    }
    let Some(unit) = super::unit_by_sorted_id(battle.units(), id) else {
        return false;
    };
    if unit.side != SIDE_PLAYER || unit.hp <= 0 {
        return false;
    }
    battle.cargo_count(id) > 0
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
    if unit.side != SIDE_PLAYER || unit.hp <= 0 {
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
mod tests {
    use super::*;
    use crate::battle::{BattleResponse, BattleSession};
    use crate::rules::Sections;
    use rera21_sim::battle::Unit;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn handle(session: &mut BattleSession, value: &serde_json::Value) -> BattleResponse {
        session.handle(&serde_json::to_vec(value).unwrap())
    }

    fn deploy_rules() -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "VehicleTypes".into(),
            vec![
                ("0".into(), "AMCV".into()),
                ("1".into(), "SMCV".into()),
                ("2".into(), "PCV".into()),
                ("3".into(), "HTK".into()),
            ],
        );
        sections.insert(
            "BuildingTypes".into(),
            vec![
                ("0".into(), "GACNST".into()),
                ("1".into(), "NACNST".into()),
                ("2".into(), "YACNST".into()),
            ],
        );
        // Paired MCV↔yard entries keep DeploysInto / UndeploysInto mutual.
        // Owner/Cost/TechLevel mirror factory fixtures so build gates stay usable.
        sections.insert(
            "AMCV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "light".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("TechLevel".into(), "-1".into()),
                ("DeploysInto".into(), "GACNST".into()),
            ],
        );
        sections.insert(
            "GACNST".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Power".into(), "0".into()),
                ("Sight".into(), "8".into()),
                ("Armor".into(), "concrete".into()),
                ("Factory".into(), "BuildingType".into()),
                ("ConstructionYard".into(), "yes".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("TechLevel".into(), "-1".into()),
                ("UndeploysInto".into(), "AMCV".into()),
            ],
        );
        sections.insert(
            "SMCV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "light".into()),
                (
                    "Owner".into(),
                    "Russians,Confederation,Africans,Arabs,Latin".into(),
                ),
                ("TechLevel".into(), "-1".into()),
                ("DeploysInto".into(), "NACNST".into()),
            ],
        );
        sections.insert(
            "NACNST".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Power".into(), "0".into()),
                ("Sight".into(), "8".into()),
                ("Armor".into(), "concrete".into()),
                ("Factory".into(), "BuildingType".into()),
                ("ConstructionYard".into(), "yes".into()),
                (
                    "Owner".into(),
                    "Russians,Confederation,Africans,Arabs,Latin".into(),
                ),
                ("TechLevel".into(), "-1".into()),
                ("UndeploysInto".into(), "SMCV".into()),
            ],
        );
        sections.insert(
            "PCV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "light".into()),
                ("Owner".into(), "YuriCountry,Yuri".into()),
                ("TechLevel".into(), "-1".into()),
                ("DeploysInto".into(), "YACNST".into()),
            ],
        );
        sections.insert(
            "YACNST".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Power".into(), "0".into()),
                ("Sight".into(), "8".into()),
                ("Armor".into(), "concrete".into()),
                ("Factory".into(), "BuildingType".into()),
                ("ConstructionYard".into(), "yes".into()),
                ("Owner".into(), "YuriCountry,Yuri".into()),
                ("TechLevel".into(), "-1".into()),
                ("UndeploysInto".into(), "PCV".into()),
            ],
        );
        sections.insert(
            "HTK".into(),
            vec![
                ("Strength".into(), "300".into()),
                ("Speed".into(), "6".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "heavy".into()),
            ],
        );
        sections
    }

    fn start_with_mcv(baseline_hp: i32) -> serde_json::Value {
        // MCV at (3,3) → yard origin (2,2) covering 4×4 inside a 10×10 open map.
        // `baseline_hp` is kind-1 DTO scale (240 = full Strength).
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "rules": deploy_rules(),
            "types": { "1": "AMCV", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 3, "y": 3, "hp": baseline_hp},
                {"id": 2, "side": 1, "kind": 1, "x": 9, "y": 9, "hp": 240}
            ]
        })
    }

    fn start_with_yard(baseline_hp: i32) -> serde_json::Value {
        // Yard top-left (2,2) for 4×4; `baseline_hp` is kind-2 DTO scale (800 = full).
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "rules": deploy_rules(),
            "types": { "1": "GACNST", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": baseline_hp},
                {"id": 2, "side": 1, "kind": 1, "x": 9, "y": 9, "hp": 240}
            ]
        })
    }

    #[test]
    fn scale_morph_hp_preserves_ratio() {
        assert_eq!(scale_morph_hp(500, 1000, 1000), 500);
        assert_eq!(scale_morph_hp(500, 1000, 2000), 1000);
        assert_eq!(scale_morph_hp(1, 1000, 1000), 1);
        assert_eq!(scale_morph_hp(1000, 1000, 1000), 1000);
    }

    #[test]
    fn select_toggle_prefers_undeployed_else_packs_all() {
        use DeploySelectedAction::Toggle;
        let mixed = [(1u32, Toggle), (2, Toggle), (3, Toggle)];
        assert_eq!(
            order_deploy_selected(&mixed, |id| id == 2 || id == 3),
            vec![(2, Toggle), (3, Toggle)],
            "mixed: only undeployed toggles"
        );
        assert_eq!(
            order_deploy_selected(&mixed, |_| false),
            vec![(1, Toggle), (2, Toggle), (3, Toggle)],
            "all expanded: pack entire toggle set"
        );
        assert_eq!(dedupe_stable(&[3, 1, 3, 2, 1]), vec![3, 1, 2]);
    }

    #[test]
    fn order_deploy_selected_passthrough_then_filtered_toggles() {
        use DeploySelectedAction::{Morph, Toggle, Unload};
        let classified = [
            (1, Toggle),
            (2, Morph),
            (3, Toggle),
            (4, Unload),
            (5, Toggle),
        ];
        // 1 deployed, 3+5 undeployed → passthrough 2,4 then toggles 3,5.
        let plan = order_deploy_selected(&classified, |id| id == 3 || id == 5);
        assert_eq!(
            plan,
            vec![(2, Morph), (4, Unload), (3, Toggle), (5, Toggle)]
        );
        // All toggles deployed → keep every toggle after passthrough.
        let all_braced = order_deploy_selected(&classified, |_| false);
        assert_eq!(
            all_braced,
            vec![
                (2, Morph),
                (4, Unload),
                (1, Toggle),
                (3, Toggle),
                (5, Toggle)
            ]
        );
    }

    fn mobile_yard(facing: u8) -> BattleSession {
        let mut start = start_with_mcv(240);
        start["rules"]["AMCV"]
            .as_array_mut()
            .unwrap()
            .push(json!(["ROT", "5"]));
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        session.seed_turrets(&HashMap::from([(1, facing)]));
        assert!(session.can_deploy_mcv(1));
        assert!(!session.can_deploy_mcv(2));
        session
    }

    #[test]
    fn deployed_unit_uses_the_destination_loss_profile() {
        let mut start = start_with_mcv(240);
        start["units"][0]["side"] = json!(1);
        start["units"][1] = json!({"id":2,"side":0,"kind":1,"x":7,"y":3,"hp":240});
        start["rules"]["HTK"]
            .as_array_mut()
            .unwrap()
            .push(json!(["Primary", "Cannon"]));
        start["rules"]["Cannon"] = json!([
            ["Damage", "2000"],
            ["Range", "8"],
            ["ROF", "80"],
            ["Projectile", "Shell"],
            ["Warhead", "Payload"]
        ]);
        start["rules"]["Shell"] = json!([["Arcing", "no"]]);
        start["rules"]["Payload"] = json!([[
            "Verses",
            "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"
        ]]);
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        session.configure_combat_losses(|id, _| {
            let mut profile = rera21_sim::combat::debris::Profile::default();
            if id == "GACNST" {
                profile.explosions = 1;
                profile.explosions_ticks = vec![1];
                profile.min = 1;
                profile.max = 2;
                profile.pieces.push(rera21_sim::combat::debris::Launch::shp(
                    15000, 3500, 900, None,
                ));
            }
            profile
        });
        let battle = session.battle.as_mut().unwrap();
        assert!(battle.set_skirmish_teams(&[(0, 0), (1, 1)]));
        deploy_ai_vehicle(
            battle,
            session.rules.as_ref().unwrap(),
            &mut session.unit_meta,
            1,
            1,
        );
        assert_eq!(battle.structure_size(1), Some((4, 4)));
        handle(&mut session, &json!({"op":"attack","ids":[2],"target":1}));
        handle(&mut session, &json!({"op":"step","ticks":8}));
        let (_, kind, loss) = session
            .drain_combat_effects()
            .find(|(e, _, _)| {
                e.target == 1 && e.kind == rera21_sim::battle::CombatVisualKind::BuildingDeath
            })
            .expect("yard destruction");
        assert_eq!(kind.as_deref(), Some("GACNST"));
        let loss = loss.unwrap();
        assert_eq!(loss.bursts.len(), 16);
        assert_eq!(loss.pieces.len(), 1);
    }

    #[test]
    fn unfold_reads_the_destination_structure_octant_for_immediate_and_delayed_orders() {
        for (initial, delay) in [(32, 0), (0, 6), (160, 25)] {
            let mut start = start_with_mcv(240);
            let rules = &mut start["rules"];
            rules["AMCV"]
                .as_array_mut()
                .unwrap()
                .extend([json!(["ROT", "5"]), json!(["DeployFacing", "5"])]);
            rules["GACNST"]
                .as_array_mut()
                .unwrap()
                .push(json!(["DeployFacing", "1"]));
            let mut session = BattleSession::new();
            assert!(matches!(
                handle(&mut session, &start),
                BattleResponse::State { .. }
            ));
            session.seed_turrets(&HashMap::from([(1, initial)]));
            assert_eq!(session.apply_deploy_unit(1), Ok(delay == 0));
            for _ in 0..delay {
                assert!(session.battle.as_ref().unwrap().structure_size(1).is_none());
                session.step(1, &[]);
            }
            assert_eq!(
                session.battle.as_ref().unwrap().structure_size(1),
                Some((4, 4))
            );
        }
    }

    #[test]
    fn mcv_unfold_eight_facings_pay_only_the_hull_pivot() {
        for (facing, ticks) in [
            (0, 25),
            (32, 19),
            (64, 12),
            (96, 6),
            (128, 0),
            (160, 6),
            (192, 12),
            (224, 19),
        ] {
            let mut session = mobile_yard(facing);
            let request = json!({"op": "deploySelected", "ids": [1]});
            assert!(matches!(
                handle(&mut session, &request),
                BattleResponse::State { .. }
            ));
            for tick in 0..ticks {
                let battle = session.battle.as_ref().unwrap();
                assert_eq!(
                    battle.units()[0].kind,
                    KIND_VEHICLE,
                    "facing {facing} tick {tick}"
                );
                assert_eq!(battle.structure_size(1), None);
                assert!(battle.buildup(1).is_none());
                assert!(!battle.order_idle(1));
                if tick == 2 {
                    let yaw = session.body_yaw32(1);
                    assert_eq!(session.apply_deploy_unit(1), Ok(false));
                    assert_eq!(session.body_yaw32(1), yaw);
                }
                session.step(1, &[]);
            }
            let battle = session.battle.as_ref().unwrap();
            let yard = battle.units()[0];
            assert_eq!(
                (yard.kind, yard.x, yard.y),
                (KIND_BUILDING, 2, 2),
                "facing {facing}"
            );
            assert_eq!(battle.structure_size(1), Some((4, 4)));
            assert!(!session.can_deploy_mcv(1));
        }
    }

    fn visiting_yards(order: &[u32], a: u8, b: u8) -> BattleSession {
        let mut start = start_with_mcv(240);
        start["rules"]["AMCV"]
            .as_array_mut()
            .unwrap()
            .push(json!(["ROT", "5"]));
        start["types"]["3"] = json!("AMCV");
        start["units"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": 3, "side": 0, "kind": 1, "x": 7, "y": 3, "hp": 240}));
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        let placements: Vec<_> = order.iter().map(|&id| (id, 0)).collect();
        session
            .battle
            .as_mut()
            .unwrap()
            .start_object_visits(&placements);
        session.seed_turrets(&HashMap::from([(1, a), (3, b)]));
        let request = json!({"op": "deploySelected", "ids": [1, 3, 1]});
        assert!(matches!(
            handle(&mut session, &request),
            BattleResponse::State { .. }
        ));
        assert_eq!(yard_pair(&session), [false, false]);
        session
    }

    fn yard_pair(s: &BattleSession) -> [bool; 2] {
        let b = s.battle.as_ref().unwrap();
        [1, 3].map(|id| b.structure_size(id) == Some((4, 4)))
    }

    #[test]
    fn mcv_unfold_visits_use_placement_order_and_include_unselected_objects() {
        for (order, first) in [
            ([3, 1, 2], [false, true]),
            ([1, 3, 2], [true, false]),
            ([3, 2, 1], [true, true]),
        ] {
            let mut session = visiting_yards(&order, 128, 128);
            session.step(1, &[]);
            assert_eq!(yard_pair(&session), first);
            session.step(1, &[]);
            assert_eq!(yard_pair(&session), [true, true]);
        }
    }

    #[test]
    fn mcv_unfold_first_visit_starts_the_pivot_and_final_visit_commits_it() {
        for (a, b, first) in [(128, 160, true), (96, 160, false)] {
            let mut session = visiting_yards(&[1, 3, 2], a, b);
            session.step(1, &[]);
            assert_eq!(yard_pair(&session), [first, false]);
            session.step(6, &[]);
            assert_eq!(yard_pair(&session), [true, false]);
            session.step(1, &[]);
            assert_eq!(yard_pair(&session), [true, true]);
        }
    }

    #[test]
    fn mcv_unfold_rejected_footprint_does_not_remove_a_visit() {
        let mut session = visiting_yards(&[1, 3, 2], 128, 128);
        let blocker = Unit {
            id: 4,
            side: 0,
            kind: 0,
            x: 4,
            y: 3,
            hp: 100,
        };
        let battle = session.battle.as_mut().unwrap();
        assert!(battle.reinforce_exact(blocker, rera21_sim::battle::MOBILITY_LAND));
        session.step(1, &[]);
        assert_eq!(yard_pair(&session), [false, true]);
        assert!(session.battle.as_ref().unwrap().order_idle(1));
    }

    #[test]
    fn mcv_unfold_stop_and_move_replace_the_live_order() {
        for move_away in [false, true] {
            let mut session = mobile_yard(0);
            assert_eq!(session.apply_deploy_unit(1), Ok(false));
            session.step(3, &[]);
            let yaw = session.body_yaw32(1).unwrap();
            assert!(yaw > 0 && yaw < 180 * 32);
            let battle = session.battle.as_mut().unwrap();
            if move_away {
                battle.move_to(&[1], 8, 3);
            } else {
                battle.stop(&[1]);
            }
            for _ in 0..5 {
                session.step(8, &[]);
            }
            let unit = session.battle.as_ref().unwrap().units()[0];
            assert_eq!(unit.kind, KIND_VEHICLE);
            if move_away {
                assert!(unit.x > 3);
            } else {
                assert_eq!(session.body_yaw32(1), Some(yaw));
            }
        }
    }

    #[test]
    fn mcv_unfold_checks_the_foundation_before_and_after_the_turn() {
        for obstruct_first in [false, true] {
            let mut session = mobile_yard(0);
            if !obstruct_first {
                assert_eq!(session.apply_deploy_unit(1), Ok(false));
                session.step(3, &[]);
            }
            let blocker = Unit {
                id: 3,
                side: 0,
                kind: 0,
                x: 4,
                y: 3,
                hp: 100,
            };
            let battle = session.battle.as_mut().unwrap();
            assert!(battle.reinforce_exact(blocker, rera21_sim::battle::MOBILITY_LAND));
            assert!(!session.can_deploy_mcv(1));
            if obstruct_first {
                assert_eq!(session.apply_deploy_unit(1), Err("cannot_place"));
            }
            for _ in 0..4 {
                session.step(8, &[]);
            }
            let battle = session.battle.as_ref().unwrap();
            assert_eq!(battle.units()[0].kind, KIND_VEHICLE);
            assert!(battle.order_idle(1));
            assert_eq!(
                session.body_yaw32(1),
                Some(if obstruct_first { 0 } else { 180 * 32 })
            );
        }
    }

    #[test]
    fn deployable_crew_pair_is_independent_of_yard_relocation() {
        let mut s = deploy_rules();
        s.get_mut("VehicleTypes")
            .unwrap()
            .push(("4".into(), "MOBILE".into()));
        s.get_mut("BuildingTypes")
            .unwrap()
            .push(("3".into(), "DEPOT".into()));
        for (name, key, partner) in [
            ("MOBILE", "DeploysInto", "DEPOT"),
            ("DEPOT", "UndeploysInto", "MOBILE"),
        ] {
            s.insert(
                name.into(),
                vec![
                    ("Strength".into(), "800".into()),
                    ("Enslaves".into(), "DIGGER".into()),
                    ("SlavesNumber".into(), "5".into()),
                    ("SlaveReloadRate".into(), "25".into()),
                    (key.into(), partner.into()),
                ],
            );
        }
        let mut rules = Rules::new(&s);
        rules.mp.mcv_redeploys = false;
        let vehicle = rules.get("MOBILE").unwrap();
        assert_eq!(
            rules.abilities(vehicle.index).unwrap().slave_reload_rate,
            25
        );
        assert!(resolve_pair(vehicle, &rules).unwrap().deploying);
        assert!(can_pack(rules.get("DEPOT").unwrap(), &rules));
        assert!(!can_pack(rules.get("GACNST").unwrap(), &rules));
    }

    #[test]
    fn deploy_amcv_succeeds_and_round_trips() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &start_with_mcv(240));
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        let mcv = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(mcv.type_id.as_deref(), Some("AMCV"));
        assert_eq!((mcv.x, mcv.y), (3, 3));
        assert_eq!(mcv.hp, 1000);

        let deployed = handle(&mut session, &json!({"op": "deploy", "id": 1}));
        let BattleResponse::State { units, .. } = deployed else {
            panic!("expected state, got {deployed:?}");
        };
        let yard = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(yard.type_id.as_deref(), Some("GACNST"));
        assert_eq!(yard.kind, 2);
        assert_eq!((yard.x, yard.y), (2, 2));
        assert_eq!(yard.side, 0);
        assert_eq!(yard.hp, 1000);
        assert_eq!(yard.max_hp, Some(1000));
        assert_eq!(yard.sight, Some(8));

        let packed = handle(&mut session, &json!({"op": "deploy", "id": 1}));
        let BattleResponse::State { units, .. } = packed else {
            panic!("expected state, got {packed:?}");
        };
        let mcv = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(mcv.type_id.as_deref(), Some("AMCV"));
        assert_eq!(mcv.kind, 1);
        assert_eq!((mcv.x, mcv.y), (3, 3));
        assert_eq!(mcv.hp, 1000);
    }

    #[test]
    fn deploy_preserves_hp_ratio() {
        let mut session = BattleSession::new();
        // Baseline kind-1 hp 240 → Strength 1000; half baseline 120 → 500.
        handle(&mut session, &start_with_mcv(120));
        let before = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { units, .. } = before else {
            panic!("expected state");
        };
        let hp_before = units.iter().find(|u| u.id == 1).unwrap().hp;
        assert_eq!(hp_before, 500);

        let deployed = handle(&mut session, &json!({"op": "deploy", "id": 1}));
        let BattleResponse::State { units, .. } = deployed else {
            panic!("expected state, got {deployed:?}");
        };
        let yard = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(yard.hp, 500);
        assert_eq!(yard.max_hp, Some(1000));
    }

    #[test]
    fn deploy_rejects_bad_id_without_mutating() {
        let mut session = BattleSession::new();
        handle(&mut session, &start_with_mcv(240));
        let before = handle(&mut session, &json!({"op": "state"}));
        assert_eq!(
            handle(&mut session, &json!({"op": "deploy", "id": 99})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "deploy", "id": 2})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    #[test]
    fn deploy_fails_when_footprint_blocked() {
        let mut session = BattleSession::new();
        // Block one cell of the would-be 4×4 at (2,2)-(5,5); index = y * width + x.
        let mut body = start_with_mcv(240);
        body["blocked"] = json!([2 * 10 + 4]); // (4,2)
        handle(&mut session, &body);
        let before = handle(&mut session, &json!({"op": "state"}));
        assert_eq!(
            handle(&mut session, &json!({"op": "deploy", "id": 1})),
            BattleResponse::error("cannot_place")
        );
        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    #[test]
    fn relocating_final_yard_settles_the_orphaned_queue() {
        let mut session = BattleSession::new();
        let mut body = start_with_yard(800);
        let mut rules = deploy_rules();
        rules
            .get_mut("BuildingTypes")
            .unwrap()
            .push(("3".into(), "GAPOWR".into()));
        // Allied power card aligned with factory / Node deploy fixtures.
        rules.insert(
            "GAPOWR".into(),
            vec![
                ("Strength".into(), "750".into()),
                ("Cost".into(), "800".into()),
                ("Power".into(), "200".into()),
                ("Sight".into(), "4".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("Prerequisite".into(), "GACNST".into()),
                ("TechLevel".into(), "1".into()),
                ("BuildCat".into(), "Power".into()),
            ],
        );
        body["rules"] = json!(rules);
        handle(&mut session, &body);
        let built = handle(&mut session, &json!({"op": "build", "typeId": "GAPOWR"}));
        assert!(
            matches!(built, BattleResponse::State { .. }),
            "build should start: {built:?}"
        );
        let before = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { current, units, .. } = &before else {
            panic!("expected state");
        };
        assert!(current.is_some());
        assert_eq!(
            units.iter().find(|u| u.id == 1).unwrap().type_id.as_deref(),
            Some("GACNST")
        );
        let accepted = handle(&mut session, &json!({"op":"move","ids":[1],"x":7,"y":6}));
        assert!(matches!(accepted, BattleResponse::State { .. }));
        let result = session.step(2, &[]);
        let BattleResponse::State {
            units,
            current,
            credits,
            ..
        } = result
        else {
            panic!("expected state");
        };
        assert_eq!(units[0].type_id.as_deref(), Some("AMCV"));
        assert!(current.is_none());
        assert_eq!(credits, 10000);
    }

    #[test]
    fn relocation_choice_controls_pointer_move_and_explicit_pack() {
        let mut session = BattleSession::new();
        let mut body = start_with_yard(800);
        body["mcvRedeploys"] = json!(false);
        handle(&mut session, &body);
        assert_eq!(session.building_ground(1), None);
        let before = session.saved_state();
        for request in [
            json!({"op":"move","ids":[1],"x":7,"y":6}),
            json!({"op":"deploy","id":1}),
        ] {
            assert!(matches!(
                handle(&mut session, &request),
                BattleResponse::Error { .. }
            ));
            assert_eq!(session.saved_state(), before);
        }
        body["rules"]["MultiplayerDialogSettings"] = json!([["MCVRedeploys", "no"]]);
        body["mcvRedeploys"] = json!(true);
        body["rules"]["General"] = json!([["BuildupTime", "0.02"]]);
        handle(&mut session, &body);
        assert_eq!(
            session.building_ground(1),
            Some(crate::battle::BuildingGround::Relocate)
        );
        assert!(matches!(
            handle(&mut session, &json!({"op":"move","ids":[1],"x":7,"y":6})),
            BattleResponse::State { .. }
        ));
        session.step(1, &[]);
        let first = session.buildup_animation(1).unwrap();
        session.step(5, &[]);
        assert!(session.buildup_animation(1).unwrap().0 < first.0);
        assert!(session.building_ground(1).is_none());
        assert!(session.advance_saved(240, &[]));
        let result = session.saved_state();
        let BattleResponse::State { units, .. } = result else {
            panic!("expected state");
        };
        assert_eq!(units[0].type_id.as_deref(), Some("AMCV"));
        assert_eq!((units[0].x, units[0].y), (7, 6));
    }

    #[test]
    fn a_second_yard_can_take_over_delivery_and_yield_it_on_departure() {
        let mut session = BattleSession::new();
        let mut body = start_with_yard(800);
        body["width"] = json!(24);
        body["types"]["3"] = json!("GACNST");
        body["units"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":3,"side":0,"kind":2,"x":13,"y":2,"hp":800}));
        handle(&mut session, &body);
        assert_eq!(session.primary_action(3), Some(true));
        assert_eq!(session.primary_action(2), None);
        assert!(matches!(
            handle(&mut session, &json!({"op":"setPrimary","id":2})),
            BattleResponse::Error { .. }
        ));
        assert!(matches!(
            handle(&mut session, &json!({"op":"setPrimary","id":3})),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.pick_delivery_factory(0), Some(3));
        assert_eq!(session.primary_action(3), Some(false));
        assert_eq!(session.primary_action(1), Some(true));
        handle(&mut session, &json!({"op":"move","ids":[3],"x":18,"y":5}));
        session.step(2, &[]);
        assert_eq!(session.pick_delivery_factory(0), Some(1));
        assert_eq!(session.primary_action(3), None);
    }

    #[test]
    fn non_pair_type_rejects_deploy() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "rules": deploy_rules(),
            "types": { "1": "HTK", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 3, "y": 3, "hp": 240},
                {"id": 2, "side": 1, "kind": 1, "x": 9, "y": 9, "hp": 240}
            ]
        });
        handle(&mut session, &body);
        let before = handle(&mut session, &json!({"op": "state"}));
        assert_eq!(
            handle(&mut session, &json!({"op": "deploy", "id": 1})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    /// Custom map: AMCV expands into GAWEAP without a reverse `UndeploysInto` match.
    fn one_way_weap_rules() -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "VehicleTypes".into(),
            vec![
                ("0".into(), "AMCV".into()),
                ("1".into(), "SMCV".into()),
                ("2".into(), "HTK".into()),
            ],
        );
        sections.insert("BuildingTypes".into(), vec![("0".into(), "GAWEAP".into())]);
        sections.insert(
            "AMCV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "light".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("TechLevel".into(), "-1".into()),
                ("DeploysInto".into(), "GAWEAP".into()),
            ],
        );
        // Pack target differs from deployer — one-way expand must still succeed.
        sections.insert(
            "GAWEAP".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "2000".into()),
                ("Power".into(), "-30".into()),
                ("Sight".into(), "4".into()),
                ("Armor".into(), "concrete".into()),
                ("Factory".into(), "UnitType".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("TechLevel".into(), "2".into()),
                ("UndeploysInto".into(), "SMCV".into()),
            ],
        );
        sections.insert(
            "SMCV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "light".into()),
                (
                    "Owner".into(),
                    "Russians,Confederation,Africans,Arabs,Latin".into(),
                ),
                ("TechLevel".into(), "-1".into()),
            ],
        );
        sections.insert(
            "HTK".into(),
            vec![
                ("Strength".into(), "300".into()),
                ("Speed".into(), "6".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "heavy".into()),
            ],
        );
        sections
    }

    /// PCV may expand into NACNST; packing follows NACNST → SMCV.
    fn asymmetric_pcv_nacnst_rules() -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "VehicleTypes".into(),
            vec![
                ("0".into(), "PCV".into()),
                ("1".into(), "SMCV".into()),
                ("2".into(), "HTK".into()),
            ],
        );
        sections.insert("BuildingTypes".into(), vec![("0".into(), "NACNST".into())]);
        sections.insert(
            "PCV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "light".into()),
                ("Owner".into(), "YuriCountry,Yuri".into()),
                ("TechLevel".into(), "-1".into()),
                ("DeploysInto".into(), "NACNST".into()),
            ],
        );
        sections.insert(
            "NACNST".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Power".into(), "0".into()),
                ("Sight".into(), "8".into()),
                ("Armor".into(), "concrete".into()),
                ("Factory".into(), "BuildingType".into()),
                ("ConstructionYard".into(), "yes".into()),
                (
                    "Owner".into(),
                    "Russians,Confederation,Africans,Arabs,Latin".into(),
                ),
                ("TechLevel".into(), "-1".into()),
                ("UndeploysInto".into(), "SMCV".into()),
            ],
        );
        sections.insert(
            "SMCV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "light".into()),
                (
                    "Owner".into(),
                    "Russians,Confederation,Africans,Arabs,Latin".into(),
                ),
                ("TechLevel".into(), "-1".into()),
            ],
        );
        sections.insert(
            "HTK".into(),
            vec![
                ("Strength".into(), "300".into()),
                ("Speed".into(), "6".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "heavy".into()),
            ],
        );
        sections
    }

    #[test]
    fn one_way_deploy_ignores_missing_reverse_link() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 12,
            "height": 12,
            "blocked": [],
            "faction": 0,
            "rules": one_way_weap_rules(),
            "types": { "1": "AMCV", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 3, "y": 3, "hp": 240},
                {"id": 2, "side": 1, "kind": 1, "x": 11, "y": 11, "hp": 240}
            ]
        });
        handle(&mut session, &body);
        let deployed = handle(&mut session, &json!({"op": "deploy", "id": 1}));
        let BattleResponse::State { units, .. } = deployed else {
            panic!("expected state, got {deployed:?}");
        };
        let weap = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(weap.type_id.as_deref(), Some("GAWEAP"));
        assert_eq!(weap.kind, 2);
        assert_eq!((weap.x, weap.y), (2, 2));
    }

    #[test]
    fn asymmetric_undeploy_follows_building_undeploys_into() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 10,
            "blocked": [],
            "faction": 2,
            "rules": asymmetric_pcv_nacnst_rules(),
            "types": { "1": "PCV", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 3, "y": 3, "hp": 240},
                {"id": 2, "side": 1, "kind": 1, "x": 9, "y": 9, "hp": 240}
            ]
        });
        handle(&mut session, &body);
        let deployed = handle(&mut session, &json!({"op": "deploy", "id": 1}));
        let BattleResponse::State { units, .. } = deployed else {
            panic!("expected state, got {deployed:?}");
        };
        assert_eq!(
            units.iter().find(|u| u.id == 1).unwrap().type_id.as_deref(),
            Some("NACNST")
        );

        let packed = handle(&mut session, &json!({"op": "deploy", "id": 1}));
        let BattleResponse::State { units, .. } = packed else {
            panic!("expected state, got {packed:?}");
        };
        let mcv = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(mcv.type_id.as_deref(), Some("SMCV"));
        assert_eq!(mcv.kind, 1);
        assert_eq!((mcv.x, mcv.y), (3, 3));
    }

    #[test]
    fn war_factory_deploy_uses_5x3_occupancy() {
        let mut session = BattleSession::new();
        // (6,2) sits in a 5×3 at (2,2) but outside a 4×4 — proves foundation width.
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 12,
            "height": 12,
            "blocked": [2 * 12 + 6],
            "faction": 0,
            "rules": one_way_weap_rules(),
            "types": { "1": "AMCV", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 3, "y": 3, "hp": 240},
                {"id": 2, "side": 1, "kind": 1, "x": 11, "y": 11, "hp": 240}
            ]
        });
        handle(&mut session, &body);
        let before = handle(&mut session, &json!({"op": "state"}));
        assert_eq!(
            handle(&mut session, &json!({"op": "deploy", "id": 1})),
            BattleResponse::error("cannot_place")
        );
        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);

        // Clear the far cell: 5×3 expand must succeed and anchor at (2,2).
        let mut session = BattleSession::new();
        let open = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 12,
            "height": 12,
            "blocked": [],
            "faction": 0,
            "rules": one_way_weap_rules(),
            "types": { "1": "AMCV", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 3, "y": 3, "hp": 240},
                {"id": 2, "side": 1, "kind": 1, "x": 11, "y": 11, "hp": 240}
            ]
        });
        handle(&mut session, &open);
        let deployed = handle(&mut session, &json!({"op": "deploy", "id": 1}));
        let BattleResponse::State { units, .. } = deployed else {
            panic!("expected state, got {deployed:?}");
        };
        let weap = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(weap.type_id.as_deref(), Some("GAWEAP"));
        assert_eq!(weap.kind, 2);
        assert_eq!((weap.x, weap.y), (2, 2));
        assert_eq!(factory::foundation_of("GAWEAP", 2), (5, 3));
    }

    #[test]
    fn empty_undeploys_into_rejects_pack() {
        let mut session = BattleSession::new();
        let mut rules = deploy_rules();
        // Strip UndeploysInto — packing must refuse rather than invent a vehicle.
        rules.insert(
            "GACNST".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Power".into(), "0".into()),
                ("Sight".into(), "8".into()),
                ("Armor".into(), "concrete".into()),
                ("Factory".into(), "BuildingType".into()),
                ("ConstructionYard".into(), "yes".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("TechLevel".into(), "-1".into()),
            ],
        );
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "rules": rules,
            "types": { "1": "GACNST", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 9, "y": 9, "hp": 240}
            ]
        });
        handle(&mut session, &body);
        let before = handle(&mut session, &json!({"op": "state"}));
        assert_eq!(
            handle(&mut session, &json!({"op": "deploy", "id": 1})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    #[test]
    fn rejects_deploy_into_disallowed_structure() {
        let mut session = BattleSession::new();
        let mut rules = deploy_rules();
        rules
            .get_mut("BuildingTypes")
            .unwrap()
            .push(("3".into(), "GAPOWR".into()));
        rules.insert(
            "GAPOWR".into(),
            vec![
                ("Strength".into(), "750".into()),
                ("Cost".into(), "800".into()),
                ("Power".into(), "200".into()),
                ("Sight".into(), "4".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("TechLevel".into(), "1".into()),
            ],
        );
        // Rewrite AMCV to target a power plant — not an allowed expand destination.
        rules.insert(
            "AMCV".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "5000".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "6".into()),
                ("Armor".into(), "light".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("TechLevel".into(), "-1".into()),
                ("DeploysInto".into(), "GAPOWR".into()),
            ],
        );
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "rules": rules,
            "types": { "1": "AMCV", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 3, "y": 3, "hp": 240},
                {"id": 2, "side": 1, "kind": 1, "x": 9, "y": 9, "hp": 240}
            ]
        });
        handle(&mut session, &body);
        let before = handle(&mut session, &json!({"op": "state"}));
        assert_eq!(
            handle(&mut session, &json!({"op": "deploy", "id": 1})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    fn ai_rules() -> Rules {
        Rules::new(&deploy_rules())
    }

    fn skirmish_with_ai_mcv(
        ai_side: u8,
        mcv: &str,
        vx: i32,
        vy: i32,
        hp: i32,
    ) -> (Battle, HashMap<u32, UnitMeta>, Rules) {
        // Distant player yard keeps the match from auto-resolving.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 28,
                y: 28,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: ai_side,
                x: vx,
                y: vy,
                hp,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 32 * 32]);
        assert!(b.reserve_structure(1, 4, 4));
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (ai_side, 0)]));
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(8),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some(mcv.into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        (b, meta, ai_rules())
    }

    #[test]
    fn deploy_idle_ai_skips_when_side_already_has_yard() {
        let (mut b, mut meta, rules) = skirmish_with_ai_mcv(1, "AMCV", 5, 5, 1000);
        // Own ConstructionYard=yes present — MCV must stay put and idle.
        assert!(rules.get("GACNST").is_some_and(|t| t.construction_yard));
        assert!(b.reinforce(Unit {
            id: 3,
            side: 1,
            x: 12,
            y: 12,
            hp: 1000,
            kind: KIND_BUILDING,
        }));
        assert!(b.reserve_structure(3, 4, 4));
        meta.insert(
            3,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(8),
            },
        );
        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        let mcv = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(mcv.kind, KIND_VEHICLE);
        assert_eq!((mcv.x, mcv.y), (5, 5));
        assert_eq!(
            meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("AMCV")
        );
        assert!(b.order_idle(2));
    }

    #[test]
    fn deploy_idle_ai_war_factory_is_not_construction_yard() {
        // Ordinary factory (Factory=UnitType, no ConstructionYard) must not block expand.
        let (mut b, mut meta, _) = skirmish_with_ai_mcv(1, "AMCV", 5, 5, 1000);
        assert!(b.reinforce(Unit {
            id: 3,
            side: 1,
            x: 12,
            y: 12,
            hp: 1000,
            kind: KIND_BUILDING,
        }));
        assert!(b.reserve_structure(3, 5, 3));
        meta.insert(
            3,
            UnitMeta {
                type_id: Some("GAWEAP".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        // Inject a war-factory techno without ConstructionYard=yes.
        let mut sections = deploy_rules();
        sections
            .get_mut("BuildingTypes")
            .unwrap()
            .push(("3".into(), "GAWEAP".into()));
        sections.insert(
            "GAWEAP".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "2000".into()),
                ("Power".into(), "-30".into()),
                ("Sight".into(), "4".into()),
                ("Armor".into(), "concrete".into()),
                ("Factory".into(), "UnitType".into()),
                (
                    "Owner".into(),
                    "British,French,Germans,Americans,Alliance".into(),
                ),
                ("TechLevel".into(), "2".into()),
            ],
        );
        let rules = Rules::new(&sections);
        assert!(!rules.get("GAWEAP").unwrap().construction_yard);
        assert!(rules.get("GACNST").unwrap().construction_yard);

        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        let yard = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(yard.kind, KIND_BUILDING);
        assert_eq!(
            meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("GACNST"),
            "war factory alone must not count as a construction yard"
        );
    }

    #[test]
    fn deploy_idle_ai_rejects_player_and_foreign_side() {
        // Side 1 is a same-team ally of the player; only side 4 is hostile.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 28,
                y: 28,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: 1,
                x: 5,
                y: 5,
                hp: 1000,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 20,
                y: 5,
                hp: 240,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 32 * 32]);
        assert!(b.reserve_structure(1, 4, 4));
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 1), (1, 1), (4, 0)]));
        let rules = ai_rules();
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(8),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("AMCV".into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        meta.insert(
            3,
            UnitMeta {
                type_id: Some("HTK".into()),
                max_hp: Some(300),
                sight: Some(6),
            },
        );

        // Player seat must not expand via the AI path.
        deploy_idle_ai(&mut b, &rules, &mut meta, SIDE_PLAYER);
        // Hostile seat must not morph the ally MCV on side 1.
        deploy_idle_ai(&mut b, &rules, &mut meta, 4);
        let mcv = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(mcv.kind, KIND_VEHICLE);
        assert_eq!((mcv.x, mcv.y), (5, 5));
        assert_eq!(
            meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("AMCV")
        );
        assert!(b.order_idle(2));
    }

    #[test]
    fn deploy_idle_ai_updates_hp_and_type_per_faction() {
        let (mut allied, mut allied_meta, rules) = skirmish_with_ai_mcv(1, "AMCV", 5, 5, 500);
        deploy_idle_ai(&mut allied, &rules, &mut allied_meta, 1);
        let yard = allied.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(yard.kind, KIND_BUILDING);
        assert_eq!((yard.x, yard.y), (4, 4));
        assert_eq!(yard.hp, 500);
        assert_eq!(
            allied_meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("GACNST")
        );
        assert_eq!(allied_meta.get(&2).and_then(|m| m.max_hp), Some(1000));

        let (mut soviet, mut soviet_meta, rules) = skirmish_with_ai_mcv(1, "SMCV", 5, 5, 500);
        deploy_idle_ai(&mut soviet, &rules, &mut soviet_meta, 1);
        let yard = soviet.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(yard.kind, KIND_BUILDING);
        assert_eq!(yard.hp, 500);
        assert_eq!(
            soviet_meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("NACNST")
        );
    }

    #[test]
    fn deploy_idle_ai_moves_when_blocked_without_teleport() {
        // Corner cell cannot expand (underflow); must move, never snap elsewhere.
        let (mut b, mut meta, rules) = skirmish_with_ai_mcv(1, "AMCV", 0, 0, 1000);
        assert!(!b.can_deploy_ai_at(1, 2, 0, 0, 4, 4));
        assert_eq!(
            find_ai_deploy_parking(&b, 1, 2, (0, 0), (4, 4)),
            Some((1, 1)),
            "corner ring-1 annular first is (1,1), not min(y,x) among leftovers"
        );
        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        let mcv = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(mcv.kind, KIND_VEHICLE);
        assert_eq!((mcv.x, mcv.y), (0, 0), "blocked expand must not teleport");
        assert_eq!(
            meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("AMCV")
        );
        assert!(
            !b.order_idle(2),
            "AI must receive a move toward a legal cell"
        );
        assert!(
            b.buildup(2).is_none(),
            "failed expand must not start buildup"
        );
        // Still busy: second tick must not re-select or teleport.
        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        let mcv = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!((mcv.x, mcv.y), (0, 0));
        assert_eq!(mcv.kind, KIND_VEHICLE);
        assert!(!b.order_idle(2));
    }

    #[test]
    fn ai_parking_prefers_annular_first_over_same_ring_min_yx() {
        // Block in-place yard at (1,1); several ring-1 cells remain deployable.
        // Annular order hits (2,2) first; same-ring min(y,x) would pick (2,1).
        let mut blocked = vec![false; 32 * 32];
        blocked[0] = true; // yard cell for vehicle (1,1)
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 28,
                y: 28,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: 1,
                x: 1,
                y: 1,
                hp: 1000,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(32, 32, units, blocked);
        assert!(b.reserve_structure(1, 4, 4));
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (1, 0)]));
        assert!(!b.can_deploy_ai_at(1, 2, 1, 1, 4, 4));
        assert!(b.can_deploy_ai_at(1, 2, 2, 2, 4, 4));
        assert!(b.can_deploy_ai_at(1, 2, 2, 1, 4, 4));
        assert_eq!(
            find_ai_deploy_parking(&b, 1, 2, (1, 1), (4, 4)),
            Some((2, 2)),
            "must not fall back to same-ring min(y,x)=(2,1)"
        );
        // Repeat attempt: identical candidate.
        assert_eq!(
            find_ai_deploy_parking(&b, 1, 2, (1, 1), (4, 4)),
            Some((2, 2))
        );
    }

    #[test]
    fn ai_parking_clips_out_of_bounds_ring_cells() {
        // Left edge: ring-1 visits negative x, then lands on (1, oy+1).
        let (b, _meta, _rules) = skirmish_with_ai_mcv(1, "AMCV", 0, 8, 1000);
        assert!(!b.can_deploy_ai_at(1, 2, 0, 8, 4, 4));
        assert_eq!(
            find_ai_deploy_parking(&b, 1, 2, (0, 8), (4, 4)),
            Some((1, 9)),
            "clipped ring skips OOB then takes annular first in-bounds deployable"
        );

        // 4×4 yard needs vehicle in [1,29]² on a 32×32 map; far corners need r=2.
        // Player yard sits at (14,14) so it does not steal inward corner parking.
        for &(ox, oy, expect) in &[
            (0, 0, (1, 1)),
            (31, 0, (29, 2)),
            (0, 31, (2, 29)),
            (31, 31, (29, 29)),
        ] {
            let units = vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 14,
                    y: 14,
                    hp: 1000,
                    kind: KIND_BUILDING,
                },
                Unit {
                    id: 2,
                    side: 1,
                    x: ox,
                    y: oy,
                    hp: 1000,
                    kind: KIND_VEHICLE,
                },
            ];
            let mut b = Battle::new(32, 32, units, vec![false; 32 * 32]);
            assert!(b.reserve_structure(1, 4, 4));
            assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (1, 0)]));
            assert!(
                !b.can_deploy_ai_at(1, 2, ox, oy, 4, 4),
                "corner ({ox},{oy}) must not expand in place"
            );
            assert_eq!(
                find_ai_deploy_parking(&b, 1, 2, (ox, oy), (4, 4)),
                Some(expect),
                "corner ({ox},{oy})"
            );
        }
    }

    #[test]
    fn ai_parking_returns_none_when_no_cell_fits() {
        // 3×3 map: 4×4 yard never fits inside radius 12.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: 1,
                x: 1,
                y: 1,
                hp: 1000,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(3, 3, units, vec![false; 9]);
        assert!(b.reserve_structure(1, 1, 1));
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (1, 0)]));
        assert!(!b.can_deploy_ai_at(1, 2, 1, 1, 4, 4));
        assert_eq!(find_ai_deploy_parking(&b, 1, 2, (1, 1), (4, 4)), None);

        let rules = ai_rules();
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(8),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("AMCV".into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        let mcv = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(mcv.kind, KIND_VEHICLE);
        assert_eq!((mcv.x, mcv.y), (1, 1));
        assert!(b.order_idle(2), "undeployable must not issue a move");
        // Repeat: still idle, still no move.
        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        assert!(b.order_idle(2));
        assert_eq!(
            meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("AMCV")
        );
    }

    #[test]
    fn ai_parking_open_ring_starts_at_max_corner() {
        // Block only the current cell's yard so search runs; open ring-1 → (6,6).
        let mut blocked = vec![false; 32 * 32];
        // Vehicle at (5,5) → yard (4,4)-(7,7); block (4,4) to fail in-place expand.
        blocked[4 * 32 + 4] = true;
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 28,
                y: 28,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: 1,
                x: 5,
                y: 5,
                hp: 1000,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(32, 32, units, blocked);
        assert!(b.reserve_structure(1, 4, 4));
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (1, 0)]));
        assert!(!b.can_deploy_ai_at(1, 2, 5, 5, 4, 4));
        assert_eq!(
            find_ai_deploy_parking(&b, 1, 2, (5, 5), (4, 4)),
            Some((6, 6)),
            "annular first on open ring-1 is (ox+r, oy+r)"
        );
        // First attempt through the production entry issues a move; repeat while
        // busy must not morph or teleport.
        let rules = ai_rules();
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(8),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("AMCV".into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        assert!(!b.order_idle(2));
        assert_eq!(
            b.units()
                .iter()
                .find(|u| u.id == 2)
                .map(|u| (u.x, u.y, u.kind)),
            Some((5, 5, KIND_VEHICLE))
        );
        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        assert!(!b.order_idle(2));
        assert_eq!(
            b.units()
                .iter()
                .find(|u| u.id == 2)
                .map(|u| (u.x, u.y, u.kind)),
            Some((5, 5, KIND_VEHICLE))
        );
    }

    fn buildup_rules() -> Rules {
        let mut sections = deploy_rules();
        sections.insert("General".into(), vec![("BuildupTime".into(), ".06".into())]);
        Rules::new(&sections)
    }

    fn player_mcv_battle(rules: &Rules) -> (Battle, HashMap<u32, UnitMeta>, Factory) {
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: 1000,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 2,
                side: 1,
                x: 9,
                y: 9,
                hp: 240,
                kind: KIND_VEHICLE,
            },
        ];
        // Living side-1 HTK at the far corner keeps refresh_winner open across real ticks;
        // neither seat is armed here, so combat cannot settle or strip the yard early.
        let b = Battle::new(10, 10, units, vec![false; 100]);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("AMCV".into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("HTK".into()),
                max_hp: Some(300),
                sight: Some(6),
            },
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, rules, &meta);
        (b, meta, factory)
    }

    /// Field snapshot for [`UnitMeta`] (no Eq/Debug on the struct).
    fn meta_snap(
        meta: &HashMap<u32, UnitMeta>,
        id: u32,
    ) -> Option<(Option<String>, Option<i32>, Option<u16>)> {
        meta.get(&id)
            .map(|m| (m.type_id.clone(), m.max_hp, m.sight))
    }

    #[test]
    fn unfolded_yard_starts_body_on_first_visit_and_opens_at_last_stage() {
        let mut sections = deploy_rules();
        sections.insert("General".into(), vec![("BuildupTime".into(), ".06".into())]);
        sections
            .get_mut("GACNST")
            .unwrap()
            .push(("BuildupFrames".into(), "29".into()));
        let rules = Rules::new(&sections);
        let (mut b, mut meta, mut factory) = player_mcv_battle(&rules);
        assert_eq!(
            try_deploy(&mut b, &rules, &mut factory, &mut meta, 1),
            Ok(true)
        );
        let mut session = super::super::BattleSession::new();
        session.battle = Some(b);
        session.rules = Some(rules);
        session.unit_meta = meta;
        for age in 0..29u32 {
            assert_eq!(session.buildup(1), Some((age, 28)));
            assert_eq!(
                session.buildup_animation(1),
                Some((age.saturating_sub(1), 29))
            );
            session.battle.as_mut().unwrap().tick();
        }
        assert_eq!(session.buildup_animation(1), None);
        let b = session.battle.as_mut().unwrap();
        let rules = session.rules.as_ref().unwrap();
        assert_eq!(
            try_deploy(b, rules, &mut factory, &mut session.unit_meta, 1),
            Ok(true)
        );
        assert_eq!(b.buildup(1), None);
    }

    #[test]
    fn deploy_success_starts_buildup_blocks_pack_until_ready() {
        let rules = buildup_rules();
        assert_eq!(rules.buildup_ticks, 54);
        let (mut b, mut meta, mut factory) = player_mcv_battle(&rules);

        assert!(try_deploy(&mut b, &rules, &mut factory, &mut meta, 1).is_ok());
        assert_eq!(
            meta.get(&1).and_then(|m| m.type_id.as_deref()),
            Some("GACNST")
        );
        assert_eq!(b.structure_size(1), Some((4, 4)), "footprint retained");
        assert_eq!(b.buildup(1), Some((0, 54)));

        // Pack while expanding is rejected; state unchanged.
        let before = (
            b.units().iter().find(|u| u.id == 1).copied(),
            meta_snap(&meta, 1),
            b.buildup(1),
        );
        assert_eq!(
            try_deploy(&mut b, &rules, &mut factory, &mut meta, 1),
            Err("busy")
        );
        assert_eq!(
            (
                b.units().iter().find(|u| u.id == 1).copied(),
                meta_snap(&meta, 1),
                b.buildup(1),
            ),
            before
        );
        assert_eq!(
            meta_snap(&meta, 1),
            Some((Some("GACNST".into()), Some(1000), Some(8)))
        );

        // T+n still waiting; T+n+1 ready. Real ticks only — fixture must not settle early.
        for _ in 0..54 {
            b.tick();
            assert!(b.winner().is_none(), "hostile must keep the match open");
            assert!(
                b.units().iter().any(|u| u.id == 1 && u.hp > 0),
                "yard must survive buildup ticks"
            );
            assert!(
                b.units().iter().any(|u| u.id == 2 && u.hp > 0),
                "hostile must survive buildup ticks"
            );
            assert!(b.buildup(1).is_some());
        }
        b.tick();
        assert_eq!(b.buildup(1), None);
        assert!(b.winner().is_none());

        assert!(try_deploy(&mut b, &rules, &mut factory, &mut meta, 1).is_ok());
        assert_eq!(
            meta_snap(&meta, 1),
            Some((Some("AMCV".into()), Some(1000), Some(6)))
        );
        assert!(b.buildup(1).is_none(), "pack must not start buildup");
    }

    #[test]
    fn deploy_failure_does_not_begin_buildup() {
        let rules = buildup_rules();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: 1000,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 2,
                side: 1,
                x: 9,
                y: 9,
                hp: 240,
                kind: KIND_VEHICLE,
            },
        ];
        // Block one cell of the would-be 4×4 at (2,2)-(5,5).
        let mut blocked = vec![false; 100];
        blocked[2 * 10 + 4] = true;
        let mut b = Battle::new(10, 10, units, blocked);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("AMCV".into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("HTK".into()),
                max_hp: Some(300),
                sight: Some(6),
            },
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert_eq!(
            try_deploy(&mut b, &rules, &mut factory, &mut meta, 1),
            Err("cannot_place")
        );
        assert!(b.buildup(1).is_none());
        assert_eq!(
            meta.get(&1).and_then(|m| m.type_id.as_deref()),
            Some("AMCV")
        );
    }

    #[test]
    fn deploy_idle_ai_starts_buildup_on_success() {
        let rules = buildup_rules();
        let (mut b, mut meta, _) = skirmish_with_ai_mcv(1, "AMCV", 5, 5, 1000);
        deploy_idle_ai(&mut b, &rules, &mut meta, 1);
        assert_eq!(
            meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("GACNST")
        );
        assert_eq!(b.buildup(2), Some((0, 54)));
        assert_eq!(b.structure_size(2), Some((4, 4)));
    }

    /// Enemy-owned AMCV via ScriptDeploy::new + attempt — hp scale and 4×4 footprint.
    #[test]
    fn script_deploy_enemy_own_scales_hp_and_footprint() {
        let rules = buildup_rules();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 9,
                y: 9,
                hp: 240,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 2,
                side: 1,
                x: 5,
                y: 5,
                hp: 500,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(12, 12, units, vec![false; 144]);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("HTK".into()),
                max_hp: Some(300),
                sight: Some(6),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("AMCV".into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);

        let mut deploy = ScriptDeploy::new(&rules, &mut factory, &mut meta);
        assert_eq!(deploy.attempt(&mut b, 1, 2), Some(true));
        let yard = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(
            (yard.x, yard.y, yard.kind, yard.hp, yard.side),
            (4, 4, KIND_BUILDING, 500, 1)
        );
        assert_eq!(b.structure_size(2), Some((4, 4)));
        assert_eq!(
            meta_snap(&meta, 2),
            Some((Some("GACNST".into()), Some(1000), Some(8)))
        );
        assert_eq!(b.buildup(2), Some((0, 54)));
    }

    /// Wrong owner / missing DeploysInto / dead → None (do not retry).
    #[test]
    fn script_deploy_none_for_wrong_owner_and_missing_rule() {
        let rules = buildup_rules();
        let (mut b, mut meta, mut factory) = player_mcv_battle(&rules);
        {
            let mut deploy = ScriptDeploy::new(&rules, &mut factory, &mut meta);
            // Enemy side cannot operate the player AMCV.
            assert_eq!(deploy.attempt(&mut b, 1, 1), None);
            // HTK has no DeploysInto pair.
            assert_eq!(deploy.attempt(&mut b, 1, 2), None);
        }
        assert_eq!(
            meta.get(&1).and_then(|m| m.type_id.as_deref()),
            Some("AMCV")
        );

        // Dead enemy MCV; a second living enemy keeps the match open.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 9,
                y: 9,
                hp: 240,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 2,
                side: 1,
                x: 5,
                y: 5,
                hp: 0,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 3,
                side: 1,
                x: 11,
                y: 11,
                hp: 100,
                kind: 0,
            },
        ];
        let mut b = Battle::new(12, 12, units, vec![false; 144]);
        assert!(b.winner().is_none());
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("AMCV".into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        let mut deploy = ScriptDeploy::new(&rules, &mut factory, &mut meta);
        assert_eq!(deploy.attempt(&mut b, 1, 2), None);
        assert_eq!(
            meta.get(&2).and_then(|m| m.type_id.as_deref()),
            Some("AMCV")
        );
    }

    /// Placement refuse is Some(false) and atomic; open cell then succeeds.
    #[test]
    fn script_deploy_refuse_atomic_then_retry_succeeds() {
        let rules = buildup_rules();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 9,
                y: 9,
                hp: 240,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 2,
                side: 1,
                x: 5,
                y: 5,
                hp: 1000,
                kind: KIND_VEHICLE,
            },
        ];
        // Block one cell of the would-be 4×4 at (4,4)-(7,7).
        let mut blocked = vec![false; 144];
        blocked[4 * 12 + 6] = true;
        let mut b = Battle::new(12, 12, units.clone(), blocked);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("HTK".into()),
                max_hp: Some(300),
                sight: Some(6),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("AMCV".into()),
                max_hp: Some(1000),
                sight: Some(6),
            },
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);

        let before_units = b.units().to_vec();
        let before_meta = meta_snap(&meta, 2);
        {
            let mut deploy = ScriptDeploy::new(&rules, &mut factory, &mut meta);
            assert_eq!(deploy.attempt(&mut b, 1, 2), Some(false));
        }
        assert_eq!(b.units(), before_units.as_slice());
        assert_eq!(meta_snap(&meta, 2), before_meta);
        assert!(b.structure_size(2).is_none());
        assert!(b.buildup(2).is_none());

        // Same roster on an open map — retry succeeds.
        let mut b = Battle::new(12, 12, units, vec![false; 144]);
        {
            let mut deploy = ScriptDeploy::new(&rules, &mut factory, &mut meta);
            assert_eq!(deploy.attempt(&mut b, 1, 2), Some(true));
        }
        let yard = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(
            (yard.x, yard.y, yard.kind, yard.hp),
            (4, 4, KIND_BUILDING, 1000)
        );
        assert_eq!(b.structure_size(2), Some((4, 4)));
        assert_eq!(
            meta_snap(&meta, 2),
            Some((Some("GACNST".into()), Some(1000), Some(8)))
        );
    }

    /// Player ScriptDeploy expand matches try_deploy placement / meta / buildup.
    #[test]
    fn script_deploy_player_own_matches_try_deploy_outcome() {
        let rules = buildup_rules();
        let (mut b, mut meta, mut factory) = player_mcv_battle(&rules);
        let mut deploy = ScriptDeploy::new(&rules, &mut factory, &mut meta);
        assert_eq!(deploy.attempt(&mut b, SIDE_PLAYER, 1), Some(true));
        let yard = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!(
            (yard.x, yard.y, yard.kind, yard.side),
            (2, 2, KIND_BUILDING, SIDE_PLAYER)
        );
        assert_eq!(b.structure_size(1), Some((4, 4)));
        assert_eq!(
            meta_snap(&meta, 1),
            Some((Some("GACNST".into()), Some(1000), Some(8)))
        );
        assert_eq!(b.buildup(1), Some((0, 54)));
    }

    #[test]
    fn unload_transport_soft_and_force_gunner_hold() {
        use rera21_sim::battle::{
            Ballistics, KIND_INFANTRY, KIND_TANK, TARGETS_ALL, UnitSpec, WeaponSpec,
        };
        let mut b = Battle::new(
            8,
            8,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 1,
                    hp: 100,
                    kind: KIND_INFANTRY,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 1,
                    hp: 100,
                    kind: KIND_INFANTRY,
                },
                Unit {
                    id: 3,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 2,
                    hp: 300,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 9,
                    side: 1,
                    x: 5,
                    y: 5,
                    hp: 100,
                    kind: KIND_INFANTRY,
                },
            ],
            vec![false; 64],
        );
        b.set_campaign(true);
        let primary = WeaponSpec {
            targets: TARGETS_ALL,
            range_256: 5 * 256,
            damage: 10,
            rof: 8,
            verses: [1000; 11],
        };
        let secondary = WeaponSpec {
            targets: TARGETS_ALL,
            range_256: 5 * 256,
            damage: 5,
            rof: 10,
            verses: [1000; 11],
        };
        let modes = [(
            primary,
            secondary,
            Ballistics::default(),
            Ballistics::default(),
        )];
        assert!(b.configure(
            3,
            UnitSpec {
                max_hp: 300,
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 10,
                rof: 8,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(secondary),
            },
        ));
        assert!(b.configure_gunner(3, &modes));
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.configure_lift(3, 5, 1, 1));
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert!(can_unload_transport(&b, 3));
        assert!(unload_transport_soft(&mut b, 3).is_ok());
        assert_eq!(b.cargo_count(3), 1, "soft gunner keeps last rider");
        assert!(unload_transport_force(&mut b, 3).is_ok());
        assert_eq!(b.cargo_count(3), 0);
        assert!(!can_unload_transport(&b, 3));
    }
}
