//! Shipyard gates, water adjacency, and naval exit anchors for production.

use std::collections::HashMap;

use super::catalog::{
    P_AIR, P_BUILDING, P_INFANTRY, P_SHIP, P_WAR, PrimaryState, is_aircraft_factory,
    is_pad_aircraft,
};
use super::{
    Battle, FACTORY_BUILDING, FACTORY_INFANTRY, FACTORY_UNIT, KIND_BUILDING, KIND_INFANTRY,
    KIND_VEHICLE, Rules, SIDE_PLAYER, Techno, Unit, UnitMeta, eq_id, live_foundation,
};
use crate::battle::foundation::Foundation;
use crate::rules::within_build_reach as rects_within;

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

/// Own side always; other sides only under ally-build + living alliance.
fn placement_anchor_side(b: &Battle, side: u8, ally_build: bool) -> bool {
    if side == SIDE_PLAYER {
        return true;
    }
    ally_build && b.allied(side, SIDE_PLAYER)
}

/// A normal own building grants reach directly. With ally building
/// enabled, eligible structures grant it independently of BaseNormal.
pub(super) fn adjacent_to_own(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    site: Foundation,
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
        let provider = tid.and_then(|id| rules.get(id));
        let own_base =
            unit.side == SIDE_PLAYER && provider.is_none_or(|t| rules.base_normal(t.index));
        let shared_base =
            ally_build && provider.is_some_and(|t| rules.allows_ally_placement(t.index));
        if !own_base && !shared_base {
            continue;
        }
        let (w, h) = live_foundation(b, unit.id, tid);
        let base = (unit.x, unit.y, w, h);
        if rects_within((site.x, site.y, site.w, site.h), base, adjacent) {
            return true;
        }
    }
    false
}

pub(super) fn shipyard_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    primary: &PrimaryState,
    rallies: Option<&super::RallyBook>,
) -> Option<(i32, i32, u32)> {
    find_preferred_anchor(
        b,
        meta,
        rules,
        SIDE_PLAYER,
        primary.get(P_SHIP),
        is_shipyard,
        |u, tid, _| {
            let (w, h) = live_foundation(b, u.id, Some(tid));
            b.shipyard_exit(u.x, u.y, w, h, rallies.and_then(|book| book.assigned(u.id)))
        },
    )
}

/// Why no yard can launch a ship. A finished yard without open water in reach
/// refuses it. One that is still under construction keeps it waiting.
pub(super) fn launch_refusal(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    side: u8,
) -> &'static str {
    let open = find_preferred_anchor(b, meta, rules, side, None, is_shipyard, |u, _, _| {
        Some((u.x, u.y))
    });
    if open.is_some() {
        super::EXIT_SEALED
    } else {
        "cannot_place"
    }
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
            SIDE_PLAYER,
            primary.get(P_INFANTRY),
            |t| eq_id(&t.factory, FACTORY_INFANTRY),
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_VEHICLE if is_pad_aircraft(rules, product) => find_preferred_anchor(
            b,
            meta,
            rules,
            SIDE_PLAYER,
            primary.get(P_AIR),
            is_aircraft_factory,
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_VEHICLE if needs_shipyard(product) => shipyard_anchor(b, meta, rules, primary, None),
        KIND_VEHICLE => find_preferred_anchor(
            b,
            meta,
            rules,
            SIDE_PLAYER,
            primary.get(P_WAR),
            is_war_factory,
            |u, _, _| Some((u.x, u.y)),
        ),
        KIND_BUILDING => find_preferred_anchor(
            b,
            meta,
            rules,
            SIDE_PLAYER,
            primary.get(P_BUILDING),
            |t| eq_id(&t.factory, FACTORY_BUILDING),
            |u, _, _| Some((u.x, u.y)),
        ),
        _ => None,
    }
}

pub(super) fn find_preferred_anchor(
    b: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    rules: &Rules,
    side: u8,
    prefer: Option<u32>,
    ok: impl Fn(&Techno) -> bool,
    exit_at: impl Fn(&Unit, &str, &Techno) -> Option<(i32, i32)>,
) -> Option<(i32, i32, u32)> {
    let mut best: Option<(u32, i32, i32)> = None;
    let mut preferred: Option<(u32, i32, i32)> = None;
    for unit in b.units() {
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(techno) = rules.get(tid) else {
            continue;
        };
        // A foundation grants its production queue immediately, but
        // delivery still needs a completed exit.
        if !ok(techno) || b.buildup(unit.id).is_some() {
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
    preferred.or(best).map(|(id, x, y)| (x, y, id))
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
            construction: None,
            burst_tail: Box::default(),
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
            speed_class: None,
            jumpjet: None,
            lift_motion: [0; 7],
            drive_acceleration: None,
            marquee: Some(true),
            selectable_combatant: true,
            search: Default::default(),
            threat_posed: None,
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
            speed_class: None,
            jumpjet: None,
            lift_motion: [0; 7],
            drive_acceleration: None,
            marquee: Some(true),
            selectable_combatant: true,
            search: Default::default(),
            threat_posed: None,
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
}
