//! Pure-Rust NIF v20.2.0.7 (user_version=11, user_version_2=34) scene-graph and geometry parser.

use crate::math::{Mat3, Transform, Vec2, Vec3};
use crate::{normalize_vfs_path, FormatError, Result};

const NODE_FLAG_HIDDEN: u16 = 0x0001;
const ALPHA_FLAG_BLEND: u16 = 0x0001;
const ALPHA_FLAG_TEST: u16 = 0x0200;
const SF2_DOUBLE_SIDED: u32 = 1 << 4;
const SF2_VERTEX_COLORS: u32 = 1 << 5;
const SF_VERTEX_COLORS: u32 = 1 << 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NifAlphaMode {
    Opaque,
    AlphaTest(u8),
    AlphaBlend,
}

/// Flattened static mesh extracted from a NIF scene graph (already in NIF root space).
#[derive(Clone, Debug)]
pub struct NifMesh {
    pub node_name: String,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<Vec2>,
    /// Per-vertex RGBA8 colors (white if absent or unused).
    pub colors: Vec<[u8; 4]>,
    pub indices: Vec<u32>,
    pub diffuse_texture: Option<String>,
    pub alpha_mode: NifAlphaMode,
    pub double_sided: bool,
    pub use_vertex_colors: bool,
}

#[derive(Clone, Debug)]
pub struct NifFile {
    pub meshes: Vec<NifMesh>,
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.buf.len() {
            return Err(FormatError::InvalidData(format!(
                "NIF unexpected EOF (need {n} bytes at {}, len {})",
                self.pos,
                self.buf.len()
            )));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        let _ = self.read_bytes(n)?;
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_f32(&mut self) -> Result<f32> {
        let b = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_short_string(&mut self) -> Result<String> {
        let len = self.read_u8()? as usize;
        let raw = self.read_bytes(len)?;
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }

    fn read_sized_string(&mut self) -> Result<String> {
        let len = self.read_u32()? as usize;
        if len > self.remaining() {
            return Err(FormatError::InvalidData(format!(
                "NIF string length {len} exceeds remaining {}",
                self.remaining()
            )));
        }
        let raw = self.read_bytes(len)?;
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }
}

struct AvObjectHeader {
    name: String,
    flags: u16,
    transform: Transform,
    props: Vec<i32>,
}

struct ParsedNode {
    header: AvObjectHeader,
    children: Vec<i32>,
    is_switch_or_lod: bool,
}

struct ParsedGeom {
    header: AvObjectHeader,
    data_idx: i32,
}

struct ParsedGeomData {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<Vec2>,
    colors: Vec<[u8; 4]>,
    has_vcolors: bool,
    indices: Vec<u32>,
}

struct ParsedShaderProp {
    diffuse: Option<String>,
    double_sided: bool,
    use_vertex_colors: bool,
    is_water_or_emissive_skip: bool,
}

pub fn parse_nif(data: &[u8]) -> Result<NifFile> {
    let newline = data
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| FormatError::InvalidData("NIF missing header newline".into()))?;
    let mut r = Reader::new(&data[newline + 1..]);

    let version = r.read_u32()?;
    let _endian = r.read_u8()?;
    let user_version = r.read_u32()?;
    let num_blocks = r.read_u32()? as usize;
    let user_version_2 = if user_version >= 10 { r.read_u32()? } else { 0 };

    if user_version >= 10 {
        let _author = r.read_short_string()?;
        let _proc = r.read_short_string()?;
        let _export = r.read_short_string()?;
    }

    let num_types = r.read_u16()? as usize;
    let mut type_names = Vec::with_capacity(num_types);
    for _ in 0..num_types {
        type_names.push(r.read_sized_string()?);
    }

    let mut block_type_indices = Vec::with_capacity(num_blocks);
    for _ in 0..num_blocks {
        block_type_indices.push(r.read_u16()? as usize);
    }

    let mut block_sizes = Vec::with_capacity(num_blocks);
    if version >= 0x1402_0007 {
        for _ in 0..num_blocks {
            block_sizes.push(r.read_u32()? as usize);
        }
    } else {
        return Err(FormatError::Unsupported(format!(
            "unsupported NIF version 0x{version:08x}"
        )));
    }

    let mut strings = Vec::new();
    if version >= 0x1401_0003 {
        let num_strings = r.read_u32()? as usize;
        let _max_str_len = r.read_u32()?;
        strings.reserve(num_strings);
        for _ in 0..num_strings {
            strings.push(r.read_sized_string()?);
        }
    }

    let num_groups = r.read_u32()? as usize;
    r.skip(num_groups * 4)?;

    let mut block_slices = Vec::with_capacity(num_blocks);
    for &sz in &block_sizes {
        block_slices.push(r.read_bytes(sz)?);
    }

    let mut roots = Vec::new();
    if r.remaining() >= 4 {
        let num_roots = r.read_u32()? as usize;
        for _ in 0..num_roots {
            if r.remaining() < 4 {
                break;
            }
            roots.push(r.read_i32()?);
        }
    }
    if roots.is_empty() && num_blocks > 0 {
        roots.push(0);
    }

    let ctx = NifContext {
        user_version,
        user_version_2,
        type_names: &type_names,
        block_type_indices: &block_type_indices,
        block_slices: &block_slices,
        strings: &strings,
    };

    let mut meshes = Vec::new();
    let mut visited = vec![false; num_blocks];
    for root in roots {
        if root >= 0 && (root as usize) < num_blocks {
            ctx.walk_block(root as usize, Transform::IDENTITY, true, &mut visited, &mut meshes);
        }
    }

    Ok(NifFile { meshes })
}

struct NifContext<'a> {
    user_version: u32,
    user_version_2: u32,
    type_names: &'a [String],
    block_type_indices: &'a [usize],
    block_slices: &'a [&'a [u8]],
    strings: &'a [String],
}

