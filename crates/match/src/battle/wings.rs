//! Carrier wing sortie queue: launch, ammo via real shots, return, dock, reload, regen.
//! Hangar is a compact queue — sortie pops the front pad (takeoff frees a slot),
//! dock appends at the rear (return reclaim). Zero-ammo head blocks later pads.
//! Recovered deck aircraft occupy their berth throughout independent servicing.
//! Host loss starts crash descent on live craft (sim `begin_crash`); missile
//! pause/tilt/raise live on craft via `begin_missile_stage`.

mod stamp;

use std::collections::{BTreeMap, HashMap, VecDeque, btree_map::Entry};

use rera21_sim::battle::{AirLaunch, Battle, MOBILITY_FLY, Unit};

use super::{UnitMeta, advance_next_id, configure_techno};
use crate::rules::{Rules, WingRules};

/// Non-deck sorties use their own target and landing refresh.
const TARGET_REFRESH: u32 = 8;
/// The hangar visits its bays before accepting pending designations.
/// A new order is therefore eligible on the following service visit.
const HANGAR_VISIT: u32 = 10;
const LAUNCH_SPACING: u32 = 2 * HANGAR_VISIT;

fn hangar_visit(tick: u32) -> u32 {
    tick.saturating_sub(1)
        .div_ceil(HANGAR_VISIT)
        .saturating_mul(HANGAR_VISIT)
        .saturating_add(1)
}

fn first_launch_visit(tick: u32) -> u32 {
    hangar_visit(tick.saturating_add(1)).saturating_add(HANGAR_VISIT)
}

/// A deck transition is recorded only after the corresponding berth changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeckEvent {
    Launch(u32),
    Recovery(u32),
}

/// Per-session wing lifecycle. Caller runs this immediately after each `Battle::tick`.
#[derive(Default)]
pub(super) struct Wings {
    /// Living carriers keyed by host id (BTree for stable launch / scan order).
    carriers: BTreeMap<u32, Carrier>,
    strikes: BTreeMap<u32, Strike>,
    /// Reused when different firing phases interleave their launchers.
    discharged: Vec<u32>,
    /// Successful launches, in spawn order. Drained before the next sim step.
    pub(super) launched: Vec<u32>,
    pub(super) deck: Vec<DeckEvent>,
    /// Explicit scripted removals can outlive the carrier.
    crashing: Vec<u32>,
    /// Test-only launch injection (combat `air_launches` remain the production path).
    #[cfg(test)]
    test_launches: Vec<AirLaunch>,
}

struct Strike {
    target: u32,
    edge: (i32, i32),
    planes: Vec<AttackRun>,
    recharge: u16,
    ready_at: u32,
}

struct AttackRun {
    id: u32,
    rounds: u8,
    departing: bool,
}

struct Carrier {
    aircraft: String,
    alternate: bool,
    ammo_max: u16,
    flight_level: u32,
    next_launch: Option<u32>,
    /// A standing designation survives rearming, but not a stop order.
    assigned: bool,
    /// Ready times in recovery order. Servicing aircraft count toward
    /// the hull's docked count but cannot be dispatched yet.
    servicing: VecDeque<u32>,
    reload: u16,
    regen: u16,
    /// Host-shared hangar reload countdown; `None` while empty.
    next_reload: Option<u16>,
    /// Docked hangar queue ammo (index 0 = sortie head).
    hangar: VecDeque<u16>,
    air: Vec<Airborne>,
    regen_left: Vec<u16>,
    capacity: usize,
    /// Latest AirLaunch target for refresh / validity checks.
    target: u32,
}

#[derive(Clone, Copy, Debug)]
struct Airborne {
    craft: u32,
    ammo: u16,
    /// Actual carrier cell targeted by the current return order.
    return_to: Option<(i32, i32)>,
    returning: bool,
    last_refresh: u32,
    /// True while pause/tilt/raise staging blocks Attack.
    staging: bool,
    on_deck: bool,
    /// Remaining discharges of this magazine’s strafing pass.
    pass_left: u8,
    pass_size: u8,
}

impl Wings {
    /// Resolve the carrier's formation command before aircraft movement.
    /// Weapons and completed berth transfers still settle after combat.
    pub(super) fn refresh_formations(&self, battle: &mut Battle) {
        let tick = battle.tick_count();
        if self.carriers.is_empty() || hangar_visit(tick) != tick {
            return;
        }
        for (&host, carrier) in &self.carriers {
            if carrier.flight_level == 0
                || !carrier.assigned
                || !carrier.air.iter().any(|a| a.on_deck && !a.returning)
                || !host_usable(battle, host)
            {
                continue;
            }
            let target = battle
                .wing_redirect(host, carrier.target)
                .unwrap_or(carrier.target);
            if !battle.wing_order_active(host, target) || !target_attackable(battle, host, target) {
                continue;
            }
            for slot in &carrier.air {
                if slot.on_deck && !slot.returning {
                    battle.resume_deck_formation(slot.craft);
                }
            }
        }
    }

    pub(super) fn designated_targets(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.strikes.iter().filter_map(|(&host, call)| {
            call.planes
                .iter()
                .any(|p| !p.departing)
                .then_some((host, call.target))
        })
    }

    pub(super) fn strike_tick(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        support: &super::support::Support,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        if self.strikes.is_empty() && battle.air_launches().is_empty() {
            return;
        }
        let now = battle.tick_count();
        if !self.strikes.is_empty() {
            index_discharges(&mut self.discharged, battle.shots());
        }
        self.strikes.retain(|&host, call| {
            let valid = target_attackable(battle, host, call.target) && host_usable(battle, host);
            let active = !call.planes.is_empty();
            call.planes.retain_mut(|p| {
                if !unit_alive(battle, p.id) {
                    meta.remove(&p.id);
                    return false;
                }
                let spent = shots_from_count(battle.shots(), &self.discharged, p.id);
                p.rounds = p.rounds.saturating_sub(spent.min(255) as u8);
                if !p.departing && (!valid || p.rounds == 0) {
                    p.departing = battle.withdraw_airstrike(p.id, call.edge);
                }
                if p.departing && battle.airstrike_exited(p.id) {
                    battle.dock_sorties(&[p.id]);
                    meta.remove(&p.id);
                    return false;
                }
                true
            });
            if active && call.planes.is_empty() {
                call.ready_at = now.saturating_add(u32::from(call.recharge));
            }
            !call.planes.is_empty() || now < call.ready_at
        });
        let Some(rules) = rules else { return };
        for i in 0..battle.air_launches().len() {
            let AirLaunch { host, target } = battle.air_launches()[i];
            if self.strikes.contains_key(&host) {
                continue;
            }
            let Some(id) = meta.get(&host).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let Some(wing) = rules.get(id).and_then(|t| t.wing.as_ref()) else {
                continue;
            };
            let Some(strike) = &wing.strike else { continue };
            let Some(side) = unit_side(battle, host) else {
                continue;
            };
            if !target_attackable(battle, host, target) {
                continue;
            }
            let (aircraft, count, recharge) =
                if battle.veteran_level(host) == Some(rera21_sim::battle::VeteranLevel::Elite) {
                    (
                        &strike.elite_aircraft,
                        strike.elite_count,
                        strike.elite_recharge,
                    )
                } else {
                    (&wing.aircraft, wing.count, wing.reload)
                };
            let Some(plane) = rules.get(aircraft) else {
                continue;
            };
            let Some(payload) = plane.primary.as_ref() else {
                continue;
            };
            let Some(aim) = unit_pos(battle, target) else {
                continue;
            };
            let profile = rera21_sim::battle::FixedWingProfile {
                attitude: rules
                    .abilities(plane.index)
                    .map_or(Default::default(), |p| p.flight_attitude),
                speed: plane.speed,
                turn_step32: rules
                    .abilities(plane.index)
                    .map_or(0, |p| p.aircraft_turn_step32),
                flight_level: rules.flight_level_of(plane),
                initial_ammo: 1,
                ammo: 1,
                reload_ticks: 0,
                attack_rate_ticks: 0,
                slowdown_distance: 0,
            };
            let rounds = payload.ballistics.burst.max(1);
            let edge = support.sortie_edge(battle, side);
            let mut planes = Vec::new();
            for _ in 0..count {
                let Some(id) = spawn_craft(
                    battle,
                    Some(rules),
                    meta,
                    next_id,
                    aircraft,
                    side,
                    edge,
                    None,
                ) else {
                    break;
                };
                if !battle.start_airlift(id, Some(host), aim, profile)
                    || !battle.sortie_attack(id, host, target)
                {
                    battle.dock_sorties(&[id]);
                    meta.remove(&id);
                    break;
                }
                battle.configure_craft(id, 1, 1, plane.naval.crashable);
                self.launched.push(id);
                planes.push(AttackRun {
                    id,
                    rounds,
                    departing: false,
                });
            }
            if !planes.is_empty() {
                self.strikes.insert(
                    host,
                    Strike {
                        target,
                        edge,
                        planes,
                        recharge,
                        ready_at: now,
                    },
                );
            }
        }
    }

