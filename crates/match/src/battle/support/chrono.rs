//! ChronoSphere: warp-out delay then exact-cell settle / crush / organic kill.

use std::collections::HashMap;

use rera21_sim::battle::{Battle, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY};

use super::super::UnitMeta;
use super::powers::{PowerGlobals, Powers, CELL_3X3};
use crate::rules::Rules;

/// Defaults when General.ChronoDelay is missing.
const DEFAULT_CHRONO_DELAY: u32 = 60;

#[derive(Clone, Debug, Default)]
pub(super) struct ChronoGlobals {
    pub delay: u32,
    pub pad_aircraft: Vec<String>,
}

impl ChronoGlobals {
    pub(super) fn from_general(
        delay: Option<u32>,
        pad_aircraft: &[String],
    ) -> Self {
        Self {
            delay: delay.unwrap_or(DEFAULT_CHRONO_DELAY).max(1),
            pad_aircraft: pad_aircraft.to_vec(),
        }
    }
}

struct Pending {
    id: u32,
    dest_x: i32,
    dest_y: i32,
}

pub(super) struct ChronoEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
    pub x2: i32,
    pub y2: i32,
    delay_left: u32,
    pending: Vec<Pending>,
    started: bool,
}

impl ChronoEffect {
    pub(super) fn new(side: u8, x: i32, y: i32, x2: i32, y2: i32, delay: u32) -> Self {
        Self {
            side,
            x,
            y,
            x2,
            y2,
            delay_left: delay.max(1),
            pending: Vec::new(),
            started: false,
        }
    }

    /// Returns true when finished.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        globals: &PowerGlobals,
        powers: &mut Powers,
        missile_spawn: &HashMap<String, bool>,
    ) -> bool {
        if !self.started {
            self.started = true;
            self.collect(battle, rules, meta, powers, missile_spawn);
        }
        if self.delay_left > 0 {
            self.delay_left -= 1;
        }
        if self.delay_left > 0 {
            return false;
        }
        self.settle(battle, rules, meta, globals, powers);
        true
    }

    fn collect(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        powers: &mut Powers,
        missile_spawn: &HashMap<String, bool>,
    ) {
        let tick = battle.tick_count();
        let hold_until = tick.saturating_add(self.delay_left.max(1));
        for &(dx, dy) in &CELL_3X3 {
            let sx = self.x.saturating_add(dx);
            let sy = self.y.saturating_add(dy);
            let dx2 = self.x2.saturating_add(dx);
            let dy2 = self.y2.saturating_add(dy);
            let mut ids = Vec::new();
            battle.power_units_at(sx, sy, &mut ids);
            for id in ids {
                let Some(u) = battle.units().iter().find(|u| u.id == id && u.hp > 0) else {
                    continue;
                };
                if u.kind == KIND_BASE {
                    continue;
                }
                if u.x != sx || u.y != sy {
                    continue;
                }
                if !powers.allows_hit(id, tick) {
                    continue;
                }
                let type_id = meta
                    .get(&id)
                    .and_then(|m| m.type_id.as_deref())
                    .unwrap_or("");
                if missile_spawn
                    .get(&type_id.to_ascii_lowercase())
                    .copied()
                    .unwrap_or(false)
                {
                    continue;
                }
                let organic = battle.power_organic(id)
                    || rules
                        .get(type_id)
                        .is_some_and(|t| t.kind == KIND_INFANTRY);
                let teleporter = rules.get(type_id).is_some_and(|t| {
                    rules
                        .abilities(t.index)
                        .is_some_and(|a| a.teleporter)
                });
                // Organic non-teleporters die; others warp if dest exists.
                if organic && !teleporter {
                    let _ = battle.power_destroy(id, 0);
                    continue;
                }
                if !battle.power_in_bounds(dx2, dy2) {
                    let _ = battle.power_destroy(id, 0);
                    continue;
                }
                let _ = battle.power_clear_orders(id);
                powers.set_warped(id, hold_until);
                // Match-side warp + sim invuln so projectiles skip during hold.
                let _ = battle.power_arm_invulnerable(id, hold_until);
                self.pending.push(Pending {
                    id,
                    dest_x: dx2,
                    dest_y: dy2,
                });
            }
        }
    }

    fn settle(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        globals: &PowerGlobals,
        powers: &mut Powers,
    ) {
        let firer = 0u32;
        for p in core::mem::take(&mut self.pending) {
            powers.clear_warped(p.id);
            let _ = battle.power_clear_invulnerable(p.id);
            let Some(u) = battle.units().iter().find(|u| u.id == p.id && u.hp > 0) else {
                continue;
            };
            if u.kind == KIND_BASE {
                continue;
            }
            let type_id = meta
                .get(&p.id)
                .and_then(|m| m.type_id.as_deref())
                .unwrap_or("");
            let is_pad_craft = globals
                .chrono
                .pad_aircraft
                .iter()
                .any(|n| n.eq_ignore_ascii_case(type_id));
            let mobility = rules
                .get(type_id)
                .map(|t| t.mobility)
                .unwrap_or(0);
            if mobility == MOBILITY_FLY && !is_pad_craft {
                let _ = battle.power_destroy(p.id, firer);
                continue;
            }
            // Crush ground units at destination (baseline arrival crush).
            battle.power_crush_at(p.dest_x, p.dest_y, p.id, firer);
            if !battle.power_relocate(p.id, p.dest_x, p.dest_y) {
                // Radial search 1..=15 like baseline RadialTileFinder max.
                let mut placed = false;
                'rings: for r in 1i32..=15 {
                    for dy in -r..=r {
                        for dx in -r..=r {
                            if dx.abs().max(dy.abs()) != r {
                                continue;
                            }
                            let nx = p.dest_x.saturating_add(dx);
                            let ny = p.dest_y.saturating_add(dy);
                            if !battle.power_in_bounds(nx, ny) {
                                continue;
                            }
                            battle.power_crush_at(nx, ny, p.id, firer);
                            if battle.power_relocate(p.id, nx, ny) {
                                placed = true;
                                break 'rings;
                            }
                        }
                    }
                }
                if !placed {
                    let _ = battle.power_destroy(p.id, firer);
                }
            }
        }
    }
}
