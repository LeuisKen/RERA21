//! House production / emergency mode and economy recovery gates.
//! Integer stand-in for NativeSkirmishEconomy + House AI_Building_Strategy transitions.
//!
//! Emergency / liquidation evaluation is driven from the seat strategy clock
//! (see `threat::ThreatState` + `Opponent::tick_with_share`), not every logic tick.
//! production and strategy frames share `threat::StrategyShare` (bases /
//! roster / hits) prepared once per tick — this module stays pure; seat code
//! supplies already-indexed inputs and asserts side bounds.

/// Production bias after a factory exit (0 build-first … 3 credit-starved).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(super) enum ProductionMode {
    BuildFirst = 0,
    Mixed = 1,
    UnitsFirst = 2,
    Starved = 3,
}

impl Default for ProductionMode {
    fn default() -> Self {
        Self::BuildFirst
    }
}

impl ProductionMode {
    pub(super) fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Mixed,
            2 => Self::UnitsFirst,
            3 => Self::Starved,
            _ => Self::BuildFirst,
        }
    }

    pub(super) fn as_u8(self) -> u8 {
        self as u8
    }

    /// Prefer mobile choosers over base nodes.
    pub(super) fn prioritize_units(self) -> bool {
        matches!(self, Self::UnitsFirst)
    }
}

/// Emergency posture (0 calm, 1 broke, 3 under attack, 4 liquidating).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(super) enum EmergencyMode {
    Calm = 0,
    Broke = 1,
    UnderAttack = 3,
    Liquidating = 4,
}

impl Default for EmergencyMode {
    fn default() -> Self {
        Self::Calm
    }
}

impl EmergencyMode {
    pub(super) fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Broke,
            3 => Self::UnderAttack,
            4 => Self::Liquidating,
            _ => Self::Calm,
        }
    }

    pub(super) fn as_u8(self) -> u8 {
        self as u8
    }

    pub(super) fn liquidating(self) -> bool {
        matches!(self, Self::Liquidating)
    }

    pub(super) fn defers_expansion(self) -> bool {
        matches!(self, Self::UnderAttack | Self::Liquidating | Self::Broke)
    }
}

/// Inputs for [`can_make_money`].
/// `has_base` should come from the shared [`super::threat::BaseIndex`] / seat
/// cache when a [`super::threat::StrategyShare`] is available for the tick.
#[derive(Clone, Copy, Debug)]
pub(super) struct EconomyResources {
    pub credits: u32,
    pub has_base: bool,
    pub has_destination: bool,
    pub has_gatherer: bool,
    pub has_war_factory: bool,
    pub refinery_cost: Option<u32>,
    pub war_factory_cost: Option<u32>,
    pub miner_cost: Option<u32>,
}

/// Reject sides outside the skirmish table (computer seat 160 → side 162).
#[inline]
pub(super) fn seat_in_range(side: u8) -> bool {
    (side as usize) < super::threat::SIDE_SLOTS
}

/// Per-seat strategy latch (production bias, emergency, building-attack clock).
#[derive(Clone, Debug, Default)]
pub(super) struct HouseStrategy {
    pub production: ProductionMode,
    pub emergency: EmergencyMode,
    /// Battle tick of the last hostile hit on an own building (`0` = never).
    pub last_building_attack: u32,
    /// Side index of that attacker (`u8::MAX` = unknown).
    pub last_attacker_side: u8,
    /// Next auto-repair attempt tick.
    pub next_repair_tick: u32,
    /// Opening credit boost already applied.
    pub opening_applied: bool,
}

impl HouseStrategy {
    pub(super) fn new() -> Self {
        Self {
            last_attacker_side: u8::MAX,
            ..Self::default()
        }
    }

    /// Record a hostile strike on an own building (anger / emergency clock).
    pub(super) fn note_building_attack(&mut self, tick: u32, attacker_side: u8) {
        self.last_building_attack = tick;
        self.last_attacker_side = attacker_side;
    }

    /// Advance emergency posture on a strategy tick. Returns true when the seat
    /// should skip ordinary production (liquidating / no factory left).
    pub(super) fn advance_emergency(
        &mut self,
        credits: u32,
        tick: u32,
        has_any_factory: bool,
    ) -> bool {
        self.emergency = next_emergency_mode(
            self.emergency,
            credits,
            tick,
            self.last_building_attack,
        );
        if self.emergency.liquidating() {
            return true;
        }
        // No factory: liquidate only after a known base loss / broke wallet.
        // Fresh undeployed seats (MCV only) must still be allowed to expand.
        if self.emergency != EmergencyMode::UnderAttack && !has_any_factory {
            if self.emergency == EmergencyMode::Broke || self.last_building_attack > 0 {
                self.emergency = EmergencyMode::Liquidating;
                return true;
            }
        }
        false
    }

