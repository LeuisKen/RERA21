//! Campaign trigger condition dispatch.
//!
//! Nothing reports the discovery of a house (5) or the pickup of a crate (49, 50)
//! yet, so these conditions never hold. The conditions for spies (2, 53, 54) are
//! missing.

use super::{Mission, PopCheck, TICKS_PER_SECOND, TriggerEvent};

/// What the battle has reported for the conditions.
#[derive(Default)]
pub(super) struct State {
    /// Units that picked up a crate since the last check (event 49).
    crate_pickers: Vec<u32>,
    /// Whether any unit picked up a crate since the last check (event 50).
    crate_any: bool,
    /// Houses that the player has seen, by population slot (event 5).
    house_discovered: Vec<bool>,
    /// Field ambient light in centi-units (0..=10000 for 0.00..=100.00).
    /// `None` until the first observation.
    ambient: Option<i32>,
    /// Previous sample for edge detection (45 / 46).
    ambient_prev: Option<i32>,
}

impl Mission {
    /// Drop what holds for one check of the triggers only: picked up crates and
    /// the edge of the ambient light.
    pub(super) fn clear_condition_pulses(&mut self) {
        self.conds.crate_pickers.clear();
        self.conds.crate_any = false;
        if let Some(cur) = self.conds.ambient {
            self.conds.ambient_prev = Some(cur);
        }
    }

