use super::*;
use crate::motion::Motion;

#[test]
fn candidate_pass_preserves_full_geometry_and_depth_across_pans() {
    let land = crate::terrain::test_terrain_with_map(
        192,
        192,
        [0, 0, 192, 192],
        vec![(97, 96, 5, 0), (98, 96, 2, 0)],
    );
    let art = Art::bare_beams_host();
    let mut motion = Motion::default();
    let mut list = DrawList::default();
    let on_deck = |u: &UnitDto| u.id % 7 == 1;
    let mut all = Vec::new();
    for id in 1u32..=1024 {
        let kind = match id % 13 {
            0 => KIND_BASE,
            1..=5 => KIND_INFANTRY,
            _ => KIND_VEHICLE,
        };
        let x = 36 + ((id - 1) % 32 * 4) as i32;
        let y = 36 + ((id - 1) / 32 * 4) as i32;
        let mut u = unit(id, SIDE_PLAYER, kind, x, y, "X");
        if id.is_multiple_of(29) {
            u.hp = 0;
        }
        u.sortie = id % 5 == 1;
        if kind != KIND_BASE {
            u.air_height = [0, 0, 1, AIR_LAYER - 1, AIR_LAYER, 500][id as usize % 6];
        }
        all.push(u);
    }
    motion.update(&state_with(all.clone(), vec![]));
    for u in &mut all {
        if u.kind != KIND_BASE {
            u.x += 1;
            u.stride = 4;
            u.stride_age = 1;
        }
    }
    let state = state_with(all, vec![]);
    motion.update_with_deck_fn(&state, |id, _, _| if id % 7 == 1 { 4 } else { 0 });
    let units = Snapshot::from(&state).unwrap().units;
    let center = land.world(96, 96);
    for size in [(684, 464), (1368, 928), (2736, 1856)] {
        for dx in [-3200, -600, 0, 640, 3200, 0] {
            let cam = (center.0 + dx, center.1);
            for alpha in [0.0, 0.5, 1.0] {
                let full = motion.poses(&state, &land, cam, alpha);
                motion.sample_frame(
                    &state,
                    &land,
                    cam,
                    alpha,
                    None,
                    (&mut list.samples, Some(size.0)),
                );
                let poses = std::mem::take(&mut list.samples.poses);
                assert_eq!(poses, full);
                assert!(list.samples.candidates.len() < poses.len());
                let mut expected = Vec::new();
                for p in &full {
                    let u = unit_by_id(units, p.id).unwrap();
                    if unit_in_view(u, p.x, p.y, &art, size) {
                        let layer = match u.air_height {
                            0 => u8::from(on_deck(u)),
                            h if h < AIR_LAYER => 2,
                            _ => 3,
                        };
                        expected.push((layer, depth_key(p, layer < 2 && u.sortie), u.id));
                    }
                }
                expected.sort();
                let (order, above) = list.sort(
                    Roster {
                        poses: &poses,
                        units,
                        shrouded: &[],
                    },
                    &art,
                    size,
                    on_deck,
                );
                assert_eq!(above, expected.partition_point(|v| v.0 == 0));
                assert_eq!(order.indices.len(), expected.len());
                for ((p, u), (_, _, id)) in order.iter().zip(expected) {
                    assert_eq!((p.id, u.id), (id, id));
                }
                list.recycle(order);
                list.samples.poses = poses;
            }
        }
    }
}

#[test]
fn resampling_reuses_capacity_and_does_not_retain_a_prior_snapshot() {
    let land = crate::terrain::test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![]);
    let state = state_with(vec![unit(1, 0, KIND_INFANTRY, 8, 8, "X")], vec![]);
    let mut motion = Motion::default();
    motion.update(&state);
    let mut list = DrawList::default();
    let sample = |list: &mut DrawList, dx| {
        motion.sample_frame(
            &state,
            &land,
            (dx, 0),
            0.0,
            None,
            (&mut list.samples, Some(VIEW_W)),
        );
    };
    sample(&mut list, 0);
    let old = (
        list.samples.poses.as_ptr(),
        list.samples.candidates.as_ptr(),
    );
    assert_eq!(list.samples.candidates.len(), 1);
    sample(&mut list, 2 * VIEW_W);
    assert!(list.samples.candidates.is_empty());
    assert_eq!(list.samples.poses[0].id, 1);
    sample(&mut list, 0);
    assert_eq!(list.samples.candidates.len(), 1);
    assert_eq!(
        old,
        (
            list.samples.poses.as_ptr(),
            list.samples.candidates.as_ptr()
        )
    );
}

#[test]
fn repeating_a_draw_rebuilds_only_the_current_shrouded_layer() {
    let art = Art::bare_beams_host();
    let units = [unit(3, 0, KIND_INFANTRY, 1, 1, "X")];
    let poses = [pick_pose(3, 30, 80)];
    let hidden = [(
        Pose::of_structure(9, (10, 40)),
        unit(9, 1, KIND_BASE, 2, 2, "Y"),
    )];
    let mut list = DrawList::default();
    list.samples.candidates.push(PoseIndex { pose: 0, unit: 0 });
    for shrouded in [&hidden[..], &hidden, &[], &hidden] {
        let (order, first_above) = list.sort(
            Roster {
                poses: &poses,
                units: &units,
                shrouded,
            },
            &art,
            (VIEW_W, VIEW_H),
            |_| false,
        );
        assert_eq!(first_above, shrouded.len() + 1);
        assert_eq!(order.at(first_above - 1).1.id, 3);
        if !shrouded.is_empty() {
            assert_eq!(order.at(0).1.id, 9);
        }
        list.recycle(order);
        assert_eq!(list.samples.candidates.len(), 1);
    }
}
