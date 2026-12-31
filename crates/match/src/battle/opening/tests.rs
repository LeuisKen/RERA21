use super::*;

#[test]
fn large_opening_keeps_all_colors_starts_and_credits() {
    let drafts = (0..96)
        .map(|side| SeatDraft {
            side,
            team: 0,
            cpu: u8::from(side != 0),
            country: 0,
            color: if side < 40 { side } else { 96 },
            start: if side < 40 { side + 1 } else { RANDOM_START },
        })
        .collect();
    let mp = MpDialog {
        money: 750_000,
        ..MpDialog::default()
    };
    let request = OpeningRequest {
        map: MapOverride::new("map", true),
        budget: OpeningBudget::from_mp(&mp),
        seats: drafts,
        country_count: 3,
        start_count: 96,
        color_count: 96,
        allow_pause: true,
    };
    let coords: Vec<_> = (0..96).map(|n| (n * 10, 0)).collect();
    let resolve = || plan_opening_at(&request, &coords, &mut Random::from_seed(19)).unwrap();
    let plan = resolve();
    assert_eq!(plan.budget.credits, 750_000);
    assert_eq!(plan.seats, resolve().seats);
    let mut colors: Vec<_> = plan.seats.iter().map(|s| s.color).collect();
    let mut starts: Vec<_> = plan.seats.iter().map(|s| s.start).collect();
    colors.sort_unstable();
    starts.sort_unstable();
    assert_eq!(colors, (0..96).collect::<Vec<u8>>());
    assert_eq!(starts, (1..=96).collect::<Vec<u8>>());
}

#[test]
fn resolve_seats_fills_random_and_rejects_no_hostile() {
    let drafts = [
        SeatDraft {
            side: 0,
            team: 1,
            cpu: 0,
            country: 0,
            color: 0,
            start: 1,
        },
        SeatDraft {
            side: 1,
            team: 1,
            cpu: 2,
            country: RANDOM_COUNTRY,
            color: 8,
            start: RANDOM_START,
        },
    ];
    let mut rng = Random::from_seed(9);
    // Same non-zero team → no hostile.
    assert_eq!(
        plan_opening(
            &OpeningRequest {
                map: MapOverride::new("map", true),
                budget: OpeningBudget::default(),
                seats: drafts.to_vec(),
                country_count: 5,
                start_count: 4,
                color_count: 8,
                allow_pause: true,
            },
            &mut rng
        )
        .err(),
        Some("no_hostile_seat")
    );

    let mut hostile = drafts;
    hostile[1].team = 2;
    let mut rng = Random::from_seed(9);
    let plan = plan_opening(
        &OpeningRequest {
            map: MapOverride::new("map", true),
            budget: OpeningBudget::default(),
            seats: hostile.to_vec(),
            country_count: 5,
            start_count: 4,
            color_count: 8,
            allow_pause: true,
        },
        &mut rng,
    )
    .unwrap();
    assert_eq!(plan.seats.len(), 2);
    assert!(plan.seats[1].country < 5);
    assert!(plan.seats[1].color < 8);
    assert!(plan.allow_pause);
}

#[test]
fn sync_pause_step_and_resume() {
    let mut sync = OpeningSync::default();
    assert!(sync.should_run());
    sync.pause();
    assert!(!sync.should_run());
    assert!(sync.request_step());
    assert!(sync.should_run());
    assert!(!sync.should_run());
    sync.resume();
    assert!(sync.should_run());
}

#[test]
fn budget_follows_the_dialog_settings() {
    let mp = MpDialog {
        money: 8_000,
        unit_count: 6,
        max_unit_count: 10,
        min_unit_count: 0,
        ..MpDialog::default()
    };
    let budget = OpeningBudget::from_mp(&mp);
    assert_eq!(budget.credits, 8_000);
    assert_eq!(budget.unit_count, 6);
}

