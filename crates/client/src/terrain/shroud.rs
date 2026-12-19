/// Shroud samples in screen grid order. True means unexplored, including out of bounds.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShroudPatch {
    pub center: bool,
    /// North, east, south, west.
    pub edges: [bool; 4],
    /// Northwest, northeast, southeast, southwest.
    pub corners: [bool; 4],
}

/// Corner-only atlas frames for bit packs NW=1, NE=2, SE=4, SW=8.
const CORNER_ONLY: [u8; 16] = [
    0, 32, 33, 36, 34, 44, 37, 40, 35, 39, 45, 43, 38, 42, 41, 46,
];

/// Single north edge plus south-side corners, then clockwise rotations.
const EDGE_SE: [u8; 4] = [16, 17, 19, 21];
const EDGE_SW: [u8; 4] = [24, 25, 26, 27];
const EDGE_BOTH_SOUTH: [u8; 4] = [28, 29, 30, 31];

/// Adjacent north+east edges with the opposite corner, then clockwise rotations.
const ADJACENT_CORNER: [u8; 4] = [18, 20, 23, 22];

impl ShroudPatch {
    /// Picks the shroud edge/corner atlas frame for this 3×3 sample.
    ///
    /// Unexplored center is always frame 15. Corners covered by an adjacent
    /// unexplored edge are ignored before classifying the remaining silhouette.
    pub fn frame(self) -> u8 {
        if self.center {
            return 15;
        }

        let mut corners = self.corners;
        for i in 0..4 {
            if self.edges[i] {
                corners[i] = false;
                corners[(i + 1) % 4] = false;
            }
        }

        let edge_bits = pack4(self.edges);
        let corner_bits = pack4(corners);
        if corner_bits == 0 {
            return edge_bits;
        }
        if edge_bits == 0 {
            return CORNER_ONLY[usize::from(corner_bits)];
        }

        let edge_count = self.edges.iter().filter(|&&edge| edge).count();
        match edge_count {
            1 => single_edge_frame(self.edges, corners),
            2 => adjacent_edge_frame(self.edges),
            _ => edge_bits,
        }
    }
}

fn pack4(flags: [bool; 4]) -> u8 {
    u8::from(flags[0])
        | (u8::from(flags[1]) << 1)
        | (u8::from(flags[2]) << 2)
        | (u8::from(flags[3]) << 3)
}

fn single_edge_frame(mut edges: [bool; 4], mut corners: [bool; 4]) -> u8 {
    let mut rot = 0usize;
    while !edges[0] {
        edges.rotate_left(1);
        corners.rotate_left(1);
        rot += 1;
    }
    let table = match (corners[2], corners[3]) {
        (true, false) => EDGE_SE,
        (false, true) => EDGE_SW,
        (true, true) => EDGE_BOTH_SOUTH,
        (false, false) => return pack4(edges),
    };
    table[rot & 3]
}

fn adjacent_edge_frame(mut edges: [bool; 4]) -> u8 {
    let mut rot = 0usize;
    while !(edges[0] && edges[1]) {
        edges.rotate_left(1);
        rot += 1;
        if rot == 4 {
            return pack4(edges);
        }
    }
    ADJACENT_CORNER[rot]
}
