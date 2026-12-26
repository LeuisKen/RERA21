//! Bio-reactor / absorb-building ExtraPower contribution for the match power grid.
//!
//! Rated output for an absorb building is
//! `trunc((max(0, Power) + ExtraPower × passenger_count) × hp / max_hp)`.
//! Match [`super::Facilities::absorb_cargo_count`] supplies the passenger total;
//! this module keeps the ExtraPower scaling and HP ratio deterministic.
//!
//! Passenger headcounts are indexed once per pass — never rescanned per building.

use std::collections::HashMap;

use rera21_sim::battle::{Battle, KIND_BASE};

use super::super::unit_by_sorted_id;

/// One building's ExtraPower-scaled passenger bonus (before HP ratio).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct EnergyBonus {
    pub building: u32,
    pub side: u8,
    /// `ExtraPower × live passengers` (may be negative for exotic rules).
    pub passenger_power: i32,
}

/// Living cargo headcount per carrier (total / infantry / vehicle).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct CargoHeads {
    pub total: u32,
    pub infantry: u32,
    pub vehicles: u32,
}

/// `ExtraPower × cargo` for a single absorb building.
/// `passengers` is the live cargo count already admitted into the building.
#[inline]
pub(super) fn passenger_extra_power(extra_power: i32, passengers: u32) -> i32 {
    if extra_power == 0 || passengers == 0 {
        return 0;
    }
    extra_power.saturating_mul(passengers as i32)
}

/// Truncated HP-scaled power output: `trunc((rated + passenger) × hp / max_hp)`.
/// Mirrors baseline GetPowerOutput integer chop; non-positive `max_hp` yields 0.
pub(crate) fn scaled_power_output(rated: i32, passenger: i32, hp: i32, max_hp: i32) -> i32 {
    if max_hp <= 0 || hp <= 0 {
        return 0;
    }
    let base = rated.max(0).saturating_add(passenger);
    if base == 0 {
        return 0;
    }
    let numer = i64::from(base) * i64::from(hp);
    (numer / i64::from(max_hp)) as i32
}

/// Fold into `Factory` after an HP-scaled `Power=` scan: baseline GetPowerOutput
/// is a single `trunc((max(0,Power) + ExtraPower×cargo) × hp/max)`, so the delta
/// is that total minus the already-scanned `trunc(max(0,Power) × hp/max)`.
#[inline]
pub(super) fn grid_power_adjust(rated: i32, passenger: i32, hp: i32, max_hp: i32) -> i32 {
    scaled_power_output(rated, passenger, hp, max_hp) - scaled_power_output(rated, 0, hp, max_hp)
}

/// One passenger pass → per-carrier headcounts (reuses `out`).
/// Carrier ownership / kind is resolved by id binary search once per rider.
pub(super) fn index_cargo_heads(battle: &Battle, out: &mut HashMap<u32, CargoHeads>) {
    out.clear();
    let units = battle.units();
    for (carrier, passenger) in battle.passengers() {
        if passenger.hp <= 0 {
            continue;
        }
        let Some(host) = unit_by_sorted_id(units, carrier) else {
            continue;
        };
        if host.hp <= 0 || host.kind != KIND_BASE {
            continue;
        }
        let entry = out.entry(carrier).or_default();
        entry.total = entry.total.saturating_add(1);
        if passenger.kind == rera21_sim::battle::KIND_INFANTRY {
            entry.infantry = entry.infantry.saturating_add(1);
        } else if passenger.kind == rera21_sim::battle::KIND_TANK {
            entry.vehicles = entry.vehicles.saturating_add(1);
        }
    }
}

