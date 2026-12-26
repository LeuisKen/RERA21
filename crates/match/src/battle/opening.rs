//! Mode opening: seats, factions, budgets, starting force, pause latch.
//!
//! Pure planning + deterministic draws. Session spawn / mask bind stay in
//! `battle.rs` (`NativeOpening` / `start_native`); this module supplies the
//! numbers and seat tables those paths consume.
//!
//! # Integrator wiring
//! `BattleSession::plan_opening` / `plan_opening_at` seed from the match identity;
//! pass map start cells into `plan_opening_at` for farthest bias. After native
//! spawn call `apply_opening_remainders`. Local pause uses `OpeningSync` through
//! `BattleSession::pause` / `MatchClock`.
//!
//! Baseline: `StartingUnitsGenerator`, `GameOptRandomGen`, `Game.init` opening
//! grants, `SoloPlayTurnManager` test pause.

use rera21_sim::map::occupancy::INFANTRY_SUB_CELLS;
use rera21_sim::time::random::Random;

use crate::rules::{MpDialog, Rules};

/// Sentinel: random country / color / start on the wire.
pub const RANDOM_COUNTRY: u8 = 10;
pub const RANDOM_COLOR: u8 = 8;
pub const RANDOM_START: u8 = 0;
/// Observer country id (excluded from combatant draws).
pub const OBS_COUNTRY: i8 = -3;

/// Eight cardinal offsets for native extra-unit spiral placement.
pub const START_DIRS: [(i32, i32); 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

/// Kind tags used by classic / native starting-force planners.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum StartKind {
    Infantry = 0,
    Vehicle = 1,
}

/// One combatant seat after random resolution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpeningSeat {
    pub side: u8,
    pub team: u8,
    /// 0 human, 1..=3 CPU difficulty, closed seats omitted from the plan.
    pub cpu: u8,
    /// Resolved index in the selected country table.
    pub country: u8,
    /// Resolved index in the selected color table.
    pub color: u8,
    /// Resolved start-location index.
    pub start: u8,
}

/// Raw seat before random country / color / start fills.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SeatDraft {
    pub side: u8,
    pub team: u8,
    pub cpu: u8,
    pub country: u8,
    pub color: u8,
    pub start: u8,
}

/// Budget knobs for skirmish opening credits and escort density.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpeningBudget {
    pub credits: u32,
    pub unit_count: u32,
}

impl Default for OpeningBudget {
    fn default() -> Self {
        Self {
            credits: 10_000,
            unit_count: 10,
        }
    }
}

impl OpeningBudget {
    /// Seed from `[MultiplayerDialogSettings]` Money / UnitCount.
    pub fn from_mp(mp: &MpDialog) -> Self {
        Self {
            credits: mp.money,
            unit_count: mp.unit_count.min(mp.max_unit_count).max(mp.min_unit_count),
        }
    }
}

/// Map identity + whether map INI may overlay rules (desktop `apply_map_rules_overlay`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MapOverride {
    pub map_id: String,
    pub rules_overlay: bool,
}

impl MapOverride {
    pub fn new(map_id: impl Into<String>, rules_overlay: bool) -> Self {
        Self {
            map_id: map_id.into(),
            rules_overlay,
        }
    }
}

/// Inputs for a deterministic opening plan.
#[derive(Clone, Debug)]
pub struct OpeningRequest {
    pub map: MapOverride,
    pub budget: OpeningBudget,
    pub seats: Vec<SeatDraft>,
    /// Country count available for random country draws.
    pub country_count: u8,
    /// Authored start-location count on the map.
    pub start_count: u8,
    /// Available multiplayer colors (normally 8).
    pub color_count: u8,
    /// Stock-economy native path (Yuri) uses cost budget instead of fixed mix.
    pub stock_economy: bool,
    /// Allow local pause / single-step (solo / test). Online keeps false.
    pub allow_pause: bool,
}

impl OpeningRequest {
    /// Build a request shell from rules `[MultiplayerDialogSettings]` + seats.
    pub fn from_rules(
        rules: &Rules,
        map: MapOverride,
        seats: Vec<SeatDraft>,
        start_count: u8,
        stock_economy: bool,
        allow_pause: bool,
    ) -> Self {
        let mp = rules.mp;
        let country_count = rules.countries().count().min(255) as u8;
        Self {
            map,
            budget: OpeningBudget::from_mp(&mp),
            seats,
            country_count: country_count.max(1),
            start_count,
            color_count: 8,
            stock_economy,
            allow_pause,
        }
    }
}

/// Planned starting unit line (name resolved by caller against rules).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartingLine {
    pub name_index: u16,
    pub kind: StartKind,
    pub count: u32,
}

/// One candidate techno for native / classic generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StartCandidate {
    pub name_index: u16,
    pub kind: StartKind,
    pub cost: u32,
    pub tech_level: i8,
    pub allowed_multiplayer: bool,
    /// Bitmask of countries that own this type (bit 0 = country 0).
    pub owners: u16,
}

/// Full opening plan ready for session apply.
#[derive(Clone, Debug)]
pub struct OpeningPlan {
    pub map: MapOverride,
    pub budget: OpeningBudget,
    pub seats: Vec<OpeningSeat>,
    /// Per-seat leftover credits after native stock spawn (empty when unused).
    pub remainders: Vec<u32>,
    pub allow_pause: bool,
    /// Stock-economy native budget path (Yuri) vs classic fixed mix (RA2).
    pub stock_economy: bool,
    /// Lobby tech-level ceiling from MpDialog (`None` until [`apply_mp_dialog`]).
    pub tech_level: Option<i8>,
    /// Crates appear for FieldHost bind.
    pub crates_appear: bool,
    /// MpDialog alliance gates for settlement / players.
    pub must_ally: bool,
    pub ally_change_allowed: bool,
}

/// Local / test pause latch for synced single-player stepping.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OpeningSync {
    paused: bool,
    step_pending: bool,
}

impl OpeningSync {
    pub const fn new() -> Self {
        Self {
            paused: false,
            step_pending: false,
        }
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn resume(&mut self) {
        self.paused = false;
        self.step_pending = false;
    }

    pub fn toggle(&mut self) -> bool {
        if self.paused {
            self.resume();
            false
        } else {
            self.pause();
            true
        }
    }

    pub const fn is_paused(self) -> bool {
        self.paused
    }

    /// Queue one sim step while paused. Returns false if not paused.
    pub fn request_step(&mut self) -> bool {
        if !self.paused {
            return false;
        }
        self.step_pending = true;
        true
    }

    /// Whether the host should emit exactly one tick this frame.
    pub fn take_step(&mut self) -> bool {
        if self.step_pending {
            self.step_pending = false;
            true
        } else {
            false
        }
    }

    /// Running gate for wall-clock → sim: unpaused, or paused with a pending step.
    pub fn should_run(&mut self) -> bool {
        if !self.paused {
            return true;
        }
        self.take_step()
    }
}

/// Resolve seats (random country / color / start) into a plan shell.
///
/// Without map start coordinates, random starts stay shuffle-only. Prefer
/// [`plan_opening_at`] when the host has waypoint cells.
pub fn plan_opening(req: &OpeningRequest, rng: &mut Random) -> Result<OpeningPlan, &'static str> {
    plan_opening_at(req, &[], rng)
}

/// Like [`plan_opening`], but bias the first random starts toward farthest map points.
///
/// `start_coords[i]` is the cell for 1-based start index `i + 1`. Empty / short
/// tables skip the farthest pass (shuffle still applies).
pub fn plan_opening_at(
    req: &OpeningRequest,
    start_coords: &[(i32, i32)],
    rng: &mut Random,
) -> Result<OpeningPlan, &'static str> {
    if req.map.map_id.is_empty() || req.map.map_id.len() > 128 {
        return Err("invalid_map");
    }
    if req.seats.is_empty() {
        return Err("missing_seats");
    }
    let seats = resolve_seats(
        &req.seats,
        req.country_count,
        req.color_count.max(1),
        req.start_count,
        start_coords,
        rng,
    )?;
    if !has_hostile_opponent(&seats) {
        return Err("no_hostile_seat");
    }
    Ok(OpeningPlan {
        map: req.map.clone(),
        budget: req.budget,
        seats,
        remainders: Vec::new(),
        allow_pause: req.allow_pause,
        stock_economy: req.stock_economy,
        tech_level: None,
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    })
}

