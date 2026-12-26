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

impl Battle {
    pub fn support_location(&self, ui: usize) -> Option<(i32, i32)> {
        let u = self.units.get(ui)?;
        if u.hp <= 0 || u.in_parasite_limbo() || self.air_target(ui) {
            return None;
        }
        let cell = if u.kind == super::KIND_BASE
            && let Some(rect) = self.footprint(u.id)
        {
            (u.x + rect.w / 2, u.y + rect.h / 2)
        } else {
            (u.x, u.y)
        };
        Some(cell)
    }

    pub fn support_ground_distance_sq(&self, a: (i32, i32), b: (i32, i32)) -> i64 {
        let level = |(x, y)| {
            self.cell_index(x, y)
                .and_then(|cell| self.ground_levels.get(cell))
                .copied()
                .unwrap_or_default()
        };
        let dx = i64::from(a.0 - b.0) * 256;
        let dy = i64::from(a.1 - b.1) * 256;
        let dz = i64::from(level(a).abs_diff(level(b))) * i64::from(super::LEVEL_HEIGHT);
        dx * dx + dy * dy + dz * dz
    }

    pub fn support_quarry(&self, side: u8, origin: (i32, i32)) -> Option<(i32, i32)> {
        let id = self.nearest_hostile_living(side, origin.0, origin.1, None)?;
        let u = &self.units[self.index_of(id)?];
        Some((u.x, u.y))
    }

    pub(super) fn can_mutate_infantry(&self, ui: usize) -> bool {
        let u = self.units[ui];
        if self.abilities.rows.get(ui).is_some_and(|row| row.not_human)
            || self.agents[ui].mobility == MOBILITY_FLY
        {
            return false;
        }
        let Some(cell) = self.cell_index(u.x, u.y) else {
            return false;
        };
        if !self.unit_on_bridge(u.id) && !self.terrain_passable_at(cell, MOBILITY_LAND) {
            return false;
        }
        let building = |mark: u32| {
            mark != 0
                && self
                    .units
                    .get((mark - 1) as usize)
                    .is_some_and(|occupant| occupant.kind == KIND_BASE && occupant.hp > 0)
        };
        !building(self.layer_mark(cell, MOBILITY_LAND))
            && !self
                .occ_covered
                .get(&cell)
                .is_some_and(|&mark| building(mark))
    }

    /// The non-explosive converter walks the deck (or the ground when
    /// there is no deck). Snapshot its infantry slots before lethal hits.
    pub fn mutate_infantry_cell(&mut self, side: u8, x: i32, y: i32, death: u8) {
        let Some(cell) = self.cell_index(x, y) else {
            return;
        };
        self.ensure_occupancy();
        let mut ids = core::mem::take(&mut self.field.cell_scratch);
        if self.high_deck_at(cell) {
            ids.clear();
            if let Some(deck) = self.deck_traffic.get(&cell) {
                ids.extend(deck.slots.slots().iter().copied().filter(|&id| id != 0));
                ids.sort_unstable();
            }
        } else {
            self.collect_ground_at_cell(x, y, &mut ids);
        }
        for &id in &ids {
            let Some(i) = self.index_of(id) else { continue };
            let u = self.units[i];
            if u.hp > 0
                && u.kind == KIND_INFANTRY
                && u.x == x
                && u.y == y
                && self.power_damage(id, self.unit_max_hp(i), 0, side, true) > 0
                && self.units[i].hp <= 0
            {
                self.combat_fell_by(i, death, side);
            }
        }
        self.field.cell_scratch = ids;
    }

    /// Map bounds probe for support / superweapon targeting.
    pub fn power_in_bounds(&self, x: i32, y: i32) -> bool {
        self.in_bounds(x, y)
    }

