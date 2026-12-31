//! Clocks of the animations attached to structures.
//!
//! Each layer holds a cel for a whole number of simulation ticks. Its clock
//! starts at attachment and survives a change of artwork.
//! A layer fed by the power supply keeps its cel while the supply is cut.
//! The clocks read the match and never write to it, so neither the display
//! rate nor the camera can move them.

mod superweapon;

use rera21_match::battle::{BattleResponse, BattleSession, FacilityPose, PrismHead};
use serde::{Deserialize, Serialize};

use super::{
    Art, BuildingPlan, KIND_BUILDING, Library, Outage, OverlayLayer, overlay_draw_variant,
};
use superweapon::{Housing, Readiness, Setting};

/// Idle and the four Active layers. Other keys belong to one-shot sequences.
pub(in crate::art) const SLOTS: [&str; 5] = [
    "IdleAnim",
    "ActiveAnim",
    "ActiveAnimTwo",
    "ActiveAnimThree",
    "ActiveAnimFour",
];
/// Still pictures that take the place of other layers: during a blackout of
/// the house, and on an open superweapon housing without power.
const STANDBY: [&str; 2] = ["LowPower", "SuperLowPower"];
const BLACKOUT: usize = 0;
const DARK_HOUSING: usize = 1;
/// Layers replaced as a whole when a tower fires or a reactor is loaded.
const RESTARTED: core::ops::RangeInclusive<usize> = 1..=2;
/// Scenario structures are complete before the first step.
const FIRST_STEP: u32 = 1;

/// Built refineries attach a single storage level. Map placement can also
/// leave the original active stack behind the refreshed storage layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum TrayLayout {
    #[default]
    Current,
    Authored,
    Refreshed,
}

