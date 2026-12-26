//! Passenger boarding / unload for player transports (kind-1 carriers).
//! Cargo and pending reservations live in compact vecs; empty pending is O(1).
//! OpenTopped riders fire from limbo; Gunner IFV swaps the host weapon with the
//! first passenger's IFV mode. Parent owns `Battle::transport`, tick wiring, and
//! Techno defaults (`configure_lift` / match bind).

mod landing;
mod manifest;

use alloc::{boxed::Box, collections::BTreeMap, sync::Arc, vec::Vec};

use super::{
    Agent, Ballistics, Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, Order, SIDE_ALLY,
    SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, Unit, WeaponSpec, abilities::UnitAbility, chebyshev,
    default_hp, maneuvers::Maneuver,
};

/// Compact limbo cargo + pending board queue for one battle.
pub(super) struct Transport {
    /// Boarded passengers (Unit + Agent), sparse-compact by append / ordered remove.
    cargo: Vec<CargoEntry>,
    /// Active depots only. Capture the killer's house before culling the
    /// shooter, so simultaneous losses resolve in either roster order.
    depots: BTreeMap<u32, u8>,
    /// Reuse the ready list across ticks. Boarding order never governs combat order.
    ready: Vec<usize>,
    pub(super) exits: Vec<(u32, i32, i32)>,
    /// Reservations still approaching a carrier.
    pending: Vec<PendingBoard>,
    /// Landed transports holding an exit while their passengers disembark.
    unloading: Vec<landing::Unload>,
    /// OpenTopped=yes carriers (sorted unique ids).
    open_topped: Vec<u32>,
    /// Indexed by the compact carrier type, shared across all hulls.
    ports: BTreeMap<u16, Box<[[i16; 3]]>>,
    /// Only types with a rank-specific shelter weapon occupy a row.
    elite_occupants: BTreeMap<u16, (WeaponSpec, Ballistics)>,
    /// All vehicles of one packed type share the same immutable loadouts.
    gunner_types: BTreeMap<u16, Arc<GunnerTable>>,
    /// CombatDamage OpenToppedDamageMultiplier as millipercent (default 1000).
    open_damage_1000: u16,
    /// CombatDamage OpenToppedRangeBonus in cells (default 0).
    open_range_bonus: i32,
    bunker_range_bonus: i32,
    bunker_damage_1000: u16,
    bunker_rof_1000: u16,
}

impl Transport {
    pub(super) fn open_rider(&self, id: u32) -> Option<(usize, u32, u8)> {
        let (slot, entry) = self
            .cargo
            .iter()
            .enumerate()
            .find(|(_, e)| e.unit.id == id && e.unit.hp > 0)?;
        self.open_topped.binary_search(&entry.carrier_id).ok()?;
        Some((slot, entry.carrier_id, entry.unit.side))
    }

    pub(super) fn firing_occupant(&self, carrier: u32, port: u8) -> Option<usize> {
        self.cargo
            .iter()
            .enumerate()
            .filter(|(_, e)| e.carrier_id == carrier && e.unit.hp > 0 && !e.depot)
            .nth(usize::from(port))
            .map(|(slot, _)| slot)
    }

    pub(super) fn rider_combat_mut(&mut self, slot: usize) -> (&mut UnitAbility, &mut Agent) {
        let entry = &mut self.cargo[slot];
        (&mut entry.ability, &mut entry.agent)
    }

    pub(super) fn rider_combat(&self, slot: usize) -> (&UnitAbility, &Agent) {
        let entry = &self.cargo[slot];
        (&entry.ability, &entry.agent)
    }
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            cargo: Vec::new(),
            depots: BTreeMap::new(),
            ready: Vec::new(),
            exits: Vec::new(),
            pending: Vec::new(),
            unloading: Vec::new(),
            open_topped: Vec::new(),
            ports: BTreeMap::new(),
            elite_occupants: BTreeMap::new(),
            gunner_types: BTreeMap::new(),
            open_damage_1000: 1000,
            open_range_bonus: 0,
            bunker_range_bonus: 0,
            bunker_damage_1000: 1000,
            bunker_rof_1000: 1000,
        }
    }
}

/// One passenger weapon mode, including mount constraints and ballistics.
#[derive(Clone, Copy, Debug)]
pub struct GunnerMode {
    pub primary_aim: Option<(bool, bool, u16)>,
    pub weapons: [WeaponSpec; 2],
    pub ballistics: [Ballistics; 2],
}

#[derive(Debug)]
struct GunnerTable {
    normal: Box<[GunnerMode]>,
    elite: Box<[GunnerMode]>,
}

#[derive(Clone, Debug)]
pub(super) struct GunnerBind {
    table: Arc<GunnerTable>,
    applied: Option<(u8, bool)>,
}

impl GunnerBind {
    fn modes(&self, elite: bool) -> &[GunnerMode] {
        if elite && !self.table.elite.is_empty() {
            &self.table.elite
        } else {
            &self.table.normal
        }
    }
}

/// Rider-side transport fire / IFV flags bound before boarding.
#[derive(Clone, Copy, Debug)]
pub(super) struct RiderBind {
    ifv_mode: u8,
    /// OpenTransportWeapon: -1 = both, 0 = primary, 1 = secondary.
    open_weapon: i8,
    /// FireInTransport for [primary, secondary]; default both true.
    fire_primary: bool,
    fire_secondary: bool,
}

impl Default for RiderBind {
    fn default() -> Self {
        Self {
            ifv_mode: 0,
            open_weapon: -1,
            fire_primary: true,
            fire_secondary: true,
        }
    }
}

#[derive(Clone)]
struct CargoEntry {
    carrier_id: u32,
    /// A returning worker occupies a depot slot, never a player transport berth.
    depot: bool,
    size: u8,
    unit: Unit,
    agent: Agent,
    /// Ability row owned while limbo (parallel to roster `abilities.rows` by id).
    ability: UnitAbility,
    port: [i16; 3],
    /// Last known carrier cell / mobility for post-cull escape after the hull is gone.
    last_x: i32,
    last_y: i32,
    last_mobility: u8,
}

/// Read-only dock / hospital repair snapshot for one limbo passenger.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct CargoRepairView {
    pub side: u8,
    pub hp: i32,
    pub max_hp: i32,
    pub purchase: u32,
}

#[derive(Clone, Copy)]
struct PendingBoard {
    passenger_id: u32,
    size: u8,
    carrier_id: u32,
    capacity: u8,
    size_limit: u8,
    /// Player reservation: revoked if the carrier leaves the origin cell or leaves idle.
    /// Script approach keeps tracking through carrier motion (force-load path).
    player: bool,
    /// Carrier cell captured when the reservation was created.
    origin_x: i32,
    origin_y: i32,
    /// Last board-follow Move destination issued for this reservation only.
    follow_x: i32,
    follow_y: i32,
}

#[derive(Clone, Copy)]
pub(super) enum BoardingStep {
    Approach(i32, i32),
    Enter { deck: bool },
    Wait,
}

