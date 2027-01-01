//! Viewport fog-of-war from `BattleResponse.vision`.
//!
//! Explored bits stay lit (FogOfWar=no). With player `shroud.shp`, explored cells
//! beside unexplored neighbours stamp soft edge frames; unexplored cells stay
//! on the same flat lattice as their neighbours. Without the SHP, `Default` keeps the
//! soft-diamond fallback. With a fixed camera, changed bits in the packed
//! sight map invalidate projected rows. Panning shifts the cached mask and
//! rasterizes newly exposed strips on the same world lattice.

use crate::canvas::{Canvas, as_pixels_mut};
use crate::library::Library;
use crate::terrain::Terrain;

use rera21_assets::shp::Shp;
use rera21_match::battle::BattleResponse;
use std::sync::OnceLock;

const VIEW_W: i32 = 1112;
const VIEW_H: i32 = 960;
const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
const HALF_W: i32 = 30;
// One bit per block inside the visible bounds, per row.
const BLOCK: usize = 32;
#[derive(Debug, Clone, Copy, PartialEq)]
struct Raster {
    width: i32,
    height: i32,
}

impl Default for Raster {
    fn default() -> Self {
        Self {
            width: VIEW_W,
            height: VIEW_H,
        }
    }
}

impl Raster {
    fn len(self) -> usize {
        self.width as usize * self.height as usize
    }
    // Keep a single mask word for each row even on wide and zoomed-out maps.
    fn block(self) -> usize {
        (self.width as usize)
            .div_ceil(u64::BITS as usize)
            .max(BLOCK)
    }
}
const HALF_H: i32 = 15;
const VIEW_PAD: i32 = 160;
/// Soft rim past the iso diamond edge (manhattan units) — fallback path only.
const SOFT: f32 = 0.42;
/// Max bitset cells retained (matches match-side map cap).
const MAX_CELLS: usize = 2048 * 2048;
/// Seal half-extents slightly past the hard iso diamond.
const SEAL_HW: f32 = HALF_W as f32 + 0.5;
const SEAL_HH: f32 = HALF_H as f32 + 0.5;
const SHROUD_FILE: &str = "shroud.shp";
const SHROUD_FRAME_MAX: usize = 46;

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

/// One pre-baked fog-alpha sheet (higher = more blackout).
#[derive(Clone, Debug)]
struct ShroudFrame {
    w: i32,
    h: i32,
    alphas: Vec<u8>,
}

/// Cached battlefield shroud overlay.
#[derive(Debug, Default)]
pub struct Fog {
    raster: Raster,
    /// Viewport alpha mask, empty when idle.
    mask: Vec<u8>,
    /// Conservative horizontal bounds of pixels that survive the final mask.
    rows: Vec<(u16, u16)>,
    /// A set bit marks a block containing at least one non-clear pixel.
    shaded: Vec<u64>,
    /// Decoded LSB bitset (1 = explored).
    bits: Vec<u8>,
    width: i32,
    height: i32,
    revision: u32,
    cam: Option<(i32, i32)>,
    /// Increments when the viewport mask is regenerated.
    rebuilds: u32,
    /// Frames `0..=46` from `shroud.shp`; `None` keeps the diamond fallback.
    frames: Option<Vec<ShroudFrame>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VisionKey {
    width: i32,
    height: i32,
    revision: u32,
}

/// Pre-rasterized soft iso diamond: fixed row stride, alpha rim.
struct DiamondPatch {
    w: i32,
    h: i32,
    /// Center column/row inside the patch.
    ox: i32,
    oy: i32,
    /// Row-major alphas; stride = `w`.
    alphas: Vec<u8>,
}

impl Fog {
    pub(crate) fn set_raster(&mut self, c: &Canvas) {
        let size = Raster {
            width: c.field_width(),
            height: c.h as i32,
        };
        if self.raster != size {
            self.release();
            self.raster = size;
        }
    }

