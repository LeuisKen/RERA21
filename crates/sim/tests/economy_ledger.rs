use rera21_sim::economy::ledger::{Entry, Ledger};

#[test]
fn produce_repair_and_refund_keep_separate_totals() {
    let mut ledger = Ledger {
        balance: 100,
        ..Default::default()
    };

    assert!(ledger.apply(Entry::Produce(40)));
    assert_eq!(
        ledger,
        Ledger {
            balance: 60,
            production: 40,
            repairs: 0,
            refunded: 0,
        }
    );

    assert!(ledger.apply(Entry::Repair(15)));
    assert_eq!(
        ledger,
        Ledger {
            balance: 45,
            production: 40,
            repairs: 15,
            refunded: 0,
        }
    );

    assert!(ledger.apply(Entry::Refund(10)));
    assert_eq!(
        ledger,
        Ledger {
            balance: 55,
            production: 40,
            repairs: 15,
            refunded: 10,
        }
    );
}

#[test]
fn zero_exact_exhaust_and_overflow_boundaries() {
    let mut ledger = Ledger {
        balance: 9,
        production: 1,
        repairs: 2,
        refunded: 3,
    };

    assert!(ledger.apply(Entry::Produce(0)));
    assert!(ledger.apply(Entry::Repair(0)));
    assert!(ledger.apply(Entry::Refund(0)));
    assert_eq!(
        ledger,
        Ledger {
            balance: 9,
            production: 1,
            repairs: 2,
            refunded: 3,
        }
    );

    assert!(ledger.apply(Entry::Produce(9)));
    assert_eq!(
        (
            ledger.balance,
            ledger.production,
            ledger.repairs,
            ledger.refunded
        ),
        (0, 10, 2, 3)
    );

    let before = ledger;
    assert!(!ledger.apply(Entry::Repair(1)));
    assert_eq!(ledger, before);

    ledger.balance = 5;
    ledger.production = u64::MAX;
    let before = ledger;
    assert!(!ledger.apply(Entry::Produce(1)));
    assert_eq!(ledger, before);

    ledger.production = 0;
    ledger.balance = u64::MAX;
    ledger.refunded = 0;
    let before = ledger;
    assert!(!ledger.apply(Entry::Refund(1)));
    assert_eq!(ledger, before);

    ledger.refunded = u64::MAX;
    ledger.balance = 0;
    let before = ledger;
    assert!(!ledger.apply(Entry::Refund(1)));
    assert_eq!(ledger, before);
}
