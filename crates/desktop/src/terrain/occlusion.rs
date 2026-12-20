//! Static scenery and the opaque faces of raised terrain share projected
//! pixels. Resolve them once in world coordinates during map loading.

use super::{Art, HALF_H, HashMap, Image, TERRAIN_CLIFF, Terrain, world_point};

const BLOCK: i32 = 128;

#[derive(Clone, Copy)]
struct Face<'a> {
    art: &'a Art,
    x: i32,
    y: i32,
    diagonal: i32,
}

impl Face<'_> {
    fn depth_at(&self, x: i32, y: i32) -> Option<i32> {
        let dx = (x - self.x) as usize;
        let dy = (y - self.y) as usize;
        if dx >= self.art.image.w || dy >= self.art.image.h {
            return None;
        }
        let index = dy * self.art.image.w + dx;
        let z = self.art.depth[index];
        (self.art.image.pixels[4 * index + 3] != 0 && z != u8::MAX)
            .then_some(self.diagonal * HALF_H - i32::from(z))
    }
}

pub(crate) struct Faces<'a> {
    blocks: HashMap<(i32, i32), Vec<Face<'a>>>,
}

fn blocks(start: i32, length: usize) -> std::ops::RangeInclusive<i32> {
    start.div_euclid(BLOCK)..=(start + length as i32 - 1).div_euclid(BLOCK)
}

impl<'a> Faces<'a> {
    pub(crate) fn new(land: &'a Terrain) -> Self {
        let mut result = Self {
            blocks: HashMap::new(),
        };
        // Same back-to-front order as the ground raster. A lower cell's
        // extended wall can cover a sprite even at the same base altitude.
        for cell in &land.cells {
            let art = &land.arts[cell.art];
            if art.depth.is_empty()
                || (art.terrain != TERRAIN_CLIFF
                    && art.image.w == art.bw as usize
                    && art.image.h == art.bh as usize)
            {
                continue;
            }
            let (wx, wy) = world_point(cell.rx, cell.ry, i32::from(cell.z));
            let face = Face {
                art,
                x: wx - art.ox - art.bw / 2,
                y: wy - art.oy - art.bh / 2,
                diagonal: cell.rx + cell.ry,
            };
            for by in blocks(face.y, art.image.h) {
                for bx in blocks(face.x, art.image.w) {
                    result.blocks.entry((bx, by)).or_default().push(face);
                }
            }
        }
        result
    }

    /// Return the original frame unless this specific placement loses pixels.
    /// A standing sprite gains one depth unit per three rows above its foot.
    pub(crate) fn place(
        &self,
        frames: &mut Vec<Image>,
        frame: usize,
        diagonal: i32,
        origin: (i32, i32),
        foot_y: i32,
    ) -> usize {
        let image = &frames[frame];
        let (left, top) = origin;
        let mut clipped = None;
        for by in blocks(top, image.h) {
            for bx in blocks(left, image.w) {
                let Some(faces) = self.blocks.get(&(bx, by)) else {
                    continue;
                };
                let x_min = left.max(bx * BLOCK);
                let x_max = (left + image.w as i32).min((bx + 1) * BLOCK);
                let y_min = top.max(by * BLOCK);
                let y_max = (top + image.h as i32).min((by + 1) * BLOCK);
                for y in y_min..y_max {
                    let depth = diagonal * HALF_H + (foot_y - 1 - y).div_euclid(3);
                    let row = (y - top) as usize * image.w;
                    for x in x_min..x_max {
                        let alpha = (row + (x - left) as usize) * 4 + 3;
                        if image.pixels[alpha] == 0 {
                            continue;
                        }
                        let surface = faces.iter().rev().find_map(|f| f.depth_at(x, y));
                        if surface.is_some_and(|z| z > depth) {
                            clipped.get_or_insert_with(|| image.clone()).pixels[alpha] = 0;
                        }
                    }
                }
            }
        }
        if let Some(img) = clipped {
            frames.push(img);
            frames.len() - 1
        } else {
            frame
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::test_terrain_with_map;

    #[test]
    fn transparent_holes_and_depth_ties_keep_the_shared_sprite() {
        let mut land = test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(3, 4, 0, TERRAIN_CLIFF)]);
        let art = &mut land.arts[0];
        // A face at negative world X crossing the sprite foot.
        art.image = Image::new(3, 4, vec![255; 48]);
        art.image.pixels[3] = 0;
        art.depth = vec![14, 15, 16, 14, 15, 16, 14, 15, 16, 14, 15, 16].into();
        let faces = Faces::new(&land);
        let mut frames = vec![Image::new(3, 4, vec![255; 48])];
        let at = faces.place(&mut frames, 0, 6, (-30, 105), 108);
        assert_eq!(at, 1);
        let alpha: Vec<_> = frames[at]
            .pixels
            .iter()
            .skip(3)
            .step_by(4)
            .copied()
            .collect();
        assert_eq!(alpha, [255, 255, 255, 0, 255, 255, 0, 255, 255, 0, 0, 255]);
        assert!(frames[0].pixels.iter().all(|&c| c == 255));
        assert_eq!(faces.place(&mut frames, 0, 8, (-30, 105), 108), 0);
        assert_eq!(frames.len(), 2);
    }
}
