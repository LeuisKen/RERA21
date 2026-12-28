//! Attached status markers follow the visible carrier, including movement.

use super::{KIND_BASE, Snapshot, unit_by_id, unit_in_view};
use crate::art::{Art, Attachment, Fuse};
use crate::canvas::Canvas;
use crate::library::Library;
use crate::motion::Pose;
use rera21_match::battle::BattleSession;

pub(super) fn draw_charges(
    c: &mut Canvas,
    lib: &Library,
    art: &mut Art,
    snap: &Snapshot<'_>,
    poses: &[Pose],
    session: &BattleSession,
    selected: &[u32],
) {
    let temporary = session
        .visible_control_markers()
        .map(|(source, id, age)| (id, age, source, Attachment::Controlled));
    let permanent = session
        .visible_permanent_control()
        .map(|(id, age)| (id, age, None, Attachment::Permanent));
    for (id, age, source, attachment) in temporary.chain(permanent) {
        let Some(pose) = crate::input::pose_by_id(poses, id) else {
            continue;
        };
        let Some(unit) = unit_by_id(snap.units, id) else {
            continue;
        };
        let tid = super::unit_type_id_ref(unit);
        let position = if unit.kind == KIND_BASE {
            let (w, h, height) = art.building_shape(tid);
            (
                pose.x + (w - h) * 15,
                pose.y + (w + h - 2) * 15 / 2 - 15 * height,
            )
        } else {
            let floor = session.surface_position(id).map_or(0, |(p, _)| p[2]);
            let z = floor.saturating_add_unsigned(unit.air_height);
            (pose.x, pose.y - art.ring_lift(tid, z))
        };
        if let Some(source) = source
            && (age < art.control_flash()
                || selected.binary_search(&source).is_ok()
                || selected.binary_search(&id).is_ok())
            && let Some(origin) = crate::input::pose_by_id(poses, source)
            && let Some(owner) = unit_by_id(snap.units, source)
        {
            let color = art.beam_house_rgb(owner.side);
            super::beams::draw_control(c, (origin.x, origin.y - 15), (pose.x, pose.y), color, age);
        }
        art.paint_attached(c, lib, id, age, position, attachment);
    }
    for (source, _) in session.visible_drains() {
        if let Some(pose) = crate::input::pose_by_id(poses, source) {
            art.paint_attached(
                c,
                lib,
                source,
                snap.tick,
                (pose.x, pose.y),
                Attachment::Drain,
            );
        }
    }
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
