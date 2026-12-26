//! Match-side unit ability binding and tick glue.
//! Translates once-parsed [`Rules`] ability / general tables into
//! `rera21_sim::battle` ability clocks. Sim owns state machines; this layer
//! owns type-index maps, power-center rebuilds, and spawn drains.
//!
//! # Integrator wiring
//! Owned by [`super::bindings::SessionBindings`] (open / prepare / settle / drain).
//! [`Self::prepare_tick`] before [`Battle::tick`], [`Self::settle_after_sim`]
//! after — never a second `tick_abilities`. Session drains mutations / survivors /
//! delayed once after settle and spawns via reinforce + bind_unit.
//!
//! House self-heal stacking remains in [`super::facilities`]; this module does
//! not duplicate InfantryGainSelfHeal ticks.

use std::collections::HashMap;

use rera21_sim::battle::{
    AbilityGlobals, AbilityPulse, Battle, CombatDamage, CrewTables, DelayedSpawn, GunnerMode,
    KIND_BASE, KIND_INFANTRY, KIND_TANK, MutationJob, RepairGlobals as SimRepairGlobals,
    SurvivorPlan, UnitAbilityBind, VeteranLevel,
};

use super::UnitMeta;
use crate::rules::{AbilityProfile, CountrySide, General, RepairGlobals, Rules, Techno};

impl super::BattleSession {
    pub fn inactive_brightness(&self, id: u32) -> Option<u16> {
        if !self.unit_offline(id) {
            return None;
        }
        Some(self.rules.as_ref()?.powered_dim_256)
    }

    pub fn lost_player_control_center(&self) -> bool {
        self.bindings.abilities().pulses().iter().any(|pulse| {
            if let AbilityPulse::PowerOffline {
                id,
                offline: true,
                from_center: true,
            } = *pulse
            {
                return self
                    .battle
                    .as_ref()
                    .and_then(|battle| super::unit_by_sorted_id(battle.units(), id))
                    .is_some_and(|u| u.side == super::SIDE_PLAYER);
            }
            false
        })
    }

    pub fn newly_deactivated(&self) -> impl Iterator<Item = u32> + '_ {
        self.bindings
            .abilities()
            .pulses()
            .iter()
            .filter_map(|pulse| match *pulse {
                AbilityPulse::PowerOffline {
                    id, offline: true, ..
                } => Some(id),
                _ => None,
            })
    }

    /// A placed sentry's current idle sequence and simulation age. Slot zero
    /// means Ready; None leaves other infantry on their own animation path.
    pub fn sentry_idle(&self, id: u32) -> Option<(u8, u32)> {
        let battle = self.battle.as_ref()?;
        let action = battle.sentry_idle(id)?;
        let unit = super::unit_by_sorted_id(battle.units(), id)?;
        super::unit_visible(unit, self.vision.as_ref(), battle).then_some(action)
    }
}

/// Per-session ability binder.
#[derive(Default)]
pub(super) struct SessionAbilities {
    /// Lowercased type id → techno index (rules ability table key).
    type_index: HashMap<String, u16>,
    /// Techno index → packed type_key used by PoweredUnit / PowersUnit match.
    type_keys: HashMap<u16, u16>,
    /// Next monotonic type_key allocator (1..).
    next_key: u16,
    /// PowersUnit target name (lower) → type_key of the powered vehicle class.
    powers_lookup: HashMap<String, u16>,
    globals: AbilityGlobals,
    crew_prices: Vec<Option<(super::factory::PriceBook, u8)>>,
    /// Scratch drains.
    mutations: Vec<MutationJob>,
    survivors: Vec<SurvivorPlan>,
    delayed: Vec<DelayedSpawn>,
    /// Last observed pulses (cleared each tick after read).
    pulses: Vec<AbilityPulse>,
    /// Player combatant faction (0 Allied / 1 Soviet / 2 Yuri) for crew side tables.
    player_faction: u8,
    /// Optional `[Countries]` id for side-0 CountrySide resolution.
    player_country: Option<String>,
    seat_countries: Vec<(u8, String)>,
    mission_countries: Vec<(u32, String)>,
    /// House power grid online (from Factory::control_powered).
    grid_powered: bool,
    /// Bound mutation infantry type index + 1 (0 = unset).
    mutation_type: u16,
    /// Bound mutation animation duration in ticks (0 = gated off).
    mutation_duration: u32,
}

impl SessionAbilities {
    /// Build globals + type indexes from rules; push globals into the battle.
    pub(super) fn new(
        rules: Option<&Rules>,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
    ) -> Self {
        let mut session = Self::from_rules(rules, battle, 0, None, true);
        session.rebind_roster(battle, meta, rules);
        battle.detection_set_power(super::SIDE_PLAYER, true);
        session
    }

    /// Load the type tables before binding house-specific defaults to the roster.
    pub(super) fn from_rules(
        rules: Option<&Rules>,
        battle: &mut Battle,
        player_faction: u8,
        player_country: Option<&str>,
        grid_powered: bool,
    ) -> Self {
        let mut session = Self {
            player_faction,
            player_country: player_country
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
            grid_powered,
            ..Self::default()
        };
        if let Some(rules) = rules {
            session.ingest_rules(rules);
            let crew = session.globals.crew;
            battle.set_crew_types(
                [
                    crew.allied_crew,
                    crew.soviet_crew,
                    crew.third_crew,
                    crew.engineer,
                    crew.technician,
                ]
                .into_iter()
                .filter_map(|key| {
                    let t = session.techno_for_type_key(rules, key)?;
                    (t.kind == KIND_INFANTRY).then_some((key, t.strength.max(1), t.mobility))
                }),
            );
            battle.set_rotor_hunt_ticks(rules.general.hunt_ticks);
            battle.set_infantry_attack_ticks(rules.general.attack_ticks);
            battle.set_sabotage_ticks(rules.general.sabotage_ticks);
            battle.set_ingress_ticks(rules.general.capture_ticks, rules.general.enter_ticks);
            battle.set_unload_ticks(rules.general.unload_ticks);
            let cfg = &rules.general.prism;
            let support = rules.get(&cfg.type_id).and_then(|tower| {
                let secondary = tower.secondary.as_ref()?;
                let secondary_laser = secondary.ballistics.laser_id.checked_sub(1)?;
                let profile = rules.weapons.lasers.get(secondary_laser as usize)?;
                Some(rera21_sim::battle::PrismSupport {
                    type_key: *session.type_keys.get(&tower.index)?,
                    fire_up: cfg.fire_up,
                    animated_fire: cfg.animated_fire,
                    range_256: secondary.range_256.max(0) as u32,
                    height: cfg.support_height,
                    max: cfg.support_max,
                    modifier_1000: cfg.support_modifier_1000,
                    duration: cfg.support_duration.unwrap_or(profile.duration),
                    delay: cfg.support_delay.unwrap_or(secondary.rof),
                })
            });
            battle.set_laser_profiles(&rules.weapons.lasers, support);
            battle.set_projectile_payloads(&rules.weapons.payloads);
            session.apply_combat_damage(battle, rules);
            session.bind_mutation(battle, rules, Some((0, rules.mutation_duration())));
            session.apply_open_topped_combat(battle, rules);
        }
        battle.set_ability_globals(session.globals);
        session
    }

