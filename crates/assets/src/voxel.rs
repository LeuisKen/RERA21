//! Voxel model (VXL) and hierarchical animation (HVA) binary readers.
//! Safe slice parsing with bounded input/output; no panic on malformed data.

const MAX_INPUT: usize = 16 * 1024 * 1024;
const MAX_SECTIONS: usize = 256;
const MAX_VOXELS: usize = 1_000_000;
const MAX_FRAMES: usize = 4_096;
const VXL_PREFIX: usize = 32;
const VXL_PALETTE_SKIP: usize = 2 + 768;
const SECTION_TAILER_SIZE: usize = 92;
const HVA_NAME_LEN: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub struct Vxl {
    pub sections: Vec<Section>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub name: String,
    pub size: [u8; 3],
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub scale: f32,
    pub transform: [f32; 12],
    pub normals_mode: u8,
    pub voxels: Vec<Voxel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Voxel {
    pub x: u8,
    pub y: u8,
    pub z: u8,
    pub color: u8,
    pub normal: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hva {
    pub names: Vec<String>,
    pub frames: Vec<Vec<[f32; 12]>>,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn need(&self, n: usize) -> Result<(), String> {
        if self.remaining() < n {
            Err("truncated".into())
        } else {
            Ok(())
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        self.need(n)?;
        let start = self.pos;
        self.pos += n;
        Ok(&self.data[start..self.pos])
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn f32(&mut self) -> Result<f32, String> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn cstring(&mut self, width: usize) -> Result<String, String> {
        let bytes = self.take(width)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(width);
        Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
    }

    fn skip(&mut self, n: usize) -> Result<(), String> {
        self.take(n).map(|_| ())
    }

    fn seek(&mut self, pos: usize) -> Result<(), String> {
        if pos > self.data.len() {
            return Err("truncated".into());
        }
        self.pos = pos;
        Ok(())
    }

    fn mat3x4(&mut self) -> Result<[f32; 12], String> {
        let mut m = [0.0_f32; 12];
        for slot in &mut m {
            *slot = self.f32()?;
        }
        Ok(m)
    }
}

impl Vxl {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() > MAX_INPUT {
            return Err("input too large".into());
        }
        if data.len() < VXL_PREFIX {
            return Err("truncated".into());
        }

        let mut r = Reader::new(data);
        let _file_name = r.cstring(16)?;
        let _palette_count = r.u32()?;
        let header_count = r.u32()? as usize;
        let tailer_count = r.u32()? as usize;
        let body_size = r.u32()? as usize;

        if header_count == 0 || tailer_count == 0 {
            return Err("empty section count".into());
        }
        if header_count != tailer_count {
            return Err("header/tailer count mismatch".into());
        }
        if header_count > MAX_SECTIONS {
            return Err("too many sections".into());
        }

        r.skip(VXL_PALETTE_SKIP)?;

        let mut names = Vec::with_capacity(header_count);
        for _ in 0..header_count {
            let name = r.cstring(16)?;
            let _ = r.u32()?;
            let _ = r.u32()?;
            let _ = r.u32()?;
            names.push(name);
        }

        let body_start = r.pos;
        let tailer_start = body_start
            .checked_add(body_size)
            .ok_or_else(|| "body size overflow".to_string())?;
        if tailer_start > data.len() {
            return Err("truncated".into());
        }
        let tailer_bytes = header_count
            .checked_mul(SECTION_TAILER_SIZE)
            .ok_or_else(|| "tailer size overflow".to_string())?;
        if data.len() - tailer_start < tailer_bytes {
            return Err("truncated".into());
        }

        r.seek(tailer_start)?;
        let mut metas = Vec::with_capacity(header_count);
        for _ in 0..header_count {
            let starting_span_offset = r.u32()? as usize;
            let _ending_span_offset = r.u32()?;
            let _data_span_offset = r.u32()?;
            let scale = r.f32()?;
            let transform = r.mat3x4()?;
            let min = [r.f32()?, r.f32()?, r.f32()?];
            let max = [r.f32()?, r.f32()?, r.f32()?];
            let size = [r.u8()?, r.u8()?, r.u8()?];
            let normals_mode = r.u8()?;
            metas.push((
                starting_span_offset,
                scale,
                transform,
                min,
                max,
                size,
                normals_mode,
            ));
        }

        let body = &data[body_start..tailer_start];
        let mut sections = Vec::with_capacity(header_count);
        let mut total_voxels = 0usize;

        for (name, meta) in names.into_iter().zip(metas) {
            let (start_off, scale, transform, min, max, size, normals_mode) = meta;
            let [size_x, size_y, size_z] = size;
            let span_cols = (size_x as usize)
                .checked_mul(size_y as usize)
                .ok_or_else(|| "span grid overflow".to_string())?;
            let table_bytes = span_cols
                .checked_mul(8)
                .ok_or_else(|| "span table overflow".to_string())?;

            if start_off > body.len() || body.len() - start_off < table_bytes {
                return Err("truncated".into());
            }

            let mut body_r = Reader::new(body);
            body_r.seek(start_off)?;
            let mut starts = Vec::with_capacity(span_cols);
            for _ in 0..span_cols {
                starts.push(body_r.i32()?);
            }
            let mut ends = Vec::with_capacity(span_cols);
            for _ in 0..span_cols {
                ends.push(body_r.i32()?);
            }

            let mut voxels = Vec::new();
            let mut col = 0usize;
            for y in 0..size_y {
                for x in 0..size_x {
                    let start = starts[col];
                    let end = ends[col];
                    col += 1;
                    if start == -1 || end == -1 {
                        continue;
                    }
                    read_span_voxels(&mut body_r, x, y, size_z, &mut voxels, &mut total_voxels)?;
                }
            }

            sections.push(Section {
                name,
                size,
                min,
                max,
                scale,
                transform,
                normals_mode,
                voxels,
            });
        }

        Ok(Vxl { sections })
    }
}

fn read_span_voxels(
    r: &mut Reader<'_>,
    x: u8,
    y: u8,
    size_z: u8,
    voxels: &mut Vec<Voxel>,
    total_voxels: &mut usize,
) -> Result<(), String> {
    let size_z = u32::from(size_z);
    let mut z: u32 = 0;
    let mut guard = 0u32;
    while z < size_z {
        guard = guard.saturating_add(1);
        if guard > size_z.saturating_mul(2).saturating_add(8) {
            return Err("span run stuck".into());
        }
        let skip = u32::from(r.u8()?);
        let count = r.u8()?;
        if skip == 0 && count == 0 {
            let _ = r.u8()?;
            return Err("zero-progress span run".into());
        }
        z = z.saturating_add(skip);
        for _ in 0..count {
            let color = r.u8()?;
            let normal = r.u8()?;
            if z < size_z {
                if *total_voxels >= MAX_VOXELS {
                    return Err("too many voxels".into());
                }
                voxels.push(Voxel {
                    x,
                    y,
                    z: z as u8,
                    color,
                    normal,
                });
                *total_voxels += 1;
            }
            z = z.saturating_add(1);
        }
        let _ = r.u8()?;
    }
    Ok(())
}

impl Hva {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() > MAX_INPUT {
            return Err("input too large".into());
        }
        let mut r = Reader::new(data);
        let _file_name = r.cstring(HVA_NAME_LEN)?;
        let frame_count = r.i32()?;
        let section_count = r.i32()?;
        if frame_count < 0 || section_count < 0 {
            return Err("negative count".into());
        }
        let frame_count = frame_count as usize;
        let section_count = section_count as usize;
        if section_count > MAX_SECTIONS {
            return Err("too many sections".into());
        }
        if frame_count > MAX_FRAMES {
            return Err("too many frames".into());
        }
        if section_count == 0 || frame_count == 0 {
            return Err("empty animation".into());
        }

        let mut names = Vec::with_capacity(section_count);
        for _ in 0..section_count {
            names.push(r.cstring(HVA_NAME_LEN)?);
        }

        let matrix_bytes = section_count
            .checked_mul(frame_count)
            .and_then(|n| n.checked_mul(48))
            .ok_or_else(|| "matrix block overflow".to_string())?;
        if r.remaining() < matrix_bytes {
            return Err("truncated".into());
        }

        let mut frames = vec![Vec::with_capacity(section_count); frame_count];
        for frame in frames.iter_mut() {
            for _ in 0..section_count {
                frame.push(r.mat3x4()?);
            }
        }

        Ok(Hva { names, frames })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le_u32(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }

    fn le_i32(v: i32) -> [u8; 4] {
        v.to_le_bytes()
    }

    fn le_f32(v: f32) -> [u8; 4] {
        v.to_le_bytes()
    }

    fn pad_name(s: &str) -> [u8; 16] {
        let mut out = [0u8; 16];
        let bytes = s.as_bytes();
        let n = bytes.len().min(15);
        out[..n].copy_from_slice(&bytes[..n]);
        out
    }

    /// One section, 2×1×2 grid: empty column then a column with one voxel and a tall skip.
    fn sample_vxl() -> Vec<u8> {
        let mut body = Vec::new();
        // start offsets for (y=0,x=0), (y=0,x=1)
        body.extend_from_slice(&le_i32(-1));
        body.extend_from_slice(&le_i32(0));
        // end offsets
        body.extend_from_slice(&le_i32(-1));
        body.extend_from_slice(&le_i32(0));
        // span for filled column: skip 0, one voxel at z=0, then remaining height via next run
        body.push(0); // skip
        body.push(1); // count
        body.push(7); // color
        body.push(3); // normal
        body.push(1); // trailing
        // second run: skip 1 to z=2 (== size_z), zero voxels — empty remainder, length 0
        body.push(1); // skip -> z=2
        body.push(0); // count
        body.push(0); // trailing

        let body_size = body.len() as u32;
        let mut out = Vec::new();
        out.extend_from_slice(&pad_name("unit"));
        out.extend_from_slice(&le_u32(1)); // palette_count
        out.extend_from_slice(&le_u32(1)); // header_count
        out.extend_from_slice(&le_u32(1)); // tailer_count
        out.extend_from_slice(&le_u32(body_size));
        out.push(0);
        out.push(255);
        out.extend_from_slice(&[0u8; 768]);

        out.extend_from_slice(&pad_name("turret"));
        out.extend_from_slice(&le_u32(0));
        out.extend_from_slice(&le_u32(0));
        out.extend_from_slice(&le_u32(0));

        out.extend_from_slice(&body);

        // tailer
        out.extend_from_slice(&le_u32(0)); // starting
        out.extend_from_slice(&le_u32(8)); // ending table (unused by seek)
        out.extend_from_slice(&le_u32(16)); // data (unused by seek)
        out.extend_from_slice(&le_f32(0.25)); // scale
        for i in 0..12 {
            out.extend_from_slice(&le_f32(i as f32 * 0.5));
        }
        out.extend_from_slice(&le_f32(-1.0));
        out.extend_from_slice(&le_f32(-2.0));
        out.extend_from_slice(&le_f32(-3.0));
        out.extend_from_slice(&le_f32(4.0));
        out.extend_from_slice(&le_f32(5.0));
        out.extend_from_slice(&le_f32(6.0));
        out.push(2); // size_x
        out.push(1); // size_y
        out.push(2); // size_z
        out.push(2); // normals_mode
        out
    }

    fn sample_hva() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&pad_name("anim"));
        out.extend_from_slice(&le_i32(2)); // frames
        out.extend_from_slice(&le_i32(2)); // sections
        out.extend_from_slice(&pad_name("body"));
        out.extend_from_slice(&pad_name("turret"));
        for frame in 0..2 {
            for section in 0..2 {
                for i in 0..12 {
                    out.extend_from_slice(&le_f32((frame * 100 + section * 10 + i) as f32));
                }
            }
        }
        out
    }

    #[test]
    fn vxl_parses_voxels_bounds_and_empty_column() {
        let vxl = Vxl::parse(&sample_vxl()).expect("valid vxl");
        assert_eq!(vxl.sections.len(), 1);
        let s = &vxl.sections[0];
        assert_eq!(s.name, "turret");
        assert_eq!(s.size, [2, 1, 2]);
        assert_eq!(s.min, [-1.0, -2.0, -3.0]);
        assert_eq!(s.max, [4.0, 5.0, 6.0]);
        assert_eq!(s.scale, 0.25);
        assert_eq!(s.normals_mode, 2);
        assert_eq!(s.transform[0], 0.0);
        assert_eq!(s.transform[11], 5.5);
        assert_eq!(s.voxels.len(), 1);
        assert_eq!(
            s.voxels[0],
            Voxel {
                x: 1,
                y: 0,
                z: 0,
                color: 7,
                normal: 3,
            }
        );
    }

    #[test]
    fn vxl_rejects_truncated_and_mismatch() {
        let full = sample_vxl();
        assert!(Vxl::parse(&full[..20]).is_err());
        assert!(Vxl::parse(&full[..full.len() - 10]).is_err());

        let mut bad = full.clone();
        // After 16-byte name: [16]=palette_count, [20]=header_count, [24]=tailer_count.
        bad[20..24].copy_from_slice(&le_u32(2));
        bad[24..28].copy_from_slice(&le_u32(1));
        assert!(Vxl::parse(&bad).is_err());

        let mut empty = full;
        empty[20..24].copy_from_slice(&le_u32(0));
        empty[24..28].copy_from_slice(&le_u32(0));
        let empty_err = Vxl::parse(&empty).expect_err("empty section counts");
        assert!(
            empty_err.contains("empty"),
            "empty counts must report empty, got {empty_err}"
        );
    }

    #[test]
    fn hva_parses_names_and_frame_matrices() {
        let hva = Hva::parse(&sample_hva()).expect("valid hva");
        assert_eq!(hva.names, vec!["body".to_string(), "turret".to_string()]);
        assert_eq!(hva.frames.len(), 2);
        assert_eq!(hva.frames[0].len(), 2);
        assert_eq!(hva.frames[0][0][0], 0.0);
        assert_eq!(hva.frames[0][1][0], 10.0);
        assert_eq!(hva.frames[1][0][11], 111.0);
        assert_eq!(hva.frames[1][1][5], 115.0);
    }

    #[test]
    fn hva_rejects_truncated_and_negative() {
        let full = sample_hva();
        assert!(Hva::parse(&full[..10]).is_err());
        assert!(Hva::parse(&full[..full.len() - 4]).is_err());

        let mut neg = full;
        neg[16..20].copy_from_slice(&le_i32(-1));
        assert!(Hva::parse(&neg).is_err());
    }
}