#[test]
fn stock_budget_excludes_mcv_and_uses_combatant_mask() {
    use crate::rules::{Rules, Sections};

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
            ("1".into(), "AMCV".into()),
            ("2".into(), "HTNK".into()),
        ],
    );
    sections.insert(
        "General".into(),
        vec![("BaseUnit".into(), "AMCV,SMCV,PCV".into())],
    );
    sections.insert(
        "E1".into(),
        vec![
            ("Cost".into(), "200".into()),
            ("TechLevel".into(), "1".into()),
            ("Owner".into(), "Americans".into()),
            ("AllowedToStartInMultiplayer".into(), "yes".into()),
        ],
    );
    sections.insert(
        "E2".into(),
        vec![
            ("Cost".into(), "200".into()),
            ("TechLevel".into(), "1".into()),
            ("Owner".into(), "Russians".into()),
            ("AllowedToStartInMultiplayer".into(), "yes".into()),
        ],
    );
    sections.insert(
        "MTNK".into(),
        vec![
            ("Cost".into(), "800".into()),
            ("TechLevel".into(), "2".into()),
            ("Owner".into(), "Americans".into()),
            ("AllowedToStartInMultiplayer".into(), "yes".into()),
        ],
    );
    sections.insert(
        "HTNK".into(),
        vec![
            ("Cost".into(), "800".into()),
            ("TechLevel".into(), "2".into()),
            ("Owner".into(), "Russians".into()),
            ("AllowedToStartInMultiplayer".into(), "yes".into()),
        ],
    );
    sections.insert(
        "AMCV".into(),
        vec![
            ("Cost".into(), "3000".into()),
            ("TechLevel".into(), "1".into()),
            ("Owner".into(), "Americans".into()),
            ("AllowedToStartInMultiplayer".into(), "yes".into()),
        ],
    );
    let rules = Rules::new(&sections);
    let plan = OpeningPlan {
        map: MapOverride::new("m", true),
        budget: OpeningBudget {
            credits: 10_000,
            unit_count: 3,
        },
        seats: Vec::new(),
        remainders: Vec::new(),
        allow_pause: true,
        tech_level: Some(10),
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    };
    // owned land escorts: E1/E2/MTNK/HTNK (AMCV excluded). total=2000, n=4
    // average = (2 + 2000) / 4 = 500; ×3 = 1500
    assert_eq!(
        plan.starting_forces(&rules, &["Americans", "Russians"], 7)
            .budget(),
        1_500
    );
    let forces = plan.starting_forces(&rules, &["Americans", "Americans", "Russians"], 77);
    assert_eq!(forces.budget(), 1500);
    assert_eq!(forces.rosters.len(), 2);
    assert_eq!(forces.base_unit(&rules, 0), Some("AMCV"));
    assert_eq!(
        forces.rosters[0]
            .vehicles
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        ["MTNK"]
    );
}

#[test]
fn place_ring_accepts_origin_on_tiny_map() {
    let placed = search((2, 2), 5, 4, &mut ScenarioRng::new(1), |x, y, _| {
        x == 2 && y == 2
    });
    assert!(placed);
    let mut hits = 0u32;
    let ok = search((1, 1), 3, 4, &mut ScenarioRng::new(2), |x, y, _| {
        hits = hits.saturating_add(1);
        x == 0 && y == 0 // never: clamp keeps >= 1
    });
    assert!(!ok);
    assert!(hits > 0);
}

/// Synthetic starting-ownership corpus: Owner id bits only (no prod gates),
/// MultiplayPassive dropped from the shared mask, empty/`<none>`/`<random>`
/// set no combatant bits, BaseUnit excluded from the average.
fn starting_ownership_rules(alliance_passive: bool) -> crate::rules::Rules {
    use crate::rules::{Rules, Sections};

    let mut sections = Sections::new();
    sections.insert(
        "Countries".into(),
        vec![
            ("0".into(), "Americans".into()),
            ("1".into(), "Alliance".into()),
        ],
    );
    sections.insert(
        "Americans".into(),
        vec![
            ("Side".into(), "GDI".into()),
            ("Multiplay".into(), "yes".into()),
            ("MultiplayPassive".into(), "no".into()),
        ],
    );
    sections.insert(
        "Alliance".into(),
        vec![
            ("Side".into(), "GDI".into()),
            ("Multiplay".into(), "yes".into()),
            (
                "MultiplayPassive".into(),
                if alliance_passive { "yes" } else { "no" }.into(),
            ),
        ],
    );
    sections.insert(
        "InfantryTypes".into(),
        vec![
            ("0".into(), "I_ALIAS".into()),
            ("1".into(), "I_EXACT".into()),
            ("2".into(), "I_PARENT".into()),
            ("3".into(), "I_NONE".into()),
            ("4".into(), "I_RANDOM".into()),
        ],
    );
    sections.insert(
        "VehicleTypes".into(),
        vec![
            ("0".into(), "V_CASE".into()),
            ("1".into(), "V_PARENT".into()),
            ("2".into(), "V_UNKNOWN".into()),
            ("3".into(), "V_BASE".into()),
        ],
    );
    sections.insert("General".into(), vec![("BaseUnit".into(), "V_BASE".into())]);
    // Deliberately failing Required/Forbidden for the Owner country — stock
    // ownership must still admit these types.
    // I_ALIAS uses the country id (Name-alias Owner tokens need Country.Name,
    // which this crate does not expose — same cost / Owner bit as the corpus).
    for (id, owner, cost) in [
        ("V_CASE", "americans", "101"),
        ("V_PARENT", "Alliance", "901"),
        ("V_UNKNOWN", "Unknown", "10000"),
        ("V_BASE", "Americans", "10000"),
        ("I_ALIAS", "Americans", "200"),
        ("I_EXACT", "Americans", "302"),
        ("I_PARENT", "Alliance", "402"),
        ("I_NONE", "<none>", "10000"),
        ("I_RANDOM", "<random>", "10000"),
    ] {
        let (req, forb) = if owner.eq_ignore_ascii_case("Alliance") {
            ("Americans", "Alliance")
        } else {
            ("Alliance", "Americans")
        };
        sections.insert(
            id.into(),
            vec![
                ("Owner".into(), owner.into()),
                ("RequiredHouses".into(), req.into()),
                ("ForbiddenHouses".into(), forb.into()),
                ("TechLevel".into(), "1".into()),
                ("Cost".into(), cost.into()),
                ("AllowedToStartInMultiplayer".into(), "yes".into()),
            ],
        );
    }
    Rules::new(&sections)
}