impl<'a> NifContext<'a> {
    fn block_type(&self, idx: usize) -> &str {
        self.block_type_indices
            .get(idx)
            .and_then(|&ti| self.type_names.get(ti))
            .map(String::as_str)
            .unwrap_or("")
    }

    fn resolve_string(&self, idx: i32) -> String {
        if idx >= 0 {
            self.strings.get(idx as usize).cloned().unwrap_or_default()
        } else {
            String::new()
        }
    }

    fn walk_block(
        &self,
        idx: usize,
        parent_xform: Transform,
        is_root: bool,
        visited: &mut [bool],
        out: &mut Vec<NifMesh>,
    ) {
        if idx >= self.block_slices.len() || visited[idx] {
            return;
        }
        visited[idx] = true;

        let btype = self.block_type(idx);
        match btype {
            "NiNode"
            | "BSFadeNode"
            | "BSOrderedNode"
            | "BSMultiBoundNode"
            | "NiBillboardNode"
            | "BSBlastNode"
            | "BSDamageStage"
            | "BSValueNode"
            | "NiBSAnimationNode"
            | "NiSwitchNode"
            | "NiLODNode"
            | "BSRangeNode" => {
                let Ok(node) = self.parse_node(idx, matches!(btype, "NiSwitchNode" | "NiLODNode" | "BSRangeNode")) else {
                    return;
                };
                if (node.header.flags & NODE_FLAG_HIDDEN) != 0 || is_editor_marker(&node.header.name) {
                    return;
                }
                // Gamebryo replaces the root node's local transform with the placed REFR's transform;
                // only child node transforms within the NIF scene graph are accumulated.
                let world_xform = if is_root {
                    parent_xform
                } else {
                    parent_xform.combine(&node.header.transform)
                };
                if node.is_switch_or_lod {
                    // Pick the first valid child (LOD0 / default switch branch) to avoid stacking LODs.
                    if let Some(&child) = node
                        .children
                        .iter()
                        .find(|&&c| c >= 0 && (c as usize) < self.block_slices.len())
                    {
                        self.walk_block(child as usize, world_xform, false, visited, out);
                    }
                } else {
                    for child in node.children {
                        if child >= 0 {
                            self.walk_block(child as usize, world_xform, false, visited, out);
                        }
                    }
                }
            }
            "NiTriStrips" | "NiTriShape" | "BSSegmentedTriShape" => {
                let Ok(geom) = self.parse_geom(idx) else {
                    return;
                };
                if (geom.header.flags & NODE_FLAG_HIDDEN) != 0 || is_editor_marker(&geom.header.name) {
                    return;
                }
                if geom.data_idx < 0 || (geom.data_idx as usize) >= self.block_slices.len() {
                    return;
                }
                let data_idx = geom.data_idx as usize;
                let data_type = self.block_type(data_idx);
                let parsed_data = match data_type {
                    "NiTriStripsData" => self.parse_geom_data(data_idx, true),
                    "NiTriShapeData" => self.parse_geom_data(data_idx, false),
                    _ => return,
                };
                let Ok(gdata) = parsed_data else {
                    return;
                };
                if gdata.positions.is_empty() || gdata.indices.is_empty() {
                    return;
                }

                let mut diffuse_texture = None;
                let mut alpha_mode = NifAlphaMode::Opaque;
                let mut double_sided = false;
                let mut use_vertex_colors = false;
                let mut has_shader_or_tex = false;
                let mut skip_mesh = false;

                for &prop_ref in &geom.header.props {
                    if prop_ref < 0 || (prop_ref as usize) >= self.block_slices.len() {
                        continue;
                    }
                    let pidx = prop_ref as usize;
                    match self.block_type(pidx) {
                        "BSShaderPPLightingProperty" | "Lighting30ShaderProperty" => {
                            has_shader_or_tex = true;
                            if let Ok(sp) = self.parse_bs_pp_shader(pidx) {
                                if sp.diffuse.is_some() {
                                    diffuse_texture = sp.diffuse;
                                }
                                double_sided |= sp.double_sided;
                                use_vertex_colors |= sp.use_vertex_colors;
                                skip_mesh |= sp.is_water_or_emissive_skip;
                            }
                        }
                        "BSShaderNoLightingProperty"
                        | "TileShaderProperty"
                        | "TallGrassShaderProperty" => {
                            has_shader_or_tex = true;
                            if let Ok(sp) = self.parse_bs_no_lighting_shader(pidx) {
                                if sp.diffuse.is_some() {
                                    diffuse_texture = sp.diffuse;
                                }
                                double_sided |= sp.double_sided;
                                use_vertex_colors |= sp.use_vertex_colors;
                            }
                        }
                        "WaterShaderProperty" => {
                            has_shader_or_tex = true;
                            if let Ok(sp) = self.parse_bs_no_lighting_shader(pidx) {
                                if sp.diffuse.is_some() {
                                    diffuse_texture = sp.diffuse;
                                }
                            }
                        }
                        "NiTexturingProperty" => {
                            has_shader_or_tex = true;
                            if diffuse_texture.is_none() {
                                if let Ok(tex) = self.parse_ni_texturing_prop(pidx) {
                                    diffuse_texture = tex;
                                }
                            }
                        }
                        "NiAlphaProperty" => {
                            if let Ok(am) = self.parse_alpha_prop(pidx) {
                                alpha_mode = am;
                            }
                        }
                        "NiStencilProperty" => {
                            if self.parse_stencil_is_double_sided(pidx) {
                                double_sided = true;
                            }
                        }
                        _ => {}
                    }
                }

                // Meshes carrying only NiMaterialProperty (no BSShader* / NiTexturingProperty)
                // are 3ds Max skeleton bone helpers or editor proxies and are never drawn.
                if skip_mesh || !has_shader_or_tex {
                    return;
                }

                let world_xform = if is_root {
                    parent_xform
                } else {
                    parent_xform.combine(&geom.header.transform)
                };
                let mut positions = Vec::with_capacity(gdata.positions.len());
                let mut normals = Vec::with_capacity(gdata.normals.len());
                for p in &gdata.positions {
                    positions.push(world_xform.transform_point(*p));
                }
                for n in &gdata.normals {
                    normals.push(world_xform.transform_normal(*n));
                }

                let colors = if use_vertex_colors && gdata.has_vcolors {
                    gdata.colors
                } else {
                    vec![[255, 255, 255, 255]; positions.len()]
                };

                out.push(NifMesh {
                    node_name: geom.header.name,
                    positions,
                    normals,
                    uvs: gdata.uvs,
                    colors,
                    indices: gdata.indices,
                    diffuse_texture,
                    alpha_mode,
                    double_sided,
                    use_vertex_colors: use_vertex_colors && gdata.has_vcolors,
                });
            }
            _ => {}
        }
    }