    /// Load `shroud.shp` once per battle into greyscale fog masks.
    /// Missing or invalid art falls back to the soft-diamond path.
    pub fn new(lib: &Library) -> Self {
        Self {
            frames: load_shroud_frames(lib),
            ..Self::default()
        }
    }

    /// Paint the default test viewport, excluding the sidebar.
    #[cfg(test)]
    pub fn draw(
        &mut self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        state: &BattleResponse,
    ) {
        self.prepare(land, cam, state);
        self.apply(c);
    }

    #[cfg(test)]
    pub(crate) fn prepare(&mut self, land: &Terrain, cam: (i32, i32), state: &BattleResponse) {
        self.prepare_projected(land, cam, state, None);
    }

    /// Prepare before drawing lights; the mask itself still goes on after effects.
    pub(crate) fn prepare_projected(
        &mut self,
        land: &Terrain,
        cam: (i32, i32),
        state: &BattleResponse,
        screen: Option<(u32, &[u8])>,
    ) {
        let Some(mut key) = vision_key(state) else {
            self.release();
            return;
        };
        if let Some((revision, _)) = screen {
            key.revision = revision;
        }
        if key.width <= 0 || key.height <= 0 {
            self.release();
            return;
        }
        let cells = cells_len(key.width, key.height);
        if cells == 0 || cells > MAX_CELLS {
            self.release();
            return;
        }

        let same_grid = self.width == key.width && self.height == key.height;
        let bytes = cells.div_ceil(8);
        let moved = self.cam != Some(cam) || self.mask.len() != self.raster.len();
        let reload = !same_grid || self.revision != key.revision || self.bits.len() != bytes;
        if !moved && !reload {
            return;
        }
        let mut band = 0..self.raster.height as usize;
        let extent = self.stamp_extent();
        if moved && !reload && self.shift_mask(land, cam, extent) {
            self.cam = Some(cam);
            self.rebuilds = self.rebuilds.saturating_add(1);
            return;
        }
        if reload {
            let Some(raw) = screen.map(|(_, b)| b).or_else(|| vision_bits(state)) else {
                self.release();
                return;
            };
            if same_grid && !moved && self.bits.len() == bytes && raw.len() == bytes {
                band = self.changed_rows(raw, cam, extent.1);
            }
            self.bits.clear();
            self.bits.extend_from_slice(&raw[..raw.len().min(bytes)]);
            self.width = key.width;
            self.height = key.height;
            self.revision = key.revision;
        }
        if !band.is_empty() {
            self.mask.resize(self.raster.len(), 0);
            self.rebuild_mask(
                land,
                cam,
                band.clone(),
                0..self.raster.width as usize,
                extent,
            );
            self.index_rows(band, None);
            self.cam = Some(cam);
            self.rebuilds = self.rebuilds.saturating_add(1);
        }
    }

    /// The opaque diamond can extend beyond a short SHP frame. Use the
    /// decoded sheet size, including odd and non-standard mod dimensions.
    fn stamp_extent(&self) -> (i32, i32) {
        match &self.frames {
            Some(frames) => frames.iter().fold((HALF_W + 1, HALF_H + 1), |(w, h), f| {
                (w.max((f.w + 1) / 2), h.max((f.h + 1) / 2))
            }),
            None => {
                let p = diamond_patch();
                ((p.w + 1) / 2, (p.h + 1) / 2)
            }
        }
    }

