//! Ordinary group moves assign navigation goals before any member starts a
//! new stride. A goal is not a reservation. Sub-cell ownership stays with
//! the locomotor, including the stride in progress when the command arrives.

use super::{Battle, MOBILITY_FLY, MOBILITY_LAND};
use crate::map::terrain::CellLevel;

type Cell = (i32, i32);

// The probe walks six unit-length intervals from the click along each ray.
// This bounds the footprint of a formation, never the number of recipients.
const REACH: i32 = 6;
const SPAN: usize = (REACH * 2 + 1) as usize;

#[derive(Clone, Copy)]
pub(super) struct Member {
    /// Index in the sorted admitted list, also the destination slot.
    order: usize,
    /// First occurrence in the player selection before filtering and sorting.
    rank: usize,
    ui: usize,
    position: [i32; 3],
    source: usize,
    distance: u64,
}

fn distance(a: [i32; 3], b: [i32; 3]) -> u64 {
    a.into_iter()
        .zip(b)
        .map(|(a, b)| u64::from(a.abs_diff(b)).pow(2))
        .sum::<u64>()
        .isqrt()
}

/// Nearest cell to a point on the ray from the center of the clicked cell.
/// Each axis is rounded after scaling, without accumulating diagonal drift.
fn offset(delta: Cell, step: i32) -> Cell {
    let square =
        u64::from(delta.0.unsigned_abs()).pow(2) + u64::from(delta.1.unsigned_abs()).pow(2);
    if square == 0 {
        return (0, 0);
    }
    let axis = |v: i32| {
        let twice = u64::from(v.unsigned_abs()) * (2 * step) as u64;
        let magnitude = (twice * twice / square).isqrt().div_ceil(2);
        v.signum() * magnitude as i32
    };
    (axis(delta.0), axis(delta.1))
}

fn mark((dx, dy): Cell) -> usize {
    (dy + REACH) as usize * SPAN + (dx + REACH) as usize
}

impl Battle {
    /// Return false for moves using other surface or movement models. They
    /// retain their own layer, terrain and lane allocation.
    pub(super) fn assign_formation(&mut self, x: i32, y: i32, selection: &[u32]) -> bool {
        if self.order_ids.len() < 2 || self.terrain_grid().and_then(|g| g.get(x, y)).is_none() {
            return false;
        }
        self.ensure_occupancy();
        self.formation.clear();
        let mut sum = [0i64; 3];
        let flight = self
            .index_of(self.order_ids[0])
            .is_some_and(|i| self.agents[i].motion.jet != 0);
        for (order, &id) in self.order_ids.iter().enumerate() {
            let Some(ui) = self.index_of(id) else {
                return false;
            };
            let a = &self.agents[ui];
            if flight {
                if a.motion.jet == 0 {
                    return false;
                }
                if order == 0 && !self.formation_air_cell(x, y) {
                    return false;
                }
            } else {
                if a.mobility != MOBILITY_LAND
                    || a.motion.jet != 0
                    || self.unit_on_bridge(id)
                    || !(self.is_walking_infantry(ui) || self.is_ground_drive(ui))
                {
                    return false;
                }
                let Some((goal, false)) = self.move_surface(x, y, MOBILITY_LAND, Some(id)) else {
                    return false;
                };
                if self.assign_cell_blocked(goal, MOBILITY_LAND, false, &[]) {
                    return false;
                }
            }
            // Surface samples use cell centers as zero. Shift to the grid's
            // corner origin before taking the centroid and the occupied cell.
            let ([px, py, z], _) = self.surface_position_at(ui);
            let position = [px + 128, py + 128, z];
            let Some(source) =
                self.cell_index(position[0].div_euclid(256), position[1].div_euclid(256))
            else {
                return false;
            };
            for (s, v) in sum.iter_mut().zip(position) {
                *s += i64::from(v);
            }
            self.formation.push(Member {
                order,
                rank: order,
                ui,
                position,
                source,
                distance: 0,
            });
        }
        let centroid = sum.map(|v| (v / self.formation.len() as i64) as i32);
        // Occupancy and cancellation require sorted, unique IDs. Restore
        // the relative input order only for admitted formation members.
        // Iterating backwards makes the first occurrence of duplicates win.
        if selection != self.order_ids.as_slice() {
            for (rank, id) in selection.iter().enumerate().rev() {
                if let Ok(index) = self.order_ids.binary_search(id) {
                    self.formation[index].rank = rank;
                }
            }
        }
        // Later selections win center ties. The outward sweep visits equal
        // distances in their original selection order.
        let Some(&anchor) = self
            .formation
            .iter()
            .min_by_key(|m| (distance(m.position, centroid), core::cmp::Reverse(m.rank)))
        else {
            return false;
        };
        let origin = self.cell_xy(anchor.source);
        for m in &mut self.formation {
            m.distance = distance(m.position, anchor.position);
        }
        self.formation
            .sort_unstable_by_key(|m| (m.distance, m.rank));
        self.dests.resize(self.order_ids.len(), (x, y));
        // Reuse the path scratch as a source-cell -> first member index.
        // No path search runs here. Surface connectivity uses its own cache.
        self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
        if self.bfs_stamp == 0 {
            self.bfs_seen.fill(0);
            self.bfs_stamp = 1;
        }
        let mut claimed = [false; SPAN * SPAN];
        claimed[mark((0, 0))] = true;
        for n in 0..self.formation.len() {
            let m = self.formation[n];
            if self.bfs_seen[m.source] == self.bfs_stamp {
                if flight {
                    return false;
                }
                self.dests[m.order] = self.dests[self.bfs_parent[m.source] as usize];
                continue;
            }
            self.bfs_seen[m.source] = self.bfs_stamp;
            self.bfs_parent[m.source] = m.order as i32;
            let u = self.units[m.ui];
            // Source grouping uses the physical cell. Direction instead
            // follows the current stride's reserved end, not the old order.
            let delta = (u.x - origin.0, u.y - origin.1);
            let slot = if n == 0 {
                (0, 0)
            } else {
                self.probe_formation_ray((x, y), delta, m.ui, &claimed)
            };
            if flight && n != 0 && claimed[mark(slot)] {
                return false;
            }
            claimed[mark(slot)] = true;
            self.dests[m.order] = (x + slot.0, y + slot.1);
        }
        true
    }

