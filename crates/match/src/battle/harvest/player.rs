//! Player-directed mining. The same admission checks serve hover and dispatch.
use super::super::foundation::Foundation;
use super::super::{
    BattleResponse, BattleSession, OrderKind, OrderTarget, Request, orders, player_owned,
    unit_by_sorted_id, unit_visible, valid_ids_len,
};
use super::{Battle, dock};
use rera21_sim::orders::{OrderFocus, OrderSpec};

impl BattleSession {
    /// A repaint can read the same cutting pose repeatedly without spending
    /// another animation step. Cargo loading keeps its own mission clock.
    pub fn harvest_animation(&self, id: u32) -> Option<u32> {
        let miner = self.harvest.miners.get(&id)?;
        if miner.phase != super::Phase::Harvesting {
            return None;
        }
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if unit.hp <= 0 || !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        miner.shovel_time
    }

    /// Native overlay prices may be shared by several different resource types.
    pub fn set_map_resources(&mut self, cells: &[[i32; 4]], gems: &[[i32; 2]]) -> bool {
        if !self.set_map_ore(cells) {
            return false;
        }
        self.harvest.field.mark_gems(gems);
        true
    }

    fn selectable_miner(&self, battle: &Battle, id: u32) -> bool {
        self.harvest.miners.contains_key(&id) && !battle.is_warped(id) && !battle.is_berserk(id)
    }

    /// The order still targets the building. Show its unloading tile only
    /// while this miner has a live claim or an uncontested explicit return.
    pub fn approach_destination(&self, id: u32, target: u32) -> Option<(i32, i32)> {
        let miner = self.harvest.miners.get(&id)?;
        let anchor = miner.target_ref?;
        let docks = &self.harvest.docks;
        if !matches!(
            miner.phase,
            super::Phase::MovingToRefinery | super::Phase::Docking
        ) || docks.held_by_other(anchor, id)
            || (docks.forced_pad(id) != Some(anchor) && docks.holders.get(&anchor) != Some(&id))
            || self.player_order_target(id)? != (OrderTarget::Approach { target })
        {
            return None;
        }
        let battle = self.battle.as_ref()?;
        let rules = self.rules.as_ref()?;
        let pad = unit_by_sorted_id(battle.units(), target)?;
        if (pad.x, pad.y) != anchor
            || !battle.has_refinery_dock(target)
            || !player_owned(battle, &[id])
            || !self.selectable_miner(battle, id)
            || !dock::is_ready_mining_dock(
                battle,
                rules,
                &self.unit_meta,
                pad,
                super::SIDE_PLAYER,
                dock::miner_dock_allow(rules, &self.unit_meta, id),
            )
        {
            return None;
        }
        let (w, h) = battle.structure_size(target)?;
        Some(dock::docking_tile(Foundation {
            x: pad.x,
            y: pad.y,
            w,
            h,
        }))
    }

    /// Re-selecting the active cutter on its own deposit cannot start a drive.
    pub fn cutting_at(&self, id: u32, x: i32, y: i32) -> bool {
        let Some(battle) = self.battle.as_ref() else {
            return false;
        };
        self.harvest
            .miners
            .get(&id)
            .is_some_and(|m| m.phase == super::Phase::Harvesting && m.target_ore == Some((x, y)))
            && !battle.worker_in_transit(id)
            && unit_by_sorted_id(battle.units(), id)
                .is_some_and(|u| u.hp > 0 && (u.x, u.y) == (x, y))
    }

    /// Only revealed, live ore is actionable. Ordinary terrain retains Move.
    pub fn can_gather(&self, ids: &[u32], x: i32, y: i32) -> bool {
        if !self.explored_cell(x, y) || self.harvest.field.stock((x, y)) <= 0 {
            return false;
        }
        self.battle.as_ref().is_some_and(|b| {
            valid_ids_len(ids)
                && player_owned(b, ids)
                && ids.iter().any(|&id| self.selectable_miner(b, id))
        })
    }

    /// An escort can own the cursor even when another member can harvest.
    pub fn gather_pointer(&self, ids: &[u32], x: i32, y: i32) -> bool {
        if self.harvest.field.stock((x, y)) <= 0 || !self.explored_cell(x, y) {
            return false;
        }
        self.battle.as_ref().is_some_and(|battle| {
            battle
                .cell_pointer_member(ids, x, y)
                .is_some_and(|id| self.selectable_miner(battle, id))
        })
    }