    fn shift_mask(&mut self, land: &Terrain, cam: (i32, i32), extent: (i32, i32)) -> bool {
        let Some((x, y)) = self.cam else { return false };
        let dx = cam.0.saturating_sub(x);
        let dy = cam.1.saturating_sub(y);
        if dx.unsigned_abs() >= self.raster.width as u32 / 2
            || dy.unsigned_abs() >= self.raster.height as u32 / 2
            || self.mask.len() != self.raster.len()
            || extent.0 > VIEW_PAD
            || extent.1 > VIEW_PAD
        {
            return false;
        }
        // One overlapping copy also moves partial rows. The wrapped fragments
        // are precisely the columns replaced below, including on diagonals.
        let delta = dy * self.raster.width + dx;
        let src = delta.max(0) as usize;
        let dst = (-delta).max(0) as usize;
        self.mask.copy_within(src..self.raster.len() - dst, dst);
        let (w, h) = (self.raster.width as usize, self.raster.height as usize);
        let top = (-dy).max(0) as usize;
        let bottom = h - dy.max(0) as usize;
        let exposed = if dy < 0 { 0..top } else { bottom..h };
        if dy != 0 {
            self.rebuild_mask(land, cam, exposed.clone(), 0..w, extent);
        }
        if dx == 0 {
            let src = dy.max(0) as usize..h - top;
            self.rows.copy_within(src.clone(), top);
            self.shaded.copy_within(src, top);
            self.index_rows(exposed, None);
        } else {
            let cols = if dx < 0 {
                0..(-dx) as usize
            } else {
                w - dx as usize..w
            };
            self.rebuild_mask(land, cam, top..bottom, cols, extent);
            self.index_rows(0..h, (dy == 0).then_some((dx, extent.0)));
        }
        true
    }

    /// Sight is already projected. A changed bit can alter the frame of
    /// any of its eight neighbours, two half-tile heights in either direction.
    /// Redraw the entire affected band so overlapping stamps also disappear
    /// correctly when sight is gained, lost or reset.
    fn changed_rows(&self, raw: &[u8], cam: (i32, i32), radius: i32) -> std::ops::Range<usize> {
        let reach = radius + 2 * HALF_H;
        let mut top = self.raster.height;
        let mut bottom = 0;
        for (byte, (&before, &after)) in self.bits.iter().zip(raw).enumerate() {
            let mut diff = before ^ after;
            while diff != 0 {
                let index = (byte * 8 + diff.trailing_zeros() as usize) as i32;
                diff &= diff - 1;
                let y = index / self.width;
                if y >= self.height {
                    break;
                }
                let x = index % self.width;
                let center = ((x + y) * HALF_H + ORIGIN_Y).saturating_sub(cam.1);
                top = top.min(center.saturating_sub(reach));
                bottom = bottom.max(center.saturating_add(reach));
                if top <= 0 && bottom >= self.raster.height {
                    return 0..self.raster.height as usize;
                }
            }
        }
        top.max(0) as usize..bottom.min(self.raster.height) as usize
    }

    /// Empty slice means no shroud. Each `[left, right)` includes feathered
    /// edges, and `(0, 0)` denotes a completely opaque scanline.
    pub(crate) fn visible_rows(&self) -> &[(u16, u16)] {
        &self.rows
    }

    /// A quick click can refer to the displayed camera while the next
    /// presentation has already moved the mask. Sample the same world point.
    pub(crate) fn obscures_pick(&self, camera: (i32, i32), point: (i32, i32)) -> bool {
        let Some(cam) = self.cam else { return false };
        let x = point.0 + (camera.0 - cam.0);
        let y = point.1 + (camera.1 - cam.1);
        (0..self.raster.width).contains(&x)
            && (0..self.raster.height).contains(&y)
            && self.opaque_at(x, y)
    }

    /// Prevent a displaced sample from carrying unseen terrain across the shroud.
    pub(crate) fn opaque_at(&self, x: i32, y: i32) -> bool {
        debug_assert!((0..self.raster.width).contains(&x) && (0..self.raster.height).contains(&y));
        self.mask.get((y * self.raster.width + x) as usize) == Some(&255)
    }

