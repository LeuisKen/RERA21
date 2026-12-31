//! Seat resolution, starting forces and the local pause latch.

use crate::rules::{Country, Techno};
use rera21_sim::time::ScenarioRng;
use std::collections::HashMap;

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
            allow_pause,
        }
    }
}

/// Full opening plan ready for session apply.
#[derive(Clone, Debug)]
pub struct OpeningPlan {
    pub map: MapOverride,
    pub budget: OpeningBudget,
    pub seats: Vec<OpeningSeat>,
    /// Unspent opening funds, in seat order.
    pub remainders: Vec<u32>,
    pub allow_pause: bool,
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

/// A seat's choices in registration order. Several seats can share a country.
struct Roster<'a> {
    country: &'a Country,
    vehicles: Vec<&'a Techno>,
    infantry: Vec<&'a Techno>,
}

fn owns(unit: &Techno, country: &str) -> bool {
    unit.owner
        .iter()
        .any(|id| id.trim().eq_ignore_ascii_case(country))
}

/// The map loader and all combatants consume a single sequence.
/// A generated map has an authored, evenly spaced list of starts.
pub struct OpeningSequence {
    rng: ScenarioRng,
    choices: u8,
    reports: Vec<(u32, u16)>,
}

impl From<u32> for OpeningSequence {
    fn from(seed: u32) -> Self {
        Self {
            rng: ScenarioRng::new(seed),
            choices: 0,
            reports: Vec::new(),
        }
    }
}

impl OpeningSequence {
    fn select_start(&mut self) -> usize {
        self.rng
            .range(0..=u32::from(self.choices.saturating_sub(1))) as usize
    }

    fn create_houses(&mut self, players: usize) {
        // Both civilian and special houses have an initial attack clock.
        for _ in 0..players.saturating_add(2) {
            rera21_sim::battle::houses::initial_attack_delay(&mut self.rng);
        }
    }

    /// The expansion selects the first start before rebuilding its houses.
    /// The base game selects it after constructing map objects.
    fn begin(seed: u32, base_game: bool, players: usize, start_choices: u8) -> (Self, usize) {
        let mut stream = Self::from(seed);
        stream.choices = start_choices;
        stream.create_houses(players);
        let first = if base_game {
            0
        } else {
            let first = stream.select_start();
            stream.create_houses(players);
            first
        };
        (stream, first)
    }

    pub fn load_map<'a>(
        seed: u32,
        base_game: bool,
        players: usize,
        start_choices: u8,
        order: &[(u32, u8)],
        unplaced: &[usize],
        mut placed_type: impl FnMut(u32) -> Option<&'a Techno>,
    ) -> (Self, usize) {
        let (mut stream, mut first) = Self::begin(seed, base_game, players, start_choices);
        let mut hidden = unplaced.iter().copied().peekable();
        let mut placed = order.iter();
        stream.reports.reserve(order.len());
        for slot in 0..order.len() + unplaced.len() {
            let value = stream.rng.next_u32() as u16;
            if hidden.next_if_eq(&slot).is_none()
                && let Some(&(id, _)) = placed.next()
            {
                stream.reports.push((id, value));
                if let Some(payload) = placed_type(id)
                    .and_then(super::opening_payload)
                    .filter(|p| p.strength > 0)
                {
                    for _ in 0..payload.count {
                        stream.rng.next_u32();
                    }
                }
            }
        }
        if base_game {
            first = stream.select_start();
        }
        (stream, first)
    }
}

/// Only the current fixed-size window and the live objects' report variants
/// cross the startup boundary. Rejected placements never add a live object.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningState {
    #[serde(default)]
    choices: u8,
    window: Vec<u32>,
    reports: Vec<(u32, u16)>,
    check: u16,
}

impl OpeningState {
    pub(super) fn map_stream(&self, seed: u32, base_game: bool, players: usize) -> ScenarioRng {
        OpeningSequence::begin(seed, base_game, players, self.choices)
            .0
            .rng
    }

    pub fn check(&self) -> u16 {
        self.check
    }
    pub(super) fn resume(&self, battle: &mut rera21_sim::battle::Battle) -> bool {
        let Some(mut rng) = ScenarioRng::from_window(&self.window) else {
            return false;
        };
        rng.range(0..=u32::from(u16::MAX)) == u32::from(self.check)
            && battle.finish_deployment(rng, &self.reports)
    }
}

