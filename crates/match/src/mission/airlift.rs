//! A reinforcement carries the ordered task force, not a house support squad.
//! The team clock starts at dispatch. Only survivors receive field orders.
use super::{Arrival, Mission, TaskEntry, TeamDef, normalize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirInsertion {
    pub team: String,
    pub origin: Option<(i32, i32)>,
    pub veteran_percent: Option<i32>,
    pub remaining: Vec<(String, u16)>,
    generation: u64,
}

impl Mission {
    pub(super) fn air_insertion(
        &self,
        team_id: &str,
        team: &TeamDef,
        entries: &[TaskEntry],
        (x, y): (i32, i32),
        side: u8,
    ) -> Option<Arrival> {
        let mut rows = entries.iter().filter(|r| r.count != 0);
        let first = rows.next()?;
        let origin = if team.use_transport_origin {
            Some(*self.waypoints.get(&team.transport_waypoint?)?)
        } else {
            None
        };
        Some(Arrival {
            type_id: first.type_id.clone(),
            owner: team.house.clone(),
            side,
            x,
            y,
            count: first.count,
            heading: 0,
            at_waypoint: false,
            ground_team_lines: 0,
            group: 0,
            veteran_percent: team.veteran_percent,
            airlift: Some(Box::new(AirInsertion {
                team: normalize(team_id),
                origin,
                veteran_percent: team.veteran_percent,
                remaining: rows.map(|r| (r.type_id.clone(), r.count)).collect(),
                generation: team.generation,
            })),
        })
    }

    /// DestroyTeam disbands the assignment, including a team still in flight.
    /// A later reinforcement of the same definition is independent.
    pub(super) fn cancel_air_team(&mut self, name: &str) {
        if let Some(team) = self.teams.get_mut(&normalize(name))
            && team.drop_pod
        {
            team.generation = team.generation.wrapping_add(1);
        }
    }

    pub(crate) fn bind_air_member(
        &mut self,
        lift: &AirInsertion,
        group: u32,
        released: &[u32],
        battle: &mut rera21_sim::battle::Battle,
    ) {
        if self.assignment_live(lift) {
            self.scripted
                .bind_air_member(group, &lift.team, released, battle);
        }
    }

    pub(crate) fn claim_air_member(&mut self, id: u32) {
        self.recruits.claim_air_member(id);
    }

    pub(crate) fn take_air_member(&mut self, id: u32) -> bool {
        self.recruits.take_air_member(id) && !self.scripted.busy(id)
    }

    fn assignment_live(&self, lift: &AirInsertion) -> bool {
        self.teams
            .get(&lift.team)
            .is_some_and(|t| t.generation == lift.generation)
    }

    /// Reserve a script only after the aircraft has successfully launched.
    pub(crate) fn start_air_team(&mut self, lift: &AirInsertion, side: u8) -> u32 {
        if !self.assignment_live(lift) {
            return 0;
        }
        let group = self.scripted.start_airlift(&lift.team, side);
        self.world.track_tag_flight(group, true);
        group
    }

    pub(crate) fn land_air_member(
        &mut self,
        lift: &AirInsertion,
        group: u32,
        id: u32,
        battle: &mut rera21_sim::battle::Battle,
    ) {
        if self.assignment_live(lift) {
            self.scripted.land_airlift_member(group, id, battle);
        }
    }

    pub(crate) fn finish_air_team(&mut self, group: u32) {
        self.world.track_tag_flight(group, false);
        self.scripted.finish_airlift(group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mission::Sections;

    fn scenario(drop: &str, use_origin: &str) -> Sections {
        [
            ("Houses", vec![("0", "Blue")]),
            ("Basic", vec![("Player", "Blue")]),
            ("Blue", vec![("Country", "Blue")]),
            (
                "Waypoints",
                vec![("1", "12004"), ("2", "5014"), ("3", "13017")],
            ),
            ("TaskForces", vec![("0", "Column")]),
            ("Column", vec![("0", "2,Foot"), ("1", "1,Car")]),
            ("ScriptTypes", vec![("0", "Wait")]),
            ("Wait", vec![("0", "5,10")]),
            ("TeamTypes", vec![("0", "Alpha")]),
            (
                "Alpha",
                vec![
                    ("House", "Blue"),
                    ("TaskForce", "Column"),
                    ("Script", "Wait"),
                    ("Droppod", drop),
                    ("UseTransportOrigin", use_origin),
                    ("Waypoint", "B"),
                    ("TransportWaypoint", "C"),
                    ("VeteranLevel", "3"),
                ],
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
    fn team_airlift_separates_origin_and_destination_and_cancels_in_flight() {
        let mut mission = Mission::new(&scenario("YES", "true"));
        let mut arrivals = Vec::new();
        assert!(mission.reinforce("Alpha", None, false, &mut arrivals));
        assert_eq!(arrivals.len(), 1);
        let order = &arrivals[0];
        assert_eq!((order.x, order.y, order.group, order.count), (4, 12, 0, 2));
        let lift = order.airlift.as_ref().unwrap();
        assert_eq!(lift.origin, Some((14, 5)));
        assert_eq!(lift.remaining, vec![("Car".to_owned(), 1)]);
        assert_eq!(lift.veteran_percent, Some(200));
        let group = mission.start_air_team(lift, order.side);
        assert!(mission.scripted.group_alive(group));
        mission.cancel_air_team("alpha");
        assert_eq!(mission.start_air_team(lift, order.side), 0);
        let mut battle = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
        mission.land_air_member(lift, group, 83, &mut battle);
        mission.finish_air_team(group);
        assert!(!mission.scripted.group_alive(group));
        assert!(!mission.scripted.busy(83));
        assert!(mission.reinforce("Alpha", Some(3), false, &mut arrivals));
        let next = &arrivals[1];
        assert_eq!((next.x, next.y), (17, 13));
        let replacement = next.airlift.as_ref().unwrap();
        assert_eq!(replacement.origin, Some((14, 5)));
        let again = mission.start_air_team(replacement, next.side);
        assert_ne!(group, again);
        mission.land_air_member(replacement, again, 84, &mut battle);
        mission.land_air_member(replacement, again, 85, &mut battle);
        mission.finish_air_team(again);
        assert!(mission.scripted.busy(84) && mission.scripted.busy(85));
    }

    #[test]
    fn team_airlift_preserves_intervening_command_and_script_ownership() {
        let mut mission = Mission::new(&scenario("yes", "yes"));
        let mut orders = Vec::new();
        assert!(mission.reinforce("Alpha", None, false, &mut orders));
        let lift = orders[0].airlift.as_ref().unwrap();
        let group = mission.start_air_team(lift, orders[0].side);
        for id in [1, 2, 3] {
            mission.claim_air_member(id);
        }
        mission.detach_orders(&[1]);
        let other = mission.scripted.start_arrival("Alpha", orders[0].side);
        mission.bind_arrival(other, 2);
        let eligible: Vec<_> = [1, 2, 3]
            .into_iter()
            .filter(|id| mission.take_air_member(*id))
            .collect();
        assert_eq!(eligible, vec![3]);
        let mut battle = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
        mission.land_air_member(lift, group, eligible[0], &mut battle);
        mission.finish_air_team(group);
        assert!(!mission.scripted.busy(1));
        assert!(mission.scripted.busy(2) && mission.scripted.busy(3));
        assert!(!mission.take_air_member(3));
    }

    #[test]
    fn team_airlift_requires_an_explicit_origin_only_when_enabled() {
        let mut data = scenario("1", "1");
        data.get_mut("Waypoints").unwrap().retain(|(k, _)| k != "2");
        let mut orders = Vec::new();
        assert!(!Mission::new(&data).reinforce("Alpha", None, false, &mut orders));
        assert!(orders.is_empty());
        let mut by_edge = Mission::new(&scenario("yes", "no"));
        assert!(by_edge.reinforce("Alpha", None, false, &mut orders));
        assert_eq!(orders[0].airlift.as_ref().unwrap().origin, None);
        let mut bad = scenario("yes", "yes");
        bad.get_mut("Waypoints").unwrap().retain(|(k, _)| k != "1");
        assert!(!Mission::new(&bad).reinforce("Alpha", None, false, &mut orders));
        assert_eq!(orders.len(), 1);
    }

    #[test]
    fn team_airlift_does_not_intercept_ground_or_chrono_reinforcements() {
        for (drop, chrono) in [("no", false), ("yes", true)] {
            let mut m = Mission::new(&scenario(drop, "yes"));
            let mut arrivals = Vec::new();
            assert!(m.reinforce("Alpha", Some(3), chrono, &mut arrivals));
            assert_eq!(arrivals.len(), 2);
            assert!(
                arrivals
                    .iter()
                    .all(|a| { (a.x, a.y) == (17, 13) && a.airlift.is_none() && a.group != 0 })
            );
            assert_eq!(arrivals[0].group, arrivals[1].group);
        }
    }
}
