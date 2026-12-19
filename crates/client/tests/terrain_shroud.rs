use rera21_client::terrain::shroud::ShroudPatch;

fn bits(mask: u8) -> [bool; 4] {
    [1, 2, 4, 8].map(|bit| mask & bit != 0)
}

fn patch(center: bool, edges: u8, corners: u8) -> ShroudPatch {
    ShroudPatch {
        center,
        edges: bits(edges),
        corners: bits(corners),
    }
}

#[test]
fn every_neighborhood_combination_is_defined() {
    for center in [false, true] {
        for edges in 0..16u8 {
            for corners in 0..16u8 {
                let frame = patch(center, edges, corners).frame();
                assert!(
                    frame <= 46,
                    "center={center} edges={edges} corners={corners} -> {frame}"
                );
            }
        }
    }
}

#[test]
fn overlapping_corners_collapse_under_covering_edges() {
    // North and east both claim the shared NE corner; leftover SW keeps 18.
    assert_eq!(patch(false, 0b0011, 0b1111).frame(), 18);
    // Opposite edges clear every corner, leaving the edge bitmask.
    assert_eq!(patch(false, 0b0101, 0b1111).frame(), 0b0101);
    assert_eq!(patch(false, 0b1111, 0b1111).frame(), 15);
}

#[test]
fn mixed_frames_rotate_with_the_neighborhood() {
    let mut sample = patch(false, 0b0001, 0b0100);
    for expected in [16u8, 17, 19, 21] {
        assert_eq!(sample.frame(), expected);
        sample.edges.rotate_right(1);
        sample.corners.rotate_right(1);
    }

    let mut adjacent = patch(false, 0b0011, 0b1000);
    for expected in [18u8, 20, 23, 22] {
        assert_eq!(adjacent.frame(), expected);
        adjacent.edges.rotate_right(1);
        adjacent.corners.rotate_right(1);
    }
}

#[test]
fn full_corner_ring_and_explored_center_use_the_atlas_top() {
    assert_eq!(patch(false, 0, 0b1111).frame(), 46);
    assert_eq!(patch(true, 0, 0).frame(), 15);
    assert_eq!(patch(true, 0b1111, 0b1111).frame(), 15);
}
