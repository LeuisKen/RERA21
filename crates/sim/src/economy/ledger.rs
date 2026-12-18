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
