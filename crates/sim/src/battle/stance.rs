//! Infantry deploy / brace stance: stash secondary weapon + ballistics and swap with primary.
//! Non-area DeployFire infantry (brace). Area-fire + RadLevel deployers share the same
//! toggle / leave / `is_deployed` entry points and pulse sites via the radiation field.
//! Parent owns `Agent::stance`, move-site `leave_stance`, and match/web wiring.
//! Successful swaps record the absolute battle tick so native render can age Deploy / Undeploy.

mod infantry;
pub use infantry::InfantryDeploy;

use alloc::boxed::Box;

use super::{Ballistics, Battle, KIND_INFANTRY, Order, UnitSpec, WeaponSpec, maneuvers::Maneuver};

/// A stance swap keeps its type. Conversion uses the outgoing type and
/// position, including when a yard packs up into a mobile unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeploymentChange {
    Stance(bool),
    Unfold,
    Pack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeploymentCue {
    pub tick: u32,
    pub id: u32,
    pub side: u8,
    pub x: i32,
    pub y: i32,
    pub source: u16,
    pub change: DeploymentChange,
}

impl Battle {
    pub(in crate::battle) fn record_deployment(&mut self, i: usize, change: DeploymentChange) {
        let Some(source) = self.agents[i].catalog_index else {
            return;
        };
        let u = self.units[i];
        self.deployment_cues.push(DeploymentCue {
            tick: self.tick,
            id: u.id,
            side: u.side,
            x: u.x,
            y: u.y,
            source,
            change,
        });
    }

    pub fn deployment_cues(&self) -> &[DeploymentCue] {
        &self.deployment_cues
    }

    pub fn clear_deployment_cues(&mut self) {
        self.deployment_cues.clear();
        self.settled_deployments = 0;
    }
}

/// Strongly typed infantry deploy / undeploy age for native render consumers.
///
/// `elapsed` is whole sim ticks since the last successful stance swap (0 on that tick).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InfantryStance {
    pub deployed: bool,
    pub elapsed: u32,
}

/// A self-targeted weapon keeps its slot while the infantryman holds
/// the deployed pose. Weapon cooldown does not control this mission.
#[derive(Clone, Debug)]
pub(super) struct AreaProfile {
    /// Some secondary weapons are callable only through the deploy command.
    pub(super) exclusive: Option<(WeaponSpec, Ballistics)>,
    delay: Option<u32>,
    pack_frames: u16,
    deployed: bool,
    switched_at: Option<u32>,
}

impl AreaProfile {
    pub(super) fn deadline(&self) -> Option<u32> {
        self.deployed
            .then_some(self.switched_at?.saturating_add(self.delay?))
    }
}

/// Stashed alternate weapon / ballistics for a deployable unit.
/// `deployed` is true while the alternate profile occupies the primary slots.
/// `switched_at` is the absolute [`Battle::tick`] of the last successful swap;
/// `None` until the first successful toggle / leave swap (configure starts empty).
#[derive(Clone, Debug)]
pub(super) struct Stance {
    weapon: WeaponSpec,
    ballistics: Ballistics,
    deployed: bool,
    /// Wait for a successful landing before enabling the ground weapon.
    landing: bool,
    switched_at: Option<u32>,
    animation: u64,
    infantry: Option<infantry::FootDeployment>,
}

impl super::Agent {
    /// The other stance contributes to the type's search radius, even
    /// though its weapon is unavailable for firing in the current stance.
    pub(super) fn stowed_weapon_range(&self) -> i32 {
        self.stance.as_deref().map_or(0, |s| s.weapon.range_256)
    }

    /// Boarding leaves a brace stance. Its alternate gun is still a valid
    /// transport slot even though it cannot fire while walking.
    pub(super) fn rider_secondary(&self) -> Option<(&WeaponSpec, &Ballistics)> {
        if let Some(stance) = self.stance.as_deref() {
            debug_assert!(!stance.deployed);
            return Some((&stance.weapon, &stance.ballistics));
        }
        Some((self.spec.as_ref()?.secondary.as_ref()?, &self.ballistics[1]))
    }

