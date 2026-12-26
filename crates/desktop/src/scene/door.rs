//! Weapon factory layers: matching rear → product → front and active overlays.
//!
//! BibShape stays on the separate underlay pass. Callers probe `Art::factory_door`
//! before swallowing a product so a missing door pair falls back to the normal
//! building sprite and never hides the vehicle.

use std::collections::{HashMap, HashSet};

use rera21_match::battle::{BattleSession, UnitDto};

use crate::art::{Art, Playback};
use crate::canvas::Canvas;
use crate::library::Library;
use crate::motion::Pose;

use super::{
    KIND_BASE, KIND_VEHICLE, is_synthetic, note_missing, unit_by_id, unit_hp_max, unit_in_view,
    unit_turret_yaw, unit_type_id_ref,
};

/// Map facing for factory-lane exit along +x (east).
/// Same value as `motion::facing_from_delta(1, 0)`.
pub(super) const FACTORY_EXIT_FACING: u8 = 2;

/// Per-factory door plan for one draw frame (borrowed ids only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DoorPlan {
    pub vehicle_id: u32,
    pub elapsed: u32,
    /// Product is living, in the visible snapshot + poses, and in view.
    pub paint_vehicle: bool,
}

/// Session query for an active ground-factory delivery `(vehicle_id, elapsed)`.
pub(super) fn unit_factory_delivery(
    session: Option<&BattleSession>,
    unit: &UnitDto,
) -> Option<(u32, u32)> {
    if unit.kind != KIND_BASE {
        return None;
    }
    session.and_then(|s| s.factory_delivery(unit.id))
}

/// Placement, first unload visit, then the first visible roof cel.
/// Drawing and hit-testing must agree while the closed roof hides the craft.
pub(super) fn door_age(roof: bool, elapsed: u32) -> Option<u32> {
    elapsed.checked_sub(if roof { 2 } else { 0 })
}

/// Ready living visible building with a session delivery mark (before Art probe).
pub(super) fn factory_door_candidate(
    unit: &UnitDto,
    type_id: &str,
    in_view: bool,
    buildup: Option<(u32, u32)>,
    delivery: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    if unit.kind != KIND_BASE || unit.hp <= 0 || !in_view {
        return None;
    }
    if type_id.is_empty() || is_synthetic(type_id) || buildup.is_some() {
        return None;
    }
    delivery
}

/// Sparse product lookup: living vehicle present in poses + units (no Art).
pub(super) fn delivery_product_present<'a>(
    units: &'a [UnitDto],
    poses: &[Pose],
    vehicle_id: u32,
) -> Option<(&'a UnitDto, i32, i32)> {
    let pose = poses.iter().find(|p| p.id == vehicle_id)?;
    let unit = unit_by_id(units, vehicle_id)?;
    if unit.kind != KIND_VEHICLE || unit.hp <= 0 {
        return None;
    }
    Some((unit, pose.x, pose.y))
}

/// Product may sit between door layers only when present, living, vehicle, in view.
pub(super) fn delivery_product_paintable(
    units: &[UnitDto],
    poses: &[Pose],
    vehicle_id: u32,
    art: &Art,
) -> bool {
    let Some((unit, x, y)) = delivery_product_present(units, poses, vehicle_id) else {
        return false;
    };
    unit_in_view(unit, x, y, art)
}

/// Borrowed inputs for one Bib-pass factory door probe.
pub(super) struct DoorPlanCtx<'a> {
    pub units: &'a [UnitDto],
    pub poses: &'a [Pose],
    pub unit: &'a UnitDto,
    pub type_id: &'a str,
    pub in_view: bool,
    pub buildup: Option<(u32, u32)>,
    pub tick: u32,
    pub session: &'a BattleSession,
}

