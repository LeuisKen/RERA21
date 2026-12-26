//! Where a trainee leaves its producer. The search covers every side of the
//! foundation, so the usual door is only the first of several exits. A link
//! holds the producer until the recruit has completed a step outside.

use alloc::vec::Vec;

use super::infantry_scatter::scatter_delta;
use super::maneuvers::Maneuver;
use super::turret::{YAW_CIRCLE, yaw32_from_delta};
use super::{
    Battle, HomeBase, KIND_BASE, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_LAND, MoveSource,
    Order,
};
use crate::map::terrain::SpeedClass;

/// The exits a producer tries before the general search, as cells relative to
/// its north corner. A recruit using one of them starts at the authored point
/// behind that exit, given in leptons from the centre of the doorway cell.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BarracksDoor {
    pub exits: [Option<(i32, i32)>; 3],
    pub stand: (i16, i16),
}

/// The terrain a trainee can step onto. It has no id or cell of its own yet.
#[derive(Clone, Copy, Debug)]
pub struct Trainee {
    pub mobility: u8,
    pub speed: Option<SpeedClass>,
}

/// A doorway cell inside the foundation and the vacant cell it opens onto.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BarracksExit {
    pub doorway: (i32, i32),
    pub outside: (i32, i32),
    /// Infantry spot within the doorway cell. Zero is its centre.
    pub spot: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExitRefusal {
    /// The previous recruit is still on its way out, or the producer is not
    /// in service: it is missing or still under construction.
    Busy,
    /// No neighbouring cell admits the trainee.
    Sealed,
}

/// Holds the producer from the birth of a recruit to its first step outside.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Recruit {
    producer: u32,
    id: u32,
    /// It guards the area where it comes to rest.
    sentry: bool,
}

/// Neighbours of a `w×h` foundation in visiting order: the front edge, the two
/// sides from front to back, then the rear edge. The cells directly facing the
/// foundation come before the corners of the same edge.
pub(super) fn exit_ring(w: i32, h: i32) -> impl Iterator<Item = (i32, i32)> {
    let edge = move |y| (0..w).chain([-1, w]).map(move |x| (x, y));
    let sides = (0..h).rev().flat_map(move |y| [(-1, y), (w, y)]);
    edge(h).chain(sides).chain(edge(-1))
}

/// The infantry spot nearest to a point given in leptons from the cell centre.
fn nearest_spot((x, y): (i16, i16)) -> u8 {
    let distance = |spot: u8| {
        let (sx, sy) = super::motion::spot_offset(spot);
        (i32::from(x) - sx).pow(2) + (i32::from(y) - sy).pow(2)
    };
    [0, 2, 3, 4]
        .into_iter()
        .min_by_key(|&spot| distance(spot))
        .unwrap_or(0)
}

impl Battle {
    pub(super) fn stamp_recruits(&self, stamp: &mut super::SyncStamp) {
        stamp.word(self.recruits.len() as u32);
        for recruit in &self.recruits {
            stamp.word(recruit.producer);
            stamp.word(recruit.id);
            stamp.word(u32::from(recruit.sentry));
        }
    }

