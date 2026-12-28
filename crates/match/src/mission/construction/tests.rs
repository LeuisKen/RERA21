use super::*;
use crate::mission::Sections;

fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
    let mut map = Sections::new();
    for (name, entries) in rows {
        map.insert(
            (*name).to_string(),
            entries
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }
    map
}

fn plans(rows: &[(&str, &[(&str, &str)])]) -> Vec<BasePlan> {
    let secs = sections(rows);
    let index = SectionIndex::new(&secs);
    read_plans(&index, 0)
}

#[test]
fn houses_order_nodes_credits_and_side() {
    let got = plans(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[
                ("Country", "Greeks"),
                ("Allies", "GoodGuy"),
                ("Credits", "10"),
            ],
        ),
        (
            "Soviets",
            &[
                ("Country", "Russians"),
                ("Allies", "Soviets"),
                ("Credits", "50"),
                ("NodeCount", "2"),
                ("000", "napowr,8,5"),
                ("001", "NAHAND,10,5"),
            ],
        ),
        (
            "GoodGuy",
            &[
                ("Country", "Alliance"),
                ("Allies", "Greece"),
                ("Credits", "1"),
                ("NodeCount", "1"),
                ("000", "GAPOWR,3,3"),
            ],
        ),
        (
            "Houses",
            &[("0", "Greece"), ("1", "Soviets"), ("2", "GoodGuy")],
        ),
    ]);

    assert_eq!(got.len(), 3);
    // Greece has Credits but no NodeCount → ledger-only (empty nodes).
    assert_eq!(got[0].owner, "GREECE");
    assert_eq!(got[0].side, 0);
    assert!(got[0].nodes.is_empty());
    assert_eq!(got[0].credits, 1000);

    assert_eq!(got[1].owner, "SOVIETS");
    assert_eq!(got[1].side, 1);
    assert!(!got[1].enabled);
    assert!(got[1].job.is_none());
    assert_eq!(got[1].retry, 0);
    assert_eq!(got[1].credits, 5000);
    assert_eq!(got[1].nodes.len(), 2);
    assert_eq!(got[1].nodes[0].type_id, "NAPOWR");
    assert_eq!(got[1].nodes[0].x, 8);
    assert_eq!(got[1].nodes[0].y, 5);
    assert_eq!(got[1].nodes[1].type_id, "NAHAND");

    assert_eq!(got[2].owner, "GOODGUY");
    assert_eq!(got[2].side, 2);
    assert_eq!(got[2].credits, 100);
    assert_eq!(got[2].nodes[0].type_id, "GAPOWR");
}

#[test]
fn skips_duplicates_unknown_illegal_empty_and_coords() {
    let got = plans(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        (
            "Soviets",
            &[
                ("NodeCount", "8"),
                ("000", "OK,1,1"),
                ("000", "DUP,2,2"), // duplicate key → first wins
                ("001", ",3,3"),    // empty type
                ("002", "none,4,4"),
                ("003", "BAD,-1,5"),
                ("004", "BAD,5,2048"),
                ("005", "BAD,x,y"),
                ("006", "OK2,7,8"),
                ("999", "FAR,9,9"), // beyond NodeCount / cap index ignored via limit
                ("Nope", "not a node"),
            ],
        ),
        (
            "Houses",
            &[
                ("0", "Greece"),
                ("1", "Soviets"),
                ("2", "soviets"), // case-insensitive duplicate
                ("3", ""),
                ("4", "<none>"),
                ("5", "Ghost"), // no section
            ],
        ),
    ]);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].owner, "GREECE");
    assert!(got[0].nodes.is_empty());
    assert_eq!(got[1].owner, "SOVIETS");
    assert_eq!(got[1].credits, 0); // missing Credits → 0
    assert_eq!(got[1].nodes.len(), 2);
    assert_eq!(got[1].nodes[0].type_id, "OK");
    assert_eq!(got[1].nodes[0].x, 1);
    assert_eq!(got[1].nodes[1].type_id, "OK2");
    assert_eq!(got[1].nodes[1].x, 7);
}

#[test]
fn node_count_zero_or_missing_yields_ledger_only() {
    let empty = plans(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks")]),
        (
            "Soviets",
            &[("NodeCount", "0"), ("Credits", "40"), ("000", "NAPOWR,1,1")],
        ),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
    ]);
    assert_eq!(empty.len(), 2);
    assert_eq!(empty[1].owner, "SOVIETS");
    assert!(
        empty[1].nodes.is_empty(),
        "NodeCount=0 must not rebuild nodes"
    );
    assert_eq!(empty[1].credits, 4000);

    let missing = plans(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks")]),
        ("Soviets", &[("Credits", "25"), ("000", "NAPOWR,1,1")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
    ]);
    assert_eq!(missing.len(), 2);
    assert!(missing[1].nodes.is_empty());
    assert_eq!(missing[1].credits, 2500);

    let bad_count = plans(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks")]),
        (
            "Soviets",
            &[
                ("NodeCount", "-3"),
                ("Credits", "10"),
                ("000", "NAPOWR,1,1"),
            ],
        ),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
    ]);
    assert_eq!(bad_count.len(), 2);
    assert!(bad_count[1].nodes.is_empty());
    assert_eq!(bad_count[1].credits, 1000);
}

#[test]
fn sorts_sparse_keys_without_allocating_the_claimed_node_count() {
    let mut rows: Vec<(String, Vec<(String, String)>)> = vec![
        ("Basic".into(), vec![("Player".into(), "A".into())]),
        ("A".into(), vec![("Allies".into(), "A".into())]),
        (
            "B".into(),
            vec![
                ("NodeCount".into(), "999999".into()),
                ("002".into(), "C,2,2".into()),
                ("000".into(), "A,0,0".into()),
                ("001".into(), "B,1,1".into()),
                ("512".into(), "Z,3,3".into()),
                ("999999".into(), "OUT,4,4".into()),
            ],
        ),
        (
            "Houses".into(),
            vec![("0".into(), "A".into()), ("1".into(), "B".into())],
        ),
    ];
    let mut secs = Sections::new();
    for (name, entries) in rows.drain(..) {
        secs.insert(name, entries);
    }
    let index = SectionIndex::new(&secs);
    let got = read_plans(&index, 0);
    assert_eq!(got.len(), 2);
    assert!(got[0].nodes.is_empty()); // house A: no NodeCount → ledger only
    assert_eq!(
        got[1]
            .nodes
            .iter()
            .map(|n| n.type_id.as_str())
            .collect::<Vec<_>>(),
        vec!["A", "B", "C", "Z"]
    );
}

#[test]
fn player_house_plan_gets_side_zero() {
    let got = plans(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[
                ("Country", "Greeks"),
                ("Allies", "Greece"),
                ("Credits", "2"),
                ("NodeCount", "1"),
                ("0", "GAPOWR,4,4"), // unpadded key accepted
            ],
        ),
        ("Houses", &[("0", "Greece")]),
    ]);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].side, 0);
    assert_eq!(got[0].credits, 200);
    assert_eq!(got[0].nodes[0].x, 4);
}
