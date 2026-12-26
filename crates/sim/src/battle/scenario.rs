//! Campaign TeamType script missions: assign / silent delete / building cover / threat /
//! transport vacancy polls for WaitUntilFullyLoaded, facility enter, chronoshift helpers,
//! and iron-curtain invulnerability clocks.
//! Outer script layer reissues idle members on a 15-tick cadence when targets are lost.

use super::{
    Battle, CampaignEvent, KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, SIDE_ALLY, SIDE_ENEMY,
    SIDE_NEUTRAL, SIDE_PLAYER, engineers::Errand, kind_stats, maneuvers::Maneuver,
};

/// Current mobile missions that affect team admission.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RecruitMission {
    Sleep,
    Hunt,
    Sticky,
    AreaGuard,
    Guard,
    Enter,
    Move,
    Attack,
    Unload,
    Harvest,
    /// On the way into a building: occupiers, spies and engineers.
    Capture,
}

/// Who holds a building. A house can place units on more than one side, and
/// buildings of maps without houses are told apart by their side only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holder {
    side: u8,
    house: Option<u32>,
}

impl Holder {
    pub fn same_as(self, other: Self) -> bool {
        match (self.house, other.house) {
            (Some(a), Some(b)) => a == b,
            _ => self.side == other.side,
        }
    }
}

impl Battle {
    /// Mean field position, snapped to the centre of the containing cell.
    /// Cargo stays in the team but contributes no independent position.
    pub fn script_team_center(&self, members: &[u32]) -> Option<[i32; 2]> {
        let (mut x, mut y, mut n) = (0_i64, 0_i64, 0_i64);
        for &id in members {
            let Some(i) = self.index_of(id) else { continue };
            if self.units[i].hp <= 0 || self.is_carried(id) {
                continue;
            }
            let [px, py, _] = self.surface_position_at(i).0;
            x += i64::from(px);
            y += i64::from(py);
            n += 1;
        }
        if n == 0 {
            return None;
        }
        let cell = |sum: i64| ((sum / n + 128).div_euclid(256) * 256) as i32;
        Some([cell(x), cell(y)])
    }

    pub fn script_regroup(&mut self, side: u8, members: &[u32], stray: u32) -> bool {
        if members.len() < 2 {
            return true;
        }
        let Some([x, y]) = self.script_team_center(members) else {
            return false;
        };
        let zone = self.rally_point(x / 256, y / 256);
        let limit = (u64::from(stray) + 1).saturating_pow(2);
        let mut together = true;
        for &id in members {
            let Some(i) = self.index_of(id) else { continue };
            if self.units[i].hp <= 0 || self.units[i].side != side || self.is_carried(id) {
                continue;
            }
            let pos = self.object_center_256(i);
            let distance = (0..3).fold(0u64, |sum, axis| {
                sum.saturating_add(u64::from(pos[axis].abs_diff(zone[axis])).pow(2))
            });
            let moving = matches!(self.agents[i].order, Order::Move { .. });
            let watching = self.is_area_watch(i);
            if super::range_square(distance) < limit
                || (watching && matches!(self.agents[i].order, Order::Guard { .. }))
            {
                if !watching && moving {
                    self.script_stop(side, &[id]);
                }
                continue;
            }
            // Only a new destination request holds the group in this phase.
            // Do not replace a live route or force a braced member to pack up.
            if !moving {
                together = false;
                if !self.is_deployed(id) && !self.deployment_blocks_move(i) {
                    self.script_move(side, &[id], x / 256, y / 256);
                }
            }
        }
        together
    }

    /// Only used while filling a team slot. Read live orders so a wake, cancel
    /// or new command can restore eligibility without a second mission clock.
    pub fn recruit_mission(&self, id: u32, exclude_engaged: bool) -> Option<RecruitMission> {
        let i = self.index_of(id)?;
        let a = &self.agents[i];
        let entering = self.entry_pending_unit(id);
        if exclude_engaged
            && (entering
                || self.bunker_vehicle_link(i).is_some()
                || self.is_draining(id)
                || self.is_magnet_lifted(id))
        {
            return None;
        }
        if self.aircraft_ammo(id).is_some_and(|(left, _)| left == 0)
            && a.spec.is_some_and(|s| s.damage != 0)
        {
            return None;
        }
        Some(if a.sleeping {
            RecruitMission::Sleep
        } else if entering || self.scenario_pending(id) {
            RecruitMission::Enter
        } else if self.entering_structure(i) {
            RecruitMission::Capture
        } else if self.landed_unload_active(i) {
            RecruitMission::Unload
        } else if a.hunting {
            RecruitMission::Hunt
        } else {
            match a.order {
                Order::AreaUnload => RecruitMission::Unload,
                Order::Attack { .. } | Order::AttackGround { .. } => RecruitMission::Attack,
                Order::Move { .. } if self.walking_to_post(i) => RecruitMission::AreaGuard,
                Order::Move { .. } | Order::Repair { .. } => RecruitMission::Move,
                _ if self.is_sticky_watch(i) => RecruitMission::Sticky,
                _ if self.is_area_watch(i) => RecruitMission::AreaGuard,
                _ if a.worker && a.ground_guard.is_none() => RecruitMission::Harvest,
                _ => RecruitMission::Guard,
            }
        })
    }
}

