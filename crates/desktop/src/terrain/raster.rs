//! Pixel work of the ground raster. Theater art is either transparent or
//! opaque, so a tile needs no alpha test once its opaque runs are known.

use super::{Gain, Rect};
use crate::canvas::{Canvas, Image, as_pixels, as_pixels_mut};

const UNIT: u32 = 4096;

struct Run {
    row: u16,
    left: u16,
    right: u16,
}

/// Opaque pixels of a finished tile, from top to bottom. Empty for an image
/// that was not indexed or has translucent pixels; that takes the ordinary blit.
#[derive(Default)]
pub(super) struct Runs(Box<[Run]>);

impl Runs {
    pub(super) fn index(image: &Image) -> Self {
        let limit = usize::from(u16::MAX);
        if image.w == 0 || image.w > limit || image.h > limit {
            return Self::default();
        }
        let mut runs = Vec::new();
        for (row, line) in image.pixels.chunks_exact(image.w * 4).enumerate() {
            let line = as_pixels(line);
            let mut left = 0;
            while left < line.len() {
                let alpha = line[left][3];
                let same = line[left..].iter().take_while(|p| p[3] == alpha);
                let right = left + same.count();
                match alpha {
                    0 => {}
                    255 => runs.push(Run {
                        row: row as u16,
                        left: left as u16,
                        right: right as u16,
                    }),
                    _ => return Self::default(),
                }
                left = right;
            }
        }
        Self(runs.into())
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The same pixels as [`Canvas::blit_gain`] for the indexed image.
    pub(super) fn blit(&self, c: &mut Canvas, image: &Image, (x, y): (i32, i32), gain: Gain) {
        if self.0.is_empty() {
            c.blit_gain(image, x, y, gain);
            return;
        }
        let (width, height) = (c.w as i32, c.h as i32);
        for run in &self.0 {
            let row = y + i32::from(run.row);
            if row < 0 {
                continue;
            }
            if row >= height {
                break;
            }
            let left = (x + i32::from(run.left)).max(0);
            let right = (x + i32::from(run.right)).min(width);
            if left >= right {
                continue;
            }
            let bytes = (right - left) as usize * 4;
            let from = (usize::from(run.row) * image.w + (left - x) as usize) * 4;
            let to = (row as usize * c.w + left as usize) * 4;
            let src = &image.pixels[from..from + bytes];
            let dst = &mut c.pixels[to..to + bytes];
            if gain == [UNIT; 3] {
                dst.copy_from_slice(src);
            } else {
                shade(src, dst, gain);
            }
        }
    }
}

/// Alpha takes part at unit gain, which keeps 255. All four channels then
/// share one operation and the row can be processed in parallel.
fn shade(src: &[u8], dst: &mut [u8], [r, g, b]: Gain) {
    let gain = [r, g, b, UNIT];
    for (s, d) in as_pixels(src).iter().zip(as_pixels_mut(dst)) {
        *d = std::array::from_fn(|i| ((u32::from(s[i]) * gain[i] + UNIT / 2) >> 12).min(255) as u8);
    }
}

/// Common part of two rectangles, `None` when they share no pixel.
pub(super) fn meet(a: Rect, b: Rect) -> Option<Rect> {
    let both = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (both.0 < both.2 && both.1 < both.3).then_some(both)
}

/// Black background for a part of the canvas.
pub(super) fn blank(c: &mut Canvas, area: Rect) {
    let Some((left, top, right, bottom)) = meet(area, (0, 0, c.w as i32, c.h as i32)) else {
        return;
    };
    for row in top as usize..bottom as usize {
        let start = row * c.w;
        let line = &mut c.pixels[(start + left as usize) * 4..(start + right as usize) * 4];
        as_pixels_mut(line).fill([0, 0, 0, 255]);
    }
}

/// Bring the frame and the circular cache, whose first row begins at byte
/// `start`, to the same pixels. `fresh` tells whether the frame holds the new
/// pixels inside `area` and the cache the rest, or the other way round.
pub(super) fn settle(
    frame: &mut [u8],
    cache: &mut [u8],
    start: usize,
    stride: usize,
    (left, top, right, bottom): Rect,
    fresh: bool,
) {
    let (end, begin) = cache.split_at_mut(start);
    let (head, tail) = frame.split_at_mut(begin.len());
    let mut offset = 0;
    // Split once at the wrap point. It can fall in the middle of a row.
    for (frame, cache) in [(head, begin), (tail, end)] {
        let mut at = 0;
        while at < frame.len() {
            let row = (offset / stride) as i32;
            let x = offset % stride;
            let n = (stride - x).min(frame.len() - at);
            let frame = &mut frame[at..at + n];
            let cache = &mut cache[at..at + n];
            let clip = |edge: i32| (edge as usize * 4).saturating_sub(x).min(n);
            let (l, r) = if (top..bottom).contains(&row) {
                (clip(left), clip(right))
            } else {
                (0, 0)
            };
            if fresh {
                frame[..l].copy_from_slice(&cache[..l]);
                cache[l..r].copy_from_slice(&frame[l..r]);
                frame[r..].copy_from_slice(&cache[r..]);
            } else {
                cache[..l].copy_from_slice(&frame[..l]);
                frame[l..r].copy_from_slice(&cache[l..r]);
                cache[r..].copy_from_slice(&frame[r..]);
            }
            at += n;
            offset += n;
        }
    }
}
