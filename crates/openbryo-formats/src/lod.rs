//! Generic Bethesda Gamebryo (Fallout 3 / New Vegas) exterior World LOD asset parser & catalog.
//!
//! Parses:
//! - `lodsettings\<worldspace>.dlodsettings` (24-byte grid header: min/max LOD level, stride, SW/NE bounds).
//! - `meshes\landscape\lod\<worldspace>\<worldspace>.level{4,8,16,32}.x{gx}.y{gy}.nif` terrain LOD meshes.
//! - `meshes\landscape\lod\<worldspace>\blocks\<worldspace>.level{4,8,16}.x{gx}.y{gy}.nif` distant landmark building meshes.
//! - Paired `textures\landscape\lod\<worldspace>\diffuse\<worldspace>.n.level{L}.x{X}.y{Y}.dds` and
//!   `textures\landscape\lod\<worldspace>\blocks\<worldspace>.buildings.dds` diffuse atlases.

use std::collections::HashMap;

use crate::bsa::Vfs;
use crate::math::Vec3;
use crate::nif::{parse_nif_with_skeleton, NifLoadOptions};
use crate::{normalize_vfs_path, FormatError, Result};

/// Exterior cell dimension in Gamebryo world units (`4096.0`).
pub const LOD_CELL_SIZE: f32 = 4096.0;

/// Supported quadtree terrain LOD stride levels (in exterior cells per tile side).
pub const LOD_LEVELS: [u32; 4] = [4, 8, 16, 32];

/// Parsed 24-byte `lodsettings\<worldspace>.dlodsettings` binary descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DlodSettings {
    /// Finest terrain LOD level in cells per tile side (typically `4`).
    pub min_level: u32,
    /// Coarsest terrain LOD level in cells per tile side (typically `32` for `WastelandNV`).
    pub max_level: u32,
    /// Total quadtree width/stride in cells (typically `128`).
    pub stride: u32,
    /// South-west inclusive exterior cell X coordinate (typically `-64`).
    pub sw_x: i16,
    /// South-west inclusive exterior cell Y coordinate (typically `-64`).
    pub sw_y: i16,
    /// North-east inclusive exterior cell X coordinate (typically `63`).
    pub ne_x: i16,
    /// North-east inclusive exterior cell Y coordinate (typically `63`).
    pub ne_y: i16,
    /// Finest static/building block LOD level (typically `4`).
    pub min_block_level: u32,
}

impl DlodSettings {
    #[inline]
    pub fn contains_cell(&self, gx: i32, gy: i32) -> bool {
        gx >= i32::from(self.sw_x)
            && gx <= i32::from(self.ne_x)
            && gy >= i32::from(self.sw_y)
            && gy <= i32::from(self.ne_y)
    }

    #[inline]
    pub fn width_cells(&self) -> u32 {
        (i32::from(self.ne_x) - i32::from(self.sw_x) + 1).max(0) as u32
    }

    #[inline]
    pub fn height_cells(&self) -> u32 {
        (i32::from(self.ne_y) - i32::from(self.sw_y) + 1).max(0) as u32
    }
}

/// Parse a 24-byte Gamebryo `.dlodsettings` file (`<IIIhhhhI`).
pub fn parse_dlodsettings(bytes: &[u8]) -> Result<DlodSettings> {
    if bytes.len() < 24 {
        return Err(FormatError::InvalidData(format!(
            ".dlodsettings too short: {} bytes (expected 24)",
            bytes.len()
        )));
    }
    let u32_at = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    let i16_at = |o: usize| i16::from_le_bytes([bytes[o], bytes[o + 1]]);
    let min_level = u32_at(0);
    let max_level = u32_at(4);
    let stride = u32_at(8);
    let sw_x = i16_at(12);
    let sw_y = i16_at(14);
    let ne_x = i16_at(16);
    let ne_y = i16_at(18);
    let min_block_level = u32_at(20);
    if min_level == 0 || max_level < min_level || stride == 0 {
        return Err(FormatError::InvalidData(format!(
            "invalid .dlodsettings levels/stride: min={min_level}, max={max_level}, stride={stride}"
        )));
    }
    Ok(DlodSettings {
        min_level,
        max_level,
        stride,
        sw_x,
        sw_y,
        ne_x,
        ne_y,
        min_block_level,
    })
}

