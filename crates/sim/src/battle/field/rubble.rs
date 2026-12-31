//! A ruin occupies overlay cells, never a unit slot. Keep the original type
//! only at its north corner so the ground pass draws a single sheet.
use super::{BTreeMap, Battle, FieldOverlay, Vec};
use crate::battle::SyncStamp;

#[derive(Default)]
pub(super) struct Rubble {
    overlay: Option<u16>,
    // A cell edit can remove the art anchor without clearing the other
    // overlay cells. Keep the common empty-map test independent of sites.
    cells: usize,
    footprints: Vec<Option<(i32, i32)>>,
    // Row first for viewport queries and a stable synchronization order.
    sites: BTreeMap<(i16, i16), u16>,
}

impl Battle {
    /// Bind only types that leave rubble. Do not consult local graphics when
    /// deciding what the map contains.
    pub fn field_bind_rubble(&mut self, overlay: u16, profiles: &[(u16, (i32, i32))]) {
        let table = &mut self.field.rubble;
        table.overlay = Some(overlay);
        table.cells = self
            .field
            .overlays
            .iter()
            .filter(|t| t.overlay_id == overlay)
            .count();
        table.footprints.clear();
        for &(index, size) in profiles {
            let i = usize::from(index);
            if i >= table.footprints.len() {
                table.footprints.resize(i + 1, None);
            }
            table.footprints[i] = Some(size);
        }
    }

    pub(in crate::battle) fn leave_rubble(&mut self, ui: usize) {
        if let Some(index) = self.agents[ui].catalog_index {
            let unit = self.units[ui];
            self.field_place_rubble(index, unit.x, unit.y);
        }
    }

    /// Both a zero-strength map row and a lethal hit leave the same ground.
    pub fn field_place_rubble(&mut self, index: u16, x: i32, y: i32) -> bool {
        let table = &self.field.rubble;
        let (Some(overlay_id), Some(&Some((w, h)))) =
            (table.overlay, table.footprints.get(usize::from(index)))
        else {
            return false;
        };
        if w <= 0
            || h <= 0
            || !self.in_bounds(x, y)
            || !self.in_bounds(x.saturating_add(w - 1), y.saturating_add(h - 1))
            || x + (w - 1) > i32::from(i16::MAX)
            || y + (h - 1) > i32::from(i16::MAX)
        {
            return false;
        }
        for row in y..y + h {
            for col in x..x + w {
                self.field_add_overlay(FieldOverlay {
                    x: col as i16,
                    y: row as i16,
                    overlay_id,
                    value: 0,
                    wall_hp: 0,
                });
            }
        }
        self.field.rubble.sites.insert((y as i16, x as i16), index);
        true
    }

    pub(in crate::battle) fn rubble_at(&self, x: i32, y: i32) -> bool {
        let table = &self.field.rubble;
        table.cells != 0
            && self
                .field
                .overlay_at
                .get(&(x as i16, y as i16))
                .is_some_and(|&i| Some(self.field.overlays[i].overlay_id) == table.overlay)
    }

    pub(super) fn note_rubble(&mut self, id: u16) {
        if self.field.rubble.overlay == Some(id) {
            self.field.rubble.cells += 1;
            self.invalidate_construction();
        }
    }

    pub(super) fn forget_rubble(&mut self, tile: FieldOverlay) {
        if self.field.rubble.overlay == Some(tile.overlay_id) {
            self.field.rubble.cells -= 1;
            self.field.rubble.sites.remove(&(tile.y, tile.x));
            self.invalidate_construction();
        }
    }

