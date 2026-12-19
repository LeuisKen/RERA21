//! Spy infiltrate follow-up: shroud reset, power blackout, credit steal,
//! stolen tech, and factory veteran unlock. Driven by sim [`BuildingPulse::Infiltrated`].

use std::collections::HashMap;

use rera21_sim::battle::{Battle, BuildingPulse, KIND_BASE, SIDE_PLAYER};

use crate::rules::{eq_key, parse_bool, parse_i32_floor, parse_number};

use super::super::UnitMeta;

/// Upper bound for spy power blackout frames after trunc.
const MAX_BLACKOUT: u32 = 1_000_000;
/// Millipercent clamp for SpyMoneyStealPercent (1000 = 100%).
const MAX_STEAL_1000: u32 = 1000;

/// Once-parsed spy globals from `[General]`.
#[derive(Clone, Copy, Debug)]
pub(super) struct SpyGlobals {
    /// Frames of house power blackout when a power plant is infiltrated.
    pub blackout_frames: u32,
    /// Steal share as millipercent of victim credits (0..=1000).
    pub steal_1000: u32,
}

impl Default for SpyGlobals {
    fn default() -> Self {
        Self {
            blackout_frames: 0,
            steal_1000: 0,
        }
    }
}

/// Per-building marks needed to resolve an infiltrate pulse.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct InfiltrateTarget {
    pub radar: bool,
    pub spy_sat: bool,
    pub power: i32,
    pub storage: u32,
    /// 0 none, 1 infantry factory, 2 vehicle factory.
    pub factory_kind: u8,
    /// Listed in `[AI] BuildTech=`.
    pub build_tech: bool,
    /// `AIBasePlanningSide` (0 Allied / 1 Soviet / 2|4 Third).
    pub planning_side: u8,
}

/// Pending match-layer ops produced while settling infiltrate pulses.
#[derive(Clone, Debug)]
pub(crate) struct InfiltrateEffects {
    /// Victim sides that need shroud reset (radar infiltrate, no SpySat).
    pub shroud_reset: Vec<u8>,
    /// `(victim_side, frames)` power blackouts.
    pub power_blackout: Vec<(u8, u32)>,
    /// `(spy_side, planning_side)` for [`super::super::factory::Factory::add_stolen_tech`].
    /// `planning_side` is the lab's AIBasePlanningSide (0 Allied / 1 Soviet / 2|4 Third).
    pub stolen_tech: Vec<(u8, u8)>,
    /// `(spy_side, factory_kind)` veteran unlocks (1 infantry / 2 unit).
    pub veteran_factory: Vec<(u8, u8)>,
    /// Non-player credit deltas keyed by side (spy gains / victim losses).
    pub side_credits: [i32; 256],
}

impl Default for InfiltrateEffects {
    fn default() -> Self {
        Self {
            shroud_reset: Vec::new(),
            power_blackout: Vec::new(),
            stolen_tech: Vec::new(),
            veteran_factory: Vec::new(),
            side_credits: [0; 256],
        }
    }
}

impl InfiltrateEffects {
    pub(super) fn clear(&mut self) {
        self.shroud_reset.clear();
        self.power_blackout.clear();
        self.stolen_tech.clear();
        self.veteran_factory.clear();
        self.side_credits = [0; 256];
    }

    pub(super) fn take(&mut self) -> Self {
        let out = Self {
            shroud_reset: core::mem::take(&mut self.shroud_reset),
            power_blackout: core::mem::take(&mut self.power_blackout),
            stolen_tech: core::mem::take(&mut self.stolen_tech),
            veteran_factory: core::mem::take(&mut self.veteran_factory),
            side_credits: self.side_credits,
        };
        self.side_credits = [0; 256];
        out
    }
}

pub(super) fn parse_spy_globals(
    index: &HashMap<String, &[(String, String)]>,
) -> SpyGlobals {
    let mut g = SpyGlobals::default();
    if let Some(v) = section_value(index, "general", "SpyPowerBlackout") {
        g.blackout_frames = clamp_u32_trunc(v, 0, MAX_BLACKOUT);
    }
    if let Some(v) = section_value(index, "general", "SpyMoneyStealPercent") {
        // Accept 0..1 float or 0..100 percent; store millipercent.
        g.steal_1000 = parse_steal_1000(v);
    }
    g
}

