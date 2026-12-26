//! Staged continuous-fire (gattling / spin) for [`Battle`].
//! Parent owns `Agent::spin`, tick order (`tick_bursts` then `tick_spin`), and wiring.
//! Progress accumulates while aimed at a valid in-range target (including ROF cooldown);
//! otherwise it decays. Stage swaps replace active primary/secondary + ballistics only.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{Ballistics, Battle, Order, SIDE_ALLY, SIDE_PLAYER, WeaponSpec, chebyshev};

/// Bound spin profile and live progress for one agent.
#[derive(Clone, Debug)]
pub(super) struct Spin {
    profile: SpinProfile,
    elite: Vec<SpinStage>,
    promoted: bool,
    audible: bool,
    rotor_frame: u32,
    /// Zero-based active stage index.
    stage: u8,
    /// Accumulated spin ticks. The cap is tested before each addition.
    progress: u32,
}

impl Spin {
    pub(super) fn firing_pair(&self) -> (u8, bool) {
        (self.stage, self.promoted)
    }
}

/// Immutable stage ladder + rate pair bound via [`Battle::configure_spin`].
#[derive(Clone, Debug)]
pub struct SpinProfile {
    pub stages: Vec<SpinStage>,
    pub up: u16,
    pub down: u16,
}

/// One spin stage: progress threshold to enter the next stage, plus weapon pair.
#[derive(Clone, Debug)]
pub struct SpinStage {
    pub threshold: u32,
    pub weapons: [WeaponSpec; 2],
    pub ballistics: [Ballistics; 2],
}

impl Battle {
    /// Bind a spin ladder on a living unit that already has a weapon spec.
    /// Rejects invalid profiles without mutating. Applies stage 0 weapons/ballistics;
    /// does not change HP, id, side, or fire cooldown.
    pub fn configure_spin(&mut self, id: u32, profile: SpinProfile) -> bool {
        self.configure_spin_with_elite(id, profile, Vec::new())
    }