    fn read_object_net(&self, r: &mut Reader<'_>) -> Result<String> {
        let name_idx = r.read_i32()?;
        let num_extra = r.read_u32()? as usize;
        r.skip(num_extra * 4)?;
        let _controller = r.read_i32()?;
        Ok(self.resolve_string(name_idx))
    }

    fn read_av_object(&self, r: &mut Reader<'_>) -> Result<AvObjectHeader> {
        let name = self.read_object_net(r)?;
        let flags = r.read_u16()?;
        if self.user_version == 11 && self.user_version_2 > 26 {
            let _unk_short = r.read_u16()?;
        }
        let tx = r.read_f32()?;
        let ty = r.read_f32()?;
        let tz = r.read_f32()?;
        let mut m = [0.0f32; 9];
        for entry in &mut m {
            *entry = r.read_f32()?;
        }
        let scale = r.read_f32()?;
        let num_props = r.read_u32()? as usize;
        let mut props = Vec::with_capacity(num_props.min(32));
        for _ in 0..num_props {
            props.push(r.read_i32()?);
        }
        let _collision = r.read_i32()?;
        Ok(AvObjectHeader {
            name,
            flags,
            transform: Transform {
                translation: Vec3::new(tx, ty, tz),
                rotation: Mat3::from_rows(m),
                scale: if scale.is_finite() && scale.abs() > 1e-6 {
                    scale
                } else {
                    1.0
                },
            },
            props,
        })
    }

