//! Fog-safe unit flashes for mission actions 104 / 131 (and script action 50 via ids).
//! Pending requests bind once after same-tick arrivals; later same-type spawns stay dark.
//! Presentation never emits raw cell arrays — only `flash_until` for the HUD/fog path.
//! Cameo / anim / light flashes (41 / 64..=66 / 115) stay as `MissionCue` in actions.

use std::collections::{BTreeMap, HashMap};

use super::{is_none, normalize};

const MAX_FLASH_DURATION: u32 = 3600;
const MAX_PENDING: usize = 64;
const MAX_BOUND: usize = 512;
const KIND_BUILDING: u8 = 2;

#[derive(Clone)]
enum Pending {
    Team { team: String, until: u32 },
    Building { type_id: String, until: u32 },
}

impl Pending {
    fn until(&self) -> u32 {
        match self {
            Pending::Team { until, .. } | Pending::Building { until, .. } => *until,
        }
    }
}

/// Tracks exclusive end ticks for scripted unit flashes.
#[derive(Default)]
pub(super) struct Flashes {
    pending: Vec<Pending>,
    /// Unit id → exclusive end tick (0 = none).
    until: HashMap<u32, u32>,
}

impl Flashes {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Queue a TeamType flash (action 104). `duration` must already be positive.
    pub(super) fn queue_team(&mut self, team_id: &str, tick: u32, duration: u32) {
        let team = normalize(team_id);
        if team.is_empty() || is_none(&team) {
            return;
        }
        let duration = duration.min(MAX_FLASH_DURATION);
        if duration == 0 {
            return;
        }
        let until = tick.saturating_add(duration);
        self.push_pending(Pending::Team { team, until });
    }

    /// Queue a BuildingType flash (action 131). `duration` must already be positive.
    pub(super) fn queue_building(&mut self, type_name: &str, tick: u32, duration: u32) {
        let type_id = normalize(type_name);
        if type_id.is_empty() || is_none(&type_id) {
            return;
        }
        let duration = duration.min(MAX_FLASH_DURATION);
        if duration == 0 {
            return;
        }
        let until = tick.saturating_add(duration);
        self.push_pending(Pending::Building { type_id, until });
    }

    /// Flash specific unit ids (script action 50). Instance-scoped via `flash_until`;
    /// does not expand to other groups of the same TeamType and never emits cell arrays.
    pub(super) fn flash_ids(&mut self, ids: &[u32], tick: u32, duration: u32) {
        let duration = duration.min(MAX_FLASH_DURATION);
        if duration == 0 || ids.is_empty() {
            return;
        }
        let until = tick.saturating_add(duration);
        for &id in ids {
            self.set_until(id, until);
        }
        self.prune_cap();
    }

    /// Resolve pending flashes against living units / team members at `tick`.
    ///
    /// Drops bound entries with exclusive end `until <= tick` before the idle check so
    /// expired flashUntil values leave snapshots. Expired pending requests are discarded
    /// without binding. Idle (no pending left to bind) skips the unit walk.
    ///
    /// `members_for` returns current TeamType members (sorted, deduped by caller).
    /// Building flashes only bind `kind == 2`. Cleared after one bind pass.
    pub(super) fn bind<'a>(
        &mut self,
        tick: u32,
        units: impl Iterator<Item = (u32, u8, &'a str)>,
        members_for: impl Fn(&str) -> Vec<u32>,
    ) {
        self.until.retain(|_, until| *until > tick);
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let pending: Vec<Pending> = pending
            .into_iter()
            .filter(|item| item.until() > tick)
            .collect();
        if pending.is_empty() {
            return;
        }
        let mut living: BTreeMap<u32, (u8, String)> = BTreeMap::new();
        for (id, kind, type_id) in units {
            let key = normalize(type_id);
            living.insert(id, (kind, key));
        }
        for item in pending {
            match item {
                Pending::Team { team, until } => {
                    for id in members_for(&team) {
                        if living.contains_key(&id) {
                            self.set_until(id, until);
                        }
                    }
                }
                Pending::Building { type_id, until } => {
                    for (&id, (kind, tid)) in &living {
                        if *kind == KIND_BUILDING && *tid == type_id {
                            self.set_until(id, until);
                        }
                    }
                }
            }
        }
        self.prune_cap();
    }