impl Battle {
    /// Mark a living kind-1 carrier as OpenTopped (passengers may fire from limbo).
    /// `enabled=false` clears the flag. Rejects missing / dead / non-tank.
    pub fn configure_open_topped(&mut self, id: u32, enabled: bool) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 || self.units[i].kind != KIND_TANK {
            return false;
        }
        let pos = self
            .transport
            .open_topped
            .binary_search(&id)
            .unwrap_or_else(|p| p);
        if enabled {
            if pos >= self.transport.open_topped.len() || self.transport.open_topped[pos] != id {
                self.transport.open_topped.insert(pos, id);
            }
        } else if pos < self.transport.open_topped.len() && self.transport.open_topped[pos] == id {
            self.transport.open_topped.remove(pos);
        }
        true
    }

    pub fn configure_passenger_ports(&mut self, id: u32, ports: &[[i16; 3]]) {
        let Some(ui) = self.index_of(id) else { return };
        let Some(row) = self.abilities.rows.get(ui) else {
            return;
        };
        self.transport
            .ports
            .entry(row.type_key)
            .or_insert_with(|| ports.into());
        self.refresh_ports(id);
    }

    /// The head of the passenger list is the last rider to enter. A rider
    /// reloading in another slot still occupies its own port.
    fn refresh_ports(&mut self, carrier: u32) {
        if !self.is_open_topped(carrier) {
            return;
        }
        let Some(ui) = self.index_of(carrier) else {
            return;
        };
        let Some(row) = self.abilities.rows.get(ui) else {
            return;
        };
        let Some(ports) = self.transport.ports.get(&row.type_key) else {
            return;
        };
        for (index, rider) in self
            .transport
            .cargo
            .iter_mut()
            .rev()
            .filter(|r| r.carrier_id == carrier && r.unit.hp > 0)
            .enumerate()
        {
            rider.port = ports.get(index).copied().unwrap_or_default();
        }
    }

    pub fn open_transporter(&self, id: u32) -> Option<u32> {
        self.transport.open_rider(id).map(|(_, carrier, _)| carrier)
    }

    /// Bind CombatDamage OpenTopped multipliers used by limbo rider fire.
    /// `damage_1000` is millipercent (1000 = 1.0); `range_bonus_cells` adds to rider range.
    pub fn set_open_topped_combat(&mut self, damage_1000: u16, range_bonus_cells: i32) {
        self.transport.open_damage_1000 = damage_1000.max(1);
        self.transport.open_range_bonus = range_bonus_cells.max(0);
    }

    pub fn set_bunker_combat(&mut self, damage: u16, rate: u16, cells: i32) {
        self.transport.bunker_damage_1000 = damage;
        self.transport.bunker_rof_1000 = if rate == 0 { 1000 } else { rate };
        self.transport.bunker_range_bonus = cells.max(0);
    }

    pub(super) fn bunker_vehicle_link(&self, ui: usize) -> Option<u32> {
        if !self.has_berth_tracks() {
            return None;
        }
        let q = self.agents[ui].quarters.as_ref()?;
        if q.bunker { None } else { q.berth_partner }
    }

    pub fn bunker_host(&self, unit: u32) -> Option<u32> {
        if !self.has_berth_tracks() {
            return None;
        }
        self.bunker_vehicle_link(self.index_of(unit)?)
    }

    pub(super) fn bunker_range(&self, ui: usize) -> i32 {
        if self.bunker_vehicle_link(ui).is_some() {
            self.transport.bunker_range_bonus.saturating_mul(256)
        } else {
            0
        }
    }

    pub(super) fn bunker_weapon(&self, ui: usize, weapon: &mut super::WeaponRef<'_>) -> bool {
        let Some(host) = self.bunker_vehicle_link(ui) else {
            return true;
        };
        if self.bunker_lowering(host).is_some()
            || self.agents[ui]
                .quarters
                .as_ref()
                .and_then(|q| q.facility_start)
                .is_some_and(|at| self.tick.saturating_sub(at) < super::TICKS_PER_SECOND)
        {
            return false;
        }
        weapon.range_256 = weapon.range_256.saturating_add(self.bunker_range(ui));
        weapon.rof = (u32::from(weapon.rof) * 1000 / u32::from(self.transport.bunker_rof_1000))
            .clamp(1, u32::from(u16::MAX)) as u16;
        weapon.damage =
            super::mul_millipercent(weapon.damage, i32::from(self.transport.bunker_damage_1000));
        true
    }

    /// Bind Gunner=yes IFV weapon modes for a living kind-1 carrier.
    /// Each row is `(primary, secondary, primary_ballistics, secondary_ballistics)`.
    /// Mode 0 is the empty-hold default; passenger `IFVMode` selects another row.
    /// Rejects empty / oversized tables without mutation. Applies mode 0 immediately.
    pub fn configure_gunner(
        &mut self,
        id: u32,
        modes: &[(WeaponSpec, WeaponSpec, Ballistics, Ballistics)],
    ) -> bool {
        self.configure_gunner_aim(id, modes, core::iter::empty())
    }

    /// Per-mode primary guidance, omnidirectional fire and turret model.
    pub fn configure_gunner_aim(
        &mut self,
        id: u32,
        modes: &[(WeaponSpec, WeaponSpec, Ballistics, Ballistics)],
        mut aim: impl ExactSizeIterator<Item = (bool, bool, u16)>,
    ) -> bool {
        if aim.len() != 0 && aim.len() != modes.len() {
            return false;
        }
        self.bind_gunner(
            id,
            0,
            modes.iter().map(|&(p, s, pb, sb)| GunnerMode {
                primary_aim: aim.next(),
                weapons: [p, s],
                ballistics: [pb, sb],
            }),
            core::iter::empty(),
        )
    }

    /// Bind both ranks once. Promotion and passenger changes then need no
    /// rule lookup, allocation, or rebuild of the carrier's weapon bank.
    pub fn configure_gunner_loadout(
        &mut self,
        id: u32,
        normal: impl ExactSizeIterator<Item = GunnerMode>,
        elite: impl ExactSizeIterator<Item = GunnerMode>,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let key = self.abilities.rows.get(i).map_or(0, |row| row.type_key);
        self.bind_gunner(id, key, normal, elite)
    }

    fn bind_gunner(
        &mut self,
        id: u32,
        type_key: u16,
        normal: impl ExactSizeIterator<Item = GunnerMode>,
        elite: impl ExactSizeIterator<Item = GunnerMode>,
    ) -> bool {
        if normal.len() == 0
            || normal.len() > usize::from(u8::MAX) + 1
            || (elite.len() != 0 && elite.len() != normal.len())
        {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 || self.units[i].kind != KIND_TANK || self.agents[i].spec.is_none()
        {
            return false;
        }
        let build = || {
            Arc::new(GunnerTable {
                normal: normal.collect(),
                elite: elite.collect(),
            })
        };
        let table = if type_key == 0 {
            build()
        } else {
            Arc::clone(
                self.transport
                    .gunner_types
                    .entry(type_key)
                    .or_insert_with(build),
            )
        };
        self.agents[i].gunner = Some(GunnerBind {
            table,
            applied: None,
        });
        self.refresh_gunner(id);
        true
    }

    /// Bind rider IFV / open-transport fire flags for a living unit (pre-board).
    /// Survives into limbo cargo. `open_weapon`: -1 both, 0 primary, 1 secondary.
    pub fn configure_rider(
        &mut self,
        id: u32,
        ifv_mode: u8,
        open_weapon: i8,
        fire_primary: bool,
        fire_secondary: bool,
    ) -> bool {
        let bind = RiderBind {
            ifv_mode,
            open_weapon: open_weapon.clamp(-1, 1),
            fire_primary,
            fire_secondary,
        };
        if let Some(i) = self.index_of(id) {
            if self.units[i].hp <= 0 {
                return false;
            }
            self.agents[i].rider = bind;
            return true;
        }
        let Some(entry) = self
            .transport
            .cargo
            .iter_mut()
            .find(|e| e.unit.id == id && e.unit.hp > 0)
        else {
            return false;
        };
        entry.agent.rider = bind;
        let carrier = entry.carrier_id;
        self.refresh_gunner(carrier);
        true
    }

    /// Whether `id` is flagged OpenTopped.
    pub fn is_open_topped(&self, id: u32) -> bool {
        self.transport.open_topped.binary_search(&id).is_ok()
    }

    /// Whether `id` has a Gunner IFV weapon table bound.
    pub fn is_gunner(&self, id: u32) -> bool {
        self.index_of(id)
            .is_some_and(|i| self.agents[i].gunner.is_some())
    }

    /// Zero-based WeaponN / EliteWeaponN slot currently installed on the hull.
    pub fn gunner_mode(&self, id: u32) -> Option<u8> {
        self.agents[self.index_of(id)?].gunner_mode()
    }

    /// Baseline EnterTransport Air-zone gate: true when passenger or carrier flies.
    /// Player board / order paths must reject; script boarding may still allow
    /// flying carriers via [`Self::scenario_board_one`].
    pub fn enter_transport_air_blocked(&self, passenger: u32, carrier: u32) -> bool {
        for &id in &[passenger, carrier] {
            if let Some(i) = self.index_of(id) {
                if self.units[i].hp > 0 && self.agents[i].mobility == MOBILITY_FLY {
                    return true;
                }
            }
        }
        false
    }

    /// Living cargo headcount for `carrier` (limbo only).
    pub fn cargo_count(&self, carrier: u32) -> usize {
        self.transport
            .cargo
            .iter()
            .filter(|e| e.carrier_id == carrier && e.unit.hp > 0)
            .count()
    }

    pub(super) fn assign_cargo_house(&mut self, id: u32, slot: u32) {
        if let Some(entry) = self.transport.cargo.iter_mut().find(|e| e.unit.id == id) {
            entry.agent.house = Some((slot, entry.unit.side));
        }
    }

    fn boarding_host(&self, target: u32, capacity: u8) -> Option<usize> {
        if self.winner.is_some() || capacity == 0 {
            return None;
        }
        let ti = self.index_of(target)?;
        let carrier = self.units[ti];
        if carrier.hp <= 0
            || carrier.kind != KIND_TANK
            || self.agents[ti].mobility == MOBILITY_FLY
            || self.transport_pending_passenger(target)
        {
            return None;
        }
        Some(ti)
    }

    /// Seats include passengers already walking to this host.
    fn boarding_room(&self, target: u32, capacity: u8) -> Option<(Unit, u32)> {
        let ti = self.boarding_host(target, capacity)?;
        if !self.transport_carrier_idle(ti) {
            return None;
        }
        let room = u32::from(capacity).saturating_sub(self.transport_occupied_size(target));
        (room > 0).then_some((self.units[ti], room))
    }

    /// Only an eligible sender asking a real transport can get a refusal.
    /// Check the receiver's size limits separately from passenger eligibility.
    pub fn boarding_refused(
        &self,
        target: u32,
        capacity: u8,
        size_limit: u8,
        riders: impl Iterator<Item = (u32, u8)>,
    ) -> bool {
        let Some(ti) = self.boarding_host(target, capacity) else {
            return false;
        };
        let room = u32::from(capacity).saturating_sub(self.transport_occupied_size(target));
        let mut refused = false;
        for (id, size) in riders {
            if !self.board_passenger_ok(SIDE_PLAYER, id, size, target, u8::MAX) {
                continue;
            }
            if self.transport_carrier_idle(ti) && size <= size_limit && u32::from(size) <= room {
                return false;
            }
            refused = true;
        }
        refused
    }

    /// Preview a mixed selection in selection order, without reserving any seats.
    pub fn boarding_candidates(
        &self,
        target: u32,
        capacity: u8,
        size_limit: u8,
        riders: impl Iterator<Item = (u32, u8)>,
    ) -> Vec<u32> {
        let mut ids = Vec::new();
        let Some((_, mut room)) = self.boarding_room(target, capacity) else {
            return ids;
        };
        for (id, size) in riders {
            if u32::from(size) <= room
                && self.board_passenger_ok(SIDE_PLAYER, id, size, target, size_limit)
                && !ids.contains(&id)
            {
                ids.push(id);
                room -= u32::from(size);
                if room == 0 {
                    break;
                }
            }
        }
        ids
    }

    /// Atomically order living player passengers to board a friendly transport.
    /// `ids` are `(unit_id, size)`; `capacity` / `size_limit` come from Techno.
    /// Rejects foreign / dead / flyer / building / nesting / overload without mutation.
    /// Player API rejects flying carriers (baseline EnterTransport Air-zone gate);
    /// campaign / script boarding uses [`Self::scenario_board_one`] instead.
    pub fn board(&mut self, ids: &[(u32, u8)], target: u32, capacity: u8, size_limit: u8) -> bool {
        if ids.is_empty() || ids.len() > usize::from(capacity) {
            return false;
        }
        let Some((carrier, room)) = self.boarding_room(target, capacity) else {
            return false;
        };

        // Dedup + validate every passenger before any mutation.
        let mut seen: Vec<u32> = Vec::with_capacity(ids.len());
        let mut new_size: u32 = 0;
        for &(id, size) in ids {
            if !self.board_passenger_ok(SIDE_PLAYER, id, size, target, size_limit) {
                return false;
            }
            if seen.contains(&id) {
                return false;
            }
            seen.push(id);
            new_size = new_size.saturating_add(u32::from(size));
        }

        if new_size > room {
            return false;
        }

        // Valid board cancels engineer capture / garrison approach on these passengers.
        self.cancel_capture(&seen);
        self.cancel_garrison(&seen);

        let cx = carrier.x;
        let cy = carrier.y;
        // Apply in request order so the first reserved rider enters first.
        for &(id, size) in ids {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            self.commit_board_one(ui, size, target, (capacity, size_limit), (cx, cy), true);
        }
        true
    }

    /// Soft unload of a living player transport. The riders get out one at a time.
    /// Gunner IFVs keep the last passenger (baseline EvacuateTransportTask soft).
    /// Player API only; campaign sides use [`Self::scenario_unload_one`].
    pub fn unload(&mut self, target: u32) -> bool {
        self.unload_carrier(SIDE_PLAYER, target, false)
    }

    /// Force-unload every living passenger (DeploySelected force / script clear).
    pub fn unload_all(&mut self, target: u32) -> bool {
        self.unload_carrier(SIDE_PLAYER, target, true)
    }

    /// Side-validated single board for campaign / script carriers (sides 0/1/2).
    /// Allows flying carriers; passengers stay ground-only (no building / flyer / nesting).
    pub(super) fn scenario_board_one(
        &mut self,
        side: u8,
        id: u32,
        size: u8,
        target: u32,
        capacity: u8,
        limit: u8,
    ) -> bool {
        if self.winner.is_some() || capacity == 0 {
            return false;
        }
        if !matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) && !self.ai_team_active(side) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        let carrier = self.units[ti];
        if carrier.side != side || carrier.hp <= 0 || carrier.kind != KIND_TANK {
            return false;
        }
        if self.transport_pending_passenger(target) {
            return false;
        }
        if !self.board_passenger_ok(side, id, size, target, limit) {
            return false;
        }
        let occupied = self.transport_occupied_size(target);
        if occupied.saturating_add(u32::from(size)) > u32::from(capacity) {
            return false;
        }

        self.cancel_capture(&[id]);
        self.cancel_garrison(&[id]);

        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let cx = carrier.x;
        let cy = carrier.y;
        // Script / campaign force-load: no idle gate; pending is not revoked on carrier motion.
        self.commit_board_one(ui, size, target, (capacity, limit), (cx, cy), false);
        true
    }

    /// Side-validated unload for a living kind-1 carrier (sides 0/1/2).
    /// Scripts and full unloads empty the hold: a ground carrier one rider at a
    /// time, any other carrier at once or after it has landed. The player path
    /// uses [`Self::unload`], so Gunner IFVs keep the last rider.
    pub(super) fn scenario_unload_one(&mut self, side: u8, target: u32) -> bool {
        // A team's driving carrier lets its riders out one per mission visit.
        if let Some(i) = self.index_of(target)
            && self.agents[i].motion.scale > 0
            && self.agents[i].mobility != MOBILITY_FLY
            && self.units[i].side == side
            && self.cargo_count(target) > 0
        {
            // Answering fire must not make the car drive off meanwhile.
            if matches!(self.agents[i].order, Order::Attack { .. }) {
                self.agents[i].order = Order::Idle;
            }
            return self.winner.is_none() && self.begin_landed_unload(i, false);
        }
        self.unload_carrier(side, target, true)
    }

    /// Shared unload. `force=true` empties the hold; soft Gunner stops at one rider.
    fn unload_carrier(&mut self, side: u8, target: u32, force: bool) -> bool {
        if self.winner.is_some() {
            return false;
        }
        if !matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) && !self.ai_team_active(side) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        let carrier = self.units[ti];
        if carrier.side != side || carrier.hp <= 0 || carrier.kind != KIND_TANK {
            return false;
        }
        if !self
            .transport
            .cargo
            .iter()
            .any(|e| e.carrier_id == target && !e.depot)
        {
            return false;
        }

        let gunner = self.is_gunner(target);
        let started = self.cargo_count(target);
        // Soft + gunner + single rider at start → still evacuate that rider (All).
        let keep_last = !force && gunner && started > 1;
        if self.agents[ti].motion.jet != 0 {
            return self.begin_landed_unload(ti, keep_last);
        }
        if self.ground_carrier(ti) {
            return self.order_ground_unload(ti, keep_last);
        }

        self.ensure_occupancy();
        let cx = carrier.x;
        let cy = carrier.y;
        // Carriers without a drive let everyone out at once.
        // LIFO exit (last boarded first), matching evacuate pop-from-end.
        while let Some(ci) = self
            .transport
            .cargo
            .iter()
            .rposition(|e| e.carrier_id == target && !e.depot)
        {
            if keep_last && self.cargo_count(target) <= 1 {
                break;
            }
            let mode = self.transport.cargo[ci].agent.mobility;
            let Some((x, y)) = self.first_free_adjacent_open_for(cx, cy, mode) else {
                break;
            };
            let entry = self.transport.cargo.remove(ci);
            self.restore_passenger(entry.unit, entry.agent, entry.ability, x, y);
        }
        self.refresh_gunner(target);
        true
    }

    /// Whether `id` still has a pending board reservation.
    pub(super) fn scenario_pending(&self, id: u32) -> bool {
        self.transport_pending_passenger(id)
    }

    /// Drop pending board reservations for the given passenger ids (best-effort).
    /// Frees reserved capacity; clears only the board-follow Move for that reservation.
    pub fn cancel_boarding(&mut self, ids: &[u32]) {
        if ids.is_empty() || self.transport.pending.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.transport.pending.len() {
            let pid = self.transport.pending[i].passenger_id;
            if ids.contains(&pid) {
                self.release_pending_at(i);
            } else {
                i += 1;
            }
        }
    }

    pub fn watch_worker_depot(&mut self, id: u32) {
        self.transport.depots.entry(id).or_insert(SIDE_NEUTRAL);
    }

    pub(super) fn note_depot_loss(&mut self, id: u32, attacker: u32) {
        if self.transport.depots.is_empty() || attacker == 0 {
            return;
        }
        let Some(&i) = self.transport.depots.get(&id) else {
            return;
        };
        if i != SIDE_NEUTRAL {
            return;
        }
        let side = self
            .index_of(attacker)
            .map(|i| self.units[i].side)
            .or_else(|| self.transport.open_rider(attacker).map(|(_, _, side)| side));
        if let Some(side) = side {
            self.transport.depots.insert(id, side);
        }
    }

    pub fn retire_worker_depot(&mut self, id: u32) -> u8 {
        self.transport.depots.remove(&id).unwrap_or(SIDE_NEUTRAL)
    }

    /// A liberated worker leaves its former harvest mission even when the
    /// attacker was its owner. Sales and unsourced losses release to neutral.
    pub fn free_worker(&mut self, id: u32, side: u8) {
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].hp <= 0 || self.units[i].kind != KIND_INFANTRY || !self.agents[i].worker {
            return;
        }
        self.clear_scenario_orders(i);
        self.set_worker(id, false);
        if self.units[i].side != side {
            self.units[i].side = side;
            self.record_campaign_event(super::CampaignEvent::OwnerChanged { id });
        }
    }

    /// Move a returning worker out of spatial queries and mobile orders
    /// without losing its persistent ability data or allocating another ID.
    pub fn store_worker(&mut self, carrier: u32, worker: u32) -> bool {
        let (Some(ci), Some(ui)) = (self.index_of(carrier), self.index_of(worker)) else {
            return false;
        };
        let master = self.units[ci];
        let unit = self.units[ui];
        if !self.agents[ui].worker
            || unit.kind != KIND_INFANTRY
            || unit.hp <= 0
            || master.hp <= 0
            || unit.side != master.side
            || master.id == unit.id
        {
            return false;
        }
        let (w, h) = self.structure_size(carrier).unwrap_or((1, 1));
        if !(master.x - 1..=master.x + w).contains(&unit.x)
            || !(master.y - 1..=master.y + h).contains(&unit.y)
        {
            return false;
        }
        self.embark_at(ui, 0, carrier, false);
        self.transport.cargo.last_mut().unwrap().depot = true;
        true
    }

    pub fn release_worker(&mut self, carrier: u32, worker: u32, x: i32, y: i32) -> bool {
        let Some(ci) = self
            .transport
            .cargo
            .iter()
            .position(|e| e.depot && e.carrier_id == carrier && e.unit.id == worker)
        else {
            return false;
        };
        if !self.can_place(x, y, 1, 1) {
            return false;
        }
        let entry = self.transport.cargo.remove(ci);
        self.restore_passenger(entry.unit, entry.agent, entry.ability, x, y);
        true
    }

    /// Living limbo passengers as `(carrier_id, unit)`.
    pub fn passengers(&self) -> impl Iterator<Item = (u32, &Unit)> + '_ {
        self.transport
            .cargo
            .iter()
            .filter(|e| !e.depot)
            .map(|e| (e.carrier_id, &e.unit))
    }

    pub fn vehicle_between_walls(&self, unit: u32) -> bool {
        if !self.has_berth_tracks() {
            return false;
        }
        self.index_of(unit)
            .and_then(|i| self.agents[i].quarters.as_ref())
            .is_some_and(|q| {
                !q.bunker
                    && (q.raising_with.is_some()
                        || q.berth_partner.is_some()
                        || self.leaving_berth(unit).is_some())
            })
    }

    pub fn bunker_vehicle(&self, carrier: u32) -> Option<(u32, u16, Option<(u16, u16)>)> {
        let q = self.agents[self.index_of(carrier)?].quarters.as_ref()?;
        self.bunker_pose(carrier, q.berth_partner?)
    }

    /// Draw the hull between the two walls even before admission commits.
    pub fn bunker_wall_pose(&self, carrier: u32) -> Option<(u32, u16, Option<(u16, u16)>)> {
        let q = self.agents[self.index_of(carrier)?].quarters.as_ref()?;
        self.bunker_pose(carrier, q.berth_partner.or(q.raising_with)?)
    }

    fn bunker_pose(&self, carrier: u32, id: u32) -> Option<(u32, u16, Option<(u16, u16)>)> {
        let ui = self.index_of(id)?;
        let q = self.agents[ui].quarters.as_ref()?;
        if q.bunker || self.units[ui].hp <= 0 || q.berth_partner.or(q.raising_with) != Some(carrier)
        {
            return None;
        }
        self.berth_hull(id)
    }

    pub(super) fn berth_hull(&self, id: u32) -> Option<(u32, u16, Option<(u16, u16)>)> {
        let ui = self.index_of(id)?;
        let yaw = self.body_yaw32(id).unwrap_or(super::turret::YAW_CIRCLE / 2);
        Some((id, yaw, self.agents[ui].turret.map(|t| (t.yaw32, t.model))))
    }

    /// Number of units currently carried in limbo.
    pub fn carried_count(&self) -> usize {
        self.transport.cargo.len()
    }

    /// Whether `id` is stored in transport cargo (not on the active roster).
    pub fn is_carried(&self, id: u32) -> bool {
        self.transport.cargo.iter().any(|e| e.unit.id == id)
    }

    /// Roster rows are sorted. Detached cargo and stored workers keep their ids.
    pub(super) fn can_append_unit_id(&self, id: u32) -> bool {
        self.units.last().is_none_or(|tail| tail.id < id)
            && self.transport.cargo.iter().all(|e| e.unit.id < id)
    }

    /// Living limbo passenger still aboard `carrier` (hospital / prune gate).
    pub(super) fn carrier_holds(&self, carrier: u32, passenger: u32) -> bool {
        self.transport
            .cargo
            .iter()
            .any(|e| e.carrier_id == carrier && e.unit.id == passenger && e.unit.hp > 0)
    }

    /// One cargo pass: append `(carrier_id, passenger_id)` for dock-repairable riders
    /// (non-infantry, non-fly). Callers filter by pad — avoids re-scanning cargo per dock.
    pub(super) fn append_dock_repair_cargo(&self, out: &mut Vec<(u32, u32)>) {
        for e in &self.transport.cargo {
            if e.unit.hp <= 0 || e.unit.kind == KIND_INFANTRY {
                continue;
            }
            if e.agent.mobility == MOBILITY_FLY {
                continue;
            }
            out.push((e.carrier_id, e.unit.id));
        }
    }

    /// Limbo repair snapshot (side / hp / max / purchase) for a carried unit.
    pub(super) fn cargo_repair_view(&self, id: u32) -> Option<CargoRepairView> {
        let e = self.transport.cargo.iter().find(|e| e.unit.id == id)?;
        Some(CargoRepairView {
            side: e.unit.side,
            hp: e.unit.hp,
            max_hp: cargo_entry_max_hp(e),
            purchase: e.ability.purchase,
        })
    }

    /// Heal a limbo passenger by `amount` (capped at cargo max HP). Roster units use
    /// [`Battle::heal_hitpoints`].
    pub(super) fn heal_carried(&mut self, id: u32, amount: i32) -> bool {
        if amount <= 0 {
            return false;
        }
        let Some(e) = self.transport.cargo.iter_mut().find(|e| e.unit.id == id) else {
            return false;
        };
        if e.unit.hp <= 0 {
            return false;
        }
        let max = cargo_entry_max_hp(e);
        let before = e.unit.hp;
        if before >= max {
            return false;
        }
        let next = before.saturating_add(amount).min(max);
        if next == before {
            return false;
        }
        e.unit.hp = next;
        true
    }

    /// Set a limbo passenger to full HP (hospital heal-to-full while still cargo).
    pub(super) fn heal_carried_full(&mut self, id: u32) -> bool {
        let Some(e) = self.transport.cargo.iter_mut().find(|e| e.unit.id == id) else {
            return false;
        };
        if e.unit.hp <= 0 {
            return false;
        }
        let max = cargo_entry_max_hp(e);
        if e.unit.hp >= max {
            return true;
        }
        e.unit.hp = max;
        true
    }

    /// Skirmish eliminate helper: living limbo passengers still on `side` become neutral.
    /// Other riders are left unchanged. Does not widen campaign [`Self::scenario_cargo`] sides.
    pub(super) fn skirmish_neutralize_cargo(&mut self, side: u8) {
        if self.transport.cargo.is_empty() {
            return;
        }
        for e in &mut self.transport.cargo {
            if e.unit.hp > 0 && e.unit.side == side {
                e.unit.side = SIDE_NEUTRAL;
            }
        }
    }

    /// Update living limbo passengers listed in `ids`.
    /// `Some(side)` reassigns ownership; `None` removes them from cargo (no map restore).
    /// Returns sorted unique hit ids. Invalid transfer sides and empty cargo are no-ops.
    pub(super) fn scenario_cargo(&mut self, ids: &[u32], side: Option<u8>) -> Vec<u32> {
        if self.transport.cargo.is_empty() || ids.is_empty() {
            return Vec::new();
        }
        if let Some(s) = side {
            if !matches!(s, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
                return Vec::new();
            }
        }
        let mut hit = Vec::new();
        match side {
            Some(s) => {
                for e in &mut self.transport.cargo {
                    if e.unit.hp > 0 && ids.contains(&e.unit.id) {
                        e.unit.side = s;
                        hit.push(e.unit.id);
                    }
                }
            }
            None => {
                let mut carriers: Vec<u32> = Vec::new();
                let mut i = 0;
                while i < self.transport.cargo.len() {
                    let id = self.transport.cargo[i].unit.id;
                    let alive = self.transport.cargo[i].unit.hp > 0;
                    if alive && ids.contains(&id) {
                        let carrier = self.transport.cargo[i].carrier_id;
                        hit.push(id);
                        self.transport.cargo.remove(i);
                        if !carriers.contains(&carrier) {
                            carriers.push(carrier);
                        }
                    } else {
                        i += 1;
                    }
                }
                for carrier in carriers {
                    self.refresh_gunner(carrier);
                }
            }
        }
        hit.sort_unstable();
        hit.dedup();
        hit
    }

    fn board_reservation_valid(&self, i: usize, ui: usize, ti: usize) -> bool {
        let p = self.transport.pending[i];
        let host = self.units[ti];
        let rider = self.units[ui];
        let allowed = if p.player {
            rider.side == SIDE_PLAYER && self.mutual_order_partners(ui, ti)
        } else {
            host.side == rider.side
        };
        if host.hp <= 0
            || host.kind != KIND_TANK
            || !allowed
            || self.transport_blocked_by_control(rider.id)
            || p.size == 0
            || p.size > p.size_limit
        {
            return false;
        }
        if p.player
            && ((host.x, host.y) != (p.origin_x, p.origin_y) || !self.transport_carrier_idle(ti))
        {
            return false;
        }
        let others = self.transport_occupied_size_excluding_pending(p.carrier_id, i);
        if others.saturating_add(u32::from(p.size)) > u32::from(p.capacity) {
            return false;
        }
        // A waiting rider may have reserved the host cell already. A script
        // can also follow a carrier that left the prior destination.
        match self.agents[ui].order {
            Order::Idle => {
                (host.x, host.y) != (p.follow_x, p.follow_y)
                    || chebyshev(rider.x, rider.y, host.x, host.y) <= 1
            }
            Order::Move { .. } => true,
            _ => false,
        }
    }

    pub(super) fn pending_board_visit(&self, ui: usize) -> Option<bool> {
        let id = self.units[ui].id;
        let i = self
            .transport
            .pending
            .iter()
            .position(|p| p.player && p.passenger_id == id)?;
        let carrier = self.transport.pending[i].carrier_id;
        Some(
            self.index_of(carrier)
                .is_some_and(|ti| self.board_reservation_valid(i, ui, ti)),
        )
    }

    /// Advance pending boarders, dropping invalid or ended approaches.
    /// Player reservations revoke when the host leaves idle or its origin cell.
    /// Script reservations keep following a moving host. Also ticks limbo cooldowns
    /// and dying-carrier escape
    /// (before [`Battle::cull_dead`] removes the hull). O(1) when idle.
    pub(super) fn tick_boarding(&mut self) {
        self.tick_cargo_cooldowns();
        self.eject_dying_carriers();
        self.tick_landed_unloads();
        if self.transport.pending.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.transport.pending.len() {
            let pending = self.transport.pending[i];
            let Some(ti) = self.index_of(pending.carrier_id) else {
                self.release_pending_at(i);
                continue;
            };
            if self.units[ti].hp <= 0 || self.units[ti].kind != KIND_TANK {
                self.release_pending_at(i);
                continue;
            }
            let Some(ui) = self.index_of(pending.passenger_id) else {
                self.transport.pending.remove(i);
                continue;
            };
            if self.units[ui].hp <= 0 {
                self.transport.pending.remove(i);
                continue;
            }
            if !self.board_reservation_valid(i, ui, ti) {
                self.release_pending_at(i);
                continue;
            }
            let cx = self.units[ti].x;
            let cy = self.units[ti].y;
            let dist = chebyshev(self.units[ui].x, self.units[ui].y, cx, cy);
            let moved = (cx, cy) != (pending.follow_x, pending.follow_y);
            // FIFO: only the first pending for this carrier may embark.
            let first_for_carrier = !self.transport.pending[..i]
                .iter()
                .any(|p| p.carrier_id == pending.carrier_id);
            let walking = pending.player && self.walk_onto_carrier(ui, ti);
            if dist <= 1
                && first_for_carrier
                && (!walking || (dist == 0 && self.agents[ui].move_cooldown == 0))
            {
                self.transport.pending.remove(i);
                // Real arrival embark — campaign Enter once per rider.
                self.embark_at(ui, pending.size, pending.carrier_id, true);
                continue;
            }
            // Let a mover finish its local detour. Only an actual carrier
            // displacement invalidates the movement system's destination.
            if moved || (walking && dist == 1) {
                self.ensure_board_move(ui, cx, cy);
                self.transport.pending[i].follow_x = cx;
                self.transport.pending[i].follow_y = cy;
            }
            i += 1;
        }
    }

    /// After [`Battle::cull_dead`]: escape or liquidate cargo whose carrier is gone,
    /// then scrub pending tied to missing units. O(cargo + pending), not a map scan.
    ///
    /// Uses last-known carrier cell (refreshed each boarding tick). Air / blocked
    /// landings still inherit the carrier's campaign loss (`Destroyed` / `Deleted`).
    pub(super) fn cull_passengers(&mut self) {
        self.cull_passengers_without_escape(&[]);
    }

    /// Direct destruction and deletion suppress escape on the listed carriers.
    /// An unsourced blast can still leave survivors in another transport.
    pub(super) fn cull_passengers_without_escape(&mut self, forced: &[u32]) {
        if self.transport.cargo.is_empty() && self.transport.pending.is_empty() {
            return;
        }
        // Group missing carriers and attempt escape from the cached cell.
        let mut missing: Vec<(u32, i32, i32, u8)> = Vec::new();
        for e in &self.transport.cargo {
            let alive = self
                .index_of(e.carrier_id)
                .is_some_and(|ti| self.units[ti].hp > 0);
            if alive {
                continue;
            }
            if missing.iter().any(|(id, _, _, _)| *id == e.carrier_id) {
                continue;
            }
            missing.push((e.carrier_id, e.last_x, e.last_y, e.last_mobility));
        }
        for (carrier, cx, cy, mobility) in missing {
            self.release_dying_cargo(
                carrier,
                cx,
                cy,
                mobility,
                forced.binary_search(&carrier).is_ok(),
            );
        }
        // Any leftover (cap / still missing) dies with the vehicle.
        let mut c = 0;
        while c < self.transport.cargo.len() {
            let carrier = self.transport.cargo[c].carrier_id;
            let alive = self
                .index_of(carrier)
                .is_some_and(|ti| self.units[ti].hp > 0);
            if alive {
                c += 1;
            } else {
                let entry = self.transport.cargo.remove(c);
                if entry.unit.hp > 0 {
                    self.record_passenger_carrier_loss(entry.unit.id, carrier);
                }
            }
        }
        // A gunner binding travels with its carrier, including inside cargo.
        let mut oi = 0usize;
        while oi < self.transport.open_topped.len() {
            let id = self.transport.open_topped[oi];
            let ok = self.index_of(id).is_some_and(|ti| {
                self.units[ti].hp > 0
                    && (self.units[ti].kind == KIND_TANK
                        || self.agents[ti].quarters.as_ref().is_some_and(|q| q.bunker))
            });
            if ok {
                oi = oi.saturating_add(1);
            } else {
                self.transport.open_topped.remove(oi);
            }
        }
        // Pending against dead / missing parties.
        let mut p = 0;
        while p < self.transport.pending.len() {
            let pend = self.transport.pending[p];
            let carrier_ok = self
                .index_of(pend.carrier_id)
                .is_some_and(|ti| self.units[ti].hp > 0 && self.units[ti].kind == KIND_TANK);
            let passenger_ok = self
                .index_of(pend.passenger_id)
                .is_some_and(|ui| self.units[ui].hp > 0);
            if carrier_ok && passenger_ok {
                p += 1;
            } else if passenger_ok {
                // Carrier gone: free capacity and stop only the board-follow Move.
                self.release_pending_at(p);
            } else {
                self.transport.pending.remove(p);
            }
        }
    }

    /// Escape / liquidate limbo riders when their carrier is dying (hp≤0) but still
    /// on the roster — runs before [`Battle::cull_dead`].
    ///
    /// Air carriers: passengers die with the hull (baseline TransportTrait).
    /// Ground: try restore on the carrier cell, then adjacent ring; blocked → die.
    /// Ally and enemy riders use the same passability gates (side kept on restore).
    fn eject_dying_carriers(&mut self) {
        if self.transport.cargo.is_empty() {
            return;
        }
        let mut dying: Vec<(u32, i32, i32, u8)> = Vec::new();
        for e in &self.transport.cargo {
            if dying.iter().any(|(id, _, _, _)| *id == e.carrier_id) {
                continue;
            }
            let Some(ti) = self.index_of(e.carrier_id) else {
                continue;
            };
            if self.units[ti].hp > 0 {
                continue;
            }
            dying.push((
                e.carrier_id,
                self.units[ti].x,
                self.units[ti].y,
                self.agents[ti].mobility,
            ));
        }
        for (carrier, cx, cy, mobility) in dying {
            self.release_dying_cargo(carrier, cx, cy, mobility, false);
        }
    }

    fn release_dying_cargo(&mut self, carrier: u32, cx: i32, cy: i32, mobility: u8, forced: bool) {
        let kill_all = forced
            || mobility == MOBILITY_FLY
            || self
                .index_of(carrier)
                .is_some_and(|i| self.explodes_on_loss(i));
        self.ensure_occupancy();
        while let Some(ci) = self
            .transport
            .cargo
            .iter()
            .rposition(|e| e.carrier_id == carrier)
        {
            let entry = self.transport.cargo.remove(ci);
            let pid = entry.unit.id;
            if entry.unit.hp <= 0 {
                continue;
            }
            if kill_all || entry.depot {
                self.record_passenger_carrier_loss(pid, carrier);

                continue;
            }
            let mode = entry.agent.mobility;
            let land = self
                .exit_cell_for_dying(cx, cy, mode)
                .or_else(|| self.first_free_adjacent_open_for(cx, cy, mode));
            if let Some((x, y)) = land {
                self.restore_passenger(entry.unit, entry.agent, entry.ability, x, y);

                continue;
            }
            self.record_passenger_carrier_loss(pid, carrier);
        }
        self.transport.open_topped.retain(|&id| id != carrier);
    }

    /// Prefer the carrier's own cell when free for `mode` (baseline unlimbo on tile).
    fn exit_cell_for_dying(&self, x: i32, y: i32, mode: u8) -> Option<(i32, i32)> {
        if !self.terrain_passable(x, y, mode) {
            return None;
        }
        let i = self.cell_index(x, y)?;
        if self.exit_layer_free(i, mode) {
            Some((x, y))
        } else {
            None
        }
    }

    /// Inherit the carrier's campaign loss for a discarded limbo passenger.
    /// Last matching event wins when both kinds somehow appear.
    fn record_passenger_carrier_loss(&mut self, passenger: u32, carrier: u32) {
        let mut destroyed: Option<u32> = None;
        let mut deleted = false;
        for event in self.campaign_events() {
            match *event {
                super::CampaignEvent::Destroyed { id, attacker } if id == carrier => {
                    destroyed = Some(attacker);
                    deleted = false;
                }
                super::CampaignEvent::Deleted { id } if id == carrier => {
                    deleted = true;
                    destroyed = None;
                }
                _ => {}
            }
        }
        if let Some(attacker) = destroyed {
            self.record_campaign_event(super::CampaignEvent::Destroyed {
                id: passenger,
                attacker,
            });
        } else if deleted {
            self.record_campaign_event(super::CampaignEvent::Deleted { id: passenger });
        }
    }

    pub(super) fn boarding_destination(&self, id: u32) -> Option<u32> {
        self.transport
            .pending
            .iter()
            .find(|p| p.player && p.passenger_id == id)
            .map(|p| p.carrier_id)
    }

    /// A live player reservation stays valid even when it occupies the final seat.
    pub fn boarding_into(&self, id: u32, target: u32) -> bool {
        if self.winner.is_some() || self.boarding_destination(id) != Some(target) {
            return false;
        }
        self.index_of(id).is_some_and(|ui| {
            let rider = &self.units[ui];
            rider.side == SIDE_PLAYER && rider.hp > 0 && self.pending_board_visit(ui) == Some(true)
        })
    }

    fn transport_pending_passenger(&self, id: u32) -> bool {
        self.transport.pending.iter().any(|p| p.passenger_id == id)
    }

    /// Host is idle for player boarding: not pathing and not mid-stride.
    fn transport_carrier_idle(&self, ti: usize) -> bool {
        if self.agents[ti].move_cooldown > 0 || self.agents[ti].motion.bridge_fall != 0 {
            return false;
        }
        !matches!(self.agents[ti].order, Order::Move { .. })
    }

    /// Shared passenger gates for player batch board and scenario single board.
    fn board_passenger_ok(&self, side: u8, id: u32, size: u8, target: u32, size_limit: u8) -> bool {
        if id == target {
            return false;
        }
        if size == 0 || size > size_limit {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let u = self.units[ui];
        // Boarding a friendly vehicle never transfers control of a passenger.
        if u.side != side || u.hp <= 0 {
            return false;
        }
        // A non-partner is not a board target at all, even when full or
        // moving. Only eligible riders can receive the no-room cursor.
        if side == SIDE_PLAYER
            && !self
                .index_of(target)
                .is_some_and(|ti| self.mutual_order_partners(ui, ti))
        {
            return false;
        }
        // Passengers stay restricted even for campaign air carriers.
        if u.kind == KIND_BASE
            || self.agents[ui].mobility == MOBILITY_FLY
            || self.agents[ui].motion.bridge_fall != 0
        {
            return false;
        }
        if self.bunker_vehicle_link(ui).is_some()
            || self.is_carried(id)
            || self.transport_pending_passenger(id)
        {
            return false;
        }
        if self.transport_is_active_carrier(id) {
            return false;
        }
        if self.transport_blocked_by_control(id) {
            return false;
        }
        true
    }

    /// A land passenger walks onto the reserved carrier's cell. A ship
    /// across an unwalkable shoreline, or a scripted transfer, stays adjacent.
    fn walk_onto_carrier(&self, ui: usize, ti: usize) -> bool {
        let carrier = self.units[ti];
        self.is_walking_infantry(ui)
            && self
                .move_surface(
                    carrier.x,
                    carrier.y,
                    self.agents[ui].mobility,
                    Some(self.units[ui].id),
                )
                .is_some_and(|(_, deck)| deck == self.unit_on_bridge(carrier.id))
    }

    /// Route to the near side of an occupied host, then admit one reserved
    /// rider at a time. Other movers still see a solid vehicle in the cell.
    pub(super) fn boarding_step(&self, ui: usize, goal: (i32, i32)) -> Option<BoardingStep> {
        if self.transport.pending.is_empty() || !self.is_walking_infantry(ui) {
            return None;
        }
        let u = self.units[ui];
        let index =
            self.transport.pending.iter().position(|p| {
                p.player && p.passenger_id == u.id && (p.follow_x, p.follow_y) == goal
            })?;
        let target = self.transport.pending[index].carrier_id;
        let ti = self.index_of(target)?;
        let host = self.units[ti];
        if host.hp <= 0 || (host.x, host.y) != goal || !self.transport_carrier_idle(ti) {
            return Some(BoardingStep::Wait);
        }
        if !self.walk_onto_carrier(ui, ti) {
            return None;
        }
        let distance = chebyshev(u.x, u.y, host.x, host.y);
        if distance > 1 {
            let x = host.x + (u.x - host.x).signum() * i32::from((u.x - host.x).abs() == distance);
            let y = host.y + (u.y - host.y).signum() * i32::from((u.y - host.y).abs() == distance);
            return Some(BoardingStep::Approach(x, y));
        }
        if self.transport.pending[..index]
            .iter()
            .any(|p| p.carrier_id == target)
        {
            return Some(BoardingStep::Wait);
        }
        let deck = self.unit_on_bridge(target);
        let cell = self.cell_index(host.x, host.y)?;
        if self.deck_mark(cell, deck && self.high_deck_at(cell)) != ti as u32 + 1 {
            return Some(BoardingStep::Wait);
        }
        Some(BoardingStep::Enter { deck })
    }

    /// Queue a walking passenger through the arrival stride. Caller already validated.
    /// `player` marks reservations that revoke on host motion / cell change.
    fn commit_board_one(
        &mut self,
        ui: usize,
        size: u8,
        target: u32,
        (capacity, size_limit): (u8, u8),
        (cx, cy): (i32, i32),
        player: bool,
    ) {
        // Legal board undeploys first so cargo never stores a braced stance.
        self.leave_stance(ui);
        let id = self.units[ui].id;
        let dist = chebyshev(self.units[ui].x, self.units[ui].y, cx, cy);
        let walking = player
            && self
                .index_of(target)
                .is_some_and(|ti| self.walk_onto_carrier(ui, ti));
        if dist <= 1 && !walking {
            // Adjacent board is a real embark (not Full preload).
            self.embark_at(ui, size, target, true);
        } else {
            self.transport.pending.push(PendingBoard {
                passenger_id: id,
                size,
                carrier_id: target,
                capacity,
                size_limit,
                player,
                origin_x: cx,
                origin_y: cy,
                follow_x: cx,
                follow_y: cy,
            });
            self.ensure_board_move(ui, cx, cy);
            if walking {
                self.begin_ingress(ui);
            }
        }
    }

    /// Controlled victims and units currently controlling others cannot board.
    fn transport_blocked_by_control(&self, id: u32) -> bool {
        if self.is_controlled(id) {
            return true;
        }
        self.control_links().any(|(controller, _)| controller == id)
    }

    fn transport_is_active_carrier(&self, id: u32) -> bool {
        self.transport.cargo.iter().any(|e| e.carrier_id == id)
            || self.transport.pending.iter().any(|p| p.carrier_id == id)
    }

    pub(super) fn transport_occupied_size(&self, carrier: u32) -> u32 {
        let mut total: u32 = 0;
        for e in &self.transport.cargo {
            if e.carrier_id == carrier {
                total = total.saturating_add(u32::from(e.size));
            }
        }
        for p in &self.transport.pending {
            if p.carrier_id == carrier {
                total = total.saturating_add(u32::from(p.size));
            }
        }
        total
    }

    fn transport_occupied_size_excluding_pending(&self, carrier: u32, skip: usize) -> u32 {
        let mut total: u32 = 0;
        for e in &self.transport.cargo {
            if e.carrier_id == carrier {
                total = total.saturating_add(u32::from(e.size));
            }
        }
        for (i, p) in self.transport.pending.iter().enumerate() {
            if i == skip {
                continue;
            }
            if p.carrier_id == carrier {
                total = total.saturating_add(u32::from(p.size));
            }
        }
        total
    }

    fn ensure_board_move(&mut self, ui: usize, cx: i32, cy: i32) {
        match self.agents[ui].order {
            Order::Move { x, y } if x == cx && y == cy => {}
            _ => {
                self.agents[ui].order = Order::Move { x: cx, y: cy };
                self.agents[ui].retaliate = false;
                self.agents[ui].maneuver = Maneuver::None;
            }
        }
    }

    /// A temporary change of commander cancels incomplete boarding and
    /// stale firing orders. Existing passengers keep their owner and reload.
    pub(super) fn clear_carrier_orders(&mut self, id: u32) {
        for i in (0..self.transport.pending.len()).rev() {
            let p = self.transport.pending[i];
            if p.carrier_id == id || p.passenger_id == id {
                self.release_pending_at(i);
            }
        }
        for entry in &mut self.transport.cargo {
            if entry.carrier_id != id || entry.depot {
                continue;
            }
            entry.agent.order = Order::Idle;
            entry.agent.retaliate = false;
            entry.agent.scan.visit = self.tick;
        }
    }

    /// Free a reservation seat; stop only the follow Move started for that seat.
    fn release_pending_at(&mut self, index: usize) {
        let pending = self.transport.pending.remove(index);
        if let Some(ui) = self.index_of(pending.passenger_id) {
            self.agents[ui].ingress_visit = 0;
            self.clear_board_follow(ui, pending.follow_x, pending.follow_y);
            if pending.player
                && self.is_walking_infantry(ui)
                && let Some(ti) = self.index_of(pending.carrier_id)
                && self.units[ti].hp > 0
                && (self.units[ui].x, self.units[ui].y) == (self.units[ti].x, self.units[ti].y)
            {
                self.abort_boarding_step(ui);
            }
        }
    }

    /// A stop or replacement order during the final stride must release
    /// the occupied host without erasing its mark or covering another unit.
    fn abort_boarding_step(&mut self, ui: usize) {
        let u = self.units[ui];
        let motion = &self.agents[ui].motion;
        let mode = self.agents[ui].mobility;
        let (x, y) = (i32::from(motion.from_x), i32::from(motion.from_y));
        let previous = self
            .move_surface(x, y, mode, Some(u.id))
            .and_then(|(cell, deck)| {
                (self.deck_mark(cell, deck && self.high_deck_at(cell)) == 0).then_some((x, y, deck))
            });
        let Some((x, y, deck)) = previous.or_else(|| {
            self.first_free_adjacent_open_for(u.x, u.y, mode)
                .map(|(x, y)| (x, y, false))
        }) else {
            return;
        };
        self.infantry_release_at(u.id, u.x, u.y);
        self.units[ui].x = x;
        self.units[ui].y = y;
        self.write_bridge_flag(ui, deck);
        let agent = &mut self.agents[ui];
        agent.move_cooldown = 0;
        agent.motion.stride = 0;
        agent.motion.walk = Some(Default::default());
        agent.motion.walk_arrival = 0;
        self.occ_dirty = true;
        self.ensure_occupancy();
    }

    /// Clear the board-follow Move only; leave later player orders untouched.
    fn clear_board_follow(&mut self, ui: usize, follow_x: i32, follow_y: i32) {
        match self.agents[ui].order {
            Order::Move { x, y } if x == follow_x && y == follow_y => {
                self.agents[ui].order = Order::Idle;
                self.agents[ui].retaliate = false;
                self.clear_maneuver(ui);
            }
            _ => {}
        }
    }

    /// First free Chebyshev-adjacent cell (8-neighborhood). Does not spiral
    /// across blocked terrain to distant openings.
    ///
    /// Same-layer emptiness only (baseline EvacuateTransportTask / findObstacles):
    /// ground riders may land under an air occupant, but must not soft-stack onto
    /// another ground infantry cell — that would empty a fully ring-blocked hold.
    fn first_free_adjacent_open_for(&self, x: i32, y: i32, mode: u8) -> Option<(i32, i32)> {
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let cx = x.saturating_add(dx);
                let cy = y.saturating_add(dy);
                if !self.terrain_passable(cx, cy, mode) {
                    continue;
                }
                let i = self.cell_index(cx, cy)?;
                if self.exit_layer_free(i, mode) {
                    return Some((cx, cy));
                }
            }
        }
        None
    }

    /// Whether `cell` is free on `mode`'s occupancy layer.
    ///
    /// A non-zero mark that points at a unit on the *other* layer (stale
    /// ground mark after an air lift, or the reverse) does not block exit —
    /// dual-layer stacks must still accept a ground unload under a flyer.
    fn exit_layer_free(&self, cell: usize, mode: u8) -> bool {
        let mark = self.layer_mark(cell, mode);
        if mark == 0 {
            return true;
        }
        let ui = (mark as usize).saturating_sub(1);
        if ui >= self.units.len() || self.units[ui].hp <= 0 {
            return true;
        }
        let hold_air = self.agents[ui].mobility == MOBILITY_FLY;
        let want_air = mode == MOBILITY_FLY;
        // Cross-layer stale mark: treat as free for the requested mode.
        hold_air != want_air
    }

    /// Pull unit `ui` into cargo for `carrier_id`. Incremental occupancy update
    /// (clear + remap) avoids a full-map rebuild; clears stale orders.
    /// Takes ownership via `remove` (Agent is not `Copy`).
    /// Ability row leaves the dense table with the rider so id alignment survives.
    ///
    /// `record_enter`: real board / garrison arrival records one campaign
    /// [`super::CampaignEvent::Enter`] per rider. Full (instant) preload passes
    /// `false` so spawn-time cargo does not raise EnteredBy.
    pub(super) fn embark_at(&mut self, ui: usize, size: u8, carrier_id: u32, record_enter: bool) {
        let actor = self.units[ui].id;
        self.leave_stance(ui);
        self.ensure_occupancy();
        // Board: release sub-cell before vacating so a same-cell stayer is not covered.
        if self.units[ui].kind == KIND_INFANTRY {
            let (x, y) = (self.units[ui].x, self.units[ui].y);
            self.infantry_release_at(actor, x, y);
        }
        // Clear then remap later indices before remove so occ marks stay coherent.
        self.occ_clear_unit_cells(ui);
        let n = self.units.len();
        for i in (ui + 1)..n {
            self.occ_remap_unit_index(i, i - 1);
        }
        // Pad ability rows before ordered remove so take_row hits the same index as units.
        self.abilities.ensure_len(self.units.len());
        let mut unit = self.units.remove(ui);
        let mut agent = self.agents.remove(ui);
        let ability = self.abilities.take_row(ui);
        agent.order = Order::Idle;
        agent.retaliate = false;
        agent.maneuver = Maneuver::None;
        agent.engineer_target = None;
        agent.garrison_target = None;
        agent.facility_ingress = None;
        agent.ingress_visit = 0;
        agent.scan.ordered();
        agent.scan.visit = self.tick;
        // Preserve id / hp / kind / spec / mobility inside limbo.
        unit.hp = unit.hp.max(1);
        let (lx, ly, lm) = self
            .index_of(carrier_id)
            .map(|ti| (self.units[ti].x, self.units[ti].y, self.agents[ti].mobility))
            .unwrap_or((unit.x, unit.y, MOBILITY_FLY));
        self.transport.cargo.push(CargoEntry {
            carrier_id,
            depot: false,
            size,
            unit,
            agent,
            ability,
            port: [0; 3],
            last_x: lx,
            last_y: ly,
            last_mobility: lm,
        });
        self.clear_stale_attack_orders();
        if record_enter {
            self.record_campaign_event(super::CampaignEvent::Enter {
                target: carrier_id,
                actor,
            });
        }
        if record_enter {
            self.note_absorber_transfer(carrier_id, Some((unit.x, unit.y)));
        }
        // First passenger (or mode change) drives Gunner IFV weapon swap.
        self.refresh_gunner(carrier_id);
    }

    /// Restore one limbo passenger of `carrier` onto a caller-validated empty cell.
    /// LIFO (last boarded first), matching vehicle unload / building evacuate.
    pub(super) fn exit_passenger(&mut self, carrier: u32, x: i32, y: i32) -> bool {
        self.exit_passenger_at(carrier, x, y, None)
    }

    /// Consumed passengers must leave cargo before carrier-loss evacuation.
    /// Boarding prevents loaded transports from boarding another transport.
    pub(super) fn recycle_cargo(&mut self, carrier: u32) -> u32 {
        let mut sum = 0u32;
        while let Some(i) = self
            .transport
            .cargo
            .iter()
            .rposition(|e| e.carrier_id == carrier && !e.depot)
        {
            let e = self.transport.cargo.remove(i);
            if e.unit.hp <= 0 {
                continue;
            }
            sum =
                sum.saturating_add(self.recycling_value(e.unit.side, &e.agent, e.ability.type_key));
            self.record_campaign_event(super::CampaignEvent::Consumed { id: e.unit.id });
        }
        sum
    }

    pub(super) fn cargo_head(&self, carrier: u32) -> Option<Unit> {
        self.transport
            .cargo
            .iter()
            .rfind(|e| !e.depot && e.carrier_id == carrier)
            .map(|e| e.unit)
    }

    pub(super) fn exit_passenger_at(
        &mut self,
        carrier: u32,
        x: i32,
        y: i32,
        sub: Option<u8>,
    ) -> bool {
        let Some(ci) = self
            .transport
            .cargo
            .iter()
            .rposition(|e| e.carrier_id == carrier)
        else {
            return false;
        };
        let entry = self.transport.cargo.remove(ci);
        self.restore_passenger_at(entry.unit, entry.agent, entry.ability, x, y, sub);
        if let Some(i) = self.index_of(carrier).filter(|&i| self.is_shelter_unit(i)) {
            self.remove_firing_seat(i);
        } else {
            self.refresh_gunner(carrier);
        }
        true
    }

    pub fn configure_elite_occupant(&mut self, type_key: u16, weapon: WeaponSpec, gun: Ballistics) {
        self.transport
            .elite_occupants
            .entry(type_key)
            .or_insert((weapon, gun));
    }

    /// Physical seats stay in boarding order, even as the firing index advances.
    pub(super) fn occupant_weapon(
        &self,
        building: usize,
        port: u8,
    ) -> Option<(WeaponSpec, Ballistics)> {
        let carrier = self.units[building].id;
        let slot = self.transport.firing_occupant(carrier, port)?;
        let entry = &self.transport.cargo[slot];
        let crew = entry.agent.quarters.as_deref()?;
        let house = self.agents[building].quarters.as_deref()?;
        let mut loadout = if house.building_reports && house.weapon.is_some() {
            (house.weapon?, house.ballistics)
        } else if entry.ability.veteran.level == super::VeteranLevel::Elite
            && let Some(pair) = self.transport.elite_occupants.get(&entry.ability.type_key)
        {
            *pair
        } else {
            (crew.weapon?, crew.ballistics)
        };
        let [x, y, _] = self
            .abilities
            .rows
            .get(building)
            .and_then(|row| self.transport.ports.get(&row.type_key))
            .and_then(|ports| ports.get(usize::from(port)))
            .copied()
            .unwrap_or_default();
        loadout.1.mount = super::GunMount {
            building: true,
            turret_xy: [x, y],
            ..Default::default()
        };
        Some(loadout)
    }

    fn restore_passenger(
        &mut self,
        unit: Unit,
        agent: Agent,
        ability: UnitAbility,
        x: i32,
        y: i32,
    ) {
        self.restore_passenger_at(unit, agent, ability, x, y, None);
    }

    fn restore_passenger_at(
        &mut self,
        mut unit: Unit,
        mut agent: Agent,
        ability: UnitAbility,
        x: i32,
        y: i32,
        sub: Option<u8>,
    ) {
        unit.x = x;
        unit.y = y;
        if unit.hp <= 0 {
            unit.hp = 1;
        }
        agent.order = Order::Idle;
        agent.scan.ordered();
        agent.retaliate = false;
        agent.maneuver = Maneuver::None;
        let id = unit.id;
        let kind = unit.kind;
        let pos = self.units.partition_point(|u| u.id < id);
        self.units.insert(pos, unit);
        self.agents.insert(pos, agent);
        self.activate_object(pos);
        // A player's order lets the riders out between two steps.
        self.agents[pos].placed = self.tick;
        // occ_note_insert pads a default ability row; replace with the limbo-owned row
        // so veteran / purchase / auto-repair stay aligned with this id after exit.
        self.occ_note_insert(pos, x, y);
        if pos < self.abilities.rows.len() {
            self.abilities.rows[pos] = ability;
        }
        // Unload: claim a free sub-cell; never overwrite a stayer on the exit tile.
        if kind == KIND_INFANTRY {
            let _ = self.infantry_claim_at(id, x, y, sub);
        }
    }

    /// Decrement limbo passenger fire cooldowns (roster tick_cooldowns skips cargo).
    /// Also refreshes last-known carrier cell for post-cull escape.
    fn tick_cargo_cooldowns(&mut self) {
        for e in &mut self.transport.cargo {
            if e.agent.cooldown > 0 {
                e.agent.cooldown -= 1;
            }
        }
        // Snapshot living carrier cells so same-tick combat kills can still eject.
        let mut i = 0;
        while i < self.transport.cargo.len() {
            let carrier = self.transport.cargo[i].carrier_id;
            if let Some(ti) = self.index_of(carrier) {
                if self.units[ti].hp > 0 {
                    self.transport.cargo[i].last_x = self.units[ti].x;
                    self.transport.cargo[i].last_y = self.units[ti].y;
                    self.transport.cargo[i].last_mobility = self.agents[ti].mobility;
                }
            }
            i += 1;
        }
    }

    /// Every admission, exit and rider rebind selects the first live passenger.
    fn refresh_gunner(&mut self, carrier: u32) {
        self.refresh_ports(carrier);
        let Some(i) = self.index_of(carrier) else {
            return;
        };
        if self.units[i].hp <= 0 || self.agents[i].gunner.is_none() {
            return;
        }
        let mode = self
            .transport
            .firing_occupant(carrier, 0)
            .map_or(0, |slot| self.transport.cargo[slot].agent.rider.ifv_mode);
        let elite = self
            .abilities
            .rows
            .get(i)
            .is_some_and(|row| row.veteran.is_elite());
        self.agents[i].install_gunner(mode, elite);
    }

    /// Run after resetting the combat view and before resolving the other shots.
    /// Passenger and carrier cooldowns are independent, even during a turn.
    pub(super) fn tick_open_topped(&mut self) {
        if self.transport.open_topped.is_empty()
            || self.transport.cargo.is_empty()
            || self.winner.is_some()
        {
            return;
        }
        let mut ready = core::mem::take(&mut self.transport.ready);
        ready.clear();
        let cargo = &self.transport.cargo;
        for (i, entry) in cargo.iter().enumerate() {
            if entry.unit.hp > 0
                && entry.agent.cooldown == 0
                && self
                    .transport
                    .open_topped
                    .binary_search(&entry.carrier_id)
                    .is_ok()
            {
                ready.push(i);
            }
        }
        ready.sort_unstable_by_key(|&i| (cargo[i].carrier_id, cargo[i].unit.id));
        let mut indexed = false;
        for &ci in &ready {
            // The cargo owns the weapon action, even though its carrier
            // supplies the position. A lost contact cancels the wind-up.
            let scan = &mut self.transport.cargo[ci].agent.scan;
            let prior = (
                core::mem::take(&mut scan.firing_at_id),
                core::mem::take(&mut scan.fire_at),
            );
            let entry = &self.transport.cargo[ci];
            let Some(ui) = self.index_of(entry.carrier_id) else {
                continue;
            };
            let carrier = self.units[ui];
            if carrier.hp <= 0
                || self.is_warped(carrier.id)
                || self.agents[ui].motion.bridge_fall != 0
            {
                continue;
            }
            let id = entry.unit.id;
            let assigned = match self.agents[ui].order {
                Order::Attack { target } | Order::Guard { target } => Some(target),
                _ => None,
            };
            let previous = match entry.agent.order {
                Order::Attack { target } => Some(target),
                _ => None,
            };
            let mut aim = [assigned, previous]
                .into_iter()
                .flatten()
                .find_map(|target| {
                    let vi = self.index_of(target)?;
                    self.opentop_weapon(ci, ui, vi).map(|payload| (vi, payload))
                });
            if aim.is_none() && !entry.agent.no_passive && self.tick >= entry.agent.scan.visit {
                let Some(spec) = entry.agent.spec.as_ref() else {
                    continue;
                };
                let base = entry
                    .agent
                    .rider_secondary()
                    .map_or(spec.range_256, |(w, _)| spec.range_256.max(w.range_256));
                let reach = base.max(entry.agent.target_range(base, true));
                let radius = reach.max(0).saturating_add(255) / 256;
                let radius = radius.saturating_add(if carrier.kind == KIND_BASE {
                    self.transport.bunker_range_bonus
                } else {
                    self.transport.open_range_bonus
                });
                self.transport.cargo[ci].agent.scan.visit =
                    self.tick.saturating_add(u32::from(self.targeting_delay));
                if !indexed {
                    self.prepare_targeting_index();
                    indexed = true;
                }
                aim = self.nearest_hostile_from_cell(ui, radius, |vi| {
                    let payload = self.opentop_weapon(ci, ui, vi)?;
                    let armor = usize::from(self.agents[vi].spec.map_or(0, |s| s.armor).min(10));
                    if !Self::verses_worthwhile(&payload.1.verses, armor) {
                        return None;
                    }
                    let rider = &self.transport.cargo[ci].agent;
                    // The transport bonus extends an assigned firing solution.
                    // New psychic contacts use the occupant's own guard radius.
                    if payload.0 == 0 && rider.special.capacity != 0 {
                        let base = rider.spec.as_ref()?.range_256;
                        let guard = match rider.guard_range_256 {
                            0 => base,
                            range => base.min(range),
                        };
                        if !self.vehicle_reach(ui, vi).allows(
                            guard,
                            payload.2.minimum_256,
                            payload.2.style == 1,
                        ) {
                            return None;
                        }
                    }
                    Some(payload)
                });
            }
            let Some((vi, (slot, weapon, gun))) = aim else {
                self.transport.cargo[ci].agent.order = Order::Idle;
                continue;
            };
            let entry = &mut self.transport.cargo[ci];
            let target = self.units[vi].id;
            entry.agent.order = Order::Attack { target };
            if carrier.kind == KIND_BASE
                && let Some(turret) = &mut entry.agent.turret
            {
                let foe = self.units[vi];
                let angle = super::turret::yaw32_from_delta(foe.x - carrier.x, foe.y - carrier.y);
                turret.desired_yaw32 = angle;
                turret.yaw32 = super::turret::turn_toward(turret.yaw32, angle, turret.step32);
                if turret.yaw32 != angle && !turret.omni[usize::from(slot)] {
                    continue;
                }
            }
            if entry.unit.kind == KIND_INFANTRY
                && !entry.agent.burst.continues_at(target)
                && !Self::infantry_fireup_ready(
                    &mut entry.agent.scan,
                    self.tick,
                    target,
                    prior,
                    gun.contact_fire_up,
                )
            {
                continue;
            }
            if slot == 0 && entry.agent.special.capacity != 0 {
                entry.agent.cooldown = weapon.rof;
                entry.agent.order = Order::Idle;
                let side = entry.unit.side;
                self.disclose_fire(ui, vi, gun.concealed_fire);
                self.rider_control(id, side, vi);
                continue;
            }
            let mut weapon = weapon;
            let multiplier = if carrier.kind == KIND_BASE {
                weapon.rof = (u32::from(weapon.rof) * 1000
                    / u32::from(self.transport.bunker_rof_1000))
                .clamp(1, u32::from(u16::MAX)) as u16;
                self.transport.bunker_damage_1000
            } else {
                self.transport.open_damage_1000
            };
            self.enqueue_rider_shot(ui, vi, ci, id, slot, weapon, gun, multiplier);
        }
        if indexed {
            self.invalidate_targeting_index();
        }
        self.transport.ready = ready;
    }

    /// The selected slot owns its armour table, minimum, AA extension and
    /// trajectory. Test these before ranking passive contacts.
    fn opentop_weapon(
        &self,
        ci: usize,
        ui: usize,
        vi: usize,
    ) -> Option<(u8, WeaponSpec, Ballistics)> {
        let target = self.units[vi];
        // Riders fire at every enemy of their carrier, and at whatever it was
        // ordered to fire at, whoever owns that.
        if target.hp <= 0
            || !(self.hostile_contact(ui, vi) || self.directed_fire(ui, vi))
            || !self.auto_target_visible(ui, vi)
        {
            return None;
        }
        let entry = &self.transport.cargo[ci];
        let spec = entry.agent.spec.as_ref()?;
        let air = self.air_target(vi);
        let armor = self.agents[vi].spec.map_or(0, |s| s.armor);
        let bonus = if self.units[ui].kind == KIND_BASE {
            self.transport.bunker_range_bonus
        } else {
            self.transport.open_range_bonus
        }
        .saturating_mul(256);
        for slot in 0..=1u8 {
            if entry.agent.rider.open_weapon >= 0 && entry.agent.rider.open_weapon != slot as i8 {
                continue;
            }
            let (w, ballistics) = match slot {
                0 if entry.agent.rider.fire_primary => {
                    (super::primary_weapon(spec), &entry.agent.ballistics[0])
                }
                1 if entry.agent.rider.fire_secondary => {
                    let (weapon, gun) = entry.agent.rider_secondary()?;
                    (super::secondary_weapon(weapon), gun)
                }
                _ => continue,
            };
            if !super::weapon_can_hit(w, air, armor) {
                continue;
            }
            if slot == 0
                && entry.agent.special.capacity != 0
                && !self.rider_can_control(
                    entry.unit.id,
                    entry.unit.side,
                    entry.agent.special.capacity,
                    vi,
                )
            {
                return None;
            }
            let mut gun = *ballistics;
            gun.mount = super::GunMount {
                flh: entry.port,
                hull_fixed: true,
                ..Default::default()
            };
            let range = entry
                .agent
                .target_range(w.range_256, air)
                .saturating_add(bonus);
            if !self
                .vehicle_reach(ui, vi)
                .allows(range, gun.minimum_256, gun.style == 1)
                || !self.has_clear_shot(ui, vi, gun)
            {
                continue;
            }
            let weapon = WeaponSpec {
                targets: w.targets,
                range_256: range,
                damage: w.damage,
                rof: w.rof,
                verses: *w.verses,
            };
            return Some((slot, weapon, gun));
        }
        None
    }
}

