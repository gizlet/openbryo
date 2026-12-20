//! Generic exterior World LOD quadtree/ring manager with strict handheld draw-call,
//! triangle, and memory budget enforcement (`<= 40` tiles, `<= 45,000` tris, `<= 24 MiB`).
//!
//! Decoupled from OpenGL and `openbryo-pack`: callers supply a closure `F(LodTileKey) -> Option<LodMeshData>`
//! backed by either a raw `Vfs` or a packed `LodPack` (`world_lod.oblod`), and inspect
//! `LodUpdateDelta` to upload/evict matching GPU buffers and textures.

use std::collections::{HashMap, HashSet};

use openbryo_formats::lod::{
    LodMeshData, LodTileKey, LodTileKind, WorldLodCatalog, LOD_CELL_SIZE,
};
use openbryo_formats::math::{Aabb, Vec3};

use crate::Vertex;

/// Maximum simultaneously active GPU LOD draw calls (terrain + blocks).
pub const LOD_MAX_ACTIVE_TILES: usize = 40;
/// Maximum simultaneously active LOD triangles across all loaded LOD tiles.
pub const LOD_MAX_ACTIVE_TRIANGLES: usize = 45_000;
/// Maximum combined CPU/VRAM budget reserved for World LOD tiles (`24 MiB`).
pub const LOD_MAX_MEMORY_BYTES: usize = 24 * 1024 * 1024;
/// Maximum cached LOD tiles retained in CPU LRU before evicting distant inactive tiles.
pub const LOD_MAX_CACHED_TILES: usize = 64;
/// Gentle downward Z skirt bias applied to LOD tiles overlapping active `3×3` cells so they
/// never z-fight or poke through full-detail near terrain even at oblique grazing angles.
pub const LOD_BORDER_Z_OFFSET: f32 = -24.0;

/// Cached CPU representation of one LOD tile ready for GPU upload.
#[derive(Clone, Debug)]
pub struct LodTileRenderData {
    pub key: LodTileKey,
    pub origin_xy: [f32; 2],
    pub z_offset: f32,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// World-space AABB (includes `origin_xy` and `z_offset`).
    pub aabb: Aabb,
    /// Optional normalized diffuse texture key/path.
    pub diffuse_key: Option<String>,
    pub triangle_count: usize,
    pub byte_size: usize,
    pub last_used_tick: u64,
}

impl LodTileRenderData {
    pub fn from_mesh(mesh: &LodMeshData, z_offset: f32, tick: u64) -> Self {
        let origin_xy = mesh.key.world_origin_xy();
        let mut vertices = Vec::with_capacity(mesh.positions.len());
        for i in 0..mesh.positions.len() {
            let p = mesh.positions[i];
            let n = mesh.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]);
            let uv = mesh.uvs.get(i).copied().unwrap_or([0.0, 0.0]);
            vertices.push(Vertex {
                pos: p,
                normal: n,
                uv,
                color: [255, 255, 255, 255],
            });
        }
        let aabb = Aabb {
            min: Vec3::new(
                origin_xy[0] + mesh.bbox_min[0],
                origin_xy[1] + mesh.bbox_min[1],
                mesh.bbox_min[2] + z_offset,
            ),
            max: Vec3::new(
                origin_xy[0] + mesh.bbox_max[0],
                origin_xy[1] + mesh.bbox_max[1],
                mesh.bbox_max[2] + z_offset,
            ),
        };
        let triangle_count = mesh.indices.len() / 3;
        // Account for vertex + index buffers plus estimated decoded diffuse texture footprint (~64 KiB avg).
        let geom_bytes = vertices.len() * std::mem::size_of::<Vertex>()
            + mesh.indices.len() * std::mem::size_of::<u32>();
        let tex_est = if mesh.diffuse_path.is_some() {
            64 * 1024
        } else {
            0
        };
        Self {
            key: mesh.key,
            origin_xy,
            z_offset,
            vertices,
            indices: mesh.indices.clone(),
            aabb,
            diffuse_key: mesh.diffuse_path.clone(),
            triangle_count,
            byte_size: geom_bytes + tex_est + 128,
            last_used_tick: tick,
        }
    }

    pub fn set_z_offset(&mut self, z_offset: f32) {
        if (self.z_offset - z_offset).abs() > 1e-3 {
            let dz = z_offset - self.z_offset;
            self.z_offset = z_offset;
            self.aabb.min.z += dz;
            self.aabb.max.z += dz;
        }
    }
}