    /// Choose the first vacant exit in the fixed visiting order, without a
    /// random draw. Parked units, structures, walls, impassable ground and
    /// cells outside the playable area all close an exit in the same way.
    /// `size` is the foundation of the producer.
    pub fn barracks_exit(
        &mut self,
        producer: u32,
        (w, h): (i32, i32),
        door: BarracksDoor,
        trainee: Trainee,
    ) -> Result<BarracksExit, ExitRefusal> {
        let pi = self.index_of(producer).ok_or(ExitRefusal::Busy)?;
        if self.building_up(pi)
            || self
                .recruits
                .iter()
                .any(|&r| r.producer == producer && self.holds_producer(r))
        {
            return Err(ExitRefusal::Busy);
        }
        self.ensure_occupancy();
        let base = self.units[pi];
        let mode = match trainee.mobility {
            // A flier leaves on the ground layer. Its speed class decides
            // whether open water next to the producer is an exit as well.
            MOBILITY_FLY if trainee.speed == Some(SpeedClass::Hover) => MOBILITY_AMPHIBIOUS,
            MOBILITY_FLY => MOBILITY_LAND,
            mode => mode,
        };
        let mover = self.recruit_facts(mode, trainee.speed, base.side);
        let vacant = |&(dx, dy): &(i32, i32)| {
            let (x, y) = (base.x + dx, base.y + dy);
            self.cell_playable(x, y)
                && self
                    .cell_index(x, y)
                    .is_some_and(|c| self.ground_cell_ok_at(c, false, &mover))
        };
        let authored = door.exits.into_iter().flatten().find(vacant);
        let (dx, dy) = authored
            .or_else(|| exit_ring(w, h).find(vacant))
            .ok_or(ExitRefusal::Sealed)?;
        Ok(BarracksExit {
            doorway: (base.x + dx.clamp(0, w - 1), base.y + dy.clamp(0, h - 1)),
            outside: (base.x + dx, base.y + dy),
            // Every other exit starts from the centre of its doorway cell.
            spot: if authored.is_some() {
                nearest_spot(door.stand)
            } else {
                0
            },
        })
    }

    /// Face the way out from the middle of the foundation, in eighth turns.
    /// The pose lasts until the first stride or lift-off sets a heading.
    pub fn face_recruit(&mut self, id: u32, producer: u32, way: BarracksExit) {
        let Some((w, h)) = self.structure_size(producer) else {
            return;
        };
        let (Some(ui), Some(pi)) = (self.index_of(id), self.index_of(producer)) else {
            return;
        };
        let base = self.units[pi];
        let dx = 2 * (way.outside.0 - base.x) + 1 - w;
        let dy = 2 * (way.outside.1 - base.y) + 1 - h;
        // Infantry art rounds to 32 headings, then shows one row for four of
        // them. A way out between two rows needs the same rounding here.
        let yaw = yaw32_from_delta(dx, dy);
        let heading = usize::from((YAW_CIRCLE - yaw + YAW_CIRCLE / 64) / (YAW_CIRCLE / 32));
        let (dx, dy) = scatter_delta((heading + 2) / 4 % 8, 0);
        self.set_landed_heading(ui, yaw32_from_delta(dx, dy));
    }

    /// Send a new recruit out and hold its producer until it is clear. Without
    /// a destination, the recruit scatters to the nearest vacant ring.
    pub fn send_recruit(&mut self, id: u32, producer: u32, destination: Option<(i32, i32)>) {
        self.dispatch_recruit(id, producer, destination, false);
    }

    /// Send out the recruit of a computer player. It guards an area of the
    /// base, so that it does not wait in front of the next one. The copy from
    /// a cloning facility draws a post as well, but only steps outside.
    pub fn post_recruit(&mut self, id: u32, producer: u32, base: Option<HomeBase>, copy: bool) {
        let Some(ui) = self.index_of(id) else { return };
        let post = base.and_then(|base| self.draw_post(ui, base));
        let Some((x, y)) = post.filter(|_| !copy) else {
            self.dispatch_recruit(id, producer, None, true);
            return;
        };
        self.recruits.push(Recruit {
            producer,
            id,
            sentry: true,
        });
        let side = self.units[ui].side;
        self.issue_side_move(side, &[id], x, y, MoveSource::Automatic);
        self.guard_destination(ui);
    }

    /// A walk to a post is part of the guard mission. It has no order of its
    /// own, so a team can call the unit away at any time.
    fn guard_destination(&mut self, ui: usize) {
        let unit = self.units[ui];
        let post = match self.agents[ui].order {
            Order::Move { x, y } => {
                self.agents[ui].maneuver = Maneuver::GuardMove;
                (x, y)
            }
            Order::Idle => (unit.x, unit.y),
            _ => return,
        };
        self.scenario_area_guard_at(unit.id, post);
    }

