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
mod tests {
    use super::*;
    use rera21_match::mission::Sections;
    use std::collections::HashSet;

    fn sample_sections() -> Sections {
        let mut sections = Sections::new();
        sections.insert(
            "Countries".into(),
            vec![
                ("0".into(), "Americans".into()),
                ("1".into(), "Russians".into()),
            ],
        );
        sections.insert(
            "Americans".into(),
            vec![
                ("Multiplay".into(), "yes".into()),
                ("Side".into(), "GDI".into()),
            ],
        );
        sections.insert(
            "Russians".into(),
            vec![
                ("Multiplay".into(), "yes".into()),
                ("Side".into(), "Nod".into()),
            ],
        );
        sections.insert(
            "InfantryTypes".into(),
            vec![("0".into(), "E1".into()), ("1".into(), "E2".into())],
        );
        sections.insert(
            "VehicleTypes".into(),
            vec![
                ("0".into(), "MTNK".into()),
                ("1".into(), "HTNK".into()),
                ("2".into(), "AMCV".into()),
            ],
        );
        sections.insert(
            "General".into(),
            vec![("BaseUnit".into(), "AMCV,SMCV,PCV".into())],
        );
        sections.insert(
            "MultiplayerDialogSettings".into(),
            vec![
                ("TechLevel".into(), "10".into()),
                ("UnitCount".into(), "10".into()),
            ],
        );
        for (id, cost, owner, strength) in [
            ("E1", "200", "Americans", "125"),
            ("E2", "100", "Russians", "125"),
            ("MTNK", "700", "Americans", "300"),
            ("HTNK", "900", "Russians", "400"),
            ("AMCV", "3000", "Americans", "1000"),
        ] {
            sections.insert(
                id.into(),
                vec![
                    ("Cost".into(), cost.into()),
                    ("TechLevel".into(), "1".into()),
                    ("Owner".into(), owner.into()),
                    ("Strength".into(), strength.into()),
                ],
            );
        }
        sections
    }

    #[test]
    fn setup_budget_is_not_capped_again_during_placement() {
        let mut setup = Setup {
            credits: 600_000,
            unit_count: 512,
            ..Setup::default()
        };
        setup.rows[0].color = 1;
        let seats = [(0, setup.rows[0]), (1, setup.rows[1])];
        let plan = build_plan(&setup, "map", &seats, true).unwrap();
        assert_eq!(plan.budget.credits, 600_000);
        assert_eq!(plan.budget.unit_count, 512);
        assert_eq!(plan.seats[0].color, 1);
        assert_eq!(plan.seats[1].color, 0);
    }

    #[test]
    fn opening_ten_uses_the_shared_cost_pool_for_each_country() {
        let sections = sample_sections();
        let rules = Rules::new(&sections);
        for (countries, budget, expected) in [
            ([0, 0], 4500, [(5, 5), (5, 5)]),
            ([0, 4], 4750, [(5, 7), (4, 12)]),
            ([4, 4], 5000, [(4, 14), (4, 14)]),
        ] {
            let mut setup = Setup::default();
            setup.rows[0].country = countries[0];
            setup.rows[1].country = countries[1];
            let seats = [(0, setup.rows[0]), (1, setup.rows[1])];
            let origins = [(12, 12), (42, 42)];
            let mut cells = HashSet::from(origins);
            let mut plan = plan_opening(&rules, &setup, "yuri", "map", &seats).unwrap();
            let placed = place_escorts(&mut plan, &rules, &seats, &origins, 60, 42, |x, y| {
                cells.insert((x, y))
            })
            .unwrap();
            assert_eq!(
                plan.stock_budget(&rules, &countries.map(country_key)),
                budget
            );
            assert_eq!(plan.remainders, [0, 0]);
            for (index, seat) in placed.iter().enumerate() {
                let tanks = seat.iter().take_while(|p| p.unit.kind == 1).count();
                assert_eq!((tanks, seat.len() - tanks), expected[index]);
                let (tank, foot) = if countries[index] == 0 {
                    ("MTNK", "E1")
                } else {
                    ("HTNK", "E2")
                };
                assert!(seat[..tanks].iter().all(|p| p.unit.type_id == tank));
                assert!(seat[tanks..].iter().all(|p| p.unit.type_id == foot));
                let mut groups = HashMap::<(i32, i32), usize>::new();
                for p in &seat[tanks..] {
                    *groups.entry((p.x, p.y)).or_default() += 1;
                }
                assert!(groups.values().all(|&n| n <= 3));
                assert!(groups.len() < seat.len() - tanks);
                if countries == [0, 0] && index == 0 {
                    let mut sizes: Vec<_> = groups.into_values().collect();
                    sizes.sort_unstable();
                    assert_eq!(sizes, [1, 1, 3]);
                    assert!(seat.iter().all(|p| {
                        let (x, y) = origins[index];
                        (p.x - x).abs().max((p.y - y).abs()) == 4
                    }));
                }
            }
        }
    }

