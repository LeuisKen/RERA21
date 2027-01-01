//! The ground a computer house calls its base. New infantry spreads over it
//! instead of waiting at the door of the producer.

use super::{Battle, MOBILITY_LAND};
use crate::map::terrain::SpeedClass;

/// A recruit stays within this distance of the centre, in leptons, however
/// small or large the base is.
const POST_REACH: core::ops::RangeInclusive<i32> = 0x300..=0x800;
/// Radius of a base with a single light building, in leptons.
const SMALLEST_BASE: i32 = 0x200;

/// Centre cell and mean distance of the buildings from it, in leptons.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HomeBase {
    pub centre: (i32, i32),
    pub radius: i32,
}

/// Offset of `reach` leptons along one of 256 headings, clockwise from north.
fn along_heading(heading: u8, reach: i32) -> (i32, i32) {
    let sine = |heading: u8| {
        let step = usize::from(heading % 128);
        let value = SINE[step.min(128 - step)];
        if heading < 128 { value } else { -value }
    };
    let project = |unit: i32| ((i64::from(reach) * i64::from(unit)) >> 16) as i32;
    (
        project(sine(heading)),
        project(-sine(heading.wrapping_add(64))),
    )
}

/// One building of a house: its centre in leptons, as [`Battle::object_center`]
/// gives it, and its share in the centre of the base.
#[derive(Clone, Copy, Debug)]
pub struct BaseSite {
    pub at: [i32; 3],
    pub weight: u32,
}

/// The weighted mean of the buildings, as a cell.
pub fn mean_cell(sites: &[BaseSite]) -> Option<(i32, i32)> {
    let total: i64 = sites.iter().map(|s| i64::from(s.weight)).sum();
    if total == 0 {
        return None;
    }
    let mean = |axis: usize| {
        let sum: i64 = sites
            .iter()
            .map(|s| i64::from(s.at[axis]) * i64::from(s.weight))
            .sum();
        ((sum / total + 128) / 256) as i32
    };
    Some((mean(0), mean(1)))
}

impl Battle {
    /// The base that `sites` form. Its centre is the free cell nearest to the
    /// mean of the buildings, where `frame` selects among equal cells. A
    /// centre set by the scenario takes precedence.
    pub fn home_base(&self, side: u8, sites: &[BaseSite], frame: u32) -> Option<HomeBase> {
        let mean = mean_cell(sites)?;
        let centre = self
            .base_center_cell(side)
            .unwrap_or_else(|| self.open_base_cell(mean, frame));
        self.home_base_at(centre, sites)
    }

    /// A campaign house can share its side with unrelated producers.
    /// Measure its own building list around its independently resolved centre.
    pub fn home_base_at(&self, centre: (i32, i32), sites: &[BaseSite]) -> Option<HomeBase> {
        let from = self.rally_point(centre.0, centre.1);
        let (mut distance, mut total) = (0i64, 0i64);
        for site in sites {
            let square: i64 = (0..3).map(|n| i64::from(from[n] - site.at[n]).pow(2)).sum();
            distance += square.isqrt();
            total += i64::from(site.weight);
        }
        // The distances of all buildings are shared out over the weights.
        let radius = distance.checked_div(total)? as i32;
        Some(HomeBase {
            centre,
            radius: radius.max(SMALLEST_BASE),
        })
    }

    /// Resolve an authored house independently of side-wide overrides.
    pub fn open_base_cell(&self, mean: (i32, i32), frame: u32) -> (i32, i32) {
        self.nearby_foot_cell(mean, frame).unwrap_or(mean)
    }

    /// Find a vacant foot destination independent of a particular unit or zone.
    pub(in crate::battle) fn nearby_foot_cell(
        &self,
        mean: (i32, i32),
        frame: u32,
    ) -> Option<(i32, i32)> {
        let mut walker = self.ground_mover_at(0, MOBILITY_LAND, None);
        walker.speed = SpeedClass::Foot;
        self.nearby_ground_for(mean, &walker, None, 0, frame, |cell, _, _| {
            (self.layer_mark(cell, MOBILITY_LAND) == 0).then_some(false)
        })
    }

    /// Activation order and centre of a live building in scenario coordinates.
    pub fn script_site(&self, id: u32) -> Option<(u64, [i32; 3])> {
        let i = self.index_of(id)?;
        let u = &self.units[i];
        if u.hp <= 0 || u.kind != super::KIND_BASE || u.in_parasite_limbo() {
            return None;
        }
        Some((self.sight_visit_order(i), self.object_center_256(i)))
    }

    /// Measure in cells from the centre of the source tile. Quantize the
    /// bearing before the offset, so longer approaches keep the same heading.
    pub fn project_base_rally(from: (i32, i32), to: (i32, i32), distance: u32) -> (i32, i32) {
        Self::project_house_direction(from, Some(to), distance)
    }

