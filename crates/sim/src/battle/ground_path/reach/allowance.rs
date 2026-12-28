//! How long a unit waits because of hostile structures on its way.
//!
//! A queue at a structure relies on the units in front. They may be unable to
//! attack, stand there for another reason, or do less damage than a repair
//! makes up for. So each order grants every unit two allowances of steps, one
//! while nobody attacks the structure and one while somebody does. All
//! structures share them. They belong to the cell that the player named and
//! only shrink until the player names another cell. Once one of them is used
//! up, hostile structures are walls for the rest of the order. If no way is
//! open then, the unit stays in the queue.
use super::{Battle, BreachResume, CELL_COST, Cell, Maneuver, Order, QUEUE_STEPS};
use alloc::vec::Vec;

/// Steps of an order while nobody attacks the structure.
const IDLE_ALLOWANCE: u32 = 300;

/// Steps of an order while somebody attacks it.
const SIEGE_ALLOWANCE: u32 = 1500;

/// Steps of the unit's own attack without a new effect that cost nothing. Some
/// guns load for a long time.
const RELOAD_STEPS: u32 = 300;

/// What a unit has used up for its present order.
#[derive(Clone, Debug, Default)]
pub(super) struct Allowance {
    /// The cell that the player named.
    pub(super) ordered: Option<Cell>,
    pub(super) idle: u32,
    pub(super) siege: u32,
    /// Least cost of the way to the goal so far. Only a lower value is an
    /// approach, so driving back and forth is none.
    least: Option<u32>,
    /// Place and step of the latest look at the queue.
    look: Option<(Cell, u32)>,
    /// Steps of the unit's own attacks since their latest effect.
    vain: u32,
    /// Least health of each structure that the unit has attacked. Only a lower
    /// value is an effect, so damage that was repaired does not count again.
    health: Vec<(u32, i32)>,
    /// The latest search for a way that crosses no hostile structure.
    pub(super) around: Option<Around>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Around {
    revision: u64,
    place: Cell,
    next: u32,
    open: bool,
}

impl Allowance {
    /// The same cell again is the same order.
    pub(super) fn for_order(self, ordered: Cell) -> Self {
        if self.ordered == Some(ordered) {
            return self;
        }
        Self {
            ordered: Some(ordered),
            ..Self::default()
        }
    }

    /// The unit has done something else until now, which is no wait. A pause
    /// in the queue may have come before it.
    pub(super) fn resume(&mut self, tick: u32) {
        if let Some((_, seen)) = &mut self.look {
            *seen = (*seen).max(tick.saturating_sub(QUEUE_STEPS));
        }
    }

    /// Whether one of them is used up. The units of a queue do not all leave
    /// in the same step.
    fn is_over(&self, id: u32) -> bool {
        let turn = id % 8 * QUEUE_STEPS;
        self.idle >= IDLE_ALLOWANCE + turn || self.siege >= SIEGE_ALLOWANCE + turn
    }

    fn is_approach(&self, cost: u32) -> bool {
        (self.least).is_none_or(|least| cost.saturating_add(CELL_COST / 2) <= least)
    }

    /// Whether the health of a structure is lower than ever before.
    fn is_effect(&mut self, id: u32, health: i32) -> bool {
        match self.health.iter_mut().find(|(known, _)| *known == id) {
            Some((_, least)) => {
                let lower = health < *least;
                *least = health.min(*least);
                lower
            }
            None => {
                self.health.push((id, health));
                false
            }
        }
    }
}

impl Battle {
    /// Charge the time since the latest look to the order, unless the unit has
    /// come closer than ever before. Every look costs at least one step. `left`
    /// is the cost of the way through `structure` to the goal, `live` if it
    /// takes other units into account. The result is whether the unit goes
    /// around from now on.
    pub(super) fn leaves_queue(
        &mut self,
        ui: usize,
        structure: u32,
        start: Cell,
        goal: Cell,
        (mut left, live): (u32, bool),
    ) -> bool {
        let allowance = &self.agents[ui].way.allowance;
        let look = allowance.look;
        if live
            && look.is_none_or(|(place, _)| place != start)
            && !allowance.is_approach(left)
            && let Some(now) = self.lone_obstacle(ui, start, goal)
        {
            // Traffic makes a route longer than the way really is.
            left = left.min(now.cost + now.rest);
        }
        let attacked = self.agents.iter().any(|a| {
            matches!(a.order, Order::Attack { target } | Order::Guard { target }
                if target == structure)
        });
        let tick = self.tick;
        let allowance = &mut self.agents[ui].way.allowance;
        allowance.look = Some((start, tick));
        if allowance.is_approach(left) {
            allowance.least = Some(left);
        } else {
            let steps = look.map_or(1, |(_, seen)| (tick - seen).max(1));
            let spent = if attacked {
                &mut allowance.siege
            } else {
                &mut allowance.idle
            };
            *spent = spent.saturating_add(steps);
        }
        self.goes_around(ui, start, goal)
    }

