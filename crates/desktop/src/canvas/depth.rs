//! Upright sprites and the depth relief of structures share a ground-relative
//! axis. Smaller values are nearer. Only test pixels where two sheets overlap.

use super::{Canvas, Image, SHADOW_A};
use std::borrow::Cow;
use std::sync::Arc;

/// Quantise in world space so scrolling cannot alter a depth comparison.
pub(crate) struct Upright {
    bottom: i32,
    seed: i32,
}

impl Upright {
    pub(crate) fn new(bottom: i32, lift: i32, scroll: i32) -> Self {
        let far = 32_768 - scroll;
        let seed = (far - bottom - lift).div_euclid(3) * 3 + 1 - far;
        Self { bottom, seed }
    }

    pub(crate) fn at(&self, row: i32) -> i32 {
        self.seed + (row - self.bottom).div_euclid(3)
    }
}

const CLEAR: i16 = i16::MAX;

#[derive(Debug, PartialEq, Default)]
struct Span {
    first: i32,
    len: i32,
    start: usize,
}

#[derive(Debug, PartialEq)]
pub(super) struct Relief {
    // Empty rows and transparent margins need no depth samples.
    spans: Box<[Span]>,
    samples: Box<[i16]>,
    adjust: i32,
    upright: Option<i32>,
}

impl Relief {
    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + std::mem::size_of_val(&*self.samples)
            + std::mem::size_of_val(&*self.spans)
    }
}

impl Image {
    pub(crate) fn has_relief(&self) -> bool {
        self.relief.is_some()
    }

    pub(crate) fn cache_upright(&mut self) {
        if self.relief.is_none()
            && let Some(bottom) = self.shp_bottom
        {
            self.cache_relief(0, Some(bottom), |_, y| (y - bottom).div_euclid(3));
        }
    }

    pub(crate) fn cache_relief(
        &mut self,
        adjust: i32,
        upright: Option<i32>,
        mut depth: impl FnMut(i32, i32) -> i32,
    ) {
        self.relief = None;
        if self.w == 0 || self.h == 0 {
            return;
        }
        let mut samples = Vec::new();
        let mut spans = Vec::with_capacity(self.h);
        for (row, rgba) in self.pixels.chunks_exact(self.w * 4).enumerate() {
            let opaque = |p: &[u8]| p[3] > SHADOW_A;
            let Some(first) = rgba.chunks_exact(4).position(opaque) else {
                spans.push(Span::default());
                continue;
            };
            let end = self.w - rgba.rchunks_exact(4).position(opaque).unwrap_or_default();
            spans.push(Span {
                first: first as i32,
                len: (end - first) as i32,
                start: samples.len(),
            });
            for col in first..end {
                samples.push(if rgba[4 * col + 3] > SHADOW_A {
                    depth(col as i32, row as i32).clamp(i32::from(i16::MIN), i32::from(CLEAR - 1))
                        as i16
                } else {
                    CLEAR
                });
            }
        }
        if !samples.is_empty() {
            self.relief = Some(Arc::new(Relief {
                spans: spans.into_boxed_slice(),
                samples: samples.into_boxed_slice(),
                adjust,
                upright,
            }));
        }
    }
}

struct Wall {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    base: i32,
    relief: Arc<Relief>,
}

impl Wall {
    fn depth_base(&self, scroll: i32) -> i32 {
        self.relief
            .upright
            .map_or(self.base, |b| Upright::new(b - self.base, 0, scroll).seed)
    }
}

#[derive(Default)]
pub(crate) struct Walls {
    // A cache eviction during the pass must not invalidate an earlier layer.
    painted: Vec<Wall>,
    // Ground scenery precedes the unit pass. Later structures must not
    // compete with their own factory underlay or delivery layers.
    scenery_end: usize,
    scroll: i32,
    mask: Occlusion,
    // Horizontal bands in logical canvas coordinates. Edge bands include
    // offscreen margins so no geometry is dropped during scrolling.
    bands: [Vec<usize>; 9],
}

fn band(x: i32) -> usize {
    x.div_euclid(128).clamp(0, 8) as usize
}

/// Source byte ranges hidden by an earlier surface. Only touched rows
/// need scratch space; the cached RGBA and material planes stay immutable.
#[derive(Default)]
pub(super) struct Occlusion {
    runs: Vec<(usize, usize)>,
    next: usize,
    row: Vec<u8>,
}

impl Occlusion {
    fn hide(&mut self, start: usize, end: usize) {
        self.runs.push((start, end));
    }

