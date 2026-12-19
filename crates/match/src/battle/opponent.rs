//! Deterministic skirmish opponent (per combat side).
//! Wired as `battle::opponent` by the integrator; owns a separate credit ledger.

use std::collections::HashMap;

use super::factory::{
    FreeCredit, deliver_free_unit, free_unit_for, live_foundation, live_unit, meets_prerequisites,
    sweep_pending_free, techno_foundation, ticks_for,
};
use super::{Battle, Rules, Techno, Unit, UnitMeta, advance_next_id, configure_techno};

const SIDE_ENEMY: u8 = 1;
const SIDE_NEUTRAL: u8 = 3;
const KIND_INFANTRY: u8 = 0;
const KIND_VEHICLE: u8 = 1;
const KIND_BUILDING: u8 = 2;

const FACTORY_BUILDING: &str = "BuildingType";
const FACTORY_INFANTRY: &str = "InfantryType";
const FACTORY_UNIT: &str = "UnitType";

/// Frames between full ownership / next-action planning (legacy unconfigured only).
const PLAN_INTERVAL: u32 = 15;
/// Configured skirmish: production choice cadence in battle logic ticks.
const SKIRMISH_PLAN_MOD: u32 = 8;
/// Max Chebyshev expansion from own foundations when searching a build site.
const PLACE_RADIUS: i32 = 12;
/// Infantry / vehicle batch size before issuing a counter-attack move.
/// TODO(compat): temporary production chain / wave sizes until real AI trigger plans land.
const WAVE_INF: u32 = 3;
const WAVE_VEH: u32 = 2;
/// Soft cap on living combat mobiles (excludes harvesters / buildings).
const MAX_ARMY: u32 = 20;

#[derive(Clone)]
struct Job {
    type_id: String,
    kind: u8,
    cost: u32,
    remaining: u32,
    ready: bool,
    w: i32,
    h: i32,
}

/// Skirmish AI controller for one combat side. Credits are local — never touch player ledger.
#[derive(Default)]
pub(super) struct Opponent {
    credits: u32,
    side: u8,
    level: u8,
    job: Option<Job>,
    low_power_skip: bool,
    ticks_since_plan: u32,
    faction: u8,
    owned: Vec<String>,
    /// Placed but still expanding — blocks re-queue, does not unlock tech/power.
    expanding: Vec<String>,
    power_out: i32,
    power_drain: i32,
    produced_inf: u32,
    produced_veh: u32,
    /// Sparse building ids awaiting one-shot FreeUnit on BuildUp→Ready.
    pending_free: Vec<u32>,
}

impl Opponent {
    /// Legacy single-CPU seat: side 1, medium difficulty.
    pub(super) fn new(credits: u32) -> Self {
        Self::for_side(credits, SIDE_ENEMY, 2)
    }

    pub(super) fn for_side(credits: u32, side: u8, level: u8) -> Self {
        let level = match level {
            1..=3 => level,
            _ => 2,
        };
        Self {
            credits,
            side,
            level,
            // Force an immediate first plan on the opening tick (legacy cadence).
            ticks_since_plan: PLAN_INTERVAL,
            ..Self::default()
        }
    }

    pub(super) fn side(&self) -> u8 {
        self.side
    }

    /// One AI economy / production / attack step. `income` is this side's ore unload this frame.
    pub(super) fn tick(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        income: u32,
    ) {
        self.credits = self.credits.saturating_add(income);
        // FreeUnit after battle.tick (session) or same-frame place with zero buildup.
        // Session path may have already swept via [`Self::sweep_pending_into`]; empty is a no-op.
        self.deliver_pending_free(b, rules, meta, next_id);
        self.guard_job(b, rules, meta);
        self.progress_job(b, rules, meta, next_id);
        if self.job.as_ref().is_some_and(|j| j.ready) {
            self.try_place(b, rules, meta, next_id);
        }
        if b.skirmish_configured() {
            // Real battle clock only — do not advance a local counter past the gate.
            if b.tick_count() % SKIRMISH_PLAN_MOD == 0 {
                self.plan(b, rules, meta);
            }
        } else {
            self.ticks_since_plan = self.ticks_since_plan.saturating_add(1);
            if self.ticks_since_plan >= PLAN_INTERVAL {
                self.ticks_since_plan = 0;
                self.plan(b, rules, meta);
            }
        }
    }

    /// Session economy: deliver Ready FreeUnits from this queue into side income slots
    /// so blocked refunds follow the building's owner at completion (including after
    /// A→B transfer or when the original seat is skipped as defeated).
    pub(super) fn sweep_pending_into(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        income: &mut [u32; 256],
    ) {
        if self.pending_free.is_empty() {
            return;
        }
        let mut credit = FreeCredit::sides(income);
        sweep_pending_free(&mut self.pending_free, b, rules, meta, next_id, &mut credit);
    }
}

impl Opponent {
    fn plan(&mut self, b: &mut Battle, rules: &Rules, meta: &mut HashMap<u32, UnitMeta>) {
        self.refresh(b, rules, meta);
        self.mark_harvesters(b, rules, meta);
        self.guard_job(b, rules, meta);
        if self.job.is_some() {
            return;
        }

        // Configured skirmish: expand idle MCV before any build-chain work.
        // Gate on ConstructionYard, never substitute a generic BuildingType factory.
        if b.skirmish_configured() && !self.has_construction_yard(rules) {
            super::deploy::deploy_idle_ai(b, rules, meta, self.side);
            self.refresh(b, rules, meta);
        }

        // Rebuild missing core structures in fixed order before any army work.
        for &tid in build_chain(self.faction) {
            if self.owns(tid) {
                continue;
            }
            // Expanding footprint holds the chain: do not re-queue or skip ahead.
            if self.expanding.iter().any(|id| eq_id(id, tid)) {
                return;
            }
            let _ = self.try_start(rules, tid);
            return;
        }

        // Harvester top-up: configured uses resource marks + economy lists; else legacy.
        // TODO(compat): IQ production gate and mine-seeking state not wired yet.
        if b.skirmish_configured() {
            if self.try_queue_economy_harvester(b, rules, meta) {
                return;
            }
        } else if !has_harvester(b, rules, meta, self.side)
            && harvester_type(self.faction).is_some_and(|harv| self.try_start(rules, harv))
        {
            // Unconfigured legacy path: one missing faction miner by Harvester=yes id.
            return;
        }

        let (inf, veh) = army_types(self.faction);
        // TODO(compat): WAVE_* stay fixed until real AI trigger plans replace this chain.
        let under_cap = count_army(b, rules, meta, self.side) < MAX_ARMY;
        if under_cap && self.produced_inf < WAVE_INF && self.try_start(rules, inf) {
            return;
        }
        if under_cap && self.produced_veh < WAVE_VEH && self.try_start(rules, veh) {
            return;
        }

        let wave_full = self.produced_inf >= WAVE_INF && self.produced_veh >= WAVE_VEH;
        let batch = self.produced_inf.saturating_add(self.produced_veh);
        // Broke / capped mid-batch: still commit what exists instead of stalling forever.
        let partial_ready =
            batch > 0 && !wave_full && (!under_cap || !self.can_start_wave_unit(rules, inf, veh));
        if wave_full || partial_ready {
            self.issue_attack(b, rules, meta);
            self.produced_inf = 0;
            self.produced_veh = 0;
        }
    }

