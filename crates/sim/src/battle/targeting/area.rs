//! Area sentries acquire around a fixed post and close with a contact using
//! the selected weapon. A longer scanning range never changes weapon reach.
use super::super::{
    Battle, KIND_BASE, MOBILITY_FLY, Order, SIDE_ENEMY, SIDE_PLAYER, maneuvers::Maneuver,
};

#[derive(Clone, Copy)]
pub(super) struct Search<'a> {
    pub explored: Option<&'a dyn Fn(u8, i32, i32) -> bool>,
    pub post: (i32, i32),
    pub radius: i32,
    /// The connected ground that the sentry stands on. It leaves its post for
    /// a contact, so it ignores contacts on other ground, except aircraft.
    pub island: Option<u16>,
}

impl Search<'_> {
    pub(super) fn rings(self) -> u16 {
        (self.radius / 256) as u16
    }
}

impl Battle {
    /// Jumpjets keep the same mission when takeoff changes their movement
    /// layer. Aircraft without a jumpjet use their own flight missions.
    pub(in crate::battle) fn can_watch_area(&self, i: usize) -> bool {
        let a = &self.agents[i];
        self.units[i].kind != KIND_BASE && (a.mobility != MOBILITY_FLY || a.motion.jet != 0)
    }

    /// The unit has finished its orders and has no guard duty yet. It can
    /// still be on the last stride.
    fn lacks_watch(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.order == Order::Idle
            && a.maneuver == Maneuver::None
            && a.ground_guard.is_none_or(|g| g.in_transit())
            && !a.worker
            && !a.sleeping
            && !a.hunting
            && !(a.scan.hover_stopped && !a.opportunity_fire)
            && self.can_watch_area(i)
            && !self.units[i].in_parasite_limbo()
            && !self.guard_unavailable(i)
            && !self.factory_delivering(i)
    }

    /// The script of these units has ended. A unit that has arrived keeps the
    /// local guard of a team member. It gets its own default, which can be an
    /// area guard, only after another order.
    pub fn end_team_script(&mut self, members: &[u32]) {
        for &id in members {
            if let Some(i) = self.index_of(id)
                && self.abilities.rows[i].guard_area
                && self.lacks_watch(i)
                && let Some(rate) = self.infantry_guard_ticks
            {
                self.agents[i]
                    .ground_guard
                    .get_or_insert_with(|| super::GroundGuard::new(rate))
                    .arrive();
            }
        }
    }

    /// An idle unit stands guard. `DefaultToGuardArea=yes` makes that an area
    /// guard. In a mission this also covers units that the map did not place
    /// on guard, such as reinforcements after their script has ended.
    pub(in crate::battle) fn resume_default_watch(&mut self, i: usize) {
        if !self.lacks_watch(i) || self.agents[i].move_cooldown != 0 {
            return;
        }
        let a = &self.agents[i];
        // A team can leave an unarmed engineer idle after a failed attack.
        // Resume its local search without ordering entry into a building.
        let idle_engineer = a.special.engineer
            && self.skirmish_configured()
            && !self.campaign
            && a.engineer_target.is_none()
            && a.garrison_target.is_none()
            && self.computer_controlled(i);
        // Members waiting for slower teammates keep a local guard. An
        // explicit area order still owns its post; only the default changes.
        let area = self.abilities.rows[i].guard_area;
        if area
            && self
                .script_members
                .binary_search(&self.units[i].id)
                .is_err()
        {
            self.begin_area_watch(i, self.tick);
        } else if (area || idle_engineer || (self.campaign && self.commanded_by_person(i)))
            && let Some(rate) = self.infantry_guard_ticks
            && (a.mobility != MOBILITY_FLY || self.has_weapon(i))
        {
            // Flight changes the movement layer, not a jumpjet's local watch.
            self.agents[i].ground_guard = Some(super::GroundGuard::new(rate));
        }
    }

    /// A competing hunter that has committed to a firing cell finishes
    /// its route when another boarder claims the host. Without a route,
    /// Hunt keeps its own clock and can select a different target.
    pub(in crate::battle) fn finish_boarding_approach(&mut self, i: usize, ti: usize) -> bool {
        let a = &self.agents[i];
        if a.firing_goal.is_none()
            || !a.hunting
            || !self.abilities.rows[i].guard_area
            || !self.is_ground_drive(i)
            || !self.valid_parasite_host(ti)
            || self
                .candidate_weapon(i, ti)
                .is_none_or(|(slot, _, _)| self.can_launch_parasite(i, ti, slot))
        {
            return false;
        }
        self.interrupt_watch(i);
        self.agents[i].hunting = false;
        self.resume_firing_approach(i);
        true
    }