/// Attach MpDialog alliance / tech / crates flags onto an already-planned opening.
pub fn apply_mp_dialog(plan: &mut OpeningPlan, mp: &MpDialog) {
    plan.tech_level = Some(mp.tech_level);
    plan.crates_appear = mp.crates;
    plan.must_ally = mp.must_ally;
    plan.ally_change_allowed = mp.ally_change_allowed;
    plan.budget = OpeningBudget::from_mp(mp);
}

/// Resolve random country / color / start without reallocating per draw beyond `out`.
pub fn resolve_seats(
    drafts: &[SeatDraft],
    country_count: u8,
    color_count: u8,
    start_count: u8,
    start_coords: &[(i32, i32)],
    rng: &mut Random,
) -> Result<Vec<OpeningSeat>, &'static str> {
    if country_count == 0 {
        return Err("missing_countries");
    }
    let colors = color_count.max(1);
    let mut used_color = vec![false; usize::from(colors)];
    let mut claimed = vec![false; usize::from(start_count)];
    let mut order = Vec::with_capacity(usize::from(start_count));
    for draft in drafts {
        if let Some(used) = used_color.get_mut(usize::from(draft.color)) {
            *used = true;
        }
        if draft.start != RANDOM_START && draft.start <= start_count {
            claimed[usize::from(draft.start - 1)] = true;
            order.push(draft.start);
        }
    }
    let mut available_colors: Vec<_> = (0..colors)
        .filter(|&color| !used_color[usize::from(color)])
        .collect();
    let fixed_n = order.len();
    order.extend((1..=start_count).filter(|&start| !claimed[usize::from(start - 1)]));
    // Only shuffle the free suffix. The order of random draws stays seed-stable.
    let available = &mut order[fixed_n..];
    for i in (1..available.len()).rev() {
        let j = rng.range_inclusive(0, i as u32) as usize;
        available.swap(i, j);
    }
    if order.len() >= 3 && !start_coords.is_empty() {
        reorder_starts_farthest(&mut order, start_coords, fixed_n);
    }
    let mut free = order[fixed_n..].iter().copied();

    let mut out = Vec::with_capacity(drafts.len());
    for d in drafts {
        let country = if d.country == country_count
            || (country_count < RANDOM_COUNTRY && d.country == RANDOM_COUNTRY)
        {
            rng.range_inclusive(0, u32::from(country_count.saturating_sub(1))) as u8
        } else if d.country < country_count {
            d.country
        } else {
            return Err("invalid_country");
        };

        let color = if d.color >= colors {
            if available_colors.is_empty() {
                return Err("out_of_colors");
            }
            let pick = rng.range_inclusive(0, available_colors.len() as u32 - 1) as usize;
            available_colors.remove(pick)
        } else {
            d.color
        };

        let start = if d.start == RANDOM_START {
            free.next().ok_or("missing_starts")?
        } else {
            d.start
        };

        out.push(OpeningSeat {
            side: d.side,
            team: d.team,
            cpu: d.cpu,
            country,
            color,
            start,
        });
    }
    Ok(out)
}

/// Reorder a start-index list so slots 1..3 prefer farthest map points.
///
/// `coords[i]` belongs to 1-based start index `i + 1`. `order` holds those
/// 1-based indices (fixed prefix already at the front). Fixed prefix stays pinned.
pub fn reorder_starts_farthest(order: &mut [u8], coords: &[(i32, i32)], fixed_prefix: usize) {
    let n = order.len();
    if n < 3 || coords.is_empty() {
        return;
    }
    for output in [1usize, 2] {
        if fixed_prefix.saturating_sub(1) >= output || output >= n {
            continue;
        }
        if let Some(src) = farthest_index(coords, order, output) {
            if src > output && src < n {
                let v = order[src];
                order.copy_within(output..src, output + 1);
                order[output] = v;
            }
        }
    }
    if n >= 4 && fixed_prefix.saturating_sub(1) < 3 {
        if let Some(src) = farthest_from_single(coords, order, 2, 3) {
            if src > 3 && src < n {
                let v = order[src];
                order.copy_within(3..src, 4);
                order[3] = v;
            }
        }
    }
}

fn start_coord(coords: &[(i32, i32)], start: u8) -> Option<(i32, i32)> {
    if start == 0 {
        return None;
    }
    coords.get(usize::from(start.saturating_sub(1))).copied()
}

/// Sum of squared Euclidean distances (deterministic; matches baseline farthest bias).
fn farthest_index(coords: &[(i32, i32)], order: &[u8], take: usize) -> Option<usize> {
    if take == 0 || take >= order.len() {
        return None;
    }
    let mut best_i = take;
    let mut best_d = i64::MIN;
    for (i, &idx) in order.iter().enumerate().skip(take) {
        let Some(p) = start_coord(coords, idx) else {
            continue;
        };
        let mut d = 0i64;
        for &oi in order.iter().take(take) {
            let Some(o) = start_coord(coords, oi) else {
                continue;
            };
            d = d.saturating_add(dist2(p.0, p.1, o.0, o.1));
        }
        if d >= best_d {
            best_d = d;
            best_i = i;
        }
    }
    Some(best_i)
}

fn farthest_from_single(
    coords: &[(i32, i32)],
    order: &[u8],
    origin: usize,
    from: usize,
) -> Option<usize> {
    if origin >= order.len() || from >= order.len() {
        return None;
    }
    let Some(o) = start_coord(coords, order[origin]) else {
        return None;
    };
    let mut best_i = from;
    let mut best_d = i64::MIN;
    for (i, &idx) in order.iter().enumerate().skip(from) {
        let Some(p) = start_coord(coords, idx) else {
            continue;
        };
        let d = dist2(p.0, p.1, o.0, o.1);
        if d >= best_d {
            best_d = d;
            best_i = i;
        }
    }
    Some(best_i)
}

fn dist2(ax: i32, ay: i32, bx: i32, by: i32) -> i64 {
    let dx = i64::from(ax.saturating_sub(bx));
    let dy = i64::from(ay.saturating_sub(by));
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

fn has_hostile_opponent(seats: &[OpeningSeat]) -> bool {
    let Some(player) = seats.iter().find(|s| s.cpu == 0) else {
        return seats.len() >= 2;
    };
    seats
        .iter()
        .any(|s| s.cpu > 0 && (player.team == 0 || s.team == 0 || s.team != player.team))
}

/// Native stock-economy budget: average owned cost × unit_count.
///
/// `average = trunc(((owned.len() >> 1) + total) / owned.len())` then `× unit_count`.
pub fn native_budget(unit_count: u32, candidates: &[StartCandidate], country_mask: u16) -> u32 {
    if unit_count == 0 {
        return 0;
    }
    let mut total = 0u64;
    let mut owned = 0u64;
    for c in candidates {
        if c.owners & country_mask != 0 {
            total += u64::from(c.cost);
            owned += 1;
        }
    }
    if owned == 0 {
        return 0;
    }
    let average = (owned / 2 + total) / owned;
    u32::try_from(average * u64::from(unit_count)).unwrap_or(u32::MAX)
}

/// Filter multiplayer-allowed infantry / vehicles under tech level.
pub fn native_starting_types<'a>(
    rules: &'a [StartCandidate],
    base_unit_indices: &[u16],
    tech_level: i8,
) -> Vec<StartCandidate> {
    rules
        .iter()
        .copied()
        .filter(|r| {
            r.allowed_multiplayer
                && r.tech_level <= tech_level
                && match r.kind {
                    StartKind::Infantry => true,
                    StartKind::Vehicle => !base_unit_indices.contains(&r.name_index),
                }
        })
        .collect()
}

