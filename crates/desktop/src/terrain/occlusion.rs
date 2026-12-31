//! Projected terrain depth. Static foliage can be clipped once at load time.
//! Moving sprites and animated structures share the current ground raster.

use super::{Art, HALF_H, HashMap, Image, TERRAIN_CLIFF, Terrain, world_point};

#[cfg(test)]
use super::{VIEW_H, VIEW_W};
#[cfg(test)]
const STRIDE: usize = VIEW_W as usize;
#[cfg(test)]
const ROWS: usize = VIEW_H as usize;
const EMPTY: i16 = i16::MIN;
const SIDE: usize = 32;
#[cfg(test)]
const COLS: usize = STRIDE.div_ceil(SIDE);

/// Store the distance *from the current row* to the projected ground row.
/// This cancels camera translation, including a one-pixel vertical scroll.
/// The maximum per square lets a whole sprite skip the pixel pass.
#[derive(Clone, Default, Debug, PartialEq)]
pub(crate) struct Surface {
    stride: usize,
    height: usize,
    cols: usize,
    rows: Vec<i16>,
    maxima: Vec<i16>,
}

impl Surface {
    /// The TMP depth ramp counts from the last covered row (height - 1).
    /// A level diamond thus contributes one more than its elevation.
    pub(crate) fn raised(sample: i16, lift: i32) -> bool {
        i32::from(sample) > lift + 1
    }

    /// A single sample for the sparse overlap of animated ground layers.
    pub(crate) fn above(&self, x: i32, y: i32, lift: i32) -> bool {
        (x as usize) < self.stride
            && (y as usize) < self.height
            && self
                .rows
                .get(y as usize * self.stride + x as usize)
                .is_some_and(|&z| Self::raised(z, lift))
    }

    #[cfg(test)]
    pub(super) fn reset(&mut self) {
        self.reset_for(STRIDE, ROWS)
    }
    pub(super) fn reset_for(&mut self, width: usize, height: usize) {
        self.stride = width;
        self.height = height;
        self.cols = width.div_ceil(SIDE);
        self.rows.clear();
        self.rows.resize(self.stride * self.height, EMPTY);
    }

    pub(super) fn scroll(&mut self, dx: i32, dy: i32) {
        let x = (-dx).max(0) as usize;
        let y = (-dy).max(0) as usize;
        let sx = dx.max(0) as usize;
        let sy = dy.max(0) as usize;
        let w = self.stride - x - sx;
        let h = self.height - y - sy;
        // Move overlapping rows in the order that preserves unread samples.
        for i in 0..h {
            let row = if dy < 0 { h - 1 - i } else { i };
            let dst = (y + row) * self.stride;
            let src = (sy + row) * self.stride + sx;
            self.rows.copy_within(src..src + w, dst + x);
            self.rows[dst..dst + x].fill(EMPTY);
            self.rows[dst + x + w..dst + self.stride].fill(EMPTY);
        }
        self.rows[..y * self.stride].fill(EMPTY);
        self.rows[(y + h) * self.stride..].fill(EMPTY);
    }

    pub(super) fn tile(&mut self, art: &Art, x: i32, y: i32, level: u8) {
        if art.depth.is_empty() {
            return;
        }
        let first = x.max(0);
        let last = (x + art.image.w as i32).min(self.stride as i32);
        if first >= last {
            return;
        }
        // Both the diamond and its extended plane use the same diamond
        // bottom. The extra art's crop does not move the depth origin.
        let bottom = y + art.oy + art.bh + i32::from(level) * HALF_H;
        let (first, last) = ((first - x) as usize, (last - x) as usize);
        for row in y.max(0)..(y + art.image.h as i32).min(self.height as i32) {
            // A transparent pixel never has a depth sample.
            let line = (row - y) as usize;
            let (left, right) = art.image.covered_span(line, first, last);
            if left >= right {
                continue;
            }
            let src = line * art.image.w;
            let dst = row as usize * self.stride + (x + left as i32) as usize;
            let offset = (bottom - row) as i16;
            let samples = &art.depth[src + left..src + right];
            let slots = &mut self.rows[dst..dst + samples.len()];
            // Store every slot. A missing sample is the least depth, so the
            // maximum keeps the old value and the row needs no branches.
            for (slot, &sample) in slots.iter_mut().zip(samples) {
                let depth = if sample == u8::MAX {
                    EMPTY
                } else {
                    offset.wrapping_sub(i16::from(sample))
                };
                *slot = (*slot).max(depth);
            }
        }
    }

    /// Plain form of [`Self::tile`], one test per sample over the whole image.
    #[cfg(test)]
    pub(super) fn tile_reference(&mut self, art: &Art, x: i32, y: i32, level: u8) {
        if art.depth.is_empty() {
            return;
        }
        let bottom = y + art.oy + art.bh + i32::from(level) * HALF_H;
        for (i, &sample) in art.depth.iter().enumerate() {
            let column = x + (i % art.image.w) as i32;
            let row = y + (i / art.image.w) as i32;
            if sample == u8::MAX
                || !(0..self.stride as i32).contains(&column)
                || !(0..self.height as i32).contains(&row)
            {
                continue;
            }
            let slot = &mut self.rows[row as usize * self.stride + column as usize];
            *slot = (*slot).max((bottom - row) as i16 - i16::from(sample));
        }
    }

