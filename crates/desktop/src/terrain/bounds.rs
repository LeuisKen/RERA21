//! How far the camera may move over the open part of the map.

use rera21_match::battle::MapView;

/// Half a cell on the screen.
const HALF: (i32, i32) = (30, 15);
/// The view starts this many half rows above the row of the first open cell,
/// which leaves room for ground that is drawn higher up. World positions count
/// from the middle of a cell.
const HEAD: i32 = 6;
/// Extra height below the last open row, in pixels.
const FOOT: i32 = 135;

/// Lowest and highest world position for the centre of a field of
/// `field` pixels. An axis that is shorter than the field has one position.
pub(super) fn camera_limits(view: MapView, field: (i32, i32)) -> ((i32, i32), (i32, i32)) {
    let axis = |start: i32, len: i32, field: i32| {
        let field = field.max(1);
        let low = start.saturating_add(field / 2);
        let high = low.saturating_add(len).saturating_sub(field);
        if high < low {
            let middle = ((i64::from(low) + i64::from(high)) / 2) as i32;
            return (middle, middle);
        }
        (low, high)
    };
    let x = axis(
        HALF.0 * (2 * view.x - view.map.0),
        2 * HALF.0 * view.w,
        field.0,
    );
    let y = axis(
        HALF.1 * (view.map.0 + 2 * view.y - HEAD),
        2 * HALF.1 * view.h + FOOT,
        field.1,
    );
    ((x.0, y.0), (x.1, y.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_reaches_every_border_of_the_open_area() {
        // The opening area of the first Soviet mission.
        let view = MapView::new((58, 140), [4, 29, 52, 60]);
        let (low, high) = camera_limits(view, (1112, 928));
        assert_eq!(low, (556 - 1500, 464 + 15 * 110));
        assert_eq!(high, (low.0 + 60 * 52 - 1112, low.1 + 30 * 60 + 135 - 928));
    }

    /// Both corners were read from the reference client in the first Allied
    /// mission. Its picture coordinates start half a cell further down.
    #[test]
    fn camera_stops_at_the_corners_of_the_first_allied_mission() {
        let view = MapView::new((65, 120), [12, 5, 47, 100]);
        let (low, high) = camera_limits(view, (1112, 928));
        let corner = |(x, y): (i32, i32)| (x - 556, y - 464 + 15);
        assert_eq!(corner(low), (-1230, 1050));
        assert_eq!(corner(high), (478, 3257));
    }

    #[test]
    fn short_axis_keeps_the_camera_centred() {
        let view = MapView::new((50, 50), [4, 4, 10, 40]);
        let (low, high) = camera_limits(view, (1112, 928));
        assert_eq!(low.0, high.0);
        assert_eq!(low.0, 30 * (8 - 50) + 300);
        assert!(low.1 < high.1);
        let huge = camera_limits(view, (i32::MAX / 8, i32::MAX / 8));
        assert_eq!(huge.0, huge.1);
    }
}