    /// Exclusive end tick for `id`, or 0 when unbound.
    pub(super) fn flash_until(&self, id: u32) -> u32 {
        self.until.get(&id).copied().unwrap_or(0)
    }

    fn push_pending(&mut self, item: Pending) {
        if self.pending.len() >= MAX_PENDING {
            self.pending.remove(0);
        }
        self.pending.push(item);
    }

    fn set_until(&mut self, id: u32, until: u32) {
        if until == 0 {
            return;
        }
        let entry = self.until.entry(id).or_insert(0);
        if until > *entry {
            *entry = until;
        }
    }

    fn prune_cap(&mut self) {
        if self.until.len() <= MAX_BOUND {
            return;
        }
        // Drop lowest ids first so deterministic overflow stays bounded.
        let mut ids: Vec<u32> = self.until.keys().copied().collect();
        ids.sort_unstable();
        let drop_n = self.until.len() - MAX_BOUND;
        for id in ids.into_iter().take(drop_n) {
            self.until.remove(&id);
        }
    }
}

/// Cap authored flash durations at 3600 ticks; reject non-positive values.
pub(super) fn parse_flash_duration(raw: &str) -> Option<u32> {
    let n = super::parse_i64(raw)?;
    if n <= 0 {
        return None;
    }
    let n = u32::try_from(n).ok()?;
    Some(n.min(MAX_FLASH_DURATION))
}

/// Sidebar tab slot for action 114: only 0..=3.
pub(super) fn parse_sidebar_slot(raw: &str) -> Option<u32> {
    let n = super::parse_i64(raw)?;
    if (0..=3).contains(&n) {
        Some(n as u32)
    } else {
        None
    }
}

