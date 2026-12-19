//! Campaign trigger action dispatch for every factory-valid `TriggerActionType`.
//! Simulation mutates mission / `WorldEffect` queues; presentation emits `MissionCue`
//! only (real events). Factory-unhandled kinds (e.g. IceGrowth 87) stay no-ops.

use std::collections::{HashMap, HashSet};

use rera21_sim::battle::{Battle, LightingState};

use super::{
    Arrival, Mission, TriggerAction, DEFAULT_REVEAL_TRIGGER_RADIUS, SightEffect, WorldEffect,
    flashes, is_none, normalize, parse_alpha_waypoint, parse_i64, parse_positive_ticks,
    parse_timer_seconds, parse_variable_index, parse_waypoint_number, sanitize_cue_value,
};

const DROP_ZONE_RADIUS: i32 = 4;
const MAX_HOUSE_FLAGS: usize = 64;
/// Baseline MapLighting ordinary defaults (×1000 milliscale).
const MAP_LIGHT_DEFAULT: LightingState = LightingState {
    ambient: 1000,
    red: 1000,
    green: 1000,
    blue: 1000,
};
/// Baseline MapLighting Ion* defaults (×1000 milliscale).
const ION_LIGHT_DEFAULT: LightingState = LightingState {
    ambient: 870,
    red: 300,
    green: 400,
    blue: 750,
};

/// Persistent campaign-control flags mutated by scripted actions (not drained).
pub(super) struct State {
    /// Normalized unordered ally pairs (a <= b).
    pub(super) alliances: HashSet<(String, String)>,
    /// House → preferred target cell (`y * 1000 + x`); cleared → absent.
    pub(super) preferred_cell: HashMap<String, u32>,
    /// House → base center cell (`y * 1000 + x`).
    pub(super) base_center: HashMap<String, u32>,
    /// House → AI triggers enabled.
    pub(super) ai_triggers: HashMap<String, bool>,
    /// House → AI trigger team ratio (raw P2).
    pub(super) ai_ratio: HashMap<String, i32>,
    /// House → team aircraft / infantry / units ratios.
    pub(super) team_aircraft: HashMap<String, i32>,
    pub(super) team_infantry: HashMap<String, i32>,
    pub(super) team_units: HashMap<String, i32>,
    /// House → autocreate enabled.
    pub(super) autocreate: HashMap<String, bool>,
    /// Houses that received ProductionBegins.
    pub(super) production: HashSet<String>,
    /// Preferred combat target type (P2) keyed by trigger house.
    pub(super) preferred_target: HashMap<String, i32>,
    /// Active ion storm: (start_tick, duration_ticks).
    pub(super) ion_storm: Option<(u32, u32)>,
    /// True while field lighting is snapped to ion profile (actions 44 / 45).
    pub(super) ion_lighting_on: bool,
    /// Map-authored ordinary lighting (milliscale); defaults match MapLighting.
    pub(super) map_lighting: LightingState,
    /// Map-authored Ion* lighting (milliscale).
    pub(super) ion_lighting: LightingState,
    /// Vein growth gate (action 85); default off.
    pub(super) vein_growth: bool,
    /// Tiberium / ore growth gate (action 86); default on so 86 can clear.
    pub(super) tiberium_growth: bool,
    /// Ambient step / rate raw P2 integers (IEEE float bits from actions 71 / 72).
    pub(super) ambient_step: i32,
    pub(super) ambient_rate: i32,
    /// Pending field globals from 71 / 72 (milliscale); drained onto Battle.
    pub(super) pending_step_1000: Option<u16>,
    pub(super) pending_rate_1000: Option<u16>,
    /// Pending ambient intensity target (milliscale) from action 73.
    pub(super) pending_ambient: Option<i32>,
    /// RGB retint in centi-units (actions 142..=144) — cue payload + last authored.
    pub(super) retint: [i32; 3],
    /// Pending RGB channel targets (milliscale) from 142..=144.
    pub(super) pending_rgb: [Option<i32>; 3],
    /// ForceEnd latched; host ends the session.
    pub(super) force_ended: bool,
    /// Scratch for sorted waypoint ids (PlaySoundFxRandom); reused.
    pub(super) wp_scratch: Vec<u32>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            alliances: HashSet::new(),
            preferred_cell: HashMap::new(),
            base_center: HashMap::new(),
            ai_triggers: HashMap::new(),
            ai_ratio: HashMap::new(),
            team_aircraft: HashMap::new(),
            team_infantry: HashMap::new(),
            team_units: HashMap::new(),
            autocreate: HashMap::new(),
            production: HashSet::new(),
            preferred_target: HashMap::new(),
            ion_storm: None,
            ion_lighting_on: false,
            map_lighting: MAP_LIGHT_DEFAULT,
            ion_lighting: ION_LIGHT_DEFAULT,
            vein_growth: false,
            tiberium_growth: true,
            ambient_step: 0,
            ambient_rate: 0,
            pending_step_1000: None,
            pending_rate_1000: None,
            pending_ambient: None,
            retint: [0; 3],
            pending_rgb: [None; 3],
            force_ended: false,
            wp_scratch: Vec::new(),
        }
    }
}

