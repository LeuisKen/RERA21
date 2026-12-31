//! Ground infantry reserve a spot within the next cell, walk to it and only
//! then reserve another. Arrival on the final stride also completes entry.

use super::{Battle, KIND_INFANTRY, loco};
use crate::map::OccupationBits;

#[derive(Clone, Copy)]
pub(in crate::battle) struct WalkLeg {
    pub(in crate::battle) spot: u8,
    dx: i32,
    dy: i32,
}

/// Displacement to the reserved spot. The next update is sampled without
/// changing the unit, so rendering and targeting see the same trajectory.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::battle) struct Walk {
    dx: i16,
    dy: i16,
    pace: u16,
    facing: u8,
    continues: bool,
    centered: bool,
    /// Start of the current action, independent of the active cell reservation.
    since: u32,
}

impl Walk {
    pub(in crate::battle) fn restart_action(&mut self, tick: u32) {
        self.since = tick;
    }

    fn movement_continues(&self, order: crate::battle::Order, cell: (i32, i32)) -> bool {
        use crate::battle::Order;
        // A move may have been redirected after this spot was reserved.
        match order {
            Order::Move { x, y } => cell != (x, y),
            Order::Idle => false,
            _ => self.continues,
        }
    }

    pub(in crate::battle) fn land(&mut self, order: crate::battle::Order, cell: (i32, i32)) {
        self.continues = self.movement_continues(order, cell);
    }

    pub(in crate::battle) fn advance(&mut self) {
        if self.pace == 0 {
            return;
        }
        let (x, y) = remaining(i32::from(self.dx), i32::from(self.dy), i32::from(self.pace));
        self.dx = x as i16;
        self.dy = y as i16;
    }
}

/// Spot coordinates relative to the cell center, in leptons.
pub(in crate::battle) fn offset(spot: u8) -> (i32, i32) {
    match spot {
        2 => (64, -64),
        3 => (-64, 64),
        4 => (64, 64),
        _ => (0, 0),
    }
}

impl Battle {
    pub(in crate::battle) fn is_walking_infantry(&self, ui: usize) -> bool {
        let agent = &self.agents[ui];
        self.units[ui].kind == KIND_INFANTRY
            && agent.mobility != crate::battle::MOBILITY_FLY
            && agent.motion.walk.is_some()
            && agent.motion.kind == loco::LocomotorKind::Foot as u8
            && agent.motion.scale != 0
            && agent.spec.is_some_and(|spec| spec.speed != 0)
    }

    /// A teleporter uses infantry occupation and guarding on the ground.
    /// It has no walking stride, and must never enter the walking integrator.
    pub(in crate::battle) fn is_chrono_infantry(&self, ui: usize) -> bool {
        self.units[ui].kind == KIND_INFANTRY
            && self.agents[ui].mobility != crate::battle::MOBILITY_FLY
            && self.agents[ui].motion.kind == loco::LocomotorKind::Chrono as u8
    }

    pub(in crate::battle) fn uses_infantry_spots(&self, ui: usize) -> bool {
        self.is_walking_infantry(ui) || self.is_chrono_infantry(ui)
    }

    /// A group delivered to an open waypoint starts in the center. Its
    /// reserved spots still block unrelated arrivals, but do not dictate
    /// the origin or the first destination of a footstep.
    pub fn begin_column_walk(&mut self, id: u32) {
        if let Some(i) = self.index_of(id)
            && self.is_walking_infantry(i)
            && let Some(walk) = self.agents[i].motion.walk.as_mut()
            && walk.pace == 0
        {
            walk.centered = true;
        }
    }

    fn walk_origin(&self, ui: usize) -> u8 {
        if self.agents[ui].motion.walk.is_some_and(|w| w.centered) {
            0
        } else {
            self.unit_sub_cell(self.units[ui].id).unwrap_or(0)
        }
    }

    pub(in crate::battle) fn walk_spot_offset(&self, ui: usize) -> (i32, i32) {
        offset(self.walk_origin(ui))
    }

