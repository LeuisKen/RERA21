//! Spy infiltrate follow-up: shroud reset, power blackout, credit steal,
//! stolen tech, and factory veteran unlock. Driven by sim [`BuildingPulse::Infiltrated`].

use std::collections::HashMap;

use rera21_sim::battle::{Battle, BuildingPulse, KIND_BASE, SIDE_PLAYER};

use crate::rules::{
    CountrySide, StolenTech, eq_key, parse_bool, parse_i32_floor, parse_ini_i32, parse_number,
};

use super::super::{UnitMeta, support::PowerOwner};

/// Millipercent clamp for SpyMoneyStealPercent (1000 = 100%).
const MAX_STEAL_1000: u32 = 1000;

/// Once-parsed spy globals from `[General]`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SpyGlobals {
    /// Classic laboratories award their owner's research, even after capture.
    pub base_game: bool,
    /// Frames of house power blackout when a power plant is infiltrated.
    pub blackout_frames: u32,
    /// Steal share as millipercent of victim credits (0..=1000).
    pub steal_1000: u32,
}

/// Per-building marks needed to resolve an infiltrate pulse.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct InfiltrateTarget {
    pub radar: bool,
    pub power: i32,
    pub storage: u32,
    pub super_weapon: Option<u32>,
    /// 0 none, 1 infantry factory, 2 vehicle factory.
    pub factory_kind: u8,
    /// Expansion research for a type listed in [AI] BuildTech.
    pub lab: Option<StolenTech>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InfiltrationKind {
    Radar,
    Power,
    Technology,
    SuperWeapon(u32),
    Cash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfiltrationCue {
    pub tick: u32,
    pub x: i32,
    pub y: i32,
    pub spy: u8,
    pub victim: u8,
    pub victim_house: Option<u32>,
    pub kind: InfiltrationKind,
}

impl InfiltrationCue {
    pub fn victim_is_local(self) -> bool {
        self.victim == SIDE_PLAYER
    }
}

/// Pending match-layer ops produced while settling infiltrate pulses.
#[derive(Clone, Debug)]
pub(crate) struct InfiltrateEffects {
    /// Victim sides that need shroud reset (radar infiltrate, no SpySat).
    pub shroud_reset: Vec<u8>,
    pub cues: Vec<InfiltrationCue>,
    /// Target grid and duration, independent of the building's later owner.
    pub power_blackout: Vec<(PowerOwner, u32)>,
    pub stolen_tech: Vec<(u8, StolenTech)>,
    /// `(spy_side, factory_kind)` veteran unlocks (1 infantry / 2 unit).
    pub veteran_factory: Vec<(u8, u8)>,
    /// Non-player credit deltas keyed by side (spy gains / victim losses).
    pub side_credits: [i32; 256],
}

impl Default for InfiltrateEffects {
    fn default() -> Self {
        Self {
            shroud_reset: Vec::new(),
            cues: Vec::new(),
            power_blackout: Vec::new(),
            stolen_tech: Vec::new(),
            veteran_factory: Vec::new(),
            side_credits: [0; 256],
        }
    }
}

impl InfiltrateEffects {
    pub(super) fn take(&mut self) -> Self {
        let out = Self {
            shroud_reset: core::mem::take(&mut self.shroud_reset),
            cues: core::mem::take(&mut self.cues),
            power_blackout: core::mem::take(&mut self.power_blackout),
            stolen_tech: core::mem::take(&mut self.stolen_tech),
            veteran_factory: core::mem::take(&mut self.veteran_factory),
            side_credits: self.side_credits,
        };
        self.side_credits = [0; 256];
        out
    }
}

pub(super) fn parse_spy_globals(index: &HashMap<String, &[(String, String)]>) -> SpyGlobals {
    let mut g = SpyGlobals::default();
    if let Some(frames) =
        section_value(index, "general", "SpyPowerBlackout").and_then(parse_ini_i32)
    {
        g.blackout_frames = frames.max(0) as u32;
    }
    if let Some(v) = section_value(index, "general", "SpyMoneyStealPercent") {
        // Accept 0..1 float or 0..100 percent; store millipercent.
        g.steal_1000 = parse_steal_1000(v);
    }
    g
}

pub(super) fn parse_build_tech(index: &HashMap<String, &[(String, String)]>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(raw) = section_value(index, "ai", "BuildTech") else {
        return out;
    };
    for part in raw.split(',') {
        let id = part.trim();
        if id.is_empty() {
            continue;
        }
        out.push(id.to_ascii_lowercase());
    }
    out
}

pub(super) fn parse_infiltrate_target(
    index: &HashMap<String, &[(String, String)]>,
    type_id_lower: &str,
    build_tech: &[String],
    powers: &HashMap<String, u32>,
) -> InfiltrateTarget {
    let Some(entries) = index.get(type_id_lower).copied() else {
        return InfiltrateTarget::default();
    };
    let mut t = InfiltrateTarget::default();
    let mut planning_side = -1;
    let mut factory = "";
    for (k, v) in entries {
        if eq_key(k, "Radar") {
            t.radar = parse_bool(v, false);
        } else if eq_key(k, "Power") {
            t.power = parse_i32_floor(v).unwrap_or(0);
        } else if eq_key(k, "SuperWeapon") {
            t.super_weapon = powers.get(&v.trim().to_ascii_lowercase()).copied();
        } else if eq_key(k, "Storage") {
            t.storage = clamp_u32_trunc(v, 0, u32::MAX);
        } else if eq_key(k, "Factory") {
            factory = v.trim();
        } else if eq_key(k, "AIBasePlanningSide") {
            planning_side = parse_ini_i32(v).unwrap_or(-1);
        }
    }
    if eq_key(factory, "InfantryType") {
        t.factory_kind = 1;
    } else if eq_key(factory, "UnitType") {
        t.factory_kind = 2;
    }
    if build_tech.iter().any(|id| id == type_id_lower) {
        t.lab = Some(match planning_side {
            0 => StolenTech::Allied,
            1 => StolenTech::Soviet,
            _ => StolenTech::Third,
        });
    }
    t
}

pub(super) struct SpyAccounts<'a> {
    pub sides: &'a mut [u32; 256],
    pub mission: Option<&'a mut crate::mission::Mission>,
}

