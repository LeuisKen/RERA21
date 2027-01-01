//! A continuous screen-space shroud, separate from world-cell targeting.
use super::{ExploredPlane, SightSource, VisionState};
use crate::battle::{Battle, KIND_BASE};
use crate::mission::{Glimpse, Mission, Survey};
use rera21_sim::battle::KIND_INFANTRY;

/// World height of one terrain level.
const LEVEL: i32 = 104;

pub(in crate::battle) struct ScreenSight {
    pub(in crate::battle) plane: VisionState,
    pub(in crate::battle) sources: Vec<(SightSource, i32)>,
    painted: Vec<(SightSource, i32)>,
    revision: u32,
    by_height: bool,
}

impl ScreenSight {
    pub(in crate::battle) fn height_shift(z: i32) -> i32 {
        ((i64::from(z) * 15 + 52) / i64::from(LEVEL) / 30) as i32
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

    pub(in crate::battle) fn empty_like(&self) -> Self {
        Self::new(self.plane.width, self.plane.height, self.by_height)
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
        let level = z / LEVEL;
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
                    if let Some(shared) = overlap.as_deref_mut()
                        && plane.explored.get(index)
                    {
                        shared.set(index, true);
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

    /// Whether the player sees the place where a point of this cell is drawn.
    /// Two levels move the picture by one cell. An odd level lies on two
    /// cells, and one of them is enough.
    fn shows(&self, x: i32, y: i32, level: i32) -> bool {
        let half = level.div_euclid(2);
        let shown = |shift: i32| self.plane.is_explored(x - shift, y - shift);
        shown(half) || (level.rem_euclid(2) == 1 && shown(half + 1))
    }

    fn ground_shown(&self, battle: &Battle, x: i32, y: i32) -> bool {
        let level = battle
            .terrain_grid()
            .and_then(|grid| grid.get(x, y))
            .map_or(0, |cell| i32::from(cell.z));
        self.shows(x, y, level)
    }

    fn shows_foundation(&self, battle: &Battle, [x, y]: [i32; 2], [w, h]: [i32; 2]) -> bool {
        (y..y + h).any(|row| (x..x + w).any(|col| self.ground_shown(battle, col, row)))
    }

    pub(in crate::battle) fn survey(
        &self,
        mission: &mut Mission,
        battle: &Battle,
        survey: Survey,
    ) -> bool {
        mission.discover_markers(survey, |origin, foundation| {
            self.shows_foundation(battle, origin, foundation)
        });
        mission.discover(battle, survey, |i, entered| {
            self.glimpse(battle, i, entered)
        })
    }

    /// How the unit at `ui` appears to the player, independent of the camera
    /// and of the logical grid used for weapon targeting. `entered` tells
    /// that it has just reached its cell.
    pub(in crate::battle) fn glimpse(&self, battle: &Battle, ui: usize, entered: bool) -> Glimpse {
        let unit = &battle.units()[ui];
        let visible = |shown: bool, glimpse| if shown { glimpse } else { Glimpse::Hidden };
        if unit.kind == KIND_BASE {
            let (w, h) = battle.structure_size(unit.id).unwrap_or((1, 1));
            let shown = self.shows_foundation(battle, [unit.x, unit.y], [w, h]);
            return visible(shown, Glimpse::Reported);
        }
        let flying = battle.air_height(unit.id) > 0;
        if flying || (!entered && battle.unit_on_bridge(unit.id)) {
            // An opening cell reports only what stands on its ground.
            let level = battle.sight_origin(ui).map_or(0, |[_, _, z]| z / LEVEL);
            let shown = self.shows(unit.x, unit.y, level)
                || (entered && self.plane.is_explored(unit.x, unit.y));
            let glimpse = if entered {
                Glimpse::Reported
            } else {
                Glimpse::Unreported
            };
            return visible(shown, glimpse);
        }
        let shown = self.ground_shown(battle, unit.x, unit.y);
        if entered {
            // The map cell itself counts as well, wherever it is drawn.
            let shown = shown || self.plane.is_explored(unit.x, unit.y);
            return visible(shown, Glimpse::Reported);
        }
        if shown && unit.kind == KIND_INFANTRY && !first_in_cell(battle, ui) {
            return Glimpse::Unreported;
        }
        visible(shown, Glimpse::Reported)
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
            level * LEVEL,
            None,
        ) {
            self.plane.bump();
        }
    }

    /// Each ground cell contributes a small sight footprint independent
    /// of the configurable radius used by a single waypoint. Publish once
    /// so an object spanning several cells is discovered only once.
    pub(in crate::battle) fn reveal_zone(
        world: &mut VisionState,
        mut screen: Option<&mut Self>,
        battle: &mut Battle,
        x: i32,
        y: i32,
    ) {
        const ZONE_SIGHT: i32 = 2;
        let mut ground_changed = false;
        let mut screen_changed = false;
        battle.visit_ground_zone(x, y, |battle, x, y| {
            ground_changed |= world.paint_observer(SightSource::observer(x, y, ZONE_SIGHT), None);
            if let Some(layer) = screen.as_deref_mut() {
                let level = battle
                    .terrain_grid()
                    .and_then(|g| g.get(x, y))
                    .map_or(0, |c| i32::from(c.z) / 2);
                let half = level / 2;
                screen_changed |= Self::paint::<false>(
                    &mut layer.plane,
                    layer.by_height,
                    battle,
                    SightSource::observer(x - half, y - half, ZONE_SIGHT),
                    level * LEVEL,
                    None,
                );
            }
        });
        if ground_changed {
            world.bump();
        }
        if screen_changed && let Some(layer) = screen {
            layer.plane.bump();
        }
    }

    /// An aircraft checks the shroud around its release point and over its
    /// target. Its own map keeps what it saw even after it leaves the area.
    fn observe_release(
        battle: &Battle,
        shot: &rera21_sim::battle::AircraftSight,
        radius: i32,
        world: &mut VisionState,
        mut screen: Option<&mut Self>,
    ) {
        if radius <= 0 {
            return;
        }
        let [x, y, z] = shot.origin;
        let [tx, ty, tz] = shot.target;
        let visible = |x, y, z| {
            if let Some(layer) = screen.as_ref() {
                layer.shows(x, y, z / LEVEL)
            } else {
                let floor = super::super::observer_floor(battle, x, y);
                let shift = Self::height_shift(z) - Self::height_shift(floor);
                world.is_explored(x - shift, y - shift)
            }
        };
        // These are the distinct samples of the attack check, independent
        // of the configured radius. The opposite lateral corner is not sampled.
        if visible(x, y, z)
            && visible(x + 2, y + 2, z)
            && visible(x - 2, y - 2, z)
            && visible(x + 2, y - 2, z)
            && visible(tx, ty, tz)
        {
            return;
        }
        let floor = super::super::observer_floor(battle, x, y);
        let shift = Self::height_shift(z) - Self::height_shift(floor);
        world.reveal_building(x - shift, y - shift, 1, 1, radius);
        if let Some(layer) = screen.as_mut()
            && Self::paint::<false>(
                &mut layer.plane,
                layer.by_height,
                battle,
                SightSource::observer(x, y, radius),
                z,
                None,
            )
        {
            layer.plane.bump();
        }
    }

    pub(in crate::battle) fn fire(
        battle: &Battle,
        aircraft_radius: i32,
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
        for shot in battle.aircraft_sight() {
            if let Some(plane) = bank
                .as_deref_mut()
                .and_then(|layers| layers.get_mut(shot.viewer))
            {
                Self::observe_release(battle, shot, aircraft_radius, plane, None);
            }
            if shot.viewer == battle.human_side() {
                Self::observe_release(battle, shot, aircraft_radius, world, screen.as_deref_mut());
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
            if let Some(plane) = bank
                .as_deref_mut()
                .and_then(|layers| layers.get_mut(shot.viewer))
            {
                plane_fire(plane);
            }
            if shot.viewer == battle.human_side()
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

/// An opening cell reports a single object, the one closest to its upper
/// corner. The last of two equally close ones wins.
fn first_in_cell(battle: &Battle, ui: usize) -> bool {
    let rank = |id: u32| {
        let distance = match battle.unit_sub_cell(id) {
            Some(1) => 0,
            Some(2 | 3) => 2,
            Some(4) => 3,
            _ => 1,
        };
        (distance, std::cmp::Reverse(id))
    };
    let unit = &battle.units()[ui];
    let own = rank(unit.id);
    battle.units().iter().all(|other| {
        (other.x, other.y) != (unit.x, unit.y)
            || other.hp <= 0
            || other.kind == KIND_BASE
            || battle.air_height(other.id) > 0
            || battle.unit_on_bridge(other.id)
            || rank(other.id) >= own
    })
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
    use crate::battle::Unit;
    use crate::mission::SightEffect;
    use rera21_sim::battle::KIND_TANK;
    use rera21_sim::map::terrain::Grid;

    #[test]
    fn aircraft_release_explores_the_projected_cell_permanently_at_the_rule_radius() {
        let mut battle = Battle::new(40, 40, vec![], vec![false; 1600]);
        let mut grid = Grid::default();
        grid.resize(40, 40);
        grid.get_mut(20, 20).unwrap().z = 2;
        assert!(battle.bind_terrain(grid));
        let shot = rera21_sim::battle::AircraftSight {
            viewer: 0,
            origin: [20, 20, 2 * LEVEL + 1500],
            target: [22, 21, 0],
        };
        for radius in [0, 2, 5] {
            let mut world = VisionState::new(40, 40);
            let mut layer = ScreenSight::new(40, 40, true);
            ScreenSight::observe_release(&battle, &shot, radius, &mut world, Some(&mut layer));
            world.expire_fire();
            layer.plane.expire_fire();
            for (plane, c) in [(&world, 13), (&layer.plane, 12)] {
                assert_eq!(plane.is_explored(c + radius, c), radius != 0);
                assert!(!plane.is_explored(c + radius + 1, c));
                assert!(!plane.is_explored(20, 20));
                assert!(!plane.is_explored(22, 21));
            }
        }
    }

    #[test]
    fn fully_seen_release_skips_a_new_disk_but_a_shrouded_target_triggers_it() {
        let battle = Battle::new(40, 40, vec![], vec![false; 1600]);
        let mut world = VisionState::new(40, 40);
        for (x, y) in [(12, 12), (14, 14), (10, 10), (14, 10)] {
            world.reveal_building(x, y, 1, 1, 0);
        }
        let mut shot = rera21_sim::battle::AircraftSight {
            viewer: 0,
            origin: [20, 20, 16 * LEVEL],
            target: [12, 12, 0],
        };
        ScreenSight::observe_release(&battle, &shot, 5, &mut world, None);
        assert!(!world.is_explored(11, 12));
        shot.target = [20, 20, 0];
        ScreenSight::observe_release(&battle, &shot, 5, &mut world, None);
        assert!(world.is_explored(11, 12));
    }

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

    fn seen(cells: &[(i32, i32)]) -> ScreenSight {
        let mut screen = ScreenSight::new(32, 32, false);
        for &(x, y) in cells {
            screen
                .plane
                .apply_effect(SightEffect::Reveal { x, y, radius: 0 });
        }
        screen
    }

    fn scene(units: &[(u8, i32, i32)], levels: &[(i32, i32, u8)]) -> Battle {
        let units = (1..)
            .zip(units)
            .map(|(id, &(kind, x, y))| Unit {
                id,
                side: 1,
                x,
                y,
                hp: 100,
                kind,
            })
            .collect();
        let mut battle = Battle::new(32, 32, units, vec![false; 1024]);
        let mut grid = Grid::default();
        grid.resize(32, 32);
        for &(x, y, z) in levels {
            grid.get_mut(x, y).unwrap().z = z;
        }
        assert!(battle.bind_terrain(grid));
        battle
    }

    #[test]
    fn an_object_is_visible_where_its_ground_is_drawn() {
        // Two levels are one cell. An odd level lies on two cells.
        for (level, drawn) in [(0, 0..=0), (1, 0..=1), (2, 1..=1), (3, 1..=2), (4, 2..=2)] {
            let battle = scene(&[(KIND_TANK, 16, 16)], &[(16, 16, level)]);
            for shift in 0..4 {
                let screen = seen(&[(16 - shift, 16 - shift)]);
                let expected = if drawn.contains(&shift) {
                    Glimpse::Reported
                } else {
                    Glimpse::Hidden
                };
                assert_eq!(screen.glimpse(&battle, 0, false), expected, "level {level}");
            }
            // A tank that enters the cell is found by the map cell as well.
            let screen = seen(&[(16, 16)]);
            assert_eq!(screen.glimpse(&battle, 0, true), Glimpse::Reported);
        }
    }

    #[test]
    fn each_cell_of_a_foundation_reveals_the_building() {
        let mut battle = scene(&[(KIND_BASE, 10, 10)], &[]);
        assert!(battle.reserve_structure(1, 3, 2));
        for (x, y, visible) in [
            (10, 10, true),
            (12, 11, true),
            (13, 10, false),
            (9, 10, false),
        ] {
            let glimpse = seen(&[(x, y)]).glimpse(&battle, 0, false);
            assert_eq!(glimpse == Glimpse::Reported, visible, "{x},{y}");
            assert_eq!(glimpse == Glimpse::Hidden, !visible, "{x},{y}");
        }
    }

    #[test]
    fn an_opening_cell_reports_one_soldier() {
        let foot = (KIND_INFANTRY, 5, 5);
        let mut battle = scene(&[foot, foot, foot, (KIND_INFANTRY, 6, 5)], &[]);
        for (id, spot) in [(1, 2), (2, 3), (3, 4), (4, 4)] {
            assert!(battle.set_unit_sub_cell(id, spot));
        }
        let screen = seen(&[(5, 5), (6, 5)]);
        let all = |entered| [0, 1, 2, 3].map(|i| screen.glimpse(&battle, i, entered));
        use Glimpse::{Reported, Unreported};
        assert_eq!(all(false), [Unreported, Reported, Unreported, Reported]);
        assert_eq!(all(true), [Reported; 4]);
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
        crate::battle::apply_sight_effects(&mut world, Some(&mut layer), &mut battle, effects);
        assert!(world.is_explored(16, 16));
        assert!(layer.plane.is_explored(12, 12));
        assert!(!layer.plane.is_explored(16, 16));
        assert!(!world.is_explored(12, 12));
    }

    #[test]
    fn zone_follows_land_and_does_not_jump_a_channel_or_reveal_from_invalid_cells() {
        use rera21_sim::map::terrain::LandKind;
        let mut battle = Battle::new(40, 24, vec![], vec![false; 960]);
        let mut grid = Grid::default();
        grid.resize(40, 24);
        for y in 0..24 {
            for x in 20..26 {
                grid.get_mut(x, y).unwrap().land = LandKind::Water;
            }
        }
        assert!(battle.bind_terrain(grid));
        let mut layer = ScreenSight::new(40, 24, true);
        let mut world = VisionState::new(40, 24);
        for x in [-1, 40, 21] {
            ScreenSight::reveal_zone(&mut world, Some(&mut layer), &mut battle, x, 10);
            assert!(!world.is_explored(4, 10) && !layer.plane.is_explored(21, 10));
        }
        ScreenSight::reveal_zone(&mut world, Some(&mut layer), &mut battle, 3, 10);
        for sight in [&world, &layer.plane] {
            assert!(sight.is_explored(18, 18));
            assert!(sight.is_explored(21, 10));
            assert!(!sight.is_explored(22, 10));
            assert!(!sight.is_explored(26, 10));
        }
        let revision = world.revision();
        ScreenSight::reveal_zone(&mut world, Some(&mut layer), &mut battle, 17, 11);
        assert_eq!(world.revision(), revision);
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