fn cargo_entry_max_hp(e: &CargoEntry) -> i32 {
    match e.agent.spec {
        Some(spec) => spec.max_hp.max(0),
        None => default_hp(e.unit.kind),
    }
}

impl Agent {
    pub(super) fn gunner_mode(&self) -> Option<u8> {
        self.gunner.as_ref()?.applied.map(|(mode, _)| mode)
    }

    pub(super) fn install_gunner(&mut self, requested: u8, elite: bool) -> bool {
        let Some(binding) = self.gunner.as_mut() else {
            return false;
        };
        let Some(spec) = self.spec.as_mut() else {
            return false;
        };
        let modes = binding.modes(elite);
        let index = usize::from(requested).min(modes.len() - 1);
        let key = (index as u8, elite);
        if binding.applied == Some(key) {
            return false;
        }
        let mode = &modes[index];
        let primary = mode.weapons[0];
        spec.targets = primary.targets;
        spec.range_256 = primary.range_256;
        spec.damage = primary.damage;
        spec.rof = primary.rof;
        spec.verses = primary.verses;
        spec.secondary = Some(mode.weapons[1]);
        self.ballistics = mode.ballistics;
        self.burst = Default::default();
        binding.applied = Some(key);
        self.refresh_gunner_aim();
        true
    }