/// Telemetry reported by `WorldLodManager`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldLodStats {
    pub has_catalog: bool,
    pub active_tiles: usize,
    pub active_terrain_tiles: usize,
    pub active_block_tiles: usize,
    pub active_triangles: usize,
    pub cached_tiles: usize,
    pub memory_bytes: usize,
    pub peak_memory_bytes: usize,
    pub evicted_tiles: usize,
    pub tiles_loaded: usize,
    pub skipped_covered_tiles: usize,
}

/// Diff returned by `WorldLodManager::update_with_loader`.
#[derive(Clone, Debug, Default)]
pub struct LodUpdateDelta {
    pub changed: bool,
    pub added_keys: Vec<LodTileKey>,
    pub evicted_keys: Vec<LodTileKey>,
}

/// Chebyshev cell distance from `cell` to the inclusive axis-aligned quad `[gx, gx+level) × [gy, gy+level)`.
#[inline]
pub fn chebyshev_dist_to_quad(cell: (i32, i32), gx: i32, gy: i32, level: u32) -> i32 {
    let x1 = gx + (level as i32) - 1;
    let y1 = gy + (level as i32) - 1;
    let dx = if cell.0 < gx {
        gx - cell.0
    } else if cell.0 > x1 {
        cell.0 - x1
    } else {
        0
    };
    let dy = if cell.1 < gy {
        gy - cell.1
    } else if cell.1 > y1 {
        cell.1 - y1
    } else {
        0
    };
    dx.max(dy)
}

/// Returns true if EVERY cell in `[gx, gx+level) × [gy, gy+level)` is contained in `active_cells`.
pub fn quad_fully_covered(gx: i32, gy: i32, level: u32, active_cells: &HashSet<(i32, i32)>) -> bool {
    let n = level as i32;
    if active_cells.len() < (n * n) as usize {
        return false;
    }
    for y in gy..gy + n {
        for x in gx..gx + n {
            if !active_cells.contains(&(x, y)) {
                return false;
            }
        }
    }
    true
}

/// Returns true if ANY cell in `[gx, gx+level) × [gy, gy+level)` is contained in `active_cells`
/// (or within a 1-cell border margin around them).
pub fn quad_touches_active(
    gx: i32,
    gy: i32,
    level: u32,
    active_cells: &HashSet<(i32, i32)>,
    margin: i32,
) -> bool {
    let x0 = gx - margin;
    let y0 = gy - margin;
    let x1 = gx + (level as i32) - 1 + margin;
    let y1 = gy + (level as i32) - 1 + margin;
    active_cells
        .iter()
        .any(|&(ax, ay)| ax >= x0 && ax <= x1 && ay >= y0 && ay <= y1)
}

