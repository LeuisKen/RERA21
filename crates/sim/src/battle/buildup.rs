//! Structure buildup: absolute-tick block before a living kind-2 may fire
//! or accept facility enter (hospital / grinder / bunker / absorb / garrison strict).

use super::{Battle, KIND_BASE};

impl Battle {
    /// Start or restart buildup on a living kind-2 unit.
    ///
    /// `ticks == 0` means already ready (clears any prior record). Records the
    /// current [`Battle::tick`] as the start absolute tick otherwise. Age is
    /// read from the same clock: at start `T` progress is `(0, n)`; at `T+n`
    /// still waiting; at `T+n+1` ready (`None`).
    pub fn begin_buildup(&mut self, id: u32, ticks: u32) -> bool {
        self.set_buildup_window(id, (ticks != 0).then_some(ticks))
    }

    /// The first ready tick is exactly T + duration. A single occupied tick
    /// is a valid window when construction starts in the current visit.
    pub fn begin_buildup_for(&mut self, id: u32, duration: u32) -> bool {
        self.set_buildup_window(id, duration.checked_sub(1))
    }

    fn set_buildup_window(&mut self, id: u32, last_waiting_tick: Option<u32>) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return false;
        }
        self.agents[ui].buildup = last_waiting_tick.map(|ticks| (self.tick, ticks));
        true
    }

    /// Progress of an in-progress buildup: `(elapsed, total)` sim ticks.
    ///
    /// Preset / never-started / finished / missing / non-base → `None`.
    /// Morph / undeploy / remove clear the agent record so no window survives.
    pub fn buildup(&self, id: u32) -> Option<(u32, u32)> {
        let ui = self.index_of(id)?;
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return None;
        }
        let (start, total) = self.agents[ui].buildup?;
        let elapsed = self.tick.saturating_sub(start);
        if elapsed > total {
            return None;
        }
        Some((elapsed, total))
    }

    /// First ready tick of a structure constructed during the battle.
    /// Preset structures have none. An unfinished one reports a later tick.
    pub fn structure_completed_at(&self, id: u32) -> Option<u32> {
        let (start, total) = self.agents[self.index_of(id)?].buildup?;
        Some(start.saturating_add(total).saturating_add(1))
    }

    /// Whether unit index `ui` is a living kind-2 still inside its buildup window.
    /// Used by engage / auto-fire gates; invalid index is not building up.
    pub(super) fn building_up(&self, ui: usize) -> bool {
        if ui >= self.units.len() || ui >= self.agents.len() {
            return false;
        }
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return false;
        }
        let Some((start, total)) = self.agents[ui].buildup else {
            return false;
        };
        self.tick.saturating_sub(start) <= total
    }

    /// Drop any buildup record on this agent slot (morph / undeploy / replace).
    pub(super) fn clear_buildup_at(&mut self, ui: usize) {
        if ui < self.agents.len() {
            self.agents[ui].buildup = None;
        }
    }
}

#[cfg(test)]
mod tests;