/// Position of every attached layer. A layer that is removed has none.
#[derive(Clone, Copy)]
pub(super) struct Steps {
    pub(super) tray: TrayLayout,
    looping: [Option<u32>; SLOTS.len()],
    standby: [Option<u32>; STANDBY.len()],
    housing: Option<(&'static str, u32)>,
}

impl Steps {
    /// `None` for a layer that has no clock here.
    pub(super) fn of(&self, layer: &OverlayLayer) -> Option<Option<u32>> {
        if let Some(slot) = slot_of(layer) {
            Some(self.looping[slot])
        } else if let Some(slot) = standby_of(layer) {
            Some(self.standby[slot])
        } else if layer.key.starts_with("SuperAnim") {
            Some(
                self.housing
                    .filter(|(key, _)| *key == layer.key)
                    .map(|(_, step)| step),
            )
        } else {
            None
        }
    }
}

fn slot_of(layer: &OverlayLayer) -> Option<usize> {
    SLOTS.iter().position(|key| *key == layer.key)
}

pub(super) fn standby_of(layer: &OverlayLayer) -> Option<usize> {
    STANDBY.iter().position(|key| *key == layer.key)
}

/// Battle time of one structure or unit. Previews have no clock of their own.
#[derive(Clone, Copy)]
pub(crate) struct Playback {
    pub(in crate::art) tick: u32,
    pub(in crate::art) id: Option<u32>,
}

impl Playback {
    pub(crate) fn of(tick: u32, id: u32) -> Self {
        Self { tick, id: Some(id) }
    }
}

impl From<u32> for Playback {
    fn from(tick: u32) -> Self {
        Self { tick, id: None }
    }
}

/// What can stop the powered layers of a type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Supply {
    #[default]
    Constant,
    /// Draws power without depending on it. Only a scenario switch stops it.
    Switched,
    /// Waits for its first capture.
    Commissioned,
    Grid,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Look {
    #[default]
    Normal,
    Damaged,
    Garrisoned,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    #[default]
    Absent,
    Playing,
    Held,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Clock {
    phase: Phase,
    /// Position in the sequence when the current cel began.
    step: u32,
    since: u32,
    /// Fixed when the layer is attached. Zero keeps the first cel.
    interval: u32,
}

impl Clock {
    fn start(since: u32, interval: u32, running: bool) -> Self {
        Self {
            phase: if running { Phase::Playing } else { Phase::Held },
            step: 0,
            since,
            interval,
        }
    }

    fn step(&self, now: u32) -> Option<u32> {
        match self.phase {
            Phase::Absent => None,
            Phase::Held => Some(self.step),
            Phase::Playing => Some(
                self.step
                    + now
                        .saturating_sub(self.since)
                        .checked_div(self.interval)
                        .unwrap_or(0),
            ),
        }
    }

    /// The supply is checked before the layers advance. A cel due on the
    /// same tick is not shown until the supply returns.
    fn hold(&mut self, now: u32) {
        if self.phase != Phase::Playing {
            return;
        }
        let steps = now
            .saturating_sub(1)
            .saturating_sub(self.since)
            .checked_div(self.interval)
            .unwrap_or(0);
        self.step += steps;
        self.since += steps * self.interval;
        self.phase = Phase::Held;
    }

    /// The cel's own timer runs through the outage, so an expired one
    /// advances on the tick that restores the supply.
    fn resume(&mut self, now: u32) {
        if self.phase == Phase::Held {
            self.phase = Phase::Playing;
            self.since = self.since.max(now.saturating_sub(self.interval));
        }
    }

    /// Tick on which a sequence of `length` cels is over. A layer that is
    /// held or never advances has no end.
    fn end(&self, length: u32) -> Option<u32> {
        let left = length.saturating_sub(self.step);
        (self.phase == Phase::Playing && (left == 0 || self.interval > 0))
            .then(|| self.since + left * self.interval)
    }

    /// New artwork continues from the same position with a fresh timer. Only
    /// the grid can keep it still: a structure waiting for its first capture
    /// starts moving once it is damaged.
    fn refit(&mut self, layer: &OverlayLayer, old: Look, now: u32, setting: Setting) {
        if let Some(step) = self.step(now) {
            *self = Self {
                step: variant(layer, old).settle(step),
                ..Self::start(now, setting.interval(layer), setting.runs(layer))
            };
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Traits {
    /// Initial attachment order belongs to the building, not the viewer.
    #[serde(default)]
    tray: TrayLayout,
    supply: Supply,
    garrison: bool,
    restarts: bool,
    /// A generator that shows a blackout of its house.
    blackout: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Row {
    id: u32,
    traits: Traits,
    look: Look,
    online: bool,
    restart: u32,
    clocks: [Clock; SLOTS.len()],
    standby: [Clock; STANDBY.len()],
    blackout: bool,
    housing: Option<Housing>,
}

/// What the match reports about a structure after the latest step.
#[derive(Clone, Copy)]
struct Report {
    now: u32,
    online: bool,
    look: Look,
    blackout: bool,
    weapon: Option<Readiness>,
    replaced: Option<u32>,
}

/// One row per attached structure in ascending id order.
#[derive(Default)]
pub(crate) struct Attachments {
    rows: Vec<Row>,
    next: Vec<Row>,
    /// Tick of the latest visit.
    visited: u32,
}

/// Saved positions. They cannot be derived again from the final match state.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct SavedAttachments(Vec<Row>);

impl Attachments {
    pub(super) fn steps(&self, at: Playback) -> Option<Steps> {
        let row = self.row(at.id?)?;
        let step = |clock: Clock| clock.step(at.tick);
        Some(Steps {
            tray: row.traits.tray,
            looping: row.clocks.map(step),
            standby: row.standby.map(step),
            housing: row
                .housing
                .and_then(|housing| Some((housing.stage.key(), step(housing.clock)?))),
        })
    }

    /// The layer shown by the superweapon housing of a structure.
    pub(super) fn housing_layer(&self, id: u32) -> Option<&'static str> {
        let housing = self.row(id)?.housing?;
        (housing.clock.phase != Phase::Absent).then(|| housing.stage.key())
    }

    fn row(&self, id: u32) -> Option<&Row> {
        let row = self.rows.binary_search_by_key(&id, |row| row.id).ok()?;
        Some(&self.rows[row])
    }

    pub(crate) fn saved(&self) -> SavedAttachments {
        SavedAttachments(self.rows.clone())
    }

    pub(crate) fn restore(&mut self, saved: SavedAttachments) {
        self.rows = saved.0;
        self.rows.sort_unstable_by_key(|row| row.id);
    }
}

impl Row {
    fn attach(
        id: u32,
        since: u32,
        online: bool,
        look: Look,
        plan: Option<&BuildingPlan>,
        speed: u32,
    ) -> Self {
        let mut row = Self {
            id,
            look,
            online,
            restart: since,
            ..Self::default()
        };
        let Some(plan) = plan else { return row };
        row.traits = Traits {
            tray: TrayLayout::Current,
            supply: plan.supply,
            garrison: garrison_art(plan),
            restarts: plan.special.is_some() || plan.absorbs,
            blackout: plan.blackout,
        };
        for (slot, layer) in slots(plan) {
            if online || !row.leaves(layer) {
                row.clocks[slot] = Clock::start(
                    since,
                    variant(layer, look).interval(speed),
                    online || layer.outage != Outage::Hold,
                );
            }
        }
        row
    }

    fn setting(&self, speed: u32) -> Setting {
        Setting {
            online: self.online,
            grid: self.traits.supply == Supply::Grid,
            look: self.look,
            speed,
        }
    }

    fn leaves(&self, layer: &OverlayLayer) -> bool {
        matches!(layer.outage, Outage::Remove | Outage::Replace)
            && self.traits.supply == Supply::Grid
    }

    /// The weapon of a new structure may already have opened its housing.
    fn house(&mut self, plan: &BuildingPlan, weapon: Readiness, since: u32, now: u32, speed: u32) {
        self.housing = Some(Housing::attach(
            plan,
            weapon,
            since,
            now,
            self.setting(speed),
        ));
        self.darken_housing(plan, now, speed);
    }

    /// Whether nothing but the clocks moves, so that no artwork is needed.
    fn settled(&self, report: Report) -> bool {
        self.online == report.online
            && self.look == report.look
            && self.blackout == report.blackout
            && report.replaced.is_none()
            && self
                .housing
                .zip(report.weapon)
                .is_none_or(|(housing, weapon)| housing.rests(weapon))
    }

    fn update(&mut self, plan: &BuildingPlan, report: Report, speed: u32) {
        let now = report.now;
        // Stages that ended before a change of supply have to be complete.
        if self.online != report.online {
            self.advance(plan, report.weapon, now.saturating_sub(1), speed);
            self.switch(plan, report.online, now, speed);
        }
        if self.look != report.look {
            self.refit(plan, report.look, now, speed);
        }
        if let Some(since) = report.replaced {
            self.restart(plan, since, speed);
        }
        if self.blackout != report.blackout {
            self.black_out(plan, report.blackout, now, speed);
        }
        self.advance(plan, report.weapon, now, speed);
    }

    fn advance(&mut self, plan: &BuildingPlan, weapon: Option<Readiness>, limit: u32, speed: u32) {
        let setting = self.setting(speed);
        if let (Some(housing), Some(weapon)) = (&mut self.housing, weapon) {
            housing.advance(plan, weapon, limit, setting);
        }
    }

    fn switch(&mut self, plan: &BuildingPlan, online: bool, now: u32, speed: u32) {
        self.online = online;
        for (slot, layer) in slots(plan) {
            let clock = &mut self.clocks[slot];
            if layer.outage == Outage::Hold {
                if online {
                    clock.resume(now)
                } else {
                    clock.hold(now)
                }
            } else if self.leaves(layer) {
                self.clocks[slot] = if online {
                    Clock::start(now, variant(layer, self.look).interval(speed), true)
                } else {
                    Clock::default()
                };
            }
        }
        let setting = self.setting(speed);
        if let Some(housing) = &mut self.housing {
            housing.switch(plan, now, setting);
        }
        self.darken_housing(plan, now, speed);
    }

    /// The still picture of an open housing is there only without power.
    fn darken_housing(&mut self, plan: &BuildingPlan, now: u32, speed: u32) {
        let dark = !self.online
            && self
                .housing
                .is_some_and(|housing| housing.shows_standby(plan));
        self.standby[DARK_HOUSING] = still(plan, DARK_HOUSING, dark, now, self.setting(speed));
    }

    /// A blackout removes the marked layers of a generator in favour of one
    /// picture. They start over when the power returns.
    fn black_out(&mut self, plan: &BuildingPlan, on: bool, now: u32, speed: u32) {
        let setting = self.setting(speed);
        self.blackout = on;
        self.standby[BLACKOUT] = still(plan, BLACKOUT, on, now, setting);
        for (slot, layer) in slots(plan).filter(|(_, layer)| layer.blackout) {
            self.clocks[slot] = if on {
                Clock::default()
            } else {
                Clock::start(now, setting.interval(layer), setting.runs(layer))
            };
        }
    }

    fn refit(&mut self, plan: &BuildingPlan, look: Look, now: u32, speed: u32) {
        let old = core::mem::replace(&mut self.look, look);
        let setting = self.setting(speed);
        for (slot, layer) in slots(plan) {
            self.clocks[slot].refit(layer, old, now, setting);
        }
        for layer in &plan.overlays {
            if let Some(slot) = standby_of(layer) {
                self.standby[slot].refit(layer, old, now, setting);
            }
        }
        if let Some(housing) = &mut self.housing {
            housing.refit(plan, old, now, setting);
        }
    }

    fn restart(&mut self, plan: &BuildingPlan, since: u32, speed: u32) {
        self.restart = since;
        for (slot, layer) in slots(plan).filter(|(slot, _)| RESTARTED.contains(slot)) {
            if self.clocks[slot].phase != Phase::Absent {
                self.clocks[slot] = Clock::start(
                    since,
                    variant(layer, self.look).interval(speed),
                    self.online || layer.outage != Outage::Hold,
                );
            }
        }
    }
}

/// Clock of a picture that is either attached or absent.
fn still(plan: &BuildingPlan, slot: usize, on: bool, now: u32, setting: Setting) -> Clock {
    plan.overlays
        .iter()
        .find(|layer| on && standby_of(layer) == Some(slot))
        .map_or(Clock::default(), |layer| {
            Clock::start(now, setting.interval(layer), setting.runs(layer))
        })
}

fn slots(plan: &BuildingPlan) -> impl Iterator<Item = (usize, &OverlayLayer)> {
    plan.overlays
        .iter()
        .filter_map(|layer| Some((slot_of(layer)?, layer)))
}

fn garrison_art(plan: &BuildingPlan) -> bool {
    plan.overlays.iter().any(|layer| layer.garrisoned.is_some())
}

fn variant(layer: &OverlayLayer, look: Look) -> &super::AnimVariant {
    overlay_draw_variant(layer, look == Look::Damaged, look == Look::Garrisoned)
}

fn online(session: &BattleSession, id: u32, supply: Supply) -> Option<bool> {
    match supply {
        Supply::Constant => Some(true),
        Supply::Switched => session.structure_switched_on(id),
        Supply::Commissioned | Supply::Grid => {
            session.structure_supplied(id, supply == Supply::Commissioned)
        }
    }
}

/// `None` for a building without a superweapon of its house.
fn readiness(session: &BattleSession, id: u32, now: u32) -> Option<Readiness> {
    match session.facility_pose(id)? {
        FacilityPose::SuperWeapon { open, elapsed } => Some(Readiness {
            open,
            changed: elapsed.map(|age| now.saturating_sub(age)),
        }),
        _ => None,
    }
}

/// Tick of the latest replacement of the tower head or the reactor fluid.
fn replaced_at(session: &BattleSession, id: u32, now: u32) -> Option<u32> {
    let age = match (session.prism_head(id), session.facility_pose(id)) {
        (Some(PrismHead::Rotating(age)), _) => age,
        (
            _,
            Some(FacilityPose::Absorber {
                elapsed: Some(age), ..
            }),
        ) => age,
        _ => return None,
    };
    now.checked_sub(age)
}

impl Art {
    /// Bring every clock up to the state produced by the latest step.
    /// Both lists are ordered by id, so one pass pairs them without lookups.
    pub(crate) fn sync_attachments(
        &mut self,
        lib: &Library,
        state: &BattleResponse,
        session: &BattleSession,
    ) {
        let BattleResponse::State {
            tick, units, cargo, ..
        } = state
        else {
            return;
        };
        let (now, speed) = (*tick, self.animation_speed);
        let cargo = cargo.as_deref().unwrap_or_default();
        let visited = self.attachments.visited;
        let rows = core::mem::take(&mut self.attachments.rows);
        let mut next = core::mem::take(&mut self.attachments.next);
        next.clear();
        let mut known = rows.iter().peekable();
        for unit in units
            .iter()
            .filter(|unit| unit.kind == KIND_BUILDING && unit.hp > 0)
        {
            while known.next_if(|row| row.id < unit.id).is_some() {}
            let previous = known.next_if(|row| row.id == unit.id).copied();
            let type_id = unit.type_id.as_deref().unwrap_or("");
            let damaged = self
                .building_damage(
                    Some(session),
                    type_id,
                    unit.hp,
                    unit.max_hp.unwrap_or(unit.hp),
                )
                .layers;
            let look = |garrison: bool| match damaged {
                true => Look::Damaged,
                false
                    if garrison
                        && cargo
                            .binary_search_by_key(&unit.id, |row| row.carrier)
                            .is_ok() =>
                {
                    Look::Garrisoned
                }
                false => Look::Normal,
            };
            let blackout = || session.structure_blacked_out(unit.id).unwrap_or(false);
            let mut row = match previous {
                Some(row) => row,
                None => {
                    let placed = session.initial_layers_at(unit.id);
                    if placed.is_none() && session.buildup(unit.id).is_some() {
                        continue;
                    }
                    let plan = self.building_plan(lib, type_id);
                    let supply = plan.as_deref().map_or(Supply::Constant, |plan| plan.supply);
                    let online = online(session, unit.id, supply).unwrap_or(true);
                    let completed = session.structure_completed_at(unit.id);
                    let since = placed.or(completed).unwrap_or(FIRST_STEP).min(now);
                    let look = look(plan.as_deref().is_some_and(garrison_art));
                    let mut row = Row::attach(unit.id, since, online, look, plan.as_deref(), speed);
                    if completed.is_none()
                        && plan.as_ref().is_some_and(|p| p.refinery.is_some())
                        && session.campaign_unit_house(unit.id).is_some()
                    {
                        row.traits.tray = if unit.side == 0 {
                            TrayLayout::Authored
                        } else {
                            TrayLayout::Refreshed
                        };
                    }
                    // One completed in the dark keeps its ordinary layers. One
                    // that only comes into view already shows the blackout.
                    row.blackout = row.traits.blackout && since > visited && blackout();
                    if let Some(plan) = plan.as_deref()
                        && let Some(weapon) = readiness(session, unit.id, now)
                    {
                        row.house(plan, weapon, since, now, speed);
                    }
                    row
                }
            };
            let weapon = readiness(session, unit.id, now);
            // A neutral building has no weapon until a house takes it over.
            if row.housing.is_none()
                && let Some(weapon) = weapon
                && let Some(plan) = self.building_plan(lib, type_id)
            {
                row.house(&plan, weapon, now, now, speed);
            }
            let report = Report {
                now,
                online: online(session, unit.id, row.traits.supply).unwrap_or(row.online),
                look: look(row.traits.garrison),
                blackout: row.traits.blackout && blackout(),
                weapon,
                replaced: row
                    .traits
                    .restarts
                    .then(|| replaced_at(session, unit.id, now))
                    .flatten()
                    .filter(|&since| since > row.restart),
            };
            if !row.settled(report)
                && let Some(plan) = self.building_plan(lib, type_id)
            {
                row.update(&plan, report, speed);
            }
            next.push(row);
        }
        self.attachments = Attachments {
            rows: next,
            next: rows,
            visited: now,
        };
    }
}

#[cfg(test)]
mod tests;