impl State {
    /// Seed a map-authored Allies= edge into the unordered alliance set.
    pub(super) fn seed_ally(&mut self, a: &str, b: &str) {
        let a = normalize(a);
        let b = normalize(b);
        if a.is_empty() || b.is_empty() || a == b {
            return;
        }
        let pair = ally_pair(&a, &b);
        if self.alliances.len() < MAX_HOUSE_FLAGS * 2 {
            self.alliances.insert(pair);
        }
    }
}

impl Mission {
    /// True after action 69 ForceEnd (independent of WinnerIs / LoserIs).
    pub(crate) fn force_ended(&self) -> bool {
        self.acts.force_ended
    }

    pub(crate) fn vein_growth(&self) -> bool {
        self.acts.vein_growth
    }

    pub(crate) fn tiberium_growth(&self) -> bool {
        self.acts.tiberium_growth
    }

    pub(crate) fn ion_storm_active(&self, tick: u32) -> bool {
        self.acts
            .ion_storm
            .is_some_and(|(start, dur)| tick < start.saturating_add(dur))
    }

    /// Seed map [Lighting] / Ion* profiles (cross-card map load).
    pub(crate) fn set_map_lighting_profiles(
        &mut self,
        map: LightingState,
        ion: LightingState,
    ) {
        self.acts.map_lighting = map;
        self.acts.ion_lighting = ion;
    }

    /// Action 44 / 45: snap field lighting like MapLightingTrait.setLighting.
    /// Does not use ambient-step retint timing (actions 71–73 / 142–144).
    pub(crate) fn apply_ion_storm_lighting(&mut self, active: bool, battle: &mut Battle) {
        let lighting = if active {
            self.acts.ion_lighting
        } else {
            self.acts.map_lighting
        };
        battle.field_set_lighting(lighting);
        self.acts.ion_lighting_on = active;
        if !active {
            self.acts.ion_storm = None;
        }
    }

    /// When action-44 duration elapses, snap lighting back once.
    pub(crate) fn expire_ion_storm_lighting(&mut self, tick: u32, battle: &mut Battle) {
        if !self.acts.ion_lighting_on {
            return;
        }
        if self.ion_storm_active(tick) {
            return;
        }
        battle.field_set_lighting(self.acts.map_lighting);
        self.acts.ion_lighting_on = false;
        self.acts.ion_storm = None;
    }

    /// Drain actions 71–73 / 142–144 onto the battle field (MapLightingTrait).
    /// Called from construction after world effects so ion snaps land first.
    pub(crate) fn apply_pending_lighting(&mut self, battle: &mut Battle) {
        if self.acts.pending_rate_1000.is_some() || self.acts.pending_step_1000.is_some() {
            let mut g = battle.field_globals();
            if let Some(rate) = self.acts.pending_rate_1000.take() {
                g.ambient_change_rate_1000 = rate;
            }
            if let Some(step) = self.acts.pending_step_1000.take() {
                g.ambient_change_step_1000 = step;
            }
            battle.field_set_globals(g);
        }
        if let Some(ambient) = self.acts.pending_ambient.take() {
            battle.field_set_target_ambient(ambient);
        }
        if let Some(red) = self.acts.pending_rgb[0].take() {
            battle.field_set_target_red(red);
        }
        if let Some(green) = self.acts.pending_rgb[1].take() {
            battle.field_set_target_green(green);
        }
        if let Some(blue) = self.acts.pending_rgb[2].take() {
            battle.field_set_target_blue(blue);
        }
    }

