//! When a computer house orders another ore gatherer. The houses of a mission
//! and the opponents of a skirmish follow the same rule.

use super::{Battle, Rules, Techno, Unit, UnitMeta};
use std::collections::HashMap;

/// Default `[IQ] Harvester` threshold.
pub(super) const DEFAULT_IQ_HARVESTER: u8 = 2;

/// Living objects of one house that take or bring ore. A deployed slave miner
/// does both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct OreFleet {
    pub refineries: u32,
    pub gatherers: u32,
}

impl OreFleet {
    /// `Refinery=yes` and `Harvester=yes` stand in for the resource keys, which
    /// Red Alert 2 does not have.
    pub fn note(&mut self, rules: &Rules, techno: &Techno) {
        let flags = rules.resource_flags(techno.index);
        self.refineries += u32::from(flags.destination || techno.refinery);
        self.gatherers += u32::from(flags.gatherer || techno.harvester);
    }

    pub fn of(
        battle: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        owned: impl Fn(&Unit) -> bool,
    ) -> Self {
        let mut fleet = Self::default();
        for unit in battle.units() {
            if unit.hp > 0
                && owned(unit)
                && let Some(techno) = super::techno_for(meta, rules, unit.id)
            {
                fleet.note(rules, techno);
            }
        }
        fleet
    }
}

/// What the deciding house can buy and how far its rules let it go.
pub(super) struct GathererPolicy<'a> {
    /// Vehicle of `HarvesterUnit` for this house. None for slave miners.
    pub miner: Option<&'a Techno>,
    pub refinery: Option<&'a Techno>,
    /// Row of the difficulty lists: hard, normal, easy.
    pub row: usize,
    /// The IQ of the house reaches `[IQ] Harvester`.
    pub replaces: bool,
    /// A harvester of this house has already searched for ore in vain. The
    /// house never orders a second one after that. See [`starts_in_vain`].
    pub ore_short: bool,
    pub tech_level: i32,
}

impl<'a> GathererPolicy<'a> {
    /// The type that the house lacks. Its price does not matter here: the
    /// factory starts early and collects the rest from later income.
    pub fn wanted(&self, rules: &'a Rules, fleet: OreFleet) -> Option<&'a Techno> {
        let slave_miners = rules.ai_slave_miner_number[self.row];
        let Some(miner) = self.miner else {
            // IQ, ore and tech level only restrict the ordinary harvester.
            return rules
                .get(&self.refinery?.undeploys_into)
                .filter(|_| fleet.gatherers < slave_miners);
        };
        let quota = if self.refinery.is_some() {
            fleet
                .refineries
                .saturating_mul(rules.harvesters_per_refinery[self.row])
        } else {
            slave_miners
        };
        (self.replaces
            && !self.ore_short
            && fleet.gatherers < quota
            && (0..=self.tech_level).contains(&miner.tech_level))
        .then_some(miner)
    }
}

/// A new harvester starts its first search inside the War Factory. It reaches no
/// ore from there, gives up, and searches again only after it has left. The
/// reference client counts this as a search in vain, so each house replaces lost
/// harvesters only until the first new one is delivered. The free harvester of a
/// refinery starts outside and does not count. A slave miner never counts.
pub(super) fn starts_in_vain(rules: &Rules, product: &Techno) -> bool {
    rules.miner_profile(&product.id).is_some()
}

#[cfg(test)]
mod tests;