    /// Cache sale and experience quotes together. Only a changed price
    /// book or faction requires revisiting the production catalog.
    pub(super) fn sync_crew_prices(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        factory: &super::factory::Factory,
        opponents: &[super::opponent::Opponent],
    ) {
        self.bind_crew_prices(
            battle,
            rules,
            0,
            self.house_side_for(rules, 0),
            factory.crew_prices(),
        );
        for opp in opponents {
            let (book, faction, country) = opp.crew_prices();
            let house = country_side_for_battle_side(rules, 0, faction, country);
            self.bind_crew_prices(battle, rules, opp.side(), house, book);
        }
    }

    fn bind_crew_prices(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        side: u8,
        house: u8,
        prices: super::factory::PriceBook,
    ) {
        let seat = usize::from(side);
        if self.crew_prices.len() <= seat {
            self.crew_prices.resize(seat + 1, None);
        }
        if self.crew_prices[seat] == Some((prices, house)) {
            return;
        }
        self.crew_prices[seat] = Some((prices, house));
        battle.set_crew_quotes(side, house, self.return_quotes(rules, prices, side == 0));
        battle.set_experience_prices(side, self.experience_prices(rules, prices));
    }

    pub(super) fn set_seat_countries(&mut self, countries: &[(u8, String)]) {
        self.seat_countries = countries.to_vec();
    }

    pub(super) fn unit_country(&self, battle: &Battle, id: u32, side: u8) -> Option<&str> {
        if let Some(house) = battle.mission_house(id)
            && let Some((_, country)) = self
                .mission_countries
                .iter()
                .find(|(slot, _)| *slot == house)
        {
            return Some(country);
        }
        if side == 0 {
            self.player_country.as_deref()
        } else {
            self.seat_countries
                .iter()
                .find(|(seat, _)| *seat == side)
                .map(|(_, id)| id.as_str())
        }
    }

    pub(super) fn bind_campaign_crew(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        mission: &super::Mission,
        player: Option<&str>,
    ) {
        // The active player uses live factory quotes, including plant discounts.
        let local = player.and_then(|name| mission.house_slot(name));
        self.mission_countries.clear();
        for (name, country) in mission.houses.countries() {
            let Some(slot) = mission.house_slot(name) else {
                continue;
            };
            self.mission_countries.push((slot, country.to_string()));
            if Some(slot) == local {
                continue;
            }
            let Some(profile) = rules.country(country) else {
                continue;
            };
            let book = super::factory::PriceBook::for_country(rules, Some(country));
            battle.set_mission_crew_quotes(
                slot,
                profile.side as u8,
                self.return_quotes(rules, book, false),
            );
            battle.set_mission_experience_prices(slot, self.experience_prices(rules, book));
        }
    }

