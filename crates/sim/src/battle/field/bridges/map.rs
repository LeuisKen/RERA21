//! Translate authored bridge overlays into cross sections before binding units.
use super::{
    Battle, BridgeDeck, BridgeHead, BridgePiece, BridgeSite, BridgeSpec, HIGH_DECK_LEVELS,
    LandKind, bridge_kind, compute_head, is_high_bridge, is_x_bridge, overlay_ids,
};
use alloc::{collections::BTreeMap, vec::Vec};

impl BridgePiece {
    /// High bridges have a single authored anchor and three traversable
    /// lanes. A low bridge already has three overlays, numbered across it.
    pub fn map_lanes(x: i32, y: i32, id: u16, data: u8) -> Option<([(i32, i32); 3], bool)> {
        bridge_kind(id)?;
        let high = is_high_bridge(id);
        if !high && data != 1 {
            return None;
        }
        let horizontal = is_x_bridge(id);
        let lanes = [-1, 0, 1].map(|d| {
            if horizontal {
                (x, y.saturating_add(d))
            } else {
                (x.saturating_add(d), y)
            }
        });
        Some((lanes, high))
    }

    pub(super) fn cross_section(self) -> impl Iterator<Item = (i32, i32, bool)> {
        let first = if !self.authored {
            0
        } else if self.high {
            -2
        } else {
            -1
        };
        let last = i32::from(self.authored);
        (first..=last).map(move |d| {
            let (x, y) = (i32::from(self.x), i32::from(self.y));
            if self.x_axis {
                (x, y + d, d != -2)
            } else {
                (x + d, y, d != -2)
            }
        })
    }
}

fn pose(id: u16, frame: u8) -> u8 {
    if is_high_bridge(id) {
        frame
    } else if id >= overlay_ids::LOW_CONCRETE_MIN {
        (id - overlay_ids::LOW_CONCRETE_MIN) as u8
    } else {
        (id - overlay_ids::LOW_WOOD_MIN) as u8
    }
}

impl Battle {
    /// A single remaining high section can be both a torn end and the
    /// abutment. The intact side must meet the bank at deck height.
    fn torn_bank(&self, x: i32, y: i32, id: u16, data: u8) -> BridgeHead {
        let (dx, dy, head) = match (is_x_bridge(id), data) {
            (true, 8) => (-1, 0, BridgeHead::Start),
            (true, 7) => (1, 0, BridgeHead::End),
            (false, 16) => (0, -1, BridgeHead::Start),
            (false, 17) => (0, 1, BridgeHead::End),
            _ => return BridgeHead::None,
        };
        let Some(grid) = self.terrain_grid() else {
            return BridgeHead::None;
        };
        let Some(cell) = grid.get(x, y) else {
            return BridgeHead::None;
        };
        if grid
            .get(x + dx, y + dy)
            .is_some_and(|bank| bank.z.checked_sub(cell.z) == Some(HIGH_DECK_LEVELS))
        {
            head
        } else {
            BridgeHead::None
        }
    }

