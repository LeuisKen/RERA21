//! Active superweapon effect bag: shields, pending reveals, and typed effect slots.
//! Match owns clocks; sim `powers` settles HP / capture / relocate.

use std::collections::HashMap;

use rera21_sim::battle::Battle;
use serde::Serialize;

use super::super::UnitMeta;
use super::chrono::{ChronoEffect, ChronoGlobals};
use super::strikes::{
    ForceShieldEffect, GeneticEffect, IronCurtainEffect, NukeEffect, PsychicDominatorEffect,
    PsychicRevealEffect, SpyPlaneEffect, StrikeGlobals,
};
use super::weather::{LightningEffect, WeatherGlobals};
use crate::mission::SightEffect;
use crate::rules::Rules;

/// Concurrent running effects hard cap.
const MAX_EFFECTS: usize = 32;
/// Concurrent invulnerability clocks.
const MAX_SHIELDS: usize = 256;

/// Invulnerability kind (Iron Curtain vs Force Shield).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ShieldKind {
    IronCurtain,
    ForceShield,
}

/// Superweapon type discriminant aligned with baseline `SuperWeaponType`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(super) enum PowerKind {
    MultiMissile = 0,
    IronCurtain = 1,
    LightningStorm = 2,
    ChronoSphere = 3,
    ChronoWarp = 4,
    ParaDrop = 5,
    AmerParaDrop = 6,
    ForceShield = 7,
    PsychicDominator = 8,
    GeneticConverter = 9,
    PsychicReveal = 10,
    SpyPlane = 11,
}

impl PowerKind {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        let t = raw.trim();
        if eq(t, "MultiMissile") {
            Some(Self::MultiMissile)
        } else if eq(t, "IronCurtain") {
            Some(Self::IronCurtain)
        } else if eq(t, "LightningStorm") {
            Some(Self::LightningStorm)
        } else if eq(t, "ChronoSphere") {
            Some(Self::ChronoSphere)
        } else if eq(t, "ChronoWarp") {
            Some(Self::ChronoWarp)
        } else if eq(t, "ParaDrop") {
            Some(Self::ParaDrop)
        } else if eq(t, "AmerParaDrop") {
            Some(Self::AmerParaDrop)
        } else if eq(t, "ForceShield") {
            Some(Self::ForceShield)
        } else if eq(t, "PsychicDominator") {
            Some(Self::PsychicDominator)
        } else if eq(t, "GeneticConverter") || eq(t, "GeneticMutator") {
            Some(Self::GeneticConverter)
        } else if eq(t, "PsychicReveal") {
            Some(Self::PsychicReveal)
        } else if eq(t, "SpyPlane") {
            Some(Self::SpyPlane)
        } else {
            None
        }
    }

    pub(super) fn view_kind(self) -> &'static str {
        match self {
            Self::MultiMissile => "nuke",
            Self::IronCurtain => "iron",
            Self::LightningStorm => "storm",
            Self::ChronoSphere | Self::ChronoWarp => "chrono",
            Self::ParaDrop | Self::AmerParaDrop => "paradrop",
            Self::ForceShield => "shield",
            Self::PsychicDominator => "dominator",
            Self::GeneticConverter => "mutate",
            Self::PsychicReveal => "reveal",
            Self::SpyPlane => "spyplane",
        }
    }

    pub(super) fn needs_pair(self) -> bool {
        matches!(self, Self::ChronoSphere)
    }

    pub(super) fn is_paradrop(self) -> bool {
        matches!(self, Self::ParaDrop | Self::AmerParaDrop)
    }
}

fn eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[derive(Clone, Copy, Debug)]
struct Shield {
    id: u32,
    until: u32,
    kind: ShieldKind,
}

/// Chrono warp-out hold until settle (or absolute `until` tick).
#[derive(Clone, Copy, Debug)]
struct WarpHold {
    id: u32,
    /// Exclusive end tick; `u32::MAX` = held until explicit clear.
    until: u32,
}

/// Once-parsed SW globals from General / CombatDamage / AudioVisual.
#[derive(Clone, Debug, Default)]
pub(super) struct PowerGlobals {
    pub chrono: ChronoGlobals,
    pub weather: WeatherGlobals,
    pub strike: StrikeGlobals,
}

