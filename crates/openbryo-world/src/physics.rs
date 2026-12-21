//! Walkable first-person physics, spatial-grid triangle + terrain collision, and crosshair raycasting.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use openbryo_formats::math::{Aabb, Vec3};

use crate::terrain::TerrainHeightMap;

const GRID_CELL_SIZE: f32 = 128.0;
/// Minimum normal.z to treat a surface as walkable (~49 degrees max slope).
/// Shared between `ground_height_below` and `resolve_capsule_horizontal` so there is no snag deadband.
pub const WALKABLE_NORMAL_Z: f32 = 0.65;
/// Submerged foot-to-surface depth (units) to enter swimming mode.
pub const SWIM_ENTER_DEPTH: f32 = 68.0;
/// Submerged foot-to-surface depth (units) below which swimming mode exits (hysteresis).
pub const SWIM_EXIT_DEPTH: f32 = 56.0;
/// Foot depth at which contact damage and radiation begin.
pub const WATER_CONTACT_DEPTH: f32 = 12.0;

pub const PLAYER_RADIUS: f32 = 22.0;
pub const PLAYER_STAND_HEIGHT: f32 = 120.0;
pub const PLAYER_STAND_EYE: f32 = 108.0;
pub const PLAYER_CROUCH_HEIGHT: f32 = 72.0;
pub const PLAYER_CROUCH_EYE: f32 = 64.0;
pub const PLAYER_STEP_HEIGHT: f32 = 28.0;
pub const PLAYER_GRAVITY: f32 = -900.0;
pub const PLAYER_JUMP_SPEED: f32 = 340.0;
pub const PLAYER_WALK_SPEED: f32 = 250.0;
/// Ground speed separating the player walk and run clips, in units per second.
pub const PLAYER_RUN_THRESHOLD: f32 = 190.0;
pub const PLAYER_SPRINT_MULT: f32 = 1.6;
pub const PLAYER_CROUCH_MULT: f32 = 0.55;

/// Nearest solid surface. Unowned geometry and LAND have no placed reference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceHit {
    pub point: Vec3,
    pub normal: Vec3,
    pub distance: f32,
    pub material: u8,
    pub reference: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct ColliderTri {
    pub v0: Vec3,
    pub v1: Vec3,
    pub v2: Vec3,
    pub normal: Vec3,
    pub min_x: f32,
    pub max_x: f32,
    pub min_y: f32,
    pub max_y: f32,
    pub min_z: f32,
    pub max_z: f32,
    /// FNV `HavokMaterial` byte (0 = Stone, 2 = Dirt, 5 = Metal, 9 = Wood, etc.).
    pub havok_material: u8,
    /// Optional owning `REFR` FormID (`0` for merged/terrain triangles), used for O(1) toggle.
    pub refr_form_id: u32,
}

impl ColliderTri {
    #[inline]
    pub fn from_vertices(v0: Vec3, v1: Vec3, v2: Vec3) -> Self {
        Self::from_vertices_tagged(v0, v1, v2, 0, 0)
    }

    #[inline]
    pub fn from_vertices_tagged(
        v0: Vec3,
        v1: Vec3,
        v2: Vec3,
        havok_material: u8,
        refr_form_id: u32,
    ) -> Self {
        let e1 = v1.sub(v0);
        let e2 = v2.sub(v0);
        let cross = e1.cross(e2);
        let area2 = cross.length();
        let normal = if area2.is_finite() && area2 > 1e-6 {
            cross.scale(1.0 / area2)
        } else {
            Vec3::Z
        };
        Self {
            v0,
            v1,
            v2,
            normal,
            min_x: v0.x.min(v1.x).min(v2.x),
            max_x: v0.x.max(v1.x).max(v2.x),
            min_y: v0.y.min(v1.y).min(v2.y),
            max_y: v0.y.max(v1.y).max(v2.y),
            min_z: v0.z.min(v1.z).min(v2.z),
            max_z: v0.z.max(v1.z).max(v2.z),
            havok_material,
            refr_form_id,
        }
    }
}

/// Allocation-free stack-first triangle-index deduplicator (spills to `HashSet` only past 64 unique IDs).
struct SeenTris {
    inline: [u32; 64],
    len: usize,
    overflow: Option<HashSet<u32>>,
}

impl SeenTris {
    #[inline]
    fn new() -> Self {
        Self {
            inline: [0; 64],
            len: 0,
            overflow: None,
        }
    }

    #[inline]
    fn clear(&mut self) {
        self.len = 0;
        if let Some(set) = self.overflow.as_mut() {
            set.clear();
        }
    }

    /// Returns `true` if `idx` was not yet seen and inserts it.
    #[inline]
    fn insert(&mut self, idx: u32) -> bool {
        if let Some(set) = self.overflow.as_mut() {
            return set.insert(idx);
        }
        let slice = &self.inline[..self.len];
        if slice.contains(&idx) {
            return false;
        }
        if self.len < self.inline.len() {
            self.inline[self.len] = idx;
            self.len += 1;
            true
        } else {
            let mut set = HashSet::with_capacity(128);
            set.extend(self.inline.iter().copied());
            set.insert(idx);
            self.overflow = Some(set);
            true
        }
    }
}

/// Fast 2D uniform-grid collision world combining solid static/door triangles and exterior `LAND` terrain.
#[derive(Clone, Debug, Default)]
pub struct SpatialCollider {
    triangles: Vec<ColliderTri>,
    /// Lazily indexed triangle owners. A streamed window builds a new collider,
    /// and cloning the collider copies an independent index if already built.
    tagged_refs: OnceLock<HashSet<u32>>,
    grid: HashMap<(i32, i32), Vec<u32>>,
    /// Oversized triangles spanning `> 64` grid cells on X or Y (checked alongside grid buckets).
    large_tris: Vec<u32>,
    /// Disabled owning `REFR` FormIDs (open non-`XTEL` doors, script-disabled barriers).
    disabled_refs: HashSet<u32>,
    /// Lowest triangle Z across all solid triangles (`None` when empty), used for interior void recovery.
    min_z: Option<f32>,
    terrain: TerrainHeightMap,
}

/// During window assembly, most triangles touch the same few thousand grid
/// cells. Append directly to those buckets and move each occupied list into
/// the ordinary sparse collider once. A triangle crossing the window edge can
/// contribute to both sets, but each grid coordinate has exactly one list.
pub(crate) struct WindowCollider {
    collider: SpatialCollider,
    origin: (i32, i32),
    side: usize,
    buckets: Vec<Vec<u32>>,
}

impl WindowCollider {
    pub(crate) fn new(min_x: f32, min_y: f32, width: f32, triangles: usize) -> Self {
        let mut collider = SpatialCollider::default();
        collider.reserve_triangles(triangles);
        let side = (width / GRID_CELL_SIZE) as usize;
        // Do not create a large table for sparse or empty windows. At radius
        // one this is at most 96 × 96 temporary Vec headers (216 KiB on ARM64).
        let side = if side.checked_mul(side).is_some_and(|count| count <= triangles) {
            side
        } else {
            0
        };
        Self {
            collider,
            origin: ((min_x / GRID_CELL_SIZE).floor() as i32, (min_y / GRID_CELL_SIZE).floor() as i32),
            side,
            buckets: vec![Vec::new(); side * side],
        }
    }

    pub(crate) fn set_ref_disabled(&mut self, id: u32, disabled: bool) {
        self.collider.set_ref_disabled(id, disabled);
    }

    pub(crate) fn add_triangle_tagged(&mut self, v0: Vec3, v1: Vec3, v2: Vec3, mat: u8, id: u32) {
        let Self { collider, origin, side, buckets } = self;
        let side = *side;
        collider.add_indexed(v0, v1, v2, mat, id, |c, x, y, index| {
            let dx = x.wrapping_sub(origin.0) as usize;
            let dy = y.wrapping_sub(origin.1) as usize;
            if dx < side && dy < side {
                buckets[dy * side + dx].push(index);
            } else {
                c.grid.entry((x, y)).or_default().push(index);
            }
        });
    }

    pub(crate) fn finish(mut self, terrain: TerrainHeightMap) -> SpatialCollider {
        let grid = &mut self.collider.grid;
        grid.reserve(self.buckets.iter().filter(|list| !list.is_empty()).count());
        for (i, list) in self.buckets.into_iter().enumerate() {
            if !list.is_empty() {
                let x = self.origin.0.wrapping_add((i % self.side) as i32);
                let y = self.origin.1.wrapping_add((i / self.side) as i32);
                grid.insert((x, y), list);
            }
        }
        self.collider.set_terrain(terrain);
        self.collider
    }
}

impl SpatialCollider {
    pub fn set_terrain(&mut self, terrain: TerrainHeightMap) {
        self.terrain = terrain;
    }

    pub fn terrain(&self) -> &TerrainHeightMap {
        &self.terrain
    }

