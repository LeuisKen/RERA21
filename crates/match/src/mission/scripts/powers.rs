//! TeamType IronCurtain (55), ChronoAttack (56/57), and BeginProduction (29).
//! Cross-tick barriers match baseline ironCurtainTeam / teamChronoshifts:
//! waiting keeps the line; fired / skipped advance (chrono waits one tick after fire).
//! Real Support charge + effects when wired; otherwise iron uses invulnerability clocks
//! (never HP heal) and chrono refuses the old teleport substitute.

use std::collections::{BTreeSet, HashMap};

use rera21_sim::battle::Battle;

use super::{objectives, ScriptFx, Teams, Phase};
use crate::battle::support::{Support, TeamSuperGate, TeamSuperStep};

/// BeginProduction
pub(super) const ACT_BEGIN_PRODUCTION: u32 = 29;
/// IronCurtainTeam
pub(super) const ACT_IRON_CURTAIN: u32 = 55;
/// ChronoAttackEnemyBuilding
pub(super) const ACT_CHRONO_ATTACK_BUILDING: u32 = 56;
/// ChronoAttack (quarry)
pub(super) const ACT_CHRONO_ATTACK: u32 = 57;

/// Default IronCurtainDuration when Rules / Support are not wired into this interpreter.
const DEFAULT_IRON_FRAMES: u32 = 750;

/// Superweapon gate for one House pop index (synchronized by Support).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct SuperGate {
    /// Weapon exists for this house.
    pub present: bool,
    /// Ready + full power → may fire.
    pub ready: bool,
    /// Nearly charged (charge/recharge ≤ 1 − aiMinorSuperReadyPercent) → wait.
    pub nearly: bool,
}

impl Default for SuperGate {
    fn default() -> Self {
        Self {
            present: false,
            ready: false,
            nearly: false,
        }
    }
}

impl From<TeamSuperGate> for SuperGate {
    fn from(g: TeamSuperGate) -> Self {
        Self {
            present: g.present,
            ready: g.ready,
            nearly: g.nearly,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SuperStep {
    Fired,
    Waiting,
    Skipped,
}

impl From<TeamSuperStep> for SuperStep {
    fn from(s: TeamSuperStep) -> Self {
        match s {
            TeamSuperStep::Fired => Self::Fired,
            TeamSuperStep::Waiting => Self::Waiting,
            TeamSuperStep::Skipped => Self::Skipped,
        }
    }
}

impl Teams {
    /// Sync Iron Curtain charge gate for a house pop index.
    pub(super) fn set_iron_gate(&mut self, house: u32, gate: SuperGate) {
        if !gate.present && !gate.ready && !gate.nearly {
            self.iron_gates.remove(&house);
        } else {
            self.iron_gates.insert(house, gate);
        }
    }

    /// Sync ChronoSphere charge gate for a house pop index.
    pub(super) fn set_chrono_gate(&mut self, house: u32, gate: SuperGate) {
        if !gate.present && !gate.ready && !gate.nearly {
            self.chrono_gates.remove(&house);
        } else {
            self.chrono_gates.insert(house, gate);
        }
    }

    /// Pull live Support gates for a combatant side into house pop slots.
    pub(in crate::mission) fn sync_support_gates(
        &mut self,
        support: &Support,
        side: u8,
        houses: &[u32],
    ) {
        let iron = SuperGate::from(support.team_super_gate(side, true));
        let chrono = SuperGate::from(support.team_super_gate(side, false));
        for &h in houses {
            self.set_iron_gate(h, iron);
            self.set_chrono_gate(h, chrono);
        }
        self.iron_frames = support.iron_frames();
    }

    /// One-pass superweapon sync: walk units once, bucket house slots by side, apply gates.
    /// Reuses `scratch_houses` capacity for side 0; preserves side order 0→1→2 for determinism.
    pub(in crate::mission) fn sync_support_gates_from_owners(
        &mut self,
        support: &Support,
        battle: &Battle,
        owner_by_unit: &HashMap<u32, usize>,
    ) {
        let mut side0 = std::mem::take(&mut self.scratch_houses);
        side0.clear();
        let mut by_side: [Vec<u32>; 3] = [side0, Vec::new(), Vec::new()];
        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            let side = unit.side as usize;
            if side >= 3 {
                continue;
            }
            let Some(&slot) = owner_by_unit.get(&unit.id) else {
                continue;
            };
            by_side[side].push(slot as u32);
        }
        self.iron_frames = support.iron_frames();
        for side in 0u8..3 {
            let houses = &mut by_side[side as usize];
            houses.sort_unstable();
            houses.dedup();
            if houses.is_empty() {
                continue;
            }
            let iron = SuperGate::from(support.team_super_gate(side, true));
            let chrono = SuperGate::from(support.team_super_gate(side, false));
            for &h in houses.iter() {
                self.set_iron_gate(h, iron);
                self.set_chrono_gate(h, chrono);
            }
        }
        self.scratch_houses = std::mem::take(&mut by_side[0]);
        self.scratch_houses.clear();
    }

    /// Override iron curtain duration ticks (CombatDamage.IronCurtainDuration).
    pub(super) fn set_iron_frames(&mut self, frames: u32) {
        self.iron_frames = if frames == 0 {
            DEFAULT_IRON_FRAMES
        } else {
            frames
        };
    }

    /// Houses that executed BeginProduction (29); the factory AI reads this signal.
    pub(super) fn production_houses(&self) -> &BTreeSet<u32> {
        &self.production_houses
    }

    /// Drain and clear houses that ran BeginProduction since last drain.
    pub(in crate::mission) fn take_production_houses(&mut self) -> BTreeSet<u32> {
        std::mem::take(&mut self.production_houses)
    }

    /// Drain queued FireSale house names (script 30).
    pub(in crate::mission) fn take_fire_sales(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_fire_sales)
    }

    /// Whether unit `id` is still under script iron protection at `tick`.
    pub(super) fn iron_protected(&self, id: u32, tick: u32) -> bool {
        self.iron_until
            .get(&id)
            .is_some_and(|&until| tick < until)
    }

    /// BeginProduction (29): leader-once registers the group house for factory AI.
    pub(super) fn apply_begin_production(
        &mut self,
        group_id: u32,
        fx: &ScriptFx<'_>,
    ) -> bool {
        let house = self.leader_house(group_id, fx);
        if let Some(h) = house {
            self.production_houses.insert(h);
        }
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.index = g.index.saturating_add(1);
            g.phase = Phase::Ready;
        }
        true
    }

