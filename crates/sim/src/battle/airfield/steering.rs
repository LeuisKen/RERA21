//! Fixed-wing movement keeps full headings between ticks. Only the rendered
//! pose and the firing interface use counterclockwise display angles.
use super::super::turret::DriveTurn;
pub(in crate::battle) use super::super::motion::{bearing, displacement};

#[derive(Clone, Copy, Default)]
pub(super) struct Heading {
    desired: u16,
    arc: DriveTurn,
}

impl Heading {
    pub(super) fn from_yaw(yaw: u16) -> Self {
        Self {
            desired: DriveTurn::heading(yaw),
            arc: DriveTurn::default(),
        }
    }

    pub(super) fn target(self) -> u16 {
        self.desired
    }

    pub(super) fn raw(self) -> u16 {
        self.arc.sample(self.desired)
    }

    pub(super) fn yaw(self) -> u16 {
        DriveTurn::yaw_from_raw(self.raw())
    }

    pub(super) fn set(&mut self, desired: u16, step: u16) {
        if desired != self.desired {
            self.arc = DriveTurn::begin(self.raw(), desired, step);
            self.desired = desired;
        }
    }

    pub(super) fn advance(&mut self) {
        self.arc.advance();
    }
}

/// Unsigned Q56. Preserve 53 significant bits at each speed change and
/// product, so a sequence of tenth-steps need not reach full speed on
/// the tenth addition. The movement cost is an integer number of leptons.
#[derive(Clone, Copy, Default)]
pub(super) struct Thrust(u64);

impl Thrust {
    pub(super) fn raw(self) -> u64 {
        self.0
    }

    pub(super) fn above(self, milli: i32) -> bool {
        i128::from(self.0) * 1000 > i128::from(milli) * i128::from(Self::FULL)
    }

    const FULL: u64 = 1 << 56;
    const STEP: u64 = (Self::FULL + 5) / 10;

    fn round(value: u64) -> u64 {
        let shift = (u64::BITS - value.leading_zeros()).saturating_sub(53);
        if shift == 0 {
            return value;
        }
        let half = 1 << (shift - 1);
        let odd = (value >> shift) & 1;
        (value + (half - 1) + odd) >> shift << shift
    }

    pub(super) fn advance(&mut self, speed: i32, distance: u32, slowdown: u32) -> i32 {
        let target = if distance >= slowdown {
            Self::FULL
        } else if distance > super::FINAL_APPROACH && u64::from(distance) * 10 < u64::from(slowdown)
        {
            // A long braking distance must not stall the aircraft before
            // it can transfer control to the landing maneuver.
            Self::STEP
        } else {
            let scaled = u128::from(distance) * u128::from(Self::FULL);
            Self::round((scaled / u128::from(slowdown)) as u64)
        };
        self.advance_toward(speed, target)
    }

    /// Current distance per step, without accelerating or braking.
    pub(super) fn pace(self, speed: i32) -> i32 {
        (Self::round(self.0 * speed.clamp(0, 255) as u64) / Self::FULL) as i32
    }

    /// A turn onto final approach cuts existing thrust once. Subsequent
    /// motion uses the ordinary coast rate, including any residual drift.
    pub(super) fn reduce_for_approach(&mut self) {
        self.0 /= 2;
    }

    pub(super) fn coast(&mut self, speed: i32) -> i32 {
        self.advance_toward(speed, 0)
    }

    fn advance_toward(&mut self, speed: i32, target: u64) -> i32 {
        self.0 = Self::round(target.clamp(self.0.saturating_sub(Self::STEP), self.0 + Self::STEP));
        self.pace(speed)
    }
}

/// Unpowered flight after the loss of the aircraft. Speed stays constant,
/// and turns that were already under way still finish.
#[derive(Clone, Copy)]
pub(in crate::battle) struct Glide {
    pub(super) course: Heading,
    pub(super) mount: Heading,
    pub(super) pace: i32,
}

impl Glide {
    pub(in crate::battle) fn advance(&mut self) -> (i32, i32) {
        self.course.advance();
        self.mount.advance();
        displacement(self.course.raw(), self.pace)
    }

    pub(in crate::battle) fn yaw(&self) -> u16 {
        self.mount.yaw()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_acceleration_keeps_the_fraction_until_after_multiplication() {
        let mut thrust = Thrust::default();
        for paid in [3, 7, 10, 14, 17, 21, 24, 27, 31, 34, 35] {
            assert_eq!(thrust.advance(35, 0, 0), paid);
        }
        assert_eq!(thrust.advance(35, 20, 500), 31);
        for _ in 0..12 {
            thrust.advance(35, 0, 500);
        }
        assert_eq!(thrust.advance(35, 0, 500), 0);
        for _ in 0..12 {
            thrust.advance(255, u32::MAX, u32::MAX);
        }
        assert_eq!(thrust.advance(255, u32::MAX, 0), 255);
        for _ in 0..12 {
            thrust.advance(35, 300, 5000);
        }
        assert_eq!(thrust.advance(35, 300, 5000), 3);
    }

    #[test]
    fn heading_wraps_and_a_repeated_request_does_not_reset_the_turn() {
        let mut h = Heading::from_yaw(135);
        h.set(768, 135);
        h.advance();
        assert_eq!(h.raw(), 0);
        h.set(768, 135);
        h.advance();
        assert_eq!(h.raw(), 768);
        h.set(16_384, 0);
        assert_eq!(h.yaw(), 8640);
        assert_eq!(displacement(h.raw(), 35), (35, 0));
    }
}
