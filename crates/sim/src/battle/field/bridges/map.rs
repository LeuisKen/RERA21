//! Translate authored bridge overlays into cross sections before binding units.
use super::{
    Battle, BridgeDeck, BridgeHead, BridgePiece, BridgeSpec, HIGH_DECK_LEVELS, LandKind,
    bridge_kind, compute_head, is_high_bridge, is_x_bridge, overlay_ids,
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
                    BridgeHead::None => {}
                }
            }
        }
        for (i, _, _, _) in authored {
            self.stamp_section(i);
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
                .filter(move |xy| !bridges.slots.contains_key(xy))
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
mod tests {
    use super::*;
    use alloc::vec;

    fn map() -> Battle {
        Battle::new(12, 12, Vec::new(), vec![false; 144])
    }

    #[test]
    fn authored_high_deck_has_three_lanes_and_one_structural_strip() {
        for (id, horizontal, intact, cracked) in [
            (24, true, 0, 6),
            (25, false, 9, 15),
            (237, true, 0, 6),
            (238, false, 9, 15),
        ] {
            let mut b = map();
            let xy = |a, d| if horizontal { (a, 5 + d) } else { (5 + d, a) };
            let overlay: Vec<_> = (2..=8)
                .rev()
                .map(|a| {
                    let (x, y) = xy(a, 0);
                    (x, y, id, intact)
                })
                .collect();
            b.field_seed_bridges(&overlay, 1000);
            for d in -2..=1 {
                let (x, y) = xy(5, d);
                let c = b.terrain_grid().unwrap().get(x, y).unwrap();
                assert!(c.is_high_bridge());
                assert_eq!(c.bridge_land.is_some(), d != -2);
                assert_eq!(c.bridge_along_x, Some(horizontal));
            }
            let (x, y) = xy(5, 1);
            assert!(!b.field_damage_bridge_cell(x, y));
            assert_eq!(b.field_bridge_overlay(5, 5), Some((id, cracked, true)));
            let (x, y) = xy(5, -1);
            assert!(b.field_damage_bridge_cell(x, y));
            for d in -2..=1 {
                let (x, y) = xy(5, d);
                assert!(!b.terrain_grid().unwrap().get(x, y).unwrap().has_bridge());
            }
            let (x, y) = xy(1, 0);
            assert_eq!(b.field_repair_bridge(x, y, 1000), 1);
            assert_eq!(b.field_bridge_overlay(5, 5), Some((id, intact, true)));
            assert!(!b.field_bridge_repairable(x, y));
        }
    }

    #[test]
    fn torn_ends_of_one_authored_span_recover_missing_anchors() {
        let mut b = map();
        b.field_seed_bridges(
            &[(2, 4, 24, 0), (3, 4, 24, 8), (6, 4, 24, 7), (7, 4, 24, 0)],
            100,
        );
        assert!(b.field_bridge_repairable(1, 4));
        assert_eq!(b.field_repair_bridge(1, 4, 100), 2);
        for x in 4..=5 {
            assert_eq!(b.field_bridge_overlay(x, 4), Some((24, 0, true)));
            for y in 3..=5 {
                assert_eq!(
                    b.terrain_grid().unwrap().get(x, y).unwrap().bridge_land,
                    Some(LandKind::Road)
                );
            }
        }
    }

    #[test]
    fn repair_preserves_low_bridge_pavement_outside_the_gap_and_its_neighbours() {
        let mut battle = map();
        // A one-section hole between two torn ends, with intact alternate
        // textures on both sides. The placeholder does not carry a lane.
        battle.field_seed_bridges(
            &[
                (2, 5, 94, 1),
                (3, 5, 77, 1),
                (4, 5, 82, 1),
                (5, 5, 100, 1),
                (6, 5, 81, 1),
                (7, 5, 75, 1),
                (8, 5, 92, 1),
            ],
            100,
        );
        assert!(battle.field_bridge_gaps().eq([(5, 5, 74, 1)]));
        assert_eq!(battle.field_repair_bridge(1, 5, 100), 1);
        battle.field.bridges.flush_dirty();
        for (x, id) in [(3, 77), (4, 74), (5, 74), (6, 74), (7, 75)] {
            assert_eq!(battle.field_bridge_overlay(x, 5), Some((id, 1, true)));
        }
    }

    #[test]
    fn isolated_torn_ends_require_the_facing_banks_and_keep_separate_spans() {
        for (id, horizontal, start, end, intact) in [
            (24, true, 8, 7, 0),
            (25, false, 16, 17, 9),
            (237, true, 8, 7, 0),
            (238, false, 16, 17, 9),
        ] {
            let xy = |a| if horizontal { (a, 5) } else { (5, a) };
            let build = |near_height: u8| {
                let mut battle = map();
                let mut grid = crate::map::terrain::Grid::default();
                grid.resize(12, 12);
                for a in 0..12 {
                    let (x, y) = xy(a);
                    grid.get_mut(x, y).unwrap().z = match a {
                        1 => near_height,
                        5 | 10 => 6,
                        _ => 2,
                    };
                }
                assert!(battle.bind_terrain(grid));
                let pieces = [(9, end), (2, start), (6, start), (4, end)].map(|(a, frame)| {
                    let (x, y) = xy(a);
                    (x, y, id, frame)
                });
                battle.field_seed_bridges(&pieces, 100);
                battle
            };
            let (hx, hy) = xy(1);
            assert!(!build(5).field_bridge_repairable(hx, hy));
            let mut battle = build(6);
            assert_eq!(battle.field_bridge_gaps().count(), 3);
            assert_eq!(battle.field_repair_bridge(hx, hy, 100), 1);
            for a in 2..=4 {
                let (x, y) = xy(a);
                assert_eq!(battle.field_bridge_overlay(x, y), Some((id, intact, true)));
            }
            let (x, y) = xy(5);
            assert_eq!(battle.field_bridge_overlay(x, y), None);
            assert_eq!(battle.field_bridge_gaps().count(), 2);
            let (hx, hy) = xy(10);
            assert_eq!(battle.field_repair_bridge(hx, hy, 100), 2);
            assert_eq!(battle.field_bridge_gaps().count(), 0);
        }
    }

    #[test]
    fn bridge_gap_anchors_match_repairs_in_both_axes_and_do_not_duplicate_after_collapse() {
        for (base, high) in [(24, true), (237, true), (74, false), (205, false)] {
            for horizontal in [true, false] {
                let mut battle = map();
                let xy = |a| if horizontal { (a, 5) } else { (5, a) };
                let overlay = |pose: u8| {
                    if high {
                        (base + u16::from(!horizontal), pose)
                    } else {
                        (base + u16::from(pose), 1)
                    }
                };
                let ends = match (horizontal, high) {
                    (true, true) => [0, 8, 7, 0],
                    (false, true) => [9, 16, 17, 9],
                    (true, false) => [20, 8, 7, 18],
                    (false, false) => [22, 16, 17, 24],
                };
                let authored = [2, 3, 6, 7]
                    .into_iter()
                    .zip(ends)
                    .map(|(a, pose)| {
                        let (x, y) = xy(a);
                        let (id, data) = overlay(pose);
                        (x, y, id, data)
                    })
                    .collect::<Vec<_>>();
                battle.field_seed_bridges(&authored, 100);
                let gaps = [4, 5].map(|a| {
                    let (x, y) = xy(a);
                    let (id, data) = overlay(if horizontal { 0 } else { 9 });
                    assert_eq!(battle.field_bridge_overlay(x, y), None);
                    (x, y, id, data)
                });
                assert!(battle.field_bridge_gaps().eq(gaps));
                let (hx, hy) = xy(1);
                assert_eq!(battle.field_repair_bridge(hx, hy, 100), 2);
                assert!(battle.field_bridge_gaps().next().is_none());
                for (x, y, id, data) in gaps {
                    assert_eq!(battle.field_bridge_overlay(x, y), Some((id, data, true)));
                }
                let (x, y) = xy(4);
                assert!(battle.field_destroy_bridge_at(x, y));
                assert!(!battle.field_bridge_overlay(x, y).unwrap().2);
                assert!(battle.field_bridge_gaps().next().is_none());
                assert!(battle.field_repair_bridge(hx, hy, 100) > 0);
                assert_eq!(battle.field_bridge_pieces().len(), 6);
                assert!(battle.field_bridge_overlay(x, y).unwrap().2);
            }
        }
    }

    #[test]
    fn low_bridge_uses_the_middle_overlay_only_and_keeps_its_material() {
        for (id, horizontal) in [(74, true), (214, false)] {
            let mut b = map();
            let cells = [0u8, 1, 2].map(|d| {
                let side = i32::from(d) + 3;
                if horizontal {
                    (4, side, id, d)
                } else {
                    (side, 4, id, d)
                }
            });
            b.field_seed_bridges(&cells, 100);
            assert_eq!(b.field_bridge_pieces().len(), 1);
            assert_eq!(b.field_bridge_overlay(4, 4), Some((id, 1, true)));
            for (x, y, _, _) in cells {
                let c = b.terrain_grid().unwrap().get(x, y).unwrap();
                assert_eq!(c.bridge, BridgeDeck::Low);
                assert_eq!(c.bridge_elev, 0);
            }
        }
    }
}
