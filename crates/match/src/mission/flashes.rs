//! Fog-safe unit flashes for mission actions 104 / 131 (and script action 50 via ids).
//! Pending requests bind once after same-tick arrivals; later same-type spawns stay dark.
//! Presentation never emits raw cell arrays — only `flash_until` for the HUD/fog path.
//! Cameo / anim / light flashes (41 / 64..=66 / 115) stay as `MissionCue` in actions.

use std::collections::HashMap;

use super::{is_none, normalize};

const KIND_BUILDING: u8 = 2;

struct Pending {
    target: Target,
    /// An explicit zero duration clears a previous countdown.
    until: Option<u32>,
}

enum Target {
    Team { team: String, members: Vec<u32> },
    Building { type_id: String, house: usize },
}

fn deadline(tick: u32, duration: u32) -> Option<u32> {
    (duration != 0).then(|| tick.saturating_add(duration))
}

fn set_deadline(active: &mut HashMap<u32, u32>, id: u32, until: Option<u32>) {
    if let Some(end) = until {
        active.insert(id, end);
    } else {
        active.remove(&id);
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

    /// Queue a TeamType flash (action 104).
    pub(super) fn queue_team(&mut self, team_id: &str, tick: u32, duration: u32) {
        let team = normalize(team_id);
        if team.is_empty() || is_none(&team) {
            return;
        }
        self.pending.push(Pending {
            target: Target::Team {
                team,
                members: Vec::new(),
            },
            until: deadline(tick, duration),
        });
    }

    /// Queue a BuildingType flash (action 131) for the buildings of one house slot.
    pub(super) fn queue_building(
        &mut self,
        type_name: &str,
        house: usize,
        tick: u32,
        duration: u32,
    ) {
        let type_id = normalize(type_name);
        if type_id.is_empty() || is_none(&type_id) {
            return;
        }
        self.pending.push(Pending {
            target: Target::Building { type_id, house },
            until: deadline(tick, duration),
        });
    }

    /// Flash specific unit ids (script action 50). Instance-scoped via `flash_until`;
    /// does not expand to other groups of the same TeamType and never emits cell arrays.
    pub(super) fn flash_ids(&mut self, ids: &[u32], tick: u32, duration: u32) {
        let until = deadline(tick, duration);
        for &id in ids {
            set_deadline(&mut self.until, id, until);
        }
    }

    /// Resolve pending flashes against living units / team members at `tick`.
    ///
    /// Drops bound entries with exclusive end `until <= tick` before the idle check so
    /// expired flashUntil values leave snapshots. Expired pending requests are discarded
    /// without binding. Idle (no pending left to bind) skips the unit walk.
    ///
    /// `units` yields `(id, kind, typeId, owning house slot)`.
    /// `members_for` returns current TeamType members (sorted, deduped by caller).
    /// Building flashes only bind `kind == 2` of the requested house; a building
    /// without a registered owner never matches. Cleared after one bind pass.
    pub(super) fn bind<'a>(
        &mut self,
        tick: u32,
        units: impl Iterator<Item = (u32, u8, &'a str, Option<usize>)>,
        members_for: impl Fn(&str) -> Vec<u32>,
    ) {
        self.until.retain(|_, until| *until > tick);
        self.pending
            .retain(|item| item.until.is_none_or(|end| end > tick));
        if self.pending.is_empty() {
            return;
        }
        for item in &mut self.pending {
            if let Target::Team { team, members } = &mut item.target {
                *members = members_for(team);
            }
        }
        // Bind once in command order. A new request replaces the countdown,
        // including when it shortens a previous highlight.
        for (id, kind, type_id, owner) in units {
            if let Some(request) = self.pending.iter().rev().find(|item| match &item.target {
                Target::Team { members, .. } => members.binary_search(&id).is_ok(),
                Target::Building {
                    type_id: requested,
                    house,
                } => {
                    kind == KIND_BUILDING
                        && owner == Some(*house)
                        && type_id.trim().eq_ignore_ascii_case(requested)
                }
            }) {
                set_deadline(&mut self.until, id, request.until);
            }
        }
        self.pending.clear();
    }

    /// Exclusive end tick for `id`, or 0 when unbound.
    pub(super) fn flash_until(&self, id: u32) -> u32 {
        self.until.get(&id).copied().unwrap_or(0)
    }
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

/// Non-negative animation index or countdown in logic steps.
pub(super) fn parse_count(raw: &str) -> Option<u32> {
    let n = super::parse_i64(raw)?;
    u32::try_from(n).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn building_flash_binds_only_live_kind_two_at_bind_time() {
        let mut flashes = Flashes::new();
        flashes.queue_building("GAPOWR", 0, 10, 30);
        flashes.bind(
            10,
            [
                (1u32, 2u8, "gapowr", Some(0)),
                (2, 0, "E1", Some(0)),
                (3, 2, "GACNST", Some(0)),
            ]
            .into_iter(),
            |_| Vec::new(),
        );
        assert_eq!(flashes.flash_until(1), 40);
        assert_eq!(flashes.flash_until(2), 0);
        assert_eq!(flashes.flash_until(3), 0);
        // Later same-type spawn must not inherit the prior flash.
        flashes.bind(11, [(9u32, 2u8, "GAPOWR", Some(0))].into_iter(), |_| {
            Vec::new()
        });
        assert_eq!(flashes.flash_until(9), 0);
        assert_eq!(flashes.flash_until(1), 40);
    }

    #[test]
    fn building_flash_skips_other_and_unregistered_houses() {
        let mut flashes = Flashes::new();
        flashes.queue_building("GAPOWR", 1, 0, 20);
        flashes.queue_building("GAPOWR", 2, 0, 50);
        flashes.bind(
            0,
            [
                (1u32, 2u8, "GAPOWR", Some(0)),
                (2, 2, "GAPOWR", Some(1)),
                (3, 2, "GAPOWR", None),
                (4, 2, "GAPOWR", Some(2)),
            ]
            .into_iter(),
            |_| Vec::new(),
        );
        let ends = [1, 2, 3, 4].map(|id| flashes.flash_until(id));
        assert_eq!(ends, [0, 20, 0, 50]);
    }

    #[test]
    fn team_flash_intersects_members_with_living_units() {
        let mut flashes = Flashes::new();
        flashes.queue_team("tm", 5, 20);
        // A team needs no registered owner.
        flashes.bind(
            5,
            [(7u32, 0u8, "E1", None), (8, 1, "HTK", Some(3))].into_iter(),
            |team| {
                assert_eq!(team, "TM");
                vec![7, 8, 99]
            },
        );
        assert_eq!(flashes.flash_until(7), 25);
        assert_eq!(flashes.flash_until(8), 25);
        assert_eq!(flashes.flash_until(99), 0);
    }

    #[test]
    fn flash_ids_rearms_or_cancels_instance_members_only() {
        let mut flashes = Flashes::new();
        flashes.flash_ids(&[3, 5], 10, 0);
        assert_eq!(flashes.flash_until(3), 0);
        flashes.flash_ids(&[3, 5], 10, 15);
        assert_eq!(flashes.flash_until(3), 25);
        assert_eq!(flashes.flash_until(5), 25);
        assert_eq!(flashes.flash_until(9), 0);
        flashes.flash_ids(&[3], 12, 5); // until 17
        assert_eq!(flashes.flash_until(3), 17);
        flashes.flash_ids(&[3], 20, 20); // until 40
        assert_eq!(flashes.flash_until(3), 40);
        flashes.flash_ids(&[3], 21, 0);
        assert_eq!(flashes.flash_until(3), 0);
        assert_eq!(flashes.flash_until(5), 25);
    }

    #[test]
    fn flash_bind_keeps_early_requests_and_low_ids_in_large_groups() {
        let mut flashes = Flashes::new();
        flashes.queue_building("YARD", 0, 0, 15);
        for i in 1..=70 {
            flashes.queue_building(&format!("B{i}"), 0, 0, 5);
        }
        flashes.bind(
            1,
            (1..=600).map(|id| (id, KIND_BUILDING, "YARD", Some(0))),
            |_| Vec::new(),
        );
        assert_eq!(flashes.flash_until(1), 15);
        assert_eq!(flashes.flash_until(600), 15);
        flashes.bind(15, std::iter::empty(), |_| Vec::new());
        assert_eq!(flashes.flash_until(1), 0);
        assert_eq!(flashes.flash_until(600), 0);
    }

    #[test]
    fn duration_helpers_preserve_long_intervals_and_reject_invalid() {
        assert_eq!(parse_count("3601"), Some(3601));
        assert_eq!(parse_count("15"), Some(15));
        assert_eq!(parse_sidebar_slot("0"), Some(0));
        assert_eq!(parse_sidebar_slot("3"), Some(3));
        assert_eq!(parse_sidebar_slot("4"), None);
        assert_eq!(parse_count("-1"), None);
        assert_eq!(parse_count("0"), Some(0));
        assert_eq!(parse_count("12"), Some(12));
    }

    #[test]
    fn empty_or_none_names_do_not_queue() {
        let mut flashes = Flashes::new();
        flashes.queue_team("<none>", 1, 10);
        flashes.queue_building("", 0, 1, 10);
        flashes.bind(1, [(1u32, 2u8, "X", Some(0))].into_iter(), |_| vec![1]);
        assert!(flashes.until.is_empty());
    }

    #[test]
    fn bind_drops_expired_until_and_skips_expired_pending() {
        let mut flashes = Flashes::new();
        flashes.queue_building("GAPOWR", 0, 10, 30);
        flashes.bind(10, [(1u32, 2u8, "GAPOWR", Some(0))].into_iter(), |_| {
            Vec::new()
        });
        assert_eq!(flashes.flash_until(1), 40);

        // Exclusive end: still active at until - 1.
        flashes.bind(39, std::iter::empty(), |_| Vec::new());
        assert_eq!(flashes.flash_until(1), 40);

        // until <= tick removes the binding from the map.
        flashes.bind(40, std::iter::empty(), |_| Vec::new());
        assert_eq!(flashes.flash_until(1), 0);
        assert!(flashes.until.is_empty());

        // Pending whose exclusive end has already passed must not bind.
        flashes.queue_building("GAPOWR", 0, 50, 5); // until = 55
        flashes.bind(55, [(2u32, 2u8, "GAPOWR", Some(0))].into_iter(), |_| {
            Vec::new()
        });
        assert_eq!(flashes.flash_until(2), 0);
        assert!(flashes.pending.is_empty());
    }

    #[test]
    fn overlapping_flashes_use_the_latest_request() {
        let mut flashes = Flashes::new();
        flashes.queue_team("tm", 0, 10); // until 10
        flashes.bind(0, [(1u32, 0u8, "E1", None)].into_iter(), |_| vec![1]);
        assert_eq!(flashes.flash_until(1), 10);

        flashes.queue_team("tm", 5, 20); // until 25, later wins
        flashes.bind(5, [(1u32, 0u8, "E1", None)].into_iter(), |_| vec![1]);
        assert_eq!(flashes.flash_until(1), 25);

        flashes.queue_team("tm", 8, 5); // until 13
        flashes.bind(8, [(1u32, 0u8, "E1", None)].into_iter(), |_| vec![1]);
        assert_eq!(flashes.flash_until(1), 13);

        flashes.queue_team("tm", 9, 30);
        flashes.queue_team("tm", 9, 0);
        flashes.bind(9, [(1u32, 0u8, "E1", None)].into_iter(), |_| vec![1]);
        assert_eq!(flashes.flash_until(1), 0);
    }

    #[test]
    fn idle_bind_without_pending_does_not_walk_units() {
        let mut flashes = Flashes::new();
        flashes.queue_building("GAPOWR", 0, 0, 10);
        flashes.bind(0, [(1u32, 2u8, "GAPOWR", Some(0))].into_iter(), |_| {
            Vec::new()
        });
        assert_eq!(flashes.flash_until(1), 10);

        // No new pending: cull only; unit / members iterators must stay untouched.
        flashes.bind(
            10,
            std::iter::from_fn(|| panic!("idle bind must not walk units")),
            |_| panic!("idle bind must not query members"),
        );
        assert_eq!(flashes.flash_until(1), 0);

        // All-pending-expired is also idle after the filter.
        flashes.queue_building("GAPOWR", 0, 20, 3); // until 23
        flashes.bind(
            23,
            std::iter::from_fn(|| panic!("expired pending must not walk units")),
            |_| panic!("expired pending must not query members"),
        );
        assert!(flashes.until.is_empty());
        assert!(flashes.pending.is_empty());
    }
}