    #[inline]
    pub fn min_z(&self) -> Option<f32> {
        self.min_z
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    pub fn large_triangle_count(&self) -> usize {
        self.large_tris.len()
    }

    pub fn raw_triangles(&self) -> &[ColliderTri] {
        &self.triangles
    }

    /// Membership is independent of Enable/Disable. Destroy can switch off
    /// solid collision while a loaded object still has timed damage stages.
    pub fn has_tagged_triangles(&self, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        self.tagged_refs.get_or_init(|| {
            let mut owners = HashSet::new();
            let mut previous = 0;
            for tri in &self.triangles {
                let id = tri.refr_form_id;
                if id == 0 || id == previous {
                    continue;
                }
                // The bulk constructors also accept precomputed triangles.
                let area = tri.v1.sub(tri.v0).cross(tri.v2.sub(tri.v0)).length();
                if area.is_finite() && area > 1e-6 {
                    owners.insert(id);
                    previous = id;
                }
            }
            owners
        }).contains(&id)
    }

    pub fn raw_grid(&self) -> &HashMap<(i32, i32), Vec<u32>> {
        &self.grid
    }

    /// Toggle solid collision for all triangles tagged with `refr_id` (`0` is ignored).
    #[inline]
    pub fn set_ref_disabled(&mut self, refr_id: u32, disabled: bool) {
        if refr_id == 0 {
            return;
        }
        if disabled {
            self.disabled_refs.insert(refr_id);
        } else {
            self.disabled_refs.remove(&refr_id);
        }
    }

    #[inline]
    pub fn is_ref_disabled(&self, refr_id: u32) -> bool {
        refr_id != 0 && self.disabled_refs.contains(&refr_id)
    }

    pub fn clear_disabled_refs(&mut self) {
        self.disabled_refs.clear();
    }

    pub fn from_raw(
        triangles: Vec<ColliderTri>,
        grid: HashMap<(i32, i32), Vec<u32>>,
        terrain: TerrainHeightMap,
    ) -> Self {
        let mut large_tris = Vec::new();
        let mut min_z: Option<f32> = None;
        for (i, tri) in triangles.iter().enumerate() {
            if tri.min_z.is_finite() {
                min_z = Some(min_z.map_or(tri.min_z, |m| m.min(tri.min_z)));
            }
            let gx0 = (tri.min_x / GRID_CELL_SIZE).floor() as i32;
            let gx1 = (tri.max_x / GRID_CELL_SIZE).floor() as i32;
            let gy0 = (tri.min_y / GRID_CELL_SIZE).floor() as i32;
            let gy1 = (tri.max_y / GRID_CELL_SIZE).floor() as i32;
            if (gx1 - gx0) > 64 || (gy1 - gy0) > 64 {
                large_tris.push(i as u32);
            }
        }
        Self {
            triangles,
            tagged_refs: OnceLock::new(),
            grid,
            large_tris,
            disabled_refs: HashSet::new(),
            min_z,
            terrain,
        }
    }

    /// Pre-reserve capacity for upcoming [`add_triangle`] calls (avoids reallocations on `.obcell` v17 load).
    pub fn reserve_triangles(&mut self, additional: usize) {
        self.triangles.reserve(additional);
    }

    /// Build a `SpatialCollider` directly from precomputed triangles and terrain by indexing the
    /// 2D uniform spatial hash grid in one linear pass (used when decoding `.obcell` v17 without
    /// storing redundant grid buckets on disk).
    pub fn from_triangles_and_terrain(
        triangles: Vec<ColliderTri>,
        terrain: TerrainHeightMap,
    ) -> Self {
        let mut grid: HashMap<(i32, i32), Vec<u32>> =
            HashMap::with_capacity((triangles.len() / 16).max(16));
        let mut large_tris = Vec::new();
        let mut min_z: Option<f32> = None;
        for (i, tri) in triangles.iter().enumerate() {
            if tri.min_z.is_finite() {
                min_z = Some(min_z.map_or(tri.min_z, |m| m.min(tri.min_z)));
            }
            let gx0 = (tri.min_x / GRID_CELL_SIZE).floor() as i32;
            let gx1 = (tri.max_x / GRID_CELL_SIZE).floor() as i32;
            let gy0 = (tri.min_y / GRID_CELL_SIZE).floor() as i32;
            let gy1 = (tri.max_y / GRID_CELL_SIZE).floor() as i32;
            let idx = i as u32;
            if (gx1 - gx0) > 64 || (gy1 - gy0) > 64 {
                large_tris.push(idx);
                continue;
            }
            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    grid.entry((gx, gy)).or_default().push(idx);
                }
            }
        }
        Self {
            triangles,
            tagged_refs: OnceLock::new(),
            grid,
            large_tris,
            disabled_refs: HashSet::new(),
            min_z,
            terrain,
        }
    }

    #[inline]
    pub fn add_triangle(&mut self, v0: Vec3, v1: Vec3, v2: Vec3) {
        self.add_triangle_tagged(v0, v1, v2, 0, 0);
    }

    pub fn add_triangle_tagged(
        &mut self,
        v0: Vec3,
        v1: Vec3,
        v2: Vec3,
        havok_material: u8,
        refr_form_id: u32,
    ) {
        self.add_indexed(v0, v1, v2, havok_material, refr_form_id, |c, x, y, index| {
            c.grid.entry((x, y)).or_default().push(index);
        });
    }

    // Both builders assign the same triangle IDs, normals and grid coverage.
    fn add_indexed(
        &mut self,
        v0: Vec3,
        v1: Vec3,
        v2: Vec3,
        havok_material: u8,
        refr_form_id: u32,
        mut insert: impl FnMut(&mut Self, i32, i32, u32),
    ) {
        let e1 = v1.sub(v0);
        let e2 = v2.sub(v0);
        let cross = e1.cross(e2);
        let area2 = cross.length();
        if !area2.is_finite() || area2 < 1e-2 {
            return;
        }
        let normal = cross.scale(1.0 / area2);
        let min_x = v0.x.min(v1.x).min(v2.x);
        let max_x = v0.x.max(v1.x).max(v2.x);
        let min_y = v0.y.min(v1.y).min(v2.y);
        let max_y = v0.y.max(v1.y).max(v2.y);
        let min_z = v0.z.min(v1.z).min(v2.z);
        let max_z = v0.z.max(v1.z).max(v2.z);
        if !(min_x.is_finite()
            && max_x.is_finite()
            && min_y.is_finite()
            && max_y.is_finite()
            && min_z.is_finite()
            && max_z.is_finite())
        {
            return;
        }

        // This is the sole in-place append path. Keep an already queried
        // collider coherent without rescanning on each subsequent append.
        if refr_form_id != 0 {
            if let Some(owners) = self.tagged_refs.get_mut() {
                owners.insert(refr_form_id);
            }
        }
        let idx = self.triangles.len() as u32;
        self.min_z = Some(self.min_z.map_or(min_z, |m| m.min(min_z)));
        self.triangles.push(ColliderTri {
            v0,
            v1,
            v2,
            normal,
            min_x,
            max_x,
            min_y,
            max_y,
            min_z,
            max_z,
            havok_material,
            refr_form_id,
        });

        let gx0 = (min_x / GRID_CELL_SIZE).floor() as i32;
        let gx1 = (max_x / GRID_CELL_SIZE).floor() as i32;
        let gy0 = (min_y / GRID_CELL_SIZE).floor() as i32;
        let gy1 = (max_y / GRID_CELL_SIZE).floor() as i32;
        if (gx1 - gx0) > 64 || (gy1 - gy0) > 64 {
            self.large_tris.push(idx);
            return;
        }
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                insert(self, gx, gy, idx);
            }
        }
    }

    /// Sample the highest walkable surface (terrain or mesh triangle) at `(x, y)` whose Z lies
    /// within `[max_z - max_drop, max_z]`. Uses a 5-point foot footprint to bridge tiny mesh seams.
    #[inline]
    pub fn ground_height_below(
        &self,
        x: f32,
        y: f32,
        max_z: f32,
        max_drop: f32,
    ) -> Option<(f32, Vec3)> {
        self.ground_height_below_with_mat(x, y, max_z, max_drop)
            .map(|(z, n, _)| (z, n))
    }

    /// Like [`ground_height_below`], also returning the FNV `HavokMaterial` byte (`2` = Dirt for terrain).
    pub fn ground_height_below_with_mat(
        &self,
        x: f32,
        y: f32,
        max_z: f32,
        max_drop: f32,
    ) -> Option<(f32, Vec3, u8)> {
        let min_z = max_z - max_drop;
        let mut best: Option<(f32, Vec3, u8)> = None;

        // 1. Continuous terrain heightfield (reject overly steep cliffs so player can't walk up vertical walls)
        if let Some(th) = self.terrain.sample(x, y) {
            if th <= max_z && th >= min_z {
                let n = self.terrain.sample_normal(x, y).unwrap_or(Vec3::Z);
                if n.z >= WALKABLE_NORMAL_Z {
                    best = Some((th, n, 2)); // Default terrain material: Dirt
                }
            }
        }

        // 2. Walkable mesh triangles across small foot footprint
        let r = 8.0f32;
        let probes = [
            (x, y),
            (x + r, y),
            (x - r, y),
            (x, y + r),
            (x, y - r),
        ];

        let gx0 = ((x - r) / GRID_CELL_SIZE).floor() as i32;
        let gx1 = ((x + r) / GRID_CELL_SIZE).floor() as i32;
        let gy0 = ((y - r) / GRID_CELL_SIZE).floor() as i32;
        let gy1 = ((y + r) / GRID_CELL_SIZE).floor() as i32;
        let need_dedup = gx0 != gx1 || gy0 != gy1 || !self.large_tris.is_empty();
        let mut seen = SeenTris::new();

        let mut test_tri = |ti: u32, best: &mut Option<(f32, Vec3, u8)>| {
            if need_dedup && !seen.insert(ti) {
                return;
            }
            let tri = &self.triangles[ti as usize];
            if self.is_ref_disabled(tri.refr_form_id) {
                return;
            }
            // Havok `hkPackedNiTriStripsData` floor quads are two-sided (unflipped strip triangles
            // routinely carry `-Z` normals). Ceilings above the player are already excluded by
            // `max_z` and headroom checks in `step()`.
            if tri.normal.z.abs() < WALKABLE_NORMAL_Z {
                return;
            }
            if tri.min_z > max_z || tri.max_z < min_z {
                return;
            }
            if tri.max_x < x - r || tri.min_x > x + r || tri.max_y < y - r || tri.min_y > y + r {
                return;
            }
            for &(px, py) in &probes {
                if let Some(z) = eval_triangle_z_at_xy(tri, px, py) {
                    if z <= max_z && z >= min_z && best.map(|(bz, _, _)| z > bz).unwrap_or(true) {
                        let up_normal = if tri.normal.z < 0.0 {
                            tri.normal.scale(-1.0)
                        } else {
                            tri.normal
                        };
                        *best = Some((z, up_normal, tri.havok_material));
                    }
                }
            }
        };

        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                if let Some(list) = self.grid.get(&(gx, gy)) {
                    for &ti in list {
                        test_tri(ti, &mut best);
                    }
                }
            }
        }
        for &ti in &self.large_tris {
            test_tri(ti, &mut best);
        }

        best
    }

    /// Find the lowest ceiling triangle above `(x, y, start_z)` within `max_rise`.
    pub fn ceiling_height_above(&self, x: f32, y: f32, start_z: f32, max_rise: f32) -> Option<f32> {
        let max_z = start_z + max_rise;
        let gx = (x / GRID_CELL_SIZE).floor() as i32;
        let gy = (y / GRID_CELL_SIZE).floor() as i32;
        let mut best: Option<f32> = None;
        let check_list = |list: &[u32], best: &mut Option<f32>| {
            for &ti in list {
                let tri = &self.triangles[ti as usize];
                if self.is_ref_disabled(tri.refr_form_id) {
                    continue;
                }
                if tri.normal.z.abs() < 0.5 || tri.max_z < start_z || tri.min_z > max_z {
                    continue;
                }
                if tri.max_x < x || tri.min_x > x || tri.max_y < y || tri.min_y > y {
                    continue;
                }
                if let Some(z) = eval_triangle_z_at_xy(tri, x, y) {
                    if z >= start_z && z <= max_z {
                        *best = Some(best.map(|b| b.min(z)).unwrap_or(z));
                    }
                }
            }
        };
        if let Some(list) = self.grid.get(&(gx, gy)) {
            check_list(list, &mut best);
        }
        if !self.large_tris.is_empty() {
            check_list(&self.large_tris, &mut best);
        }
        best
    }

    /// Multi-point (center + 4 compass offsets at `0.7 * radius`) ceiling check for a capsule.
    pub fn ceiling_height_above_capsule(
        &self,
        x: f32,
        y: f32,
        radius: f32,
        start_z: f32,
        max_rise: f32,
    ) -> Option<f32> {
        let off = radius * 0.7;
        let pts = [(x, y), (x + off, y), (x - off, y), (x, y + off), (x, y - off)];
        let mut lowest: Option<f32> = None;
        for (px, py) in pts {
            if let Some(cz) = self.ceiling_height_above(px, py, start_z, max_rise) {
                lowest = Some(lowest.map(|b| b.min(cz)).unwrap_or(cz));
            }
        }
        lowest
    }

    /// Resolve horizontal capsule penetration against solid walls/obstacles above `foot_z + step_height`
    /// using exact vertical segment-vs-triangle closest-point pushout.
    pub fn resolve_capsule_horizontal(
        &self,
        mut pos: Vec3,
        radius: f32,
        height: f32,
        step_height: f32,
    ) -> Vec3 {
        let cap_min_z = pos.z + step_height;
        let cap_max_z = pos.z + height;
        let seg_b_z = (pos.z + height - radius).max(cap_min_z);
        let seg_a_z = (cap_min_z + 1.0).min(seg_b_z);
        let r2 = radius * radius;
        let mut seen = SeenTris::new();

        for _iter in 0..4 {
            let mut moved = false;
            let gx0 = ((pos.x - radius) / GRID_CELL_SIZE).floor() as i32;
            let gx1 = ((pos.x + radius) / GRID_CELL_SIZE).floor() as i32;
            let gy0 = ((pos.y - radius) / GRID_CELL_SIZE).floor() as i32;
            let gy1 = ((pos.y + radius) / GRID_CELL_SIZE).floor() as i32;
            let need_dedup = gx0 != gx1 || gy0 != gy1 || !self.large_tris.is_empty();
            if need_dedup {
                seen.clear();
            }

            let mut test_tri = |ti: u32, pos: &mut Vec3, moved: &mut bool| {
                if need_dedup && !seen.insert(ti) {
                    return;
                }
                let tri = &self.triangles[ti as usize];
                if self.is_ref_disabled(tri.refr_form_id) {
                    return;
                }
                if tri.max_z <= cap_min_z || tri.min_z >= cap_max_z {
                    return;
                }
                if tri.max_x < pos.x - radius
                    || tri.min_x > pos.x + radius
                    || tri.max_y < pos.y - radius
                    || tri.min_y > pos.y + radius
                {
                    return;
                }
                // Walkable floors & ceilings are handled vertically; align threshold with WALKABLE_NORMAL_Z.
                if tri.normal.z.abs() >= WALKABLE_NORMAL_Z {
                    return;
                }
                let seg_a = Vec3::new(pos.x, pos.y, seg_a_z);
                let seg_b = Vec3::new(pos.x, pos.y, seg_b_z);
                let (ps, pt) = closest_points_segment_triangle(seg_a, seg_b, tri.v0, tri.v1, tri.v2);
                let diff = ps.sub(pt);
                let dist_sq = diff.length_sq();
                if dist_sq < r2 {
                    let dist = dist_sq.sqrt();
                    let pen = radius - dist;
                    let (nx, ny) = if dist > 1e-4 {
                        let hlen = (diff.x * diff.x + diff.y * diff.y).sqrt();
                        if hlen > 1e-4 {
                            (diff.x / hlen, diff.y / hlen)
                        } else {
                            let nh = (tri.normal.x * tri.normal.x + tri.normal.y * tri.normal.y).sqrt();
                            if nh > 1e-4 {
                                (tri.normal.x / nh, tri.normal.y / nh)
                            } else {
                                return;
                            }
                        }
                    } else {
                        let nh = (tri.normal.x * tri.normal.x + tri.normal.y * tri.normal.y).sqrt();
                        if nh > 1e-4 {
                            (tri.normal.x / nh, tri.normal.y / nh)
                        } else {
                            return;
                        }
                    };
                    let push = pen.min(radius);
                    pos.x += nx * push;
                    pos.y += ny * push;
                    *moved = true;
                }
            };

            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    if let Some(list) = self.grid.get(&(gx, gy)) {
                        for &ti in list {
                            test_tri(ti, &mut pos, &mut moved);
                        }
                    }
                }
            }
            for &ti in &self.large_tris {
                test_tri(ti, &mut pos, &mut moved);
            }
            if !moved {
                break;
            }
        }
        pos
    }

    /// Substep a horizontal capsule displacement `(dx, dy)` and reject any step whose
    /// center crosses a solid wall triangle. Prevents large separation impulses (e.g.
    /// actor-vs-player cylinder pushout) from jumping across thin single-sided walls
    /// into interior void.
    pub fn slide_capsule_horizontal(
        &self,
        start: Vec3,
        dx: f32,
        dy: f32,
        radius: f32,
        height: f32,
        step_height: f32,
    ) -> Vec3 {
        let total = dx.hypot(dy);
        if !total.is_finite() || total <= 1e-5 {
            return start;
        }
        let max_sub = (radius * 0.25).clamp(2.0, 6.0);
        let steps = (total / max_sub).ceil().clamp(1.0, 32.0) as usize;
        let sdx = dx / steps as f32;
        let sdy = dy / steps as f32;
        let probe_z_low = step_height + 4.0;
        let probe_z_mid = (height * 0.5).max(probe_z_low);
        let mut cur = start;
        for _ in 0..steps {
            let cand = Vec3::new(cur.x + sdx, cur.y + sdy, cur.z);
            let res = self.resolve_capsule_horizontal(cand, radius, height, step_height);
            let mx = res.x - cur.x;
            let my = res.y - cur.y;
            let md = mx.hypot(my);
            if md <= 1e-4 {
                break;
            }
            let dir = Vec3::new(mx / md, my / md, 0.0);
            let crossed_wall = [probe_z_low, probe_z_mid].into_iter().any(|z_off| {
                self.raycast_hit(Vec3::new(cur.x, cur.y, cur.z + z_off), dir, md + 0.5)
                    .is_some_and(|(_, n, _)| n.z.abs() < WALKABLE_NORMAL_Z)
            });
            if crossed_wall {
                break;
            }
            cur.x = res.x;
            cur.y = res.y;
        }
        cur
    }

    /// Cast a ray from `origin` along unit `dir` up to `max_dist`, returning the nearest hit
    /// distance against solid collider triangles and exterior `LAND` terrain.
    pub fn raycast_distance(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<f32> {
        self.raycast_hit(origin, dir, max_dist).map(|(_, _, t)| t)
    }

    /// Cast a ray from `origin` along unit `dir` up to `max_dist`, returning
    /// `(hit_point, surface_normal, t)` against solid collider triangles and exterior `LAND` terrain.
    /// The returned `surface_normal` is unit-length and oriented against `dir` (`normal.dot(dir) <= 0`).
    #[inline]
    pub fn raycast_hit(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<(Vec3, Vec3, f32)> {
        self.raycast_hit_with_mat(origin, dir, max_dist)
            .map(|(p, n, t, _)| (p, n, t))
    }

    /// Like [`raycast_hit`], also returning the FNV `HavokMaterial` byte (`2` = Dirt for terrain).
    pub fn raycast_hit_with_mat(
        &self,
        origin: Vec3,
        dir: Vec3,
        max_dist: f32,
    ) -> Option<(Vec3, Vec3, f32, u8)> {
        self.raycast_surface(origin, dir, max_dist)
            .map(|hit| (hit.point, hit.normal, hit.distance, hit.material))
    }

    /// Keep the owning reference from the winning triangle. The same hit is
    /// used for visibility, script events, trajectory termination and effects.
    pub fn raycast_surface(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<SurfaceHit> {
        if !max_dist.is_finite() || max_dist <= 0.0 {
            return None;
        }
        let mut best = max_dist;
        let mut best_normal = Vec3::Z;
        let mut best_mat = 0u8;
        let mut best_ref = 0;
        let mut hit_any = false;
        let mut seen = SeenTris::new();

        // 1. March 2D uniform grid cells along XY projection of the ray.
        let mut gx = (origin.x / GRID_CELL_SIZE).floor() as i32;
        let mut gy = (origin.y / GRID_CELL_SIZE).floor() as i32;
        let end_p = origin.add(dir.scale(max_dist));
        let end_gx = (end_p.x / GRID_CELL_SIZE).floor() as i32;
        let end_gy = (end_p.y / GRID_CELL_SIZE).floor() as i32;

        let step_x = if dir.x > 0.0 { 1 } else if dir.x < 0.0 { -1 } else { 0 };
        let step_y = if dir.y > 0.0 { 1 } else if dir.y < 0.0 { -1 } else { 0 };

        let mut t_max_x = if step_x > 0 {
            (((gx + 1) as f32 * GRID_CELL_SIZE) - origin.x) / dir.x
        } else if step_x < 0 {
            ((gx as f32 * GRID_CELL_SIZE) - origin.x) / dir.x
        } else {
            f32::INFINITY
        };
        let mut t_max_y = if step_y > 0 {
            (((gy + 1) as f32 * GRID_CELL_SIZE) - origin.y) / dir.y
        } else if step_y < 0 {
            ((gy as f32 * GRID_CELL_SIZE) - origin.y) / dir.y
        } else {
            f32::INFINITY
        };
        let t_delta_x = if step_x != 0 {
            GRID_CELL_SIZE / dir.x.abs()
        } else {
            f32::INFINITY
        };
        let t_delta_y = if step_y != 0 {
            GRID_CELL_SIZE / dir.y.abs()
        } else {
            f32::INFINITY
        };
        let need_dedup = gx != end_gx || gy != end_gy || !self.large_tris.is_empty();

        let mut t_cell_enter = 0.0f32;
        for _ in 0..256 {
            if t_cell_enter > best {
                break;
            }
            if let Some(list) = self.grid.get(&(gx, gy)) {
                for &ti in list {
                    if need_dedup && !seen.insert(ti) {
                        continue;
                    }
                    let tri = &self.triangles[ti as usize];
                    if self.is_ref_disabled(tri.refr_form_id) {
                        continue;
                    }
                    if let Some(t) = ray_triangle_hit(origin, dir, tri.v0, tri.v1, tri.v2, best) {
                        if t < best {
                            best = t;
                            best_normal = if tri.normal.dot(dir) > 0.0 {
                                tri.normal.scale(-1.0)
                            } else {
                                tri.normal
                            };
                            best_mat = tri.havok_material;
                            best_ref = tri.refr_form_id;
                            hit_any = true;
                        }
                    }
                }
            }
            if gx == end_gx && gy == end_gy {
                break;
            }
            if t_max_x < t_max_y {
                t_cell_enter = t_max_x;
                t_max_x += t_delta_x;
                gx += step_x;
            } else {
                t_cell_enter = t_max_y;
                t_max_y += t_delta_y;
                gy += step_y;
            }
        }
        for &ti in &self.large_tris {
            if need_dedup && !seen.insert(ti) {
                continue;
            }
            let tri = &self.triangles[ti as usize];
            if self.is_ref_disabled(tri.refr_form_id) {
                continue;
            }
            if let Some(t) = ray_triangle_hit(origin, dir, tri.v0, tri.v1, tri.v2, best) {
                if t < best {
                    best = t;
                    best_normal = if tri.normal.dot(dir) > 0.0 {
                        tri.normal.scale(-1.0)
                    } else {
                        tri.normal
                    };
                    best_mat = tri.havok_material;
                    best_ref = tri.refr_form_id;
                    hit_any = true;
                }
            }
        }

        // 2. Check terrain heightfield crossing along ray up to `best` (including endpoint `best`).
        if !self.terrain.is_empty() {
            let step = 24.0f32.min(best.max(0.5));
            let mut prev_t = 0.0f32;
            let mut t = 0.0f32;
            loop {
                let sample_t = t.min(best);
                let p = origin.add(dir.scale(sample_t));
                if let Some(tz) = self.terrain.sample(p.x, p.y) {
                    if p.z <= tz {
                        let mut lo = prev_t;
                        let mut hi = sample_t;
                        for _ in 0..7 {
                            let mid = 0.5 * (lo + hi);
                            let mp = origin.add(dir.scale(mid));
                            if self
                                .terrain
                                .sample(mp.x, mp.y)
                                .map(|z| mp.z <= z)
                                .unwrap_or(false)
                            {
                                hi = mid;
                            } else {
                                lo = mid;
                            }
                        }
                        if hi <= best {
                            let hp = origin.add(dir.scale(hi));
                            best = hi;
                            let tn = self.terrain.sample_normal(hp.x, hp.y).unwrap_or(Vec3::Z);
                            best_normal = if tn.dot(dir) > 0.0 { tn.scale(-1.0) } else { tn };
                            best_mat = 2;
                            best_ref = 0;
                            hit_any = true;
                        }
                        break;
                    }
                }
                if sample_t >= best {
                    break;
                }
                prev_t = sample_t;
                t += step;
            }
        }

        if hit_any {
            let n = best_normal.normalize_or_z();
            Some(SurfaceHit {
                point: origin.add(dir.scale(best)), normal: n, distance: best, material: best_mat,
                reference: (best_ref != 0).then_some(best_ref),
            })
        } else {
            None
        }
    }

    /// Sweep a small sphere of `radius` from `origin` along unit `dir` up to `max_dist`,
    /// returning `(contact_point, surface_normal, center_t)` against scene triangles & terrain.
    pub fn sphere_sweep(
        &self,
        origin: Vec3,
        dir: Vec3,
        max_dist: f32,
        radius: f32,
    ) -> Option<(Vec3, Vec3, f32)> {
        let r = radius.max(0.0);
        let mut best: Option<(Vec3, Vec3, f32)> = None;
        if let Some((pt, n, t)) = self.raycast_hit(origin, dir, max_dist + r) {
            let center_t = (t - r).clamp(0.0, max_dist);
            best = Some((pt, n, center_t));
        }
        if r > 0.25 && max_dist > 0.0 {
            let end_p = origin.add(dir.scale(max_dist));
            let min_x = origin.x.min(end_p.x) - r;
            let max_x = origin.x.max(end_p.x) + r;
            let min_y = origin.y.min(end_p.y) - r;
            let max_y = origin.y.max(end_p.y) + r;
            let min_z = origin.z.min(end_p.z) - r;
            let max_z = origin.z.max(end_p.z) + r;
            let gx0 = (min_x / GRID_CELL_SIZE).floor() as i32;
            let gx1 = (max_x / GRID_CELL_SIZE).floor() as i32;
            let gy0 = (min_y / GRID_CELL_SIZE).floor() as i32;
            let gy1 = (max_y / GRID_CELL_SIZE).floor() as i32;
            let r2 = r * r;
            let need_dedup = gx0 != gx1 || gy0 != gy1 || !self.large_tris.is_empty();
            let mut seen = SeenTris::new();
            // Sample sphere against triangles at end position (catching grazing corner/edge contacts).
            let limit_t = best.map(|(_, _, t)| t).unwrap_or(max_dist);
            let test_p = origin.add(dir.scale(limit_t));
            let mut test_tri = |ti: u32, best: &mut Option<(Vec3, Vec3, f32)>| {
                if need_dedup && !seen.insert(ti) {
                    return;
                }
                let tri = &self.triangles[ti as usize];
                if self.is_ref_disabled(tri.refr_form_id) {
                    return;
                }
                if tri.max_x < min_x
                    || tri.min_x > max_x
                    || tri.max_y < min_y
                    || tri.min_y > max_y
                    || tri.max_z < min_z
                    || tri.min_z > max_z
                {
                    return;
                }
                let cp = closest_point_on_triangle(test_p, tri.v0, tri.v1, tri.v2);
                let diff = test_p.sub(cp);
                let d2 = diff.length_sq();
                if d2 < r2 && d2 > 1e-8 {
                    let d = d2.sqrt();
                    let n = diff.scale(1.0 / d);
                    if n.dot(dir) < 0.05 {
                        let pen = r - d;
                        let denom = (-n.dot(dir)).max(0.25);
                        let ct = (limit_t - pen / denom).clamp(0.0, limit_t);
                        if best.map(|(_, _, bt)| ct < bt).unwrap_or(true) {
                            *best = Some((cp, n, ct));
                        }
                    }
                }
            };
            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    if let Some(list) = self.grid.get(&(gx, gy)) {
                        for &ti in list {
                            test_tri(ti, &mut best);
                        }
                    }
                }
            }
            for &ti in &self.large_tris {
                test_tri(ti, &mut best);
            }
            // Terrain sphere contact at sweep end
            let check_t = best.map(|(_, _, t)| t).unwrap_or(max_dist);
            let tp = origin.add(dir.scale(check_t));
            if let Some(tz) = self.terrain.sample(tp.x, tp.y) {
                if tp.z - r <= tz {
                    let tn = self.terrain.sample_normal(tp.x, tp.y).unwrap_or(Vec3::Z);
                    let denom = (-dir.z).max(0.25);
                    let ct = (check_t - (tz + r - tp.z) / denom).clamp(0.0, check_t);
                    if best.map(|(_, _, bt)| ct <= bt).unwrap_or(true) {
                        let hp = Vec3::new(tp.x, tp.y, tz);
                        best = Some((hp, tn.normalize_or_z(), ct));
                    }
                }
            }
        }
        best
    }
}

