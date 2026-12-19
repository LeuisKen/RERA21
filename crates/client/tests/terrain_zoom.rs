use rera21_client::terrain::zoom::ZoomAnchor;

fn assert_pan(actual: [f64; 2], expected: [f64; 2]) {
    for (a, b) in actual.into_iter().zip(expected) {
        assert!(
            (a - b).abs() <= 1e-9,
            "{actual:?} differs from {expected:?}"
        );
    }
}

#[test]
fn cursor_at_viewport_center_leaves_pan_unchanged() {
    let anchor = ZoomAnchor {
        viewport_origin: [100., 40.],
        viewport_size: [800., 450.],
        cursor: [500., 265.],
    };
    let pan = [12.5, -3.25];
    assert_pan(anchor.pan_after(pan, 0.75, 2.5), pan);
    assert_pan(anchor.pan_after(pan, 2.5, 0.75), pan);
}

#[test]
fn shrink_then_restore_returns_to_the_original_pan() {
    let anchor = ZoomAnchor {
        viewport_origin: [0., 0.],
        viewport_size: [640., 360.],
        cursor: [480., 90.],
    };
    let pan = [5., 7.];
    let mid = anchor.pan_after(pan, 1., 0.5);
    assert_pan(anchor.pan_after(mid, 0.5, 1.), pan);
}

#[test]
fn fractional_viewport_and_offset_origin_keep_subpixels() {
    let anchor = ZoomAnchor {
        viewport_origin: [33.5, 11.25],
        viewport_size: [701.5, 399.75],
        cursor: [200.125, 88.5],
    };
    let pan = [-1.5, 2.75];
    let from = 1.125;
    let to = 1.875;
    let center = [
        anchor.viewport_origin[0] + anchor.viewport_size[0] * 0.5,
        anchor.viewport_origin[1] + anchor.viewport_size[1] * 0.5,
    ];
    let offset = [anchor.cursor[0] - center[0], anchor.cursor[1] - center[1]];
    let expected = [
        pan[0] + offset[0] / from - offset[0] / to,
        pan[1] + offset[1] / from - offset[1] / to,
    ];
    assert_pan(anchor.pan_after(pan, from, to), expected);
}

#[test]
fn each_scale_falls_back_on_its_own_when_non_positive_or_nan() {
    let anchor = ZoomAnchor {
        viewport_origin: [140., 26.],
        viewport_size: [960., 540.],
        cursor: [800., 176.],
    };
    assert_pan(anchor.pan_after([1., 2.], 0., 0.), [1., 2.]);
    assert_pan(anchor.pan_after([0., 0.], -0., 2.), [90., -60.]);
    assert_pan(anchor.pan_after([0., 0.], 2., f64::NAN), [-90., 60.]);
}
