//! Bind map-authored ruins before the first mission action.
use super::{Battle, BattleSession, Rules};

pub(super) fn bind(battle: &mut Battle, rules: &Rules, authored: &[(i32, i32, String)]) {
    let Some(slot) = rules.rubble_overlay else {
        return;
    };
    battle.field_bind_rubble(slot, &rules.rubble_types);
    for (x, y, name) in authored {
        if let Some(ty) = rules.get(name) {
            battle.field_place_rubble(ty.index, *x, *y);
        }
    }
}

impl BattleSession {
    /// The shroud covers this pass together with the underlying terrain.
    pub fn ground_rubble(
        &self,
        min: (i32, i32),
        max: (i32, i32),
    ) -> impl Iterator<Item = (i32, i32, u16, &str)> {
        self.battle
            .iter()
            .flat_map(move |battle| battle.field_rubble(min, max))
            .filter_map(|(x, y, index)| {
                Some((x, y, index, self.rules.as_ref()?.key_by_index(index)?))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scripted_replacement(profile: &str, leave_rubble: bool) -> BattleSession {
        replacement_with_grant(profile, leave_rubble, "")
    }

    fn replacement_with_grant(profile: &str, leave_rubble: bool, grant: &str) -> BattleSession {
        let request = json!({
            "op":"start", "profileId":profile, "campaign":true,
            "width":16, "height":8, "blocked":[],
            "units":[
                {"id":1,"side":1,"kind":2,"hp":800,"x":3,"y":3},
                {"id":2,"side":0,"kind":1,"hp":240,"x":12,"y":3}
            ],
            "types":{"1":"Statue","2":"Truck"},
            "owners":{"1":"Red","2":"Blue"},
            "foundations":{"1":[2,2]}, "objectTags":{"1":"marked"},
            "rules":{
                "General":[["BuildupTime","0.05"],["RepairRate",".016"],["RepairStep","8"]],
                "IQ":[["RepairSell","1"]],
                "BuildingTypes":[["0","Statue"],["1","Beacon"]],
                "Statue":[["Strength","800"],["Foundation","2x2"],["LeaveRubble",if leave_rubble {"Yes"} else {"No"}]],
                "Beacon":[["Strength","500"],["Foundation","2x2"],["BuildupFrames","15"],["Repairable","yes"],["FreeUnit",grant]],
                "VehicleTypes":[["0","Truck"]],
                "Truck":[["Strength","240"]],
                "OverlayTypes":[["0","Debris"]], "Debris":[["IsRubble","true"]]
            },
            "scenario":{
                "Basic":[["Player","Blue"]], "Houses":[["0","Blue"],["1","Red"]],
                "Blue":[["Country","Greeks"]], "Red":[["Country","Russians"],["Credits","30"],["IQ","5"]],
                "Waypoints":[["0","3003"]],
                "Tags":[["marked","0,Marked,destroy"],["createTag","0,Create,create"]],
                "Triggers":[["destroy","Red,<none>,Destroy,0,1,1,1,0"],["create","Russians,<none>,Create,0,1,1,1,0"]],
                "Events":[["destroy","1,13,0,1"],["create","1,13,0,2"]],
                "Actions":[["destroy","1,32,0,0,0,0,0,0,A"],["create","1,125,10,Beacon,0,0,0,0,A"]]
            }
        });
        let mut session = BattleSession::new();
        let start = session.handle(&serde_json::to_vec(&request).unwrap());
        assert!(
            matches!(start, super::super::BattleResponse::State { .. }),
            "{start:?}"
        );
        session.step(8, &[]);
        session.step(7, &[]);
        let battle = session.battle.as_ref().unwrap();
        assert!(battle.units().iter().all(|u| u.id != 1 || u.hp <= 0));
        assert_eq!(
            battle.field_overlays().len(),
            if leave_rubble { 4 } else { 0 }
        );
        assert_eq!(battle.can_build(3, 3, 2, 2), !leave_rubble);
        session
    }

    #[test]
    fn scripted_building_can_replace_a_destroyed_rubble_site() {
        for leave_rubble in [false, true] {
            let mut session = scripted_replacement("yuri", leave_rubble);
            session.step(8, &[]);
            session.step(7, &[]);
            let battle = session.battle.as_ref().unwrap();
            let beacon = battle
                .units()
                .iter()
                .find(|u| {
                    u.hp > 0
                        && session
                            .unit_meta
                            .get(&u.id)
                            .and_then(|m| m.type_id.as_deref())
                            .is_some_and(|t| t.eq_ignore_ascii_case("Beacon"))
                })
                .expect("action 125 creates the replacement at its waypoint");
            assert_eq!((beacon.side, beacon.x, beacon.y), (1, 3, 3));
            assert_eq!(battle.structure_size(beacon.id), Some((2, 2)));
            assert!(session.mission.as_ref().unwrap().owns(beacon.id, "Red"));
            assert!(battle.field_overlays().is_empty());
            let id = beacon.id;
            assert_eq!(battle.buildup(id), Some((0, 41)));
            assert_eq!(session.initial_layers_at(id), Some(battle.tick_count()));
            for _ in 0..6 {
                session.step(7, &[]);
            }
            assert_eq!(session.battle.as_ref().unwrap().buildup(id), None);
        }
    }

    #[test]
    fn script_grants_a_unit_once_on_placement_to_the_trigger_house() {
        let mut session = replacement_with_grant("yuri", true, "Truck");
        session.step(8, &[]);
        session.step(7, &[]);
        let battle = session.battle.as_ref().unwrap();
        let truck = *battle.units().last().unwrap();
        let site = battle.units()[battle.units().len() - 2];
        assert!(battle.buildup(site.id).is_some());
        assert_eq!((truck.side, truck.kind, truck.hp), (1, 1, 240));
        assert!(session.mission.as_ref().unwrap().owns(truck.id, "Red"));
        assert_eq!(
            battle.mission_house(truck.id),
            battle.mission_house(site.id)
        );
        assert!(!battle.structure_on_cell(truck.x, truck.y));
        for _ in 0..7 {
            session.step(8, &[]);
        }
        let battle = session.battle.as_ref().unwrap();
        assert_eq!(battle.buildup(site.id), None);
        assert_eq!(battle.units().last().unwrap().id, truck.id);
    }

    #[test]
    fn triggered_site_does_not_enroll_in_computer_repairs() {
        let mut session = scripted_replacement("yuri", true);
        for _ in 0..8 {
            session.step(8, &[]);
        }
        let battle = session.battle.as_mut().unwrap();
        let id = battle.units().last().unwrap().id;
        assert_eq!(battle.buildup(id), None);
        battle.scenario_damage(3, 3, 100);
        for _ in 0..3 {
            session.step(8, &[]);
        }
        let battle = session.battle.as_ref().unwrap();
        assert_eq!(battle.units().last().unwrap().hp, 400);
        assert!(!battle.repairing_structure(id));
        assert!(battle.computer_repair_sites().is_empty());
    }

    #[test]
    fn base_campaign_does_not_dispatch_create_building_even_on_clear_ground() {
        for leave_rubble in [false, true] {
            let mut session = scripted_replacement("ra2", leave_rubble);
            session.step(8, &[]);
            session.step(7, &[]);
            let battle = session.battle.as_ref().unwrap();
            assert!(!battle.structure_on_cell(3, 3));
            assert_eq!(
                battle.field_overlays().len(),
                if leave_rubble { 4 } else { 0 }
            );
        }
    }

    #[test]
    fn scripted_building_still_rejects_a_reserved_foundation() {
        let mut session = scripted_replacement("yuri", true);
        session
            .battle
            .as_mut()
            .unwrap()
            .reserve_hidden_cells(&[[4, 4]]);
        session.step(8, &[]);
        session.step(7, &[]);
        let battle = session.battle.as_ref().unwrap();
        assert!(battle.units().iter().all(|u| {
            u.hp <= 0
                || !session
                    .unit_meta
                    .get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|t| t.eq_ignore_ascii_case("Beacon"))
        }));
        assert_eq!(battle.field_overlays().len(), 4);
    }

    #[test]
    fn rubble_uses_the_final_catalog_and_overlay_order_not_numeric_ini_keys() {
        let sections = serde_json::from_value(json!({
            "BuildingTypes":[["3","HOUSE"],["1","YARD"]],
            "HOUSE":[["LeaveRubble","Yes"],["Foundation","2x3"]],
            "YARD":[["LeaveRubble","No"]],
            "OverlayTypes":[["5","Wall"],["6","wall"],["33","Debris"]],
            "Debris":[["IsRubble","true"]]
        }))
        .unwrap();
        let rules = Rules::new(&sections);
        let mut b = Battle::new(8, 8, vec![], vec![false; 64]);
        bind(
            &mut b,
            &rules,
            &[
                (2, 2, "House".to_owned()),
                (0, 0, "YARD".to_owned()),
                (7, 7, "UNKNOWN".to_owned()),
            ],
        );
        assert_eq!(b.field_overlays().len(), 6);
        assert!(b.field_overlays().iter().all(|tile| tile.overlay_id == 1));
        assert_eq!(
            b.field_rubble((0, 0), (7, 7)).next(),
            Some((2, 2, rules.get("HOUSE").unwrap().index))
        );
    }
}
