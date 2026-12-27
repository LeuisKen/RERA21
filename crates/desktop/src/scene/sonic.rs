//! Screen-space refraction inside a travelling band projected from the world.
//! Alpha, the red channel and fog are
//! independent of the blue-green gain applied to the refracted sample.
use super::waves::{Band, Point, Rings, neighbour};
use super::{Canvas, Fog, world_to_screen};
use crate::motion::{height_pixels, project_leptons};
use rera21_match::battle::SonicSpan;
use std::sync::LazyLock;

static RINGS: LazyLock<Rings> = LazyLock::new(|| Rings::new(0.125, 12));

fn project(cam: Point, at: [f64; 3]) -> Point {
    world_to_screen(cam, project_leptons(at[0], at[1], at[2]))
}

fn section(
    origin: [f64; 3],
    delta: [f64; 3],
    unit: (f64, f64),
    phase: u8,
    cam: Point,
) -> [Point; 3] {
    // Side rails swing from ahead of the centre to behind it. Keeping
    // width in world space preserves foreshortening on the diagonals.
    let t = f64::from(phase) / f64::from(SonicSpan::STEPS);
    let centre = std::array::from_fn(|i| origin[i] + delta[i] * t);
    let lead = 30.0 * (1.0 - 2.0 * t);
    let side = |width: f64| {
        project(
            cam,
            [
                centre[0] + unit.0 * lead - unit.1 * width,
                centre[1] + unit.1 * lead + unit.0 * width,
                centre[2],
            ],
        )
    };
    [side(-100.0), project(cam, centre), side(100.0)]
}

pub(super) fn draw(
    c: &mut Canvas,
    cam: Point,
    fog: &Fog,
    waves: impl IntoIterator<Item = (u32, u32, SonicSpan)>,
    cover: impl Fn(i32, i32, i32, &mut [bool]),
) {
    for (_, _, span) in waves {
        refract(c, cam, fog, span, &cover);
    }
}

fn refract(
    c: &mut Canvas,
    cam: Point,
    fog: &Fog,
    span: SonicSpan,
    cover: impl Fn(i32, i32, i32, &mut [bool]),
) {
    if span.front <= span.tail {
        return;
    }
    let a = span.origin.map(f64::from);
    let mut b = span.target.map(f64::from);
    b[2] += 50.0;
    let delta: [f64; 3] = std::array::from_fn(|i| b[i] - a[i]);
    let distance = delta[0].hypot(delta[1]);
    if distance == 0.0 {
        return;
    }
    let dir = (delta[0] / distance, delta[1] / distance);
    let [l, m, r] = section(a, delta, dir, span.front, cam);
    let [p, q, s] = section(a, delta, dir, span.tail, cam);
    let start = project(cam, a);
    let band = Band {
        corners: &[l, m, r, s, q, p],
        centre: start,
        rings: &RINGS,
        phase: 100 - i32::from(span.age),
        step: neighbour(project(cam, b), start),
    };
    let lift = height_pixels(a[2]);
    band.draw(
        c,
        fog,
        |row, first, hidden| cover(row, first, lift, hidden),
        |[r, g, b], strength| {
            let gain = 366 + i32::from(strength) * 8;
            let tint = |v: u8| (i32::from(v) * gain / 256).min(255) as u8;
            [r, tint(g), tint(b)]
        },
    );
}

#[cfg(test)]
mod tests {
    use super::super::{VIEW_H, VIEW_W};
    use super::*;
    use crate::canvas::{as_pixels, as_pixels_mut};

    fn open_water(_: i32, _: i32, _: i32, _: &mut [bool]) {}

    #[test]
    fn raised_pixels_occlude_the_wave_without_hiding_the_open_water() {
        let mut canvas = Canvas::new();
        let water = [36, 58, 94, 255];
        canvas.clear(water);
        let pulse = SonicSpan {
            origin: [0, 0, 0],
            target: [768, -768, 0],
            front: 11,
            tail: 9,
            age: 11,
        };
        let limit = super::super::ORIGIN_X + 90;
        draw(
            &mut canvas,
            (0, 0),
            &Fog::default(),
            [(1, 2, pulse)],
            |_, first, lift, row| {
                assert_eq!(lift, 0);
                for (i, flag) in row.iter_mut().enumerate() {
                    *flag = first + (i as i32) < limit;
                }
            },
        );
        let mut changed = 0;
        for (i, pixel) in as_pixels(&canvas.pixels).iter().enumerate() {
            if *pixel != water {
                assert!((i % canvas.w) as i32 >= limit);
                changed += 1;
            }
        }
        assert!(changed > 0);
    }