    /// A known rival without an established base has a zero world position.
    /// That point is half a cell northwest of the centre of the first tile.
    pub fn project_house_direction(
        from: (i32, i32),
        rival: Option<(i32, i32)>,
        distance: u32,
    ) -> (i32, i32) {
        use super::projectiles::guidance::{SCALE, bearing, wave};
        if Some(from) == rival || distance == 0 {
            return from;
        }
        let centre = |(x, y): (i32, i32)| (2 * i64::from(x) + 1, 2 * i64::from(y) + 1);
        let (ox, oy) = centre(from);
        let (tx, ty) = rival.map_or((0, 0), centre);
        let (x, y) = (tx - ox, ty - oy);
        // Map rows grow south, whereas bearings use positive north.
        let (sin, cos) = wave(bearing(-y, x));
        let offset = |a: i32, unit: i64| {
            let leptons = unit * i64::from(distance) / (SCALE / 256);
            (i64::from(a) + (leptons + 128).div_euclid(256))
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        (offset(from.0, cos), offset(from.1, -sin))
    }

    /// Direction used by a base rally without an adversary. This consumes
    /// exactly one scenario draw, at dispatch, never on subsequent visits.
    pub fn draw_base_rally(&mut self, centre: (i32, i32), distance: u32) -> (i32, i32) {
        let heading = self.scenario_rng.range(0..=255) as u8;
        let reach = distance.saturating_mul(256).min(i32::MAX as u32) as i32;
        let (dx, dy) = along_heading(heading, reach);
        (
            centre.0 + dx.saturating_add(128).div_euclid(256),
            centre.1 + dy.saturating_add(128).div_euclid(256),
        )
    }

    /// Choose where a recruit waits: a random distance and heading from the
    /// centre, then the free ground around that point. This draws from the
    /// scenario stream once for the distance and once for the heading.
    pub(super) fn draw_post(&mut self, ui: usize, base: HomeBase) -> Option<(i32, i32)> {
        let reach = base.radius.clamp(*POST_REACH.start(), *POST_REACH.end());
        let distance = self.scenario_rng.range(0..=reach as u32) as i32;
        let heading = self.scenario_rng.next_u32() as u8;
        let (dx, dy) = along_heading(heading, distance);
        let (x, y) = self.nearest_playable((
            base.centre.0 + (dx + 128).div_euclid(256),
            base.centre.1 + (dy + 128).div_euclid(256),
        ));
        // Every recruit asks for ground that a tracked vehicle could cross.
        self.vacant_ground_near(ui, (x, y), SpeedClass::Track)
    }

    /// Move a cell across the border of the playable area, first sideways on
    /// the screen and then up or down. The origin of the map, which stands for
    /// a base that does not exist, can be far outside.
    fn nearest_playable(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let reach = self.map_width().saturating_add(self.map_height());
        let signed = |n: i32| [n, -n];
        (0..reach)
            .flat_map(signed)
            .flat_map(|down| (0..reach).flat_map(signed).map(move |side| (down, side)))
            .map(|(down, side)| (x + down + side, y + down - side))
            .find(|&(x, y)| self.cell_playable(x, y))
            .unwrap_or((x, y))
    }
}

/// sin(2πk/256) × 2^16 for the first quarter turn.
#[rustfmt::skip]
const SINE: [i32; 65] = [
    0, 1_608, 3_216, 4_821, 6_424, 8_022, 9_616, 11_204, 12_785,
    14_359, 15_924, 17_479, 19_024, 20_557, 22_078, 23_586, 25_080, 26_558,
    28_020, 29_466, 30_893, 32_303, 33_692, 35_062, 36_410, 37_736, 39_040,
    40_320, 41_576, 42_806, 44_011, 45_190, 46_341, 47_464, 48_559, 49_624,
    50_660, 51_665, 52_639, 53_581, 54_491, 55_368, 56_212, 57_022, 57_798,
    58_538, 59_244, 59_914, 60_547, 61_145, 61_705, 62_228, 62_714, 63_162,
    63_572, 63_944, 64_277, 64_571, 64_827, 65_043, 65_220, 65_358, 65_457,
    65_516, 65_536,
];

#[cfg(test)]
mod tests {
    use alloc::{vec, vec::Vec};

    use super::*;
    use crate::battle::{KIND_BASE, KIND_INFANTRY, SIDE_ENEMY, Unit};
    use crate::time::scenario::ScenarioRng;

    /// Yard, two power plants, barracks, refinery and vehicle factory as
    /// `(x, y, w, h, weight)`.
    const TOWN: [(i32, i32, i32, i32, u32); 6] = [
        (74, 88, 4, 4, 4),
        (80, 87, 3, 2, 1),
        (80, 90, 3, 2, 1),
        (84, 89, 2, 2, 1),
        (73, 94, 4, 3, 3),
        (80, 95, 5, 3, 3),
    ];

