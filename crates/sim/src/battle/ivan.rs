//! Timed charge placement: footprint-aware chase range, one-hit stop, fuse
//! retention after the planter dies, and splash detonation via bound warhead knobs.
//!
//! Hit-time plant lives in [`super::control::warheads`]; fuse clocks live in
//! [`super::control::status`]. This module owns engage distance, chase goals,
//! and explosion splash. FireOnce stop is applied in `warhead_hit` after plant.

use super::{
    Battle, KIND_BASE, chebyshev, mul_millipercent, primary_weapon, weapon_above_minimum,
};

impl Battle {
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

    /// Chebyshev engage distance: nearest footprint cell for bases, else unit cell.
    pub(super) fn ivan_engage_dist(&self, ui: usize, ti: usize) -> i32 {
        if ui >= self.units.len() || ti >= self.units.len() {
            return i32::MAX;
        }
        let u = self.units[ui];
        let t = self.units[ti];
        if t.kind == KIND_BASE {
            let (w, h) = self
                .footprint(t.id)
                .map(|fp| (fp.w.max(1), fp.h.max(1)))
                .unwrap_or((1, 1));
            dist_to_rect(u.x, u.y, t.x, t.y, w, h)
        } else {
            chebyshev(u.x, u.y, t.x, t.y)
        }
    }

    /// Weapon range in 256ths plus foundation bonus (skipped for large Ivan targets).
    pub(super) fn ivan_range_256(&self, ui: usize, ti: usize) -> i32 {
        if ui >= self.units.len() || ti >= self.units.len() {
            return 0;
        }
        let base = match self.select_engage_weapon(ui, ti) {
            Some((_, w)) => w.range_256,
            None => match self.agents.get(ui).and_then(|a| a.spec.as_ref()) {
                Some(spec) => primary_weapon(spec).range_256,
                None => return 0,
            },
        };
        if base == i32::MAX {
            return i32::MAX;
        }
        base.saturating_add(self.ivan_foundation_bonus_256(ti))
    }

    /// True when an Ivan firer is inside placement range of `ti`.
    pub(super) fn ivan_in_range(&self, ui: usize, ti: usize) -> bool {
        if ui >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        let dist = self.ivan_engage_dist(ui, ti);
        let range = self.ivan_range_256(ui, ti);
        if range == i32::MAX {
            return weapon_above_minimum(self.selected_ballistics_minimum(ui, ti), dist);
        }
        if range <= 0 {
            return false;
        }
        let in_max = i64::from(dist).saturating_mul(256) <= i64::from(range);
        if !in_max {
            return false;
        }
        let minimum = self.selected_ballistics_minimum(ui, ti);
        weapon_above_minimum(minimum, dist)
    }

    /// Chase goal while holding Attack with an Ivan warhead.
    /// `None` when already in range (stand and fire) or the pair is illegal.
    pub(super) fn ivan_chase_goal(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        if !self.ivan_weapon_vs(ui, ti) {
            return None;
        }
        let target = self.units[ti].id;
        if self.has_ivan_charge(target) {
            return None;
        }
        if self.ivan_in_range(ui, ti) {
            return None;
        }
        if self.units[ti].kind == KIND_BASE {
            if self.adjacent_to_capture_target(ui, ti) {
                return None;
            }
            return self.capture_attack_approach_goal(ui, ti);
        }
        Some((self.units[ti].x, self.units[ti].y))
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
                self.abilities_on_damage(vi);
            }
            self.push_campaign_health_change_pre_clear(id, vi, before, after, true);
            if before > 0 && after == 0 {
                self.infantry_fell(vi, self.charge_death);
                self.record_campaign_event(super::CampaignEvent::Destroyed { id, attacker });
                let _ = self.abilities_note_kill(attacker, id, false);
            }
        }
    }

    fn ivan_foundation_bonus_256(&self, ti: usize) -> i32 {
        if ti >= self.units.len() || self.units[ti].kind != KIND_BASE {
            return 0;
        }
        let (w, h) = self
            .footprint(self.units[ti].id)
            .map(|fp| (fp.w.max(1), fp.h.max(1)))
            .unwrap_or((1, 1));
        let sum = w.saturating_add(h);
        // Large foundations skip the (w+h)/4 bonus for Ivan placement.
        if sum > 2 {
            return 0;
        }
        // (w+h)/4 cells in 256ths → (w+h)*64.
        sum.saturating_mul(64)
    }
}

fn dist_to_rect(px: i32, py: i32, bx: i32, by: i32, w: i32, h: i32) -> i32 {
    let x2 = bx.saturating_add(w).saturating_sub(1);
    let y2 = by.saturating_add(h).saturating_sub(1);
    let cx = if px < bx {
        bx
    } else if px > x2 {
        x2
    } else {
        px
    };
    let cy = if py < by {
        by
    } else if py > y2 {
        y2
    } else {
        py
    };
    (px - cx).abs().max((py - cy).abs())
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
        CombatDamage, KIND_INFANTRY, KIND_TANK, Order, SIDE_ENEMY, SIDE_PLAYER, Unit, UnitSpec,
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
        // Footprint edge dist from (0,2) to 3×2@(4,2) is 4; range 5 reaches.
        assert_eq!(b.ivan_engage_dist(ai, ti), 4);
        assert!(b.ivan_in_range(ai, ti), "range 5 reaches footprint edge");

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
