//! Passive target searches, guard mission visits, and weapon readiness use
//! separate simulation clocks. None of these timers rate-limit player orders.
use super::super::engineers::Errand;
use super::super::jumpjet::FlightContact;
use super::super::{Battle, KIND_BASE, Order, chebyshev};
use crate::time::scenario::ScenarioRng;

const INITIAL_DELAY: u32 = 45;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Duty {
    Guard,
    PlacedMiner,
    Move,
    Attack,
    Stopping,
    Assigned,
}

/// A sentry keeps its guard rate when a different mission takes over.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::battle) struct GroundGuard {
    rate: u32,
    duty: Duty,
    watch: Watch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Watch {
    Local,
    Area((i32, i32)),
    Sticky,
}

impl GroundGuard {
    pub(in crate::battle) fn new(rate: u32) -> Self {
        Self {
            rate,
            duty: Duty::Guard,
            watch: Watch::Local,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FootAttack {
    Inactive,
    Committed,
    /// The damage response lost its target before the inherited mission visit.
    ReplyEnding,
    /// Guard takes over after this visit's passive acquisition phase.
    GuardQueued,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::battle) struct PassiveScan {
    pub(super) next: u32,
    pub(in crate::battle) visit: u32,
    pending: u32,
    pub(in crate::battle) flight: FlightContact,
    /// A weapon contact never takes the place of a navigation order.
    opportunity: u32,
    /// A committed foot Attack owns the visit timer even after losing its target.
    foot_attack: FootAttack,
    /// A sentry answering a hit inherits Guard's pending mission visit.
    drive_response: bool,
    pub(in crate::battle) fire_at: u32,
    pub(in crate::battle) firing_at_id: u32,
    /// Bound only for an ordinary ground infantry firing action.
    pub(in crate::battle) discharge_slot: Option<u8>,
    /// Why an engineer with a building to visit is walking there.
    pub(in crate::battle) errand: Errand,
    /// The current action stage already had its eligibility check this tick.
    pub(in crate::battle) visited_release: bool,
}

impl PassiveScan {
    pub(in crate::battle) fn new(born: u32) -> Self {
        let first = born.saturating_add(1);
        Self {
            next: first.saturating_add(INITIAL_DELAY),
            visit: first,
            pending: 0,
            flight: FlightContact::None,
            opportunity: 0,
            foot_attack: FootAttack::Inactive,
            drive_response: false,
            fire_at: 0,
            firing_at_id: 0,
            discharge_slot: None,
            errand: Errand::Ordered,
            visited_release: false,
        }
    }

    /// Losing allegiance replaces both the current and any pending contact.
    pub(in crate::battle) fn retarget(&mut self, now: u32) {
        self.ordered();
        self.foot_attack = FootAttack::Inactive;
        self.next = now;
        self.visit = now;
    }

    pub(in crate::battle) fn clear_opportunity(&mut self) {
        self.opportunity = 0;
    }

    pub(in crate::battle) fn ordered(&mut self) {
        if self.foot_attack == FootAttack::ReplyEnding {
            self.foot_attack = FootAttack::Inactive;
        }
        self.pending = 0;
        self.flight = FlightContact::None;
        self.opportunity = 0;
        self.drive_response = false;
        self.fire_at = 0;
        self.firing_at_id = 0;
        self.discharge_slot = None;
    }

    pub(in crate::battle) fn lost(&mut self, now: u32, rng: &mut ScenarioRng) {
        // Losing the object shortens a long wait. An imminent or overdue
        // search keeps its deadline and consumes no random value.
        if self.next.saturating_sub(now) > 10 {
            self.next = now.saturating_add(rng.range(4..=8));
        }
        let reply = self.drive_response;
        self.ordered();
        if reply {
            self.foot_attack = FootAttack::ReplyEnding;
        }
    }

    pub(in crate::battle) fn schedule(&mut self, tick: u32, delay: u16, rng: &mut ScenarioRng) {
        let interval = u32::from(delay) + rng.range(0..=2);
        self.next = tick.saturating_add(interval.max(1));
    }

    pub(in crate::battle) fn tracking(&self, order: Order) -> Option<u32> {
        match order {
            Order::Attack { target } | Order::Guard { target } => Some(target),
            Order::Idle | Order::Move { .. } if self.pending != 0 => Some(self.pending),
            Order::Idle | Order::Move { .. } if self.opportunity != 0 => Some(self.opportunity),
            _ => None,
        }
    }
}

impl Battle {
    /// The orders and positions can agree while the next search or dive
    /// differs. Visit in roster order and include only logical state.
    pub(in crate::battle) fn stamp_mission_visits(&self, state: &mut super::super::SyncStamp) {
        for (i, a) in self.agents.iter().enumerate() {
            let scan = &a.scan;
            state.word(u32::from(a.commissioned));
            if a.stance.is_some() {
                state.word(u32::from(self.landing_for_deploy(i)));
                state.word(u32::from(self.is_braced(i)));
            }
            state.word(scan.next);
            state.word(scan.visit);
            state.word(scan.pending);
            if scan.flight != FlightContact::None {
                state.word(u32::from(matches!(scan.flight, FlightContact::Approach(_))));
                state.optional(scan.flight.target());
            }
            state.word(scan.opportunity);
            state.word(scan.foot_attack as u32);
            state.word(u32::from(scan.drive_response));
            if a.wing_slots != 0 {
                state.word(a.wing_command as u32);
            }
            state.word(scan.fire_at);
            state.word(scan.firing_at_id);
            state.optional(scan.discharge_slot.map(u32::from));
            state.word(scan.errand as u32);
            if let Some(g) = a.ground_guard {
                state.word(1);
                state.word(g.rate);
                state.word(g.duty as u32);
                match g.watch {
                    Watch::Local => state.word(0),
                    Watch::Area(post) => {
                        state.word(1);
                        state.point(post);
                    }
                    Watch::Sticky => state.word(2),
                }
            } else {
                state.word(0);
            }
            let cloak = self.abilities.rows[i].cloak;
            state.word(u32::from(cloak.enabled));
            state.word(u32::from(cloak.active));
            state.word(cloak.cooldown.into());
            let n = &a.naval;
            state.word(u32::from(n.underwater));
            state.word(n.dive_cd.into());
            state.word(n.surfacing.into());
            state.word(n.diving.into());
            state.word(n.dive_bits.into());
        }
    }

    /// Resolve target expiry before rolling any effects for this casualty.
    /// Build once per damage phase and reuse the allocation. Stable ids
    /// survive roster compaction and spawning.
    pub(in crate::battle) fn expire_combat_target(&mut self, target: u32) {
        if self.targeting_delay == 0 {
            return;
        }
        if !self.target_watch_ready {
            self.target_watch.clear();
            for (unit, a) in self.units.iter().zip(&self.agents) {
                if unit.hp > 0
                    && let Some(id) = a.scan.tracking(a.order)
                {
                    self.target_watch.push((id, unit.id));
                }
            }
            self.target_watch.sort_unstable();
            self.target_watch_ready = true;
        }
        let start = self.target_watch.partition_point(|&(id, _)| id < target);
        for &(id, observer) in &self.target_watch[start..] {
            if id != target {
                break;
            }
            let Some(i) = self.index_of(observer) else {
                continue;
            };
            let a = &mut self.agents[i];
            if self.units[i].hp > 0 && a.scan.tracking(a.order) == Some(target) {
                // Only a dedicated combat order ends with the target.
                if matches!(a.order, Order::Attack { .. } | Order::Guard { .. }) {
                    a.order = Order::Idle;
                }
                a.scan.lost(self.tick, &mut self.scenario_rng);
            }
        }
    }

    pub fn scenario_ground_guard(&mut self, id: u32, rate: u32) {
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].kind != KIND_BASE && self.agents[i].mobility != super::super::MOBILITY_FLY
        {
            self.agents[i].ground_guard = Some(GroundGuard::new(rate));
        }
    }

    pub fn scenario_area_guard(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].kind != KIND_BASE && self.agents[i].mobility != super::super::MOBILITY_FLY
        {
            self.begin_area_watch(i, self.tick.saturating_add(1));
        }
    }

    /// Guard the area around `post`, starting with the way there.
    pub(in crate::battle) fn scenario_area_guard_at(&mut self, id: u32, post: (i32, i32)) {
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].kind != KIND_BASE && self.agents[i].mobility != super::super::MOBILITY_FLY
        {
            self.watch_area(i, post, self.tick.saturating_add(1));
        }
    }

    pub(super) fn begin_area_watch(&mut self, i: usize, visit: u32) {
        self.watch_area(i, (self.units[i].x, self.units[i].y), visit);
    }

    fn watch_area(&mut self, i: usize, post: (i32, i32), visit: u32) {
        let a = &mut self.agents[i];
        a.ground_guard = Some(GroundGuard {
            watch: Watch::Area(post),
            ..GroundGuard::new(self.area_guard_ticks)
        });
        a.scan.visit = visit;
        self.set_sentry_post(i, Some(post));
    }

    pub(in crate::battle) fn is_area_watch(&self, i: usize) -> bool {
        self.agents[i]
            .ground_guard
            .is_some_and(|g| matches!(g.watch, Watch::Area(_)))
    }

    pub(in crate::battle) fn is_sticky_watch(&self, i: usize) -> bool {
        self.agents[i]
            .ground_guard
            .is_some_and(|g| g.watch == Watch::Sticky)
    }