    /// Elapsed simulation ticks and map octant of a continuous foot action.
    /// Reaching a waypoint spends a tick without reserving the next spot.
    /// A blocked next step has no action and a later departure starts fresh.
    pub fn walk_action(&self, id: u32) -> Option<(u32, u8)> {
        let i = self.index_of(id)?;
        let a = &self.agents[i];
        let walk = a.motion.walk?;
        if walk.pace == 0 {
            return None;
        }
        if a.move_cooldown == 0 {
            let u = &self.units[i];
            if a.motion.walk_arrival != self.tick
                || !walk.continues
                || !walk.movement_continues(a.order, (u.x, u.y))
            {
                return None;
            }
        }
        Some((self.tick.saturating_sub(walk.since), walk.facing))
    }

    pub(in crate::battle) fn walk_samples(&self, ui: usize) -> [(i16, i16); 2] {
        let (x, y) = self.walk_spot_offset(ui);
        let target = (x as i16, y as i16);
        let a = &self.agents[ui];
        let Some(mut walk) = a.motion.walk else {
            return [target; 2];
        };
        if a.move_cooldown == 0 || walk.pace == 0 {
            return [target; 2];
        }
        let current = (target.0 - walk.dx, target.1 - walk.dy);
        walk.advance();
        [current, (target.0 - walk.dx, target.1 - walk.dy)]
    }

    pub(in crate::battle) fn walking_leg(
        &mut self,
        ui: usize,
        (x, y): (i32, i32),
        on_bridge: bool,
        boarding: bool,
    ) -> Option<WalkLeg> {
        let unit = self.units[ui];
        let previous = self.walk_origin(ui);
        let spot = if !boarding
            && self.agents[ui].close_range
            && self.agents[ui]
                .firing_goal
                .is_some_and(|(gx, gy)| (i32::from(gx), i32::from(gy)) == (x, y))
            && let crate::battle::Order::Attack { target } = self.agents[ui].order
            && let Some(ti) = self.index_of(target)
            && let Some((slot, weapon)) = self.tracked_weapon(ui, ti)
            && let Some(spot) = self.close_firing_spot(
                ui,
                ti,
                (x, y),
                on_bridge,
                weapon.range_256,
                &self.agents[ui].ballistics[usize::from(slot)],
            ) {
            spot
        } else {
            self.choose_infantry_spot(ui, (x, y), on_bridge, previous, boarding)?
        };
        let (sx, sy) = offset(previous);
        let (tx, ty) = offset(spot);
        Some(WalkLeg {
            spot,
            dx: (x - unit.x) * 256 + tx - sx,
            dy: (y - unit.y) * 256 + ty - sy,
        })
    }

    /// Probe the same three spots at planning and arrival. An occupied
    /// quadrant cannot lend its reach to another member of the group.
    pub(in crate::battle) fn close_firing_spot(
        &self,
        ui: usize,
        ti: usize,
        (x, y): (i32, i32),
        deck: bool,
        range: i32,
        gun: &crate::battle::Ballistics,
    ) -> Option<u8> {
        if gun.cell_rangefinding {
            return None;
        }
        let cell = self.cell_index(x, y)?;
        let id = self.units[ui].id;
        let (slots, mask) = if deck && self.high_deck_at(cell) {
            (self.deck_traffic.get(&cell).map(|d| &d.slots), None)
        } else {
            (
                self.occ_subs.sub_slots(x, y),
                self.terrain_object_mask(x, y),
            )
        };
        let [tx, ty, _] = self.fire_target_position(ui, ti);
        let mut best = i64::MAX;
        let mut next = None;
        for spot in crate::map::INFANTRY_SUB_CELLS {
            if slots.is_some_and(|s| s.blocks(spot, id))
                || mask.is_some_and(|m| OccupationBits::test(spot, m))
            {
                continue;
            }
            let (sx, sy) = offset(spot);
            let dx = i64::from(x * 256 + sx - tx);
            let dy = i64::from(y * 256 + sy - ty);
            let d = dx * dx + dy * dy;
            if d >= best {
                continue;
            }
            let z = self
                .terrain_grid()
                .map_or(0, |grid| grid.cells()[cell].surface_z(deck, sx, sy));
            let point = [x * 256 + sx, y * 256 + sy, z];
            if self
                .vehicle_reach_from(ui, ti, point)
                .allows_gun(range, gun, &self.elevation)
            {
                best = d;
                next = Some(spot);
            }
        }
        next
    }