    /// Sample live field ambient into condition buffers (events 45 / 46).
    pub(crate) fn sync_ambient_from_field(&mut self, battle: &Battle) {
        // Milliscale 1000 = 1.0 → centi-units 10000 (= 100.00%).
        let centi = battle.field_lighting().ambient.saturating_mul(10);
        self.observe_ambient(centi);
    }

    pub(crate) fn preferred_target_cell(&self, house: &str) -> Option<u32> {
        self.acts.preferred_cell.get(&normalize(house)).copied()
    }

    /// Preferred combat quarry type from action 35 (House AI + diplomacy overlay).
    pub(crate) fn preferred_target_type(&self, house: &str) -> i32 {
        self.recruits.ai().preferred_target(house)
    }

    pub(crate) fn base_center_cell(&self, house: &str) -> Option<u32> {
        self.acts.base_center.get(&normalize(house)).copied()
    }

    /// Houses that need preferred / base-center diplomacy sync (plans + 135–137 acts).
    pub(crate) fn diplomacy_sync_houses(&self) -> Vec<(String, u8)> {
        let mut out: Vec<(String, u8)> = Vec::new();
        let push = |out: &mut Vec<(String, u8)>, house: &str, side: u8| {
            if house.is_empty() || is_none(house) {
                return;
            }
            if out
                .iter()
                .any(|(h, _)| h.eq_ignore_ascii_case(house))
            {
                return;
            }
            out.push((house.to_string(), side));
        };
        for plan in &self.plans {
            push(&mut out, &plan.owner, plan.side);
        }
        for house in self
            .acts
            .preferred_cell
            .keys()
            .chain(self.acts.base_center.keys())
            .chain(self.acts.preferred_target.keys())
        {
            push(&mut out, house, self.side_of(house));
        }
        out
    }

    /// Unpack a stored preferred / base cell (`y * 1000 + x`) into map coords.
    pub(crate) fn preferred_cell_xy(cell: u32) -> (i32, i32) {
        decode_target_cell(cell)
    }

    /// Pack map coords into the CellTags cell index (`y * 1000 + x`).
    pub(crate) fn encode_target_cell(x: i32, y: i32) -> Option<u32> {
        encode_target_cell(x, y)
    }

    pub(crate) fn houses_allied(&self, a: &str, b: &str) -> bool {
        let pair = ally_pair(a, b);
        self.acts.alliances.contains(&pair)
            || self.recruits.ai().allied(a, b)
            || self.ally_keys.contains(&normalize(a)) && self.player_keys.contains(&normalize(b))
            || self.ally_keys.contains(&normalize(b)) && self.player_keys.contains(&normalize(a))
    }

