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
pub const RANDOM_START: u8 = 0;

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
            color_count: if usize::from(start_count) > rera21_profiles::seats::CLASSIC_MAX_SEATS {
                rera21_profiles::seats::COLOR_COUNT as u8
            } else {
                rera21_profiles::seats::CLASSIC_COLORS as u8
            },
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
    /// Lobby tech-level ceiling from MpDialog (`None` keeps the one of the rules).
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
    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn resume(&mut self) {
        self.paused = false;
        self.step_pending = false;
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
        if let Some(used) = used_color.get_mut(usize::from(draft.color))
            && std::mem::replace(used, true)
        {
            return Err("invalid_color");
        }
        if draft.start != RANDOM_START {
            if draft.start > start_count
                || std::mem::replace(&mut claimed[usize::from(draft.start - 1)], true)
            {
                return Err("invalid_seats");
            }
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
        if let Some(src) = farthest_index(coords, order, output)
            && src > output
            && src < n
        {
            let v = order[src];
            order.copy_within(output..src, output + 1);
            order[output] = v;
        }
    }
    if n >= 4
        && fixed_prefix.saturating_sub(1) < 3
        && let Some(src) = farthest_from_single(coords, order, 2, 3)
        && src > 3
        && src < n
    {
        let v = order[src];
        order.copy_within(3..src, 4);
        order[3] = v;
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
    let o = start_coord(coords, order[origin])?;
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
pub fn native_starting_types(
    rules: &[StartCandidate],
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
mod tests;