    /// Shaded blocks are relative to the first visible pixel. Keep their bits
    /// when a horizontal pan translates the entire visible interval intact.
    fn shifted_bounds(
        (left, right): (u16, u16),
        row: &[u8],
        dx: i32,
        radius: i32,
    ) -> Option<(u16, u16)> {
        let (left, right) = (i32::from(left), i32::from(right));
        // A stamp touching the new strip can reach back by up to its full
        // width. Retained opaque pixels stay opaque under max blending.
        let (strip, intact) = if dx > 0 {
            (
                &row[(row.len() as i32 - dx) as usize..],
                left >= dx && right <= row.len() as i32 - 2 * radius,
            )
        } else {
            (
                &row[..(-dx) as usize],
                right <= row.len() as i32 + dx && left >= 2 * radius,
            )
        };
        if (left != right && !intact) || strip.iter().any(|&a| a != 255) {
            return None;
        }
        if left == right {
            return Some((0, 0));
        }
        Some(((left - dx) as u16, (right - dx) as u16))
    }

    fn index_rows(&mut self, band: std::ops::Range<usize>, horizontal: Option<(i32, i32)>) {
        self.rows.resize(self.raster.height as usize, (0, 0));
        self.shaded.resize(self.raster.height as usize, 0);
        for y in band {
            let offset = y * self.raster.width as usize;
            let row = &self.mask[offset..offset + self.raster.width as usize];
            if let Some((dx, radius)) = horizontal
                && let Some(bounds) = Self::shifted_bounds(self.rows[y], row, dx, radius)
            {
                self.rows[y] = bounds;
                continue;
            }
            // Skip solid black margins a block at a time. This dominates
            // horizontal pans early in a match, when most of the map is dark.
            const OPAQUE: [u8; BLOCK] = [255; BLOCK];
            let (blocks, _) = row.as_chunks::<BLOCK>();
            let prefix = blocks.iter().take_while(|b| **b == OPAQUE).count() * BLOCK;
            let Some(first) = row[prefix..].iter().position(|&a| a != 255) else {
                self.rows[y] = (0, 0);
                self.shaded[y] = 0;
                continue;
            };
            let left = prefix + first;
            let suffix = row
                .rchunks_exact(BLOCK)
                .take_while(|&b| b == OPAQUE)
                .count()
                * BLOCK;
            let right = row[..row.len() - suffix]
                .iter()
                .rposition(|&a| a != 255)
                .unwrap_or(left)
                + 1;
            self.rows[y] = (left as u16, right as u16);
            let mut blocks = 0;
            for (i, block) in row[left..right].chunks(self.raster.block()).enumerate() {
                if block.iter().any(|&v| v != 0) {
                    blocks |= 1u64 << i;
                }
            }
            self.shaded[y] = blocks;
        }
    }

    /// The opaque margins can be copied as RGBA rows. Inside the bounds a
    /// second explored area can leave opaque pixels between the two areas.
    pub(crate) fn apply(&self, c: &mut Canvas) {
        let width = c.w.min(self.raster.width as usize);
        if width == 0 {
            return;
        }
        let block_size = self.raster.block();
        for (y, &(start, end)) in self.rows.iter().take(c.h).enumerate() {
            let left = usize::from(start).min(width);
            let right = usize::from(end).min(width);
            let offset = y * c.w * 4;
            let dst = &mut c.pixels[offset..offset + width * 4];
            if left == right {
                as_pixels_mut(dst).fill([0, 0, 0, 255]);
                continue;
            }
            as_pixels_mut(&mut dst[..left * 4]).fill([0, 0, 0, 255]);
            as_pixels_mut(&mut dst[right * 4..]).fill([0, 0, 0, 255]);
            let base = y * self.raster.width as usize;
            let mut blocks = self.shaded[y];
            while blocks != 0 {
                let x0 = left + blocks.trailing_zeros() as usize * block_size;
                if x0 >= right {
                    break;
                }
                blocks &= blocks - 1;
                let x1 = (x0 + block_size).min(right);
                let alphas = &self.mask[base + x0..base + x1];
                for (pixel, &a) in as_pixels_mut(&mut dst[x0 * 4..x1 * 4])
                    .iter_mut()
                    .zip(alphas)
                {
                    if a != 0 {
                        let keep = u16::from(255 - a);
                        pixel[0] = ((u16::from(pixel[0]) * keep) / 255) as u8;
                        pixel[1] = ((u16::from(pixel[1]) * keep) / 255) as u8;
                        pixel[2] = ((u16::from(pixel[2]) * keep) / 255) as u8;
                        pixel[3] = 255;
                    }
                }
            }
        }
    }

