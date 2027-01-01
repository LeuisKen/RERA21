//! Attached status markers follow the visible carrier, including movement.

use super::{KIND_BASE, Snapshot, unit_by_id, unit_in_view};
use crate::art::{Anchor, Art, Attachment, AttachmentLayer, Fuse};
use crate::canvas::Canvas;
use crate::library::Library;
use crate::motion::Pose;
use rera21_match::battle::BattleSession;

pub(super) fn queue_attachments(
    layer: &mut AttachmentLayer,
    lib: &Library,
    art: &mut Art,
    units: &[rera21_match::battle::UnitDto],
    poses: &[Pose],
    view: &super::View<'_>,
    size: (i32, i32),
) {
    let Some(session) = view.session else { return };
    let temporary = session
        .visible_control_markers()
        .map(|(_, id, age)| (id, age, Attachment::Controlled));
    let permanent = session
        .visible_permanent_control()
        .map(|(id, age)| (id, age, Attachment::Permanent));
    let drains = session
        .visible_timed_drains()
        .map(|(source, _, age)| (source, age, Attachment::Drain));
    for (id, age, kind) in temporary.chain(permanent).chain(drains) {
        let Some(pose) = crate::input::pose_by_id(poses, id) else {
            continue;
        };
        let Some(unit) = unit_by_id(units, id) else {
            continue;
        };
        let tid = super::unit_type_id_ref(unit);
        let Some(([x, y, floor], _)) = session.surface_position(id) else {
            continue;
        };
        // Positions are relative to cell centres. A moving carrier may
        // already reserve another cell while crossing a local light.
        let mut cell = ((x + 128).div_euclid(256), (y + 128).div_euclid(256));
        let structure = unit.kind == KIND_BASE;
        let (center, offset) = if matches!(kind, Attachment::Drain) {
            ((pose.x, pose.y), 0)
        } else if structure {
            let (w, h, height) = art.building_shape(tid);
            cell = (unit.x + w / 2, unit.y + h / 2);
            (
                (pose.x + (w - h) * 15, pose.y + (w + h - 2) * 15 / 2),
                15 * height,
            )
        } else {
            let z = floor.saturating_add_unsigned(unit.air_height);
            ((pose.x, pose.y), art.control_offsets(tid).lifts(z).0)
        };
        let lift = crate::motion::height_pixels(f64::from(floor)) + pose.shadow_drop;
        layer.queue(
            art,
            lib,
            view,
            size,
            Anchor {
                id,
                age,
                kind,
                position: (center.0, center.1.saturating_sub(offset)),
                lift: lift.saturating_add(offset),
                cell: view.ground(cell.0, cell.1),
                structure,
            },
        );
    }
}

pub(super) fn draw_charges(
    c: &mut Canvas,
    lib: &Library,
    art: &mut Art,
    snap: &Snapshot<'_>,
    poses: &[Pose],
    session: &BattleSession,
) {
    for pose in poses {
        let Some(left) = session.charge_ticks(pose.id) else {
            continue;
        };
        let Some(unit) = unit_by_id(snap.units, pose.id) else {
            continue;
        };
        if unit.hp <= 0 || !unit_in_view(unit, pose.x, pose.y, art, c.field_size()) {
            continue;
        }
        let fuse = Fuse {
            left,
            duration: session.charge_duration(),
        };
        // A structure carries its status at the north corner of the
        // anchor cell. Foundation size only affects its targeting point.
        let lift = if unit.kind == KIND_BASE { 15 } else { 0 };
        let at = (pose.x, pose.y - lift);
        art.paint_charge(c, lib, unit.id, snap.tick, fuse, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_session_skips_radiation_and_charges_without_art() {
        // No battle → radiation_active false, charge_ticks None, explored false.
        let session = BattleSession::new();
        assert!(!session.radiation_active());
        assert_eq!(session.radiation_at(0, 0), 0);
        assert_eq!(session.charge_ticks(1), None);
    }
}
