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
    finished: Vec<u32>,
    falling: u32,
    pub(super) closed: bool,
}

impl DropTeam {
    pub(super) fn released(&mut self, id: u32, cargo: &mut CargoGroup) {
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
        self.flights.teams.retain(|_, team| {
            for id in team.released.drain(..) {
                mission.bind_battle_owner(battle, id, &team.owner);
                mission.claim_air_member(id);
                registered.insert(id);
                if team.lift.veteran_percent != 0 {
                    battle.seed_veterancy(id, team.lift.veteran_percent);
                }
            }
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
mod tests {
    use super::*;
    use crate::battle::live::MissionHouses;
    use crate::battle::spawn_arrivals;
    use crate::mission::Sections;
    use crate::rules::Rules;
    use std::collections::HashMap;

    fn sections() -> Sections {
        [
            ("Basic", vec![("Player", "Blue")]),
            ("Houses", vec![("0", "Blue"), ("1", "Red")]),
            ("Blue", vec![("Country", "Blue")]),
            ("Red", vec![("Country", "Red")]),
            ("TeamTypes", vec![("0", "Team")]),
            (
                "Team",
                vec![
                    ("House", "Red"),
                    ("TaskForce", "Force"),
                    ("Waypoint", "B"),
                    ("Droppod", "yes"),
                    ("UseTransportOrigin", "yes"),
                    ("TransportWaypoint", "C"),
                ],
            ),
            ("TaskForces", vec![("0", "Force")]),
            ("Force", vec![("0", "2,Scout"), ("1", "1,Truck")]),
            (
                "Waypoints",
                vec![("1", "10018"), ("2", "18018"), ("3", "11018")],
            ),
            ("Tags", vec![("t", "0,Send,trigger")]),
            ("Triggers", vec![("trigger", "Red,<none>,Send,0,1,1,1,0")]),
            ("Events", vec![("trigger", "1,8,0,0")]),
            ("Actions", vec![("trigger", "1,80,1,Team,0,0,0,0,D")]),
            (
                "General",
                vec![("ParadropPlane", "Carrier"), ("ParadropRadius", "1024")],
            ),
            ("InfantryTypes", vec![("0", "Scout")]),
            ("VehicleTypes", vec![("0", "Truck")]),
            ("AircraftTypes", vec![("0", "Carrier")]),
            ("Scout", vec![("Strength", "90"), ("Speed", "4")]),
            ("Truck", vec![("Strength", "100"), ("Speed", "6")]),
            (
                "Carrier",
                vec![("Strength", "200"), ("Speed", "12"), ("ROT", "2")],
            ),
        ]
        .into_iter()
        .map(|(k, rows)| {
            (
                k.to_owned(),
                rows.into_iter()
                    .map(|(a, b)| (a.to_owned(), b.to_owned()))
                    .collect(),
            )
        })
        .collect()
    }

    #[test]
    fn team_airlift_edge_uses_actual_house_even_without_starting_units() {
        let mut map = sections();
        map.insert(
            "Blue".into(),
            vec![
                ("Country".into(), "Red".into()),
                ("Edge".into(), "West".into()),
            ],
        );
        map.insert(
            "Red".into(),
            vec![
                ("Country".into(), "Delta".into()),
                ("Edge".into(), "South".into()),
            ],
        );
        let team = map.get_mut("Team").unwrap();
        for (key, value) in team {
            if key == "House" {
                *value = "Delta".into();
            }
            if key == "UseTransportOrigin" {
                *value = "no".into();
            }
        }
        let mut support = Support::default();
        support.flights.index_house_edges(&map);
        assert_eq!(support.flights.house_edges["RED"], Edge::South);
        assert_eq!(support.flights.house_edges["DELTA"], Edge::South);
        assert_eq!(support.flights.house_edges["BLUE"], Edge::West);
        let mut mission = Mission::new(&map);
        let mut battle = Battle::new(40, 40, vec![], vec![false; 1600]);
        battle.set_campaign(true);
        let orders = mission.advance(0);
        let mut next_id = 1;
        spawn_arrivals(
            &mut LiveBattle::new(
                &mut battle,
                &Rules::new(&map),
                &mut HashMap::new(),
                &mut next_id,
            ),
            Some(MissionHouses {
                mission: &mut mission,
                registered: &mut HashSet::new(),
            }),
            &mut support,
            orders,
        );
        assert_eq!(battle.units().len(), 1);
        assert_eq!(battle.units()[0].y, battle.map_height() - 1);
        assert_eq!(support.flights.active[0].target, (18, 11));
    }

    #[test]
    fn team_airlift_mixed_manifest_and_carrier_loss() {
        for interrupt in [false, true] {
            let map = sections();
            let rules = Rules::new(&map);
            let mut mission = Mission::new(&map);
            let mut battle = Battle::new(40, 40, vec![], vec![false; 1600]);
            battle.set_campaign(true);
            let mut registered = HashSet::new();
            let mut support = Support::default();
            let mut meta = HashMap::new();
            let mut next_id = 1;
            let orders = mission.advance(0);
            spawn_arrivals(
                &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
                Some(MissionHouses {
                    mission: &mut mission,
                    registered: &mut registered,
                }),
                &mut support,
                orders,
            );
            assert_eq!(battle.units().len(), 1);
            assert_eq!(support.flights.active.len(), 1);
            assert_eq!(support.flights.active[0].target, (18, 11));
            let carrier = battle.units()[0];
            assert_eq!((carrier.x, carrier.y), (18, 18));
            assert_eq!(battle.mission_house(carrier.id), mission.house_slot("Red"));
            let mut released = Vec::new();
            for _ in 0..1600 {
                battle.tick();
                support.visit_transports(&mut LiveBattle::new(
                    &mut battle,
                    &rules,
                    &mut meta,
                    &mut next_id,
                ));
                support.bind_air_teams(&mut battle, &mut mission, &mut registered);
                for (drop, _) in support.released_at(battle.tick_count()) {
                    assert_eq!(drop.source.0, carrier.id);
                    assert!(registered.contains(&drop.id));
                    assert_eq!(battle.mission_house(drop.id), mission.house_slot("Red"));
                    assert!(battle.air_height(drop.id) > 0);
                    released.push(drop.id);
                    if interrupt {
                        battle.scenario_destroy(&[carrier.id]);
                    }
                }
                if support.flights.teams.is_empty() {
                    break;
                }
            }
            assert!(support.flights.teams.is_empty());
            assert!(support.flights.descents.is_empty());
            assert_eq!(released.len(), if interrupt { 1 } else { 3 });
            for (i, id) in released.into_iter().enumerate() {
                let ui = battle.units().binary_search_by_key(&id, |u| u.id).unwrap();
                let passenger = battle.units()[ui];
                assert_eq!(
                    passenger.kind,
                    if i < 2 { KIND_INFANTRY } else { KIND_TANK }
                );
                assert_eq!(passenger.side, carrier.side);
                assert!(!battle.parachuting_at(ui));
                assert_eq!(battle.air_height(id), 0);
            }
        }
    }

    #[test]
    fn team_airlift_bad_cargo_and_missing_plane_do_not_instant_spawn() {
        for missing in ["AircraftTypes", "VehicleTypes"] {
            let mut map = sections();
            map.remove(missing);
            let mut mission = Mission::new(&map);
            let mut battle = Battle::new(40, 40, vec![], vec![false; 1600]);
            battle.set_campaign(true);
            let mut support = Support::default();
            let mut next_id = 1;
            let orders = mission.advance(0);
            assert_eq!(orders.len(), 1);
            spawn_arrivals(
                &mut LiveBattle::new(
                    &mut battle,
                    &Rules::new(&map),
                    &mut HashMap::new(),
                    &mut next_id,
                ),
                Some(MissionHouses {
                    mission: &mut mission,
                    registered: &mut HashSet::new(),
                }),
                &mut support,
                orders,
            );
            assert!(battle.units().is_empty() && support.flights.active.is_empty());
            assert_eq!(next_id, 1);
        }
    }
}
