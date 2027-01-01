//! Build the seat list once the lobby has resolved its random choices.
use super::concrete_country;
use crate::config::{Seat, Setup};
use crate::menu::loading::COUNTRY_KEYS;
use rera21_match::battle::{OpeningBudget, OpeningPlan, OpeningSeat};
use rera21_match::rules::Rules;

pub fn resolved_country_ids(active: &[(usize, Seat)]) -> Vec<&'static str> {
    active
        .iter()
        .map(|(_, seat)| COUNTRY_KEYS[usize::from(concrete_country(seat.country))])
        .collect()
}

pub fn plan_opening(
    rules: &Rules,
    setup: &Setup,
    map_id: &str,
    active: &[(usize, Seat)],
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
        tech_level: Some(rules.mp.tech_level),
        crates_appear: false,
        must_ally: false,
        ally_change_allowed: true,
    })
}

#[cfg(test)]
pub(super) mod tests;
