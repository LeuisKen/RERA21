//! Shipyard gates, water adjacency, and naval exit anchors for production.

use std::collections::HashMap;

use super::catalog::{
    PrimaryState, P_AIR, P_BUILDING, P_INFANTRY, P_SHIP, P_WAR, is_aircraft_factory,
    is_pad_aircraft,
};
use super::{
    Battle, FACTORY_BUILDING, FACTORY_INFANTRY, FACTORY_UNIT, KIND_BUILDING, KIND_INFANTRY,
    KIND_VEHICLE, Rules, SIDE_PLAYER, Techno, Unit, UnitMeta, eq_id, live_foundation,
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

/// Chebyshev distance between nearest cells of two footprints (overlap → 0, touch → 1).
pub(super) fn chebyshev_rect_distance(
    (ax, ay, aw, ah): (i32, i32, i32, i32),
    (bx, by, bw, bh): (i32, i32, i32, i32),
) -> i32 {
    let aw = aw.max(1);
    let ah = ah.max(1);
    let bw = bw.max(1);
    let bh = bh.max(1);
    let a_x2 = ax.saturating_add(aw.saturating_sub(1));
    let a_y2 = ay.saturating_add(ah.saturating_sub(1));
    let b_x2 = bx.saturating_add(bw.saturating_sub(1));
    let b_y2 = by.saturating_add(bh.saturating_sub(1));
    let dx = if ax > b_x2 {
        ax.saturating_sub(b_x2)
    } else if bx > a_x2 {
        bx.saturating_sub(a_x2)
    } else {
        0
    };
    let dy = if ay > b_y2 {
        ay.saturating_sub(b_y2)
    } else if by > a_y2 {
        by.saturating_sub(a_y2)
    } else {
        0
    };
    dx.max(dy)
}

/// Foundations within place reach of `adjacent` (1..=64); `adjacent <= 0` never matches.
///
/// Reach uses inclusive far bound `origin + size + Adjacent` (matches 4×4@(10,10)
/// Adjacent=2 → (16,16) in range, (17,10) out). Equivalent to nearest-cell
/// Chebyshev distance `<= adjacent + 1` with distance 1 = edge/corner touch.
pub(super) fn rects_within(
    a: (i32, i32, i32, i32),
    b: (i32, i32, i32, i32),
    adjacent: i32,
) -> bool {
    if adjacent <= 0 {
        return false;
    }
    chebyshev_rect_distance(a, b) <= adjacent.saturating_add(1)
}

/// True when `side` may contribute a placement anchor for the player.
/// Own side always; other sides only under ally-build + living alliance.
fn placement_anchor_side(b: &Battle, side: u8, ally_build: bool) -> bool {
    if side == SIDE_PLAYER {
        return true;
    }
    ally_build && b.allied(SIDE_PLAYER, side)
}

/// Own: living BaseNormal (default yes; untyped pads still anchor).
/// Ally: alliance + option, then both `EligibileForAllyBuilding` (default no) and BaseNormal.
pub(super) fn adjacent_to_own(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    adjacent: i32,
    ally_build: bool,
) -> bool {
    for unit in b.units() {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        if !placement_anchor_side(b, unit.side, ally_build) {
            continue;
        }
        let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
        let ally = unit.side != SIDE_PLAYER;
        if ally {
            // Ally pads need a typed building with both flags; unknown → refuse.
            let Some(techno) = tid.and_then(|id| rules.get(id)) else {
                continue;
            };
            if !rules.allows_ally_placement(techno.index) {
                continue;
            }
            if !rules.base_normal(techno.index) {
                continue;
            }
        } else if let Some(id) = tid {
            // Own typed buildings need BaseNormal; untyped pads still anchor.
            if let Some(techno) = rules.get(id) {
                if !rules.base_normal(techno.index) {
                    continue;
                }
            }
        }
        let (ow, oh) = live_foundation(b, unit.id, tid);
        if rects_within((x, y, w, h), (unit.x, unit.y, ow, oh), adjacent) {
            return true;
        }
    }
    false
}

/// Factory exit / reinforce origin `(x, y, producer_id)`.
/// Naval products require a shipyard with a free water exit; never falls back to `(0,0)`.
/// Prefers the crowned primary when it still qualifies.
pub(super) fn find_factory_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    product: &Techno,
    primary: &PrimaryState,
) -> Option<(i32, i32, u32)> {
    match product.kind {
        KIND_INFANTRY => find_preferred_anchor(
            b,
            meta,
            rules,
            primary.get(P_INFANTRY),
            |t| eq_id(&t.factory, FACTORY_INFANTRY),
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_VEHICLE if is_pad_aircraft(rules, product) => find_preferred_anchor(
            b,
            meta,
            rules,
            primary.get(P_AIR),
            is_aircraft_factory,
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_VEHICLE if needs_shipyard(product) => find_preferred_anchor(
            b,
            meta,
            rules,
            primary.get(P_SHIP),
            is_shipyard,
            |u, tid, _| {
                let (w, h) = live_foundation(b, u.id, Some(tid));
                b.water_exit(u.x, u.y, w, h)
            },
        ),
        KIND_VEHICLE => find_preferred_anchor(
            b,
            meta,
            rules,
            primary.get(P_WAR),
            is_war_factory,
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_BUILDING => find_preferred_anchor(
            b,
            meta,
            rules,
            primary.get(P_BUILDING),
            |t| eq_id(&t.factory, FACTORY_BUILDING),
            |u, _, _| Some((u.x, u.y)),
        ),
        _ => None,
    }
}

fn find_preferred_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    prefer: Option<u32>,
    ok: impl Fn(&Techno) -> bool,
    exit_at: impl Fn(&Unit, &str, &Techno) -> Option<(i32, i32)>,
) -> Option<(i32, i32, u32)> {
    let mut best: Option<(u32, i32, i32)> = None;
    let mut preferred: Option<(u32, i32, i32)> = None;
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
        let Some((ex, ey)) = exit_at(unit, tid, techno) else {
            continue;
        };
        if prefer == Some(unit.id) {
            preferred = Some((unit.id, ex, ey));
        }
        match best {
            Some((id, _, _)) if unit.id >= id => {}
            _ => best = Some((unit.id, ex, ey)),
        }
    }
    preferred
        .or(best)
        .map(|(id, x, y)| (x, y, id))
}

#[cfg(test)]
mod tests {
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
            naval: bare_naval(naval),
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
            naval: bare_naval(water),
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

    #[test]
    fn adjacent_reach_four_by_four_at_ten() {
        // 4×4@(10,10) → cells [10..13]; Adjacent=2 reaches (16,16), not (17,10).
        let pad = (10, 10, 4, 4);
        assert_eq!(chebyshev_rect_distance((16, 16, 1, 1), pad), 3);
        assert_eq!(chebyshev_rect_distance((17, 10, 1, 1), pad), 4);
        assert!(rects_within((16, 16, 1, 1), pad, 2));
        assert!(!rects_within((17, 10, 1, 1), pad, 2));
        assert!(!rects_within((16, 16, 1, 1), pad, 1));
        assert_eq!(10 + 4 + 2, 16, "inclusive far bound origin+size+Adjacent");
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
        assert!(placement_anchor_side(&b, rera21_sim::battle::SIDE_ALLY, true));
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 1), (1, 1), (4, 2)]));
        assert!(placement_anchor_side(&b, 1, true));
        assert!(!placement_anchor_side(&b, 4, true));
        assert!(!placement_anchor_side(&b, 2, true));
    }
}
