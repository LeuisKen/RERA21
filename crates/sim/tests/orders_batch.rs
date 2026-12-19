use rera21_sim::orders::batch::ActionBatch;

#[test]
fn consecutive_empty_batches_clear_ready() {
    let mut batch = ActionBatch {
        pending: Vec::<u8>::new(),
        ready: vec![1, 2],
    };
    assert!(batch.dequeue_all().is_empty());
    assert!(batch.ready.is_empty());
    assert!(batch.pending.is_empty());
    assert!(batch.dequeue_all().is_empty());
    assert!(batch.ready.is_empty());
}

#[test]
fn non_copy_values_keep_order_and_capacity() {
    #[derive(Debug, Eq, PartialEq)]
    struct Token(String);

    let mut batch = ActionBatch {
        pending: vec![Token("a".into()), Token("a".into()), Token("b".into())],
        ready: Vec::with_capacity(8),
    };
    let pending_cap = batch.pending.capacity();
    let ready_cap = batch.ready.capacity();
    assert_eq!(
        batch.dequeue_all(),
        &[Token("a".into()), Token("a".into()), Token("b".into())]
    );
    assert!(batch.pending.is_empty());
    assert!(batch.pending.capacity() >= ready_cap);
    assert!(batch.ready.capacity() >= pending_cap);

    batch.pending.push(Token("c".into()));
    assert_eq!(batch.dequeue_all(), &[Token("c".into())]);
    assert!(batch.pending.is_empty());
}