    pub fn configure_spin_with_elite(
        &mut self,
        id: u32,
        profile: SpinProfile,
        elite: Vec<SpinStage>,
    ) -> bool {
        if !profile_ok(&profile) || (!elite.is_empty() && elite.len() != profile.stages.len()) {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if self.agents[i].spec.is_none() {
            return false;
        }
        apply_stage(&mut self.agents[i], &profile.stages[0]);
        self.agents[i].spin = Some(Box::new(Spin {
            profile,
            elite,
            promoted: false,
            audible: false,
            rotor_frame: 0,
            stage: 0,
            progress: 0,
        }));
        true
    }

    /// Advance spin progress / stage for every living spun unit.
    /// No heap allocation: only updates existing `Agent::spin` boxes.
    pub(super) fn tick_spin(&mut self) {
        self.advance_spin_in(0..self.units.len());
    }

    pub(super) fn advance_spin_in(&mut self, actors: core::ops::Range<usize>) {
        for ui in actors {
            if self.agents[ui].spin.is_none() || self.agents[ui].scan.visited_release {
                continue;
            }
            if self.units[ui].hp <= 0 {
                continue;
            }
            let tracking = self.spin_tracking(ui);
            let elite = self
                .abilities
                .rows
                .get(ui)
                .is_some_and(|r| r.veteran.is_elite());
            let agent = &mut self.agents[ui];
            let spin = agent.spin.as_mut().unwrap();
            let ladder = if elite && !spin.elite.is_empty() {
                &spin.elite
            } else {
                &spin.profile.stages
            };
            let before = spin.progress;
            let old = usize::from(spin.stage);
            if tracking {
                // Admission uses the value at entry. A single update can switch
                // at most one pair, even when the rate crosses two thresholds.
                if before < ladder.last().unwrap().threshold {
                    spin.progress = before.saturating_add(u32::from(spin.profile.up));
                }
                if old + 1 < ladder.len() && before >= ladder[old].threshold {
                    spin.stage += 1;
                }
            } else {
                spin.progress = if spin.profile.down == 0 {
                    0
                } else {
                    before.saturating_sub(u32::from(spin.profile.down))
                };
                if old > 0 && spin.progress < ladder[old - 1].threshold {
                    spin.stage -= 1;
                }
            }
            if spin.progress != 0 {
                spin.rotor_frame = spin.rotor_frame.wrapping_add(1);
            }
            let changed = old != usize::from(spin.stage) || elite != spin.promoted;
            let notify = spin.audible != tracking || (tracking && changed);
            spin.audible = tracking;
            spin.promoted = elite;
            let stage = spin.stage;
            if changed {
                let next = ladder[usize::from(stage)].clone();
                apply_stage(agent, &next);
            }
            if notify {
                self.emit_visual(
                    ui,
                    super::CombatVisualKind::RotaryReport {
                        stage: tracking.then_some(stage),
                        elite,
                    },
                );
            }
        }
    }

    /// Zero-based spin stage for a living spun unit; `None` if missing / unbound.
    pub fn spin_stage(&self, id: u32) -> Option<u8> {
        let i = self.index_of(id)?;
        self.agents.get(i)?.spin.as_ref().map(|s| s.stage)
    }

    /// Voxel barrel phase follows paid spin ticks, including coast-down.
    pub fn rotary_frame_at(&self, index: usize) -> Option<u32> {
        Some(self.agents.get(index)?.spin.as_ref()?.rotor_frame)
    }

    /// Aimed Attack/Guard on a living, engageable, in-range target (cooldown ignored).
    fn spin_tracking(&self, ui: usize) -> bool {
        if ui >= self.units.len() || ui >= self.agents.len() {
            return false;
        }
        if self.units[ui].hp <= 0 {
            return false;
        }
        // Warped-out / temporal victims do not keep spinning up.
        if self.is_warped(self.units[ui].id)
            || self.grip_blocks_action(ui)
            || !self.weapon_powered(ui)
        {
            return false;
        }
        let target = match self.agents[ui].order {
            Order::AttackGround { x, y, .. } => return self.in_ground_range(ui, x, y),
            Order::Attack { target } | Order::Guard { target } => target,
            _ => return false,
        };
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if self.units[ti].hp <= 0 {
            return false;
        }
        let as_side = self.units[ui].side;
        let ts = self.units[ti].side;
        if self.skirmish_configured() {
            if !self.hostile(as_side, ts) && !self.directed_fire(ui, ti) {
                return false;
            }
        } else if ts == as_side || (as_side == SIDE_PLAYER && ts == SIDE_ALLY) {
            return false;
        }
        if !self.can_engage_target(ui, ti) {
            return false;
        }
        let dist = chebyshev(
            self.units[ui].x,
            self.units[ui].y,
            self.units[ti].x,
            self.units[ti].y,
        );
        self.in_attack_range(ui, ti, dist)
    }
}

fn profile_ok(profile: &SpinProfile) -> bool {
    let n = profile.stages.len();
    if !(2..=usize::from(u8::MAX)).contains(&n) {
        return false;
    }
    for i in 1..n {
        if profile.stages[i].threshold <= profile.stages[i - 1].threshold {
            return false;
        }
    }
    true
}

/// Replace active primary + secondary weapon specs and both ballistic slots.
/// Leaves HP, identity, orders, and fire cooldown untouched.
fn apply_stage(agent: &mut super::Agent, stage: &SpinStage) {
    let Some(spec) = agent.spec.as_mut() else {
        return;
    };
    let primary = stage.weapons[0];
    spec.targets = primary.targets;
    spec.range_256 = primary.range_256;
    spec.damage = primary.damage;
    spec.rof = primary.rof;
    spec.verses = primary.verses;
    spec.secondary = Some(stage.weapons[1]);
    agent.ballistics = stage.ballistics;
}

#[cfg(test)]
mod tests;
