//! The order of the launch queue, return commitments and service timers
//! determines the next dispatch even when the current roster is identical.
use super::{Battle, Wings};
use rera21_sim::battle::SyncStamp;

impl Wings {
    pub(in crate::battle) fn stamp(&self, stamp: &mut SyncStamp, battle: &Battle) {
        stamp.word(self.carriers.len() as u32);
        for (&host, carrier) in &self.carriers {
            stamp.word(host);
            stamp.word(carrier.target);
            stamp.word(carrier.assigned.into());
            stamp.word(battle.wing_forced_target(host, carrier.target).into());
            stamp.word(carrier.flight_level);
            stamp.optional(carrier.next_launch);
            stamp.optional(carrier.next_reload.map(u32::from));
            stamp.word(carrier.hangar.len() as u32);
            for &ammo in &carrier.hangar {
                stamp.word(ammo.into());
            }
            stamp.word(carrier.servicing.len() as u32);
            for &deadline in &carrier.servicing {
                stamp.word(deadline);
            }
            stamp.word(carrier.regen_left.len() as u32);
            for &timer in &carrier.regen_left {
                stamp.word(timer.into());
            }
            stamp.word(carrier.air.len() as u32);
            for slot in &carrier.air {
                stamp.word(slot.craft);
                stamp.word(slot.ammo.into());
                stamp.word(slot.returning.into());
                stamp.word(slot.return_to.is_some().into());
                if let Some(p) = slot.return_to {
                    stamp.point(p);
                }
                stamp.word(slot.last_refresh);
                stamp.word(slot.staging.into());
                stamp.word(slot.on_deck.into());
                stamp.word(slot.pass_size.into());
                stamp.word(slot.pass_left.into());
            }
        }
        stamp.word(self.strikes.len() as u32);
        for (&host, strike) in &self.strikes {
            stamp.word(host);
            stamp.word(strike.target);
            stamp.point(strike.edge);
            stamp.word(strike.ready_at);
            stamp.word(strike.recharge.into());
            stamp.word(strike.planes.len() as u32);
            for plane in &strike.planes {
                stamp.word(plane.id);
                stamp.word(plane.rounds.into());
                stamp.word(plane.departing.into());
            }
        }
        stamp.word(self.crashing.len() as u32);
        for &id in &self.crashing {
            stamp.word(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Airborne, Carrier, DeckEvent, WingRules};
    use super::Battle;
    use crate::battle::BattleSession;

    #[test]
    fn wing_sync_stamp_preserves_queue_order_and_ignores_ui_drains() {
        let mut session = BattleSession::new();
        session.battle = Some(Battle::new(1, 1, vec![], vec![false]));
        let save = session.save_stamp();
        let wing = WingRules {
            aircraft: "Flight".into(),
            count: 3,
            slots: 1,
            ammo: 3,
            reload: 10,
            regen: 15,
            alternate: false,
            strike: None,
        };
        let mut carrier = Carrier::from_wing(&wing, 2).unwrap();
        carrier.hangar = [3, 1].into();
        carrier.servicing.push_back(20);
        session.wings.carriers.insert(1, carrier);
        let before = session.sync_stamp().unwrap();
        session.wings.deck.push(DeckEvent::Launch(1));
        assert_eq!(session.sync_stamp(), Some(before));
        session.wings.deck.clear();
        let c = session.wings.carriers.get_mut(&1).unwrap();
        c.hangar.swap(0, 1);
        assert_ne!(session.sync_stamp(), Some(before));
        let c = session.wings.carriers.get_mut(&1).unwrap();
        c.hangar.swap(0, 1);
        assert_eq!(session.sync_stamp(), Some(before));
        session.wings.carriers.get_mut(&1).unwrap().servicing[0] += 1;
        assert_ne!(session.sync_stamp(), Some(before));
        let c = session.wings.carriers.get_mut(&1).unwrap();
        c.servicing.clear();
        c.air.push(Airborne {
            craft: 3,
            ammo: 3,
            return_to: None,
            returning: false,
            last_refresh: 0,
            staging: false,
            on_deck: false,
            pass_left: 2,
            pass_size: 2,
        });
        let flying = session.sync_stamp().unwrap();
        session.wings.carriers.get_mut(&1).unwrap().air[0].pass_left = 1;
        assert_ne!(session.sync_stamp(), Some(flying));
        assert_eq!(session.save_stamp(), save);
    }
}