    /// Yield (anchor x, anchor y, catalog index) inside an inclusive rectangle.
    pub fn field_rubble(
        &self,
        min: (i32, i32),
        max: (i32, i32),
    ) -> impl Iterator<Item = (i32, i32, u16)> + '_ {
        let row = |y: i32| y.clamp(0, i32::from(i16::MAX)) as i16;
        let first = row(min.1);
        let last = row(max.1).max(first);
        self.field
            .rubble
            .sites
            .range((first, 0)..=(last, i16::MAX))
            .filter_map(move |(&(y, x), &index)| {
                let (x, y) = (i32::from(x), i32::from(y));
                (x >= min.0 && x <= max.0 && y >= min.1 && y <= max.1).then_some((x, y, index))
            })
    }

    pub(in crate::battle) fn stamp_rubble(&self, state: &mut SyncStamp) {
        for (&(y, x), &index) in &self.field.rubble.sites {
            state.point((i32::from(x), i32::from(y)));
            state.word(u32::from(index));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_BASE, SIDE_PLAYER, Unit};
    use alloc::vec;

    fn site(index: u16) -> Battle {
        let base = Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_BASE,
            x: 1,
            y: 1,
            hp: 100,
        };
        let mut b = Battle::new(6, 5, vec![base], vec![false; 30]);
        b.set_campaign(true);
        assert!(b.reserve_structure(1, 3, 2));
        b.agents[0].catalog_index = Some(index);
        b.field_bind_rubble(7, &[(2, (3, 2))]);
        b
    }

    #[test]
    fn rubble_outlives_trigger_destruction_but_does_not_block_traffic() {
        let mut b = site(2);
        b.scenario_destroy(&[1, 1]);
        assert_eq!(
            b.field_rubble((0, 0), (5, 4)).collect::<Vec<_>>(),
            vec![(1, 1, 2)]
        );
        assert_eq!(b.field_overlays().len(), 6);
        assert!(
            b.field_overlays()
                .iter()
                .all(|tile| tile.overlay_id == 7 && tile.wall_hp == 0)
        );
        assert!(b.can_place(1, 1, 3, 2));
        assert!(!b.can_build(3, 2, 1, 1));
        assert!(b.can_build(4, 2, 1, 1));
        assert!(b.field_rubble((2, 1), (5, 4)).next().is_none());
        assert!(b.field_rubble((1, 1), (1, 1)).next().is_some());
    }

    fn replacement(id: u32, x: i32, y: i32) -> Unit {
        Unit {
            id,
            x,
            y,
            side: SIDE_PLAYER,
            kind: KIND_BASE,
            hp: 500,
        }
    }

    #[test]
    fn script_still_requires_an_open_foundation_and_a_valid_id() {
        use crate::map::terrain::{Grid, LandKind};
        let mut b = site(2);
        let beacon = replacement(2, 1, 1);
        assert!(!b.create_scenario_structure(beacon, 3, 2));
        b.scenario_destroy(&[1]);
        assert!(!b.can_build(1, 1, 3, 2));
        assert!(!b.mineral_land_open(1, 1));

        b.set_mineral_present(2, 1, true);
        assert!(!b.create_scenario_structure(beacon, 3, 2));
        b.set_mineral_present(2, 1, false);
        b.reserve_hidden_cells(&[[2, 1]]);
        assert!(!b.create_scenario_structure(beacon, 3, 2));
        b.reserve_hidden_cells(&[]);
        b.set_buildable_land(LandKind::Clear, false);
        assert!(!b.create_scenario_structure(beacon, 3, 2));
        b.set_buildable_land(LandKind::Clear, true);
        assert!(!b.create_scenario_structure(beacon, 6, 2));
        assert!(b.bind_terrain(Grid::from_surface(6, 5, &[13; 30], &[0; 30]).unwrap()));
        b.terrain_grid_mut().unwrap().get_mut(2, 1).unwrap().ramp = 1;
        assert!(!b.create_scenario_structure(beacon, 3, 2));
        b.terrain_grid_mut().unwrap().get_mut(2, 1).unwrap().ramp = 0;
        assert!(!b.create_scenario_structure(replacement(0, 1, 1), 3, 2));
        assert_eq!(b.field_overlays().len(), 6);
        assert!(b.create_scenario_structure(beacon, 3, 2));
        assert!(b.field_overlays().is_empty());
        assert_eq!(b.field.rubble.cells, 0);
        assert!(b.field_rubble((0, 0), (5, 4)).next().is_none());
        assert!(b.structure_on_cell(3, 2));
        assert_eq!(b.scenario_sell(&[2]), vec![2]);
        assert!(b.can_build(1, 1, 3, 2));
    }

    #[test]
    fn trigger_clears_only_the_new_footprint_and_its_covered_anchors() {
        let mut b = site(2);
        b.scenario_destroy(&[1]);
        assert!(b.create_scenario_structure(replacement(2, 2, 1), 2, 2));
        assert_eq!(b.field.rubble.cells, 2);
        assert_eq!(b.field_rubble((0, 0), (5, 4)).next(), Some((1, 1, 2)));
        assert!(!b.create_scenario_structure(replacement(3, 1, 1), 2, 2));
        assert_eq!(b.field.rubble.cells, 2);
        assert!(b.create_scenario_structure(replacement(3, 1, 1), 1, 1));
        assert!(b.field_rubble((0, 0), (5, 4)).next().is_none());
        assert_eq!(b.field.rubble.cells, 1);
        assert!(b.rubble_at(1, 2));
    }

    #[test]
    fn trigger_moves_occupants_once_and_leaves_the_site_untouched_without_room() {
        use crate::battle::{KIND_INFANTRY, KIND_TANK};
        let movers = vec![
            Unit {
                kind: KIND_TANK,
                ..replacement(1, 1, 1)
            },
            Unit {
                kind: KIND_INFANTRY,
                ..replacement(2, 2, 1)
            },
        ];
        for width in [4, 5] {
            let mut blocked = vec![true; width * 3];
            blocked[width + 1..width * 2].fill(false);
            let mut b = Battle::new(width as i32, 3, movers.clone(), blocked);
            b.set_campaign(true);
            b.field_bind_rubble(7, &[(2, (2, 1))]);
            assert!(b.field_place_rubble(2, 1, 1));
            let before = b.sync_stamp();
            let created = b.create_scenario_structure(replacement(3, 1, 1), 2, 1);
            if width == 4 {
                assert!(!created);
                assert_eq!(b.sync_stamp(), before);
                assert_eq!(b.field_overlays().len(), 2);
            } else {
                assert!(created);
                for (i, unit) in b.units()[..2].iter().enumerate() {
                    assert_eq!((unit.x, unit.y, unit.hp), (3 + i as i32, 1, 500));
                    assert!(!b.can_build(unit.x, unit.y, 1, 1));
                }
                assert!(b.unit_sub_cell(2).is_some());
                assert!(b.field_overlays().is_empty());
            }
        }
    }

    #[test]
    fn rubble_only_follows_lethal_loss_and_is_not_duplicated() {
        let mut b = site(2);
        assert_eq!(b.power_damage(1, 99, 0, 0, false), 99);
        assert!(b.field_overlays().is_empty());
        assert!(b.power_destroy(1, 0));
        assert!(!b.power_destroy(1, 0));
        assert_eq!(b.field_rubble((0, 0), (5, 4)).next(), Some((1, 1, 2)));
        assert_eq!(b.field_overlays().len(), 6);
    }

    #[test]
    fn clearing_the_anchor_does_not_release_other_overlay_cells() {
        let mut b = site(2);
        b.scenario_destroy(&[1]);
        assert!(b.field_place_rubble(2, 1, 1));
        assert_eq!(b.field.rubble.cells, 6);
        assert!(b.field_clear_overlay(1, 1));
        assert!(b.field_rubble((0, 0), (5, 4)).next().is_none());
        assert!(b.can_build(1, 1, 1, 1));
        assert!(!b.can_build(2, 1, 1, 1));
        assert!(b.field_clear_overlay(2, 1));
        assert!(b.can_build(2, 1, 1, 1));
        assert_eq!(b.field.rubble.cells, 4);
    }

    #[test]
    fn rubble_excludes_sale_disabled_types_and_invalid_footprints() {
        let mut sold = site(2);
        assert!(sold.remove_structure(1));
        assert!(sold.field_overlays().is_empty());
        let mut plain = site(0);
        plain.scenario_destroy(&[1]);
        assert!(plain.field_overlays().is_empty());
        assert!(!plain.field_place_rubble(2, 4, 3));
        assert!(plain.field_overlays().is_empty());
        let state = plain.sync_stamp();
        assert!(plain.field_place_rubble(2, 3, 3));
        assert_ne!(state, plain.sync_stamp());
    }
}
