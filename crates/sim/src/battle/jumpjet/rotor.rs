//! Rotorcraft mission visits and the final approach to a reserved cell.
use super::{Battle, FlightLeg, JumpjetProfile, Order};
use crate::battle::KIND_TANK;

/// A rotor receives a destination on land before its first vertical step.
/// Reaching cruise altitude switches to hover, then to forward flight. The
/// latter can request a reduced speed and height for the following step.
#[derive(Clone, Copy, Debug)]
pub(super) struct Departure {
    until_flight: u32,
}

impl Departure {
    pub(super) fn new(profile: JumpjetProfile) -> Self {
        Self {
            until_flight: profile.height.div_ceil(profile.climb).saturating_add(2),
        }
    }

    pub(super) fn climbing(self) -> bool {
        self.until_flight != 0
    }

    pub(super) fn step(self) -> Self {
        Self {
            until_flight: self.until_flight.saturating_sub(1),
        }
    }

    /// An adjacent hover cell can be reached before climb completes.
    /// Level off for the transition to forward flight, then resume climbing.
    pub(super) fn enter_hover_cell(self) -> (Self, bool) {
        if self.until_flight > 2 {
            (Self { until_flight: 1 }, true)
        } else {
            (self.step(), false)
        }
    }
}

impl FlightLeg {
    /// Speed demand is based on distance to the destination, not elapsed
    /// ticks or the number of grid cells the pathfinder has reserved.
    pub(super) fn rotor_demand(self, profile: JumpjetProfile) -> (u16, u32) {
        let distance = u32::from(self.remaining);
        let speed = u32::from(self.cruise);
        let approach = 50 * speed / u32::from(profile.turn_rate.max(1));
        if !self.braking || self.departure.is_some_and(Departure::climbing) {
            (self.cruise, profile.height)
        } else if distance < speed {
            ((self.cruise / 8).max(1), profile.height / 2)
        } else if distance < 2 * speed {
            ((self.cruise / 4).max(1), profile.height / 2)
        } else if distance < approach {
            (
                (self.cruise / 2).max(1),
                profile.height - profile.height.div_ceil(4),
            )
        } else {
            (self.cruise, profile.height)
        }
    }

    pub(super) fn brake_rotor(&mut self, profile: JumpjetProfile) {
        let (demand, _) = self.rotor_demand(profile);
        let step = profile.acceleration.max(1);
        if self.velocity < demand {
            self.velocity = self.velocity.saturating_add(step).min(self.cruise);
        }
        if self.velocity > demand {
            // The deceleration is 1.5 times acceleration. Do not clamp
            // to demand: the integral can cross it during a braking step.
            let brake = step.saturating_add(step.div_ceil(2));
            self.velocity = self.velocity.saturating_sub(brake).max(1);
        }
        self.remaining = self.remaining.saturating_sub(self.velocity);
        if self.remaining < 20 {
            self.remaining = 0;
        }
    }
}

impl Battle {
    /// An unconfigured battle keeps its existing scenario acquisition policy.
    pub fn set_rotor_hunt_ticks(&mut self, ticks: u32) {
        self.rotor_hunt_ticks = Some(ticks);
    }

    pub(in crate::battle) fn rotor_hunt_rate(&self, i: usize) -> Option<u32> {
        if self.units[i].kind == KIND_TANK
            && self.agents[i].motion.jet != 0
            && !self.jet_profile(i).balloon_hover
        {
            self.rotor_hunt_ticks
        } else {
            None
        }
    }

    pub(in crate::battle) fn visit_rotor_hunt(&mut self, i: usize, rate: u32) {
        let a = &self.agents[i];
        if a.sleeping || a.worker || self.tick < a.scan.visit {
            return;
        }
        // Mission acquisition refreshes the passive search deadline even
        // when the current target is retained. Only a lost lock needs a scan.
        self.agents[i]
            .scan
            .schedule(self.tick, self.targeting_delay, &mut self.scenario_rng);
        let held = match self.agents[i].order {
            Order::Attack { target } => self.index_of(target).is_some_and(|ti| {
                self.units[ti].hp > 0
                    && self.hostile(self.units[i].side, self.units[ti].side)
                    && self.can_engage_target(i, ti)
                    && self.auto_target_visible(i, ti)
            }),
            _ => false,
        };
        if !held {
            self.agents[i].order = self
                .hunt_nearest_foe(i)
                .map_or(Order::Idle, |target| Order::Attack { target });
            self.agents[i].retaliate = false;
        }
        let delay = rate.saturating_add(self.scenario_rng.range(0..=2)).max(1);
        self.agents[i].scan.visit = self.tick.saturating_add(delay);
    }
}
