//! Timed charge placement: footprint-aware chase range, one-hit stop, fuse
//! retention after the planter dies, and splash detonation via bound warhead knobs.
//!
//! Hit-time plant lives in [`super::control::warheads`]; fuse clocks live in
//! [`super::control::status`]. This module owns engage distance, chase goals,
//! and explosion splash. FireOnce stop is applied in `warhead_hit` after plant.

use super::{Battle, KIND_BASE, KIND_INFANTRY, chebyshev, maneuvers::Maneuver, mul_millipercent};

impl Battle {
    /// The selected object that owns the pointer is chosen before filtering
    /// the receivers of its action. Keep encounter order on an exact tie.
    pub fn disarm_cursor(&self, ids: &[u32], target: u32) -> bool {
        if self.visible_ivan_ticks(target).is_none() {
            return false;
        }
        self.pointer_member(ids, target).is_some_and(|id| self.is_player_engineer(id))
    }

    // Disarming is a directed contact shot. Keep engineers out of passive
    // acquisition and ordinary attacks, including against enemy carriers.
    fn disarm_pair(&self, ui: usize, ti: usize) -> bool {
        let id = self.units[ui].id;
        let target = self.units[ti];
        ui != ti && target.hp > 0 && self.agents[ti].motion.bridge_fall == 0
            && self.is_player_engineer(id) && !self.is_berserk(id)
            && !self.factory_delivering(ui) && self.weapon_powered(ui)
            && self.has_ivan_charge(target.id)
            && self.select_engage_weapon(ui, ti)
                .is_some_and(|(slot, _)| self.warhead_effects(id, slot).bomb_disarm)
    }

