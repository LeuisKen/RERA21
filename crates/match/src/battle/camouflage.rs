//! Terrain disguises have an appearance in explored cells but are absent from
//! a hostile observer's inspectable roster. Manual fire is resolved by cell.

use super::{
    Battle, BattleResponse, BattleSession, KIND_BASE, Unit, VisionState, deck_lift, player_owned,
    unit_by_sorted_id, unit_visible,
};
use rera21_sim::battle::OrderTarget;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainImage<'a> {
    pub x: i32,
    pub y: i32,
    pub lift: u8,
    pub type_id: &'a str,
}

/// The player's own hull and its temporary terrain sprite share one fade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Camouflage<'a> {
    pub terrain: Option<&'a str>,
    pub opacity: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct InfantryUniform<'a> {
    pub type_id: &'a str,
    pub side: u8,
    pub house: Option<u32>,
    pub opacity: u8,
}

fn owner_form(terrain: &str, age: u32) -> Camouflage<'_> {
    let phase = age % 256;
    Camouflage {
        terrain: (8..56).contains(&phase).then_some(terrain),
        opacity: match phase {
            0..=3 | 12..=15 | 48..=51 | 60..=63 => 191,
            4..=11 | 52..=59 => 128,
            _ => 255,
        },
    }
}

fn terrain_only(battle: &Battle, unit: &Unit, vision: Option<&VisionState>) -> bool {
    unit.hp > 0
        && !unit_visible(unit, vision, battle)
        && vision.is_none_or(|v| v.is_explored(unit.x, unit.y))
        && (!battle.is_cloaked(unit.id)
            || battle
                .units()
                .binary_search_by_key(&unit.id, |u| u.id)
                .is_ok_and(|i| battle.cloak_detected_by(battle.human_side(), i)))
}

