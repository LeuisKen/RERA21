//! Moving traffic and temporary shared entry for ground vehicles.
//! A path may point through moving traffic. A stride may never overlap it.
use super::{Battle, KIND_TANK, Order, maneuvers::Maneuver};

#[derive(Debug, Clone, Copy)]
pub(super) enum Probe {
    Entry(usize),
    Firing(usize),
    Move(usize),
    Passing,
}

#[derive(Debug, Clone, Copy)]
struct Blocked {
    destination: (i32, i32),
    retry: u32,
    detour: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct EntryDrive {
    cell: usize,
    leader: u32,
    waiting: Option<Blocked>,
}

impl EntryDrive {
    pub(super) fn mix(&self, mix: &mut impl FnMut(u32)) {
        mix(self.cell as u32);
        mix(self.leader);
        mix(u32::from(self.waiting.is_some()));
        if let Some(blocked) = self.waiting {
            mix(blocked.destination.0 as u32);
            mix(blocked.destination.1 as u32);
            mix(blocked.retry);
            mix(blocked.detour);
        }
    }
}

impl Battle {
    /// Both intervals are expressed in simulation steps.
    pub fn set_path_delays(&mut self, retry: u32, detour: u32) {
        self.path_delay = retry;
        self.blockage_path_delay = detour;
    }

    pub(super) fn record_column_pair(&mut self, cell: usize, leader: u32, member: u32) {
        let entry = EntryDrive {
            cell,
            leader,
            waiting: None,
        };
        self.column_drives.entry(leader).or_insert(entry);
        self.column_drives.insert(member, entry);
    }

    pub(super) fn same_column(&self, cell: usize, prior: usize, member: usize) -> bool {
        let Some(first) = self.column_drives.get(&self.units[prior].id) else {
            return false;
        };
        first.cell == cell
            && self
                .column_drives
                .get(&self.units[member].id)
                .is_some_and(|entry| entry.cell == cell && entry.leader == first.leader)
    }

    pub(super) fn reset_column_wait(&mut self, id: u32) {
        if let Some(entry) = self.column_drives.get_mut(&id) {
            entry.waiting = None;
        }
    }

    pub(super) fn column_waiting(&mut self, id: u32, destination: (i32, i32)) -> bool {
        let Some(entry) = self.column_drives.get_mut(&id) else {
            return false;
        };
        if let Some(blocked) = entry.waiting {
            if blocked.destination == destination {
                return self.tick < blocked.retry;
            }
            entry.waiting = None;
        }
        false
    }

    pub(super) fn column_may_follow(&self, id: u32) -> bool {
        self.column_drives.get(&id).is_some_and(|entry| {
            entry
                .waiting
                .is_none_or(|blocked| self.tick < blocked.detour)
        })
    }

    pub(super) fn column_traffic(&self, ui: usize, oi: usize) -> bool {
        if ui == oi
            || oi >= self.units.len()
            || self.units[oi].kind != KIND_TANK
            || self.units[oi].hp <= 0
            || !self.same_owner(ui, oi)
        {
            return false;
        }
        let peer = &self.agents[oi];
        peer.move_cooldown > 0
            || peer.ground_handoff
            || peer.motion.pace > 0
            || matches!(peer.order, Order::Move { .. })
    }

    pub(super) fn drive_probe(&self, ui: usize) -> Option<Probe> {
        if !self.is_ground_drive(ui) {
            return None;
        }
        let a = &self.agents[ui];
        if self.column_may_follow(self.units[ui].id) {
            Some(Probe::Entry(ui))
        } else if a.firing_goal.is_some() {
            Some(Probe::Firing(ui))
        } else if a.maneuver == Maneuver::None
            && a.way.traffic_until.is_none_or(|end| self.tick < end.get())
            && self.directed_move(ui)
            && !self.column_drives.contains_key(&self.units[ui].id)
        {
            if self.caught_a_leader(ui) {
                Some(Probe::Passing)
            } else {
                Some(Probe::Move(ui))
            }
        } else {
            None
        }
    }

    pub(super) fn probing_pass(&self) -> bool {
        matches!(self.column_probe, Some(Probe::Passing))
    }

    /// At the end of a stride a slower vehicle may still be driving
    /// *into* the next square. Replan around that live reservation.
    /// A parked hull with a pending order still belongs to the queue.
    fn caught_a_leader(&self, ui: usize) -> bool {
        let a = &self.agents[ui];
        if self.tick == 0 || a.motion.track.handoff_tick != self.tick {
            return false;
        }
        let Order::Move { x, y } = a.order else {
            return false;
        };
        let u = self.units[ui];
        let Some(mark) = self
            .cell_index(u.x + (x - u.x).signum(), u.y + (y - u.y).signum())
            .and_then(|cell| self.occ[cell].checked_sub(1))
        else {
            return false;
        };
        let oi = mark as usize;
        if !self.move_traffic(ui, oi) || self.unit_on_bridge(u.id) {
            return false;
        }
        let peer = &self.agents[oi];
        let m = &peer.motion;
        let pending = u16::from(oi > ui && !peer.ground_handoff);
        let elapsed = m
            .stride
            .saturating_sub(peer.move_cooldown)
            .saturating_sub(pending);
        m.track_clock
            && (peer.move_cooldown != 0 || (pending != 0 && m.track.handoff_tick == self.tick))
            && !m.track.at_origin(elapsed)
    }

