//! Ground vehicle fire and repair keep a navigation cell separately from the weapon target.

use crate::battle::{Battle, KIND_BASE, airfield::steering, chebyshev, range_square};
use crate::map::terrain::CellLevel;

type Cell = (i32, i32);

// Try the ray toward the vehicle first, then fan out in 1/256 turns.
const SPREAD: [u8; 13] = [0, 1, 2, 3, 4, 5, 6, 8, 16, 24, 32, 48, 64];
const NEIGHBORS: [Cell; 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

fn cell_at(x: i32, y: i32) -> Cell {
    ((x + 128).div_euclid(256), (y + 128).div_euclid(256))
}

/// Scan each column's two ends, then the two sides without repeating corners.
fn perimeter((x, y): Cell, r: i32) -> impl Iterator<Item = Cell> {
    (-r..=r)
        .flat_map(move |dx| [(x + dx, y - r), (x + dx, y + r)])
        .chain((1 - r..r).flat_map(move |dy| [(x - r, y + dy), (x + r, y + dy)]))
}

impl Battle {
    pub(super) fn hunt_approach(
        &mut self,
        ai: usize,
        ti: usize,
        previous: Option<(u16, u16)>,
        reset: u32,
    ) -> Option<(u16, u16)> {
        let (a, t) = (self.units[ai], self.units[ti]);
        let d = chebyshev(a.x, a.y, t.x, t.y);
        if self.in_attack_range(ai, ti, d) || self.below_weapon_minimum(ai, ti, d) {
            return None;
        }
        self.firing_approach(ai, ti, previous, reset)
    }

    /// Called at a free movement boundary, after each mission's target,
    /// minimum range, and live contact checks. A reserved cell alone does
    /// not end the approach. A paid stride follows the normal drive clock.
    pub(in crate::battle) fn ordered_firing_destination(
        &mut self,
        ai: usize,
        ti: usize,
    ) -> Option<Cell> {
        let t = self.units[ti];
        if self.agents[ai].mobility == crate::battle::MOBILITY_FLY
            && t.kind == KIND_BASE
            && let Some((slot, _)) = self.select_engage_weapon(ai, ti)
            && let Some(station) = self.drain_station(ai, ti, slot)
        {
            return Some(station);
        }
        // A walking cell-range weapon needs an open launch spot. Routing
        // to the occupied victim would bias the last stride to a corner.
        let walking = self.is_walking_infantry(ai)
            && self.tracked_weapon(ai, ti).is_some_and(|(slot, _)| {
                self.agents[ai].ballistics[usize::from(slot)].cell_rangefinding
            });
        if (!self.is_ground_drive(ai) && !walking)
            || self.agents[ai].worker
            || self.agents[ai].spec.is_none()
            || self.air_target(ti)
            || self.agents[ti].mobility == crate::battle::MOBILITY_FLY
            || (!walking && self.is_water_target(ti))
        {
            self.agents[ai].firing_goal = None;
            return self.firing_step(ai, ti).or(Some((t.x, t.y)));
        }
        let prior = self.agents[ai]
            .firing_goal
            .filter(|&(x, y)| (i32::from(x), i32::from(y)) != (self.units[ai].x, self.units[ai].y));
        let next = self.firing_approach(ai, ti, prior, self.approach_reset);
        self.agents[ai].firing_goal = next;
        next.map(|(x, y)| (i32::from(x), i32::from(y)))
    }

    fn firing_approach(
        &mut self,
        ai: usize,
        ti: usize,
        previous: Option<(u16, u16)>,
        reset: u32,
    ) -> Option<(u16, u16)> {
        let t = self.units[ti];
        let (slot, weapon) = self.tracked_weapon(ai, ti)?;
        let range = weapon.range_256;
        if range <= 0 || range == i32::MAX {
            return self.firing_step(ai, ti).map(|(x, y)| (x as u16, y as u16));
        }
        let gun = self.agents[ai].ballistics[usize::from(slot)];
        let mut centre = self.fire_target_position(ai, ti);
        let radius = if range >= 512 { range - 128 } else { range };
        let allowance = if t.kind == KIND_BASE {
            let (w, h) = self.structure_size(t.id).unwrap_or((1, 1));
            centre[0] += (w - 1) * 128;
            centre[1] += (h - 1) * 128;
            (w + h) * 64
        } else {
            0
        };
        if let Some((x, y)) = previous {
            let point = (i32::from(x), i32::from(y));
            if let Some((origin, _)) = self.hunt_surface(ai, point) {
                let threshold = u64::from(reset) * radius as u64;
                let reach = self.vehicle_reach_from(ai, ti, origin);
                if self.hunt_cell_open(ai, point)
                    && !reach.below_minimum(gun.minimum_256)
                    && Self::hunt_separation(origin, centre) <= threshold
                {
                    return previous;
                }
            }
        }
        let origin = self.surface_position_at(ai).0;
        let (x, y) = self.seek_hunt_cell(
            ai,
            Some(ti),
            (origin, centre),
            radius.saturating_add(allowance),
            range,
            gun,
        )?;
        Some((x.try_into().ok()?, y.try_into().ok()?))
    }

    fn hunt_separation(origin: [i32; 3], target: [i32; 3]) -> u64 {
        let square = origin.into_iter().zip(target).fold(0u64, |sum, (a, b)| {
            sum.saturating_add(u64::from(a.abs_diff(b)).pow(2))
        });
        range_square(square).isqrt()
    }

    fn hunt_surface(&self, ai: usize, (x, y): Cell) -> Option<([i32; 3], bool)> {
        let (cell, deck) =
            self.move_surface(x, y, self.agents[ai].mobility, Some(self.units[ai].id))?;
        let z = self
            .terrain_grid()
            .map_or(0, |grid| grid.cells()[cell].surface_z(deck, 0, 0));
        Some(([x * 256, y * 256, z], deck))
    }

    /// Occupied firing cells can still provide the centre for a nearby search.
    /// Use the pathfinder's connectivity cache here. The moving vehicle runs
    /// the regular edge search and rechecks occupancy when committing a step.
    fn hunt_cell_open(&mut self, ai: usize, (x, y): Cell) -> bool {
        let a = self.units[ai];
        let Some((cell, deck)) = self.move_surface(x, y, self.agents[ai].mobility, Some(a.id))
        else {
            return false;
        };
        let mark = self.deck_mark(cell, deck && self.high_deck_at(cell));
        if !self.cell_playable(x, y) || (mark != 0 && mark != ai as u32 + 1) {
            return false;
        }
        self.terrain_grid().is_none()
            || self.same_island(
                CellLevel {
                    x: a.x,
                    y: a.y,
                    bridge: self.unit_on_bridge(a.id),
                },
                CellLevel { x, y, bridge: deck },
                a.id,
            )
    }

    pub(in crate::battle) fn seek_ground_firing_cell(
        &mut self,
        ai: usize,
        target: [i32; 3],
        range: i32,
        gun: crate::battle::Ballistics,
    ) -> Option<Cell> {
        let a = self.units[ai];
        if let Some((x, y)) = self.agents[ai].firing_goal {
            let p = (i32::from(x), i32::from(y));
            if p != (a.x, a.y)
                && self.hunt_cell_open(ai, p)
                && self.hunt_firing_cell(ai, None, target, p, range, gun)
            {
                return Some(p);
            }
        }
        let origin = self.surface_position_at(ai).0;
        let radius = if range >= 512 { range - 128 } else { range };
        let next = self.seek_hunt_cell(ai, None, (origin, target), radius, range, gun);
        self.agents[ai].firing_goal =
            next.and_then(|(x, y)| Some((x.try_into().ok()?, y.try_into().ok()?)));
        next
    }

    fn seek_hunt_cell(
        &mut self,
        ai: usize,
        ti: Option<usize>,
        ray: ([i32; 3], [i32; 3]),
        radius: i32,
        range: i32,
        gun: crate::battle::Ballistics,
    ) -> Option<Cell> {
        let ([ax, ay, _], [cx, cy, _]) = ray;
        let direction = steering::bearing(ax - cx, ay - cy).wrapping_add(128) & !255;
        let mut fallback = cell_at(cx, cy);
        // Subtract 0.7 cells before truncating. A positive sub-cell approach
        // distance starts at one cell. Shrink in full-cell increments.
        let mut radius = if radius > 179 {
            (radius - 180).max(256)
        } else {
            0
        };
        let extent = self.width.saturating_add(self.height).saturating_mul(256);
        if radius > extent {
            radius -= ((radius - extent) / 256) * 256;
        }
        while radius > 204 {
            for spread in SPREAD {
                let angle = u16::from(spread) << 8;
                for heading in [direction.wrapping_add(angle), direction.wrapping_sub(angle)] {
                    let (dx, dy) = steering::displacement(heading, radius);
                    let candidate = cell_at(cx + dx, cy + dy);
                    if self.hunt_firing_cell(ai, ti, ray.1, candidate, range, gun) {
                        fallback = candidate;
                        if self.hunt_cell_open(ai, candidate) {
                            return Some(candidate);
                        }
                        for (nx, ny) in NEIGHBORS {
                            let point = (candidate.0 + nx, candidate.1 + ny);
                            if self.hunt_cell_open(ai, point)
                                && self.hunt_firing_cell(ai, ti, ray.1, point, range, gun)
                            {
                                return Some(point);
                            }
                        }
                    }
                    if spread == 0 {
                        break;
                    }
                }
            }
            radius -= 256;
        }
        self.hunt_nearby(ai, fallback)
    }

    fn hunt_firing_cell(
        &self,
        ai: usize,
        ti: Option<usize>,
        target: [i32; 3],
        point: Cell,
        range: i32,
        gun: crate::battle::Ballistics,
    ) -> bool {
        let Some((origin, deck)) = self.hunt_surface(ai, point) else {
            return false;
        };
        let Some(ti) = ti else {
            return Self::cell_reach_from(origin, target).allows(
                range,
                gun.minimum_256,
                gun.style == 1,
            ) && (!(gun.subject_to_cliffs || gun.subject_to_walls)
                || self.clear_to_cell(point.0, point.1, deck, cell_at(target[0], target[1]), gun));
        };
        self.vehicle_reach_from(ai, ti, origin)
            .allows(range, gun.minimum_256, gun.style == 1)
            && (!(gun.subject_to_cliffs || gun.subject_to_walls)
                || self.clear_from(point.0, point.1, deck, ti, gun))
    }

    /// Whether `ui` could fire at `ti` from another cell with the weapon that
    /// it uses for this target.
    pub(in crate::battle) fn fires_from_cell(&self, ui: usize, ti: usize, point: Cell) -> bool {
        self.tracked_weapon(ui, ti).is_some_and(|(slot, weapon)| {
            let gun = self.agents[ui].ballistics[usize::from(slot)];
            let target = self.fire_target_position(ui, ti);
            self.hunt_firing_cell(ui, Some(ti), target, point, weapon.range_256, gun)
        })
    }

    fn hunt_nearby(&mut self, ai: usize, centre: Cell) -> Option<Cell> {
        if self.hunt_cell_open(ai, centre) {
            return Some(centre);
        }
        // The local search records up to 24 placements across 32 rings.
        // Choosing by frame here leaves the shared scenario sequence intact.
        let mut candidates = [(0, 0); 24];
        for r in 1..32.min(self.width + self.height) {
            let mut n = 0;
            for point in perimeter(centre, r) {
                if self.hunt_cell_open(ai, point) {
                    candidates[n] = point;
                    n += 1;
                    if n == candidates.len() {
                        break;
                    }
                }
            }
            if n > 0 {
                return Some(candidates[self.tick.saturating_sub(1) as usize % n]);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        Ballistics, KIND_TANK, LocomotorKind, Order, SIDE_ENEMY, SIDE_PLAYER, TARGETS_ALL, Unit,
        UnitSpec, houses::CampaignHouse,
    };
    use alloc::{vec, vec::Vec};

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            kind,
            x,
            y,
            hp: 400,
        }
    }

    fn spec(range: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 400,
            targets: TARGETS_ALL,
            range_256: range,
            damage: 30,
            rof: 60,
            speed: 6,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn bind_drive(b: &mut Battle, id: u32, spec: UnitSpec) {
        assert!(b.configure(id, spec));
        assert!(b.configure_motion(id, 65));
        assert!(b.configure_locomotor(id, LocomotorKind::Drive));
        assert!(b.configure_drive_accel(id, false, 30));
    }

    #[test]
    fn swimming_infantry_approach_an_open_launch_cell_for_a_contact_weapon() {
        use crate::battle::{KIND_INFANTRY, MOBILITY_AMPHIBIOUS, MOBILITY_WATER};
        let mut b = Battle::new(
            16,
            16,
            vec![
                unit(1, SIDE_PLAYER, KIND_INFANTRY, 10, 4),
                unit(2, SIDE_ENEMY, KIND_TANK, 6, 6),
            ],
            vec![false; 256],
        );
        b.set_surfaces(vec![true; 256], vec![false; 256]);
        assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
        assert!(b.set_mobility(2, MOBILITY_WATER));
        assert!(b.configure(1, spec(384)));
        assert!(b.configure(2, spec(0)));
        assert!(b.configure_locomotor(1, LocomotorKind::Foot));
        assert!(b.configure_motion(1, 100));
        b.seed_infantry_spots(&[(1, 2)]);
        b.ensure_occupancy();
        assert_eq!(b.ordered_firing_destination(0, 1), Some((6, 6)));
        let gun = Ballistics {
            cell_rangefinding: true,
            ..Default::default()
        };
        assert!(b.configure_ballistics(1, gun, Ballistics::default()));
        assert_eq!(b.ordered_firing_destination(0, 1), Some((7, 6)));
    }

    fn scene(guard: u32, hunter: u32) -> Battle {
        let mut b = Battle::new(
            96,
            96,
            vec![
                unit(guard, SIDE_PLAYER, KIND_TANK, 51, 68),
                unit(hunter, SIDE_ENEMY, KIND_TANK, 55, 62),
                unit(3, SIDE_PLAYER, KIND_BASE, 54, 76),
                unit(4, SIDE_ENEMY, KIND_BASE, 65, 20),
            ],
            vec![false; 96 * 96],
        );
        b.set_campaign(true);
        b.set_passive_search(27, None);
        bind_drive(&mut b, guard, spec(5 * 256));
        let mut anti_structure = spec(256);
        anti_structure.verses[0] = 0;
        bind_drive(&mut b, hunter, anti_structure);
        let shell = Ballistics {
            style: 1,
            ..Default::default()
        };
        assert!(b.configure_ballistics(hunter, shell, Ballistics::default()));
        let building = UnitSpec {
            armor: 7,
            speed: 0,
            damage: 0,
            ..spec(0)
        };
        assert!(b.configure(3, building));
        assert!(b.reserve_structure(3, 4, 4));
        b.ensure_occupancy();
        b
    }

    fn field_pair(source: Cell, target: Cell, repair: bool) -> Battle {
        let side = if repair { SIDE_PLAYER } else { SIDE_ENEMY };
        let mut receiver = unit(2, side, KIND_TANK, target.0, target.1);
        receiver.hp = 200;
        let mut b = Battle::new(
            24,
            24,
            vec![
                unit(1, SIDE_PLAYER, KIND_TANK, source.0, source.1),
                receiver,
                unit(3, SIDE_ENEMY, KIND_TANK, 22, 21),
            ],
            vec![false; 24 * 24],
        );
        b.set_campaign(true);
        let mut weapon = spec(460);
        if repair {
            weapon.damage = -50;
        }
        bind_drive(&mut b, 1, weapon);
        let unarmed = UnitSpec {
            damage: 0,
            ..spec(0)
        };
        assert!(b.configure(2, unarmed));
        assert!(b.configure(3, unarmed));
        b.ensure_occupancy();
        if repair {
            assert_eq!(b.order_repair_target(&[1], 2), &[1]);
        } else {
            b.attack(&[1], 2);
        }
        b
    }

    #[test]
    fn vehicle_fire_and_repair_choose_the_near_side_and_commit_the_first_bend() {
        for repair in [true, false] {
            for (source, goal, first, raw) in [
                ((15, 9), (11, 10), (14, 10), 160),
                ((5, 11), (9, 10), (6, 10), 32),
                ((9, 5), (10, 9), (10, 6), 96),
                ((11, 15), (10, 11), (10, 14), 224),
            ] {
                let mut b = field_pair(source, (10, 10), repair);
                assert!(b.configure_body_turn(1, 225));
                assert!(b.seed_body_yaw(1, raw));
                let destination = b.ordered_firing_destination(0, 1);
                assert_eq!(destination, Some(goal));
                assert_eq!(b.ground_step(source, goal, 1), Some(first));
                b.admit_drive_bend(0, first);
                assert!(b.agents[0].motion.track.bending());
                // The first legal shooting cell is not the target's cell.
                assert_eq!(
                    b.agents[0].firing_goal,
                    Some((goal.0 as u16, goal.1 as u16))
                );
                assert_eq!(b.units[1].hp, 200);
            }
        }
    }

    #[test]
    fn occupied_firing_positions_and_redirects_drop_a_held_approach() {
        let mut b = field_pair((15, 9), (10, 10), true);
        let (x, y) = b.ordered_firing_destination(0, 1).unwrap();
        assert_eq!((x, y), (11, 10));
        let c = b.cell_index(x, y).unwrap();
        b.blocked[c] = true;
        let other = b.ordered_firing_destination(0, 1).unwrap();
        assert_ne!(other, (x, y));
        assert_ne!(other, (10, 10));
        assert!(b.hunt_cell_open(0, other));
        b.move_to(&[1], 18, 13);
        assert_eq!(b.agents[0].firing_goal, None);
    }

    #[test]
    fn guard_and_in_range_repair_do_not_start_a_vehicle_approach() {
        let mut guard = field_pair((15, 9), (10, 10), false);
        guard.agents[0].order = Order::Guard { target: 2 };
        guard.tick();
        assert_eq!(guard.agents[0].firing_goal, None);
        assert_eq!((guard.units[0].x, guard.units[0].y), (15, 9));
        let mut repair = field_pair((11, 9), (10, 10), true);
        repair.tick();
        assert_eq!(repair.units[1].hp, 250);
        assert_eq!(repair.agents[0].firing_goal, None);
        assert_eq!((repair.units[0].x, repair.units[0].y), (11, 9));
    }

    #[test]
    fn building_perimeter_uses_the_last_eligible_probe_and_frame() {
        let mut b = scene(1, 2);
        let shell = b.agents[1].ballistics[0];
        let centre = [56 * 256 - 128, 78 * 256 - 128, 0];
        // Pre-visit positions measured from the edge of cell zero.
        for (tick, x, y, goal) in [
            (1, 14208, 16000, (53, 75)),
            (17, 14045, 16163, (53, 77)),
            (32, 13952, 16475, (58, 76)),
            (46, 14064, 16624, (53, 75)),
            (62, 14208, 16941, (53, 77)),
            (76, 14131, 17101, (55, 75)),
            (91, 13954, 17387, (53, 75)),
            (105, 13952, 17710, (57, 75)),
            (120, 14046, 17886, (54, 75)),
            (134, 14206, 18155, (53, 77)),
            (148, 14182, 18330, (57, 80)),
        ] {
            b.tick = tick;
            let before = b.scenario_rng.clone();
            let ray = ([x - 128, y - 128, 0], centre);
            assert_eq!(
                b.seek_hunt_cell(1, Some(2), ray, 768, 256, shell),
                Some(goal),
                "tick {tick}"
            );
            assert_eq!(b.scenario_rng, before);
        }
    }

    #[test]
    fn hunt_and_guard_share_placement_order_through_the_next_visit() {
        for (guard, hunter) in [(1, 2), (2, 1)] {
            let mut b = scene(guard, hunter);
            b.seed_scenario(3);
            let mut houses: Vec<_> = (0..13)
                .map(|i| CampaignHouse::new(&mut b, i != 0, |t| t))
                .collect();
            let placement = [(guard, 192), (hunter, 128), (3, 0), (4, 0)];
            b.initialize_reports(&placement);
            b.configure_ground_hunt(14, 1, &placement);
            b.scenario_hunt(&[hunter]);
            b.scenario_ground_guard(guard, 26);
            let (gi, hi) = (b.index_of(guard).unwrap(), b.index_of(hunter).unwrap());
            assert_eq!(b.agents[hi].order, Order::Idle);
            for frame in 0..17 {
                b.tick();
                assert_eq!(b.agents[gi].scan.visit, 28);
                assert_eq!(b.agents[hi].order, Order::Attack { target: 3 });
                let (due, cell) = if frame < 16 {
                    (17, (53, 75))
                } else {
                    (32, (53, 77))
                };
                assert_eq!(b.agents[hi].scan.visit, due);
                assert_eq!(b.agents[hi].firing_goal, Some(cell));
                for house in &mut houses {
                    house.advance(&mut b, frame, 0, 100, [&[]; 3]);
                }
            }
        }
    }

    #[test]
    fn reset_distance_uses_centre_and_rejects_a_newly_blocked_goal() {
        let mut b = scene(1, 2);
        let prior = Some((54, 75));
        b.tick = 1;
        assert_eq!(b.hunt_approach(1, 2, prior, 3), prior);
        assert_eq!(b.hunt_approach(1, 2, prior, 1), Some((53, 75)));
        let idx = b.cell_index(54, 75).unwrap();
        b.blocked[idx] = true;
        assert_eq!(b.hunt_approach(1, 2, prior, 3), Some((53, 75)));
    }
}
