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
const _: () = assert!((VIEW_W as usize).div_ceil(BLOCK) <= u64::BITS as usize);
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
    /// Viewport alpha mask (`VIEW_W * VIEW_H`); empty when idle.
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
    /// Load `shroud.shp` once per battle into greyscale fog masks.
    /// Missing or invalid art falls back to the soft-diamond path.
    pub fn new(lib: &Library) -> Self {
        Self {
            frames: load_shroud_frames(lib),
            ..Self::default()
        }
    }

    /// Paint shroud into the battle viewport (`0..1112 × 0..960`). Skips when
    /// `state` has no vision. Never writes the HUD strip (`x >= 1112`).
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
        let moved = self.cam != Some(cam) || self.mask.len() != mask_len();
        let reload = !same_grid || self.revision != key.revision || self.bits.len() != bytes;
        if !moved && !reload {
            return;
        }
        let mut band = 0..VIEW_H as usize;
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
            self.mask.resize(mask_len(), 0);
            self.rebuild_mask(land, cam, band.clone(), 0..VIEW_W as usize, extent);
            self.index_rows(band);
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
        if dx.unsigned_abs() >= VIEW_W as u32 / 2
            || dy.unsigned_abs() >= VIEW_H as u32 / 2
            || self.mask.len() != mask_len()
            || extent.0 > VIEW_PAD
            || extent.1 > VIEW_PAD
        {
            return false;
        }
        // One overlapping copy also moves partial rows. The wrapped fragments
        // are precisely the columns replaced below, including on diagonals.
        let delta = dy * VIEW_W + dx;
        let src = delta.max(0) as usize;
        let dst = (-delta).max(0) as usize;
        self.mask.copy_within(src..mask_len() - dst, dst);
        let (w, h) = (VIEW_W as usize, VIEW_H as usize);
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
            self.index_rows(exposed);
        } else {
            let cols = if dx < 0 {
                0..(-dx) as usize
            } else {
                w - dx as usize..w
            };
            self.rebuild_mask(land, cam, top..bottom, cols, extent);
            self.index_rows(0..h);
        }
        true
    }

    /// Sight is already projected. A changed bit can alter the frame of
    /// any of its eight neighbours, two half-tile heights in either direction.
    /// Redraw the entire affected band so overlapping stamps also disappear
    /// correctly when sight is gained, lost or reset.
    fn changed_rows(&self, raw: &[u8], cam: (i32, i32), radius: i32) -> std::ops::Range<usize> {
        let reach = radius + 2 * HALF_H;
        let mut top = VIEW_H;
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
                if top <= 0 && bottom >= VIEW_H {
                    return 0..VIEW_H as usize;
                }
            }
        }
        top.max(0) as usize..bottom.min(VIEW_H) as usize
    }

    /// Empty slice means no shroud. Each `[left, right)` includes feathered
    /// edges, and `(0, 0)` denotes a completely opaque scanline.
    pub(crate) fn visible_rows(&self) -> &[(u16, u16)] {
        &self.rows
    }

    /// Prevent a displaced sample from carrying unseen terrain across the shroud.
    pub(crate) fn opaque_at(&self, x: i32, y: i32) -> bool {
        debug_assert!((0..VIEW_W).contains(&x) && (0..VIEW_H).contains(&y));
        self.mask.get((y * VIEW_W + x) as usize) == Some(&255)
    }

    fn index_rows(&mut self, band: std::ops::Range<usize>) {
        const CLEAR: [u8; BLOCK] = [0; BLOCK];
        self.rows.resize(VIEW_H as usize, (0, 0));
        self.shaded.resize(VIEW_H as usize, 0);
        for y in band {
            let offset = y * VIEW_W as usize;
            let row = &self.mask[offset..offset + VIEW_W as usize];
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
            for (i, block) in row[left..right].chunks(BLOCK).enumerate() {
                if block != &CLEAR[..block.len()] {
                    blocks |= 1u64 << i;
                }
            }
            self.shaded[y] = blocks;
        }
    }

    /// The opaque margins can be copied as RGBA rows. Inside the bounds a
    /// second explored area can leave opaque pixels between the two areas.
    pub(crate) fn apply(&self, c: &mut Canvas) {
        static BLACK: [[u8; 4]; VIEW_W as usize] = [[0, 0, 0, 255]; VIEW_W as usize];
        let width = c.w.min(VIEW_W as usize);
        if width == 0 {
            return;
        }
        let black = BLACK.as_flattened();
        for (y, &(start, end)) in self.rows.iter().take(c.h).enumerate() {
            let left = usize::from(start).min(width);
            let right = usize::from(end).min(width);
            let offset = y * c.w * 4;
            let dst = &mut c.pixels[offset..offset + width * 4];
            if left == right {
                dst.copy_from_slice(&black[..width * 4]);
                continue;
            }
            dst[..left * 4].copy_from_slice(&black[..left * 4]);
            dst[right * 4..].copy_from_slice(&black[..(width - right) * 4]);
            let base = y * VIEW_W as usize;
            let mut blocks = self.shaded[y];
            while blocks != 0 {
                let x0 = left + blocks.trailing_zeros() as usize * BLOCK;
                if x0 >= right {
                    break;
                }
                blocks &= blocks - 1;
                let x1 = (x0 + BLOCK).min(right);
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
        let pixels = band.start * VIEW_W as usize..band.end * VIEW_W as usize;
        if cols.len() == VIEW_W as usize {
            self.mask[pixels.clone()].fill(0);
        } else {
            let (rows, _) = self.mask[pixels.clone()].as_chunks_mut::<{ VIEW_W as usize }>();
            for row in rows {
                row[cols.clone()].fill(0);
            }
        }
        let (min_rx, max_rx, min_ry, max_ry) = cell_range_for_view(cam, 0);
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
                    || sx - HALF_W > VIEW_W + VIEW_PAD
                    || sy + HALF_H < -VIEW_PAD
                    || sy - HALF_H > VIEW_H + VIEW_PAD
                {
                    continue;
                }
                // Stamps combine by max. Where a horizontal stamp extends
                // into the retained region, repeating it is idempotent.
                if self.unexplored(rx, ry) {
                    if use_shp {
                        stamp_solid_diamond(&mut self.mask[pixels.clone()], sx, sy - band_top);
                    } else {
                        stamp_diamond(&mut self.mask[pixels.clone()], sx, sy - band_top);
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
                    stamp_frame(&mut self.mask[pixels.clone()], art, sx, sy - band_top);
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

fn mask_len() -> usize {
    (VIEW_W as usize).saturating_mul(VIEW_H as usize)
}

// Height is accounted for when sight is revealed. Projecting each cell
// again would tear neighbouring masks apart along cliff faces.
fn cell_screen(_land: &Terrain, rx: i32, ry: i32, cam: (i32, i32)) -> (i32, i32) {
    let (wx, wy) = ((rx - ry) * HALF_W, (rx + ry) * HALF_H);
    (wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y)
}

fn cell_range_for_view(cam: (i32, i32), max_z: i32) -> (i32, i32, i32, i32) {
    let corners = [(0, 0), (VIEW_W, 0), (0, VIEW_H), (VIEW_W, VIEW_H)];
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
fn stamp_diamond(mask: &mut [u8], cx: i32, cy: i32) {
    let patch = diamond_patch();
    stamp_alpha(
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
fn stamp_solid_diamond(mask: &mut [u8], cx: i32, cy: i32) {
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
    let height = (mask.len() / VIEW_W as usize) as i32;
    for py in (cy - HALF as i32).max(0)..(cy + HALF as i32).min(height) {
        let dy = if py < cy { cy - py - 1 } else { py - cy };
        let reach = spans[dy as usize];
        let left = (cx - reach).max(0);
        let right = (cx + reach).min(VIEW_W);
        if left < right {
            let offset = py as usize * VIEW_W as usize;
            mask[offset + left as usize..offset + right as usize].fill(255);
        }
    }
}

fn stamp_frame(mask: &mut [u8], frame: &ShroudFrame, cx: i32, cy: i32) {
    stamp_alpha(
        mask,
        &frame.alphas,
        frame.w,
        frame.h,
        cx - frame.w / 2,
        cy - frame.h / 2,
    );
}

fn stamp_alpha(mask: &mut [u8], src: &[u8], w: i32, h: i32, left: i32, top: i32) {
    let height = (mask.len() / VIEW_W as usize) as i32;
    let x0 = left.max(0);
    let x1 = (left + w).min(VIEW_W);
    if x0 >= x1 {
        return;
    }
    let len = (x1 - x0) as usize;
    for py in top.max(0)..(top + h).min(height) {
        let a = (py - top) as usize * w as usize + (x0 - left) as usize;
        let b = py as usize * VIEW_W as usize + x0 as usize;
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
mod tests {
    use super::*;
    use crate::library::Library;
    use rera21_assets::map::Map;
    use rera21_match::battle::{BattleResponse, BattleSession};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn td_mix(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_u16(&mut bytes, files.len() as u16);
        let data_size: u32 = files.iter().map(|(_, p)| p.len() as u32).sum();
        push_u32(&mut bytes, data_size);
        let mut rel = 0u32;
        for (name, payload) in files {
            push_u32(&mut bytes, rera21_assets::mix::hash_filename(name));
            push_u32(&mut bytes, rel);
            push_u32(&mut bytes, payload.len() as u32);
            rel = rel.saturating_add(payload.len() as u32);
        }
        for (_, payload) in files {
            bytes.extend_from_slice(payload);
        }
        bytes
    }

    fn write_bytes(path: &std::path::Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut f = File::create(path).unwrap();
        f.write_all(bytes).unwrap();
    }

    fn temp_root(label: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!("rera21-fog-{}-{}-{}", label, std::process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_lib() -> (PathBuf, Library) {
        let root = temp_root("fog");
        let nested = td_mix(&[("c.ini", b"1")]);
        write_bytes(
            &root.join("language.mix"),
            &td_mix(&[("cache.mix", nested.as_slice())]),
        );
        write_bytes(
            &root.join("ra2.mix"),
            &td_mix(&[
                ("cache.mix", nested.as_slice()),
                ("load.mix", nested.as_slice()),
                ("local.mix", nested.as_slice()),
                ("neutral.mix", nested.as_slice()),
                ("conquer.mix", nested.as_slice()),
                ("generic.mix", nested.as_slice()),
                ("isogen.mix", nested.as_slice()),
                ("cameo.mix", nested.as_slice()),
            ]),
        );
        write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
        write_bytes(&root.join("isotem.pal"), &[0u8; 768]);
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        (root, lib)
    }

    fn empty_land(lib: &Library) -> Terrain {
        let map = Map {
            width: 12,
            height: 10,
            theater: "TEMPERATE".into(),
            local: [0, 0, 12, 10],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: Vec::new(),
        };
        Terrain::load(lib, "ra2", map).expect("terrain")
    }

    fn shroud_state(player: (i32, i32), sight: u16) -> BattleResponse {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "shroud": true,
            "width": 12,
            "height": 10,
            "blocked": [],
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": player.0, "y": player.1, "hp": 100, "sight": sight},
                {"id": 2, "side": 1, "kind": 0, "x": 11, "y": 9, "hp": 100}
            ]
        });
        session.handle(&serde_json::to_vec(&body).unwrap())
    }

    fn px(c: &Canvas, x: usize, y: usize) -> [u8; 4] {
        let i = (y * c.w + x) * 4;
        [
            c.pixels[i],
            c.pixels[i + 1],
            c.pixels[i + 2],
            c.pixels[i + 3],
        ]
    }

    fn cam_for_cell(land: &Terrain, x: i32, y: i32) -> (i32, i32) {
        land.world(x, y)
    }

    /// Synthetic 60×30 shroud sheet: frames 0..=46 (+pad to 47).
    fn synthetic_shroud_shp() -> Vec<u8> {
        const W: i16 = 60;
        const H: i16 = 30;
        let n = (SHROUD_FRAME_MAX + 1) as i16;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&W.to_le_bytes());
        bytes.extend_from_slice(&H.to_le_bytes());
        bytes.extend_from_slice(&n.to_le_bytes());
        let header_end = 8 + (n as usize) * 24;
        let mut payloads = Vec::new();
        for frame in 0..n {
            let pixels = synthetic_frame_pixels(frame as usize, W as usize, H as usize);
            let offset = (header_end + payloads.len()) as i32;
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&W.to_le_bytes());
            bytes.extend_from_slice(&H.to_le_bytes());
            bytes.push(1);
            bytes.extend_from_slice(&[0, 0, 0]);
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&offset.to_le_bytes());
            payloads.extend_from_slice(&pixels);
        }
        bytes.extend_from_slice(&payloads);
        bytes
    }

    fn synthetic_frame_pixels(frame: usize, w: usize, h: usize) -> Vec<u8> {
        let mut px = vec![254u8; w * h];
        match frame {
            0 => {}
            15 => px.fill(1),
            // North edge: dark band on the top half, clear below — soft mid row.
            1 => {
                for y in 0..h {
                    let idx = if y < h / 3 {
                        1u8
                    } else if y < (h * 2) / 3 {
                        40u8
                    } else {
                        200u8
                    };
                    for x in 0..w {
                        px[y * w + x] = idx;
                    }
                }
            }
            _ => {
                // Mild partial so unused frames still decode.
                for y in 0..h {
                    for x in 0..w {
                        px[y * w + x] = if (x + y) % 5 == 0 { 40 } else { 200 };
                    }
                }
            }
        }
        px
    }

    fn test_lib_with_shroud() -> (PathBuf, Library) {
        let (root, _) = test_lib();
        write_bytes(&root.join(SHROUD_FILE), &synthetic_shroud_shp());
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        (root, lib)
    }

    #[test]
    fn row_bounds_and_mask_match_full_scan_for_all_alphas_and_clipped_views() {
        let w = VIEW_W as usize;
        let mut fog = Fog {
            mask: vec![255; mask_len()],
            ..Fog::default()
        };
        fog.mask[w..2 * w].fill(0);
        fog.mask[2 * w + 7] = 254;
        fog.mask[2 * w + 950] = 1;
        fog.mask[4 * w - 1] = 128;
        fog.mask[4 * w] = 0;
        for y in 5..261 {
            for a in 0..256 {
                fog.mask[y * w + 31 + a] = a as u8;
            }
        }
        fog.index_rows(0..VIEW_H as usize);
        assert_eq!(fog.visible_rows().len(), VIEW_H as usize);
        assert_eq!(
            &fog.visible_rows()[..6],
            &[(0, 0), (0, 1112), (7, 951), (1111, 1112), (0, 1), (31, 286)]
        );
        for (width, height) in [(0, 10), (6, 3), (140, 261), (w, 261), (1280, 961)] {
            let mut actual = Canvas {
                labels: Default::default(),
                w: width,
                h: height,
                pixels: Vec::with_capacity(width * height * 4),
            };
            for y in 0..height {
                let v = y.wrapping_sub(5) as u8;
                for x in 0..width {
                    actual.pixels.extend_from_slice(&[v, !v, x as u8, 73]);
                }
            }
            let mut expected = actual.clone();
            apply_mask_reference(&mut expected, &fog.mask);
            fog.apply(&mut actual);
            assert!(
                actual.pixels == expected.pixels,
                "mask mismatch at {width}x{height}"
            );
        }
    }

    #[test]
    fn no_vision_skips_and_leaves_canvas() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let mut fog = Fog::default();
        let mut c = Canvas::new();
        c.clear([40, 50, 60, 255]);
        let state = BattleResponse::State {
            tick: 0,
            winner: None,
            units: Box::new(Vec::new()),
            credits: 0,
            queue: Box::new(Vec::new()),
            remaining: 0,
            stock: false,
            shots: Box::new(Vec::new()),
            impacts: None,
            catalog: Box::new(Vec::new()),
            current: None,
            queues: None,
            power: rera21_match::battle::Power::default(),
            depleted: Box::new(Vec::new()),
            vision: None,
            mission: None,
            cargo: None,
            controls: None,
            deployed: None,
            support: None,
            descents: None,
        };
        fog.draw(&mut c, &land, (0, 0), &state);
        assert_eq!(fog.rebuilds, 0);
        assert!(fog.mask.is_empty());
        assert!(fog.visible_rows().is_empty());
        fog.prepare(&land, (0, 0), &shroud_state((2, 2), 1));
        assert_eq!(fog.visible_rows().len(), VIEW_H as usize);
        fog.prepare(&land, (0, 0), &state);
        assert!(fog.visible_rows().is_empty());
        fog.apply(&mut c);
        assert_eq!(px(&c, 100, 100), [40, 50, 60, 255]);
        assert_eq!(px(&c, 1200, 10), [40, 50, 60, 255]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn top_boundary_keeps_hud_and_can_fog_y0() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        // Sight at bottom-left leaves the top of the map fogged.
        let state = shroud_state((1, 8), 1);
        assert!(matches!(
            &state,
            BattleResponse::State {
                vision: Some(_),
                ..
            }
        ));
        let cam = cam_for_cell(&land, 2, 0);
        let mut fog = Fog::default();
        let mut c = Canvas::new();
        c.clear([90, 80, 70, 255]);
        // Sentinel HUD column.
        for y in 0..960 {
            let i = (y * c.w + 1200) * 4;
            c.pixels[i..i + 4].copy_from_slice(&[1, 2, 3, 255]);
        }
        fog.draw(&mut c, &land, cam, &state);
        assert!(fog.rebuilds >= 1);
        // Top battle row must be dark somewhere (unexplored projects to view).
        let mut top_dark = false;
        for x in 0..(VIEW_W as usize) {
            let p = px(&c, x, 0);
            if p[0] < 40 && p[1] < 40 && p[2] < 40 {
                top_dark = true;
                break;
            }
        }
        assert!(top_dark, "expected fog on top battle edge");
        assert_eq!(px(&c, 1200, 0), [1, 2, 3, 255], "HUD must stay clear");
        assert_eq!(px(&c, 1200, 480), [1, 2, 3, 255]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scroll_rebuilds_mask_and_shifts_fog() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = shroud_state((2, 2), 1);
        let cam_a = cam_for_cell(&land, 2, 2);
        let cam_b = (cam_a.0 + 120, cam_a.1 + 60);
        let mut fog = Fog::default();
        let mut c = Canvas::new();
        c.clear([200, 200, 200, 255]);
        fog.draw(&mut c, &land, cam_a, &state);
        let first = fog.rebuilds;
        let sample_a = px(&c, 556, 480);
        c.clear([200, 200, 200, 255]);
        fog.draw(&mut c, &land, cam_b, &state);
        assert!(fog.rebuilds > first, "camera pan must rebuild mask");
        let sample_b = px(&c, 556, 480);
        // Center cell was explored under cam_a; after pan the same screen point
        // looks at a different world cell and should not match the prior sample.
        assert_ne!(sample_a, sample_b);
        // Height cap is Terrain::max_z (load-time); Fog does not re-scan tiles.
        assert_eq!(land.max_z(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mask_cache_reuses_same_vision_and_camera() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let state = shroud_state((3, 3), 2);
        let cam = cam_for_cell(&land, 3, 3);
        let mut fog = Fog::default();
        let mut c = Canvas::new();
        c.clear([30, 30, 30, 255]);
        fog.draw(&mut c, &land, cam, &state);
        let after_first = fog.rebuilds;
        assert!(after_first >= 1);
        let mask_snapshot = fog.mask.clone();
        let cached_rows = fog.visible_rows().as_ptr();
        c.clear([30, 30, 30, 255]);
        fog.draw(&mut c, &land, cam, &state);
        assert_eq!(
            fog.rebuilds, after_first,
            "unchanged cam/revision must hit cache"
        );
        assert_eq!(fog.mask, mask_snapshot);
        assert_eq!(fog.visible_rows().as_ptr(), cached_rows);
        // Explored pocket under the camera must not be solid black.
        let center = px(&c, 556, 480);
        assert!(
            center[0] + center[1] + center[2] > 0,
            "explored cell must stay lit"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cell_screen_matches_terrain_iso_projection() {
        let (root, lib) = test_lib();
        let land = empty_land(&lib);
        let cam = (40, -20);
        // Empty map → z=0; same formula as `Terrain::world`: ((x-y)*30, (x+y)*15).
        for (rx, ry) in [(0, 0), (2, 5), (7, 3), (11, 9)] {
            let (wx, wy) = land.world(rx, ry);
            assert_eq!(wx, (rx - ry) * HALF_W);
            assert_eq!(wy, (rx + ry) * HALF_H);
            let (sx, sy) = cell_screen(&land, rx, ry, cam);
            assert_eq!(sx, wx - cam.0 + ORIGIN_X);
            assert_eq!(sy, wy - cam.1 + ORIGIN_Y);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn diamond_patch_keeps_opaque_core_and_soft_rim() {
        let patch = diamond_patch();
        assert!(patch.w > 0 && patch.h > 0);
        assert_eq!(patch.alphas.len(), (patch.w as usize) * (patch.h as usize));
        let core = patch.alphas[(patch.oy as usize) * (patch.w as usize) + (patch.ox as usize)];
        assert_eq!(core, 255, "diamond center must be opaque");
        let mut soft = 0u32;
        let mut hard = 0u32;
        for &a in &patch.alphas {
            if a == 255 {
                hard += 1;
            } else if a > 0 {
                soft += 1;
            }
        }
        assert!(hard > 0, "need solid diamond body");
        assert!(soft > 0, "soft rim alphas must remain");
    }

    #[test]
    fn panning_preserves_every_alpha_and_shaded_block_in_both_directions() {
        let (root, lib) = test_lib_with_shroud();
        let land = empty_land(&lib);
        let state = shroud_state((4, 3), 3);
        let bits = [
            0xad, 0x73, 0xff, 0xf0, 0x88, 0xa3, 0x6f, 0x23, 0x43, 0x90, 0x9a, 0xff, 0x0f, 0x2a,
            0x78,
        ];
        for frames in [
            None,
            load_shroud_frames(&lib),
            Some(vec![
                ShroudFrame {
                    w: 123,
                    h: 47,
                    alphas: (0..123 * 47).map(|n| (n * 19) as u8).collect(),
                };
                SHROUD_FRAME_MAX + 1
            ]),
        ] {
            let mut fog = Fog {
                frames: frames.clone(),
                ..Default::default()
            };
            let mut cam = cam_for_cell(&land, 5, 4);
            for (dx, dy) in [
                (0, 0),
                (1, 0),
                (-9, 0),
                (0, 7),
                (0, -1),
                (17, 19),
                (-43, -26),
                (38, -15),
                (-3, 41),
                (501, 420),
                (-138, -110),
                (30, 0),
                (-512, -412),
                (-300, 0),
                (0, 330),
                (413, -430),
                (1010, 1),
                (-990, -5),
            ] {
                cam.0 += dx;
                cam.1 += dy;
                fog.prepare_projected(&land, cam, &state, Some((1, &bits)));
                let mut full = Fog {
                    frames: frames.clone(),
                    ..Default::default()
                };
                full.prepare_projected(&land, cam, &state, Some((1, &bits)));
                assert!(fog.mask == full.mask, "alpha at {cam:?} after {dx},{dy}");
                assert!(fog.rows == full.rows, "bounds at {cam:?}");
                assert!(fog.shaded == full.shaded, "blocks at {cam:?}");
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn incremental_rows_equal_full_redraw_for_reveals_hides_and_camera_moves() {
        let (root, lib) = test_lib_with_shroud();
        let land = empty_land(&lib);
        let state = shroud_state((2, 2), 2);
        let mut deltas = [0u8; 15];
        let mut canvas = Canvas::new();
        let mut expected = Canvas::new();
        for frames in [
            None,
            load_shroud_frames(&lib),
            Some(vec![
                ShroudFrame {
                    w: 37,
                    h: 123,
                    alphas: (0..37 * 123).map(|i| (i % 256) as u8).collect(),
                };
                SHROUD_FRAME_MAX + 1
            ]),
        ] {
            let mut fog = Fog {
                frames: frames.clone(),
                ..Fog::default()
            };
            deltas.fill(0);
            let mut cam = cam_for_cell(&land, 5, 4);
            let mut buffers = None;
            for rev in 1..=18 {
                match rev {
                    4 => deltas.fill(255),
                    6 => cam.1 += 458,
                    9 => cam.1 -= 931,
                    12 => cam.0 += 90,
                    13 => cam = cam_for_cell(&land, 5, 4),
                    14 => deltas.fill(0),
                    16 => deltas.fill(0x55),
                    18 => {}
                    _ => {
                        let cell = (rev as usize * 47) % 120;
                        deltas[cell / 8] ^= 1 << (cell % 8);
                    }
                }
                let mut full = Fog {
                    frames: frames.clone(),
                    ..Fog::default()
                };
                full.prepare_projected(&land, cam, &state, Some((rev, &deltas)));
                let prior = fog.rebuilds;
                fog.prepare_projected(&land, cam, &state, Some((rev, &deltas)));
                if rev == 18 {
                    assert_eq!(fog.rebuilds, prior);
                }
                let ptrs = (
                    fog.mask.as_ptr(),
                    fog.bits.as_ptr(),
                    fog.shaded.as_ptr(),
                    fog.rows.as_ptr(),
                );
                assert_eq!(*buffers.get_or_insert(ptrs), ptrs);
                assert!(fog.mask == full.mask, "mask revision {rev}");
                assert!(
                    fog.visible_rows() == full.visible_rows(),
                    "bounds revision {rev}"
                );
                canvas.clear([48, 107, 239, 71]);
                expected.clear([48, 107, 239, 71]);
                fog.apply(&mut canvas);
                apply_mask_reference(&mut expected, &full.mask);
                assert!(canvas.pixels == expected.pixels, "pixels revision {rev}");
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clipped_opaque_diamonds_keep_the_half_pixel_test() {
        let w = VIEW_W as usize;
        let mut actual = vec![71; w * 71];
        let mut expected = actual.clone();
        for (cx, cy) in [(-20, 2), (320, 31), (1111, 71), (460, 68), (340, 45)] {
            stamp_solid_diamond(&mut actual, cx, cy);
            for (i, alpha) in expected.iter_mut().enumerate() {
                let dx = ((i % w) as f32 + 0.5 - cx as f32).abs() / SEAL_HW;
                let dy = ((i / w) as f32 + 0.5 - cy as f32).abs() / SEAL_HH;
                if dx + dy <= 1.0 {
                    *alpha = 255;
                }
            }
        }
        assert!(actual == expected);
    }

    #[test]
    fn changed_rows_ignore_padding_and_include_the_diagonal_neighbours() {
        let fog = Fog {
            width: 9,
            height: 1,
            bits: vec![0, 0],
            ..Fog::default()
        };
        let center = ORIGIN_Y + 8 * HALF_H;
        let reach = 2 * HALF_H + 61;
        let expected = (center - reach) as usize..(center + reach) as usize;
        assert_eq!(fog.changed_rows(&[0, 1], (0, 0), 61), expected);
        assert!(fog.changed_rows(&[0, 254], (0, 0), 61).is_empty());
        assert!(fog.changed_rows(&[255, 255], (0, 3000), 61).is_empty());
    }

    #[test]
    fn adjacent_flat_masks_cover_the_entire_view_without_height_seams() {
        let mut mask = vec![0u8; mask_len()];
        for y in -4..=4 {
            for x in -4..=4 {
                stamp_solid_diamond(&mut mask, 400 + (x - y) * HALF_W, 400 + (x + y) * HALF_H);
            }
        }
        for y in 340..460 {
            let start = y * VIEW_W as usize + 300;
            assert!(mask[start..start + 200].iter().all(|&a| a == 255));
        }
    }

    #[test]
    fn fog_new_loads_shroud_frames_and_default_falls_back() {
        let (root, lib) = test_lib_with_shroud();
        let fog = Fog::new(&lib);
        let frames = fog.frames.as_ref().expect("shroud frames");
        assert_eq!(frames.len(), SHROUD_FRAME_MAX + 1);
        assert_eq!(frames[0].w, 60);
        assert_eq!(frames[0].h, 30);
        assert!(frames[0].alphas.iter().all(|&a| a == 0), "frame 0 clear");
        assert!(
            frames[15].alphas.iter().filter(|&&a| a == 255).count() > 100,
            "frame 15 sealed black"
        );
        // Mid palette index 40 → partial fog alpha.
        assert!(palette_fog_alpha(40) > 0 && palette_fog_alpha(40) < 255);
        assert_eq!(palette_fog_alpha(0), 0);
        assert_eq!(palette_fog_alpha(254), 0);
        assert_eq!(palette_fog_alpha(1), 255);
        assert_eq!(palette_fog_alpha(127), 0);
        let fallback = Fog::default();
        assert!(fallback.frames.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fog_new_without_shroud_keeps_fallback() {
        let (root, lib) = test_lib();
        let fog = Fog::new(&lib);
        assert!(fog.frames.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shroud_frame_index_matches_neighbourhood_rules() {
        assert_eq!(shroud_frame_index(true, [false; 4], [false; 4]), 15);
        assert_eq!(shroud_frame_index(false, [false; 4], [false; 4]), 0);
        assert_eq!(
            shroud_frame_index(false, [true, false, false, false], [false; 4]),
            1
        );
        assert_eq!(
            shroud_frame_index(false, [false; 4], [true, true, true, true]),
            46
        );
        // North+east claim NE; leftover SW → frame 18.
        assert_eq!(
            shroud_frame_index(false, [true, true, false, false], [true, true, true, true]),
            18
        );
        // North edge + SE corner only → 16.
        assert_eq!(
            shroud_frame_index(
                false,
                [true, false, false, false],
                [false, false, true, false]
            ),
            16
        );
    }

    #[test]
    fn shp_path_stamps_soft_edge_on_explored_border() {
        let (root, lib) = test_lib_with_shroud();
        let land = empty_land(&lib);
        // Sight 1 around (2,2): neighbour cells stay explored with shrouded edges.
        let state = shroud_state((2, 2), 1);
        let cam = cam_for_cell(&land, 2, 2);
        let mut fog = Fog::new(&lib);
        assert!(fog.frames.is_some());
        let mut c = Canvas::new();
        c.clear([180, 180, 180, 255]);
        let mut expected = c.clone();
        fog.prepare(&land, cam, &state);
        apply_mask_reference(&mut expected, &fog.mask);
        fog.apply(&mut c);
        assert!(c.pixels == expected.pixels, "soft shroud edges changed");
        assert!(fog.rebuilds >= 1);
        // Explored pocket stays lit at camera centre.
        let center = px(&c, 556, 480);
        assert!(
            center[0] + center[1] + center[2] > 0,
            "explored centre must stay lit"
        );
        // Mask must carry soft (non-0/255) alphas from edge frames somewhere.
        let soft = fog.mask.iter().filter(|&&a| a > 0 && a < 255).count();
        assert!(soft > 0, "SHP edge frames must leave soft mask alphas");
        // Unexplored far from the pocket stays fully dark in the mask.
        let dark = fog.mask.iter().filter(|&&a| a == 255).count();
        assert!(dark > 0, "unexplored cells must seal opaque");
        let _ = fs::remove_dir_all(&root);
    }
}