/// Snapshot of one running effect (optional HUD / debug).
#[derive(Debug, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct EffectView {
    pub kind: &'static str,
    pub x: i32,
    pub y: i32,
    pub side: u8,
}

/// Short-lived sky lighting overlay for [`crate::battle::BattleSession::scene_light`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SkyOverlay {
    None,
    /// Ion / LightningStorm profile (snap on manifest).
    Storm,
    /// Dominator profile tint (or base while fading) with stepped ambient.
    Dominator { ambient: i32, fading: bool },
}

enum Active {
    Chrono(ChronoEffect),
    Storm(LightningEffect),
    Nuke(NukeEffect),
    Iron(IronCurtainEffect),
    Shield(ForceShieldEffect),
    Dominator(PsychicDominatorEffect),
    Mutate(GeneticEffect),
    Reveal(PsychicRevealEffect),
    Spy(SpyPlaneEffect),
}

/// Running effects + shields + queued shroud pulses.
#[derive(Default)]
pub(super) struct Powers {
    active: Vec<Active>,
    shields: Vec<Shield>,
    reveals: Vec<SightEffect>,
    /// Scratch victim ids reused by strikes / weather.
    scratch: Vec<u32>,
    /// Deterministic stream for storm scatter / spy approach.
    rng: u32,
    /// True while a Psychic Dominator is Rising/Struck (busy gate).
    dominator_busy: bool,
    /// Side of the active lightning storm owner (dominator warhead source house).
    storm_owner: Option<u8>,
    /// Force Shield blackout queued for the firing house: (side, frames).
    blackout_pending: Option<(u8, u32)>,
    /// Units held in chrono warp-out (untargetable / unmovable until settle).
    warped: Vec<WarpHold>,
}

impl Powers {
    pub(super) fn seed_rng(&mut self, seed: u32) {
        self.rng = seed | 1;
    }

    pub(super) fn queue_blackout(&mut self, side: u8, frames: u32) {
        if frames == 0 {
            return;
        }
        match self.blackout_pending {
            Some((s, f)) if s == side && frames <= f => {}
            Some((s, _)) if s == side => self.blackout_pending = Some((side, frames)),
            None => self.blackout_pending = Some((side, frames)),
            // Prefer the latest cast when sides differ (session applies one at a time).
            Some(_) => self.blackout_pending = Some((side, frames)),
        }
    }

    /// Drain Force Shield blackout `(side, frames)` for the session power path.
    pub(super) fn take_blackout(&mut self) -> Option<(u8, u32)> {
        core::mem::take(&mut self.blackout_pending)
    }

    pub(super) fn next_rand(&mut self, max_inclusive: u32) -> u32 {
        // LCG; deterministic across platforms.
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        if max_inclusive == 0 {
            return 0;
        }
        self.rng % (max_inclusive.saturating_add(1))
    }

    pub(super) fn is_shielded(&self, id: u32, tick: u32) -> bool {
        self.shields
            .iter()
            .any(|s| s.id == id && tick < s.until)
    }

    pub(super) fn is_warped(&self, id: u32, tick: u32) -> bool {
        self.warped
            .iter()
            .any(|w| w.id == id && tick < w.until)
    }

    /// Match-side shield / chrono-warp gate (tick-relative).
    pub(super) fn allows_hit(&self, id: u32, tick: u32) -> bool {
        !self.is_shielded(id, tick) && !self.is_warped(id, tick)
    }

    /// Unified protection gate: match shields / warp **and** sim invulnerability
    /// (Iron Curtain, Force Shield, crate invuln, chrono hold).
    pub(super) fn allows_damage(&self, battle: &Battle, id: u32) -> bool {
        let tick = battle.tick_count();
        self.allows_hit(id, tick) && !battle.status_invulnerable(id)
    }

    pub(super) fn set_warped(&mut self, id: u32, until: u32) {
        if let Some(w) = self.warped.iter_mut().find(|w| w.id == id) {
            w.until = until;
            return;
        }
        if self.warped.len() >= MAX_SHIELDS {
            self.warped.swap_remove(0);
        }
        self.warped.push(WarpHold { id, until });
    }

