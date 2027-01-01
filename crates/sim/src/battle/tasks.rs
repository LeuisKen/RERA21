//! Deterministic per-tick task order for the battle kernel.
//!
//! [`Battle::tick`] delegates here so subsystem advances stay in one place:
//! clocks → abilities → AI / movement → detection → facility entry → combat →
//! field → order queues → cull / cleanup → production → win check.
//!
//! Order mirrors the baseline game update chain (objects → traits → field FX)
//! without a dynamic task runner or heap-allocated task graph.
//!
//! AI reads all damage settled in a step. Combat effects only consume hits
//! from their own phase. Both views borrow the same ordered records.
//!
//! Observers drain typed pulses via [`Battle::consume_events`] after the tick;
//! this loop never auto-consumes (interest masks stay under the caller).

use super::Battle;

impl Battle {
    /// Full simulation step used by [`Battle::tick`] after the ended-gate.
    pub(super) fn run_tick_tasks<F: FnMut(super::RepairAccount, u32) -> bool>(
        &mut self,
        explored: &dyn Fn(u8, i32, i32) -> bool,
        apply: impl FnOnce(&mut Self) -> F,
    ) {
        // Admission is scoped to the issuing seat. During the shared step,
        // already-admitted boarding, capture and repair visits must continue
        // for every human owner, independent of the local camera.
        self.resolving_human_orders = !self.human_banks.is_empty();
        self.tick_body_frames();
        if self.settled_deployments != 0 {
            self.deployment_cues.drain(..self.settled_deployments);
            self.settled_deployments = 0;
        }
        if self.settled_facilities != 0 {
            self.facility_cues.drain(..self.settled_facilities);
            self.settled_facilities = 0;
        }
        self.begin_grid_visits();
        self.begin_wound_tick();
        self.tick = self.tick.saturating_add(1);
        self.order_bank.vacated_ground.clear();
        self.target_watch_ready = false;
        self.shot_buf.clear();
        self.projectiles.disclosures.clear();
        self.projectiles.aircraft_sight.clear();
        self.combat_visuals.clear();
        self.advance_infantry_ends();
        self.losses.clear();
        self.launches.clear();
        self.demolitions.clear();
        self.projectiles.debris_bursts.clear();
        // Pad ability rows for any append-only spawn that skipped insert hooks.
        self.sync_binding_rows();

        if !self.scripted_warps.is_empty() {
            self.advance_scripted_warps();
        }
        self.tick_radiation(self.tick);
        let mut debit = apply(self);

        // --- clocks / status (control ends with tick_status = 状态过期) ------
        // Detonate expired C4 before units act; hp=0 corpses skip fire and cull later.
        self.tick_charges();
        self.tick_cooldowns();
        self.tick_control();
        self.tick_abilities();
        // Charged beams resolve against the opening positions. Infantry can
        // react to the hit on their posture visit in this same step.
        self.advance_projectiles();
        let opening_wounds = self.combat_wounds().len();
        self.abilities_on_combat_wounds();

        // --- targeting / AI / movement --------------------------------------
        // Auto-target uses prior-tick sensor stamps (movers have not stepped yet).
        self.prepare_targeting_index();
        if self.campaign {
            self.discover_objects(explored);
            self.tick_hunters(explored);
        }
        self.update_maneuvers(explored);
        self.base_defense();
        self.enemy_aggression();
        self.player_retaliation();
        self.target_watch_ready = false;
        self.invalidate_targeting_index();
        self.tick_factory_exits();
        self.tick_recruits();
        // Factory lane spawns via stacked occ insert; keep ability rows aligned.
        self.sync_binding_rows();
        self.resolve_movement_with_accounts(&mut debit);
        self.finish_factory_arrivals();
        self.tick_hovercraft();
        self.reposition_obscured_vehicles();
        // Resolve movement damage before testing camouflage at the new position.
        let early_wounds = self.combat_wounds().len();
        self.reveal_wounds_since(opening_wounds);
        self.visit_disguises();
        // Perception after movers: restamp sensors / gap / psychic to new cells
        // before projectile & combat gates that read cloak / disguise / sensors.
        self.tick_detection();
        self.tick_boarding();
        self.tick_engineers();
        self.tick_garrisons();
        self.tick_entries_with_accounts(&mut debit);
        self.target_watch_ready = false;

        // --- combat / projectiles / field -----------------------------------
        self.replenish_rails();
        self.tick_bursts();
        self.tick_spin();
        self.resolve_landings();
        self.advance_wrecks();
        self.advance_sinking();
        self.tick_open_topped();
        // Units commit their shots before the ordered projectile visit.
        self.aim_turrets();
        self.resolve_combat();
        // Aircraft finish their approach before the depot's Guard visit.
        self.visit_building_guards();
        self.visit_departures();
        self.finish_drive_aim();
        self.target_watch_ready = false;
        self.visit_live_gas();
        self.visit_projectiles(0);
        self.reveal_wounds_since(early_wounds);
        // Turret step then body TurnTask step in one pass (see turn_turrets).
        self.turn_turrets();
        self.advance_fields();
        self.target_watch_ready = false;
        self.settle_field();
        self.tick_order_queues();

        // --- cleanup / production / settlement ------------------------------
        self.cull_dead();
        self.cull_passengers();
        self.release_lost_control();
        // Orphan wingmen before win check so a lost carrier cannot leave deciding craft.
        self.cull_sorties();
        self.production_tick();
        self.refresh_winner();
        self.settled_deployments = self.deployment_cues.len();
        self.settled_facilities = self.facility_cues.len();
        self.finish_wound_tick();
        self.resolving_human_orders = false;
    }
}
