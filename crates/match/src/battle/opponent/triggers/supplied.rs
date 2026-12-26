//! Optional integration probe. Supply local, merged INI sections as JSON.
//! Start with deployed yards on dry land and a funded ledger to isolate
//! construction, trigger eligibility, factory delivery and dispatch.
use super::super::*;
use crate::rules::Sections;

#[test]
#[ignore = "set RERA21_AI_RULES_JSON to a merged local rules and team catalog"]
fn supplied_catalog_forms_and_dispatches() {
    let path = std::env::var_os("RERA21_AI_RULES_JSON").expect("RERA21_AI_RULES_JSON");
    let bytes = std::fs::read(path).unwrap();
    let sections: Sections = serde_json::from_slice(&bytes).unwrap();
    let rules = Rules::new(&sections);
    let plan = rules.ai_plan.as_ref().unwrap();
    let script_count = rules
        .skirmish_teams
        .iter()
        .filter(|t| {
            t.script
                .as_ref()
                .is_some_and(|id| sections.get(id).is_some_and(|rows| !rows.is_empty()))
        })
        .count();
    eprintln!(
        "team definitions={} with script={script_count}",
        rules.skirmish_teams.len()
    );
    assert!(script_count > 0);
    let mut failures = Vec::new();
    for (country, faction) in [("Americans", 0), ("Russians", 1), ("YuriCountry", 2)] {
        let yard = plan
            .yards
            .iter()
            .filter_map(|&id| rules.get_by_index(id))
            .find(|t| t.owner.iter().any(|o| eq_id(o, country)))
            .unwrap();
        for level in [1, 3] {
            let mut b = Battle::new(
                64,
                64,
                vec![
                    Unit {
                        id: 1,
                        side: 0,
                        x: 52,
                        y: 52,
                        hp: 1000,
                        kind: KIND_BUILDING,
                    },
                    Unit {
                        id: 2,
                        side: 1,
                        x: 13,
                        y: 13,
                        hp: yard.strength,
                        kind: KIND_BUILDING,
                    },
                ],
                vec![false; 64 * 64],
            );
            b.seed_scenario(31);
            assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
            b.set_base_ai(true);
            let mut meta = HashMap::new();
            for (id, t) in [(1, rules.get_by_index(plan.yards[0]).unwrap()), (2, yard)] {
                let (w, h) = techno_foundation(t);
                assert!(b.reserve_structure(id, w, h));
                meta.insert(
                    id,
                    UnitMeta {
                        type_id: Some(t.id.clone()),
                        max_hp: Some(t.strength),
                        sight: Some(t.sight),
                    },
                );
                let _ = configure_techno(&mut b, id, t);
            }
            let mut ai = Opponent::for_side(100_000, 1, level);
            ai.set_country(country);
            ai.bind_rules(&rules);
            let mut next = 3;
            let mut prior = None;
            let mut launched = false;
            let mut share = StrategyShare::default();
            let mut powers = crate::battle::support::Support::new(Some(&sections), 0);
            for _ in 0..30_000 {
                b.tick();
                Opponent::prepare_strategy_share(&mut share, &b);
                ai.tick_with_share(
                    &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next),
                    0,
                    &share,
                    &mut powers,
                );
                let tick = b.tick_count();
                let slot = ai.triggers.active.as_ref().map(|a| a.trigger_slot);
                if slot != prior {
                    if let Some(def) = slot.map(|i| &ai.triggers.triggers[i]) {
                        let team = &rules.skirmish_teams[def.rule.expect("authored")];
                        eprintln!(
                            "country={country} level={level} tick={tick} defense={} team={} script={:?} force={:?}",
                            def.base_defense,
                            team.name,
                            team.script,
                            team.members
                                .iter()
                                .map(|m| (&m.type_id, m.count))
                                .collect::<Vec<_>>()
                        );
                    }
                    prior = slot;
                }
                if let Some(team) =
                    ai.triggers.deployed.iter().find(|t| {
                        !t.defending && t.route.as_ref().is_some_and(|r| r.attack.is_some())
                    })
                {
                    let (target, count) = team.route.as_ref().unwrap().attack.unwrap();
                    assert_eq!(target, 1);
                    assert!(count > 0);
                    let recipients = team
                        .ids
                        .iter()
                        .filter(|&&id| b.ai_team_attacking(1, id, target))
                        .count();
                    assert_eq!(recipients, count);
                    eprintln!(
                        "country={country} level={level} team_slot={} attack_at={tick} target={target} accepted={count} ordered={recipients} delivered={} assembled={}",
                        team.team,
                        team.ids.len(),
                        team.route.as_ref().unwrap().assembled
                    );
                    launched = recipients > 0;
                    break;
                }
            }
            assert_eq!(ai.faction, faction);
            if !launched {
                failures.push((country, level));
                for u in b.units().iter().filter(|u| u.side == 1 && u.hp > 0) {
                    eprintln!(
                        "{} {} {},{} idle={} moving={}",
                        u.id,
                        meta.get(&u.id)
                            .and_then(|m| m.type_id.as_deref())
                            .unwrap_or("?"),
                        u.x,
                        u.y,
                        b.order_idle(u.id),
                        b.script_scatter_pending(u.id)
                    );
                }
                for team in &ai.triggers.deployed {
                    eprintln!("team {:?} {:?}", team.ids, team.route);
                }
                eprintln!(
                    "country={country} level={level} bound={} active={:?}/{:?} buildings={:?} enemy={:?}",
                    ai.triggers.triggers.len(),
                    ai.triggers.active_produced(),
                    ai.triggers.active_desired(),
                    ai.owned,
                    ai.threat.enemy()
                );
            }
        }
    }
    assert!(failures.is_empty(), "no dispatch: {failures:?}");
}

