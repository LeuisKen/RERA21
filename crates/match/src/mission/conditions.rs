//! Campaign trigger condition dispatch for every factory-valid event kind
//! (`TriggerEventType` 0..=61 except unhandled factory gaps 3/18/23/24/35).
//! Discrete pulses (spy / crate / bridge) live in reusable buffers cleared each
//! advance; ambient and house-discovery are latched state observations.

use super::{Mission, PopCheck, TriggerEvent, TICKS_PER_SECOND};

const MAX_PULSES: usize = 256;

/// One infiltration / spy pulse against a tagged world target.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InfilPulse {
    pub target: u32,
    /// Attacking house population slot (`None` = unresolved / wildcard fail).
    pub source_house: Option<usize>,
    /// Disguise-owner house slot for spy-as-house (53); unused for 2 / 54.
    pub disguise_house: Option<usize>,
    /// True when the spy entered as infantry disguise (event 54).
    pub as_infantry: bool,
}

/// Reusable observation buffers for discrete pulses (spy / crate / ambient /
/// discovery). Event 31 uses world `bridge_event_matches`, not `bridge_tags`.
#[derive(Default)]
pub(super) struct State {
    /// BuildingInfiltration pulses for events 2 / 53 / 54.
    infil: Vec<InfilPulse>,
    /// Tagged unit ids that picked up a crate this advance (event 49).
    crate_tagged: Vec<u32>,
    /// True when any unit picked a crate (event 50).
    crate_any: bool,
    /// Legacy bridge pulse buffer (filled by `observe_bridges`); event 31 ignores it.
    bridge_tags: Vec<u32>,
    /// Population slots discovered by the local player (event 5 latch).
    house_discovered: Vec<bool>,
    /// Live field ambient in centi-units (0..=10000 for 0.00..=100.00); `None` until synced.
    ambient: Option<i32>,
    /// Previous ambient sample for edge detection (45 / 46).
    ambient_prev: Option<i32>,
}

impl State {
    pub(super) fn clear_pulses(&mut self) {
        self.infil.clear();
        self.crate_tagged.clear();
        self.crate_any = false;
        self.bridge_tags.clear();
        // Ambient edge consumes previous→current once per check cycle; advance
        // promotes current into previous so a stable ambient does not re-fire.
        if let Some(cur) = self.ambient {
            self.ambient_prev = Some(cur);
        }
    }

    fn ensure_discovered(&mut self, n: usize) {
        if self.house_discovered.len() < n {
            self.house_discovered.resize(n, false);
        }
    }
}

impl Mission {
    /// Drain one-advance condition pulses after trigger evaluation.
    pub(super) fn clear_condition_pulses(&mut self) {
        self.conds.clear_pulses();
    }

    /// Building infiltration pulse (events 2 / 53 / 54). `target` is the tag unit id.
    pub(crate) fn observe_infiltration(
        &mut self,
        target: u32,
        source_house: Option<usize>,
        disguise_house: Option<usize>,
        as_infantry: bool,
    ) {
        if self.conds.infil.len() >= MAX_PULSES {
            return;
        }
        self.conds.infil.push(InfilPulse {
            target,
            source_house,
            disguise_house,
            as_infantry,
        });
    }

    /// Crate pickup by a tagged unit (event 49) or any unit (event 50).
    pub(crate) fn observe_crate_pickup(&mut self, tagged_id: Option<u32>) {
        self.conds.crate_any = true;
        if let Some(id) = tagged_id {
            if self.conds.crate_tagged.len() < MAX_PULSES {
                self.conds.crate_tagged.push(id);
            }
        }
    }

    /// Bridge overlay destroyed; `tag_key` 0 matches any DestroyedBridge trigger.
    pub(crate) fn observe_bridge_destroy(&mut self, tag_key: u32) {
        if self.conds.bridge_tags.len() >= MAX_PULSES {
            return;
        }
        self.conds.bridge_tags.push(tag_key);
    }

    /// Latch that the named house population slot was discovered by the player.
    pub(crate) fn observe_house_discovered(&mut self, house_slot: usize) {
        self.conds.ensure_discovered(house_slot.saturating_add(1));
        if let Some(slot) = self.conds.house_discovered.get_mut(house_slot) {
            *slot = true;
        }
    }

    /// Absolute ambient intensity percent ×100 from live field lighting.
    /// Edge conditions 45 / 46 compare against the previous sample.
    pub(crate) fn observe_ambient(&mut self, centi: i32) {
        if self.conds.ambient.is_none() {
            self.conds.ambient_prev = Some(centi);
        }
        self.conds.ambient = Some(centi);
    }

