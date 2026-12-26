//! Support / superweapon catalog: charge, grant, activate, and effect drive.
//! Paradrop flights stay in [`flights`]; other SW effects live under powers/*.

mod automatic;
mod chrono;
mod flights;
mod nuclear;
mod powers;
pub use nuclear::NuclearSample;
mod strikes;
mod weather;

use std::collections::{BTreeMap, HashMap, HashSet};

use rera21_sim::battle::{Battle, KIND_BASE, SIDE_ALLY, SIDE_ENEMY, SIDE_PLAYER};
use serde::Serialize;

use self::chrono::{ChronoEffect, ChronoGlobals};
use self::flights::Flights;
use self::powers::{PowerGlobals, Powers};
pub use powers::PowerKind;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PowerCue {
    Ready(PowerKind),
    Detected { list_index: u32 },
}
use self::strikes::{
    ForceShieldEffect, GeneticEffect, IronCurtainEffect, NukeEffect, PsychicDominatorEffect,
    PsychicRevealEffect, SpyPlaneEffect, StrikeGlobals,
};
use self::weather::{LightningEffect, WeatherGlobals};
use super::UnitMeta;
use crate::rules::{
    Rules, Sections, clamp_name, eq_key, parse_bool, parse_i32_floor, parse_number,
};

pub(crate) use self::powers::SkyOverlay;

/// In-flight paradrop descent markers for the battle snapshot ABI.
pub use flights::DescentView;
/// Running non-paradrop effect snapshot rows.
pub use powers::EffectView;

/// `RechargeTime` minutes → ticks (`60 * 15`).
const TICKS_PER_MINUTE: u32 = 900;
/// Scratch cap for allocation-free building-id lookup. Longer ids compare in place.
const GRANT_KEY_CAP: usize = 256;

/// One HUD / snapshot entry for an owned paradrop support power.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct SupportView {
    pub key: String,
    pub kind: &'static str,
    pub icon: String,
    pub remaining: u32,
    pub total: u32,
    pub ready: bool,
    pub paused: bool,
}

#[derive(Clone, Debug)]
struct WeaponDef {
    key: String,
    icon: String,
    /// Rules `RechargeTime` minutes → ticks (before trigger override).
    total: u32,
    /// Sequential index in `SuperWeaponTypes` (gaps from skipped names still count).
    rules_index: u32,
    is_powered: bool,
    auxiliary: Option<String>,
    alert_defenders: bool,
    show_timer: bool,
    kind: PowerKind,
    missile: Option<std::sync::Arc<nuclear::MissileRules>>,
    /// Authored tactical display parameters only, never part of simulation damage.
    range: f32,
    line_multiplier: u32,
    /// ChronoSphere pre-click / ChronoWarp post-click (UI gates; activation uses kind).
    #[allow(dead_code)]
    pre_click: bool,
    #[allow(dead_code)]
    post_click: bool,
}

#[derive(Clone, Debug)]
struct Charge {
    /// The mission house that owns the granting building.
    house: Option<u32>,
    order: u64,
    remaining: u32,
    ready: bool,
    paused: bool,
    /// Baseline `chargeTimerRunning`: action 129 restarts even while power-held.
    timer: bool,
}

/// Result of a team requesting one of its own support powers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TeamSuperStep {
    Fired,
    Waiting,
    Skipped,
}

/// Charge snapshot for TeamType IronCurtain / ChronoAttack gates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TeamSuperGate {
    pub present: bool,
    pub ready: bool,
    pub nearly: bool,
}

/// A power that a side holds in this step.
#[derive(Clone, Copy)]
struct Grant {
    key: (u8, usize),
    house: Option<u32>,
    /// Power state of that house, where it is known apart from its side.
    online: Option<bool>,
}

struct Housing {
    key: (u8, usize),
    limit: u32,
    open: bool,
    transition: Option<u32>,
    present: bool,
}

/// One exposure. Coordinates use the ground cell and height above that cell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Scan {
    pub side: u8,
    pub x: i32,
    pub y: i32,
    pub radius: i32,
    pub height: i32,
}

/// Per-session support powers. `sync` owns grants; `tick` charges + effects.
#[derive(Default)]
pub(crate) struct Support {
    /// `SuperWeaponTypes` order among accepted weapons.
    catalog: Vec<WeaponDef>,
    /// Lowercased weapon id → catalog index.
    by_id: HashMap<String, usize>,
    /// Rules-list index → catalog index.
    by_rule: HashMap<u32, usize>,
    /// Indices that have a rules section (actions 129/132/133 resolve against these).
    known_rules: HashSet<u32>,
    /// Trigger 132/133 overlays keyed by `(house_side, rules_index)`.
    /// Baseline: each House owns its own SuperWeapon.rechargeTimeOverride.
    overrides: BTreeMap<(u8, u32), u32>,
    /// Gifted / scripted ownership without a mounting building: `(side, catalog_idx)`.
    /// `true` = one-time (ready immediately; removed after fire).
    gifts: BTreeMap<(u8, usize), bool>,
    /// Lowercased building type → catalog indices from SuperWeapon / SuperWeapon2.
    building_grants: HashMap<String, Vec<usize>>,
    /// A captured airfield supplies the squad of its current owner.
    squad_faction: HashMap<u8, u8>,
    /// Owned charges keyed by `(side, catalog_index)` (BTree → stable order).
    owned: BTreeMap<(u8, usize), Charge>,
    flights: Flights,
    powers: Powers,
    globals: PowerGlobals,
    /// Lowercased building id → NukeSilo.
    nuke_silos: HashMap<String, bool>,
    /// Lowercased type id → MissileSpawn.
    missile_spawn: HashMap<String, bool>,
    warhead_intro_ticks: u32,
    primary_hosts: HashMap<String, (usize, Option<u32>)>,
    completed_hosts: HashSet<u32>,
    live_hosts: HashSet<u32>,
    initialized: bool,
    strategy: automatic::Strategy,
    grant_order: u64,
    pub(super) cues: Vec<PowerCue>,
    housings: BTreeMap<u32, Housing>,
    /// ChronoSphere source pending a ChronoWarp / second click: (catalog_idx, x, y, side).
    pending_chrono: Option<(usize, i32, i32, u8)>,
    /// Catalog index of ChronoWarp (post-click), if any.
    chrono_warp_idx: Option<usize>,
    /// Sorted distinct grants, reused across ticks in side and catalog order.
    sync_granted: Vec<Grant>,
    /// General.AIMinorSuperReadyPercent (0..=1 millipercent as 0..=1000). Default 120.
    minor_super_ready_1000: u32,
    /// CombatDamage.IronCurtainDuration ticks for script fallback clocks.
    iron_frames: u32,
}

/// Public tactical clocks. A hidden ability never exposes its cooldown.
pub struct TacticalClock<'a> {
    pub side: u8,
    /// The mission house whose color the line takes.
    pub house: Option<u32>,
    pub order: u64,
    pub weapon: Option<&'a str>,
    pub remaining: u32,
}

impl super::BattleSession {
    pub fn tactical_clocks(&self) -> impl Iterator<Item = TacticalClock<'_>> {
        let support = &self.support;
        let powers = support
            .owned
            .iter()
            .filter_map(move |(&(side, idx), charge)| {
                let def = &support.catalog[idx];
                if !def.show_timer
                    || (self.mission.is_some()
                        && charge.paused
                        && charge.remaining == support.full_total(side, idx))
                {
                    return None;
                }
                Some(TacticalClock {
                    side,
                    house: charge.house,
                    order: charge.order,
                    weapon: Some(&def.key),
                    remaining: charge.remaining,
                })
            });
        let outages = std::iter::once((SIDE_PLAYER, self.factory.blackout_frames()))
            .chain(
                self.opponents
                    .iter()
                    .map(|o| (o.side(), o.blackout_frames())),
            )
            .filter(|&(_, remaining)| remaining > 0)
            .map(|(side, remaining)| TacticalClock {
                side,
                house: None,
                order: u64::MAX,
                weapon: None,
                remaining,
            });
        powers.chain(outages)
    }

    pub fn drain_power_cues(&mut self) -> impl Iterator<Item = PowerCue> + '_ {
        self.support.cues.drain(..)
    }

    /// Bind weather artwork, impact materials and animation lifetimes at scenario load.
    pub fn configure_lightning(
        &mut self,
        bolts: Vec<u32>,
        explosion: &str,
        duration: u32,
        debris: impl FnOnce(&Rules) -> rera21_sim::combat::debris::Profile,
    ) {
        let weather = &mut self.support.globals.weather;
        weather.bolt_count = bolts.len();
        weather.bolt_ticks = bolts;
        weather.explosion_ticks = duration;
        if let Some(rules) = self.rules.as_ref() {
            weather.metallic = debris(rules);
        }
        self.ground_marks.lightning(explosion);
    }

    /// Only buildings with an active power animation need a sound visit.
    pub fn visible_super_structures(&self) -> impl Iterator<Item = u32> + '_ {
        self.support.housings.keys().copied().filter(|&id| {
            self.battle.as_ref().is_some_and(|battle| {
                super::unit_by_sorted_id(battle.units(), id)
                    .is_some_and(|u| super::unit_visible(u, self.vision.as_ref(), battle))
            })
        })
    }
}

/// Number unique entries in rules order, including names without a loaded section.
pub(super) fn weapon_ids(list: &[(String, String)]) -> impl Iterator<Item = (u32, &str, String)> {
    let mut seen = HashSet::with_capacity(list.len());
    list.iter().filter_map(move |(_, name)| {
        let id = name.trim();
        if id.is_empty() {
            return None;
        }
        let lower = id.to_ascii_lowercase();
        let idx = seen.len() as u32;
        seen.insert(lower.clone()).then_some((idx, id, lower))
    })
}

impl Support {
    pub(super) fn sortie_edge(&self, b: &mut Battle, side: u8) -> (i32, i32) {
        self.flights.edge(b, side)
    }

    pub(super) fn reopen_edges(&mut self, view: super::MapView) {
        self.flights.reopen(view);
    }

    pub(super) fn configure_airspace(&mut self, req: &super::StartRequest, rules: Option<&Rules>) {
        self.flights.configure(req);
        let Some(rules) = rules else { return };
        let faction = |country: &str| {
            let side = rules.country(country)?.side;
            (0..=2).find(|&i| crate::rules::faction_side(i) == Some(side))
        };
        if let Some(f) = req.player_country.as_deref().and_then(faction) {
            self.squad_faction.insert(SIDE_PLAYER, f);
        }
        for (side, country) in &req.skirmish_countries {
            if let Some(f) = faction(country) {
                self.squad_faction.insert(*side, f);
            }
        }
        if let Some(map) = req.scenario.as_ref() {
            let mut seen = HashSet::new();
            for u in &req.units {
                if !seen.insert(u.side) {
                    continue;
                }
                let Some(owner) = req.owners.get(&u.id.to_string()) else {
                    seen.remove(&u.side);
                    continue;
                };
                let country = super::section_entry(map, owner, "Country").unwrap_or(owner);
                if let Some(f) = faction(country) {
                    self.squad_faction.insert(u.side, f);
                }
            }
        }
    }

