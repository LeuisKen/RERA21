use super::super::{Rules, Sections};
use super::{MICRO, pow_micro};

fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
    let mut map = Sections::new();
    for (name, pairs) in entries {
        map.insert(
            (*name).to_string(),
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }
    map
}

fn rate_with(general: &[(&str, &str)], types: &[(&str, &[(&str, &str)])]) -> Rules {
    let mut map = Sections::new();
    map.insert(
        "General".into(),
        general
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
    );
    map.insert(
        "BuildingTypes".into(),
        types
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (i.to_string(), (*id).to_string()))
            .collect(),
    );
    for (id, pairs) in types {
        map.insert(
            (*id).to_string(),
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }
    Rules::new(&map)
}

#[test]
fn build_rate_absent_without_valid_build_speed() {
    assert!(Rules::default().build_rate.is_none());
    assert!(Rules::new(&Sections::new()).build_rate.is_none());
    assert!(
        Rules::new(&sections(&[("General", &[("BuildSpeed", "0")])]))
            .build_rate
            .is_none()
    );
    assert!(
        Rules::new(&sections(&[("General", &[("BuildSpeed", "-1")])]))
            .build_rate
            .is_none()
    );
    assert!(
        Rules::new(&sections(&[("General", &[("BuildSpeed", "abc")])]))
            .build_rate
            .is_none()
    );
}

#[test]
fn charge_ticks_material_cases() {
    let rules = rate_with(
        &[
            ("BuildSpeed", ".7"),
            ("MultipleFactory", ".8"),
            ("WallBuildSpeedCoefficient", "3"),
            ("LowPowerPenaltyModifier", "1"),
            ("MinLowPowerProductionSpeed", ".5"),
            ("MaxLowPowerProductionSpeed", ".8"),
        ],
        &[
            ("GACNST", &[("Cost", "800"), ("Strength", "800")]),
            (
                "SLOW",
                &[
                    ("Cost", "1750"),
                    ("Strength", "800"),
                    ("BuildTimeMultiplier", "1.15"),
                ],
            ),
            (
                "FAST",
                &[
                    ("Cost", "1750"),
                    ("Strength", "800"),
                    ("BuildTimeMultiplier", ".8"),
                ],
            ),
            ("CHEAP", &[("Cost", "200"), ("Strength", "800")]),
            ("FREE", &[("Cost", "0"), ("Strength", "800")]),
            (
                "WALLX",
                &[("Cost", "800"), ("Strength", "800"), ("Wall", "yes")],
            ),
        ],
    );
    let rate = rules.build_rate.as_ref().expect("BuildSpeed .7");

    // 800 single factory → 486; dual → 378.
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 100, 100), 486);
    assert_eq!(rate.charge_ticks("GACNST", 800, 2, 100, 100), 378);

    // Low power: 95/100 → 594; 80/100 → 594; 0/100 → 972.
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 95, 100), 594);
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 80, 100), 594);
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 0, 100), 972);

    // BuildTimeMultiplier 1.15 / .8 on 1750.
    assert_eq!(rate.charge_ticks("SLOW", 1750, 1, 100, 100), 1242);
    assert_eq!(rate.charge_ticks("FAST", 1750, 1, 100, 100), 864);

    // Cost 200 → 108; free → 54.
    assert_eq!(rate.charge_ticks("CHEAP", 200, 1, 100, 100), 108);
    assert_eq!(rate.charge_ticks("FREE", 0, 1, 100, 100), 54);

    // BuildSpeed=.7 → Q16 45875/65536. cost 800 × wall 3 → 1511.99.. → floor
    // segments ×54 = 1458 (not 1512 from float-rounded intermediate).
    assert_eq!(rate.charge_ticks("WALLX", 800, 1, 100, 100), 1458);

    // Unknown type keeps default multiplier 1 / non-wall.
    assert_eq!(rate.charge_ticks("missing", 800, 1, 100, 100), 486);

    // factories 0 treated as 1.
    assert_eq!(rate.charge_ticks("GACNST", 800, 0, 100, 100), 486);
}