    /// A visible attached bomb takes precedence over repair, capture and
    /// passenger entry. The firing order itself tracks the carrier object.
    pub fn can_disarm_charge(&self, id: u32, target: u32) -> bool {
        let (Some(ui), Some(ti)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        self.winner.is_none() && self.visible_ivan_ticks(target).is_some()
            && self.disarm_pair(ui, ti)
    }

    pub fn order_disarm_charge(&mut self, ids: &[u32], target: u32) -> &[u32] {
        self.order_ids.clear();
        for &id in ids {
            if self.can_disarm_charge(id, target) {
                self.order_ids.push(id);
            }
        }
        if self.order_ids.is_empty() {
            return &[];
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        self.cancel_boarding_for_orders();
        self.cancel_engineer_for_orders();
        for n in 0..self.order_ids.len() {
            if let Some(ui) = self.index_of(self.order_ids[n]) {
                self.assign_explicit_attack(ui, target);
            }
        }
        &self.order_ids
    }

    pub(super) fn charge_weapon_vs(&self, ui: usize, ti: usize) -> bool {
        self.agents[ui].special.engineer || self.ivan_weapon_vs(ui, ti)
    }

    /// Detection gates the command. Once issued, recheck the weapon and
    /// physical charge, including a fuse that expired during the approach.
    pub(super) fn charge_action_ready(&self, ui: usize, ti: usize) -> bool {
        if self.agents[ui].special.engineer {
            self.disarm_pair(ui, ti)
        } else {
            self.charge_target_open(self.units[ti].id) && self.can_engage_target(ui, ti)
        }
    }

    pub fn can_plant_charge(&self, id: u32, target: u32) -> bool {
        if id == target || self.winner.is_some() || !self.warhead_effects(id, 0).ivan_bomb {
            return false;
        }
        let (Some(ui), Some(ti)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        self.units[ui].side == super::SIDE_PLAYER && self.units[ui].hp > 0
            && self.units[ti].hp > 0 && !self.is_controlled(id)
            && self.charge_target_open(target) && self.can_engage_target(ui, ti)
    }

    /// True when `ui`'s selected (or primary) warhead plants timed charges.
    pub(super) fn ivan_weapon_vs(&self, ui: usize, ti: usize) -> bool {
        if ui >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        if self.units[ui].hp <= 0 || self.units[ti].hp <= 0 {
            return false;
        }
        let id = self.units[ui].id;
        if self.warhead_effects(id, 0).ivan_bomb {
            return true;
        }
        let slot = self
            .select_engage_weapon(ui, ti)
            .map(|(s, _)| s)
            .unwrap_or(0);
        slot > 0 && self.warhead_effects(id, slot).ivan_bomb
    }

    /// A contact weapon can only be released from a completed step. The
    /// destination cell is already reserved while the planter walks to it.
    pub(super) fn ivan_in_range(&self, ui: usize, ti: usize) -> bool {
        let Some((slot, weapon)) = self.select_engage_weapon(ui, ti) else {
            return false;
        };
        let agent = &self.agents[ui];
        if agent.move_cooldown != 0 && self.units[ui].kind == KIND_INFANTRY {
            return false;
        }
        let gun = &agent.ballistics[usize::from(slot)];
        let reach = if gun.cell_rangefinding {
            self.cell_weapon_reach(ui, ti)
        } else {
            self.vehicle_reach(ui, ti)
        };
        if !reach.allows(weapon.range_256, gun.minimum_256, gun.style == 1) {
            return false;
        }
        // Direct fire gets a foundation allowance. A walk already in progress
        // has a separate destination: reach the weapon's cell range or the
        // nearest accessible face of a structure too wide to enter that range.
        let target = self.units[ti].id;
        if let Maneuver::ChargeStation { target: held, cell } = agent.maneuver
            && held == target
        {
            let u = self.units[ui];
            return (u.x, u.y) == cell;
        }
        if agent.maneuver != (Maneuver::ChargeApproach { target })
            || reach.within_horizontal(weapon.range_256 as u64)
        {
            return true;
        }
        let u = self.units[ui];
        let t = self.units[ti];
        let (w, h) = self.footprint(target).map_or((1, 1), |f| (f.w, f.h));
        let along_x = (t.x..t.x + w).contains(&u.x);
        let along_y = (t.y..t.y + h).contains(&u.y);
        self.adjacent_to_capture_target(ui, ti) && (along_x || along_y)
    }

    /// Chase goal for a placement or disarm tool.
    /// `None` when already in range (stand and fire) or the pair is illegal.
    pub(super) fn ivan_chase_goal(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        if !self.charge_weapon_vs(ui, ti) {
            return None;
        }
        let target = self.units[ti].id;
        if self.has_ivan_charge(target) != self.agents[ui].special.engineer {
            return None;
        }
        if self.ivan_in_range(ui, ti) {
            return None;
        }
        self.ensure_occupancy();
        let building_walk = self.units[ti].kind == KIND_BASE && self.is_walking_infantry(ui);
        let measured = self.select_engage_weapon(ui, ti).filter(|(slot, _)| {
            building_walk && self.agents[ui].ballistics[usize::from(*slot)].cell_rangefinding
        }).map(|(slot, weapon)| (slot, weapon.range_256));
        if let Some((slot, range)) = measured && range >= 512 {
            let held = match self.agents[ui].maneuver {
                Maneuver::ChargeStation { target: old, cell } if old == target => Some(cell),
                _ => None,
            };
            let goal = self.infantry_firing_cell(ui, ti, slot, range, held);
            self.agents[ui].maneuver = goal.map_or(Maneuver::None, |cell| {
                Maneuver::ChargeStation { target, cell }
            });
            return goal;
        }
        if !self.adjacent_to_capture_target(ui, ti) {
            // Approach the live footprint from the planter's side. Sending
            // the occupied cell through ordinary move resolution picks the
            // first free cell in scan order, even behind a stationary victim.
            let goal = self.ingress_approach_cell(ui, ti);
            if measured.is_some() {
                // If the route closes, a legal shot from the current cell is
                // still allowed. Never hold a stale movement reservation.
                self.agents[ui].maneuver = if goal.is_some() {
                    Maneuver::ChargeApproach { target }
                } else {
                    Maneuver::None
                };
            }
            return goal;
        }
        // A diagonal neighbour can still be outside contact range. Move
        // along the perimeter only if the next cell improves the approach.
        let u = self.units[ui];
        let (cx, cy) = self.entry_goal(ti);
        let dx = (cx - u.x).signum();
        let dy = (cy - u.y).signum();
        let goal = [(u.x + dx, u.y), (u.x, u.y + dy)]
            .into_iter()
            .filter(|&(x, y)| (x, y) != (u.x, u.y) && self.capture_edge_cell_valid(ui, ti, x, y))
            .min_by_key(|&(x, y)| x.abs_diff(cx) + y.abs_diff(cy));
        if goal.is_none() && self.agents[ui].maneuver == (Maneuver::ChargeApproach { target }) {
            self.agents[ui].maneuver = Maneuver::None;
        }
        goal
    }

    /// Splash detonation at a charged unit (fuse expiry or death).
    /// Planter seat (`owner`) survives planter death; `attacker == 0` is source-free.
    pub(super) fn ivan_detonate(&mut self, ti: usize, attacker: u32, owner: u8, damage: i32) {
        if ti >= self.units.len() || damage <= 0 {
            return;
        }
        let primary_id = self.units[ti].id;
        if self.status_blocks_demolition(primary_id) {
            return;
        }
        let cx = self.units[ti].x;
        let cy = self.units[ti].y;
        self.emit_visual(ti, super::CombatVisualKind::ChargeBlast);
        let profile = self.charge_profile();
        let spread = profile.spread_256;
        let edge = profile.edge_1000;
        let radius = super::projectiles::spread_scan_radius(spread);

        let mut ids = alloc::vec::Vec::new();
        ids.push(primary_id);
        if radius > 0 && spread > 0 {
            for i in 0..self.units.len() {
                if self.units[i].hp <= 0 {
                    continue;
                }
                let id = self.units[i].id;
                if id == primary_id {
                    continue;
                }
                let d = chebyshev(cx, cy, self.units[i].x, self.units[i].y);
                if d <= radius {
                    ids.push(id);
                }
            }
            ids.sort_unstable();
            ids.dedup();
        }

        let seat = if attacker == 0 { 0 } else { owner };
        for id in ids {
            let Some(vi) = self.index_of(id) else {
                continue;
            };
            if self.units[vi].hp <= 0 {
                continue;
            }
            if self.status_blocks_demolition(id) {
                continue;
            }
            let dist_cells = chebyshev(cx, cy, self.units[vi].x, self.units[vi].y);
            let dist_256 = (dist_cells as u32).saturating_mul(256);
            let armor = self.agents[vi].spec.map(|s| s.armor.min(10)).unwrap_or(0);
            let verse = profile.verses[usize::from(armor)].max(0);
            let scaled = mul_millipercent(damage, verse);
            let applied = if id == primary_id || spread == 0 {
                scaled
            } else {
                falloff_damage(scaled, dist_256, spread, edge)
            };
            if applied <= 0 {
                continue;
            }
            let before = self.units[vi].hp;
            let after = (before - applied).max(0);
            self.units[vi].hp = after;
            let dealt = before.saturating_sub(after);
            if dealt > 0 {
                self.push_combat_wound(id, attacker, seat, dealt);
                self.abilities_on_wound(vi, dealt);
            }
            self.observe_hit_pre_clear(vi, before, after, attacker);
            if before > 0 && after == 0 {
                self.combat_fell(vi, self.charge_death);
                self.record_campaign_event(super::CampaignEvent::Destroyed { id, attacker });
                let _ = self.abilities_note_kill(attacker, id, false);
            }
        }
    }

}

fn falloff_damage(center: i32, dist_256: u32, spread_256: u16, edge_1000: u16) -> i32 {
    if spread_256 == 0 || dist_256 == 0 {
        return center;
    }
    if dist_256 > u32::from(spread_256) {
        return 0;
    }
    let edge = mul_millipercent(center, i32::from(edge_1000));
    let delta = i64::from(edge).saturating_sub(i64::from(center));
    let scaled = delta.saturating_mul(i64::from(dist_256)) / i64::from(spread_256);
    let applied = i64::from(center).saturating_add(scaled);
    if applied > i64::from(i32::MAX) {
        i32::MAX
    } else if applied < i64::from(i32::MIN) {
        i32::MIN
    } else {
        applied as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        CombatDamage, KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, SIDE_ENEMY, SIDE_PLAYER, Unit, UnitSpec,
        WarheadEffects, default_hp,
    };
    use alloc::vec;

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

    fn open(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn bomber_spec(range_cells: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: range_cells.saturating_mul(256),
            damage: 400,
            rof: 50,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn disarm_fixture(x: i32, kind: u8) -> Battle {
        let mut b = Battle::new(16, 16, vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, x, 5),
            u(2, SIDE_PLAYER, kind, 5, 5),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 10, 10),
            u(4, SIDE_ENEMY, KIND_BASE, 14, 14),
        ], open(16, 16));
        if kind == KIND_BASE {
            assert!(b.reserve_structure(2, 2, 2));
        }
        b.set_combat_damage(CombatDamage { ivan_timed_delay: 240, ..CombatDamage::default() });
        let mut kit = bomber_spec(1);
        kit.damage = 1;
        kit.range_256 = 384;
        kit.rof = 20;
        assert!(b.configure(1, kit));
        b.agents[0].special.engineer = true;
        b.agents[0].ballistics[0].cell_rangefinding = true;
        b.configure_bomb_sight(1, 4);
        assert!(b.configure_warhead(1, 0, WarheadEffects {
            bomb_disarm: true, ..WarheadEffects::default()
        }));
        assert!(b.warhead_hit(3, 1, 0, 0, Some(WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        })).applied_special);
        b
    }

    #[test]
    fn disarm_sight_is_strict_and_refreshes_independently_of_the_fuse() {
        let mut b = disarm_fixture(9, KIND_TANK);
        assert!(b.has_ivan_charge(2));
        assert_eq!(b.visible_ivan_ticks(2), None);
        b.tick_status();
        b.tick_status();
        assert_eq!(b.visible_ivan_ticks(2), None, "four cells is outside BombSight=4");
        b.configure_bomb_sight(1, 5);
        for _ in 0..45 {
            b.tick_status();
            assert_eq!(b.visible_ivan_ticks(2), None);
        }
        b.tick_status();
        assert!(b.can_disarm_charge(1, 2));
        b.configure_bomb_sight(1, 0);
        for _ in 0..46 { b.tick_status(); }
        assert!(!b.can_disarm_charge(1, 2));
        assert!(b.has_ivan_charge(2));
        // The planting owner sees the new bomb without a detector.
        b.warhead_hit(0, 2, 0, 0, Some(WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        }));
        b.tick_status();
        assert_eq!(b.visible_ivan_ticks(3), None);
        b.tick_status();
        assert_eq!(b.visible_ivan_ticks(3), b.ivan_ticks_left(3));
        assert!(b.visible_ivan_ticks(3).is_some());
    }

