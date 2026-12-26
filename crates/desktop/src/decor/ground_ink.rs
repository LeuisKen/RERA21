//! Colours of trees, ore, walls and bridges on the small map.
//!
//! Every frame of an overlay sheet carries the colour that stands for it. Trees
//! and ore have one fixed colour each. Only cells that change are painted again.

use super::*;
use crate::terrain::radar::Radar;
use rera21_match::battle::{BridgePiece, GroundCover};

const TREE: [u8; 3] = [200, 200, 160];
const ORE: [u8; 3] = [170, 170, 130];
/// Sheet and frame of every cell under a high bridge deck.
const HIGH_DECK: (u8, usize) = (24, 0);
/// All low bridge sections use this frame.
const LOW_DECK_FRAME: usize = 1;
/// Rubble shows the tile below it in Yuri's Revenge.
const RUBBLE: u8 = 239;

#[derive(Default)]
pub(super) struct GroundInk {
    sheets: HashMap<u8, Box<[[u8; 3]]>>,
    /// Overlays of the map file other than ore.
    authored: HashMap<(i32, i32), (u8, u8)>,
    trees: HashSet<(i32, i32)>,
    ore: HashSet<(i32, i32)>,
    crates: [Option<[u8; 3]>; 2],
    /// Every cell that a change of the terrain can repaint.
    watched: Vec<(i32, i32)>,
    /// Cells painted because of a wall or crate that the map file does not have.
    built: Vec<(i32, i32)>,
    dropped: Vec<(i32, i32, bool)>,
    /// Cells whose ore appeared or ran out since the last pass.
    dirty: Vec<(i32, i32)>,
    generation: Option<Option<u32>>,
}

impl GroundInk {
    /// `load` returns the sheet of an overlay type, by name.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        yuri: bool,
        land: &Terrain,
        gaps: &[rera21_assets::map::Overlay],
        map: &Ini,
        names: &HashMap<i32, String>,
        buildable: &[bool; 256],
        crates: [Option<[u8; 3]>; 2],
        mut load: impl FnMut(&str) -> Option<Box<[[u8; 3]]>>,
    ) -> Self {
        let mut ink = Self {
            crates,
            ..Self::default()
        };
        let mut needed = *buildable;
        needed[usize::from(HIGH_DECK.0)] = true;
        for overlay in land.map.overlays.iter().chain(gaps) {
            // A high deck covers three lanes and one cell beside them.
            if is_high_bridge(i32::from(overlay.id))
                && let Some((lanes, _)) = BridgePiece::map_lanes(
                    overlay.rx,
                    overlay.ry,
                    u16::from(overlay.id),
                    overlay.data,
                )
            {
                let [(ax, ay), (bx, by), _] = lanes;
                ink.watched.extend(lanes);
                ink.watched.push((2 * ax - bx, 2 * ay - by));
            }
        }
        ink.watched.extend(gaps.iter().map(|gap| (gap.rx, gap.ry)));
        for overlay in &land.map.overlays {
            let cell = (overlay.rx, overlay.ry);
            if mineral_base_for_id(overlay.id).is_some() {
                ink.ore.insert(cell);
            } else if !(yuri && overlay.id == RUBBLE) {
                needed[usize::from(overlay.id)] = true;
                ink.authored.insert(cell, (overlay.id, overlay.data));
            }
        }
        for (cell, _) in map.section("Terrain").into_iter().flatten() {
            if let Ok(cell) = cell.trim().parse::<i32>() {
                ink.trees
                    .insert((cell.rem_euclid(1000), cell.div_euclid(1000)));
            }
        }
        ink.watched.extend(ink.authored.keys().chain(&ink.trees));
        needed
            .iter_mut()
            .zip(0..=u8::MAX)
            .filter(|(_, id)| mineral_base_for_id(*id).is_some())
            .for_each(|(needed, _)| *needed = false);
        for id in (0..=u8::MAX).filter(|&id| needed[usize::from(id)]) {
            if let Some(sheet) = names.get(&i32::from(id)).and_then(|name| load(name)) {
                ink.sheets.insert(id, sheet);
            }
        }
        ink
    }

    pub(super) fn ore_changed(&mut self, x: i32, y: i32, present: bool) {
        let changed = if present {
            self.ore.insert((x, y))
        } else {
            self.ore.remove(&(x, y))
        };
        if changed {
            self.dirty.push((x, y));
        }
    }

    fn sheet(&self, id: u8, frame: usize) -> [u8; 3] {
        self.sheets
            .get(&id)
            .and_then(|s| s.get(frame))
            .copied()
            .unwrap_or_default()
    }

    fn at(&self, session: &BattleSession, x: i32, y: i32) -> Option<[u8; 3]> {
        let cell = (x, y);
        let cover = session.ground_cover(x, y);
        if cover != GroundCover::Felled && self.trees.contains(&cell) {
            return Some(TREE);
        }
        if let Some(&(.., water)) = self.dropped.iter().find(|c| (c.0, c.1) == cell) {
            return self.crates[usize::from(water)];
        }
        let sheet = |id: u16, frame| u8::try_from(id).ok().map(|id| self.sheet(id, frame));
        match cover {
            GroundCover::HighDeck => return Some(self.sheet(HIGH_DECK.0, HIGH_DECK.1)),
            GroundCover::Wall(id, frame) => return sheet(id, usize::from(frame)),
            GroundCover::LowDeck(id) => return sheet(id, LOW_DECK_FRAME),
            GroundCover::Bare => return None,
            GroundCover::Authored | GroundCover::Felled => {}
        }
        if self.ore.contains(&cell) {
            return Some(ORE);
        }
        let &(id, data) = self.authored.get(&cell)?;
        // A wall of the map file reports itself as long as it stands.
        if session.is_wall_overlay(id) {
            return None;
        }
        let low = is_low_bridge(i32::from(id));
        Some(self.sheet(
            id,
            if low {
                LOW_DECK_FRAME
            } else {
                usize::from(data)
            },
        ))
    }

    /// Paint what has changed since the previous call.
    pub(super) fn sync(&mut self, session: &BattleSession, radar: &mut Radar) {
        let mut cells = std::mem::take(&mut self.dirty);
        let live = session.live_crates();
        let moved = live.len() != self.dropped.len()
            || live
                .iter()
                .zip(&self.dropped)
                .any(|(c, &old)| (i32::from(c.x), i32::from(c.y), c.water) != old);
        if moved {
            cells.extend(self.dropped.iter().map(|c| (c.0, c.1)));
            self.dropped.clear();
            self.dropped.extend(
                live.iter()
                    .map(|c| (i32::from(c.x), i32::from(c.y), c.water)),
            );
            cells.extend(self.dropped.iter().map(|c| (c.0, c.1)));
        }
        let generation = Some(session.ground_generation());
        if self.generation != generation {
            if self.generation.is_none() {
                cells.extend(&self.ore);
            }
            self.generation = generation;
            cells.extend(&self.watched);
            cells.append(&mut self.built);
            self.built.extend(session.built_walls());
            cells.extend(&self.built);
        }
        for &(x, y) in &cells {
            radar.cover(x, y, self.at(session, x, y));
        }
        cells.clear();
        self.dirty = cells;
    }
}
