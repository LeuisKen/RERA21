//! Refill a surviving formation in place. Only a roster loss creates a
//! request. Deploying, changing teams and handing over cargo do not.
use super::{ForceMember, Phase, Route, ScriptContext, TriggerEngine, live_unit};
use crate::battle::opponent::{production::recruit_class, under_strength};
use rera21_sim::battle::TeamDestination;

#[derive(Clone, Debug, Default)]
pub(super) struct Vacancies {
    rows: Vec<ForceMember>,
    desired: usize,
    since: u32,
    stopped: Option<u32>,
    exiting: Vec<(u32, usize)>,
}

impl Route {
    pub(super) fn exiting(&self, id: u32) -> bool {
        self.vacancies
            .as_ref()
            .is_some_and(|open| open.exiting.iter().any(|&(pending, _)| pending == id))
    }

    /// Reserve a delivery at completion, before the next production decision.
    /// Its factory keeps command until the exit stride has finished.
    pub(in crate::battle::opponent::triggers) fn accept_replacement(
        &mut self,
        name: &str,
        id: u32,
    ) -> bool {
        let Some(open) = &mut self.vacancies else {
            return false;
        };
        let Some((index, row)) = open.rows.iter_mut().enumerate().find(|(_, row)| {
            row.count > 0 && row.type_id().is_some_and(|t| t.eq_ignore_ascii_case(name))
        }) else {
            return false;
        };
        row.count -= 1;
        open.exiting.push((id, index));
        true
    }

    pub(in crate::battle::opponent::triggers) fn emit_replacements(
        &self,
        emit: &mut impl FnMut(&[ForceMember], u32),
    ) {
        if let Some(open) = &self.vacancies {
            emit(&open.rows, open.since);
        }
    }
    pub(super) fn waiting_for_members(&self) -> bool {
        self.vacancies
            .as_ref()
            .is_some_and(|open| open.stopped.is_some())
    }
}

impl TriggerEngine {
    fn free_recruit(&self, c: &ScriptContext<'_>, name: &str, center: [i32; 2]) -> Option<u32> {
        let rank = |id| {
            if !c
                .meta
                .get(&id)?
                .type_id
                .as_deref()?
                .eq_ignore_ascii_case(name)
                || self.responders.contains_key(&id)
                || live_unit(c.b, id).is_none_or(|u| u.side != c.side)
                || self.controller_team(id).is_some()
                || c.b.is_controlled(id)
                || c.b.awaiting_factory_exit(id)
                || c.b.recruit_inside(id)
                || c.b.is_carried(id)
            {
                return None;
            }
            let order = c.b.recruit_mission(id, true)?;
            if c.programs.blocked_missions & (1 << order as u32) != 0 {
                return None;
            }
            let ([x, y, _], _) = c.b.surface_position(id)?;
            let distance = u64::from(x.abs_diff(center[0]))
                .pow(2)
                .saturating_add(u64::from(y.abs_diff(center[1])).pow(2));
            Some((distance, id))
        };
        let roster = &c.share.roster;
        if roster.tick() == Some(c.b.tick_count()) {
            roster
                .for_side(c.side)
                .iter()
                .filter_map(|u| rank(u.id))
                .min()
        } else {
            c.b.units()
                .iter()
                .filter(|u| u.side == c.side && u.hp > 0)
                .filter_map(|u| rank(u.id))
                .min()
        }
        .map(|(_, id)| id)
    }

    pub(super) fn replace_members(
        &mut self,
        index: usize,
        c: &mut ScriptContext<'_>,
        lost: bool,
    ) -> bool {
        let group = &mut self.deployed[index];
        let def = &c.programs.teams[group.team];
        if !def.reinforce || def.members.is_empty() {
            return false;
        }
        let route = group.route.as_mut().unwrap();
        let now = c.b.tick_count();
        let mut open = route.vacancies.take().unwrap_or_else(|| {
            Box::new(Vacancies {
                since: now,
                ..Default::default()
            })
        });
        if lost {
            open.rows.clear();
            open.desired = 0;
            for member in &def.members {
                let Some(t) = member.index.and_then(|i| c.rules.get_by_index(i)) else {
                    continue;
                };
                open.desired = open.desired.saturating_add(member.count as usize);
                open.rows.push(
                    ForceMember {
                        class: recruit_class(c.rules, t),
                        cost: t.cost,
                        count: member.count,
                        ..Default::default()
                    }
                    .with_type(&t.id),
                );
            }
            for id in &group.ids {
                if let Some(name) = c.meta.get(id).and_then(|m| m.type_id.as_deref())
                    && let Some(row) = open.rows.iter_mut().find(|r| {
                        r.count > 0
                            && r.type_id()
                                .is_some_and(|tid| tid.eq_ignore_ascii_case(name))
                    })
                {
                    row.count -= 1;
                }
            }
        }
        let before = group.ids.len();
        let center = c.b.script_recruit_center(&group.ids);
        let mut changed = lost;
        open.exiting.retain(|&(id, index)| {
            let row = &mut open.rows[index];
            if live_unit(c.b, id).is_none_or(|u| u.side != c.side) {
                if !lost {
                    row.count += 1;
                }
                changed = true;
                return false;
            }
            if lost {
                row.count = row.count.saturating_sub(1);
            }
            if c.b.awaiting_factory_exit(id) {
                return true;
            }
            group.ids.push(id);
            false
        });
        // Each deficient task-force entry recruits at most once per visit.
        // Commit immediately so the next entry or formation cannot take it.
        if let Some(center) = center {
            for row in &mut open.rows {
                if row.count > 0
                    && let Some(name) = row.type_id()
                    && let Some(id) = self.free_recruit(c, name, center)
                {
                    self.deployed[index].ids.push(id);
                    row.count -= 1;
                }
            }
        }
        let group = &mut self.deployed[index];
        let route = group.route.as_mut().unwrap();
        let joined = &group.ids[before..];
        // The casualty threshold starts regrouping. Once stopped, the team
        // needs its entire roster back on the field to resume the script.
        let incomplete = !open.exiting.is_empty() || open.rows.iter().any(|row| row.count > 0);
        let waiting =
            incomplete && (open.stopped.is_some() || under_strength(group.ids.len(), open.desired));
        let resuming = !waiting && open.stopped.is_some();
        if waiting && open.stopped.is_none() {
            c.b.ai_team_stop(c.side, &group.ids[..before]);
            open.stopped = Some(now);
        } else if resuming
            && let Some(at) = open.stopped.take()
            && let Phase::Guard(end) = &mut route.phase
        {
            *end = end.saturating_add(now.saturating_sub(at));
        }
        if let Phase::Attacking(target) = route.phase
            && !waiting
        {
            if resuming || !joined.is_empty() {
                c.b.ai_team_attack(c.side, if resuming { &group.ids } else { joined }, target);
            }
        } else if !joined.is_empty()
            && let Some([x, y]) = center
            && (waiting || !matches!(route.phase, Phase::Moving(_)))
        {
            c.b.ai_team_coordinate(
                c.side,
                joined,
                TeamDestination::Gather(x / 256, y / 256),
                c.programs.stray_256,
                false,
                true,
            );
        }
        if incomplete {
            route.vacancies = Some(open);
        }
        changed || !joined.is_empty()
    }
}
