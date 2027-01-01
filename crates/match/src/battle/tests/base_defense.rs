//! Help for a building under attack in a mission. The player attacks with an ordinary order,
//! and the computer house answers during the following steps.
use super::*;
use crate::mission::Recruitment;
use rera21_sim::battle::RecruitMission;

const ATTACKER: u32 = 1;
const CAMP: u32 = 2;
/// Helpers get the ids from here on, in the order of [`Scene::helpers`].
const FIRST: u32 = 10;

/// The type, kind and cell of an object, and the house that owns it.
type Piece = (&'static str, u8, i32, i32, &'static str);

/// A camp of the Reds at (6, 6) with a light tank of the player beside it.
struct Scene {
    target: Piece,
    helpers: Vec<Piece>,
    sleeping: Vec<u32>,
    sticky: Vec<u32>,
    flags: Vec<(u32, bool, bool)>,
    /// More sections of the rules. They replace keys of the same section.
    rules: serde_json::Value,
    /// Teams of the Reds: name, member, script lines, and the value of `IsBaseDefense`.
    teams: Vec<(
        &'static str,
        &'static str,
        &'static [&'static str],
        &'static str,
    )>,
    seed: u32,
}

impl Scene {
    fn new(helpers: &[Piece]) -> Self {
        Self {
            target: ("Camp", 2, 6, 6, "Reds"),
            helpers: helpers.to_vec(),
            sleeping: vec![],
            sticky: vec![],
            flags: vec![],
            rules: json!({}),
            teams: vec![],
            seed: 7,
        }
    }