/// Apply each visit in order so a second spy sees the reduced balance.
pub(super) fn apply_infiltrated(
    battle: &mut Battle,
    meta: &HashMap<u32, UnitMeta>,
    targets: &HashMap<String, InfiltrateTarget>,
    spy: SpyGlobals,
    pulse: BuildingPulse,
    effects: &mut InfiltrateEffects,
    accounts: SpyAccounts<'_>,
) {
    let BuildingPulse::Infiltrated {
        building,
        house: receiver,
        side: spy_side,
        ..
    } = pulse
    else {
        return;
    };
    let Ok(bi) = battle.units().binary_search_by_key(&building, |u| u.id) else {
        return;
    };
    let unit = &battle.units()[bi];
    let victim = unit.side;
    // The visit already checked the acting house's treaties. Two hostile
    // mission houses can share a tactical side.
    if unit.kind != KIND_BASE || unit.hp <= 0 || (victim == spy_side && !battle.is_campaign()) {
        return;
    }
    let Some(target) = meta
        .get(&building)
        .and_then(|m| m.type_id.as_deref())
        .and_then(|id| super::Facilities::lookup_mark(targets, id))
    else {
        return;
    };
    let (x, y) = (unit.x, unit.y);
    let victim_house = battle.mission_house_at(bi);
    // A multi-function building resolves one effect. Radar takes precedence
    // over airfield training and support powers even with satellite coverage.
    let kind = if target.radar {
        if battle.spy_sat_active(victim) {
            return;
        }
        if !effects.shroud_reset.contains(&victim) {
            effects.shroud_reset.push(victim);
        }
        InfiltrationKind::Radar
    } else if target.power > 0 {
        effects
            .power_blackout
            .push(((victim, victim_house).into(), spy.blackout_frames));
        InfiltrationKind::Power
    } else if let Some(rule) = target
        .super_weapon
        .filter(|_| spy.base_game || target.lab.is_none())
    {
        InfiltrationKind::SuperWeapon(rule)
    } else if let Some(planned) = target.lab {
        // In the base game a captured lab switches the technology it grants.
        // In the expansion the building type retains its planning side.
        let tech = if !spy.base_game {
            planned
        } else if battle.owner_faction_at(bi) == Some(CountrySide::Gdi as u8) {
            StolenTech::Allied
        } else {
            StolenTech::Soviet
        };
        effects.stolen_tech.push((spy_side, tech));
        InfiltrationKind::Technology
    } else if target.storage > 0 {
        if let Some(mission) = accounts.mission {
            transfer_mission_cash(
                battle,
                mission,
                (spy_side, receiver),
                (victim, victim_house),
                spy.steal_1000,
            );
        } else {
            let balance = if victim == SIDE_PLAYER {
                battle.credits()
            } else {
                accounts.sides[usize::from(victim)]
            };
            let amount = steal_amount(balance, spy.steal_1000);
            credit_spy(battle, effects, spy_side, victim, amount, accounts.sides);
        }
        InfiltrationKind::Cash
    } else if matches!(target.factory_kind, 1 | 2) {
        effects
            .veteran_factory
            .push((spy_side, target.factory_kind));
        InfiltrationKind::Technology
    } else {
        return;
    };
    effects.cues.push(InfiltrationCue {
        tick: battle.tick_count(),
        x,
        y,
        spy: spy_side,
        victim,
        victim_house,
        kind,
    });
}

