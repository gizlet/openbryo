//! Interior and exterior cell scene loader, NIF instancing, and static spatial batching.

use std::collections::{HashMap, HashSet};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{CellLighting, EsmIndex, PlacedRef};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::nif::{parse_nif, NifAlphaMode, NifFile};
use openbryo_formats::{FormatError, Result};

use crate::terrain::{build_land_batches, TerrainHeightMap, CELL_SIZE};
use crate::{AlphaMode, MeshBatch, Vertex};

const BATCH_CHUNK_SIZE: f32 = 2048.0;

#[derive(Clone, Copy, Debug)]
pub struct CameraSpawn {
    pub pos: Vec3,
    /// Degrees clockwise from North (+Y) toward East (+X).
    pub yaw_deg: f32,
    /// Degrees up (+Z) / down (-Z).
    pub pitch_deg: f32,
}

#[derive(Clone, Debug, Default)]
pub struct SceneStats {
    pub cells_loaded: usize,
    pub terrain_cells: usize,
    pub refrs_total: usize,
    pub refrs_rendered: usize,
    pub persistent_refrs: usize,
    pub nifs_cached: usize,
    pub nifs_missing_or_failed: usize,
    pub draw_calls: usize,
    pub total_vertices: usize,
    pub total_triangles: usize,
    pub unique_textures: usize,
    pub untextured_batches: usize,
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub name: String,
    pub is_interior: bool,
    pub sun_dir: Vec3,
    pub sun_color: [f32; 3],
    pub ambient_color: [f32; 3],
    pub sky_color: [f32; 3],
    pub ground_color: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog_near: f32,
    pub fog_far: f32,
    pub batches: Vec<MeshBatch>,
    pub default_camera: CameraSpawn,
    pub stats: SceneStats,
}

#[derive(Clone, Debug)]
pub enum CellTarget {
    Name(String),
    Grid(i32, i32),
}