/// Build [`StartCandidate`] rows from indexed Rules (country Owner + AllowedToStart).
///
/// `owners` bit i is set when Countries-list index i owns the type (Owner id match
/// only — no RequiredHouses / ForbiddenHouses / BuildLimit). Caps at 16 countries;
/// indices ≥ 16 are skipped (no bit collapse onto 15). Empty / `<none>` / `<random>`
/// Owner tokens set no country bits. Skips buildings, naval / water / fly types.
pub fn candidates_from_rules(rules: &Rules, tech_level: i8) -> Vec<StartCandidate> {
    let mut out = Vec::new();
    let countries: Vec<_> = rules.countries().collect();
    for techno in rules.iter() {
        if techno.kind > 1 {
            continue;
        }
        // Land escorts only: no ships, floaters, or aircraft.
        if techno.naval.naval || matches!(techno.mobility, 1 | 2) {
            continue;
        }
        // The multiplayer start flag and technology ceiling are independent
        // of the production menu's lower bound on TechLevel.
        if techno.tech_level > i32::from(tech_level) {
            continue;
        }
        if !rules.allowed_to_start(techno) {
            continue;
        }
        let kind = if techno.kind == 0 {
            StartKind::Infantry
        } else {
            StartKind::Vehicle
        };
        let mut owners = 0u16;
        // Starting-force ownership is Owner ∩ registry bit only (not prod gates).
        for country in &countries {
            let Some(bit) = country_index_bit(country.index) else {
                continue;
            };
            if owner_token_matches(techno, country.id.as_str()) {
                owners |= bit;
            }
        }
        out.push(StartCandidate {
            name_index: techno.index,
            kind,
            cost: techno.cost,
            tech_level: techno
                .tech_level
                .clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8,
            allowed_multiplayer: true,
            owners,
        });
    }
    out
}

/// True when `techno.owner` lists `country_id` (case-insensitive). Empty /
/// `<none>` / `<random>` never match a combatant country bit.
fn owner_token_matches(techno: &crate::rules::Techno, country_id: &str) -> bool {
    if techno.owner.is_empty() {
        return false;
    }
    techno.owner.iter().any(|raw| {
        let token = raw.trim();
        if token.is_empty()
            || token.eq_ignore_ascii_case("<none>")
            || token.eq_ignore_ascii_case("<random>")
        {
            return false;
        }
        token.eq_ignore_ascii_case(country_id)
    })
}

/// Bit for Countries-list index, or `None` when beyond the 16-bit mask.
fn country_index_bit(index: u16) -> Option<u16> {
    if index >= 16 {
        None
    } else {
        Some(1u16 << index)
    }
}

/// Rules `General.BaseUnit` indices (MCV / construction vehicles).
pub fn base_unit_indices(rules: &Rules) -> Vec<u16> {
    let mut out = Vec::with_capacity(rules.base_units.len());
    for name in &rules.base_units {
        if let Some(t) = rules.get(name) {
            out.push(t.index);
        }
    }
    out
}

/// Country ownership bit from a rules country id (`Country.index`). Indices ≥ 16 → 0.
pub fn country_bit(rules: &Rules, country_id: &str) -> u16 {
    rules
        .country(country_id)
        .and_then(|c| country_index_bit(c.index))
        .unwrap_or(0)
}

/// OR of non-passive combatant [`country_bit`] values (MultiplayPassive skipped).
pub fn countries_mask(rules: &Rules, country_ids: &[&str]) -> u16 {
    country_ids
        .iter()
        .fold(0u16, |mask, id| match rules.country(id) {
            Some(c) if !c.multiplay_passive => mask | country_bit(rules, id),
            _ => mask,
        })
}

/// Land escort candidates under tech level, with BaseUnit (MCV) vehicles removed.
pub fn escort_candidates(rules: &Rules, tech_level: i8) -> Vec<StartCandidate> {
    let base = base_unit_indices(rules);
    native_starting_types(&candidates_from_rules(rules, tech_level), &base, tech_level)
}

/// The public low-level helpers use a 16-bit registry mask. For larger
/// registries project the same Owner predicates onto two local groups:
/// the current country and all other countries sharing the budget. This also
/// keeps a shared type eligible for the average if one country rejects it.
fn escort_masks(
    rules: &Rules,
    candidates: &mut [StartCandidate],
    country: Option<&str>,
    pool: &[&str],
) -> (u16, u16) {
    if rules
        .countries()
        .all(|c| country_index_bit(c.index).is_some())
    {
        let seat = country.map_or(0, |id| countries_mask(rules, &[id]));
        return (seat, countries_mask(rules, pool));
    }
    let seat = country
        .and_then(|id| rules.country(id))
        .filter(|c| !c.multiplay_passive);
    let mut seat_in_pool = false;
    let mut others = Vec::new();
    for c in pool
        .iter()
        .filter_map(|id| rules.country(id))
        .filter(|c| !c.multiplay_passive)
    {
        if seat.is_some_and(|s| c.index == s.index) {
            seat_in_pool = true;
        } else {
            others.push(c.id.as_str());
        }
    }
    const CURRENT: u16 = 1;
    const OTHERS: u16 = 2;
    for candidate in candidates {
        candidate.owners = 0;
        let Some(techno) = rules.get_by_index(candidate.name_index) else {
            continue;
        };
        if seat.is_some_and(|c| owner_token_matches(techno, &c.id)) {
            candidate.owners |= CURRENT;
        }
        if others.iter().any(|id| owner_token_matches(techno, id)) {
            candidate.owners |= OTHERS;
        }
    }
    let current = if seat.is_some() { CURRENT } else { 0 };
    let mut shared = if seat_in_pool { CURRENT } else { 0 };
    if !others.is_empty() {
        shared |= OTHERS;
    }
    (current, shared)
}

/// Effective lobby tech ceiling: plan override or rules MpDialog.
pub fn plan_tech_level(plan: &OpeningPlan, rules: &Rules) -> i8 {
    plan.tech_level.unwrap_or(rules.mp.tech_level)
}

/// Spend a native budget: prefer vehicles while remainder > budget/3, else infantry.
/// Returns leftover credits. `spawn` returns whether placement succeeded.
///
/// Terminates when the budget is exhausted, both pools are empty, placement fails
/// 20 times, no owned candidates remain, or a zero-cost pick would never debit.
pub fn spawn_native_starting_units<F>(
    budget: u32,
    candidates: &[StartCandidate],
    country_mask: u16,
    rng: &mut Random,
    mut spawn: F,
) -> u32
where
    F: FnMut(StartCandidate) -> bool,
{
    spend_escort_budget(budget, candidates, country_mask, rng, |unit, _| spawn(unit))
}

fn spend_escort_budget(
    budget: u32,
    candidates: &[StartCandidate],
    country_mask: u16,
    rng: &mut Random,
    mut spawn: impl FnMut(StartCandidate, &mut Random) -> bool,
) -> u32 {
    if budget == 0 || country_mask == 0 {
        return 0;
    }
    let mut vehicles = Vec::new();
    let mut infantry = Vec::new();
    let mut eligible = false;
    for &unit in candidates {
        if unit.owners & country_mask == 0 || !unit.allowed_multiplayer {
            continue;
        }
        eligible = true;
        // A free type cannot debit the budget. Keep the remainder refundable.
        if unit.cost != 0 {
            match unit.kind {
                StartKind::Vehicle => vehicles.push(unit),
                StartKind::Infantry => infantry.push(unit),
            }
        }
    }
    if !eligible {
        // No eligible type for this country means the grant is skipped.
        return 0;
    }
    let mut remainder = budget;
    let mut failures = 0u32;
    let last_third = budget / 3;
    while remainder > 0 && failures < 20 {
        let pool = if remainder > last_third && !vehicles.is_empty() {
            &vehicles
        } else {
            &infantry
        };
        if pool.is_empty() {
            break;
        }
        let idx = rng.range_inclusive(0, (pool.len() as u32).saturating_sub(1)) as usize;
        let rule = pool[idx];
        if spawn(rule, rng) {
            remainder = remainder.saturating_sub(rule.cost);
        } else {
            failures = failures.saturating_add(1);
        }
    }
    remainder
}

