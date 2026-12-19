//! Map house BaseNode plans: `[Houses]` order → NodeCount + `000=TYPE,x,y` rows.
//! Action 3 / ProductionBegins enables a plan; battle `effects/construction` rebuilds.
//! Autocreate / AITriggers are independent switches hosted on House AI / recruiter.
//! Preferred / base-center cells from actions 135..=138 pack as `y * 1000 + x`.

use std::collections::{BTreeMap, HashSet};

use super::{SectionIndex, entry, is_none, normalize, parse_i64};

/// Cap authored node slots; also bounds malicious `NodeCount` walks.
const MAX_NODES: usize = 256;
/// Stop scanning an oversized house section after this many entries.
const MAX_SECTION_ENTRIES: usize = 4096;
const MAX_NAME: usize = 256;
/// Exclusive map coordinate bound (matches battle `MAX_SIZE`).
const COORD_LIMIT: i32 = 2048;

/// One authored base footprint cell from a house node line.
#[derive(Debug, Clone)]
pub(crate) struct BaseNode {
    pub type_id: String,
    pub x: i32,
    pub y: i32,
}

/// Per-house scripted base plan. `job` is (node index, producer id, ready tick).
#[derive(Debug, Clone)]
pub(crate) struct BasePlan {
    pub owner: String,
    pub side: u8,
    pub enabled: bool,
    pub nodes: Vec<BaseNode>,
    pub job: Option<(usize, u32, u32)>,
    pub retry: u32,
    /// Independent starting ledger: house `Credits` × 100 (default 0).
    pub credits: u32,
}

/// In-flight TaskForce fill for a production-latched house.
/// Paid from [`BasePlan::credits`]; same-house factory exits when `done_tick` is reached.
#[derive(Debug, Clone)]
pub(crate) struct UnitProdJob {
    pub owner: String,
    pub type_id: String,
    pub type_idx: u32,
    pub producer_id: u32,
    pub done_tick: u32,
    pub cost: u32,
}

/// Read plans from map `[Houses]` order.
///
/// Houses with valid NodeCount rows get BaseNode rebuild lists. Houses without
/// NodeCount (or with zero/unusable nodes) still receive a ledger-only plan so
/// ProductionBegins / recruit fills can pay and exit from house `Credits`.
pub(super) fn read_plans(index: &SectionIndex<'_>) -> Vec<BasePlan> {
    let Some(list) = index.get("Houses") else {
        return Vec::new();
    };

    let (player_keys, ally_keys) = side_keys(index);

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, name) in list {
        let name = name.trim();
        if name.is_empty() || is_none(name) || name.len() > MAX_NAME {
            continue;
        }
        let key = normalize(name);
        if !seen.insert(key.clone()) {
            continue;
        }
        let Some(entries) = index.get(name) else {
            continue;
        };
        // Missing / zero NodeCount → empty nodes (ledger only); never skip the house.
        let nodes = read_nodes(entries).unwrap_or_default();
        let credits = read_credits(entries);
        let side = plan_side(&key, &player_keys, &ally_keys);
        out.push(BasePlan {
            owner: key,
            side,
            enabled: false,
            nodes,
            job: None,
            retry: 0,
            credits,
        });
    }
    out
}

fn side_keys(index: &SectionIndex<'_>) -> (HashSet<String>, HashSet<String>) {
    let mut player_keys = HashSet::new();
    let mut ally_keys = HashSet::new();
    let player = index
        .get("Basic")
        .and_then(|e| entry(e, "Player"))
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_none(s));
    let Some(player) = player else {
        return (player_keys, ally_keys);
    };
    let key = normalize(player);
    player_keys.insert(key.clone());
    if let Some(entries) = index.get(player) {
        push_alias(&mut player_keys, entries, "Country");
        push_alias(&mut player_keys, entries, "ParentCountry");
        if let Some(raw) = entry(entries, "Allies") {
            for part in raw.split(',') {
                let part = part.trim();
                if part.is_empty() || is_none(part) {
                    continue;
                }
                let ally = normalize(part);
                ally_keys.insert(ally.clone());
                if let Some(ae) = index.get(part) {
                    push_alias(&mut ally_keys, ae, "Country");
                    push_alias(&mut ally_keys, ae, "ParentCountry");
                }
            }
        }
    }
    for p in &player_keys {
        ally_keys.remove(p);
    }
    (player_keys, ally_keys)
}