    fn parse_node(&self, idx: usize, is_switch_or_lod: bool) -> Result<ParsedNode> {
        let mut r = Reader::new(self.block_slices[idx]);
        let header = self.read_av_object(&mut r)?;
        let num_children = r.read_u32()? as usize;
        let mut children = Vec::with_capacity(num_children.min(256));
        for _ in 0..num_children {
            children.push(r.read_i32()?);
        }
        Ok(ParsedNode {
            header,
            children,
            is_switch_or_lod,
        })
    }

    fn parse_geom(&self, idx: usize) -> Result<ParsedGeom> {
        let mut r = Reader::new(self.block_slices[idx]);
        let header = self.read_av_object(&mut r)?;
        let data_idx = r.read_i32()?;
        Ok(ParsedGeom { header, data_idx })
    }

    fn parse_geom_data(&self, idx: usize, is_strips: bool) -> Result<ParsedGeomData> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _group_id = r.read_u32()?;
        let nverts = r.read_u16()? as usize;
        let _keep_flags = r.read_u8()?;
        let _compress_flags = r.read_u8()?;

        let has_verts = r.read_u8()? != 0;
        let mut positions = Vec::with_capacity(nverts);
        if has_verts {
            for _ in 0..nverts {
                positions.push(Vec3::new(r.read_f32()?, r.read_f32()?, r.read_f32()?));
            }
        }

        let bs_vec_flags = r.read_u16()?;
        let has_normals = r.read_u8()? != 0;
        let mut normals = Vec::with_capacity(nverts);
        if has_normals {
            for _ in 0..nverts {
                normals.push(
                    Vec3::new(r.read_f32()?, r.read_f32()?, r.read_f32()?).normalize_or_z(),
                );
            }
            if (bs_vec_flags & 0x1000) != 0 {
                // Skip tangents (12B/v) + bitangents (12B/v)
                r.skip(nverts * 24)?;
            }
        } else {
            normals.resize(nverts, Vec3::Z);
        }

        // Bounding sphere center + radius (16 bytes)
        r.skip(16)?;

        let has_vcolors = r.read_u8()? != 0;
        let mut colors = Vec::with_capacity(nverts);
        if has_vcolors {
            for _ in 0..nverts {
                let cr = (r.read_f32()?.clamp(0.0, 1.0) * 255.0) as u8;
                let cg = (r.read_f32()?.clamp(0.0, 1.0) * 255.0) as u8;
                let cb = (r.read_f32()?.clamp(0.0, 1.0) * 255.0) as u8;
                let ca = (r.read_f32()?.clamp(0.0, 1.0) * 255.0) as u8;
                colors.push([cr, cg, cb, ca]);
            }
        } else {
            colors.resize(nverts, [255, 255, 255, 255]);
        }