    pub(super) fn run_action(
        &mut self,
        idx: usize,
        action: &TriggerAction,
        tick: u32,
        depth: u32,
        arrivals: &mut Vec<Arrival>,
        fires: &mut u32,
    ) {
        match action.kind {
            0 => {} // NoAction
            7 => {
                self.reinforce(&action.params[1], None, arrivals);
            }
            80 => {
                let wp = parse_alpha_waypoint(&action.params[6]);
                self.reinforce(&action.params[1], wp, arrivals);
            }
            107 => {
                let wp = parse_alpha_waypoint(&action.params[6]);
                let before = arrivals.len();
                self.reinforce(&action.params[1], wp, arrivals);
                if arrivals.len() > before {
                    let landed = &arrivals[before];
                    self.push_cue(
                        tick,
                        107,
                        String::new(),
                        Some(landed.x),
                        Some(landed.y),
                        None,
                    );
                }
            }
            127 => {
                if let Some(d) = parse_positive_ticks(&action.params[1]) {
                    self.chrono_screen = Some((tick, d));
                }
            }
            139 => {
                if let Some(d) = parse_positive_ticks(&action.params[1]) {
                    let owner = self.triggers[idx].owner_name.trim();
                    if !owner.is_empty()
                        && !is_none(owner)
                        && self.player_keys.contains(&normalize(owner))
                    {
                        self.radar_offline_until = Some(tick.saturating_add(d));
                    }
                }
            }
            1 => {
                let house_id = parse_i64(&action.params[1]).unwrap_or(0);
                self.apply_scenario_end(true, house_id);
            }
            2 => {
                let house_id = parse_i64(&action.params[1]).unwrap_or(0);
                self.apply_scenario_end(false, house_id);
            }
            11 => {
                self.push_text(&action.params[1]);
            }
            22 => {
                if let Some(tidx) = self.find_trigger(&action.params[1]) {
                    self.force_trigger(tidx, tick, depth + 1, arrivals, fires);
                }
            }
            23 => {
                self.timer_running = self.timer_remaining_ticks.is_some_and(|t| t > 0);
            }
            24 => {
                self.timer_running = false;
            }
            25 => {
                let secs = parse_timer_seconds(&action.params[1]);
                self.add_timer_seconds(secs);
            }
            26 => {
                let secs = parse_timer_seconds(&action.params[1]);
                self.add_timer_seconds(-secs);
            }
            27 => {
                let secs = parse_timer_seconds(&action.params[1]).max(0) as u32;
                self.set_timer_seconds(secs);
                self.timer_running = true;
                if self.timer_remaining_ticks == Some(0) {
                    self.timer_expire_pulse = true;
                    self.timer_running = false;
                }
            }
            103 => {
                let raw = action.params[1].trim();
                if raw.is_empty() || is_none(raw) {
                    self.timer_label = None;
                } else {
                    self.timer_label = Some(raw.to_string());
                }
            }
            53 => {
                if let Some(tidx) = self.find_trigger(&action.params[1]) {
                    if !self.difficulty_allows(tidx) {
                    } else if self.triggers[tidx].destroyed {
                    } else {
                        let was_finished = {
                            let t = &mut self.triggers[tidx];
                            if !t.disabled && !t.finished {
                                false
                            } else {
                                let was_finished = t.finished;
                                t.disabled = false;
                                t.timer_origin = tick;
                                t.fired_edge = false;
                                if was_finished {
                                    t.finished = false;
                                }
                                was_finished
                            }
                        };
                        if was_finished {
                            self.world.restart_once_all(tidx);
                        }
                    }
                }
            }
            54 => {
                if let Some(tidx) = self.find_trigger(&action.params[1]) {
                    self.triggers[tidx].disabled = true;
                }
            }
            12 => {
                if let Some(tidx) = self.find_trigger(&action.params[1]) {
                    self.destroy_trigger_permanent(tidx);
                }
            }
            70 => {
                let tag = action.params[1].as_str();
                let n = self.triggers.len();
                for i in 0..n {
                    if self.world.has_tag(i, tag) {
                        self.destroy_trigger_permanent(i);
                    }
                }
            }
            46 => {
                self.input_locked = true;
            }
            47 => {
                self.input_locked = false;
            }
            4 | 5 => {
                self.recruits.queue(action.kind, &action.params[1]);
            }
            28 => {
                if let Some(id) = parse_variable_index(&action.params[1]) {
                    self.globals.insert(id, true);
                }
            }
            29 => {
                if let Some(id) = parse_variable_index(&action.params[1]) {
                    self.globals.insert(id, false);
                }
            }
            56 => {
                if let Some(id) = parse_variable_index(&action.params[1]) {
                    self.locals.insert(id, true);
                }
            }
            57 => {
                if let Some(id) = parse_variable_index(&action.params[1]) {
                    self.locals.insert(id, false);
                }
            }
            16 => {
                self.sight.push(SightEffect::RevealAll);
            }
            17 | 18 => {
                if let Some((x, y)) = self.waypoint_xy_from_action_param(&action.params[1]) {
                    self.sight.push(SightEffect::Reveal {
                        x,
                        y,
                        radius: DEFAULT_REVEAL_TRIGGER_RADIUS,
                    });
                }
            }
            51 => {
                self.sight.push(SightEffect::Reset);
            }
            101 => {
                if let Some((x, y)) = self.waypoint_xy_from_action_param(&action.params[1]) {
                    self.sight.push(SightEffect::Hide {
                        x,
                        y,
                        radius: DEFAULT_REVEAL_TRIGGER_RADIUS,
                    });
                }
            }
            8 => {
                // DropZoneFlare: local reveal + anim cue at P7 waypoint.
                if let Some((x, y)) = self.waypoint_xy_from_action_param(&action.params[6]) {
                    self.sight.push(SightEffect::Reveal {
                        x,
                        y,
                        radius: DROP_ZONE_RADIUS,
                    });
                    self.push_cue(tick, 8, String::new(), Some(x), Some(y), None);
                }
            }
            19 => {
                if let Some(value) = sanitize_cue_value(&action.params[1]) {
                    self.push_cue(tick, 19, value, None, None, None);
                }
            }
            21 => {
                if let Some(value) = sanitize_cue_value(&action.params[1]) {
                    self.push_cue(tick, 21, value, None, None, None);
                }
            }
            20 | 10 | 100 | 117 => {
                // Music / movie: presentation cue with raw P2 id.
                if let Some(value) = sanitize_cue_value(&action.params[1]) {
                    self.push_cue(tick, action.kind, value, None, None, None);
                }
            }
            98 => {
                // PlaySoundFxRandom: deterministic waypoint among known ids.
                if let Some(value) = sanitize_cue_value(&action.params[1]) {
                    if let Some((x, y)) = self.pick_random_waypoint(tick) {
                        self.push_cue(tick, 98, value, Some(x), Some(y), None);
                    }
                }
            }
            99 => {
                if let Some(value) = sanitize_cue_value(&action.params[1]) {
                    if let Some((x, y)) = self.waypoint_xy_from_action_param(&action.params[6]) {
                        self.push_cue(tick, 99, value, Some(x), Some(y), None);
                    }
                }
            }
            116 => {
                if let Some((x, y)) = self.waypoint_xy_from_action_param(&action.params[6]) {
                    let value = sanitize_cue_value(&action.params[1]).unwrap_or_default();
                    self.push_cue(tick, 116, value, Some(x), Some(y), None);
                }
            }
            48 | 112 => {
                if let Some((x, y)) = self
                    .waypoint_xy_from_action_param(&action.params[6])
                    .or_else(|| self.waypoint_xy_from_action_param(&action.params[1]))
                {
                    let value = sanitize_cue_value(&action.params[1]).unwrap_or_default();
                    self.push_cue(tick, action.kind, value, Some(x), Some(y), None);
                }
            }
            55 => {
                if let Some(value) = sanitize_cue_value(&action.params[1]) {
                    if let Some((x, y)) = self.waypoint_xy_from_action_param(&action.params[6]) {
                        self.push_cue(tick, 55, value, Some(x), Some(y), None);
                    }
                }
            }
            41 | 64 | 65 | 66 | 88 | 89 => {
                // Anim / light flash / particle at waypoint (P2 index, P7 cell).
                if let Some(index) = flashes::parse_anim_index(&action.params[1]) {
                    if let Some((x, y)) = self.waypoint_xy_from_action_param(&action.params[6]) {
                        self.push_cue(tick, action.kind, index.to_string(), Some(x), Some(y), None);
                    }
                }
            }
            58 => {
                // MeteorShower: Size meteors around P7; presentation cues only.
                let size = parse_i64(&action.params[1]).unwrap_or(0).max(0) as u32;
                if let Some((ox, oy)) = self.waypoint_xy_from_action_param(&action.params[6]) {
                    let radius = size as i32;
                    for i in 0..size {
                        let (dx, dy) = scatter_offset(tick, i, radius);
                        let name = if i % 2 == 0 { "METLARGE" } else { "METSMALL" };
                        self.push_cue(
                            tick,
                            58,
                            name.to_string(),
                            Some(ox.saturating_add(dx)),
                            Some(oy.saturating_add(dy)),
                            None,
                        );
                    }
                }
            }
            114 => {
                if let Some(slot) = flashes::parse_sidebar_slot(&action.params[1]) {
                    self.push_cue(tick, 114, slot.to_string(), None, None, None);
                }
            }
            115 => {
                if let Some(value) = sanitize_cue_value(&action.params[1]) {
                    let duration = flashes::parse_flash_duration(&action.params[6]);
                    self.push_cue(tick, 115, value, None, None, duration);
                }
            }
            104 => {
                if let Some(duration) = flashes::parse_flash_duration(&action.params[6]) {
                    self.flashes.queue_team(&action.params[1], tick, duration);
                }
            }
            131 => {
                if let Some(duration) = flashes::parse_flash_duration(&action.params[6]) {
                    self.flashes
                        .queue_building(&action.params[1], tick, duration);
                }
            }
            67 => {
                // AnnounceWin: EVA only when trigger house is local / peer.
                if self.trigger_owner_is_local(idx) {
                    self.push_cue(
                        tick,
                        67,
                        "EVA_YouAreVictorious".to_string(),
                        None,
                        None,
                        None,
                    );
                }
            }
            68 => {
                if self.trigger_owner_is_local(idx) {
                    self.push_cue(tick, 68, "EVA_YouHaveLost".to_string(), None, None, None);
                }
            }
            69 => {
                // Independent of WinnerIs / LoserIs; host reads `force_ended()`.
                self.acts.force_ended = true;
                self.push_cue(tick, 69, String::new(), None, None, None);
            }
            3 | 13 | 30 => {
                self.apply_house_campaign_flag(idx, action);
            }
            35 => {
                let house = self.trigger_house_key(idx);
                let value = parse_i64(&action.params[1]).unwrap_or(0) as i32;
                if let Some(house) = house {
                    if self.acts.preferred_target.len() < MAX_HOUSE_FLAGS {
                        self.acts.preferred_target.insert(house.clone(), value);
                    }
                    self.recruits.set_preferred_target(&house, value);
                }
            }
            37 => {
                self.apply_alliance(idx, &action.params[1], true);
            }
            38 => {
                self.apply_alliance(idx, &action.params[1], false);
            }
            40 => {
                // ResizePlayerView: presentation cue with P2..P7 payload.
                let value = action.params[1].trim().to_string();
                if !value.is_empty() && !is_none(&value) {
                    self.push_cue(tick, 40, value, None, None, None);
                }
            }
            44 => {
                let dur = parse_i64(&action.params[1]).unwrap_or(0).max(0) as u32;
                self.acts.ion_storm = Some((tick, dur.max(1)));
                self.queue_effect(idx, action);
            }
            45 => {
                self.acts.ion_storm = None;
                self.queue_effect(idx, action);
            }
            71 => {
                // SetAmbientStep: P2 is IEEE-754 bits (int32ToFloat32).
                let raw = parse_i64(&action.params[1]).unwrap_or(0) as i32;
                self.acts.ambient_step = raw;
                self.acts.pending_step_1000 = Some(bits_to_milli(raw));
            }
            72 => {
                // SetAmbientRate: P2 is IEEE-754 bits (minutes between steps).
                let raw = parse_i64(&action.params[1]).unwrap_or(0) as i32;
                self.acts.ambient_rate = raw;
                self.acts.pending_rate_1000 = Some(bits_to_milli(raw));
            }
            73 => {
                // SetAmbientLight: P2 percent → target intensity (100 → 1.0 → 1000 milli).
                let percent = parse_i64(&action.params[1]).unwrap_or(0);
                let milli = (percent.saturating_mul(10)).clamp(0, 10_000) as i32;
                self.acts.pending_ambient = Some(milli);
            }
            74 | 75 => {
                let enabled = action.kind == 74;
                self.apply_ai_triggers(idx, &action.params[1], enabled);
            }
            76 => {
                if let Some(house) = self.trigger_house_key(idx) {
                    let value = parse_i64(&action.params[1]).unwrap_or(0) as i32;
                    if self.acts.ai_ratio.len() < MAX_HOUSE_FLAGS {
                        self.acts.ai_ratio.insert(house.clone(), value);
                    }
                    self.recruits.set_ai_ratio(&house, value);
                }
            }
            77 | 78 | 79 => {
                if let Some(house) = self.trigger_house_key(idx) {
                    let value = parse_i64(&action.params[1]).unwrap_or(0) as i32;
                    let map = match action.kind {
                        77 => &mut self.acts.team_aircraft,
                        78 => &mut self.acts.team_infantry,
                        _ => &mut self.acts.team_units,
                    };
                    if map.len() < MAX_HOUSE_FLAGS {
                        map.insert(house, value);
                    }
                }
            }
            85 => {
                self.acts.vein_growth = parse_i64(&action.params[1]).unwrap_or(0) != 0;
            }
            86 => {
                self.acts.tiberium_growth = parse_i64(&action.params[1]).unwrap_or(0) != 0;
            }
            142 | 143 | 144 => {
                // RetintRed/Green/Blue: P2 percent → channel target; keep presentation cue.
                let channel = (action.kind - 142) as usize;
                let percent = parse_i64(&action.params[1]).unwrap_or(0);
                let centi = (percent.saturating_mul(100)).clamp(0, 100_000) as i32;
                let milli = (percent.saturating_mul(10)).clamp(0, 10_000) as i32;
                self.acts.retint[channel] = centi;
                self.acts.pending_rgb[channel] = Some(milli);
                self.push_cue(tick, action.kind, centi.to_string(), None, None, None);
            }
            135 => {
                if let Some(house) = self.trigger_house_key(idx) {
                    if let Some(cell) = self.cell_from_waypoint_param(&action.params[6]) {
                        if self.acts.preferred_cell.len() < MAX_HOUSE_FLAGS {
                            self.acts.preferred_cell.insert(house.clone(), cell);
                        }
                        self.recruits.set_preferred_cell(&house, Some(cell));
                    }
                }
            }
            136 => {
                if let Some(house) = self.trigger_house_key(idx) {
                    self.acts.preferred_cell.remove(&house);
                    self.recruits.set_preferred_cell(&house, None);
                }
            }
            137 => {
                if let Some(house) = self.trigger_house_key(idx) {
                    if let Some(cell) = self.cell_from_waypoint_param(&action.params[6]) {
                        if self.acts.base_center.len() < MAX_HOUSE_FLAGS {
                            self.acts.base_center.insert(house, cell);
                        }
                    }
                }
            }
            138 => {
                if let Some(house) = self.trigger_house_key(idx) {
                    self.acts.base_center.remove(&house);
                }
            }
            // World-mutating effects (decode in effects.rs, apply in battle/effects.rs).
            6 | 9 | 14 | 32 | 33 | 34 | 36 | 42 | 60 | 61 | 62 | 63 | 81 | 90 | 95 | 102
            | 106 | 108 | 109 | 111 | 113 | 118 | 119..=122 | 125 | 128..=130 | 132 | 133 => {
                self.queue_effect(idx, action);
            }
            // Factory-unhandled or presentation-only leftovers.
            _ => {}
        }
    }

