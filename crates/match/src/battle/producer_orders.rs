//! Player production commands share the same availability checks as the pointer.
use super::{
    BattleResponse, BattleSession, KIND_BASE, Techno, deploy, techno_for, unit_by_sorted_id,
};
use rera21_sim::battle::SIDE_PLAYER;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildingGround {
    Relocate,
    Rally,
}

#[derive(Clone, Copy)]
pub(super) struct Packing {
    pub(super) id: u32,
    type_index: u16,
    destination: (i32, i32),
}

impl BattleSession {
    fn ready_producer(&self, id: u32) -> Option<(&Techno, usize)> {
        let battle = self.battle.as_ref()?;
        let u = unit_by_sorted_id(battle.units(), id)?;
        if u.side != SIDE_PLAYER
            || u.hp <= 0
            || u.kind != KIND_BASE
            || battle.is_controlled(id)
            || battle.buildup(id).is_some()
            || battle.winner().is_some()
        {
            return None;
        }
        let t = techno_for(&self.unit_meta, self.rules.as_ref()?, id)?;
        Some((t, self.factory.producer_class(id, t)?))
    }

    /// The selected building itself can promote its production class.
    /// None denotes a non-producer or a building still under construction.
    pub fn primary_action(&self, id: u32) -> Option<bool> {
        let (_, slot) = self.ready_producer(id)?;
        Some(self.factory.primary_factory(slot)? != id)
    }

    pub(super) fn promote_factory(&mut self, id: u32) -> bool {
        let Some((_, slot)) = self.ready_producer(id) else {
            return false;
        };
        self.factory.set_primary_factory(slot, id)
    }

    pub(super) fn choose_primary(&mut self, id: u32) -> BattleResponse {
        if self.primary_action(id) != Some(true) || !self.promote_factory(id) {
            return BattleResponse::error("invalid_request");
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    pub fn building_ground(&self, id: u32) -> Option<BuildingGround> {
        if self.miner_morph(id) == Some(true) {
            return Some(BuildingGround::Relocate);
        }
        let (techno, _) = self.ready_producer(id)?;
        if techno.construction_yard {
            let rules = self.rules.as_ref()?;
            return deploy::can_pack(techno, rules).then_some(BuildingGround::Relocate);
        }
        self.factory.rally_of(id).map(|_| BuildingGround::Rally)
    }

    /// Only explicit destinations of live local producers have a visible line.
    /// Automatic exit cells continue to guide deliveries without a marker.
    pub fn rally_destination(&self, id: u32) -> Option<(i32, i32, u8)> {
        let (x, y) = self.factory.assigned_rally(id)?;
        if self.building_ground(id) != Some(BuildingGround::Rally) {
            return None;
        }
        let lift = self
            .battle
            .as_ref()?
            .terrain_grid()
            .and_then(|grid| grid.get(x, y))
            .filter(|cell| cell.has_bridge())
            .map_or(0, |cell| cell.bridge_elev);
        Some((x, y, lift))
    }

    pub(super) fn apply_building_ground(&mut self, id: u32, x: i32, y: i32) {
        if !self.battle.as_ref().is_some_and(|b| b.cell_playable(x, y)) {
            return;
        }
        match self.building_ground(id) {
            Some(BuildingGround::Rally) => {
                self.factory.set_rally(id, x, y);
            }
            Some(BuildingGround::Relocate) => {
                let Some(rules) = self.rules.as_ref() else {
                    return;
                };
                let Some(techno) = techno_for(&self.unit_meta, rules, id) else {
                    return;
                };
                let order = Packing {
                    id,
                    type_index: techno.index,
                    destination: (x, y),
                };
                // Keep the footprint until the reverse body animation finishes.
                let duration = techno
                    .construction
                    .map_or(rules.buildup_ticks, |c| c.active_ticks());
                if duration == 0 {
                    self.depart_yard(order);
                } else if let Some(b) = self.battle.as_mut()
                    && b.begin_buildup_for(id, duration)
                {
                    self.packing.push(order);
                    self.factory.refresh_morph(b, rules, &self.unit_meta);
                }
            }
            None => {}
        }
    }

    pub(super) fn finish_packing(&mut self) {
        // Stable order matters when multiple yards finish in the same tick.
        let mut i = 0;
        while i < self.packing.len() {
            let order = self.packing[i];
            let id = order.id;
            let Some(b) = self.battle.as_ref() else {
                return;
            };
            if !unit_by_sorted_id(b.units(), id)
                .is_some_and(|u| u.hp > 0 && u.side == SIDE_PLAYER && u.kind == KIND_BASE)
                || b.is_controlled(id)
            {
                self.packing.remove(i);
            } else if b.buildup(id).is_some() {
                i += 1;
            } else {
                self.packing.remove(i);
                self.depart_yard(order);
            }
        }
    }

    fn depart_yard(&mut self, order: Packing) {
        let id = order.id;
        let Some(t) = self
            .rules
            .as_ref()
            .and_then(|r| techno_for(&self.unit_meta, r, id))
        else {
            return;
        };
        if t.index != order.type_index || self.building_ground(id) != Some(BuildingGround::Relocate)
        {
            return;
        }
        let Some(b) = self.battle.as_mut() else {
            return;
        };
        let Some(rules) = self.rules.as_ref() else {
            return;
        };
        if deploy::try_deploy(b, rules, &mut self.factory, &mut self.unit_meta, id) == Ok(true) {
            let (x, y) = order.destination;
            b.order_move(&[id], x, y, false);
        }
    }
}
