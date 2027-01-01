//! The field of a magnetic emitter: a straight band whose rings displace and
//! tint everything below it, the target included. Whatever rises above the
//! plane through its origin covers it: terrain, structures and bridge decks.
use super::waves::{Band, Point, Rings, heading, neighbour, tint};
use super::{Canvas, Fog, world_to_screen};
use crate::motion::{height_pixels, project_leptons};
use rera21_match::battle::FieldSpan;
use std::sync::LazyLock;

static RINGS: LazyLock<Rings> = LazyLock::new(|| Rings::new(0.1, 9));
/// Half of the width, in leptons.
const REACH: f64 = 50.;

/// Corners at both ends of the band, on the ground plane of each end.
struct Outline {
    near: [Point; 2],
    far: [Point; 2],
}

fn project([x, y, z]: [f64; 3]) -> Point {
    project_leptons(x.trunc(), y.trunc(), z.trunc())
}

impl Outline {
    fn new(near: [i32; 3], far: [i32; 3]) -> Option<Self> {
        let a = near.map(f64::from);
        let [dx, dy, dz]: [f64; 3] = std::array::from_fn(|i| f64::from(far[i]) - a[i]);
        let flat = dx.hypot(dy);
        if flat < 1. {
            return None;
        }
        let (ux, uy) = heading(dx, dy, flat);
        let run = flat.trunc();
        let rise = dz * run / flat.hypot(dz).trunc();
        let pair = |run: f64, z: f64| {
            [-REACH, REACH].map(|side| {
                let x = a[0] + ux * run - uy * side;
                let y = a[1] + uy * run + ux * side;
                project([x, y, z])
            })
        };
        Some(Self {
            near: pair(0., a[2]),
            far: pair(run, a[2] + rise),
        })
    }

    /// Both sides at a twentieth of the way. The reference client adds up a
    /// step that is slightly longer, so a side that moves back arrives at a
    /// whole pixel one early.
    fn at(&self, step: u8) -> [Point; 2] {
        let steps = i32::from(FieldSpan::STEPS);
        let step = i32::from(step);
        let between = |a: i32, b: i32| {
            let early = i32::from(b < a && (1..steps).contains(&step));
            (b * step + a * (steps - step) - early).div_euclid(steps)
        };
        std::array::from_fn(|side| {
            let (a, b) = (self.near[side], self.far[side]);
            (between(a.0, b.0), between(a.1, b.1))
        })
    }
}

