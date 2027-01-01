//! Which enemies in the shroud a gun of the player picks by itself.
use super::*;

const DARK: u32 = 400;

#[derive(Clone, Copy)]
struct Scene {
    campaign: bool,
    /// House of the gun. `Friend` is a computer house on the side of the player.
    gunner: &'static str,
    /// Type of the enemy that waits in the reach of the gun.
    target: Option<&'static str>,
    /// Cell of a soldier of the player.
    scout: [i32; 2],
    /// Second in which a trigger uncovers the map.
    light: u32,
}

const MISSION: Scene = Scene {
    campaign: true,
    gunner: "West",
    target: Some("Hulk"),
    scout: [46, 22],
    light: 900,
};

/// A gun at (10, 10) reaches ten cells and sees three. Nobody orders it to
/// fire. An enemy waits at (17, 10), or a tank comes there from (30, 10).
fn start(scene: Scene) -> BattleSession {
    let side = if scene.gunner == "Friend" { 2 } else { 0 };
    let [x, y] = scene.scout;
    let mut units = vec![
        json!({"id":1, "side":side, "kind":2, "x":10, "y":10, "hp":1000}),
        json!({"id":2, "side":0, "kind":0, "x":x, "y":y, "hp":100}),
        json!({"id":3, "side":1, "kind":1, "x":46, "y":1, "hp":240}),
    ];
    let mut types = json!({"1":"Cannon","2":"Scout","3":"Hulk"});
    let mut owners = json!({"1":scene.gunner,"2":"West","3":"Red"});
    if let Some(target) = scene.target {
        units.push(json!({"id":4, "side":1, "kind":1, "x":17, "y":10, "hp":240}));
        types["4"] = json!(target);
        owners["4"] = json!("Red");
    }
    let team = if scene.target.is_none() { 1 } else { 900 };
    let body = json!({
        "op": "start", "profileId": "ra2", "campaign": scene.campaign, "shroud": true,
        "width": 48, "height": 24, "blocked": [], "units": units,
        "types": types, "owners": owners, "foundations": {"1":[1,1]},
        "rules": {
            "InfantryTypes": [["0","Scout"]], "VehicleTypes": [["0","Hulk"]],
            "AircraftTypes": [["0","Glider"]], "BuildingTypes": [["0","Cannon"]],
            "Scout": [["Strength","100"],["Sight","3"],["Speed","4"]],
            "Hulk": [["Strength","20000"],["Sight","3"],["Speed","8"]],
            "Glider": [["Strength","20000"],["Sight","3"],["Speed","8"]],
            "Cannon": [["Strength","1000"],["Sight","3"],["Primary","Gun"]],
            "Gun": [["Damage","10"],["Range","10"],["ROF","10"],["Projectile","Shot"],
                    ["Warhead","Round"]],
            "Shot": [["Inviso","yes"],["AA","yes"]],
            "Round": [["Verses","100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        },
        "scenario": {
            "Basic": [["Player","West"]],
            "Houses": [["0","West"],["1","Red"],["2","Friend"]],
            "West": [["Country","Americans"],["PlayerControl","yes"],["Allies","West,Friend"]],
            "Friend": [["Country","Alliance"],["Allies","West,Friend"]],
            "Red": [["Country","Russians"]],
            "Waypoints": [["0","10030"],["1","10017"]],
            "TaskForces": [["0","force"]], "force": [["0","1,Hulk"]],
            "ScriptTypes": [["0","route"]], "route": [["0","3,1"],["1","5,900"]],
            "TeamTypes": [["0","squad"]],
            "squad": [["House","Red"],["TaskForce","force"],["Script","route"],["Waypoint","A"]],
            "Tags": [["tag1","0,go,go"],["tag2","0,show,show"]],
            "Triggers": [["go","Red,<none>,go,0,1,1,1,0"],["show","West,<none>,show,0,1,1,1,0"]],
            "Events": [["go",format!("1,13,0,{team}")],["show",format!("1,13,0,{}", scene.light)]],
            "Actions": [["go","1,80,1,squad,0,0,0,0,A"],["show","1,16,0,0,0,0,0,0,A"]]
        }
    });
    let mut session = BattleSession::new();
    let state = handle(&mut session, &body);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

/// The step of the first hit on an enemy, and whether the enemy stood on
/// ground that the player had explored.
fn first_hit(scene: Scene) -> Option<(u32, bool)> {
    let mut session = start(scene);
    for _ in 0..DARK {
        session.step(1, &[]);
        let battle = session.battle.as_ref().unwrap();
        let mut foes = battle.units().iter().filter(|u| u.id > 2);
        if let Some(foe) = foes.find(|u| u.hp < 20_000) {
            return Some((battle.tick_count(), session.explored_cell(foe.x, foe.y)));
        }
    }
    None
}

#[test]
fn in_a_mission_a_gun_waits_until_the_player_has_seen_the_enemy() {
    assert_eq!(first_hit(MISSION), None);
    let (step, explored) = first_hit(Scene {
        light: 10,
        ..MISSION
    })
    .unwrap();
    assert!(explored && (150..250).contains(&step), "{step}");
}

#[test]
fn an_enemy_that_was_seen_once_stays_a_target_in_the_shroud() {
    let passing = Scene {
        target: None,
        ..MISSION
    };
    assert_eq!(first_hit(passing), None);
    let scouted = Scene {
        scout: [30, 12],
        ..passing
    };
    let (_, explored) = first_hit(scouted).unwrap();
    assert!(!explored);
}

#[test]
fn aircraft_allied_guns_and_skirmish_games_do_not_wait() {
    for scene in [
        Scene {
            target: Some("Glider"),
            ..MISSION
        },
        Scene {
            gunner: "Friend",
            ..MISSION
        },
        Scene {
            campaign: false,
            ..MISSION
        },
    ] {
        let (step, explored) = first_hit(scene).unwrap();
        assert!(!explored && step < 60, "{step}");
    }
}