    pub(super) fn on_production_exit(
        &mut self,
        building_exit: bool,
        credits: u32,
        cutoff: u32,
        has_barracks_factory_power: bool,
        roll_bit: bool,
    ) {
        self.production = next_production_mode(
            self.production,
            building_exit,
            credits,
            cutoff,
            has_barracks_factory_power,
            roll_bit,
        );
    }
}

/// Default `General.AIAlternateProductionCreditCutoff`.
pub(super) const DEFAULT_CREDIT_CUTOFF: u32 = 1000;

/// House AI_EconomyStateMachine after a successful production exit.
pub(super) fn next_production_mode(
    mode: ProductionMode,
    building_exit: bool,
    credits: u32,
    cutoff: u32,
    has_barracks_factory_power: bool,
    roll_bit: bool,
) -> ProductionMode {
    if mode == ProductionMode::Starved {
        return if credits > cutoff {
            ProductionMode::BuildFirst
        } else {
            ProductionMode::Starved
        };
    }
    if credits >= cutoff {
        return ProductionMode::BuildFirst;
    }
    match mode {
        ProductionMode::BuildFirst => {
            if building_exit {
                ProductionMode::UnitsFirst
            } else {
                ProductionMode::Mixed
            }
        }
        ProductionMode::Mixed => {
            if building_exit {
                ProductionMode::UnitsFirst
            } else {
                ProductionMode::Mixed
            }
        }
        ProductionMode::UnitsFirst => {
            if has_barracks_factory_power && roll_bit {
                ProductionMode::UnitsFirst
            } else if building_exit {
                ProductionMode::UnitsFirst
            } else {
                ProductionMode::Mixed
            }
        }
        ProductionMode::Starved => ProductionMode::Starved,
    }
}

/// House+emergency transitions on the strategy clock.
pub(super) fn next_emergency_mode(
    mode: EmergencyMode,
    credits: u32,
    tick: u32,
    last_building_attack: u32,
) -> EmergencyMode {
    if mode == EmergencyMode::Liquidating {
        return mode;
    }
    let attack_deadline = last_building_attack.saturating_add(900);
    if mode == EmergencyMode::UnderAttack {
        return if attack_deadline < tick {
            EmergencyMode::Calm
        } else {
            EmergencyMode::UnderAttack
        };
    }
    if tick < attack_deadline && last_building_attack > 0 {
        EmergencyMode::UnderAttack
    } else if credits < 25 {
        EmergencyMode::Broke
    } else {
        EmergencyMode::Calm
    }
}

/// Whether the seat can still fund its economy (refinery / miner / war factory).
pub(super) fn can_make_money(e: EconomyResources) -> bool {
    if e.has_destination && e.has_gatherer {
        return true;
    }
    let Some(war_cost) = e.war_factory_cost else {
        return false;
    };
    match (e.refinery_cost, e.miner_cost) {
        (None, Some(miner)) => {
            e.has_gatherer
                || (e.has_war_factory && e.credits >= miner)
                || (e.has_base && e.credits >= war_cost.saturating_add(miner))
        }
        (Some(refinery), None) => e.has_gatherer || (e.has_base && e.credits >= refinery),
        (None, None) => false,
        (Some(refinery), Some(miner)) => {
            if !e.has_destination {
                return e.has_base && e.credits > refinery;
            }
            (e.has_war_factory && e.credits >= miner)
                || (e.has_base
                    && (e.credits >= war_cost.saturating_add(miner) || e.credits >= refinery))
        }
    }
}

/// Resolve the product for an emergency rebuild before quoting its cost.
///
/// Returns `None` when economy lists cannot resolve a miner / refinery / war-factory
/// rebuild — callers must not sell in that case (missing AI.BuildRefinery /
/// General.HarvesterUnit must not invent a cash need).
pub(super) fn recovery_rebuild_target<T>(
    refinery: Option<T>,
    miner: Option<T>,
    war_factory: Option<T>,
    has_war_factory: bool,
    has_destination: bool,
) -> Option<T> {
    if miner.is_some() && has_war_factory && (has_destination || refinery.is_none()) {
        return miner;
    }
    if has_war_factory {
        refinery
    } else {
        refinery.or(war_factory)
    }
}

