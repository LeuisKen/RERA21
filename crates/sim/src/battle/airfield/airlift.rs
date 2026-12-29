//! Air transports start at altitude and cross the drop zone in one pass.
//! The mission owns cargo and departure. Air traffic owns the actual flight.
use super::{
    AirliftStage, Battle, CELL, FixedWingProfile, Heading, Leg, MOBILITY_FLY, Order, bearing,
    displacement, separation,
};

/// Preserve the side of approach when the slope table saturates near
/// due south. The last western bearing is the bin just before the axis;
/// rounding both quadrants to the axis would give a full axial step.
fn approach_heading(dx: i32, dy: i32) -> u16 {
    let angle = bearing(dx, dy);
    if dx < 0 && angle == i16::MAX as u16 {
        angle - 1
    } else {
        angle
    }
}

impl Battle {
    /// Pick a point along the entry edge using the simulation stream.
    pub fn airlift_entry_index(&mut self, count: u32) -> u32 {
        self.scenario_rng.range(0..=count.saturating_sub(1))
    }

    /// A transport is attached to the authorizing side, not a landing pad.
    /// It can also result from a one-time grant without a physical airfield.
    pub fn start_airlift(
        &mut self,
        id: u32,
        host: Option<u32>,
        target: (i32, i32),
        profile: FixedWingProfile,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.winner.is_some()
            || self.units[i].hp <= 0
            || self.agents[i].mobility != MOBILITY_FLY
            || !self.in_bounds(target.0, target.1)
            || profile.speed == 0
            || profile.flight_level == 0
        {
            return false;
        }
        if let Some(home) = host {
            if !self.bind_sortie(id, home) {
                return false;
            }
        } else {
            self.agents[i].sortie_home = id;
            self.agents[i].worker = true;
        }
        if !self.configure_fixed_wing(id, profile, None) {
            return false;
        }
        self.airfield.release_deck_claim(id);
        let u = self.units[i];
        let f = &mut self.airfield.aircraft.get_mut(&id).unwrap().state;
        f.leg = Leg::Airlift(AirliftStage::Inbound);
        f.height = u32::from(profile.flight_level);
        f.previous_position = [u.x * CELL, u.y * CELL, f.height as i32];
        f.approach = Some((target.0 * CELL, target.1 * CELL));
        f.course = Heading::default();
        f.mount = f.course;
        self.agents[i].motion.air_height = f.height;
        self.agents[i].order = Order::Idle;
        true
    }

    /// The first aircraft takes the formation entry mission. Following
    /// aircraft commence their queued attack as they enter the column.
    pub fn start_airstrike(
        &mut self,
        id: u32,
        host: u32,
        target: u32,
        profile: FixedWingProfile,
        lead: bool,
    ) -> bool {
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        let unit = self.units[ti];
        if !self.start_airlift(id, Some(host), (unit.x, unit.y), profile)
            || !self.sortie_attack(id, host, target)
        {
            return false;
        }
        let f = &mut self.airfield.aircraft.get_mut(&id).unwrap().state;
        f.strike = true;
        f.approach = None;
        if !lead {
            f.leg = Leg::Outbound;
        }
        true
    }

    pub fn airstrike_run_complete(&self, id: u32) -> bool {
        self.airfield
            .aircraft
            .get(&id)
            .is_some_and(|a| a.state.strike && matches!(a.state.leg, Leg::Egress { remaining: 0 }))
    }

    pub(in crate::battle) fn is_airlift(&self, id: u32) -> bool {
        self.airlift_stage(id).is_some()
    }

    pub fn airlift_stage(&self, id: u32) -> Option<AirliftStage> {
        let f = &self.airfield.aircraft.get(&id)?.state;
        match f.leg {
            Leg::Airlift(stage) => Some(stage),
            _ if f.strike => Some(AirliftStage::Inbound),
            _ => None,
        }
    }

    /// Exiting the map removes the plane inside its own visit. An immediately
    /// adjacent object then slides behind the cursor. A cancelled, destroyed
    /// or grounded plane does not perform that departure visit.
    pub fn displaced_airlift_visit(&self, id: u32) -> Option<u64> {
        let f = &self.airfield.aircraft.get(&id)?.state;
        if f.leg != Leg::Airlift(AirliftStage::Departing) || f.approach.is_some() {
            return None;
        }
        let i = self.index_of(id)?;
        let serial = self.agents[i].activation;
        if serial == 0 || self.units[i].hp <= 0 || self.is_controlled(id) || self.is_crashing(id) {
            return None;
        }
        serial.checked_add(1)
    }

