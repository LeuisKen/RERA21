//! Interpret one instruction per team and simulation tick. Orders remain in
//! the simulation while a script waits, including across production updates.
use super::*;
use crate::battle::support::TeamSuperStep;
use crate::rules::Techno;
use rera21_sim::battle::{
    BuildingUse, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, TICKS_PER_SECOND,
    TeamDestination,
};

/// What the scripts of one computer house read and change.
pub(in crate::battle::opponent) struct ScriptContext<'a> {
    pub(in crate::battle::opponent) refresh_missions: bool,
    pub(in crate::battle::opponent) b: &'a mut Battle,
    pub(in crate::battle::opponent) rules: &'a Rules,
    pub(in crate::battle::opponent) programs: &'a Programs,
    pub(in crate::battle::opponent) meta: &'a mut HashMap<u32, UnitMeta>,
    pub(in crate::battle::opponent) powers: &'a mut crate::battle::support::Support,
    pub(in crate::battle::opponent) side: u8,
    pub(in crate::battle::opponent) enemy: Option<u8>,
    pub(in crate::battle::opponent) share: &'a StrategyShare,
}

fn distance((x, y): (i32, i32), (tx, ty): (i32, i32)) -> i64 {
    let dx = i64::from(tx) - i64::from(x);
    let dy = i64::from(ty) - i64::from(y);
    dx * dx + dy * dy
}

