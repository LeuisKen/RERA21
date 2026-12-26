//! A continuous screen-space shroud, separate from world-cell targeting.
use super::{ExploredPlane, SightSource, VisionState};
use crate::battle::Battle;

pub(in crate::battle) struct ScreenSight {
    pub(in crate::battle) plane: VisionState,
    pub(in crate::battle) sources: Vec<(SightSource, i32)>,
    painted: Vec<(SightSource, i32)>,
    revision: u32,
    by_height: bool,
}

impl ScreenSight {
    pub(in crate::battle) fn height_shift(z: i32) -> i32 {
        ((i64::from(z) * 15 + 52) / 104 / 30) as i32
    }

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
            changed |= Self::paint::<false>(plane, self.by_height, battle, source, z, None);
        }
        self.finish(changed);
    }

    pub(super) fn paint_counted(&mut self, battle: &Battle, i: usize, overlap: &mut ExploredPlane) {
        let (source, z) = self.sources[i];
        Self::paint::<false>(
            &mut self.plane,
            self.by_height,
            battle,
            source,
            z,
            Some(overlap),
        );
    }

    fn paint<const FIRE: bool>(
        plane: &mut VisionState,
        by_height: bool,
        battle: &Battle,
        source: SightSource,
        z: i32,
        mut overlap: Option<&mut ExploredPlane>,
    ) -> bool {
        let mut changed = false;
        let shift = Self::height_shift(z);
        let level = z / 104;
        let cx = source.x - shift;
        let cy = source.y - shift;
        let right = cx + source.footprint_w.max(1) - 1;
        let bottom = cy + source.footprint_h.max(1) - 1;
        let r = source.radius.max(0);
        let grid = battle.terrain_grid().filter(|_| by_height);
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
                    if overlap.is_none() && plane.explored.get(index) {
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
                    if let Some(shared) = overlap.as_deref_mut() {
                        if plane.explored.get(index) {
                            shared.set(index, true);
                        }
                    }
                    changed |= if FIRE {
                        plane.expose(index)
                    } else {
                        plane.explored.set(index, true)
                    };
                }
            } else if FIRE {
                for x in lo..=hi {
                    changed |= plane.expose(row + x as usize);
                }
            } else if let Some(shared) = overlap.as_deref_mut() {
                changed |= plane.reveal_counted(row + lo as usize, row + hi as usize, shared);
            } else {
                changed |= plane.explored.or_span(row + lo as usize, row + hi as usize);
            }
        }
        changed
    }

    /// Object discovery uses the projected ground cell, independent of
    /// camera position and the logical grid used for weapon targeting.
    pub(in crate::battle) fn discovers(&self, battle: &Battle, x: i32, y: i32) -> bool {
        let shift = super::super::ground_sight_shift(battle, x, y);
        self.plane.is_explored(x - shift, y - shift)
    }

    /// A waypoint starts at the lifted map cell. The sight walk then
    /// projects its height just as it does for a live observer.
    pub(in crate::battle) fn reveal_waypoint(
        &mut self,
        battle: &Battle,
        x: i32,
        y: i32,
        radius: i32,
    ) {
        if radius <= 0 {
            return;
        }
        let level = battle
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map_or(0, |cell| i32::from(cell.height(cell.has_bridge())));
        let half = level / 2;
        let source = SightSource::observer(x - half, y - half, radius);
        if Self::paint::<false>(
            &mut self.plane,
            self.by_height,
            battle,
            source,
            level * 104,
            None,
        ) {
            self.plane.bump();
        }
    }

    pub(in crate::battle) fn fire(
        battle: &Battle,
        world: &mut VisionState,
        mut screen: Option<&mut Self>,
        mut bank: Option<&mut super::VisionBank>,
    ) {
        // The map sweeps pending cells every 120 logical frames. Opening
        // setup and the first published frame precede the first full interval.
        let tick = battle.tick_count();
        if tick > 120 && (tick - 2).is_multiple_of(120) {
            world.expire_fire();
            if let Some(layer) = screen.as_deref_mut() {
                layer.plane.expire_fire();
                layer.revision = layer.plane.revision;
            }
            if let Some(layers) = bank.as_deref_mut() {
                for layer in &mut layers.layers {
                    layer.1.expire_fire();
                }
            }
        }
        for shot in battle.fire_sight() {
            let (x, y, z) = (shot.x, shot.y, shot.z);
            let floor = super::super::observer_floor(battle, x, y);
            let shift = Self::height_shift(z) - Self::height_shift(floor);
            let source = SightSource::observer(x, y, 3);
            let plane_fire = |plane: &mut VisionState| {
                if plane.is_explored(x - shift, y - shift) {
                    return false;
                }
                let area = SightSource::observer(x - shift, y - shift, source.radius);
                if Self::paint::<true>(plane, false, battle, area, 0, None) {
                    plane.invalidate_snapshot();
                }
                true
            };
            let local = super::super::sight_contributor(battle, shot.viewer);
            if let Some(layers) = bank.as_deref_mut() {
                if let Some(plane) = layers.get_mut(shot.viewer) {
                    plane_fire(plane);
                }
                if local
                    && shot.viewer != super::SIDE_PLAYER
                    && let Some(plane) = layers.get_mut(super::SIDE_PLAYER)
                {
                    plane_fire(plane);
                }
            }
            if local
                && plane_fire(world)
                && let Some(layer) = screen.as_deref_mut()
                && Self::paint::<true>(&mut layer.plane, layer.by_height, battle, source, z, None)
            {
                layer.plane.invalidate_snapshot();
                layer.revision = layer.plane.revision;
            }
        }
    }

    pub(super) fn finish(&mut self, changed: bool) {
        let plane = &mut self.plane;
        if changed {
            plane.bump();
        }
        self.revision = plane.revision;
        std::mem::swap(&mut self.painted, &mut self.sources);
    }
}

