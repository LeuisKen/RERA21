//! Explicit fire at a fixed cell. A cell is never converted to an object ID:
//! fog, a departing victim and a later arrival cannot grant a tracking lock.
use super::{
    Battle, KIND_BASE, MOBILITY_FLY, Order, SIDE_PLAYER, TARGETS_ALL, WeaponRef, kind_stats, naval,
    select_slot, targets_match,
};

impl Battle {
    pub fn can_force_attack(&self, ids: &[u32], target: u32) -> bool {
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        self.winner.is_none()
            && self.units[ti].hp > 0
            && ids.iter().any(|&id| {
                id != target
                    && self.index_of(id).is_some_and(|ui| {
                        self.units[ui].side == SIDE_PLAYER
                            && self.units[ui].hp > 0
                            && !self.is_berserk(id)
                            && self.can_engage_target(ui, ti)
                            && self.tracked_target_visible(ui, ti)
                            && self.hit_damage(ui, ti) > 0
                            && self.agents[ui].special.capacity == 0
                            && !self.charge_weapon_vs(ui, ti)
                    })
            })
    }

    pub(super) fn ground_weapon(&self, ui: usize, x: i32, y: i32) -> Option<(u8, WeaponRef<'_>)> {
        let a = &self.agents[ui];
        let u = self.units[ui];
        if u.side != SIDE_PLAYER
            || u.hp <= 0
            || a.motion.bridge_fall != 0
            || a.special.engineer
            || a.special.capacity > 0
            || a.mobility == MOBILITY_FLY
            || self.is_berserk(u.id)
            || self.factory_delivering(ui)
            || self.building_up(ui)
            || !self.weapon_powered(ui)
        {
            return None;
        }
        let (slot, weapon) = if let Some(spec) = &a.spec {
            let pref = if self.cell_is_water(x, y) {
                naval::sea_slot(&a.naval, &naval::NavalProfile::default(), false)
            } else {
                naval::land_slot(a.naval.land)
            };
            select_slot(spec, pref, a.naval.promoted, |w| {
                w.damage > 0 && w.range_256 > 0 && targets_match(w.targets, false)
            })?
        } else {
            let stats = kind_stats(u.kind);
            if stats.damage <= 0 || stats.range <= 0 {
                return None;
            }
            (
                0,
                WeaponRef {
                    damage: stats.damage,
                    range_256: stats.range * 256,
                    rof: stats.cooldown,
                    verses: &[1000; 11],
                    targets: TARGETS_ALL,
                },
            )
        };
        if self.is_drain_weapon(u.id, slot) || self.warhead_effects(u.id, slot).ivan_bomb {
            return None;
        }
        Some((slot, weapon))
    }

    /// None means the command cannot be issued. Some(false) means move
    /// into range before firing, retaining the cursor's fixed destination.
    pub fn ground_attack_reach(&self, ids: &[u32], x: i32, y: i32) -> Option<bool> {
        if self.winner.is_some() || !self.in_bounds(x, y) || !self.player_dest_playable(x, y) {
            return None;
        }
        ids.iter().find_map(|&id| {
            let ui = self.index_of(id)?;
            self.ground_weapon(ui, x, y)?;
            Some(ids.len() == 1 && self.in_ground_range(ui, x, y))
        })
    }

    pub(super) fn in_ground_range(&self, ui: usize, x: i32, y: i32) -> bool {
        let Some((slot, w)) = self.ground_weapon(ui, x, y) else {
            return false;
        };
        let a = &self.agents[ui];
        let gun = a.ballistics[usize::from(slot)];
        let origin = self.surface_position_at(ui).0;
        let dest = self.ground_aim_point(x, y);
        let range = a.target_range(w.range_256, false);
        if !Self::cell_reach_from(origin, dest).allows(range, gun.minimum_256, gun.style == 1) {
            return false;
        }
        if !gun.subject_to_cliffs && !gun.subject_to_walls {
            return true;
        }
        let u = self.units[ui];
        let m = &a.motion;
        let from = if a.move_cooldown != 0 && self.is_ground_drive(ui) {
            (i32::from(m.from_x), i32::from(m.from_y), m.from_bridge)
        } else {
            (u.x, u.y, self.unit_on_bridge(u.id))
        };
        self.clear_to_cell(from.0, from.1, from.2, (x, y), gun)
    }

    pub(super) fn order_ground_one(&mut self, id: u32, x: i32, y: i32) -> bool {
        if self.ground_attack_reach(&[id], x, y).is_none() {
            return false;
        }
        self.cancel_boarding(&[id]);
        self.cancel_capture(&[id]);
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        self.assign_attack_order(ui, Order::AttackGround { x, y });
        let a = &mut self.agents[ui];
        a.garrison_target = None;
        a.sleeping = false;
        a.hunting = false;
        true
    }