impl ScriptContext<'_> {
    fn techno(&self, id: u32) -> Option<&Techno> {
        self.meta
            .get(&id)?
            .type_id
            .as_deref()
            .and_then(|name| self.rules.get(name))
    }
    fn matches(&self, id: u32, kind: u8, quarry: i32) -> bool {
        match quarry {
            0 | 1 | 8 => true,
            2 => kind == KIND_BASE,
            3 => kind == KIND_TANK && self.techno(id).is_some_and(|t| t.harvester),
            4 => kind == KIND_INFANTRY,
            5 => {
                kind == KIND_TANK
                    && !self
                        .techno(id)
                        .is_some_and(|t| t.wing.is_some() || t.mobility == MOBILITY_FLY)
            }
            6 => kind == KIND_BASE && self.techno(id).is_some_and(|t| !t.factory.is_empty()),
            7 => {
                kind == KIND_BASE
                    && self.techno(id).is_some_and(|t| {
                        t.primary.is_some()
                            || t.secondary.is_some()
                            || (t.can_be_occupied && self.b.cargo_count(id) > 0)
                    })
            }
            9 => kind == KIND_BASE && self.techno(id).is_some_and(|t| t.power > 0),
            10 => kind == KIND_BASE && self.techno(id).is_some_and(|t| t.quarters.capacity > 0),
            11 => kind == KIND_BASE && self.techno(id).is_some_and(|t| t.needs_engineer),
            _ => false,
        }
    }

    pub(super) fn objective(
        &self,
        team: usize,
        anchor: (i32, i32),
        kind: u32,
        param: i32,
    ) -> Option<(u32, i32, i32)> {
        self.objective_for(team, anchor, kind, param, &[])
    }

    fn objective_for(
        &self,
        team: usize,
        anchor: (i32, i32),
        kind: u32,
        param: i32,
        ships: &[u32],
    ) -> Option<(u32, i32, i32)> {
        let own = kind == 58;
        let owner = if own {
            Some(self.side)
        } else if self.programs.teams.get(team)?.restrict_to_rival {
            Some(self.enemy?)
        } else {
            None
        };
        let (spec, policy) = if kind == 0 {
            (None, 2)
        } else {
            let arg = usize::try_from(param).ok()?;
            (
                Some(
                    self.programs
                        .buildings
                        .get(arg % 65536)
                        .copied()
                        .flatten()?,
                ),
                arg / 65536,
            )
        };
        if policy > 3 {
            return None;
        }
        // Resolve against the live roster once per objective, including
        // ownership, alliance and detection changes since the last plan.
        let mut best = None;
        let mut consider = |u: &rera21_sim::battle::Unit| {
            if !u.has_combat_position() {
                return;
            }
            let key = match policy {
                0 => i64::from(self.b.script_threat(u.id)),
                1 => -i64::from(self.b.script_threat(u.id)),
                3 => -distance(anchor, (u.x, u.y)),
                _ => distance(anchor, (u.x, u.y)),
            };
            let rank = (key, u.id);
            if best.is_some_and(|(prior, _)| prior <= rank) {
                return;
            }
            let accepts = match spec {
                Some(index) => {
                    u.kind == KIND_BASE && self.techno(u.id).is_some_and(|t| t.index == index)
                }
                None => self.matches(u.id, u.kind, param),
            };
            if accepts
                && (own || self.b.ai_team_target(self.side, u.id))
                && (ships.is_empty() || self.b.ships_can_bombard(ships, u.id))
            {
                best = Some((rank, (u.id, u.x, u.y)));
            }
        };
        if let Some(owner) = owner {
            for (_, u) in self.b.units_on_side(owner) {
                consider(u);
            }
        } else if spec.is_some() || matches!(param, 2 | 6 | 7 | 9..=11) {
            for (_, u) in self.b.building_rows() {
                consider(u);
            }
        } else {
            self.b.units().iter().for_each(consider);
        }
        best.map(|(_, target)| target)
    }

    fn team_center(&self, ids: &[u32]) -> Option<(i32, i32)> {
        let (mut sx, mut sy, mut count) = (0_i64, 0_i64, 0_i64);
        for &id in ids {
            // Passengers do not have an independent position on the field.
            let Some(([x, y, _], _)) = self.b.surface_position(id) else {
                continue;
            };
            sx += i64::from(x) + 128;
            sy += i64::from(y) + 128;
            count += 1;
        }
        (count != 0).then(|| ((sx / (256 * count)) as i32, (sy / (256 * count)) as i32))
    }

    fn request_power(&mut self, team: usize, ids: &[u32], kind: u32, param: i32) -> TeamSuperStep {
        let Some((x, y)) = self.team_center(ids) else {
            return TeamSuperStep::Skipped;
        };
        if kind == 55 {
            return self.powers.team_iron_curtain(self.side, x, y);
        }
        // Avoid a target search on every charging tick.
        let gate = self.powers.team_super_gate(self.side, false);
        if !gate.ready {
            return if gate.nearly {
                TeamSuperStep::Waiting
            } else {
                TeamSuperStep::Skipped
            };
        }
        let query = if kind == 56 { 46 } else { 0 };
        let Some((target, _, _)) = self.objective(team, (x, y), query, param) else {
            return TeamSuperStep::Skipped;
        };
        let Some((dx, dy)) = self.b.script_chrono_destination(target) else {
            return TeamSuperStep::Skipped;
        };
        self.powers.team_chronoshift(self.side, x, y, dx, dy)
    }

    // A simple deploy queues one order. A conversion waits for parking,
    // rotation and occupancy to commit before the building leaves the team.
    fn deploy(&mut self, ids: &mut Vec<u32>, first: bool) -> bool {
        let mut pending = false;
        ids.retain(|&id| {
            let Some(unit) = live_unit(self.b, id) else {
                return true;
            };
            if unit.kind == KIND_BASE {
                return false;
            }
            if self.b.is_controlled(id) {
                return true;
            }
            if unit.kind == KIND_TANK
                && self
                    .techno(id)
                    .and_then(|t| self.rules.get(&t.deploys_into))
                    .is_some_and(|t| t.kind == KIND_BASE)
            {
                if !self.b.script_scatter_pending(id) {
                    crate::battle::deploy::deploy_ai_vehicle(
                        self.b, self.rules, self.meta, self.side, id,
                    );
                }
                if live_unit(self.b, id).is_none_or(|u| u.kind == KIND_BASE) {
                    return false;
                }
                pending = true;
            } else if first {
                self.b.script_toggle_stance(self.side, id);
            }
            true
        });
        pending
    }

    fn coordinate(&mut self, team: usize, ids: &[u32], goal: TeamDestination, first: bool) -> bool {
        let radius = match goal {
            TeamDestination::Gather(..) => self.programs.relaxed_stray_256,
            TeamDestination::Building(_) => self.programs.stray_256,
        };
        let aggressive = self
            .programs
            .teams
            .get(team)
            .is_some_and(|recipe| recipe.aggressive);
        self.b
            .ai_team_coordinate(self.side, ids, goal, radius, aggressive, first)
    }

    fn assembly(&self, leader: u32, anchor: (i32, i32), hostile: bool) -> Option<(i32, i32)> {
        let home = self.share.bases.cell(self.side).unwrap_or(anchor);
        let rival = self.share.bases.cell(self.enemy?)?;
        let (from, to) = if hostile {
            (rival, home)
        } else {
            (home, rival)
        };
        let length = distance(from, to).isqrt().max(1);
        let along = |a: i32, z: i32, dimension: i32| {
            (i64::from(a)
                + (i64::from(z) - i64::from(a)) * i64::from(self.programs.safe_distance) / length)
                .clamp(0, i64::from(dimension - 1)) as i32
        };
        let (w, h) = (self.b.map_width(), self.b.map_height());
        if w < 3 || h < 3 {
            return None;
        }
        let (x, y) = (along(from.0, to.0, w), along(from.1, to.1, h));
        self.b.team_assembly_cell(leader, x, y)
    }

    pub(super) fn enter(&mut self, ids: &mut Vec<u32>, kind: BuildingUse) {
        let roster = self.share.roster.for_side(self.side);
        let buildings = roster.iter().filter(|u| u.kind == KIND_BASE).map(|u| u.id);
        ids.retain(|&id| !self.b.ai_team_enter(self.side, id, kind, buildings.clone()));
    }
}

