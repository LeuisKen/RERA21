//! Delayed and area ballistics for [`Battle`] combat.
//! Parent owns `Agent::ballistics`, `Agent::burst`, `Battle::projectiles`, Shot field wiring,
//! and tick order (`tick_bursts` before `tick_spin` / `resolve_combat`).

use alloc::vec::Vec;

use super::{
    Battle, MOBILITY_FLY, MOBILITY_LAND, Order, SIDE_PLAYER, Shot, TARGETS_ALL, kind_stats,
    mul_millipercent, targets_match,
};

/// Instant / arcing / homing profile bound via [`Battle::configure_ballistics`].
/// `style`: 0 instant, 1 arc, 2 homing. Distances use 256-fixed cells; `edge_1000` is millipercent.
/// `burst` 0/1 = single shot; 2..=8 multi-shot volley (clamped at 8).
/// `burst_delays[i]` is the inter-shot cooldown after shot `i+1`; `0` → deterministic 3..=5 ticks.
/// `minimum_256`: Chebyshev×256 below this cannot fire (equal OK). `launch_ticks`: prep before travel;
/// when positive, aim like style 1 at the launch-time ground cell and allow flight up to 1800.
/// `acceleration_q8`: missile accel in 1/256 lepton/tick²; 0 = no ramp (immediate speed cap).
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct Ballistics {
    pub style: u8,
    pub speed_256: u16,
    pub spread_256: u16,
    pub edge_1000: u16,
    pub affects_allies: bool,
    pub anim: [u8; 16],
    pub burst: u8,
    pub burst_delays: [u8; 7],
    pub minimum_256: u32,
    pub launch_ticks: u16,
    pub acceleration_q8: u16,
}

/// Committed multi-shot volley on one attacker. `left == 0` means idle ([`Default`]).
#[derive(Clone, Debug, Default)]
pub(super) struct BurstState {
    /// Shots still owed after the last successful fire.
    left: u8,
    /// Index into `delays` for the cooldown armed after the last fire.
    index: u8,
    /// Target id locked for this volley.
    target: u32,
    /// Weapon ROF restored when the volley ends or is cancelled.
    rof: u16,
    /// Snapshot of inter-shot delays for this volley.
    delays: [u8; 7],
}

/// Hard cap on Burst (Weapon.txt / rules); 0/1 keep single-shot ROF behaviour.
const MAX_BURST: u8 = 8;

/// Hard cap on simultaneous in-flight projectiles (grow on demand; no prealloc).
/// Enough for `UNIT_CAP` (4096) concurrent volleys with multi-tick hang time.
/// Excess delayed fires are deferred (no instant damage, no cooldown).
const MAX_FLIGHTS: usize = 65_536;
/// CellSpread scan radius hard cap (rules parse 0..=8).
const MAX_SPREAD_CELLS: i32 = 8;
/// Flight duration clamp (ticks). Prep missiles or accel (`acceleration_q8 > 0`) use 1800.
const MIN_FLIGHT: u16 = 1;
const MAX_FLIGHT: u16 = 300;
const MAX_FLIGHT_MISSILE: u16 = 1800;

/// In-flight and per-tick impact / hit buffers. Scratch vecs are reused across detonations.
#[derive(Default)]
pub(super) struct Projectiles {
    flights: Vec<Flight>,
    impacts: Vec<Shot>,
    hits: Vec<Shot>,
    /// Reused splash candidates: `(unit_id, dist_256)`.
    candidates: Vec<(u32, u32)>,
    /// Reused due-batch when compacting the flight list.
    due: Vec<Flight>,
    /// Readable campaign HP drops for the current observe window (`is_combat` flag).
    /// Cleared with [`Battle::hits`] at the start of [`Battle::advance_projectiles`].
    health_changes: Vec<(u32, i32, i32, i32, bool)>,
    /// Deferred script HP drops from [`Battle::scenario_damage`] (always `is_combat=false`).
    /// Promoted into `health_changes` on the next [`Battle::advance_projectiles`] cleanup.
    health_pending: Vec<(u32, i32, i32, i32, bool)>,
}

#[derive(Clone, Copy)]
struct Flight {
    due_tick: u32,
    from_id: u32,
    to_id: u32,
    from_x: i32,
    from_y: i32,
    aim_x: i32,
    aim_y: i32,
    style: u8,
    flight: u16,
    anim: [u8; 16],
    damage: i32,
    verses: [i32; 11],
    firer_side: u8,
    targets: u8,
    spread_256: u16,
    edge_1000: u16,
    affects_allies: bool,
}

impl Battle {
    /// Bind primary / secondary ballistics on a living unit. Does not change HP or weapon spec.
    pub fn configure_ballistics(
        &mut self,
        id: u32,
        primary: Ballistics,
        secondary: Ballistics,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        self.agents[i].ballistics = [primary, secondary];
        true
    }

    /// Whether unit index `ui` still owes shots in a committed burst volley.
    pub(super) fn bursting(&self, ui: usize) -> bool {
        self.agents.get(ui).is_some_and(|a| a.burst.left > 0)
    }

    /// Drop invalid committed bursts and restore weapon ROF (no free skip of remaining reload).
    /// Called before `tick_spin` / `resolve_combat`. Stance clears burst without touching cooldown.
    pub(super) fn tick_bursts(&mut self) {
        for ui in 0..self.units.len() {
            if self.agents[ui].burst.left == 0 {
                continue;
            }
            if self.burst_still_valid(ui) {
                continue;
            }
            let rof = self.agents[ui].burst.rof;
            self.agents[ui].burst = BurstState::default();
            self.agents[ui].cooldown = rof;
        }
    }

    /// Clear prior-tick impacts/hits, then resolve projectiles whose due tick has arrived.
    pub(super) fn advance_projectiles(&mut self) {
        self.projectiles.impacts.clear();
        self.projectiles.hits.clear();
        // Same-tick cleanup as hits: drop prior readable campaign HP events, then
        // promote deferred script damage into the readable buffer (Vec reuse).
        self.projectiles.health_changes.clear();
        core::mem::swap(
            &mut self.projectiles.health_changes,
            &mut self.projectiles.health_pending,
        );
        if self.projectiles.flights.is_empty() {
            return;
        }
        self.ensure_occupancy();
        self.projectiles.due.clear();
        let mut w = 0;
        let len = self.projectiles.flights.len();
        for r in 0..len {
            let flight = self.projectiles.flights[r];
            if flight.due_tick <= self.tick {
                self.projectiles.due.push(flight);
            } else {
                self.projectiles.flights[w] = flight;
                w += 1;
            }
        }
        self.projectiles.flights.truncate(w);
        // Stable fire order preserved in `due`.
        for i in 0..self.projectiles.due.len() {
            let flight = self.projectiles.due[i];
            self.detonate_flight(flight);
        }
        self.projectiles.due.clear();
    }