    fn formation_air_cell(&self, x: i32, y: i32) -> bool {
        self.cell_index(x, y).is_some_and(|cell| {
            self.terrain_passable_at(cell, MOBILITY_FLY)
                && !self.assign_cell_blocked(cell, MOBILITY_FLY, false, &[])
        })
    }

    fn probe_formation_ray(
        &mut self,
        center: Cell,
        delta: Cell,
        ui: usize,
        claimed: &[bool; SPAN * SPAN],
    ) -> Cell {
        let (x, y) = center;
        let id = self.units[ui].id;
        let flight = self.agents[ui].motion.jet != 0;
        let mover = self.ground_mover_at(id, MOBILITY_LAND, Some(ui));
        let Some(base) = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map(|tile| tile.height(false))
        else {
            return (0, 0);
        };
        let mut previous = (0, 0);
        for step in 1..=REACH {
            let candidate = offset(delta, step);
            let (cx, cy) = (x + candidate.0, y + candidate.1);
            if !self.in_bounds(cx, cy) || !self.player_dest_playable(cx, cy) {
                break;
            }
            if flight {
                if !claimed[mark(candidate)] && self.formation_air_cell(cx, cy) {
                    return candidate;
                }
                continue;
            }
            let Some((cell, false)) =
                self.move_surface_at(cx, cy, MOBILITY_LAND, Some((ui, mover)))
            else {
                continue;
            };
            if !self.same_island(CellLevel::ground(x, y), CellLevel::ground(cx, cy), id) {
                continue;
            }
            if claimed[mark(candidate)] {
                previous = candidate;
                continue;
            }
            if self
                .terrain_grid()
                .is_some_and(|g| g.cells()[cell].height(false).abs_diff(base) > 2)
            {
                break;
            }
            if !self.assign_cell_blocked(cell, MOBILITY_LAND, false, &[]) {
                return candidate;
            }
        }
        previous
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, LocomotorKind, Order, SIDE_PLAYER, Unit, UnitSpec,
    };
    use crate::map::terrain::Grid;
    use alloc::{vec, vec::Vec};