/// Category of an exterior LOD tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum LodTileKind {
    /// Distant terrain quad mesh (`wastelandnv.level{L}.x{X}.y{Y}.nif`).
    Terrain = 0,
    /// Distant merged landmark/building mesh (`blocks\wastelandnv.level{L}.x{X}.y{Y}.nif`).
    Blocks = 1,
}

impl LodTileKind {
    #[inline]
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Terrain),
            1 => Some(Self::Blocks),
            _ => None,
        }
    }

    #[inline]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terrain => "terrain",
            Self::Blocks => "blocks",
        }
    }
}

/// Unique key identifying one worldspace LOD tile aligned to `(gx, gy)` covering `level × level` cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LodTileKey {
    pub kind: LodTileKind,
    pub level: u32,
    pub gx: i32,
    pub gy: i32,
}

impl LodTileKey {
    #[inline]
    pub const fn new(kind: LodTileKind, level: u32, gx: i32, gy: i32) -> Self {
        Self {
            kind,
            level,
            gx,
            gy,
        }
    }

    /// World-space XY span (units) of this tile (`level * 4096.0`).
    #[inline]
    pub fn world_span(self) -> f32 {
        (self.level as f32) * LOD_CELL_SIZE
    }

    /// World-space south-west origin `(x, y)` of this tile.
    #[inline]
    pub fn world_origin_xy(self) -> [f32; 2] {
        [
            (self.gx as f32) * LOD_CELL_SIZE,
            (self.gy as f32) * LOD_CELL_SIZE,
        ]
    }
}

/// Catalog entry for one discoverable LOD tile (either raw VFS or packed `.oblod`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LodTileEntry {
    pub key: LodTileKey,
    /// Normalized VFS `.nif` path (empty when backed purely by `.oblod`).
    pub mesh_path: String,
    /// Normalized diffuse texture path/key (e.g. `textures\landscape\lod\wastelandnv\diffuse\...dds`).
    pub diffuse_path: Option<String>,
}

/// Inventory of all LOD tiles available for one exterior worldspace.
#[derive(Clone, Debug, Default)]
pub struct WorldLodCatalog {
    /// Canonical lowercase worldspace EDID (e.g. `"wastelandnv"`).
    pub world_edid: String,
    /// Optional parsed `.dlodsettings` metadata.
    pub settings: Option<DlodSettings>,
    /// Available tiles keyed by `(kind, level, gx, gy)`.
    pub tiles: HashMap<LodTileKey, LodTileEntry>,
    /// Optional shared `blocks\<world>.buildings.dds` atlas path.
    pub buildings_diffuse: Option<String>,
}

impl WorldLodCatalog {
    pub fn new(world_edid: &str) -> Self {
        Self {
            world_edid: world_edid.trim().to_ascii_lowercase(),
            settings: None,
            tiles: HashMap::new(),
            buildings_diffuse: None,
        }
    }