    pub(super) fn clear_warped(&mut self, id: u32) {
        self.warped.retain(|w| w.id != id);
    }

    pub(super) fn set_shield(
        &mut self,
        id: u32,
        duration: u32,
        tick: u32,
        kind: ShieldKind,
    ) {
        if duration == 0 {
            return;
        }
        let until = tick.saturating_add(duration);
        if let Some(s) = self.shields.iter_mut().find(|s| s.id == id) {
            // Longer remaining wins; same-kind refresh extends.
            if until > s.until {
                s.until = until;
                s.kind = kind;
            }
            return;
        }
        if self.shields.len() >= MAX_SHIELDS {
            // Drop earliest expiry.
            if let Some((i, _)) = self
                .shields
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.until)
            {
                self.shields.swap_remove(i);
            }
        }
        self.shields.push(Shield { id, until, kind });
    }

    pub(super) fn clear_shield(&mut self, id: u32) {
        self.shields.retain(|s| s.id != id);
    }

    pub(super) fn push_reveal(&mut self, x: i32, y: i32, radius: i32) {
        self.reveals.push(SightEffect::Reveal { x, y, radius });
    }

    /// Drain queued shroud pulses for the session vision path.
    /// Apply after `support.tick` via `VisionState::apply_effect`.
    pub(super) fn drain_sight(&mut self) -> Vec<SightEffect> {
        core::mem::take(&mut self.reveals)
    }

    pub(super) fn dominator_busy(&self) -> bool {
        self.dominator_busy
    }

    /// Presentation sky override. Dominator outranks a manifesting storm.
    pub(super) fn sky_overlay(&self) -> SkyOverlay {
        let mut storm = false;
        let mut dominator = None;
        for effect in &self.active {
            match effect {
                Active::Storm(s) if s.visible() => storm = true,
                Active::Dominator(d) => {
                    let (ambient, fading) = d.sky_light();
                    dominator = Some(SkyOverlay::Dominator { ambient, fading });
                }
                _ => {}
            }
        }
        if let Some(dom) = dominator {
            return dom;
        }
        if storm {
            SkyOverlay::Storm
        } else {
            SkyOverlay::None
        }
    }

    pub(super) fn storm_owner(&self) -> Option<u8> {
        self.storm_owner
    }

    pub(super) fn set_storm_owner(&mut self, side: Option<u8>) {
        self.storm_owner = side;
    }

    pub(super) fn set_dominator_busy(&mut self, busy: bool) {
        self.dominator_busy = busy;
    }

    pub(super) fn can_add(&self) -> bool {
        self.active.len() < MAX_EFFECTS
    }

    pub(super) fn add_chrono(&mut self, effect: ChronoEffect) {
        if self.can_add() {
            self.active.push(Active::Chrono(effect));
        }
    }

    pub(super) fn add_storm(&mut self, effect: LightningEffect, owner_side: u8) {
        if self.can_add() {
            self.storm_owner = Some(owner_side);
            self.active.push(Active::Storm(effect));
        }
    }

    pub(super) fn add_nuke(&mut self, effect: NukeEffect) {
        if self.can_add() {
            self.active.push(Active::Nuke(effect));
        }
    }

    pub(super) fn add_iron(&mut self, effect: IronCurtainEffect) {
        if self.can_add() {
            self.active.push(Active::Iron(effect));
        }
    }

    pub(super) fn add_force_shield(&mut self, effect: ForceShieldEffect) {
        if self.can_add() {
            self.active.push(Active::Shield(effect));
        }
    }

    pub(super) fn add_dominator(&mut self, effect: PsychicDominatorEffect) {
        if self.can_add() {
            self.dominator_busy = true;
            self.active.push(Active::Dominator(effect));
        }
    }

    pub(super) fn add_mutate(&mut self, effect: GeneticEffect) {
        if self.can_add() {
            self.active.push(Active::Mutate(effect));
        }
    }

    pub(super) fn add_reveal(&mut self, effect: PsychicRevealEffect) {
        if self.can_add() {
            self.active.push(Active::Reveal(effect));
        }
    }

    pub(super) fn add_spy(&mut self, effect: SpyPlaneEffect) {
        if self.can_add() {
            self.active.push(Active::Spy(effect));
        }
    }

    /// Advance shields and every running effect. Paradrop flights stay in `flights`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        globals: &PowerGlobals,
        nuke_silos: &HashMap<String, bool>,
        missile_spawn: &HashMap<String, bool>,
    ) {
        let tick = battle.tick_count();
        self.shields.retain(|s| tick < s.until);
        self.warped.retain(|w| tick < w.until);

        let mut pending = core::mem::take(&mut self.active);
        let mut keep = Vec::with_capacity(pending.len());
        let mut still_dominator = false;
        let mut still_storm = false;
        let mut storm_side = self.storm_owner;

        for effect in pending.drain(..) {
            let done = match effect {
                Active::Chrono(mut e) => {
                    let finished = e.tick(battle, rules, meta, globals, self, missile_spawn);
                    if finished {
                        true
                    } else {
                        keep.push(Active::Chrono(e));
                        false
                    }
                }
                Active::Storm(mut e) => {
                    let finished = e.tick(battle, rules, globals, self);
                    if finished {
                        battle.detection_set_storm(e.side, false);
                        true
                    } else {
                        still_storm = true;
                        storm_side = Some(e.side);
                        keep.push(Active::Storm(e));
                        false
                    }
                }
                Active::Nuke(mut e) => {
                    let finished = e.tick(battle, rules, meta, globals, nuke_silos, self);
                    if finished {
                        true
                    } else {
                        keep.push(Active::Nuke(e));
                        false
                    }
                }
                Active::Iron(e) => {
                    e.run(battle, rules, meta, globals, missile_spawn, self);
                    true
                }
                Active::Shield(e) => {
                    e.run(battle, rules, meta, globals, self);
                    true
                }
                Active::Dominator(mut e) => {
                    let finished = e.tick(battle, rules, meta, globals, self);
                    if finished {
                        true
                    } else {
                        still_dominator = true;
                        keep.push(Active::Dominator(e));
                        false
                    }
                }
                Active::Mutate(e) => {
                    e.run(battle, rules, meta, next_id, globals, self);
                    true
                }
                Active::Reveal(e) => {
                    e.run(globals, self);
                    true
                }
                Active::Spy(mut e) => {
                    let finished =
                        e.tick(battle, rules, meta, next_id, globals, self);
                    if finished {
                        true
                    } else {
                        keep.push(Active::Spy(e));
                        false
                    }
                }
            };
            let _ = done;
            let _ = next_id;
        }

        self.active = keep;
        self.dominator_busy = still_dominator;
        self.storm_owner = if still_storm { storm_side } else { None };
    }

    pub(super) fn scratch(&mut self) -> &mut Vec<u32> {
        &mut self.scratch
    }

    pub(super) fn views(&self) -> Option<Box<[EffectView]>> {
        if self.active.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(self.active.len());
        for e in &self.active {
            let (kind, x, y, side) = match e {
                Active::Chrono(c) => ("chrono", c.x, c.y, c.side),
                Active::Storm(s) => ("storm", s.x, s.y, s.side),
                Active::Nuke(n) => ("nuke", n.x, n.y, n.side),
                Active::Iron(i) => ("iron", i.x, i.y, i.side),
                Active::Shield(s) => ("shield", s.x, s.y, s.side),
                Active::Dominator(d) => ("dominator", d.x, d.y, d.side),
                Active::Mutate(m) => ("mutate", m.x, m.y, m.side),
                Active::Reveal(r) => ("reveal", r.x, r.y, r.side),
                Active::Spy(s) => ("spyplane", s.x, s.y, s.side),
            };
            out.push(EffectView { kind, x, y, side });
        }
        Some(out.into_boxed_slice())
    }
}