    fn release(&mut self) {
        self.rows.clear();
        self.shaded.clear();
        self.mask.clear();
        self.bits.clear();
        self.width = 0;
        self.height = 0;
        self.revision = 0;
        self.cam = None;
    }

    fn rebuild_mask(
        &mut self,
        land: &Terrain,
        cam: (i32, i32),
        band: std::ops::Range<usize>,
        cols: std::ops::Range<usize>,
        (rx_pad, ry_pad): (i32, i32),
    ) {
        let band_top = band.start as i32;
        let band_bottom = band.end as i32;
        let pixels = band.start * self.raster.width as usize..band.end * self.raster.width as usize;
        if cols.len() == self.raster.width as usize {
            self.mask[pixels.clone()].fill(0);
        } else {
            let rows = self.mask[pixels.clone()].chunks_exact_mut(self.raster.width as usize);
            for row in rows {
                row[cols.clone()].fill(0);
            }
        }
        let (min_rx, max_rx, min_ry, max_ry) = cell_range_for_view(cam, 0, self.raster);
        // Split so mask mutates without overlapping the frames borrow.
        let frames = self.frames.take();
        let use_shp = frames.is_some();

        for ry in min_ry..=max_ry {
            for rx in min_rx..=max_rx {
                let (sx, sy) = cell_screen(land, rx, ry, cam);
                if sy + ry_pad <= band_top
                    || sy - ry_pad >= band_bottom
                    || sx + rx_pad <= cols.start as i32
                    || sx - rx_pad >= cols.end as i32
                    // Preserve the original viewport cutoff for oversized mod art.
                    || sx + HALF_W < -VIEW_PAD
                    || sx - HALF_W > self.raster.width + VIEW_PAD
                    || sy + HALF_H < -VIEW_PAD
                    || sy - HALF_H > self.raster.height + VIEW_PAD
                {
                    continue;
                }
                // Stamps combine by max. Where a horizontal stamp extends
                // into the retained region, repeating it is idempotent.
                if self.unexplored(rx, ry) {
                    if use_shp {
                        stamp_solid_diamond(
                            self.raster.width,
                            &mut self.mask[pixels.clone()],
                            sx,
                            sy - band_top,
                        );
                    } else {
                        stamp_diamond(
                            self.raster.width,
                            &mut self.mask[pixels.clone()],
                            sx,
                            sy - band_top,
                        );
                    }
                    continue;
                }
                if !use_shp {
                    continue;
                }
                let frame = shroud_frame_index(
                    false,
                    [
                        self.unexplored(rx, ry - 1),
                        self.unexplored(rx + 1, ry),
                        self.unexplored(rx, ry + 1),
                        self.unexplored(rx - 1, ry),
                    ],
                    [
                        self.unexplored(rx - 1, ry - 1),
                        self.unexplored(rx + 1, ry - 1),
                        self.unexplored(rx + 1, ry + 1),
                        self.unexplored(rx - 1, ry + 1),
                    ],
                );
                if frame == 0 {
                    continue;
                }
                if let Some(art) = frames.as_ref().and_then(|f| f.get(usize::from(frame))) {
                    stamp_frame(
                        self.raster.width,
                        &mut self.mask[pixels.clone()],
                        art,
                        sx,
                        sy - band_top,
                    );
                }
            }
        }
        self.frames = frames;
    }

    fn unexplored(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return true;
        }
        let i = (y as usize) * (self.width as usize) + (x as usize);
        let byte = i / 8;
        let bit = i % 8;
        if byte >= self.bits.len() {
            return true;
        }
        self.bits[byte] & (1 << bit) == 0
    }
}

