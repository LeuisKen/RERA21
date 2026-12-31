use super::*;
use alloc::vec;

fn map() -> Battle {
    Battle::new(12, 12, Vec::new(), vec![false; 144])
}

#[test]
fn bridge_sync_tracks_damage_and_collapse_by_coordinate_without_changing_save_stamps() {
    let mut a = map();
    let mut b = map();
    let mut rows: Vec<_> = (2..=8).map(|x| (x, 5, 24, 0)).collect();
    a.field_seed_bridges(&rows, 1000);
    rows.reverse();
    b.field_seed_bridges(&rows, 1000);
    let intact = a.sync_stamp();
    let save = a.save_stamp();
    assert_eq!(intact, b.sync_stamp());
    assert!(!a.field_damage_bridge_cell(5, 5));
    let cracked = a.sync_stamp();
    assert_ne!(intact, cracked);
    assert_eq!(a.save_stamp(), save);
    assert!(!b.field_damage_bridge_cell(5, 5));
    assert_eq!(cracked, b.sync_stamp());
    assert!(a.field_damage_bridge_cell(5, 5));
    let gap = a.sync_stamp();
    assert_ne!(gap, intact);
    assert_ne!(gap, cracked);
    assert!(b.field_damage_bridge_cell(5, 5));
    assert_eq!(gap, b.sync_stamp());
    assert_eq!(a.field_repair_bridge(1, 5, 1000), 1);
    assert_ne!(a.sync_stamp(), gap);
    assert_eq!(b.field_repair_bridge(1, 5, 1000), 1);
    assert_eq!(a.sync_stamp(), b.sync_stamp());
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

#[test]
fn repairing_a_gap_also_restores_distant_cracked_rows() {
    for (overlay, high) in [(74, false), (205, false), (24, true), (237, true)] {
        let mut b = map();
        let cells = (1..=10)
            .map(|x| {
                let id = if high {
                    overlay
                } else {
                    overlay
                        + match x {
                            1 => 20,
                            10 => 18,
                            _ => 0,
                        }
                };
                (x, 5, id, u8::from(!high))
            })
            .collect::<Vec<_>>();
        b.field_seed_bridges(&cells, 1);
        for x in [2, 9] {
            assert!(!b.field_damage_bridge_cell(x, 5));
        }
        assert!(!b.field_bridge_repairable(0, 5));
        assert!(b.field_destroy_bridge_at(5, 5));
        assert!(b.engineer_restore_span(0, 5));
        assert!(b.field_bridge_pieces().iter().all(|p| p.hp == p.max_hp));
        for x in [2, 9] {
            assert!(!b.field_damage_bridge_cell(x, 5));
        }
        assert!(!b.field_bridge_repairable(0, 5));
    }
}

#[test]
fn repairing_a_gap_refreshes_the_intact_neighbours_of_cracked_rows() {
    for base in [74, 205] {
        for x_axis in [true, false] {
            let mut b = map();
            let xy = |row| if x_axis { (row, 5) } else { (5, row) };
            let offset = if x_axis { 0 } else { 9 };
            let cells = (1..=11)
                .map(|row| {
                    let (x, y) = xy(row);
                    let pose = match row {
                        1 => {
                            if x_axis {
                                20
                            } else {
                                22
                            }
                        }
                        11 => {
                            if x_axis {
                                18
                            } else {
                                24
                            }
                        }
                        2 => offset + 1,
                        _ => offset,
                    };
                    (x, y, base + pose, 1)
                })
                .collect::<Vec<_>>();
            b.field_seed_bridges(&cells, 1);
            let damage = |b: &mut Battle, row| {
                let (x, y) = xy(row);
                b.field_damage_bridge_cell(x, y)
            };
            let overlay = |b: &Battle, row| {
                let (x, y) = xy(row);
                b.field_bridge_overlay(x, y)
            };

            // Two cracked rows leave their intact middle neighbour looking
            // cracked, and their outer neighbours looking partly cracked.
            for row in [7, 9] {
                assert!(!damage(&mut b, row));
            }
            let (hx, hy) = xy(0);
            assert!(!b.field_bridge_repairable(hx, hy));
            assert_eq!(overlay(&b, 8), Some((base + offset + 6, 1, true)));
            let (x, y) = xy(4);
            assert!(b.field_destroy_bridge_at(x, y));
            // The repair happens later, after the ordinary bridge tick has
            // flushed pending updates from the original damage.
            b.tick_bridges();

            assert!(b.engineer_restore_span(hx, hy));
            b.tick_bridges();
            assert!(b.field_bridge_pieces().iter().all(|p| p.hp == p.max_hp));
            let stale = [6, 8, 10].map(|row| overlay(&b, row));
            let untouched = overlay(&b, 2);
            let collapsed = damage(&mut b, 8);
            assert_eq!(
                (stale, untouched, collapsed),
                (
                    [Some((base + offset, 1, true)); 3],
                    Some((base + offset + 1, 1, true)),
                    false
                ),
                "material {base}, x axis {x_axis}: repair must clear neighbour poses, preserve unrelated texture, and allow the first hit"
            );
            assert_eq!(overlay(&b, 8), Some((base + offset + 6, 1, true)));
            assert!(damage(&mut b, 8));
        }
    }
}

#[test]
fn terrain_limits_allow_an_empty_or_single_row_crossing_to_be_rebuilt() {
    for x_axis in [true, false] {
        for count in [1, 6] {
            let mut b = map();
            let xy = |a| if x_axis { (a, 5) } else { (5, a) };
            let mut grid = crate::map::terrain::Grid::default();
            grid.resize(12, 12);
            let (hx, hy) = xy(2);
            let (ex, ey) = xy(3 + count);
            grid.get_mut(hx, hy).unwrap().z = HIGH_DECK_LEVELS;
            grid.get_mut(ex, ey).unwrap().z = HIGH_DECK_LEVELS;
            assert!(b.bind_terrain(grid));
            let (x, y) = xy(3);
            let (u, v) = xy(2 + count);
            let spec = BridgeSpec {
                start_x: x as i16,
                start_y: y as i16,
                end_x: u as i16,
                end_y: v as i16,
                kind: super::super::BridgeKind::Wood,
                high: true,
                x_axis,
            };
            let (id, frame) = spec.deck_overlay();
            let overlay = [(x, y, id, frame)];
            b.field_seed_bridges(if count == 1 { &overlay } else { &[] }, 123);
            b.field_seed_bridge_spans(&[BridgeSpec {
                end_x: spec.end_x + 1,
                ..spec
            }
            .into()]);
            assert!(!b.can_sabotage_span(hx, hy));
            let before_banks = b.sync_stamp();
            b.field_seed_bridge_spans(&[spec.into(), spec.into()]);
            assert_eq!(b.field.bridges.spans.len(), 1);
            assert_ne!(b.sync_stamp(), before_banks);
            let with_banks = b.sync_stamp();
            b.field_seed_bridge_spans(&[spec.into()]);
            assert_eq!(b.sync_stamp(), with_banks);
            assert_eq!(
                b.field_bridge_gaps().count(),
                if count == 1 { 0 } else { count as usize }
            );
            if count == 1 {
                assert!(!b.field_bridge_repairable(hx, hy));
                assert!(b.can_sabotage_span(hx, hy));
                b.sabotage_bridge(hx, hy);
            }
            assert!(b.engineer_restore_span(ex, ey));
            assert!(b.field_bridge_gaps().next().is_none());
            assert!(
                b.field_bridge_pieces()
                    .iter()
                    .all(|p| p.hp == 123 && p.authored)
            );
            assert!(!b.engineer_restore_span(hx, hy));
            assert_eq!(b.field_bridge_pieces().len(), count as usize);
            if count == 1 {
                assert_eq!(b.field_bridge_overlay(x, y), Some((id, frame, true)));
                assert!(!b.field_damage_bridge_cell(x, y));
                assert_eq!(b.field_bridge_overlay(x, y), Some((id, frame + 6, true)));
            }
        }
    }
}

#[test]
fn repair_across_a_raised_pier_preserves_the_permanent_road() {
    for x_axis in [true, false] {
        let mut b = map();
        let mut grid = crate::map::terrain::Grid::default();
        grid.resize(12, 12);
        let at = |i| if x_axis { (i, 5) } else { (5, i) };
        for n in [1, 5, 6, 10] {
            let (x, y) = at(n);
            grid.get_mut(x, y).unwrap().z = HIGH_DECK_LEVELS;
        }
        assert!(b.bind_terrain(grid));
        b.field_seed_bridges(&[], 123);
        let (x, y) = at(2);
        let (u, v) = at(9);
        let span = BridgeSpec {
            start_x: x as i16,
            start_y: y as i16,
            end_x: u as i16,
            end_y: v as i16,
            kind: super::super::BridgeKind::Concrete,
            high: true,
            x_axis,
        };
        b.field_seed_bridge_spans(&[span.into()]);
        assert_eq!(b.field_bridge_gaps().count(), 0);
        let piers = [5, 6]
            .into_iter()
            .map(at)
            .map(|(a, b)| (a as i16, b as i16))
            .collect();
        b.field_seed_bridge_spans(&[BridgeSite { span, piers }]);
        assert_eq!(b.field_bridge_gaps().count(), 6);
        let (a, c) = at(1);
        let (d, e) = at(10);
        assert_eq!(b.field_repair_bridge(a, c, 123), 6);
        assert!(!b.field_bridge_repairable(d, e));
        for n in 2..=9 {
            let (x, y) = at(n);
            assert_eq!(b.field_bridge_overlay(x, y).is_some(), n != 5 && n != 6);
        }
        b.sabotage_bridge(d, e);
        assert_eq!(b.field_repair_bridge(d, e, 123), 6);
        assert_eq!(b.field_bridge_pieces().len(), 6);
        assert!(!b.field_bridge_repairable(a, c));
    }
}