    fn start(&self) -> BattleSession {
        let mut units =
            vec![json!({"id": ATTACKER, "side": 0, "kind": 1, "x": 10, "y": 7, "hp": 240})];
        let mut types = json!({ "1": "Light" });
        let mut owners = json!({ "1": "Blues" });
        let mut foundations = json!({});
        // Two more buildings far away measure the base of the Reds.
        let rest = [
            ("Camp", 2, 4, 30, "Reds"),
            ("Camp", 2, 8, 30, "Reds"),
            ("Camp", 2, 50, 4, "Blues"),
        ];
        let pieces = core::iter::once(&self.target)
            .chain(&rest)
            .zip(CAMP..)
            .chain(self.helpers.iter().zip(FIRST..));
        let mut guards = vec![];
        for (&(name, kind, x, y, house), id) in pieces {
            let side = u8::from(house != "Blues");
            units.push(json!({"id": id, "side": side, "kind": kind, "x": x, "y": y, "hp": 800}));
            types[id.to_string()] = json!(name);
            owners[id.to_string()] = json!(house);
            if kind == 2 {
                foundations[id.to_string()] = json!([2, 2]);
            } else if !self.sleeping.contains(&id) && !self.sticky.contains(&id) {
                guards.push(id);
            }
        }
        let verses =
            |wood: &str| format!("100%,100%,100%,100%,100%,100%,{wood},{wood},{wood},100%,100%");
        let mut rules = json!({
            "BuildingTypes": [["0", "Camp"], ["1", "Tower"], ["2", "Hut"]],
            "VehicleTypes": [["0", "Light"], ["1", "Heavy"], ["2", "Truck"], ["3", "Miner"],
                             ["4", "Flak"], ["5", "Van"]],
            "InfantryTypes": [["0", "Rifle"]],
            "General": [["BaseDefenseDelay", ".25"], ["GuardAreaTargetingDelay", "15"]],
            "AI": [["ComputerBaseDefenseResponse", "3"]],
            "Sleep": [["Recruitable", "no"]], "Sticky": [["Recruitable", "no"]],
            "Attack": [["Rate", ".016"]], "Move": [["Rate", ".016"]], "Guard": [["Rate", ".03"]], "Area Guard": [["Rate", ".04"]],
            "Camp": [["Strength", "30000"], ["Armor", "concrete"]],
            "Hut": [["Strength", "30000"], ["Armor", "concrete"], ["Insignificant", "yes"]],
            "Tower": [["Strength", "30000"], ["Armor", "concrete"], ["Primary", "Cannon"]],
            "Light": [["Strength", "30000"], ["Armor", "heavy"], ["Speed", "7"], ["ROT", "5"],
                      ["Turret", "yes"], ["Primary", "Cannon"], ["ThreatPosed", "15"]],
            "Heavy": [["Strength", "400"], ["Armor", "heavy"], ["Speed", "6"], ["ROT", "5"],
                      ["Turret", "yes"], ["Primary", "Cannon"], ["ThreatPosed", "40"]],
            "Truck": [["Strength", "400"], ["Armor", "heavy"], ["Speed", "6"], ["ROT", "5"],
                      ["ThreatPosed", "0"]],
            "Van": [["Strength", "30000"], ["Armor", "heavy"], ["Speed", "6"], ["ROT", "5"],
                    ["ToProtect", "yes"]],
            "Miner": [["Strength", "400"], ["Armor", "heavy"], ["Speed", "6"], ["ROT", "5"],
                      ["Harvester", "yes"], ["Primary", "Cannon"], ["ThreatPosed", "40"]],
            "Flak": [["Strength", "400"], ["Armor", "heavy"], ["Speed", "6"], ["ROT", "5"],
                     ["Primary", "Spray"], ["ThreatPosed", "40"]],
            "Rifle": [["Strength", "125"], ["Armor", "none"], ["Speed", "4"],
                      ["Primary", "Cannon"], ["ThreatPosed", "5"]],
            "Cannon": [["Damage", "60"], ["Range", "5"], ["ROF", "50"], ["Speed", "40"],
                       ["Projectile", "Ray"], ["Warhead", "Plain"]],
            "Spray": [["Damage", "60"], ["Range", "5"], ["ROF", "50"], ["Speed", "40"],
                      ["Projectile", "Ray"], ["Warhead", "Useless"]],
            "Ray": [["Inviso", "yes"]],
            "Plain": [["Verses", verses("100%")]],
            "Useless": [["Verses", "100%,100%,100%,0%,0%,0%,100%,100%,100%,100%,100%"]]
        });
        for name in ["Light", "Heavy", "Truck", "Van", "Miner", "Flak"] {
            let drive = json!(["Locomotor", "{4A582741-9839-11d1-B709-00A024DDAFD1}"]);
            rules[name].as_array_mut().unwrap().push(drive);
        }
        for (section, rows) in self.rules.as_object().unwrap() {
            let known = rules[section].as_array_mut().unwrap();
            for row in rows.as_array().unwrap() {
                known.retain(|old| old[0] != row[0]);
                known.push(row.clone());
            }
        }
        let list = |tag: &str| -> Vec<_> {
            let names = self.teams.iter().enumerate();
            names
                .map(|(i, team)| json!([i.to_string(), format!("{}{tag}", team.0)]))
                .collect()
        };
        let mut scenario = json!({
            "Basic": [["Player", "Blues"]],
            "Blues": [["Country", "Greeks"], ["Allies", "Blues"]],
            "Reds": [["Country", "Russians"], ["Allies", "Reds"]],
            "Greens": [["Country", "Libya"], ["Allies", "Greens,Reds"]],
            "Houses": [["0", "Blues"], ["1", "Reds"], ["2", "Greens"]],
            "Waypoints": [["0", "20030"], ["1", "20050"]],
            "TeamTypes": list(""), "TaskForces": list("-force"), "ScriptTypes": list("-script"),
            "Triggers": [["start", "Reds,<none>,Start,0,1,1,1,0"]],
            "Tags": [["tag", "0,Start,start"]],
            "Events": [["start", "1,8,0,0"]],
        });
        let mut actions = self.teams.len().to_string();
        for &(name, member, script, defends) in &self.teams {
            actions += &format!(",4,1,{name},0,0,0,0,A");
            scenario[name] = json!([
                ["House", "Reds"],
                ["TaskForce", format!("{name}-force")],
                ["Script", format!("{name}-script")],
                ["IsBaseDefense", defends],
                ["AreTeamMembersRecruitable", "yes"],
                ["Priority", "5"]
            ]);
            scenario[format!("{name}-force")] = json!([["0", member]]);
            let lines = script.iter().enumerate();
            let lines: Vec<_> = lines
                .map(|(i, line)| json!([i.to_string(), line]))
                .collect();
            scenario[format!("{name}-script")] = json!(lines);
        }
        scenario["Actions"] = json!([["start", actions]]);
        let recruitment = self.flags.iter().map(|&(id, scripted, automatic)| {
            let group = -1;
            (
                id,
                Recruitment {
                    group,
                    scripted,
                    automatic,
                },
            )
        });
        let body = json!({
            "op": "start", "profileId": "yuri", "width": 64, "height": 40, "blocked": [],
            "campaign": true, "units": units, "types": types, "owners": owners, "rules": rules,
            "foundations": foundations, "areaGuarding": guards, "sleeping": self.sleeping,
            "sticky": self.sticky, "mapRecruitment": recruitment.collect::<Vec<_>>(),
            "simulationSeed": self.seed, "scenario": scenario
        });
        let mut session = BattleSession::new();
        let response = handle(&mut session, &body);
        assert!(
            matches!(response, BattleResponse::State { .. }),
            "{response:?}"
        );
        session
    }