    pub(super) fn discharge_clouds(&mut self, battle: &mut Battle, rules: &Rules) {
        if self.powers.storm_owner().is_some() {
            self.powers
                .discharge_clouds(battle, rules, &self.globals.weather);
        }
    }

    pub(super) fn bind_power_art(
        &mut self,
        clouds: &[(u32, u32)],
        bolts: usize,
        lift: u16,
        rise: (u32, u32),
        second: u32,
    ) {
        let weather = &mut self.globals.weather;
        weather.cloud_ticks.clear();
        weather.strike_ticks.clear();
        weather.bolt_count = bolts;
        weather.cloud_lift = lift;
        for &(frames, step) in clouds {
            weather.cloud_ticks.push(frames.saturating_mul(step));
            weather
                .strike_ticks
                .push((frames / 2 + 1).saturating_mul(step));
        }
        let strike = &mut self.globals.strike;
        let (frames, step) = rise;
        strike.dominator_rise_ticks = frames.saturating_mul(step);
        strike.dominator_fire_tick = Some(
            frames
                .saturating_mul(strike.dominator_fire_pct)
                .div_ceil(100)
                .saturating_mul(step),
        );
        strike.dominator_second_ticks = second;
    }

    pub(super) fn sky_overlay(&self) -> SkyOverlay {
        self.powers.sky_overlay()
    }

    /// Use simulation ticks even with no rendering client attached.
    pub(super) fn configure_sky(&mut self, interval: u32, step: i32, ambient: i32) {
        let sky = &mut self.globals.strike;
        sky.dominator_interval = interval.max(1);
        sky.ambient_step_1000 = step.max(0);
        sky.dominator_ambient_1000 = ambient;
    }

    #[cfg(test)]
    pub(crate) fn new(sections: Option<&Sections>, faction: u8) -> Self {
        Self::for_session(sections, faction, None)
    }

    /// Keep rule indices stable even when the lobby removes a power.
    pub(super) fn for_session(
        sections: Option<&Sections>,
        faction: u8,
        rules: Option<&Rules>,
    ) -> Self {
        let mut support = Self::default();
        support.minor_super_ready_1000 = 120;
        support.iron_frames = 750;
        let Some(sections) = sections else {
            return support;
        };
        let index = section_index(sections);
        support.ingest_weapons(&index, rules);
        support.ingest_buildings(&index);
        if !support.catalog.is_empty() {
            support.strategy = automatic::Strategy::load(&index);
        }
        support.ingest_flags(&index);
        support.ingest_globals(&index);
        support.squad_faction.insert(SIDE_PLAYER, faction);
        support
    }

    /// IronCurtainDuration ticks for script iron clocks when Support fires.
    pub(crate) fn iron_frames(&self) -> u32 {
        self.iron_frames.max(1)
    }

    /// Live charge gate for TeamType IronCurtain (55) / ChronoAttack (56/57).
    pub(crate) fn team_super_gate(&self, side: u8, iron: bool) -> TeamSuperGate {
        let want = if iron {
            PowerKind::IronCurtain
        } else {
            PowerKind::ChronoSphere
        };
        let mut found: Option<(usize, &Charge)> = None;
        for (&(s, idx), charge) in &self.owned {
            if s != side {
                continue;
            }
            if self.catalog.get(idx).is_some_and(|d| d.kind == want) {
                found = Some((idx, charge));
                break;
            }
        }
        let Some((cat, charge)) = found else {
            return TeamSuperGate {
                present: false,
                ready: false,
                nearly: false,
            };
        };
        let total = self.full_total(side, cat);
        let ready = !charge.paused && charge.ready && charge.remaining == 0;
        let nearly = if ready || total == 0 {
            false
        } else {
            // charge/recharge ≤ 1 − aiMinorSuperReadyPercent
            let threshold_1000 = 1000u32.saturating_sub(self.minor_super_ready_1000);
            u64::from(charge.remaining) * 1000 <= u64::from(total) * u64::from(threshold_1000)
        };
        TeamSuperGate {
            present: true,
            ready,
            nearly,
        }
    }

    fn team_weapon_idx(&self, side: u8, want: PowerKind) -> Option<usize> {
        for (&(s, idx), _) in &self.owned {
            if s == side && self.catalog.get(idx).is_some_and(|d| d.kind == want) {
                return Some(idx);
            }
        }
        None
    }

    /// Team IronCurtainTeam (55): fire real IronCurtain at team center when ready.
    pub(crate) fn team_iron_curtain(&mut self, side: u8, x: i32, y: i32) -> TeamSuperStep {
        let gate = self.team_super_gate(side, true);
        if !gate.present {
            return TeamSuperStep::Skipped;
        }
        if gate.ready {
            let Some(idx) = self.team_weapon_idx(side, PowerKind::IronCurtain) else {
                return TeamSuperStep::Skipped;
            };
            self.powers.add_iron(IronCurtainEffect::new(side, x, y));
            self.reset_charge(side, idx);
            return TeamSuperStep::Fired;
        }
        if gate.nearly {
            return TeamSuperStep::Waiting;
        }
        TeamSuperStep::Skipped
    }

    /// Team ChronoAttack (56/57): fire real ChronoSphere source→dest when combat-ready.
    pub(crate) fn team_chronoshift(
        &mut self,
        side: u8,
        sx: i32,
        sy: i32,
        dx: i32,
        dy: i32,
    ) -> TeamSuperStep {
        let gate = self.team_super_gate(side, false);
        if !gate.present {
            return TeamSuperStep::Skipped;
        }
        if gate.ready {
            let Some(idx) = self.team_weapon_idx(side, PowerKind::ChronoSphere) else {
                return TeamSuperStep::Skipped;
            };
            self.commit_chrono(side, idx, sx, sy, dx, dy);
            if self
                .pending_chrono
                .is_some_and(|(_, _, _, owner)| owner == side)
            {
                self.pending_chrono = None;
            }
            return TeamSuperStep::Fired;
        }
        if gate.nearly {
            return TeamSuperStep::Waiting;
        }
        TeamSuperStep::Skipped
    }

    /// Refresh ownership from living non-mind-controlled buildings of every combatant,
    /// plus scripted gifts. The caller supplies the current grid state per house.
    /// Does not advance charge timers.
    pub(super) fn sync(&mut self, battle: &Battle, meta: &HashMap<u32, UnitMeta>, powered: bool) {
        self.sync_grid(battle, meta, |side| side != SIDE_PLAYER || powered);
    }

    pub(super) fn sync_grid(
        &mut self,
        battle: &Battle,
        meta: &HashMap<u32, UnitMeta>,
        powered: impl Fn(u8) -> bool,
    ) {
        if self.catalog.is_empty() {
            self.owned.clear();
            self.sync_granted.clear();
            return;
        }

        self.sync_granted.clear();
        for shell in self.housings.values_mut() {
            shell.present = false;
        }
        self.live_hosts.clear();
        let mut lower_buf = [0u8; GRANT_KEY_CAP];
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind != KIND_BASE {
                continue;
            }
            // Any combatant / ally / enemy seat — not player-only.
            let side_ok = battle.is_combatant(unit.side)
                || matches!(unit.side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY);
            if !side_ok {
                continue;
            }
            let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let Some(indices) = lookup_grants(&self.building_grants, type_id, &mut lower_buf)
            else {
                continue;
            };
            let primary = lookup_type(&self.primary_hosts, type_id, &mut lower_buf).copied();
            if let Some((idx, _)) = primary
                && battle.buildup(unit.id).is_none()
            {
                self.live_hosts.insert(unit.id);
                if self.initialized
                    && !self.completed_hosts.contains(&unit.id)
                    && battle.skirmish_configured()
                    && !battle.skirmish_eliminated(SIDE_PLAYER)
                    && unit.side != SIDE_PLAYER
                    && !battle.orders_allied(unit.side, SIDE_PLAYER)
                    && !battle.is_controlled(unit.id)
                {
                    let def = &self.catalog[idx];
                    if def.auxiliary.as_ref().is_none_or(|aux| {
                        battle.units().iter().any(|other| {
                            other.kind == KIND_BASE
                                && other.hp > 0
                                && other.side == unit.side
                                && meta
                                    .get(&other.id)
                                    .and_then(|m| m.type_id.as_deref())
                                    .is_some_and(|id| id.eq_ignore_ascii_case(aux))
                        })
                    }) {
                        self.cues.push(PowerCue::Detected {
                            list_index: def.rules_index,
                        });
                    }
                }
            }
            if battle.is_controlled(unit.id) {
                continue;
            }
            let house = battle.mission_house(unit.id);
            let online = battle.mission_grid_online(unit.id);
            self.sync_granted.extend(indices.iter().map(|&idx| Grant {
                key: (unit.side, idx),
                house,
                online,
            }));
            if let Some((idx, Some(limit))) = primary {
                let key = (unit.side, idx);
                // A scenario building precedes the weapon of its house. It
                // stands open until the countdown exists and then closes.
                let open = self.catalog[idx].total < 15;
                let closing = !open && !self.initialized && !self.owned.contains_key(&key);
                let shell = self.housings.entry(unit.id).or_insert_with(|| Housing {
                    key,
                    limit,
                    open,
                    transition: closing.then(|| battle.tick_count()),
                    present: true,
                });
                shell.key = key;
                shell.limit = limit;
                shell.present = true;
            }
        }
        std::mem::swap(&mut self.live_hosts, &mut self.completed_hosts);
        self.initialized = true;
        self.housings.retain(|_, shell| shell.present);
        self.sync_granted
            .extend(self.gifts.keys().map(|&key| Grant {
                key,
                house: None,
                online: None,
            }));
        // Houses of one side share the charge. It follows the first one with a
        // building, or the first with power if some of them have none.
        self.sync_granted.sort_unstable_by_key(|grant| {
            let dark = grant.online == Some(false);
            (grant.key, grant.house.is_none(), dark, grant.house)
        });
        self.sync_granted.dedup_by_key(|grant| grant.key);
        let granted = &self.sync_granted;
        self.owned
            .retain(|key, _| granted.binary_search_by_key(key, |grant| grant.key).is_ok());