    pub(super) fn visible_row<'a>(&'a mut self, start: usize, pixels: &'a [u8]) -> &'a [u8] {
        let end = start + pixels.len();
        let mut copied = false;
        while let Some(&(a, b)) = self.runs.get(self.next) {
            if a >= end {
                break;
            }
            if b > start {
                if !copied {
                    self.row.clear();
                    self.row.extend_from_slice(pixels);
                    copied = true;
                }
                self.row[a.max(start) - start..b.min(end) - start].fill(0);
            }
            self.next += 1;
        }
        if copied { &self.row } else { pixels }
    }
}

impl Relief {
    fn base(&self, y: i32, lift: i32, scroll: i32) -> i32 {
        let base = self.adjust - y - lift;
        self.upright
            .map_or(base, |b| Upright::new(b - base, 0, scroll).seed)
    }
}

impl Walls {
    pub(crate) fn begin_scene(&mut self, scroll: i32) {
        self.scroll = scroll;
    }

    pub(crate) fn register_scenery(&mut self, img: &Image, at: (i32, i32), lift: i32) {
        self.register(img, at, lift);
        self.scenery_end = self.painted.len();
    }

    /// Compare only overlapping, covered fragments. A building uses its own
    /// relief, a detached apron lies on the ground and shadows never occlude.
    pub(crate) fn blit_structure(
        &mut self,
        c: &mut Canvas,
        img: &Image,
        (x, y): (i32, i32),
        lift: i32,
        light: impl Into<crate::lighting::BodyLight>,
        opacity: u8,
    ) {
        if self.scenery_end == 0 || img.w == 0 || img.h == 0 {
            c.blit_faded(img, x, y, light, opacity);
            return;
        }
        let relief = img.relief.as_deref();
        let base = relief.map_or(0, |r| r.base(y, lift, self.scroll));
        let mask = &mut self.mask;
        mask.runs.clear();
        for column in band(x)..=band(x + img.w as i32 - 1) {
            for &idx in &self.bands[column] {
                if idx >= self.scenery_end {
                    break;
                }
                let other = &self.painted[idx];
                let left = x.max(other.x);
                if band(left) != column {
                    continue;
                }
                let right = (x + img.w as i32).min(other.x + other.w);
                let top = y.max(other.y);
                let end = (y + img.h as i32).min(other.y + other.h);
                if left >= right || top >= end {
                    continue;
                }
                let near = other.depth_base(self.scroll);
                for row in top..end {
                    let span = &other.relief.spans[(row - other.y) as usize];
                    let origin = other.x + span.first;
                    let first = left.max(origin);
                    let last = right.min(origin + span.len);
                    if first >= last {
                        continue;
                    }
                    let start = span.start + (first - origin) as usize;
                    let old = &other.relief.samples[start..start + (last - first) as usize];
                    let sy = (row - y) as usize;
                    let mut src = (sy * img.w + (first - x) as usize) * 4;
                    let mut run = None;
                    for (offset, &z) in old.iter().enumerate() {
                        let alpha = img.pixels[src + 3];
                        let covered = z != CLEAR
                            && alpha != 0
                            && (alpha <= SHADOW_A || {
                                let depth = if let Some(r) = relief {
                                    let span = &r.spans[sy];
                                    let col = first + offset as i32 - x - span.first;
                                    base + i32::from(r.samples[span.start + col as usize])
                                } else {
                                    -row - lift - 3
                                };
                                depth >= near + i32::from(z)
                            });
                        if covered {
                            run.get_or_insert(src);
                        } else if let Some(a) = run.take() {
                            mask.hide(a, src);
                        }
                        src += 4;
                    }
                    if let Some(a) = run {
                        mask.hide(a, src);
                    }
                }
            }
        }
        if mask.runs.is_empty() {
            c.blit_faded(img, x, y, light, opacity);
        } else {
            mask.runs.sort_unstable();
            mask.next = 0;
            c.blit_masked(img, (x, y), light.into(), opacity, mask);
        }
    }

    pub(crate) fn register(&mut self, img: &Image, (x, y): (i32, i32), lift: i32) {
        if let Some(relief) = &img.relief {
            for strip in &mut self.bands[band(x)..=band(x + img.w as i32 - 1)] {
                strip.push(self.painted.len());
            }
            self.painted.push(Wall {
                x,
                y,
                w: img.w as i32,
                h: img.h as i32,
                base: relief.adjust - y - lift,
                relief: Arc::clone(relief),
            });
        }
    }

