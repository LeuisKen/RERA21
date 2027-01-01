//! Barracks doorway birth catch-up for client motion.
//!
//! When a multi-tick sample skips the door cell, the first Track would otherwise
//! snap outside and flash. Callers note the real door cell; this module seeds a
//! door→cell stride without changing sim logic. Only pass true barracks exits —
//! never opening / reinforce / other spawns.

use rera21_match::battle::UnitDto;

/// Infantry `UnitDto.kind` (same as the rest of the desktop client).
pub(super) const KIND_INFANTRY: u8 = 0;

/// First-Track seed replacing an at-cell snap when the birth door was skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorwaySeed {
    pub from_x: i32,
    pub from_y: i32,
    pub cell_x: i32,
    pub cell_y: i32,
    pub start_tick: u32,
    pub stride_dur: u16,
    pub moving: bool,
}

/// Seed a doorway walk when the first sight of the unit skipped `door`.
///
/// Returns `None` when not infantry, still on the door, or door→cell is
/// non-adjacent (do not slide through fog cells). Live `stride` / `stride_age`
/// anchor progress; a finished exit uses a one-tick visual catch-up.
pub fn try_seed((door_x, door_y): (i32, i32), unit: &UnitDto, tick: u32) -> Option<DoorwaySeed> {
    let &UnitDto {
        x: unit_x,
        y: unit_y,
        stride,
        stride_age,
        ..
    } = unit;
    if unit.kind != KIND_INFANTRY {
        return None;
    }
    if door_x == unit_x && door_y == unit_y {
        // Still on the door — ordinary snap is correct; no fake walk.
        return None;
    }
    let dx = unit_x.saturating_sub(door_x);
    let dy = unit_y.saturating_sub(door_y);
    if dx.abs().max(dy.abs()) > 1 {
        // Multi-cell jump: snap (same rule as ordinary teleports).
        return None;
    }
    if stride > 0 {
        Some(DoorwaySeed {
            from_x: door_x,
            from_y: door_y,
            cell_x: unit_x,
            cell_y: unit_y,
            start_tick: tick.saturating_sub(u32::from(stride_age)),
            stride_dur: stride,
            moving: true,
        })
    } else {
        // Entire door→exterior stride was skipped: one-tick presentation catch-up.
        Some(DoorwaySeed {
            from_x: door_x,
            from_y: door_y,
            cell_x: unit_x,
            cell_y: unit_y,
            start_tick: tick,
            stride_dur: 1,
            moving: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit((x, y): (i32, i32), kind: u8, stride: u16, stride_age: u16) -> UnitDto {
        UnitDto {
            id: 1,
            side: 0,
            kind,
            x,
            y,
            hp: 100,
            type_id: None,
            max_hp: None,
            sight: None,
            sortie: false,
            stride,
            stride_age,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    #[test]
    fn live_stride_anchors_from_door_with_age() {
        let seed = try_seed((7, 5), &unit((7, 6), KIND_INFANTRY, 8, 2), 20).expect("adjacent exit");
        assert_eq!(seed.from_x, 7);
        assert_eq!(seed.from_y, 5);
        assert_eq!(seed.cell_x, 7);
        assert_eq!(seed.cell_y, 6);
        assert_eq!(seed.start_tick, 18);
        assert_eq!(seed.stride_dur, 8);
        assert!(seed.moving);
    }

    #[test]
    fn finished_exit_uses_one_tick_catch_up() {
        let seed = try_seed((7, 5), &unit((7, 6), KIND_INFANTRY, 0, 0), 40).expect("catch-up");
        assert_eq!((seed.from_x, seed.from_y), (7, 5));
        assert_eq!((seed.cell_x, seed.cell_y), (7, 6));
        assert_eq!(seed.start_tick, 40);
        assert_eq!(seed.stride_dur, 1);
        assert!(seed.moving);
    }

    #[test]
    fn still_on_door_and_non_infantry_and_teleport_refuse() {
        assert!(try_seed((7, 5), &unit((7, 5), KIND_INFANTRY, 4, 0), 1).is_none());
        assert!(
            try_seed((7, 5), &unit((7, 6), 1, 4, 0), 1).is_none(),
            "vehicle"
        );
        assert!(
            try_seed((7, 5), &unit((7, 6), 2, 4, 0), 1).is_none(),
            "building"
        );
        assert!(
            try_seed((7, 5), &unit((9, 6), KIND_INFANTRY, 4, 0), 1).is_none(),
            "dx=2"
        );
        assert!(
            try_seed((7, 5), &unit((7, 8), KIND_INFANTRY, 4, 0), 1).is_none(),
            "dy=2"
        );
    }

    #[test]
    fn diagonal_adjacent_door_step_accepted() {
        let seed = try_seed((4, 4), &unit((5, 5), KIND_INFANTRY, 6, 1), 10).expect("diag");
        assert_eq!((seed.from_x, seed.from_y), (4, 4));
        assert_eq!((seed.cell_x, seed.cell_y), (5, 5));
        assert_eq!(seed.start_tick, 9);
        assert_eq!(seed.stride_dur, 6);
    }
}
