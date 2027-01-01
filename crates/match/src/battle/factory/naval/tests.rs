use super::*;
use rera21_sim::battle::{NavalProfile, Quarters, Special};

fn bare_naval(naval: bool) -> NavalProfile {
    // Non-exhaustive: mutate Default rather than a struct literal.
    let mut profile = NavalProfile::default();
    profile.naval = naval;
    profile
}

fn bare_vehicle(id: &str, naval: bool, mobility: u8) -> Techno {
    Techno {
        construction: None,
        burst_tail: Box::default(),
        id: id.into(),
        index: 0,
        kind: KIND_VEHICLE,
        strength: 200,
        speed: 4,
        sight: 4,
        reveal_to_all: false,
        cost: 500,
        power: 0,
        image: String::new(),
        owner: Vec::new(),
        prerequisites: Vec::new(),
        armor: String::new(),
        primary: None,
        secondary: None,
        harvester: false,
        refinery: false,
        factory: String::new(),
        mobility,
        tech_level: 1,
        build_cat: String::new(),
        deploys_into: String::new(),
        deploy_facing: 4,
        undeploys_into: String::new(),
        passengers: 0,
        size: 1,
        size_limit: 1,
        open_topped: false,
        brace: false,
        infantry_deploy: None,
        special: Special::default(),
        spin: None,
        quarters: Quarters::default(),
        naval: bare_naval(naval),
        body_rates: None,
        wing: None,
        movement_scale: 0,
        locomotor: None,
        fixed_route: false,
        speed_class: None,
        jumpjet: None,
        lift_motion: [0; 7],
        drive_acceleration: None,
        marquee: Some(true),
        selectable_combatant: true,
        search: Default::default(),
        threat_posed: None,
        to_protect: false,
        unsellable: false,
        c4_delay: None,
        close_range: false,
        can_c4: false,
        guard_range_256: 0,
        air_range_bonus_256: 0,
        no_passive: false,
        foundation: None,
        water_bound: false,
        adjacent: 1,
        insignificant: false,
        tick_tank: false,
        returnable: false,
        needs_engineer: false,
        wall: false,
        can_be_occupied: false,
        construction_yard: false,
        turret: None,
        turret_spins: false,
        turret_rotate_sound: false,
        pips_draw_for_all: false,
        body_turn: None,
    }
}

fn bare_yard(id: &str, water: bool) -> Techno {
    Techno {
        construction: None,
        burst_tail: Box::default(),
        id: id.into(),
        index: 0,
        kind: KIND_BUILDING,
        strength: 1000,
        speed: 0,
        sight: 4,
        reveal_to_all: false,
        cost: 1000,
        power: -20,
        image: String::new(),
        owner: Vec::new(),
        prerequisites: Vec::new(),
        armor: String::new(),
        primary: None,
        secondary: None,
        harvester: false,
        refinery: false,
        factory: FACTORY_UNIT.into(),
        mobility: 0,
        tech_level: 2,
        build_cat: String::new(),
        deploys_into: String::new(),
        deploy_facing: 4,
        undeploys_into: String::new(),
        passengers: 0,
        size: 1,
        size_limit: 1,
        open_topped: false,
        brace: false,
        infantry_deploy: None,
        special: Special::default(),
        spin: None,
        quarters: Quarters::default(),
        naval: bare_naval(water),
        body_rates: None,
        wing: None,
        movement_scale: 0,
        locomotor: None,
        fixed_route: false,
        speed_class: None,
        jumpjet: None,
        lift_motion: [0; 7],
        drive_acceleration: None,
        marquee: Some(true),
        selectable_combatant: true,
        search: Default::default(),
        threat_posed: None,
        to_protect: false,
        unsellable: false,
        c4_delay: None,
        close_range: false,
        can_c4: true,
        guard_range_256: 0,
        air_range_bonus_256: 0,
        no_passive: false,
        foundation: Some((4, 4)),
        water_bound: water,
        adjacent: if water { 12 } else { 1 },
        insignificant: false,
        tick_tank: false,
        returnable: false,
        needs_engineer: false,
        wall: false,
        can_be_occupied: false,
        construction_yard: false,
        turret: None,
        turret_spins: false,
        turret_rotate_sound: false,
        pips_draw_for_all: false,
        body_turn: None,
    }
}

#[test]
fn bare_fixtures_default_new_techno_flags() {
    let v = bare_vehicle("MTNK", false, 0);
    assert!(!v.insignificant);
    assert!(!v.tick_tank);
    assert!(!v.returnable);
    assert!(!v.needs_engineer);
    assert!(!v.wall);
    assert!(!v.can_be_occupied);
    assert!(!v.construction_yard);
    assert_eq!(v.turret, None);
    let y = bare_yard("GAWEAP", false);
    assert!(!y.insignificant);
    assert!(!y.tick_tank);
    assert!(!y.returnable);
    assert!(!y.needs_engineer);
    assert!(!y.wall);
    assert!(!y.can_be_occupied);
    assert!(!y.construction_yard);
    assert_eq!(y.turret, None);
}

#[test]
fn needs_shipyard_covers_naval_flag_and_water_mobility() {
    assert!(needs_shipyard(&bare_vehicle("DEST", true, 0)));
    assert!(needs_shipyard(&bare_vehicle("SUB", false, MOBILITY_WATER)));
    assert!(needs_shipyard(&bare_vehicle("YHVR", true, 3)));
    assert!(!needs_shipyard(&bare_vehicle("MTNK", false, 0)));
    let mut building = bare_yard("GAYARD", true);
    building.kind = KIND_BUILDING;
    assert!(!needs_shipyard(&building));
}

#[test]
fn shipyard_vs_war_factory_split() {
    assert!(is_shipyard(&bare_yard("GAYARD", true)));
    assert!(!is_war_factory(&bare_yard("GAYARD", true)));
    assert!(is_war_factory(&bare_yard("GAWEAP", false)));
    assert!(!is_shipyard(&bare_yard("GAWEAP", false)));
}

#[test]
fn placement_anchor_side_requires_ally_build_and_alliance() {
    let mut b = Battle::new(8, 8, Vec::new(), vec![false; 64]);
    assert!(placement_anchor_side(&b, SIDE_PLAYER, false));
    assert!(placement_anchor_side(&b, SIDE_PLAYER, true));
    assert!(!placement_anchor_side(&b, 1, false));
    assert!(
        !placement_anchor_side(&b, 1, true),
        "option alone does not invent alliances"
    );
    assert!(b.set_campaign_alliance(SIDE_PLAYER, 1, true));
    assert!(placement_anchor_side(&b, 1, true));
    assert!(!placement_anchor_side(&b, 1, false));
    // Unconfigured campaign side 2 is an ally by definition. A skirmish
    // without a shared team must not inherit that relationship.
    assert!(placement_anchor_side(
        &b,
        rera21_sim::battle::SIDE_ALLY,
        true
    ));
    assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 1), (1, 1), (4, 2)]));
    assert!(placement_anchor_side(&b, 1, true));
    assert!(!placement_anchor_side(&b, 4, true));
    assert!(!placement_anchor_side(&b, 2, true));
}