    pub(super) fn ground_firing_destination(
        &mut self,
        ui: usize,
        x: i32,
        y: i32,
    ) -> Option<(i32, i32)> {
        let Some((slot, weapon)) = self.ground_weapon(ui, x, y) else {
            self.agents[ui].order = Order::Idle;
            return None;
        };
        let gun = self.agents[ui].ballistics[usize::from(slot)];
        let range = self.agents[ui].target_range(weapon.range_256, false);
        if self.in_ground_range(ui, x, y) || self.is_braced(ui) || self.units[ui].kind == KIND_BASE
        {
            self.agents[ui].firing_goal = None;
            return None;
        }
        self.seek_ground_firing_cell(ui, self.ground_aim_point(x, y), range, gun)
    }

    pub(super) fn collect_ground_shot(&mut self, ui: usize, x: i32, y: i32) {
        if self.agents[ui].cooldown != 0 || !self.in_ground_range(ui, x, y) {
            return;
        }
        if let Some((slot, _)) = self.ground_weapon(ui, x, y)
            && self.turret_slot_ready(ui, slot)
            && (self.agents[ui].ballistics[usize::from(slot)].omni_fire || self.body_facing_cell(ui, x, y))
        {
            self.collect_shot(ui, 0, x, y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{Ballistics, KIND_TANK, OrderTarget, SIDE_ENEMY, Unit};
    use crate::orders::{OrderFocus, OrderKind, OrderSpec};
    use alloc::vec;

    fn scene() -> Battle {
        let tank = |id, side, x, y| Unit {
            id,
            side,
            kind: KIND_TANK,
            x,
            y,
            hp: 240,
        };
        let mut b = Battle::new(
            20,
            20,
            vec![
                tank(1, SIDE_PLAYER, 2, 2),
                tank(2, SIDE_PLAYER, 4, 2),
                tank(3, SIDE_ENEMY, 18, 18),
            ],
            vec![false; 400],
        );
        let mut gun = Ballistics::default();
        gun.affects_allies = true;
        assert!(b.configure_ballistics(1, gun, Ballistics::default()));
        b
    }

    #[test]
    fn force_is_explicit_and_survives_the_launch_pass() {
        let mut b = scene();
        assert!(!b.can_player_attack(&[1], 2));
        assert!(!b.can_force_attack(&[2], 2));
        assert!(b.can_force_attack(&[1], 2));
        assert_eq!(b.order_force_attack(&[1], 2, false), 1);
        b.tick();
        assert!(b.shots().iter().any(|s| s.from == 1 && s.to == 2));
        assert!(b.units[1].hp < 240);
        assert!(!b.combat_may_target(1, 0));
        assert_eq!(
            b.player_order_target(1),
            Some(OrderTarget::Attack { target: 2 })
        );
        b.order_stop(&[1]);
        assert!(!b.directed_fire(0, 1));
    }

    #[test]
    fn force_cell_keeps_a_fixed_target_through_queue_fire_and_stop() {
        let mut b = scene();
        let focus = |x| OrderSpec {
            kind: OrderKind::ForceAttack,
            focus: OrderFocus::Cell { x, y: 3 },
            queued: true,
        };
        assert_eq!(b.ground_attack_reach(&[1], 3, 3), Some(true));
        assert_eq!(b.ground_attack_reach(&[1], 16, 3), Some(false));
        assert_eq!(b.ground_attack_reach(&[3], 3, 3), None);
        assert_eq!(b.issue_player_orders(&[1], focus(-1)), 0);
        assert_eq!(b.issue_player_orders(&[1], focus(3)), 1);
        assert_eq!(b.unit_order_depth(1), 1);
        b.tick();
        assert_eq!(b.unit_order_depth(1), 0);
        assert!(b.shots().iter().all(|s| s.from != 1));
        b.tick();
        assert_eq!(
            b.player_order_target(1),
            Some(OrderTarget::AttackGround { x: 3, y: 3 })
        );
        assert!(
            b.shots()
                .iter()
                .any(|s| (s.from, s.to, s.tx, s.ty) == (1, 0, 3, 3))
        );
        assert_eq!(b.units[1].hp, 240);
        b.order_stop(&[1]);
        assert_eq!(b.player_order_target(1), None);
    }

    #[test]
    fn cell_splash_is_resolved_at_impact_not_by_a_lock_on_the_occupant() {
        let mut b = scene();
        let mut gun = Ballistics::default();
        gun.spread_256 = 256;
        gun.affects_allies = true;
        assert!(b.configure_ballistics(1, gun, Ballistics::default()));
        let spec = OrderSpec::immediate(OrderKind::ForceAttack, OrderFocus::Cell { x: 4, y: 2 });
        assert_eq!(b.issue_player_orders(&[1], spec), 1);
        b.tick();
        assert!(b.shots().iter().any(|s| s.from == 1 && s.to == 0));
        assert!(b.units[1].hp < 240);
        assert_eq!(
            b.player_order_target(1),
            Some(OrderTarget::AttackGround { x: 4, y: 2 })
        );
    }
}