/// Plan a **strictly non-overlapping** quadtree of terrain LOD tiles plus nearby distant `Blocks`
/// tiles around `player_cell`, skipping any quad completely covered by `active_cells`.
///
/// Returns `(selected_tiles, skipped_covered_count)`.
pub fn select_lod_tiles(
    catalog: &WorldLodCatalog,
    player_cell: (i32, i32),
    active_cells: &HashSet<(i32, i32)>,
    max_tiles: usize,
) -> (Vec<LodTileKey>, usize) {
    if catalog.is_empty() || max_tiles == 0 {
        return (Vec::new(), 0);
    }

    let Some((min_x, min_y, max_x, max_y)) = catalog.cell_bounds() else {
        return (Vec::new(), 0);
    };
    let root_level = catalog
        .settings
        .map(|s| s.max_level.clamp(4, 64))
        .unwrap_or_else(|| {
            catalog
                .tiles
                .keys()
                .filter(|k| k.kind == LodTileKind::Terrain)
                .map(|k| k.level)
                .max()
                .unwrap_or(32)
                .clamp(4, 64)
        });
    let rl = root_level as i32;
    let rx0 = min_x.div_euclid(rl) * rl;
    let ry0 = min_y.div_euclid(rl) * rl;
    let rx1 = max_x.div_euclid(rl) * rl;
    let ry1 = max_y.div_euclid(rl) * rl;

    let mut terrain: Vec<LodTileKey> = Vec::with_capacity(max_tiles);
    let mut skipped_covered = 0usize;

    // Distance-based quadtree subdivision helper (strictly disjoint leaves by construction).
    fn subdivide(
        catalog: &WorldLodCatalog,
        level: u32,
        gx: i32,
        gy: i32,
        player_cell: (i32, i32),
        active_cells: &HashSet<(i32, i32)>,
        out: &mut Vec<LodTileKey>,
        skipped: &mut usize,
    ) {
        if quad_fully_covered(gx, gy, level, active_cells) {
            *skipped += 1;
            return;
        }
        let dist = chebyshev_dist_to_quad(player_cell, gx, gy, level);
        let want_split = match level {
            64 => dist <= 28,
            32 => dist <= 12,
            16 => dist <= 5,
            8 => dist <= 1,
            _ => false,
        };
        let self_key = LodTileKey::new(LodTileKind::Terrain, level, gx, gy);
        let has_self = catalog.contains(self_key);

        if level > 4 && (want_split || !has_self) {
            let child = level / 2;
            let ci = child as i32;
            let children = [(gx, gy), (gx + ci, gy), (gx, gy + ci), (gx + ci, gy + ci)];
            let mut present_children = 0usize;
            for &(cx, cy) in &children {
                if catalog.contains(LodTileKey::new(LodTileKind::Terrain, child, cx, cy)) {
                    present_children += 1;
                }
            }
            // Only split if all 4 children exist (when replacing an existing parent) or when the
            // parent tile itself is missing, guaranteeing zero cracks/holes.
            if (has_self && present_children == 4) || (!has_self && present_children > 0) {
                for &(cx, cy) in &children {
                    subdivide(
                        catalog,
                        child,
                        cx,
                        cy,
                        player_cell,
                        active_cells,
                        out,
                        skipped,
                    );
                }
                return;
            }
        }
        if has_self {
            out.push(self_key);
        }
    }

    let mut ry = ry0;
    while ry <= ry1 {
        let mut rx = rx0;
        while rx <= rx1 {
            subdivide(
                catalog,
                root_level,
                rx,
                ry,
                player_cell,
                active_cells,
                &mut terrain,
                &mut skipped_covered,
            );
            rx += rl;
        }
        ry += rl;
    }

    // Prioritize nearest terrain tiles first, and reserve up to 3 slots for nearby distant `Blocks`.
    terrain.sort_unstable_by_key(|k| {
        (
            chebyshev_dist_to_quad(player_cell, k.gx, k.gy, k.level),
            k.level,
            k.gx,
            k.gy,
        )
    });

    let mut blocks: Vec<LodTileKey> = catalog
        .tiles
        .keys()
        .copied()
        .filter(|k| {
            k.kind == LodTileKind::Blocks
                && k.level == 4
                && !quad_fully_covered(k.gx, k.gy, k.level, active_cells)
                && {
                    let d = chebyshev_dist_to_quad(player_cell, k.gx, k.gy, k.level);
                    // Exclude blocks centered on top of the player (`d == 0`) to avoid cluttering
                    // the active 3×3 foreground, while showing adjacent distant landmarks (`1..=10`).
                    (1..=10).contains(&d)
                }
        })
        .collect();
    blocks.sort_unstable_by_key(|k| {
        (
            chebyshev_dist_to_quad(player_cell, k.gx, k.gy, k.level),
            k.gx,
            k.gy,
        )
    });

    let reserve_blocks = blocks.len().min(3).min(max_tiles / 8);
    let terrain_cap = max_tiles.saturating_sub(reserve_blocks);
    terrain.truncate(terrain_cap);
    let mut selected = terrain;
    for bk in blocks.into_iter().take(max_tiles.saturating_sub(selected.len())) {
        selected.push(bk);
    }
    (selected, skipped_covered)
}

