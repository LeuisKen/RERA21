use rera21_sim::movement::search::{SearchNode, SearchScratch};

#[test]
fn push_defaults_and_mutable_fill() {
    let mut scratch = SearchScratch::default();
    assert!(scratch.nodes().is_empty());

    let first = scratch.push(3);
    assert_eq!(
        *first,
        SearchNode {
            cell: 3,
            ..Default::default()
        }
    );
    first.parent = Some(0);
    first.cost = Some(5);
    first.closed = true;

    scratch.push(4).score = Some(9);
    assert_eq!(
        scratch.nodes(),
        &[
            SearchNode {
                cell: 3,
                parent: Some(0),
                closed: true,
                cost: Some(5),
                score: None,
                heap_index: None,
            },
            SearchNode {
                cell: 4,
                score: Some(9),
                ..Default::default()
            },
        ]
    );
}

#[test]
fn reuse_clears_parent_cost_keeps_capacity() {
    let mut scratch = SearchScratch::default();
    for cell in 0..16 {
        let node = scratch.push(cell);
        node.parent = Some(cell.saturating_sub(1));
        node.cost = Some(cell * 2);
        node.score = Some(cell * 3);
        node.closed = true;
        node.heap_index = Some(cell);
    }
    let capacity = scratch.capacity();
    assert!(capacity >= 16);

    scratch.reset();
    assert!(scratch.nodes().is_empty());
    assert_eq!(scratch.capacity(), capacity);

    // Second search must not see stale parent/cost/closed from the first pass.
    scratch.push(100);
    scratch.push(200).parent = Some(0);
    assert_eq!(
        scratch.nodes(),
        &[
            SearchNode {
                cell: 100,
                ..Default::default()
            },
            SearchNode {
                cell: 200,
                parent: Some(0),
                ..Default::default()
            },
        ]
    );

    scratch.reset();
    for cell in [7, 8, 9] {
        scratch.push(cell);
    }
    assert_eq!(
        scratch.nodes(),
        &[
            SearchNode {
                cell: 7,
                ..Default::default()
            },
            SearchNode {
                cell: 8,
                ..Default::default()
            },
            SearchNode {
                cell: 9,
                ..Default::default()
            },
        ]
    );
    assert_eq!(scratch.capacity(), capacity);
}
