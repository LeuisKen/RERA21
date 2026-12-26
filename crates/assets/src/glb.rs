//! In-memory importer for the static, untextured GLB subset used by the viewer.
//! Node transforms are baked once. glTF (X,Y,Z) becomes engine (X,-Z,Y).
use glam::{Mat4, Vec4};
use gltf::accessor::{DataType, Dimensions};
use gltf::{Document, Glb, Primitive, Semantic};
use std::collections::VecDeque;
use std::fmt;

use ImportError::{Invalid, Limit, Unsupported};

#[derive(Debug, Default)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub colors: Vec<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportError {
    Invalid(&'static str),
    Unsupported(&'static str),
    Limit,
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(what) => write!(f, "invalid GLB {what}"),
            Self::Unsupported(what) => write!(f, "unsupported GLB {what}"),
            Self::Limit => f.write_str("GLB exceeds viewer import budget"),
        }
    }
}

impl std::error::Error for ImportError {}

/// Load the default scene, falling back to the first scene if none is specified.
/// Both input and expanded geometry are bounded, including repeated meshes.
pub fn load_glb(bytes: &[u8]) -> Result<Mesh, ImportError> {
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(Limit);
    }
    // Check the declared size before the GLB reader subtracts the header size.
    if bytes.get(8..12) != Some(&(bytes.len() as u32).to_le_bytes()[..]) {
        return Err(Invalid("length"));
    }
    let glb = Glb::from_slice(bytes).map_err(|_| Invalid("container"))?;
    let bin = glb.bin.as_deref().ok_or(Invalid("missing BIN"))?;
    if glb.json.len() > 2 * 1024 * 1024 {
        return Err(Limit);
    }
    if glb.json.len() % 4 != 0
        || bin.len() % 4 != 0
        || 28 + glb.json.len() + bin.len() != bytes.len()
    {
        return Err(Invalid("chunk sizes"));
    }
    let root = gltf::json::Root::from_slice(&glb.json).map_err(|_| Invalid("JSON"))?;
    if root.asset.version != "2.0" {
        return Err(Unsupported("asset version"));
    }
    if !root.animations.is_empty() || !root.skins.is_empty() {
        return Err(Unsupported("animation or skin"));
    }
    if !root.images.is_empty() || !root.textures.is_empty() {
        return Err(Unsupported("textures"));
    }
    let [buffer] = root.buffers.as_slice() else {
        return Err(Unsupported("buffer count"));
    };
    if buffer.uri.is_some() {
        return Err(Unsupported("external buffer"));
    }
    let size = usize::try_from(buffer.byte_length.0).map_err(|_| Limit)?;
    if size > bin.len() || bin.len() - size > 3 {
        return Err(Invalid("BIN length"));
    }
    // gltf-json's POSITION validator looks up the accessor to verify min/max.
    for p in root.meshes.iter().flat_map(|m| &m.primitives) {
        if p.attributes
            .values()
            .any(|id| id.value() >= root.accessors.len())
        {
            return Err(Invalid("attribute reference"));
        }
        if p.targets.is_some() {
            return Err(Unsupported("morph targets"));
        }
    }
    let doc = Document::from_json(root).map_err(|_| Invalid("document"))?;
    validate_ranges(&doc, size)?;
    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or(Invalid("scene"))?;
    if scene.nodes().len() > doc.nodes().len() {
        return Err(Invalid("root node count"));
    }
    let mut queue: VecDeque<_> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    let mut visited = vec![false; doc.nodes().len()];
    let mut result = Mesh::default();
    while let Some((node, parent)) = queue.pop_front() {
        if std::mem::replace(&mut visited[node.index()], true) {
            return Err(Invalid("cyclic or shared node"));
        }
        let world = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        if !world.is_finite() || world.row(3) != Vec4::W {
            return Err(Invalid("node transform"));
        }
        if let Some(mesh) = node.mesh() {
            for primitive in mesh.primitives() {
                result.append(primitive, world, &bin[..size])?;
            }
        }
        if queue.len() + node.children().len() > visited.len() {
            return Err(Invalid("child node count"));
        }
        queue.extend(node.children().map(|child| (child, world)));
    }
    if result.indices.is_empty() {
        return Err(Invalid("empty scene"));
    }
    Ok(result)
}