/// `cover` marks the hidden columns of a row, given the height of the plane.
pub(super) fn draw(
    c: &mut Canvas,
    cam: Point,
    fog: &Fog,
    fields: impl IntoIterator<Item = (u32, u32, FieldSpan)>,
    cover: impl Fn(i32, i32, i32, &mut [bool]),
) {
    for (_, _, span) in fields {
        let [from, to] = span.release;
        let (Some(outline), Some(aim)) =
            (Outline::new(span.near, span.far), Outline::new(from, to))
        else {
            continue;
        };
        let ([l, r], [p, q]) = (outline.at(span.front), outline.at(span.tail));
        let screen = |p: Point| world_to_screen(cam, p);
        let band = Band {
            corners: &[l, r, q, p].map(screen),
            centre: screen(project(span.near.map(f64::from))),
            rings: &RINGS,
            phase: span.phase.into(),
            step: neighbour(project(from.map(f64::from)), aim.far[1]),
        };
        let lift = height_pixels(span.near[2].into());
        band.draw(
            c,
            fog,
            |row, first, hidden| cover(row, first, lift, hidden),
            |[r, g, b], strength| {
                let gain = 110 + i32::from(strength) * 8;
                [tint(r, gain / 2), g, tint(b, gain * 4)]
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ORIGIN_X, ORIGIN_Y, VIEW_W};
    use super::*;
    use crate::canvas::depth::Walls;
    use crate::canvas::{Image, as_pixels};

    const GROUND: [u8; 4] = [80, 120, 64, 255];

    fn field(front: u8, tail: u8, phase: u8) -> FieldSpan {
        let (near, far) = ([0, 0, 0], [1024, 0, 50]);
        FieldSpan {
            near,
            far,
            release: [near, far],
            front,
            tail,
            phase,
        }
    }

    fn painted(walls: &Walls, span: FieldSpan) -> (Canvas, Vec<Point>) {
        let mut c = Canvas::new();
        c.clear(GROUND);
        let cover = |row, first, lift, hidden: &mut [bool]| {
            walls.cover_plane(row, first, lift, hidden);
        };
        draw(&mut c, (0, 0), &Fog::default(), [(1, 2, span)], cover);
        let w = c.w;
        let changed =
            |(i, p): (usize, &[u8; 4])| (*p != GROUND).then_some(((i % w) as i32, (i / w) as i32));
        let at = as_pixels(&c.pixels)
            .iter()
            .enumerate()
            .filter_map(changed)
            .collect();
        (c, at)
    }

    #[test]
    fn a_field_lightens_red_a_little_and_blue_a_lot_inside_its_band() {
        let (c, at) = painted(&Walls::default(), field(20, 0, 99));
        // 4 cells along x are 120 by 60 pixels, 100 leptons across.
        assert!((1000..1500).contains(&at.len()), "{}", at.len());
        let mut blues = std::collections::BTreeSet::new();
        for (x, y) in at {
            let (dx, dy) = (x - ORIGIN_X, y - ORIGIN_Y);
            assert!(
                (-6..=126).contains(&dx) && (dy - dx / 2).abs() <= 14,
                "{dx} {dy}"
            );
            let i = (y as usize * c.w + x as usize) * 4;
            let [r, g, b, a] = c.pixels[i..i + 4] else {
                unreachable!()
            };
            assert_eq!((g, a), (GROUND[1], GROUND[3]));
            assert!(
                (97..=108).contains(&r) && (174..=246).contains(&b),
                "{r} {b}"
            );
            blues.insert(b);
        }
        assert_eq!(blues.len(), 10, "one shade for each strength");
    }

    #[test]
    fn a_field_grows_from_its_origin_and_empties_from_there() {
        let columns = |front, tail| {
            let (_, at) = painted(&Walls::default(), field(front, tail, 99));
            let x = || at.iter().map(|p| p.0 - ORIGIN_X);
            (x().min(), x().max())
        };
        let (Some(l0), Some(r0)) = columns(5, 0) else {
            panic!()
        };
        let (Some(l1), Some(r1)) = columns(20, 0) else {
            panic!()
        };
        let (Some(l2), Some(r2)) = columns(20, 15) else {
            panic!()
        };
        assert_eq!((l0, r1), (l1, r2));
        assert!((28..=36).contains(&r0) && (84..=92).contains(&l2));
        assert_eq!(columns(7, 7), (None, None));
    }

    #[test]
    fn sides_that_move_back_reach_whole_pixels_one_early() {
        let outline = Outline {
            near: [(0, 0), (40, 7)],
            far: [(40, 20), (0, 7)],
        };
        assert_eq!(outline.at(0), outline.near);
        assert_eq!(outline.at(20), outline.far);
        assert_eq!(outline.at(10), [(20, 10), (19, 7)]);
        assert_eq!(outline.at(11), [(22, 11), (17, 7)]);
    }

    #[test]
    fn a_structure_covers_the_field_only_above_the_plane_of_its_origin() {
        let open = painted(&Walls::default(), field(20, 0, 99)).1;
        let mut block = Image::new(200, 120, GROUND.repeat(200 * 120));
        let at = (ORIGIN_X - 40, ORIGIN_Y - 20);
        // A body ten pixels above the ground on every row.
        block.cache_relief(0, None, |_, y| -y - 10);
        let mut walls = Walls::default();
        walls.register(&block, at, 0);
        assert_eq!(painted(&walls, field(20, 0, 99)).1, []);
        let mut high = field(20, 0, 99);
        high.near[2] = 200;
        high.far[2] = 250;
        let raised = painted(&walls, high).1;
        assert!(raised.len().abs_diff(open.len()) < 60);
    }

    #[test]
    fn a_field_stays_inside_the_view_and_shows_nothing_unexplored() {
        for cam in [(ORIGIN_X, ORIGIN_Y), (ORIGIN_X - VIEW_W + 60, 0), (60, 500)] {
            let mut c = Canvas::new();
            c.clear(GROUND);
            let fields = [(1, 2, field(20, 0, 99))];
            draw(&mut c, cam, &Fog::default(), fields, |_, _, _, _| {});
            for row in c.pixels.chunks_exact(c.w * 4) {
                assert!(
                    as_pixels(&row[VIEW_W as usize * 4..])
                        .iter()
                        .all(|p| *p == GROUND)
                );
            }
        }
    }
}