    fn trigger_owner_is_local(&self, idx: usize) -> bool {
        let Some(t) = self.triggers.get(idx) else {
            return false;
        };
        let owner = t.owner_name.trim();
        if owner.is_empty() || is_none(owner) {
            return false;
        }
        self.player_keys.contains(&normalize(owner))
    }

    fn trigger_house_key(&self, idx: usize) -> Option<String> {
        let t = self.triggers.get(idx)?;
        let owner = t.owner_name.trim();
        if owner.is_empty() || is_none(owner) {
            return None;
        }
        Some(normalize(owner))
    }

    fn apply_house_campaign_flag(&mut self, idx: usize, action: &TriggerAction) {
        match action.kind {
            3 => {
                // ProductionBegins: also enables base plan via queue_effect.
                if let Some(id) = parse_i64(&action.params[1]) {
                    if let Some(owner) = self.house_by_id.get(&id).cloned() {
                        let key = normalize(&owner);
                        if self.acts.production.len() < MAX_HOUSE_FLAGS {
                            self.acts.production.insert(key.clone());
                        }
                        self.recruits.set_production(&key, true);
                    }
                }
                self.queue_effect(idx, action);
            }
            13 => {
                if let Some(id) = parse_i64(&action.params[1]) {
                    if let Some(owner) = self.house_by_id.get(&id).cloned() {
                        let key = normalize(&owner);
                        if self.acts.autocreate.len() < MAX_HOUSE_FLAGS {
                            self.acts.autocreate.insert(key.clone(), true);
                        }
                        self.recruits.set_autocreate(&key, true);
                    }
                }
            }
            30 => {
                let enabled = parse_i64(&action.params[1]).unwrap_or(0) != 0;
                if let Some(house) = self.trigger_house_key(idx) {
                    // AutoBaseBuilding for trigger house; player side ignored in queue_effect.
                    if enabled {
                        self.queue_effect(idx, action);
                    }
                    let _ = house;
                }
            }
            _ => {}
        }
    }