/// Stateful streaming manager for exterior World LOD tiles.
#[derive(Clone, Debug)]
pub struct WorldLodManager {
    catalog: WorldLodCatalog,
    cached: HashMap<LodTileKey, LodTileRenderData>,
    active_keys: Vec<LodTileKey>,
    last_center: Option<(i32, i32)>,
    last_active_count: usize,
    tick: u64,
    pub max_tiles: usize,
    pub max_triangles: usize,
    pub max_memory_bytes: usize,
    pub max_cached_tiles: usize,
    pub stats: WorldLodStats,
}

impl Default for WorldLodManager {
    fn default() -> Self {
        Self::new(WorldLodCatalog::default())
    }
}

impl WorldLodManager {
    pub fn new(catalog: WorldLodCatalog) -> Self {
        let has_catalog = !catalog.is_empty();
        Self {
            catalog,
            cached: HashMap::new(),
            active_keys: Vec::new(),
            last_center: None,
            last_active_count: 0,
            tick: 0,
            max_tiles: LOD_MAX_ACTIVE_TILES,
            max_triangles: LOD_MAX_ACTIVE_TRIANGLES,
            max_memory_bytes: LOD_MAX_MEMORY_BYTES,
            max_cached_tiles: LOD_MAX_CACHED_TILES,
            stats: WorldLodStats {
                has_catalog,
                ..Default::default()
            },
        }
    }

    pub fn with_limits(
        mut self,
        max_tiles: usize,
        max_triangles: usize,
        max_memory_bytes: usize,
    ) -> Self {
        self.max_tiles = max_tiles;
        self.max_triangles = max_triangles;
        self.max_memory_bytes = max_memory_bytes;
        self
    }

    pub fn catalog(&self) -> &WorldLodCatalog {
        &self.catalog
    }

    pub fn world_edid(&self) -> &str {
        &self.catalog.world_edid
    }

    pub fn has_catalog(&self) -> bool {
        !self.catalog.is_empty()
    }

    pub fn active_keys(&self) -> &[LodTileKey] {
        &self.active_keys
    }

    pub fn get_tile(&self, key: &LodTileKey) -> Option<&LodTileRenderData> {
        self.cached.get(key)
    }

    pub fn clear_cache(&mut self) {
        self.cached.clear();
        self.active_keys.clear();
        self.last_center = None;
        self.last_active_count = 0;
        self.stats.active_tiles = 0;
        self.stats.active_terrain_tiles = 0;
        self.stats.active_block_tiles = 0;
        self.stats.active_triangles = 0;
        self.stats.cached_tiles = 0;
        self.stats.memory_bytes = 0;
    }

    /// Switch to a different worldspace's `WorldLodCatalog`, evicting all cached tiles and
    /// resetting active state while preserving lifetime `peak_memory_bytes` / `evicted_tiles`.
    pub fn switch_catalog(&mut self, catalog: WorldLodCatalog) {
        let evicted = self.cached.len();
        self.clear_cache();
        self.stats.evicted_tiles += evicted;
        self.stats.has_catalog = !catalog.is_empty();
        self.catalog = catalog;
    }

    /// Update active LOD rings around `player_cell`, loading missing tiles through `loader` and
    /// enforcing `max_tiles`, `max_triangles`, and `max_memory_bytes` via LRU eviction.
    pub fn update_with_loader<F>(
        &mut self,
        player_cell: (i32, i32),
        active_cells: &HashSet<(i32, i32)>,
        mut loader: F,
    ) -> LodUpdateDelta
    where
        F: FnMut(LodTileKey) -> Option<LodMeshData>,
    {
        self.update_with_catalog_loader(player_cell, active_cells, |_, key| loader(key))
    }

