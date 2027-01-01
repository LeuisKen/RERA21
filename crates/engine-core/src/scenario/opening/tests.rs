use super::*;
use rera21_match::mission::Sections;
use std::collections::{HashMap, HashSet};

pub(crate) fn place_escorts<'a>(
    plan: &mut OpeningPlan,
    rules: &'a Rules,
    active: &[(usize, Seat)],
    origins: &[(i32, i32)],
    last: i32,
    seed: u32,
    mut claim: impl FnMut(i32, i32) -> bool,
) -> Vec<Vec<rera21_match::battle::Escort<'a>>> {
    let countries = resolved_country_ids(active);
    let mut forces = plan.starting_forces(rules, &countries, seed);
    let mut out = vec![Vec::new(); active.len()];
    for (i, &origin) in origins.iter().enumerate() {
        assert_eq!(forces.place_base(origin, last, |_, _| true), Some(origin));
        let left = forces.deploy(i, origin, last, |_, x, y| claim(x, y), |e| out[i].push(e));
        plan.remainders.push(left);
    }
    out
}

fn sample_sections() -> Sections {
    let mut sections = Sections::new();
    sections.insert(
        "Countries".into(),
        vec![
            ("0".into(), "Americans".into()),
            ("1".into(), "Russians".into()),
        ],
    );
    sections.insert(
        "Americans".into(),
        vec![
            ("Multiplay".into(), "yes".into()),
            ("Side".into(), "GDI".into()),
        ],
    );
    sections.insert(
        "Russians".into(),
        vec![
            ("Multiplay".into(), "yes".into()),
            ("Side".into(), "Nod".into()),
        ],
    );
    sections.insert(
        "InfantryTypes".into(),
        vec![("0".into(), "E1".into()), ("1".into(), "E2".into())],
    );
    sections.insert(
        "VehicleTypes".into(),
        vec![
            ("0".into(), "MTNK".into()),
            ("1".into(), "HTNK".into()),
            ("2".into(), "AMCV".into()),
        ],
    );
    sections.insert(
        "General".into(),
        vec![("BaseUnit".into(), "AMCV,SMCV,PCV".into())],
    );
    sections.insert(
        "MultiplayerDialogSettings".into(),
        vec![
            ("TechLevel".into(), "10".into()),
            ("UnitCount".into(), "10".into()),
        ],
    );
    for (id, cost, owner, strength) in [
        ("E1", "200", "Americans", "125"),
        ("E2", "100", "Russians", "125"),
        ("MTNK", "700", "Americans", "300"),
        ("HTNK", "900", "Russians", "400"),
        ("AMCV", "3000", "Americans", "1000"),
    ] {
        sections.insert(
            id.into(),
            vec![
                ("Cost".into(), cost.into()),
                ("TechLevel".into(), "1".into()),
                ("Owner".into(), owner.into()),
                ("Strength".into(), strength.into()),
            ],
        );
    }
    sections
}

#[test]
fn setup_budget_is_not_capped_again_during_placement() {
    let mut setup = Setup {
        credits: 600_000,
        unit_count: 512,
        ..Setup::default()
    };
    setup.rows[0].color = 1;
    let seats = [(0, setup.rows[0]), (1, setup.rows[1])];
    let plan = plan_opening(&Rules::new(&sample_sections()), &setup, "map", &seats).unwrap();
    assert_eq!(plan.budget.credits, 600_000);
    assert_eq!(plan.budget.unit_count, 512);
    assert_eq!(plan.seats[0].color, 1);
    assert_eq!(plan.seats[1].color, 0);
}

#[test]
fn lan_plan_gives_each_player_a_distinct_color() {
    let rules = Rules::new(&sample_sections());
    let mut setup = Setup {
        lan_humans: 0b101,
        ..Setup::default()
    };
    setup.rows[2].color = crate::seat_color::RANDOM_COLOR;
    let active = [0, 1, 2].map(|row| (row, setup.rows[row]));
    let plan = plan_opening(&rules, &setup, "map", &active).unwrap();
    let seats: Vec<_> = plan
        .seats
        .iter()
        .map(|s| (s.side, s.cpu, s.color))
        .collect();
    assert_eq!(seats, [(0, 0, 0), (1, 2, 1), (4, 0, 2)]);
}

