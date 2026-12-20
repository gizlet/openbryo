//! Aggressive static re-batching, vertex welding, and UV/silhouette-preserving QEM half-edge
//! decimation for exterior cell LOD optimization.

use std::collections::{HashMap, HashSet};

use game_kit_pack::meshopt::{
    decimate_qem, weld_vertices, weld_vertices_smooth, MeshVertex, QemConfig, SmoothWeldConfig,
    WeldConfig,
};
use openbryo_formats::math::{Aabb, Vec3};
use openbryo_world::scene::Scene;
use openbryo_world::{AlphaMode, MaterialKey, MeshBatch, Vertex};

/// Spatial bucket size for terrain base & splat layers (2×2 cells).
pub(crate) const TERRAIN_BUCKET_SIZE: f32 = 8192.0;
/// Spatial bucket size for large architecture, rocks, and unlimited-draw-distance batches (1 cell).
pub(crate) const LARGE_BUCKET_SIZE: f32 = 4096.0;
/// Spatial bucket size for distance-culled exterior props/clutter and transparent batches.
pub(crate) const PROP_BUCKET_SIZE: f32 = 2048.0;
/// Unified draw-distance cap when merging small & medium exterior props within a 2048u bucket.
pub(crate) const UNIFIED_PROP_DRAW_DIST: f32 = 2600.0;

#[derive(Clone, Copy, Debug)]
pub struct OptimizeConfig {
    /// Target triangle ratio for dense exterior static batches (e.g. `0.65` keeps ~65% tris;
    /// `1.0` disables decimation while still running vertex welding & aggressive re-batching).
    pub lod_ratio: f32,
}

