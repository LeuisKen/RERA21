use super::*;
use crate::battle::{BattleResponse, Request};
use serde_json::json;

fn start(rows: &[(&str, u8, u8, i32, i32)]) -> BattleSession {
    let mut req = json!({
        "op":"start", "profileId":"yuri", "width":32, "height":32, "blocked":[],
        "rules":{
            "General":[["BaseUnit","Caravan, Wagon"]],
            "BuildingTypes":[["0","YARD"],["1","AIRPORT"],["2","PLANT"]],
            "VehicleTypes":[["0","WAGON"],["1","CARAVAN"],["2","AMCV"]],
            "InfantryTypes":[["0","TECH"]],
            "YARD":[["Strength","800"],["Factory","BuildingType"],["ConstructionYard","yes"],
                    ["Foundation","3x3"],["Cost","3000"]],
            "AIRPORT":[["Strength","800"],["Foundation","1x1"],["Insignificant","yes"],
                       ["Capturable","yes"],["NeedsEngineer","yes"]],
            "PLANT":[["Strength","800"],["Foundation","1x1"],["Cost","2000"]],
            "WAGON":[["Strength","240"],["Speed","4"]],
            "CARAVAN":[["Strength","240"],["Speed","4"]],
            "AMCV":[["Strength","240"],["Speed","4"]],
            "TECH":[["Strength","100"],["Speed","4"],["Engineer","yes"]]
        },
        "types":{},
        "units":[{"id":99,"side":1,"kind":1,"x":30,"y":30,"hp":240}]
    });
    for (i, &(tid, side, kind, x, y)) in rows.iter().enumerate() {
        let id = i + 1;
        let hp = [100, 240, 800][kind as usize];
        req["types"][id.to_string()] = json!(tid);
        req["units"].as_array_mut().unwrap().push(json!({
            "id":id, "side":side, "kind":kind, "x":x, "y":y, "hp":hp
        }));
    }
    let mut session = BattleSession::new();
    let state = session.handle(&serde_json::to_vec(&req).unwrap());
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

#[test]
fn airport_capture_keeps_the_yard_in_focus() {
    let mut s = start(&[
        ("AIRPORT", 3, 2, 3, 3),
        ("TECH", 0, 0, 2, 3),
        ("YARD", 0, 2, 20, 15),
    ]);
    let home = Some([21 * 256, 16 * 256, 0]);
    assert_eq!(s.player_home_position(), home);
    let order = s.dispatch(Request::Capture { id: 2, target: 1 });
    assert!(matches!(order, BattleResponse::State { .. }), "{order:?}");
    for _ in 0..8 {
        s.dispatch(Request::Step {
            ticks: 1,
            selected: vec![],
        });
        assert_eq!(s.player_home_position(), home);
    }
    assert_eq!(
        s.battle
            .as_ref()
            .unwrap()
            .units()
            .iter()
            .find(|u| u.id == 1)
            .unwrap()
            .side,
        SIDE_PLAYER
    );
}

#[test]
fn active_yard_follows_the_primary_and_rechecks_ownership_and_destruction() {
    let mut s = start(&[
        ("YARD", 1, 2, 1, 1),
        ("YARD", 0, 2, 7, 8),
        ("YARD", 0, 2, 15, 16),
        ("WAGON", 0, 1, 26, 25),
    ]);
    let first = Some([8 * 256, 9 * 256, 0]);
    assert_eq!(s.player_home_position(), first);
    assert!(s.promote_factory(3));
    assert_eq!(s.player_home_position(), Some([16 * 256, 17 * 256, 0]));
    let b = s.battle.as_mut().unwrap();
    b.set_campaign(true);
    assert_eq!(b.scenario_transfer(&[3], 1), [3]);
    assert_eq!(s.player_home_position(), first);
    s.battle.as_mut().unwrap().scenario_destroy(&[2]);
    assert_eq!(s.player_home_position(), Some([26 * 256, 25 * 256, 0]));
}

#[test]
fn mobile_focus_uses_the_effective_list_and_reverse_vehicle_order() {
    let mut s = start(&[
        ("WAGON", 0, 1, 4, 6),
        ("CARAVAN", 0, 1, 9, 8),
        ("AMCV", 0, 1, 14, 7),
        ("WAGON", 1, 1, 19, 10),
    ]);
    let b = s.battle.as_mut().unwrap();
    b.set_campaign(true);
    b.set_base_center_cell(SIDE_PLAYER, Some((11, 13)));
    assert_eq!(s.player_home_position(), Some([9 * 256, 8 * 256, 0]));
    s.battle
        .as_mut()
        .unwrap()
        .start_object_visits(&[(2, 0), (1, 0)]);
    assert_eq!(s.player_home_position(), Some([4 * 256, 6 * 256, 0]));
    s.battle.as_mut().unwrap().scenario_destroy(&[1, 2]);
    assert_eq!(s.player_home_position(), Some([11 * 256, 13 * 256, 0]));
    s.battle
        .as_mut()
        .unwrap()
        .set_base_center_cell(SIDE_PLAYER, None);
    assert_eq!(s.player_home_position(), None);
}

#[test]
fn ordinary_buildings_use_house_centre_ahead_of_a_mobile_base() {
    let mut s = start(&[
        ("AIRPORT", 0, 2, 3, 3),
        ("PLANT", 0, 2, 15, 3),
        ("WAGON", 0, 1, 19, 19),
    ]);
    assert_eq!(s.player_home_position(), Some([2 * 256, 2 * 256, 0]));
    s.battle
        .as_mut()
        .unwrap()
        .start_object_visits(&[(2, 0), (1, 0)]);
    s.refresh_home_center(true);
    assert_eq!(s.player_home_position(), Some([14 * 256, 2 * 256, 0]));
    s.battle
        .as_mut()
        .unwrap()
        .set_base_center_cell(SIDE_PLAYER, Some((10, 11)));
    assert_eq!(s.player_home_position(), Some([10 * 256, 11 * 256, 0]));
}

#[test]
fn centre_samples_the_roster_before_arrival_and_after_a_combat_loss() {
    let mut s = start(&[
        ("AIRPORT", 1, 2, 3, 3),
        ("PLANT", 0, 2, 15, 3),
        ("AIRPORT", 1, 2, 21, 20),
    ]);
    // With no previously owned building, use the sole object's centre.
    assert_eq!(s.player_home_position(), Some([15 * 256, 3 * 256, 0]));
    let b = s.battle.as_mut().unwrap();
    b.set_campaign(true);
    assert_eq!(b.scenario_transfer(&[1], 0), [1]);
    s.refresh_home_center(false);
    assert_eq!(s.player_home_position(), Some([14 * 256, 2 * 256, 0]));
    assert_eq!(s.battle.as_mut().unwrap().scenario_transfer(&[3], 0), [3]);
    s.refresh_home_center(false);
    assert_eq!(s.player_home_position(), Some([12 * 256, 3 * 256, 0]));
    s.battle.as_mut().unwrap().scenario_destroy(&[2]);
    s.refresh_home_center(false);
    assert_eq!(s.player_home_position(), Some([12 * 256, 12 * 256, 0]));
}

#[test]
fn sale_samples_the_departing_structure_before_removing_its_footprint() {
    let mut s = start(&[
        ("AIRPORT", 0, 2, 3, 3),
        ("AIRPORT", 0, 2, 15, 3),
        ("AIRPORT", 0, 2, 21, 21),
    ]);
    assert_eq!(s.player_home_position(), Some([9 * 256, 3 * 256, 0]));
    assert!(s.battle.as_mut().unwrap().remove_structure(3));
    s.refresh_home_center(false);
    assert_eq!(s.player_home_position(), Some([13 * 256, 9 * 256, 0]));
}

#[test]
fn a_computer_house_settles_its_base_on_the_same_membership() {
    fn settle(s: &mut BattleSession) -> Option<HomeBase> {
        let battle = s.battle.as_mut().unwrap();
        let refresh = battle.take_base_refresh(1);
        let rules = s.rules.as_ref().unwrap();
        computer_base(
            battle,
            rules,
            &s.unit_meta,
            PriceBook::default(),
            1,
            refresh,
        )
    }
    let mut s = start(&[
        ("YARD", 1, 2, 3, 3),
        ("PLANT", 1, 2, 12, 3),
        ("AIRPORT", 1, 2, 3, 20),
        ("PLANT", 0, 2, 25, 25),
    ]);
    let base = |centre, radius| Some(HomeBase { centre, radius });
    // The final placement of the map file is still on its way.
    assert_eq!(settle(&mut s), base((7, 4), 0x200));
    let b = s.battle.as_mut().unwrap();
    b.set_campaign(true);
    b.scenario_destroy(&[2]);
    assert_eq!(settle(&mut s), base((4, 7), 821));
    // A captured building joins with the next change.
    assert_eq!(s.battle.as_mut().unwrap().scenario_transfer(&[4], 1), [4]);
    assert_eq!(settle(&mut s), base((4, 7), 821));
    s.battle.as_mut().unwrap().scenario_destroy(&[3]);
    assert_eq!(settle(&mut s).unwrap().centre, (13, 13));
}
