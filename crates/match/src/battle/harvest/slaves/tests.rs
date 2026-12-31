use super::*;
use crate::battle::harvest::Harvest;
use crate::rules::Sections;
use rera21_sim::battle::{MOBILITY_LAND, SIDE_ENEMY};

fn mobile_depot(side: u8, produced: bool) -> (Battle, Rules, HashMap<u32, UnitMeta>, Harvest) {
    let rules = Rules::new(&Sections::from([
        (
            "General".into(),
            vec![
                ("SlaveMinerShortScan".into(), "3".into()),
                ("SlaveMinerLongScan".into(), "20".into()),
                ("SlaveMinerKickFrameDelay".into(), "1".into()),
            ],
        ),
        ("VehicleTypes".into(), vec![("0".into(), "CARRIER".into())]),
        ("BuildingTypes".into(), vec![("0".into(), "DEPOT".into())]),
        ("InfantryTypes".into(), vec![("0".into(), "CREW".into())]),
        (
            "CARRIER".into(),
            vec![
                ("Strength".into(), "500".into()),
                ("DeploysInto".into(), "DEPOT".into()),
                ("Enslaves".into(), "CREW".into()),
                ("SlavesNumber".into(), "2".into()),
                ("ResourceGatherer".into(), "yes".into()),
            ],
        ),
        (
            "DEPOT".into(),
            vec![
                ("Strength".into(), "500".into()),
                ("UndeploysInto".into(), "CARRIER".into()),
                ("Enslaves".into(), "CREW".into()),
                ("SlavesNumber".into(), "2".into()),
                ("Foundation".into(), "2x2".into()),
            ],
        ),
        (
            "CREW".into(),
            vec![
                ("Strength".into(), "50".into()),
                ("Speed".into(), "4".into()),
                ("Storage".into(), "4".into()),
                ("HarvestRate".into(), "3".into()),
                (
                    "Locomotor".into(),
                    "{4A582744-9839-11d1-B709-00A024DDAFD1}".into(),
                ),
            ],
        ),
    ]));
    let factory = Unit {
        id: 4,
        side,
        kind: KIND_BASE,
        x: 1,
        y: 1,
        hp: 1000,
    };
    let mut b = Battle::new(26, 12, vec![factory], vec![false; 26 * 12]);
    b.set_campaign(true);
    assert!(b.reserve_structure(4, 5, 3));
    assert!(b.set_factory_apron(4));
    let truck = Unit {
        id: 9,
        side,
        kind: KIND_TANK,
        x: 3,
        y: 2,
        hp: 500,
    };
    if produced {
        assert!(b.spawn_factory_vehicle(truck, MOBILITY_LAND, 4, 5, 8, None));
    } else {
        assert!(b.reinforce(Unit { x: 7, ..truck }));
    }
    let meta = HashMap::from([(
        9,
        UnitMeta {
            type_id: Some("CARRIER".into()),
            ..Default::default()
        },
    )]);
    (b, rules, meta, Harvest::new(&[[18, 5, 400]]))
}

#[test]
fn crew_search_starts_only_after_delivery_and_uses_vehicle_identity() {
    for side in [SIDE_PLAYER, SIDE_ENEMY] {
        let (mut b, rules, meta, mut harvest) = mobile_depot(side, true);
        let mut requested = false;
        for _ in 0..256 {
            harvest.tick(&mut b, &rules, &meta);
            let master = &harvest.slaves.masters[&9];
            if b.awaiting_factory_exit(9) {
                assert_eq!(b.factory_delivery(4).unwrap().0, 9);
                assert!(master.pending_hunt);
                assert!(master.parking.is_none());
            } else if let Some(target) = master.parking {
                assert!(!master.pending_hunt);
                assert!(chebyshev(target.0, target.1, 18, 5) <= 3);
                requested = true;
                break;
            }
            b.tick();
        }
        assert!(requested);
    }
}

