//! Weapon factory layers: matching rear → product → front and active overlays.
//!
//! BibShape stays on the separate underlay pass. Callers probe `Art::factory_door`
//! before swallowing a product so a missing door pair falls back to the normal
//! building sprite and never hides the vehicle.

use std::collections::{HashMap, HashSet};

use rera21_match::battle::{BattleSession, UnitDto};

use crate::art::{Art, DoorPose, Playback};
use crate::canvas::Canvas;
use crate::library::Library;
use crate::motion::Pose;

use super::{
    KIND_BASE, KIND_VEHICLE, View, is_synthetic, note_missing, unit_by_id, unit_hp_max,
    unit_in_view, unit_turret_yaw, unit_type_id_ref,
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
    let pose = crate::input::pose_by_id(poses, vehicle_id)?;
    let unit = unit_by_id(units, vehicle_id)?;
    if unit.kind != KIND_VEHICLE || unit.hp <= 0 {
        return None;
    }
    Some((unit, pose.x, pose.y))
}

/// Product may sit between door layers only when present, living, vehicle, in view.
pub(super) fn delivery_product_paintable(
    size: (i32, i32),
    units: &[UnitDto],
    poses: &[Pose],
    vehicle_id: u32,
    art: &Art,
) -> bool {
    let Some((unit, x, y)) = delivery_product_present(units, poses, vehicle_id) else {
        return false;
    };
    unit_in_view(unit, x, y, art, size)
}

/// Borrowed inputs for one Bib-pass factory door probe.
pub(super) struct DoorPlanCtx<'a> {
    pub size: (i32, i32),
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
    let damaged = art
        .building_damage(
            Some(ctx.session),
            ctx.type_id,
            ctx.unit.hp,
            unit_hp_max(ctx.unit),
        )
        .layers;
    let clock = Playback::of(ctx.tick, ctx.unit.id);
    let door = DoorPose {
        elapsed,
        damaged,
        roof,
    };
    let owner = art.unit_owner(Some(ctx.session), ctx.unit);
    // Short-lived probe — borrow ends before maps are updated.
    // Either layer missing → Art returns None for both; fall back to body sprite.
    if art
        .factory_door(lib, ctx.type_id, owner, clock, door, false)
        .is_none()
    {
        return;
    }

    let paint_vehicle = delivery_product_paintable(ctx.size, ctx.units, ctx.poses, vehicle_id, art);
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
    pub view: &'a View<'a>,
    pub units: &'a [UnitDto],
    pub poses: &'a [Pose],
    pub factory: &'a UnitDto,
    pub factory_pose: &'a Pose,
    pub type_id: &'a str,
    pub plan: DoorPlan,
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
    let View {
        land,
        session,
        tick,
        light,
        ..
    } = *ctx.view;
    let damaged = art
        .building_damage(
            session,
            unit_type_id_ref(ctx.factory),
            ctx.factory.hp,
            unit_hp_max(ctx.factory),
        )
        .layers;
    let clock = Playback::of(tick, ctx.factory.id);
    let owner = art.unit_owner(session, ctx.factory);
    let roof = session.is_some_and(|s| s.factory_roof_open(ctx.factory.id));
    let door = DoorPose {
        elapsed: ctx.plan.elapsed,
        damaged,
        roof,
    };

    let Some((under, uox, uoy)) = art.factory_door(lib, ctx.type_id, owner, clock, door, false)
    else {
        return false;
    };
    let lift = i32::from(land.z_at(ctx.factory.x, ctx.factory.y)) * super::HALF_H;
    // These layers occlude neighbours. Our own product stays between them.
    let at = (ctx.factory_pose.x + uox, ctx.factory_pose.y + uoy);
    walls.begin_structure();
    walls.blit_structure(
        c,
        under,
        at,
        lift,
        light.body(land, ctx.factory, ctx.factory_pose.flash_q8),
        255,
    );
    walls.register(under, at, lift);

    if ctx.plan.paint_vehicle
        && let Some(vpose) = crate::input::pose_by_id(ctx.poses, ctx.plan.vehicle_id)
        && let Some(vehicle) = unit_by_id(ctx.units, ctx.plan.vehicle_id)
    {
        let vtype = unit_type_id_ref(vehicle);
        if !vtype.is_empty() && !is_synthetic(vtype) {
            let sprite = if roof {
                // Use the flight controller's live yaw and HVA phase during the lift.
                super::unit_sprite(lib, art, ctx.view, ctx.poses, vehicle, vpose, (None, None))
            } else {
                art.sprite(
                    lib,
                    vtype,
                    vehicle.kind,
                    art.unit_owner(session, vehicle),
                    FACTORY_EXIT_FACING,
                    vpose.frame,
                    unit_turret_yaw(session, vehicle),
                )
            };
            if let Some((img, ox, oy)) = sprite {
                c.blit_gain(
                    img,
                    vpose.x + ox,
                    vpose.y + oy,
                    light.body(land, vehicle, vpose.flash_q8),
                );
            } else {
                note_missing(vtype);
            }
        }
    }

    let Some((front, fox, foy)) = art.factory_door(lib, ctx.type_id, owner, clock, door, true)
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
        light.body(land, ctx.factory, ctx.factory_pose.flash_q8),
        255,
    );
    walls.register(front, at, lift);
    true
}

#[cfg(test)]
mod tests;