        for &Grant {
            key: (side, idx),
            house,
            online,
        } in granted
        {
            let side_powered = online.unwrap_or_else(|| powered(side));
            if idx >= self.catalog.len() {
                continue;
            }
            let is_powered = self.catalog[idx].is_powered;
            let total = self.full_total(side, idx);
            let key = (side, idx);
            let gift_ready = self.gifts.get(&key).copied().unwrap_or(false);
            match self.owned.get_mut(&key) {
                Some(charge) => {
                    charge.house = house;
                    apply_power(charge, is_powered, side_powered);
                }
                None => {
                    self.grant_order += 1;
                    let mut charge = Charge {
                        house,
                        order: self.grant_order,
                        remaining: if gift_ready { 0 } else { total },
                        ready: gift_ready,
                        paused: false,
                        timer: true,
                    };
                    apply_power(&mut charge, is_powered, side_powered);
                    self.owned.insert(key, charge);
                }
            }
        }
    }

    /// Passenger releases and departure visits are unit missions. They precede
    /// house decisions, while grants and power effects remain after the AI.
    pub(super) fn visit_transports(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        self.flights.tick(battle, rules, meta, next_id);
    }

    /// Advance charge when the timer is running, then drive effects.
    /// Power-held charges stay paused for HUD, but action 129 can restart the timer.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        // A building reads the countdown before the house advances it.
        for shell in self.housings.values_mut() {
            if let Some(charge) = self.owned.get(&shell.key) {
                let open = charge.remaining <= shell.limit;
                if open != shell.open {
                    shell.open = open;
                    shell.transition = Some(battle.tick_count());
                }
            }
        }
        for (&(side, idx), charge) in &mut self.owned {
            if !charge.timer {
                continue;
            }
            if charge.remaining > 0 {
                charge.remaining -= 1;
            }
            if !charge.paused && !charge.ready && charge.remaining == 0 {
                charge.ready = true;
                if side == SIDE_PLAYER {
                    self.cues.push(PowerCue::Ready(self.catalog[idx].kind));
                }
            }
        }
        self.powers.tick(
            battle,
            rules,
            meta,
            next_id,
            &self.globals,
            &self.missile_spawn,
            &self.flights,
        );
    }

    pub(super) fn housing(&self, id: u32, tick: u32) -> Option<(bool, Option<u32>)> {
        let shell = self.housings.get(&id)?;
        Some((
            shell.open,
            shell.transition.map(|start| tick.saturating_sub(start)),
        ))
    }

    pub(super) fn drain_sight(&mut self) -> impl Iterator<Item = Scan> + '_ {
        self.powers.drain_sight()
    }

    pub(super) fn reconnaissance(&self, key: &str) -> bool {
        self.catalog.iter().any(|w| {
            matches!(w.kind, PowerKind::PsychicReveal | PowerKind::SpyPlane)
                && w.key.eq_ignore_ascii_case(key)
        })
    }

    pub(super) fn drain_captures(&mut self) -> impl Iterator<Item = (u8, u32)> + '_ {
        self.powers.captures.drain(..)
    }

    pub(super) fn drain_blackouts(&mut self) -> impl Iterator<Item = (u8, u32)> + '_ {
        self.powers.blackout_pending.drain(..)
    }

    pub(super) fn support_preview(&self, key: &str) -> Option<(f32, u32)> {
        self.catalog
            .iter()
            .find(|s| s.key.eq_ignore_ascii_case(key) && s.range > 0.0)
            .map(|s| (s.range, s.line_multiplier))
    }

    /// Optional running-effect snapshot for HUD / debug.
    pub(super) fn effect_views(&self) -> Option<Box<[EffectView]>> {
        self.powers.views()
    }

    /// Whether combat / script damage may hit `id` this tick.
    /// Unified gate: match iron/force/chrono holds plus sim `status_invulnerable`.
    pub(super) fn allows_hit(&self, battle: &Battle, id: u32) -> bool {
        self.powers.allows_damage(battle, id)
    }

    /// Campaign actions 129 / 132 / 133 for the trigger house `side`.
    /// 132/133 overlays are House-isolated; unknown index → no-op.
    pub(super) fn apply_charge_action(&mut self, kind: u32, rule_index: u32, value: i32, side: u8) {
        if !self.known_rules.contains(&rule_index) {
            return;
        }
        match kind {
            129 => {
                self.set_charge_percentage(side, rule_index, value);
            }
            132 => {
                self.set_recharge_time(side, rule_index, value);
            }
            133 => {
                self.reset_recharge_time(side, rule_index);
            }
            _ => {}
        }
    }

    /// Action 132: overlay full recharge ticks for `side` (or clear when `frames < 0`).
    fn set_recharge_time(&mut self, side: u8, rule_index: u32, frames: i32) {
        let key = (side, rule_index);
        if frames < 0 {
            self.overrides.remove(&key);
        } else {
            self.overrides.insert(key, frames as u32);
        }
        // Override alone does not rewrite an existing remaining timer (baseline).
    }

    /// Action 133: drop this House's recharge overlay; remaining charge stays put.
    fn reset_recharge_time(&mut self, side: u8, rule_index: u32) {
        self.overrides.remove(&(side, rule_index));
    }

    /// Action 129: set remaining from integer percent of current full recharge.
    fn set_charge_percentage(&mut self, side: u8, rule_index: u32, percent: i32) {
        if !(0..=100).contains(&percent) {
            return;
        }
        let Some(&idx) = self.by_rule.get(&rule_index) else {
            return;
        };
        let total = self.full_total(side, idx);
        let Some(charge) = self.owned.get_mut(&(side, idx)) else {
            return;
        };
        let remaining = remaining_from_percent(total, percent as u32);
        charge.remaining = remaining;
        if remaining == 0 {
            if !charge.ready && side == SIDE_PLAYER && !charge.paused {
                self.cues.push(PowerCue::Ready(self.catalog[idx].kind));
            }
            charge.ready = true;
        }
        // Sticky ready: baseline uses `isReady ||= remaining === 0` only.
        charge.timer = true;
    }

    fn full_total(&self, side: u8, catalog_idx: usize) -> u32 {
        let def = &self.catalog[catalog_idx];
        self.overrides
            .get(&(side, def.rules_index))
            .copied()
            .unwrap_or(def.total)
    }

    /// Script gift (action AddSuperWeapon): grant by rules index without a building.
    /// `one_time` → ready immediately and removed from gifts after fire.
    pub(super) fn gift_by_index(&mut self, side: u8, rule_index: u32, one_time: bool) -> bool {
        let Some(&idx) = self.by_rule.get(&rule_index) else {
            return false;
        };
        self.gifts.insert((side, idx), one_time);
        let total = self.full_total(side, idx);
        let key = (side, idx);
        if one_time && side == SIDE_PLAYER && self.owned.get(&key).is_none_or(|c| !c.ready) {
            self.cues.push(PowerCue::Ready(self.catalog[idx].kind));
        }
        match self.owned.get_mut(&key) {
            Some(charge) if one_time => {
                charge.remaining = 0;
                charge.ready = true;
                charge.timer = true;
            }
            Some(_) => {}
            None => {
                self.grant_order += 1;
                self.owned.insert(
                    key,
                    Charge {
                        house: None,
                        order: self.grant_order,
                        remaining: if one_time { 0 } else { total },
                        ready: one_time,
                        paused: false,
                        timer: true,
                    },
                );
            }
        }
        true
    }

    pub(super) fn chrono_preview(&self, key: &str, destination: bool) -> Option<(f32, u32)> {
        let source = self
            .catalog
            .iter()
            .find(|s| s.kind == PowerKind::ChronoSphere && s.key.eq_ignore_ascii_case(key))?;
        let def = if destination {
            self.chrono_warp_idx
                .and_then(|i| self.catalog.get(i))
                .unwrap_or(source)
        } else {
            source
        };
        Some((def.range, def.line_multiplier))
    }

    pub(super) fn ready_sphere(&self, key: &str) -> Option<usize> {
        let &idx = self.by_id.get(&key.to_ascii_lowercase())?;
        let charge = self.owned.get(&(SIDE_PLAYER, idx))?;
        (self.catalog[idx].kind == PowerKind::ChronoSphere
            && charge.ready
            && !charge.paused
            && charge.remaining == 0)
            .then_some(idx)
    }

    pub(super) fn shift_pair(&mut self, idx: usize, source: [i32; 2], target: [i32; 2]) {
        let [x, y] = source;
        let [dx, dy] = target;
        self.pending_chrono = None;
        self.commit_chrono(SIDE_PLAYER, idx, x, y, dx, dy);
    }

    /// Fire a ready owned support at `(x, y)` for the player side.
    /// ChronoSphere stores the source; ChronoWarp / second ChronoSphere click settles.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn activate(
        &mut self,
        key: &str,
        x: i32,
        y: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) -> bool {
        self.activate_for(SIDE_PLAYER, key, x, y, battle, rules, meta, next_id)
    }

    /// AI / campaign reuse: activate for an arbitrary combatant `side`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn activate_for(
        &mut self,
        side: u8,
        key: &str,
        x: i32,
        y: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) -> bool {
        let Some(&idx) = self.by_id.get(&key.to_ascii_lowercase()) else {
            return false;
        };
        self.activate_index(side, idx, x, y, battle, rules, meta, next_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn activate_index(
        &mut self,
        side: u8,
        idx: usize,
        x: i32,
        y: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) -> bool {
        let kind = self.catalog[idx].kind;

        // ChronoWarp post-click completes a pending ChronoSphere source.
        if kind == PowerKind::ChronoWarp {
            return self.complete_chrono(side, idx, x, y, battle, rules, meta);
        }
        // ChronoSphere: first click parks source; second click (same key) or Warp finishes.
        if kind == PowerKind::ChronoSphere {
            if let Some((src_idx, sx, sy, sside)) = self.pending_chrono {
                if src_idx == idx && sside == side {
                    self.pending_chrono = None;
                    return self.launch_chrono(side, idx, sx, sy, x, y, battle, rules, meta);
                }
            }
            let Some(charge) = self.owned.get(&(side, idx)) else {
                return false;
            };
            if charge.paused || !charge.ready || charge.remaining != 0 {
                return false;
            }
            self.pending_chrono = Some((idx, x, y, side));
            return true;
        }

        let Some(charge) = self.owned.get(&(side, idx)) else {
            return false;
        };
        if charge.paused || !charge.ready || charge.remaining != 0 {
            return false;
        }

        if (kind == PowerKind::PsychicDominator && self.powers.dominator_busy())
            || (kind == PowerKind::LightningStorm && self.powers.storm_owner().is_some())
        {
            return false;
        }

        let launched = if kind.is_paradrop() {
            self.launch_paradrop(side, idx, x, y, battle, rules, meta, next_id, false)
        } else {
            self.launch_effect(side, idx, kind, x, y, battle, rules, meta, next_id, false)
        };
        if !launched {
            return false;
        }
        if self.catalog[idx].alert_defenders {
            self.strategy.alert(battle, meta, (x, y));
        }
        self.reset_charge(side, idx);
        true
    }

    /// Campaign / script force-cast: launch by catalog key or type alias without
    /// requiring ownership or a ready charge (baseline `activateEffect(..., true)`).
    /// Does not reset timers. Works for every combatant side — not player-only.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn force_activate(
        &mut self,
        side: u8,
        key: &str,
        x: i32,
        y: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) -> bool {
        let lower = key.to_ascii_lowercase();
        let idx = if let Some(&i) = self.by_id.get(&lower) {
            i
        } else if let Some(i) = self.catalog.iter().position(|d| {
            d.kind.view_kind().eq_ignore_ascii_case(key)
                || d.key.eq_ignore_ascii_case(key)
                || power_kind_aliases(d.kind)
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(key))
        }) {
            i
        } else {
            return false;
        };
        let kind = self.catalog[idx].kind;
        if kind == PowerKind::ChronoWarp || kind == PowerKind::ChronoSphere {
            // Force chrono needs an explicit pair; single-cell force uses source=dest.
            // Do not reset charge timers (baseline activateEffect force path).
            let delay = self.globals.chrono.delay;
            self.powers
                .add_chrono(ChronoEffect::new(side, x, y, x, y, delay));
            return true;
        }
        if kind.is_paradrop() {
            return self.launch_paradrop(side, idx, x, y, battle, rules, meta, next_id, true);
        }
        if (kind == PowerKind::PsychicDominator && self.powers.dominator_busy())
            || (kind == PowerKind::LightningStorm && self.powers.storm_owner().is_some())
        {
            return false;
        }
        self.launch_effect(side, idx, kind, x, y, battle, rules, meta, next_id, true)
    }

    /// Resolve catalog index by SuperWeaponType discriminant (campaign force).
    pub(super) fn force_activate_kind(
        &mut self,
        side: u8,
        kind: PowerKind,
        x: i32,
        y: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) -> bool {
        let Some(idx) = self.catalog.iter().position(|d| d.kind == kind) else {
            return false;
        };
        let key = self.catalog[idx].key.clone();
        self.force_activate(side, &key, x, y, battle, rules, meta, next_id)
    }

    pub(super) fn sabotage(&mut self, side: u8, rule: u32) {
        if let Some(&idx) = self.by_rule.get(&rule) {
            self.restart_charge(side, idx);
        }
    }

    fn restart_charge(&mut self, side: u8, idx: usize) {
        let total = self.full_total(side, idx);
        if let Some(charge) = self.owned.get_mut(&(side, idx)) {
            charge.remaining = total;
            charge.ready = false;
        }
    }

    fn reset_charge(&mut self, side: u8, idx: usize) {
        self.restart_charge(side, idx);
        // One-time gifts drop after fire (baseline remove + re-add from building).
        if self.gifts.get(&(side, idx)).copied().unwrap_or(false) {
            self.gifts.remove(&(side, idx));
            self.owned.remove(&(side, idx));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_paradrop(
        &mut self,
        side: u8,
        idx: usize,
        x: i32,
        y: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        forced: bool,
    ) -> bool {
        let host = grant_host(battle, meta, &self.building_grants, idx, side);
        if host.is_none() && !forced && !self.gifts.contains_key(&(side, idx)) {
            return false;
        }
        let para = &rules.general.paradrop;
        let infantry = if self.catalog[idx].kind == PowerKind::AmerParaDrop {
            &para.amer[..]
        } else {
            let Some(&faction) = self
                .squad_faction
                .get(&side)
                .or_else(|| self.squad_faction.get(&SIDE_PLAYER))
            else {
                return false;
            };
            para.squad_for_faction(faction)
        };
        self.flights
            .launch_for(side, host, (x, y), infantry, battle, rules, meta, next_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_effect(
        &mut self,
        side: u8,
        idx: usize,
        kind: PowerKind,
        x: i32,
        y: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        scripted: bool,
    ) -> bool {
        match kind {
            PowerKind::MultiMissile => {
                let direct = scripted || self.gifts.get(&(side, idx)) == Some(&true);
                let Some(missile) = self.catalog[idx].missile.as_ref() else {
                    return false;
                };
                let Some(effect) = NukeEffect::new(
                    side,
                    (x, y),
                    missile,
                    direct,
                    battle,
                    rules,
                    meta,
                    &self.nuke_silos,
                    self.warhead_intro_ticks,
                ) else {
                    return false;
                };
                self.powers.add_nuke(effect);
                true
            }
            PowerKind::IronCurtain => {
                self.powers.add_iron(IronCurtainEffect::new(side, x, y));
                true
            }
            PowerKind::LightningStorm => {
                self.powers.add_storm(
                    LightningEffect::new(side, x, y, &self.globals.weather),
                    side,
                );
                if self.globals.weather.deferment == 0 {
                    battle.begin_storm_outage(side, self.globals.weather.duration);
                }
                true
            }
            PowerKind::ForceShield => {
                self.powers
                    .add_force_shield(ForceShieldEffect::new(side, x, y));
                true
            }
            PowerKind::PsychicDominator => {
                self.powers
                    .add_dominator(PsychicDominatorEffect::new(side, x, y));
                true
            }
            PowerKind::GeneticConverter => {
                self.powers.add_mutate(GeneticEffect::new(side, x, y));
                true
            }
            PowerKind::PsychicReveal => {
                self.powers.add_reveal(PsychicRevealEffect::new(side, x, y));
                true
            }
            PowerKind::SpyPlane => {
                let Some(plane) = SpyPlaneEffect::launch(
                    side,
                    (x, y),
                    battle,
                    rules,
                    meta,
                    next_id,
                    &self.flights,
                ) else {
                    return false;
                };
                self.powers.add_spy(plane);
                true
            }
            PowerKind::ParaDrop
            | PowerKind::AmerParaDrop
            | PowerKind::ChronoSphere
            | PowerKind::ChronoWarp => false,
        }
    }

    fn complete_chrono(
        &mut self,
        side: u8,
        warp_idx: usize,
        x2: i32,
        y2: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) -> bool {
        let Some((src_idx, x, y, sside)) = self.pending_chrono else {
            return false;
        };
        if sside != side {
            return false;
        }
        let Some(charge) = self.owned.get(&(side, src_idx)) else {
            return false;
        };
        if charge.paused || !charge.ready || charge.remaining != 0 {
            return false;
        }
        // Warp itself need not be owned/ready in stock; PreDependent gates UI.
        let _ = warp_idx;
        self.pending_chrono = None;
        self.launch_chrono(side, src_idx, x, y, x2, y2, battle, rules, meta)
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_chrono(
        &mut self,
        side: u8,
        idx: usize,
        x: i32,
        y: i32,
        x2: i32,
        y2: i32,
        battle: &mut Battle,
        _rules: &Rules,
        _meta: &HashMap<u32, UnitMeta>,
    ) -> bool {
        let _ = battle;
        self.commit_chrono(side, idx, x, y, x2, y2);
        true
    }

    fn commit_chrono(&mut self, side: u8, idx: usize, x: i32, y: i32, x2: i32, y2: i32) {
        let delay = self.globals.chrono.delay;
        self.powers
            .add_chrono(ChronoEffect::new(side, x, y, x2, y2, delay));
        self.reset_charge(side, idx);
        // Also reset ChronoWarp charge when present for this side.
        if let Some(w) = self.chrono_warp_idx {
            if self.owned.contains_key(&(side, w)) {
                self.reset_charge(side, w);
            }
        }
    }

    /// Stable player-owned views; `None` when empty (caller omits JSON field).
    /// AI charges are tracked but omitted from the local HUD snapshot.
    pub(super) fn view(&self) -> Option<Box<[SupportView]>> {
        let mut out = Vec::new();
        for (&(side, idx), charge) in &self.owned {
            if side != SIDE_PLAYER {
                continue;
            }
            let def = &self.catalog[idx];
            out.push(SupportView {
                key: def.key.clone(),
                kind: def.kind.view_kind(),
                icon: def.icon.clone(),
                remaining: charge.remaining,
                total: self.full_total(side, idx),
                ready: charge.ready && !charge.paused,
                paused: charge.paused,
            });
        }
        if out.is_empty() {
            None
        } else {
            Some(out.into_boxed_slice())
        }
    }

    #[cfg(test)]
    pub(super) fn ready_keys(&self, side: u8, out: &mut Vec<String>) {
        out.clear();
        for (&(s, idx), charge) in &self.owned {
            if s != side || charge.paused || !charge.ready || charge.remaining != 0 {
                continue;
            }
            out.push(self.catalog[idx].key.clone());
        }
    }

    pub(super) fn released_at(&self, tick: u32) -> impl Iterator<Item = (&DescentView, u64)> {
        self.flights.released_at(tick)
    }

    /// Active player descents; `None` when empty (caller omits JSON field).
    pub(super) fn descents(
        &self,
        battle: &Battle,
        vision: Option<&super::VisionState>,
    ) -> Option<Box<[DescentView]>> {
        self.flights
            .descents(|d| Self::visible_descent(d, battle, vision))
    }

    pub(super) fn visible_descent(
        d: &DescentView,
        battle: &Battle,
        vision: Option<&super::VisionState>,
    ) -> bool {
        super::sight_contributor(battle, d.side) || vision.is_none_or(|v| v.is_explored(d.x, d.y))
    }

    fn ingest_weapons(
        &mut self,
        index: &HashMap<String, &[(String, String)]>,
        rules: Option<&Rules>,
    ) {
        let Some(list) = index.get("superweapontypes") else {
            return;
        };
        for (idx, id, lower) in weapon_ids(list) {
            let Some(entries) = index.get(lower.as_str()) else {
                continue;
            };
            if rules.is_some_and(|r| !r.power_access.granted(&lower)) {
                continue;
            }
            self.known_rules.insert(idx);
            let type_raw = entry_value(entries, "Type").unwrap_or("");
            let Some(kind) = PowerKind::parse(type_raw) else {
                continue;
            };
            let total = entry_value(entries, "RechargeTime")
                .and_then(minutes_to_ticks)
                .unwrap_or(0);
            let icon = entry_value(entries, "SidebarImage")
                .map(|v| clamp_name(v.trim()))
                .unwrap_or_default();
            let is_powered = entry_value(entries, "IsPowered")
                .map(|v| parse_bool(v, true))
                .unwrap_or(true);
            let missile = (kind == PowerKind::MultiMissile)
                .then(|| nuclear::MissileRules::read(index, entries))
                .flatten();
            let pre_click = entry_value(entries, "PreClick")
                .map(|v| parse_bool(v, false))
                .unwrap_or(false);
            let post_click = entry_value(entries, "PostClick")
                .map(|v| parse_bool(v, false))
                .unwrap_or(false);
            let catalog_idx = self.catalog.len();
            if kind == PowerKind::ChronoWarp {
                self.chrono_warp_idx = Some(catalog_idx);
            }
            self.catalog.push(WeaponDef {
                key: clamp_name(id),
                icon,
                total,
                rules_index: idx,
                show_timer: entry_value(entries, "ShowTimer").is_some_and(|v| parse_bool(v, false)),
                alert_defenders: entry_value(entries, "AIDefendAgainst")
                    .is_some_and(|v| parse_bool(v, false)),
                auxiliary: entry_value(entries, "AuxBuilding")
                    .map(str::trim)
                    .filter(|id| {
                        !id.is_empty()
                            && !id.eq_ignore_ascii_case("<none>")
                            && !id.eq_ignore_ascii_case("none")
                    })
                    .map(str::to_owned),
                is_powered,
                kind,
                missile,
                range: entry_value(entries, "Range")
                    .and_then(|s| s.trim().parse::<f32>().ok())
                    .filter(|r| r.is_finite() && *r > 0.0)
                    .unwrap_or(0.0),
                line_multiplier: entry_value(entries, "LineMultiplier")
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0),
                pre_click,
                post_click,
            });
            self.by_id.insert(lower, catalog_idx);
            self.by_rule.insert(idx, catalog_idx);
        }
    }

    fn ingest_flags(&mut self, index: &HashMap<String, &[(String, String)]>) {
        for (name, entries) in index {
            let nuke = entry_value(entries, "NukeSilo")
                .map(|v| parse_bool(v, false))
                .unwrap_or(false);
            if nuke {
                self.nuke_silos.insert(name.clone(), true);
            }
            let missile = entry_value(entries, "MissileSpawn")
                .map(|v| parse_bool(v, false))
                .unwrap_or(false);
            if missile {
                self.missile_spawn.insert(name.clone(), true);
            }
        }
    }

    fn ingest_globals(&mut self, index: &HashMap<String, &[(String, String)]>) {
        let general = index.get("general").copied().unwrap_or(&[]);
        let combat = index.get("combatdamage").copied().unwrap_or(&[]);
        let chrono_delay = entry_value(general, "ChronoDelay")
            .and_then(parse_i32_floor)
            .filter(|&v| v >= 0)
            .map(|v| v as u32);
        self.globals.chrono = ChronoGlobals {
            delay: chrono_delay.unwrap_or(60),
        };

        self.globals.weather = WeatherGlobals::parse(
            entry_value(general, "LightningDeferment")
                .and_then(parse_i32_floor)
                .filter(|&v| v >= 0)
                .map(|v| v as u32),
            entry_value(general, "LightningStormDuration")
                .and_then(parse_i32_floor)
                .filter(|&v| v >= 0)
                .map(|v| v as u32),
            entry_value(general, "LightningDamage").and_then(parse_i32_floor),
            entry_value(general, "LightningHitDelay")
                .and_then(parse_i32_floor)
                .filter(|&v| v >= 0)
                .map(|v| v as u32),
            entry_value(general, "LightningScatterDelay")
                .and_then(parse_i32_floor)
                .filter(|&v| v >= 0)
                .map(|v| v as u32),
            entry_value(general, "LightningCellSpread").and_then(parse_i32_floor),
            entry_value(general, "LightningSeparation").and_then(parse_i32_floor),
            entry_value(general, "LightningWarhead").unwrap_or(""),
        );
        self.globals.weather.print_text =
            entry_value(general, "LightningPrintText").is_none_or(|value| parse_bool(value, true));

        if let Some(p) =
            entry_value(general, "AIMinorSuperReadyPercent").and_then(|v| parse_number(v))
        {
            // Store as 0..=1000 millipercent of 1.0.
            let clamped = if p <= 0.0 {
                0.0
            } else if p >= 1.0 {
                1.0
            } else {
                p
            };
            self.minor_super_ready_1000 = (clamped * 1000.0).round() as u32;
        }
        let mut strike = StrikeGlobals::default();
        strike.iron_frames = entry_value(combat, "IronCurtainDuration")
            .and_then(parse_i32_floor)
            .filter(|&v| v > 0)
            .map(|v| v as u32)
            .unwrap_or(0);
        self.iron_frames = if strike.iron_frames == 0 {
            750
        } else {
            strike.iron_frames
        };
        strike.force_frames = entry_value(general, "ForceShieldDuration")
            .and_then(parse_i32_floor)
            .filter(|&v| v > 0)
            .map(|v| v as u32)
            .unwrap_or(0);
        strike.force_radius = entry_value(general, "ForceShieldRadius")
            .and_then(parse_i32_floor)
            .unwrap_or(0);
        strike.force_blackout = entry_value(general, "ForceShieldBlackoutDuration")
            .and_then(parse_i32_floor)
            .unwrap_or(800)
            .max(0) as u32;
        strike.force_fade = entry_value(general, "ForceShieldPlayFadeSoundTime")
            .and_then(parse_i32_floor)
            .unwrap_or(50)
            .max(0) as u32;
        strike.dominator_range = entry_value(general, "DominatorCaptureRange")
            .and_then(parse_i32_floor)
            .unwrap_or(2);
        strike.dominator_damage = entry_value(general, "DominatorDamage")
            .and_then(parse_i32_floor)
            .unwrap_or(50);
        strike.dominator_warhead = entry_value(general, "DominatorWarhead")
            .map(|v| clamp_name(v.trim()))
            .unwrap_or_default();
        strike.dominator_fire_pct = entry_value(general, "DominatorFireAtPercentage")
            .or_else(|| {
                index
                    .get("audiovisual")
                    .and_then(|e| entry_value(e, "DominatorFireAtPercentage"))
            })
            .and_then(parse_i32_floor)
            .filter(|&v| v > 0)
            .map(|v| v as u32)
            .unwrap_or(75);
        let audiovisual = index.get("audiovisual").copied().unwrap_or(&[]);
        self.globals.weather.sound_count = entry_value(audiovisual, "LightningSounds")
            .map_or(0, |v| v.split(',').filter(|s| !s.trim().is_empty()).count());
        if let Some(step) = entry_value(audiovisual, "AmbientChangeStep").and_then(parse_number) {
            if step.is_finite() && step > 0.0 {
                strike.ambient_step_1000 = (step * 1000.0).round() as i32;
            }
        }
        let lighting = index.get("lighting").copied().unwrap_or(&[]);
        if let Some(rate) =
            entry_value(lighting, "DominatorAmbientChangeRate").and_then(parse_number)
        {
            if rate.is_finite() && rate > 0.0 {
                strike.dominator_interval = ((rate * 1000.0).trunc() as u32).max(1);
            }
        }
        if let Some(amb) = entry_value(lighting, "DominatorAmbient").and_then(parse_number) {
            if amb.is_finite() {
                strike.dominator_ambient_1000 = (amb * 1000.0).round() as i32;
            }
        }
        strike.psychic_reveal_radius = entry_value(combat, "PsychicRevealRadius")
            .or_else(|| entry_value(general, "PsychicRevealRadius"))
            .and_then(parse_i32_floor)
            .unwrap_or(0);
        strike.mutate_explosion = entry_value(general, "MutateExplosion")
            .map(|v| parse_bool(v, false))
            .unwrap_or(false);
        strike.mutate_warhead = entry_value(
            index.get("specialweapons").copied().unwrap_or(&[]),
            "MutateWarhead",
        )
        .or_else(|| entry_value(general, "MutateWarhead"))
        .map(|v| clamp_name(v.trim()))
        .unwrap_or_default();
        strike.mutate_explosion_warhead = entry_value(
            index.get("specialweapons").copied().unwrap_or(&[]),
            "MutateExplosionWarhead",
        )
        .map(|v| clamp_name(v.trim()))
        .unwrap_or_default();
        strike.camera_frames = entry_value(audiovisual, "SpyPlaneCameraFrames")
            .and_then(parse_i32_floor)
            .and_then(|frames| u32::try_from(frames).ok())
            .unwrap_or_default();
        strike.spy_flyby = index
            .get("spyp")
            .and_then(|entries| entry_value(entries, "FlyBy"))
            .is_some_and(|v| parse_bool(v, false));
        strike.apply_defaults();
        self.globals.strike = strike;
    }

    fn ingest_buildings(&mut self, index: &HashMap<String, &[(String, String)]>) {
        if self.catalog.is_empty() {
            return;
        }
        let Some(list) = index.get("buildingtypes") else {
            return;
        };
        for (_k, name) in *list {
            let id = name.trim();
            if id.is_empty() {
                continue;
            }
            let lower = id.to_ascii_lowercase();
            let Some(entries) = index.get(lower.as_str()) else {
                continue;
            };
            let mut granted = Vec::new();
            for field in ["SuperWeapon", "SuperWeapon2"] {
                let Some(raw) = entry_value(entries, field) else {
                    continue;
                };
                let Some(idx) = weapon_name_index(&self.by_id, raw) else {
                    continue;
                };
                if field == "SuperWeapon" {
                    let limit = entry_value(entries, "ChargedAnimTime")
                        .and_then(minutes_to_ticks)
                        .filter(|&ticks| ticks <= 990 * TICKS_PER_MINUTE);
                    self.primary_hosts.insert(lower.clone(), (idx, limit));
                }
                if !granted.contains(&idx) {
                    granted.push(idx);
                }
            }
            if !granted.is_empty() {
                self.building_grants.insert(lower, granted);
            }
        }
    }
}

/// Case-insensitive grant lookup. Keys are stored lowercased; the scratch buffer
/// avoids `to_ascii_lowercase` when the live type id is not already that key.
fn lookup_grants<'a>(
    grants: &'a HashMap<String, Vec<usize>>,
    type_id: &str,
    lower: &mut [u8; GRANT_KEY_CAP],
) -> Option<&'a [usize]> {
    lookup_type(grants, type_id, lower).map(Vec::as_slice)
}

fn lookup_type<'a, T>(
    grants: &'a HashMap<String, T>,
    type_id: &str,
    lower: &mut [u8; GRANT_KEY_CAP],
) -> Option<&'a T> {
    if type_id.is_empty() {
        return None;
    }
    if let Some(found) = grants.get(type_id) {
        return Some(found);
    }
    let bytes = type_id.as_bytes();
    if bytes.len() > GRANT_KEY_CAP {
        return grants
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(type_id))
            .map(|(_, indices)| indices);
    }
    if !bytes.iter().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    for (i, &b) in bytes.iter().enumerate() {
        lower[i] = b.to_ascii_lowercase();
    }
    let key = std::str::from_utf8(&lower[..bytes.len()]).ok()?;
    grants.get(key).map(|indices| indices)
}

