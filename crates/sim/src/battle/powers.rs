//! Superweapon settlement kernel: cell damage, crush/destroy, permanent capture,
//! exact-cell relocate, and ground occupancy queries.
//!
//! Registration (integrator): add `mod powers;` under `battle.rs`.
//!
//! Iron Curtain / Force Shield arm [`Battle::status_set_invulnerable`] so ordinary
//! `detonate_flight` and [`Battle::power_damage`] both skip shielded units.
//! Chrono warp-out should also arm that clock for the hold duration.

use alloc::vec::Vec;

use super::{
    Battle, CampaignEvent, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, MOBILITY_LAND, Order, SIDE_ALLY,
    SIDE_ENEMY, SIDE_PLAYER,
};

/// Soft cap on scratch occupant / victim ids reused across power detonations.
const POWER_SCRATCH: usize = 64;

impl Battle {
    /// Map bounds probe for support / superweapon targeting.
    pub fn power_in_bounds(&self, x: i32, y: i32) -> bool {
        self.in_bounds(x, y)
    }

    /// Living ground-layer occupant id at `(x, y)`, else air if ground empty.
    pub fn power_occupant(&self, x: i32, y: i32) -> Option<u32> {
        let ci = self.cell_index(x, y)?;
        let ground = self.layer_mark(ci, MOBILITY_LAND);
        if ground != 0 {
            let ui = usize::from(ground.saturating_sub(1));
            if ui < self.units.len() && self.units[ui].hp > 0 {
                return Some(self.units[ui].id);
            }
        }
        let air = self.layer_mark(ci, MOBILITY_FLY);
        if air != 0 {
            let ui = usize::from(air.saturating_sub(1));
            if ui < self.units.len() && self.units[ui].hp > 0 {
                return Some(self.units[ui].id);
            }
        }
        None
    }

