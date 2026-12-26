//! Deterministic skirmish opponent (per combat side).
//! Wired as `battle::opponent` by the integrator; owns a separate credit ledger.
//!
//! Prefer [`Opponent::prepare_strategy_share`] once per
//! frame, then [`Opponent::tick_with_share`] per seat so base indices, living
//! unit rosters, and faction hit buckets are not rebuilt per AI — including
//! production plan frames. [`Opponent::tick`] still ensures a local share for
//! single-seat / test paths. Strategy evaluation and gap rolls run only when
//! the house strategy clock expires; combat wounds still apply the same tick.
//! Dense side slots cover computer seat 160 (side 162); hit buckets no longer
//! truncate past 16 factions / 64 packets.

mod defense;
mod plan;
mod production;
mod recruitment;
mod sites;
mod spatial;
mod strategy;
mod tactics;
mod threat;
mod triggers;

use std::collections::HashMap;

use super::factory::catalog::{
    P_AIR, P_BUILDING, P_INFANTRY, P_SHIP, P_WAR, producer_slot, product_primary_slot,
};
use super::factory::{
    FreeCredit, deliver_free_unit, free_unit_for, live_unit, meets_prerequisites,
    sweep_pending_free, techno_foundation, ticks_for,
};
use super::{Battle, Rules, Techno, Unit, UnitMeta, advance_next_id, configure_techno};

use self::defense::{
    DefenseBuilding, DefenseChoice, DefenseSelection, DefenseType, accumulate_force,
    choose_defense, combat_range_lepton, combat_speed_lepton, defense_score, force_category,
    posed_threat, response_budget,
};
use self::spatial::refresh_field;
use self::strategy::seat_in_range;
use self::strategy::{
    AiRuleKit, EconomyResources, HouseStrategy, SellCandidate, ai_sell_refund, can_make_money,
    opening_grant, pick_liquidation_sales, pick_recovery_sales, recovery_rebuild_target,
};
use self::tactics::{SquadProduction, UnitNeed, assign_fire_targets, choose_unit};
use self::threat::ThreatState;

/// Session-reused multi-seat strategy scratch (bases + roster + faction hits).
/// Re-exported so `battle::BattleSession` can own one instance per match.
pub(in crate::battle) use self::threat::StrategyShare;
use self::triggers::{DEFAULT_ASSAULT_INF, DEFAULT_ASSAULT_VEH, TriggerEngine, TriggerObs};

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
/// Built-in assault TaskForce sizes (also used by legacy tests as team quotas).
const WAVE_INF: u32 = DEFAULT_ASSAULT_INF;
const WAVE_VEH: u32 = DEFAULT_ASSAULT_VEH;
#[derive(Clone)]
struct Job {
    /// Build-plan slot a finished building was last offered to.
    slot: Option<usize>,
    type_id: String,
    producer: Option<u32>,
    factory_slot: usize,
    kind: u8,
    cost: u32,
    /// Credits already taken from the seat ledger (refund this on cancel / factory loss).
    /// One-shot start sets `paid == cost`; progressive ticks raise it toward `cost`.
    paid: u32,
    remaining: u32,
    ready: bool,
    /// Ticks to wait before a blocked producer is asked again.
    retry: u32,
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
    mobiles: [Option<Job>; 3],
    pub(super) ship_launch: Option<u32>,
    pub(super) doorway_births: Vec<(u32, i32, i32)>,
    low_power_skip: bool,
    ticks_since_plan: u32,
    faction: u8,
    country: Option<String>,
    observed_types: Vec<[i32; 3]>,
    air_slots: Vec<u16>,
    owned: Vec<String>,
    build_plan: plan::BuildPlan,
    area: sites::BaseArea,
    /// A finished shipyard found no water within reach.
    inland: bool,
    prices: super::factory::PriceBook,
    /// Where recruits are posted. It changes only with the buildings.
    base: Option<rera21_sim::battle::HomeBase>,
    base_settled: bool,
    /// Plants still expanding, used only for construction planning.
    expanding: Vec<String>,
    power_out: i32,
    power_drain: i32,
    produced_inf: u32,
    produced_veh: u32,
    /// Sparse building ids awaiting one-shot FreeUnit on BuildUp→Ready.
    pending_free: Vec<u32>,
    /// Anger / selected rival (strategy clock on battle ticks).
    threat: ThreatState,
    /// Production bias / emergency / building-attack latch.
    strategy: HouseStrategy,
    /// Entries expire when the attacker is eligible to trigger a response again.
    defense_cd: Vec<(u32, u32)>,
    response_roles: Vec<(u32, bool)>,
    defenses: Vec<DefenseBuilding>,
    defense_choices: Vec<DefenseType>,
    /// Reused cooperative-fire assignment scratch (shooter → target cell).
    fire_out: Vec<(u32, u32, i32, i32)>,
    shooters: Vec<(u32, i32, i32)>,
    candidates: Vec<(u32, i32, i32, i32)>,
    assigned_round: Vec<usize>,
    dispatch_ids: Vec<u32>,
    /// Difficulty / IQ / tech / hate kit (from Rules when bound).
    kit: AiRuleKit,
    /// Scenario / trigger squad production choices.
    squad: SquadProduction,
    /// Skirmish AITriggerTypes engine (replaces preset wave gates).
    triggers: TriggerEngine,
    /// Ordered plan node object ids for recovery sell order (newest last).
    plan_ids: Vec<u32>,
    /// Ready building ids from the last ownership check.
    owned_building_ids: Vec<u32>,
    /// Remaining spy power-blackout frames (forces low-power production cadence).
    blackout_remain: u32,
    /// Stolen-tech planning sides (bit0 Allied / bit1 Soviet / bit2 Third).
    stolen_mask: u8,
    /// Spy factory veteran unlocks: bit0 infantry / bit1 vehicle.
    veteran_mask: u8,
    /// Seat-local logic clock (increments every AI frame). AITrigger delays and
    /// team re-picks use this so legacy `drive` paths that never call `Battle::tick`
    /// still advance recruitment after the first TaskForce.
    ai_clock: u32,
    /// Sealed-base placement miss gate (skips identical full site walks).
    site_miss: sites::SiteMiss,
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
        let kit = AiRuleKit::default();
        let mut threat = ThreatState::default();
        threat.apply_rules(&kit);
        Self {
            credits,
            side,
            level,
            // Force an immediate first plan on the opening tick (legacy cadence).
            ticks_since_plan: PLAN_INTERVAL,
            strategy: HouseStrategy::new(),
            threat,
            kit,
            ..Self::default()
        }
    }

    /// Refresh parsed seat parameters without resetting active teams or timers.
    pub(super) fn bind_rules(&mut self, rules: &Rules) {
        self.kit.bind_loaded(&rules.general);
        self.kit.max_tech = i32::from(rules.mp.tech_level);
        self.triggers.bind_loaded(&rules.general);
        self.threat.apply_rules(&self.kit);
    }

    pub(super) fn crew_prices(&self) -> (super::factory::PriceBook, u8, Option<&str>) {
        (self.prices, self.faction, self.country.as_deref())
    }

    pub(super) fn side(&self) -> u8 {
        self.side
    }

    /// Local AI credit ledger (never the player bank).
    pub(super) fn credits(&self) -> u32 {
        self.credits
    }

    /// Apply a signed credit delta from spy steal / refunds (session economy).
    pub(super) fn apply_credit_delta(&mut self, delta: i32) {
        if delta >= 0 {
            self.credits = self.credits.saturating_add(delta as u32);
        } else {
            self.credits = self.credits.saturating_sub((-delta) as u32);
        }
    }

    pub(super) fn capture_decision(&self, id: u32, rules: &Rules) -> u8 {
        self.triggers
            .controller_team(id)
            .and_then(|i| rules.ai_plan.as_ref()?.programs.teams.get(i))
            .map_or(0, |team| team.capture_decision)
    }

    /// House power is independent of whether a production job exists.
    pub(super) fn grid_online(&self) -> bool {
        self.blackout_remain == 0 && self.power_out >= self.power_drain
    }

    pub(super) fn apply_power_blackout(&mut self, frames: u32) {
        self.blackout_remain = self.blackout_remain.max(frames);
    }

    pub(super) fn blackout_frames(&self) -> u32 {
        self.blackout_remain
    }

    pub(super) fn decay_blackout(&mut self) {
        self.blackout_remain = self.blackout_remain.saturating_sub(1);
    }

    /// Spy BuildTech lab unlock for this seat's planning side.
    pub(super) fn note_stolen_tech(&mut self, planning: u8) {
        let bit = match planning {
            0 => crate::rules::STOLEN_ALLIED,
            1 => crate::rules::STOLEN_SOVIET,
            2 | 4 => crate::rules::STOLEN_THIRD,
            _ => return,
        };
        self.stolen_mask |= bit;
    }

    /// Spy factory infiltrate → veteran production preference.
    pub(super) fn note_veteran_factory(&mut self, kind: u8) {
        if let Some(bit) = super::factory::veteran_bit_for_factory_kind(kind) {
            self.veteran_mask |= bit;
        }
    }

    /// Stolen-tech mask for prerequisite gates (Allied / Soviet / Third bits).
    pub(super) fn stolen_mask(&self) -> u8 {
        self.stolen_mask
    }

    /// Rebuild shared base index + living roster + faction hit buckets once per
    /// battle tick. Integrator should call this before the per-seat loop; seats
    /// also ensure on the single-seat path.
    pub(super) fn prepare_strategy_share(share: &mut StrategyShare, b: &Battle) {
        share.ensure(b, b.tick_count());
        debug_assert!(
            share.ready_for(b.tick_count()),
            "strategy share must be stamped for the current battle tick"
        );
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
        let mut share = StrategyShare::default();
        Self::prepare_strategy_share(&mut share, b);
        self.tick_with_share(
            b,
            rules,
            meta,
            next_id,
            income,
            &share,
            &mut super::support::Support::default(),
        );
    }

    /// Same as [`Self::tick`] but reuses a frame [`StrategyShare`] (multi-seat path).
    pub(super) fn tick_with_share(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        income: u32,
        share: &StrategyShare,
        powers: &mut super::support::Support,
    ) {
        self.settle_base(b, rules, meta);
        self.act(b, rules, meta, next_id, income, share, powers);
        self.settle_base(b, rules, meta);
    }

    /// Follow the last change to the buildings of this house.
    fn settle_base(&mut self, b: &mut Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        let refresh = b.take_base_refresh(self.side);
        if refresh.is_some() || !self.base_settled {
            self.base = super::home::computer_base(b, rules, meta, self.prices, self.side, refresh);
            self.base_settled = true;
        }
    }

    #[allow(clippy::too_many_arguments)] // the shared match context of one step
    fn act(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        income: u32,
        share: &StrategyShare,
        powers: &mut super::support::Support,
    ) {
        debug_assert!(
            seat_in_range(self.side),
            "opponent side out of skirmish table: {}",
            self.side
        );
        self.ai_clock = self.ai_clock.saturating_add(1);
        // Opening grant once on the pre-income wallet.
        self.bind_rules(rules);
        self.apply_opening_grant();
        self.credits = self.credits.saturating_add(income);
        // FreeUnit after battle.tick (session) or same-frame place with zero buildup.
        // Session path may have already swept via [`Self::sweep_pending_into`]; empty is a no-op.
        self.deliver_pending_free(b, rules, meta, next_id);
        self.guard_job(b, rules, meta);
        self.progress_job(b, rules, meta, next_id);
        if self.job.as_ref().is_some_and(|j| j.ready) {
            self.try_place(b, rules, meta, next_id);
        }
        // Damage packets → anger / building-attack latch (faction bucket; timely).
        self.triggers.settle_responses(b, self.side);
        self.apply_combat_wounds_from(b, rules, meta, share);
        if self.advance_threat_with(b, share) {
            self.refresh_spatial(b, rules, meta, share);
            self.refresh(b, rules, meta);
            // Ownership refresh may move the yard — prefer shared index, else one side.
            self.threat.sync_base_from(&share.bases, self.side);
            if !self.threat.has_base() {
                self.threat.rebuild_base(b, self.side);
            }
            let enemy = self.threat.enemy();
            let rally = share.bases.cell(enemy.unwrap_or(self.side));
            powers.fire_strategy(
                b,
                rules,
                meta,
                next_id,
                self.side,
                difficulty_row(self.level),
                enemy,
                rally,
                self.grid_online(),
            );
            let has_factory = self.has_factory(rules, FACTORY_BUILDING)
                || self.has_factory(rules, FACTORY_INFANTRY)
                || self.has_factory(rules, FACTORY_UNIT);
            if self
                .strategy
                .advance_emergency(self.credits, b.tick_count(), has_factory)
            {
                // Fire-sale then hunt with whatever combatants remain.
                self.triggers.record_outcome(false);
                self.liquidate_buildings(b, rules, meta);
                self.issue_attack(b, rules, meta, share);
            } else if !self.economy_viable(b, rules, meta)
                && self.recover_economy_sales(b, rules, meta)
            {
                self.issue_attack(b, rules, meta, share);
            }
            self.finish_strategy(b);
        }
        if self.strategy.emergency.liquidating() {
            return;
        }
        if b.skirmish_configured() {
            // Real battle clock only — do not advance a local counter past the gate.
            if b.tick_count() % SKIRMISH_PLAN_MOD == 0 {
                self.plan(b, rules, meta, share);
            }
        } else {
            self.ticks_since_plan = self.ticks_since_plan.saturating_add(1);
            if self.ticks_since_plan >= PLAN_INTERVAL {
                self.ticks_since_plan = 0;
                self.plan(b, rules, meta, share);
            }
        }
        if let Some(plan) = rules.ai_plan.as_ref() {
            self.triggers.run_scripts(
                b,
                rules,
                &plan.programs,
                meta,
                self.side,
                self.threat.enemy(),
                share,
                powers,
            );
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
        mut credit: FreeCredit<'_>,
    ) {
        if self.pending_free.is_empty() {
            return;
        }
        sweep_pending_free(&mut self.pending_free, b, rules, meta, next_id, &mut credit);
    }
}

