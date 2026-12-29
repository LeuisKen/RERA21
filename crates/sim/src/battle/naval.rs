//! Land / naval weapon-slot gates and dynamic submerge (潜航) for [`Battle`].
//! Parent owns `Agent::naval`, `Battle::configure_naval`, and the engage-time selector.
//! Submersible type and current dive state serve separate targeting gates.

use super::{Battle, Order};

/// Per-unit land / naval targeting facts, attacker rules, dive, and craft overlay.
/// Default (all zero / false) matches rules defaults: land OK, underwater-never,
/// no dynamic dive, no craft ammo / crash / missile staging.
/// Non-exhaustive so match parsers must use `..NavalProfile::default()`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NavalProfile {
    /// LandTargeting: 0 OK, 1 ban, 2 secondary only.
    pub land: u8,
    /// NavalTargeting: 0..=7 (see sea slot rules).
    pub sea: u8,
    /// Type property used by dedicated anti-submarine weapons even when
    /// damage or a firing order has temporarily exposed the target.
    pub underwater_type: bool,
    /// Current state, used by visibility and weapons restricted to surfaced units.
    pub underwater: bool,
    pub organic: bool,
    /// Resolved from the hull type, independent of the current dive phase.
    pub sinks_on_water: bool,
    pub unnatural: bool,
    pub naval: bool,
    /// SpeedType = Float (water building / floater).
    pub floats: bool,
    /// Movement wake period in simulation steps. Zero for submerged types.
    pub wake_period: u8,
    /// Per-tick throttle profile. Water drives and ground recall miners
    /// share the speed controller, independently of naval targeting.
    pub ship: Option<super::ShipRules>,
    /// Attacker is a spawned craft.
    pub spawned: bool,
    /// Attacker had secondary promoted into the primary slot (no real secondary).
    pub promoted: bool,

    // --- Dynamic dive (潜航). `cloaking_speed == 0` → static `underwater` only. ---
    /// CloakingSpeed; 0 disables dynamic dive.
    pub cloaking_speed: u8,
    /// CloakingStages; 0 with speed>0 uses 9.
    pub cloaking_stages: u8,
    /// Ticks before auto re-submerge after surface / fire.
    pub cloak_delay: u16,
    /// Re-submerge countdown while surfaced.
    pub dive_cd: u16,
    /// Surfacing transition ticks (fire blocked while > 0).
    pub surfacing: u16,
    /// Remaining ticks of the dive. A partially faded hull is still targetable.
    pub diving: u16,
    /// bit0 = surfaced_for_weapon (hold surface until weapons rearm).
    pub dive_bits: u8,

    // --- Sortie / missile craft overlay (see sorties::flight / missile). ---
    pub ammo: u16,
    pub ammo_max: u16,
    pub crashable: bool,
    pub crash_left: u16,
    pub missile_spawn: bool,
    /// One-based handle to an active rocket controller. Other craft have no handle.
    pub(super) rocket_key: u32,
    pub missile_stage: u8,
    pub missile_left: u16,
    /// Stashed tilt frames for the active missile launch.
    pub missile_tilt: u16,
    /// Stashed raise frames for cruise missile launches.
    pub missile_raise: u16,
}

const DIVE_SURFACED_FOR_WEAPON: u8 = 1;

/// Preferred weapon slot after land / naval gates (before verses / AA filters).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WeaponSlotPref {
    /// Primary if it can hit, else secondary (legacy AA / dual path).
    Any,
    Primary,
    Secondary,
    Forbid,
}

/// LandTargeting → slot preference.
pub(super) fn land_slot(land: u8) -> WeaponSlotPref {
    match land {
        1 => WeaponSlotPref::Forbid,
        2 => WeaponSlotPref::Secondary,
        _ => WeaponSlotPref::Any,
    }
}

/// NavalTargeting → slot preference for a water-zone target.
pub(super) fn sea_slot(
    attacker: &NavalProfile,
    target: &NavalProfile,
    target_is_building: bool,
) -> WeaponSlotPref {
    match attacker.sea {
        0 => {
            // UnderwaterNever: ban submerged; surface water OK with either gun.
            if target.underwater {
                WeaponSlotPref::Forbid
            } else {
                WeaponSlotPref::Any
            }
        }
        1 => {
            // UnderwaterSecondary selects by hull type, including during exposure.
            if target.underwater_type {
                WeaponSlotPref::Secondary
            } else {
                WeaponSlotPref::Primary
            }
        }
        2 => {
            // UnderwaterOnly designates the primary for a submersible type.
            if target.underwater_type {
                WeaponSlotPref::Primary
            } else {
                WeaponSlotPref::Forbid
            }
        }
        3 => {
            // OrganicSecondary: organic / unnatural → secondary, else primary.
            if target.organic || target.unnatural {
                WeaponSlotPref::Secondary
            } else {
                WeaponSlotPref::Primary
            }
        }
        4 => {
            // SealSpecial: naval non-organic building or Float → secondary.
            if target.naval && !target.organic && (target_is_building || target.floats) {
                WeaponSlotPref::Secondary
            } else {
                WeaponSlotPref::Primary
            }
        }
        5 => WeaponSlotPref::Any,
        6 => WeaponSlotPref::Forbid,
        7 => WeaponSlotPref::Primary,
        _ => WeaponSlotPref::Any,
    }
}