#[test]
fn owner_mask_ignores_prod_gates_and_special_tokens() {
    let rules = starting_ownership_rules(false);
    let forces = StartingForces::new(&rules, &["Americans", "Alliance"], 10, 4, 42.into());
    let ids = |i: usize| {
        forces.rosters[i]
            .vehicles
            .iter()
            .chain(&forces.rosters[i].infantry)
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(0), ["V_CASE", "I_ALIAS", "I_EXACT"]);
    assert_eq!(ids(1), ["V_PARENT", "I_PARENT"]);

    // Empty Owner → no combatant bits (not "all multiplay").
    let mut sections = crate::rules::Sections::new();
    sections.insert("Countries".into(), vec![("0".into(), "Americans".into())]);
    sections.insert(
        "Americans".into(),
        vec![
            ("Side".into(), "GDI".into()),
            ("Multiplay".into(), "yes".into()),
        ],
    );
    sections.insert("InfantryTypes".into(), vec![("0".into(), "BARE".into())]);
    sections.insert(
        "BARE".into(),
        vec![
            ("Cost".into(), "50".into()),
            ("TechLevel".into(), "1".into()),
            ("AllowedToStartInMultiplayer".into(), "yes".into()),
        ],
    );
    let bare_rules = crate::rules::Rules::new(&sections);
    assert_eq!(
        StartingForces::new(&bare_rules, &["Americans"], 10, 1, 1.into()).budget(),
        0
    );
}

#[test]
fn high_country_indices_keep_their_own_escorts_in_both_modes() {
    let mut sections = crate::rules::Sections::new();
    let mut countries = Vec::new();
    for i in 0..20 {
        let id = format!("Country{i}");
        countries.push((i.to_string(), id.clone()));
        sections.insert(
            id,
            vec![
                ("Side".into(), "GDI".into()),
                ("Multiplay".into(), "yes".into()),
            ],
        );
    }
    sections.insert("Countries".into(), countries);
    sections.insert("InfantryTypes".into(), vec![("0".into(), "Scout".into())]);
    sections.insert(
        "Scout".into(),
        vec![
            ("Owner".into(), "Country19".into()),
            ("TechLevel".into(), "1".into()),
            ("Cost".into(), "100".into()),
            ("AllowedToStartInMultiplayer".into(), "yes".into()),
        ],
    );
    let rules = Rules::new(&sections);
    let plan = OpeningPlan {
        map: MapOverride::new("map", true),
        budget: OpeningBudget {
            credits: 10_000,
            unit_count: 4,
        },
        seats: Vec::new(),
        remainders: Vec::new(),
        allow_pause: true,
        tech_level: Some(10),
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    };
    assert_eq!(plan.starting_forces(&rules, &["Country15"], 7).budget(), 0);
    assert_eq!(
        plan.starting_forces(&rules, &["Country19", "Country15"], 7)
            .budget(),
        400
    );
    let mut count = 0;
    let mut forces = plan.starting_forces(&rules, &["Country19", "Country15"], 17);
    let mut used = std::collections::HashSet::from([(10, 10)]);
    let left = forces.deploy(
        0,
        (10, 10),
        30,
        |_, x, y| used.insert((x, y)),
        |unit| {
            assert_eq!(unit.type_id, "Scout");
            count += 1;
        },
    );
    assert_eq!((left, count), (0, 4));
    assert_eq!(
        forces.deploy(1, (20, 20), 30, |_, _, _| true, |_| panic!("foreign unit")),
        0
    );
}