    pub(super) fn finish(&mut self) {
        self.maxima
            .resize(self.cols * self.height.div_ceil(SIDE), EMPTY);
        // Reduce full blocks at a fixed width so the inner max can be
        // vectorized. Only the rightmost partial block needs a variable bound.
        for (band, maxima) in self
            .rows
            .chunks(self.stride * SIDE)
            .zip(self.maxima.chunks_exact_mut(self.cols))
        {
            maxima.fill(EMPTY);
            for line in band.chunks_exact(self.stride) {
                let (full, tail) = line.as_chunks::<SIDE>();
                for (top, samples) in maxima.iter_mut().zip(full) {
                    *top = (*top).max(samples.iter().copied().max().unwrap());
                }
                if let Some(last) = tail.iter().copied().max() {
                    maxima[self.cols - 1] = maxima[self.cols - 1].max(last);
                }
            }
        }
    }

    /// Send only the overlapping rows, with samples in the same depth axis
    /// as upright sprites and structure relief. Never query the full map.
    pub(crate) fn visit(
        &self,
        (w, h): (usize, usize),
        (x, y): (i32, i32),
        lift: i32,
        mut visit: impl FnMut(i32, usize, &[i16]),
    ) {
        let first = x.max(0) as usize;
        let last = (x + w as i32).clamp(0, self.stride as i32) as usize;
        let top = y.max(0) as usize;
        let end = (y + h as i32).clamp(0, self.height as i32) as usize;
        if first >= last || top >= end || self.maxima.is_empty() {
            return;
        }
        let cols = first / SIDE..last.div_ceil(SIDE);
        for band in top / SIDE..end.div_ceil(SIDE) {
            let start = band * self.cols;
            if self.maxima[start + cols.start..start + cols.end]
                .iter()
                .all(|&z| !Self::raised(z, lift))
            {
                continue;
            }
            for row in top.max(band * SIDE)..end.min((band + 1) * SIDE) {
                let src = (row as i32 - y) as usize * w + (first as i32 - x) as usize;
                let start = row * self.stride;
                visit(row as i32, src, &self.rows[start + first..start + last]);
            }
        }
    }
}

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
    use crate::canvas::{Canvas, SHADOW_A, depth::Walls};
    use crate::terrain::test_terrain_with_map;
    use std::borrow::Cow;
    use std::sync::Arc;

    #[test]
    fn depth_maxima_cover_partial_blocks_and_expire_after_scrolling() {
        let mut surface = Surface::default();
        surface.reset();
        for (i, depth) in surface.rows.iter_mut().enumerate() {
            *depth = ((i * 17 + i / STRIDE) % 401) as i16 - 200;
        }
        for (dx, dy) in [(0, 0), (1, -1), (-37, 17), (VIEW_W - 1, VIEW_H - 1)] {
            surface.scroll(dx, dy);
            surface.finish();
            let mut expected = vec![EMPTY; COLS * ROWS.div_ceil(SIDE)];
            for (i, &sample) in surface.rows.iter().enumerate() {
                let slot = (i / STRIDE) / SIDE * COLS + (i % STRIDE) / SIDE;
                expected[slot] = expected[slot].max(sample);
            }
            assert_eq!(surface.maxima, expected);
        }
    }

    #[test]
    fn level_tile_ramp_never_cuts_its_own_structure_or_unit() {
        let mut land = test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(3, 4, 1, TERRAIN_CLIFF)]);
        let art = &mut land.arts[0];
        art.image = Image::new(1, 29, vec![255; 29 * 4]);
        art.bh = 30;
        art.oy = 0;
        art.depth = (1..30).rev().collect::<Vec<u8>>().into();
        let mut surface = Surface::default();
        surface.reset();
        surface.tile(art, 32, 32, 2);
        surface.finish();
        surface.visit((1, 29), (32, 32), 30, |_, _, _| panic!("flat terrain"));
        let mut tested = 0;
        surface.visit((1, 29), (32, 32), 15, |_, _, samples| {
            assert_eq!(samples, &[31]);
            tested += 1;
        });
        assert_eq!(tested, 29);
    }

    #[test]
    fn sinking_seeds_depth_at_the_clipped_bottom_and_suppresses_the_shadow() {
        let mut surface = Surface::default();
        surface.reset();
        surface.rows.fill(31);
        surface.finish();
        let mut scene = Walls::default();
        scene.surface = Some(Arc::new(surface));
        let mut c = Canvas::new();
        let mut ship = Image::new(2, 50, [200, 60, 40, 255].repeat(100));
        ship.pixels[4..8].copy_from_slice(&[0, 0, 0, SHADOW_A]);
        let cached = ship.clone();
        for scroll in [0, 5, 2] {
            scene.begin_scene(scroll);
            let top = 50 - scroll;
            c.clear([4, 5, 6, 255]);
            scene.blit_sinking(
                &mut c,
                &ship,
                (10, top),
                (top + 50, Some(top + 30)),
                10,
                [2048, 4096, 4096].into(),
            );
            let red = |x: usize, row: i32| c.pixels[4 * ((top + row) as usize * c.w + x)];
            assert_eq!(red(11, 0), 4);
            assert_eq!(red(10, 0), 100);
            // Above the fixed line yet behind the water in depth.
            assert_eq!(red(10, 21), 4);
            assert_eq!(red(10, 39), 4);
        }
        assert_eq!(ship, cached);
    }

    #[test]
    fn ground_attachments_cast_only_on_visible_lower_layers() {
        let mut land = test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(3, 4, 1, TERRAIN_CLIFF)]);
        let art = &mut land.arts[0];
        art.image = Image::new(6, 1, vec![255; 24]);
        art.bh = 30;
        art.oy = 0;
        art.depth = vec![29, 24, 29, 29, 29, 29].into();
        let mut surface = Surface::default();
        surface.reset();
        surface.tile(art, 125, 32, 0);
        surface.finish();

        let mut walls = Walls::default();
        walls.surface = Some(Arc::new(surface));
        let mut post = Image::new(1, 1, vec![255; 4]);
        post.cache_relief(0, None, |_, _| -4);
        walls.register_scenery(&post, (128, 32), 0);
        let mut layer = Image::new(6, 1, [200, 80, 202, 255].repeat(6));
        layer.shp_bottom = Some(1);
        let shadow = Image::new(6, 1, [0, 0, 0, SHADOW_A].repeat(6));
        let body = Image::new(1, 1, vec![255; 4]);
        let mut composite = layer.clone();
        composite.cache_relief(0, None, |_, _| -9);
        composite.cache_layer_depth(&layer, (0, 0), Some(-24), true);
        composite.cache_layer_depth(&shadow, (0, 0), Some(-24), true);
        // An unrelated pass neither contributes a shadow nor counts as its receiver.
        composite.cache_layer_depth(&body, (4, 0), None, false);
        composite.cache_layer_depth(&shadow, (0, 0), Some(-24), false);
        composite.restrict_wall(&body, (2, 0));
        let cached = composite.clone();
        let mut c = Canvas::new();
        for lift in [0, 15, 0] {
            walls.blit_structure(&mut c, &composite, (125, 32), lift, [4096; 3], 255);
            let reds = [0, 1, 2, 3, 4, 5].map(|x| c.pixels[4 * (32 * c.w + 125 + x)]);
            // Low ground, cliff, owner body, post, mount, low ground.
            assert_eq!(
                reds,
                [100, if lift == 0 { 200 } else { 100 }, 200, 200, 200, 100]
            );
        }
        assert_eq!(composite, cached);
    }

    #[test]
    fn raised_surface_compares_structure_relief_aprons_shadows_and_moving_bodies() {
        let mut land = test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(3, 4, 1, TERRAIN_CLIFF)]);
        let art = &mut land.arts[0];
        art.image = Image::new(6, 1, vec![255; 24]);
        art.bh = 30;
        art.oy = 3;
        // Diamond bottom checks include the extension offset. At this row
        // the visible relief is 12, 10, 8, transparent, 12 and 0.
        art.depth = vec![36, 38, 40, u8::MAX, 36, 48].into();
        let mut surface = Surface::default();
        surface.reset();
        surface.tile(art, 125, 32, 1);
        surface.tile(art, 125, 32, 0);
        surface.finish();
        let mut walls = Walls::default();
        walls.surface = Some(Arc::new(surface));
        let mut building = Image::new(6, 1, vec![255; 24]);
        building.pixels[19] = SHADOW_A;
        building.cache_relief(0, None, |_, _| -10);
        let original = building.clone();
        let mut c = Canvas::new();
        let visible = |canvas: &Canvas| {
            [0, 1, 2, 3, 4, 5].map(|i| canvas.pixels[4 * (32 * canvas.w + 125 + i) + 3] != 0)
        };
        walls.blit_structure(&mut c, &building, (125, 32), 0, [4096; 3], 255);
        assert_eq!(visible(&c), [false, false, true, true, false, true]);
        assert_eq!(building, original);
        c.clear([0; 4]);
        let apron = Image::new(6, 1, vec![255; 24]);
        walls.blit_structure(&mut c, &apron, (125, 32), 0, [4096; 3], 255);
        assert_eq!(visible(&c), [false, false, false, true, false, true]);
        walls.blit_structure(&mut c, &building, (125, 32), 15, [4096; 3], 255);
        assert_eq!(visible(&c), [true; 6]);
        let mut moving = apron;
        moving.model_bottom = Some(3);
        let mut low = Cow::Borrowed(&moving);
        walls.clip(&mut low, (125, 32), 32, || 0);
        assert_eq!(
            [low.pixels[3], low.pixels[15], low.pixels[23]],
            [0, 255, 255]
        );
        let mut high = Cow::Borrowed(&moving);
        walls.clip(&mut high, (125, 32), 32, || 15);
        assert!(matches!(high, Cow::Borrowed(_)));
    }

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