    /// IronCurtainTeam (55): leader fires when ready; followers barrier while waiting.
    pub(super) fn apply_iron_curtain(
        &mut self,
        group_id: u32,
        battle: &mut Battle,
        side: u8,
        fx: &mut ScriptFx<'_>,
    ) -> bool {
        let house = self.leader_house(group_id, fx);
        let center = self.team_center_cell(group_id, battle);
        let step = if let (Some(support), Some((x, y))) = (fx.support.as_deref_mut(), center) {
            SuperStep::from(support.team_iron_curtain(side, x, y))
        } else {
            match house {
                Some(h) => self.super_step(self.iron_gates.get(&h).copied()),
                None => SuperStep::Skipped,
            }
        };
        match step {
            SuperStep::Waiting => {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.phase = Phase::IronWaiting;
                }
                false
            }
            SuperStep::Fired => {
                if self.load_bound_members(group_id) {
                    let members = std::mem::take(&mut self.scratch_members);
                    let until = battle.tick_count().saturating_add(self.iron_frames);
                    for &id in &members {
                        self.iron_until.insert(id, until);
                    }
                    // Invulnerability clock only — never restore HP.
                    if fx.support.is_none() {
                        battle.script_iron_pulse(&members, until);
                    }
                    self.scratch_members = members;
                }
                if let Some(h) = house {
                    if let Some(g) = self.iron_gates.get_mut(&h) {
                        g.ready = false;
                        g.nearly = false;
                    }
                }
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = g.index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            SuperStep::Skipped => {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = g.index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
        }
    }

    /// ChronoAttackEnemyBuilding (56) / ChronoAttack (57): fire once per instance,
    /// wait one tick, then advance. Requires combat-ready ChronoSphere; no teleport fallback.
    pub(super) fn apply_chrono(
        &mut self,
        group_id: u32,
        battle: &mut Battle,
        side: u8,
        kind: u32,
        param: i32,
        ordinals: &HashMap<u32, usize>,
        fx: &mut ScriptFx<'_>,
    ) -> bool {
        let house = self.leader_house(group_id, fx);
        // Prefer live Support gate (实战就绪); fall back to synced SuperGate.
        let step = if let Some(support) = fx.support.as_deref() {
            SuperStep::from(match support.team_super_gate(side, false) {
                g if g.ready => TeamSuperStep::Fired,
                g if g.nearly => TeamSuperStep::Waiting,
                g if g.present => TeamSuperStep::Skipped,
                _ => TeamSuperStep::Skipped,
            })
        } else {
            match house {
                Some(h) => self.super_step(self.chrono_gates.get(&h).copied()),
                None => SuperStep::Skipped,
            }
        };
        match step {
            SuperStep::Waiting => {
                // Stay on this line; next tick re-polls the ChronoSphere gate.
                false
            }
            SuperStep::Skipped => {
                if let Some(g) = self.groups.get_mut(&group_id) {
                    g.index = g.index.saturating_add(1);
                    g.phase = Phase::Ready;
                }
                true
            }
            SuperStep::Fired => {
                if !self.load_bound_members(group_id) {
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.done = true;
                    }
                    return false;
                }
                let members = std::mem::take(&mut self.scratch_members);
                let target = if kind == ACT_CHRONO_ATTACK_BUILDING {
                    objectives::choose(
                        battle,
                        side,
                        &members,
                        46, // AttackEnemyBuilding selector
                        param,
                        &self.waypoints,
                        ordinals,
                    )
                    .map(|(id, _, _)| id)
                } else {
                    super::pick_quarry_target(battle, side, &members, param)
                };
                let dest = target.and_then(|id| battle.script_chrono_destination(id));
                let source = self.team_center_from_members(battle, &members);
                let fired = match (fx.support.as_deref_mut(), source, dest) {
                    (Some(support), Some((sx, sy)), Some((dx, dy))) => {
                        matches!(
                            support.team_chronoshift(side, sx, sy, dx, dy),
                            TeamSuperStep::Fired
                        )
                    }
                    _ => false,
                };
                if fired {
                    if let Some(h) = house {
                        if let Some(g) = self.chrono_gates.get_mut(&h) {
                            g.ready = false;
                            g.nearly = false;
                        }
                    }
                    let advance_at = battle.tick_count().saturating_add(1);
                    self.scratch_members = members;
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.phase = Phase::ChronoPending { advance_at };
                    }
                    false
                } else {
                    // No Support / no target: refuse substitute teleport; advance.
                    let _ = battle.script_chronoshift(&members, 0, 0);
                    self.scratch_members = members;
                    if let Some(g) = self.groups.get_mut(&group_id) {
                        g.index = g.index.saturating_add(1);
                        g.phase = Phase::Ready;
                    }
                    true
                }
            }
        }
    }

    /// Drop expired iron clock entries (protection lives on Support / status clocks).
    pub(super) fn tick_iron_pulse(&mut self, battle: &mut Battle) {
        if self.iron_until.is_empty() {
            return;
        }
        let tick = battle.tick_count();
        self.iron_until.retain(|_, until| tick < *until);
    }

    fn super_step(&self, gate: Option<SuperGate>) -> SuperStep {
        let Some(g) = gate else {
            // No gate registered → skip (baseline: missing weapon).
            return SuperStep::Skipped;
        };
        if !g.present {
            return SuperStep::Skipped;
        }
        if g.ready {
            return SuperStep::Fired;
        }
        if g.nearly {
            return SuperStep::Waiting;
        }
        SuperStep::Skipped
    }

    fn leader_house(&self, group_id: u32, fx: &ScriptFx<'_>) -> Option<u32> {
        let g = self.groups.get(&group_id)?;
        for &id in &g.members {
            if self.unit_group.get(&id) != Some(&group_id) {
                continue;
            }
            if let Some(&slot) = fx.owner_by_unit.get(&id) {
                return Some(slot as u32);
            }
        }
        None
    }

    fn team_center_cell(&self, group_id: u32, battle: &Battle) -> Option<(i32, i32)> {
        let g = self.groups.get(&group_id)?;
        self.team_center_from_members(battle, &g.members)
    }

    fn team_center_from_members(&self, battle: &Battle, members: &[u32]) -> Option<(i32, i32)> {
        let mut sx: i64 = 0;
        let mut sy: i64 = 0;
        let mut n: i64 = 0;
        let units = battle.units();
        for &id in members {
            if battle.is_carried(id) {
                continue;
            }
            let Ok(i) = units.binary_search_by_key(&id, |u| u.id) else {
                continue;
            };
            if units[i].hp <= 0 {
                continue;
            }
            sx += i64::from(units[i].x);
            sy += i64::from(units[i].y);
            n += 1;
        }
        if n == 0 {
            return None;
        }
        Some(((sx / n) as i32, (sy / n) as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn super_step_ready_nearly_missing() {
        let teams = Teams::new(&std::collections::BTreeMap::new());
        assert_eq!(teams.super_step(None), SuperStep::Skipped);
        assert_eq!(
            teams.super_step(Some(SuperGate {
                present: true,
                ready: true,
                nearly: true,
            })),
            SuperStep::Fired
        );
        assert_eq!(
            teams.super_step(Some(SuperGate {
                present: true,
                ready: false,
                nearly: true,
            })),
            SuperStep::Waiting
        );
        assert_eq!(
            teams.super_step(Some(SuperGate {
                present: true,
                ready: false,
                nearly: false,
            })),
            SuperStep::Skipped
        );
    }
}