    /// The hull shows physical deck occupancy, including craft being rearmed.
    /// Before the first launch the hangar is always full.
    pub(super) fn empty_hull(&self, host: u32) -> bool {
        self.carriers
            .get(&host)
            .is_some_and(|c| c.alternate && c.hangar.is_empty() && c.servicing.is_empty())
    }

    pub(super) fn docked(&self, host: u32, wing: &WingRules) -> (usize, usize) {
        // The queue is created on first launch. Before that all berths are occupied.
        match self.carriers.get(&host) {
            Some(carrier) => (
                carrier.hangar.len() + carrier.servicing.len(),
                carrier.capacity,
            ),
            None => {
                let capacity = usize::from(wing.count);
                (capacity, capacity)
            }
        }
    }

    #[cfg(test)]
    fn tick(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        self.service(battle, rules, meta, next_id, &Default::default());
    }

    /// Advance reload/regen, honour launch requests, drive airborne craft, dock, and reap.
    pub(super) fn service(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        support: &super::support::Support,
    ) {
        let tick = battle.tick_count();
        #[cfg(test)]
        let has_launch = !battle.air_launches().is_empty() || !self.test_launches.is_empty();
        #[cfg(not(test))]
        let has_launch = !battle.air_launches().is_empty();
        self.deck.clear();
        if !has_launch && self.carriers.is_empty() && self.crashing.is_empty() {
            return;
        }

        self.reap_crashing(battle, meta);
        self.decay_cooldowns();
        self.reap_hosts(battle, meta);

        // Launch requests are Copy and remain immutable for the session
        // phase. Read one at a time; there is no per-tick queue allocation.
        for i in 0..battle.air_launches().len() {
            let launch = battle.air_launches()[i];
            self.handle_launch(battle, rules, meta, next_id, launch, tick);
        }
        #[cfg(test)]
        for launch in core::mem::take(&mut self.test_launches) {
            self.handle_launch(battle, rules, meta, next_id, launch, tick);
        }

        for (&host, carrier) in &mut self.carriers {
            if carrier.assigned
                && let Some(target) = battle.wing_redirect(host, carrier.target)
                && !battle.admitting_wing_order(host)
                && target_attackable(battle, host, target)
            {
                carrier.designate(battle, host, target, tick);
            }
            if carrier.flight_level != 0 && hangar_visit(tick) == tick {
                while carrier.servicing.front().is_some_and(|&due| tick >= due) {
                    carrier.servicing.pop_front();
                    carrier.hangar.push_back(carrier.ammo_max);
                }
                if carrier.assigned
                    && carrier.air.is_empty()
                    && carrier.next_launch.is_none()
                    && !carrier.hangar.is_empty()
                    && battle.wing_can_launch(host, carrier.target)
                {
                    carrier.next_launch = Some(tick.saturating_add(HANGAR_VISIT));
                }
            }
            if carrier.next_launch.is_some_and(|due| tick >= due) {
                let target = carrier.target;
                carrier.next_launch = None;
                Self::dispatch(
                    carrier,
                    &mut self.launched,
                    &mut self.deck,
                    battle,
                    rules,
                    meta,
                    next_id,
                    AirLaunch { host, target },
                    tick,
                );
            }
        }
        self.drive_airborne(battle, meta, tick, support);
    }

    fn decay_cooldowns(&mut self) {
        for carrier in self.carriers.values_mut() {
            let ammo_max = carrier.ammo_max;
            let reload_rate = carrier.reload;

            // Regen clocks: finished pads append full ammo at hangar rear.
            let before = carrier.regen_left.len();
            carrier.regen_left.retain_mut(|left| {
                *left = left.saturating_sub(1);
                *left > 0
            });
            let restored = before - carrier.regen_left.len();
            carrier
                .hangar
                .extend(std::iter::repeat_n(ammo_max, restored));

            if carrier.flight_level != 0 {
                continue;
            }
            // Non-deck launches retain their shared replenishment cycle.
            if !carrier.hangar.is_empty() {
                let left = {
                    let ticks = carrier.next_reload.get_or_insert(reload_rate);
                    if *ticks > 0 {
                        *ticks = ticks.saturating_sub(1);
                    }
                    *ticks
                };
                if left == 0 {
                    for ammo in &mut carrier.hangar {
                        if *ammo < ammo_max {
                            *ammo += 1;
                        }
                    }
                    carrier.next_reload = Some(reload_rate);
                }
            } else {
                carrier.next_reload = None;
            }
        }
    }

    fn reap_crashing(&mut self, battle: &Battle, meta: &mut HashMap<u32, UnitMeta>) {
        if self.crashing.is_empty() {
            return;
        }
        self.crashing.retain(|&id| {
            let keep = unit_alive(battle, id);
            if !keep {
                meta.remove(&id);
            }
            keep
        });
    }

    fn reap_hosts(&mut self, battle: &mut Battle, meta: &mut HashMap<u32, UnitMeta>) {
        let mut drop_hosts = Vec::new();
        for (&host, carrier) in &self.carriers {
            if host_usable(battle, host) {
                continue;
            }
            // Mother-ship lost: airborne craft crash-descend; dock only if crash refused.
            let mut dock = Vec::new();
            for slot in &carrier.air {
                let craft = slot.craft;
                if !unit_alive(battle, craft) {
                    meta.remove(&craft);
                    continue;
                }
                if battle.is_crashing(craft) {
                    self.crashing.push(craft);
                    continue;
                }
                if battle.begin_crash(craft, 0) {
                    meta.remove(&craft);
                    continue;
                }
                dock.push(craft);
            }
            if !dock.is_empty() {
                battle.dock_sorties(&dock);
                for id in &dock {
                    meta.remove(id);
                }
            }
            drop_hosts.push(host);
        }
        for host in drop_hosts {
            battle.cancel_wing_launch(host);
            self.carriers.remove(&host);
        }
    }

    fn handle_launch(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        launch: AirLaunch,
        tick: u32,
    ) {
        if !host_usable(battle, launch.host) {
            return;
        }
        if let Entry::Vacant(slot) = self.carriers.entry(launch.host) {
            let Some(wing) = wing_rules(rules, meta, launch.host) else {
                return;
            };
            let Some(mut carrier) = Carrier::from_wing(wing, launch.target) else {
                return;
            };
            if let Some(catalog) = rules
                && let Some(plane) = catalog.get(&carrier.aircraft)
            {
                carrier.flight_level = u32::from(catalog.flight_level_of(plane));
            }
            let _ = battle.configure_wing(launch.host, wing.slots);
            slot.insert(carrier);
        }
        let Some(carrier) = self.carriers.get_mut(&launch.host) else {
            return;
        };
        carrier.designate(battle, launch.host, launch.target, tick);
        if carrier.next_launch.is_none() {
            if carrier.flight_level == 0 {
                Self::dispatch(
                    carrier,
                    &mut self.launched,
                    &mut self.deck,
                    battle,
                    rules,
                    meta,
                    next_id,
                    launch,
                    tick,
                );
            } else if carrier.air.is_empty() && carrier.hangar.front().is_some_and(|&a| a != 0) {
                carrier.next_launch = Some(first_launch_visit(tick));
            }
        }
    }