    fn attack(&self) -> BattleSession {
        let mut session = self.start();
        run(&mut session, 3);
        let response = session.dispatch(Request::Attack {
            ids: vec![ATTACKER],
            target: CAMP,
        });
        assert!(
            matches!(response, BattleResponse::State { .. }),
            "{response:?}"
        );
        session
    }

    /// Helpers that left their place within `steps` after the order.
    fn answers(&self, steps: u32) -> Vec<u32> {
        let mut session = self.attack();
        run(&mut session, steps);
        self.left(&session)
    }

    fn left(&self, session: &BattleSession) -> Vec<u32> {
        let helpers = (FIRST..).zip(&self.helpers);
        helpers
            .filter(|&(id, &(_, _, x, y, _))| cell(session, id) != Some((x, y)))
            .map(|(id, _)| id)
            .collect()
    }
}

fn run(session: &mut BattleSession, steps: u32) {
    for _ in 0..steps {
        session.step(1, &[]);
    }
}

fn cell(session: &BattleSession, id: u32) -> Option<(i32, i32)> {
    unit_by_sorted_id(session.battle.as_ref().unwrap().units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| (u.x, u.y))
}

fn heavy(x: i32, y: i32) -> Piece {
    ("Heavy", 1, x, y, "Reds")
}

/// Six tanks far outside their own range. The nearest ones are 11 and 14.
fn garrison() -> Vec<Piece> {
    [(48, 20), (30, 8), (50, 24), (46, 30), (32, 12), (52, 10)]
        .map(|(x, y)| heavy(x, y))
        .to_vec()
}

#[test]
fn the_threat_of_the_attacker_decides_how_many_units_come() {
    // 15 × 3 = 45, and two tanks with a threat of 40 exceed it.
    let mut scene = Scene::new(&garrison());
    assert_eq!(scene.answers(100), [11, 14]);
    scene.rules = json!({"AI": [["ComputerBaseDefenseResponse", "6"]]});
    assert_eq!(scene.answers(100), [10, 11, 14]);
    scene.rules = json!({"Light": [["ThreatPosed", "5"]]});
    assert_eq!(scene.answers(100), [11]);
    scene.rules = json!({"Light": [["ThreatPosed", "0"]]});
    assert_eq!(scene.answers(100), [] as [u32; 0]);
}

#[test]
fn nobody_comes_without_a_hit() {
    let scene = Scene::new(&garrison());
    let mut session = scene.start();
    run(&mut session, 200);
    assert_eq!(scene.left(&session), [] as [u32; 0]);
}

#[test]
fn only_free_units_of_the_house_that_can_harm_the_attacker_come() {
    let mut scene = Scene::new(&[
        heavy(20, 10),
        heavy(20, 12),
        heavy(20, 14),
        heavy(20, 16),
        ("Heavy", 1, 20, 18, "Greens"),
        ("Miner", 1, 20, 20, "Reds"),
        ("Truck", 1, 20, 22, "Reds"),
        ("Flak", 1, 20, 24, "Reds"),
        heavy(54, 7),
        heavy(40, 30),
    ]);
    scene.sleeping = vec![10];
    scene.sticky = vec![11];
    scene.flags = vec![(12, true, false), (13, false, true)];
    // The tank at (54, 7) has an armed building of the player in range.
    scene.helpers.push(("Tower", 2, 58, 6, "Blues"));
    assert_eq!(scene.answers(100), [19]);
}

#[test]
fn the_kind_of_the_building_decides_whether_anybody_comes() {
    for (target, expected) in [
        (("Camp", 2, 6, 6, "Reds"), 2),
        (("Tower", 2, 6, 6, "Reds"), 0),
        (("Hut", 2, 6, 6, "Reds"), 0),
        // The house of the building answers, not its ally.
        (("Camp", 2, 6, 6, "Greens"), 0),
        // Of the unarmed vehicles only a protected type counts.
        (("Van", 1, 6, 6, "Reds"), 2),
        (("Truck", 1, 6, 6, "Reds"), 0),
    ] {
        let mut scene = Scene::new(&garrison());
        scene.target = target;
        // The tower can shoot back, so it must not win.
        scene.rules = json!({"Truck": [["Strength", "30000"]]});
        scene.sticky = if target.1 == 1 { vec![CAMP] } else { vec![] };
        assert_eq!(scene.answers(60).len(), expected, "{target:?}");
    }
}

