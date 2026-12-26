//! Skirmish escort budget: wire match opening cost / UnitCount planners.
//!
//! MCV spawn stays in `scenario.rs` (counted separately). Escorts use the
//! stock-economy spend (Yuri) or classic cost-share lines (RA2).

use crate::config::{RANDOM_COUNTRY, Seat, Setup};
use crate::menu::loading::COUNTRY_KEYS;
use rera21_match::battle::{OpeningBudget, OpeningPlan, OpeningSeat, Random};
use rera21_match::rules::Rules;
use rera21_profiles::classic;
use std::collections::HashMap;

/// One escort after the seat MCV.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscortUnit {
    pub type_id: String,
    pub kind: u8,
}

/// Escort with map cell. Host marks occupation when accepting the unit.
#[derive(Clone, Debug)]
pub struct PlacedEscort {
    pub unit: EscortUnit,
    pub x: i32,
    pub y: i32,
}

/// Budget and seats of a skirmish. Seat countries must already be concrete.
pub fn plan_opening(
    rules: &Rules,
    setup: &Setup,
    profile: &str,
    map_id: &str,
    active: &[(usize, Seat)],
) -> Result<OpeningPlan, String> {
    let mut plan = build_plan(setup, map_id, active, uses_stock_budget(profile))?;
    plan.tech_level = Some(rules.mp.tech_level);
    Ok(plan)
}

/// Place the escorts that the budget pays for around the origin of every seat,
/// and record what is left of the budget in `plan`. MCV cells must already be
/// claimed in `is_free`.
///
/// `map_last` is `width + height - 1` (spiral clamp). `is_free` should return true
/// only for a newly claimed walkable cell.
pub fn place_escorts(
    plan: &mut OpeningPlan,
    rules: &Rules,
    active: &[(usize, Seat)],
    origins: &[(i32, i32)],
    map_last: i32,
    seed: u32,
    mut is_free: impl FnMut(i32, i32) -> bool,
) -> Result<Vec<Vec<PlacedEscort>>, String> {
    if active.len() != origins.len() {
        return Err("skirmish escort seat/origin mismatch".into());
    }
    let country_ids = resolved_country_ids(active);
    let country_refs: Vec<&str> = country_ids.iter().map(String::as_str).collect();
    let mut all = vec![Vec::new(); active.len()];

    if plan.stock_economy {
        // Each draw proposes one unit. Only a successful infantry landing
        // makes that same cell available again to infantry of the same seat.
        let mut squads = HashMap::<(i32, i32), (usize, usize)>::new();
        let remainders = plan.place_stock_escorts(
            rules,
            &country_refs,
            origins,
            map_last,
            &mut Random::from_seed(seed),
            |seat, type_id, kind, x, y| {
                if let Some((owner, count)) = squads.get_mut(&(x, y)) {
                    if kind != super::KIND_INFANTRY
                        || *owner != seat
                        || *count >= OpeningBudget::INFANTRY_PER_CELL
                    {
                        return false;
                    }
                    *count += 1;
                } else if !is_free(x, y) {
                    return false;
                } else if kind == super::KIND_INFANTRY {
                    squads.insert((x, y), (seat, 1));
                }
                all[seat].push(PlacedEscort {
                    unit: EscortUnit {
                        type_id: type_id.to_owned(),
                        kind,
                    },
                    x,
                    y,
                });
                true
            },
        );
        plan.set_remainders(remainders);
    } else {
        for (i, country_id) in country_ids.iter().enumerate() {
            let lines = plan.classic_lines_for(rules, country_id, &country_refs);
            let mut n = 0u32;
            for (type_id, kind, count) in lines {
                for _ in 0..count {
                    let seat_seed = seed.wrapping_add((i as u32 + n).wrapping_mul(2_246_822_507));
                    let unit = EscortUnit {
                        type_id: type_id.clone(),
                        kind,
                    };
                    all[i].extend(place_one(
                        unit,
                        origins[i],
                        map_last,
                        seat_seed,
                        &mut is_free,
                    ));
                    n = n.saturating_add(1);
                }
            }
        }
        plan.set_remainders(vec![0; active.len()]);
    }
    Ok(all)
}

fn place_one(
    unit: EscortUnit,
    (ox, oy): (i32, i32),
    map_last: i32,
    seed: u32,
    is_free: &mut impl FnMut(i32, i32) -> bool,
) -> Option<PlacedEscort> {
    let mut at = None;
    let placed = OpeningBudget::place_ring(ox, oy, map_last, seed, |x, y| {
        if (x == ox && y == oy) || !is_free(x, y) {
            return false;
        }
        at = Some((x, y));
        true
    });
    let (x, y) = at.filter(|_| placed)?;
    Some(PlacedEscort { unit, x, y })
}

fn uses_stock_budget(profile: &str) -> bool {
    if profile.eq_ignore_ascii_case("ra2") {
        classic::RA2.module.uses_stock_opening_budget()
    } else {
        classic::YURI.module.uses_stock_opening_budget()
    }
}

fn country_key(country: u8) -> &'static str {
    COUNTRY_KEYS[usize::from(country.min(9))]
}

/// Seat countries must already be concrete (`0..=9`); sentinel falls back to 0.
fn concrete_country(country: u8) -> u8 {
    if country == RANDOM_COUNTRY || country > 9 {
        0
    } else {
        country
    }
}

fn resolved_country_ids(active: &[(usize, Seat)]) -> Vec<String> {
    active
        .iter()
        .map(|(_, seat)| country_key(concrete_country(seat.country)).to_string())
        .collect()
}

fn build_plan(
    setup: &Setup,
    map_id: &str,
    active: &[(usize, Seat)],
    stock: bool,
) -> Result<OpeningPlan, String> {
    let colors = setup.resolved_colors();
    let seats: Vec<OpeningSeat> = active
        .iter()
        .enumerate()
        .map(|(i, &(row, seat))| {
            let country = concrete_country(seat.country);
            OpeningSeat {
                side: Setup::side_for_row(row),
                team: seat.team,
                cpu: if row == 0 { 0 } else { seat.cpu },
                country,
                color: colors
                    .get(usize::from(Setup::side_for_row(row)))
                    .copied()
                    .flatten()
                    .unwrap_or(seat.color),
                start: if seat.start > 0 {
                    seat.start
                } else {
                    (i as u8).saturating_add(1)
                },
            }
        })
        .collect();
    if seats.is_empty() {
        return Err("missing_seats".into());
    }
    Ok(OpeningPlan {
        map: rera21_match::battle::MapOverride::new(map_id, true),
        budget: OpeningBudget {
            credits: setup.credits,
            unit_count: setup.unit_count,
        },
        seats,
        remainders: Vec::new(),
        allow_pause: true,
        stock_economy: stock,
        tech_level: None,
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    })
}

#[cfg(test)]
mod tests;
