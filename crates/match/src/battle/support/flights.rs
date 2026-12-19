//! Paradrop flights: spawn PDPLANE, fly to target, spaced releases, delayed land, return/dock.
//! Independent of carrier wings; only docks craft this module spawned.
//! Released infantry descend for [`DESCENT_TICKS`] before `reinforce_as` / techno config.

use std::collections::HashMap;

use rera21_sim::battle::{Battle, MOBILITY_FLY, Unit};
use serde::Serialize;

use super::super::{MAX_UNITS, UnitMeta, advance_next_id, configure_techno};
use crate::rules::Rules;

/// Stock RA2 paradrop transport type id ([General] ParadropPlane default).
const PLANE_TYPE: &str = "PDPLANE";
/// Concurrent active flights hard cap.
const MAX_FLIGHTS: usize = 8;
/// Infantry dropped per launch (MN02 expand ceiling).
const MAX_DROPS: usize = 32;
/// Hard cap on concurrent descending parachuters (`MAX_FLIGHTS * MAX_DROPS`).
const MAX_DESCENTS: usize = MAX_FLIGHTS * MAX_DROPS;
/// Chebyshev tiles from target to begin dropping.
const DROP_RADIUS: i32 = 2;
/// Expandable ring radius around the drop target while searching infantry cells.
const DROP_SEARCH_MAX: i32 = 4;
/// Reserved 4-connected steps from the plane toward its host (escape corridor).
const ESCAPE_LEN: i32 = 3;
/// Ticks between successful releases (no whole-squad teleport).
const DROP_INTERVAL: u32 = 2;
/// Simulated frames from release to landing (`end - start`).
const DESCENT_TICKS: u32 = 32;
/// Consecutive failed drop attempts before aborting remaining cargo.
const DROP_FAIL_LIMIT: u32 = 8;
/// Soft outbound floor; longer legs scale up via [`outbound_soft_limit`].
const FLIGHT_TIMEOUT: u32 = 600;
/// Absolute outbound safety cap (distance-adaptive flight still cannot exceed this).
const FLIGHT_HARD_CAP: u32 = 3600;
/// No Chebyshev progress for this long → soft timeout may fire.
const PROGRESS_STALL: u32 = 180;
/// Force dock if still returning this long after launch.
const RETURN_FORCE: u32 = 1800;
/// Re-issue move toward the drop cell this often while outbound (not while hovering).
const MOVE_REFRESH: u32 = 8;
const KIND_INFANTRY: u8 = 0;

/// Snapshot row for one descending parachuter (player airdrops only).
#[derive(Debug, PartialEq, Eq, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DescentView {
    pub type_id: String,
    pub side: u8,
    pub x: i32,
    pub y: i32,
    pub from_x: i32,
    pub from_y: i32,
    pub start: u32,
    pub end: u32,
}

/// In-flight parachute until `end`; unit spawn is deferred to landing.
struct Descent {
    type_id: String,
    side: u8,
    x: i32,
    y: i32,
    from_x: i32,
    from_y: i32,
    start: u32,
    end: u32,
}

/// Live paradrop aircraft queue. Caller drives [`Flights::tick`] each frame after sync.
#[derive(Default)]
pub(super) struct Flights {
    active: Vec<Flight>,
    /// Bounded parachute queue (≤ [`MAX_DESCENTS`]); survives plane return / loss.
    descents: Vec<Descent>,
}

struct Flight {
    plane: u32,
    host: u32,
    target: (i32, i32),
    /// Remaining infantry type ids (one entry per soldier).
    cargo: Vec<String>,
    launched: u32,
    /// Next tick at which another drop may occur.
    drop_at: u32,
    fail_streak: u32,
    returning: bool,
    last_move: u32,
    /// Chebyshev entry→target at launch; drives distance-adaptive soft timeout.
    range0: i32,
    /// Best Chebyshev distance to target observed while outbound.
    best_dist: i32,
    /// Tick when [`Self::best_dist`] last improved.
    progress_at: u32,
    /// Once true, hold near the target and stop re-issuing outbound move orders.
    hovering: bool,
}