#[test]
fn wall_build_speed_exact_boundary_point_seven_five() {
    // BuildSpeed=.75 truncates to 49152/65536; cost 800 × wall 3 → exactly 1620.
    let rules = rate_with(
        &[
            ("BuildSpeed", ".75"),
            ("MultipleFactory", "1"),
            ("WallBuildSpeedCoefficient", "3"),
            ("LowPowerPenaltyModifier", "1"),
            ("MinLowPowerProductionSpeed", ".5"),
            ("MaxLowPowerProductionSpeed", "1"),
        ],
        &[(
            "WALLX",
            &[("Cost", "800"), ("Strength", "800"), ("Wall", "yes")],
        )],
    );
    let rate = rules.build_rate.as_ref().unwrap();
    assert_eq!(rate.charge_ticks("WALLX", 800, 1, 100, 100), 1620);
}

#[test]
fn general_defaults_penalty_min_max_and_multiple_factory() {
    // Only BuildSpeed set: penalty=1, min=.5, max=.9, MultipleFactory=1.
    let rules = rate_with(
        &[("BuildSpeed", ".7")],
        &[("GACNST", &[("Cost", "800"), ("Strength", "800")])],
    );
    let rate = rules.build_rate.as_ref().unwrap();
    // Full power / MF=1 matches material single-factory cadence.
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 100, 100), 486);
    assert_eq!(rate.charge_ticks("GACNST", 800, 5, 100, 100), 486);
    // The upper clamp applies only below full power.
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 99, 100), 540);
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 80, 100), 594);
    // 0/100 → M=clamp(0, .5, .9)=.5 → same floor path as material min=.5 → 972.
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 0, 100), 972);
}

#[test]
fn low_power_ratio_not_pre_truncated_to_q16() {
    // 80/100 must not introduce an early Q16 truncate of the ratio alone.
    // With pen=1, min=.5, max=1: M = (100·Q16 − Q16·20)/100 = floor(52428.8)=52428.
    let rules = rate_with(
        &[
            ("BuildSpeed", ".7"),
            ("MultipleFactory", "1"),
            ("LowPowerPenaltyModifier", "1"),
            ("MinLowPowerProductionSpeed", ".5"),
            ("MaxLowPowerProductionSpeed", "1"),
        ],
        &[("GACNST", &[("Cost", "800"), ("Strength", "800")])],
    );
    let rate = rules.build_rate.as_ref().unwrap();
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 80, 100), 594);
    assert_eq!(rate.power_factor_q16(80, 100), 52428);
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 95, 100), 486);
    assert_eq!(rate.charge_ticks("GACNST", 800, 1, 0, 100), 972);
}

#[test]
fn factory_power_near_one_beyond_sixty_four() {
    // MF≈.999 must not force-zero after 64 factories; O(log n) keeps a near-1 product.
    let rules = rate_with(
        &[
            ("BuildSpeed", ".7"),
            ("MultipleFactory", ".999"),
            ("LowPowerPenaltyModifier", "1"),
            ("MinLowPowerProductionSpeed", ".5"),
            ("MaxLowPowerProductionSpeed", "1"),
        ],
        &[("GACNST", &[("Cost", "800"), ("Strength", "800")])],
    );
    let rate = rules.build_rate.as_ref().unwrap();
    let one = rate.charge_ticks("GACNST", 800, 1, 100, 100);
    let many = rate.charge_ticks("GACNST", 800, 80, 100, 100);
    assert_eq!(one, 486);
    // (.999)^79 ≈ 0.924 → T still on the 54 grid and strictly below single-factory.
    assert_eq!(many % 54, 0);
    assert!(many >= 54);
    assert!(many < one);
    // Direct pow: base micro for .999 after Q16 trunc + floor-6dp.
    let base = super::parse_mf_micro(".999").unwrap();
    assert!(base > 0 && base < MICRO);
    let p80 = pow_micro(i128::from(base), 79);
    assert!(p80 > MICRO * 9 / 10);
    assert!(p80 < MICRO);
}