    /// Note one step of the unit's attack on a structure on its way. An attack
    /// without effect, for example without room to back off, costs steps as
    /// well. The result is whether the unit goes around from now on.
    pub(super) fn leaves_attack(&mut self, ui: usize, structure: u32, goal: Cell) -> bool {
        let health = self
            .index_of(structure)
            .map_or(0, |ti| self.units[ti].hp.max(0));
        let allowance = &mut self.agents[ui].way.allowance;
        if allowance.is_effect(structure, health) {
            allowance.vain = 0;
        } else {
            allowance.vain = allowance.vain.saturating_add(1);
        }
        if allowance.vain > RELOAD_STEPS {
            allowance.siege = allowance.siege.saturating_add(1);
        }
        let start = (self.units[ui].x, self.units[ui].y);
        self.with_path_playable_gate(true, |b| b.goes_around(ui, start, goal))
    }

    /// Whether hostile structures are walls for the rest of the order, because
    /// an allowance is used up and a way without them is open. Other units on
    /// that way do not matter.
    pub(in crate::battle::ground_path) fn goes_around(
        &mut self,
        ui: usize,
        start: Cell,
        goal: Cell,
    ) -> bool {
        if !self.agents[ui].way.allowance.is_over(self.units[ui].id) {
            return false;
        }
        let revision = self.flow.wall_revision;
        let known = self.agents[ui].way.allowance.around.filter(|around| {
            self.tick < around.next
                || around.revision == revision && (around.open || around.place == start)
        });
        if let Some(around) = known {
            return around.open;
        }
        let open = self.lone_way(ui, start, goal, 0);
        let way = &mut self.agents[ui].way;
        way.allowance.around = Some(Around {
            revision,
            place: start,
            next: self.tick + QUEUE_STEPS,
            open,
        });
        if open {
            way.obstacle = None;
        }
        open
    }

    /// What an order has used up decides about later steps. An order that no
    /// hostile structure has concerned so far adds nothing.
    pub(in crate::battle) fn stamp_allowances(&self, mix: &mut impl FnMut(u32)) {
        for (unit, agent) in self.units.iter().zip(&self.agents) {
            if let Maneuver::Breach {
                target,
                x,
                y,
                resume,
            } = agent.maneuver
            {
                mix(unit.id);
                mix(target);
                mix(x as u32);
                mix(y as u32);
                match resume {
                    BreachResume::Move { advance } => mix(u32::from(advance)),
                    BreachResume::Ground { x, y, scenery } => {
                        mix(2 + u32::from(scenery));
                        mix(x as u32);
                        mix(y as u32);
                    }
                    BreachResume::Attack {
                        objective,
                        designation,
                    } => {
                        mix(4);
                        mix(objective);
                        mix(designation.stamp());
                    }
                }
            }
            let used = &agent.way.allowance;
            let Some((x, y)) = used.ordered else {
                continue;
            };
            if used.least.is_none() && used.health.is_empty() {
                continue;
            }
            let least = used.least.unwrap_or(u32::MAX);
            let seen = used.look.map_or(0, |(_, seen)| seen);
            let next = used.around.map_or(0, |around| around.next);
            for word in [
                unit.id, x as u32, y as u32, used.idle, used.siege, least, seen, next, used.vain,
            ] {
                mix(word);
            }
            for &(id, health) in &used.health {
                mix(id);
                mix(health as u32);
            }
        }
    }
}