#[test]
fn guard_wake_moves_to_the_field_instead_of_unfolding_at_the_stop() {
    let (mut b, rules, meta, _) = mobile_depot(SIDE_PLAYER, false);
    let mut harvest = Harvest::new(&[[9, 2, 40]]);
    assert!(b.can_unfold(SIDE_PLAYER, 9, 2, 2));
    harvest.tick(&mut b, &rules, &meta);
    assert!(harvest.slaves.masters[&9].parking.is_none());
    b.tick();
    harvest.tick(&mut b, &rules, &meta);
    let master = &harvest.slaves.masters[&9];
    assert!(!master.morph_ready);
    let (x, y) = master
        .parking
        .expect("guard must seek a legal parking cell");
    assert!(chebyshev(x, y, 9, 2) < 3);
}

#[test]
fn only_human_factory_missions_require_explored_ore() {
    for (side, revealed, expected) in [
        (SIDE_PLAYER, false, false),
        (SIDE_PLAYER, true, true),
        (SIDE_ENEMY, false, true),
    ] {
        let (mut b, rules, mut meta, mut harvest) = mobile_depot(side, true);
        let mut sight = VisionState::new(26, 12);
        if revealed {
            sight.reveal_building(18, 5, 1, 1, 1);
        }
        assert_eq!(sight.is_explored(18, 5), revealed);
        let mut next_id = 10;
        let mut income = [0; 256];
        for _ in 0..256 {
            harvest.tick_with_slaves(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                super::super::OreIncome {
                    sides: &mut income,
                    mission: None,
                },
                Some(&sight),
            );
            // The door may close before the final exit stride is complete.
            if !harvest.slaves.masters[&9].pending_hunt {
                break;
            }
            b.tick();
        }
        assert!(!b.awaiting_factory_exit(9));
        assert!(!harvest.slaves.masters[&9].pending_hunt);
        assert_eq!(
            harvest.slaves.masters[&9].parking.is_some(),
            expected,
            "{side} {revealed}"
        );
    }
}

#[test]
fn factory_search_cancellation_and_map_guard_do_not_claim_distant_ore() {
    for produced in [false, true] {
        let (mut b, rules, meta, mut harvest) = mobile_depot(SIDE_PLAYER, produced);
        harvest.tick(&mut b, &rules, &meta);
        if produced {
            harvest.interrupt_ordered(&[9], b.tick_count());
        }
        for _ in 0..128 {
            b.tick();
            harvest.tick(&mut b, &rules, &meta);
            let master = &harvest.slaves.masters[&9];
            assert!(!master.pending_hunt && master.parking.is_none() && !master.morph_ready);
        }
        assert!(!b.awaiting_factory_exit(9));
    }
}

#[test]
fn parking_search_does_not_straddle_the_occupied_start_cell() {
    let truck = Unit {
        id: 1,
        side: SIDE_ENEMY,
        kind: KIND_TANK,
        x: 8,
        y: 8,
        hp: 500,
    };
    let mut b = Battle::new(16, 16, vec![truck], vec![false; 256]);
    let mut ore = Vec::new();
    for x in 7..=12 {
        for y in 8..=12 {
            if x + y >= 18 {
                ore.push([x, y, 10]);
            }
        }
    }
    let field = OreField::from_start(&ore);
    assert_eq!(
        parking_cell(&mut b, &field, &truck, (9, 9), (2, 2), 4),
        Some((9, 6))
    );
}

#[test]
fn placed_area_guard_searches_on_the_first_visit_while_guard_waits() {
    for area in [true, false] {
        let (mut b, mut rules, meta, mut harvest) = mobile_depot(SIDE_ENEMY, false);
        rules.general.slave_miner.kick_frame_delay = 150;
        if area {
            b.scenario_area_guard(9);
        }
        b.tick();
        harvest.tick(&mut b, &rules, &meta);
        let master = &harvest.slaves.masters[&9];
        assert_eq!(master.parking.is_some(), area);
        assert!(!master.morph_ready);
    }
}

