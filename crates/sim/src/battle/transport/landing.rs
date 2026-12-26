//! A landed or parked transport owns its unload mission. Team scripts only observe the
//! hold, so polling it again cannot accelerate the next passenger's exit.
use super::{Battle, KIND_INFANTRY, MOBILITY_FLY, Order, Unit};
use crate::battle::{
    MOBILITY_LAND,
    infantry_scatter::{scatter_delta, scatter_octant},
    turret::{YAW_CIRCLE, yaw32_from_delta},
};

#[derive(Clone, Copy)]
enum Phase {
    Align,
    Turning,
    Release,
    Finish,
}

#[derive(Clone, Copy)]
pub(super) struct Unload {
    carrier: u32,
    side: u8,
    keep_last: bool,
    phase: Phase,
    next: u32,
}

impl Battle {
    fn landed_for_unload(&self, i: usize) -> bool {
        let a = &self.agents[i];
        // An armed car may answer a contact while its riders step out, as long
        // as it stays parked.
        a.mobility != MOBILITY_FLY && a.motion.air_height == 0
            && (a.order == Order::Idle || a.motion.jet == 0) && self.transport_carrier_idle(i)
    }

    /// The cabin can already be empty while the carrier still owns Unload.
    /// An order that moves the carrier interrupts that mission even before the
    /// next transport visit. An attack order does not, as long as a ground
    /// carrier stays parked.
    pub(in crate::battle) fn landed_unload_active(&self, i: usize) -> bool {
        !self.transport.unloading.is_empty()
            && self.landed_for_unload(i)
            && self.transport.unloading.iter().any(|job| {
                job.carrier == self.units[i].id && job.side == self.units[i].side
            })
    }

    pub(super) fn begin_landed_unload(&mut self, i: usize, keep_last: bool) -> bool {
        if !self.landed_for_unload(i) {
            return false;
        }
        let host = self.units[i];
        if let Some(job) = self.transport.unloading.iter_mut().find(|j| j.carrier == host.id) {
            if job.side != host.side {
                return false;
            }
            job.keep_last &= keep_last;
            return true;
        }
        self.transport.unloading.push(Unload {
            carrier: host.id,
            side: host.side,
            keep_last,
            phase: Phase::Align,
            next: self.tick,
        });
        true
    }

    pub(super) fn tick_landed_unloads(&mut self) {
        let mut slot = 0;
        while slot < self.transport.unloading.len() {
            let mut job = self.transport.unloading[slot];
            // Releasing a passenger can move the carrier in the dense roster.
            let Some(i) = self.index_of(job.carrier).filter(|&i| {
                self.units[i].hp > 0 && self.units[i].side == job.side && self.landed_for_unload(i)
            }) else {
                self.transport.unloading.remove(slot);
                continue;
            };
            if self.tick < job.next {
                slot += 1;
                continue;
            }
            self.ensure_occupancy();
            match job.phase {
                Phase::Align => {
                    if let Some(yaw) = self.unload_heading(self.units[i]) {
                        self.set_rolling_heading(i, yaw);
                        job.phase = Phase::Turning;
                    } else {
                        let wait = self.next_mission_interval(self.unload_ticks);
                        job.next = self.tick.saturating_add(wait);
                    }
                }
                Phase::Turning => {
                    if !self.agents[i].body.is_some_and(|b| b.turning) {
                        job.phase = Phase::Release;
                    }
                }
                Phase::Release => {
                    // The next visit observes the empty hold. Until the finish
                    // visit, recruitment still uses the Unload mission policy.
                    if self.cargo_count(job.carrier) > usize::from(job.keep_last) {
                        self.release_landed_passenger(self.units[i]);
                    } else {
                        job.phase = Phase::Finish;
                    }
                    let wait = self.next_mission_interval(self.unload_ticks);
                    job.next = self.tick.saturating_add(wait);
                }
                Phase::Finish => {
                    // The final mission visit also consumes its interval draw,
                    // even though the idle carrier can now accept a new team.
                    let _ = self.next_mission_interval(self.unload_ticks);
                    self.transport.unloading.remove(slot);
                    continue;
                }
            }
            self.transport.unloading[slot] = job;
            slot += 1;
        }
    }

    /// Choose the highest-scoring open rear door, preserving compass order
    /// for ties. The facing difference is measured in signed compass bytes.
    fn unload_heading(&self, host: Unit) -> Option<u16> {
        let circle = i32::from(YAW_CIRCLE);
        let yaw = i32::from(self.body_yaw32(host.id).unwrap_or(0));
        let rear = (circle + circle / 2 - yaw).rem_euclid(circle);
        let rear = ((rear * 256 + circle / 2 - 1) / circle) as i8;
        let mut best = 0;
        let mut heading = None;
        for dir in 0..8 {
            let (dx, dy) = scatter_delta(dir, 0);
            let (x, y) = (host.x + dx, host.y + dy);
            let Some(cell) = self.cell_index(x, y) else { continue };
            if !self.terrain_passable(x, y, MOBILITY_LAND)
                || !self.walk_cell_open(cell, false, host.id, host.side)
            {
                continue;
            }
            // South is disfavored even with a clear door directly aft.
            let angle = (dir * 32) as i8;
            let score = 128 - i32::from(rear.abs_diff(angle)) - if dir == 4 { 100 } else { 0 };
            if score > best {
                best = score;
                heading = Some(yaw32_from_delta(-dx, -dy));
            }
        }
        heading
    }

    fn unload_step_open(&self, rider: Unit, mode: u8, x: i32, y: i32) -> bool {
        let Some(cell) = self.cell_index(x, y) else { return false };
        self.cell_playable(x, y) && self.terrain_passable(x, y, mode)
            && if rider.kind == KIND_INFANTRY {
                self.walk_cell_open(cell, false, rider.id, rider.side)
            } else {
                self.exit_layer_free(cell, mode)
            }
    }

    fn release_landed_passenger(&mut self, host: Unit) {
        let Some(entry) = self.transport.cargo.iter().rfind(|e| e.carrier_id == host.id && !e.depot)
            else { return };
        let rider = entry.unit;
        let mode = entry.agent.mobility;
        let rear = (scatter_octant(self.body_yaw32(host.id).unwrap_or(0)) + 4) % 8;
        // Prefer an exit with room for the first outward stride. The second
        // sweep starts one octant past the door and admits an adjacent stop.
        for onward in [true, false] {
            for offset in usize::from(!onward)..8 {
                let (dx, dy) = scatter_delta(rear, offset);
                let (x, y) = (host.x + dx, host.y + dy);
                let (tx, ty) = (x + dx, y + dy);
                if (onward && !self.unload_step_open(rider, mode, tx, ty))
                    || !self.unload_step_open(rider, mode, x, y)
                {
                    continue;
                }
                let sub = if rider.kind == KIND_INFANTRY {
                    let Some(slot) = self.choose_infantry_slot(rider.id, (x, y), false, 0, false)
                        else { return };
                    Some(slot)
                } else {
                    None
                };
                if !self.exit_passenger_at(host.id, x, y, sub) {
                    return;
                }
                self.place_on_bridge(rider.id, false);
                if let Some(i) = self.index_of(rider.id) {
                    self.set_landed_heading(i, yaw32_from_delta(dx, dy));
                    if onward {
                        self.agents[i].order = Order::Move { x: tx, y: ty };
                    }
                }
                return;
            }
        }
    }
}
