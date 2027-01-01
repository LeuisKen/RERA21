//! Stages of the animation on a building that houses a superweapon.
//!
//! The housing opens shortly before the weapon is ready and closes once it is
//! recharging. Every stage is a layer of its own with its own clock, so a cut
//! supply stops the stage in progress and the rest follows afterwards.

use serde::{Deserialize, Serialize};

use super::super::{BuildingPlan, Outage, OverlayLayer};
use super::{Clock, Look, Phase, variant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Stage {
    #[default]
    Closed,
    Opening,
    Open,
    Closing,
}

impl Stage {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Closed => "SuperAnim",
            Self::Opening => "SuperAnimTwo",
            Self::Open => "SuperAnimThree",
            Self::Closing => "SuperAnimFour",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Closed => Self::Opening,
            Self::Opening => Self::Open,
            Self::Open => Self::Closing,
            Self::Closing => Self::Closed,
        }
    }

    pub(super) fn layer(self, plan: &BuildingPlan) -> Option<&OverlayLayer> {
        plan.overlays.iter().find(|layer| layer.key == self.key())
    }
}

/// Whether the weapon wants its housing open, and since which tick.
#[derive(Clone, Copy, Debug)]
pub(super) struct Readiness {
    pub(super) open: bool,
    pub(super) changed: Option<u32>,
}

/// State shared by all layers of the building.
#[derive(Clone, Copy)]
pub(super) struct Setting {
    pub(super) online: bool,
    /// The supply comes from the grid of the house.
    pub(super) grid: bool,
    pub(super) look: Look,
    pub(super) speed: u32,
}

impl Setting {
    /// Only the grid can keep a newly attached layer still.
    pub(super) fn runs(self, layer: &OverlayLayer) -> bool {
        self.online || !self.grid || layer.outage != Outage::Hold
    }

    pub(super) fn interval(self, layer: &OverlayLayer) -> u32 {
        variant(layer, self.look).interval(self.speed)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Housing {
    pub(super) stage: Stage,
    pub(super) clock: Clock,
    /// Tick on which the current stage appeared.
    attached: u32,
}

impl Housing {
    /// A weapon that has not changed since the building stood there has no
    /// transition to show. Any other one starts from the opposite position.
    pub(super) fn attach(
        plan: &BuildingPlan,
        weapon: Readiness,
        since: u32,
        now: u32,
        setting: Setting,
    ) -> Self {
        let open = weapon.open != weapon.changed.is_some();
        let mut housing = Self::default();
        let stage = if open { Stage::Open } else { Stage::Closed };
        let online = Setting {
            online: true,
            ..setting
        };
        housing.enter(plan, stage, since, online);
        housing.advance(plan, weapon, now, online);
        if !setting.online {
            housing.switch(plan, now, setting);
        }
        housing
    }

    /// No artwork is needed while the housing rests in the requested position.
    pub(super) fn rests(&self, weapon: Readiness) -> bool {
        match self.stage {
            Stage::Closed => !weapon.open,
            Stage::Open => weapon.open,
            Stage::Opening | Stage::Closing => false,
        }
    }

    /// The open stage of some types gives way to a separate picture.
    pub(super) fn shows_standby(&self, plan: &BuildingPlan) -> bool {
        self.stage == Stage::Open
            && self.clock.phase == Phase::Absent
            && self
                .stage
                .layer(plan)
                .is_some_and(|layer| layer.outage == Outage::Replace)
    }

    fn enter(&mut self, plan: &BuildingPlan, stage: Stage, at: u32, setting: Setting) {
        let layer = stage.layer(plan);
        *self = Self {
            stage,
            clock: Clock::start(
                at,
                layer.map_or(0, |layer| setting.interval(layer)),
                layer.is_none_or(|layer| setting.runs(layer)),
            ),
            attached: at,
        };
    }

    /// Run through every stage that is due by `limit`. A stage removed by an
    /// outage waits for the supply before the weapon can move it on.
    pub(super) fn advance(
        &mut self,
        plan: &BuildingPlan,
        weapon: Readiness,
        limit: u32,
        setting: Setting,
    ) {
        while self.clock.phase != Phase::Absent && !self.rests(weapon) {
            let at = match self.stage {
                Stage::Closed | Stage::Open => {
                    Some(weapon.changed.unwrap_or(0).max(self.attached + 1))
                }
                Stage::Opening | Stage::Closing => self.clock.end(
                    self.stage
                        .layer(plan)
                        .map_or(0, |layer| variant(layer, setting.look).length()),
                ),
            };
            let Some(at) = at.filter(|&at| at <= limit) else {
                return;
            };
            self.enter(plan, self.stage.next(), at, setting);
        }
    }

    pub(super) fn switch(&mut self, plan: &BuildingPlan, now: u32, setting: Setting) {
        let Some(layer) = self.stage.layer(plan) else {
            return;
        };
        match layer.outage {
            Outage::Hold if setting.online => self.clock.resume(now),
            Outage::Hold => self.clock.hold(now),
            Outage::Remove | Outage::Replace if setting.grid => {
                if !setting.online {
                    self.clock = Clock::default();
                } else if self.clock.phase == Phase::Absent {
                    self.enter(plan, self.stage, now, setting);
                    // The weapon is checked after the supply on the same tick.
                    self.attached = now.saturating_sub(1);
                }
            }
            _ => {}
        }
    }

    pub(super) fn refit(&mut self, plan: &BuildingPlan, old: Look, now: u32, setting: Setting) {
        if let Some(layer) = self.stage.layer(plan) {
            self.clock.refit(layer, old, now, setting);
        }
    }
}

#[cfg(test)]
mod tests;
