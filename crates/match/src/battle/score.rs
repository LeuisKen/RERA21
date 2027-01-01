//! The diplomacy view and the final standings share the same seat ledger.
//! Visibility, team and colour do not affect attribution.
use super::{BattleSession, settlement::Settlement};
use rera21_sim::battle::{Battle, ScoreEvent};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct SkirmishResult {
    pub side: u8,
    pub won: bool,
    pub killed: u32,
    pub lost: u32,
    pub built: u32,
    pub score: u32,
}

impl Settlement {
    pub(super) fn collect_scores(&mut self, battle: &mut Battle) {
        let players = self.players_mut();
        for event in battle.drain_score_events() {
            match event {
                ScoreEvent::Destroyed {
                    owner,
                    kind,
                    killer,
                    value,
                } => {
                    let bucket = usize::from(kind);
                    players.note_lost(owner, bucket, 1);
                    if let Some(side) = killer {
                        players.note_killed(side, bucket, 1);
                        players.add_score(side, value);
                    }
                }
                ScoreEvent::Built { side, kind } => players.note_built(side, usize::from(kind), 1),
                ScoreEvent::Harvested { side, loads } => {
                    players.add_score(side, loads.saturating_mul(5))
                }
            }
        }
    }

    fn standings(&self) -> Vec<SkirmishResult> {
        let players = self.players();
        let mut rows: Vec<_> = players
            .order()
            .iter()
            .map(|&side| {
                let seat = players.seat(side);
                SkirmishResult {
                    side,
                    won: !self.defeated(side),
                    killed: seat.units_killed(),
                    lost: seat.units_lost(),
                    built: seat.units_built(),
                    score: seat.score,
                }
            })
            .collect();
        rows.sort_by_key(|entry| core::cmp::Reverse(entry.score));
        rows
    }
}

impl BattleSession {
    /// A decided skirmish still runs its final animation turns before scoring.
    pub fn skirmish_announcement(&self) -> Option<u8> {
        self.settlement
            .announcement()
            .map(|result| self.local_result(result))
    }

    /// A mission's declared result, `0` for the player. The battle itself has
    /// a winner only after the same delay. A later loss can replace a win.
    pub fn mission_announcement(&self) -> Option<u8> {
        self.mission
            .as_ref()?
            .ending()
            .map(crate::mission::Ending::winner)
    }

    /// Objects the player destroyed in this mission.
    pub fn mission_kills(&self) -> u32 {
        self.battle.as_ref().map_or(0, Battle::mission_kills)
    }

    /// Global variables to hand to the next mission, one bit each.
    pub fn mission_globals(&self) -> u64 {
        self.mission
            .as_ref()
            .map_or(0, crate::mission::Mission::globals)
    }

    /// Seats eliminated on the deciding turn only, in notification order.
    pub fn skirmish_announced_defeats(&self) -> &[u8] {
        self.settlement.announced_defeats()
    }

    pub fn skirmish_kills(&self, side: u8) -> u32 {
        self.settlement
            .players()
            .seat(self.view_side(side))
            .units_killed()
    }

    /// No campaign or provisional scores. Repeated reads do not draw bonuses.
    pub fn skirmish_results(&self) -> Option<Vec<SkirmishResult>> {
        self.battle.as_ref()?.winner()?;
        (!self.settlement.players().order().is_empty()).then(|| {
            let mut rows = self.settlement.standings();
            for row in &mut rows {
                row.side = self.view_side(row.side);
            }
            rows
        })
    }
}

/// Test-only census of all seats, including those outside local sight.
/// Live counts include survivors from the opening; production counts use
/// the same completed transactions as the final scoreboard.
#[cfg(feature = "skirmish-probe")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeatCensus {
    pub side: u8,
    pub structures: u32,
    pub mobiles: u32,
    pub placed: u32,
    pub trained: u32,
    pub killed: u32,
    pub lost: u32,
    pub score: u32,
    pub defeated: bool,
    pub first_check: Option<u32>,
    pub first_order: Option<u32>,
}

#[cfg(feature = "skirmish-probe")]
impl BattleSession {
    pub fn skirmish_census(&self) -> Vec<SeatCensus> {
        use rera21_profiles::seats::SIDE_SLOTS;
        use rera21_sim::battle::KIND_BASE;

        let Some(battle) = self.battle.as_ref() else {
            return Vec::new();
        };
        let players = self.settlement.players();
        let mut timing = [(None, None); SIDE_SLOTS];
        for ai in &self.opponents {
            timing[usize::from(ai.side())] = ai.opening_team_times();
        }
        let mut live = [(0, 0); SIDE_SLOTS];
        for unit in battle.units().iter().filter(|u| u.hp > 0) {
            if let Some((structures, mobiles)) = live.get_mut(usize::from(unit.side)) {
                if unit.kind == KIND_BASE {
                    *structures += 1;
                } else {
                    *mobiles += 1;
                }
            }
        }
        players
            .order()
            .iter()
            .map(|&side| {
                let seat = players.seat(side);
                let (structures, mobiles) = live[usize::from(side)];
                let placed = seat.built[usize::from(KIND_BASE)];
                SeatCensus {
                    side,
                    structures,
                    mobiles,
                    placed,
                    trained: seat.units_built().saturating_sub(placed),
                    killed: seat.units_killed(),
                    lost: seat.units_lost(),
                    score: seat.score,
                    defeated: self.settlement.defeated(side),
                    first_check: timing[usize::from(side)].0,
                    first_order: timing[usize::from(side)].1,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::SkirmishSeat;
    use rera21_sim::battle::{KIND_TANK, Unit, UnitAbilityBind, VeteranLevel};
    use std::collections::HashMap;

    #[test]
    fn a_wipe_preserves_causal_kills_and_credits_production_only_once() {
        let mut battle = Battle::new(
            12,
            4,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 1,
                    y: 1,
                    kind: KIND_TANK,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side: 4,
                    x: 8,
                    y: 1,
                    kind: KIND_TANK,
                    hp: 100,
                },
            ],
            vec![false; 48],
        );
        let mut settlement = Settlement::new(
            &[
                SkirmishSeat {
                    side: 0,
                    team: 0,
                    cpu: 0,
                },
                SkirmishSeat {
                    side: 4,
                    team: 0,
                    cpu: 2,
                },
            ],
            false,
        );
        assert!(battle.set_skirmish_teams(&[(0, 0), (4, 0)]));
        battle.manage_skirmish_end();
        assert!(battle.configure_abilities(
            2,
            UnitAbilityBind {
                cost: 200,
                initial_level: VeteranLevel::Veteran,
                ..Default::default()
            }
        ));
        assert!(settlement.standings().iter().all(|r| r.built == 0));
        battle.score_production(4, KIND_TANK);
        battle.score_harvest(4, 2);
        assert_eq!(battle.power_damage(2, 100, 1, 0, true), 100);
        assert_eq!(battle.power_damage(2, 100, 1, 0, true), 0);
        settlement.collect_scores(&mut battle);
        assert_eq!(settlement.players().seat(0).score, 400);
        settlement.check(&mut battle, None, &HashMap::new());
        assert_eq!(battle.winner(), Some(0));
        let once = settlement.standings();
        assert_eq!((once[0].side, once[0].killed, once[0].lost), (0, 1, 0));
        assert!((800..=1000).contains(&once[0].score));
        assert_eq!(
            (once[1].side, once[1].lost, once[1].built, once[1].score),
            (4, 1, 1, 10)
        );
        settlement.check(&mut battle, None, &HashMap::new());
        assert_eq!(settlement.standings(), once);
        assert!(battle.campaign_events().is_empty());
    }
}