    #[test]
    fn opening_one_free_cell_holds_three_soldiers_then_refunds_the_remainder() {
        let mut sections = sample_sections();
        sections.remove("VehicleTypes");
        let setup = Setup::default();
        let mut open = true;
        let rules = Rules::new(&sections);
        let mut plan = plan_opening(&rules, &setup, "yuri", "map", &[(0, setup.rows[0])]).unwrap();
        let placed = place_escorts(
            &mut plan,
            &rules,
            &[(0, setup.rows[0])],
            &[(8, 8)],
            24,
            7,
            |x, y| (x, y) == (8, 4) && std::mem::take(&mut open),
        )
        .unwrap();
        assert_eq!(placed[0].len(), 3);
        assert!(
            placed[0]
                .iter()
                .all(|p| p.unit.type_id == "E1" && (p.x, p.y) == (8, 4))
        );
        assert_eq!(plan.remainders, [1400]);
    }

    #[test]
    fn stock_escorts_reject_fixed_three_tank_seven_infantry() {
        let sections = sample_sections();
        let mut setup = Setup {
            unit_count: 10,
            ..Setup::default()
        };
        setup.rows[0].country = 0;
        setup.rows[0].start = 1;
        setup.rows[1].cpu = 2;
        setup.rows[1].country = 4;
        setup.rows[1].start = 2;
        setup.rows[1].team = 2;
        let active = vec![(0, setup.rows[0]), (1, setup.rows[1])];
        let origins = [(8, 8), (20, 20)];
        let mut occupied = HashSet::new();
        occupied.insert((8, 8));
        occupied.insert((20, 20));
        let rules = Rules::new(&sections);
        let mut plan = plan_opening(&rules, &setup, "yuri", "map", &active).expect("escorts");
        let placed = place_escorts(&mut plan, &rules, &active, &origins, 40, 42, |x, y| {
            occupied.insert((x, y))
        })
        .expect("escorts");
        assert!(plan.stock_economy);
        assert_eq!(placed.len(), 2);
        for seat in &placed {
            let tanks = seat.iter().filter(|p| p.unit.kind == 1).count();
            let infantry = seat.iter().filter(|p| p.unit.kind == 0).count();
            assert!(
                !(tanks == 3 && infantry == 7),
                "fixed 3 vehicle / 7 infantry mix must not return"
            );
            for p in seat {
                assert_ne!(p.unit.type_id, "AMCV");
                assert_ne!((p.x, p.y), (8, 8));
                assert_ne!((p.x, p.y), (20, 20));
            }
        }
        let total: usize = placed.iter().map(Vec::len).sum();
        assert!(total > 0, "unit_count 10 should spawn escorts");
        assert_eq!(plan.remainders.len(), 2);
    }

    #[test]
    fn classic_zero_unit_count_yields_no_escorts() {
        let sections = sample_sections();
        let mut setup = Setup {
            unit_count: 0,
            ..Setup::default()
        };
        setup.rows[1].cpu = 1;
        setup.rows[1].team = 2;
        setup.rows[0].start = 1;
        setup.rows[1].start = 2;
        let active = vec![(0, setup.rows[0]), (1, setup.rows[1])];
        let origins = [(4, 4), (12, 12)];
        let mut occupied = HashSet::new();
        occupied.insert((4, 4));
        occupied.insert((12, 12));
        let rules = Rules::new(&sections);
        let mut plan = plan_opening(&rules, &setup, "ra2", "map", &active).expect("zero");
        let placed = place_escorts(&mut plan, &rules, &active, &origins, 24, 7, |x, y| {
            occupied.insert((x, y))
        })
        .expect("zero");
        assert!(!plan.stock_economy);
        assert!(placed.iter().all(|s| s.is_empty()));
    }

