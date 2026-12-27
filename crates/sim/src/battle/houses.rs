//! Per-house campaign strategy and mobile production decisions.

use super::Battle;
use crate::time::scenario::ScenarioRng;

const PROBABILITY_MAX: u32 = i32::MAX as u32 - 1;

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

#[derive(Debug)]
pub struct CampaignHouse {
    automated: bool,
    first_attack: u32,
    strategy_due: u32,
    low_funds: bool,
    selected: [Option<u32>; 3],
}

impl CampaignHouse {
    /// All houses receive an initial attack timer. Scripted orders and team
    /// triggers run on independent clocks, even before that timer expires.
    pub fn new(battle: &mut Battle, automated: bool, delay: impl FnOnce(u32) -> u32) -> Self {
        let span = battle.scenario_rng.range(450..=1800);
        Self {
            automated,
            first_attack: delay(span),
            strategy_due: 0,
            low_funds: false,
            selected: [None; 3],
        }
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
        self.selected[class as usize]
    }

    /// A factory accepted the job. Only the class that held it is released.
    pub fn started(&mut self, product: u32) {
        for choice in &mut self.selected {
            if *choice == Some(product) {
                *choice = None;
            }
        }
    }

    /// House production is selected on the first frame and every eighth frame thereafter.
    pub fn production_turn(frame: u32) -> bool {
        frame % 8 == 0
    }

    /// Called after the units' turn. Frame zero is the first completed turn.
    /// Resolve strategy, then the three independent production slots in order.
    pub fn advance(
        &mut self,
        battle: &mut Battle,
        frame: u32,
        credits: u32,
        fill_earliest_percent: u8,
        demand: [&[Need]; 3],
    ) {
        if !self.automated {
            return;
        }
        if frame >= self.strategy_due {
            self.low_funds = credits < 25;
            self.strategy_due = frame.saturating_add(105 + battle.scenario_rng.range(1..=7));
        }
        for (choice, needs) in self.selected.iter_mut().zip(demand) {
            if let Some(id) = *choice {
                if needs.iter().any(|need| need.product == id) {
                    continue;
                }
                *choice = None;
            }
            if Self::production_turn(frame) {
                *choice = choose(&mut battle.scenario_rng, fill_earliest_percent, needs);
            }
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
        human.advance(&mut b, 0, 0, 100, [&[]; 3]);
        assert_eq!(human.next_strategy_frame(), None);
        assert_eq!(b.scenario_rng, expected);
        let due = 105 + expected.range(1..=7);
        cpu.advance(&mut b, 0, 24, 100, [&[]; 3]);
        assert_eq!(cpu.next_strategy_frame(), Some(due));
        assert!(cpu.low_funds());
        for frame in 1..=8 {
            cpu.advance(&mut b, frame, 25, 100, [&[]; 3]);
        }
        for _ in 0..6 {
            expected.range(0..=PROBABILITY_MAX);
        }
        assert_eq!(b.scenario_rng, expected);
        cpu.advance(&mut b, due, 25, 100, [&[]; 3]);
        assert!(!cpu.low_funds());
    }

    #[test]
    fn selected_product_survives_until_accepted_or_cancelled() {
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
        cpu.advance(&mut b, 0, 500, 100, [&needs, &[], &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(15));
        let mut expected = b.scenario_rng.clone();
        cpu.advance(&mut b, 8, 500, 0, [&needs, &[], &[]]);
        for _ in 0..2 {
            expected.range(0..=PROBABILITY_MAX);
        }
        assert_eq!(b.scenario_rng, expected);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(15));
        cpu.started(15);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), None);
        cpu.advance(&mut b, 16, 500, 0, [&needs[..1], &[], &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), Some(10));
        cpu.advance(&mut b, 17, 500, 0, [&[], &[], &[]]);
        assert_eq!(cpu.choice(FactoryClass::Vehicle), None);
    }
}
