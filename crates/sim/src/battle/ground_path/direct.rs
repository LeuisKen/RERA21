//! A proof of the two drive steps used by a vehicle. No reservation,
//! occupant, or result of a traffic decision is held across searches.

use super::{Battle, CELL_COST, MOBILITY_LAND, MoverFacts, NEIGH8, remaining_cost};
use crate::battle::vehicle_column::Probe;

type Point = (i32, i32);

struct Run {
    diagonal: Point,
    slant: u32,
    axis: Point,
    straight: u32,
}

impl Run {
    /// Consider a full-speed diagonal run followed by its axial tail.
    /// For any competing first edge, the closest possible endpoint is
    /// one axial stride towards the larger delta. The same bound applies
    /// at the second fork. A strict comparison leaves all ties to A*.
    fn proven(start: Point, goal: Point) -> Option<Self> {
        let (dx, dy) = (goal.0 - start.0, goal.1 - start.1);
        let (x, y) = (dx.unsigned_abs(), dy.unsigned_abs());
        let slant = x.min(y);
        let straight = x.abs_diff(y);
        if slant < 2 || straight == 0 {
            return None;
        }
        let diagonal = (dx.signum(), dy.signum());
        let axis = if x > y {
            (diagonal.0, 0)
        } else {
            (0, diagonal.1)
        };
        let first = (start.0 + diagonal.0, start.1 + diagonal.1);
        let competing =
            |at: Point| CELL_COST + 1 + remaining_cost((at.0 + axis.0, at.1 + axis.1), goal);
        let bound = competing(start).min(CELL_COST + 1 + competing(first));
        // On the diagonal, spent cost plus Euclidean distance is convex,
        // so its maximum occurs at an endpoint. The axial tail only
        // increases that sum. Include the largest possible compass bias.
        let diagonal_cost = CELL_COST + NEIGH8.len() as u32;
        let peak = (diagonal_cost + remaining_cost(first, goal))
            .max(diagonal_cost * slant + (CELL_COST + 4) * straight);
        (peak < bound).then_some(Self {
            diagonal,
            slant,
            axis,
            straight,
        })
    }
}