impl CellTarget {
    pub fn parse(spec: &str) -> Self {
        if let Some((a, b)) = spec.split_once(',') {
            if let (Ok(gx), Ok(gy)) = (a.trim().parse::<i32>(), b.trim().parse::<i32>()) {
                return Self::Grid(gx, gy);
            }
        }
        Self::Name(spec.trim().to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BatchKey {
    chunk_x: i32,
    chunk_y: i32,
    texture: Option<String>,
    alpha_mode: AlphaMode,
    double_sided: bool,
}

struct BatchBuilder {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    aabb: Aabb,
}

impl BatchBuilder {
    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
            aabb: Aabb::EMPTY,
        }
    }
}

/// Build a renderable static `Scene` from an indexed ESM and VFS.
pub fn load_scene(
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
) -> Result<Scene> {
    match target {
        CellTarget::Name(name) => {
            if let Some(cell) = esm.find_interior_cell(name) {
                return load_interior_scene(vfs, esm, cell);
            }
            if let Some((world, cell)) = esm.find_exterior_cell_by_edid(world_edid, name) {
                let (cx, cy) = cell.grid.ok_or_else(|| {
                    FormatError::InvalidData(format!("exterior cell '{name}' has no XCLC grid"))
                })?;
                return load_exterior_scene(vfs, esm, world.edid.as_str(), cx, cy, &cell.edid, radius);
            }
            Err(FormatError::NotFound(format!(
                "cell '{name}' not found in interiors or worldspace '{world_edid}'"
            )))
        }
        CellTarget::Grid(cx, cy) => {
            let (world, cell) = esm
                .find_exterior_cell_by_grid(world_edid, *cx, *cy)
                .ok_or_else(|| {
                    FormatError::NotFound(format!(
                        "exterior cell ({cx}, {cy}) not found in worldspace '{world_edid}'"
                    ))
                })?;
            let label = if cell.edid.is_empty() {
                format!("{}({cx},{cy})", world.edid)
            } else {
                cell.edid.clone()
            };
            load_exterior_scene(vfs, esm, world.edid.as_str(), *cx, *cy, &label, radius)
        }
    }
}

fn load_interior_scene(
    vfs: &Vfs,
    esm: &EsmIndex,
    cell: &openbryo_formats::esm::CellMeta,
) -> Result<Scene> {
    let contents = match cell.child_grup {
        Some(span) => esm.load_cell_contents(span)?,
        None => Default::default(),
    };

    let mut stats = SceneStats {
        cells_loaded: 1,
        refrs_total: contents.refrs.len(),
        ..Default::default()
    };

    let mut nif_cache: HashMap<String, Option<NifFile>> = HashMap::new();
    let mut builders: HashMap<BatchKey, BatchBuilder> = HashMap::new();
    let mut world_aabb = Aabb::EMPTY;
    let mut coc_spawn: Option<CameraSpawn> = None;

    for refr in &contents.refrs {
        if coc_spawn.is_none() {
            if let Some(cam) = try_marker_spawn(esm, refr) {
                coc_spawn = Some(cam);
            }
        }
        if emit_refr(
            vfs,
            esm,
            refr,
            false,
            &mut nif_cache,
            &mut builders,
            &mut world_aabb,
            &mut stats,
        ) {
            stats.refrs_rendered += 1;
        }
    }

    let batches = finalize_batches(builders, Vec::new());
    finalize_stats(&batches, &nif_cache, &mut stats);

    let default_camera = coc_spawn.unwrap_or_else(|| {
        let c = if world_aabb.is_valid() {
            world_aabb.center()
        } else {
            Vec3::ZERO
        };
        let z = if world_aabb.is_valid() {
            world_aabb.min.z + 120.0
        } else {
            100.0
        };
        CameraSpawn {
            pos: Vec3::new(c.x, c.y - 250.0, z),
            yaw_deg: 0.0,
            pitch_deg: -5.0,
        }
    });

    let lighting = cell.lighting.unwrap_or_else(CellLighting::default);
    // Interiors in FNV rely heavily on point lights; without dynamic point lights in M1,
    // blend XCLL with a warm legible baseline so furniture and walls read clearly.
    let ambient = [
        (lighting.ambient[0] * 0.65 + 0.46).min(0.92),
        (lighting.ambient[1] * 0.65 + 0.42).min(0.88),
        (lighting.ambient[2] * 0.65 + 0.36).min(0.82),
    ];
    let sun = [
        (lighting.directional[0] * 0.55 + 0.65).min(1.05),
        (lighting.directional[1] * 0.55 + 0.58).min(0.98),
        (lighting.directional[2] * 0.55 + 0.48).min(0.90),
    ];
    let fog_far = if lighting.fog_far > 400.0 {
        lighting.fog_far.max(3500.0)
    } else {
        5000.0
    };

    Ok(Scene {
        name: cell.edid.clone(),
        is_interior: true,
        sun_dir: Vec3::new(0.35, 0.25, 0.90).normalize_or_z(),
        sun_color: sun,
        ambient_color: ambient,
        sky_color: [0.95, 0.88, 0.76],
        ground_color: [0.42, 0.36, 0.30],
        fog_color: [
            (lighting.fog_color[0] * 0.5 + 0.08).min(0.35),
            (lighting.fog_color[1] * 0.5 + 0.07).min(0.32),
            (lighting.fog_color[2] * 0.5 + 0.06).min(0.28),
        ],
        fog_near: lighting.fog_near.max(600.0).min(fog_far * 0.5),
        fog_far,
        batches,
        default_camera,
        stats,
    })
}

fn load_exterior_scene(
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    cx: i32,
    cy: i32,
    label: &str,
    radius: i32,
) -> Result<Scene> {
    let world = esm
        .find_world(world_edid)
        .ok_or_else(|| FormatError::NotFound(format!("worldspace '{world_edid}' not found")))?;

    let r = radius.clamp(0, 4);
    let min_gx = cx - r;
    let max_gx = cx + r;
    let min_gy = cy - r;
    let max_gy = cy + r;

    let min_x = min_gx as f32 * CELL_SIZE;
    let max_x = (max_gx + 1) as f32 * CELL_SIZE;
    let min_y = min_gy as f32 * CELL_SIZE;
    let max_y = (max_gy + 1) as f32 * CELL_SIZE;

    let mut stats = SceneStats::default();
    let mut height_map = TerrainHeightMap::default();
    let mut terrain_batches = Vec::new();
    let mut all_refrs: Vec<PlacedRef> = Vec::new();
    let mut seen_form_ids: HashSet<u32> = HashSet::new();

    for gy in min_gy..=max_gy {
        for gx in min_gx..=max_gx {
            let Some(&idx) = world.grid_index.get(&(gx, gy)) else {
                continue;
            };
            let cell = &world.cells[idx];
            stats.cells_loaded += 1;
            let Some(span) = cell.child_grup else {
                continue;
            };
            let contents = esm.load_cell_contents(span)?;
            if let Some(land) = contents.land.as_ref() {
                let lb = build_land_batches(esm, gx, gy, land, &mut height_map);
                if !lb.is_empty() {
                    stats.terrain_cells += 1;
                    terrain_batches.extend(lb);
                }
            }
            for refr in contents.refrs {
                if seen_form_ids.insert(refr.form_id) {
                    all_refrs.push(refr);
                }
            }
        }
    }

    // Include worldspace persistent REFRs whose (x, y) falls inside the loaded cell bounds.
    let persistent = esm.load_persistent_refrs_in_bounds(world, min_x, max_x, min_y, max_y)?;
    for refr in persistent {
        if seen_form_ids.insert(refr.form_id) {
            stats.persistent_refrs += 1;
            all_refrs.push(refr);
        }
    }

    stats.refrs_total = all_refrs.len();

    let mut nif_cache: HashMap<String, Option<NifFile>> = HashMap::new();
    let mut builders: HashMap<BatchKey, BatchBuilder> = HashMap::new();
    let mut world_aabb = Aabb::EMPTY;

    // Track center-cell architecture / buildings for smart camera framing.
    let center_min_x = cx as f32 * CELL_SIZE;
    let center_max_x = (cx + 1) as f32 * CELL_SIZE;
    let center_min_y = cy as f32 * CELL_SIZE;
    let center_max_y = (cy + 1) as f32 * CELL_SIZE;
    let mut building_pts: Vec<Vec3> = Vec::new();
    let mut center_pts: Vec<Vec3> = Vec::new();

    for refr in &all_refrs {
        let rendered = emit_refr(
            vfs,
            esm,
            refr,
            true,
            &mut nif_cache,
            &mut builders,
            &mut world_aabb,
            &mut stats,
        );
        if rendered {
            stats.refrs_rendered += 1;
            let p = Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]);
            if p.x >= center_min_x && p.x <= center_max_x && p.y >= center_min_y && p.y <= center_max_y {
                center_pts.push(p);
                if let Some(base) = esm.base_objects.get(&refr.base_id) {
                    if let Some(model) = base.model.as_deref() {
                        if model.contains("architecture\\") || model.contains("\\house") || model.contains("\\saloon") {
                            building_pts.push(p);
                        }
                    }
                }
            }
        }
    }

    let batches = finalize_batches(builders, terrain_batches);
    finalize_stats(&batches, &nif_cache, &mut stats);

    let default_camera = compute_exterior_spawn(
        cx,
        cy,
        &building_pts,
        &center_pts,
        &height_map,
    );

    Ok(Scene {
        name: format!("{label} ({cx},{cy})"),
        is_interior: false,
        sun_dir: Vec3::new(0.42, -0.52, 0.74).normalize_or_z(),
        sun_color: [1.05, 0.96, 0.82],
        ambient_color: [0.50, 0.47, 0.44],
        sky_color: [0.68, 0.80, 0.95],
        ground_color: [0.58, 0.45, 0.33],
        fog_color: [0.80, 0.72, 0.60],
        fog_near: 4500.0,
        fog_far: 16500.0,
        batches,
        default_camera,
        stats,
    })
}