    #[test]
    fn both_directions_take_the_displaced_sample_from_the_emitter_side() {
        let mut canvas = Canvas::new();
        for sign in [-1, 1] {
            // The red channel encodes the undistorted column, independent of tint.
            for (i, pixel) in as_pixels_mut(&mut canvas.pixels).iter_mut().enumerate() {
                pixel.copy_from_slice(&[(i % canvas.w) as u8, 48, 64, 255]);
            }
            let pulse = SonicSpan {
                origin: [0, 0, 0],
                target: [768 * sign, -768 * sign, 0],
                front: 11,
                tail: 9,
                age: 11,
            };
            refract(&mut canvas, (0, 0), &Fog::default(), pulse, open_water);
            let mut shifted = 0;
            for (i, px) in as_pixels(&canvas.pixels).iter().enumerate() {
                let column = (i % canvas.w) as u8;
                let offset = column.wrapping_sub(px[0]) as i8;
                if offset != 0 {
                    assert!((1..=3).contains(&(i32::from(offset) * sign)));
                    assert!(px[1] > 48 && px[2] > 64);
                    shifted += 1;
                }
            }
            assert!(shifted > 0);
        }
    }

    #[test]
    fn wave_refracts_only_its_moving_band_and_never_the_sidebar() {
        let mut canvas = Canvas::new();
        let water = [36, 58, 94, 255];
        let pulse = SonicSpan {
            origin: [0, 0, 0],
            target: [768, -768, 0],
            front: 11,
            tail: 9,
            age: 11,
        };
        canvas.clear(water);
        let fog = Fog::default();
        draw(&mut canvas, (0, 0), &fog, [(1, 2, pulse)], open_water);
        let middle = (super::super::ORIGIN_X + 90, super::super::ORIGIN_Y - 4);
        let mut count = 0;
        for (i, pixel) in as_pixels(&canvas.pixels).iter().enumerate() {
            if *pixel == water {
                continue;
            }
            count += 1;
            assert!((i as i32 % canvas.w as i32 - middle.0).abs() <= 12);
            assert!((i as i32 / canvas.w as i32 - middle.1).abs() <= 10);
            assert_eq!(pixel[0], water[0]);
            assert!(pixel[1] > water[1] && pixel[2] > water[2]);
            assert_eq!(pixel[3], water[3]);
        }
        assert!(count > 100);
        for cam in [(646, 476), (646 - VIEW_W, 476), (646, 476 - VIEW_H)] {
            draw(&mut canvas, cam, &fog, [(1, 2, pulse)], open_water);
        }
        for row in canvas.pixels.chunks_exact(canvas.w * 4) {
            assert!(
                as_pixels(&row[VIEW_W as usize * 4..])
                    .iter()
                    .all(|p| *p == water)
            );
        }
    }

    #[test]
    fn hidden_emitter_refracts_explored_water_without_exposing_unseen_pixels() {
        use rera21_match::battle::BattleSession;

        let mut session = BattleSession::new();
        let state = session.handle(
            br#"{
                "op":"start", "profileId":"yuri", "shroud":true,
                "width":16, "height":16, "blocked":[],
                "units":[
                    {"id":1,"side":1,"kind":1,"x":4,"y":12,"hp":100},
                    {"id":2,"side":0,"kind":1,"x":8,"y":8,"hp":100,"sight":2}
                ]
            }"#,
        );
        let land = crate::terrain::test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![]);
        let cam = land.world(8, 8);
        let mut fog = Fog::default();
        fog.prepare(&land, cam, &state);
        let (cx, cy) = world_to_screen(cam, cam);
        assert!(fog.opaque_at(cx - 240, cy));
        assert!(!fog.opaque_at(cx, cy));

        let water = [36, 58, 94, 255];
        let mut canvas = Canvas::new();
        canvas.clear(water);
        // A fully hidden red sample must not leak into a visible neighbour.
        for y in cy - 24..cy + 24 {
            for x in cx - 250..cx {
                if fog.opaque_at(x, y) {
                    let i = (y as usize * canvas.w + x as usize) * 4;
                    canvas.pixels[i] = 255;
                }
            }
        }
        let band = |age: u8| SonicSpan {
            origin: [4 * 256, 12 * 256, 0],
            target: [8 * 256, 8 * 256, 0],
            front: age,
            tail: age - 2,
            age,
        };
        draw(
            &mut canvas,
            cam,
            &fog,
            [(1, 2, band(2)), (1, 2, band(19))],
            open_water,
        );
        assert!((cy - 24..cy + 24).any(|y| (cx - 50..cx).any(|x| {
            let i = (y as usize * canvas.w + x as usize) * 4;
            !fog.opaque_at(x, y) && canvas.pixels[i + 1] > water[1]
        })));
        let reverse = (2..=20).map(|age| {
            let mut pulse = band(age);
            std::mem::swap(&mut pulse.origin, &mut pulse.target);
            (2, 1, pulse)
        });
        draw(&mut canvas, cam, &fog, reverse, open_water);
        fog.apply(&mut canvas);
        let mut lit = 0;
        for y in cy - 24..cy + 24 {
            for x in cx - 250..cx {
                let i = (y as usize * canvas.w + x as usize) * 4;
                let p = &canvas.pixels[i..i + 4];
                assert!(p[0] <= water[0]);
                if fog.opaque_at(x, y) {
                    assert_eq!(p, [0, 0, 0, 255]);
                } else if p[1] > water[1] && p[2] > water[2] {
                    lit += 1;
                }
            }
        }
        assert!(lit > 0);
    }
}