    #[test]
    fn tiny_map_placement_stays_in_bounds() {
        let sections = sample_sections();
        let mut setup = Setup {
            unit_count: 4,
            ..Setup::default()
        };
        setup.rows[1].cpu = 1;
        setup.rows[1].team = 2;
        setup.rows[0].country = 0;
        setup.rows[1].country = 4;
        setup.rows[0].start = 1;
        setup.rows[1].start = 2;
        let active = vec![(0, setup.rows[0]), (1, setup.rows[1])];
        let origins = [(2, 2), (5, 5)];
        let map_last = 8;
        let mut occupied = HashSet::new();
        occupied.insert((2, 2));
        occupied.insert((5, 5));
        let rules = Rules::new(&sections);
        let mut plan = plan_opening(&rules, &setup, "yuri", "tiny", &active).expect("tiny");
        let placed = place_escorts(
            &mut plan,
            &rules,
            &active,
            &origins,
            map_last,
            99,
            |x, y| {
                if !(1..=map_last).contains(&x) || !(1..=map_last).contains(&y) {
                    return false;
                }
                occupied.insert((x, y))
            },
        )
        .expect("tiny");
        for seat in &placed {
            for p in seat {
                assert!(
                    (1..=map_last).contains(&p.x) && (1..=map_last).contains(&p.y),
                    "oob {},{}",
                    p.x,
                    p.y
                );
            }
        }
    }

    #[test]
    fn resolved_countries_drive_budget_owners_not_seat_row() {
        let sections = sample_sections();
        let mut setup = Setup {
            unit_count: 4,
            ..Setup::default()
        };
        // Row 1 would have been forced to country 1 under seat_row % 10; use Russia (4).
        setup.rows[0].country = 0;
        setup.rows[0].start = 1;
        setup.rows[1].cpu = 2;
        setup.rows[1].country = 4;
        setup.rows[1].start = 2;
        setup.rows[1].team = 2;
        let active = vec![(0, setup.rows[0]), (1, setup.rows[1])];
        let ids = resolved_country_ids(&active);
        assert_eq!(ids[0], "Americans");
        assert_eq!(ids[1], "Russians");
        let plan = build_plan(&setup, "map", &active, true).expect("plan");
        assert_eq!(plan.seats[1].country, 4);
        let rules = Rules::new(&sections);
        let lines = plan.classic_lines_for(&rules, &ids[1], &["Americans", "Russians"]);
        assert!(
            lines.iter().any(|(id, _, _)| id == "HTNK" || id == "E2"),
            "Russia seat must pull Soviet-owned opening stock"
        );
    }

    #[test]
    fn classic_lines_exclude_mcv_and_scale_with_unit_count() {
        let sections = sample_sections();
        let rules = Rules::new(&sections);
        let plan = OpeningPlan {
            map: rera21_match::battle::MapOverride::new("m", true),
            budget: OpeningBudget {
                credits: 10_000,
                unit_count: 6,
            },
            seats: Vec::new(),
            remainders: Vec::new(),
            allow_pause: true,
            stock_economy: false,
            tech_level: Some(10),
            crates_appear: false,
            must_ally: false,
            ally_change_allowed: true,
        };
        let lines = plan.classic_lines_for(&rules, "Americans", &["Americans", "Russians"]);
        assert!(!lines.is_empty());
        assert!(lines.iter().all(|(id, _, _)| id != "AMCV"));
        let empty = OpeningPlan {
            budget: OpeningBudget {
                credits: 10_000,
                unit_count: 0,
            },
            ..plan
        };
        assert!(
            empty
                .classic_lines_for(&rules, "Americans", &["Americans"])
                .is_empty()
        );
    }
}
