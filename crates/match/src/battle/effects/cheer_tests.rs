use super::super::{BattleResponse, BattleSession, Request};
use serde_json::{Value, json};

/// Nine soldiers with different tasks. The map trigger raises the cheer of the
/// player after one second.
fn start(action: &str) -> BattleSession {
    let soldier = |id: u32, side: u8| json!({"id": id, "side": side, "kind": 0, "hp": 100, "x": 2 * id, "y": 3 + 20 * i32::from(side)});
    let mut units: Vec<Value> = (1..=8).map(|id| soldier(id, 0)).collect();
    units.push(soldier(9, 1));
    let mut owners: serde_json::Map<String, Value> =
        (1..=8).map(|id| (id.to_string(), json!("Blue"))).collect();
    owners.insert("8".into(), json!("Green"));
    owners.insert("9".into(), json!("Red"));
    let types: serde_json::Map<String, Value> =
        (1..=9).map(|id| (id.to_string(), json!("Scout"))).collect();
    let request = json!({
        "op": "start", "profileId": "ra2", "campaign": true,
        "width": 40, "height": 40, "blocked": [],
        "units": units, "types": types, "owners": owners,
        "guarding": [1, 5, 6, 7, 8, 9], "areaGuarding": [2], "sleeping": [3], "hunting": [4],
        "infantryDeployTiming": {"Scout": {"deploy": 0, "undeploy": 2, "fire": 6}},
        "rules": {
            "General": [["MaximumCheerRate", "300"]],
            "InfantryTypes": [["0", "Scout"]],
            "Scout": [["Strength", "100"], ["Speed", "4"], ["Sight", "5"], ["Primary", "Gun"],
                      ["Secondary", "Gun"], ["Deployer", "yes"], ["DeployFire", "yes"]],
            "Gun": [["Damage", "1"], ["ROF", "20"], ["Range", "2"], ["Projectile", "Shot"], ["Warhead", "Round"]],
            "Shot": [["Inviso", "yes"]],
            "Round": [["Verses", "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        },
        "scenario": {
            "Basic": [["Player", "Blue"]],
            "Houses": [["0", "Blue"], ["1", "Red"], ["2", "Green"]],
            "Blue": [["Country", "Americans"], ["Allies", "Blue,Green"]],
            "Red": [["Country", "Russians"]],
            "Green": [["Country", "British"], ["Allies", "Green,Blue"]],
            "Tags": [["tag", "0,Cheer,trigger"]],
            "Triggers": [["trigger", "Blue,<none>,Cheer,0,1,1,1,0"]],
            "Events": [["trigger", "1,13,0,1"]],
            "Actions": [["trigger", action]]
        }
    });
    let mut session = BattleSession::new();
    let state = session.handle(&serde_json::to_vec(&request).unwrap());
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

/// Returns how often the mission has asked for the sound so far.
fn run(session: &mut BattleSession, ticks: u32) -> usize {
    for _ in 0..ticks {
        session.step(1, &[]);
    }
    let status = session.mission.as_ref().unwrap().status();
    status.cues.iter().filter(|cue| cue.kind == 113).count()
}

fn cheering(session: &BattleSession) -> Vec<u32> {
    (1..=9)
        .filter(|&id| session.cheer_age(id).is_some())
        .collect()
}

#[test]
fn a_trigger_cheers_the_soldiers_on_guard_and_plays_one_sound() {
    let mut session = start("1,113,0,0,0,0,0,0,A");
    session.dispatch(Request::Move {
        ids: vec![5],
        x: 10,
        y: 30,
    });
    session.dispatch(Request::Deploy { id: 6 });
    assert_eq!(run(&mut session, 14), 0);
    assert!(cheering(&session).is_empty());
    assert_eq!(run(&mut session, 2), 1);
    // 3 sleeps, 4 hunts, 5 walks, 6 is deployed. 8 is an ally, 9 an enemy.
    assert_eq!(cheering(&session), [1, 2, 7]);
}

#[test]
fn the_trigger_names_its_own_house_with_a_special_value() {
    let mut session = start("1,113,0,8997,0,0,0,0,A");
    assert_eq!(run(&mut session, 16), 1);
    assert!(!cheering(&session).is_empty());
    let mut session = start("1,113,0,-1,0,0,0,0,A");
    assert_eq!(run(&mut session, 16), 0);
    assert!(cheering(&session).is_empty());
}

#[test]
fn the_key_waits_and_the_trigger_does_not() {
    let mut session = start("1,113,0,0,0,0,0,0,A");
    // The first 200 steps of a match do not accept the key. The trigger at
    // step 15 is not affected and does not start the time of the key.
    assert!(!session.cheer_player());
    assert_eq!(run(&mut session, 200), 1);
    assert!(!session.cheer_player());
    run(&mut session, 1);
    assert!(session.cheer_player());
    assert_eq!(session.cheer_age(1), Some(0));
    run(&mut session, 300);
    assert!(!session.cheer_player());
    run(&mut session, 1);
    assert!(session.cheer_player());
}
