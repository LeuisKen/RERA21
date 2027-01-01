use super::super::{BattleResponse, BattleSession};
use rera21_sim::battle::CombatVisualKind;
use serde_json::json;

#[test]
fn house_teleport_distinguishes_vehicle_aircraft_and_profile() {
    for profile in ["ra2", "yuri"] {
        let start = json!({
            "op": "start", "profileId": profile, "campaign": true,
            "width": 24, "height": 12, "blocked": [],
            "units": [
                {"id":1,"side":0,"kind":1,"hp":200,"x":2,"y":3},
                {"id":2,"side":0,"kind":1,"hp":200,"x":3,"y":3},
                {"id":3,"side":0,"kind":1,"hp":150,"x":4,"y":3},
                {"id":4,"side":1,"kind":1,"hp":200,"x":6,"y":3},
                {"id":5,"side":0,"kind":0,"hp":100,"x":7,"y":3}
            ],
            "types": {"1":"Tank","2":"Rotor","3":"Fighter","4":"Tank","5":"Rifle"},
            "owners": {"1":"Local","2":"Local","3":"Local","4":"Remote","5":"Local"},
            "rules": {
                "General":[["ChronoDelay","5"]],
                "VehicleTypes":[["0","Tank"],["1","Rotor"]],
                "InfantryTypes":[["0","Rifle"]],
                "AircraftTypes":[["0","Fighter"]],
                "Rifle":[["Strength","100"],["Speed","4"]],
                "Tank":[["Strength","200"],["Speed","6"]],
                "Rotor":[["Strength","200"],["Speed","10"],["MovementZone","Fly"],
                         ["Locomotor","Jumpjet"],["JumpjetClimb","10"],["JumpjetHeight","500"]],
                "Fighter":[["Strength","150"],["Speed","14"],["MovementZone","Fly"],["Locomotor","Fly"]]
            },
            "scenario":{
                "Basic":[["Player","Local"]],
                "Houses":[["0","Local"],["1","Remote"]],
                "Local":[["Country","Greeks"]],"Remote":[["Country","Russians"]],
                "Tags":[["go","0,Go,trigger"]],
                "Triggers":[["trigger","Local,<none>,Transfer,0,1,1,1,0"]],
                "Events":[["trigger","1,13,0,1"]],
                "Actions":[["trigger","1,128,0,1,0,0,0,0,B"]],
                "Waypoints":[["1","6017"]]
            }
        });
        let mut session = BattleSession::new();
        let request = serde_json::to_vec(&start).unwrap();
        let result = session.handle(&request);
        assert!(matches!(result, BattleResponse::State { .. }), "{result:?}");
        let enabled = profile == "yuri";
        assert!(session.advance_saved(15, &[]));
        for id in [1, 2, 5] {
            assert_eq!(session.in_chrono_transition(id), enabled, "{profile} {id}");
        }
        assert!(!session.in_chrono_transition(3));
        assert!(!session.in_chrono_transition(4));
        assert!(session.advance_saved(60, &[]));
        let cells = |s: &BattleSession| {
            s.battle
                .as_ref()
                .unwrap()
                .units()
                .iter()
                .map(|u| (u.x, u.y))
                .collect::<Vec<_>>()
        };
        let source = [(2, 3), (3, 3), (4, 3), (6, 3), (7, 3)];
        assert_eq!(cells(&session), source);
        assert!(matches!(
            session.step(1, &[]),
            BattleResponse::State { tick: 76, .. }
        ));
        let dest = [(17, 5), (18, 5), (4, 3), (6, 3), (17, 6)];
        assert_eq!(cells(&session), if enabled { dest } else { source });
        let flashes = session
            .drain_combat_visuals()
            .filter(|(event, _)| {
                matches!(
                    event.kind,
                    CombatVisualKind::WarpOut(_) | CombatVisualKind::WarpArrival { .. }
                )
            })
            .count();
        assert_eq!(flashes, if enabled { 6 } else { 0 });

        let mut replay = BattleSession::new();
        assert!(matches!(
            replay.handle(&request),
            BattleResponse::State { .. }
        ));
        assert!(replay.advance_saved(76, &[]));
        assert_eq!(replay.sync_stamp(), session.sync_stamp());
        assert!(session.advance_saved(12, &[]));
        let battle = session.battle.as_ref().unwrap();
        assert_eq!(battle.air_height(2) > 0, enabled);
        assert_eq!(battle.air_height(3), 0);
    }
}