impl Opponent {
    fn plan(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        share: &StrategyShare,
    ) {
        // Production frame reuses the same tick's base / roster index.
        self.threat.sync_base_from(&share.bases, self.side);
        self.refresh(b, rules, meta);
        self.mark_harvesters(b, rules, meta);
        if !production::separate_lanes(rules) && self.job.is_some() {
            return;
        }
        if self.strategy.emergency.liquidating() {
            return;
        }

        // Configured skirmish: expand idle MCV before any build-chain work.
        // Gate on ConstructionYard, never substitute a generic BuildingType factory.
        if b.skirmish_configured() && !self.has_construction_yard(rules) {
            super::deploy::deploy_idle_ai(b, rules, meta, self.side);
            self.refresh(b, rules, meta);
        }

        if production::separate_lanes(rules) {
            self.plan_factories(b, rules, meta, share);
            return;
        }
        let units_first = self.strategy.production.prioritize_units();
        let economy_ok = self.economy_viable(b, rules, meta);

        // Broke / can't fund economy: prefer recovery mobiles before expansion.
        if !economy_ok && !self.strategy.emergency.defers_expansion() {
            if b.skirmish_configured() {
                if self.try_queue_economy_harvester(b, rules, meta) {
                    return;
                }
            } else if !has_harvester(b, rules, meta, self.side)
                && harvester_type(self.faction).is_some_and(|harv| self.try_start(rules, harv))
            {
                return;
            }
        }

        // Build-first (or mixed): rebuild missing core structures before army work.
        if !units_first && self.plan_building(b, rules, meta, share) {
            return;
        }

        // Harvester top-up: configured uses resource marks + economy lists; else legacy.
        // Busy gatherers (non-idle) stand in for LookingForOreSite.
        if b.skirmish_configured() {
            if self.try_queue_economy_harvester(b, rules, meta) {
                return;
            }
        } else if self.kit.allows_harvester(self.level)
            && !has_harvester(b, rules, meta, self.side)
            && harvester_type(self.faction).is_some_and(|harv| self.try_start(rules, harv))
        {
            // Unconfigured legacy path: one missing faction miner by Harvester=yes id.
            return;
        }

        // AITrigger team pick → squad needs (replaces preset wave seeding).
        self.recruit(b, rules, meta, share);

        // Engineer reclaim for captured / transferred buildings.
        if self.try_reclaim_lost(b, rules, meta) {
            return;
        }

        // Prefer the shared roster so production frames do not re-walk every unit.
        let combat = count_army_roster(&share.roster, b, rules, meta, self.side);

        // Release a filled assault team before queuing another mobile.
        if self.triggers.team_ready_to_attack(combat) {
            if self.release_assault(b, rules, meta, share) {
                return;
            }
        }

        // Defense recruit: form in place (no hunt) so MinimumAIDefensiveTeams can clear.
        if self.triggers.defense_team_formed() {
            self.triggers.record_outcome(true);
            self.produced_inf = 0;
            self.produced_veh = 0;
            self.squad.clear_choices();
            return;
        }

        // Squad / team production from active AITrigger recruit.
        if self.try_queue_squad(b, rules, meta, combat) {
            return;
        }

        // Active assault recruit but dry budget: release whatever is already fielded.
        if self.triggers.active_desired().is_some()
            && !self.triggers.active_is_defense()
            && self.triggers.active_produced() > 0
            && !self.squad_need_affordable(rules)
        {
            if self.release_assault(b, rules, meta, share) {
                return;
            }
        }

        // Units-first: try army before remaining build nodes.
        if !self.triggers.is_authored() && self.try_queue_army(b, rules, meta, combat) {
            return;
        }

        // Units-first still owes the build chain when mobiles cannot start.
        if units_first && self.plan_building(b, rules, meta, share) {
            return;
        }

        // No active recruit: partial funded batch still hunts (budget edge).
        if !self.triggers.is_authored() && self.triggers.active_desired().is_none() {
            let batch = self.produced_inf.saturating_add(self.produced_veh);
            let (inf, veh) = army_types(self.faction);
            let can_more = self.can_start_wave_unit(rules, inf, veh);
            if batch > 0 && !can_more && self.issue_attack(b, rules, meta, share) > 0 {
                self.produced_inf = 0;
                self.produced_veh = 0;
            }
        }
    }

    fn refresh(&mut self, b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        self.owned.clear();
        self.build_plan.refresh();
        self.prices.reset_plants();
        self.expanding.clear();
        self.power_out = 0;
        self.power_drain = 0;
        if let Some(plan) = &rules.ai_plan {
            self.area.sync(b, rules, plan, meta, self.side);
        }
        let mut yard_faction = None;
        for unit in b.units() {
            if unit.side != self.side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
                continue;
            }
            let Some(info) = meta.get(&unit.id) else {
                continue;
            };
            let Some(tid) = info.type_id.as_ref() else {
                continue;
            };
            if let Some(f) = faction_from_yard(tid) {
                yard_faction = Some(f);
            }
            if let Some(techno) = rules.get(tid) {
                if rules.ai_plan.is_some() {
                    self.build_plan.note_at(techno.index, unit.x, unit.y);
                }
                if b.buildup(unit.id).is_some() {
                    self.expanding.push(tid.clone());
                } else {
                    self.prices.consider(rules, techno);
                }
                if techno.power >= 0 {
                    let max_hp = info.max_hp.filter(|&h| h > 0).unwrap_or(unit.hp);
                    let output =
                        super::facilities::facility_scaled_power(techno.power, 0, unit.hp, max_hp);
                    self.power_out = self.power_out.saturating_add(output);
                } else {
                    self.power_drain = self
                        .power_drain
                        .saturating_add(techno.power.saturating_neg());
                }
            }
            self.owned.push(tid.clone());
        }
        if b.grid_drained(self.side) {
            self.power_out = 0;
        }
        self.owned.sort();
        self.owned.dedup_by(|a, b| eq_id(a, b));
        self.expanding.sort();
        self.expanding.dedup_by(|a, b| eq_id(a, b));
        self.faction = self.house_faction(rules, yard_faction);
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
        self.owned.iter().any(|id| {
            rules
                .get(id)
                .is_some_and(|t| eq_id(&t.factory, need) && !t.water_bound)
        })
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

    /// Check the production requirements before spending or selling anything.
    fn production_slot(&self, rules: &Rules, techno: &Techno) -> Option<(usize, u32)> {
        let legal = if techno.kind == KIND_BUILDING && rules.ai_plan.is_some() {
            self.plans(techno)
        } else {
            legal_produce_with(&self.kit, techno)
        };
        if !legal || !rules.available_to_country(techno, self.country.as_deref()) {
            return None;
        }
        let slot = product_primary_slot(rules, techno)?;
        let factories = self.factory_count(rules, slot);
        (factories != 0
            && self.prerequisites_met(rules, techno)
            && rules.meets_stolen_tech(techno, self.stolen_mask))
        .then_some((slot, factories))
    }

    fn can_afford(&self, rules: &Rules, type_id: &str) -> bool {
        let Some(techno) = rules.get(type_id) else {
            return false;
        };
        self.production_slot(rules, techno).is_some()
            && (rules.build_rate.is_some() || self.credits >= self.prices.price(rules, techno))
    }

    fn try_start(&mut self, rules: &Rules, type_id: &str) -> bool {
        let Some(techno) = rules.get(type_id) else {
            return false;
        };
        let Some((slot, factories)) = self.production_slot(rules, techno) else {
            return false;
        };
        if self.product_slot(rules, slot).is_some() {
            return false;
        }
        let kind = techno.kind.min(2);
        let progressive = rules.build_rate.is_some();
        // Progressive: may queue without the full purse (charge per tick).
        let price = self.prices.price(rules, techno);
        if !progressive && self.credits < price {
            return false;
        }
        let (w, h) = techno_foundation(techno);
        let ticks = rules
            .build_rate
            .as_ref()
            .map(|br| {
                br.charge_ticks(
                    techno.id.as_str(),
                    techno.cost,
                    factories.max(1),
                    self.power_out,
                    self.power_drain,
                )
            })
            .unwrap_or_else(|| ticks_for(techno.cost));
        let paid = if progressive {
            0
        } else {
            self.credits -= price;
            price
        };
        *self.product_slot(rules, slot) = Some(Job {
            slot: None,
            factory_slot: slot,
            type_id: techno.id.clone(),
            producer: None,
            kind,
            cost: price,
            paid,
            remaining: ticks,
            ready: false,
            retry: 0,
            w,
            h,
        });
        if !production::separate_lanes(rules) {
            self.low_power_skip = false;
        }
        true
    }

    fn refund_job(&mut self) {
        if let Some(job) = self.job.take() {
            self.credits = self.credits.saturating_add(job.paid.min(job.cost));
        }
        self.low_power_skip = false;
    }

