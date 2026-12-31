//! House power, campaign strategy and mobile production decisions.

use super::Battle;
use crate::time::scenario::ScenarioRng;

const PROBABILITY_MAX: u32 = i32::MAX as u32 - 1;

/// A house has one outage clock. Sabotage and shields both replace its duration.
/// The house restores production when it visits the final count, before the
/// timer is published. A new outage also receives that check on its first visit.
#[derive(Clone, Copy, Debug, Default)]
pub struct PowerBlackout(u32);

impl PowerBlackout {
    pub fn restart(&mut self, frames: u32) {
        self.0 = if frames == 1 { 0 } else { frames };
    }

    pub fn advance(&mut self) {
        self.restart(self.0.saturating_sub(1));
    }

    pub fn remaining(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FactoryClass {
    Vehicle,
    Infantry,
    Aircraft,
}

/// A type requested by at least one team. The caller orders types by their
/// factory's catalog. Earlier requests have smaller queue positions.
#[derive(Clone, Copy, Debug)]
pub struct Need {
    pub product: u32,
    pub quantity: u32,
    pub first_request: u32,
}

/// The next product of one factory class. The house decides again only after
/// this product has left its factory.
#[derive(Clone, Copy, Debug)]
struct Choice {
    product: u32,
    stage: Stage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    /// The choice ends when no team needs the product any more.
    Requested,
    /// The house lacks an ore gatherer. The order stands until delivery.
    Gatherer,
    InProduction,
}

/// Mobile production is decided separately from the strategy timer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ProductionCadence {
    EveryStep,
    #[default]
    EveryEighthStep,
}

impl ProductionCadence {
    pub fn due(self, frame: u32) -> bool {
        self == Self::EveryStep || frame.is_multiple_of(8)
    }
}

#[derive(Debug)]
pub struct CampaignHouse {
    cadence: ProductionCadence,
    automated: bool,
    first_attack: u32,
    strategy_due: u32,
    low_funds: bool,
    selected: [Option<Choice>; 3],
}

/// The initial house attack clock is rolled even for non-automated houses.
pub fn initial_attack_delay(rng: &mut ScenarioRng) -> u32 {
    rng.range(450..=1800)
}

impl CampaignHouse {
    /// All houses receive an initial attack timer. Scripted orders and team
    /// triggers run on independent clocks, even before that timer expires.
    pub fn new(battle: &mut Battle, automated: bool, delay: impl FnOnce(u32) -> u32) -> Self {
        let span = initial_attack_delay(&mut battle.scenario_rng);
        Self {
            automated,
            cadence: ProductionCadence::default(),
            first_attack: delay(span),
            strategy_due: 0,
            low_funds: false,
            selected: [None; 3],
        }
    }

    pub fn with_production_cadence(mut self, cadence: ProductionCadence) -> Self {
        self.cadence = cadence;
        self
    }

    pub fn first_attack_frame(&self) -> u32 {
        self.first_attack
    }

    pub fn next_strategy_frame(&self) -> Option<u32> {
        self.automated.then_some(self.strategy_due)
    }

    pub fn low_funds(&self) -> bool {
        self.low_funds
    }

    pub fn choice(&self, class: FactoryClass) -> Option<u32> {
        self.selected[class as usize].map(|choice| choice.product)
    }

    /// An ore gatherer that no factory has started yet.
    pub fn ordered_gatherer(&self) -> Option<u32> {
        self.selected[FactoryClass::Vehicle as usize]
            .filter(|choice| choice.stage == Stage::Gatherer)
            .map(|choice| choice.product)
    }

    /// Whether the house picks a new product of this class in this frame.
    pub fn decides(&self, class: FactoryClass, frame: u32) -> bool {
        self.automated && self.cadence.due(frame) && self.choice(class).is_none()
    }

    /// A factory accepted the job. The team may lose its need before delivery.
    pub fn started(&mut self, product: u32) {
        for choice in self.selected.iter_mut().flatten() {
            if choice.product == product {
                choice.stage = Stage::InProduction;
            }
        }
    }

    /// The product leaves its factory, or the job is lost with the factory.
    pub fn finished(&mut self, product: u32) {
        for choice in &mut self.selected {
            if choice.is_some_and(|choice| choice.product == product) {
                *choice = None;
            }
        }
    }