    fn apply_ai_triggers(&mut self, idx: usize, raw: &str, enabled: bool) {
        let id = parse_i64(raw).unwrap_or(-1);
        let house = if id == 8997 {
            self.trigger_house_key(idx)
        } else if id == -1 {
            None
        } else {
            self.house_by_id.get(&id).map(|h| normalize(h))
        };
        let Some(house) = house else {
            return;
        };
        if self.acts.ai_triggers.len() < MAX_HOUSE_FLAGS || self.acts.ai_triggers.contains_key(&house)
        {
            self.acts.ai_triggers.insert(house.clone(), enabled);
        }
        self.recruits.set_ai_triggers(&house, enabled);
    }

    fn apply_alliance(&mut self, idx: usize, raw: &str, form: bool) {
        let Some(owner) = self.trigger_house_key(idx) else {
            return;
        };
        let Some(id) = parse_i64(raw) else {
            return;
        };
        let Some(other) = self.house_by_id.get(&id).cloned() else {
            return;
        };
        let other = normalize(&other);
        if other == owner {
            return;
        }
        let pair = ally_pair(&owner, &other);
        if form {
            if self.acts.alliances.len() < MAX_HOUSE_FLAGS * 2 {
                self.acts.alliances.insert(pair);
            }
            self.recruits.make_ally(&owner, &other);
            // Keep side_of consistent when allying with the local player.
            if self.player_keys.contains(&owner) {
                self.ally_keys.insert(other.clone());
            } else if self.player_keys.contains(&other) {
                self.ally_keys.insert(owner.clone());
            }
        } else {
            self.acts.alliances.remove(&pair);
            self.recruits.make_enemy(&owner, &other);
            if self.player_keys.contains(&owner) {
                self.ally_keys.remove(&other);
            } else if self.player_keys.contains(&other) {
                self.ally_keys.remove(&owner);
            }
        }
        let _ = idx;
        if self.effects.len() < 512 {
            self.effects.push(WorldEffect::Alliance {
                owner,
                other,
                form,
            });
        }
    }

