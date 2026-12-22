//! Per-vehicle body frames. Movement and idle share a counter. A firing
//! animation masks it, while removal from the world freezes it.

use super::Battle;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BodyRates {
    pub walk: u32,
    pub idle: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BodyClock {
    id: u32,
    rates: BodyRates,
    frame: u32,
}

impl Battle {
    pub fn configure_body_rates(&mut self, id: u32, rates: Option<BodyRates>) {
        let clocks = &mut self.body_clocks;
        if rates.is_none() && clocks.is_empty() {
            return;
        }
        match (clocks.binary_search_by_key(&id, |c| c.id), rates) {
            (Ok(i), Some(rates)) => clocks[i].rates = rates,
            (Ok(i), None) => {
                clocks.remove(i);
            }
            (Err(i), Some(rates)) => clocks.insert(
                i,
                BodyClock {
                    id,
                    rates,
                    frame: 0,
                },
            ),
            (Err(_), None) => {}
        }
    }

    pub fn body_frame(&self, id: u32) -> Option<u32> {
        let clocks = &self.body_clocks;
        let i = clocks.binary_search_by_key(&id, |c| c.id).ok()?;
        Some(clocks[i].frame)
    }

    pub(super) fn tick_body_frames(&mut self) {
        if self.body_clocks.is_empty() {
            return;
        }
        let mut clocks = core::mem::take(&mut self.body_clocks);
        // Both lists are ID ordered. A single forward cursor avoids a search
        // per swimmer while keeping the common empty case allocation-free.
        let mut i = 0;
        clocks.retain_mut(|clock| {
            while i < self.units.len() && self.units[i].id < clock.id {
                i += 1;
            }
            let Some(u) = self.units.get(i).filter(|u| u.id == clock.id && u.hp > 0) else {
                return false;
            };
            let a = &self.agents[i];
            let rate = if a.move_cooldown > 0 && a.motion.stride != 0 {
                clock.rates.walk
            } else {
                clock.rates.idle
            };
            if rate != 0
                && self.tick.is_multiple_of(rate)
                && !u.in_parasite_limbo()
                && a.motion.bridge_fall == 0
                && !self.carried_by_magnet(clock.id)
            {
                clock.frame = clock.frame.wrapping_add(1);
            }
            true
        });
        self.body_clocks = clocks;
    }
}