impl Route {
    pub(super) fn step(
        &mut self,
        c: &mut ScriptContext<'_>,
        team: &mut usize,
        ids: &mut Vec<u32>,
    ) -> bool {
        let now = c.b.tick_count();
        match self.phase {
            Phase::Sail(trip) => return self.sail(c, ids, trip),
            Phase::Moving(goal) if c.coordinate(*team, ids, goal, false) => return true,
            Phase::Attacking(target)
                if c.b.ai_team_target(c.side, target)
                    && ids
                        .iter()
                        .any(|&id| c.b.ai_team_attacking(c.side, id, target)) =>
            {
                return true;
            }
            Phase::Deploying => {
                if c.deploy(ids, false) {
                    return true;
                }
                if ids.is_empty() {
                    return false;
                }
                self.phase = Phase::Ready;
            }
            Phase::Guard(until) if now < until => return true,
            Phase::Mission(mission) => {
                if c.refresh_missions {
                    c.b.ai_team_assign(c.side, ids, mission, c.enemy);
                }
                return true;
            }
            _ => self.phase = Phase::Ready,
        }
        let Some(action) = c
            .programs
            .actions
            .get(self.program)
            .and_then(|a| a.get(self.pc))
            .copied()
        else {
            return false;
        };
        self.pc += 1;
        let arg = action.param;
        match action.kind {
            0 | 46 | 47 | 53 | 54 | 58 => {
                let Some(leader) = ids
                    .iter()
                    .filter_map(|&id| live_unit(c.b, id))
                    .find(|u| u.has_combat_position())
                else {
                    return false;
                };
                let anchor = (leader.x, leader.y);
                let leader = leader.id;
                let ships = if matches!(action.kind, 0 | 46) && c.b.chart_ships(ids) {
                    ids.as_slice()
                } else {
                    &[]
                };
                if matches!(action.kind, 53 | 54) {
                    if let Some((x, y)) = c.assembly(leader, anchor, action.kind == 53) {
                        let goal = TeamDestination::Gather(x, y);
                        if c.coordinate(*team, ids, goal, true) {
                            self.phase = Phase::Moving(goal);
                        }
                    }
                } else if let Some((target, _, _)) =
                    c.objective_for(*team, anchor, action.kind, arg, ships)
                {
                    if matches!(action.kind, 47 | 58) {
                        let goal = TeamDestination::Building(target);
                        if c.coordinate(*team, ids, goal, true) {
                            self.phase = Phase::Moving(goal);
                        }
                    } else {
                        let count = c.b.ai_team_attack(c.side, ids, target);
                        if count > 0 {
                            self.phase = Phase::Attacking(target);
                            #[cfg(test)]
                            {
                                self.attack = Some((target, count));
                            }
                        }
                    }
                }
            }
            5 => {
                let duration = (arg.max(0) as u32).saturating_mul(TICKS_PER_SECOND);
                c.b.ai_team_assign(c.side, ids, 5, c.enemy);
                self.phase = Phase::Guard(now.saturating_add(duration));
            }
            6 => {
                let Some(next) = usize::try_from(arg)
                    .ok()
                    .and_then(|line| line.checked_sub(1))
                else {
                    return false;
                };
                self.pc = next;
            }
            8 => {
                let policy = arg.clamp(0, 3);
                if policy != 0 && self.detach.is_empty() {
                    self.detach.extend(ids.iter().copied().filter(|&id| {
                        (policy & 1 != 0 && c.b.is_carried(id))
                            || (policy & 2 != 0 && c.b.script_carrier(id))
                    }));
                    self.detach.sort_unstable();
                }
                if c.b.ai_team_cargo(c.side, ids, true) {
                    ids.retain(|id| self.detach.binary_search(id).is_err());
                    self.detach.clear();
                } else {
                    self.pc -= 1;
                }
            }
            14 => {
                if !c.b.ai_team_cargo(c.side, ids, false) {
                    self.pc -= 1;
                }
            }
            19 | 41 => {
                for &id in ids.iter() {
                    c.b.set_script_panic(c.side, id, action.kind == 19);
                }
            }
            21 => c.b.ai_team_scatter(c.side, ids),
            11 => {
                c.b.ai_team_stop(c.side, ids);
                c.b.ai_team_assign(c.side, ids, arg, c.enemy);
                self.phase = Phase::Mission(arg);
            }
            17 | 18 => {
                let Ok(next) = usize::try_from(arg) else {
                    return false;
                };
                self.program = if action.kind == 17 {
                    next
                } else {
                    let Some(p) = c.programs.teams.get(next).and_then(|def| def.script) else {
                        return false;
                    };
                    *team = next;
                    p
                };
                self.pc = 0;
            }
            43 => {
                if c.b.script_any_transport_vacancies(ids) {
                    self.pc -= 1;
                }
            }
            9 => {
                if c.deploy(ids, true) {
                    self.phase = Phase::Deploying;
                }
            }
            49 => self.success = true,
            55..=57 => {
                if c.request_power(*team, ids, action.kind, arg) == TeamSuperStep::Waiting {
                    self.pc -= 1;
                }
            }
            60 => c.enter(ids, BuildingUse::Grinder),
            61 => c.enter(ids, BuildingUse::TankBunker),
            62 => c.enter(ids, BuildingUse::BioReactor),
            63 => c.enter(ids, BuildingUse::BattleBunker),
            _ => {}
        }
        !ids.is_empty()
    }
}