        let uv_sets = (bs_vec_flags & 0x003F) as usize;
        let mut uvs = Vec::with_capacity(nverts);
        if uv_sets > 0 {
            for _ in 0..nverts {
                uvs.push(Vec2::new(r.read_f32()?, r.read_f32()?));
            }
            if uv_sets > 1 {
                r.skip((uv_sets - 1) * nverts * 8)?;
            }
        } else {
            uvs.resize(nverts, Vec2::ZERO);
        }

        let _cons_flags = r.read_u16()?;
        let _add_data = r.read_i32()?;

        let mut indices = Vec::new();
        if is_strips {
            let _ntris = r.read_u16()?;
            let nstrips = r.read_u16()? as usize;
            let mut strip_lens = Vec::with_capacity(nstrips);
            for _ in 0..nstrips {
                strip_lens.push(r.read_u16()? as usize);
            }
            let has_points = r.read_u8()? != 0;
            if has_points {
                for len in strip_lens {
                    let mut strip = Vec::with_capacity(len);
                    for _ in 0..len {
                        strip.push(r.read_u16()? as u32);
                    }
                    for i in 0..len.saturating_sub(2) {
                        let (a, b, c) = if i % 2 == 0 {
                            (strip[i], strip[i + 1], strip[i + 2])
                        } else {
                            (strip[i], strip[i + 2], strip[i + 1])
                        };
                        if a != b
                            && b != c
                            && a != c
                            && (a as usize) < nverts
                            && (b as usize) < nverts
                            && (c as usize) < nverts
                        {
                            indices.push(a);
                            indices.push(b);
                            indices.push(c);
                        }
                    }
                }
            }
        } else {
            let ntris = r.read_u16()? as usize;
            let _ntri_points = r.read_u32()?;
            let has_tris = r.read_u8()? != 0;
            if has_tris {
                indices.reserve(ntris * 3);
                for _ in 0..ntris {
                    let a = r.read_u16()? as u32;
                    let b = r.read_u16()? as u32;
                    let c = r.read_u16()? as u32;
                    if a != b
                        && b != c
                        && a != c
                        && (a as usize) < nverts
                        && (b as usize) < nverts
                        && (c as usize) < nverts
                    {
                        indices.push(a);
                        indices.push(b);
                        indices.push(c);
                    }
                }
            }
        }

        // If the NIF didn't carry vertex normals, compute smooth face-averaged normals.
        if !has_normals && !positions.is_empty() && !indices.is_empty() {
            let mut accum = vec![Vec3::ZERO; nverts];
            for tri in indices.chunks_exact(3) {
                let p0 = positions[tri[0] as usize];
                let p1 = positions[tri[1] as usize];
                let p2 = positions[tri[2] as usize];
                let fnrm = p1.sub(p0).cross(p2.sub(p0));
                accum[tri[0] as usize] = accum[tri[0] as usize].add(fnrm);
                accum[tri[1] as usize] = accum[tri[1] as usize].add(fnrm);
                accum[tri[2] as usize] = accum[tri[2] as usize].add(fnrm);
            }
            for (dst, acc) in normals.iter_mut().zip(accum.into_iter()) {
                *dst = acc.normalize_or_z();
            }
        }

