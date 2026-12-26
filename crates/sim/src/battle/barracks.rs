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
mod tests;