    /// A resource click is resolved per recipient before orders reach the
    /// planner or replay journal. Keep the selection order within each group.
    pub fn split_resource_click(&self, request: &mut Request) -> Option<Request> {
        let (ids, x, y, forced) = match request {
            Request::Gather { ids, x, y } => (ids, *x, *y, false),
            Request::AttackGround { ids, x, y } => (ids, *x, *y, true),
            _ => return None,
        };
        if ids.len() < 2 || !self.can_gather(ids, x, y) {
            return None;
        }
        let battle = self.battle.as_ref()?;
        let mut other = Vec::new();
        ids.retain(|&id| {
            let gather = self.selectable_miner(battle, id)
                && (!forced || battle.ground_attack_reach(&[id], x, y).is_none());
            let keep = if forced { !gather } else { gather };
            if !keep {
                other.push(id);
            }
            keep
        });
        if other.is_empty() {
            return None;
        }
        Some(if forced {
            Request::Gather { ids: other, x, y }
        } else {
            Request::Move { ids: other, x, y }
        })
    }

    pub(in crate::battle) fn mining_dock_order(&self, ids: &[u32], target: u32) -> Option<Request> {
        let b = self.battle.as_ref()?;
        let rules = self.rules.as_ref()?;
        let pad = unit_by_sorted_id(b.units(), target)?;
        if !valid_ids_len(ids)
            || !player_owned(b, ids)
            || !unit_visible(pad, self.vision.as_ref(), b)
        {
            return None;
        }
        let ids: Vec<_> = ids
            .iter()
            .copied()
            .filter(|&id| {
                self.selectable_miner(b, id)
                    && dock::is_ready_mining_dock(
                        b,
                        rules,
                        &self.unit_meta,
                        pad,
                        super::SIDE_PLAYER,
                        dock::miner_dock_allow(rules, &self.unit_meta, id),
                    )
            })
            .collect();
        (!ids.is_empty()).then_some(Request::Dock { ids, target })
    }

    pub(in crate::battle) fn gather_units(
        &mut self,
        ids: &[u32],
        x: i32,
        y: i32,
    ) -> BattleResponse {
        if !self.can_gather(ids, x, y) {
            return BattleResponse::error("invalid_gather");
        }
        let Some(battle) = self.battle.as_ref() else {
            return BattleResponse::error("no_session");
        };
        let miners: Vec<_> = ids
            .iter()
            .copied()
            .filter(|&id| self.selectable_miner(battle, id))
            // A cutter already working this cell has no new destination.
            // Keep its current load deadline and do not issue a zero-length
            // drive. Other selected workers can still take the command.
            .filter(|&id| !self.cutting_at(id, x, y))
            .collect();
        if miners.is_empty() {
            return self.snapshot_shots(Vec::new(), Vec::new());
        }
        self.issue_mining_order(&miners, OrderKind::Gather, OrderFocus::Cell { x, y })
    }

    pub(in crate::battle) fn dock_miners(&mut self, ids: &[u32], target: u32) -> BattleResponse {
        let Some(Request::Dock { ids, .. }) = self.mining_dock_order(ids, target) else {
            return BattleResponse::error("invalid_dock");
        };
        self.issue_mining_order(&ids, OrderKind::Dock, OrderFocus::Unit { id: target })
    }

    fn issue_mining_order(
        &mut self,
        ids: &[u32],
        kind: OrderKind,
        focus: OrderFocus,
    ) -> BattleResponse {
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        let spec = OrderSpec::immediate(kind, focus);
        let result = orders::dispatch_order(battle, ids, spec, self.width, self.height);
        if let Some(code) = result.err() {
            return BattleResponse::error(code);
        }
        let tick = battle.tick_count();
        battle.note_player_move_flash();
        battle.cancel_boarding(ids);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        // A later Move or Stop in this same game tick must win. Consume the
        // effects now so a stale gather cannot be replayed over that command.
        self.apply_session_order_effects();
        self.feedback.record_order(kind, tick, ids[0], focus, false);
        self.snapshot_shots(Vec::new(), Vec::new())
    }
}

#[cfg(test)]
mod tests;
