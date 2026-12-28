//! Campaign difficulty is chosen at map load. Only the cash offset requires
//! explicit map control. Reload speed also applies to the main player house.

use super::{DIFF_EASY, DIFF_HARD, SectionIndex, Sections, construction};
use crate::rules::parse_number;
use rera21_sim::battle::VeteranRate;

pub(crate) struct Opening {
    pub credits: Option<u32>,
    pub player_rof: VeteranRate,
    pub computer_rof: VeteranRate,
}

impl Opening {
    pub(super) fn read(
        map: &SectionIndex<'_>,
        rules: Option<&Sections>,
        difficulty: u8,
        player: Option<&str>,
    ) -> (Self, i32) {
        // A malformed override leaves the value inherited from rules intact.
        let values = |section: &str, key: &str| {
            let base = rules.and_then(|rows| {
                rows.iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(section))
                    .map(|(_, fields)| fields.as_slice())
            });
            [map.get(section), base].map(|fields| {
                fields?
                    .iter()
                    .rev()
                    .find(|(name, _)| name.eq_ignore_ascii_case(key))
                    .map(|(_, raw)| raw.trim())
            })
        };
        let delta = |key, default| {
            values("General", key)
                .into_iter()
                .flatten()
                .find_map(|raw| raw.parse::<i32>().ok())
                .unwrap_or(default)
        };
        let rof = |section| {
            values(section, "ROF")
                .into_iter()
                .flatten()
                .find_map(parse_number)
                .map(|n| VeteranRate::from_parts((n * VeteranRate::SCALE as f64).round() as i64))
                .unwrap_or(VeteranRate::ONE)
        };
        let (offset, player_rof, computer_rof) = match difficulty {
            DIFF_EASY => (
                delta("CampaignMoneyDeltaEasy", 5000),
                rof("Easy"),
                rof("Difficult"),
            ),
            DIFF_HARD => (
                delta("CampaignMoneyDeltaHard", -5000),
                rof("Difficult"),
                rof("Easy"),
            ),
            _ => (0, rof("Normal"), rof("Normal")),
        };
        let credits = player
            .and_then(|name| map.get(name))
            .map(|fields| construction::read_credits(fields, offset));
        (
            Self {
                credits,
                player_rof,
                computer_rof,
            },
            offset,
        )
    }
}