    fn dispatch_recruit(
        &mut self,
        id: u32,
        producer: u32,
        destination: Option<(i32, i32)>,
        sentry: bool,
    ) {
        self.recruits.push(Recruit {
            producer,
            id,
            sentry,
        });
        let (Some(ui), Some(pi)) = (self.index_of(id), self.index_of(producer)) else {
            return;
        };
        if let Some((x, y)) = destination.or_else(|| self.recruit_scatter(ui, pi, self.tick)) {
            self.send_factory_product(ui, x, y);
        }
        if sentry {
            self.guard_destination(ui);
        }
    }

    /// Unoccupied ground in the nearest ring around the recruit, away from the
    /// foundation. The frame selects among equal cells for every house, so a
    /// departure does not advance the scenario random stream.
    fn recruit_scatter(&self, ui: usize, pi: usize, frame: u32) -> Option<(i32, i32)> {
        self.nearby_ground_destination(ui, frame, |x, y| {
            !self.cell_on_shelter(pi, x, y)
                && self
                    .cell_index(x, y)
                    .is_some_and(|c| self.layer_mark(c, MOBILITY_LAND) == 0)
        })
    }

    /// Release producers whose recruit is clear. One that is still inside with
    /// nowhere to go looks for a new way out on every step.
    pub(super) fn tick_recruits(&mut self) {
        let mut slot = 0;
        while slot < self.recruits.len() {
            let link = self.recruits[slot];
            if !self.holds_producer(link) {
                self.recruits.remove(slot);
                continue;
            }
            slot += 1;
            let (Some(ui), Some(pi)) = (self.index_of(link.id), self.index_of(link.producer))
            else {
                continue;
            };
            let agent = &self.agents[ui];
            if agent.move_cooldown == 0 && agent.order == Order::Idle {
                self.ensure_occupancy();
                let frame = self.tick.saturating_sub(1);
                if let Some((x, y)) = self.recruit_scatter(ui, pi, frame) {
                    self.send_factory_product(ui, x, y);
                    if link.sentry {
                        self.guard_destination(ui);
                    }
                }
            }
        }
    }

    /// Whether the unit still belongs to its producer. Stop, Scatter and
    /// Deploy have no effect on it. It accepts a new destination or target.
    pub fn leaving_producer(&self, id: u32) -> bool {
        self.recruits
            .iter()
            .any(|&link| link.id == id && self.holds_producer(link))
    }

    /// Whether the body of a recruit is still over its producer.
    pub fn recruit_inside(&self, id: u32) -> bool {
        self.recruits.iter().any(|&link| {
            let (Some(ui), Some(pi)) = (self.index_of(id), self.index_of(link.producer)) else {
                return false;
            };
            let ([x, y, _], _) = self.surface_position_at(ui);
            link.id == id
                && self.holds_producer(link)
                && self.cell_on_shelter(pi, (x + 128).div_euclid(256), (y + 128).div_euclid(256))
        })
    }

    /// Whether a recruit is still inside, or on its first step out. A flier
    /// clears its producer by leaving the ground.
    fn holds_producer(&self, link: Recruit) -> bool {
        let (Some(ui), Some(pi)) = (self.index_of(link.id), self.index_of(link.producer)) else {
            return false;
        };
        let (unit, base) = (self.units[ui], self.units[pi]);
        let agent = &self.agents[ui];
        unit.hp > 0
            && base.hp > 0
            && base.kind == KIND_BASE
            && unit.side == base.side
            && agent.mobility != MOBILITY_FLY
            && agent.motion.air_height == 0
            && (agent.move_cooldown != 0 || self.on_shelter_footprint(ui, pi))
    }
}

