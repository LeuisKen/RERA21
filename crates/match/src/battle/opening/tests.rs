use super::*;

#[test]
fn opening_checks_start_permission_and_ceiling_separately_from_production() {
    let foot = StartCandidate {
        name_index: 1,
        kind: StartKind::Infantry,
        cost: 100,
        tech_level: -1,
        allowed_multiplayer: true,
        owners: 1,
    };
    let choices = [
        foot,
        StartCandidate {
            name_index: 2,
            tech_level: 3,
            ..foot
        },
        StartCandidate {
            name_index: 3,
            allowed_multiplayer: false,
            ..foot
        },
    ];
    let available = native_starting_types(&choices, &[], 2);
    assert_eq!(available, [foot]);
    let mut rng = Random::from_seed(12);
    let skipped = spawn_native_starting_units(500, &available, 2, &mut rng, |_| {
        panic!("foreign seat cannot place this type")
    });
    assert_eq!(skipped, 0);
    let mut attempts = 0;
    let unspent = spawn_native_starting_units(500, &available, 1, &mut rng, |_| {
        attempts += 1;
        attempts == 2
    });
    assert_eq!(attempts, 21);
    assert_eq!(unspent, 400);
}

#[test]
fn native_budget_averages_owned_costs() {
    let rules = [
        StartCandidate {
            name_index: 1,
            kind: StartKind::Infantry,
            cost: 200,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
        StartCandidate {
            name_index: 2,
            kind: StartKind::Vehicle,
            cost: 800,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
    ];
    // owned=2, total=1000, average = (1 + 1000) / 2 = 500, ×3 = 1500
    assert_eq!(native_budget(3, &rules, 0b1), 1_500);
    assert_eq!(native_budget(0, &rules, 0b1), 0);
    assert_eq!(native_budget(3, &rules, 0b10), 0);
}

#[test]
fn spawn_native_prefers_vehicles_then_infantry() {
    let rules = [
        StartCandidate {
            name_index: 1,
            kind: StartKind::Vehicle,
            cost: 500,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
        StartCandidate {
            name_index: 2,
            kind: StartKind::Infantry,
            cost: 200,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
    ];
    let mut rng = Random::from_seed(1);
    let mut spent = 0u32;
    let left = spawn_native_starting_units(1_000, &rules, 0b1, &mut rng, |c| {
        spent = spent.saturating_add(c.cost);
        true
    });
    assert_eq!(spent.saturating_add(left), 1_000);
    assert!(spent >= 500);
}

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
        stock_economy: true,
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
                stock_economy: true,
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
            stock_economy: true,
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
    let mut plan = OpeningPlan {
        map: MapOverride::new("m", true),
        budget: OpeningBudget {
            credits: 10_000,
            unit_count: 3,
        },
        seats: Vec::new(),
        remainders: Vec::new(),
        allow_pause: true,
        stock_economy: true,
        tech_level: Some(10),
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    };
    // owned land escorts: E1/E2/MTNK/HTNK (AMCV excluded). total=2000, n=4
    // average = (2 + 2000) / 4 = 500; ×3 = 1500
    assert_eq!(plan.stock_budget(&rules, &["Americans", "Russians"]), 1_500);
    plan.stock_economy = false;
    assert_eq!(plan.stock_budget(&rules, &["Americans"]), 0);

    let lines = {
        plan.stock_economy = false;
        plan.classic_lines_for(&rules, "Americans", &["Americans", "Russians"])
    };
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|(id, _, _)| id != "AMCV"));
    assert!(
        lines
            .iter()
            .any(|(id, kind, n)| { id == "MTNK" && *kind == StartKind::Vehicle as u8 && *n > 0 })
    );
}

#[test]
fn place_ring_accepts_origin_on_tiny_map() {
    let placed = OpeningBudget::place_ring(2, 2, 5, 1, |x, y| x == 2 && y == 2);
    assert!(placed);
    let mut hits = 0u32;
    let ok = OpeningBudget::place_ring(1, 1, 3, 2, |x, y| {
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
    let cands = candidates_from_rules(&rules, 10);
    let by_id = |name: &str| {
        let idx = rules.get(name).unwrap().index;
        cands.iter().find(|c| c.name_index == idx).copied()
    };
    let am = country_bit(&rules, "Americans");
    let al = country_bit(&rules, "Alliance");
    assert_eq!(am, 0b01);
    assert_eq!(al, 0b10);

    // Case-insensitive Owner id; ForbiddenHouses=Americans must not clear the bit.
    let v_case = by_id("V_CASE").unwrap();
    assert_eq!(v_case.owners & am, am);
    assert_eq!(v_case.owners & al, 0);
    assert_eq!(v_case.cost, 101);

    let v_parent = by_id("V_PARENT").unwrap();
    assert_eq!(v_parent.owners & al, al);
    assert_eq!(v_parent.owners & am, 0);

    assert_eq!(by_id("V_UNKNOWN").unwrap().owners, 0);
    assert_eq!(by_id("I_NONE").unwrap().owners, 0);
    assert_eq!(by_id("I_RANDOM").unwrap().owners, 0);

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
    let bare = candidates_from_rules(&bare_rules, 10);
    assert_eq!(bare.len(), 1);
    assert_eq!(bare[0].owners, 0);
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
        stock_economy: true,
        tech_level: Some(10),
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    };
    assert_eq!(plan.stock_budget(&rules, &["Country15"]), 0);
    assert_eq!(plan.stock_budget(&rules, &["Country19", "Country15"]), 400);
    let mut count = 0;
    let left = plan.spawn_stock_seat(&rules, "Country19", 400, 17, |id, _| {
        assert_eq!(id, "Scout");
        count += 1;
        true
    });
    assert_eq!((left, count), (0, 4));
    let lines = plan.classic_lines_for(&rules, "Country19", &["Country19"]);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].0, "Scout");
    assert!(
        plan.classic_lines_for(&rules, "Country15", &["Country19"])
            .is_empty()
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
        stock_economy: true,
        tech_level: Some(10),
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    };
    // Americans escorts: V_CASE+I_ALIAS+I_EXACT = 101+200+302=603, n=3
    // avg = (1+603)/3 = 201; ×4 = 804.
    assert_eq!(plan.stock_budget(&rules, &["Americans"]), 804);
    // Alliance: V_PARENT+I_PARENT = 901+402=1303, n=2, avg=(1+1303)/2=652, ×4=2608.
    assert_eq!(plan.stock_budget(&rules, &["Alliance"]), 2_608);
    // Both: 101+901+200+302+402=1906, n=5, avg=(2+1906)/5=381, ×4=1524.
    assert_eq!(plan.stock_budget(&rules, &["Americans", "Alliance"]), 1_524);

    let passive = starting_ownership_rules(true);
    // Passive Alliance dropped from the union → same as Americans-only.
    assert_eq!(
        plan.stock_budget(&passive, &["Americans", "Alliance"]),
        plan.stock_budget(&passive, &["Americans"])
    );
    assert_eq!(plan.stock_budget(&passive, &["Alliance"]), 0);
    assert_eq!(countries_mask(&passive, &["Alliance"]), 0);
    assert_eq!(
        countries_mask(&passive, &["Americans", "Alliance"]),
        country_bit(&passive, "Americans")
    );
}

