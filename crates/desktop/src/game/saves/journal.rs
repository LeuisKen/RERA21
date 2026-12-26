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
}

impl Decision {
    fn coordinates_valid(&self) -> bool {
        use super::MAX_MAP_AXIS;
        match self {
            Self::Move { x, y, .. }
            | Self::Gather { x, y, .. }
            | Self::AttackGround { x, y, .. }
            | Self::AttackTerrain { x, y, .. }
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
mod tests {
    use super::*;

    fn setup() -> BattleSession {
        let mut s = BattleSession::new();
        let start = serde_json::json!({
            "op":"start","profileId":"ra2","width":32,"height":32,"blocked":[],
            "shroud":true,"simulationSeed":44,
            "units":[
                {"id":1,"side":0,"kind":1,"x":3,"y":3,"hp":240},
                {"id":2,"side":0,"kind":1,"x":4,"y":3,"hp":240},
                {"id":3,"side":1,"kind":1,"x":26,"y":27,"hp":240},
                {"id":4,"side":0,"kind":2,"x":1,"y":1,"hp":800}
            ]
        });
        assert!(matches!(
            s.handle(&serde_json::to_vec(&start).unwrap()),
            BattleResponse::State { .. }
        ));
        s
    }

    #[test]
    fn local_force_clicks_same_step_order_and_route_survive_resave() {
        let mut original = setup();
        let mut record = Journal::default();
        for command in [
            Request::Move {
                ids: vec![2, 1],
                x: 10,
                y: 10,
            },
            Request::AttackGround {
                ids: vec![2, 1],
                x: 7,
                y: 5,
            },
            Request::ForceAttack {
                ids: vec![2],
                target: 1,
            },
            Request::GroupTarget {
                ids: vec![2, 1],
                target: 3,
            },
            Request::Stop { ids: vec![1, 2] },
        ] {
            record.record(0, &command, false, &original);
            original.dispatch(command);
        }
        let plan: Vec<_> = [(7, 7), (14, 12), (10, 15)]
            .into_iter()
            .map(|(x, y)| {
                PlannedOrder::from_request(Request::Move {
                    ids: vec![2, 1],
                    x,
                    y,
                })
                .unwrap()
            })
            .collect();
        record.plan(0, &plan);
        assert!(original.commit_plan(plan.into_iter()));
        for count in [6, 1, 3] {
            original.dispatch(Request::Step {
                ticks: count,
                selected: vec![],
            });
        }
        let mut restored = setup();
        let mut record: Journal =
            serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
        record.play(10, &mut restored, |_| {}, |_| Ok(())).unwrap();
        assert_eq!(original.save_stamp(), restored.save_stamp());
        assert_eq!(original.saved_state(), restored.saved_state());
        let command = Request::Move {
            ids: vec![1],
            x: 5,
            y: 10,
        };
        record.record(10, &command, false, &restored);
        restored.dispatch(command);
        restored.dispatch(Request::Step {
            ticks: 6,
            selected: vec![],
        });
        let mut again = setup();
        record.play(16, &mut again, |_| {}, |_| Ok(())).unwrap();
        assert_eq!(restored.save_stamp(), again.save_stamp());
        assert_eq!(restored.saved_state(), again.saved_state());
        for _ in 0..6 {
            let advance = || Request::Step {
                ticks: 1,
                selected: vec![],
            };
            assert_eq!(restored.dispatch(advance()), again.dispatch(advance()));
        }
    }

    #[test]
    fn primary_and_pending_yard_destination_survive_a_save_boundary() {
        let start = serde_json::json!({
            "op":"start", "profileId":"ra2", "width":32, "height":32, "blocked":[],
            "simulationSeed":13, "mcvRedeploys":true,
            "rules":{
                "General":[["BuildupTime","0.02"]],
                "VehicleTypes":[["0","AMCV"]],
                "BuildingTypes":[["0","GACNST"]],
                "GACNST":[["Strength","1000"],["ConstructionYard","yes"],
                    ["Factory","BuildingType"],["UndeploysInto","AMCV"]],
                "AMCV":[["Strength","1000"],["Speed","4"],["DeploysInto","GACNST"]]
            },
            "types":{"1":"GACNST","2":"GACNST","3":"AMCV"},
            "units":[
                {"id":1,"side":0,"kind":2,"x":3,"y":3,"hp":800},
                {"id":2,"side":0,"kind":2,"x":12,"y":3,"hp":800},
                {"id":3,"side":1,"kind":1,"x":26,"y":27,"hp":240}
            ]
        });
        let new_session = || {
            let mut session = BattleSession::new();
            let response = session.handle(&serde_json::to_vec(&start).unwrap());
            assert!(matches!(response, BattleResponse::State { .. }));
            session
        };
        let mut live = new_session();
        let mut journal = Journal::default();
        for cmd in [
            Request::SetPrimary { id: 2 },
            Request::Move {
                ids: vec![1],
                x: 8,
                y: 8,
            },
        ] {
            journal.record(0, &cmd, false, &live);
            assert!(matches!(live.dispatch(cmd), BattleResponse::State { .. }));
        }
        live.dispatch(Request::Step {
            ticks: 6,
            selected: vec![],
        });
        assert!(live.buildup_animation(1).is_some());
        let encoded = serde_json::to_vec(&journal).unwrap();
        let mut decoded: Journal = serde_json::from_slice(&encoded).unwrap();
        let mut loaded = new_session();
        decoded.play(6, &mut loaded, |_| {}, |_| Ok(())).unwrap();
        assert_eq!(loaded.primary_action(2), Some(false));
        assert_eq!(live.buildup_animation(1), loaded.buildup_animation(1));
        for _ in 0..40 {
            for session in [&mut live, &mut loaded] {
                session.dispatch(Request::Step {
                    ticks: 6,
                    selected: vec![],
                });
            }
            assert_eq!(live.saved_state(), loaded.saved_state());
            assert_eq!(live.save_stamp(), loaded.save_stamp());
        }
        let BattleResponse::State { units, .. } = loaded.saved_state() else {
            panic!()
        };
        assert_eq!((units[0].x, units[0].y), (8, 8));
    }

    #[test]
    fn campaign_selection_changes_are_not_lost_or_recorded_every_step() {
        let mut s = setup();
        let mut journal = Journal::default();
        for selected in [vec![2, 1], vec![2, 1], vec![1], vec![], vec![]] {
            let request = Request::Step { ticks: 1, selected };
            journal.record(0, &request, true, &s);
        }
        assert_eq!(journal.entries.len(), 3);
        assert!(journal.selection().is_empty());
        journal.play(1, &mut s, |_| {}, |_| Ok(())).unwrap();
        assert!(journal.selection().is_empty());
    }

    #[test]
    fn invalid_gaps_out_of_order_boundaries_and_cancel_are_rejected() {
        let mut s = setup();
        let mut journal = Journal::default();
        assert!(journal.validate(u32::MAX).is_err());
        journal.entries.push((
            0,
            Event::Input(Decision::Move {
                ids: vec![1, 2],
                x: i32::MIN,
                y: 4,
            }),
        ));
        assert!(journal.validate(1).is_err());
        journal.entries.clear();
        journal.cheer(2);
        journal.cheer(1);
        assert!(journal.validate(3).is_err());
        let mut empty = Journal::default();
        let result = empty.play(40, &mut s, |_| {}, |_| Err(String::from("cancel")));
        assert_eq!(result.as_ref().err().map(String::as_str), Some("cancel"));
        assert!(matches!(
            s.saved_state(),
            BattleResponse::State { tick: 0, .. }
        ));
    }
}