        Ok(ParsedGeomData {
            positions,
            normals,
            uvs,
            colors,
            has_vcolors,
            indices,
        })
    }

    fn parse_bs_pp_shader(&self, idx: usize) -> Result<ParsedShaderProp> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        let _flags = r.read_u16()?;
        let _shader_type = r.read_u32()?;
        let shader_flags = r.read_u32()?;
        let shader_flags_2 = r.read_u32()?;
        let _envmap_scale = r.read_f32()?;

        // Verified FNV (uver2=34) layout has unk_int (u32) before texture_set (i32),
        // while some variants omit unk_int. Inspect both candidates against block types.
        let cand_a = if r.remaining() >= 4 {
            r.read_i32()?
        } else {
            -1
        };
        let cand_b = if r.remaining() >= 4 {
            r.read_i32()?
        } else {
            -1
        };

        let tex_set_idx = if self.is_texture_set_block(cand_b) {
            cand_b
        } else if self.is_texture_set_block(cand_a) {
            cand_a
        } else {
            -1
        };

        let diffuse = if tex_set_idx >= 0 {
            self.parse_texture_set_slot0(tex_set_idx as usize).ok().flatten()
        } else {
            None
        };

        Ok(ParsedShaderProp {
            diffuse,
            double_sided: (shader_flags_2 & SF2_DOUBLE_SIDED) != 0,
            use_vertex_colors: (shader_flags_2 & SF2_VERTEX_COLORS) != 0
                || (shader_flags & SF_VERTEX_COLORS) != 0,
            is_water_or_emissive_skip: false,
        })
    }

    fn is_texture_set_block(&self, idx: i32) -> bool {
        idx >= 0
            && (idx as usize) < self.block_slices.len()
            && self.block_type(idx as usize) == "BSShaderTextureSet"
    }

    fn parse_texture_set_slot0(&self, idx: usize) -> Result<Option<String>> {
        let mut r = Reader::new(self.block_slices[idx]);
        let count = r.read_i32()?;
        if count <= 0 {
            return Ok(None);
        }
        let raw = r.read_sized_string()?;
        Ok(clean_texture_path(&raw))
    }

    fn parse_bs_no_lighting_shader(&self, idx: usize) -> Result<ParsedShaderProp> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        let _flags = r.read_u16()?;
        let _shader_type = r.read_u32()?;
        let shader_flags = r.read_u32()?;
        let shader_flags_2 = r.read_u32()?;
        let _envmap_scale = r.read_f32()?;

        // Save position to try with unk_int (u32) first, then without.
        let saved_pos = r.pos;
        let mut diffuse = None;
        if r.remaining() >= 8 {
            let _unk_int = r.read_u32()?;
            if let Ok(s) = r.read_sized_string() {
                if let Some(p) = clean_texture_path(&s) {
                    diffuse = Some(p);
                }
            }
        }
        if diffuse.is_none() {
            r.pos = saved_pos;
            if let Ok(s) = r.read_sized_string() {
                diffuse = clean_texture_path(&s);
            }
        }

        Ok(ParsedShaderProp {
            diffuse,
            double_sided: (shader_flags_2 & SF2_DOUBLE_SIDED) != 0,
            use_vertex_colors: (shader_flags_2 & SF2_VERTEX_COLORS) != 0
                || (shader_flags & SF_VERTEX_COLORS) != 0,
            is_water_or_emissive_skip: false,
        })
    }

    fn parse_ni_texturing_prop(&self, idx: usize) -> Result<Option<String>> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        let _apply_mode = r.read_u32()?;
        let tex_count = r.read_u32()?;
        if tex_count == 0 {
            return Ok(None);
        }
        let has_base = r.read_u8()? != 0;
        if !has_base {
            return Ok(None);
        }
        let source_idx = r.read_i32()?;
        if source_idx < 0 || (source_idx as usize) >= self.block_slices.len() {
            return Ok(None);
        }
        if self.block_type(source_idx as usize) != "NiSourceTexture" {
            return Ok(None);
        }
        let mut sr = Reader::new(self.block_slices[source_idx as usize]);
        let _sname = self.read_object_net(&mut sr)?;
        let use_external = sr.read_u8()? != 0;
        if !use_external {
            return Ok(None);
        }
        // In 20.2.0.7 file_name is a string table index (i32).
        let file_idx = sr.read_i32()?;
        let s = self.resolve_string(file_idx);
        Ok(clean_texture_path(&s))
    }

    fn parse_alpha_prop(&self, idx: usize) -> Result<NifAlphaMode> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        let flags = r.read_u16()?;
        let threshold = r.read_u8()?;
        let blend = (flags & ALPHA_FLAG_BLEND) != 0;
        let test = (flags & ALPHA_FLAG_TEST) != 0;
        if test && (threshold > 0 || !blend) {
            Ok(NifAlphaMode::AlphaTest(threshold.max(1)))
        } else if blend {
            Ok(NifAlphaMode::AlphaBlend)
        } else {
            Ok(NifAlphaMode::Opaque)
        }
    }

    fn parse_stencil_is_double_sided(&self, idx: usize) -> bool {
        let mut r = Reader::new(self.block_slices[idx]);
        if self.read_object_net(&mut r).is_err() {
            return false;
        }
        // NiStencilProperty in 20.2.0.7: flags: u16 (bits 10..11 = draw mode; 3 = DRAW_BOTH)
        if let Ok(flags) = r.read_u16() {
            let draw_mode = (flags >> 10) & 0x3;
            return draw_mode == 3;
        }
        false
    }
}