/// Opening wallet boost: trunc(credits × coefficient / 100).
/// Matches `nativeOpeningGrant` / `multiplyChopped(credits, coeff×0.01)` for integer percents.
pub(super) fn opening_grant(coefficient_percent: u32, starting_credits: u32) -> u32 {
    let scaled = u64::from(starting_credits).saturating_mul(u64::from(coefficient_percent));
    (scaled / 100) as u32
}

/// `nativeDifficultyValue`: hard=0, medium=1, easy=2; missing slot → `fallback`.
pub(super) fn native_difficulty_value(table: &[u32], level: u8, fallback: u32) -> u32 {
    table
        .get(AiRuleKit::row(level))
        .copied()
        .unwrap_or(fallback)
}

/// Auto-repair latch window from a delay factor (×225 / ×1800).
pub(super) fn repair_latch_range(delay_factor: u32) -> (u32, u32) {
    let lo = delay_factor.saturating_mul(225);
    let hi = delay_factor.saturating_mul(1800);
    (lo, hi.max(lo))
}

/// Repair step cost stand-in: max(1, trunc((cost / steps) × percent/100)).
pub(super) fn repair_cost(strength: i32, repair_step: i32, cost: u32, repair_percent: u32) -> u32 {
    let steps = if repair_step > 0 {
        strength / repair_step
    } else {
        0
    };
    let share = if steps > 0 {
        cost / steps as u32
    } else {
        cost
    };
    let paid = (u64::from(share) * u64::from(repair_percent) / 100) as u32;
    paid.max(1)
}

/// Default IQ thresholds ([IQ] Harvester / RepairSell / Production).
pub(super) const DEFAULT_IQ_HARVESTER: u8 = 2;
pub(super) const DEFAULT_IQ_REPAIR_SELL: u8 = 3;
pub(super) const DEFAULT_IQ_PRODUCTION: u8 = 5;

/// Default General.AIHateDelays hard / medium / easy.
pub(super) const DEFAULT_HATE_DELAYS: [u32; 3] = [30, 50, 70];

/// Default General.FillEarliestTeamProbability hard / medium / easy (percent).
pub(super) const DEFAULT_FILL_EARLIEST: [i32; 3] = [10, 20, 40];

/// Unset `General.MultiplayerAICM` → zero.
/// No fixed hard/medium subsidy when the key is missing.
pub(super) const DEFAULT_OPENING_PERCENT: [u32; 3] = [0, 0, 0];

/// Skirmish AI rule kit (difficulty / IQ / tech / hate) — filled from Rules when present.
#[derive(Clone, Copy, Debug)]
pub(super) struct AiRuleKit {
    pub hate_delays: [u32; 3],
    pub prefers_nearest: bool,
    pub fill_earliest: [i32; 3],
    pub defense_response: i32,
    pub defense_delay: u32,
    pub credit_cutoff: u32,
    pub credit_reserve: u32,
    pub threat_per_occupant: i32,
    pub iq_harvester: u8,
    pub iq_repair_sell: u8,
    pub iq_production: u8,
    pub opening_percent: [u32; 3],
    pub max_tech: i32,
    pub refund_percent_1000: u16,
}

impl Default for AiRuleKit {
    fn default() -> Self {
        Self {
            hate_delays: DEFAULT_HATE_DELAYS,
            prefers_nearest: false,
            fill_earliest: DEFAULT_FILL_EARLIEST,
            defense_response: 3,
            defense_delay: 225,
            credit_cutoff: DEFAULT_CREDIT_CUTOFF,
            credit_reserve: 1000,
            threat_per_occupant: 10,
            iq_harvester: DEFAULT_IQ_HARVESTER,
            iq_repair_sell: DEFAULT_IQ_REPAIR_SELL,
            iq_production: DEFAULT_IQ_PRODUCTION,
            opening_percent: DEFAULT_OPENING_PERCENT,
            max_tech: 10,
            refund_percent_1000: 500,
        }
    }
}

impl AiRuleKit {
    /// Difficulty row: hard=0, medium=1, easy=2.
    pub(super) fn row(level: u8) -> usize {
        match level {
            3 => 0,
            1 => 2,
            _ => 1,
        }
    }

    pub(super) fn hate_delay(&self, level: u8) -> u32 {
        self.hate_delays[Self::row(level)]
    }

