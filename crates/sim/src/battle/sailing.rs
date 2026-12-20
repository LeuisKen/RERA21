//! Waterborne drive. The path reserves the next cell, while the hull moves
//! over the track in individual simulation steps. Retargeting can change the
//! braking distance immediately, but cannot discard the current crossing.
use super::{Battle, KIND_TANK, LocomotorKind, MOBILITY_WATER, Order};

const FULL: u32 = 1 << 30;
const SAMPLE: i32 = 7;
// Keep the inclusive 30% floor when converting to whole movement points.
const MIN_APPROACH: u32 = (FULL * 3).div_ceil(10);

/// Per-type sailing parameters. Rates are fractions of full throttle per
/// tick, converted once from millionths to a fixed-point representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShipRules {
    accelerates: bool,
    acceleration: u32,
    braking: u32,
    slowdown: u32,
}

impl ShipRules {
    pub fn new(accelerates: bool, acceleration_ppm: u32, braking_ppm: u32, slowdown: u32) -> Self {
        let fraction = |rate: u32| {
            ((u64::from(rate.min(1_000_000)) * u64::from(FULL) + 500_000) / 1_000_000) as u32
        };
        Self {
            accelerates,
            acceleration: fraction(acceleration_ppm),
            braking: fraction(braking_ppm),
            slowdown,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Crossing,
    Handoff,
    Turning,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Sailing {
    throttle: u64,
    limit: u64,
    balance: i32,
    distance: u16,
    sample: u8,
    phase: Phase,
}

impl Sailing {
    pub(super) fn underway(self) -> bool {
        self.phase == Phase::Crossing
    }

    pub(super) fn needs_update(self) -> bool {
        self.phase != Phase::Idle
    }

    fn offset(self, step: (i16, i16)) -> (i16, i16) {
        let lag = self.distance as i16 - 256;
        (step.0 * lag, step.1 * lag)
    }

    // The middle diagonal sample still belongs to the departing cell.
    fn sample_distance(self, diagonal: bool) -> Option<u16> {
        match (diagonal, self.sample) {
            (true, 15) => Some(127),
            (true, 0..=30) => Some((u16::from(self.sample) + 1) * 8),
            (false, 0..=22) => Some((u16::from(self.sample) + 1) * 11),
            _ => None,
        }
    }

    fn advance(&mut self, rules: ShipRules, base: u16, top: u16, slow: bool, diagonal: bool) {
        let braking = u64::from(rules.braking) * u64::from(base);
        self.throttle = if !rules.accelerates {
            self.limit
        } else if slow {
            self.throttle.saturating_sub(braking).max(u64::from(MIN_APPROACH).min(self.limit))
        } else if self.throttle < self.limit {
            (self.throttle + u64::from(rules.acceleration)).min(self.limit)
        } else {
            self.throttle.saturating_sub(braking).max(self.limit)
        };
        // Crossing a cell center revisits throttle but earns no second
        // movement budget on the same tick.
        if self.phase != Phase::Handoff {
            self.balance = self.balance.saturating_add(
                (u64::from(top) * self.throttle / u64::from(FULL)) as i32,
            );
        }
        self.phase = Phase::Crossing;
        while self.balance > SAMPLE {
            self.balance -= SAMPLE;
            let Some(point) = self.sample_distance(diagonal) else {
                let gap = i32::from(256 - self.distance) * if diagonal { 2 } else { 1 };
                self.balance += (11 - gap) * SAMPLE / 11;
                self.distance = 256;
                self.phase = Phase::Handoff;
                return;
            };
            self.distance = point;
            self.sample += 1;
        }
        // Only the untravelled part of the next interval is interpolated.
        // A terminal point requires full payment, even across a short gap.
        if self.balance > 0 && let Some(point) = self.sample_distance(diagonal) {
            self.distance += (i32::from(point - self.distance) * self.balance / SAMPLE) as u16;
        }
    }
}

impl Battle {
    pub(super) fn is_ship_drive(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.naval.ship.is_some()
            && a.mobility == MOBILITY_WATER
            && a.motion.kind == LocomotorKind::Drive as u8
            && a.motion.scale != 0
            && self.units[i].kind == KIND_TANK
            && a.spec.is_some_and(|s| s.speed > 0)
    }

    fn ship_step(&self, i: usize) -> (i16, i16) {
        let m = &self.agents[i].motion;
        let u = &self.units[i];
        ((u.x - i32::from(m.from_x)).signum() as i16, (u.y - i32::from(m.from_y)).signum() as i16)
    }

    fn ship_in_approach(&self, i: usize, offset: (i16, i16), range: u32) -> bool {
        if range == 0 {
            return false;
        }
        let u = &self.units[i];
        let goal = match self.agents[i].order {
            Order::Move { x, y } => (x, y),
            Order::Attack { target } => self.index_of(target)
                .map_or((u.x, u.y), |t| (self.units[t].x, self.units[t].y)),
            _ => (u.x, u.y),
        };
        let dx = ((i64::from(u.x) - i64::from(goal.0)) * 256 + i64::from(offset.0)).unsigned_abs();
        let dy = ((i64::from(u.y) - i64::from(goal.1)) * 256 + i64::from(offset.1)).unsigned_abs();
        let r = u64::from(range);
        if dx >= r || dy >= r {
            return false;
        }
        let z = self.floor_at_offset(i, offset).0;
        let end = self.terrain_grid().and_then(|g| g.get(goal.0, goal.1))
            .map_or(z, |cell| cell.surface_z(false, 0, 0));
        let dz = u64::from(z.abs_diff(end));
        (dx * dx).saturating_add(dy * dy).saturating_add(dz * dz) < r * r
    }

    fn ship_tick(&self, i: usize, mut sail: Sailing) -> Sailing {
        let a = &self.agents[i];
        let Some(rules) = a.naval.ship else { return Sailing::default() };
        let step = self.ship_step(i);
        let raw = a.spec.map_or(0, |s| s.speed);
        let base = (raw.min(100) * 256 / 100).min(255);
        let top = Self::scale_u16_q16(base, self.veteran_speed_q16(self.units[i].id));
        let slow = rules.accelerates && self.ship_in_approach(i, sail.offset(step), rules.slowdown);
        sail.advance(rules, base, top, slow, step.0 != 0 && step.1 != 0);
        sail
    }

    /// The controller leases the destination for one tick at a time. Speed
    /// and the remaining distance are live values, so a fixed duration for
    /// the whole crossing would become stale on a replacement order.
    pub(super) fn start_ship(&mut self, i: usize) -> u16 {
        let mut sail = self.agents[i].motion.sail;
        sail.sample = 0;
        sail.distance = 0;
        let permille = self.drive_track_pace(i, 1000);
        sail.limit = u64::from(permille) * u64::from(FULL) / 1000;
        let sail = self.ship_tick(i, sail);
        let m = &mut self.agents[i].motion;
        m.sail = sail;
        m.stride = u16::from(sail.underway());
        m.stride
    }

    /// Return true while the current crossing still owns the move. At a
    /// center let the normal path finder admit the next cell on this tick.
    pub(super) fn advance_ship(&mut self, i: usize) -> bool {
        let previous = self.agents[i].motion.sail;
        if !self.is_ship_drive(i) {
            self.agents[i].motion.sail = Sailing::default();
            return false;
        }
        if !previous.underway() {
            // A center handoff that entered a physical turn keeps the
            // engine running. Only the old track's balance is discarded.
            // A stop cancels the turn even if a new order immediately follows.
            let a = &mut self.agents[i];
            a.motion.sail = if matches!(a.order, Order::Move { .. })
                && a.body.is_some_and(|body| body.turning && !body.scripted)
            {
                Sailing { phase: Phase::Turning, throttle: previous.throttle, ..Sailing::default() }
            } else {
                Sailing::default()
            };
            return false;
        }
        let sail = self.ship_tick(i, previous);
        let a = &mut self.agents[i];
        a.motion.sail = sail;
        a.move_cooldown = u16::from(sail.underway());
        a.motion.stride = if sail.underway() { a.motion.stride.saturating_add(1) } else { 0 };
        sail.underway()
    }

    pub(super) fn ship_samples(&self, i: usize) -> Option<[(i16, i16); 2]> {
        let sail = self.agents[i].motion.sail;
        if !sail.underway() || !self.is_ship_drive(i) {
            return None;
        }
        let step = self.ship_step(i);
        Some([sail.offset(step), self.ship_tick(i, sail).offset(step)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{NavalProfile, SIDE_PLAYER, Unit, UnitSpec, TARGETS_ALL};
    use crate::map::terrain::{Grid, LandKind};
    use alloc::vec;

    fn ship(facing: u8) -> Battle {
        ship_at(facing, 2)
    }

    fn ship_at(facing: u8, x: i32) -> Battle {
        let vessel = Unit { id: 1, side: SIDE_PLAYER, kind: KIND_TANK, x, y: 2, hp: 100 };
        let mut battle = Battle::new(16, 16, vec![vessel], vec![false; 256]);
        battle.set_campaign(true);
        let mut grid = Grid::default();
        grid.resize(16, 16);
        for cell in grid.cells_mut() {
            cell.land = LandKind::Water;
            cell.z = 2;
        }
        assert!(battle.bind_terrain(grid));
        battle.set_surfaces(vec![true; 256], vec![false; 256]);
        assert!(battle.set_mobility(1, MOBILITY_WATER));
        assert!(battle.configure(1, UnitSpec {
            max_hp: 100, targets: TARGETS_ALL, range_256: 3 * 256, damage: 12, rof: 8, speed: 6,
            armor: 0, verses: [1000; 11], secondary: None,
        }));
        assert!(battle.configure_naval(1, NavalProfile {
            ship: Some(ShipRules::new(true, 30_000, 2_000, 500)), wake_period: 8,
            naval: true, floats: true, ..NavalProfile::default()
        }));
        assert!(battle.configure_locomotor(1, LocomotorKind::Drive));
        assert!(battle.configure_motion(1, 65));
        assert!(battle.configure_body_turn(1, 5 * 45));
        assert!(battle.seed_body_yaw(1, facing));
        battle
    }

    fn displacement(b: &Battle) -> (i32, i32) {
        let ([x, y, _], _) = b.surface_position(1).unwrap();
        (x - 512, y - 512)
    }

    #[test]
    fn ship_turns_then_pays_acceleration_and_braking_on_the_live_track() {
        let mut b = ship(192);
        b.move_to(&[1], 13, 2);
        let mut tick = 0;
        for (at, x) in [
            (1, 0), (25, 0), (26, 0), (27, 0), (28, 1), (29, 3), (30, 7),
            (37, 45), (47, 161), (52, 246), (53, 265), (58, 373),
            (64, 509), (65, 538), (75, 765), (76, 797), (97, 1292),
            (140, 2301), (141, 2329), (142, 2351), (154, 2557), (160, 2622),
            (183, 2770), (191, 2813), (192, 2816), (200, 2816),
        ] {
            while tick < at {
                b.tick();
                tick += 1;
                b.visit_wakes(|wake| {
                    let (pos, _) = b.surface_position(wake.from).unwrap();
                    assert_eq!(pos, wake.position);
                });
            }
            assert_eq!(displacement(&b), (x, 0), "tick {at}");
        }
        assert_eq!(b.stride_ticks(1), 0);
        assert_eq!(b.drive_offsets_256(1), None);
        assert!(matches!(b.agents[0].order, Order::Idle));
    }

    #[test]
    fn diagonal_midpoint_stays_on_departure_side_and_final_payment_can_leave_debt() {
        let mut s = Sailing { phase: Phase::Crossing, limit: u64::from(FULL), ..Sailing::default() };
        let fixed = ShipRules::new(false, 0, 0, 0);
        s.advance(fixed, 15, 16 * 7 + 1, false, true);
        assert_eq!(s.distance, 128);
        assert_eq!(s.sample, 16);
        s.advance(fixed, 15, 16 * 7, false, true);
        assert_eq!((s.distance, s.balance), (256, -2));
        assert!(!s.underway());
        s.sample = 0;
        s.distance = 0;
        s.advance(fixed, 15, 15, false, true);
        assert_eq!((s.distance, s.balance), (0, -2));
    }

    #[test]
    fn retargeting_keeps_the_physical_crossing_and_returns_on_the_water_lane() {
        let mut b = ship(64);
        b.move_to(&[1], 13, 2);
        for _ in 0..22 {
            b.tick();
        }
        let at = displacement(&b);
        assert!(at.0 > 0 && at.0 < 256);
        b.move_to(&[1], 1, 2);
        assert_eq!(displacement(&b), at);
        let mut furthest = at.0;
        for _ in 0..200 {
            let before = displacement(&b);
            b.tick();
            let now = displacement(&b);
            assert_eq!(now.1, 0);
            assert!((now.0 - before.0).abs() <= 34);
            furthest = furthest.max(now.0);
        }
        assert_eq!(furthest, 256);
        assert_eq!(displacement(&b), (-256, 0));
    }

    #[test]
    fn rolling_reversal_preserves_throttle_but_leaves_the_paid_samples_behind() {
        let mut b = ship_at(64, 6);
        b.move_to(&[1], 11, 2);
        let mut elapsed = 0;
        for (at, x) in [
            (12, 45), (27, 246), (28, 256), (29, 256), (52, 256),
            (53, 236), (54, 216), (55, 195), (76, -296), (118, -911),
            (137, -1021), (138, -1024),
        ] {
            while elapsed < at {
                b.tick();
                elapsed += 1;
            }
            assert_eq!(displacement(&b), (1024 + x, 0), "step {at}");
            if at == 12 {
                b.move_to(&[1], 2, 2);
            }
        }
        assert!(b.order_idle(1));
    }

    #[test]
    fn stopping_during_a_rolling_turn_cancels_the_retained_speed() {
        let mut b = ship_at(64, 6);
        b.move_to(&[1], 11, 2);
        for _ in 0..12 { b.tick(); }
        b.move_to(&[1], 2, 2);
        for _ in 0..23 { b.tick(); }
        let sail = b.agents[0].motion.sail;
        assert_eq!(sail.phase, Phase::Turning);
        assert!(sail.throttle > 0);
        assert_eq!(sail.balance, 0);
        b.script_stop(SIDE_PLAYER, &[1]);
        b.move_to(&[1], 11, 2);
        b.tick();
        assert_eq!(b.agents[0].motion.sail.throttle, 0);
        assert_eq!(displacement(&b), (1280, 0));
    }

    #[test]
    fn retargeting_before_launch_finishes_both_turns_without_gaining_speed() {
        let mut b = ship_at(192, 6);
        b.move_to(&[1], 11, 2);
        for _ in 0..16 { b.tick(); }
        b.move_to(&[1], 2, 2);
        for _ in 16..52 {
            b.tick();
            assert_eq!(displacement(&b), (1024, 0));
        }
        b.tick();
        assert_eq!(displacement(&b), (1023, 0));
    }
}