impl NavalProfile {
    /// Dynamic dive enabled when cloaking speed is bound.
    pub fn dive_enabled(&self) -> bool {
        self.cloaking_speed > 0
    }

    pub(super) fn reset_dive(&mut self) {
        self.underwater = false;
        self.diving = 0;
        self.surfacing = 0;
        self.dive_cd = 0;
        self.dive_bits &= !DIVE_SURFACED_FOR_WEAPON;
    }

    fn stages(&self) -> u8 {
        if self.cloaking_stages == 0 {
            9
        } else {
            self.cloaking_stages
        }
    }

    /// The first stage at or beyond half opacity ends the dive. The full
    /// reverse sequence is still used when rising to fire.
    fn diving_ticks(&self) -> u16 {
        u16::from(self.cloaking_speed) * u16::from(self.stages().div_ceil(2))
    }

    fn surfacing_ticks(&self) -> u16 {
        let speed = u16::from(self.cloaking_speed.max(1));
        let stages = u16::from(self.stages().saturating_sub(1));
        speed.saturating_mul(stages).max(1)
    }
}

impl Battle {
    /// Enable dynamic dive on a living unit. `cloak_delay` is already in ticks.
    /// `stages == 0` → 9. Does not force an immediate submerge.
    pub fn configure_dive(
        &mut self,
        id: u32,
        cloaking_speed: u8,
        stages: u8,
        cloak_delay: u16,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let n = &mut self.agents[i].naval;
        n.diving = 0;
        n.underwater_type |= cloaking_speed != 0;
        n.cloaking_speed = cloaking_speed;
        n.cloaking_stages = stages;
        n.cloak_delay = cloak_delay;
        if cloaking_speed == 0 {
            n.dive_cd = 0;
            n.surfacing = 0;
            n.dive_bits = 0;
        }
        true
    }

    /// Whether the unit is currently submerged (targeting gate).
    pub fn is_submerged(&self, id: u32) -> bool {
        self.index_of(id)
            .is_some_and(|i| self.agents[i].naval.underwater)
    }