fn compute_exterior_spawn(
    cx: i32,
    cy: i32,
    building_pts: &[Vec3],
    center_pts: &[Vec3],
    height_map: &TerrainHeightMap,
) -> CameraSpawn {
    let focus_set = if !building_pts.is_empty() {
        building_pts
    } else {
        center_pts
    };

    let (tx, ty, tz) = if !focus_set.is_empty() {
        let mut sx = 0.0f64;
        let mut sy = 0.0f64;
        let mut sz = 0.0f64;
        for p in focus_set {
            sx += p.x as f64;
            sy += p.y as f64;
            sz += p.z as f64;
        }
        let n = focus_set.len() as f64;
        let x = (sx / n) as f32;
        let y = (sy / n) as f32;
        let ground = height_map.sample(x, y).unwrap_or((sz / n) as f32);
        (x, y, ground)
    } else {
        let x = (cx as f32 + 0.5) * CELL_SIZE;
        let y = (cy as f32 + 0.5) * CELL_SIZE;
        let ground = height_map.sample(x, y).unwrap_or(0.0);
        (x, y, ground)
    };

    // Place camera on an elevated south-west vantage point overlooking the town center.
    let cam_x = tx - 1400.0;
    let cam_y = ty - 1650.0;
    let cam_ground = height_map.sample(cam_x, cam_y).unwrap_or(tz);
    let cam_z = cam_ground.max(tz) + 460.0;
    let target = Vec3::new(tx, ty, tz + 140.0);
    let eye = Vec3::new(cam_x, cam_y, cam_z);
    let dir = target.sub(eye).normalize_or_z();
    let yaw_deg = dir.x.atan2(dir.y).to_degrees();
    let pitch_deg = dir.z.clamp(-0.99, 0.99).asin().to_degrees();

    CameraSpawn {
        pos: eye,
        yaw_deg,
        pitch_deg,
    }
}