/// Classic (non-stock) starting mix: vehicles take 2/3 share, rest infantry.
///
/// Budget is the exact ratio `(Σcost × UnitCount) / n`. Of that, 2/3 is split
/// evenly across available basic vehicles; the remainder is split evenly across
/// the rest. Intermediate shares keep their denominators — only the per-type
/// purchase count applies `div_ceil`. Wide integers carry the fractional
/// remainder and guard overflow; the count is narrowed to `u32` last.
///
/// `pool_mask` selects which combatant-owned types feed the average cost
/// (shared across seats). `country_mask` filters the lines actually drawn for
/// one seat. When `pool_mask == 0`, the country mask is used for both.
/// Ownership, `allowed_multiplayer`, and zero-cost rows are filtered out.
pub fn generate_classic_lines(
    unit_count: u32,
    vehicle_indices: &[u16],
    rules: &[StartCandidate],
    country_mask: u16,
    pool_mask: u16,
) -> Vec<StartingLine> {
    if unit_count == 0 || country_mask == 0 {
        return Vec::new();
    }
    let avg_mask = if pool_mask == 0 {
        country_mask
    } else {
        pool_mask
    };
    let pool: Vec<StartCandidate> = rules
        .iter()
        .copied()
        .filter(|r| r.owners & avg_mask != 0 && r.allowed_multiplayer && r.cost > 0)
        .collect();
    if pool.is_empty() {
        return Vec::new();
    }
    // Exact budget ratio Σcost×UnitCount / n — denominator kept until div_ceil.
    let total_cost = pool
        .iter()
        .fold(0i128, |acc, r| acc.saturating_add(i128::from(r.cost)));
    let pool_n = pool.len() as i128;
    let units = i128::from(unit_count);
    // rem = (total_cost × units) / pool_n after vehicle spend.
    let mut rem_num = total_cost.saturating_mul(units);
    let rem_den = pool_n;

    let available: Vec<StartCandidate> = rules
        .iter()
        .copied()
        .filter(|r| r.owners & country_mask != 0 && r.allowed_multiplayer && r.cost > 0)
        .collect();
    if available.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();

    let vehicles: Vec<StartCandidate> = available
        .iter()
        .copied()
        .filter(|r| vehicle_indices.contains(&r.name_index))
        .collect();
    if !vehicles.is_empty() {
        // Per-vehicle share = (2/3) × budget / v = (2 × Σ × U) / (3 × n × v).
        let v = vehicles.len() as i128;
        let share_num = rem_num.saturating_mul(2);
        let share_den = rem_den.saturating_mul(3).saturating_mul(v);
        for b in &vehicles {
            if rem_num <= 0 {
                break;
            }
            let cost = i128::from(b.cost);
            let count = div_ceil_count(share_num, share_den.saturating_mul(cost));
            if count == 0 {
                continue;
            }
            // rem_num/rem_den -= count × cost  →  rem_num -= count × cost × rem_den
            rem_num = rem_num.saturating_sub(
                i128::from(count)
                    .saturating_mul(cost)
                    .saturating_mul(rem_den),
            );
            lines.push(StartingLine {
                name_index: b.name_index,
                kind: StartKind::Vehicle,
                count,
            });
        }
    }

    let others: Vec<StartCandidate> = available
        .iter()
        .copied()
        .filter(|r| !vehicle_indices.contains(&r.name_index))
        .collect();
    if !others.is_empty() && rem_num > 0 {
        // Freeze the per-type share before spending it. Only the stop condition
        // depends on the running balance.
        let share_num = rem_num;
        let share_den = rem_den.saturating_mul(others.len() as i128);
        for other in &others {
            if rem_num <= 0 {
                break;
            }
            let cost = i128::from(other.cost);
            let count = div_ceil_count(share_num, share_den.saturating_mul(cost));
            if count == 0 {
                continue;
            }
            rem_num = rem_num.saturating_sub(
                i128::from(count)
                    .saturating_mul(cost)
                    .saturating_mul(rem_den),
            );
            lines.push(StartingLine {
                name_index: other.name_index,
                kind: other.kind,
                count,
            });
        }
    }
    lines
}

/// `ceil(num / den)` as `u32`, or 0 when non-positive. Narrows only here.
fn div_ceil_count(num: i128, den: i128) -> u32 {
    if num <= 0 || den <= 0 {
        return 0;
    }
    let q = num.saturating_add(den.saturating_sub(1)) / den;
    if q <= 0 {
        0
    } else if q >= i128::from(u32::MAX) {
        u32::MAX
    } else {
        q as u32
    }
}

/// Opening AI credit grant: `trunc(credits × coefficient_percent / 100)`.
pub fn opening_grant(coefficient_percent: u32, starting_credits: u32) -> u32 {
    let scaled = u64::from(starting_credits).saturating_mul(u64::from(coefficient_percent));
    u32::try_from(scaled / 100).unwrap_or(u32::MAX)
}

/// Add native spawn leftovers onto a side-indexed credit table.
///
/// `remainders[i]` pairs with `seats[i]`; sides beyond `credits_by_side` are skipped.
pub fn apply_budget_remainders(
    credits_by_side: &mut [u32],
    seats: &[OpeningSeat],
    remainders: &[u32],
) {
    let n = remainders.len().min(seats.len());
    for i in 0..n {
        let side = usize::from(seats[i].side);
        if side < credits_by_side.len() {
            credits_by_side[side] = credits_by_side[side].saturating_add(remainders[i]);
        }
    }
}

/// Clamp spiral search coordinates into `1..=last` (map edge pad).
pub fn clamp_spawn_coord(value: i32, last: i32) -> i32 {
    value.clamp(1, last.max(1))
}

/// Pick a ring cell for native extra starting units.
///
/// `place` returns true when the cell accepted the unit. Tries origin, then
/// radii 4..=31 with random facing and jitter (baseline `spawnNativeExtraStartingUnit`).
pub fn place_native_extra<F>(
    origin_x: i32,
    origin_y: i32,
    map_last: i32,
    rng: &mut Random,
    mut place: F,
) -> bool
where
    F: FnMut(i32, i32) -> bool,
{
    if place(origin_x, origin_y) {
        return true;
    }
    for radius in 4i32..=31 {
        let first = rng.range_inclusive(0, 7) as usize;
        for jitter in [false, true] {
            for offset in 0..8usize {
                let (dx, dy) = START_DIRS[(first + offset) & 7];
                let mut rx =
                    clamp_spawn_coord(origin_x.saturating_add(radius.saturating_mul(dx)), map_last);
                let mut ry =
                    clamp_spawn_coord(origin_y.saturating_add(radius.saturating_mul(dy)), map_last);
                if jitter {
                    let x = rng.range_inclusive(0, 1) as i32;
                    let sx = if rng.range_inclusive(0, 99) < 50 {
                        x
                    } else {
                        -x
                    };
                    let y = rng.range_inclusive(0, 1) as i32;
                    let sy = if rng.range_inclusive(0, 99) < 50 {
                        y
                    } else {
                        -y
                    };
                    rx = clamp_spawn_coord(rx.saturating_add(sx), map_last);
                    ry = clamp_spawn_coord(ry.saturating_add(sy), map_last);
                }
                if (rx != origin_x || ry != origin_y) && place(rx, ry) {
                    return true;
                }
            }
        }
    }
    false
}

/// Scale the classic 6-mobile mix (2 tanks + 4 infantry) across `0..=10`.
///
/// Legacy ratio helper; skirmish escorts prefer [`OpeningPlan::stock_budget`] /
/// [`OpeningPlan::classic_lines_for`] cost budgets instead.
pub fn classic_mobile_kinds(unit_count: u8, max_mobiles: u8) -> MobileKinds {
    let n = usize::from(unit_count.min(max_mobiles));
    let tanks = (n * 2) / 6;
    let infantry = n.saturating_sub(tanks);
    MobileKinds { tanks, infantry }
}

/// Tank / infantry counts from [`classic_mobile_kinds`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MobileKinds {
    pub tanks: usize,
    pub infantry: usize,
}

impl OpeningBudget {
    /// Normal infantry spots. The center and top position are reserved.
    pub const INFANTRY_PER_CELL: usize = INFANTRY_SUB_CELLS.len();

    /// Tiny-map-safe spiral placement for one escort (MCV cell is the origin).
    pub fn place_ring<F>(origin_x: i32, origin_y: i32, map_last: i32, seed: u32, place: F) -> bool
    where
        F: FnMut(i32, i32) -> bool,
    {
        let mut rng = Random::from_seed(seed);
        place_native_extra(origin_x, origin_y, map_last, &mut rng, place)
    }
}