    /// Living ground-layer occupant id at `(x, y)`, else air if ground empty.
    pub fn power_occupant(&self, x: i32, y: i32) -> Option<u32> {
        let ci = self.cell_index(x, y)?;
        let ground = self.layer_mark(ci, MOBILITY_LAND);
        if ground != 0 {
            let ui = ground.saturating_sub(1) as usize;
            if ui < self.units.len() && self.units[ui].hp > 0 {
                return Some(self.units[ui].id);
            }
        }
        let air = self.layer_mark(ci, MOBILITY_FLY);
        if air != 0 {
            let ui = air.saturating_sub(1) as usize;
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
            if let Some((w, h)) = self.structure_size(u.id)
                && x >= u.x
                && y >= u.y
                && x < u.x.saturating_add(w)
                && y < u.y.saturating_add(h)
            {
                out.push(u.id);
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Infantry and explicitly organic vehicles are killed by the curtain.
    pub fn power_organic(&self, id: u32) -> bool {
        match self.index_of(id) {
            Some(i) if self.units[i].hp > 0 => {
                self.units[i].kind == KIND_INFANTRY || self.agents[i].naval.organic
            }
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
        self.abilities_on_wound(ui, dealt);
        self.observe_hit(ui, before, after, firer_id);
        if before > 0 && after <= 0 {
            // Living→dead once; missing firer keeps attacker id 0 (source-free).
            self.record_combat_loss(id, firer_id, (firer_id != 0).then_some(seat));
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
    /// `edge_1000` scales edge cells (1000 = full). Collect living origins once
    /// before applying damage in ascending id order, regardless of map radius.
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
        self.power_units_ring(x, y, radius, scratch);
        let mut total = 0i32;
        for &id in scratch.iter() {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            let unit = &self.units[ui];
            if unit.hp <= 0 || !self.in_bounds(unit.x, unit.y) {
                continue;
            }
            let dist = unit.x.abs_diff(x).max(unit.y.abs_diff(y));
            if dist > radius as u32 {
                continue;
            }
            let dmg = if dist == 0 {
                center_damage
            } else {
                let edge = i64::from(edge_1000).min(1000);
                let r = i64::from(radius);
                let t = (r - i64::from(dist)) * 1000 / r;
                let scale = edge + (1000 - edge) * t / 1000;
                (i64::from(center_damage) * scale / 1000) as i32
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
        self.observe_hit(ui, before, 0, firer_id);
        self.combat_fell(ui, 1);
        self.record_combat_loss(id, firer_id, (firer_id != 0).then_some(seat));
        let _ = self.abilities_note_kill(firer_id, id, false);
        true
    }

    /// Permanent house transfer (Psychic Dominator). Clears temporary MC links first.
    /// Rejects neutral / invalid sides. Returns whether the living unit flipped or
    /// was already on `side`.
    pub fn power_capture(&mut self, id: u32, side: u8) -> bool {
        let owner_valid = if self.skirmish_configured() {
            self.is_combatant(side)
        } else {
            matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY)
        };
        if self.winner.is_some() || !owner_valid {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[ui].kind == KIND_BASE {
            return false;
        }
        if self.agents[ui].motion.air_height > 0
            || self.unit_on_bridge(id)
            || self.status_invulnerable(id)
            || self.status_immune_psionics(id)
            || self.is_carried(id)
            || self.units[ui].in_parasite_limbo()
            || self.is_warped(id)
        {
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
        self.control.permanent.insert(id, self.tick);
        if changed {
            self.record_campaign_event(CampaignEvent::OwnerChanged { id });
        }
        true
    }

    /// Draw one variant in scenario order, including single-entry lists.
    pub fn power_variant(&mut self, count: usize) -> usize {
        debug_assert!(count > 0);
        self.scenario_rng.next_u32() as usize % count
    }

    pub fn power_scatter(&mut self, spread: u32) -> i32 {
        self.scenario_rng.range(0..=spread * 2) as i32 - spread as i32
    }

    pub fn flash_age(&self) -> Option<u32> {
        self.tick
            .checked_sub(self.flash_start?)
            .filter(|age| *age < 45)
    }

    pub fn set_ion_ticks(&mut self, ticks: u32) {
        self.abilities.mutation.ion_ticks = ticks;
    }

    /// The simulation and the renderer read the same object visit count.
    pub fn admit_power_animation(&mut self, duration: u32) -> u64 {
        self.admit_animation(duration)
    }

    pub fn power_visual(&mut self, side: u8, x: i32, y: i32, phase: super::PowerPhase) {
        if phase == super::PowerPhase::WarheadIntro {
            self.flash_start = Some(self.tick);
        }
        if !self.in_bounds(x, y) {
            return;
        }
        let deck = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .is_some_and(|c| c.has_bridge());
        let event = super::CombatVisual {
            tick: self.tick,
            target: 0,
            x,
            y,
            side,
            deck: u8::from(deck) * 4,
            footprint: (1, 1),
            kind: super::CombatVisualKind::Power(phase),
        };
        self.combat_visuals.push(event);
        if matches!(
            phase,
            super::PowerPhase::Mutate | super::PowerPhase::DominatorStrike
        ) {
            let id = self.admit_animation(self.abilities.mutation.ion_ticks.saturating_sub(1));
            if id != 0 {
                self.combat_visuals.push(super::CombatVisual {
                    kind: super::CombatVisualKind::Power(super::PowerPhase::IonBlast(id)),
                    ..event
                });
            }
        }
    }

    /// All positions use cell centres as their zero offset. A shield targets
    /// the upper surface, even when no object stands at the aim point.
    pub fn force_shield(&mut self, side: u8, x: i32, y: i32, radius: i32, duration: u32) {
        if !self.in_bounds(x, y) || radius <= 0 {
            return;
        }
        let z = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map_or(0, |cell| cell.surface_z(cell.has_bridge(), 0, 0));
        let limit = (i64::from(radius) * 256).saturating_pow(2);
        for i in (0..self.units.len()).rev() {
            let u = self.units[i];
            if u.kind != KIND_BASE || u.hp <= 0 || !(u.side == side || self.allied(u.side, side)) {
                continue;
            }
            let [cx, cy, cz] = self.object_center_256(i);
            let distance = i64::from(cx - x * 256).pow(2)
                + i64::from(cy - y * 256).pow(2)
                + i64::from(cz - z).pow(2);
            if distance < limit {
                self.apply_curtain(u.id, duration, true);
            }
        }
    }

    /// Visit each live foundation once even when several cells touch the square.
    pub fn curtain_targets(&self, x: i32, y: i32, ids: &mut Vec<u32>) {
        ids.clear();
        for (i, u) in self.units.iter().enumerate() {
            if u.hp <= 0 || u.x > x + 1 || u.y > y + 1 || self.is_warped(u.id) {
                continue;
            }
            if u.kind == KIND_BASE {
                let (w, h) = self.structure_size(u.id).unwrap_or((1, 1));
                if u.x + w < x || u.y + h < y {
                    continue;
                }
            } else if u.x < x - 1
                || u.y < y - 1
                || self.agents[i].motion.air_height > 0
                || self.is_carried(u.id)
                || u.in_parasite_limbo()
            {
                continue;
            }
            ids.push(u.id);
        }
        ids.sort_unstable();
    }

    pub fn chrono_blast(&mut self, side: u8, x: i32, y: i32, destination: bool) {
        if self.in_bounds(x, y) {
            self.combat_visuals.push(super::CombatVisual {
                tick: self.tick,
                target: 0,
                x,
                y,
                deck: 0,
                side,
                footprint: (1, 1),
                kind: super::CombatVisualKind::ChronoBlast { destination },
            });
        }
    }

    pub fn chrono_eligible(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|i| {
            self.units[i].hp > 0
                && self.units[i].kind != KIND_BASE
                && self.agents[i].mobility != MOBILITY_FLY
                && !self.is_carried(id)
                && self.agents[i].motion.bridge_fall == 0
                && !self.factory_delivering(i)
                && !self.chrono_frozen(i)
                && !self.status_invulnerable(id)
        })
    }

    /// A war factory ramp is traversable, but it is still part of the
    /// foundation. Landing is a placement, not a step along that ramp.
    pub(super) fn warp_site(&self, ui: usize, x: i32, y: i32) -> Option<(usize, bool)> {
        let id = self.units[ui].id;
        let (ci, deck) = self.move_surface(x, y, self.agents[ui].mobility, Some(id))?;
        let upper = deck && self.high_deck_at(ci);
        let mark = self.deck_mark(ci, upper);
        if mark != 0 && mark != ui as u32 + 1 || !upper && self.apron_east_held(x, y, None) {
            return None;
        }
        Some((ci, deck))
    }

    /// Exact-cell relocation, including sub-cell and bridge occupancy.
    pub fn power_relocate(&mut self, id: u32, x: i32, y: i32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if !self.can_relocate(ui) {
            return false;
        }
        self.ensure_occupancy();
        let Some((ci, deck)) = self.warp_site(ui, x, y) else {
            return false;
        };
        self.commit_warp(ui, (x, y), ci, deck, false, None);
        true
    }

    fn can_relocate(&self, ui: usize) -> bool {
        let u = self.units[ui];
        self.winner.is_none()
            && u.hp > 0
            && u.kind != KIND_BASE
            && self.unit_mobile(ui)
            && !self.is_carried(u.id)
            && self.agents[ui].mobility != MOBILITY_FLY
    }

    /// Return a new destination for the next visit only when placement
    /// failed. Choose it during this visit, before the frame advances.
    pub fn settle_chrono(
        &mut self,
        id: u32,
        x: i32,
        y: i32,
        retry_delay: Option<u32>,
    ) -> Option<(i32, i32)> {
        let ui = self.index_of(id)?;
        if !self.can_relocate(ui) {
            return None;
        }
        self.ensure_occupancy();
        if retry_delay.is_none() {
            self.begin_warp(ui);
        }
        // A redirect only suppresses the departure effect. A vehicle could
        // enter the new cell before this visit, including a protected one.
        let mode = self.agents[ui].mobility;
        let on_bridge = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .is_some_and(|c| c.has_bridge());
        let incompatible = !on_bridge
            && (self.cell_is_water(x, y) && mode == MOBILITY_LAND
                || !self.cell_is_water(x, y) && mode == super::MOBILITY_WATER && self.surfaces);
        if !self.in_bounds(x, y) || incompatible {
            self.power_destroy(id, 0);
            return None;
        }
        self.power_crush_at(x, y, id, 0);
        if self.units[ui].hp <= 0 {
            return None;
        }
        let Some((ci, deck)) = self.warp_site(ui, x, y) else {
            let next = self.redirected_landing(ui, (x, y));
            if next.is_none() {
                self.power_destroy(id, 0);
            }
            return next;
        };
        if let Some(delay) = retry_delay {
            self.agents[ui].sphere_recovery = delay;
        }
        let position = self.finish_warp(ui, (x, y), ci, deck, false);
        // Both paths release the ring one tick after departure. A blocked
        // placement already used that tick to retry, so it plays immediately.
        self.emit_visual(
            ui,
            super::CombatVisualKind::WarpArrival {
                position,
                defer_ring: retry_delay.is_none(),
            },
        );
        self.agents[ui].warp_until = self
            .tick
            .saturating_add(self.agents[ui].sphere_recovery.max(1));
        None
    }

    /// Resolve the destination layer only. Its solid mark, a covered
    /// occupant and the five infantry slots can refer to the same unit.
    pub fn power_crush_at(&mut self, x: i32, y: i32, except: u32, firer_id: u32) {
        if self.winner.is_some() {
            return;
        }
        let Some(cell) = self.cell_index(x, y) else {
            return;
        };
        self.ensure_occupancy();
        let upper = self.high_deck_at(cell)
            && self
                .move_surface(x, y, self.mobility_of(except), Some(except))
                .is_some_and(|(_, deck)| deck);
        let mark = self
            .deck_mark(cell, upper)
            .checked_sub(1)
            .map(|i| i as usize);
        let covered = self.covered_crush_target(cell, upper);
        let slots = if upper {
            self.deck_traffic.get(&cell).map(|d| &d.slots)
        } else {
            self.occ_subs.sub_slots(x, y)
        };
        let infantry = (0..5).map(|slot| slots?.get(slot).and_then(|id| self.index_of(id)));
        let mut targets = [0; 7];
        let mut count = 0;
        for index in [mark, covered].into_iter().chain(infantry).flatten() {
            let Some(u) = self.units.get(index) else {
                continue;
            };
            if u.hp <= 0
                || u.id == except
                || self.agents[index].mobility == MOBILITY_FLY
                || (u.kind != KIND_BASE && (u.x, u.y) != (x, y))
                || targets[..count].contains(&index)
            {
                continue;
            }
            targets[count] = index;
            count += 1;
        }
        // Death effects can change occupancy. Resolve a stable roster order.
        targets[..count].sort_unstable();
        for &index in &targets[..count] {
            let u = self.units[index];
            if self.status_invulnerable(u.id) {
                self.power_destroy(except, firer_id);
                break;
            }
            if u.kind != KIND_BASE && self.power_destroy(u.id, firer_id) {
                self.occ_clear_unit_cells(index);
            }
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
        for u in &self.units {
            if u.hp <= 0 {
                continue;
            }
            let dist = u.x.abs_diff(x).max(u.y.abs_diff(y));
            if dist <= radius as u32 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, Special, Unit, UnitSpec};
    use alloc::vec;

    fn open(units: Vec<Unit>) -> Battle {
        let n = (12 * 12) as usize;
        let mut b = Battle::new(12, 12, units, vec![false; n]);
        b.set_campaign(true);
        b
    }

    #[test]
    fn mutation_blast_hits_each_slot_once_and_births_use_the_casting_house() {
        use crate::battle::{CombatVisualKind, UnitAbilityBind, WarheadEffects};
        use crate::combat::debris::Blast;

        let infantry = |id, x| Unit {
            id,
            side: SIDE_ENEMY,
            x,
            y: 3,
            hp: 100,
            kind: KIND_INFANTRY,
        };
        let tank = Unit {
            id: 7,
            side: SIDE_PLAYER,
            x: 4,
            y: 4,
            hp: 300,
            kind: KIND_TANK,
        };
        let mut b = open(vec![
            infantry(1, 3),
            infantry(2, 3),
            infantry(3, 3),
            infantry(4, 4),
            infantry(5, 5),
            infantry(6, 10),
            tank,
        ]);
        let spec = UnitSpec {
            max_hp: 300,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 1,
            speed: 4,
            armor: 4,
            verses: [1000; 11],
            secondary: None,
        };
        assert!(b.configure(7, spec));
        let animal = UnitAbilityBind {
            not_human: true,
            ..Default::default()
        };
        assert!(b.configure_abilities(4, animal));
        b.set_mutation_animation(13, 3);
        b.set_ion_ticks(5);
        b.power_visual(SIDE_PLAYER, 3, 3, crate::battle::PowerPhase::Mutate);
        let mut verses = [0; 11];
        verses[0] = 1000;
        let blast = Blast {
            damage: 10_000,
            spread_256: 5 * 256,
            edge_1000: 1000,
            verses,
            infantry_death: 9,
            affects_allies: true,
            ..Default::default()
        };
        b.detonate_power(SIDE_PLAYER, 0, (3, 3), blast, WarheadEffects::default());
        let deaths: Vec<_> = b
            .combat_visuals()
            .iter()
            .filter_map(|event| match event.kind {
                CombatVisualKind::InfantryDeath { code, .. } => Some((event.target, code)),
                CombatVisualKind::InfantryMutation {
                    owner: SIDE_PLAYER, ..
                } => Some((event.target, 9)),
                _ => None,
            })
            .collect();
        assert_eq!(deaths, [(1, 9), (2, 9), (3, 9), (4, 1), (5, 9)]);
        assert_eq!(b.units()[5].hp, 100);
        assert_eq!(b.units()[6].hp, 300);
        let mut due = Vec::new();
        for _ in 0..3 {
            b.drain_mutations(&mut due);
            assert!(due.is_empty());
            b.tick();
        }
        let mut births = Vec::new();
        for expected in [2, 1, 0, 1] {
            b.drain_mutations(&mut due);
            assert_eq!(due.len(), expected);
            births.append(&mut due);
            b.tick();
        }
        assert_eq!(
            births.iter().map(|j| j.victim).collect::<Vec<_>>(),
            [1, 3, 2, 5]
        );
        for (index, job) in births.into_iter().enumerate() {
            assert_eq!((job.side, job.infantry_type), (SIDE_PLAYER, 13));
            let u = Unit {
                id: 8 + index as u32,
                side: job.side,
                x: job.x,
                y: job.y,
                hp: 200,
                kind: KIND_INFANTRY,
            };
            assert!(b.spawn_mutant(u, MOBILITY_LAND, job.sub_cell, job.on_bridge));
            assert_eq!(b.unit_sub_cell(u.id), Some(job.sub_cell));
        }
        assert!(!b.spawn_mutant(
            Unit {
                id: 20,
                x: 4,
                y: 4,
                ..infantry(20, 4)
            },
            MOBILITY_LAND,
            0,
            false
        ));
    }

    #[test]
    fn direct_mutation_is_confined_to_the_selected_ground_cell() {
        let mut b = open(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 80,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 2,
                y: 4,
                hp: 90,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_mutation_animation(2, 1);
        b.mutate_infantry_cell(SIDE_ENEMY, 3, 4, 9);
        assert_eq!(b.units()[0].hp, 0);
        assert_eq!(b.units()[1].hp, 90);
        let pending = b.abilities.mutation.pending_mutations();
        assert_eq!(pending.len(), 1);
        assert_eq!((pending[0].side, pending[0].victim), (SIDE_ENEMY, 1));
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
    fn force_shield_uses_the_foundation_centre_and_one_expiry_clock() {
        let base = |id, x, y, side| Unit {
            id,
            side,
            x,
            y,
            hp: 500,
            kind: KIND_BASE,
        };
        let mut b = open(vec![
            base(1, 2, 2, SIDE_PLAYER),
            base(2, 7, 3, SIDE_PLAYER),
            base(3, 5, 3, SIDE_ENEMY),
            Unit {
                kind: KIND_TANK,
                ..base(4, 4, 3, SIDE_PLAYER)
            },
        ]);
        assert!(b.reserve_structure(1, 2, 2));
        b.force_shield(SIDE_PLAYER, 5, 3, 3, 6);
        assert!(b.curtain_tint(1).is_some_and(|(force, _)| force));
        assert!(!b.status_invulnerable(3));
        assert!(!b.status_invulnerable(4));
        assert_eq!(b.power_damage(1, 100, 0, SIDE_ENEMY, true), 0);
        b.tick = 6;
        assert!(b.curtain_tint(1).is_none());
        assert_eq!(b.power_damage(1, 100, 0, SIDE_ENEMY, true), 100);
        b.force_shield(SIDE_PLAYER, 4, 3, 3, 6);
        assert!(!b.status_invulnerable(2));
    }

    #[test]
    fn every_protected_unit_keeps_its_clock_and_can_be_recast() {
        let mut b = open(
            (1..=513)
                .map(|id| Unit {
                    id,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 3,
                    hp: 100,
                    kind: KIND_TANK,
                })
                .collect(),
        );
        for id in 1..=513 {
            b.apply_curtain(id, 30, false);
        }
        b.tick = 20;
        b.apply_curtain(1, 20, false);
        b.tick = 30;
        assert!(b.status_invulnerable(1));
        assert!(!b.status_invulnerable(513));
        b.tick = 40;
        assert!(!b.status_invulnerable(1));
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
    fn building_burst_and_scorch_follow_the_same_clockwise_byte_heading() {
        let battle = open(Vec::new());
        let origin = [1024, 1280, 208];
        for (heading, dx, dy) in [(0, 0, -1), (64, 1, 0), (128, 0, 1), (192, -1, 0)] {
            for radius in [64, 128] {
                let target = battle.radial_point(origin, radius.into(), heading);
                assert_eq!(target, [1024 + radius * dx, 1280 + radius * dy, 208]);
            }
        }
        let cell = |heading| {
            let [x, y, _] = battle.radial_point(origin, 128, heading);
            ((x + 128) >> 8, (y + 128) >> 8)
        };
        assert_eq!(cell(64), (5, 5));
        assert_eq!(cell(128), (4, 6));
        assert_eq!(cell(127), (4, 5));
        assert_eq!(cell(129), (4, 5));
    }

    #[test]
    fn lost_building_interleaves_quarters_and_marks_before_releasing_the_survivor() {
        use crate::battle::field::FieldSmudge;
        let mut b = open(vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 4,
            y: 4,
            hp: 500,
            kind: KIND_BASE,
        }]);
        assert!(b.reserve_structure(1, 2, 2));
        let mut globals = crate::battle::AbilityGlobals::default();
        globals.crew.allied_divisor = 100;
        globals.crew.allied_crew = 7;
        b.set_ability_globals(globals);
        b.configure_abilities(
            1,
            crate::battle::UnitAbilityBind {
                crewed: true,
                type_key: 8,
                ..Default::default()
            },
        );
        b.set_crew_types([(7, 125, MOBILITY_LAND)]);
        b.set_crew_quotes(SIDE_PLAYER, 0, [(8, 125, false)]);
        let mark = |kind, burn: bool| FieldSmudge {
            x: 0,
            y: 0,
            kind,
            width: 1,
            height: 1,
            crater: !burn,
            burn,
        };
        b.field_configure_marks(12, vec![true; 144], vec![mark(1, true), mark(2, false)]);
        let mut rng = b.scenario_rng.clone();
        assert_ne!(rng.range(0..=2), 1);
        let first = rng.range(0..=99) < 50;
        rng.next_u32();
        assert_eq!(rng.range(0..=2), 1);
        rng.range(0..=99);
        let report = rng.next_u32() as u16;
        assert_eq!(rng.range(0..=3), 1);
        let hp = rng.range(5..=125) as i32;
        rng.range(0..=4);
        let mut marks = vec![first];
        for _ in 0..3 {
            marks.push(rng.range(0..=99) < 50);
            rng.next_u32();
        }
        assert!(b.power_destroy(1, 0));
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(
            b.field_smudges().iter().map(|m| m.burn).collect::<Vec<_>>(),
            marks
        );
        // On this frame the fourth open spot around (5,4) is (6,5).
        // The three cells on the fallen building are still excluded.
        b.tick = 4;
        assert_eq!(b.place_next_crew(2), Some((7, SIDE_PLAYER)));
        assert_eq!(b.agents[1].order, Order::Move { x: 6, y: 5 });
        assert!(!b.has_crew_arrivals());
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(b.unit_sub_cell(2), Some(2));
        assert_eq!(
            b.units()[1],
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp,
                kind: KIND_INFANTRY
            }
        );
        assert_eq!(b.agents[1].report_variant, report);
        assert!(hp < 125);
        b.set_ground_move_ticks(14);
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 125,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_locomotor(2, crate::battle::LocomotorKind::Foot));
        assert!(b.configure_motion(2, 100));
        b.activate_survivor(2, 26);
        assert_eq!(
            b.agents[1].maneuver,
            crate::battle::maneuvers::Maneuver::WalkMove
        );
        assert_eq!(b.scenario_rng, rng);
        b.visit_walk_move(1);
        let due = b.tick + 14 + rng.range(0..=2);
        assert_eq!(b.agents[1].scan.visit, due);
        b.visit_walk_move(1);
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn survivor_inherits_the_specific_mission_house_on_a_shared_side() {
        let mut b = open(vec![Unit {
            id: 1,
            side: SIDE_ENEMY,
            x: 1,
            y: 2,
            hp: 500,
            kind: KIND_BASE,
        }]);
        assert!(b.reserve_structure(1, 6, 5));
        b.assign_mission_house(1, 17);
        let mut globals = crate::battle::AbilityGlobals::default();
        globals.crew.soviet_divisor = 100;
        globals.crew.soviet_crew = 13;
        b.set_ability_globals(globals);
        assert!(b.configure_abilities(
            1,
            crate::battle::UnitAbilityBind {
                crewed: true,
                type_key: 8,
                ..Default::default()
            }
        ));
        b.set_crew_types([(13, 125, MOBILITY_LAND)]);
        b.set_crew_quotes(SIDE_ENEMY, 0, [(8, 250, false)]);
        b.set_mission_crew_quotes(17, 1, [(8, 100, false)]);
        assert!(b.power_destroy(1, 0));
        assert_eq!(b.place_next_crew(2), Some((13, SIDE_ENEMY)));
        assert_eq!(b.mission_house(2), Some(17));
        assert!(!b.has_crew_arrivals());
    }

    #[test]
    fn defeated_crew_leaves_ground_damage_without_exit_attempts() {
        use crate::battle::field::FieldSmudge;
        // Seat registration checks for a winner. Both sides must still be
        // present when the losing house begins to remove its buildings.
        let mut b = Battle::new(
            12,
            12,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_ENEMY,
                    x: 4,
                    y: 4,
                    hp: 500,
                    kind: KIND_BASE,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 9,
                    y: 9,
                    hp: 500,
                    kind: KIND_BASE,
                },
            ],
            vec![false; 144],
        );
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        assert!(b.reserve_structure(1, 2, 2));
        let mut globals = crate::battle::AbilityGlobals::default();
        globals.crew.allied_divisor = 100;
        globals.crew.allied_crew = 7;
        b.set_ability_globals(globals);
        assert!(b.configure_abilities(
            1,
            crate::battle::UnitAbilityBind {
                crewed: true,
                type_key: 8,
                ..Default::default()
            }
        ));
        b.set_crew_types([(7, 125, MOBILITY_LAND)]);
        b.set_crew_quotes(SIDE_ENEMY, 0, [(8, 125, false)]);
        b.field_configure_marks(
            12,
            vec![true; 144],
            [false, true]
                .into_iter()
                .map(|burn| FieldSmudge {
                    x: 0,
                    y: 0,
                    kind: 1 + u16::from(burn),
                    width: 1,
                    height: 1,
                    crater: !burn,
                    burn,
                })
                .collect(),
        );
        b.mark_skirmish_eliminated(SIDE_ENEMY);
        assert_eq!(b.winner, None);
        assert!(b.skirmish_eliminated(SIDE_ENEMY));
        let mut rng = b.scenario_rng.clone();
        for _ in 0..4 {
            rng.range(0..=99);
            rng.next_u32();
        }
        assert!(b.power_destroy(1, 0));
        assert_eq!(b.scenario_rng, rng);
        assert!(!b.has_crew_arrivals());
        assert!(!b.field_smudges().is_empty());
    }

    #[test]
    fn combat_crew_rolls_use_the_lost_foundation_once_without_presentation() {
        let roll = |crewed| {
            let mut b = open(vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 2,
                hp: 500,
                kind: KIND_BASE,
            }]);
            assert!(b.reserve_structure(1, 6, 5));
            let mut globals = crate::battle::AbilityGlobals::default();
            globals.crew.allied_divisor = 100;
            globals.crew.allied_crew = 7;
            b.set_ability_globals(globals);
            let bind = crate::battle::UnitAbilityBind {
                crewed,
                ..Default::default()
            };
            assert!(b.configure_abilities(1, bind));
            b.set_crew_types([(7, 125, MOBILITY_LAND)]);
            b.set_crew_quotes(SIDE_PLAYER, 0, [(0, 250, false)]);
            assert!(b.power_destroy(1, 0));
            assert!(!b.power_destroy(1, 0));
            let mut out = Vec::new();
            while b.has_crew_arrivals() {
                let id = out.len() as u32 + 2;
                assert_eq!(b.place_next_crew(id), Some((7, SIDE_PLAYER)));
                let u = *b.units().last().unwrap();
                assert!((5..=125).contains(&u.hp));
                assert!(matches!(b.unit_sub_cell(id), Some(2..=4)));
                out.push(u);
            }
            out
        };
        let plans = roll(true);
        assert_eq!(plans.len(), 2);
        assert_eq!(plans, roll(true));
        assert!(plans.iter().all(|p| (1..7).contains(&p.x)
            && (2..7).contains(&p.y)
            && p.kind == KIND_INFANTRY
            && p.side == SIDE_PLAYER));
        assert!(roll(false).is_empty());
    }

    #[test]
    fn permanent_capture_keeps_the_ring_until_the_victim_is_removed() {
        let mut b = open(vec![Unit {
            id: 2,
            side: SIDE_ENEMY,
            x: 1,
            y: 2,
            hp: 100,
            kind: KIND_TANK,
        }]);
        b.apply_curtain(2, 5, false);
        assert!(!b.power_capture(2, SIDE_PLAYER));
        b.tick = 5;
        assert!(b.power_capture(2, SIDE_PLAYER));
        b.tick = 9;
        assert_eq!(b.permanent_control().next(), Some((2, 4)));
        assert!(!b.is_controlled(2));
        assert!(b.power_destroy(2, 0));
        b.compact_living_units(false);
        assert_eq!(b.permanent_control().next(), None);
    }

    #[test]
    fn capture_uses_the_registered_owner_table_in_skirmish() {
        let units = [SIDE_PLAYER, 4, 9]
            .into_iter()
            .enumerate()
            .map(|(i, side)| Unit {
                id: i as u32 + 1,
                side,
                x: i as i32 + 1,
                y: 1,
                hp: 100,
                kind: KIND_TANK,
            })
            .collect();
        let mut b = Battle::new(8, 8, units, vec![false; 64]);
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (4, 0), (9, 0)]));
        for side in [
            SIDE_ENEMY,
            SIDE_ALLY,
            crate::battle::SIDE_NEUTRAL,
            8,
            u8::MAX,
        ] {
            assert!(!b.power_capture(1, side));
            assert_eq!(b.units()[0].side, SIDE_PLAYER);
        }
        assert!(b.power_capture(1, 9));
        assert_eq!(b.units()[0].side, 9);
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
    fn sphere_retries_on_factory_apron_and_recovers_at_the_alternate_cell() {
        let mut b = open(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 3,
                y: 8,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_BASE,
            },
        ]);
        assert!(b.reserve_structure(2, 5, 3));
        assert!(b.set_factory_apron(2));
        assert!(b.passable_for(7, 4, 1));
        let (x, y) = b.settle_chrono(1, 7, 4, None).expect("occupied apron");
        assert_eq!((x, y), (6, 3));
        assert_eq!((b.units()[0].x, b.units()[0].y), (3, 8));
        b.tick();
        assert_eq!(b.settle_chrono(1, x, y, Some(60)), None);
        assert_eq!((b.units()[0].x, b.units()[0].y), (6, 3));
        assert!(b.combat_visuals().iter().any(|e| matches!(
            e.kind,
            crate::battle::CombatVisualKind::WarpArrival {
                defer_ring: false,
                ..
            }
        )));
        for _ in 0..60 {
            assert!(b.in_chrono_transition(1));
            b.tick();
        }
        assert!(!b.in_chrono_transition(1));
    }

    #[test]
    fn sphere_redirect_uses_the_blocked_frame_and_rechecks_a_contested_landing() {
        for frame in 0..6 {
            let mut b = open(vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 1,
                    hp: 100,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 5,
                    y: 3,
                    hp: 100,
                    kind: KIND_BASE,
                },
                Unit {
                    id: 3,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 1,
                    hp: 100,
                    kind: KIND_TANK,
                },
            ]);
            assert!(b.reserve_structure(2, 3, 3));
            for _ in 0..=frame {
                b.tick();
            }
            let (x, y) = b.settle_chrono(1, 6, 5, None).expect("foundation");
            assert_eq!((x, y), (5 + frame % 3, 6));
            assert!(b.power_relocate(3, x, y));
            let protected = frame >= 3;
            if protected {
                assert!(b.power_arm_invulnerable(3, 100));
            }
            b.tick();
            assert_eq!(b.settle_chrono(1, x, y, Some(60)), None);
            let tank = b.units()[0];
            let other = b.units()[2];
            if protected {
                assert_eq!((tank.hp, other.hp), (0, 100));
                assert_eq!((other.x, other.y), (x, y));
            } else {
                assert_eq!((tank.hp, other.hp), (100, 0));
                assert_eq!((tank.x, tank.y), (x, y));
            }
        }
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
    fn splash_reaches_every_live_origin_in_a_large_radius() {
        let units = (0..=99)
            .map(|i| Unit {
                id: (i + 1) as u32,
                side: SIDE_ENEMY,
                x: i % 25,
                y: i / 25,
                hp: 100,
                kind: KIND_TANK,
            })
            .collect();
        let mut b = Battle::new(32, 8, units, vec![false; 32 * 8]);
        b.set_campaign(true);
        let mut scratch = Vec::new();
        let dealt = b.power_splash(0, 0, 23, 10, 1000, 0, SIDE_PLAYER, true, &mut scratch);
        assert_eq!(dealt, 960);
        assert_eq!(scratch.len(), 96);
        assert_eq!((scratch[0], scratch[95]), (1, 99));
        assert!(scratch.windows(2).all(|w| w[0] < w[1]));
        for unit in b.units() {
            assert_eq!(unit.hp, if unit.x > 23 { 100 } else { 90 });
        }
        b.power_units_ring(i32::MIN, 0, i32::MAX, &mut scratch);
        assert!(scratch.is_empty());
        let dealt = b.power_splash(0, 0, i32::MAX, 10, 1000, 0, SIDE_PLAYER, true, &mut scratch);
        assert_eq!(dealt, 1000);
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
        let naval = crate::battle::NavalProfile {
            organic: true,
            ..Default::default()
        };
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
