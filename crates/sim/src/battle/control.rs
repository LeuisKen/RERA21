//! Mind-control links, overload, and eligibility for [`Battle`].
//! Parent owns `Agent::special`, `Battle::control`, combat wiring, and tick order.
//!
//! Special warhead hit / status clocks are nested here (`warheads` / `status`) so
//! they share the existing [`Control`] field without editing `battle.rs`.

#[path = "status.rs"]
pub(super) mod status;
#[path = "warheads.rs"]
pub(super) mod warheads;

pub use warheads::{CombatDamage, WarheadEffects, WarheadHitResult};

use alloc::vec::Vec;

use super::{
    Battle, KIND_BASE, MOBILITY_FLY, Order, SIDE_ALLY, SIDE_NEUTRAL, SIDE_PLAYER, kind_stats,
    primary_weapon, weapon_can_hit,
};

/// Initial delay from controller creation. Later visits use the active table row.
const OVERLOAD_FIRST_CHECK_FRAMES: u16 = 30;

/// Per-unit special flags (mind control / engineer / capture).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Special {
    pub capacity: u8,
    pub infinite: bool,
    pub immune: bool,
    pub powered: bool,
    pub engineer: bool,
    pub capturable: bool,
}

/// Overload table: count thresholds, damage, and inter-hit frames (4 rows).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Overload {
    pub count: [u16; 4],
    pub damage: [u16; 4],
    pub frames: [u16; 4],
}

impl Default for Overload {
    fn default() -> Self {
        Self {
            count: [3, 6, 10, 50],
            damage: [0, 50, 100, 500],
            frames: [30, 60, 60, 60],
        }
    }
}

/// Sparse control links + overload clocks. Empty vecs allocate nothing.
#[derive(Default)]
pub(super) struct Control {
    links: Vec<Link>,
    track_orders: bool,
    changes: alloc::collections::VecDeque<ControlChange>,
    /// Permanent ownership survives the loss of the caster. Only the ring
    /// needs an animation clock, keyed by the victim's stable unit id.
    pub(super) permanent: alloc::collections::BTreeMap<u32, u32>,
    overload: Vec<OverloadClock>,
    table: Overload,
    /// Player power grid; powered controllers release when this is false.
    powered: bool,
    /// Distinct campaign houses can share a tactical side but never share energy.
    house_balance: Vec<(u32, i64)>,
    changed_grids: Vec<(u8, Option<u32>)>,
    /// Optional C4-warhead verses for overload damage (millipercent).
    overload_verses: Option<[i32; 11]>,
    /// Special warhead bindings + combat-damage knobs.
    warheads: warheads::Warheads,
    /// Hit-status clocks (berserk / parasite / temporal / Ivan / …).
    status: status::Status,
}

#[derive(Clone, Copy)]
struct Link {
    started: u32,
    owner: u32,
    target: u32,
    original_side: u8,
    original_house: Option<(u32, u8)>,
    controller_house: Option<u32>,
    controller_side: u8,
}

/// Stable transfer data for the mission dispatcher. The controller can be
/// gone when its captive is returned, so retain its last house information.
#[derive(Clone, Copy, Debug)]
pub struct ControlChange {
    pub controller: u32,
    pub controller_house: Option<u32>,
    pub controller_side: u8,
    pub unit: u32,
    pub side: u8,
    pub roll: Option<u8>,
    pub hp: i32,
    pub strength: i32,
}

#[derive(Clone, Copy)]
struct OverloadClock {
    owner: u32,
    countdown: u16,
    flash: u8,
    warned: bool,
}

/// Read-only occupancy of a controller. Overload flashes on the damage tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControlLoad {
    pub held: usize,
    pub capacity: usize,
    pub overloaded: bool,
    pub flashing: bool,
}

impl Battle {
    /// Enable the mission handoff when a consumer is bound to this battle.
    pub fn enable_control_orders(&mut self) {
        self.control.track_orders = true;
    }

    pub fn next_control_change(&mut self) -> Option<ControlChange> {
        self.control.changes.pop_front()
    }