    #[test]
    fn disarm_tracks_the_object_refuses_ordinary_units_and_clears_only_the_fuse() {
        for kind in [KIND_TANK, KIND_BASE] {
            let mut b = disarm_fixture(2, kind);
            let before = (b.units[0].hp, b.units[1].hp);
            assert!(b.order_disarm_charge(&[1], 2).is_empty());
            b.tick_status();
            b.tick_status();
            assert!(b.disarm_cursor(&[3, 1], 2));
            assert_eq!(b.order_disarm_charge(&[3, 1, 1], 2), &[1]);
            assert_eq!(b.player_order_target(1), Some(crate::battle::OrderTarget::Attack { target: 2 }));
            assert_eq!(b.player_order_target(3), None);
            assert!(!b.can_player_attack(&[1], 4));
            for _ in 0..160 {
                b.tick();
                if !b.has_ivan_charge(2) { break; }
            }
            assert!(!b.has_ivan_charge(2));
            assert_eq!(b.agents[0].cooldown, 20);
            assert_eq!(b.player_order_target(1), None);
            assert_eq!((b.units[0].hp, b.units[1].hp), before);
            assert_eq!(b.units[1].side, SIDE_PLAYER);
            assert!(b.order_disarm_charge(&[1], 2).is_empty());
        }
    }

