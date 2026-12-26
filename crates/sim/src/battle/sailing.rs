//! Variable-speed drive. The path reserves the next cell, while the hull moves
//! over the track in individual simulation steps. Retargeting can change the
//! braking distance immediately, but cannot discard the current crossing.
use super::{Battle, KIND_TANK, LocomotorKind, MOBILITY_WATER, Order, drive::Bend};

const SAMPLE: i32 = 7;
const SEA_FULL: u64 = 1 << 30;
const DRIVE_FULL: u64 = 1 << 53;
// The approach floor is a 24-bit significant value in [1/4, 1/2).
const MIN_APPROACH: u64 = ((3 * (1u64 << 25) + 5) / 10) << 28;

/// Per-type sailing parameters. Preserve millionths until the drive has
/// applied its base speed to the braking rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShipRules {
    accelerates: bool,
    acceleration_ppm: u32,
    braking_ppm: u32,
    slowdown: u32,
}

impl ShipRules {
    pub fn new(accelerates: bool, acceleration_ppm: u32, braking_ppm: u32, slowdown: u32) -> Self {
        Self {
            accelerates,
            acceleration_ppm: acceleration_ppm.min(1_000_000),
            braking_ppm: braking_ppm.min(1_000_000),
            slowdown,
        }
    }
}