#[test]
#[ignore = "set RERA21_AI_RULES_JSON to a merged local rules and team catalog"]
fn supplied_catalog_specialized_factories_dispatch() {
    let path = std::env::var_os("RERA21_AI_RULES_JSON").unwrap();
    let sections: Sections = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    for (name, product, expected) in [
        ("Allied Harrier - E1", "ORCA", 2),
        ("Allied Harrier - H1", "ORCA", 4),
        ("Allied Naval Hunters", "DEST", 3),
    ] {
        let mut rules = Rules::new(&sections);
        rules.skirmish_teams.retain(|team| team.name == name);
        assert_eq!(rules.skirmish_teams.len(), 1);
        let mut meta = HashMap::new();
        let mut units = vec![];
        for (id, side, tid, x, y) in [
            (1, 0, "GAYARD", 52, 30),
            (2, 1, "GACNST", 8, 12),
            (3, 1, "GAPOWR", 11, 16),
            (4, 1, "GAAIRC", 15, 10),
            (5, 1, "GAYARD", 8, 30),
            (6, 0, "GACNST", 51, 8),
        ] {
            let t = rules.get(tid).unwrap();
            units.push(Unit {
                id,
                side,
                x,
                y,
                hp: t.strength,
                kind: KIND_BUILDING,
            });
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(t.id.clone()),
                    max_hp: Some(t.strength),
                    sight: Some(t.sight),
                },
            );
        }
        let mut b = Battle::new(64, 64, units, vec![false; 4096]);
        b.set_surfaces((0..4096).map(|i| i / 64 >= 25).collect(), vec![false; 4096]);
        b.seed_scenario(31);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        b.set_base_ai(true);
        for id in 1..=6 {
            let t = rules.get(meta[&id].type_id.as_deref().unwrap()).unwrap();
            assert!(b.set_mobility(id, u8::from(t.water_bound)));
            let (w, h) = techno_foundation(t);
            assert!(b.reserve_structure(id, w, h), "{id}");
            let _ = configure_techno(&mut b, id, t);
        }
        let mut bindings =
            crate::battle::abilities::SessionAbilities::new(Some(&rules), &mut b, &meta);
        bindings.rebind_roster(&mut b, &meta, Some(&rules));
        let mut ai = Opponent::for_side(100_000, 1, if name.ends_with("H1") { 3 } else { 1 });
        ai.set_country("Americans");
        ai.bind_rules(&rules);
        ai.refresh(&b, &rules, &meta);
        let mut next = 7;
        let mut share = StrategyShare::default();
        let mut powers = crate::battle::support::Support::new(Some(&sections), 0);
        let mut launches = 0;
        let mut received = vec![];
        let mut attacked = false;
        let mut airborne = false;
        let mut fired = false;
        let mut ordered_at = None;
        let mut first_fire = None;
        let mut last = 0;
        assert_eq!(b.open_airfield_slots(1).count(), 4);
        for _ in 0..20_000 {
            b.tick();
            Opponent::prepare_strategy_share(&mut share, &b);
            let first = next;
            ai.tick_with_share(
                &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next),
                0,
                &share,
                &mut powers,
            );
            for id in first..next {
                bindings.bind_unit(&mut b, &meta, Some(&rules), id, 1);
                if meta[&id].type_id.as_deref() != Some(product) {
                    continue;
                }
                let u = live_unit(&b, id).unwrap();
                if product == "ORCA" {
                    assert!((15..19).contains(&u.x) && (10..14).contains(&u.y));
                } else {
                    assert_eq!(ai.ship_launch.take(), Some(5));
                    assert!(u.y >= 25);
                    launches += 1;
                }
                received.push(id);
                last = b.tick_count();
            }
            for &id in &received {
                attacked |= b.ai_team_attacking(1, id, 1) || b.ai_team_attacking(1, id, 6);
                airborne |= b.aircraft_airborne(id);
                fired |= b.aircraft_ammo(id).is_some_and(|(left, max)| left < max);
            }
            if attacked {
                ordered_at.get_or_insert(b.tick_count());
                if b.shots().iter().any(|shot| received.contains(&shot.from)) {
                    first_fire.get_or_insert(b.tick_count());
                }
            }
            if received.len() >= expected && first_fire.is_some() && (product != "ORCA" || fired) {
                break;
            }
        }
        eprintln!(
            "{name}: produced={received:?} last={last} launched={launches} ordered={ordered_at:?} airborne={airborne} first_shot={first_fire:?} tick={}",
            b.tick_count()
        );
        assert_eq!(received.len(), expected);
        assert!(first_fire.is_some());
        if product == "ORCA" {
            assert!(airborne && fired);
        }
    }
}