    /// Discover all terrain and building-block LOD assets for `world_edid` in `vfs`.
    pub fn discover_from_vfs(vfs: &Vfs, world_edid: &str) -> Self {
        let w = world_edid.trim().to_ascii_lowercase();
        let mut catalog = Self::new(&w);
        if w.is_empty() {
            return catalog;
        }

        let settings_path = format!("lodsettings\\{w}.dlodsettings");
        if let Ok(raw) = vfs.read(&settings_path) {
            if let Ok(parsed) = parse_dlodsettings(&raw) {
                catalog.settings = Some(parsed);
            }
        }

        let buildings_dds = format!("textures\\landscape\\lod\\{w}\\blocks\\{w}.buildings.dds");
        if vfs.exists(&buildings_dds) {
            catalog.buildings_diffuse = Some(buildings_dds);
        }

        let prefix = format!("meshes\\landscape\\lod\\{w}\\");
        let nif_paths = vfs.list_with_prefix(&prefix, ".nif");
        for path in nif_paths {
            let Some(rel) = path.strip_prefix(&prefix) else {
                continue;
            };
            let (kind, fname) = if let Some(bname) = rel.strip_prefix("blocks\\") {
                if bname.contains('\\') {
                    continue;
                }
                (LodTileKind::Blocks, bname)
            } else if !rel.contains('\\') {
                (LodTileKind::Terrain, rel)
            } else {
                continue;
            };
            let Some((level, gx, gy)) = parse_lod_nif_filename(&w, fname) else {
                continue;
            };
            let diffuse_path = match kind {
                LodTileKind::Terrain => {
                    let cand = format!(
                        "textures\\landscape\\lod\\{w}\\diffuse\\{w}.n.level{level}.x{gx}.y{gy}.dds"
                    );
                    if vfs.exists(&cand) {
                        Some(cand)
                    } else {
                        None
                    }
                }
                LodTileKind::Blocks => catalog.buildings_diffuse.clone(),
            };
            let key = LodTileKey::new(kind, level, gx, gy);
            catalog.tiles.insert(
                key,
                LodTileEntry {
                    key,
                    mesh_path: path,
                    diffuse_path,
                },
            );
        }

        catalog
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    #[inline]
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    #[inline]
    pub fn contains(&self, key: LodTileKey) -> bool {
        self.tiles.contains_key(&key)
    }

    pub fn count_terrain(&self, level: u32) -> usize {
        self.tiles
            .keys()
            .filter(|k| k.kind == LodTileKind::Terrain && k.level == level)
            .count()
    }

    pub fn count_blocks(&self, level: u32) -> usize {
        self.tiles
            .keys()
            .filter(|k| k.kind == LodTileKind::Blocks && k.level == level)
            .count()
    }

    pub fn total_terrain_tiles(&self) -> usize {
        self.tiles
            .keys()
            .filter(|k| k.kind == LodTileKind::Terrain)
            .count()
    }

    pub fn total_block_tiles(&self) -> usize {
        self.tiles
            .keys()
            .filter(|k| k.kind == LodTileKind::Blocks)
            .count()
    }

    /// Return all unique diffuse texture paths referenced by tiles in this catalog (sorted).
    pub fn unique_diffuse_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .tiles
            .values()
            .filter_map(|e| e.diffuse_path.clone())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Coarse cell bounding box `(min_x, min_y, max_x, max_y)` (inclusive) covering all tiles or `.dlodsettings`.
    pub fn cell_bounds(&self) -> Option<(i32, i32, i32, i32)> {
        if let Some(s) = self.settings {
            return Some((
                i32::from(s.sw_x),
                i32::from(s.sw_y),
                i32::from(s.ne_x),
                i32::from(s.ne_y),
            ));
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for k in self.tiles.keys() {
            min_x = min_x.min(k.gx);
            min_y = min_y.min(k.gy);
            max_x = max_x.max(k.gx + (k.level as i32) - 1);
            max_y = max_y.max(k.gy + (k.level as i32) - 1);
        }
        if min_x <= max_x && min_y <= max_y {
            Some((min_x, min_y, max_x, max_y))
        } else {
            None
        }
    }
}

/// Parse `<world>.level<L>.x<X>.y<Y>.nif` (case-insensitive; ignores `.high.` variants).
pub fn parse_lod_nif_filename(world_lower: &str, filename: &str) -> Option<(u32, i32, i32)> {
    let lower = filename.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".nif")?;
    let prefix = format!("{world_lower}.level");
    let rest = stem.strip_prefix(&prefix)?;
    let mut parts = rest.split('.');
    let level_str = parts.next()?;
    let x_part = parts.next()?;
    let y_part = parts.next()?;
    if parts.next().is_some() {
        // Skips e.g. `wastelandnv.level4.high.x4.y16.nif`
        return None;
    }
    let level = level_str.parse::<u32>().ok()?;
    if !matches!(level, 1 | 2 | 4 | 8 | 16 | 32 | 64) {
        return None;
    }
    let gx = x_part.strip_prefix('x')?.parse::<i32>().ok()?;
    let gy = y_part.strip_prefix('y')?.parse::<i32>().ok()?;
    Some((level, gx, gy))
}

/// Cleaned, single-draw-call geometry decoded from one Bethesda World LOD NIF or `.oblod` chunk.
///
/// Vertex `(x, y)` coordinates are tile-local relative to `origin_xy = [gx * 4096.0, gy * 4096.0]`;
/// `z` is in world-space units.
#[derive(Clone, Debug)]
pub struct LodMeshData {
    pub key: LodTileKey,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub diffuse_path: Option<String>,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
    /// Minimum non-skirt terrain surface elevation (world Z).
    pub min_surface_z: f32,
    /// Maximum non-skirt terrain surface elevation (world Z).
    pub max_surface_z: f32,
    /// Number of degenerate `(i0 == i1 || ...)` padding triangles stripped during parsing.
    pub stripped_degenerate_tris: usize,
}

impl LodMeshData {
    #[inline]
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    #[inline]
    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.positions.is_empty() || self.indices.len() < 3
    }