    pub(super) fn fill_earliest_percent(&self, level: u8) -> i32 {
        self.fill_earliest[Self::row(level)].clamp(0, 100)
    }

    pub(super) fn opening_coefficient(&self, level: u8) -> u32 {
        self.opening_percent[Self::row(level)]
    }

    /// House IQ derived from skirmish difficulty (hard≥production, easy below harvester).
    pub(super) fn house_iq(level: u8) -> u8 {
        match level {
            3 => 5,
            1 => 1,
            _ => 3,
        }
    }

    /// The build plan only has an upper limit. A negative level takes a building
    /// away from human players and leaves it in the plan.
    pub(super) fn plans_tech(&self, tech_level: i32) -> bool {
        tech_level <= self.max_tech
    }

    pub(super) fn admits_tech(&self, tech_level: i32) -> bool {
        tech_level >= 0 && tech_level <= self.max_tech
    }

    pub(super) fn allows_harvester(&self, level: u8) -> bool {
        Self::house_iq(level) >= self.iq_harvester
    }

    pub(super) fn allows_repair_sell(&self, level: u8) -> bool {
        Self::house_iq(level) >= self.iq_repair_sell
    }

    pub(super) fn allows_production(&self, level: u8) -> bool {
        Self::house_iq(level) >= self.iq_production
    }

    pub(super) fn bind_loaded(&mut self, general: &crate::rules::General) {
        let ai = &general.skirmish_ai;
        let fallback = Self::default();
        self.bind_general(
            general.refund_percent_1000,
            Some(ai.credit_cutoff.unwrap_or(fallback.credit_cutoff)),
            general.multiplayer_aicm,
        );
        self.hate_delays = std::array::from_fn(|i| ai.hate_delays[i].unwrap_or(fallback.hate_delays[i]));
        self.fill_earliest = std::array::from_fn(|i| ai.fill_earliest[i].unwrap_or(fallback.fill_earliest[i]));
        self.prefers_nearest = ai.nearest_enemy.unwrap_or(fallback.prefers_nearest);
        self.credit_reserve = ai.credit_reserve.unwrap_or(fallback.credit_reserve);
        self.defense_response = ai.defense_response.unwrap_or(fallback.defense_response);
        self.defense_delay = ai.defense_delay.unwrap_or(fallback.defense_delay);
        self.threat_per_occupant = ai.threat_per_occupant.unwrap_or(fallback.threat_per_occupant);
        self.iq_harvester = ai.iq_harvester.unwrap_or(fallback.iq_harvester);
        self.iq_repair_sell = ai.iq_repair_sell.unwrap_or(fallback.iq_repair_sell);
        self.iq_production = ai.iq_production.unwrap_or(fallback.iq_production);
    }

    /// `multiplayer_aicm` is the hard/medium/easy opening percent triple
    /// (`General.MultiplayerAICM`; unset → `[0,0,0]`).
    pub(super) fn bind_general(
        &mut self,
        refund_percent_1000: u16,
        credit_cutoff: Option<u32>,
        multiplayer_aicm: [u32; 3],
    ) {
        self.refund_percent_1000 = refund_percent_1000;
        self.opening_percent = multiplayer_aicm;
        if let Some(c) = credit_cutoff {
            self.credit_cutoff = c;
        }
    }
}

/// One sellable building candidate for liquidation / economy recovery.
#[derive(Clone, Copy, Debug)]
pub(super) struct SellCandidate {
    pub id: u32,
    pub refund: u32,
    /// Higher indices sell first during recovery. Ignored for liquidation.
    pub plan_order: usize,
}

/// AI sell refund: full purchase value (Soylent/Cost). Walls always 0.
/// Human refundPercent is not applied to computer Sell_Back.
pub(super) fn ai_sell_refund(purchase: u32, wall: bool, unsellable: bool) -> u32 {
    if unsellable || wall {
        0
    } else {
        purchase
    }
}

/// Visit planned buildings in reverse order until projected cash exceeds the
/// rebuild cost. Stop on exact funding if the next sale would defeat the rebuild.
/// Writes up to `out.len()` ids; returns (count, projected_cash_after).
pub(super) fn pick_recovery_sales(
    candidates: &mut [SellCandidate],
    credits: u32,
    need: u32,
    out: &mut [u32],
    mut allow: impl FnMut(u32, bool) -> bool,
) -> (usize, u32) {
    if credits >= need || out.is_empty() {
        return (0, credits);
    }
    candidates.sort_unstable_by_key(|c| core::cmp::Reverse((c.plan_order, c.id)));
    let mut cash = credits;
    let mut written = 0;
    for c in candidates {
        if cash > need || written == out.len() {
            break;
        }
        if c.refund == 0 {
            continue;
        }
        if !allow(c.id, cash == need) {
            if cash == need {
                break;
            }
            continue;
        }
        out[written] = c.id;
        written += 1;
        cash = cash.saturating_add(c.refund);
    }
    (written, cash)
}