    fn experience_prices<'a>(
        &'a self,
        rules: &'a Rules,
        prices: super::factory::PriceBook,
    ) -> impl Iterator<Item = (u16, u32)> + 'a {
        rules.iter().filter_map(move |t| {
            let key = *self.type_keys.get(&t.index)?;
            Some((key, prices.price(rules, t)))
        })
    }

    fn return_quotes<'a>(
        &'a self,
        rules: &'a Rules,
        prices: super::factory::PriceBook,
        player: bool,
    ) -> impl Iterator<Item = (u16, u32, bool)> + 'a {
        rules.iter().filter_map(move |t| {
            let key = *self.type_keys.get(&t.index)?;
            if t.kind != KIND_BASE {
                return Some((key, prices.refund(rules, t, player), false));
            }
            if !rules.abilities(t.index)?.crewed {
                return None;
            }
            Some((
                key,
                prices.structure_refund(rules, t),
                t.primary.is_some() || t.secondary.is_some(),
            ))
        })
    }

    /// Drop drains / centers on session clear (keeps capacity via Default).
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Refresh house power-grid flag used by PowersUnit centers.
    pub(super) fn set_grid_powered(&mut self, powered: bool) {
        self.grid_powered = powered;
    }

    /// Bound mutation infantry (rules index + 1) and duration after open.
    pub(super) fn mutation_bind(&self) -> (u16, u32) {
        (self.mutation_type, self.mutation_duration)
    }

    /// Re-apply ability binds for the living roster (start / restart).
    pub(super) fn rebind_roster(
        &mut self,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        rules: Option<&Rules>,
    ) {
        let units: Vec<(u32, u8)> = battle
            .units()
            .iter()
            .filter(|u| u.hp > 0)
            .map(|u| (u.id, u.side))
            .collect();
        for (id, side) in units {
            let _ = self.bind_unit(battle, meta, rules, id, side);
        }
    }

    /// Bind one living unit from its meta type id + rules profile.
    pub(super) fn bind_unit(
        &mut self,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        rules: Option<&Rules>,
        id: u32,
        side: u8,
    ) -> bool {
        let Some(rules) = rules else {
            return battle.configure_abilities(id, UnitAbilityBind::default());
        };
        let type_id = meta.get(&id).and_then(|m| m.type_id.as_deref());
        let Some(type_id) = type_id else {
            return battle.configure_abilities(id, UnitAbilityBind::default());
        };
        let Some(techno) = rules.get(type_id) else {
            return battle.configure_abilities(id, UnitAbilityBind::default());
        };
        let fallback;
        let profile = if let Some(profile) = rules.abilities(techno.index) {
            profile
        } else {
            fallback = AbilityProfile {
                crushable: techno.kind == KIND_INFANTRY,
                ..Default::default()
            };
            &fallback
        };
        let mut bind = self.make_bind(rules, techno, profile, side);
        if profile.perma_disguise
            && profile.can_disguise
            && let Some(name) = self.unit_country(battle, id, side)
            && let Some(country) = rules.country(name)
        {
            bind.house_side = country.side as u8;
        }
        if profile.trainable
            && let Some(country) = self.unit_country(battle, id, side)
            && let Some(profile) = rules.country(country)
        {
            let list: &[String] = match techno.kind {
                KIND_INFANTRY => &profile.veteran_infantry,
                KIND_TANK if rules.aircraft_type(techno.index) => &profile.veteran_aircraft,
                KIND_TANK => &profile.veteran_units,
                _ => &[][..],
            };
            if list
                .iter()
                .any(|name| name.trim().eq_ignore_ascii_case(&techno.id))
            {
                bind.initial_level = VeteranLevel::Veteran;
            }
        }
        if !battle.configure_abilities(id, bind) {
            return false;
        }
        if techno.kind == KIND_INFANTRY {
            battle.configure_infantry_posture(id, profile.crawls, profile.fraidycat);
            battle.configure_infantry_idle(
                id,
                rules.general.audio_visual.idle_period_q16,
                profile.fraidycat,
                type_id.eq_ignore_ascii_case("COW"),
            );
        }
        if techno.turret.is_some() {
            battle.configure_turret_dwell(id, rules.general.guard_area_targeting_delay);
        }
        if techno.kind == KIND_BASE {
            battle.configure_building_guard(
                id,
                profile.simple_guard,
                profile.unit_repair,
                rules.general.guard_ground_ticks,
            );
        }
        if techno.kind == KIND_BASE && (profile.unit_repair || profile.bunker) {
            battle.configure_driveway(
                id,
                profile.impassable_rows,
                profile.docking_offsets.first().copied().flatten(),
                rules.general.repair_visit_ticks,
            );
        }
        if techno.kind == KIND_BASE && profile.helipad {
            battle.configure_airfield(
                id,
                techno.index,
                profile.unit_reload,
                &profile.docking_offsets,
            );
        } else if techno.mobility == rera21_sim::battle::MOBILITY_FLY
            && techno.jumpjet.is_none()
            && (profile.airport_bound || rules.is_pad_aircraft(type_id))
        {
            let rule = rera21_sim::battle::FixedWingProfile {
                attitude: profile.flight_attitude,
                speed: techno.speed,
                turn_step32: profile.aircraft_turn_step32,
                flight_level: rules.flight_level_of(techno),
                ammo: profile.ammo,
                initial_ammo: profile.initial_ammo,
                reload_ticks: profile.aircraft_reload_ticks,
                attack_rate_ticks: profile.aircraft_attack_rate_ticks,
                slowdown_distance: profile.aircraft_slowdown_distance,
            };
            if !battle.configure_fixed_wing(id, rule, rules.dock_allow_list(type_id)) {
                return false;
            }
        }
        battle.set_tilts_when_crushing(id, profile.tilts_when_crushing);
        battle.configure_crushing(
            id,
            rera21_sim::battle::CrushProfile {
                crusher: profile.crusher,
                omni_crusher: profile.omni_crusher,
                crush_walls: profile.crush_walls,
            },
            profile.crushable,
            profile.deployed_crushable,
            profile.omni_crush_resistant,
        );
        self.bind_transport_loadout(battle, rules, techno, profile, id);
        true
    }

    /// The simulation owns the typed provider list. Only the grid can change
    /// independently of an actor bind, capture, sale or destruction.
    pub(super) fn prepare_tick(
        &mut self,
        battle: &mut Battle,
        _meta: &HashMap<u32, UnitMeta>,
        _rules: Option<&Rules>,
        grid_powered: bool,
    ) {
        self.grid_powered = grid_powered;
        battle.detection_set_power(super::SIDE_PLAYER, grid_powered);
    }

    /// After [`Battle::tick`]: capture ability pulses once. Does **not** call
    /// `tick_abilities` (already settled inside the sim task order).
    /// The simulator has already switched ranked loadouts before publishing.
    pub(super) fn settle_after_sim(
        &mut self,
        battle: &mut Battle,
        _meta: &HashMap<u32, UnitMeta>,
        _rules: Option<&Rules>,
        grid_powered: bool,
    ) {
        self.grid_powered = grid_powered;
        self.pulses.clear();
        self.pulses.extend_from_slice(battle.ability_pulses());
        battle.clear_ability_pulses();
    }

    /// Legacy name: prepare centers only. Prefer [`Self::prepare_tick`] before
    /// the sim tick and [`Self::settle_after_sim`] after it.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        rules: Option<&Rules>,
    ) {
        self.prepare_tick(battle, meta, rules, self.grid_powered);
    }

    /// Same as [`Self::tick`] (centers only — no second `tick_abilities`).
    pub(super) fn tick_with_power(
        &mut self,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        rules: Option<&Rules>,
        grid_powered: bool,
    ) {
        self.prepare_tick(battle, meta, rules, grid_powered);
    }

    /// Pulses from the last [`Self::tick`].
    pub(super) fn pulses(&self) -> &[AbilityPulse] {
        &self.pulses
    }

    /// Drain due mutation jobs from the sim.
    pub(super) fn drain_mutations(&mut self, battle: &mut Battle) -> &[MutationJob] {
        battle.drain_mutations(&mut self.mutations);
        &self.mutations
    }

    /// Drain survivor plans from the sim.
    pub(super) fn drain_survivors(&mut self, battle: &mut Battle) -> &[SurvivorPlan] {
        battle.drain_survivors(&mut self.survivors);
        &self.survivors
    }

    /// Drain delayed child spawns from the sim.
    pub(super) fn drain_delayed(&mut self, battle: &mut Battle) -> &[DelayedSpawn] {
        battle.drain_delayed_spawns(&mut self.delayed);
        &self.delayed
    }

    /// Resolve crew type index for a survivor plan's ordinary crew slot.
    /// Returned value is rules techno index + 1 (0 = unknown).
    pub(super) fn crew_type_for_plan(&self, plan: &SurvivorPlan, house_side: u8) -> u16 {
        let _ = plan;
        self.globals.crew.crew_type_for_side(house_side)
    }

    pub(super) fn engineer_type(&self) -> u16 {
        self.globals.crew.engineer
    }

    /// Map a packed crew / mutation type key (index + 1) back to a rules techno.
    pub(super) fn techno_for_type_key<'a>(
        &self,
        rules: &'a Rules,
        type_key: u16,
    ) -> Option<&'a Techno> {
        let idx = type_key.checked_sub(1)?;
        rules.get_by_index(idx)
    }

    /// House-side enum byte for a combatant battle side (crew divisor tables).
    pub(super) fn house_side_for(&self, rules: &Rules, side: u8) -> u8 {
        country_side_for_battle_side(
            rules,
            side,
            self.player_faction,
            self.player_country.as_deref(),
        )
    }

    /// Map a rules type id to the packed PoweredUnit key (0 if unknown).
    pub(super) fn type_key_of(&self, type_id: &str) -> u16 {
        let key = type_id.trim().to_ascii_lowercase();
        self.type_index
            .get(&key)
            .and_then(|idx| self.type_keys.get(idx).copied())
            .unwrap_or(0)
    }

    /// Forward kill XP into sim abilities (once-per-victim via sim credit table).
    pub(super) fn award_kill(&self, battle: &mut Battle, killer: u32, victim: u32) -> bool {
        let _ = self;
        battle.abilities_award_kill(killer, victim)
    }

    /// Live sight cells after veteran SIGHT (match shroud / vision refresh).
    pub(super) fn effective_sight(&self, battle: &Battle, id: u32, base: u16) -> u16 {
        let _ = self;
        battle.effective_sight_cells(id, base)
    }

    /// Q16 combat multipliers for UI / threat estimates.
    pub(super) fn veteran_combat_q16(&self, battle: &Battle, id: u32) -> (i64, i64, i64, i64, i64) {
        let _ = self;
        (
            battle.veteran_damage_q16(id),
            battle.veteran_armor_q16(id),
            battle.veteran_speed_q16(id),
            battle.veteran_rof_q16(id),
            battle.veteran_sight_q16(id),
        )
    }

    /// Forward promote.
    pub(super) fn promote(&self, battle: &mut Battle, id: u32, steps: u8) -> bool {
        let _ = self;
        battle.abilities_promote(id, steps)
    }

    /// Toggle wrench auto-repair.
    pub(super) fn set_auto_repair(&self, battle: &mut Battle, id: u32, enabled: bool) -> bool {
        let _ = self;
        battle.set_auto_repair(id, enabled)
    }

    /// Notify damage for cloak / disguise reveal.
    pub(super) fn on_damage(&self, battle: &mut Battle, id: u32) {
        let _ = self;
        battle.abilities_on_damage_id(id);
    }

    /// Crewed destroy bridge.
    pub(super) fn on_crewed_destroy(
        &self,
        battle: &mut Battle,
        id: u32,
        refund: u32,
        house_side: u8,
        silent: bool,
        suicide_self: bool,
        moving: bool,
        crashable: bool,
        allow_veteran: bool,
    ) -> bool {
        let _ = self;
        battle.abilities_on_crewed_destroy(
            id,
            refund,
            house_side,
            silent,
            suicide_self,
            moving,
            crashable,
            allow_veteran,
        )
    }

    /// Mutation death bridge.
    pub(super) fn on_mutate_death(
        &self,
        battle: &mut Battle,
        id: u32,
        eligible: bool,
        sub_cell: u8,
        on_bridge: bool,
    ) -> bool {
        let _ = self;
        battle.abilities_on_mutate_death(id, eligible, sub_cell, on_bridge)
    }

    fn ingest_rules(&mut self, rules: &Rules) {
        self.type_index.clear();
        self.type_keys.clear();
        self.powers_lookup.clear();
        self.next_key = 1;
        for techno in rules.iter() {
            let key = techno.id.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            self.type_index.insert(key.clone(), techno.index);
            let tk = self.next_key;
            self.next_key = self.next_key.saturating_add(1);
            self.type_keys.insert(techno.index, tk);
            if let Some(profile) = rules.abilities(techno.index) {
                let powers = profile.powers_unit.trim().to_ascii_lowercase();
                if !powers.is_empty() {
                    // Building powers this vehicle class name.
                    // Resolve vehicle key later once all types indexed.
                    self.powers_lookup.insert(powers, 0); // filled in second pass
                }
            }
        }
        // Second pass: PowersUnit name → vehicle type_key.
        let mut fill: Vec<(String, u16)> = Vec::new();
        for (name, _) in self.powers_lookup.iter() {
            if let Some(&idx) = self.type_index.get(name) {
                if let Some(&tk) = self.type_keys.get(&idx) {
                    fill.push((name.clone(), tk));
                }
            }
        }
        for (name, tk) in fill {
            self.powers_lookup.insert(name, tk);
        }

        self.globals = globals_from_general(&rules.general, rules);
        // Mutation MakeInfantry duration needs art frames; call
        // `battle.set_mutation_animation` from the audio-visual bind path.
    }

    fn make_bind(
        &self,
        rules: &Rules,
        techno: &Techno,
        profile: &AbilityProfile,
        side: u8,
    ) -> UnitAbilityBind {
        let type_key = self.type_keys.get(&techno.index).copied().unwrap_or(0);
        let powers_key = {
            let name = profile.powers_unit.trim().to_ascii_lowercase();
            if name.is_empty() {
                0
            } else {
                self.powers_lookup.get(&name).copied().unwrap_or(0)
            }
        };
        let house_side = country_side_for_battle_side(
            rules,
            side,
            self.player_faction,
            self.player_country.as_deref(),
        );
        let cost = techno.cost;
        let overpower = techno.kind == KIND_BASE && profile.overpowerable;
        let mut bind = UnitAbilityBind {
            cost,
            purchase: rules.soylent_or_cost(techno),
            trainable: profile.trainable,
            veteran_bits: profile.veteran,
            elite_bits: profile.elite,
            self_healing: profile.self_healing,
            cloakable: profile.cloakable,
            needs_submerge: profile.under_water,
            can_disguise: profile.can_disguise,
            disguise_when_still: profile.disguise_when_still,
            perma_disguise: profile.perma_disguise,
            house_side,
            type_key,
            type_immune: profile.type_immune,
            powered_unit: profile.powered_unit,
            powers_key,
            unit_repair: profile.unit_repair,
            unit_reload: profile.unit_reload,
            crewed: profile.crewed,
            not_human: profile.not_human,
            construction_yard: techno.construction_yard,
            overpower,
            sensors: profile.sensors || profile.sensor_array,
            sensor_range: profile.sensors_sight,
            detect_disguise: profile.detect_disguise,
            detect_disguise_range: profile.detect_disguise_range,
            radar_invisible: profile.radar_invisible,
            organic: profile.organic,
            explodes: profile.explodes,
            no_retaliation: !profile.can_retaliate,
            fearless: profile.fearless,
            crusher: profile.crusher || profile.omni_crusher,
            c4: techno.c4_delay.is_some(),
            guard_area: profile.default_to_guard_area,
            hold_distance: !profile.can_approach_target,
            fixed_approach: !profile.can_recalc_approach_target,
            attack_friendlies: profile.attack_friendlies,
            opportunity_fire: profile.opportunity_fire,
            berserk_friendly: profile.berserk_friendly,
            special_threat_q16: profile.special_threat_q16,
            dont_score: profile.dont_score,
            insignificant: techno.insignificant,
            initial_level: VeteranLevel::None,
            elite_weapons: None,
        };
        if let Some((primary, secondary, pb, sb)) =
            profile.elite_weapon_pack(techno.primary.as_ref(), techno.secondary.as_ref())
        {
            bind.set_elite_weapons(primary, secondary, pb, sb);
        }
        bind
    }

    /// OpenTopped / Gunner / rider flags — real sim configure entry points.
    fn bind_transport_loadout(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        techno: &Techno,
        profile: &AbilityProfile,
        id: u32,
    ) {
        if techno.kind == KIND_TANK {
            let _ = battle.configure_open_topped(id, techno.open_topped);
        }
        if !profile.passenger_ports.is_empty() {
            battle.configure_passenger_ports(id, &profile.passenger_ports);
        }
        if let Some(&(weapon, gun)) = profile.elite_occupant.as_deref()
            && let Some(&key) = self.type_keys.get(&techno.index)
        {
            battle.configure_elite_occupant(key, weapon, gun);
        }
        if profile.gunner && !profile.gunner_modes.is_empty() {
            let modes = |elite| {
                profile.gunner_table(elite).iter().map(|mode| GunnerMode {
                    primary_aim: Some((mode.guided, mode.omni, mode.turret_model)),
                    weapons: [mode.primary, mode.secondary],
                    ballistics: [mode.primary_ballistics, mode.secondary_ballistics],
                })
            };
            battle.configure_gunner_loadout(id, modes(false), modes(true));
        }
        // Rider IFV / open-transport fire (infantry + vehicles that board).
        if techno.kind == KIND_INFANTRY || techno.kind == KIND_TANK {
            let (fire_primary, fire_secondary) = profile.fire_in_transport(&rules.weapons);
            let _ = battle.configure_rider(
                id,
                profile.ifv_mode,
                profile.open_transport_weapon,
                fire_primary,
                fire_secondary,
            );
        }
    }

    fn apply_open_topped_combat(&self, battle: &mut Battle, rules: &Rules) {
        let c = &rules.general.combat;
        battle.set_open_topped_combat(c.open_topped_damage_1000, c.open_topped_range_bonus_cells);
        battle.set_bunker_combat(
            c.bunker_damage_1000,
            c.bunker_rof_1000,
            c.bunker_range_bonus_cells,
        );
    }

    /// Push CombatDamage knobs into sim status / warhead clocks.
    fn apply_combat_damage(&self, battle: &mut Battle, rules: &Rules) {
        let c = &rules.general.combat;
        battle.set_water_impact_count(rules.weapons.water_impact_count());
        battle.set_combat_damage(CombatDamage {
            player_scatter: c.player_scatter,
            guard_scatter: c.guard_scatter,
            guard_retaliate: c.guard_retaliate,
            ivan_timed_delay: c.ivan_timed_delay,
            ivan_damage: c.ivan_damage,
            drain_money_frame_delay: c.drain_money_frame_delay,
            drain_money_amount: c.drain_money_amount,
            parasite_organic_period: CombatDamage::default().parasite_organic_period,
            condition_red_1000: 250,
            condition_yellow_1000: 500,
        });
        if let Some(payload) = rules.charge_payload {
            battle.set_charge_payload(payload);
        }
        // C4 overload verses when the named warhead exists.
        if !c.c4_warhead.is_empty() {
            if let Some(wh) = rules.warhead(&c.c4_warhead) {
                let mut verses = [0i32; 11];
                for (i, v) in wh.verses.iter().take(11).enumerate() {
                    verses[i] = *v;
                }
                battle.set_overload_verses(verses);
            }
        }
    }

    pub(super) fn bind_mutation(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        animation: Option<(usize, u32)>,
    ) {
        let bind = animation.and_then(|(slot, ticks)| {
            let name = rules.general.mutation.anim_to_infantry.get(slot)?;
            let techno = rules.get(name)?;
            let packed = techno.index.checked_add(1)?;
            (techno.kind == KIND_INFANTRY && ticks != 0).then_some((packed, ticks))
        });
        (self.mutation_type, self.mutation_duration) = bind.unwrap_or_default();
        battle.set_mutation_animation(self.mutation_type, self.mutation_duration);
    }
}