#[test]
fn campaign_crew_drives_deploys_and_pays_the_master_house() {
    use crate::battle::factory::Factory;
    use crate::battle::harvest::OreIncome;
    use crate::mission::Mission;
    let (mut b, rules, mut meta, mut harvest) = mobile_depot(SIDE_ENEMY, false);
    let map = serde_json::from_value(serde_json::json!({
        "Houses": [["0","Mine"],["1","Other"]],
        "Mine": [["Credits","1"]],
        "Other": [["Credits","2"]]
    }))
    .unwrap();
    let mut mission = Mission::new(&map);
    mission.bind_battle_owner(&mut b, 9, "Mine");
    let mut sides = [0; 256];
    let mut next = 10;
    let mut factory = Factory::default();
    for _ in 0..900 {
        b.tick();
        crate::battle::deploy::finish_unfolds(&mut b, &rules, &mut factory, &mut meta);
        harvest.tick_with_slaves(
            &mut b,
            &rules,
            &mut meta,
            &mut next,
            OreIncome {
                sides: &mut sides,
                mission: Some(&mut mission),
            },
            None,
        );
        harvest.flush_crew_morphs(&mut b, &rules, &mut factory, &mut meta);
        if mission.plans[0].credits > 100 {
            break;
        }
    }
    let master = unit_by_sorted_id(b.units(), 9).unwrap();
    assert!(master.x > 7);
    assert_eq!(master.kind, KIND_BASE);
    assert_eq!(harvest.slaves.masters[&9].nodes.len(), 2);
    assert_eq!(mission.plans[1].credits, 200);
    assert!(mission.plans[0].credits > 100);
    assert_eq!(sides, [0; 256]);
}

const DEPOT: u32 = 1;
/// A building of the other side, far away.
const OTHER: u32 = 2;
/// The first worker that the depot sends out.
const WORKER: u32 = 3;
const RATE: u32 = 40;

/// A finished 2x2 depot at (12, 12) on an empty mission map.
struct Yard {
    b: Battle,
    rules: Rules,
    meta: HashMap<u32, UnitMeta>,
    harvest: Harvest,
    next_id: u32,
}

impl Yard {
    fn new(places: &str, ore: &[[i32; 4]]) -> Self {
        let keys = |list: &[(&str, &str)]| {
            list.iter()
                .map(|&(k, v)| (k.to_owned(), v.to_owned()))
                .collect::<Vec<_>>()
        };
        let crew = [("Enslaves", "CREW"), ("SlavesNumber", places)];
        let timing = [("SlaveReloadRate", "25"), ("SlaveRegenRate", "60")];
        let rules = Rules::new(&Sections::from([
            (
                "General".into(),
                keys(&[
                    ("SlaveMinerShortScan", "4"),
                    ("SlaveMinerSlaveScan", "7"),
                    ("SlaveMinerLongScan", "12"),
                    ("SlaveMinerKickFrameDelay", "150"),
                    ("SlaveMinerScanCorrection", "3"),
                ]),
            ),
            ("VehicleTypes".into(), keys(&[("0", "CARRIER")])),
            ("BuildingTypes".into(), keys(&[("0", "DEPOT")])),
            ("InfantryTypes".into(), keys(&[("0", "CREW")])),
            (
                "CARRIER".into(),
                keys(&[
                    ("Strength", "500"),
                    ("Speed", "8"),
                    ("DeploysInto", "DEPOT"),
                    crew[0],
                    crew[1],
                ]),
            ),
            (
                "DEPOT".into(),
                keys(&[
                    ("Strength", "500"),
                    ("UndeploysInto", "CARRIER"),
                    ("Foundation", "2x2"),
                    crew[0],
                    crew[1],
                    timing[0],
                    timing[1],
                ]),
            ),
            (
                "CREW".into(),
                keys(&[
                    ("Strength", "50"),
                    ("Speed", "4"),
                    ("Storage", "4"),
                    ("HarvestRate", &RATE.to_string()),
                    ("Locomotor", "{4A582744-9839-11d1-B709-00A024DDAFD1}"),
                ]),
            ),
        ]));
        let depot = Unit {
            id: DEPOT,
            side: SIDE_PLAYER,
            kind: KIND_BASE,
            x: 12,
            y: 12,
            hp: 500,
        };
        let enemy = Unit {
            id: OTHER,
            side: SIDE_ENEMY,
            x: 27,
            y: 27,
            ..depot
        };
        let mut b = Battle::new(30, 30, vec![depot, enemy], vec![false; 900]);
        b.set_campaign(true);
        b.set_economy(1000);
        assert!(b.reserve_structure(DEPOT, 2, 2));
        // Its type has no weapon. An unbound building has a default one.
        configure_techno(&mut b, DEPOT, rules.get("DEPOT").unwrap());
        let meta = HashMap::from([(
            DEPOT,
            UnitMeta {
                type_id: Some("DEPOT".into()),
                ..Default::default()
            },
        )]);
        let mut harvest = Harvest::new(&[]);
        harvest.set_growth_flags(false, false);
        harvest.set_map_ore(ore);
        Self {
            b,
            rules,
            meta,
            harvest,
            next_id: WORKER,
        }
    }

