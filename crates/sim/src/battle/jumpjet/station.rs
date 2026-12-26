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
                self.velocity = 0;
                return ((dx, dy), true);
            }
            self.update_air_demand(x, y, distance, profile.turn_rate);
        }
        (step, false)
    }

    fn update_air_demand(&mut self, dx: i32, dy: i32, distance: i32, rate: u16) {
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
mod tests {
    use super::*;
    use crate::battle::jumpjet::tests::craft;

    #[test]
    fn moving_casualty_spins_until_touchdown_then_slides_to_rest() {
        use crate::battle::{Battle, KIND_INFANTRY, SIDE_PLAYER, Unit};
        use alloc::vec;
        let unit = Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_INFANTRY,
            x: 2,
            y: 2,
            hp: 125,
        };
        let mut battle = Battle::new(5, 5, vec![unit], vec![false; 25]);
        let profile = JumpjetProfile {
            climb: 20,
            crash: Some(25),
            balloon_hover: true,
            ..craft()
        };
        assert!(battle.configure_jumpjet(1, profile));
        let a = &mut battle.agents[0];
        a.motion.air_height = 500;
        a.move_cooldown = 2;
        a.motion.jet_leg = FlightLeg {
            station: Approach {
                delta: (73, -37),
                heading: JetHeading::new(44_412),
                demand: 15,
                ..Default::default()
            },
            to_spot: 3,
            remaining: 81,
            velocity: 13,
            cruise: 30,
            ..Default::default()
        };
        let mut fall = battle.infantry_fall(0).unwrap();
        let mut batch = fall;
        assert_eq!(fall.yaw32, JetHeading::new(44_412).yaw());
        assert_eq!(fall.touchdown(), 12);
        let expected = [
            (9, 27, 500),
            (-5, 33, 475),
            (-20, 38, 430),
            (-35, 41, 385),
            (-50, 43, 340),
            (-65, 43, 295),
            (-80, 42, 250),
            (-95, 39, 205),
            (-110, 35, 160),
            (-125, 29, 115),
            (-139, 22, 70),
            (-152, 14, 25),
            (-164, 4, 0),
            (-173, -5, 0),
            (-179, -12, 0),
            (-183, -17, 0),
            (-185, -20, 0),
            (-185, -20, 0),
        ];
        for (age, xyz) in expected.into_iter().enumerate() {
            let (x, y, _) = fall.advance_to(age as u32);
            assert_eq!((x, y, fall.height_at(age as u32)), xyz, "age {age}");
        }
        let parked = batch.advance_to(17);
        assert_eq!(parked, fall.advance_to(17));
        assert_eq!(parked, batch.advance_to(17));
        let (x, y, _) = batch.advance_to(29);
        assert_eq!((x, y), (-185, -20));

        // A direct order retains its horizontal velocity without a station
        // distance. After hovering, the stale velocity must not be reused.
        let leg = &mut battle.agents[0].motion.jet_leg;
        leg.remaining = 0;
        leg.turn = Some(Default::default());
        let mut direct = battle.infantry_fall(0).unwrap();
        let (x0, y0, _) = direct.advance_to(0);
        let (x1, y1, _) = direct.advance_to(1);
        assert_eq!((x1 - x0, y1 - y0), (-14, 6));
        battle.agents[0].motion.jet_leg.turn = None;
        let mut hover = battle.infantry_fall(0).unwrap();
        let (x0, y0, _) = hover.advance_to(0);
        let (x1, y1, _) = hover.advance_to(12);
        assert_eq!((x0, y0), (x1, y1));
    }

    #[test]
    fn long_and_short_hover_approaches_keep_distinct_release_speeds() {
        let profile = JumpjetProfile {
            climb: 20,
            ..craft()
        };
        for (goal, can_fire, expected) in [
            (
                (320, 192),
                true,
                &[
                    (1, 1),
                    (4, 3),
                    (9, 6),
                    (15, 10),
                    (23, 15),
                    (33, 21),
                    (45, 28),
                    (58, 36),
                    (73, 45),
                    (90, 55),
                    (108, 66),
                    (128, 78),
                    (150, 91),
                    (174, 105),
                    (195, 117),
                    (213, 128),
                    (229, 137),
                    (242, 145),
                    (253, 151),
                    (265, 158),
                    (277, 165),
                    (287, 171),
                    (294, 175),
                    (299, 178),
                    (301, 179),
                    (303, 180),
                    (320, 192),
                ][..],
            ),
            (
                (192, 64),
                false,
                &[
                    (1, 0),
                    (4, 1),
                    (9, 2),
                    (16, 4),
                    (25, 7),
                    (36, 10),
                    (49, 14),
                    (64, 19),
                    (81, 24),
                    (99, 30),
                    (119, 37),
                    (141, 45),
                    (165, 53),
                    (192, 64),
                ][..],
            ),
        ] {
            let mut leg = FlightLeg {
                station: Approach::new(-goal.0, -goal.1, 260, profile),
                to_spot: 2,
                cruise: profile.speed,
                ..Default::default()
            };
            for (i, &position) in expected.iter().enumerate() {
                leg.advance_station(profile);
                assert_eq!(
                    leg.station.sample(goal.0, goal.1),
                    position,
                    "{goal:?} step {}",
                    i + 1
                );
                assert_eq!(leg.remaining == 0, i + 1 == expected.len());
                if goal == (320, 192) && i >= 23 {
                    assert_eq!(leg.velocity, [6, 3, 3, 3][i - 23]);
                }
            }
            assert_eq!(leg.velocity * 10 <= leg.cruise, can_fire);
            if goal == (320, 192) {
                assert_eq!(leg.station_heading().unwrap().raw(), 22976);
            }
        }
    }

    #[test]
    fn turning_inside_one_cell_uses_the_last_hover_bearing_and_live_delta() {
        let mut heading = JetHeading::new(22976);
        for (dx, dy, expected) in [
            (0, 128, 24071),
            (0, 128, 25158),
            (-1, 127, 26250),
            (-3, 124, 27379),
            (-5, 119, 28545),
            (-7, 114, 29761),
            (-9, 107, 31056),
            (-10, 98, 32442),
            (-10, 87, 33961),
            (-8, 74, 33892),
            (-6, 62, 33773),
            (-4, 48, 33635),
            (-3, 37, 33611),
            (-2, 29, 33486),
            (-1, 24, 33201),
            (0, 22, 32767),
        ] {
            assert_eq!(
                heading.advance(dx, dy, 4),
                expected,
                "remaining ({dx}, {dy})"
            );
        }
        assert!(heading.aligned());
    }

    #[test]
    fn hit_from_hover_restarts_forward_flight_into_another_subcell() {
        let profile = craft();
        let mut leg = FlightLeg {
            station: Approach {
                heading: JetHeading::new(22976),
                ..Default::default()
            },
            cruise: 30,
            to_spot: 2,
            ..Default::default()
        };
        assert!(!leg.redirect_station((64, -64), 2, profile));
        assert!(leg.redirect_station((64, -64), 4, profile));
        let path = [
            (0, 0, 22976),
            (0, 0, 24071),
            (1, 1, 25158),
            (3, 4, 26250),
            (5, 9, 27379),
            (7, 14, 28545),
            (9, 21, 29761),
            (10, 30, 31056),
            (10, 41, 32442),
            (8, 54, 33961),
            (6, 66, 33892),
            (4, 80, 33773),
            (3, 91, 33635),
            (2, 99, 33611),
            (1, 104, 33486),
            (0, 106, 33201),
            (0, 128, 32767),
        ];
        for (i, (dx, dy, raw)) in path.into_iter().enumerate() {
            leg.advance_station(profile);
            assert_eq!(leg.station.sample(64, 64), (64 + dx, -64 + dy), "step {i}");
            assert_eq!(leg.station_heading().unwrap().raw(), raw, "step {i}");
            assert_eq!(leg.remaining == 0, i == path.len() - 1);
            if i == 7 {
                assert!(leg.redirect_station((64 + dx, -64 + dy), 4, profile));
                assert_eq!(leg.velocity, 10);
            }
        }
    }

    #[test]
    fn zero_speed_redirect_keeps_the_occupied_center_while_turning() {
        let mut leg = FlightLeg::default();
        let profile = JumpjetProfile {
            speed: 0,
            ..craft()
        };
        leg.station.face_from_rest(16384, 320, 192);
        for expected in [16384, 17491, 18596, 19701, 20806, 21911] {
            leg.station.turn_at_rest(profile.turn_rate);
            assert_eq!(leg.station.raw_heading(), expected);
        }
        assert!(!leg.redirect_station((0, 0), 2, profile));
        for i in 0..=13 {
            leg.station.turn_at_rest(profile.turn_rate);
            let raw = if i == 0 {
                21911
            } else {
                8315 + (13 - i) * 1045
            };
            assert_eq!(leg.station.raw_heading(), raw);
            assert_eq!((leg.velocity, leg.remaining, leg.to_spot), (0, 0, 0));
        }
    }
}