    pub fn field_seed_bridges(&mut self, overlays: &[(i32, i32, u16, u8)], strength: u16) {
        // BridgeStrength governs the hit probability. The damage state
        // still needs distinct intact, cracked and destroyed values at 1.
        self.field.bridges.authored_hp = strength.max(2);
        let mut authored = Vec::new();
        for &(x, y, id, data) in overlays {
            let Some((_, high)) = BridgePiece::map_lanes(x, y, id, data) else {
                continue;
            };
            if !self.in_bounds(x, y) {
                continue;
            }
            let Some(i) = self.field.bridges.upsert(x, y, id, strength.max(2), high) else {
                continue;
            };
            let bank = if high {
                self.torn_bank(x, y, id, data)
            } else {
                BridgeHead::None
            };
            authored.push((i, id, pose(id, data), bank));
        }
        if authored.is_empty() {
            return;
        }
        if self.terrain_grid().is_none() {
            let mut grid = crate::map::terrain::Grid::default();
            grid.resize(self.width.max(0) as u16, self.height.max(0) as u16);
            if !self.bind_terrain(grid) {
                return;
            }
        }
        // Link insertion can update the neighbours of an earlier record.
        // Commit the authored poses only after the whole span is known.
        let bridges = &mut self.field.bridges;
        bridges.flush_dirty();
        let mut lines = BTreeMap::new();
        for &(i, id, frame, bank) in &authored {
            let p = &mut bridges.pieces[i];
            p.authored = true;
            p.overlay_id = id;
            p.value = frame;
            if matches!(frame, 6 | 15 | 19 | 21 | 23 | 25) {
                p.hp = (p.max_hp / 2).max(1);
            }
            p.head = compute_head(p, p.prev != u16::MAX, p.next != u16::MAX);
            // A torn interior section does not start another span.
            if p.high && matches!(frame, 7 | 8 | 16 | 17) {
                p.head = if p.prev == u16::MAX && p.next == u16::MAX {
                    bank
                } else {
                    BridgeHead::None
                };
            }
            let (across, along) = if p.x_axis { (p.y, p.x) } else { (p.x, p.y) };
            lines
                .entry((p.high, p.kind as u8, p.x_axis, across))
                .or_insert_with(Vec::new)
                .push((along, i));
        }
        // Keep the original repair limits across disconnects. Only a pair
        // of heads on the same axis and material can delimit a span.
        for mut line in lines.into_values() {
            line.sort_unstable();
            let mut start = None;
            for (_, i) in line {
                let p = bridges.pieces[i];
                match p.head {
                    BridgeHead::Start => start = Some(p),
                    BridgeHead::End => {
                        if let Some(a) = start.take() {
                            bridges.spans.push(BridgeSpec {
                                start_x: a.x,
                                start_y: a.y,
                                end_x: p.x,
                                end_y: p.y,
                                kind: p.kind,
                                high: p.high,
                                x_axis: p.x_axis,
                            });
                        }
                    }
                    BridgeHead::None | BridgeHead::Both => {}
                }
            }
        }
        for (i, _, _, _) in authored {
            self.stamp_section(i);
        }
    }

    /// Terrain abutments survive destruction and may be the only evidence of
    /// an authored crossing. Accept only pairs joined by a level deck, never
    /// connecting unrelated or incompatible pieces on the same row.
    pub fn field_seed_bridge_spans(&mut self, spans: &[BridgeSite]) {
        for site in spans {
            let span = site.span;
            if !span.high || (site.piers.is_empty() && self.field.bridges.spans.contains(&span)) {
                continue;
            }
            let Some(grid) = self.terrain_grid() else {
                return;
            };
            let (x, y) = (i32::from(span.start_x), i32::from(span.start_y));
            let (u, v) = (i32::from(span.end_x), i32::from(span.end_y));
            let (dx, dy) = (i32::from(span.x_axis), i32::from(!span.x_axis));
            if x > u || y > v || (span.x_axis && y != v) || (!span.x_axis && x != u) {
                continue;
            }
            let Some(bank) = grid.get(x - dx, y - dy) else {
                continue;
            };
            if grid.get(u + dx, v + dy).is_none_or(|b| b.z != bank.z)
                || site.piers.iter().any(|&(a, b)| {
                    !super::on_span(&span, a, b) || self.field.bridges.slots.contains_key(&(a, b))
                })
                || !span.anchors().all(|(a, b)| {
                    if site.piers.contains(&(a, b)) {
                        return grid.get(a.into(), b.into()).is_some_and(|c| c.z == bank.z);
                    }
                    grid.get(a.into(), b.into())
                        .is_some_and(|c| c.z.checked_add(HIGH_DECK_LEVELS) == Some(bank.z))
                        && self.field.bridges.slots.get(&(a, b)).is_none_or(|&i| {
                            let p = self.field.bridges.pieces[usize::from(i)];
                            p.high && p.x_axis == span.x_axis && p.kind == span.kind
                        })
                })
            {
                continue;
            }
            if (x, y) == (u, v)
                && let Some(i) = self.field.bridges.piece_at(x, y)
            {
                self.field.bridges.pieces[i].head = BridgeHead::Both;
            }
            self.field.bridges.piers.extend(site.piers.iter().copied());
            let spans = &mut self.field.bridges.spans;
            // Replace partial runs inferred from surviving overlays.
            spans.retain(|old| {
                !(old.high
                    && old.kind == span.kind
                    && old.x_axis == span.x_axis
                    && super::on_span(&span, old.start_x, old.start_y)
                    && super::on_span(&span, old.end_x, old.end_y))
            });
            spans.push(span);
        }
    }

