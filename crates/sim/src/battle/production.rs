//! Player production, economy, repair, stop, and light enemy reinforce logic.
//! Parent `Battle` owns registration (`production` field) and calls [`Battle::production_tick`].

use crate::economy::ledger::{Entry, Ledger};
use alloc::vec::Vec;

use super::{
    Agent, Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, SIDE_ENEMY, SIDE_PLAYER, Unit,
    default_hp,
};

const INITIAL_CREDITS: u64 = 2000;
const INCOME_INTERVAL: u32 = 60;
const INCOME_AMOUNT: u64 = 100;
const STOCK_CAP: u64 = 500;
const ENEMY_REINFORCE_INTERVAL: u32 = 300;
const STALEMATE_LIMIT: u32 = 90;

#[derive(Clone, Copy)]
enum Interior {
    Barracks(u32),
    Selling(u32),
}

/// Per-battle production / economy state. Absent until [`Battle::enable_production`].
pub(super) struct Production {
    stock_mode: bool,
    /// Warehouse credits in stock mode (capped). Spend hits stock before ledger balance.
    stock: u64,
    ledger: Ledger,
    /// Paid repairs visit living buildings in stable id order when funds are scarce.
    repairs: Vec<u32>,
    queue: Vec<u8>,
    remaining: u32,
    next_id: u32,
    income_counter: u32,
    enemy_counter: u32,
    stalemate_counter: u32,
    /// After [`Battle::set_economy`]: no timed income, auto reinforce, or stalemate break.
    economy_locked: bool,
}

impl Production {
    fn new(stock_mode: bool, next_id: u32) -> Self {
        Self {
            stock_mode,
            stock: 0,
            ledger: Ledger {
                balance: INITIAL_CREDITS,
                production: 0,
                repairs: 0,
                refunded: 0,
            },
            repairs: Vec::new(),
            queue: Vec::new(),
            remaining: 0,
            next_id,
            income_counter: 0,
            enemy_counter: 0,
            stalemate_counter: 0,
            economy_locked: false,
        }
    }

    fn available(&self) -> u64 {
        if self.stock_mode {
            self.ledger.balance.saturating_add(self.stock)
        } else {
            self.ledger.balance
        }
    }

    fn grant_income(&mut self, amount: u64) {
        if amount == 0 {
            return;
        }
        if self.stock_mode {
            let room = STOCK_CAP.saturating_sub(self.stock);
            let to_stock = amount.min(room);
            self.stock = self.stock.saturating_add(to_stock);
            let rest = amount - to_stock;
            if rest > 0 {
                self.ledger.balance = self.ledger.balance.saturating_add(rest);
            }
        } else {
            self.ledger.balance = self.ledger.balance.saturating_add(amount);
        }
    }

    /// Pay `amount` for production. Stock mode drains warehouse first, then ledger.
    fn pay_produce(&mut self, amount: u64) -> bool {
        if self.available() < amount {
            return false;
        }
        if self.stock_mode && self.stock > 0 {
            let take = self.stock.min(amount);
            self.stock -= take;
            self.ledger.balance = self.ledger.balance.saturating_add(take);
        }
        self.ledger.apply(Entry::Produce(amount))
    }

    /// Pay `amount` for repair with the same stock-first rule.
    fn pay_repair(&mut self, amount: u64) -> bool {
        if self.available() < amount {
            return false;
        }
        if self.stock_mode && self.stock > 0 {
            let take = self.stock.min(amount);
            self.stock -= take;
            self.ledger.balance = self.ledger.balance.saturating_add(take);
        }
        self.ledger.apply(Entry::Repair(amount))
    }

    fn refund(&mut self, amount: u64) {
        let _ = self.ledger.apply(Entry::Refund(amount));
    }

    fn refund_queue(&mut self) {
        while let Some(kind) = self.queue.pop() {
            if let Some(cost) = kind_cost(kind) {
                self.refund(cost);
            }
        }
        self.remaining = 0;
    }
}

fn kind_cost(kind: u8) -> Option<u64> {
    match kind {
        KIND_INFANTRY => Some(100),
        KIND_TANK => Some(500),
        _ => None,
    }
}

fn kind_build_time(kind: u8) -> Option<u32> {
    match kind {
        KIND_INFANTRY => Some(45),
        KIND_TANK => Some(105),
        _ => None,
    }
}

fn agent_with_mobility(mode: u8) -> Agent {
    let mut a = super::idle_agent();
    a.mobility = mode;
    a
}

impl Battle {
    /// Enable production/economy for this battle. `stock` selects stock-resources income rules.
    pub fn enable_production(&mut self, stock: bool) {
        let next_id = self
            .units
            .iter()
            .map(|u| u.id)
            .chain(self.passengers().map(|(_, u)| u.id))
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.production = Some(Production::new(stock, next_id));
    }

    /// Script the economy: set ledger credits and disable timed income, auto reinforce,
    /// and stalemate break. Without this call, classic production timers stay active.
    /// Ensures a production ledger exists; `credits()` reflects the real available balance.
    pub fn set_economy(&mut self, credits: u32) {
        if self.production.is_none() {
            self.enable_production(false);
        }
        let p = self.production.as_mut().unwrap();
        p.economy_locked = true;
        p.stock = 0;
        p.ledger.balance = u64::from(credits);
        p.income_counter = 0;
        p.enemy_counter = 0;
        p.stalemate_counter = 0;
    }

    /// Spend from the production ledger (stock-first when stock mode). `amount == 0` succeeds.
    pub fn spend(&mut self, amount: u32) -> bool {
        let Some(p) = self.production.as_mut() else {
            return false;
        };
        if amount == 0 {
            return true;
        }
        p.pay_produce(u64::from(amount))
    }

    /// Grant credits through the production ledger / stock income path.
    pub fn grant(&mut self, amount: u32) {
        let Some(p) = self.production.as_mut() else {
            return;
        };
        p.grant_income(u64::from(amount));
    }

    /// One production/economy step. Parent calls this after `cull_dead`, before `refresh_winner`.
    pub(super) fn production_tick(&mut self) {
        if self.production.is_none() {
            return;
        }
        self.refund_if_player_base_lost();
        self.tick_income();
        self.tick_player_queue();
        self.tick_enemy_reinforce();
        self.tick_stalemate_break();
    }

    /// Insert a scripted reinforcement near `unit`'s requested cell (land mobility).
    /// Requires a living unit with a fresh id strictly above the current max id.
    /// Finds an unoccupied legal cell nearby; never displaces occupants.
    /// Updates agents, occupancy, and production `next_id` when present.
    pub fn reinforce(&mut self, unit: Unit) -> bool {
        self.reinforce_as(unit, super::MOBILITY_LAND)
    }