/// Möller–Trumbore ray-triangle intersection returning distance `t` in `(0.001, max_t]`.
fn ray_triangle_hit(
    origin: Vec3,
    dir: Vec3,
    v0: Vec3,
    v1: Vec3,
    v2: Vec3,
    max_t: f32,
) -> Option<f32> {
    let e1 = v1.sub(v0);
    let e2 = v2.sub(v0);
    let pvec = dir.cross(e2);
    let det = e1.dot(pvec);
    if det.abs() < 1e-6 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = origin.sub(v0);
    let u = tvec.dot(pvec) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let qvec = tvec.cross(e1);
    let v = dir.dot(qvec) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(qvec) * inv_det;
    if t > 1e-3 && t <= max_t {
        Some(t)
    } else {
        None
    }
}

/// Raycast from `origin` along unit `dir` up to `max_dist` against a list of AABBs,
/// returning `(index, distance)` for the closest hit.
pub fn raycast_aabbs(
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
    aabbs: &[Aabb],
    expand_margin: f32,
) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (idx, aabb) in aabbs.iter().enumerate() {
        let box_hit = if expand_margin > 0.0 {
            aabb.expanded(expand_margin)
                .intersects_ray(origin, dir, max_dist)
        } else {
            aabb.intersects_ray(origin, dir, max_dist)
        };
        if let Some(t) = box_hit {
            let better = match best {
                Some((_, bt)) => t < bt,
                None => true,
            };
            if better {
                best = Some((idx, t));
            }
        }
    }
    best
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MoveInput {
    pub forward: f32,
    pub strafe: f32,
    pub fly_vertical: f32,
    pub sprint: bool,
    pub crouch: bool,
    pub jump_pressed: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PlayerController {
    pub foot_pos: Vec3,
    pub vel: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub walk_mode: bool,
    pub grounded: bool,
    pub crouching: bool,
    pub distance_walked: f32,
    /// True when the Courier is sitting on a `FURN` chair/bench/stool.
    pub is_seated: bool,
    /// Smooth seated eye-height Z while `is_seated == true`.
    pub seat_eye_z: f32,
    /// Standing foot position saved before sitting so standing back up never clips into chair geometry.
    pub saved_stand_foot: Vec3,
    /// Last grounded foot position for interior void fall-through recovery.
    pub last_safe_foot: Vec3,
    /// Number of interior fall-through recoveries since spawn.
    pub void_recoveries: u32,
    /// FNV `HavokMaterial` byte of the surface currently supporting the player (0=Stone, 2=Dirt, 5=Metal, 9=Wood).
    pub ground_material: u8,
    /// Positive downward impact speed (u/s) recorded on the tick of landing from a fall (0.0 otherwise or when swimming).
    pub landed_impact_speed: f32,
    /// True while swimming inside a water volume (`submerged_depth >= 68`, exit hysteresis `< 56`).
    pub is_swimming: bool,
    /// True while camera eye lies below the active water surface.
    pub is_underwater: bool,
    /// Depth of `foot_pos.z` below the active water surface (`0.0` when dry).
    pub submerged_depth: f32,
    /// Optional `WATR` FormID of the active water volume.
    pub water_id: Option<u32>,
    /// Active water surface Z supplied before `step()` via [`set_water_surface`].
    water_surface_z: Option<f32>,
}

impl PlayerController {
    /// Spawn a player in Walk mode (default) grounded cleanly onto the floor/terrain below `hint_eye_or_foot`.
    /// When `is_foot_pos` is true, `pos` is treated as foot coordinates (e.g. `XTEL` destination or `COCMarkerHeading`);
    /// otherwise `pos` is treated as an eye-height camera spawn and shifted down by `PLAYER_STAND_EYE`.
    pub fn spawn_grounded(
        pos: Vec3,
        yaw_deg: f32,
        pitch_deg: f32,
        is_foot_pos: bool,
        walk_mode: bool,
        collider: &SpatialCollider,
    ) -> Self {
        let mut foot = if is_foot_pos {
            pos
        } else {
            Vec3::new(pos.x, pos.y, pos.z - PLAYER_STAND_EYE)
        };

        let mut grounded = false;
        let mut ground_material = 0u8;
        if walk_mode {
            // Probe downward from +48u first (below crouch headroom 72u so two-sided low ceilings
            // above the player cannot be snapped onto), falling back to +96u only if nothing hits.
            if let Some((gz, _, mat)) = collider
                .ground_height_below_with_mat(foot.x, foot.y, foot.z + 48.0, 2048.0)
                .or_else(|| collider.ground_height_below_with_mat(foot.x, foot.y, foot.z + 96.0, 2048.0))
            {
                foot.z = gz;
                ground_material = mat;
                grounded = true;
            } else if let Some(tz) = collider.terrain().sample(foot.x, foot.y) {
                foot.z = tz;
                ground_material = 2;
                grounded = true;
            }
        }

        Self {
            foot_pos: foot,
            vel: Vec3::ZERO,
            yaw_deg,
            pitch_deg,
            walk_mode,
            grounded,
            crouching: false,
            distance_walked: 0.0,
            is_seated: false,
            seat_eye_z: foot.z + PLAYER_STAND_EYE,
            saved_stand_foot: foot,
            last_safe_foot: foot,
            void_recoveries: 0,
            ground_material,
            landed_impact_speed: 0.0,
            is_swimming: false,
            is_underwater: false,
            submerged_depth: 0.0,
            water_id: None,
            water_surface_z: None,
        }
    }

    /// Supply the active water plane `(height_z, water_form_id)` at the player's current XY before calling `step()`.
    #[inline]
    pub fn set_water_surface(&mut self, surface: Option<(f32, Option<u32>)>) {
        match surface {
            Some((z, wid)) => {
                self.water_surface_z = Some(z);
                self.water_id = wid;
            }
            None => {
                self.water_surface_z = None;
                self.water_id = None;
            }
        }
    }

    /// Reset transient swim & fall-impact state (on teleport, cell load, new game, or respawn).
    #[inline]
    pub fn reset_water_and_fall(&mut self) {
        self.vel = Vec3::ZERO;
        self.landed_impact_speed = 0.0;
        self.is_swimming = false;
        self.is_underwater = false;
        self.submerged_depth = 0.0;
        self.water_id = None;
        self.water_surface_z = None;
    }

    /// Smoothly sit the player onto a `FURN` chair/bench/stool, lowering eye height to seated level
    /// and facing outward along the furniture orientation.
    pub fn sit_on(&mut self, seat_pos: Vec3, seat_rot_z: f32, seat_aabb: Aabb) {
        if !self.is_seated {
            self.saved_stand_foot = self.foot_pos;
        }
        self.is_seated = true;
        self.crouching = false;
        self.vel = Vec3::ZERO;
        let cx = if seat_aabb.is_valid() {
            0.5 * (seat_aabb.min.x + seat_aabb.max.x)
        } else {
            seat_pos.x
        };
        let cy = if seat_aabb.is_valid() {
            0.5 * (seat_aabb.min.y + seat_aabb.max.y)
        } else {
            seat_pos.y
        };
        let base_z = if seat_aabb.is_valid() {
            seat_aabb.min.z.min(seat_pos.z)
        } else {
            seat_pos.z
        };
        self.foot_pos = Vec3::new(cx, cy, base_z);
        // Seated eye height (~72u above floor, clearly below 108u standing height).
        self.seat_eye_z = base_z + 72.0;
        self.yaw_deg = seat_rot_z.to_degrees().rem_euclid(360.0);
        self.pitch_deg = -4.0;
    }

    /// Stand cleanly back up from a chair/bench to the saved standing position.
    pub fn stand_up(&mut self) {
        if !self.is_seated {
            return;
        }
        self.is_seated = false;
        self.foot_pos = self.saved_stand_foot;
        self.last_safe_foot = self.saved_stand_foot;
        self.vel = Vec3::ZERO;
    }

    pub fn eye_height(&self) -> f32 {
        if self.is_seated {
            (self.seat_eye_z - self.foot_pos.z).clamp(48.0, PLAYER_STAND_EYE - 16.0)
        } else if self.crouching {
            PLAYER_CROUCH_EYE
        } else {
            PLAYER_STAND_EYE
        }
    }

    pub fn capsule_height(&self) -> f32 {
        if self.crouching {
            PLAYER_CROUCH_HEIGHT
        } else {
            PLAYER_STAND_HEIGHT
        }
    }

    pub fn eye_pos(&self) -> Vec3 {
        if self.is_seated {
            Vec3::new(self.foot_pos.x, self.foot_pos.y, self.seat_eye_z)
        } else {
            Vec3::new(
                self.foot_pos.x,
                self.foot_pos.y,
                self.foot_pos.z + self.eye_height(),
            )
        }
    }

    pub fn forward_dir(&self) -> Vec3 {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.to_radians();
        Vec3::new(yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()).normalize_or_z()
    }

    pub fn toggle_walk_mode(&mut self, collider: &SpatialCollider) {
        self.walk_mode = !self.walk_mode;
        self.vel = Vec3::ZERO;
        if self.walk_mode {
            // If toggled back to walk near ground, snap softly if very close; otherwise fall under gravity.
            if let Some((gz, _)) =
                collider.ground_height_below(self.foot_pos.x, self.foot_pos.y, self.foot_pos.z + 32.0, 48.0)
            {
                self.foot_pos.z = gz;
                self.grounded = true;
            } else {
                self.grounded = false;
            }
        } else {
            self.grounded = false;
            self.crouching = false;
            self.is_swimming = false;
            self.is_underwater = false;
            self.submerged_depth = 0.0;
        }
    }

    /// Advance the player controller by `dt` seconds. Returns `true` if a footstep cadence crossed.
    pub fn step(
        &mut self,
        dt: f32,
        input: MoveInput,
        is_interior: bool,
        collider: &SpatialCollider,
    ) -> bool {
        let dt = dt.clamp(0.0001, 0.05);
        self.landed_impact_speed = 0.0;
        if !self.walk_mode {
            self.step_free_fly(dt, input, is_interior);
            return false;
        }

        let was_grounded = self.grounded;

        // Multi-point headroom check before uncrouching so the player cannot stand up inside a low ceiling.
        if input.crouch {
            self.crouching = true;
        } else if self.crouching {
            let can_stand = collider
                .ceiling_height_above_capsule(
                    self.foot_pos.x,
                    self.foot_pos.y,
                    PLAYER_RADIUS,
                    self.foot_pos.z + 16.0,
                    PLAYER_STAND_HEIGHT,
                )
                .map(|cz| cz >= self.foot_pos.z + PLAYER_STAND_HEIGHT - 2.0)
                .unwrap_or(true);
            if can_stand {
                self.crouching = false;
            }
        }
        let height = self.capsule_height();

        // Update water submersion & swim hysteresis (enter >= 68u, exit < 56u).
        self.submerged_depth = self
            .water_surface_z
            .map(|wz| (wz - self.foot_pos.z).max(0.0))
            .unwrap_or(0.0);
        if self.is_swimming {
            if self.submerged_depth < SWIM_EXIT_DEPTH {
                self.is_swimming = false;
            }
        } else if self.submerged_depth >= SWIM_ENTER_DEPTH {
            self.is_swimming = true;
            self.grounded = false;
            self.vel.z *= 0.25;
        }
        self.is_underwater = self
            .water_surface_z
            .map(|wz| wz > self.eye_pos().z)
            .unwrap_or(false);

        if self.is_swimming {
            if let Some(wz) = self.water_surface_z {
                self.step_swimming(dt, input, height, wz, collider);
                return false;
            }
        }

        // Horizontal movement vector on XY plane
        let yaw = self.yaw_deg.to_radians();
        let flat_fwd = Vec3::new(yaw.sin(), yaw.cos(), 0.0);
        let flat_right = Vec3::new(yaw.cos(), -yaw.sin(), 0.0);
        let mut wish = flat_fwd
            .scale(input.forward)
            .add(flat_right.scale(input.strafe));
        let wish_len = wish.length();
        if wish_len > 1.0 {
            wish = wish.scale(1.0 / wish_len);
        }

        let mut speed = PLAYER_WALK_SPEED;
        if input.sprint && !self.crouching {
            speed *= PLAYER_SPRINT_MULT;
        } else if self.crouching {
            speed *= PLAYER_CROUCH_MULT;
        }
        // Slight wading drag when ankle/waist deep in water.
        if self.submerged_depth > 18.0 {
            speed *= 0.78;
        }

        let desired_dx = wish.x * speed * dt;
        let desired_dy = wish.y * speed * dt;
        let desired_dist = (desired_dx * desired_dx + desired_dy * desired_dy).sqrt();

        // 1. Substepped horizontal movement with wall slide + step-up over stairs/porches
        if desired_dist > 1e-5 {
            let max_substep = PLAYER_RADIUS * 0.5;
            let n_steps = (desired_dist / max_substep).ceil().clamp(1.0, 16.0) as usize;
            let sub_dx = desired_dx / n_steps as f32;
            let sub_dy = desired_dy / n_steps as f32;
            let sub_dist = desired_dist / n_steps as f32;

            for _ in 0..n_steps {
                let flat_target = Vec3::new(
                    self.foot_pos.x + sub_dx,
                    self.foot_pos.y + sub_dy,
                    self.foot_pos.z,
                );
                let flat_resolved = collider.resolve_capsule_horizontal(
                    flat_target,
                    PLAYER_RADIUS,
                    height,
                    PLAYER_STEP_HEIGHT,
                );
                let flat_prog = ((flat_resolved.x - self.foot_pos.x).powi(2)
                    + (flat_resolved.y - self.foot_pos.y).powi(2))
                .sqrt();

                let mut chosen = flat_resolved;

                // If grounded and blocked or climbing stairs, test a stepped-up capsule.
                if self.grounded && flat_prog < sub_dist * 0.90 {
                    let stepped_target = Vec3::new(
                        self.foot_pos.x + sub_dx,
                        self.foot_pos.y + sub_dy,
                        self.foot_pos.z + PLAYER_STEP_HEIGHT,
                    );
                    let stepped_resolved = collider.resolve_capsule_horizontal(
                        stepped_target,
                        PLAYER_RADIUS,
                        height,
                        8.0,
                    );
                    let stepped_prog = ((stepped_resolved.x - self.foot_pos.x).powi(2)
                        + (stepped_resolved.y - self.foot_pos.y).powi(2))
                    .sqrt();

                    if stepped_prog > flat_prog + 0.25 {
                        // Check there's actually walkable ground on the step and multi-point headroom above it.
                        if let Some((step_gz, _, _)) = collider.ground_height_below_with_mat(
                            stepped_resolved.x,
                            stepped_resolved.y,
                            self.foot_pos.z + PLAYER_STEP_HEIGHT + 4.0,
                            PLAYER_STEP_HEIGHT + 8.0,
                        ) {
                            let ceiling_ok = collider
                                .ceiling_height_above_capsule(
                                    stepped_resolved.x,
                                    stepped_resolved.y,
                                    PLAYER_RADIUS,
                                    step_gz + 16.0,
                                    height,
                                )
                                .map(|cz| cz >= step_gz + height - 4.0)
                                .unwrap_or(true);
                            if ceiling_ok && step_gz >= self.foot_pos.z - 2.0 {
                                chosen = Vec3::new(stepped_resolved.x, stepped_resolved.y, step_gz);
                            }
                        }
                    }
                }

                let moved_xy = ((chosen.x - self.foot_pos.x).powi(2)
                    + (chosen.y - self.foot_pos.y).powi(2))
                .sqrt();
                self.foot_pos = chosen;
                if self.grounded {
                    self.distance_walked += moved_xy;
                }
                if moved_xy < 1e-4 {
                    break;
                }
            }
        }

        // 2. Jump & gravity
        if self.grounded && input.jump_pressed {
            self.vel.z = PLAYER_JUMP_SPEED;
            self.grounded = false;
        }
        if !self.grounded {
            self.vel.z = (self.vel.z + PLAYER_GRAVITY * dt).max(-2200.0);
        }

        let prev_z = self.foot_pos.z;
        let next_z = prev_z + self.vel.z * dt;
        let pre_land_vel_z = self.vel.z;

        // Multi-point ceiling clamp while rising
        if self.vel.z > 0.0 {
            if let Some(cz) = collider.ceiling_height_above_capsule(
                self.foot_pos.x,
                self.foot_pos.y,
                PLAYER_RADIUS,
                prev_z + height * 0.5,
                height * 0.5 + (next_z - prev_z) + 8.0,
            ) {
                if next_z + height > cz {
                    self.foot_pos.z = (cz - height).max(prev_z);
                    self.vel.z = 0.0;
                } else {
                    self.foot_pos.z = next_z;
                }
            } else {
                self.foot_pos.z = next_z;
            }
        } else {
            // Probe walkable floor from slightly above prev_z (to climb smooth slopes & stairs)
            let probe_top = prev_z + PLAYER_STEP_HEIGHT;
            let probe_drop = if self.grounded {
                PLAYER_STEP_HEIGHT * 2.2
            } else {
                PLAYER_STEP_HEIGHT + (prev_z - next_z).max(0.0) + 12.0
            };

            if let Some((gz, _normal, mat)) = collider.ground_height_below_with_mat(
                self.foot_pos.x,
                self.foot_pos.y,
                probe_top,
                probe_drop,
            ) {
                if self.grounded {
                    // Stay smoothly stuck to slopes & stairs descending/ascending within step_height
                    if gz >= prev_z - PLAYER_STEP_HEIGHT && gz <= prev_z + PLAYER_STEP_HEIGHT {
                        let rise_ok = if gz > prev_z + 0.5 {
                            collider
                                .ceiling_height_above_capsule(
                                    self.foot_pos.x,
                                    self.foot_pos.y,
                                    PLAYER_RADIUS,
                                    gz + 16.0,
                                    height,
                                )
                                .map(|cz| cz >= gz + height - 4.0)
                                .unwrap_or(true)
                        } else {
                            true
                        };
                        if rise_ok {
                            self.foot_pos.z = gz;
                        }
                        self.vel.z = 0.0;
                        self.grounded = true;
                        self.ground_material = mat;
                    } else {
                        self.foot_pos.z = next_z;
                        self.grounded = false;
                    }
                } else if next_z <= gz + 2.0 {
                    self.foot_pos.z = gz;
                    self.vel.z = 0.0;
                    self.grounded = true;
                    self.ground_material = mat;
                    if !was_grounded && pre_land_vel_z < 0.0 {
                        self.landed_impact_speed = -pre_land_vel_z;
                    }
                } else {
                    self.foot_pos.z = next_z;
                }
            } else {
                self.foot_pos.z = next_z;
                self.grounded = false;
            }
        }

        // Exterior terrain floor safety net: never tunnel beneath exterior ground heightmap.
        // On steeper terrain cliffs (normal.z < WALKABLE_NORMAL_Z), slide gently downhill instead of standing.
        if let Some(tz) = collider.terrain().sample(self.foot_pos.x, self.foot_pos.y) {
            if self.foot_pos.z < tz {
                let tn = collider
                    .terrain()
                    .sample_normal(self.foot_pos.x, self.foot_pos.y)
                    .unwrap_or(Vec3::Z);
                self.foot_pos.z = tz;
                if !was_grounded && !self.grounded && pre_land_vel_z < 0.0 {
                    self.landed_impact_speed = -pre_land_vel_z;
                }
                if tn.z >= WALKABLE_NORMAL_Z {
                    // An uphill jump can meet the slope while still rising.
                    // Grounded actors skip gravity, so cancel either sign on landing.
                    self.vel.z = 0.0;
                    self.grounded = true;
                    self.ground_material = 2;
                } else {
                    self.vel.z = self.vel.z.max(0.0);
                    self.grounded = false;
                    let nh = (tn.x * tn.x + tn.y * tn.y).sqrt();
                    if nh > 1e-4 {
                        let slide = 260.0 * (1.0 - tn.z.max(0.0)) * dt;
                        let slid = collider.resolve_capsule_horizontal(
                            Vec3::new(
                                self.foot_pos.x + (tn.x / nh) * slide,
                                self.foot_pos.y + (tn.y / nh) * slide,
                                self.foot_pos.z,
                            ),
                            PLAYER_RADIUS,
                            height,
                            PLAYER_STEP_HEIGHT,
                        );
                        self.foot_pos.x = slid.x;
                        self.foot_pos.y = slid.y;
                    }
                }
            }
        }

        // Interior void safety net: track last grounded foot position and recover if the player
        // ever falls strictly beneath the lowest solid triangle of an interior cell (`min_z - 256`).
        if self.grounded {
            self.last_safe_foot = self.foot_pos;
        } else if is_interior && collider.terrain().is_empty() {
            if let Some(mz) = collider.min_z() {
                if self.foot_pos.z < mz - 256.0 {
                    self.void_recoveries = self.void_recoveries.saturating_add(1);
                    let mut safe = self.last_safe_foot;
                    if let Some((gz, _, mat)) =
                        collider.ground_height_below_with_mat(safe.x, safe.y, safe.z + 48.0, 256.0)
                    {
                        safe.z = gz;
                        self.ground_material = mat;
                    }
                    self.foot_pos = safe;
                    self.vel = Vec3::ZERO;
                    self.grounded = true;
                    self.landed_impact_speed = 0.0;
                }
            }
        }

        // Refresh underwater flag after vertical movement & clear fall impact if landing inside deep water.
        if let Some(wz) = self.water_surface_z {
            self.submerged_depth = (wz - self.foot_pos.z).max(0.0);
            self.is_underwater = wz > self.eye_pos().z;
            if self.submerged_depth >= SWIM_ENTER_DEPTH {
                self.landed_impact_speed = 0.0;
                self.ground_material = 8; // Water
            } else if self.submerged_depth > 8.0 {
                self.ground_material = 8;
            }
        }

        // Footstep cadence every ~115 units walked
        if self.grounded && self.distance_walked >= 115.0 {
            self.distance_walked -= 115.0;
            true
        } else {
            false
        }
    }

    fn step_swimming(
        &mut self,
        dt: f32,
        input: MoveInput,
        height: f32,
        water_z: f32,
        collider: &SpatialCollider,
    ) {
        self.grounded = false;
        self.ground_material = 8;
        let yaw = self.yaw_deg.to_radians();
        let flat_right = Vec3::new(yaw.cos(), -yaw.sin(), 0.0);
        let fwd = self.forward_dir();
        let mut vert_in = input.fly_vertical;
        if input.jump_pressed {
            vert_in += 1.0;
        }
        if input.crouch {
            vert_in -= 1.0;
        }
        let mut wish = fwd
            .scale(input.forward)
            .add(flat_right.scale(input.strafe))
            .add(Vec3::Z.scale(vert_in));
        let wlen = wish.length();
        if wlen > 1.0 {
            wish = wish.scale(1.0 / wlen);
        }
        let swim_speed = if input.sprint {
            PLAYER_WALK_SPEED * 0.92
        } else {
            PLAYER_WALK_SPEED * 0.68
        };
        let target_vel = wish.scale(swim_speed);
        let damp = 1.0 - (-6.5 * dt).exp();
        self.vel = self.vel.lerp(target_vel, damp);

        // Horizontal substepped swim movement
        let dx = self.vel.x * dt;
        let dy = self.vel.y * dt;
        let hdist = (dx * dx + dy * dy).sqrt();
        if hdist > 1e-5 {
            let n_steps = (hdist / (PLAYER_RADIUS * 0.5)).ceil().clamp(1.0, 16.0) as usize;
            let sdx = dx / n_steps as f32;
            let sdy = dy / n_steps as f32;
            for _ in 0..n_steps {
                let res = collider.resolve_capsule_horizontal(
                    Vec3::new(self.foot_pos.x + sdx, self.foot_pos.y + sdy, self.foot_pos.z),
                    PLAYER_RADIUS,
                    height,
                    8.0,
                );
                self.foot_pos.x = res.x;
                self.foot_pos.y = res.y;
            }
        }

        // Check hop-out onto walkable ledge/bank near surface when pressing Jump.
        let cur_depth = (water_z - self.foot_pos.z).max(0.0);
        if input.jump_pressed && cur_depth < 80.0 {
            let flat_fwd = Vec3::new(yaw.sin(), yaw.cos(), 0.0);
            let probe_x = self.foot_pos.x + flat_fwd.x * (PLAYER_RADIUS + 20.0);
            let probe_y = self.foot_pos.y + flat_fwd.y * (PLAYER_RADIUS + 20.0);
            if let Some((gz, _)) = collider.ground_height_below(probe_x, probe_y, water_z + 48.0, 96.0)
            {
                if gz >= water_z - 48.0 {
                    self.is_swimming = false;
                    self.vel.z = PLAYER_JUMP_SPEED * 0.85;
                    self.foot_pos.z = (water_z - SWIM_EXIT_DEPTH + 4.0).max(self.foot_pos.z);
                    self.submerged_depth = (water_z - self.foot_pos.z).max(0.0);
                    self.is_underwater = water_z > self.eye_pos().z;
                    return;
                }
            }
        }

        let mut next_z = self.foot_pos.z + self.vel.z * dt;
        // Clamp against water surface from below (keep chest/head at surface).
        let max_swim_foot_z = water_z - (SWIM_EXIT_DEPTH + 2.0);
        if next_z > max_swim_foot_z {
            next_z = max_swim_foot_z;
            if self.vel.z > 0.0 {
                self.vel.z = 0.0;
            }
        }
        // Clamp against submerged ceiling.
        if self.vel.z > 0.0 {
            if let Some(cz) = collider.ceiling_height_above_capsule(
                self.foot_pos.x,
                self.foot_pos.y,
                PLAYER_RADIUS,
                self.foot_pos.z + height * 0.5,
                height * 0.5 + (next_z - self.foot_pos.z) + 8.0,
            ) {
                if next_z + height > cz {
                    next_z = (cz - height).min(next_z);
                    self.vel.z = 0.0;
                }
            }
        }
        // Clamp against solid riverbed / terrain.
        if let Some((gz, _)) =
            collider.ground_height_below(self.foot_pos.x, self.foot_pos.y, self.foot_pos.z + 12.0, 64.0)
        {
            if next_z < gz {
                next_z = gz;
                if self.vel.z < 0.0 {
                    self.vel.z = 0.0;
                }
            }
        } else if let Some(tz) = collider.terrain().sample(self.foot_pos.x, self.foot_pos.y) {
            if next_z < tz {
                next_z = tz;
                if self.vel.z < 0.0 {
                    self.vel.z = 0.0;
                }
            }
        }
        self.foot_pos.z = next_z;
        self.submerged_depth = (water_z - self.foot_pos.z).max(0.0);
        if self.submerged_depth < SWIM_EXIT_DEPTH {
            self.is_swimming = false;
        }
        self.is_underwater = water_z > self.eye_pos().z;
    }

    fn step_free_fly(&mut self, dt: f32, input: MoveInput, is_interior: bool) {
        let base_speed = if is_interior { 260.0 } else { 680.0 };
        let mult = if input.sprint { 3.5 } else { 1.0 };
        let fwd = self.forward_dir();
        let right = fwd.cross(Vec3::Z).normalize_or_z();
        let delta = fwd
            .scale(input.forward)
            .add(right.scale(input.strafe))
            .add(Vec3::Z.scale(input.fly_vertical))
            .scale(base_speed * mult * dt);
        self.foot_pos = self.foot_pos.add(delta);
    }
}

/// Evaluate triangle Z at `(px, py)` if `(px, py)` falls inside the triangle's XY projection.
#[inline]
fn eval_triangle_z_at_xy(tri: &ColliderTri, px: f32, py: f32) -> Option<f32> {
    let ax = tri.v0.x;
    let ay = tri.v0.y;
    let bx = tri.v1.x;
    let by = tri.v1.y;
    let cx = tri.v2.x;
    let cy = tri.v2.y;

    let v0x = bx - ax;
    let v0y = by - ay;
    let v1x = cx - ax;
    let v1y = cy - ay;
    let denom = v0x * v1y - v1x * v0y;
    if denom.abs() < 1e-6 {
        return None;
    }
    let inv = 1.0 / denom;
    let dx = px - ax;
    let dy = py - ay;
    let u = (dx * v1y - v1x * dy) * inv;
    let v = (v0x * dy - dx * v0y) * inv;
    const EPS: f32 = -1e-3;
    if u >= EPS && v >= EPS && (u + v) <= 1.0 - EPS {
        let w = 1.0 - u - v;
        Some(w * tri.v0.z + u * tri.v1.z + v * tri.v2.z)
    } else {
        None
    }
}

/// Exact closest point on triangle `(a, b, c)` to query point `p` (Ericson Voronoi-region test).
fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b.sub(a);
    let ac = c.sub(a);
    let ap = p.sub(a);
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = p.sub(b);
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return a.add(ab.scale(v));
    }

    let cp = p.sub(c);
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return a.add(ac.scale(w));
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b.add(c.sub(b).scale(w));
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    a.add(ab.scale(v)).add(ac.scale(w))
}

