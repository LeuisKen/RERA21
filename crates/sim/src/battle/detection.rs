//! Shared sensors, cloak pierce, disguise reveal, gap generators, and radar.
//! Cloak / disguise *state* lives in [`super::abilities`]; this module owns the
//! shared detect sets, **per-side sensor cell counts**, gap clocks, radar lamp,
//! and targeting visibility gates.
//!
//! Baseline call chains (read-only):
//! - `SharedDetectCloakTrait` / `SharedDetectDisguiseTrait` (incl. nativeSensors)
//! - `GapGeneratorTrait` / `MapShroudTrait` gap + shared vision
//! - `RadarTrait` power / free-radar / storm / scenario blackout
//! - `PsychicDetectorTrait` aim-radius scan / independent refresh / low-power disable
//! - `WeaponTargeting` cloak gate + `AttackTrait.canAttackThroughDisguise`
//!
//! # Battle integration
//!
//! - `mod detection;` and `mod abilities;` in `battle.rs`
//! - Own `Battle.detection: detection::Detection` (default empty)
//! - Own `Battle.abilities` — cloak / disguise / DetectProfile rows
//! - Each tick after `tick_abilities`: [`Battle::tick_detection`]
//! - Cull: [`Battle::detection_forget`]
//! - Power: [`Battle::detection_set_power`] + [`Battle::detection_refresh_power`]
//! - Diplomacy: [`Battle::detection_refresh_diplomacy`]
//! - Bind detectors / gaps / radar / psychic: [`Battle::configure_sensors`],
//!   [`Battle::configure_gap`], [`Battle::configure_radar`],
//!   [`Battle::configure_psychic`], [`Battle::set_free_radar`]
//! - Targeting calls [`Battle::auto_target_visible`] (both scan + spatial)
//! - Match: `drain_radar_pulses` / `drain_gap_pulses` / `sensor_count_at`

use alloc::vec::Vec;

use super::{Battle, KIND_BASE, Order, chebyshev};

/// Gap shroud refresh period: `5 * BASE_TICKS_PER_SECOND` (75).
const GAP_REFRESH_TICKS: u16 = 75;

/// Psychic scan period: `GameSpeed.BASE_TICKS_PER_SECOND` (15).
const PSYCHIC_SCAN_TICKS: u16 = 15;

/// Max owner side stored in the compact house table (covers skirmish seat 162).
const HOUSE_SIDE_MAX: u8 = 162;
const HOUSE_SLOTS: usize = (HOUSE_SIDE_MAX as usize) + 1;

/// Radar event kinds drained by match for HUD pulses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum RadarEventKind {
    GenericNonCombat = 1,
    EnemyObjectSensed = 5,
    BridgeRepaired = 14,
    RadarOn = 100,
    RadarOff = 101,
}

/// One pending radar / detect pulse (sorted drain order = push order).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RadarPulse {
    pub kind: RadarEventKind,
    pub side: u8,
    pub x: i32,
    pub y: i32,
    /// World source when a notification and its effect use different cells.
    pub source: (i32, i32),
    pub tick: u32,
}

/// Gap generator refresh pulse for match shroud (hostile unreveal / spy-sat).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GapPulse {
    pub owner: u8,
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub radius: u16,
    /// Building currently powered and owned by `owner`.
    pub powered: bool,
    pub spy_sat: bool,
}

/// Per-owner continuous sensor reference counts (SharedDetectCloakTrait.nativeSensors).
///
/// Sparse by visited cell only — never a full width×height count plane per side.
/// Cell key matches baseline `(ry << 16) | rx` packing for deterministic order.
struct SensorField {
    side: u8,
    width: i32,
    height: i32,
    /// Sorted `(key, count)` rows; zero counts are removed (baseline Map delete).
    cells: Vec<(u32, i16)>,
}

impl SensorField {
    fn new(side: u8, width: i32, height: i32) -> Self {
        Self {
            side,
            width,
            height,
            cells: Vec::new(),
        }
    }

    fn in_bounds(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.width && y < self.height
    }

    fn cell_key(x: i32, y: i32) -> Option<u32> {
        if !(0..0x1_0000).contains(&x) || !(0..0x1_0000).contains(&y) {
            return None;
        }
        Some(((y as u32) << 16) | (x as u32))
    }

    fn get(&self, x: i32, y: i32) -> i16 {
        if !self.in_bounds(x, y) {
            return 0;
        }
        let Some(key) = Self::cell_key(x, y) else {
            return 0;
        };
        match self.cells.binary_search_by_key(&key, |e| e.0) {
            Ok(i) => self.cells[i].1,
            Err(_) => 0,
        }
    }

    fn add_at(&mut self, x: i32, y: i32, delta: i16, positive_only: bool) {
        if delta == 0 || !self.in_bounds(x, y) {
            return;
        }
        let Some(key) = Self::cell_key(x, y) else {
            return;
        };
        match self.cells.binary_search_by_key(&key, |e| e.0) {
            Ok(i) => {
                let cur = self.cells[i].1;
                if positive_only && cur <= 0 {
                    return;
                }
                let next = cur.saturating_add(delta);
                if next == 0 {
                    self.cells.remove(i);
                } else {
                    self.cells[i].1 = next;
                }
            }
            Err(i) => {
                if positive_only || delta <= 0 {
                    return;
                }
                self.cells.insert(i, (key, delta));
            }
        }
    }

    /// Euclidean disk stamp: `dx²+dy² < r²` (baseline nativeSensors).
    /// `positive_only` skips cells whose count is already ≤ 0 (unit move debit).
    fn stamp_disk(&mut self, cx: i32, cy: i32, radius: i32, delta: i16, positive_only: bool) {
        if radius <= 0 || delta == 0 {
            return;
        }
        let limit = i64::from(radius).saturating_mul(i64::from(radius));
        let min_x = cx.saturating_sub(radius - 1).max(0);
        let max_x = cx.saturating_add(radius - 1).min(self.width.saturating_sub(1));
        let min_y = cy.saturating_sub(radius - 1).max(0);
        let max_y = cy.saturating_add(radius - 1).min(self.height.saturating_sub(1));
        if min_x > max_x || min_y > max_y {
            return;
        }
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = i64::from(x - cx);
                let dy = i64::from(y - cy);
                if dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)) >= limit {
                    continue;
                }
                self.add_at(x, y, delta, positive_only);
            }
        }
    }
}

/// Sparse detection tables. Empty vecs allocate nothing on ordinary maps.
pub(super) struct Detection {
    /// Explicit sensor / detect-disguise detectors (footprint + ranges).
    sensors: Vec<SensorRow>,
    gaps: Vec<GapRow>,
    radars: Vec<RadarRow>,
    satellites: Vec<u32>,
    psychics: Vec<PsychicRow>,
    /// Latest psychic lines (per-detector refresh; drained by match HUD).
    psychic_lines: Vec<PsychicLine>,
    /// Sorted `(cell_key, attacker_id)` aim index shared by psychic detectors.
    psychic_aims: Vec<(u32, u32)>,
    /// Disguise detection and sonar have independent radii and owners.
    disguise_fields: Vec<SensorField>,
    houses: [HouseDetect; HOUSE_SLOTS],
    events: Vec<RadarPulse>,
    /// Gap refresh pulses for match shroud apply.
    gap_pulses: Vec<GapPulse>,
    /// Per-owner sensor cell counts (sorted by side).
    sensor_fields: Vec<SensorField>,
    /// Ability-granted probes without a stamped detector row, in unit order.
    ability_probes: Vec<u32>,
    /// Scratch id / side list reused across refresh passes.
    scratch: Vec<u32>,
    /// Scratch side list for allied radar pulses.
    scratch_sides: Vec<u8>,
    /// One-cell / radius occupant ids (spatial detect; no full-army walk).
    cell_scratch: Vec<u32>,
}