    fn dispatch(
        carrier: &mut Carrier,
        launched: &mut Vec<u32>,
        deck: &mut Vec<DeckEvent>,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        launch: AirLaunch,
        tick: u32,
    ) {
        // Hangar queue: front is head; zero ammo does not skip past it.
        if carrier.hangar.front().copied().unwrap_or(0) == 0
            || !target_attackable(battle, launch.host, launch.target)
            || (carrier.flight_level != 0 && !battle.wing_can_launch(launch.host, launch.target))
        {
            return;
        }

        let Some(host_pos) = unit_pos(battle, launch.host) else {
            return;
        };
        let Some(side) = unit_side(battle, launch.host) else {
            return;
        };
        let aircraft = &carrier.aircraft;
        let ammo_max = carrier.ammo_max;
        let Some((catalog, plane)) = rules.and_then(|r| r.get(aircraft).map(|t| (r, t))) else {
            return;
        };
        carrier.flight_level = u32::from(catalog.flight_level_of(plane));
        let ability = catalog.abilities(plane.index);
        let flight = rera21_sim::battle::FixedWingProfile {
            attitude: ability.map_or(Default::default(), |p| p.flight_attitude),
            speed: plane.speed,
            turn_step32: ability.map_or(0, |a| a.aircraft_turn_step32),
            flight_level: catalog.flight_level_of(plane),
            slowdown_distance: ability.map_or(0, |a| a.aircraft_slowdown_distance),
            attack_rate_ticks: ability.map_or(0, |a| a.aircraft_attack_rate_ticks),
            initial_ammo: 0,
            ammo: 0,
            reload_ticks: 0,
        };

        // Low-turn aircraft projectiles strafe. One ammo buys a pass,
        // not a single depth charge. Guided anti-ship missiles fire once.
        let pass_size = plane
            .primary
            .as_ref()
            .map_or(1, |gun| if gun.ballistics.turn == 1 { 5 } else { 1 });
        let stage = catalog.missile_staging_for(aircraft);
        let deck_host = (flight.flight_level > 0 && stage.is_none()).then_some(launch.host);

        // Commit the head only after a successful launch. Retrying a rejected
        // order here would attempt the same aircraft forever in a single tick.
        while let Some(ammo) = carrier.hangar.front().copied().filter(|&a| a > 0) {
            let Some(craft) = spawn_craft(
                battle, rules, meta, next_id, &aircraft, side, host_pos, deck_host,
            ) else {
                break;
            };
            // Bind before Attack so a failed engage still has sortie_home for dock.
            if !battle.bind_sortie(craft, launch.host) {
                meta.remove(&craft);
                break;
            }
            let pad_ammo = ammo.clamp(1, ammo_max);
            let _ = battle.configure_craft(craft, pad_ammo, ammo_max, plane.naval.crashable);
            // MissileSpawn craft: pause → tilt → optional raise before Attack.
            let staging = if let Some((pause, tilt, raise)) = stage {
                battle.begin_missile_stage(craft, pause, tilt, raise)
            } else {
                false
            };
            let on_deck = !staging && carrier.flight_level > 0;
            if on_deck {
                if !battle.start_deck_flight(craft, flight) {
                    battle.dock_sorties(&[craft]);
                    meta.remove(&craft);
                    break;
                }
            } else if !staging
                && (!battle.sortie_may_takeoff(craft)
                    || !battle.sortie_attack(craft, launch.host, launch.target))
            {
                battle.dock_sorties(&[craft]);
                meta.remove(&craft);
                break;
            }
            carrier.hangar.pop_front();
            launched.push(craft);
            if !staging {
                deck.push(DeckEvent::Launch(launch.host));
            }
            carrier.air.push(Airborne {
                craft,
                ammo: pad_ammo,
                return_to: None,
                returning: false,
                last_refresh: tick,
                staging,
                on_deck,
                pass_left: pass_size,
                pass_size,
            });
            if on_deck {
                carrier.next_launch = carrier.following_launch(tick);
                break;
            }
        }
    }