/// Resolve both accounts before debiting. A missing scenario ledger can
/// prevent the transfer without suppressing the building's infiltration cue.
fn transfer_mission_cash(
    battle: &mut Battle,
    mission: &mut crate::mission::Mission,
    (spy, receiver): (u8, Option<u32>),
    (victim, source): (u8, Option<u32>),
    share: u32,
) {
    if spy == victim && (spy == SIDE_PLAYER || receiver == source) {
        return;
    }
    let room = if spy == SIDE_PLAYER {
        u32::MAX - battle.credits()
    } else {
        let Some(credits) = receiver.and_then(|slot| mission.house_balance_mut(slot)) else {
            return;
        };
        u32::MAX - *credits
    };
    let amount = if victim == SIDE_PLAYER {
        let amount = steal_amount(battle.credits(), share).min(room);
        if !battle.spend(amount) {
            return;
        }
        amount
    } else {
        let Some(credits) = source.and_then(|slot| mission.house_balance_mut(slot)) else {
            return;
        };
        let amount = steal_amount(*credits, share).min(room);
        *credits -= amount;
        amount
    };
    if amount == 0 {
        return;
    }
    if spy == SIDE_PLAYER {
        battle.grant(amount);
    } else if let Some(slot) = receiver {
        mission.credit_house(slot, amount);
    }
}

fn steal_amount(bal: u32, steal_1000: u32) -> u32 {
    ((u64::from(bal) * u64::from(steal_1000)) / 1000) as u32
}

fn credit_spy(
    battle: &mut Battle,
    effects: &mut InfiltrateEffects,
    spy_side: u8,
    victim_side: u8,
    amount: u32,
    side_purse: &mut [u32; 256],
) {
    if amount == 0 {
        return;
    }
    if victim_side == SIDE_PLAYER {
        let _ = battle.spend(amount);
    } else {
        let i = usize::from(victim_side);
        if i < effects.side_credits.len() {
            effects.side_credits[i] = effects.side_credits[i].saturating_sub(amount as i32);
        }
        if i < side_purse.len() {
            side_purse[i] = side_purse[i].saturating_sub(amount);
        }
    }
    if spy_side == SIDE_PLAYER {
        battle.grant(amount);
    } else {
        let i = usize::from(spy_side);
        if i < effects.side_credits.len() {
            effects.side_credits[i] = effects.side_credits[i].saturating_add(amount as i32);
        }
        if i < side_purse.len() {
            side_purse[i] = side_purse[i].saturating_add(amount);
        }
    }
}

fn section_value<'a>(
    index: &HashMap<String, &'a [(String, String)]>,
    section_lower: &str,
    key: &str,
) -> Option<&'a str> {
    let entries = *index.get(section_lower)?;
    entries
        .iter()
        .rev()
        .find(|(k, _)| eq_key(k, key))
        .map(|(_, v)| v.as_str())
}

fn clamp_u32_trunc(raw: &str, default: u32, max: u32) -> u32 {
    match parse_number(raw) {
        None => default,
        Some(n) => {
            let v = n.trunc() as i64;
            if v <= 0 {
                0
            } else if v as u64 >= u64::from(max) {
                max
            } else {
                v as u32
            }
        }
    }
}

fn parse_steal_1000(raw: &str) -> u32 {
    let Some(n) = parse_number(raw) else {
        return 0;
    };
    if !n.is_finite() || n <= 0.0 {
        return 0;
    }
    // 0..1 fraction → millipercent; values > 1 treated as percent (0..100).
    let milli = if n <= 1.0 {
        (n * 1000.0).trunc() as i64
    } else {
        (n * 10.0).trunc() as i64
    };
    milli.clamp(0, i64::from(MAX_STEAL_1000)) as u32
}