/// ScenarioMissionType::Sleep
const MISSION_SLEEP: i32 = 0;
/// ScenarioMissionType::Attack
const MISSION_ATTACK: i32 = 1;
/// ScenarioMissionType::Guard — in-range only, never chase.
const MISSION_GUARD: i32 = 5;
const MISSION_STICKY: i32 = 6;
/// ScenarioMissionType::AreaGuard — weapon-range watch; Attack may chase briefly.
const MISSION_AREA_GUARD: i32 = 11;
/// ScenarioMissionType::Stop
const MISSION_STOP: i32 = 13;
/// ScenarioMissionType::Ambush
const MISSION_AMBUSH: i32 = 14;
/// ScenarioMissionType::Hunt — map-wide seek.
const MISSION_HUNT: i32 = 15;
/// ScenarioMissionType::Wait
const MISSION_WAIT: i32 = 28;
/// ScenarioMissionType::AttackMove
const MISSION_ATTACK_MOVE: i32 = 29;

/// EnterGrinder (60).
pub const FACILITY_GRINDER: u8 = 60;
/// EnterTankBunker (61).
pub const FACILITY_TANK_BUNKER: u8 = 61;
/// EnterBioReactor (62).
pub const FACILITY_BIO_REACTOR: u8 = 62;
/// EnterBattleBunker (63).
pub const FACILITY_BATTLE_BUNKER: u8 = 63;

impl Battle {
    /// Campaign script mission for living idle units of `side`.
    /// Side 0/1 only engage the opposing combatant; side 2 stays passive; neutrals ignored.
    pub fn script_assign(&mut self, side: u8, ids: &[u32], mission: i32) {
        if !self.campaign || self.winner.is_some() || side == SIDE_NEUTRAL {
            return;
        }
        self.issue_mission(side, ids, mission, Self::script_foe_side(side));
    }

    pub fn ai_team_assign(&mut self, side: u8, ids: &[u32], mission: i32, enemy: Option<u8>) {
        if self.ai_team_active(side) {
            let foe = enemy.filter(|&owner| self.is_combatant(owner) && !self.allied(side, owner));
            self.issue_mission(side, ids, mission, foe);
        }
    }

    pub fn ai_area_guard(&mut self, side: u8, id: u32) {
        self.ai_team_assign(side, &[id], MISSION_AREA_GUARD, None);
    }