impl OpeningPlan {
    /// Share one draw stream across type selection, ring searches and all seats.
    /// The caller reserves the MCVs and supplies terrain and occupation checks.
    pub fn place_stock_escorts(
        &self,
        rules: &Rules,
        countries: &[&str],
        origins: &[(i32, i32)],
        map_last: i32,
        rng: &mut Random,
        mut offer: impl FnMut(usize, &str, u8, i32, i32) -> bool,
    ) -> Vec<u32> {
        if !self.stock_economy || self.budget.unit_count == 0 {
            return vec![0; countries.len()];
        }
        let mut candidates = escort_candidates(rules, plan_tech_level(self, rules));
        let (_, pool) = escort_masks(rules, &mut candidates, None, countries);
        let budget = native_budget(self.budget.unit_count, &candidates, pool);
        countries
            .iter()
            .zip(origins)
            .enumerate()
            .map(|(seat, (&country, &(ox, oy)))| {
                let (mask, _) = escort_masks(rules, &mut candidates, Some(country), &[]);
                spend_escort_budget(budget, &candidates, mask, rng, |candidate, rng| {
                    let Some(unit) = rules.get_by_index(candidate.name_index) else {
                        return false;
                    };
                    place_native_extra(ox, oy, map_last, rng, |x, y| {
                        (x, y) != (ox, oy) && offer(seat, &unit.id, candidate.kind as u8, x, y)
                    })
                })
            })
            .collect()
    }

    /// Shared stock-economy escort budget across combatant countries (Yuri path).
    ///
    /// Returns 0 when `!stock_economy`, `unit_count == 0`, or no owned candidates.
    /// MCV / BaseUnit types are excluded from the average; MCV itself is separate.
    pub fn stock_budget(&self, rules: &Rules, combatant_countries: &[&str]) -> u32 {
        if !self.stock_economy || self.budget.unit_count == 0 {
            return 0;
        }
        let tech = plan_tech_level(self, rules);
        let mut cands = escort_candidates(rules, tech);
        let (_, mask) = escort_masks(rules, &mut cands, None, combatant_countries);
        native_budget(self.budget.unit_count, &cands, mask)
    }

    /// Spend a shared stock budget for one seat; `place(type_id, kind)` per pick.
    ///
    /// Prefers vehicles while remainder > budget/3, then infantry. Returns leftover.
    /// MultiplayPassive seats are skipped.
    pub fn spawn_stock_seat<F>(
        &self,
        rules: &Rules,
        country_id: &str,
        budget: u32,
        seed: u32,
        mut place: F,
    ) -> u32
    where
        F: FnMut(&str, u8) -> bool,
    {
        if budget == 0 {
            return 0;
        }
        match rules.country(country_id) {
            None => return 0,
            Some(c) if c.multiplay_passive => return 0,
            Some(_) => {}
        }
        let tech = plan_tech_level(self, rules);
        let mut cands = escort_candidates(rules, tech);
        let (mask, _) = escort_masks(rules, &mut cands, Some(country_id), &[]);
        if mask == 0 {
            return 0;
        }
        let mut rng = Random::from_seed(seed);
        spawn_native_starting_units(budget, &cands, mask, &mut rng, |c| {
            let Some(techno) = rules.get_by_index(c.name_index) else {
                return false;
            };
            place(techno.id.as_str(), c.kind as u8)
        })
    }

    /// Classic cost-share lines for one seat: `(type_id, kind, count)`.
    ///
    /// Average cost uses non-passive `combatant_countries`. Seat lines keep Owner
    /// bits and also clear the seat bit when RequiredHouses / ForbiddenHouses refuse
    /// (classic path only — stock economy never reads those prod gates). Vehicles
    /// (non-MCV) take a 2/3 share; remaining credits buy infantry.
    pub fn classic_lines_for(
        &self,
        rules: &Rules,
        country_id: &str,
        combatant_countries: &[&str],
    ) -> Vec<(String, u8, u32)> {
        if self.budget.unit_count == 0 {
            return Vec::new();
        }
        match rules.country(country_id) {
            None => return Vec::new(),
            Some(c) if c.multiplay_passive => return Vec::new(),
            Some(_) => {}
        }
        let tech = plan_tech_level(self, rules);
        let mut cands = escort_candidates(rules, tech);
        let (country, pool) =
            escort_masks(rules, &mut cands, Some(country_id), combatant_countries);
        cands.retain(|c| c.tech_level >= 0);
        // Classic generate applies house gates on top of Owner; do not bake them
        // into stock Owner masks used by [`Self::stock_budget`].
        for c in &mut cands {
            let refused = rules
                .get_by_index(c.name_index)
                .map(|t| !rules.available_to_country(t, Some(country_id)))
                .unwrap_or(true);
            if refused {
                c.owners &= !country;
            }
        }
        let vehicles: Vec<u16> = cands
            .iter()
            .filter(|c| c.kind == StartKind::Vehicle && c.owners & country != 0)
            .map(|c| c.name_index)
            .collect();
        let lines =
            generate_classic_lines(self.budget.unit_count, &vehicles, &cands, country, pool);
        let mut out = Vec::with_capacity(lines.len());
        for line in lines {
            let Some(techno) = rules.get_by_index(line.name_index) else {
                continue;
            };
            out.push((techno.id.clone(), line.kind as u8, line.count));
        }
        out
    }