fn apply_power(charge: &mut Charge, is_powered: bool, powered: bool) {
    if is_powered && !powered {
        charge.paused = true;
        charge.timer = false;
    } else {
        // Resume only clears the hold; `tick` marks ready when remaining hits 0.
        charge.paused = false;
        charge.timer = true;
    }
}

/// SuperClass::SetPercentage fixed-point: `percent * total * 0.01` truncated.
fn remaining_from_percent(total: u32, percent: u32) -> u32 {
    let recharge = u128::from(total);
    let elapsed = u128::from(percent) * recharge * 5_368_709u128 / 536_870_912u128;
    let elapsed = if elapsed > recharge {
        recharge
    } else {
        elapsed
    };
    total.saturating_sub(elapsed as u32)
}

fn grant_host(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    building_grants: &HashMap<String, Vec<usize>>,
    idx: usize,
    side: u8,
) -> Option<u32> {
    let mut best = None;
    let mut lower = [0u8; GRANT_KEY_CAP];
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_BASE || unit.side != side {
            continue;
        }
        if battle.is_controlled(unit.id) {
            continue;
        }
        let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(indices) = lookup_grants(building_grants, type_id, &mut lower) else {
            continue;
        };
        if !indices.contains(&idx) {
            continue;
        }
        best = Some(match best {
            Some(id) if id < unit.id => id,
            _ => unit.id,
        });
    }
    best
}