impl Flights {
    /// Spawn one PDPLANE bound to `host`, load filtered `infantry`, and order it toward `target`.
    /// Returns `false` without leaving map remnants when the plane type, cargo, host, or caps fail.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch(
        &mut self,
        host: u32,
        target: (i32, i32),
        infantry: &[String],
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) -> bool {
        if self.active.len() >= MAX_FLIGHTS {
            return false;
        }
        if target.0 == i32::MIN
            || target.1 == i32::MIN
            || target.0 == i32::MAX
            || target.1 == i32::MAX
        {
            return false;
        }
        if !host_usable(battle, host) {
            return false;
        }
        let Some(plane_rules) = plane_techno(rules) else {
            return false;
        };
        let cargo = filter_cargo(rules, infantry);
        if cargo.is_empty() {
            return false;
        }
        let need = 1usize.saturating_add(cargo.len());
        let occupied = battle
            .units()
            .len()
            .saturating_add(battle.carried_count())
            .saturating_add(self.descents.len());
        if occupied.saturating_add(need) > MAX_UNITS {
            return false;
        }
        let Some(side) = unit_side(battle, host) else {
            return false;
        };
        let Some(at) = entry_cell(battle, host, target) else {
            return false;
        };
        // Refuse before spawn/charge: need ≥1 infantry cell near the target (not full-map scan).
        // Center may be tree/enemy; neighbors within DROP_SEARCH_MAX still count.
        if !has_nearby_drop_cell(battle, target) {
            return false;
        }
        let Some(plane) = spawn_plane(battle, rules, meta, next_id, plane_rules, side, at) else {
            return false;
        };
        if !battle.bind_sortie(plane, host) {
            // Pre-checks should make this unreachable; dock only works once bound.
            abort_plane(battle, meta, plane);
            return false;
        }
        battle.move_to(&[plane], target.0, target.1);
        let tick = battle.tick_count();
        let range0 = unit_pos(battle, plane)
            .map(|(px, py)| chebyshev(px, py, target.0, target.1))
            .unwrap_or(0);
        self.active.push(Flight {
            plane,
            host,
            target,
            cargo,
            launched: tick,
            drop_at: tick,
            fail_streak: 0,
            returning: false,
            last_move: tick,
            range0,
            best_dist: range0,
            progress_at: tick,
            hovering: false,
        });
        true
    }

    /// Optional snapshot of live descents; `None` when the queue is empty.
    pub(super) fn descents(&self) -> Option<Box<[DescentView]>> {
        if self.descents.is_empty() {
            return None;
        }
        Some(
            self.descents
                .iter()
                .map(|d| DescentView {
                    type_id: d.type_id.clone(),
                    side: d.side,
                    x: d.x,
                    y: d.y,
                    from_x: d.from_x,
                    from_y: d.from_y,
                    start: d.start,
                    end: d.end,
                })
                .collect(),
        )
    }

    /// Advance every active flight and due descents: release, land, return, dock, or reap losses.
    /// Plane loss cancels only unreleased cargo; already-released parachutes keep falling.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        let tick = battle.tick_count();
        // Split `active` so release registration can mutably borrow `descents`.
        let mut pending = std::mem::take(&mut self.active);
        if !pending.is_empty() {
            let mut dock = Vec::new();
            let mut clear_meta = Vec::new();
            let mut keep = Vec::with_capacity(pending.len());

            for mut flight in pending.drain(..) {
                let plane = flight.plane;
                if !unit_alive(battle, plane) || battle.is_controlled(plane) {
                    // Unreleased cargo dies with the flight; in-air descents continue.
                    if unit_alive(battle, plane) && battle.sortie_home(plane).is_some() {
                        dock.push(plane);
                    }
                    clear_meta.push(plane);
                    continue;
                }
                if !host_usable(battle, flight.host) {
                    dock.push(plane);
                    clear_meta.push(plane);
                    continue;
                }

                if !flight.returning {
                    let timed_out = outbound_timed_out(battle, &flight, tick);
                    if timed_out && !flight.cargo.is_empty() {
                        flight.cargo.clear();
                    }
                    if flight.cargo.is_empty() || timed_out {
                        flight.returning = true;
                        flight.hovering = false;
                        let _ = battle.sortie_return(plane);
                    } else {
                        drive_outbound(battle, rules, &mut self.descents, &mut flight, tick);
                    }
                }

                if flight.returning {
                    let _ = battle.sortie_return(plane);
                    if tick.saturating_sub(flight.launched) >= RETURN_FORCE {
                        dock.push(plane);
                        clear_meta.push(plane);
                        continue;
                    }
                    if near_host(battle, plane, flight.host) {
                        dock.push(plane);
                        clear_meta.push(plane);
                        continue;
                    }
                }

                keep.push(flight);
            }

            self.active = keep;
            if !dock.is_empty() {
                dock.sort_unstable();
                dock.dedup();
                battle.dock_sorties(&dock);
            }
            for id in clear_meta {
                meta.remove(&id);
            }
        }

        land_due(battle, rules, meta, next_id, &mut self.descents, tick);
    }
}