#[test]
fn stock_budget_matches_ownership_corpus() {
    let rules = starting_ownership_rules(false);
    let plan = OpeningPlan {
        map: MapOverride::new("m", true),
        budget: OpeningBudget {
            credits: 10_000,
            unit_count: 4,
        },
        seats: Vec::new(),
        remainders: Vec::new(),
        allow_pause: true,
        tech_level: Some(10),
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    };
    // Americans escorts: V_CASE+I_ALIAS+I_EXACT = 101+200+302=603, n=3
    // avg = (1+603)/3 = 201; ×4 = 804.
    assert_eq!(
        plan.starting_forces(&rules, &["Americans"], 7).budget(),
        804
    );
    // Alliance: V_PARENT+I_PARENT = 901+402=1303, n=2, avg=(1+1303)/2=652, ×4=2608.
    assert_eq!(
        plan.starting_forces(&rules, &["Alliance"], 7).budget(),
        2_608
    );
    // Both: 101+901+200+302+402=1906, n=5, avg=(2+1906)/5=381, ×4=1524.
    assert_eq!(
        plan.starting_forces(&rules, &["Americans", "Alliance"], 7)
            .budget(),
        1_524
    );

    let passive = starting_ownership_rules(true);
    // Passive Alliance dropped from the union → same as Americans-only.
    assert_eq!(
        plan.starting_forces(&passive, &["Americans", "Alliance"], 7)
            .budget(),
        plan.starting_forces(&passive, &["Americans"], 7).budget()
    );
    assert_eq!(plan.starting_forces(&passive, &["Alliance"], 7).budget(), 0);
}

#[test]
fn farthest_pins_fixed_and_pulls_distant_random() {
    // Four corners: 1=(0,0) 2=(10,0) 3=(0,10) 4=(10,10).
    let coords = [(0, 0), (10, 0), (0, 10), (10, 10)];
    let mut order = [1u8, 2, 3, 4];
    reorder_starts_farthest(&mut order, &coords, 1);
    // Slot 0 fixed at start 1; slot 1 should prefer farthest from it → (10,10)=4.
    assert_eq!(order[0], 1);
    assert_eq!(order[1], 4);

    let drafts = [
        SeatDraft {
            side: 0,
            team: 1,
            cpu: 0,
            country: 0,
            color: 0,
            start: 1,
        },
        SeatDraft {
            side: 1,
            team: 2,
            cpu: 2,
            country: 1,
            color: 1,
            start: RANDOM_START,
        },
        SeatDraft {
            side: 4,
            team: 0,
            cpu: 2,
            country: 2,
            color: 2,
            start: RANDOM_START,
        },
    ];
    let mut rng = Random::from_seed(3);
    let seats = resolve_seats(&drafts, 5, 8, 4, &coords, &mut rng).unwrap();
    assert_eq!(seats[0].start, 1);
    assert_eq!(seats[1].start, 4);
}

#[test]
fn rules_opening_sizes_palette_and_reserves_explicit_choices_once() {
    use rera21_profiles::seats::{RANDOM_COLOR, SOLO_MAX_SEATS, side_for_row};
    let drafts = (0..SOLO_MAX_SEATS)
        .map(|row| SeatDraft {
            side: side_for_row(row).unwrap(),
            team: 0,
            cpu: u8::from(row != 0),
            country: 0,
            color: RANDOM_COLOR,
            start: RANDOM_START,
        })
        .collect();
    let mut req = OpeningRequest::from_rules(
        &Rules::new(&Default::default()),
        MapOverride::new("map", true),
        drafts,
        SOLO_MAX_SEATS as u8,
        true,
    );
    let resolve = |r: &OpeningRequest| plan_opening(r, &mut Random::from_seed(91));
    let colors: std::collections::BTreeSet<_> = resolve(&req)
        .unwrap()
        .seats
        .iter()
        .map(|s| s.color)
        .collect();
    assert_eq!(colors.len(), SOLO_MAX_SEATS);
    req.seats[0].color = 30;
    req.seats[1].color = 30;
    assert_eq!(resolve(&req).unwrap_err(), "invalid_color");
    req.seats[1].color = RANDOM_COLOR;
    req.seats[0].start = 128;
    req.seats[1].start = 128;
    assert_eq!(resolve(&req).unwrap_err(), "invalid_seats");
}

