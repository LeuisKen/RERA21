//! Capacity policy shared by hosts, setup and the simulation.
//! Keep map slots, game owners, UI rows and paint keys separate.
extern crate alloc;
use alloc::{format, string::String};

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
    ONLINE_MAX_SEATS <= u32::BITS as usize
        && ONLINE_INITIAL_SEATS <= ONLINE_MAX_SEATS
        && ONLINE_MAX_SEATS <= SOLO_MAX_SEATS
        && SOLO_MAX_SEATS + 2 <= SIDE_SLOTS
        && SIDE_SLOTS <= u8::MAX as usize
);
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum SessionKind {
    /// Total active seats a map can hold, including AI.
    Solo,
    /// Connected humans. Additional computer seats use the map capacity.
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
const RANDOM_PREFIX: &str = "rmg-v2-";

const REGIONAL_PREFIX: &str = "rmg-v3-";

#[repr(u8)]
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub enum Geography {
    #[default]
    Inland,
    Islands,
    Continent,
    River,
}

impl Geography {
    pub const CHOICES: [Self; 4] = [Self::Inland, Self::Islands, Self::Continent, Self::River];
}

/// Independent of the simulation seed. Changing a generator or its defaults
/// requires a new prefix so saved games continue to identify the same field.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct RandomMap {
    pub players: usize,
    pub seed: u32,
    pub snow: bool,
    pub water: u8,
    pub woods: u8,
    pub ore: u8,
    pub geography: Geography,
    pub hills: u8,
    pub towns: u8,
    pub technology: u8,
    pub population: bool,
    /// Reproduce the original inland ore layout when reopening a saved recipe.
    pub legacy_fields: bool,
}

impl RandomMap {
    pub const fn new(players: usize, seed: u32) -> Self {
        Self {
            players,
            seed,
            snow: false,
            water: 1,
            woods: 1,
            ore: 1,
            geography: Geography::Inland,
            hills: 0,
            towns: 0,
            technology: 0,
            population: false,
            legacy_fields: false,
        }
    }

    pub fn name(self) -> String {
        let Self {
            players,
            seed,
            snow,
            water,
            woods,
            ore,
            geography,
            hills,
            towns,
            technology,
            population,
            legacy_fields,
        } = self;
        let snow = u8::from(snow);
        let pop = u8::from(population);
        let kind = geography as u8;
        if technology != 0 || population {
            format!(
                "{REGIONAL_PREFIX}{players}-{seed}-{snow}{water}{woods}{ore}{kind}{hills}{towns}{technology}{pop}{INLAND_SUFFIX}"
            )
        } else if !legacy_fields || geography != Geography::Inland || hills != 0 || towns != 0 {
            format!(
                "{REGIONAL_PREFIX}{players}-{seed}-{snow}{water}{woods}{ore}{kind}{hills}{towns}{INLAND_SUFFIX}"
            )
        } else {
            format!("{RANDOM_PREFIX}{players}-{seed}-{snow}{water}{woods}{ore}{INLAND_SUFFIX}")
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        let (rest, regional) = if let Some(rest) = id.strip_prefix(REGIONAL_PREFIX) {
            (rest, true)
        } else {
            (id.strip_prefix(RANDOM_PREFIX)?, false)
        };
        let (pair, settings) = rest.strip_suffix(INLAND_SUFFIX)?.rsplit_once('-')?;
        let (players, seed) = decimal_pair(pair)?;
        let [
            snow @ b'0'..=b'1',
            water @ b'0'..=b'2',
            woods @ b'0'..=b'2',
            ore @ b'0'..=b'2',
            extra @ ..,
        ] = settings.as_bytes()
        else {
            return None;
        };
        let mut recipe = Self {
            players,
            seed,
            snow: *snow == b'1',
            water: water - b'0',
            woods: woods - b'0',
            ore: ore - b'0',
            legacy_fields: !regional,
            ..Self::new(players, seed)
        };
        if !regional {
            return extra.is_empty().then_some(recipe);
        }
        let [
            kind @ b'0'..=b'3',
            relief @ b'0'..=b'2',
            towns @ b'0'..=b'2',
            more @ ..,
        ] = extra
        else {
            return None;
        };
        recipe.geography = Geography::CHOICES[usize::from(kind - b'0')];
        recipe.hills = relief - b'0';
        recipe.towns = towns - b'0';
        match more {
            [] => {}
            [tech @ b'0'..=b'2', pop @ b'0'..=b'1'] if more != b"00" => {
                recipe.technology = tech - b'0';
                recipe.population = *pop == b'1';
                if recipe.population && recipe.towns == 0 {
                    return None;
                }
            }
            _ => return None,
        }
        Some(recipe)
    }
}

pub fn inland_recipe(id: &str) -> Option<(usize, u32)> {
    if let Some(rest) = id.strip_prefix(INLAND_PREFIX) {
        decimal_pair(rest.strip_suffix(INLAND_SUFFIX)?)
    } else {
        RandomMap::parse(id).map(|map| (map.players, map.seed))
    }
}

fn decimal_pair(pair: &str) -> Option<(usize, u32)> {
    let (n, seed) = pair.split_once('-')?;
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
    fn regional_codes_are_canonical() {
        for code in [
            "rmg-v2-160-71-0111.rmg",
            "rmg-v3-160-71-0111000.rmg",
            "rmg-v3-160-71-0111100.rmg",
            "rmg-v3-12-0-122232221.rmg",
            "rmg-v3-2-0-000000010.rmg",
        ] {
            assert_eq!(RandomMap::parse(code).unwrap().name(), code);
        }
        for invalid in [
            "0111400",
            "011111100",
            "011100001",
            "0111030",
            "01111",
            "0111301x1",
        ] {
            assert!(RandomMap::parse(&format!("rmg-v3-8-0-{invalid}.rmg")).is_none());
        }
    }
    #[test]
    fn random_map_id_covers_all_parameters_and_rejects_aliases() {
        for n in [2, 8, SOLO_MAX_SEATS] {
            for seed in [0, u32::MAX] {
                let map = RandomMap::new(n, seed);
                assert_eq!(RandomMap::parse(&map.name()), Some(map));
                assert_eq!(inland_recipe(&map.name()), Some((n, seed)));
            }
        }
        assert_eq!(inland_recipe("rmg-v1-8-0.rmg"), Some((8, 0)));
        for bad in [
            "1-0-1000",
            "161-0-1000",
            "8-+1-1000",
            "08-0-1000",
            "8-0-2222",
            "8-0-0123",
            "8-0-000",
            "8-0-00000",
            "8-00-0000",
            "8-4294967296-1000",
        ] {
            assert_eq!(inland_recipe(&format!("rmg-v2-{bad}.rmg")), None);
        }
    }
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
