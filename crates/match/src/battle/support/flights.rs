//! Paradrop flights: spawn the configured plane, fly to target, spaced releases, delayed land, return/dock.
//! Independent of carrier wings; only docks craft this module spawned.
//! Released infantry descend for [`DESCENT_TICKS`] before `reinforce_exact` / techno config.

use std::collections::{BTreeSet, HashMap, VecDeque};

use rera21_sim::battle::{Battle, MOBILITY_FLY, Unit};
use serde::Serialize;

use super::super::{UnitMeta, advance_next_id, configure_techno};
use crate::rules::Rules;

/// Expandable ring radius around the drop target while searching infantry cells.
const DROP_SEARCH_MAX: i32 = 4;
/// Ticks between successful releases (no whole-squad teleport).
const DROP_INTERVAL: u32 = 2;
/// Simulated frames from release to landing (`end - start`).
const DESCENT_TICKS: u32 = 32;
/// Retry an interrupted route at the normal order refresh cadence.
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
    /// Retry a blocked landing without rewinding the visible descent clock.
    retry_at: u32,
}

/// Live paradrop aircraft queue. Caller drives [`Flights::tick`] each frame after sync.
#[derive(Default)]
pub(super) struct Flights {
    active: Vec<Flight>,
    /// Released parachutes survive aircraft return or loss.
    descents: Vec<Descent>,
    next_landing: Option<u32>,
}

/// Counted groups keep even large authored counts proportional to the INI rows.
#[derive(Clone)]
pub(super) struct CargoGroup {
    pub(super) type_id: String,
    pub(super) remaining: u32,
}

#[cfg(test)]
impl From<&str> for CargoGroup {
    fn from(type_id: &str) -> Self {
        Self { type_id: type_id.to_owned(), remaining: 1 }
    }
}

struct Flight {
    plane: u32,
    host: u32,
    target: (i32, i32),
    /// One front group is consumed in authored order, one release per interval.
    cargo: VecDeque<CargoGroup>,
    drop_at: u32,
    returning: bool,
    return_to: Option<(i32, i32)>,
    last_move: u32,
    /// Once true, hold near the target and stop re-issuing outbound move orders.
    hovering: bool,
}