    pub fn scenario_sticky(&mut self, id: u32) {
        self.scenario_watch(id, Watch::Sticky, self.sticky_ticks);
    }

    fn scenario_watch(&mut self, id: u32, watch: Watch, rate: u32) {
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].kind == KIND_BASE || self.agents[i].mobility == super::super::MOBILITY_FLY
        {
            return;
        }
        let a = &mut self.agents[i];
        if a.ground_guard.is_none_or(|guard| guard.watch != watch) {
            a.ground_guard = Some(GroundGuard {
                watch,
                ..GroundGuard::new(rate)
            });
            a.scan.visit = self.tick.saturating_add(1);
            self.set_sentry_post(i, None);
        }
    }

    pub(in crate::battle) fn leave_sentry_post(&mut self, i: usize) {
        if let Some(guard) = &mut self.agents[i].ground_guard
            && guard.watch != Watch::Local
        {
            *guard = GroundGuard::new(self.infantry_guard_ticks.unwrap_or(guard.rate));
            self.set_sentry_post(i, None);
        }
    }

    /// Begin a new Guard mission on an interrupted worker. Its first visit
    /// belongs to the next mission pass, never the command handler.
    pub fn start_worker_guard(&mut self, id: u32, rate: u32) {
        let Some(i) = self.index_of(id) else { return };
        let a = &mut self.agents[i];
        if a.worker && self.units[i].hp > 0 && matches!(a.order, Order::Idle) {
            a.ground_guard = Some(GroundGuard::new(rate));
            a.scan.visit = self.tick.saturating_add(1);
        }
    }

    /// Acquiring a target or moving aside after a hit is still part of Guard.
    /// An explicit route, even to the very same cell, belongs to Move.
    fn worker_guard_order(&self, i: usize) -> bool {
        let a = &self.agents[i];
        matches!(a.order, Order::Idle | Order::Guard { .. })
            || (matches!(a.order, Order::Move { .. })
                && a.maneuver == super::super::maneuvers::Maneuver::GuardMove)
    }

    /// A stationary miner keeps its placed guard clock until a field mission
    /// takes over. Workers never use a passive target scan to drive that clock.
    pub fn visit_worker_guard(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let agent = &self.agents[i];
        if agent.worker && self.units[i].hp > 0 && self.worker_guard_order(i) {
            self.visit_ground_guard(i);
        }
    }

    /// A placed ore truck is a sentry until its own Guard visit can hand
    /// control to Harvest. Check the dock roster only on a due computer visit.
    /// No random choice belongs to the economic preparation pass.
    pub fn prepare_placed_miner_guard(
        &mut self,
        id: u32,
        owns_dock: impl FnOnce(&Self) -> bool,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let a = &self.agents[i];
        if !a.worker
            || self.units[i].hp <= 0
            || !self.worker_guard_order(i)
            || a.sleeping
            || a.hunting
            || a.ground_guard.is_none()
            || a.scan.visit > self.tick.saturating_add(1)
            || self.guard_unavailable(i)
        {
            return false;
        }
        if self.computer_controlled(i) && owns_dock(self) {
            return true;
        }
        if let Some(guard) = self.agents[i].ground_guard.as_mut() {
            guard.duty = Duty::PlacedMiner;
        }
        false
    }

    /// The object pass preserves the map order relative to other guards.
    /// All other worker missions remain owned by the economy dispatcher.
    pub(in crate::battle) fn visit_placed_miner_guard(&mut self, i: usize) {
        let a = &mut self.agents[i];
        let Some(guard) = &mut a.ground_guard else {
            return;
        };
        if guard.duty != Duty::PlacedMiner {
            return;
        }
        guard.duty = Duty::Guard;
        if self.worker_guard_order(i) {
            self.visit_ground_guard(i);
        }
    }

    pub fn set_infantry_attack_ticks(&mut self, ticks: u32) {
        self.infantry_attack_ticks = Some(ticks);
    }

    /// A direct reply changes the mission immediately without rescheduling
    /// its first visit. Hold and passive contacts stay on Guard instead.
    pub(in crate::battle) fn begin_counterattack(&mut self, ui: usize, target: u32) {
        let drive = self.is_ground_drive(ui);
        let a = &mut self.agents[ui];
        a.scan.drive_response = drive && !a.worker && a.ground_guard.is_some();
        a.order = Order::Attack { target };
    }

    /// A responder can lose its target inside the hit's own callbacks.
    /// It still owes one Attack visit, but has no target to pursue.
    pub(in crate::battle) fn finish_counterattack_at_visit(&mut self, ui: usize) {
        let a = &mut self.agents[ui];
        a.scan.foot_attack = FootAttack::ReplyEnding;
        a.scan.drive_response = false;
    }

    pub fn configure_close_range(&mut self, id: u32, enabled: bool) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        self.agents[i].close_range = enabled;
        true
    }

    /// Attack runs before the next spot reservation. Stop and target loss
    /// interrupt the weapon immediately, but the mission exits at its deadline.
    #[inline]
    pub(in crate::battle) fn visit_foot_attack_mission(&mut self, ui: usize) {
        let a = &self.agents[ui];
        // Hunt can hold an Attack target. Its search and mission interval
        // belong together at the hunter's turn, even for a walking firer.
        if a.hunting && self.timed_ground_hunter(ui) {
            self.agents[ui].scan.foot_attack = FootAttack::Inactive;
            return;
        }
        if let Order::Attack { target } = a.order {
            if self.tick >= a.scan.visit && self.units[ui].hp > 0 && self.is_walking_infantry(ui) {
                self.visit_walking_attack(ui, target);
            }
        } else if matches!(
            a.scan.foot_attack,
            FootAttack::Committed | FootAttack::ReplyEnding
        ) {
            // A new mission owns its own clock. Only an empty Attack goes
            // through the ordinary exit before a sentry can resume Guard.
            let empty = a.order == Order::Idle
                && !a.sleeping
                && !a.hunting
                && self.units[ui].hp > 0
                && (a.scan.foot_attack == FootAttack::ReplyEnding || self.is_walking_infantry(ui));
            if empty && self.tick < a.scan.visit {
                return;
            }
            if empty && let Some(period) = self.infantry_attack_ticks {
                // The outgoing mission still owns this step. Preserve even
                // an overdue search until the first Guard visit.
                let _ = self.next_mission_interval(period);
                let scan = &mut self.agents[ui].scan;
                scan.foot_attack = FootAttack::GuardQueued;
                scan.visit = self.tick.saturating_add(1);
            } else {
                self.agents[ui].scan.foot_attack = FootAttack::Inactive;
            }
        } else if a.scan.foot_attack == FootAttack::GuardQueued
            && (self.tick >= a.scan.visit || a.order != Order::Idle)
        {
            self.agents[ui].scan.foot_attack = FootAttack::Inactive;
        }
    }

    fn visit_walking_attack(&mut self, ui: usize, target: u32) {
        let Some(ti) = self.index_of(target) else {
            return;
        };
        if self.units[ti].hp <= 0 {
            return;
        }
        let sabotage = self.c4_pair(ui, ti);
        let period = if sabotage {
            // After planting, the old deadline controls whether to advance
            // inside or scatter. Scatter chooses its direction before rearming.
            if self.agents[ui].maneuver == super::super::maneuvers::Maneuver::C4Planted {
                return;
            }
            self.sabotage_ticks
        } else if let Some(period) = self.infantry_attack_ticks {
            period
        } else {
            return;
        };
        let mut delay = period.saturating_add(self.scenario_rng.range(0..=2));
        let agent = &self.agents[ui];
        if !sabotage
            && (agent.close_range
                || agent
                    .spec
                    .is_some_and(|s| s.targets != 0 && s.range_256 <= 2 * 256))
        {
            // Use the pre-stride positions and the centre of a foundation,
            // without the range bonus for shooting at its nearer edge.
            let distance = self.vehicle_reach(ui, ti);
            if distance.within_horizontal(3 * 256) && !distance.within_horizontal(256 * 11 / 10) {
                delay /= 2;
            }
        }
        self.agents[ui].scan.foot_attack =
            if sabotage || self.is_braced(ui) || self.changing_deployment(ui) {
                FootAttack::Inactive
            } else {
                FootAttack::Committed
            };
        self.agents[ui].scan.visit = self.tick.saturating_add(delay.max(1));
    }

    pub fn set_ground_move_ticks(&mut self, ticks: u32) {
        self.ground_move_ticks = Some(ticks);
    }

    fn finishing_drive(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.move_cooldown > 0
            && a.order == Order::Idle
            && a.maneuver == super::super::maneuvers::Maneuver::None
            && a.ground_guard.is_some_and(|g| g.duty == Duty::Move)
            && self.is_ground_drive(i)
    }

    /// Reserving the last cell clears the navigation order before the
    /// body arrives. The entry mission still owns the walker during that
    /// stride, just as Attack owns it until Guard actually takes over.
    pub(in crate::battle) fn guard_unavailable(&self, ui: usize) -> bool {
        let a = &self.agents[ui];
        a.motion.descent.is_some()
            || a.ingress_visit != 0
            || a.scan.foot_attack != FootAttack::Inactive
    }

    pub(in crate::battle) fn stop_drive_mission(&mut self, i: usize) {
        if let Some(g) = self.agents[i].ground_guard.as_mut()
            && matches!(g.duty, Duty::Move | Duty::Attack)
        {
            g.duty = Duty::Stopping;
        }
    }

    /// A map unit can leave Sleep on a direct order without ever having
    /// held a Guard mission. Give it the same mission clock as a sentry.
    pub(in crate::battle) fn admit_drive_order(&mut self, i: usize) {
        let a = &self.agents[i];
        if a.ground_guard.is_some()
            || a.sleeping
            || a.hunting
            || a.worker
            || !matches!(
                a.order,
                Order::Attack { .. } | Order::AttackGround { .. } | Order::Move { .. }
            )
        {
            return;
        }
        if let Some(rate) = self.infantry_guard_ticks
            && (self.is_ground_drive(i) || self.is_ship_drive(i))
        {
            self.agents[i].ground_guard = Some(GroundGuard::new(rate));
        }
    }

    pub(in crate::battle) fn visit_ground_guard(&mut self, i: usize) {
        self.visit_ground_guard_with_sight(i, &|_, _, _| true);
    }

    pub(in crate::battle) fn visit_ground_guard_with_sight(
        &mut self,
        i: usize,
        explored: &dyn Fn(u8, i32, i32) -> bool,
    ) {
        if self.guard_unavailable(i) {
            return;
        }
        use super::super::maneuvers::Maneuver;
        let drive = self.is_ground_drive(i) || self.is_ship_drive(i);
        let finishing = self.finishing_drive(i);
        let teleport = self.is_chrono_infantry(i);
        let foot = teleport || self.is_walking_infantry(i);
        let a = &mut self.agents[i];
        let Some(guard) = &mut a.ground_guard else {
            return;
        };
        // The walking mission visits next to its own spot reservation.
        // Keep the guard profile for the first update after arrival.
        if (teleport || a.maneuver == Maneuver::WalkMove) && matches!(a.order, Order::Move { .. }) {
            return;
        }
        let rate = guard.rate;
        let watch = guard.watch;
        // A sentry answering incoming fire retains the outstanding mission
        // deadline. Subsequent Attack visits are independent of rearming.
        // Check this before assigning a new Move or scripted drive deadline.
        let attacking = matches!(a.order, Order::Attack { .. });
        a.scan.drive_response &= drive && attacking;
        if (a.scan.drive_response
            || (attacking
                && self.units[i].kind == super::super::KIND_INFANTRY
                && a.motion.jet != 0
                && a.mobility == super::super::MOBILITY_FLY))
            && let Some(attack) = self.infantry_attack_ticks
        {
            if !a.sleeping && !a.hunting && self.tick >= a.scan.visit {
                let delay = attack.saturating_add(self.scenario_rng.range(0..=2)).max(1);
                a.scan.visit = self.tick.saturating_add(delay);
            }
            return;
        }
        if drive && let Some(move_ticks) = self.ground_move_ticks {
            // A drive reserves its final cell before the last stride ends.
            // Clearing an obstruction is part of Guard, even while driving.
            let duty = match (a.order, a.maneuver) {
                (Order::Attack { .. } | Order::AttackGround { .. }, Maneuver::None) => Duty::Attack,
                (Order::Move { .. }, Maneuver::None) => Duty::Move,
                (Order::Idle, _) if finishing => Duty::Move,
                (Order::Move { .. }, Maneuver::GuardMove)
                | (Order::Idle | Order::Guard { .. }, _) => Duty::Guard,
                _ => Duty::Assigned,
            };
            if guard.duty != duty {
                let accepting_guard = guard.duty == Duty::Stopping && duty == Duty::Guard;
                guard.duty = duty;
                a.scan.visit = self.tick;
                // Stop admits Guard on the current dispatch. Its first
                // mission visit follows admission, independently of reload.
                if accepting_guard
                    || (duty == Duty::Attack
                        && a.wing_command == super::super::sorties::WingCommand::Admitted)
                {
                    return;
                }
            }
            if duty != Duty::Guard {
                // Attack mission visits are independent of weapon reload,
                // even when another object carries out the attack. Changing
                // the target of a running Attack keeps its current deadline.
                let period = match duty {
                    Duty::Attack => self.infantry_attack_ticks,
                    Duty::Move => Some(move_ticks),
                    _ => None,
                };
                if let Some(period) = period
                    && !a.sleeping
                    && !a.hunting
                    && self.tick >= a.scan.visit
                {
                    let delay = self.next_mission_interval(period);
                    self.agents[i].scan.visit = self.tick.saturating_add(delay);
                }
                return;
            }
        } else if guard.duty != Duty::Guard {
            guard.duty = Duty::Guard;
            a.scan.visit = self.tick;
        }
        if !matches!(a.order, Order::Idle | Order::Guard { .. })
            && a.maneuver != Maneuver::GuardMove
        {
            // A foot order borrows the mission timer, not the unit's
            // guard profile. After stop or target loss the next search uses
            // its existing deadline, independently of weapon reload.
            if !foot {
                a.ground_guard = None;
            }
            return;
        }
        if !a.sleeping && !a.hunting && self.tick >= a.scan.visit {
            let cooldown = a.cooldown;
            // A deployed sentry checks its current gun on the mission clock.
            // The ordinary acquisition timer keeps running independently.
            if self.is_braced(i) && self.foot_deployment(i).is_some() {
                if !self.agents[i].no_passive || !self.refuses_passive_acquire(i) {
                    self.refresh_guard_contact(i);
                }
                let delay = self.next_mission_interval(rate);
                self.agents[i].scan.visit = self.tick.saturating_add(delay);
                return;
            }
            if let Watch::Area(post) = watch {
                self.visit_area_watch(i, post, rate, explored);
                return;
            }
            // A foot sentry makes its idle decision before the Guard timer
            // is rearmed. Parked jumpjets have a separate mission dispatcher.
            if self.foot_sentry(i) {
                self.visit_sentry_idle(i);
            }
            let delay = if cooldown > 0 {
                u32::from(cooldown)
            } else {
                self.next_mission_interval(rate)
            };
            self.agents[i].scan.visit = self.tick.saturating_add(delay);
            self.visit_guard_disguise(i);
        }
    }

    pub fn set_passive_search(&mut self, delay: u16, guard: Option<u32>) {
        self.targeting_delay = delay;
        self.guard_aa_ticks = guard;
    }

    /// A tower's Guard visit is a separate mission from firing at a contact.
    /// Keep only due ids, since boarded units can leave the roster before then.
    pub(in crate::battle) fn schedule_building_visit(&mut self, ui: usize) -> bool {
        if self.units[ui].kind != KIND_BASE
            || self.guard_aa_ticks.is_none()
            || self.targeting_delay == 0
        {
            return false;
        }
        let scan = self.agents[ui].scan;
        if self.tick >= scan.visit || self.tick >= scan.next {
            self.building_visits.push(self.units[ui].id);
        }
        true
    }

    /// Mobile weapons have rearmed, but no projectiles have been visited.
    /// The building may switch to attack here. It first aims on its next visit.
    pub(in crate::battle) fn visit_building_guards(&mut self) {
        let mut indexed = false;
        for entry in 0..self.building_visits.len() {
            let Some(ui) = self.index_of(self.building_visits[entry]) else {
                continue;
            };
            let unit = self.units[ui];
            let agent = &self.agents[ui];
            if unit.hp <= 0 || agent.sleeping || !matches!(agent.order, Order::Idle) {
                continue;
            }
            if !self.has_weapon(ui) {
                self.visit_unarmed_building_guard(ui);
                continue;
            }
            if !indexed && self.tick >= agent.scan.next {
                self.prepare_targeting_index();
                indexed = true;
            }
            if let Some(target) = self.passive_target(ui) {
                self.agents[ui].order = if self.campaign && unit.side == super::super::SIDE_ENEMY {
                    Order::Attack { target }
                } else {
                    Order::Guard { target }
                };
            }
        }
        if indexed {
            self.invalidate_targeting_index();
        }
        self.building_visits.clear();
    }

    /// The acquisition radius limits new picks. A target already held can
    /// stay engaged across reloads and turns while it remains in weapon range.
    fn passive_contact_valid(&self, ui: usize, id: u32) -> bool {
        let Some(ti) = self.index_of(id) else {
            return false;
        };
        let (a, t) = (self.units[ui], self.units[ti]);
        if self.mends(ui) {
            return self.mends_from_here(ui, ti);
        }
        t.hp > 0
            && (self.answers_fire(ui, ti)
                || (self.combat_may_target(ui, ti) && self.acquisition_candidate(ui, ti)))
            && self.tracked_target_visible(ui, ti)
            && self.can_engage_target(ui, ti)
            // Reloading masks a range failure on a guard's contact check.
            // Actual fire still has a separate weapon-range gate.
            && ((self.is_ground_drive(ui) && self.agents[ui].cooldown != 0)
                || self.in_attack_range(ui, ti, chebyshev(a.x, a.y, t.x, t.y)))
    }

    /// Workers keep their harvest job, and a moving gun keeps its destination.
    /// The weapon uses the normal search deadline, detection and reload gates.
    pub(in crate::battle) fn visit_opportunity(&mut self, ui: usize) {
        let agent = &self.agents[ui];
        let eligible = agent.opportunity_fire
            && !agent.sleeping
            && !agent.hunting
            && !agent.special.engineer
            && self.units[ui].kind != KIND_BASE
            && !self.refuses_passive_acquire(ui)
            && !self.factory_delivering(ui)
            && !self.chrono_frozen(ui)
            && (matches!(agent.order, Order::Move { .. })
                || (agent.order == Order::Idle
                    && (agent.worker || agent.move_cooldown != 0 || agent.scan.opportunity != 0)));
        if !eligible || !self.has_weapon(ui) {
            self.agents[ui].scan.opportunity = 0;
            return;
        }
        let old = agent.scan.opportunity;
        let keep = old != 0 && self.passive_contact_valid(ui, old);
        let due = self.tick >= agent.scan.next;
        if !keep && old != 0 {
            self.agents[ui].scan.opportunity = 0;
        }
        if !due {
            return;
        }
        self.agents[ui]
            .scan
            .schedule(self.tick, self.targeting_delay, &mut self.scenario_rng);
        if !keep {
            let id = self.nearest_hostile_in_weapon_range(ui).unwrap_or(0);
            self.agents[ui].scan.opportunity = id;
        }
    }

    pub(in crate::battle) fn weapon_order(&self, ui: usize) -> Order {
        let a = &self.agents[ui];
        if let Some(target) = self.arrival_fire_target(ui) {
            return Order::Guard { target };
        }
        match a.order {
            Order::Idle | Order::Move { .. } if a.opportunity_fire && a.scan.opportunity != 0 => {
                Order::Guard {
                    target: a.scan.opportunity,
                }
            }
            order => order,
        }
    }

    pub(in crate::battle) fn release_weapon_contact(&mut self, ui: usize) {
        if self.arrival_fire_target(ui).is_some() {
            let scan = &mut self.agents[ui].scan;
            scan.flight = scan.flight.lost();
            return;
        }
        let a = &mut self.agents[ui];
        if a.scan.opportunity != 0 && matches!(a.order, Order::Idle | Order::Move { .. }) {
            a.scan.opportunity = 0;
        } else {
            a.order = Order::Idle;
        }
    }

    /// Mobile guard visits and their searches precede building visits.
    /// An active building attack, a direct order or a flight mission owns
    /// its own target and does not refresh the passive guard clock.
    pub(in crate::battle) fn visit_mobile_search(&mut self, ui: usize) {
        if self.guard_unavailable(ui) {
            return;
        }
        if self.agents[ui].special.engineer {
            self.visit_engineer_search(ui);
            return;
        }
        if self.agents[ui].motion.jet != 0 {
            if self.changing_deployment(ui) {
                return;
            }
            // On deployment the gun resumes Guard with its assigned target.
            // An overdue passive search precedes the first full reload.
            if self.just_deployed(ui)
                && let Order::Attack { target } = self.agents[ui].order
            {
                self.agents[ui].order = Order::Guard { target };
            }
        }
        // During a guard pivot a contact belongs to the weapon. Once the
        // crossing owns the route it can finish independently of Guard.
        let a = &self.agents[ui];
        if a.scan.pending != 0
            && self.units[ui].kind != KIND_BASE
            && self.is_ship_drive(ui)
            && (a.motion.sail.underway() || !matches!(a.order, Order::Move { .. }))
        {
            let target = core::mem::take(&mut self.agents[ui].scan.pending);
            if (self.agents[ui].maneuver == super::super::maneuvers::Maneuver::GuardMove
                || self.agents[ui].order == Order::Idle)
                && self.passive_contact_valid(ui, target)
            {
                self.agents[ui].order = Order::Guard { target };
            }
        }
        let a = &self.agents[ui];
        if self.targeting_delay == 0
            || self.tick < a.scan.next
            || self.finishing_drive(ui)
            || self.units[ui].kind == KIND_BASE
            || a.sleeping
            || a.hunting
            || matches!(
                a.maneuver,
                super::super::maneuvers::Maneuver::Advance { .. }
            )
        {
            return;
        }
        let guard_move = a.maneuver == super::super::maneuvers::Maneuver::GuardMove
            && matches!(a.order, Order::Move { .. })
            && a.ground_guard.is_some()
            && !a.opportunity_fire;
        if !guard_move
            && !matches!(a.order, Order::Guard { .. })
            && !(a.order == Order::Idle && (a.motion.parked_guard || a.ground_guard.is_some()))
        {
            return;
        }
        if (!self.has_weapon(ui) && !self.mends(ui))
            || (a.no_passive && self.refuses_passive_acquire(ui))
            || (a.special.capacity > 0 && !self.control_can_auto_acquire(ui))
        {
            return;
        }
        if a.ground_guard.is_some_and(|g| g.watch != Watch::Local) {
            return;
        }
        self.agents[ui]
            .scan
            .schedule(self.tick, self.targeting_delay, &mut self.scenario_rng);
        if guard_move {
            // A failed search must leave the current destination intact.
            if let Some(target) = self.nearest_hostile_in_weapon_range(ui) {
                if self.is_ship_drive(ui)
                    && !self.agents[ui].motion.sail.underway()
                    && !self.body_turn_idle(self.units[ui].id)
                {
                    self.agents[ui].scan.pending = target;
                } else {
                    self.agents[ui].order = Order::Guard { target };
                }
            }
        } else {
            self.refresh_guard_contact(ui);
        }
    }

    fn refresh_guard_contact(&mut self, ui: usize) {
        if let Order::Guard { target } = self.agents[ui].order
            && self.passive_contact_valid(ui, target)
        {
            return;
        }
        self.agents[ui].order = self
            .nearest_hostile_in_weapon_range(ui)
            .map_or(Order::Idle, |target| Order::Guard { target });
    }

    /// Keep the weapon trigger closed for disarm tools. Only the computer
    /// uses an engineer's scanner to acquire a building on its own.
    fn visit_engineer_search(&mut self, ui: usize) {
        use super::super::maneuvers::Maneuver;
        let a = &self.agents[ui];
        let hunt = a.hunting;
        let promoting = hunt && a.engineer_target.is_some() && a.scan.errand == Errand::Guard;
        if a.sleeping
            || a.garrison_target.is_some()
            || (a.engineer_target.is_some() && !promoting)
            || !(promoting
                || matches!(a.order, Order::Idle | Order::Guard { .. })
                || a.maneuver == Maneuver::GuardMove)
        {
            return;
        }
        if hunt {
            if self.tick < a.scan.visit {
                return;
            }
        } else if self.targeting_delay == 0
            || self.tick < a.scan.next
            || a.ground_guard.is_none()
            || a.no_passive
        {
            return;
        }
        if !self.computer_controlled(ui)
            || !self.is_walking_infantry(ui)
            || self.is_controlled(self.units[ui].id)
            || self.is_berserk(self.units[ui].id)
            || self.facility_contact(self.units[ui].id)
            || self.scenario_pending(self.units[ui].id)
        {
            return;
        }
        let held = a
            .engineer_target
            .and_then(|id| self.index_of(id))
            .filter(|&ti| self.engineer_can_claim(ui, ti));
        self.agents[ui]
            .scan
            .schedule(self.tick, self.targeting_delay, &mut self.scenario_rng);
        if let Some(ti) = held.or_else(|| self.engineer_contact(ui, hunt))
            && self.begin_engineer_contact(ui, ti, hunt)
        {
            return;
        }
        if hunt && let Some(rate) = self.abilities.globals.hunt_ticks {
            let interval = self.next_mission_interval(rate);
            self.agents[ui].scan.visit = self.tick.saturating_add(interval);
        }
    }

    pub(in crate::battle) fn passive_target(&mut self, ui: usize) -> Option<u32> {
        let tick = self.tick;
        if self.guard_unavailable(ui)
            || self.finishing_drive(ui)
            || self.agents[ui]
                .ground_guard
                .is_some_and(|guard| guard.watch != Watch::Local)
            || (self.agents[ui].stance.is_some() && self.transitioning_on_foot(ui))
        {
            return None;
        }
        if self.agents[ui].motion.jet != 0 && self.changing_deployment(ui) {
            return None;
        }
        if self.agents[ui].no_passive && self.refuses_passive_acquire(ui) {
            return None;
        }
        if self.targeting_delay == 0 && !self.agents[ui].motion.parked_guard {
            return self.nearest_hostile_in_weapon_range(ui);
        }
        let guard = self
            .guard_aa_ticks
            .filter(|_| self.units[ui].kind == KIND_BASE);
        let scan = self.agents[ui].scan;
        if scan.pending != 0 {
            if tick < scan.visit && tick < scan.next {
                return None;
            }
            // A guard visit that accepts a contact changes mission before
            // the passive block runs. Until then the search clock still runs.
            if self.passive_contact_valid(ui, scan.pending) {
                let live = &mut self.agents[ui].scan;
                if tick >= scan.visit {
                    live.visit = tick.saturating_add(1);
                    return Some(core::mem::take(&mut live.pending));
                }
                live.schedule(tick, self.targeting_delay, &mut self.scenario_rng);
                return None;
            }
            self.agents[ui].scan.pending = 0;
        }
        let scan = &mut self.agents[ui].scan;
        if let Some(base) = guard {
            if tick >= scan.visit {
                let delay = base.saturating_add(self.scenario_rng.range(0..=2));
                scan.visit = tick.saturating_add(delay.max(1));
            }
        }
        if tick < scan.next {
            return None;
        }
        scan.schedule(tick, self.targeting_delay, &mut self.scenario_rng);
        let id = self.nearest_hostile_in_weapon_range(ui)?;
        // The building's Guard mission runs before its passive search. Even
        // when both timers expire together, this visit has already finished.
        if guard.is_some() {
            self.agents[ui].scan.pending = id;
            return None;
        }
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp};
    use alloc::vec;

    fn scene(guard: Option<u32>) -> Battle {
        let unit = |id, side, kind, x| Unit {
            id,
            side,
            kind,
            x,
            y: 1,
            hp: default_hp(kind),
        };
        let mut b = Battle::new(
            8,
            4,
            vec![
                unit(1, SIDE_PLAYER, KIND_BASE, 1),
                unit(2, SIDE_ENEMY, KIND_TANK, 2),
            ],
            vec![false; 32],
        );
        b.set_passive_search(27, guard);
        b
    }

    fn foot_attack(guard: bool) -> Battle {
        use crate::battle::{KIND_INFANTRY, LocomotorKind, TARGETS_GROUND, UnitSpec};
        let mut b = Battle::new(
            8,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    kind: KIND_INFANTRY,
                    x: 1,
                    y: 1,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side: SIDE_ENEMY,
                    kind: KIND_TANK,
                    x: 3,
                    y: 1,
                    hp: 100,
                },
            ],
            vec![false; 32],
        );
        b.seed_scenario(3);
        b.set_infantry_attack_ticks(14);
        b.set_passive_search(9, None);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 4 * 256,
                damage: 10,
                rof: 100,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_locomotor(1, LocomotorKind::Foot));
        assert!(b.configure_motion(1, 100));
        if guard {
            b.scenario_ground_guard(1, 26);
        }
        b.attack(&[1], 2);
        b.tick = 1;
        b.tick_cooldowns();
        assert_eq!(b.agents[0].scan.foot_attack, FootAttack::Committed);
        b
    }

    /// A player's sentry (1), an armed map unit (2) and a parked one (3), all
    /// within range of each other, and a distant opponent.
    fn wildlife(campaign: bool) -> Battle {
        use crate::battle::{SIDE_NEUTRAL, TARGETS_GROUND, UnitSpec};
        let unit = |id, side, x, y| Unit {
            id,
            side,
            kind: KIND_TANK,
            x,
            y,
            hp: 100,
        };
        let mut b = Battle::new(
            16,
            8,
            vec![
                unit(1, SIDE_PLAYER, 2, 2),
                unit(2, SIDE_NEUTRAL, 4, 2),
                unit(3, SIDE_NEUTRAL, 2, 5),
                unit(4, SIDE_ENEMY, 15, 7),
            ],
            vec![false; 128],
        );
        b.seed_scenario(3);
        b.set_passive_search(9, None);
        if campaign {
            b.set_campaign(true);
            b.configure_mission_houses(Some(1), [(2, 5)]);
            for (id, house) in [(2, 2), (3, 2), (4, 4)] {
                b.assign_mission_house(id, house);
            }
        } else {
            assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
            b.set_base_ai(true);
        }
        for id in 1..=4 {
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: 100,
                    targets: TARGETS_GROUND,
                    range_256: 4 * 256,
                    damage: 5,
                    rof: 10,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            b.scenario_ground_guard(id, 26);
        }
        b.scenario_sleep(&[3]);
        b
    }

    #[test]
    fn an_armed_map_unit_opens_fire_and_only_its_victim_answers() {
        use crate::battle::CombatDamage;
        for retaliate in [false, true] {
            let mut b = wildlife(false);
            b.set_combat_damage(CombatDamage {
                guard_retaliate: retaliate,
                ..Default::default()
            });
            for _ in 0..80 {
                b.tick();
            }
            // The seats never start this fight, and sleeping units stay out of it.
            assert!(b.units[0].hp < 100);
            assert_eq!(b.units[1].hp < 100, retaliate);
            assert_eq!((b.units[2].hp, b.agents[2].order), (100, Order::Idle));
            if retaliate {
                assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
                assert!(!b.directed_fire(0, 2));
            } else {
                assert_eq!(b.agents[0].order, Order::Idle);
            }
        }
    }

    #[test]
    fn an_allied_map_owner_and_a_bare_battle_stay_passive() {
        let mut b = wildlife(false);
        b.set_common_ally(2);
        assert!(!b.hostile_contact(1, 0));
        assert!(!b.hostile_damage_source(0, 1, crate::battle::SIDE_NEUTRAL));
        for _ in 0..80 {
            b.tick();
        }
        assert_eq!(b.units[0].hp, 100);

        let bare = scene(None);
        assert!(!bare.map_owner_fights(0) && bare.hostile_contact(0, 1));
    }

    /// The seats of a skirmish pass map units over, so only a reply can start
    /// this fight. A mission search finds the attacker by itself.
    #[test]
    fn a_guard_order_answers_a_map_unit_and_never_chases_it() {
        use crate::battle::{CombatDamage, SearchTraits};
        for (campaign, insignificant) in [(false, false), (true, false), (true, true)] {
            let mut b = wildlife(campaign);
            b.set_combat_damage(CombatDamage {
                guard_retaliate: true,
                ..Default::default()
            });
            assert!(b.configure_search(
                2,
                SearchTraits {
                    insignificant,
                    ..Default::default()
                }
            ));
            b.units[2].y = 7;
            b.guard(&[1]);
            let mut engaged = false;
            for _ in 0..80 {
                b.tick();
                let holds = b.agents[0].order == Order::Guard { target: 2 };
                assert!(holds || !engaged, "a live contact in range is kept");
                engaged |= holds;
            }
            assert!(
                b.units[0].hp < 100 && b.units[1].hp < 100,
                "{campaign} {insignificant}"
            );
            // The attacker leaves the reach of the held weapon.
            b.units[1].x = 12;
            let hp = b.units[1].hp;
            for _ in 0..20 {
                b.tick();
            }
            assert_eq!(
                (b.agents[0].order, b.units[0].x, b.units[1].hp),
                (Order::Idle, 2, hp)
            );
        }
    }

    #[test]
    fn an_attacker_that_searches_ignore_is_answered() {
        let mut b = wildlife(false);
        b.set_combat_damage(crate::battle::CombatDamage {
            guard_retaliate: true,
            ..Default::default()
        });
        b.units[1].side = SIDE_ENEMY;
        let harmless = crate::battle::SearchTraits {
            harmless: true,
            ..Default::default()
        };
        assert!(b.configure_search(2, harmless));
        b.prepare_targeting_index();
        assert_eq!(b.nearest_hostile_in_weapon_range(0), None);
        for _ in 0..80 {
            b.tick();
        }
        assert!(b.units[0].hp < 100 && b.units[1].hp < 100);
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
    }

    #[test]
    fn a_hit_that_cannot_be_answered_leaves_the_unit_at_its_post() {
        use crate::battle::{CombatDamage, MOBILITY_FLY};
        for guard in [false, true] {
            let mut b = wildlife(true);
            b.set_combat_damage(CombatDamage {
                guard_retaliate: true,
                ..Default::default()
            });
            assert!(b.configure_motion(1, 65));
            // The gun of the sentry cannot reach an aircraft. Its only other
            // enemy stands at the far end of the map.
            assert!(b.set_mobility(2, MOBILITY_FLY));
            b.units[2].y = 7;
            if guard {
                b.guard(&[1]);
            }
            for _ in 0..200 {
                b.tick();
            }
            assert!(b.units[0].hp < 100 && b.units[1].hp == 100);
            assert_eq!(
                (b.units[0].x, b.units[0].y, b.agents[0].order),
                (2, 2, Order::Idle)
            );
        }
    }

    #[test]
    fn a_mission_advance_stops_for_a_hostile_map_unit_and_then_moves_on() {
        let mut b = wildlife(true);
        b.scenario_sleep(&[2]);
        b.units[1].x = 6;
        b.units[2].y = 7;
        assert!(b.configure_motion(1, 65));
        b.attack_move(&[1], 12, 2);
        let mut held = 0;
        for _ in 0..500 {
            b.tick();
            if b.units[1].hp > 0 && matches!(b.agents[0].order, Order::Guard { target: 2 }) {
                held += 1;
                assert!(b.units[0].x < 6);
            }
        }
        assert!(
            held > 100,
            "the fight lasts until the map unit is dead: {held}"
        );
        assert!(b.index_of(2).is_none_or(|i| b.units[i].hp <= 0));
        assert_eq!((b.units[0].x, b.units[0].y), (12, 2));
    }

    #[test]
    fn mission_treaties_decide_whether_guards_engage_a_map_owner() {
        let mut b = wildlife(true);
        assert_eq!(b.nearest_hostile_in_weapon_range(0), Some(2));
        assert_eq!(b.nearest_hostile_in_weapon_range(1), Some(1));
        // Rules can exclude an object from every search without an alliance.
        let barred = crate::battle::SearchTraits {
            barred: true,
            ..Default::default()
        };
        assert!(b.configure_search(2, barred));
        assert_eq!(b.nearest_hostile_in_weapon_range(0), Some(3));
        b.set_house_alliance(1, 2, true);
        assert_eq!(b.nearest_hostile_in_weapon_range(0), None);
        assert_eq!(b.nearest_hostile_in_weapon_range(1), None);
        assert!(!b.combat_may_target(0, 1) && !b.combat_may_target(1, 0));
    }

    #[test]
    fn berserk_foot_hunter_keeps_the_search_and_mission_deadline_together() {
        let mut b = foot_attack(true);
        b.set_campaign(true);
        b.configure_ground_hunt(21, 1, &[]);
        assert!(b.status_berserk_start(0, 600));
        b.tick = 2;
        b.visit_hunt(0);
        assert_eq!(b.agents[0].order, Order::Attack { target: 2 });

        b.tick = b.agents[0].scan.visit;
        b.agents[0].cooldown = 10;
        let mut expected = b.scenario_rng.clone();
        b.tick_cooldowns();
        assert_eq!(b.agents[0].scan.foot_attack, FootAttack::Inactive);
        assert_eq!(b.agents[0].scan.visit, b.tick);
        assert_eq!(b.scenario_rng, expected);
        b.visit_mobile_mission(0, &|_, _, _| true);
        assert_eq!(b.agents[0].scan.next, b.tick + 9 + expected.range(0..=2));
        assert_eq!(b.agents[0].scan.visit, b.tick + 21 + expected.range(0..=2));
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn a_reserved_doorway_does_not_restore_guard_before_the_body_arrives() {
        let mut b = foot_attack(true);
        let a = &mut b.agents[0];
        a.order = Order::Idle;
        a.scan = PassiveScan::new(0);
        a.scan.next = 0;
        a.scan.visit = 0;
        a.move_cooldown = 3;
        b.begin_ingress(0);
        assert_ne!(b.agents[0].ingress_visit, 0);
        let rng = b.scenario_rng.clone();
        b.prepare_targeting_index();
        b.visit_ground_guard(0);
        b.visit_mobile_search(0);
        assert_eq!(b.passive_target(0), None);
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(b.agents[0].scan.next, 0);
        assert_eq!(b.agents[0].scan.visit, 0);
    }

    #[test]
    fn stop_and_loss_leave_one_attack_visit_before_guard_resumes() {
        for stop in [true, false] {
            let mut b = foot_attack(true);
            let due = b.agents[0].scan.visit;
            b.agents[0].scan.next = 2;
            if stop {
                b.order_stop(&[1]);
            } else {
                b.units[1].hp = 0;
                b.expire_combat_target(2);
            }
            assert_eq!(b.agents[0].order, Order::Idle);
            let mut rng = b.scenario_rng.clone();
            b.tick = due - 1;
            b.tick_cooldowns();
            b.visit_ground_guard(0);
            b.visit_mobile_search(0);
            assert_eq!(b.passive_target(0), None);
            assert_eq!(b.agents[0].scan.visit, due);
            assert_eq!(b.scenario_rng, rng);
            b.tick = due;
            b.tick_cooldowns();
            b.visit_ground_guard(0);
            b.visit_mobile_search(0);
            assert_eq!(b.passive_target(0), None);
            assert_eq!(b.agents[0].scan.foot_attack, FootAttack::GuardQueued);
            rng.range(0..=2);
            assert_eq!(b.scenario_rng, rng);
            assert_eq!(b.agents[0].scan.visit, due + 1);
            assert_eq!(b.agents[0].scan.next, 2);
            b.tick += 1;
            b.tick_cooldowns();
            assert_eq!(b.agents[0].scan.foot_attack, FootAttack::Inactive);
            b.visit_ground_guard(0);
            assert_eq!(b.agents[0].scan.visit, b.tick + 26 + rng.range(0..=2));
            assert_eq!(b.scenario_rng, rng);
            b.prepare_targeting_index();
            b.visit_mobile_search(0);
            assert_eq!(b.agents[0].scan.next, b.tick + 9 + rng.range(0..=2));
            assert_eq!(b.scenario_rng, rng);
            if stop {
                assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
            }
        }
    }

    #[test]
    fn foot_attack_exit_is_independent_of_initial_guard_and_yields_to_new_orders() {
        for retask in [true, false] {
            let mut b = foot_attack(false);
            let due = b.agents[0].scan.visit;
            b.order_stop(&[1]);
            if retask {
                b.order_move(&[1], 5, 2, false);
                assert!(matches!(b.agents[0].order, Order::Move { .. }));
            }
            let mut rng = b.scenario_rng.clone();
            b.tick = due;
            b.tick_cooldowns();
            if !retask {
                rng.range(0..=2);
            }
            let phase = if retask {
                FootAttack::Inactive
            } else {
                FootAttack::GuardQueued
            };
            assert_eq!(b.agents[0].scan.foot_attack, phase);
            assert_eq!(b.scenario_rng, rng);
        }
    }

    #[test]
    fn opportunity_fire_keeps_navigation_and_respects_search_deadlines() {
        for enabled in [false, true] {
            let mut b = scene(None);
            b.set_worker(2, true);
            let route = Order::Move { x: 6, y: 1 };
            b.agents[1].order = route;
            assert!(b.configure_abilities(
                2,
                crate::battle::UnitAbilityBind {
                    opportunity_fire: enabled,
                    ..Default::default()
                }
            ));
            b.agents[1].scan = PassiveScan::new(10);
            b.tick = b.agents[1].scan.next - 1;
            b.visit_opportunity(1);
            assert_eq!(b.weapon_order(1), route);
            b.tick += 1;
            b.visit_opportunity(1);
            assert_eq!(
                b.weapon_order(1),
                if enabled {
                    Order::Guard { target: 1 }
                } else {
                    route
                }
            );
            b.resolve_combat();
            assert_eq!(b.shots().iter().any(|s| s.from == 2 && s.to == 1), enabled);
            assert_eq!(b.agents[1].order, route);
            b.units[0].hp = 0;
            b.expire_combat_target(1);
            assert_eq!(b.weapon_order(1), route);
            assert_eq!(b.agents[1].order, route);
            b.visit_opportunity(1);
            assert_eq!(b.weapon_order(1), route);
        }
    }

    #[test]
    fn placed_miner_keeps_the_guard_deadline_until_a_dock_is_found() {
        let mut b = scene(None);
        b.set_campaign(true);
        b.seed_scenario(3);
        b.scenario_ground_guard(2, 26);
        b.set_worker(2, true);
        let mut expected = b.scenario_rng.clone();
        let due = 1 + 26 + expected.range(0..=2);
        assert!(!b.prepare_placed_miner_guard(2, |_| false));
        b.tick = 1;
        b.update_maneuvers(&|_, _, _| true);
        assert_eq!(b.agents[1].scan.visit, due);
        assert_eq!(b.scenario_rng, expected);
        // A newly placed dock does not wake an outstanding Guard early.
        b.tick = due - 2;
        assert!(!b.prepare_placed_miner_guard(2, |_| panic!("premature dock check")));
        b.tick += 1;
        b.update_maneuvers(&|_, _, _| true);
        assert_eq!(b.scenario_rng, expected);
        // Harvest supersedes the next Guard visit, with no Guard rearm.
        assert!(b.prepare_placed_miner_guard(2, |_| true));
        b.tick += 1;
        b.update_maneuvers(&|_, _, _| true);
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn placed_miner_keeps_guard_during_evasion_and_weapon_reload() {
        use crate::battle::{LocomotorKind, maneuvers::Maneuver};
        let mut b = scene(None);
        assert!(b.configure_motion(2, 65));
        assert!(b.configure_locomotor(2, LocomotorKind::Drive));
        b.set_ground_move_ticks(14);
        b.scenario_ground_guard(2, 26);
        b.set_worker(2, true);
        b.tick = 52;
        b.agents[1].scan.visit = 53;
        let mut expected = b.scenario_rng.clone();
        let route = Order::Move { x: 3, y: 1 };
        b.agents[1].order = route;
        assert!(!b.prepare_placed_miner_guard(2, |_| panic!("player route")));
        b.agents[1].maneuver = Maneuver::GuardMove;
        assert!(!b.prepare_placed_miner_guard(2, |_| false));
        b.tick += 1;
        b.update_maneuvers(&|_, _, _| true);
        let due = b.tick + 26 + expected.range(0..=2);
        assert_eq!(b.agents[1].scan.visit, due);
        assert_eq!(b.agents[1].order, route);
        assert_eq!(b.scenario_rng, expected);
        b.agents[1].maneuver = Maneuver::None;
        b.agents[1].order = Order::Guard { target: 1 };
        b.agents[1].cooldown = 11;
        b.tick = due - 1;
        assert!(!b.prepare_placed_miner_guard(2, |_| false));
        b.tick = due;
        b.update_maneuvers(&|_, _, _| true);
        assert_eq!(b.agents[1].scan.visit, due + 11);
        assert_eq!(b.agents[1].order, Order::Guard { target: 1 });
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn worker_guard_after_stop_visits_on_the_next_mission_pass() {
        let mut b = scene(None);
        b.seed_scenario(3);
        b.set_worker(2, true);
        b.tick = 11;
        b.agents[1].scan.visit = 60;
        let mut expected = b.scenario_rng.clone();
        b.start_worker_guard(2, 26);
        b.visit_worker_guard(2);
        assert_eq!(b.scenario_rng, expected);
        b.tick += 1;
        b.visit_worker_guard(2);
        assert_eq!(b.agents[1].scan.visit, 12 + 26 + expected.range(0..=2));
        b.visit_worker_guard(2);
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn worker_guard_keeps_its_deadline_without_starting_a_move_timer() {
        let mut b = scene(None);
        b.seed_scenario(3);
        b.scenario_ground_guard(2, 26);
        b.set_ground_move_ticks(14);
        b.set_worker(2, true);
        b.tick = 1;
        let mut expected = b.scenario_rng.clone();
        let due = 1 + 26 + expected.range(0..=2);
        b.visit_worker_guard(2);
        assert_eq!(b.agents[1].scan.visit, due);
        b.tick = due - 1;
        b.visit_worker_guard(2);
        assert_eq!(b.scenario_rng, expected);
        b.tick = due;
        b.visit_worker_guard(2);
        assert_eq!(b.agents[1].scan.visit, due + 26 + expected.range(0..=2));
        b.agents[1].order = Order::Move { x: 4, y: 1 };
        b.visit_worker_guard(2);
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn scan_and_guard_visits_are_independent_of_orders() {
        let mut b = scene(Some(90));
        for tick in 1..=45 {
            b.tick = tick;
            assert_eq!(b.passive_target(0), None);
        }
        b.tick = 46;
        assert_eq!(b.passive_target(0), None);
        let clock = b.agents[0].scan;
        assert!((73..=75).contains(&clock.next));
        assert!((91..=93).contains(&clock.visit));
        assert_eq!(clock.pending, 2);
        b.tick = clock.visit;
        assert_eq!(b.passive_target(0), Some(2));

        let mut manual = scene(Some(90));
        manual.attack(&[1], 2);
        manual.tick();
        assert!(manual.shots().iter().any(|s| s.from == 1 && s.to == 2));
    }

    #[test]
    fn simultaneous_guard_and_search_wait_for_the_next_visit() {
        let mut b = scene(Some(1));
        b.tick = b.agents[0].scan.next;
        b.agents[0].scan.visit = b.tick;
        assert_eq!(b.passive_target(0), None);
        let clock = b.agents[0].scan;
        assert_eq!(clock.pending, 2);
        assert!((1..=3).contains(&(clock.visit - b.tick)));
        assert!(clock.visit < clock.next);
        for tick in b.tick..clock.visit {
            b.tick = tick;
            assert_eq!(b.passive_target(0), None);
            assert_eq!(b.agents[0].scan, clock);
        }
        b.tick = clock.visit;
        let rng = b.scenario_rng.clone();
        assert_eq!(b.passive_target(0), Some(2));
        assert_eq!(b.agents[0].scan.pending, 0);
        assert_eq!(b.agents[0].scan.visit, b.tick + 1);
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn sub_tick_guard_clamps_after_jitter_and_visits_once_per_tick() {
        let mut b = scene(Some(0));
        let mut expected = b.scenario_rng.clone();
        for _ in 0..20 {
            b.tick = b.agents[0].scan.visit;
            assert!(b.tick < b.agents[0].scan.next);
            let delay = expected.range(0..=2).max(1);
            assert_eq!(b.passive_target(0), None);
            assert_eq!(b.agents[0].scan.visit, b.tick + delay);
            assert_eq!(b.passive_target(0), None);
            assert_eq!(b.scenario_rng, expected);
        }
        b.tick = b.agents[0].scan.next;
        assert_eq!(b.passive_target(0), None);
        assert_eq!(b.agents[0].scan.pending, 2);
    }

    #[test]
    fn guard_visits_do_not_delay_mobile_or_unconfigured_searches() {
        let mut b = scene(Some(90));
        b.tick = b.agents[1].scan.next;
        assert_eq!(b.passive_target(1), Some(1));
        assert_eq!(b.agents[1].scan.pending, 0);

        let mut b = scene(None);
        b.tick = b.agents[0].scan.next;
        assert_eq!(b.passive_target(0), Some(2));
        assert_eq!(b.agents[0].scan.pending, 0);
    }

    #[test]
    fn new_orders_and_lost_targets_clear_the_scheduled_shot() {
        let mut b = scene(Some(1));
        let mut scan = b.agents[0].scan;
        assert_eq!((scan.fire_at, scan.firing_at_id), (0, 0));
        scan.pending = 2;
        scan.fire_at = 48;
        scan.firing_at_id = 2;
        let mut lost = scan;
        scan.ordered();
        assert_eq!((scan.pending, scan.fire_at, scan.firing_at_id), (0, 0, 0));
        lost.lost(47, &mut b.scenario_rng);
        assert_eq!((lost.pending, lost.fire_at, lost.firing_at_id), (0, 0, 0));
        assert_eq!(lost.next, 46);
    }

    #[test]
    fn only_a_long_remaining_search_interval_is_shortened() {
        for remaining in [0, 4, 10, 11, 20] {
            let mut scan = PassiveScan::new(0);
            let mut rng = ScenarioRng::new(3);
            let mut expected = rng.clone();
            scan.next = 82 + remaining;
            let wait = if remaining > 10 {
                expected.range(4..=8)
            } else {
                remaining
            };
            scan.lost(82, &mut rng);
            assert_eq!(scan.next, 82 + wait);
            assert_eq!(rng, expected);
        }
    }

    #[test]
    fn pending_guard_refreshes_while_waiting_and_loses_target_on_death() {
        let mut b = scene(Some(90));
        b.tick = 1;
        assert_eq!(b.passive_target(0), None);
        b.tick = 46;
        assert_eq!(b.passive_target(0), None);
        b.tick = b.agents[0].scan.next;
        let mut rng = b.scenario_rng.clone();
        let next = b.tick + 27 + rng.range(0..=2);
        assert_eq!(b.passive_target(0), None);
        assert_eq!(b.agents[0].scan.pending, 2);
        assert_eq!(b.agents[0].scan.next, next);
        assert_eq!(b.scenario_rng, rng);
        b.tick = 82;
        b.units[1].hp = 0;
        b.combat_fell(1, 0);
        assert_eq!(b.agents[0].scan.pending, 0);
        assert_eq!(b.agents[0].scan.next, 82 + rng.range(4..=8));
        assert_eq!(b.scenario_rng, rng);
        b.cull_dead();
        assert_eq!(b.scenario_rng, rng, "the cull must not repeat expiry");
        b.tick = b.agents[0].scan.visit;
        assert_eq!(b.passive_target(0), None);
    }

    #[test]
    fn guard_retains_a_valid_target_on_refresh_and_replaces_one_out_of_range() {
        let mut b = scene(None);
        assert!(b.reinforce_exact(
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                x: 5,
                y: 1,
                hp: 100,
            },
            crate::battle::MOBILITY_LAND
        ));
        b.agents[1].order = Order::Guard { target: 3 };
        b.agents[1].scan.next = 73;
        b.tick = 73;
        let mut rng = b.scenario_rng.clone();
        let next = 73 + 27 + rng.range(0..=2);
        b.visit_mobile_search(1);
        assert_eq!(b.agents[1].order, Order::Guard { target: 3 });
        assert_eq!(b.agents[1].scan.next, next);
        b.visit_mobile_search(1);
        assert_eq!(b.scenario_rng, rng);
        b.units[2].x = 7;
        b.tick = next;
        b.visit_mobile_search(1);
        assert_eq!(b.agents[1].order, Order::Guard { target: 1 });
        assert_eq!(b.agents[1].scan.next, next + 27 + rng.range(0..=2));
        assert_eq!(
            b.scenario_rng, rng,
            "leaving range does not expire an object"
        );
        b.tick = b.agents[1].scan.next;
        b.agents[1].order = Order::Attack { target: 3 };
        b.visit_mobile_search(1);
        assert_eq!(b.agents[1].order, Order::Attack { target: 3 });
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn attack_visits_survive_redirect_and_use_their_own_mission_rate() {
        let mut b = scene(None);
        assert!(b.configure_motion(2, 65));
        assert!(b.configure_locomotor(2, crate::battle::LocomotorKind::Drive));
        b.set_ground_move_ticks(4);
        b.set_infantry_attack_ticks(8);
        b.set_infantry_guard_ticks(26, 0, 0, 0);
        b.agents[1].ground_guard = None;
        b.agents[1].sleeping = true;
        b.agents[1].order = Order::Attack { target: 1 };
        b.tick = 57;
        let mut expected = b.scenario_rng.clone();
        b.admit_drive_order(1);
        assert!(b.agents[1].ground_guard.is_none());
        b.agents[1].sleeping = false;
        b.agents[1].cooldown = 100;
        b.admit_drive_order(1);
        b.visit_ground_guard(1);
        let due = b.tick + 8 + expected.range(0..=2);
        assert_eq!(b.agents[1].scan.visit, due);
        b.tick += 1;
        b.agents[1].order = Order::AttackGround {
            x: 5,
            y: 1,
            scenery: false,
        };
        b.visit_ground_guard(1);
        assert_eq!(b.scenario_rng, expected);
        b.tick = due;
        b.visit_ground_guard(1);
        assert_eq!(b.agents[1].scan.visit, due + 8 + expected.range(0..=2));
        b.tick += 1;
        b.agents[1].order = Order::Move { x: 6, y: 1 };
        b.visit_ground_guard(1);
        assert_eq!(b.agents[1].scan.visit, b.tick + 4 + expected.range(0..=2));
        assert_eq!(b.scenario_rng, expected);
        assert_eq!(b.agents[1].cooldown, 100);
    }

    #[test]
    fn diagnostic_stamp_observes_pending_visits_and_incomplete_dives() {
        let mut b = scene(None);
        let before = b.sync_stamp();
        let journal = b.save_stamp();
        b.agents[0].scan.visit += 1;
        assert_ne!(before, b.sync_stamp());
        assert_eq!(journal, b.save_stamp());
        b.agents[0].scan.visit -= 1;
        assert_eq!(before, b.sync_stamp());
        b.agents[0].naval.diving = 1;
        assert_ne!(before, b.sync_stamp());
    }

    #[test]
    fn drive_visits_start_on_admission_and_return_to_guard_after_the_stride() {
        let mut b = scene(None);
        assert!(b.configure_motion(2, 65));
        assert!(b.configure_locomotor(2, crate::battle::LocomotorKind::Drive));
        b.scenario_ground_guard(2, 26);
        b.set_ground_move_ticks(14);
        b.agents[1].scan.visit = 81;
        b.tick = 57;
        b.agents[1].order = Order::Attack { target: 1 };
        let mut expected = b.scenario_rng.clone();
        b.visit_ground_guard(1);
        assert_eq!(b.scenario_rng, expected);

        b.tick = 58;
        b.agents[1].order = Order::Move { x: 6, y: 1 };
        b.visit_ground_guard(1);
        let due = 58 + 14 + expected.range(0..=2);
        assert_eq!(b.agents[1].scan.visit, due);
        b.visit_ground_guard(1);
        assert_eq!(b.scenario_rng, expected);
        b.tick = due;
        b.visit_ground_guard(1);
        assert_eq!(b.agents[1].scan.visit, due + 14 + expected.range(0..=2));

        b.tick += 1;
        b.agents[1].order = Order::Idle;
        b.agents[1].move_cooldown = 1;
        b.visit_ground_guard(1);
        b.visit_mobile_search(1);
        assert_eq!(b.passive_target(1), None);
        assert_eq!(b.scenario_rng, expected);

        b.tick += 1;
        b.agents[1].move_cooldown = 0;
        b.visit_ground_guard(1);
        assert_eq!(b.agents[1].scan.visit, b.tick + 26 + expected.range(0..=2));
        assert_eq!(b.scenario_rng, expected);
        b.visit_mobile_search(1);
        assert_eq!(b.agents[1].order, Order::Guard { target: 1 });
    }

    #[test]
    fn clearing_obstructions_and_changing_mobility_do_not_leave_a_move_clock() {
        use crate::battle::{LocomotorKind, MOBILITY_AMPHIBIOUS, maneuvers::Maneuver};
        let mut b = scene(None);
        assert!(b.configure_motion(2, 65));
        assert!(b.configure_locomotor(2, LocomotorKind::Drive));
        b.scenario_ground_guard(2, 26);
        b.set_ground_move_ticks(14);
        b.tick = 64;
        b.agents[1].scan.visit = 84;
        b.agents[1].order = Order::Move { x: 4, y: 1 };
        b.agents[1].maneuver = Maneuver::GuardMove;
        let before = b.scenario_rng.clone();
        b.visit_ground_guard(1);
        assert_eq!(b.agents[1].scan.visit, 84);
        assert_eq!(b.scenario_rng, before);
        b.agents[1].maneuver = Maneuver::None;
        b.visit_ground_guard(1);
        b.agents[1].order = Order::Idle;
        b.agents[1].move_cooldown = 1;
        assert!(b.finishing_drive(1));
        assert!(b.set_mobility(2, MOBILITY_AMPHIBIOUS));
        assert!(!b.finishing_drive(1));
        b.visit_ground_guard(1);
        assert_eq!(b.agents[1].ground_guard, Some(GroundGuard::new(26)));
    }

    #[test]
    fn mobile_guard_keeps_tracking_during_reload_without_chasing_or_shooting() {
        let mut b = scene(None);
        assert!(b.configure_motion(2, 65));
        assert!(b.configure_locomotor(2, crate::battle::LocomotorKind::Drive));
        b.units[0].x = 7;
        b.agents[1].order = Order::Guard { target: 1 };
        b.agents[1].cooldown = 3;
        b.agents[1].scan.next = 1;
        b.tick = 1;
        b.visit_mobile_search(1);
        assert_eq!(b.agents[1].order, Order::Guard { target: 1 });
        b.agents[1].cooldown = 0;
        b.tick = b.agents[1].scan.next - 1;
        b.visit_mobile_search(1);
        b.resolve_movement();
        b.resolve_combat();
        assert_eq!(b.units[1].x, 2);
        assert!(b.shots().is_empty());
        assert_eq!(b.agents[1].order, Order::Guard { target: 1 });
        b.tick += 1;
        b.visit_mobile_search(1);
        assert_eq!(b.agents[1].order, Order::Idle);
    }

    #[test]
    fn mobile_reload_and_tower_visit_share_one_ordered_clock() {
        use crate::battle::{TARGETS_ALL, UnitSpec};
        let mut b = scene(Some(14));
        b.set_campaign(true);
        let gun = UnitSpec {
            max_hp: 300,
            targets: TARGETS_ALL,
            range_256: 5 * 256,
            damage: 1,
            rof: 30,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        assert!(b.configure(1, gun));
        assert!(b.configure(2, gun));
        b.seed_scenario(3);
        for _ in 0..276 {
            b.scenario_rng.next_u32();
        }
        b.agents[1].order = Order::Attack { target: 1 };
        b.agents[0].scan.visit = 48;
        b.agents[0].scan.next = 73;
        b.tick = 47;
        b.tick();
        assert!(b.shots().iter().any(|s| s.from == 2));
        assert_eq!(b.agents[1].cooldown, 30);
        assert_eq!(b.agents[0].scan.visit, 64);
    }

    #[test]
    fn accepting_the_contact_precedes_the_first_turret_step() {
        use crate::battle::{Ballistics, TARGETS_ALL, UnitSpec};
        let mut b = scene(Some(14));
        b.set_base_ai(true);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 300,
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 1,
                rof: 30,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        let mut launcher = Ballistics::default();
        launcher.mount.building = true;
        launcher.mount.voxel = true;
        assert!(b.configure_ballistics(1, launcher, Ballistics::default()));
        assert!(b.configure_turret(1, 360, [true, false], [false; 2]));
        b.agents[1].sleeping = true;
        b.agents[0].scan.pending = 2;
        b.agents[0].scan.visit = 1;
        b.tick();
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        assert_eq!(b.turret_yaw32(1), Some(0));
        assert!(b.shots().is_empty());
        b.tick();
        assert_ne!(b.turret_yaw32(1), Some(0));
        assert!(b.shots().is_empty());
    }

    #[test]
    fn flight_guard_scans_before_tower_even_if_tower_has_lower_id() {
        use crate::battle::{JumpjetProfile, KIND_INFANTRY, TARGETS_ALL, UnitSpec};
        let mut b = scene(Some(16));
        b.set_campaign(true);
        b.units[1].kind = KIND_INFANTRY;
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 200,
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 20,
                rof: 30,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_jumpjet(
            2,
            JumpjetProfile {
                height: 500,
                climb: 500,
                crash: None,
                speed: 0,
                acceleration: 1,
                turn_rate: 5,
                guard_ticks: 26,
                ground_fire_up: 0,
                fire_frames: 0,
                hover_frames: 0,
                balloon_hover: true,
                deploy_to_land: false,
                deploy_frames: 0,
                deploy_frame_ticks: 0,
                hover_attack: true,
                walk_rate: 1,
                idle_rate: 0,
            }
        ));
        b.scenario_jumpjet_guard(2);
        b.agents[0].scan.visit = 80;
        b.agents[1].scan.visit = 54;
        b.agents[1].cooldown = 100;
        b.scenario_rng = ScenarioRng::new(3);
        for _ in 0..274 {
            b.scenario_rng.next_u32();
        }
        b.tick = 45;
        b.tick();
        assert_eq!(b.agents[1].order, Order::Guard { target: 1 });
        assert_eq!(b.agents[1].scan.next, 74);
        assert_eq!(b.agents[0].scan.next, 73);
        assert_eq!(b.agents[0].scan.pending, 2);
    }

    #[test]
    fn casualty_batch_reuses_watchers_and_an_order_rebuilds_them() {
        let mut b = scene(None);
        for (id, side) in [(3, SIDE_PLAYER), (4, SIDE_ENEMY), (5, SIDE_PLAYER)] {
            assert!(b.reinforce_exact(
                Unit {
                    id,
                    side,
                    kind: KIND_TANK,
                    x: id as i32,
                    y: 1,
                    hp: 100,
                },
                crate::battle::MOBILITY_LAND
            ));
        }
        b.agents[0].order = Order::Guard { target: 2 };
        b.agents[2].order = Order::Attack { target: 4 };
        b.agents[4].order = Order::Guard { target: 2 };
        let mut rng = b.scenario_rng.clone();
        b.units[1].hp = 0;
        b.combat_fell(1, 0);
        assert_eq!(b.target_watch, [(2, 1), (2, 5), (4, 3)]);
        assert_eq!(b.agents[0].scan.next, rng.range(4..=8));
        assert_eq!(b.agents[4].scan.next, rng.range(4..=8));
        assert!(b.target_watch_ready);
        b.units[3].hp = 0;
        b.combat_fell(3, 0);
        assert_eq!(b.agents[2].scan.next, rng.range(4..=8));
        assert_eq!(b.target_watch.len(), 3, "reuse the index across kills");
        assert_eq!(b.scenario_rng, rng);
        b.stop(&[1]);
        assert!(!b.target_watch_ready);
    }
}
