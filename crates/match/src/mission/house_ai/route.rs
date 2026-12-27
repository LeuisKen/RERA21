//! An automatic attack requires a common movement region. The task force
//! is known before any of its members have been recruited.
use rera21_sim::battle::Battle;
use rera21_sim::map::terrain::{IslandKey, SpeedClass, WallPass};

type Cell = (i32, i32);
const LAND: u8 = 1;
const CRUSH: u8 = 1 << 1;
const BREAK: u8 = 1 << 2;
const TUNNEL: u8 = 1 << 3;
const WALK: u8 = 1 << 4;
const SEA: u8 = 1 << 5;
const BEACH: u8 = 1 << 6;

const CRUSHER: u8 = LAND | CRUSH;
const DESTROYER: u8 = CRUSHER | BREAK;
const AMPHIBIOUS: u8 = LAND | SEA | BEACH;
const FLY: u8 = DESTROYER | TUNNEL | WALK | SEA | BEACH;

fn capabilities(name: &str) -> u8 {
    const CLASSES: &[(&str, u8)] = &[
        ("Normal", LAND),
        ("Crusher", CRUSHER),
        ("Destroyer", DESTROYER),
        ("CrusherAll", DESTROYER),
        ("Amphibious", AMPHIBIOUS),
        ("AmphibiousCrusher", AMPHIBIOUS | CRUSHER),
        ("AmphibiousDestroyer", AMPHIBIOUS | DESTROYER | WALK),
        ("Subterannean", DESTROYER | TUNNEL),
        ("Infantry", LAND | WALK),
        ("InfantryDestroyer", DESTROYER | WALK),
        ("Fly", FLY),
        ("Water", SEA),
        ("WaterBeach", SEA | BEACH),
    ];
    CLASSES
        .iter()
        .find(|(key, _)| name.trim().eq_ignore_ascii_case(key))
        .map_or(0, |&(_, bits)| bits)
}

fn plane(bits: u8) -> IslandKey<WallPass> {
    let infantry = bits & WALK != 0 && bits != FLY;
    let speed = match bits {
        FLY => SpeedClass::Winged,
        SEA => SpeedClass::Float,
        _ if bits & SEA != 0 && bits & LAND == 0 => SpeedClass::FloatBeach,
        _ if bits & SEA != 0 => SpeedClass::Amphibious,
        _ if infantry => SpeedClass::Foot,
        _ if bits & CRUSH != 0 => SpeedClass::Track,
        _ => SpeedClass::Wheel,
    };
    let crush_walls = if bits & BREAK != 0 {
        WallPass::All
    } else if bits & CRUSH != 0 {
        WallPass::Crushable
    } else {
        WallPass::Blocked
    };
    IslandKey {
        speed,
        infantry,
        crush_walls,
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::mission) enum Route {
    #[default]
    Unrestricted,
    Shared(u8),
    Crossing(u8),
}

impl Route {
    pub(in crate::mission) fn compile<'a>(
        members: impl Iterator<Item = (&'a str, bool, i32)>,
    ) -> Self {
        let mut common = FLY;
        let mut transport = false;
        for (zone, naval, seats) in members {
            if naval {
                if seats == 0 {
                    return Self::Unrestricted;
                }
                transport = true;
            }
            common &= capabilities(zone);
        }
        if transport {
            Self::Crossing(common)
        } else {
            Self::Shared(common)
        }
    }

    pub(super) fn allows(
        self,
        battle: &mut Battle,
        home: Option<Cell>,
        enemy: Option<Cell>,
    ) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::Shared(zone) => zone != 0 && battle.same_base_region(home, enemy, plane(zone)),
            Self::Crossing(zone) => {
                // Passengers and their transport may have no shared movement class.
                (zone == 0 || !battle.same_base_region(home, enemy, plane(zone)))
                    && battle.same_base_region(home, enemy, plane(AMPHIBIOUS))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::map::{Grid, LandKind};

    #[test]
    fn common_zone_depends_on_the_entire_roster() {
        let foot = ("Infantry", false, 0);
        let vehicle = ("Destroyer", false, 0);
        let air = ("Fly", false, 0);
        let ship = ("Water", true, 0);
        let ferry = ("Amphibious", true, 6);
        for rows in [
            [air, foot, vehicle],
            [vehicle, air, foot],
            [foot, vehicle, air],
        ] {
            assert!(matches!(
                Route::compile(rows.into_iter()),
                Route::Shared(LAND)
            ));
        }
        for rows in [[ship, ferry], [ferry, ship]] {
            assert!(matches!(
                Route::compile(rows.into_iter()),
                Route::Unrestricted
            ));
        }
        assert!(matches!(
            Route::compile([foot, ferry].into_iter()),
            Route::Crossing(LAND)
        ));
        assert_eq!(capabilities("crusherALL"), DESTROYER);
    }

    #[test]
    fn regions_distinguish_empty_centres_transports_and_live_terrain_edits() {
        let mut battle = Battle::new(4, 1, vec![], vec![false; 4]);
        let mut grid = Grid::default();
        grid.resize(4, 1);
        for c in grid.cells_mut() {
            c.land = LandKind::Clear;
        }
        grid.cells_mut()[2].land = LandKind::Water;
        assert!(battle.bind_terrain(grid));
        let home = Some((1, 0));
        let away = Some((3, 0));
        let land = Route::Shared(LAND);
        let ferry = Route::Crossing(LAND);
        assert!(land.allows(&mut battle, None, None));
        assert!(!land.allows(&mut battle, home, None));
        assert!(!land.allows(&mut battle, home, away));
        assert!(ferry.allows(&mut battle, home, away));
        assert!(!ferry.allows(&mut battle, home, None));
        assert!(Route::Unrestricted.allows(&mut battle, home, None));
        battle.terrain_grid_mut().unwrap().cell_mut(2).unwrap().land = LandKind::Clear;
        assert!(land.allows(&mut battle, home, away));
        assert!(!ferry.allows(&mut battle, home, away));
    }
}
