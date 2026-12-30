//! Pages of a score table longer than the classic eight rows. The buttons take
//! free slots of the score rail, so they share its art, hover and slides.
//! A table that fits on one page has no buttons and ignores all input.

use crate::menu::{rail_row_at, to_logic};
use rera21_profiles::seats::COMPACT_ROWS;
use std::ops::Range;

const OWN_ROW: usize = 5;
const BACK_ROW: usize = 6;
const NEXT_ROW: usize = 7;

#[derive(Default)]
pub(super) struct Pager {
    rows: usize,
    /// Page with the local player.
    own: Option<usize>,
    page: usize,
    pressed: Option<usize>,
    wheel: f32,
}

impl Pager {
    pub(super) fn new(rows: usize, own: Option<usize>) -> Self {
        Self {
            rows,
            own: own.map(|row| row / COMPACT_ROWS),
            ..Self::default()
        }
    }

    fn last(&self) -> usize {
        self.rows.saturating_sub(1) / COMPACT_ROWS
    }

    pub(super) fn visible(&self) -> Range<usize> {
        let first = self.page * COMPACT_ROWS;
        first..(first + COMPACT_ROWS).min(self.rows)
    }

    /// Page behind a rail button. `None` for a disabled or foreign one.
    fn target(&self, button: usize) -> Option<usize> {
        let page = match button {
            OWN_ROW => self.own?,
            BACK_ROW => self.page.checked_sub(1)?,
            NEXT_ROW => self.page + 1,
            _ => return None,
        };
        (page != self.page && page <= self.last()).then_some(page)
    }

    pub(super) fn buttons(&self) -> Vec<(usize, &'static str, bool)> {
        if self.last() == 0 {
            return Vec::new();
        }
        [
            (OWN_ROW, "我的名次"),
            (BACK_ROW, "上一頁"),
            (NEXT_ROW, "下一頁"),
        ]
        .map(|(row, name)| (row, name, self.target(row).is_some()))
        .to_vec()
    }

    pub(super) fn caption(&self) -> Option<String> {
        let last = self.last();
        let rows = self.visible();
        (last > 0).then(|| {
            format!(
                "第 {}-{} 名    {} / {} 頁",
                rows.start + 1,
                rows.end,
                self.page + 1,
                last + 1
            )
        })
    }

    pub(super) fn cancel(&mut self) {
        self.pressed = None;
        self.wheel = 0.;
    }

    /// Returns whether a button went down. The page turns on a matching release.
    pub(super) fn pointer(&mut self, action: &str, x: i32, y: i32) -> bool {
        let (x, y) = to_logic(x, y);
        let hit = rail_row_at(x, y).filter(|&row| self.target(row).is_some());
        match action {
            "down" => return std::mem::replace(&mut self.pressed, hit).is_none() && hit.is_some(),
            "right" => self.pressed = None,
            "up" => {
                if self.pressed.take() == hit
                    && let Some(page) = hit.and_then(|row| self.target(row))
                {
                    self.page = page;
                }
            }
            _ => {}
        }
        false
    }

    /// Virtual key code, as in `Chord::index`. Returns whether the page changed.
    pub(super) fn key(&mut self, code: usize) -> bool {
        let page = match code {
            // PageUp, ArrowLeft, ArrowUp
            33 | 37 | 38 => self.page.saturating_sub(1),
            // PageDown, ArrowRight, ArrowDown
            34 | 39 | 40 => (self.page + 1).min(self.last()),
            35 => self.last(),
            36 => 0,
            _ => return false,
        };
        std::mem::replace(&mut self.page, page) != page
    }

    /// Positive lines go back. One event turns at most one page.
    pub(super) fn wheel(&mut self, lines: f32) -> bool {
        if self.last() == 0 || !lines.is_finite() {
            return false;
        }
        if lines * self.wheel < 0. {
            self.wheel = 0.;
        }
        self.wheel += lines;
        if self.wheel.abs() < 1. {
            return false;
        }
        let button = if self.wheel > 0. { BACK_ROW } else { NEXT_ROW };
        self.wheel = 0.;
        let page = self.target(button);
        self.page = page.unwrap_or(self.page);
        page.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAIL_X: i32 = 1140;
    const OWN_Y: i32 = 688;
    const BACK_Y: i32 = 755;
    const NEXT_Y: i32 = 822;

    fn click(pager: &mut Pager, y: i32) -> bool {
        let sound = pager.pointer("down", RAIL_X, y);
        assert!(!pager.pointer("up", RAIL_X, y));
        sound
    }

    #[test]
    fn a_classic_table_has_no_pages_and_ignores_input() {
        for rows in 0..=COMPACT_ROWS {
            let mut pager = Pager::new(rows, rows.checked_sub(1));
            assert_eq!(pager.visible(), 0..rows);
            assert!(pager.buttons().is_empty() && pager.caption().is_none());
            for y in [OWN_Y, BACK_Y, NEXT_Y, 890] {
                assert!(!click(&mut pager, y));
            }
            assert!((33..=40).all(|code| !pager.key(code)));
            assert!(!pager.wheel(-3.));
            assert_eq!(pager.visible(), 0..rows);
        }
    }

    #[test]
    fn every_row_is_on_exactly_one_page() {
        for rows in [9, 16, 17, 159, 160] {
            let mut pager = Pager::new(rows, None);
            let mut seen: Vec<_> = pager.visible().collect();
            while click(&mut pager, NEXT_Y) {
                seen.extend(pager.visible());
            }
            assert!(seen.into_iter().eq(0..rows), "{rows}");
        }
    }

    #[test]
    fn buttons_need_a_matching_release_and_stop_at_the_ends() {
        let mut pager = Pager::new(20, Some(17));
        let enabled = |p: &Pager| p.buttons().iter().map(|b| b.2).collect::<Vec<_>>();
        assert_eq!(enabled(&pager), [true, false, true]);
        assert!(!click(&mut pager, BACK_Y));
        assert!(pager.pointer("down", RAIL_X, NEXT_Y));
        assert!(!pager.pointer("down", RAIL_X, NEXT_Y));
        assert!(!pager.pointer("up", RAIL_X, OWN_Y));
        assert_eq!(pager.visible(), 0..8);
        assert!(pager.pointer("down", RAIL_X, NEXT_Y));
        pager.cancel();
        assert!(!pager.pointer("up", RAIL_X, NEXT_Y));
        assert_eq!(pager.visible(), 0..8);
        assert!(click(&mut pager, OWN_Y));
        assert_eq!(pager.visible(), 16..20);
        assert_eq!(enabled(&pager), [false, true, false]);
        assert_eq!(pager.caption().unwrap(), "第 17-20 名    3 / 3 頁");
    }

    #[test]
    fn keys_and_wheel_stay_in_range() {
        let mut pager = Pager::new(160, Some(0));
        assert!(!pager.key(33));
        assert!(pager.key(35));
        assert_eq!(pager.visible(), 152..160);
        assert!(!pager.key(34) && !pager.key(13));
        assert!(pager.key(36));
        assert!(!pager.wheel(-0.5));
        assert!(pager.wheel(-0.5));
        assert!(!pager.wheel(-0.5));
        // A change of direction drops the partial step.
        assert!(!pager.wheel(0.75));
        assert!(pager.wheel(9.));
        assert_eq!(pager.visible(), 0..8);
        assert!(!pager.wheel(9.) && !pager.wheel(f32::NAN));
    }
}