    fn refresh(&mut self, b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        self.owned.clear();
        self.expanding.clear();
        self.power_out = 0;
        self.power_drain = 0;
        let mut yard_faction = None;
        for unit in b.units() {
            if unit.side != self.side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
                continue;
            }
            let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_ref()) else {
                continue;
            };
            if let Some(f) = faction_from_yard(tid) {
                yard_faction = Some(f);
            }
            // Expanding buildings keep footprint / faction hints but not power or tech.
            if b.buildup(unit.id).is_some() {
                self.expanding.push(tid.clone());
                continue;
            }
            if let Some(techno) = rules.get(tid) {
                if techno.power >= 0 {
                    self.power_out = self.power_out.saturating_add(techno.power);
                } else {
                    self.power_drain = self
                        .power_drain
                        .saturating_add(techno.power.saturating_neg());
                }
            }
            self.owned.push(tid.clone());
        }
        self.owned.sort();
        self.owned.dedup_by(|a, b| eq_id(a, b));
        self.expanding.sort();
        self.expanding.dedup_by(|a, b| eq_id(a, b));
        if let Some(f) = yard_faction {
            self.faction = f;
        }
    }

    fn mark_harvesters(&self, b: &mut Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        let mut ids = Vec::new();
        for unit in b.units() {
            if unit.side != self.side || unit.hp <= 0 || unit.kind == KIND_BUILDING {
                continue;
            }
            let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            if rules.get(tid).is_some_and(|t| t.harvester) {
                ids.push(unit.id);
            }
        }
        for id in ids {
            b.set_worker(id, true);
        }
    }

    fn owns(&self, type_id: &str) -> bool {
        self.owned.iter().any(|id| eq_id(id, type_id))
    }

    fn has_factory(&self, rules: &Rules, need: &str) -> bool {
        self.owned
            .iter()
            .any(|id| rules.get(id).is_some_and(|t| eq_id(&t.factory, need)))
    }

    /// Own living structure with Techno.construction_yard (not Factory=BuildingType alone).
    fn has_construction_yard(&self, rules: &Rules) -> bool {
        self.owned
            .iter()
            .any(|id| rules.get(id).is_some_and(|t| t.construction_yard))
    }

    fn can_start_wave_unit(&self, rules: &Rules, inf: &str, veh: &str) -> bool {
        (self.produced_inf < WAVE_INF && self.can_afford(rules, inf))
            || (self.produced_veh < WAVE_VEH && self.can_afford(rules, veh))
    }

    fn can_afford(&self, rules: &Rules, type_id: &str) -> bool {
        let Some(techno) = rules.get(type_id) else {
            return false;
        };
        if !legal_produce(techno) {
            return false;
        }
        let kind = techno.kind.min(2);
        factory_gate(self, rules, kind)
            && meets_prerequisites(&self.owned, techno)
            && self.credits >= techno.cost
    }

    fn try_start(&mut self, rules: &Rules, type_id: &str) -> bool {
        if self.job.is_some() {
            return false;
        }
        let Some(techno) = rules.get(type_id) else {
            return false;
        };
        if !legal_produce(techno) {
            return false;
        }
        let kind = techno.kind.min(2);
        if !factory_gate(self, rules, kind) {
            return false;
        }
        if !meets_prerequisites(&self.owned, techno) {
            return false;
        }
        if self.credits < techno.cost {
            return false;
        }
        let (w, h) = techno_foundation(techno);
        let ticks = ticks_for(techno.cost);
        // TODO(compat): one-shot full-cost debit at queue; staged/partial payment not wired yet.
        self.credits -= techno.cost;
        self.job = Some(Job {
            type_id: techno.id.clone(),
            kind,
            cost: techno.cost,
            remaining: ticks,
            ready: false,
            w,
            h,
        });
        self.low_power_skip = false;
        true
    }

    fn guard_job(&mut self, b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        let Some(job) = self.job.as_ref() else {
            return;
        };
        let need = match job.kind {
            KIND_BUILDING => FACTORY_BUILDING,
            KIND_INFANTRY => FACTORY_INFANTRY,
            KIND_VEHICLE => FACTORY_UNIT,
            _ => {
                self.refund_job();
                return;
            }
        };
        if living_factory(b, rules, meta, need, self.side) {
            return;
        }
        self.refund_job();
    }

    fn refund_job(&mut self) {
        if let Some(job) = self.job.take() {
            self.credits = self.credits.saturating_add(job.cost);
        }
        self.low_power_skip = false;
    }

    fn progress_job(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        let Some(job) = self.job.as_mut() else {
            return;
        };
        if job.ready {
            return;
        }
        if self.power_drain > self.power_out {
            self.low_power_skip = !self.low_power_skip;
            if self.low_power_skip {
                return;
            }
        } else {
            self.low_power_skip = false;
        }
        if job.remaining > 0 {
            job.remaining -= 1;
        }
        if job.remaining > 0 {
            return;
        }
        if job.kind == KIND_BUILDING {
            job.ready = true;
            return;
        }
        let finished = self.job.take().expect("job present");
        if spawn_mobile(b, rules, meta, next_id, &finished, self.side).is_ok() {
            match finished.kind {
                KIND_INFANTRY => self.produced_inf = self.produced_inf.saturating_add(1),
                KIND_VEHICLE if !rules.get(&finished.type_id).is_some_and(|t| t.harvester) => {
                    self.produced_veh = self.produced_veh.saturating_add(1);
                }
                _ => {}
            }
        } else {
            // Spawn failed: refund so the next plan can retry.
            self.credits = self.credits.saturating_add(finished.cost);
        }
        self.low_power_skip = false;
    }

    fn try_place(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        let Some(job) = self.job.as_ref() else {
            return;
        };
        if job.kind != KIND_BUILDING || !job.ready {
            return;
        }
        let w = job.w;
        let h = job.h;
        let type_id = job.type_id.clone();
        let Some((x, y)) = find_site(b, meta, w, h, self.side) else {
            return;
        };
        let Some(techno) = rules.get(&type_id) else {
            self.refund_job();
            return;
        };
        if !advance_next_id(b, meta, next_id) {
            return;
        }
        let id = *next_id;
        let hp = techno.strength.max(1);
        let unit = Unit {
            id,
            side: self.side,
            x,
            y,
            hp,
            kind: KIND_BUILDING,
        };
        if !b.reinforce_as(unit, 0) {
            return;
        }
        let placed = b.units().iter().find(|u| u.id == id);
        if placed.map(|u| u.x != x || u.y != y).unwrap_or(true) {
            // Enemy structures cannot use remove_structure; leave orphan only if spiral drifts
            // (should not happen after can_place). Drop the job refund path via meta-less unit
            // is avoided by requiring exact anchor — keep job ready for another site.
            return;
        }
        if !b.reserve_structure(id, w, h) {
            return;
        }
        meta.insert(
            id,
            UnitMeta {
                type_id: Some(techno.id.clone()),
                max_hp: Some(hp),
                sight: Some(techno.sight),
            },
        );
        let _ = configure_techno(b, id, techno);
        let _ = b.begin_buildup(id, rules.buildup_ticks);
        *next_id = next_id.saturating_add(1);
        self.job = None;
        self.low_power_skip = false;
        self.note_free_unit(b, rules, meta, next_id, id);

        // Keep power / ownership current for the same frame's follow-up plan gates.
        self.refresh(b, rules, meta);
    }

    /// Register sparse FreeUnit for a just-placed building; deliver now if already Ready.
    fn note_free_unit(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        building_id: u32,
    ) {
        let Some(unit) = live_unit(b, building_id) else {
            return;
        };
        if unit.side == SIDE_NEUTRAL {
            return;
        }
        let tid = meta
            .get(&building_id)
            .and_then(|m| m.type_id.as_deref())
            .unwrap_or("");
        if free_unit_for(rules, tid).is_none() {
            return;
        }
        if b.buildup(building_id).is_none() {
            let mut credit = FreeCredit::ai(self.side, &mut self.credits);
            deliver_free_unit(b, rules, meta, next_id, building_id, &mut credit);
        } else {
            self.pending_free.push(building_id);
        }
    }

    fn deliver_pending_free(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        let mut credit = FreeCredit::ai(self.side, &mut self.credits);
        sweep_pending_free(&mut self.pending_free, b, rules, meta, next_id, &mut credit);
    }

    /// Configured skirmish: queue standard miner or refinery UndeploysInto to quota.
    /// Skips when a job is already open (caller gates) or gatherers already meet limit.
    fn try_queue_economy_harvester(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) -> bool {
        let standard = rules.standard_miner_for(self.faction);
        let refinery = rules.buildable_refinery_for(self.faction);
        let (destinations, gatherers) = count_resource_marks(b, rules, meta, self.side);
        let want = configured_harvester_quota(
            self.level,
            standard.is_some() && refinery.is_some(),
            destinations,
            rules.harvesters_per_refinery,
            rules.ai_slave_miner_number,
        );
        if gatherers >= want {
            return false;
        }
        // TODO(compat): IQ gate and LookingForOreSite gatherer veto not wired yet.
        if let Some(miner) = standard {
            // TODO(compat): tech-level vs production maxTechLevel not wired yet.
            return self.try_start(rules, miner.id.as_str());
        }
        if let Some(pad) = refinery {
            if !pad.undeploys_into.is_empty() {
                return self.try_start(rules, pad.undeploys_into.as_str());
            }
        }
        false
    }

    fn issue_attack(&self, b: &mut Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        let Some(origin) = b
            .units()
            .iter()
            .filter(|u| u.side == self.side && u.hp > 0)
            .min_by_key(|u| u.id)
            .copied()
        else {
            return;
        };
        // TODO(compat): nearest living hostile stands in for threat memory / remembered targets.
        let Some(target) = b
            .units()
            .iter()
            .filter(|u| u.hp > 0 && b.hostile(self.side, u.side))
            .min_by_key(|u| {
                let dx = (u.x - origin.x).abs();
                let dy = (u.y - origin.y).abs();
                (dx.max(dy), u.id)
            })
            .copied()
        else {
            return;
        };
        let mut ids = Vec::new();
        for unit in b.units() {
            if unit.side != self.side || unit.hp <= 0 || unit.kind == KIND_BUILDING {
                continue;
            }
            // Sim already auto-acquires; do not clobber units mid-fight / mid-move.
            if !b.order_idle(unit.id) {
                continue;
            }
            let harvester = meta
                .get(&unit.id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| rules.get(tid))
                .is_some_and(|t| t.harvester);
            if harvester {
                continue;
            }
            ids.push(unit.id);
        }
        if ids.is_empty() {
            return;
        }
        ids.sort_unstable();
        b.ai_move_for(self.side, &ids, target.x, target.y);
    }
}

fn factory_gate(ai: &Opponent, rules: &Rules, kind: u8) -> bool {
    match kind {
        KIND_BUILDING => ai.has_factory(rules, FACTORY_BUILDING),
        KIND_INFANTRY => ai.has_factory(rules, FACTORY_INFANTRY),
        KIND_VEHICLE => ai.has_factory(rules, FACTORY_UNIT),
        _ => false,
    }
}

/// Mirror player catalog gates: no negative/over-cap tech, no zero-cost spam.
fn legal_produce(techno: &Techno) -> bool {
    techno.cost > 0 && techno.tech_level >= 0 && techno.tech_level <= 10
}

/// Difficulty row into Rules 难/中/易 arrays: hard=0, medium=1, easy=2.
fn difficulty_row(level: u8) -> usize {
    match level {
        3 => 0,
        1 => 2,
        _ => 1,
    }
}

/// Desired living gatherers for configured skirmish top-up.
/// When both standard miner and plannable refinery resolve: destinations × HarvestersPerRefinery.
/// Otherwise AISlaveMinerNumber for the difficulty row — never min with the product.
fn configured_harvester_quota(
    level: u8,
    standard_and_refinery: bool,
    destinations: u32,
    per_refinery: [u32; 3],
    slave_number: [u32; 3],
) -> u32 {
    let row = difficulty_row(level);
    if standard_and_refinery {
        destinations.saturating_mul(per_refinery[row])
    } else {
        slave_number[row]
    }
}

/// Own living objects with ResourceDestination and/or ResourceGatherer (both flags may apply).
fn count_resource_marks(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    side: u8,
) -> (u32, u32) {
    let mut destinations = 0u32;
    let mut gatherers = 0u32;
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(techno) = rules.get(tid) else {
            continue;
        };
        let flags = rules.resource_flags(techno.index);
        if flags.destination {
            destinations = destinations.saturating_add(1);
        }
        if flags.gatherer {
            gatherers = gatherers.saturating_add(1);
        }
    }
    (destinations, gatherers)
}

fn has_harvester(b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>, side: u8) -> bool {
    count_harvesters(b, rules, meta, side) > 0
}