    /// A drop run flies straight. Resume steering only if a new pass is needed.
    pub fn set_airlift_release(&mut self, id: u32, dropping: bool) {
        if let Some(a) = self.airfield.aircraft.get_mut(&id)
            && let Leg::Airlift(stage @ (AirliftStage::Inbound | AirliftStage::Releasing)) =
                &mut a.state.leg
        {
            *stage = if dropping {
                AirliftStage::Releasing
            } else {
                AirliftStage::Inbound
            };
        }
    }

    /// Clear the inbound order at the current cell. The flight coasts until
    /// the departure mission selects its own edge waypoint on its next visit.
    pub fn finish_airlift_pass(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let u = self.units[i];
        self.airlift_waypoint(
            id,
            AirliftStage::Releasing,
            AirliftStage::Handoff,
            (u.x, u.y),
        );
    }

    /// A fresh designation can recall a returning team before it leaves
    /// the map. Retain its position, speed and payload across the turn.
    pub fn redirect_airstrike(&mut self, id: u32, host: u32, target: u32) -> bool {
        if !self
            .airfield
            .aircraft
            .get(&id)
            .is_some_and(|a| a.state.strike)
            || self.sortie_home(id) != Some(host)
            || self.airstrike_exited(id)
            || !matches!(self.aircraft_ammo(id), Some((1.., _)))
            || !self.sortie_attack(id, host, target)
        {
            return false;
        }
        let f = &mut self.airfield.aircraft.get_mut(&id).unwrap().state;
        f.leg = Leg::Outbound;
        f.approach = None;
        f.target = 0;
        true
    }

    /// When a member has spent its payload, the entire recalled team
    /// must leave empty. Missiles already in flight continue independently.
    pub fn recall_airstrike(&mut self, id: u32, exit: (i32, i32), empty: bool) {
        if !self.withdraw_airstrike(id, exit) || !empty {
            return;
        }
        if let Some(aircraft) = self.airfield.aircraft.get_mut(&id) {
            aircraft.state.ammo = 0;
        }
        if let Some(i) = self.index_of(id) {
            self.agents[i].naval.ammo = 0;
        }
    }