pub(super) type Recruits = Vec<Recruit>;

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::battle::{
        KIND_INFANTRY, KIND_TANK, LocomotorKind, SIDE_ENEMY, SIDE_PLAYER, Unit, UnitSpec,
        WeaponSpec,
    };

    const FOOT: Trainee = Trainee {
        mobility: MOBILITY_LAND,
        speed: None,
    };
    /// The tagged exit of a 3x2 producer.
    const FRONT: BarracksDoor = BarracksDoor {
        exits: [Some((1, 2)), None, None],
        stand: (-64, 64),
    };

    const RIFLE: UnitSpec = UnitSpec {
        max_hp: 100,
        speed: 4,
        targets: 1,
        damage: 1,
        range_256: 256,
        rof: 10,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: 100,
            kind,
        }
    }

    /// A 3x2 producer at (5, 5), other units, and an open 14x14 field.
    fn yard(mut others: Vec<Unit>, blocked: &[(i32, i32)]) -> Battle {
        let mut units = vec![
            u(1, SIDE_PLAYER, KIND_BASE, 5, 5),
            u(2, SIDE_ENEMY, KIND_BASE, 13, 13),
        ];
        units.append(&mut others);
        let mut ground = vec![false; 14 * 14];
        for &(x, y) in blocked {
            ground[(y * 14 + x) as usize] = true;
        }
        let mut b = Battle::new(14, 14, units, ground);
        b.set_campaign(true);
        assert!(b.reserve_structure(1, 3, 2));
        b
    }

    fn train(b: &mut Battle, id: u32, way: BarracksExit) {
        let (x, y) = way.doorway;
        let side = b.units[b.index_of(1).unwrap()].side;
        assert!(b.spawn_barracks_infantry(u(id, side, KIND_INFANTRY, x, y), 0, 1, way.spot));
        assert!(b.configure(id, RIFLE));
        assert!(b.configure_locomotor(id, LocomotorKind::Foot));
        assert!(b.configure_motion(id, 100));
    }

    fn cell(b: &Battle, id: u32) -> (i32, i32) {
        let unit = b.units[b.index_of(id).unwrap()];
        (unit.x, unit.y)
    }

    #[test]
    fn exits_run_from_the_front_edge_round_both_sides_to_the_rear() {
        assert_eq!(
            exit_ring(3, 2).collect::<Vec<_>>(),
            [
                (0, 2),
                (1, 2),
                (2, 2),
                (-1, 2),
                (3, 2),
                (-1, 1),
                (3, 1),
                (-1, 0),
                (3, 0),
                (0, -1),
                (1, -1),
                (2, -1),
                (-1, -1),
                (3, -1),
            ]
        );
        assert_eq!(
            exit_ring(2, 2).collect::<Vec<_>>(),
            [
                (0, 2),
                (1, 2),
                (-1, 2),
                (2, 2),
                (-1, 1),
                (2, 1),
                (-1, 0),
                (2, 0),
                (0, -1),
                (1, -1),
                (-1, -1),
                (2, -1),
            ]
        );
        assert_eq!(
            exit_ring(2, 3).collect::<Vec<_>>(),
            [
                (0, 3),
                (1, 3),
                (-1, 3),
                (2, 3),
                (-1, 2),
                (2, 2),
                (-1, 1),
                (2, 1),
                (-1, 0),
                (2, 0),
                (0, -1),
                (1, -1),
                (-1, -1),
                (2, -1),
            ]
        );
    }

    #[test]
    fn a_closed_front_moves_the_exit_and_its_doorway_to_the_side() {
        let front: Vec<_> = (4..=8).map(|x| (x, 7)).collect();
        let row = |side, kind| -> Vec<Unit> {
            (0..5)
                .map(|i| u(10 + i as u32, side, kind, 4 + i, 7))
                .collect()
        };
        let open = BarracksExit {
            doorway: (6, 6),
            outside: (6, 7),
            spot: 3,
        };
        let west = BarracksExit {
            doorway: (5, 6),
            outside: (4, 6),
            spot: 0,
        };
        assert_eq!(
            yard(vec![], &[]).barracks_exit(1, (3, 2), FRONT, FOOT),
            Ok(open)
        );
        // A cliff, parked vehicles of either side, hostile infantry, buildings.
        assert_eq!(
            yard(vec![], &front).barracks_exit(1, (3, 2), FRONT, FOOT),
            Ok(west)
        );
        for others in [
            row(SIDE_PLAYER, KIND_TANK),
            row(SIDE_ENEMY, KIND_TANK),
            row(SIDE_ENEMY, KIND_INFANTRY),
            row(SIDE_PLAYER, KIND_BASE),
        ] {
            assert_eq!(
                yard(others, &[]).barracks_exit(1, (3, 2), FRONT, FOOT),
                Ok(west)
            );
        }
        // Open water closes the exit for a walker only.
        let mut b = yard(vec![], &[]);
        let mut water = vec![false; 14 * 14];
        for &(x, y) in &front {
            water[(y * 14 + x) as usize] = true;
        }
        b.set_surfaces(water, vec![false; 14 * 14]);
        assert_eq!(b.barracks_exit(1, (3, 2), FRONT, FOOT), Ok(west));
        let diver = Trainee {
            mobility: MOBILITY_AMPHIBIOUS,
            speed: Some(SpeedClass::Amphibious),
        };
        assert_eq!(b.barracks_exit(1, (3, 2), FRONT, diver), Ok(open));
        // The edge of the playable area.
        let mut b = yard(vec![], &[]);
        assert!(b.set_playable((0..14 * 14).map(|i| i / 14 < 7).collect()));
        assert_eq!(b.barracks_exit(1, (3, 2), FRONT, FOOT), Ok(west));
    }

    #[test]
    fn allied_infantry_shares_an_exit_until_its_spots_are_taken() {
        let mut soldiers: Vec<_> = (0..2)
            .map(|i| u(10 + i, SIDE_PLAYER, KIND_INFANTRY, 6, 7))
            .collect();
        let shared = yard(soldiers.clone(), &[])
            .barracks_exit(1, (3, 2), FRONT, FOOT)
            .unwrap();
        assert_eq!(shared.outside, (6, 7));
        soldiers.push(u(12, SIDE_PLAYER, KIND_INFANTRY, 6, 7));
        let next = yard(soldiers, &[])
            .barracks_exit(1, (3, 2), FRONT, FOOT)
            .unwrap();
        assert_eq!(
            next,
            BarracksExit {
                doorway: (5, 6),
                outside: (5, 7),
                spot: 0
            }
        );
    }

    #[test]
    fn the_last_open_neighbour_is_found_and_a_full_ring_refuses() {
        let ring: Vec<_> = exit_ring(3, 2).map(|(dx, dy)| (5 + dx, 5 + dy)).collect();
        for &(x, y) in &ring {
            let closed: Vec<_> = ring.iter().copied().filter(|&c| c != (x, y)).collect();
            let way = yard(vec![], &closed)
                .barracks_exit(1, (3, 2), FRONT, FOOT)
                .unwrap();
            assert_eq!(way.outside, (x, y));
            assert_eq!(way.doorway, (x.clamp(5, 7), y.clamp(5, 6)));
            assert_eq!(way.spot, if (x, y) == (6, 7) { 3 } else { 0 });
        }
        assert_eq!(
            yard(vec![], &ring).barracks_exit(1, (3, 2), FRONT, FOOT),
            Err(ExitRefusal::Sealed)
        );
    }

    #[test]
    fn the_producer_is_busy_until_its_recruit_steps_outside() {
        let front: Vec<_> = (4..=8).map(|x| (x, 7)).collect();
        let [mut b, mut twin] = [0; 2].map(|_| {
            let mut b = yard(vec![], &front);
            let way = b.barracks_exit(1, (3, 2), FRONT, FOOT).unwrap();
            train(&mut b, 20, way);
            b.send_recruit(20, 1, None);
            b
        });
        let mut held = 0;
        while b.barracks_exit(1, (3, 2), FRONT, FOOT) == Err(ExitRefusal::Busy) {
            b.tick();
            twin.tick();
            assert_eq!(b.sync_stamp(), twin.sync_stamp());
            held += 1;
            assert!(held < 100);
        }
        let (x, y) = cell(&b, 20);
        assert!(x == 4 && (5..=6).contains(&y), "west side, got {x},{y}");
        assert!(held > 4 && b.agents[b.index_of(20).unwrap()].move_cooldown == 0);
        assert!(b.barracks_exit(1, (3, 2), FRONT, FOOT).is_ok());
    }

    #[test]
    fn a_recruit_is_born_facing_its_way_out() {
        // Producer size, exit cell and the drawn direction in degrees.
        for (size, outside, degrees) in [
            ((3, 2), (6, 7), 180),
            ((3, 2), (4, 6), 90),
            ((3, 2), (8, 5), 270),
            ((3, 2), (8, 4), 315),
            ((2, 2), (7, 7), 225),
            ((2, 2), (7, 6), 225),
            ((2, 3), (7, 6), 270),
        ] {
            let mut b = yard(vec![], &[]);
            assert!(b.reserve_structure(1, size.0, size.1));
            let way = BarracksExit {
                doorway: (6, 6),
                outside,
                spot: 0,
            };
            train(&mut b, 20, way);
            assert!(b.configure_body_turn(20, 0));
            b.face_recruit(20, 1, way);
            assert_eq!(b.infantry_body_yaw32(20), Some(degrees * 32), "{outside:?}");
        }
    }

    #[test]
    fn a_recruit_caught_inside_leaves_once_its_side_opens() {
        let west: Vec<_> = exit_ring(3, 2)
            .map(|(dx, dy)| (5 + dx, 5 + dy))
            .filter(|&c| c != (4, 6))
            .collect();
        let mut b = yard(vec![], &west);
        let way = b.barracks_exit(1, (3, 2), FRONT, FOOT).unwrap();
        train(&mut b, 20, way);
        // The only exit closes between the birth and the first step.
        assert!(b.reinforce_exact(u(30, SIDE_PLAYER, KIND_TANK, 4, 6), 0));
        b.send_recruit(20, 1, None);
        for _ in 0..40 {
            b.tick();
        }
        assert_eq!(cell(&b, 20), (5, 6));
        assert_eq!(
            b.barracks_exit(1, (3, 2), FRONT, FOOT),
            Err(ExitRefusal::Busy)
        );
        b.move_to(&[30], 1, 6);
        for _ in 0..120 {
            b.tick();
        }
        assert_ne!(cell(&b, 20), (5, 6));
        assert!(b.recruits.is_empty());
    }
    #[test]
    fn a_recruit_ignores_stop_scatter_and_deploy_until_it_is_outside() {
        let mut b = yard(vec![], &[]);
        let way = b.barracks_exit(1, (3, 2), FRONT, FOOT).unwrap();
        train(&mut b, 20, way);
        let i = b.index_of(20).unwrap();
        assert!(b.configure(
            20,
            UnitSpec {
                secondary: Some(WeaponSpec {
                    targets: 1,
                    range_256: 512,
                    damage: 2,
                    rof: 10,
                    verses: [1000; 11],
                }),
                ..RIFLE
            }
        ));
        assert!(b.configure_stance(20, true));
        b.send_recruit(20, 1, Some(way.outside));
        b.order_move(&[20], 10, 11, true);
        b.tick();
        assert!(b.leaving_producer(20) && b.recruit_inside(20));
        let order = b.agents[i].order;
        assert_ne!(order, Order::Idle);
        b.stop(&[20]);
        b.scatter(&[20]);
        assert!(!b.can_toggle_stance(20) && !b.toggle_stance(20));
        assert_eq!(b.agents[i].order, order);
        // A new destination is accepted at once.
        b.move_to(&[20], 9, 9);
        assert_eq!(b.agents[i].order, Order::Move { x: 9, y: 9 });
        let mut inside = 0;
        while b.leaving_producer(20) {
            inside += u32::from(b.recruit_inside(20));
            b.tick();
        }
        assert!(inside > 1 && !b.recruit_inside(20));
        assert_eq!(cell(&b, 20), way.outside);
        assert!(b.can_toggle_stance(20));
        b.stop(&[20]);
        assert_eq!(b.agents[i].order, Order::Idle);
    }

    /// The barracks of a computer house with one recruit behind its door.
    fn camp() -> Battle {
        let units = vec![
            u(1, SIDE_ENEMY, KIND_BASE, 20, 20),
            u(2, SIDE_PLAYER, KIND_BASE, 38, 2),
        ];
        let mut b = Battle::new(40, 40, units, vec![false; 40 * 40]);
        assert!(b.set_skirmish_seats([(SIDE_PLAYER, 1, false), (SIDE_ENEMY, 2, true)]));
        b.set_base_ai(true);
        assert!(b.reserve_structure(1, 3, 2));
        let way = b.barracks_exit(1, (3, 2), FRONT, FOOT).unwrap();
        train(&mut b, 20, way);
        b
    }

    #[test]
    fn a_computer_recruit_walks_to_its_post_and_guards_the_area_there() {
        let base = HomeBase {
            centre: (12, 24),
            radius: 0x400,
        };
        let mut b = camp();
        let mut probe = b.scenario_rng.clone();
        b.post_recruit(20, 1, Some(base), false);
        let i = b.index_of(20).unwrap();
        let Order::Move { x, y } = b.agents[i].order else {
            panic!("the recruit has a destination in the step of its birth");
        };
        assert!((x - 12).abs() <= 4 && (y - 24).abs() <= 4);
        // One draw for the distance, one for the heading, none for the cell.
        let _ = (probe.range(0..=0x400), probe.next_u32());
        assert_eq!(b.scenario_rng, probe);
        assert!(b.is_area_watch(i));
        for _ in 0..400 {
            b.tick();
        }
        assert_eq!(cell(&b, 20), (x, y));
        assert!(b.is_area_watch(i) && b.order_idle(20));
    }

    #[test]
    fn a_team_can_call_a_recruit_away_before_it_reaches_its_post() {
        let base = HomeBase {
            centre: (12, 24),
            radius: 0x300,
        };
        let mut b = camp();
        b.post_recruit(20, 1, Some(base), false);
        let i = b.index_of(20).unwrap();
        while b.leaving_producer(20) {
            b.tick();
        }
        assert!(!b.order_idle(20) && b.free_for_task(20));
        assert!(b.can_ai_attack_move(SIDE_ENEMY, 20));
        assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[20], 34, 34), 1);
        assert!(!b.is_area_watch(i));
        for _ in 0..900 {
            b.tick();
        }
        assert_eq!(cell(&b, 20), (34, 34), "it does not go back to the base");
    }

    #[test]
    fn an_order_given_behind_the_door_outlasts_the_exit() {
        let base = HomeBase {
            centre: (12, 24),
            radius: 0x300,
        };
        for copy in [false, true] {
            let mut b = camp();
            b.post_recruit(20, 1, Some(base), copy);
            let i = b.index_of(20).unwrap();
            assert!(b.is_area_watch(i), "it guards from the step of its birth");
            b.tick();
            assert!(b.leaving_producer(20));
            b.ai_move_for(SIDE_ENEMY, &[20], 34, 34);
            while b.leaving_producer(20) {
                b.tick();
            }
            for _ in 0..3 {
                b.tick();
            }
            assert_eq!(b.agents[i].order, Order::Move { x: 34, y: 34 });
            assert!(!b.is_area_watch(i) && !b.free_for_task(20), "copy {copy}");
        }
    }

    #[test]
    fn a_copy_draws_a_post_but_only_steps_outside() {
        let base = HomeBase {
            centre: (8, 30),
            radius: 0x300,
        };
        let mut b = camp();
        let untouched = b.scenario_rng.clone();
        b.post_recruit(20, 1, Some(base), true);
        assert_ne!(b.scenario_rng, untouched);
        for _ in 0..200 {
            b.tick();
        }
        let (x, y) = cell(&b, 20);
        assert!(
            (19..=23).contains(&x) && (19..=22).contains(&y),
            "at {x},{y}"
        );
        assert!(!b.leaving_producer(20) && b.is_area_watch(b.index_of(20).unwrap()));
        // Without a base there is nothing to draw.
        let mut b = camp();
        let untouched = b.scenario_rng.clone();
        b.post_recruit(20, 1, None, false);
        assert_eq!(b.scenario_rng, untouched);
    }
}