fn push_alias(set: &mut HashSet<String>, entries: &[(String, String)], key: &str) {
    if let Some(raw) = entry(entries, key) {
        let raw = raw.trim();
        if !raw.is_empty() && !is_none(raw) && raw.len() <= MAX_NAME {
            set.insert(normalize(raw));
        }
    }
}

fn plan_side(owner: &str, player_keys: &HashSet<String>, ally_keys: &HashSet<String>) -> u8 {
    if player_keys.contains(owner) {
        0
    } else if ally_keys.contains(owner) {
        2
    } else {
        1
    }
}

/// `None` when NodeCount is missing/zero/unusable or no valid nodes remain.
fn read_nodes(entries: &[(String, String)]) -> Option<Vec<BaseNode>> {
    let node_count = entry(entries, "NodeCount").and_then(parse_node_count)?;
    if node_count == 0 {
        return None;
    }
    let limit = node_count.min(MAX_NODES);

    // One bounded pass: first key wins, sort by index, keep idx < limit.
    let mut by_idx: BTreeMap<usize, BaseNode> = BTreeMap::new();
    for (i, (key, value)) in entries.iter().enumerate() {
        if i >= MAX_SECTION_ENTRIES {
            break;
        }
        let Some(idx) = parse_node_key(key) else {
            continue;
        };
        if idx >= limit || by_idx.contains_key(&idx) {
            continue;
        }
        let Some(node) = parse_node(value) else {
            continue;
        };
        by_idx.insert(idx, node);
    }
    if by_idx.is_empty() {
        None
    } else {
        Some(by_idx.into_values().collect())
    }
}

fn read_credits(entries: &[(String, String)]) -> u32 {
    let raw = entry(entries, "Credits")
        .and_then(parse_credits)
        .unwrap_or(0);
    raw.saturating_mul(100)
}

fn parse_node_count(raw: &str) -> Option<usize> {
    let n = parse_i64(raw)?;
    if n < 0 {
        return None;
    }
    usize::try_from(n).ok()
}

fn parse_credits(raw: &str) -> Option<u32> {
    let n = parse_i64(raw)?;
    u32::try_from(n).ok()
}

fn parse_node_key(raw: &str) -> Option<usize> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    // Accept `000` / `0` / `010`; reject non-decimal and out-of-cap indices.
    let idx = t.parse::<usize>().ok()?;
    if idx >= MAX_NODES { None } else { Some(idx) }
}

fn parse_node(raw: &str) -> Option<BaseNode> {
    let mut parts = raw.split(',');
    let type_raw = parts.next()?.trim();
    if type_raw.is_empty() || is_none(type_raw) || type_raw.len() > MAX_NAME {
        return None;
    }
    let x = parse_coord(parts.next()?)?;
    let y = parse_coord(parts.next()?)?;
    Some(BaseNode {
        type_id: type_raw.to_ascii_uppercase(),
        x,
        y,
    })
}

fn parse_coord(raw: &str) -> Option<i32> {
    let n = parse_i64(raw)?;
    let n = i32::try_from(n).ok()?;
    (0..COORD_LIMIT).contains(&n).then_some(n)
}

#[cfg(test)]
mod tests {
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
        read_plans(&index)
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
        assert!(empty[1].nodes.is_empty(), "NodeCount=0 must not rebuild nodes");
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
                &[("NodeCount", "-3"), ("Credits", "10"), ("000", "NAPOWR,1,1")],
            ),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ]);
        assert_eq!(bad_count.len(), 2);
        assert!(bad_count[1].nodes.is_empty());
        assert_eq!(bad_count[1].credits, 1000);
    }

    #[test]
    fn sorts_sparse_keys_and_caps_huge_node_count() {
        let over_cap = format!("{MAX_NODES}");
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
                    (over_cap, "Z,3,3".into()),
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
        let got = read_plans(&index);
        assert_eq!(got.len(), 2);
        assert!(got[0].nodes.is_empty()); // house A: no NodeCount → ledger only
        // Indices < MAX_NODES kept in key order; over-cap key dropped.
        assert_eq!(
            got[1]
                .nodes
                .iter()
                .map(|n| n.type_id.as_str())
                .collect::<Vec<_>>(),
            vec!["A", "B", "C"]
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
}
