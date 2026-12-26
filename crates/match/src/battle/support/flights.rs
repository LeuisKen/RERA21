//! A paradrop flies from an edge, releases from alternating doors and departs.
//! Released troops own their descent independently of the transport.

mod campaign;

use std::collections::{BTreeMap, HashMap, VecDeque};

use super::super::live::LiveBattle;
use super::super::{UnitMeta, advance_next_id, configure_techno};
use crate::rules::{ParadropEntry as CargoGroup, Rules};
use rera21_sim::battle::{AirliftStage, Battle, FixedWingProfile, MOBILITY_FLY, Unit};
use serde::Serialize;

const APPROACH_INTERVAL: u32 = 3;
const DROP_INTERVAL: u32 = 5;
const KIND_INFANTRY: u8 = 0;

#[derive(Debug, PartialEq, Eq, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DescentView {
    /// Same roster identity during the descent and after touchdown.
    pub id: u32,
    pub type_id: String,
    pub side: u8,
    /// Local visual data only. The active simulation does not depend on
    /// the viewer's palette, selection, rank visibility or model angles.
    #[serde(skip)]
    pub kind: u8,
    #[serde(skip)]
    pub house: Option<u32>,
    #[serde(skip)]
    pub local_rank: Option<u8>,
    #[serde(skip)]
    pub chassis_yaw32: Option<u16>,
    #[serde(skip)]
    pub turret_yaw32: Option<u16>,
    pub x: i32,
    pub y: i32,
    pub from_x: i32,
    pub from_y: i32,
    pub start: u32,
    pub end: u32,
    pub spot: u8,
    pub height: u32,
    pub fall_speed: u32,
    /// Only the passenger clock pauses. Its canopy is a separate animation.
    #[serde(skip_serializing_if = "Option::is_none")]
    held_at: Option<u32>,
    #[serde(skip)]
    activation: u64,
    /// Transport centre on the release visit, before steering and door offset.
    #[serde(skip)]
    pub(in crate::battle) source: (u32, [i32; 3]),
}

fn distance_fallen(age: u32, speed: u32) -> u64 {
    let ramp = u64::from(age.min(speed));
    ramp * (ramp + 1) / 2 + u64::from(age.saturating_sub(speed)) * u64::from(speed)
}

impl DescentView {
    /// The descent pass owns local vehicle sprites and rank insignia.
    pub fn local_passenger(&self) -> bool {
        self.side == rera21_sim::battle::SIDE_PLAYER
    }

    pub(in crate::battle) fn bind_visuals(&mut self, battle: &Battle) {
        self.house = battle.mission_house(self.id);
        if self.local_passenger() {
            self.local_rank = battle
                .insignia_for(self.side, self.id)
                .map(|(level, _)| level as u8);
            if self.kind != KIND_INFANTRY {
                self.chassis_yaw32 = battle.render_body_yaw32(self.id);
                self.turret_yaw32 = battle.turret_yaw32(self.id);
            }
        }
    }

    pub fn altitude(&self, tick: u32) -> u32 {
        u64::from(self.height).saturating_sub(distance_fallen(
            tick.saturating_sub(self.start)
                .saturating_sub(u32::from(self.held_at.is_some_and(|when| tick >= when))),
            self.fall_speed,
        )) as u32
    }