    /// The town on open ground, with one soldier at `(x, y)`.
    fn town((x, y): (i32, i32)) -> (Battle, Vec<BaseSite>) {
        let unit = |id, kind, x, y| Unit {
            id,
            side: SIDE_ENEMY,
            x,
            y,
            hp: 100,
            kind,
        };
        let ids = || (1..).zip(TOWN);
        let mut units: Vec<_> = ids().map(|(id, t)| unit(id, KIND_BASE, t.0, t.1)).collect();
        units.push(unit(20, KIND_INFANTRY, x, y));
        let mut b = Battle::new(140, 140, units, vec![false; 140 * 140]);
        b.set_campaign(true);
        for (id, (_, _, w, h, _)) in ids() {
            assert!(b.reserve_structure(id, w, h));
        }
        let sites = ids()
            .map(|(id, t)| BaseSite {
                at: b.object_center(id).unwrap(),
                weight: t.4,
            })
            .collect();
        (b, sites)
    }

    #[test]
    fn heavy_buildings_pull_the_centre_and_the_radius_follows_their_distances() {
        let (b, mut sites) = town((78, 97));
        let base = |centre, radius| Some(HomeBase { centre, radius });
        // The values of the reference client for the same buildings.
        assert_eq!(b.home_base(SIDE_ENEMY, &sites, 40), base((78, 92), 581));
        // Without the vehicle factory the mean lies inside the yard, and the
        // frame selects among the free cells around it.
        assert_eq!(b.home_base(SIDE_ENEMY, &sites[..5], 0), base((76, 92), 683));
        assert_ne!(
            b.home_base(SIDE_ENEMY, &sites[..5], 1).unwrap().centre,
            (76, 92)
        );
        // Without the barracks, and then without the first power plant.
        sites.remove(3);
        assert_eq!(b.home_base(SIDE_ENEMY, &sites, 83), base((78, 92), 512));
        sites.remove(1);
        assert_eq!(b.home_base(SIDE_ENEMY, &sites, 181), base((78, 93), 512));
        // A soldier on that cell moves the centre as well.
        let (b, _) = town((78, 93));
        let moved = b.home_base(SIDE_ENEMY, &sites, 181).unwrap().centre;
        assert_eq!((moved.0 - 78).abs().max((moved.1 - 93).abs()), 1);
        assert_eq!(b.home_base(SIDE_ENEMY, &[], 0), None);
    }

    #[test]
    fn posts_follow_the_reference_sequence_of_the_scenario_stream() {
        // Forty posts for one seed, and the words they take from the stream.
        #[rustfmt::skip]
        let expected = [
            (1, 92, [
                (75, 93), (76, 92), (77, 92), (78, 88), (78, 92), (79, 92), (75, 93), (78, 92),
                (80, 94), (78, 92), (77, 92), (78, 92), (79, 93), (77, 93), (79, 89), (81, 92),
                (78, 92), (78, 92), (81, 92), (78, 92), (75, 92), (78, 91), (78, 92), (78, 92),
                (79, 94), (78, 91), (76, 92), (78, 91), (79, 91), (79, 90), (79, 92), (81, 92),
                (77, 93), (77, 95), (78, 92), (77, 92), (75, 93), (78, 92), (76, 92), (77, 92),
            ]),
            (2, 92, [
                (78, 91), (77, 92), (77, 92), (79, 95), (78, 91), (78, 92), (75, 93), (79, 92),
                (76, 92), (79, 91), (76, 92), (79, 93), (78, 92), (78, 91), (79, 91), (78, 91),
                (80, 93), (76, 93), (76, 92), (77, 92), (81, 92), (78, 92), (76, 92), (77, 94),
                (77, 92), (79, 92), (78, 91), (78, 88), (77, 92), (76, 92), (75, 92), (78, 89),
                (79, 90), (78, 92), (80, 93), (79, 94), (80, 94), (79, 94), (78, 91), (75, 92),
            ]),
            (3, 106, [
                (78, 92), (80, 92), (76, 93), (77, 92), (79, 92), (78, 92), (77, 93), (78, 92),
                (78, 91), (78, 91), (77, 94), (78, 94), (78, 90), (78, 92), (78, 92), (77, 92),
                (78, 92), (79, 93), (78, 88), (80, 93), (78, 92), (77, 92), (79, 94), (79, 92),
                (78, 92), (80, 93), (77, 92), (79, 92), (78, 92), (78, 90), (78, 94), (76, 93),
                (79, 90), (78, 95), (77, 93), (78, 92), (78, 92), (79, 89), (79, 90), (76, 92),
            ]),
        ];
        for (seed, words, posts) in expected {
            let (mut b, sites) = town((78, 93));
            let base = b.home_base(SIDE_ENEMY, &sites, 40).unwrap();
            let ui = b.index_of(20).unwrap();
            b.tick = 41;
            b.scenario_rng = ScenarioRng::new(seed);
            let drawn: Vec<_> = posts
                .iter()
                .map(|_| b.draw_post(ui, base).unwrap())
                .collect();
            assert_eq!(drawn, posts, "seed {seed}");
            let mut stream = ScenarioRng::new(seed);
            (0..words).for_each(|_| _ = stream.next_u32());
            assert_eq!(b.scenario_rng.next_u32(), stream.next_u32());
        }
    }
}