    pub(super) fn stamp_section(&mut self, i: usize) {
        let p = self.field.bridges.pieces[i];
        let deck = if p.high {
            BridgeDeck::High
        } else {
            BridgeDeck::Low
        };
        for (x, y, lane) in p.cross_section() {
            if !self.in_bounds(x, y) {
                continue;
            }
            self.field
                .bridges
                .cover
                .insert((x as i16, y as i16), i as u16);
            // The entire span is committed and invalidated together below.
            if let Some(grid) = self.ground_path.terrain.as_mut() {
                let rise = if p.high { HIGH_DECK_LEVELS } else { 0 };
                grid.set_bridge(x, y, deck, rise, Some(LandKind::Road));
                if let Some(cell) = grid.get_mut(x, y) {
                    cell.bridge_along_x = p.authored.then_some(p.x_axis);
                    // The fourth structural strip can intercept a projectile
                    // but carries no entry lane for a vehicle.
                    if !lane {
                        cell.bridge_land = None;
                    }
                }
            }
        }
        self.invalidate_path_caches();
    }

    /// The shadow covers the structural cells and, for a span running
    /// along Y, one extra strip on the sunward side. Query live sections
    /// so a collapse or repair also updates illumination.
    pub fn bridge_shadow_at(&self, x: i32, y: i32) -> bool {
        let bridges = &self.field.bridges;
        if bridges.pieces.is_empty() {
            return false;
        }
        if self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .is_some_and(|c| c.is_high_bridge())
        {
            return true;
        }
        bridges.piece_at(x - 2, y).is_some_and(|i| {
            let p = bridges.pieces[i];
            p.authored && p.high && !p.x_axis
        })
    }

    /// The near side is the anchor and the three cells towards the back
    /// of the span. The outermost of these does not itself carry a deck.
    pub(in crate::battle) fn bridge_projection_side(&self, x: i32, y: i32) -> bool {
        let bridges = &self.field.bridges;
        if bridges.pieces.is_empty() {
            return false;
        }
        for d in 0..=3 {
            for (cx, cy, along_x) in [(x + d, y, false), (x, y + d, true)] {
                if let Some(i) = bridges.piece_at(cx, cy) {
                    let p = bridges.pieces[i];
                    if p.authored && p.high && p.x_axis == along_x {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Called after map seeding to index sections absent from the overlay pack.
    /// Use the same limits and orientation as hut repair. Already registered
    /// sections retain their anchor even when later destroyed.
    pub fn field_bridge_gaps(&self) -> impl Iterator<Item = (i32, i32, u16, u8)> + '_ {
        let bridges = &self.field.bridges;
        bridges.spans.iter().flat_map(move |&span| {
            let (id, data) = span.deck_overlay();
            span.anchors()
                .filter(move |xy| {
                    !(span.high && bridges.piers.contains(xy)) && !bridges.slots.contains_key(xy)
                })
                .map(move |(x, y)| (i32::from(x), i32::from(y), id, data))
        })
    }

    /// Lookup by the drawing anchor, including repaired and broken sections.
    pub fn field_bridge_overlay(&self, x: i32, y: i32) -> Option<(u16, u8, bool)> {
        let key = (i16::try_from(x).ok()?, i16::try_from(y).ok()?);
        let i = *self.field.bridges.slots.get(&key)?;
        let p = self.field.bridges.pieces[usize::from(i)];
        Some((p.overlay_id, if p.high { p.value } else { 1 }, p.alive()))
    }
}

#[cfg(test)]
mod tests;