    /// A close-range attacker may already be next to the target but stand
    /// on the far side of its own cell. Walk to a nearer free spot with the
    /// ordinary stride clock, without leaving the cell or taking a path step.
    pub(in crate::battle) fn step_within_reach(
        &mut self,
        ui: usize,
        ti: usize,
        immediate: bool,
    ) -> bool {
        if !self.is_walking_infantry(ui) || !self.vehicle_reach(ui, ti).within_horizontal(384) {
            return false;
        }
        let Some((slot, weapon)) = self.tracked_weapon(ui, ti) else {
            return false;
        };
        let u = self.units[ui];
        let Some(spot) = self.close_firing_spot(
            ui,
            ti,
            (u.x, u.y),
            self.unit_on_bridge(u.id),
            weapon.range_256,
            &self.agents[ui].ballistics[usize::from(slot)],
        ) else {
            return false;
        };
        let [tx, ty, _] = self.fire_target_position(ui, ti);
        let (sx, sy) = self.walk_spot_offset(ui);
        let distance = |x: i32, y: i32| {
            let dx = i64::from(u.x * 256 + x - tx);
            let dy = i64::from(u.y * 256 + y - ty);
            dx * dx + dy * dy
        };
        let (x, y) = offset(spot);
        if distance(x, y) >= distance(sx, sy) {
            return false;
        }
        let leg = WalkLeg {
            spot,
            dx: x - sx,
            dy: y - sy,
        };
        self.infantry_release_at(u.id, u.x, u.y);
        self.infantry_claim_at(u.id, u.x, u.y, Some(leg.spot));
        self.agents[ui].move_cooldown = self.commit_walk(ui, leg, immediate, false);
        true
    }

    /// Called only after accepting a real destination. Walkers request their
    /// current spot, whereas a teleport to a cell requests its center.
    pub(in crate::battle) fn choose_infantry_spot(
        &mut self,
        ui: usize,
        (x, y): (i32, i32),
        on_bridge: bool,
        previous: u8,
        boarding: bool,
    ) -> Option<u8> {
        self.choose_infantry_slot(self.units[ui].id, (x, y), on_bridge, previous, boarding)
    }

    /// A passenger is still in cargo during the final placement check.
    pub(in crate::battle) fn choose_infantry_slot(
        &mut self,
        id: u32,
        (x, y): (i32, i32),
        on_bridge: bool,
        previous: u8,
        boarding: bool,
    ) -> Option<u8> {
        let cell = self.cell_index(x, y)?;
        let upper = on_bridge && self.high_deck_at(cell);
        let (slots, mask) = if upper {
            (self.deck_traffic.get(&cell).map(|d| &d.slots), None)
        } else {
            (
                self.occ_subs.sub_slots(x, y),
                self.terrain_object_mask(x, y),
            )
        };
        // The carrier owns the cell. On the final stride the rider keeps
        // its current offset, including a centered map placement. There is
        // no new choice of a street quadrant when stepping into a vehicle.
        if boarding && previous <= 1 {
            if mask.is_some() || slots.is_some_and(|s| s.blocks(previous, id)) {
                return None;
            }
            return Some(previous);
        }
        // A walker leaving the center chooses a starting quadrant once.
        // The north corner is unavailable. Occupied spots are skipped in
        // cyclic order. An established spot instead prefers its neighbors.
        let order = match previous {
            2 => [2, 4, 3],
            3 => [3, 4, 2],
            4 => [4, 2, 3],
            _ => match self.scenario_rng.range(0..=3) {
                2 => [3, 4, 2],
                3 => [4, 2, 3],
                _ => [2, 3, 4],
            },
        };
        order.into_iter().find(|&s| {
            mask.is_none_or(|m| !OccupationBits::test(s, m))
                && slots.is_none_or(|slots| !slots.blocks(s, id))
        })
    }