fn vision_key(state: &BattleResponse) -> Option<VisionKey> {
    match state {
        BattleResponse::State {
            vision: Some(v), ..
        } => Some(VisionKey {
            width: v.width,
            height: v.height,
            revision: v.revision,
        }),
        _ => None,
    }
}

fn vision_bits(state: &BattleResponse) -> Option<&[u8]> {
    match state {
        BattleResponse::State {
            vision: Some(v), ..
        } => Some(v.bits.packed()),
        _ => None,
    }
}

fn cells_len(width: i32, height: i32) -> usize {
    let w = usize::try_from(width.max(0)).unwrap_or(0);
    let h = usize::try_from(height.max(0)).unwrap_or(0);
    w.saturating_mul(h)
}

#[cfg(test)]
fn mask_len() -> usize {
    (VIEW_W as usize).saturating_mul(VIEW_H as usize)
}

// Height is accounted for when sight is revealed. Projecting each cell
// again would tear neighbouring masks apart along cliff faces.
fn cell_screen(_land: &Terrain, rx: i32, ry: i32, cam: (i32, i32)) -> (i32, i32) {
    let (wx, wy) = ((rx - ry) * HALF_W, (rx + ry) * HALF_H);
    (wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y)
}

fn cell_range_for_view(cam: (i32, i32), max_z: i32, raster: Raster) -> (i32, i32, i32, i32) {
    let corners = [
        (0, 0),
        (raster.width, 0),
        (0, raster.height),
        (raster.width, raster.height),
    ];
    let mut min_rx = f64::INFINITY;
    let mut max_rx = f64::NEG_INFINITY;
    let mut min_ry = f64::INFINITY;
    let mut max_ry = f64::NEG_INFINITY;
    for z_assume in [0_i32, max_z.max(0)] {
        for &(px, py) in &corners {
            let wx = px + cam.0 - ORIGIN_X;
            let wy = py + cam.1 - ORIGIN_Y;
            let (rx, ry) = world_to_cell(wx, wy, z_assume);
            min_rx = min_rx.min(rx);
            max_rx = max_rx.max(rx);
            min_ry = min_ry.min(ry);
            max_ry = max_ry.max(ry);
        }
    }
    let margin = 2 + (VIEW_PAD + HALF_H - 1) / HALF_H;
    (
        (min_rx.floor() as i32).saturating_sub(margin),
        (max_rx.ceil() as i32).saturating_add(margin),
        (min_ry.floor() as i32).saturating_sub(margin),
        (max_ry.ceil() as i32).saturating_add(margin),
    )
}

fn world_to_cell(wx: i32, wy: i32, z_assume: i32) -> (f64, f64) {
    let a = f64::from(wx) / f64::from(HALF_W);
    let b = f64::from(wy) / f64::from(HALF_H) + f64::from(z_assume);
    ((a + b) * 0.5, (b - a) * 0.5)
}

fn diamond_patch() -> &'static DiamondPatch {
    static PATCH: OnceLock<DiamondPatch> = OnceLock::new();
    PATCH.get_or_init(|| {
        let hw = SEAL_HW;
        let hh = SEAL_HH;
        let soft = SOFT;
        let pad = ((hw.max(hh) * (1.0 + soft)).ceil() as i32) + 1;
        let w = pad * 2 + 1;
        let h = w;
        let ox = pad;
        let oy = pad;
        let mut alphas = vec![0u8; (w as usize) * (h as usize)];
        for py in 0..h {
            for px in 0..w {
                let mx = ((px - ox) as f32 + 0.5).abs() / hw;
                let my = ((py - oy) as f32 + 0.5).abs() / hh;
                let m = mx + my;
                let alpha = if m <= 1.0 {
                    255
                } else if m < 1.0 + soft {
                    (((1.0 + soft - m) / soft) * 255.0) as u8
                } else {
                    0
                };
                alphas[(py as usize) * (w as usize) + (px as usize)] = alpha;
            }
        }
        DiamondPatch {
            w,
            h,
            ox,
            oy,
            alphas,
        }
    })
}