    /// Like [`Battle::reinforce`] but places with the given mobility mode (0–3).
    pub fn reinforce_as(&mut self, unit: Unit, mode: u8) -> bool {
        self.place_arrival(unit, mode, None, None)
    }

    /// A launched aircraft enters the column above the ship. An earlier
    /// aircraft may still occupy that column at a different altitude.
    pub fn place_deck_flight(&mut self, unit: Unit, host: u32) -> bool {
        self.place_arrival(unit, super::MOBILITY_FLY, None, Some(host))
    }

    /// Transport creation precedes selecting a map entrance.
    pub fn allocate_unit_report(&mut self) -> u16 {
        if self.campaign {
            self.scenario_rng.next_u32() as u16
        } else {
            0
        }
    }

    pub fn board_airlift(&mut self, count: u32) -> crate::time::BoardingReports {
        if self.campaign {
            self.scenario_rng.board(count)
        } else {
            Default::default()
        }
    }

    pub fn place_airlift(&mut self, unit: Unit, report: u16) -> bool {
        self.place_arrival(unit, super::MOBILITY_FLY, Some(report), None)
    }

    fn place_arrival(
        &mut self,
        mut unit: Unit,
        mode: u8,
        report: Option<u16>,
        deck: Option<u32>,
    ) -> bool {
        if mode > super::MOBILITY_AMPHIBIOUS {
            return false;
        }
        // Id 0 is reserved for unsourced destroy / script kill provenance.
        if unit.id == 0 || unit.hp <= 0 {
            return false;
        }
        if !self.can_append_unit_id(unit.id) {
            return false;
        }
        if unit.x == i32::MIN || unit.y == i32::MIN || unit.x == i32::MAX || unit.y == i32::MAX {
            return false;
        }
        // Occupancy is kept in sync across ticks/inserts; rebuild only if dirty.
        self.ensure_occupancy();
        let mut agent = agent_with_mobility(mode);
        let (x, y) = if let Some(id) = deck {
            let Some(i) = self.index_of(id) else {
                return false;
            };
            let ship = self.units[i];
            let column = Self::deck_cell(self.object_center_256(i));
            if ship.hp <= 0
                || ship.side != unit.side
                || unit.kind == KIND_BASE
                || !self.terrain_passable(column.0, column.1, mode)
            {
                return false;
            }
            agent.motion.air_height = super::airfield::CLIMB;
            column
        } else {
            let Some(at) = self.first_free_spiral_open_for(unit.x, unit.y, mode) else {
                return false;
            };
            at
        };
        unit.x = x;
        unit.y = y;
        let id = unit.id;
        let pos = self.units.partition_point(|u| u.id < id);
        self.units.insert(pos, unit);
        self.agents.insert(pos, agent);
        self.note_spawned_id(id);
        self.occ_note_insert(pos, x, y);
        let _ = self.register_arrival(id, report);
        true
    }

    /// Warm occupancy then report whether `(x,y)` is terrain-passable and layer-free for `mode`.
    /// Shared by FreeUnit ring probes; does not spiral or mutate units.
    pub fn spawn_cell_open(&mut self, x: i32, y: i32, mode: u8) -> bool {
        if mode > super::MOBILITY_AMPHIBIOUS {
            return false;
        }
        self.ensure_occupancy();
        self.spawn_cell_open_ready(x, y, mode)
    }

    /// Same legality as [`Battle::spawn_cell_open`] after occupancy is already warm.
    pub fn spawn_cell_open_ready(&self, x: i32, y: i32, mode: u8) -> bool {
        if mode > super::MOBILITY_AMPHIBIOUS {
            return false;
        }
        if !self.terrain_passable(x, y, mode) {
            return false;
        }
        match self.cell_index(x, y) {
            Some(i) => self.layer_mark(i, mode) == 0,
            None => false,
        }
    }

    /// Place `unit` exactly at its `(x,y)` when open for `mode`. No spiral search.
    /// Same id / cap / bounds gates as [`Battle::reinforce_as`]; leaves reinforce defaults alone.
    pub fn reinforce_exact(&mut self, unit: Unit, mode: u8) -> bool {
        self.reinforce_at(unit, mode, None, None)
    }

    /// Birth from a completed MakeInfantry animation. Resolve the original
    /// deck and its current infantry slots again. A blocked animation must
    /// never spiral to an unrelated cell or displace a new occupant.
    pub fn spawn_mutant(&mut self, unit: Unit, mode: u8, slot: u8, bridge: bool) -> bool {
        self.spawn_foot_at(unit, mode, slot, bridge, None)
    }

    pub(super) fn spawn_foot_at(
        &mut self,
        unit: Unit,
        mode: u8,
        slot: u8,
        bridge: bool,
        report: Option<u16>,
    ) -> bool {
        let Unit { id, x, y, .. } = unit;
        if id == 0
            || unit.hp <= 0
            || unit.kind != KIND_INFANTRY
            || !matches!(mode, super::MOBILITY_LAND | super::MOBILITY_AMPHIBIOUS)
            || self.units.last().is_some_and(|last| last.id >= id)
            || self.passengers().any(|(_, u)| u.id >= id)
        {
            return false;
        }
        let Some(cell) = self.cell_index(x, y) else {
            return false;
        };
        if bridge {
            if !self
                .terrain_grid()
                .is_some_and(|g| g.cells()[cell].has_bridge())
                || !self.deck_allowed(cell, mode)
            {
                return false;
            }
        } else if !self.terrain_passable_at(cell, mode) {
            return false;
        }
        self.ensure_occupancy();
        let upper = bridge && self.high_deck_at(cell);
        let mark = self.deck_mark(cell, upper);
        if mark != 0 && !self.mark_is_living_infantry(mark) {
            return false;
        }
        if upper {
            if self
                .deck_traffic
                .get(&cell)
                .is_some_and(|d| d.slots.pick_ground(slot, None).is_none())
            {
                return false;
            }
        } else if self.occ_covered.contains_key(&cell) || !self.infantry_sub_free_at(x, y) {
            return false;
        }
        let pos = self.units.len();
        self.units.push(unit);
        self.agents.push(agent_with_mobility(mode));
        self.note_spawned_id(id);
        if upper {
            self.deck_traffic.entry(cell).or_default().id = id;
            self.on_unit_row_insert(pos);
        } else {
            self.occ_note_insert(pos, x, y);
        }
        self.write_bridge_flag(pos, bridge);
        self.infantry_claim_at(id, x, y, Some(slot));
        self.register_arrival(id, report)
    }