impl BattleSession {
    /// Uniform, owner paint and name need not describe the same identity.
    /// Only the controlling player sees the timed transition to the actual body.
    pub fn infantry_uniform(&self, id: u32, side: u8) -> Option<InfantryUniform<'_>> {
        let battle = self.battle.as_ref()?;
        let mask = battle.infantry_uniform(id)?;
        let rules = self.rules.as_ref()?;
        let key = u16::try_from(mask.as_type).ok()?.checked_sub(1)?;
        let borrowed = &rules.get_by_index(key)?.id;
        let (wear, opacity) = if battle.player_controls(id) {
            let phase = owner_form(borrowed, battle.tick_count().wrapping_sub(mask.acquired_at));
            (phase.terrain.is_some(), phase.opacity)
        } else {
            (
                mask.flash_until <= battle.tick_count()
                    && !battle.disguise_detected_by(battle.human_side(), id),
                255,
            )
        };
        Some(if wear {
            InfantryUniform {
                type_id: borrowed,
                side: mask.as_side.map(|s| self.view_side(s)).unwrap_or(side),
                house: mask.as_house,
                opacity,
            }
        } else {
            InfantryUniform {
                type_id: self.unit_meta.get(&id)?.type_id.as_deref()?,
                side,
                house: battle.mission_house(id),
                opacity,
            }
        })
    }

    /// Visible units retain their own controls and selection while disguised.
    pub fn camouflage(&self, id: u32) -> Option<Camouflage<'_>> {
        let battle = self.battle.as_ref()?;
        let state = battle.terrain_disguise(id)?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        let terrain = self
            .rules
            .as_ref()?
            .general
            .mirage_disguises
            .get(state.as_type.checked_sub(1)? as usize)?
            .as_str();
        if unit.side == battle.human_side() {
            return Some(owner_form(
                terrain,
                battle.tick_count().wrapping_sub(state.acquired_at),
            ));
        }
        (state.flash_until <= battle.tick_count()
            && !battle.disguise_detected_by(battle.human_side(), id))
        .then_some(Camouflage {
            terrain: Some(terrain),
            opacity: 255,
        })
    }

    /// Do not publish owner, live id, hit points, facing, animation or weapon data.
    pub fn terrain_images(&self) -> impl Iterator<Item = TerrainImage<'_>> {
        self.battle.iter().flat_map(move |battle| {
            battle
                .disguised_vehicles()
                .filter_map(move |(unit, state)| {
                    if !terrain_only(battle, unit, self.vision.as_ref()) {
                        return None;
                    }
                    let type_id = self
                        .rules
                        .as_ref()?
                        .general
                        .mirage_disguises
                        .get(state.as_type.checked_sub(1)? as usize)?
                        .as_str();
                    Some(TerrainImage {
                        x: unit.x,
                        y: unit.y,
                        lift: deck_lift(battle, unit.id, unit.x, unit.y),
                        type_id,
                    })
                })
        })
    }

    /// A move or detection between press and release invalidates the old cell.
    fn terrain_target(&self, ids: &[u32], x: i32, y: i32, force: bool) -> Option<(u32, bool)> {
        let battle = self.battle.as_ref()?;
        let require_terrain_fire =
            !force && !self.rules.as_ref()?.general.attack_cursor_on_disguise;
        if ids.is_empty() {
            return None;
        }
        battle.disguised_vehicles().find_map(|(u, _)| {
            ((u.x, u.y) == (x, y)
                && terrain_only(battle, u, self.vision.as_ref())
                && ids.iter().any(|&id| {
                    battle.can_player_attack(&[id], u.id)
                        && (!require_terrain_fire || battle.terrain_fire_at(id, u.id))
                }))
            .then_some((u.id, require_terrain_fire))
        })
    }

    pub fn can_attack_terrain(&self, ids: &[u32], x: i32, y: i32, force: bool) -> bool {
        self.terrain_target(ids, x, y, force).is_some()
    }

    /// Only report reach for an actionable cell, without exposing its occupant.
    pub fn terrain_attack_reach(&self, ids: &[u32], x: i32, y: i32) -> Option<bool> {
        let (target, _) = self.terrain_target(ids, x, y, false)?;
        Some(self.attack_in_reach(ids, target))
    }

    /// Attackers engage the object. Other mobile members receive the clicked
    /// cell and must not learn the concealed target's id or follow a moving hull.
    pub(super) fn attack_terrain(
        &mut self,
        mut ids: Vec<u32>,
        x: i32,
        y: i32,
        force: bool,
    ) -> BattleResponse {
        // Resolve a wall as scenery, not as an object. Members without a
        // suitable warhead approach the cell just as they do for an object.
        let object = if !force && self.wall_at(x, y) {
            if !matches!(
                self.scenery_action(&ids, x, y, false),
                Some(super::SceneryAction::Attack { .. })
            ) {
                return BattleResponse::error("invalid_request");
            }
            None
        } else if let Some(object) = self.terrain_target(&ids, x, y, force) {
            Some(object)
        } else {
            return BattleResponse::error("invalid_request");
        };
        let battle = self.battle.as_mut().expect("terrain target in live battle");
        if !super::valid_ids_len(&ids) || !player_owned(battle, &ids) {
            return BattleResponse::error("invalid_request");
        }
        if ids.len() > 1 {
            let mut approaches = Vec::new();
            ids.retain(|&id| {
                let can_attack = match object {
                    Some((target, require_terrain_fire)) => {
                        battle.can_player_attack(&[id], target)
                            && (!require_terrain_fire || battle.terrain_fire_at(id, target))
                    }
                    None => battle.wall_attack_reach(&[id], x, y).is_some(),
                };
                if can_attack {
                    return true;
                }
                if unit_by_sorted_id(battle.units(), id).is_some_and(|u| u.kind != KIND_BASE) {
                    approaches.push(id);
                }
                false
            });
            if !approaches.is_empty() && battle.order_move(&approaches, x, y, false) > 0 {
                self.harvest.interrupt(&approaches, battle.tick_count());
                if let Some(mission) = self.mission.as_mut() {
                    mission.detach_orders(&approaches);
                }
            }
        }
        match object {
            Some((target, _)) => self.attack_units(&ids, target, true),
            None => self.force_attack(ids, super::OrderFocus::Cell { x, y }),
        }
    }

    /// Only a committed order can name a concealed endpoint. A normal unit
    /// endpoint resumes when movement or damage reveals the vehicle.
    pub fn terrain_attack_endpoint(&self, actor: u32) -> Option<(i32, i32, u8)> {
        let battle = self.battle.as_ref()?;
        let OrderTarget::Attack { target } = battle.player_order_target(actor)? else {
            return None;
        };
        let u = unit_by_sorted_id(battle.units(), target)?;
        (battle.has_terrain_disguise(target) && terrain_only(battle, u, self.vision.as_ref()))
            .then(|| (u.x, u.y, deck_lift(battle, u.id, u.x, u.y)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirage_owner_fade_repeats_from_each_acquisition() {
        for (age, tree, opacity) in [
            (0, false, 191),
            (4, false, 128),
            (8, true, 128),
            (12, true, 191),
            (16, true, 255),
            (48, true, 191),
            (52, true, 128),
            (56, false, 128),
            (60, false, 191),
            (64, false, 255),
            (255, false, 255),
            (264, true, 128),
        ] {
            let look = owner_form("BUSH", age);
            assert_eq!(look.terrain, tree.then_some("BUSH"));
            assert_eq!(look.opacity, opacity);
        }
    }
}