/// Fire-sale: every candidate including zero-refund walls (stable ascending id).
/// Retail Sell_Back(1) packs the whole base; walls still leave for 0 credits.
pub(super) fn pick_liquidation_sales(candidates: &[SellCandidate], out: &mut [u32]) -> usize {
    let mut ids: Vec<_> = candidates.iter().map(|c| c.id).collect();
    ids.sort_unstable();
    let take = ids.len().min(out.len());
    out[..take].copy_from_slice(&ids[..take]);
    take
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_base_sales_cover_all_plan_entries() {
        let mut cands: Vec<_> = (1..=96)
            .map(|id| SellCandidate {
                id,
                refund: 1,
                plan_order: id as usize,
            })
            .collect();
        let mut ids = vec![0; 96];
        assert_eq!(
            pick_recovery_sales(&mut cands, 0, 96, &mut ids, |_, _| true),
            (96, 96)
        );
        assert_eq!((ids[0], ids[95]), (96, 1));
        assert_eq!(pick_liquidation_sales(&cands, &mut ids), 96);
        assert_eq!((ids[0], ids[95]), (1, 96));
    }

    #[test]
    fn production_mode_starved_clears_above_cutoff() {
        let next = next_production_mode(ProductionMode::Starved, false, 1001, 1000, true, false);
        assert_eq!(next, ProductionMode::BuildFirst);
        let stay = next_production_mode(ProductionMode::Starved, true, 500, 1000, true, true);
        assert_eq!(stay, ProductionMode::Starved);
    }

    #[test]
    fn production_mode_build_exit_goes_units() {
        let next = next_production_mode(ProductionMode::BuildFirst, true, 100, 1000, false, false);
        assert_eq!(next, ProductionMode::UnitsFirst);
    }

    #[test]
    fn emergency_under_attack_window() {
        let mode = next_emergency_mode(EmergencyMode::Calm, 500, 100, 50);
        assert_eq!(mode, EmergencyMode::UnderAttack);
        let cleared = next_emergency_mode(EmergencyMode::UnderAttack, 500, 1000, 50);
        assert_eq!(cleared, EmergencyMode::Calm);
    }

    #[test]
    fn emergency_broke_when_poor() {
        assert_eq!(
            next_emergency_mode(EmergencyMode::Calm, 10, 1000, 0),
            EmergencyMode::Broke
        );
    }

    #[test]
    fn can_make_money_with_pair() {
        assert!(can_make_money(EconomyResources {
            credits: 0,
            has_base: true,
            has_destination: true,
            has_gatherer: true,
            has_war_factory: false,
            refinery_cost: Some(2000),
            war_factory_cost: Some(2000),
            miner_cost: Some(1400),
        }));
        assert!(!can_make_money(EconomyResources {
            credits: 100,
            has_base: true,
            has_destination: false,
            has_gatherer: false,
            has_war_factory: false,
            refinery_cost: Some(2000),
            war_factory_cost: Some(2000),
            miner_cost: Some(1400),
        }));
    }

    #[test]
    fn recovery_rebuild_skips_when_economy_lists_missing() {
        assert_eq!(
            recovery_rebuild_target::<u32>(None, None, None, false, false),
            None,
            "missing economy lists must not invent a sell need"
        );
        assert_eq!(
            recovery_rebuild_target(Some(2000), Some(1400), Some(2000), true, true),
            Some(1400),
            "miner rebuild when war factory + destination present"
        );
        assert_eq!(
            recovery_rebuild_target(Some(2000), Some(1400), Some(2000), false, false),
            Some(2000),
            "refinery rebuild when war factory absent"
        );
        assert_eq!(
            recovery_rebuild_target(None, None, Some(2000), true, false),
            None
        );
        assert_eq!(
            recovery_rebuild_target(None, None, Some(2000), false, false),
            Some(2000),
            "war factory is the last rebuild fallback"
        );
    }

    #[test]
    fn opening_grant_chops_percent() {
        assert_eq!(opening_grant(10, 10_000), 1_000);
        assert_eq!(opening_grant(0, 10_000), 0);
    }

    #[test]
    fn house_strategy_notes_and_liquidates() {
        let mut h = HouseStrategy::new();
        h.note_building_attack(40, 4);
        assert_eq!(h.last_attacker_side, 4);
        // Under attack with a factory: keep producing (do not skip).
        assert!(!h.advance_emergency(500, 50, true));
        assert_eq!(h.emergency, EmergencyMode::UnderAttack);
        // Under attack without factory still stays under-attack (not liquidating).
        assert!(!h.advance_emergency(500, 50, false));
        // Calm + no factory + never attacked → keep expanding (MCV deploy path).
        h.emergency = EmergencyMode::Calm;
        h.last_building_attack = 0;
        assert!(!h.advance_emergency(500, 2000, false));
        // Broke + no factory → liquidate.
        assert!(h.advance_emergency(10, 2000, false));
        assert!(h.emergency.liquidating());
    }

    #[test]
    fn ai_rule_kit_difficulty_gates() {
        let kit = AiRuleKit::default();
        assert!(kit.allows_harvester(2));
        assert!(!kit.allows_harvester(1));
        assert!(kit.allows_production(3));
        assert!(!kit.allows_production(2));
        assert!(kit.admits_tech(10));
        assert!(!kit.admits_tech(11));
        assert_eq!(kit.fill_earliest_percent(3), 10);
        assert_eq!(
            kit.opening_coefficient(2),
            0,
            "unset MultiplayerAICM must not invent a medium subsidy"
        );
    }

    #[test]
    fn opening_coefficient_default_zero_and_explicit_aicm() {
        let kit = AiRuleKit::default();
        assert_eq!(kit.opening_coefficient(3), 0);
        assert_eq!(kit.opening_coefficient(2), 0);
        assert_eq!(kit.opening_coefficient(1), 0);
        assert_eq!(native_difficulty_value(&[], 3, 0), 0);
        assert_eq!(native_difficulty_value(&[400, 0, 0], 3, 0), 400);
        assert_eq!(native_difficulty_value(&[400, 0, 0], 2, 0), 0);
        assert_eq!(native_difficulty_value(&[400], 2, 7), 7);

        let mut kit = AiRuleKit::default();
        kit.bind_general(500, None, [400, 0, 0]);
        assert_eq!(kit.refund_percent_1000, 500);
        assert_eq!(kit.opening_coefficient(3), 400);
        assert_eq!(kit.opening_coefficient(2), 0);
        assert_eq!(kit.opening_coefficient(1), 0);
        assert_eq!(opening_grant(400, 10_000), 40_000);
        assert_eq!(opening_grant(10, 10_000), 1_000);
    }

    #[test]
    fn seat_in_range_covers_one_sixty_computer_seats() {
        assert!(seat_in_range(0));
        assert!(seat_in_range(160));
        assert!(seat_in_range(super::super::threat::SIDE_MAX));
        assert!(!seat_in_range(255));
    }

    #[test]
    fn recovery_and_liquidation_sales() {
        let mut cands = [
            SellCandidate {
                id: 3,
                refund: 500,
                plan_order: 1,
            },
            SellCandidate {
                id: 5,
                refund: 800,
                plan_order: 4,
            },
            SellCandidate {
                id: 4,
                refund: 0,
                plan_order: 9,
            },
        ];
        let mut out = [0u32; 4];
        let (n, cash) = pick_recovery_sales(&mut cands, 100, 600, &mut out, |_, _| true);
        assert_eq!(n, 1);
        assert_eq!(out[0], 5);
        assert_eq!(cash, 900);
        // Starting cash equal to the quote never enters emergency recovery.
        assert_eq!(
            pick_recovery_sales(&mut cands, 900, 900, &mut out, |_, _| true),
            (0, 900)
        );
        // Reaching equality *during* sales still visits the next plan node.
        assert_eq!(
            pick_recovery_sales(&mut cands, 100, 900, &mut out, |_, _| true),
            (2, 1400)
        );
        assert_eq!(&out[..2], &[5, 3]);
        let n = pick_liquidation_sales(&cands, &mut out);
        assert_eq!(n, 3, "fire-sale keeps zero-refund walls");
        assert_eq!(&out[..3], &[3, 4, 5]);
        assert_eq!(ai_sell_refund(1000, true, false), 0);
        assert_eq!(ai_sell_refund(1000, false, false), 1000);
    }
}
