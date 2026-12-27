//! Infantry steering to a subcell. The destination cell is reserved before
//! the body gets there, so track the signed displacement from its anchor.
use super::{FlightLeg, JumpjetProfile};
use crate::battle::airfield::{
    separation,
    steering::{bearing, displacement},
};
use crate::battle::turret::DriveTurn;

/// Motion headings stay in the clockwise 16-bit circle. A changed destination
/// starts an integral arc from the current sample, preserving its remainder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::battle) struct JetHeading {
    desired: u16,
    arc: DriveTurn,
}

impl JetHeading {
    /// A new controller starts facing east, independent of the parked pose.
    pub(super) fn takeoff() -> Self {
        Self::new(16_384)
    }

    pub(in crate::battle) fn new(raw: u16) -> Self {
        Self {
            desired: raw,
            arc: DriveTurn::default(),
        }
    }

    pub(in crate::battle) fn raw(self) -> u16 {
        self.arc.sample(self.desired)
    }

    pub(in crate::battle) fn yaw(self) -> u16 {
        DriveTurn::yaw_from_raw(self.raw())
    }

    pub(super) fn aligned(self) -> bool {
        self.raw() == self.desired
    }

    fn error(self, dx: i32, dy: i32, rate: u16) -> u16 {
        let target = Self::direction(dx, dy);
        let current = self.raw();
        // A retarget with less than a single turn step takes effect now.
        let delta = target.wrapping_sub(current);
        if (delta as i16).unsigned_abs() < rate.saturating_mul(256) {
            return 0;
        }
        delta.wrapping_add(128) >> 8
    }

    fn direction(dx: i32, dy: i32) -> u16 {
        let raw = bearing(dx, dy);
        // When a steep slope saturates, reflection of the single-precision
        // right angle around the west axis falls just short of due south.
        if dx < 0 && dy > 0 && raw == 32767 {
            raw - 1
        } else {
            raw
        }
    }

