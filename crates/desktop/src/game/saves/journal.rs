//! Only external decisions enter the journal. There is no idle-step stream,
//! and the ordinary simulation owns all fog, AI, economy, queue and RNG state.
//! Restore advances directly to decision boundaries without generating frames.
use super::{BattleResponse, BattleSession, Body, Request};
use crate::decor::Decor;
use rera21_match::battle::PlannedOrder;
use serde::{Deserialize, Serialize};

const DRIFT: &str = "存档与当前模拟结果不一致，未替换当前战局。";
const CORRUPT: &str = "存档事件序列无效。";
// One consistency check per interval. This is independent of display frequency.
const INTERVAL: u32 = 4096;

// The network input protocol deliberately rejects certain local-only actions.
// This separate closed set can store those actions, but can never start a game,
// bypass command validation or deserialize arbitrary simulation state.
macro_rules! decisions {
    ($($action:ident { $($field:ident : $value:ty),* }),* $(,)?) => {
        #[derive(Serialize, Deserialize)]
        enum Decision {
            $($action { $($field: $value),* }),*
        }

        impl Decision {
            fn copy_from(request: &Request) -> Option<Self> {
                Some(match request {
                    $(Request::$action { $($field),* } => Self::$action {
                        $($field: $field.clone()),*
                    },)*
                    Request::Start(_) | Request::Step { .. } | Request::State {} => return None,
                })
            }

            fn to_request(&self) -> Request {
                match self {
                    $(Self::$action { $($field),* } => Request::$action {
                        $($field: $field.clone()),*
                    },)*
                }
            }
        }
    }
}

decisions! {
    Move { ids: Vec<u32>, x: i32, y: i32 },
    Gather { ids: Vec<u32>, x: i32, y: i32 },
    GroupTarget { ids: Vec<u32>, target: u32 },
    Dock { ids: Vec<u32>, target: u32 },
    Attack { ids: Vec<u32>, target: u32 },
    ForceAttack { ids: Vec<u32>, target: u32 },
    AttackGround { ids: Vec<u32>, x: i32, y: i32 },
    AttackTerrain { ids: Vec<u32>, x: i32, y: i32, force: bool },
    Produce { kind: u8 },
    Cancel {},
    Repair { id: u32 },
    Stop { ids: Vec<u32> },
    AttackMove { ids: Vec<u32>, x: i32, y: i32 },
    Guard { ids: Vec<u32> },
    Scatter { ids: Vec<u32> },
    Build { type_id: String },
    PauseBuild { type_id: String },
    Place { x: i32, y: i32, type_id: Option<String> },
    Sell { id: u32 },
    CancelBuild { type_id: Option<String> },
    CancelAllBuild { type_id: String },
    Deploy { id: u32 },
    SetPrimary { id: u32 },
    DeploySelected { ids: Vec<u32> },
    Board { ids: Vec<u32>, target: u32 },
    Unload { id: u32 },
    Capture { id: u32, target: u32 },
    PlantCharge { id: u32, target: u32 },
    DisarmCharge { ids: Vec<u32>, target: u32 },
    EngineerRepair { id: u32, target: u32 },
    RepairTarget { ids: Vec<u32>, target: u32 },
    Infiltrate { id: u32, target: u32 },
    EnterFacility { ids: Vec<u32>, target: u32 },
    Demolish { id: u32, target: u32 },
    Garrison { ids: Vec<u32>, target: u32 },
    Support { key: String, x: i32, y: i32 },
    ChronoShift { key: String, source: [i32; 2], target: [i32; 2] },
    SellWall { x: i32, y: i32 },
    GuardArea { ids: Vec<u32>, x: i32, y: i32 },
    Escort { ids: Vec<u32>, target: u32 },
}

