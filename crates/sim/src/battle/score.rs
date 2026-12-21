//! Events captured at the point of destruction, before the victim's unit,
//! rank and ownership records can be removed or reused.
use super::{Battle, CampaignEvent, abilities::kill_xp};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScoreEvent {
    Destroyed {
        owner: u8,
        kind: u8,
        killer: Option<u8>,
        value: u32,
    },
    Built {
        side: u8,
        kind: u8,
    },
    Harvested {
        side: u8,
        loads: u32,
    },
}

impl Battle {
    pub fn drain_score_events(&mut self) -> impl Iterator<Item = ScoreEvent> + '_ {
        self.score_events.drain(..)
    }

    /// Only a committed factory exit or placement counts. Starting forces,
    /// gifts, transforms and unsuccessful attempts never call this.
    pub fn score_production(&mut self, side: u8, kind: u8) {
        if self.skirmish_end_managed && !self.campaign && self.winner.is_none() {
            self.score_events.push(ScoreEvent::Built { side, kind });
        }
    }

    /// The refinery receives physical loads independently of their cash value.
    pub fn score_harvest(&mut self, side: u8, loads: u32) {
        if loads != 0 && self.skirmish_end_managed && !self.campaign && self.winner.is_none() {
            self.score_events
                .push(ScoreEvent::Harvested { side, loads });
        }
    }

    pub(super) fn score_loss(&mut self, id: u32, killer: Option<u8>) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let victim = self.units[index];
        let Some(row) = self.abilities.rows.get(index) else {
            return;
        };
        if row.dont_score || victim.hp > 0 {
            return;
        }
        let owner = victim.side;
        let value = kill_xp(row.veteran.cost, row.veteran.level);
        let killer = killer.filter(|&side| self.is_combatant(side) && !self.allied(side, owner));
        self.score_events.push(ScoreEvent::Destroyed {
            owner,
            kind: victim.kind,
            killer,
            value,
        });
    }

    // A shot in flight may outlive its shooter. Do not substitute the player's
    // seat for an unrelated environmental loss with no source.
    pub(super) fn record_combat_loss(&mut self, id: u32, attacker: u32, origin: Option<u8>) {
        if self.campaign {
            self.campaign_events
                .push(CampaignEvent::Destroyed { id, attacker });
        } else if self.skirmish_end_managed {
            self.score_loss(id, origin);
        }
    }

    /// Draw only during settlement, once per winning house in seat order.
    pub fn victory_bonus(&mut self, points: u32) -> u32 {
        let half = points / 2;
        half.saturating_add(self.scenario_rng.range(half..=points))
    }
}