/// A single draw stream follows the order in which the houses enter the map.
/// The country table is only as large as the set of active countries.
pub struct StartingForces<'a> {
    rosters: Vec<Roster<'a>>,
    seats: Vec<Option<usize>>,
    budget: u32,
    stream: OpeningSequence,
    mobiles: Vec<u16>,
    infantry: HashMap<(i32, i32), u8>,
}

/// Successful placements carry the exact sub-cell selected during the search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Escort<'a> {
    pub type_id: &'a str,
    pub kind: u8,
    pub x: i32,
    pub y: i32,
    pub spot: Option<u8>,
}

impl OpeningBudget {
    pub const INFANTRY_PER_CELL: usize = INFANTRY_SUB_CELLS.len();
}

impl OpeningPlan {
    pub fn starting_forces<'a>(
        &self,
        rules: &'a Rules,
        countries: &[&str],
        seed: impl Into<OpeningSequence>,
    ) -> StartingForces<'a> {
        StartingForces::new(
            rules,
            countries,
            self.tech_level.unwrap_or(rules.mp.tech_level),
            self.budget.unit_count,
            seed.into(),
        )
    }
}

impl<'a> StartingForces<'a> {
    fn new(
        rules: &'a Rules,
        countries: &[&str],
        level: i8,
        count: u32,
        stream: OpeningSequence,
    ) -> Self {
        let mut rosters: Vec<Roster<'a>> = Vec::new();
        let seats = countries
            .iter()
            .map(|id| {
                let country = rules.country(id).filter(|c| !c.multiplay_passive)?;
                let i = rosters
                    .iter()
                    .position(|r| r.country.index == country.index)
                    .unwrap_or_else(|| {
                        rosters.push(Roster {
                            country,
                            vehicles: Vec::new(),
                            infantry: Vec::new(),
                        });
                        rosters.len() - 1
                    });
                Some(i)
            })
            .collect();

        // Average each admitted type once, independent of the number of
        // seats that can buy it. The base vehicle is supplied separately.
        let (mut total, mut types) = (0u64, 0u64);
        for &index in &rules.opening_types {
            let Some(unit) = rules.get_by_index(index) else {
                continue;
            };
            if unit.tech_level > i32::from(level) {
                continue;
            }
            let mut selected = false;
            for roster in &mut rosters {
                if owns(unit, &roster.country.id) {
                    selected = true;
                    if unit.kind == 0 {
                        roster.infantry.push(unit);
                    } else {
                        roster.vehicles.push(unit);
                    }
                }
            }
            if selected {
                types += 1;
                total += u64::from(unit.cost);
            }
        }
        let average = (total + types / 2).checked_div(types).unwrap_or(0);
        let budget = u32::try_from(average * u64::from(count)).unwrap_or(u32::MAX);
        Self {
            rosters,
            seats,
            budget,
            stream,
            mobiles: Vec::new(),
            infantry: HashMap::new(),
        }
    }

