use rera21_client::terrain::palette::IndexedColor;

#[test]
fn black_rgb_stays_opaque_unless_index_is_zero() {
    let black = IndexedColor {
        index: 7,
        rgb: [0, 0, 0],
    };
    assert_eq!(black.rgba(None), [0, 0, 0, 255]);
    assert_eq!(black.rgba(Some([255, 0, 0])), [0, 0, 0, 255]);

    let transparent_black = IndexedColor {
        index: 0,
        rgb: [0, 0, 0],
    };
    assert_eq!(transparent_black.rgba(Some([255, 128, 64])), [0, 0, 0, 0]);
}

#[test]
fn mid_and_edge_team_shades_round_down_per_channel() {
    let mid = IndexedColor {
        index: 23,
        rgb: [9, 9, 9],
    };
    // Brightness for index 23 is 148.
    assert_eq!(mid.rgba(Some([255, 1, 254])), [148, 0, 147, 255]);

    let brightest = IndexedColor {
        index: 16,
        rgb: [1, 2, 3],
    };
    assert_eq!(brightest.rgba(Some([255, 255, 255])), [252, 252, 252, 255]);

    let darkest = IndexedColor {
        index: 31,
        rgb: [200, 200, 200],
    };
    assert_eq!(darkest.rgba(Some([255, 255, 255])), [32, 32, 32, 255]);
    assert_eq!(darkest.rgba(Some([0, 0, 0])), [0, 0, 0, 255]);
}

#[test]
fn team_remap_does_not_touch_neighbors_of_the_shade_band() {
    let below = IndexedColor {
        index: 15,
        rgb: [10, 20, 30],
    };
    let above = IndexedColor {
        index: 32,
        rgb: [40, 50, 60],
    };
    let team = Some([255, 128, 64]);
    assert_eq!(below.rgba(team), [10, 20, 30, 255]);
    assert_eq!(above.rgba(team), [40, 50, 60, 255]);
    assert_eq!(below.rgba(None), [10, 20, 30, 255]);
}