#[inline]
fn closest_point_on_segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b.sub(a);
    let len_sq = ab.length_sq();
    if len_sq <= 1e-8 {
        a
    } else {
        let t = (p.sub(a).dot(ab) / len_sq).clamp(0.0, 1.0);
        a.add(ab.scale(t))
    }
}

/// Closest points `(c1, c2)` between two 3D segments `[p1, q1]` and `[p2, q2]` (Ericson).
fn closest_points_segments(p1: Vec3, q1: Vec3, p2: Vec3, q2: Vec3) -> (Vec3, Vec3) {
    let d1 = q1.sub(p1);
    let d2 = q2.sub(p2);
    let r = p1.sub(p2);
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);
    const EPS: f32 = 1e-7;
    let (s, t) = if a <= EPS && e <= EPS {
        (0.0, 0.0)
    } else if a <= EPS {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = d1.dot(r);
        if e <= EPS {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            let mut s = if denom.abs() > EPS {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t)
        }
    };
    (p1.add(d1.scale(s)), p2.add(d2.scale(t)))
}

/// Exact closest point pair `(on_segment, on_triangle)` between segment `[a, b]` and triangle `(v0, v1, v2)`.
fn closest_points_segment_triangle(
    a: Vec3,
    b: Vec3,
    v0: Vec3,
    v1: Vec3,
    v2: Vec3,
) -> (Vec3, Vec3) {
    let ab = b.sub(a);
    let seg_len = ab.length();
    if seg_len <= 1e-5 {
        return (a, closest_point_on_triangle(a, v0, v1, v2));
    }
    let dir = ab.scale(1.0 / seg_len);
    if let Some(t) = ray_triangle_hit(a, dir, v0, v1, v2, seg_len) {
        let hit = a.add(dir.scale(t));
        return (hit, hit);
    }
    let qa = closest_point_on_triangle(a, v0, v1, v2);
    let mut best_ps = a;
    let mut best_pt = qa;
    let mut best_d2 = a.sub(qa).length_sq();

    let mut consider = |ps: Vec3, pt: Vec3| {
        let d2 = ps.sub(pt).length_sq();
        if d2 < best_d2 {
            best_d2 = d2;
            best_ps = ps;
            best_pt = pt;
        }
    };
    consider(b, closest_point_on_triangle(b, v0, v1, v2));
    consider(closest_point_on_segment(v0, a, b), v0);
    consider(closest_point_on_segment(v1, a, b), v1);
    consider(closest_point_on_segment(v2, a, b), v2);
    let (e0s, e0t) = closest_points_segments(a, b, v0, v1);
    consider(e0s, e0t);
    let (e1s, e1t) = closest_points_segments(a, b, v1, v2);
    consider(e1s, e1t);
    let (e2s, e2t) = closest_points_segments(a, b, v2, v0);
    consider(e2s, e2t);
    (best_ps, best_pt)
}