    /// Consume the final verification draw immediately before tick zero.
    pub fn finish(
        mut self,
        mobiles: impl ExactSizeIterator<Item = u32>,
    ) -> Result<OpeningState, &'static str> {
        if mobiles.len() != self.mobiles.len() {
            return Err("incomplete starting roster");
        }
        self.stream.reports.extend(mobiles.zip(self.mobiles));
        self.stream.reports.sort_unstable_by_key(|p| p.0);
        let window = self.stream.rng.window().collect();
        let check = self.stream.rng.range(0..=u32::from(u16::MAX)) as u16;
        Ok(OpeningState {
            choices: self.stream.choices,
            window,
            reports: self.stream.reports,
            check,
        })
    }

    pub fn budget(&self) -> u32 {
        self.budget
    }

    /// The construction vehicle belongs to the parent country, while the
    /// remaining purchases use the precise country selected in the lobby.
    pub fn base_unit(&self, rules: &'a Rules, seat: usize) -> Option<&'a str> {
        let roster = &self.rosters[self.seats.get(seat).copied().flatten()?];
        rules
            .base_units
            .iter()
            .filter_map(|id| rules.get(id))
            .find(|unit| unit.kind == 1 && owns(unit, &roster.country.parent))
            .map(|unit| unit.id.as_str())
    }

    /// The base is built before its cell is tested. A blocked start searches
    /// the inner rings first, using the same placement stream as the escorts.
    pub fn place_base(
        &mut self,
        origin: (i32, i32),
        last: i32,
        mut free: impl FnMut(i32, i32) -> bool,
    ) -> Option<(i32, i32)> {
        self.mobiles.push(self.stream.rng.next_u32() as u16);
        let mut placed = None;
        search(origin, last, 1, &mut self.stream.rng, |x, y, _| {
            placed = free(x, y).then_some((x, y));
            placed.is_some()
        });
        placed
    }

    /// Call immediately after placing this seat's construction vehicle.
    /// The host claims new cells. Additional infantry can reuse a cell
    /// claimed by the same seat, with a separate draw on each attempt.
    pub fn deploy(
        &mut self,
        seat: usize,
        origin: (i32, i32),
        last: i32,
        mut claim: impl FnMut(&Techno, i32, i32) -> bool,
        mut emit: impl FnMut(Escort<'a>),
    ) -> u32 {
        let Some(index) = self.seats.get(seat).copied().flatten() else {
            return 0;
        };
        let roster = &self.rosters[index];
        let rng = &mut self.stream.rng;
        self.infantry.clear();
        if roster.vehicles.is_empty() && roster.infantry.is_empty() {
            return 0;
        }
        let mut left = self.budget;
        let mut failed = 0;
        while left > 0 && failed < 20 {
            let choices = if left > self.budget / 3 && !roster.vehicles.is_empty() {
                &roster.vehicles
            } else {
                &roster.infantry
            };
            if choices.is_empty() {
                break;
            }
            let unit = choices[rng.range(0..=choices.len() as u32 - 1) as usize];
            // A free type must not cause an unbounded purchase loop.
            if unit.cost == 0 {
                failed += 1;
                continue;
            }
            let report = rng.next_u32() as u16;
            let placed = search(origin, last, 4, rng, |x, y, rng| {
                let spot = if unit.kind == 0 && unit.mobility != super::MOBILITY_FLY {
                    let mask = match self.infantry.entry((x, y)) {
                        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::hash_map::Entry::Vacant(e) if claim(unit, x, y) => {
                            e.insert(0)
                        }
                        _ => return false,
                    };
                    let start = rng.range(0..=3) as u8;
                    let Some(slot) = (0..4)
                        .map(|offset| 1 + (start + offset) % 4)
                        .find(|s| INFANTRY_SUB_CELLS.contains(s) && *mask & (1 << s) == 0)
                    else {
                        return false;
                    };
                    *mask |= 1 << slot;
                    Some(slot)
                } else if claim(unit, x, y) {
                    None
                } else {
                    return false;
                };
                emit(Escort {
                    type_id: &unit.id,
                    kind: unit.kind,
                    x,
                    y,
                    spot,
                });
                true
            });
            if placed {
                self.mobiles.push(report);
                left = left.saturating_sub(unit.cost);
            } else {
                failed += 1;
            }
        }
        left
    }
}

/// Search the center and then each perimeter in two sweeps. The second
/// sweep retries from the same heading with a signed offset on each axis.
fn search(
    origin: (i32, i32),
    last: i32,
    first_radius: i32,
    rng: &mut ScenarioRng,
    mut land: impl FnMut(i32, i32, &mut ScenarioRng) -> bool,
) -> bool {
    if land(origin.0, origin.1, rng) {
        return true;
    }
    let clamp = |v: i32| v.clamp(1, last.max(1));
    let jitter = |rng: &mut ScenarioRng| {
        let distance = rng.range(0..=1) as i32;
        if rng.range(0..=99) < 50 {
            distance
        } else {
            -distance
        }
    };
    for radius in first_radius..=31 {
        let heading = rng.range(0..=7) as usize;
        let directions = START_DIRS[heading..].iter().chain(&START_DIRS[..heading]);
        for (step, &(dx, dy)) in directions.cycle().take(2 * START_DIRS.len()).enumerate() {
            let mut x = clamp(origin.0.saturating_add(radius * dx));
            let mut y = clamp(origin.1.saturating_add(radius * dy));
            if step >= START_DIRS.len() {
                x = clamp(x.saturating_add(jitter(rng)));
                y = clamp(y.saturating_add(jitter(rng)));
            }
            if (x, y) != origin && land(x, y, rng) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests;
