//! Numbered control groups are input state. Match them to the read-only
//! selection index without reordering commands or scanning a group per unit.

use crate::canvas::{Canvas, Image};

#[cfg(test)]
fn selected_slots(ids: &[u32], groups: &[Vec<u32>; 10]) -> Vec<Option<u8>> {
    let mut slots = Vec::new();
    fill_selected_slots(ids, groups, &mut slots);
    slots
}

pub(super) fn fill_selected_slots(
    ids: &[u32],
    groups: &[Vec<u32>; 10],
    slots: &mut Vec<Option<u8>>,
) {
    slots.clear();
    if ids.is_empty() || groups.iter().all(Vec::is_empty) {
        return;
    }
    slots.resize(ids.len(), None);
    for (number, group) in groups.iter().enumerate() {
        for id in group {
            if let Ok(index) = ids.binary_search(id) {
                slots[index] = Some(number as u8);
            }
        }
    }
}

/// Draw a number once for a same-colour group even when the whole group
/// is selected. Cache only for the current world pass so palette changes
/// and newly loaded typefaces are visible on the next frame.
#[derive(Default)]
pub(super) struct Badges([Option<([u8; 4], Image)>; 10]);

impl Badges {
    pub(super) fn image(&mut self, slot: u8, color: [u8; 4]) -> Option<&Image> {
        const NUMBERS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
        let entry = self.0.get_mut(usize::from(slot))?;
        if entry.as_ref().is_none_or(|(old, _)| *old != color) {
            let mut tile = Canvas {
                labels: Default::default(),
                w: 10,
                h: 13,
                pixels: vec![0; 10 * 13 * 4],
            };
            tile.clear([0, 0, 0, 255]);
            crate::menu::font::world_label(&mut tile, NUMBERS[usize::from(slot)], 5, 1, 11, color);
            tile.outline(0, 0, 10, 13, color);
            *entry = Some((color, Image::new(tile.w, tile.h, tile.pixels)));
        }
        entry.as_ref().map(|(_, image)| image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsorted_groups_ignore_stale_ids_and_reassignment_is_immediate() {
        let mut groups: [Vec<u32>; 10] = Default::default();
        let ids = [1, 3, 5, 7, 9];
        assert!(selected_slots(&ids, &groups).is_empty());
        groups[0] = vec![9, 1, u32::MAX];
        groups[2] = vec![7, 3];
        assert!(selected_slots(&[], &groups).is_empty());
        assert_eq!(
            selected_slots(&ids, &groups),
            [Some(0), Some(2), None, Some(2), Some(0)]
        );
        groups[0].remove(0);
        groups[2].push(9);
        assert_eq!(selected_slots(&ids, &groups)[4], Some(2));
        groups[2].clear();
        assert_eq!(selected_slots(&ids, &groups)[4], None);
        assert_eq!(groups[0], [1, u32::MAX]);
    }

    #[test]
    fn labels_cover_large_groups_and_sparse_selection() {
        let mut groups: [Vec<u32>; 10] = Default::default();
        let all: Vec<u32> = (0..4096).collect();
        groups[8] = all.iter().copied().rev().collect();
        assert_eq!(selected_slots(&all, &groups), vec![Some(8); all.len()]);
        assert_eq!(
            selected_slots(&[0, 4095, 4096], &groups),
            [Some(8), Some(8), None]
        );
    }

    #[test]
    fn outlined_digit_uses_house_colour_and_distinguishes_zero() {
        let mut cache = Badges::default();
        let color = [48, 160, 70, 255];
        let zero = cache.image(0, color).unwrap().clone();
        assert_eq!((zero.w, zero.h), (10, 13));
        assert_eq!(zero.pixels[..4], color);
        let one = cache.image(1, color).unwrap();
        assert_ne!(zero.pixels, one.pixels);
        let changed = [210, 30, 10, 255];
        assert_eq!(cache.image(0, changed).unwrap().pixels[..4], changed);
        assert!(cache.image(10, color).is_none());
    }
}
