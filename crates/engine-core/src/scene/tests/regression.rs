use super::*;

fn layers(
    poses: &[Pose],
    units: &[UnitDto],
    shrouded: &[(Pose, UnitDto)],
    deck: &[u32],
) -> (Vec<u32>, usize) {
    let art = Art::bare_beams_host();
    let (order, first_above) = visible_order(poses, units, shrouded, &art, (VIEW_W, VIEW_H), |u| {
        deck.contains(&u.id)
    });
    let ids = order
        .iter()
        .map(|(pose, unit)| {
            assert_eq!(pose.id, unit.id, "pose paired with another unit");
            unit.id
        })
        .collect();
    (ids, first_above)
}

fn body(id: u32, kind: u8) -> UnitDto {
    unit(id, SIDE_PLAYER, kind, 0, 0, "X")
}

fn flyer(id: u32, air_height: u32) -> UnitDto {
    UnitDto {
        air_height,
        ..body(id, KIND_VEHICLE)
    }
}

fn hidden(id: u32, at: (i32, i32)) -> (Pose, UnitDto) {
    (Pose::of_structure(id, at), body(id, KIND_BASE))
}

#[test]
fn mixed_layers_do_not_depend_on_pose_order_or_gaps() {
    let mut units = [
        body(2, KIND_VEHICLE),
        body(3, KIND_BASE),
        flyer(5, 500),
        body(6, KIND_INFANTRY),
        flyer(8, AIR_LAYER - 1),
        flyer(9, AIR_LAYER),
        body(11, KIND_INFANTRY),
        body(12, KIND_VEHICLE),
        body(14, KIND_VEHICLE),
        body(15, KIND_BASE),
        body(20, KIND_VEHICLE), // no pose
    ];
    units[2].hp = 0;
    units[7].hp = 0;
    let edge = -UNIT_VIEW_PAD - 1;
    let mut poses = [
        pick_pose(2, 20, 60),
        pick_pose(3, 20, 40),
        pick_pose(4, 20, 45), // no unit
        pick_pose(5, 20, 20),
        pick_pose(6, 20, 90),
        pick_pose(7, 20, 45), // no unit
        pick_pose(8, 20, 50),
        pick_pose(9, 20, 10),
        pick_pose(11, 20, 60),
        pick_pose(12, 20, 30),
        pick_pose(14, edge, 40), // culled; the building there is not
        pick_pose(15, edge, 40),
    ];
    // One ties with ground bodies on both sides of its id.
    let shrouded = [hidden(10, (20, 60)), hidden(1, (10, 40))];
    let expected = (vec![15, 1, 3, 2, 10, 11, 6, 8, 9], 6);
    for turn in 0..poses.len() {
        assert_eq!(
            layers(&poses, &units, &shrouded, &[6, 12]),
            expected,
            "rotation {turn}"
        );
        poses.reverse();
        assert_eq!(
            layers(&poses, &units, &shrouded, &[6, 12]),
            expected,
            "reversed rotation {turn}"
        );
        poses.reverse();
        poses.rotate_left(1);
    }
}

#[test]
fn shared_pivots_put_a_sortie_first_only_on_a_surface() {
    let mut units = [
        body(1, KIND_VEHICLE),
        body(2, KIND_VEHICLE),
        flyer(3, AIR_LAYER),
        flyer(4, AIR_LAYER + 500),
        flyer(5, 1),
        body(6, KIND_VEHICLE),
        body(7, KIND_VEHICLE),
    ];
    for i in [1, 3, 6] {
        units[i].sortie = true;
    }
    let poses = [1, 2, 3, 4, 5, 6, 7].map(|id| pick_pose(id, 30, 30));
    // Unit 5 has left the deck it is over, so it belongs to the low air layer.
    assert_eq!(
        layers(&poses, &units, &[], &[1, 2, 5]),
        (vec![7, 6, 2, 1, 5, 3, 4], 2)
    );
}

#[test]
fn first_above_counts_only_drawn_ground_bodies() {
    let mut units = [body(1, KIND_VEHICLE), body(2, KIND_VEHICLE), flyer(3, 500)];
    units[1].hp = 0;
    let above_view = -UNIT_VIEW_PAD - 20;
    let poses = [
        pick_pose(1, 20, above_view),
        pick_pose(2, 20, 20),
        pick_pose(3, 20, above_view), // only the shadow reaches the view
    ];
    let shrouded = [hidden(9, (20, 40))];
    assert_eq!(layers(&[], &units, &[], &[]), (vec![], 0));
    assert_eq!(layers(&poses[..2], &units, &[], &[]), (vec![], 0));
    assert_eq!(layers(&poses, &units, &[], &[]), (vec![3], 0));
    assert_eq!(layers(&poses, &units, &shrouded, &[]), (vec![9, 3], 1));
}

#[test]
fn buildings_leave_the_ground_layer_at_their_own_margin() {
    let units = [
        body(1, KIND_BASE),
        body(2, KIND_BASE),
        body(3, KIND_VEHICLE),
        body(4, KIND_BASE),
        body(5, KIND_BASE),
    ];
    let pad = building_view_pad(1, 1, 0);
    let poses = [
        pick_pose(1, -pad, 20),
        pick_pose(2, -pad - 1, 20),
        pick_pose(3, -pad, 20),
        pick_pose(4, VIEW_W + pad, 20),
        pick_pose(5, VIEW_W + pad + 1, 20),
    ];
    assert_eq!(layers(&poses, &units, &[], &[]), (vec![1, 4], 2));
}

#[test]
fn masked_aircraft_and_bridge_traffic_share_depth_but_cannot_be_picked() {
    let poses = [pick_pose(1, 20, 40)];
    let units = [body(1, KIND_VEHICLE)];
    let masked = [
        (pick_pose(2, 20, 30), flyer(2, AIR_LAYER)),
        (pick_pose(3, 20, 60), body(3, KIND_VEHICLE)),
    ];
    assert_eq!(layers(&poses, &units, &masked, &[3]), (vec![1, 3, 2], 1));
    let art = Art::bare_beams_host();
    let (order, _) = visible_order(&poses, &units, &masked, &art, (VIEW_W, VIEW_H), |u| {
        u.id == 3
    });
    let mut input = Input::default();
    input.hover = (20, 60);
    let mut hover = HoverPick::new(&input, (VIEW_W, VIEW_H));
    hover.rank_ground(1, &order, 0);
    assert!(hover.front.is_none());
    hover.front = Some(2);
    assert!(
        hover
            .resolve(&order, &HashMap::new(), &HashSet::new(), |_, _, _| true)
            .is_none()
    );
}