    fn deliver_mobile(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        mut finished: Job,
    ) {
        match spawn_mobile(
            b,
            rules,
            meta,
            next_id,
            &finished,
            self.side,
            self.base,
            &mut self.doorway_births,
            &mut self.ship_launch,
        ) {
            Ok(id) => {
                b.score_production(self.side, finished.kind);
                let product = rules.get(&finished.type_id);
                let harvester = product.is_some_and(|t| t.harvester);
                match finished.kind {
                    KIND_INFANTRY => self.produced_inf = self.produced_inf.saturating_add(1),
                    KIND_VEHICLE if !harvester => {
                        self.produced_veh = self.produced_veh.saturating_add(1);
                    }
                    _ => {}
                }
                if let Some(product) = product {
                    super::factory::promote_if_veteran(b, rules, product, id, self.veteran_mask);
                }
                self.triggers
                    .accept_delivery(&finished.type_id, harvester, id);
                self.note_production_exit(b, rules, false);
            }
            Err("cannot_place" | super::factory::EXIT_BUSY) => {
                // A passing obstacle. The product waits before the next attempt.
                let delay = rules
                    .ai_plan
                    .as_ref()
                    .map_or(0, |plan| plan.placement_delay);
                finished.retry = delay.saturating_sub(1);
                let slot = self.product_slot(rules, finished.factory_slot);
                *slot = Some(finished);
            }
            Err(_) => {
                // The producer is walled in, or it is no longer available.
                self.credits = self
                    .credits
                    .saturating_add(finished.paid.min(finished.cost));
            }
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
        let Some(techno) = rules.get(&job.type_id) else {
            self.refund_job();
            return;
        };
        let (x, y) = if techno.water_bound {
            let Some(site) = self.claim_dock(b, rules, meta, techno) else {
                return;
            };
            site
        } else if let Some(plan) = &rules.ai_plan {
            let Some(site) = self.claim_site(b, rules, plan, techno) else {
                return;
            };
            site
        } else {
            let Some(site) =
                sites::find_site(b, meta, w, h, self.side, self.ai_clock, &mut self.site_miss)
            else {
                return;
            };
            site
        };
        if let Some(wall) = rules.wall_material(techno) {
            if b.build_wall(wall, self.side, x, y) {
                b.score_production(self.side, techno.kind);
                self.fill_slot(true);
                self.job = None;
                self.low_power_skip = false;
                self.note_production_exit(b, rules, true);
                self.refresh(b, rules, meta);
            } else if rules.ai_plan.is_some() {
                self.give_up_site(true);
            }
            return;
        }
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
        if !b.reinforce_as(unit, u8::from(techno.water_bound)) {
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
        super::factory::promote_if_veteran(b, rules, techno, id, self.veteran_mask);
        super::construction::Placement::Computer.begin(b, id, rules, techno);
        b.score_production(self.side, techno.kind);
        *next_id = next_id.saturating_add(1);
        self.remember_plan_id(id);
        self.fill_slot(false);
        self.job = None;
        self.low_power_skip = false;
        self.note_free_unit(b, rules, meta, next_id, id);
        self.note_production_exit(b, rules, true);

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
            let mut credit = FreeCredit::Ai {
                side: self.side,
                country: self.country.as_deref(),
                balance: &mut self.credits,
            };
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
        let mut credit = FreeCredit::Ai {
            side: self.side,
            country: self.country.as_deref(),
            balance: &mut self.credits,
        };
        sweep_pending_free(&mut self.pending_free, b, rules, meta, next_id, &mut credit);
    }

    fn wants_harvester(
        &self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        (destinations, gatherers): (u32, u32),
        standard_pair: bool,
    ) -> bool {
        let want = configured_harvester_quota(
            self.level,
            standard_pair,
            destinations,
            rules.harvesters_per_refinery,
            rules.ai_slave_miner_number,
        );
        // A non-idle gatherer is already seeking ore or hauling a load.
        gatherers < want
            && self.kit.allows_harvester(self.level)
            && (gatherers == 0 || !any_busy_gatherer(b, rules, meta, self.side))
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
        let refinery = self.refinery(rules);
        let marks = count_resource_marks(b, rules, meta, self.side);
        if !self.wants_harvester(
            b,
            rules,
            meta,
            marks,
            standard.is_some() && refinery.is_some(),
        ) {
            return false;
        }
        if let Some(miner) = standard {
            if !self.kit.admits_tech(miner.tech_level) {
                return false;
            }
            return self.try_start(rules, miner.id.as_str());
        }
        if let Some(pad) = refinery {
            if !pad.undeploys_into.is_empty() {
                return self.try_start(rules, pad.undeploys_into.as_str());
            }
        }
        false
    }

    /// Prefer the seat base cache; fall back to a single-side index rebuild.
    fn own_base_cell(&self, b: &Battle) -> Option<(i32, i32)> {
        self.threat
            .base_cell()
            .or_else(|| threat::base_center(b, self.side))
    }

    /// Centre of the build plan: the yard this house put up last. It stays
    /// where it is when the yard is lost.
    fn base_focus(&self, b: &Battle) -> Option<(i32, i32)> {
        self.area.center().or_else(|| self.own_base_cell(b))
    }

    #[cfg(test)]
    fn advance_threat(&mut self, b: &mut Battle) {
        let mut share = StrategyShare::default();
        Self::prepare_strategy_share(&mut share, b);
        if self.advance_threat_with(b, &share) {
            self.finish_strategy(b);
        }
    }

    fn advance_threat_with(&mut self, b: &Battle, share: &StrategyShare) -> bool {
        let tick = b.tick_count();
        self.threat.sync_base_from(&share.bases, self.side);
        if self.threat.strategy_pending(tick) {
            self.threat.age_anger(tick);
            return false;
        }
        if !self.threat.has_base() {
            self.threat.rebuild_base(b, self.side);
        }
        self.threat.begin_strategy(
            b,
            self.side,
            self.level,
            tick,
            self.threat.has_base(),
            Some(&share.bases),
        )
    }

    /// Draw once after targeting and emergency orders have consumed their choices.
    fn finish_strategy(&mut self, b: &mut Battle) {
        self.threat
            .schedule(b.tick_count(), b.next_ai_choice(1..=7));
    }

    /// Note incoming damage for anger (combat hook). Safe when peer is unknown.
    pub(super) fn note_damage(&mut self, attacker_side: u8, damage: i32, strength: i32, cost: u32) {
        if attacker_side == self.side {
            return;
        }
        self.threat
            .record_damage(attacker_side, damage, strength, cost);
    }

    /// Keep each seat's incoming hits in simulation order, independently of
    /// the factory planner. Damage may arrive while every production lane is busy.
    fn apply_combat_wounds_from(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        share: &StrategyShare,
    ) {
        let tick = b.tick_count();
        let hits = &share.hits;
        let mut roles_ready = false;
        for hit in hits.for_side(self.side) {
            if hit.firer_side == self.side || hit.damage <= 0 {
                continue;
            }
            if !b.hostile(self.side, hit.firer_side) {
                continue;
            }
            let (strength, cost) = meta
                .get(&hit.victim_id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| rules.get(tid))
                .map(|t| (t.strength, t.cost))
                .unwrap_or_else(|| {
                    let hp = meta
                        .get(&hit.victim_id)
                        .and_then(|m| m.max_hp)
                        .unwrap_or(hit.damage.max(1));
                    (hp, 100)
                });
            self.note_damage(hit.firer_side, hit.damage, strength, cost);
            if hit.victim_kind == KIND_BUILDING {
                self.strategy.note_building_attack(tick, hit.firer_side);
                if !b.ai_team_target(self.side, hit.firer_id)
                    || !live_unit(b, hit.firer_id)
                        .is_some_and(|a| a.side == hit.firer_side && a.kind != KIND_BUILDING)
                    || !live_unit(b, hit.victim_id)
                        .is_some_and(|v| v.side == self.side && v.kind == KIND_BUILDING)
                    || super::techno_for(meta, rules, hit.victim_id).is_none_or(|v| v.insignificant)
                {
                    continue;
                }
                if !roles_ready {
                    self.defense_cd.retain(|&(_, until)| tick < until);
                    self.triggers.response_roles(&mut self.response_roles);
                    roles_ready = true;
                }
                if !self
                    .defense_cd
                    .iter()
                    .any(|&(id, until)| id == hit.firer_id && tick < until)
                {
                    self.respond_to_hit(b, rules, meta, share, hit.victim_id, hit.firer_id);
                }
            }
        }
    }

    fn apply_opening_grant(&mut self) {
        if self.strategy.opening_applied {
            return;
        }
        self.strategy.opening_applied = true;
        let bonus = opening_grant(self.kit.opening_coefficient(self.level), self.credits);
        self.credits = self.credits.saturating_add(bonus);
    }

    fn note_production_exit(&mut self, b: &mut Battle, rules: &Rules, building_exit: bool) {
        let has_power = self.power_out >= self.power_drain;
        let has_pair = self.has_factory(rules, FACTORY_INFANTRY)
            && self.has_factory(rules, FACTORY_UNIT)
            && has_power;
        let roll_bit = self.strategy.production.prioritize_units()
            && self.credits < self.kit.credit_cutoff
            && has_pair
            && b.next_ai_choice(0..=1) != 0;
        self.strategy.on_production_exit(
            building_exit,
            self.credits,
            self.kit.credit_cutoff,
            has_pair,
            roll_bit,
        );
        self.squad.clear_choices();
    }

    fn economy_viable(&self, b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) -> bool {
        let (destinations, gatherers) = count_resource_marks(b, rules, meta, self.side);
        let (refinery, miner, war) = self.economy_products(rules);
        let has_base = self.has_construction_yard(rules) || self.own_base_cell(b).is_some();
        can_make_money(EconomyResources {
            credits: self.credits,
            has_base,
            has_destination: destinations > 0,
            has_gatherer: gatherers > 0,
            has_war_factory: self.has_factory(rules, FACTORY_UNIT),
            refinery_cost: refinery.map(|t| self.prices.price(rules, t)),
            war_factory_cost: war.map(|t| self.prices.price(rules, t)),
            miner_cost: miner.map(|t| self.prices.price(rules, t)),
        })
    }

    /// Army chooser: fill-earliest / largest-need draw over faction infantry+vehicle.
    fn try_queue_army(
        &mut self,
        b: &Battle,
        rules: &Rules,
        _meta: &HashMap<u32, UnitMeta>,
        _army: u32,
    ) -> bool {
        // Active AITrigger recruit owns mobile production via try_queue_squad.
        if self.triggers.active_desired().is_some() {
            return false;
        }
        let (inf, veh) = army_types(self.faction);
        // Soft under-strength top-up using default assault TaskForce sizes.
        let need_inf = WAVE_INF.saturating_sub(self.produced_inf) as i32;
        let need_veh = WAVE_VEH.saturating_sub(self.produced_veh) as i32;
        if need_inf <= 0 && need_veh <= 0 {
            return false;
        }
        let mut needs = [UnitNeed {
            index: 0,
            count: 0,
            created_tick: 0,
        }; 2];
        let mut n = 0usize;
        if need_inf > 0 && self.can_afford(rules, inf) {
            needs[n] = UnitNeed {
                index: 0,
                count: need_inf,
                created_tick: self.produced_inf,
            };
            n += 1;
        }
        if need_veh > 0 && self.can_afford(rules, veh) {
            needs[n] = UnitNeed {
                index: 1,
                count: need_veh,
                created_tick: self.produced_veh,
            };
            n += 1;
        }
        if n == 0 {
            return (need_inf > 0 && self.try_start(rules, inf))
                || (need_veh > 0 && self.try_start(rules, veh));
        }
        let fill = self.kit.fill_earliest_percent(self.level);
        let tick = b.tick_count();
        let side = self.side;
        let mut draw = |lo: i32, hi: i32| {
            if hi <= lo {
                return lo;
            }
            let span = (hi - lo) as u32;
            let mut x = u32::from(side)
                .wrapping_mul(33)
                .wrapping_add(tick)
                .wrapping_add(self.produced_inf.wrapping_mul(7));
            x ^= x >> 16;
            x = x.wrapping_mul(33);
            lo + (x % (span + 1)) as i32
        };
        let Some(pick) = choose_unit(&needs[..n], fill, &mut draw) else {
            return false;
        };
        let tid = if pick == 0 { inf } else { veh };
        self.try_start(rules, tid)
    }

    /// Weakest-quadrant base defense type when core chain is complete.
    fn select_defense(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        share: &StrategyShare,
    ) -> Option<DefenseChoice> {
        let plan = rules.ai_plan.as_ref()?;
        if !self.has_factory(rules, FACTORY_BUILDING) {
            return None;
        }
        let center = self.base_focus(b)?;
        let enemy = self.threat.enemy();
        let mut force = [0i32; 3];
        if let Some(peer) = enemy {
            let peer_units = share.roster.for_side(peer);
            if peer_units.is_empty() {
                for u in b.units() {
                    if u.side != peer || u.hp <= 0 || u.kind == KIND_BUILDING {
                        continue;
                    }
                    let techno = meta
                        .get(&u.id)
                        .and_then(|m| m.type_id.as_deref())
                        .and_then(|tid| rules.get(tid));
                    let cost = techno.map(|t| t.cost).unwrap_or(100);
                    let aircraft = techno.is_some_and(|t| techno_is_airborne(t, rules));
                    accumulate_force(&mut force, force_category(u.kind, aircraft), cost);
                }
            } else {
                for e in peer_units {
                    if e.kind == KIND_BUILDING {
                        continue;
                    }
                    let techno = meta
                        .get(&e.id)
                        .and_then(|m| m.type_id.as_deref())
                        .and_then(|tid| rules.get(tid));
                    let cost = techno.map(|t| t.cost).unwrap_or(100);
                    let aircraft = techno.is_some_and(|t| techno_is_airborne(t, rules));
                    accumulate_force(&mut force, force_category(e.kind, aircraft), cost);
                }
            }
        }
        self.defenses.clear();
        let own = share.roster.for_side(self.side);
        let mut push_building = |id: u32, x: i32, y: i32| {
            let Some(techno) = meta
                .get(&id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| rules.get(tid))
            else {
                return;
            };
            if (x, y) == center {
                return;
            }
            if let Some(row) = DefenseBuilding::new((x, y), plan.defense(techno.index)) {
                self.defenses.push(row);
            }
        };
        if own.is_empty() {
            for u in b.units() {
                if u.side != self.side || u.hp <= 0 || u.kind != KIND_BUILDING {
                    continue;
                }
                push_building(u.id, u.x, u.y);
            }
        } else {
            for e in own {
                if e.kind != KIND_BUILDING {
                    continue;
                }
                push_building(e.id, e.x, e.y);
            }
        }
        self.defense_choices.clear();
        let faction = self.faction;
        let mut consider = |techno: &Techno| {
            let values = plan.defense(techno.index);
            if values.iter().all(|&v| v <= 0)
                || !self.admits_building(rules, plan, techno)
                || !self.plans(techno)
                || !self.prerequisites_met(rules, techno)
                || !rules.meets_stolen_tech(techno, self.stolen_mask)
                || !self.within_build_limit(rules, techno)
                || (rules.build_rate.is_none() && self.credits < self.prices.price(rules, techno))
            {
                return;
            }
            self.defense_choices.push(DefenseType {
                index: techno.index,
                values,
            });
        };
        for &id in &plan.defenses[usize::from(faction)] {
            if let Some(t) = rules.get_by_index(id) {
                consider(t);
            }
        }
        if self.defense_choices.is_empty() {
            return None;
        }
        let mut draw = |lo: i32, hi: i32| {
            if hi <= lo {
                return lo;
            }
            lo.wrapping_add(b.next_ai_choice(0..=hi.abs_diff(lo)) as i32)
        };
        let enemy_force = if enemy.is_some() { Some(force) } else { None };
        choose_defense(
            center,
            &self.defenses,
            &self.defense_choices,
            enemy_force,
            plan.prediction_fudge[difficulty_row(self.level)],
            &mut draw,
        )
    }

    fn release_assault(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        share: &StrategyShare,
    ) -> bool {
        let moving = self.issue_attack(b, rules, meta, share);
        // Keep manual weapons out of the formation and its target scoring.
        // Only the recruits of this team may receive a direct order.
        self.dispatch_ids.clear();
        for id in self.triggers.recruits() {
            let Some(unit) = meta
                .get(&id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|t| rules.get(t))
            else {
                continue;
            };
            if !unit.harvester
                && b.direct_assault_member(
                    self.side,
                    id,
                    unit.sight,
                    self.candidates.iter().map(|c| c.0),
                )
            {
                self.dispatch_ids.push(id);
            }
        }
        if moving == 0 && self.dispatch_ids.is_empty() {
            return false;
        }
        self.dispatch_ids.sort_unstable();
        // Only actual recipients keep the team's active slot occupied.
        self.triggers.retain_dispatched(|id| {
            self.dispatch_ids.binary_search(&id).is_ok()
                || (self.shooters.binary_search_by_key(&id, |s| s.0).is_ok() && !b.order_idle(id))
        });
        self.triggers.record_outcome(true);
        self.produced_inf = 0;
        self.produced_veh = 0;
        self.squad.clear_choices();
        true
    }

    fn issue_attack(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        _share: &StrategyShare,
    ) -> usize {
        self.shooters.clear();
        self.candidates.clear();
        let Some(enemy) = self.threat.enemy() else {
            return 0;
        };
        if enemy == self.side || b.allied(self.side, enemy) {
            return 0;
        }
        let Some((ox, oy)) = self.own_base_cell(b) else {
            return 0;
        };
        // Read the current roster, including transfers since the last strategy
        // sample. Each id occurs once. Score ties retain distance and id order.
        for (index, u) in b.units().iter().enumerate() {
            if u.hp <= 0 || (u.side != self.side && u.side != enemy) {
                continue;
            }
            let definition = || {
                meta.get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .and_then(|tid| rules.get(tid))
            };
            if u.side == self.side {
                if self.triggers.eligible_for_assault(u.id)
                    && b.can_ai_attack_move(self.side, u.id)
                    && !definition().is_some_and(|t| t.harvester)
                {
                    self.shooters.push((u.id, u.x, u.y));
                }
            } else if (!b.is_cloaked(u.id) || b.cloak_detected_by(self.side, index))
                && (!b.is_disguised(u.id) || b.disguise_detected_by(self.side, u.id))
            {
                let threat = definition().map(techno_posed_threat).unwrap_or(1);
                self.candidates.push((u.id, u.x, u.y, threat));
            }
        }
        if self.candidates.is_empty() {
            return 0;
        }
        self.candidates
            .sort_unstable_by_key(|&(id, x, y, _)| (x.abs_diff(ox).max(y.abs_diff(oy)), id));
        if self.shooters.is_empty() {
            return 0;
        }
        assign_fire_targets(
            &self.shooters,
            &self.candidates,
            &mut self.fire_out,
            &mut self.assigned_round,
        );
        if self.fire_out.is_empty() {
            let (_, x, y, _) = self.candidates[0];
            self.dispatch_ids.clear();
            self.dispatch_ids.extend(self.shooters.iter().map(|s| s.0));
            return b.ai_attack_move_for(self.side, &self.dispatch_ids, x, y);
        }
        self.fire_out
            .sort_unstable_by_key(|&(sid, _, x, y)| (x, y, sid));
        let mut accepted = 0;
        for group in self.fire_out.chunk_by(|a, b| a.2 == b.2 && a.3 == b.3) {
            self.dispatch_ids.clear();
            self.dispatch_ids.extend(group.iter().map(|s| s.0));
            accepted += b.ai_attack_move_for(self.side, &self.dispatch_ids, group[0].2, group[0].3);
        }
        accepted
    }

    fn respond_to_hit(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        share: &StrategyShare,
        victim: u32,
        attacker: u32,
    ) {
        let Some(source) = super::techno_for(meta, rules, attacker) else {
            return;
        };
        let budget = response_budget(techno_posed_threat(source), self.kit.defense_response);
        if budget <= 0 {
            return;
        }
        let mut selection = DefenseSelection::new(budget);
        let role = |id: u32| {
            self.response_roles
                .binary_search_by_key(&id, |r| r.0)
                .ok()
                .map(|n| self.response_roles[n].1)
        };
        let own = share.roster.for_side(self.side);
        for kind in [KIND_INFANTRY, KIND_VEHICLE] {
            for member in own.iter().filter(|u| u.kind == kind) {
                let id = member.id;
                if role(id) == Some(false) {
                    continue;
                }
                let Some(t) = super::techno_for(meta, rules, id) else {
                    continue;
                };
                if t.harvester {
                    continue;
                }
                let threat = techno_posed_threat(t);
                let score = if b.ai_team_attacking(self.side, id, attacker) {
                    -threat
                } else {
                    let Some(distance) = b.response_distance(self.side, id, attacker) else {
                        continue;
                    };
                    let range = combat_range_lepton(b.current_weapon_range_256(id).unwrap_or(0));
                    defense_score(distance, range, combat_speed_lepton(t.speed), threat)
                };
                selection.consider(id, score, kind == KIND_INFANTRY, false);
                if selection.budget() <= 0 {
                    return;
                }
            }
        }
        let mut committed = 0i32;
        for &(id, _) in &selection.ranked()[..usize::from(selection.len())] {
            let Some(t) = super::techno_for(meta, rules, id) else {
                continue;
            };
            if !self
                .triggers
                .respond(b, self.side, id, attacker, victim, role(id) == Some(true))
            {
                continue;
            }
            committed = committed.saturating_add(techno_posed_threat(t));
            if committed > selection.budget() {
                let until = b.tick_count().saturating_add(self.kit.defense_delay);
                self.push_defense_cd(attacker, until);
                break;
            }
        }
    }

    fn push_defense_cd(&mut self, attacker_id: u32, until: u32) {
        if let Some(slot) = self.defense_cd.iter_mut().find(|s| s.0 == attacker_id) {
            slot.1 = until;
        } else {
            self.defense_cd.push((attacker_id, until));
        }
    }

    fn remember_plan_id(&mut self, id: u32) {
        self.plan_ids.push(id);
    }

    fn refresh_spatial(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        share: &StrategyShare,
    ) {
        let posed_of = |id: u32| -> i32 {
            meta.get(&id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| rules.get(tid))
                .map(techno_posed_threat)
                .unwrap_or(0)
        };
        // Limbo passengers whose carrier is this building count as garrison occupants.
        let occupants_of = |id: u32| -> u32 {
            b.passengers()
                .filter(|(carrier, u)| *carrier == id && u.hp > 0)
                .count() as u32
        };
        let is_air = |id: u32, _kind: u8, _x: i32, _y: i32| -> bool {
            meta.get(&id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| rules.get(tid))
                .is_some_and(|t| techno_is_airborne(t, rules))
        };
        let allied = |a: u8, c: u8| b.allied(a, c);
        // Shared roster path: first seat registers the field once; later seats
        // only rebuild their viewer grid (no per-seat full-army republish).
        if share.roster.len() > 0 {
            share.fill_spatial_for(
                b.tick_count(),
                self.side,
                b.map_width(),
                b.map_height(),
                self.kit.threat_per_occupant,
                &posed_of,
                &occupants_of,
                &is_air,
                &allied,
                &mut self.threat.spatial,
                &mut self.threat.air,
            );
        } else {
            let viewers = [self.side];
            refresh_field(
                &mut self.threat.spatial,
                &mut self.threat.air,
                b,
                &viewers,
                &posed_of,
                &occupants_of,
                &is_air,
                &allied,
            );
        }
    }

    /// Collect sellable Ready buildings for this seat.
    /// `fire_sale`: Sell_Back(1) bypasses Unsellable; recovery keeps the gate.
    fn sell_candidates(
        &self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        fire_sale: bool,
    ) -> Vec<SellCandidate> {
        let candidate = |u: &Unit, plan_order| {
            if u.side != self.side
                || u.hp <= 0
                || u.kind != KIND_BUILDING
                || b.buildup(u.id).is_some()
                || b.is_temporary_garrison(u.id)
            {
                return None;
            }
            let techno = rules.get(meta.get(&u.id)?.type_id.as_deref()?)?;
            if (!techno.undeploys_into.is_empty() && !techno.construction_yard)
                || (!fire_sale && techno.unsellable)
            {
                return None;
            }
            let purchase = if fire_sale {
                rules.soylent_or_cost(techno)
            } else {
                self.prices.refund(rules, techno, false)
            };
            let refund = ai_sell_refund(purchase, techno.wall, !fire_sale && techno.unsellable);
            Some(SellCandidate {
                id: u.id,
                refund,
                plan_order,
            })
        };
        if fire_sale {
            b.units().iter().filter_map(|u| candidate(u, 0)).collect()
        } else {
            // A starting yard or captured structure without a plan node must
            // never enter a recovery sale, even if it was built most recently.
            self.plan_ids
                .iter()
                .enumerate()
                .filter_map(|(i, &id)| candidate(&live_unit(b, id)?, i))
                .collect()
        }
    }

    /// Sell living buildings and credit the AI ledger.
    fn commit_sales(
        &mut self,
        b: &mut Battle,
        meta: &mut HashMap<u32, UnitMeta>,
        ids: &[u32],
        refunds: &[(u32, u32)],
    ) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let sold = b.sell_owned_structures(self.side, ids);
        let mut count = 0usize;
        for &id in &sold {
            if let Some((_, refund)) = refunds.iter().find(|(i, _)| *i == id) {
                self.credits = self.credits.saturating_add(*refund);
            }
            meta.remove(&id);
            // Spatial withdraw for sold footprint (occupy / threat grid).
            let viewers = [self.side];
            let allied = |a: u8, c: u8| b.allied(a, c);
            self.threat.spatial.withdraw(id, &viewers, &allied);
            self.threat.clear_lost_building(id);
            self.plan_ids.retain(|&planned| planned != id);
            count += 1;
        }
        if count > 0 {
            self.squad.clear_choices();
        }
        count
    }

    fn liquidate_buildings(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
    ) {
        let cands = self.sell_candidates(b, rules, meta, true);
        let mut ids = vec![0u32; cands.len()];
        let take = pick_liquidation_sales(&cands, &mut ids);
        if take == 0 {
            // Still drop any open job with a paid refund — fire-sale ends production.
            self.refund_all_jobs();
            self.squad.clear_choices();
            self.triggers.clear_active();
            return;
        }
        let mut refunds = vec![(0u32, 0u32); take];
        for i in 0..take {
            refunds[i] = (
                ids[i],
                cands
                    .iter()
                    .find(|c| c.id == ids[i])
                    .map(|c| c.refund)
                    .unwrap_or(0),
            );
        }
        let _ = self.commit_sales(b, meta, &ids[..take], &refunds[..take]);
        // 失厂 / 火卖后：已扣款任务必须退回 paid，不能静默丢单.
        self.refund_all_jobs();
        self.squad.clear_choices();
        self.triggers.clear_active();
    }

    /// True when the plan ran out of sale nodes and combatants should attack.
    fn recover_economy_sales(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
    ) -> bool {
        // IQ.RepairSell governs repairs, not emergency recovery.
        let _ = self.kit.allows_repair_sell(self.level);
        if self.plan_ids.is_empty() {
            return false;
        }
        // A refinery under construction can already owe this house a miner.
        if self.pending_free.iter().any(|&id| {
            live_unit(b, id).is_some_and(|u| u.side == self.side)
                && meta
                    .get(&id)
                    .and_then(|m| m.type_id.as_deref())
                    .and_then(|name| free_unit_for(rules, name))
                    .is_some_and(|t| t.harvester)
        }) {
            return false;
        }
        let (destinations, _) = count_resource_marks(b, rules, meta, self.side);
        let (refinery, miner, war) = self.economy_products(rules);
        let Some(target) = recovery_rebuild_target(
            refinery,
            miner,
            war,
            self.has_factory(rules, FACTORY_UNIT),
            destinations > 0,
        ) else {
            return false;
        };
        let Some((slot, mut producers)) = self.production_slot(rules, target) else {
            return false;
        };
        let need = self.prices.price(rules, target);
        let active = self
            .product_slot(rules, slot)
            .as_ref()
            .filter(|j| eq_id(&j.type_id, &target.id))
            .map(|j| j.cost.saturating_sub(j.paid));
        // An affordable balance on an existing order needs no intervention.
        // Other orders are refundable only after the sale decision.
        if self.credits >= active.unwrap_or(need)
            || (active.is_none()
                && target.kind == KIND_BUILDING
                && !self.within_build_limit(rules, target))
        {
            return false;
        }

        let mut candidates = self.sell_candidates(b, rules, meta, false);
        let mut ids = vec![0; candidates.len()];
        let mut sold = HashMap::<u16, u32>::new();
        let mut legacy = rules.ai_plan.is_none().then(|| self.owned.clone());
        let mut protected_at_cost = false;
        let (take, projected) = pick_recovery_sales(
            &mut candidates,
            self.credits,
            need,
            &mut ids,
            |id, at_cost| {
                let Some(t) = meta
                    .get(&id)
                    .and_then(|m| m.type_id.as_deref())
                    .and_then(|id| rules.get(id))
                else {
                    return false;
                };
                let producer = producer_slot(t) == Some(slot);
                // Do not fund an order by selling its last producer or one
                // of its mandatory inputs. Duplicate suppliers are expendable.
                if producer && producers == 1 {
                    protected_at_cost = at_cost;
                    return false;
                }
                let keep = if let Some(plan) = &rules.ai_plan {
                    plan.prerequisites(target.index, false, |i| {
                        let removed = sold.get(&i).copied().unwrap_or(0);
                        self.build_plan.count(i) > removed + u32::from(i == t.index)
                    })
                } else if let Some(owned) = &mut legacy {
                    let Some(idx) = owned.iter().position(|name| eq_id(name, &t.id)) else {
                        return false;
                    };
                    let name = owned.swap_remove(idx);
                    if meets_prerequisites(owned, target) {
                        true
                    } else {
                        owned.push(name);
                        false
                    }
                } else {
                    false
                };
                if keep {
                    producers -= u32::from(producer);
                    *sold.entry(t.index).or_default() += 1;
                } else {
                    protected_at_cost = at_cost;
                }
                keep
            },
        );
        if take == 0 {
            return false;
        }
        let exhausted = ids[take - 1] == self.plan_ids[0];
        let refunds: Vec<_> = candidates.iter().map(|c| (c.id, c.refund)).collect();
        if self.commit_sales(b, meta, &ids[..take], &refunds) != take {
            return false;
        }
        self.refresh(b, rules, meta);
        if projected < need || (projected == need && !protected_at_cost) {
            return true;
        }
        self.refund_all_jobs();
        self.strategy.production = if target.kind == KIND_BUILDING {
            strategy::ProductionMode::Mixed
        } else {
            strategy::ProductionMode::UnitsFirst
        };
        !self.try_start(rules, &target.id) || exhausted
    }

    /// A new recruit or a factory exit invalidates both the cached selection
    /// and the old row quantities. Refill directly from the current request.
    fn refresh_recruit_needs(&mut self) {
        self.squad.clear_choices();
        let squad = &mut self.squad;
        self.triggers.emit_needs(&mut |need| squad.offer_need(need));
    }

    /// Squad / AITrigger team production via [`SquadProduction`].
    fn try_queue_squad(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        _meta: &HashMap<u32, UnitMeta>,
        _combat: u32,
    ) -> bool {
        // Feed needs from the active AITrigger recruit only (no preset wave seed).
        if self.squad.need_len() == 0 {
            self.refresh_recruit_needs();
        }
        if self.squad.need_len() == 0 {
            return false;
        }
        let fill = self.kit.fill_earliest_percent(self.level);
        let mut draw = |lo: i32, hi: i32| {
            if hi <= lo {
                lo
            } else {
                lo + b.next_ai_choice(0..=hi.abs_diff(lo)) as i32
            }
        };
        let mut started = false;
        for slot in [P_WAR, P_INFANTRY, P_AIR] {
            if self.product_slot(rules, slot).is_some() {
                continue;
            }
            let class = production::mobile_class(slot);
            if let Some(pick) = self
                .squad
                .choose_for_class(class, self.credits, fill, &mut draw)
            {
                if self
                    .squad
                    .type_for_choice(class, pick)
                    .is_some_and(|id| self.try_start(rules, &id))
                {
                    started = true;
                } else {
                    self.squad.clear_class(class);
                }
            }
        }
        started
    }

    /// True when any active squad need is affordable right now.
    fn squad_need_affordable(&self, rules: &Rules) -> bool {
        let mut affordable = false;
        self.triggers.emit_needs(&mut |need| {
            if need.cost > 0 && self.credits >= need.cost {
                if let Some(tid) = need.type_id() {
                    if self.can_afford(rules, tid) {
                        affordable = true;
                    }
                }
            }
        });
        affordable
    }

    /// Compare the last ready building ids with the current sorted roster.
    fn detect_building_losses(&mut self, b: &Battle, _meta: &HashMap<u32, UnitMeta>) {
        self.threat.refresh_lost_buildings(b, self.side);
        self.plan_ids.retain(|&id| {
            super::unit_by_sorted_id(b.units(), id)
                .is_some_and(|u| u.hp > 0 && u.side == self.side && u.kind == KIND_BUILDING)
        });
        for &id in &self.owned_building_ids {
            if let Some(u) = super::unit_by_sorted_id(b.units(), id) {
                if u.hp > 0 && u.side != self.side {
                    self.threat.note_lost_building(id, u.side, u.x, u.y);
                }
            }
        }
        self.owned_building_ids.clear();
        self.owned_building_ids.extend(
            b.units()
                .iter()
                .filter(|u| {
                    u.side == self.side
                        && u.hp > 0
                        && u.kind == KIND_BUILDING
                        && b.buildup(u.id).is_none()
                })
                .map(|u| u.id),
        );
    }

    /// Move an idle engineer toward a lost capturable building (real order).
    fn try_reclaim_lost(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) -> bool {
        let Some((lost_id, owner, x, y)) = self.threat.lost_building() else {
            return false;
        };
        // Confirm still living under a hostile / foreign owner.
        let Some(target) = b.units().iter().find(|u| u.id == lost_id && u.hp > 0) else {
            self.threat.clear_lost_building(lost_id);
            return false;
        };
        if target.side == self.side {
            self.threat.clear_lost_building(lost_id);
            return false;
        }
        let _ = owner;
        let engineer_name = rules.general.engineer_type.as_str();
        let mut eng_id = None;
        for u in b.units() {
            if u.side != self.side || u.hp <= 0 || u.kind != KIND_INFANTRY {
                continue;
            }
            if !b.free_for_task(u.id) {
                continue;
            }
            let tid = meta
                .get(&u.id)
                .and_then(|m| m.type_id.as_deref())
                .unwrap_or("");
            let is_eng = if engineer_name.is_empty() {
                eq_id(tid, "ENGINEER") || eq_id(tid, "SENGINEER") || eq_id(tid, "YENGINEER")
            } else {
                eq_id(tid, engineer_name)
            };
            if is_eng {
                eng_id = Some(u.id);
                break;
            }
        }
        let Some(id) = eng_id else {
            return false;
        };
        b.ai_move_for(self.side, &[id], x, y);
        true
    }

    fn collect_idle_combat(
        &self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) -> Vec<u32> {
        let mut ids = Vec::new();
        for unit in b.units() {
            if unit.side != self.side || unit.hp <= 0 || unit.kind == KIND_BUILDING {
                continue;
            }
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
        ids.sort_unstable();
        ids
    }
}

/// Mirror player catalog gates: no negative/over-cap tech, no zero-cost spam.
fn legal_produce_with(kit: &AiRuleKit, techno: &Techno) -> bool {
    techno.cost > 0 && kit.admits_tech(techno.tech_level)
}

fn techno_armed(techno: &Techno) -> bool {
    techno.primary.as_ref().is_some_and(|w| w.damage > 0)
        || techno.secondary.as_ref().is_some_and(|w| w.damage > 0)
}

fn techno_posed_threat(techno: &Techno) -> i32 {
    // Stripped test / partial catalogs often omit Primary; treat living combat
    // mobiles (non-building, non-harvester) as armed for response / fire scores.
    let armed = techno_armed(techno) || (!techno.harvester && techno.kind != KIND_BUILDING);
    posed_threat(
        techno.threat_posed,
        techno.cost,
        armed,
        techno.harvester,
        techno.search.barred || techno.search.insignificant,
    )
}

fn techno_is_airborne(techno: &Techno, rules: &Rules) -> bool {
    techno.mobility == 2 || rules.considered_aircraft(techno.index)
}

/// Difficulty row into Rules 难/中/易 arrays: hard=0, medium=1, easy=2.
pub(super) fn difficulty_row(level: u8) -> usize {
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
/// Also counts `Refinery=yes` / `Harvester=yes` so fixtures without explicit resource
/// flags still treat owned pads and miners as an economy pair.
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
        if flags.destination || techno.refinery {
            destinations = destinations.saturating_add(1);
        }
        if flags.gatherer || techno.harvester {
            gatherers = gatherers.saturating_add(1);
        }
    }
    (destinations, gatherers)
}

fn has_harvester(b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>, side: u8) -> bool {
    count_harvesters(b, rules, meta, side) > 0
}

/// True when any ResourceGatherer / harvester on `side` is not order-idle.
fn any_busy_gatherer(b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>, side: u8) -> bool {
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
        if !(flags.gatherer || techno.harvester) {
            continue;
        }
        if !b.order_idle(unit.id) {
            return true;
        }
    }
    false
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

/// Same as [`count_army`] over a shared side roster (falls back when empty).
fn count_army_roster(
    roster: &threat::SideRoster,
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    side: u8,
) -> u32 {
    let slice = roster.for_side(side);
    if slice.is_empty() {
        return count_army(b, rules, meta, side);
    }
    let mut n = 0u32;
    for e in slice {
        if e.kind == KIND_BUILDING {
            continue;
        }
        let harvester = meta
            .get(&e.id)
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

fn spawn_mobile(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    job: &Job,
    side: u8,
    base: Option<rera21_sim::battle::HomeBase>,
    births: &mut Vec<(u32, i32, i32)>,
    launch: &mut Option<u32>,
) -> Result<u32, &'static str> {
    let techno = rules.get(&job.type_id).ok_or("invalid_type")?;
    super::factory::release_computer_product(
        b, rules, meta, next_id, techno, side, base, births, launch,
    )
}

#[cfg(test)]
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
        Rules::new(&training_sections())
    }