    fn squad(layout: &[(u8, i32, i32)]) -> Battle {
        let units = layout
            .iter()
            .enumerate()
            .map(|(i, &(kind, x, y))| Unit {
                id: i as u32 + 1,
                kind,
                side: SIDE_PLAYER,
                x,
                y,
                hp: 100,
            })
            .collect();
        let mut b = Battle::new(96, 96, units, vec![false; 96 * 96]);
        b.set_campaign(true);
        let mut grid = Grid::default();
        grid.resize(96, 96);
        assert!(b.bind_terrain(grid));
        for (i, &(kind, _, _)) in layout.iter().enumerate() {
            let id = i as u32 + 1;
            if kind == KIND_BASE {
                continue;
            }
            let foot = kind == KIND_INFANTRY;
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: 100,
                    targets: 0,
                    range_256: 0,
                    damage: 0,
                    rof: 0,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_locomotor(
                id,
                if foot {
                    LocomotorKind::Foot
                } else {
                    LocomotorKind::Drive
                }
            ));
            assert!(b.configure_motion(id, if foot { 100 } else { 65 }));
        }
        b
    }

    fn goal(b: &Battle, id: u32) -> Cell {
        match b.agents[b.index_of(id).unwrap()].order {
            Order::Move { x, y } => (x, y),
            other => panic!("expected a move, got {other:?}"),
        }
    }

    #[test]
    fn walkers_share_a_goal_until_all_three_spots_are_reserved() {
        let mut b = squad(&[
            (KIND_INFANTRY, 7, 8),
            (KIND_INFANTRY, 8, 7),
            (KIND_INFANTRY, 8, 8),
            (KIND_INFANTRY, 9, 8),
            (KIND_TANK, 9, 9),
        ]);
        b.seed_infantry_spots(&[(1, 2), (2, 2), (3, 2), (4, 2)]);
        for id in [1, 2] {
            assert!(b.passable_for(8, 8, id));
            assert_eq!(b.order_move(&[id], 8, 8, false), 1);
            assert_eq!(goal(&b, id), (8, 8));
            b.resolve_movement();
            let u = b.units[b.index_of(id).unwrap()];
            assert_eq!((u.x, u.y), (8, 8));
        }
        let mut spots = [1, 2, 3].map(|id| b.unit_sub_cell(id).unwrap());
        spots.sort_unstable();
        assert_eq!(spots, [2, 3, 4]);
        for id in [4, 5] {
            assert!(!b.passable_for(8, 8, id));
            assert_eq!(b.order_move(&[id], 8, 8, false), 1);
            assert_ne!(goal(&b, id), (8, 8));
        }
    }

    #[test]
    fn an_enemy_is_not_a_free_walking_spot() {
        let mut b = squad(&[(KIND_INFANTRY, 7, 8), (KIND_INFANTRY, 8, 8)]);
        b.units[1].side = 1;
        assert!(!b.passable_for(8, 8, 1));
        assert_eq!(b.order_move(&[1], 8, 8, false), 1);
        assert_ne!(goal(&b, 1), (8, 8));
    }

    #[test]
    fn wedge_keeps_its_center_and_shares_outer_goals() {
        let mut layout = Vec::new();
        for row in 0..=10 {
            for x in 59 - row..=59 {
                let kind = if row < 2 { KIND_TANK } else { KIND_INFANTRY };
                layout.push((kind, x, 62 + row));
            }
        }
        let mut b = squad(&layout);
        let ids: Vec<u32> = (1..=66).collect();
        b.seed_infantry_spots(&ids[3..].iter().map(|&id| (id, 1)).collect::<Vec<_>>());
        assert_eq!(b.order_move(&ids, 64, 82, false), 66);
        let mut goals = Vec::new();
        for (&id, &(_, x, y)) in ids.iter().zip(&layout) {
            let expected = match (x, y) {
                (59, 62) => (66, 76),
                (59, 63) => (67, 77),
                (49, 72) => (58, 84),
                (50, 72) => (59, 85),
                _ => (x + 8, y + 13),
            };
            assert_eq!(goal(&b, id), expected, "source ({x},{y})");
            goals.push(expected);
        }
        goals.sort_unstable();
        goals.dedup();
        assert_eq!(goals.len(), 62);
    }

    #[test]
    fn replacement_uses_physical_grouping_without_breaking_a_stride() {
        let mut b = squad(&[
            (KIND_INFANTRY, 5, 5),
            (KIND_INFANTRY, 5, 5),
            (KIND_INFANTRY, 11, 5),
        ]);
        assert_eq!(b.order_move(&[1], 5, 6, false), 1);
        b.resolve_movement();
        assert_eq!((b.units[0].x, b.units[0].y), (5, 6));
        let position = b.surface_position_at(0);
        let remaining = b.agents[0].move_cooldown;
        let spot = b.unit_sub_cell(1);
        assert!(remaining > 0);
        assert_eq!((position.0[1] + 128) / 256, 5);
        assert_eq!(b.order_move(&[1, 2, 3], 15, 20, false), 3);
        assert_eq!(goal(&b, 1), (15, 20));
        assert_eq!(goal(&b, 2), goal(&b, 1));
        assert_eq!(goal(&b, 3), (16, 20));
        assert_eq!(b.surface_position_at(0), position);
        assert_eq!(b.agents[0].move_cooldown, remaining);
        assert_eq!(b.unit_sub_cell(1), spot);
    }

    #[test]
    fn blocked_last_probe_keeps_the_last_claimed_navigation_cell() {
        let mut b = squad(&[(KIND_TANK, 69, 63), (KIND_BASE, 60, 71)]);
        assert!(b.reserve_structure(2, 4, 4));
        b.ensure_occupancy();
        let mut claimed = [false; SPAN * SPAN];
        for point in [(0, -1), (1, -2), (1, -3), (2, -4)] {
            claimed[mark(point)] = true;
        }
        assert_eq!(offset((5, -10), 6), (3, -5));
        assert_eq!(
            b.probe_formation_ray((57, 79), (5, -10), 0, &claimed),
            (2, -4)
        );
        assert!(b.remove_structure(2));
        b.ensure_occupancy();
        assert_eq!(
            b.probe_formation_ray((57, 79), (5, -10), 0, &claimed),
            (3, -5)
        );
    }

    #[test]
    fn a_pair_uses_the_later_center_tie_and_single_moves_stay_exact() {
        let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 8, 2)]);
        assert_eq!(b.order_move(&[1, 2], 16, 16, false), 2);
        assert_eq!(goal(&b, 2), (16, 16));
        assert_eq!(goal(&b, 1), (15, 16));
        assert_eq!(b.order_move(&[1], 16, 16, false), 1);
        assert_eq!(goal(&b, 1), (16, 16));
        assert_eq!(b.order_attack_move(&[1, 2], 20, 20, false), 2);
        assert_eq!(goal(&b, 1), (20, 20));
    }

    #[test]
    fn formation_ties_preserve_first_occurrence_after_filtering_and_sorting() {
        let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 8, 2)]);
        assert_eq!(b.order_move(&[2, u32::MAX, 1, 2], 16, 16, false), 2);
        assert_eq!(goal(&b, 1), (16, 16));
        assert_eq!(goal(&b, 2), (17, 16));
        assert_eq!(b.order_ids, [1, 2]);
    }

    #[test]
    fn formation_even_center_choices_follow_selection_and_odd_center_is_stable() {
        let mut b = squad(&[
            (KIND_TANK, 2, 2),
            (KIND_TANK, 3, 2),
            (KIND_TANK, 4, 2),
            (KIND_TANK, 5, 2),
        ]);
        for (ids, center) in [
            (&[1, 2, 3, 4][..], 3),
            (&[4, 3, 2, 1][..], 2),
            (&[1, 2, 3][..], 2),
            (&[3, 2, 1][..], 2),
        ] {
            assert_eq!(b.order_move(ids, 16, 16, false), ids.len() as u32);
            assert_eq!(goal(&b, center), (16, 16));
        }
    }

    #[test]
    fn queued_moves_preserve_relative_order_and_deduplicate_each_command() {
        let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 8, 2)]);
        for _ in 0..2 {
            assert_eq!(b.order_move(&[2, u32::MAX, 1, 2], 16, 16, true), 2);
        }
        assert_eq!(b.unit_order_depth(1), 2);
        assert_eq!(b.unit_order_depth(2), 2);
        b.tick_order_queues();
        assert_eq!(goal(&b, 1), (16, 16));
        assert_eq!(goal(&b, 2), (17, 16));
        assert_eq!(b.order_ids, [1, 2]);
        assert_eq!(b.unit_order_depth(1), 1);
        assert_eq!(b.unit_order_depth(2), 1);
    }

    #[test]
    fn ray_length_never_truncates_a_large_selection() {
        let layout: Vec<_> = (0..182)
            .map(|i| (KIND_TANK, 1 + i % 14, 1 + i / 14))
            .collect();
        let mut b = squad(&layout);
        let ids: Vec<u32> = (1..=182).collect();
        assert_eq!(b.order_move(&ids, 64, 64, false), 182);
        let storage = b.formation.as_ptr();
        assert_eq!(b.order_move(&ids, 72, 65, false), 182);
        assert_eq!(storage, b.formation.as_ptr());
        for id in ids {
            let (x, y) = goal(&b, id);
            assert!(x.abs_diff(72) <= REACH as u32 && y.abs_diff(65) <= REACH as u32);
        }
    }
}
