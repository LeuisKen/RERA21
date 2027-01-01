//! The last mobile model, shaded on its second use. Same-facing vehicles
//! often share all pixels. Only opaque runs can replace their destination.

use super::{Canvas, Image, as_pixels, as_pixels_mut, blend_over, clip_bounds};
use crate::lighting::BodyLight;

// One reusable slot, bounded even for large or fragmented custom models.
const MAX_PIXELS: usize = 8192;

struct Run {
    row: u16,
    start: u16,
    end: u16,
    solid: bool,
}

#[derive(Default)]
pub(crate) struct MobileRaster {
    key: Option<(usize, usize, BodyLight)>,
    pixels: Vec<u8>,
    material: Vec<u8>,
    lit: Vec<u8>,
    runs: Vec<Run>,
}

impl MobileRaster {
    pub(super) fn try_blit(
        &mut self,
        c: &mut Canvas,
        img: &Image,
        (x, y): (i32, i32),
        light: BodyLight,
    ) -> bool {
        let count = img.w.saturating_mul(img.h);
        if !(1..=MAX_PIXELS).contains(&count)
            || img.material.len() != count
            || img.pixels.len() != count * 4
        {
            return false;
        }
        let Some((x0, y0, x1, y1)) = clip_bounds(x, y, img.w as i32, img.h as i32, c.w, c.h) else {
            return true;
        };
        // Sprite storage can be evicted or reused between two draws. Compare
        // the final colour and normal planes rather than their addresses.
        let key = Some((img.w, img.h, light));
        if self.key != key || self.material != img.material || self.pixels != img.pixels {
            self.key = key;
            self.material.clone_from(&img.material);
            self.pixels.clone_from(&img.pixels);
            self.lit.clear();
            return false;
        }
        if self.lit.is_empty() {
            self.resolve(img, light);
        }
        let dst = as_pixels_mut(&mut c.pixels);
        let src = as_pixels(&self.lit);
        for run in &self.runs {
            let row = i32::from(run.row) + y;
            if row < y0 {
                continue;
            }
            if row >= y1 {
                break;
            }
            let left = (x + i32::from(run.start)).max(x0);
            let right = (x + i32::from(run.end)).min(x1);
            if left >= right {
                continue;
            }
            let n = (right - left) as usize;
            let from = usize::from(run.row) * img.w + (left - x) as usize;
            let to = row as usize * c.w + left as usize;
            let source = &src[from..from + n];
            let target = &mut dst[to..to + n];
            if run.solid {
                target.copy_from_slice(source);
            } else {
                for (d, s) in target.iter_mut().zip(source) {
                    blend_over(d, s);
                }
            }
        }
        true
    }

    fn resolve(&mut self, img: &Image, light: BodyLight) {
        // Drawing over transparent black preserves straight RGB and alpha,
        // including the material exceptions and ground shadows.
        self.lit.resize(img.pixels.len(), 0);
        let mut layer = Canvas {
            labels: Default::default(),
            w: img.w,
            h: img.h,
            pixels: std::mem::take(&mut self.lit),
        };
        layer.blit_gain(img, 0, 0, light);
        self.lit = layer.pixels;
        self.runs.clear();
        for (row, line) in as_pixels(&self.lit).chunks_exact(img.w).enumerate() {
            let mut x = 0;
            while x < img.w {
                let start = x;
                let alpha = line[x][3];
                x += 1;
                if alpha == 0 {
                    continue;
                }
                let solid = alpha == 255;
                while x < img.w && line[x][3] != 0 && (line[x][3] == 255) == solid {
                    x += 1;
                }
                self.runs.push(Run {
                    row: row as u16,
                    start: start as u16,
                    end: x as u16,
                    solid,
                });
            }
        }
    }
}