/// Derive a sensible `(radius, height)` collision capsule for an NPC or creature from its local AABB.
pub fn actor_capsule_dims(local_aabb: &Aabb, scale: f32, is_creature: bool) -> (f32, f32) {
    let sc = if scale.is_finite() && scale > 0.1 {
        scale.clamp(0.2, 4.0)
    } else {
        1.0
    };
    if !is_creature {
        return ((PLAYER_RADIUS * sc).clamp(14.0, 48.0), (116.0 * sc).clamp(64.0, 240.0));
    }
    if local_aabb.is_valid() {
        let ext = local_aabb.max.sub(local_aabb.min).scale(sc);
        let r = (ext.x.min(ext.y) * 0.38).clamp(12.0, 64.0);
        let h = ext.z.clamp(r * 1.4, 240.0);
        (r, h)
    } else {
        ((24.0 * sc).clamp(12.0, 64.0), (76.0 * sc).clamp(32.0, 200.0))
    }
}

/// Compute fall damage HP from a positive downward landing speed (u/s).
/// Short jumps (`~340 u/s`) inflict `0`; drops above `550 u/s` scale smoothly into lethal territory.
#[inline]
pub fn compute_fall_damage(impact_speed: f32) -> f32 {
    if !impact_speed.is_finite() || impact_speed <= 550.0 {
        0.0
    } else {
        let excess = impact_speed - 550.0;
        excess * 0.14 + (excess / 450.0) * (excess / 450.0) * 35.0
    }
}

