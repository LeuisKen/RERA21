//! Attached status markers follow the visible carrier, including movement.

use super::{KIND_BASE, Snapshot, unit_by_id, unit_in_view};
use crate::art::Art;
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
) {
    for pose in poses {
        let Some(left) = session.charge_ticks(pose.id) else {
            continue;
        };
        let Some(unit) = unit_by_id(snap.units, pose.id) else {
            continue;
        };
        if unit.hp <= 0 || !unit_in_view(unit, pose.x, pose.y, art) {
            continue;
        }
        let size = (unit.kind == KIND_BASE)
            .then(|| session.structure_size(unit.id))
            .flatten();
        art.paint_charge(
            c,
            lib,
            unit.id,
            snap.tick,
            session.charge_duration(),
            left,
            (pose.x, pose.y),
            size,
        );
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
