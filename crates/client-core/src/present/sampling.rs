//! Snapshot counterpart of the presentation shader. Scene pixels are sRGB,
//! glyphs are already rasterized and premultiplied at physical resolution.
use crate::canvas::{Canvas, as_pixels_mut};
use std::sync::OnceLock;

#[derive(Clone, Copy)]
struct Sample {
    a: usize,
    b: usize,
    weight: f32,
}

/// Distance from the destination pixel centre to the nearest source
/// boundary, in output pixels. A full pixel on one side needs no blend.
fn sample(pixel: usize, src: usize, dst: usize) -> Sample {
    let p = (pixel * 2 + 1) * src;
    let edge = (p + dst) / (2 * dst);
    let offset = p as i64 - (2 * dst * edge) as i64;
    let t = 0.5 + offset as f32 / (2 * src.min(dst)) as f32;
    let a = edge.saturating_sub(1);
    let b = edge.min(src - 1);
    if a == b || t <= 0.0 || t >= 1.0 {
        let index = if t >= 1.0 { b } else { a };
        Sample {
            a: index,
            b: index,
            weight: 0.0,
        }
    } else {
        Sample { a, b, weight: t }
    }
}

// The GPU filters sRGB textures in linear light. Look up the two transfer
// functions so that large captures don't evaluate powf per colour channel.
struct Srgb {
    linear: [f32; 256],
    display: [u8; 8193],
}

impl Srgb {
    fn new() -> Self {
        Self {
            linear: std::array::from_fn(|i| {
                let x = i as f32 / 255.0;
                if x <= 0.04045 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            }),
            display: std::array::from_fn(|i| {
                let x = i as f32 / 8192.0;
                let y = if x <= 0.0031308 {
                    12.92 * x
                } else {
                    1.055 * x.powf(1.0 / 2.4) - 0.055
                };
                (y * 255.0).round() as u8
            }),
        }
    }

    fn filter(&self, src: &Canvas, x: Sample, y: Sample, k: usize) -> u8 {
        let value = |i, j| self.linear[src.pixels[(j * src.w + i) * 4 + k] as usize];
        let row = |j| {
            let a = value(x.a, j);
            a + (value(x.b, j) - a) * x.weight
        };
        let a = row(y.a);
        let linear = a + (row(y.b) - a) * y.weight;
        self.display[(linear * 8192.0).round() as usize]
    }
}

pub(crate) fn composite(base: &Canvas, out: &mut Canvas) {
    static TABLES: OnceLock<Srgb> = OnceLock::new();
    if out.w == 0 || out.h == 0 || base.w == 0 || base.h == 0 {
        return;
    }
    let srgb = TABLES.get_or_init(Srgb::new);
    let columns: Vec<_> = (0..out.w).map(|x| sample(x, base.w, out.w)).collect();
    for (y, row) in out.pixels.chunks_exact_mut(out.w * 4).enumerate() {
        let sy = sample(y, base.h, out.h);
        for (&sx, p) in columns.iter().zip(as_pixels_mut(row)) {
            let inv = 255 - u32::from(p[3]);
            let i = (sy.a * base.w + sx.a) * 4;
            for (k, channel) in p[..3].iter_mut().enumerate() {
                let bg = if sx.a == sx.b && sy.a == sy.b {
                    base.pixels[i + k]
                } else {
                    srgb.filter(base, sx, sy, k)
                };
                *channel = channel.saturating_add(((u32::from(bg) * inv + 127) / 255) as u8);
            }
            p[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::as_pixels;

    fn canvas(w: usize, h: usize) -> Canvas {
        Canvas {
            w,
            h,
            pixels: vec![0; w * h * 4],
            labels: Default::default(),
        }
    }

    #[test]
    fn integer_scales_are_exact_and_opaque_label_pixels_stay_native() {
        let mut art = canvas(2, 1);
        art.pixels
            .copy_from_slice(&[0, 8, 20, 255, 50, 202, 255, 255]);
        for scale in 1..=4 {
            let mut out = canvas(2 * scale, scale);
            out.pixels[..4].copy_from_slice(&[40, 72, 91, 255]);
            composite(&art, &mut out);
            assert_eq!(&out.pixels[..4], &[40, 72, 91, 255]);
            for (i, px) in as_pixels(&out.pixels).iter().enumerate().skip(1) {
                let offset = (i / scale % 2) * 4;
                assert_eq!(px, &art.pixels[offset..offset + 4]);
            }
        }
    }

    #[test]
    fn fractional_coverage_only_filters_the_crossing_pixel_in_linear_light() {
        let mut art = canvas(2, 1);
        art.pixels[4..].fill(255);
        for (w, expected) in [
            (1, &[188][..]),
            (3, &[0, 188, 255]),
            (5, &[0, 0, 188, 255, 255]),
        ] {
            let mut out = canvas(w, 1);
            composite(&art, &mut out);
            assert_eq!(
                as_pixels(&out.pixels)
                    .iter()
                    .map(|p| p[0])
                    .collect::<Vec<_>>(),
                expected
            );
        }
        let mut out = canvas(3, 1);
        out.pixels[4..8].copy_from_slice(&[128, 0, 0, 128]);
        composite(&art, &mut out);
        assert_eq!(&out.pixels[4..8], &[222, 94, 94, 255]);
    }
}