    /// Borrow the catalog on a cache miss so VFS loaders can resolve paths
    /// without making a copy of the whole world's directory each frame.
    pub fn update_with_catalog_loader(
        &mut self,
        player_cell: (i32, i32),
        active_cells: &HashSet<(i32, i32)>,
        mut loader: impl FnMut(&WorldLodCatalog, LodTileKey) -> Option<LodMeshData>,
    ) -> LodUpdateDelta {
        if self.catalog.is_empty() {
            return LodUpdateDelta::default();
        }
        if self.last_center == Some(player_cell) && self.last_active_count == active_cells.len() {
            return LodUpdateDelta::default();
        }
        self.tick = self.tick.wrapping_add(1);
        self.last_center = Some(player_cell);
        self.last_active_count = active_cells.len();

        let (planned, skipped_covered) =
            select_lod_tiles(&self.catalog, player_cell, active_cells, self.max_tiles);

        let mut new_active: Vec<LodTileKey> = Vec::with_capacity(planned.len());
        let mut added_keys = Vec::new();
        let mut tri_accum = 0usize;

        for key in planned {
            if new_active.len() >= self.max_tiles {
                break;
            }
            let touches = quad_touches_active(key.gx, key.gy, key.level, active_cells, 0);
            let z_offset = if key.kind == LodTileKind::Terrain && touches {
                LOD_BORDER_Z_OFFSET
            } else {
                0.0
            };

            let loaded_now = if let Some(existing) = self.cached.get_mut(&key) {
                existing.last_used_tick = self.tick;
                existing.set_z_offset(z_offset);
                false
            } else if let Some(mesh) = loader(&self.catalog, key) {
                if mesh.is_empty() {
                    continue;
                }
                let data = LodTileRenderData::from_mesh(&mesh, z_offset, self.tick);
                self.cached.insert(key, data);
                self.stats.tiles_loaded += 1;
                true
            } else {
                continue;
            };

            let tile_tris = self.cached[&key].triangle_count;
            // Always allow the very first terrain tile, then respect `max_triangles` strictly.
            if !new_active.is_empty() && tri_accum + tile_tris > self.max_triangles {
                if key.kind == LodTileKind::Blocks {
                    // Skip heavy block tile that would blow triangle budget; keep scanning smaller ones.
                    continue;
                }
                // For terrain, skip distant tiles past the triangle ceiling.
                continue;
            }
            tri_accum += tile_tris;
            new_active.push(key);
            if loaded_now {
                added_keys.push(key);
            }
        }

        let active_set: HashSet<LodTileKey> = new_active.iter().copied().collect();
        let evicted_keys = self.evict_over_budget(&active_set, player_cell);
        if !evicted_keys.is_empty() {
            new_active.retain(|k| self.cached.contains_key(k));
            tri_accum = new_active
                .iter()
                .filter_map(|k| self.cached.get(k))
                .map(|t| t.triangle_count)
                .sum();
        }
        let changed = self.active_keys != new_active || !added_keys.is_empty() || !evicted_keys.is_empty();
        self.active_keys = new_active;

        let mut active_terrain = 0usize;
        let mut active_blocks = 0usize;
        for k in &self.active_keys {
            match k.kind {
                LodTileKind::Terrain => active_terrain += 1,
                LodTileKind::Blocks => active_blocks += 1,
            }
        }
        let mem_bytes: usize = self.cached.values().map(|t| t.byte_size).sum();
        self.stats.has_catalog = true;
        self.stats.active_tiles = self.active_keys.len();
        self.stats.active_terrain_tiles = active_terrain;
        self.stats.active_block_tiles = active_blocks;
        self.stats.active_triangles = tri_accum;
        self.stats.cached_tiles = self.cached.len();
        self.stats.memory_bytes = mem_bytes;
        self.stats.skipped_covered_tiles = skipped_covered;
        if mem_bytes > self.stats.peak_memory_bytes {
            self.stats.peak_memory_bytes = mem_bytes;
        }

        LodUpdateDelta {
            changed,
            added_keys,
            evicted_keys,
        }
    }