    fn control_changed(&mut self, link: Link, ti: usize) {
        if !self.control.track_orders {
            return;
        }
        let unit = self.units[ti];
        let roll = self
            .computer_controlled(ti)
            .then(|| self.scenario_rng.range(1..=100) as u8);
        self.control.changes.push_back(ControlChange {
            controller: link.owner,
            controller_house: link.controller_house,
            controller_side: link.controller_side,
            unit: unit.id,
            side: unit.side,
            roll,
            hp: unit.hp,
            strength: self.unit_max_hp(ti),
        });
    }

    /// Bind special flags on a living unit. Does not change HP or orders.
    pub fn configure_special(&mut self, id: u32, special: Special) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        // The controller owns the clock even with no links. An upgrade or
        // allegiance change can rebind the same controller during a visit.
        if special.infinite {
            self.ensure_overload_clock(id);
        } else if self.agents[i].special.infinite {
            self.control.overload.retain(|clock| clock.owner != id);
        }
        self.agents[i].special = special;
        true
    }

    /// Replace the battle-wide overload table (infinite controllers).
    pub fn set_overload(&mut self, o: Overload) {
        self.control.table = o;
    }

    pub(super) fn begin_grid_visits(&mut self) {
        self.control.changed_grids.clear();
    }

    fn grid_key(&self, ui: usize) -> (u8, Option<u32>) {
        (self.units[ui].side, self.controlling_house(ui))
    }

    pub(super) fn dirty_grid(&mut self, ui: usize) {
        let key = self.grid_key(ui);
        if !self.control.changed_grids.contains(&key) {
            self.control.changed_grids.push(key);
        }
    }

    pub(super) fn visit_grid_site(&mut self, ui: usize) {
        let hp = self.units[ui].hp;
        if self.agents[ui].grid_visit_hp != hp {
            self.dirty_grid(ui);
            self.agents[ui].grid_visit_hp = hp;
        }
    }

    /// Health used for house settlement. A late hit becomes observable on the
    /// building's next visit. If any site has already invalidated the grid,
    /// settlement instead recalculates the entire house at current health.
    pub fn grid_health(&self, ui: usize) -> i32 {
        let hp = self.units[ui].hp;
        let last = self.agents[ui].grid_visit_hp;
        if last > 0
            && hp > 0
            && hp != last
            && !self.control.changed_grids.contains(&self.grid_key(ui))
        {
            last
        } else {
            hp
        }
    }

    /// Update player power. Powered controllers drop links when unpowered.
    pub fn set_control_power(&mut self, powered: bool) {
        self.control.powered = powered;
    }

    /// The campaign host supplies one signed contribution per live building.
    /// Retain the allocation in between steps. House slots need not be dense.
    pub fn begin_house_grid(&mut self) {
        self.control.house_balance.clear();
    }

    pub fn add_house_power(&mut self, slot: u32, net: i32) {
        let rows = &mut self.control.house_balance;
        match rows.binary_search_by_key(&slot, |p| p.0) {
            Ok(i) => rows[i].1 += i64::from(net),
            Err(i) => rows.insert(i, (slot, i64::from(net))),
        }
    }

    /// Whether the mission house that owns `id` covers its power drain. `None`
    /// outside missions and for the player, whose production keeps the balance.
    pub fn mission_grid_online(&self, id: u32) -> Option<bool> {
        self.house_powered(self.index_of(id)?)
    }

    pub(super) fn house_powered(&self, ui: usize) -> Option<bool> {
        let rows = &self.control.house_balance;
        if rows.is_empty() {
            return None;
        }
        let slot = self.controlling_house(ui)?;
        let i = rows.binary_search_by_key(&slot, |p| p.0).ok()?;
        Some(rows[i].1 >= 0)
    }

    /// A drained building cannot fire or work, whatever its supply.
    pub(super) fn weapon_powered(&self, ui: usize) -> bool {
        self.supplied(ui)
            && (self.units[ui].kind != KIND_BASE || !self.is_drain_victim(self.units[ui].id))
    }

    /// Both the scenario switch and insufficient grid output can be bypassed by
    /// a charged tower. Power follows the current owner on capture or release.
    pub(super) fn supplied(&self, ui: usize) -> bool {
        if ui >= self.units.len() || ui >= self.agents.len() || self.offline_at(ui) {
            return false;
        }
        let u = self.units[ui];
        if u.kind != KIND_BASE {
            return true;
        }
        self.abilities.rows[ui].overpower.has_chargers_to_power_on() || self.grid_supplied(ui)
    }

    /// The grid state excludes power provided by the infantry themselves.
    pub(super) fn grid_supplied(&self, ui: usize) -> bool {
        let u = self.units[ui];
        if !self.abilities.rows[ui].turned_on {
            return false;
        }
        if !self.agents[ui].special.powered {
            return true;
        }
        !self.grid_drained(u.side)
            && if u.side == SIDE_PLAYER {
                self.control.powered
            } else {
                self.detector_powered(ui, true)
            }
    }

    /// Active links as `(controller_id, target_id)` in sparse storage order.
    pub fn control_links(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.control.links.iter().map(|l| (l.owner, l.target))
    }

    pub fn control_load(&self, id: u32) -> Option<ControlLoad> {
        let i = self.index_of(id)?;
        let special = self.agents[i].special;
        if self.units[i].hp <= 0 || special.capacity == 0 {
            return None;
        }
        let held = self.link_count(id);
        let capacity = usize::from(special.capacity);
        let overloaded = special.infinite && held > capacity;
        let flashing = overloaded
            && self
                .control
                .overload
                .iter()
                .any(|clock| clock.owner == id && clock.flash > 0);
        Some(ControlLoad {
            held,
            capacity,
            overloaded,
            flashing,
        })
    }

    pub fn permanent_control(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.control
            .permanent
            .iter()
            .map(|(&id, &start)| (id, self.tick.saturating_sub(start)))
    }

    pub fn timed_control_links(&self) -> impl Iterator<Item = (u32, u32, u32)> + '_ {
        self.control
            .links
            .iter()
            .map(|l| (l.owner, l.target, self.tick.saturating_sub(l.started)))
    }

    /// Whether `id` is currently under a temporary mind-control link.
    pub fn is_controlled(&self, id: u32) -> bool {
        self.control.links.iter().any(|l| l.target == id)
    }

    /// Whether attacker index `ai` may mind-control target index `ti` (range ignored).
    pub(super) fn control_eligible(&self, ai: usize, ti: usize) -> bool {
        if ai >= self.units.len() || ti >= self.units.len() || ai == ti {
            return false;
        }
        let attacker = self.units[ai];
        let target = self.units[ti];
        if attacker.hp <= 0 || target.hp <= 0 {
            return false;
        }
        let special = self.agents[ai].special;
        if special.capacity == 0 {
            return false;
        }
        // Player powered towers need the player power grid.
        if special.powered && !self.weapon_powered(ai) {
            return false;
        }
        // Nested control: a controlled unit cannot itself acquire.
        if self.is_controlled(attacker.id) {
            return false;
        }
        if !self.valid_control_target(attacker.side, ti) {
            return false;
        }
        if self.agents[ai].spec.is_some() {
            if !self.primary_can_hit_target(ai, ti) {
                return false;
            }
        } else if target.kind == KIND_BASE {
            return false;
        }
        special.infinite
            || special.capacity == 1
            || self.link_count(attacker.id) < usize::from(special.capacity)
    }

    fn valid_control_target(&self, side: u8, ti: usize) -> bool {
        let target = self.units[ti];
        // A passive map owner has no seat to be hostile to. In a skirmish only
        // the alliance shared by all seats protects its units. A mission tests
        // the treaties of both houses before a target gets here.
        let blocked = if target.side == SIDE_NEUTRAL && side != SIDE_NEUTRAL {
            self.agents[ti].common_ally
        } else {
            self.control_sides_blocked(side, target.side)
        };
        if target.hp <= 0 || blocked {
            return false;
        }
        if self.agents[ti].special.immune {
            return false;
        }
        if self.is_controlled(target.id) {
            return false;
        }
        if self.is_controlling(target.id) {
            return false;
        }
        if self.agents[ti].mobility == MOBILITY_FLY {
            return false;
        }
        // A loaded vehicle remains a valid target. The occupants are
        // not independent targets, and do not change house with its hull.
        if self.status_invulnerable(target.id)
            || (target.kind == KIND_BASE && self.carrier_has_cargo(target.id))
        {
            return false;
        }
        // Unfinished kind-2 (buildup window) cannot be mind-controlled; ready clears the gate.
        if self.building_up(ti) {
            return false;
        }
        true
    }

    /// The passenger owns the link, not the vehicle supplying its position.
    /// Passive acquisition cannot displace an already controlled victim.
    pub(in crate::battle) fn rider_can_control(
        &self,
        id: u32,
        side: u8,
        capacity: u8,
        ti: usize,
    ) -> bool {
        !self.is_controlled(id)
            && self.link_count(id) < usize::from(capacity)
            && self.valid_control_target(side, ti)
    }

    pub(in crate::battle) fn rider_control(&mut self, id: u32, side: u8, ti: usize) {
        self.transfer_control(id, side, ti);
    }

    /// Whether mind-controller `ai` may auto-acquire a new victim.
    /// False when capacity is 0, or finite slots are already full (single- or multi-slot).
    /// Infinite controllers never fill; manual single-slot attack may still retarget via fire.
    pub(super) fn control_can_auto_acquire(&self, ai: usize) -> bool {
        if ai >= self.units.len() {
            return false;
        }
        let special = self.agents[ai].special;
        if special.capacity == 0 {
            return false;
        }
        if special.infinite {
            return true;
        }
        let held = self.link_count(self.units[ai].id);
        held < usize::from(special.capacity)
    }

    /// Apply a mind-control hit: ownership transfer only, primary ROF cooldown.
    /// Single-slot (`capacity == 1`, not infinite) releases the previous victim first.
    /// Multi-slot at capacity rejects; infinite never caps.
    pub(super) fn control_fire(&mut self, ai: usize, ti: usize) -> bool {
        if !self.control_eligible(ai, ti) {
            return false;
        }
        let owner_id = self.units[ai].id;
        let special = self.agents[ai].special;
        let new_side = self.units[ai].side;

        // Single-slot active retarget: free the previous link before taking the new one.
        if !special.infinite && special.capacity == 1 && self.link_count(owner_id) > 0 {
            self.release_owner_links(owner_id);
            // Target may have become ineligible only if it was the released victim (same id).
            if !self.control_eligible(ai, ti) {
                return false;
            }
        }

        if !special.infinite {
            let held = self.link_count(owner_id);
            if held >= usize::from(special.capacity.max(1)) {
                return false;
            }
        }

        self.disclose_fire(ai, ti, self.agents[ai].ballistics[0].concealed_fire);
        self.transfer_control(owner_id, new_side, ti);
        // Controller stops the current attack after a successful hit.
        self.agents[ai].order = Order::Idle;
        self.agents[ai].retaliate = false;
        self.clear_maneuver(ai);
        self.agents[ai].cooldown = self.primary_rof(ai);
        true
    }

    fn transfer_control(&mut self, owner_id: u32, new_side: u8, ti: usize) {
        let target_id = self.units[ti].id;
        let original_side = self.units[ti].side;
        let link = Link {
            started: self.tick,
            owner: owner_id,
            target: target_id,
            original_side,
            original_house: self.agents[ti].house,
            controller_house: self.mission_house(owner_id).or_else(|| {
                let (_, carrier, _) = self.transport.open_rider(owner_id)?;
                self.mission_house(carrier)
            }),
            controller_side: new_side,
        };
        self.switch_control(
            ti,
            new_side,
            link.controller_house.map(|slot| (slot, new_side)),
        );

        self.emit_visual(
            ti,
            super::CombatVisualKind::ControlTaken {
                previous_side: original_side,
            },
        );
        self.record_campaign_event(super::CampaignEvent::Controlled {
            target: target_id,
            controller: owner_id,
            controller_house: link.controller_house,
        });
        self.control.links.push(link);
        self.control_changed(link, ti);
    }

    /// Advance infinite-controller overload clocks and apply table damage.
    /// Empty overload list is O(1). Controller death restores victims the same tick.
    /// Always ends with [`Battle::tick_status`] so hit-status clocks advance every tick.
    pub(super) fn tick_control(&mut self) {
        if !self.control.overload.is_empty() {
            self.tick_overload_clocks();
        }
        self.tick_status();
    }

    fn tick_overload_clocks(&mut self) {
        let mut i = 0;
        while i < self.control.overload.len() {
            let owner = self.control.overload[i].owner;
            let Some(ai) = self.index_of(owner) else {
                self.control.overload.remove(i);
                continue;
            };
            if self.units[ai].hp <= 0 || !self.agents[ai].special.infinite {
                self.control.overload.remove(i);
                continue;
            }
            let clock = &mut self.control.overload[i];
            clock.flash = clock.flash.saturating_sub(1);
            if clock.countdown > 0 {
                clock.countdown -= 1;
                i += 1;
                continue;
            }
            let index = overload_row(self.link_count(owner), &self.control.table);
            let clock = &mut self.control.overload[i];
            clock.countdown = self.control.table.frames[index];
            let raw = i32::from(self.control.table.damage[index]);
            if raw == 0 {
                clock.warned = false;
                i += 1;
                continue;
            }
            clock.flash = 10;
            if !clock.warned {
                clock.warned = true;
                self.emit_visual(ai, super::CombatVisualKind::ControlOverload);
            }
            let damage = self.warhead_scale_damage(ai, raw);
            if damage > 0 {
                // Attacker-less combat HP drop (no Shot / no forged firer). Record via the
                // shared campaign health path; tick_control runs before advance_projectiles
                // clears the readable buffer, so combat is staged through pending.
                let before = self.units[ai].hp;
                let next = (before - damage).max(0);
                self.units[ai].hp = next;
                self.push_campaign_health_change_pre_clear(owner, ai, before, next, true);
                if next == 0 {
                    // Lethal overload: release victims this tick before continuing.
                    self.release_owner_links(owner);
                    self.control.overload.remove(i);
                    self.combat_fell(ai, 0);
                    continue;
                }
            }
            i += 1;
        }
    }

    /// Detach scenario units from the mind-control graph without HP damage.
    /// First drops links where `ids` are targets (no side restore — caller takes over).
    /// Outgoing links restore the other victims while live controllers keep their clock.
    pub(super) fn detach_scenario_control(&mut self, ids: &[u32]) {
        if ids.is_empty() || self.control.links.is_empty() {
            return;
        }
        // Phase 1: strip incoming control without restoring side.
        let mut i = 0;
        while i < self.control.links.len() {
            let link = self.control.links[i];
            if !ids.contains(&link.target) {
                i += 1;
                continue;
            }
            self.control.links.remove(i);
        }
        // Phase 2: release outgoing control and restore remaining victims.
        for &id in ids {
            if self.is_controlling(id) {
                self.release_owner_links(id);
            }
        }
    }

    /// Drop invalid links and restore living victims. Walks the link vec only.
    pub(super) fn release_lost_control(&mut self) {
        if self.control.links.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.control.links.len() {
            let link = self.control.links[i];
            let owner_ok = match self.index_of(link.owner) {
                Some(ai) if self.units[ai].hp > 0 && !self.is_controlled(link.owner) => {
                    let side = self.units[ai].side;
                    // Power grid only gates player-side powered towers; enemies ignore it.
                    if self.agents[ai].special.powered && !self.weapon_powered(ai) {
                        false
                    } else {
                        // Owner flipped sides (e.g. captured): victim side no longer matches.
                        match self.index_of(link.target) {
                            Some(ti) if self.units[ti].hp > 0 => self.units[ti].side == side,
                            _ => true,
                        }
                    }
                }
                None => self
                    .transport
                    .open_rider(link.owner)
                    .is_some_and(|(_, carrier, side)| {
                        self.index_of(carrier).is_some_and(|i| self.units[i].hp > 0)
                            && self
                                .index_of(link.target)
                                .is_some_and(|i| self.units[i].side == side)
                    }),
                _ => false,
            };
            let target_alive = self
                .index_of(link.target)
                .is_some_and(|ti| self.units[ti].hp > 0);
            if owner_ok && target_alive {
                i += 1;
                continue;
            }
            self.control.links.remove(i);
            if target_alive {
                self.restore_victim(link);
            }
        }
    }

    fn is_controlling(&self, id: u32) -> bool {
        self.control.links.iter().any(|l| l.owner == id)
    }

    fn link_count(&self, owner: u32) -> usize {
        self.control
            .links
            .iter()
            .filter(|l| l.owner == owner)
            .count()
    }

    fn carrier_has_cargo(&self, carrier_id: u32) -> bool {
        self.passengers().any(|(c, _)| c == carrier_id)
    }

    fn primary_can_hit_target(&self, ai: usize, ti: usize) -> bool {
        let Some(spec) = self.agents[ai].spec.as_ref() else {
            return false;
        };
        let weapon = primary_weapon(spec);
        let air = self.air_target(ti);
        let armor = self.agents[ti].spec.map(|s| s.armor).unwrap_or(0);
        weapon_can_hit(weapon, air, armor)
    }

    fn primary_rof(&self, ai: usize) -> u16 {
        match self.agents[ai].spec.as_ref() {
            Some(spec) => primary_weapon(spec).rof,
            None => kind_stats(self.units[ai].kind).cooldown,
        }
    }

    fn ensure_overload_clock(&mut self, owner: u32) {
        if self.control.overload.iter().any(|c| c.owner == owner) {
            return;
        }
        self.control.overload.push(OverloadClock {
            owner,
            countdown: OVERLOAD_FIRST_CHECK_FRAMES,
            flash: 0,
            warned: false,
        });
    }

    fn release_owner_links(&mut self, owner: u32) {
        let mut i = 0;
        while i < self.control.links.len() {
            if self.control.links[i].owner != owner {
                i += 1;
                continue;
            }
            let link = self.control.links.remove(i);
            self.restore_victim(link);
        }
    }

    fn restore_victim(&mut self, link: Link) {
        let Some(ti) = self.index_of(link.target) else {
            return;
        };
        if self.units[ti].hp <= 0 {
            return;
        }
        // Explicit skirmish: if the recorded owner already lost, park as neutral.
        let side = if self.skirmish_configured() && self.skirmish_eliminated(link.original_side) {
            SIDE_NEUTRAL
        } else {
            link.original_side
        };
        self.emit_visual(ti, super::CombatVisualKind::ControlReleased);
        self.switch_control(ti, side, link.original_house);
        self.record_campaign_event(super::CampaignEvent::OwnerChanged { id: link.target });
        self.control_changed(link, ti);
    }

    fn switch_control(&mut self, ti: usize, side: u8, house: Option<(u32, u8)>) {
        let id = self.units[ti].id;
        self.clear_carrier_orders(id);
        self.cancel_capture(&[id]);
        self.cancel_garrison(&[id]);
        self.cancel_entry(&[id]);
        if self.units[ti].kind == super::KIND_BASE {
            self.set_auto_repair(id, false);
        }
        self.transfer_owner(ti, side, house);
        let agent = &mut self.agents[ti];
        agent.order = Order::Idle;
        agent.retaliate = false;
        agent.sleeping = false;
        agent.hunting = false;
        agent.firing_goal = None;
        // Clear the scheduled discharge and pending contact but retain the
        // guard deadline if the new owner leaves the unit on watch.
        agent.scan.ordered();
        // Discard the old target's remaining rounds. Keep the actual timer
        // from the last shot, without charging another full reload.
        agent.burst = Default::default();
        self.clear_maneuver(ti);
    }

    /// Same-owner always blocked; configured skirmish also blocks allies and
    /// requires [`Battle::hostile`] (side #4 ok). Legacy keeps player↔ally.
    fn control_sides_blocked(&self, a: u8, b: u8) -> bool {
        if a == b {
            return true;
        }
        if self.skirmish_configured() {
            !self.hostile(a, b)
        } else {
            matches!((a, b), (SIDE_PLAYER, SIDE_ALLY) | (SIDE_ALLY, SIDE_PLAYER))
        }
    }
}

fn overload_row(held: usize, table: &Overload) -> usize {
    let first = table.count[0];
    let count = held as u16;
    let mut index = 0usize;
    if count > first {
        while index + 1 < table.count.len() {
            index += 1;
            if count <= table.count[index] {
                break;
            }
        }
    }
    index
}

#[cfg(test)]
mod tests;
