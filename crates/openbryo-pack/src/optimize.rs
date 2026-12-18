//! Aggressive static re-batching, vertex welding, and UV/silhouette-preserving QEM half-edge
//! decimation for exterior cell LOD optimization.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use openbryo_formats::math::{Aabb, Vec3};
use openbryo_world::scene::Scene;
use openbryo_world::{AlphaMode, MeshBatch};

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

pub(crate) fn sort_rebatched(out: &mut [MeshBatch]) {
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
    let mut map: HashMap<RebatchKey, MeshBatch> = HashMap::with_capacity(batches.len());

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
        };

        match map.get_mut(&key) {
            Some(dst) => {
                let base = dst.vertices.len() as u32;
                dst.vertices.extend_from_slice(&b.vertices);
                dst.indices.reserve(b.indices.len());
                for &idx in &b.indices {
                    dst.indices.push(base + idx);
                }
                dst.aabb.merge(b.aabb);
            }
            None => {
                map.insert(key, b);
            }
        }
    }

    let mut out: Vec<MeshBatch> = map.into_values().collect();
    sort_rebatched(&mut out);
    out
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

#[derive(Hash, PartialEq, Eq)]
struct WeldKey {
    px: i32,
    py: i32,
    pz: i32,
    nx: i8,
    ny: i8,
    nz: i8,
    u: i32,
    v: i32,
    color: [u8; 4],
}

/// Weld duplicate vertices that share identical quantized position, normal, UV, and color,
/// and drop degenerate triangles.
pub fn weld_batch_vertices(batch: &mut MeshBatch) {
    if batch.vertices.is_empty() || batch.indices.is_empty() {
        return;
    }
    let mut map: HashMap<WeldKey, u32> = HashMap::with_capacity(batch.vertices.len());
    let mut remap = vec![0u32; batch.vertices.len()];
    let mut new_verts = Vec::with_capacity(batch.vertices.len());

    for (i, v) in batch.vertices.iter().enumerate() {
        let key = WeldKey {
            px: (v.pos[0] * 50.0).round() as i32,
            py: (v.pos[1] * 50.0).round() as i32,
            pz: (v.pos[2] * 50.0).round() as i32,
            nx: (v.normal[0] * 16.0).round().clamp(-16.0, 16.0) as i8,
            ny: (v.normal[1] * 16.0).round().clamp(-16.0, 16.0) as i8,
            nz: (v.normal[2] * 16.0).round().clamp(-16.0, 16.0) as i8,
            u: (v.uv[0] * 512.0).round() as i32,
            v: (v.uv[1] * 512.0).round() as i32,
            color: v.color,
        };
        if let Some(&existing) = map.get(&key) {
            remap[i] = existing;
        } else {
            let id = new_verts.len() as u32;
            map.insert(key, id);
            new_verts.push(*v);
            remap[i] = id;
        }
    }

    let mut new_indices = Vec::with_capacity(batch.indices.len());
    for tri in batch.indices.chunks_exact(3) {
        let a = remap[tri[0] as usize];
        let b = remap[tri[1] as usize];
        let c = remap[tri[2] as usize];
        if a != b && b != c && c != a {
            new_indices.push(a);
            new_indices.push(b);
            new_indices.push(c);
        }
    }

    // Compact to only vertices actually referenced by surviving triangles.
    let mut used = vec![u32::MAX; new_verts.len()];
    let mut final_verts = Vec::with_capacity(new_verts.len());
    let mut aabb = Aabb::EMPTY;
    for idx in &mut new_indices {
        let old = *idx as usize;
        if used[old] == u32::MAX {
            let nv = final_verts.len() as u32;
            used[old] = nv;
            let vert = new_verts[old];
            aabb.expand(Vec3::new(vert.pos[0], vert.pos[1], vert.pos[2]));
            final_verts.push(vert);
        }
        *idx = used[old];
    }

    batch.vertices = final_verts;
    batch.indices = new_indices;
    if aabb.is_valid() {
        batch.aabb = aabb;
    }
}