    fn evict_over_budget(
        &mut self,
        active_set: &HashSet<LodTileKey>,
        player_cell: (i32, i32),
    ) -> Vec<LodTileKey> {
        let mut total_bytes: usize = self.cached.values().map(|t| t.byte_size).sum();
        if total_bytes <= self.max_memory_bytes && self.cached.len() <= self.max_cached_tiles {
            return Vec::new();
        }
        // Evict inactive tiles first (oldest LRU tick, then farthest distance).
        let mut candidates: Vec<(bool, u64, std::cmp::Reverse<i32>, LodTileKey)> = self
            .cached
            .iter()
            .map(|(&k, t)| {
                let is_active = active_set.contains(&k);
                let dist = chebyshev_dist_to_quad(player_cell, k.gx, k.gy, k.level);
                (is_active, t.last_used_tick, std::cmp::Reverse(dist), k)
            })
            .collect();
        candidates.sort_unstable();

        let mut evicted = Vec::new();
        for (is_active, _, _, key) in candidates {
            if total_bytes <= self.max_memory_bytes && self.cached.len() <= self.max_cached_tiles {
                break;
            }
            if is_active {
                // Only drop an active tile if strictly exceeding memory budget.
                if total_bytes <= self.max_memory_bytes {
                    break;
                }
            }
            if let Some(removed) = self.cached.remove(&key) {
                total_bytes = total_bytes.saturating_sub(removed.byte_size);
                self.stats.evicted_tiles += 1;
                evicted.push(key);
            }
        }
        evicted
    }

