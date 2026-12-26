//! Infantry deploy / brace stance: stash secondary weapon + ballistics and swap with primary.
//! Non-area DeployFire infantry (brace). Area-fire + RadLevel deployers share the same
//! toggle / leave / `is_deployed` entry points and pulse sites via the radiation field.
//! Parent owns `Agent::stance`, move-site `leave_stance`, and match/web wiring.
//! Successful swaps record the absolute battle tick so native render can age Deploy / Undeploy.

mod infantry;
pub use infantry::InfantryDeploy;

use alloc::boxed::Box;

use super::{
    Ballistics, Battle, KIND_INFANTRY, Order, SIDE_PLAYER, UnitSpec, WeaponSpec,
    maneuvers::Maneuver,
};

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
        self.toggle_stance_for(SIDE_PLAYER, id)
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
        self.toggle_stance_for(side, id)
    }

    pub fn configure_area_deploy(&mut self, id: u32, slot: Option<u8>) {
        if let Some(i) = self.index_of(id) {
            self.agents[i].area_slot = slot.filter(|s| *s < 2);
            self.agents[i].area_pending = false;
            if self.agents[i].area_slot.is_none() && self.agents[i].order == Order::AreaUnload {
                self.agents[i].order = Order::Idle;
            }
        }
    }

    fn area_ready(&self, side: u8, i: usize) -> bool {
        let u = self.units[i];
        let a = &self.agents[i];
        u.hp > 0
            && u.side == side
            && a.area_slot.is_some()
            && a.cooldown == 0
            && !a.area_pending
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
    fn toggle_stance_for(&mut self, side: u8, id: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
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
        if self.area_ready(side, i) {
            if self.units[i].kind == super::KIND_TANK {
                self.assign_attack_order(i, Order::AreaUnload);
                self.agents[i].scan.visit = self.tick.saturating_add(1);
            } else {
                self.agents[i].area_pending = true;
            }
            return true;
        }
        if !self.toggle_stance_eligible_for(side, i) {
            return false;
        }

        self.cancel_boarding(&[id]);
        self.cancel_capture(&[id]);
        self.cancel_garrison(&[id]);

        let Some(i) = self.index_of(id) else {
            return false;
        };
        if !self.toggle_stance_eligible_for(side, i) {
            return false;
        }

        self.agents[i].order = Order::Idle;
        self.agents[i].retaliate = false;
        self.agents[i].maneuver = Maneuver::None;
        if self.parachuting_at(i) {
            if let Some(stance) = self.agents[i].stance.as_mut() {
                // A repeated command replaces the pending mission. The weapon
                // and animation do not change until this passenger touches down.
                stance.landing = true;
                return true;
            }
            return false;
        }
        if self.deploys_to_land(i) {
            self.agents[i].ground_guard = None;
        }
        if self.deploys_to_land(i) && self.agents[i].motion.air_height > 0 {
            if let Some(stance) = self.agents[i].stance.as_mut() {
                stance.landing = !stance.landing;
                return true;
            }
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

    /// Whether unit `id` is currently braced or radiation-deployed.
    pub fn is_deployed(&self, id: u32) -> bool {
        if self.is_rad_deployed_unit(id) {
            return true;
        }
        match self.index_of(id) {
            Some(ui) => self.is_braced(ui) != self.changing_deployment(ui),
            None => false,
        }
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

    /// Living infantry that has successfully swapped stance / rad-deployed at least once.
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
            Some(i) if !self.leaving_producer(id) => {
                self.area_ready(SIDE_PLAYER, i)
                    || self.can_toggle_rad_deploy_for(SIDE_PLAYER, i)
                    || self.toggle_stance_eligible_for(SIDE_PLAYER, i)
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
        if self.is_controlled(u.id) {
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
mod tests {
    use super::super::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, SIDE_ALLY, SIDE_ENEMY, SIDE_PLAYER, Special,
        TARGETS_GROUND, Unit, UnitSpec, WeaponSpec, default_hp, maneuvers::Maneuver,
    };
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn dual_infantry() -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 3 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 25,
                rof: 14,
                verses: [1000; 11],
            }),
        }
    }

    fn primary_ballistics() -> Ballistics {
        Ballistics {
            style: 0,
            speed_256: 0,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim: *b"PRIMARY\0\0\0\0\0\0\0\0\0",
            ..Default::default()
        }
    }

    fn secondary_ballistics() -> Ballistics {
        Ballistics {
            style: 1,
            speed_256: 256,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim: *b"SECOND\0\0\0\0\0\0\0\0\0\0",
            ..Default::default()
        }
    }

    fn ready_brace(b: &mut Battle, id: u32) {
        assert!(b.configure(id, dual_infantry()));
        assert!(b.configure_ballistics(id, primary_ballistics(), secondary_ballistics()));
        assert!(b.configure_stance(id, true));
    }

    fn foot_profile() -> InfantryDeploy {
        InfantryDeploy {
            weapon: 1,
            undeploy_delay: -1,
            immune_to_radiation: false,
            deploy_frames: 4,
            pack_frames: 2,
            fire_frames: 6,
        }
    }

    fn sentry_battle(distance: i32, profile: InfantryDeploy, computer: bool) -> Battle {
        let mut b = Battle::new(
            24,
            5,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 1 + distance, 1),
            ],
            open_map(24, 5),
        );
        assert!(b.set_skirmish_seats([(SIDE_PLAYER, 1, false), (SIDE_ENEMY, 2, computer)]));
        b.set_base_ai(true);
        b.set_passive_search(27, None);
        b.set_infantry_guard_ticks(8, 15, 5, 36);
        b.set_default_auto_deploy_delay(0);
        b.agents[1].sleeping = true;
        assert!(b.configure(1, dual_infantry()));
        let mut gun = primary_ballistics();
        gun.infantry_discharge = [2, 3];
        assert!(b.configure_ballistics(1, gun, gun));
        assert!(b.configure_stance(1, true));
        assert!(b.configure_infantry_deploy(1, profile));
        b
    }

    #[test]
    fn sentry_deploys_without_contact_and_acquires_with_the_braced_gun() {
        let mut b = sentry_battle(4, foot_profile(), true);
        let hp = b.units[1].hp;
        b.tick();
        assert!(b.is_deployed(1));
        assert_eq!(b.agents[0].order, Order::Idle);
        assert_eq!(b.agents[0].scan.visit, 5);
        for _ in 2..=6 {
            b.tick();
            assert!(b.shots().is_empty());
        }
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        b.tick();
        assert_eq!((b.shots()[0].slot, b.units[1].hp), (1, hp - 25));
        assert_eq!(b.agents[0].spec.as_ref().unwrap().damage, 25);
    }

    #[test]
    fn sentry_delay_is_strict_and_independent_of_a_held_contact() {
        let mut b = sentry_battle(3, foot_profile(), true);
        b.set_auto_deploy_delay(SIDE_ENEMY, 1);
        b.tick();
        assert!(!b.is_deployed(1));
        let next = b.agents[0].scan.visit;
        assert!((9..=11).contains(&next));
        b.agents[0].order = Order::Guard { target: 2 };
        while b.tick < next - 1 {
            b.tick();
            assert!(!b.is_deployed(1));
        }
        b.tick();
        assert!(b.is_deployed(1));
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
    }

    #[test]
    fn assigned_attacks_sleep_and_remote_players_do_not_auto_deploy() {
        for case in 0..6 {
            let mut profile = foot_profile();
            if case == 3 {
                profile.immune_to_radiation = true;
            }
            if case == 4 {
                profile.undeploy_delay = 0;
            }
            let mut b = sentry_battle(2, profile, case != 2);
            match case {
                0 => b.agents[0].order = Order::Attack { target: 2 },
                1 => b.agents[0].sleeping = true,
                5 => b.agents[0].hunting = true,
                _ => {}
            }
            for _ in 0..20 {
                b.tick();
                assert!(!b.is_deployed(1), "case {case}");
            }
        }
    }

    #[test]
    fn an_assault_can_recruit_a_sentry_and_pack_before_the_first_stride() {
        let mut b = sentry_battle(20, foot_profile(), true);
        b.tick();
        assert!(b.is_deployed(1));
        assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[1], 1, 1), 0);
        assert!(b.is_deployed(1));
        assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[1], 5, 1), 1);
        assert!(!b.is_deployed(1));
        b.tick();
        assert_eq!(b.units[0].x, 1);
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 1
            })
        );
        for _ in 0..100 {
            b.tick();
            if b.is_deployed(1) {
                break;
            }
        }
        assert_eq!((b.units[0].x, b.units[0].y), (5, 1));
        assert!(b.is_deployed(1));
    }

    #[test]
    fn primary_deploy_keeps_its_profile_across_rank_and_stance_changes() {
        let mut b = sentry_battle(
            2,
            InfantryDeploy {
                weapon: 0,
                ..foot_profile()
            },
            true,
        );
        b.tick();
        assert_eq!(b.agents[0].spec.as_ref().unwrap().damage, 10);
        let spec = dual_infantry();
        let mut gun = primary_as_weapon(&spec);
        gun.damage = 16;
        assert!(b.agents[0].equip_weapons(gun, spec.secondary, [primary_ballistics(); 2]));
        assert_eq!(b.stance_weapon_source(0, 0), 0);
        assert_eq!(b.agents[0].spec.as_ref().unwrap().damage, 16);
        b.leave_stance(0);
        assert_eq!(b.agents[0].spec.as_ref().unwrap().damage, 16);
        assert_eq!(b.agents[0].rider_secondary().unwrap().0.damage, 25);
    }

    #[test]
    fn area_watch_visits_and_searches_use_distinct_deadlines() {
        let mut b = sentry_battle(4, foot_profile(), true);
        b.set_auto_deploy_delay(SIDE_ENEMY, 10);
        b.scenario_area_guard(1);
        let mut expected = b.scenario_rng.clone();
        let first = 1 + 15 + expected.range(1..=5);
        b.tick();
        assert_eq!(b.agents[0].scan.visit, first);
        while b.tick < first {
            b.tick();
        }
        assert!(b.is_deployed(1));
        assert_eq!(b.agents[0].scan.visit, first + 4);
        for _ in 0..4 {
            b.tick();
        }
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        assert!((first + 19..=first + 21).contains(&b.agents[0].scan.visit));
    }

    #[test]
    fn explicit_attack_keeps_a_valid_braced_gun_but_packs_to_close_distance() {
        let mut b = sentry_battle(4, foot_profile(), true);
        for _ in 0..6 {
            b.tick();
        }
        b.ai_team_attack(SIDE_ENEMY, &[1], 2);
        b.tick();
        assert!(b.is_deployed(1));
        b.units[1].x = 13;
        b.tick();
        assert!(!b.is_deployed(1));
        assert_eq!(b.agents[0].order, Order::Attack { target: 2 });
    }

    #[test]
    fn passive_search_can_expire_inside_a_deploy_action() {
        let mut b = sentry_battle(
            4,
            InfantryDeploy {
                deploy_frames: 60,
                ..foot_profile()
            },
            true,
        );
        for _ in 0..45 {
            b.tick();
        }
        assert_eq!(b.agents[0].order, Order::Idle);
        b.tick();
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        assert_eq!(b.agents[0].scan.visit, 61);
        b.tick();
        b.tick();
        assert_eq!(b.shots()[0].slot, 1);
        assert!(b.transitioning_on_foot(0));
    }

    fn landed_profile() -> crate::battle::JumpjetProfile {
        crate::battle::JumpjetProfile {
            height: 500,
            climb: 10,
            speed: 30,
            crash: None,
            acceleration: 2,
            turn_rate: 4,
            guard_ticks: 26,
            ground_fire_up: 0,
            fire_frames: 0,
            hover_frames: 0,
            hover_attack: true,
            balloon_hover: false,
            deploy_to_land: true,
            deploy_frames: 11,
            deploy_frame_ticks: 9,
            walk_rate: 1,
            idle_rate: 0,
        }
    }

    #[test]
    fn deployed_gun_resumes_search_before_reloading_an_ordered_shot() {
        let mut b = Battle::new(
            10,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 4, 3),
                u(2, SIDE_ENEMY, KIND_TANK, 8, 3),
            ],
            open_map(10, 7),
        );
        b.set_campaign(true);
        b.seed_scenario(3);
        b.set_passive_search(27, None);
        b.agents[1].sleeping = true;
        assert!(b.configure_jumpjet(1, landed_profile()));
        ready_brace(&mut b, 1);
        b.scenario_jumpjet_guard(1);
        let mut expected = b.scenario_rng.clone();
        let first = 1 + 26 + expected.range(0..=2);
        b.tick();
        assert_eq!(b.agents[0].scan.visit, first);
        while b.tick < 31 {
            b.tick();
        }
        assert_eq!(b.agents[0].scan.visit, first + 26 + expected.range(0..=2));
        assert!(b.toggle_stance(1));
        while b.tick < 122 {
            if b.tick == 63 {
                b.attack(&[1], 2);
            }
            b.tick();
            assert!(b.shots().is_empty());
        }
        assert_eq!(b.agents[0].order, Order::Attack { target: 2 });
        assert_eq!(b.scenario_rng, expected);
        expected.range(0..=2);
        let reload = 14 + expected.range(0..=2) as u16;
        b.tick();
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        assert_eq!(b.shots()[0].tick, 123);
        assert_eq!(b.agents[0].cooldown, reload);
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn landed_deployment_locks_orders_then_hands_off_before_the_last_cel_expires() {
        let mut b = Battle::new(
            9,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 4, 3),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            ],
            open_map(9, 7),
        );
        b.set_campaign(true);
        assert!(b.configure_jumpjet(1, landed_profile()));
        ready_brace(&mut b, 1);
        ready_brace(&mut b, 2);
        assert_eq!(b.rotor_pose(1), Some((0, None)));
        assert!(b.toggle_stance(2));
        assert_eq!(b.rotor_pose(2), None);
        assert!(b.toggle_stance(1));
        assert_eq!(b.rotor_pose(1), Some((0, None)));
        for _ in 0..91 {
            b.tick();
            assert!(!b.is_deployed(1));
            assert!(!b.can_toggle_stance(1));
            assert_eq!(b.air_height(1), 0);
        }
        b.tick();
        assert!(b.is_deployed(1));
        assert_eq!(b.rotor_pose(1), Some((0, Some((true, 91)))));
        b.move_to(&[1], 7, 3);
        assert!(b.is_deployed(1));
        assert_eq!(b.agents[0].order, Order::Idle);
        assert!(b.toggle_stance(1));
        for _ in 0..82 {
            b.tick();
            assert!(b.is_deployed(1));
            assert_eq!(b.air_height(1), 0);
        }
        b.tick();
        assert!(!b.is_deployed(1));
        assert_eq!(b.rotor_pose(1), Some((1, Some((false, 82)))));
        assert!(b.just_packed(0));
        assert_eq!(b.air_height(1), 0);
        b.tick();
        assert!(!b.just_packed(0));
        assert_eq!(b.air_height(1), 10);
        assert_eq!(b.rotor_pose(1), Some((2, Some((false, 83)))));
        b.units[0].hp = 0;
        assert_eq!(b.rotor_pose(1), None);
    }

    fn primary_damage(b: &Battle, id: u32) -> i32 {
        let i = b.index_of(id).unwrap();
        b.agents[i].spec.as_ref().unwrap().damage
    }

    fn primary_anim_prefix(b: &Battle, id: u32) -> [u8; 7] {
        let i = b.index_of(id).unwrap();
        let anim = b.agents[i].ballistics[0].anim;
        [
            anim[0], anim[1], anim[2], anim[3], anim[4], anim[5], anim[6],
        ]
    }

    fn falling_infantry() -> Battle {
        let mut b = Battle::new(
            16,
            12,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)],
            open_map(16, 12),
        );
        b.set_campaign(true);
        let mut reports = b.board_airlift(1);
        assert!(
            b.release_paratrooper(
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
                crate::battle::MOBILITY_LAND,
                4,
                450,
                false,
                &mut reports,
            )
            .is_some()
        );
        ready_brace(&mut b, 2);
        b
    }

    #[test]
    fn falling_move_has_feedback_but_only_steps_after_touchdown() {
        let mut b = falling_infantry();
        assert_eq!(b.order_move(&[2], 9, 4, false), 1);
        for height in [240, 1] {
            assert!(b.advance_paratrooper(2, height));
            b.tick();
            assert_eq!((b.units[1].x, b.units[1].y), (3, 4));
            assert!(b.player_order_target(2).is_some());
        }
        assert!(!b.advance_paratrooper(2, 0));
        b.tick();
        assert_ne!((b.units[1].x, b.units[1].y), (3, 4));
    }

    #[test]
    fn falling_move_can_be_stopped_before_touchdown() {
        let mut b = falling_infantry();
        assert_eq!(b.order_move(&[2], 9, 4, false), 1);
        assert_eq!(b.order_stop(&[2]), 1);
        assert!(b.player_order_target(2).is_none());
        assert!(!b.advance_paratrooper(2, 0));
        b.tick();
        assert_eq!((b.units[1].x, b.units[1].y), (3, 4));
        assert!(!b.is_deployed(2));
    }

    #[test]
    fn falling_deploy_survives_stop_but_move_replaces_it() {
        let mut b = falling_infantry();
        assert!(b.toggle_stance(2));
        assert!(b.landing_for_deploy(1));
        assert_eq!(b.order_move(&[2], 9, 4, false), 1);
        assert!(!b.landing_for_deploy(1));
        assert!(b.toggle_stance(2));
        assert!(b.player_order_target(2).is_none());
        b.tick();
        assert!(b.toggle_stance(2));
        assert_eq!(b.order_stop(&[2]), 1);
        assert!(b.landing_for_deploy(1));
        assert!(!b.is_deployed(2));
        assert!(!b.advance_paratrooper(2, 0));
        assert!(b.is_deployed(2));
        assert!(!b.landing_for_deploy(1));
    }

    #[test]
    fn can_toggle_stance_matches_eligible_player_brace() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
            ],
            open_map(6, 4),
        );
        assert!(!b.can_toggle_stance(1), "no stance yet");
        ready_brace(&mut b, 1);
        assert!(b.can_toggle_stance(1));
        ready_brace(&mut b, 2);
        assert!(
            !b.can_toggle_stance(2),
            "enemy brace is not player-toggleable"
        );
        assert!(!b.can_toggle_stance(3));
        assert!(!b.can_toggle_stance(99));
        let dead = b.index_of(1).unwrap();
        b.units[dead].hp = 0;
        assert!(!b.can_toggle_stance(1));
    }

    #[test]
    fn configure_stance_stashes_secondary_keeps_primary() {
        let mut b = Battle::new(
            6,
            4,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        let i = b.index_of(1).unwrap();
        let spec = b.agents[i].spec.as_ref().unwrap();
        assert!(spec.secondary.is_none());
        assert_eq!(spec.damage, 10);
        assert_eq!(spec.range_256, 3 * 256);
        assert!(!b.is_deployed(1));
        assert!(!b.is_braced(i));
        assert_eq!(primary_anim_prefix(&b, 1), *b"PRIMARY");
        assert_eq!(b.agents[i].ballistics[1], Ballistics::default());
    }

    #[test]
    fn open_topped_reads_the_stashed_weapon_without_deploying_the_passenger() {
        for (deployed, elite) in [(false, false), (false, true), (true, true)] {
            let mut b = Battle::new(
                9,
                4,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                    u(9, SIDE_ENEMY, KIND_TANK, 7, 2),
                ],
                open_map(9, 4),
            );
            b.set_campaign(true);
            ready_brace(&mut b, 1);
            let ui = b.index_of(1).unwrap();
            if deployed {
                assert!(b.toggle_stance(1));
            }
            let mut mobile = primary_as_weapon(&dual_infantry());
            let mut braced = dual_infantry().secondary.unwrap();
            let mut gun = secondary_ballistics();
            if elite {
                mobile.damage = 20;
                braced.damage = 50;
                gun.speed_256 = 128;
                assert!(b.agents[ui].equip_weapons(
                    mobile,
                    Some(braced),
                    [primary_ballistics(), gun]
                ));
            }
            assert!(b.configure_open_topped(3, true));
            assert!(b.configure_rider(1, 0, 1, true, true));
            b.set_open_topped_combat(1200, 1);
            assert!(b.board(&[(1, 1)], 3, 1, 1));
            b.tick();
            let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
            assert_eq!((shot.to, shot.slot, shot.anim), (9, 1, gun.anim));
            assert_eq!(shot.effect.damage, if elite { 60 } else { 30 });
            assert!(shot.flight > 0);
            assert!(b.unload_all(3));
            let ui = b.index_of(1).unwrap();
            assert!(!b.is_deployed(1));
            let packed = b.agents[ui].spec.as_ref().unwrap();
            assert!(packed.secondary.is_none());
            assert_eq!(primary_as_weapon(packed), mobile);
            assert!(b.toggle_stance(1));
            assert_eq!(
                primary_as_weapon(b.agents[ui].spec.as_ref().unwrap()),
                braced
            );
            assert_eq!(b.agents[ui].ballistics[0], gun);
        }
    }

    #[test]
    fn packed_and_deployed_fire_report_the_bound_weapon() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        let ui = b.index_of(1).unwrap();
        assert!(b.toggle_stance(1));
        b.agents[ui].order = Order::Attack { target: 9 };
        b.tick();
        let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
        assert_eq!(shot.slot, 1);
        assert_eq!(shot.anim, secondary_ballistics().anim);
        let flight = shot.flight;
        assert!(flight > 0);
        assert!(b.toggle_stance(1));
        for _ in 0..flight {
            b.tick();
        }
        let hit = b.impacts().iter().find(|s| s.from == 1).unwrap();
        assert_eq!(hit.slot, 1);
        b.agents[ui].cooldown = 0;
        b.agents[ui].order = Order::Attack { target: 9 };
        b.tick();
        let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
        assert_eq!(shot.slot, 0);
        assert_eq!(shot.anim, primary_ballistics().anim);
    }

    #[test]
    fn toggle_swaps_weapon_and_ballistics_preserves_cooldown() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Attack { target: 99 };
        b.agents[i].maneuver = Maneuver::Hold;
        b.agents[i].cooldown = 7;
        b.agents[i].retaliate = true;

        assert!(b.toggle_stance(1));
        assert!(b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 25);
        assert_eq!(primary_anim_prefix(&b, 1), *b"SECOND\0");
        let i = b.index_of(1).unwrap();
        assert!(matches!(b.agents[i].order, Order::Idle));
        assert_eq!(b.agents[i].maneuver, Maneuver::None);
        assert!(!b.agents[i].retaliate);
        assert_eq!(b.agents[i].cooldown, 7);

        assert!(b.toggle_stance(1));
        assert!(!b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 10);
        assert_eq!(primary_anim_prefix(&b, 1), *b"PRIMARY");
        assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 7);
    }

    #[test]
    fn leave_stance_restores_primary_without_clearing_order() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        assert!(b.toggle_stance(1));
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Move { x: 4, y: 1 };
        b.agents[i].cooldown = 3;

        b.leave_stance(i);
        assert!(!b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 10);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Move { x: 4, y: 1 }
        ));
        assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 3);

        // Already undeployed: no-op.
        b.leave_stance(b.index_of(1).unwrap());
        assert_eq!(primary_damage(&b, 1), 10);
    }

    #[test]
    fn configure_and_toggle_reject_without_partial_mutation() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
                u(5, SIDE_PLAYER, KIND_BASE, 4, 1),
            ],
            open_map(8, 4),
        );

        // enabled=false: living unit ok, no stance installed.
        assert!(b.configure_stance(1, false));
        assert!(b.agents[b.index_of(1).unwrap()].stance.is_none());

        // Missing / dead.
        assert!(!b.configure_stance(99, true));
        let dead = b.index_of(4).unwrap();
        b.units[dead].hp = 0;
        assert!(!b.configure_stance(4, true));
        assert!(b.agents[b.index_of(4).unwrap()].stance.is_none());

        // Tank / base cannot brace.
        assert!(b.configure(2, dual_infantry()));
        assert!(!b.configure_stance(2, true));
        assert!(b.agents[b.index_of(2).unwrap()].stance.is_none());
        assert!(
            b.agents[b.index_of(2).unwrap()]
                .spec
                .as_ref()
                .unwrap()
                .secondary
                .is_some()
        );

        // Infantry without secondary.
        assert!(b.configure(
            1,
            UnitSpec {
                secondary: None,
                ..dual_infantry()
            },
        ));
        assert!(!b.configure_stance(1, true));
        assert!(b.agents[b.index_of(1).unwrap()].stance.is_none());

        // Enemy can be configured by match, but player toggle rejects.
        ready_brace(&mut b, 3);
        assert!(!b.is_deployed(3));
        assert!(!b.toggle_stance(3));
        assert!(!b.is_deployed(3));
        assert_eq!(primary_damage(&b, 3), 10);

        // Player without stance.
        assert!(b.configure(1, dual_infantry()));
        assert!(!b.toggle_stance(1));
    }

    #[test]
    fn toggle_rejects_mind_controlled_and_cancels_capture() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
                u(4, SIDE_ENEMY, KIND_BASE, 5, 1),
            ],
            open_map(8, 4),
        );
        // Controller acquires unit 2; configure brace on the victim after transfer.
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(b.control_fire(ai, ti));
        assert!(b.is_controlled(2));
        // Victim is now player-side under control — brace setup then toggle must fail.
        ready_brace(&mut b, 2);
        assert!(!b.toggle_stance(2));
        assert!(!b.is_deployed(2));
        assert_eq!(primary_damage(&b, 2), 10);

        // Capture cancel on successful toggle.
        ready_brace(&mut b, 3);
        let engineer = b.index_of(3).unwrap();
        b.agents[engineer].special.engineer = true;
        let base = b.index_of(4).unwrap();
        b.agents[base].special.capturable = true;
        assert!(b.capture(3, 4));
        assert!(b.agents[b.index_of(3).unwrap()].engineer_target.is_some());
        assert!(b.toggle_stance(3));
        assert!(b.is_deployed(3));
        assert!(b.agents[b.index_of(3).unwrap()].engineer_target.is_none());
        assert!(matches!(
            b.agents[b.index_of(3).unwrap()].order,
            Order::Idle
        ));
    }

    #[test]
    fn toggle_cancels_boarding_reservation() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        assert!(b.board(&[(1, 1)], 3, 2, 1));
        assert!(b.toggle_stance(1));
        assert!(b.is_deployed(1));
        assert!(
            b.index_of(1).is_some(),
            "passenger must remain on map after cancel"
        );
        assert!(!b.is_carried(1));
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Idle
        ));
    }

    #[test]
    fn infantry_stance_single_unit_records_swap_age() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        assert_eq!(b.infantry_stance(1), None, "configure starts empty");

        assert!(b.toggle_stance(1));
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );
        assert!(b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 25);

        b.tick();
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 1
            })
        );
        b.tick();
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 2
            })
        );
    }

    #[test]
    fn infantry_stance_rapid_toggles_reset_elapsed() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);

        // Toggle must neither reset nor inflate fire cooldown (equality, not a zero prior).
        let cool0 = b.agents[b.index_of(1).unwrap()].cooldown;
        assert!(b.toggle_stance(1));
        assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, cool0);
        b.tick();
        b.tick();
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 2
            })
        );

        let cool1 = b.agents[b.index_of(1).unwrap()].cooldown;
        assert!(b.toggle_stance(1));
        assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, cool1);
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 0
            })
        );
        assert_eq!(primary_damage(&b, 1), 10);

        b.tick();
        // Non-zero cooldown must survive the swap while the primary profile flips.
        let i = b.index_of(1).unwrap();
        b.agents[i].cooldown = 12;
        let cool2 = b.agents[i].cooldown;
        assert!(cool2 > 0);
        assert!(b.toggle_stance(1));
        assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, cool2);
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );
        assert_eq!(primary_damage(&b, 1), 25);
        assert_eq!(primary_anim_prefix(&b, 1), *b"SECOND\0");
    }

    #[test]
    fn infantry_stance_move_undeploy_resets_age_repeat_leave_does_not() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        assert!(b.toggle_stance(1));
        b.tick();
        b.tick();
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 2
            })
        );

        b.move_to(&[1], 4, 1);
        assert!(!b.is_deployed(1));
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 0
            }),
            "move-site leave is a successful swap"
        );
        assert_eq!(primary_damage(&b, 1), 10);

        b.tick();
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 1
            })
        );

        // Already undeployed: leave must not restart Deploy / Undeploy age.
        let i = b.index_of(1).unwrap();
        b.leave_stance(i);
        b.leave_stance(i);
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 1
            }),
            "repeat leave must not restart animation age"
        );
    }

    #[test]
    fn infantry_stance_idle_advances_and_rejects_invalid() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 7, 3),
            ],
            open_map(8, 4),
        );
        ready_brace(&mut b, 1);
        ready_brace(&mut b, 3);
        assert!(b.configure(2, dual_infantry()));
        assert!(b.configure(4, dual_infantry()));

        assert_eq!(b.infantry_stance(1), None);
        assert_eq!(b.infantry_stance(99), None);
        assert_eq!(b.infantry_stance(2), None, "non-infantry");
        assert_eq!(b.infantry_stance(3), None, "enemy never swapped");
        assert_eq!(b.infantry_stance(4), None, "no stance box");

        assert!(b.toggle_stance(1));
        for _ in 0..5 {
            b.tick();
        }
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 5
            })
        );
        assert!(b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 25);

        let dead = b.index_of(1).unwrap();
        b.units[dead].hp = 0;
        // Living-only view blanks; slot query still sees the braced stash until cull.
        assert_eq!(b.infantry_stance(1), None, "dead after swap");
        assert!(b.is_deployed(1), "is_deployed reads slot, not alive filter");
        assert!(
            b.agents[dead]
                .stance
                .as_ref()
                .is_some_and(|s| s.deployed && s.switched_at.is_some()),
            "stance slot retained while corpse present"
        );
        assert!(!b.can_toggle_stance(1));
        assert!(!b.toggle_stance(1), "dead cannot toggle");
        assert_eq!(
            primary_damage(&b, 1),
            25,
            "dead toggle must not swap weapons"
        );
        // Clear any prior auto-engage so rejection of new orders is unambiguous.
        b.agents[dead].order = Order::Idle;
        b.move_to(&[1], 6, 1);
        b.attack(&[1], 9);
        assert!(
            matches!(b.agents[dead].order, Order::Idle),
            "dead cannot take move/attack orders"
        );
        assert_eq!(
            b.index_of(1),
            Some(dead),
            "corpse still indexed before cull"
        );

        // Normal tick cull removes the entity; slot queries then miss.
        b.tick();
        assert_eq!(b.index_of(1), None, "culled after one tick");
        assert_eq!(b.infantry_stance(1), None);
        assert!(!b.is_deployed(1));
        assert!(!b.can_toggle_stance(1));
        assert!(!b.toggle_stance(1));
    }

    #[test]
    fn regroup_preserves_routes_and_only_stationary_members_brace() {
        let mut b = Battle::new(
            16,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 7, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 13, 1),
            ],
            open_map(16, 4),
        );
        b.set_campaign(true);
        for id in 1..=3 {
            ready_brace(&mut b, id);
        }
        assert!(!b.script_regroup(SIDE_PLAYER, &[1, 2, 3], 2 * 256));
        assert!(b.script_regroup(SIDE_PLAYER, &[1, 2, 3], 2 * 256));
        for id in 1..=3 {
            assert_eq!(b.script_toggle_stance(SIDE_PLAYER, id), id == 2);
            assert_eq!(b.order_idle(id), id == 2);
        }
        assert!(b.toggle_stance(1));
        assert!(b.is_deployed(1));
    }

    #[test]
    fn script_toggle_stance_non_player_success_and_double_flip() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Attack { target: 9 };
        b.agents[i].maneuver = Maneuver::Hold;
        b.agents[i].cooldown = 5;
        b.agents[i].retaliate = true;

        assert!(b.script_toggle_stance(SIDE_ENEMY, 1));
        assert!(b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 25);
        assert_eq!(primary_anim_prefix(&b, 1), *b"SECOND\0");
        let i = b.index_of(1).unwrap();
        assert!(matches!(b.agents[i].order, Order::Idle));
        assert_eq!(b.agents[i].maneuver, Maneuver::None);
        assert!(!b.agents[i].retaliate);
        assert_eq!(b.agents[i].cooldown, 5);

        // Second toggle restores primary (script Deploy is a toggle).
        assert!(b.script_toggle_stance(SIDE_ENEMY, 1));
        assert!(!b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 10);
        assert_eq!(primary_anim_prefix(&b, 1), *b"PRIMARY");
        assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 5);
    }

    #[test]
    fn script_toggle_stance_rejects_ally_control_dead_missing_unconfigured() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_ALLY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 7, 3),
            ],
            open_map(8, 4),
        );
        ready_brace(&mut b, 1);
        ready_brace(&mut b, 3);
        ready_brace(&mut b, 4);
        assert!(b.configure(5, dual_infantry()));

        // Ally is not owned by player / enemy sides.
        assert!(!b.script_toggle_stance(SIDE_PLAYER, 1));
        assert!(!b.script_toggle_stance(SIDE_ENEMY, 1));
        assert!(!b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 10);
        // Real owner side succeeds.
        assert!(b.script_toggle_stance(SIDE_ALLY, 1));
        assert!(b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 25);

        // Mind-controlled: reject for both old and new side; no swap.
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure_special(
            2,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let ai = b.index_of(2).unwrap();
        let ti = b.index_of(3).unwrap();
        assert!(b.control_fire(ai, ti));
        assert!(b.is_controlled(3));
        assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_PLAYER);
        assert!(!b.script_toggle_stance(SIDE_ENEMY, 3));
        assert!(!b.script_toggle_stance(SIDE_PLAYER, 3));
        assert!(!b.is_deployed(3));
        assert_eq!(primary_damage(&b, 3), 10);

        // Dead / missing / unconfigured: atomic reject.
        let dead = b.index_of(4).unwrap();
        b.units[dead].hp = 0;
        assert!(!b.script_toggle_stance(SIDE_ENEMY, 4));
        assert!(!b.is_deployed(4));
        assert_eq!(primary_damage(&b, 4), 10);
        assert!(!b.script_toggle_stance(SIDE_ENEMY, 99));
        assert!(!b.script_toggle_stance(SIDE_PLAYER, 5));
        assert!(b.agents[b.index_of(5).unwrap()].stance.is_none());
    }

    #[test]
    fn rad_deploy_shares_toggle_leave_and_is_deployed() {
        let mut b = Battle::new(
            8,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 7, 5),
            ],
            open_map(8, 6),
        );
        b.set_radiation_rules(crate::battle::RadiationRules {
            application_delay: 15,
            duration_multiple: 1,
            level_delay: 20,
            level_factor: 200,
            level_max: 500,
            ..crate::battle::RadiationRules::default()
        });
        assert!(b.configure_rad_deploy(1, 80, 2, false, 0));
        assert!(b.can_toggle_stance(1));
        assert!(!b.is_deployed(1));
        assert_eq!(b.infantry_stance(1), None);

        assert!(b.toggle_stance(1));
        assert!(b.is_deployed(1));
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );

        // Prep 15 ticks then pulse.
        for _ in 0..16 {
            b.tick_field();
        }
        assert!(b.rad_site_level_at(3, 3) >= 80);
        assert!(b.radiation_active());

        // Move-site leave retracts pulses.
        b.move_to(&[1], 5, 3);
        assert!(!b.is_deployed(1));
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 0
            })
        );
    }

    #[test]
    fn rad_deploy_toggle_keeps_enemy_roster_alive() {
        // Mirror match bind fixture: without a living foe, refresh_winner ends the
        // battle and toggle_stance refuses before rad deploy can arm.
        let mut ended = Battle::new(
            4,
            4,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)],
            open_map(4, 4),
        );
        assert!(ended.configure_rad_deploy(1, 50, 2, false, 0));
        assert!(ended.winner().is_some());
        assert!(!ended.toggle_stance(1));
        assert!(!ended.is_deployed(1));

        let mut open = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        assert!(open.configure_rad_deploy(1, 50, 2, false, 0));
        assert!(open.winner().is_none());
        assert!(open.toggle_stance(1));
        assert!(open.is_deployed(1));
    }

    #[test]
    fn script_toggle_stance_player_cannot_operate_enemy() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        ready_brace(&mut b, 1);
        ready_brace(&mut b, 2);

        // Player API and player-side script both leave enemy brace untouched.
        assert!(!b.toggle_stance(2));
        assert!(!b.script_toggle_stance(SIDE_PLAYER, 2));
        assert!(!b.can_toggle_stance(2));
        assert!(!b.is_deployed(2));
        assert_eq!(primary_damage(&b, 2), 10);

        // Player unit still toggles via both entry points.
        assert!(b.script_toggle_stance(SIDE_PLAYER, 1));
        assert!(b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 25);
        assert!(b.toggle_stance(1));
        assert!(!b.is_deployed(1));
        assert_eq!(primary_damage(&b, 1), 10);
    }
}
