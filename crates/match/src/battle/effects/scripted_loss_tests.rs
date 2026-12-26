use super::super::{BattleResponse, BattleSession};
use rera21_sim::battle::{CampaignEvent, CombatVisualKind};
use rera21_sim::combat::debris::Profile;
use serde_json::json;

#[test]
fn trigger_losses_reach_the_battle_and_the_presentation_batch() {
    for action in [32, 42, 63, 119, 121] {
        let request = json!({
            "op": "start", "profileId": "ra2", "campaign": true,
            "width": 16, "height": 8, "blocked": [],
            "units": [
                {"id": 1, "side": 1, "kind": 1, "hp": 240, "x": 3, "y": 3},
                {"id": 2, "side": 0, "kind": 1, "hp": 240, "x": 5, "y": 3},
                {"id": 3, "side": 0, "kind": 1, "hp": 240, "x": 13, "y": 3}
            ],
            "types": {"1": "Truck", "2": "Heavy", "3": "Heavy"},
            "owners": {"1": "Soviets", "2": "Greece", "3": "Greece"},
            "objectTags": {"1": "marked"},
            "rules": {
                "VehicleTypes": [["0", "Truck"], ["1", "Heavy"]],
                "Truck": [["Strength", "75"], ["Explodes", "yes"], ["DeathWeapon", "Burst"]],
                "Heavy": [["Strength", "1000"], ["Armor", "heavy"]],
                "Burst": [["Damage", "300"], ["Warhead", "Heat"], ["RadLevel", "100"],
                          ["Projectile", "Hidden"]],
                "Hidden": [["Inviso", "yes"]],
                "Heat": [["CellSpread", "8"], ["PercentAtMax", ".1"], ["AnimList", "FLASH"],
                         ["Verses", "100%,100%,100%,100%,50%,50%,100%,100%,100%,100%,100%"]],
                "General": [["DropPodWeapon", "Strike"]],
                "Strike": [["Damage", "100"], ["Warhead", "Direct"]],
                "CombatDamage": [["C4Warhead", "Direct"]],
                "Direct": [["Verses", "100%"]]
            },
            "scenario": {
                "Basic": [["Player", "Greece"]],
                "Houses": [["0", "Greece"], ["1", "Soviets"]],
                "Greece": [["Country", "Greeks"]], "Soviets": [["Country", "Russians"]],
                "Tags": [["marked", "0,Marked,trigger"]],
                "Triggers": [["trigger", "Soviets,<none>,Trigger,0,1,1,1,0"]],
                "Events": [["trigger", "1,13,0,1"]],
                "Actions": [["trigger", format!("1,{action},0,{},0,0,0,0,A", u8::from(action >= 119))]],
                "Waypoints": [["0", "3003"]]
            }
        });
        let mut session = BattleSession::new();
        let start = session.handle(&serde_json::to_vec(&request).unwrap());
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        session.configure_impact_timing(|_| 12);
        session.configure_vehicle_losses(|_, _| Profile {
            explosions: 1,
            explosions_ticks: vec![12],
            ..Default::default()
        });
        assert!(matches!(
            session.step(8, &[]),
            BattleResponse::State { tick: 8, .. }
        ));
        let BattleResponse::State {
            units,
            impacts,
            shots,
            ..
        } = session.step(7, &[])
        else {
            panic!("missing state for action {action}");
        };
        let hp: Vec<_> = units.iter().map(|u| (u.id, u.hp)).collect();
        assert_eq!(hp, [(2, 884), (3, 1000)], "action {action}");
        assert!(shots.is_empty());
        let impacts = impacts.unwrap();
        assert_eq!(impacts.len(), 1);
        assert_eq!((impacts[0].from, impacts[0].tx, impacts[0].ty), (1, 3, 3));
        let [x, y, _] = impacts[0].projectile_position.unwrap();
        let distance = (x - 3 * 256).pow(2) + (y - 3 * 256).pow(2);
        assert!((30 * 30..=34 * 34).contains(&distance));
        let battle = session.battle.as_ref().unwrap();
        assert_eq!(battle.rad_site_level_at(3, 3), 100);
        assert_eq!(
            battle.campaign_events(),
            &[CampaignEvent::Destroyed { id: 1, attacker: 0 }]
        );
        let wrecks: Vec<_> = session
            .drain_combat_effects()
            .filter(|(event, _, _)| event.kind == CombatVisualKind::VehicleDeath)
            .collect();
        assert_eq!(wrecks.len(), 1);
        assert_eq!(wrecks[0].0.target, 1);
        let wreck = wrecks[0].2.as_ref().unwrap();
        assert_eq!(wreck.explosion, Some(0));
        assert_eq!(wreck.origin[..2], [3 * 256, 3 * 256]);
        assert!(impacts[0].animation_id > 0 && impacts[0].animation_id < wreck.explosion_id);
    }
}