    /// A returning boarder assumes its default mission at the landing
    /// cell. Keep acquisition on the normal visit so it obeys exploration,
    /// object order and the active weapon's reload.
    pub(in crate::battle) fn resume_after_boarding(&mut self, i: usize) {
        if self.abilities.rows[i].guard_area && self.units[i].has_combat_position() {
            self.interrupt_watch(i);
            self.agents[i].hunting = false;
            self.agents[i].scan.retarget(self.tick);
            self.resume_default_watch(i);
        }
    }

    pub(in crate::battle) fn interrupt_watch(&mut self, i: usize) {
        self.agents[i].waiting_harvest = false;
        if self.abilities.rows.get(i).is_some_and(|r| r.guard_area) {
            self.agents[i].ground_guard = None;
            self.set_sentry_post(i, None);
        } else if self.is_area_watch(i) || self.is_sticky_watch(i) {
            self.leave_sentry_post(i);
        }
    }

    fn area_search<'a>(
        &mut self,
        i: usize,
        post: (i32, i32),
        explored: &'a dyn Fn(u8, i32, i32) -> bool,
    ) -> Search<'a> {
        Search {
            explored: (!self.computer_controlled(i)).then_some(explored),
            post,
            radius: self.watch_radius(i),
            island: self.search_region(i),
        }
    }

    /// How far an area guard looks for enemies, in 1/256 cells.
    pub(in crate::battle) fn watch_radius(&self, i: usize) -> i32 {
        let a = &self.agents[i];
        let range = if a.guard_range_256 > 0 {
            a.guard_range_256
        } else if let Some(range) = a.gunner_watch_range() {
            range
        } else if let Some(spec) = a.spec {
            spec.range_256
                .max(spec.secondary.map_or(0, |s| s.range_256))
                .max(a.stowed_weapon_range())
        } else {
            super::kind_stats(self.units[i].kind).range * 256
        };
        range.saturating_mul(2).clamp(0, 16 * 256)
    }

    /// Follow a living friendly object on the guard mission clock. The
    /// assigned object and a temporary weapon contact are independent.
    pub(super) fn visit_escort(
        &mut self,
        i: usize,
        ti: usize,
        last: (i32, i32),
        rate: u32,
        explored: &dyn Fn(u8, i32, i32) -> bool,
    ) {
        let target = self.units[ti];
        let post = (target.x, target.y);
        if target.kind != KIND_BASE {
            let moving = self.walking_to_post(i);
            let follow = if moving {
                last != post
            } else {
                // A completed pursuit leg still holds its firing cell until
                // this visit. Check the escort distance before starting another.
                let a = &self.agents[i];
                !self.is_braced(i)
                    && (a.firing_goal.is_none()
                        || (a.move_cooldown == 0 && self.at_guard_firing_cell(i)))
                    && !self
                        .vehicle_reach(i, ti)
                        .within_spatial(u64::from(self.guard_mode_stray_256))
            };
            if follow {
                let a = &mut self.agents[i];
                a.order = Order::Move {
                    x: post.0,
                    y: post.1,
                };
                a.maneuver = Maneuver::GuardMove;
                a.firing_goal = None;
                self.mark_way(i, post);
            }
        }
        self.area_visit(i, post, rate, explored, target.kind == KIND_BASE);
    }

    pub(super) fn visit_area_watch(
        &mut self,
        i: usize,
        post: (i32, i32),
        rate: u32,
        explored: &dyn Fn(u8, i32, i32) -> bool,
    ) {
        self.area_visit(i, post, rate, explored, true);
    }

    fn area_visit(
        &mut self,
        i: usize,
        post: (i32, i32),
        rate: u32,
        explored: &dyn Fn(u8, i32, i32) -> bool,
        stationary: bool,
    ) {
        if self.units[i].in_parasite_limbo() {
            return;
        }
        let search = self.area_search(i, post, explored);
        let unit = self.units[i];
        let agent = &self.agents[i];
        let dx = i64::from(unit.x - post.0) * 256;
        let dy = i64::from(unit.y - post.1) * 256;
        let leash = i64::from(search.radius) * i64::from(self.stationary_guard_percent) / 100;
        if stationary
            && agent.maneuver == Maneuver::None
            && agent.move_cooldown == 0
            && dx * dx + dy * dy > leash * leash
            && search.radius > 0
            && !self.is_braced(i)
            && !self.between_pursuit_strides(i)
            && !self.trading_fire_at_post(i)
        {
            let a = &mut self.agents[i];
            a.scan.ordered();
            a.firing_goal = None;
            a.maneuver = Maneuver::GuardMove;
            a.order = Order::Move {
                x: post.0,
                y: post.1,
            };
        } else if let Order::Guard { target } = agent.order
            && !self.index_of(target).is_some_and(|ti| {
                if self.mends(i) {
                    return self.repair_weapon(i, ti).is_some();
                }
                self.units[ti].hp > 0
                    && (self.combat_may_target(i, ti) || self.answers_fire(i, ti))
                    && self.tracked_target_visible(i, ti)
                    && self.can_engage_target(i, ti)
            })
        {
            self.agents[i].order = Order::Idle;
            self.agents[i].firing_goal = None;
            self.agents[i].scan.lost(self.tick, &mut self.scenario_rng);
        } else if agent.move_cooldown == 0 && self.at_guard_firing_cell(i) {
            // Only the mission visit may start the next pursuit leg.
            self.agents[i].firing_goal = None;
        }
        let a = &self.agents[i];
        if (a.order == Order::Idle || self.walking_to_post(i))
            && self.tick >= a.scan.next
            && (self.has_weapon(i) || self.mends(i))
            && !self.refuses_passive_acquire(i)
            && search.radius > 0
        {
            let delay = if self.area_search_ticks == 0 {
                self.targeting_delay
            } else {
                self.area_search_ticks
            };
            self.agents[i]
                .scan
                .schedule(self.tick, delay, &mut self.scenario_rng);
            let side = if unit.side == SIDE_PLAYER {
                SIDE_ENEMY
            } else {
                SIDE_PLAYER
            };
            if let Some(target) = super::acquire(self, i, side, Some(search)) {
                // A search reports a contact. The next mission visit can
                // approach it and draw the normal interval. A crossing
                // already in progress continues on its own movement clock.
                let airborne = self.hover_patrol(i) && self.agents[i].firing_goal.is_some();
                let a = &mut self.agents[i];
                a.scan.visit = self.tick.saturating_add(1);
                a.walk_visited = !airborne && a.move_cooldown == 0;
                a.order = Order::Guard { target };
                a.maneuver = Maneuver::None;
                if !airborne {
                    a.firing_goal = None;
                }
                return;
            }
        }
        // A sentry with no contact visits its idle clock before the next
        // mission interval. Both draw from the same scenario stream.
        if self.agents[i].order == Order::Idle {
            self.visit_sentry_idle(i);
        }
        if self.hover_patrol(i)
            && let Order::Guard { target } = self.agents[i].order
            && let Some(ti) = self.index_of(target)
        {
            self.visit_hover_patrol(i, ti);
        }
        if let Order::Guard { target } = self.agents[i].order
            && let Some(ti) = self.index_of(target)
            && ((self.landing_for_deploy(i) && self.is_walking_infantry(i))
                || (self.agents[i].move_cooldown == 0
                    && !self.is_braced(i)
                    && self.guard_plans_drive(i, ti)))
        {
            let dist = super::super::chebyshev(unit.x, unit.y, self.units[ti].x, self.units[ti].y);
            // Only reserve a drive the movement controller can execute.
            // A moving escort must check its principal before extending a leg.
            if !self.in_attack_range(i, ti, dist)
                && (self.is_walking_infantry(i)
                    || !self.below_weapon_minimum(i, ti, dist)
                    || self.breaches(i))
            {
                self.area_route(i, ti, stationary);
            }
        }
        let mut delay = rate.saturating_add(self.scenario_rng.range(1..=5));
        let a = &self.agents[i];
        if let Order::Guard { target } = a.order
            && (a.close_range || a.spec.is_some_and(|s| s.range_256 <= 2 * 256))
            && let Some(ti) = self.index_of(target)
        {
            let reach = self.vehicle_reach(i, ti);
            if reach.within_horizontal(3 * 256) && !reach.within_horizontal(256 * 11 / 10) {
                delay /= 6;
            }
        }
        self.agents[i].scan.visit = self.tick.saturating_add(delay.max(1));
    }

    /// A ground patrol starts each approach on its mission clock. The
    /// driver's per-step queries may continue it, but never start it early.
    pub(in crate::battle) fn guard_plans_drive(&self, i: usize, ti: usize) -> bool {
        self.fixed_ground_drive(i)
            && self.is_area_watch(i)
            && !self.agents[i].close_range
            && !self.abilities.rows[i].fixed_approach
            && !self.agents[i].worker
            && self.agents[i].spec.is_some()
            && !self.is_water_target(ti)
            && !self.air_target(ti)
            && self.agents[ti].mobility != MOBILITY_FLY
    }

    /// Reaching the firing cell and clearing it are distinct. The weapon
    /// may enter range on one step and lose it before the next Guard visit.
    pub(in crate::battle) fn at_guard_firing_cell(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.firing_goal.is_some_and(|(x, y)| {
            let u = self.units[i];
            (i32::from(x), i32::from(y)) == (u.x, u.y)
        }) && matches!(a.order, Order::Guard { .. })
            && self.fixed_ground_drive(i)
            && self.is_area_watch(i)
            && !self.abilities.rows[i].fixed_approach
    }

    /// A patrol can still have a navigation destination between two
    /// consecutive drive or walking strides, even with a zero movement clock.
    fn between_pursuit_strides(&self, i: usize) -> bool {
        let a = &self.agents[i];
        let (Order::Guard { target }, Some((x, y))) = (a.order, a.firing_goal) else {
            return false;
        };
        if (i32::from(x), i32::from(y)) == (self.units[i].x, self.units[i].y) {
            return false;
        }
        let arrival = a.motion.walk_arrival;
        (arrival != 0
            && (arrival == self.tick || arrival.checked_add(1) == Some(self.tick))
            && self.is_walking_infantry(i))
            || self
                .index_of(target)
                .is_some_and(|ti| self.guard_plans_drive(i, ti))
    }

    fn trading_fire_at_post(&self, i: usize) -> bool {
        let Order::Guard { target } = self.agents[i].order else {
            return false;
        };
        self.fixed_ground_drive(i)
            && self.person_controlled(i)
            && self.index_of(target).is_some_and(|ti| {
                matches!(self.weapon_order(ti), Order::Guard { target } | Order::Attack { target }
                    if target == self.units[i].id)
                    && self.fires_from_here(i, ti)
            })
    }

    fn visit_hover_patrol(&mut self, i: usize, ti: usize) {
        let a = &self.agents[i];
        let (u, target) = (self.units[i], self.units[ti]);
        let distance = super::super::chebyshev(u.x, u.y, target.x, target.y);
        if self.in_attack_range(i, ti, distance) {
            // Finish a leg already under way. A grounded sentry in range
            // can lift to a nearby hover cell without pursuing the target.
            if a.motion.air_height == 0
                && self.jet_profile(i).hover_attack
                && let Some((dx, dy)) = self.open_hover_cell(i)
            {
                self.patrol_route(
                    i,
                    Some(((u.x + i32::from(dx)) as u16, (u.y + i32::from(dy)) as u16)),
                );
            }
            return;
        }
        let row = &self.abilities.rows[i];
        if self.below_weapon_minimum(i, ti, distance)
            || (row.hold_distance && self.computer_controlled(i))
            || (row.fixed_approach && a.firing_goal.is_some())
        {
            return;
        }
        self.ensure_occupancy();
        let goal = self.firing_approach(i, ti, None, self.approach_reset);
        if u.kind == super::super::KIND_INFANTRY {
            self.patrol_route(i, goal);
        } else {
            self.agents[i].firing_goal = goal;
        }
    }

    pub(in crate::battle) fn area_destination(
        &mut self,
        i: usize,
        ti: usize,
    ) -> Option<(i32, i32)> {
        self.area_route(i, ti, false)
    }

    fn area_route(&mut self, i: usize, ti: usize, replan: bool) -> Option<(i32, i32)> {
        let row = &self.abilities.rows[i];
        // A player patrol may pursue. Computer patrols also honour
        // CanApproachTarget when the target requires locomotion.
        if (row.hold_distance && self.computer_controlled(i)) || !self.tracked_target_visible(i, ti)
        {
            self.release_weapon_contact(i);
            return None;
        }
        let fixed = row.fixed_approach;
        if fixed && let Some((x, y)) = self.agents[i].firing_goal {
            let goal = (i32::from(x), i32::from(y));
            if goal != (self.units[i].x, self.units[i].y) {
                return Some(goal);
            }
            self.release_weapon_contact(i);
            return None;
        }
        let held = self.agents[i].firing_goal;
        if !replan
            && self.fixed_ground_drive(i)
            && let Some((x, y)) = held
        {
            // The target can move again between two Guard visits. Finish
            // the chosen leg unless a new obstacle made its cell unusable.
            let point = (i32::from(x), i32::from(y));
            if point == (self.units[i].x, self.units[i].y) {
                return None;
            }
            if self.hunt_cell_open(i, point) {
                return Some(point);
            }
        }
        let goal = self.ordered_firing_destination(i, ti)?;
        let sought = self.agents[i].firing_goal;
        if sought.is_some() && sought != held && !self.fires_from_cell(i, ti, goal) {
            // No open cell lets it fire. It gives the contact up and closes in
            // as far as it can, and its search goes on meanwhile.
            self.release_weapon_contact(i);
            let a = &mut self.agents[i];
            a.firing_goal = None;
            a.order = Order::Move {
                x: goal.0,
                y: goal.1,
            };
            a.maneuver = Maneuver::GuardMove;
            a.path_outside = false;
            return None;
        }
        if fixed {
            self.agents[i].firing_goal = Some((goal.0.try_into().ok()?, goal.1.try_into().ok()?));
        }
        Some(goal)
    }
}

#[cfg(test)]
mod tests;