    /// Only request a ground elevation if the actual sprite bounds intersect.
    /// A bridge may already have removed fragments. Reuse that copy and never
    /// mutate a cached sprite (including during a pointer-only repaint).
    pub(crate) fn clip(
        &self,
        sprite: &mut Cow<'_, Image>,
        (x, y): (i32, i32),
        pivot: i32,
        scroll: i32,
        lift: impl FnOnce() -> i32,
    ) {
        let Some(bottom) = sprite
            .model_bottom
            .map(|b| pivot + b)
            .or_else(|| sprite.shp_bottom.map(|b| y + b))
        else {
            return;
        };
        let upright = std::cell::LazyCell::new(|| Upright::new(bottom, lift(), scroll));
        let w = sprite.w;
        let h = sprite.h;
        if w == 0 || h == 0 {
            return;
        }
        for column in band(x)..=band(x + w as i32 - 1) {
            for &wall_id in &self.bands[column] {
                let wall = &self.painted[wall_id];
                if band(wall.x.max(x)) != column {
                    continue;
                }
                let left = wall.x.max(x);
                let right = (wall.x + wall.w).min(x + w as i32);
                let top = wall.y.max(y);
                let end = (wall.y + wall.h).min(y + h as i32);
                if left >= right || top >= end {
                    continue;
                }
                let base = wall.depth_base(scroll);
                for row in top..end {
                    let span = &wall.relief.spans[(row - wall.y) as usize];
                    let origin = wall.x + span.first;
                    let left = left.max(origin);
                    let right = right.min(origin + span.len);
                    if left >= right {
                        continue;
                    }
                    let level = upright.at(row) - base;
                    let start = span.start + (left - origin) as usize;
                    let line = &wall.relief.samples[start..start + (right - left) as usize];
                    let mut alpha = ((row - y) as usize * w + (left - x) as usize) * 4 + 3;
                    for &surface in line {
                        if surface != CLEAR {
                            let a = sprite.pixels[alpha];
                            if a != 0 && (a <= SHADOW_A || level >= i32::from(surface)) {
                                sprite.to_mut().pixels[alpha] = 0;
                            }
                        }
                        alpha += 4;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(c: &Canvas, x: usize, y: usize) -> [u8; 4] {
        let i = 4 * (y * c.w + x);
        c.pixels[i..i + 4].try_into().unwrap()
    }

    const WALL: [u8; 4] = [60, 100, 30, 255];
    const BODY: [u8; 4] = [180, 10, 200, 255];

    #[test]
    fn relief_clips_behind_the_pillar_but_not_in_front_or_through_a_hole() {
        let mut c = Canvas::new();
        let mut scenery = Image::new(5, 1, WALL.repeat(5));
        scenery.pixels[11] = 0;
        scenery.cache_relief(0, None, |_, _| -10);
        let mut building = Image::new(5, 1, BODY.repeat(5));
        building.pixels[16..20].copy_from_slice(&[0, 0, 0, SHADOW_A]);
        building.mark_emissive(3);
        building.cache_relief(0, None, |x, _| [-8, -10, -8, -12, 0][x as usize]);
        let cached = building.clone();
        let mut walls = Walls::default();
        walls.register_scenery(&scenery, (126, 10), 0);
        c.blit(&scenery, 126, 10);
        walls.blit_structure(&mut c, &building, (126, 10), 0, [4096; 3], 255);
        // Front, tie, transparent gap, protruding roof and cast shadow.
        assert_eq!(
            (126..131).map(|x| pixel(&c, x, 10)).collect::<Vec<_>>(),
            [WALL, WALL, BODY, BODY, WALL]
        );
        walls.blit_structure(&mut c, &building, (126, 10), 15, [4096; 3], 255);
        assert_eq!(pixel(&c, 126, 10), BODY);
        assert_eq!(pixel(&c, 130, 10), WALL);
        assert_eq!(building, cached);
    }

    #[test]
    fn apron_and_factory_layers_keep_the_same_upright_occluder_while_scrolling() {
        let mut c = Canvas::new();
        let mut post = Image::new(1, 2, WALL.repeat(2));
        post.shp_bottom = Some(26);
        post.cache_upright();
        let apron = Image::new(4, 2, BODY.repeat(8));
        let mut under = apron.clone();
        under.cache_relief(0, None, |_, _| -10);
        let mut front = Image::new(4, 2, [230, 30, 70, 255].repeat(8));
        front.cache_relief(0, None, |_, _| -10);
        for (x, y, scroll) in [(-1, -1, 11), (126, 10, 0), (127, 11, -1)] {
            let mut walls = Walls::default();
            walls.begin_scene(scroll);
            // Register right to left. One row spans a band boundary.
            for wx in [x + 3, x + 1] {
                c.blit(&post, wx, y);
                walls.register_scenery(&post, (wx, y), 0);
            }
            let at = (x, y);
            let read = |c: &Canvas, dx: i32| pixel(c, (x + dx) as usize, (y + 1) as usize);
            walls.blit_structure(&mut c, &apron, at, 0, [4096; 3], 255);
            assert_eq!([read(&c, 1), read(&c, 2), read(&c, 3)], [WALL, BODY, WALL]);
            walls.blit_structure(&mut c, &under, at, 0, [4096; 3], 255);
            walls.register(&under, at, 0);
            walls.blit_structure(&mut c, &front, at, 0, [4096; 3], 255);
            assert_eq!(
                [read(&c, 1), read(&c, 2), read(&c, 3)],
                [WALL, [230, 30, 70, 255], WALL]
            );
        }
    }

    #[test]
    fn canopy_cuts_the_rear_sprite_across_bands_but_preserves_front_and_holes() {
        let mut tree = Image::new(5, 1, vec![255; 20]);
        tree.shp_bottom = Some(36);
        tree.pixels[7] = 0;
        tree.pixels[15] = SHADOW_A;
        tree.cache_upright();
        let mut unit = Image::new(5, 1, vec![255; 20]);
        unit.shp_bottom = Some(1);
        for x in [-2, 126, 1023, 1300] {
            let mut walls = Walls::default();
            walls.register(&tree, (x, 40), 0);
            let mut rear = Cow::Borrowed(&unit);
            walls.clip(&mut rear, (x, 40), 40, 0, || 0);
            assert_eq!(
                rear.pixels
                    .chunks_exact(4)
                    .map(|p| p[3])
                    .collect::<Vec<_>>(),
                [0, 255, 0, 255, 0]
            );
            let mut front = Cow::Borrowed(&unit);
            walls.clip(&mut front, (x, 40), 40, 0, || 60);
            assert!(matches!(front, Cow::Borrowed(_)));
        }
    }

    #[test]
    fn roof_covers_only_the_overlapping_body_and_cast_shadow_hides_nothing() {
        let mut house = Image::new(4, 1, vec![255; 16]);
        house.pixels[7] = SHADOW_A;
        house.pixels[11] = 0;
        house.cache_relief(0, None, |col, _| if col == 0 { -12 } else { 6 });
        let mut walls = Walls::default();
        walls.register(&house, (50, 40), 0);
        let mut body = Image::new(6, 1, vec![255; 24]);
        body.model_bottom = Some(4);
        let mut visible = Cow::Borrowed(&body);
        walls.clip(&mut visible, (49, 40), 40, 0, || 0);
        assert_eq!(
            visible
                .pixels
                .chunks_exact(4)
                .map(|c| c[3])
                .collect::<Vec<_>>(),
            [255, 0, 255, 255, 255, 255]
        );
        assert_eq!(body.pixels[7], 255);
        let mut front = Cow::Borrowed(&body);
        walls.clip(&mut front, (49, 40), 56, 0, || 0);
        assert!(matches!(front, Cow::Borrowed(_)));
    }

    #[test]
    fn cropped_wall_rows_preserve_padding_holes_and_prior_deck_clipping() {
        let mut wall = Image::new(128, 8, vec![]);
        for col in [58, 59, 61] {
            wall.pixels[(4 * 128 + col) * 4 + 3] = 255;
        }
        wall.cache_relief(0, Some(8), |_, y| (y - 8).div_euclid(3));
        assert_eq!(wall.relief.as_ref().unwrap().samples.len(), 4);
        let mut walls = Walls::default();
        walls.register(&wall, (0, 20), 0);
        let mut sprite = Image::new(6, 1, vec![255; 24]);
        sprite.pixels[3] = 0;
        sprite.shp_bottom = Some(1);
        let mut shown = Cow::Borrowed(&sprite);
        walls.clip(&mut shown, (57, 24), 24, 0, || 0);
        assert_eq!(
            shown
                .pixels
                .chunks_exact(4)
                .map(|c| c[3])
                .collect::<Vec<_>>(),
            [0, 0, 0, 255, 0, 255]
        );
        walls.clip(&mut shown, (70, 24), 24, 0, || panic!("empty margin"));
    }

    #[test]
    fn infantry_occlusion_is_stable_across_elevation_and_camera_offsets() {
        let mut wall = Image::new(2, 1, vec![255; 8]);
        wall.cache_relief(0, None, |x, _| if x == 0 { -9 } else { 6 });
        let mut person = Image::new(2, 1, vec![255; 8]);
        person.shp_bottom = Some(4);
        for (lift, scroll) in [(0, 0), (15, 7), (45, -13)] {
            let top = 90 - lift - scroll;
            let mut walls = Walls::default();
            walls.register(&wall, (-1, top), lift);
            let mut shown = Cow::Borrowed(&person);
            walls.clip(&mut shown, (-1, top), top, scroll, || lift);
            assert_eq!((shown.pixels[3], shown.pixels[7]), (0, 255));
            walls.clip(&mut shown, (1, top), top, scroll, || panic!("disjoint"));
        }
    }
}
