use rera21_assets::model::bounds::Bounds;

#[test]
fn extrema_only_at_last_and_all_negative() {
    let points = [[0., 0., 0.], [1., 1., 1.], [-2., 3., -4.]];
    assert_eq!(
        Bounds::from_positions(&points),
        Some(Bounds {
            min: [-2., 0., -4.],
            max: [1., 3., 1.],
        })
    );

    let negative = [[-1., -2., -3.], [-4., -5., -6.], [-0.5, -1., -2.]];
    assert_eq!(
        Bounds::from_positions(&negative),
        Some(Bounds {
            min: [-4., -5., -6.],
            max: [-0.5, -1., -2.],
        })
    );
}

#[test]
fn single_point_and_infinity_rejected() {
    assert_eq!(
        Bounds::from_positions(&[[7., -3., 1.5]]),
        Some(Bounds {
            min: [7., -3., 1.5],
            max: [7., -3., 1.5],
        })
    );
    assert_eq!(
        Bounds::from_positions(&[[1., 2., 3.], [f32::INFINITY, 0., 0.]]),
        None
    );
    assert_eq!(Bounds::from_positions(&[[0., f32::NEG_INFINITY, 1.]]), None);
}
