//! A continuous screen-space shroud, separate from world-cell targeting.
use super::{SightSource, VisionState};
use crate::battle::Battle;

pub(in crate::battle) struct ScreenSight {
    pub(in crate::battle) plane: VisionState,
    pub(in crate::battle) sources: Vec<(SightSource, i32)>,
    painted: Vec<(SightSource, i32)>,
    revision: u32,
    by_height: bool,
}

impl ScreenSight {
    pub(in crate::battle) fn new(w: i32, h: i32, by_height: bool) -> Self {
        Self {
            plane: VisionState::new(w, h),
            sources: Vec::new(),
            painted: Vec::new(),
            revision: 0,
            by_height,
        }
    }

    pub(in crate::battle) fn refresh(&mut self, battle: &Battle) {
        let plane = &mut self.plane;
        let reset = self.revision != plane.revision;
        let mut changed = false;
        for (i, &(source, z)) in self.sources.iter().enumerate() {
            if !reset && self.painted.get(i) == Some(&(source, z)) {
                continue;
            }
            let shift = ((i64::from(z) * 15 + 52) / 104 / 30) as i32;
            let level = z / 104;
            let cx = source.x - shift;
            let cy = source.y - shift;
            let right = cx + source.footprint_w.max(1) - 1;
            let bottom = cy + source.footprint_h.max(1) - 1;
            let r = source.radius.max(0);
            let grid = battle.terrain_grid().filter(|_| self.by_height);
            for y in (cy - r).max(0)..=(bottom + r).min(plane.height - 1) {
                let dy = y - y.clamp(cy, bottom);
                let reach = row_extent(r, dy.abs());
                let lo = (cx - reach).max(0);
                let hi = (right + reach).min(plane.width - 1);
                if lo > hi {
                    continue;
                }
                let row = (y * plane.width) as usize;
                if let Some(grid) = grid {
                    for x in lo..=hi {
                        let index = row + x as usize;
                        if plane.explored.get(index) {
                            continue;
                        }
                        // Look one compass step toward the source in ground
                        // space. The two-cell offset projects a four-level cliff.
                        let dx = x - x.clamp(cx, right);
                        let ox = x + shift + 2 - inward(dx, dy);
                        let oy = y + shift + 2 - inward(dy, dx);
                        if grid.get(ox, oy).is_some_and(|c| i32::from(c.z) > level + 3) {
                            continue;
                        }
                        changed |= plane.explored.set(index, true);
                    }
                } else {
                    changed |= plane.explored.or_span(row + lo as usize, row + hi as usize);
                }
            }
        }
        if changed {
            plane.bump();
        }
        self.revision = plane.revision;
        std::mem::swap(&mut self.painted, &mut self.sources);
    }
}

// Alternating horizontal runs with the corners cut back to the tip.
fn row_extent(radius: i32, dy: i32) -> i32 {
    (radius - dy / 2).min(2 * (radius - dy) + 1)
}

fn inward(d: i32, other: i32) -> i32 {
    if d.abs() * 2 < other.abs() {
        0
    } else {
        d.signum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mission::SightEffect;
    use rera21_sim::map::terrain::Grid;

    #[test]
    fn sight_moves_up_with_the_viewer_and_stays_blocked_behind_a_high_cliff() {
        let mut battle = Battle::new(20, 20, vec![], vec![false; 400]);
        let mut grid = Grid::default();
        grid.resize(20, 20);
        grid.get_mut(11, 10).unwrap().z = 4;
        assert!(battle.bind_terrain(grid));
        let source = SightSource {
            x: 8,
            y: 8,
            radius: 2,
            footprint_w: 1,
            footprint_h: 1,
        };
        let mut layer = ScreenSight::new(20, 20, true);
        layer.sources.push((source, 0));
        layer.refresh(&battle);
        assert!(layer.plane.is_explored(8, 8));
        assert!(!layer.plane.is_explored(10, 8));
        layer.sources.clear();
        layer.sources.push((source, 416));
        layer.refresh(&battle);
        assert!(layer.plane.is_explored(4, 6));
        assert!(layer.plane.is_explored(8, 6));
        assert!(!layer.plane.is_explored(10, 8));
        layer.plane.apply_effect(SightEffect::Reset);
        layer.sources.clear();
        layer.sources.push((source, 416));
        layer.refresh(&battle);
        assert!(layer.plane.is_explored(4, 6));
        assert!(!layer.plane.is_explored(8, 8));
    }
    #[test]
    fn reveal_rings_have_the_expected_areas() {
        for (r, n) in [1, 9, 21, 37, 61, 89, 121, 161, 205, 253, 309]
            .into_iter()
            .enumerate()
        {
            let r = r as i32;
            assert_eq!(
                (-r..=r)
                    .map(|d| 2 * row_extent(r, d.abs()) + 1)
                    .sum::<i32>(),
                n
            );
        }
    }
}
