use super::{Battle, KIND_INFANTRY, Maneuver, Order, Stance};

/// Direct-fire deployment. Action durations are measured in simulation ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InfantryDeploy {
    pub weapon: u8,
    pub undeploy_delay: i32,
    pub immune_to_radiation: bool,
    pub deploy_frames: u16,
    pub pack_frames: u16,
    pub fire_frames: u16,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FootDeployment {
    pub(super) profile: InfantryDeploy,
    guard_since: Option<u32>,
    post: Option<(i32, i32)>,
    /// A renewed approach can overlap the deployment until the next footfall.
    continuing: bool,
}

impl Stance {
    pub(super) fn clear_foot_approach(&mut self) {
        if let Some(foot) = self.infantry.as_mut() {
            foot.continuing = false;
        }
    }

    pub(super) fn swaps_guns(&self) -> bool {
        self.infantry.is_none_or(|foot| foot.profile.weapon == 1)
    }
}

impl Battle {
    pub fn configure_infantry_deploy(&mut self, id: u32, profile: InfantryDeploy) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].kind != KIND_INFANTRY || self.units[i].hp <= 0 || profile.weapon > 1 {
            return false;
        }
        let Some(stance) = self.agents[i].stance.as_deref_mut() else {
            return false;
        };
        if stance.deployed {
            return false;
        }
        stance.infantry = Some(FootDeployment {
            profile,
            guard_since: Some(self.tick),
            post: None,
            continuing: false,
        });
        true
    }

    pub fn set_infantry_guard_ticks(&mut self, guard: u32, area: u32, sticky: u32, search: u16) {
        self.infantry_guard_ticks = Some(guard);
        self.area_guard_ticks = area;
        self.sticky_ticks = sticky;
        self.area_search_ticks = search;
    }

    pub fn set_default_auto_deploy_delay(&mut self, ticks: u32) {
        self.auto_deploy_delay.fill(ticks);
    }

    pub fn set_auto_deploy_delay(&mut self, side: u8, ticks: u32) {
        if let Some(value) = self.auto_deploy_delay.get_mut(usize::from(side)) {
            *value = ticks;
        }
    }

    pub(in crate::battle) fn stance_weapon_source(&self, i: usize, slot: u8) -> u8 {
        if self.agents[i]
            .stance
            .as_deref()
            .is_some_and(|s| s.deployed && s.swaps_guns())
        {
            1
        } else {
            slot
        }
    }

    pub(in crate::battle) fn foot_deployment(&self, i: usize) -> Option<InfantryDeploy> {
        Some(self.agents[i].stance.as_ref()?.infantry?.profile)
    }

    pub(in crate::battle) fn continuing_foot_approach(&self, i: usize) -> bool {
        self.agents[i]
            .stance
            .as_ref()
            .and_then(|s| s.infantry)
            .is_some_and(|foot| foot.continuing)
    }

    pub(in crate::battle) fn transitioning_on_foot(&self, i: usize) -> bool {
        let Some(s) = self.agents[i].stance.as_deref() else {
            return false;
        };
        let (Some(start), Some(foot)) = (s.switched_at, s.infantry) else {
            return false;
        };
        let span = if s.deployed {
            foot.profile.deploy_frames
        } else {
            foot.profile.pack_frames
        };
        self.tick.saturating_sub(start) < u32::from(span)
    }

    pub(in crate::battle) fn can_pack_for_mission(&self, i: usize) -> bool {
        self.foot_deployment(i)
            .is_some_and(|p| p.undeploy_delay < 0)
            && !self.person_controlled(i)
    }

    pub(in crate::battle) fn set_sentry_post(&mut self, i: usize, post: Option<(i32, i32)>) {
        let Some(foot) = self.agents[i]
            .stance
            .as_mut()
            .and_then(|s| s.infantry.as_mut())
        else {
            return;
        };
        foot.guard_since = Some(self.tick);
        foot.post = post;
    }

    /// Contacts are part of Guard. A route or assigned attack ends that mission.
    pub(in crate::battle) fn visit_foot_deployment(&mut self, i: usize) -> bool {
        let Some(profile) = self.foot_deployment(i) else {
            return false;
        };
        if self.continuing_foot_approach(i)
            && self.agents[i].move_cooldown == 0
            && (self.agents[i].motion.walk_arrival == self.tick
                || !matches!(self.agents[i].order, Order::Move { .. }))
        {
            self.leave_stance(i);
        }
        if self.landing_for_deploy(i)
            && self.is_walking_infantry(i)
            && !self.parachuting_at(i)
            && self.agents[i].move_cooldown == 0
        {
            self.cancel_deploy_landing(i);
            if self.is_area_watch(i) {
                self.leave_sentry_post(i);
                let a = &mut self.agents[i];
                // A route reissued during the stride survives the mission
                // change. The unit continues to it on foot under local Guard.
                let approach = a.firing_goal.take();
                a.order = match approach {
                    Some((x, y)) => Order::Move {
                        x: i32::from(x),
                        y: i32::from(y),
                    },
                    None => Order::Idle,
                };
                self.swap_stance_at(i);
                if let Some(foot) = self.agents[i]
                    .stance
                    .as_mut()
                    .and_then(|s| s.infantry.as_mut())
                {
                    foot.continuing = approach.is_some();
                }
                return true;
            }
        }
        let a = &self.agents[i];
        // Sentries act for any owner without human command, including
        // allied and passive houses that have no computer commander.
        let autonomous = !self.person_controlled(i);
        let guarding = autonomous
            && !a.hunting
            && !a.sleeping
            && !a.worker
            && !self.guard_unavailable(i)
            && matches!(a.order, Order::Idle | Order::Guard { .. })
            && matches!(a.maneuver, Maneuver::None | Maneuver::Hold);
        let needs_guard = guarding && a.ground_guard.is_none();
        let moving = (matches!(a.order, Order::Move { .. }) && a.maneuver != Maneuver::GuardMove)
            || (a.hunting && a.order == Order::Idle);
        if moving {
            self.leave_sentry_post(i);
        }
        let Some(foot) = self.agents[i]
            .stance
            .as_mut()
            .and_then(|s| s.infantry.as_mut())
        else {
            return false;
        };
        if !guarding {
            foot.guard_since = None;
        } else if foot.guard_since.is_none() {
            foot.guard_since = Some(self.tick);
            self.agents[i].scan.visit = self.tick;
        }
        if needs_guard && let Some(rate) = self.infantry_guard_ticks {
            self.scenario_ground_guard(self.units[i].id, rate);
        }
        if self.transitioning_on_foot(i) {
            return true;
        }
        if guarding
            && self.agents[i].ground_guard.is_some()
            && self.tick >= self.agents[i].scan.visit
            && let Some(ready) = self.sentry_deploy(i)
        {
            self.agents[i].scan.visit = ready;
            return self.tick < ready;
        }
        if autonomous && moving && profile.undeploy_delay < 0 && self.is_braced(i) {
            self.leave_stance(i);
            return self.transitioning_on_foot(i);
        }
        false
    }

    /// Called only when the sentry mission is due. The switch retains the target,
    /// including one already acquired with the standing weapon.
    fn sentry_deploy(&mut self, i: usize) -> Option<u32> {
        let a = &self.agents[i];
        let stance = a.stance.as_ref()?;
        let foot = stance.infantry?;
        let delay = *self
            .auto_deploy_delay
            .get(usize::from(self.units[i].side))?;
        if stance.deployed
            || foot.profile.immune_to_radiation
            || foot.profile.undeploy_delay >= 0
            || self.tick.saturating_sub(foot.guard_since?) <= delay
            || foot
                .post
                .is_some_and(|cell| cell != (self.units[i].x, self.units[i].y))
            || a.move_cooldown != 0
            || a.motion.walk_arrival == self.tick
            || a.motion.bridge_fall != 0
            || a.motion.posture.panicked()
            || a.motion.air_height != 0
            || self.factory_delivering(i)
            || self.grip_blocks_action(i)
            || self.chrono_frozen(i)
            || self.is_berserk(self.units[i].id)
            || self.is_controlled(self.units[i].id)
        {
            return None;
        }
        self.swap_stance_at(i);
        Some(
            self.tick
                .saturating_add(u32::from(foot.profile.deploy_frames)),
        )
    }
}
