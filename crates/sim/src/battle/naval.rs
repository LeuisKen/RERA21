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
mod tests {
    use super::super::{
        Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_AMPHIBIOUS, MOBILITY_FLY,
        MOBILITY_WATER, SIDE_ENEMY, SIDE_PLAYER, TARGETS_AIR, TARGETS_GROUND, Unit, UnitSpec,
        WeaponSpec, select_weapon,
    };
    use super::{NavalProfile, WeaponSlotPref, land_slot, sea_slot};
    use alloc::vec;

    fn dual() -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 10 * 256,
            damage: 10,
            rof: 5,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_GROUND,
                range_256: 10 * 256,
                damage: 55,
                rof: 9,
                verses: [1000; 11],
            }),
        }
    }

    fn hybrid_aa() -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 2 * 256,
            damage: 10,
            rof: 5,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_AIR,
                range_256: 6 * 256,
                damage: 40,
                rof: 8,
                verses: [1000; 11],
            }),
        }
    }

    fn bare() -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            kind,
            x,
            y,
            hp: 100,
        }
    }

    fn open(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn water_row(w: i32, h: i32, y: i32) -> alloc::vec::Vec<bool> {
        let mut m = open(w, h);
        for x in 0..w {
            m[(y * w + x) as usize] = true;
        }
        m
    }

    fn slot_damage(b: &Battle, ai: usize, ti: usize) -> Option<(u8, i32)> {
        b.select_engage_weapon(ai, ti).map(|(s, w)| (s, w.damage))
    }

    #[test]
    fn land_and_sea_pref_tables() {
        assert_eq!(land_slot(0), WeaponSlotPref::Any);
        assert_eq!(land_slot(1), WeaponSlotPref::Forbid);
        assert_eq!(land_slot(2), WeaponSlotPref::Secondary);
        let atk = NavalProfile::default();
        let mut tgt = NavalProfile::default();
        assert_eq!(sea_slot(&atk, &tgt, false), WeaponSlotPref::Any);
        tgt.underwater_type = true;
        tgt.underwater = true;
        assert_eq!(sea_slot(&atk, &tgt, false), WeaponSlotPref::Forbid);
        let mut a1 = NavalProfile {
            sea: 1,
            ..NavalProfile::default()
        };
        assert_eq!(sea_slot(&a1, &tgt, false), WeaponSlotPref::Secondary);
        a1.spawned = true;
        assert_eq!(sea_slot(&a1, &tgt, false), WeaponSlotPref::Secondary);
        assert_eq!(
            sea_slot(
                &NavalProfile {
                    sea: 2,
                    ..NavalProfile::default()
                },
                &NavalProfile::default(),
                false
            ),
            WeaponSlotPref::Forbid
        );
        assert_eq!(
            sea_slot(
                &NavalProfile {
                    sea: 2,
                    ..NavalProfile::default()
                },
                &tgt,
                false
            ),
            WeaponSlotPref::Primary
        );
        let org = NavalProfile {
            organic: true,
            ..NavalProfile::default()
        };
        assert_eq!(
            sea_slot(
                &NavalProfile {
                    sea: 3,
                    ..NavalProfile::default()
                },
                &org,
                false
            ),
            WeaponSlotPref::Secondary
        );
        let float_b = NavalProfile {
            naval: true,
            floats: true,
            ..NavalProfile::default()
        };
        assert_eq!(
            sea_slot(
                &NavalProfile {
                    sea: 4,
                    ..NavalProfile::default()
                },
                &float_b,
                true
            ),
            WeaponSlotPref::Secondary
        );
        assert_eq!(
            sea_slot(
                &NavalProfile {
                    sea: 5,
                    ..NavalProfile::default()
                },
                &tgt,
                false
            ),
            WeaponSlotPref::Any
        );
        assert_eq!(
            sea_slot(
                &NavalProfile {
                    sea: 6,
                    ..NavalProfile::default()
                },
                &NavalProfile::default(),
                false
            ),
            WeaponSlotPref::Forbid
        );
        assert_eq!(
            sea_slot(
                &NavalProfile {
                    sea: 7,
                    ..NavalProfile::default()
                },
                &tgt,
                false
            ),
            WeaponSlotPref::Primary
        );
    }

    #[test]
    fn all_land_and_naval_routes_pick_expected_slots() {
        let w = 8;
        let h = 4;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0), // shooter
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),  // land grunt
                u(3, SIDE_ENEMY, KIND_TANK, 5, 2),      // ship
                u(4, SIDE_ENEMY, KIND_TANK, 6, 2),      // sub
                u(5, SIDE_ENEMY, KIND_TANK, 7, 2),      // organic ship
                u(6, SIDE_ENEMY, KIND_BASE, 4, 2),      // float building
                u(7, SIDE_ENEMY, KIND_INFANTRY, 2, 2),  // amphib on water
            ],
            open(w, h),
        );
        b.set_surfaces(water_row(w, h, 2), open(w, h));
        assert!(b.set_mobility(3, MOBILITY_WATER));
        assert!(b.set_mobility(4, MOBILITY_WATER));
        assert!(b.set_mobility(5, MOBILITY_WATER));
        assert!(b.set_mobility(7, MOBILITY_AMPHIBIOUS));

        assert!(b.configure(1, dual()));
        for id in [2u32, 3, 4, 5, 6, 7] {
            assert!(b.configure(id, bare()));
        }
        assert!(b.configure_naval(
            3,
            NavalProfile {
                naval: true,
                ..NavalProfile::default()
            },
        ));
        assert!(b.configure_naval(
            4,
            NavalProfile {
                naval: true,
                underwater: true,
                ..NavalProfile::default()
            },
        ));
        assert!(b.configure_naval(
            5,
            NavalProfile {
                naval: true,
                organic: true,
                ..NavalProfile::default()
            },
        ));
        assert!(b.configure_naval(
            6,
            NavalProfile {
                naval: true,
                floats: true,
                ..NavalProfile::default()
            },
        ));

        let ai = b.index_of(1).unwrap();
        let land = b.index_of(2).unwrap();
        let ship = b.index_of(3).unwrap();
        let sub = b.index_of(4).unwrap();
        let org = b.index_of(5).unwrap();
        let float_b = b.index_of(6).unwrap();
        let amph = b.index_of(7).unwrap();

        // Land 0 → primary; land 1 ban; land 2 → secondary.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 5,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, land), Some((0, 10)));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 1,
                sea: 5,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, land), None);
        assert!(!b.can_engage_target(ai, land));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 2,
                sea: 5,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, land), Some((1, 55)));

        // Sea 0: surface OK primary; sub banned.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 0,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, ship), Some((0, 10)));
        assert_eq!(slot_damage(&b, ai, sub), None);

        // Sea 1 selects the secondary for a submersible regardless of who fired.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 1,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, ship), Some((0, 10)));
        assert_eq!(slot_damage(&b, ai, sub), Some((1, 55)));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 1,
                spawned: true,
                ..NavalProfile::default()
            },
        ));
        assert_eq!(slot_damage(&b, ai, sub), Some((1, 55)));

        // Sea 2 restricts the primary to a submersible type.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 2,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, ship), None);
        assert_eq!(slot_damage(&b, ai, sub), Some((0, 10)));

        // Sea 3: organic → secondary; plain ship → primary.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 3,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, org), Some((1, 55)));
        assert_eq!(slot_damage(&b, ai, ship), Some((0, 10)));

        // Sea 4: float building → secondary; ship → primary.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 4,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, float_b), Some((1, 55)));
        assert_eq!(slot_damage(&b, ai, ship), Some((0, 10)));

        // Sea 5: any water, including amphib on water cell.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 5,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, amph), Some((0, 10)));
        assert_eq!(slot_damage(&b, ai, sub), Some((0, 10)));

        // Sea 6: all water taboo (land still OK).
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 6,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, ship), None);
        assert_eq!(slot_damage(&b, ai, sub), None);
        assert_eq!(slot_damage(&b, ai, land), Some((0, 10)));

        // Sea 7: primary only even vs sub.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 7,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, sub), Some((0, 10)));

        // Unnatural also takes sea-3 secondary.
        assert!(b.configure_naval(
            3,
            NavalProfile {
                naval: true,
                unnatural: true,
                ..NavalProfile::default()
            },
        ));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 3,
                ..NavalProfile::default()
            }
        ));
        assert_eq!(slot_damage(&b, ai, ship), Some((1, 55)));
    }

    #[test]
    fn air_ignores_naval_ban_and_keeps_aa_secondary() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
            ],
            open(8, 1),
        );
        assert!(b.configure(1, hybrid_aa()));
        assert!(b.configure(2, bare()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        // NavalNone would ban water, but air must still use AA secondary.
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 6,
                ..NavalProfile::default()
            }
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert_eq!(slot_damage(&b, ai, ti), Some((1, 40)));
        assert!(b.can_engage_target(ai, ti));
        assert!(b.in_attack_range(ai, ti, 4));
        assert_eq!(b.hit_damage(ai, ti), 40);
    }

    #[test]
    fn default_profile_keeps_legacy_select_weapon_path() {
        let spec = dual();
        let legacy = select_weapon(&spec, false, 0).unwrap();
        assert_eq!(legacy.damage, 10);
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open(4, 1),
        );
        assert!(b.configure(1, dual()));
        assert!(b.configure(2, bare()));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        // No configure_naval → Default land=0 / sea=0 on land target → primary.
        assert_eq!(slot_damage(&b, ai, ti), Some((0, 10)));
        assert_eq!(b.hit_damage(ai, ti), 10);
    }

    #[test]
    fn promoted_secondary_only_uses_primary_slot() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open(4, 1),
        );
        // Promoted: only one gun in the primary slot.
        let promoted = UnitSpec {
            secondary: None,
            damage: 55,
            ..dual()
        };
        assert!(b.configure(1, promoted));
        assert!(b.configure(2, bare()));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 2,
                sea: 5,
                promoted: true,
                ..NavalProfile::default()
            },
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert_eq!(slot_damage(&b, ai, ti), Some((0, 55)));
    }

    #[test]
    fn range_and_auto_acquire_respect_naval_ban() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            ],
            open(8, 1),
        );
        assert!(b.configure(1, dual()));
        assert!(b.configure(2, bare()));
        assert!(b.set_mobility(2, MOBILITY_WATER));
        assert!(b.configure_naval(
            2,
            NavalProfile {
                naval: true,
                ..NavalProfile::default()
            },
        ));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                land: 0,
                sea: 6,
                ..NavalProfile::default()
            }
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(!b.can_engage_target(ai, ti));
        assert!(!b.in_attack_range(ai, ti, 3));
        assert_eq!(b.hit_damage(ai, ti), 0);
        assert!(b.nearest_living_in_weapon_range(ai, SIDE_ENEMY).is_none());
    }

    #[test]
    fn fresh_dives_hide_the_hull_and_rank_together_without_a_resurface_delay() {
        use crate::battle::{UnitAbilityBind, VeteranLevel};
        for (speed, first_hidden) in [(1, 7), (5, 27)] {
            let mut b = Battle::new(4, 1, vec![u(1, SIDE_ENEMY, KIND_TANK, 0, 0)], open(4, 1));
            b.configure_dive(1, speed, 9, 18);
            let mut globals = *b.ability_globals();
            globals.cloak_delay_ticks = 18;
            b.set_ability_globals(globals);
            assert!(b.configure_abilities(
                1,
                UnitAbilityBind {
                    cloakable: true,
                    needs_submerge: true,
                    trainable: true,
                    cost: 100,
                    initial_level: VeteranLevel::Veteran,
                    ..Default::default()
                }
            ));
            for tick in 1..=first_hidden + 3 {
                b.tick = tick;
                b.tick_abilities();
                b.tick_dives();
                assert_eq!(b.body_visible_at(SIDE_PLAYER, 0), tick < first_hidden);
                assert_eq!(
                    b.insignia_for(SIDE_PLAYER, 1).is_some(),
                    tick < first_hidden
                );
                assert!(b.insignia_for(SIDE_ENEMY, 1).is_some());
            }
        }
    }

    #[test]
    fn exposing_a_submersible_preserves_the_anti_submarine_slots() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 0),
            ],
            open(4, 1),
        );
        assert!(b.configure(1, dual()));
        assert!(b.configure(2, bare()));
        assert!(b.configure_naval(
            2,
            NavalProfile {
                underwater_type: true,
                naval: true,
                underwater: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_dive(2, 1, 5, 3));
        b.agents[0].naval.sea = 1;
        assert_eq!(slot_damage(&b, 0, 1), Some((1, 55)));
        assert!(b.emerge(2));
        assert!(!b.is_submerged(2));
        assert_eq!(slot_damage(&b, 0, 1), Some((1, 55)));
        b.agents[0].naval.sea = 2;
        assert_eq!(slot_damage(&b, 0, 1), Some((0, 10)));
        b.agents[0].naval.sea = 0;
        assert_eq!(slot_damage(&b, 0, 1), Some((0, 10)));
    }

    #[test]
    fn dive_fades_in_authored_steps_and_wounds_cancel_it() {
        let mut b = Battle::new(4, 1, vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)], open(4, 1));
        assert!(b.configure_dive(1, 2, 5, 3));
        for opacity in [255, 255, 255, 192, 192, 128, 128, 128] {
            b.tick_dives();
            assert_eq!(b.underwater_opacity(1), opacity);
        }
        assert!(b.is_submerged(1));
        assert!(b.prepare_dive_fire(1));
        for _ in 0..8 {
            b.tick_dives();
        }
        assert_eq!(b.underwater_opacity(1), 255);
        for _ in 0..4 {
            b.tick_dives();
        }
        assert!(b.diving(1));
        assert!(!b.is_submerged(1));
        assert!(b.emerge(1));
        assert!(!b.diving(1));
        assert_eq!(b.underwater_opacity(1), 255);
    }

    #[test]
    fn dynamic_dive_surfaces_to_fire_then_resubmerges() {
        let mut b = Battle::new(4, 1, vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)], open(4, 1));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                naval: true,
                underwater: true,
                ..NavalProfile::default()
            },
        ));
        assert!(b.configure_dive(1, 1, 2, 3));
        assert!(b.is_submerged(1));
        // First fire attempt starts 1*(2-1)=1 tick surfacing and blocks.
        assert!(b.prepare_dive_fire(1));
        assert!(!b.is_submerged(1));
        assert!(b.prepare_dive_fire(1), "still surfacing");
        b.tick_dives();
        assert!(!b.prepare_dive_fire(1), "surfaced — fire allowed");
        // The cooldown arms a fresh transition; its first stage takes one tick.
        for _ in 0..3 {
            b.tick_dives();
        }
        assert!(b.diving(1) && !b.is_submerged(1));
        b.tick_dives();
        assert!(b.is_submerged(1));
    }
}