impl Battle {
    /// Every open node outside the two-step prefix costs more than at
    /// least one frontier node on this complete route, up to and including
    /// its goal. Thus A* cannot choose a different prefix. Recheck the
    /// entire witness, including the origin for the reverse sealed probe.
    pub(super) fn direct_drive(
        &self,
        start: Point,
        goal: Point,
        mover: &MoverFacts,
    ) -> Option<(Point, Point)> {
        if mover.mode != MOBILITY_LAND
            || mover.infantry
            || mover.facility != 0
            || mover.breach != 0
            || mover.lone
            || mover.deck_goal
            || mover.limit != u32::MAX
            || !matches!(self.column_probe, Some(Probe::Move(_)))
        {
            return None;
        }
        let grid = self.terrain_grid()?;
        let run = Run::proven(start, goal)?;
        if i32::from(grid.width()) != self.width || grid.has_speed_bonus(mover.speed) {
            return None;
        }
        let mut at = start;
        let mut cell = self.cell_index(at.0, at.1)?;
        let mut z = grid.cells()[cell].z;
        let mut verify = |at: Point, i: usize| {
            let tile = &grid.cells()[i];
            if tile.has_bridge()
                || tile.z.abs_diff(z) > 1
                || self.ground_cell_probe(i, at, false, mover) != (true, 1000)
            {
                return None;
            }
            z = tile.z;
            Some(())
        };
        verify(at, cell)?;
        for ((dx, dy), length) in [(run.diagonal, run.slant), (run.axis, run.straight)] {
            // Both endpoints are in bounds and both axes are monotone.
            let stride = dy as isize * self.width as isize + dx as isize;
            for _ in 0..length {
                at = (at.0 + dx, at.1 + dy);
                cell = cell.wrapping_add_signed(stride);
                verify(at, cell)?;
            }
        }
        let (dx, dy) = run.diagonal;
        Some((
            (start.0 + dx, start.1 + dy),
            (start.0 + 2 * dx, start.1 + 2 * dy),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit};
    use crate::map::terrain::{BridgeDeck, Grid, LandKind, LandSpeeds};
    use alloc::vec;

    const SIDE: u16 = 65;
    const START: Point = (32, 32);

    fn field() -> Battle {
        let mut grid = Grid::default();
        grid.resize(SIDE, SIDE);
        let driver = Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: START.0,
            y: START.1,
            kind: KIND_TANK,
            hp: 100,
        };
        let obstacle = Unit {
            id: 2,
            side: SIDE_ENEMY,
            x: 0,
            y: 0,
            ..driver
        };
        let mut b = Battle::new(
            SIDE.into(),
            SIDE.into(),
            vec![driver, obstacle],
            vec![false; grid.cell_count()],
        );
        assert!(b.bind_terrain(grid));
        b.rebuild_occupancy();
        b.column_probe = Some(Probe::Move(0));
        b
    }

    #[test]
    fn proven_steps_match_unrestricted_search_in_all_octants() {
        let mut b = field();
        let mover = b.ground_mover_facts(1, MOBILITY_LAND);
        for (dx, dy) in [(3, 2), (11, 7), (19, 11), (30, 10), (25, 24)] {
            for x in [-1, 1] {
                for y in [-1, 1] {
                    for (a, c) in [(dx, dy), (dy, dx)] {
                        let goal = (START.0 + x * a, START.1 + y * c);
                        let (first, second) = b.direct_drive(START, goal, &mover).unwrap();
                        b.ground_path.begin_facts(b.cell_count(), true);
                        b.ground_path.next_floor = None;
                        let step = b.expand_ground_route(START, goal, &mover, true, None, None);
                        assert_eq!(step, Some(first), "{goal:?}");
                        assert_eq!(b.ground_path.next_floor, Some(second), "{goal:?}");
                        assert_eq!(b.ground_path.following, None);
                        assert!(!b.last_path_on_bridge());
                    }
                }
            }
        }
    }

    #[test]
    fn traffic_rechecks_terrain_and_occupants_before_reusing_a_heading() {
        let mut b = field();
        let mover = b.ground_mover_facts(1, MOBILITY_LAND);
        let goal = (60, 50);
        let open = |b: &Battle| b.direct_drive(START, goal, &mover).is_some();
        assert!(open(&b));
        // An obstruction well beyond the first two steps still invalidates
        // the candidate. Moving it away immediately restores the route.
        (b.units[1].x, b.units[1].y) = (54, 50);
        b.rebuild_occupancy();
        assert!(!open(&b));
        b.units[1].y += 1;
        b.rebuild_occupancy();
        assert!(open(&b));
        b.terrain_grid_mut().unwrap().get_mut(35, 35).unwrap().z = 2;
        assert!(!open(&b));
        b.terrain_grid_mut().unwrap().get_mut(35, 35).unwrap().z = 0;
        assert!(b.set_terrain_bridge(38, 38, BridgeDeck::High, 2, Some(LandKind::Road)));
        assert!(!open(&b));
        assert!(b.destroy_terrain_bridge(38, 38));
        assert!(open(&b));
        let mut speeds = LandSpeeds::default();
        speeds.set(LandKind::Road, mover.speed, 1250);
        b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
        assert!(!open(&b));
        b.terrain_grid_mut()
            .unwrap()
            .set_land_speeds(LandSpeeds::default());
        assert!(open(&b));
        b.column_probe = Some(Probe::Passing);
        assert!(!open(&b));
        b.column_probe = Some(Probe::Clearance(0));
        assert!(!open(&b));
    }

    #[test]
    fn unresolved_cost_ties_leave_the_heap_in_charge() {
        assert!(Run::proven((0, 0), (100, 2)).is_none());
        assert!(Run::proven((0, 0), (100, 1)).is_none());
    }
}
