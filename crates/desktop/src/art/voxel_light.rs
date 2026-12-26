//! Indexed lighting for models. The table remaps colours, then the theatre
//! palette supplies RGB. Scene illumination is applied later by the blitter.
use super::Palette;

#[derive(Debug)]
pub(super) struct VoxelPages {
    entries: Box<[[u8; 256]]>,
}

impl VoxelPages {
    pub(super) fn read(data: &[u8]) -> Option<Self> {
        let count = usize::try_from(u32::from_le_bytes(data.get(8..12)?.try_into().ok()?)).ok()?;
        // Four header words, followed by a reference palette and index pages.
        let bytes = data.get(16 + 3 * 256..)?;
        if !(1..=256).contains(&count) {
            return None;
        }
        let tables = bytes.as_chunks::<256>().0.get(..count)?;
        Some(Self {
            entries: tables.into(),
        })
    }

    #[inline]
    pub(super) fn lookup(&self, page: u8, index: u8) -> u8 {
        self.entries[usize::from(page).min(self.entries.len() - 1)][usize::from(index)]
    }
}

#[derive(Clone, Copy)]
pub(super) struct VoxelPalette<'a> {
    pub(super) colors: &'a Palette,
    pub(super) pages: Option<&'a VoxelPages>,
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(v: [f32; 3]) -> [f32; 3] {
    let len = dot(v, v).sqrt();
    if len > 0.0 { v.map(|c| c / len) } else { v }
}

/// Inverse-transform the key light to model space. VXL Y points across
/// the vehicle in the opposite direction to the map's second axis.
fn key(cos: f32, sin: f32, pitch: f32) -> [f32; 3] {
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    let lamp = [-0.5, -diagonal, 0.5];
    let slope = 3.0f32.sqrt() * 0.5;
    let east = (cos - sin) * diagonal;
    let south = (cos + sin) * diagonal;
    let x = dot(lamp, [east, -0.5 * south, slope * south]);
    let y = dot(lamp, [south, 0.5 * east, -slope * east]);
    let z = dot(lamp, [0., slope, 0.5]);
    let (s, c) = pitch.sin_cos();
    [c * x + s * z, y, c * z - s * x]
}

/// Compute once per model normal table, outside the voxel loop. Section
/// animation changes geometry after lighting has selected the colour pages.
pub(super) fn light_pages(
    normals: &[f32],
    cos: f32,
    sin: f32,
    pitch: f32,
    incline: Option<super::incline::Rotation>,
) -> [u8; 256] {
    let light = if let Some(rotation) = incline {
        // Invert the ground rotation in map axes before undoing the
        // individual part yaw and the model's reflected lateral axis.
        let [x, y, z] = key(1., 0., 0.);
        let [x, y, z] = rotation.inverse([x, -y, z]);
        let [x, y] = [x * cos + y * sin, x * sin - y * cos];
        let (s, c) = pitch.sin_cos();
        [c * x + s * z, y, c * z - s * x]
    } else {
        key(cos, sin, pitch)
    };
    let half = unit([light[0], light[1], light[2] + 1.0]);
    let mut result = [16; 256];
    for (page, v) in result[..253].iter_mut().zip(normals.chunks_exact(3)) {
        let normal = unit([v[0], v[1], v[2]]);
        let diffuse = dot(light, normal).max(0.);
        let h = dot(half, normal).clamp(0., 1.);
        let specular = h / (3.0 - 2.0 * h);
        *page = (16.0 * (diffuse + specular)) as u8;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_tables_do_not_use_the_embedded_palette() {
        let mut data = vec![0; 16 + 768 + 512];
        data[8] = 2;
        data[16 + 768 + 256 + 41] = 83;
        assert!(VoxelPages::read(&data[..data.len() - 1]).is_none());
        let pages = VoxelPages::read(&data).unwrap();
        assert_eq!(pages.lookup(1, 41), 83);
        assert_eq!(pages.lookup(31, 41), 83);
        data[8] = 0;
        assert!(VoxelPages::read(&data).is_none());
    }

    #[test]
    fn opposing_faces_have_distinct_light_and_keep_ambient_indices() {
        let v = key(1., 0., 0.);
        let pages = light_pages(&[v[0], v[1], v[2], -v[0], -v[1], -v[2]], 1., 0., 0., None);
        assert!(pages[0] > 16);
        assert_eq!(pages[1], 0);
        assert_eq!(&pages[253..], &[16, 16, 16]);
    }

    #[test]
    #[ignore = "requires a local game data directory in RERA21_ASSETS"]
    fn mounted_indexed_material_maps_dark_metal_to_a_lit_palette_colour() {
        let path = std::path::PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        let lib = crate::library::Library::open(&[path], "yuri").unwrap();
        let pages = VoxelPages::read(&lib.read("voxels.vpl").unwrap()).unwrap();
        let normals = crate::art::normals_for(2).unwrap();
        let light = light_pages(normals, 1., 0., 0., None);
        assert_eq!(light[17], 25);
        assert_eq!(pages.lookup(light[17], 92), 81);
        assert_ne!(pages.lookup(light[17], 92), pages.lookup(light[19], 92));
    }
}