    /// Append living unit ids whose origin cell is `(x, y)` (stable id order).
    /// Buildings occupying the cell via footprint also qualify when the origin matches
    /// or the footprint covers the cell.
    pub fn power_units_at(&self, x: i32, y: i32, out: &mut Vec<u32>) {
        out.clear();
        if !self.in_bounds(x, y) {
            return;
        }
        for u in &self.units {
            if u.hp <= 0 {
                continue;
            }
            if u.x == x && u.y == y {
                out.push(u.id);
                continue;
            }
            if u.kind != KIND_BASE {
                continue;
            }
            if let Some((w, h)) = self.structure_size(u.id) {
                if x >= u.x && y >= u.y && x < u.x.saturating_add(w) && y < u.y.saturating_add(h) {
                    out.push(u.id);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Whether the living unit carries the organic naval flag.
    pub fn power_organic(&self, id: u32) -> bool {
        match self.index_of(id) {
            Some(i) if self.units[i].hp > 0 => self.agents[i].naval.organic,
            _ => false,
        }
    }

    /// Whether the living unit is currently mind-controlled.
    pub fn power_controlled(&self, id: u32) -> bool {
        self.is_controlled(id)
    }

    /// Apply positive HP damage to living `id`. Returns applied amount.
    /// `ignore_defenses` deals raw damage (no verses).
    /// `firer_id == 0` is source-free (seat from `firer_side` only — often 0);
    /// a living player-0 unit uses `firer_id != 0` with `firer_side == 0`.
    /// Iron Curtain / Force Shield / chrono warp (`status_invulnerable`) block all hits.
    /// Settles wound + reveal + campaign health once per real HP drop.
    pub fn power_damage(
        &mut self,
        id: u32,
        amount: i32,
        firer_id: u32,
        firer_side: u8,
        ignore_defenses: bool,
    ) -> i32 {
        if self.winner.is_some() || amount <= 0 {
            return 0;
        }
        if self.status_invulnerable(id) {
            return 0;
        }
        let Some(ui) = self.index_of(id) else {
            return 0;
        };
        if self.units[ui].hp <= 0 {
            return 0;
        }
        let applied = if ignore_defenses {
            amount
        } else {
            // No armor/verses table here — caller already scaled; treat as final.
            amount
        };
        if applied <= 0 {
            return 0;
        }
        let before = self.units[ui].hp;
        let after = before.saturating_sub(applied).max(0);
        let dealt = before.saturating_sub(after);
        if dealt == 0 {
            return 0;
        }
        self.units[ui].hp = after;
        // Sourced wound once per real HP drop.
        // firer_id 0 = source-free (seat from caller, often 0); living player-0 keeps id≠0.
        let seat = if firer_id == 0 {
            firer_side
        } else if self
            .index_of(firer_id)
            .is_some_and(|i| self.units[i].hp > 0)
        {
            self.wound_firer_side(firer_id)
        } else {
            // Dead / missing firer: keep caller snapshot seat (DoT / SW attribution).
            firer_side
        };
        self.push_combat_wound(id, firer_id, seat, dealt);
        // Immediate cloak / disguise reveal (SW may fire outside projectile drain).
        self.abilities_on_damage_id(id);
        self.push_campaign_health_change(id, ui, before, after, true);
        if before > 0 && after <= 0 {
            // Living→dead once; missing firer keeps attacker id 0 (source-free).
            self.record_campaign_event(CampaignEvent::Destroyed {
                id,
                attacker: firer_id,
            });
            let _ = self.abilities_note_kill(firer_id, id, false);
        }
        dealt
    }

    /// Arm iron-curtain / force-shield invulnerability until absolute tick `until`
    /// (exclusive). Ordinary projectiles and [`Self::power_damage`] both respect it.
    pub fn power_arm_invulnerable(&mut self, id: u32, until: u32) -> bool {
        self.status_set_invulnerable(id, until)
    }

    /// Clear invulnerability for `id` (chrono settle / shield expiry hand-off).
    pub fn power_clear_invulnerable(&mut self, id: u32) -> bool {
        if self.index_of(id).is_none() {
            return false;
        }
        // Expire immediately by setting until = current tick.
        self.status_set_invulnerable(id, self.tick)
    }

    /// Lethal genetic-mutator hit: queue delayed mutant birth when animation is bound.
    /// Call after HP reaches 0 while the corpse row is still present.
    /// Returns whether a mutation job was enqueued (caller may still spawn immediately).
    pub fn power_mutate_death(
        &mut self,
        id: u32,
        eligible: bool,
        sub_cell: u8,
        on_bridge: bool,
    ) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].kind != KIND_INFANTRY {
            return false;
        }
        self.abilities_on_mutate_death(id, eligible, sub_cell, on_bridge)
    }

    /// Apply positive damage to the living unit covering `(x, y)` (ground then air).
    pub fn power_damage_cell(
        &mut self,
        x: i32,
        y: i32,
        amount: i32,
        firer_id: u32,
        firer_side: u8,
        ignore_defenses: bool,
    ) -> i32 {
        let Some(id) = self.power_occupant(x, y) else {
            return 0;
        };
        self.power_damage(id, amount, firer_id, firer_side, ignore_defenses)
    }

    /// Splash damage around `(x, y)` with Chebyshev radius `radius` cells.
    /// `edge_1000` scales edge cells (1000 = full). Victims collected into a
    /// bounded scratch then damaged in ascending id order.
    pub fn power_splash(
        &mut self,
        x: i32,
        y: i32,
        radius: i32,
        center_damage: i32,
        edge_1000: u16,
        firer_id: u32,
        firer_side: u8,
        ignore_defenses: bool,
        scratch: &mut Vec<u32>,
    ) -> i32 {
        if self.winner.is_some() || center_damage <= 0 || radius < 0 {
            return 0;
        }
        scratch.clear();
        let r = radius.min(16);
        let mut cell_ids = core::mem::take(&mut self.order_ids);
        for dy in -r..=r {
            for dx in -r..=r {
                let cx = x.saturating_add(dx);
                let cy = y.saturating_add(dy);
                self.power_units_at(cx, cy, &mut cell_ids);
                for &id in &cell_ids {
                    if scratch.len() >= POWER_SCRATCH {
                        break;
                    }
                    if !scratch.contains(&id) {
                        scratch.push(id);
                    }
                }
                cell_ids.clear();
            }
        }
        self.order_ids = cell_ids;
        scratch.sort_unstable();
        scratch.dedup();
        let mut total = 0i32;
        for &id in scratch.iter() {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            if self.units[ui].hp <= 0 {
                continue;
            }
            let dist = (self.units[ui].x - x)
                .abs()
                .max((self.units[ui].y - y).abs());
            if dist > r {
                continue;
            }
            let dmg = if dist == 0 || r == 0 {
                center_damage
            } else {
                let edge = i32::from(edge_1000).min(1000);
                let t = (r - dist).saturating_mul(1000) / r;
                let scale = edge + (1000 - edge).saturating_mul(t) / 1000;
                center_damage.saturating_mul(scale) / 1000
            };
            total = total.saturating_add(self.power_damage(
                id,
                dmg,
                firer_id,
                firer_side,
                ignore_defenses,
            ));
        }
        total
    }

    /// Force-kill a living unit (organic under Iron Curtain, chrono crush, etc.).
    /// `firer_id == 0` records source-free Destroyed in campaign (seat 0).
    /// Non-zero firer keeps its living seat (player-0 stays `firer_id != 0`).
    pub fn power_destroy(&mut self, id: u32, firer_id: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        let before = self.units[ui].hp;
        self.units[ui].hp = 0;
        let seat = self.wound_firer_side(firer_id);
        self.push_combat_wound(id, firer_id, seat, before);
        self.abilities_on_damage_id(id);
        self.push_campaign_health_change(id, ui, before, 0, true);
        self.record_campaign_event(CampaignEvent::Destroyed {
            id,
            attacker: firer_id,
        });
        let _ = self.abilities_note_kill(firer_id, id, false);
        true
    }

    /// Permanent house transfer (Psychic Dominator). Clears temporary MC links first.
    /// Rejects neutral / invalid sides. Returns whether the living unit flipped or
    /// was already on `side`.
    pub fn power_capture(&mut self, id: u32, side: u8) -> bool {
        if self.winner.is_some() || !capture_side_ok(side) {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[ui].kind == KIND_BASE {
            return false;
        }
        if self.agents[ui].mobility == MOBILITY_FLY {
            return false;
        }
        if self.is_carried(id) {
            return false;
        }
        // Drop any temporary mind-control link on this victim (keeps current side).
        if self.is_controlled(id) {
            self.detach_scenario_control(&[id]);
        }
        let batch = [id];
        self.cancel_boarding(&batch);
        self.cancel_capture(&batch);
        self.cancel_garrison(&batch);
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        self.clear_scenario_orders(ui);
        let changed = self.units[ui].side != side;
        self.units[ui].side = side;
        if changed {
            self.record_campaign_event(CampaignEvent::OwnerChanged { id });
        }
        true
    }

    /// Exact-cell relocate for chrono settle (any living mobile unit, not worker-gated).
    /// Destination must be in-bounds, terrain-passable, ground layer free (or self).
    pub fn power_relocate(&mut self, id: u32, x: i32, y: i32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let u = self.units[ui];
        if u.hp <= 0 || u.kind == KIND_BASE || !self.unit_mobile(ui) {
            return false;
        }
        let mode = self.agents[ui].mobility;
        if mode == MOBILITY_FLY {
            return false;
        }
        if self.is_carried(id) {
            return false;
        }
        if u.x == x && u.y == y {
            return true;
        }
        if !self.in_bounds(x, y) || !self.terrain_passable(x, y, mode) {
            return false;
        }
        self.ensure_occupancy();
        let Some(ci) = self.cell_index(x, y) else {
            return false;
        };
        let occ = self.layer_mark(ci, mode);
        if occ != 0 {
            let oi = usize::from(occ.saturating_sub(1));
            if oi != ui {
                return false;
            }
        }
        self.leave_stance(ui);
        self.clear_scenario_orders(ui);
        self.occ_clear_unit_cells(ui);
        self.units[ui].x = x;
        self.units[ui].y = y;
        self.set_layer_mark(ci, mode, (ui as u16).saturating_add(1));
        self.occ_dirty = false;
        let batch = [id];
        self.cancel_boarding(&batch);
        self.cancel_capture(&batch);
        self.cancel_garrison(&batch);
        self.invalidate_targeting_index();
        true
    }

    /// Crush every living ground unit on `(x, y)` except `except` (chrono arrival).
    pub fn power_crush_at(&mut self, x: i32, y: i32, except: u32, firer_id: u32) {
        if self.winner.is_some() {
            return;
        }
        self.order_ids.clear();
        for u in &self.units {
            if u.hp <= 0 || u.id == except || u.kind == KIND_BASE {
                continue;
            }
            if u.x == x && u.y == y {
                self.order_ids.push(u.id);
            }
        }
        let doomed = core::mem::take(&mut self.order_ids);
        for id in doomed {
            let _ = self.power_destroy(id, firer_id);
        }
    }

    /// Clear orders on a living unit (chrono warp-out hold).
    pub fn power_clear_orders(&mut self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        self.clear_scenario_orders(ui);
        self.agents[ui].order = Order::Idle;
        true
    }

    /// Campaign hunt flag for Psychic Dominator captures (`queueAiHunt` stand-in).
    pub fn power_set_hunt(&mut self, id: u32, hunt: bool) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        self.agents[ui].hunting = hunt;
        if hunt {
            self.agents[ui].sleeping = false;
        }
        true
    }

    /// Collect living unit ids within Chebyshev `radius` of `(x, y)` (stable id order).
    pub fn power_units_ring(&self, x: i32, y: i32, radius: i32, out: &mut Vec<u32>) {
        out.clear();
        if radius < 0 {
            return;
        }
        let r = radius.min(16);
        for u in &self.units {
            if u.hp <= 0 {
                continue;
            }
            let dist = (u.x - x).abs().max((u.y - y).abs());
            if dist <= r {
                out.push(u.id);
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Damage with optional warhead verses (millipercent, armor index 0..=10).
    /// Empty `verses` → raw `amount`. Armor from bound [`UnitSpec`], else 0.
    pub fn power_damage_versed(
        &mut self,
        id: u32,
        amount: i32,
        firer_id: u32,
        firer_side: u8,
        verses: &[i32],
    ) -> i32 {
        if amount <= 0 {
            return 0;
        }
        let scaled = if verses.is_empty() {
            amount
        } else {
            let Some(ui) = self.index_of(id) else {
                return 0;
            };
            let armor = self.agents[ui]
                .spec
                .map(|s| usize::from(s.armor.min(10)))
                .unwrap_or(0);
            let verse = verses.get(armor).copied().unwrap_or(1000).max(0);
            // millipercent: 1000 = 100%.
            (i64::from(amount) * i64::from(verse) / 1000).min(i64::from(i32::MAX)) as i32
        };
        self.power_damage(id, scaled, firer_id, firer_side, true)
    }
}

fn capture_side_ok(side: u8) -> bool {
    matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{Special, Unit, UnitSpec, KIND_TANK};
    use alloc::vec;

    fn open(units: Vec<Unit>) -> Battle {
        let n = (12 * 12) as usize;
        let mut b = Battle::new(12, 12, units, vec![false; n]);
        b.set_campaign(true);
        b
    }

    #[test]
    fn damage_and_destroy_and_occupant() {
        let mut b = open(vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 3,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        assert_eq!(b.power_occupant(3, 3), Some(1));
        assert_eq!(b.power_damage(1, 40, 2, SIDE_PLAYER, true), 40);
        assert_eq!(b.units()[0].hp, 60);
        assert!(b.power_destroy(1, 2));
        assert_eq!(b.units()[0].hp, 0);
    }

    #[test]
    fn invulnerable_blocks_power_damage() {
        let mut b = open(vec![Unit {
            id: 1,
            side: SIDE_ENEMY,
            x: 3,
            y: 3,
            hp: 100,
            kind: KIND_TANK,
        }]);
        assert!(b.power_arm_invulnerable(1, 100));
        assert_eq!(b.power_damage(1, 50, 0, SIDE_PLAYER, true), 0);
        assert_eq!(b.units()[0].hp, 100);
        assert!(b.power_clear_invulnerable(1));
        assert_eq!(b.power_damage(1, 50, 0, SIDE_PLAYER, true), 50);
        assert_eq!(b.units()[0].hp, 50);
    }

    #[test]
    fn capture_flips_side_and_relocate_moves() {
        let mut b = open(vec![Unit {
            id: 1,
            side: SIDE_ENEMY,
            x: 2,
            y: 2,
            hp: 100,
            kind: KIND_INFANTRY,
        }]);
        assert!(b.power_capture(1, SIDE_PLAYER));
        assert_eq!(b.units()[0].side, SIDE_PLAYER);
        assert!(b.power_relocate(1, 5, 5));
        assert_eq!((b.units()[0].x, b.units()[0].y), (5, 5));
        assert!(!b.power_relocate(1, 99, 99));
    }

    #[test]
    fn splash_hits_ring_in_id_order() {
        let mut b = open(vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
        ]);
        let mut scratch = Vec::new();
        let dealt = b.power_splash(4, 4, 1, 50, 500, 0, SIDE_PLAYER, true, &mut scratch);
        assert!(dealt > 0);
        assert!(b.units()[0].hp < 100);
        assert!(b.units()[1].hp < 100);
    }

    #[test]
    fn organic_reads_naval_profile() {
        let mut b = open(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 100,
            kind: KIND_INFANTRY,
        }]);
        let mut naval = crate::battle::NavalProfile::default();
        naval.organic = true;
        assert!(b.configure_naval(1, naval));
        assert!(b.power_organic(1));
        let _ = Special::default();
        let _ = UnitSpec {
            max_hp: 100,
            targets: 3,
            range_256: 256,
            damage: 10,
            rof: 10,
            speed: 4,
            verses: [1000; 11],
            armor: 0,
            secondary: None,
        };
    }

    #[test]
    fn ring_and_hunt_and_versed_damage() {
        let mut b = open(vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 6,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        let mut ring = Vec::new();
        b.power_units_ring(4, 4, 1, &mut ring);
        assert_eq!(ring, vec![1]);
        assert!(b.power_set_hunt(1, true));
        let verses = [500i32; 11];
        assert_eq!(b.power_damage_versed(1, 40, 0, SIDE_PLAYER, &verses), 20);
        assert_eq!(b.units()[0].hp, 80);
    }

    /// Cross-tick: sourced power wound settles once; next advance clears without replay.
    #[test]
    fn power_damage_wound_once_clears_next_tick_source_free_distinct() {
        let mut b = open(vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 3,
                y: 3,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_TANK,
            },
        ]);
        // Source-free SW splash (firer_id 0).
        assert_eq!(b.power_damage(1, 10, 0, 0, true), 10);
        let free = b.combat_wounds().last().copied().unwrap();
        assert_eq!((free.3, free.4), (0, 0));
        // Living player-0 firer keeps non-zero id.
        assert_eq!(b.power_damage(1, 10, 2, SIDE_PLAYER, true), 10);
        let sourced = b.combat_wounds().last().copied().unwrap();
        assert_eq!(sourced.3, 2);
        assert_eq!(sourced.4, SIDE_PLAYER);
        assert_ne!(free.3, sourced.3);
        let n = b.combat_wounds().len();
        assert!(n >= 2);
        // Next sim tick clears prior power wounds at advance_projectiles.
        b.tick();
        assert!(
            b.combat_wounds().len() < n
                || b.combat_wounds()
                    .iter()
                    .all(|w| !(w.0 == 1 && w.5 == 10 && w.3 == 0)),
            "prior power wounds must clear: {:?}",
            b.combat_wounds()
        );
    }
}