    /// Apply one collected shot: set Shot ballistics fields, ROF, then hit now or queue flight.
    /// Returns `true` only when the shot actually fires; cap deferral and early exits are `false`.
    pub(super) fn fire_shot(&mut self, index: usize, ai: usize, ti: usize) -> bool {
        if index >= self.shot_buf.len() || ai >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        if self.units[ai].hp <= 0 || self.units[ti].hp <= 0 {
            return false;
        }
        let Some(payload) = self.shot_payload(ai, ti) else {
            return false;
        };
        let (ballistics, damage, verses, rof, targets) = payload;
        if damage <= 0 {
            return false;
        }

        let from_x = self.units[ai].x;
        let from_y = self.units[ai].y;
        let aim_x = self.units[ti].x;
        let aim_y = self.units[ti].y;
        let from_id = self.units[ai].id;
        let to_id = self.units[ti].id;
        let firer_side = self.units[ai].side;

        // launch_ticks > 0 (spawned missiles): aim at launch-time ground cell like style 1.
        let style = if ballistics.launch_ticks > 0 {
            1
        } else {
            match ballistics.style {
                1 | 2 => ballistics.style,
                _ => 0,
            }
        };
        let delayed = style != 0 && ballistics.speed_256 > 0;
        let flight = if delayed {
            let d256 = dist_256(from_x, from_y, aim_x, aim_y);
            flight_ticks(
                d256,
                ballistics.speed_256,
                ballistics.launch_ticks,
                ballistics.acceleration_q8,
            )
        } else {
            0
        };

        // At hard cap: defer this delayed fire — no enqueue, no instant damage,
        // no cooldown, leave shot_buf ballistics fields as parent defaults.
        // Already-queued flights are untouched.
        if delayed && self.projectiles.flights.len() >= MAX_FLIGHTS {
            return false;
        }

        self.shot_buf[index].flight = flight;
        self.shot_buf[index].style = if delayed { style } else { 0 };
        self.shot_buf[index].anim = ballistics.anim;
        // One successful fire consumes one burst slot; cooldown is inter-shot delay or ROF.
        self.apply_burst_after_fire(ai, to_id, &ballistics, rof);

        let record = Flight {
            due_tick: self.tick.saturating_add(u32::from(flight)),
            from_id,
            to_id,
            from_x,
            from_y,
            aim_x,
            aim_y,
            style: if delayed { style } else { 0 },
            flight,
            anim: ballistics.anim,
            damage,
            verses,
            firer_side,
            targets,
            spread_256: ballistics.spread_256,
            edge_1000: ballistics.edge_1000,
            affects_allies: ballistics.affects_allies,
        };

        if delayed {
            self.projectiles.flights.push(record);
        } else {
            self.ensure_occupancy();
            self.detonate_flight(record);
        }
        true
    }

    /// Impacts from the latest combat phase (includes misses). Cleared in [`Self::advance_projectiles`].
    pub fn impacts(&self) -> &[Shot] {
        &self.projectiles.impacts
    }

    /// Actual HP deductions from the latest combat phase; `to` is the victim id.
    pub fn hits(&self) -> &[Shot] {
        &self.projectiles.hits
    }

    /// Campaign HP drops for trigger observe: `(id, prev_hp, new_hp, max_hp, is_combat)`.
    ///
    /// Combat detonations (`is_combat=true`) land in this buffer the same tick as
    /// [`Self::hits`] and clear with them. Script cell damage
    /// ([`Self::scenario_damage`], `is_combat=false`) waits in a pending Vec and is
    /// promoted on the next [`Self::advance_projectiles`] cleanup so post-observe
    /// script calls are not lost or duplicated.
    ///
    /// Pre-clear combat (mind-control overload via [`Self::tick_control`]) also stages
    /// through pending with `is_combat=true` so the same-tick promote keeps the event
    /// without double-fire or loss when `tick_control` runs before buffer clear.
    ///
    /// Non-campaign battles never push here (empty slice, no scan).
    ///
    /// TODO(compat): other HP mutation paths (heal / production cap / garrison /
    /// charges / pure remove) are not wired yet — only real positive combat,
    /// overload combat, and scenario cell damage that actually reduce HP are recorded.
    pub fn campaign_health_changes(&self) -> &[(u32, i32, i32, i32, bool)] {
        &self.projectiles.health_changes
    }

    /// Record one campaign HP drop. Combat → readable buffer; script → pending.
    /// No-op when not campaign or HP did not decrease. Does not mutate unit HP.
    pub(super) fn push_campaign_health_change(
        &mut self,
        id: u32,
        ui: usize,
        before: i32,
        after: i32,
        combat: bool,
    ) {
        if !self.campaign || after >= before {
            return;
        }
        let max_hp = self.unit_max_hp(ui).max(0);
        let ev = (
            id,
            before.clamp(0, max_hp),
            after.clamp(0, max_hp),
            max_hp,
            combat,
        );
        if combat {
            self.projectiles.health_changes.push(ev);
        } else {
            self.projectiles.health_pending.push(ev);
        }
    }

    /// Combat (or script) HP drop recorded before [`Self::advance_projectiles`] clears
    /// the readable buffer. Always stages into `health_pending` so the same-tick
    /// promote surfaces the event once; `combat` is preserved in the tuple
    /// (`true` = real combat / any health observe; pure script stays `false`).
    /// No-op when not campaign or HP did not decrease. Does not mutate unit HP.
    pub(super) fn push_campaign_health_change_pre_clear(
        &mut self,
        id: u32,
        ui: usize,
        before: i32,
        after: i32,
        combat: bool,
    ) {
        if !self.campaign || after >= before {
            return;
        }
        let max_hp = self.unit_max_hp(ui).max(0);
        self.projectiles.health_pending.push((
            id,
            before.clamp(0, max_hp),
            after.clamp(0, max_hp),
            max_hp,
            combat,
        ));
    }

    /// Update `Agent::burst` / cooldown after a shot that actually fires.
    fn apply_burst_after_fire(&mut self, ai: usize, to_id: u32, ballistics: &Ballistics, rof: u16) {
        // Target switch mid-volley: drop the old commitment before starting anew.
        if self.agents[ai].burst.left > 0 && self.agents[ai].burst.target != to_id {
            self.agents[ai].burst = BurstState::default();
        }

        if self.agents[ai].burst.left > 0 {
            self.agents[ai].burst.left -= 1;
            self.agents[ai].burst.index = self.agents[ai].burst.index.saturating_add(1);
            if self.agents[ai].burst.left > 0 {
                let index = usize::from(self.agents[ai].burst.index);
                let unit_id = self.units[ai].id;
                let delay = burst_inter_delay(&self.agents[ai].burst.delays, index, unit_id);
                self.agents[ai].cooldown = u16::from(delay);
            } else {
                self.agents[ai].cooldown = self.agents[ai].burst.rof;
                self.agents[ai].burst = BurstState::default();
            }
            return;
        }

        let burst_n = ballistics.burst.min(MAX_BURST);
        if burst_n <= 1 {
            self.agents[ai].cooldown = rof;
            self.agents[ai].burst = BurstState::default();
            return;
        }

        // First shot of a volley: arm remaining shots and the first inter-shot delay.
        self.agents[ai].burst = BurstState {
            left: burst_n - 1,
            index: 0,
            target: to_id,
            rof,
            delays: ballistics.burst_delays,
        };
        let unit_id = self.units[ai].id;
        let delay = burst_inter_delay(&ballistics.burst_delays, 0, unit_id);
        self.agents[ai].cooldown = u16::from(delay);
    }

