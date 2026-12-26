//! The part of the map that is open to the players.
//!
//! A map file names it as `LocalSize`, and a mission can replace it while it
//! runs. It bounds orders, the camera and the small map. The rest of the map
//! still exists, and scripts keep using it.

/// An open rectangle in map-file units: one column is a full cell width, one
/// row is a full cell height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapView {
    /// `Size` of the whole map.
    pub map: (i32, i32),
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Cells along the edge of the whole map that never open.
const EDGE: i32 = 2;
/// Rows kept free below the view for ground that is drawn higher up.
const FOOT: i32 = 6;

impl MapView {
    /// The area a scenario starts with.
    pub(super) fn from_scenario(map: &crate::mission::Sections) -> Option<Self> {
        let rect = |key| {
            let mut n = super::section_entry(map, "Map", key)?
                .split(',')
                .map(|v| v.trim().parse::<i32>().ok());
            Some([n.next()??, n.next()??, n.next()??, n.next()??])
        };
        let [_, _, width, height] = rect("Size")?;
        let size = 1..=super::MAX_MAP_AXIS;
        (size.contains(&width) && size.contains(&height)).then(|| {
            Self::new(
                (width, height),
                rect("LocalSize").unwrap_or([0, 0, width, height]),
            )
        })
    }

    /// Clip an authored rectangle `x, y, width, height` to the usable map.
    pub fn new(map: (i32, i32), [x, y, w, h]: [i32; 4]) -> Self {
        let clip = |start: i32, len: i32, size: i32| {
            let first = start.max(0);
            (
                first,
                start.saturating_add(len).min(size).saturating_sub(first),
            )
        };
        let ((x, w), (y, h)) = (clip(x, w, map.0), clip(y, h, map.1));
        let (x, y) = (x.max(EDGE), y.max(EDGE));
        Self {
            map,
            x,
            y,
            w: w.min(map.0 - x - EDGE),
            h: h.min(map.1 - y - FOOT),
        }
    }

    /// Column and row of a cell on the staggered grid. Both step by one for
    /// each half cell on the screen.
    pub fn stagger(&self, x: i32, y: i32) -> (i32, i32) {
        (x - y + self.map.0 - 1, x + y - self.map.0 - 1)
    }

    /// Whether the cell is open. Ground is tested where it is drawn, so a
    /// raised cell enters the view further down the map.
    pub fn contains(&self, x: i32, y: i32, level: u8, ramp: u8) -> bool {
        let (col, row) = self.stagger(x, y);
        let top = 2 * self.y;
        let mut lift = i32::from(level);
        // The high side of a slope still counts at the upper edge.
        if ramp != 0 && row < top + 3 + lift {
            lift += 1;
        }
        col >= 2 * self.x
            && col <= 2 * (self.x + self.w) - 2
            && row - lift >= top
            && row - lift <= top + 2 * self.h + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_edges_stay_inside_the_usable_map() {
        // The areas of the first Soviet mission.
        let map = (58, 140);
        let view = |rect| {
            let v = MapView::new(map, rect);
            [v.x, v.y, v.w, v.h]
        };
        assert_eq!(view([4, 29, 52, 60]), [4, 29, 52, 60]);
        assert_eq!(view([4, 104, 54, 33]), [4, 104, 52, 30]);
        assert_eq!(view([4, 5, 52, 84]), [4, 5, 52, 84]);
        assert_eq!(view([0, 0, 58, 140]), [2, 2, 54, 132]);
        assert_eq!(view([-4, -3, 20, 20]), [2, 2, 16, 17]);
    }

    #[test]
    fn cells_open_where_their_ground_is_drawn() {
        let view = MapView::new((58, 140), [4, 29, 52, 60]);
        let cell = |col: i32, row: i32| {
            let (diff, sum) = (col - 57, row + 59);
            ((sum + diff) / 2, (sum - diff) / 2)
        };
        let open = |(x, y), level, ramp| view.contains(x, y, level, ramp);
        assert_eq!(view.stagger(cell(8, 58).0, cell(8, 58).1), (8, 58));
        // Upper border.
        assert!(open(cell(8, 58), 0, 0));
        assert!(!open(cell(9, 57), 0, 0));
        assert!(!open(cell(8, 58), 1, 0));
        assert!(open(cell(9, 59), 1, 0));
        assert!(!open(cell(9, 59), 1, 1));
        assert!(open(cell(8, 60), 1, 1));
        // Lower border.
        assert!(open(cell(9, 179), 0, 0));
        assert!(!open(cell(8, 180), 0, 0));
        assert!(open(cell(8, 180), 1, 0));
        // Left and right border.
        assert!(!open(cell(7, 61), 0, 0));
        assert!(open(cell(110, 60), 0, 0));
        assert!(!open(cell(111, 61), 0, 0));
    }
}