fn count_harvesters(b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>, side: u8) -> u32 {
    let mut n = 0u32;
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind == KIND_BUILDING {
            continue;
        }
        let harvester = meta
            .get(&unit.id)
            .and_then(|m| m.type_id.as_deref())
            .and_then(|tid| rules.get(tid))
            .is_some_and(|t| t.harvester);
        if harvester {
            n = n.saturating_add(1);
        }
    }
    n
}

fn count_army(b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>, side: u8) -> u32 {
    let mut n = 0u32;
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind == KIND_BUILDING {
            continue;
        }
        let harvester = meta
            .get(&unit.id)
            .and_then(|m| m.type_id.as_deref())
            .and_then(|tid| rules.get(tid))
            .is_some_and(|t| t.harvester);
        if !harvester {
            n = n.saturating_add(1);
        }
    }
    n
}

fn harvester_type(faction: u8) -> Option<&'static str> {
    match faction {
        1 => Some("HARV"),
        2 => Some("SMIN"),
        _ => Some("CMIN"),
    }
}

fn living_factory(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    need: &str,
    side: u8,
) -> bool {
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        if rules.get(tid).is_some_and(|t| eq_id(&t.factory, need)) {
            return true;
        }
    }
    false
}

fn build_chain(faction: u8) -> &'static [&'static str] {
    match faction {
        1 => &["NAPOWR", "NAREFN", "NAHAND", "NAWEAP"],
        2 => &["YAPOWR", "YAREFN", "YABRCK", "YAWEAP"],
        _ => &["GAPOWR", "GAREFN", "GAPILE", "GAWEAP"],
    }
}

fn army_types(faction: u8) -> (&'static str, &'static str) {
    match faction {
        1 => ("E2", "HTNK"),
        2 => ("INIT", "LTNK"),
        _ => ("E1", "MTNK"),
    }
}

fn faction_from_yard(type_id: &str) -> Option<u8> {
    match type_id.to_ascii_uppercase().as_str() {
        "GACNST" => Some(0),
        "NACNST" => Some(1),
        "YACNST" => Some(2),
        _ => None,
    }
}

fn find_site(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    w: i32,
    h: i32,
    side: u8,
) -> Option<(i32, i32)> {
    let mut anchors = Vec::new();
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
        let (ow, oh) = live_foundation(b, unit.id, tid);
        anchors.push((unit.x, unit.y, ow, oh));
    }
    if anchors.is_empty() {
        return None;
    }
    anchors.sort_by_key(|&(x, y, _, _)| (y, x));

    for r in 1..=PLACE_RADIUS {
        let mut best: Option<(i32, i32)> = None;
        for &(ax, ay, ow, oh) in &anchors {
            let x0 = ax.saturating_sub(r);
            let y0 = ay.saturating_sub(r);
            let x1 = ax.saturating_add(ow).saturating_add(r);
            let y1 = ay.saturating_add(oh).saturating_add(r);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    if b.can_place(x, y, w, h) && adjacent_to_own(b, meta, x, y, w, h, side) {
                        match best {
                            Some((bx, by)) if (y, x) >= (by, bx) => {}
                            _ => best = Some((x, y)),
                        }
                    }
                    x = x.saturating_add(1);
                }
                y = y.saturating_add(1);
            }
        }
        if best.is_some() {
            return best;
        }
    }
    None
}

fn adjacent_to_own(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    side: u8,
) -> bool {
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
        let (ow, oh) = live_foundation(b, unit.id, tid);
        if rects_adjacent((x, y, w, h), (unit.x, unit.y, ow, oh)) {
            return true;
        }
    }
    false
}

fn rects_adjacent(
    (ax, ay, aw, ah): (i32, i32, i32, i32),
    (bx, by, bw, bh): (i32, i32, i32, i32),
) -> bool {
    let a_x1 = ax.saturating_sub(1);
    let a_y1 = ay.saturating_sub(1);
    let a_x2 = ax.saturating_add(aw);
    let a_y2 = ay.saturating_add(ah);
    let b_x1 = bx;
    let b_y1 = by;
    let b_x2 = bx.saturating_add(bw.saturating_sub(1));
    let b_y2 = by.saturating_add(bh.saturating_sub(1));
    a_x1 <= b_x2 && b_x1 <= a_x2 && a_y1 <= b_y2 && b_y1 <= a_y2
}

fn spawn_mobile(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    job: &Job,
    side: u8,
) -> Result<u32, &'static str> {
    let techno = rules.get(&job.type_id).ok_or("invalid_type")?;
    let anchor = find_factory_anchor(b, meta, rules, techno, side).unwrap_or((0, 0));
    spawn_named_near(b, rules, meta, next_id, &job.type_id, anchor, side).ok_or("cannot_place")
}

fn spawn_named_near(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    type_id: &str,
    (x, y): (i32, i32),
    side: u8,
) -> Option<u32> {
    let techno = rules.get(type_id)?;
    if !advance_next_id(b, meta, next_id) {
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
    if !b.reinforce_as(unit, techno.mobility) {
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
    let _ = configure_techno(b, id, techno);
    *next_id = next_id.saturating_add(1);
    Some(id)
}

fn find_factory_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    product: &Techno,
    side: u8,
) -> Option<(i32, i32)> {
    let need = match product.kind {
        KIND_INFANTRY => FACTORY_INFANTRY,
        KIND_VEHICLE => FACTORY_UNIT,
        _ => FACTORY_BUILDING,
    };
    let mut best: Option<(u32, i32, i32)> = None;
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let tid = meta.get(&unit.id)?.type_id.as_deref()?;
        let techno = rules.get(tid)?;
        if !eq_id(&techno.factory, need) {
            continue;
        }
        match best {
            Some((id, _, _)) if unit.id >= id => {}
            _ => best = Some((unit.id, unit.x, unit.y)),
        }
    }
    best.map(|(_, x, y)| (x, y))
}

