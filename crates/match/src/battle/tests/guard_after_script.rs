//! What a unit with `DefaultToGuardArea` does after the script of its team.
use super::*;

/// A team of one unit moves from the west to (20, 10), and its script ends.
/// An unarmed soldier of the other side stands six cells north of that cell.
fn start(unit: &str, house: &str) -> BattleSession {
    let player = house == "West";
    let foe = u8::from(player);
    let drive = "{4A582741-9839-11d1-B709-00A024DDAFD1}";
    let walk = "{4A582744-9839-11d1-B709-00A024DDAFD1}";
    let hunter = |locomotor: &str| {
        json!([
            ["Strength", "200"],
            ["Speed", "8"],
            ["Primary", "Bite"],
            ["Secondary", "Scanner"],
            ["DefaultToGuardArea", "yes"],
            ["Locomotor", locomotor]
        ])
    };
    let body = json!({
        "op": "start", "profileId": "ra2", "campaign": true,
        "width": 40, "height": 32, "blocked": [],
        "units": [
            {"id":1, "side":foe, "kind":0, "x":20, "y":4, "hp":100},
            {"id":2, "side":0, "kind":1, "x":38, "y":30, "hp":200},
            {"id":3, "side":1, "kind":1, "x":2, "y":30, "hp":200}
        ],
        "types": {"1":"Clerk","2":"Cart","3":"Cart"},
        "owners": {"1": if player { "Red" } else { "West" }, "2":"West", "3":"Red"},
        "sleeping": [1],
        "rules": {
            "General": [["NormalTargetingDelay","27"]],
            "Guard": [["Rate",".030"]],
            "Area Guard": [["Rate",".040"]],
            "InfantryTypes": [["0","Clerk"],["1","Hound"]],
            "VehicleTypes": [["0","Crawler"],["1","Cart"]],
            "Clerk": [["Strength","100"],["Speed","4"],["ThreatPosed","10"],["Locomotor",walk]],
            "Cart": [["Strength","200"],["Speed","4"]],
            "Hound": hunter(walk), "Crawler": hunter(drive),
            "Bite": [["Damage","10"],["Range","1.5"],["ROF","20"],["Projectile","Shot"],
                     ["Warhead","Round"]],
            "Scanner": [["Damage","1"],["Range","5"],["NeverUse","yes"],["Projectile","Shot"],
                        ["Warhead","Round"]],
            "Shot": [["Inviso","yes"]],
            "Round": [["Verses","100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        },
        "scenario": {
            "Basic": [["Player","West"]],
            "Houses": [["0","West"],["1","Red"]],
            "West": [["Country","Americans"],["PlayerControl","yes"]],
            "Red": [["Country","Russians"]],
            "Waypoints": [["0","10010"],["1","10020"]],
            "TaskForces": [["0","force"]], "force": [["0", format!("1,{unit}")]],
            "ScriptTypes": [["0","route"]], "route": [["0","3,1"]],
            "TeamTypes": [["0","squad"]],
            "squad": [["House",house],["TaskForce","force"],["Script","route"],["Waypoint","A"]],
            "Tags": [["tag","0,go,go"]],
            "Triggers": [["go", format!("{house},<none>,go,0,1,1,1,0")]],
            "Events": [["go","1,13,0,1"]],
            "Actions": [["go","1,80,1,squad,0,0,0,0,A"]]
        }
    });
    let mut session = BattleSession::new();
    let state = handle(&mut session, &body);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

/// The member of the team and the health of its possible target.
fn look(session: &BattleSession) -> (Option<Unit>, i32) {
    let units = session.battle.as_ref().unwrap().units();
    let member = units.iter().find(|unit| unit.id > 3).copied();
    (member, unit_by_sorted_id(units, 1).map_or(0, |foe| foe.hp))
}

fn run(session: &mut BattleSession, steps: u32) {
    for _ in 0..steps {
        session.step(1, &[]);
    }
}

#[test]
fn the_last_member_of_a_team_stays_where_the_script_ended() {
    for unit in ["Hound", "Crawler"] {
        for house in ["Red", "West"] {
            let mut session = start(unit, house);
            let (_, full) = look(&session);
            run(&mut session, 600);
            let (member, hp) = look(&session);
            let member = member.unwrap();
            assert_eq!((member.x, member.y), (20, 10), "{unit} of {house}");
            assert_eq!(hp, full, "{unit} of {house}");
            if house == "Red" {
                continue;
            }
            // Another order brings back the area guard of its type.
            session.dispatch(Request::Move {
                ids: vec![member.id],
                x: 21,
                y: 10,
            });
            run(&mut session, 300);
            assert!(look(&session).1 < full, "{unit} of {house}");
        }
    }
}
