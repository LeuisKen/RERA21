//! Directional burning infantry art consists of eight run banks and a
//! one-shot collapse. Plan the route once, independent of paint frequency.
use super::{Canvas, Clip, CombatVisual, Drawn, FrameLight, Ini, Rc, Terrain, flag_yes, paint_at};
use crate::terrain::{SURFACE_LAND, SURFACE_WATER};

const CELL: i32 = 256;
const STRIDE: i32 = 18;
const RUNS: usize = 7;
const DIRECTIONS: [(i32, i32); 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

pub(super) fn bank_width(art: &Ini, name: &str, count: usize) -> u16 {
    if !flag_yes(art.get(name, "IsFlamingGuy")) {
        return 0;
    }
    art.get(name, "RunningFrames")
        .and_then(|n| n.trim().parse::<u16>().ok())
        .filter(|&n| 8 * usize::from(n) < count)
        .unwrap_or(0)
}

#[derive(Default, Clone, Copy)]
struct Leg {
    end: [i32; 2],
    until: u32,
    bank: u8,
}

#[derive(Default)]
struct Route {
    legs: [Leg; RUNS],
    len: usize,
}

fn cell(at: [i32; 2]) -> [i32; 2] {
    at.map(|v| (v + CELL / 2).div_euclid(CELL))
}

fn toward_water(land: &Terrain, [x, y]: [i32; 2]) -> Option<(i32, i32)> {
    // The shore search favors cells in front of the current position.
    let mut best = None;
    let mut score = i32::MAX;
    for dx in -5i32..5 {
        for dy in -5i32..5 {
            if land.surface(x + dx, y + dy) != SURFACE_WATER {
                continue;
            }
            let distance = (dx * dx + dy * dy).isqrt() - if dx > 0 || dy > 0 { 3 } else { 0 };
            if distance < score {
                best = Some((dx.signum(), dy.signum()));
                score = distance;
            }
        }
    }
    best
}

impl Route {
    fn plan(land: &Terrain, mut at: [i32; 2], mut seed: u32) -> Self {
        let mut route = Self::default();
        let mut age = 0;
        for leg in &mut route.legs {
            let [x, y] = cell(at);
            if land.surface(x, y) != SURFACE_LAND {
                break;
            }
            // A private visual stream cannot advance combat or AI draws.
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let valid = |&(dx, dy): &(i32, i32)| {
                matches!(land.surface(x + dx, y + dy), SURFACE_LAND | SURFACE_WATER)
                    && land.z_at(x, y).abs_diff(land.z_at(x + dx, y + dy)) <= 1
            };
            let next = toward_water(land, [x, y]).filter(valid).or_else(|| {
                (0..8)
                    .map(|i| DIRECTIONS[(i + seed as usize % 8) % 8])
                    .find(valid)
            });
            let Some((dx, dy)) = next else { break };
            let end = [(x + dx) * CELL, (y + dy) * CELL];
            let delta = [end[0] - at[0], end[1] - at[1]];
            let distance = (delta[0].pow(2) + delta[1].pow(2)).isqrt();
            age += (distance as u32).div_ceil(STRIDE as u32).max(1);
            let dir = DIRECTIONS.iter().position(|&d| d == (dx, dy)).unwrap();
            *leg = Leg {
                end,
                until: age,
                bank: super::super::infantry_shp_facing(dir as u8) as u8,
            };
            route.len += 1;
            at = end;
        }
        route
    }

    fn duration(&self) -> u32 {
        self.legs[..self.len].last().map_or(0, |leg| leg.until)
    }

    fn sample(&self, mut pos: [i32; 2], age: u32, tick: u32, width: u32) -> ([i32; 2], usize) {
        let mut start = 0;
        for leg in &self.legs[..self.len] {
            if age < leg.until {
                for (p, end) in pos.iter_mut().zip(leg.end) {
                    *p += (end - *p) * (age - start) as i32 / (leg.until - start) as i32;
                }
                let pose = u32::from(leg.bank) * width + (tick / 3) % width;
                return (pos, pose as usize);
            }
            pos = leg.end;
            start = leg.until;
        }
        (pos, (8 * width + 1 + age - start) as usize)
    }
}

pub(super) struct Runner {
    clip: Rc<Clip>,
    id: u32,
    start: u32,
    position: [i32; 3],
    route: Route,
}

impl Runner {
    pub(super) fn new(
        clip: Rc<Clip>,
        event: CombatVisual,
        position: [i32; 3],
        land: &Terrain,
    ) -> Self {
        let [x, y, _] = position;
        let seed = event.tick.rotate_left(13) ^ event.target;
        Self {
            clip,
            id: event.target,
            start: event.tick,
            position,
            route: Route::plan(land, [x, y], seed.max(1)),
        }
    }

    pub(super) fn alive(&self, now: u32) -> bool {
        let first = usize::from(self.clip.running_frames) * 8 + 1;
        let tail = self.clip.frames.len().saturating_sub(first) as u32;
        now.saturating_sub(self.start) < self.route.duration() + tail
    }

    pub(super) fn paint(
        &self,
        canvas: &mut Canvas,
        drawn: &mut Option<Vec<Drawn>>,
        land: &Terrain,
        cam: (i32, i32),
        now: u32,
        light: FrameLight<'_>,
    ) -> bool {
        if !self.alive(now) {
            return false;
        }
        let Some(age) = now.checked_sub(self.start) else {
            return true;
        };
        let [x, y, initial_z] = self.position;
        let ([x, y], frame) = self
            .route
            .sample([x, y], age, now, self.clip.running_frames.into());
        let [cx, cy] = cell([x, y]);
        let level = land.z_at(cx, cy);
        let z = if age == 0 {
            initial_z
        } else {
            i32::from(level) * 104 + land.rise(cx, cy, x - cx * CELL, y - cy * CELL)
        };
        let (wx, wy) = crate::motion::project_leptons(x.into(), y.into(), z.into());
        paint_at(
            canvas,
            drawn,
            &self.clip,
            self.id,
            frame,
            (556 + wx - cam.0, 480 + wy - cam.1),
            Some((light, (cx, cy, level))),
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_banks_advance_on_the_world_clock_and_exit_once() {
        let land = crate::terrain::test_terrain_with_map(
            8,
            8,
            [0, 0, 8, 8],
            vec![(4, 5, 0, 13), (5, 5, 0, 13)],
        );
        let at = [4 * CELL, 5 * CELL];
        let route = Route::plan(&land, at, 123);
        assert_eq!(route.len, RUNS);
        let first = route.sample(at, 0, 0, 6);
        let next = route.sample(at, 3, 3, 6);
        assert_eq!(first.1 + 1, next.1);
        assert!(next.0[0] > first.0[0]);
        assert_eq!(route.sample(at, 0, 0, 6), first);
        assert_eq!(route.sample(at, route.duration(), 0, 6).1, 49);
        assert_eq!(route.sample(at, route.duration() + 1, 0, 6).1, 50);
    }

    #[test]
    fn isolated_cell_uses_the_collapse_bank_without_displacement() {
        let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(4, 5, 0, 13)]);
        let at = [4 * CELL, 5 * CELL];
        assert_eq!(Route::plan(&land, at, 42).sample(at, 0, 0, 3), (at, 25));
    }
}