    /// Walking passengers have already reserved their landing slot. Begin
    /// the real foot trajectory at the shared center of the doorway.
    pub(in crate::battle) fn walk_from_door(&mut self, ui: usize, door: (i32, i32)) -> u16 {
        let unit = self.units[ui];
        let spot = self.unit_sub_cell(unit.id).unwrap_or(0);
        let (x, y) = offset(spot);
        let leg = WalkLeg {
            spot,
            dx: (unit.x - door.0) * 256 + x,
            dy: (unit.y - door.1) * 256 + y,
        };
        self.commit_walk(ui, leg, false, false)
    }

    fn walk_pace(&self, ui: usize) -> i32 {
        let agent = &self.agents[ui];
        let speed = agent.spec.map_or(0, |spec| spec.speed);
        // Apply the combined rate in leptons. Rounding a speed of 4 boosted
        // by 20% to a whole speed point first would discard the entire boost.
        let distance = i32::from(speed) * 256;
        let distance = self.veteran_speed_at(ui).apply(distance);
        let scale = i32::from(agent.motion.scale);
        // The surface class decides whether the walker can enter. Once a
        // spot is reserved, the foot locomotor walks at unit speed, even
        // when the unit uses amphibious terrain costs for path selection.
        let pace = (distance / scale).clamp(1, i32::from(u16::MAX));
        // The cover action changes pace after conversion to integer leptons.
        let posture = agent.motion.posture;
        if !posture.prone {
            pace
        } else if self.running_cover && !posture.crawls {
            (pace + pace / 2).min(i32::from(u16::MAX))
        } else {
            pace - pace / 3
        }
    }

    // A change of posture changes the next displacement, even in mid-step.
    // Keep the reserved spot and the part of this leg already travelled.
    pub(in crate::battle) fn refresh_walk_pace(&mut self, ui: usize) {
        if self.agents[ui].move_cooldown == 0 || !self.is_walking_infantry(ui) {
            return;
        }
        let pace = self.walk_pace(ui);
        let a = &mut self.agents[ui];
        let Some(walk) = a.motion.walk.as_mut() else {
            return;
        };
        if walk.pace == 0 || walk.pace == pace as u16 {
            return;
        }
        let left = walk_ticks(i32::from(walk.dx), i32::from(walk.dy), pace);
        walk.pace = pace as u16;
        let elapsed = a.motion.stride.saturating_sub(a.move_cooldown);
        a.motion.stride = elapsed.saturating_add(left);
        a.move_cooldown = left;
        a.motion.walk_arrival = self.tick.saturating_add(u32::from(left));
    }

    pub(in crate::battle) fn commit_walk(
        &mut self,
        ui: usize,
        leg: WalkLeg,
        immediate: bool,
        continues: bool,
    ) -> u16 {
        let pace = self.walk_pace(ui);
        let agent = &self.agents[ui];
        let ticks = walk_ticks(leg.dx, leg.dy, pace);
        let start = self.tick.saturating_sub(u32::from(immediate));
        let since = agent
            .motion
            .walk
            .filter(|w| w.continues && agent.motion.walk_arrival.saturating_add(1) == self.tick)
            .map_or(start, |w| w.since);
        let heading = super::bearing(leg.dx, leg.dy).wrapping_add(1024) >> 11;
        let mut walk = Walk {
            dx: leg.dx as i16,
            dy: leg.dy as i16,
            pace: pace as u16,
            facing: ((heading + 2) / 4 % 8) as u8,
            continues,
            centered: false,
            since,
        };
        // An immediate process reserved this spot before the regular walk
        // update. Spend that update on the stride, keeping its full duration.
        if immediate {
            walk.advance();
        }
        let remaining = ticks.saturating_sub(u16::from(immediate));
        let m = &mut self.agents[ui].motion;
        m.walk = Some(walk);
        m.stride = ticks;
        m.walk_arrival = self.tick.saturating_add(u32::from(remaining));
        self.finish_cell_step(ui);
        remaining
    }
}