    /// P7 waypoint → packed cell `y * 1000 + x` (CellTags convention).
    fn cell_from_waypoint_param(&self, raw: &str) -> Option<u32> {
        let (x, y) = self.waypoint_xy_from_action_param(raw)?;
        encode_target_cell(x, y)
    }

    fn pick_random_waypoint(&mut self, tick: u32) -> Option<(i32, i32)> {
        self.acts.wp_scratch.clear();
        self.acts.wp_scratch.extend(self.waypoints.keys().copied());
        if self.acts.wp_scratch.is_empty() {
            return None;
        }
        self.acts.wp_scratch.sort_unstable();
        let n = self.acts.wp_scratch.len() as u32;
        let mut x = tick.wrapping_mul(33).wrapping_add(self.cue_seq);
        x ^= x >> 16;
        x = x.wrapping_mul(33);
        let pick = self.acts.wp_scratch[(x % n) as usize];
        self.waypoints.get(&pick).copied()
    }
}

fn ally_pair(a: &str, b: &str) -> (String, String) {
    let a = normalize(a);
    let b = normalize(b);
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// CellTags packing shared by preferred / base center actions and battle sync.
pub(super) fn encode_target_cell(x: i32, y: i32) -> Option<u32> {
    if !(0..1000).contains(&x) || y < 0 {
        return None;
    }
    let cell = (y as i64).saturating_mul(1000).saturating_add(x as i64);
    u32::try_from(cell).ok()
}

pub(super) fn decode_target_cell(cell: u32) -> (i32, i32) {
    let cell = cell as i32;
    (cell % 1000, cell / 1000)
}

/// Reinterpret action P2 as f32 bits → milliscale (1.0 → 1000), matching
/// `int32ToFloat32` then rules AmbientChange* parsing.
fn bits_to_milli(raw: i32) -> u16 {
    let f = f32::from_bits(raw as u32);
    if !f.is_finite() || f < 0.0 {
        return 0;
    }
    let v = (f64::from(f) * 1000.0).trunc() as i64;
    v.clamp(0, i64::from(u16::MAX)) as u16
}

/// Deterministic scatter in `[-radius, radius]` from tick + index (no heap RNG).
fn scatter_offset(tick: u32, index: u32, radius: i32) -> (i32, i32) {
    if radius <= 0 {
        return (0, 0);
    }
    let mut x = tick
        .wrapping_mul(33)
        .wrapping_add(index.wrapping_mul(17))
        .wrapping_add(0x9E37);
    x ^= x >> 16;
    let span = (radius as u32).saturating_mul(2).saturating_add(1);
    let dx = (x % span) as i32 - radius;
    x = x.wrapping_mul(33).wrapping_add(1);
    x ^= x >> 16;
    let dy = (x % span) as i32 - radius;
    (dx, dy)
}
