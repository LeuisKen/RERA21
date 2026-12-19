use rera21_sim::orders::undo::Order;

fn order(actor: u16, sequence: u32) -> Order {
    Order { actor, sequence }
}

#[test]
fn empty_queue_returns_none() {
    let mut q: Vec<Order> = Vec::new();
    assert_eq!(Order::undo(&mut q, 1), None);
    assert!(q.is_empty());
}

#[test]
fn same_actor_pops_tail_only() {
    let first = order(3, 10);
    let second = order(3, 11);
    let mut q = vec![first, second];
    assert_eq!(Order::undo(&mut q, 3), Some(second));
    assert_eq!(q, [first]);
    assert_eq!(Order::undo(&mut q, 3), Some(first));
    assert!(q.is_empty());
}

#[test]
fn blocked_by_other_actor_at_tail() {
    let mine = order(1, 1);
    let other = order(2, 2);
    let mut q = vec![mine, other];
    assert_eq!(Order::undo(&mut q, 1), None);
    assert_eq!(q, [mine, other]);
    assert_eq!(Order::undo(&mut q, 9), None);
    assert_eq!(q, [mine, other]);
}
