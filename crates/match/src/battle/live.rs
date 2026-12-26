//! The state that the parts of a match share while it changes: the battle with
//! the types of its units, and the houses of a mission.

use std::collections::{HashMap, HashSet};

use super::{Battle, Mission, Rules, Techno, UnitMeta};

/// A running battle with the rules and the types of its units. Whatever puts a
/// new unit on the map needs all of them.
pub(super) struct LiveBattle<'a> {
    pub battle: &'a mut Battle,
    pub rules: &'a Rules,
    /// Type and limits of every unit, by id.
    pub meta: &'a mut HashMap<u32, UnitMeta>,
    /// The first id to try for the next unit.
    pub next_id: &'a mut u32,
}

impl<'a> LiveBattle<'a> {
    pub fn new(
        battle: &'a mut Battle,
        rules: &'a Rules,
        meta: &'a mut HashMap<u32, UnitMeta>,
        next_id: &'a mut u32,
    ) -> Self {
        Self {
            battle,
            rules,
            meta,
            next_id,
        }
    }
}

/// The houses of a mission, and the units whose house the session has reported.
pub(super) struct MissionHouses<'a> {
    pub mission: &'a mut Mission,
    pub registered: &'a mut HashSet<u32>,
}

impl MissionHouses<'_> {
    /// Give a new unit to the house `owner`. An empty name leaves it to its side.
    pub fn assign(&mut self, battle: &mut Battle, id: u32, owner: &str) {
        if !owner.is_empty() {
            self.mission.bind_battle_owner(battle, id, owner);
            self.registered.insert(id);
        }
    }
}

/// What a new unit takes from its type.
pub(super) struct NewUnit {
    pub type_id: String,
    pub kind: u8,
    pub mobility: u8,
    pub hp: i32,
    pub sight: u16,
}

impl From<&Techno> for NewUnit {
    fn from(techno: &Techno) -> Self {
        Self {
            type_id: techno.id.clone(),
            kind: techno.kind,
            mobility: techno.mobility,
            hp: techno.strength.max(1),
            sight: techno.sight,
        }
    }
}

impl NewUnit {
    pub fn meta(&self) -> UnitMeta {
        UnitMeta {
            type_id: Some(self.type_id.clone()),
            max_hp: Some(self.hp),
            sight: Some(self.sight),
        }
    }
}