#[test]
#[ignore = "set RERA21_AI_RULES_JSON to a merged local rules and team catalog"]
fn supplied_catalog_computer_uses_charged_weapons_on_strategy_visits() {
    let path = std::env::var_os("RERA21_AI_RULES_JSON").unwrap();
    let mut sections: Sections = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    for id in [
        "LightningStormSpecial",
        "NukeSpecial",
        "PsychicDominatorSpecial",
        "GeneticConverterSpecial",
    ] {
        let entries = sections.get_mut(id).unwrap();
        entries
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case("RechargeTime"))
            .unwrap()
            .1 = "0.04".into();
    }
    let rules = Rules::new(&sections);
    for (country, yard, host, effect) in [
        ("Americans", "GACNST", "GAWEAT", "storm"),
        ("Russians", "NACNST", "NAMISL", "nuke"),
        ("YuriCountry", "YACNST", "YAPPET", "dominator"),
        ("YuriCountry", "YACNST", "YAGNTC", "mutate"),
    ] {
        for level in 1..=3 {
            let mut meta = HashMap::new();
            let mut units = Vec::new();
            for (side, id, name, x, y) in [
                (0, 1, "GACNST", 52, 52),
                (1, 2, yard, 9, 9),
                (1, 3, host, 16, 16),
                (1, 4, "NANRCT", 14, 10),
                (0, 5, "E1", 47, 48),
                (0, 6, "E1", 48, 48),
            ] {
                let t = rules.get(name).unwrap();
                meta.insert(
                    id,
                    UnitMeta {
                        type_id: Some(t.id.clone()),
                        max_hp: Some(t.strength),
                        sight: Some(t.sight),
                    },
                );
                units.push(Unit {
                    id,
                    side,
                    x,
                    y,
                    hp: t.strength,
                    kind: t.kind,
                });
            }
            let mut b = Battle::new(64, 64, units, vec![false; 64 * 64]);
            b.seed_scenario(31);
            assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
            b.set_base_ai(true);
            for id in 1..=6 {
                let t = rules.get(meta[&id].type_id.as_deref().unwrap()).unwrap();
                if t.kind == KIND_BUILDING {
                    let (w, h) = techno_foundation(t);
                    assert!(b.reserve_structure(id, w, h));
                }
                let _ = configure_techno(&mut b, id, t);
            }
            let mut ai = Opponent::for_side(100_000, 1, level);
            ai.set_country(country);
            ai.bind_rules(&rules);
            let mut next = 7;
            let mut share = StrategyShare::default();
            let mut powers = crate::battle::support::Support::new(Some(&sections), 0);
            powers.sync_grid(&b, &meta, |_| true);
            let mut ready = None;
            let mut launch = None;
            for _ in 0..330 {
                b.tick();
                Opponent::prepare_strategy_share(&mut share, &b);
                ai.tick_with_share(
                    &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next),
                    0,
                    &share,
                    &mut powers,
                );
                if let Some(shots) = powers.effect_views() {
                    let shot = shots.iter().find(|s| s.side == 1).unwrap();
                    assert!(ai.threat.is_strategy_tick(b.tick_count()));
                    assert_eq!(shot.kind, effect);
                    assert!(shot.x >= 46 && shot.y >= 46);
                    launch = Some((b.tick_count(), shot.x, shot.y));
                    break;
                }
                powers.sync_grid(&b, &meta, |side| side != 1 || ai.grid_online());
                powers.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
                let mut keys = Vec::new();
                powers.ready_keys(1, &mut keys);
                if !keys.is_empty() {
                    ready.get_or_insert(b.tick_count());
                }
            }
            eprintln!(
                "country={country} level={level} host={host} ready={ready:?} launch={launch:?}"
            );
            assert_eq!(ready, Some(36));
            assert!(launch.is_some(), "{host} level {level}");
        }
    }
}