    /// Approximate CPU RAM bytes held by this geometry payload.
    #[inline]
    pub fn approx_bytes(&self) -> usize {
        self.positions.len() * (12 + 12 + 8)
            + self.indices.len() * 4
            + self.diffuse_path.as_ref().map_or(0, String::len)
            + 96
    }

    /// Recompute `bbox_min` and `bbox_max` from `positions`.
    pub fn recompute_bounds(&mut self) {
        if self.positions.is_empty() {
            self.bbox_min = [0.0; 3];
            self.bbox_max = [0.0; 3];
            return;
        }
        let mut mn = [f32::INFINITY; 3];
        let mut mx = [f32::NEG_INFINITY; 3];
        for p in &self.positions {
            for c in 0..3 {
                if p[c] < mn[c] {
                    mn[c] = p[c];
                }
                if p[c] > mx[c] {
                    mx[c] = p[c];
                }
            }
        }
        self.bbox_min = mn;
        self.bbox_max = mx;
    }
}

/// Parse a raw Bethesda World LOD NIF (`Terrain` or `Blocks`) into cleaned tile-local `LodMeshData`.
///
/// - Filters out untextured distant water sub-shapes on terrain NIFs so diffuse textures align cleanly.
/// - Strips Bethesda's trailing degenerate `(0, 0, 0)` triangle padding (often >50% of raw indices).
/// - Clamps deep `-14098` border skirt vertices to `min_surface_z - 512.0` to seal inter-LOD cracks
///   while preserving tight AABB bounds and `u16` quantization precision.
/// - Computes smooth upward-facing vertex normals for terrain LOD meshes (which omit normals in FNV)
///   while excluding vertical skirt triangles from surface normal accumulation.
pub fn parse_lod_nif(
    bytes: &[u8],
    key: LodTileKey,
    fallback_diffuse: Option<&str>,
) -> Result<LodMeshData> {
    let opts = NifLoadOptions {
        skip_gore_caps: false,
        ..Default::default()
    };
    let nif = parse_nif_with_skeleton(bytes, None, opts)?;
    if nif.meshes.is_empty() {
        return Err(FormatError::InvalidData(format!(
            "LOD NIF {:?} contained no meshes",
            key
        )));
    }

    // Choose the primary diffuse texture (the one covering the most valid triangles) so each
    // LOD tile stays a single GPU draw call. For terrain NIFs, skip untextured water quads.
    let mut best_tex: Option<String> = None;
    let mut best_tris = 0usize;
    let mut tex_counts: HashMap<Option<String>, usize> = HashMap::new();
    for m in &nif.meshes {
        let tex = m
            .diffuse_texture
            .as_deref()
            .map(normalize_vfs_path)
            .filter(|s| !s.is_empty());
        if key.kind == LodTileKind::Terrain && tex.is_none() && m.uvs.is_empty() {
            continue;
        }
        let valid_tris = count_valid_tris(&m.indices, m.positions.len());
        if valid_tris == 0 {
            continue;
        }
        let entry = tex_counts.entry(tex.clone()).or_insert(0);
        *entry += valid_tris;
        if *entry > best_tris || (*entry == best_tris && tex.is_some() && best_tex.is_none()) {
            best_tris = *entry;
            best_tex = tex;
        }
    }

    if best_tris == 0 {
        return Err(FormatError::InvalidData(format!(
            "LOD NIF {:?} contained no valid non-degenerate triangles",
            key
        )));
    }

    let chosen_diffuse = best_tex
        .clone()
        .or_else(|| fallback_diffuse.map(normalize_vfs_path));

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut stripped_degenerate_tris = 0usize;
    let mut any_input_normals = false;

    for m in &nif.meshes {
        let tex = m
            .diffuse_texture
            .as_deref()
            .map(normalize_vfs_path)
            .filter(|s| !s.is_empty());
        if key.kind == LodTileKind::Terrain && tex.is_none() && m.uvs.is_empty() {
            continue;
        }
        if tex != best_tex && !(tex.is_none() && key.kind == LodTileKind::Blocks && best_tex.is_none())
        {
            continue;
        }
        let base_vert = positions.len() as u32;
        let has_m_normals = m.normals.len() == m.positions.len()
            && m.normals
                .iter()
                .any(|n| n.x.abs() + n.y.abs() + n.z.abs() > 0.01);
        any_input_normals |= has_m_normals;

        let span = key.world_span().max(1.0);
        for (i, p) in m.positions.iter().enumerate() {
            if !p.x.is_finite() || !p.y.is_finite() || !p.z.is_finite() {
                positions.push([0.0, 0.0, 0.0]);
            } else {
                positions.push(p.to_array());
            }
            if has_m_normals {
                let n = m.normals[i];
                let len = (n.x * n.x + n.y * n.y + n.z * n.z).sqrt();
                if len.is_finite() && len > 1e-4 {
                    normals.push([n.x / len, n.y / len, n.z / len]);
                } else {
                    normals.push([0.0, 0.0, 1.0]);
                }
            } else {
                normals.push([0.0, 0.0, 1.0]);
            }
            if let Some(uv) = m.uvs.get(i) {
                if uv.x.is_finite() && uv.y.is_finite() {
                    uvs.push(uv.to_array());
                } else {
                    uvs.push([(p.x / span).clamp(0.0, 1.0), (1.0 - p.y / span).clamp(0.0, 1.0)]);
                }
            } else {
                uvs.push([(p.x / span).clamp(0.0, 1.0), (1.0 - p.y / span).clamp(0.0, 1.0)]);
            }
        }

        let nv = m.positions.len() as u32;
        for tri in m.indices.chunks_exact(3) {
            let (i0, i1, i2) = (tri[0], tri[1], tri[2]);
            if i0 >= nv || i1 >= nv || i2 >= nv || i0 == i1 || i1 == i2 || i0 == i2 {
                stripped_degenerate_tris += 1;
                continue;
            }
            indices.push(base_vert + i0);
            indices.push(base_vert + i1);
            indices.push(base_vert + i2);
        }
    }

    if positions.is_empty() || indices.len() < 3 {
        return Err(FormatError::InvalidData(format!(
            "LOD NIF {:?} empty after filtering",
            key
        )));
    }

    let (min_surface_z, max_surface_z) = if key.kind == LodTileKind::Terrain {
        let span = key.world_span();
        let (min_sz, max_sz, skirt_mask) = clamp_terrain_skirts(&mut positions, span);
        compute_smooth_terrain_normals(&positions, &indices, &skirt_mask, &mut normals);
        (min_sz, max_sz)
    } else {
        if !any_input_normals {
            compute_smooth_block_normals(&positions, &indices, &mut normals);
        }
        let mut mn = f32::INFINITY;
        let mut mx = f32::NEG_INFINITY;
        for p in &positions {
            mn = mn.min(p[2]);
            mx = mx.max(p[2]);
        }
        (mn, mx)
    };

    let mut out = LodMeshData {
        key,
        positions,
        normals,
        uvs,
        indices,
        diffuse_path: chosen_diffuse,
        bbox_min: [0.0; 3],
        bbox_max: [0.0; 3],
        min_surface_z,
        max_surface_z,
        stripped_degenerate_tris,
    };
    out.recompute_bounds();
    Ok(out)
}