impl Default for OptimizeConfig {
    fn default() -> Self {
        Self { lod_ratio: 0.65 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OptimizeStats {
    pub draw_calls_before: usize,
    pub draw_calls_after: usize,
    pub triangles_before: usize,
    pub triangles_after: usize,
    pub vertices_before: usize,
    pub vertices_after: usize,
}

/// Optimize a `Scene` in place:
/// - Re-batch static geometry into larger spatial buckets (`4096u` architecture/terrain, `2048u` props)
/// - Weld duplicate vertices on all static batches
/// - Apply safe UV- & silhouette-preserving QEM decimation ONLY to exterior non-terrain static
///   `Opaque` batches (foliage/plant/fence `AlphaTest` cutouts, interiors, terrain heightfields,
///   actors, doors, and world items remain crisp and untouched!)
pub fn optimize_scene(scene: &mut Scene, cfg: OptimizeConfig) -> OptimizeStats {
    let before_dc = scene.stats.draw_calls;
    let before_tris = scene.stats.total_triangles;
    let before_verts = scene.stats.total_vertices;

    // 1. Aggressive static re-batching (merges across larger buckets; preserves pass/layer ordering)
    let orig_batches = std::mem::take(&mut scene.batches);
    let mut rebatched = rebatch_static(orig_batches, scene.is_interior);

    // 2. Parallel vertex welding + exterior QEM LOD simplification
    let is_interior = scene.is_interior;
    let lod_ratio = cfg.lod_ratio.clamp(0.15, 1.0);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 8))
        .unwrap_or(4)
        .min(rebatched.len().max(1));

    if workers <= 1 || rebatched.len() < 4 {
        for b in &mut rebatched {
            optimize_batch(b, is_interior, lod_ratio);
        }
    } else {
        let chunk_size = rebatched.len().div_ceil(workers);
        std::thread::scope(|s| {
            for chunk in rebatched.chunks_mut(chunk_size) {
                s.spawn(move || {
                    for b in chunk {
                        optimize_batch(b, is_interior, lod_ratio);
                    }
                });
            }
        });
    }

    rebatched.retain(|b| !b.indices.is_empty() && !b.vertices.is_empty());
    scene.batches = rebatched;

    // 3. Recompute SceneStats accurately
    let mut unique_tex: HashSet<&str> = HashSet::new();
    let mut total_verts = 0usize;
    let mut total_tris = 0usize;
    let mut untextured = 0usize;
    for b in &scene.batches {
        total_verts += b.vertices.len();
        total_tris += b.indices.len() / 3;
        match b.texture_path.as_deref() {
            Some(p) => {
                unique_tex.insert(p);
            }
            None => untextured += 1,
        }
    }
    for a in &scene.actors {
        total_tris += a.triangle_count;
        for b in &a.batches {
            total_verts += b.vertices.len();
            if let Some(p) = b.texture_path.as_deref() {
                unique_tex.insert(p);
            }
        }
    }
    for it in &scene.world_items {
        for b in &it.batches {
            total_verts += b.vertices.len();
            total_tris += b.indices.len() / 3;
            if let Some(p) = b.texture_path.as_deref() {
                unique_tex.insert(p);
            }
        }
    }
    scene.stats.draw_calls = scene.batches.len()
        + scene.actors.iter().map(|a| a.batches.len()).sum::<usize>()
        + scene.world_items.iter().map(|i| i.batches.len()).sum::<usize>();
    scene.stats.total_vertices = total_verts;
    scene.stats.total_triangles = total_tris;
    scene.stats.unique_textures = unique_tex.len();
    scene.stats.untextured_batches = untextured;

    OptimizeStats {
        draw_calls_before: before_dc,
        draw_calls_after: scene.stats.draw_calls,
        triangles_before: before_tris,
        triangles_after: scene.stats.total_triangles,
        vertices_before: before_verts,
        vertices_after: scene.stats.total_vertices,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RebatchKey {
    pub(crate) bucket_x: i32,
    pub(crate) bucket_y: i32,
    pub(crate) is_prop_tier: bool,
    pub(crate) texture: Option<String>,
    pub(crate) alpha_mode: AlphaMode,
    pub(crate) double_sided: bool,
    pub(crate) unlit: bool,
    pub(crate) layer: i16,
    pub(crate) material_key: MaterialKey,
}

#[inline]
pub(crate) fn compute_rebatch_bucket(
    center: Vec3,
    is_interior: bool,
    is_prop_tier: bool,
    alpha_mode: AlphaMode,
    layer: i16,
) -> (i32, i32) {
    if is_interior {
        (0, 0)
    } else {
        let bucket_sz = if is_prop_tier
            || matches!(alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive)
        {
            PROP_BUCKET_SIZE
        } else if layer == -1 || matches!(alpha_mode, AlphaMode::TerrainSplat) {
            TERRAIN_BUCKET_SIZE
        } else {
            LARGE_BUCKET_SIZE
        };
        (
            (center.x / bucket_sz).floor() as i32,
            (center.y / bucket_sz).floor() as i32,
        )
    }
}

/// A stable draw sort can tie even on layer, texture and both XY minima.
/// Keep the original first occurrence for those ties in both pack and load.
/// HashMap iteration order would otherwise change the serialized OBCELL.
pub(crate) struct RebatchGroups {
    slots: HashMap<RebatchKey, usize>,
    batches: Vec<MeshBatch>,
}

impl RebatchGroups {
    pub(crate) fn new(capacity: usize) -> Self {
        Self { slots: HashMap::with_capacity(capacity), batches: Vec::with_capacity(capacity) }
    }

    pub(crate) fn get_or_insert_with(&mut self, key: RebatchKey, build: impl FnOnce() -> MeshBatch) -> &mut MeshBatch {
        let idx = *self.slots.entry(key).or_insert_with(|| {
            self.batches.push(build());
            self.batches.len() - 1
        });
        &mut self.batches[idx]
    }

    pub(crate) fn merge(&mut self, key: RebatchKey, batch: MeshBatch) {
        if let Some(&idx) = self.slots.get(&key) {
            let dst = &mut self.batches[idx];
            let base = dst.vertices.len() as u32;
            dst.vertices.extend_from_slice(&batch.vertices);
            dst.indices.extend(batch.indices.iter().map(|i| base + i));
            dst.aabb.merge(batch.aabb);
        } else {
            self.slots.insert(key, self.batches.len());
            self.batches.push(batch);
        }
    }

    pub(crate) fn finish(mut self) -> Vec<MeshBatch> {
        sort_rebatched(&mut self.batches);
        self.batches
    }
}

fn sort_rebatched(out: &mut [MeshBatch]) {
    out.sort_by(|a, b| {
        let rank = |m: AlphaMode| match m {
            AlphaMode::Opaque => 0u8,
            AlphaMode::TerrainSplat => 1,
            AlphaMode::AlphaTest(_) => 2,
            AlphaMode::AlphaBlend => 3,
            AlphaMode::Additive => 4,
        };
        rank(a.alpha_mode)
            .cmp(&rank(b.alpha_mode))
            .then_with(|| a.layer.cmp(&b.layer))
            .then_with(|| a.texture_path.cmp(&b.texture_path))
            .then_with(|| a.aabb.min.x.total_cmp(&b.aabb.min.x))
            .then_with(|| a.aabb.min.y.total_cmp(&b.aabb.min.y))
    });
}

fn rebatch_static(batches: Vec<MeshBatch>, is_interior: bool) -> Vec<MeshBatch> {
    let mut groups = RebatchGroups::new(batches.len());

    for mut b in batches {
        if b.indices.is_empty() || b.vertices.is_empty() {
            continue;
        }
        let is_prop_tier = !is_interior && b.max_draw_dist > 0.0;
        if is_prop_tier {
            b.max_draw_dist = UNIFIED_PROP_DRAW_DIST;
        }
        let (bx, by) =
            compute_rebatch_bucket(b.aabb.center(), is_interior, is_prop_tier, b.alpha_mode, b.layer);
        let key = RebatchKey {
            bucket_x: bx,
            bucket_y: by,
            is_prop_tier,
            texture: b.texture_path.clone(),
            alpha_mode: b.alpha_mode,
            double_sided: b.double_sided,
            unlit: b.unlit,
            layer: b.layer,
            material_key: b.material.key(),
        };

        groups.merge(key, b);
    }
    groups.finish()
}

/// Optimize a single NIF-local static mesh batch before inserting it into `statics.obstm`.
///
/// - `lod_bucket == 0`: interior / un-decimated (exact duplicate vertex weld only).
/// - `lod_bucket == 1`: exterior large architecture/rocks (smooth weld + foliage-safe QEM).
/// - `lod_bucket >= 2`: exterior distance-culled props/clutter (smooth weld + tighter QEM).
///
/// `local_diag` bounds the local-space QEM RMS error proportionally for small props so upscaled
/// instances never collapse flat while preserving full simplification on large cliffs/buildings.
pub fn optimize_local_static_batch(
    batch: &mut MeshBatch,
    lod_bucket: u8,
    lod_ratio: f32,
    local_diag: f32,
) {
    let lod_ratio = lod_ratio.clamp(0.15, 1.0);
    let can_decimate = lod_bucket > 0
        && lod_ratio < 0.995
        && batch.layer == 0
        && matches!(batch.alpha_mode, AlphaMode::Opaque);

    if can_decimate {
        weld_batch_vertices_smooth(batch);
    } else {
        weld_batch_vertices(batch);
    }

    if !can_decimate || batch.indices.len() / 3 < 24 {
        return;
    }

    let is_prop = lod_bucket >= 2;
    let eff_ratio = if is_prop {
        (lod_ratio * 0.62).clamp(0.20, 0.95)
    } else {
        (lod_ratio * 0.78).clamp(0.25, 0.98)
    };
    let diag = if local_diag.is_finite() && local_diag > 0.0 {
        local_diag as f64
    } else {
        256.0
    };
    let max_err_dist = if is_prop {
        (diag * 0.05).clamp(1.0, 14.0)
    } else {
        (diag * 0.04).clamp(1.0, 10.5)
    };
    decimate_batch_qem(batch, eff_ratio, max_err_dist);
}

fn optimize_batch(batch: &mut MeshBatch, is_interior: bool, lod_ratio: f32) {
    // Foliage-safe QEM: ONLY decimate exterior non-terrain static `Opaque` rock/architecture/clutter
    // batches! Skip `AlphaMode::AlphaTest(_)` cutouts so desert yucca plants, Joshua trees, scrub,
    // and wire fences retain 100% lush leaves & silhouette cards.
    let can_decimate = !is_interior
        && lod_ratio < 0.995
        && batch.layer == 0
        && matches!(batch.alpha_mode, AlphaMode::Opaque);

    // 1. Weld duplicate vertices (smooth-normal weld on exterior static Opaque meshes
    //    keeps >=50° sharp architectural corners split while unifying curved rock/prop manifolds).
    if can_decimate {
        weld_batch_vertices_smooth(batch);
    } else {
        weld_batch_vertices(batch);
    }

    // 2. Apply QEM decimation ONLY to exterior non-terrain static Opaque batches.
    // Terrain base has `layer == -1` and terrain splats have `AlphaMode::TerrainSplat`; keep them exact!
    if !can_decimate {
        return;
    }

    let tri_count = batch.indices.len() / 3;
    if tri_count < 24 {
        return;
    }

    // Target ratio with RMS surface-error guard (world units; 64u ~= 1 meter).
    // Distance-culled clutter/props simplify slightly more than skyline architecture,
    // while sharp architectural corners and 3-way junctions remain locked by QEM & topology.
    let eff_ratio = if batch.max_draw_dist > 0.0 {
        (lod_ratio * 0.62).clamp(0.20, 0.95)
    } else {
        (lod_ratio * 0.78).clamp(0.25, 0.98)
    };
    let max_err_dist = if batch.max_draw_dist > 0.0 {
        14.0f64
    } else {
        10.5f64
    };
    decimate_batch_qem(batch, eff_ratio, max_err_dist);
}

fn to_mesh_verts(verts: &[Vertex]) -> Vec<MeshVertex> {
    verts
        .iter()
        .map(|v| MeshVertex {
            pos: v.pos,
            normal: v.normal,
            uv: v.uv,
            color: v.color,
        })
        .collect()
}

fn from_mesh_verts(verts: Vec<MeshVertex>) -> Vec<Vertex> {
    verts
        .into_iter()
        .map(|v| Vertex {
            pos: v.pos,
            normal: v.normal,
            uv: v.uv,
            color: v.color,
        })
        .collect()
}

fn apply_aabb(dst: &mut Aabb, src: game_kit_pack::Aabb) {
    if src.is_valid() {
        *dst = Aabb {
            min: Vec3::new(src.min[0], src.min[1], src.min[2]),
            max: Vec3::new(src.max[0], src.max[1], src.max[2]),
        };
    }
}

/// Weld duplicate vertices that share identical quantized position, normal, UV, and color,
/// and drop degenerate triangles.
pub fn weld_batch_vertices(batch: &mut MeshBatch) {
    if batch.vertices.is_empty() || batch.indices.is_empty() {
        return;
    }
    let mut verts = to_mesh_verts(&batch.vertices);
    let aabb = weld_vertices(&mut verts, &mut batch.indices, WeldConfig::default());
    batch.vertices = from_mesh_verts(verts);
    apply_aabb(&mut batch.aabb, aabb);
}

/// Weld exterior vertices that share position, UV, and similar vertex color when their normals
/// agree within ~49° (`dot >= 0.65`), preserving hard 90° architectural corners and UV seams
/// while reconnecting curved rocks/cliffs/props into clean decimation manifolds.
fn weld_batch_vertices_smooth(batch: &mut MeshBatch) {
    if batch.vertices.is_empty() || batch.indices.is_empty() {
        return;
    }
    let mut verts = to_mesh_verts(&batch.vertices);
    let aabb = weld_vertices_smooth(&mut verts, &mut batch.indices, SmoothWeldConfig::default());
    batch.vertices = from_mesh_verts(verts);
    apply_aabb(&mut batch.aabb, aabb);
}

/// UV-preserving, seam-preserving, silhouette-preserving QEM half-edge decimation.
pub fn decimate_batch_qem(batch: &mut MeshBatch, target_ratio: f32, max_err_dist: f64) {
    let origin = if batch.aabb.is_valid() {
        let c = batch.aabb.center();
        [c.x, c.y, c.z]
    } else {
        [0.0; 3]
    };
    let cfg = QemConfig {
        origin,
        ..QemConfig::new(target_ratio, max_err_dist)
    };
    let mut verts = to_mesh_verts(&batch.vertices);
    let aabb = decimate_qem(&mut verts, &mut batch.indices, cfg);
    batch.vertices = from_mesh_verts(verts);
    apply_aabb(&mut batch.aabb, aabb);
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_world::Vertex;

    fn make_bumpy_grid(n: usize) -> MeshBatch {
        let mut verts = Vec::new();
        let mut indices = Vec::new();
        let mut aabb = Aabb::EMPTY;
        for y in 0..=n {
            for x in 0..=n {
                let fx = x as f32 * 10.0;
                let fy = y as f32 * 10.0;
                let fz = ((fx * 0.05).sin() * (fy * 0.05).cos()) * 6.0;
                aabb.expand(Vec3::new(fx, fy, fz));
                verts.push(Vertex {
                    pos: [fx, fy, fz],
                    normal: [0.0, 0.0, 1.0],
                    uv: [x as f32 / n as f32, y as f32 / n as f32],
                    color: [255, 255, 255, 255],
                });
            }
        }
        let stride = (n + 1) as u32;
        for y in 0..n as u32 {
            for x in 0..n as u32 {
                let i00 = y * stride + x;
                let i10 = i00 + 1;
                let i01 = i00 + stride;
                let i11 = i01 + 1;
                indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
            }
        }
        MeshBatch {
            vertices: verts,
            indices,
            texture_path: Some("textures\\rock.dds".into()),
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            layer: 0,
            aabb,
            max_draw_dist: 0.0,
            material: openbryo_world::MaterialProps::default(),
        }
    }

    #[test]
    fn qem_decimation_reduces_dense_mesh_cleanly_without_holes_or_nans() {
        let mut batch = make_bumpy_grid(20); // 20*20*2 = 800 tris
        let orig_aabb = batch.aabb;
        let orig_tris = batch.indices.len() / 3;
        assert_eq!(orig_tris, 800);

        decimate_batch_qem(&mut batch, 0.50, 8.0);
        let new_tris = batch.indices.len() / 3;
        assert!(
            new_tris <= 460 && new_tris >= 350,
            "expected ~400 tris after 0.50 decimation, got {new_tris}"
        );
        // Boundary AABB must remain intact (open boundary silhouette preserved!)
        assert!((batch.aabb.min.x - orig_aabb.min.x).abs() < 1e-3);
        assert!((batch.aabb.max.x - orig_aabb.max.x).abs() < 1e-3);
        assert!((batch.aabb.min.y - orig_aabb.min.y).abs() < 1e-3);
        assert!((batch.aabb.max.y - orig_aabb.max.y).abs() < 1e-3);
        // Every index must be valid and every vertex finite.
        for &idx in &batch.indices {
            assert!((idx as usize) < batch.vertices.len());
        }
        for v in &batch.vertices {
            assert!(v.pos[0].is_finite() && v.pos[1].is_finite() && v.pos[2].is_finite());
        }
    }

    #[test]
    fn rebatching_equal_xy_terrain_groups_is_stable_including_normals() {
        let mut first = make_bumpy_grid(2);
        first.layer = -1;
        let mut second = first.clone();
        second.material.normal_map = Some("rock_n.dds".into());
        let mut third = first.clone();
        third.double_sided = true;
        for _ in 0..12 {
            let result = rebatch_static(vec![second.clone(), third.clone(), first.clone(), second.clone()], false);
            assert_eq!(result.len(), 3);
            assert_eq!(result[0].material.normal_map, second.material.normal_map);
            assert!(result[1].double_sided);
            assert!(result[2].material.normal_map.is_none() && !result[2].double_sided);
            let n = second.vertices.len() as u32;
            assert!(result[0].indices.iter().copied().eq(second.indices.iter().copied()
                .chain(second.indices.iter().map(|i| n + i))));
        }
    }

    #[test]
    fn rebatch_merges_adjacent_static_batches_in_same_4096_bucket() {
        let b1 = make_bumpy_grid(2);
        let mut b2 = make_bumpy_grid(2);
        for v in &mut b2.vertices {
            v.pos[0] += 500.0;
        }
        b2.aabb.min.x += 500.0;
        b2.aabb.max.x += 500.0;

        let merged = rebatch_static(vec![b1, b2], false);
        assert_eq!(merged.len(), 1, "two batches inside same 4096u bucket should merge into 1 DC");
        assert_eq!(merged[0].indices.len() / 3, 16);
    }

    #[test]
    fn qem_skips_alpha_test_foliage_while_decimating_opaque_rock() {
        let mut foliage = make_bumpy_grid(12); // 288 tris
        foliage.alpha_mode = AlphaMode::AlphaTest(128);
        foliage.double_sided = true;
        foliage.texture_path = Some("textures\\landscape\\trees\\nvyucca01.dds".into());
        let foliage_orig_tris = foliage.indices.len() / 3;

        let mut rock = make_bumpy_grid(12); // 288 tris
        rock.alpha_mode = AlphaMode::Opaque;
        let rock_orig_tris = rock.indices.len() / 3;

        optimize_batch(&mut foliage, false, 0.65);
        optimize_batch(&mut rock, false, 0.65);

        assert_eq!(
            foliage.indices.len() / 3,
            foliage_orig_tris,
            "AlphaTest foliage must keep 100% of its triangles through optimize_batch"
        );
        assert!(
            rock.indices.len() / 3 < rock_orig_tris,
            "Opaque rock batch should still decimate cleanly via QEM"
        );
    }
}
