//! Sabotage uses a walking approach, a building-owned fuse and a temporary
//! retreat. The attacker may die or take new orders without disarming the fuse.

use super::infantry_scatter::{Scatter, scatter_octant};
use super::maneuvers::{C4Leg, Maneuver};

use super::{
    Battle, Demolition, KIND_BASE, KIND_INFANTRY, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL,
    SIDE_PLAYER,
};

impl Battle {
    pub fn set_sabotage_ticks(&mut self, ticks: u32) {
        self.sabotage_ticks = ticks;
    }

    /// Bind C4 fuse (`delay`) and building vulnerability (`can_c4`) on a living unit.
    pub fn configure_c4(&mut self, id: u32, delay: Option<u32>, can_c4: bool) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        self.agents[i].c4_delay = delay;
        self.agents[i].can_c4 = can_c4;
        true
    }

    /// An innate fuse may be configured per unit. An earned ability uses
    /// the current scenario fuse without overwriting type data on promotion.
    #[inline]
    pub(super) fn demolition_delay(&self, ui: usize) -> Option<u32> {
        self.agents[ui].c4_delay.or_else(|| {
            self.abilities
                .rows
                .get(ui)?
                .c4
                .then_some(self.abilities.globals.c4_delay_ticks)
        })
    }

    /// Whether `id` currently holds a planted C4 charge (`setCharge` / `hasCharge`).
    /// `Some(_)` including `Some(0)` is armed — unlike Timer `activeTicks > 0` only.
    pub fn charged(&self, id: u32) -> bool {
        match self.index_of(id) {
            Some(i) => self.agents[i].charge_until.is_some(),
            None => false,
        }
    }

    /// Drop a planted charge (`clearCharge`): timer + first-attacker provenance.
    pub fn clear_charge(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.agents[i].charge_until.is_none() {
            return false;
        }
        self.clear_charge_at(i);
        true
    }

    /// Fuse-expiry demolitions recorded during the latest [`Battle::tick`].
    pub fn demolitions(&self) -> &[Demolition] {
        &self.demolitions
    }

    /// Targeting for a neutral structure or bridge control hut.
    pub fn can_demolish(&self, id: u32, target: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if !self.demolish_planter_ok(ui) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        self.units[ti].side == SIDE_NEUTRAL
            && self.c4_target(ui, ti, false)
            && !self.is_controlled(id)
    }

    /// Explicit player C4 order against a neutral structure or bridge control hut.
    /// Sets [`Order::Attack`]; cancels boarding / garrison / capture / maneuver.
    /// Does not relax ordinary [`Battle::attack`], script attack, or Guard.
    pub fn demolish(&mut self, id: u32, target: u32) -> bool {
        if !self.can_demolish(id, target) {
            return false;
        }

        self.cancel_entry(&[id]);
        self.cancel_boarding(&[id]);
        self.cancel_garrison(&[id]);
        self.cancel_capture(&[id]);
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        self.clear_maneuver(ui);
        self.agents[ui].sleeping = false;
        self.agents[ui].hunting = false;
        self.assign_explicit_attack(ui, target);
        true
    }

    /// A forced attack names one building and its current side. Ordinary
    /// targeting and automatic orders keep their normal diplomacy checks.
    pub(super) fn c4_pair(&self, ui: usize, ti: usize) -> bool {
        let forced = ui < self.units.len()
            && ti < self.units.len()
            && self.agents[ti].can_c4
            && self.forced_designation(ui, ti);
        self.c4_target(ui, ti, forced)
    }

    pub(super) fn c4_target(&self, ui: usize, ti: usize, force: bool) -> bool {
        if ui >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        let t = self.units[ti];
        if u.hp <= 0 || t.hp <= 0 {
            return false;
        }
        if u.kind != KIND_INFANTRY
            || t.kind != KIND_BASE
            || !self.agents[ti].can_c4
            || self.demolition_delay(ui).is_none()
        {
            return false;
        }
        if self.is_bridge_hut(ti) {
            return (force || !self.declared_ally(ui, ti)) && self.can_sabotage_span(t.x, t.y);
        }
        if force {
            return true;
        }
        let sides_ok = if self.skirmish_configured() {
            self.hostile(u.side, t.side)
        } else {
            matches!(
                (u.side, t.side),
                (SIDE_PLAYER | SIDE_ALLY, SIDE_ENEMY) | (SIDE_ENEMY, SIDE_PLAYER | SIDE_ALLY)
            )
        };
        // Explicit demolition of an empty neutral structure is legal (player only).
        let neutral_ok = u.side == SIDE_PLAYER
            && self.civilian_contact(ui, ti)
            && self.shelter_cargo_count(t.id) == 0;
        sides_ok || neutral_ok
    }

    fn demolish_planter_ok(&self, ui: usize) -> bool {
        if ui >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        u.side == SIDE_PLAYER
            && u.hp > 0
            && u.kind == KIND_INFANTRY
            && self.demolition_delay(ui).is_some()
    }

    /// The first footprint landing plants the charge. The mission may
    /// subsequently resume toward the entrance and land on an armed cell.
    pub(super) fn c4_goal(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        if !self.c4_pair(ui, ti) {
            return None;
        }
        if !self.adjacent_to_capture_target(ui, ti) {
            return self.capture_attack_approach_goal(ui, ti);
        }
        if !self.is_walking_infantry(ui) || self.status_blocks_demolition(self.units[ti].id) {
            return None;
        }
        let goal = self.entry_goal(ti);
        if self.agents[ui].maneuver == Maneuver::C4Planted {
            if self.tick < self.agents[ui].scan.visit {
                return None;
            }
            if goal == (self.units[ui].x, self.units[ui].y) {
                return self.start_c4_retreat(ui, ti, false);
            }
            self.schedule_sabotage_visit(ui);
            // The planting stride has ended. Reaching an exposed berth
            // from another part of the foundation now requires a normal
            // path around the occupied building, not another ingress stride.
            if self.interior_dock(ti).is_some() {
                self.ensure_occupancy();
                let u = self.units[ui];
                let pad = self.units[ti];
                let approach = self
                    .service_perimeter(u.id, pad)
                    .filter(|&(x, y)| super::chebyshev(x, y, goal.0, goal.1) == 1)
                    .min_by_key(|&(x, y)| (x - u.x).abs() + (y - u.y).abs());
                if let Some((x, y)) = approach {
                    self.agents[ui].order = Order::Move { x, y };
                    self.agents[ui].maneuver = Maneuver::C4Retreat {
                        target: pad.id,
                        origin: goal,
                        leg: C4Leg::Resume,
                    };
                    return Some((x, y));
                }
            }
        }
        // A different occupant can temporarily seal the entrance. Never
        // path around a blocked interior as though it were a ground goal.
        self.step_toward_interior(ui, ti, goal)?;
        self.agents[ui].maneuver = Maneuver::None;
        Some(goal)
    }

    pub(super) fn plant_c4(&mut self, ui: usize, ti: usize) {
        if !self.c4_pair(ui, ti)
            || !matches!(self.agents[ui].order, Order::Attack { target } if target == self.units[ti].id)
        {
            return;
        }
        let walks = self.is_walking_infantry(ui);
        if walks {
            self.schedule_sabotage_visit(ui);
            if self.agents[ui].move_cooldown != 0
                || !self.on_shelter_footprint(ui, ti)
                || self.agents[ui].maneuver == Maneuver::C4Planted
            {
                return;
            }
        } else if !self.adjacent_to_capture_target(ui, ti) {
            return;
        }
        if self.status_blocks_demolition(self.units[ti].id) {
            return;
        }
        if walks {
            self.rearm_after_sabotage(ui);
        }
        // A sale can start during the approach. Leave normally on arrival
        // without planting a charge or returning to an existing one.
        let selling = self.garrison_sale_pending(ti);
        let armed = self.agents[ti].charge_until.is_some();
        let Some(delay) = self.demolition_delay(ui) else {
            return;
        };
        let planted = !selling && !armed && delay != 0;
        if planted {
            let target = self.units[ti].id;
            // A foot landing counts as the first update of the fuse.
            let remaining = delay.saturating_sub(u32::from(walks));
            self.agents[ti].charge_until = Some(self.tick.saturating_add(remaining));
            self.agents[ti].charge_flash_until = self.tick.saturating_add(delay / 2);
            self.agents[ti].charge_attacker = Some(self.units[ui].id);
            self.agents[ti].charge_owner = Some(self.units[ui].side);
            self.charge_insert(target);
        }
        self.agents[ui].retaliate = false;
        self.clear_maneuver(ui);
        if walks && planted {
            self.agents[ui].maneuver = Maneuver::C4Planted;
        } else if walks {
            self.start_c4_retreat(ui, ti, armed && !selling);
        } else {
            self.agents[ui].order = Order::Idle;
        }
    }

    fn schedule_sabotage_visit(&mut self, ui: usize) {
        if self.tick >= self.agents[ui].scan.visit {
            let delay = self
                .sabotage_ticks
                .saturating_add(self.scenario_rng.range(0..=2));
            self.agents[ui].scan.visit = self.tick.saturating_add(delay.max(1));
        }
    }

    fn start_c4_retreat(&mut self, ui: usize, ti: usize, resume: bool) -> Option<(i32, i32)> {
        self.ensure_occupancy();
        let u = self.units[ui];
        let b = self.units[ti];
        let (ox, oy) = self.walk_spot_offset(ui);
        let (x, y, leg) = if resume {
            // A charge was already present. Scatter from the actual centre
            // of that foundation, keeping the interrupted mission.
            let (w, h) = self.structure_size(b.id).unwrap_or((1, 1));
            let dx = (u.x - b.x) * 256 + ox - (w - 1) * 128;
            let dy = (u.y - b.y) * 256 + oy - (h - 1) * 128;
            let away = scatter_octant(super::turret::yaw32_from_delta(dx, dy));
            let start = self.scatter_jitter(away);
            let (x, y) = self.scatter_neighbor(ui, Some(ti), start)?;
            (x, y, C4Leg::Resume)
        } else {
            let scatter = self.undirected_scatter(ui, Some(ti));
            self.schedule_sabotage_visit(ui);
            match scatter? {
                Scatter::Nearby(x, y) => (x, y, C4Leg::Sabotage),
                Scatter::Move(x, y) => (x, y, C4Leg::Move),
            }
        };
        self.agents[ui].order = Order::Move { x, y };
        self.agents[ui].maneuver = Maneuver::C4Retreat {
            target: b.id,
            origin: (u.x, u.y),
            leg,
        };
        Some((x, y))
    }

    pub(super) fn resumes_sabotage(&self, ui: usize) -> bool {
        matches!(
            self.agents[ui].maneuver,
            Maneuver::C4Retreat {
                leg: C4Leg::Resume,
                ..
            }
        )
    }

    pub(super) fn finish_c4_retreat(
        &mut self,
        ui: usize,
        target: u32,
        origin: (i32, i32),
        leg: C4Leg,
    ) {
        let Order::Move { x, y } = self.agents[ui].order else {
            self.clear_maneuver(ui);
            return;
        };
        if leg == C4Leg::Sabotage {
            self.schedule_sabotage_visit(ui);
        }
        if self.agents[ui].move_cooldown != 0 {
            return;
        }
        let u = self.units[ui];
        let arrived = (x, y) == (u.x, u.y);
        let building = self.index_of(target);
        if leg == C4Leg::Resume && building.is_some_and(|ti| self.units[ti].hp <= 0) {
            // A charge that expired before this visit cannot assign a new
            // approach from a landing that has already finished.
            if arrived {
                self.clear_maneuver(ui);
                self.agents[ui].order = Order::Idle;
            }
            return;
        }
        // Record a new navigation target on landing. The normal walk gate
        // prevents reserving the next spot until the following update.
        let landing = self.agents[ui].motion.walk_arrival == self.tick;
        if landing && !(arrived && leg == C4Leg::Sabotage) {
            return;
        }
        self.ensure_occupancy();
        if !arrived {
            if (u.x - x).abs().max((u.y - y).abs()) > 1 || self.open_scatter_step(ui, x, y) {
                // For walkers without a bound hull the last cell step gives
                // the facing, even if navigation took a bend.
                if leg == C4Leg::Sabotage {
                    self.agents[ui].maneuver = Maneuver::C4Retreat {
                        target,
                        origin: (u.x, u.y),
                        leg,
                    };
                }
                return;
            }
            self.clear_maneuver(ui);
            self.agents[ui].order = Order::Idle;
            if leg != C4Leg::Move
                && let Some(ti) = building.filter(|&ti| self.on_shelter_footprint(ui, ti))
            {
                self.start_c4_retreat(ui, ti, leg == C4Leg::Resume);
            }
            return;
        }
        self.clear_maneuver(ui);
        self.agents[ui].order = Order::Idle;
        match leg {
            C4Leg::Resume => {
                if let Some(ti) = building {
                    if self.c4_pair(ui, ti) && self.charged(target) {
                        self.agents[ui].order = Order::Attack { target };
                    }
                } else if self.open_scatter_step(ui, origin.0, origin.1) {
                    self.agents[ui].order = Order::Move {
                        x: origin.0,
                        y: origin.1,
                    };
                }
            }
            C4Leg::Sabotage => {
                // The cell arrival scatters away from a point one cell
                // ahead of the body. The blast itself is a separate effect.
                let yaw = self.body_yaw32(u.id).unwrap_or_else(|| {
                    super::turret::yaw32_from_delta(u.x - origin.0, u.y - origin.1)
                });
                let start = self.scatter_jitter(scatter_octant(yaw) + 4);
                if let Some((x, y)) = self.scatter_neighbor(ui, building, start) {
                    self.agents[ui].order = Order::Move { x, y };
                    self.agents[ui].maneuver = Maneuver::C4Retreat {
                        target,
                        origin: (u.x, u.y),
                        leg: C4Leg::Move,
                    };
                }
            }
            C4Leg::Move => {}
        }
    }

    /// Advance active fuses (`Timer.tick` / `onTick`): sparse id order only.
    /// Empty `charges` is O(1). Expired living targets take `hp = 0` for cull and
    /// append a typed [`Demolition`] (no forged Shot / damage numbers).
    pub(super) fn tick_charges(&mut self) {
        if self.charges.is_empty() {
            return;
        }
        let now = self.tick;
        let mut w = 0usize;
        let n = self.charges.len();
        let mut i = 0usize;
        while i < n {
            let id = self.charges[i];
            i = i.saturating_add(1);
            let Some(ti) = self.index_of(id) else {
                // Dead / culled / id gone: drop stale sparse entry (safe under reuse).
                continue;
            };
            let Some(until) = self.agents[ti].charge_until else {
                // Cleared or never armed on this occupant: drop.
                continue;
            };
            if self.units[ti].hp <= 0 {
                // Already dying by other means: drop charge provenance with the corpse.
                self.clear_charge_fields(ti);
                continue;
            }
            if now < until {
                self.charges[w] = id;
                w = w.saturating_add(1);
                continue;
            }
            // Baseline skips destroy while invulnerable / warped; keep the fuse armed.
            if self.status_blocks_demolition(id) {
                self.charges[w] = id;
                w = w.saturating_add(1);
                continue;
            }
            if self.is_bridge_hut(ti) {
                let hut = self.units[ti];
                self.clear_charge_fields(ti);
                self.sabotage_bridge(hut.x, hut.y);
                continue;
            }
            let attacker = self.agents[ti].charge_attacker;
            let owner = self.agents[ti].charge_owner.unwrap_or(self.units[ti].side);
            self.clear_charge_fields(ti);
            // Living→dead via fuse; attacker is the charge planter (first wins).
            // No forged attacker when provenance is missing — Demolition still uses 0.
            self.call_for_help(ti, attacker.unwrap_or(0));
            let before = self.units[ti].hp;
            self.units[ti].hp = 0;
            self.record_fall(ti, 0, owner, super::LossCause::Demolition);
            self.demolitions.push(Demolition {
                target: id,
                attacker: attacker.unwrap_or(0),
                owner,
            });
            if before > 0
                && let Some(attacker_id) = attacker
            {
                self.record_combat_loss(id, attacker_id, Some(owner));
                self.abilities_award_kill(attacker_id, id);
            }
        }
        self.charges.truncate(w);
    }

    /// The flash has its own half-length countdown and survives neither a
    /// defuse nor the loss of the target. No client wall clock is involved.
    pub fn flashing_charges(&self) -> impl Iterator<Item = u32> + '_ {
        self.charges.iter().copied().filter(|&id| {
            self.index_of(id).is_some_and(|i| {
                let left = self.agents[i].charge_flash_until.saturating_sub(self.tick);
                left & 2 != 0 && self.units[i].hp > 0
            })
        })
    }

    fn clear_charge_at(&mut self, ti: usize) {
        let id = self.units[ti].id;
        self.clear_charge_fields(ti);
        self.charge_remove(id);
    }

    fn clear_charge_fields(&mut self, ti: usize) {
        self.agents[ti].charge_until = None;
        self.agents[ti].charge_flash_until = 0;
        self.agents[ti].charge_attacker = None;
        self.agents[ti].charge_owner = None;
    }

    fn charge_insert(&mut self, id: u32) {
        match self.charges.binary_search(&id) {
            Ok(_) => {}
            Err(i) => self.charges.insert(i, id),
        }
    }

    fn charge_remove(&mut self, id: u32) {
        if let Ok(i) = self.charges.binary_search(&id) {
            self.charges.remove(i);
        }
    }
}

#[cfg(test)]
mod tests;
