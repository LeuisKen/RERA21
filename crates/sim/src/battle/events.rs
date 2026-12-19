//! Strong-typed simulation pulse log for match / trigger observers.
//!
//! Contiguous storage only — no dynamic event bus, string topics, or trait-object
//! dispatch. Observers set an [`EventInterest`] mask, then [`Battle::consume_events`]
//! copies pending subsystem pulses into a reusable [`EventLog`] buffer in fixed order.

use alloc::vec::Vec;

use super::abilities::AbilityPulse;
use super::detection::RadarPulse;
use super::entry::BuildingPulse;
use super::field::{CrateGrant, GasParticleView};
use super::orders::OrderEffect;
use super::{Battle, CampaignEvent};

/// Interest bits for [`Battle::consume_events`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventInterest(u16);

impl EventInterest {
    pub const NONE: Self = Self(0);
    pub const CAMPAIGN: Self = Self(1 << 0);
    pub const ABILITY: Self = Self(1 << 1);
    pub const BUILDING: Self = Self(1 << 2);
    pub const RADAR: Self = Self(1 << 3);
    pub const ORDER: Self = Self(1 << 4);
    pub const CRATE: Self = Self(1 << 5);
    pub const GAS: Self = Self(1 << 6);
    pub const ALL: Self = Self(0x7f);

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn contains(self, bit: Self) -> bool {
        self.0 & bit.0 == bit.0
    }
}

/// One typed pulse recorded for observers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimPulse {
    Campaign(CampaignEvent),
    Ability(AbilityPulse),
    Building(BuildingPulse),
    Radar(RadarPulse),
    Order(OrderEffect),
    Crate(CrateGrant),
    Gas(GasParticleView),
}

/// Reusable contiguous pulse buffer + drain scratch.
#[derive(Default)]
pub struct EventLog {
    pulses: Vec<SimPulse>,
    crate_scratch: Vec<CrateGrant>,
    gas_scratch: Vec<GasParticleView>,
}

impl EventLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pulses(&self) -> &[SimPulse] {
        self.pulses.as_slice()
    }

    pub fn clear(&mut self) {
        self.pulses.clear();
    }

    pub fn len(&self) -> usize {
        self.pulses.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pulses.is_empty()
    }
}

/// Subscription state owned by [`Battle`]: interest mask + reusable log.
#[derive(Default)]
pub(super) struct EventHub {
    interest: EventInterest,
    log: EventLog,
}

impl EventHub {
    fn with_all() -> Self {
        Self {
            interest: EventInterest::ALL,
            log: EventLog::default(),
        }
    }
}

impl Battle {
    /// Replace the observer interest mask (default [`EventInterest::ALL`]).
    pub fn set_event_interest(&mut self, interest: EventInterest) {
        self.events.interest = interest;
    }

    pub fn event_interest(&self) -> EventInterest {
        self.events.interest
    }

    /// Read pulses collected by the latest [`Battle::consume_events`] call.
    pub fn event_log(&self) -> &[SimPulse] {
        self.events.log.pulses()
    }

    pub fn clear_event_log(&mut self) {
        self.events.log.clear();
    }

    /// Pull pending subsystem pulses into the reusable log in deterministic order:
    /// campaign → ability → building → radar → order → crate → gas.
    /// Source buffers are cleared when their interest bit is set.
    ///
    /// Campaign [`CampaignEvent::Destroyed`] keeps `attacker == 0` for unsourced
    /// removals; callers must not invent a firer when forwarding to triggers.
    pub fn consume_events(&mut self) -> &[SimPulse] {
        self.events.log.clear();
        let interest = self.events.interest;

        if interest.contains(EventInterest::CAMPAIGN) {
            for &ev in self.campaign_events.iter() {
                self.events.log.pulses.push(SimPulse::Campaign(ev));
            }
            self.campaign_events.clear();
        }

        if interest.contains(EventInterest::ABILITY) {
            let n = self.ability_pulses().len();
            for i in 0..n {
                let ev = self.ability_pulses()[i];
                self.events.log.pulses.push(SimPulse::Ability(ev));
            }
            self.clear_ability_pulses();
        }

        if interest.contains(EventInterest::BUILDING) {
            let n = self.building_pulses().len();
            for i in 0..n {
                let ev = self.building_pulses()[i];
                self.events.log.pulses.push(SimPulse::Building(ev));
            }
            self.clear_building_pulses();
        }

        if interest.contains(EventInterest::RADAR) {
            let radar = self.drain_radar_pulses();
            for ev in radar {
                self.events.log.pulses.push(SimPulse::Radar(ev));
            }
        }

        if interest.contains(EventInterest::ORDER) {
            let n = self.order_effects().len();
            for i in 0..n {
                let ev = self.order_effects()[i];
                self.events.log.pulses.push(SimPulse::Order(ev));
            }
            self.clear_order_effects();
        }

        if interest.contains(EventInterest::CRATE) {
            let mut grants = core::mem::take(&mut self.events.log.crate_scratch);
            grants.clear();
            self.field_drain_crate_grants(&mut grants);
            for ev in grants.iter().copied() {
                self.events.log.pulses.push(SimPulse::Crate(ev));
            }
            grants.clear();
            self.events.log.crate_scratch = grants;
        }

        if interest.contains(EventInterest::GAS) {
            let mut gas = core::mem::take(&mut self.events.log.gas_scratch);
            gas.clear();
            self.field_drain_gas_events(&mut gas);
            for ev in gas.iter().copied() {
                self.events.log.pulses.push(SimPulse::Gas(ev));
            }
            gas.clear();
            self.events.log.gas_scratch = gas;
        }

        self.events.log.pulses()
    }
}

impl Default for EventInterest {
    fn default() -> Self {
        EventInterest::ALL
    }
}

/// Constructor helper used from [`Battle::new`].
pub(super) fn new_hub() -> EventHub {
    EventHub::with_all()
}