    fn step(&mut self, sight: Option<&VisionState>) {
        self.step_with(sight, &mut [0; 256]);
    }

    fn step_with(&mut self, sight: Option<&VisionState>, sides: &mut [u32; 256]) {
        let mut factory = crate::battle::factory::Factory::default();
        self.b.tick();
        crate::battle::deploy::finish_unfolds(
            &mut self.b,
            &self.rules,
            &mut factory,
            &mut self.meta,
        );
        self.harvest.tick_with_slaves(
            &mut self.b,
            &self.rules,
            &mut self.meta,
            &mut self.next_id,
            super::super::OreIncome {
                sides,
                mission: None,
            },
            sight,
        );
        self.harvest
            .flush_crew_morphs(&mut self.b, &self.rules, &mut factory, &mut self.meta);
    }

    fn master(&self) -> &Master {
        &self.harvest.slaves.masters[&DEPOT]
    }

    /// Run until the condition holds and return that tick.
    fn until(&mut self, limit: u32, done: impl Fn(&Self) -> bool) -> u32 {
        for _ in 0..limit {
            self.step(None);
            if done(self) {
                return self.b.tick_count();
            }
        }
        panic!("not reached in {limit} ticks: {:?}", self.master().nodes);
    }
}

#[test]
fn a_load_takes_one_harvest_rate_less_than_its_bales() {
    let mut yard = Yard::new("1", &[[16, 13, 11, 25]]);
    let credits = yard.b.credits();
    let bales: Vec<u32> = (1..=4)
        .map(|n| yard.until(400, |y| y.master().nodes[0].cargo() == n))
        .collect();
    // A visit during the last stride can start the mission twice, so the
    // second bale may come early.
    assert!(bales[1] - bales[0] <= RATE);
    assert_eq!([bales[2] - bales[1], bales[3] - bales[2]], [RATE; 2]);
    // The next visit sends the worker home. It does not dig a fifth time.
    let left = yard.until(VISIT, |y| y.master().nodes[0].phase == Phase::Returning);
    assert!(left - bales[3] <= VISIT);
    assert_eq!(yard.harvest.field.stock((16, 13)), 8);
    yard.until(200, |y| y.b.credits() > credits);
    assert_eq!(yard.b.credits() - credits, 4 * yard.rules.ore_value);
    let stored = yard.b.tick_count();
    let out = yard.until(60, |y| y.master().nodes[0].afield().is_some());
    assert_eq!(out - stored, 25u32.next_multiple_of(VISIT));
}

#[test]
fn every_load_opens_the_vents_of_the_depot() {
    let sections = |rows: &[(&str, &[(&str, &str)])]| -> crate::battle::MissionSections {
        rows.iter()
            .map(|(id, keys)| {
                let keys = keys.iter().map(|(k, v)| ((*k).into(), (*v).into()));
                ((*id).into(), keys.collect())
            })
            .collect()
    };
    let smoke = sections(&[
        (
            "DEPOT",
            &[
                ("RefinerySmokeParticleSystem", "Puffs"),
                ("RefinerySmokeOffsetOne", "-85,-85,220"),
                ("RefinerySmokeOffsetTwo", "95,90,220"),
            ],
        ),
        (
            "Puffs",
            &[
                ("BehavesLike", "Smoke"),
                ("HoldsWhat", "Puff"),
                ("SpawnFrames", "1"),
            ],
        ),
        ("Puff", &[("BehavesLike", "Smoke"), ("MaxEC", "80")]),
    ]);
    let mut yard = Yard::new("1", &[[16, 13, 11, 25]]);
    yard.harvest
        .read_smoke(None, Some(&smoke), std::iter::empty(), None);
    let credits = yard.b.credits();
    while yard.b.credits() == credits {
        assert_eq!(yard.harvest.smoke.outlets(), 0);
        yard.step(None);
    }
    assert_eq!(yard.harvest.smoke.outlets(), 2);
}