#[test]
fn opening_ten_uses_the_shared_cost_pool_for_each_country() {
    let sections = sample_sections();
    let rules = Rules::new(&sections);
    for (countries, budget, expected) in [
        ([0, 0], 4500, [(5, 5), (5, 5)]),
        ([0, 4], 4750, [(5, 7), (4, 12)]),
        ([4, 4], 5000, [(4, 14), (4, 14)]),
    ] {
        let mut setup = Setup::default();
        setup.rows[0].country = countries[0];
        setup.rows[1].country = countries[1];
        let seats = [(0, setup.rows[0]), (1, setup.rows[1])];
        let origins = [(12, 12), (42, 42)];
        let mut cells = HashSet::from(origins);
        let mut plan = plan_opening(&rules, &setup, "map", &seats).unwrap();
        let placed = place_escorts(&mut plan, &rules, &seats, &origins, 60, 42, |x, y| {
            cells.insert((x, y))
        });
        assert_eq!(
            plan.starting_forces(&rules, &resolved_country_ids(&seats), 42)
                .budget(),
            budget
        );
        assert_eq!(plan.remainders, [0, 0]);
        for (index, seat) in placed.iter().enumerate() {
            let tanks = seat.iter().take_while(|p| p.kind == 1).count();
            assert_eq!((tanks, seat.len() - tanks), expected[index]);
            let (tank, foot) = if countries[index] == 0 {
                ("MTNK", "E1")
            } else {
                ("HTNK", "E2")
            };
            assert!(seat[..tanks].iter().all(|p| p.type_id == tank));
            assert!(seat[tanks..].iter().all(|p| p.type_id == foot));
            let mut groups = HashMap::<(i32, i32), HashSet<u8>>::new();
            for p in &seat[tanks..] {
                let spot = p.spot.unwrap();
                assert!(matches!(spot, 2..=4));
                assert!(groups.entry((p.x, p.y)).or_default().insert(spot));
            }
            assert!(groups.values().all(|spots| spots.len() <= 3));
            assert!(seat.iter().all(|p| {
                let (x, y) = origins[index];
                (3..=5).contains(&(p.x - x).abs().max((p.y - y).abs()))
            }));
        }
    }
}

#[test]
fn opening_one_free_cell_holds_three_soldiers_then_refunds_the_remainder() {
    let mut sections = sample_sections();
    sections.remove("VehicleTypes");
    let setup = Setup::default();
    let mut open = true;
    let rules = Rules::new(&sections);
    let mut plan = plan_opening(&rules, &setup, "map", &[(0, setup.rows[0])]).unwrap();
    let placed = place_escorts(
        &mut plan,
        &rules,
        &[(0, setup.rows[0])],
        &[(8, 8)],
        24,
        7,
        |x, y| (x, y) == (8, 4) && std::mem::take(&mut open),
    );
    assert_eq!(placed[0].len(), 3);
    assert!(
        placed[0]
            .iter()
            .all(|p| p.type_id == "E1" && (p.x, p.y) == (8, 4))
    );
    assert_eq!(plan.remainders, [1400]);
}

#[test]
fn stock_escorts_reject_fixed_three_tank_seven_infantry() {
    let sections = sample_sections();
    let mut setup = Setup {
        unit_count: 10,
        ..Setup::default()
    };
    setup.rows[0].country = 0;
    setup.rows[0].start = 1;
    setup.rows[1].cpu = 2;
    setup.rows[1].country = 4;
    setup.rows[1].start = 2;
    setup.rows[1].team = 2;
    let active = vec![(0, setup.rows[0]), (1, setup.rows[1])];
    let origins = [(8, 8), (20, 20)];
    let mut occupied = HashSet::new();
    occupied.insert((8, 8));
    occupied.insert((20, 20));
    let rules = Rules::new(&sections);
    let mut plan = plan_opening(&rules, &setup, "map", &active).expect("escorts");
    let placed = place_escorts(&mut plan, &rules, &active, &origins, 40, 42, |x, y| {
        occupied.insert((x, y))
    });

    assert_eq!(placed.len(), 2);
    for seat in &placed {
        let tanks = seat.iter().filter(|p| p.kind == 1).count();
        let infantry = seat.iter().filter(|p| p.kind == 0).count();
        assert!(
            !(tanks == 3 && infantry == 7),
            "fixed 3 vehicle / 7 infantry mix must not return"
        );
        for p in seat {
            assert_ne!(p.type_id, "AMCV");
            assert_ne!((p.x, p.y), (8, 8));
            assert_ne!((p.x, p.y), (20, 20));
        }
    }
    let total: usize = placed.iter().map(Vec::len).sum();
    assert!(total > 0, "unit_count 10 should spawn escorts");
    assert_eq!(plan.remainders.len(), 2);
}

#[test]
fn classic_zero_unit_count_yields_no_escorts() {
    let sections = sample_sections();
    let mut setup = Setup {
        unit_count: 0,
        ..Setup::default()
    };
    setup.rows[1].cpu = 1;
    setup.rows[1].team = 2;
    setup.rows[0].start = 1;
    setup.rows[1].start = 2;
    let active = vec![(0, setup.rows[0]), (1, setup.rows[1])];
    let origins = [(4, 4), (12, 12)];
    let mut occupied = HashSet::new();
    occupied.insert((4, 4));
    occupied.insert((12, 12));
    let rules = Rules::new(&sections);
    let mut plan = plan_opening(&rules, &setup, "map", &active).expect("zero");
    let placed = place_escorts(&mut plan, &rules, &active, &origins, 24, 7, |x, y| {
        occupied.insert((x, y))
    });

    assert!(placed.iter().all(|s| s.is_empty()));
}