impl Flights {
    /// Spawn one paradrop aircraft bound to `host`, load filtered `infantry`, and order it toward `target`.
    /// Returns `false` without leaving map remnants when the plane, cargo, host or target is invalid.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch(
        &mut self,
        host: u32,
        target: (i32, i32),
        infantry: &[CargoGroup],
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) -> bool {
        if !(0..battle.map_width()).contains(&target.0)
            || !(0..battle.map_height()).contains(&target.1)
            || !battle.cell_playable(target.0, target.1)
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
        // A bound sortie accepts a destination for any owning side.
        if !battle.sortie_land(plane, target.0, target.1) {
            abort_plane(battle, meta, plane);
            return false;
        }
        let tick = battle.tick_count();
        self.active.push(Flight {
            plane,
            host,
            target,
            cargo,
            drop_at: tick,
            returning: false,
            return_to: None,
            last_move: tick,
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
        let mut dock = Vec::new();
        let mut reserved = None;
        let descents = &mut self.descents;
        let initial_len = descents.len();
        self.active.retain_mut(|flight| {
            let plane = flight.plane;
            if !unit_alive(battle, plane)
                || battle.is_controlled(plane)
                || !host_usable(battle, flight.host)
            {
                // Released parachutes survive the loss of either endpoint.
                if battle.sortie_home(plane).is_some() {
                    dock.push(plane);
                }
                meta.remove(&plane);
                return false;
            }
            if !flight.returning {
                drive_outbound(battle, rules, descents, &mut reserved, flight, tick);
            }
            if flight.returning {
                if near_host(battle, plane, flight.host) {
                    dock.push(plane);
                    meta.remove(&plane);
                    return false;
                }
                let home = unit_pos(battle, flight.host);
                if flight.return_to != home || needs_new_order(battle, flight, tick) {
                    if battle.sortie_return(plane) {
                        flight.return_to = home;
                        flight.last_move = tick;
                    }
                }
            }
            true
        });
        if !dock.is_empty() {
            dock.sort_unstable();
            battle.dock_sorties(&dock);
        }
        if descents.len() > initial_len {
            let first = descents[initial_len].end;
            self.next_landing = Some(self.next_landing.map_or(first, |old| old.min(first)));
        }
        if self.next_landing.is_some_and(|due| due <= tick) {
            land_due(battle, rules, meta, next_id, descents, tick);
            self.next_landing = descents.iter().map(|d| d.retry_at).min();
        }
    }
}

fn needs_new_order(battle: &Battle, flight: &Flight, tick: u32) -> bool {
    tick.saturating_sub(flight.last_move) >= MOVE_REFRESH && battle.order_idle(flight.plane)
}

/// General.ParadropRadius is a distance in leptons. Compare squared distances
/// so fractional cell ranges and diagonal approaches keep their boundaries.
fn in_drop_range(plane: (i32, i32), target: (i32, i32), radius: u32) -> bool {
    let dx = u64::from(plane.0.abs_diff(target.0)) * 256;
    let dy = u64::from(plane.1.abs_diff(target.1)) * 256;
    let radius = u64::from(radius);
    dx <= radius && dy <= radius && dx * dx <= radius * radius - dy * dy
}

fn drive_outbound(
    battle: &mut Battle,
    rules: &Rules,
    descents: &mut Vec<Descent>,
    reserved: &mut Option<BTreeSet<(i32, i32)>>,
    flight: &mut Flight,
    tick: u32,
) {
    if flight.cargo.is_empty() {
        flight.returning = true;
        return;
    }
    let Some(pos) = unit_pos(battle, flight.plane) else {
        return;
    };
    let target = flight.target;
    if !in_drop_range(pos, target, rules.general.paradrop.radius_leptons) {
        flight.hovering = false;
        if needs_new_order(battle, flight, tick) {
            let _ = battle.sortie_land(flight.plane, target.0, target.1);
            flight.last_move = tick;
        }
        return;
    }
    if !flight.hovering {
        flight.hovering = true;
        let _ = battle.sortie_land(flight.plane, pos.0, pos.1);
        flight.last_move = tick;
    }
    if tick < flight.drop_at {
        return;
    }
    // Share reservations between all planes attempting a release this tick.
    let cells = reserved.get_or_insert_with(|| descent_cells(descents));
    flight.drop_at = tick.saturating_add(DROP_INTERVAL);
    let type_id = &flight.cargo[0].type_id;
    if try_release(battle, rules, descents, cells, flight, type_id, tick) {
        flight.cargo[0].remaining -= 1;
        if flight.cargo[0].remaining == 0 {
            flight.cargo.pop_front();
        }
        flight.returning = flight.cargo.is_empty();
    }
}

/// Register a parachute; defer `reinforce_exact` / `configure_techno` / id advance until landing.
fn try_release(
    battle: &Battle,
    rules: &Rules,
    descents: &mut Vec<Descent>,
    reserved: &mut BTreeSet<(i32, i32)>,
    flight: &Flight,
    type_id: &str,
    tick: u32,
) -> bool {
    let Some(techno) = rules.get(type_id).filter(|row| row.kind == KIND_INFANTRY) else {
        return false;
    };
    let Some((px, py)) = unit_pos(battle, flight.plane) else {
        return false;
    };
    let Some(side) = unit_side(battle, flight.plane) else {
        return false;
    };
    let Some((dx, dy)) = find_drop_candidate(battle, flight.target, reserved) else {
        return false;
    };
    reserved.insert((dx, dy));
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
        retry_at: end,
    });
    true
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
        if tick >= d.retry_at {
            due.push(d);
        } else {
            waiting.push(d);
        }
    }
    let mut reserved = descent_cells(&waiting);
    for mut d in due {
        let position = find_drop_candidate(battle, (d.x, d.y), &reserved);
        if let Some(cell) = position {
            if spawn_infantry(battle, rules, meta, next_id, &d.type_id, d.side, cell) {
                reserved.insert(cell);
                continue;
            }
        }
        reserved.insert((d.x, d.y));
        d.retry_at = tick.saturating_add(DROP_INTERVAL);
        waiting.push(d);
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
    if !battle.reinforce_exact(unit, techno.mobility) {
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

fn descent_cells(descents: &[Descent]) -> BTreeSet<(i32, i32)> {
    descents.iter().map(|d| (d.x, d.y)).collect()
}

fn has_nearby_drop_cell(battle: &Battle, target: (i32, i32)) -> bool {
    find_drop_candidate(battle, target, &BTreeSet::new()).is_some()
}

/// Chebyshev rings, then row-major order within each ring. A flying plane
/// has its own occupancy layer and need not reserve a ground escape path.
fn find_drop_candidate(
    battle: &Battle,
    target: (i32, i32),
    reserved: &BTreeSet<(i32, i32)>,
) -> Option<(i32, i32)> {
    let (tx, ty) = target;
    for r in 0..=DROP_SEARCH_MAX {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dy.abs()) != r {
                    continue;
                }
                let x = tx.saturating_add(dx);
                let y = ty.saturating_add(dy);
                if !reserved.contains(&(x, y)) && battle.can_place(x, y, 1, 1) {
                    return Some((x, y));
                }
            }
        }
    }
    None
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
    let techno = rules.get(&rules.general.paradrop.plane)?;
    if techno.mobility != MOBILITY_FLY {
        return None;
    }
    Some(&techno.id)
}

