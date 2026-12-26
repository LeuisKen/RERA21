//! Upright sprites and the depth relief of structures share a ground-relative
//! axis. Smaller values are nearer. Only test pixels where two sheets overlap.

use super::shade::{Cast, Shade};
use super::{Canvas, Image, SHADOW_A};
use crate::canvas::as_pixels;
use crate::terrain::occlusion::Surface;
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

/// Temporary marker while the fixed art slots are composited. The final
/// sample stores only its owner, with sparse cast-shadow runs kept separately.
const SHADED: u8 = 1 << 7;

#[derive(Debug, PartialEq)]
struct ShadowRun {
    row: i32,
    left: i32,
    right: i32,
}

/// Consecutive shadow pixels of one origin in a row of the composite.
#[derive(Debug, PartialEq)]
struct CastRun {
    row: i32,
    left: i32,
    right: i32,
    cast: Cast,
}

/// The finite set of animated art slots shares a one-byte material plane.
/// Slot zero is the regular structure. Only the body writes depth for
/// following units, but each attachment tests its own depth when drawn.
#[derive(Debug, PartialEq)]
struct Layers {
    slots: Box<[u8]>,
    profiles: Vec<(i32, i32, bool)>,
    shadows: Vec<ShadowRun>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Relief {
    // Empty rows and transparent margins need no depth samples.
    spans: Box<[Span]>,
    samples: Box<[i16]>,
    layers: Option<Layers>,
    casts: Vec<CastRun>,
    adjust: i32,
    upright: Option<i32>,
}

impl Relief {
    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + std::mem::size_of_val(&*self.samples)
            + std::mem::size_of_val(&*self.spans)
            + self.casts.capacity() * std::mem::size_of::<CastRun>()
            + self.layers.as_ref().map_or(0, |l| {
                l.slots.len()
                    + l.profiles.capacity() * std::mem::size_of::<(i32, i32, bool)>()
                    + l.shadows.capacity() * std::mem::size_of::<ShadowRun>()
            })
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
            let line = as_pixels(rgba);
            let opaque = |p: &[u8; 4]| p[3] > SHADOW_A;
            let Some(first) = line.iter().position(opaque) else {
                spans.push(Span::default());
                continue;
            };
            let end = self.w - line.iter().rev().position(opaque).unwrap_or_default();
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
                layers: None,
                casts: Vec::new(),
                adjust,
                upright,
            }));
        }
    }

    /// Remove the pixels of an attachment that lie behind the relief of its own
    /// structure. `dx` and `dy` lead from the body to the attachment.
    pub(crate) fn hide_behind(&mut self, body: &Image, (dx, dy): (i32, i32), adjust: i32) {
        let (Some(relief), Some(bottom)) = (&body.relief, self.shp_bottom) else {
            return;
        };
        let base = relief.base(0, 0, 0);
        let upright = Upright::new(dy + bottom, crate::art::SHP_BODY_BIAS - adjust, 0);
        for (row, line) in (dy..).zip(self.pixels.chunks_exact_mut(self.w * 4)) {
            let Some(span) = relief.spans.get(row as usize) else {
                continue;
            };
            let depth = upright.at(row) - base;
            let first = span.first.max(dx);
            for col in first..(span.first + span.len).min(dx + self.w as i32) {
                let sample = relief.samples[span.start + (col - span.first) as usize];
                let alpha = &mut line[4 * (col - dx) as usize + 3];
                if sample != CLEAR && *alpha > SHADOW_A && depth >= i32::from(sample) {
                    *alpha = 0;
                }
            }
        }
    }

    /// Separate the shadow of the body from those of its attachments, while
    /// the composite is still private. Without a body, all of it is the body.
    pub(crate) fn cache_casts(&mut self, body: Option<(&Image, (i32, i32))>) {
        let Some(r) = self.relief.as_mut().and_then(Arc::get_mut) else {
            return;
        };
        let shadow = |alpha: u8| alpha != 0 && alpha <= SHADOW_A;
        let mut casts: Vec<CastRun> = Vec::new();
        for (row, line) in (0..).zip(self.pixels.chunks_exact(self.w * 4)) {
            for (col, pixel) in (0..).zip(as_pixels(line)) {
                let own = shadow(pixel[3]);
                let below = body.map_or(own, |(body, (dx, dy))| {
                    let (x, y) = ((col - dx) as usize, (row - dy) as usize);
                    x < body.w && y < body.h && shadow(body.pixels[(y * body.w + x) * 4 + 3])
                });
                let cast = match (own, below) {
                    (true, true) => Cast::Body,
                    (true, false) => Cast::Attachment,
                    (false, true) => Cast::Covered,
                    (false, false) => continue,
                };
                match casts.last_mut() {
                    Some(run) if run.row == row && run.right == col && run.cast == cast => {
                        run.right += 1;
                    }
                    _ => casts.push(CastRun {
                        row,
                        left: col,
                        right: col + 1,
                        cast,
                    }),
                }
            }
        }
        casts.shrink_to_fit();
        r.casts = casts;
    }

    /// Record the top material while the composite is still private. Layers
    /// with no animation profile restore ordinary structure depth.
    pub(crate) fn cache_layer_depth(
        &mut self,
        layer: &Image,
        (dx, dy): (i32, i32),
        adjust: Option<i32>,
        ground: bool,
    ) {
        let Some(r) = self.relief.as_mut().and_then(Arc::get_mut) else {
            return;
        };
        let profile = layer.shp_bottom.zip(adjust);
        if profile.is_none() && r.layers.is_none() {
            return;
        }
        let layers = r.layers.get_or_insert_with(|| Layers {
            slots: vec![0; r.samples.len()].into_boxed_slice(),
            profiles: Vec::new(),
            shadows: Vec::new(),
        });
        let slot = profile.map_or(0, |(bottom, z)| {
            layers.profiles.push((dy + bottom, z, ground));
            debug_assert!(layers.profiles.len() < usize::from(SHADED));
            u8::try_from(layers.profiles.len()).expect("animation slot index")
        });
        for row in dy.max(0)..(dy + layer.h as i32).min(self.h as i32) {
            let span = &r.spans[row as usize];
            let left = dx.max(span.first);
            let end = (dx + layer.w as i32).min(span.first + span.len);
            if left >= end {
                continue;
            }
            let start = span.start + (left - span.first) as usize;
            let count = (end - left) as usize;
            let src = ((row - dy) as usize * layer.w + (left - dx) as usize) * 4;
            let rgba = &layer.pixels[src..src + 4 * count];
            for (id, pixel) in layers.slots[start..start + count]
                .iter_mut()
                .zip(as_pixels(rgba))
            {
                if pixel[3] > SHADOW_A {
                    *id = slot;
                } else if ground
                    && pixel[3] != 0
                    && *id != 0
                    && *id < SHADED
                    && layers.profiles[usize::from(*id) - 1].2
                {
                    // Shadow= is a separate flat pass after this layer's
                    // body. It can fall on an earlier read-only attachment.
                    *id |= SHADED;
                }
            }
        }
    }

    /// Animated parts outside the opaque body do not become solid walls.
    pub(crate) fn restrict_wall(&mut self, body: &Image, (dx, dy): (i32, i32)) {
        let Some(r) = self.relief.as_mut().and_then(Arc::get_mut) else {
            return;
        };
        let Some(layers) = &mut r.layers else { return };
        for (row, span) in r.spans.iter().enumerate() {
            let y = (row as i32 - dy) as usize;
            for col in 0..span.len as usize {
                let i = span.start + col;
                if layers.slots[i] == 0 {
                    continue;
                }
                let shaded = layers.slots[i] & SHADED != 0;
                layers.slots[i] &= !SHADED;
                let left = span.first + col as i32;
                let x = (left - dx) as usize;
                if y >= body.h || x >= body.w || body.pixels[(y * body.w + x) * 4 + 3] <= SHADOW_A {
                    r.samples[i] = CLEAR;
                    if shaded {
                        let row = row as i32;
                        if let Some(run) = layers.shadows.last_mut()
                            && run.row == row
                            && run.right == left
                        {
                            run.right += 1;
                        } else {
                            layers.shadows.push(ShadowRun {
                                row,
                                left,
                                right: left + 1,
                            });
                        }
                    }
                }
            }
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
    pub(crate) surface: Option<Arc<Surface>>,
    /// Lent by the scenery for one frame.
    pub(crate) shade: Shade,
    // A cache eviction during the pass must not invalidate an earlier layer.
    painted: Vec<Wall>,
    // Ground scenery precedes the unit pass. Later structures must not
    // compete with their own factory underlay or delivery layers.
    scenery_end: usize,
    // First layer of the structure being drawn.
    owned: usize,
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

/// One structure layer is tested against both raised ground and scenery.
/// Use the shared relief only for opaque body fragments. Aprons and shadows
/// follow the surface under the structure.
struct Structure<'a> {
    image: &'a Image,
    base: i32,
    lift: i32,
    top: i32,
    scroll: i32,
}

impl Structure<'_> {
    fn compare(
        &self,
        mask: &mut Occlusion,
        row: i32,
        first: usize,
        samples: &[i16],
        project: impl Fn(i16, bool) -> Option<i32>,
    ) {
        let y = (row - self.top) as usize;
        let x = first - y * self.image.w;
        let mut run = None;
        let mut src = first * 4;
        let mut last_layer = (0, 0);
        for (offset, &sample) in samples.iter().enumerate() {
            let alpha = self.image.pixels[src + 3];
            let shadow = alpha <= SHADOW_A;
            let covered = alpha != 0
                && project(sample, shadow).is_some_and(|near| {
                    let depth = match &self.image.relief {
                        Some(relief) if !shadow => {
                            let span = &relief.spans[y];
                            let col = x + offset - span.first as usize;
                            let i = span.start + col;
                            let slot = relief.layers.as_ref().map_or(0, |l| l.slots[i]);
                            if slot == 0 {
                                self.base + i32::from(relief.samples[i])
                            } else {
                                if slot != last_layer.0 {
                                    let (bottom, adjust, _) =
                                        relief.layers.as_ref().unwrap().profiles[slot as usize - 1];
                                    let upright = Upright::new(
                                        self.top + bottom,
                                        self.lift + crate::art::SHP_BODY_BIAS - adjust,
                                        self.scroll,
                                    );
                                    last_layer = (slot, upright.at(row));
                                }
                                last_layer.1
                            }
                        }
                        _ => flat(row, self.lift),
                    };
                    depth >= near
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

/// A shadow lies on the ground, below every body painted before it.
fn hide_shadow(mask: &mut Occlusion, image: &Image, first: usize, samples: &[i16]) {
    let pixels = &image.pixels[4 * first..4 * (first + samples.len())];
    let mut start = None;
    for (offset, (pixel, &sample)) in as_pixels(pixels).iter().zip(samples).enumerate() {
        let byte = 4 * (first + offset);
        if pixel[3] != 0 && pixel[3] <= SHADOW_A && sample != CLEAR {
            start.get_or_insert(byte);
        } else if let Some(from) = start.take() {
            mask.hide(from, byte);
        }
    }
    if let Some(from) = start {
        mask.hide(from, 4 * (first + samples.len()));
    }
}

/// Shadows that find the ground already dark do not darken it again.
fn hide_dark_ground(
    shade: &mut Shade,
    (w, h): (usize, usize),
    mask: &mut Occlusion,
    casts: &[CastRun],
    (stride, x, y): (usize, i32, i32),
    lift: i32,
) {
    for run in casts {
        let row = y + run.row;
        if row < 0 || row >= h as i32 {
            continue;
        }
        let mut dark = None;
        let last = (x + run.right).min(w as i32);
        for col in (x + run.left).max(0)..last {
            let pixel = row as usize * w + col as usize;
            let byte = 4 * (run.row as usize * stride + (col - x) as usize);
            if shade.structure(pixel, lift, run.cast) || run.cast == Cast::Covered {
                if let Some(from) = dark.take() {
                    mask.hide(from, byte);
                }
            } else {
                dark.get_or_insert(byte);
            }
        }
        if let Some(from) = dark {
            mask.hide(from, 4 * (run.row as usize * stride + (last - x) as usize));
        }
    }
}

impl Walls {
    /// `scroll` is the row of the depth plane at the top of the canvas.
    pub(crate) fn begin_scene(&mut self, scroll: i32) {
        self.scroll = scroll;
    }

    pub(crate) fn register_scenery(&mut self, img: &Image, at: (i32, i32), lift: i32) {
        self.register(img, at, lift);
        self.scenery_end = self.painted.len();
        self.owned = self.scenery_end;
    }

    /// Layers registered from here on belong to one structure. Its shadows
    /// stop at the bodies registered before, but not at its own layers.
    pub(crate) fn begin_structure(&mut self) {
        self.owned = self.painted.len();
    }

    /// The clipped hull rectangle seeds the upright depth walk. As the
    /// hull descends, the water occludes more than just the rows beyond
    /// the frozen clip. The detached hull no longer casts a ground shadow.
    pub(crate) fn blit_sinking(
        &mut self,
        c: &mut Canvas,
        img: &Image,
        (x, y): (i32, i32),
        (model_bottom, waterline): (i32, Option<i32>),
        lift: i32,
        light: crate::lighting::BodyLight,
    ) {
        let bottom = waterline.unwrap_or(i32::MAX).min(c.h as i32);
        if y >= bottom || x >= c.w as i32 || x + img.w as i32 <= 0 {
            return;
        }
        let upright = Upright::new(model_bottom.min(bottom), lift + 1, self.scroll);
        let mask = &mut self.mask;
        mask.runs.clear();
        mask.next = 0;
        if let Some(surface) = &self.surface {
            // Shadows are part of the cached image, so even level water
            // needs a visit. Consecutive hidden pixels share one mask run.
            let h = img.h.min((bottom - y) as usize);
            surface.visit(
                (img.w, h),
                (x, y),
                i32::from(i16::MIN),
                |row, first, samples| {
                    let depth = -row - upright.at(row);
                    let mut start = None;
                    for (index, &sample) in samples.iter().enumerate() {
                        let byte = 4 * (first + index);
                        if i32::from(sample) >= depth || img.pixels[byte + 3] <= SHADOW_A {
                            start.get_or_insert(byte);
                        } else if let Some(a) = start.take() {
                            mask.hide(a, byte);
                        }
                    }
                    if let Some(a) = start {
                        mask.hide(a, 4 * (first + samples.len()));
                    }
                },
            );
        }
        for row in (bottom - y) as usize..img.h {
            mask.hide(4 * row * img.w, 4 * (row + 1) * img.w);
        }
        c.blit_masked(img, (x, y), light, 255, mask);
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
        if img.w == 0 || img.h == 0 {
            return;
        }
        let shadows = img
            .relief
            .as_ref()
            .and_then(|r| r.layers.as_ref())
            .map_or(&[][..], |layers| layers.shadows.as_slice());
        let layer = Structure {
            image: img,
            base: img
                .relief
                .as_deref()
                .map_or(0, |r| r.base(y, lift, self.scroll)),
            lift,
            top: y,
            scroll: self.scroll,
        };
        let mask = &mut self.mask;
        mask.runs.clear();
        if let Some(surface) = &self.surface {
            surface.visit((img.w, img.h), (x, y), lift, |row, first, samples| {
                layer.compare(mask, row, first, samples, |z, _| {
                    Surface::raised(z, lift).then_some(-row - i32::from(z))
                });
            });
        }
        for column in band(x)..=band(x + img.w as i32 - 1) {
            for &idx in &self.bands[column] {
                if idx >= self.owned {
                    break;
                }
                let scenery = idx < self.scenery_end;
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
                    let src = (row - y) as usize * img.w + (first - x) as usize;
                    if !scenery {
                        hide_shadow(mask, img, src, old);
                        continue;
                    }
                    layer.compare(mask, row, src, old, |z, shadow| {
                        (z != CLEAR).then_some(if shadow {
                            i32::MIN
                        } else {
                            near + i32::from(z)
                        })
                    });
                }
            }
        }
        if opacity != 0
            && let Some(relief) = &img.relief
        {
            let shade = &mut self.shade;
            hide_dark_ground(shade, (c.w, c.h), mask, &relief.casts, (img.w, x, y), lift);
        }
        if mask.runs.is_empty() {
            c.blit_faded(img, x, y, light, opacity);
        } else {
            mask.runs.sort_unstable();
            mask.next = 0;
            c.blit_masked(img, (x, y), light.into(), opacity, mask);
        }
        if opacity != 0 && !shadows.is_empty() {
            self.cast_shadows(c, (x, y), lift, shadows);
        }
    }

    /// A shadow tests the ground at the owner's elevation, independent of
    /// the attachment's Z adjustment. Apply it to the lit destination once.
    fn cast_shadows(&self, c: &mut Canvas, (x, y): (i32, i32), lift: i32, runs: &[ShadowRun]) {
        for run in runs {
            let row = y + run.row;
            if row < 0 || row >= c.h as i32 {
                continue;
            }
            for col in (x + run.left).max(0)..(x + run.right).min(c.w as i32) {
                if self
                    .surface
                    .as_ref()
                    .is_some_and(|s| s.above(col, row, lift))
                    || self.body_at(col, row)
                {
                    continue;
                }
                let first = 4 * (row as usize * c.w + col as usize);
                for channel in &mut c.pixels[first..first + 3] {
                    *channel /= 2;
                }
            }
        }
    }

    fn body_at(&self, x: i32, y: i32) -> bool {
        for &idx in &self.bands[band(x)] {
            if idx >= self.owned {
                break;
            }
            let wall = &self.painted[idx];
            let Some(span) = wall.relief.spans.get((y - wall.y) as usize) else {
                continue;
            };
            let col = (x - wall.x - span.first) as usize;
            if col < span.len as usize && wall.relief.samples[span.start + col] != CLEAR {
                return true;
            }
        }
        false
    }

    /// Mark the columns of one row where the ground or a structure rises
    /// above the level plane at height `lift`.
    pub(crate) fn cover_plane(&self, row: i32, first: i32, lift: i32, hidden: &mut [bool]) {
        if hidden.is_empty() {
            return;
        }
        if let Some(surface) = &self.surface {
            surface.visit(
                (hidden.len(), 1),
                (first, row),
                lift,
                |_, start, samples| {
                    for (hide, &sample) in hidden[start..].iter_mut().zip(samples) {
                        *hide |= Surface::raised(sample, lift);
                    }
                },
            );
        }
        let plane = -row - lift - 2;
        let end = first + hidden.len() as i32;
        for column in band(first)..=band(end - 1) {
            for &idx in &self.bands[column] {
                let wall = &self.painted[idx];
                if band(wall.x.max(first)) != column {
                    continue;
                }
                let Some(span) = wall.relief.spans.get((row - wall.y) as usize) else {
                    continue;
                };
                let origin = wall.x + span.first;
                let (left, right) = (first.max(origin), end.min(origin + span.len));
                if left >= right {
                    continue;
                }
                let near = wall.depth_base(self.scroll);
                let start = span.start + (left - origin) as usize;
                let samples = &wall.relief.samples[start..start + (right - left) as usize];
                for (hide, &sample) in hidden[(left - first) as usize..].iter_mut().zip(samples) {
                    *hide |= sample != CLEAR && near + i32::from(sample) <= plane;
                }
            }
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
        lift: impl FnOnce() -> i32,
    ) {
        let Some(bottom) = foot(sprite, y, pivot) else {
            return;
        };
        self.clip_from(sprite, (x, y), bottom, lift);
    }

    /// The detached shadow of a body above the ground, drawn at the spot
    /// `pivot` below it. The shadow keeps the height of the body, `lift`, so
    /// the higher the body, the more of a structure it falls on.
    pub(crate) fn clip_cast(
        &self,
        shadow: &mut Cow<'_, Image>,
        (x, y): (i32, i32),
        pivot: i32,
        lift: i32,
    ) {
        let bottom = foot(shadow, y, pivot).unwrap_or(y + shadow.h as i32);
        let upright = Upright::new(bottom, lift, self.scroll);
        self.cut(shadow, (x, y), || lift, |row| Row::all(upright.at(row)));
    }

    /// `bottom` is the screen row of the point that stands at height `lift`.
    /// A body in the air passes its own height, so its place on the ground
    /// decides which structures are in front of it.
    pub(crate) fn clip_from(
        &self,
        sprite: &mut Cow<'_, Image>,
        (x, y): (i32, i32),
        bottom: i32,
        lift: impl FnOnce() -> i32,
    ) {
        let lift = std::cell::LazyCell::new(lift);
        let upright = std::cell::LazyCell::new(|| Upright::new(bottom, *lift, self.scroll));
        // The attached shadow of a body falls on the ground around it, never
        // on a structure.
        self.cut(
            sprite,
            (x, y),
            || *lift,
            |row| Row {
                body: upright.at(row),
                on_ground: flat(row, *lift),
                on_wall: i32::MAX,
            },
        );
    }

    /// A wake lies flat on the water at height `lift`.
    pub(crate) fn clip_flat(&self, sprite: &mut Cow<'_, Image>, at: (i32, i32), lift: i32) {
        self.cut(sprite, at, || lift, |row| Row::all(flat(row, lift)));
    }

    /// Clear the pixels of a sprite that lie behind raised ground or behind a
    /// registered structure. `depths` gives the depth of the sprite in a row.
    fn cut(
        &self,
        sprite: &mut Cow<'_, Image>,
        (x, y): (i32, i32),
        lift: impl FnOnce() -> i32,
        depths: impl Fn(i32) -> Row,
    ) {
        let w = sprite.w;
        let h = sprite.h;
        if w == 0 || h == 0 {
            return;
        }
        if let Some(surface) = &self.surface {
            let lift = lift();
            surface.visit((w, h), (x, y), lift, |row, first, samples| {
                let own = depths(row);
                for (offset, &sample) in samples.iter().enumerate() {
                    if !Surface::raised(sample, lift) {
                        continue;
                    }
                    let near = -row - i32::from(sample);
                    let at = (first + offset) * 4 + 3;
                    let alpha = sprite.pixels[at];
                    let depth = if alpha <= SHADOW_A {
                        own.on_ground
                    } else {
                        own.body
                    };
                    if alpha != 0 && near <= depth {
                        sprite.to_mut().pixels[at] = 0;
                    }
                }
            });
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
                let base = wall.depth_base(self.scroll);
                for row in top..end {
                    let span = &wall.relief.spans[(row - wall.y) as usize];
                    let origin = wall.x + span.first;
                    let left = left.max(origin);
                    let right = right.min(origin + span.len);
                    if left >= right {
                        continue;
                    }
                    let own = depths(row);
                    let start = span.start + (left - origin) as usize;
                    let line = &wall.relief.samples[start..start + (right - left) as usize];
                    let mut alpha = ((row - y) as usize * w + (left - x) as usize) * 4 + 3;
                    for &surface in line {
                        if surface != CLEAR {
                            let a = sprite.pixels[alpha];
                            let near = base + i32::from(surface);
                            let depth = if a <= SHADOW_A { own.on_wall } else { own.body };
                            if a != 0 && near <= depth {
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

/// Depth of one sprite row, for its body and for its shadow where that meets
/// raised ground and where it meets a structure.
struct Row {
    body: i32,
    on_ground: i32,
    on_wall: i32,
}

impl Row {
    fn all(depth: i32) -> Self {
        Self {
            body: depth,
            on_ground: depth,
            on_wall: depth,
        }
    }
}

/// Screen row of the lower end of an upright sprite whose image starts at `y`.
fn foot(sprite: &Image, y: i32, pivot: i32) -> Option<i32> {
    sprite
        .model_bottom
        .map(|b| pivot + b)
        .or_else(|| sprite.shp_bottom.map(|b| y + b))
}

/// Depth of something lying on level ground.
fn flat(row: i32, lift: i32) -> i32 {
    -row - lift - 3
}

#[cfg(test)]
mod tests;