/// Stamp an unexplored iso diamond from the pre-rasterized soft patch.
fn stamp_diamond(stride: i32, mask: &mut [u8], cx: i32, cy: i32) {
    let patch = diamond_patch();
    stamp_alpha(
        stride,
        mask,
        &patch.alphas,
        patch.w,
        patch.h,
        cx - patch.ox,
        cy - patch.oy,
    );
}

/// The diamond is identical at every integer center. Precompute the same
/// half-pixel inclusion test as the rasterizer, then fill the covered runs.
fn stamp_solid_diamond(stride: i32, mask: &mut [u8], cx: i32, cy: i32) {
    const HALF: usize = HALF_H as usize + 1;
    static SPANS: OnceLock<[i32; HALF]> = OnceLock::new();
    let spans = SPANS.get_or_init(|| {
        std::array::from_fn(|y| {
            let my = (y as f32 + 0.5) / SEAL_HH;
            (0..=HALF_W)
                .take_while(|&x| (x as f32 + 0.5) / SEAL_HW + my <= 1.0)
                .count() as i32
        })
    });
    let height = (mask.len() / stride as usize) as i32;
    for py in (cy - HALF as i32).max(0)..(cy + HALF as i32).min(height) {
        let dy = if py < cy { cy - py - 1 } else { py - cy };
        let reach = spans[dy as usize];
        let left = (cx - reach).max(0);
        let right = (cx + reach).min(stride);
        if left < right {
            let offset = py as usize * stride as usize;
            mask[offset + left as usize..offset + right as usize].fill(255);
        }
    }
}

fn stamp_frame(stride: i32, mask: &mut [u8], frame: &ShroudFrame, cx: i32, cy: i32) {
    stamp_alpha(
        stride,
        mask,
        &frame.alphas,
        frame.w,
        frame.h,
        cx - frame.w / 2,
        cy - frame.h / 2,
    );
}

fn stamp_alpha(stride: i32, mask: &mut [u8], src: &[u8], w: i32, h: i32, left: i32, top: i32) {
    let height = (mask.len() / stride as usize) as i32;
    let x0 = left.max(0);
    let x1 = (left + w).min(stride);
    if x0 >= x1 {
        return;
    }
    let len = (x1 - x0) as usize;
    for py in top.max(0)..(top + h).min(height) {
        let a = (py - top) as usize * w as usize + (x0 - left) as usize;
        let b = py as usize * stride as usize + x0 as usize;
        for (dst, &alpha) in mask[b..b + len].iter_mut().zip(&src[a..a + len]) {
            *dst = (*dst).max(alpha);
        }
    }
}

#[cfg(test)]
fn apply_mask_reference(c: &mut Canvas, mask: &[u8]) {
    let cw = c.w;
    let ch = c.h;
    let mw = VIEW_W as usize;
    let mh = VIEW_H as usize;
    if mask.len() < mw.saturating_mul(mh) || cw == 0 || ch == 0 {
        return;
    }
    let y_end = mh.min(ch);
    let x_end = mw.min(cw);
    for y in 0..y_end {
        let row_m = y * mw;
        let row_c = y * cw * 4;
        for x in 0..x_end {
            let a = mask[row_m + x];
            if a == 0 {
                continue;
            }
            let i = row_c + x * 4;
            if a == 255 {
                c.pixels[i] = 0;
                c.pixels[i + 1] = 0;
                c.pixels[i + 2] = 0;
                c.pixels[i + 3] = 255;
            } else {
                let keep = u16::from(255 - a);
                c.pixels[i] = ((u16::from(c.pixels[i]) * keep) / 255) as u8;
                c.pixels[i + 1] = ((u16::from(c.pixels[i + 1]) * keep) / 255) as u8;
                c.pixels[i + 2] = ((u16::from(c.pixels[i + 2]) * keep) / 255) as u8;
                c.pixels[i + 3] = 255;
            }
        }
    }
}