#[test]
fn registry_order_and_type_eligibility_precede_sampling() {
    let sections = serde_json::from_value(serde_json::json!({
        "Countries":[["0","A"],["1","B"]],
        "A":[["Side","GDI"]],"B":[["Side","Nod"]],
        "General":[["BaseUnit","BASE"]],
        "VehicleTypes":[["0","ZED"],["1","BASE"],["2","HIGH"],["3","LOW"],["4","ZED"],["5","BAN"]],
        "ZED":[["Cost","700"],["Owner","A,B"],["TechLevel","1"]],
        "BASE":[["Cost","2500"],["Owner","A,B"]],
        "HIGH":[["Cost","999"],["Owner","A,B"],["TechLevel","3"]],
        "LOW":[["Cost","200"],["Owner","A"],["TechLevel","-1"]],
        "BAN":[["Cost","333"],["Owner","A"],["AllowedToStartInMultiplayer","no"]]
    }))
    .unwrap();
    for base_game in [true, false] {
        let rules = Rules::skirmish(&sections, base_game);
        let mut forces = StartingForces::new(&rules, &["A", "B", "A"], 2, 1, 46.into());
        assert_eq!(forces.budget(), 450);
        let ids = forces.rosters[0]
            .vehicles
            .iter()
            .map(|v| v.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["ZED", "LOW"]);
        let mut bought = Vec::new();
        assert_eq!(
            forces.deploy(
                1,
                (20, 20),
                40,
                |_, x, y| (x, y) != (20, 20),
                |e| bought.push(e.type_id)
            ),
            0
        );
        assert_eq!(bought, ["ZED"]);
    }
}

#[test]
fn failure_limit_is_cumulative_and_only_successful_placements_cost_money() {
    let rules = starting_ownership_rules(false);
    let mut forces = StartingForces::new(&rules, &["Americans"], 10, 2, 17.into());
    assert_eq!(forces.place_base((20, 20), 40, |_, _| true), Some((20, 20)));
    let mut tries = 0;
    let mut landed = 0;
    let left = forces.deploy(
        0,
        (20, 20),
        40,
        |_, x, y| {
            if (x, y) == (20, 20) {
                tries += 1;
                return tries == 10;
            }
            false
        },
        |_| landed += 1,
    );
    assert_eq!((tries, landed, left), (21, 1, forces.budget() - 101));
    assert!(forces.finish([1, 2].into_iter()).is_ok());
}

#[test]
fn map_creation_and_start_position_advance_the_same_stream_in_profile_order() {
    let order = [(4, 0), (3, 0)];
    for base_game in [true, false] {
        let mut expected = ScenarioRng::new(15);
        for _ in 0..4 {
            expected.range(450..=1800);
        }
        let mut start = 0;
        if !base_game {
            start = expected.range(0..=2);
            for _ in 0..4 {
                expected.range(450..=1800);
            }
        }
        let first = expected.next_u32() as u16;
        expected.next_u32();
        let last = expected.next_u32() as u16;
        if base_game {
            start = expected.range(0..=2);
        }
        let (stream, position) =
            OpeningSequence::load_map(15, base_game, 2, 3, &order, &[1], |_| None);
        assert_eq!(position, start as usize);
        assert_eq!(stream.reports, [(4, first), (3, last)]);
        assert_eq!(stream.rng, expected);
    }
}

#[test]
fn a_blocked_base_uses_the_inner_ring_without_moving_the_escort_anchor() {
    let rules = starting_ownership_rules(false);
    let origin = (35, 35);
    let mut forces = StartingForces::new(&rules, &["Americans"], 10, 1, 29.into());
    let base = forces
        .place_base(origin, 80, |x, y| (x, y) != origin)
        .unwrap();
    assert_eq!(base.0.abs_diff(origin.0).max(base.1.abs_diff(origin.1)), 1);
    let mut first = None;
    forces.deploy(
        0,
        origin,
        80,
        |_, x, y| (x, y) != origin,
        |p| {
            first.get_or_insert((p.x, p.y));
        },
    );
    let cell = first.unwrap();
    assert_eq!(cell.0.abs_diff(origin.0).max(cell.1.abs_diff(origin.1)), 4);
    let mut blocked = StartingForces::new(&rules, &["Americans"], 10, 1, 29.into());
    assert!(blocked.place_base(origin, 80, |_, _| false).is_none());
}