    fn landing_delay(height: u32, speed: u32) -> u32 {
        let (mut low, mut high) = (0, height);
        while low < high {
            let mid = low + (high - low) / 2;
            if distance_fallen(mid, speed) < u64::from(height) {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    }
}

#[derive(Default)]
pub(super) struct Flights {
    active: Vec<Flight>,
    descents: Vec<DescentView>,
    map: Option<Airspace>,
    edges: HashMap<u8, Edge>,
    teams: BTreeMap<u32, campaign::DropTeam>,
    house_edges: HashMap<String, Edge>,
}

use crate::mission::Edge;

#[derive(Clone, Copy)]
struct Airspace {
    width: i32,
    left: i32,
    top: i32,
    span: i32,
    rows: i32,
}

impl Airspace {
    fn from_scenario(map: &crate::mission::Sections) -> Option<Self> {
        let rect = |key| {
            let mut n = super::super::section_entry(map, "Map", key)?
                .split(',')
                .map(|v| v.trim().parse::<i32>().ok());
            Some([n.next()??, n.next()??, n.next()??, n.next()??])
        };
        let [_, _, width, height] = rect("Size")?;
        let [left, top, span, rows] = rect("LocalSize")?;
        if width <= 0
            || height <= 0
            || width > 32_768
            || height > 32_768
            || left < 0
            || top < 0
            || span <= 0
            || rows <= 0
            || span > width
            || rows > height
            || left > width - span
            || top > height - rows
        {
            return None;
        }
        Some(Self {
            width,
            left,
            top: 2 * top - 4,
            span,
            rows: 2 * rows,
        })
    }

    fn opened(view: crate::battle::MapView) -> Self {
        Self {
            width: view.map.0,
            left: view.x,
            top: 2 * view.y - 4,
            span: view.w,
            rows: 2 * view.h,
        }
    }

    fn edge_cell(self, b: &mut Battle, edge: Edge) -> (i32, i32) {
        let horizontal = matches!(edge, Edge::North | Edge::South);
        let index =
            b.airlift_entry_index(if horizontal { self.span } else { self.rows } as u32) as i32;
        let (col, row) = match edge {
            Edge::North => (index, -1),
            Edge::East => (self.span, index),
            Edge::South => (index, self.rows + 1),
            Edge::West => (-1, index),
        };
        let (u, v) = (self.left + col, self.top + row);
        (
            u + v.div_euclid(2) + 1,
            self.width - u + (v + 1).div_euclid(2),
        )
    }
}

#[cfg(test)]
impl From<&str> for CargoGroup {
    fn from(type_id: &str) -> Self {
        Self {
            infantry: type_id.to_owned(),
            count: 1,
        }
    }
}

struct Flight {
    plane: u32,
    side: u8,
    edge: Edge,
    target: (i32, i32),
    cargo: CargoGroup,
    reports: rera21_sim::time::BoardingReports,
    visit: u32,
    right: bool,
}

/// One transport aircraft with a load for one drop zone.
struct DropRun<'a> {
    side: u8,
    /// Building that granted the drop. It has to stand until the aircraft starts.
    host: Option<u32>,
    /// Entry cell that a mission names. Without one, the aircraft enters at an edge.
    origin: Option<(i32, i32)>,
    /// Edge of the house, when it differs from the edge of its side.
    house_edge: Option<Edge>,
    target: (i32, i32),
    aircraft: &'a str,
    profile: FixedWingProfile,
    /// Passengers on board, including those that follow `cargo`.
    total: u32,
    /// The first group that leaves the aircraft.
    cargo: CargoGroup,
}

impl Flights {
    pub(super) fn configure(&mut self, req: &super::super::StartRequest) {
        let Some(map) = req.scenario.as_ref() else {
            return;
        };
        self.map = Airspace::from_scenario(map);
        if req.campaign {
            self.index_house_edges(map);
        }
        for u in &req.units {
            if self.edges.contains_key(&u.side) {
                continue;
            }
            let Some(owner) = req.owners.get(&u.id.to_string()) else {
                continue;
            };
            let Some(value) = super::super::section_entry(map, owner, "Edge") else {
                continue;
            };
            let Some(edge) = Edge::parse(value) else {
                continue;
            };
            self.edges.entry(u.side).or_insert(edge);
        }
    }

    /// Later arrivals enter at the border of the area that is open now.
    pub(super) fn reopen(&mut self, view: crate::battle::MapView) {
        if self.map.is_some() && view.w > 0 && view.h > 0 {
            self.map = Some(Airspace::opened(view));
        }
    }

    pub(super) fn edge(&self, b: &mut Battle, side: u8) -> (i32, i32) {
        self.entry_cell(b, self.edges.get(&side).copied().unwrap_or_default())
    }

    fn entry_cell(&self, b: &mut Battle, e: Edge) -> (i32, i32) {
        if let Some(map) = self.map {
            let (x, y) = map.edge_cell(b, e);
            if x >= 0 && y >= 0 && x < b.map_width() && y < b.map_height() {
                return (x, y);
            }
        }
        // Standalone battles without a projected map use the rectangular grid.
        let (w, h) = (b.map_width(), b.map_height());
        let span = if matches!(e, Edge::North | Edge::South) {
            w
        } else {
            h
        };
        let i = b.airlift_entry_index(span as u32) as i32;
        match e {
            Edge::North => (i, 0),
            Edge::East => (w - 1, i),
            Edge::South => (i, h - 1),
            Edge::West => (0, i),
        }
    }

    #[cfg(test)]
    fn launch(
        &mut self,
        host: u32,
        target: (i32, i32),
        infantry: &[CargoGroup],
        live: &mut LiveBattle<'_>,
    ) -> bool {
        let Some(side) = unit_side(live.battle, host) else {
            return false;
        };
        self.launch_for(side, Some(host), target, infantry, live)
    }