fn drive_outbound(
    battle: &mut Battle,
    rules: &Rules,
    descents: &mut Vec<Descent>,
    flight: &mut Flight,
    tick: u32,
) {
    let Some((px, py)) = unit_pos(battle, flight.plane) else {
        return;
    };
    let (tx, ty) = flight.target;
    let dist = chebyshev(px, py, tx, ty);
    if dist < flight.best_dist {
        flight.best_dist = dist;
        flight.progress_at = tick;
    }
    let in_range = dist <= DROP_RADIUS;

    if in_range {
        if !flight.hovering {
            // Lock the approach cell so drops do not keep re-steering the plane.
            flight.hovering = true;
            battle.move_to(&[flight.plane], px, py);
            flight.last_move = tick;
        }
        if tick >= flight.drop_at && !flight.cargo.is_empty() {
            let type_id = flight.cargo[0].clone();
            match try_release(battle, rules, descents, flight, &type_id, tick) {
                DropResult::Done => {
                    flight.cargo.remove(0);
                    flight.fail_streak = 0;
                    flight.drop_at = tick.saturating_add(DROP_INTERVAL);
                }
                DropResult::Wait => {
                    flight.fail_streak = flight.fail_streak.saturating_add(1);
                    if flight.fail_streak >= DROP_FAIL_LIMIT {
                        flight.cargo.clear();
                    }
                }
                DropResult::Stop => {
                    flight.cargo.clear();
                }
            }
        }
        if flight.cargo.is_empty() {
            flight.returning = true;
            flight.hovering = false;
            let _ = battle.sortie_return(flight.plane);
        }
        // Hold hover: do not refresh outbound move_to while dropping.
        return;
    }

    flight.hovering = false;
    if flight.cargo.is_empty() {
        flight.returning = true;
        let _ = battle.sortie_return(flight.plane);
        return;
    }

    if tick.saturating_sub(flight.last_move) >= MOVE_REFRESH {
        battle.move_to(&[flight.plane], tx, ty);
        flight.last_move = tick;
    }
}

enum DropResult {
    Done,
    Wait,
    Stop,
}

/// Register a parachute; defer `reinforce_as` / `configure_techno` / id advance until landing.
fn try_release(
    battle: &Battle,
    rules: &Rules,
    descents: &mut Vec<Descent>,
    flight: &Flight,
    type_id: &str,
    tick: u32,
) -> DropResult {
    if descents.len() >= MAX_DESCENTS {
        return DropResult::Wait;
    }
    let occupied = battle
        .units()
        .len()
        .saturating_add(battle.carried_count())
        .saturating_add(descents.len());
    if occupied >= MAX_UNITS {
        return DropResult::Stop;
    }
    let Some(techno) = rules.get(type_id) else {
        return DropResult::Done;
    };
    if techno.kind != KIND_INFANTRY {
        return DropResult::Done;
    }
    let Some((px, py)) = unit_pos(battle, flight.plane) else {
        return DropResult::Stop;
    };
    let Some(side) = unit_side(battle, flight.plane) else {
        return DropResult::Stop;
    };
    let reserved = descent_cells(descents);
    let Some((dx, dy)) = drop_cell(battle, px, py, flight.target, flight.host, &reserved) else {
        return DropResult::Wait;
    };
    let end = tick.saturating_add(DESCENT_TICKS);
    descents.push(Descent {
        type_id: techno.id.clone(),
        side,
        x: dx,
        y: dy,
        from_x: px,
        from_y: py,
        start: tick,
        end,
    });
    DropResult::Done
}

/// Spawn infantry whose descent clock has elapsed; plane may already be gone.
fn land_due(
    battle: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    descents: &mut Vec<Descent>,
    tick: u32,
) {
    if descents.is_empty() {
        return;
    }
    let mut waiting = Vec::with_capacity(descents.len());
    let mut due = Vec::new();
    for d in descents.drain(..) {
        if tick >= d.end {
            due.push(d);
        } else {
            waiting.push(d);
        }
    }
    let mut placed: Vec<(i32, i32)> = Vec::new();
    for d in due {
        let mut reserved = descent_cells(&waiting);
        reserved.extend_from_slice(&placed);
        let Some((x, y)) = landing_cell(battle, (d.x, d.y), &reserved) else {
            // Cell still blocked: keep falling and retry next tick.
            waiting.push(d);
            continue;
        };
        if !spawn_infantry(battle, rules, meta, next_id, &d.type_id, d.side, (x, y)) {
            waiting.push(d);
            continue;
        }
        placed.push((x, y));
    }
    *descents = waiting;
}