impl Default for Detection {
    fn default() -> Self {
        Self {
            sensors: Vec::new(),
            gaps: Vec::new(),
            radars: Vec::new(),
            satellites: Vec::new(),
            psychics: Vec::new(),
            psychic_lines: Vec::new(),
            psychic_aims: Vec::new(),
            disguise_fields: Vec::new(),
            houses: [HouseDetect::default(); HOUSE_SLOTS],
            events: Vec::new(),
            gap_pulses: Vec::new(),
            sensor_fields: Vec::new(),
            ability_probes: Vec::new(),
            scratch: Vec::new(),
            scratch_sides: Vec::new(),
            cell_scratch: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct HouseDetect {
    /// Explicit power bit; default true so unconfigured sides stay live.
    powered: bool,
    free_radar: bool,
    radar_on: bool,
    /// End of the current timed radar outage. Zero means no outage.
    blackout_until: u32,
    /// Observer seat: always sees cloaked / disguised.
    observer: bool,
}

impl Default for HouseDetect {
    fn default() -> Self {
        Self {
            powered: true,
            free_radar: false,
            radar_on: false,
            blackout_until: 0,
            observer: false,
        }
    }
}

#[derive(Clone, Copy)]
struct SensorRow {
    id: u32,
    sensors: bool,
    sensor_range: u16,
    detect_disguise: bool,
    detect_disguise_range: u16,
    /// Building probes need power; units ignore the house power bit.
    needs_power: bool,
    footprint_w: i32,
    footprint_h: i32,
    /// Last stamped centre (unit moves restamp).
    stamp_x: i32,
    stamp_y: i32,
    /// Whether a +1 disk is currently credited on `sensor_fields`.
    stamped: bool,
    stamp_side: u8,
}

#[derive(Clone, Copy)]
struct GapRow {
    id: u32,
    radius: u16,
    refresh: u16,
    spy_sat: bool,
}

#[derive(Clone, Copy)]
struct RadarRow {
    id: u32,
    warped: bool,
}

#[derive(Clone, Copy)]
struct PsychicRow {
    id: u32,
    radius: u16,
    /// Ticks until next scan ([`PSYCHIC_SCAN_TICKS`]; independent per building).
    next_scan: u16,
}

/// One psychic-sensor attack-line observation (Yuri psychic detection).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PsychicLine {
    pub detector: u32,
    pub target: u32,
    pub x: i32,
    pub y: i32,
}

impl Detection {
    fn house_mut(houses: &mut [HouseDetect; HOUSE_SLOTS], side: u8) -> Option<&mut HouseDetect> {
        houses.get_mut(side as usize)
    }

    fn house(houses: &[HouseDetect; HOUSE_SLOTS], side: u8) -> HouseDetect {
        houses
            .get(side as usize)
            .copied()
            .unwrap_or_default()
    }

    fn field_mut(fields: &mut Vec<SensorField>, side: u8, width: i32, height: i32) -> &mut SensorField {
        match fields.binary_search_by_key(&side, |f| f.side) {
            Ok(i) => &mut fields[i],
            Err(i) => {
                fields.insert(i, SensorField::new(side, width, height));
                &mut fields[i]
            }
        }
    }

    fn field(fields: &[SensorField], side: u8) -> Option<&SensorField> {
        fields
            .binary_search_by_key(&side, |f| f.side)
            .ok()
            .map(|i| &fields[i])
    }

    fn forget_ability_probe(&mut self, id: u32) {
        if let Ok(i) = self.ability_probes.binary_search(&id) {
            self.ability_probes.remove(i);
        }
    }
}

impl Battle {
    /// Bind sensor / detect-disguise detector. Zero ranges disable that probe.
    /// Prefer this after abilities bind so footprint is known; abilities
    /// `DetectProfile` alone is also scanned when no explicit row exists.
    pub fn configure_sensors(
        &mut self,
        id: u32,
        sensors: bool,
        sensor_range: u16,
        detect_disguise: bool,
        detect_disguise_range: u16,
        needs_power: bool,
        footprint_w: i32,
        footprint_h: i32,
    ) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let is_building = self.units[ui].kind == KIND_BASE;
        let side = self.units[ui].side;
        let x = self.units[ui].x;
        let y = self.units[ui].y;
        // Mobile units have personal recognition. Only a building registers
        // disguise coverage for its house, even if a mobile type has a range.
        let detect_disguise = is_building && detect_disguise && detect_disguise_range > 0;
        let live = (sensors && sensor_range > 0) || detect_disguise;
        let cloak_sensors = sensors && sensor_range > 0;
        if live {
            self.detection.forget_ability_probe(id);
        }
        // Unstamp previous row before mutate / remove.
        if let Ok(i) = self.detection.sensors.binary_search_by_key(&id, |r| r.id) {
            self.unstamp_sensor_at(i);
            if !live {
                self.detection.sensors.remove(i);
                return true;
            }
            self.detection.sensors[i] = SensorRow {
                id,
                sensors: cloak_sensors,
                sensor_range,
                detect_disguise,
                detect_disguise_range,
                needs_power: needs_power && is_building,
                footprint_w: footprint_w.max(1),
                footprint_h: footprint_h.max(1),
                stamp_x: x,
                stamp_y: y,
                stamped: false,
                stamp_side: side,
            };
        } else if live {
            let i = self
                .detection
                .sensors
                .binary_search_by_key(&id, |r| r.id)
                .unwrap_err();
            self.detection.sensors.insert(
                i,
                SensorRow {
                    id,
                    sensors: cloak_sensors,
                    sensor_range,
                    detect_disguise,
                    detect_disguise_range,
                    needs_power: needs_power && is_building,
                    footprint_w: footprint_w.max(1),
                    footprint_h: footprint_h.max(1),
                    stamp_x: x,
                    stamp_y: y,
                    stamped: false,
                    stamp_side: side,
                },
            );
        }
        // Stamp / unstamp only — pierce runs on [`Battle::tick_detection`] /
        // [`Battle::detection_refresh_power`] so configure-then-power-off stays cloaked.
        self.restamp_sensor_id(id);
        true
    }

    /// Bind a gap generator building. `radius == 0` clears the binding.
    pub fn configure_gap(&mut self, id: u32, radius: u16, spy_sat: bool) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].kind != KIND_BASE {
            return false;
        }
        let rows = &mut self.detection.gaps;
        match rows.binary_search_by_key(&id, |r| r.id) {
            Ok(i) => {
                if radius == 0 {
                    rows.remove(i);
                } else {
                    rows[i].radius = radius;
                    rows[i].spy_sat = spy_sat;
                    rows[i].refresh = 0;
                }
            }
            Err(i) => {
                if radius > 0 {
                    rows.insert(
                        i,
                        GapRow {
                            id,
                            radius,
                            refresh: 0,
                            spy_sat,
                        },
                    );
                }
            }
        }
        true
    }

    /// Bind a psychic detection building. `radius == 0` clears the binding.
    /// Fresh binds start a full [`PSYCHIC_SCAN_TICKS`] period (baseline ctor).
    pub fn configure_psychic(&mut self, id: u32, radius: u16) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].kind != KIND_BASE {
            return false;
        }
        let rows = &mut self.detection.psychics;
        match rows.binary_search_by_key(&id, |r| r.id) {
            Ok(i) => {
                if radius == 0 {
                    rows.remove(i);
                    self.detection
                        .psychic_lines
                        .retain(|l| l.detector != id);
                } else {
                    rows[i].radius = radius;
                    rows[i].next_scan = PSYCHIC_SCAN_TICKS;
                }
            }
            Err(i) => {
                if radius > 0 {
                    rows.insert(
                        i,
                        PsychicRow {
                            id,
                            radius,
                            next_scan: PSYCHIC_SCAN_TICKS,
                        },
                    );
                }
            }
        }
        true
    }

    /// Uplinks and radar are separate capabilities. Keep ids, not owners,
    /// so a captured site changes its beneficiary on the same simulation step.
    pub fn configure_spy_sat(&mut self, id: u32, enabled: bool) -> bool {
        let Some(ui) = self.index_of(id) else { return false };
        if self.units[ui].kind != KIND_BASE {
            return false;
        }
        let sites = &mut self.detection.satellites;
        match sites.binary_search(&id) {
            Ok(i) if !enabled => { sites.remove(i); }
            Err(i) if enabled => sites.insert(i, id),
            _ => {}
        }
        true
    }

    /// Low grid power switches off radar, but the satellite still reveals terrain.
    pub fn spy_sat_active(&self, side: u8) -> bool {
        self.detection.satellites.iter().any(|&id| {
            self.index_of(id).is_some_and(|ui| {
                let unit = &self.units[ui];
                unit.kind == KIND_BASE && unit.side == side && unit.hp > 0
                    && !self.building_up(ui) && !self.is_warped(id)
            })
        })
    }

    /// Mark a living building as a radar provider (`warped` excludes it).
    pub fn configure_radar(&mut self, id: u32, is_radar: bool, warped: bool) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].kind != KIND_BASE {
            return false;
        }
        let side = self.units[ui].side;
        let rows = &mut self.detection.radars;
        match rows.binary_search_by_key(&id, |r| r.id) {
            Ok(i) => {
                if !is_radar {
                    rows.remove(i);
                } else {
                    rows[i].warped = warped;
                }
            }
            Err(i) => {
                if is_radar {
                    rows.insert(i, RadarRow { id, warped });
                }
            }
        }
        self.refresh_radar_for_side(side);
        true
    }

    /// FreeRadar map flag: house radar stays on without a powered radar building.
    pub fn set_free_radar(&mut self, side: u8, free: bool) -> bool {
        let Some(h) = Detection::house_mut(&mut self.detection.houses, side) else {
            return false;
        };
        h.free_radar = free;
        self.refresh_radar_for_side(side);
        true
    }

    /// Observer seat: always pierces cloak / disguise for visibility queries.
    pub fn set_detection_observer(&mut self, side: u8, observer: bool) -> bool {
        let Some(h) = Detection::house_mut(&mut self.detection.houses, side) else {
            return false;
        };
        h.observer = observer;
        true
    }

    /// Update house power for detection buildings / radar.
    pub fn detection_set_power(&mut self, side: u8, powered: bool) -> bool {
        let Some(h) = Detection::house_mut(&mut self.detection.houses, side) else {
            return false;
        };
        h.powered = powered;
        true
    }

    /// Restart the house radar outage for `frames` ticks from now.
    pub fn blackout_radar(&mut self, side: u8, frames: u32) -> bool {
        if frames == 0 {
            return false;
        }
        let until = self.tick.saturating_add(frames);
        let Some(h) = Detection::house_mut(&mut self.detection.houses, side) else {
            return false;
        };
        h.blackout_until = until;
        // During the outage no provider can restore service. Only check
        // providers on expiry, including when the clock has saturated.
        if until > self.tick {
            self.record_radar_state(side, false);
        } else {
            self.refresh_radar_for_side(side);
        }
        true
    }

    /// Take the alliance snapshot at storm onset. A house acquiring its first
    /// radar mid-storm inherits the remaining outage. Clouds can outlive it.
    pub fn begin_storm_outage(&mut self, owner: u8, frames: u32) {
        for side in 0..=HOUSE_SIDE_MAX {
            if (self.skirmish_configured() && !self.is_combatant(side))
                || self.skirmish_eliminated(side)
                || self.detection.houses[usize::from(side)].observer
                || self.allied(owner, side)
            {
                continue;
            }
            self.blackout_radar(side, frames);
        }
    }

    /// Drop detection rows for a culled / reused id (not ability cloak/disguise).
    pub fn detection_forget(&mut self, id: u32) {
        self.detection.forget_ability_probe(id);
        if let Ok(i) = self.detection.satellites.binary_search(&id) {
            self.detection.satellites.remove(i);
        }
        if let Ok(i) = self.detection.sensors.binary_search_by_key(&id, |r| r.id) {
            self.unstamp_sensor_at(i);
            self.detection.sensors.remove(i);
        }
        let mut side = None;
        if let Ok(i) = self.detection.gaps.binary_search_by_key(&id, |r| r.id) {
            if let Some(ui) = self.index_of(id) {
                side = Some(self.units[ui].side);
            }
            self.detection.gaps.remove(i);
        }
        if let Ok(i) = self.detection.radars.binary_search_by_key(&id, |r| r.id) {
            if let Some(ui) = self.index_of(id) {
                side = Some(self.units[ui].side);
            }
            self.detection.radars.remove(i);
        }
        if let Ok(i) = self.detection.psychics.binary_search_by_key(&id, |r| r.id) {
            self.detection.psychics.remove(i);
            self.detection
                .psychic_lines
                .retain(|l| l.detector != id);
        }
        if let Some(s) = side {
            self.refresh_radar_for_side(s);
        }
    }

    /// Force-uncloak via abilities cloak state. Returns whether cloak was active.
    pub fn detection_uncloak(&mut self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if ui >= self.abilities.rows.len() {
            return false;
        }
        let was = self.abilities.rows[ui].cloak.uncloak();
        if was {
            self.abilities.pulses.push(super::abilities::AbilityPulse::CloakChanged {
                id,
                cloaked: false,
            });
        }
        was
    }

    /// Advance sensor pierce, disguise detect sets, gap clocks, radar expiry,
    /// and psychic scans. Call after [`Battle::tick_abilities`].
    pub fn tick_detection(&mut self) {
        self.sync_sensor_stamps();
        self.uncloak_in_sensor_range();
        self.tick_gaps();
        self.tick_psychics();
        self.tick_radar_blackouts();
    }

    /// Sensor reference count at `(x,y)` for `owner` (0 = uncovered).
    pub fn sensor_count_at(&self, owner: u8, x: i32, y: i32) -> i16 {
        Detection::field(&self.detection.sensor_fields, owner)
            .map(|f| f.get(x, y))
            .unwrap_or(0)
    }

    /// Whether any allied (or same) house has a positive sensor count on the cell.
    pub fn sensor_cell_covers(&self, viewer: u8, x: i32, y: i32) -> bool {
        if self.sensor_count_at(viewer, x, y) > 0 {
            return true;
        }
        for field in &self.detection.sensor_fields {
            if field.side != viewer
                && self.allied(viewer, field.side)
                && field.get(x, y) > 0
            {
                return true;
            }
        }
        false
    }

    /// Object activation order for a complete shroud rebuild. The indexed
    /// roster is sorted by id, independent of the scenario's placement order.
    pub fn sight_visit_order(&self, ui: usize) -> u64 {
        match self.agents[ui].activation {
            0 => u64::from(self.units[ui].id),
            serial => serial,
        }
    }

    /// Ready emitters in stable id order. Callers can fold house power
    /// without scanning every building on maps with no gap generators.
    pub fn gap_sites(&self) -> impl Iterator<Item = (usize, u16)> + '_ {
        self.detection.gaps.iter().filter_map(|g| {
            let ui = self.index_of(g.id)?;
            self.gap_ready(ui).then_some((ui, g.radius))
        })
    }

    /// Online fields, retaining the unit index for the terrain height projection.
    pub fn active_gap_sites(&self) -> impl Iterator<Item = (usize, u16)> + '_ {
        self.gap_sites().filter(|&(ui, _)| self.detector_powered(ui, true))
    }

    fn gap_ready(&self, ui: usize) -> bool {
        let unit = &self.units[ui];
        unit.hp > 0 && unit.kind == KIND_BASE && !self.building_up(ui)
            && !self.is_warped(unit.id)
    }

    /// Living powered gap disks for one owner.
    /// Tuple: `(id, x, y, radius, spy_sat)` — plain so match needs no re-export.
    pub fn list_gap_disks(&self, owner: u8) -> Vec<(u32, i32, i32, u16, bool)> {
        let mut out = Vec::new();
        for gap in &self.detection.gaps {
            let Some(ui) = self.index_of(gap.id) else {
                continue;
            };
            if !self.gap_ready(ui) || self.units[ui].side != owner {
                continue;
            }
            if !self.detector_powered(ui, true) {
                continue;
            }
            out.push((
                gap.id,
                self.units[ui].x,
                self.units[ui].y,
                gap.radius,
                gap.spy_sat,
            ));
        }
        out
    }

    /// All living powered gap disks: `(owner, id, x, y, radius, spy_sat)`.
    pub fn list_all_gap_disks(&self) -> Vec<(u8, u32, i32, i32, u16, bool)> {
        let mut out = Vec::new();
        for gap in &self.detection.gaps {
            let Some(ui) = self.index_of(gap.id) else {
                continue;
            };
            if !self.gap_ready(ui) || !self.detector_powered(ui, true) {
                continue;
            }
            out.push((
                self.units[ui].side,
                gap.id,
                self.units[ui].x,
                self.units[ui].y,
                gap.radius,
                gap.spy_sat,
            ));
        }
        out
    }

    /// Drain gap refresh pulses: `(owner, id, x, y, radius, powered, spy_sat)`.
    pub fn drain_gap_pulses(&mut self) -> Vec<(u8, u32, i32, i32, u16, bool, bool)> {
        let pulses = core::mem::take(&mut self.detection.gap_pulses);
        pulses
            .into_iter()
            .map(|p| {
                (
                    p.owner,
                    p.id,
                    p.x,
                    p.y,
                    p.radius,
                    p.powered,
                    p.spy_sat,
                )
            })
            .collect()
    }

    /// Whether radar is jammed for `side` (storm / blackout / missing power).
    pub fn radar_jammed(&self, side: u8) -> bool {
        !self.radar_enabled(side)
    }

    /// Latest psychic detection lines (HUD). Cleared on drain.
    pub fn drain_psychic_lines(&mut self) -> Vec<PsychicLine> {
        core::mem::take(&mut self.detection.psychic_lines)
    }

    /// Borrow current psychic lines without clearing.
    pub fn psychic_lines(&self) -> &[PsychicLine] {
        &self.detection.psychic_lines
    }

    /// Re-run sensor / disguise pierce after a house power flip.
    pub fn detection_refresh_power(&mut self, side: u8) {
        self.refresh_radar_for_side(side);
        self.detection.scratch.clear();
        for row in &self.detection.sensors {
            if let Some(ui) = self.index_of(row.id) {
                if self.units[ui].side == side && row.needs_power {
                    self.detection.scratch.push(row.id);
                }
            }
        }
        for row in &self.detection.gaps {
            if let Some(ui) = self.index_of(row.id) {
                if self.units[ui].side == side {
                    self.detection.scratch.push(row.id);
                }
            }
        }
        // Reset gap clocks without cloning scratch (gap ids are unique from sensors).
        let n = self.detection.scratch.len();
        for i in 0..n {
            let id = self.detection.scratch[i];
            if let Ok(gi) = self.detection.gaps.binary_search_by_key(&id, |r| r.id) {
                self.detection.gaps[gi].refresh = 0;
            }
        }
        self.sync_sensor_stamps();
        self.uncloak_in_sensor_range();
    }

    /// Existing radar outages survive changes to the alliance graph.
    pub fn detection_refresh_diplomacy(&mut self) {
        self.sync_sensor_stamps();
    }

    /// Whether house `side` currently has a live radar (HUD / intel).
    pub fn radar_enabled(&self, side: u8) -> bool {
        let house = Detection::house(&self.detection.houses, side);
        self.radar_enabled_with_power(side, house.powered)
    }

    /// The economy may settle after the detector tick, or on a place/sell
    /// command between ticks. Use its latest grid without advancing the sim.
    pub fn radar_enabled_with_power(&self, side: u8, powered: bool) -> bool {
        self.radar_available(side, powered, self.side_has_radar_building(side))
    }

    fn radar_available(&self, side: u8, powered: bool, provider: bool) -> bool {
        let house = Detection::house(&self.detection.houses, side);
        (house.free_radar || (powered && provider)) && self.tick >= house.blackout_until
    }

    /// Drain pending radar pulses (match HUD). Clears the buffer.
    pub fn drain_radar_pulses(&mut self) -> Vec<RadarPulse> {
        core::mem::take(&mut self.detection.events)
    }

    /// Terrain mirage (blocks some pathing / auto fire when undetected).
    pub fn has_terrain_disguise(&self, id: u32) -> bool {
        self.index_of(id)
            .and_then(|ui| self.abilities.rows.get(ui))
            .is_some_and(|r| r.disguise.has_terrain())
    }

    /// Area probes pierce disguise for their owner, independently of shared sight.
    pub fn disguise_detected_by(&self, viewer: u8, target: u32) -> bool {
        self.index_of(target).is_some_and(|ui| self.disguise_detected_at(viewer, ui))
    }

    pub(super) fn disguise_detected_at(&self, viewer: u8, ui: usize) -> bool {
        let target = &self.units[ui];
        Detection::house(&self.detection.houses, viewer).observer
            || Detection::field(&self.detection.disguise_fields, viewer)
                .is_some_and(|field| field.get(target.x, target.y) > 0)
            || self.ability_probe_covers(viewer, target.x, target.y, true)
    }

    /// Sensor visibility for a cloaked target as seen by `viewer`.
    /// Prefers continuous sensor cell counts; falls back to live range probes.
    pub fn cloak_detected_by(&self, viewer: u8, target_ui: usize) -> bool {
        if target_ui >= self.units.len() {
            return false;
        }
        if Detection::house(&self.detection.houses, viewer).observer {
            return true;
        }
        let target = &self.units[target_ui];
        let Some(row) = self.abilities.rows.get(target_ui) else {
            return true;
        };
        if !row.cloak.active || viewer == target.side {
            return true;
        }
        if row.cloak.needs_submerge {
            // Allied hulls can be visible in a skirmish, but sonar coverage
            // of a different house's hull belongs only to the observing side.
            return (!self.campaign
                && self.allied(viewer, target.side)
                && self.allied(target.side, viewer))
                || self.sensor_count_at(viewer, target.x, target.y) > 0
                || self.ability_probe_covers(viewer, target.x, target.y, false);
        }
        if self.allied(viewer, target.side) {
            return true;
        }
        if self.sensor_cell_covers(viewer, target.x, target.y) {
            return true;
        }
        self.sensor_covers(viewer, target_ui)
    }

    /// Gap generator covering `(x,y)` for hostile shroud unreveal (powered only).
    pub fn gap_covers_hostile(&self, owner: u8, x: i32, y: i32) -> Option<(u32, u16)> {
        let mut best: Option<(u32, u16)> = None;
        for gap in &self.detection.gaps {
            let Some(ui) = self.index_of(gap.id) else {
                continue;
            };
            if !self.gap_ready(ui) || self.units[ui].side != owner {
                continue;
            }
            if !self.detector_powered(ui, true) {
                continue;
            }
            let fp = self.structure_size(gap.id).unwrap_or((1, 1));
            let d = min_chebyshev_footprint(self.units[ui].x, self.units[ui].y, fp, x, y);
            if d <= i32::from(gap.radius) {
                let better = match best {
                    None => true,
                    Some((bid, _)) => gap.id < bid,
                };
                if better {
                    best = Some((gap.id, gap.radius));
                }
            }
        }
        best
    }

    /// Whether `owner` currently has a powered gap building (spy-sat re-reveal hook).
    pub fn gap_spy_sat(&self, owner: u8) -> bool {
        self.detection.gaps.iter().any(|g| {
            g.spy_sat
                && self.index_of(g.id).is_some_and(|ui| {
                    self.units[ui].hp > 0
                        && self.units[ui].side == owner
                        && self.detector_powered(ui, true)
                })
        })
    }

    /// Re-applying a terrain disguise does not detach an existing live target.
    pub(super) fn tracked_target_visible(&self, attacker: usize, target: usize) -> bool {
        if self.abilities.rows.get(target).is_some_and(|r| r.disguise.has_terrain()) {
            return !self.is_cloaked(self.units[target].id)
                || self.cloak_detected_by(self.units[attacker].side, target);
        }
        self.auto_target_visible(attacker, target)
    }

    /// Auto-acquire / retaliation visibility gate (cloak + disguise).
    pub(super) fn auto_target_visible(&self, attacker: usize, target: usize) -> bool {
        if attacker >= self.units.len() || target >= self.units.len() {
            return false;
        }
        let as_side = self.units[attacker].side;
        let tid = self.units[target].id;
        if self.is_cloaked(tid) && !self.cloak_detected_by(as_side, target) {
            return false;
        }
        if self.is_disguised(tid)
            && !self.can_attack_through_disguise(attacker, target, true, false)
        {
            return false;
        }
        true
    }

    /// Explicit attack / script fire may pass `force` to ignore terrain mirage only.
    pub(super) fn can_attack_through_disguise(
        &self,
        attacker: usize,
        target: usize,
        passive: bool,
        force: bool,
    ) -> bool {
        if attacker >= self.units.len() || target >= self.units.len() {
            return false;
        }
        let Some(row) = self.abilities.rows.get(target) else { return true };
        if !row.disguise.active || (!passive && (force || !row.disguise.has_terrain())) {
            return true;
        }
        self.attacker_has_detect_disguise(attacker)
            || !self.disguise_fools(self.units[attacker].side, self.controlling_house(attacker), target)
    }
}