/// Neighbourhood → atlas frame. Unexplored center is always 15.
fn shroud_frame_index(center: bool, edges: [bool; 4], corners: [bool; 4]) -> u8 {
    if center {
        return 15;
    }

    let mut corners = corners;
    for i in 0..4 {
        if edges[i] {
            corners[i] = false;
            corners[(i + 1) % 4] = false;
        }
    }

    let edge_bits = pack4(edges);
    let corner_bits = pack4(corners);
    if corner_bits == 0 {
        return edge_bits;
    }
    if edge_bits == 0 {
        return CORNER_ONLY[usize::from(corner_bits)];
    }

    let edge_count = edges.iter().filter(|&&edge| edge).count();
    match edge_count {
        1 => single_edge_frame(edges, corners),
        2 => adjacent_edge_frame(edges),
        _ => edge_bits,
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

fn load_shroud_frames(lib: &Library) -> Option<Vec<ShroudFrame>> {
    if !lib.has(SHROUD_FILE) {
        return None;
    }
    let bytes = lib.read(SHROUD_FILE).ok()?;
    let shp = Shp::parse(&bytes).ok()?;
    if shp.frame_count() <= SHROUD_FRAME_MAX || shp.width == 0 || shp.height == 0 {
        return None;
    }
    let sheet_w = shp.width;
    let sheet_h = shp.height;
    let mut frames = Vec::with_capacity(SHROUD_FRAME_MAX + 1);
    for index in 0..=SHROUD_FRAME_MAX {
        let fr = shp.frame(index).ok()?;
        let mut alphas = vec![0u8; sheet_w.saturating_mul(sheet_h)];
        if fr.width > 0 && fr.height > 0 && fr.pixels.len() >= fr.width.saturating_mul(fr.height) {
            for row in 0..fr.height {
                let dy = fr.y + row as i32;
                if dy < 0 || dy as usize >= sheet_h {
                    continue;
                }
                for col in 0..fr.width {
                    let dx = fr.x + col as i32;
                    if dx < 0 || dx as usize >= sheet_w {
                        continue;
                    }
                    let idx = fr.pixels[row * fr.width + col];
                    let a = palette_fog_alpha(idx);
                    if a != 0 {
                        alphas[dy as usize * sheet_w + dx as usize] = a;
                    }
                }
            }
        }
        if index == 15 {
            seal_unexplored_frame(&mut alphas, sheet_w, sheet_h);
        }
        frames.push(ShroudFrame {
            w: sheet_w as i32,
            h: sheet_h as i32,
            alphas,
        });
    }
    Some(frames)
}

/// Palette → fog alpha. Index 0 / 254 clear; ≤2 black; ≥127 clear; else (idx−2)/125.
fn palette_fog_alpha(idx: u8) -> u8 {
    if idx == 0 || idx == 254 {
        return 0;
    }
    if idx <= 2 {
        return 255;
    }
    if idx >= 127 {
        return 0;
    }
    let grey = (u32::from(idx) - 2) * 255 / 125;
    (255u32.saturating_sub(grey.min(255))) as u8
}

fn seal_unexplored_frame(alphas: &mut [u8], width: usize, height: usize) {
    if width == 0 || height == 0 || alphas.len() < width.saturating_mul(height) {
        return;
    }
    let hw = width as f32 * 0.5;
    let hh = height as f32 * 0.5;
    let cx = width as f32 * 0.5;
    let cy = height as f32 * 0.5;
    let limit = 1.0 + 1.0 / hw.min(hh);
    for y in 0..height {
        let py = (y as f32 + 0.5 - cy) / hh;
        for x in 0..width {
            let px = (x as f32 + 0.5 - cx) / hw;
            if px.abs() + py.abs() > limit {
                continue;
            }
            alphas[y * width + x] = 255;
        }
    }
}

#[cfg(test)]
mod tests;
