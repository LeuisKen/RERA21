//! Map a ground pick to the origin used by building placement.

use rera21_match::battle::BattleResponse;
use rera21_match::rules::DEFAULT_ADJACENT;

const DEFAULT_MISSING_FOUNDATION: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlaceSpec {
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) water_bound: bool,
    pub(crate) adjacent: i32,
}

impl PlaceSpec {
    /// Both the preview and the place command start at the same corner.
    /// An even axis uses the first of the two central cells. Keep invalid
    /// edge positions outside the map so the footprint check rejects them.
    pub(crate) fn origin(self, (x, y): (i32, i32)) -> (i32, i32) {
        (x - (self.w - 1) / 2, y - (self.h - 1) / 2)
    }
}
pub(crate) fn place_spec(state: &BattleResponse, type_id: &str) -> PlaceSpec {
    let want = type_id.trim();
    if let BattleResponse::State {
        catalog, current, ..
    } = state
    {
        if let Some(cur) = current.as_deref() {
            if cur.type_id.eq_ignore_ascii_case(want) {
                return place_spec_from(cur.w, cur.h, cur.water_bound, cur.adjacent);
            }
        }
        if let Some(card) = catalog
            .iter()
            .find(|c| c.type_id.eq_ignore_ascii_case(want))
        {
            return place_spec_from(card.w, card.h, card.water_bound, card.adjacent);
        }
    }
    place_spec_from(
        DEFAULT_MISSING_FOUNDATION,
        DEFAULT_MISSING_FOUNDATION,
        false,
        DEFAULT_ADJACENT,
    )
}

fn place_spec_from(w: i32, h: i32, water_bound: bool, adjacent: i32) -> PlaceSpec {
    let (w, h) = if w > 0 && h > 0 {
        (w, h)
    } else {
        (DEFAULT_MISSING_FOUNDATION, DEFAULT_MISSING_FOUNDATION)
    };
    PlaceSpec {
        w,
        h,
        water_bound,
        adjacent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_anchor_is_independent_per_axis() {
        for (w, h, expected) in [
            (1, 1, (10, 15)),
            (2, 2, (10, 15)),
            (3, 3, (9, 14)),
            (4, 2, (9, 15)),
            (2, 4, (10, 14)),
            (5, 3, (8, 14)),
        ] {
            assert_eq!(place_spec_from(w, h, false, 2).origin((10, 15)), expected);
        }
        assert_eq!(place_spec_from(4, 3, true, 0).origin((0, 0)), (-1, -1));
    }
}