    fn drive_airborne(
        &mut self,
        battle: &mut Battle,
        meta: &mut HashMap<u32, UnitMeta>,
        tick: u32,
        support: &super::support::Support,
    ) {
        if self.carriers.is_empty() {
            return;
        }
        if self.carriers.values().any(|c| !c.air.is_empty()) {
            index_discharges(&mut self.discharged, battle.shots());
        }

        for (&host, carrier) in &mut self.carriers {
            let target = carrier.target;
            let regen = carrier.regen;
            let ammo_max = carrier.ammo_max;
            let host_pos = unit_pos(battle, host);
            let host_ok = host_usable(battle, host);
            let deck = carrier.flight_level != 0;
            let service = deck && hangar_visit(tick) == tick;
            let legal = target_attackable(battle, host, target);
            // The host can already show a new attack while the hangar
            // still owns its last valid assignment. This is not a recall.
            let target_ok = legal
                && (!deck
                    || battle.wing_order_active(host, target)
                    || (battle.admitting_wing_order(host)
                        && battle.wing_redirect(host, target).is_some()));
            // Stop cancels the pending launch immediately. Aircraft already
            // in the air collect the recall at the next hangar visit. Loss
            // of a target or permission to engage still invalidates it now.
            let recall_due = !legal || (!target_ok && service);
            if !target_ok && carrier.assigned {
                carrier.assigned = false;
                carrier.next_launch = None;
                battle.cancel_wing_launch(host);
            }

            let mut dock_ids = Vec::new();
            let mut clear_meta = Vec::new();
            let mut regenerate = 0usize;
            let mut keep_len = 0usize;

            for i in 0..carrier.air.len() {
                let mut slot = carrier.air[i];
                let craft_id = slot.craft;

                if !unit_alive(battle, craft_id) || battle.is_controlled(craft_id) {
                    if unit_alive(battle, craft_id) {
                        dock_ids.push(craft_id);
                    }
                    clear_meta.push(craft_id);
                    regenerate += 1;
                    continue;
                }
                if !host_ok {
                    dock_ids.push(craft_id);
                    clear_meta.push(craft_id);
                    regenerate += 1;
                    continue;
                }

                if battle.is_crashing(craft_id) {
                    // Crash descent owns the craft; drop from hangar tracking.
                    clear_meta.push(craft_id);
                    regenerate += 1;
                    continue;
                }

                // Finish missile staging → first Attack.
                if slot.staging {
                    if battle.missile_ready(craft_id) {
                        let _ = battle.clear_missile_stage(craft_id);
                        slot.staging = false;
                        if battle.sortie_may_takeoff(craft_id)
                            && battle.sortie_attack(craft_id, host, target)
                        {
                            slot.last_refresh = tick;
                        } else {
                            slot.returning = true;
                            if battle.sortie_return(craft_id) {
                                slot.return_to = host_pos;
                                slot.last_refresh = tick;
                            }
                        }
                    }
                    carrier.air[keep_len] = slot;
                    keep_len += 1;
                    continue;
                }

                if !target_ok {
                    slot.on_deck = false;
                }
                if slot.on_deck && !slot.returning {
                    // The remaining flight receives its last formation
                    // waypoint on the same visit as the final launch.
                    if tick != slot.last_refresh && service {
                        battle.assemble_deck_flight(craft_id);
                    }
                    if carrier.next_launch.is_some() {
                        carrier.air[keep_len] = slot;
                        keep_len += 1;
                        continue;
                    }
                    slot.on_deck = false;
                    slot.returning = !battle.sortie_attack(craft_id, host, target);
                    slot.last_refresh = tick;
                }
                let n = shots_from_count(battle.shots(), &self.discharged, craft_id);
                if n > 0 {
                    let size = u32::from(slot.pass_size);
                    let discharged = size - u32::from(slot.pass_left) + n;
                    slot.pass_left = (size - discharged % size) as u8;
                    let spent = (discharged / size).min(u32::from(slot.ammo)) as u16;
                    if spent != 0 {
                        slot.ammo -= spent;
                        let _ = battle.spend_craft_ammo(craft_id, spent);
                    }
                }

                let refresh = if deck {
                    service && tick != slot.last_refresh
                } else {
                    tick.saturating_sub(slot.last_refresh) >= TARGET_REFRESH
                };
                // A recall can be superseded until the berth actually takes
                // the aircraft. Charge this step's shots before deciding
                // whether the returning crew can accept another attack.
                if slot.ammo == 0 || recall_due {
                    slot.returning = true;
                } else if refresh && (!slot.returning || (deck && carrier.assigned)) {
                    slot.last_refresh = tick;
                    slot.returning = !battle.sortie_may_takeoff(craft_id)
                        || !battle.sortie_attack(craft_id, host, target);
                    if !slot.returning {
                        slot.return_to = None;
                    }
                }

                if slot.returning {
                    if let (Some((hx, hy)), Some((cx, cy))) = (host_pos, unit_pos(battle, craft_id))
                    {
                        let over_deck = if carrier.flight_level != 0 {
                            // An exhausted aircraft first gets its normal departure
                            // route. The hangar takes it back at the next service.
                            if target_ok
                                && battle.deck_needs_egress(craft_id)
                                && let Some(side) = unit_side(battle, host)
                            {
                                let edge = support.sortie_edge(battle, side);
                                let recall = hangar_visit(tick.saturating_add(1));
                                battle.route_deck_egress(craft_id, edge, recall);
                            }
                            // Touchdown leaves the aircraft in the world until the
                            // hangar services its berth. Only then can the hull
                            // show a parked aircraft and begin rearming it.
                            battle.recover_deck_flight(craft_id) && service
                        } else {
                            chebyshev(hx, hy, cx, cy) <= 1
                        };
                        if over_deck {
                            dock_ids.push(craft_id);
                            clear_meta.push(craft_id);
                            if carrier.flight_level != 0 && slot.ammo < carrier.ammo_max {
                                let ready = tick.saturating_add(u32::from(carrier.reload));
                                carrier.servicing.push_back(ready);
                            } else {
                                carrier.hangar.push_back(slot.ammo);
                            }
                            self.deck.push(DeckEvent::Recovery(host));
                            continue;
                        }
                        // No remote docking or replacement of a living aircraft.
                        // Keep an active route intact while the pad remains still.
                        if carrier.flight_level == 0
                            && (slot.return_to != host_pos
                                || (refresh && battle.order_idle(craft_id)))
                        {
                            if battle.sortie_land(craft_id, hx, hy) {
                                slot.return_to = host_pos;
                                slot.last_refresh = tick;
                            }
                        }
                    }
                }

                carrier.air[keep_len] = slot;
                keep_len += 1;
            }

            carrier.air.truncate(keep_len);
            if regen == 0 {
                carrier
                    .hangar
                    .extend(std::iter::repeat_n(ammo_max, regenerate));
            } else {
                carrier
                    .regen_left
                    .extend(std::iter::repeat_n(regen, regenerate));
            }
            debug_assert!(
                carrier.hangar.len()
                    + carrier.servicing.len()
                    + carrier.air.len()
                    + carrier.regen_left.len()
                    <= carrier.capacity
            );

            if !dock_ids.is_empty() {
                dock_ids.sort_unstable();
                dock_ids.dedup();
                battle.dock_sorties(&dock_ids);
            }
            for id in clear_meta {
                meta.remove(&id);
            }
        }
    }
}

impl Carrier {
    /// Both a weapon dispatch and a new command during reload nominate
    /// the same objective. The next hangar visit passes it to active craft.
    fn designate(&mut self, battle: &mut Battle, host: u32, target: u32, tick: u32) {
        self.target = target;
        self.assigned = self.flight_level != 0;
        if !self.assigned {
            return;
        }
        battle.accept_wing_mission(host, target);
        if hangar_visit(tick) == tick {
            // This visit preceded the order. Do not run it a second time
            // for the new target, or interrupt a launch already in progress.
            for slot in &mut self.air {
                if !slot.on_deck && !slot.staging {
                    slot.last_refresh = tick;
                }
            }
        }
    }

    /// A ready berth leads the flight. An aircraft still rearming joins
    /// at its own service deadline, respecting separation from the leader.
    fn following_launch(&self, tick: u32) -> Option<u32> {
        let separated = tick.saturating_add(LAUNCH_SPACING);
        if self.hangar.front().is_some_and(|&ammo| ammo > 0) {
            Some(separated)
        } else {
            self.servicing
                .front()
                .map(|&due| separated.max(hangar_visit(due).saturating_add(HANGAR_VISIT)))
        }
    }

    fn from_wing(wing: &WingRules, target: u32) -> Option<Self> {
        let capacity = usize::from(wing.count);
        let ammo_max = wing.ammo.max(1);
        if capacity == 0 || wing.strike.is_some() || wing.aircraft.trim().is_empty() {
            return None;
        }
        Some(Self {
            aircraft: wing.aircraft.clone(),
            alternate: wing.alternate,
            ammo_max,
            flight_level: 0,
            next_launch: None,
            assigned: false,
            servicing: VecDeque::new(),
            reload: wing.reload,
            regen: wing.regen,
            next_reload: None,
            hangar: VecDeque::from(vec![ammo_max; capacity]),
            air: Vec::new(),
            regen_left: Vec::new(),
            capacity,
            target,
        })
    }
}

fn wing_rules<'a>(
    rules: Option<&'a Rules>,
    meta: &HashMap<u32, UnitMeta>,
    host: u32,
) -> Option<&'a WingRules> {
    let type_id = meta.get(&host)?.type_id.as_ref()?;
    rules?.get(type_id)?.wing.as_ref()
}

fn spawn_craft(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    aircraft: &str,
    side: u8,
    at: (i32, i32),
    deck_host: Option<u32>,
) -> Option<u32> {
    let rules = rules?;
    let techno = rules.get(aircraft)?;
    if !advance_next_id(battle, meta, next_id) {
        return None;
    }
    let id = *next_id;
    let hp = techno.strength.max(1);
    let unit = Unit {
        id,
        side,
        x: at.0,
        y: at.1,
        hp,
        kind: techno.kind.min(2),
    };
    let placed = match deck_host {
        Some(host) => battle.place_deck_flight(unit, host),
        None => battle.reinforce_as(unit, MOBILITY_FLY),
    };
    if !placed {
        return None;
    }
    meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(battle, id, techno);
    battle.set_air_height(id, u32::from(rules.flight_level_of(techno)));
    *next_id = next_id.saturating_add(1);
    Some(id)
}

fn host_usable(battle: &Battle, host: u32) -> bool {
    unit_alive(battle, host) && !battle.is_controlled(host)
}

fn unit_alive(battle: &Battle, id: u32) -> bool {
    matches!(super::unit_by_sorted_id(battle.units(), id), Some(u) if u.hp > 0)
}

fn unit_pos(battle: &Battle, id: u32) -> Option<(i32, i32)> {
    super::unit_by_sorted_id(battle.units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| (u.x, u.y))
}

fn unit_side(battle: &Battle, id: u32) -> Option<u8> {
    super::unit_by_sorted_id(battle.units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| u.side)
}