pub(super) fn parse_build_tech(
    index: &HashMap<String, &[(String, String)]>,
) -> Vec<String> {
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
) -> InfiltrateTarget {
    let Some(entries) = index.get(type_id_lower).copied() else {
        return InfiltrateTarget::default();
    };
    let mut t = InfiltrateTarget::default();
    let mut factory = String::new();
    for (k, v) in entries {
        if eq_key(k, "Radar") {
            t.radar = parse_bool(v, false);
        } else if eq_key(k, "SpySat") {
            t.spy_sat = parse_bool(v, false);
        } else if eq_key(k, "Power") {
            t.power = parse_i32_floor(v).unwrap_or(0);
        } else if eq_key(k, "Storage") {
            t.storage = clamp_u32_trunc(v, 0, MAX_BLACKOUT);
        } else if eq_key(k, "Factory") {
            factory = v.trim().to_ascii_lowercase();
        } else if eq_key(k, "AIBasePlanningSide") {
            t.planning_side = parse_i32_floor(v).unwrap_or(0).clamp(0, 4) as u8;
        }
    }
    if factory == "infantrytype" {
        t.factory_kind = 1;
    } else if factory == "unittype" {
        t.factory_kind = 2;
    }
    t.build_tech = build_tech.iter().any(|id| id == type_id_lower);
    t
}

/// Apply newly observed [`BuildingPulse::Infiltrated`] rows (watermarked by caller).
/// `side_purse` supplies non-player credit balances for money-steal (player uses ledger).
pub(super) fn apply_infiltrated(
    battle: &mut Battle,
    meta: &HashMap<u32, UnitMeta>,
    targets: &HashMap<String, InfiltrateTarget>,
    spy: SpyGlobals,
    pulse: BuildingPulse,
    effects: &mut InfiltrateEffects,
    side_purse: &mut [u32; 256],
) {
    let BuildingPulse::Infiltrated {
        building,
        actor: _,
        side: spy_side,
    } = pulse
    else {
        return;
    };
    let Some(bi) = battle.units().iter().position(|u| u.id == building) else {
        return;
    };
    let victim_side = battle.units()[bi].side;
    if battle.units()[bi].kind != KIND_BASE || battle.units()[bi].hp <= 0 {
        return;
    }
    let tid = meta
        .get(&building)
        .and_then(|m| m.type_id.as_deref())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let target = if tid.is_empty() {
        InfiltrateTarget::default()
    } else {
        targets.get(&tid).copied().unwrap_or_default()
    };

    // Radar infiltrate: reset victim shroud unless they still own a SpySat.
    if target.radar && !house_has_spy_sat(battle, meta, targets, victim_side) {
        if !effects.shroud_reset.contains(&victim_side) {
            effects.shroud_reset.push(victim_side);
        }
    }

    // Positive Power plant → timed house blackout.
    if target.power > 0 && spy.blackout_frames > 0 {
        effects
            .power_blackout
            .push((victim_side, spy.blackout_frames));
    }

    // Storage > 0 → steal a share of victim credits into the spy house.
    if target.storage > 0 && spy.steal_1000 > 0 {
        let stolen = steal_amount(battle, victim_side, spy.steal_1000, side_purse);
        if stolen > 0 {
            credit_spy(battle, effects, spy_side, victim_side, stolen, side_purse);
        }
    }

    // BuildTech lab → stolen-tech bit on the *spy* house for the lab's planning side.
    if target.build_tech {
        effects
            .stolen_tech
            .push((spy_side, target.planning_side));
    }

    // Infantry / vehicle factory → veteran production unlock for the spy house.
    if target.factory_kind == 1 || target.factory_kind == 2 {
        effects
            .veteran_factory
            .push((spy_side, target.factory_kind));
    }
}

fn house_has_spy_sat(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    targets: &HashMap<String, InfiltrateTarget>,
    side: u8,
) -> bool {
    for u in battle.units() {
        if u.hp <= 0 || u.side != side || u.kind != KIND_BASE {
            continue;
        }
        let Some(tid) = meta.get(&u.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let key = tid.to_ascii_lowercase();
        if targets.get(&key).is_some_and(|t| t.spy_sat) {
            return true;
        }
    }
    false
}

fn steal_amount(
    battle: &Battle,
    victim_side: u8,
    steal_1000: u32,
    side_purse: &[u32; 256],
) -> u32 {
    let bal = if victim_side == SIDE_PLAYER {
        battle.credits()
    } else {
        // Non-player purses: session snapshots via [`super::Facilities::set_side_purse`].
        side_purse
            .get(usize::from(victim_side))
            .copied()
            .unwrap_or(0)
    };
    if bal == 0 || steal_1000 == 0 {
        return 0;
    }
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