    /// Used for sound edges. Once a transition starts the next draw and
    /// the mixer must agree about its direction.
    pub fn diving(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|i| {
            let n = &self.agents[i].naval;
            n.underwater || n.diving > 0
        })
    }

    /// Submerged hulls fade back in over the authored surface transition.
    pub fn underwater_opacity(&self, id: u32) -> u8 {
        let Some(i) = self.index_of(id) else {
            return 255;
        };
        self.underwater_opacity_at(i)
    }

    /// Visibility is decided before drawing. A visible cloaked body still
    /// blends with its background, even after it changes owners.
    pub fn mobile_opacity(&self, id: u32) -> u8 {
        let Some(i) = self.index_of(id) else {
            return 255;
        };
        if self
            .abilities
            .rows
            .get(i)
            .is_some_and(|r| r.cloak.active && !r.cloak.needs_submerge)
        {
            return 128;
        }
        self.underwater_opacity_at(i)
    }

    fn underwater_opacity_at(&self, i: usize) -> u8 {
        let n = &self.agents[i].naval;
        if n.underwater {
            return 128;
        }
        if n.surfacing == 0 && n.diving == 0 {
            return 255;
        }
        let step = u16::from(n.cloaking_speed.max(1));
        if n.diving != 0 {
            // The first frame arms the clock. A new stage is visible on
            // the following draw, in the same phase as the cloak gate.
            let elapsed = n.diving_ticks().saturating_sub(n.diving);
            let stage = elapsed.saturating_sub(1) / step;
            return match (stage * 4).div_ceil(u16::from(n.stages())) {
                0 => 255,
                1 => 192,
                _ => 128,
            };
        }
        let ticks = n.surfacing_ticks();
        let stage = n.surfacing.div_ceil(step).min(ticks / step);
        255 - (127 * u32::from(stage) / u32::from((ticks / step).max(1))) as u8
    }

    /// Type and timing data survive loss of the ability. A promotion can
    /// restore it without replacing the hull's targeting or movement profile.
    fn dive_permitted(&self, i: usize) -> bool {
        let cloak = self.abilities.rows[i].cloak;
        !cloak.needs_submerge || cloak.enabled
    }

    /// Force surface: clear underwater, optional cloak re-submerge delay.
    pub fn emerge(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let can_dive = self.dive_permitted(i);
        let n = &mut self.agents[i].naval;
        if !n.underwater && n.surfacing == 0 && !n.dive_enabled() {
            return true;
        }
        n.reset_dive();
        if n.dive_enabled() && can_dive {
            n.dive_cd = n.cloak_delay;
            self.abilities_uncloak(id);
        }
        true
    }

    /// Fire gate for dynamic dive: start surfacing when submerged; block while
    /// `surfacing > 0`. Returns `true` when this fire attempt must be consumed
    /// (still cloaked / surfacing). Non-dive units always return `false`.
    pub fn prepare_dive_fire(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if !self.agents[i].naval.dive_enabled() || !self.dive_permitted(i) {
            return false;
        }
        let n = &mut self.agents[i].naval;
        if n.surfacing > 0 {
            return true;
        }
        if !n.underwater && n.diving == 0 {
            n.dive_bits |= DIVE_SURFACED_FOR_WEAPON;
            return false;
        }
        n.diving = 0;
        n.dive_bits |= DIVE_SURFACED_FOR_WEAPON;
        n.surfacing = n.surfacing_ticks();
        n.underwater = false;
        n.dive_cd = n.cloak_delay;
        self.abilities_uncloak(id);
        true
    }

    /// Advance dive clocks: surfacing countdown, re-submerge when idle / ready.
    /// Fast path when no unit has dynamic dive enabled.
    pub(super) fn tick_dives(&mut self) {
        let mut any = false;
        for a in &self.agents {
            if a.naval.dive_enabled() {
                any = true;
                break;
            }
        }
        if !any {
            return;
        }

        // Read one id at a time. Surfacing never mutates the wound log.
        for i in 0..self.combat_wounds().len() {
            let id = self.combat_wounds()[i].0;
            let _ = self.emerge(id);
        }

        for i in 0..self.units.len() {
            if self.units[i].hp <= 0 {
                continue;
            }
            if !self.agents[i].naval.dive_enabled() || !self.dive_permitted(i) {
                continue;
            }
            // A carrier missile or crashing aircraft cannot enter the water.
            if self.agents[i].naval.crash_left > 0 || self.agents[i].naval.missile_spawn {
                continue;
            }

            // A hidden attacker is outside the world. Its dive clock restarts
            // on re-entry and cannot conceal a disabled swimmer.
            if self.units[i].in_parasite_limbo() || self.tick < self.agents[i].disabled_until {
                continue;
            }
            if self.agents[i].naval.surfacing > 0 {
                self.agents[i].naval.surfacing -= 1;
                continue;
            }

            if self.agents[i].naval.underwater {
                continue;
            }
            if self.agents[i].naval.diving > 0 {
                let n = &mut self.agents[i].naval;
                n.diving -= 1;
                n.underwater = n.diving == 0;
                // Navigation changes on the final dive step, before the
                // visibility pass publishes concealment on the next step.
                if n.underwater {
                    let cloak = self.abilities.rows[i].cloak;
                    if cloak.enabled && cloak.needs_submerge && !cloak.active && cloak.cooldown <= 1
                    {
                        self.scatter_after_cloak(i);
                    }
                }
                continue;
            }

            // Surface dwell: countdown cloak delay. When the last tick elapses,
            // fall through so re-submerge can run on the same clock (baseline
            // SubmergibleTrait: decrement then test `> 0` before returning).
            let cd = self.agents[i].naval.dive_cd;
            if cd > 0 {
                self.agents[i].naval.dive_cd = cd - 1;
                if self.agents[i].naval.dive_cd > 0 {
                    continue;
                }
            }

            // Do not cloak while moving.
            if matches!(self.agents[i].order, Order::Move { .. }) {
                continue;
            }
            if self.agents[i].move_cooldown > 0 || !self.can_start_cloak(i) {
                continue;
            }

            let n = &mut self.agents[i].naval;
            n.dive_bits &= !DIVE_SURFACED_FOR_WEAPON;
            n.diving = n.diving_ticks();
        }
    }
}

#[cfg(test)]
mod tests;
