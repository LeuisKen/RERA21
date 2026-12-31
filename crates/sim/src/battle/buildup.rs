//! Structure buildup: absolute-tick block before a living kind-2 may fire
//! or accept facility enter (hospital / grinder / bunker / absorb / garrison strict).

use super::{Battle, KIND_BASE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window {
    start: u32,
    last: u32,
    layers_attached: bool,
}

impl Window {
    pub(super) fn completion(self) -> u32 {
        self.start.saturating_add(self.last).saturating_add(1)
    }
}

impl Battle {
    /// Start or restart buildup on a living kind-2 unit.
    ///
    /// `ticks == 0` means already ready (clears any prior record). Records the
    /// current [`Battle::tick`] as the start absolute tick otherwise. Age is
    /// read from the same clock: at start `T` progress is `(0, n)`; at `T+n`
    /// still waiting; at `T+n+1` ready (`None`).
    pub fn begin_buildup(&mut self, id: u32, ticks: u32) -> bool {
        self.set_buildup_window(id, (ticks != 0).then_some(ticks), false)
    }

    /// The first ready tick is exactly T + duration. A single occupied tick
    /// is a valid window when construction starts in the current visit.
    pub fn begin_buildup_for(&mut self, id: u32, duration: u32) -> bool {
        self.set_buildup_window(id, duration.checked_sub(1), false)
    }

    /// Scenario placement initializes the looping artwork before the
    /// construction mission starts. Gameplay readiness still waits for it.
    pub fn begin_scenario_buildup_for(&mut self, id: u32, duration: u32) -> bool {
        self.set_buildup_window(id, duration.checked_sub(1), true)
    }

    fn set_buildup_window(
        &mut self,
        id: u32,
        last_waiting_tick: Option<u32>,
        layers_attached: bool,
    ) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return false;
        }
        self.agents[ui].buildup = last_waiting_tick.map(|last| Window {
            start: self.tick,
            last,
            layers_attached,
        });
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
        let Window {
            start, last: total, ..
        } = self.agents[ui].buildup?;
        let elapsed = self.tick.saturating_sub(start);
        if elapsed > total {
            return None;
        }
        Some((elapsed, total))
    }

    /// First ready tick of a structure constructed during the battle.
    /// Preset structures have none. An unfinished one reports a later tick.
    pub fn structure_completed_at(&self, id: u32) -> Option<u32> {
        Some(self.agents[self.index_of(id)?].buildup?.completion())
    }

    /// Start of the looping layers when attached before construction finished.
    pub fn initial_layers_at(&self, id: u32) -> Option<u32> {
        let window = self.agents[self.index_of(id)?].buildup?;
        window.layers_attached.then_some(window.start)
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
        let Some(Window {
            start, last: total, ..
        }) = self.agents[ui].buildup
        else {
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
