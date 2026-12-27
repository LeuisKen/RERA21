//! Tagged-object health threshold pulses for events 38..=43.
//! Crossing uses i64 percent math against max HP; Combat requires `is_combat`.

use std::collections::HashMap;

/// First / Half / Quarter percents shared by Combat (38..=40) and Any (41..=43).
pub(super) const HEALTH_PCTS: [i32; 3] = [100, 50, 25];

/// Bit i set ⇒ crossed `HEALTH_PCTS[i]` this change (`prev` above-or-on, `current` below).
#[inline]
pub(super) fn crossed_mask(prev: i32, current: i32, max_hp: i32) -> u8 {
    if max_hp <= 0 {
        return 0;
    }
    let prev = i64::from(prev);
    let current = i64::from(current);
    let max = i64::from(max_hp);
    let mut mask = 0u8;
    for (i, &pct) in HEALTH_PCTS.iter().enumerate() {
        let thr = i64::from(pct);
        if prev * 100 >= thr * max && current * 100 < thr * max {
            mask |= 1 << i;
        }
    }
    mask
}

/// Push `id` under an already-normalized tag without cloning when the key exists.
#[inline]
fn push_tagged(map: &mut HashMap<String, Vec<u32>>, tag: &str, id: u32) {
    if let Some(v) = map.get_mut(tag) {
        v.push(id);
    } else {
        map.insert(tag.to_owned(), vec![id]);
    }
}

/// Fill Combat / Any band maps from campaign health change tuples.
/// Only `object_tags` ids participate; one change may set multiple bands.
/// `withheld` holds the sorted indices of the changes that the tag missed.
/// Prefers in-place pushes against pre-seeded keys (no per-hit String clone).
pub(super) fn collect_health_pulses(
    changes: &[(u32, i32, i32, i32, bool)],
    withheld: &[usize],
    object_tags: &HashMap<u32, String>,
    combat: &mut [HashMap<String, Vec<u32>>; 3],
    any: &mut [HashMap<String, Vec<u32>>; 3],
) {
    for (index, &(id, prev, current, max_hp, is_combat)) in changes.iter().enumerate() {
        if withheld.binary_search(&index).is_ok() {
            continue;
        }
        let Some(tag) = object_tags.get(&id) else {
            continue;
        };
        let mask = crossed_mask(prev, current, max_hp);
        if mask == 0 {
            continue;
        }
        for (i, slot) in any.iter_mut().enumerate() {
            if mask & (1 << i) == 0 {
                continue;
            }
            push_tagged(slot, tag, id);
            if is_combat {
                push_tagged(&mut combat[i], tag, id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_half_quarter_masks_and_multi_band() {
        // Full → 20 crosses 100 / 50 / 25.
        assert_eq!(crossed_mask(100, 20, 100), 0b111);
        // Already injured: 60 → 40 only Half.
        assert_eq!(crossed_mask(60, 40, 100), 0b010);
        // Exact threshold edges: on-threshold prev counts, current must go strictly below.
        assert_eq!(crossed_mask(50, 50, 100), 0);
        assert_eq!(crossed_mask(50, 49, 100), 0b010);
        assert_eq!(crossed_mask(25, 24, 100), 0b100);
        // Lethal still has an id path: 30 → 0 crosses Quarter only.
        assert_eq!(crossed_mask(30, 0, 100), 0b100);
        // Non-positive max never pulses.
        assert_eq!(crossed_mask(10, 0, 0), 0);
        assert_eq!(crossed_mask(10, 0, -1), 0);
    }

    #[test]
    fn collect_tags_combat_any_and_ignores_untagged() {
        let mut tags = HashMap::new();
        tags.insert(1u32, "OBJ".into());
        tags.insert(2u32, "OBJ".into());
        let mut combat = [HashMap::new(), HashMap::new(), HashMap::new()];
        let mut any = [HashMap::new(), HashMap::new(), HashMap::new()];
        // Pre-seed like configure does so pushes reuse keys.
        for m in combat.iter_mut().chain(any.iter_mut()) {
            m.insert("OBJ".into(), Vec::new());
        }
        collect_health_pulses(
            &[
                (1, 100, 20, 100, true),  // combat multi-band
                (2, 100, 90, 100, false), // script first-only
                (9, 100, 0, 100, true),   // untagged ignored
                (2, 90, 10, 100, true),   // withheld from the tag
            ],
            &[3],
            &tags,
            &mut combat,
            &mut any,
        );
        assert_eq!(any[0].get("OBJ").map(Vec::as_slice), Some(&[1, 2][..]));
        assert_eq!(any[1].get("OBJ").map(Vec::as_slice), Some(&[1][..]));
        assert_eq!(any[2].get("OBJ").map(Vec::as_slice), Some(&[1][..]));
        assert_eq!(combat[0].get("OBJ").map(Vec::as_slice), Some(&[1][..]));
        assert_eq!(combat[1].get("OBJ").map(Vec::as_slice), Some(&[1][..]));
        assert_eq!(combat[2].get("OBJ").map(Vec::as_slice), Some(&[1][..]));
        assert!(!any[0].contains_key("OTHER"));
    }

    #[test]
    fn collect_reuses_preseeded_keys_without_new_tag_entries() {
        let mut tags = HashMap::new();
        tags.insert(1u32, "A".into());
        tags.insert(2u32, "B".into());
        let mut combat = [HashMap::new(), HashMap::new(), HashMap::new()];
        let mut any = [HashMap::new(), HashMap::new(), HashMap::new()];
        for m in any.iter_mut() {
            m.insert("A".into(), Vec::new());
            m.insert("B".into(), Vec::new());
        }
        collect_health_pulses(
            &[(1, 100, 40, 100, false), (2, 100, 40, 100, false)],
            &[],
            &tags,
            &mut combat,
            &mut any,
        );
        assert_eq!(any[0].len(), 2, "no extra tag keys allocated");
        assert_eq!(any[1].get("A").map(Vec::as_slice), Some(&[1][..]));
        assert_eq!(any[1].get("B").map(Vec::as_slice), Some(&[2][..]));
    }
}