    pub(super) fn launch_for(
        &mut self,
        side: u8,
        host: Option<u32>,
        target: (i32, i32),
        infantry: &[CargoGroup],
        live: &mut LiveBattle<'_>,
    ) -> bool {
        let rules = live.rules;
        if !(0..live.battle.map_width()).contains(&target.0)
            || !(0..live.battle.map_height()).contains(&target.1)
            || !live.battle.cell_playable(target.0, target.1)
            || host.is_some_and(|h| !host_usable(live.battle, h))
            || !has_nearby_drop_cell(live.battle, target)
        {
            return false;
        }
        let Some(aircraft) = plane_techno(rules) else {
            return false;
        };
        let Some(techno) = rules.get(aircraft) else {
            return false;
        };
        let profile = pass_profile(rules, techno);
        if profile.speed == 0 {
            return false;
        }
        let first = self.active.len();
        for cargo in filter_cargo(rules, infantry) {
            let run = DropRun {
                side,
                host,
                origin: None,
                house_edge: None,
                target,
                aircraft,
                profile,
                total: cargo.count,
                cargo,
            };
            let _ = self.start_run(live, run);
        }
        self.active.len() != first
    }

    fn start_run(&mut self, live: &mut LiveBattle<'_>, run: DropRun<'_>) -> Option<u32> {
        let report = live.battle.allocate_unit_report();
        let edge = run
            .house_edge
            .or_else(|| self.edges.get(&run.side).copied())
            .unwrap_or_default();
        let at = run
            .origin
            .unwrap_or_else(|| self.entry_cell(live.battle, edge));
        let plane = spawn_plane(live, run.aircraft, run.side, at, report)?;
        if !live
            .battle
            .start_airlift(plane, run.host, run.target, run.profile)
        {
            abort_plane(live.battle, live.meta, plane);
            return None;
        }
        self.active.push(Flight {
            plane,
            side: run.side,
            edge,
            target: run.target,
            reports: live.battle.board_airlift(run.total),
            cargo: run.cargo,
            visit: live.battle.tick_count().saturating_add(1),
            right: false,
        });
        Some(plane)
    }

    /// Releases append in visit order. The normal path sees an empty tail.
    pub(super) fn released_at(&self, tick: u32) -> impl Iterator<Item = (&DescentView, u64)> {
        self.descents
            .iter()
            .rev()
            .take_while(move |d| d.start == tick)
            .map(|d| (d, d.activation))
    }

    pub(super) fn descents(
        &self,
        visible: impl Fn(&DescentView) -> bool,
    ) -> Option<Box<[DescentView]>> {
        if self.descents.is_empty() {
            return None;
        }
        let rows: Vec<_> = self
            .descents
            .iter()
            .filter(|d| visible(d))
            .cloned()
            .collect();
        (!rows.is_empty()).then(|| rows.into_boxed_slice())
    }