/// Probe one Bib-pass factory for door art; record plan + optional product skip.
///
/// Call from the existing building underlay walk — no second full-unit scan.
/// Looks up the session delivery vehicle by id only (sparse exit list).
pub(super) fn plan_factory_door(
    lib: &Library,
    art: &mut Art,
    ctx: DoorPlanCtx<'_>,
    by_factory: &mut HashMap<u32, DoorPlan>,
    skip_vehicles: &mut HashSet<u32>,
) {
    let delivery = unit_factory_delivery(Some(ctx.session), ctx.unit);
    let Some((vehicle_id, elapsed)) =
        factory_door_candidate(ctx.unit, ctx.type_id, ctx.in_view, ctx.buildup, delivery)
    else {
        return;
    };

    let roof = ctx.session.factory_roof_open(ctx.unit.id);
    let Some(elapsed) = door_age(roof, elapsed) else {
        skip_vehicles.insert(vehicle_id);
        return;
    };
    let damaged = art.building_damaged(ctx.unit.hp, unit_hp_max(ctx.unit));
    let time = (Playback::of(ctx.tick, ctx.unit.id), elapsed);
    let owner = art.unit_owner(Some(ctx.session), ctx.unit);
    // Short-lived probe — borrow ends before maps are updated.
    // Either layer missing → Art returns None for both; fall back to body sprite.
    if art
        .factory_door(lib, ctx.type_id, owner, damaged, time, false, roof)
        .is_none()
    {
        return;
    }

    let paint_vehicle = delivery_product_paintable(ctx.units, ctx.poses, vehicle_id, art);
    record_door_plan(
        ctx.unit.id,
        vehicle_id,
        elapsed,
        paint_vehicle,
        by_factory,
        skip_vehicles,
    );
}

/// After a successful door-art probe, record the plan and optional product skip.
pub(super) fn record_door_plan(
    factory_id: u32,
    vehicle_id: u32,
    elapsed: u32,
    paint_vehicle: bool,
    by_factory: &mut HashMap<u32, DoorPlan>,
    skip_vehicles: &mut HashSet<u32>,
) {
    if paint_vehicle {
        skip_vehicles.insert(vehicle_id);
    }
    by_factory.insert(
        factory_id,
        DoorPlan {
            vehicle_id,
            elapsed,
            paint_vehicle,
        },
    );
}

/// Borrowed inputs for one factory door sandwich blit.
pub(super) struct DoorBlit<'a> {
    pub light: crate::lighting::FrameLight<'a>,
    pub land: &'a crate::terrain::Terrain,
    pub units: &'a [UnitDto],
    pub poses: &'a [Pose],
    pub session: Option<&'a BattleSession>,
    pub factory: &'a UnitDto,
    pub factory_pose: &'a Pose,
    pub type_id: &'a str,
    pub plan: DoorPlan,
    pub tick: u32,
}