impl Battle {
    fn uncloak_in_sensor_range(&mut self) {
        // Detector-centric spatial query (baseline findTechnosAroundDetector),
        // not cloaked-list × full sensor rescan.
        self.detection.scratch.clear();
        let sensor_n = self.detection.sensors.len();
        for i in 0..sensor_n {
            let sensor = self.detection.sensors[i];
            if !sensor.sensors || sensor.sensor_range == 0 {
                continue;
            }
            self.collect_cloak_hits_around(sensor);
        }
        // Ability-only detectors not already listed as explicit rows.
        self.detection.ability_probes.clear();
        let unit_n = self.units.len().min(self.abilities.rows.len());
        for ui in 0..unit_n {
            let u = self.units[ui];
            let d = self.abilities.rows[ui].detect;
            if u.hp <= 0 || !((d.sensors && d.sensor_range > 0)
                || (u.kind == KIND_BASE && d.detect_disguise && d.detect_disguise_range > 0))
            {
                continue;
            }
            if self
                .detection
                .sensors
                .binary_search_by_key(&u.id, |r| r.id)
                .is_ok()
            {
                continue;
            }
            self.detection.ability_probes.push(u.id);
            if !d.sensors || d.sensor_range == 0 {
                continue;
            }
            let fp = self.structure_size(u.id).unwrap_or((1, 1));
            let sensor = SensorRow {
                id: u.id,
                sensors: true,
                sensor_range: d.sensor_range,
                detect_disguise: false,
                detect_disguise_range: 0,
                needs_power: u.kind == KIND_BASE,
                footprint_w: fp.0.max(1),
                footprint_h: fp.1.max(1),
                stamp_x: u.x,
                stamp_y: u.y,
                stamped: false,
                stamp_side: u.side,
            };
            self.collect_cloak_hits_around(sensor);
        }
        self.detection.scratch.sort_unstable();
        self.detection.scratch.dedup();
        let n = self.detection.scratch.len();
        // scratch packs (id in low bits via sequential pairs?): store ids only;
        // side recovered from unit after uncloak decision via sensor field / probe.
        for i in 0..n {
            let id = self.detection.scratch[i];
            let Some(ti) = self.index_of(id) else {
                continue;
            };
            if !self.is_cloaked(id) {
                continue;
            }
            let t_side = self.units[ti].side;
            let tx = self.units[ti].x;
            let ty = self.units[ti].y;
            let hit = self
                .first_hostile_sensor_field(t_side, tx, ty)
                .or_else(|| self.first_hostile_sensor(t_side, tx, ty));
            if let Some(s_side) = hit {
                let _ = self.detection_uncloak(id);
                self.push_radar_pulse(RadarEventKind::GenericNonCombat, s_side, tx, ty);
                self.collect_allied_sides(s_side);
                let n_allies = self.detection.scratch_sides.len();
                for i in 0..n_allies {
                    let ally = self.detection.scratch_sides[i];
                    self.push_radar_pulse(RadarEventKind::GenericNonCombat, ally, tx, ty);
                }
            }
        }
    }