fn globals_from_general(g: &General, rules: &Rules) -> AbilityGlobals {
    let mut ag = AbilityGlobals::default();
    ag.veteran = g.veteran.effects;
    ag.threat = g.threat;
    ag.hunt_ticks = Some(g.hunt_ticks);
    ag.repair = repair_from(g.repair);
    ag.cloak_delay_ticks = g.cloak_delay;
    ag.c4_delay_ticks = g.combat.c4_delay_ticks;
    ag.condition_yellow_1000 = 500;
    ag.condition_red_1000 = 250;
    ag.disguise_blink_ticks = g.infantry_blink_ticks;
    ag.mirage_len = g.mirage_disguises.len() as u32;
    let [allied, soviet, third] = g.infantry_disguises.each_ref().map(|name| {
        rules
            .get(name)
            .filter(|t| t.kind == KIND_INFANTRY)
            .map_or(0, |t| t.index.saturating_add(1))
    });
    ag.infantry_disguise = [allied, soviet, third, third, third];
    ag.crew = CrewTables {
        allied_divisor: g.crew.allied_survivor_divisor,
        soviet_divisor: g.crew.soviet_survivor_divisor,
        third_divisor: g.crew.third_survivor_divisor,
        allied_crew: type_index_of(rules, &g.crew.allied_crew),
        soviet_crew: type_index_of(rules, &g.crew.soviet_crew),
        third_crew: type_index_of(rules, &g.crew.third_crew),
        engineer: type_index_of(rules, &g.engineer_type),
        technician: type_index_of(rules, &g.technician_type),
    };
    ag
}

