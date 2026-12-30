//! Observe the live factories and real passenger IDs, including those in fog.
use crate::{
    config::{Setup, parse_from},
    library::Library,
    scenario,
};
use rera21_match::battle::BattleResponse;
use rera21_profiles::seats::{Geography, RandomMap};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug, Default)]
struct Milestones {
    yard: Option<u32>,
    dock: Option<u32>,
    vessel: Option<u32>,
    boarded: Option<u32>,
    landed: Option<u32>,
    fired: Option<u32>,
}

#[test]
#[ignore = "requires both profiles in RERA21_GAME_DIR"]
fn mounted_archipelago_computer_crosses_the_sea() {
    let root = std::env::var_os("RERA21_GAME_DIR").expect("set RERA21_GAME_DIR");
    let recipe = RandomMap {
        geography: Geography::Islands,
        ..RandomMap::new(2, 71)
    };
    let mut failures = Vec::new();
    for profile in ["ra2", "yuri"] {
        let mut lib = Library::open(&[std::path::PathBuf::from(&root)], profile).unwrap();
        let args = [
            "--direct".to_owned(),
            format!("--profile={profile}"),
            format!("--map={}", recipe.name()),
            "--seed=71".to_owned(),
        ];
        let mut cfg = parse_from(args, Some(root.clone())).unwrap();
        cfg.setup.rows[0].country = 0;
        cfg.setup.rows[0].start = 1;
        cfg.setup.rows[1].country = 4;
        cfg.setup.rows[1].cpu = 3;
        cfg.setup.rows[1].start = 2;
        cfg.setup.credits = 10_000;
        lib.select_side(cfg.faction).unwrap();
        let loaded = scenario::load(&mut lib, &mut cfg).unwrap();
        let bounds = loaded.land.view();
        let mut session = loaded.session;
        let side = Setup::side_for_row(1);
        let start = |seat| {
            session
                .skirmish_roster(seat)
                .find(|(_, t, _)| !t.deploys_into.is_empty())
                .map(|(u, _, _)| (u.id, u.x, u.y))
                .unwrap()
        };
        let (mcv, x, y) = start(0);
        let (_, ex, ey) = start(side);
        let closer = |px: i32, py: i32| {
            // Embarked passengers and attached objects have no ground position.
            px >= 0
                && py >= 0
                && px < bounds.map.0 + bounds.map.1
                && py < bounds.map.0 + bounds.map.1
                && bounds.contains(px, py, 0, 0)
                && (px - x).pow(2) + (py - y).pow(2) < (px - ex).pow(2) + (py - ey).pow(2)
        };
        let command = serde_json::json!({"op":"deploySelected","ids":[mcv]});
        assert!(matches!(
            session.handle(&serde_json::to_vec(&command).unwrap()),
            BattleResponse::State { .. }
        ));
        let mut record = Milestones::default();
        let mut transcript = Sha256::new();
        let mut riders = BTreeSet::new();
        let mut known = BTreeSet::new();
        for _ in 0..60_000 {
            let state = session.step_while(1, &[], || true);
            let BattleResponse::State {
                tick,
                winner,
                shots,
                ..
            } = state
            else {
                panic!("failed to step")
            };
            for (unit, t, passengers) in session.skirmish_roster(side) {
                if known.insert(t.index) {
                    eprintln!("{profile} step={tick} {} at {},{}", t.id, unit.x, unit.y);
                }
                if t.construction_yard {
                    record.yard.get_or_insert(tick);
                }
                if t.naval.naval {
                    if unit.kind == scenario::KIND_BASE && !t.factory.is_empty() {
                        record.dock.get_or_insert(tick);
                    } else if unit.kind != scenario::KIND_BASE {
                        record.vessel.get_or_insert(tick);
                        for passenger in passengers {
                            record.boarded.get_or_insert(tick);
                            riders.insert(passenger.id);
                        }
                    }
                }
                if riders.contains(&unit.id) && closer(unit.x, unit.y) {
                    record.landed.get_or_insert(tick);
                }
                if riders.contains(&unit.id)
                    && closer(unit.x, unit.y)
                    && shots.iter().any(|s| {
                        s.from == unit.id
                            && session
                                .skirmish_roster(0)
                                .any(|(target, _, _)| target.id == s.to)
                    })
                {
                    record.fired.get_or_insert(tick);
                }
            }
            transcript.update(session.sync_stamp().unwrap().to_le_bytes());
            let _ = session.drain_life_events();
            session.finish_feedback_frame();
            if winner.is_some()
                || (record.vessel.is_some() && record.landed.is_some() && record.fired.is_some())
            {
                break;
            }
        }
        eprintln!(
            "{profile} {} {record:?} {:?}",
            recipe.name(),
            session.skirmish_census()
        );
        eprintln!("{profile} replay={:x}", transcript.finalize());
        if record.dock.is_none()
            || record.vessel.is_none()
            || record.landed.is_none()
            || record.fired.is_none()
        {
            failures.push(profile);
        }
    }
    assert!(failures.is_empty(), "no sea assault in {failures:?}");
}