    /// Record per-seat native leftovers for [`apply_budget_remainders`].
    pub fn set_remainders(&mut self, remainders: Vec<u32>) {
        self.remainders = remainders;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_checks_start_permission_and_ceiling_separately_from_production() {
        let foot = StartCandidate {
            name_index: 1,
            kind: StartKind::Infantry,
            cost: 100,
            tech_level: -1,
            allowed_multiplayer: true,
            owners: 1,
        };
        let choices = [
            foot,
            StartCandidate {
                name_index: 2,
                tech_level: 3,
                ..foot
            },
            StartCandidate {
                name_index: 3,
                allowed_multiplayer: false,
                ..foot
            },
        ];
        let available = native_starting_types(&choices, &[], 2);
        assert_eq!(available, [foot]);
        let mut rng = Random::from_seed(12);
        let skipped = spawn_native_starting_units(500, &available, 2, &mut rng, |_| {
            panic!("foreign seat cannot place this type")
        });
        assert_eq!(skipped, 0);
        let mut attempts = 0;
        let unspent = spawn_native_starting_units(500, &available, 1, &mut rng, |_| {
            attempts += 1;
            attempts == 2
        });
        assert_eq!(attempts, 21);
        assert_eq!(unspent, 400);
    }

    #[test]
    fn native_budget_averages_owned_costs() {
        let rules = [
            StartCandidate {
                name_index: 1,
                kind: StartKind::Infantry,
                cost: 200,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
            StartCandidate {
                name_index: 2,
                kind: StartKind::Vehicle,
                cost: 800,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
        ];
        // owned=2, total=1000, average = (1 + 1000) / 2 = 500, ×3 = 1500
        assert_eq!(native_budget(3, &rules, 0b1), 1_500);
        assert_eq!(native_budget(0, &rules, 0b1), 0);
        assert_eq!(native_budget(3, &rules, 0b10), 0);
    }

    #[test]
    fn spawn_native_prefers_vehicles_then_infantry() {
        let rules = [
            StartCandidate {
                name_index: 1,
                kind: StartKind::Vehicle,
                cost: 500,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
            StartCandidate {
                name_index: 2,
                kind: StartKind::Infantry,
                cost: 200,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
        ];
        let mut rng = Random::from_seed(1);
        let mut spent = 0u32;
        let left = spawn_native_starting_units(1_000, &rules, 0b1, &mut rng, |c| {
            spent = spent.saturating_add(c.cost);
            true
        });
        assert_eq!(spent.saturating_add(left), 1_000);
        assert!(spent >= 500);
    }

    #[test]
    fn large_opening_keeps_all_colors_starts_and_credits() {
        let drafts = (0..96)
            .map(|side| SeatDraft {
                side,
                team: 0,
                cpu: u8::from(side != 0),
                country: 0,
                color: if side < 40 { side } else { 96 },
                start: if side < 40 { side + 1 } else { RANDOM_START },
            })
            .collect();
        let mp = MpDialog {
            money: 750_000,
            ..MpDialog::default()
        };
        let request = OpeningRequest {
            map: MapOverride::new("map", true),
            budget: OpeningBudget::from_mp(&mp),
            seats: drafts,
            country_count: 3,
            start_count: 96,
            color_count: 96,
            stock_economy: true,
            allow_pause: true,
        };
        let coords: Vec<_> = (0..96).map(|n| (n * 10, 0)).collect();
        let resolve = || plan_opening_at(&request, &coords, &mut Random::from_seed(19)).unwrap();
        let plan = resolve();
        assert_eq!(plan.budget.credits, 750_000);
        assert_eq!(plan.seats, resolve().seats);
        let mut colors: Vec<_> = plan.seats.iter().map(|s| s.color).collect();
        let mut starts: Vec<_> = plan.seats.iter().map(|s| s.start).collect();
        colors.sort_unstable();
        starts.sort_unstable();
        assert_eq!(colors, (0..96).collect::<Vec<u8>>());
        assert_eq!(starts, (1..=96).collect::<Vec<u8>>());
        assert_eq!(opening_grant(200, u32::MAX), u32::MAX);
    }

    #[test]
    fn resolve_seats_fills_random_and_rejects_no_hostile() {
        let drafts = [
            SeatDraft {
                side: 0,
                team: 1,
                cpu: 0,
                country: 0,
                color: 0,
                start: 1,
            },
            SeatDraft {
                side: 1,
                team: 1,
                cpu: 2,
                country: RANDOM_COUNTRY,
                color: RANDOM_COLOR,
                start: RANDOM_START,
            },
        ];
        let mut rng = Random::from_seed(9);
        // Same non-zero team → no hostile.
        assert_eq!(
            plan_opening(
                &OpeningRequest {
                    map: MapOverride::new("map", true),
                    budget: OpeningBudget::default(),
                    seats: drafts.to_vec(),
                    country_count: 5,
                    start_count: 4,
                    color_count: 8,
                    stock_economy: true,
                    allow_pause: true,
                },
                &mut rng
            )
            .err(),
            Some("no_hostile_seat")
        );

        let mut hostile = drafts;
        hostile[1].team = 2;
        let mut rng = Random::from_seed(9);
        let plan = plan_opening(
            &OpeningRequest {
                map: MapOverride::new("map", true),
                budget: OpeningBudget::default(),
                seats: hostile.to_vec(),
                country_count: 5,
                start_count: 4,
                color_count: 8,
                stock_economy: true,
                allow_pause: true,
            },
            &mut rng,
        )
        .unwrap();
        assert_eq!(plan.seats.len(), 2);
        assert!(plan.seats[1].country < 5);
        assert!(plan.seats[1].color < 8);
        assert!(plan.allow_pause);
    }

    #[test]
    fn sync_pause_step_and_resume() {
        let mut sync = OpeningSync::new();
        assert!(sync.should_run());
        sync.pause();
        assert!(!sync.should_run());
        assert!(sync.request_step());
        assert!(sync.should_run());
        assert!(!sync.should_run());
        sync.resume();
        assert!(sync.should_run());
    }

    #[test]
    fn opening_grant_chops_percent() {
        assert_eq!(opening_grant(10, 10_000), 1_000);
        assert_eq!(opening_grant(0, 10_000), 0);
    }

    #[test]
    fn classic_mobile_ratio() {
        let k = classic_mobile_kinds(6, 10);
        assert_eq!((k.tanks, k.infantry), (2, 4));
        let k0 = classic_mobile_kinds(0, 10);
        assert_eq!((k0.tanks, k0.infantry), (0, 0));
    }

    #[test]
    fn budget_and_mp_dialog_from_rules_defaults() {
        let mp = MpDialog {
            money: 8_000,
            unit_count: 6,
            max_unit_count: 10,
            min_unit_count: 0,
            crates: true,
            tech_level: 9,
            must_ally: true,
            ally_change_allowed: false,
            ..MpDialog::default()
        };
        let budget = OpeningBudget::from_mp(&mp);
        assert_eq!(budget.credits, 8_000);
        assert_eq!(budget.unit_count, 6);
        let mut plan = OpeningPlan {
            map: MapOverride::new("m", false),
            budget: OpeningBudget::default(),
            seats: Vec::new(),
            remainders: Vec::new(),
            allow_pause: false,
            stock_economy: true,
            tech_level: None,
            crates_appear: false,
            must_ally: false,
            ally_change_allowed: true,
        };
        apply_mp_dialog(&mut plan, &mp);
        assert_eq!(plan.budget.credits, 8_000);
        assert!(plan.crates_appear);
        assert_eq!(plan.tech_level, Some(9));
        assert!(plan.must_ally);
        assert!(!plan.ally_change_allowed);
    }

    #[test]
    fn stock_budget_excludes_mcv_and_uses_combatant_mask() {
        use crate::rules::{Rules, Sections};

        let mut sections = Sections::new();
        sections.insert(
            "Countries".into(),
            vec![
                ("0".into(), "Americans".into()),
                ("1".into(), "Russians".into()),
            ],
        );
        sections.insert(
            "Americans".into(),
            vec![
                ("Multiplay".into(), "yes".into()),
                ("Side".into(), "GDI".into()),
            ],
        );
        sections.insert(
            "Russians".into(),
            vec![
                ("Multiplay".into(), "yes".into()),
                ("Side".into(), "Nod".into()),
            ],
        );
        sections.insert(
            "InfantryTypes".into(),
            vec![("0".into(), "E1".into()), ("1".into(), "E2".into())],
        );
        sections.insert(
            "VehicleTypes".into(),
            vec![
                ("0".into(), "MTNK".into()),
                ("1".into(), "AMCV".into()),
                ("2".into(), "HTNK".into()),
            ],
        );
        sections.insert(
            "General".into(),
            vec![("BaseUnit".into(), "AMCV,SMCV,PCV".into())],
        );
        sections.insert(
            "E1".into(),
            vec![
                ("Cost".into(), "200".into()),
                ("TechLevel".into(), "1".into()),
                ("Owner".into(), "Americans".into()),
                ("AllowedToStartInMultiplayer".into(), "yes".into()),
            ],
        );
        sections.insert(
            "E2".into(),
            vec![
                ("Cost".into(), "200".into()),
                ("TechLevel".into(), "1".into()),
                ("Owner".into(), "Russians".into()),
                ("AllowedToStartInMultiplayer".into(), "yes".into()),
            ],
        );
        sections.insert(
            "MTNK".into(),
            vec![
                ("Cost".into(), "800".into()),
                ("TechLevel".into(), "2".into()),
                ("Owner".into(), "Americans".into()),
                ("AllowedToStartInMultiplayer".into(), "yes".into()),
            ],
        );
        sections.insert(
            "HTNK".into(),
            vec![
                ("Cost".into(), "800".into()),
                ("TechLevel".into(), "2".into()),
                ("Owner".into(), "Russians".into()),
                ("AllowedToStartInMultiplayer".into(), "yes".into()),
            ],
        );
        sections.insert(
            "AMCV".into(),
            vec![
                ("Cost".into(), "3000".into()),
                ("TechLevel".into(), "1".into()),
                ("Owner".into(), "Americans".into()),
                ("AllowedToStartInMultiplayer".into(), "yes".into()),
            ],
        );
        let rules = Rules::new(&sections);
        let mut plan = OpeningPlan {
            map: MapOverride::new("m", true),
            budget: OpeningBudget {
                credits: 10_000,
                unit_count: 3,
            },
            seats: Vec::new(),
            remainders: Vec::new(),
            allow_pause: true,
            stock_economy: true,
            tech_level: Some(10),
            crates_appear: false,
            must_ally: false,
            ally_change_allowed: true,
        };
        // owned land escorts: E1/E2/MTNK/HTNK (AMCV excluded). total=2000, n=4
        // average = (2 + 2000) / 4 = 500; ×3 = 1500
        assert_eq!(plan.stock_budget(&rules, &["Americans", "Russians"]), 1_500);
        plan.stock_economy = false;
        assert_eq!(plan.stock_budget(&rules, &["Americans"]), 0);

        let lines = {
            plan.stock_economy = false;
            plan.classic_lines_for(&rules, "Americans", &["Americans", "Russians"])
        };
        assert!(!lines.is_empty());
        assert!(lines.iter().all(|(id, _, _)| id != "AMCV"));
        assert!(
            lines.iter().any(|(id, kind, n)| {
                id == "MTNK" && *kind == StartKind::Vehicle as u8 && *n > 0
            })
        );
    }

    #[test]
    fn place_ring_accepts_origin_on_tiny_map() {
        let placed = OpeningBudget::place_ring(2, 2, 5, 1, |x, y| x == 2 && y == 2);
        assert!(placed);
        let mut hits = 0u32;
        let ok = OpeningBudget::place_ring(1, 1, 3, 2, |x, y| {
            hits = hits.saturating_add(1);
            x == 0 && y == 0 // never: clamp keeps >= 1
        });
        assert!(!ok);
        assert!(hits > 0);
    }

    /// Synthetic starting-ownership corpus: Owner id bits only (no prod gates),
    /// MultiplayPassive dropped from the shared mask, empty/`<none>`/`<random>`
    /// set no combatant bits, BaseUnit excluded from the average.
    fn starting_ownership_rules(alliance_passive: bool) -> crate::rules::Rules {
        use crate::rules::{Rules, Sections};

        let mut sections = Sections::new();
        sections.insert(
            "Countries".into(),
            vec![
                ("0".into(), "Americans".into()),
                ("1".into(), "Alliance".into()),
            ],
        );
        sections.insert(
            "Americans".into(),
            vec![
                ("Side".into(), "GDI".into()),
                ("Multiplay".into(), "yes".into()),
                ("MultiplayPassive".into(), "no".into()),
            ],
        );
        sections.insert(
            "Alliance".into(),
            vec![
                ("Side".into(), "GDI".into()),
                ("Multiplay".into(), "yes".into()),
                (
                    "MultiplayPassive".into(),
                    if alliance_passive { "yes" } else { "no" }.into(),
                ),
            ],
        );
        sections.insert(
            "InfantryTypes".into(),
            vec![
                ("0".into(), "I_ALIAS".into()),
                ("1".into(), "I_EXACT".into()),
                ("2".into(), "I_PARENT".into()),
                ("3".into(), "I_NONE".into()),
                ("4".into(), "I_RANDOM".into()),
            ],
        );
        sections.insert(
            "VehicleTypes".into(),
            vec![
                ("0".into(), "V_CASE".into()),
                ("1".into(), "V_PARENT".into()),
                ("2".into(), "V_UNKNOWN".into()),
                ("3".into(), "V_BASE".into()),
            ],
        );
        sections.insert("General".into(), vec![("BaseUnit".into(), "V_BASE".into())]);
        // Deliberately failing Required/Forbidden for the Owner country — stock
        // ownership must still admit these types.
        // I_ALIAS uses the country id (Name-alias Owner tokens need Country.Name,
        // which this crate does not expose — same cost / Owner bit as the corpus).
        for (id, owner, cost) in [
            ("V_CASE", "americans", "101"),
            ("V_PARENT", "Alliance", "901"),
            ("V_UNKNOWN", "Unknown", "10000"),
            ("V_BASE", "Americans", "10000"),
            ("I_ALIAS", "Americans", "200"),
            ("I_EXACT", "Americans", "302"),
            ("I_PARENT", "Alliance", "402"),
            ("I_NONE", "<none>", "10000"),
            ("I_RANDOM", "<random>", "10000"),
        ] {
            let (req, forb) = if owner.eq_ignore_ascii_case("Alliance") {
                ("Americans", "Alliance")
            } else {
                ("Alliance", "Americans")
            };
            sections.insert(
                id.into(),
                vec![
                    ("Owner".into(), owner.into()),
                    ("RequiredHouses".into(), req.into()),
                    ("ForbiddenHouses".into(), forb.into()),
                    ("TechLevel".into(), "1".into()),
                    ("Cost".into(), cost.into()),
                    ("AllowedToStartInMultiplayer".into(), "yes".into()),
                ],
            );
        }
        Rules::new(&sections)
    }

    #[test]
    fn owner_mask_ignores_prod_gates_and_special_tokens() {
        let rules = starting_ownership_rules(false);
        let cands = candidates_from_rules(&rules, 10);
        let by_id = |name: &str| {
            let idx = rules.get(name).unwrap().index;
            cands.iter().find(|c| c.name_index == idx).copied()
        };
        let am = country_bit(&rules, "Americans");
        let al = country_bit(&rules, "Alliance");
        assert_eq!(am, 0b01);
        assert_eq!(al, 0b10);

        // Case-insensitive Owner id; ForbiddenHouses=Americans must not clear the bit.
        let v_case = by_id("V_CASE").unwrap();
        assert_eq!(v_case.owners & am, am);
        assert_eq!(v_case.owners & al, 0);
        assert_eq!(v_case.cost, 101);

        let v_parent = by_id("V_PARENT").unwrap();
        assert_eq!(v_parent.owners & al, al);
        assert_eq!(v_parent.owners & am, 0);

        assert_eq!(by_id("V_UNKNOWN").unwrap().owners, 0);
        assert_eq!(by_id("I_NONE").unwrap().owners, 0);
        assert_eq!(by_id("I_RANDOM").unwrap().owners, 0);

        // Empty Owner → no combatant bits (not "all multiplay").
        let mut sections = crate::rules::Sections::new();
        sections.insert("Countries".into(), vec![("0".into(), "Americans".into())]);
        sections.insert(
            "Americans".into(),
            vec![
                ("Side".into(), "GDI".into()),
                ("Multiplay".into(), "yes".into()),
            ],
        );
        sections.insert("InfantryTypes".into(), vec![("0".into(), "BARE".into())]);
        sections.insert(
            "BARE".into(),
            vec![
                ("Cost".into(), "50".into()),
                ("TechLevel".into(), "1".into()),
                ("AllowedToStartInMultiplayer".into(), "yes".into()),
            ],
        );
        let bare_rules = crate::rules::Rules::new(&sections);
        let bare = candidates_from_rules(&bare_rules, 10);
        assert_eq!(bare.len(), 1);
        assert_eq!(bare[0].owners, 0);
    }

    #[test]
    fn high_country_indices_keep_their_own_escorts_in_both_modes() {
        let mut sections = crate::rules::Sections::new();
        let mut countries = Vec::new();
        for i in 0..20 {
            let id = format!("Country{i}");
            countries.push((i.to_string(), id.clone()));
            sections.insert(
                id,
                vec![
                    ("Side".into(), "GDI".into()),
                    ("Multiplay".into(), "yes".into()),
                ],
            );
        }
        sections.insert("Countries".into(), countries);
        sections.insert("InfantryTypes".into(), vec![("0".into(), "Scout".into())]);
        sections.insert(
            "Scout".into(),
            vec![
                ("Owner".into(), "Country19".into()),
                ("TechLevel".into(), "1".into()),
                ("Cost".into(), "100".into()),
                ("AllowedToStartInMultiplayer".into(), "yes".into()),
            ],
        );
        let rules = Rules::new(&sections);
        let plan = OpeningPlan {
            map: MapOverride::new("map", true),
            budget: OpeningBudget {
                credits: 10_000,
                unit_count: 4,
            },
            seats: Vec::new(),
            remainders: Vec::new(),
            allow_pause: true,
            stock_economy: true,
            tech_level: Some(10),
            crates_appear: false,
            must_ally: false,
            ally_change_allowed: true,
        };
        assert_eq!(plan.stock_budget(&rules, &["Country15"]), 0);
        assert_eq!(plan.stock_budget(&rules, &["Country19", "Country15"]), 400);
        let mut count = 0;
        let left = plan.spawn_stock_seat(&rules, "Country19", 400, 17, |id, _| {
            assert_eq!(id, "Scout");
            count += 1;
            true
        });
        assert_eq!((left, count), (0, 4));
        let lines = plan.classic_lines_for(&rules, "Country19", &["Country19"]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].0, "Scout");
        assert!(
            plan.classic_lines_for(&rules, "Country15", &["Country19"])
                .is_empty()
        );
    }

    #[test]
    fn stock_budget_matches_ownership_corpus() {
        let rules = starting_ownership_rules(false);
        let plan = OpeningPlan {
            map: MapOverride::new("m", true),
            budget: OpeningBudget {
                credits: 10_000,
                unit_count: 4,
            },
            seats: Vec::new(),
            remainders: Vec::new(),
            allow_pause: true,
            stock_economy: true,
            tech_level: Some(10),
            crates_appear: false,
            must_ally: false,
            ally_change_allowed: true,
        };
        // Americans escorts: V_CASE+I_ALIAS+I_EXACT = 101+200+302=603, n=3
        // avg = (1+603)/3 = 201; ×4 = 804.
        assert_eq!(plan.stock_budget(&rules, &["Americans"]), 804);
        // Alliance: V_PARENT+I_PARENT = 901+402=1303, n=2, avg=(1+1303)/2=652, ×4=2608.
        assert_eq!(plan.stock_budget(&rules, &["Alliance"]), 2_608);
        // Both: 101+901+200+302+402=1906, n=5, avg=(2+1906)/5=381, ×4=1524.
        assert_eq!(plan.stock_budget(&rules, &["Americans", "Alliance"]), 1_524);

        let passive = starting_ownership_rules(true);
        // Passive Alliance dropped from the union → same as Americans-only.
        assert_eq!(
            plan.stock_budget(&passive, &["Americans", "Alliance"]),
            plan.stock_budget(&passive, &["Americans"])
        );
        assert_eq!(plan.stock_budget(&passive, &["Alliance"]), 0);
        assert_eq!(countries_mask(&passive, &["Alliance"]), 0);
        assert_eq!(
            countries_mask(&passive, &["Americans", "Alliance"]),
            country_bit(&passive, "Americans")
        );
    }

    #[test]
    fn spawn_terminates_on_zero_cost_or_empty_mask() {
        let rules = [
            StartCandidate {
                name_index: 1,
                kind: StartKind::Infantry,
                cost: 0,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
            StartCandidate {
                name_index: 2,
                kind: StartKind::Vehicle,
                cost: 0,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
        ];
        let mut rng = Random::from_seed(1);
        let mut calls = 0u32;
        let left = spawn_native_starting_units(1_000, &rules, 0b1, &mut rng, |_| {
            calls = calls.saturating_add(1);
            true
        });
        assert_eq!(left, 1_000);
        assert_eq!(calls, 0);
        assert_eq!(
            spawn_native_starting_units(500, &rules, 0, &mut Random::from_seed(2), |_| true),
            0
        );
    }

    #[test]
    fn farthest_pins_fixed_and_pulls_distant_random() {
        // Four corners: 1=(0,0) 2=(10,0) 3=(0,10) 4=(10,10).
        let coords = [(0, 0), (10, 0), (0, 10), (10, 10)];
        let mut order = [1u8, 2, 3, 4];
        reorder_starts_farthest(&mut order, &coords, 1);
        // Slot 0 fixed at start 1; slot 1 should prefer farthest from it → (10,10)=4.
        assert_eq!(order[0], 1);
        assert_eq!(order[1], 4);

        let drafts = [
            SeatDraft {
                side: 0,
                team: 1,
                cpu: 0,
                country: 0,
                color: 0,
                start: 1,
            },
            SeatDraft {
                side: 1,
                team: 2,
                cpu: 2,
                country: 1,
                color: 1,
                start: RANDOM_START,
            },
            SeatDraft {
                side: 4,
                team: 0,
                cpu: 2,
                country: 2,
                color: 2,
                start: RANDOM_START,
            },
        ];
        let mut rng = Random::from_seed(3);
        let seats = resolve_seats(&drafts, 5, 8, 4, &coords, &mut rng).unwrap();
        assert_eq!(seats[0].start, 1);
        assert_eq!(seats[1].start, 4);
    }

    /// Same-faction classic mix: vehicle 700 + infantry 201, UnitCount 7 → 4 / 2.
    ///
    /// ceil((2×901×7)/(3×2×700))=4; rem (6307−5600)/2 → ceil(707/(2×201))=2.
    #[test]
    fn classic_cost_same_faction_vehicle_infantry_ratio() {
        let rules = [
            StartCandidate {
                name_index: 10,
                kind: StartKind::Vehicle,
                cost: 700,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
            StartCandidate {
                name_index: 20,
                kind: StartKind::Infantry,
                cost: 201,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
        ];
        let lines = generate_classic_lines(7, &[10], &rules, 0b1, 0b1);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            StartingLine {
                name_index: 10,
                kind: StartKind::Vehicle,
                count: 4,
            }
        );
        assert_eq!(
            lines[1],
            StartingLine {
                name_index: 20,
                kind: StartKind::Infantry,
                count: 2,
            }
        );
    }

    /// Mid-share trunc would yield 1 vehicle + 1 infantry; kept denominator → 2 / 0.
    /// ceil((2×1051×2)/(3×2×700))=ceil(4204/4200)=2; rem negative → no infantry.
    #[test]
    fn classic_cost_vehicle_share_keeps_denominator() {
        let rules = [
            StartCandidate {
                name_index: 10,
                kind: StartKind::Vehicle,
                cost: 700,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
            StartCandidate {
                name_index: 20,
                kind: StartKind::Infantry,
                cost: 351,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
        ];
        let lines = generate_classic_lines(2, &[10], &rules, 0b1, 0b1);
        assert_eq!(
            lines,
            vec![StartingLine {
                name_index: 10,
                kind: StartKind::Vehicle,
                count: 2,
            }]
        );
    }

    #[test]
    fn classic_infantry_share_is_fixed_after_vehicle_purchases() {
        let vehicle = StartCandidate {
            name_index: 10,
            kind: StartKind::Vehicle,
            cost: 600,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 1,
        };
        let first = StartCandidate {
            name_index: 11,
            kind: StartKind::Infantry,
            cost: 100,
            ..vehicle
        };
        let second = StartCandidate {
            name_index: 12,
            ..first
        };
        let lines = generate_classic_lines(9, &[10], &[vehicle, first, second], 1, 1);
        assert_eq!(
            lines
                .iter()
                .map(|l| (l.name_index, l.count))
                .collect::<Vec<_>>(),
            [(10, 3), (11, 3), (12, 3)]
        );
    }

    /// Budget trunc to 700 leaves rem 0; fractional rem 1/2 still ceil-buys one infantry.
    #[test]
    fn classic_cost_fractional_remainder_buys_infantry() {
        let rules = [
            StartCandidate {
                name_index: 10,
                kind: StartKind::Vehicle,
                cost: 700,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
            StartCandidate {
                name_index: 20,
                kind: StartKind::Infantry,
                cost: 701,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
        ];
        let lines = generate_classic_lines(1, &[10], &rules, 0b1, 0b1);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            StartingLine {
                name_index: 10,
                kind: StartKind::Vehicle,
                count: 1,
            }
        );
        assert_eq!(
            lines[1],
            StartingLine {
                name_index: 20,
                kind: StartKind::Infantry,
                count: 1,
            }
        );
    }

    #[test]
    fn classic_cost_edges_ownership_disable_zero_and_empty() {
        let owned = [
            StartCandidate {
                name_index: 1,
                kind: StartKind::Vehicle,
                cost: 700,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
            StartCandidate {
                name_index: 2,
                kind: StartKind::Infantry,
                cost: 201,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
            // Foreign owner — ignored for this seat / pool.
            StartCandidate {
                name_index: 3,
                kind: StartKind::Vehicle,
                cost: 50,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b10,
            },
            // Disabled multiplayer.
            StartCandidate {
                name_index: 4,
                kind: StartKind::Infantry,
                cost: 100,
                tech_level: 1,
                allowed_multiplayer: false,
                owners: 0b1,
            },
            // Zero cost — excluded from average and purchases.
            StartCandidate {
                name_index: 5,
                kind: StartKind::Infantry,
                cost: 0,
                tech_level: 1,
                allowed_multiplayer: true,
                owners: 0b1,
            },
        ];
        assert!(generate_classic_lines(7, &[1], &owned, 0, 0b1).is_empty());
        assert!(generate_classic_lines(0, &[1], &owned, 0b1, 0b1).is_empty());

        let lines = generate_classic_lines(7, &[1], &owned, 0b1, 0b1);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].name_index, 1);
        assert_eq!(lines[0].count, 4);
        assert_eq!(lines[1].name_index, 2);
        assert_eq!(lines[1].count, 2);
        assert!(
            lines
                .iter()
                .all(|l| l.name_index != 3 && l.name_index != 4 && l.name_index != 5)
        );

        // Infantry-only: full budget goes to the remainder pool.
        let infantry_only = [StartCandidate {
            name_index: 20,
            kind: StartKind::Infantry,
            cost: 201,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        }];
        let only = generate_classic_lines(7, &[], &infantry_only, 0b1, 0b1);
        assert_eq!(only.len(), 1);
        // budget = (201×7)/1 = 1407; ceil(1407/201)=7
        assert_eq!(only[0].count, 7);

        // All zero-cost → empty (no budget pool).
        let zeros = [StartCandidate {
            name_index: 9,
            kind: StartKind::Vehicle,
            cost: 0,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        }];
        assert!(generate_classic_lines(5, &[9], &zeros, 0b1, 0b1).is_empty());
    }
}