    /// Unload once at the actual door position. A walking passenger keeps
    /// its infantry slot and activation serial during the entire descent.
    pub fn release_paratrooper(
        &mut self,
        unit: Unit,
        mode: u8,
        spot: u8,
        height: u32,
        tracked: bool,
        reports: &mut crate::time::BoardingReports,
    ) -> Option<u64> {
        if !self.cell_playable(unit.x, unit.y) {
            return None;
        }
        let placed = match unit.kind {
            KIND_INFANTRY if spot <= 4 => self.spawn_foot_at(unit, mode, spot, false, Some(0)),
            // A vehicle occupies a whole cell and cannot claim a foot slot.
            KIND_TANK if matches!(mode, super::MOBILITY_LAND | super::MOBILITY_AMPHIBIOUS) => {
                self.reinforce_at(unit, mode, None, Some(0))
            }
            _ => false,
        };
        if !placed {
            return None;
        }
        let a = self.agents.last_mut()?;
        a.report_variant = reports.disembark().unwrap_or_default();
        a.motion.descent = Some(if tracked && height >= super::AIR_TARGET_HEIGHT {
            super::motion::Descent::Tracked
        } else {
            super::motion::Descent::Cell
        });
        a.motion.air_height = height;
        Some(a.activation)
    }

    /// The transport no longer owns the passenger. A casualty terminates
    /// its canopy without creating a replacement on the scheduled landing.
    /// Return true only while this same living unit is still descending.
    pub fn advance_paratrooper(&mut self, id: u32, altitude: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 || !self.parachuting_at(i) {
            return false;
        }
        let a = &mut self.agents[i];
        a.motion.air_height = altitude;
        if altitude != 0 {
            return true;
        }
        a.motion.descent = None;
        if let Some(rate) = self.infantry_guard_ticks {
            a.ground_guard = Some(super::targeting::GroundGuard::new(rate));
            a.scan.visit = self.tick.saturating_add(1);
        }
        self.finish_deploy_landing(i);
        let Unit { x, y, .. } = self.units[i];
        self.record_campaign_event(super::CampaignEvent::Touchdown { id, x, y });
        false
    }

    #[inline]
    pub fn parachuting_at(&self, index: usize) -> bool {
        self.agents
            .get(index)
            .is_some_and(|a| a.motion.descent.is_some())
    }

    /// A freshly trained infantryman may take the doorway cell of its own producer.
    /// The first ordinary movement step restores the structure's occupancy.
    pub fn spawn_barracks_infantry(
        &mut self,
        unit: Unit,
        mode: u8,
        producer: u32,
        spot: u8,
    ) -> bool {
        let Unit { id, x, y, .. } = unit;
        if !self.reinforce_at(unit, mode, Some(Interior::Barracks(producer)), None) {
            return false;
        }
        self.infantry_release_at(id, x, y);
        self.infantry_claim_at(id, x, y, Some(spot)).is_some()
    }

