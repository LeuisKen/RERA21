//! Bridge limits come from matching banks even when the deck starts empty.
use super::{GroundFrame, Ini, MapTile, Terrain, TileSet};
use rera21_match::battle::{BattleSession, BridgeKind, BridgeSpec};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
struct Direction {
    x_axis: bool,
    start: bool,
    kind: BridgeKind,
}

struct Edge {
    tile: (i32, i32),
    anchor: (i32, i32),
    intact: usize,
    broken: usize,
}

#[derive(Default)]
pub(super) struct Banks {
    spans: Vec<BridgeSpec>,
    edges: Vec<Edge>,
    generation: Option<u32>,
}

#[derive(Default)]
pub(super) struct Builder {
    markers: BTreeMap<usize, Direction>,
    // Axis, row, distance along row. Two opposing banks must be consecutive.
    centers: BTreeMap<(bool, i32, i32), Direction>,
    edges: Vec<Edge>,
}

impl Builder {
    pub(super) fn new(ini: &Ini, concrete: Option<&TileSet>, wood: Option<&TileSet>) -> Self {
        let mut out = Self::default();
        for (set, kind) in [(concrete, BridgeKind::Concrete), (wood, BridgeKind::Wood)] {
            let Some(set) = set else {
                continue;
            };
            for (name, x_axis, start) in [
                ("TopLeft", true, true),
                ("BottomRight", true, false),
                ("TopRight", false, true),
                ("BottomLeft", false, false),
            ] {
                for slot in 1..=2 {
                    let Some(n) = ini
                        .get("General", &format!("Bridge{name}{slot}"))
                        .and_then(|s| s.trim().parse::<usize>().ok())
                        .filter(|n| (1..=set.count).contains(n))
                        .and_then(|n| set.first.checked_add(n - 1))
                    else {
                        continue;
                    };
                    out.markers.insert(
                        n,
                        Direction {
                            x_axis,
                            start,
                            kind,
                        },
                    );
                }
            }
        }
        out
    }

    pub(super) fn contains(&self, id: usize) -> bool {
        self.markers.contains_key(&id)
    }

    pub(super) fn record(
        &mut self,
        tile: &MapTile,
        size: (usize, usize),
        intact: usize,
        broken: Option<usize>,
    ) {
        let Some(&dir) = self.markers.get(&tile.index) else {
            return;
        };
        let (w, h) = size;
        if w == 0 || h == 0 || tile.sub / w >= h {
            return;
        }
        let x = tile.rx - (tile.sub % w) as i32 + ((w - 1) / 2) as i32;
        let y = tile.ry - (tile.sub / w) as i32 + ((h - 1) / 2) as i32;
        if (tile.rx, tile.ry) == (x, y) {
            let key = if dir.x_axis {
                (true, y, x)
            } else {
                (false, x, y)
            };
            self.centers.insert(key, dir);
        }
        if let Some(broken) = broken {
            let d = if dir.start { 1 } else { -1 };
            self.edges.push(Edge {
                tile: (tile.rx, tile.ry),
                anchor: if dir.x_axis { (x + d, y) } else { (x, y + d) },
                intact,
                broken,
            });
        }
    }

    pub(super) fn finish(self) -> Banks {
        let mut spans = Vec::new();
        let mut previous = None;
        for ((x_axis, row, along), dir) in self.centers {
            if dir.start {
                previous = Some((x_axis, row, along, dir.kind));
                continue;
            }
            let Some((axis, line, from, kind)) = previous.take() else {
                continue;
            };
            if (axis, line, kind) != (x_axis, row, dir.kind) || along <= from + 1 {
                continue;
            }
            let (Ok(row), Ok(first), Ok(last)) = (
                i16::try_from(row),
                i16::try_from(from + 1),
                i16::try_from(along - 1),
            ) else {
                continue;
            };
            let (start_x, start_y, end_x, end_y) = if x_axis {
                (first, row, last, row)
            } else {
                (row, first, row, last)
            };
            spans.push(BridgeSpec {
                start_x,
                start_y,
                end_x,
                end_y,
                kind,
                high: true,
                x_axis,
            });
        }
        Banks {
            spans,
            edges: self.edges,
            generation: None,
        }
    }
}

impl Terrain {
    pub(crate) fn bridge_spans(&self) -> &[BridgeSpec] {
        &self.banks.spans
    }
}

impl GroundFrame {
    pub(crate) fn sync_banks(&mut self, land: &mut Terrain, session: &BattleSession) {
        let banks = &mut land.banks;
        if banks.edges.is_empty() || banks.generation == session.ground_generation() {
            return;
        }
        banks.generation = session.ground_generation();
        for edge in &banks.edges {
            let Some(i) = land.by_cell.get(&edge.tile) else {
                continue;
            };
            let (x, y) = edge.anchor;
            // A crossing never built on this map still has clean banks.
            // Only the collapse of a live section tears an edge.
            let broken = session
                .bridge_overlay(x, y)
                .is_some_and(|(_, _, alive)| !alive);
            let art = if broken { edge.broken } else { edge.intact };
            if land.cells[i].art != art {
                land.cells[i].art = art;
                self.frame = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theater_numbers_pair_bank_centers_independently_of_tile_order() {
        let ini=Ini::parse(b"[General]\nBridgeTopLeft2=2\nBridgeBottomRight1=3\nBridgeTopRight1=4\nBridgeBottomLeft1=6\n[TileSet0000]\nTilesInSet=6").unwrap();
        let sets = ini.tile_sets();
        let mut b = Builder::new(&ini, None, sets.first());
        for (rx, ry, index, sub, size) in [
            (7, 4, 2, 4, (2, 5)),
            (5, 4, 1, 7, (3, 5)),
            (8, 10, 5, 2, (5, 2)),
            (8, 5, 3, 7, (5, 3)),
            (7, 11, 2, 4, (2, 5)),
        ] {
            b.record(
                &MapTile {
                    rx,
                    ry,
                    dx: 0,
                    dy: 0,
                    index,
                    sub,
                    z: 4,
                },
                size,
                0,
                None,
            );
        }
        let banks = b.finish();
        assert_eq!(banks.spans.len(), 2);
        let a = banks.spans[0];
        assert_eq!((a.start_x, a.start_y, a.end_x, a.end_y), (8, 6, 8, 9));
        let b = banks.spans[1];
        assert_eq!((b.start_x, b.start_y, b.end_x, b.end_y), (6, 4, 6, 4));
        assert!(b.x_axis && b.high && b.kind == BridgeKind::Wood);
    }
}