    /// A vehicle can already have a destination before its first turn or
    /// stride. Follow only forward traffic headed the same way. The strict
    /// forward test keeps two vehicles from waiting on each other.
    pub(super) fn move_traffic(&self, ui: usize, oi: usize) -> bool {
        if !self.column_traffic(ui, oi) || !self.is_ground_drive(oi) || !self.unit_mobile(oi) {
            return false;
        }
        let (Order::Move { x, y }, Order::Move { x: tx, y: ty }) =
            (self.agents[ui].order, self.agents[oi].order)
        else {
            return false;
        };
        let u = self.units[ui];
        let other = self.units[oi];
        let dx = (x - u.x).signum();
        let dy = (y - u.y).signum();
        (dx, dy) == ((tx - other.x).signum(), (ty - other.y).signum())
            && dx * (other.x - u.x) + dy * (other.y - u.y) > 0
    }

    pub(super) fn wait_for_leader(&mut self, ui: usize) {
        let a = &mut self.agents[ui];
        if a.way.traffic_until.is_none() {
            a.way.traffic_until = core::num::NonZeroU32::new(
                self.tick.saturating_add(self.blockage_path_delay.max(1)),
            );
        }
        // A stopped hull cannot bank credit for a later stride.
        a.motion.carry = 0;
        a.motion.pace = 0;
    }

    /// Reservations advance one cell ahead of the hull. Until a leader
    /// has paid for its first track sample, it still obstructs its origin.
    pub(super) fn following_blocked(&self, ui: usize, cell: usize, (dx, dy): (i32, i32)) -> bool {
        if self.last_path_on_bridge() && self.high_deck_at(cell) {
            return false;
        }
        if let Some(mark) = self.occ[cell].checked_sub(1) {
            return self.move_traffic(ui, mark as usize);
        }
        let u = self.units[ui];
        let (x, y) = (u.x + dx, u.y + dy);
        if self.claimed_bend_exit(ui, (x, y)) {
            return true;
        }
        let Some(mark) = self
            .cell_index(x + dx, y + dy)
            .and_then(|ahead| self.occ[ahead].checked_sub(1))
        else {
            return false;
        };
        let oi = mark as usize;
        let a = &self.agents[oi];
        let m = &a.motion;
        if (i32::from(m.from_x), i32::from(m.from_y)) != (x, y)
            || m.from_bridge
            || !self.is_ground_drive(oi)
            || !self.column_traffic(ui, oi)
        {
            return false;
        }
        if self.is_ship_drive(oi) {
            return m.sail.at_origin();
        }
        // Fixed track clocks are decremented together. A vehicle still
        // awaiting its visit has only paid up through the previous tick.
        let pending = u16::from(oi > ui && !a.ground_handoff);
        let elapsed = m
            .stride
            .saturating_sub(a.move_cooldown)
            .saturating_sub(pending);
        a.move_cooldown != 0 && m.track_clock && m.track.at_origin(elapsed)
    }

    /// A vehicle already driving to the same firing position will clear its
    /// reservation. It is traversable for route planning only, never for entry.
    pub(super) fn firing_traffic(&self, ui: usize, oi: usize) -> bool {
        self.agents[ui].firing_goal.is_some()
            && self.agents.get(oi).is_some_and(|peer| {
                peer.move_cooldown != 0 && peer.firing_goal == self.agents[ui].firing_goal
            })
            && self.column_traffic(ui, oi)
    }

    pub(super) fn wait_for_column_traffic(
        &mut self,
        ui: usize,
        cell: usize,
        destination: (i32, i32),
    ) -> bool {
        let Some(mark) = self.occ[cell].checked_sub(1) else {
            return false;
        };
        if !self.column_traffic(ui, mark as usize) {
            return false;
        }
        let Some(entry) = self.column_drives.get_mut(&self.units[ui].id) else {
            return false;
        };
        let blocked = entry.waiting.get_or_insert(Blocked {
            destination,
            retry: self.tick,
            detour: self.tick.saturating_add(self.blockage_path_delay),
        });
        blocked.retry = self.tick.saturating_add(self.path_delay);
        true
    }
}

#[cfg(test)]
mod tests;