fn weapon_name_index(by_id: &HashMap<String, usize>, raw: &str) -> Option<usize> {
    let name = raw.trim();
    if name.is_empty() || eq_key(name, "none") {
        return None;
    }
    by_id.get(&name.to_ascii_lowercase()).copied()
}

fn minutes_to_ticks(raw: &str) -> Option<u32> {
    let n = parse_number(raw)?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    let ticks = (n * f64::from(TICKS_PER_MINUTE)).floor();
    if ticks <= 0.0 {
        Some(0)
    } else if ticks >= f64::from(u32::MAX) {
        Some(u32::MAX)
    } else {
        Some(ticks as u32)
    }
}

fn section_index(sections: &Sections) -> HashMap<String, &[(String, String)]> {
    let mut index = HashMap::with_capacity(sections.len());
    for (name, entries) in sections {
        index.insert(name.to_ascii_lowercase(), entries.as_slice());
    }
    index
}

fn entry_value<'a>(entries: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find(|(k, _)| eq_key(k, key))
        .map(|(_, v)| v.as_str())
}

fn split_csv(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_end_matches(',');
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let p = part.trim();
        if !p.is_empty() {
            out.push(p.to_string());
        }
    }
    out
}

fn power_kind_aliases(kind: PowerKind) -> &'static [&'static str] {
    match kind {
        PowerKind::MultiMissile => &["Nuke", "NuclearMissile", "NukeDummy", "MultiMissile"],
        PowerKind::IronCurtain => &["IronCurtain", "IRONCURTAIN"],
        PowerKind::LightningStorm => &["LightningStorm", "Lightning", "WeatherStorm"],
        PowerKind::ForceShield => &["ForceShield"],
        PowerKind::PsychicDominator => &["PsychicDominator"],
        PowerKind::GeneticConverter => &["GeneticConverter", "GeneticMutator"],
        PowerKind::PsychicReveal => &["PsychicReveal"],
        PowerKind::SpyPlane => &["SpyPlane"],
        PowerKind::ChronoSphere | PowerKind::ChronoWarp => &["ChronoSphere", "ChronoWarp"],
        PowerKind::ParaDrop => &["ParaDrop"],
        PowerKind::AmerParaDrop => &["AmerParaDrop"],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{SIDE_ENEMY, Unit};
    use std::collections::BTreeMap;

    fn meta_entry(id: u32, type_id: &str) -> (u32, UnitMeta) {
        (
            id,
            UnitMeta {
                type_id: Some(type_id.to_string()),
                max_hp: None,
                sight: None,
            },
        )
    }

    fn insert_meta(map: &mut HashMap<u32, UnitMeta>, id: u32, type_id: &str) {
        let (k, v) = meta_entry(id, type_id);
        map.insert(k, v);
    }

    fn open_battle(units: Vec<Unit>) -> Battle {
        let w = 12;
        let h = 12;
        let blocked = vec![false; (w * h) as usize];
        let mut battle = Battle::new(w, h, units, blocked);
        battle.set_campaign(true);
        battle.set_economy(1000);
        battle
    }

    fn reconnaissance_rules() -> Sections {
        let mut sections = Sections::new();
        let mut section = |name: &str, entries: &[(&str, &str)]| {
            sections.insert(
                name.into(),
                entries.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
            );
        };
        section("SuperWeaponTypes", &[("0", "Overflight"), ("1", "Eye")]);
        section("Overflight", &[("Type", "SpyPlane")]);
        section("Eye", &[("Type", "PsychicReveal")]);
        section("General", &[("FlightLevel", "1500"), ("CameraRange", "1")]);
        section("AudioVisual", &[("SpyPlaneCameraFrames", "4")]);
        section("CombatDamage", &[("PsychicRevealRadius", "3")]);
        section("AircraftTypes", &[("0", "SPYP")]);
        section(
            "SPYP",
            &[
                ("Speed", "15"),
                ("Sight", "0"),
                ("Strength", "600"),
                ("FlyBy", "yes"),
                ("Primary", "Photograph"),
                ("ROT", "2"),
            ],
        );
        section("Photograph", &[("Damage", "6"), ("Range", "20")]);
        sections
    }

    #[test]
    fn reconnaissance_is_granted_by_type_and_never_shares_hostile_scans() {
        use super::super::{ScreenSight, VisionState, apply_scan, vision::VisionBank};
        let sections = reconnaissance_rules();
        let rules = Rules::new(&sections);
        let mut support = Support::new(Some(&sections), 0);
        assert!(support.reconnaissance("eYe") && support.reconnaissance("OVERFLIGHT"));
        assert!(!support.reconnaissance("unknown"));
        let mut b = open_battle(Vec::new());
        let mut world = VisionState::new(12, 12);
        let mut screen = ScreenSight::new(12, 12, false);
        let mut bank = VisionBank::new(12, 12);
        bank.ensure(SIDE_ENEMY);
        bank.ensure(SIDE_PLAYER);
        let mut meta = HashMap::new();
        let mut next = 1;
        for side in [SIDE_ENEMY, SIDE_PLAYER] {
            assert!(
                support.force_activate(side, "Eye", 6, 6, &mut b, &rules, &mut meta, &mut next)
            );
            if side == SIDE_ENEMY {
                assert!(support.powers.views().is_none());
            }
            support.tick(&mut b, &rules, &mut meta, &mut next);
            let scans = support.drain_sight().collect::<Vec<_>>();
            assert_eq!(
                scans,
                [Scan {
                    side,
                    x: 6,
                    y: 6,
                    radius: 3,
                    height: 0
                }]
            );
            assert_eq!(support.drain_sight().count(), 0);
            apply_scan(
                &b,
                scans[0],
                Default::default(),
                &mut world,
                Some(&mut screen),
                Some(&mut bank),
            );
            assert!(bank.get(side).unwrap().is_explored(6, 6));
            assert_eq!(world.is_explored(6, 6), side == SIDE_PLAYER);
            assert_eq!(screen.plane.is_explored(6, 6), side == SIDE_PLAYER);
            assert_eq!(
                bank.get(SIDE_PLAYER).unwrap().is_explored(6, 6),
                side == SIDE_PLAYER
            );
            assert_eq!(b.combat_visuals().len(), usize::from(side == SIDE_PLAYER));
            assert!(!world.is_explored(11, 6));
        }
    }

    #[test]
    fn spy_plane_camera_uses_the_weapon_and_aircraft_clock_then_leaves_alive() {
        use rera21_sim::battle::{CombatVisualKind, PowerPhase};
        let sections = reconnaissance_rules();
        let rules = Rules::new(&sections);
        let mut support = Support::new(Some(&sections), 0);
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                kind: KIND_BASE,
                hp: 1000,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 11,
                y: 11,
                kind: KIND_BASE,
                hp: 1000,
            },
        ]);
        let mut meta = HashMap::new();
        let mut next = 3;
        assert!(support.force_activate(
            0,
            "Overflight",
            5,
            9,
            &mut b,
            &rules,
            &mut meta,
            &mut next
        ));
        assert_eq!(b.sortie_home(3), Some(3));
        assert_eq!(meta.get(&3).unwrap().sight, Some(0));
        let mut exposures = 0;
        let mut outbound = 0;
        for _ in 0..300 {
            b.tick();
            support.tick(&mut b, &rules, &mut meta, &mut next);
            let camera = b
                .combat_visuals()
                .iter()
                .filter(|e| matches!(e.kind, CombatVisualKind::Power(PowerPhase::SpyCamera)))
                .count();
            let scans = support.drain_sight().collect::<Vec<_>>();
            assert!(scans.len() <= 1 && camera <= scans.len());
            if let Some(scan) = scans.first() {
                assert_eq!(scan.side, SIDE_PLAYER);
                assert_eq!(scan.radius, 6);
                assert!(scan.height > 0);
                if camera == 1 {
                    assert_eq!(outbound, 0);
                    assert_eq!(b.tick_count(), 1 + exposures * 4);
                    exposures += 1;
                } else {
                    assert!(exposures > 0);
                    assert_eq!(b.tick_count(), 2 + (exposures - 1) * 4 + outbound * 3);
                    outbound += 1;
                }
            }
            if support.powers.views().is_none() {
                break;
            }
        }
        assert!(exposures > 1 && outbound > 1);
        assert!(support.powers.views().is_none());
        assert!(!meta.contains_key(&3));
        assert!(b.airlift_position(3, None).is_none());
        assert_eq!(b.units().iter().filter(|u| u.hp > 0).count(), 2);
    }

    fn para_sections(recharge: &str, is_powered: &str) -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "SuperWeaponTypes".into(),
            vec![("0".into(), "ParaDrop".into())],
        );
        sections.insert(
            "ParaDrop".into(),
            vec![
                ("Type".into(), "ParaDrop".into()),
                ("RechargeTime".into(), recharge.into()),
                ("SidebarImage".into(), "PARAICON".into()),
                ("IsPowered".into(), is_powered.into()),
            ],
        );
        sections.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "GAPAD".into()), ("1".into(), "NAPAD".into())],
        );
        sections.insert(
            "GAPAD".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("SuperWeapon".into(), "ParaDrop".into()),
            ],
        );
        sections.insert(
            "NAPAD".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("SuperWeapon2".into(), "ParaDrop".into()),
            ],
        );
        sections.insert("InfantryTypes".into(), vec![("0".into(), "E1".into())]);
        sections.insert("E1".into(), vec![("Strength".into(), "125".into())]);
        sections.insert(
            "General".into(),
            vec![
                ("AllyParaDropInf".into(), "E1".into()),
                ("AllyParaDropNum".into(), "2".into()),
                ("SovParaDropInf".into(), "E1".into()),
                ("SovParaDropNum".into(), "1".into()),
                ("YuriParaDropInf".into(), "E1".into()),
                ("YuriParaDropNum".into(), "1".into()),
                ("AmerParaDropInf".into(), "E1".into()),
                ("AmerParaDropNum".into(), "3".into()),
            ],
        );
        sections
    }

    fn player_pad(id: u32) -> Unit {
        Unit {
            id,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 800,
            kind: KIND_BASE,
        }
    }

    fn foe(id: u32) -> Unit {
        Unit {
            id,
            side: SIDE_ENEMY,
            x: 10,
            y: 10,
            hp: 100,
            kind: 0,
        }
    }

    #[test]
    fn paradrop_uses_the_grantees_country_and_does_not_fire_after_pad_loss() {
        let mut sections = para_sections("0", "no");
        sections.insert(
            "Countries".into(),
            vec![("0".into(), "Home".into()), ("1".into(), "Away".into())],
        );
        sections.insert("Home".into(), vec![("Side".into(), "GDI".into())]);
        sections.insert("Away".into(), vec![("Side".into(), "Nod".into())]);
        sections.insert("AircraftTypes".into(), vec![("0".into(), "PDPLANE".into())]);
        sections.insert(
            "PDPLANE".into(),
            vec![
                ("Strength".into(), "200".into()),
                ("Speed".into(), "12".into()),
            ],
        );
        let rules = Rules::new(&sections);
        let mut support = Support::new(Some(&sections), 0);
        let req = super::super::StartRequest {
            skirmish_countries: vec![(SIDE_PLAYER, "Home".into()), (SIDE_ENEMY, "Away".into())],
            ..Default::default()
        };
        support.configure_airspace(&req, Some(&rules));
        assert_eq!(support.squad_faction[&SIDE_PLAYER], 0);
        assert_eq!(support.squad_faction[&SIDE_ENEMY], 1);
        let mut b = open_battle(vec![player_pad(1), foe(2)]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut next_id = 10;
        support.sync(&b, &meta, true);
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(support.view().unwrap()[0].ready);
        meta.clear();
        assert!(!support.activate("ParaDrop", 5, 5, &mut b, &rules, &mut meta, &mut next_id));
        assert!(support.view().unwrap()[0].ready);
        assert!(support.gift_by_index(SIDE_ENEMY, 0, true));
        support.sync(&b, &meta, true);
        assert!(support.activate_for(
            SIDE_ENEMY,
            "ParaDrop",
            5,
            5,
            &mut b,
            &rules,
            &mut meta,
            &mut next_id
        ));
        assert!(!support.activate_for(
            SIDE_ENEMY,
            "ParaDrop",
            5,
            5,
            &mut b,
            &rules,
            &mut meta,
            &mut next_id
        ));
        assert_eq!(next_id, 11);
    }

    #[test]
    fn zero_sight_contributes_no_explored_cells_and_keeps_the_body() {
        let mut session = super::super::BattleSession::new();
        session.battle = Some(open_battle(vec![player_pad(1), foe(2)]));
        session.vision = Some(super::super::VisionState::new(12, 12));
        insert_meta(&mut session.unit_meta, 1, "GAPAD");
        session.unit_meta.get_mut(&1).unwrap().sight = Some(0);
        session.refresh_session_vision();
        assert!(session.sight_scratch.is_empty());
        let b = session.battle.as_ref().unwrap();
        assert!(super::super::unit_visible(
            &b.units()[0],
            session.vision.as_ref(),
            b
        ));
        session.unit_meta.get_mut(&1).unwrap().sight = Some(1);
        session.refresh_session_vision();
        assert_eq!(session.sight_scratch.len(), 1);
    }

    #[test]
    fn high_index_support_and_large_squad_keep_rule_identity() {
        let mut sections = para_sections("1", "no");
        for i in 1..=129 {
            let id = format!("S{i}");
            sections
                .get_mut("SuperWeaponTypes")
                .unwrap()
                .push((i.to_string(), id.clone()));
            sections.insert(id, vec![("Type".into(), "IronCurtain".into())]);
        }
        sections
            .get_mut("GAPAD")
            .unwrap()
            .push(("SuperWeapon2".into(), "S129".into()));
        sections.insert(
            "General".into(),
            vec![
                ("AllyParaDropInf".into(), "E1,E1".into()),
                ("AllyParaDropNum".into(), "10000000,2".into()),
            ],
        );
        let battle = open_battle(vec![player_pad(1), foe(2)]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        let rules = Rules::new(&sections);
        let squad = rules
            .general
            .paradrop
            .squad_for_faction(support.squad_faction[&SIDE_PLAYER]);
        assert_eq!(squad.len(), 2);
        assert_eq!(squad[0].count, 10_000_000);
        assert_eq!(squad[1].count, 2);
        assert!(support.gift_by_index(SIDE_PLAYER, 100, true));
        for _ in 0..2 {
            support.sync(&battle, &meta, true);
            assert!(support.owned.contains_key(&(SIDE_PLAYER, 100)));
            assert!(support.owned.contains_key(&(SIDE_PLAYER, 129)));
            assert_eq!(support.owned.len(), 3);
        }
    }

    #[test]
    fn loss_removes_owned_support() {
        let sections = para_sections("1", "no");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let view = support.view().expect("granted");
        assert_eq!(view.len(), 1);
        assert_eq!(view[0].key, "ParaDrop");
        assert_eq!(view[0].total, 900);
        assert!(!view[0].ready);

        b.scenario_destroy(&[1]);
        support.sync(&b, &meta, true);
        assert!(support.view().is_none(), "destroyed pad withdraws power");
    }

    #[test]
    fn sabotage_restarts_only_the_affected_house_and_keeps_the_grant() {
        let sections = para_sections("2", "no");
        let mut support = Support::new(Some(&sections), 0);
        let b = open_battle(vec![player_pad(1), foe(9)]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        support.sync(&b, &meta, true);
        let idx = support.owned.keys().next().unwrap().1;
        let id = *support.by_rule.iter().find(|(_, i)| **i == idx).unwrap().0;
        let charge = support.owned.get_mut(&(SIDE_PLAYER, idx)).unwrap();
        charge.remaining = 0;
        charge.ready = true;
        support.sabotage(SIDE_ENEMY, id);
        assert!(support.view().unwrap()[0].ready);
        support.sabotage(SIDE_PLAYER, id);
        let view = support.view().unwrap();
        assert!(!view[0].ready);
        assert_eq!(view[0].remaining, 1800);
    }

    #[test]
    fn regrant_after_loss_restarts_full_charge() {
        let sections = para_sections("2", "no");
        let units = vec![player_pad(1), foe(9)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let mut next_id = 10;
        let rules = Rules::new(&sections);
        // Burn a few charge ticks so remaining is below total.
        for _ in 0..3 {
            support.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let mid = support.view().unwrap()[0].remaining;
        assert!(mid < 1800 && mid > 0);

        b.scenario_destroy(&[1]);
        support.sync(&b, &meta, true);
        assert!(support.view().is_none());

        // reinforce requires id > max living (foe=9); id3 is rejected.
        assert!(b.reinforce(Unit {
            id: 10,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 800,
            kind: KIND_BASE,
        }));
        insert_meta(&mut meta, 10, "NAPAD");
        support.sync(&b, &meta, true);
        let view = support.view().expect("re-granted");
        assert_eq!(view.len(), 1);
        assert_eq!(view[0].remaining, 1800, "fresh grant resets full charge");
        assert!(!view[0].ready);
        assert!(!view[0].paused);
    }

    #[test]
    fn power_outage_pauses_and_restore_resumes() {
        let sections = para_sections("1", "yes");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let rules = Rules::new(&sections);
        let mut next_id = 10;
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        let before = support.view().unwrap()[0].remaining;
        assert_eq!(before, 899);

        support.sync(&b, &meta, false);
        let paused = support.view().unwrap();
        assert!(paused[0].paused);
        assert!(!paused[0].ready);
        assert_eq!(paused[0].remaining, 899);

        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert_eq!(
            support.view().unwrap()[0].remaining,
            899,
            "paused charge must not advance"
        );

        support.sync(&b, &meta, true);
        let resumed = support.view().unwrap();
        assert!(!resumed[0].paused);
        assert_eq!(resumed[0].remaining, 899);

        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert_eq!(support.view().unwrap()[0].remaining, 898);
    }

    #[test]
    fn duplicate_buildings_merge_same_key() {
        let sections = para_sections("1", "no");
        let units = vec![
            player_pad(1),
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: 800,
                kind: KIND_BASE,
            },
            foe(9),
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        insert_meta(&mut meta, 2, "NAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        assert_eq!(support.view().unwrap().len(), 1);

        b.scenario_destroy(&[1]);
        support.sync(&b, &meta, true);
        assert_eq!(
            support.view().unwrap().len(),
            1,
            "second grant keeps ownership"
        );
    }

    #[test]
    fn zero_recharge_ready_after_one_tick() {
        let sections = para_sections("0", "no");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        assert!(!support.view().unwrap()[0].ready);
        let rules = Rules::new(&sections);
        let mut next_id = 10;
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        let view = support.view().unwrap();
        assert!(view[0].ready);
        assert_eq!(view[0].remaining, 0);
        assert_eq!(view[0].icon, "PARAICON");
    }

    #[test]
    fn activate_rejects_unready_without_reset() {
        let sections = para_sections("1", "no");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let rules = Rules::new(&sections);
        let mut next_id = 10;
        assert!(!support.activate("ParaDrop", 4, 4, &mut b, &rules, &mut meta, &mut next_id));
        assert_eq!(support.view().unwrap()[0].remaining, 900);
    }

    #[test]
    fn no_hardcoded_grant_without_building_field() {
        let mut sections = para_sections("1", "no");
        // Strip SuperWeapon from GAPAD — ownership must not appear.
        sections.insert("GAPAD".into(), vec![("Strength".into(), "1000".into())]);
        let units = vec![player_pad(1), foe(2)];
        let b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        assert!(support.view().is_none());
    }

    /// Non-paradrop filler occupies rules index 0; ParaDrop is index 1.
    fn staggered_para_sections(recharge: &str) -> Sections {
        let mut sections = para_sections(recharge, "no");
        sections.insert(
            "SuperWeaponTypes".into(),
            vec![
                ("0".into(), "NukeDummy".into()),
                ("1".into(), "ParaDrop".into()),
            ],
        );
        sections.insert(
            "NukeDummy".into(),
            vec![
                ("Type".into(), "MultiMissile".into()),
                ("RechargeTime".into(), "5".into()),
            ],
        );
        sections
    }

    #[test]
    fn charge_percent_override_reset_and_invalid_inputs() {
        let sections = staggered_para_sections("10");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let rules = Rules::new(&sections);
        let mut next_id = 10;

        // 132 before ready: overlay full total; remaining unchanged until regrant/reset use.
        support.apply_charge_action(132, 1, 4500, SIDE_PLAYER);
        assert_eq!(support.view().unwrap()[0].total, 4500);
        assert_eq!(support.view().unwrap()[0].remaining, 9000);

        // 133 restores rules minutes→ticks; remaining stays.
        support.apply_charge_action(133, 1, 0, SIDE_PLAYER);
        assert_eq!(support.view().unwrap()[0].total, 9000);
        assert_eq!(support.view().unwrap()[0].remaining, 9000);

        // Re-apply overlay then 129 at 90% → remaining 901 (baseline fixed-point).
        support.apply_charge_action(132, 1, 9000, SIDE_PLAYER);
        support.apply_charge_action(129, 1, 90, SIDE_PLAYER);
        assert_eq!(support.view().unwrap()[0].remaining, 901);

        // Invalid percent / unknown index / wrong side leave state alone.
        support.apply_charge_action(129, 1, 101, SIDE_PLAYER);
        support.apply_charge_action(129, 1, -1, SIDE_PLAYER);
        support.apply_charge_action(129, 99, 50, SIDE_PLAYER);
        support.apply_charge_action(129, 1, 50, SIDE_ENEMY);
        assert_eq!(support.view().unwrap()[0].remaining, 901);

        // 100% leaves 1 tick; one advance reaches ready.
        support.apply_charge_action(129, 1, 100, SIDE_PLAYER);
        assert_eq!(support.view().unwrap()[0].remaining, 1);
        assert!(!support.view().unwrap()[0].ready);
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(support.view().unwrap()[0].ready);
        assert_eq!(support.view().unwrap()[0].remaining, 0);

        // Sticky ready: later 90% keeps ready once earned.
        support.apply_charge_action(129, 1, 90, SIDE_PLAYER);
        assert_eq!(support.view().unwrap()[0].remaining, 901);
        assert!(support.view().unwrap()[0].ready);
    }

    #[test]
    fn a_mission_house_without_power_holds_its_own_charge_only() {
        let sections = para_sections("1", "yes");
        let mut pads = vec![player_pad(1), foe(2)];
        pads[0].side = SIDE_ENEMY;
        let mut b = open_battle(pads);
        b.set_campaign(true);
        b.configure_mission_houses(Some(0), []);
        b.assign_mission_house(1, 5);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        insert_meta(&mut meta, 3, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        let rules = Rules::new(&sections);
        let mut next_id = 10;
        let mut state = |b: &mut Battle, balance: i32| {
            b.begin_house_grid();
            b.add_house_power(5, balance);
            // Another house of the same side has power to spare.
            b.add_house_power(6, 500);
            support.sync_grid(b, &meta, |_| true);
            support.tick(b, &rules, &mut meta, &mut next_id);
            let charge = &support.owned[&(SIDE_ENEMY, 0)];
            (charge.house, charge.paused, charge.remaining)
        };
        assert_eq!(state(&mut b, 0), (Some(5), false, 899));
        assert_eq!(state(&mut b, -1), (Some(5), true, 899));
        assert_eq!(state(&mut b, -1), (Some(5), true, 899));
        assert_eq!(state(&mut b, 100), (Some(5), false, 898));
        // The charge goes on if the other house has such a building too.
        assert!(b.reinforce(Unit {
            side: SIDE_ENEMY,
            x: 9,
            ..player_pad(3)
        }));
        b.assign_mission_house(3, 6);
        assert_eq!(state(&mut b, 100), (Some(5), false, 897));
        assert_eq!(state(&mut b, -1), (Some(6), false, 896));
    }

    #[test]
    fn charge_129_restarts_timer_while_power_held() {
        let sections = para_sections("1", "yes");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let rules = Rules::new(&sections);
        let mut next_id = 10;

        support.sync(&b, &meta, false);
        assert!(support.view().unwrap()[0].paused);
        let before = support.view().unwrap()[0].remaining;
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert_eq!(support.view().unwrap()[0].remaining, before);

        // 129 restarts the raw countdown while still held.
        support.apply_charge_action(129, 0, 90, SIDE_PLAYER);
        let held = support.view().unwrap()[0].remaining;
        assert!(support.view().unwrap()[0].paused);
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert_eq!(support.view().unwrap()[0].remaining, held - 1);
    }

    #[test]
    fn a_housing_reads_the_countdown_before_it_advances() {
        let mut sections = para_sections("1", "yes");
        sections
            .get_mut("GAPAD")
            .unwrap()
            .push(("ChargedAnimTime".into(), ".5".into()));
        let mut b = open_battle(vec![player_pad(1), foe(2)]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        insert_meta(&mut meta, 3, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        // The countdown did not exist yet when the scenario placed the building.
        assert_eq!(support.housing(1, 5), Some((false, Some(5))));
        let rules = Rules::new(&sections);
        let mut next_id = 10;
        for _ in 0..450 {
            support.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(support.view().unwrap()[0].remaining, 450);
        assert!(!support.housing(1, 0).unwrap().0);
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(support.housing(1, 0).unwrap().0);
        // A second building joins a running countdown and has nothing to close.
        let mut grown = open_battle(vec![player_pad(1), foe(2), player_pad(3)]);
        support.sync(&grown, &meta, true);
        assert_eq!(support.housing(3, 0), Some((false, None)));
        support.tick(&mut grown, &rules, &mut meta, &mut next_id);
        assert_eq!(support.housing(3, 0), Some((true, Some(0))));
    }

    #[test]
    fn override_applies_on_fresh_grant() {
        let sections = staggered_para_sections("2");
        let units = vec![player_pad(1), foe(9)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);

        // 132 with no grant yet: store overlay only.
        support.apply_charge_action(132, 1, 4500, SIDE_PLAYER);
        assert!(support.view().is_none());

        support.sync(&b, &meta, true);
        assert_eq!(support.view().unwrap()[0].remaining, 4500);
        assert_eq!(support.view().unwrap()[0].total, 4500);
    }

    #[test]
    fn team_charge_has_a_precise_boundary_and_does_not_consume_another_source() {
        let mut sections = iron_sections();
        let fields = sections.get_mut("IronCurtainSpecial").unwrap();
        fields[0].1 = "ChronoSphere".into();
        fields[1].1 = "4".into();
        sections.insert(
            "General".into(),
            vec![("AIMinorSuperReadyPercent".into(), ".7".into())],
        );
        let mut support = Support::new(Some(&sections), 0);
        assert!(support.gift_by_index(0, 0, true));
        assert!(support.gift_by_index(4, 0, false));
        let source = Some((0, 3, 4, 0));
        support.pending_chrono = source;
        support.owned.get_mut(&(4, 0)).unwrap().remaining = 1081;
        assert!(!support.team_super_gate(4, false).nearly);
        support.owned.get_mut(&(4, 0)).unwrap().remaining = 1080;
        assert!(support.team_super_gate(4, false).nearly);
        assert!(support.gift_by_index(4, 0, true));
        assert_eq!(
            support.team_chronoshift(4, 1, 1, 9, 9),
            TeamSuperStep::Fired
        );
        assert_eq!(support.pending_chrono, source);
        assert!(support.team_super_gate(0, false).ready);
    }

    fn iron_sections() -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "SuperWeaponTypes".into(),
            vec![("0".into(), "IronCurtainSpecial".into())],
        );
        sections.insert(
            "IronCurtainSpecial".into(),
            vec![
                ("Type".into(), "IronCurtain".into()),
                ("RechargeTime".into(), "0".into()),
                ("SidebarImage".into(), "IRONICON".into()),
                ("IsPowered".into(), "no".into()),
            ],
        );
        sections.insert("BuildingTypes".into(), vec![("0".into(), "NATS".into())]);
        sections.insert(
            "NATS".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("SuperWeapon".into(), "IronCurtainSpecial".into()),
            ],
        );
        sections.insert(
            "CombatDamage".into(),
            vec![("IronCurtainDuration".into(), "30".into())],
        );
        sections.insert("VehicleTypes".into(), vec![("0".into(), "HTNK".into())]);
        sections.insert(
            "HTNK".into(),
            vec![
                ("Strength".into(), "300".into()),
                ("Organic".into(), "no".into()),
            ],
        );
        sections
    }

    #[test]
    fn enemy_grant_ready_keys_and_iron_activate_for() {
        let sections = iron_sections();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 5,
                y: 5,
                hp: 300,
                kind: 1,
            },
            foe(9),
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "NATS");
        insert_meta(&mut meta, 2, "HTNK");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        // Player HUD empty; enemy owns the iron curtain.
        assert!(support.view().is_none());
        let rules = Rules::new(&sections);
        let mut next_id = 20;
        // Zero recharge → ready after one tick.
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        let mut keys = Vec::new();
        support.ready_keys(SIDE_ENEMY, &mut keys);
        assert_eq!(keys, vec!["IronCurtainSpecial".to_string()]);
        assert!(support.activate_for(
            SIDE_ENEMY,
            "IronCurtainSpecial",
            5,
            5,
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        // Effect runs same tick drive.
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(
            matches!(b.curtain_tint(2), Some((false, _))),
            "tank under iron curtain should be shielded"
        );
        assert!(
            b.status_invulnerable(2),
            "iron curtain must arm sim invuln so projectiles skip"
        );
        assert_eq!(
            b.power_damage(2, 50, 0, SIDE_ENEMY, true),
            0,
            "shielded tank blocks power_damage"
        );
    }

    #[test]
    fn charge_132_133_house_isolated() {
        let sections = staggered_para_sections("10");
        let units = vec![
            player_pad(1),
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            foe(9),
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        insert_meta(&mut meta, 3, "NAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);

        support.apply_charge_action(132, 1, 4500, SIDE_PLAYER);
        assert_eq!(support.view().unwrap()[0].total, 4500);

        // Enemy 133 must not clear the player House overlay.
        support.apply_charge_action(133, 1, 0, SIDE_ENEMY);
        assert_eq!(support.view().unwrap()[0].total, 4500);

        support.apply_charge_action(133, 1, 0, SIDE_PLAYER);
        assert_eq!(support.view().unwrap()[0].total, 9000);
    }

    #[test]
    fn lightning_uses_the_audio_visual_list_without_empty_entries() {
        let general = [("LightningSounds".into(), "Other".into())];
        let sounds = [("LightningSounds".into(), " A, ,B,".into())];
        let mut support = Support::default();
        let mut index = HashMap::from([("general".into(), general.as_slice())]);
        support.ingest_globals(&index);
        assert_eq!(support.globals.weather.sound_count, 0);
        index.insert("audiovisual".into(), sounds.as_slice());
        support.ingest_globals(&index);
        assert_eq!(support.globals.weather.sound_count, 2);
        assert!(support.globals.weather.print_text);
        let silent = [("LightningPrintText".into(), "no".into())];
        index.insert("general".into(), silent.as_slice());
        support.ingest_globals(&index);
        assert!(!support.globals.weather.print_text);
        assert_eq!(support.globals.weather.sound_count, 2);
    }

    #[test]
    fn storm_outage_starts_on_manifest_and_expires_before_the_last_cloud() {
        for deferment in [0, 2] {
            let mut support = Support::default();
            support.globals.weather.duration = 1;
            support.globals.weather.deferment = deferment;
            support.globals.weather.hit_delay = 1;
            support.globals.weather.cloud_ticks = vec![4];
            let rules = Rules::new(&Sections::new());
            let mut battle = open_battle(vec![player_pad(1), foe(2)]);
            assert!(battle.set_free_radar(SIDE_PLAYER, true));
            let mut meta = HashMap::new();
            let mut next = 3;
            assert!(support.launch_effect(
                SIDE_ENEMY,
                0,
                PowerKind::LightningStorm,
                6,
                6,
                &mut battle,
                &rules,
                &mut meta,
                &mut next,
                true,
            ));
            assert_eq!(battle.radar_enabled(SIDE_PLAYER), deferment != 0);
            for _ in 0..deferment {
                support.tick(&mut battle, &rules, &mut meta, &mut next);
                assert!(battle.radar_enabled(SIDE_PLAYER));
                battle.tick();
            }
            support.tick(&mut battle, &rules, &mut meta, &mut next);
            assert!(!battle.radar_enabled(SIDE_PLAYER));
            assert!(matches!(support.sky_overlay(), SkyOverlay::Storm));
            battle.tick_with_environment(|b| support.discharge_clouds(b, &rules));
            support.tick(&mut battle, &rules, &mut meta, &mut next);
            assert!(battle.radar_enabled(SIDE_PLAYER));
            assert!(matches!(support.sky_overlay(), SkyOverlay::Storm));
            assert_eq!(support.powers.storm_owner(), Some(SIDE_ENEMY));
        }
    }

    #[test]
    fn cloud_duration_and_discharge_share_the_animation_clock() {
        let mut support = Support::default();
        support.bind_power_art(&[(60, 2), (30, 1), (42, 1)], 3, 180, (0, 0), 0);
        assert_eq!(support.globals.weather.cloud_ticks, [120, 30, 42]);
        assert_eq!(support.globals.weather.strike_ticks, [62, 16, 22]);
    }

    #[test]
    fn sky_knobs_drive_dominator_ambient_steps() {
        let mut support = Support::default();
        support.configure_sky(9, 200, 1500);
        assert_eq!(support.globals.strike.dominator_interval, 9);
        assert_eq!(support.globals.strike.ambient_step_1000, 200);
        assert_eq!(support.globals.strike.dominator_ambient_1000, 1500);
        assert!(matches!(support.sky_overlay(), SkyOverlay::None));
    }

    #[test]
    fn force_activate_bypasses_charge() {
        let sections = iron_sections();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 5,
                y: 5,
                hp: 300,
                kind: 1,
            },
            foe(9),
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "NATS");
        insert_meta(&mut meta, 2, "HTNK");
        let mut support = Support::new(Some(&sections), 0);
        // No sync / no ready charge — campaign force still fires.
        let rules = Rules::new(&sections);
        let mut next_id = 20;
        assert!(support.force_activate(
            SIDE_ENEMY,
            "IronCurtain",
            5,
            5,
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(b.status_invulnerable(2));
    }
}
