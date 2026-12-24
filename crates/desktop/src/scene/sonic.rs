//! Screen-space refraction inside a travelling band projected from the world.
//! Draw before solid decks and hulls. Alpha, the red channel and fog are
//! independent of the blue-green gain applied to the refracted sample.
use super::{Canvas, Fog, VIEW_H, VIEW_W, world_to_screen};
use crate::motion::project_leptons;
use rera21_match::battle::SonicSpan;

type Point = (i32, i32);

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
) {
    for (_, _, span) in waves {
        refract(c, cam, fog, span);
    }
}

fn refract(c: &mut Canvas, cam: Point, fog: &Fog, span: SonicSpan) {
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
    let vertices = [l, m, r, s, q, p];
    let start = project(cam, a);
    let end = project(cam, b);
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let octant = |x: i32, y: i32| {
        if f64::from(x.abs()) < f64::from(y.abs()) * (std::f64::consts::SQRT_2 - 1.0) {
            0
        } else {
            x.signum()
        }
    };
    let (sx, sy) = (octant(dx, dy), octant(dy, dx));
    let sample = (sy * c.w as i32 + sx) * 4;
    let y0 = vertices.iter().map(|p| p.1).min().unwrap().max(3);
    let y1 = vertices
        .iter()
        .map(|p| p.1)
        .max()
        .unwrap()
        .min(VIEW_H.min(c.h as i32) - 3);
    let limit = VIEW_W.min(c.w as i32) - 3;
    // Walk towards the source of each tap to avoid feeding tinted
    // pixels back into the next sample. Only the band is rasterised.
    for row in y0..y1 {
        let y = if sy < 0 { y1 - 1 - (row - y0) } else { row };
        let mut cuts = [0; 6];
        let mut n = 0;
        let mut prev = p;
        for cur in vertices {
            if (cur.1 > y) != (prev.1 > y) {
                cuts[n] = prev.0 + (y - prev.1) * (cur.0 - prev.0) / (cur.1 - prev.1);
                n += 1;
            }
            prev = cur;
        }
        cuts[..n].sort_unstable();
        for pair in cuts[..n].chunks_exact(2) {
            let (x0, x1) = (pair[0].max(3), pair[1].min(limit));
            for col in x0..x1 {
                let x = if sx < 0 { x1 - 1 - (col - x0) } else { col };
                let radius = ((x - start.0).pow(2) + (y - start.1).pow(2)).isqrt();
                let phase = (radius + 100 - i32::from(span.age)) as f32 * 0.125;
                let amplitude = ((phase.sin() * 12.0 + 0.49) as i32).abs();
                let shift = match amplitude {
                    0..=1 => 0,
                    2..=6 => 1,
                    7..=9 => 2,
                    _ => 3,
                };
                let at = (y * c.w as i32 + x) * 4;
                if shift != 0 && fog.opaque_at(x + shift * sx, y + shift * sy) {
                    continue;
                }
                let src = (at + shift * sample) as usize;
                let at = at as usize;
                let gain = 110 + amplitude * 8;
                let tint = |v: u8| (i32::from(v) * (256 + gain) / 256).min(255) as u8;
                c.pixels[at] = c.pixels[src];
                c.pixels[at + 1] = tint(c.pixels[src + 1]);
                c.pixels[at + 2] = tint(c.pixels[src + 2]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        draw(&mut canvas, (0, 0), &fog, [(1, 2, pulse)]);
        let middle = (super::super::ORIGIN_X + 90, super::super::ORIGIN_Y - 4);
        let mut count = 0;
        for (i, pixel) in canvas.pixels.chunks_exact(4).enumerate() {
            if pixel == water {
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
            draw(&mut canvas, cam, &fog, [(1, 2, pulse)]);
        }
        for row in canvas.pixels.chunks_exact(canvas.w * 4) {
            assert!(
                row[VIEW_W as usize * 4..]
                    .chunks_exact(4)
                    .all(|p| p == water)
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
        draw(&mut canvas, cam, &fog, [(1, 2, band(2)), (1, 2, band(19))]);
        assert!((cy - 24..cy + 24).any(|y| (cx - 50..cx).any(|x| {
            let i = (y as usize * canvas.w + x as usize) * 4;
            !fog.opaque_at(x, y) && canvas.pixels[i + 1] > water[1]
        })));
        let reverse = (2..=20).map(|age| {
            let mut pulse = band(age);
            std::mem::swap(&mut pulse.origin, &mut pulse.target);
            (2, 1, pulse)
        });
        draw(&mut canvas, cam, &fog, reverse);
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