#[cfg(test)]
mod sky_tests {
    use super::*;
    use super::super::weather::{LightningEffect, WeatherGlobals};
    use crate::rules::Rules;
    use rera21_sim::battle::Battle;
    use std::collections::BTreeMap;

    #[test]
    fn dominator_outranks_manifesting_storm() {
        let weather = WeatherGlobals::parse(Some(0), Some(40), None, None, None, None, None, "");
        let mut powers = Powers::default();
        powers.add_storm(LightningEffect::new(1, 3, 3, &weather), 1);
        let blocked = vec![false; 16];
        let mut battle = Battle::new(4, 4, vec![], blocked);
        let rules = Rules::new(&BTreeMap::new());
        let mut globals = PowerGlobals::default();
        globals.weather = weather;
        let mut meta = HashMap::new();
        let mut next_id = 10u32;
        // First tick: deferment 0 → manifest.
        powers.tick(
            &mut battle,
            &rules,
            &mut meta,
            &mut next_id,
            &globals,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert!(matches!(powers.sky_overlay(), SkyOverlay::Storm));
        powers.add_dominator(PsychicDominatorEffect::new(0, 1, 1));
        assert!(matches!(
            powers.sky_overlay(),
            SkyOverlay::Dominator { fading: false, .. }
        ));
    }
}

/// Iron Curtain / Genetic 3×3 launch order (baseline SuperClass::Launch).
pub(super) const CELL_3X3: [(i32, i32); 9] = [
    (0, 0),
    (1, 0),
    (1, -1),
    (0, -1),
    (-1, -1),
    (-1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

/// PsyDom::MindControlArea band → cumulative cell count (bands 0..=10).
pub(super) const CAPTURE_BAND_COUNTS: [usize; 11] =
    [1, 9, 21, 37, 61, 89, 121, 161, 205, 253, 309];

/// Native cell-spread offsets (first 309 entries; band 10).
pub(super) static NATIVE_SPREAD: [(i32, i32); 309] = include_spread();

const fn include_spread() -> [(i32, i32); 309] {
    // Compact embedding of baseline NativeCellSpread[0..309].
    [
        (0, 0),
        (1, -1),
        (0, -1),
        (-1, -1),
        (-1, 0),
        (1, 0),
        (-1, 1),
        (0, 1),
        (1, 1),
        (-1, -2),
        (0, -2),
        (1, -2),
        (-2, -1),
        (2, -1),
        (-2, 0),
        (2, 0),
        (-2, 1),
        (2, 1),
        (-1, 2),
        (0, 2),
        (1, 2),
        (-1, -3),
        (0, -3),
        (1, -3),
        (-2, -2),
        (2, -2),
        (-3, -1),
        (3, -1),
        (-3, 0),
        (3, 0),
        (-3, 1),
        (3, 1),
        (-2, 2),
        (2, 2),
        (-1, 3),
        (0, 3),
        (1, 3),
        (-1, -4),
        (0, -4),
        (1, -4),
        (-3, -3),
        (-2, -3),
        (2, -3),
        (3, -3),
        (-3, -2),
        (3, -2),
        (-4, -1),
        (4, -1),
        (-4, 0),
        (4, 0),
        (-4, 1),
        (4, 1),
        (-3, 2),
        (3, 2),
        (-3, 3),
        (-2, 3),
        (2, 3),
        (3, 3),
        (-1, 4),
        (0, 4),
        (1, 4),
        (-1, -5),
        (0, -5),
        (1, -5),
        (-3, -4),
        (-2, -4),
        (2, -4),
        (3, -4),
        (-4, -3),
        (4, -3),
        (-4, -2),
        (4, -2),
        (-5, -1),
        (5, -1),
        (-5, 0),
        (5, 0),
        (-5, 1),
        (5, 1),
        (-4, 2),
        (4, 2),
        (-4, 3),
        (4, 3),
        (-3, 4),
        (-2, 4),
        (2, 4),
        (3, 4),
        (-1, 5),
        (0, 5),
        (1, 5),
        (-1, -6),
        (0, -6),
        (1, -6),
        (-3, -5),
        (-2, -5),
        (2, -5),
        (3, -5),
        (-4, -4),
        (4, -4),
        (-5, -3),
        (5, -3),
        (-5, -2),
        (5, -2),
        (-6, -1),
        (6, -1),
        (-6, 0),
        (6, 0),
        (-6, 1),
        (6, 1),
        (-5, 2),
        (5, 2),
        (-5, 3),
        (5, 3),
        (-4, 4),
        (4, 4),
        (-3, 5),
        (-2, 5),
        (2, 5),
        (3, 5),
        (-1, 6),
        (0, 6),
        (1, 6),
        (-1, -7),
        (0, -7),
        (1, -7),
        (-3, -6),
        (-2, -6),
        (2, -6),
        (3, -6),
        (-5, -5),
        (-4, -5),
        (4, -5),
        (5, -5),
        (-5, -4),
        (5, -4),
        (-6, -3),
        (6, -3),
        (-6, -2),
        (6, -2),
        (-7, -1),
        (7, -1),
        (-7, 0),
        (7, 0),
        (-7, 1),
        (7, 1),
        (-6, 2),
        (6, 2),
        (-6, 3),
        (6, 3),
        (-5, 4),
        (5, 4),
        (-5, 5),
        (-4, 5),
        (4, 5),
        (5, 5),
        (-3, 6),
        (-2, 6),
        (2, 6),
        (3, 6),
        (-1, 7),
        (0, 7),
        (1, 7),
        (-1, -8),
        (0, -8),
        (1, -8),
        (-3, -7),
        (-2, -7),
        (2, -7),
        (3, -7),
        (-5, -6),
        (-4, -6),
        (4, -6),
        (5, -6),
        (-6, -5),
        (6, -5),
        (-6, -4),
        (6, -4),
        (-7, -3),
        (7, -3),
        (-7, -2),
        (7, -2),
        (-8, -1),
        (8, -1),
        (-8, 0),
        (8, 0),
        (-8, 1),
        (8, 1),
        (-7, 2),
        (7, 2),
        (-7, 3),
        (7, 3),
        (-6, 4),
        (6, 4),
        (-6, 5),
        (6, 5),
        (-5, 6),
        (-4, 6),
        (4, 6),
        (5, 6),
        (-3, 7),
        (-2, 7),
        (2, 7),
        (3, 7),
        (-1, 8),
        (0, 8),
        (1, 8),
        (-1, -9),
        (0, -9),
        (1, -9),
        (-3, -8),
        (-2, -8),
        (2, -8),
        (3, -8),
        (-5, -7),
        (-4, -7),
        (4, -7),
        (5, -7),
        (-6, -6),
        (6, -6),
        (-7, -5),
        (7, -5),
        (-7, -4),
        (7, -4),
        (-8, -3),
        (8, -3),
        (-8, -2),
        (8, -2),
        (-9, -1),
        (9, -1),
        (-9, 0),
        (9, 0),
        (-9, 1),
        (9, 1),
        (-8, 2),
        (8, 2),
        (-8, 3),
        (8, 3),
        (-7, 4),
        (7, 4),
        (-7, 5),
        (7, 5),
        (-6, 6),
        (6, 6),
        (-5, 7),
        (-4, 7),
        (4, 7),
        (5, 7),
        (-3, 8),
        (-2, 8),
        (2, 8),
        (3, 8),
        (-1, 9),
        (0, 9),
        (1, 9),
        (-1, -10),
        (0, -10),
        (1, -10),
        (-3, -9),
        (-2, -9),
        (2, -9),
        (3, -9),
        (-5, -8),
        (-4, -8),
        (4, -8),
        (5, -8),
        (-7, -7),
        (-6, -7),
        (6, -7),
        (7, -7),
        (-7, -6),
        (7, -6),
        (-8, -5),
        (8, -5),
        (-8, -4),
        (8, -4),
        (-9, -3),
        (9, -3),
        (-9, -2),
        (9, -2),
        (-10, -1),
        (10, -1),
        (-10, 0),
        (10, 0),
        (-10, 1),
        (10, 1),
        (-9, 2),
        (9, 2),
        (-9, 3),
        (9, 3),
        (-8, 4),
        (8, 4),
        (-8, 5),
        (8, 5),
        (-7, 6),
        (7, 6),
        (-7, 7),
        (-6, 7),
        (6, 7),
        (7, 7),
        (-5, 8),
        (-4, 8),
        (4, 8),
        (5, 8),
        (-3, 9),
        (-2, 9),
        (2, 9),
        (3, 9),
        (-1, 10),
        (0, 10),
        (1, 10),
    ]
}