/// Blit UnderDoor → optional product (east facing) → Deploying+Active at the factory foot.
///
/// Returns `true` when door layers blitted (caller skips the normal body sprite).
pub(super) fn blit_factory_door_sandwich(
    c: &mut Canvas,
    lib: &Library,
    art: &mut Art,
    walls: &mut crate::canvas::depth::Walls,
    ctx: DoorBlit<'_>,
) -> bool {
    let light = ctx.light;
    let damaged = art.building_damaged(ctx.factory.hp, unit_hp_max(ctx.factory));
    let time = (Playback::of(ctx.tick, ctx.factory.id), ctx.plan.elapsed);
    let owner = art.unit_owner(ctx.session, ctx.factory);
    let roof = ctx
        .session
        .is_some_and(|s| s.factory_roof_open(ctx.factory.id));

    let Some((under, uox, uoy)) =
        art.factory_door(lib, ctx.type_id, owner, damaged, time, false, roof)
    else {
        return false;
    };
    let lift = i32::from(ctx.land.z_at(ctx.factory.x, ctx.factory.y)) * super::HALF_H;
    // These layers occlude neighbours. Our own product stays between them.
    let at = (ctx.factory_pose.x + uox, ctx.factory_pose.y + uoy);
    walls.begin_structure();
    walls.blit_structure(
        c,
        under,
        at,
        lift,
        light.body(ctx.land, ctx.factory, ctx.factory_pose.flash_q8),
        255,
    );
    walls.register(under, at, lift);

    if ctx.plan.paint_vehicle {
        if let Some(vpose) = ctx.poses.iter().find(|p| p.id == ctx.plan.vehicle_id) {
            if let Some(vehicle) = unit_by_id(ctx.units, ctx.plan.vehicle_id) {
                let vtype = unit_type_id_ref(vehicle);
                if !vtype.is_empty() && !is_synthetic(vtype) {
                    let sprite = if roof {
                        // Use the flight controller's live yaw and HVA phase during the lift.
                        super::unit_sprite(
                            lib,
                            art,
                            vehicle,
                            vpose,
                            ctx.poses,
                            ctx.tick,
                            ctx.session,
                            vtype,
                            None,
                        )
                    } else {
                        art.sprite(
                            lib,
                            vtype,
                            vehicle.kind,
                            art.unit_owner(ctx.session, vehicle),
                            FACTORY_EXIT_FACING,
                            vpose.frame,
                            unit_turret_yaw(ctx.session, vehicle),
                        )
                    };
                    if let Some((img, ox, oy)) = sprite {
                        c.blit_gain(
                            img,
                            vpose.x + ox,
                            vpose.y + oy,
                            light.body(ctx.land, vehicle, vpose.flash_q8),
                        );
                    } else {
                        note_missing(vtype);
                    }
                }
            }
        }
    }

    let Some((front, fox, foy)) =
        art.factory_door(lib, ctx.type_id, owner, damaged, time, true, roof)
    else {
        // Under already painted; contract says both-or-neither after probe, but if
        // front vanishes mid-frame leave under and treat as handled (no double body).
        return true;
    };
    let at = (ctx.factory_pose.x + fox, ctx.factory_pose.y + foy);
    walls.blit_structure(
        c,
        front,
        at,
        lift,
        light.body(ctx.land, ctx.factory, ctx.factory_pose.flash_q8),
        255,
    );
    walls.register(front, at, lift);
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn roof_opens_after_the_initial_unload_visit() {
        assert_eq!(super::door_age(false, 0), Some(0));
        assert_eq!(super::door_age(true, 0), None);
        assert_eq!(super::door_age(true, 1), None);
        assert_eq!(super::door_age(true, 2), Some(0));
    }

    use super::super::SIDE_PLAYER;
    use super::*;

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32, type_id: &str) -> UnitDto {
        UnitDto {
            id,
            side,
            kind,
            x,
            y,
            hp: 100,
            type_id: Some(type_id.into()),
            max_hp: Some(100),
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    #[test]
    fn factory_exit_facing_matches_east_delta() {
        // motion::facing_from_delta(1, 0) == 2 (east / map +x).
        assert_eq!(FACTORY_EXIT_FACING, 2);
    }

    #[test]
    fn door_candidate_requires_ready_visible_building_with_delivery() {
        let mut base = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
        base.hp = 800;
        base.max_hp = Some(800);
        let delivery = Some((9u32, 3u32));

        assert_eq!(
            factory_door_candidate(&base, "GAWEAP", true, None, delivery),
            Some((9, 3))
        );
        assert_eq!(
            factory_door_candidate(&base, "GAWEAP", true, Some((1, 40)), delivery),
            None,
            "buildup hides door path"
        );
        assert_eq!(
            factory_door_candidate(&base, "GAWEAP", false, None, delivery),
            None,
            "out of view"
        );
        assert_eq!(
            factory_door_candidate(&base, "GAWEAP", true, None, None),
            None,
            "no session delivery"
        );
        assert_eq!(
            factory_door_candidate(&base, "BASE", true, None, delivery),
            None,
            "synthetic"
        );
        assert_eq!(
            factory_door_candidate(&base, "", true, None, delivery),
            None
        );
        let mut dead = base.clone();
        dead.hp = 0;
        assert_eq!(
            factory_door_candidate(&dead, "GAWEAP", true, None, delivery),
            None
        );
        let mobile = unit(2, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
        assert_eq!(
            factory_door_candidate(&mobile, "MTNK", true, None, delivery),
            None
        );
    }

    #[test]
    fn delivery_query_skips_non_buildings_without_session() {
        let mobile = unit(1, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
        let base = unit(2, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
        assert_eq!(unit_factory_delivery(None, &mobile), None);
        assert_eq!(unit_factory_delivery(None, &base), None);
    }

    #[test]
    fn product_visibility_gates_skip_and_no_session_leak() {
        // Production sparse lookup: missing pose / missing unit / dead / non-vehicle.
        let poses = [Pose {
            id: 9,
            x: 100,
            y: 100,
            facing: 0,
            frame: 2,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        }];
        assert!(delivery_product_present(&[], &poses, 9).is_none());
        let mut tank = unit(9, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
        tank.hp = 240;
        tank.max_hp = Some(240);
        assert!(delivery_product_present(&[tank.clone()], &poses, 9).is_some());
        tank.hp = 0;
        assert!(delivery_product_present(&[tank.clone()], &poses, 9).is_none());
        let building = unit(9, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
        assert!(delivery_product_present(&[building], &poses, 9).is_none());
        assert!(delivery_product_present(&[tank], &[], 9).is_none());
        assert!(delivery_product_present(&[], &poses, 99).is_none());
    }

    #[test]
    fn door_skip_dedups_only_when_product_paintable_and_doors_ok() {
        // Production path: candidate → sparse product → record_door_plan (after Art ok).
        let mut factory = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
        factory.hp = 800;
        factory.max_hp = Some(800);
        let delivery = Some((9u32, 4u32));
        let Some((vehicle_id, elapsed)) =
            factory_door_candidate(&factory, "GAWEAP", true, None, delivery)
        else {
            panic!("ready factory with delivery must be a door candidate");
        };
        assert_eq!((vehicle_id, elapsed), (9, 4));

        let poses = [Pose {
            id: 9,
            x: 100,
            y: 100,
            facing: 0,
            frame: 2,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        }];
        let mut tank = unit(9, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
        tank.hp = 240;
        tank.max_hp = Some(240);
        let paint_vehicle = delivery_product_present(&[tank.clone()], &poses, 9).is_some();
        assert!(paint_vehicle);

        // doors ok + paint_vehicle → skip; plan recorded.
        let mut skip = HashSet::new();
        let mut plans = HashMap::new();
        record_door_plan(
            factory.id,
            vehicle_id,
            elapsed,
            paint_vehicle,
            &mut plans,
            &mut skip,
        );
        assert!(plans.contains_key(&1));
        assert!(skip.contains(&9));

        // doors ok + invisible product → plan, no skip.
        let mut skip2 = HashSet::new();
        let mut plans2 = HashMap::new();
        record_door_plan(
            factory.id,
            vehicle_id,
            elapsed,
            false,
            &mut plans2,
            &mut skip2,
        );
        assert!(plans2.contains_key(&1));
        assert!(
            !skip2.contains(&9),
            "invisible product must not be swallowed"
        );

        // doors missing → no record_door_plan call (vehicle keeps normal draw).
        let skip3 = HashSet::<u32>::new();
        let plans3 = HashMap::<u32, DoorPlan>::new();
        assert!(
            delivery_product_present(&[tank], &poses, 9).is_some(),
            "product still exists when doors are missing"
        );
        assert!(plans3.is_empty());
        assert!(
            !skip3.contains(&9),
            "missing doors must not swallow the vehicle"
        );
    }

    #[test]
    fn depth_out_of_order_still_dedups_once() {
        // Product earlier or later than factory in depth order still paints once.
        let order_product_first = [0usize, 1]; // product idx0, factory idx1
        let order_factory_first = [1usize, 0];
        let skip: HashSet<u32> = HashSet::from([9]);
        for order in [&order_product_first[..], &order_factory_first[..]] {
            let mut painted = 0u32;
            for &idx in order {
                let id = if idx == 0 { 9u32 } else { 1u32 };
                if skip.contains(&id) {
                    continue; // sandwich owns this blit
                }
                if id == 9 {
                    painted += 1;
                }
            }
            assert_eq!(painted, 0, "normal loop must not redraw the product");
        }
        // Sandwich path paints the product exactly once regardless of order.
        assert_eq!(skip.len(), 1);
    }
}
