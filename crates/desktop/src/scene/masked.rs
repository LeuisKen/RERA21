//! Project only bodies that can protrude into an uncovered part of the frame.
//! These poses do not join the motion history, input or selection roster.
use super::{
    Art, DrawList, HALF_W, MaskedMobile, Pose, UNIT_VIEW_PAD, UnitDto, View, air_lift,
    building_view_pad, near_view_with_pad,
};
use crate::motion::{drive_to_screen, infantry_projection};

pub(super) fn project(
    list: &mut DrawList,
    view: &View<'_>,
    art: &Art,
    rows: &[(u16, u16)],
    size: (i32, i32),
) {
    list.appearances.clear();
    let Some(session) = view.session.filter(|_| !rows.is_empty()) else {
        list.masked.clear();
        return;
    };
    let at = |x, y| view.on_canvas(view.land.world(x, y));
    let near = |building: Option<&str>, x, y, air| {
        let (x, y) = at(x, y);
        // The reserved tile can lead the body by a whole stride. Test the
        // projected aircraft and its contact shadow independently.
        let pad = building.map_or(UNIT_VIEW_PAD + 2 * HALF_W, |type_id| {
            let (w, h, z) = art.building_shape(type_id);
            building_view_pad(w, h, z)
        });
        let left = (x - pad).max(0);
        let width = (x + pad).min(size.0) - left;
        if width <= 0 {
            return false;
        }
        let uncovered = |y| {
            near_view_with_pad(x, y, pad, size)
                && !crate::decor::shrouded(rows, left, y - pad, width, 2 * pad, size.0)
        };
        uncovered(y) || (air != 0 && uncovered(y - air_lift(air)))
    };
    let frac = list.alpha.clamp(0.0, 1.0);
    session.visit_shrouded_art(near, |name, mut unit, mobile| {
        let pose = match &mobile {
            Some(sample) => project_body(view, &unit, sample, frac),
            None => Pose::of_structure(unit.id, at(unit.x, unit.y)),
        };
        // Slots retain their string storage, not identity or status.
        if let Some(slot) = list.masked.get_mut(list.appearances.len()) {
            let mut key = slot.1.type_id.take().unwrap_or_default();
            if key != name {
                key.clear();
                key.push_str(name);
            }
            unit.type_id = Some(key);
            *slot = (pose, unit);
        } else {
            unit.type_id = Some(name.to_owned());
            list.masked.push((pose, unit));
        }
        list.appearances.push(mobile);
    });
    list.masked.truncate(list.appearances.len());
}

fn project_body(view: &View<'_>, unit: &UnitDto, sample: &MaskedMobile, frac: f64) -> Pose {
    let mut pose = Pose::of_structure(unit.id, view.on_canvas(view.land.world(unit.x, unit.y)));
    let deck = view
        .session
        .map_or(0, |s| s.deck_elevation(unit.id, unit.x, unit.y));
    if let Some((age, facing)) = sample.walk {
        pose.frame = age.saturating_add(1);
        pose.facing = facing;
    }
    let (dx, dy) = sample.track.map_or((0.0, 0.0), |track| {
        let [a, b] = track.offsets;
        let at = |x: i16, y: i16| f64::from(x) + (f64::from(y) - f64::from(x)) * frac;
        (at(a.0, b.0), at(a.1, b.1))
    });
    if unit.kind == super::KIND_INFANTRY && unit.air_height != 0 {
        let (point, lift) = infantry_projection(
            view.land,
            (unit.x, unit.y),
            f64::from(deck),
            (dx, dy),
            unit.air_height,
        );
        (pose.x, pose.y) = view.on_canvas(point);
        pose.shadow_drop = lift;
    } else {
        if let Some(track) = sample.track {
            let foot = (
                f64::from(unit.x) + dx / 256.0,
                f64::from(unit.y) + dy / 256.0,
            );
            (pose.x, pose.y) = drive_to_screen(
                view.land,
                foot,
                track.heights,
                frac,
                view.cam,
                f64::from(deck),
            );
        } else {
            (pose.x, pose.y) = view.on_canvas(view.land.world_lifted(unit.x, unit.y, deck));
        }
        pose.shadow_drop = air_lift(unit.air_height);
        pose.y -= pose.shadow_drop;
        if sample.hover > 0 {
            pose.apply_hover(sample.floor, sample.hover);
        }
    }
    pose
}