    pub(super) fn tick(&mut self, live: &mut LiveBattle<'_>) {
        let rules = live.rules;
        if self.active.is_empty() && self.descents.is_empty() {
            return;
        }
        let tick = live.battle.tick_count();
        let mut index = 0;
        while index < self.active.len() {
            let f = &self.active[index];
            let id = f.plane;
            if !unit_alive(live.battle, id)
                || live.battle.is_controlled(id)
                || live.battle.is_crashing(id)
                || live.battle.airlift_position(id, None).is_none()
            {
                // Releases append in activation order and retention is stable.
                // Only a proven adjacent visit can be displaced. A later
                // release from this same flight is not necessarily next.
                if let Some(next) = live.battle.displaced_airlift_visit(id)
                    && let Ok(i) = self.descents.binary_search_by_key(&next, |d| d.activation)
                {
                    let d = &mut self.descents[i];
                    if tick <= d.end && d.held_at.is_none() {
                        d.held_at = Some(tick);
                        d.end = d.end.saturating_add(1);
                    }
                }
                if !live.battle.is_crashing(id) {
                    live.battle.dock_sorties(&[id]);
                    live.meta.remove(&id);
                }
                if let Some(team) = self.teams.get_mut(&id) {
                    team.closed = true;
                }
                self.active.remove(index);
                continue;
            }
            let stage = live.battle.airlift_stage(id);
            if stage != Some(AirliftStage::Departing) && tick >= f.visit {
                if stage == Some(AirliftStage::Handoff) {
                    let exit = self.entry_cell(live.battle, f.edge);
                    live.battle.leave_airlift(id, exit);
                } else if f.cargo.count == 0 {
                    live.battle.finish_airlift_pass(id);
                    self.active[index].visit = tick.saturating_add(1);
                } else {
                    let f = &mut self.active[index];
                    let centre @ [x, y, _] = live.battle.airlift_position(id, None).unwrap();
                    let near =
                        in_drop_range((x, y), f.target, rules.general.paradrop.radius_leptons);
                    let delay = if stage == Some(AirliftStage::Releasing) && near {
                        if let Some(drop) = release(live, f, tick, centre) {
                            f.cargo.count -= 1;
                            if let Some(team) = self.teams.get_mut(&id) {
                                team.released(drop.id, &mut f.cargo);
                            }
                            self.descents.push(drop);
                            f.right = !f.right;
                        }
                        DROP_INTERVAL
                    } else if near {
                        live.battle.set_airlift_release(id, true);
                        1
                    } else {
                        live.battle.set_airlift_release(id, false);
                        APPROACH_INTERVAL
                    };
                    f.visit = tick.saturating_add(delay);
                }
            }
            index += 1;
        }
        // Iterate the active drops, never the whole roster. A killed
        // passenger disappears on this visit, even before its landing time.
        self.descents.retain(|d| {
            let falling = live.battle.advance_paratrooper(d.id, d.altitude(tick));
            if !falling && let Some(team) = self.teams.get_mut(&d.source.0) {
                team.finish_descent(d.id);
            }
            falling
        });
    }
}

/// Mission distance is horizontal. Coordinates are already in leptons and
/// relative to cell centres, so neither axis is snapped before comparison.
fn in_drop_range(plane: (i32, i32), target: (i32, i32), radius: u32) -> bool {
    let dx = u64::from(plane.0.abs_diff(target.0.saturating_mul(256)));
    let dy = u64::from(plane.1.abs_diff(target.1.saturating_mul(256)));
    let radius = u64::from(radius);
    dx <= radius && dy <= radius && dx * dx <= radius * radius - dy * dy
}

fn release(
    live: &mut LiveBattle<'_>,
    f: &mut Flight,
    tick: u32,
    centre: [i32; 3],
) -> Option<DescentView> {
    let rules = live.rules;
    let [wx, wy, height] = live.battle.airlift_position(f.plane, Some(f.right))?;
    let p = ((wx + 128).div_euclid(256), (wy + 128).div_euclid(256));
    // The door fixes the cell. A blocked outlet keeps this passenger aboard
    // until the next release visit, when the aircraft has moved on.
    let (x, y) = p;
    let techno = rules.get(&f.cargo.infantry)?;
    if !live.battle.cell_playable(x, y)
        || !live.battle.spawn_cell_open(x, y, techno.mobility)
        || !ensure_next_id(live.battle, live.meta, live.next_id)
    {
        return None;
    }
    let spot = if techno.kind == KIND_INFANTRY {
        live.battle
            .airlift_spot(x, y, (wx - x * 256, wy - y * 256))?
    } else {
        0
    };
    let height = height.max(0) as u32;
    let id = *live.next_id;
    let hp = techno.strength.max(1);
    let unit = Unit {
        id,
        side: f.side,
        x,
        y,
        hp,
        kind: techno.kind,
    };
    let activation = live.battle.release_paratrooper(
        unit,
        techno.mobility,
        spot,
        height,
        rules.considered_aircraft(techno.index),
        &mut f.reports,
    )?;
    *live.next_id += 1;
    live.meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(live.battle, id, techno);
    let fall_speed = rules.general.paradrop.fall_speed;
    let end = tick.saturating_add(DescentView::landing_delay(height, fall_speed));
    Some(DescentView {
        source: (f.plane, centre),
        id,
        activation,
        held_at: None,
        type_id: f.cargo.infantry.clone(),
        kind: techno.kind,
        house: None,
        local_rank: None,
        chassis_yaw32: None,
        turret_yaw32: None,
        side: f.side,
        x,
        y,
        from_x: p.0,
        from_y: p.1,
        height,
        fall_speed,
        spot,
        start: tick,
        end,
    })
}

fn has_nearby_drop_cell(battle: &Battle, target: (i32, i32)) -> bool {
    find_drop_candidate(battle, target).is_some()
}

/// Chebyshev rings, then row-major order within each ring. A flying plane
/// has its own occupancy layer and need not reserve a ground escape path.
fn find_drop_candidate(battle: &Battle, target: (i32, i32)) -> Option<(i32, i32)> {
    let (tx, ty) = target;
    for r in 0..=battle.map_width().max(battle.map_height()) {
        for dy in -r..=r {
            for dx in (-r..=r).step_by(if dy.abs() == r {
                1
            } else {
                (2 * r).max(1) as usize
            }) {
                let x = tx.saturating_add(dx);
                let y = ty.saturating_add(dy);
                if battle.can_place(x, y, 1, 1) {
                    return Some((x, y));
                }
            }
        }
    }
    None
}

/// Engine requires ids strictly above the live field max; bump stale counters first.
fn ensure_next_id(battle: &Battle, meta: &HashMap<u32, UnitMeta>, next_id: &mut u32) -> bool {
    // Detached cargo may have a higher id than the sorted live table.
    // The metadata table is sparse and may retain casualty records.
    let mut max_id = battle.units().last().map_or(0, |u| u.id);
    for (_, u) in battle.passengers() {
        max_id = max_id.max(u.id);
    }
    if *next_id <= max_id || meta.contains_key(next_id) {
        max_id = max_id.max(meta.keys().copied().max().unwrap_or(0));
    }
    if *next_id <= max_id {
        if max_id == u32::MAX {
            return false;
        }
        *next_id = max_id.saturating_add(1);
    }
    advance_next_id(battle, meta, next_id)
}

/// Unarmed aircraft start at cruise altitude and receive a mission waypoint.
pub(super) fn pass_profile(rules: &Rules, techno: &crate::rules::Techno) -> FixedWingProfile {
    let level = rules.flight_level_of(techno);
    FixedWingProfile {
        attitude: rules
            .abilities(techno.index)
            .map_or(Default::default(), |p| p.flight_attitude),
        speed: techno.speed,
        turn_step32: rules
            .abilities(techno.index)
            .map_or(0, |p| p.aircraft_turn_step32),
        flight_level: if level == 0 { 500 } else { level },
        initial_ammo: 0,
        ammo: 0,
        reload_ticks: 0,
        attack_rate_ticks: 0,
        slowdown_distance: 0,
    }
}

pub(super) fn spawn_plane(
    live: &mut LiveBattle<'_>,
    aircraft: &str,
    side: u8,
    at: (i32, i32),
    report: u16,
) -> Option<u32> {
    let rules = live.rules;
    let techno = rules.get(aircraft)?;
    if techno.mobility != MOBILITY_FLY {
        return None;
    }
    if !ensure_next_id(live.battle, live.meta, live.next_id) {
        return None;
    }
    let id = *live.next_id;
    let hp = techno.strength.max(1);
    let unit = Unit {
        id,
        side,
        x: at.0,
        y: at.1,
        hp,
        kind: techno.kind.min(2),
    };
    if !live.battle.place_airlift(unit, report) {
        return None;
    }
    live.meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(live.battle, id, techno);
    *live.next_id = live.next_id.saturating_add(1);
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
    infantry
        .iter()
        .filter_map(|group| {
            let techno = rules.get(&group.infantry)?;
            (group.count != 0 && techno.kind == KIND_INFANTRY).then(|| CargoGroup {
                infantry: techno.id.clone(),
                count: group.count,
            })
        })
        .collect()
}

pub(super) fn abort_plane(battle: &mut Battle, meta: &mut HashMap<u32, UnitMeta>, plane: u32) {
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

pub(super) fn unit_alive(battle: &Battle, id: u32) -> bool {
    matches!(
        super::super::unit_by_sorted_id(battle.units(), id),
        Some(u) if u.hp > 0
    )
}

#[cfg(test)]
fn unit_pos(battle: &Battle, id: u32) -> Option<(i32, i32)> {
    super::super::unit_by_sorted_id(battle.units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| (u.x, u.y))
}

#[cfg(test)]
fn unit_side(battle: &Battle, id: u32) -> Option<u8> {
    super::super::unit_by_sorted_id(battle.units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| u.side)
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
            &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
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
            &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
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
            &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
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
            &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
        ));
        assert_eq!(flights.active.len(), 1);
    }

    #[test]
    fn blocked_outlet_keeps_the_passenger_and_retries_the_same_door() {
        let rules = paradrop_rules();
        let (mut b, mut meta, mut next) = battle_host();
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (8, 8),
            &[team(2)],
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        let plane = flights.active[0].plane;
        let outlet = |b: &Battle| {
            let [x, y, _] = b.airlift_position(plane, Some(false)).unwrap();
            ((x + 128).div_euclid(256), (y + 128).div_euclid(256))
        };
        for _ in 0..300 {
            b.tick();
            flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
            if b.airlift_stage(plane) == Some(AirliftStage::Releasing) {
                break;
            }
        }
        assert_eq!(b.airlift_stage(plane), Some(AirliftStage::Releasing));
        b.tick();
        let (x, y) = outlet(&b);
        let blocked_tick = b.tick_count();
        let obstacle = Unit {
            id: next,
            side: 0,
            kind: 2,
            x,
            y,
            hp: 800,
        };
        assert!(b.reinforce_exact(obstacle, 0));
        assert!(b.reserve_structure(next, 1, 1));
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        assert!(flights.descents.is_empty());
        assert_eq!(flights.active[0].cargo.count, 2);
        assert!(!flights.active[0].right);
        assert_eq!(flights.active[0].visit, blocked_tick + DROP_INTERVAL);
        assert!(b.remove_structure(next));
        next += 1;
        for _ in 1..DROP_INTERVAL {
            b.tick();
            flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
            assert!(flights.descents.is_empty());
        }
        b.tick();
        let expected = outlet(&b);
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        assert_eq!(flights.descents.len(), 1);
        let d = &flights.descents[0];
        assert_eq!(d.start, blocked_tick + DROP_INTERVAL);
        assert_eq!(d.source, (plane, b.airlift_position(plane, None).unwrap()));
        assert_ne!(d.source.1, b.airlift_position(plane, Some(false)).unwrap());
        assert_eq!((d.x, d.y), expected);
        assert_eq!((d.x, d.y), (d.from_x, d.from_y));
        assert!(flights.active[0].right);
        assert_eq!(flights.active[0].cargo.count, 1);
    }

    #[test]
    fn filter_cargo_preserves_groups_and_skips_non_infantry() {
        let rules = paradrop_rules();
        let mut ids = vec![CargoGroup::from("E1"); 40];
        ids[0].count = 500_000;
        ids.push("PDPLANE".into());
        let cargo = filter_cargo(&rules, &ids);
        assert_eq!(cargo.len(), 40);
        assert_eq!(cargo[0].count, 500_000);
        assert!(cargo.iter().all(|group| group.infantry == "E1"));
    }

    fn team(remaining: u32) -> CargoGroup {
        CargoGroup {
            infantry: "E1".into(),
            count: remaining,
        }
    }

    #[test]
    fn airborne_look_projects_at_release_without_revealing_the_landing_site() {
        use crate::battle::{BattleSession, ScreenSight, VisionState};
        let mut session = BattleSession::new();
        let mut battle = Battle::new(48, 48, vec![], vec![false; 48 * 48]);
        battle.set_campaign(true);
        session.battle = Some(battle);
        session.rules = Some(paradrop_rules());
        session.vision = Some(VisionState::new(48, 48));
        session.screen_sight = Some(ScreenSight::new(48, 48, false));
        session.support.flights.descents.push(DescentView {
            type_id: "E1".into(),
            kind: KIND_INFANTRY,
            house: None,
            local_rank: None,
            chassis_yaw32: None,
            turret_yaw32: None,
            side: 0,
            x: 24,
            y: 24,
            from_x: 24,
            from_y: 24,
            spot: 4,
            id: 6,
            source: (5, [6144, 6144, 1500]),
            activation: 1,
            held_at: None,
            start: 0,
            end: 501,
            height: 1500,
            fall_speed: 3,
        });
        session.refresh_session_vision();
        session.collect_tick_fx(&mut Vec::new(), &mut Vec::new());
        assert_eq!(
            session.round_batch().chute_cues(),
            &[(5, [6144, 6144, 1500])]
        );
        assert_eq!(session.sight_scratch.len(), 1);
        for plane in [
            session.vision.as_ref().unwrap(),
            &session.screen_sight.as_ref().unwrap().plane,
        ] {
            assert!(plane.is_explored(12, 17));
            assert!(!plane.is_explored(11, 17));
            assert!(!plane.is_explored(24, 24));
        }
        assert_eq!(session.support.released_at(1).count(), 0);
        session.support.flights.descents[0].side = 1;
        session.refresh_session_vision();
        session.chute_cues.clear();
        session.collect_tick_fx(&mut Vec::new(), &mut Vec::new());
        assert!(session.round_batch().chute_cues().is_empty());
        assert!(session.sight_scratch.is_empty());
    }

    fn descent_fixture() -> DescentView {
        DescentView {
            type_id: "E1".into(),
            kind: KIND_INFANTRY,
            house: None,
            local_rank: None,
            chassis_yaw32: None,
            turret_yaw32: None,
            side: 0,
            x: 2,
            y: 2,
            from_x: 2,
            from_y: 2,
            spot: 4,
            id: 6,
            source: (5, [6144, 6144, 1500]),
            activation: 0,
            held_at: None,
            start: 100,
            end: 601,
            height: 1500,
            fall_speed: 3,
        }
    }

    #[test]
    fn descent_visuals_are_local_to_the_visible_copy() {
        for (side, kind) in [(0, KIND_INFANTRY), (0, 1), (1, 1), (1, KIND_INFANTRY)] {
            let d = DescentView {
                side,
                kind,
                ..descent_fixture()
            };
            let unit = Unit {
                id: d.id,
                side,
                x: d.x,
                y: d.y,
                hp: 60,
                kind,
            };
            let mut battle = Battle::new(8, 8, vec![unit], vec![false; 64]);
            battle.set_campaign(true);
            battle.assign_mission_house(d.id, 17);
            assert!(battle.seed_veterancy(d.id, 200));
            let mut copy = d.clone();
            copy.bind_visuals(&battle);
            assert_eq!(copy.house, Some(17));
            assert_eq!(copy.local_passenger(), side == 0);
            assert_eq!(copy.local_rank, (side == 0).then_some(2));
            assert_eq!(d.house, None);
            assert_eq!(d.local_rank, None);
            let json = serde_json::to_value(&copy).unwrap();
            assert_eq!(json, serde_json::to_value(&d).unwrap());
            for field in ["kind", "house", "localRank", "chassisYaw32", "turretYaw32"] {
                assert!(json.get(field).is_none());
            }
        }
    }

    #[test]
    fn descent_is_accelerated_then_speed_limited() {
        let d = descent_fixture();
        assert_eq!(
            [100, 101, 102, 103, 104, 600, 601].map(|t| d.altitude(t)),
            [1500, 1499, 1497, 1494, 1491, 3, 0]
        );
        assert_eq!(DescentView::landing_delay(1500, 3), 501);
        assert_eq!(DescentView::landing_delay(1500, 6), 253);
        let ini = sections(&[("General", &[("ParachuteMaxFallRate", "-6")])]);
        assert_eq!(Rules::new(&ini).general.paradrop.fall_speed, 6);
    }

    #[test]
    fn release_distance_keeps_subcell_precision() {
        assert!(in_drop_range((512, 512), (6, 2), 1024));
        assert!(!in_drop_range((511, 512), (6, 2), 1024));
        assert!(!in_drop_range((512, 511), (6, 2), 1024));
        assert!(in_drop_range((512, 512), (2, 2), 0));
    }

    #[test]
    fn one_transport_per_group_enters_from_edge_and_keeps_the_squad_counted() {
        let rules = paradrop_rules();
        let (mut b, mut meta, mut next) = battle_host();
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (8, 8),
            &[team(8), "E2".into()],
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        assert_eq!(flights.active.len(), 2);
        assert_eq!(flights.active[0].cargo.count, 8);
        assert_eq!(flights.active[1].cargo.infantry, "E2");
        let plane = flights.active[0].plane;
        assert_eq!(b.sortie_home(plane), Some(1));
        assert_eq!(unit_pos(&b, plane).unwrap().1, 0);
        assert_eq!(meta[&plane].type_id.as_deref(), Some("PDPLANE"));
        assert!(b.air_height(plane) > 0);
    }

    #[test]
    fn configured_plane_and_owning_edge_are_used_for_a_gift() {
        let ini = sections(&[
            (
                "General",
                &[
                    ("ParadropPlane", "LIFTER"),
                    ("FlightLevel", "880"),
                    ("ParadropRadius", "768"),
                ],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            ("AircraftTypes", &[("0", "LIFTER")]),
            ("E1", &[("Strength", "100"), ("Speed", "4")]),
            ("LIFTER", &[("Strength", "200"), ("Speed", "12")]),
        ]);
        let rules = Rules::new(&ini);
        let (mut b, mut meta, mut next) = battle_host();
        let mut flights = Flights::default();
        flights.edges.insert(0, Edge::East);
        assert!(flights.launch_for(
            0,
            None,
            (8, 8),
            &[team(6)],
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        let plane = flights.active[0].plane;
        assert_eq!(unit_pos(&b, plane).unwrap().0, 15);
        assert_eq!(b.air_height(plane), 880);
        assert_eq!(meta[&plane].type_id.as_deref(), Some("LIFTER"));
    }

    #[test]
    fn departure_holds_only_the_immediately_displaced_visit() {
        for between in [false, true] {
            let rules = paradrop_rules();
            let (mut b, mut meta, mut next) = battle_host();
            b.start_object_visits(&[]);
            let mut flights = Flights::default();
            assert!(flights.launch(
                1,
                (8, 8),
                &[team(3)],
                &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
            ));
            if between {
                let other = Unit {
                    id: next,
                    side: 0,
                    kind: 1,
                    x: 3,
                    y: 13,
                    hp: 50,
                };
                assert!(b.reinforce_as(other, 0));
                next += 1;
            }
            for _ in 0..500 {
                b.tick();
                flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
                if flights.active.is_empty() {
                    break;
                }
            }
            assert!(flights.active.is_empty());
            assert_eq!(flights.descents.len(), 3);
            let t = b.tick_count();
            for (index, d) in flights.descents.iter().enumerate() {
                let held = !between && index == 0;
                assert_eq!(d.held_at, held.then_some(t));
                let duration = DescentView::landing_delay(d.height, d.fall_speed);
                assert_eq!(d.end - d.start, duration + u32::from(held));
                assert_eq!(
                    d.altitude(t - 1) - d.altitude(t),
                    if held { 0 } else { d.fall_speed }
                );
                assert_eq!(d.altitude(t) - d.altitude(t + 1), d.fall_speed);
                assert!(d.altitude(d.end - 1) > 0);
                assert_eq!(d.altitude(d.end), 0);
            }
        }
    }

    #[test]
    fn rows_are_released_during_flight_then_survive_departure() {
        for count in [6, 8, 9] {
            let rules = paradrop_rules();
            let (mut b, mut meta, mut next) = battle_host();
            let mut flights = Flights::default();
            assert!(flights.launch(
                1,
                (8, 8),
                &[team(count)],
                &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
            ));
            let plane = flights.active[0].plane;
            let mut releases = Vec::new();
            let mut last = (0, 0);
            let mut moved = false;
            for _ in 0..700 {
                b.tick();
                flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
                for drop in flights
                    .descents
                    .iter()
                    .filter(|d| d.start == b.tick_count())
                {
                    let plane_cell = unit_pos(&b, plane).unwrap();
                    moved |= !releases.is_empty() && plane_cell != last;
                    last = plane_cell;
                    releases.push(drop.start);
                    assert!(drop.end > drop.start);
                }
                if flights.active.is_empty() && flights.descents.is_empty() {
                    break;
                }
            }
            assert_eq!(releases.len(), count as usize);
            assert!(releases.windows(2).all(|rows| rows[1] - rows[0] == 5));
            assert!(moved);
            assert!(flights.active.is_empty() && flights.descents.is_empty());
            assert!(unit_pos(&b, plane).is_none());
            assert_eq!(
                b.units().iter().filter(|u| u.kind == KIND_INFANTRY).count(),
                count as usize
            );
        }
    }

    #[test]
    fn paratrooper_killed_during_descent_never_respawns_at_touchdown() {
        let rules = paradrop_rules();
        let (mut b, mut meta, mut next) = battle_host();
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (8, 8),
            &[team(1)],
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        for _ in 0..300 {
            b.tick();
            flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
            if !flights.descents.is_empty() {
                break;
            }
        }
        let first = flights.descents[0].clone();
        assert_eq!(unit_pos(&b, first.id), Some((first.x, first.y)));
        assert_eq!(b.unit_sub_cell(first.id), Some(first.spot));
        assert_eq!(meta[&first.id].type_id.as_deref(), Some("E1"));
        b.scenario_destroy(&[first.id]);
        b.tick();
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        assert!(flights.descents.is_empty());
        while b.tick_count() <= first.end {
            b.tick();
            flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        }
        assert!(!unit_alive(&b, first.id));
        assert!(b.units().iter().all(|u| u.kind != KIND_INFANTRY));
    }

    #[test]
    fn aircraft_loss_cancels_only_unreleased_cargo_and_spares_other_sorties() {
        let rules = paradrop_rules();
        let (mut b, mut meta, mut next) = battle_host();
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (8, 8),
            &[team(8)],
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        let plane = flights.active[0].plane;
        for _ in 0..300 {
            b.tick();
            flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
            if !flights.descents.is_empty() {
                break;
            }
        }
        let first = flights.descents[0].clone();
        assert_eq!(unit_pos(&b, first.id), Some((first.x, first.y)));
        b.scenario_destroy(&[plane]);
        while b.tick_count() <= first.end {
            b.tick();
            flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        }
        assert_eq!(
            b.units().iter().filter(|u| u.kind == KIND_INFANTRY).count(),
            1
        );
        assert_eq!(unit_pos(&b, first.id), Some((first.x, first.y)));
        assert_eq!(b.unit_sub_cell(first.id), Some(first.spot));
        assert!(flights.active.is_empty() && flights.descents.is_empty());
    }
}
