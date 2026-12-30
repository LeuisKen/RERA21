//! Capacity policy shared by hosts, setup and the simulation.
//! Keep map slots, game owners, UI rows and paint keys separate.
pub const SOLO_MAX_SEATS: usize = 160;
pub const ONLINE_MAX_SEATS: usize = 30;
pub const ONLINE_INITIAL_SEATS: usize = 12;
pub const CLASSIC_MAX_SEATS: usize = 8;
pub const COMPACT_ROWS: usize = 8;
pub const TARGET_TEAM_SIZE: usize = 8;
pub const MAX_TEAMS: usize = SOLO_MAX_SEATS / 2;
pub const CLASSIC_TEAMS: usize = 4;
pub const CLASSIC_COLORS: usize = 8;
pub const COLOR_COUNT: usize = SOLO_MAX_SEATS;
pub const RANDOM_COLOR: u8 = u8::MAX;
// Slots 2 and 3 are reserved. Keep the extra legacy owner slot in side tables.
pub const SIDE_SLOTS: usize = SOLO_MAX_SEATS + 3;
pub const SIDE_MAX: u8 = (SIDE_SLOTS - 1) as u8;
const _: () = assert!(
    ONLINE_INITIAL_SEATS <= ONLINE_MAX_SEATS
        && ONLINE_MAX_SEATS <= SOLO_MAX_SEATS
        && SOLO_MAX_SEATS + 2 <= SIDE_SLOTS
        && SIDE_SLOTS <= u8::MAX as usize
);
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum SessionKind {
    Solo,
    Online,
}
impl SessionKind {
    pub const fn limit(self) -> usize {
        match self {
            Self::Solo => SOLO_MAX_SEATS,
            Self::Online => ONLINE_INITIAL_SEATS,
        }
    }
    pub fn capacity(self, map_capacity: usize, valid_starts: usize) -> usize {
        self.limit().min(map_capacity).min(valid_starts)
    }
}
pub fn team_limit(capacity: usize) -> usize {
    capacity.min(if capacity <= CLASSIC_MAX_SEATS {
        CLASSIC_TEAMS
    } else {
        MAX_TEAMS
    })
}
pub fn side_for_row(row: usize) -> Option<u8> {
    if row >= SOLO_MAX_SEATS {
        return None;
    }
    Some(if row < 2 { row } else { row + 2 } as u8)
}
pub fn row_for_side(side: u8) -> Option<usize> {
    match side {
        0 | 1 => Some(side.into()),
        4.. if usize::from(side) < SOLO_MAX_SEATS + 2 => Some(usize::from(side) - 2),
        _ => None,
    }
}
/// Stable map identity shared by the host and the generator. Parsing is
/// allocation-free and intentionally rejects signs and zero-padded aliases.
pub const INLAND_PREFIX: &str = "rmg-v1-";
pub const INLAND_SUFFIX: &str = ".rmg";
pub fn inland_recipe(id: &str) -> Option<(usize, u32)> {
    let (n, seed) = id
        .strip_prefix(INLAND_PREFIX)?
        .strip_suffix(INLAND_SUFFIX)?
        .split_once('-')?;
    for s in [n, seed] {
        if (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let (n, seed) = (n.parse().ok()?, seed.parse().ok()?);
    (2..=SOLO_MAX_SEATS).contains(&n).then_some((n, seed))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capacities_and_reserved_owners() {
        for (mode, max) in [(SessionKind::Solo, 160), (SessionKind::Online, 12)] {
            for map in 0..=161 {
                assert_eq!(mode.capacity(map, 160), map.min(max));
                assert_eq!(mode.capacity(160, map), map.min(max));
            }
        }
        for row in 0..160 {
            assert_eq!(side_for_row(row).and_then(row_for_side), Some(row));
        }
        for side in [2, 3, 162, 255] {
            assert_eq!(row_for_side(side), None);
        }
        assert_eq!(side_for_row(160), None);
        assert_eq!(side_for_row(usize::MAX), None);
    }
}