/// Load and parse a cataloged LOD tile directly from a raw `Vfs`.
pub fn load_lod_tile_from_vfs(vfs: &Vfs, entry: &LodTileEntry) -> Result<LodMeshData> {
    let raw = vfs.read(&entry.mesh_path)?;
    parse_lod_nif(&raw, entry.key, entry.diffuse_path.as_deref())
}

fn count_valid_tris(indices: &[u32], vert_count: usize) -> usize {
    let nv = vert_count as u32;
    indices
        .chunks_exact(3)
        .filter(|t| t[0] < nv && t[1] < nv && t[2] < nv && t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
        .count()
}

/// Identify and clamp Bethesda's deep border skirt vertices (typically `z ≈ -14098.0` on tile edges)
/// to `min_surface_z - 512.0`. Returns `(min_surface_z, max_surface_z, is_skirt_vertex)`.
pub fn clamp_terrain_skirts(positions: &mut [[f32; 3]], tile_span: f32) -> (f32, f32, Vec<bool>) {
    let eps = 4.0f32;
    let is_border = |p: &[f32; 3]| -> bool {
        p[0] <= eps || p[0] >= tile_span - eps || p[1] <= eps || p[1] >= tile_span - eps
    };

    // Gather non-border heights first (or all > -10_000) to locate the real terrain surface band.
    let mut interior_zs: Vec<f32> = positions
        .iter()
        .filter(|p| !is_border(p) && p[2].is_finite() && p[2] > -12_000.0)
        .map(|p| p[2])
        .collect();
    if interior_zs.is_empty() {
        interior_zs = positions
            .iter()
            .filter(|p| p[2].is_finite() && p[2] > -12_000.0)
            .map(|p| p[2])
            .collect();
    }
    if interior_zs.is_empty() {
        let mut mn = f32::INFINITY;
        let mut mx = f32::NEG_INFINITY;
        for p in positions.iter() {
            mn = mn.min(p[2]);
            mx = mx.max(p[2]);
        }
        return (mn, mx, vec![false; positions.len()]);
    }
    interior_zs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let ref_low = interior_zs[interior_zs.len() / 20]; // 5th percentile
    let skirt_cutoff = (ref_low - 4_000.0).min(-9_500.0);

    let mut is_skirt = vec![false; positions.len()];
    let mut min_sz = f32::INFINITY;
    let mut max_sz = f32::NEG_INFINITY;
    for (i, p) in positions.iter().enumerate() {
        if is_border(p) && p[2] <= skirt_cutoff {
            is_skirt[i] = true;
        } else {
            min_sz = min_sz.min(p[2]);
            max_sz = max_sz.max(p[2]);
        }
    }
    if !min_sz.is_finite() {
        min_sz = interior_zs[0];
        max_sz = *interior_zs.last().unwrap_or(&min_sz);
    }
    let clamp_z = min_sz - 512.0;
    for (i, p) in positions.iter_mut().enumerate() {
        if is_skirt[i] && p[2] < clamp_z {
            p[2] = clamp_z;
        }
    }
    (min_sz, max_sz, is_skirt)
}

/// Compute smooth upward-oriented per-vertex normals for a terrain LOD tile, ignoring vertical skirt
/// triangles so tile boundaries never receive dark creases.
pub fn compute_smooth_terrain_normals(
    positions: &[[f32; 3]],
    indices: &[u32],
    skirt_mask: &[bool],
    out_normals: &mut Vec<[f32; 3]>,
) {
    let mut accum = vec![Vec3::ZERO; positions.len()];
    for tri in indices.chunks_exact(3) {
        let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if a >= positions.len() || b >= positions.len() || c >= positions.len() {
            continue;
        }
        if skirt_mask.get(a).copied().unwrap_or(false)
            || skirt_mask.get(b).copied().unwrap_or(false)
            || skirt_mask.get(c).copied().unwrap_or(false)
        {
            continue;
        }
        let p0 = Vec3::from_array(positions[a]);
        let p1 = Vec3::from_array(positions[b]);
        let p2 = Vec3::from_array(positions[c]);
        let mut fn_ = p1.sub(p0).cross(p2.sub(p0));
        // Terrain heightfield normals must point upward (+Z) regardless of strip winding.
        if fn_.z < 0.0 {
            fn_ = fn_.scale(-1.0);
        }
        // Area-weighted accumulation (skip ultra-steep degenerate slivers).
        if fn_.z > 1e-2 {
            accum[a] = accum[a].add(fn_);
            accum[b] = accum[b].add(fn_);
            accum[c] = accum[c].add(fn_);
        }
    }
    out_normals.resize(positions.len(), [0.0, 0.0, 1.0]);
    for (i, sum) in accum.into_iter().enumerate() {
        let len = (sum.x * sum.x + sum.y * sum.y + sum.z * sum.z).sqrt();
        if len.is_finite() && len > 1e-4 {
            out_normals[i] = [sum.x / len, sum.y / len, sum.z / len];
        } else {
            out_normals[i] = [0.0, 0.0, 1.0];
        }
    }
}

fn compute_smooth_block_normals(
    positions: &[[f32; 3]],
    indices: &[u32],
    out_normals: &mut Vec<[f32; 3]>,
) {
    let mut accum = vec![Vec3::ZERO; positions.len()];
    for tri in indices.chunks_exact(3) {
        let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if a >= positions.len() || b >= positions.len() || c >= positions.len() {
            continue;
        }
        let p0 = Vec3::from_array(positions[a]);
        let p1 = Vec3::from_array(positions[b]);
        let p2 = Vec3::from_array(positions[c]);
        let fn_ = p1.sub(p0).cross(p2.sub(p0));
        accum[a] = accum[a].add(fn_);
        accum[b] = accum[b].add(fn_);
        accum[c] = accum[c].add(fn_);
    }
    out_normals.resize(positions.len(), [0.0, 0.0, 1.0]);
    for (i, sum) in accum.into_iter().enumerate() {
        let len = (sum.x * sum.x + sum.y * sum.y + sum.z * sum.z).sqrt();
        if len.is_finite() && len > 1e-4 {
            out_normals[i] = [sum.x / len, sum.y / len, sum.z / len];
        } else {
            out_normals[i] = [0.0, 0.0, 1.0];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dlodsettings_valid_and_rejects_short() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&32u32.to_le_bytes());
        raw.extend_from_slice(&128u32.to_le_bytes());
        raw.extend_from_slice(&(-64i16).to_le_bytes());
        raw.extend_from_slice(&(-64i16).to_le_bytes());
        raw.extend_from_slice(&63i16.to_le_bytes());
        raw.extend_from_slice(&63i16.to_le_bytes());
        raw.extend_from_slice(&4u32.to_le_bytes());

        let s = parse_dlodsettings(&raw).expect("valid dlodsettings");
        assert_eq!(s.min_level, 4);
        assert_eq!(s.max_level, 32);
        assert_eq!(s.stride, 128);
        assert_eq!((s.sw_x, s.sw_y, s.ne_x, s.ne_y), (-64, -64, 63, 63));
        assert_eq!(s.width_cells(), 128);
        assert_eq!(s.height_cells(), 128);
        assert!(s.contains_cell(-17, 0));
        assert!(s.contains_cell(-64, 63));
        assert!(!s.contains_cell(64, 0));

        assert!(parse_dlodsettings(&raw[..16]).is_err());
    }

    #[test]
    fn parse_lod_nif_filename_handles_negative_and_skips_high() {
        assert_eq!(
            parse_lod_nif_filename("wastelandnv", "wastelandnv.level32.x-32.y0.nif"),
            Some((32, -32, 0))
        );
        assert_eq!(
            parse_lod_nif_filename("wastelandnv", "WastelandNV.Level4.X-20.Y-4.NIF"),
            Some((4, -20, -4))
        );
        assert_eq!(
            parse_lod_nif_filename("wastelandnv", "wastelandnv.level4.high.x4.y16.nif"),
            None
        );
        assert_eq!(
            parse_lod_nif_filename("wastelandnv", "otherworld.level4.x0.y0.nif"),
            None
        );
    }

    #[test]
    fn skirt_clamping_and_smooth_normals_ignore_skirt_triangles() {
        let mut pts = vec![
            [0.0, 0.0, 8000.0],
            [8192.0, 0.0, 8000.0],
            [8192.0, 8192.0, 8000.0],
            [0.0, 8192.0, 8000.0],
            [4096.0, 4096.0, 8000.0],
            [0.0, 0.0, -14098.0], // border skirt vertex
        ];
        let (min_z, max_z, mask) = clamp_terrain_skirts(&mut pts, 16384.0);
        assert!((min_z - 8000.0).abs() < 1e-3);
        assert!((max_z - 8000.0).abs() < 1e-3);
        assert!(mask[5]);
        assert!(!mask[0]);
        assert!((pts[5][2] - (8000.0 - 512.0)).abs() < 1e-3);

        let indices = vec![0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4, 0, 5, 1];
        let mut normals = Vec::new();
        compute_smooth_terrain_normals(&pts, &indices, &mask, &mut normals);
        // Vertex 0 must stay straight up (+Z) despite adjacent vertical skirt triangle (0, 5, 1).
        assert!(normals[0][2] > 0.999, "got {:?}", normals[0]);
        assert!(normals[4][2] > 0.999, "got {:?}", normals[4]);
    }

    #[test]
    fn real_fnv_wastelandnv_lod_discovery_and_nif_parsing() {
        let data_dir = std::path::Path::new(
            "/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data",
        );
        if !data_dir.is_dir() {
            return;
        }
        let vfs = Vfs::open(data_dir).expect("open VFS");
        let cat = WorldLodCatalog::discover_from_vfs(&vfs, "WastelandNV");
        let s = cat.settings.expect("wastelandnv.dlodsettings");
        assert_eq!((s.min_level, s.max_level, s.stride), (4, 32, 128));
        assert_eq!((s.sw_x, s.sw_y, s.ne_x, s.ne_y), (-64, -64, 63, 63));
        assert_eq!(cat.count_terrain(32), 16);
        assert_eq!(cat.count_terrain(16), 64);
        assert_eq!(cat.count_terrain(8), 256);
        assert_eq!(cat.count_terrain(4), 1024);
        assert!(cat.count_blocks(4) >= 280);
        assert!(cat.buildings_diffuse.is_some());

        for key in [
            LodTileKey::new(LodTileKind::Terrain, 32, -32, 0),
            LodTileKey::new(LodTileKind::Terrain, 16, -32, 0),
            LodTileKey::new(LodTileKind::Terrain, 8, -24, 0),
            LodTileKey::new(LodTileKind::Terrain, 4, -20, 0),
            LodTileKey::new(LodTileKind::Blocks, 4, -20, 0),
        ] {
            let entry = cat.tiles.get(&key).expect("tile present");
            let mesh = load_lod_tile_from_vfs(&vfs, entry).expect("parse LOD NIF");
            assert!(mesh.triangle_count() > 100, "{key:?} tris={}", mesh.triangle_count());
            assert!(mesh.diffuse_path.is_some(), "{key:?} diffuse");
            if key == LodTileKey::new(LodTileKind::Terrain, 4, -20, 0) {
                assert!(
                    mesh.triangle_count() > 1000 && mesh.triangle_count() < 2500,
                    "expected ~1634 non-degenerate tris after stripping 3689-tri NIF padding, got {}",
                    mesh.triangle_count()
                );
                assert!(
                    mesh.min_surface_z > 6000.0 && mesh.max_surface_z < 15000.0,
                    "Goodsprings tile Z sanity: {}..{}",
                    mesh.min_surface_z,
                    mesh.max_surface_z
                );
                assert!(mesh.bbox_min[2] >= mesh.min_surface_z - 520.0);
                // All terrain normals must point upward (+Z)
                assert!(mesh.normals.iter().all(|n| n[2] >= 0.0));
            }
        }
    }
}