    /// Helper: compute a tile's world-space `(min_x, min_y, max_x, max_y)`.
    #[inline]
    pub fn tile_world_rect(key: LodTileKey) -> (f32, f32, f32, f32) {
        let x0 = (key.gx as f32) * LOD_CELL_SIZE;
        let y0 = (key.gy as f32) * LOD_CELL_SIZE;
        let span = key.world_span();
        (x0, y0, x0 + span, y0 + span)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::lod::{DlodSettings, LodTileEntry};

    fn synthetic_catalog() -> WorldLodCatalog {
        let mut cat = WorldLodCatalog::new("WastelandNV");
        cat.settings = Some(DlodSettings {
            min_level: 4,
            max_level: 32,
            stride: 128,
            sw_x: -64,
            sw_y: -64,
            ne_x: 63,
            ne_y: 63,
            min_block_level: 4,
        });
        for level in [32u32, 16, 8, 4] {
            let step = level as i32;
            let mut y = -64;
            while y < 64 {
                let mut x = -64;
                while x < 64 {
                    let key = LodTileKey::new(LodTileKind::Terrain, level, x, y);
                    cat.tiles.insert(
                        key,
                        LodTileEntry {
                            key,
                            mesh_path: format!("terrain_{level}_{x}_{y}.nif"),
                            diffuse_path: Some(format!("tex_{level}_{x}_{y}.dds")),
                        },
                    );
                    x += step;
                }
                y += step;
            }
        }
        // Add a few level4 block tiles near Goodsprings
        for &(x, y) in &[(-20, 0), (-16, 0), (-16, -4), (-12, 0), (-20, 4)] {
            let key = LodTileKey::new(LodTileKind::Blocks, 4, x, y);
            cat.tiles.insert(
                key,
                LodTileEntry {
                    key,
                    mesh_path: format!("blocks_4_{x}_{y}.nif"),
                    diffuse_path: Some("buildings.dds".into()),
                },
            );
        }
        cat
    }

    fn dummy_mesh(key: LodTileKey, tris: usize) -> LodMeshData {
        let nv = tris + 2;
        let mut positions = Vec::with_capacity(nv);
        let mut normals = Vec::with_capacity(nv);
        let mut uvs = Vec::with_capacity(nv);
        for i in 0..nv {
            positions.push([i as f32 * 10.0, (i % 16) as f32 * 10.0, 8500.0]);
            normals.push([0.0, 0.0, 1.0]);
            uvs.push([0.5, 0.5]);
        }
        let mut indices = Vec::with_capacity(tris * 3);
        for t in 0..tris as u32 {
            indices.extend_from_slice(&[0, t + 1, t + 2]);
        }
        let mut m = LodMeshData {
            key,
            positions,
            normals,
            uvs,
            indices,
            diffuse_path: Some("tex.dds".into()),
            bbox_min: [0.0; 3],
            bbox_max: [0.0; 3],
            min_surface_z: 8500.0,
            max_surface_z: 8500.0,
            stripped_degenerate_tris: 0,
        };
        m.recompute_bounds();
        m
    }

    #[test]
    fn quadtree_terrain_tiles_are_strictly_non_overlapping() {
        let cat = synthetic_catalog();
        let mut active = HashSet::new();
        for dy in -1..=1 {
            for dx in -1..=1 {
                active.insert((-17 + dx, dy));
            }
        }
        let (sel, _) = select_lod_tiles(&cat, (-17, 0), &active, LOD_MAX_ACTIVE_TILES);
        assert!(!sel.is_empty());
        assert!(sel.len() <= LOD_MAX_ACTIVE_TILES);

        let terrain: Vec<LodTileKey> = sel
            .iter()
            .copied()
            .filter(|k| k.kind == LodTileKind::Terrain)
            .collect();
        // Verify pairwise disjointness of all terrain quads
        for i in 0..terrain.len() {
            let a = terrain[i];
            for b in &terrain[i + 1..] {
                let ax1 = a.gx + a.level as i32;
                let ay1 = a.gy + a.level as i32;
                let bx1 = b.gx + b.level as i32;
                let by1 = b.gy + b.level as i32;
                let overlap = a.gx < bx1 && ax1 > b.gx && a.gy < by1 && ay1 > b.gy;
                assert!(!overlap, "terrain LOD quads overlap: {a:?} vs {b:?}");
            }
        }
        // Should contain fine level4 near (-17, 0) AND coarse level32 farther away
        assert!(terrain.iter().any(|k| k.level == 4));
        assert!(terrain.iter().any(|k| k.level == 32));
        // Should include at least one distant block tile
        assert!(sel.iter().any(|k| k.kind == LodTileKind::Blocks));
    }

    #[test]
    fn skips_quad_fully_covered_by_active_cells_and_offsets_border() {
        let cat = synthetic_catalog();
        // Cover the entire level4 quad (-20..=-17, 0..=3)
        let mut active = HashSet::new();
        for y in 0..4 {
            for x in -20..-16 {
                active.insert((x, y));
            }
        }
        let (sel, skipped) = select_lod_tiles(&cat, (-18, 1), &active, LOD_MAX_ACTIVE_TILES);
        assert!(skipped >= 1);
        assert!(!sel.contains(&LodTileKey::new(LodTileKind::Terrain, 4, -20, 0)));

        // Partial 3x3 overlap applies `-24.0` Z skirt offset
        let mut active3 = HashSet::new();
        for dy in -1..=1 {
            for dx in -1..=1 {
                active3.insert((-17 + dx, dy));
            }
        }
        let mut mgr = WorldLodManager::new(cat);
        let _ = mgr.update_with_loader((-17, 0), &active3, |k| Some(dummy_mesh(k, 800)));
        let t = mgr
            .get_tile(&LodTileKey::new(LodTileKind::Terrain, 4, -20, 0))
            .expect("partial overlap tile present");
        assert!((t.z_offset - LOD_BORDER_Z_OFFSET).abs() < 1e-3);
    }

    #[test]
    fn catalog_loader_borrows_the_current_index_only_when_loading() {
        let mut mgr = WorldLodManager::new(synthetic_catalog());
        let catalog = std::ptr::from_ref(mgr.catalog());
        let active = HashSet::new();
        let delta = mgr.update_with_catalog_loader((-17, 0), &active, |index, key| {
            assert_eq!(std::ptr::from_ref(index), catalog);
            assert!(index.tiles.contains_key(&key));
            Some(dummy_mesh(key, 100))
        });
        assert!(!delta.added_keys.is_empty());
        let stable = mgr.update_with_catalog_loader((-17, 0), &active, |_, _| {
            panic!("unchanged window requested a tile")
        });
        assert!(!stable.changed);
    }

    #[test]
    fn enforces_triangle_and_memory_budget_with_lru_eviction() {
        let cat = synthetic_catalog();
        let mut mgr = WorldLodManager::new(cat).with_limits(40, 10_000, 1024 * 1024);
        mgr.max_cached_tiles = 12;
        let active = HashSet::new();
        for step in 0..10 {
            let cell = (-24 + step * 4, -10 + step * 3);
            let _ = mgr.update_with_loader(cell, &active, |k| Some(dummy_mesh(k, 1200)));
            assert!(mgr.stats.active_triangles <= 10_000);
            assert!(mgr.stats.memory_bytes <= 1024 * 1024);
        }
        assert!(mgr.stats.evicted_tiles > 0);
    }
}