    fn training_sections() -> crate::rules::Sections {
        sections(&[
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
                "TestGun",
                &[
                    ("Damage", "25"),
                    ("Range", "5.5"),
                    ("ROF", "20"),
                    ("Warhead", "TestImpact"),
                ],
            ),
            (
                "TestImpact",
                &[(
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                )],
            ),
            (
                "E1",
                &[
                    ("Primary", "TestGun"),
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
                    ("Primary", "TestGun"),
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
        ])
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

    // Economy-only tests hold the world clock still. Give the planner a
    // known rival so that an assault can actually be dispatched.
    fn select_rival(ai: &mut Opponent, b: &Battle) {
        ai.threat.add_anger(SIDE_PLAYER, 5);
        ai.threat.rescan(b, ai.side);
        assert_eq!(ai.threat.enemy(), Some(SIDE_PLAYER));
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
        let refinery = b
            .units()
            .iter()
            .find(|u| {
                u.side == ai.side
                    && meta.get(&u.id).and_then(|m| m.type_id.as_deref()) == Some("GAREFN")
            })
            .unwrap();
        assert!(b.has_refinery_dock(refinery.id));
        assert_eq!(b.structure_size(refinery.id), Some((4, 3)));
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
    fn ready_structure_waits_for_the_last_covered_mineral_to_clear() {
        let rules = allied_free_unit_buildup_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        let mut ai = Opponent::new(10_000);
        ai.refresh(&b, &rules, &meta);
        assert!(ai.try_start(&rules, "GAPOWR"));
        let job = ai.job.as_mut().unwrap();
        job.ready = true;
        job.remaining = 0;
        let (w, h) = (job.w, job.h);
        // Leave one pad on the east side of the yard, with ore on its far corner.
        for y in 0..32 {
            for x in 0..32 {
                if !(6..6 + w).contains(&x) || !(2..2 + h).contains(&y) {
                    b.set_mineral_present(x, y, true);
                }
            }
        }
        b.set_mineral_present(5 + w, 1 + h, true);
        let id = next_id;
        ai.try_place(&mut b, &rules, &mut meta, &mut next_id);
        assert!(ai.job.as_ref().is_some_and(|j| j.ready));
        assert_eq!(next_id, id);
        assert!(!enemy_has(&meta, &b, "GAPOWR"));
        b.set_mineral_present(5 + w, 1 + h, false);
        ai.try_place(&mut b, &rules, &mut meta, &mut next_id);
        assert!(ai.job.is_none());
        assert!(enemy_has(&meta, &b, "GAPOWR"));
        assert!(b.units().iter().any(|u| u.id == id && (u.x, u.y) == (6, 2)));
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
        let abilities = crate::battle::abilities::SessionAbilities::default();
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
            ai.sweep_pending_into(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                FreeCredit::sides(&mut income, &abilities),
            );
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
            ("Countries", &[("0", "Sender"), ("1", "Recipient")]),
            ("Sender", &[("Side", "Nod"), ("CostUnitsMult", "0.5")]),
            ("Recipient", &[("Side", "GDI"), ("CostUnitsMult", "0.875")]),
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
            let mut abilities = crate::battle::abilities::SessionAbilities::default();
            abilities
                .set_seat_countries(&[(SIDE_A, "Sender".into()), (SIDE_B, "Recipient".into())]);
            let mut income = [0u32; 256];
            if b_before_a {
                c.sweep_pending_into(
                    &mut b,
                    &rules,
                    &mut meta,
                    &mut next_id,
                    FreeCredit::sides(&mut income, &abilities),
                );
                a.sweep_pending_into(
                    &mut b,
                    &rules,
                    &mut meta,
                    &mut next_id,
                    FreeCredit::sides(&mut income, &abilities),
                );
            } else {
                a.sweep_pending_into(
                    &mut b,
                    &rules,
                    &mut meta,
                    &mut next_id,
                    FreeCredit::sides(&mut income, &abilities),
                );
                c.sweep_pending_into(
                    &mut b,
                    &rules,
                    &mut meta,
                    &mut next_id,
                    FreeCredit::sides(&mut income, &abilities),
                );
            }
            assert_eq!(income[usize::from(SIDE_B)], 485, "refund follows B owner");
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
            assert_eq!(c.credits, b_before + 485, "B receives its own country rate");
            assert_eq!(b.credits(), player_before);
            assert!(a.pending_free.is_empty());

            // Repeat sweep+tick: no second refund.
            let mut income2 = [0u32; 256];
            a.sweep_pending_into(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                FreeCredit::sides(&mut income2, &abilities),
            );
            c.sweep_pending_into(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                FreeCredit::sides(&mut income2, &abilities),
            );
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
        let abilities = crate::battle::abilities::SessionAbilities::default();
        let mut income = [0u32; 256];
        // Defeated A is not ticked; only its pending queue is swept.
        a.sweep_pending_into(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            FreeCredit::sides(&mut income, &abilities),
        );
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

    // Run the movement clock as well as factory accounting. Hold the
    // opposing yard for the duration so production is measured in isolation.
    fn train_wave(
        ai: &mut Opponent,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        frames: u32,
        income: u32,
    ) {
        // One controller owns each seat. The independent hunter would
        // otherwise divert recruits before the team can be dispatched.
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        b.set_base_ai(true);
        assert!(b.status_set_invulnerable(1, frames + 1));
        let _ = configure_techno(b, 1, rules.get("GACNST").unwrap());
        for _ in 0..frames {
            b.tick();
            ai.tick(b, rules, meta, next_id, income);
        }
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
    fn configured_team_uses_the_country_and_live_condition_past_the_first_48_rows() {
        let mut input = training_sections();
        let mut triggers = Vec::new();
        for i in 0..60 {
            let country = if i == 59 { "British" } else { "French" };
            let condition = format!("0100000003000000{}", "00".repeat(24));
            triggers.push((
                format!("trigger{i}"),
                format!(
                    "Patrol,Alpha,{country},1,1,GAPILE,{condition},70,1,100,1,0,1,0,<none>,0,1,0"
                ),
            ));
        }
        triggers.push(("extra".into(), triggers.last().unwrap().1.clone()));
        input.insert("AITriggerTypes".into(), triggers);
        input.insert(
            "Alpha".into(),
            vec![
                ("TaskForce".into(), "Crew".into()),
                ("Max".into(), "1".into()),
            ],
        );
        input.insert("Crew".into(), vec![("0".into(), "2,E1".into())]);
        let rules = Rules::new(&input);
        assert_eq!(rules.skirmish_teams.len(), 61);
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        let mut ai = Opponent::new(10_000);
        ai.set_country("British");
        ai.refresh(&b, &rules, &meta);
        select_rival(&mut ai, &b);
        ai.advance_triggers(&mut b, &rules, &meta);
        assert!(ai.triggers.is_authored());
        assert_eq!(ai.triggers.active_desired(), None);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        ai.ai_clock += 5000;
        ai.refresh(&b, &rules, &meta);
        ai.advance_triggers(&mut b, &rules, &meta);
        assert_eq!(ai.triggers.active_desired(), Some(2));
        let mut other = Opponent::new(10_000);
        other.set_country("Germans");
        other.refresh(&b, &rules, &meta);
        select_rival(&mut other, &b);
        other.advance_triggers(&mut b, &rules, &meta);
        assert_eq!(other.triggers.active_desired(), None);

        let guard = spawn_named_near(
            &mut b,
            &rules,
            &mut meta,
            &mut next,
            "E1",
            (9, 10),
            SIDE_ENEMY,
        )
        .unwrap();
        let first = spawn_named_near(
            &mut b,
            &rules,
            &mut meta,
            &mut next,
            "E1",
            (10, 12),
            SIDE_ENEMY,
        )
        .unwrap();
        let second = spawn_named_near(
            &mut b,
            &rules,
            &mut meta,
            &mut next,
            "E1",
            (11, 12),
            SIDE_ENEMY,
        )
        .unwrap();
        ai.triggers.accept_delivery("E1", false, first);
        ai.triggers.accept_delivery("E1", false, first);
        assert_eq!(ai.triggers.active_produced(), 1);
        ai.triggers.accept_delivery("E1", false, second);
        assert!(!ai.triggers.eligible_for_assault(guard));
        assert!(b.power_damage(second, 1000, 1, SIDE_PLAYER, true) > 0);
        ai.advance_triggers(&mut b, &rules, &meta);
        assert_eq!(ai.triggers.active_produced(), 1);
        assert!(!ai.triggers.team_ready_to_attack(2));
        let replacement = spawn_named_near(
            &mut b,
            &rules,
            &mut meta,
            &mut next,
            "E1",
            (12, 13),
            SIDE_ENEMY,
        )
        .unwrap();
        ai.triggers.accept_delivery("E1", false, replacement);
        let mut share = StrategyShare::default();
        Opponent::prepare_strategy_share(&mut share, &b);
        assert!(ai.release_assault(&mut b, &rules, &meta, &share));
        assert!(b.order_idle(guard));
        assert!(!b.order_idle(first));
        assert!(!b.order_idle(replacement));
        ai.ai_clock += 5000;
        ai.advance_triggers(&mut b, &rules, &meta);
        assert_eq!(
            ai.triggers.active_desired(),
            None,
            "live team counts toward its Max"
        );
        for lost in [first, replacement] {
            assert!(b.power_damage(lost, 1000, 1, SIDE_PLAYER, true) > 0);
        }
        ai.ai_clock += 5000;
        ai.advance_triggers(&mut b, &rules, &meta);
        assert_eq!(ai.triggers.active_desired(), Some(2));
    }

    #[test]
    fn radar_progression_obeys_country_restrictions_and_does_not_duplicate_buildup() {
        let mut input = training_sections();
        input.insert("AITriggerTypes".into(), Vec::new());
        input
            .get_mut("General")
            .unwrap()
            .push(("PrerequisiteRadar".into(), "GAAIRC,AMRADR".into()));
        for (id, slot, gate) in [
            ("GAAIRC", "5", "ForbiddenHouses"),
            ("AMRADR", "6", "RequiredHouses"),
        ] {
            input
                .get_mut("BuildingTypes")
                .unwrap()
                .push((slot.into(), id.into()));
            input.insert(
                id.into(),
                vec![
                    ("Cost".into(), "1000".into()),
                    ("TechLevel".into(), "3".into()),
                    ("Prerequisite".into(), "GAREFN,GACNST".into()),
                    ("Owner".into(), "British,French,Americans".into()),
                    ("Strength".into(), "500".into()),
                    (gate.into(), "Americans".into()),
                ],
            );
        }
        let rules = Rules::new(&input);
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        for (country, expected) in [("Americans", "AMRADR"), ("British", "GAAIRC")] {
            let mut ai = Opponent::new(3_000);
            ai.set_country(country);
            ai.refresh(&b, &rules, &meta);
            ai.expanding.push(expected.into());
            assert!(ai.expand_technology(&rules));
            assert!(ai.job.is_none());
            ai.expanding.clear();
            assert!(ai.expand_technology(&rules));
            assert_eq!(ai.job.as_ref().unwrap().type_id, expected);
        }
    }

    #[test]
    fn empty_authored_table_does_not_create_a_default_wave() {
        let mut input = training_sections();
        input.insert("AITriggerTypes".into(), Vec::new());
        let rules = Rules::new(&input);
        let (mut b, meta, _) = skirmish_with_yards("GACNST", 1000);
        let mut ai = Opponent::new(10_000);
        ai.advance_triggers(&mut b, &rules, &meta);
        assert!(ai.triggers.is_authored());
        assert!(!ai.triggers.has_catalog());
        assert!(ai.triggers.active_desired().is_none());
    }

    #[test]
    fn mixed_team_dispatches_its_manual_weapons_without_recruiting_idle_guards() {
        let mut input = training_sections();
        input
            .get_mut("E1")
            .unwrap()
            .push(("CanPassiveAcquire".into(), "no".into()));
        let condition = format!("0100000003000000{}", "00".repeat(24));
        input.insert(
            "AITriggerTypes".into(),
            vec![(
                "patrol".into(),
                format!(
                    "Patrol,Alpha,British,1,1,GAPILE,{condition},70,1,100,1,0,1,0,<none>,0,1,0"
                ),
            )],
        );
        input.insert("Alpha".into(), vec![("TaskForce".into(), "Crew".into())]);
        input.insert(
            "Crew".into(),
            vec![("0".into(), "2,MTNK".into()), ("1".into(), "3,E1".into())],
        );
        let rules = Rules::new(&input);
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        let mut ai = Opponent::new(2000);
        ai.set_country("British");
        ai.refresh(&b, &rules, &meta);
        select_rival(&mut ai, &b);
        ai.advance_triggers(&mut b, &rules, &meta);
        assert!(ai.triggers.is_authored());
        let reserve = spawn_named_near(
            &mut b,
            &rules,
            &mut meta,
            &mut next,
            "E1",
            (13, 9),
            SIDE_ENEMY,
        )
        .unwrap();
        let mut team = vec![];
        for tid in ["MTNK", "MTNK", "E1", "E1", "E1"] {
            let id = spawn_named_near(
                &mut b,
                &rules,
                &mut meta,
                &mut next,
                tid,
                (13, 12),
                SIDE_ENEMY,
            )
            .unwrap();
            ai.triggers.accept_delivery(tid, false, id);
            team.push(id);
        }
        assert!(ai.triggers.team_ready_to_attack(5));
        let mut share = StrategyShare::default();
        Opponent::prepare_strategy_share(&mut share, &b);
        assert!(ai.release_assault(&mut b, &rules, &meta, &share));
        assert!(b.order_idle(reserve));
        assert!(team.iter().all(|&id| !b.order_idle(id)));
        for &id in &team[2..] {
            assert!(b.ai_team_attacking(SIDE_ENEMY, id, 1));
        }
    }

    #[test]
    fn mixed_recruit_spends_exact_budget_on_the_requested_types() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next_id);
        let mut ai = Opponent::new(2_000);
        ai.refresh(&b, &rules, &meta);
        ai.advance_triggers(&mut b, &rules, &meta);
        for (index, expected) in ["MTNK", "MTNK", "E1", "E1", "E1"].into_iter().enumerate() {
            assert!(ai.try_queue_squad(&mut b, &rules, &meta, index as u32));
            let job = ai.job.as_ref().expect("queued a member");
            assert_eq!(job.type_id, expected);
            let frames = job.remaining;
            for _ in 0..frames {
                b.tick();
                ai.progress_job(&mut b, &rules, &mut meta, &mut next_id);
            }
            assert!(ai.job.is_none());
            assert_eq!(ai.triggers.active_produced(), index as u32 + 1);
            assert_eq!(ai.squad.need_len(), 0);
        }
        assert_eq!(ai.credits, 0);
        assert_eq!((ai.produced_inf, ai.produced_veh), (3, 2));
        assert!(ai.triggers.team_ready_to_attack(5));
        assert!(!ai.try_queue_squad(&mut b, &rules, &meta, 5));
    }

    #[test]
    fn distinct_attackers_and_plan_nodes_retain_the_first_and_last() {
        let mut ai = Opponent::new(1_000);
        for id in 1..=96 {
            ai.push_defense_cd(id, id + 225);
            ai.remember_plan_id(id);
            ai.threat.note_lost_building(id, 4, 1, 2);
        }
        ai.push_defense_cd(1, 500);
        assert_eq!(ai.defense_cd.len(), 96);
        assert_eq!(ai.defense_cd[0], (1, 500));
        assert_eq!(ai.plan_ids.len(), 96);
        assert_eq!((ai.plan_ids[0], ai.plan_ids[95]), (1, 96));
        for id in 1..=96 {
            assert_eq!(ai.threat.lost_building(), Some((id, 4, 1, 2)));
            ai.threat.clear_lost_building(id);
        }
    }

    #[test]
    fn continues_waves_after_first_batch_and_replaces_lost_miner() {
        let mut rules = allied_rules();
        // Same one-miner budget as the single-seat production scenario.
        rules.harvesters_per_refinery = [1; 3];
        let (mut b, mut meta, mut next_id) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next_id);
        let mut ai = Opponent::new(12_000);
        select_rival(&mut ai, &b);
        train_wave(&mut ai, &mut b, &rules, &mut meta, &mut next_id, 6_000, 0);

        let combat = count_army(&b, &rules, &meta, SIDE_ENEMY);
        assert!(
            combat > WAVE_INF + WAVE_VEH,
            "after one 3+2 wave, counters must reset so later batches keep growing (got {combat}); \
             pending={:?}, wallet={}, units={:?}",
            ai.job.as_ref().map(|j| (&j.type_id, j.ready)),
            ai.credits,
            b.units()
        );
        assert!(
            enemy_has(&meta, &b, "CMIN"),
            "missing miner must be rebuilt from the war factory when affordable"
        );
        assert!(combat * 200 <= 12_000 - ai.credits);
        assert!(ai.credits < 12_000);
    }

    #[test]
    fn income_funds_past_first_wave_dry_budget_does_not_overspend() {
        let mut rules = allied_rules();
        rules.harvesters_per_refinery = [1; 3];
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
        select_rival(&mut dry_ai, &dry_b);
        train_wave(
            &mut dry_ai,
            &mut dry_b,
            &rules,
            &mut dry_meta,
            &mut dry_id,
            frames,
            0,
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
        select_rival(&mut wet_ai, &wet_b);
        train_wave(
            &mut wet_ai,
            &mut wet_b,
            &rules,
            &mut wet_meta,
            &mut wet_id,
            frames,
            1,
        );
        let wet_combat = count_army(&wet_b, &rules, &wet_meta, SIDE_ENEMY);
        assert!(
            wet_combat > WAVE_INF + WAVE_VEH,
            "with income must continue past the first 3 infantry + 2 vehicles (got {wet_combat})"
        );
        assert!(wet_combat * 200 <= wave_cost + frames - wet_ai.credits);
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
        select_rival(&mut ai, &b);
        train_wave(&mut ai, &mut b, &rules, &mut meta, &mut next_id, 3_000, 0);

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

    /// Unset MultiplayerAICM → 0 grant; explicit percent applies once on pre-income wallet.
    #[test]
    fn opening_grant_default_zero_and_explicit_before_income() {
        let (mut b0, mut m0, mut n0) = skirmish_with_yards("GACNST", 1000);
        let (mut b1, mut m1, mut n1) = skirmish_with_yards("GACNST", 1000);
        let (mut b2, mut m2, mut n2) = skirmish_with_yards("GACNST", 1000);

        let rules_default = allied_rules();
        assert_eq!(
            rules_default.general.multiplayer_aicm,
            [0, 0, 0],
            "allied fixture must not invent a fixed AICM subsidy"
        );
        let mut rules_explicit = allied_rules();
        rules_explicit.general.multiplayer_aicm = [10, 0, 0];

        // Hard seat + unset AICM: no opening subsidy.
        let mut none = Opponent::for_side(10_000, SIDE_ENEMY, 3);
        none.tick(&mut b0, &rules_default, &mut m0, &mut n0, 0);
        assert!(none.strategy.opening_applied);

        // Hard seat + 10% AICM, no income.
        let mut granted = Opponent::for_side(10_000, SIDE_ENEMY, 3);
        granted.tick(&mut b1, &rules_explicit, &mut m1, &mut n1, 0);
        assert!(granted.strategy.opening_applied);
        assert_eq!(
            granted.credits().saturating_sub(none.credits()),
            1_000,
            "explicit 10% of opening 10000 must land once; production spend must match"
        );

        // Same explicit AICM but +5000 income on the grant tick: grant still on 10000.
        let mut with_income = Opponent::for_side(10_000, SIDE_ENEMY, 3);
        with_income.tick(&mut b2, &rules_explicit, &mut m2, &mut n2, 5_000);
        assert_eq!(
            with_income.credits().saturating_sub(granted.credits()),
            5_000,
            "income must not inflate the opening grant base"
        );

        // Repeat tick: no second grant.
        let mid = with_income.credits();
        with_income.tick(&mut b2, &rules_explicit, &mut m2, &mut n2, 0);
        assert!(
            with_income.credits() <= mid,
            "opening grant must not re-apply on later ticks"
        );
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
    fn miner_recovery_accounts_for_refunds_only_after_selling() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        let mut ai = Opponent::for_side(1_400, SIDE_ENEMY, 2);
        ai.refresh(&b, &rules, &meta);
        ai.plan_ids = (3..next).collect();
        assert!(ai.try_start(&rules, "E1"));
        // Reproduce a progressive production charge with the last miner lost.
        ai.job.as_mut().unwrap().paid = 130;
        ai.credits = 1_270;
        assert!(!ai.economy_viable(&b, &rules, &meta));
        ai.recover_economy_sales(&mut b, &rules, &mut meta);
        assert!(meta.contains_key(&2), "the construction yard was sold");
        assert_eq!(ai.job.as_ref().unwrap().type_id, "CMIN");
        assert_eq!(ai.credits + ai.job.as_ref().unwrap().paid, 1_900);
        assert_eq!(ai.plan_ids, [3, 4, 6]);
        ai.job.as_mut().unwrap().remaining = 12;
        ai.recover_economy_sales(&mut b, &rules, &mut meta);
        assert_eq!(ai.job.as_ref().unwrap().remaining, 12);
        assert_eq!(ai.plan_ids, [3, 4, 6]);
    }

    #[test]
    fn miner_recovery_preserves_an_unplanned_yard_and_the_only_factory() {
        for (initial, wallet, plan, started, hunt) in [
            (0, 1300, vec![4, 6], false, true),
            (900, 1400, vec![3, 4, 6], true, false),
            (1000, 1500, vec![3, 4, 6], true, false),
            (1400, 1400, vec![3, 4, 6, 5], false, false),
        ] {
            let rules = allied_rules();
            let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
            seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
            let mut ai = Opponent::for_side(initial, SIDE_ENEMY, 2);
            ai.refresh(&b, &rules, &meta);
            ai.plan_ids = vec![3, 4, 6, 5];
            assert_eq!(ai.recover_economy_sales(&mut b, &rules, &mut meta), hunt);
            assert!(meta.contains_key(&2) && meta.contains_key(&4) && meta.contains_key(&6));
            assert_eq!(ai.plan_ids, plan);
            assert_eq!(
                ai.job.as_ref().map(|j| j.type_id.as_str()),
                started.then_some("CMIN")
            );
            assert_eq!(ai.credits + ai.job.as_ref().map_or(0, |j| j.paid), wallet);
        }
    }

    #[test]
    fn recovery_preserves_a_miner_when_the_remaining_balance_is_funded() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        let mut ai = Opponent::for_side(1_400, SIDE_ENEMY, 2);
        ai.refresh(&b, &rules, &meta);
        ai.plan_ids = (3..next).collect();
        assert!(ai.try_start(&rules, "CMIN"));
        let job = ai.job.as_mut().unwrap();
        job.paid = 900;
        job.remaining = 45;
        ai.credits = 500;
        ai.recover_economy_sales(&mut b, &rules, &mut meta);
        assert_eq!(ai.credits, 500);
        assert_eq!(ai.plan_ids, [3, 4, 5, 6]);
        let job = ai.job.unwrap();
        assert_eq!((job.paid, job.remaining), (900, 45));
    }

    #[test]
    fn recovery_waits_for_a_free_miner_and_preserves_liquidation() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        let mut ai = Opponent::for_side(1_000, SIDE_ENEMY, 2);
        ai.refresh(&b, &rules, &meta);
        ai.plan_ids = (3..next).collect();
        ai.pending_free.push(4);
        ai.recover_economy_sales(&mut b, &rules, &mut meta);
        assert_eq!(ai.credits, 1_000);
        assert!(ai.job.is_none());
        assert_eq!(ai.plan_ids, [3, 4, 5, 6]);
        ai.liquidate_buildings(&mut b, &rules, &mut meta);
        assert!((2..next).all(|id| !meta.contains_key(&id)));
    }

    #[test]
    fn recovery_keeps_the_last_prerequisite() {
        let mut input = training_sections();
        input
            .get_mut("CMIN")
            .unwrap()
            .push(("Prerequisite".into(), "GAPILE".into()));
        let rules = Rules::new(&input);
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        let mut ai = Opponent::for_side(1_000, SIDE_ENEMY, 2);
        ai.refresh(&b, &rules, &meta);
        ai.plan_ids = vec![5];
        ai.recover_economy_sales(&mut b, &rules, &mut meta);
        assert!(meta.contains_key(&5));
        assert_eq!(ai.credits, 1_000);
        assert!(ai.job.is_none());
    }

    #[test]
    fn emergency_recovery_does_not_use_normal_harvester_quotas() {
        for (level, quota) in [(1, "2"), (2, "0")] {
            let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
            assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
            seed_allied_army_base(&mut b, &allied_rules(), &mut meta, &mut next);
            let mut input = training_sections();
            input.insert("IQ".into(), vec![("Harvester".into(), "2".into())]);
            input
                .get_mut("General")
                .unwrap()
                .push(("HarvestersPerRefinery".into(), quota.into()));
            let rules = Rules::new(&input);
            let mut ai = Opponent::for_side(1_000, SIDE_ENEMY, level);
            ai.bind_rules(&rules);
            ai.refresh(&b, &rules, &meta);
            ai.plan_ids = (3..next).collect();
            ai.recover_economy_sales(&mut b, &rules, &mut meta);
            assert_eq!(ai.plan_ids, [3, 4, 6]);
            assert_eq!(ai.job.as_ref().unwrap().type_id, "CMIN");
        }
    }

    #[test]
    fn recovery_can_sell_a_redundant_producer_but_not_the_last_one() {
        let mut input = training_sections();
        input.get_mut("AI").unwrap().extend([
            ("BuildConst".into(), "GACNST".into()),
            ("BuildPower".into(), "GAPOWR".into()),
            ("BuildWeapons".into(), "GAWEAP".into()),
            ("BuildBarracks".into(), "GAPILE".into()),
        ]);
        let rules = Rules::new(&input);
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next, "GAWEAP", (18, 12));
        let mut ai = Opponent::for_side(0, SIDE_ENEMY, 2);
        ai.refresh(&b, &rules, &meta);
        ai.plan_ids = (3..next).collect();
        assert_eq!(ai.factory_count(&rules, P_WAR), 2);
        ai.recover_economy_sales(&mut b, &rules, &mut meta);
        assert_eq!(ai.factory_count(&rules, P_WAR), 1);
        assert_eq!(ai.plan_ids, [3, 4, 5, 6]);
        assert_eq!(ai.credits, 600);
        assert_eq!(
            ai.mobiles[usize::from(KIND_VEHICLE)]
                .as_ref()
                .unwrap()
                .type_id,
            "CMIN"
        );
    }

    #[test]
    fn recovery_refunds_all_factories_after_the_sale() {
        let mut input = training_sections();
        input.get_mut("AI").unwrap().extend([
            ("BuildConst".into(), "GACNST".into()),
            ("BuildPower".into(), "GAPOWR".into()),
            ("BuildWeapons".into(), "GAWEAP".into()),
            ("BuildBarracks".into(), "GAPILE".into()),
        ]);
        let rules = Rules::new(&input);
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        let mut ai = Opponent::for_side(2_400, SIDE_ENEMY, 2);
        ai.refresh(&b, &rules, &meta);
        ai.plan_ids = (3..next).collect();
        assert!(production::separate_lanes(&rules));
        assert!(ai.try_start(&rules, "GAPOWR"));
        assert!(ai.try_start(&rules, "E1"));
        assert!(ai.try_start(&rules, "MTNK"));
        assert_eq!(ai.credits, 700);
        ai.recover_economy_sales(&mut b, &rules, &mut meta);
        assert_eq!(ai.credits, 2_300);
        assert_eq!(ai.plan_ids, [4, 6]);
        assert!(ai.job.is_none());
        assert!(ai.mobiles[usize::from(KIND_INFANTRY)].is_none());
        let replacement = ai.mobiles[usize::from(KIND_VEHICLE)].as_mut().unwrap();
        assert_eq!(replacement.type_id, "CMIN");
        replacement.remaining = 12;
        ai.recover_economy_sales(&mut b, &rules, &mut meta);
        assert_eq!(
            ai.mobiles[usize::from(KIND_VEHICLE)]
                .as_ref()
                .unwrap()
                .remaining,
            12
        );
        assert_eq!(ai.credits, 2_300);
    }

    #[test]
    fn ra2_scalar_quota_replaces_and_tops_up_without_bypassing_iq_or_busy_miners() {
        let mut input = training_sections();
        let general = input.get_mut("General").unwrap();
        general
            .iter_mut()
            .find(|(k, _)| k == "HarvestersPerRefinery")
            .unwrap()
            .1 = "2".into();
        input.insert("IQ".into(), vec![("Harvester".into(), "2".into())]);
        let rules = Rules::new(&input);
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        let can_queue = |b: &Battle, meta: &HashMap<u32, UnitMeta>, level| {
            let mut ai = Opponent::for_side(5_000, SIDE_ENEMY, level);
            ai.bind_rules(&rules);
            ai.refresh(b, &rules, meta);
            ai.try_queue_economy_harvester(b, &rules, meta)
        };
        assert!(can_queue(&b, &meta, 2), "replace a destroyed miner");
        let first = spawn_named_near(
            &mut b,
            &rules,
            &mut meta,
            &mut next,
            "CMIN",
            (14, 8),
            SIDE_ENEMY,
        )
        .unwrap();
        assert!(!can_queue(&b, &meta, 1), "easy IQ remains below 2");
        assert!(
            can_queue(&b, &meta, 2),
            "one free miner does not fill the quota"
        );
        assert!(can_queue(&b, &meta, 3));
        b.ai_move_for(SIDE_ENEMY, &[first], 20, 8);
        assert!(
            !can_queue(&b, &meta, 2),
            "busy miner still delays production"
        );
        for _ in 0..400 {
            b.tick();
            if b.order_idle(first) {
                break;
            }
        }
        assert!(b.order_idle(first));
        assert!(can_queue(&b, &meta, 2));
        spawn_named_near(
            &mut b,
            &rules,
            &mut meta,
            &mut next,
            "CMIN",
            (14, 9),
            SIDE_ENEMY,
        )
        .unwrap();
        assert!(!can_queue(&b, &meta, 2), "two already serve this refinery");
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
    fn issue_attack_follows_selected_enemy_not_nearest_any_hostile() {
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

        let mut ai = Opponent::for_side(0, 1, 2);
        let mut share = StrategyShare::default();
        Opponent::prepare_strategy_share(&mut share, &b);
        // No rival yet → no nearest-any-side rush.
        ai.produced_veh = 1;
        assert!(!ai.release_assault(&mut b, &rules, &meta, &share));
        assert_eq!(ai.produced_veh, 1);
        assert!(
            b.order_idle(4),
            "idle army must hold without a selected enemy"
        );

        // Anger toward the nearer AI seat → wave targets that house only.
        ai.threat.add_anger(4, 5);
        ai.threat.rescan(&b, 1);
        assert_eq!(ai.threat.enemy(), Some(4));
        assert!(ai.release_assault(&mut b, &rules, &meta, &share));
        assert_eq!(ai.produced_veh, 0);
        assert!(
            !b.order_idle(4),
            "wave move must commit toward the selected enemy seat"
        );
    }

    #[test]
    fn busy_factory_keeps_producing_while_a_guard_defends_an_outlying_refinery() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next) = skirmish_with_yards("GACNST", 1000);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        seed_allied_army_base(&mut b, &rules, &mut meta, &mut next);
        let refinery = next;
        seed_enemy_building(&mut b, &rules, &mut meta, &mut next, "GAREFN", (18, 14));
        let mut tank = |side, cell, range| {
            let id =
                spawn_named_near(&mut b, &rules, &mut meta, &mut next, "MTNK", cell, side).unwrap();
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: 300,
                    range_256: range * 256,
                    damage: 1,
                    rof: 30,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    targets: 1,
                    secondary: None,
                }
            ));
            id
        };
        let guard = tank(SIDE_ENEMY, (15, 13), 1);
        let air = tank(SIDE_PLAYER, (19, 12), 7);
        let raider = tank(SIDE_PLAYER, (23, 13), 7);
        assert!(b.set_mobility(air, rera21_sim::battle::MOBILITY_FLY));
        assert!(b.set_air_height(air, 512));
        assert_eq!(b.response_distance(SIDE_ENEMY, guard, air), None);
        let mut ai = Opponent::new(5000);
        ai.refresh(&b, &rules, &meta);
        assert!(ai.try_start(&rules, "MTNK"));
        let remaining = ai.job.as_ref().unwrap().remaining;
        b.attack(&[air, raider], refinery);
        let mut fired = [false; 2];
        for _ in 0..90 {
            b.tick();
            for &(victim, _, _, source, _, damage) in b.settled_wounds() {
                if victim == refinery && damage > 0 {
                    fired[0] |= source == air;
                    fired[1] |= source == raider;
                }
            }
            ai.tick(&mut b, &rules, &mut meta, &mut next, 0);
            if fired == [true, true] {
                break;
            }
        }
        assert_eq!(fired, [true, true]);
        assert!(b.ai_team_attacking(SIDE_ENEMY, guard, raider));
        let job = ai.job.as_ref().unwrap();
        assert_eq!(job.type_id, "MTNK");
        assert!(job.remaining < remaining);
    }

    #[test]
    fn base_defense_tracks_the_actual_firer_independently_of_wave_planning() {
        let rules = allied_rules();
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
                side: 1,
                x: 4,
                y: 4,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 10,
                y: 4,
                hp: 400,
                kind: KIND_VEHICLE,
            },
            Unit {
                id: 4,
                side: 1,
                x: 3,
                y: 4,
                hp: 300,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        b.set_economy(10_000);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        let mut meta = HashMap::new();
        for (id, tid, hp) in [
            (1u32, "GACNST", 1000),
            (2, "GACNST", 1000),
            (3, "MTNK", 400),
            (4, "MTNK", 300),
        ] {
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(tid.into()),
                    max_hp: Some(hp),
                    sight: Some(4),
                },
            );
        }
        let _ = b.configure(
            3,
            UnitSpec {
                max_hp: 400,
                range_256: 7 * 256,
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
                range_256: 256,
                damage: 1,
                rof: 30,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                targets: 3,
                secondary: None,
            },
        );
        assert!(b.order_idle(4));
        let mut ai = Opponent::for_side(0, 1, 2);
        let mut share = StrategyShare::default();
        Opponent::prepare_strategy_share(&mut share, &b);
        assert!(ai.threat.enemy().is_none());
        ai.issue_attack(&mut b, &rules, &meta, &share);
        assert!(b.order_idle(4), "proximity alone does not call for rescue");
        b.attack(&[3], 2);
        let mut next_id = 5;
        for _ in 0..90 {
            b.tick();
            let hit = b
                .settled_wounds()
                .iter()
                .any(|&(victim, side, kind, firer, _, damage)| {
                    (victim, side, kind, firer) == (2, 1, KIND_BUILDING, 3) && damage > 0
                });
            assert!(
                b.order_idle(4),
                "a distant guard should not anticipate the hit"
            );
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
            if hit {
                break;
            }
        }
        assert!(
            live_unit(&b, 2).unwrap().hp < 1000,
            "the building must actually take damage"
        );
        assert!(
            b.ai_team_attacking(1, 4, 3),
            "damage must dispatch a defender even without an assault"
        );
    }

    #[test]
    fn combat_wounds_drive_anger_and_building_attack_latch() {
        let rules = allied_rules();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 10,
                y: 10,
                hp: 500,
                kind: KIND_VEHICLE,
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
                hp: 400,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        let mut meta = HashMap::new();
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        // Synthetic wound packet path: note_damage + building latch mirror apply_combat_wounds.
        let mut ai = Opponent::for_side(5_000, 1, 2);
        ai.note_damage(4, 200, 1000, 3000);
        ai.strategy.note_building_attack(b.tick_count(), 4);
        ai.threat.rescan(&b, 1);
        assert_eq!(ai.threat.enemy(), Some(4));
        assert_eq!(ai.strategy.last_attacker_side, 4);
        assert!(ai.threat.anger_of(4) > 0);
        let _ = (rules, meta);
    }

    #[test]
    fn production_mode_flips_after_building_exit() {
        let rules = allied_rules();
        let mut ai = Opponent::for_side(5_000, 1, 2);
        assert!(!ai.strategy.production.prioritize_units());
        // Below cutoff + building exit → units-first.
        ai.credits = 100;
        let (mut b, _, _) = skirmish_with_yards("GACNST", 1000);
        ai.note_production_exit(&mut b, &rules, true);
        assert!(ai.strategy.production.prioritize_units());
    }

    #[test]
    fn strategy_draws_once_per_due_visit_from_the_scenario_stream() {
        for seed in [3, 21, 741] {
            let make = || {
                let mut b = Battle::new(
                    8,
                    8,
                    vec![
                        Unit {
                            id: 1,
                            kind: KIND_BUILDING,
                            side: 0,
                            x: 1,
                            y: 1,
                            hp: 100,
                        },
                        Unit {
                            id: 2,
                            kind: KIND_BUILDING,
                            side: 1,
                            x: 5,
                            y: 5,
                            hp: 100,
                        },
                    ],
                    vec![false; 64],
                );
                assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
                b.seed_scenario(seed);
                b
            };
            let mut expected = make();
            let mut b = make();
            let mut ai = Opponent::for_side(8000, 1, 2);
            ai.advance_threat(&mut b);
            let due = 105 + expected.next_ai_choice(1..=7);
            assert_eq!(ai.threat.next_strategy_tick(), due);
            ai.advance_threat(&mut b);
            assert_eq!(
                b.next_ai_choice(0..=65535),
                expected.next_ai_choice(0..=65535)
            );
        }
    }

    #[test]
    fn threat_advance_on_tick_is_repeatable_and_clears_gone_rival() {
        let rules = allied_rules();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 20,
                y: 20,
                hp: 500,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: 1,
                x: 2,
                y: 2,
                hp: 500,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 3,
                side: 4,
                x: 8,
                y: 2,
                hp: 500,
                kind: KIND_BUILDING,
            },
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        let mut meta = HashMap::new();
        let mut next_id = 10;
        let mut ai = Opponent::for_side(8_000, 1, 2);
        // Damage packet must raise anger the same way as a direct add.
        ai.note_damage(4, 100, 100, 400);
        ai.threat.rescan(&b, 1);
        assert_eq!(ai.threat.enemy(), Some(4));
        assert!(ai.threat.anger_of(4) > 0);

        // First strategy step on tick 0 arms the next gate; enemy kept.
        ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
        assert_eq!(ai.threat.enemy(), Some(4));
        let gate = ai.threat.next_strategy_tick();
        assert!(gate > 0);

        // Same-tick re-entry must not re-roll the strategy gap.
        ai.advance_threat(&mut b);
        assert_eq!(ai.threat.next_strategy_tick(), gate);

        // Rival wiped → next strategy clears seat 4.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 20,
                y: 20,
                hp: 500,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: 1,
                x: 2,
                y: 2,
                hp: 500,
                kind: KIND_BUILDING,
            },
        ];
        let mut b2 = Battle::new(32, 32, units, vec![false; 1024]);
        assert!(b2.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        ai.threat.set_next_strategy_tick(0);
        ai.advance_threat(&mut b2);
        assert_ne!(ai.threat.enemy(), Some(4));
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
    fn an_idle_house_recovers_power_and_a_recast_refreshes_the_timer() {
        let mut ai = Opponent::new(1000);
        assert!(ai.grid_online());
        ai.apply_power_blackout(3);
        ai.decay_blackout();
        ai.apply_power_blackout(3);
        for _ in 0..3 {
            assert!(!ai.grid_online());
            ai.decay_blackout();
        }
        assert!(ai.grid_online());
    }

    #[test]
    fn ai_placement_acquires_prerequisites_and_power_while_expanding() {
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

        assert!(ai.owns("GAPOWR"));
        assert_eq!(ai.power_out, 200);
        assert!(ai.can_afford(&rules, "GAPILE"));
        while b.buildup(power_id).is_some() {
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
        }
        assert_eq!(b.buildup(power_id), None);

        // The production chain must still progress after acquiring the generator.
        for _ in 0..2_000 {
            b.tick();
            ai.tick(&mut b, &rules, &mut meta, &mut next_id, 0);
            if enemy_has(&meta, &b, "GAPILE") {
                break;
            }
        }
        assert!(
            enemy_has(&meta, &b, "GAPILE"),
            "AI can continue through to barracks"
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
        let mut share = StrategyShare::default();
        Opponent::prepare_strategy_share(&mut share, &b);
        ai.plan(&mut b, &rules, &mut meta, &share);
        assert_eq!(ai.job.as_ref().map(|j| j.type_id.as_str()), Some("CMIN"));
    }
}
