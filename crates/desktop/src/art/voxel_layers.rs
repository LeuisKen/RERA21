//! Projected vehicle parts. Angles remain at their original precision.
use super::{rasterize_vxl, CachedSprite, Image, VoxelPalette, VxlPart, MAX_CANVAS};
use std::{
    collections::{HashMap, VecDeque},
    rc::Rc,
};

/// Charged against the shared sprite budget, including depth and material.
const LAYER_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Eq, Hash, PartialEq)]
struct Key {
    stem: Rc<str>,
    team: super::Paint,
    frame: usize,
    angle: u32,
    rotating: bool,
    incline: super::Incline,
}

#[derive(Default)]
pub(super) struct Layers {
    entries: HashMap<Key, Rc<Plane>>,
    order: VecDeque<Key>,
    pub(super) bytes: usize,
}

pub(super) struct Plane {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) rgba: Vec<u8>,
    pub(super) material: Vec<u8>,
    pub(super) depth: Vec<f32>,
    pub(super) model_top: i32,
    pub(super) model_bottom: Option<i32>,
}

impl Plane {
    fn bytes(&self) -> usize {
        self.rgba.capacity()
            + self.material.capacity()
            + self.depth.capacity() * std::mem::size_of::<f32>()
    }

    pub(super) fn sprite(self) -> CachedSprite {
        let mut image = Image::new(self.w, self.h, self.rgba).with_normals(self.material);
        image.model_bottom = self.model_bottom;
        image.model_top = self.model_top;
        let bytes = image.storage_bytes();
        CachedSprite {
            image,
            ox: self.x,
            oy: self.y,
            bytes,
        }
    }

    // Copy the chassis in runs. Compare depth only for coverage shared
    // with the rotating assembly, where draw order resolves equal depths.
    fn compose(&self, top: &Self) -> Option<CachedSprite> {
        let x = self.x.min(top.x);
        let y = self.y.min(top.y);
        let left = (self.x - x) as usize;
        let up = (self.y - y) as usize;
        let tx = (top.x - x) as usize;
        let ty = (top.y - y) as usize;
        let w = (left + self.w).max(tx + top.w);
        let h = (up + self.h).max(ty + top.h);
        if w > MAX_CANVAS || h > MAX_CANVAS {
            return None;
        }
        let mut rgba = vec![0; w * h * 4];
        let mut material = vec![0; w * h];
        for row in 0..self.h {
            let i = row * self.w;
            let j = (up + row) * w + left;
            rgba[4 * j..4 * (j + self.w)].copy_from_slice(&self.rgba[4 * i..4 * (i + self.w)]);
            material[j..j + self.w].copy_from_slice(&self.material[i..i + self.w]);
        }
        for row in 0..top.h {
            let y = row + ty;
            let dst = y * w + tx;
            for col in 0..top.w {
                let i = row * top.w + col;
                let z = top.depth[i];
                if z == f32::NEG_INFINITY {
                    continue;
                }
                let x = tx + col;
                if (left..left + self.w).contains(&x) && (up..up + self.h).contains(&y) {
                    let b = (y - up) * self.w + (x - left);
                    if z < self.depth[b]
                        || (z == self.depth[b] && top.rgba[4 * i + 3] < self.rgba[4 * b + 3])
                    {
                        continue;
                    }
                }
                let j = dst + col;
                rgba[4 * j..4 * j + 4].copy_from_slice(&top.rgba[4 * i..4 * i + 4]);
                material[j] = top.material[i];
            }
        }
        let mut image = Image::new(w, h, rgba).with_normals(material);
        image.model_top = self.model_top.min(top.model_top);
        image.model_bottom = self.model_bottom.max(top.model_bottom);
        let bytes = image.storage_bytes();
        Some(CachedSprite {
            image,
            ox: x,
            oy: y,
            bytes,
        })
    }
}

impl Layers {
    #[cfg(test)]
    pub(super) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    fn project(&mut self, key: Key, parts: &[VxlPart], pal: VoxelPalette<'_>) -> Option<Rc<Plane>> {
        if let Some(hit) = self.entries.get(&key) {
            return Some(Rc::clone(hit));
        }
        let layer = Rc::new(rasterize_vxl(
            parts,
            pal,
            f32::from_bits(key.angle),
            None,
            key.frame,
            key.incline,
        )?);
        let bytes = layer.bytes();
        if bytes <= LAYER_BYTES {
            while self.bytes + bytes > LAYER_BYTES {
                let oldest = self.order.pop_front()?;
                self.bytes -= self.entries.remove(&oldest)?.bytes();
            }
            self.bytes += bytes;
            self.order.push_back(key.clone());
            self.entries.insert(key, Rc::clone(&layer));
        }
        Some(layer)
    }

    pub(super) fn composite(
        &mut self,
        stem: &str,
        parts: &[VxlPart],
        pal: VoxelPalette<'_>,
        team: super::Paint,
        angles: (f32, f32),
        frame: usize,
        incline: super::Incline,
    ) -> Option<CachedSprite> {
        let key = Key {
            stem: Rc::from(stem),
            team,
            frame,
            angle: angles.0.to_bits(),
            rotating: false,
            incline,
        };
        let top_key = Key {
            angle: angles.1.to_bits(),
            rotating: true,
            ..key.clone()
        };
        let body = self.project(key, &parts[..1], pal)?;
        let rotating = self.project(top_key, &parts[1..], pal)?;
        body.compose(&rotating)
    }
}