    /// An airstrike breaks off when its load has been released or the
    /// designation is lost. It has no runway or pad on the battlefield.
    pub fn withdraw_airstrike(&mut self, id: u32, exit: (i32, i32)) -> bool {
        let Some(stage) = self.airlift_stage(id) else {
            return false;
        };
        if stage == AirliftStage::Departing {
            return true;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        self.agents[i].order = Order::Idle;
        // Each retreat picks a fresh waypoint on the current owner's edge.
        let exit = self.airstrike_edge(id).unwrap_or(exit);
        self.airlift_waypoint(id, stage, AirliftStage::Departing, exit);
        true
    }

    /// A fly-by mission still schedules its departure waypoint, but keeps
    /// flying straight through the target instead of turning for the runway.
    pub fn depart_flyby(&mut self, id: u32, exit: (i32, i32)) {
        if let Some(a) = self.airfield.aircraft.get_mut(&id)
            && let Leg::Airlift(AirliftStage::Inbound) = a.state.leg
        {
            a.state.leg = Leg::Airlift(AirliftStage::FlyBy);
            a.state.approach = Some((exit.0 * CELL, exit.1 * CELL));
        }
    }

    pub fn airstrike_exited(&self, id: u32) -> bool {
        self.airfield.aircraft.get(&id).is_some_and(|a| {
            a.state.leg == Leg::Airlift(AirliftStage::Departing) && a.state.approach.is_none()
        })
    }

    pub fn leave_airlift(&mut self, id: u32, exit: (i32, i32)) {
        self.airlift_waypoint(id, AirliftStage::Handoff, AirliftStage::Departing, exit);
    }

    fn airlift_waypoint(&mut self, id: u32, from: AirliftStage, to: AirliftStage, end: (i32, i32)) {
        let Some(i) = self.index_of(id) else { return };
        let u = self.units[i];
        let Some(a) = self.airfield.aircraft.get_mut(&id) else {
            return;
        };
        let f = &mut a.state;
        if f.leg != Leg::Airlift(from) && !(f.strike && from == AirliftStage::Inbound) {
            return;
        }
        let dx = (end.0 - u.x) * CELL - i32::from(f.offset.0);
        let dy = (end.1 - u.y) * CELL - i32::from(f.offset.1);
        f.leg = Leg::Airlift(to);
        f.approach = Some((end.0 * CELL, end.1 * CELL));
        f.course.set(approach_heading(dx, dy), a.rule.turn_step32);
        f.mount = f.course;
    }

    /// A door near the cell centre has no preferred quadrant. In that case,
    /// as over the reserved quadrant, pick an available infantry slot.
    pub fn airlift_spot(&mut self, x: i32, y: i32, offset: (i32, i32)) -> Option<u8> {
        const CENTRE_RADIUS: u64 = 60;
        let dx = u64::from(offset.0.unsigned_abs());
        let dy = u64::from(offset.1.unsigned_abs());
        if dx * dx + dy * dy < CENTRE_RADIUS * CENTRE_RADIUS {
            return self.hover_spot(x, y);
        }
        match (offset.0 > 0, offset.1 > 0) {
            (true, false) => Some(2),
            (false, true) => Some(3),
            (true, true) => Some(4),
            (false, false) => self.hover_spot(x, y),
        }
    }

    /// Position sampled by the current mission, before this step's steering.
    /// The optional wing displacement alternates with the passenger queue.
    pub fn airlift_position(&self, id: u32, right: Option<bool>) -> Option<[i32; 3]> {
        let f = &self.airfield.aircraft.get(&id)?.state;
        if !matches!(f.leg, Leg::Airlift(_)) || f.approach.is_none() {
            return None;
        }
        let [mut x, mut y, z] = f.previous_position;
        if let Some(right) = right {
            let heading = super::turret::DriveTurn::heading(f.previous_yaw);
            let delta = displacement(
                if right {
                    heading.wrapping_add(16_383)
                } else {
                    heading.wrapping_sub(16_383)
                },
                CELL / 2,
            );
            x += delta.0;
            y += delta.1;
        }
        Some([x, y, z])
    }

    pub(super) fn advance_airlift(&mut self, i: usize, stage: AirliftStage) {
        let unit = self.units[i];
        let craft = &self.airfield.aircraft[&unit.id];
        let (rule, mut f) = (craft.rule, craft.state);
        let Some((tx, ty)) = f.approach else { return };
        let (px, py) = (
            unit.x * CELL + i32::from(f.offset.0),
            unit.y * CELL + i32::from(f.offset.1),
        );
        f.previous_position = [px, py, f.height as i32];
        f.sample_mount(rule);
        let distance = separation(tx - px, ty - py);
        let (mut dx, mut dy) = if f.lift == 0 {
            (0, 0)
        } else {
            let speed = (i32::from(rule.speed) * CELL / 100).clamp(1, 255);
            let velocity = if stage == AirliftStage::Handoff {
                f.thrust.coast(speed)
            } else {
                f.thrust.advance(speed, distance as u32, 0)
            };
            f.course.advance();
            displacement(f.course.raw(), velocity)
        };
        // Horizontal flight preserves world height. Sample the floor after
        // thrust, then steer toward the desired clearance. A descent also
        // closes the distance to the waypoint, even before thrust begins.
        let world_z = self.floor_at_offset(i, f.offset).0 + f.height as i32;
        let next_offset = (f.offset.0 + dx as i16, f.offset.1 + dy as i16);
        let floor = self.floor_at_offset(i, next_offset).0;
        let target_z = floor
            + if f.lift == 0 {
                0
            } else {
                i32::from(rule.flight_level)
            };
        let new_z = if world_z > target_z {
            let sink = ((world_z - target_z) as u32 / 20).clamp(super::CLIMB, super::DESCENT);
            let (ax, ay) = (tx - px - dx, ty - py - dy);
            if (ax, ay) != (0, 0) {
                let (sx, sy) = displacement(approach_heading(ax, ay), 5);
                dx += sx;
                dy += sy;
            }
            world_z - sink as i32
        } else {
            (world_z + (super::CLIMB / 2) as i32).min(target_z)
        };
        f.lift = f.lift.saturating_add(1);
        let (nx, ny) = (px + dx, py + dy);
        let (x, y) = ((nx + 128).div_euclid(CELL), (ny + 128).div_euclid(CELL));
        let next = self.cell_index(x, y);
        if matches!(stage, AirliftStage::Departing | AirliftStage::FlyBy)
            && ((stage == AirliftStage::Departing && distance < CELL)
                || next.is_none()
                || !self.cell_playable(x, y))
        {
            f.approach = None;
        } else if let Some(cell) = next
            && (rule.ammo != 0
                || (x, y) == (unit.x, unit.y)
                || self.layer_mark(cell, MOBILITY_FLY) == 0)
            && self.move_airframe_column(i, x, y)
        {
            f.offset = ((nx - x * CELL) as i16, (ny - y * CELL) as i16);
            f.delta = (dx as i16, dy as i16);
        } else {
            f.delta = (0, 0);
        }
        f.height = (new_z - self.floor_at_offset(i, f.offset).0).max(0) as u32;
        // Turn toward the waypoint from the position just reached. The next
        // movement update, including the first powered one, samples that turn.
        if matches!(stage, AirliftStage::Inbound | AirliftStage::Departing) {
            let u = self.units[i];
            let dx = tx - (u.x * CELL + i32::from(f.offset.0));
            let dy = ty - (u.y * CELL + i32::from(f.offset.1));
            f.course.set(approach_heading(dx, dy), rule.turn_step32);
        }
        f.mount = f.course;
        self.agents[i].motion.air_height = f.height;
        self.airfield.aircraft.get_mut(&unit.id).unwrap().state = f;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, Unit};
    use alloc::vec;

    #[test]
    fn door_near_cell_centre_uses_the_ordinary_infantry_slot_draw() {
        let mut b = Battle::new(8, 8, vec![], vec![false; 64]);
        let mut expected = Battle::new(8, 8, vec![], vec![false; 64]);
        for offset in [(0, 0), (35, 48), (42, -13), (-50, 32), (-65, -78)] {
            assert_eq!(b.airlift_spot(3, 3, offset), expected.hover_spot(3, 3));
            assert_eq!(b.scenario_rng, expected.scenario_rng);
        }
        for (offset, spot) in [((36, 48), 4), ((60, 0), 2), ((0, 60), 3), ((-45, 41), 3)] {
            assert_eq!(b.airlift_spot(3, 3, offset), Some(spot));
            assert_eq!(b.scenario_rng, expected.scenario_rng);
        }
    }

    #[test]
    fn transports_descend_and_recover_clearance_gradually_across_a_ledge() {
        let mut b = Battle::new(80, 80, vec![], vec![false; 6400]);
        let heights: alloc::vec::Vec<u8> = (0..6400)
            .map(|i| if i / 80 + i % 80 >= 61 { 2 } else { 0 })
            .collect();
        let terrain = crate::map::Grid::from_surface(80, 80, &vec![1; 6400], &heights).unwrap();
        assert!(b.bind_terrain(terrain));
        let profile = FixedWingProfile {
            landing: Default::default(),
            attitude: Default::default(),
            flight_level: 1500,
            speed: 15,
            turn_step32: 90,
            ammo: 0,
            initial_ammo: 0,
            reload_ticks: 0,
            attack_rate_ticks: 0,
            slowdown_distance: 0,
        };
        let u = Unit {
            id: 1,
            side: 0,
            x: 55,
            y: 9,
            hp: 400,
            kind: KIND_TANK,
        };
        assert!(b.place_airlift(u, 41));
        assert!(b.start_airlift(1, None, (53, 68), profile));
        let mut last = 0;
        for (step, expected) in [
            (1, (14079, 2308, 1658)),
            (22, (13702, 1822, 1708)),
            (23, (13667, 1809, 1688)),
            (33, (13294, 1779, 1488)),
            (35, (13218, 1787, 1500)),
            (75, (12614, 2975, 1510)),
            (95, (12654, 3715, 1708)),
        ] {
            for _ in last..step {
                b.advance_airlift(0, AirliftStage::Inbound);
            }
            let ([x, y, z], _) = b.surface_position(1).unwrap();
            assert_eq!((x, y, z + b.air_height(1) as i32), expected, "step {step}");
            last = step;
        }
    }

    #[test]
    fn course_updates_after_motion_and_the_drop_run_holds_its_heading() {
        let mut b = Battle::new(80, 80, vec![], vec![false; 6400]);
        let profile = FixedWingProfile {
            landing: Default::default(),
            attitude: Default::default(),
            flight_level: 1500,
            speed: 15,
            turn_step32: 90,
            ammo: 0,
            initial_ammo: 0,
            reload_ticks: 0,
            attack_rate_ticks: 0,
            slowdown_distance: 0,
        };
        let plane = Unit {
            id: 1,
            side: 0,
            x: 38,
            y: 26,
            hp: 400,
            kind: KIND_TANK,
        };
        assert!(b.place_airlift(plane, 41));
        assert!(b.start_airlift(1, None, (53, 68), profile));
        let advance = |b: &mut Battle, stage| {
            b.advance_airlift(0, stage);
            let (pos, _) = b.surface_position(1).unwrap();
            (pos[0], pos[1], b.air_height(1))
        };
        let mut point = (0, 0, 0);
        for _ in 0..5 {
            point = advance(&mut b, AirliftStage::Inbound);
        }
        assert_eq!(point, (9733, 6624, 1490));
        for _ in 5..328 {
            point = advance(&mut b, AirliftStage::Inbound);
        }
        assert_eq!(point, (13344, 16477, 1500));
        b.set_airlift_release(1, true);
        for _ in 0..41 {
            point = advance(&mut b, AirliftStage::Releasing);
        }
        assert_eq!(point, (13672, 17953, 1500));
        b.finish_airlift_pass(1);
        assert_eq!(b.airlift_stage(1), Some(AirliftStage::Handoff));
        assert_eq!(advance(&mut b, AirliftStage::Handoff), (13678, 17986, 1500));
        b.leave_airlift(1, (48, 16));
        assert_eq!(b.airlift_stage(1), Some(AirliftStage::Departing));
    }
}