#[test]
fn a_worker_leaves_an_empty_cell_at_the_next_visit() {
    // Each cell gives one bale. Its last action clears it without a load.
    let ore = [[16, 13, 1, 25], [16, 14, 1, 25], [16, 15, 1, 25]];
    let mut yard = Yard::new("1", &ore);
    yard.until(400, |y| y.master().nodes[0].cargo() == 1);
    let first = yard.b.tick_count();
    let cleared = yard.until(2 * RATE, |y| y.harvest.field.stock((16, 13)) == 0);
    assert!(cleared - first <= RATE);
    let left = yard.until(2 * VISIT, |y| y.b.worker_move_active(WORKER, true));
    assert!(left - cleared <= 2 * VISIT, "{left} {cleared}");
}

#[test]
fn workers_share_a_cell_and_dig_where_they_stand() {
    let mut yard = Yard::new("3", &[[16, 13, 11, 25]]);
    yard.until(600, |y| y.master().nodes.iter().all(|n| n.cargo() > 0));
    let mut cells: Vec<_> = (WORKER..WORKER + 3)
        .map(|id| standing_cell(&yard.b, id))
        .collect();
    cells.dedup();
    assert_eq!(cells, [Some((16, 13))]);
}

#[test]
fn a_crew_without_ore_brings_home_what_it_has() {
    let mut yard = Yard::new("1", &[[16, 13, 2, 25], [27, 13, 11, 25]]);
    // The second field is out of reach for the worker, not for the depot.
    yard.rules.general.slave_miner.long_scan = 20;
    yard.rules.general.slave_miner.scan_correction = 40;
    let credits = yard.b.credits();
    yard.until(900, |y| y.b.credits() > credits);
    assert_eq!(yard.b.credits() - credits, 2 * yard.rules.ore_value);
    assert_eq!(yard.b.units()[0].kind, KIND_BASE);
}

#[test]
fn a_lost_worker_is_replaced_after_the_regeneration_time() {
    let mut yard = Yard::new("1", &[[16, 13, 11, 25]]);
    yard.until(400, |y| y.master().nodes[0].cargo() == 1);
    let lost = yard.master().nodes[0].unit.unwrap();
    yard.b.scenario_damage(16, 13, 1000);
    let from = yard.until(5, |y| y.master().nodes[0].unit.is_none());
    let to = yard.until(100, |y| y.master().nodes[0].unit.is_some());
    assert!((60..=60 + VISIT).contains(&(to - from)), "{from} {to}");
    let node = &yard.master().nodes[0];
    assert_ne!(node.unit, Some(lost));
    assert_eq!(node.cargo(), 0);
}

#[test]
fn a_miner_packs_up_without_ore_and_its_crew_comes_aboard() {
    let mut yard = Yard::new("2", &[[16, 13, 1, 25]]);
    let packed = yard.until(900, |y| y.b.units()[0].kind == KIND_TANK);
    assert_eq!(yard.harvest.field.stock((16, 13)), 0, "{packed}");
    yard.until(600, |y| {
        y.master().nodes.iter().all(|n| n.afield().is_none())
    });
    // Nobody leaves a vehicle.
    for _ in 0..100 {
        yard.step(None);
        assert!(yard.master().nodes.iter().all(|n| n.afield().is_none()));
    }
}

#[test]
fn a_deployed_miner_moves_when_its_short_scan_ends_before_the_ore() {
    // The centre of the depot is (13, 13). A range of 4 covers three rings.
    for (x, stays) in [(16, true), (17, false), (10, true), (9, false)] {
        let mut yard = Yard::new("1", &[[x, 13, 11, 25]]);
        yard.rules.general.slave_miner.scan_correction = 0;
        for _ in 0..30 {
            yard.step(None);
        }
        let master = yard.b.units()[0];
        assert_eq!(master.kind == KIND_BASE, stays, "{x}");
        // It drives to its new place and does not unfold where it stands.
        if !stays {
            assert_ne!(yard.until(200, |y| y.b.units()[0].kind == KIND_BASE), 0);
            assert_ne!((yard.b.units()[0].x, yard.b.units()[0].y), (12, 12));
        }
    }
}