fn repair_from(r: RepairGlobals) -> SimRepairGlobals {
    SimRepairGlobals {
        // An explicitly configured sub-frame period fires every frame.
        // The simulation reserves zero for an unbound repair clock.
        self_heal_period: r.repair_ticks.max(1),
        repair_step: r.repair_step,
        repair_percent_1000: r.repair_percent_1000,
        u_repair_period: clamp_u32_u16(r.u_repair_ticks),
        i_repair_period: clamp_u32_u16(r.i_repair_ticks),
        i_repair_step: r.i_repair_step,
        reload_period: clamp_u32_u16(r.u_repair_ticks),
    }
}

fn clamp_u32_u16(v: u32) -> u16 {
    u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(u16::MAX)
}

fn type_index_of(rules: &Rules, name: &str) -> u16 {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return 0;
    }
    rules
        .get(trimmed)
        .map(|t| t.index.saturating_add(1))
        .unwrap_or(0)
}

fn country_side_for_battle_side(
    rules: &Rules,
    side: u8,
    player_faction: u8,
    player_country: Option<&str>,
) -> u8 {
    // Side 0: explicit country id wins, else player faction → CountrySide.
    if side == 0 {
        if let Some(name) = player_country {
            if let Some(country) = rules.country(name) {
                return country.side as u8;
            }
        }
        return crate::rules::faction_side(player_faction).unwrap_or(CountrySide::Gdi) as u8;
    }
    // Side 1: classic opposite of player faction (Allied↔Soviet); Yuri player → Allied foe.
    if side == 1 {
        let foe = match player_faction {
            1 => 0u8,
            _ => 1u8,
        };
        return crate::rules::faction_side(foe).unwrap_or(CountrySide::Nod) as u8;
    }
    // Remaining combatants use Third (Yuri) crew tables when present.
    CountrySide::Third as u8
}