    /// Push cloaked hostile ids near `sensor` into `detection.scratch` via cell occupancy.
    fn collect_cloak_hits_around(&mut self, sensor: SensorRow) {
        let Some(si) = self.index_of(sensor.id) else {
            return;
        };
        if self.units[si].hp <= 0 || !self.detector_powered(si, sensor.needs_power) {
            return;
        }
        let s_side = self.units[si].side;
        let sx = self.units[si].x;
        let sy = self.units[si].y;
        let range = i32::from(sensor.sensor_range);
        let fw = sensor.footprint_w.max(1);
        let fh = sensor.footprint_h.max(1);
        let min_x = sx.saturating_sub(range).max(0);
        let max_x = sx
            .saturating_add(fw.saturating_sub(1))
            .saturating_add(range)
            .min(self.width.saturating_sub(1));
        let min_y = sy.saturating_sub(range).max(0);
        let max_y = sy
            .saturating_add(fh.saturating_sub(1))
            .saturating_add(range)
            .min(self.height.saturating_sub(1));
        if min_x > max_x || min_y > max_y {
            return;
        }
        let mut cell_buf = core::mem::take(&mut self.detection.cell_scratch);
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let d = min_chebyshev_footprint(sx, sy, (fw, fh), x, y);
                if d > range {
                    continue;
                }
                self.collect_layers_at_cell(x, y, &mut cell_buf);
                for &id in &cell_buf {
                    let Some(ti) = self.index_of(id) else {
                        continue;
                    };
                    if self.units[ti].hp <= 0 || self.allied(s_side, self.units[ti].side) {
                        continue;
                    }
                    // Detection of a submerged hull never resets its cloak
                    // clock or announces its position to other viewers.
                    let Some(row) = self.abilities.rows.get(ti) else { continue };
                    if !row.cloak.active || row.cloak.needs_submerge {
                        continue;
                    }
                    if !self.detection.scratch.contains(&id) {
                        self.detection.scratch.push(id);
                    }
                }
            }
        }
        self.detection.cell_scratch = cell_buf;
    }

    fn first_hostile_sensor_field(&self, t_side: u8, tx: i32, ty: i32) -> Option<u8> {
        let mut best: Option<u8> = None;
        for field in &self.detection.sensor_fields {
            if self.allied(field.side, t_side) {
                continue;
            }
            if field.get(tx, ty) > 0 {
                let better = match best {
                    None => true,
                    Some(b) => field.side < b,
                };
                if better {
                    best = Some(field.side);
                }
            }
        }
        best
    }

    fn first_hostile_sensor(&self, t_side: u8, tx: i32, ty: i32) -> Option<u8> {
        for sensor in self.iter_sensors() {
            let Some(si) = self.index_of(sensor.id) else {
                continue;
            };
            if self.units[si].hp <= 0 || !sensor.sensors {
                continue;
            }
            let s_side = self.units[si].side;
            if self.allied(s_side, t_side) {
                continue;
            }
            if !self.detector_powered(si, sensor.needs_power) {
                continue;
            }
            let d = min_chebyshev_footprint(
                self.units[si].x,
                self.units[si].y,
                (sensor.footprint_w, sensor.footprint_h),
                tx,
                ty,
            );
            if d <= i32::from(sensor.sensor_range) {
                return Some(s_side);
            }
        }
        None
    }

    fn tick_gaps(&mut self) {
        let n = self.detection.gaps.len();
        for i in 0..n {
            let id = self.detection.gaps[i].id;
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            if !self.gap_ready(ui) {
                self.detection.gaps[i].refresh = 0;
                continue;
            }
            if self.detection.gaps[i].refresh > 0 {
                self.detection.gaps[i].refresh =
                    self.detection.gaps[i].refresh.saturating_sub(1);
            }
            if self.detection.gaps[i].refresh == 0 {
                self.detection.gaps[i].refresh = GAP_REFRESH_TICKS;
                let owner = self.units[ui].side;
                let powered = self.detector_powered(ui, true);
                let pulse = GapPulse {
                    owner,
                    id,
                    x: self.units[ui].x,
                    y: self.units[ui].y,
                    radius: self.detection.gaps[i].radius,
                    powered,
                    spy_sat: self.detection.gaps[i].spy_sat,
                };
                self.detection.gap_pulses.push(pulse);
            }
        }
    }

    fn tick_psychics(&mut self) {
        // Baseline PsychicDetectorTrait: each building owns nextScan + detectionLines.
        // Low power / warp / death → disable (clear lines, nextScan = 0).
        // Radius tests the attack *destination* only (currentTarget / order aim),
        // never the gunner's cell. Aims are indexed once, then queried per disk.
        let n = self.detection.psychics.len();
        self.detection.scratch.clear();
        for i in 0..n {
            let id = self.detection.psychics[i].id;
            let Some(ui) = self.index_of(id) else {
                self.detection.psychics[i].next_scan = 0;
                self.detection
                    .psychic_lines
                    .retain(|l| l.detector != id);
                continue;
            };
            if self.units[ui].hp <= 0
                || !self.detector_powered(ui, true)
                || self.is_warped(id)
            {
                // Baseline disable(): clear lines and arm an immediate rescan.
                self.detection.psychics[i].next_scan = 0;
                self.detection
                    .psychic_lines
                    .retain(|l| l.detector != id);
                continue;
            }
            let row = &mut self.detection.psychics[i];
            if row.next_scan > 0 {
                row.next_scan = row.next_scan.saturating_sub(1);
            }
            if row.next_scan == 0 {
                row.next_scan = PSYCHIC_SCAN_TICKS;
                self.detection.scratch.push(id);
            }
        }
        if self.detection.scratch.is_empty() {
            return;
        }
        self.rebuild_psychic_aims();
        let scan_n = self.detection.scratch.len();
        for si in 0..scan_n {
            let id = self.detection.scratch[si];
            self.rescan_psychic_detector(id);
        }
        self.detection
            .psychic_lines
            .sort_unstable_by_key(|l| (l.detector, l.target));
        self.detection
            .psychic_lines
            .dedup_by_key(|l| (l.detector, l.target));
    }

    /// One army walk → reusable `(cell_key, attacker_id)` aim index.
    fn rebuild_psychic_aims(&mut self) {
        self.detection.psychic_aims.clear();
        let unit_n = self.units.len().min(self.agents.len());
        for ti in 0..unit_n {
            let tu = self.units[ti];
            if tu.hp <= 0 {
                continue;
            }
            // Baseline: attackTrait.currentTarget, else unitOrderTrait target /
            // first path node. Radius always tests that destination cell.
            let (tx, ty) = match self.agents[ti].order {
                Order::Attack { target } | Order::Guard { target } | Order::Repair { target } => {
                    match self.index_of(target) {
                        Some(i) if self.units[i].hp > 0 => {
                            (self.units[i].x, self.units[i].y)
                        }
                        _ => continue,
                    }
                }
                Order::Move { x, y } | Order::AttackGround { x, y, .. } => (x, y),
                Order::Idle | Order::AreaUnload | Order::Unfold { .. } => continue,
            };
            let Some(key) = SensorField::cell_key(tx, ty) else {
                continue;
            };
            self.detection.psychic_aims.push((key, tu.id));
        }
        self.detection.psychic_aims.sort_unstable();
    }

    /// Replace one detector's lines via the shared aim index (disk cells only).
    fn rescan_psychic_detector(&mut self, detector: u32) {
        self.detection
            .psychic_lines
            .retain(|l| l.detector != detector);
        let Ok(pi) = self
            .detection
            .psychics
            .binary_search_by_key(&detector, |r| r.id)
        else {
            return;
        };
        let radius = self.detection.psychics[pi].radius;
        let Some(ui) = self.index_of(detector) else {
            return;
        };
        if self.units[ui].hp <= 0
            || !self.detector_powered(ui, true)
            || self.is_warped(detector)
        {
            return;
        }
        let dside = self.units[ui].side;
        let dx = self.units[ui].x;
        let dy = self.units[ui].y;
        let r = i32::from(radius);
        let min_x = dx.saturating_sub(r).max(0);
        let max_x = dx.saturating_add(r).min(self.width.saturating_sub(1));
        let min_y = dy.saturating_sub(r).max(0);
        let max_y = dy.saturating_add(r).min(self.height.saturating_sub(1));
        if min_x > max_x || min_y > max_y {
            return;
        }
        let mut aim_buf = core::mem::take(&mut self.detection.cell_scratch);
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                if chebyshev(dx, dy, x, y) > r {
                    continue;
                }
                let Some(key) = SensorField::cell_key(x, y) else {
                    continue;
                };
                Self::collect_aims_at_key(&self.detection.psychic_aims, key, &mut aim_buf);
                for &attacker in &aim_buf {
                    let Some(ai) = self.index_of(attacker) else {
                        continue;
                    };
                    if self.units[ai].hp <= 0 || self.allied(dside, self.units[ai].side) {
                        continue;
                    }
                    self.detection.psychic_lines.push(PsychicLine {
                        detector,
                        target: attacker,
                        x,
                        y,
                    });
                }
            }
        }
        self.detection.cell_scratch = aim_buf;
    }

    fn collect_aims_at_key(aims: &[(u32, u32)], key: u32, out: &mut Vec<u32>) {
        out.clear();
        let start = aims.partition_point(|&(k, _)| k < key);
        for &(k, id) in aims[start..].iter() {
            if k != key {
                break;
            }
            out.push(id);
        }
    }

    fn tick_radar_blackouts(&mut self) {
        let tick = self.tick;
        // A provider can finish building, change hands, or disappear without
        // an intervening power event. Visit only the sparse provider list.
        let mut providers = [false; HOUSE_SLOTS];
        let mut keep = 0;
        for index in 0..self.detection.radars.len() {
            let row = self.detection.radars[index];
            let Some(ui) = self.index_of(row.id) else { continue };
            if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
                continue;
            }
            self.detection.radars[keep] = row;
            keep += 1;
            if let Some(ready) = providers.get_mut(usize::from(self.units[ui].side)) {
                *ready |= self.radar_provider_ready(ui, row);
            }
        }
        self.detection.radars.truncate(keep);
        for side in 0..=HOUSE_SIDE_MAX {
            let house = Detection::house(&self.detection.houses, side);
            let expired = house.blackout_until != 0 && tick >= house.blackout_until;
            if expired {
                if let Some(h) = Detection::house_mut(&mut self.detection.houses, side) {
                    h.blackout_until = 0;
                }
            }
            let provider = providers[usize::from(side)];
            if expired || house.radar_on || provider {
                let online = self.radar_available(side, house.powered, provider);
                self.record_radar_state(side, online);
            }
        }
    }

    fn refresh_radar_for_side(&mut self, side: u8) {
        self.record_radar_state(side, self.radar_enabled(side));
    }

    fn record_radar_state(&mut self, side: u8, now: bool) {
        let was = Detection::house(&self.detection.houses, side).radar_on;
        if let Some(h) = Detection::house_mut(&mut self.detection.houses, side) {
            h.radar_on = now;
        }
        if was != now {
            let kind = if now {
                RadarEventKind::RadarOn
            } else {
                RadarEventKind::RadarOff
            };
            self.push_radar_pulse(kind, side, 0, 0);
        }
    }

    fn radar_provider_ready(&self, ui: usize, row: RadarRow) -> bool {
        !row.warped && !self.building_up(ui) && !self.is_warped(row.id)
    }

    fn side_has_radar_building(&self, side: u8) -> bool {
        self.detection.radars.iter().any(|row| {
            self.index_of(row.id).is_some_and(|ui| {
                self.units[ui].hp > 0
                    && self.units[ui].side == side
                    && self.units[ui].kind == KIND_BASE
                    && self.radar_provider_ready(ui, *row)
            })
        })
    }

    pub(super) fn detector_powered(&self, ui: usize, needs_power: bool) -> bool {
        if !needs_power {
            return true;
        }
        let side = self.units[ui].side;
        Detection::house(&self.detection.houses, side).powered
    }

    /// A granted detector has no explicit stamp. Probe only those sources
    /// using the same open disk as SensorField, without rescanning the army.
    fn ability_probe_covers(&self, viewer: u8, x: i32, y: i32, disguise: bool) -> bool {
        self.detection.ability_probes.iter().any(|&id| {
            let Some(ui) = self.index_of(id) else { return false };
            let unit = self.units[ui];
            if unit.side != viewer || unit.hp <= 0
                || !self.detector_powered(ui, unit.kind == KIND_BASE)
            {
                return false;
            }
            let Some(row) = self.abilities.rows.get(ui) else { return false };
            let profile = row.detect;
            let radius = match disguise {
                true if unit.kind == KIND_BASE && profile.detect_disguise => u64::from(profile.detect_disguise_range),
                false if profile.sensors => u64::from(profile.sensor_range),
                _ => return false,
            };
            let (w, h) = self.structure_size(id).unwrap_or((1, 1));
            let dx = u64::from((unit.x + w / 2).abs_diff(x));
            let dy = u64::from((unit.y + h / 2).abs_diff(y));
            dx < radius && dy < radius && dx * dx + dy * dy < radius * radius
        })
    }

    fn sensor_covers(&self, viewer: u8, target_ui: usize) -> bool {
        let tx = self.units[target_ui].x;
        let ty = self.units[target_ui].y;
        for sensor in self.iter_sensors() {
            if !sensor.sensors {
                continue;
            }
            let Some(si) = self.index_of(sensor.id) else {
                continue;
            };
            if self.units[si].hp <= 0 {
                continue;
            }
            let s_side = self.units[si].side;
            if s_side != viewer && !self.allied(viewer, s_side) {
                continue;
            }
            if !self.detector_powered(si, sensor.needs_power) {
                continue;
            }
            let d = min_chebyshev_footprint(
                self.units[si].x,
                self.units[si].y,
                (sensor.footprint_w, sensor.footprint_h),
                tx,
                ty,
            );
            if d <= i32::from(sensor.sensor_range) {
                return true;
            }
        }
        false
    }

    /// Individual recognition does not require an area or reveal to other units.
    fn attacker_has_detect_disguise(&self, attacker: usize) -> bool {
        self.abilities.rows.get(attacker).is_some_and(|r| r.detect.detect_disguise)
            || self.detection.sensors.binary_search_by_key(&self.units[attacker].id, |r| r.id)
                .is_ok_and(|i| self.detection.sensors[i].detect_disguise)
    }

    /// Fill `scratch_sides` with sides allied to `side` (excluding `side`).
    fn collect_allied_sides(&mut self, side: u8) {
        self.detection.scratch_sides.clear();
        for ally in 0..=HOUSE_SIDE_MAX {
            if ally != side && self.allied(side, ally) {
                self.detection.scratch_sides.push(ally);
            }
        }
    }

    fn push_radar_pulse(&mut self, kind: RadarEventKind, side: u8, x: i32, y: i32) {
        self.push_radar_event(kind, side, (x, y), (x, y));
    }

    pub(super) fn push_radar_event(
        &mut self,
        kind: RadarEventKind,
        side: u8,
        (x, y): (i32, i32),
        source: (i32, i32),
    ) {
        self.detection.events.push(RadarPulse {
            kind,
            side,
            x,
            y,
            source,
            tick: self.tick,
        });
    }

    /// Explicit sensor rows, then ability DetectProfile fallbacks not already listed.
    fn iter_sensors(&self) -> impl Iterator<Item = SensorRow> + '_ {
        let explicit = self.detection.sensors.iter().copied();
        let from_abilities = self.units.iter().enumerate().filter_map(|(ui, u)| {
            if u.hp <= 0 || ui >= self.abilities.rows.len() {
                return None;
            }
            if self
                .detection
                .sensors
                .binary_search_by_key(&u.id, |r| r.id)
                .is_ok()
            {
                return None;
            }
            let d = self.abilities.rows[ui].detect;
            let sensors = d.sensors && d.sensor_range > 0;
            let detect_disguise = d.detect_disguise && d.detect_disguise_range > 0;
            if !sensors && !detect_disguise {
                return None;
            }
            let fp = self.structure_size(u.id).unwrap_or((1, 1));
            Some(SensorRow {
                id: u.id,
                sensors,
                sensor_range: d.sensor_range,
                detect_disguise,
                detect_disguise_range: d.detect_disguise_range,
                needs_power: u.kind == KIND_BASE,
                footprint_w: fp.0.max(1),
                footprint_h: fp.1.max(1),
                stamp_x: u.x,
                stamp_y: u.y,
                stamped: false,
                stamp_side: u.side,
            })
        });
        explicit.chain(from_abilities)
    }

    /// Stamp both channels on changes only. Debit the old owner and position even
    /// when the source has already moved, changed sides or been removed.
    fn adjust_sensor_coverage(&mut self, row: SensorRow, delta: i16) {
        let x = row.stamp_x + row.footprint_w / 2;
        let y = row.stamp_y + row.footprint_h / 2;
        for (fields, enabled, range) in [
            (&mut self.detection.sensor_fields, row.sensors, row.sensor_range),
            (&mut self.detection.disguise_fields, row.detect_disguise, row.detect_disguise_range),
        ] {
            if enabled && range > 0 {
                Detection::field_mut(fields, row.stamp_side, self.width, self.height)
                    .stamp_disk(x, y, i32::from(range), delta, delta < 0);
            }
        }
    }

    fn unstamp_sensor_at(&mut self, index: usize) {
        let row = self.detection.sensors[index];
        if row.stamped {
            self.adjust_sensor_coverage(row, -1);
            self.detection.sensors[index].stamped = false;
        }
    }

    fn restamp_sensor_id(&mut self, id: u32) {
        let Ok(i) = self.detection.sensors.binary_search_by_key(&id, |r| r.id) else {
            return;
        };
        self.restamp_sensor_at(i);
    }

    fn restamp_sensor_at(&mut self, index: usize) {
        let row = self.detection.sensors[index];
        let Some(ui) = self.index_of(row.id) else {
            self.unstamp_sensor_at(index);
            return;
        };
        if self.units[ui].hp <= 0 {
            self.unstamp_sensor_at(index);
            return;
        }
        if !self.detector_powered(ui, row.needs_power) {
            self.unstamp_sensor_at(index);
            return;
        }
        let side = self.units[ui].side;
        let x = self.units[ui].x;
        let y = self.units[ui].y;
        if row.stamped
            && row.stamp_x == x
            && row.stamp_y == y
            && row.stamp_side == side
        {
            return;
        }
        if row.stamped {
            self.unstamp_sensor_at(index);
        }
        let updated = SensorRow {
            stamp_x: x, stamp_y: y, stamp_side: side, stamped: true, ..row
        };
        self.adjust_sensor_coverage(updated, 1);
        self.detection.sensors[index] = updated;
    }

    /// Move / power / death: keep sensor cell counts aligned without full rebuild.
    fn sync_sensor_stamps(&mut self) {
        let n = self.detection.sensors.len();
        for i in 0..n {
            self.restamp_sensor_at(i);
        }
        // Ability-only detectors (no explicit row) still cover via range probe;
        // stamp only explicit rows to keep counts owner-stable.
    }
}

