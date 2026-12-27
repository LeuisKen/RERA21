//! A sale keeps its building and footprint alive during reverse construction.
//! The second mission visit evacuates the building. Only the final visit pays.

use super::{
    Battle, BattleResponse, BattleSession, CampaignEvent, KIND_BASE, SIDE_PLAYER, Techno,
    techno_for, unit_by_sorted_id,
};

const REVERSE_VISIT: u32 = 2;

#[derive(Clone, Copy)]
pub(super) struct Sale {
    pub(super) id: u32,
    type_index: u16,
    side: u8,
    owner: Option<u32>,
    kind: SaleOrder,
    reverse_at: u32,
    finish_at: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SaleOrder {
    Player,
    Tagged,
    FireSale,
}

impl Sale {
    pub(super) fn begin(
        battle: &mut Battle,
        id: u32,
        t: &Techno,
        order: SaleOrder,
    ) -> Option<Self> {
        let side = unit_by_sorted_id(battle.units(), id)?.side;
        let duration = REVERSE_VISIT.saturating_add(t.construction.map_or(1, |c| c.active_ticks()));
        // The footprint stays reserved through the last simulation visit.
        if !battle.begin_buildup(id, duration) {
            return None;
        }
        battle.set_garrison_sale_pending(id, true);
        battle.set_auto_repair(id, false);
        let now = battle.tick_count();
        Some(Sale {
            id,
            type_index: t.index,
            side,
            owner: battle.mission_house(id),
            kind: order,
            reverse_at: now.saturating_add(REVERSE_VISIT),
            finish_at: now.saturating_add(duration),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SaleCue {
    Started { tick: u32, id: u32, x: i32, y: i32 },
    Completed { tick: u32 },
}

impl BattleSession {
    pub fn drain_sale_cues(&mut self) -> impl Iterator<Item = SaleCue> + '_ {
        self.sale_cues.drain(..)
    }

    pub fn can_sell_structure(&self, id: u32) -> bool {
        self.sale_target(id).is_ok()
    }

    fn sale_target(&self, id: u32) -> Result<&Techno, &'static str> {
        let b = self.battle.as_ref().ok_or("no_session")?;
        let rules = self.rules.as_ref().ok_or("invalid_request")?;
        if !unit_by_sorted_id(b.units(), id)
            .is_some_and(|u| u.side == SIDE_PLAYER && u.kind == KIND_BASE && u.hp > 0)
        {
            return Err("invalid_target");
        }
        let t = techno_for(&self.unit_meta, rules, id).ok_or("invalid_target")?;
        if t.unsellable
            || b.is_controlled(id)
            || b.is_temporary_garrison(id)
            || b.charged(id)
            || b.buildup(id).is_some()
            || self.sales.iter().any(|order| order.id == id)
        {
            return Err("invalid_request");
        }
        Ok(t)
    }

    pub(super) fn sell_structure(&mut self, id: u32) -> BattleResponse {
        let t = match self.sale_target(id) {
            Ok(t) => t,
            Err(code) => return BattleResponse::error(code),
        };
        if t.construction.is_some() {
            let rules = self.rules.as_ref().unwrap();
            let t = rules.get_by_index(t.index).unwrap();
            let battle = self.battle.as_mut().unwrap();
            let Some(sale) = Sale::begin(battle, id, t, SaleOrder::Player) else {
                return BattleResponse::error("invalid_target");
            };
            self.sales.push(sale);
            self.factory
                .refresh_morph(battle, self.rules.as_ref().unwrap(), &self.unit_meta);
        } else {
            // Rules-only hosts without a bound body sequence have no reverse frames.
            self.evacuate_sale(id, SaleOrder::Player);
            if let Err(code) = self.complete_sale(id, SaleOrder::Player) {
                return BattleResponse::error(code);
            }
        }
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    pub(super) fn sale_animation(&self, id: u32) -> Option<bool> {
        let order = self.sales.iter().find(|order| order.id == id)?;
        Some(self.battle.as_ref()?.tick_count() >= order.reverse_at)
    }

    pub(super) fn advance_sales(&mut self) {
        // Stable acceptance order for simultaneous survivor allocation and refunds.
        let mut i = 0;
        while i < self.sales.len() {
            let order = self.sales[i];
            let id = order.id;
            let b = self.battle.as_mut().unwrap();
            let tick = b.tick_count();
            if !unit_by_sorted_id(b.units(), id)
                .is_some_and(|u| u.hp > 0 && u.side == order.side && u.kind == KIND_BASE)
                || b.mission_house(id) != order.owner
                || b.is_controlled(id)
                || !techno_for(&self.unit_meta, self.rules.as_ref().unwrap(), id)
                    .is_some_and(|t| t.index == order.type_index)
            {
                b.set_garrison_sale_pending(id, false);
                if b.buildup(id).is_some() {
                    b.begin_buildup_for(id, 0);
                }
                self.sales.remove(i);
                continue;
            }
            if tick <= order.reverse_at
                && b.quarters(id).is_some_and(|q| q.bunker)
                && b.bunker_vehicle(id).is_some()
            {
                // The first visit sends the vehicle away. Keep its berth alive
                // while the walls lower or the exit is blocked.
                if b.bunker_lowering(id).is_none() {
                    let _ = b.exit_building(id);
                }
                if tick == order.reverse_at {
                    let pending = &mut self.sales[i];
                    pending.reverse_at = pending.reverse_at.saturating_add(1);
                    pending.finish_at = pending.finish_at.saturating_add(1);
                    b.begin_buildup(id, pending.finish_at.saturating_sub(tick));
                }
                i += 1;
                continue;
            }
            if tick == order.reverse_at {
                self.evacuate_sale(id, order.kind);
            }
            if tick >= order.finish_at {
                self.sales.remove(i);
                let result = self.complete_sale(id, order.kind);
                debug_assert!(result.is_ok(), "accepted sale failed at final visit");
            } else {
                i += 1;
            }
        }
    }

    fn evacuate_sale(&mut self, id: u32, order: SaleOrder) {
        let b = self.battle.as_mut().unwrap();
        let rules = self.rules.as_ref().unwrap();
        let t = techno_for(&self.unit_meta, rules, id).unwrap();
        let u = *unit_by_sorted_id(b.units(), id).unwrap();
        self.harvest.release_sold(b, id);
        let _ = b.exit_building(id);
        let abilities = self.bindings.abilities();
        let country = abilities.unit_country(b, id, u.side);
        let faction = country.and_then(|name| rules.country(name)).map_or_else(
            || abilities.house_side_for(rules, u.side),
            |country| country.side as u8,
        );
        let refund = if u.side == SIDE_PLAYER {
            self.factory.structure_refund(rules, t)
        } else {
            super::factory::PriceBook::for_country(rules, country).refund(rules, t, false)
        };
        if !t.wall {
            b.queue_sale_crew(id, refund, faction);
        }
        if order == SaleOrder::Player
            && (t.undeploys_into.is_empty() || t.foundation != Some((1, 1)))
        {
            self.sale_cues.push(SaleCue::Started {
                tick: b.tick_count(),
                id,
                x: u.x,
                y: u.y,
            });
        }
    }

    pub(super) fn spawn_sale_crew(
        &mut self,
        source: u32,
        side: u8,
        new: &super::NewUnit,
    ) -> Option<u32> {
        let b = self.battle.as_mut()?;
        if !super::advance_next_id(b, &self.unit_meta, &mut self.next_id) {
            return None;
        }
        let id = self.next_id;
        let crew = super::Unit {
            id,
            side,
            x: 0,
            y: 0,
            hp: new.hp,
            kind: 0,
        };
        if !b.spawn_sale_crew(crew, new.mobility, source) {
            return None;
        }
        self.next_id += 1;
        self.unit_meta.insert(id, new.meta());
        let sale = self.sales.iter().find(|s| s.id == source)?;
        if let (Some(slot), Some(mission)) = (sale.owner, self.mission.as_mut()) {
            b.assign_mission_house(id, slot);
            mission.register_crew_owner(id, slot);
            self.registered_owners.insert(id);
        }
        self.finish_spawn_bind(id, &new.type_id, sale.kind == SaleOrder::FireSale);
        self.battle.as_mut()?.scatter_sale_crew(id, source);
        Some(id)
    }

    fn complete_sale(&mut self, id: u32, order: SaleOrder) -> Result<(), &'static str> {
        let b = self.battle.as_mut().unwrap();
        if order != SaleOrder::Player {
            let mission = self.mission.as_mut().ok_or("invalid_request")?;
            super::effects::finish_sale(
                b,
                self.rules.as_ref(),
                &mut self.unit_meta,
                mission,
                &[id],
            );
            return Ok(());
        }
        let rules = self.rules.as_ref().unwrap();
        let t = techno_for(&self.unit_meta, rules, id).ok_or("invalid_target")?;
        let (wall, insignificant, announce) =
            (t.wall, t.insignificant, t.undeploys_into.is_empty());
        self.factory.sell(b, rules, &mut self.unit_meta, id)?;
        b.record_campaign_event(CampaignEvent::Sold { id });
        if let Some(m) = self.mission.as_mut() {
            m.forget_sale(id);
        }
        self.settlement
            .note_destroy_building(false, false, wall, insignificant, false);
        if announce {
            self.sale_cues.push(SaleCue::Completed {
                tick: b.tick_count(),
            });
        }
        Ok(())
    }
}