#[test]
fn tiny_map_placement_stays_in_bounds() {
    let sections = sample_sections();
    let mut setup = Setup {
        unit_count: 4,
        ..Setup::default()
    };
    setup.rows[1].cpu = 1;
    setup.rows[1].team = 2;
    setup.rows[0].country = 0;
    setup.rows[1].country = 4;
    setup.rows[0].start = 1;
    setup.rows[1].start = 2;
    let active = vec![(0, setup.rows[0]), (1, setup.rows[1])];
    let origins = [(2, 2), (5, 5)];
    let map_last = 8;
    let mut occupied = HashSet::new();
    occupied.insert((2, 2));
    occupied.insert((5, 5));
    let rules = Rules::new(&sections);
    let mut plan = plan_opening(&rules, &setup, "tiny", &active).expect("tiny");
    let placed = place_escorts(
        &mut plan,
        &rules,
        &active,
        &origins,
        map_last,
        99,
        |x, y| {
            if !(1..=map_last).contains(&x) || !(1..=map_last).contains(&y) {
                return false;
            }
            occupied.insert((x, y))
        },
    );
    for seat in &placed {
        for p in seat {
            assert!(
                (1..=map_last).contains(&p.x) && (1..=map_last).contains(&p.y),
                "oob {},{}",
                p.x,
                p.y
            );
        }
    }
}

#[test]
fn resolved_countries_drive_budget_owners_not_seat_row() {
    let sections = sample_sections();
    let mut setup = Setup {
        unit_count: 4,
        ..Setup::default()
    };
    // Row 1 would have been forced to country 1 under seat_row % 10; use Russia (4).
    setup.rows[0].country = 0;
    setup.rows[0].start = 1;
    setup.rows[1].cpu = 2;
    setup.rows[1].country = 4;
    setup.rows[1].start = 2;
    setup.rows[1].team = 2;
    let active = vec![(0, setup.rows[0]), (1, setup.rows[1])];
    let ids = resolved_country_ids(&active);
    assert_eq!(ids[0], "Americans");
    assert_eq!(ids[1], "Russians");
    let plan = plan_opening(&Rules::new(&sections), &setup, "map", &active).expect("plan");
    assert_eq!(plan.seats[1].country, 4);
    let rules = Rules::new(&sections);
    let mut forces = plan.starting_forces(&rules, &ids, 1);
    let mut ids = Vec::new();
    forces.deploy(
        1,
        (10, 10),
        30,
        |_, x, y| (x, y) != (10, 10),
        |e| ids.push(e.type_id),
    );
    assert!(ids.contains(&"HTNK") && ids.contains(&"E2"));
}

#[test]
fn base_vehicle_uses_country_ownership_and_never_defaults_to_an_opponent() {
    let mut sections = sample_sections();
    sections
        .get_mut("Countries")
        .unwrap()
        .push(("2".into(), "Local".into()));
    sections.insert(
        "Local".into(),
        vec![
            ("ParentCountry".into(), "Americans".into()),
            ("Side".into(), "GDI".into()),
        ],
    );
    let rules = Rules::new(&sections);
    let setup = Setup::default();
    let plan = plan_opening(&rules, &setup, "map", &[(0, setup.rows[0])]).unwrap();
    let forces = plan.starting_forces(&rules, &["Local", "Russians", "Unknown"], 7);
    assert_eq!(forces.base_unit(&rules, 0), Some("AMCV"));
    for i in 1..=3 {
        assert_eq!(forces.base_unit(&rules, i), None);
    }
}

#[test]
fn mixed_force_shares_the_draw_stream_through_the_final_check() {
    let rules = Rules::new(&sample_sections());
    let mut setup = Setup::default();
    setup.rows[1].country = 4;
    let seats = [(0, setup.rows[0]), (1, setup.rows[1])];
    let plan = plan_opening(&rules, &setup, "map", &seats).unwrap();
    let mut forces = plan.starting_forces(&rules, &resolved_country_ids(&seats), 43);
    let origins = [(20, 20), (60, 60)];
    let mut occupied = HashSet::from(origins);
    let mut units = vec![];
    for (i, origin) in origins.into_iter().enumerate() {
        assert_eq!(forces.place_base(origin, 90, |_, _| true), Some(origin));
        let refund = forces.deploy(
            i,
            origin,
            90,
            |_, x, y| occupied.insert((x, y)),
            |e| units.push((e.x - origin.0, e.y - origin.1, e.spot)),
        );
        assert_eq!(refund, 0);
    }
    assert_eq!(units.len(), 28);
    assert_eq!(
        units[..12],
        [
            (-4, -4, None),
            (4, 0, None),
            (-4, 4, None),
            (-4, 0, None),
            (4, 4, None),
            (0, 4, Some(3)),
            (0, -4, Some(2)),
            (0, -4, Some(3)),
            (0, -4, Some(4)),
            (4, -4, Some(4)),
            (4, -4, Some(2)),
            (0, 4, Some(2))
        ]
    );
    assert_eq!(forces.finish(1..31).unwrap().check(), 7080);
}