#[derive(Hash, PartialEq, Eq)]
struct SmoothWeldKey {
    px: i32,
    py: i32,
    pz: i32,
    u: i32,
    v: i32,
    c: [u8; 4],
}

/// Weld exterior vertices that share position, UV, and similar vertex color when their normals
/// agree within ~49° (`dot >= 0.65`), preserving hard 90° architectural corners and UV seams
/// while reconnecting curved rocks/cliffs/props into clean decimation manifolds.
fn weld_batch_vertices_smooth(batch: &mut MeshBatch) {
    if batch.vertices.is_empty() || batch.indices.is_empty() {
        return;
    }
    let mut buckets: HashMap<SmoothWeldKey, Vec<u32>> = HashMap::with_capacity(batch.vertices.len());
    let mut remap = vec![0u32; batch.vertices.len()];
    let mut new_verts: Vec<openbryo_world::Vertex> = Vec::with_capacity(batch.vertices.len());
    let mut norm_acc: Vec<[f32; 3]> = Vec::with_capacity(batch.vertices.len());

    for (i, v) in batch.vertices.iter().enumerate() {
        let key = SmoothWeldKey {
            px: (v.pos[0] * 25.0).round() as i32,
            py: (v.pos[1] * 25.0).round() as i32,
            pz: (v.pos[2] * 25.0).round() as i32,
            u: (v.uv[0] * 256.0).round() as i32,
            v: (v.uv[1] * 256.0).round() as i32,
            c: [v.color[0] >> 3, v.color[1] >> 3, v.color[2] >> 3, v.color[3] >> 3],
        };
        let list = buckets.entry(key).or_default();
        let mut matched = None;
        for &cand_id in list.iter() {
            let cv = &new_verts[cand_id as usize];
            let dot = cv.normal[0] * v.normal[0]
                + cv.normal[1] * v.normal[1]
                + cv.normal[2] * v.normal[2];
            if dot >= 0.65 {
                matched = Some(cand_id);
                break;
            }
        }
        if let Some(id) = matched {
            remap[i] = id;
            let acc = &mut norm_acc[id as usize];
            acc[0] += v.normal[0];
            acc[1] += v.normal[1];
            acc[2] += v.normal[2];
        } else {
            let id = new_verts.len() as u32;
            list.push(id);
            new_verts.push(*v);
            norm_acc.push(v.normal);
            remap[i] = id;
        }
    }

    for (v, acc) in new_verts.iter_mut().zip(norm_acc.iter()) {
        let len = (acc[0] * acc[0] + acc[1] * acc[1] + acc[2] * acc[2]).sqrt();
        if len > 1e-5 {
            v.normal = [acc[0] / len, acc[1] / len, acc[2] / len];
        }
    }

    let mut new_indices = Vec::with_capacity(batch.indices.len());
    for tri in batch.indices.chunks_exact(3) {
        let a = remap[tri[0] as usize];
        let b = remap[tri[1] as usize];
        let c = remap[tri[2] as usize];
        if a != b && b != c && c != a {
            new_indices.push(a);
            new_indices.push(b);
            new_indices.push(c);
        }
    }

    let mut used = vec![u32::MAX; new_verts.len()];
    let mut final_verts = Vec::with_capacity(new_verts.len());
    let mut aabb = Aabb::EMPTY;
    for idx in &mut new_indices {
        let old = *idx as usize;
        if used[old] == u32::MAX {
            let nv = final_verts.len() as u32;
            used[old] = nv;
            let vert = new_verts[old];
            aabb.expand(Vec3::new(vert.pos[0], vert.pos[1], vert.pos[2]));
            final_verts.push(vert);
        }
        *idx = used[old];
    }

    batch.vertices = final_verts;
    batch.indices = new_indices;
    if aabb.is_valid() {
        batch.aabb = aabb;
    }
}