/// Public re-exports for session / HUD consumers.
pub use rera21_sim::battle::HealthBand;

/// Query helpers used by HUD / orders without holding SessionAbilities.
pub fn unit_health_band(battle: &Battle, id: u32) -> Option<HealthBand> {
    battle.ability_health_band(id)
}

pub fn unit_veteran_level(battle: &Battle, id: u32) -> Option<VeteranLevel> {
    battle.veteran_level(id)
}

pub fn unit_cloaked(battle: &Battle, id: u32) -> bool {
    battle.is_cloaked(id)
}

pub fn unit_disguised(battle: &Battle, id: u32) -> bool {
    battle.is_disguised(id)
}

pub fn unit_power_offline(battle: &Battle, id: u32) -> bool {
    battle.is_power_offline(id)
}

/// Kind→ability expectation matrix for reviewers (documentation as data).
pub fn role_ability_matrix() -> &'static [(u8, &'static str)] {
    &[
        (
            KIND_INFANTRY,
            "veteran,self_heal,cloak,disguise,mutation,crew_no,health_band",
        ),
        (
            KIND_TANK,
            "veteran,self_heal,cloak,disguise,powered_unit,crew_yes,health_band",
        ),
        (
            KIND_BASE,
            "auto_repair,dock_repair,power_center,overpower,crew_yes,health_band",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sections;
    use rera21_sim::battle::{SIDE_ENEMY, SIDE_PLAYER, TARGETS_ALL, Unit, UnitSpec, default_hp};
    use std::collections::HashMap;

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, pairs) in entries {
            map.insert(
                (*name).to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn meta(id: u32, type_id: &str) -> (u32, UnitMeta) {
        (
            id,
            UnitMeta {
                type_id: Some(type_id.to_string()),
                max_hp: None,
                sight: None,
            },
        )
    }

    fn armed(damage: i32, range_cells: i32, rof: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 200,
            targets: TARGETS_ALL,
            range_256: range_cells.saturating_mul(256),
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    #[test]
    fn experience_uses_victim_prices_and_truncates_each_type_before_dividing() {
        use crate::battle::factory::PriceBook;
        use crate::rules::CostBonus;
        let rules = Rules::new(&sections(&[
            ("General", &[("VeteranRatio", "3")]),
            ("VehicleTypes", &[("0", "A")]),
            ("InfantryTypes", &[("0", "B")]),
            (
                "A",
                &[("Cost", "101"), ("Strength", "100"), ("Trainable", "yes")],
            ),
            ("B", &[("Cost", "150"), ("Strength", "100")]),
        ]));
        let metadata = HashMap::from([meta(1, "A"), meta(2, "B")]);
        let units = vec![
            Unit {
                id: 1,
                kind: KIND_TANK,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
            },
            Unit {
                id: 2,
                kind: KIND_INFANTRY,
                side: SIDE_ENEMY,
                x: 1,
                y: 0,
                hp: 100,
            },
        ];
        for (infantry_1000, promoted) in [(1000, true), (500, false), (0, false)] {
            let mut b = Battle::new(2, 1, units.clone(), open_map(2, 1));
            let mut session = SessionAbilities::new(Some(&rules), &mut b, &metadata);
            let mut own = PriceBook::default();
            own.add_plant(CostBonus {
                units_1000: 250,
                ..Default::default()
            });
            session.bind_crew_prices(&mut b, &rules, SIDE_PLAYER, 0, own);
            session.bind_crew_prices(&mut b, &rules, SIDE_ENEMY, 1, PriceBook::default());
            let mut victim = PriceBook::default();
            victim.add_plant(CostBonus {
                infantry_1000,
                units_1000: 500,
                ..Default::default()
            });
            session.bind_crew_prices(&mut b, &rules, SIDE_ENEMY, 1, victim);
            // Victim's book prices A at floor(101 / 2) = 50, even though
            // the attacker's own book prices the same vehicle at 25.
            assert_eq!(b.abilities_award_kill(1, 2), promoted);
        }
    }

    #[test]
    fn self_healing_uses_the_global_rate_independently_of_repair_services() {
        for (rate, expected) in [
            (".016", 14),
            (".030", 26),
            ("0", 1),
            (".001", 1),
            ("100", 90_000),
        ] {
            let rules = Rules::new(&sections(&[(
                "General",
                &[
                    ("RepairRate", rate),
                    ("URepairRate", ".125"),
                    ("IRepairRate", ".25"),
                    ("SelfHealUnitFrames", "60"),
                ],
            )]));
            let repair = repair_from(rules.general.repair);
            assert_eq!(repair.self_heal_period, expected);
            assert_eq!(repair.u_repair_period, 112);
            assert_eq!(repair.i_repair_period, 225);
            assert_eq!(rules.general.repair.self_heal_unit_frames, 60);
        }
    }

    #[test]
    fn mutation_binds_only_the_animation_requested_infantry() {
        let rules = Rules::new(&sections(&[
            ("General", &[("AnimToInfantry", "First,Second,Tank")]),
            ("InfantryTypes", &[("0", "First"), ("1", "Second")]),
            ("VehicleTypes", &[("0", "Tank")]),
            ("First", &[("Strength", "70")]),
            ("Second", &[("Strength", "90")]),
            ("Tank", &[("Strength", "100")]),
        ]));
        let mut session = SessionAbilities::default();
        let mut battle = Battle::new(4, 4, vec![], open_map(4, 4));
        session.bind_mutation(&mut battle, &rules, Some((1, 61)));
        assert_eq!(
            session.mutation_bind(),
            (rules.get("Second").unwrap().index + 1, 61)
        );
        for invalid in [Some((2, 61)), Some((3, 61)), Some((0, 0)), None] {
            session.bind_mutation(&mut battle, &rules, invalid);
            assert_eq!(session.mutation_bind(), (0, 0));
        }
    }

    #[test]
    fn fortress_identity_and_crush_rules_survive_binding() {
        let rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "SREF"), ("1", "BFRT")]),
            ("InfantryTypes", &[("0", "GUARD")]),
            (
                "CombatDamage",
                &[
                    ("OpenToppedDamageMultiplier", "1.2"),
                    ("OpenToppedRangeBonus", "2"),
                ],
            ),
            (
                "BFRT",
                &[
                    ("Strength", "600"),
                    ("Speed", "4"),
                    ("Cost", "2000"),
                    ("Size", "6"),
                    ("Passengers", "5"),
                    ("SizeLimit", "2"),
                    ("OpenTopped", "yes"),
                    ("Crusher", "yes"),
                    ("OmniCrusher", "yes"),
                    ("MovementZone", "CrusherAll"),
                    ("OmniCrushResistant", "yes"),
                ],
            ),
            (
                "SREF",
                &[("Strength", "150"), ("Speed", "4"), ("Crusher", "yes")],
            ),
            (
                "GUARD",
                &[("Strength", "125"), ("Speed", "4"), ("Crushable", "no")],
            ),
        ]));
        let heavy = rules.get("BFRT").unwrap();
        let light = rules.get("SREF").unwrap();
        assert_ne!(heavy.index, light.index);
        assert_eq!(
            (
                heavy.strength,
                heavy.cost,
                heavy.passengers,
                heavy.size_limit
            ),
            (600, 2000, 5, 2)
        );
        assert_eq!(rules.general.combat.open_topped_damage_1000, 1200);
        assert_eq!(rules.general.combat.open_topped_range_bonus_cells, 2);
        assert!(rules.abilities(heavy.index).unwrap().crush_walls);
        let mut battle = Battle::new(
            8,
            3,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 0,
                    y: 0,
                    hp: 600,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 0,
                    y: 1,
                    hp: 150,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 3,
                    side: SIDE_ENEMY,
                    x: 3,
                    y: 0,
                    hp: 600,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 4,
                    side: SIDE_ENEMY,
                    x: 4,
                    y: 0,
                    hp: 150,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 5,
                    side: SIDE_ENEMY,
                    x: 5,
                    y: 0,
                    hp: 125,
                    kind: KIND_INFANTRY,
                },
            ],
            open_map(8, 3),
        );
        let types = HashMap::from([
            meta(1, "BFRT"),
            meta(2, "SREF"),
            meta(3, "BFRT"),
            meta(4, "SREF"),
            meta(5, "GUARD"),
        ]);
        for id in 1..=5 {
            let ty = rules.get(types[&id].type_id.as_deref().unwrap()).unwrap();
            assert!(super::super::configure_techno(&mut battle, id, ty));
        }
        let _session = SessionAbilities::new(Some(&rules), &mut battle, &types);
        assert!(battle.is_open_topped(1));
        assert!(!battle.is_open_topped(2));
        assert!(!battle.can_move_over(&[1], 3));
        for id in [4, 5] {
            assert!(battle.can_move_over(&[1], id));
            assert!(!battle.can_move_over(&[2], id));
        }
    }

    #[test]
    fn rules_to_gunner_rider_elite_fire_and_score_flags() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "FV"), ("1", "MTNK")]),
            ("InfantryTypes", &[("0", "E1")]),
            (
                "FV",
                &[
                    ("Strength", "200"),
                    ("Speed", "6"),
                    ("Gunner", "yes"),
                    ("WeaponCount", "2"),
                    ("Weapon1", "Rocket"),
                    ("Weapon2", "MachineGun"),
                    ("EliteWeapon2", "EliteMG"),
                    ("OpenTopped", "yes"),
                    ("Passengers", "1"),
                    ("Size", "1"),
                    ("SizeLimit", "1"),
                    ("Primary", "Rocket"),
                    ("Trainable", "yes"),
                    ("BerserkFriendly", "yes"),
                    ("DontScore", "yes"),
                ],
            ),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Speed", "4"),
                    ("IFVMode", "1"),
                    ("OpenTransportWeapon", "-1"),
                    ("Primary", "M1Carbine"),
                    ("ElitePrimary", "EliteCarbine"),
                    ("Trainable", "yes"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Speed", "4"),
                    ("Primary", "TankGun"),
                    ("ElitePrimary", "EliteTank"),
                    ("Trainable", "yes"),
                    ("Cost", "100"),
                ],
            ),
            (
                "Rocket",
                &[
                    ("Damage", "10"),
                    ("Range", "5"),
                    ("ROF", "8"),
                    ("Warhead", "HE"),
                ],
            ),
            (
                "MachineGun",
                &[
                    ("Damage", "25"),
                    ("Range", "4"),
                    ("ROF", "6"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "EliteMG",
                &[
                    ("Damage", "40"),
                    ("Range", "5"),
                    ("ROF", "5"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "M1Carbine",
                &[
                    ("Damage", "20"),
                    ("Range", "4"),
                    ("ROF", "5"),
                    ("Warhead", "SA"),
                    ("FireInTransport", "yes"),
                ],
            ),
            (
                "EliteCarbine",
                &[
                    ("Damage", "35"),
                    ("Range", "5"),
                    ("ROF", "4"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "TankGun",
                &[
                    ("Damage", "30"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Warhead", "HE"),
                ],
            ),
            (
                "EliteTank",
                &[
                    ("Damage", "55"),
                    ("Range", "6"),
                    ("ROF", "8"),
                    ("Warhead", "HE"),
                ],
            ),
            (
                "HE",
                &[(
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                )],
            ),
            (
                "SA",
                &[(
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                )],
            ),
        ]);
        let rules = Rules::new(&ini);
        let mut battle = Battle::new(
            10,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 1,
                    hp: default_hp(KIND_INFANTRY),
                    kind: KIND_INFANTRY,
                },
                Unit {
                    id: 3,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 2,
                    hp: 200,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 5,
                    side: SIDE_PLAYER,
                    x: 4,
                    y: 1,
                    hp: 300,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 9,
                    side: SIDE_ENEMY,
                    x: 6,
                    y: 2,
                    // Keep the target in the roster for both damage observations.
                    hp: 1000,
                    kind: KIND_INFANTRY,
                },
            ],
            open_map(10, 4),
        );
        battle.set_campaign(true);
        assert!(battle.configure(1, armed(20, 4, 5)));
        assert!(battle.configure(3, armed(10, 5, 8)));
        assert!(battle.configure(5, armed(30, 5, 10)));
        assert!(battle.configure_lift(3, 1, 1, 1));

        let mut meta_map = HashMap::new();
        meta_map.insert(meta(1, "E1").0, meta(1, "E1").1);
        meta_map.insert(meta(3, "FV").0, meta(3, "FV").1);
        meta_map.insert(meta(5, "MTNK").0, meta(5, "MTNK").1);
        meta_map.insert(meta(9, "E1").0, meta(9, "E1").1);

        let mut session = SessionAbilities::new(Some(&rules), &mut battle, &meta_map);
        assert!(session.bind_unit(&mut battle, &meta_map, Some(&rules), 1, SIDE_PLAYER));
        assert!(session.bind_unit(&mut battle, &meta_map, Some(&rules), 3, SIDE_PLAYER));
        assert!(session.bind_unit(&mut battle, &meta_map, Some(&rules), 5, SIDE_PLAYER));
        assert!(session.bind_unit(&mut battle, &meta_map, Some(&rules), 9, SIDE_ENEMY));

        // BerserkFriendly / DontScore come from rules, not hard-coded false.
        let fv = rules.get("FV").unwrap();
        let fv_ab = rules.abilities(fv.index).unwrap();
        assert!(fv_ab.berserk_friendly);
        assert!(fv_ab.dont_score);
        assert!(battle.is_gunner(3));
        assert!(battle.is_open_topped(3));

        // Board GI → IFVMode=1 swaps host to MachineGun (damage 25).
        // Keep the tank idle until promotion. An earlier autonomous shot
        // could otherwise arrive during the ElitePrimary observation.
        battle.scenario_sleep(&[5, 9]);
        assert!(battle.board(&[(1, 1)], 3, 1, 1));
        let enemy_hp = |b: &Battle| b.units().iter().find(|u| u.id == 9).map(|u| u.hp).unwrap();
        let before_mg = enemy_hp(&battle);
        battle.attack(&[3], 9);
        // A launch and its contact can be separated by another round.
        // Check the firer's own damage, independent of other attackers.
        let mut mg_launched = false;
        let mut mg_hit = None;
        for _ in 0..48 {
            battle.tick();
            assert!(!battle.shots().iter().any(|s| s.from == 5));
            if let Some(s) = battle.shots().iter().find(|s| s.from == 3 && s.to == 9) {
                assert_eq!(s.effect.gunner_mode, Some(1));
                mg_launched = true;
            }
            if let Some(hit) = battle.combat_wounds().iter().find(|w| w.3 == 3 && w.0 == 9) {
                mg_hit = Some(hit.5);
                break;
            }
        }
        assert!(mg_launched);
        assert_eq!(mg_hit, Some(25));
        let after_mg = enemy_hp(&battle);
        assert!(
            before_mg - after_mg >= 20,
            "IFVMode=1 MachineGun (25) must land harder than empty Rocket (10); delta={}",
            before_mg - after_mg
        );

        // Promote tank → ElitePrimary (55) then fire.
        assert!(battle.abilities_promote(5, 2));
        assert_eq!(battle.veteran_level(5), Some(VeteranLevel::Elite));
        let before_elite = enemy_hp(&battle);
        battle.scenario_wake(&[5]);
        battle.attack(&[5], 9);
        // A launch and its contact can be separated by another round.
        // Check the firer's own damage, independent of other attackers.
        let mut elite_launched = false;
        let mut elite_hit = None;
        for _ in 0..48 {
            battle.tick();
            elite_launched |= battle.shots().iter().any(|s| s.from == 5 && s.to == 9);
            if let Some(hit) = battle.combat_wounds().iter().find(|w| w.3 == 5 && w.0 == 9) {
                elite_hit = Some(hit.5);
                break;
            }
        }
        assert!(elite_launched);
        assert_eq!(elite_hit, Some(55));
        let after_elite = enemy_hp(&battle);
        assert!(
            before_elite - after_elite >= 50,
            "ElitePrimary TankGun (55) must apply; delta={}",
            before_elite - after_elite
        );

        // DontScore IFV kill awards no XP.
        assert!(
            !battle.abilities_award_kill(5, 3),
            "DontScore victim must not grant XP"
        );

        // The occupied mode survives promotion without a second rules bind.
        assert!(battle.abilities_promote(3, 2));
        assert_eq!(battle.gunner_mode(3), Some(1));
        session.settle_after_sim(&mut battle, &meta_map, Some(&rules), true);
        assert!(battle.is_gunner(3));
    }
}