/// A step ends on the first update starting less than 17 leptons from its destination.
const ARRIVAL: i32 = 17;

fn remaining(dx: i32, dy: i32, pace: i32) -> (i32, i32) {
    let square = dx * dx + dy * dy;
    if square < ARRIVAL * ARRIVAL || i64::from(square) <= i64::from(pace).pow(2) {
        return (0, 0);
    }
    if dx == 0 || dy == 0 {
        return (dx - pace * dx.signum(), dy - pace * dy.signum());
    }
    // Quantize the bearing before projecting the step. The rounding of
    // each update changes the next bearing, even on a long diagonal.
    let (sx, sy) = super::displacement(super::bearing(dx, dy), pace);
    let (x, y) = (dx - sx, dy - sy);
    if x * x + y * y < square {
        return (x, y);
    }
    // At the minimum pace both projected components can round to zero.
    // Take one lepton on the dominant axis so the stride always converges.
    if dx.abs() >= dy.abs() {
        (dx - dx.signum(), dy)
    } else {
        (dx, dy - dy.signum())
    }
}

fn walk_ticks(mut dx: i32, mut dy: i32, pace: i32) -> u16 {
    let mut elapsed = 0;
    loop {
        if dx == 0 || dy == 0 {
            let distance = dx.abs() + dy.abs();
            let last = pace.max(ARRIVAL - 1);
            return elapsed + 1 + (((distance - last).max(0) + pace - 1) / pace) as u16;
        }
        elapsed += 1;
        (dx, dy) = remaining(dx, dy, pace);
        if (dx, dy) == (0, 0) {
            return elapsed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantized_heading_changes_during_a_stride() {
        for (dx, dy, pace, sx, sy) in [
            (320, 320, 10, 7, 6),
            (313, 314, 10, 7, 7),
            (200, 117, 10, 8, 4),
            (92, 160, 10, 5, 8),
            (-256, 256, 15, -11, 10),
        ] {
            assert_eq!(remaining(dx, dy, pace), (dx - sx, dy - sy));
        }
        for (dx, dy, ticks) in [
            (320, 320, 46),
            (320, 192, 40),
            (192, 320, 40),
            (-64, 320, 35),
            (64, 320, 35),
            (64, 192, 21),
        ] {
            assert_eq!(walk_ticks(dx, dy, 10), ticks);
        }
    }

    #[test]
    fn every_projected_step_makes_progress_until_real_arrival() {
        for pace in [1, 2, 10, 15, 17, 32, 250, 65535] {
            for dx in [-384, -17, -1, 1, 17, 384] {
                for dy in [-384, -17, -1, 1, 17, 384] {
                    let mut v = (dx, dy);
                    let ticks = walk_ticks(dx, dy, pace);
                    for _ in 0..ticks {
                        let (x, y) = v;
                        v = remaining(x, y, pace);
                        assert!(v.0 * v.0 + v.1 * v.1 < x * x + y * y);
                    }
                    assert_eq!(v, (0, 0));
                }
            }
        }
        assert_eq!(remaining(16, 0, 1), (0, 0));
        assert_eq!(remaining(17, 0, 1), (16, 0));
    }

    #[test]
    fn center_to_corner_walks_include_the_actual_first_leg() {
        assert_eq!(walk_ticks(-192, 192, 10), 27);
        assert_eq!(walk_ticks(-320, 320, 10), 45);
        assert_eq!(walk_ticks(-192, 320, 10), 38);
        assert_eq!(walk_ticks(-192, 64, 10), 19);
        assert_eq!(walk_ticks(-256, 0, 10), 25);
        assert_eq!(walk_ticks(16, 0, 10), 1);
        assert_eq!(walk_ticks(17, 0, 10), 2);
    }
}