#[test]
fn spawn_terminates_on_zero_cost_or_empty_mask() {
    let rules = [
        StartCandidate {
            name_index: 1,
            kind: StartKind::Infantry,
            cost: 0,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
        StartCandidate {
            name_index: 2,
            kind: StartKind::Vehicle,
            cost: 0,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
    ];
    let mut rng = Random::from_seed(1);
    let mut calls = 0u32;
    let left = spawn_native_starting_units(1_000, &rules, 0b1, &mut rng, |_| {
        calls = calls.saturating_add(1);
        true
    });
    assert_eq!(left, 1_000);
    assert_eq!(calls, 0);
    assert_eq!(
        spawn_native_starting_units(500, &rules, 0, &mut Random::from_seed(2), |_| true),
        0
    );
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

/// Same-faction classic mix: vehicle 700 + infantry 201, UnitCount 7 → 4 / 2.
///
/// ceil((2×901×7)/(3×2×700))=4; rem (6307−5600)/2 → ceil(707/(2×201))=2.
#[test]
fn classic_cost_same_faction_vehicle_infantry_ratio() {
    let rules = [
        StartCandidate {
            name_index: 10,
            kind: StartKind::Vehicle,
            cost: 700,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
        StartCandidate {
            name_index: 20,
            kind: StartKind::Infantry,
            cost: 201,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
    ];
    let lines = generate_classic_lines(7, &[10], &rules, 0b1, 0b1);
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0],
        StartingLine {
            name_index: 10,
            kind: StartKind::Vehicle,
            count: 4,
        }
    );
    assert_eq!(
        lines[1],
        StartingLine {
            name_index: 20,
            kind: StartKind::Infantry,
            count: 2,
        }
    );
}

/// Mid-share trunc would yield 1 vehicle + 1 infantry; kept denominator → 2 / 0.
/// ceil((2×1051×2)/(3×2×700))=ceil(4204/4200)=2; rem negative → no infantry.
#[test]
fn classic_cost_vehicle_share_keeps_denominator() {
    let rules = [
        StartCandidate {
            name_index: 10,
            kind: StartKind::Vehicle,
            cost: 700,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
        StartCandidate {
            name_index: 20,
            kind: StartKind::Infantry,
            cost: 351,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
    ];
    let lines = generate_classic_lines(2, &[10], &rules, 0b1, 0b1);
    assert_eq!(
        lines,
        vec![StartingLine {
            name_index: 10,
            kind: StartKind::Vehicle,
            count: 2,
        }]
    );
}

#[test]
fn classic_infantry_share_is_fixed_after_vehicle_purchases() {
    let vehicle = StartCandidate {
        name_index: 10,
        kind: StartKind::Vehicle,
        cost: 600,
        tech_level: 1,
        allowed_multiplayer: true,
        owners: 1,
    };
    let first = StartCandidate {
        name_index: 11,
        kind: StartKind::Infantry,
        cost: 100,
        ..vehicle
    };
    let second = StartCandidate {
        name_index: 12,
        ..first
    };
    let lines = generate_classic_lines(9, &[10], &[vehicle, first, second], 1, 1);
    assert_eq!(
        lines
            .iter()
            .map(|l| (l.name_index, l.count))
            .collect::<Vec<_>>(),
        [(10, 3), (11, 3), (12, 3)]
    );
}

/// Budget trunc to 700 leaves rem 0; fractional rem 1/2 still ceil-buys one infantry.
#[test]
fn classic_cost_fractional_remainder_buys_infantry() {
    let rules = [
        StartCandidate {
            name_index: 10,
            kind: StartKind::Vehicle,
            cost: 700,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
        StartCandidate {
            name_index: 20,
            kind: StartKind::Infantry,
            cost: 701,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
    ];
    let lines = generate_classic_lines(1, &[10], &rules, 0b1, 0b1);
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0],
        StartingLine {
            name_index: 10,
            kind: StartKind::Vehicle,
            count: 1,
        }
    );
    assert_eq!(
        lines[1],
        StartingLine {
            name_index: 20,
            kind: StartKind::Infantry,
            count: 1,
        }
    );
}

#[test]
fn classic_cost_edges_ownership_disable_zero_and_empty() {
    let owned = [
        StartCandidate {
            name_index: 1,
            kind: StartKind::Vehicle,
            cost: 700,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
        StartCandidate {
            name_index: 2,
            kind: StartKind::Infantry,
            cost: 201,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
        // Foreign owner — ignored for this seat / pool.
        StartCandidate {
            name_index: 3,
            kind: StartKind::Vehicle,
            cost: 50,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b10,
        },
        // Disabled multiplayer.
        StartCandidate {
            name_index: 4,
            kind: StartKind::Infantry,
            cost: 100,
            tech_level: 1,
            allowed_multiplayer: false,
            owners: 0b1,
        },
        // Zero cost — excluded from average and purchases.
        StartCandidate {
            name_index: 5,
            kind: StartKind::Infantry,
            cost: 0,
            tech_level: 1,
            allowed_multiplayer: true,
            owners: 0b1,
        },
    ];
    assert!(generate_classic_lines(7, &[1], &owned, 0, 0b1).is_empty());
    assert!(generate_classic_lines(0, &[1], &owned, 0b1, 0b1).is_empty());

    let lines = generate_classic_lines(7, &[1], &owned, 0b1, 0b1);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].name_index, 1);
    assert_eq!(lines[0].count, 4);
    assert_eq!(lines[1].name_index, 2);
    assert_eq!(lines[1].count, 2);
    assert!(
        lines
            .iter()
            .all(|l| l.name_index != 3 && l.name_index != 4 && l.name_index != 5)
    );

    // Infantry-only: full budget goes to the remainder pool.
    let infantry_only = [StartCandidate {
        name_index: 20,
        kind: StartKind::Infantry,
        cost: 201,
        tech_level: 1,
        allowed_multiplayer: true,
        owners: 0b1,
    }];
    let only = generate_classic_lines(7, &[], &infantry_only, 0b1, 0b1);
    assert_eq!(only.len(), 1);
    // budget = (201×7)/1 = 1407; ceil(1407/201)=7
    assert_eq!(only[0].count, 7);

    // All zero-cost → empty (no budget pool).
    let zeros = [StartCandidate {
        name_index: 9,
        kind: StartKind::Vehicle,
        cost: 0,
        tech_level: 1,
        allowed_multiplayer: true,
        owners: 0b1,
    }];
    assert!(generate_classic_lines(5, &[9], &zeros, 0b1, 0b1).is_empty());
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