/// Round the speed product to 53 significant bits before dropping the
/// fractional part. Only rounding up to the next integer can affect a tick.
/// Use the spacing *below* the boundary, including at powers of two.
fn drive_payment(throttle: u64, top: u16) -> i32 {
    let product = u128::from(top) * u128::from(throttle);
    let whole = product >> 53;
    let half = if whole == 0 {
        0
    } else {
        1u128 << whole.ilog2()
    };
    ((product + half) >> 53) as i32
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Crossing,
    Handoff,
    Turning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Throttle {
    Cruise,
    Approach,
    // A cancelled route still owns its current track. The old approach
    // minimum becomes a ceiling while that last crossing is paid off.
    Coast,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Sailing {
    throttle: u64,
    limit_permille: u16,
    balance: i32,
    distance: u16,
    curve_offset: (i16, i16),
    sample: u8,
    phase: Phase,
}

impl Sailing {
    pub(super) fn underway(self) -> bool {
        self.phase == Phase::Crossing
    }

    /// Return the speed of this crossing, including a zero-speed first
    /// sample. Retained throttle at rest does not describe a moving target.
    pub(super) fn ground_speed(self, top: u16) -> Option<u16> {
        self.underway()
            .then(|| drive_payment(self.throttle, top).clamp(0, i32::from(u16::MAX)) as u16)
    }

    /// Reserving a track can precede the first positive movement payment.
    /// Once paid, even a repeated coordinate before a handoff is a drive visit.
    pub(super) fn animation_active(self) -> bool {
        self.underway() && (self.balance > 0 || self.sample != 0 || self.distance != 0)
    }

    pub(super) fn needs_update(self) -> bool {
        self.phase != Phase::Idle
    }

    fn offset(self, step: (i16, i16), bend: Option<Bend>) -> (i16, i16) {
        if bend.is_some() {
            return self.curve_offset;
        }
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

    fn pay(&mut self, rules: ShipRules, base: u16, top: u16, mode: Throttle, ground: bool) {
        let (acceleration, braking, limit, floor) = if ground {
            // Q53 preserves the successive subtractions below full speed.
            // A wide intermediate also handles modified terrain and ranks.
            let fraction = |ppm: u32, scale: u16| {
                let raw = u128::from(ppm) * u128::from(scale) * u128::from(DRIVE_FULL);
                u64::try_from((raw + 500_000) / 1_000_000).unwrap_or(u64::MAX)
            };
            let limit = u128::from(self.limit_permille) * u128::from(DRIVE_FULL) / 1000;
            (
                fraction(rules.acceleration_ppm, 1),
                fraction(rules.braking_ppm, base),
                limit as u64,
                MIN_APPROACH,
            )
        } else {
            let fraction = |ppm: u32| (u64::from(ppm) * SEA_FULL + 500_000) / 1_000_000;
            (
                fraction(rules.acceleration_ppm),
                fraction(rules.braking_ppm) * u64::from(base),
                u64::from(self.limit_permille) * SEA_FULL / 1000,
                (SEA_FULL * 3).div_ceil(10),
            )
        };
        let limit = if mode == Throttle::Coast {
            limit.min(floor)
        } else {
            limit
        };
        self.throttle = if !rules.accelerates {
            limit
        } else if mode == Throttle::Approach {
            self.throttle.saturating_sub(braking).max(floor.min(limit))
        } else if self.throttle < limit {
            (self.throttle + acceleration).min(limit)
        } else {
            self.throttle.saturating_sub(braking).max(limit)
        };
        // Crossing a cell center revisits throttle but earns no second
        // movement budget on the same tick.
        if self.phase != Phase::Handoff {
            let paid = if ground {
                drive_payment(self.throttle, top)
            } else {
                (u64::from(top) * self.throttle / SEA_FULL) as i32
            };
            self.balance = self.balance.saturating_add(paid);
        }
        self.phase = Phase::Crossing;
    }

    fn advance_line(&mut self, diagonal: bool) {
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
        if self.balance > 0
            && let Some(point) = self.sample_distance(diagonal)
        {
            self.distance += (i32::from(point - self.distance) * self.balance / SAMPLE) as u16;
        }
    }

    fn advance_bend(&mut self, bend: Bend, exiting: bool) {
        let end = bend.leg_end();
        while self.balance > SAMPLE {
            self.balance -= SAMPLE;
            self.sample += 1;
            let next = bend.offset(self.sample);
            if self.sample == end {
                if exiting {
                    let gap = i32::from(self.curve_offset.0.abs() + self.curve_offset.1.abs());
                    self.balance += (11 - gap) * SAMPLE / 11;
                }
                self.curve_offset = next;
                self.phase = Phase::Handoff;
                return;
            }
            self.curve_offset = next;
        }
        // The middle point transfers occupancy, but is not a stop. Only
        // the actual exit of the curve requires full payment.
        if self.balance > 0 && (!exiting || self.sample + 1 < end) {
            let (x, y) = bend.offset(self.sample + 1);
            let blend = |a: i16, b: i16| a + (b - a) * self.balance as i16 / SAMPLE as i16;
            self.curve_offset = (blend(self.curve_offset.0, x), blend(self.curve_offset.1, y));
        }
    }
}

impl Battle {
    pub(super) fn is_ship_drive(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.naval.ship.is_some()
            && (a.mobility == MOBILITY_WATER || self.is_ground_drive(i))
            && a.motion.kind == LocomotorKind::Drive as u8
            && a.motion.scale != 0
            && self.units[i].kind == KIND_TANK
            && a.spec.is_some_and(|s| s.speed > 0)
    }

    fn ship_step(&self, i: usize) -> (i16, i16) {
        let m = &self.agents[i].motion;
        let u = &self.units[i];
        (
            (u.x - i32::from(m.from_x)).signum() as i16,
            (u.y - i32::from(m.from_y)).signum() as i16,
        )
    }

    fn ship_in_approach(&self, i: usize, offset: (i16, i16), range: u32) -> bool {
        if range == 0 {
            return false;
        }
        let u = &self.units[i];
        let goal = match self.agents[i].order {
            Order::Move { x, y } => (x, y),
            Order::Attack { target } | Order::Repair { target } => self
                .index_of(target)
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
        let end = self
            .terrain_grid()
            .and_then(|g| g.get(goal.0, goal.1))
            .map_or(z, |cell| cell.surface_z(false, 0, 0));
        let dz = u64::from(z.abs_diff(end));
        (dx * dx).saturating_add(dy * dy).saturating_add(dz * dz) < r * r
    }

    fn ship_tick(&self, i: usize, mut sail: Sailing) -> Sailing {
        let a = &self.agents[i];
        let Some(rules) = a.naval.ship else {
            return Sailing::default();
        };
        let step = self.ship_step(i);
        let raw = a.spec.map_or(0, |s| s.speed);
        let base = (raw.min(100) * 256 / 100).min(255);
        let top = self.veteran_speed_at(i).apply_u16(base);
        let track = a.motion.track;
        let ground = self.is_ground_drive(i);
        let mode = if ground && matches!(a.order, Order::Idle) {
            Throttle::Coast
        } else if rules.accelerates
            && self.ship_in_approach(i, sail.offset(step, track.bend), rules.slowdown)
        {
            Throttle::Approach
        } else {
            Throttle::Cruise
        };
        sail.pay(rules, base, top, mode, ground);
        if let Some(bend) = track.bend {
            sail.advance_bend(bend, track.exiting());
        } else {
            sail.advance_line(step.0 != 0 && step.1 != 0);
        }
        sail
    }

    /// The controller leases the destination for one tick at a time. Speed
    /// and the remaining distance are live values, so a fixed duration for
    /// the whole crossing would become stale on a replacement order.
    pub(super) fn start_ship(&mut self, i: usize) -> u16 {
        if self.is_ground_drive(i) {
            self.consume_ground_step(i);
        }
        let mut sail = self.agents[i].motion.sail;
        let track = self.agents[i].motion.track;
        if let Some(bend) = track.bend.filter(|_| track.exiting()) {
            // Still on the same curve. Change the origin of the offsets
            // and spend the remaining balance without throttling twice.
            sail.curve_offset = bend.offset(sail.sample);
            sail.phase = Phase::Crossing;
            sail.advance_bend(bend, true);
        } else {
            sail.sample = 0;
            sail.distance = 0;
            sail.curve_offset = track.bend.map_or((0, 0), |bend| bend.offset(0));
            sail.limit_permille = self.drive_track_pace(i, 1000);
            sail = self.ship_tick(i, sail);
        }
        if let Some(bend) = track.bend {
            self.set_rolling_heading(i, bend.heading(sail.sample));
        }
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
                Sailing {
                    phase: Phase::Turning,
                    throttle: previous.throttle,
                    ..Sailing::default()
                }
            } else {
                Sailing::default()
            };
            return false;
        }
        let mut sail = self.ship_tick(i, previous);
        if let Some(bend) = self.agents[i].motion.track.bend {
            self.set_rolling_heading(i, bend.heading(sail.sample));
        }
        let a = &mut self.agents[i];
        // At rest the worker retains its final throttle, even if the player
        // cancelled the route. Only the completed track loses its credit.
        if sail.phase == Phase::Handoff
            && a.worker
            && a.mobility != MOBILITY_WATER
            && (!a.motion.track.bending() || a.motion.track.exiting())
            && (matches!(a.order, Order::Idle)
                || matches!(a.order, Order::Move { x, y } if (x, y) == (self.units[i].x, self.units[i].y)))
        {
            sail = Sailing {
                throttle: sail.throttle,
                ..Sailing::default()
            };
        }
        a.motion.sail = sail;
        a.move_cooldown = u16::from(sail.underway());
        a.motion.stride = if sail.underway() {
            a.motion.stride.saturating_add(1)
        } else {
            0
        };
        sail.underway()
    }

    /// A recall taking over an interrupted drive starts a new drive cycle.
    /// Never cut short a paid crossing or disturb a newer movement order.
    pub fn finish_worker_drive_for_recall(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let a = &mut self.agents[i];
        if a.worker && matches!(a.order, Order::Idle) && a.motion.sail.phase == Phase::Idle {
            a.motion.sail.throttle = 0;
        }
    }

    pub(super) fn ship_samples(&self, i: usize) -> Option<[(i16, i16); 2]> {
        let sail = self.agents[i].motion.sail;
        if !sail.underway() || !self.is_ship_drive(i) {
            return None;
        }
        let step = self.ship_step(i);
        let bend = self.agents[i].motion.track.bend;
        Some([
            sail.offset(step, bend),
            self.ship_tick(i, sail).offset(step, bend),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{NavalProfile, SIDE_PLAYER, TARGETS_ALL, Unit, UnitSpec};
    use crate::map::terrain::{Grid, LandKind};
    use alloc::vec;

    fn ship(facing: u8) -> Battle {
        ship_at(facing, 2)
    }

    fn ship_at(facing: u8, x: i32) -> Battle {
        let vessel = Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_TANK,
            x,
            y: 2,
            hp: 100,
        };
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
        assert!(battle.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_ALL,
                range_256: 3 * 256,
                damage: 12,
                rof: 8,
                speed: 6,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(battle.configure_naval(
            1,
            NavalProfile {
                ship: Some(ShipRules::new(true, 30_000, 2_000, 500)),
                wake_period: 8,
                naval: true,
                floats: true,
                ..NavalProfile::default()
            }
        ));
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

    fn ground_worker() -> Battle {
        ground_worker_at(2, 2)
    }

    fn ground_worker_at(x: i32, y: i32) -> Battle {
        let unit = Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_TANK,
            x,
            y,
            hp: 100,
        };
        let mut b = Battle::new(16, 16, vec![unit], vec![false; 256]);
        b.set_campaign(true);
        b.set_worker(1, true);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_ALL,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                ship: Some(ShipRules::new(true, 30_000, 2_000, 500)),
                ..NavalProfile::default()
            }
        ));
        assert!(b.configure_locomotor(1, LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 5 * 45));
        assert!(b.seed_body_yaw(1, 64));
        assert!(b.is_ship_drive(0));
        assert!(!b.fixed_ground_drive(0));
        b
    }

    #[test]
    fn the_last_crossing_retains_its_approach_speed_for_aim() {
        let mut b = ground_worker();
        b.move_to(&[1], 3, 2);
        b.tick();
        let mut samples = 0;
        for _ in 0..140 {
            let m = &b.agents[0].motion;
            if m.sail.underway() {
                assert_eq!(m.sail.ground_speed(10), Some(3));
                if m.sail.distance > 0 {
                    assert!(b.locomotion_active(1));
                }
                assert!(!m.track_clock);
                samples += 1;
            }
            b.tick();
        }
        assert!(samples > 1);
        assert_eq!(b.agents[0].motion.sail.ground_speed(10), None);
        assert!(!b.locomotion_active(1));
    }

    #[test]
    fn braking_quantizes_the_product_after_the_per_tick_subtraction() {
        let rules = ShipRules::new(true, 30_000, 2_000, 500);
        let mut s = Sailing {
            limit_permille: 1000,
            throttle: DRIVE_FULL,
            ..Sailing::default()
        };
        for expected in [9, 9, 9, 9, 9, 8, 8, 8, 8, 7] {
            s.balance = 0;
            s.pay(rules, 10, 10, Throttle::Approach, true);
            assert_eq!(s.balance, expected);
        }
        s.limit_permille = u16::MAX;
        s.balance = 0;
        s.pay(
            ShipRules::new(false, 0, 0, 0),
            255,
            u16::MAX,
            Throttle::Cruise,
            true,
        );
        assert_eq!(s.balance, 65_535_i64.pow(2).div_euclid(1000) as i32);
    }

    #[test]
    fn rolling_drive_retains_the_corridor_and_steers_across_the_reservation() {
        for detailed in [false, true] {
            let mut b = ground_worker_at(5, 2);
            if detailed {
                let mut grid = Grid::default();
                grid.resize(16, 16);
                assert!(b.bind_terrain(grid));
            }
            assert!(b.seed_body_yaw(1, 128));
            b.agents[0].motion.sail.throttle = MIN_APPROACH;
            b.move_to(&[1], 6, 7);
            let mut tick = 0;
            for (at, dx, dy) in [
                (1, 0, 4),
                (26, 0, 268),
                (43, 0, 535),
                (52, 2, 672),
                (57, 23, 743),
                (58, 29, 757),
                (59, 36, 772),
                (63, 64, 823),
                (64, 73, 838),
                (73, 157, 925),
                (86, 247, 1015),
                (87, 248, 1016),
                (88, 256, 1024),
            ] {
                while tick < at {
                    b.tick();
                    tick += 1;
                }
                let ([x, y, _], _) = b.surface_position(1).unwrap();
                assert_eq!(
                    (x - 5 * 256, y - 2 * 256),
                    (dx, dy),
                    "tick {at}, grid {detailed}"
                );
                if at == 58 {
                    assert!(b.agents[0].motion.track.exiting());
                    assert_eq!(b.agents[0].body.unwrap().yaw32, 180 * 32 + 12 * 45);
                }
            }
            assert!(!b.agents[0].motion.track.bending());
            for _ in 0..70 {
                b.tick();
            }
            assert_eq!(b.surface_position(1).unwrap().0, [6 * 256, 7 * 256, 0]);
        }
    }

    #[test]
    fn worker_display_follows_the_paid_bend_for_both_route_settings() {
        for enabled in [false, true] {
            let mut b = ground_worker_at(5, 2);
            b.set_campaign(false);
            assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (crate::battle::SIDE_ENEMY, 0)]));
            b.manage_skirmish_end();
            b.set_miner_lane_assist(enabled);
            assert_eq!(b.miner_lane_assist(), enabled);
            assert!(b.seed_body_yaw(1, 128));
            b.agents[0].motion.sail.throttle = MIN_APPROACH;
            b.move_to(&[1], 6, 7);
            let mut legs = [false; 2];
            for _ in 0..160 {
                b.tick();
                let motion = &b.agents[0].motion;
                if let Some(bend) = motion.track.bend
                    && motion.sail.underway()
                {
                    legs[usize::from(motion.track.exiting())] = true;
                    let heading = Some(bend.heading(motion.sail.sample));
                    assert_eq!(b.body_yaw32(1), heading);
                    assert_eq!(b.render_body_yaw32(1), heading);
                }
            }
            assert_eq!(legs, [true; 2]);
        }
    }

    #[test]
    fn stopped_drive_discards_queued_cells_but_completes_the_bend() {
        let mut b = ground_worker_at(5, 2);
        assert!(b.seed_body_yaw(1, 128));
        b.agents[0].motion.sail.throttle = MIN_APPROACH;
        b.move_to(&[1], 6, 7);
        for _ in 0..50 {
            b.tick();
        }
        b.stop(&[1]);
        assert!(b.agents[0].motion.track.bending());
        for _ in 0..150 {
            b.tick();
        }
        assert_eq!(b.surface_position(1).unwrap().0, [6 * 256, 6 * 256, 0]);
        assert!(!b.agents[0].motion.track.bending());
        assert!(b.order_idle(1));
    }

    #[test]
    fn replacing_a_rolling_order_finishes_the_committed_curve_only() {
        let mut b = ground_worker_at(5, 2);
        assert!(b.seed_body_yaw(1, 128));
        b.agents[0].motion.sail.throttle = MIN_APPROACH;
        b.move_to(&[1], 6, 7);
        for _ in 0..50 {
            b.tick();
        }
        assert!(b.agents[0].motion.track.bending());
        b.move_to(&[1], 10, 6);
        for _ in 0..150 {
            b.tick();
            assert_ne!(b.units[0].y, 7);
        }
        assert_eq!((b.units[0].x, b.units[0].y), (10, 6));
    }

    #[test]
    fn ground_worker_keeps_throttle_but_not_track_credit_while_working() {
        let mut b = ground_worker();
        b.move_to(&[1], 4, 2);
        for _ in 0..180 {
            b.tick();
        }
        let stopped = b.agents[0].motion.sail;
        assert_eq!(stopped.phase, Phase::Idle);
        assert_eq!(stopped.throttle, MIN_APPROACH);
        assert_eq!(stopped.balance, 0);
        assert_eq!(displacement(&b), (512, 0));
        b.move_to(&[1], 7, 2);
        b.tick();
        assert_eq!(displacement(&b), (516, 0));

        let mut interrupted = ground_worker();
        interrupted.move_to(&[1], 4, 2);
        for _ in 0..15 {
            interrupted.tick();
        }
        interrupted.stop(&[1]);
        for _ in 0..100 {
            interrupted.tick();
        }
        let coast = interrupted.agents[0].motion.sail;
        assert_eq!(coast.throttle, MIN_APPROACH);
        assert_eq!(coast.phase, Phase::Idle);
        assert_eq!(coast.balance, 0);
        assert_eq!(displacement(&interrupted), (256, 0));
    }

    #[test]
    fn recall_takes_over_after_coasting_and_restarts_from_rest() {
        let mut b = ground_worker();
        b.move_to(&[1], 4, 2);
        for _ in 0..15 {
            b.tick();
        }
        b.stop(&[1]);
        assert!(b.worker_in_transit(1));
        let throttle = b.agents[0].motion.sail.throttle;
        assert!(throttle > 0);
        b.finish_worker_drive_for_recall(1);
        assert_eq!(b.agents[0].motion.sail.throttle, throttle);
        for _ in 0..100 {
            if !b.worker_in_transit(1) {
                break;
            }
            b.tick();
        }
        assert_eq!(displacement(&b), (256, 0));
        assert_eq!(b.agents[0].motion.sail.throttle, MIN_APPROACH);
        b.finish_worker_drive_for_recall(1);
        assert_eq!(b.agents[0].motion.sail.throttle, 0);
        assert!(b.recall_worker(1, 5, 2));
        b.move_to(&[1], 7, 2);
        for x in [768, 768, 768, 769] {
            b.tick();
            assert_eq!(displacement(&b), (x, 0));
        }
    }

    #[test]
    fn cancelled_drive_accelerates_to_approach_speed_without_skipping_samples() {
        let mut b = ground_worker();
        b.move_to(&[1], 4, 2);
        for _ in 0..3 {
            b.tick();
        }
        b.stop(&[1]);
        for (step, x) in [1, 3, 6, 9, 11, 14].into_iter().enumerate() {
            b.tick();
            assert_eq!(displacement(&b), (x, 0), "coasting step {step}");
        }
        for _ in 9..62 {
            b.tick();
        }
        assert_eq!(displacement(&b), (253, 0));
        b.tick();
        assert_eq!(displacement(&b), (256, 0));
        assert!(b.order_idle(1));
    }

    #[test]
    fn worker_body_clock_counts_paid_crossings_and_turns_but_not_reservations() {
        let mut b = ground_worker();
        b.move_to(&[1], 4, 2);
        for step in 1..=117 {
            b.tick();
            let pose = b.advance_worker_animation(1, 1, 0);
            assert_eq!(pose.is_none(), (4..117).contains(&step), "drive {step}");
            let expected = u32::min(116, step).saturating_sub(3);
            assert_eq!(b.agents[0].motion.rotor_frame, expected, "drive {step}");
        }
        let stopped = b.agents[0].motion.rotor_frame;
        b.move_to(&[1], 5, 1);
        b.tick();
        assert!(!b.body_turn_idle(1));
        assert_eq!(displacement(&b), (512, 0));
        assert!(b.advance_worker_animation(1, 1, 0).is_none());
        assert_eq!(b.agents[0].motion.rotor_frame, stopped + 1);
    }

    #[test]
    fn worker_body_rates_use_the_step_that_just_ran() {
        let mut b = ground_worker();
        for (pose, expected) in [(0, 1), (2, 1), (3, 2), (5, 2)] {
            b.tick();
            assert_eq!(b.advance_worker_animation(1, 3, 2), Some(pose));
            assert_eq!(b.agents[0].motion.rotor_frame, expected);
        }
        b.move_to(&[1], 4, 2);
        // The first three visits pay zero. The drive then uses WalkRate
        // on the existing clock without restarting its phase at launch.
        for expected in [3, 3, 4, 4, 4, 5, 5] {
            b.tick();
            let _ = b.advance_worker_animation(1, 3, 2);
            assert_eq!(b.agents[0].motion.rotor_frame, expected);
        }
    }

    #[test]
    fn ground_worker_uses_the_paid_distance_without_a_second_interpolation() {
        let mut b = ground_worker();
        b.move_to(&[1], 4, 2);
        let mut tick = 0;
        for (at, x) in [
            (3, 0),
            (4, 1),
            (5, 3),
            (6, 6),
            (7, 9),
            (8, 11),
            (9, 14),
            (117, 512),
        ] {
            while tick < at {
                b.tick();
                tick += 1;
            }
            assert_eq!(displacement(&b), (x, 0), "tick {at}");
        }
    }

    #[test]
    fn water_drive_turns_without_stopping_at_the_last_axial_cell() {
        let mut b = ship_at(192, 10);
        b.move_to(&[1], 6, 1);
        let mut entered = false;
        let mut exited = false;
        for _ in 0..180 {
            b.tick();
            let track = b.agents[0].motion.track;
            entered |= track.bending() && !track.exiting();
            exited |= track.exiting();
            let ([x, y, _], _) = b.surface_position(1).unwrap();
            assert_ne!((x, y), (7 * 256, 2 * 256));
        }
        assert!(entered && exited);
        let ([x, y, _], _) = b.surface_position(1).unwrap();
        assert_eq!((x, y), (6 * 256, 256));
    }

    #[test]
    fn ship_turns_then_pays_acceleration_and_braking_on_the_live_track() {
        let mut b = ship(192);
        b.move_to(&[1], 13, 2);
        let mut tick = 0;
        for (at, x) in [
            (1, 0),
            (25, 0),
            (26, 0),
            (27, 0),
            (28, 1),
            (29, 3),
            (30, 7),
            (37, 45),
            (47, 161),
            (52, 246),
            (53, 265),
            (58, 373),
            (64, 509),
            (65, 538),
            (75, 765),
            (76, 797),
            (97, 1292),
            (140, 2301),
            (141, 2329),
            (142, 2351),
            (154, 2557),
            (160, 2622),
            (183, 2770),
            (191, 2813),
            (192, 2816),
            (200, 2816),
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
        let mut s = Sailing {
            phase: Phase::Crossing,
            limit_permille: 1000,
            ..Sailing::default()
        };
        let fixed = ShipRules::new(false, 0, 0, 0);
        s.pay(fixed, 15, 16 * 7 + 1, Throttle::Cruise, false);
        s.advance_line(true);
        assert_eq!(s.distance, 128);
        assert_eq!(s.sample, 16);
        s.pay(fixed, 15, 16 * 7, Throttle::Cruise, false);
        s.advance_line(true);
        assert_eq!((s.distance, s.balance), (256, -2));
        assert!(!s.underway());
        s.sample = 0;
        s.distance = 0;
        s.pay(fixed, 15, 15, Throttle::Cruise, false);
        s.advance_line(true);
        assert_eq!((s.distance, s.balance), (0, -2));
    }

    #[test]
    fn a_deck_launch_and_formation_use_the_hull_before_the_track_handoff() {
        let mut b = ship(32);
        b.move_to(&[1], 3, 1);
        for _ in 0..60 {
            b.tick();
            if displacement(&b).0 > 0 {
                break;
            }
        }
        let (dx, dy) = displacement(&b);
        assert!(dx > 0 && dx < 128 && dy == -dx);
        let hull = b.units[0];
        assert_eq!((hull.x, hull.y), (3, 1));
        assert!(b.place_deck_flight(Unit { id: 2, ..hull }, 1));
        assert_eq!((b.units[1].x, b.units[1].y), (2, 2));
        assert!(b.bind_sortie(2, 1));
        assert!(b.start_deck_flight(
            2,
            crate::battle::FixedWingProfile {
                attitude: Default::default(),
                speed: 12,
                turn_step32: 135,
                flight_level: 1500,
                initial_ammo: 0,
                ammo: 0,
                reload_ticks: 0,
                slowdown_distance: 500,
                attack_rate_ticks: 14,
            }
        ));
        assert_eq!(b.surface_position(2), b.surface_position(1));
        let launch = b.body_yaw32(1).unwrap();
        b.assemble_deck_flight(2);
        for _ in 0..5 {
            b.tick();
            assert_eq!(b.airfield.yaw(2), Some(launch));
        }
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
            (12, 45),
            (27, 246),
            (28, 256),
            (29, 256),
            (52, 256),
            (53, 236),
            (54, 216),
            (55, 195),
            (76, -296),
            (118, -911),
            (137, -1021),
            (138, -1024),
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
        for _ in 0..12 {
            b.tick();
        }
        b.move_to(&[1], 2, 2);
        for _ in 0..23 {
            b.tick();
        }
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
        for _ in 0..16 {
            b.tick();
        }
        b.move_to(&[1], 2, 2);
        for _ in 16..52 {
            b.tick();
            assert_eq!(displacement(&b), (1024, 0));
        }
        b.tick();
        assert_eq!(displacement(&b), (1023, 0));
    }

    fn hover_transport(facing: u8) -> Battle {
        let mut b = ship(facing);
        assert!(b.configure_locomotor(1, LocomotorKind::Hover));
        b.set_hover_suspension(120 << 16, 26214, (36_u64 << 32) - 1, 6);
        b.set_hover_travel((18_u64 << 32) - 1728, (27_u64 << 32) - 2592, 98304);
        b.tick();
        b
    }

    #[test]
    fn hover_waits_for_physical_arrival_and_steers_independently_of_hull() {
        let mut a = hover_transport(128);
        let mut b = hover_transport(0);
        a.move_to(&[1], 5, 5);
        b.move_to(&[1], 5, 5);
        let mut reserved = false;
        for _ in 0..150 {
            a.tick();
            b.tick();
            assert_eq!(displacement(&a), displacement(&b));
            let (x, y) = displacement(&a);
            if a.units[0].x == 5 && x < 3 * 256 - 32 {
                reserved = true;
                assert!(!a.script_move_settled(1));
            }
            if a.script_move_settled(1) {
                assert!(reserved);
                assert!((x - 768).abs() <= 7 && (y - 768).abs() <= 7);
                return;
            }
        }
        panic!("hovercraft did not complete its final crossing");
    }

    #[test]
    fn hover_retarget_does_not_spend_the_current_stride_twice() {
        let mut b = hover_transport(0);
        b.move_to(&[1], 9, 9);
        for _ in 0..30 {
            b.tick();
        }
        let before = displacement(&b);
        b.stop(&[1]);
        assert!(!b.script_move_settled(1));
        b.move_to(&[1], 6, 4);
        assert_eq!(before, displacement(&b));
        let mut last = before;
        for _ in 0..300 {
            b.tick();
            let now = displacement(&b);
            assert!((now.0 - last.0).abs() <= 15 && (now.1 - last.1).abs() <= 15);
            last = now;
            if b.script_move_settled(1) {
                assert_eq!((b.units[0].x, b.units[0].y), (6, 4));
                return;
            }
        }
        panic!("diverted hovercraft did not arrive");
    }
}
