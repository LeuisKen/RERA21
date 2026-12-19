//! Land / naval weapon-slot gates for [`Battle`] combat.
//! Parent owns `Agent::naval`, `Battle::configure_naval`, and the engage-time selector.

/// Per-unit land / naval targeting facts and attacker rules.
/// Default (all zero / false) matches rules defaults: land OK, underwater-never.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NavalProfile {
    /// LandTargeting: 0 OK, 1 ban, 2 secondary only.
    pub land: u8,
    /// NavalTargeting: 0..=7 (see sea slot rules).
    pub sea: u8,
    /// Target is submerged (static stand-in for future dynamic dive).
    pub underwater: bool,
    pub organic: bool,
    pub unnatural: bool,
    pub naval: bool,
    /// SpeedType = Float (water building / floater).
    pub floats: bool,
    /// Attacker is a spawned craft (UnderwaterSecondary uses primary vs subs).
    pub spawned: bool,
    /// Attacker had secondary promoted into the primary slot (no real secondary).
    pub promoted: bool,
}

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
            // UnderwaterSecondary: submerged → secondary (spawned attackers keep primary).
            if target.underwater && !attacker.spawned {
                WeaponSlotPref::Secondary
            } else {
                WeaponSlotPref::Primary
            }
        }
        2 => {
            // UnderwaterOnly: surface taboo; submerged allows either gun.
            if target.underwater {
                WeaponSlotPref::Any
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
        tgt.underwater = true;
        assert_eq!(sea_slot(&atk, &tgt, false), WeaponSlotPref::Forbid);
        let mut a1 = NavalProfile {
            sea: 1,
            ..NavalProfile::default()
        };
        assert_eq!(sea_slot(&a1, &tgt, false), WeaponSlotPref::Secondary);
        a1.spawned = true;
        assert_eq!(sea_slot(&a1, &tgt, false), WeaponSlotPref::Primary);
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
            WeaponSlotPref::Any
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

        // Sea 1: ship primary; sub secondary; spawned keeps primary vs sub.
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
        assert_eq!(slot_damage(&b, ai, sub), Some((0, 10)));

        // Sea 2: only sub; either gun → primary when both can hit.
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
}