    #[test]
    fn disarm_rechecks_its_contact_weapon_and_cancels_on_stop_or_lost_charge() {
        let mut b = disarm_fixture(4, KIND_TANK);
        b.tick_status();
        b.tick_status();
        let before = b.units[1].hp;
        b.agents[0].ballistics[0].contact_fire_up = 5;
        assert_eq!(b.order_disarm_charge(&[1], 2), &[1]);
        b.tick();
        assert!(b.has_ivan_charge(2));
        b.stop(&[1]);
        for _ in 0..8 { b.tick(); }
        assert!(b.has_ivan_charge(2));
        assert_eq!(b.order_disarm_charge(&[1], 2), &[1]);
        b.warhead_hit(0, 1, 0, 0, None);
        b.tick();
        assert_eq!(b.player_order_target(1), None);
        assert_eq!(b.units[1].hp, before);
        b.warhead_hit(3, 1, 0, 0, Some(WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        }));
        b.tick_status();
        b.tick_status();
        assert!(b.configure_warhead(1, 0, WarheadEffects::default()));
        assert!(!b.can_disarm_charge(1, 2));
    }

    #[test]
    fn disarm_cursor_keeps_first_on_equal_rank_and_distance_and_rejects_self_shots() {
        let mut b = disarm_fixture(4, KIND_TANK);
        b.tick_status();
        b.tick_status();
        assert!(b.configure(3, bomber_spec(2)));
        b.units[2].x = 6;
        b.units[2].y = 5;
        assert!(b.disarm_cursor(&[1, 3], 2));
        assert!(!b.disarm_cursor(&[3, 1], 2));
        b.warhead_hit(3, 0, 0, 0, Some(WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        }));
        b.tick_status();
        b.tick_status();
        assert!(b.disarm_cursor(&[1], 1));
        assert!(b.order_disarm_charge(&[1], 1).is_empty());
    }

    #[test]
    fn plant_order_replaces_an_idle_visit_before_the_first_step() {
        let mut b = Battle::new(12, 12, vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 8, 4),
            u(2, SIDE_ENEMY, KIND_BASE, 3, 4),
        ], open(12, 12));
        b.set_campaign(true);
        b.seed_scenario(3);
        b.set_infantry_attack_ticks(14);
        assert!(b.configure(1, bomber_spec(1)));
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_warhead(1, 0, WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        }));
        b.seed_infantry_spots(&[(1, 0)]);
        b.agents[0].scan.visit = 90;
        assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
        assert_eq!(b.agents[0].scan.visit, 1);
        let mut rng = b.scenario_rng.clone();
        let next = 15 + rng.range(0..=2);
        b.tick = 1;
        b.tick_cooldowns();
        assert_eq!(b.agents[0].scan.visit, next);
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn close_attack_visits_use_the_planar_center_before_advancing() {
        for (gap, range, close, half) in [
            (1, 2, false, false),
            (2, 2, false, true),
            (3, 2, false, true),
            (4, 2, false, false),
            (2, 3, false, false),
            (2, 3, true, true),
        ] {
            let mut b = Battle::new(12, 12, vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 4 + gap),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 4),
            ], open(12, 12));
            b.set_campaign(true);
            b.seed_scenario(3);
            b.set_infantry_attack_ticks(14);
            assert!(b.reserve_structure(2, 3, 1));
            assert!(b.configure(1, bomber_spec(range)));
            assert!(b.configure_motion(1, 100));
            assert!(b.configure_close_range(1, close));
            b.seed_infantry_spots(&[(1, 0)]);
            b.attack(&[1], 2);
            let mut rng = b.scenario_rng.clone();
            let period = 14 + rng.range(0..=2);
            b.tick = 1;
            b.tick_cooldowns();
            assert_eq!(b.agents[0].scan.visit, 1 + if half { period / 2 } else { period });
            assert_eq!(b.scenario_rng, rng);
        }
    }

    #[test]
    fn a_stationary_plant_uses_direct_reach_but_an_approach_finishes_its_walk() {
        let mut b = Battle::new(12, 12, vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 7),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 4),
        ], open(12, 12));
        assert!(b.reserve_structure(2, 3, 2));
        let mut spec = bomber_spec(1);
        spec.range_256 = 384;
        assert!(b.configure(1, spec));
        assert!(b.configure_warhead(1, 0, WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        }));
        b.agents[0].ballistics[0].cell_rangefinding = true;
        assert!(b.ivan_in_range(0, 1));
        b.agents[0].maneuver = Maneuver::ChargeApproach { target: 2 };
        assert!(!b.ivan_in_range(0, 1));
        b.agents[0].spec.as_mut().unwrap().range_256 = 640;
        assert!(b.ivan_in_range(0, 1));
        b.agents[0].spec.as_mut().unwrap().range_256 = 384;
        b.clear_maneuver(0);
        assert!(b.ivan_in_range(0, 1));
    }

    fn ranged_planter(from: (i32, i32)) -> Battle {
        let mut b = Battle::new(16, 16, vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, from.0, from.1),
            u(2, SIDE_ENEMY, KIND_BASE, 5, 5),
        ], open(16, 16));
        assert!(b.reserve_structure(2, 3, 2));
        let mut spec = bomber_spec(2);
        spec.range_256 = 640;
        assert!(b.configure(1, spec));
        assert!(b.configure_warhead(1, 0, WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        }));
        assert!(b.configure_motion(1, 1));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Foot));
        b.agents[0].ballistics[0].cell_rangefinding = true;
        b
    }

    #[test]
    fn ranged_planter_projects_before_rounding_the_foundation_center() {
        for (start, goal) in [((10, 5), (8, 5)), ((5, 10), (6, 8))] {
            let mut b = ranged_planter(start);
            assert_eq!(b.ivan_chase_goal(0, 1), Some(goal));
            assert_eq!(b.ivan_chase_goal(0, 1), Some(goal));
        }
        let mut stationary = ranged_planter((9, 6));
        assert!(stationary.ivan_in_range(0, 1));
        assert_eq!(stationary.ivan_chase_goal(0, 1), None);
    }

    #[test]
    fn a_blocked_firing_cell_is_replaced_without_retargeting() {
        let mut b = ranged_planter((10, 5));
        assert_eq!(b.ivan_chase_goal(0, 1), Some((8, 5)));
        let mut mask = vec![true; 16 * 16];
        mask[5 * 16 + 8] = false;
        assert!(b.set_playable(mask));
        let next = b.ivan_chase_goal(0, 1).expect("open alternative");
        assert_ne!(next, (8, 5));
        assert!(b.cell_playable(next.0, next.1));
    }

    #[test]
    fn contact_routes_follow_the_victim_instead_of_the_first_open_ring_cell() {
        for ((x, y), goal) in [
            ((10, 5), (6, 5)),
            ((5, 10), (5, 6)),
            ((0, 5), (4, 5)),
            ((5, 0), (5, 4)),
        ] {
            let mut b = Battle::new(12, 12, vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, x, y),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 5),
            ], open(12, 12));
            assert!(b.configure(1, bomber_spec(1)));
            assert!(b.configure_warhead(1, 0, WarheadEffects {
                ivan_bomb: true, ..WarheadEffects::default()
            }));
            assert_eq!(b.ivan_chase_goal(0, 1), Some(goal));
            assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
            for _ in 0..32 {
                b.tick();
                if b.has_ivan_charge(2) { break; }
            }
            assert!(b.has_ivan_charge(2));
            assert_eq!((b.units[0].x, b.units[0].y), goal);
        }
    }

    #[test]
    fn charge_reaches_the_configured_outer_ring_only() {
        let mut b = Battle::new(
            13,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 10, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 11, 0),
            ],
            open(13, 1),
        );
        b.set_ivan_detonation([1000; 11], 10 * 256, 1000);
        let center = b.index_of(1).unwrap();
        b.ivan_detonate(center, 0, SIDE_PLAYER, 10);
        assert_eq!(b.units[b.index_of(2).unwrap()].hp, default_hp(KIND_INFANTRY) - 10);
        assert_eq!(b.units[b.index_of(3).unwrap()].hp, default_hp(KIND_INFANTRY));
    }

    #[test]
    fn explicit_charge_turns_and_arms_at_the_far_wall() {
        let mut b = Battle::new(12, 9, vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 8, 4),
            u(2, SIDE_ENEMY, KIND_BASE, 5, 3),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        ], open(12, 9));
        assert!(b.reserve_structure(2, 3, 2));
        assert!(b.configure(1, bomber_spec(1)));
        assert!(b.configure_warhead(1, 0, WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        }));
        assert!(b.configure_body_turn(1, 720));
        assert!(b.seed_body_yaw(1, 64));
        assert!(!b.can_plant_charge(1, 1));
        assert_eq!(b.order_place_bomb(&[3], 2, false), 0);
        assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
        let hp = b.units[b.index_of(2).unwrap()].hp;
        for _ in 0..24 {
            b.tick();
            if b.has_ivan_charge(2) { break; }
        }
        assert!(b.has_ivan_charge(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].hp, hp);
        assert!(!b.can_plant_charge(1, 2));
    }

    #[test]
    fn arming_action_needs_continuous_contact_and_restarts_after_stop() {
        let mut b = Battle::new(12, 8, vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 3),
        ], open(12, 8));
        assert!(b.configure(1, bomber_spec(1)));
        assert!(b.configure_warhead(1, 0, WarheadEffects {
            ivan_bomb: true, ..WarheadEffects::default()
        }));
        b.agents[0].ballistics[0].contact_fire_up = 6;
        assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
        for stage in 0..4 {
            b.tick();
            assert_eq!(b.infantry_fire_frame(1), Some(stage));
            assert!(!b.has_ivan_charge(2));
        }
        b.stop(&[1]);
        b.tick();
        assert_eq!(b.infantry_fire_frame(1), None);
        assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
        for _ in 0..6 {
            b.tick();
            assert!(!b.has_ivan_charge(2));
        }
        b.tick();
        assert!(b.has_ivan_charge(2));
    }

    #[test]
    fn footprint_range_lets_edge_plant_on_wide_base() {
        let mut b = Battle::new(
            12,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 2),
            ],
            open(12, 8),
        );
        assert!(b.configure(1, bomber_spec(5)));
        assert!(b.configure_warhead(
            1,
            0,
            WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            },
        ));
        assert!(b.reserve_structure(2, 3, 2));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(b.ivan_in_range(ai, ti), "direct reach includes the foundation");
        b.agents[ai].ballistics[0].style = 1;
        assert!(!b.ivan_in_range(ai, ti), "an arc must reach the centre");
        b.agents[ai].ballistics[0].style = 0;
        b.agents[ai].move_cooldown = 1;
        assert!(!b.ivan_in_range(ai, ti), "do not plant from a reserved cell");

        let mut far = Battle::new(
            16,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
                u(2, SIDE_ENEMY, KIND_BASE, 10, 2),
            ],
            open(16, 8),
        );
        assert!(far.configure(1, bomber_spec(5)));
        assert!(far.configure_warhead(
            1,
            0,
            WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            },
        ));
        assert!(far.reserve_structure(2, 3, 2));
        let ai = far.index_of(1).unwrap();
        let ti = far.index_of(2).unwrap();
        assert!(!far.ivan_in_range(ai, ti));
        far.agents[ai].order = Order::Attack { target: 2 };
        assert!(
            far.ivan_chase_goal(ai, ti).is_some(),
            "out-of-range Ivan must chase"
        );
    }

    #[test]
    fn plant_stops_attack_and_fuse_survives_planter_death() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            ],
            open(8, 4),
        );
        b.set_combat_damage(CombatDamage {
            ivan_timed_delay: 5,
            ivan_damage: 50,
            ..CombatDamage::default()
        });
        assert!(b.configure(1, bomber_spec(5)));
        assert!(b.configure_warhead(
            1,
            0,
            WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            },
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        b.agents[ai].order = Order::Attack { target: 2 };
        let r = b.warhead_hit(
            ai,
            ti,
            0,
            0,
            Some(WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            }),
        );
        assert!(!r.detonate_normally);
        assert!(b.has_ivan_charge(2));
        assert!(
            matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
            "FireOnce stop after plant"
        );
        assert_eq!(b.ivan_ticks_left(2), Some(5));
        // Kill planter; charge must remain.
        let pi = b.index_of(1).unwrap();
        b.units[pi].hp = 0;
        b.status_forget(1);
        assert!(b.has_ivan_charge(2), "charge survives planter death");
        assert_eq!(b.ivan_ticks_left(2), Some(5));
    }

    #[test]
    fn fuse_splash_hurts_neighbor() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open(8, 4),
        );
        b.set_combat_damage(CombatDamage {
            ivan_timed_delay: 1,
            ivan_damage: 80,
            ..CombatDamage::default()
        });
        b.set_ivan_detonation([1000; 11], 384, 250);
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        let r = b.warhead_hit(
            ai,
            ti,
            0,
            0,
            Some(WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            }),
        );
        assert!(r.applied_special);
        assert!(b.has_ivan_charge(2));
        // Re-arm fuse to 1 tick (plant used combat delay=1 already; tick once).
        let neighbor_before = b.units[b.index_of(3).unwrap()].hp;
        b.tick_status();
        assert!(!b.has_ivan_charge(2));
        let mut blasts = b.combat_visuals().iter().filter(|e| {
            e.kind == crate::battle::CombatVisualKind::ChargeBlast
        });
        let blast = blasts.next().unwrap();
        assert_eq!((blast.target, blast.x, blast.y), (2, 2, 1));
        assert!(blasts.next().is_none());
        let neighbor_after = b.index_of(3).map(|i| b.units[i].hp).unwrap_or(0);
        assert!(
            neighbor_after < neighbor_before,
            "CellSpread must splash neighbor: {neighbor_before} → {neighbor_after}"
        );
    }

    #[test]
    fn already_charged_target_rejects_second_plant() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 1),
            ],
            open(6, 4),
        );
        b.set_combat_damage(CombatDamage {
            ivan_timed_delay: 9,
            ..CombatDamage::default()
        });
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(b
            .warhead_hit(
                ai,
                ti,
                0,
                0,
                Some(WarheadEffects {
                    ivan_bomb: true,
                    ..WarheadEffects::default()
                }),
            )
            .applied_special);
        assert!(b.has_ivan_charge(2));
        let left = b.ivan_ticks_left(2);
        let _ = b.warhead_hit(
            ai,
            ti,
            0,
            0,
            Some(WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            }),
        );
        assert_eq!(b.ivan_ticks_left(2), left, "second plant must not reset fuse");
    }

    #[test]
    fn charged_deaths_clear_all_secondary_occupants_before_compaction() {
        // The dying tank sets off another, lower-id charge. The splash
        // reaches a building on one side and the last infantry row on the other.
        let mut b = Battle::new(
            10,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 1),
                u(3, SIDE_ENEMY, KIND_TANK, 4, 1),
                u(4, SIDE_ENEMY, KIND_TANK, 5, 1),
                u(5, SIDE_PLAYER, KIND_TANK, 9, 1),
                u(6, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
            ],
            open(10, 5),
        );
        assert!(b.reserve_structure(2, 1, 2));
        b.set_combat_damage(CombatDamage {
            ivan_timed_delay: 99,
            ivan_damage: 5000,
            ..CombatDamage::default()
        });
        b.set_ivan_detonation([1000; 11], 256, 1000);
        for target in [3, 4, 5] {
            let bomb = WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            };
            let ti = b.index_of(target).unwrap();
            assert!(b.warhead_hit(0, ti, 0, 0, Some(bomb)).applied_special);
        }
        b.units[3].hp = 0;
        b.cull_dead();

        assert_eq!(
            b.units.iter().map(|u| u.id).collect::<alloc::vec::Vec<_>>(),
            [1, 5]
        );
        assert_eq!(b.structure_size(2), None);
        assert!(!b.has_ivan_charge(3) && !b.has_ivan_charge(4));
        assert_eq!(
            b.ivan_ticks_left(5),
            Some(99),
            "living fuses must not advance"
        );
        for (x, y) in [(3, 1), (3, 2), (4, 1), (5, 1), (6, 1)] {
            assert_eq!(b.occ[b.cell_index(x, y).unwrap()], 0, "occupied at {x},{y}");
        }
        assert_eq!(b.occ[b.cell_index(9, 1).unwrap()], 2);
        assert!(b.reinforce_exact(u(7, SIDE_PLAYER, KIND_TANK, 6, 1), 0));
        let marks = b.occ.clone();
        b.rebuild_occupancy();
        assert_eq!(b.occ, marks);
    }

    #[test]
    fn charged_unit_death_detonates_on_forget() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open(8, 4),
        );
        b.set_combat_damage(CombatDamage {
            ivan_timed_delay: 99,
            ivan_damage: 60,
            ..CombatDamage::default()
        });
        b.set_ivan_detonation([1000; 11], 384, 250);
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(b
            .warhead_hit(
                ai,
                ti,
                0,
                0,
                Some(WarheadEffects {
                    ivan_bomb: true,
                    ..WarheadEffects::default()
                }),
            )
            .applied_special);
        let neighbor_before = b.units[b.index_of(3).unwrap()].hp;
        // Premature death while fuse still running → splash on forget/cull.
        b.units[ti].hp = 0;
        b.status_forget(2);
        assert!(!b.has_ivan_charge(2));
        let neighbor_after = b.index_of(3).map(|i| b.units[i].hp).unwrap_or(0);
        assert!(
            neighbor_after < neighbor_before,
            "death of charged unit must splash"
        );
    }
}