/// Symmetric 4×4 error quadric stored in 10 `f64` entries in batch-local coordinates,
/// plus accumulated plane weight for scale-invariant RMS distance error evaluation.
#[derive(Clone, Copy, Default)]
struct Quadric {
    q: [f64; 10],
    weight_sum: f64,
}

impl Quadric {
    fn from_plane(a: f64, b: f64, c: f64, d: f64, weight: f64, count_weight: bool) -> Self {
        Self {
            q: [
                a * a * weight,
                a * b * weight,
                a * c * weight,
                a * d * weight,
                b * b * weight,
                b * c * weight,
                b * d * weight,
                c * c * weight,
                c * d * weight,
                d * d * weight,
            ],
            weight_sum: if count_weight { weight } else { 0.0 },
        }
    }

    #[inline]
    fn add_assign(&mut self, o: &Self) {
        for i in 0..10 {
            self.q[i] += o.q[i];
        }
        self.weight_sum += o.weight_sum;
    }

    #[inline]
    fn sum(&self, o: &Self) -> Self {
        let mut out = [0.0f64; 10];
        for i in 0..10 {
            out[i] = self.q[i] + o.q[i];
        }
        Self {
            q: out,
            weight_sum: self.weight_sum + o.weight_sum,
        }
    }

    #[inline]
    fn eval_rms_sq(&self, x: f64, y: f64, z: f64) -> f64 {
        let q = &self.q;
        let raw = (q[0] * x * x
            + 2.0 * q[1] * x * y
            + 2.0 * q[2] * x * z
            + 2.0 * q[3] * x
            + q[4] * y * y
            + 2.0 * q[5] * y * z
            + 2.0 * q[6] * y
            + q[7] * z * z
            + 2.0 * q[8] * z
            + q[9])
            .max(0.0);
        raw / self.weight_sum.max(1.0)
    }
}

