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
    /// Optional C4-warhead verses for overload damage (millipercent).
    overload_verses: Option<[i32; 11]>,
    /// Special warhead bindings + combat-damage knobs.
    pub(super) warheads: warheads::Warheads,
    /// Hit-status clocks (berserk / parasite / temporal / Ivan / …).
    pub(super) status: status::Status,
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
        if let Some(row) = self.abilities.rows.get(ui) {
            if row.overpower.has_chargers_to_power_on() {
                return true;
            }
            if !row.turned_on {
                return false;
            }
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
        self.assign_side(ti, side);
        let agent = &mut self.agents[ti];
        agent.house = house;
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
mod tests {
    use super::super::{
        Ballistics, KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, SIDE_NEUTRAL, Shot, TARGETS_ALL,
        TARGETS_GROUND, Unit, UnitSpec, default_hp,
    };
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

    fn mc_spec(damage: i32, rof: u16, verses: [i32; 11]) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        }
    }

    fn mind_controller(b: &mut Battle, id: u32, capacity: u8, infinite: bool) {
        let verses = [1000; 11];
        assert!(b.configure(id, mc_spec(i32::from(capacity.max(1)), 12, verses),));
        assert!(b.configure_special(
            id,
            Special {
                capacity,
                infinite,
                ..Special::default()
            },
        ));
    }

    #[test]
    fn overload_default_table() {
        let o = Overload::default();
        assert_eq!(o.count, [3, 6, 10, 50]);
        assert_eq!(o.damage, [0, 50, 100, 500]);
        assert_eq!(o.frames, [30, 60, 60, 60]);
    }

    #[test]
    fn only_automated_receivers_roll_and_temporary_ownership_is_reversible() {
        for (controller, victim) in [(SIDE_ENEMY, SIDE_PLAYER), (SIDE_PLAYER, SIDE_ENEMY)] {
            let mut b = Battle::new(
                9,
                5,
                vec![
                    u(1, controller, KIND_INFANTRY, 5, 1),
                    u(2, victim, KIND_INFANTRY, 2, 1),
                ],
                open_map(9, 5),
            );
            b.set_campaign(true);
            b.configure_mission_houses(Some(7), []);
            let house = if controller == SIDE_ENEMY { 12 } else { 7 };
            b.assign_mission_house(1, house);
            b.assign_mission_house(2, 19 - house);
            b.enable_control_orders();
            mind_controller(&mut b, 1, 1, false);
            let mut rng = b.scenario_rng.clone();
            let expected = rng.range(1..=100) as u8;
            assert!(!b.control_fire(0, 0));
            assert!(b.next_control_change().is_none());
            assert!(b.control_fire(0, 1));
            let acquired = b.next_control_change().unwrap();
            assert_eq!(
                acquired.roll,
                (controller == SIDE_ENEMY).then_some(expected)
            );
            assert_eq!(b.mission_house(2), Some(house));
            b.release_owner_links(1);
            let released = b.next_control_change().unwrap();
            assert_eq!(released.controller_house, Some(house));
            assert_eq!(released.side, victim);
            assert_eq!(released.roll, (victim == SIDE_ENEMY).then_some(expected));
            assert_eq!(b.mission_house(2), Some(19 - house));
            assert!(b.next_control_change().is_none());
            assert_eq!(b.scenario_rng.range(1..=1000), rng.range(1..=1000));
        }
    }

    #[test]
    fn control_disclosure_is_for_the_victim_before_transfer_only_on_success() {
        for concealed in [false, true] {
            let mut b = Battle::new(
                9,
                5,
                vec![
                    u(1, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
                    u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                    u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                ],
                open_map(9, 5),
            );
            mind_controller(&mut b, 1, 1, false);
            b.agents[0].ballistics[0].concealed_fire = concealed;
            assert!(!b.control_fire(0, 0));
            assert!(b.fire_sight().is_empty());
            assert!(b.control_fire(0, 1));
            assert_eq!(b.units[1].side, SIDE_ENEMY);
            assert_eq!(b.fire_sight().len(), usize::from(!concealed));
            if let Some(event) = b.fire_sight().first() {
                assert_eq!((event.viewer, event.x, event.y), (SIDE_PLAYER, 5, 1));
            }
            b.tick();
            assert!(b.fire_sight().is_empty());
        }
    }

    #[test]
    fn control_fire_transfers_side_without_hp_loss() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            ],
            open_map(6, 4),
        );
        mind_controller(&mut b, 1, 1, false);
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        let hp_a = b.units[ai].hp;
        let hp_t = b.units[ti].hp;
        b.agents[ai].order = Order::Attack { target: 2 };
        b.agents[ti].order = Order::Attack { target: 1 };
        assert!(b.control_fire(ai, ti));
        assert_eq!(b.units[ti].side, SIDE_PLAYER);
        assert_eq!(b.units[ai].hp, hp_a);
        assert_eq!(b.units[ti].hp, hp_t);
        assert!(matches!(b.agents[ai].order, Order::Idle));
        assert!(matches!(b.agents[ti].order, Order::Idle));
        assert_eq!(b.agents[ai].cooldown, 12);
        assert!(b.is_controlled(2));
        let links: Vec<_> = b.control_links().collect();
        assert_eq!(links, vec![(1, 2)]);
    }

    #[test]
    fn rejects_ally_immune_air_nested_and_same_side() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ALLY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
                u(6, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
                u(7, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
            ],
            open_map(8, 4),
        );
        mind_controller(&mut b, 1, 3, false);
        mind_controller(&mut b, 4, 1, false);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(b.configure_special(
            3,
            Special {
                immune: true,
                ..Special::default()
            },
        ));
        let ai = b.index_of(1).unwrap();
        assert!(!b.control_eligible(ai, b.index_of(2).unwrap()), "ally");
        assert!(!b.control_eligible(ai, b.index_of(3).unwrap()), "immune");
        assert!(!b.control_eligible(ai, b.index_of(5).unwrap()), "air");
        assert!(!b.control_eligible(ai, b.index_of(6).unwrap()), "same side");
        // Enemy MC 4 takes player 7 → 4 is controlling; 7 is already controlled.
        let a4 = b.index_of(4).unwrap();
        assert!(b.control_fire(a4, b.index_of(7).unwrap()));
        assert!(b.is_controlling(4));
        assert!(
            !b.control_eligible(ai, b.index_of(4).unwrap()),
            "cannot nest onto an active controller"
        );
        assert!(
            !b.control_eligible(ai, b.index_of(7).unwrap()),
            "already controlled"
        );
    }

    #[test]
    fn single_slot_releases_previous_multi_rejects_when_full() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(10, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
                u(11, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
                u(12, SIDE_ENEMY, KIND_INFANTRY, 6, 1),
                u(13, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            ],
            open_map(8, 3),
        );
        mind_controller(&mut b, 1, 1, false);
        let ai = b.index_of(1).unwrap();
        assert!(b.control_fire(ai, b.index_of(2).unwrap()));
        assert!(b.is_controlled(2));
        assert!(b.control_fire(ai, b.index_of(3).unwrap()));
        assert!(!b.is_controlled(2), "single-slot released prior victim");
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
        assert!(b.is_controlled(3));

        mind_controller(&mut b, 10, 2, false);
        let a10 = b.index_of(10).unwrap();
        assert!(b.control_fire(a10, b.index_of(11).unwrap()));
        assert!(b.control_fire(a10, b.index_of(12).unwrap()));
        assert!(
            !b.control_fire(a10, b.index_of(13).unwrap()),
            "multi-slot full rejects"
        );
        assert!(!b.is_controlled(13));
        assert_eq!(b.link_count(10), 2);
    }

    #[test]
    fn building_requires_positive_primary_verses() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(5, 3),
        );
        let mut verses = [1000; 11];
        verses[5] = 0; // heavy armor immune
        assert!(b.configure(1, mc_spec(1, 10, verses)));
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 800,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 5,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(!b.control_eligible(ai, ti));
        let mut ok = [1000; 11];
        ok[5] = 500;
        assert!(b.configure(1, mc_spec(1, 10, ok)));
        assert!(b.control_eligible(ai, ti));
        assert!(b.control_fire(ai, ti));
        assert_eq!(b.units[ti].side, SIDE_PLAYER);
    }

    #[test]
    fn release_on_owner_death_and_power_loss() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            ],
            open_map(6, 3),
        );
        b.set_control_power(true);
        mind_controller(&mut b, 1, 1, false);
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                powered: true,
                ..Special::default()
            },
        ));
        mind_controller(&mut b, 3, 1, false);
        let a1 = b.index_of(1).unwrap();
        let a3 = b.index_of(3).unwrap();
        assert!(b.control_fire(a1, b.index_of(2).unwrap()));
        assert!(b.control_fire(a3, b.index_of(4).unwrap()));

        b.set_control_power(false);
        b.release_lost_control();
        assert!(!b.is_controlled(2), "powered tower released on blackout");
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
        assert!(b.is_controlled(4), "unpowered infantry keeps link");

        let oi = b.index_of(3).unwrap();
        b.units[oi].hp = 0;
        b.release_lost_control();
        assert!(!b.is_controlled(4));
        assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_ENEMY);
    }

    #[test]
    fn empty_controller_keeps_its_phase_through_release_and_rebind() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            ],
            open_map(6, 3),
        );
        mind_controller(&mut b, 1, 1, true);
        b.set_overload(Overload {
            count: [1, 2, 3, 4],
            damage: [0, 10, 20, 30],
            frames: [4; 4],
        });
        for _ in 0..31 {
            b.tick_control();
        }
        for i in 1..=2 {
            assert!(b.control_fire(0, i));
        }
        let hp = b.units[0].hp;
        for _ in 0..4 {
            b.tick_control();
        }
        assert_eq!(b.units[0].hp, hp);
        b.tick_control();
        assert_eq!(b.units[0].hp, hp - 10);
        b.release_owner_links(1);
        assert!(!b.control_load(1).unwrap().overloaded);
        for _ in 0..7 {
            b.tick_control();
        }
        mind_controller(&mut b, 1, 1, true);
        for i in 1..=2 {
            assert!(b.control_fire(0, i));
        }
        for _ in 0..2 {
            b.tick_control();
        }
        assert_eq!(b.units[0].hp, hp - 10);
        b.tick_control();
        assert_eq!(b.units[0].hp, hp - 20);
        assert_eq!(
            b.combat_visuals()
                .iter()
                .filter(|e| e.kind == crate::battle::CombatVisualKind::ControlOverload)
                .count(),
            2
        );
    }

    #[test]
    fn infinite_overload_damages_and_releases_on_death() {
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            ],
            open_map(10, 3),
        );
        mind_controller(&mut b, 1, 1, true);
        b.set_overload(Overload {
            count: [3, 6, 10, 50],
            damage: [0, 40, 100, 500],
            frames: [30, 60, 60, 60],
        });
        let ai = b.index_of(1).unwrap();
        b.units[ai].hp = 100;
        for tid in [2u32, 3, 4, 5] {
            let ti = b.index_of(tid).unwrap();
            assert!(b.control_fire(ai, ti));
        }
        assert_eq!(b.link_count(1), 4);
        // 30 decrements then apply on the following tick.
        for _ in 0..30 {
            b.tick_control();
        }
        assert_eq!(b.units[ai].hp, 100, "no damage during countdown");
        b.tick_control();
        assert_eq!(b.units[ai].hp, 60, "row-1 overload damage");
        let load = b.control_load(1).unwrap();
        assert_eq!(
            (load.capacity, load.held, load.overloaded, load.flashing),
            (1, 4, true, true)
        );
        for _ in 0..9 {
            b.tick_control();
            assert!(b.control_load(1).unwrap().flashing);
        }
        b.tick_control();
        assert!(!b.control_load(1).unwrap().flashing);
        // Force lethal overload: drop hp and fire another overload tick at damage 40.
        b.units[ai].hp = 30;
        // countdown was reset to frames[1]=60; force ready.
        if let Some(clock) = b.control.overload.iter_mut().find(|c| c.owner == 1) {
            clock.countdown = 0;
        }
        b.tick_control();
        assert!(b.index_of(1).is_some());
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, 0);
        assert!(b.control_load(1).is_none());
        let count = |kind| b.combat_visuals().iter().filter(|e| e.kind == kind).count();
        assert_eq!(count(crate::battle::CombatVisualKind::ControlOverload), 1);
        assert_eq!(count(crate::battle::CombatVisualKind::ControlReleased), 4);
        assert!(!b.is_controlled(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
        assert!(b.control.overload.is_empty());
    }

    #[test]
    fn industrial_entry_releases_the_controller_only_after_admission() {
        use crate::battle::{BuildingUse, Quarters};
        let mut b = Battle::new(
            9,
            5,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_BASE, 3, 1),
                u(4, SIDE_PLAYER, KIND_BASE, 8, 4),
            ],
            open_map(9, 5),
        );
        b.set_campaign(true);
        mind_controller(&mut b, 1, 1, false);
        assert!(b.configure_quarters(
            3,
            Quarters {
                infantry_absorb: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_lift(3, 2, 1, 1));
        assert!(b.control_fire(0, 1));
        assert!(!b.seek_control_facility(2, BuildingUse::Grinder));
        assert!(b.seek_control_facility(2, BuildingUse::BioReactor));
        assert!(b.is_controlled(2));
        assert!(!b.control_can_auto_acquire(0));
        b.tick_entries();
        b.release_lost_control();
        assert!(b.is_carried(2));
        assert_eq!(b.cargo_count(3), 1);
        assert!(b.control_can_auto_acquire(0));
        assert!(!b.is_controlled(2));
    }

    #[test]
    fn recycling_a_captured_vehicle_refunds_current_owner_and_frees_slot() {
        use crate::battle::{BuildingUse, Quarters};
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 1),
                u(3, SIDE_PLAYER, KIND_BASE, 3, 1),
                u(4, SIDE_ENEMY, KIND_TANK, 7, 1),
            ],
            open_map(8, 3),
        );
        b.set_economy(0);
        mind_controller(&mut b, 1, 1, false);
        b.configure_quarters(
            2,
            Quarters {
                refund: 350,
                ..Quarters::default()
            },
        );
        b.configure_quarters(
            3,
            Quarters {
                grinding: true,
                ..Quarters::default()
            },
        );
        assert!(!b.can_enter(&[2], 3, BuildingUse::Grinder));
        assert!(b.control_fire(0, 1));
        assert!(b.enter(&[2], 3, BuildingUse::Grinder));
        b.tick_entries();
        assert_eq!(b.credits(), 350);
        assert!(!b.is_controlled(2));
        assert!(b.control_can_auto_acquire(0));
        assert_eq!(b.units[b.index_of(2).unwrap()].hp, 0);
    }

    #[test]
    fn temporary_control_of_loaded_transport_preserves_passengers_and_their_owner() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(8, SIDE_ENEMY, KIND_INFANTRY, 0, 1),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(10, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(6, 3),
        );
        assert!(b.control.links.is_empty());
        assert!(b.control.overload.is_empty());
        assert!(b.board(&[(9, 1)], 10, 4, 1));
        mind_controller(&mut b, 8, 1, false);
        let ai = b.index_of(8).unwrap();
        let ti = b.index_of(10).unwrap();
        assert!(b.control_fire(ai, ti));
        assert_eq!(b.units[ti].side, SIDE_ENEMY);
        assert!(b.is_controlled(10));
        assert!(!b.is_controlled(9));
        assert!(
            b.passengers()
                .any(|(hull, u)| hull == 10 && u.id == 9 && u.side == SIDE_PLAYER)
        );
        b.release_owner_links(8);
        assert_eq!(b.units[ti].side, SIDE_PLAYER);
        assert!(b.unload_all(10));
        assert_eq!(b.units[b.index_of(9).unwrap()].side, SIDE_PLAYER);
    }

    #[test]
    fn weapon_powered_gates_player_powered_buildings_only() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 1),
                u(2, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(4, SIDE_ENEMY, KIND_BASE, 3, 1),
                u(5, SIDE_PLAYER, KIND_TANK, 4, 1),
            ],
            open_map(8, 3),
        );
        assert!(!b.weapon_powered(999), "invalid index");
        assert!(!b.weapon_powered(usize::MAX), "extreme invalid index");

        // Powered player defense needs the grid.
        assert!(b.configure_special(
            1,
            Special {
                powered: true,
                ..Special::default()
            },
        ));
        let tower = b.index_of(1).unwrap();
        b.set_control_power(false);
        assert!(!b.weapon_powered(tower), "blackout blocks powered tower");
        b.set_control_power(true);
        assert!(b.weapon_powered(tower), "power restored allows fire");

        // Unpowered-flag player building always fires.
        let plain = b.index_of(2).unwrap();
        b.set_control_power(false);
        assert!(b.weapon_powered(plain), "non-powered building ignores grid");

        // Player infantry with powered flag still fires (not a building).
        assert!(b.configure_special(
            3,
            Special {
                powered: true,
                ..Special::default()
            },
        ));
        let inf = b.index_of(3).unwrap();
        assert!(b.weapon_powered(inf), "powered flag on infantry ignored");

        // Enemy powered building ignores the player grid.
        assert!(b.configure_special(
            4,
            Special {
                powered: true,
                ..Special::default()
            },
        ));
        let enemy = b.index_of(4).unwrap();
        assert!(
            b.weapon_powered(enemy),
            "enemy building ignores player power"
        );

        // Ordinary tank always ok.
        let tank = b.index_of(5).unwrap();
        assert!(b.weapon_powered(tank));
    }

    #[test]
    fn detach_scenario_drops_target_links_without_restoring_side() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(8, 3),
        );
        mind_controller(&mut b, 1, 1, false);
        mind_controller(&mut b, 3, 1, false);
        assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
        assert!(b.control_fire(b.index_of(3).unwrap(), b.index_of(4).unwrap()));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);

        b.detach_scenario_control(&[2]);
        assert!(!b.is_controlled(2));
        assert_eq!(
            b.units[b.index_of(2).unwrap()].side,
            SIDE_PLAYER,
            "target detach keeps current side for takeover"
        );
        assert!(b.is_controlled(4), "unrelated network untouched");
        assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_PLAYER);
        let links: Vec<_> = b.control_links().collect();
        assert_eq!(links, vec![(3, 4)]);
    }

    #[test]
    fn detach_scenario_releases_victims_without_resetting_a_live_controller() {
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(10, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
                u(11, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(10, 3),
        );
        mind_controller(&mut b, 1, 1, true);
        mind_controller(&mut b, 10, 1, false);
        let ai = b.index_of(1).unwrap();
        for tid in [2u32, 3, 4] {
            assert!(b.control_fire(ai, b.index_of(tid).unwrap()));
        }
        assert!(b.control_fire(b.index_of(10).unwrap(), b.index_of(11).unwrap()));
        assert!(!b.control.overload.is_empty());
        assert_eq!(b.link_count(1), 3);

        b.detach_scenario_control(&[1]);
        assert!(!b.is_controlling(1));
        assert!(!b.is_controlled(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
        assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_ENEMY);
        assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_ENEMY);
        assert_eq!(b.control_load(1).unwrap().held, 0);
        assert!(!b.control_load(1).unwrap().overloaded);
        assert!(b.is_controlled(11), "unrelated controller keeps link");
        assert_eq!(b.units[b.index_of(11).unwrap()].side, SIDE_PLAYER);
    }

    #[test]
    fn detach_scenario_handles_both_roles_empty_and_partial_overload() {
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            ],
            open_map(10, 3),
        );
        // Empty input / empty graph / unknown ids are no-ops.
        b.detach_scenario_control(&[]);
        b.detach_scenario_control(&[99]);
        assert!(b.control.links.is_empty());

        mind_controller(&mut b, 1, 1, true);
        let a1 = b.index_of(1).unwrap();
        for tid in [2u32, 4, 5] {
            assert!(b.control_fire(a1, b.index_of(tid).unwrap()));
        }
        // Scenario-shaped nest (fire path forbids this): 2 also holds 3.
        b.control.links.push(super::Link {
            started: b.tick_count(),
            owner: 2,
            target: 3,
            original_side: SIDE_ENEMY,
            original_house: None,
            controller_house: None,
            controller_side: SIDE_PLAYER,
        });
        let i3 = b.index_of(3).unwrap();
        b.units[i3].side = SIDE_PLAYER;
        assert_eq!(b.link_count(1), 3);
        assert!(b.control.overload.iter().any(|c| c.owner == 1));

        // Detach 2 as target then as controller: keep 2's side; restore 3.
        b.detach_scenario_control(&[2]);
        assert!(!b.is_controlled(2));
        assert_eq!(
            b.units[b.index_of(2).unwrap()].side,
            SIDE_PLAYER,
            "incoming detach keeps takeover side"
        );
        assert!(!b.is_controlled(3));
        assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_ENEMY);
        assert_eq!(b.link_count(1), 2, "partial release keeps other victims");
        assert!(
            b.control.overload.iter().any(|c| c.owner == 1),
            "overload stays while controller still holds links"
        );
        assert!(b.is_controlled(4));
        assert!(b.is_controlled(5));

        // A live controller continues its visit schedule after the last release.
        b.detach_scenario_control(&[4, 5]);
        assert!(!b.is_controlled(4));
        assert!(!b.is_controlled(5));
        assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_PLAYER);
        assert_eq!(b.units[b.index_of(5).unwrap()].side, SIDE_PLAYER);
        assert!(b.control.links.is_empty());
        assert_eq!(b.control_load(1).unwrap().held, 0);
        assert!(b.control.overload.iter().any(|clock| clock.owner == 1));
    }

    #[test]
    fn skirmish_control_allows_side_four_blocks_teammate() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, 4, KIND_INFANTRY, 2, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
        mind_controller(&mut b, 1, 1, false);
        let ai = b.index_of(1).unwrap();
        assert!(
            !b.control_eligible(ai, b.index_of(2).unwrap()),
            "same-team mind control blocked"
        );
        assert!(
            b.control_eligible(ai, b.index_of(3).unwrap()),
            "hostile side 4 eligible"
        );
        assert!(b.control_fire(ai, b.index_of(3).unwrap()));
        assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_PLAYER);
        assert!(b.is_controlled(3));
    }

    #[test]
    fn restore_victim_neutral_when_original_owner_eliminated() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, 4, KIND_INFANTRY, 2, 1),
            ],
            open_map(8, 3),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        mind_controller(&mut b, 1, 1, false);
        assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
        b.mark_skirmish_eliminated(SIDE_ENEMY);
        let oi = b.index_of(1).unwrap();
        b.units[oi].hp = 0;
        b.release_lost_control();
        assert!(!b.is_controlled(2));
        assert_eq!(
            b.units[b.index_of(2).unwrap()].side,
            SIDE_NEUTRAL,
            "defeated original owner restores to neutral"
        );

        // Unrelated seat eliminated: living original owner still restored.
        let mut live = Battle::new(
            8,
            3,
            vec![
                u(10, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(11, 4, KIND_INFANTRY, 1, 1),
                u(12, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            ],
            open_map(8, 3),
        );
        assert!(live.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        mind_controller(&mut live, 11, 1, false);
        assert!(live.control_fire(live.index_of(11).unwrap(), live.index_of(10).unwrap()));
        live.mark_skirmish_eliminated(SIDE_ENEMY);
        let c = live.index_of(11).unwrap();
        live.units[c].hp = 0;
        live.release_lost_control();
        assert_eq!(
            live.units[live.index_of(10).unwrap()].side,
            SIDE_PLAYER,
            "living original owner still restored"
        );
    }

    #[test]
    fn unfinished_building_ineligible_until_buildup_ready() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 3),
        );
        mind_controller(&mut b, 1, 1, false);
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 800,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(b.control_eligible(ai, ti), "preset building is ready");
        assert!(b.begin_buildup(2, 3));
        assert!(!b.control_eligible(ai, ti), "buildup blocks control");
        assert!(!b.control_fire(ai, ti));
        // Age through the window: still waiting at T+total, ready at T+total+1.
        b.tick();
        b.tick();
        b.tick();
        assert!(b.buildup(2).is_some(), "T+n still waiting");
        assert!(!b.control_eligible(ai, ti));
        b.tick();
        assert!(b.buildup(2).is_none(), "T+n+1 ready");
        assert!(b.control_eligible(ai, ti), "ready recovers eligibility");
        assert!(b.control_fire(ai, ti));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    }

    #[test]
    fn overload_health_cross_threshold_lethal_zero_same_tick_warhead_no_replay() {
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
                u(8, SIDE_PLAYER, KIND_TANK, 6, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            ],
            open_map(10, 3),
        );
        b.set_campaign(true);
        mind_controller(&mut b, 1, 1, true);
        let ai = b.index_of(1).unwrap();
        // Spec max_hp anchors threshold math for campaign health tuples.
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                infinite: true,
                ..Special::default()
            },
        ));
        b.units[ai].hp = 100;
        for tid in [2u32, 3, 4, 5] {
            assert!(b.control_fire(ai, b.index_of(tid).unwrap()));
        }

        // Zero-damage row (held ≤ first count): no HP event, no forged shot.
        b.set_overload(Overload {
            count: [10, 20, 30, 50],
            damage: [0, 40, 100, 500],
            frames: [30, 60, 60, 60],
        });
        if let Some(clock) = b.control.overload.iter_mut().find(|c| c.owner == 1) {
            clock.countdown = 0;
        }
        b.tick_control();
        b.advance_projectiles();
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, 100);
        assert!(
            b.campaign_health_changes().is_empty(),
            "zero overload damage records nothing"
        );
        assert!(b.hits().is_empty(), "overload invents no shooter");

        // Damaging row: cross threshold 100 → 60 as combat (not pure script).
        b.set_overload(Overload {
            count: [3, 6, 10, 50],
            damage: [0, 40, 100, 500],
            frames: [30, 60, 60, 60],
        });
        if let Some(clock) = b.control.overload.iter_mut().find(|c| c.owner == 1) {
            clock.countdown = 0;
        }
        assert!(b.configure(
            8,
            UnitSpec {
                max_hp: 240,
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 10,
                rof: 1,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure(
            9,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure_ballistics(
            8,
            Ballistics {
                arm: 0,
                turn: 0,
                gravity: 0,
                instant: Default::default(),
                mount: Default::default(),
                laser_id: 0,
                impact_id: 0,
                style: 0,
                speed_256: 0,
                spread_256: 0,
                edge_1000: 1000,
                affects_allies: false,
                anim: *b"OVWH\0\0\0\0\0\0\0\0\0\0\0\0",
                burst: 1,
                burst_delays: [0; 7],
                minimum_256: 0,
                launch_ticks: 0,
                acceleration_q8: 0,
                beam: None,
                ..Default::default()
            },
            Ballistics::default(),
        ));
        let gun = b.index_of(8).unwrap();
        let victim = b.index_of(9).unwrap();
        b.units[victim].hp = 100;

        // tick_control stages overload into pending; advance promotes; then instant warhead.
        b.tick_control();
        b.advance_projectiles();
        b.shot_buf.push(Shot {
            effect: Default::default(),
            from: 8,
            to: 9,
            x: 6,
            y: 1,
            tx: 7,
            ty: 1,
            tick: b.tick,
            flight: 0,
            style: 0,
            anim: [0; 16],
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            beam: None,
        });
        assert!(b.fire_shot(0, gun, victim));

        let ai = b.index_of(1).unwrap();
        let max1 = b.unit_max_hp(ai);
        let ch = b.campaign_health_changes();
        assert!(
            ch.iter().any(|e| {
                e.0 == 1 && e.1 == 100.min(max1) && e.2 == 60.min(max1) && e.3 == max1 && e.4
            }),
            "overload combat crosses threshold with is_combat=true: {ch:?}"
        );
        assert!(
            ch.iter().any(|e| e.0 == 9 && e.4),
            "same-tick warhead also in observe buffer: {ch:?}"
        );
        assert!(
            !ch.iter().any(|e| e.0 == 1 && !e.4),
            "overload must not be marked pure script"
        );
        assert!(
            !b.hits().iter().any(|s| s.from == 1 && s.to == 1),
            "no self-shot forged for overload"
        );

        // Next advance clears readable buffer; countdown re-armed so no overload replay.
        b.advance_projectiles();
        assert!(
            !b.campaign_health_changes().iter().any(|e| e.0 == 1),
            "prior overload event must not replay"
        );

        // Lethal overload: combat drop to 0 and release victims.
        let ai = b.index_of(1).unwrap();
        b.units[ai].hp = 30;
        if let Some(clock) = b.control.overload.iter_mut().find(|c| c.owner == 1) {
            clock.countdown = 0;
        }
        b.tick_control();
        b.advance_projectiles();
        let ch3 = b.campaign_health_changes();
        assert!(
            ch3.iter().any(|e| e.0 == 1 && e.2 == 0 && e.4),
            "lethal overload combat event: {ch3:?}"
        );
        assert!(!b.is_controlled(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
        assert!(b.control.overload.is_empty());
    }
}
