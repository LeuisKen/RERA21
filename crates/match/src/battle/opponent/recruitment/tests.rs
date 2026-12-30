use super::*;
use crate::rules::Sections;
use rera21_sim::battle::{KIND_BASE, KIND_INFANTRY, Unit};

fn specialist_catalog(engineer: &str, script: &str) -> Rules {
    let mut input = Sections::new();
    let mut put = |name: &str, pairs: &[(&str, &str)]| {
        input.insert(
            name.into(),
            pairs.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
        );
    };
    put("AI", &[("BuildConst", "Yard")]);
    put("BuildingTypes", &[("0", "Yard"), ("1", "School")]);
    put("Yard", &[("Factory", "BuildingType")]);
    put("School", &[("Factory", "InfantryType")]);
    put("InfantryTypes", &[("0", "Specialist")]);
    put(
        "Specialist",
        &[
            ("Engineer", engineer),
            ("Cost", "500"),
            ("TechLevel", "1"),
            ("Prerequisite", "School"),
        ],
    );
    put("TeamTypes", &[("0", "Raid")]);
    put("Raid", &[("TaskForce", "Crew"), ("Script", script)]);
    put("Crew", &[("0", "2,Specialist")]);
    put("ScriptTypes", &[("0", "Approach")]);
    put("Approach", &[("0", "54,0"), ("1", "0,6")]);
    let condition = format!("0000000003000000{}", "00".repeat(24));
    let trigger = format!("Team,Raid,<all>,1,4,<none>,{condition},30,10,30,1,0,0,0,<none>,0,1,1");
    put("AITriggerTypes", &[("T", &trigger)]);
    Rules::new(&input)
}

#[test]
fn engineering_teams_need_a_script_and_factory_but_not_a_damaging_weapon() {
    for (engineer, script, factory, admitted) in [
        ("yes", "Approach", "School", true),
        ("no", "Approach", "School", false),
        ("yes", "Missing", "School", false),
        ("yes", "Approach", "Yard", false),
    ] {
        let rules = specialist_catalog(engineer, script);
        let side = rera21_profiles::seats::side_for_row(rera21_profiles::seats::SOLO_MAX_SEATS - 1)
            .unwrap();
        let unit = |id, side, kind, x| Unit {
            id,
            side,
            kind,
            x,
            y: 2,
            hp: 100,
        };
        let units = vec![unit(1, 0, KIND_BASE, 22), unit(2, side, KIND_BASE, 2)];
        let mut b = Battle::new(24, 8, units, vec![false; 192]);
        assert!(b.set_skirmish_seats([(0, 0, false), (side, 0, true)]));
        let meta = HashMap::from([(
            2,
            UnitMeta {
                type_id: Some(factory.into()),
                max_hp: None,
                sight: None,
            },
        )]);
        let mut ai = Opponent::for_side(10_000, side, 2);
        ai.refresh(&b, &rules, &meta);
        ai.threat.add_anger(0, 5);
        ai.threat.rescan_indexed(&b, side, None);
        assert_eq!(ai.threat.enemy(), Some(0));
        ai.advance_triggers(&mut b, &rules, &meta);
        assert_eq!(
            ai.triggers.active_desired(),
            admitted.then_some(2),
            "engineer={engineer}, script={script}, factory={factory}"
        );
        if admitted {
            for id in [3, 4] {
                assert!(b.reinforce(unit(id, side, KIND_INFANTRY, id as i32)));
                ai.triggers.accept_delivery("Specialist", false, id);
                assert_eq!(ai.triggers.launch_ready(&rules, &b), id == 4);
            }
            for id in [3, 4] {
                assert_eq!(ai.triggers.controller_team(id), Some(0));
            }
        }
    }
}