fn target_attackable(battle: &Battle, host: u32, target: u32) -> bool {
    use rera21_sim::battle::{SIDE_ALLY, SIDE_NEUTRAL, SIDE_PLAYER};

    if target == 0 {
        return battle.wing_ground_target(host).is_some();
    }
    if target == host {
        return false;
    }
    let Some(t) = super::unit_by_sorted_id(battle.units(), target).filter(|u| u.hp > 0) else {
        return false;
    };
    let Some(h) = super::unit_by_sorted_id(battle.units(), host).filter(|u| u.hp > 0) else {
        return false;
    };
    if battle.wing_forced_target(host, target) {
        return true;
    }
    // Configured skirmish: hostile rejects self / same team; legal enemy #4 is attackable.
    if battle.skirmish_configured() {
        return battle.hostile(h.side, t.side);
    }
    // Legacy campaign / unconfigured: keep same-owner + ally / neutral gates.
    if t.side == h.side || t.side == SIDE_NEUTRAL {
        return false;
    }
    if h.side == SIDE_PLAYER && t.side == SIDE_ALLY {
        return false;
    }
    true
}

/// The event stream stays in execution order. Build a compact index only
/// when a later phase resumes with a lower launcher id.
fn index_discharges(ids: &mut Vec<u32>, shots: &[rera21_sim::battle::Shot]) {
    ids.clear();
    if !shots.is_sorted_by_key(|s| s.from) {
        ids.extend(
            shots
                .iter()
                .filter(|s| s.effect.contact.is_launch())
                .map(|s| s.from),
        );
        ids.sort_unstable();
    }
}

fn shots_from_count(shots: &[rera21_sim::battle::Shot], ids: &[u32], craft: u32) -> u32 {
    if !ids.is_empty() {
        let start = ids.partition_point(|&id| id < craft);
        return ids[start..].partition_point(|&id| id == craft) as u32;
    }
    let start = shots.partition_point(|s| s.from < craft);
    shots[start..]
        .iter()
        .take_while(|s| s.from == craft)
        .filter(|s| s.effect.contact.is_launch())
        .count() as u32
}

