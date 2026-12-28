//! Animated map terrain is visited in authored order. Its clock belongs to
//! the simulation even when the whole object is hidden or off camera.
use super::{Battle, BattleSession, Cell, Field, Harvest, OreField, neighbors};
use crate::battle::TerrainAnimation;
use rera21_sim::battle::SyncStamp;

const MILLION: i32 = 1_000_000;

#[derive(Clone, Debug)]
pub(super) struct Motion {
    pos: Cell,
    frames: u16,
    rate: u32,
    threshold: i32,
    produces: bool,
    frame: u16,
    remaining: u32,
}

impl Motion {
    fn new(a: TerrainAnimation) -> Self {
        // Draws are integer millionths compared strictly below a single
        // precision probability. Quantize once, preserving the open endpoint.
        let threshold = (f64::from(a.probability.clamp(0.0, 1.0)) * f64::from(MILLION)).ceil();
        Self {
            pos: (a.x, a.y),
            frames: a.frames,
            rate: a.rate,
            threshold: threshold as i32,
            produces: a.spawns_tiberium,
            frame: 0,
            remaining: 0,
        }
    }

    /// Starting the animation arms frame zero. A later visit advances it.
    /// A completed cycle makes at most one attempt, even if all cells are full.
    fn advance(&mut self, b: &mut Battle) -> bool {
        if b.terrain_grid()
            .is_some_and(|g| g.object_destroyed(self.pos.0, self.pos.1))
        {
            return false;
        }
        if self.remaining == 0 {
            // The signed, folded draw is one-based, unlike direction choices.
            if b.mineral_batch(MILLION) <= self.threshold {
                self.remaining = self.rate;
            }
            return false;
        }
        self.remaining -= 1;
        if self.remaining != 0 {
            return false;
        }
        self.frame += 1;
        if self.frame < self.frames {
            self.remaining = self.rate;
            return false;
        }
        self.frame = 0;
        self.produces
    }
}

impl Field {
    pub(super) fn advance_terrain(&mut self, b: &mut Battle, field: &mut OreField) {
        for index in 0..self.motions.len() {
            let motion = &mut self.motions[index];
            if motion.advance(b) {
                let pos = motion.pos;
                self.seed_from_terrain(b, field, pos);
            }
        }
    }

    fn seed_from_terrain(&mut self, b: &mut Battle, field: &mut OreField, pos: Cell) {
        // A deposit under the source overrides the default species. No
        // starting ore field, spread quota or living miner is required.
        let (kind, price) = match self.kind(pos).zip(field.map_prices.get(&pos)) {
            Some((kind, &price)) => (kind, price),
            None => match self.first_price {
                Some(price) => (0, price),
                None => return,
            },
        };
        let ring = neighbors(pos);
        let first = b.mineral_choice(7) as usize;
        for &p in ring[first..].iter().chain(&ring[..first]) {
            if self.accepts_seed(b, field, p) {
                self.plant(b, field, kind, price, p);
                break;
            }
        }
    }
}

impl BattleSession {
    /// Bind only the animated subset. Keep the map order both for random
    /// draws and for resolving simultaneous requests for the same cell.
    pub fn configure_terrain_animations(
        &mut self,
        animations: &[TerrainAnimation],
        prices: &[Option<u32>; 256],
    ) -> bool {
        let Some(b) = self.battle.as_ref() else {
            return false;
        };
        let Some(state) = self.harvest.field.minerals.as_mut() else {
            return false;
        };
        if b.tick_count() != 0 || !state.motions.is_empty() {
            return false;
        }
        let first = state.settings.rates[0];
        state.first_price = prices[usize::from(first.base)].filter(|_| first.count != 0);
        // Equivalent packed keys (including a leading zero) can address the same object.
        let mut placed = std::collections::HashSet::with_capacity(animations.len());
        state.motions = animations
            .iter()
            .copied()
            .filter(|a| {
                a.frames != 0
                    && (0..self.width).contains(&a.x)
                    && (0..self.height).contains(&a.y)
                    && b.terrain_grid().is_none_or(|g| {
                        g.object_at(a.x, a.y)
                            .is_some_and(|obj| (obj.x, obj.y) == (a.x, a.y))
                    })
                    && placed.insert((a.x, a.y))
            })
            .map(Motion::new)
            .collect();
        true
    }

    /// Enumerated once when linking scenery images to simulation slots.
    pub fn terrain_animations(&self) -> impl Iterator<Item = (i32, i32, u16)> + '_ {
        self.harvest
            .field
            .minerals
            .iter()
            .flat_map(|state| state.motions.iter().map(|m| (m.pos.0, m.pos.1, m.frames)))
    }

    pub fn terrain_animation_frame(&self, slot: usize) -> Option<u16> {
        Some(
            self.harvest
                .field
                .minerals
                .as_ref()?
                .motions
                .get(slot)?
                .frame,
        )
    }

    /// A drill on bare ground can introduce a new species to the map.
    pub fn terrain_mineral_image(&self) -> Option<u8> {
        let state = self.harvest.field.minerals.as_ref()?;
        state.first_price?;
        state
            .motions
            .iter()
            .any(|m| m.produces)
            .then_some(state.settings.rates[0].base)
    }
}

impl Harvest {
    pub(crate) fn stamp_terrain(&self, stamp: &mut SyncStamp) {
        if let Some(state) = self.field.minerals.as_ref() {
            for m in &state.motions {
                stamp.word(m.pos.0 as u32);
                stamp.word(m.pos.1 as u32);
                stamp.word(u32::from(m.frame));
                stamp.word(m.remaining);
            }
        }
    }
}