    /// Current ambient centi-units for action/condition coupling.
    pub(super) fn ambient_centi(&self) -> Option<i32> {
        self.conds.ambient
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
    fn condition_holds(&self, idx: usize, event_index: usize, ev: &TriggerEvent, tick: u32) -> bool {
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
                elapsed > threshold
            }
            51 => self
                .delays
                .ready(idx, event_index, tick, t.timer_origin, ev.param),
            17 | 30 | 58 => self.grid_matches(idx, ev.kind, ev.param),
            15 | 16 | 55 | 56 => self.loss_matches(idx, ev.kind, ev.param),
            47 => {
                let threshold = (ev.param.max(0) as u64).saturating_mul(TICKS_PER_SECOND as u64);
                (tick as u64) > threshold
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
            14 => self.timer_expire_pulse,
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
            1 | 4 | 6 | 7 | 19 | 20 | 21 | 22 | 25 | 26 | 29 | 32 | 33 | 34 | 38..=44 | 48
            | 57 | 59 => self.world_event_matches(idx, ev),
            60 => self.tech_type_exists(ev),
            61 => self.tech_type_absent(ev),
            2 => self.infil_matches(idx, ev, InfilMode::SpiedBy),
            5 => self.house_discovered_matches(ev.param),
            // Tag-aware bridge collapse (world BridgeState + CellTags); never any-pulse.
            31 => self.bridge_event_matches(idx),
            45 => self.ambient_edge(ev.param, AmbientEdge::Below),
            46 => self.ambient_edge(ev.param, AmbientEdge::Above),
            49 => self.crate_tagged_matches(idx),
            50 => self.conds.crate_any,
            53 => self.infil_matches(idx, ev, InfilMode::SpyAsHouse),
            54 => self.infil_matches(idx, ev, InfilMode::SpyAsInfantry),
            // Factory-unhandled / unsupported: block (never skip into a false win).
            _ => false,
        }
    }

    fn house_discovered_matches(&self, house_id: i64) -> bool {
        let Some(key) = self.house_by_id.get(&house_id) else {
            return false;
        };
        let Some(&slot) = self.house_pop_index.get(key) else {
            return false;
        };
        self.conds
            .house_discovered
            .get(slot)
            .copied()
            .unwrap_or(false)
    }

    fn crate_tagged_matches(&self, idx: usize) -> bool {
        let ids = self.world.tagged_ids(idx);
        if ids.is_empty() {
            return false;
        }
        self.conds
            .crate_tagged
            .iter()
            .any(|id| ids.binary_search(id).is_ok() || ids.contains(id))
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
        let threshold = param.saturating_mul(100).clamp(i32::MIN.into(),i32::MAX.into()) as i32;
        match edge {
            AmbientEdge::Below => cur <= threshold && prev > threshold,
            AmbientEdge::Above => cur >= threshold && prev < threshold,
        }
    }

    fn infil_matches(&self, idx: usize, ev: &TriggerEvent, mode: InfilMode) -> bool {
        if self.conds.infil.is_empty() {
            return false;
        }
        let tagged = self.world.tagged_ids(idx);
        let want_house = if ev.param < 0 {
            None
        } else {
            let Some(key) = self.house_by_id.get(&ev.param) else {
                return false;
            };
            let Some(&slot) = self.house_pop_index.get(key) else {
                return false;
            };
            Some(slot)
        };
        for pulse in &self.conds.infil {
            if !tagged.is_empty() && !tagged.contains(&pulse.target) {
                continue;
            }
            match mode {
                InfilMode::SpiedBy => {
                    if house_slot_ok(want_house, pulse.source_house) {
                        return true;
                    }
                }
                InfilMode::SpyAsHouse => {
                    if house_slot_ok(want_house, pulse.disguise_house) {
                        return true;
                    }
                }
                InfilMode::SpyAsInfantry => {
                    if pulse.as_infantry && house_slot_ok(want_house, pulse.source_house) {
                        return true;
                    }
                }
            }
        }
        false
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

#[derive(Clone, Copy)]
enum InfilMode {
    SpiedBy,
    SpyAsHouse,
    SpyAsInfantry,
}

fn house_slot_ok(want: Option<usize>, got: Option<usize>) -> bool {
    match want {
        None => true,
        Some(w) => got == Some(w),
    }
}
