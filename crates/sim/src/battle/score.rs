//! Events captured at the point of destruction, before the victim's unit,
//! rank and ownership records can be removed or reused.
use super::{Battle, CampaignEvent, KIND_BASE, SIDE_PLAYER, abilities::kill_xp};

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

    /// Everything the player destroyed in a mission. Whose it was does not
    /// matter, only that its type is scored and is not mere scenery.
    pub fn mission_kills(&self) -> u32 {
        self.mission_kills
    }

    pub(super) fn count_mission_kill(&mut self, id: u32, killer: Option<u8>) {
        if killer != Some(SIDE_PLAYER) {
            return;
        }
        let scored = self
            .index_of(id)
            .and_then(|index| Some((self.units[index].kind, self.abilities.rows.get(index)?)))
            .is_some_and(|(kind, row)| {
                !row.dont_score && !(kind == KIND_BASE && row.insignificant)
            });
        self.mission_kills = self.mission_kills.saturating_add(u32::from(scored));
    }

    // A shot in flight may outlive its shooter. Do not substitute the player's
    // seat for an unrelated environmental loss with no source.
    pub(super) fn record_combat_loss(&mut self, id: u32, attacker: u32, origin: Option<u8>) {
        self.note_depot_loss(id, attacker);
        if self.campaign {
            self.count_mission_kill(id, origin);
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

#[cfg(test)]
mod tests {
    use super::super::{
        KIND_INFANTRY, KIND_TANK, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, Unit, UnitAbilityBind,
    };
    use super::*;
    use alloc::vec;

    #[test]
    fn mission_kills_count_scored_objects_the_player_destroyed_whoever_owned_them() {
        let unit = |id, side, kind| Unit {
            id,
            side,
            x: id as i32,
            y: 1,
            kind,
            hp: 100,
        };
        let mut b = Battle::new(
            12,
            4,
            vec![
                unit(1, SIDE_PLAYER, KIND_TANK),
                unit(2, SIDE_ENEMY, KIND_TANK),
                unit(3, SIDE_ALLY, KIND_INFANTRY),
                unit(4, SIDE_NEUTRAL, KIND_BASE),
                unit(5, SIDE_NEUTRAL, KIND_BASE),
                unit(6, SIDE_NEUTRAL, KIND_TANK),
                unit(7, SIDE_ENEMY, KIND_INFANTRY),
                unit(8, SIDE_ENEMY, KIND_TANK),
                unit(9, SIDE_PLAYER, KIND_TANK),
            ],
            vec![false; 48],
        );
        b.set_campaign(true);
        let scenery = UnitAbilityBind {
            insignificant: true,
            ..Default::default()
        };
        assert!(b.configure_abilities(5, scenery));
        assert!(b.configure_abilities(6, scenery));
        assert!(b.configure_abilities(
            7,
            UnitAbilityBind {
                dont_score: true,
                ..Default::default()
            }
        ));
        for (victim, killer) in [(2, 1), (3, 1), (4, 1), (5, 1), (6, 1), (7, 1)] {
            assert!(b.power_destroy(victim, killer));
        }
        // Scenery counts unless it is a building, and unscored types never do.
        assert_eq!(b.mission_kills(), 4);
        // Losses to others and to nobody are not the player's.
        assert!(b.power_destroy(9, 8));
        assert!(b.power_destroy(8, 0));
        assert_eq!(b.mission_kills(), 4);
    }
}