#[test]
fn factory_power_extreme_inputs() {
    let rules = rate_with(
        &[
            ("BuildSpeed", "1"),
            ("MultipleFactory", "2"),
            ("WallBuildSpeedCoefficient", "1"),
            ("LowPowerPenaltyModifier", "0"),
            ("MinLowPowerProductionSpeed", "1"),
            ("MaxLowPowerProductionSpeed", "1"),
        ],
        &[("Y", &[("Cost", "100"), ("Strength", "800")])],
    );
    let rate = rules.build_rate.as_ref().unwrap();
    let saturated = rate.charge_ticks("Y", 100, 10_000, 1, 1);
    assert_eq!(saturated % 54, 0);
    assert!(saturated >= 54);

    // MF=0 → power 0 for n>1 collapses to minimum 54.
    let zero_mf = rate_with(
        &[("BuildSpeed", ".7"), ("MultipleFactory", "0")],
        &[("Z", &[("Cost", "800"), ("Strength", "800")])],
    );
    let zr = zero_mf.build_rate.as_ref().unwrap();
    assert_eq!(zr.charge_ticks("Z", 800, 2, 100, 100), 54);

    // Tiny MF with huge n → 0 product → minimum step, no panic.
    let tiny = rate_with(
        &[("BuildSpeed", ".7"), ("MultipleFactory", ".001")],
        &[("Z", &[("Cost", "800"), ("Strength", "800")])],
    );
    let tr = tiny.build_rate.as_ref().unwrap();
    let t = tr.charge_ticks("Z", 800, u32::MAX, 100, 100);
    assert_eq!(t, 54);
}

#[test]
fn charge_ticks_upper_bounds_saturate() {
    let rules = rate_with(
        &[
            ("BuildSpeed", ".7"),
            ("MultipleFactory", ".8"),
            ("WallBuildSpeedCoefficient", "3"),
            ("LowPowerPenaltyModifier", "1"),
            ("MinLowPowerProductionSpeed", ".5"),
            ("MaxLowPowerProductionSpeed", ".8"),
        ],
        &[("X", &[("Cost", "1"), ("Strength", "800")])],
    );
    let rate = rules.build_rate.as_ref().unwrap();

    // Extreme factory count / cost must not overflow; result stays a 54-multiple.
    let huge_factories = rate.charge_ticks("X", 800, u32::MAX, 100, 100);
    assert_eq!(huge_factories % 54, 0);
    assert!(huge_factories >= 54);

    let huge_cost = rate.charge_ticks("X", u32::MAX, 1, 100, 100);
    assert_eq!(huge_cost % 54, 0);
    assert!(huge_cost >= 54);
    assert_eq!(huge_cost, 54 * 255);

    // MultipleFactory > 1 with huge n saturates instead of panicking.
    let fast = rate_with(
        &[
            ("BuildSpeed", "1"),
            ("MultipleFactory", "2"),
            ("WallBuildSpeedCoefficient", "1"),
            ("LowPowerPenaltyModifier", "0"),
            ("MinLowPowerProductionSpeed", "1"),
            ("MaxLowPowerProductionSpeed", "1"),
        ],
        &[("Y", &[("Cost", "100"), ("Strength", "800")])],
    );
    let fast_rate = fast.build_rate.as_ref().unwrap();
    let saturated = fast_rate.charge_ticks("Y", 100, 10_000, 1, 1);
    assert_eq!(saturated % 54, 0);
    assert!(saturated >= 54);
}

#[test]
fn low_power_penalty_multiplies_only_the_shortfall() {
    for (modifier, expected) in [("0", 486), (".5", 540), ("1", 594), ("2", 810)] {
        let rules = rate_with(
            &[
                ("BuildSpeed", ".7"),
                ("LowPowerPenaltyModifier", modifier),
                ("MaxLowPowerProductionSpeed", "1"),
            ],
            &[],
        );
        let rate = rules.build_rate.as_ref().unwrap();
        assert_eq!(rate.charge_ticks("TEST", 800, 1, 80, 100), expected);
    }
}