    /// A recruit counts toward its task force as soon as it is produced.
    /// The team can take command only after the factory releases it.
    pub fn awaiting_factory_exit(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|i| self.in_factory_exit(i))
    }

    pub(super) fn in_factory_exit(&self, i: usize) -> bool {
        let u = self.units[i];
        let a = &self.agents[i];
        if u.kind != KIND_INFANTRY || a.mobility == super::MOBILITY_FLY {
            return self.factory_delivering(i);
        }
        // Walking reserves the exterior spot at the start of the stride.
        // Its origin remains the doorway until the body reaches that spot.
        let leaving = a.move_cooldown != 0 && self.is_walking_infantry(i);
        let (x, y) = if leaving {
            (i32::from(a.motion.from_x), i32::from(a.motion.from_y))
        } else {
            (u.x, u.y)
        };
        let Some(cell) = self.cell_index(x, y) else {
            return false;
        };
        let mark = self
            .occ_covered
            .get(&cell)
            .copied()
            .unwrap_or_else(|| self.layer_mark(cell, a.mobility));
        mark.checked_sub(1)
            .and_then(|n| self.units.get(n as usize))
            .is_some_and(|base| base.kind == KIND_BASE && base.hp > 0 && base.side == u.side)
    }

    /// Crew leave from a cell inside the sold structure. They occupy a real
    /// infantry slot and walk out, leaving the building's reservation intact.
    pub fn spawn_sale_crew(&mut self, mut unit: Unit, mode: u8, source: u32) -> bool {
        let Some(site) = self.index_of(source) else {
            return false;
        };
        if !self.building_up(site) || self.units[site].side != unit.side {
            return false;
        }
        let (w, h) = self.structure_size(source).unwrap_or((1, 1));
        let berth = self.has_refinery_dock(source);
        let cells = (w * h) as u32 - u32::from(berth);
        if cells == 0 {
            return false;
        }
        let mut chosen = self.scenario_rng.range(0..=cells - 1) as i32;
        if berth && chosen >= (h / 2) * w + w - 1 {
            chosen += 1;
        }
        unit.x = self.units[site].x + chosen % w;
        unit.y = self.units[site].y + chosen / w;
        self.reinforce_at(unit, mode, Some(Interior::Selling(source)), None)
    }

    /// Exclude the collapsing foundation even if culling already freed it.
    pub(super) fn scatter_survivor(
        &mut self,
        ui: usize,
        draw: u8,
        (left, top, w, h): (i32, i32, i32, i32),
    ) {
        use super::infantry_scatter::Scatter;
        let order = self.scatter_with_roll(ui, draw, |_, x, y| {
            x >= left && x < left + w && y >= top && y < top + h
        });
        if let Some(Scatter::Nearby(x, y) | Scatter::Move(x, y)) = order {
            self.agents[ui].order = Order::Move { x, y };
        }
    }

    pub fn scatter_sale_crew(&mut self, id: u32, source: u32) {
        use super::infantry_scatter::Scatter;
        let (Some(ui), Some(site)) = (self.index_of(id), self.index_of(source)) else {
            return;
        };
        if let Some(Scatter::Nearby(x, y) | Scatter::Move(x, y)) =
            self.undirected_scatter(ui, Some(site))
        {
            self.agents[ui].order = Order::Move { x, y };
        }
    }

    fn reinforce_at(
        &mut self,
        unit: Unit,
        mode: u8,
        producer: Option<Interior>,
        report: Option<u16>,
    ) -> bool {
        if mode > super::MOBILITY_AMPHIBIOUS {
            return false;
        }
        if unit.id == 0 || unit.hp <= 0 {
            return false;
        }
        if !self.can_append_unit_id(unit.id) {
            return false;
        }
        if unit.x == i32::MIN || unit.y == i32::MIN || unit.x == i32::MAX || unit.y == i32::MAX {
            return false;
        }
        self.ensure_occupancy();
        let mut stack_over_building = false;
        if let Some(origin) = producer {
            let factory = match origin {
                Interior::Barracks(id) | Interior::Selling(id) => id,
            };
            let Some(pi) = self.index_of(factory) else {
                return false;
            };
            let Some(c) = self.cell_index(unit.x, unit.y) else {
                return false;
            };
            let base = self.units[pi];
            if unit.kind != KIND_INFANTRY
                || mode == super::MOBILITY_FLY
                || base.side != unit.side
                || base.hp <= 0
                || base.kind != KIND_BASE
                || self.building_up(pi) != matches!(origin, Interior::Selling(_))
            {
                return false;
            }
            let foundation = (pi + 1) as u32;
            let top = self.layer_mark(c, mode);
            if top == foundation && !self.occ_covered.contains_key(&c) {
                stack_over_building = true;
            } else if !matches!(origin, Interior::Selling(_))
                || self.occ_covered.get(&c).copied() != Some(foundation)
                || !self.mark_is_living_infantry(top)
                || self.units[(top - 1) as usize].side != unit.side
                || !self.infantry_sub_free_at(unit.x, unit.y)
            {
                return false;
            }
            // Multiple survivors may pick this cell. Only the first covers
            // the building. The others share the ordinary infantry slots.
        } else if !self.spawn_cell_open_ready(unit.x, unit.y, mode) {
            return false;
        }
        let id = unit.id;
        let x = unit.x;
        let y = unit.y;
        let pos = self.units.partition_point(|u| u.id < id);
        self.units.insert(pos, unit);
        self.agents.insert(pos, agent_with_mobility(mode));
        self.note_spawned_id(id);
        if stack_over_building {
            self.occ_note_insert_stacked(pos, x, y);
        } else {
            self.occ_note_insert(pos, x, y);
        }
        let _ = self.register_arrival(id, report);
        true
    }

    pub fn credits(&self) -> u32 {
        let Some(p) = self.production.as_ref() else {
            return 0;
        };
        u32::try_from(p.available()).unwrap_or(u32::MAX)
    }

    pub fn queue(&self) -> &[u8] {
        self.production
            .as_ref()
            .map(|p| p.queue.as_slice())
            .unwrap_or(&[])
    }

    pub fn remaining(&self) -> u32 {
        self.production.as_ref().map(|p| p.remaining).unwrap_or(0)
    }

    /// Stock-resources economy flag passed to [`Battle::enable_production`].
    pub fn stock(&self) -> bool {
        self.production
            .as_ref()
            .map(|p| p.stock_mode)
            .unwrap_or(false)
    }

    pub fn produce(&mut self, kind: u8) -> Result<(), &'static str> {
        if self.production.is_none() {
            return Err("disabled");
        }
        if self.winner.is_some() {
            return Err("finished");
        }
        let cost = kind_cost(kind).ok_or("invalid_kind")?;
        let build = kind_build_time(kind).ok_or("invalid_kind")?;
        if !self.has_living_base(SIDE_PLAYER) {
            return Err("no_base");
        }
        let p = self.production.as_ref().unwrap();
        if p.available() < cost {
            return Err("no_credits");
        }
        let p = self.production.as_mut().unwrap();
        if !p.pay_produce(cost) {
            return Err("no_credits");
        }
        let was_empty = p.queue.is_empty();
        p.queue.push(kind);
        if was_empty {
            p.remaining = build;
        }
        Ok(())
    }

    pub fn cancel(&mut self) -> Result<(), &'static str> {
        if self.production.is_none() {
            return Err("disabled");
        }
        if self.winner.is_some() {
            return Err("finished");
        }
        let p = self.production.as_mut().unwrap();
        let Some(kind) = p.queue.pop() else {
            return Err("empty_queue");
        };
        if let Some(cost) = kind_cost(kind) {
            p.refund(cost);
        }
        // Tail cancel only; head timer unchanged when other items remain.
        if p.queue.is_empty() {
            p.remaining = 0;
        }
        Ok(())
    }

    fn repair_site(&self, id: u32) -> Result<(usize, i32), &'static str> {
        let i = self.index_of(id).ok_or("invalid_target")?;
        let unit = self.units[i];
        if unit.side != SIDE_PLAYER || unit.kind != KIND_BASE || unit.hp <= 0 {
            return Err("invalid_target");
        }
        if self.agents[i].quarters.as_ref().is_some_and(|q| {
            !q.repairable
                || !q.click_repairable
                || (q.undeploys_to_vehicle && self.structure_size(id) == Some((1, 1)))
        }) {
            return Err("invalid_request");
        }
        let max = self.unit_max_hp(i);
        if unit.hp >= max {
            return Err("full_health");
        }
        Ok((i, max))
    }

    fn check_repair(&self, id: u32) -> Result<(), &'static str> {
        if self.production.is_none() {
            return Err("disabled");
        }
        if self.winner.is_some() {
            return Err("finished");
        }
        self.repair_site(id)?;
        let rules = self.abilities.globals.repair;
        if rules.repair_step == 0 || rules.self_heal_period == 0 {
            return Err("disabled");
        }
        Ok(())
    }

    pub fn can_repair_structure(&self, id: u32) -> bool {
        self.check_repair(id).is_ok()
    }

    pub fn repairing_structure(&self, id: u32) -> bool {
        self.production
            .as_ref()
            .is_some_and(|p| p.repairs.binary_search(&id).is_ok())
            && self.can_repair_structure(id)
    }

    /// Local clicks toggle. Explicit orders may be replayed without toggling twice.
    pub fn repair(&mut self, id: u32) -> Result<(), &'static str> {
        self.check_repair(id)?;
        let repairs = &mut self.production.as_mut().unwrap().repairs;
        match repairs.binary_search(&id) {
            Ok(i) => {
                repairs.remove(i);
            }
            Err(i) => repairs.insert(i, id),
        }
        Ok(())
    }

    pub fn set_auto_repair(&mut self, id: u32, enabled: bool) -> bool {
        if enabled && !self.can_repair_structure(id) {
            return false;
        }
        let Some(p) = self.production.as_mut() else {
            return false;
        };
        match p.repairs.binary_search(&id) {
            Ok(i) if !enabled => {
                p.repairs.remove(i);
            }
            Err(i) if enabled => p.repairs.insert(i, id),
            _ => {}
        }
        true
    }

    pub(super) fn tick_building_repairs(&mut self) {
        let Some(p) = self.production.as_mut() else {
            return;
        };
        if p.repairs.is_empty() {
            return;
        }
        let mut repairs = core::mem::take(&mut p.repairs);
        let rules = self.abilities.globals.repair;
        let due = rules.self_heal_due(self.tick);
        repairs.retain(|&id| {
            let Ok((i, max)) = self.repair_site(id) else {
                return false;
            };
            if rules.repair_step == 0 || rules.self_heal_period == 0 {
                return false;
            }
            if !due || self.is_warped(id) {
                return true;
            }
            // Round the step count and the base cost per step before applying
            // the percentage. Even the final partial step costs a full quote.
            let steps = (max as u32 / u32::from(rules.repair_step)).max(1);
            let share = self.abilities.rows[i].veteran.cost / steps;
            let price = (u64::from(share) * u64::from(rules.repair_percent_1000) / 1000).max(1);
            if !self.production.as_mut().unwrap().pay_repair(price) {
                return false;
            }
            let hp = &mut self.units[i].hp;
            *hp = hp.saturating_add(i32::from(rules.repair_step)).min(max);
            *hp < max
        });
        self.production.as_mut().unwrap().repairs = repairs;
    }

    /// Clear orders on living player units. Works even when production is disabled.
    ///
    /// Does not cancel an in-progress war-factory lane delivery: that state lives on
    /// `factory_exits` / `Agent::factory_producer` until the door stride finishes.
    pub fn stop(&mut self, ids: &[u32]) {
        if self.winner.is_some() {
            return;
        }
        self.order_ids.clear();
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                if self.player_controls_at(i)
                    && !self.leaving_producer(id)
                    && !self.unloading_on_ground(id)
                {
                    self.order_ids.push(id);
                }
            }
        }
        if self.order_ids.is_empty() {
            return;
        }
        self.reset_order_context(true);
        self.cancel_engineer_for_orders();
        // Index loop: extract id first so clear_maneuver does not fight order_ids borrow.
        let n = self.order_ids.len();
        for k in 0..n {
            let id = self.order_ids[k];
            self.drain_stop(id);
            if let Some(i) = self.index_of(id) {
                self.agents[i].order = Order::Idle;
                self.agents[i].retaliate = false;
                // Stop clears navigation. While parachuting, an assigned stance
                // survives until touchdown unless replaced by a new destination.
                if !self.parachuting_at(i) {
                    self.cancel_deploy_landing(i);
                }
                self.clear_maneuver(i);
            }
        }
    }

    /// Advance production `next_id` after an exact factory exit spawn (no spiral).
    pub(super) fn note_spawned_id(&mut self, id: u32) {
        if let Some(p) = self.production.as_mut() {
            if p.next_id <= id {
                p.next_id = id.saturating_add(1);
            }
        }
    }

    fn has_living_base(&self, side: u8) -> bool {
        self.units
            .iter()
            .any(|u| u.side == side && u.kind == KIND_BASE && u.hp > 0)
    }

    fn living_base_cell(&self, side: u8) -> Option<(i32, i32)> {
        self.units
            .iter()
            .find(|u| u.side == side && u.kind == KIND_BASE && u.hp > 0)
            .map(|u| (u.x, u.y))
    }

    fn only_bases_alive(&self) -> bool {
        let mut any = false;
        for u in &self.units {
            if u.hp <= 0 {
                continue;
            }
            any = true;
            if u.kind != KIND_BASE {
                return false;
            }
        }
        any && self.has_living_base(SIDE_PLAYER) && self.has_living_base(SIDE_ENEMY)
    }

    #[cfg(test)]
    fn enemy_mobile_count(&self) -> usize {
        self.units
            .iter()
            .filter(|u| u.side == SIDE_ENEMY && u.hp > 0 && u.kind != KIND_BASE)
            .count()
    }

    fn refund_if_player_base_lost(&mut self) {
        if self.has_living_base(SIDE_PLAYER) {
            return;
        }
        if let Some(p) = self.production.as_mut() {
            if !p.queue.is_empty() {
                p.refund_queue();
            }
        }
    }

    fn tick_income(&mut self) {
        // Campaign funds are scripted; no periodic passive income.
        if self.campaign {
            return;
        }
        let Some(p) = self.production.as_mut() else {
            return;
        };
        if p.economy_locked {
            return;
        }
        p.income_counter = p.income_counter.saturating_add(1);
        if p.income_counter >= INCOME_INTERVAL {
            p.income_counter = 0;
            p.grant_income(INCOME_AMOUNT);
        }
    }

    fn tick_player_queue(&mut self) {
        if !self.has_living_base(SIDE_PLAYER) {
            return;
        }
        let (kind, ready) = {
            let Some(p) = self.production.as_mut() else {
                return;
            };
            if p.queue.is_empty() {
                return;
            }
            if p.remaining > 0 {
                p.remaining -= 1;
            }
            let kind = p.queue[0];
            (kind, p.remaining == 0)
        };
        if !ready {
            return;
        }
        if !self.try_spawn_unit(SIDE_PLAYER, kind, Order::Idle) {
            // Keep the head order while egress is blocked.
            return;
        }
        let Some(p) = self.production.as_mut() else {
            return;
        };
        p.queue.remove(0);
        if let Some(&next) = p.queue.first() {
            p.remaining = kind_build_time(next).unwrap_or(0);
        } else {
            p.remaining = 0;
        }
    }

    fn tick_enemy_reinforce(&mut self) {
        // Campaign troops come only from scripted reinforce / story triggers.
        if self.campaign {
            return;
        }
        if !self.has_living_base(SIDE_ENEMY) {
            return;
        }
        if self.winner.is_some() {
            return;
        }
        {
            let Some(p) = self.production.as_mut() else {
                return;
            };
            if p.economy_locked {
                return;
            }
            p.enemy_counter = p.enemy_counter.saturating_add(1);
            if p.enemy_counter < ENEMY_REINFORCE_INTERVAL {
                return;
            }
            p.enemy_counter = 0;
        }
        let _ = self.try_spawn_unit(SIDE_ENEMY, KIND_INFANTRY, Order::Idle);
    }

    fn tick_stalemate_break(&mut self) {
        if self.campaign {
            return;
        }
        if self.winner.is_some() {
            return;
        }
        let stalemate = self.only_bases_alive();
        {
            let Some(p) = self.production.as_mut() else {
                return;
            };
            if p.economy_locked {
                return;
            }
            if !stalemate {
                p.stalemate_counter = 0;
                return;
            }
            p.stalemate_counter = p.stalemate_counter.saturating_add(1);
            if p.stalemate_counter < STALEMATE_LIMIT {
                return;
            }
            p.stalemate_counter = 0;
        }
        let target = self
            .units
            .iter()
            .find(|u| u.side == SIDE_PLAYER && u.kind == KIND_BASE && u.hp > 0)
            .map(|u| u.id);
        let order = match target {
            Some(id) => Order::Attack { target: id },
            None => Order::Idle,
        };
        let _ = self.try_spawn_unit(SIDE_ENEMY, KIND_TANK, order);
    }

    fn try_spawn_unit(&mut self, side: u8, kind: u8, order: Order) -> bool {
        let Some((bx, by)) = self.living_base_cell(side) else {
            return false;
        };
        self.ensure_occupancy();
        // Occupancy already marks the base cell; spiral skips it without cloning the map.
        let Some((x, y)) = self.first_free_spiral_open(bx, by) else {
            return false;
        };
        self.insert_spawned(side, kind, x, y, order)
    }

    fn insert_spawned(&mut self, side: u8, kind: u8, x: i32, y: i32, order: Order) -> bool {
        let id = {
            let Some(p) = self.production.as_mut() else {
                return false;
            };
            // Never mint the unsourced-attacker sentinel as a living unit id.
            let id = if p.next_id == 0 { 1 } else { p.next_id };
            p.next_id = id.saturating_add(1);
            id
        };
        let unit = Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        };
        let mut agent = super::idle_agent();
        agent.order = order;
        let pos = self.units.partition_point(|u| u.id < id);
        self.units.insert(pos, unit);
        self.agents.insert(pos, agent);
        self.occ_note_insert(pos, x, y);
        let _ = self.register_spawned_unit(id);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn duel_bases() -> Battle {
        let w = 8;
        let h = 8;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 6, 6),
            ],
            open_map(w, h),
        );
        b.enable_production(false);
        b
    }

    #[test]
    fn sale_crew_share_the_site_and_scatter_without_replacing_the_foundation() {
        let mut b = duel_bases();
        let mode = super::super::MOBILITY_LAND;
        let crew = |id| u(id, SIDE_PLAYER, KIND_INFANTRY, 0, 0);
        assert!(!b.spawn_sale_crew(crew(3), mode, 1));
        assert!(b.begin_buildup_for(1, 48));
        let cell = b.cell_index(1, 1).unwrap();
        for id in 3..=4 {
            assert!(b.spawn_sale_crew(crew(id), mode, 1));
            let u = b.units[b.index_of(id).unwrap()];
            assert_eq!((u.x, u.y), (1, 1));
            assert_eq!(b.occ_covered.get(&cell), Some(&1));
        }
        assert_ne!(b.unit_sub_cell(3), b.unit_sub_cell(4));
        b.scatter_sale_crew(3, 1);
        assert!(!b.order_idle(3));
        assert!(!b.spawn_cell_open(1, 1, mode));
    }

    #[test]
    fn enable_starts_with_credits_and_empty_queue() {
        let b = duel_bases();
        assert_eq!(b.credits(), 2000);
        assert!(b.queue().is_empty());
        assert_eq!(b.remaining(), 0);
    }

    #[test]
    fn produce_infantry_charges_and_completes() {
        let mut b = duel_bases();
        assert_eq!(b.produce(KIND_INFANTRY), Ok(()));
        assert_eq!(b.credits(), 1900);
        assert_eq!(b.queue(), &[KIND_INFANTRY]);
        assert_eq!(b.remaining(), 45);
        for _ in 0..45 {
            b.production_tick();
        }
        assert!(b.queue().is_empty());
        assert_eq!(b.remaining(), 0);
        let spawned = b.units().iter().find(|u| u.id == 3).unwrap();
        assert_eq!(spawned.side, SIDE_PLAYER);
        assert_eq!(spawned.kind, KIND_INFANTRY);
        assert!(b.units().windows(2).all(|w| w[0].id < w[1].id));
    }

    #[test]
    fn produce_tank_costs_and_build_time() {
        let mut b = duel_bases();
        assert_eq!(b.produce(KIND_TANK), Ok(()));
        assert_eq!(b.credits(), 1500);
        assert_eq!(b.remaining(), 105);
        assert_eq!(b.produce(KIND_BASE), Err("invalid_kind"));
    }

    #[test]
    fn cancel_refunds_tail_only() {
        let mut b = duel_bases();
        assert_eq!(b.produce(KIND_INFANTRY), Ok(()));
        assert_eq!(b.produce(KIND_TANK), Ok(()));
        assert_eq!(b.credits(), 1400);
        assert_eq!(b.queue(), &[KIND_INFANTRY, KIND_TANK]);
        let rem = b.remaining();
        assert_eq!(b.cancel(), Ok(()));
        assert_eq!(b.queue(), &[KIND_INFANTRY]);
        assert_eq!(b.remaining(), rem);
        assert_eq!(b.credits(), 1900);
        assert_eq!(b.cancel(), Ok(()));
        assert!(b.queue().is_empty());
        assert_eq!(b.remaining(), 0);
        assert_eq!(b.credits(), 2000);
        assert_eq!(b.cancel(), Err("empty_queue"));
    }

    #[test]
    fn funded_queue_and_no_base() {
        let mut b = duel_bases();
        for _ in 0..9 {
            assert_eq!(b.produce(KIND_INFANTRY), Ok(()));
        }
        assert_eq!(b.production.as_ref().unwrap().queue.len(), 9);

        let w = 4;
        let h = 4;
        let mut lone = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 3),
            ],
            open_map(w, h),
        );
        lone.enable_production(false);
        assert_eq!(lone.produce(KIND_INFANTRY), Err("no_base"));
    }

    #[test]
    fn base_loss_refunds_queue() {
        let mut b = duel_bases();
        assert_eq!(b.produce(KIND_TANK), Ok(()));
        assert_eq!(b.credits(), 1500);
        // Destroy player base directly.
        if let Some(i) = b.units.iter().position(|u| u.id == 1) {
            b.units[i].hp = 0;
        }
        b.cull_dead();
        b.production_tick();
        assert!(b.queue().is_empty());
        assert_eq!(b.credits(), 2000);
    }

    #[test]
    fn blocked_egress_keeps_order() {
        let w = 3;
        let h = 3;
        // Every cell blocked except the two base tiles, so player egress cannot place.
        let mut blocked = vec![true; (w * h) as usize];
        blocked[w as usize] = false; // player base
        blocked[(w + 2) as usize] = false; // enemy base
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            blocked,
        );
        b.enable_production(false);
        assert_eq!(b.produce(KIND_INFANTRY), Ok(()));
        for _ in 0..45 {
            b.production_tick();
        }
        assert_eq!(b.queue(), &[KIND_INFANTRY]);
        assert_eq!(b.remaining(), 0);
        assert_eq!(
            b.units().iter().filter(|u| u.side == SIDE_PLAYER).count(),
            1
        );
    }

    #[test]
    fn building_repair_rejects_infantry_and_stop_clears_orders() {
        let mut b = duel_bases();
        // Add a wounded infantry.
        let pos = b.units.partition_point(|u| u.id < 3);
        b.units.insert(
            pos,
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 1,
                hp: 40,
                kind: KIND_INFANTRY,
            },
        );
        b.agents.insert(pos, super::super::idle_agent());
        b.agents[pos].order = Order::Move { x: 5, y: 5 };
        b.rebuild_occupancy();
        // Refresh next_id after manual insert.
        if let Some(p) = b.production.as_mut() {
            p.next_id = 4;
        }

        assert_eq!(b.repair(3), Err("invalid_target"));
        assert_eq!(b.credits(), 2000);
        assert_eq!(b.units[pos].hp, 40);

        b.stop(&[3]);
        let i = b.units.iter().position(|u| u.id == 3).unwrap();
        assert_eq!(b.agents[i].order, Order::Idle);
    }

    #[test]
    fn stock_mode_income_and_spend_order() {
        let mut b = duel_bases();
        b.enable_production(true);
        assert_eq!(b.credits(), 2000);
        // Drain cash via produces so stock receives income alone.
        for _ in 0..20 {
            let _ = b.produce(KIND_INFANTRY);
        }
        // Cancel everything to clear queue without waiting; refund restores balance.
        while b.cancel().is_ok() {}
        // Spend down balance near zero then watch stock fill.
        // Re-enable clean stock scenario:
        b.enable_production(true);
        assert_eq!(b.produce(KIND_TANK), Ok(())); // 1500 left in balance, stock 0
        assert_eq!(b.credits(), 1500);
        for _ in 0..60 {
            b.production_tick();
        }
        // Income 100 went to stock first; credits = balance + stock.
        assert_eq!(b.credits(), 1600);
        let stock = b.production.as_ref().unwrap().stock;
        let balance = b.production.as_ref().unwrap().ledger.balance;
        assert_eq!(stock, 100);
        assert_eq!(balance, 1500);

        // Fill stock to cap then overflow to balance.
        b.enable_production(true);
        for _ in 0..(STOCK_CAP as u32 / INCOME_AMOUNT as u32) {
            for _ in 0..INCOME_INTERVAL {
                b.production_tick();
            }
        }
        assert_eq!(b.production.as_ref().unwrap().stock, STOCK_CAP);
        let credits_at_cap = b.credits();
        for _ in 0..INCOME_INTERVAL {
            b.production_tick();
        }
        assert_eq!(b.production.as_ref().unwrap().stock, STOCK_CAP);
        assert_eq!(b.credits(), credits_at_cap + INCOME_AMOUNT as u32);

        // Payment spends stock before balance.
        b.enable_production(true);
        // Inject stock without touching balance.
        b.production.as_mut().unwrap().stock = 80;
        let bal_before = b.production.as_ref().unwrap().ledger.balance;
        assert_eq!(b.produce(KIND_INFANTRY), Ok(())); // cost 100
        let p = b.production.as_ref().unwrap();
        assert_eq!(p.stock, 0);
        assert_eq!(p.ledger.balance, bal_before - 20);
    }

    #[test]
    fn income_every_sixty_frames_classic() {
        let mut b = duel_bases();
        for _ in 0..59 {
            b.production_tick();
            assert_eq!(b.credits(), 2000);
        }
        b.production_tick();
        assert_eq!(b.credits(), 2100);
    }

    #[test]
    fn stalemate_spawns_enemy_breaker() {
        let mut b = duel_bases();
        for _ in 0..STALEMATE_LIMIT {
            b.production_tick();
        }
        assert!(
            b.units()
                .iter()
                .any(|u| u.side == SIDE_ENEMY && u.kind == KIND_TANK),
            "enemy tank should break base-only stalemate"
        );
    }

    #[test]
    fn reinforcements_continue_while_cells_are_available() {
        let mut b = duel_bases();
        for _ in 0..(ENEMY_REINFORCE_INTERVAL * 20) {
            b.production_tick();
        }
        assert!(b.enemy_mobile_count() > 6);
    }

    #[test]
    fn disabled_without_enable() {
        let w = 4;
        let h = 4;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 3),
            ],
            open_map(w, h),
        );
        assert_eq!(b.credits(), 0);
        assert_eq!(b.produce(KIND_INFANTRY), Err("disabled"));
        assert_eq!(b.cancel(), Err("disabled"));
        assert_eq!(b.repair(1), Err("disabled"));
        b.production_tick(); // no-op
    }

    #[test]
    fn spawn_cell_open_and_reinforce_exact_keep_spiral_defaults() {
        let mut b = duel_bases();
        let land = super::super::MOBILITY_LAND;
        // Bases occupy (1,1) and (6,6); open cell stays exact.
        assert!(b.spawn_cell_open(3, 3, land));
        assert!(!b.spawn_cell_open(1, 1, land), "base cell closed");
        let exact = u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 3);
        assert!(b.reinforce_exact(exact, land));
        let placed = b.units().iter().find(|u| u.id == 3).unwrap();
        assert_eq!((placed.x, placed.y), (3, 3));
        // Occupied request: exact fails; reinforce_as still spirals (default unchanged).
        let blocked = u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 3);
        assert!(!b.reinforce_exact(blocked, land));
        assert!(b.reinforce_as(u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 3), land));
        let shifted = b.units().iter().find(|u| u.id == 4).unwrap();
        assert_ne!(
            (shifted.x, shifted.y),
            (3, 3),
            "spiral path still relocates"
        );
    }

    #[test]
    fn reinforce_places_nearby_rejects_bad_ids_and_bumps_next_id() {
        let mut b = duel_bases();
        let occupied = Unit {
            id: 3,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: default_hp(KIND_INFANTRY),
            kind: KIND_INFANTRY,
        };
        // Base already on (1,1); request same cell — must shift to a free neighbor.
        assert!(b.reinforce(occupied));
        let placed = b.units().iter().find(|u| u.id == 3).unwrap();
        assert_ne!((placed.x, placed.y), (1, 1));
        assert!(b.units().windows(2).all(|w| w[0].id < w[1].id));
        assert_eq!(b.production.as_ref().unwrap().next_id, 4);

        assert!(!b.reinforce(u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 2))); // duplicate
        assert!(!b.reinforce(u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2))); // not > max
        assert!(!b.reinforce(Unit {
            id: 10,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 0,
            kind: KIND_INFANTRY,
        }));
        assert!(b.reinforce(u(10, SIDE_PLAYER, KIND_INFANTRY, 2, 2)));
        assert_eq!(b.production.as_ref().unwrap().next_id, 11);
        // Later produce must not reuse reinforced ids.
        assert_eq!(b.produce(KIND_INFANTRY), Ok(()));
        for _ in 0..45 {
            b.production_tick();
        }
        assert!(b.units().iter().any(|u| u.id == 11));
        assert!(b.units().windows(2).all(|w| w[0].id < w[1].id));
    }

    #[test]
    fn reinforce_fails_when_no_free_cell() {
        let w = 1;
        let h = 1;
        let mut b = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(w, h),
        );
        assert!(!b.reinforce(u(2, SIDE_ENEMY, KIND_INFANTRY, 0, 0)));
        assert_eq!(b.units().len(), 1);
    }

    #[test]
    fn campaign_production_has_no_auto_reinforce_or_extra_grant() {
        let mut b = duel_bases();
        b.set_campaign(true);
        let credits0 = b.credits();
        let n0 = b.units().len();
        for _ in 0..600 {
            b.tick += 1;
            b.production_tick();
        }
        // Campaign: credits frozen for 600 frames; no timed enemy trains.
        assert_eq!(b.credits(), credits0);
        assert_eq!(b.units().len(), n0);
        assert_eq!(b.enemy_mobile_count(), 0);
    }

    fn repair_battle(credits: u32) -> Battle {
        let mut b = duel_bases();
        b.set_economy(credits);
        b.abilities.globals.repair = crate::battle::RepairGlobals {
            self_heal_period: 14,
            repair_step: 8,
            repair_percent_1000: 150,
            ..Default::default()
        };
        b.units[0].hp = 787;
        assert!(b.configure_abilities(
            1,
            crate::battle::UnitAbilityBind {
                cost: 2000,
                purchase: 400,
                ..Default::default()
            }
        ));
        b
    }

    #[test]
    fn building_repair_follows_global_pulses_and_pays_full_price_on_completion() {
        let mut b = repair_battle(20);
        b.tick();
        assert_eq!(b.repair(1), Ok(()));
        assert!(b.repairing_structure(1));
        assert_eq!((b.units[0].hp, b.credits()), (787, 20));
        for _ in 0..13 {
            b.tick();
        }
        assert_eq!((b.units[0].hp, b.credits()), (787, 20));
        b.tick();
        assert_eq!((b.units[0].hp, b.credits()), (795, 17));
        assert!(b.repairing_structure(1));
        for _ in 0..14 {
            b.tick();
        }
        assert_eq!((b.units[0].hp, b.credits()), (800, 14));
        let ledger = &b.production.as_ref().unwrap().ledger;
        assert_eq!((ledger.repairs, ledger.production), (6, 0));
        assert!(!b.repairing_structure(1));
        assert_eq!(b.repair(1), Err("full_health"));
        b.units[0].hp -= 1;
        assert!(!b.repairing_structure(1));
    }

    #[test]
    fn building_repair_stops_on_click_owner_change_or_insufficient_balance() {
        let mut b = repair_battle(2);
        assert_eq!(b.repair(1), Ok(()));
        assert_eq!(b.repair(1), Ok(()));
        assert!(!b.repairing_structure(1));
        assert!(b.set_auto_repair(1, true));
        assert!(b.set_auto_repair(1, true));
        assert!(b.repairing_structure(1));
        b.tick();
        assert!(!b.repairing_structure(1));
        assert_eq!((b.units[0].hp, b.credits()), (787, 2));
        b.grant(30);
        assert!(!b.repairing_structure(1));
        assert!(b.set_auto_repair(1, true));
        b.campaign = true;
        assert_eq!(b.scenario_transfer(&[1], SIDE_ENEMY), [1]);
        assert_eq!(b.scenario_transfer(&[1], SIDE_PLAYER), [1]);
        assert!(!b.repairing_structure(1));
        assert!(b.set_auto_repair(1, true));
        assert!(b.scenario_heal_base(1));
        b.units[0].hp -= 1;
        assert!(!b.repairing_structure(1));
    }

    #[test]
    fn building_repair_accepts_building_up_and_checks_funds_only_on_the_pulse() {
        let mut b = repair_battle(0);
        assert!(b.begin_buildup(1, 30));
        b.detection_set_power(SIDE_PLAYER, false);
        b.set_control_power(false);
        assert_eq!(b.repair(1), Ok(()));
        assert!(b.repairing_structure(1));
        b.tick();
        assert_eq!((b.units[0].hp, b.credits()), (787, 0));
        assert!(!b.repairing_structure(1));
        assert_eq!(b.repair(1), Ok(()));
        b.grant(3);
        for _ in 0..14 {
            b.tick();
        }
        assert!(b.buildup(1).is_some());
        assert_eq!((b.units[0].hp, b.credits()), (795, 0));
        assert!(b.repairing_structure(1));
    }

    #[test]
    fn building_repair_rounds_base_cost_before_percentage_in_stable_order() {
        let mut b = repair_battle(1);
        for id in [2, 1] {
            let i = b.index_of(id).unwrap();
            b.units[i].side = SIDE_PLAYER;
            b.units[i].hp = 100;
            assert!(b.configure_abilities(
                id,
                crate::battle::UnitAbilityBind {
                    cost: 1399,
                    ..Default::default()
                }
            ));
            assert!(b.set_auto_repair(id, true));
        }
        // 1399 / (800 / 8) = 13. Then 15% of 13 costs one credit.
        b.tick = 1;
        b.tick_abilities();
        assert_eq!((b.units[0].hp, b.units[1].hp, b.credits()), (108, 100, 0));
        assert!(b.repairing_structure(1));
        assert!(!b.repairing_structure(2));
    }

    #[test]
    fn reinforcement_above_four_thousand_obeys_occupancy() {
        let units = (0..4096)
            .map(|id| {
                u(
                    id + 1,
                    SIDE_PLAYER,
                    KIND_TANK,
                    (id % 64) as i32,
                    (id / 64) as i32,
                )
            })
            .collect();
        let mut b = Battle::new(65, 64, units, open_map(65, 64));
        assert!(b.reinforce_as(
            u(4097, SIDE_PLAYER, KIND_TANK, 64, 0),
            crate::battle::MOBILITY_LAND
        ));
        assert_eq!(b.units().len(), 4097);
        assert!(!b.reinforce_as(
            u(4097, SIDE_PLAYER, KIND_TANK, 64, 1),
            crate::battle::MOBILITY_LAND
        ));
    }

    #[test]
    fn set_economy_locks_income_reinforce_and_stalemate() {
        let mut b = duel_bases();
        b.set_economy(500);
        assert_eq!(b.credits(), 500);
        let n0 = b.units().len();
        for _ in 0..600 {
            b.production_tick();
        }
        assert_eq!(b.credits(), 500, "no timed income after set_economy");
        assert_eq!(b.units().len(), n0, "no auto reinforce / stalemate spawn");
        assert_eq!(b.enemy_mobile_count(), 0);
    }

    #[test]
    fn set_economy_absent_production_still_exposes_balance() {
        let w = 4;
        let h = 4;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 3),
            ],
            open_map(w, h),
        );
        assert_eq!(b.credits(), 0);
        b.set_economy(1200);
        assert_eq!(b.credits(), 1200);
        assert!(b.spend(200));
        assert_eq!(b.credits(), 1000);
        assert!(!b.spend(5000));
        assert_eq!(b.credits(), 1000);
        b.grant(50);
        assert_eq!(b.credits(), 1050);
        assert!(b.spend(0));
    }

    #[test]
    fn without_set_economy_classic_income_still_runs() {
        let mut b = duel_bases();
        for _ in 0..INCOME_INTERVAL {
            b.production_tick();
        }
        assert_eq!(b.credits(), 2100);
    }

    #[test]
    fn spend_and_grant_require_production() {
        let mut b = Battle::new(
            2,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 1, 1),
            ],
            open_map(2, 2),
        );
        assert!(!b.spend(1));
        b.grant(99);
        assert_eq!(b.credits(), 0);
    }
}