    /// Called after the units' turn. Frame zero is the first completed turn.
    /// Resolve strategy, then the three independent production slots in order.
    /// A `gatherer` that the house lacks goes before the vehicles of all teams
    /// and needs no random value.
    pub fn advance(
        &mut self,
        battle: &mut Battle,
        frame: u32,
        credits: u32,
        fill_earliest_percent: u8,
        gatherer: Option<u32>,
        demand: [&[Need]; 3],
    ) {
        if !self.automated {
            return;
        }
        if frame >= self.strategy_due {
            self.low_funds = credits < 25;
            self.strategy_due = frame.saturating_add(105 + battle.scenario_rng.range(1..=7));
        }
        let gatherers = [gatherer, None, None];
        for ((choice, needs), gatherer) in self.selected.iter_mut().zip(demand).zip(gatherers) {
            if let Some(held) = *choice {
                if held.stage != Stage::Requested
                    || needs.iter().any(|need| need.product == held.product)
                {
                    continue;
                }
                *choice = None;
            }
            if !self.cadence.due(frame) {
                continue;
            }
            let (product, stage) = match gatherer {
                Some(product) => (Some(product), Stage::Gatherer),
                None => (
                    choose(&mut battle.scenario_rng, fill_earliest_percent, needs),
                    Stage::Requested,
                ),
            };
            *choice = product.map(|product| Choice { product, stage });
        }
    }
}

fn choose(rng: &mut ScenarioRng, percent: u8, needs: &[Need]) -> Option<u32> {
    // The policy decision precedes the empty-list check. Only the alternative
    // policy needs a second roll, and a singleton consumes no random value.
    let roll = rng.range(0..=PROBABILITY_MAX);
    if percent >= 100 || u64::from(roll) * 100 < u64::from(percent) * u64::from(PROBABILITY_MAX) {
        return needs
            .iter()
            .min_by_key(|n| n.first_request)
            .map(|n| n.product);
    }
    // A strictly larger demand starts a fresh pool. Later candidates join
    // even when they need fewer units, so the pool is a contiguous suffix.
    let mut start = 0;
    for (i, item) in needs.iter().enumerate() {
        if item.quantity > needs[start].quantity {
            start = i;
        }
    }
    let pool = &needs[start..];
    let last = u32::try_from(pool.len().checked_sub(1)?).ok()?;
    Some(pool[rng.range(0..=last) as usize].product)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn scene() -> Battle {
        let mut b = Battle::new(4, 4, vec![], vec![false; 16]);
        b.seed_scenario(3);
        b
    }

    #[test]
    fn empty_factories_still_decide_policy_and_human_house_only_initializes() {
        let mut b = scene();
        let mut human = CampaignHouse::new(&mut b, false, |n| n / 2);
        let mut cpu = CampaignHouse::new(&mut b, true, |n| n / 2);
        assert_eq!(
            (human.first_attack_frame(), cpu.first_attack_frame()),
            (257, 882)
        );
        let mut expected = b.scenario_rng.clone();
        human.advance(&mut b, 0, 0, 100, None, [&[]; 3]);
        assert_eq!(human.next_strategy_frame(), None);
        assert_eq!(b.scenario_rng, expected);
        let due = 105 + expected.range(1..=7);
        cpu.advance(&mut b, 0, 24, 100, None, [&[]; 3]);
        assert_eq!(cpu.next_strategy_frame(), Some(due));
        assert!(cpu.low_funds());
        for frame in 1..=8 {
            cpu.advance(&mut b, frame, 25, 100, None, [&[]; 3]);
        }
        for _ in 0..6 {
            expected.range(0..=PROBABILITY_MAX);
        }
        assert_eq!(b.scenario_rng, expected);
        cpu.advance(&mut b, due, 25, 100, None, [&[]; 3]);
        assert!(!cpu.low_funds());
    }

    #[test]
    fn chosen_product_holds_its_class_until_delivery_or_a_lost_need() {
        let mut b = scene();
        let mut cpu = CampaignHouse::new(&mut b, true, |n| n);
        let needs = [
            Need {
                product: 10,
                quantity: 9,
                first_request: 4,
            },
            Need {
                product: 15,
                quantity: 2,
                first_request: 1,
            },
        ];
        cpu.advance(&mut b, 0, 500, 100, None, [&needs, &[], &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(15));
        let mut expected = b.scenario_rng.clone();
        cpu.advance(&mut b, 8, 500, 0, None, [&needs, &[], &[]]);
        for _ in 0..2 {
            expected.range(0..=PROBABILITY_MAX);
        }
        assert_eq!(b.scenario_rng, expected);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(15));
        // The unit in production covers the last need of the team.
        cpu.started(15);
        cpu.advance(&mut b, 16, 500, 0, None, [&needs[..1], &[], &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(15));
        assert!(!cpu.decides(FactoryClass::Vehicle, 24));
        cpu.finished(15);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), None);
        assert!(cpu.decides(FactoryClass::Vehicle, 24));
        assert!(!cpu.decides(FactoryClass::Vehicle, 25));
        cpu.advance(&mut b, 24, 500, 0, None, [&needs[..1], &[], &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(10));
        cpu.advance(&mut b, 25, 500, 0, None, [&[], &[], &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), None);
    }

    #[test]
    fn missing_gatherer_precedes_team_vehicles_without_a_random_draw() {
        let mut b = scene();
        let mut cpu = CampaignHouse::new(&mut b, true, |n| n);
        let tank = [Need {
            product: 10,
            quantity: 3,
            first_request: 0,
        }];
        cpu.advance(&mut b, 1, 500, 100, Some(7), [&tank, &[], &[]]);
        assert_eq!(
            cpu.choice(FactoryClass::Vehicle),
            None,
            "not a decision frame"
        );
        let mut expected = b.scenario_rng.clone();
        cpu.advance(&mut b, 8, 500, 100, Some(7), [&tank, &tank, &[]]);
        for _ in 0..2 {
            expected.range(0..=PROBABILITY_MAX);
        }
        assert_eq!(b.scenario_rng, expected);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(7));
        assert_eq!(cpu.choice(FactoryClass::Infantry), Some(10));
        // The order stands when the house no longer lacks a gatherer.
        cpu.advance(&mut b, 16, 500, 100, None, [&tank, &tank, &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(7));
        assert_eq!(cpu.ordered_gatherer(), Some(7));
        cpu.started(7);
        assert_eq!(cpu.ordered_gatherer(), None);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(7));
        cpu.finished(7);
        cpu.advance(&mut b, 24, 500, 100, None, [&tank, &tank, &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(10));
    }
}
