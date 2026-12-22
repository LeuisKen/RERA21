//! The absorber releases the most recently boarded passenger on each
//! unload visit. It keeps both the seat and the mission if the exit is blocked.
use super::{Battle, BuildingUse, KIND_INFANTRY, MOBILITY_LAND, Order};
use crate::battle::{
    CombatVisualKind,
    infantry_scatter::{scatter_delta, scatter_octant},
};

#[derive(Clone, Copy)]
pub(super) struct Unload {
    pub(super) building: u32,
    side: u8,
    pub(super) next: u32,
}

impl Battle {
    pub fn set_unload_ticks(&mut self, ticks: u32) {
        self.unload_ticks = ticks;
    }

    pub(in crate::battle) fn note_absorber_transfer(
        &mut self,
        carrier: u32,
        boarding: Option<(i32, i32)>,
    ) {
        let Some(i) = self.index_of(carrier) else { return };
        if !self.agents[i].quarters.as_ref().is_some_and(|q| q.infantry_absorb) {
            return;
        }
        let entering = boarding.is_some();
        // Replacing one active layer starts its clock. Additional people in
        // the same state do not restart the animation or the idle lights.
        if self.cargo_count(carrier) == usize::from(entering)
            && let Some(q) = self.agents[i].quarters.as_mut()
        {
            q.facility_start = Some(self.tick);
        }
        let (x, y) = boarding.unwrap_or_else(|| self.entry_goal(i));
        self.emit_visual(i, CombatVisualKind::ReactorTransfer { entering, x, y });
    }

    pub(super) fn begin_absorber_exit(&mut self, ti: usize) -> bool {
        let unit = self.units[ti];
        if !self.facility_structure_ok(ti, BuildingUse::BioReactor) || self.cargo_count(unit.id) == 0 {
            return false;
        }
        if !self.entries.unloading.iter().any(|j| j.building == unit.id) {
            self.entries.unloading.push(Unload {
                building: unit.id,
                side: unit.side,
                next: self.tick,
            });
        }
        true
    }

    pub(super) fn tick_absorber_exits(&mut self) {
        let mut i = 0;
        while i < self.entries.unloading.len() {
            let job = self.entries.unloading[i];
            if self.tick < job.next {
                i += 1;
                continue;
            }
            let Some(ti) = self.index_of(job.building).filter(|&ti| {
                self.units[ti].side == job.side
                    && self.facility_structure_ok(ti, BuildingUse::BioReactor)
            }) else {
                self.entries.unloading.remove(i);
                continue;
            };
            let Some(rider) = self.cargo_head(job.building) else {
                self.entries.unloading.remove(i);
                continue;
            };
            if rider.kind == KIND_INFANTRY {
                self.try_absorber_exit(ti, rider.id);
            }
            let interval = self.next_mission_interval(self.unload_ticks);
            if self.cargo_count(job.building) == 0 {
                self.entries.unloading.remove(i);
            } else {
                self.entries.unloading[i].next = self.tick.saturating_add(interval);
                i += 1;
            }
        }
    }

    fn absorber_step_open(&mut self, side: u8, x: i32, y: i32) -> bool {
        let Some(cell) = self.cell_index(x, y) else { return false };
        if !self.cell_playable(x, y) || !self.terrain_passable(x, y, MOBILITY_LAND) {
            return false;
        }
        let mark = self.layer_mark(cell, MOBILITY_LAND);
        if mark != 0
            && (!self.mark_is_living_infantry(mark)
                || !self.orders_allied(self.units[mark as usize - 1].side, side))
        {
            return false;
        }
        self.infantry_sub_free_at(x, y)
    }

    fn try_absorber_exit(&mut self, ti: usize, passenger: u32) {
        self.ensure_occupancy();
        let host = self.units[ti];
        let yaw = self.body_yaw32(host.id).unwrap_or(0);
        let start = (scatter_octant(yaw) + 4) % 8;
        // Start opposite the body's facing, measured from its location cell.
        // The second scan relaxes only the outbound stride. It resumes one
        // direction beyond the first candidate of the strict scan.
        let mut strict = true;
        let mut offset = 0;
        while offset < 8 {
            let (dx, dy) = scatter_delta(start, offset);
            let (x, y) = (host.x + dx, host.y + dy);
            let beyond = (x + dx, y + dy);
            if (strict && !self.absorber_step_open(host.side, beyond.0, beyond.1))
                || !self.absorber_step_open(host.side, x, y)
            {
                if strict && offset == 7 {
                    strict = false;
                    offset = 1;
                } else {
                    offset += 1;
                }
                continue;
            }
            if self.terrain_grid().and_then(|g| g.get(x, y)).is_some_and(|cell| cell.has_bridge()) {
                offset += 1;
                continue;
            }
            let Some(sub) = self.choose_infantry_slot(passenger, (x, y), false, 0, false) else {
                return;
            };
            if !self.exit_passenger_at(host.id, x, y, Some(sub)) {
                return;
            }
            self.place_on_bridge(passenger, false);
            self.face_exiting_infantry(passenger, dx, dy);
            if strict && let Some(ui) = self.index_of(passenger) {
                self.agents[ui].order = Order::Move { x: beyond.0, y: beyond.1 };
            }
            self.note_absorber_transfer(host.id, None);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_BASE, Quarters, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp};
    use alloc::vec;

    #[test]
    fn blocked_unload_keeps_its_seat_and_retries_the_single_cell_exit() {
        let unit = |id, side, kind, x, y| Unit { id, side, kind, x, y, hp: default_hp(kind) };
        let mut battle = Battle::new(7, 7, vec![
            unit(1, SIDE_PLAYER, KIND_BASE, 3, 3),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 2, 3),
            unit(3, SIDE_ENEMY, KIND_BASE, 6, 6),
        ], vec![false; 49]);
        assert!(battle.configure_quarters(1, Quarters { infantry_absorb: true, ..Default::default() }));
        assert!(battle.configure_lift(1, 5, 1, 1));
        assert!(battle.enter(&[2], 1, BuildingUse::BioReactor));
        assert!(battle.exit_building(1));
        battle.blocked.fill(true);
        battle.tick_entries();
        assert!(battle.is_carried(2));
        assert_eq!(battle.combat_visuals().len(), 1);
        battle.blocked[3 * 7 + 2] = false;
        battle.tick = battle.entries.unloading[0].next;
        battle.tick_entries();
        let i = battle.index_of(2).unwrap();
        assert_eq!((battle.units[i].x, battle.units[i].y), (2, 3));
        assert!(matches!(battle.agents[i].order, Order::Idle));
        assert_eq!(battle.combat_visuals().len(), 2);
        assert!(battle.entries.unloading.is_empty());
    }
}