fn spawn_infantry(
    battle: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    type_id: &str,
    side: u8,
    pos: (i32, i32),
) -> bool {
    let occupied = battle.units().len().saturating_add(battle.carried_count());
    if occupied >= MAX_UNITS {
        return false;
    }
    let Some(techno) = rules.get(type_id) else {
        // Unknown type: drop the parachute rather than retry forever.
        return true;
    };
    if techno.kind != KIND_INFANTRY {
        return true;
    }
    if !ensure_next_id(battle, meta, next_id) {
        return false;
    }
    let id = *next_id;
    let hp = techno.strength.max(1);
    let unit = Unit {
        id,
        side,
        x: pos.0,
        y: pos.1,
        hp,
        kind: KIND_INFANTRY,
    };
    if !battle.reinforce_as(unit, techno.mobility) {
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
    *next_id = next_id.saturating_add(1);
    true
}

fn descent_cells(descents: &[Descent]) -> Vec<(i32, i32)> {
    descents.iter().map(|d| (d.x, d.y)).collect()
}

/// Recheck planned cell; if blocked, only nearby legal on-map cells (no full-map walk).
fn landing_cell(
    battle: &Battle,
    planned: (i32, i32),
    reserved: &[(i32, i32)],
) -> Option<(i32, i32)> {
    let (x, y) = planned;
    if !reserved.contains(&(x, y)) && battle.can_place(x, y, 1, 1) {
        return Some((x, y));
    }
    find_drop_candidate(battle, planned, None, reserved)
}

/// Launch gate: at least one infantry-sized cell within [`DROP_SEARCH_MAX`] of `target`.
fn has_nearby_drop_cell(battle: &Battle, target: (i32, i32)) -> bool {
    find_drop_candidate(battle, target, None, &[]).is_some()
}

/// Prefer cells near the drop target; expand rings; never land on the escape corridor
/// or other descending planned cells; respect terrain / occupancy (`can_place`).
fn drop_cell(
    battle: &Battle,
    px: i32,
    py: i32,
    target: (i32, i32),
    host: u32,
    occupied: &[(i32, i32)],
) -> Option<(i32, i32)> {
    let mut reserved = escape_corridor(battle, px, py, host);
    for cell in occupied {
        if !reserved.contains(cell) {
            reserved.push(*cell);
        }
    }
    find_drop_candidate(battle, target, Some((px, py)), &reserved)
}

/// Ring search around `target` only (no full-map walk). Shared by launch gate and drops.
fn find_drop_candidate(
    battle: &Battle,
    target: (i32, i32),
    plane: Option<(i32, i32)>,
    reserved: &[(i32, i32)],
) -> Option<(i32, i32)> {
    let (tx, ty) = target;
    for r in 0..=DROP_SEARCH_MAX {
        let mut best: Option<(i32, i32, i32)> = None;
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dy.abs()) != r {
                    continue;
                }
                let x = tx.saturating_add(dx);
                let y = ty.saturating_add(dy);
                if reserved.contains(&(x, y)) {
                    continue;
                }
                if !battle.can_place(x, y, 1, 1) {
                    continue;
                }
                // Keep drops near the hovering plane; do not teleport across the map.
                if let Some((px, py)) = plane {
                    if chebyshev(px, py, x, y) > DROP_RADIUS.saturating_add(DROP_SEARCH_MAX) {
                        continue;
                    }
                }
                let score = chebyshev(x, y, tx, ty);
                let take = match best {
                    None => true,
                    Some((bs, bx, by)) => score < bs || (score == bs && (y, x) < (by, bx)),
                };
                if take {
                    best = Some((score, x, y));
                }
            }
        }
        if let Some((_, x, y)) = best {
            return Some((x, y));
        }
    }
    None
}

/// Plane cell plus a short 4-connected path toward the living host.
fn escape_corridor(battle: &Battle, px: i32, py: i32, host: u32) -> Vec<(i32, i32)> {
    let mut cells = vec![(px, py)];
    let Some((hx, hy)) = unit_pos(battle, host) else {
        // No host fix: still keep the four cardinal exits free so the plane is not boxed in.
        for (ox, oy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            cells.push((px.saturating_add(ox), py.saturating_add(oy)));
        }
        return cells;
    };
    let mut x = px;
    let mut y = py;
    for _ in 0..ESCAPE_LEN {
        let dx = hx - x;
        let dy = hy - y;
        if dx == 0 && dy == 0 {
            break;
        }
        if dx.abs() >= dy.abs() && dx != 0 {
            x = x.saturating_add(dx.signum());
        } else if dy != 0 {
            y = y.saturating_add(dy.signum());
        } else {
            break;
        }
        cells.push((x, y));
    }
    cells
}

/// Soft travel budget from launch range; never below [`FLIGHT_TIMEOUT`] or above hard cap.
fn outbound_soft_limit(range0: i32) -> u32 {
    let travel = u32::try_from(range0.max(0))
        .unwrap_or(u32::MAX)
        .saturating_mul(10)
        .saturating_add(200);
    travel.clamp(FLIGHT_TIMEOUT, FLIGHT_HARD_CAP)
}

fn outbound_timed_out(battle: &Battle, flight: &Flight, tick: u32) -> bool {
    let elapsed = tick.saturating_sub(flight.launched);
    if elapsed >= FLIGHT_HARD_CAP {
        return true;
    }
    if flight.hovering {
        // Already on station: do not abort a live drop for travel soft-timeout.
        return false;
    }
    let soft = outbound_soft_limit(flight.range0);
    if elapsed < soft {
        return false;
    }
    let stalled = tick.saturating_sub(flight.progress_at) >= PROGRESS_STALL;
    if !stalled {
        return false;
    }
    match unit_pos(battle, flight.plane) {
        Some((px, py)) => chebyshev(px, py, flight.target.0, flight.target.1) > DROP_RADIUS,
        None => true,
    }
}

/// Engine requires ids strictly above the live field max; bump stale counters first.
fn ensure_next_id(battle: &Battle, meta: &HashMap<u32, UnitMeta>, next_id: &mut u32) -> bool {
    let mut max_id = 0u32;
    for u in battle.units() {
        max_id = max_id.max(u.id);
    }
    for (_, u) in battle.passengers() {
        max_id = max_id.max(u.id);
    }
    for &id in meta.keys() {
        max_id = max_id.max(id);
    }
    if *next_id <= max_id {
        if max_id == u32::MAX {
            return false;
        }
        *next_id = max_id.saturating_add(1);
    }
    advance_next_id(battle, meta, next_id)
}