    fn issue_mission(&mut self, side: u8, ids: &[u32], mission: i32, foe: Option<u8>) {
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.side != side || u.hp <= 0 {
                continue;
            }
            if !matches!(self.agents[i].order, Order::Idle) {
                continue;
            }
            self.assign_mission_at(i, mission, foe);
        }
    }

    /// A temporary loss of control can clear a move without reaching its goal.
    pub fn script_move_suspended(&self, id: u32) -> bool {
        self.index_of(id)
            .is_some_and(|i| self.units[i].hp > 0 && self.grip_blocks_action(i))
    }

    /// An outbound waypoint retires units as they cross the playable edge.
    /// The cell reserved for the next stride is not an arrival. Track each
    /// member separately so incoming reinforcements can start outside.
    pub fn script_departures(
        &mut self,
        side: u8,
        ids: &[u32],
        waypoint: (i32, i32),
        departed: &mut alloc::vec::Vec<u32>,
    ) {
        departed.clear();
        let (x, y) = waypoint;
        if !self.campaign
            || self.winner.is_some()
            || side == SIDE_NEUTRAL
            || self.cell_playable(x, y)
            || self.cell_index(x, y).is_none()
        {
            return;
        }
        for &id in ids {
            let Some(i) = self.index_of(id) else { continue };
            let unit = &self.units[i];
            if unit.side != side || unit.hp <= 0 || unit.kind == KIND_BASE {
                continue;
            }
            let Some([cx, cy, _]) = self.sight_origin(i) else {
                continue;
            };
            if self.cell_playable(cx, cy) {
                self.agents[i].entered_playfield = true;
            } else if self.agents[i].entered_playfield {
                departed.push(id);
            }
        }
        if !departed.is_empty() {
            self.script_delete(side, departed);
        }
    }

    /// Silently remove living non-building members of `side`. Clears occupancy, cargo, and
    /// mind-control links; other units are left alone (victims of a deleted controller restore).
    pub fn script_delete(&mut self, side: u8, ids: &[u32]) {
        if !self.campaign || self.winner.is_some() || side == SIDE_NEUTRAL || ids.is_empty() {
            return;
        }
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.side == side && u.hp > 0 && u.kind != KIND_BASE {
                self.order_ids.push(id);
            }
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        if self.order_ids.is_empty() {
            return;
        }
        let doomed = core::mem::take(&mut self.order_ids);
        self.cancel_boarding(&doomed);
        self.cancel_capture(&doomed);
        self.cancel_garrison(&doomed);
        for &id in &doomed {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            self.agents[i].order = Order::Idle;
            self.agents[i].retaliate = false;
            self.agents[i].maneuver = Maneuver::None;
            self.agents[i].garrison_target = None;
            self.agents[i].engineer_target = None;
            self.occ_clear_unit_cells(i);
            self.units[i].hp = 0;
            // A departure also takes its attached charge off the map.
            self.take_charge(id);
            self.record_campaign_event(super::CampaignEvent::Deleted { id });
        }
        self.release_lost_control();
        self.cull_passengers_without_escape(&doomed);
        self.order_ids = doomed;
        self.cull_dead();
    }

    /// Resolve the occupied layer once, when the team starts attacking a waypoint.
    /// The same index records each foundation cell and keeps bridge traffic separate.
    pub fn script_waypoint_target(
        &mut self,
        side: u8,
        members: &[u32],
        x: i32,
        y: i32,
    ) -> Option<u32> {
        let cell = self.cell_index(x, y)?;
        self.ensure_occupancy();
        let mark = self.deck_mark(cell, self.high_deck_at(cell));
        let target = self.units.get(mark.checked_sub(1)? as usize)?.id;
        self.script_can_attack(side, members, target)
            .then_some(target)
    }

    /// Team membership does not make a tactical side a diplomatic identity.
    pub fn script_can_attack(&self, side: u8, members: &[u32], target: u32) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        self.units[ti].hp > 0
            && members.iter().any(|&id| {
                self.index_of(id).is_some_and(|i| {
                    let u = self.units[i];
                    u.side == side
                        && u.hp > 0
                        && self.hostile_contact(i, ti)
                        && (self.can_engage_target(i, ti) || self.c4_pair(i, ti))
                })
            })
    }

    /// Whether a script line that names a building type may send `member`'s team
    /// to `target`. Declared allies are left out, except passive owners: that is
    /// how a map sends its own civilians indoors.
    pub fn script_structure_open(&self, member: u32, target: u32) -> bool {
        let (Some(i), Some(ti)) = (self.index_of(member), self.index_of(target)) else {
            return false;
        };
        self.units[ti].hp > 0
            && self.units[ti].kind == KIND_BASE
            && (self.passive_owner(ti) || !self.declared_ally(i, ti))
    }

    /// The current holder of a living building.
    pub fn structure_holder(&self, id: u32) -> Option<Holder> {
        let i = self.index_of(id).filter(|&i| self.units[i].hp > 0)?;
        Some(Holder {
            side: self.units[i].side,
            house: self.controlling_house(i),
        })
    }

    /// Whether anyone is left to work on a building line. Members inside a
    /// transport or a building do not count, nor does an aircraft that has
    /// spent its ammunition.
    pub fn script_team_ready(&self, ids: &[u32]) -> bool {
        ids.iter().any(|&id| {
            self.index_of(id).is_some_and(|i| self.units[i].hp > 0)
                && self.aircraft_ammo(id).is_none_or(|(left, _)| left > 0)
        })
    }

    /// The building of a team's line has a new owner. Attackers stop there, and
    /// members on their way inside walk on.
    pub fn script_leave_structure(&mut self, side: u8, ids: &[u32], target: u32) {
        let attackers: alloc::vec::Vec<u32> = ids
            .iter()
            .copied()
            .filter(|&id| {
                self.index_of(id)
                    .is_some_and(|i| self.agents[i].order == Order::Attack { target })
            })
            .collect();
        self.script_stop(side, &attackers);
    }

    /// Walking into a building, whichever line sent the member there.
    pub(super) fn entering_structure(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.garrison_target.is_some()
            || (a.engineer_target.is_some() && a.scan.errand != Errand::Guard)
    }

    /// An engineer that found nothing to do in the building is walking out again.
    fn stepping_off(&self, i: usize, ti: usize) -> bool {
        self.agents[i].special.engineer
            && matches!(self.agents[i].order, Order::Move { .. })
            && self.on_shelter_footprint(i, ti)
    }

    /// Send a team at one building. Occupiers take a free seat, spies slip in,
    /// engineers claim or repair it, and the others attack it unless their
    /// house is allied to the owner. Members of a house under human control do
    /// not go inside, they only attack. Members already under way keep their
    /// orders, so this can run every step.
    /// Returns whether everyone on the field has something to do.
    pub fn script_engage_structure(&mut self, side: u8, ids: &[u32], target: u32) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        let mut all = true;
        for &id in ids {
            let Some(ti) = self.index_of(target).filter(|&ti| self.units[ti].hp > 0) else {
                return false;
            };
            let Some(i) = self.index_of(id) else { continue };
            let u = self.units[i];
            if u.side != side || u.hp <= 0 {
                continue;
            }
            if matches!(self.agents[i].order, Order::Attack { .. })
                || self.entering_structure(i)
                || self.stepping_off(i, ti)
            {
                continue;
            }
            all &= (!self.player_controls_at(i) && self.enter_objective(i, ti))
                || self.attack_objective(i, ti);
        }
        all
    }

    fn enter_objective(&mut self, i: usize, ti: usize) -> bool {
        self.script_enter_shelter(self.units[i].id, self.units[ti].id)
            || self.begin_spy_visit(i, ti)
            || self.begin_script_errand(i, ti)
    }

    fn attack_objective(&mut self, i: usize, ti: usize) -> bool {
        if self.declared_ally(i, ti) || !(self.can_engage_target(i, ti) || self.c4_pair(i, ti)) {
            return false;
        }
        self.order_ids.clear();
        self.order_ids.push(self.units[i].id);
        self.cancel_boarding_for_orders();
        super::turret::cancel_body_turning(&mut self.agents[i].body);
        self.assign_explicit_attack(i, self.units[ti].id);
        if !self.hostile_contact(i, ti) {
            self.agents[i].explicit_fire = Some(super::ExplicitFire::Objective);
        }
        true
    }

    /// Whether cell `(x, y)` lies on the reserved footprint of living building `id`.
    /// Without a reserved footprint, only the anchor cell counts.
    pub fn building_covers(&self, id: u32, x: i32, y: i32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let u = self.units[i];
        if u.hp <= 0 || u.kind != KIND_BASE {
            return false;
        }
        match self.footprint(id) {
            Some(fp) => {
                x >= u.x && y >= u.y && x < u.x.saturating_add(fp.w) && y < u.y.saturating_add(fp.h)
            }
            None => u.x == x && u.y == y,
        }
    }

    /// Deterministic integer threat from the bound primary (or kind default) weapon damage.
    /// Not equivalent to the full skirmish / path threat system.
    pub fn script_threat(&self, id: u32) -> u32 {
        let Some(i) = self.index_of(id) else {
            return 0;
        };
        if self.units[i].hp <= 0 {
            return 0;
        }
        let damage = match self.agents[i].spec.as_ref() {
            Some(spec) => spec.damage,
            None => kind_stats(self.units[i].kind).damage,
        };
        damage.max(0) as u32
    }

    /// Free transport seats on living carrier `id` for WaitUntilFullyLoaded (43).
    ///
    /// Uses lift capacity minus boarded passenger headcount (limbo cargo only —
    /// pending approach seats do not reduce vacancies, matching native
    /// `Passengers − transportTrait.units.length`). Capacity 0 → 0 vacancies
    /// (non-carriers never block the wait).
    ///
    /// TODO(compat): native vacancy is pure headcount against Rules `Passengers`;
    /// when passenger `Size` > 1 this size-capacity binding can diverge until a
    /// dedicated seat-count field is bound beside lift size capacity.
    pub fn script_transport_vacancies(&self, id: u32) -> u32 {
        let Some(i) = self.index_of(id) else {
            return 0;
        };
        if self.units[i].hp <= 0 {
            return 0;
        }
        let capacity = u32::from(self.agents[i].lift[0]);
        if capacity == 0 {
            return 0;
        }
        let mut boarded: u32 = 0;
        for (carrier, _) in self.passengers() {
            if carrier == id {
                boarded = boarded.saturating_add(1);
            }
        }
        capacity.saturating_sub(boarded)
    }

    /// True when any listed living member still has transport vacancies.
    /// Script opcode 43 keeps the line while this is true.
    pub fn script_any_transport_vacancies(&self, ids: &[u32]) -> bool {
        ids.iter()
            .any(|&id| self.script_transport_vacancies(id) > 0)
    }

    /// Structural admission for script facility enter (60–63).
    ///
    /// `marks` packs AbilityProfile gates: bit0 grinding, bit1 bunker, bit2 infantry
    /// absorb, bit3 unit absorb, bit4 battle bunker. Zero marks reject 60–62 so an
    /// unmarked own building is never treated as a grinder / dock / absorb pad.
    pub fn script_facility_ok(&self, unit: u32, building: u32, kind: u8, marks: u8) -> bool {
        let Some(ui) = self.index_of(unit) else {
            return false;
        };
        let Some(bi) = self.index_of(building) else {
            return false;
        };
        let u = self.units[ui];
        let b = self.units[bi];
        if u.hp <= 0 || b.hp <= 0 || b.kind != KIND_BASE || u.kind == KIND_BASE {
            return false;
        }
        if self.is_carried(unit) {
            return false;
        }
        let grinding = marks & 1 != 0;
        let bunker = marks & 2 != 0;
        let infantry_absorb = marks & 4 != 0;
        let unit_absorb = marks & 8 != 0;
        let battle_bunker = marks & 16 != 0;
        match kind {
            FACILITY_GRINDER => {
                if !grinding {
                    return false;
                }
                if !(u.kind == KIND_INFANTRY || u.kind == KIND_TANK) {
                    return false;
                }
                b.side == u.side
            }
            FACILITY_TANK_BUNKER => {
                if !bunker {
                    return false;
                }
                if u.kind != KIND_TANK {
                    return false;
                }
                if b.side != u.side {
                    return false;
                }
                let cap = self.agents[bi].lift[0];
                let limit = self.agents[bi].lift[1];
                let size = self.agents[ui].lift[2].max(1);
                if cap == 0 {
                    return false;
                }
                if size > limit && limit > 0 {
                    return false;
                }
                self.script_transport_vacancies(building) > 0
            }
            FACILITY_BIO_REACTOR => {
                if b.side != u.side {
                    return false;
                }
                let absorb_ok = (u.kind == KIND_INFANTRY && infantry_absorb)
                    || (u.kind == KIND_TANK && unit_absorb);
                if !absorb_ok {
                    return false;
                }
                let cap = self.agents[bi].lift[0];
                if cap == 0 {
                    return false;
                }
                let limit = self.agents[bi].lift[1];
                let size = self.agents[ui].lift[2].max(1);
                if size > limit && limit > 0 {
                    return false;
                }
                self.script_transport_vacancies(building) > 0
            }
            FACILITY_BATTLE_BUNKER => {
                if marks != 0 && !battle_bunker {
                    return false;
                }
                // Own-side faction bunker only (not TechLevel=-1 map shelters).
                if b.side != u.side {
                    return false;
                }
                let Some(q) = self.agents[bi].quarters.as_ref() else {
                    return false;
                };
                if q.map_garrison {
                    return false;
                }
                self.script_garrison_ok(unit, building)
            }
            _ => false,
        }
    }

    /// Issue a campaign facility enter for one living member.
    ///
    /// - Grinder: approach footprint edge; caller polls [`Self::script_facility_adjacent`]
    ///   then [`Self::script_grind_consume`].
    /// - TankBunker / BioReactor: board into a KIND_BASE lift carrier.
    /// - BattleBunker: [`Self::script_garrison`].
    pub fn script_facility_enter(
        &mut self,
        side: u8,
        unit: u32,
        building: u32,
        kind: u8,
        marks: u8,
    ) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        if !matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
            return false;
        }
        if !self.script_facility_ok(unit, building, kind, marks) {
            return false;
        }
        let Some(ui) = self.index_of(unit) else {
            return false;
        };
        if self.units[ui].side != side {
            return false;
        }
        match kind {
            FACILITY_GRINDER if self.agents[ui].motion.scale != 0 => {
                self.script_enter(side, unit, building, super::BuildingUse::Grinder)
            }
            FACILITY_GRINDER => self.script_facility_approach(side, unit, building),
            FACILITY_TANK_BUNKER | FACILITY_BIO_REACTOR => {
                self.script_facility_board(side, unit, building)
            }
            FACILITY_BATTLE_BUNKER => self.script_garrison(unit, building),
            _ => false,
        }
    }

    /// Chebyshev ≤ 1 to the living building footprint (grinder completion gate).
    pub fn script_facility_adjacent(&self, unit: u32, building: u32) -> bool {
        let Some(ui) = self.index_of(unit) else {
            return false;
        };
        let Some(bi) = self.index_of(building) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[bi].hp <= 0 {
            return false;
        }
        self.adjacent_to_capture_target(ui, bi)
    }

    /// Consume a living grinder entrant that is already footprint-adjacent.
    /// Records [`CampaignEvent::Consumed`] (not combat Destroyed).
    pub fn script_grind_consume(&mut self, side: u8, unit: u32, building: u32) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        if !matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
            return false;
        }
        let Some(ui) = self.index_of(unit) else {
            return false;
        };
        let Some(bi) = self.index_of(building) else {
            return false;
        };
        let u = self.units[ui];
        let b = self.units[bi];
        if u.side != side || u.hp <= 0 || b.hp <= 0 || b.kind != KIND_BASE || b.side != side {
            return false;
        }
        if !(u.kind == KIND_INFANTRY || u.kind == KIND_TANK) {
            return false;
        }
        if !self.adjacent_to_capture_target(ui, bi) {
            return false;
        }
        if !self.recycle_entrant(ui, bi, true) {
            return false;
        }
        self.cull_dead();
        true
    }

    /// Team chronoshift is owned by match `Support` (real ChronoSphere charge + effect).
    /// This sim helper refuses the old single-batch teleport substitute.
    pub fn script_chronoshift(&mut self, _ids: &[u32], _x: i32, _y: i32) -> alloc::vec::Vec<u32> {
        alloc::vec::Vec::new()
    }

    /// Arm iron-curtain invulnerability until absolute tick `until` (exclusive).
    /// Does not restore HP — that was the deleted heal substitute for script 55.
    pub fn script_iron_pulse(&mut self, ids: &[u32], until: u32) {
        if !self.campaign || self.winner.is_some() || ids.is_empty() {
            return;
        }
        for &id in ids {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            if self.units[ui].hp <= 0 || self.units[ui].kind == KIND_BASE {
                continue;
            }
            let _ = self.status_set_invulnerable(id, until);
        }
    }

    /// IdleAnimation (13): settle living mobiles onto Idle (presentation anim owns FX).
    pub fn script_idle_anim(&mut self, side: u8, ids: &[u32]) {
        self.script_stop(side, ids);
    }

    /// MoveToShroud (22) escape cell: nearest reachable map-boundary tile.
    /// Vision shroud is match-owned; sim falls back to the deterministic edge path.
    pub fn script_shroud_escape(&self, unit: u32) -> Option<(i32, i32)> {
        let ui = self.index_of(unit)?;
        let u = self.units[ui];
        if u.hp <= 0 || u.kind == KIND_BASE || self.is_carried(unit) {
            return None;
        }
        let w = self.width;
        let h = self.height;
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut best: Option<(i32, i32, u32)> = None;
        let push = |best: &mut Option<(i32, i32, u32)>, x: i32, y: i32| {
            if !self.in_bounds(x, y) {
                return;
            }
            let dist = (x - u.x)
                .unsigned_abs()
                .saturating_add((y - u.y).unsigned_abs());
            let take = match *best {
                None => true,
                Some((bx, by, bd)) => dist < bd || (dist == bd && (x, y) < (bx, by)),
            };
            if take {
                *best = Some((x, y, dist));
            }
        };
        for x in 0..w {
            push(&mut best, x, 0);
            push(&mut best, x, h - 1);
        }
        for y in 1..h.saturating_sub(1) {
            push(&mut best, 0, y);
            push(&mut best, w - 1, y);
        }
        best.map(|(x, y, _)| (x, y))
    }

    /// Destination cell for chronoshift: building foundation center, else unit cell.
    pub fn script_chrono_destination(&self, target: u32) -> Option<(i32, i32)> {
        let i = self.index_of(target)?;
        let u = self.units[i];
        if u.hp <= 0 {
            return None;
        }
        if u.kind == KIND_BASE {
            let (w, h) = self.structure_size(u.id).unwrap_or((1, 1));
            Some((
                u.x.saturating_add(w.saturating_sub(1) / 2),
                u.y.saturating_add(h.saturating_sub(1) / 2),
            ))
        } else {
            Some((u.x, u.y))
        }
    }

    fn script_facility_approach(&mut self, side: u8, unit: u32, building: u32) -> bool {
        let Some(ui) = self.index_of(unit) else {
            return false;
        };
        let Some(bi) = self.index_of(building) else {
            return false;
        };
        if self.units[ui].side != side {
            return false;
        }
        if self.adjacent_to_capture_target(ui, bi) {
            self.agents[ui].order = Order::Idle;
            self.agents[ui].retaliate = false;
            return true;
        }
        self.ensure_occupancy();
        let Some((x, y)) = self.capture_approach_cell(ui, bi) else {
            return false;
        };
        self.cancel_boarding(&[unit]);
        self.cancel_garrison(&[unit]);
        self.cancel_capture(&[unit]);
        let Some(ui) = self.index_of(unit) else {
            return false;
        };
        self.clear_maneuver(ui);
        self.leave_stance(ui);
        self.agents[ui].order = Order::Move { x, y };
        self.agents[ui].retaliate = false;
        true
    }

    /// Board one passenger into a living same-side KIND_BASE lift carrier.
    fn script_facility_board(&mut self, side: u8, unit: u32, building: u32) -> bool {
        let Some(bi) = self.index_of(building) else {
            return false;
        };
        let b = self.units[bi];
        if b.side != side || b.hp <= 0 || b.kind != KIND_BASE {
            return false;
        }
        let capacity = self.agents[bi].lift[0];
        let limit = self.agents[bi].lift[1];
        if capacity == 0 {
            return false;
        }
        let Some(ui) = self.index_of(unit) else {
            return false;
        };
        let size = self.agents[ui].lift[2].max(1);
        // Temporarily treat the building as a scenario carrier by boarding through
        // embark when already adjacent; otherwise issue a footprint approach then
        // re-board next tick from the script seek loop.
        if self.adjacent_to_capture_target(ui, bi) {
            let occupied = self.transport_occupied_size(building);
            if occupied.saturating_add(u32::from(size)) > u32::from(capacity) {
                return false;
            }
            if size > limit && limit > 0 {
                return false;
            }
            self.cancel_capture(&[unit]);
            self.cancel_garrison(&[unit]);
            let Some(ui) = self.index_of(unit) else {
                return false;
            };
            self.embark_at(ui, size, building, true);
            return true;
        }
        self.script_facility_approach(side, unit, building)
    }

    fn assign_mission_at(&mut self, ui: usize, mission: i32, foe: Option<u8>) {
        match mission {
            MISSION_SLEEP | MISSION_WAIT | MISSION_STOP => {
                self.agents[ui].order = Order::Idle;
                self.agents[ui].retaliate = false;
                self.agents[ui].maneuver = Maneuver::None;
            }
            MISSION_AREA_GUARD | MISSION_STICKY | MISSION_GUARD
                if self.foot_deployment(ui).is_some() || self.abilities.rows[ui].guard_area =>
            {
                let id = self.units[ui].id;
                match mission {
                    MISSION_AREA_GUARD => self.scenario_area_guard(id),
                    MISSION_STICKY => self.scenario_sticky(id),
                    _ => {
                        if let Some(rate) = self.infantry_guard_ticks {
                            self.scenario_ground_guard(id, rate);
                        }
                    }
                }
                self.agents[ui].maneuver = Maneuver::None;
                self.agents[ui].retaliate = false;
                self.agents[ui].order = self
                    .script_local_foe(ui, foe)
                    .map_or(Order::Idle, |target| Order::Guard { target });
            }
            MISSION_GUARD | MISSION_STICKY => {
                self.agents[ui].maneuver = Maneuver::None;
                self.agents[ui].retaliate = false;
                if let Some(target) = self.script_local_foe(ui, foe) {
                    self.agents[ui].order = Order::Guard { target };
                } else {
                    self.agents[ui].order = Order::Idle;
                }
            }
            MISSION_AREA_GUARD => {
                self.agents[ui].maneuver = Maneuver::None;
                self.agents[ui].retaliate = false;
                // In-range acquire as Attack so brief chase is allowed; outer layer reassigns.
                if let Some(target) = self.script_local_foe(ui, foe) {
                    self.agents[ui].order = Order::Attack { target };
                } else {
                    self.agents[ui].order = Order::Idle;
                }
            }
            MISSION_ATTACK | MISSION_HUNT | MISSION_AMBUSH | MISSION_ATTACK_MOVE => {
                self.agents[ui].maneuver = Maneuver::None;
                self.agents[ui].retaliate = false;
                if let Some(target) = self.script_hunt_foe(ui, foe) {
                    self.agents[ui].order = Order::Attack { target };
                } else {
                    self.agents[ui].order = Order::Idle;
                }
            }
            _ => {}
        }
    }

    /// Opposing combatant side for scripted aggression (ally / neutral → none).
    fn script_foe_side(side: u8) -> Option<u8> {
        match side {
            SIDE_PLAYER => Some(SIDE_ENEMY),
            SIDE_ENEMY => Some(SIDE_PLAYER),
            SIDE_ALLY | SIDE_NEUTRAL => None,
            _ => None,
        }
    }

    /// Nearest engageable foe already inside weapon range (uses targeting when available).
    fn script_local_foe(&mut self, ui: usize, foe: Option<u8>) -> Option<u32> {
        if !self.has_weapon(ui) {
            return None;
        }
        let foe = foe?;
        let target = self.nearest_living_in_weapon_range(ui, foe)?;
        let ti = self.index_of(target)?;
        if !self.can_engage_target(ui, ti) {
            return None;
        }
        Some(target)
    }

    /// Nearest engageable foe anywhere on the map (Hunt / Attack).
    fn script_hunt_foe(&mut self, ui: usize, foe: Option<u8>) -> Option<u32> {
        if !self.has_weapon(ui) {
            return None;
        }
        let foe = foe?;
        let ux = self.units[ui].x;
        let uy = self.units[ui].y;
        // Prefer an in-range quarry via the spatial index before a full nearest scan.
        if let Some(target) = self.nearest_living_in_weapon_range(ui, foe) {
            if let Some(ti) = self.index_of(target) {
                if self.can_engage_target(ui, ti) {
                    return Some(target);
                }
            }
        }
        let target = self.nearest_living(ui, foe, ux, uy)?;
        let ti = self.index_of(target)?;
        if !self.can_engage_target(ui, ti) {
            return None;
        }
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        CampaignEvent, KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, Quarters, SIDE_ALLY, SIDE_ENEMY,
        SIDE_NEUTRAL, SIDE_PLAYER, Unit, UnitSpec, default_hp,
    };
    use super::{
        FACILITY_BATTLE_BUNKER, FACILITY_BIO_REACTOR, FACILITY_GRINDER, MISSION_AREA_GUARD,
        MISSION_GUARD, MISSION_HUNT, MISSION_SLEEP,
    };
    use crate::battle::Battle;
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
        vec![false; (w as usize).saturating_mul(h as usize)]
    }

    fn gun(range_cells: i32, damage: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: range_cells.saturating_mul(256),
            damage,
            rof: 8,
            speed: 5,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    #[test]
    fn script_assign_guard_area_hunt_and_gates() {
        let mut b = Battle::new(
            12,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 10, 0),
                u(4, SIDE_ALLY, KIND_INFANTRY, 5, 0),
            ],
            open_map(12, 1),
        );
        assert!(b.configure(1, gun(3, 20)));
        assert!(b.configure(2, gun(3, 20)));
        assert!(b.configure(3, gun(3, 20)));
        assert!(b.configure(4, gun(3, 20)));

        // Non-campaign / neutral side ignored.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_HUNT);
        assert!(b.order_idle(1));
        b.set_campaign(true);
        b.script_assign(SIDE_NEUTRAL, &[1], MISSION_HUNT);
        assert!(b.order_idle(1));

        // Guard: only the in-range foe (id 2), never the distant one.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_GUARD);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Guard { target: 2 }
        ));
        b.script_stop(SIDE_PLAYER, &[1]);
        assert!(b.order_idle(1));

        // AreaGuard uses Attack so chase is allowed.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_AREA_GUARD);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));
        b.script_stop(SIDE_PLAYER, &[1]);

        // Hunt reaches the nearest foe even when another is farther.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_HUNT);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));

        // Ally stays passive under Hunt; Sleep clears aggression.
        b.script_stop(SIDE_PLAYER, &[1]);
        b.script_assign(SIDE_ALLY, &[4], MISSION_HUNT);
        assert!(b.order_idle(4));
        let idx = b.index_of(1).unwrap();
        b.agents[idx].order = Order::Attack { target: 2 };
        // Busy units are skipped.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_SLEEP);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));
        b.script_stop(SIDE_PLAYER, &[1]);
        b.script_assign(SIDE_PLAYER, &[1], MISSION_SLEEP);
        assert!(b.order_idle(1));

        b.end_campaign(SIDE_PLAYER);
        b.script_assign(SIDE_ENEMY, &[2], MISSION_HUNT);
        assert!(b.order_idle(2), "ended campaign rejects assign");
    }

    #[test]
    fn script_delete_spares_buildings_and_others() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_BASE, 3, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(3, 2, 1));
        let before = b.units().len();
        b.script_delete(SIDE_ENEMY, &[1, 3, 4]);
        // Building 3 and foreign 4 spared; only id 1 removed.
        assert!(b.units().iter().any(|u| u.id == 2 && u.hp > 0));
        assert!(b.units().iter().any(|u| u.id == 3 && u.hp > 0));
        assert!(b.units().iter().any(|u| u.id == 4 && u.hp > 0));
        assert!(!b.units().iter().any(|u| u.id == 1));
        assert_eq!(b.units().len(), before - 1);
        assert!(b.building_covers(3, 3, 0));
        assert!(b.building_covers(3, 4, 0));
        assert!(!b.building_covers(3, 5, 0));
        // Kind default infantry damage before configure.
        assert_eq!(b.script_threat(2), 12);
        assert!(b.configure(2, gun(2, 40)));
        assert_eq!(b.script_threat(2), 40);
        assert_eq!(b.script_threat(99), 0);
    }

    #[test]
    fn script_assign_enemy_guard_versus_area_guard() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            ],
            open_map(8, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gun(4, 15)));
        assert!(b.configure(2, gun(4, 15)));
        b.script_assign(SIDE_ENEMY, &[1], MISSION_GUARD);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Guard { target: 2 }
        ));
        b.script_stop(SIDE_ENEMY, &[1]);
        b.script_assign(SIDE_ENEMY, &[1], MISSION_AREA_GUARD);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));
    }

    #[test]
    fn script_transport_vacancies_boarded_only_and_team_any() {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0), // kind default; not a carrier
                u(10, SIDE_PLAYER, KIND_TANK, 4, 0),
            ],
            open_map(8, 2),
        );
        b.set_campaign(true);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.configure_lift(10, 2, 1, 1));
        // Non-carrier / missing / dead → 0.
        assert_eq!(b.script_transport_vacancies(3), 0);
        assert_eq!(b.script_transport_vacancies(99), 0);
        assert_eq!(b.script_transport_vacancies(10), 2);
        assert!(b.script_any_transport_vacancies(&[1, 10]));
        assert!(!b.script_any_transport_vacancies(&[1, 2, 3]));

        // Instant Full preload fills seats; vacancies drop to zero.
        assert!(b.script_load(SIDE_PLAYER, &[1, 2, 10], true));
        assert_eq!(b.script_transport_vacancies(10), 0);
        assert!(!b.script_any_transport_vacancies(&[1, 2, 10]));
        // Dead carrier reports 0 even if lift was configured.
        let ci = b.index_of(10).unwrap();
        b.units[ci].hp = 0;
        assert_eq!(b.script_transport_vacancies(10), 0);
    }

    #[test]
    fn script_delete_records_deleted_only_for_silent_removals() {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_BASE, 3, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 6, 0),
            ],
            open_map(8, 2),
        );
        // Non-campaign: silent delete is a no-op and records nothing.
        b.script_delete(SIDE_ENEMY, &[1, 2]);
        assert!(b.campaign_events().is_empty());
        assert!(b.units().iter().any(|u| u.id == 1 && u.hp > 0));

        b.set_campaign(true);
        // Building 3 + foreign 4 skipped; only living same-side non-bases deleted.
        b.script_delete(SIDE_ENEMY, &[1, 3, 4, 2, 99]);
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Deleted { id: 1 },
                CampaignEvent::Deleted { id: 2 },
            ]
        );
        assert!(!b.units().iter().any(|u| u.id == 1));
        assert!(!b.units().iter().any(|u| u.id == 2));
        assert!(b.units().iter().any(|u| u.id == 3 && u.hp > 0));
        assert!(b.units().iter().any(|u| u.id == 4 && u.hp > 0));
        assert!(b.units().iter().any(|u| u.id == 5 && u.hp > 0));
        assert!(
            !b.campaign_events()
                .iter()
                .any(|e| matches!(e, CampaignEvent::Destroyed { .. })),
            "script silent delete must not look like combat death"
        );

        b.clear_campaign_events();
        // scenario_destroy is a different production entry — unsourced Destroyed, never Deleted.
        b.scenario_destroy(&[5]);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 5, attacker: 0 }],
            "scenario_destroy records unsourced Destroyed, not silent Deleted"
        );
        assert!(
            !b.campaign_events()
                .iter()
                .any(|e| matches!(e, CampaignEvent::Deleted { .. })),
            "script silent delete must stay exclusive to script_delete"
        );
        assert!(!b.units().iter().any(|u| u.id == 5));
    }

    #[test]
    fn script_grind_consume_adjacent_records_consumed() {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(10, SIDE_ENEMY, KIND_BASE, 2, 0),
            ],
            open_map(8, 2),
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(10, 1, 1));
        // bit0 = grinding
        assert!(b.script_facility_ok(1, 10, FACILITY_GRINDER, 1));
        assert!(b.script_facility_enter(SIDE_ENEMY, 1, 10, FACILITY_GRINDER, 1));
        assert!(b.script_facility_adjacent(1, 10));
        assert!(b.script_grind_consume(SIDE_ENEMY, 1, 10));
        assert!(!b.units().iter().any(|u| u.id == 1));
        assert!(
            b.campaign_events()
                .iter()
                .any(|e| matches!(e, CampaignEvent::Consumed { id: 1 }))
        );
    }

    #[test]
    fn script_facility_board_into_absorb_building() {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(10, SIDE_PLAYER, KIND_BASE, 2, 0),
            ],
            open_map(8, 2),
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(10, 1, 1));
        assert!(b.configure_lift(10, 2, 1, 1));
        assert!(b.configure_lift(1, 0, 1, 1));
        // bit2 = infantry absorb
        assert!(b.script_facility_enter(SIDE_PLAYER, 1, 10, FACILITY_BIO_REACTOR, 4));
        assert!(b.is_carried(1) || b.script_facility_adjacent(1, 10));
    }

    #[test]
    fn script_iron_pulse_arms_invulnerability_without_heal() {
        let mut b = Battle::new(
            6,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gun(2, 10)));
        let i = b.index_of(1).unwrap();
        b.units[i].hp = 10;
        b.script_iron_pulse(&[1], 30);
        assert_eq!(
            b.units()[b.index_of(1).unwrap()].hp,
            10,
            "iron must not heal"
        );
        assert!(b.status_invulnerable(1));
    }

    #[test]
    fn script_chronoshift_refuses_teleport_substitute() {
        let mut b = Battle::new(
            12,
            12,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 8, 8),
            ],
            open_map(12, 12),
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(2, 2, 2));
        let (dx, dy) = b.script_chrono_destination(2).unwrap();
        let moved = b.script_chronoshift(&[1], dx, dy);
        assert!(
            moved.is_empty(),
            "sim must not single-teleport; Support owns chrono"
        );
        let u = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((u.x, u.y), (0, 0));
    }

    #[test]
    fn script_facility_grinder_rejects_unmarked_own_building() {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(10, SIDE_ENEMY, KIND_BASE, 2, 0),
            ],
            open_map(8, 2),
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(10, 1, 1));
        assert!(
            !b.script_facility_ok(1, 10, FACILITY_GRINDER, 0),
            "unmarked own building must not count as grinder"
        );
        assert!(b.script_facility_ok(1, 10, FACILITY_GRINDER, 1));
    }

    #[test]
    fn script_battle_bunker_rejects_map_garrison_shelter() {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(10, SIDE_PLAYER, KIND_BASE, 3, 0),
            ],
            open_map(8, 2),
        );
        b.set_campaign(true);
        let mut q = Quarters {
            capacity: 3,
            occupier: true,
            map_garrison: true,
            ..Quarters::default()
        };
        assert!(b.configure_quarters(10, q));
        q.occupier = true;
        assert!(b.configure_quarters(1, q));
        // bit4 = battle bunker mark; map_garrison quarters still reject.
        assert!(!b.script_facility_ok(1, 10, FACILITY_BATTLE_BUNKER, 16));
    }
}