#[test]
fn only_missions_limit_the_search_to_explored_ore() {
    let shroud = VisionState::new(30, 30);
    for (campaign, found) in [(true, false), (false, true)] {
        let mut yard = Yard::new("1", &[[16, 13, 11, 25]]);
        yard.b.set_campaign(campaign);
        let mut bound = false;
        for _ in 0..60 {
            yard.step(Some(&shroud));
            bound |= yard.master().nodes[0].phase == Phase::MovingToOre;
        }
        assert_eq!(bound, found, "{campaign}");
    }
}

#[test]
fn the_old_crew_works_for_the_new_owner_of_the_depot() {
    let mut yard = Yard::new("1", &[[16, 13, 200, 25]]);
    yard.until(400, |y| y.master().nodes[0].cargo() == 4);
    let credits = yard.b.credits();
    let worker = yard.master().nodes[0].unit.unwrap();
    assert_eq!(yard.b.scenario_transfer(&[DEPOT], SIDE_ENEMY), [DEPOT]);
    let mut sides = [0; 256];
    for _ in 0..400 {
        yard.step_with(None, &mut sides);
        if sides[usize::from(SIDE_ENEMY)] > 0 {
            break;
        }
    }
    // The load goes to the new owner. The worker rests inside and is not lost.
    assert_eq!(
        sides[usize::from(SIDE_ENEMY)],
        4 * yard.rules.ore_value,
        "{:?}",
        yard.master().nodes
    );
    assert_eq!(yard.b.credits(), credits);
    assert_eq!(yard.master().nodes[0].unit, Some(worker));
    assert!(yard.b.is_carried(worker));
    yard.until(60, |y| y.master().nodes[0].phase == Phase::MovingToOre);
    let u = unit_by_sorted_id(yard.b.units(), worker).unwrap();
    assert_eq!(u.side, SIDE_PLAYER);
}

#[test]
fn a_new_building_does_not_stop_the_crew() {
    let earned = |build: bool| {
        let mut yard = Yard::new("5", &[[16, 13, 200, 25], [16, 12, 200, 25]]);
        let start = yard.b.credits();
        yard.until(900, |y| {
            let door = y.b.depot_door(DEPOT);
            let crowd = y.master().nodes.iter().filter(|n| {
                n.afield()
                    .and_then(|id| unit_by_sorted_id(y.b.units(), id))
                    .is_some_and(|u| Some((u.x, u.y)) == door)
            });
            y.b.credits() > start && crowd.count() > 1
        });
        if build {
            assert!(yard.b.reserve_structure(OTHER, 2, 2));
        }
        for _ in 0..3000 {
            yard.step(None);
        }
        yard.b.credits() - start
    };
    let undisturbed = earned(false);
    assert!(undisturbed > 1000, "{undisturbed}");
    assert_eq!(earned(true), undisturbed);
}

