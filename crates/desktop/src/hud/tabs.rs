//! The four tabs above the production list: which ones have items, which one
//! opens by itself and which ones flash.

use rera21_match::battle::support::SupportView;

#[cfg(test)]
mod tests;

pub(super) const COUNT: usize = 4;
/// Steps between two changes of a flashing tab.
const FLASH_STEPS: u32 = 10;

/// Which tabs have items, or which of them flash.
pub(super) type Marks = [bool; COUNT];

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Tabs {
    filled: Marks,
    /// Step in which a tab began to flash.
    flashing: [Option<u32>; COUNT],
    /// Charged support powers and the step in which they became ready.
    charged: Vec<(String, u32)>,
}

impl Tabs {
    /// A sidebar in use, with items in one tab.
    #[cfg(test)]
    pub(super) fn showing(tab: u8) -> Self {
        let mut tabs = Self::default();
        tabs.filled[usize::from(tab)] = true;
        tabs
    }

    pub(super) fn has_items(&self, tab: u8) -> bool {
        self.filled.get(usize::from(tab)) == Some(&true)
    }

    /// Take over which tabs have items now and return the tab to show.
    ///
    /// The first item of an empty sidebar opens its tab, which `first` names.
    /// Later items leave the open tab alone. When a tab loses its last item,
    /// the first tab that still has some opens, whichever tab was open.
    pub(super) fn refresh(
        &mut self,
        filled: Marks,
        open: u8,
        first: impl FnOnce() -> Option<u8>,
    ) -> u8 {
        let before = std::mem::replace(&mut self.filled, filled);
        if before == Marks::default() {
            return first()
                .filter(|&tab| self.has_items(tab))
                .or_else(|| leftmost(filled))
                .unwrap_or(open);
        }
        // New items arrive before the tabs are cleared from left to right.
        let mut open = open;
        let mut left: Marks = std::array::from_fn(|i| before[i] || filled[i]);
        for tab in 0..COUNT {
            if before[tab] && !filled[tab] {
                left[tab] = false;
                open = leftmost(left).unwrap_or(open);
            }
        }
        open
    }

    /// Note which tabs contain something ready to be placed or used.
    pub(super) fn set_ready(&mut self, ready: Marks, tick: u32) {
        for (start, ready) in self.flashing.iter_mut().zip(ready) {
            *start = ready.then(|| start.unwrap_or(tick));
        }
    }

    /// Whether a support power makes its tab flash. `steps` limits this to a
    /// time after the power became ready. A negative number means no limit.
    pub(super) fn power_ready(
        &mut self,
        support: &[SupportView],
        tick: u32,
        steps: impl Fn(&str) -> i32,
    ) -> bool {
        // A power that waits for electricity stays charged.
        self.charged.retain(|(key, _)| {
            support
                .iter()
                .any(|power| power.remaining == 0 && power.key == *key)
        });
        let mut flash = false;
        for power in support.iter().filter(|power| power.ready) {
            let since = match self.charged.iter().find(|(key, _)| *key == power.key) {
                Some(&(_, since)) => since,
                None => {
                    self.charged.push((power.key.clone(), tick));
                    tick
                }
            };
            flash |= u32::try_from(steps(&power.key))
                .map_or(true, |limit| tick < since.saturating_add(limit));
        }
        flash
    }

    /// Frame of the tab sheet: closed, open, empty, and the two flashing ones.
    pub(super) fn frame(&self, tab: u8, open: u8, tick: u32) -> usize {
        if !self.has_items(tab) {
            return 2;
        }
        let open = usize::from(tab == open);
        match self.flashing[usize::from(tab)] {
            Some(start) if lit(start, tick) => 3 + open,
            _ => open,
        }
    }
}

fn leftmost(filled: Marks) -> Option<u8> {
    (0..).zip(filled).find_map(|(tab, on)| on.then_some(tab))
}

/// All tabs flash together, whenever they begin. The first look lasts until
/// the end of the next full period.
fn lit(start: u32, tick: u32) -> bool {
    (start / FLASH_STEPS + 1)
        .max((tick + 1) / FLASH_STEPS)
        .is_multiple_of(2)
}
