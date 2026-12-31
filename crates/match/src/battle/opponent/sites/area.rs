//! Ground a computer house claims, and the sites along its rim.
//!
//! Every building a house puts up claims its foundation and the configured gap
//! around it. New land buildings go up just outside the rim of that ground.
//! The claim belongs to the house that put the building up. A captured or
//! garrisoned building does not extend the base of its new owner.

use std::collections::HashMap;

use super::super::defense::{DefenseBuilding, DefenseChoice, coverage_influence, site_weight};
use super::{Battle, KIND_BUILDING, UnitMeta, live_foundation};
use crate::battle::Rules;
use crate::rules::ai_plan::PlanRules;

type Cell = (i32, i32);
type Rect = (i32, i32, i32, i32);

/// The eight neighbours, clockwise from north.
const AROUND: [Cell; 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

/// Largest height step, exclusive, between the base centre and a new site.
const LEVEL_STEP: u16 = 3;

/// One standing building of any house.
#[derive(Clone, Copy)]
struct Holding {
    id: u32,
    side: u8,
    rect: Rect,
    /// Deployed vehicles stand on the map without claiming ground.
    claims: bool,
}

/// Which part of the rim is tried first.
#[derive(Clone, Copy)]
pub(in super::super) enum Preference<'a> {
    /// Closest to the base centre.
    Center,
    /// Least covered in the wanted category, then closest to the weak direction.
    Defense(DefenseChoice, &'a [DefenseBuilding]),
}

/// A foundation and the additional border its type asks for.
#[derive(Clone, Copy)]
pub(in super::super) struct Footprint {
    pub w: i32,
    pub h: i32,
    pub extra: bool,
}

#[derive(Default)]
pub(in super::super) struct BaseArea {
    width: i32,
    height: i32,
    gap: i32,
    /// Most houses use only a few 32-by-32 blocks, even on large maps.
    /// Each allocated block stores one word per row, one bit per cell.
    claimed: Vec<Option<Box<[u32; 32]>>>,
    /// Claimed cells next to unclaimed ground, in the order they got there.
    /// This order decides between sites of equal preference.
    rim: Vec<Cell>,
    holdings: Vec<Holding>,
    center: Option<Cell>,
}

impl BaseArea {
    /// The last construction yard this house put up, standing or not.
    pub(in super::super) fn center(&self) -> Option<Cell> {
        self.center
    }

    /// Follow the buildings that went up, came down or changed hands.
    pub(in super::super) fn sync(
        &mut self,
        b: &Battle,
        rules: &Rules,
        plan: &PlanRules,
        meta: &HashMap<u32, UnitMeta>,
        side: u8,
    ) {
        let (width, height) = (b.map_width(), b.map_height());
        let gap = plan.spacing.min(width.max(height));
        if (self.width, self.height, self.gap) != (width, height, gap) {
            *self = Self {
                width,
                height,
                gap,
                claimed: empty_claims(width, height),
                ..Self::default()
            };
        }
        let mut buildings = b
            .building_rows()
            .filter_map(|(_, u)| (u.hp > 0).then_some(u));
        // Most planning visits see the same buildings, or just new ones at
        // the end. Compare the shared prefix before entering the merge. The
        // first differing live row must still participate in the merge.
        let mut prefix = 0;
        let mut current = buildings.find(|u| {
            let Some(h) = self.holdings.get(prefix) else {
                return true;
            };
            if (h.id, h.side, h.rect.0, h.rect.1) != (u.id, u.side, u.x, u.y) {
                return true;
            }
            prefix += 1;
            false
        });
        if current.is_none() && prefix == self.holdings.len() {
            return;
        }
        let mut lost = Vec::new();
        let mut raised = Vec::new();
        let mut incoming = |unit: &rera21_sim::battle::Unit| {
            let name = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
            let (w, h) = live_foundation(b, unit.id, name);
            let building = name.and_then(|name| rules.get(name));
            let holding = Holding {
                id: unit.id,
                side: unit.side,
                rect: (unit.x, unit.y, w, h),
                claims: building.is_none_or(|t| {
                    let gatherer = rules.resource_flags(t.index).gatherer;
                    plan.reserves_base(t.index, (w, h) == (1, 1), gatherer)
                }),
            };
            if unit.side == side {
                if holding.claims {
                    raised.push(holding.rect);
                }
                if building.is_some_and(|t| t.construction_yard) {
                    self.center = Some((unit.x, unit.y));
                }
            }
            holding
        };

        // Keep known foundations in place. Seeing another house's building
        // before capture is significant, but it must not claim new ground
        // just because its owner changed. New construction normally appends.
        let mut inserted = Vec::new();
        // Both lists are sorted by id. Advance the live cursor just once per
        // building and leave unchanged rows in place until a gap opens.
        let mut kept = prefix;
        for read in prefix..self.holdings.len() {
            let known = self.holdings[read];
            while let Some(u) = current
                && u.id < known.id
            {
                inserted.push(incoming(u));
                current = buildings.next();
            }
            let live = current.filter(|u| u.id == known.id);
            if live.is_some() {
                current = buildings.next();
            }
            if let Some(u) = live
                && (known.rect.0, known.rect.1) == (u.x, u.y)
            {
                if read != kept || known.side != u.side {
                    self.holdings[kept] = Holding {
                        side: u.side,
                        ..known
                    };
                }
                kept += 1;
                continue;
            }
            if known.side == side && known.claims {
                lost.push(known.rect);
            }
            if let Some(u) = live {
                self.holdings[kept] = incoming(u);
                kept += 1;
            }
        }
        self.holdings.truncate(kept);
        if !inserted.is_empty() {
            // An older mobile id can unfold into the middle of the list.
            self.holdings.extend(inserted);
            self.holdings.sort_unstable_by_key(|h| h.id);
        }
        self.holdings
            .extend(current.into_iter().chain(buildings).map(incoming));
        for rect in lost {
            self.release(rect, side);
        }
        for rect in raised {
            self.claim(rect);
        }
    }

    fn index(&self, x: i32, y: i32) -> Option<(usize, usize, u32)> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        let (x, y) = (x as usize, y as usize);
        let block = y / 32 * (self.width as usize).div_ceil(32) + x / 32;
        Some((block, y % 32, 1 << (x % 32)))
    }

    fn is_claimed(&self, x: i32, y: i32) -> bool {
        self.index(x, y).is_some_and(|(block, row, bit)| {
            self.claimed[block]
                .as_ref()
                .is_some_and(|words| words[row] & bit != 0)
        })
    }

    fn mark(&mut self, rect: Rect, value: bool) {
        for (x, y) in cells(grown(rect, self.gap)) {
            self.mark_claim(x, y, value);
        }
    }

    fn mark_claim(&mut self, x: i32, y: i32, value: bool) {
        let Some((block, row, bit)) = self.index(x, y) else {
            return;
        };
        let slot = &mut self.claimed[block];
        if value {
            slot.get_or_insert_with(Default::default)[row] |= bit;
        } else if let Some(words) = slot {
            words[row] &= !bit;
            if words[row] == 0 && words.iter().all(|&word| word == 0) {
                *slot = None;
            }
        }
    }

    /// Claimed neighbours of a claimed cell, one bit per direction.
    fn neighbors(&self, x: i32, y: i32) -> Option<u8> {
        self.is_claimed(x, y).then(|| {
            AROUND.iter().enumerate().fold(0, |mask, (i, (dx, dy))| {
                mask | u8::from(self.is_claimed(x + dx, y + dy)) << i
            })
        })
    }

    fn leave_rim(&mut self, cell: Cell) {
        if let Some(i) = self.rim.iter().position(|&c| c == cell) {
            self.rim.remove(i);
        }
    }

    fn join_rim(&mut self, cell: Cell) {
        if !self.rim.contains(&cell) {
            self.rim.push(cell);
        }
    }

    fn claim(&mut self, rect: Rect) {
        self.mark(rect, true);
        for cell in cells(grown(rect, self.gap + 1)) {
            match self.neighbors(cell.0, cell.1) {
                Some(u8::MAX) => self.leave_rim(cell),
                Some(mask) if mask != 0 => self.join_rim(cell),
                _ => {}
            }
        }
    }

    /// Neighbouring buildings keep the part of the ground that is theirs too.
    fn release(&mut self, rect: Rect, side: u8) {
        self.mark(rect, false);
        let around = grown(rect, 2 * self.gap);
        for i in 0..self.holdings.len() {
            let peer = self.holdings[i];
            if peer.side == side && peer.claims && overlaps(peer.rect, around) {
                self.mark(peer.rect, true);
            }
        }
        for cell in cells(grown(rect, self.gap + 1)) {
            match self.neighbors(cell.0, cell.1) {
                Some(u8::MAX) => self.leave_rim(cell),
                Some(mask) if mask != 0 => self.join_rim(cell),
                _ => {
                    self.leave_rim(cell);
                    self.mark_claim(cell.0, cell.1, false);
                }
            }
        }
    }

    /// Whether a building at `(x, y)` would still connect to the base.
    pub(in super::super) fn touches(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        // The far edges reach one more gap than the near ones.
        let (w, h) = (w + 3 * self.gap + 2, h + 3 * self.gap + 2);
        cells((x - self.gap - 1, y - self.gap - 1, w, h)).any(|(x, y)| self.is_claimed(x, y))
    }

    /// Unclaimed, level and free of anything a building cannot stand on.
    /// Mobile units pass through a border and do not count.
    fn border_open(&self, b: &Battle, rect: Rect) -> bool {
        cells(rect).all(|(x, y)| {
            !self.is_claimed(x, y)
                && b.placement_cell_clear(x, y, false, |u| u.kind == KIND_BUILDING)
        })
    }

    /// Direction from a rim cell to open ground.
    fn outward(&self, (x, y): Cell) -> Option<Cell> {
        let (mut dx, mut dy) = (0_i32, 0_i32);
        for (ax, ay) in AROUND {
            if self.is_claimed(x + ax, y + ay) {
                dx -= ax;
                dy -= ay;
            }
        }
        // The nearest of eight directions. Compare squares to stay exact.
        let flat = |a: i32, b: i32| a * a + 2 * a * b < b * b;
        let (ax, ay) = (dx.abs(), dy.abs());
        ((dx, dy) != (0, 0)).then(|| {
            (
                if flat(ax, ay) { 0 } else { dx.signum() },
                if flat(ay, ax) { 0 } else { dy.signum() },
            )
        })
    }

    /// First legal foundation along the rim. The rim cell is what gets ranked.
    /// The building itself stands beyond it, outside the reach of the rank.
    pub(in super::super) fn site(
        &self,
        b: &Battle,
        side: u8,
        center: Cell,
        foundation: Footprint,
        preference: Preference<'_>,
    ) -> Option<Cell> {
        let level = |x, y| {
            b.terrain_grid()
                .and_then(|g| g.get(x, y))
                .map_or(0, |cell| cell.height(false))
        };
        let ground = level(center.0, center.1);
        let cost = |cell: Cell| match preference {
            Preference::Center => cell.0.abs_diff(center.0).max(cell.1.abs_diff(center.1)) as i32,
            Preference::Defense(choice, standing) => {
                let coverage = coverage_influence(standing, cell, choice.category);
                site_weight(cell, center, coverage, choice.quadrant)
            }
        };
        let mut order: Vec<(i32, usize)> = self
            .rim
            .iter()
            .enumerate()
            .map(|(i, &cell)| (cost(cell), i))
            .collect();
        order.sort_unstable();
        let mut fallback = None;
        let mut busy = None;
        for (cost, i) in order {
            // Exit assistance only chooses between equally good defense sites.
            if let (Some((best, site)), Preference::Defense(..)) = (fallback, preference)
                && cost > best
            {
                return Some(site);
            }
            let Some(outward) = self.outward(self.rim[i]) else {
                continue;
            };
            for ((x, y), border) in self.candidates(self.rim[i], outward, foundation) {
                let Footprint { w, h, .. } = foundation;
                if !self.border_open(b, grown((x, y, w, h), border))
                    || ground.abs_diff(level(x, y)) >= LEVEL_STEP
                    || !self.touches(x, y, w, h)
                {
                    continue;
                }
                if !b.can_build(x, y, w, h) {
                    if busy.is_none()
                        && matches!(preference, Preference::Center)
                        && b.site_can_be_cleared(side, x, y, w, h)
                        && !b.ai_site_blocks_exit(side, x, y, h)
                    {
                        busy = Some((x, y));
                    }
                    continue;
                }
                if !b.ai_site_blocks_exit(side, x, y, h) {
                    return Some((x, y));
                }
                fallback.get_or_insert((cost, (x, y)));
            }
        }
        fallback.map(|(_, site)| site).or(busy)
    }

    /// Six foundations facing one rim cell: three along the full border, then
    /// three one cell closer that only keep the border of the type itself.
    fn candidates(
        &self,
        (px, py): Cell,
        (dx, dy): Cell,
        Footprint { w, h, extra }: Footprint,
    ) -> [(Cell, i32); 6] {
        let extra = i32::from(extra);
        let margin = self.gap + extra;
        let x = px
            + match dx {
                1 => margin,
                -1 => 1 - w - margin,
                _ => 0,
            };
        let y = py
            + match dy {
                1 => margin + 1,
                -1 => 1 - h - margin,
                _ => 0,
            };
        core::array::from_fn(|n| {
            let (back, along) = (n as i32 / 3, n as i32 % 3 - 1);
            let cell = (x - back * dx - along * dy, y - back * dy + along * dx);
            (cell, if back == 0 { margin } else { extra })
        })
    }
}

fn empty_claims(width: i32, height: i32) -> Vec<Option<Box<[u32; 32]>>> {
    let cols = (width.max(0) as usize).div_ceil(32);
    let rows = (height.max(0) as usize).div_ceil(32);
    vec![None; cols * rows]
}

fn grown((x, y, w, h): Rect, by: i32) -> Rect {
    (x - by, y - by, w + 2 * by, h + 2 * by)
}

fn overlaps((ax, ay, aw, ah): Rect, (bx, by, bw, bh): Rect) -> bool {
    ax < bx + bw && bx < ax + aw && ay < by + bh && by < ay + ah
}

/// Column by column from the west.
fn cells((x, y, w, h): Rect) -> impl Iterator<Item = Cell> {
    (x..x + w).flat_map(move |cx| (y..y + h).map(move |cy| (cx, cy)))
}

#[cfg(test)]
mod tests;