/// If two vertical cylinders at `a` (radius `ra`) and `b` (radius `rb`) overlap horizontally (XY),
/// return the minimum push vector `(dx, dy)` separating `a` away from `b` (plus `b` by `-dx, -dy`).
#[inline]
pub fn separate_circles_xy(a: Vec3, ra: f32, b: Vec3, rb: f32) -> Option<(f32, f32)> {
    let min_d = ra + rb;
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    let d2 = dx * dx + dy * dy;
    if d2 >= min_d * min_d {
        return None;
    }
    if d2 < 1e-6 {
        return Some((min_d, 0.0));
    }
    let d = d2.sqrt();
    let pen = min_d - d;
    Some(((dx / d) * pen, (dy / d) * pen))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_quad(col: &mut SpatialCollider, a: Vec3, b: Vec3, c: Vec3, d: Vec3) {
        col.add_triangle(a, b, c);
        col.add_triangle(a, c, d);
    }

    #[test]
    fn player_settles_on_floor_without_falling_through() {
        let mut col = SpatialCollider::default();
        add_quad(
            &mut col,
            Vec3::new(-200.0, -200.0, 100.0),
            Vec3::new(200.0, -200.0, 100.0),
            Vec3::new(200.0, 200.0, 100.0),
            Vec3::new(-200.0, 200.0, 100.0),
        );

        let mut player = PlayerController::spawn_grounded(
            Vec3::new(0.0, 0.0, 140.0),
            0.0,
            0.0,
            true,
            true,
            &col,
        );
        assert!(player.grounded);
        assert!((player.foot_pos.z - 100.0).abs() < 1e-2);

        // Simulate 60 gravity ticks standing still
        for _ in 0..60 {
            player.step(1.0 / 60.0, MoveInput::default(), true, &col);
        }
        assert!(player.grounded);
        assert!((player.foot_pos.z - 100.0).abs() < 1e-2);
    }

    #[test]
    fn player_steps_up_stairs_and_slides_along_wall() {
        let mut col = SpatialCollider::default();
        // Lower floor at z=0, y in [-100, 100]
        add_quad(
            &mut col,
            Vec3::new(-200.0, -100.0, 0.0),
            Vec3::new(200.0, -100.0, 0.0),
            Vec3::new(200.0, 100.0, 0.0),
            Vec3::new(-200.0, 100.0, 0.0),
        );
        // Step riser at y=100 (z=0..20) and upper landing at z=20, y in [100, 300]
        add_quad(
            &mut col,
            Vec3::new(-200.0, 100.0, 0.0),
            Vec3::new(200.0, 100.0, 0.0),
            Vec3::new(200.0, 100.0, 20.0),
            Vec3::new(-200.0, 100.0, 20.0),
        );
        add_quad(
            &mut col,
            Vec3::new(-200.0, 100.0, 20.0),
            Vec3::new(200.0, 100.0, 20.0),
            Vec3::new(200.0, 300.0, 20.0),
            Vec3::new(-200.0, 300.0, 20.0),
        );
        // Solid wall at y=250 (z=20..220)
        add_quad(
            &mut col,
            Vec3::new(-200.0, 250.0, 20.0),
            Vec3::new(200.0, 250.0, 20.0),
            Vec3::new(200.0, 250.0, 220.0),
            Vec3::new(-200.0, 250.0, 220.0),
        );

        let mut player = PlayerController::spawn_grounded(
            Vec3::new(0.0, 50.0, 0.0),
            0.0, // North (+Y)
            0.0,
            true,
            true,
            &col,
        );
        // Walk north up the step and into the wall with slight strafe
        for _ in 0..90 {
            player.step(
                1.0 / 60.0,
                MoveInput {
                    forward: 1.0,
                    strafe: 0.4,
                    ..Default::default()
                },
                true,
                &col,
            );
        }
        assert!(player.grounded);
        assert!(
            (player.foot_pos.z - 20.0).abs() < 1.0,
            "expected player to climb onto z=20 step, got z={}",
            player.foot_pos.z
        );
        // Should slide along wall at y=250 without penetrating past y=250-radius
        assert!(
            player.foot_pos.y <= 250.0 - PLAYER_RADIUS + 2.0,
            "player tunneled through wall: y={}",
            player.foot_pos.y
        );
        assert!(
            player.foot_pos.x > 40.0,
            "player should slide east along wall, got x={}",
            player.foot_pos.x
        );
    }

    #[test]
    fn uphill_jump_lands_without_drifting_above_the_terrain() {
        use crate::terrain::{GRID_STEP, GRID_VERTS};
        // A walkable slope that intercepts the last rising frame at both rates.
        let heights = (0..GRID_VERTS * GRID_VERTS)
            .map(|i| (i / GRID_VERTS) as f32 * GRID_STEP * 0.68)
            .collect();
        let mut terrain = TerrainHeightMap::default();
        terrain.insert(0, 0, heights);
        let mut col = SpatialCollider::default();
        col.set_terrain(terrain);
        for hz in [30, 60] {
            let dt = 1.0 / hz as f32;
            let mut pl = PlayerController::spawn_grounded(
                Vec3::new(512.0, 512.0, 356.0), 0.0, 0.0, true, true, &col,
            );
            for frame in 0..hz {
                pl.step(dt, MoveInput {
                    forward: 1.0, jump_pressed: frame == 0, ..Default::default()
                }, false, &col);
                if frame == 0 {
                    assert!(!pl.grounded && pl.vel.z > 0.0);
                }
                if pl.grounded {
                    assert_eq!(pl.vel.z, 0.0, "residual velocity at {hz} Hz, frame {frame}");
                    break;
                }
            }
            assert!(pl.grounded);
            assert_eq!(pl.landed_impact_speed, 0.0);
            let floor = col.terrain().sample(pl.foot_pos.x, pl.foot_pos.y).unwrap();
            for _ in 0..5 * hz {
                pl.step(dt, MoveInput::default(), false, &col);
                assert!(pl.grounded && (pl.foot_pos.z - floor).abs() < 0.01);
            }
        }
    }

    #[test]
    fn raycast_picks_closest_door_within_reach() {
        let aabbs = [
            Aabb {
                min: Vec3::new(-20.0, 120.0, 0.0),
                max: Vec3::new(20.0, 140.0, 140.0),
            },
            Aabb {
                min: Vec3::new(-20.0, 260.0, 0.0),
                max: Vec3::new(20.0, 280.0, 140.0),
            },
        ];
        let hit = raycast_aabbs(Vec3::new(0.0, 0.0, 100.0), Vec3::Y, 180.0, &aabbs, 6.0);
        assert!(hit.is_some());
        assert_eq!(hit.unwrap().0, 0);

        let miss = raycast_aabbs(Vec3::new(0.0, 0.0, 100.0), Vec3::X, 180.0, &aabbs, 6.0);
        assert!(miss.is_none());
    }

    #[test]
    fn window_grid_matches_sparse_ids_normals_and_hits_across_its_edges() {
        // [-128, 128)² spans four local buckets. Include straddlers, outside
        // coordinates, an oversized primitive, and inputs that must be skipped.
        let mut terrain = TerrainHeightMap::default();
        terrain.insert(-1, -1, vec![-20.0; 33 * 33]);
        let mut original = SpatialCollider::default();
        original.set_terrain(terrain.clone());
        let mut dense = WindowCollider::new(-128.0, -128.0, 256.0, 12);
        let mut sparse = WindowCollider::new(-128.0, -128.0, 256.0, 1);
        assert_eq!(dense.buckets.len(), 4);
        assert!(sparse.buckets.is_empty());
        for (i, (x, y, span)) in [
            (-150., -150., 80.), (-128., -128., 256.), (110., -8., 55.),
            (-130., 0., 2.), (-15., -15., 0.), (0., 0., 1.), (128., 128., 32.),
            (-9_000., 250., 10_000.), (f32::NAN, 0., 2.), (-128., -128., 256.),
        ].into_iter().enumerate() {
            let a = Vec3::new(x, y, 0.);
            let b = Vec3::new(x + span, y, 3.);
            let c = Vec3::new(x, y + span, 0.);
            let (mat, id) = (i as u8, i as u32 + 1);
            original.add_triangle_tagged(a, b, c, mat, id);
            dense.add_triangle_tagged(a, b, c, mat, id);
            sparse.add_triangle_tagged(a, b, c, mat, id);
        }
        original.set_ref_disabled(2, true);
        for mut builder in [dense, sparse] {
            builder.set_ref_disabled(2, true);
            let actual = builder.finish(terrain.clone());
            assert_eq!(actual.raw_grid(), original.raw_grid());
            assert_eq!(actual.large_tris, original.large_tris);
            assert_eq!(actual.min_z(), original.min_z());
            assert_eq!(actual.triangle_count(), original.triangle_count());
            assert_eq!(actual.terrain().cells(), original.terrain().cells());
            assert!(actual.is_ref_disabled(2));
            for (a, b) in actual.raw_triangles().iter().zip(original.raw_triangles()) {
                assert_eq!((a.v0, a.v1, a.v2, a.havok_material, a.refr_form_id),
                    (b.v0, b.v1, b.v2, b.havok_material, b.refr_form_id));
                assert_eq!(a.normal.to_array().map(f32::to_bits), b.normal.to_array().map(f32::to_bits));
            }
            for x in [-150., -128., -90., -1., 0., 110., 128., 149.] {
                let origin = Vec3::new(x, -4., 50.);
                let down = Vec3::new(0., 0., -1.);
                assert_eq!(actual.raycast_surface(origin, down, 100.), original.raycast_surface(origin, down, 100.));
                assert_eq!(actual.ground_height_below_with_mat(x, -4., 50., 100.),
                    original.ground_height_below_with_mat(x, -4., 50., 100.));
                assert_eq!(actual.sphere_sweep(origin, down, 100., 6.), original.sphere_sweep(origin, down, 100., 6.));
            }
        }
    }

    #[test]
    fn tagged_triangle_cache_tracks_appends_clones_replacements_and_disabled_geometry() {
        let mut col = SpatialCollider::default();
        col.add_triangle(Vec3::ZERO, Vec3::X, Vec3::Y);
        assert!(!col.has_tagged_triangles(0));
        assert!(col.tagged_refs.get().is_none());
        assert!(!col.has_tagged_triangles(42));
        assert!(col.tagged_refs.get().is_some());
        col.add_triangle_tagged(Vec3::ZERO, Vec3::X, Vec3::X, 0, 42);
        assert!(!col.has_tagged_triangles(42));
        col.add_triangle_tagged(Vec3::ZERO, Vec3::X, Vec3::Y, 0, 42);
        col.set_ref_disabled(42, true);
        assert!(col.has_tagged_triangles(42));
        let mut copy = col.clone();
        copy.add_triangle_tagged(Vec3::ZERO, Vec3::X, Vec3::Y, 0, 43);
        assert!(copy.has_tagged_triangles(43) && !col.has_tagged_triangles(43));
        let tris = vec![
            ColliderTri::from_vertices_tagged(Vec3::ZERO, Vec3::ZERO, Vec3::Y, 0, 42),
            ColliderTri::from_vertices_tagged(Vec3::ZERO, Vec3::X, Vec3::Y, 0, 44),
        ];
        col = SpatialCollider::from_triangles_and_terrain(tris.clone(), TerrainHeightMap::default());
        copy = SpatialCollider::from_raw(tris, col.raw_grid().clone(), TerrainHeightMap::default());
        for actual in [col, copy] {
            assert!(actual.tagged_refs.get().is_none());
            assert!(actual.has_tagged_triangles(44));
            assert!(!actual.has_tagged_triangles(42) && !actual.has_tagged_triangles(43));
        }
    }

    #[test]
    fn projectile_surface_keeps_only_the_nearest_enabled_owner() {
        let mut col = SpatialCollider::default();
        let origin = Vec3::new(100., 100., 80.);
        for (owner, material, z, size) in [(52, 7, 5., 200.), (53, 9, 15., 10000.)] {
            col.add_triangle_tagged(Vec3::new(0., 0., z), Vec3::new(size, 0., z),
                Vec3::new(0., size * 2., z), material, owner);
        }
        assert_eq!(col.large_triangle_count(), 1);
        let hit = |c: &SpatialCollider| c.raycast_surface(origin, Vec3::Z.scale(-1.), 100.).unwrap();
        assert_eq!((hit(&col).reference, hit(&col).material), (Some(53), 9));
        assert!(col.raycast_surface(origin, Vec3::Z.scale(-1.), 60.).is_none());
        col.set_ref_disabled(53, true);
        assert_eq!((hit(&col).reference, hit(&col).material), (Some(52), 7));
        col.terrain.insert(0, 0, vec![40.; 33 * 33]);
        assert_eq!((hit(&col).reference, hit(&col).material), (None, 2));
        assert!((hit(&col).distance - 40.).abs() < 0.2);
    }

    #[test]
    fn collider_raycast_stops_bullets_on_walls() {
        let mut col = SpatialCollider::default();
        add_quad(
            &mut col,
            Vec3::new(-100.0, 200.0, 0.0),
            Vec3::new(100.0, 200.0, 0.0),
            Vec3::new(100.0, 200.0, 200.0),
            Vec3::new(-100.0, 200.0, 200.0),
        );
        let hit = col.raycast_distance(Vec3::new(0.0, 0.0, 100.0), Vec3::Y, 1000.0);
        assert!(hit.is_some());
        assert!((hit.unwrap() - 200.0).abs() < 1e-2);

        let miss = col.raycast_distance(Vec3::new(0.0, 0.0, 100.0), Vec3::X, 1000.0);
        assert!(miss.is_none());
    }

    #[test]
    fn raycast_hit_and_sphere_sweep_return_oriented_normals() {
        let mut col = SpatialCollider::default();
        add_quad(
            &mut col,
            Vec3::new(-100.0, 200.0, 0.0),
            Vec3::new(100.0, 200.0, 0.0),
            Vec3::new(100.0, 200.0, 200.0),
            Vec3::new(-100.0, 200.0, 200.0),
        );
        // Hit from -Y side -> normal must point -Y (against incoming ray)
        let (pt, n, t) = col
            .raycast_hit(Vec3::new(0.0, 0.0, 100.0), Vec3::Y, 500.0)
            .expect("hit front");
        assert!((t - 200.0).abs() < 1e-2);
        assert!((pt.y - 200.0).abs() < 1e-2);
        assert!(n.y < -0.99, "expected -Y normal, got {n:?}");

        // Hit from +Y side -> normal must flip to +Y
        let (_pt2, n2, t2) = col
            .raycast_hit(Vec3::new(0.0, 350.0, 100.0), Vec3::new(0.0, -1.0, 0.0), 500.0)
            .expect("hit back");
        assert!((t2 - 150.0).abs() < 1e-2);
        assert!(n2.y > 0.99, "expected +Y normal, got {n2:?}");

        // Sphere sweep stops `radius` units before wall
        let (_sp, sn, st) = col
            .sphere_sweep(Vec3::new(0.0, 100.0, 100.0), Vec3::Y, 200.0, 10.0)
            .expect("sphere hit");
        assert!((st - 90.0).abs() < 0.2, "st={st}");
        assert!(sn.y < -0.99);
    }

    #[test]
    fn two_sided_havok_floor_quad_and_low_ceiling_spawn() {
        // Mimics Bethesda `hkPackedNiTriStripsData`: alternating +Z and -Z floor tris + low ceiling at z=100.
        let mut col = SpatialCollider::default();
        col.add_triangle(
            Vec3::new(-100.0, -100.0, 0.0),
            Vec3::new(100.0, -100.0, 0.0),
            Vec3::new(100.0, 100.0, 0.0),
        ); // +Z normal (SE half)
        col.add_triangle(
            Vec3::new(-100.0, -100.0, 0.0),
            Vec3::new(100.0, 100.0, 0.0),
            Vec3::new(-100.0, 100.0, 0.0),
        ); // +Z, let's also add an explicit -Z wound triangle on the NW quadrant:
        let mut col2 = SpatialCollider::default();
        col2.add_triangle(
            Vec3::new(-100.0, -100.0, 0.0),
            Vec3::new(100.0, -100.0, 0.0),
            Vec3::new(100.0, 100.0, 0.0),
        ); // +Z (SE)
        col2.add_triangle(
            Vec3::new(-100.0, -100.0, 0.0),
            Vec3::new(-100.0, 100.0, 0.0),
            Vec3::new(100.0, 100.0, 0.0),
        ); // -Z (NW, unflipped strip winding!)
        // Low ceiling at z = 100 (wound -Z)
        col2.add_triangle(
            Vec3::new(-100.0, -100.0, 100.0),
            Vec3::new(-100.0, 100.0, 100.0),
            Vec3::new(100.0, 100.0, 100.0),
        );
        col2.add_triangle(
            Vec3::new(-100.0, -100.0, 100.0),
            Vec3::new(100.0, 100.0, 100.0),
            Vec3::new(100.0, -100.0, 100.0),
        );

        // Probing NW half (-50, 50) must hit z=0 with upward-oriented normal (+Z).
        let (gz, n) = col2
            .ground_height_below(-50.0, 50.0, 48.0, 200.0)
            .expect("NW -Z floor triangle must be walkable");
        assert!(gz.abs() < 1e-3, "gz={gz}");
        assert!(n.z > 0.99, "returned floor normal must point +Z, got {n:?}");

        // `spawn_grounded` at z=5 under a z=100 ceiling must land on floor z=0, never ceiling z=100.
        let mut pl = PlayerController::spawn_grounded(
            Vec3::new(20.0, -20.0, 5.0),
            315.0,
            0.0,
            true,
            true,
            &col2,
        );
        assert!(pl.grounded);
        assert!(pl.foot_pos.z.abs() < 1e-3, "snapped to ceiling: z={}", pl.foot_pos.z);

        // Walking from SE (+Z) across diagonal into NW (-Z) must remain solidly grounded at z=0.
        for _ in 0..30 {
            pl.step(
                1.0 / 60.0,
                MoveInput {
                    forward: 1.0,
                    ..MoveInput::default()
                },
                true,
                &col2,
            );
            assert!(
                pl.grounded && pl.foot_pos.z.abs() < 1e-2,
                "fell through -Z floor at {:?} grounded={}",
                pl.foot_pos,
                pl.grounded
            );
        }
        assert!(pl.foot_pos.x < -10.0 && pl.foot_pos.y > 10.0);

        // Interior void safety net: walking past edge into void recovers to `last_safe_foot`.
        let mut pl2 = PlayerController::spawn_grounded(
            Vec3::new(0.0, 0.0, 5.0),
            0.0,
            0.0,
            true,
            true,
            &col,
        );
        pl2.last_safe_foot = Vec3::new(0.0, 0.0, 0.0);
        pl2.foot_pos = Vec3::new(500.0, 500.0, -300.0);
        pl2.grounded = false;
        pl2.vel = Vec3::new(0.0, 0.0, -900.0);
        pl2.step(1.0 / 60.0, MoveInput::default(), true, &col);
        assert_eq!(pl2.void_recoveries, 1);
        assert!(pl2.grounded, "void recovery must re-ground player");
        assert!(
            pl2.foot_pos.sub(Vec3::ZERO).length() < 1.0,
            "expected recovery to last_safe_foot, got {:?}",
            pl2.foot_pos
        );
        assert_eq!(pl2.landed_impact_speed, 0.0);
    }

    #[test]
    fn slide_capsule_horizontal_blocks_thin_wall_tunneling_from_separation_pushes() {
        let mut col = SpatialCollider::default();
        // Thin single-sided vertical wall at x = 0 spanning y in [-128, 128], z in [0, 140].
        add_quad(
            &mut col,
            Vec3::new(0.0, -128.0, 0.0),
            Vec3::new(0.0, 128.0, 0.0),
            Vec3::new(0.0, 128.0, 140.0),
            Vec3::new(0.0, -128.0, 140.0),
        );

        // Standing just inside the +X side of the thin wall; a large -X push from an overlapping
        // actor must slide along the wall instead of jumping past x = 0 onto the void side.
        let start = Vec3::new(PLAYER_RADIUS + 1.0, 0.0, 0.0);
        let raw_jump = col.resolve_capsule_horizontal(
            Vec3::new(start.x - 30.0, start.y + 8.0, start.z),
            PLAYER_RADIUS,
            PLAYER_STAND_HEIGHT,
            PLAYER_STEP_HEIGHT,
        );
        assert!(
            raw_jump.x < 0.0,
            "control check: single-jump resolve tunnels across thin wall: {raw_jump:?}"
        );

        let slid = col.slide_capsule_horizontal(
            start,
            -30.0,
            8.0,
            PLAYER_RADIUS,
            PLAYER_STAND_HEIGHT,
            PLAYER_STEP_HEIGHT,
        );
        assert!(
            slid.x >= PLAYER_RADIUS - 0.5,
            "substepped slide must stay on interior +X side, got {slid:?}"
        );
        assert!(
            (slid.y - 8.0).abs() < 0.5,
            "tangential slide along wall must be preserved, got {slid:?}"
        );

        // Even when starting squeezed close to a thin wall, the ray wall-crossing guard stops it.
        let squeezed = Vec3::new(3.0, 0.0, 0.0);
        let blocked = col.slide_capsule_horizontal(
            squeezed,
            -12.0,
            0.0,
            PLAYER_RADIUS,
            PLAYER_STAND_HEIGHT,
            PLAYER_STEP_HEIGHT,
        );
        assert!(
            blocked.x > 0.0,
            "squeezed capsule must never tunnel across wall plane, got {blocked:?}"
        );

        // In open space away from walls, the full displacement is applied verbatim.
        let open = col.slide_capsule_horizontal(
            Vec3::new(200.0, 0.0, 0.0),
            -30.0,
            15.0,
            PLAYER_RADIUS,
            PLAYER_STAND_HEIGHT,
            PLAYER_STEP_HEIGHT,
        );
        assert!((open.x - 170.0).abs() < 1e-3 && (open.y - 15.0).abs() < 1e-3);
    }
}