fn chebyshev(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs().max((ay - by).abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sections;

    #[test]
    fn mixed_firing_phases_charge_only_actual_launches_without_reordering_events() {
        use rera21_sim::battle::{Shot, ShotContact};
        let shot = |from| Shot {
            from,
            to: 1,
            x: 0,
            y: 0,
            tx: 1,
            ty: 1,
            tick: 0,
            flight: 1,
            style: 2,
            anim: [0; 16],
            effect: Default::default(),
            beam: None,
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
        };
        let mut impact = shot(3);
        impact.effect.contact = ShotContact::Water;
        let mixed = [shot(7), shot(3), shot(9), impact, shot(3)];
        let mut ids = Vec::new();
        index_discharges(&mut ids, &mixed);
        assert_eq!(shots_from_count(&mixed, &ids, 3), 2);
        assert_eq!(shots_from_count(&mixed, &ids, 7), 1);
        assert_eq!(shots_from_count(&mixed, &ids, 8), 0);
        let ordered = [shot(3), impact, shot(7)];
        index_discharges(&mut ids, &ordered);
        assert!(ids.is_empty());
        assert_eq!(shots_from_count(&ordered, &ids, 3), 1);
    }

    impl Wings {
        fn push_test_launch(&mut self, launch: AirLaunch) {
            self.test_launches.push(launch);
        }
    }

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

    fn battle_host_target() -> (Battle, HashMap<u32, UnitMeta>, u32) {
        let battle = Battle::new(
            12,
            12,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 2,
                    y: 2,
                    hp: 400,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 1,
                    x: 10,
                    y: 10,
                    hp: 200,
                    kind: 1,
                },
            ],
            vec![false; 144],
        );
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("CARRIER".into()),
                max_hp: Some(400),
                sight: Some(8),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("TARGET".into()),
                max_hp: Some(200),
                sight: Some(5),
            },
        );
        (battle, meta, 3)
    }

    fn seed_carrier(wings: &mut Wings, host: u32, target: u32, count: u16, ammo: u16) {
        let wing = WingRules {
            strike: None,
            alternate: false,
            slots: 1,
            aircraft: "ORCA".into(),
            count,
            ammo,
            reload: 5,
            regen: 7,
        };
        wings
            .carriers
            .insert(host, Carrier::from_wing(&wing, target).unwrap());
    }

    #[test]
    fn order_on_the_service_boundary_is_accepted_after_that_visit() {
        assert_eq!(first_launch_visit(5 * HANGAR_VISIT), 6 * HANGAR_VISIT + 1);
        assert_eq!(
            first_launch_visit(5 * HANGAR_VISIT + 1),
            7 * HANGAR_VISIT + 1
        );
        assert_eq!(
            first_launch_visit(5 * HANGAR_VISIT + 2),
            7 * HANGAR_VISIT + 1
        );
    }

    #[test]
    fn launched_leader_waits_for_independently_serviced_berths() {
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 3, 1);
        let c = wings.carriers.get_mut(&1).unwrap();
        let now = hangar_visit(3 * HANGAR_VISIT);
        c.hangar.clear();
        assert_eq!(c.following_launch(now), None);
        c.servicing.push_back(now + 2 * LAUNCH_SPACING);
        assert_eq!(
            c.following_launch(now),
            Some(now + 2 * LAUNCH_SPACING + HANGAR_VISIT)
        );
        c.hangar.push_back(1);
        assert_eq!(c.following_launch(now), Some(now + LAUNCH_SPACING));
        c.hangar.clear();
        c.servicing[0] = now + 1;
        assert_eq!(c.following_launch(now), Some(now + LAUNCH_SPACING));
    }

    #[test]
    fn berth_indicators_count_reloading_craft_and_wait_for_regeneration() {
        let wing = WingRules {
            strike: None,
            alternate: false,
            slots: 1,
            aircraft: "JET".into(),
            count: 3,
            ammo: 1,
            reload: 6,
            regen: 2,
        };
        let mut wings = Wings::default();
        assert_eq!(wings.docked(1, &wing), (3, 3));
        let mut host = Carrier::from_wing(&wing, 2).unwrap();
        host.hangar.pop_front();
        host.hangar[0] = 0;
        host.regen_left.push(2);
        wings.carriers.insert(1, host);
        assert_eq!(wings.docked(1, &wing), (2, 3));
        wings.decay_cooldowns();
        assert_eq!(wings.docked(1, &wing), (2, 3));
        wings.decay_cooldowns();
        assert_eq!(wings.docked(1, &wing), (3, 3));
    }

    #[test]
    fn alternate_hull_tracks_last_departure_recovery_and_regeneration() {
        let mut wings = Wings::default();
        assert!(!wings.empty_hull(1));
        seed_carrier(&mut wings, 1, 2, 2, 1);
        let carrier = wings.carriers.get_mut(&1).unwrap();
        carrier.alternate = true;
        carrier.hangar.pop_front();
        assert!(!wings.empty_hull(1));
        wings.carriers.get_mut(&1).unwrap().hangar.pop_front();
        assert!(wings.empty_hull(1));
        wings.carriers.get_mut(&1).unwrap().hangar.push_back(0);
        assert!(
            !wings.empty_hull(1),
            "an unarmed craft still occupies its berth"
        );
        let carrier = wings.carriers.get_mut(&1).unwrap();
        carrier.hangar.clear();
        carrier.regen_left.push(2);
        wings.decay_cooldowns();
        assert!(wings.empty_hull(1));
        wings.decay_cooldowns();
        assert!(!wings.empty_hull(1));
        let carrier = wings.carriers.get_mut(&1).unwrap();
        carrier.alternate = false;
        carrier.hangar.clear();
        assert!(!wings.empty_hull(1));
    }

    fn hangar_ammos(carrier: &Carrier) -> Vec<u16> {
        carrier.hangar.iter().copied().collect()
    }

    fn air_push(carrier: &mut Carrier, slot: Airborne) -> bool {
        carrier.air.push(slot);
        true
    }

    fn spawn_bound_flyer(
        battle: &mut Battle,
        meta: &mut HashMap<u32, UnitMeta>,
        id: u32,
        host: u32,
        target: u32,
        x: i32,
        y: i32,
    ) {
        let craft = Unit {
            id,
            side: 0,
            x,
            y,
            hp: 100,
            kind: 1,
        };
        assert!(battle.reinforce_as(craft, MOBILITY_FLY));
        assert!(battle.sortie_attack(id, host, target));
        meta.insert(
            id,
            UnitMeta {
                type_id: Some("ORCA".into()),
                max_hp: Some(100),
                sight: Some(5),
            },
        );
    }

    #[test]
    fn active_and_recalled_flights_adopt_the_latest_order_on_the_same_visit() {
        use rera21_sim::battle::{FixedWingProfile, OrderTarget, TARGETS_GROUND, UnitSpec};

        // Cover the normal weapon request, the in-flight redirect during
        // host reload, and a new dispatch while the old flight is returning.
        for (stop, dispatch, before_service) in [
            (false, true, None),
            (false, false, None),
            (true, true, None),
            (false, false, Some(3)),
            (false, false, Some(2)),
            (false, false, Some(1)),
        ] {
            let (mut battle, mut meta, mut next) = battle_host_target();
            let gun = UnitSpec {
                max_hp: 400,
                targets: TARGETS_GROUND,
                range_256: 16 * 256,
                damage: 1,
                rof: 150,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            };
            assert!(battle.configure(1, gun));
            assert!(battle.configure_wing(1, 1));
            let other = Unit {
                id: 3,
                x: 9,
                ..battle.units()[1]
            };
            assert!(battle.reinforce(other));
            for id in 1..=3 {
                assert!(battle.configure_guard(id, 0, true));
            }
            battle.attack(&[1], 2);
            battle.accept_wing_mission(1, 2);
            spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 8, 8);
            assert!(battle.configure(9, UnitSpec { speed: 12, ..gun }));
            assert!(battle.configure_craft(9, 1, 1, true));
            assert!(battle.start_deck_flight(
                9,
                FixedWingProfile {
                    attitude: Default::default(),
                    speed: 12,
                    turn_step32: 135,
                    flight_level: 1500,
                    initial_ammo: 0,
                    ammo: 0,
                    reload_ticks: 0,
                    attack_rate_ticks: 14,
                    slowdown_distance: 500,
                }
            ));
            assert!(battle.sortie_attack(9, 1, 2));
            let mut wings = Wings::default();
            seed_carrier(&mut wings, 1, 2, 1, 1);
            let c = wings.carriers.get_mut(&1).unwrap();
            c.flight_level = 1500;
            c.assigned = true;
            c.hangar.clear();
            c.air.push(Airborne {
                craft: 9,
                ammo: 1,
                return_to: None,
                returning: false,
                last_refresh: 0,
                staging: false,
                on_deck: false,
                pass_left: 2,
                pass_size: 5,
            });
            for _ in 0..3 {
                battle.tick();
                wings.tick(&mut battle, None, &mut meta, &mut next);
            }
            if stop {
                battle.stop(&[1]);
                wings.tick(&mut battle, None, &mut meta, &mut next);
                let recall = hangar_visit(battle.tick_count() + 1);
                while battle.tick_count() < recall {
                    assert!(!wings.carriers[&1].air[0].returning);
                    battle.tick();
                    wings.tick(&mut battle, None, &mut meta, &mut next);
                }
                assert!(wings.carriers[&1].air[0].returning);
            }
            if let Some(lead) = before_service {
                let boundary = hangar_visit(battle.tick_count() + 1);
                while battle.tick_count() + lead < boundary {
                    battle.tick();
                    wings.tick(&mut battle, None, &mut meta, &mut next);
                }
                battle.attack(&[1], 3);
                // The host admits the order on its visit, then the weapon
                // offers it to the hangar. A coincident service went first.
                let expected = if lead > 2 {
                    boundary
                } else {
                    boundary + HANGAR_VISIT
                };
                while battle.tick_count() < expected {
                    assert_eq!(
                        battle.player_order_target(9),
                        Some(OrderTarget::Attack { target: 2 })
                    );
                    assert!(!wings.carriers[&1].air[0].returning);
                    battle.tick();
                    wings.tick(&mut battle, None, &mut meta, &mut next);
                }
                assert_eq!(
                    battle.player_order_target(9),
                    Some(OrderTarget::Attack { target: 3 })
                );
                assert_eq!(wings.carriers[&1].air[0].last_refresh, expected);
                continue;
            }
            battle.attack(&[1], 3);
            if dispatch {
                wings.push_test_launch(AirLaunch { host: 1, target: 3 });
            }
            wings.tick(&mut battle, None, &mut meta, &mut next);
            let visit = hangar_visit(battle.tick_count() + 1);
            while battle.tick_count() < visit {
                assert_ne!(
                    battle.player_order_target(9),
                    Some(OrderTarget::Attack { target: 3 })
                );
                battle.tick();
                wings.tick(&mut battle, None, &mut meta, &mut next);
            }
            let slot = wings.carriers[&1].air[0];
            assert_eq!(
                battle.player_order_target(9),
                Some(OrderTarget::Attack { target: 3 })
            );
            assert_eq!((slot.craft, slot.pass_left, slot.ammo), (9, 2, 1));
            assert!(!slot.returning);
            assert_eq!(slot.last_refresh, visit);
            assert!(wings.launched.is_empty() && wings.deck.is_empty());
        }
    }

    #[test]
    fn dock_near_home_clears_meta_and_starts_reload() {
        let (mut battle, mut meta, _) = battle_host_target();
        let mut next_id = 10;
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 2, 3);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar.truncate(0);
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 0,
                    return_to: None,
                    returning: true,
                    last_refresh: 0,
                    staging: false,
                    on_deck: false,
                    pass_left: 1,
                    pass_size: 1,
                },
            ));
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);

        assert!(
            battle.sortie_home(9).is_none(),
            "docked craft must leave sortie state"
        );
        assert_eq!(wings.deck, [DeckEvent::Recovery(1)]);
        assert!(!meta.contains_key(&9), "dock must clear unit meta");
        assert_eq!(hangar_ammos(wings.carriers.get(&1).unwrap()), vec![0]);
        assert_eq!(wings.carriers.get(&1).unwrap().air.len(), 0);
    }

    #[test]
    fn reload_elapses_to_ready_with_full_ammo() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 3);
        // One round short of full — shared countdown elapses to a full-ammo Ready.
        let carrier = wings.carriers.get_mut(&1).unwrap();
        carrier.hangar[0] = 2;
        carrier.next_reload = Some(1);

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(hangar_ammos(wings.carriers.get(&1).unwrap()), vec![3]);
    }

    #[test]
    fn shared_reload_steps_ammo_zero_to_full_capacity_three() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 3);
        let carrier = wings.carriers.get_mut(&1).unwrap();
        carrier.reload = 2;
        carrier.hangar[0] = 0;
        carrier.next_reload = None;

        let mut seen = Vec::new();
        for _ in 0..8 {
            wings.tick(&mut battle, None, &mut meta, &mut next_id);
            let ammo = wings.carriers.get(&1).unwrap().hangar[0];
            if seen.last().copied() != Some(ammo) {
                seen.push(ammo);
            }
        }
        assert_eq!(
            seen,
            vec![0, 1, 2, 3],
            "shared rate must +1 per cycle, not one-shot fill"
        );
        assert_eq!(
            wings.carriers.get(&1).unwrap().next_reload,
            Some(2),
            "countdown keeps running while hangar occupied"
        );
    }

    #[test]
    fn staggered_return_shares_one_countdown_each_cycle() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        battle.set_campaign(true);
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 3);
        // Real same-side flyer with 1 remaining ammo; docks via recycle, not hand-filled Ready.
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 2, 3);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.reload = 3;
            carrier.hangar[0] = 0;
            carrier.hangar.truncate(1);
            carrier.air.clear();
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 1,
                    return_to: None,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                    on_deck: false,
                    pass_left: 1,
                    pass_size: 1,
                },
            ));
            carrier.next_reload = Some(1);
        }

        // First elapse: only pad 0 is docked → +1 for pad 0 only; craft still outbound.
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(hangar_ammos(&wings.carriers[&1]), vec![1]);
        assert_eq!(wings.carriers[&1].air.len(), 1);
        assert!(!wings.carriers[&1].air[0].returning);
        assert_eq!(wings.carriers[&1].next_reload, Some(3));

        // Next tick: become returning (target lost), then real near-home dock mid-cycle.
        battle.scenario_destroy(&[2]);
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(
            hangar_ammos(&wings.carriers[&1]),
            vec![1, 1],
            "dock appends remaining ammo at hangar rear"
        );
        assert_eq!(wings.carriers[&1].air.len(), 0);
        assert_eq!(wings.carriers[&1].next_reload, Some(2));

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(wings.carriers[&1].next_reload, Some(1));
        wings.tick(&mut battle, None, &mut meta, &mut next_id);

        assert_eq!(
            hangar_ammos(&wings.carriers[&1]),
            vec![2, 2],
            "one shared pulse adds one round to each non-full pad"
        );
        let _ = next_id;
    }

    #[test]
    fn reverse_return_only_one_armed_queues_ammo_at_head() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        // Launch order A then B; both near home. B returns first (armed); A later docks empty.
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 2, 3);
        spawn_bound_flyer(&mut battle, &mut meta, 10, 1, 2, 3, 2);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 3);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar.truncate(0);
            // A still outbound (has ammo, target live) so it does not dock this tick.
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 2,
                    return_to: None,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                    on_deck: false,
                    pass_left: 1,
                    pass_size: 1,
                },
            ));
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 10,
                    ammo: 1,
                    return_to: None,
                    returning: true,
                    last_refresh: 0,
                    staging: false,
                    on_deck: false,
                    pass_left: 1,
                    pass_size: 1,
                },
            ));
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(hangar_ammos(&wings.carriers[&1]), vec![1]);
        assert_eq!(wings.carriers[&1].air.len(), 1);
        assert_eq!(wings.carriers[&1].air[0].craft, 9);

        // Only one craft still has ammo in the hangar; A returns empty via real recycle.
        wings.carriers.get_mut(&1).unwrap().air[0].ammo = 0;
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(
            hangar_ammos(&wings.carriers[&1]),
            vec![1, 0],
            "reverse dock must queue armed pad ahead of empty (not fixed-slot restore)"
        );
        assert_eq!(wings.carriers[&1].air.len(), 0);

        // Front has ammo — sortie head is not blocked by the empty rear pad.
        let ini = sections(&[
            ("AircraftTypes", &[("0", "ORCA")]),
            (
                "ORCA",
                &[
                    ("Strength", "120"),
                    ("Speed", "12"),
                    ("Primary", "Gun"),
                    ("Spawned", "yes"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "20"),
                    ("ROF", "20"),
                    ("Range", "3"),
                    ("Projectile", "Invisible"),
                    ("Warhead", "SA"),
                ],
            ),
            ("Invisible", &[("AG", "yes"), ("AA", "no")]),
            ("SA", &[("Verses", "100%,100%,100%,100%,100%,100%")]),
        ]);
        let rules = Rules::new(&ini);
        let before = battle.units().len();
        wings.push_test_launch(AirLaunch { host: 1, target: 2 });
        wings.tick(&mut battle, Some(&rules), &mut meta, &mut next_id);
        assert!(
            battle.units().len() > before,
            "armed hangar head must sortie despite empty rear"
        );
        assert_eq!(
            hangar_ammos(&wings.carriers[&1]),
            vec![0],
            "empty rear remains and becomes the new head"
        );
        let _ = next_id;
    }

    #[test]
    fn regen_distinct_and_empty_hangar_clears_reload_clock() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.reload = 4;
            carrier.regen = 3;
            carrier.hangar[0] = 1;
            carrier.hangar.truncate(1);
            carrier.regen_left.push(3);
            carrier.next_reload = Some(2);
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(wings.carriers[&1].next_reload, Some(1));
        assert_eq!(wings.carriers[&1].regen_left.len(), 1);
        assert_eq!(wings.carriers[&1].regen_left[0], 2);

        // Empty hangar (no Ready) must drop the shared reload clock.
        {
            let c = wings.carriers.get_mut(&1).unwrap();
            c.hangar.truncate(0);
            c.regen_left = vec![5, 2];
        }
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert!(
            wings.carriers[&1].next_reload.is_none(),
            "empty hangar resets shared reload"
        );
        assert_eq!(wings.carriers[&1].regen_left[0], 4);
        assert_eq!(wings.carriers[&1].regen_left[1], 1);

        // Regen pad completes to a full hangar entry and restarts the shared countdown.
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(hangar_ammos(&wings.carriers[&1]), vec![2]);
        assert_eq!(wings.carriers[&1].regen_left.len(), 1);
        assert_eq!(wings.carriers[&1].regen_left[0], 3);
        assert_eq!(
            wings.carriers[&1].next_reload,
            Some(3),
            "occupied hangar restarts countdown from reload rate"
        );
        let _ = next_id;
    }

    #[test]
    fn remaining_ammo_sortie_and_zero_head_blocks_queue() {
        let ini = sections(&[
            ("AircraftTypes", &[("0", "ORCA")]),
            (
                "ORCA",
                &[
                    ("Strength", "120"),
                    ("Speed", "12"),
                    ("Primary", "Gun"),
                    ("Spawned", "yes"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "20"),
                    ("ROF", "20"),
                    ("Range", "3"),
                    ("Projectile", "Invisible"),
                    ("Warhead", "SA"),
                ],
            ),
            ("Invisible", &[("AG", "yes"), ("AA", "no")]),
            ("SA", &[("Verses", "100%,100%,100%,100%,100%,100%")]),
        ]);
        let rules = Rules::new(&ini);
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 3);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            // Returned with leftover rounds — may sortie again without waiting for full.
            carrier.hangar[0] = 2;
            carrier.hangar[1] = 3;
            carrier.hangar.truncate(2);
        }
        wings.push_test_launch(AirLaunch { host: 1, target: 2 });
        wings.tick(&mut battle, Some(&rules), &mut meta, &mut next_id);
        assert_eq!(wings.carriers[&1].hangar.len(), 0);
        assert_eq!(wings.carriers[&1].air.len(), 2);
        assert_eq!(wings.carriers[&1].air[0].ammo, 2);
        assert_eq!(wings.carriers[&1].air[1].ammo, 3);

        // Zero-ammo head must not be skipped for a later loaded pad.
        let (mut battle2, mut meta2, mut next_id2) = battle_host_target();
        let mut wings2 = Wings::default();
        seed_carrier(&mut wings2, 1, 2, 2, 3);
        {
            let carrier = wings2.carriers.get_mut(&1).unwrap();
            carrier.hangar[0] = 0;
            carrier.hangar[1] = 3;
            carrier.hangar.truncate(2);
        }
        let before = battle2.units().len();
        wings2.push_test_launch(AirLaunch { host: 1, target: 2 });
        wings2.tick(&mut battle2, Some(&rules), &mut meta2, &mut next_id2);
        assert_eq!(
            battle2.units().len(),
            before,
            "zero-ammo head blocks the queue"
        );
        assert_eq!(hangar_ammos(&wings2.carriers[&1]), vec![0, 3]);
        assert_eq!(wings2.carriers[&1].air.len(), 0);
        let _ = (next_id, next_id2);
    }

    #[test]
    fn lost_craft_starts_regen_not_idle_spawn() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar.truncate(0);
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 99,
                    ammo: 2,
                    return_to: None,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                    on_deck: false,
                    pass_left: 1,
                    pass_size: 1,
                },
            ));
        }
        let before = battle.units().len();
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(battle.units().len(), before, "must not spawn idle pads");
        assert_eq!(wings.carriers.get(&1).unwrap().air.len(), 0);
        assert_eq!(wings.carriers.get(&1).unwrap().regen_left.len(), 1);
        assert_eq!(wings.carriers.get(&1).unwrap().regen_left[0], 7);
    }

    #[test]
    fn host_gone_removes_carrier_and_crashes_living_craft() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        battle.set_campaign(true);
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 5, 5);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar.truncate(0);
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 2,
                    return_to: None,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                    on_deck: false,
                    pass_left: 1,
                    pass_size: 1,
                },
            ));
        }

        assert!(battle.configure_craft(9, 1, 1, true));
        assert!(battle.set_air_height(9, 15));
        battle.scenario_destroy(&[1]);
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert!(
            !wings.carriers.contains_key(&1),
            "dead host must drop carrier record"
        );
        assert!(!unit_alive(&battle, 9));
        assert!(!meta.contains_key(&9));
        let floor = battle.wreck_poses().next().unwrap().floor;
        for height in [15, 14, 12, 9, 5] {
            let wreck = battle.wreck_poses().next().unwrap();
            assert_eq!((wreck.id, wreck.position[2] - floor), (9, height));
            battle.tick();
            wings.tick(&mut battle, None, &mut meta, &mut next_id);
        }
        assert_eq!(battle.wreck_poses().count(), 0);
        assert!(battle.combat_visuals().iter().any(|event| event.target == 9
            && matches!(
                event.kind,
                rera21_sim::battle::CombatVisualKind::WreckImpact { .. }
            )));
    }

    #[test]
    fn armed_aircraft_keeps_a_valid_attack_after_a_long_pause() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        battle.set_campaign(true);
        for _ in 0..601 {
            battle.tick();
        }
        let tick = battle.tick_count();

        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 8, 8);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar.truncate(0);
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 2,
                    return_to: None,
                    returning: false,
                    last_refresh: tick,
                    staging: false,
                    on_deck: false,
                    pass_left: 1,
                    pass_size: 1,
                },
            ));
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(wings.carriers.get(&1).unwrap().air.len(), 1);
        let slot = wings.carriers.get(&1).unwrap().air[0];
        assert!(!slot.returning);
        assert_eq!(slot.ammo, 2);
        assert!(unit_alive(&battle, slot.craft));
        assert!(meta.contains_key(&slot.craft));
        // A real target loss still ends the attack immediately.
        wings.carriers.get_mut(&1).unwrap().target = 0;
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert!(wings.carriers[&1].air[0].returning);
    }

    #[test]
    fn distant_live_returner_never_becomes_an_unearned_replacement() {
        let (mut battle, mut meta, _) = battle_host_target();
        battle.set_campaign(true);
        for _ in 0..2000 {
            battle.tick();
        }
        let tick = battle.tick_count();
        let mut next_id = 10;
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 8, 8);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar.truncate(0);
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 2,
                    return_to: None,
                    returning: true,
                    last_refresh: tick,
                    staging: false,
                    on_deck: false,
                    pass_left: 1,
                    pass_size: 1,
                },
            ));
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        let carrier = &wings.carriers[&1];
        assert!(carrier.regen_left.is_empty());
        assert!(carrier.hangar.is_empty());
        assert_eq!(carrier.air.len(), 1);
        assert_eq!(carrier.air[0].return_to, unit_pos(&battle, 1));
        assert!(meta.contains_key(&9));
        assert_eq!(battle.sortie_home(9), Some(1));
        assert!(unit_alive(&battle, 9));
    }

    #[test]
    fn launch_request_spawns_all_ready_pads_once() {
        let ini = sections(&[
            ("AircraftTypes", &[("0", "ORCA")]),
            (
                "ORCA",
                &[
                    ("Strength", "120"),
                    ("Speed", "12"),
                    ("Primary", "Gun"),
                    ("Spawned", "yes"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "20"),
                    ("ROF", "20"),
                    ("Range", "3"),
                    ("Projectile", "Invisible"),
                    ("Warhead", "SA"),
                ],
            ),
            ("Invisible", &[("AG", "yes"), ("AA", "no")]),
            ("SA", &[("Verses", "100%,100%,100%,100%,100%,100%")]),
        ]);
        let rules = Rules::new(&ini);
        assert!(rules.get("ORCA").is_some());

        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let _ = battle.configure_wing(1, 1);
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 21, 301);
        wings.push_test_launch(AirLaunch { host: 1, target: 2 });

        wings.tick(&mut battle, Some(&rules), &mut meta, &mut next_id);

        assert!(
            wings
                .launched
                .iter()
                .copied()
                .eq(wings.carriers[&1].air.iter().map(|s| s.craft))
        );
        assert_eq!(wings.deck.len(), wings.launched.len());
        assert!(
            wings
                .deck
                .iter()
                .all(|event| *event == DeckEvent::Launch(1))
        );
        for &craft in &wings.launched {
            assert_eq!(battle.craft_load(craft), Some((301, 301)));
        }
        assert_eq!(
            wings.carriers[&1].air.len(),
            21,
            "one launch must empty all ready pads"
        );
        assert_eq!(wings.carriers[&1].hangar.len(), 0);
        for slot in &wings.carriers[&1].air {
            let id = slot.craft;
            assert_eq!(battle.sortie_home(id), Some(1));
            assert!(meta.contains_key(&id));
            assert_eq!(battle.craft_ammo(id), Some(301));
        }
        let units_after = battle.units().len();
        wings.push_test_launch(AirLaunch { host: 1, target: 2 });
        wings.tick(&mut battle, Some(&rules), &mut meta, &mut next_id);
        assert_eq!(battle.units().len(), units_after);
    }

    #[test]
    fn empty_aircraft_name_rejects_carrier() {
        let wing = WingRules {
            strike: None,
            alternate: false,
            slots: 1,
            aircraft: String::new(),
            count: 2,
            ammo: 2,
            reload: 10,
            regen: 10,
        };
        assert!(Carrier::from_wing(&wing, 2).is_none());
    }

    #[test]
    fn chebyshev_dock_threshold() {
        assert_eq!(chebyshev(0, 0, 0, 0), 0);
        assert_eq!(chebyshev(2, 2, 2, 3), 1);
        assert_eq!(chebyshev(2, 2, 4, 2), 2);
    }

    #[test]
    fn target_same_side_is_invalid() {
        let battle = Battle::new(
            4,
            4,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 0,
                    y: 0,
                    hp: 10,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 0,
                    x: 1,
                    y: 1,
                    hp: 10,
                    kind: 1,
                },
            ],
            vec![false; 16],
        );
        assert!(!target_attackable(&battle, 1, 2));
        assert!(!target_attackable(&battle, 1, 99));
    }

    #[test]
    fn skirmish_wing_rejects_ally_allows_side_four() {
        let mut battle = Battle::new(
            8,
            8,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 0,
                    y: 0,
                    hp: 100,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 1,
                    x: 2,
                    y: 2,
                    hp: 100,
                    kind: 1,
                },
                Unit {
                    id: 3,
                    side: 4,
                    x: 5,
                    y: 5,
                    hp: 100,
                    kind: 1,
                },
            ],
            vec![false; 64],
        );
        assert!(battle.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
        assert!(
            !target_attackable(&battle, 1, 2),
            "same-team seat must not stay wing-attackable"
        );
        assert!(
            target_attackable(&battle, 1, 3),
            "hostile side 4 must remain wing-attackable"
        );
        assert!(
            !target_attackable(&battle, 1, 1),
            "self target stays invalid"
        );
    }

    #[test]
    fn campaign_wing_keeps_legacy_ally_gate() {
        let mut battle = Battle::new(
            6,
            6,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 0,
                    y: 0,
                    hp: 100,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 2,
                    x: 1,
                    y: 1,
                    hp: 100,
                    kind: 1,
                },
                Unit {
                    id: 3,
                    side: 1,
                    x: 4,
                    y: 4,
                    hp: 100,
                    kind: 1,
                },
            ],
            vec![false; 36],
        );
        battle.set_campaign(true);
        assert!(!battle.skirmish_configured());
        assert!(!target_attackable(&battle, 1, 2));
        assert!(target_attackable(&battle, 1, 3));
    }
}
