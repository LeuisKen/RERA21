//! Map house BaseNode plans: `[Houses]` order → NodeCount + `000=TYPE,x,y` rows.
//! House IQ and ProductionBegins enable plans; battle `effects/construction` rebuilds.
//! Autocreate / AITriggers are independent switches hosted on House AI / recruiter.
//! Preferred / base-center cells from actions 135..=138 pack as `y * 1000 + x`.

use std::collections::{BTreeMap, HashSet};

use super::{SectionIndex, entry, is_none, normalize, parse_i64};
use crate::battle::houses::CampaignCharge;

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

/// Per-house scripted base plan. `job` is (node index, producer id, payment progress).
#[derive(Debug, Clone)]
pub(crate) struct BasePlan {
    pub owner: String,
    pub side: u8,
    pub iq: u8,
    pub enabled: bool,
    /// Explicit activation can request the first site before the next house visit.
    pub start_requested: bool,
    pub nodes: Vec<BaseNode>,
    pub job: Option<(usize, u32, CampaignCharge)>,
    pub retry: u32,
    /// Starting ledger including any player-controlled campaign money adjustment.
    pub credits: u32,
}

impl BasePlan {
    pub(super) fn request_start(&mut self, side: u8) {
        if !self.enabled {
            self.start_requested = true;
            self.enabled = true;
        }
        self.side = side;
    }
}

/// In-flight TaskForce fill for a production-latched house.
/// Paid from [`BasePlan::credits`]; only a temporary refusal retains the paid product.
#[derive(Debug, Clone)]
pub(crate) struct UnitProdJob {
    pub owner: String,
    pub type_id: String,
    pub house_slot: u32,
    pub type_idx: u32,
    pub producer_id: u32,
    pub charge: CampaignCharge,
    pub retry: u32,
}

/// Read plans from map `[Houses]` order.
///
/// Houses with valid NodeCount rows get BaseNode rebuild lists. Houses without
/// NodeCount (or with zero/unusable nodes) still receive a ledger-only plan so
/// ProductionBegins / recruit fills can pay and exit from house `Credits`.
pub(super) fn read_plans(index: &SectionIndex<'_>, credit_delta: i32) -> Vec<BasePlan> {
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
        let credits = read_credits(entries, credit_delta);
        let side = plan_side(&key, &player_keys, &ally_keys);
        out.push(BasePlan {
            owner: key,
            side,
            iq: entry(entries, "IQ")
                .and_then(parse_i64)
                .unwrap_or(0)
                .clamp(0, i64::from(u8::MAX)) as u8,
            enabled: false,
            start_requested: false,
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
    // Allocate only for supplied valid nodes, even with a sparse or huge NodeCount.
    let mut by_idx: BTreeMap<usize, BaseNode> = BTreeMap::new();
    for (key, value) in entries {
        let Some(idx) = parse_node_key(key) else {
            continue;
        };
        if idx >= node_count || by_idx.contains_key(&idx) {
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

/// The map expresses Credits in hundreds, but the difficulty delta is in cash.
pub(super) fn read_credits(entries: &[(String, String)], credit_delta: i32) -> u32 {
    let raw = entry(entries, "Credits")
        .and_then(parse_credits)
        .unwrap_or(0);
    let balance = raw.saturating_mul(100);
    if credit_delta != 0 && entry(entries, "PlayerControl").is_some_and(super::parse_bool_flag) {
        balance.saturating_add_signed(credit_delta)
    } else {
        balance
    }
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
    t.parse::<usize>().ok()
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
mod tests;
