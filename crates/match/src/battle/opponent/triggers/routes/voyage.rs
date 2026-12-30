//! A recruited transport joins the roster last. It owns the move orders
//! during the crossing; passengers rejoin their scripted objective on land.
use super::super::landing::Passage;
use super::{Phase, Route, ScriptContext, live_unit};
use rera21_sim::battle::{SyncStamp, TeamDestination};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Approach,
    Embark,
    Transit,
    Disembark,
    Recall,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Voyage {
    passage: Passage,
    carrier: u32,
    stage: Stage,
    since: u32,
    started: bool,
}

impl Voyage {
    pub(super) fn begin_crossing(passage: Passage, carrier: u32, tick: u32) -> Self {
        Self {
            passage,
            carrier,
            stage: Stage::Approach,
            since: tick,
            started: false,
        }
    }
    fn advance_crossing(&mut self, stage: Stage, tick: u32) {
        self.stage = stage;
        self.since = tick;
        self.started = false;
    }
}

impl Route {
    pub(in crate::battle::opponent::triggers) fn stamp_crossing(&self, state: &mut SyncStamp) {
        if let Phase::Sail(trip) = self.phase {
            state.word(trip.carrier);
            state.word(trip.stage as u32);
            state.word(trip.since);
            state.word(u32::from(trip.started));
            trip.passage.append_route_stamp(state);
            state.word(self.detach.len() as u32);
            for &id in &self.detach {
                state.word(id);
            }
        }
    }

    pub(super) fn sail(
        &mut self,
        c: &mut ScriptContext<'_>,
        ids: &mut Vec<u32>,
        mut trip: Voyage,
    ) -> bool {
        let now = c.b.tick_count();
        let ferry = trip.carrier;
        if live_unit(c.b, ferry).is_none_or(|u| u.side != c.side) {
            return false;
        }
        if !ids.contains(&ferry) || ids.len() == 1 {
            return false;
        }
        if trip.stage == Stage::Approach && !trip.started && self.detach.is_empty() {
            // These rallies are supplied by the embarkation and landing cells.
            // Reserve home garrisons before committing the remaining force.
            let Some(script) = c.programs.actions.get(self.program) else {
                return false;
            };
            while let Some(action) = script.get(self.pc) {
                match action.kind {
                    53 | 54 => (),
                    63 => c.enter(ids, rera21_sim::battle::BuildingUse::BattleBunker),
                    _ => break,
                }
                self.pc += 1;
            }
            self.detach
                .extend(ids.iter().copied().filter(|&id| id != ferry));
            if self.detach.is_empty() {
                return false;
            }
        }
        let target = trip.passage.enemy;
        let expired = c.programs.dissolve_delay != 0
            && now.saturating_sub(trip.since) >= c.programs.dissolve_delay;
        if trip.stage != Stage::Recall
            && (expired || !c.b.hostile(c.side, target) || c.share.bases.cell(target).is_none())
        {
            if c.b.cargo_count(ferry) == 0 {
                return false;
            }
            trip.advance_crossing(Stage::Recall, now);
        }
        match trip.stage {
            Stage::Approach | Stage::Transit | Stage::Recall => {
                let landing = trip.stage == Stage::Transit;
                let (x, y) = if landing {
                    trip.passage.beach
                } else {
                    trip.passage.pickup
                };
                let busy = c.b.ai_team_coordinate(
                    c.side,
                    &[ferry],
                    TeamDestination::Gather(x, y),
                    c.programs.stray_256.min(256),
                    false,
                    !trip.started,
                );
                trip.started = true;
                if !busy {
                    if trip.stage == Stage::Recall {
                        self.phase = Phase::Sail(trip);
                        return !c.b.ai_team_cargo(c.side, &[ferry], true);
                    }
                    trip.advance_crossing(
                        if landing {
                            Stage::Disembark
                        } else {
                            Stage::Embark
                        },
                        now,
                    );
                }
            }
            Stage::Embark => {
                if c.b.ai_team_embark(c.side, &self.detach, ferry) {
                    if c.b.cargo_count(ferry) == 0 {
                        return false;
                    }
                    self.detach
                        .retain(|&id| live_unit(c.b, id).is_some_and(|u| u.side == c.side));
                    trip.advance_crossing(Stage::Transit, now);
                }
            }
            Stage::Disembark => {
                if c.b.ai_team_cargo(c.side, &[ferry], true) {
                    self.detach
                        .retain(|&id| live_unit(c.b, id).is_some_and(|u| u.side == c.side));
                    if !self.detach.is_empty() {
                        trip.advance_crossing(Stage::Approach, now);
                        self.phase = Phase::Sail(trip);
                        return true;
                    }
                    ids.retain(|&id| id != ferry);
                    let (x, y) = trip.passage.pickup;
                    c.b.ai_move_for(c.side, &[ferry], x, y);
                    self.phase = Phase::Ready;
                    return !ids.is_empty();
                }
            }
        }
        self.phase = Phase::Sail(trip);
        true
    }
}
