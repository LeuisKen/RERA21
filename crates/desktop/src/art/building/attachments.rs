//! Clocks of the animations attached to finished structures.
//!
//! Each layer holds a cel for a whole number of simulation ticks. Its clock
//! starts when the structure is completed and survives a change of artwork.
//! A layer fed by the power supply keeps its cel while the supply is cut.
//! The clocks read the match and never write to it, so neither the display
//! rate nor the camera can move them.

mod superweapon;

use rera21_match::battle::{BattleResponse, BattleSession, FacilityPose, PrismHead};
use serde::{Deserialize, Serialize};

use super::{
    Art, BuildingPlan, KIND_BUILDING, Library, Outage, OverlayLayer, is_damaged_at,
    overlay_draw_variant,
};
use superweapon::{Housing, Readiness, Setting};

/// Idle and the four Active layers. Other keys belong to one-shot sequences.
const SLOTS: [&str; 5] = [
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

/// Position of every attached layer. A layer that is removed has none.
#[derive(Clone, Copy)]
pub(super) struct Steps {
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

/// One row per finished structure in ascending id order.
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
        let yellow = super::condition_yellow(&self.rules);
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
            let damaged = is_damaged_at(yellow, unit.hp, unit.max_hp.unwrap_or(unit.hp));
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
                None if session.buildup(unit.id).is_some() => continue,
                None => {
                    let plan = self.building_plan(lib, type_id);
                    let supply = plan.as_deref().map_or(Supply::Constant, |plan| plan.supply);
                    let online = online(session, unit.id, supply).unwrap_or(true);
                    let since = session
                        .structure_completed_at(unit.id)
                        .unwrap_or(FIRST_STEP)
                        .min(now);
                    let look = look(plan.as_deref().is_some_and(garrison_art));
                    let mut row = Row::attach(unit.id, since, online, look, plan.as_deref(), speed);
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
mod tests {
    use super::super::tests::{BibFixtureRoot, bib_fixture_lib, raw_shp, test_art_with_palette};
    use super::*;
    use rera21_assets::ini::Ini;

    const SPEED: u32 = 3;
    const FIRST: usize = 1;
    const SECOND: usize = 2;

    /// A crane that needs power, a cloth that does not, and a light.
    fn yard() -> (BibFixtureRoot, Library, Art) {
        let px = [1u8; 16];
        let (root, lib) = bib_fixture_lib(&[
            ("body.shp", &raw_shp(4, 4, &[&px])),
            ("lamp.shp", &raw_shp(4, 4, &[&px])),
            ("both.shp", &raw_shp(4, 4, &[&px])),
            ("plant.shp", &raw_shp(4, 4, &[&px])),
            ("crane.shp", &raw_shp(4, 4, &[px.as_slice(); 16])),
            ("grey.shp", &raw_shp(4, 4, &[px.as_slice(); 2])),
            ("cloth.shp", &raw_shp(4, 4, &[px.as_slice(); 15])),
        ]);
        let art = Ini::parse(
            b"[BODY]\nShadow=no\nActiveAnim=CRANE\nActiveAnimDamaged=CRANED\n\
              ActiveAnimTwo=CLOTH\nActiveAnimTwoPowered=no\n\
              [LAMP]\nShadow=no\nActiveAnim=CRANE\nActiveAnimPowered=no\nActiveAnimPoweredLight=yes\n\
              [BOTH]\nShadow=no\nActiveAnim=CRANE\nActiveAnimPoweredLight=yes\nActiveAnimTwo=CLOTH\n\
              ActiveAnimTwoPowered=no\nActiveAnimTwoPoweredEffect=yes\n\
              [PLANT]\nShadow=no\nActiveAnim=CRANE\nActiveAnimDamaged=CRANED\nActiveAnimPowered=no\n\
              ActiveAnimPoweredSpecial=yes\nActiveAnimTwo=CLOTH\nLowPower=GREY\nLowPowerDamaged=GREYD\nLowPowerPowered=no\n\
              [GREY]\nLoopEnd=1\nLoopCount=-1\nRate=400\n\
              [GREYD]\nImage=GREY\nStart=1\nLoopStart=1\nLoopEnd=2\nLoopCount=-1\nRate=400\n\
              [CRANE]\nLoopEnd=8\nLoopCount=-1\nRate=220\n\
              [CRANED]\nImage=CRANE\nStart=8\nLoopStart=8\nLoopEnd=16\nLoopCount=-1\nRate=220\n\
              [CLOTH]\nLoopEnd=15\nLoopCount=-1\nRate=250\n",
        ).unwrap();
        let rules = Ini::parse(
            b"[POLE]\nImage=BODY\n[WELL]\nImage=BODY\nNeedsEngineer=yes\n\
              [DISH]\nImage=BODY\nPowered=yes\nPower=-50\n[MILL]\nImage=BODY\nPower=-50\n\
              [COIL]\nImage=LAMP\nPowered=yes\nPower=-75\n\
              [TWIN]\nImage=BOTH\nPowered=yes\nPower=-75\n\
              [REACTOR]\nImage=PLANT\nPoweredSpecial=yes\nPower=200\n",
        )
        .unwrap();
        (root, lib, test_art_with_palette(rules, art))
    }

    fn report(now: u32, row: &Row) -> Report {
        Report {
            now,
            online: row.online,
            look: row.look,
            blackout: false,
            weapon: None,
            replaced: None,
        }
    }

    fn cels(row: &Row, plan: &BuildingPlan, now: u32) -> Vec<Option<usize>> {
        slots(plan)
            .map(|(slot, layer)| Some(variant(layer, row.look).cel(row.clocks[slot].step(now)?)))
            .collect()
    }

    #[test]
    fn supply_follows_the_type_and_never_its_owner() {
        let (_root, lib, mut art) = yard();
        for (id, supply) in [
            ("POLE", Supply::Constant),
            ("WELL", Supply::Commissioned),
            ("DISH", Supply::Grid),
            ("MILL", Supply::Switched),
        ] {
            assert_eq!(art.building_plan(&lib, id).unwrap().supply, supply, "{id}");
        }
    }

    #[test]
    fn an_outage_keeps_the_cel_and_its_timer() {
        let (_root, lib, mut art) = yard();
        let plan = art.building_plan(&lib, "DISH").unwrap();
        let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
        assert_eq!(cels(&row, &plan, 12), [Some(2), Some(3)]);
        // The crane is due on tick 13, but the supply is checked first.
        row.switch(&plan, false, 13, SPEED);
        assert_eq!(cels(&row, &plan, 13), [Some(2), Some(4)]);
        assert_eq!(cels(&row, &plan, 90), [Some(2), Some(14)]);
        // The timer expired meanwhile. The next cel follows at once.
        row.switch(&plan, true, 91, SPEED);
        assert_eq!(cels(&row, &plan, 91)[0], Some(3));
        assert_eq!(cels(&row, &plan, 94)[0], Some(3));
        assert_eq!(cels(&row, &plan, 95)[0], Some(4));
        // A short outage does not restart an unfinished cel.
        row.switch(&plan, false, 96, SPEED);
        row.switch(&plan, true, 97, SPEED);
        assert_eq!(cels(&row, &plan, 98)[0], Some(4));
        assert_eq!(cels(&row, &plan, 99)[0], Some(5));
    }

    #[test]
    fn lights_leave_with_the_grid_and_return_from_their_first_cel() {
        let (_root, lib, mut art) = yard();
        let plan = art.building_plan(&lib, "COIL").unwrap();
        let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
        assert_eq!(cels(&row, &plan, 9), [Some(2)]);
        row.switch(&plan, false, 10, SPEED);
        assert_eq!(cels(&row, &plan, 10), [None]);
        // Damage does not attach a layer that is not there.
        row.refit(&plan, Look::Damaged, 11, SPEED);
        assert_eq!(cels(&row, &plan, 11), [None]);
        row.switch(&plan, true, 20, SPEED);
        assert_eq!(cels(&row, &plan, 20), [Some(0)]);
        assert_eq!(cels(&row, &plan, 24), [Some(1)]);
        assert_eq!(
            cels(
                &Row::attach(7, 1, false, Look::Normal, Some(&plan), SPEED),
                &plan,
                9
            ),
            [None]
        );
    }

    #[test]
    fn the_first_flag_decides_and_a_held_layer_waits_on_its_first_cel() {
        let (_root, lib, mut art) = yard();
        let plan = art.building_plan(&lib, "TWIN").unwrap();
        // The crane is both `Powered` and `PoweredLight`, the cloth has a `PoweredEffect`.
        let mut row = Row::attach(7, 1, false, Look::Normal, Some(&plan), SPEED);
        assert_eq!(cels(&row, &plan, 40), [Some(0), None]);
        row.switch(&plan, true, 41, SPEED);
        assert_eq!(cels(&row, &plan, 41), [Some(1), Some(0)]);
        assert_eq!(cels(&row, &plan, 45), [Some(2), Some(1)]);
        row.switch(&plan, false, 46, SPEED);
        assert_eq!(cels(&row, &plan, 90), [Some(2), None]);
    }

    #[test]
    fn a_blackout_swaps_the_marked_layers_for_one_picture() {
        let (_root, lib, mut art) = yard();
        let plan = art.building_plan(&lib, "REACTOR").unwrap();
        let look = |row: &Row, now| {
            let dark = plan
                .overlays
                .iter()
                .find(|layer| layer.key == "LowPower")
                .unwrap();
            let step = row.standby[BLACKOUT].step(now);
            (
                cels(row, &plan, now),
                step.map(|step| variant(dark, row.look).cel(step)),
            )
        };
        let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
        row.update(&plan, report(9, &row), SPEED);
        assert_eq!(look(&row, 9), (vec![Some(2), Some(2)], None));
        let dark = Report {
            blackout: true,
            ..report(10, &row)
        };
        assert!(!row.settled(dark));
        row.update(&plan, dark, SPEED);
        assert!(row.settled(dark));
        assert_eq!(look(&row, 10), (vec![None, Some(3)], Some(0)));
        // Damage selects the other picture, and later the other sequence.
        row.update(
            &plan,
            Report {
                look: Look::Damaged,
                blackout: true,
                ..report(20, &row)
            },
            SPEED,
        );
        assert_eq!(look(&row, 20), (vec![None, Some(6)], Some(1)));
        row.update(&plan, report(1010, &row), SPEED);
        assert_eq!(look(&row, 1010).1, None);
        assert_eq!(cels(&row, &plan, 1010)[0], Some(8));
        assert_eq!(cels(&row, &plan, 1014)[0], Some(9));

        // Completed in the dark: nothing to remove, but it starts over with the rest.
        let mut late = Row::attach(8, 50, true, Look::Normal, Some(&plan), SPEED);
        late.blackout = true;
        assert!(late.settled(Report {
            blackout: true,
            ..report(58, &late)
        }));
        assert_eq!(look(&late, 58), (vec![Some(2), Some(2)], None));
        late.update(&plan, report(60, &late), SPEED);
        assert_eq!(cels(&late, &plan, 60)[0], Some(0));
    }

    #[test]
    fn new_artwork_continues_the_position_with_a_fresh_timer() {
        let (_root, lib, mut art) = yard();
        let plan = art.building_plan(&lib, "POLE").unwrap();
        let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
        // Eleven crane steps leave three after the completed repetition.
        assert_eq!(cels(&row, &plan, 47), [Some(3), Some(0)]);
        row.refit(&plan, Look::Damaged, 47, SPEED);
        assert_eq!(cels(&row, &plan, 47), [Some(11), Some(0)]);
        assert_eq!(cels(&row, &plan, 49), [Some(11), Some(0)]);
        assert_eq!(cels(&row, &plan, 50), [Some(11), Some(1)]);
        assert_eq!(cels(&row, &plan, 51), [Some(12), Some(1)]);
    }

    #[test]
    fn an_uncaptured_site_waits_until_it_is_captured_or_damaged() {
        let (_root, lib, mut art) = yard();
        let plan = art.building_plan(&lib, "WELL").unwrap();
        let idle = Row::attach(7, 1, false, Look::Normal, Some(&plan), SPEED);
        assert_eq!(cels(&idle, &plan, 100), [Some(0), Some(3)]);
        let mut captured = idle;
        captured.switch(&plan, true, 100, SPEED);
        assert_eq!(cels(&captured, &plan, 100)[0], Some(1));
        let mut damaged = idle;
        damaged.refit(&plan, Look::Damaged, 100, SPEED);
        assert_eq!(cels(&damaged, &plan, 103)[0], Some(8));
        assert_eq!(cels(&damaged, &plan, 104)[0], Some(9));
        // The grid does hold a damaged layer.
        let plan = art.building_plan(&lib, "DISH").unwrap();
        let mut offline = Row::attach(7, 1, false, Look::Normal, Some(&plan), SPEED);
        offline.refit(&plan, Look::Damaged, 100, SPEED);
        assert_eq!(cels(&offline, &plan, 200)[0], Some(8));
    }

    #[test]
    fn a_replaced_head_restarts_both_active_layers_but_not_the_idle_one() {
        let (_root, lib, mut art) = yard();
        let plan = art.building_plan(&lib, "POLE").unwrap();
        let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
        row.clocks[0] = row.clocks[FIRST];
        let idle = row.clocks[0];
        row.restart(&plan, 30, SPEED);
        assert_eq!(row.clocks[FIRST].step(33), Some(0));
        assert_eq!(row.clocks[FIRST].step(34), Some(1));
        assert_eq!(row.clocks[SECOND].since, 30);
        assert_eq!(row.clocks[0], idle);
    }

    #[test]
    fn match_steps_drive_every_owner_and_saved_clocks_resume() {
        let (_root, lib, mut art) = yard();
        let mut session = BattleSession::new();
        let mut send =
            |value: serde_json::Value| session.handle(&serde_json::to_vec(&value).unwrap());
        let mut state = send(serde_json::json!({
            "op": "start", "profileId": "ra2", "width": 16, "height": 16, "blocked": [],
            "rules": {
                "BuildingTypes": [["0", "POLE"], ["1", "WELL"], ["2", "DISH"], ["3", "MILL"]],
                "POLE": [["Strength", "20"], ["Insignificant", "yes"]],
                "WELL": [["Strength", "1000"], ["NeedsEngineer", "yes"], ["Capturable", "yes"]],
                "DISH": [["Strength", "1000"], ["Powered", "yes"], ["Power", "-50"]],
                "MILL": [["Strength", "1000"], ["Power", "-50"]],
            },
            "types": {"1": "POLE", "2": "WELL", "3": "DISH", "4": "MILL"},
            "units": [
                {"id": 1, "side": 3, "kind": 2, "x": 1, "y": 1, "hp": 20},
                {"id": 2, "side": 3, "kind": 2, "x": 4, "y": 1, "hp": 1000},
                {"id": 3, "side": 1, "kind": 2, "x": 7, "y": 1, "hp": 1000},
                {"id": 4, "side": 1, "kind": 2, "x": 10, "y": 1, "hp": 1000},
                {"id": 5, "side": 0, "kind": 1, "x": 1, "y": 12, "hp": 240},
            ],
        }));
        assert!(
            matches!(state, BattleResponse::State { tick: 0, .. }),
            "{state:?}"
        );
        for _ in 0..13 {
            state = session.handle(br#"{"op":"step","ticks":1}"#);
            art.sync_attachments(&lib, &state, &session);
        }
        let steps = |art: &Art, id| {
            let steps = art.attachments.steps(Playback::of(13, id)).unwrap().looping;
            (steps[FIRST], steps[SECOND])
        };
        // Twelve ticks after the first step: four-tick crane, three-tick cloth.
        assert_eq!(steps(&art, 1), (Some(3), Some(4)), "neutral pole");
        assert_eq!(
            steps(&art, 2),
            (Some(0), Some(4)),
            "waiting for its first capture"
        );
        assert_eq!(
            steps(&art, 3),
            (Some(0), Some(4)),
            "grid without a generator"
        );
        assert_eq!(
            steps(&art, 4),
            (Some(3), Some(4)),
            "draws power without needing it"
        );
        assert!(
            art.attachments.steps(Playback::of(13, 5)).is_none(),
            "not a structure"
        );

        let saved = serde_json::to_vec(&art.attachments.saved()).unwrap();
        let mut loaded = Attachments::default();
        loaded.restore(serde_json::from_slice(&saved).unwrap());
        assert_eq!(loaded.rows, art.attachments.rows);
    }
}