#[test]
fn a_lost_building_still_brings_help() {
    let mut scene = Scene::new(&garrison());
    scene.rules = json!({"Camp": [["Strength", "40"]]});
    let mut session = scene.attack();
    run(&mut session, 100);
    assert_eq!(cell(&session, CAMP), None);
    assert_eq!(scene.left(&session), [11, 14]);
}

#[test]
fn an_answered_attacker_waits_for_the_delay_of_the_rules() {
    // A tower of the player destroys the helpers on their way.
    let mut scene = Scene::new(&garrison());
    scene.helpers.push(("Tower", 2, 18, 9, "Blues"));
    let mut left = |delay: &str, steps| {
        scene.rules = json!({
            "General": [["BaseDefenseDelay", delay]], "Heavy": [["Strength", "50"]]
        });
        scene.answers(steps).len()
    };
    assert_eq!(left(".25", 210), 2);
    assert!(left(".25", 330) > 2);
    assert!(left("0", 210) > 2);
    // Without a value the delay is a quarter of a minute.
    assert_eq!(left("", 210), 2);
}

#[test]
fn helpers_reach_the_attacker_and_return_to_the_base() {
    let mut scene = Scene::new(&garrison());
    scene.rules = json!({"Light": [["Strength", "300"]], "Plain": [
        ["Verses", "100%,100%,100%,100%,100%,20%,100%,100%,100%,100%,100%"]
    ]});
    // The centre of the base lies between the camps at (6, 6), (4, 30) and (8, 30).
    let mut returned = 0;
    for seed in 0..4 {
        scene.seed = seed;
        let mut session = scene.attack();
        let mut steps = 0;
        while cell(&session, ATTACKER).is_some() {
            session.step(1, &[]);
            steps += 1;
            assert!(steps < 1500, "nobody destroyed the attacker");
        }
        run(&mut session, 900);
        let battle = session.battle.as_ref().unwrap();
        for id in [11, 14] {
            let (x, y) = cell(&session, id).unwrap();
            assert!(battle.inventory_mission(id) == Some(RecruitMission::AreaGuard));
            // A guard stays near the building. A rescuer goes to the middle of the base.
            assert!(x < 20, "seed {seed}: {id} at {x}, {y}");
            returned += u32::from(y > 12);
        }
        assert_eq!(scene.left(&session), [11, 14]);
    }
    assert!(returned > 0, "no helper returned to the base");
}

#[test]
fn a_team_decides_about_its_members() {
    // Members that came within 14 cells of the attacker, and those that are still there.
    let run = |script: &'static [&'static str], defends| {
        let mut scene = Scene::new(&[heavy(30, 20), heavy(31, 22)]);
        scene.teams = vec![("Watch", "2,Heavy", script, defends)];
        let mut session = scene.start();
        // The members gather first.
        run(&mut session, 60);
        session.dispatch(Request::Attack {
            ids: vec![ATTACKER],
            target: CAMP,
        });
        let near = |session: &BattleSession, id| cell(session, id).unwrap().0 < 24;
        let mut came = [false; 2];
        for _ in 0..700 {
            session.step(1, &[]);
            for (came, id) in came.iter_mut().zip([10, 11]) {
                *came |= near(&session, id);
            }
        }
        let stayed = [10, 11].map(|id| near(&session, id));
        (came, stayed)
    };
    // The line for area guard leaves the members free to guard the building. A timed guard
    // holds its place. A team without `IsBaseDefense` does not help.
    assert_eq!(run(&["11,11"], "yes"), ([true; 2], [true; 2]));
    assert_eq!(run(&["5,90"], "yes"), ([false; 2], [false; 2]));
    assert_eq!(run(&["11,11"], "no"), ([false; 2], [false; 2]));
    // A moving team makes one detour and follows its route again.
    assert_eq!(run(&["3,1", "3,0", "6,1"], "yes"), ([true; 2], [false; 2]));
}

#[test]
fn the_answer_is_the_same_in_every_run() {
    let scene = Scene::new(&garrison());
    let stamps = || {
        let mut session = scene.attack();
        (0..400)
            .map(|_| {
                session.step(1, &[]);
                session.battle.as_ref().unwrap().sync_stamp()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(stamps(), stamps());
}