fn eq_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::UnitSpec;

    const SIDE_PLAYER: u8 = 0;

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> crate::rules::Sections {
        let mut map = crate::rules::Sections::new();
        for (name, pairs) in entries {
            map.insert(
                (*name).to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    fn allied_rules() -> Rules {
        Rules::new(&sections(&[
            (
                "General",
                &[
                    ("HarvesterUnit", "CMIN"),
                    ("HarvestersPerRefinery", "2,2,1"),
                    ("AISlaveMinerNumber", "4,3,2"),
                ],
            ),
            ("AI", &[("BuildRefinery", "GAREFN")]),
            (
                "BuildingTypes",
                &[
                    ("0", "GACNST"),
                    ("1", "GAPOWR"),
                    ("2", "GAPILE"),
                    ("3", "GAREFN"),
                    ("4", "GAWEAP"),
                ],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            ("VehicleTypes", &[("0", "MTNK"), ("1", "CMIN")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Power", "0"),
                    ("Factory", "BuildingType"),
                    ("ConstructionYard", "yes"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Prerequisite", "GACNST"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("Refinery", "yes"),
                    ("ResourceDestination", "yes"),
                    ("FreeUnit", "CMIN"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-30"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Cost", "200"),
                    ("Speed", "4"),
                    ("Sight", "5"),
                    ("Prerequisite", "BARRACKS"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Speed", "6"),
                    ("Sight", "6"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("Harvester", "yes"),
                    ("ResourceGatherer", "yes"),
                    ("Prerequisite", "PROC"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
        ]))
    }

    fn soviet_rules() -> Rules {
        Rules::new(&sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "NACNST"),
                    ("1", "NAPOWR"),
                    ("2", "NAHAND"),
                    ("3", "NAREFN"),
                    ("4", "NAWEAP"),
                ],
            ),
            ("InfantryTypes", &[("0", "E2")]),
            ("VehicleTypes", &[("0", "HTNK"), ("1", "HARV")]),
            (
                "NACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Factory", "BuildingType"),
                    ("ConstructionYard", "yes"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "NAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "600"),
                    ("Power", "150"),
                    ("Prerequisite", "NACNST"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "NAHAND",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "NAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("Refinery", "yes"),
                    ("FreeUnit", "HARV"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "NAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-30"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "E2",
                &[
                    ("Strength", "125"),
                    ("Cost", "100"),
                    ("Speed", "4"),
                    ("Sight", "5"),
                    ("Prerequisite", "BARRACKS"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "HTNK",
                &[
                    ("Strength", "400"),
                    ("Cost", "900"),
                    ("Speed", "4"),
                    ("Sight", "6"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "HARV",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("Harvester", "yes"),
                    ("Prerequisite", "PROC"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "1"),
                ],
            ),
        ]))
    }

    fn skirmish_with_yards(
        enemy_yard: &str,
        enemy_hp: i32,
    ) -> (Battle, HashMap<u32, UnitMeta>, u32) {
        // Distant player presence keeps the skirmish from auto-resolving.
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
                side: SIDE_ENEMY,
                x: 2,
                y: 2,
                hp: enemy_hp,
                kind: KIND_BUILDING,
            },
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        b.set_economy(10_000);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some(enemy_yard.into()),
                max_hp: Some(enemy_hp),
                sight: Some(4),
            },
        );
        let _ = b.reserve_structure(1, 4, 4);
        let _ = b.reserve_structure(2, 4, 4);
        (b, meta, 3)
    }

    fn seed_side_building(
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        tid: &str,
        (x, y): (i32, i32),
        side: u8,
    ) {
        let techno = rules.get(tid).unwrap();
        let (w, h) = techno_foundation(techno);
        if !advance_next_id(b, meta, next_id) {
            panic!("unit_cap");
        }
        let id = *next_id;
        let unit = Unit {
            id,
            side,
            x,
            y,
            hp: techno.strength.max(1),
            kind: KIND_BUILDING,
        };
        assert!(b.reinforce_as(unit, 0));
        assert!(b.reserve_structure(id, w, h));
        meta.insert(
            id,
            UnitMeta {
                type_id: Some(techno.id.clone()),
                max_hp: Some(techno.strength),
                sight: Some(techno.sight),
            },
        );
        let _ = configure_techno(b, id, techno);
        *next_id = next_id.saturating_add(1);
    }

    fn seed_enemy_building(
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        tid: &str,
        (x, y): (i32, i32),
    ) {
        seed_side_building(b, rules, meta, next_id, tid, (x, y), SIDE_ENEMY);
    }

    fn drive(
        ai: &mut Opponent,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        frames: u32,
    ) {
        for _ in 0..frames {
            ai.tick(b, rules, meta, next_id, 0);
        }
    }

    fn enemy_has(meta: &HashMap<u32, UnitMeta>, b: &Battle, tid: &str) -> bool {
        b.units().iter().any(|u| {
            u.side == SIDE_ENEMY
                && u.hp > 0
                && meta
                    .get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|t| eq_id(t, tid))
        })
    }

    #[test]
    fn builds_core_chain_free_miner_and_spends_own_credits() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        let player_credits = b.credits();
        let mut ai = Opponent::new(10_000);

        // Enough frames for power → refinery (with free CMIN) → barracks → war factory.
        drive(&mut ai, &mut b, &rules, &mut meta, &mut next_id, 8_000);

        assert!(enemy_has(&meta, &b, "GAPOWR"));
        assert!(enemy_has(&meta, &b, "GAREFN"));
        assert!(enemy_has(&meta, &b, "GAPILE"));
        assert!(enemy_has(&meta, &b, "GAWEAP"));
        assert!(
            enemy_has(&meta, &b, "CMIN"),
            "refinery must grant the faction free miner"
        );
        // Player ledger untouched; AI spent at least power+refinery+barracks+weap.
        assert_eq!(b.credits(), player_credits);
        assert!(ai.credits < 10_000 - 800 - 2000);
        assert_eq!(ai.faction, 0);
    }

    fn allied_free_unit_buildup_rules() -> Rules {
        Rules::new(&sections(&[
            (
                "General",
                &[("HarvesterUnit", "CMIN"), ("BuildupTime", ".06")],
            ),
            ("AI", &[("BuildRefinery", "GAREFN")]),
            (
                "BuildingTypes",
                &[
                    ("0", "GACNST"),
                    ("1", "GAPOWR"),
                    ("2", "GAPILE"),
                    ("3", "GAREFN"),
                    ("4", "GAWEAP"),
                ],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            ("VehicleTypes", &[("0", "MTNK"), ("1", "CMIN")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Factory", "BuildingType"),
                    ("ConstructionYard", "yes"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Prerequisite", "GACNST"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "GAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Prerequisite", "POWER"),
                    ("Refinery", "yes"),
                    ("FreeUnit", "CMIN"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Cost", "200"),
                    ("Prerequisite", "BARRACKS"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Harvester", "yes"),
                    ("Prerequisite", "PROC"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
        ]))
    }

    #[test]
    fn free_unit_ai_buildup_waits_then_grants_once_with_battle_ticks() {
        let rules = allied_free_unit_buildup_rules();
        assert!(rules.buildup_ticks > 0);
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        b.set_campaign(true);
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAPOWR", (6, 2));
        let mut ai = Opponent::new(10_000);
        ai.refresh(&b, &rules, &meta);
        assert!(ai.try_start(&rules, "GAREFN"));
        // Same ai.tick that sets ready also try_places and clears the job — observe place.
        let place_budget = ai
            .job
            .as_ref()
            .map(|j| j.remaining.saturating_add(16))
            .unwrap_or(16);
        for _ in 0..place_budget {
            if enemy_has(&meta, &b, "GAREFN") {
                break;
            }
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
        }
        assert!(enemy_has(&meta, &b, "GAREFN"));
        let refn = b
            .units()
            .iter()
            .find(|u| {
                u.side == SIDE_ENEMY
                    && meta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "GAREFN"))
            })
            .map(|u| u.id)
            .unwrap();
        assert!(
            b.buildup(refn).is_some(),
            "new building must still be in buildup"
        );
        assert!(
            !enemy_has(&meta, &b, "CMIN"),
            "AI must not grant during buildup"
        );
        let wait = rules.buildup_ticks.saturating_add(2);
        for _ in 0..wait {
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
        }
        assert!(enemy_has(&meta, &b, "CMIN"), "AI FreeUnit after ready");
        let miners = b
            .units()
            .iter()
            .filter(|u| {
                u.side == SIDE_ENEMY
                    && meta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "CMIN"))
            })
            .count();
        assert_eq!(miners, 1);
    }

    #[test]
    fn free_unit_ai_capture_to_player_spawns_for_player_not_ai_bag() {
        let rules = allied_free_unit_buildup_rules();
        assert!(rules.buildup_ticks > 0);
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        b.set_campaign(true);
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAPOWR", (6, 2));
        let mut ai = Opponent::new(10_000);
        ai.refresh(&b, &rules, &meta);
        assert!(ai.try_start(&rules, "GAREFN"));
        // Same ai.tick that sets ready also try_places and clears the job — observe place.
        let place_budget = ai
            .job
            .as_ref()
            .map(|j| j.remaining.saturating_add(16))
            .unwrap_or(16);
        for _ in 0..place_budget {
            if enemy_has(&meta, &b, "GAREFN") {
                break;
            }
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
        }
        assert!(enemy_has(&meta, &b, "GAREFN"));
        let refn = b
            .units()
            .iter()
            .find(|u| {
                u.side == SIDE_ENEMY
                    && meta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "GAREFN"))
            })
            .map(|u| u.id)
            .expect("AI refinery");
        assert!(
            b.buildup(refn).is_some(),
            "new building must still be in buildup"
        );
        assert!(
            !enemy_has(&meta, &b, "CMIN"),
            "AI must not grant during buildup"
        );
        assert!(ai.pending_free.contains(&refn));
        // Capture to player during buildup.
        assert!(b.scenario_transfer(&[refn], SIDE_PLAYER).contains(&refn));
        let player_before = b.credits();
        let ai_before = ai.credits;
        // Post-capture: session-style b.tick + sweep_pending_into only.
        // Full ai.tick would plan every PLAN_INTERVAL and re-buy the lost GAREFN.
        let wait = rules.buildup_ticks.saturating_add(2);
        let mut income = [0u32; 256];
        let mut granted = false;
        for _ in 0..wait {
            if b.buildup(refn).is_some() {
                assert!(
                    !b.units().iter().any(|u| {
                        meta.get(&u.id)
                            .and_then(|m| m.type_id.as_deref())
                            .is_some_and(|t| eq_id(t, "CMIN"))
                    }),
                    "no FreeUnit before buildup complete"
                );
                assert!(ai.pending_free.contains(&refn));
            }
            b.tick();
            ai.sweep_pending_into(&mut b, &rules, &mut meta, &mut next_id, &mut income);
            if !granted
                && b.units().iter().any(|u| {
                    meta.get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "CMIN"))
                })
            {
                granted = true;
                assert!(b.buildup(refn).is_none(), "grant only after Ready");
            }
        }
        assert!(granted, "FreeUnit after AI→player capture");
        let miner = b
            .units()
            .iter()
            .find(|u| {
                meta.get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|t| eq_id(t, "CMIN"))
            })
            .expect("FreeUnit after AI→player capture");
        assert_eq!(miner.side, SIDE_PLAYER, "spawn follows player owner");
        assert_eq!(b.credits(), player_before, "success path does not refund");
        assert_eq!(ai.credits, ai_before, "AI bag untouched on success");
        assert_eq!(
            income[usize::from(SIDE_PLAYER)],
            0,
            "player side income no refund"
        );
        assert_eq!(
            income[usize::from(SIDE_ENEMY)],
            0,
            "AI side income no refund"
        );
        assert!(ai.pending_free.is_empty());
        let miners = b
            .units()
            .iter()
            .filter(|u| {
                meta.get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|t| eq_id(t, "CMIN"))
            })
            .count();
        assert_eq!(miners, 1, "transfer + complete grants once");
    }

    /// A starts FreeUnit buildup; ownership moves to B before Ready; sealed ring refunds
    /// Soylent to B via side income. Covers receiver before/after A in the seat list,
    /// no double pay on repeat sweep+tick, and A/player never receive the refund.
    #[test]
    fn free_unit_ai_a_to_b_blocked_refund_via_sides_order_independent() {
        const SIDE_A: u8 = 1;
        const SIDE_B: u8 = 2;
        let rules = Rules::new(&sections(&[
            ("General", &[("BuildupTime", ".06")]),
            ("BuildingTypes", &[("0", "TINY")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            (
                "TINY",
                &[
                    ("Strength", "800"),
                    ("Cost", "100"),
                    ("FreeUnit", "CMIN"),
                    ("Foundation", "1x1"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "240"),
                    ("Cost", "1400"),
                    ("Soylent", "555"),
                    ("Harvester", "yes"),
                ],
            ),
        ]));
        assert!(rules.buildup_ticks > 0);

        for b_before_a in [false, true] {
            // Seal every ring cell around 1×1 at (1,1).
            let mut units = vec![Unit {
                id: 1,
                side: SIDE_A,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BUILDING,
            }];
            let mut uid = 2u32;
            for y in 0..3 {
                for x in 0..3 {
                    if x == 1 && y == 1 {
                        continue;
                    }
                    units.push(Unit {
                        id: uid,
                        side: SIDE_A,
                        x,
                        y,
                        hp: 100,
                        kind: KIND_INFANTRY,
                    });
                    uid += 1;
                }
            }
            let mut b = Battle::new(3, 3, units, vec![false; 9]);
            b.set_economy(5_000);
            b.set_campaign(true);
            let mut meta = HashMap::new();
            meta.insert(
                1,
                UnitMeta {
                    type_id: Some("TINY".into()),
                    max_hp: Some(800),
                    sight: Some(1),
                },
            );
            assert!(b.reserve_structure(1, 1, 1));
            assert!(b.begin_buildup(1, rules.buildup_ticks));

            let mut a = Opponent::for_side(1_000, SIDE_A, 2);
            let mut c = Opponent::for_side(2_000, SIDE_B, 2);
            a.pending_free.push(1);
            // Ownership flips to B while still in A's pending queue.
            assert!(b.scenario_transfer(&[1], SIDE_B).contains(&1));
            assert_eq!(live_unit(&b, 1).map(|u| u.side), Some(SIDE_B));

            let player_before = b.credits();
            let a_before = a.credits;
            let b_before = c.credits;
            let mut next_id = uid;
            let wait = rules.buildup_ticks.saturating_add(2);
            for _ in 0..wait {
                b.tick();
            }
            assert!(b.buildup(1).is_none(), "buildup must finish");

            // Session order: sweep every pending queue into side income, then claim+tick.
            let mut income = [0u32; 256];
            if b_before_a {
                c.sweep_pending_into(&mut b, &rules, &mut meta, &mut next_id, &mut income);
                a.sweep_pending_into(&mut b, &rules, &mut meta, &mut next_id, &mut income);
            } else {
                a.sweep_pending_into(&mut b, &rules, &mut meta, &mut next_id, &mut income);
                c.sweep_pending_into(&mut b, &rules, &mut meta, &mut next_id, &mut income);
            }
            assert_eq!(income[usize::from(SIDE_B)], 555, "refund follows B owner");
            assert_eq!(income[usize::from(SIDE_A)], 0, "A must not receive");
            assert_eq!(b.credits(), player_before, "player ledger untouched");

            if b_before_a {
                let gained_b = income[usize::from(SIDE_B)];
                c.tick(&mut b, &rules, &mut meta, &mut next_id, gained_b);
                let gained_a = income[usize::from(SIDE_A)];
                a.tick(&mut b, &rules, &mut meta, &mut next_id, gained_a);
            } else {
                let gained_a = income[usize::from(SIDE_A)];
                a.tick(&mut b, &rules, &mut meta, &mut next_id, gained_a);
                let gained_b = income[usize::from(SIDE_B)];
                c.tick(&mut b, &rules, &mut meta, &mut next_id, gained_b);
            }
            assert_eq!(a.credits, a_before, "original holder must not gain");
            assert_eq!(c.credits, b_before + 555, "B receives Soylent refund");
            assert_eq!(b.credits(), player_before);
            assert!(a.pending_free.is_empty());

            // Repeat sweep+tick: no second refund.
            let mut income2 = [0u32; 256];
            a.sweep_pending_into(&mut b, &rules, &mut meta, &mut next_id, &mut income2);
            c.sweep_pending_into(&mut b, &rules, &mut meta, &mut next_id, &mut income2);
            assert_eq!(income2[usize::from(SIDE_B)], 0);
            assert_eq!(income2[usize::from(SIDE_A)], 0);
            let a_mid = a.credits;
            let b_mid = c.credits;
            a.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
            c.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
            assert_eq!(a.credits, a_mid);
            assert_eq!(c.credits, b_mid);
            assert_eq!(b.credits(), player_before);
        }
    }

    /// Original holder skipped (defeated seat): pending still on A, owner is B —
    /// session-style sides sweep still pays B without ticking A.
    #[test]
    fn free_unit_ai_a_defeated_pending_refunds_b_via_sides_without_a_tick() {
        const SIDE_A: u8 = 1;
        const SIDE_B: u8 = 2;
        let rules = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "TINY")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            (
                "TINY",
                &[
                    ("Strength", "800"),
                    ("Cost", "100"),
                    ("FreeUnit", "CMIN"),
                    ("Foundation", "1x1"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "240"),
                    ("Cost", "1400"),
                    ("Soylent", "321"),
                    ("Harvester", "yes"),
                ],
            ),
        ]));
        let mut units = vec![Unit {
            id: 1,
            side: SIDE_A,
            x: 1,
            y: 1,
            hp: 800,
            kind: KIND_BUILDING,
        }];
        let mut uid = 2u32;
        for y in 0..3 {
            for x in 0..3 {
                if x == 1 && y == 1 {
                    continue;
                }
                units.push(Unit {
                    id: uid,
                    side: SIDE_A,
                    x,
                    y,
                    hp: 100,
                    kind: KIND_INFANTRY,
                });
                uid += 1;
            }
        }
        let mut b = Battle::new(3, 3, units, vec![false; 9]);
        b.set_economy(4_000);
        b.set_campaign(true);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("TINY".into()),
                max_hp: Some(800),
                sight: Some(1),
            },
        );
        assert!(b.reserve_structure(1, 1, 1));
        let mut a = Opponent::for_side(500, SIDE_A, 2);
        let mut c = Opponent::for_side(800, SIDE_B, 2);
        a.pending_free.push(1);
        assert!(b.scenario_transfer(&[1], SIDE_B).contains(&1));
        let player_before = b.credits();
        let a_before = a.credits;
        let mut next_id = uid;
        let mut income = [0u32; 256];
        // Defeated A is not ticked; only its pending queue is swept.
        a.sweep_pending_into(&mut b, &rules, &mut meta, &mut next_id, &mut income);
        assert_eq!(income[usize::from(SIDE_B)], 321);
        assert_eq!(income[usize::from(SIDE_A)], 0);
        c.tick(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            income[usize::from(SIDE_B)],
        );
        assert_eq!(a.credits, a_before, "defeated A bag untouched");
        assert_eq!(c.credits, 800 + 321);
        assert_eq!(b.credits(), player_before);
        assert!(a.pending_free.is_empty());
    }

    #[test]
    fn repairs_missing_barracks_before_army_and_rejects_ghost_without_yard() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        // Seed power + refinery + war factory; barracks deliberately missing.
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAPOWR", (6, 2));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAREFN", (6, 5));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAWEAP", (10, 2));

        let mut ai = Opponent::new(5_000);
        drive(&mut ai, &mut b, &rules, &mut meta, &mut next_id, 2_000);
        assert!(
            enemy_has(&meta, &b, "GAPILE"),
            "missing barracks must be rebuilt before army spam"
        );

        // Ghost path: no construction yard and no BuildingType factory → no new structures.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 20,
                y: 20,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 2,
                y: 2,
                hp: 500,
                kind: KIND_BUILDING,
            },
        ];
        let mut ghost = Battle::new(24, 24, units, vec![false; 576]);
        ghost.set_economy(10_000);
        let mut gmeta = HashMap::new();
        gmeta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        // Enemy building is a barracks only — not a construction yard.
        gmeta.insert(
            2,
            UnitMeta {
                type_id: Some("GAPILE".into()),
                max_hp: Some(500),
                sight: Some(4),
            },
        );
        let _ = ghost.reserve_structure(1, 4, 4);
        let _ = ghost.reserve_structure(2, 2, 2);
        let before = ghost
            .units()
            .iter()
            .filter(|u| u.side == SIDE_ENEMY)
            .count();
        let mut gai = Opponent::new(10_000);
        let mut gid = 3u32;
        drive(&mut gai, &mut ghost, &rules, &mut gmeta, &mut gid, 500);
        let after = ghost
            .units()
            .iter()
            .filter(|u| u.side == SIDE_ENEMY)
            .count();
        assert_eq!(
            before, after,
            "without a yard, AI must not ghost-produce structures"
        );
        assert_eq!(
            gai.credits, 10_000,
            "no spend without a legal structure job"
        );
        assert!(gai.job.is_none());
    }

    fn seed_allied_army_base(
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        seed_enemy_building(b, rules, meta, next_id, "GAPOWR", (6, 2));
        seed_enemy_building(b, rules, meta, next_id, "GAREFN", (6, 5));
        seed_enemy_building(b, rules, meta, next_id, "GAPILE", (10, 2));
        seed_enemy_building(b, rules, meta, next_id, "GAWEAP", (10, 5));
    }

    #[test]
    fn continues_waves_after_first_batch_and_replaces_lost_miner() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next_id);
        // No free CMIN seeded: AI must buy a replacement before tanks when funds allow.
        let mut ai = Opponent::new(12_000);
        drive(&mut ai, &mut b, &rules, &mut meta, &mut next_id, 6_000);

        let combat = count_army(&b, &rules, &meta, SIDE_ENEMY);
        assert!(
            combat > WAVE_INF + WAVE_VEH,
            "after one 3+2 wave, counters must reset so later batches keep growing (got {combat})"
        );
        assert!(
            enemy_has(&meta, &b, "CMIN"),
            "missing miner must be rebuilt from the war factory when affordable"
        );
        // Army soft-cap must hold even with surplus credits.
        assert!(combat <= MAX_ARMY);
        assert!(ai.credits < 12_000);
    }

    #[test]
    fn income_funds_past_first_wave_dry_budget_does_not_overspend() {
        let rules = allied_rules();
        // One full batch: 3×E1(200) + 2×MTNK(700). Dry start covers that only.
        let wave_cost = WAVE_INF * 200 + WAVE_VEH * 700;
        let frames = 6_000u32;

        // Dry: no ore income — field at most the opening 3+2, never invent credits.
        let (mut dry_b, mut dry_meta, mut dry_id) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut dry_b, &rules, &mut dry_meta, &mut dry_id);
        let dry_hid = spawn_named_near(
            &mut dry_b,
            &rules,
            &mut dry_meta,
            &mut dry_id,
            "CMIN",
            (6, 5),
            SIDE_ENEMY,
        )
        .expect("miner");
        dry_b.set_worker(dry_hid, true);
        let mut dry_ai = Opponent::new(wave_cost);
        drive(
            &mut dry_ai,
            &mut dry_b,
            &rules,
            &mut dry_meta,
            &mut dry_id,
            frames,
        );
        let dry_combat = count_army(&dry_b, &rules, &dry_meta, SIDE_ENEMY);
        assert!(
            dry_combat <= WAVE_INF + WAVE_VEH,
            "without income must not exceed one 3+2 wave (got {dry_combat})"
        );
        assert_eq!(
            dry_combat,
            WAVE_INF + WAVE_VEH,
            "exact wave budget should complete the first batch"
        );
        assert!(
            dry_ai.credits <= wave_cost,
            "dry opponent must not invent credits"
        );
        assert_eq!(
            dry_b.credits(),
            10_000,
            "player ledger untouched on dry path"
        );

        // Wet: same opening funds plus a steady income drip (sufficient ore unload).
        let (mut wet_b, mut wet_meta, mut wet_id) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut wet_b, &rules, &mut wet_meta, &mut wet_id);
        let wet_hid = spawn_named_near(
            &mut wet_b,
            &rules,
            &mut wet_meta,
            &mut wet_id,
            "CMIN",
            (6, 5),
            SIDE_ENEMY,
        )
        .expect("miner");
        wet_b.set_worker(wet_hid, true);
        let mut wet_ai = Opponent::new(wave_cost);
        for _ in 0..frames {
            // 1 credit / frame over 6k frames funds further waves past the first batch.
            wet_ai.tick(&mut wet_b, &rules, &mut wet_meta, &mut wet_id, 1);
        }
        let wet_combat = count_army(&wet_b, &rules, &wet_meta, SIDE_ENEMY);
        assert!(
            wet_combat > WAVE_INF + WAVE_VEH,
            "with income must continue past the first 3 infantry + 2 vehicles (got {wet_combat})"
        );
        assert!(wet_combat <= MAX_ARMY);
        assert_eq!(
            wet_b.credits(),
            10_000,
            "player ledger untouched on wet path"
        );
        assert!(
            wet_ai.credits < wave_cost.saturating_add(frames),
            "income is spent on production rather than hoarded unused"
        );
    }

    #[test]
    fn broke_budget_sends_partial_wave_without_inventing_credits() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next_id);
        // Seed a miner so production skips replenishment and burns the tiny budget on E1.
        let hid = spawn_named_near(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            "CMIN",
            (6, 5),
            SIDE_ENEMY,
        )
        .expect("miner");
        b.set_worker(hid, true);

        // Two riflemen only (200 each); cannot afford a third E1 or any MTNK.
        let start = 400u32;
        let mut ai = Opponent::new(start);
        drive(&mut ai, &mut b, &rules, &mut meta, &mut next_id, 3_000);

        let e1 = b
            .units()
            .iter()
            .filter(|u| {
                u.side == SIDE_ENEMY
                    && u.hp > 0
                    && meta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "E1"))
            })
            .count();
        let tanks = b
            .units()
            .iter()
            .filter(|u| {
                u.side == SIDE_ENEMY
                    && u.hp > 0
                    && meta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "MTNK"))
            })
            .count();
        assert!(
            e1 >= 1,
            "partial infantry wave must still train while funded"
        );
        assert!(e1 <= 2, "must not overspend beyond the broke budget");
        assert_eq!(tanks, 0, "no tanks without ore / extra credits");
        assert!(
            ai.credits <= start,
            "opponent must never invent credits (start={start}, now={})",
            ai.credits
        );
        assert_eq!(
            b.credits(),
            10_000,
            "player ledger stays untouched under a broke enemy"
        );
        // Counters reset after the partial send so a later income drip can start a fresh batch.
        assert_eq!(ai.produced_inf, 0);
        assert_eq!(ai.produced_veh, 0);
        assert!(ai.job.is_none());
    }

    #[test]
    fn soviet_yard_selects_faction_and_cancels_orphaned_structure_job() {
        let rules = soviet_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("NACNST", 1000);
        let mut ai = Opponent::new(10_000);
        // First plan should detect Soviet from NACNST and start NAPOWR.
        ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
        assert_eq!(ai.faction, 1);
        assert_eq!(ai.job.as_ref().map(|j| j.type_id.as_str()), Some("NAPOWR"));
        let job_cost = ai.job.as_ref().unwrap().cost;
        let credits_after_start = ai.credits;

        // Kill the yard with a scripted player shot so BuildingType disappears.
        let aid = next_id;
        let attacker = Unit {
            id: aid,
            side: SIDE_PLAYER,
            x: 6,
            y: 2,
            hp: 500,
            kind: KIND_VEHICLE,
        };
        assert!(b.reinforce_as(attacker, 0));
        next_id = next_id.saturating_add(1);
        meta.insert(
            aid,
            UnitMeta {
                type_id: Some("MTNK".into()),
                max_hp: Some(500),
                sight: Some(6),
            },
        );
        let _ = b.configure(
            aid,
            UnitSpec {
                max_hp: 500,
                range_256: 50_000,
                damage: 5_000,
                rof: 1,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                targets: 3,
                secondary: None,
            },
        );
        b.attack(&[aid], 2);
        for _ in 0..30 {
            b.tick();
            if b.units()
                .iter()
                .find(|u| u.id == 2)
                .map(|u| u.hp)
                .unwrap_or(0)
                <= 0
            {
                break;
            }
        }
        assert!(
            b.units()
                .iter()
                .find(|u| u.id == 2)
                .map(|u| u.hp <= 0)
                .unwrap_or(true),
            "yard must be destroyed for orphan test"
        );

        // Next AI tick must refund the orphaned structure job (no ghost completion).
        ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
        assert!(ai.job.is_none());
        assert_eq!(ai.credits, credits_after_start.saturating_add(job_cost));
        assert!(!enemy_has(&meta, &b, "NAPOWR"));
    }

    fn side_has(meta: &HashMap<u32, UnitMeta>, b: &Battle, side: u8, tid: &str) -> bool {
        b.units().iter().any(|u| {
            u.side == side
                && u.hp > 0
                && meta
                    .get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|t| eq_id(t, tid))
        })
    }

    fn dual_ai_field(
        allied: &Rules,
        soviet: &Rules,
    ) -> (Battle, HashMap<u32, UnitMeta>, u32, Opponent, Opponent) {
        const SIDE_B: u8 = 4;
        // Player + two CPU yards far apart so both can expand without auto-resolving.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 30,
                y: 30,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 2,
                y: 2,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 3,
                side: SIDE_B,
                x: 18,
                y: 2,
                hp: 1000,
                kind: KIND_BUILDING,
            },
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        b.set_economy(10_000);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (SIDE_B, 0)]));
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        meta.insert(
            3,
            UnitMeta {
                type_id: Some("NACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        let _ = b.reserve_structure(1, 4, 4);
        let _ = b.reserve_structure(2, 4, 4);
        let _ = b.reserve_structure(3, 4, 4);
        let mut next_id = 4u32;
        // Side 1: full allied production base (no barracks → must rebuild own, not borrow #4).
        seed_side_building(&mut b, allied, &mut meta, &mut next_id, "GAPOWR", (6, 2), 1);
        seed_side_building(&mut b, allied, &mut meta, &mut next_id, "GAREFN", (6, 5), 1);
        seed_side_building(
            &mut b,
            allied,
            &mut meta,
            &mut next_id,
            "GAWEAP",
            (10, 2),
            1,
        );
        // Side 4: soviet power + barracks only — war factory belongs to the other AI.
        seed_side_building(
            &mut b,
            soviet,
            &mut meta,
            &mut next_id,
            "NAPOWR",
            (22, 2),
            SIDE_B,
        );
        seed_side_building(
            &mut b,
            soviet,
            &mut meta,
            &mut next_id,
            "NAHAND",
            (22, 5),
            SIDE_B,
        );

        let a = Opponent::for_side(5_000, 1, 2);
        let c = Opponent::for_side(5_000, SIDE_B, 2);
        (b, meta, next_id, a, c)
    }

    #[test]
    fn for_side_matches_new_and_reports_side() {
        let legacy = Opponent::new(1_234);
        let wrapped = Opponent::for_side(1_234, SIDE_ENEMY, 2);
        assert_eq!(legacy.side(), SIDE_ENEMY);
        assert_eq!(wrapped.side(), SIDE_ENEMY);
        assert_eq!(legacy.credits, wrapped.credits);
        assert_eq!(legacy.level, wrapped.level);
        assert_eq!(legacy.ticks_since_plan, wrapped.ticks_since_plan);
        assert_eq!(Opponent::for_side(0, 4, 1).side(), 4);
        assert_eq!(Opponent::for_side(0, 4, 1).level, 1);
        assert_eq!(Opponent::for_side(0, 4, 9).level, 2);
    }

    #[test]
    fn two_ais_separate_budgets_and_cannot_borrow_foreign_factory() {
        let allied = allied_rules();
        let soviet = soviet_rules();
        let (mut b, mut meta, mut next_id, mut a, mut c) = dual_ai_field(&allied, &soviet);
        let start_a = a.credits;
        let start_c = c.credits;

        // Side 1 has weap but no barracks → rebuilds GAPILE from own yard, not side 4 barracks.
        drive(&mut a, &mut b, &allied, &mut meta, &mut next_id, 2_500);
        assert!(
            side_has(&meta, &b, 1, "GAPILE"),
            "side 1 must rebuild its own barracks"
        );
        assert!(
            !side_has(&meta, &b, 4, "GAPILE"),
            "allied barracks must not appear under the soviet seat"
        );
        assert!(a.credits < start_a);
        // Separate ledgers: A spend never moves C credits (assert before C spends its own).
        assert_eq!(c.credits, start_c);

        // A and C may both reach 0 after their own spends — compare ledgers across drives,
        // not final equality. Record A before C runs; C must not touch A's balance.
        let a_before_c = a.credits;
        let side4_htnk = |meta: &HashMap<u32, UnitMeta>, b: &Battle| {
            b.units()
                .iter()
                .filter(|u| {
                    u.side == 4
                        && u.hp > 0
                        && meta
                            .get(&u.id)
                            .and_then(|m| m.type_id.as_deref())
                            .is_some_and(|t| eq_id(t, "HTNK"))
                })
                .count()
        };
        // Side 4 has barracks but no war factory — reject HTNK while lacking own NAWEAP.
        for _ in 0..2_500 {
            let tanks_before = side4_htnk(&meta, &b);
            c.tick(&mut b, &soviet, &mut meta, &mut next_id, 0);
            if !side_has(&meta, &b, 4, "NAWEAP") {
                assert_eq!(
                    tanks_before,
                    side4_htnk(&meta, &b),
                    "side 4 must not borrow the other AI war factory"
                );
            }
        }
        assert_eq!(
            a.credits, a_before_c,
            "driving C must leave A's ledger unchanged"
        );
        assert!(c.credits < start_c, "side 4 must spend from its own ledger");
    }

    #[test]
    fn two_ais_same_or_different_faction_and_spawn_own_side() {
        let allied = allied_rules();
        let soviet = soviet_rules();
        // Different countries via yards in dual_ai_field.
        let (mut b, mut meta, mut next_id, mut a, mut c) = dual_ai_field(&allied, &soviet);
        a.tick(&mut b, &allied, &mut meta, &mut next_id, 0);
        c.tick(&mut b, &soviet, &mut meta, &mut next_id, 0);
        assert_eq!(a.faction, 0, "GACNST → allied");
        assert_eq!(c.faction, 1, "NACNST → soviet");

        // Same country: second CPU also uses an allied yard.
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
                x: 2,
                y: 2,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 3,
                side: 4,
                x: 16,
                y: 2,
                hp: 1000,
                kind: KIND_BUILDING,
            },
        ];
        let mut same = Battle::new(32, 32, units, vec![false; 1024]);
        same.set_economy(10_000);
        assert!(same.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        let mut smeta = HashMap::new();
        smeta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        smeta.insert(
            2,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        smeta.insert(
            3,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        let _ = same.reserve_structure(1, 4, 4);
        let _ = same.reserve_structure(2, 4, 4);
        let _ = same.reserve_structure(3, 4, 4);
        let mut sid = 4u32;
        seed_side_building(
            &mut same,
            &allied,
            &mut smeta,
            &mut sid,
            "GAPOWR",
            (6, 2),
            1,
        );
        seed_side_building(
            &mut same,
            &allied,
            &mut smeta,
            &mut sid,
            "GAREFN",
            (6, 5),
            1,
        );
        seed_side_building(
            &mut same,
            &allied,
            &mut smeta,
            &mut sid,
            "GAPILE",
            (10, 2),
            1,
        );
        seed_side_building(
            &mut same,
            &allied,
            &mut smeta,
            &mut sid,
            "GAWEAP",
            (10, 5),
            1,
        );
        seed_side_building(
            &mut same,
            &allied,
            &mut smeta,
            &mut sid,
            "GAPOWR",
            (20, 2),
            4,
        );
        seed_side_building(
            &mut same,
            &allied,
            &mut smeta,
            &mut sid,
            "GAREFN",
            (20, 5),
            4,
        );
        seed_side_building(
            &mut same,
            &allied,
            &mut smeta,
            &mut sid,
            "GAPILE",
            (24, 2),
            4,
        );
        seed_side_building(
            &mut same,
            &allied,
            &mut smeta,
            &mut sid,
            "GAWEAP",
            (24, 5),
            4,
        );
        let hid1 = spawn_named_near(&mut same, &allied, &mut smeta, &mut sid, "CMIN", (6, 5), 1)
            .expect("miner1");
        let hid4 = spawn_named_near(&mut same, &allied, &mut smeta, &mut sid, "CMIN", (20, 5), 4)
            .expect("miner4");
        same.set_worker(hid1, true);
        same.set_worker(hid4, true);

        let mut a2 = Opponent::for_side(4_000, 1, 2);
        let mut c2 = Opponent::for_side(4_000, 4, 2);
        a2.tick(&mut same, &allied, &mut smeta, &mut sid, 0);
        c2.tick(&mut same, &allied, &mut smeta, &mut sid, 0);
        assert_eq!(a2.faction, 0);
        assert_eq!(c2.faction, 0);

        drive(&mut a2, &mut same, &allied, &mut smeta, &mut sid, 3_000);
        drive(&mut c2, &mut same, &allied, &mut smeta, &mut sid, 3_000);
        let e1_side1 = same
            .units()
            .iter()
            .filter(|u| {
                u.side == 1
                    && u.hp > 0
                    && smeta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "E1"))
            })
            .count();
        let e1_side4 = same
            .units()
            .iter()
            .filter(|u| {
                u.side == 4
                    && u.hp > 0
                    && smeta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "E1"))
            })
            .count();
        assert!(e1_side1 >= 1, "side 1 must own its trained infantry");
        assert!(e1_side4 >= 1, "side 4 must own its trained infantry");
        assert!(
            !same.units().iter().any(|u| {
                u.hp > 0
                    && smeta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "E1"))
                    && u.side != 1
                    && u.side != 4
                    && u.side != SIDE_PLAYER
            }),
            "new infantry must not leak onto foreign sides"
        );
    }

    #[test]
    fn difficulty_scales_harvester_quota_from_rules_arrays() {
        // Rules.ini General defaults (难/中/易): HarvestersPerRefinery=2,2,1; AISlaveMinerNumber=4,3,2.
        const PER: [u32; 3] = [2, 2, 1];
        const SLAVE: [u32; 3] = [4, 3, 2];

        assert_eq!(difficulty_row(3), 0);
        assert_eq!(difficulty_row(2), 1);
        assert_eq!(difficulty_row(1), 2);

        // Standard miner + refinery both resolve: destinations × per-row.
        assert_eq!(configured_harvester_quota(3, true, 2, PER, SLAVE), 4);
        assert_eq!(configured_harvester_quota(2, true, 2, PER, SLAVE), 4);
        assert_eq!(configured_harvester_quota(1, true, 2, PER, SLAVE), 2);
        assert_eq!(configured_harvester_quota(3, true, 1, PER, SLAVE), 2);
        assert_eq!(configured_harvester_quota(1, true, 3, PER, SLAVE), 3);
        assert_eq!(configured_harvester_quota(2, true, 0, PER, SLAVE), 0);
        assert_eq!(configured_harvester_quota(2, true, 1, PER, SLAVE), 2);

        // Missing standard miner and/or refinery: AISlaveMinerNumber only.
        assert_eq!(configured_harvester_quota(3, false, 3, PER, SLAVE), 4);
        assert_eq!(configured_harvester_quota(2, false, 3, PER, SLAVE), 3);
        assert_eq!(configured_harvester_quota(1, false, 3, PER, SLAVE), 2);
        assert_eq!(configured_harvester_quota(3, false, 0, PER, SLAVE), 4);
        assert_eq!(configured_harvester_quota(2, false, 0, PER, SLAVE), 3);
        assert_eq!(configured_harvester_quota(1, false, 0, PER, SLAVE), 2);
        assert_eq!(configured_harvester_quota(3, false, 1, PER, SLAVE), 4);
        assert_eq!(configured_harvester_quota(2, false, 1, PER, SLAVE), 3);
        assert_eq!(configured_harvester_quota(1, false, 1, PER, SLAVE), 2);
    }

    #[test]
    fn configured_skirmish_queues_harvesters_to_difficulty_quota() {
        // Same General defaults as difficulty_scales_harvester_quota_from_rules_arrays.
        const PER: [u32; 3] = [2, 2, 1];
        const SLAVE: [u32; 3] = [4, 3, 2];
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next_id);
        // One living resource destination, hard row → want 2 gatherers; none present yet.
        let (destinations, gatherers) = count_resource_marks(&b, &rules, &meta, SIDE_ENEMY);
        assert_eq!(destinations, 1);
        assert_eq!(gatherers, 0);

        let mut ai = Opponent::for_side(5_000, SIDE_ENEMY, 3);
        ai.refresh(&b, &rules, &meta);
        assert_eq!(ai.faction, 0);
        assert!(rules.standard_miner_for(ai.faction).is_some());
        assert!(rules.buildable_refinery_for(ai.faction).is_some());
        let want = configured_harvester_quota(ai.level, true, destinations, PER, SLAVE);
        assert_eq!(want, 2);
        assert!(ai.can_afford(&rules, "CMIN"));
        assert!(ai.try_queue_economy_harvester(&b, &rules, &meta));
        assert_eq!(ai.job.as_ref().map(|j| j.type_id.as_str()), Some("CMIN"));
        let (_, living) = count_resource_marks(&b, &rules, &meta, SIDE_ENEMY);
        assert!(living < want);
    }

    #[test]
    fn try_start_debits_full_cost_once_at_queue() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next_id);
        let start = 1_000u32;
        let mut ai = Opponent::new(start);
        ai.refresh(&b, &rules, &meta);
        assert!(ai.try_start(&rules, "E1"));
        // Temporary one-shot debit: full Techno.cost leaves the ledger immediately.
        assert_eq!(ai.credits, start - 200);
        assert_eq!(ai.job.as_ref().map(|j| j.cost), Some(200));
        assert_eq!(ai.job.as_ref().map(|j| j.type_id.as_str()), Some("E1"));
        // Second start blocked while the job is open — credits stay at the post-debit balance.
        assert!(!ai.try_start(&rules, "E1"));
        assert_eq!(ai.credits, start - 200);
    }

    #[test]
    fn issue_attack_targets_nearest_hostile_including_other_ai() {
        let rules = allied_rules();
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
                x: 2,
                y: 2,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 3,
                side: 4,
                x: 8,
                y: 2,
                hp: 500,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 4,
                side: 1,
                x: 4,
                y: 2,
                hp: 300,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        b.set_economy(10_000);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        assert!(b.hostile(1, 4));
        assert!(b.hostile(1, 0));
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        meta.insert(
            3,
            UnitMeta {
                type_id: Some("MTNK".into()),
                max_hp: Some(500),
                sight: Some(6),
            },
        );
        meta.insert(
            4,
            UnitMeta {
                type_id: Some("MTNK".into()),
                max_hp: Some(300),
                sight: Some(6),
            },
        );
        let _ = b.reserve_structure(1, 4, 4);
        let _ = b.reserve_structure(2, 4, 4);
        let _ = b.configure(
            3,
            UnitSpec {
                max_hp: 500,
                range_256: 1,
                damage: 1,
                rof: 30,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                targets: 3,
                secondary: None,
            },
        );
        let _ = b.configure(
            4,
            UnitSpec {
                max_hp: 300,
                range_256: 1,
                damage: 1,
                rof: 30,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                targets: 3,
                secondary: None,
            },
        );
        assert!(b.order_idle(4), "attacker must start idle");

        let ai = Opponent::for_side(0, 1, 2);
        ai.issue_attack(&mut b, &rules, &meta);
        // Nearest hostile to side-1 origin (id2 at 2,2) is side-4 tank at 8,2 — not the far player yard.
        assert!(
            !b.order_idle(4),
            "wave move must commit the idle combat vehicle"
        );
    }

    fn allied_buildup_rules() -> Rules {
        let mut map = sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "GACNST"),
                    ("1", "GAPOWR"),
                    ("2", "GAPILE"),
                    ("3", "GAREFN"),
                    ("4", "GAWEAP"),
                ],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            ("VehicleTypes", &[("0", "MTNK"), ("1", "CMIN")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Power", "0"),
                    ("Factory", "BuildingType"),
                    ("ConstructionYard", "yes"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Prerequisite", "GACNST"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                    ("BuildCat", "Power"),
                ],
            ),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("Refinery", "yes"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-30"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Cost", "200"),
                    ("Speed", "4"),
                    ("Sight", "5"),
                    ("Prerequisite", "BARRACKS"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Speed", "6"),
                    ("Sight", "6"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("Harvester", "yes"),
                    ("Prerequisite", "PROC"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
        ]);
        map.insert("General".into(), vec![("BuildupTime".into(), ".06".into())]);
        Rules::new(&map)
    }

    #[test]
    fn ai_place_starts_buildup_and_gates_prereq_until_ready() {
        let rules = allied_buildup_rules();
        assert_eq!(rules.buildup_ticks, 54);
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        let mut ai = Opponent::new(10_000);

        let mut power_id = None;
        for _ in 0..4_000 {
            // Real sim clock each frame — AI-only spinning never advances buildup.
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
            if let Some(id) = b.units().iter().find_map(|u| {
                if u.side != SIDE_ENEMY || u.hp <= 0 {
                    return None;
                }
                let tid = meta.get(&u.id).and_then(|m| m.type_id.as_deref())?;
                if eq_id(tid, "GAPOWR") {
                    Some(u.id)
                } else {
                    None
                }
            }) {
                power_id = Some(id);
                break;
            }
        }
        let power_id = power_id.expect("AI should place GAPOWR");
        assert_eq!(b.buildup(power_id), Some((0, 54)));
        assert!(b.structure_size(power_id).is_some(), "footprint retained");

        // While power still expanding, POWER tech stays locked — no barracks yet.
        // Cap below the 54-tick ready window so this gate is not skipped by clock drift.
        for _ in 0..40 {
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
            assert!(b.buildup(power_id).is_some(), "still inside power buildup");
            assert!(
                !enemy_has(&meta, &b, "GAPILE"),
                "barracks must wait for power buildup"
            );
        }

        while b.buildup(power_id).is_some() {
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
        }
        assert_eq!(b.buildup(power_id), None);

        // Chain continues through refinery buildup on the real clock before barracks.
        for _ in 0..2_000 {
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
            if enemy_has(&meta, &b, "GAPILE") {
                break;
            }
        }
        assert!(
            enemy_has(&meta, &b, "GAPILE"),
            "barracks unlocks after buildup completes"
        );
    }

    #[test]
    fn seed_preset_building_skips_buildup() {
        let rules = allied_buildup_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAPOWR", (6, 2));
        let id = b
            .units()
            .iter()
            .find(|u| {
                u.side == SIDE_ENEMY
                    && meta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .is_some_and(|t| eq_id(t, "GAPOWR"))
            })
            .map(|u| u.id)
            .expect("seeded power");
        assert!(
            b.buildup(id).is_none(),
            "preset / campaign seed must not enter buildup"
        );
    }

    fn custom_economy_rules() -> Rules {
        Rules::new(&sections(&[
            (
                "General",
                &[
                    ("HarvesterUnit", "SKIPMINE,CUSTMINE"),
                    ("HarvestersPerRefinery", "2,2,1"),
                    ("AISlaveMinerNumber", "4,3,2"),
                ],
            ),
            ("AI", &[("BuildRefinery", "SKIPPAD,CUSTPAD")]),
            (
                "BuildingTypes",
                &[
                    ("0", "GACNST"),
                    ("1", "GAPOWR"),
                    ("2", "GAPILE"),
                    ("3", "SKIPPAD"),
                    ("4", "CUSTPAD"),
                    ("5", "GAWEAP"),
                ],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            (
                "VehicleTypes",
                &[("0", "MTNK"), ("1", "SKIPMINE"), ("2", "CUSTMINE")],
            ),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Factory", "BuildingType"),
                    ("ConstructionYard", "yes"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Prerequisite", "GACNST"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "SKIPPAD",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("ResourceDestination", "yes"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                    ("UndeploysInto", "SKIPMINE"),
                ],
            ),
            (
                "CUSTPAD",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("ResourceDestination", "yes"),
                    ("ResourceGatherer", "yes"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                    ("UndeploysInto", "CUSTMINE"),
                ],
            ),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-30"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Cost", "200"),
                    ("Speed", "4"),
                    ("Sight", "5"),
                    ("Prerequisite", "BARRACKS"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Speed", "6"),
                    ("Sight", "6"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "SKIPMINE",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("ResourceGatherer", "yes"),
                    ("Prerequisite", "PROC"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "CUSTMINE",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("Harvester", "yes"),
                    ("ResourceGatherer", "yes"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
        ]))
    }

    fn yuri_slave_rules() -> Rules {
        Rules::new(&sections(&[
            (
                "General",
                &[
                    ("HarvesterUnit", "CMIN"),
                    ("HarvestersPerRefinery", "2,2,1"),
                    ("AISlaveMinerNumber", "4,3,2"),
                ],
            ),
            ("AI", &[("BuildRefinery", "YAREFN")]),
            (
                "BuildingTypes",
                &[
                    ("0", "YACNST"),
                    ("1", "YAPOWR"),
                    ("2", "YABRCK"),
                    ("3", "YAREFN"),
                    ("4", "YAWEAP"),
                ],
            ),
            ("InfantryTypes", &[("0", "INIT")]),
            (
                "VehicleTypes",
                &[("0", "LTNK"), ("1", "CMIN"), ("2", "SMIN")],
            ),
            (
                "YACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Factory", "BuildingType"),
                    ("ConstructionYard", "yes"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "YAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "600"),
                    ("Power", "150"),
                    ("Prerequisite", "YACNST"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "YABRCK",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "YAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("Refinery", "yes"),
                    ("ResourceDestination", "yes"),
                    ("UndeploysInto", "SMIN"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "YAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-30"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "INIT",
                &[
                    ("Strength", "125"),
                    ("Cost", "200"),
                    ("Speed", "4"),
                    ("Sight", "5"),
                    ("Prerequisite", "BARRACKS"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "LTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Speed", "6"),
                    ("Sight", "6"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("Harvester", "yes"),
                    ("ResourceGatherer", "yes"),
                    ("Prerequisite", "PROC"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "SMIN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("Harvester", "yes"),
                    ("ResourceGatherer", "yes"),
                    ("Prerequisite", "PROC"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("TechLevel", "1"),
                ],
            ),
        ]))
    }

    #[test]
    fn configured_custom_types_count_resource_marks_and_follow_list_order() {
        let rules = custom_economy_rules();
        assert!(eq_id(
            rules.standard_miner_for(0).unwrap().id.as_str(),
            "CUSTMINE"
        ));
        assert!(eq_id(
            rules.buildable_refinery_for(0).unwrap().id.as_str(),
            "CUSTPAD"
        ));

        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAPOWR", (6, 2));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "CUSTPAD", (6, 5));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAPILE", (10, 2));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "GAWEAP", (10, 5));

        // CUSTPAD carries both resource flags → one destination and one gatherer.
        let (destinations, gatherers) = count_resource_marks(&b, &rules, &meta, SIDE_ENEMY);
        assert_eq!(destinations, 1);
        assert_eq!(gatherers, 1);

        let mut ai = Opponent::for_side(5_000, SIDE_ENEMY, 3);
        ai.refresh(&b, &rules, &meta);
        // Hard row, both candidates present: want 2; already 1 gatherer → still queues.
        assert!(ai.try_queue_economy_harvester(&b, &rules, &meta));
        assert_eq!(
            ai.job.as_ref().map(|j| j.type_id.as_str()),
            Some("CUSTMINE")
        );
        // Open vehicle job blocks a second economy order.
        assert!(!ai.try_queue_economy_harvester(&b, &rules, &meta));
    }

    #[test]
    fn configured_slave_miner_uses_undeploys_into_and_slave_quota() {
        let rules = yuri_slave_rules();
        assert!(rules.standard_miner_for(2).is_none());
        assert!(eq_id(
            rules.buildable_refinery_for(2).unwrap().id.as_str(),
            "YAREFN"
        ));

        let (mut b, mut meta, mut next_id) = skirmish_with_yards("YACNST", 1000);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "YAPOWR", (6, 2));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "YAREFN", (6, 5));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "YABRCK", (10, 2));
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next_id, "YAWEAP", (10, 5));

        let (destinations, gatherers) = count_resource_marks(&b, &rules, &meta, SIDE_ENEMY);
        assert_eq!(destinations, 1);
        assert_eq!(gatherers, 0);
        // No owned standard miner → slave quota (hard=4), not destinations×per.
        assert_eq!(
            configured_harvester_quota(3, false, destinations, [2, 2, 1], [4, 3, 2]),
            4
        );

        let mut ai = Opponent::for_side(5_000, SIDE_ENEMY, 3);
        ai.refresh(&b, &rules, &meta);
        assert_eq!(ai.faction, 2);
        assert!(ai.try_queue_economy_harvester(&b, &rules, &meta));
        assert_eq!(ai.job.as_ref().map(|j| j.type_id.as_str()), Some("SMIN"));
    }

    #[test]
    fn unconfigured_skirmish_keeps_legacy_single_miner_path() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        // No set_skirmish_teams → unconfigured legacy cadence / single-miner top-up.
        assert!(!b.skirmish_configured());
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next_id);

        let mut ai = Opponent::new(5_000);
        ai.refresh(&b, &rules, &meta);
        assert_eq!(ai.faction, 0);
        assert!(!has_harvester(&b, &rules, &meta, SIDE_ENEMY));
        // Legacy path queues faction miner once; does not use slave quota math.
        ai.plan(&mut b, &rules, &mut meta);
        assert_eq!(ai.job.as_ref().map(|j| j.type_id.as_str()), Some("CMIN"));
    }
}