fn spawn_plane(
    battle: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    aircraft: &str,
    side: u8,
    at: (i32, i32),
) -> Option<u32> {
    let techno = rules.get(aircraft)?;
    if techno.mobility != MOBILITY_FLY {
        return None;
    }
    if !ensure_next_id(battle, meta, next_id) {
        return None;
    }
    let id = *next_id;
    let hp = techno.strength.max(1);
    let unit = Unit {
        id,
        side,
        x: at.0,
        y: at.1,
        hp,
        kind: techno.kind.min(2),
    };
    if !battle.reinforce_as(unit, MOBILITY_FLY) {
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
    *next_id = next_id.saturating_add(1);
    Some(id)
}

fn plane_techno(rules: &Rules) -> Option<&str> {
    let techno = rules.get(PLANE_TYPE)?;
    if techno.mobility != MOBILITY_FLY {
        return None;
    }
    Some(PLANE_TYPE)
}

fn filter_cargo(rules: &Rules, infantry: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for id in infantry {
        if out.len() >= MAX_DROPS {
            break;
        }
        let Some(techno) = rules.get(id) else {
            continue;
        };
        if techno.kind != KIND_INFANTRY {
            continue;
        }
        out.push(techno.id.clone());
    }
    out
}

/// Entry from the authorizing host (base). Map-edge hosts are accepted as-is.
fn entry_cell(battle: &Battle, host: u32, target: (i32, i32)) -> Option<(i32, i32)> {
    let at = unit_pos(battle, host)?;
    if at == target {
        // Nudge off the exact target so move_to has a distinct destination.
        return Some((at.0.saturating_add(1), at.1));
    }
    Some(at)
}

fn abort_plane(battle: &mut Battle, meta: &mut HashMap<u32, UnitMeta>, plane: u32) {
    if battle.sortie_home(plane).is_some() {
        battle.dock_sorties(&[plane]);
    } else {
        // Safe no-op when campaign is off; launch pre-validates bind so this is rare.
        battle.scenario_destroy(&[plane]);
    }
    meta.remove(&plane);
}

fn host_usable(battle: &Battle, host: u32) -> bool {
    unit_alive(battle, host) && !battle.is_controlled(host)
}

fn unit_alive(battle: &Battle, id: u32) -> bool {
    matches!(
        super::super::unit_by_sorted_id(battle.units(), id),
        Some(u) if u.hp > 0
    )
}

fn unit_pos(battle: &Battle, id: u32) -> Option<(i32, i32)> {
    super::super::unit_by_sorted_id(battle.units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| (u.x, u.y))
}

fn unit_side(battle: &Battle, id: u32) -> Option<u8> {
    super::super::unit_by_sorted_id(battle.units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| u.side)
}

fn near_host(battle: &Battle, plane: u32, host: u32) -> bool {
    match (unit_pos(battle, plane), unit_pos(battle, host)) {
        (Some((px, py)), Some((hx, hy))) => chebyshev(px, py, hx, hy) <= 1,
        _ => false,
    }
}

fn chebyshev(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs().max((ay - by).abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sections;

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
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

    fn paradrop_rules() -> Rules {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "E1"), ("1", "E2")]),
            ("AircraftTypes", &[("0", "PDPLANE")]),
            ("E1", &[("Strength", "125"), ("Speed", "4"), ("Sight", "5")]),
            ("E2", &[("Strength", "100"), ("Speed", "4"), ("Sight", "4")]),
            (
                "PDPLANE",
                &[("Strength", "200"), ("Speed", "12"), ("Sight", "6")],
            ),
        ]);
        Rules::new(&ini)
    }

    fn battle_host() -> (Battle, HashMap<u32, UnitMeta>, u32) {
        let mut battle = Battle::new(
            16,
            16,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 2,
                    y: 2,
                    hp: 800,
                    kind: 2,
                },
                Unit {
                    id: 2,
                    side: 1,
                    x: 14,
                    y: 14,
                    hp: 200,
                    kind: 1,
                },
            ],
            vec![false; 256],
        );
        battle.set_campaign(true);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(800),
                sight: Some(8),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("TARGET".into()),
                max_hp: Some(200),
                sight: Some(5),
            },
        );
        (battle, meta, 3)
    }

    #[test]
    fn launch_binds_pdplane_and_loads_infantry() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let mut flights = Flights::default();
        let cargo = vec!["E1".into(), "E1".into(), "E2".into()];
        let before = battle.units().len();
        assert!(flights.launch(
            1,
            (10, 10),
            &cargo,
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        assert_eq!(flights.active.len(), 1);
        assert_eq!(
            battle.units().len(),
            before + 1,
            "only the plane spawns at launch"
        );
        let plane = flights.active[0].plane;
        assert_eq!(battle.sortie_home(plane), Some(1));
        assert_eq!(
            meta.get(&plane).and_then(|m| m.type_id.as_deref()),
            Some("PDPLANE")
        );
        assert_eq!(flights.active[0].cargo.len(), 3);
        assert!(
            !battle.is_controlled(plane),
            "sortie craft stay player-side and AA-vulnerable"
        );
    }

    #[test]
    fn launch_rejects_missing_pdplane_without_remnants() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "E1")]),
            ("E1", &[("Strength", "100"), ("Speed", "4")]),
        ]);
        let rules = Rules::new(&ini);
        let (mut battle, mut meta, mut next_id) = battle_host();
        let before = battle.units().len();
        let mut flights = Flights::default();
        assert!(!flights.launch(
            1,
            (8, 8),
            &["E1".into()],
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        assert!(flights.active.is_empty());
        assert_eq!(battle.units().len(), before);
        assert!(meta.keys().all(|&id| id == 1 || id == 2));
    }

    #[test]
    fn launch_rejects_all_illegal_infantry_without_plane() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let before = battle.units().len();
        let mut flights = Flights::default();
        assert!(!flights.launch(
            1,
            (8, 8),
            &["PDPLANE".into(), "MISSING".into()],
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        assert!(flights.active.is_empty());
        assert_eq!(battle.units().len(), before);
    }

    #[test]
    fn launch_rejects_fully_blocked_drop_zone_without_plane() {
        let rules = paradrop_rules();
        let mut battle = Battle::new(
            16,
            16,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 2,
                    y: 2,
                    hp: 800,
                    kind: 2,
                },
                Unit {
                    id: 2,
                    side: 1,
                    x: 14,
                    y: 14,
                    hp: 200,
                    kind: 1,
                },
            ],
            vec![true; 256],
        );
        battle.set_campaign(true);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(800),
                sight: Some(8),
            },
        );
        let mut next_id = 3;
        let before = battle.units().len();
        let mut flights = Flights::default();
        assert!(!flights.launch(
            1,
            (8, 8),
            &["E1".into()],
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        assert!(flights.active.is_empty());
        assert_eq!(battle.units().len(), before);
        assert!(!meta.contains_key(&3));
    }

    #[test]
    fn launch_allows_when_target_center_blocked_but_neighbors_free() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        // Enemy occupies the ordered center; adjacent land cells stay free.
        let enemy = Unit {
            id: 3,
            side: 1,
            x: 10,
            y: 10,
            hp: 240,
            kind: 1,
        };
        assert!(battle.reinforce_as(enemy, 0));
        next_id = next_id.max(4);
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (10, 10),
            &["E1".into()],
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        assert_eq!(flights.active.len(), 1);
    }

    #[test]
    fn launch_rejects_over_flight_cap() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let mut flights = Flights::default();
        for i in 0..MAX_FLIGHTS {
            assert!(
                flights.launch(
                    1,
                    (6 + i as i32, 6),
                    &["E1".into()],
                    &mut battle,
                    &rules,
                    &mut meta,
                    &mut next_id,
                ),
                "flight {i} should launch"
            );
        }
        let units_at_cap = battle.units().len();
        assert!(!flights.launch(
            1,
            (4, 4),
            &["E1".into()],
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        assert_eq!(flights.active.len(), MAX_FLIGHTS);
        assert_eq!(battle.units().len(), units_at_cap);
    }

    #[test]
    fn drops_are_spaced_near_target_not_teleported() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (3, 3),
            &["E1".into(), "E1".into(), "E2".into()],
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        let plane = flights.active[0].plane;
        // Place the plane on the drop cell so the first ticks can unload.
        if let Some(i) = battle.units().iter().position(|u| u.id == plane) {
            // reinforce may have offset spawn; drive by seeding flight target to plane cell.
            let (px, py) = (battle.units()[i].x, battle.units()[i].y);
            flights.active[0].target = (px, py);
        }
        let infantry_before = count_infantry(&battle);

        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert_eq!(
            flights.descents.len(),
            1,
            "first in-range tick releases exactly one parachute"
        );
        assert_eq!(
            count_infantry(&battle),
            infantry_before,
            "release must not spawn commandable infantry yet"
        );
        let first_start = flights.descents[0].start;
        let first_end = flights.descents[0].end;
        assert_eq!(flights.descents[0].type_id, "E1");
        assert_eq!(
            first_end.saturating_sub(first_start),
            DESCENT_TICKS,
            "release schedules a full {DESCENT_TICKS}-tick descent"
        );
        let view = flights.descents().expect("descent snapshot");
        assert_eq!(view.len(), 1);
        assert_eq!(view[0].type_id, "E1");
        assert_eq!(view[0].from_x, flights.descents[0].from_x);
        assert_eq!(view[0].from_y, flights.descents[0].from_y);

        // Interval gate: immediate second tick must not release another.
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert_eq!(
            flights.descents.len(),
            1,
            "DROP_INTERVAL must space releases"
        );

        for _ in 0..DROP_INTERVAL {
            battle.tick();
        }
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert_eq!(flights.descents.len(), 2, "second release after interval");
        assert_eq!(count_infantry(&battle), infantry_before);

        // Dock without burning past descent end. Tick is still << RETURN_FORCE, so
        // `launched = tick.saturating_sub(RETURN_FORCE)` clamps to 0 and cannot fire;
        // empty cargo + returning + near_host (plane still on host entry) docks now.
        let land_first = flights.descents.iter().map(|d| d.end).min().unwrap();
        let land_last = flights.descents.iter().map(|d| d.end).max().unwrap();
        assert_eq!(land_first, first_end);
        assert!(
            battle.tick_count() < RETURN_FORCE,
            "early-dock case must run while tick is still small"
        );
        assert!(
            battle.tick_count() < land_first,
            "must still be mid-descent before forcing early dock"
        );
        let host = flights.active[0].host;
        assert!(
            near_host(&battle, plane, host),
            "plane remains on host entry so near_host docks without RETURN_FORCE wait"
        );
        flights.active[0].cargo.clear();
        flights.active[0].returning = true;
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert!(flights.active.is_empty(), "plane docks while chutes fall");
        assert!(
            battle.units().iter().all(|u| u.id != plane),
            "PDPLANE docked away"
        );
        assert_eq!(flights.descents.len(), 2);
        assert_eq!(
            count_infantry(&battle),
            infantry_before,
            "dock must not spawn infantry early"
        );

        // Mid-descent: full DESCENT_TICKS must elapse before commandable infantry.
        while battle.tick_count() < land_first {
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
            assert_eq!(
                count_infantry(&battle),
                infantry_before,
                "infantry appear only when descent end is due"
            );
            battle.tick();
        }
        assert_eq!(
            battle.tick_count().saturating_sub(first_start),
            DESCENT_TICKS,
            "first chute lands only after a full {DESCENT_TICKS} frames"
        );
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert!(
            count_infantry(&battle) > infantry_before,
            "due parachutes become units only at end"
        );
        while battle.tick_count() < land_last {
            battle.tick();
        }
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert!(flights.descents.is_empty());
        assert_eq!(count_infantry(&battle), infantry_before + 2);

        let e1 = battle
            .units()
            .iter()
            .find(|u| meta.get(&u.id).and_then(|m| m.type_id.as_deref()) == Some("E1"))
            .expect("landed E1");
        assert_eq!(e1.kind, KIND_INFANTRY);
        assert_eq!(e1.hp, 125);
        assert!(
            battle.sortie_home(e1.id).is_none(),
            "landed infantry are commandable"
        );
    }

    #[test]
    fn plane_lost_stops_further_drops() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (3, 3),
            &["E1".into(), "E1".into(), "E1".into()],
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        let plane = flights.active[0].plane;
        if let Some(u) = battle.units().iter().find(|u| u.id == plane) {
            flights.active[0].target = (u.x, u.y);
        }
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert_eq!(flights.descents.len(), 1, "one release before loss");
        let released_start = flights.descents[0].start;
        let land_at = flights.descents[0].end;
        assert_eq!(
            land_at.saturating_sub(released_start),
            DESCENT_TICKS,
            "released chute keeps its full descent schedule"
        );
        assert_eq!(
            flights.active[0].cargo.len(),
            2,
            "two infantry remain unreleased on the plane"
        );
        let infantry_before = count_infantry(&battle);

        // Death after the first release: unreleased cargo cancels with the flight.
        battle.scenario_destroy(&[plane]);
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert!(flights.active.is_empty(), "lost plane clears the flight");
        assert_eq!(
            flights.descents.len(),
            1,
            "already-released chute keeps falling"
        );
        assert_eq!(
            count_infantry(&battle),
            infantry_before,
            "no further releases after the plane is destroyed"
        );
        assert!(!meta.contains_key(&plane));
        assert!(
            battle.units().iter().all(|u| u.id != plane || u.hp == 0),
            "destroyed plane is gone from the living field"
        );

        // Already-jumped chute must wait until `end`; cancelled cargo must not appear.
        while battle.tick_count() < land_at {
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
            assert_eq!(
                flights.descents.len(),
                1,
                "loss must not schedule further descents"
            );
            assert_eq!(
                count_infantry(&battle),
                infantry_before,
                "released chute lands on schedule, not early"
            );
            battle.tick();
        }
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert!(flights.descents.is_empty());
        assert_eq!(
            count_infantry(&battle),
            infantry_before + 1,
            "released parachute still lands after plane loss"
        );

        // Extra frames: cancelled unreleased cargo must stay cancelled.
        for _ in 0..DESCENT_TICKS {
            battle.tick();
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        }
        assert!(flights.descents.is_empty());
        assert_eq!(
            count_infantry(&battle),
            infantry_before + 1,
            "unreleased cargo cancelled by plane loss never lands"
        );
    }

    #[test]
    fn dock_clears_plane_without_touching_foreign_sortie() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        // Foreign carrier craft (wings-owned) already on the map.
        let foreign = Unit {
            id: 9,
            side: 0,
            x: 5,
            y: 5,
            hp: 100,
            kind: 1,
        };
        assert!(battle.reinforce_as(foreign, MOBILITY_FLY));
        assert!(battle.bind_sortie(9, 1));
        meta.insert(
            9,
            UnitMeta {
                type_id: Some("ORCA".into()),
                max_hp: Some(100),
                sight: Some(5),
            },
        );
        // Engine ids must exceed the live field max; production also guards a stale counter.
        next_id = next_id.max(10);

        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (2, 3),
            &["E1".into()],
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        let plane = flights.active[0].plane;
        // Empty cargo + aged launch → RETURN_FORCE docks only this plane.
        flights.active[0].cargo.clear();
        flights.active[0].returning = true;
        flights.active[0].launched = 0;
        for _ in 0..RETURN_FORCE {
            battle.tick();
        }
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);

        assert!(flights.active.is_empty());
        assert!(!meta.contains_key(&plane));
        assert!(
            battle.units().iter().all(|u| u.id != plane),
            "paradrop plane must be docked away"
        );
        assert_eq!(battle.sortie_home(9), Some(1));
        assert!(meta.contains_key(&9));
        assert!(battle.units().iter().any(|u| u.id == 9 && u.hp > 0));
    }

    #[test]
    fn filter_cargo_caps_and_skips_non_infantry() {
        let rules = paradrop_rules();
        let mut ids = vec!["E1".into(); MAX_DROPS + 4];
        ids.push("PDPLANE".into());
        let cargo = filter_cargo(&rules, &ids);
        assert_eq!(cargo.len(), MAX_DROPS);
        assert!(cargo.iter().all(|id| id == "E1"));
    }

    #[test]
    fn chebyshev_drop_radius() {
        assert_eq!(chebyshev(0, 0, 0, 0), 0);
        assert_eq!(chebyshev(2, 2, 4, 2), 2);
        assert!(chebyshev(2, 2, 5, 2) > DROP_RADIUS);
    }

    #[test]
    fn outbound_soft_limit_scales_with_range_and_caps() {
        assert_eq!(outbound_soft_limit(0), FLIGHT_TIMEOUT);
        assert_eq!(outbound_soft_limit(40), FLIGHT_TIMEOUT);
        assert!(outbound_soft_limit(80) > FLIGHT_TIMEOUT);
        assert_eq!(outbound_soft_limit(10_000), FLIGHT_HARD_CAP);
    }

    fn count_infantry(battle: &Battle) -> usize {
        battle
            .units()
            .iter()
            .filter(|u| u.kind == KIND_INFANTRY && u.hp > 0)
            .count()
    }

    /// Fly to an open mid-map target, release `n` chutes with real ticks, dock early, then land.
    fn assert_squad_drop_docks_early(n: usize) {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let mut flights = Flights::default();
        let cargo = vec!["E1".into(); n];
        let target = (8, 8);
        assert!(flights.launch(
            1,
            target,
            &cargo,
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        let plane = flights.active[0].plane;
        let before = count_infantry(&battle);
        let launched_at = battle.tick_count();
        let mut reached_drop = false;
        let mut released = 0usize;

        // Open 16×16: travel + spaced release + return must beat RETURN_FORCE by a wide margin.
        for _ in 0..(RETURN_FORCE / 2) {
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
            battle.tick();
            if let Some((px, py)) = unit_pos(&battle, plane) {
                if chebyshev(px, py, target.0, target.1) <= DROP_RADIUS {
                    reached_drop = true;
                }
            }
            released = flights
                .descents
                .len()
                .saturating_add(count_infantry(&battle).saturating_sub(before));
            if flights.active.is_empty() && flights.descents.is_empty() {
                break;
            }
        }

        assert!(reached_drop, "{n}-squad plane must reach the drop radius");
        assert!(
            flights.active.is_empty(),
            "{n}-squad flight must finish without RETURN_FORCE"
        );
        assert!(
            battle.units().iter().all(|u| u.id != plane),
            "PDPLANE must dock away after {n}-squad drop"
        );
        // Finish any chutes still in the air after the plane docks.
        for _ in 0..=DESCENT_TICKS {
            if flights.descents.is_empty() {
                break;
            }
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
            battle.tick();
        }
        assert!(
            flights.descents.is_empty(),
            "{n}-squad descents must finish after dock"
        );
        let landed = count_infantry(&battle).saturating_sub(before);
        assert_eq!(landed, n, "{n} infantry must all land via spaced releases");
        assert!(
            released >= n,
            "{n}-squad must release all cargo before or while docking"
        );
        let elapsed = battle.tick_count().saturating_sub(launched_at);
        assert!(
            elapsed < RETURN_FORCE / 3,
            "{n}-squad open-map recovery elapsed {elapsed}, expected << {RETURN_FORCE}"
        );
        // Landed near the ordered target, not teleported onto the host.
        let near_target = battle
            .units()
            .iter()
            .filter(|u| u.kind == KIND_INFANTRY && u.hp > 0)
            .filter(|u| chebyshev(u.x, u.y, target.0, target.1) <= DROP_SEARCH_MAX)
            .count();
        assert_eq!(
            near_target, n,
            "infantry should cluster around the drop target"
        );
    }

    #[test]
    fn drops_eight_infantry_and_docks_before_return_force() {
        assert_squad_drop_docks_early(8);
    }

    #[test]
    fn drops_nine_infantry_and_docks_before_return_force() {
        assert_squad_drop_docks_early(9);
    }
}