/// Non-negative animation index for action 41.
pub(super) fn parse_anim_index(raw: &str) -> Option<u32> {
    let n = super::parse_i64(raw)?;
    u32::try_from(n).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn building_flash_binds_only_live_kind_two_at_bind_time() {
        let mut flashes = Flashes::new();
        flashes.queue_building("GAPOWR", 10, 30);
        flashes.bind(
            10,
            [(1u32, 2u8, "gapowr"), (2, 0, "E1"), (3, 2, "GACNST")].into_iter(),
            |_| Vec::new(),
        );
        assert_eq!(flashes.flash_until(1), 40);
        assert_eq!(flashes.flash_until(2), 0);
        assert_eq!(flashes.flash_until(3), 0);
        // Later same-type spawn must not inherit the prior flash.
        flashes.bind(11, [(9u32, 2u8, "GAPOWR")].into_iter(), |_| Vec::new());
        assert_eq!(flashes.flash_until(9), 0);
        assert_eq!(flashes.flash_until(1), 40);
    }

    #[test]
    fn team_flash_intersects_members_with_living_units() {
        let mut flashes = Flashes::new();
        flashes.queue_team("tm", 5, 20);
        flashes.bind(5, [(7u32, 0u8, "E1"), (8, 1, "HTK")].into_iter(), |team| {
            assert_eq!(team, "TM");
            vec![7, 8, 99]
        });
        assert_eq!(flashes.flash_until(7), 25);
        assert_eq!(flashes.flash_until(8), 25);
        assert_eq!(flashes.flash_until(99), 0);
    }

    #[test]
    fn flash_ids_sets_instance_members_only_and_rejects_zero() {
        let mut flashes = Flashes::new();
        flashes.flash_ids(&[3, 5], 10, 0);
        assert_eq!(flashes.flash_until(3), 0);
        flashes.flash_ids(&[3, 5], 10, 15);
        assert_eq!(flashes.flash_until(3), 25);
        assert_eq!(flashes.flash_until(5), 25);
        assert_eq!(flashes.flash_until(9), 0);
        // Later deadline wins; earlier must not shrink.
        flashes.flash_ids(&[3], 12, 5); // until 17
        assert_eq!(flashes.flash_until(3), 25);
        flashes.flash_ids(&[3], 20, 20); // until 40
        assert_eq!(flashes.flash_until(3), 40);
    }

    #[test]
    fn duration_helpers_reject_invalid_and_cap() {
        assert_eq!(parse_flash_duration("0"), None);
        assert_eq!(parse_flash_duration("-1"), None);
        assert_eq!(parse_flash_duration("3601"), Some(3600));
        assert_eq!(parse_flash_duration("15"), Some(15));
        assert_eq!(parse_sidebar_slot("0"), Some(0));
        assert_eq!(parse_sidebar_slot("3"), Some(3));
        assert_eq!(parse_sidebar_slot("4"), None);
        assert_eq!(parse_anim_index("-1"), None);
        assert_eq!(parse_anim_index("0"), Some(0));
        assert_eq!(parse_anim_index("12"), Some(12));
    }

    #[test]
    fn empty_or_none_names_do_not_queue() {
        let mut flashes = Flashes::new();
        flashes.queue_team("<none>", 1, 10);
        flashes.queue_building("", 1, 10);
        flashes.bind(1, [(1u32, 2u8, "X")].into_iter(), |_| vec![1]);
        assert!(flashes.until.is_empty());
    }

    #[test]
    fn bind_drops_expired_until_and_skips_expired_pending() {
        let mut flashes = Flashes::new();
        flashes.queue_building("GAPOWR", 10, 30);
        flashes.bind(10, [(1u32, 2u8, "GAPOWR")].into_iter(), |_| Vec::new());
        assert_eq!(flashes.flash_until(1), 40);

        // Exclusive end: still active at until - 1.
        flashes.bind(39, std::iter::empty(), |_| Vec::new());
        assert_eq!(flashes.flash_until(1), 40);

        // until <= tick removes the binding from the map.
        flashes.bind(40, std::iter::empty(), |_| Vec::new());
        assert_eq!(flashes.flash_until(1), 0);
        assert!(flashes.until.is_empty());

        // Pending whose exclusive end has already passed must not bind.
        flashes.queue_building("GAPOWR", 50, 5); // until = 55
        flashes.bind(55, [(2u32, 2u8, "GAPOWR")].into_iter(), |_| Vec::new());
        assert_eq!(flashes.flash_until(2), 0);
        assert!(flashes.pending.is_empty());
    }

    #[test]
    fn overlapping_flashes_keep_later_deadline() {
        let mut flashes = Flashes::new();
        flashes.queue_team("tm", 0, 10); // until 10
        flashes.bind(0, [(1u32, 0u8, "E1")].into_iter(), |_| vec![1]);
        assert_eq!(flashes.flash_until(1), 10);

        flashes.queue_team("tm", 5, 20); // until 25, later wins
        flashes.bind(5, [(1u32, 0u8, "E1")].into_iter(), |_| vec![1]);
        assert_eq!(flashes.flash_until(1), 25);

        flashes.queue_team("tm", 8, 5); // until 13, earlier must not shrink
        flashes.bind(8, [(1u32, 0u8, "E1")].into_iter(), |_| vec![1]);
        assert_eq!(flashes.flash_until(1), 25);
    }

    #[test]
    fn idle_bind_without_pending_does_not_walk_units() {
        let mut flashes = Flashes::new();
        flashes.queue_building("GAPOWR", 0, 10);
        flashes.bind(0, [(1u32, 2u8, "GAPOWR")].into_iter(), |_| Vec::new());
        assert_eq!(flashes.flash_until(1), 10);

        // No new pending: cull only; unit / members iterators must stay untouched.
        flashes.bind(
            10,
            std::iter::from_fn(|| panic!("idle bind must not walk units")),
            |_| panic!("idle bind must not query members"),
        );
        assert_eq!(flashes.flash_until(1), 0);

        // All-pending-expired is also idle after the filter.
        flashes.queue_building("GAPOWR", 20, 3); // until 23
        flashes.bind(
            23,
            std::iter::from_fn(|| panic!("expired pending must not walk units")),
            |_| panic!("expired pending must not query members"),
        );
        assert!(flashes.until.is_empty());
        assert!(flashes.pending.is_empty());
    }
}