    /// A unit picked up a crate. Event 49 holds for the triggers of its own tag.
    #[expect(
        dead_code,
        reason = "Not connected yet: nothing reports a crate pickup to the mission"
    )]
    pub(crate) fn observe_crate_pickup(&mut self, unit: u32) {
        self.conds.crate_any = true;
        self.conds.crate_pickers.push(unit);
    }

    /// The player has seen an object of the house. This holds for the rest of the mission.
    #[expect(
        dead_code,
        reason = "Not connected yet: nothing reports that the player has seen a house"
    )]
    pub(crate) fn observe_house_discovered(&mut self, house_slot: usize) {
        let seen = &mut self.conds.house_discovered;
        if seen.len() <= house_slot {
            seen.resize(house_slot + 1, false);
        }
        seen[house_slot] = true;
    }

    /// Absolute ambient intensity percent ×100 from live field lighting.
    /// Edge conditions 45 / 46 compare against the previous sample.
    pub(crate) fn observe_ambient(&mut self, centi: i32) {
        if self.conds.ambient.is_none() {
            self.conds.ambient_prev = Some(centi);
        }
        self.conds.ambient = Some(centi);
    }

    pub(super) fn conditions_met(&self, idx: usize, tick: u32) -> bool {
        let t = &self.triggers[idx];
        if t.finished
            || t.disabled
            || t.destroyed
            || (t.difficulty_bits & self.difficulty_mask) == 0
        {
            return false;
        }
        if t.events.is_empty() {
            return false;
        }
        let mut any_known = false;
        for (event_index, ev) in t.events.iter().enumerate() {
            if !self.condition_holds(idx, event_index, ev, tick) {
                return false;
            }
            any_known = true;
        }
        if !any_known {
            return false;
        }
        // Edge latch: after a successful fire until reset, timers/AnyEvent stay held off.
        if t.fired_edge {
            return false;
        }
        true
    }

    /// Evaluate one authored event. Unknown / factory-invalid kinds block the trigger.
    fn condition_holds(
        &self,
        idx: usize,
        event_index: usize,
        ev: &TriggerEvent,
        tick: u32,
    ) -> bool {
        let t = &self.triggers[idx];
        match ev.kind {
            0 => {
                // NoEvent: never satisfied.
                false
            }
            8 => true, // AnyEvent
            13 => {
                let threshold = (ev.param.max(0) as u64).saturating_mul(TICKS_PER_SECOND as u64);
                let elapsed = tick.saturating_sub(t.timer_origin) as u64;
                elapsed >= threshold
            }
            51 => self
                .delays
                .ready(idx, event_index, tick, t.timer_origin, ev.param),
            17 | 30 | 58 => self.grid_matches(idx, ev.kind, ev.param),
            15 | 16 | 55 | 56 => self.loss_matches(idx, ev.kind, ev.param),
            47 => {
                let threshold = (ev.param.max(0) as u64).saturating_mul(TICKS_PER_SECOND as u64);
                (tick as u64) >= threshold
            }
            27 => {
                let id = ev.param.max(0) as u32;
                self.globals.get(&id).copied().unwrap_or(false)
            }
            28 => {
                let id = ev.param.max(0) as u32;
                !self.globals.get(&id).copied().unwrap_or(false)
            }
            36 => {
                let id = ev.param.max(0) as u32;
                self.locals.get(&id).copied().unwrap_or(false)
            }
            37 => {
                let id = ev.param.max(0) as u32;
                !self.locals.get(&id).copied().unwrap_or(false)
            }
            14 => self.countdown.expired(tick),
            9 => self.house_population_cleared(ev.param, PopCheck::Units),
            10 => self.house_population_cleared(ev.param, PopCheck::Buildings),
            11 => self.house_population_cleared(ev.param, PopCheck::All),
            12 => {
                let threshold = ev.param.max(0) as u32;
                self.player_credits > threshold
            }
            52 => {
                let threshold = ev.param.max(0) as u32;
                self.player_credits < threshold
            }
            1
            | 4
            | 6
            | 7
            | 19
            | 20
            | 21
            | 22
            | 25
            | 26
            | 29
            | 32
            | 33
            | 34
            | 38..=44
            | 48
            | 57
            | 59 => self.world_event_matches(idx, ev),
            60 => self.tech_type_exists(ev),
            61 => self.tech_type_absent(ev),
            5 => self.house_discovered_matches(ev.param),
            // Tag-aware bridge collapse (world BridgeState + CellTags); never any-pulse.
            31 => self.bridge_event_matches(idx),
            45 => self.ambient_edge(ev.param, AmbientEdge::Below),
            46 => self.ambient_edge(ev.param, AmbientEdge::Above),
            49 => self.crate_picker_matches(idx),
            50 => self.conds.crate_any,
            // Factory-unhandled / unsupported: block (never skip into a false win).
            _ => false,
        }
    }

    fn house_discovered_matches(&self, house_id: i64) -> bool {
        self.house_by_id
            .get(&house_id)
            .and_then(|key| self.house_pop_index.get(key))
            .and_then(|&slot| self.conds.house_discovered.get(slot).copied())
            .unwrap_or(false)
    }

    fn crate_picker_matches(&self, idx: usize) -> bool {
        let pickers = &self.conds.crate_pickers;
        !pickers.is_empty()
            && self
                .world
                .tagged_ids(idx)
                .iter()
                .any(|id| pickers.contains(id))
    }

    fn ambient_edge(&self, param: i64, edge: AmbientEdge) -> bool {
        let Some(prev) = self.conds.ambient_prev else {
            return false;
        };
        let Some(cur) = self.conds.ambient else {
            return false;
        };
        if prev == cur {
            return false;
        }
        // P2 is percent; compare in centi-units.
        let threshold = param
            .saturating_mul(100)
            .clamp(i32::MIN.into(), i32::MAX.into()) as i32;
        match edge {
            AmbientEdge::Below => cur <= threshold && prev > threshold,
            AmbientEdge::Above => cur >= threshold && prev < threshold,
        }
    }

    /// Resolve the `house` argument for `world.matches` without inventing slots.
    ///
    /// Events 1 / 59 / 44 / 25 / 26: `param` is a house id (`-1` → wildcard `None`).
    /// Events 32 / 57 / 19 / 20 / 21 / 22 / 34: trigger owner house slot.
    /// Events 4 / 33 / 38..=43 and other world kinds pass `None`.
    /// Unresolved house / missing owner never counts as satisfied.
    pub(super) fn world_event_matches(&self, idx: usize, ev: &TriggerEvent) -> bool {
        let house = match ev.kind {
            1 | 59 | 44 | 25 | 26 => {
                if ev.param == -1 {
                    None
                } else {
                    let Some(key) = self.house_by_id.get(&ev.param) else {
                        return false;
                    };
                    let Some(&slot) = self.house_pop_index.get(key) else {
                        return false;
                    };
                    Some(slot)
                }
            }
            32 | 57 | 19 | 20 | 21 | 22 | 34 => {
                let Some(slot) = self.triggers.get(idx).and_then(|t| t.owner_house) else {
                    return false;
                };
                Some(slot)
            }
            _ => None,
        };
        self.world.matches(idx, ev.kind, ev.param, house)
    }

    /// True only when the house resolved, has appeared on-map, and matching stock is gone.
    pub(super) fn house_population_cleared(&self, house_id: i64, check: PopCheck) -> bool {
        let Some(key) = self.house_by_id.get(&house_id) else {
            return false;
        };
        let Some(&idx) = self.house_pop_index.get(key) else {
            return false;
        };
        let Some(pop) = self.house_pops.get(idx) else {
            return false;
        };
        if !pop.ever_seen {
            return false;
        }
        match check {
            PopCheck::Units => pop.units == 0,
            PopCheck::Buildings => pop.buildings == 0,
            PopCheck::All => pop.units == 0 && pop.buildings == 0,
        }
    }

    pub(super) fn tech_type_obs(&self, ev: &TriggerEvent) -> Option<&super::TechTypeObs> {
        let name = ev.type_name.as_deref()?;
        let obs = self.tech_types.get(&super::normalize(name))?;
        if !obs.known {
            return None;
        }
        Some(obs)
    }

    pub(super) fn tech_type_exists(&self, ev: &TriggerEvent) -> bool {
        let Some(obs) = self.tech_type_obs(ev) else {
            return false;
        };
        let need = (ev.param.max(0) as u32).max(1);
        obs.count >= need
    }

    pub(super) fn tech_type_absent(&self, ev: &TriggerEvent) -> bool {
        let Some(obs) = self.tech_type_obs(ev) else {
            return false;
        };
        obs.count == 0
    }
}

#[derive(Clone, Copy)]
enum AmbientEdge {
    Below,
    Above,
}