    fn burst_still_valid(&self, ui: usize) -> bool {
        if ui >= self.units.len() || self.units[ui].hp <= 0 {
            return false;
        }
        if !self.has_weapon(ui) {
            return false;
        }
        let target = match self.agents[ui].order {
            Order::Attack { target } | Order::Guard { target } => target,
            _ => return false,
        };
        if target != self.agents[ui].burst.target {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if self.units[ti].hp <= 0 {
            return false;
        }
        // Skirmish / campaign: only keep a volley while the locked target stays hostile.
        if !self.hostile(self.units[ui].side, self.units[ti].side) {
            return false;
        }
        if !self.can_engage_target(ui, ti) {
            return false;
        }
        if self.hit_damage(ui, ti) <= 0 {
            return false;
        }
        true
    }

    fn shot_payload(&self, ai: usize, ti: usize) -> Option<(Ballistics, i32, [i32; 11], u16, u8)> {
        match self.agents[ai].spec.as_ref() {
            Some(_) => {
                let (slot, weapon) = self.select_engage_weapon(ai, ti)?;
                let ballistics = self.agents[ai].ballistics[usize::from(slot)];
                Some((
                    ballistics,
                    weapon.damage,
                    *weapon.verses,
                    weapon.rof,
                    weapon.targets,
                ))
            }
            None => {
                let stats = kind_stats(self.units[ai].kind);
                Some((
                    self.agents[ai].ballistics[0],
                    stats.damage,
                    [1000; 11],
                    stats.cooldown,
                    TARGETS_ALL,
                ))
            }
        }
    }

    fn detonate_flight(&mut self, flight: Flight) {
        let (impact_x, impact_y, homing_alive) = self.impact_cell(&flight);
        self.projectiles.impacts.push(Shot {
            from: flight.from_id,
            to: flight.to_id,
            x: flight.from_x,
            y: flight.from_y,
            tx: impact_x,
            ty: impact_y,
            tick: self.tick,
            flight: flight.flight,
            style: flight.style,
            anim: flight.anim,
        });

        self.projectiles.candidates.clear();
        if flight.spread_256 == 0 {
            if let Some((victim_id, dist)) =
                self.direct_victim(&flight, impact_x, impact_y, homing_alive)
            {
                self.projectiles.candidates.push((victim_id, dist));
            }
        } else {
            self.collect_spread_candidates(&flight, impact_x, impact_y);
            // Multi-cell footprints can push the same id from several cells;
            // keep shortest distance, then stable id order for damage.
            self.projectiles
                .candidates
                .sort_unstable_by_key(|(id, dist)| (*id, *dist));
            self.projectiles.candidates.dedup_by_key(|(id, _)| *id);
        }

        // Stable order by unit id (ids are unique after splash dedup).
        self.projectiles
            .candidates
            .sort_unstable_by_key(|(id, _)| *id);

        let mut primary_hurt = false;
        for i in 0..self.projectiles.candidates.len() {
            let (victim_id, dist_256) = self.projectiles.candidates[i];
            let Some(vi) = self.index_of(victim_id) else {
                continue;
            };
            if self.units[vi].hp <= 0 {
                continue;
            }
            if !self.splash_eligible(&flight, vi) {
                continue;
            }
            let armor = self.agents[vi].spec.map(|s| s.armor.min(10)).unwrap_or(0);
            let center = mul_millipercent(flight.damage, flight.verses[usize::from(armor)]);
            if center == 0 {
                continue;
            }
            let applied = falloff_damage(center, dist_256, flight.spread_256, flight.edge_1000);
            if applied == 0 {
                continue;
            }
            let before = self.units[vi].hp;
            self.units[vi].hp = self.units[vi].hp.saturating_sub(applied);
            let after = self.units[vi].hp;
            // Campaign only: real HP drop before cull (incl. splash kills). Non-campaign skips.
            self.push_campaign_health_change(victim_id, vi, before, after, true);
            // First living→dead combat kill only; attacker is flight firer (splash included).
            // Mutual exclusion: already-dead victims skipped above; non-lethal skips here.
            if before > 0 && after <= 0 {
                self.record_campaign_event(super::CampaignEvent::Destroyed {
                    id: victim_id,
                    attacker: flight.from_id,
                });
            }
            if victim_id == flight.to_id {
                primary_hurt = true;
                // Friendly fire (affects_allies / allied firer) must not arm player retaliate.
                if self.units[vi].side == SIDE_PLAYER
                    && self.hostile(flight.firer_side, self.units[vi].side)
                {
                    self.agents[vi].retaliate = true;
                }
            }
            let vx = self.units[vi].x;
            let vy = self.units[vi].y;
            self.projectiles.hits.push(Shot {
                from: flight.from_id,
                to: victim_id,
                x: flight.from_x,
                y: flight.from_y,
                tx: vx,
                ty: vy,
                tick: self.tick,
                flight: flight.flight,
                style: flight.style,
                anim: flight.anim,
            });
        }

        if primary_hurt {
            self.retaliate_from_primary(&flight);
        }
    }

    fn impact_cell(&self, flight: &Flight) -> (i32, i32, bool) {
        match flight.style {
            2 => {
                if let Some(ti) = self.index_of(flight.to_id) {
                    if self.units[ti].hp > 0 {
                        return (self.units[ti].x, self.units[ti].y, true);
                    }
                }
                (flight.aim_x, flight.aim_y, false)
            }
            // Arc and instant land on the aimed cell (instant aims at fire-time target cell).
            _ => (flight.aim_x, flight.aim_y, false),
        }
    }

    fn direct_victim(
        &self,
        flight: &Flight,
        impact_x: i32,
        impact_y: i32,
        homing_alive: bool,
    ) -> Option<(u32, u32)> {
        let ti = self.index_of(flight.to_id)?;
        if self.units[ti].hp <= 0 {
            return None;
        }
        match flight.style {
            1 => {
                // Arc: no phantom hit if the target left the aimed cell.
                if !self.unit_covers_cell(ti, flight.aim_x, flight.aim_y) {
                    return None;
                }
            }
            2 => {
                if !homing_alive {
                    return None;
                }
            }
            _ => {
                // Instant: must still occupy the impact cell recorded at fire.
                if !self.unit_covers_cell(ti, impact_x, impact_y) {
                    return None;
                }
            }
        }
        let dist = self.unit_dist_256(ti, impact_x, impact_y);
        Some((flight.to_id, dist))
    }

    fn collect_spread_candidates(&mut self, flight: &Flight, impact_x: i32, impact_y: i32) {
        let radius_cells = spread_scan_radius(flight.spread_256);
        if radius_cells == 0 && flight.spread_256 == 0 {
            return;
        }
        let r = radius_cells;
        let mut dy = -r;
        while dy <= r {
            let mut dx = -r;
            while dx <= r {
                let cx = impact_x.saturating_add(dx);
                let cy = impact_y.saturating_add(dy);
                if let Some(ci) = self.cell_index(cx, cy) {
                    // Dual occupancy: ground (land/water/amphib/base) and air share a cell.
                    self.push_spread_mark(
                        flight,
                        impact_x,
                        impact_y,
                        self.layer_mark(ci, MOBILITY_LAND),
                    );
                    self.push_spread_mark(
                        flight,
                        impact_x,
                        impact_y,
                        self.layer_mark(ci, MOBILITY_FLY),
                    );
                }
                dx = dx.saturating_add(1);
            }
            dy = dy.saturating_add(1);
        }
    }

    /// Push one occupancy mark into splash candidates when in range (id dedup later).
    fn push_spread_mark(&mut self, flight: &Flight, impact_x: i32, impact_y: i32, mark: u16) {
        if mark == 0 {
            return;
        }
        let ui = usize::from(mark.saturating_sub(1));
        if ui >= self.units.len() || self.units[ui].hp <= 0 {
            return;
        }
        let id = self.units[ui].id;
        let dist = self.unit_dist_256(ui, impact_x, impact_y);
        if dist <= u32::from(flight.spread_256) {
            self.projectiles.candidates.push((id, dist));
        }
    }

    fn splash_eligible(&self, flight: &Flight, vi: usize) -> bool {
        let victim = self.units[vi];
        if victim.id == flight.from_id {
            return false;
        }
        // Fire-time firer_side + Battle::allied: no FF unless affects_allies.
        // Snapshot side ignores later control / death of the firer unit.
        if !flight.affects_allies && self.allied(flight.firer_side, victim.side) {
            return false;
        }
        let air = self.agents[vi].mobility == MOBILITY_FLY;
        targets_match(flight.targets, air)
    }

    fn retaliate_from_primary(&mut self, flight: &Flight) {
        let Some(ti) = self.index_of(flight.to_id) else {
            return;
        };
        if self.units[ti].hp <= 0 {
            return;
        }
        // Allied / friendly-fire primaries do not counter; hostile seat 4 does.
        if !self.hostile(flight.firer_side, self.units[ti].side) {
            return;
        }
        if !matches!(self.agents[ti].order, Order::Idle) {
            return;
        }
        if !self.has_weapon(ti) {
            return;
        }
        let Some(ai) = self.index_of(flight.from_id) else {
            return;
        };
        if self.units[ai].hp <= 0 {
            return;
        }
        if !self.can_engage_target(ti, ai) {
            return;
        }
        let attacker_id = flight.from_id;
        self.agents[ti].order = if self.base_ai && !self.campaign {
            Order::Guard {
                target: attacker_id,
            }
        } else {
            Order::Attack {
                target: attacker_id,
            }
        };
    }

    fn unit_covers_cell(&self, ui: usize, x: i32, y: i32) -> bool {
        let u = self.units[ui];
        if let Some(fp) = self.footprint(u.id) {
            let mut dy = 0;
            while dy < fp.h {
                let mut dx = 0;
                while dx < fp.w {
                    if u.x.saturating_add(dx) == x && u.y.saturating_add(dy) == y {
                        return true;
                    }
                    dx = dx.saturating_add(1);
                }
                dy = dy.saturating_add(1);
            }
            false
        } else {
            u.x == x && u.y == y
        }
    }

    fn unit_dist_256(&self, ui: usize, ix: i32, iy: i32) -> u32 {
        let u = self.units[ui];
        if let Some(fp) = self.footprint(u.id) {
            let mut best = u32::MAX;
            let mut dy = 0;
            while dy < fp.h {
                let mut dx = 0;
                while dx < fp.w {
                    let d = dist_256(ix, iy, u.x.saturating_add(dx), u.y.saturating_add(dy));
                    if d < best {
                        best = d;
                    }
                    dx = dx.saturating_add(1);
                }
                dy = dy.saturating_add(1);
            }
            best
        } else {
            dist_256(ix, iy, u.x, u.y)
        }
    }
}

/// Inter-shot cooldown: configured BurstDelay, or deterministic 3..=5 (no global RNG).
fn burst_inter_delay(delays: &[u8; 7], index: usize, unit_id: u32) -> u8 {
    let configured = delays.get(index).copied().unwrap_or(0);
    if configured != 0 {
        configured
    } else {
        (3 + (unit_id.wrapping_add(index as u32) % 3)) as u8
    }
}

fn spread_scan_radius(spread_256: u16) -> i32 {
    if spread_256 == 0 {
        return 0;
    }
    let cells = (u32::from(spread_256).saturating_add(255)) / 256;
    (cells as i32).clamp(1, MAX_SPREAD_CELLS)
}

/// Prep (`launch_ticks`) + travel, saturated then narrowed to `u16`.
/// Ordinary shells (`acceleration_q8 == 0`, no prep) keep the 300-tick cap. Prep missiles
/// or any accel (`acceleration_q8 > 0`, even with `launch_ticks == 0`) allow up to 1800.
/// Accel 0 → immediate speed cap (ceil dist/speed). Accel > 0 → Q8 ramp via
/// arithmetic series + binary search (≤11 probes), no per-tick simulation.
fn flight_ticks(dist_256: u32, speed_256: u16, launch_ticks: u16, acceleration_q8: u16) -> u16 {
    let max = if launch_ticks > 0 || acceleration_q8 > 0 {
        u32::from(MAX_FLIGHT_MISSILE)
    } else {
        u32::from(MAX_FLIGHT)
    };
    let speed = speed_256.max(1);
    let travel = if acceleration_q8 > 0 {
        let max_travel = max
            .saturating_sub(u32::from(launch_ticks))
            .max(u32::from(MIN_FLIGHT));
        let max_travel = u16::try_from(max_travel.min(u32::from(u16::MAX))).unwrap_or(u16::MAX);
        u32::from(accel_travel_ticks(
            dist_256,
            speed,
            acceleration_q8,
            max_travel,
        ))
    } else {
        // Ordinary shells and zero-accel missiles: ceil(dist_256 / speed).
        let s = u32::from(speed);
        let travel = dist_256.saturating_add(s.saturating_sub(1)) / s;
        travel.max(u32::from(MIN_FLIGHT))
    };
    let total = u32::from(launch_ticks).saturating_add(travel);
    let capped = total.min(max).max(u32::from(MIN_FLIGHT));
    u16::try_from(capped.min(u32::from(u16::MAX))).unwrap_or(u16::MAX)
}

/// Cumulative Q8 distance after `n` post-launch ticks.
/// Tick `k` speed = min(speed_256·256, k·acceleration_q8); accel 0 uses the cap every tick.
fn missile_travel_q8(n: u64, speed_256: u16, acceleration_q8: u16) -> u64 {
    if n == 0 || speed_256 == 0 {
        return 0;
    }
    let cap = u64::from(speed_256).saturating_mul(256);
    if acceleration_q8 == 0 {
        return n.saturating_mul(cap);
    }
    let a = u64::from(acceleration_q8);
    // Last tick still on the linear ramp (speed = k·a ≤ cap).
    let k_full = cap / a;
    if k_full == 0 {
        return n.saturating_mul(cap);
    }
    if n <= k_full {
        let tri = n.saturating_mul(n.saturating_add(1)) / 2;
        return a.saturating_mul(tri);
    }
    let tri = k_full.saturating_mul(k_full.saturating_add(1)) / 2;
    let sum_ramp = a.saturating_mul(tri);
    let rest = n - k_full;
    sum_ramp.saturating_add(rest.saturating_mul(cap))
}

/// First travel tick count whose Q8 distance is ≥ `dist_256·256`, clamped to `max_travel`.
fn accel_travel_ticks(dist_256: u32, speed_256: u16, acceleration_q8: u16, max_travel: u16) -> u16 {
    let need = u64::from(dist_256).saturating_mul(256);
    if need == 0 {
        return MIN_FLIGHT;
    }
    let speed = speed_256.max(1);
    if max_travel == 0 {
        return MIN_FLIGHT;
    }
    if missile_travel_q8(u64::from(max_travel), speed, acceleration_q8) < need {
        return max_travel;
    }
    // Binary search first n ∈ [1, max_travel] with travel_q8(n) ≥ need (≤11 probes).
    let mut lo: u16 = 1;
    let mut hi: u16 = max_travel;
    for _ in 0..11 {
        if lo >= hi {
            break;
        }
        let mid = lo + (hi - lo) / 2;
        if missile_travel_q8(u64::from(mid), speed, acceleration_q8) >= need {
            hi = mid;
        } else {
            lo = mid.saturating_add(1);
        }
    }
    lo.max(MIN_FLIGHT)
}

fn falloff_damage(center: i32, dist_256: u32, spread_256: u16, edge_1000: u16) -> i32 {
    if spread_256 == 0 || dist_256 == 0 {
        return center;
    }
    if dist_256 > u32::from(spread_256) {
        return 0;
    }
    let edge = mul_millipercent(center, i32::from(edge_1000));
    // lerp(center, edge, dist/spread) in integer: center + (edge-center)*dist/spread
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

/// Euclidean cell distance in 256ths: floor(sqrt(dx²+dy²) * 256).
fn dist_256(ax: i32, ay: i32, bx: i32, by: i32) -> u32 {
    let dx = i64::from(ax).saturating_sub(i64::from(bx));
    let dy = i64::from(ay).saturating_sub(i64::from(by));
    let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
    if dist_sq <= 0 {
        return 0;
    }
    // floor(sqrt(dist_sq * 65536)) == floor(sqrt(dist_sq) * 256)
    let sq = (dist_sq as u64).saturating_mul(65_536);
    isqrt_u64(sq) as u32
}

fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = x.saturating_add(1) / 2;
    while y < x {
        x = y;
        y = x.saturating_add(n / x) / 2;
    }
    x
}

#[cfg(test)]
mod tests {
    use super::super::{
        CampaignEvent, KIND_INFANTRY, KIND_TANK, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_PLAYER,
        TARGETS_AIR, TARGETS_ALL, TARGETS_GROUND, Unit, UnitSpec, default_hp,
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

    fn gunner(damage: i32, rof: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 200,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn unarmed() -> UnitSpec {
        UnitSpec {
            max_hp: 500,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    fn instant_burst(burst: u8, delays: [u8; 7], anim: [u8; 16]) -> Ballistics {
        Ballistics {
            style: 0,
            speed_256: 0,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim,
            burst,
            burst_delays: delays,
            minimum_256: 0,
            launch_ticks: 0,
            acceleration_q8: 0,
        }
    }

    fn arc_burst(burst: u8, delays: [u8; 7]) -> Ballistics {
        Ballistics {
            style: 1,
            speed_256: 256,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim: *b"ARCSHOT\0\0\0\0\0\0\0\0\0",
            burst,
            burst_delays: delays,
            minimum_256: 0,
            launch_ticks: 0,
            acceleration_q8: 0,
        }
    }

    fn hp(b: &Battle, id: u32) -> i32 {
        b.units().iter().find(|u| u.id == id).unwrap().hp
    }

    fn ai(b: &Battle, id: u32) -> usize {
        b.index_of(id).unwrap()
    }

    #[test]
    fn burst_zero_or_one_keeps_weapon_rof() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(10, 9)));
        assert!(b.configure(2, unarmed()));
        let anim = *b"SINGLE\0\0\0\0\0\0\0\0\0\0";
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [3, 0, 0, 0, 0, 0, 0], anim),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].anim, anim);
        let i = ai(&b, 1);
        assert!(!b.bursting(i));
        assert_eq!(b.agents[i].cooldown, 9);