fn clean_texture_path(raw: &str) -> Option<String> {
    let norm = normalize_vfs_path(raw);
    if norm.is_empty() || !norm.ends_with(".dds") {
        return None;
    }
    if norm.starts_with("textures\\") {
        Some(norm)
    } else {
        Some(format!("textures\\{norm}"))
    }
}

fn is_editor_marker(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.contains("editormarker")
        || lower == "marker"
        || lower.starts_with("marker:")
        || lower.starts_with("marker_")
        || lower.contains("collisionmarker")
        || lower.contains("furnituremarker")
        || lower.contains("invmarker")
        || lower == "bsbound"
        || lower.starts_with("bsbound:")
        || lower == "collision"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized_str(s: &str) -> Vec<u8> {
        let mut out = (s.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(s.as_bytes());
        out
    }

    fn short_str(s: &str) -> Vec<u8> {
        let mut out = vec![(s.len() + 1) as u8];
        out.extend_from_slice(s.as_bytes());
        out.push(0);
        out
    }

    fn av_object_bytes(name_idx: i32, flags: u16, tx: [f32; 3], props: &[i32]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&name_idx.to_le_bytes()); // name
        b.extend_from_slice(&0u32.to_le_bytes()); // num_extra
        b.extend_from_slice(&(-1i32).to_le_bytes()); // controller
        b.extend_from_slice(&flags.to_le_bytes()); // flags
        b.extend_from_slice(&0u16.to_le_bytes()); // unk_short (uver2 > 26)
        for v in tx {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in Mat3::IDENTITY.m {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&1.0f32.to_le_bytes()); // scale
        b.extend_from_slice(&(props.len() as u32).to_le_bytes());
        for p in props {
            b.extend_from_slice(&p.to_le_bytes());
        }
        b.extend_from_slice(&(-1i32).to_le_bytes()); // collision
        b
    }

    #[test]
    fn nif_roundtrip_tristrips_and_shader_texture_set() {
        // Block 0: BSFadeNode (root transform ignored by Gamebryo) -> child 1 (NiTriStrips)
        let mut b0 = av_object_bytes(0, 0, [999.0, 999.0, 999.0], &[]);
        b0.extend_from_slice(&1u32.to_le_bytes()); // 1 child
        b0.extend_from_slice(&1i32.to_le_bytes()); // child = block 1

        // Block 1: NiTriStrips (child transform applied!) -> data 2, props [3, 5]
        let mut b1 = av_object_bytes(1, 0, [10.0, 20.0, 30.0], &[3, 5]);
        b1.extend_from_slice(&2i32.to_le_bytes()); // data = block 2
        b1.extend_from_slice(&(-1i32).to_le_bytes()); // skin
        b1.extend_from_slice(&0u32.to_le_bytes()); // num_materials
        b1.extend_from_slice(&(-1i32).to_le_bytes()); // active_material
        b1.push(0); // dirty

        // Block 2: NiTriStripsData (4 verts, 1 strip of 4 indices -> 2 triangles)
        let mut b2 = Vec::new();
        b2.extend_from_slice(&0u32.to_le_bytes()); // group_id
        b2.extend_from_slice(&4u16.to_le_bytes()); // nverts
        b2.push(0); // keep
        b2.push(0); // compress
        b2.push(1); // has_verts
        for p in [
            [0.0f32, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ] {
            for v in p {
                b2.extend_from_slice(&v.to_le_bytes());
            }
        }
        b2.extend_from_slice(&1u16.to_le_bytes()); // bs_vec_flags: 1 UV set
        b2.push(0); // has_normals = false (will compute smooth normals)
        b2.extend_from_slice(&[0u8; 16]); // center + radius
        b2.push(0); // has_vcolors
        for uv in [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
            b2.extend_from_slice(&uv[0].to_le_bytes());
            b2.extend_from_slice(&uv[1].to_le_bytes());
        }
        b2.extend_from_slice(&0u16.to_le_bytes()); // cons_flags
        b2.extend_from_slice(&(-1i32).to_le_bytes()); // add_data
        b2.extend_from_slice(&2u16.to_le_bytes()); // ntris
        b2.extend_from_slice(&1u16.to_le_bytes()); // nstrips
        b2.extend_from_slice(&4u16.to_le_bytes()); // strip_len[0] = 4
        b2.push(1); // has_points
        for idx in [0u16, 1, 2, 3] {
            b2.extend_from_slice(&idx.to_le_bytes());
        }

        // Block 3: BSShaderPPLightingProperty -> texture_set = 4, double_sided
        let mut b3 = Vec::new();
        b3.extend_from_slice(&(-1i32).to_le_bytes()); // name
        b3.extend_from_slice(&0u32.to_le_bytes()); // extra
        b3.extend_from_slice(&(-1i32).to_le_bytes()); // controller
        b3.extend_from_slice(&1u16.to_le_bytes()); // flags
        b3.extend_from_slice(&1u32.to_le_bytes()); // shader_type
        b3.extend_from_slice(&0u32.to_le_bytes()); // shader_flags
        b3.extend_from_slice(&SF2_DOUBLE_SIDED.to_le_bytes()); // shader_flags_2
        b3.extend_from_slice(&1.0f32.to_le_bytes()); // envmap_scale
        b3.extend_from_slice(&0u32.to_le_bytes()); // unk_int
        b3.extend_from_slice(&4i32.to_le_bytes()); // texture_set = block 4

        // Block 4: BSShaderTextureSet
        let mut b4 = 1i32.to_le_bytes().to_vec();
        b4.extend_from_slice(&sized_str("textures\\architecture\\wall.dds"));

        // Block 5: NiAlphaProperty (alpha test at threshold 128)
        let mut b5 = Vec::new();
        b5.extend_from_slice(&(-1i32).to_le_bytes());
        b5.extend_from_slice(&0u32.to_le_bytes());
        b5.extend_from_slice(&(-1i32).to_le_bytes());
        b5.extend_from_slice(&ALPHA_FLAG_TEST.to_le_bytes());
        b5.push(128);

        let blocks = [b0, b1, b2, b3, b4, b5];
        let types = [
            "BSFadeNode",
            "NiTriStrips",
            "NiTriStripsData",
            "BSShaderPPLightingProperty",
            "BSShaderTextureSet",
            "NiAlphaProperty",
        ];

        let mut nif = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
        nif.extend_from_slice(&0x1402_0007u32.to_le_bytes());
        nif.push(1); // LE
        nif.extend_from_slice(&11u32.to_le_bytes());
        nif.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        nif.extend_from_slice(&34u32.to_le_bytes());
        nif.extend_from_slice(&short_str("test"));
        nif.extend_from_slice(&short_str(""));
        nif.extend_from_slice(&short_str(""));
        nif.extend_from_slice(&(types.len() as u16).to_le_bytes());
        for t in types {
            nif.extend_from_slice(&sized_str(t));
        }
        for i in 0..blocks.len() {
            nif.extend_from_slice(&(i as u16).to_le_bytes());
        }
        for blk in &blocks {
            nif.extend_from_slice(&(blk.len() as u32).to_le_bytes());
        }
        nif.extend_from_slice(&2u32.to_le_bytes()); // num_strings
        nif.extend_from_slice(&16u32.to_le_bytes()); // max_slen
        nif.extend_from_slice(&sized_str("Root"));
        nif.extend_from_slice(&sized_str("WallQuad"));
        nif.extend_from_slice(&0u32.to_le_bytes()); // num_groups
        for blk in &blocks {
            nif.extend_from_slice(blk);
        }
        nif.extend_from_slice(&1u32.to_le_bytes()); // num_roots
        nif.extend_from_slice(&0i32.to_le_bytes()); // root 0

        let parsed = parse_nif(&nif).unwrap();
        assert_eq!(parsed.meshes.len(), 1);
        let m = &parsed.meshes[0];
        assert_eq!(m.node_name, "WallQuad");
        assert_eq!(m.indices, vec![0, 1, 2, 1, 3, 2]);
        assert_eq!(m.positions[0], Vec3::new(10.0, 20.0, 30.0));
        assert_eq!(
            m.diffuse_texture.as_deref(),
            Some("textures\\architecture\\wall.dds")
        );
        assert_eq!(m.alpha_mode, NifAlphaMode::AlphaTest(128));
        assert!(m.double_sided);
    }
}
