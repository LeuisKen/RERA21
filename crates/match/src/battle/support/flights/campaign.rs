//! Mission reinforcements use one transport per task force. The manifest
//! and pending assignment outlive the aircraft when it leaves or is lost.
use super::{CargoGroup, DropRun, Edge, Flights, pass_profile, plane_techno};
use crate::battle::live::LiveBattle;
use crate::battle::support::Support;
use crate::mission::{AirInsertion, Arrival, Mission};
use rera21_sim::battle::{Battle, KIND_INFANTRY, KIND_TANK, MOBILITY_AMPHIBIOUS, MOBILITY_LAND};
use std::collections::HashSet;

pub(super) struct DropTeam {
    lift: AirInsertion,
    group: u32,
    owner: String,
    side: u8,
    released: Vec<u32>,
    bound: usize,
    finished: Vec<u32>,
    falling: u32,
    pub(super) closed: bool,
}

impl DropTeam {
    pub(super) fn released(&mut self, battle: &mut Battle, id: u32, cargo: &mut CargoGroup) {
        if let Some(percent) = self.lift.veteran_percent {
            battle.place_veterancy(id, percent);
        }
        self.released.push(id);
        self.falling += 1;
        if cargo.count == 0 {
            if let Some((type_id, count)) = self.lift.remaining.pop() {
                cargo.infantry = type_id;
                cargo.count = u32::from(count);
            } else {
                self.closed = true;
            }
        }
    }

    pub(super) fn finish_descent(&mut self, id: u32) {
        self.falling -= 1;
        self.finished.push(id);
    }
}

impl Flights {
    /// Sides may contain several houses, and the arriving house may not yet
    /// have a unit. Explicit house names outrank country aliases.
    pub(super) fn index_house_edges(&mut self, sections: &crate::mission::Sections) {
        let Some((_, houses)) = sections
            .iter()
            .find(|(s, _)| s.eq_ignore_ascii_case("Houses"))
        else {
            return;
        };
        let entry = crate::battle::section_entry;
        for (_, name) in houses {
            let house = name.trim();
            let Some(edge) = entry(sections, house, "Edge").and_then(Edge::parse) else {
                continue;
            };
            self.house_edges.insert(house.to_ascii_uppercase(), edge);
            if let Some(alias) = entry(sections, house, "Country") {
                self.house_edges
                    .entry(alias.trim().to_ascii_uppercase())
                    .or_insert(edge);
            }
        }
    }
}

impl Support {
    pub(in crate::battle) fn launch_air_team(
        &mut self,
        mut lift: AirInsertion,
        arrival: Arrival,
        live: &mut LiveBattle<'_>,
        mission: &mut Mission,
    ) -> Option<u32> {
        let rules = live.rules;
        let target = (arrival.x, arrival.y);
        let inside = |(x, y)| {
            (0..live.battle.map_width()).contains(&x) && (0..live.battle.map_height()).contains(&y)
        };
        // A map author can place the entrance in the border outside LocalSize.
        if !inside(target) || lift.origin.is_some_and(|p| !inside(p)) {
            return None;
        }
        let aircraft = plane_techno(rules)?;
        let profile = pass_profile(rules, rules.get(aircraft)?);
        if profile.speed == 0 {
            return None;
        }
        let mut total = 0u32;
        for (name, count) in std::iter::once((&arrival.type_id, arrival.count))
            .chain(lift.remaining.iter().map(|(k, n)| (k, *n)))
        {
            let unit = rules.get(name)?;
            if !matches!(unit.kind, KIND_INFANTRY | KIND_TANK)
                || !matches!(unit.mobility, MOBILITY_LAND | MOBILITY_AMPHIBIOUS)
                || count == 0
            {
                return None;
            }
            total = total.checked_add(u32::from(count))?;
        }
        let house_edge = self
            .flights
            .house_edges
            .get(&arrival.owner.to_ascii_uppercase())
            .copied();
        let run = DropRun {
            side: arrival.side,
            host: None,
            origin: lift.origin,
            house_edge,
            target,
            aircraft,
            profile,
            total,
            cargo: CargoGroup {
                infantry: arrival.type_id,
                count: u32::from(arrival.count),
            },
        };
        let plane = self.flights.start_run(live, run)?;
        mission.bind_battle_owner(live.battle, plane, &arrival.owner);
        // Remove the next declared type from the back without shifting the rest.
        lift.remaining.reverse();
        self.flights.teams.insert(
            plane,
            DropTeam {
                group: mission.start_air_team(&lift, arrival.side),
                lift,
                owner: arrival.owner,
                side: arrival.side,
                released: Vec::new(),
                bound: 0,
                finished: Vec::new(),
                falling: 0,
                closed: false,
            },
        );
        Some(plane)
    }

    /// Called after new-unit profiles are bound, before campaign observation.
    pub(in crate::battle) fn bind_air_teams(
        &mut self,
        battle: &mut Battle,
        mission: &mut Mission,
        registered: &mut HashSet<u32>,
    ) {
        for (id, slot) in self.flights.pending_owners.drain(..) {
            mission.register_house_slot(id, slot);
            registered.insert(id);
        }
        self.flights.teams.retain(|_, team| {
            // A passenger can rally on earlier releases but never on cargo
            // still aboard, even if several releases share a simulation step.
            for n in team.bound..team.released.len() {
                let id = team.released[n];
                mission.bind_battle_owner(battle, id, &team.owner);
                battle.assign_drop_mission(id, team.group != 0);
                mission.bind_air_member(&team.lift, team.group, &team.released[..=n], battle);
                mission.claim_air_member(id);
                registered.insert(id);
            }
            team.bound = team.released.len();
            // Process each touchdown or casualty exactly once, in activation
            // order. A blocked outlet must not hold up survivors already down.
            for id in team.finished.drain(..) {
                if mission.take_air_member(id)
                    && crate::battle::unit_by_sorted_id(battle.units(), id)
                        .is_some_and(|u| u.hp > 0 && u.side == team.side)
                    && !battle.is_controlled(id)
                    && !mission.known_owner_differs(id, &team.owner)
                {
                    mission.land_air_member(&team.lift, team.group, id, battle);
                }
            }
            if !team.closed || team.falling != 0 {
                return true;
            }
            mission.finish_air_team(team.group);
            false
        });
    }
}

#[cfg(test)]
mod tests;
