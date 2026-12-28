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