/// Minimum Chebyshev distance from `(tx,ty)` to any cell of the footprint.
fn min_chebyshev_footprint(x: i32, y: i32, footprint: (i32, i32), tx: i32, ty: i32) -> i32 {
    let (fw, fh) = (footprint.0.max(1), footprint.1.max(1));
    let mut best = i32::MAX;
    for oy in 0..fh {
        for ox in 0..fw {
            let d = chebyshev(x.saturating_add(ox), y.saturating_add(oy), tx, ty);
            if d < best {
                best = d;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        KIND_INFANTRY, KIND_TANK, NavalProfile, SIDE_ENEMY, SIDE_PLAYER, Unit, VeteranLevel,
        default_hp,
    };
    use super::super::abilities::UnitAbilityBind;
    use alloc::vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn cloak_bind() -> UnitAbilityBind {
        UnitAbilityBind {
            cloakable: true,
            ..UnitAbilityBind::default()
        }
    }

    fn submerged_veteran() -> Battle {
        let mut b = Battle::new(
            16,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 3, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 1),
                u(3, 4, KIND_TANK, 6, 1),
                u(4, 5, KIND_TANK, 7, 1),
            ],
            open(16, 4),
        );
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 1), (SIDE_ENEMY, 2), (4, 2), (5, 0)]));
        assert!(b.configure_naval(2, NavalProfile {
            naval: true,
            underwater: true,
            ..Default::default()
        }));
        assert!(b.configure_abilities(2, UnitAbilityBind {
            trainable: true,
            cost: 100,
            initial_level: VeteranLevel::Veteran,
            needs_submerge: true,
            ..cloak_bind()
        }));
        b.tick_abilities();
        assert!(b.is_cloaked(2));
        b.clear_ability_pulses();
        b
    }

    fn check_sub_view(b: &Battle, viewer: u8, visible: bool) {
        let target = b.index_of(2).unwrap();
        assert!(b.is_cloaked(2) && b.is_submerged(2));
        assert_eq!(b.cloak_detected_by(viewer, target), visible);
        assert_eq!(b.body_visible_at(viewer, target), visible);
        assert_eq!(b.insignia_for(viewer, 2).is_some(), visible);
    }

    #[test]
    fn sonar_reveals_only_to_its_viewer_until_the_detector_leaves() {
        let mut b = submerged_veteran();
        check_sub_view(&b, SIDE_ENEMY, true);
        check_sub_view(&b, 4, true);
        check_sub_view(&b, SIDE_PLAYER, false);
        check_sub_view(&b, 5, false);
        assert!(b.configure_sensors(1, true, 4, false, 0, false, 1, 1));
        b.tick_detection();
        let sub = b.index_of(2).unwrap();
        let detector = b.index_of(1).unwrap();
        let other = b.index_of(4).unwrap();
        check_sub_view(&b, SIDE_PLAYER, true);
        check_sub_view(&b, 5, false);
        assert!(b.auto_target_visible(detector, sub));
        assert!(!b.auto_target_visible(other, sub));
        assert!(b.set_detection_observer(5, true));
        check_sub_view(&b, 5, true);
        assert!(b.set_detection_observer(5, false));
        assert!(b.power_relocate(1, 12, 1));
        b.tick_detection();
        assert_eq!(b.sensor_count_at(SIDE_PLAYER, 5, 1), 0);
        check_sub_view(&b, SIDE_PLAYER, false);
        check_sub_view(&b, 5, false);
        assert!(!b.tracked_target_visible(detector, sub));
        assert!(b.ability_pulses().is_empty());
        assert!(b.drain_radar_pulses().is_empty());
    }

    #[test]
    fn campaign_ally_needs_own_sonar_even_with_a_detecting_partner() {
        let mut b = submerged_veteran();
        b.set_campaign(true);
        assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, true));
        assert!(b.set_campaign_alliance(SIDE_PLAYER, 4, true));
        assert!(b.configure_sensors(3, true, 5, false, 0, false, 1, 1));
        b.tick_detection();
        check_sub_view(&b, SIDE_ENEMY, true);
        check_sub_view(&b, 4, true);
        check_sub_view(&b, SIDE_PLAYER, false);
        assert!(b.configure_sensors(1, true, 4, false, 0, false, 1, 1));
        b.tick_detection();
        check_sub_view(&b, SIDE_PLAYER, true);
        assert!(b.configure_sensors(1, false, 0, false, 0, false, 1, 1));
        check_sub_view(&b, SIDE_PLAYER, false);
    }

    #[test]
    fn granted_sonar_and_explicit_sonar_use_the_same_cell_disk() {
        for granted in [false, true] {
            let mut b = submerged_veteran();
            if granted {
                assert!(b.configure_abilities(1, UnitAbilityBind {
                    sensors: true,
                    sensor_range: 4,
                    ..Default::default()
                }));
            } else {
                assert!(b.configure_sensors(1, true, 4, false, 0, false, 1, 1));
            }
            b.tick_detection();
            check_sub_view(&b, SIDE_PLAYER, true);
            check_sub_view(&b, 5, false);
            assert!(b.power_relocate(1, 9, 1));
            b.tick_detection();
            check_sub_view(&b, SIDE_PLAYER, false);
            assert!(b.power_relocate(1, 3, 1));
            b.tick_detection();
            check_sub_view(&b, SIDE_PLAYER, true);
            assert!(b.configure_sensors(1, true, 1, false, 0, false, 1, 1));
            check_sub_view(&b, SIDE_PLAYER, false);
        }
    }

    fn disguise_bind(side: u8) -> UnitAbilityBind {
        UnitAbilityBind {
            can_disguise: true,
            perma_disguise: true,
            house_side: side,
            ..UnitAbilityBind::default()
        }
    }

    #[test]
    fn sensor_uncloaks_hostile_and_blocks_auto_until_seen() {
        let mut b = Battle::new(
            16,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                u(3, SIDE_PLAYER, KIND_BASE, 2, 0),
            ],
            open(16, 4),
        );
        b.abilities.ensure_len(b.units().len());
        assert!(b.configure_abilities(2, cloak_bind()));
        // delay 0 → engage on first abilities tick.
        b.tick_abilities();
        assert!(b.is_cloaked(2));
        let ei = b.index_of(2).unwrap();
        let pi = b.index_of(1).unwrap();
        assert!(!b.auto_target_visible(pi, ei));

        assert!(b.configure_sensors(3, true, 5, false, 0, true, 1, 1));
        b.detection_set_power(SIDE_PLAYER, true);
        b.tick_detection();
        assert!(!b.is_cloaked(2), "sensor must force-uncloak");
        assert!(b.auto_target_visible(pi, ei));
    }

    #[test]
    fn unpowered_building_sensor_does_not_pierce() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open(12, 2),
        );
        b.abilities.ensure_len(b.units().len());
        assert!(b.configure_abilities(2, cloak_bind()));
        b.tick_abilities();
        assert!(b.configure_sensors(1, true, 4, false, 0, true, 1, 1));
        b.detection_set_power(SIDE_PLAYER, false);
        b.tick_detection();
        assert!(b.is_cloaked(2));
        b.detection_set_power(SIDE_PLAYER, true);
        b.detection_refresh_power(SIDE_PLAYER);
        assert!(!b.is_cloaked(2));
    }

    #[test]
    fn disguise_detection_is_private_even_with_allied_sight() {
        let mut b = Battle::new(
            16,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, 4, KIND_BASE, 1, 0),
            ],
            open(16, 2),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 0), (4, 1)]));
        b.abilities.ensure_len(b.units().len());
        let mut g = *b.ability_globals();
        g.infantry_disguise[1] = 9;
        b.set_ability_globals(g);
        assert!(b.configure_abilities(2, disguise_bind(SIDE_ENEMY)));
        assert!(b.is_disguised(2));
        assert!(b.configure_sensors(3, false, 0, true, 5, false, 1, 1));
        b.tick_detection();
        assert!(b.disguise_detected_by(4, 2));
        assert!(!b.disguise_detected_by(SIDE_PLAYER, 2));
        assert!(b.configure_abilities(1, UnitAbilityBind {
            detect_disguise: true, detect_disguise_range: 5, ..Default::default()
        }));
        assert!(b.configure_sensors(1, false, 0, true, 5, false, 1, 1));
        b.tick_detection();
        assert!(b.attacker_has_detect_disguise(0));
        assert!(!b.disguise_detected_by(SIDE_PLAYER, 2));
        b.detection_forget(3);
        assert!(!b.disguise_detected_by(4, 2));
    }

    #[test]
    fn detection_disks_use_the_center_exclude_the_rim_and_unstamp_independently() {
        let mut b = Battle::new(36, 36, vec![
            u(1, SIDE_PLAYER, KIND_BASE, 15, 15),
            u(2, SIDE_ENEMY, KIND_TANK, 30, 16),
            u(3, SIDE_ENEMY, KIND_TANK, 31, 16),
            u(4, SIDE_ENEMY, KIND_TANK, 25, 28),
            u(5, SIDE_ENEMY, KIND_TANK, 27, 27),
            u(6, SIDE_PLAYER, KIND_BASE, 30, 15),
        ], open(36, 36));
        assert!(b.configure_sensors(1, true, 3, true, 15, true, 2, 2));
        assert!(b.disguise_detected_by(SIDE_PLAYER, 2));
        for id in 3..=5 {
            assert!(!b.disguise_detected_by(SIDE_PLAYER, id));
        }
        assert_eq!(b.sensor_count_at(SIDE_PLAYER, 30, 16), 0);
        assert!(b.configure_sensors(6, false, 0, true, 2, false, 1, 1));
        b.detection_set_power(SIDE_PLAYER, false);
        b.detection_refresh_power(SIDE_PLAYER);
        assert!(b.disguise_detected_by(SIDE_PLAYER, 2));
        b.detection_forget(6);
        assert!(!b.disguise_detected_by(SIDE_PLAYER, 2));
        b.detection_set_power(SIDE_PLAYER, true);
        b.detection_refresh_power(SIDE_PLAYER);
        assert!(b.disguise_detected_by(SIDE_PLAYER, 2));
    }

    #[test]
    fn satellite_tracks_live_ownership_without_granting_the_house_radar() {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_PLAYER, KIND_BASE, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 0),
            ],
            open(8, 2),
        );
        b.set_campaign(true);
        assert!(!b.configure_spy_sat(3, true));
        assert!(b.configure_spy_sat(2, true));
        assert!(b.configure_spy_sat(1, true));
        assert!(b.configure_spy_sat(1, true));
        assert!(b.detection_set_power(SIDE_PLAYER, false));
        assert!(b.spy_sat_active(SIDE_PLAYER));
        assert!(!b.radar_enabled(SIDE_PLAYER));
        assert_eq!(b.scenario_transfer(&[1], SIDE_ENEMY), vec![1]);
        assert!(b.spy_sat_active(SIDE_ENEMY));
        assert!(b.spy_sat_active(SIDE_PLAYER));
        assert!(b.begin_buildup(2, 3));
        assert!(!b.spy_sat_active(SIDE_PLAYER));
        assert!(b.configure_spy_sat(1, false));
        assert!(!b.spy_sat_active(SIDE_ENEMY));
    }

    #[test]
    fn radar_tracks_owner_loss_and_culls_dead_providers() {
        let mut b = Battle::new(8, 2, vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 7, 1),
        ], open(8, 2));
        assert!(b.configure_radar(1, true, false));
        assert!(b.radar_enabled(SIDE_PLAYER));
        b.drain_radar_pulses();
        b.units[0].side = SIDE_ENEMY;
        assert!(!b.radar_enabled(SIDE_PLAYER));
        assert!(b.radar_enabled(SIDE_ENEMY));
        b.tick_detection();
        let changes = b.drain_radar_pulses();
        assert!(changes.iter().any(|p| p.side == SIDE_PLAYER && p.kind == RadarEventKind::RadarOff));
        assert!(changes.iter().any(|p| p.side == SIDE_ENEMY && p.kind == RadarEventKind::RadarOn));
        b.units[0].hp = 0;
        assert!(!b.radar_enabled(SIDE_ENEMY));
        b.tick_detection();
        assert!(b.detection.radars.is_empty());
        assert!(b.drain_radar_pulses().iter().any(|p| {
            p.side == SIDE_ENEMY && p.kind == RadarEventKind::RadarOff
        }));
    }

    #[test]
    fn radar_needs_powered_building_unless_free() {
        let mut b = Battle::new(
            8,
            2,
            vec![u(1, SIDE_PLAYER, KIND_BASE, 0, 0)],
            open(8, 2),
        );
        assert!(b.configure_radar(1, true, false));
        b.detection_set_power(SIDE_PLAYER, true);
        b.detection_refresh_power(SIDE_PLAYER);
        assert!(b.radar_enabled(SIDE_PLAYER));
        b.detection_set_power(SIDE_PLAYER, false);
        b.detection_refresh_power(SIDE_PLAYER);
        assert!(!b.radar_enabled(SIDE_PLAYER));
        assert!(b.set_free_radar(SIDE_PLAYER, true));
        assert!(b.radar_enabled(SIDE_PLAYER));
    }

    #[test]
    fn gap_covers_reports_powered_radius() {
        let mut b = Battle::new(
            20,
            4,
            vec![u(1, SIDE_ENEMY, KIND_BASE, 5, 1)],
            open(20, 4),
        );
        assert!(b.configure_gap(1, 4, false));
        b.detection_set_power(SIDE_ENEMY, true);
        assert!(b.gap_covers_hostile(SIDE_ENEMY, 7, 1).is_some());
        assert!(b.gap_covers_hostile(SIDE_ENEMY, 12, 1).is_none());
        b.detection_set_power(SIDE_ENEMY, false);
        assert!(b.gap_covers_hostile(SIDE_ENEMY, 7, 1).is_none());
    }

    #[test]
    fn psychic_scan_uses_aim_radius_not_gunner() {
        // Detector (0,0) r=5. Aim-in / gun-out must light; gun-in / aim-out must not.
        let mut b = Battle::new(
            24,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 10, 0), // gun outside
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0), // aim inside
                u(4, SIDE_ENEMY, KIND_INFANTRY, 2, 0),  // gun inside
                u(5, SIDE_PLAYER, KIND_INFANTRY, 10, 0), // aim outside
            ],
            open(24, 4),
        );
        b.set_campaign(true);
        assert!(b.configure_psychic(1, 5));
        b.detection_set_power(SIDE_PLAYER, true);
        b.script_attack(SIDE_ENEMY, &[2], 3);
        b.script_attack(SIDE_ENEMY, &[4], 5);
        assert!(
            matches!(b.agents[b.index_of(2).unwrap()].order, Order::Attack { target: 3 })
        );
        assert!(
            matches!(b.agents[b.index_of(4).unwrap()].order, Order::Attack { target: 5 })
        );
        // Fresh bind waits a full PSYCHIC_SCAN_TICKS period before the first scan.
        for _ in 0..(PSYCHIC_SCAN_TICKS - 1) {
            b.tick_detection();
            assert!(
                b.psychic_lines().is_empty(),
                "no lines before the first scan period elapses"
            );
        }
        b.tick_detection();
        let lines = b.psychic_lines();
        assert!(
            lines.iter().any(|l| l.detector == 1 && l.target == 2 && l.x == 2 && l.y == 0),
            "aim inside radius must reveal the hostile attacker"
        );
        assert!(
            !lines.iter().any(|l| l.target == 4),
            "gunner inside with aim outside must stay hidden"
        );

        // Path-node branch: hostile Move destination inside radius counts.
        b.script_stop(SIDE_ENEMY, &[2, 4]);
        b.script_move(SIDE_ENEMY, &[2], 3, 0);
        for _ in 0..PSYCHIC_SCAN_TICKS {
            b.tick_detection();
        }
        assert!(
            b.psychic_lines()
                .iter()
                .any(|l| l.detector == 1 && l.target == 2 && l.x == 3 && l.y == 0),
            "move path destination inside radius must light"
        );
        b.script_move(SIDE_ENEMY, &[2], 12, 0);
        for _ in 0..PSYCHIC_SCAN_TICKS {
            b.tick_detection();
        }
        assert!(
            !b.psychic_lines().iter().any(|l| l.target == 2),
            "move path destination outside radius must stay dark"
        );
    }

    #[test]
    fn psychic_scan_power_gate_and_refresh_period() {
        let mut b = Battle::new(
            20,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 8, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            ],
            open(20, 4),
        );
        b.set_campaign(true);
        assert!(b.configure_psychic(1, 5));
        b.detection_set_power(SIDE_PLAYER, true);
        b.script_attack(SIDE_ENEMY, &[2], 3);
        for _ in 0..PSYCHIC_SCAN_TICKS {
            b.tick_detection();
        }
        assert!(
            b.psychic_lines()
                .iter()
                .any(|l| l.detector == 1 && l.target == 2),
            "first period must emit the aim-in line"
        );
        // Low power disables immediately (baseline disable → nextScan = 0).
        b.detection_set_power(SIDE_PLAYER, false);
        b.tick_detection();
        assert!(
            b.psychic_lines().iter().all(|l| l.detector != 1),
            "unpowered detector must clear its lines"
        );
        // Power restore with next_scan == 0 rescans on the next tick.
        b.detection_set_power(SIDE_PLAYER, true);
        b.tick_detection();
        assert!(
            b.psychic_lines()
                .iter()
                .any(|l| l.detector == 1 && l.target == 2),
            "restore from disable must rescan immediately"
        );
        // Independent period: lines hold until the next full interval.
        let after = b.psychic_lines().to_vec();
        for _ in 0..(PSYCHIC_SCAN_TICKS - 1) {
            b.tick_detection();
            assert_eq!(
                b.psychic_lines(),
                after.as_slice(),
                "lines must stay until the detector's own period fires"
            );
        }
    }

    #[test]
    fn sensor_cell_counts_stamp_and_power_gate() {
        let mut b = Battle::new(
            12,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 2, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            ],
            open(12, 4),
        );
        b.abilities.ensure_len(b.units().len());
        assert!(b.configure_sensors(1, true, 3, false, 0, true, 1, 1));
        b.detection_set_power(SIDE_PLAYER, true);
        b.tick_detection();
        assert!(b.sensor_count_at(SIDE_PLAYER, 4, 1) > 0);
        assert!(b.sensor_cell_covers(SIDE_PLAYER, 4, 1));
        b.detection_set_power(SIDE_PLAYER, false);
        b.detection_refresh_power(SIDE_PLAYER);
        assert_eq!(b.sensor_count_at(SIDE_PLAYER, 4, 1), 0);
    }

    #[test]
    fn gap_pulse_emits_on_refresh_and_list_disks() {
        let mut b = Battle::new(
            16,
            4,
            vec![u(1, SIDE_ENEMY, KIND_BASE, 5, 1)],
            open(16, 4),
        );
        assert!(b.configure_gap(1, 3, true));
        b.detection_set_power(SIDE_ENEMY, true);
        let disks = b.list_gap_disks(SIDE_ENEMY);
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].3, 3);
        assert!(disks[0].4);
        // Force refresh fire on next tick.
        b.tick_detection();
        let pulses = b.drain_gap_pulses();
        assert!(
            pulses
                .iter()
                .any(|&(_, id, _, _, radius, powered, _)| id == 1 && powered && radius == 3),
            "first refresh must emit gap pulse"
        );
    }

    fn storm_battle() -> Battle {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 0),
            ],
            open(8, 2),
        );
        b.set_campaign(true);
        b
    }

    #[test]
    fn storm_snapshots_allies_and_covers_late_radar() {
        let mut b = storm_battle();
        assert!(b.set_free_radar(SIDE_ENEMY, true));
        b.begin_storm_outage(SIDE_ENEMY, 2);
        assert!(b.radar_enabled(SIDE_ENEMY));
        b.tick();
        assert!(b.configure_radar(1, true, false));
        assert!(b.set_campaign_alliance(SIDE_ENEMY, SIDE_PLAYER, true));
        b.detection_refresh_diplomacy();
        assert!(b.radar_jammed(SIDE_PLAYER));
        b.begin_storm_outage(SIDE_ENEMY, 6);
        b.tick();
        assert!(b.radar_enabled(SIDE_PLAYER));
        assert!(b.set_campaign_alliance(SIDE_ENEMY, SIDE_PLAYER, false));
        b.detection_refresh_diplomacy();
        assert!(b.radar_enabled(SIDE_PLAYER));
    }

    #[test]
    fn storm_exempts_teammates_observers_and_defeated_seats() {
        let mut b = Battle::new(8, 2, vec![], open(8, 2));
        let seats = [(SIDE_PLAYER, 1), (SIDE_ENEMY, 2), (4, 1), (5, 2), (6, 2)];
        assert!(b.set_skirmish_teams(&seats));
        assert!(b.set_detection_observer(5, true));
        b.mark_skirmish_eliminated(6);
        for (side, _) in seats {
            assert!(b.set_free_radar(side, true));
        }
        b.begin_storm_outage(SIDE_PLAYER, 5);
        for (side, _) in seats {
            assert_eq!(b.radar_enabled(side), side != SIDE_ENEMY);
        }
    }

    #[test]
    fn storm_restarts_one_outage_without_spurious_radar_edges() {
        let mut b = storm_battle();
        assert!(b.configure_radar(1, true, false));
        b.drain_radar_pulses();
        assert!(b.blackout_radar(SIDE_PLAYER, 10));
        b.tick();
        b.begin_storm_outage(SIDE_ENEMY, 2);
        b.tick();
        assert!(b.radar_jammed(SIDE_PLAYER));
        b.tick();
        assert!(b.radar_enabled(SIDE_PLAYER));
        let edges = b.drain_radar_pulses();
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].kind, RadarEventKind::RadarOff);
        assert_eq!(edges[1].kind, RadarEventKind::RadarOn);
    }

    #[test]
    fn outage_expiry_respects_low_grid_power() {
        let mut b = storm_battle();
        assert!(b.configure_radar(1, true, false));
        b.begin_storm_outage(SIDE_ENEMY, 1);
        b.detection_set_power(SIDE_PLAYER, false);
        b.detection_refresh_power(SIDE_PLAYER);
        b.drain_radar_pulses();
        b.tick();
        assert!(b.radar_jammed(SIDE_PLAYER));
        assert!(b.drain_radar_pulses().is_empty());
        b.detection_set_power(SIDE_PLAYER, true);
        b.detection_refresh_power(SIDE_PLAYER);
        assert!(b.radar_enabled(SIDE_PLAYER));
        let edges = b.drain_radar_pulses();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].kind, RadarEventKind::RadarOn);
    }

    #[test]
    fn sensor_uncloaks_every_sub_cell_infantry_on_tile() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open(12, 2),
        );
        b.abilities.ensure_len(b.units().len());
        // Stack both hostiles on the sensor cell with distinct sub-cells.
        b.units[1].x = 2;
        b.units[1].y = 0;
        b.units[2].x = 2;
        b.units[2].y = 0;
        b.reseed_infantry_subs();
        assert!(b.configure_abilities(2, cloak_bind()));
        assert!(b.configure_abilities(3, cloak_bind()));
        b.tick_abilities();
        assert!(b.is_cloaked(2));
        assert!(b.is_cloaked(3));
        assert!(b.configure_sensors(1, true, 5, false, 0, true, 1, 1));
        b.detection_set_power(SIDE_PLAYER, true);
        b.tick_detection();
        assert!(!b.is_cloaked(2), "first sub-cell infantry must uncloak");
        assert!(!b.is_cloaked(3), "second sub-cell infantry must uncloak");
    }
}
