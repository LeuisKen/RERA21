//! Production advances in equal stages. Cash changes only on a stage boundary.
use crate::rules::BuildRate;

const STAGES: u32 = BuildRate::STAGES;

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::battle) struct Billing {
    paid: u32,
    stage: u8,
    elapsed: u8,
}

impl Billing {
    pub(super) fn stamp(&self, state: &mut rera21_sim::battle::SyncStamp) {
        state.word(self.paid);
        state.word(u32::from(self.stage));
        state.word(u32::from(self.elapsed));
    }

    pub(in crate::battle) fn paid(&self) -> u32 {
        self.paid
    }

    pub(in crate::battle) fn ready(&self) -> bool {
        u32::from(self.stage) == STAGES
    }

    pub(in crate::battle) fn due(&self, total: u32) -> bool {
        !self.ready() && total != 0 && u32::from(self.elapsed) + 1 >= total / STAGES
    }

    pub(super) fn restart_timer(&mut self) {
        self.elapsed = 0;
    }

    /// Advance one simulation step. An unaffordable installment leaves both
    /// stage and balance intact and retries on the next timer expiration.
    pub(in crate::battle) fn advance(&mut self, cost: u32, total: u32, balance: u32) -> u32 {
        if self.ready() || total == 0 {
            return 0;
        }
        if !self.due(total) {
            self.elapsed += 1;
            return 0;
        }
        self.elapsed = 0;
        let next = self.stage + 1;
        let unpaid = cost.saturating_sub(self.paid);
        // The timer advances the stage before computing the installment.
        // The last stage completes production even if already fully paid.
        let charge = unpaid / (STAGES - u32::from(next)).max(1);
        if charge > balance {
            return 0;
        }
        self.stage = next;
        self.paid += charge;
        charge
    }

    pub(super) fn remaining(&self, total: u32) -> u32 {
        (STAGES - u32::from(self.stage)) * (total / STAGES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_installment_rounding_and_final_stage() {
        let mut bill = Billing::default();
        let mut cash = 800;
        for tick in 1..=486 {
            let debit = bill.advance(800, 486, cash);
            let stage = tick / 9;
            assert_eq!(bill.remaining(486), 486 - stage * 9);
            if tick % 9 != 0 || stage == 54 {
                assert_eq!(debit, 0);
            } else {
                assert_eq!(debit, if stage <= 48 { 15 } else { 16 });
            }
            cash -= debit;
            assert_eq!(cash + bill.paid(), 800);
            assert_eq!(bill.ready(), tick == 486);
        }
        assert_eq!(cash, 0);
        assert_eq!(bill.advance(800, 486, 800), 0);
    }

    #[test]
    fn poor_house_retries_whole_installment_on_timer_only() {
        let mut bill = Billing::default();
        for _ in 0..9 {
            assert_eq!(bill.advance(800, 486, 14), 0);
        }
        assert_eq!(bill.remaining(486), 486);
        for _ in 0..8 {
            assert_eq!(bill.advance(800, 486, 15), 0);
        }
        assert_eq!(bill.advance(800, 486, 15), 15);
        assert_eq!(bill.remaining(486), 477);
    }

    #[test]
    fn power_and_pause_preserve_completed_stages_and_paid_amount() {
        let mut bill = Billing::default();
        for _ in 0..12 {
            bill.advance(800, 486, 800);
        }
        assert_eq!(bill.paid(), 15);
        bill.restart_timer();
        for _ in 0..17 {
            assert_eq!(bill.advance(800, 972, 800), 0);
        }
        assert_eq!(bill.advance(800, 972, 800), 15);
        assert_eq!(bill.remaining(972), 52 * 18);
        for _ in 0..7 {
            bill.advance(800, 378, 800);
        }
        assert_eq!(bill.paid(), 45);
    }

    #[test]
    fn zero_cheap_and_maximum_price_advance_without_overflow() {
        for price in [0, 1, 52, 53, 54, u32::MAX] {
            let mut bill = Billing::default();
            let mut cash = price;
            let duration = STAGES * u32::from(u8::MAX);
            for i in 1..=duration {
                cash -= bill.advance(price, duration, cash);
                assert_eq!(bill.ready(), i == duration);
                assert_eq!(bill.paid(), price - cash);
            }
            assert_eq!(cash, 0);
        }
    }
}
