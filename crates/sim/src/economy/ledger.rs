#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Ledger {
    pub balance: u64,
    pub production: u64,
    pub repairs: u64,
    pub refunded: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entry {
    Produce(u64),
    Repair(u64),
    Refund(u64),
}

impl Ledger {
    /// Apply one ledger entry atomically.
    ///
    /// Production and repair spend balance and accumulate their own totals.
    /// Refunds increase balance and the refund total without reducing historical
    /// production spend. Zero amounts succeed. Insufficient balance or any
    /// field overflow leaves every field unchanged and returns `false`.
    pub fn apply(&mut self, entry: Entry) -> bool {
        let next = match entry {
            Entry::Produce(amount) => {
                let balance = match self.balance.checked_sub(amount) {
                    Some(v) => v,
                    None => return false,
                };
                let production = match self.production.checked_add(amount) {
                    Some(v) => v,
                    None => return false,
                };
                Ledger {
                    balance,
                    production,
                    repairs: self.repairs,
                    refunded: self.refunded,
                }
            }
            Entry::Repair(amount) => {
                let balance = match self.balance.checked_sub(amount) {
                    Some(v) => v,
                    None => return false,
                };
                let repairs = match self.repairs.checked_add(amount) {
                    Some(v) => v,
                    None => return false,
                };
                Ledger {
                    balance,
                    production: self.production,
                    repairs,
                    refunded: self.refunded,
                }
            }
            Entry::Refund(amount) => {
                let balance = match self.balance.checked_add(amount) {
                    Some(v) => v,
                    None => return false,
                };
                let refunded = match self.refunded.checked_add(amount) {
                    Some(v) => v,
                    None => return false,
                };
                Ledger {
                    balance,
                    production: self.production,
                    repairs: self.repairs,
                    refunded,
                }
            }
        };
        *self = next;
        true
    }
}