#[derive(Clone, Copy)]
struct HeapEntry {
    cost: f64,
    u: u32,
    v: u32,
    u_ver: u32,
    v_ver: u32,
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits() && self.u == other.u && self.v == other.v
    }
}
impl Eq for HeapEntry {}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by cost
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.u.cmp(&self.u))
            .then_with(|| other.v.cmp(&self.v))
    }
}
impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// UV-preserving, seam-preserving, silhouette-preserving QEM half-edge decimation.
///
/// Half-edge collapse `u -> v` removes `u` and reconnects its triangles to `v`, keeping `v`'s exact
/// position, normal, UV, and color. Vertices on UV seams or sharp open boundaries are protected so
/// textures never stretch/tear and buildings/rocks never develop holes or broken silhouettes.
pub fn decimate_batch_qem(batch: &mut MeshBatch, target_ratio: f32, max_err_dist: f64) {
    let orig_tris = batch.indices.len() / 3;
    let target_tris = ((orig_tris as f32) * target_ratio.clamp(0.1, 1.0)).round() as usize;
    if orig_tris <= target_tris || orig_tris < 12 {
        return;
    }

    let n_verts = batch.vertices.len();
    let origin = if batch.aabb.is_valid() {
        batch.aabb.center()
    } else {
        Vec3::ZERO
    };
    let ox = origin.x as f64;
    let oy = origin.y as f64;
    let oz = origin.z as f64;

    // Local f64 positions for cancellation-free QEM at Mojave world coords (~70,000u).
    let local_pos: Vec<[f64; 3]> = batch
        .vertices
        .iter()
        .map(|v| [v.pos[0] as f64 - ox, v.pos[1] as f64 - oy, v.pos[2] as f64 - oz])
        .collect();

    // 1. Group vertices by quantized 3D position so we distinguish:
    //    - mult == 1: strictly interior vertex (safe single collapse u -> v)
    //    - mult == 2: 2-way UV seam (safe ONLY via atomic paired collapse (u->v, u2->v2) along seam)
    //    - mult >= 3: 3-way corner/junction (locked to protect sharp architectural corners)
    let mut pos_map: HashMap<(i32, i32, i32), u32> = HashMap::with_capacity(n_verts);
    let mut pos_id = vec![0u32; n_verts];
    let mut pos_verts: Vec<Vec<u32>> = Vec::with_capacity(n_verts);
    for (vi, p) in local_pos.iter().enumerate() {
        let key = (
            (p[0] * 20.0).round() as i32,
            (p[1] * 20.0).round() as i32,
            (p[2] * 20.0).round() as i32,
        );
        let pid = *pos_map.entry(key).or_insert_with(|| {
            let id = pos_verts.len() as u32;
            pos_verts.push(Vec::new());
            id
        });
        pos_id[vi] = pid;
        pos_verts[pid as usize].push(vi as u32);
    }

    // Build triangles and vertex->triangle adjacency.
    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(orig_tris);
    let mut tri_alive: Vec<bool> = Vec::with_capacity(orig_tris);
    let mut v_tris: Vec<Vec<u32>> = vec![Vec::new(); n_verts];
    let mut pos_edge_counts: HashMap<(u32, u32), u32> = HashMap::with_capacity(orig_tris * 2);

    for chunk in batch.indices.chunks_exact(3) {
        let a = chunk[0];
        let b = chunk[1];
        let c = chunk[2];
        if a == b || b == c || c == a {
            continue;
        }
        let ti = tris.len() as u32;
        tris.push([a, b, c]);
        tri_alive.push(true);
        v_tris[a as usize].push(ti);
        v_tris[b as usize].push(ti);
        v_tris[c as usize].push(ti);

        for &(e0, e1) in &[(a, b), (b, c), (c, a)] {
            let p0 = pos_id[e0 as usize];
            let p1 = pos_id[e1 as usize];
            let ek = if p0 < p1 { (p0, p1) } else { (p1, p0) };
            *pos_edge_counts.entry(ek).or_insert(0) += 1;
        }
    }

    // 2. Compute per-vertex quadrics (triangle planes + proportional open-boundary constraint planes).
    let mut quadrics = vec![Quadric::default(); n_verts];
    let mut is_boundary = vec![false; n_verts];

    for &[a, b, c] in &tris {
        let pa = local_pos[a as usize];
        let pb = local_pos[b as usize];
        let pc = local_pos[c as usize];
        let Some((nx, ny, nz, area2)) = tri_normal_f64(pa, pb, pc) else {
            continue;
        };
        let weight = area2.sqrt().clamp(0.25, 250.0);
        let d = -(nx * pa[0] + ny * pa[1] + nz * pa[2]);
        let q = Quadric::from_plane(nx, ny, nz, d, weight, true);
        quadrics[a as usize].add_assign(&q);
        quadrics[b as usize].add_assign(&q);
        quadrics[c as usize].add_assign(&q);

        // Open geometric boundary edges get a strong proportional perpendicular constraint plane.
        for &(e0, e1) in &[(a, b), (b, c), (c, a)] {
            let p0 = pos_id[e0 as usize];
            let p1 = pos_id[e1 as usize];
            let ek = if p0 < p1 { (p0, p1) } else { (p1, p0) };
            if pos_edge_counts.get(&ek).copied().unwrap_or(0) == 1 {
                is_boundary[e0 as usize] = true;
                is_boundary[e1 as usize] = true;
                let v0 = local_pos[e0 as usize];
                let v1 = local_pos[e1 as usize];
                let ex = v1[0] - v0[0];
                let ey = v1[1] - v0[1];
                let ez = v1[2] - v0[2];
                let bx = ey * nz - ez * ny;
                let by = ez * nx - ex * nz;
                let bz = ex * ny - ey * nx;
                let blen = (bx * bx + by * by + bz * bz).sqrt();
                if blen > 1e-8 {
                    let bnx = bx / blen;
                    let bny = by / blen;
                    let bnz = bz / blen;
                    let bd = -(bnx * v0[0] + bny * v0[1] + bnz * v0[2]);
                    let bq = Quadric::from_plane(bnx, bny, bnz, bd, weight * 24.0, false);
                    quadrics[e0 as usize].add_assign(&bq);
                    quadrics[e1 as usize].add_assign(&bq);
                }
            }
        }
    }

    let max_edge_len_sq = 220.0f64 * 220.0;
    let max_qem_cost = max_err_dist * max_err_dist;

    // Helper: evaluate whether half-edge collapse `u -> v` (single or atomic 2-way seam pair)
    // is eligible and return its QEM cost.
    let eval_half_edge = |u: u32,
                          v: u32,
                          quadrics: &[Quadric],
                          is_boundary: &[bool]|
     -> Option<f64> {
        let pu_id = pos_id[u as usize] as usize;
        let pv_id = pos_id[v as usize] as usize;
        if pu_id == pv_id {
            return None;
        }
        let mult_u = pos_verts[pu_id].len();
        let mult_v = pos_verts[pv_id].len();
        // 3+ way corners are locked; 2-way seams can only slide onto another 2-way seam vertex.
        if mult_u > 2 || (mult_u == 2 && mult_v != 2) {
            return None;
        }
        if is_boundary[u as usize] && !is_boundary[v as usize] {
            return None;
        }
        let pu = local_pos[u as usize];
        let pv = local_pos[v as usize];
        let dx = pv[0] - pu[0];
        let dy = pv[1] - pu[1];
        let dz = pv[2] - pu[2];
        let len_sq = dx * dx + dy * dy + dz * dz;
        if len_sq > max_edge_len_sq {
            return None;
        }
        let qsum = quadrics[u as usize].sum(&quadrics[v as usize]);
        let mut qerr = qsum.eval_rms_sq(pv[0], pv[1], pv[2]);
        if mult_u == 2 {
            // Also include twin seam quadric error so sharp 90° wall creases stay locked!
            let u2 = if pos_verts[pu_id][0] == u {
                pos_verts[pu_id][1]
            } else {
                pos_verts[pu_id][0]
            };
            let v2 = if pos_verts[pv_id][0] == v {
                pos_verts[pv_id][1]
            } else {
                pos_verts[pv_id][0]
            };
            if is_boundary[u2 as usize] && !is_boundary[v2 as usize] {
                return None;
            }
            let pv2 = local_pos[v2 as usize];
            let qsum2 = quadrics[u2 as usize].sum(&quadrics[v2 as usize]);
            qerr = qerr.max(qsum2.eval_rms_sq(pv2[0], pv2[1], pv2[2]));
        }
        let cost = qerr + len_sq * 0.0005;
        if cost <= max_qem_cost {
            Some(cost)
        } else {
            None
        }
    };

    // 3. Seed min-heap with all candidate half-edges.
    let mut v_alive = vec![true; n_verts];
    let mut v_ver = vec![0u32; n_verts];
    let mut heap: BinaryHeap<HeapEntry> = BinaryHeap::with_capacity(orig_tris * 3);
    let mut seen_he: HashSet<(u32, u32)> = HashSet::with_capacity(orig_tris * 3);

    for &[a, b, c] in &tris {
        for &(u, v) in &[(a, b), (b, a), (b, c), (c, b), (c, a), (a, c)] {
            if seen_he.insert((u, v)) {
                if let Some(cost) = eval_half_edge(u, v, &quadrics, &is_boundary) {
                    heap.push(HeapEntry {
                        cost,
                        u,
                        v,
                        u_ver: 0,
                        v_ver: 0,
                    });
                }
            }
        }
    }

    let check_single_collapse = |u: u32,
                                 v: u32,
                                 tris: &[[u32; 3]],
                                 tri_alive: &[bool],
                                 v_tris: &[Vec<u32>]|
     -> bool {
        let mut shared_tris = 0usize;
        let pv = local_pos[v as usize];
        for &ti in &v_tris[u as usize] {
            if !tri_alive[ti as usize] {
                continue;
            }
            let t = tris[ti as usize];
            if t[0] == v || t[1] == v || t[2] == v {
                shared_tris += 1;
                continue;
            }
            let pa = local_pos[t[0] as usize];
            let pb = local_pos[t[1] as usize];
            let pc = local_pos[t[2] as usize];
            let na = if t[0] == u { pv } else { pa };
            let nb = if t[1] == u { pv } else { pb };
            let nc = if t[2] == u { pv } else { pc };

            if let Some((oxn, oyn, ozn, _)) = tri_normal_f64(pa, pb, pc) {
                match tri_normal_f64(na, nb, nc) {
                    Some((nxn, nyn, nzn, new_area2)) => {
                        if new_area2 < 1e-4 || (oxn * nxn + oyn * nyn + ozn * nzn) < 0.35 {
                            return false;
                        }
                    }
                    None => return false,
                }
            }
        }
        shared_tris > 0
    };

    let mut live_tris = tris.len();
    let mut neighbors_buf: Vec<u32> = Vec::with_capacity(48);

    // 4. Iteratively collapse lowest-error half-edges (single interior or atomic 2-way seam pairs).
    while live_tris > target_tris {
        let Some(entry) = heap.pop() else {
            break;
        };
        let u = entry.u as usize;
        let v = entry.v as usize;
        if !v_alive[u]
            || !v_alive[v]
            || v_ver[u] != entry.u_ver
            || v_ver[v] != entry.v_ver
            || u == v
        {
            continue;
        }

        // Determine if this is a single interior collapse or an atomic 2-way seam pair collapse.
        let pu_id = pos_id[u] as usize;
        let pv_id = pos_id[v] as usize;
        let twin_pair: Option<(u32, u32)> = if pos_verts[pu_id].len() == 2 {
            if pos_verts[pv_id].len() != 2 {
                continue;
            }
            let u2 = if pos_verts[pu_id][0] == entry.u {
                pos_verts[pu_id][1]
            } else {
                pos_verts[pu_id][0]
            };
            let v2 = if pos_verts[pv_id][0] == entry.v {
                pos_verts[pv_id][1]
            } else {
                pos_verts[pv_id][0]
            };
            if !v_alive[u2 as usize] || !v_alive[v2 as usize] || u2 == v2 {
                continue;
            }
            Some((u2, v2))
        } else {
            None
        };

        if !check_single_collapse(entry.u, entry.v, &tris, &tri_alive, &v_tris) {
            continue;
        }
        if let Some((u2, v2)) = twin_pair {
            if !check_single_collapse(u2, v2, &tris, &tri_alive, &v_tris) {
                continue;
            }
        }

        // Commit collapse(s) atomically!
        let mut collapsed_targets = [entry.v, u32::MAX];
        let mut target_count = 1usize;
        neighbors_buf.clear();

        let apply_one = |cu: u32,
                             cv: u32,
                             v_alive: &mut [bool],
                             v_ver: &mut [u32],
                             quadrics: &mut [Quadric],
                             tris: &mut [[u32; 3]],
                             tri_alive: &mut [bool],
                             v_tris: &mut [Vec<u32>],
                             live_tris: &mut usize,
                             neighbors_buf: &mut Vec<u32>| {
            v_alive[cu as usize] = false;
            v_ver[cv as usize] = v_ver[cv as usize].wrapping_add(1);
            let qu = quadrics[cu as usize];
            quadrics[cv as usize].add_assign(&qu);

            let moved_tris = std::mem::take(&mut v_tris[cu as usize]);
            for ti in moved_tris {
                if !tri_alive[ti as usize] {
                    continue;
                }
                let t = &mut tris[ti as usize];
                if t[0] == cv || t[1] == cv || t[2] == cv {
                    tri_alive[ti as usize] = false;
                    *live_tris = live_tris.saturating_sub(1);
                    continue;
                }
                for corner in t.iter_mut() {
                    if *corner == cu {
                        *corner = cv;
                    } else if *corner != cv {
                        neighbors_buf.push(*corner);
                    }
                }
                if t[0] == t[1] || t[1] == t[2] || t[2] == t[0] {
                    tri_alive[ti as usize] = false;
                    *live_tris = live_tris.saturating_sub(1);
                    continue;
                }
                v_tris[cv as usize].push(ti);
            }
        };

        apply_one(
            entry.u,
            entry.v,
            &mut v_alive,
            &mut v_ver,
            &mut quadrics,
            &mut tris,
            &mut tri_alive,
            &mut v_tris,
            &mut live_tris,
            &mut neighbors_buf,
        );
        if let Some((u2, v2)) = twin_pair {
            apply_one(
                u2,
                v2,
                &mut v_alive,
                &mut v_ver,
                &mut quadrics,
                &mut tris,
                &mut tri_alive,
                &mut v_tris,
                &mut live_tris,
                &mut neighbors_buf,
            );
            collapsed_targets[1] = v2;
            target_count = 2;
        }

        // Re-score incident half-edges around surviving target vertex/vertices.
        for &tv in &collapsed_targets[..target_count] {
            neighbors_buf.clear();
            for &ti in &v_tris[tv as usize] {
                if !tri_alive[ti as usize] {
                    continue;
                }
                for &c in &tris[ti as usize] {
                    if c != tv && v_alive[c as usize] {
                        neighbors_buf.push(c);
                    }
                }
            }
            neighbors_buf.sort_unstable();
            neighbors_buf.dedup();

            let tv_ver = v_ver[tv as usize];
            for &nb in &neighbors_buf {
                let nb_ver = v_ver[nb as usize];
                if let Some(cost) = eval_half_edge(tv, nb, &quadrics, &is_boundary) {
                    heap.push(HeapEntry {
                        cost,
                        u: tv,
                        v: nb,
                        u_ver: tv_ver,
                        v_ver: nb_ver,
                    });
                }
                if let Some(cost) = eval_half_edge(nb, tv, &quadrics, &is_boundary) {
                    heap.push(HeapEntry {
                        cost,
                        u: nb,
                        v: tv,
                        u_ver: nb_ver,
                        v_ver: tv_ver,
                    });
                }
            }
        }
    }

    // 5. Compact surviving vertices & indices back into `batch`.
    let mut remap = vec![u32::MAX; n_verts];
    let mut new_verts = Vec::with_capacity(n_verts);
    let mut new_indices = Vec::with_capacity(live_tris * 3);
    let mut new_aabb = Aabb::EMPTY;

    for (ti, &t) in tris.iter().enumerate() {
        if !tri_alive[ti] {
            continue;
        }
        if t[0] == t[1] || t[1] == t[2] || t[2] == t[0] {
            continue;
        }
        for &vi in &t {
            let vu = vi as usize;
            if remap[vu] == u32::MAX {
                let id = new_verts.len() as u32;
                remap[vu] = id;
                let vert = batch.vertices[vu];
                new_aabb.expand(Vec3::new(vert.pos[0], vert.pos[1], vert.pos[2]));
                new_verts.push(vert);
            }
            new_indices.push(remap[vu]);
        }
    }

    batch.vertices = new_verts;
    batch.indices = new_indices;
    if new_aabb.is_valid() {
        batch.aabb = new_aabb;
    }
}

#[inline]
fn tri_normal_f64(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<(f64, f64, f64, f64)> {
    let e1x = b[0] - a[0];
    let e1y = b[1] - a[1];
    let e1z = b[2] - a[2];
    let e2x = c[0] - a[0];
    let e2y = c[1] - a[1];
    let e2z = c[2] - a[2];
    let cx = e1y * e2z - e1z * e2y;
    let cy = e1z * e2x - e1x * e2z;
    let cz = e1x * e2y - e1y * e2x;
    let area2 = (cx * cx + cy * cy + cz * cz).sqrt();
    if !area2.is_finite() || area2 < 1e-8 {
        return None;
    }
    Some((cx / area2, cy / area2, cz / area2, area2))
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