fn try_marker_spawn(esm: &EsmIndex, refr: &PlacedRef) -> Option<CameraSpawn> {
    let is_coc = refr.base_id == 0x0000_0032
        || esm
            .base_objects
            .get(&refr.base_id)
            .map(|b| b.edid.eq_ignore_ascii_case("COCMarkerHeading"))
            .unwrap_or(false);
    if !is_coc {
        return None;
    }
    Some(CameraSpawn {
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2] + 108.0),
        yaw_deg: refr.rot[2].to_degrees(),
        pitch_deg: -6.0,
    })
}

#[allow(clippy::too_many_arguments)]
fn emit_refr(
    vfs: &Vfs,
    esm: &EsmIndex,
    refr: &PlacedRef,
    spatial_chunking: bool,
    nif_cache: &mut HashMap<String, Option<NifFile>>,
    builders: &mut HashMap<BatchKey, BatchBuilder>,
    world_aabb: &mut Aabb,
    stats: &mut SceneStats,
) -> bool {
    if refr.is_map_marker {
        return false;
    }
    let Some(base) = esm.base_objects.get(&refr.base_id) else {
        return false;
    };
    let Some(model_path) = base.model.as_deref() else {
        return false;
    };
    if !model_path.ends_with(".nif") || is_marker_model_path(model_path) {
        return false;
    }

    if !nif_cache.contains_key(model_path) {
        let parsed = match vfs.read(model_path).and_then(|bytes| parse_nif(&bytes)) {
            Ok(nif) => Some(nif),
            Err(_) => {
                stats.nifs_missing_or_failed += 1;
                None
            }
        };
        nif_cache.insert(model_path.to_string(), parsed);
    }

    let Some(Some(nif)) = nif_cache.get(model_path) else {
        return false;
    };
    if nif.meshes.is_empty() {
        return false;
    }

    let xform = Transform {
        translation: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        rotation: Mat3::from_refr_euler(refr.rot[0], refr.rot[1], refr.rot[2]),
        scale: refr.scale,
    };

    let (chunk_x, chunk_y) = if spatial_chunking {
        (
            (refr.pos[0] / BATCH_CHUNK_SIZE).floor() as i32,
            (refr.pos[1] / BATCH_CHUNK_SIZE).floor() as i32,
        )
    } else {
        (0, 0)
    };

    let mut emitted_any = false;
    for (mesh_idx, mesh) in nif.meshes.iter().enumerate() {
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        // Apply ESM MODS alternate texture override if present.
        let mut tex_path = mesh.diffuse_texture.clone();
        if !base.alt_textures.is_empty() {
            if let Some(alt) = base.alt_textures.iter().find(|a| {
                (!mesh.node_name.is_empty() && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
                    || (a.index_3d >= 0 && a.index_3d as usize == mesh_idx)
            }) {
                if let Some(resolved) = esm.resolve_txst_diffuse(alt.txst_id) {
                    tex_path = Some(resolved);
                }
            }
        }

        let alpha_mode = match mesh.alpha_mode {
            NifAlphaMode::Opaque => AlphaMode::Opaque,
            NifAlphaMode::AlphaTest(t) => AlphaMode::AlphaTest(t),
            NifAlphaMode::AlphaBlend => AlphaMode::AlphaBlend,
        };

        let key = BatchKey {
            chunk_x,
            chunk_y,
            texture: tex_path,
            alpha_mode,
            double_sided: mesh.double_sided,
        };

        let builder = builders.entry(key).or_insert_with(BatchBuilder::new);
        let base_vert = builder.vertices.len() as u32;
        builder.vertices.reserve(mesh.positions.len());
        for i in 0..mesh.positions.len() {
            let wp = xform.transform_point(mesh.positions[i]);
            let wn = xform.transform_normal(mesh.normals[i]);
            builder.aabb.expand(wp);
            world_aabb.expand(wp);
            builder.vertices.push(Vertex {
                pos: wp.to_array(),
                normal: wn.to_array(),
                uv: mesh.uvs[i].to_array(),
                color: mesh.colors[i],
            });
        }
        builder.indices.reserve(mesh.indices.len());
        for &idx in &mesh.indices {
            builder.indices.push(base_vert + idx);
        }
        emitted_any = true;
    }

    emitted_any
}

fn finalize_batches(
    builders: HashMap<BatchKey, BatchBuilder>,
    mut terrain_batches: Vec<MeshBatch>,
) -> Vec<MeshBatch> {
    let mut batches = Vec::with_capacity(builders.len() + terrain_batches.len());
    batches.append(&mut terrain_batches);
    for (key, b) in builders {
        if b.indices.is_empty() {
            continue;
        }
        batches.push(MeshBatch {
            vertices: b.vertices,
            indices: b.indices,
            texture_path: key.texture,
            alpha_mode: key.alpha_mode,
            double_sided: key.double_sided,
            layer: 0,
            aabb: b.aabb,
        });
    }
    // Sort deterministically: Opaque -> TerrainSplat (by layer) -> AlphaTest -> AlphaBlend.
    batches.sort_by(|a, b| {
        let rank = |m: AlphaMode| match m {
            AlphaMode::Opaque => 0u8,
            AlphaMode::TerrainSplat => 1,
            AlphaMode::AlphaTest(_) => 2,
            AlphaMode::AlphaBlend => 3,
        };
        rank(a.alpha_mode)
            .cmp(&rank(b.alpha_mode))
            .then_with(|| a.layer.cmp(&b.layer))
            .then_with(|| a.texture_path.cmp(&b.texture_path))
    });
    batches
}

fn finalize_stats(
    batches: &[MeshBatch],
    nif_cache: &HashMap<String, Option<NifFile>>,
    stats: &mut SceneStats,
) {
    let mut unique_tex = HashSet::new();
    stats.nifs_cached = nif_cache.values().filter(|v| v.is_some()).count();
    stats.draw_calls = batches.len();
    for b in batches {
        stats.total_vertices += b.vertices.len();
        stats.total_triangles += b.indices.len() / 3;
        match &b.texture_path {
            Some(p) => {
                unique_tex.insert(p.as_str());
            }
            None => stats.untextured_batches += 1,
        }
    }
    stats.unique_textures = unique_tex.len();
}

fn is_marker_model_path(model_path: &str) -> bool {
    model_path.contains("\\marker")
        || model_path.contains("editormarker")
        || model_path.starts_with("meshes\\markers\\")
        || model_path.contains("\\collisionmarker")
}