fn filter_cargo(rules: &Rules, infantry: &[CargoGroup]) -> VecDeque<CargoGroup> {
    infantry.iter().filter_map(|group| {
        let techno = rules.get(&group.type_id)?;
        (group.remaining != 0 && techno.kind == KIND_INFANTRY).then(|| CargoGroup {
            type_id: techno.id.clone(),
            remaining: group.remaining,
        })
    }).collect()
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
    fn flight_uses_the_configured_aircraft_and_release_radius() {
        for (radius, released) in [("767", 0), ("768", 1)] {
            let ini = sections(&[
                ("General", &[("ParadropPlane", "LIFTER"), ("ParadropRadius", radius)]),
                ("InfantryTypes", &[("0", "E1")]),
                ("AircraftTypes", &[("0", "LIFTER")]),
                ("E1", &[("Strength", "100"), ("Speed", "4")]),
                ("LIFTER", &[("Strength", "200"), ("Speed", "12")]),
            ]);
            let rules = Rules::new(&ini);
            let (mut battle, mut meta, mut next_id) = battle_host();
            let mut flights = Flights::default();
            assert!(flights.launch(
                1, (5, 2), &["E1".into(), "E1".into()], &mut battle, &rules, &mut meta, &mut next_id,
            ));
            let plane = flights.active[0].plane;
            assert_eq!(meta[&plane].type_id.as_deref(), Some("LIFTER"));
            assert_eq!(unit_pos(&battle, plane), Some((2, 2)));
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
            assert_eq!(flights.descents.len(), released);
        }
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
    fn independent_flights_keep_all_aircraft_and_delayed_drops() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let mut flights = Flights::default();
        for i in 0..12 {
            assert!(
                flights.launch(
                    1,
                    (4 + i % 10, 6),
                    &["E1".into()],
                    &mut battle,
                    &rules,
                    &mut meta,
                    &mut next_id,
                ),
                "flight {i} should launch"
            );
        }
        assert_eq!(flights.active.len(), 12);
        for flight in &flights.active {
            assert_eq!(battle.sortie_home(flight.plane), Some(1));
        }
        let flight = &flights.active[0];
        // Existing drops outside this target must not prevent a legal release.
        for _ in 0..256 {
            flights.descents.push(Descent {
                type_id: "E1".into(), side: 0, x: 15, y: 15,
                from_x: 15, from_y: 15, start: 0, end: DESCENT_TICKS, retry_at: DESCENT_TICKS,
            });
        }
        let mut cells = descent_cells(&flights.descents);
        assert!(try_release(
            &battle, &rules, &mut flights.descents, &mut cells, flight, "E1", 0,
        ));
        assert_eq!(flights.descents.len(), 257);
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

        // Empty cargo and a nearby host permit docking while chutes are still falling.
        let land_first = flights.descents.iter().map(|d| d.end).min().unwrap();
        let land_last = flights.descents.iter().map(|d| d.end).max().unwrap();
        assert_eq!(land_first, first_end);
        assert!(
            battle.tick_count() < land_first,
            "must still be mid-descent before forcing early dock"
        );
        let host = flights.active[0].host;
        assert!(
            near_host(&battle, plane, host),
            "the plane must still be near the host"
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
        assert!(near_host(&battle, plane, 1));
        flights.active[0].cargo.clear();
        flights.active[0].returning = true;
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
    fn filter_cargo_preserves_groups_and_skips_non_infantry() {
        let rules = paradrop_rules();
        let mut ids = vec![CargoGroup::from("E1"); 40];
        ids[0].remaining = 500_000;
        ids.push("PDPLANE".into());
        let cargo = filter_cargo(&rules, &ids);
        assert_eq!(cargo.len(), 40);
        assert_eq!(cargo[0].remaining, 500_000);
        assert!(cargo.iter().all(|group| group.type_id == "E1"));
    }

    #[test]
    fn release_distance_in_leptons_includes_the_boundary_but_not_square_corners() {
        assert!(in_drop_range((2, 2), (6, 2), 1024));
        assert!(!in_drop_range((2, 2), (6, 2), 1023));
        assert!(!in_drop_range((2, 2), (5, 5), 1024));
        assert!(in_drop_range((2, 2), (2, 2), 0));
        assert!(!in_drop_range((2, 2), (2, 3), 0));
        assert!(in_drop_range((0, 0), (1000, 1000), u32::MAX));
    }

    #[test]
    fn congested_zone_keeps_cargo_until_a_real_landing_slot_opens() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let mut playable = vec![false; 256];
        playable[2 * 16 + 2] = true;
        playable[3 * 16 + 3] = true;
        assert!(battle.set_playable(playable));
        let mut flights = Flights::default();
        assert!(flights.launch(
            1, (3, 3), &["E1".into()], &mut battle, &rules, &mut meta, &mut next_id,
        ));
        let blocker = next_id;
        let unit = Unit { id: blocker, side: 0, x: 3, y: 3, hp: 100, kind: 1 };
        assert!(battle.reinforce_exact(unit, rera21_sim::battle::MOBILITY_LAND));
        next_id += 1;
        for _ in 0..40 {
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
            battle.tick();
        }
        assert_eq!(flights.active[0].cargo[0].remaining, 1);
        assert!(flights.descents.is_empty());
        battle.scenario_destroy(&[blocker]);
        flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        assert_eq!(flights.descents.len(), 1);
        assert_eq!((flights.descents[0].x, flights.descents[0].y), (3, 3));
        for _ in 0..DESCENT_TICKS {
            battle.tick();
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
        }
        assert!(flights.descents.is_empty());
        assert_eq!(count_infantry(&battle), 1);
    }

    #[test]
    fn a_live_plane_keeps_a_long_outbound_order_and_its_cargo() {
        let rules = paradrop_rules();
        let (mut battle, mut meta, mut next_id) = battle_host();
        let mut flights = Flights::default();
        assert!(flights.launch(
            1, (12, 12), &["E1".into()], &mut battle, &rules, &mut meta, &mut next_id,
        ));
        let flight = &mut flights.active[0];
        let mut reserved = None;
        drive_outbound(&mut battle, &rules, &mut flights.descents, &mut reserved, flight, 5000);
        assert!(!flight.returning);
        assert_eq!(flight.cargo[0].remaining, 1);
        assert!(flights.descents.is_empty());
        assert!(!battle.order_idle(flight.plane));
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
        let cargo = vec![CargoGroup { type_id: "E1".into(), remaining: n as u32 }];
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

        // Bound the test run independently of gameplay.
        for _ in 0..900 {
            flights.tick(&mut battle, &rules, &mut meta, &mut next_id);
            battle.tick();
            if let Some((px, py)) = unit_pos(&battle, plane) {
                if in_drop_range((px, py), target, rules.general.paradrop.radius_leptons) {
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
            "{n}-squad flight must complete the return trip"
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
            elapsed < 600,
            "{n}-squad open-map recovery elapsed {elapsed} ticks"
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
    fn drops_eight_infantry_and_docks_after_return() {
        assert_squad_drop_docks_early(8);
    }

    #[test]
    fn drops_nine_infantry_and_docks_after_return() {
        assert_squad_drop_docks_early(9);
    }
}