    /// Change the mount model and constraints without resetting hull or turret yaw.
    pub(super) fn refresh_gunner_aim(&mut self) {
        let Some(binding) = self.gunner.as_ref() else {
            return;
        };
        let Some((slot, elite)) = binding.applied else {
            return;
        };
        let Some((guided, omni, model)) = binding.modes(elite)[usize::from(slot)].primary_aim
        else {
            return;
        };
        if let Some(turret) = &mut self.turret {
            turret.model = model;
            turret.guided[0] = guided;
            turret.omni[0] = omni;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{KIND_INFANTRY, SIDE_ENEMY, UnitSpec, default_hp};
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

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

    /// Full battle tick so movement cooldowns advance with boarding.
    fn step_approach(b: &mut Battle) {
        b.tick();
    }

    fn walking_boarder(x: i32) -> Battle {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, x, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        // Seed 3 at the recorded boarding command. The next mission
        // interval and the first free quadrant share the scenario stream.
        b.seed_scenario(3);
        for _ in 0..466 {
            b.scenario_rng.next_u32();
        }
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_locomotor(1, super::super::LocomotorKind::Foot));
        assert!(b.configure_motion(1, 100));
        b.seed_infantry_spots(&[(1, 1)]);
        assert_eq!(b.unit_sub_cell(1), Some(0));
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        b
    }

    #[test]
    fn walking_boarder_keeps_the_carrier_solid_and_consumes_the_last_stride() {
        let mut b = walking_boarder(6);
        for (tick, expected_x) in [(1, 5), (21, 4), (47, 3), (73, 2), (99, 1), (123, 1)] {
            while b.tick_count() < tick {
                b.tick();
            }
            let rider = b.units[b.index_of(1).unwrap()];
            assert_eq!((rider.x, rider.y), (expected_x, 1));
            assert_eq!(b.unit_sub_cell(1), Some(4));
            assert_eq!(b.cargo_count(3), 0);
            let cell = b.cell_index(1, 1).unwrap();
            assert_eq!(b.occ[cell], b.index_of(3).unwrap() as u32 + 1);
        }
        b.tick();
        assert!(b.is_carried(1));
        assert_eq!(
            b.occ[b.cell_index(1, 1).unwrap()],
            b.index_of(3).unwrap() as u32 + 1
        );
    }

    #[test]
    fn workers_inside_a_lost_depot_perish_and_field_workers_join_the_attacker() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_TANK, 7, 1),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            ],
            open_map(8, 3),
        );
        b.watch_worker_depot(1);
        b.set_worker(2, true);
        b.set_worker(4, true);
        assert!(b.store_worker(1, 2));
        b.units[0].hp = 0;
        b.record_campaign_event(super::super::CampaignEvent::Destroyed { id: 1, attacker: 3 });
        b.cull_passengers();
        assert!(!b.is_carried(2) && b.index_of(2).is_none());
        let liberator = b.retire_worker_depot(1);
        assert_eq!(liberator, SIDE_ENEMY);
        b.free_worker(4, liberator);
        let i = b.index_of(4).unwrap();
        assert_eq!(b.units[i].side, SIDE_ENEMY);
        assert!(!b.agents[i].worker);
    }

    #[test]
    fn depot_slots_hide_workers_from_ordinary_unload_and_preserve_identity() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_TANK, 7, 1),
            ],
            open_map(8, 3),
        );
        assert!(!b.store_worker(1, 2));
        b.set_worker(2, true);
        let health = b.units()[1].hp;
        assert!(b.store_worker(1, 2));
        assert!(b.is_carried(2));
        assert_eq!(b.passengers().count(), 0);
        assert!(!b.unload_all(1));
        assert!(!b.release_worker(1, 2, 7, 1));
        assert!(b.release_worker(1, 2, 2, 1));
        assert!(!b.is_carried(2));
        assert_eq!(b.units()[1].hp, health);
        assert_eq!(b.units()[1].id, 2);
        assert!(b.agents[1].worker);
    }

    #[test]
    fn cancelling_a_walking_boarder_preserves_both_units_and_releases_the_seat() {
        let mut b = walking_boarder(2);
        b.tick();
        // One centered cell. There is no initial diagonal to a free street spot.
        assert_eq!(b.unit_sub_cell(1), Some(0));
        assert_eq!(b.stride_ticks(1), 25);
        let i = b.index_of(1).unwrap();
        assert_eq!(b.surface_position_at(i).0[..2], [2 * 256, 256]);
        b.cancel_boarding(&[1]);
        assert_eq!(b.transport_occupied_size(3), 0);
        assert!(!b.is_carried(1));
        assert_eq!(b.stride_ticks(1), 0);
        for (id, x) in [(1, 2), (3, 1)] {
            let i = b.index_of(id).unwrap();
            assert_eq!((b.units[i].x, b.units[i].y), (x, 1));
            assert_eq!(b.occ[b.cell_index(x, 1).unwrap()], i as u32 + 1);
        }
    }

    #[test]
    fn adjacent_board_removes_from_roster_and_unload_restores_ordered() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));
        assert_eq!(b.carried_count(), 2);
        assert!(b.index_of(1).is_none());
        assert!(b.index_of(2).is_none());
        assert!(b.index_of(3).is_some());
        let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
        assert_eq!(cargo, vec![(3, 1), (3, 2)]);

        assert!(b.unload(3));
        assert_eq!(b.carried_count(), 0);
        assert!(!b.is_carried(1));
        let ids: Vec<_> = b.units().iter().map(|u| u.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 9], "restore keeps global id order");
        // Unloaded cells must not overlap each other or the carrier.
        let p1 = b.units()[b.index_of(1).unwrap()];
        let p2 = b.units()[b.index_of(2).unwrap()];
        let tank = b.units()[b.index_of(3).unwrap()];
        assert!(!(p1.x == p2.x && p1.y == p2.y));
        assert!(!(p1.x == tank.x && p1.y == tank.y));
        assert!(!(p2.x == tank.x && p2.y == tank.y));
    }

    #[test]
    fn every_entry_on_the_map_restarts_the_placement_age() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 5, 3),
            ],
            open_map(6, 4),
        );
        let age = |b: &Battle, id| b.placement_age_at(b.index_of(id).unwrap());
        for expected in 1..=5 {
            b.tick();
            assert_eq!(age(&b, 1), Some(expected));
        }
        assert!(b.reinforce(u(10, SIDE_PLAYER, KIND_TANK, 4, 0)));
        assert_eq!(age(&b, 10), Some(1));
        assert!(b.board(&[(1, 1)], 3, 5, 1));
        assert!(b.is_carried(1));
        b.tick();
        assert_eq!((age(&b, 3), age(&b, 10)), (Some(6), Some(2)));
        assert!(b.unload(3));
        assert_eq!((age(&b, 1), age(&b, 3)), (Some(0), Some(6)));
        assert_eq!(b.placement_age_at(9), None);
    }

    #[test]
    fn distant_passenger_paths_then_boards() {
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 7, 1),
            ],
            open_map(10, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(!b.is_carried(1));
        assert!(b.transport_pending_passenger(1));
        let mut boarded = false;
        for _ in 0..80 {
            step_approach(&mut b);
            if b.is_carried(1) {
                boarded = true;
                break;
            }
        }
        assert!(boarded, "distant infantry must reach and embark");
        assert_eq!(b.carried_count(), 1);
        assert!(b.unload(3));
        assert!(b.index_of(1).is_some());
    }

    #[test]
    fn capacity_counts_size_and_size_limit_rejects() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(
            !b.board(&[(1, 2)], 3, 5, 1),
            "size above size_limit must reject"
        );
        assert!(b.index_of(1).is_some());
        assert!(!b.board(&[(1, 1), (2, 1)], 3, 1, 1), "overload rejects");
        assert_eq!(b.carried_count(), 0);
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert_eq!(b.carried_count(), 1);
        assert!(
            !b.board(&[(2, 1)], 3, 1, 1),
            "second passenger exceeds capacity"
        );
        assert!(b.index_of(2).is_some());
    }

    #[test]
    fn atomic_reject_foreign_dead_building_flyer_self() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(4, SIDE_PLAYER, KIND_BASE, 3, 1),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            ],
            open_map(6, 4),
        );
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(!b.board(&[(2, 1)], 3, 4, 1), "enemy passenger");
        assert!(!b.board(&[(4, 1)], 3, 4, 1), "building passenger");
        assert!(!b.board(&[(5, 1)], 3, 4, 1), "flyer passenger");
        assert!(!b.board(&[(3, 1)], 3, 4, 1), "carrier cannot board self");
        assert!(!b.board(&[(1, 1)], 2, 4, 1), "enemy carrier");
        let dead = b.index_of(1).unwrap();
        b.units[dead].hp = 0;
        assert!(!b.board(&[(1, 1)], 3, 4, 1), "dead passenger");
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(5).is_some());
    }

    #[test]
    fn cancel_boarding_clears_pending_without_embark() {
        let mut b = Battle::new(
            10,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
            ],
            open_map(10, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(1));
        b.cancel_boarding(&[1]);
        assert!(!b.transport_pending_passenger(1));
        assert!(!b.is_carried(1));
        assert!(b.order_idle(1));
    }

    #[test]
    fn carrier_destroyed_ejects_ground_cargo_on_cull_passengers() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 1);
        // Seed last-known cell (boarding tick), then combat-kill + cull.
        b.tick_boarding();
        let ti = b.index_of(3).unwrap();
        b.units[ti].hp = 0;
        b.cull_dead();
        b.cull_passengers();
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(1).is_some(), "ground cull escape restores rider");
        assert!(b.index_of(3).is_none());
    }

    #[test]
    fn reboard_same_unit_after_unload_and_fresh_battle_empty() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.unload(3));
        assert!(b.board(&[(1, 1)], 3, 4, 1), "same unit may board again");
        assert_eq!(b.carried_count(), 1);

        let fresh = Battle::new(
            3,
            3,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(3, 3),
        );
        assert_eq!(fresh.carried_count(), 0);
        assert!(fresh.passengers().next().is_none());
    }

    #[test]
    fn nesting_carrier_with_cargo_rejected_as_passenger() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 2, 4, 1));
        assert!(
            !b.board(&[(2, 1)], 3, 4, 1),
            "tank that already carries must not nest"
        );
        assert_eq!(b.carried_count(), 1);
        assert!(b.index_of(2).is_some());
    }

    #[test]
    fn boarding_does_not_expire_on_long_routes_or_in_the_adjacent_queue() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            ],
            open_map(12, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 2, 1));
        let first = b.index_of(1).unwrap();
        let second = b.index_of(2).unwrap();
        b.units[second].x = 9;
        b.agents[second].order = Order::Idle;
        b.tick += 10_000;
        b.tick_boarding();
        assert_eq!(b.transport_occupied_size(3), 2);
        for x in 1..9 {
            b.units[first].x = x;
            b.tick += 10_000;
            b.tick_boarding();
            assert!(b.transport_pending_passenger(1));
            assert!(b.transport_pending_passenger(2));
        }
        b.units[first].x = 9;
        b.tick += 10_000;
        b.tick_boarding();
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));
    }

    #[test]
    fn far_block_keeps_the_move_and_reservation_until_the_route_reopens() {
        let mut blocked = open_map(12, 1);
        blocked[1] = true;
        let mut b = Battle::new(
            12,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            ],
            blocked,
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        b.tick += 10_000;
        b.resolve_movement();
        b.tick_boarding();
        assert!(b.transport_pending_passenger(1));
        assert_eq!(b.transport_occupied_size(3), 1);
        b.blocked[1] = false;
        b.invalidate_path_caches();
        for _ in 0..100 {
            b.tick();
            if b.is_carried(1) {
                break;
            }
        }
        assert!(b.is_carried(1));
    }

    #[test]
    fn settled_move_behind_a_wall_releases_the_seat() {
        let mut b = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(3, SIDE_PLAYER, KIND_TANK, 2, 1),
            ],
            vec![false, true, false, false, true, false, false, true, false],
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert!(b.transport_pending_passenger(1));
        assert!(!b.board(&[(2, 1)], 3, 1, 1));
        // The carrier occupies the requested goal. Movement may first approach
        // its open neighbour, then settle at the best reachable cell on this
        // side of the wall. Run the actual stride and boarding phases together.
        let ui = b.index_of(1).unwrap();
        for _ in 0..(2 * u32::from(b.unit_move_period(ui)) + 3) {
            b.tick();
            assert!(!b.is_carried(1));
            assert_eq!(b.units[b.index_of(1).unwrap()].x, 0);
            if b.order_idle(1) {
                break;
            }
            assert!(b.transport_pending_passenger(1));
            assert_eq!(b.transport_occupied_size(3), 1);
        }
        assert!(b.order_idle(1), "movement must settle on the sealed side");
        assert!(!b.transport_pending_passenger(1));
        assert_eq!(b.transport_occupied_size(3), 0);
        assert!(b.board(&[(2, 1)], 3, 1, 1));
        assert!(b.is_carried(2));
    }

    #[test]
    fn tick_boarding_empty_is_noop() {
        let mut b = Battle::new(
            3,
            3,
            vec![u(3, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(3, 3),
        );
        b.set_campaign(true);
        b.tick_boarding();
        b.cull_passengers();
        assert_eq!(b.carried_count(), 0);
    }

    #[test]
    fn unload_keeps_remaining_when_map_full() {
        // 2×1: after both board, only the tank cell is free to leave — one seat left.
        let mut b = Battle::new(
            2,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 0),
            ],
            open_map(2, 1),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert_eq!(b.carried_count(), 2);
        assert!(b.unload(3));
        assert_eq!(b.carried_count(), 1, "one passenger remains when no space");
        assert_eq!(b.units().len(), 2);
    }

    #[test]
    fn pending_passenger_rejected_as_carrier_reverse_nesting() {
        // Tank 2 is approaching tank 3; it must not accept boarders meanwhile.
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 8, 1),
            ],
            open_map(10, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(2, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(2));
        assert!(
            !b.board(&[(1, 1)], 2, 4, 1),
            "unit waiting to board cannot serve as carrier"
        );
        assert!(!b.is_carried(1));
        assert!(b.index_of(1).is_some());
        assert!(b.transport_pending_passenger(2));
    }

    #[test]
    fn headcount_above_capacity_rejects_without_mutation() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(4, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        assert!(
            !b.board(&[(1, 1), (2, 1), (3, 1)], 4, 2, 1),
            "three riders into capacity-2 must reject by headcount"
        );
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(1).is_some());
        assert!(b.index_of(2).is_some());
        assert!(b.index_of(3).is_some());
    }

    #[test]
    fn unload_does_not_cross_walls_to_distant_open_cell() {
        // Tank at (2,1); wall the 8-neighborhood; leave a free cell at (4,1).
        let w = 5;
        let h = 3;
        let mut blocked = open_map(w, h);
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let x = 2 + dx;
                let y = 1 + dy;
                if x >= 0 && y >= 0 && x < w && y < h {
                    blocked[(y * w + x) as usize] = true;
                }
            }
        }
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 2, 1),
            ],
            blocked,
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 1);
        assert!(b.unload(3));
        assert_eq!(
            b.carried_count(),
            1,
            "passenger must stay aboard when adjacent ring is walled"
        );
        assert!(b.index_of(1).is_none());
    }

    #[test]
    fn unload_lands_only_on_adjacent_cells() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert!(b.unload(3));
        assert_eq!(b.carried_count(), 0);
        let tank = b.units()[b.index_of(3).unwrap()];
        for id in [1u32, 2] {
            let p = b.units()[b.index_of(id).unwrap()];
            let dist = chebyshev(p.x, p.y, tank.x, tank.y);
            assert_eq!(dist, 1, "unloaded unit {id} must sit on adjacent ring");
        }
    }

    #[test]
    fn board_leaves_stance_before_embark() {
        use super::super::{TARGETS_ALL, UnitSpec, WeaponSpec};
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        let dual = UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: 3 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 12,
                rof: 10,
                verses: [1000; 11],
            }),
        };
        assert!(b.configure(1, dual));
        assert!(b.configure_stance(1, true));
        assert!(b.toggle_stance(1));
        assert!(b.is_deployed(1));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        assert!(b.unload(3));
        assert!(!b.is_deployed(1), "board must undeploy before cargo");
    }

    #[test]
    fn scenario_cargo_transfer_hits_only_listed_and_survives_unload() {
        use super::super::SIDE_ALLY;
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        // Roster unit 9 and missing 99 must not count; only listed cargo hits.
        let hit = b.scenario_cargo(&[1, 9, 99], Some(SIDE_ENEMY));
        assert_eq!(hit, vec![1]);
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));
        let cargo_sides: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
        assert_eq!(cargo_sides, vec![(1, SIDE_ENEMY), (2, SIDE_PLAYER)]);

        assert!(b.unload(3));
        assert_eq!(b.units()[b.index_of(1).unwrap()].side, SIDE_ENEMY);
        assert_eq!(b.units()[b.index_of(2).unwrap()].side, SIDE_PLAYER);

        // Ally transfer of already-unloaded unit is ignored (not in cargo).
        assert!(b.scenario_cargo(&[1], Some(SIDE_ALLY)).is_empty());
    }

    #[test]
    fn scenario_cargo_delete_spares_other_passengers() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        let hit = b.scenario_cargo(&[1], None);
        assert_eq!(hit, vec![1]);
        assert!(!b.is_carried(1));
        assert!(b.is_carried(2));
        assert_eq!(b.carried_count(), 1);
        assert!(b.index_of(1).is_none(), "deleted cargo must not restore");
        assert!(b.unload(3));
        assert!(b.index_of(2).is_some());
        assert_eq!(b.units()[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    }

    #[test]
    fn scenario_cargo_invalid_side_and_empty_are_noop() {
        use super::super::SIDE_NEUTRAL;
        let mut empty = Battle::new(
            3,
            3,
            vec![u(3, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(3, 3),
        );
        assert!(empty.scenario_cargo(&[1], Some(SIDE_ENEMY)).is_empty());
        assert!(empty.scenario_cargo(&[1], None).is_empty());

        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.scenario_cargo(&[1], Some(SIDE_NEUTRAL)).is_empty());
        assert!(b.scenario_cargo(&[1], Some(9)).is_empty());
        assert_eq!(b.carried_count(), 1);
        let side = b.passengers().next().unwrap().1.side;
        assert_eq!(side, SIDE_PLAYER);
    }

    #[test]
    fn player_board_keeps_side_and_rejects_flyer_carrier() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(4, SIDE_ENEMY, KIND_TANK, 3, 2),
                u(5, SIDE_PLAYER, KIND_TANK, 4, 1),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(
            !b.board(&[(1, 1)], 5, 4, 1),
            "player API must reject flying carriers"
        );
        assert!(
            !b.board(&[(2, 1)], 3, 4, 1),
            "player API rejects enemy passenger"
        );
        assert!(
            !b.board(&[(1, 1)], 4, 4, 1),
            "player API rejects enemy carrier"
        );
        assert!(
            b.board(&[(1, 1)], 3, 4, 1),
            "ground player carrier still works"
        );
        assert_eq!(b.carried_count(), 1);
    }

    #[test]
    fn scenario_board_allows_sides_and_flyer_carrier_not_passenger() {
        use super::super::{SIDE_ALLY, SIDE_NEUTRAL};
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 2),
                u(3, SIDE_ALLY, KIND_INFANTRY, 3, 1),
                u(4, SIDE_ALLY, KIND_TANK, 3, 2),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
                u(6, SIDE_ENEMY, KIND_TANK, 5, 2),
                u(7, SIDE_ENEMY, KIND_INFANTRY, 6, 1),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(6, MOBILITY_FLY));
        assert!(b.set_mobility(7, MOBILITY_FLY));

        assert!(b.scenario_board_one(SIDE_ENEMY, 1, 1, 2, 4, 1));
        assert!(b.is_carried(1));
        assert!(b.scenario_unload_one(SIDE_ENEMY, 2));
        assert!(b.index_of(1).is_some());

        assert!(b.scenario_board_one(SIDE_ALLY, 3, 1, 4, 4, 1));
        assert!(b.is_carried(3));
        assert!(b.scenario_unload_one(SIDE_ALLY, 4));

        assert!(
            b.scenario_board_one(SIDE_ENEMY, 5, 1, 6, 4, 1),
            "scenario allows flying carriers"
        );
        assert!(b.is_carried(5));
        assert!(
            !b.scenario_board_one(SIDE_ENEMY, 7, 1, 2, 4, 1),
            "flyer passengers stay rejected"
        );
        assert!(
            !b.scenario_board_one(SIDE_PLAYER, 1, 1, 2, 4, 1),
            "side mismatch"
        );
        assert!(!b.scenario_board_one(SIDE_NEUTRAL, 1, 1, 2, 4, 1));
        assert!(!b.scenario_unload_one(SIDE_ALLY, 6), "wrong side unload");
        assert!(b.scenario_unload_one(SIDE_ENEMY, 6));
    }

    #[test]
    fn allied_transport_keeps_the_riders_owner_and_unload_authority() {
        let mut b = Battle::new(
            8,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ALLY, KIND_TANK, 2, 1),
                u(3, SIDE_ALLY, KIND_INFANTRY, 1, 2),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            ],
            open_map(8, 5),
        );
        b.set_campaign(true);
        assert!(b.boarding_refused(2, 5, 2, [(1, 3)].into_iter()));
        assert!(!b.boarding_refused(2, 5, 2, [(1, 3), (4, 1)].into_iter()));
        assert!(
            !b.board(&[(3, 1)], 2, 5, 2),
            "cannot command an allied rider"
        );
        assert!(!b.board(&[(1, 3)], 2, 5, 2));
        assert!(b.board(&[(1, 3)], 2, 3, 3));
        assert!(b.boarding_refused(2, 3, 3, [(4, 1)].into_iter()));
        assert!(b.carrier_holds(2, 1));
        assert_eq!(b.passengers().next().unwrap().1.side, SIDE_PLAYER);
        assert!(!b.unload_all(2), "boarding grants no command over the host");
        assert!(b.scenario_unload_one(SIDE_ALLY, 2));
        assert_eq!(b.units()[b.index_of(1).unwrap()].side, SIDE_PLAYER);
    }

    #[test]
    fn house_break_revokes_only_that_carriers_pending_seat() {
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ALLY, KIND_TANK, 8, 0),
                u(3, SIDE_ALLY, KIND_TANK, 8, 1),
            ],
            open_map(10, 3),
        );
        b.set_campaign(true);
        b.configure_mission_houses(Some(1), [(1, 2), (2, 1), (1, 3)]);
        b.assign_mission_house(2, 2);
        b.assign_mission_house(3, 3);
        assert!(b.board(&[(1, 1)], 2, 1, 1));
        b.set_house_alliance(1, 3, true);
        assert!(b.boarding_into(1, 2));
        b.set_house_alliance(1, 2, false);
        assert!(!b.boarding_into(1, 2));
        b.tick_boarding();
        assert!(b.order_idle(1));
        assert!(!b.board(&[(1, 1)], 2, 1, 1));
        assert!(b.board(&[(1, 1)], 3, 1, 1));
    }

    #[test]
    fn breaking_the_alliance_revokes_the_walking_rider() {
        let mut b = Battle::new(
            10,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_ENEMY, KIND_TANK, 8, 0),
            ],
            open_map(10, 2),
        );
        b.set_campaign(true);
        assert!(!b.boarding_refused(3, 1, 1, [(1, 1)].into_iter()));
        assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, true));
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert!(b.boarding_into(1, 3));
        assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, false));
        assert!(!b.boarding_into(1, 3));
        b.tick_boarding();
        assert!(!b.scenario_pending(1));
        assert!(b.order_idle(1));
    }

    #[test]
    fn tick_boarding_cancels_when_sides_diverge() {
        let mut b = Battle::new(
            10,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
            ],
            open_map(10, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.scenario_pending(1));
        // Flip only the carrier side so pending parties no longer match.
        let ti = b.index_of(3).unwrap();
        b.units[ti].side = SIDE_ENEMY;
        b.tick_boarding();
        assert!(!b.scenario_pending(1));
        assert!(!b.is_carried(1));
        assert!(b.index_of(1).is_some());
        assert!(b.order_idle(1));
    }

    #[test]
    fn scenario_pending_tracks_approach() {
        let mut b = Battle::new(
            10,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
            ],
            open_map(10, 2),
        );
        b.set_campaign(true);
        assert!(!b.scenario_pending(1));
        assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
        assert!(b.scenario_pending(1));
        assert!(!b.is_carried(1));
    }

    /// Adjacent ring occupied only by an air unit must still accept a ground unload.
    #[test]
    fn unload_ground_passenger_under_air_occupant() {
        // Valid dual-layer stack: ground infantry + flying tank share (1,0) after lift
        // (same pattern as air occupancy fixtures — not two ground infantry).
        let mut b = Battle::new(
            3,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(5, SIDE_PLAYER, KIND_TANK, 1, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            ],
            open_map(3, 2),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 1);
        assert!(b.unload(3));
        assert_eq!(b.carried_count(), 0, "air above must not block ground exit");
        let p = b.units()[b.index_of(1).unwrap()];
        let flyer = b.units()[b.index_of(5).unwrap()];
        assert_eq!((p.x, p.y), (1, 0));
        assert_eq!((flyer.x, flyer.y), (1, 0));
        assert_eq!(b.agents[b.index_of(5).unwrap()].mobility, MOBILITY_FLY);
    }

    #[test]
    fn flyer_passenger_still_rejected_with_dual_layers() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(
            !b.board(&[(5, 1)], 3, 4, 1),
            "flying passengers stay rejected"
        );
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(5).is_some());
    }

    #[test]
    fn player_board_rejects_moving_or_mid_stride_carrier() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 2, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        let ti = b.index_of(3).unwrap();
        b.agents[ti].order = Order::Move { x: 7, y: 1 };
        assert!(b.boarding_refused(3, 4, 1, [(1, 1)].into_iter()));
        assert!(
            !b.board(&[(1, 1)], 3, 4, 1),
            "player must reject a pathing carrier"
        );
        assert_eq!(b.carried_count(), 0);
        assert!(!b.transport_pending_passenger(1));

        b.agents[ti].order = Order::Idle;
        b.agents[ti].move_cooldown = 3;
        assert!(
            !b.board(&[(1, 1)], 3, 4, 1),
            "player must reject mid-stride carrier"
        );
        assert_eq!(b.carried_count(), 0);
    }

    #[test]
    fn player_pending_revoked_when_carrier_moves_before_arrival() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            ],
            open_map(12, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(1));
        // Carrier leaves the queued cell before the rider arrives.
        assert!(b.boarding_into(1, 3));
        let ti = b.index_of(3).unwrap();
        b.units[ti].x = 9;
        b.agents[ti].order = Order::Move { x: 8, y: 0 };
        assert!(!b.boarding_into(1, 3));
        b.tick_boarding();
        assert!(!b.transport_pending_passenger(1));
        assert!(!b.is_carried(1));
        assert!(b.index_of(1).is_some());
        assert!(b.order_idle(1), "board-follow only must clear");
        assert_eq!(b.transport_occupied_size(3), 0);
    }

    #[test]
    fn player_pending_revoked_on_mid_stride_without_clearing_later_order() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 11, 0),
            ],
            open_map(12, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(1));
        // Rider receives a later attack; revoke must not wipe it.
        let ui = b.index_of(1).unwrap();
        b.agents[ui].order = Order::Attack { target: 9 };
        let ti = b.index_of(3).unwrap();
        b.agents[ti].move_cooldown = 4;
        b.tick_boarding();
        assert!(!b.transport_pending_passenger(1));
        assert!(!b.is_carried(1));
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 9 }
        ));
        assert_eq!(b.transport_occupied_size(3), 0);
    }

    #[test]
    fn full_load_rollback_rejects_without_partial_mutation() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 2),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert_eq!(b.carried_count(), 1);
        let before = b.units().len();
        assert!(
            !b.board(&[(2, 1)], 3, 1, 1),
            "full carrier must reject atomically"
        );
        assert_eq!(b.carried_count(), 1);
        assert_eq!(b.units().len(), before);
        assert!(b.index_of(2).is_some());
        assert!(!b.transport_pending_passenger(2));
    }

    #[test]
    fn script_board_unaffected_by_moving_carrier() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            ],
            open_map(12, 2),
        );
        b.set_campaign(true);
        let ti = b.index_of(3).unwrap();
        b.agents[ti].order = Order::Move { x: 8, y: 0 };
        b.agents[ti].move_cooldown = 2;
        // Script force-load may reserve while the host is mid-stride / pathing.
        assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
        assert!(b.scenario_pending(1));
        // The passenger settled at the last destination as the carrier moved.
        let pi = b.index_of(1).unwrap();
        b.agents[pi].order = Order::Idle;
        b.units[ti].x = 9;
        b.tick_boarding();
        assert_eq!(b.agents[pi].order, Order::Move { x: 9, y: 0 });
        assert!(
            b.scenario_pending(1),
            "script pending survives carrier motion"
        );
        assert!(!b.is_carried(1));
    }

    #[test]
    fn controlled_passenger_rejected_and_pending_revoked() {
        use super::super::{Special, TARGETS_ALL, UnitSpec};
        // Valid mind-control primary: damage must be > 0 for weapon_can_hit (see control mind_controller).
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 4, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        let verses = [1000; 11];
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let ai = b.index_of(1).unwrap();
        let vi = b.index_of(2).unwrap();
        let hp_a = b.units[ai].hp;
        let hp_v = b.units[vi].hp;
        assert!(b.control_fire(ai, vi));
        assert!(b.is_controlled(2));
        assert_eq!(b.units[ai].hp, hp_a);
        assert_eq!(b.units[vi].hp, hp_v);
        // Controlled victim cannot take a new player seat.
        assert!(!b.board(&[(2, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 0);

        // Distant approach then enemy control mid-queue → revoke (side + control gates).
        let mut q = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(12, 2),
        );
        q.set_campaign(true);
        assert!(q.configure(
            4,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_ALL,
                range_256: 12 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(q.configure_special(
            4,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        assert!(q.board(&[(1, 1)], 3, 4, 1));
        assert!(q.transport_pending_passenger(1));
        let ci = q.index_of(4).unwrap();
        let ti = q.index_of(1).unwrap();
        let hp_c = q.units[ci].hp;
        let hp_t = q.units[ti].hp;
        assert!(q.control_fire(ci, ti));
        assert!(q.is_controlled(1));
        assert_eq!(q.units[ci].hp, hp_c);
        assert_eq!(q.units[ti].hp, hp_t);
        q.tick_boarding();
        assert!(!q.transport_pending_passenger(1));
        assert!(!q.is_carried(1));
        assert_eq!(q.transport_occupied_size(3), 0);
    }

    #[test]
    fn campaign_enter_adjacent_once_per_rider_ordered() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Enter {
                    target: 3,
                    actor: 1
                },
                CampaignEvent::Enter {
                    target: 3,
                    actor: 2
                },
            ]
        );
        // Unload must not raise Enter / OwnerChanged.
        b.clear_campaign_events();
        assert!(b.unload(3));
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn campaign_enter_on_queued_arrival_not_on_reject_or_cancel() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 7, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 9, 2),
            ],
            open_map(10, 3),
        );
        b.set_campaign(true);
        // Reject overload — no Enter.
        assert!(!b.board(&[(1, 1)], 3, 0, 1));
        assert!(b.campaign_events().is_empty());

        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(!b.is_carried(1));
        assert!(
            b.campaign_events().is_empty(),
            "pending approach must not Enter yet"
        );
        b.cancel_boarding(&[1]);
        assert!(b.campaign_events().is_empty());

        assert!(b.board(&[(1, 1)], 3, 4, 1));
        let mut boarded = false;
        for _ in 0..80 {
            step_approach(&mut b);
            if b.is_carried(1) {
                boarded = true;
                break;
            }
        }
        assert!(boarded);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Enter {
                target: 3,
                actor: 1
            }]
        );
    }

    #[test]
    fn campaign_enter_off_when_not_campaign() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn passenger_inherits_sourced_destroyed_when_air_carrier_dies() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(3, MOBILITY_FLY));
        // Player board rejects flyers — air death fixtures use script boarding.
        assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
        b.tick_boarding();
        b.clear_campaign_events();
        // Combat-style sourced kill of an air carrier; cargo is liquidated.
        b.record_campaign_event(CampaignEvent::Destroyed { id: 3, attacker: 9 });
        let ti = b.index_of(3).unwrap();
        b.units[ti].hp = 0;
        b.cull_dead();
        b.cull_passengers();
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Destroyed { id: 3, attacker: 9 },
                CampaignEvent::Destroyed { id: 1, attacker: 9 },
            ]
        );
        assert!(b.index_of(1).is_none());
    }

    #[test]
    fn passenger_silent_when_air_carrier_script_deleted() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(3, MOBILITY_FLY));
        // Player board rejects flyers — air death fixtures use script boarding.
        assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
        b.tick_boarding();
        b.clear_campaign_events();
        b.script_delete(SIDE_PLAYER, &[3]);
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Deleted { id: 3 },
                CampaignEvent::Deleted { id: 1 },
            ],
            "silent air carrier delete must silence cargo — not Destroyed"
        );
        assert!(b.index_of(1).is_none());
        assert!(b.index_of(3).is_none());
    }

    fn gun_mode(
        damage: i32,
        range_cells: i32,
        rof: u16,
    ) -> (WeaponSpec, WeaponSpec, Ballistics, Ballistics) {
        let primary = WeaponSpec {
            targets: super::super::TARGETS_ALL,
            range_256: range_cells.saturating_mul(256),
            damage,
            rof,
            verses: [1000; 11],
        };
        let secondary = WeaponSpec {
            targets: super::super::TARGETS_ALL,
            range_256: range_cells.saturating_mul(256),
            damage: damage / 2,
            rof: rof.saturating_add(2),
            verses: [1000; 11],
        };
        (
            primary,
            secondary,
            Ballistics::default(),
            Ballistics::default(),
        )
    }

    #[test]
    fn gunner_accepts_seventeen_weapons_and_the_last_addressable_mode() {
        for mode in [16, u8::MAX] {
            let mut b = Battle::new(
                5,
                4,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                ],
                open_map(5, 4),
            );
            b.set_campaign(true);
            let mut modes = vec![gun_mode(10, 5, 8); usize::from(mode) + 1];
            modes[usize::from(mode)] = gun_mode(42, 6, 10);
            assert!(b.configure(
                3,
                super::super::UnitSpec {
                    max_hp: 300,
                    targets: super::super::TARGETS_ALL,
                    range_256: 5 * 256,
                    damage: 10,
                    rof: 8,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: Some(modes[0].1),
                }
            ));
            assert!(b.configure_gunner(3, &modes));
            assert!(b.configure_rider(1, mode, -1, true, true));
            assert!(b.board(&[(1, 1)], 3, 1, 1));
            assert_eq!(b.gunner_mode(3), Some(mode));
            assert_eq!(
                b.agents[b.index_of(3).unwrap()]
                    .spec
                    .as_ref()
                    .unwrap()
                    .damage,
                42
            );
            assert!(b.unload_all(3));
            assert_eq!(b.gunner_mode(3), Some(0));
        }
    }

    #[test]
    fn gunner_promotion_keeps_mount_yaw_and_fires_both_ranked_slots() {
        use crate::battle::{TARGETS_AIR, TARGETS_GROUND, UnitAbilityBind};
        let mode = |damage, model| {
            let (mut primary, mut secondary, pb, sb) = gun_mode(damage, 6, 8);
            primary.targets = TARGETS_GROUND;
            secondary.targets = TARGETS_AIR;
            GunnerMode {
                primary_aim: Some((false, false, model)),
                weapons: [primary, secondary],
                ballistics: [pb, sb],
            }
        };
        for (air, slot, damage) in [(false, 0, 40), (true, 1, 20)] {
            let mut b = Battle::new(
                7,
                5,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                    u(9, SIDE_ENEMY, KIND_TANK, 5, 2),
                ],
                open_map(7, 5),
            );
            b.set_campaign(true);
            b.scenario_sleep(&[9]);
            if air {
                assert!(b.set_mobility(9, MOBILITY_FLY));
            }
            assert!(b.configure(
                3,
                UnitSpec {
                    max_hp: 300,
                    targets: TARGETS_GROUND,
                    range_256: 6 * 256,
                    damage: 10,
                    rof: 8,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_abilities(
                3,
                UnitAbilityBind {
                    trainable: true,
                    type_key: 3,
                    cost: 100,
                    ..Default::default()
                }
            ));
            assert!(b.configure_gunner_loadout(
                3,
                [mode(10, 0), mode(20, 2)].into_iter(),
                [mode(18, 0), mode(40, 2)].into_iter(),
            ));
            assert!(b.configure_rider(1, 1, -1, true, true));
            assert!(b.board(&[(1, 1)], 3, 1, 1));
            assert!(b.configure_turret(3, 512, [false; 2], [false; 2]));
            assert!(b.seed_turret(3, 0));
            let yaw = b.turret_yaw32(3).unwrap();
            assert_eq!(b.vehicle_mount(3), Some((yaw, 2)));
            assert!(b.abilities_promote(3, 2));
            assert_eq!(b.vehicle_mount(3), Some((yaw, 2)));
            let carrier = b.index_of(3).unwrap();
            assert_eq!(
                b.slot_damage(carrier, b.index_of(9).unwrap()),
                (slot, damage)
            );
            b.attack(&[3], 9);
            let mut fired = false;
            let mut hit = None;
            for _ in 0..60 {
                b.tick();
                if let Some(shot) = b.shots().iter().find(|s| s.from == 3 && s.to == 9) {
                    assert_eq!(shot.slot, slot);
                    assert!(shot.effect.elite);
                    assert_eq!(shot.effect.gunner_mode, Some(1));
                    fired = true;
                }
                if let Some(w) = b.combat_wounds().iter().find(|w| w.0 == 9 && w.3 == 3) {
                    hit = Some(w.5);
                    break;
                }
            }
            assert!(fired);
            assert_eq!(hit, Some(damage));
            let aimed = b.turret_yaw32(3).unwrap();
            assert_ne!(aimed, yaw);
            assert!(b.unload_all(3));
            assert_eq!(b.vehicle_mount(3), Some((aimed, 0)));
            assert_eq!(b.gunner_mode(3), Some(0));
            assert_eq!(b.agents[b.index_of(3).unwrap()].spec.unwrap().damage, 18);
        }
    }

    #[test]
    fn gunner_swaps_to_passenger_ifv_mode_and_restores_empty() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        let modes = [
            gun_mode(10, 5, 8),  // empty / rocket
            gun_mode(25, 4, 6),  // GI machinegun
            gun_mode(40, 6, 10), // sniper
        ];
        assert!(b.configure(
            3,
            super::super::UnitSpec {
                max_hp: 300,
                targets: super::super::TARGETS_ALL,
                range_256: 5 * 256,
                damage: 10,
                rof: 8,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(modes[0].1),
            },
        ));
        assert!(b.configure_gunner(3, &modes));
        assert_eq!(
            b.agents[b.index_of(3).unwrap()]
                .spec
                .as_ref()
                .unwrap()
                .damage,
            10
        );

        assert!(b.configure_rider(1, 1, -1, true, true));
        assert!(b.configure_rider(2, 2, -1, true, true));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert_eq!(
            b.agents[b.index_of(3).unwrap()]
                .spec
                .as_ref()
                .unwrap()
                .damage,
            25,
            "first passenger IFVMode=1"
        );
        assert!(b.board(&[(2, 1)], 3, 4, 1));
        assert_eq!(
            b.agents[b.index_of(3).unwrap()]
                .spec
                .as_ref()
                .unwrap()
                .damage,
            25,
            "still first passenger mode"
        );
        // Soft unload would keep the last Gunner rider; empty-hold restore needs force.
        assert!(b.unload_all(3));
        assert_eq!(
            b.agents[b.index_of(3).unwrap()]
                .spec
                .as_ref()
                .unwrap()
                .damage,
            10,
            "empty hold restores mode 0"
        );
    }

    fn fire_riders(b: &mut Battle) {
        b.tick_boarding();
        b.advance_projectiles();
        b.tick_open_topped();
        b.visit_projectiles(0);
    }

    #[test]
    fn psychic_guard_acquires_at_seven_but_not_at_eight_or_nine_with_transport_bonus() {
        use crate::battle::{Special, TARGETS_GROUND, UnitSpec};
        for distance in [7, 8, 9] {
            let mut b = Battle::new(
                12,
                4,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                    u(9, SIDE_ENEMY, KIND_TANK, 1 + distance, 2),
                ],
                open_map(12, 4),
            );
            b.set_campaign(true);
            b.configure(
                1,
                UnitSpec {
                    max_hp: 100,
                    targets: TARGETS_GROUND,
                    range_256: 7 * 256,
                    damage: 1,
                    rof: 5,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                },
            );
            assert!(b.configure_special(
                1,
                Special {
                    capacity: 1,
                    ..Default::default()
                }
            ));
            assert!(b.configure_open_topped(3, true));
            b.set_open_topped_combat(1200, 2);
            assert!(b.board(&[(1, 1)], 3, 4, 1));
            fire_riders(&mut b);
            assert_eq!(b.is_controlled(9), distance == 7, "distance {distance}");
        }
    }

    #[test]
    fn open_controller_keeps_ownership_in_cargo_and_releases_when_removed() {
        use crate::battle::{Special, TARGETS_GROUND, UnitSpec};
        let mut b = Battle::new(
            9,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_TANK, 5, 2),
            ],
            open_map(9, 4),
        );
        b.set_campaign(true);
        b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 7 * 256,
                damage: 1,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        );
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Default::default()
            }
        ));
        assert!(b.configure_open_topped(3, true));
        let health = b.units[2].hp;
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        fire_riders(&mut b);
        b.release_lost_control();
        assert_eq!(b.control_links().next(), Some((1, 9)));
        let victim = b.units[b.index_of(9).unwrap()];
        assert_eq!((victim.side, victim.hp), (SIDE_PLAYER, health));
        assert!(b.unload_all(3));
        b.release_lost_control();
        assert!(b.is_controlled(9));
        let i = b.index_of(1).unwrap();
        b.units[i].hp = 0;
        b.release_lost_control();
        assert_eq!(b.units[b.index_of(9).unwrap()].side, SIDE_ENEMY);
    }

    #[test]
    fn open_topped_kill_promotes_one_recipient_and_survives_unload() {
        use crate::battle::{TARGETS_GROUND, UnitAbilityBind, UnitSpec, VeteranLevel};
        for trainable in [true, false] {
            let mut b = Battle::new(
                9,
                4,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                    u(9, SIDE_ENEMY, KIND_TANK, 7, 2),
                ],
                open_map(9, 4),
            );
            b.set_campaign(true);
            assert!(b.configure(
                1,
                UnitSpec {
                    max_hp: 100,
                    targets: TARGETS_GROUND,
                    range_256: 4 * 256,
                    damage: 20,
                    rof: 5,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            for (id, cost, enabled) in [(1, 100, true), (3, 100, trainable), (9, 320, true)] {
                assert!(b.configure_abilities(
                    id,
                    UnitAbilityBind {
                        cost,
                        trainable: enabled,
                        ..Default::default()
                    }
                ));
            }
            b.units[2].hp = 24;
            assert!(b.configure_open_topped(3, true));
            b.set_open_topped_combat(1200, 2);
            assert!(b.board(&[(1, 1)], 3, 4, 1));
            fire_riders(&mut b);
            assert_eq!(b.shots().len(), 1);
            let shot = b.shots()[0];
            assert_eq!((shot.from, shot.to, shot.effect.damage), (1, 9, 24));
            assert!(b.units[b.index_of(9).unwrap()].hp <= 0);
            assert_eq!(b.agents[b.index_of(3).unwrap()].cooldown, 0);
            assert!(!b.abilities_award_kill(1, 9));
            assert!(b.unload_all(3));
            let (winner, other) = if trainable { (3, 1) } else { (1, 3) };
            assert_eq!(b.veteran_level(winner), Some(VeteranLevel::Veteran));
            assert_eq!(b.veteran_level(other), Some(VeteranLevel::None));
            assert_eq!(b.abilities.rows[b.index_of(winner).unwrap()].veteran.xp, 20);
        }
    }

    #[test]
    fn open_topped_uses_eligible_contact_and_secondary_projectile() {
        use crate::battle::{TARGETS_AIR, TARGETS_GROUND, UnitSpec};
        let mut b = Battle::new(
            10,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(4, SIDE_ENEMY, KIND_TANK, 2, 2),
                u(5, SIDE_ENEMY, KIND_TANK, 4, 5),
                u(9, SIDE_ENEMY, KIND_TANK, 5, 2),
            ],
            open_map(10, 8),
        );
        b.set_campaign(true);
        let air = WeaponSpec {
            targets: TARGETS_AIR,
            range_256: 4 * 256,
            damage: 23,
            rof: 6,
            verses: [1000; 11],
        };
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 6 * 256,
                damage: 10,
                rof: 8,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(air),
            }
        ));
        assert!(b.configure_ballistics(
            1,
            Ballistics::default(),
            Ballistics {
                style: 2,
                speed_256: 128,
                ..Default::default()
            }
        ));
        for id in [5, 9] {
            assert!(b.set_mobility(id, MOBILITY_FLY));
        }
        assert!(b.configure_open_topped(3, true));
        assert!(b.configure_rider(1, 0, 1, true, true));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        let before = b.units[b.index_of(9).unwrap()].hp;
        b.tick();
        let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
        assert_eq!((shot.to, shot.slot, shot.style), (9, 1, 2));
        assert!(shot.flight > 0);
        assert_eq!(b.units[b.index_of(9).unwrap()].hp, before);
    }

    #[test]
    fn rider_fire_up_runs_before_each_volley_and_resets_on_lost_contact() {
        for delay in [0u16, 2, 4] {
            let mut b = Battle::new(
                10,
                4,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                    u(9, SIDE_ENEMY, KIND_TANK, 7, 2),
                ],
                open_map(10, 4),
            );
            b.set_campaign(true);
            assert!(b.configure(
                1,
                UnitSpec {
                    max_hp: 100,
                    targets: super::super::TARGETS_GROUND,
                    range_256: 6 * 256,
                    damage: 10,
                    rof: 5,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_ballistics(
                1,
                Ballistics {
                    contact_fire_up: delay,
                    ..Default::default()
                },
                Ballistics::default()
            ));
            // Hold the target at the range boundary. A mobile guard can
            // scatter out of range after the first hit, cancelling the test's
            // second volley independently of the scripted contact loss.
            assert!(b.configure(
                9,
                UnitSpec {
                    max_hp: default_hp(KIND_TANK),
                    targets: 0,
                    range_256: 0,
                    damage: 0,
                    rof: 0,
                    speed: 0,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_open_topped(3, true));
            assert!(b.board(&[(1, 1)], 3, 4, 1));
            if delay > 0 {
                b.tick();
                assert!(!b.shots().iter().any(|s| s.from == 1));
                assert!(b.set_mobility(9, MOBILITY_FLY));
                b.tick();
                assert!(b.set_mobility(9, super::super::MOBILITY_LAND));
            }
            let mut shots = Vec::new();
            for t in 0..=delay * 2 + 5 {
                b.tick();
                if b.shots().iter().any(|s| s.from == 1 && s.to == 9) {
                    shots.push(t);
                }
            }
            assert_eq!(shots, [delay, 2 * delay + 5]);
        }
    }

    #[test]
    fn open_topped_rider_fires_from_carrier_cell() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 2),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            super::super::UnitSpec {
                max_hp: 100,
                targets: super::super::TARGETS_ALL,
                range_256: 4 * 256,
                damage: 20,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure_open_topped(3, true));
        b.set_open_topped_combat(1000, 0);
        assert!(b.configure_rider(1, 0, 0, true, false));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        let ti = b.index_of(3).unwrap();
        b.agents[ti].order = Order::Attack { target: 9 };
        let hp_before = b.units[b.index_of(9).unwrap()].hp;
        fire_riders(&mut b);
        let hp_after = b.units[b.index_of(9).unwrap()].hp;
        assert!(
            hp_after < hp_before,
            "open-topped rider must wound from carrier cell: {hp_before} → {hp_after}"
        );
        // Cooldown held on limbo agent — second tick without advance should not double-fire.
        let mid = hp_after;
        fire_riders(&mut b);
        assert_eq!(
            b.units[b.index_of(9).unwrap()].hp,
            mid,
            "rider ROF cooldown must block immediate re-fire"
        );
    }

    #[test]
    fn dying_ground_carrier_ejects_passenger_before_cull() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 1);
        let ti = b.index_of(3).unwrap();
        b.units[ti].hp = 0;
        // Escape runs while the hull is still on the roster.
        b.tick_boarding();
        assert_eq!(b.carried_count(), 0, "passenger must leave limbo");
        assert!(b.index_of(1).is_some(), "ground escape restores rider");
        let p = b.units()[b.index_of(1).unwrap()];
        let dist = chebyshev(p.x, p.y, 1, 2);
        assert!(dist <= 1, "ejected onto carrier cell or adjacent ring");
    }

    #[test]
    fn dying_air_carrier_kills_cargo() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(3, MOBILITY_FLY));
        // Player board rejects flyers — air death fixtures use script boarding.
        assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
        let ti = b.index_of(3).unwrap();
        b.units[ti].hp = 0;
        b.tick_boarding();
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(1).is_none(), "air death liquidates passengers");
    }

    #[test]
    fn soft_gunner_unload_keeps_last_rider() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        let modes = [gun_mode(10, 5, 8), gun_mode(25, 4, 6)];
        assert!(b.configure(
            3,
            super::super::UnitSpec {
                max_hp: 300,
                targets: super::super::TARGETS_ALL,
                range_256: 5 * 256,
                damage: 10,
                rof: 8,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(modes[0].1),
            },
        ));
        assert!(b.configure_gunner(3, &modes));
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert_eq!(b.carried_count(), 2);
        assert!(b.unload(3), "soft unload");
        assert_eq!(b.carried_count(), 1, "gunner keeps last rider");
        assert!(b.unload_all(3));
        assert_eq!(b.carried_count(), 0);
    }

    #[test]
    fn open_topped_air_range_follows_the_passenger() {
        for (rider_bonus, carrier_bonus, airborne, hits) in [
            (3, 0, true, true),
            (3, 0, false, false),
            (0, 3, true, false),
        ] {
            let mut b = Battle::new(
                12,
                4,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                    u(9, SIDE_ENEMY, KIND_INFANTRY, 8, 2),
                ],
                open_map(12, 4),
            );
            b.set_campaign(true);
            assert!(b.configure(
                1,
                super::super::UnitSpec {
                    max_hp: 100,
                    targets: super::super::TARGETS_ALL,
                    range_256: 4 * 256,
                    damage: 20,
                    rof: 5,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            if airborne {
                assert!(b.set_mobility(9, super::super::MOBILITY_FLY));
            }
            assert!(b.configure_air_range_bonus(1, rider_bonus * 256));
            assert!(b.configure_air_range_bonus(3, carrier_bonus * 256));
            assert!(b.configure_open_topped(3, true));
            assert!(b.configure_rider(1, 0, 0, true, false));
            assert!(b.board(&[(1, 1)], 3, 4, 1));
            let hp = b.units[b.index_of(9).unwrap()].hp;
            fire_riders(&mut b);
            assert_eq!(b.units[b.index_of(9).unwrap()].hp < hp, hits);
        }
    }

    #[test]
    fn open_topped_passive_acquire_without_carrier_order() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 2),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            super::super::UnitSpec {
                max_hp: 100,
                targets: super::super::TARGETS_ALL,
                range_256: 4 * 256,
                damage: 20,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure_open_topped(3, true));
        assert!(b.configure_rider(1, 0, 0, true, false));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        // Carrier idle — rider must passive-acquire.
        let hp_before = b.units[b.index_of(9).unwrap()].hp;
        fire_riders(&mut b);
        let hp_after = b.units[b.index_of(9).unwrap()].hp;
        assert!(
            hp_after < hp_before,
            "passive open-topped fire must wound: {hp_before} → {hp_after}"
        );
    }

    #[test]
    fn riders_join_when_a_mission_makes_the_map_owner_an_enemy() {
        for (allied, assigned) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut b = Battle::new(
                8,
                4,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                    u(9, super::super::SIDE_NEUTRAL, KIND_INFANTRY, 3, 2),
                ],
                open_map(8, 4),
            );
            b.set_campaign(true);
            b.configure_mission_houses(Some(1), allied.then_some((1, 2)));
            b.assign_mission_house(9, 2);
            assert!(b.configure(
                1,
                super::super::UnitSpec {
                    max_hp: 100,
                    targets: super::super::TARGETS_ALL,
                    range_256: 4 * 256,
                    damage: 20,
                    rof: 5,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_open_topped(3, true));
            assert!(b.configure_rider(1, 0, 0, true, false));
            assert!(b.board(&[(1, 1)], 3, 4, 1));
            if assigned {
                let i = b.index_of(3).unwrap();
                b.agents[i].order = Order::Guard { target: 9 };
            }
            let hp = b.units[b.index_of(9).unwrap()].hp;
            fire_riders(&mut b);
            assert_eq!(
                b.units[b.index_of(9).unwrap()].hp < hp,
                !allied,
                "{allied} {assigned}"
            );
        }
    }

    #[test]
    fn open_topped_respects_fire_in_transport_false() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 2),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            super::super::UnitSpec {
                max_hp: 100,
                targets: super::super::TARGETS_ALL,
                range_256: 4 * 256,
                damage: 20,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure_open_topped(3, true));
        assert!(b.configure_rider(1, 0, 0, false, false));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        let ti = b.index_of(3).unwrap();
        b.agents[ti].order = Order::Attack { target: 9 };
        let hp_before = b.units[b.index_of(9).unwrap()].hp;
        fire_riders(&mut b);
        assert_eq!(
            b.units[b.index_of(9).unwrap()].hp,
            hp_before,
            "FireInTransport=no must not shoot"
        );
    }

    #[test]
    fn board_and_unload_preserve_sub_cell_stayers() {
        // Open match (hostile present) so player board is not gated by auto-win.
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 2),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        // Two infantry share the carrier cell with distinct sub-cells.
        for i in 0..2 {
            b.units[i].x = 1;
            b.units[i].y = 1;
        }
        b.reseed_infantry_subs();
        assert_eq!(b.occ_subs.sub_slots(1, 1).unwrap().occupied_count(), 2);
        // Board id=1; stayer id=2 must keep its sub-cell.
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        assert!(
            b.occ_subs
                .sub_slots(1, 1)
                .unwrap()
                .slots()
                .iter()
                .any(|&id| id == 2),
            "stayer must remain after board"
        );
        assert!(
            !b.occ_subs
                .sub_slots(1, 1)
                .unwrap()
                .slots()
                .iter()
                .any(|&id| id == 1),
            "boarded rider must release sub-cell"
        );
        // Unload back onto a free adjacent / soft cell with a fresh sub-cell.
        assert!(b.unload(3));
        assert!(!b.is_carried(1));
        let ui = b.index_of(1).unwrap();
        let (x, y) = (b.units[ui].x, b.units[ui].y);
        assert!(
            b.occ_subs
                .sub_slots(x, y)
                .unwrap()
                .slots()
                .iter()
                .any(|&id| id == 1),
            "unload must claim a sub-cell"
        );
    }
}