        assert!(b.configure_ballistics(
            1,
            instant_burst(0, [3, 0, 0, 0, 0, 0, 0], anim),
            Ballistics::default(),
        ));
        b.agents[i].cooldown = 0;
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, 9);
    }

    #[test]
    fn burst_three_fires_on_delay_then_restores_rof() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        const ROF: u16 = 20;
        const D0: u8 = 3;
        const D1: u8 = 5;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        let anim = *b"BURST3\0\0\0\0\0\0\0\0\0\0";
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [D0, D1, 0, 0, 0, 0, 0], anim),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);

        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].anim, anim);
        assert_eq!(b.shots()[0].style, 0);
        let t0 = b.tick_count();
        let i = ai(&b, 1);
        assert!(b.bursting(i));
        assert_eq!(b.agents[i].cooldown, u16::from(D0));
        let hp1 = hp(&b, 2);

        for _ in 0..usize::from(D0) {
            b.tick();
        }
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.tick_count(), t0 + u32::from(D0));
        assert_eq!(b.shots()[0].anim, anim);
        assert_eq!(hp(&b, 2), hp1 - 10);
        assert!(b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, u16::from(D1));
        let t1 = b.tick_count();
        let hp2 = hp(&b, 2);

        for _ in 0..usize::from(D1) {
            b.tick();
        }
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.tick_count(), t1 + u32::from(D1));
        assert_eq!(b.shots()[0].anim, anim);
        assert_eq!(hp(&b, 2), hp2 - 10);
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
    }

    #[test]
    fn burst_zero_delay_uses_deterministic_3_to_5() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(10, 15)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(2, [0; 7], *b"RNDDLY\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        b.attack(&[1], 2);
        b.tick();
        let expected = u16::from(burst_inter_delay(&[0; 7], 0, 1));
        assert!((3..=5).contains(&expected));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, expected);
        assert!(b.bursting(ai(&b, 1)));
    }

    #[test]
    fn burst_clamps_above_eight_and_queues_arc_each_shot() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.configure(1, gunner(5, 30)));
        assert!(b.configure(2, unarmed()));
        // burst 9 → clamp 8; delay 2 between every shot.
        assert!(b.configure_ballistics(1, arc_burst(9, [2; 7]), Ballistics::default(),));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);

        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].style, 1);
        assert!(b.shots()[0].flight > 0);
        assert_eq!(b.impacts().len(), 0);
        assert!(b.bursting(ai(&b, 1)));
        // 7 remaining after first of 8.
        assert_eq!(b.agents[ai(&b, 1)].burst.left, 7);

        let mut arc_shots = 1u8;
        for _ in 0..20 {
            b.tick();
            if !b.shots().is_empty() {
                assert_eq!(b.shots()[0].style, 1);
                assert!(b.shots()[0].flight > 0);
                arc_shots += 1;
            }
            if !b.bursting(ai(&b, 1)) && b.agents[ai(&b, 1)].cooldown == 30 {
                break;
            }
        }
        assert_eq!(arc_shots, 8);
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, 30);
    }

    #[test]
    fn target_death_cancels_remaining_burst_and_applies_rof() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        const ROF: u16 = 18;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(4, [4, 4, 4, 0, 0, 0, 0], *b"CANCEL\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, 4);

        // Target dies while inter-shot delay remains — must not free-fire the rest.
        b.units[ti].hp = 0;
        b.tick();
        assert!(b.index_of(2).is_none());
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
        assert_eq!(b.shots().len(), 0);
    }

    #[test]
    fn target_switch_cancels_remaining_burst_and_applies_rof() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(5, 1),
        );
        const ROF: u16 = 22;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [6, 6, 0, 0, 0, 0, 0], *b"SWITCH\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let t2 = ai(&b, 2);
        b.units[t2].hp = 500;
        let t3 = ai(&b, 3);
        b.units[t3].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].burst.target, 2);

        // Retarget before the next burst shot.
        let i = ai(&b, 1);
        b.agents[i].order = Order::Attack { target: 3 };
        b.tick();
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
    }

    #[test]
    fn missile_pod_prep_plus_flight_hits_after_94_ticks() {
        // Type=Pod Speed=32, distance 8, Pause+Tilt 20+10 → 64 travel + 30 prep = 94.
        // Damage 200 × 50% verses → 100 HP.
        let mut b = Battle::new(
            10,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 8, 0),
            ],
            open_map(10, 1),
        );
        let mut verses = [1000; 11];
        verses[0] = 500;
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 400,
                targets: TARGETS_GROUND,
                range_256: 10 * 256,
                damage: 200,
                rof: 40,
                speed: 0,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                style: 1,
                speed_256: 32,
                spread_256: 0,
                edge_1000: 1000,
                affects_allies: false,
                anim: *b"POD\0\0\0\0\0\0\0\0\0\0\0\0\0",
                burst: 1,
                burst_delays: [0; 7],
                minimum_256: 0,
                launch_ticks: 30,
                acceleration_q8: 0,
            },
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        let hp0 = hp(&b, 2);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].style, 1);
        assert_eq!(b.shots()[0].flight, 94);
        assert_eq!(b.impacts().len(), 0);
        assert_eq!(hp(&b, 2), hp0);
        for _ in 0..93 {
            b.tick();
            assert_eq!(hp(&b, 2), hp0, "must not detonate before due tick");
        }
        b.tick();
        assert_eq!(hp(&b, 2), hp0 - 100);
        assert_eq!(b.impacts().len(), 1);
        assert_eq!(b.impacts()[0].flight, 94);
    }

    #[test]
    fn missile_flight_cap_allows_beyond_300() {
        let ticks = flight_ticks(32 * 400, 32, 1, 0);
        assert!(ticks > 300);
        assert!(ticks <= 1800);
        assert_eq!(flight_ticks(32 * 400, 32, 0, 0), 300);
        assert_eq!(flight_ticks(8 * 256, 32, 30, 0), 94);
    }

    #[test]
    fn missile_zero_accel_synthetic_speed81_flight56() {
        // Speed=32 → speed_256=floor(32*256/100)=81; accel 0 → immediate cap.
        assert_eq!(flight_ticks(8 * 256, 81, 30, 0), 56);
        assert_eq!(missile_travel_q8(26, 81, 0), u64::from(26u32 * 81 * 256));
        assert!(missile_travel_q8(25, 81, 0) < u64::from(8u32 * 256 * 256));
        assert!(missile_travel_q8(26, 81, 0) >= u64::from(8u32 * 256 * 256));
    }

    #[test]
    fn missile_accel_one_rules_unit_flight94() {
        // Acceleration=1 → acceleration_q8=round(1*256)=256; travel 64 + prep 30 = 94.
        assert_eq!(flight_ticks(8 * 256, 81, 30, 256), 94);
        let need = u64::from(8u32 * 256).saturating_mul(256);
        assert!(missile_travel_q8(63, 81, 256) < need);
        assert!(missile_travel_q8(64, 81, 256) >= need);
    }

    #[test]
    fn missile_slow_accel_needs_more_travel_than_zero_accel() {
        // Tiny ramp stays below the zero-accel ceil path for the same cap.
        let zero = flight_ticks(8 * 256, 81, 30, 0);
        let slow = flight_ticks(8 * 256, 81, 30, 1);
        assert!(slow > zero);
        assert!(slow <= 1800);
        assert_eq!(slow, 30 + accel_travel_ticks(8 * 256, 81, 1, 1770));
    }

    #[test]
    fn missile_accel_boundary_zero_dist_and_launch_only() {
        assert_eq!(flight_ticks(0, 81, 30, 256), 31); // prep + MIN_FLIGHT
        assert_eq!(flight_ticks(0, 81, 0, 0), 1);
        assert_eq!(accel_travel_ticks(0, 81, 256, 100), 1);
        // Accel with launch_ticks=0 still ramps and uses the 1800 cap.
        assert_eq!(flight_ticks(8 * 256, 81, 0, 256), 64);
        assert_eq!(flight_ticks(300 * 256, 1, 0, u16::MAX), 1800);
        // Ordinary shell (acceleration_q8=0) keeps the 300 cap.
        assert_eq!(flight_ticks(300 * 256, 1, 0, 0), 300);
    }

    #[test]
    fn missile_accel_max_values_no_overflow() {
        let far = u32::from(u16::MAX).saturating_mul(256);
        let ticks = flight_ticks(far, u16::MAX, 0, 0);
        assert_eq!(ticks, 256);
        assert_eq!(flight_ticks(u32::MAX, u16::MAX, 0, 0), 300);
        let missile = flight_ticks(far, u16::MAX, 1, u16::MAX);
        assert!(missile >= 1);
        assert!(missile <= 1800);
        // Saturating Q8 sum must not panic and must be finite.
        let q8 = missile_travel_q8(1800, u16::MAX, u16::MAX);
        assert!(q8 > 0);
        assert_eq!(q8, missile_travel_q8(1800, u16::MAX, u16::MAX));
        // Cap reached on first tick when accel ≥ speed_256·256.
        assert_eq!(missile_travel_q8(1, 1, u16::MAX), 256);
        assert_eq!(missile_travel_q8(3, 1, u16::MAX), 768);
    }

    #[test]
    fn idle_order_cancels_burst_without_extra_damage() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        const ROF: u16 = 12;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [5, 5, 0, 0, 0, 0, 0], *b"IDLEOK\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        let after_first = hp(&b, 2);
        assert!(b.bursting(ai(&b, 1)));

        let i = ai(&b, 1);
        b.agents[i].order = Order::Idle;
        b.tick();
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
        assert_eq!(hp(&b, 2), after_first);
        assert!(b.shots().is_empty());
    }

    fn splash_spec(damage: i32, targets: u8) -> UnitSpec {
        UnitSpec {
            max_hp: 400,
            targets,
            range_256: 6 * 256,
            damage,
            rof: 20,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn splash_ballistics(spread_256: u16) -> Ballistics {
        Ballistics {
            style: 0,
            speed_256: 0,
            spread_256,
            edge_1000: 1000,
            affects_allies: false,
            anim: *b"SPLASH\0\0\0\0\0\0\0\0\0\0",
            burst: 1,
            burst_delays: [0; 7],
            minimum_256: 0,
            launch_ticks: 0,
            acceleration_q8: 0,
        }
    }

    /// Stack enemy ground + flyer on one cell; dual-layer splash must hit both once.
    #[test]
    fn splash_scans_both_layers_and_dedups_by_id() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(20, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 200;
        b.units[a].hp = 200;
        let hp_g = hp(&b, 2);
        let hp_a = hp(&b, 3);
        let hp_far = hp(&b, 9);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(hp(&b, 2), hp_g - 20, "ground layer candidate");
        assert_eq!(hp(&b, 3), hp_a - 20, "air layer candidate");
        assert_eq!(hp(&b, 9), hp_far, "out of spread untouched");
        let hit_ids: Vec<_> = b.hits().iter().map(|s| s.to).collect();
        assert_eq!(hit_ids, vec![2, 3], "stable id order; each id once");
    }

    #[test]
    fn splash_respects_ag_aa_filters_per_layer() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(15, TARGETS_GROUND)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(256), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 200;
        b.units[a].hp = 200;
        let hp_g = hp(&b, 2);
        let hp_a = hp(&b, 3);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(hp(&b, 2), hp_g - 15);
        assert_eq!(hp(&b, 3), hp_a, "AA-ineligible flyer spared");

        // Retarget with air-only splash from a fresh firer setup.
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(15, TARGETS_AIR)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(256), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 200;
        b.units[a].hp = 200;
        let hp_g = hp(&b, 2);
        let hp_a = hp(&b, 3);
        b.attack(&[1], 3);
        b.tick();
        assert_eq!(hp(&b, 2), hp_g, "AG-ineligible ground spared");
        assert_eq!(hp(&b, 3), hp_a - 15);
    }

    /// Three-seat skirmish: same-team seat 4 spared; independent hostile damaged.
    /// Ally and hostile sit on adjacent cells so ground occupancy does not cover either.
    #[test]
    fn skirmish_splash_spares_teammate_hurts_hostile() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, 4, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        // Player + seat 4 share team 1; seat 1 is independent hostile.
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 0), (4, 1)]));
        assert!(b.configure(1, splash_spec(20, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let ei = ai(&b, 2);
        let mate = ai(&b, 3);
        b.units[ei].hp = 200;
        b.units[mate].hp = 200;
        let hp_enemy = hp(&b, 2);
        let hp_mate = hp(&b, 3);
        // Direct fire_shot: impact on hostile; teammate adjacent inside spread.
        b.shot_buf.push(Shot {
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        assert_eq!(hp(&b, 2), hp_enemy - 20, "hostile primary takes splash");
        assert_eq!(
            hp(&b, 3),
            hp_mate,
            "same-team seat 4 spared without affects_allies"
        );
        assert!(!b.hits().iter().any(|s| s.to == 3));
    }

    #[test]
    fn skirmish_affects_allies_allows_same_team_splash() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, 4, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 0), (4, 1)]));
        assert!(b.configure(1, splash_spec(20, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        let mut ballistics = splash_ballistics(512);
        ballistics.affects_allies = true;
        assert!(b.configure_ballistics(1, ballistics, Ballistics::default()));
        let ei = ai(&b, 2);
        let ti = ai(&b, 3);
        b.units[ei].hp = 200;
        b.units[ti].hp = 200;
        let hp_enemy = hp(&b, 2);
        let hp_mate = hp(&b, 3);
        b.shot_buf.push(Shot {
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        assert_eq!(hp(&b, 2), hp_enemy - 20);
        assert_eq!(
            hp(&b, 3),
            hp_mate - 20,
            "affects_allies explicitly allows teammate splash"
        );
    }

    #[test]
    fn skirmish_hostile_side4_retaliates_allied_primary_does_not() {
        // Hostile seat 4 idle gunner counters a primary hit.
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, 4, KIND_INFANTRY, 1, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        assert!(b.configure(1, gunner(10, 9)));
        assert!(b.configure(2, gunner(5, 9)));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"RET4\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        assert!(b.configure_ballistics(
            2,
            instant_burst(1, [0; 7], *b"IDLE\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        b.agents[ti].order = Order::Idle;
        b.shot_buf.push(Shot {
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 1,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
        });
        assert!(b.fire_shot(0, ai(&b, 1), ti));
        assert!(
            matches!(b.agents[ai(&b, 2)].order, Order::Attack { target: 1 }),
            "hostile seat 4 must counter primary hit"
        );

        // Same-team primary with affects_allies: no counter-fire.
        // Distant independent seat 1 keeps skirmish config valid (not all same team).
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, 4, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 0), (4, 1)]));
        assert!(b.configure(1, gunner(10, 9)));
        assert!(b.configure(2, gunner(5, 9)));
        assert!(b.configure(3, unarmed()));
        let mut ballistics = instant_burst(1, [0; 7], *b"FF\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        ballistics.affects_allies = true;
        assert!(b.configure_ballistics(1, ballistics, Ballistics::default()));
        assert!(b.configure_ballistics(
            2,
            instant_burst(1, [0; 7], *b"IDLE\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        b.agents[ti].order = Order::Idle;
        let hp0 = hp(&b, 2);
        let hp_far = hp(&b, 3);
        b.shot_buf.push(Shot {
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 1,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
        });
        assert!(b.fire_shot(0, ai(&b, 1), ti));
        assert_eq!(
            hp(&b, 2),
            hp0 - 10,
            "affects_allies still damages allied primary"
        );
        assert_eq!(
            hp(&b, 3),
            hp_far,
            "distant seat 1 stays out of the primary hit"
        );
        assert!(
            matches!(b.agents[ai(&b, 2)].order, Order::Idle),
            "allied friendly-fire must not retaliate"
        );
        assert!(!b.agents[ai(&b, 1)].retaliate);
    }

    #[test]
    fn firer_side_snapshot_ignores_later_control_or_death() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                // Extra player so killing the firer cannot end the match mid-flight.
                u(9, SIDE_PLAYER, KIND_INFANTRY, 7, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                // Adjacent ally (not same cell) so splash occupancy still sees both.
                u(3, SIDE_ALLY, KIND_INFANTRY, 4, 0),
            ],
            open_map(8, 1),
        );
        assert!(b.configure(1, splash_spec(20, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                style: 1,
                speed_256: 256,
                spread_256: 512,
                edge_1000: 1000,
                affects_allies: false,
                anim: *b"SNAP\0\0\0\0\0\0\0\0\0\0\0\0",
                burst: 1,
                burst_delays: [0; 7],
                minimum_256: 0,
                launch_ticks: 0,
                acceleration_q8: 0,
            },
            Ballistics::default(),
        ));
        let ei = ai(&b, 2);
        let ai_ally = ai(&b, 3);
        b.units[ei].hp = 200;
        b.units[ai_ally].hp = 200;
        let hp_enemy = hp(&b, 2);
        let hp_ally = hp(&b, 3);
        b.shot_buf.push(Shot {
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 3,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        assert_eq!(b.projectiles.flights.len(), 1);
        assert_eq!(b.projectiles.flights[0].firer_side, SIDE_PLAYER);
        // Contaminate living firer after commit: flip side then kill.
        let fi = ai(&b, 1);
        b.units[fi].side = SIDE_ENEMY;
        b.units[fi].hp = 0;
        let flight = b.projectiles.flights[0].flight;
        for _ in 0..usize::from(flight) {
            b.tick();
        }
        assert_eq!(
            hp(&b, 2),
            hp_enemy - 20,
            "enemy still hit from fire-time side"
        );
        assert_eq!(
            hp(&b, 3),
            hp_ally,
            "campaign ally still spared via fire-time firer_side"
        );
    }

    #[test]
    fn burst_cancels_when_target_no_longer_hostile() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        const ROF: u16 = 16;
        assert!(b.configure(1, gunner(10, ROF)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(3, [4, 4, 0, 0, 0, 0, 0], *b"HOST\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 500;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.bursting(ai(&b, 1)));
        // Target flips to firer side → no longer hostile → remaining burst drops.
        b.units[ti].side = SIDE_PLAYER;
        b.tick();
        assert!(!b.bursting(ai(&b, 1)));
        assert_eq!(b.agents[ai(&b, 1)].cooldown, ROF);
    }

    #[test]
    fn campaign_health_records_lethal_combat_including_splash() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let near = ai(&b, 3);
        b.units[g].hp = 40;
        b.units[near].hp = 40;
        let max2 = b.unit_max_hp(g);
        let max3 = b.unit_max_hp(near);
        b.attack(&[1], 2);
        b.tick();
        // Both victims recorded before cull; lethal after=0 keeps the id.
        let ch = b.campaign_health_changes();
        assert_eq!(ch.len(), 2);
        assert_eq!(ch[0], (2, 40.min(max2), 0, max2, true));
        assert_eq!(ch[1], (3, 40.min(max3), 0, max3, true));
        assert!(b.index_of(2).is_none());
        assert!(b.index_of(3).is_none());
        assert_eq!(b.hits().len(), 2);
    }

    #[test]
    fn campaign_health_continuous_injury_then_clears_with_hits() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(10, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"HPSEQ\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        let max = b.unit_max_hp(ti);
        b.attack(&[1], 2);

        b.tick();
        let ch1 = b.campaign_health_changes();
        assert_eq!(ch1.len(), 1);
        assert_eq!(ch1[0], (2, 200.min(max), 190.min(max), max, true));
        assert_eq!(b.hits().len(), 1);

        b.tick();
        let ch2 = b.campaign_health_changes();
        assert_eq!(ch2.len(), 1, "prior tick events cleared with hits");
        assert_eq!(ch2[0], (2, 190.min(max), 180.min(max), max, true));
        assert_eq!(b.hits().len(), 1);

        // Idle firer: next advance clears readable buffer with no new combat.
        let fi = ai(&b, 1);
        b.agents[fi].order = Order::Idle;
        b.tick();
        assert!(b.campaign_health_changes().is_empty());
        assert!(b.hits().is_empty());
        assert_eq!(hp(&b, 2), 180);
    }

    /// One splash: each wounded id appears once; lethal and surviving both recorded.
    #[test]
    fn campaign_health_splash_once_per_wounded_lethal_and_survive() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 40;
        b.units[a].hp = 200;
        let max2 = b.unit_max_hp(g);
        let max3 = b.unit_max_hp(a);
        b.attack(&[1], 2);
        b.tick();
        let ch = b.campaign_health_changes();
        assert_eq!(ch.len(), 2, "each wounded id once (dual-layer same cell)");
        assert_eq!(ch[0], (2, 40.min(max2), 0, max2, true));
        assert_eq!(ch[1], (3, 200.min(max3), 150.min(max3), max3, true));
        assert!(b.index_of(2).is_none(), "lethal victim culled");
        assert_eq!(hp(&b, 3), 150, "survivor keeps reduced hp");
        assert_eq!(b.hits().len(), 2);
        let ids: Vec<_> = ch.iter().map(|e| e.0).collect();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn non_campaign_combat_creates_no_health_events() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(10, 9)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"NOCAMP\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 200;
        let before = hp(&b, 2);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(hp(&b, 2), before - 10);
        assert_eq!(b.hits().len(), 1, "shots/hits unchanged");
        assert!(
            b.campaign_health_changes().is_empty(),
            "non-campaign must not allocate health events"
        );
        assert!(b.projectiles.health_pending.is_empty());
    }

    /// Pre-clear combat (overload-shaped) promotes once with warhead; script stays false.
    #[test]
    fn pre_clear_combat_promotes_with_warhead_script_stays_false_no_replay() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            open_map(5, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(10, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"PRECLR\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let mid = ai(&b, 2);
        let far = ai(&b, 3);
        b.units[mid].hp = 80;
        b.units[far].hp = 90;
        let max2 = b.unit_max_hp(mid);
        let max3 = b.unit_max_hp(far);

        // Staged before clear: combat=true must not be lost when advance clears.
        b.units[mid].hp = 50;
        b.push_campaign_health_change_pre_clear(2, mid, 80, 50, true);
        assert!(b.campaign_health_changes().is_empty());
        assert_eq!(b.projectiles.health_pending.len(), 1);

        // Pure script stays false and also stages through pending.
        b.units[far].hp = 70;
        b.push_campaign_health_change(3, far, 90, 70, false);
        assert_eq!(b.projectiles.health_pending.len(), 2);

        b.attack(&[1], 2);
        b.tick();
        let ch = b.campaign_health_changes();
        assert!(
            ch.iter()
                .any(|e| e.0 == 2 && e.1 == 80.min(max2) && e.2 == 50.min(max2) && e.4),
            "pre-clear combat promoted: {ch:?}"
        );
        assert!(
            ch.iter()
                .any(|e| e.0 == 3 && e.1 == 90.min(max3) && e.2 == 70.min(max3) && !e.4),
            "script remains is_combat=false: {ch:?}"
        );
        assert_eq!(
            ch.iter().filter(|e| e.0 == 2 && e.4).count(),
            2,
            "pre-clear combat + same-tick warhead: {ch:?}"
        );
        assert!(
            ch.iter()
                .any(|e| e.0 == 2 && e.1 == 50.min(max2) && e.2 == 40.min(max2) && e.4),
            "warhead combat after pre-clear: {ch:?}"
        );

        let fi = ai(&b, 1);
        b.agents[fi].order = Order::Idle;
        b.tick();
        assert!(
            !b.campaign_health_changes()
                .iter()
                .any(|e| e.0 == 2 && e.1 == 80),
            "pre-clear combat must not replay next tick"
        );
        assert!(b.projectiles.health_pending.is_empty());
    }

    #[test]
    fn campaign_destroyed_records_direct_kill_with_flight_firer() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(50, 9)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"KILL1\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 40;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.index_of(2).is_none());
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }]
        );
        assert_eq!(b.hits().len(), 1);
        assert_eq!(b.hits()[0].from, 1);
        assert_eq!(b.hits()[0].to, 2);
        // Observer clear reuses capacity; next non-lethal must not resurrect Destroyed.
        b.clear_campaign_events();
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn campaign_destroyed_splash_uses_firer_not_aim_or_nearest() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let near = ai(&b, 3);
        b.units[g].hp = 40;
        b.units[near].hp = 40;
        b.attack(&[1], 2);
        b.tick();
        // Primary + splash victim both die; attacker is flight.from_id for both.
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Destroyed { id: 2, attacker: 1 },
                CampaignEvent::Destroyed { id: 3, attacker: 1 },
            ]
        );
        assert!(b.index_of(2).is_none());
        assert!(b.index_of(3).is_none());
        assert_eq!(b.hits().len(), 2);
        assert!(b.hits().iter().all(|s| s.from == 1));
    }

    #[test]
    fn campaign_destroyed_skips_nonlethal_then_records_once_on_death() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gunner(10, 1)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"WOUND\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 25;
        b.attack(&[1], 2);

        b.tick();
        assert_eq!(hp(&b, 2), 15);
        assert!(
            b.campaign_events().is_empty(),
            "non-lethal must not raise Destroyed"
        );
        assert_eq!(b.campaign_health_changes().len(), 1);

        b.tick();
        assert_eq!(hp(&b, 2), 5);
        assert!(b.campaign_events().is_empty());

        b.tick();
        assert!(b.index_of(2).is_none());
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }],
            "exactly one Destroyed on first living→dead"
        );

        // Idle firer: no duplicate Destroyed after cull.
        let fi = ai(&b, 1);
        b.agents[fi].order = Order::Idle;
        b.tick();
        assert_eq!(
            b.campaign_events().len(),
            1,
            "Destroyed accumulates until observer clear; no duplicate kill"
        );
    }

    #[test]
    fn campaign_destroyed_splash_lethal_and_survive_once_each() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(3, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        let g = ai(&b, 2);
        let a = ai(&b, 3);
        b.units[g].hp = 40;
        b.units[a].hp = 200;
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }],
            "survivor must not get Destroyed"
        );
        assert!(b.index_of(2).is_none());
        assert_eq!(hp(&b, 3), 150);
        assert_eq!(b.hits().len(), 2);
        assert_eq!(b.campaign_health_changes().len(), 2);
    }

    #[test]
    fn non_campaign_combat_creates_no_destroyed_events() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, gunner(50, 9)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_ballistics(
            1,
            instant_burst(1, [0; 7], *b"NOCD\0\0\0\0\0\0\0\0\0\0\0\0"),
            Ballistics::default(),
        ));
        let ti = ai(&b, 2);
        b.units[ti].hp = 40;
        b.attack(&[1], 2);
        b.tick();
        assert!(b.index_of(2).is_none(), "lethal still culls");
        assert_eq!(b.hits().len(), 1);
        assert!(
            b.campaign_events().is_empty(),
            "non-campaign must not record Destroyed"
        );
    }

    #[test]
    fn campaign_destroyed_mutual_exclusion_same_victim_one_event() {
        // Two instant splash firers aimed so both wound the same low-HP victim
        // in one tick via fire_shot; only the first lethal application records.
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(4, SIDE_PLAYER, KIND_TANK, 5, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
            ],
            open_map(6, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(4, splash_spec(50, TARGETS_ALL)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure(9, unarmed()));
        assert!(b.configure_ballistics(1, splash_ballistics(512), Ballistics::default()));
        assert!(b.configure_ballistics(4, splash_ballistics(512), Ballistics::default()));
        let ei = ai(&b, 2);
        b.units[ei].hp = 30;
        b.shot_buf.push(Shot {
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
        });
        b.shot_buf.push(Shot {
            from: 4,
            to: 2,
            x: 5,
            y: 0,
            tx: 2,
            ty: 0,
            tick: 0,
            flight: 0,
            style: 0,
            anim: [0; 16],
        });
        assert!(b.fire_shot(0, ai(&b, 1), ei));
        // Victim already dead: second shot must not fire or re-record.
        assert!(!b.fire_shot(1, ai(&b, 4), ei));
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }]
        );
        assert_eq!(
            b.campaign_events()
                .iter()
                .filter(|e| matches!(e, CampaignEvent::Destroyed { id: 2, .. }))
                .count(),
            1
        );
    }
}