#[test]
fn the_last_shot_at_a_depot_wins_the_workers_in_the_field() {
    use crate::battle::{BattleResponse, BattleSession, UnitDto};
    use rera21_sim::battle::{CombatVisualKind, SIDE_NEUTRAL};
    use serde_json::{Value, json};
    const TANK: u32 = 2;
    fn send(session: &mut BattleSession, request: Value) -> Vec<UnitDto> {
        match session.handle(&serde_json::to_vec(&request).unwrap()) {
            BattleResponse::State { units, .. } => units.to_vec(),
            other => panic!("{other:?}"),
        }
    }
    let crew = |units: &[UnitDto]| -> Vec<(u32, u8, (i32, i32))> {
        units
            .iter()
            .filter(|u| u.type_id.as_deref() == Some("CREW") && u.hp > 0)
            .map(|u| (u.id, u.side, (u.x, u.y)))
            .collect()
    };
    for (campaign, gunner) in [
        (false, SIDE_PLAYER),
        (true, SIDE_PLAYER),
        // The tank is gone when its shell lands.
        (true, SIDE_NEUTRAL),
    ] {
        let mut session = BattleSession::new();
        let mut units = send(
            &mut session,
            json!({
                "op": "start", "profileId": "yuri", "width": 26, "height": 26, "blocked": [],
                "campaign": campaign,
                "ore": [[16, 13, 2000], [15, 13, 2000]],
                "rules": {
                    "General": [["SlaveMinerShortScan", "8"], ["SlaveMinerSlaveScan", "14"]],
                    "InfantryTypes": [["0", "CREW"]],
                    "VehicleTypes": [["0", "TANK"]],
                    "BuildingTypes": [["0", "DEPOT"], ["1", "HUT"]],
                    "HUT": [["Strength", "300"]],
                    "CREW": [["Strength", "50"], ["Speed", "4"], ["Storage", "4"],
                             ["HarvestRate", "150"],
                             ["Locomotor", "{4A582744-9839-11d1-B709-00A024DDAFD1}"]],
                    "TANK": [["Strength", "300"], ["Sight", "10"], ["Primary", "Gun"]],
                    "DEPOT": [["Strength", "50"], ["Armor", "concrete"], ["Foundation", "2x2"],
                              ["Enslaves", "CREW"], ["SlavesNumber", "3"]],
                    "Gun": [["Damage", "200"], ["Range", "8"], ["ROF", "80"], ["Speed", "10"],
                            ["Projectile", "Shell"], ["Warhead", "Payload"]],
                    "Shell": [["Arcing", "yes"]],
                    "Payload": [["Verses", "0%,0%,0%,100%,100%,100%,100%,100%,100%,100%,100%"]]
                },
                "types": {"1": "DEPOT", "2": "TANK", "3": "HUT"},
                "foundations": {"1": [2, 2]},
                "units": [
                    {"id": 1, "side": 1, "kind": 2, "x": 12, "y": 12, "hp": 50},
                    {"id": 2, "side": 0, "kind": 1, "x": 6, "y": 12, "hp": 300},
                    {"id": 3, "side": 1, "kind": 2, "x": 24, "y": 24, "hp": 300}
                ]
            }),
        );
        let step = json!({"op": "step", "ticks": 1});
        for _ in 0..200 {
            units = send(&mut session, step.clone());
        }
        let before = crew(&units);
        assert_eq!(before.len(), 3, "{campaign}");
        assert!(before.iter().all(|&(_, side, _)| side == SIDE_ENEMY));
        send(
            &mut session,
            json!({"op": "attack", "ids": [TANK], "target": 1}),
        );
        let mut waited = 0;
        let sounds = loop {
            units = send(&mut session, step.clone());
            waited += 1;
            assert!(waited < 200, "{campaign}");
            let battle = session.battle.as_mut().unwrap();
            if gunner == SIDE_NEUTRAL && !battle.shots().is_empty() {
                battle.script_delete(SIDE_PLAYER, &[TANK]);
            }
            let sounds: Vec<_> = session
                .drain_combat_visuals()
                .filter(|(event, _)| event.kind == CombatVisualKind::WorkersFreed)
                .collect();
            if !units.iter().any(|u| u.id == 1) {
                break sounds;
            }
            assert!(sounds.is_empty());
        };
        let after = crew(&units);
        assert_eq!(after.len(), 3);
        for &(id, side, _) in &after {
            assert_eq!(side, gunner, "{campaign}");
            assert_eq!(session.cheer_age(id), Some(0));
        }
        // One sound for the whole crew, at one of the workers.
        assert_eq!(sounds.len(), 1);
        let at = (sounds[0].0.x, sounds[0].0.y);
        assert!(after.iter().any(|&(_, _, cell)| cell == at));
        // They stop work, and the player can use the ones that are theirs.
        if gunner == SIDE_PLAYER {
            let id = after[0].0;
            send(
                &mut session,
                json!({"op": "move", "ids": [id], "x": 3, "y": 20}),
            );
            for _ in 0..400 {
                units = send(&mut session, step.clone());
            }
            let place = crew(&units).into_iter().find(|row| row.0 == id);
            assert_eq!(place.unwrap().2, (3, 20));
        }
    }
}