// Validate counts, strides and bounds before gltf's typed readers do arithmetic.
fn validate_ranges(doc: &Document, size: usize) -> Result<(), ImportError> {
    for view in doc.views() {
        if view.offset().saturating_add(view.length()) > size {
            return Err(Invalid("buffer view"));
        }
    }
    for a in doc.accessors() {
        if a.sparse().is_some() {
            return Err(Unsupported("sparse accessor"));
        }
        let view = a.view().ok_or(Invalid("missing buffer view"))?;
        let stride = view.stride().unwrap_or(a.size());
        let available = view
            .length()
            .checked_sub(a.offset().saturating_add(a.size()))
            .ok_or(Invalid("accessor offset"))?;
        if a.count() == 0 || stride < a.size() || a.count() - 1 > available / stride {
            return Err(Invalid("accessor range"));
        }
    }
    Ok(())
}

impl Mesh {
    fn append(&mut self, p: Primitive<'_>, world: Mat4, bin: &[u8]) -> Result<(), ImportError> {
        if p.mode() != gltf::mesh::Mode::Triangles {
            return Err(Unsupported("primitive mode"));
        }
        let positions = p.get(&Semantic::Positions).ok_or(Invalid("positions"))?;
        let count = positions.count();
        if positions.dimensions() != Dimensions::Vec3
            || positions.data_type() != DataType::F32
            || positions.normalized()
        {
            return Err(Invalid("position format"));
        }
        let mut index_count = count;
        if let Some(indices) = p.indices() {
            if indices.dimensions() != Dimensions::Scalar
                || indices.normalized()
                || !matches!(
                    indices.data_type(),
                    DataType::U8 | DataType::U16 | DataType::U32
                )
            {
                return Err(Invalid("index format"));
            }
            index_count = indices.count();
        }
        if index_count % 3 != 0 {
            return Err(Invalid("triangle count"));
        }
        let unusable = |colors: gltf::Accessor<'_>| {
            colors.count() != count
                || !matches!(colors.dimensions(), Dimensions::Vec3 | Dimensions::Vec4)
                || !matches!(
                    (colors.data_type(), colors.normalized()),
                    (DataType::F32, false) | (DataType::U8 | DataType::U16, true)
                )
        };
        if p.get(&Semantic::Colors(0)).is_some_and(unusable) {
            return Err(Invalid("color format"));
        }
        let base = self.positions.len();
        let first = self.indices.len();
        if base + count > 1_000_000 || first + index_count > 3_000_000 {
            return Err(Limit);
        }
        let reader = p.reader(|_| Some(bin));
        let vertices = reader.read_positions().ok_or(Invalid("position data"))?;
        let tint = Vec4::from_array(p.material().pbr_metallic_roughness().base_color_factor());
        let mut colors = reader.read_colors(0).map(|c| c.into_rgba_f32());
        for v in vertices {
            let pos = world.transform_point3(v.into());
            let mut color = tint;
            if let Some(values) = &mut colors {
                color *= Vec4::from_array(values.next().ok_or(Invalid("color data"))?);
            }
            if !pos.is_finite() || !color.is_finite() {
                return Err(Invalid("non-finite vertex"));
            }
            self.positions.push([pos.x, -pos.z, pos.y]);
            self.colors.push(color.to_array());
        }
        if p.indices().is_some() {
            for index in reader
                .read_indices()
                .ok_or(Invalid("index data"))?
                .into_u32()
            {
                if index as usize >= count {
                    return Err(Invalid("index out of bounds"));
                }
                self.indices.push(base as u32 + index);
            }
        } else {
            self.indices.extend(base as u32..(base + count) as u32);
        }
        if world.determinant() < 0.0 {
            for triangle in self.indices[first..].as_chunks_mut::<3>().0 {
                triangle.swap(1, 2);
            }
        }
        Ok(())
    }
}