/// Sum ExtraPower passenger bonuses for every living absorb building of `side`.
///
/// `extra_of` maps unit id → ExtraPower from the session type table.
/// `cargo` is a reusable carrier→heads map filled once via [`index_cargo_heads`].
pub(super) fn side_absorb_bonus(
    battle: &Battle,
    side: u8,
    extra_of: impl Fn(u32) -> i32,
    cargo: &HashMap<u32, CargoHeads>,
    out: &mut Vec<EnergyBonus>,
) -> i32 {
    out.clear();
    let mut total = 0i32;
    for unit in battle.units() {
        if unit.hp <= 0 || unit.side != side || unit.kind != KIND_BASE {
            continue;
        }
        let extra = extra_of(unit.id);
        if extra == 0 {
            continue;
        }
        let passengers = cargo.get(&unit.id).map(|h| h.total).unwrap_or(0);
        let bonus = passenger_extra_power(extra, passengers);
        if bonus == 0 {
            continue;
        }
        out.push(EnergyBonus {
            building: unit.id,
            side,
            passenger_power: bonus,
        });
        total = total.saturating_add(bonus);
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{
        BuildingUse, KIND_INFANTRY, KIND_TANK, Quarters, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp,
    };

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    #[test]
    fn passenger_extra_scales_and_zero_gates() {
        assert_eq!(passenger_extra_power(50, 3), 150);
        assert_eq!(passenger_extra_power(0, 3), 0);
        assert_eq!(passenger_extra_power(50, 0), 0);
        assert_eq!(passenger_extra_power(-10, 2), -20);
    }

    #[test]
    fn scaled_power_chops_by_hp_ratio() {
        assert_eq!(scaled_power_output(100, 50, 500, 1000), 75);
        assert_eq!(scaled_power_output(100, 0, 0, 1000), 0);
        assert_eq!(scaled_power_output(-50, 80, 1000, 1000), 80);
        assert_eq!(scaled_power_output(100, 0, 1000, 0), 0);
    }

    #[test]
    fn grid_adjust_is_get_power_output_minus_scaled_power_scan() {
        // Full HP + passengers: trunc(200) − trunc(100) = +100.
        assert_eq!(grid_power_adjust(100, 100, 1000, 1000), 100);
        // Damaged, no cargo: trunc(50) − trunc(50) = 0 (scan already HP-correct).
        assert_eq!(grid_power_adjust(100, 0, 500, 1000), 0);
        // Power=0 reactor: whole GetPowerOutput is the adjust.
        assert_eq!(grid_power_adjust(0, 150, 1000, 1000), 150);
        // Damaged + cargo: trunc(200×½) − trunc(100×½) = 100 − 50 = +50.
        assert_eq!(grid_power_adjust(100, 100, 500, 1000), 50);
    }

    #[test]
    fn side_absorb_bonus_counts_only_own_cargo() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 2, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_BASE, 6, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            vec![false; 32],
        );
        assert!(b.configure_quarters(
            1,
            Quarters {
                infantry_absorb: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_lift(1, 2, 1, 1));
        assert!(b.enter(&[2], 1, BuildingUse::BioReactor));
        let mut cargo = HashMap::new();
        index_cargo_heads(&b, &mut cargo);
        let mut buf = Vec::new();
        let total = side_absorb_bonus(
            &b,
            SIDE_PLAYER,
            |id| if id == 1 { 50 } else { 0 },
            &cargo,
            &mut buf,
        );
        assert_eq!(total, 50);
        assert_eq!(buf.len(), 1);
        assert_eq!(buf[0].passenger_power, 50);
        let enemy = side_absorb_bonus(&b, SIDE_ENEMY, |_| 50, &cargo, &mut buf);
        assert_eq!(enemy, 0, "empty enemy reactor adds nothing");
    }

    #[test]
    fn index_cargo_heads_splits_kinds_once() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 2, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 1),
            ],
            vec![false; 32],
        );
        // Player-only opening auto-wins; campaign keeps enter admission live.
        b.set_campaign(true);
        assert!(b.configure_quarters(
            1,
            Quarters {
                infantry_absorb: true,
                unit_absorb: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_lift(1, 4, 1, 2));
        // Infantry@(1,1) is footprint-adjacent → immediate embark.
        // Tank@(0,1) is dist 2 from 1×1@(2,1) → enter only queues approach;
        // ExtraPower counts embarked passengers(), so resolve the walk first.
        assert!(b.enter(&[2], 1, BuildingUse::BioReactor));
        assert!(b.enter(&[3], 1, BuildingUse::BioReactor));
        for _ in 0..64 {
            if b.is_carried(2) && b.is_carried(3) {
                break;
            }
            b.tick();
        }
        assert!(b.is_carried(2), "infantry must embark for ExtraPower index");
        assert!(
            b.is_carried(3),
            "tank@(0,1) must finish approach before index; dist=2 is not door-adjacent"
        );
        let mut cargo = HashMap::new();
        index_cargo_heads(&b, &mut cargo);
        let heads = cargo.get(&1).copied().unwrap_or_default();
        assert_eq!(heads.total, 2);
        assert_eq!(heads.infantry, 1);
        assert_eq!(heads.vehicles, 1);
    }
}
