//! Shipyard gates, water adjacency, and naval exit anchors for production.

use std::collections::HashMap;

use super::{
    Battle, FACTORY_BUILDING, FACTORY_INFANTRY, FACTORY_UNIT, KIND_BUILDING, KIND_INFANTRY,
    KIND_VEHICLE, Rules, SIDE_PLAYER, Techno, UnitMeta, eq_id, live_foundation,
};

/// Sim water mobility (`MOBILITY_WATER`).
pub(super) const MOBILITY_WATER: u8 = 1;

/// Vehicles that exit a naval yard: `Naval=yes` or water mobility (incl. hover amphibs).
pub(super) fn needs_shipyard(techno: &Techno) -> bool {
    techno.kind == KIND_VEHICLE && (techno.naval.naval || techno.mobility == MOBILITY_WATER)
}

pub(super) fn is_shipyard(techno: &Techno) -> bool {
    eq_id(&techno.factory, FACTORY_UNIT) && techno.water_bound
}

pub(super) fn is_war_factory(techno: &Techno) -> bool {
    eq_id(&techno.factory, FACTORY_UNIT) && !techno.water_bound
}

/// Foundations within Chebyshev `adjacent` (1..=64); `adjacent <= 0` never matches.
pub(super) fn rects_within(
    (ax, ay, aw, ah): (i32, i32, i32, i32),
    (bx, by, bw, bh): (i32, i32, i32, i32),
    adjacent: i32,
) -> bool {
    if adjacent <= 0 {
        return false;
    }
    let a_x1 = ax.saturating_sub(adjacent);
    let a_y1 = ay.saturating_sub(adjacent);
    let a_x2 = ax
        .saturating_add(aw)
        .saturating_add(adjacent.saturating_sub(1));
    let a_y2 = ay
        .saturating_add(ah)
        .saturating_add(adjacent.saturating_sub(1));
    let b_x1 = bx;
    let b_y1 = by;
    let b_x2 = bx.saturating_add(bw.saturating_sub(1));
    let b_y2 = by.saturating_add(bh.saturating_sub(1));
    a_x1 <= b_x2 && b_x1 <= a_x2 && a_y1 <= b_y2 && b_y1 <= a_y2
}

/// Own living buildings within `adjacent` of the proposed footprint.
pub(super) fn adjacent_to_own(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    adjacent: i32,
) -> bool {
    for unit in b.units() {
        if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
        let (ow, oh) = live_foundation(b, unit.id, tid);
        if rects_within((x, y, w, h), (unit.x, unit.y, ow, oh), adjacent) {
            return true;
        }
    }
    false
}

/// Factory exit / reinforce origin. Naval products require a shipyard with a free water exit;
/// never falls back to `(0,0)`. Missing meta on a building skips that candidate only.
pub(super) fn find_factory_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    product: &Techno,
) -> Option<(i32, i32)> {
    match product.kind {
        KIND_INFANTRY => find_min_anchor(b, meta, rules, |t| eq_id(&t.factory, FACTORY_INFANTRY)),
        KIND_VEHICLE if needs_shipyard(product) => find_shipyard_exit(b, meta, rules),
        KIND_VEHICLE => find_min_anchor(b, meta, rules, is_war_factory),
        KIND_BUILDING => find_min_anchor(b, meta, rules, |t| eq_id(&t.factory, FACTORY_BUILDING)),
        _ => None,
    }
}

fn find_min_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    ok: impl Fn(&Techno) -> bool,
) -> Option<(i32, i32)> {
    let mut best: Option<(u32, i32, i32)> = None;
    for unit in b.units() {
        if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(techno) = rules.get(tid) else {
            continue;
        };
        if !ok(techno) {
            continue;
        }
        match best {
            Some((id, _, _)) if unit.id >= id => {}
            _ => best = Some((unit.id, unit.x, unit.y)),
        }
    }
    best.map(|(_, x, y)| (x, y))
}

/// Stable minimum shipyard id among those with a free Chebyshev-1 water exit.
fn find_shipyard_exit(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
) -> Option<(i32, i32)> {
    let mut best: Option<(u32, i32, i32)> = None;
    for unit in b.units() {
        if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(techno) = rules.get(tid) else {
            continue;
        };
        if !is_shipyard(techno) {
            continue;
        }
        let (w, h) = live_foundation(b, unit.id, Some(tid));
        let Some((ex, ey)) = b.water_exit(unit.x, unit.y, w, h) else {
            continue;
        };
        match best {
            Some((id, _, _)) if unit.id >= id => {}
            _ => best = Some((unit.id, ex, ey)),
        }
    }
    best.map(|(_, x, y)| (x, y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{NavalProfile, Quarters, Special};

    fn bare_vehicle(id: &str, naval: bool, mobility: u8) -> Techno {
        Techno {
            id: id.into(),
            index: 0,
            kind: KIND_VEHICLE,
            strength: 200,
            speed: 4,
            sight: 4,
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
            undeploys_into: String::new(),
            passengers: 0,
            size: 1,
            size_limit: 1,
            open_topped: false,
            brace: false,
            special: Special::default(),
            spin: None,
            quarters: Quarters::default(),
            naval: NavalProfile {
                naval,
                ..NavalProfile::default()
            },
            wing: None,
            movement_scale: 0,
            ignore_auto: false,
            unsellable: false,
            c4_delay: None,
            can_c4: false,
            guard_range: 0,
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
            body_turn: None,
        }
    }

    fn bare_yard(id: &str, water: bool) -> Techno {
        Techno {
            id: id.into(),
            index: 0,
            kind: KIND_BUILDING,
            strength: 1000,
            speed: 0,
            sight: 4,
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
            undeploys_into: String::new(),
            passengers: 0,
            size: 1,
            size_limit: 1,
            open_topped: false,
            brace: false,
            special: Special::default(),
            spin: None,
            quarters: Quarters::default(),
            naval: NavalProfile {
                naval: water,
                ..NavalProfile::default()
            },
            wing: None,
            movement_scale: 0,
            ignore_auto: false,
            unsellable: false,
            c4_delay: None,
            can_c4: true,
            guard_range: 0,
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
    fn rects_within_land_one_and_water_twelve() {
        assert!(rects_within((0, 0, 2, 2), (2, 0, 2, 2), 1));
        assert!(!rects_within((0, 0, 1, 1), (3, 3, 1, 1), 1));
        assert!(rects_within((0, 0, 4, 4), (10, 10, 1, 1), 12));
        assert!(!rects_within((0, 0, 4, 4), (20, 20, 1, 1), 12));
        assert!(!rects_within((0, 0, 1, 1), (0, 0, 1, 1), 0));
    }
}