impl Decision {
    fn coordinates_valid(&self) -> bool {
        use super::MAX_MAP_AXIS;
        match self {
            Self::Move { x, y, .. }
            | Self::Gather { x, y, .. }
            | Self::AttackGround { x, y, .. }
            | Self::AttackTerrain { x, y, .. }
            | Self::GuardArea { x, y, .. }
            | Self::AttackMove { x, y, .. }
            | Self::SellWall { x, y }
            | Self::Place { x, y, .. }
            | Self::Support { x, y, .. } => {
                let cells = -MAX_MAP_AXIS..=MAX_MAP_AXIS;
                cells.contains(x) && cells.contains(y)
            }
            Self::ChronoShift { source, target, .. } => {
                let cells = -MAX_MAP_AXIS..=MAX_MAP_AXIS;
                source
                    .iter()
                    .chain(target)
                    .all(|coord| cells.contains(coord))
            }
            _ => true,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum Event {
    Input(Decision),
    Selection(Vec<u32>),
    Plan(Vec<PlannedOrder>),
    Cheer,
    Check(u64),
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Journal {
    entries: Vec<(u32, Event)>,
    #[serde(skip)]
    selected: Option<usize>,
}

impl Journal {
    fn selection(&self) -> &[u32] {
        match self.selected.map(|i| &self.entries[i].1) {
            Some(Event::Selection(ids)) => ids,
            _ => &[],
        }
    }

    pub fn record(&mut self, tick: u32, input: &Request, campaign: bool, session: &BattleSession) {
        if let Request::Step { selected, .. } = input {
            if campaign {
                let ids: &[u32] = if session.saved_input_locked() {
                    &[]
                } else {
                    selected
                };
                if self.selection() != ids {
                    self.selected = Some(self.entries.len());
                    self.entries.push((tick, Event::Selection(ids.to_vec())));
                }
            }
        } else if let Some(record) = Decision::copy_from(input) {
            self.entries.push((tick, Event::Input(record)));
        }
    }

    pub fn plan(&mut self, tick: u32, steps: &[PlannedOrder]) {
        if !steps.is_empty() {
            self.entries.push((tick, Event::Plan(steps.to_vec())));
        }
    }

    pub fn cheer(&mut self, tick: u32) {
        self.entries.push((tick, Event::Cheer));
    }

    #[inline]
    pub fn checkpoint(&mut self, before: u32, after: u32, session: &BattleSession) {
        if before / INTERVAL != after / INTERVAL
            && let Some(stamp) = session.save_stamp()
        {
            self.entries.push((after, Event::Check(stamp)));
        }
    }

    fn validate(&self, end: u32) -> Result<(), String> {
        let mut previous = 0;
        let mut checks = 0;
        for (tick, event) in &self.entries {
            if *tick < previous || *tick > end {
                return Err(CORRUPT.into());
            }
            match event {
                Event::Check(_) => checks += 1,
                Event::Input(order) if !order.coordinates_valid() => return Err(CORRUPT.into()),
                _ => {}
            }
            if *tick / INTERVAL != checks {
                return Err(CORRUPT.into());
            }
            previous = *tick;
        }
        if end / INTERVAL != checks {
            return Err(CORRUPT.into());
        }
        Ok(())
    }

    pub fn play(
        &mut self,
        end: u32,
        session: &mut BattleSession,
        mut collect: impl FnMut(&mut BattleSession),
        mut progress: impl FnMut(u32) -> Result<(), String>,
    ) -> Result<(), String> {
        self.validate(end)?;
        self.selected = None;
        let mut cursor = 0;
        for i in 0..=self.entries.len() {
            let stop = self.entries.get(i).map_or(end, |(tick, _)| *tick);
            progress(cursor)?;
            while cursor < stop {
                // Bounded slices let cancellation interrupt long matches. All
                // projectiles, AI, mission and line-of-sight passes still run.
                let count = (stop - cursor).min(64);
                if !session.advance_saved(count, self.selection()) {
                    return Err(DRIFT.into());
                }
                collect(session);
                cursor += count;
                progress(cursor)?;
            }
            let Some((_, event)) = self.entries.get(i) else {
                break;
            };
            match event {
                Event::Check(stamp) => {
                    if session.save_stamp() != Some(*stamp) {
                        return Err(DRIFT.into());
                    }
                }
                Event::Input(action) => {
                    // Rejections pass through the same command path as live input.
                    let _ = session.dispatch(action.to_request());
                }
                Event::Selection(_) => self.selected = Some(i),
                Event::Plan(plan) => {
                    session.commit_plan(plan.iter().cloned());
                }
                Event::Cheer => {
                    if let BattleResponse::State { units, .. } = session.saved_state() {
                        session.cheer_player(&units);
                    }
                }
            }
            session.finish_feedback_frame();
            collect(session);
        }
        session.finish_feedback_frame();
        Ok(())
    }
}

pub(super) fn restore(
    body: &mut Body,
    end: u32,
    session: &mut BattleSession,
    decor: &mut Decor,
    progress: impl FnMut(u32) -> Result<(), String>,
) -> Result<BattleResponse, String> {
    body.journal.play(
        end,
        session,
        |session| {
            session.drain_mineral_updates(|x, y, id, d| decor.apply_mineral_update(x, y, id, d));
        },
        progress,
    )?;
    let state = session.saved_state();
    if session.save_stamp() != Some(body.stamp) || super::state_crc(&state)? != body.state_crc {
        return Err(DRIFT.into());
    }
    Ok(state)
}

#[cfg(test)]
mod tests;
