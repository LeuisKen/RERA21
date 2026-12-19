use rera21_render_api::view::pose::PoseSample;

#[test]
fn negative_coordinates_scale_by_256() {
    let pose = PoseSample {
        id: 1,
        xyz: [-256, -512, -128],
        yaw_turn: 0,
        eye_height: 0,
    };
    let entity = pose.to_view();
    assert_eq!(entity.id, 1);
    assert_eq!(entity.position, [-1., -2., -0.5]);
    assert_eq!(entity.eye_height, 0.);
    assert!((entity.yaw_radians).abs() < 0.00001);
    assert_eq!(pose.xyz[0], -256);
}

#[test]
fn near_full_circle_yaw() {
    let pose = PoseSample {
        id: 9,
        xyz: [0, 0, 0],
        yaw_turn: 65_535,
        eye_height: 256,
    };
    let entity = pose.to_view();
    let expected = (65_535f32 / 65536.0) * core::f32::consts::TAU;
    assert!((entity.yaw_radians - expected).abs() < 0.00001);
    assert_eq!(entity.eye_height, 1.);
    assert_eq!(entity.position, [0., 0., 0.]);
}