    pub(in crate::battle) fn advance(&mut self, dx: i32, dy: i32, turn_rate: u16) -> u16 {
        if dx == 0 && dy == 0 {
            return self.raw();
        }
        let desired = Self::direction(dx, dy);
        if self.desired != desired {
            self.arc = DriveTurn::begin(self.raw(), desired, turn_rate.saturating_mul(45));
            self.desired = desired;
        }
        self.arc.advance();
        self.raw()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Approach {
    delta: (i16, i16),
    heading: JetHeading,
    demand: u16,
    climb_left: u32,
    pending: bool,
}

impl Approach {
    pub(super) fn cruise(heading: JetHeading, speed: u16) -> Self {
        Self {
            heading,
            demand: speed,
            ..Self::default()
        }
    }

    pub(super) fn new(x: i32, y: i32, height: u32, profile: JumpjetProfile) -> Self {
        // On reaching cruise height, the ascending craft enters hover. It
        // checks for an outstanding destination on the following visit.
        let ascent = profile
            .height
            .saturating_sub(height)
            .div_ceil(profile.climb.max(1));
        Self {
            delta: (x as i16, y as i16),
            heading: JetHeading::new(JetHeading::direction(-x, -y)),
            demand: profile.speed,
            climb_left: ascent.saturating_add(1),
            pending: false,
        }
    }

    pub(super) fn sample(self, x: i32, y: i32) -> (i16, i16) {
        (self.delta.0 + x as i16, self.delta.1 + y as i16)
    }

    pub(super) fn track(&mut self, bearing: u16) {
        self.heading = JetHeading::new(bearing);
    }

    pub(super) fn raw_heading(self) -> u16 {
        self.heading.raw()
    }

    pub(super) fn flight_state(self) -> (JetHeading, u16) {
        (self.heading, self.demand)
    }

    pub(super) fn face_from_rest(&mut self, raw: u16, dx: i32, dy: i32) {
        self.heading = JetHeading::new(raw);
        self.delta = (-dx as i16, -dy as i16);
        self.pending = true;
    }

    pub(super) fn turn_at_rest(&mut self, rate: u16) {
        if !core::mem::take(&mut self.pending) {
            self.heading
                .advance(-i32::from(self.delta.0), -i32::from(self.delta.1), rate);
        }
    }
}

/// Acceleration and braking are two successive checks. Overshooting a low
/// requested speed can therefore pay the brake in the very same visit.
pub(super) fn advance_speed(mut velocity: u16, demand: u16, cruise: u16, acceleration: u16) -> u16 {
    if velocity < demand {
        velocity = velocity.saturating_add(acceleration).min(cruise);
    }
    if velocity > demand {
        let brake = u32::from(acceleration) * 3 / 2;
        velocity = u32::from(velocity).saturating_sub(brake) as u16;
    }
    velocity
}

impl JetHeading {
    pub(super) fn advance_turn(&mut self) -> u16 {
        self.arc.advance();
        self.raw()
    }

    pub(super) fn begin_spin(&mut self, rate: u16) {
        // A crash continually requests another 45 steps of the 256-way
        // heading circle. On touchdown only the final arc remains.
        let from = self.raw();
        self.desired = from.wrapping_add(45 * 256);
        self.arc = DriveTurn::begin(from, self.desired, rate.saturating_mul(45));
    }
}

impl FlightLeg {
    pub(in crate::battle) fn station_heading(&self) -> Option<JetHeading> {
        (self.to_spot != 0 && self.cruise != 0 || self.station.delta != (0, 0))
            .then_some(self.station.heading)
    }

    /// A new point in the same occupied cell needs no reservation change.
    /// Return whether the caller must keep the stride active.
    pub(in crate::battle) fn redirect_station(
        &mut self,
        offset: (i16, i16),
        spot: u8,
        profile: JumpjetProfile,
    ) -> bool {
        let (x, y) = Self::spot(spot);
        let delta = (
            offset.0.saturating_sub(x as i16),
            offset.1.saturating_sub(y as i16),
        );
        if profile.speed == 0 {
            // A stationary hover can turn toward the request without
            // acquiring a new physical offset or an endless move cooldown.
            if self.station.delta != delta && delta != (0, 0) {
                self.station.face_from_rest(
                    self.station.heading.raw(),
                    -i32::from(delta.0),
                    -i32::from(delta.1),
                );
            }
            return false;
        }
        if self.to_spot == spot {
            return self.remaining != 0;
        }
        let hovering = self.remaining == 0;
        self.to_spot = spot;
        self.station.delta = delta;
        self.remaining = separation(i32::from(delta.0), i32::from(delta.1)) as u16;
        if hovering {
            self.cruise = profile.speed;
            self.station.demand = 0;
            self.station.climb_left = 0;
            self.station.pending = true;
            self.velocity = 0;
        }
        self.remaining != 0
    }

    pub(super) fn advance_station(&mut self, profile: JumpjetProfile) {
        let s = &mut self.station;
        if core::mem::take(&mut s.pending) {
            // A hovering aircraft enters forward flight on this visit.
            // Its new arc and speed demand become visible on the next.
            return;
        }
        self.velocity = advance_speed(self.velocity, s.demand, self.cruise, profile.acceleration);
        let (x, y) = s.delta;
        let heading = s
            .heading
            .advance(-i32::from(x), -i32::from(y), profile.turn_rate);
        let (dx, dy) = displacement(heading, i32::from(self.velocity));
        let x = i32::from(x) + dx;
        let y = i32::from(y) + dy;
        s.delta = (x as i16, y as i16);
        let distance = separation(x, y);
        self.remaining = distance.max(1) as u16;
        if s.climb_left != 0 {
            s.climb_left -= 1;
            return;
        }
        if distance < 20 {
            // Finish this movement at the destination. Fire eligibility
            // still uses the speed paid on this step until the next tick.
            // The next departure turns from the final approach vector.
            s.heading.advance(-x, -y, profile.turn_rate);
            s.delta = (0, 0);
            self.remaining = 0;
            return;
        }
        self.update_air_demand(-x, -y, distance, profile.turn_rate);
    }

    /// A move order can span many cells. Keep the target vector wide until
    /// the world step has been transferred to the next occupied cell.
    pub(super) fn advance_route(
        &mut self,
        profile: JumpjetProfile,
        dx: i32,
        dy: i32,
        height: u32,
    ) -> ((i32, i32), bool) {
        let before = height.saturating_sub(profile.climb);
        if height != profile.height && before <= profile.height / 4 {
            return ((0, 0), false);
        }
        let heading = self.station.heading.advance(dx, dy, profile.turn_rate);
        if height != profile.height && before <= profile.height / 2 {
            return ((0, 0), false);
        }
        self.velocity = advance_speed(
            self.velocity,
            self.station.demand,
            self.cruise,
            profile.acceleration.max(1),
        );
        let step = displacement(heading, i32::from(self.velocity));
        let (x, y) = (dx - step.0, dy - step.1);
        let distance = separation(x, y);
        if height >= profile.height {
            if distance < 20 {
                self.station.heading.advance(x, y, profile.turn_rate);
                self.station.demand = 0;
                // The firing check still observes this step's travel speed.
                // The next stationary locomotor visit clears it.
                return ((dx, dy), true);
            }
            self.update_air_demand(x, y, distance, profile.turn_rate);
        }
        (step, false)
    }

    pub(super) fn update_air_demand(&mut self, dx: i32, dy: i32, distance: i32, rate: u16) {
        let speed = i32::from(self.cruise);
        let slow = (speed * 50).checked_div(i32::from(rate));
        let turn = self.station.heading.error(dx, dy, rate);
        self.station.demand = if distance < speed {
            self.cruise / 8
        } else if distance < speed * 2 {
            if turn > rate {
                (self.cruise / 10).max(1)
            } else {
                self.cruise / 4
            }
        } else if slow.is_some_and(|radius| distance < radius) {
            if turn > rate.saturating_mul(5) {
                (self.cruise / 5).max(1)
            } else {
                self.cruise / 2
            }
        } else {
            self.cruise
        };
    }
}

#[cfg(test)]
mod tests;