// Alternating horizontal runs with the corners cut back to the tip.
pub(super) fn row_extent(radius: i32, dy: i32) -> i32 {
    (radius - dy / 2).min((radius - dy).saturating_mul(2).saturating_add(1))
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
    fn elevated_waypoint_uses_the_cell_level_before_projection_and_keeps_odd_steps() {
        for level in [0, 1, 4, 5, 6] {
            let mut battle = Battle::new(32, 32, vec![], vec![false; 1024]);
            let mut grid = Grid::default();
            grid.resize(32, 32);
            grid.get_mut(16, 16).unwrap().z = level;
            assert!(battle.bind_terrain(grid));
            let mut screen = ScreenSight::new(32, 32, false);
            screen.reveal_waypoint(&battle, 16, 16, 0);
            assert!(!screen.plane.is_explored(16, 16));
            screen.reveal_waypoint(&battle, 16, 16, 2);
            let center = 16 - 2 * i32::from(level / 2);
            assert!(screen.plane.is_explored(center - 2, center));
            assert!(screen.plane.is_explored(center + 2, center));
            assert!(!screen.plane.is_explored(center - 3, center));
            let revision = screen.plane.revision();
            screen.reveal_waypoint(&battle, 16, 16, 2);
            assert_eq!(screen.plane.revision(), revision);
        }
    }

    #[test]
    fn discovery_follows_the_projected_edge_on_elevated_ground() {
        let mut battle = Battle::new(32, 32, vec![], vec![false; 1024]);
        let mut grid = Grid::default();
        grid.resize(32, 32);
        for y in 16..=19 {
            grid.get_mut(16, y).unwrap().z = 4;
        }
        assert!(battle.bind_terrain(grid));
        let mut screen = ScreenSight::new(32, 32, false);
        screen.reveal_waypoint(&battle, 16, 16, 4);
        assert!(screen.discovers(&battle, 16, 16));
        assert!(!screen.discovers(&battle, 16, 19));
        screen.reveal_waypoint(&battle, 16, 19, 4);
        assert!(screen.discovers(&battle, 16, 19));
    }

    #[test]
    fn waypoint_projects_from_bridge_deck_without_moving_ground_selection() {
        let mut battle = Battle::new(32, 32, vec![], vec![false; 1024]);
        let mut grid = Grid::default();
        grid.resize(32, 32);
        let tile = grid.get_mut(16, 16).unwrap();
        tile.bridge = rera21_sim::map::terrain::BridgeDeck::High;
        tile.bridge_elev = 4;
        assert!(battle.bind_terrain(grid));
        let mut layer = ScreenSight::new(32, 32, true);
        let mut world = VisionState::new(32, 32);
        let effects = vec![SightEffect::Waypoint {
            x: 16,
            y: 16,
            radius: 2,
        }];
        crate::battle::apply_sight_effects(&mut world, Some(&mut layer), &battle, effects);
        assert!(world.is_explored(16, 16));
        assert!(layer.plane.is_explored(12, 12));
        assert!(!layer.plane.is_explored(16, 16));
        assert!(!world.is_explored(12, 12));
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