    /// Promotion must replace both profiles without exposing a brace-only
    /// weapon on foot or discarding it when the passenger disembarks.
    pub(super) fn equip_weapons(
        &mut self,
        primary: WeaponSpec,
        secondary: Option<WeaponSpec>,
        ballistics: [Ballistics; 2],
    ) -> bool {
        let Some(spec) = self.spec.as_mut() else {
            return false;
        };
        if let Some(stance) = self.stance.as_deref_mut() {
            if stance.deployed && stance.swaps_guns() {
                stance.weapon = primary;
                stance.ballistics = ballistics[0];
                if let Some(weapon) = secondary {
                    apply_primary(spec, weapon);
                    self.ballistics[0] = ballistics[1];
                }
            } else {
                apply_primary(spec, primary);
                self.ballistics[0] = ballistics[0];
                if let Some(weapon) = secondary {
                    stance.weapon = weapon;
                    stance.ballistics = ballistics[1];
                }
            }
        } else {
            apply_primary(spec, primary);
            spec.secondary = secondary;
            self.ballistics = ballistics;
        }
        self.burst = Default::default();
        true
    }
}

impl Battle {
    /// Enable brace capability after configure / ballistics / special.
    /// `enabled == true` takes `spec.secondary` and secondary ballistics as the
    /// undeployed stash (primary stays active). `enabled == false` leaves ordinary
    /// units unchanged. Rejects without partial writes.
    pub fn configure_stance(&mut self, id: u32, enabled: bool) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if !enabled {
            return true;
        }
        if self.units[i].kind != KIND_INFANTRY && !self.deploys_to_land(i) {
            return false;
        }
        let agent = &mut self.agents[i];
        let Some(spec) = agent.spec.as_mut() else {
            return false;
        };
        let Some(secondary) = spec.secondary.take() else {
            return false;
        };
        let stash_ballistics = agent.ballistics[1];
        agent.ballistics[1] = Ballistics::default();
        agent.stance = Some(Box::new(Stance {
            weapon: secondary,
            ballistics: stash_ballistics,
            deployed: false,
            landing: false,
            switched_at: None,
            animation: 0,
            infantry: None,
        }));
        true
    }

    /// Toggle deploy stance for a living player unit that is not mind-controlled.
    /// Brace: clears orders, cancels boarding / capture / maneuvers, keeps fire
    /// cooldown, swaps primary with the stashed profile. Area-fire rad deploy:
    /// same cancel path, then starts / stops radiation site pulses. Atomic on failure.
    pub fn toggle_stance(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id).filter(|&i| self.player_controls_at(i)) else {
            return false;
        };
        let sleeping = self.agents[i].sleeping;
        let changed = self.toggle_stance_at(self.units[i].side, i);
        // An accepted player deployment replaces a map Sleep mission.
        // Scripted stance changes keep their own mission scheduling.
        if changed && sleeping {
            self.scenario_wake(&[id]);
        }
        changed
    }

    /// Scenario / team-script toggle for the real owning `side`.
    /// Unlike a direct player order, a team Deploy does not clear the
    /// destination of infantry still on their way to the assembly cell.
    pub fn script_toggle_stance(&mut self, side: u8, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if matches!(self.agents[i].order, Order::Move { .. }) {
            return false;
        }
        self.toggle_stance_at(side, i)
    }

    pub fn configure_area_deploy(&mut self, id: u32, slot: Option<u8>) {
        if let Some(i) = self.index_of(id) {
            let slot = slot.filter(|s| *s < 2);
            if self.agents[i].area_slot != slot {
                self.agents[i].area_profile = None;
                self.agents[i].area_pending = false;
                self.agents[i].area_slot = slot;
            }
            if self.agents[i].area_slot.is_none() && self.agents[i].order == Order::AreaUnload {
                self.agents[i].order = Order::Idle;
            }
        }
    }

    pub fn configure_area_profile(
        &mut self,
        id: u32,
        delay: Option<u32>,
        pack_frames: u16,
        exclusive: Option<(WeaponSpec, Ballistics)>,
    ) {
        let Some(i) = self.index_of(id) else {
            return;
        };
        let a = &mut self.agents[i];
        let delay = delay.filter(|_| self.units[i].kind == KIND_INFANTRY);
        if a.area_slot.is_none() || (delay.is_none() && exclusive.is_none()) {
            a.area_profile = None;
            return;
        }
        if let Some(area) = a.area_profile.as_mut() {
            area.exclusive = exclusive;
            area.delay = delay;
            area.pack_frames = pack_frames;
            if delay.is_none() {
                area.deployed = false;
                area.switched_at = None;
            }
        } else {
            a.area_profile = Some(Box::new(AreaProfile {
                exclusive,
                delay,
                pack_frames,
                deployed: false,
                switched_at: None,
            }));
        }
    }

    pub(super) fn timed_area_deployed(&self, i: usize) -> bool {
        self.agents[i]
            .area_profile
            .as_ref()
            .is_some_and(|a| a.deployed)
    }

    /// Self-cell attacks use the body's FireUp stage. They do not wait for
    /// the whole deployment strip, nor do they release on the input frame.
    pub(super) fn area_winding_up(&self, i: usize) -> bool {
        let a = &self.agents[i];
        let (Some(profile), Some(slot)) = (a.area_profile.as_ref(), a.area_slot) else {
            return false;
        };
        let Some(start) = profile.switched_at.filter(|_| profile.deployed) else {
            return false;
        };
        let gun = profile
            .exclusive
            .as_ref()
            .map_or(&a.ballistics[usize::from(slot)], |(_, gun)| gun);
        self.tick.saturating_sub(start) < u32::from(gun.contact_fire_up)
    }

    pub(super) fn visit_timed_area(&mut self, i: usize) -> bool {
        self.agents[i]
            .area_profile
            .as_ref()
            .and_then(|area| area.deadline())
            .is_some_and(|end| self.tick >= end)
            && self.pack_timed_area(i)
    }

    /// A refused object approach replaces the self-cell mission. It cannot
    /// retain a destination while the infantryman holds ground. A stop or a
    /// ground click never enters this path.
    pub(super) fn pack_timed_area(&mut self, i: usize) -> bool {
        let agent = &mut self.agents[i];
        let Some(area) = agent.area_profile.as_mut().filter(|area| area.deployed) else {
            return false;
        };
        agent.area_pending = false;
        area.deployed = false;
        area.switched_at = Some(self.tick);
        self.record_deployment(i, DeploymentChange::Stance(false));
        true
    }

    fn area_ready(&self, side: u8, i: usize) -> bool {
        let u = self.units[i];
        let a = &self.agents[i];
        u.hp > 0
            && u.side == side
            && a.area_slot.is_some()
            && a.cooldown == 0
            && !a.area_pending
            && !self.timed_area_deployed(i)
            && a.order != Order::AreaUnload
            && !self.is_controlled(u.id)
            && !self.is_berserk(u.id)
            && !self.is_warped(u.id)
            && !self.factory_delivering(i)
    }

    /// Deployment holds a self-cell target. Once acquired, the weapon can
    /// rearm and fire between mission visits. On a shared turn the weapon
    /// takes its reload draw before the mission schedules its next visit.
    pub(super) fn visit_area_unload(&mut self, ui: usize) {
        if self.chrono_frozen(ui) || self.missed_contact_visit(self.units[ui].id) {
            return;
        }
        if self.agents[ui].cooldown == 0 {
            self.agents[ui].area_pending = true;
            self.visit_weapon_release(ui);
            self.agents[ui].area_pending = false;
        }
        if self.tick >= self.agents[ui].scan.visit {
            // DeployFire vehicles have a separate cadence from passenger unloading.
            const DEPLOY_FIRE_INTERVAL: u32 = 14;
            let interval = self.next_mission_interval(DEPLOY_FIRE_INTERVAL);
            self.agents[ui].scan.visit = self.tick.saturating_add(interval);
        }
    }

    /// Shared side-aware toggle: brace weapon swap or area-fire rad deploy.
    fn toggle_stance_at(&mut self, side: u8, i: usize) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let id = self.units[i].id;
        if self.leaving_producer(id) {
            return false;
        }
        // During freefall only an actual landing stance may be requested.
        if self.parachuting_at(i) && !self.toggle_stance_eligible_for(side, i) {
            return false;
        }
        // Area-fire radiation deployers share Deploy / DeploySelected entry points.
        if self.can_toggle_rad_deploy_for(side, i) {
            return self.toggle_rad_deploy_for(side, id);
        }
        let timed = self.agents[i]
            .area_profile
            .as_ref()
            .is_some_and(|p| p.delay.is_some());
        if !timed && self.area_ready(side, i) {
            if self.units[i].kind == super::KIND_TANK {
                self.assign_attack_order(i, Order::AreaUnload);
                self.agents[i].scan.visit = self.tick.saturating_add(1);
            } else {
                self.agents[i].area_pending = true;
            }
            return true;
        }
        let ready = |b: &Self, i| {
            if timed {
                b.area_ready(side, i)
            } else {
                b.toggle_stance_eligible_for(side, i)
            }
        };
        if !ready(self, i) {
            return false;
        }

        self.cancel_boarding(&[id]);
        self.cancel_capture(&[id]);
        self.cancel_garrison(&[id]);

        let Some(i) = self.index_of(id) else {
            return false;
        };
        if !ready(self, i) {
            return false;
        }

        self.agents[i].order = Order::Idle;
        self.agents[i].retaliate = false;
        self.agents[i].maneuver = Maneuver::None;
        if let Some(area) = self.agents[i].area_profile.as_mut() {
            area.deployed = true;
            area.switched_at = Some(self.tick);
            self.agents[i].firing_goal = None;
            self.agents[i].area_pending = true;
            self.record_deployment(i, DeploymentChange::Stance(true));
            return true;
        }
        if self.parachuting_at(i) {
            if let Some(stance) = self.agents[i].stance.as_mut() {
                // A repeated command replaces the pending mission. The weapon
                // and animation do not change until this passenger touches down.
                stance.landing = true;
                return true;
            }
            return false;
        }
        // A walking sentry accepts the change at its next footfall.
        // Until then its existing mission clock can still issue a route.
        if self.is_area_watch(i)
            && self.is_walking_infantry(i)
            && self.agents[i].move_cooldown != 0
            && self.foot_deployment(i).is_some()
        {
            self.agents[i].firing_goal = None;
            self.agents[i].scan.ordered();
            if let Some(stance) = self.agents[i].stance.as_mut() {
                stance.landing = true;
            }
            return true;
        }
        if self.deploys_to_land(i) {
            self.agents[i].ground_guard = None;
        } else if self.is_area_watch(i) {
            // An explicit change of stance replaces the sentry assignment.
            // Automatic bracing at a post does not pass through this command.
            self.leave_sentry_post(i);
        }
        if self.deploys_to_land(i)
            && self.agents[i].motion.air_height > 0
            && let Some(stance) = self.agents[i].stance.as_mut()
        {
            stance.landing = !stance.landing;
            return true;
        }
        // Fire cooldown is intentionally preserved across the swap.
        self.swap_stance_at(i);
        // A ground order is queued now and enters its mission on the next
        // simulation visit. Touchdown already runs inside that visit.
        if self.deploys_to_land(i)
            && let Some(stance) = self.agents[i].stance.as_mut()
        {
            stance.switched_at = Some(self.tick.saturating_add(1));
        }
        true
    }

    /// Whether unit `id` is currently braced or area-deployed.
    pub fn is_deployed(&self, id: u32) -> bool {
        self.is_rad_deployed_unit(id)
            || self
                .index_of(id)
                .is_some_and(|ui| self.deployed_stance_at(ui))
    }

    /// Same deployment state for callers already walking the current roster.
    pub fn is_deployed_at(&self, ui: usize) -> bool {
        self.units
            .get(ui)
            .is_some_and(|unit| self.is_rad_deployed_unit(unit.id) || self.deployed_stance_at(ui))
    }

    fn deployed_stance_at(&self, ui: usize) -> bool {
        self.timed_area_deployed(ui) || self.is_braced(ui) != self.changing_deployment(ui)
    }

    /// Landing animation direction and age on the simulation clock. The last
    /// cel can still be visible after the deployment mission has completed.
    pub(super) fn vehicle_stance(&self, i: usize) -> Option<(bool, u32)> {
        let stance = self.agents[i].stance.as_ref()?;
        let start = stance.switched_at?;
        if self.tick < start {
            // A queued toggle leaves the settled model on screen until its visit.
            if stance.deployed {
                return None;
            }
            let profile = self.jet_profile(i);
            let duration = u32::from(profile.deploy_frames) * u32::from(profile.deploy_frame_ticks);
            return Some((true, duration));
        }
        let age = if stance.animation == 0 {
            self.tick - start
        } else {
            self.impact_age(stance.animation)
                .unwrap_or(self.tick - start)
        };
        Some((stance.deployed, age))
    }

    pub(super) fn attach_deployment(&mut self, i: usize) {
        let Some(stance) = self.agents[i].stance.as_ref() else {
            return;
        };
        if stance.switched_at != Some(self.tick) {
            return;
        }
        let profile = self.jet_profile(i);
        // Reverse playback retires on reaching the start cel. The forward
        // animation retains its final cel for one full frame interval.
        let frames = profile
            .deploy_frames
            .saturating_sub(u16::from(!stance.deployed));
        let duration = u32::from(frames) * u32::from(profile.deploy_frame_ticks);
        if duration != 0 && (stance.animation == 0 || self.impact_age(stance.animation).is_none()) {
            let id = self.admit_animation(duration);
            self.agents[i].stance.as_mut().unwrap().animation = id;
        }
    }

    pub(super) fn detach_deployment(&mut self, i: usize) {
        if let Some(stance) = self.agents[i].stance.as_ref()
            && stance.animation != 0
        {
            self.detach_animation(stance.animation);
        }
    }

    /// A deployment mission first attaches the animation, then watches its
    /// stage. Packing hands off to takeoff one stage earlier than deploying.
    fn deployment_handoff(&self, ui: usize) -> Option<(bool, u32, u32)> {
        let stance = self.agents[ui].stance.as_ref()?;
        let elapsed = self.tick.saturating_sub(stance.switched_at?);
        if !self.deploys_to_land(ui) {
            return None;
        }
        let profile = self.jet_profile(ui);
        if profile.deploy_frames == 0 || profile.deploy_frame_ticks == 0 {
            return None;
        }
        let stage = profile
            .deploy_frames
            .saturating_sub(if stance.deployed { 1 } else { 2 });
        let ready = 1 + u32::from(stage) * u32::from(profile.deploy_frame_ticks);
        Some((stance.deployed, elapsed, ready))
    }

    pub(super) fn changing_deployment(&self, ui: usize) -> bool {
        self.deployment_handoff(ui)
            .is_some_and(|(_, elapsed, ready)| elapsed < ready)
    }

    pub(super) fn just_packed(&self, ui: usize) -> bool {
        self.deployment_handoff(ui)
            .is_some_and(|(deployed, elapsed, ready)| !deployed && elapsed == ready)
    }

    pub(super) fn just_deployed(&self, ui: usize) -> bool {
        self.deployment_handoff(ui)
            .is_some_and(|(deployed, elapsed, ready)| deployed && elapsed == ready)
    }

    pub(super) fn deployment_blocks_move(&self, ui: usize) -> bool {
        self.deployment_handoff(ui)
            .is_some_and(|(deployed, elapsed, ready)| deployed || elapsed < ready)
    }

    /// A player ground order cannot pack an infantry stance. Deployment starts
    /// locking at the stance change and releases as soon as packing starts.
    /// A pending landing, an instant area attack and a scripted route are distinct.
    pub fn infantry_holds_ground(&self, id: u32) -> bool {
        self.index_of(id)
            .is_some_and(|i| self.infantry_holds_ground_at(i))
    }

    pub(super) fn infantry_holds_ground_at(&self, i: usize) -> bool {
        let u = self.units[i];
        u.kind == KIND_INFANTRY
            && u.hp > 0
            && (self.is_braced(i) || self.timed_area_deployed(i) || self.is_rad_deployed_unit(u.id))
    }

    /// Living infantry with an active deployment or packing animation.
    /// Missing / dead / non-infantry / never swapped → `None`. Age is sim ticks
    /// since that last successful swap (0 on the swap tick); no wall clock.
    pub fn infantry_stance(&self, id: u32) -> Option<InfantryStance> {
        let i = self.index_of(id)?;
        let u = self.units[i];
        if u.hp <= 0 || u.kind != KIND_INFANTRY {
            return None;
        }
        if let Some(switched_at) = self.rad_deploy_switched_at(id) {
            return Some(InfantryStance {
                deployed: self.is_rad_deployed_unit(id),
                elapsed: self.tick.saturating_sub(switched_at),
            });
        }
        if let Some(area) = self.agents[i].area_profile.as_ref() {
            let elapsed = self.tick.saturating_sub(area.switched_at?);
            return (area.deployed || elapsed < u32::from(area.pack_frames)).then_some(
                InfantryStance {
                    deployed: area.deployed,
                    elapsed,
                },
            );
        }
        let stance = self.agents[i].stance.as_ref()?;
        let elapsed = self.tick.saturating_sub(stance.switched_at?);
        if !stance.deployed
            && stance
                .infantry
                .is_some_and(|foot| elapsed >= u32::from(foot.profile.pack_frames))
        {
            return None;
        }
        Some(InfantryStance {
            deployed: stance.deployed,
            elapsed,
        })
    }

    /// True when a living player unit can brace-toggle or rad-deploy-toggle.
    /// Used to classify DeploySelected toggle candidates from shared pre-exec state.
    pub fn can_toggle_stance(&self, id: u32) -> bool {
        match self.index_of(id) {
            Some(i) if self.player_controls_at(i) && !self.leaving_producer(id) => {
                let side = self.units[i].side;
                self.area_ready(side, i)
                    || self.can_toggle_rad_deploy_for(side, i)
                    || self.toggle_stance_eligible_for(side, i)
            }
            _ => false,
        }
    }

    /// Index-based brace check for move / order sites (rad deploy is separate).
    pub(super) fn is_braced(&self, ui: usize) -> bool {
        self.agents
            .get(ui)
            .and_then(|a| a.stance.as_ref())
            .is_some_and(|s| s.deployed)
    }

    /// Switch a braced / rad-deployed unit back (no order changes).
    pub(super) fn leave_stance(&mut self, ui: usize) {
        self.leave_rad_deploy(ui);
        self.cancel_deploy_landing(ui);
        if !self.is_braced(ui) {
            return;
        }
        self.swap_stance_at(ui);
    }

    /// Exact-side owner gates shared by player and script brace toggle paths.
    /// Roster presence (`index_of`) already excludes limbo passengers / crew.
    /// Allies must pass their own side; same-team peer sides are not owners.
    fn toggle_stance_eligible_for(&self, side: u8, i: usize) -> bool {
        let u = self.units[i];
        if u.hp <= 0 || u.side != side || self.changing_deployment(i) {
            return false;
        }
        if u.kind != KIND_INFANTRY
            && (!self.deploys_to_land(i)
                || (!self.landing_for_deploy(i) && !self.is_braced(i) && !self.loco_can_land(i)))
        {
            return false;
        }
        if self.agents[i].stance.is_none() {
            return false;
        }
        self.agents[i].spec.is_some()
    }

    pub(super) fn landing_for_deploy(&self, ui: usize) -> bool {
        self.agents[ui].stance.as_ref().is_some_and(|s| s.landing)
    }

    pub(super) fn cancel_deploy_landing(&mut self, ui: usize) {
        if let Some(stance) = self.agents[ui].stance.as_mut() {
            stance.landing = false;
            // Cancel the remaining route, not an already completed deployment.
            stance.clear_foot_approach();
        }
    }

    pub(super) fn finish_deploy_landing(&mut self, ui: usize) {
        if self.landing_for_deploy(ui) {
            self.cancel_deploy_landing(ui);
            self.swap_stance_at(ui);
        }
    }

    /// Swap primary weapon + primary ballistics with the stance stash; flip `deployed`.
    /// Records the current battle tick once so Deploy / Undeploy age resets here only
    /// (explicit toggle and move-site leave); repeated leave on an undeployed unit is a no-op.
    fn swap_stance_at(&mut self, i: usize) {
        let tick = self.tick;
        let agent = &mut self.agents[i];
        let Some(mut stance) = agent.stance.take() else {
            return;
        };
        let Some(spec) = agent.spec.as_mut() else {
            agent.stance = Some(stance);
            return;
        };
        if stance.swaps_guns() {
            let current = primary_as_weapon(spec);
            apply_primary(spec, stance.weapon);
            stance.weapon = current;
            core::mem::swap(&mut agent.ballistics[0], &mut stance.ballistics);
        }
        if stance.infantry.is_some() {
            agent.scan.firing_at_id = 0;
            agent.scan.fire_at = 0;
            agent.scan.discharge_slot = None;
        }
        stance.clear_foot_approach();
        stance.deployed = !stance.deployed;
        stance.switched_at = Some(tick);
        // Stance change cancels a committed burst; fire cooldown stays (caller / toggle).
        agent.burst = Default::default();
        let deployed = stance.deployed;
        agent.stance = Some(stance);
        self.record_deployment(i, DeploymentChange::Stance(deployed));
    }
}

fn primary_as_weapon(spec: &UnitSpec) -> WeaponSpec {
    WeaponSpec {
        targets: spec.targets,
        range_256: spec.range_256,
        damage: spec.damage,
        rof: spec.rof,
        verses: spec.verses,
    }
}

fn apply_primary(spec: &mut UnitSpec, w: WeaponSpec) {
    spec.targets = w.targets;
    spec.range_256 = w.range_256;
    spec.damage = w.damage;
    spec.rof = w.rof;
    spec.verses = w.verses;
}

#[cfg(test)]
mod tests;
