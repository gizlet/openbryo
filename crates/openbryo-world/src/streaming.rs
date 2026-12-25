//! Seamless sliding-window exterior worldspace cell streaming & `< 256 MiB` memory budget
//! enforcement across the Mojave Wasteland (both Raw `Data/` and Standalone `PackedData` v13 1×1 tiles).
//!
//! Maintains an LRU tile cache (`max_cached_tiles = 12`) plus the active `(2r+1)×(2r+1)` sliding
//! window centered on `(floor(x / 4096), floor(y / 4096))`. Crossing a cell boundary loads ONLY
//! newly entered edge tiles, evicts stale inactive tiles & oversized `NifCache` entries to hold
//! total memory strictly below `256 MiB` on 1 GiB handhelds, and assembles the active `Scene`
//! + `SpatialCollider` + stitched `NAVM` while preserving live actor runtimes & companions.

use std::collections::{HashMap, HashSet};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{EsmIndex, NavMeshRecord, PlacedActor, PlacedRef};
use openbryo_formats::math::{Aabb, Vec3};
use openbryo_formats::{FormatError, Result};

use crate::actors::{build_actor_instances, ActorInstance};
use crate::effects::SceneParticleEmitter;
use crate::gameplay::PlacedExplosive;
use crate::physics::{ColliderTri, SpatialCollider, WindowCollider};
use crate::rpg::{ActorRuntime, RpgState};
use crate::scene::{
    build_door_instances, build_grass_patches, build_swing_door_instances,
    collect_unique_nif_paths, compact_building_footprints, compute_exterior_walk_spawn, emit_refr,
    extract_refr_particle_emitters, finalize_batches, finalize_stats, is_refr_initially_enabled,
    lookup_furniture_markers, try_build_activator, try_build_container, try_build_furniture,
    try_build_terminal, try_extract_building_footprint, try_extract_point_light,
    try_extract_pwat_plane, try_extract_scene_marker, try_extract_sound_emitter,
    try_extract_trigger_volume, try_promote_scripted_target_bottle, ActivatorInstance,
    BatchBuilder, BatchKey, ContainerInstance, DoorInstance, FurnitureInstance, NifCache,
    PointLight, Scene, SceneMarker, SceneSoundEmitter, SceneStats, SwingDoorInstance,
    TargetBottleInstance, TerminalInstance, TriggerVolume, WaterPlane, WorldItemInstance,
};
use crate::terrain::{
    build_land_batches, scatter_land_grass, GrassInstance, GrassPatch, TerrainHeightMap, CELL_SIZE,
};
use crate::{MeshBatch, Vertex};

/// Strict handheld memory ceiling for streamed exterior tiles + active scene + NIF + GPU textures.
pub const STREAMING_MEMORY_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// Default maximum exterior 1×1 tiles retained in the LRU cache (active 3×3 = 9 + 3 warm).
pub const MAX_CACHED_TILES_DEFAULT: usize = 12;
/// Strict CPU cap for cross-cell parsed `NifCache` entries (`<= 32 MiB`).
pub const MAX_NIF_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Convert world `(x, y)` coordinates to Bethesda exterior cell grid `(gx, gy)`.
#[inline]
pub fn world_pos_to_grid(x: f32, y: f32) -> (i32, i32) {
    (
        (x / CELL_SIZE).floor() as i32,
        (y / CELL_SIZE).floor() as i32,
    )
}

/// Pure sliding-window diff returning `(cells_to_unload, cells_to_load)` when moving from
/// `loaded_keys` to a square window centered at `new_center` with half-extent `radius`.
pub fn diff_streaming_window(
    loaded_keys: &HashSet<(i32, i32)>,
    new_center: (i32, i32),
    radius: i32,
) -> (Vec<(i32, i32)>, Vec<(i32, i32)>) {
    let r = radius.clamp(0, 4);
    let (cx, cy) = new_center;
    let mut desired = HashSet::with_capacity(((2 * r + 1) * (2 * r + 1)) as usize);
    for gy in (cy - r)..=(cy + r) {
        for gx in (cx - r)..=(cx + r) {
            desired.insert((gx, gy));
        }
    }

    let mut to_unload: Vec<(i32, i32)> = loaded_keys
        .iter()
        .copied()
        .filter(|k| !desired.contains(k))
        .collect();
    to_unload.sort_unstable();

    let mut to_load: Vec<(i32, i32)> = desired
        .iter()
        .copied()
        .filter(|k| !loaded_keys.contains(k))
        .collect();
    to_load.sort_unstable();

    (to_unload, to_load)
}

/// Live memory telemetry exposed by `WorldStreamer` / `StreamingMemoryBudget`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamingBudgetStats {
    pub cpu_bytes: usize,
    pub cached_tiles_bytes: usize,
    pub active_scene_bytes: usize,
    pub nif_cache_bytes: usize,
    pub gpu_tex_bytes: usize,
    pub lod_bytes: usize,
    pub statics_lru_bytes: usize,
    pub index_bytes: usize,
    pub active_tiles: usize,
    pub cached_tiles: usize,
    pub evicted_tiles: usize,
    pub evicted_nifs: usize,
    pub peak_total_bytes: usize,
}

impl StreamingBudgetStats {
    #[inline]
    pub fn total_bytes(&self) -> usize {
        self.cpu_bytes
            .saturating_add(self.gpu_tex_bytes)
            .saturating_add(self.lod_bytes)
            .saturating_add(self.statics_lru_bytes)
            .saturating_add(self.index_bytes)
    }

    #[inline]
    pub fn peak_total_mib(&self) -> f64 {
        self.peak_total_bytes as f64 / (1024.0 * 1024.0)
    }
}

/// Handheld streaming memory budget controller (`< 256 MiB` total, `<= 12` cached tiles, `<= 32 MiB` NIF cache).
#[derive(Clone, Debug)]
pub struct StreamingMemoryBudget {
    pub max_total_bytes: usize,
    pub max_nif_cache_bytes: usize,
    pub max_cached_tiles: usize,
    pub stats: StreamingBudgetStats,
}

impl Default for StreamingMemoryBudget {
    fn default() -> Self {
        Self {
            max_total_bytes: STREAMING_MEMORY_BUDGET_BYTES,
            max_nif_cache_bytes: MAX_NIF_CACHE_BYTES,
            max_cached_tiles: MAX_CACHED_TILES_DEFAULT,
            stats: StreamingBudgetStats::default(),
        }
    }
}

impl StreamingMemoryBudget {
    pub fn new(max_total_bytes: usize, max_cached_tiles: usize) -> Self {
        Self {
            max_total_bytes,
            max_nif_cache_bytes: MAX_NIF_CACHE_BYTES.min(max_total_bytes / 4),
            max_cached_tiles: max_cached_tiles.max(9),
            stats: StreamingBudgetStats::default(),
        }
    }

    /// Record current live sizes and update `peak_total_bytes`.
    pub fn update_sample(
        &mut self,
        cached_tiles_bytes: usize,
        active_scene_bytes: usize,
        nif_cache_bytes: usize,
        gpu_tex_bytes: usize,
        active_tiles: usize,
        cached_tiles: usize,
    ) {
        let cpu_bytes = cached_tiles_bytes
            .saturating_add(active_scene_bytes)
            .saturating_add(nif_cache_bytes);
        let total = cpu_bytes
            .saturating_add(gpu_tex_bytes)
            .saturating_add(self.stats.lod_bytes)
            .saturating_add(self.stats.statics_lru_bytes)
            .saturating_add(self.stats.index_bytes);
        self.stats.cpu_bytes = cpu_bytes;
        self.stats.cached_tiles_bytes = cached_tiles_bytes;
        self.stats.active_scene_bytes = active_scene_bytes;
        self.stats.nif_cache_bytes = nif_cache_bytes;
        self.stats.gpu_tex_bytes = gpu_tex_bytes;
        self.stats.active_tiles = active_tiles;
        self.stats.cached_tiles = cached_tiles;
        if total > self.stats.peak_total_bytes {
            self.stats.peak_total_bytes = total;
        }
    }

    /// Record live World LOD CPU+VRAM bytes and refresh `peak_total_bytes`.
    pub fn set_lod_bytes(&mut self, lod_bytes: usize) {
        self.stats.lod_bytes = lod_bytes;
        let total = self.stats.total_bytes();
        if total > self.stats.peak_total_bytes {
            self.stats.peak_total_bytes = total;
        }
    }

    /// Record live `StaticMeshPack` decoded LRU cache bytes and refresh `peak_total_bytes`.
    pub fn set_statics_lru_bytes(&mut self, statics_lru_bytes: usize) {
        self.stats.statics_lru_bytes = statics_lru_bytes;
        let total = self.stats.total_bytes();
        if total > self.stats.peak_total_bytes {
            self.stats.peak_total_bytes = total;
        }
    }

    /// Record resident `index.obidx` / ESM index size (bytes) and refresh `peak_total_bytes`.
    pub fn set_index_bytes(&mut self, index_bytes: usize) {
        self.stats.index_bytes = index_bytes;
        let total = self.stats.total_bytes();
        if total > self.stats.peak_total_bytes {
            self.stats.peak_total_bytes = total;
        }
    }
}

/// Single exterior grid cell `(gx, gy)` cached in memory for sliding-window streaming.
#[derive(Clone, Debug)]
pub struct CellChunk {
    pub grid: (i32, i32),
    pub cell_form_id: Option<u32>,
    pub encounter_zone_id: Option<u32>,
    pub acoustic_space_id: Option<u32>,
    pub label: String,
    pub water_height: Option<f32>,
    pub water_id: Option<u32>,
    pub extra_water_planes: Vec<WaterPlane>,
    pub terrain_heights: Option<Vec<f32>>,
    pub batches: Vec<MeshBatch>,
    /// Initially hidden placements already enabled by the caller's live state.
    /// A chunk keeps triangles without a collision index, so preserve this
    /// small exception list until the window builds its single collider.
    pub enabled_script_refs: Vec<u32>,
    /// Tagged collider triangles `(verts, havok_material, refr_form_id)`.
    pub collider_tris: Vec<([Vec3; 3], u8, u32)>,
    pub point_lights: Vec<PointLight>,
    pub doors: Vec<DoorInstance>,
    pub swing_doors: Vec<SwingDoorInstance>,
    pub actors: Vec<ActorInstance>,
    pub world_items: Vec<WorldItemInstance>,
    pub containers: Vec<ContainerInstance>,
    pub activators: Vec<ActivatorInstance>,
    pub terminals: Vec<TerminalInstance>,
    pub furniture: Vec<FurnitureInstance>,
    pub target_bottles: Vec<TargetBottleInstance>,
    pub navmeshes: Vec<NavMeshRecord>,
    pub markers: Vec<SceneMarker>,
    pub triggers: Vec<TriggerVolume>,
    pub sound_emitters: Vec<SceneSoundEmitter>,
    pub grass_patches: Vec<GrassPatch>,
    pub particle_emitters: Vec<SceneParticleEmitter>,
    pub placed_explosives: Vec<PlacedExplosive>,
    pub building_footprints: Vec<[f32; 4]>,
    pub refrs_total: usize,
    pub refrs_rendered: usize,
    pub persistent_refrs: usize,
    pub nifs_failed: usize,
    /// Monotonic LRU tick refreshed whenever this tile sits inside the active sliding window.
    pub last_used_tick: u64,
}

impl CellChunk {
    /// Convert a pre-baked 1×1 exterior `.obcell` `Scene` into a streamable `CellChunk`.
    pub fn from_tile_scene(grid: (i32, i32), mut scene: Scene) -> Self {
        let collider = std::mem::take(&mut scene.collider);
        let mut chunk = Self::from_tile_parts(grid, scene, collider.terrain(), collider.raw_triangles());
        chunk.capture_script_visibility(|id| !collider.is_ref_disabled(id));
        chunk
    }

    /// Streamed tiles keep source triangles until the active window is assembled.
    /// The supplied terrain and triangles replace any collision data in `scene`.
    pub fn from_tile_parts(
        grid: (i32, i32),
        scene: Scene,
        terrain: &TerrainHeightMap,
        triangles: &[ColliderTri],
    ) -> Self {
        let terrain_heights = terrain.cells().get(&grid).cloned();
        let collider_tris = triangles.iter()
            .map(|t| ([t.v0, t.v1, t.v2], t.havok_material, t.refr_form_id))
            .collect();
        let label = strip_grid_suffix(&scene.display_name);
        Self {
            grid,
            cell_form_id: scene.cell_form_id,
            encounter_zone_id: scene.encounter_zone_id,
            acoustic_space_id: scene.acoustic_space_id,
            label,
            water_height: scene.water.map(|w| w.height),
            water_id: scene.water.and_then(|w| w.water_id),
            extra_water_planes: scene.extra_water_planes,
            terrain_heights,
            batches: scene.batches,
            enabled_script_refs: Vec::new(),
            collider_tris,
            point_lights: scene.point_lights,
            doors: scene.doors,
            swing_doors: scene.swing_doors,
            actors: scene.actors,
            world_items: scene.world_items,
            containers: scene.containers,
            activators: scene.activators,
            terminals: scene.terminals,
            furniture: scene.furniture,
            target_bottles: scene.target_bottles,
            navmeshes: scene.navmeshes,
            markers: scene.markers,
            triggers: scene.triggers,
            sound_emitters: scene.sound_emitters,
            grass_patches: scene.grass_patches,
            particle_emitters: scene.particle_emitters,
            placed_explosives: scene.placed_explosives,
            building_footprints: scene.building_footprints,
            refrs_total: scene.stats.refrs_total,
            refrs_rendered: scene.stats.refrs_rendered,
            persistent_refrs: scene.stats.persistent_refrs,
            nifs_failed: scene.stats.nifs_missing_or_failed,
            last_used_tick: 0,
        }
    }

    pub fn capture_script_visibility(&mut self, is_enabled: impl Fn(u32) -> bool) {
        self.enabled_script_refs.clear();
        for batch in &self.batches {
            let id = batch.material.visibility_ref;
            if id != 0 && !self.enabled_script_refs.contains(&id) && is_enabled(id) {
                self.enabled_script_refs.push(id);
            }
        }
        self.enabled_script_refs.sort_unstable();
    }

    /// Approximate CPU RAM footprint (bytes) of this cached 1×1 exterior tile.
    pub fn approx_bytes(&self) -> usize {
        let batch_bytes = |b: &MeshBatch| -> usize {
            b.vertices.len() * std::mem::size_of::<Vertex>()
                + b.indices.len() * std::mem::size_of::<u32>()
                + b.texture_path.as_ref().map(|s| s.len()).unwrap_or(0)
                + 96
        };
        let mut total = 512usize + self.label.len() + self.enabled_script_refs.capacity() * 4;
        if let Some(h) = &self.terrain_heights {
            total += h.len() * 4;
        }
        for b in &self.batches {
            total += batch_bytes(b);
        }
        total += self.collider_tris.len() * 44;
        for a in &self.actors {
            total += 256;
            for b in &a.batches {
                total += batch_bytes(b);
            }
        }
        for it in &self.world_items {
            total += 128;
            for b in &it.batches {
                total += batch_bytes(b);
            }
        }
        for tb in &self.target_bottles {
            total += 96;
            for b in &tb.batches {
                total += batch_bytes(b);
            }
        }
        for nm in &self.navmeshes {
            total += nm.vertices.len() * 12 + nm.triangles.len() * 24 + nm.external_conns.len() * 12 + 64;
        }
        total += self.doors.len() * 160
            + self.containers.len() * 160
            + self.activators.len() * 128
            + self.markers.len() * 96
            + self.triggers.len() * 128
            + self.building_footprints.len() * 16;
        total
    }
}

fn strip_grid_suffix(s: &str) -> String {
    if let Some(idx) = s.rfind(" (") {
        if s.ends_with(')') {
            return s[..idx].to_string();
        }
    }
    s.to_string()
}

#[derive(Clone, Debug, Default)]
pub struct StreamUpdate {
    pub shifted: bool,
    pub old_center: (i32, i32),
    pub new_center: (i32, i32),
    pub unloaded_cells: Vec<(i32, i32)>,
    pub loaded_cells: Vec<(i32, i32)>,
    pub evicted_tiles: usize,
}

/// Sliding-window exterior worldspace streamer supporting BOTH Raw `Data/` AND Standalone Packed 1×1 `.obcell` tiles
/// with strict `< 256 MiB` memory budget enforcement.
pub struct WorldStreamer {
    pub world_edid: String,
    pub world_form_id: Option<u32>,
    pub world_label: String,
    pub center_grid: (i32, i32),
    pub radius: i32,
    pub chunks: HashMap<(i32, i32), CellChunk>,
    pub active_window: HashSet<(i32, i32)>,
    pub budget: StreamingMemoryBudget,
    pub is_packed_mode: bool,
    lru_tick: u64,
    last_gpu_tex_bytes: usize,
    /// Persistent worldspace REFRs & actors bucketed once by `(gx, gy)` to avoid re-scanning
    /// the persistent `GRUP` on every cell boundary crossing.
    persistent_refrs_by_cell: HashMap<(i32, i32), Vec<PlacedRef>>,
    persistent_actors_by_cell: HashMap<(i32, i32), Vec<PlacedActor>>,
    persistent_loaded: bool,
}

impl WorldStreamer {
    /// Initialize a Raw ESM/BSA `WorldStreamer` centered at `(cx, cy)` and load the initial `(2r+1)x(2r+1)` grid.
    pub fn open(
        vfs: &Vfs,
        esm: &EsmIndex,
        world_edid: &str,
        cx: i32,
        cy: i32,
        radius: i32,
        nif_cache: &mut NifCache,
    ) -> Result<(Self, Scene)> {
        let world = esm
            .find_world(world_edid)
            .ok_or_else(|| FormatError::NotFound(format!("worldspace '{world_edid}' not found")))?;
        let world_label = if !world.full_name.is_empty() {
            world.full_name.clone()
        } else {
            world.edid.clone()
        };

        let mut streamer = Self {
            world_edid: world.edid.clone(),
            world_form_id: Some(world.form_id),
            world_label,
            center_grid: (cx, cy),
            radius: radius.clamp(0, 4),
            chunks: HashMap::new(),
            active_window: HashSet::new(),
            budget: StreamingMemoryBudget::default(),
            is_packed_mode: false,
            lru_tick: 1,
            last_gpu_tex_bytes: 0,
            persistent_refrs_by_cell: HashMap::new(),
            persistent_actors_by_cell: HashMap::new(),
            persistent_loaded: false,
        };

        streamer.load_persistent_buckets(esm)?;
        let r = streamer.radius;
        for gy in (cy - r)..=(cy + r) {
            for gx in (cx - r)..=(cx + r) {
                streamer.active_window.insert((gx, gy));
                if let Some(mut chunk) = streamer.build_single_chunk(vfs, esm, gx, gy, nif_cache)? {
                    chunk.last_used_tick = streamer.lru_tick;
                    streamer.chunks.insert((gx, gy), chunk);
                }
            }
        }

        let scene = streamer.assemble_scene(nif_cache.len());
        streamer.enforce_memory_budget(nif_cache, scene.approx_bytes(), 0);
        Ok((streamer, scene))
    }

    /// Initialize a Standalone Packed 1×1 `.obcell` (or custom tile-loader) `WorldStreamer` centered at `(cx, cy)`.
    #[allow(clippy::too_many_arguments)]
    pub fn open_with_tile_loader<F>(
        esm: &EsmIndex,
        world_edid: &str,
        cx: i32,
        cy: i32,
        radius: i32,
        nif_cache: &mut NifCache,
        gpu_tex_bytes: usize,
        mut load_tile: F,
    ) -> Result<(Self, Scene)>
    where
        F: FnMut(i32, i32) -> Result<Option<CellChunk>>,
    {
        let world_meta = esm.find_world(world_edid);
        let world_form_id = world_meta.map(|w| w.form_id);
        let world_label = world_meta
            .map(|w| {
                if !w.full_name.is_empty() {
                    w.full_name.clone()
                } else {
                    w.edid.clone()
                }
            })
            .unwrap_or_else(|| world_edid.to_string());

        let mut streamer = Self {
            world_edid: world_meta
                .map(|w| w.edid.clone())
                .unwrap_or_else(|| world_edid.to_string()),
            world_form_id,
            world_label,
            center_grid: (cx, cy),
            radius: radius.clamp(0, 4),
            chunks: HashMap::new(),
            active_window: HashSet::new(),
            budget: StreamingMemoryBudget::default(),
            is_packed_mode: true,
            lru_tick: 1,
            last_gpu_tex_bytes: gpu_tex_bytes,
            persistent_refrs_by_cell: HashMap::new(),
            persistent_actors_by_cell: HashMap::new(),
            persistent_loaded: true,
        };

        let r = streamer.radius;
        for gy in (cy - r)..=(cy + r) {
            for gx in (cx - r)..=(cx + r) {
                streamer.active_window.insert((gx, gy));
                if let Some(mut chunk) = load_tile(gx, gy)? {
                    chunk.last_used_tick = streamer.lru_tick;
                    streamer.chunks.insert((gx, gy), chunk);
                }
            }
        }

        if streamer.chunks.is_empty() {
            return Err(FormatError::NotFound(format!(
                "no packed exterior tiles found around ({cx},{cy}) in '{world_edid}'"
            )));
        }

        let scene = streamer.assemble_scene(nif_cache.len());
        streamer.enforce_memory_budget(nif_cache, scene.approx_bytes(), gpu_tex_bytes);
        Ok((streamer, scene))
    }

    /// Evict all cached tiles and persistent buckets belonging to the current worldspace,
    /// preserving lifetime `peak_total_bytes` and `evicted_tiles` telemetry, then open a new
    /// exterior `world_edid` centered at `(cx, cy)` (Raw ESM/BSA mode).
    pub fn switch_world(
        &mut self,
        vfs: &Vfs,
        esm: &EsmIndex,
        world_edid: &str,
        cx: i32,
        cy: i32,
        radius: i32,
        nif_cache: &mut NifCache,
    ) -> Result<Scene> {
        let world = esm
            .find_world(world_edid)
            .ok_or_else(|| FormatError::NotFound(format!("worldspace '{world_edid}' not found")))?;
        self.evict_all_for_world_switch();
        self.world_edid = world.edid.clone();
        self.world_form_id = Some(world.form_id);
        self.world_label = if !world.full_name.is_empty() {
            world.full_name.clone()
        } else {
            world.edid.clone()
        };
        self.center_grid = (cx, cy);
        self.radius = radius.clamp(0, 4);
        self.is_packed_mode = false;
        self.lru_tick += 1;

        self.load_persistent_buckets(esm)?;
        let r = self.radius;
        let cur_tick = self.lru_tick;
        for gy in (cy - r)..=(cy + r) {
            for gx in (cx - r)..=(cx + r) {
                self.active_window.insert((gx, gy));
                if let Some(mut chunk) = self.build_single_chunk(vfs, esm, gx, gy, nif_cache)? {
                    chunk.last_used_tick = cur_tick;
                    self.chunks.insert((gx, gy), chunk);
                }
            }
        }
        let scene = self.assemble_scene(nif_cache.len());
        self.enforce_memory_budget(nif_cache, scene.approx_bytes(), self.last_gpu_tex_bytes);
        Ok(scene)
    }

    /// Evict all cached tiles from the current worldspace and switch to `world_edid` centered at
    /// `(cx, cy)` using a packed 1×1 tile loader (preserving lifetime budget peak telemetry).
    #[allow(clippy::too_many_arguments)]
    pub fn switch_world_with_loader<F>(
        &mut self,
        esm: &EsmIndex,
        world_edid: &str,
        cx: i32,
        cy: i32,
        radius: i32,
        nif_cache: &mut NifCache,
        gpu_tex_bytes: usize,
        mut load_tile: F,
    ) -> Result<Scene>
    where
        F: FnMut(i32, i32) -> Result<Option<CellChunk>>,
    {
        self.evict_all_for_world_switch();
        let world_meta = esm.find_world(world_edid);
        self.world_edid = world_meta
            .map(|w| w.edid.clone())
            .unwrap_or_else(|| world_edid.to_string());
        self.world_form_id = world_meta.map(|w| w.form_id);
        self.world_label = world_meta
            .map(|w| {
                if !w.full_name.is_empty() {
                    w.full_name.clone()
                } else {
                    w.edid.clone()
                }
            })
            .unwrap_or_else(|| world_edid.to_string());
        self.center_grid = (cx, cy);
        self.radius = radius.clamp(0, 4);
        self.is_packed_mode = true;
        self.persistent_loaded = true;
        self.last_gpu_tex_bytes = gpu_tex_bytes;
        self.lru_tick += 1;

        let r = self.radius;
        let cur_tick = self.lru_tick;
        for gy in (cy - r)..=(cy + r) {
            for gx in (cx - r)..=(cx + r) {
                self.active_window.insert((gx, gy));
                if let Some(mut chunk) = load_tile(gx, gy)? {
                    chunk.last_used_tick = cur_tick;
                    self.chunks.insert((gx, gy), chunk);
                }
            }
        }
        if self.chunks.is_empty() {
            return Err(FormatError::NotFound(format!(
                "no packed exterior tiles found around ({cx},{cy}) in '{world_edid}'"
            )));
        }
        let scene = self.assemble_scene(nif_cache.len());
        self.enforce_memory_budget(nif_cache, scene.approx_bytes(), gpu_tex_bytes);
        Ok(scene)
    }

    fn evict_all_for_world_switch(&mut self) {
        self.budget.stats.evicted_tiles += self.chunks.len();
        self.chunks.clear();
        self.active_window.clear();
        self.persistent_refrs_by_cell.clear();
        self.persistent_actors_by_cell.clear();
        self.persistent_loaded = false;
        self.budget.stats.active_tiles = 0;
        self.budget.stats.cached_tiles = 0;
        self.budget.stats.cached_tiles_bytes = 0;
    }

    /// Expose current `StreamingBudgetStats` telemetry.
    pub fn budget_stats(&self) -> StreamingBudgetStats {
        self.budget.stats
    }

    /// Update tracked GPU texture cache bytes (called after `renderer.upload_scene`).
    pub fn record_gpu_tex_bytes(&mut self, gpu_tex_bytes: usize) {
        self.last_gpu_tex_bytes = gpu_tex_bytes;
        let cached_tiles_bytes: usize = self.chunks.values().map(|c| c.approx_bytes()).sum();
        let active_tiles = self
            .active_window
            .iter()
            .filter(|k| self.chunks.contains_key(k))
            .count();
        self.budget.update_sample(
            cached_tiles_bytes,
            self.budget.stats.active_scene_bytes,
            self.budget.stats.nif_cache_bytes,
            gpu_tex_bytes,
            active_tiles,
            self.chunks.len(),
        );
    }

    /// Update tracked World LOD CPU+VRAM bytes in the `< 256 MiB` total streaming budget.
    pub fn record_lod_bytes(&mut self, lod_bytes: usize) {
        self.budget.set_lod_bytes(lod_bytes);
    }

    /// Update tracked `StaticMeshPack` LRU cache bytes in the `< 256 MiB` total streaming budget.
    pub fn record_statics_lru_bytes(&mut self, statics_lru_bytes: usize) {
        self.budget.set_statics_lru_bytes(statics_lru_bytes);
    }

    /// Update tracked resident index size (bytes) in the `< 256 MiB` total streaming budget.
    pub fn record_index_bytes(&mut self, index_bytes: usize) {
        self.budget.set_index_bytes(index_bytes);
    }

    /// Check the player's current world XY position (Raw ESM/BSA mode); if they stepped into a new
    /// exterior cell, load ONLY newly entered edge chunks, evict stale LRU tiles to honor `< 256 MiB`,
    /// and rebuild `Scene`.
    pub fn update_for_player(
        &mut self,
        player_pos: Vec3,
        vfs: &Vfs,
        esm: &EsmIndex,
        nif_cache: &mut NifCache,
    ) -> Result<(StreamUpdate, Option<Scene>)> {
        let new_center = world_pos_to_grid(player_pos.x, player_pos.y);
        if new_center == self.center_grid {
            return Ok((
                StreamUpdate {
                    shifted: false,
                    old_center: self.center_grid,
                    new_center,
                    ..Default::default()
                },
                None,
            ));
        }

        let Some(world) = esm.find_world(&self.world_edid) else {
            return Ok((StreamUpdate::default(), None));
        };
        if !world.grid_index.contains_key(&new_center) {
            return Ok((StreamUpdate::default(), None));
        }

        let old_center = self.center_grid;
        let (to_unload, to_load) = diff_streaming_window(&self.active_window, new_center, self.radius);
        self.lru_tick += 1;
        let cur_tick = self.lru_tick;

        // Refresh active window membership
        let r = self.radius;
        self.active_window.clear();
        for gy in (new_center.1 - r)..=(new_center.1 + r) {
            for gx in (new_center.0 - r)..=(new_center.0 + r) {
                self.active_window.insert((gx, gy));
                if let Some(ch) = self.chunks.get_mut(&(gx, gy)) {
                    ch.last_used_tick = cur_tick;
                }
            }
        }

        let mut actually_loaded = Vec::new();
        for &(gx, gy) in &to_load {
            if self.chunks.contains_key(&(gx, gy)) {
                continue;
            }
            if let Some(mut chunk) = self.build_single_chunk(vfs, esm, gx, gy, nif_cache)? {
                chunk.last_used_tick = cur_tick;
                self.chunks.insert((gx, gy), chunk);
                actually_loaded.push((gx, gy));
            }
        }

        self.center_grid = new_center;
        let evicted = self.enforce_memory_budget(nif_cache, 0, self.last_gpu_tex_bytes);
        let scene = self.assemble_scene(nif_cache.len());
        let evicted2 = self.enforce_memory_budget(nif_cache, scene.approx_bytes(), self.last_gpu_tex_bytes);

        Ok((
            StreamUpdate {
                shifted: true,
                old_center,
                new_center,
                unloaded_cells: to_unload,
                loaded_cells: actually_loaded,
                evicted_tiles: evicted + evicted2,
            },
            Some(scene),
        ))
    }

    /// Check the player's current world XY position (Packed 1×1 `.obcell` / custom loader mode).
    /// Streams only newly entered 1×1 tiles not already warm in the LRU cache, evicts tiles beyond
    /// `max_cached_tiles` (default 12) or `< 256 MiB`, and assembles the fresh `3×3` `Scene`.
    pub fn update_for_player_with_loader<F>(
        &mut self,
        player_pos: Vec3,
        nif_cache: &mut NifCache,
        gpu_tex_bytes: usize,
        mut load_tile: F,
    ) -> Result<(StreamUpdate, Option<Scene>)>
    where
        F: FnMut(i32, i32) -> Result<Option<CellChunk>>,
    {
        self.last_gpu_tex_bytes = gpu_tex_bytes;
        let new_center = world_pos_to_grid(player_pos.x, player_pos.y);
        if new_center == self.center_grid {
            return Ok((
                StreamUpdate {
                    shifted: false,
                    old_center: self.center_grid,
                    new_center,
                    ..Default::default()
                },
                None,
            ));
        }

        let old_center = self.center_grid;
        let (to_unload, to_load) = diff_streaming_window(&self.active_window, new_center, self.radius);
        self.lru_tick += 1;
        let cur_tick = self.lru_tick;

        // First probe newly needed tiles; if none exist anywhere in the new window (walked past packed corridor),
        // keep current window gracefully instead of clearing the world.
        let mut newly_loaded_chunks: Vec<((i32, i32), CellChunk)> = Vec::new();
        for &(gx, gy) in &to_load {
            if self.chunks.contains_key(&(gx, gy)) {
                continue;
            }
            if let Some(mut ch) = load_tile(gx, gy)? {
                ch.last_used_tick = cur_tick;
                newly_loaded_chunks.push(((gx, gy), ch));
            }
        }

        let r = self.radius;
        let mut new_window = HashSet::with_capacity(((2 * r + 1) * (2 * r + 1)) as usize);
        for gy in (new_center.1 - r)..=(new_center.1 + r) {
            for gx in (new_center.0 - r)..=(new_center.0 + r) {
                new_window.insert((gx, gy));
            }
        }
        let any_tile_in_new_window = !newly_loaded_chunks.is_empty()
            || new_window.iter().any(|k| self.chunks.contains_key(k));
        if !any_tile_in_new_window {
            return Ok((StreamUpdate::default(), None));
        }

        self.active_window = new_window;
        for &k in &self.active_window {
            if let Some(ch) = self.chunks.get_mut(&k) {
                ch.last_used_tick = cur_tick;
            }
        }
        let mut actually_loaded = Vec::with_capacity(newly_loaded_chunks.len());
        for (k, ch) in newly_loaded_chunks {
            self.chunks.insert(k, ch);
            actually_loaded.push(k);
        }

        self.center_grid = new_center;
        let evicted = self.enforce_memory_budget(nif_cache, 0, gpu_tex_bytes);
        let scene = self.assemble_scene(nif_cache.len());
        let evicted2 = self.enforce_memory_budget(nif_cache, scene.approx_bytes(), gpu_tex_bytes);

        Ok((
            StreamUpdate {
                shifted: true,
                old_center,
                new_center,
                unloaded_cells: to_unload,
                loaded_cells: actually_loaded,
                evicted_tiles: evicted + evicted2,
            },
            Some(scene),
        ))
    }

    /// Enforce `max_cached_tiles`, `max_nif_cache_bytes`, and the strict `< 256 MiB` total memory budget.
    /// Evicts oldest LRU tiles outside `active_window` first, plus oldest `NifCache` entries when needed.
    pub fn enforce_memory_budget(
        &mut self,
        nif_cache: &mut NifCache,
        active_scene_bytes: usize,
        gpu_tex_bytes: usize,
    ) -> usize {
        let mut evicted_now = 0usize;

        // 1. Cap NIF cache to `max_nif_cache_bytes` (<= 32 MiB)
        let nif_evicted = nif_cache.enforce_byte_budget(self.budget.max_nif_cache_bytes);
        self.budget.stats.evicted_nifs += nif_evicted;

        // 2. Evict oldest inactive tiles whenever `chunks.len() > max_cached_tiles`
        //    OR total memory exceeds `max_total_bytes` (`256 MiB`).
        let mut inactive: Vec<(u64, (i32, i32), usize)> = self
            .chunks
            .iter()
            .filter(|(k, _)| !self.active_window.contains(k))
            .map(|(k, ch)| (ch.last_used_tick, *k, ch.approx_bytes()))
            .collect();
        inactive.sort_unstable_by_key(|(tick, _, _)| *tick);

        let mut cached_tiles_bytes: usize = self.chunks.values().map(|c| c.approx_bytes()).sum();
        let mut nif_bytes = nif_cache.approx_bytes();
        let fixed_overhead_bytes = self
            .budget
            .stats
            .lod_bytes
            .saturating_add(self.budget.stats.statics_lru_bytes)
            .saturating_add(self.budget.stats.index_bytes);

        for (_, key, sz) in inactive {
            let total = cached_tiles_bytes
                .saturating_add(active_scene_bytes)
                .saturating_add(nif_bytes)
                .saturating_add(gpu_tex_bytes)
                .saturating_add(fixed_overhead_bytes);
            if self.chunks.len() <= self.budget.max_cached_tiles
                && total <= self.budget.max_total_bytes
            {
                break;
            }
            if self.chunks.remove(&key).is_some() {
                cached_tiles_bytes = cached_tiles_bytes.saturating_sub(sz);
                evicted_now += 1;
                self.budget.stats.evicted_tiles += 1;
            }
        }

        // 3. If still over total budget, trim NifCache further down to 8 MiB
        let total = cached_tiles_bytes
            .saturating_add(active_scene_bytes)
            .saturating_add(nif_bytes)
            .saturating_add(gpu_tex_bytes)
            .saturating_add(fixed_overhead_bytes);
        if total > self.budget.max_total_bytes {
            let extra = nif_cache.enforce_byte_budget(8 * 1024 * 1024);
            self.budget.stats.evicted_nifs += extra;
            nif_bytes = nif_cache.approx_bytes();
        }

        let active_tiles = self
            .active_window
            .iter()
            .filter(|k| self.chunks.contains_key(k))
            .count();
        self.budget.update_sample(
            cached_tiles_bytes,
            active_scene_bytes,
            nif_bytes,
            gpu_tex_bytes,
            active_tiles,
            self.chunks.len(),
        );
        evicted_now
    }

    /// Merge existing live `ActorRuntime`s into a freshly streamed `Scene`'s actor list so kept
    /// actors preserve exact HP, combat state, hostility, and live position across cell crossings.
    pub fn preserve_actor_runtimes(
        old_runtimes: &[ActorRuntime],
        new_scene: &Scene,
        rpg: &RpgState,
    ) -> Vec<ActorRuntime> {
        let old_by_id: HashMap<u32, &ActorRuntime> =
            old_runtimes.iter().map(|rt| (rt.form_id, rt)).collect();
        let mut fresh = ActorRuntime::from_scene_actors(&new_scene.actors, rpg);
        for rt in &mut fresh {
            if let Some(prev) = old_by_id.get(&rt.form_id) {
                // A continuous tile shift must not reset combat targets, followers,
                // animation clocks or script state on actors that never left the scene.
                rt.clone_from(*prev);
            }
        }
        fresh
    }

    fn load_persistent_buckets(&mut self, esm: &EsmIndex) -> Result<()> {
        if self.persistent_loaded {
            return Ok(());
        }
        self.persistent_loaded = true;
        let Some(world) = esm.find_world(&self.world_edid) else {
            return Ok(());
        };
        let Ok(contents) = esm.load_persistent_in_bounds(
            world,
            -1.0e8,
            1.0e8,
            -1.0e8,
            1.0e8,
        ) else {
            // Standalone packed datasets without raw `.esm` cleanly skip persistent disk read.
            return Ok(());
        };
        for refr in contents.refrs {
            let g = world_pos_to_grid(refr.pos[0], refr.pos[1]);
            self.persistent_refrs_by_cell.entry(g).or_default().push(refr);
        }
        for actor in contents.actors {
            let g = world_pos_to_grid(actor.pos[0], actor.pos[1]);
            self.persistent_actors_by_cell.entry(g).or_default().push(actor);
        }
        Ok(())
    }

    fn build_single_chunk(
        &self,
        vfs: &Vfs,
        esm: &EsmIndex,
        gx: i32,
        gy: i32,
        nif_cache: &mut NifCache,
    ) -> Result<Option<CellChunk>> {
        let Some(world) = esm.find_world(&self.world_edid) else {
            return Ok(None);
        };
        let Some(&idx) = world.grid_index.get(&(gx, gy)) else {
            return Ok(None);
        };
        let cell = &world.cells[idx];
        let label = if !cell.full_name.is_empty() {
            cell.full_name.clone()
        } else if !cell.edid.is_empty() {
            cell.edid.clone()
        } else {
            self.world_label.clone()
        };

        let mut height_map = TerrainHeightMap::default();
        let mut terrain_batches = Vec::new();
        let mut grass_by_id: HashMap<u32, Vec<GrassInstance>> = HashMap::new();
        let cell_water_h = esm.resolve_cell_water_height(cell, Some(world));
        let mut all_refrs: Vec<PlacedRef> = Vec::new();
        let mut all_actors: Vec<PlacedActor> = Vec::new();
        let mut navmeshes: Vec<NavMeshRecord> = Vec::new();
        let mut placed_explosives: Vec<PlacedExplosive> = Vec::new();
        let mut seen_refrs: HashSet<u32> = HashSet::new();
        let mut seen_actors: HashSet<u32> = HashSet::new();
        let mut seen_pgres: HashSet<u32> = HashSet::new();
        let mut terrain_heights = None;

        if cell.child_grup.is_some() || !cell.overlay_child_grups.is_empty() {
            if let Ok(contents) = esm.load_cell_meta_contents(cell) {
                if let Some(land) = contents.land.as_ref() {
                    if let Some(h) = &land.heights {
                        terrain_heights = Some(h.clone());
                    }
                    let lb = build_land_batches(esm, gx, gy, land, &mut height_map);
                    terrain_batches.extend(lb);
                    scatter_land_grass(esm, gx, gy, land, &height_map, cell_water_h, &mut grass_by_id);
                }
                for refr in contents.refrs {
                    if seen_refrs.insert(refr.form_id) {
                        all_refrs.push(refr);
                    }
                }
                for actor in contents.actors {
                    if seen_actors.insert(actor.form_id) {
                        all_actors.push(actor);
                    }
                }
                for pgre in contents.placed_grenades {
                    if !pgre.initially_disabled && seen_pgres.insert(pgre.form_id) {
                        placed_explosives.push(PlacedExplosive::from_pgre(esm, &pgre));
                    }
                }
                navmeshes.extend(contents.navmeshes);
            }
        }

        let mut persistent_refrs = 0usize;
        if let Some(prefs) = self.persistent_refrs_by_cell.get(&(gx, gy)) {
            for refr in prefs {
                if seen_refrs.insert(refr.form_id) {
                    persistent_refrs += 1;
                    all_refrs.push(refr.clone());
                }
            }
        }
        if let Some(pactors) = self.persistent_actors_by_cell.get(&(gx, gy)) {
            for actor in pactors {
                if seen_actors.insert(actor.form_id) {
                    all_actors.push(actor.clone());
                }
            }
        }

        persistent_refrs += esm.include_controlled_models(&mut all_refrs);
        let refrs_total = all_refrs.len();
        let needed_paths = collect_unique_nif_paths(esm, &all_refrs);
        let nifs_failed = nif_cache.preload_parallel(vfs, &needed_paths);

        let mut builders: HashMap<BatchKey, BatchBuilder> = HashMap::new();
        let mut chunk_collider = SpatialCollider::default();
        let mut world_aabb = Aabb::EMPTY;
        let mut point_lights = Vec::new();
        let mut door_refrs: Vec<(&PlacedRef, Aabb)> = Vec::new();
        let mut swing_door_refrs: Vec<(&PlacedRef, Aabb)> = Vec::new();
        let mut world_items = Vec::new();
        let mut target_bottles = Vec::new();
        let mut containers = Vec::new();
        let mut activators = Vec::new();
        let mut terminals = Vec::new();
        let mut furniture = Vec::new();
        let mut markers = Vec::new();
        let mut triggers = Vec::new();
        let mut sound_emitters = Vec::new();
        let mut particle_emitters = Vec::new();
        let mut building_footprints = Vec::new();
        let mut extra_water_planes = Vec::new();
        let mut refrs_rendered = 0usize;

        for (i, refr) in all_refrs.iter().enumerate() {
            if let Some(mk) = try_extract_scene_marker(esm, refr) {
                markers.push(mk);
            }
            if let Some(tv) = try_extract_trigger_volume(esm, refr) {
                triggers.push(tv);
            }
            if let Some(em) = try_extract_sound_emitter(esm, refr) {
                sound_emitters.push(em);
            }
            let init_enabled = is_refr_initially_enabled(esm, refr);
            if let Some(pw) = try_extract_pwat_plane(esm, refr) {
                if init_enabled {
                    extra_water_planes.push(pw);
                    refrs_rendered += 1;
                }
                continue;
            }
            if init_enabled {
                if let Some(pl) = try_extract_point_light(esm, refr, i) {
                    point_lights.push(pl);
                }
                extract_refr_particle_emitters(vfs, esm, refr, nif_cache, &mut particle_emitters);
            }
            let refr_aabb = emit_refr(
                vfs,
                esm,
                refr,
                None,
                true,
                nif_cache,
                &mut builders,
                &mut world_items,
                &mut chunk_collider,
                &mut world_aabb,
                None,
            );
            if !init_enabled {
                if let Some(aabb) = refr_aabb {
                    if refr.xtel.is_some() {
                        door_refrs.push((refr, aabb));
                    }
                    if let Some(cont) = try_build_container(vfs, esm, refr, None, aabb) {
                        containers.push(cont);
                    }
                    if let Some(act) = try_build_activator(esm, refr, aabb) {
                        activators.push(act);
                    }
                } else if refr.xtel.is_some() {
                    let p = Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]);
                    let fallback = Aabb {
                        min: p.sub(Vec3::new(40.0, 40.0, 0.0)),
                        max: p.add(Vec3::new(40.0, 40.0, 140.0)),
                    };
                    door_refrs.push((refr, fallback));
                }
                if refr_aabb.is_some() {
                    try_promote_scripted_target_bottle(
                        esm,
                        refr,
                        &mut world_items,
                        &mut target_bottles,
                        None,
                    );
                }
                continue;
            }
            if let Some(aabb) = refr_aabb {
                refrs_rendered += 1;
                try_promote_scripted_target_bottle(
                    esm,
                    refr,
                    &mut world_items,
                    &mut target_bottles,
                    None,
                );
                if refr.xtel.is_some() {
                    door_refrs.push((refr, aabb));
                } else if esm
                    .base_objects
                    .get(&refr.base_id)
                    .map(|b| &b.sig == b"DOOR")
                    .unwrap_or(false)
                {
                    swing_door_refrs.push((refr, aabb));
                }
                if let Some(cont) = try_build_container(vfs, esm, refr, None, aabb) {
                    containers.push(cont);
                }
                if let Some(acti) = try_build_activator(esm, refr, aabb) {
                    activators.push(acti);
                }
                if let Some(term) = try_build_terminal(esm, refr, aabb) {
                    terminals.push(term);
                }
                if let Some(mut furn) = try_build_furniture(esm, refr, None, aabb) {
                    furn.markers = lookup_furniture_markers(esm, refr, nif_cache);
                    furniture.push(furn);
                }
                if let Some(fp) = try_extract_building_footprint(esm, refr, aabb) {
                    building_footprints.push(fp);
                }
            } else if refr.xtel.is_some() {
                let p = Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]);
                let fallback = Aabb {
                    min: p.sub(Vec3::new(40.0, 40.0, 0.0)),
                    max: p.add(Vec3::new(40.0, 40.0, 140.0)),
                };
                door_refrs.push((refr, fallback));
            }
        }

        let doors = build_door_instances(vfs, esm, &door_refrs, None);
        let swing_doors =
            build_swing_door_instances(vfs, esm, nif_cache, &swing_door_refrs, None);
        let actors = build_actor_instances(vfs, esm, &all_actors, &height_map);
        let batches = finalize_batches(builders, terrain_batches);
        let grass_patches = build_grass_patches(vfs, esm, nif_cache, grass_by_id);
        let collider_tris: Vec<([Vec3; 3], u8, u32)> = chunk_collider
            .raw_triangles()
            .iter()
            .map(|t| ([t.v0, t.v1, t.v2], t.havok_material, t.refr_form_id))
            .collect();

        Ok(Some(CellChunk {
            grid: (gx, gy),
            cell_form_id: Some(cell.form_id),
            encounter_zone_id: cell.encounter_zone_id,
            acoustic_space_id: cell.acoustic_space_id,
            label,
            water_height: esm.resolve_cell_water_height(cell, Some(world)),
            water_id: esm.resolve_cell_water_id(cell, Some(world)),
            extra_water_planes,
            terrain_heights,
            batches,
            enabled_script_refs: Vec::new(),
            collider_tris,
            point_lights,
            doors,
            swing_doors,
            actors,
            world_items,
            containers,
            activators,
            terminals,
            furniture,
            target_bottles,
            navmeshes,
            markers,
            triggers,
            sound_emitters,
            grass_patches,
            particle_emitters,
            placed_explosives,
            building_footprints,
            refrs_total,
            refrs_rendered,
            persistent_refrs,
            nifs_failed,
            last_used_tick: self.lru_tick,
        }))
    }

    /// Combine all `CellChunk`s inside the active `(2r+1)×(2r+1)` sliding window into a single
    /// deduplicated renderable/collidable `Scene`.
    pub fn assemble_scene(&self, nif_cache_len: usize) -> Scene {
        let (cx, cy) = self.center_grid;
        let r = self.radius;
        let min_x = (cx - r) as f32 * CELL_SIZE;
        let max_x = (cx + r + 1) as f32 * CELL_SIZE;
        let min_y = (cy - r) as f32 * CELL_SIZE;
        let max_y = (cy + r + 1) as f32 * CELL_SIZE;

        let mut keys: Vec<(i32, i32)> = self
            .active_window
            .iter()
            .copied()
            .filter(|k| self.chunks.contains_key(k))
            .collect();
        keys.sort_unstable();

        let mut tcells: HashMap<(i32, i32), Vec<f32>> = HashMap::new();
        let mut batches = Vec::with_capacity(keys.iter().map(|k| self.chunks[k].batches.len()).sum());
        let triangles = keys.iter().map(|k| self.chunks[k].collider_tris.len()).sum();
        let mut collider = WindowCollider::new(min_x, min_y, max_x - min_x, triangles);
        let mut point_lights = Vec::new();
        let mut doors = Vec::new();
        let mut swing_doors = Vec::new();
        let mut actors = Vec::new();
        let mut world_items = Vec::new();
        let mut target_bottles = Vec::new();
        let mut containers = Vec::new();
        let mut activators = Vec::new();
        let mut terminals = Vec::new();
        let mut furniture = Vec::new();
        let mut navmeshes = Vec::new();
        let mut markers = Vec::new();
        let mut triggers = Vec::new();
        let mut sound_emitters = Vec::new();
        let mut grass_merged: HashMap<u32, GrassPatch> = HashMap::new();
        let mut particle_emitters = Vec::new();
        let mut placed_explosives = Vec::new();
        let mut seen_explosives: HashSet<u32> = HashSet::new();
        let mut building_footprints = Vec::new();
        let mut water_height = None;
        let mut water_id = None;
        let mut extra_water_planes = Vec::new();
        let mut seen_water_planes: HashSet<(u32, u32, u32)> = HashSet::new();

        let mut seen_doors: HashSet<u32> = HashSet::new();
        let mut seen_swing_doors: HashSet<u32> = HashSet::new();
        let mut seen_actors: HashSet<u32> = HashSet::new();
        let mut seen_items: HashSet<u32> = HashSet::new();
        let mut seen_conts: HashSet<u32> = HashSet::new();
        let mut seen_actis: HashSet<u32> = HashSet::new();
        let mut seen_terms: HashSet<u32> = HashSet::new();
        let mut seen_furns: HashSet<u32> = HashSet::new();
        let mut seen_bottles: HashSet<u32> = HashSet::new();
        let mut seen_navms: HashSet<u32> = HashSet::new();
        let mut seen_markers: HashSet<u32> = HashSet::new();
        let mut seen_triggers: HashSet<u32> = HashSet::new();
        let mut seen_sound_emitters: HashSet<u32> = HashSet::new();

        let mut stats = SceneStats {
            cells_loaded: keys.len(),
            nifs_cached: nif_cache_len,
            ..Default::default()
        };

        for k in &keys {
            let ch = &self.chunks[k];
            if let Some(h) = &ch.terrain_heights {
                tcells.insert(*k, h.clone());
                stats.terrain_cells += 1;
            }
            if *k == self.center_grid && ch.water_height.is_some() {
                water_height = ch.water_height;
                water_id = ch.water_id;
            } else if water_height.is_none() && ch.water_height.is_some() {
                water_height = ch.water_height;
                water_id = ch.water_id;
            }
            for &wp in &ch.extra_water_planes {
                let key = (wp.height.to_bits(), wp.min_x.to_bits(), wp.min_y.to_bits());
                if seen_water_planes.insert(key) {
                    extra_water_planes.push(wp);
                }
            }
            // A remotely controlled model can be present in both its own tile
            // and its controller's tile. Keep every batch from the first copy.
            for batch in &ch.batches {
                if batch.material.visibility_ref != 0 {
                    if seen_actis.contains(&batch.material.visibility_ref) { continue; }
                    let id = batch.material.visibility_ref;
                    collider.set_ref_disabled(id, !ch.enabled_script_refs.contains(&id));
                }
                batches.push(batch.clone());
            }
            let overlap = ch.activators.iter().any(|a| seen_actis.contains(&a.form_id));
            for &([v0, v1, v2], mat, rid) in &ch.collider_tris {
                if overlap && rid != 0 && seen_actis.contains(&rid) { continue; }
                collider.add_triangle_tagged(v0, v1, v2, mat, rid);
            }
            point_lights.extend(ch.point_lights.iter().copied());
            for d in &ch.doors {
                if seen_doors.insert(d.form_id) {
                    doors.push(d.clone());
                }
            }
            for sd in &ch.swing_doors {
                if seen_swing_doors.insert(sd.refr_form_id) {
                    swing_doors.push(sd.clone());
                }
            }
            for a in &ch.actors {
                if seen_actors.insert(a.form_id) {
                    actors.push(a.clone());
                }
            }
            for it in &ch.world_items {
                if seen_items.insert(it.form_id) {
                    world_items.push(it.clone());
                }
            }
            for c in &ch.containers {
                if seen_conts.insert(c.form_id) {
                    containers.push(c.clone());
                }
            }
            for ac in &ch.activators {
                if seen_actis.insert(ac.form_id) {
                    activators.push(ac.clone());
                }
            }
            for tm in &ch.terminals {
                if seen_terms.insert(tm.form_id) {
                    terminals.push(tm.clone());
                }
            }
            for fu in &ch.furniture {
                if seen_furns.insert(fu.form_id) {
                    furniture.push(fu.clone());
                }
            }
            for tb in &ch.target_bottles {
                if seen_bottles.insert(tb.form_id) {
                    target_bottles.push(tb.clone());
                }
            }
            for nm in &ch.navmeshes {
                if seen_navms.insert(nm.form_id) {
                    navmeshes.push(nm.clone());
                }
            }
            for mk in &ch.markers {
                if seen_markers.insert(mk.form_id) {
                    markers.push(mk.clone());
                }
            }
            for tr in &ch.triggers {
                if seen_triggers.insert(tr.form_id) {
                    triggers.push(tr.clone());
                }
            }
            for em in &ch.sound_emitters {
                if seen_sound_emitters.insert(em.refr_form_id) {
                    sound_emitters.push(em.clone());
                }
            }
            for gp in &ch.grass_patches {
                grass_merged
                    .entry(gp.grass_id)
                    .and_modify(|dst| dst.instances.extend_from_slice(&gp.instances))
                    .or_insert_with(|| gp.clone());
            }
            particle_emitters.extend(ch.particle_emitters.iter().cloned());
            for pe in &ch.placed_explosives {
                if pe.ref_form_id.map(|id| seen_explosives.insert(id)).unwrap_or(true) {
                    placed_explosives.push(pe.clone());
                }
            }
            building_footprints.extend(ch.building_footprints.iter().copied());
            stats.refrs_total += ch.refrs_total;
            stats.refrs_rendered += ch.refrs_rendered;
            stats.persistent_refrs += ch.persistent_refrs;
            stats.nifs_missing_or_failed += ch.nifs_failed;
        }

        let collider = collider.finish(TerrainHeightMap::from_cells(tcells));

        let center_chunk = self.chunks.get(&self.center_grid);
        let label = center_chunk
            .map(|c| c.label.clone())
            .unwrap_or_else(|| self.world_label.clone());
        let cell_form_id = center_chunk
            .and_then(|c| c.cell_form_id)
            .or_else(|| self.chunks.values().find_map(|c| c.cell_form_id))
            .or(self.world_form_id);
        let encounter_zone_id = center_chunk.and_then(|c| c.encounter_zone_id);
        let acoustic_space_id = center_chunk.and_then(|c| c.acoustic_space_id);

        let dummy_cache = NifCache::new();
        finalize_stats(
            &batches,
            &actors,
            &world_items,
            &containers,
            &doors,
            &point_lights,
            &collider,
            &dummy_cache,
            &mut stats,
        );
        stats.nifs_cached = nif_cache_len;

        let default_camera =
            compute_exterior_walk_spawn(cx, cy, &[], &[], &doors, &actors, &collider);

        // Emit per-cell WaterPlanes for neighbor tiles whose water height differs from center cell.
        for k in &keys {
            let ch = &self.chunks[k];
            if let (Some(cwh), Some(primary_wh)) = (ch.water_height, water_height) {
                if (cwh - primary_wh).abs() > 0.5 {
                    let wp = WaterPlane {
                        height: cwh,
                        min_x: k.0 as f32 * CELL_SIZE,
                        max_x: (k.0 + 1) as f32 * CELL_SIZE,
                        min_y: k.1 as f32 * CELL_SIZE,
                        max_y: (k.1 + 1) as f32 * CELL_SIZE,
                        water_id: ch.water_id,
                    };
                    let key = (wp.height.to_bits(), wp.min_x.to_bits(), wp.min_y.to_bits());
                    if seen_water_planes.insert(key) {
                        extra_water_planes.push(wp);
                    }
                }
            }
        }

        let water = water_height.map(|wh| WaterPlane {
            height: wh,
            min_x,
            max_x,
            min_y,
            max_y,
            water_id,
        });

        let mut grass_patches: Vec<GrassPatch> = grass_merged.into_values().collect();
        grass_patches.sort_unstable_by_key(|p| p.grass_id);

        Scene {
            name: format!("{label} ({cx},{cy})"),
            display_name: format!("{label} ({cx},{cy})"),
            cell_form_id,
            cell_owner_id: None,
            encounter_zone_id,
            acoustic_space_id,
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
            point_lights,
            doors,
            swing_doors,
            actors,
            world_items,
            containers,
            activators,
            terminals,
            furniture,
            target_bottles,
            navmeshes,
            markers,
            triggers,
            sound_emitters,
            grass_patches,
            particle_emitters,
            placed_explosives,
            building_footprints: compact_building_footprints(building_footprints),
            water,
            extra_water_planes,
            collider,
            default_camera,
            stats,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AlphaMode;

    fn synthetic_chunk(gx: i32, gy: i32, num_verts: usize) -> CellChunk {
        let verts = vec![
            Vertex {
                pos: [gx as f32 * CELL_SIZE, gy as f32 * CELL_SIZE, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                color: [255, 255, 255, 255],
            };
            num_verts
        ];
        let indices = vec![0u32; (num_verts / 3) * 3];
        CellChunk {
            grid: (gx, gy),
            cell_form_id: Some(((gx + 100) as u32) << 8 | ((gy + 100) as u32)),
            encounter_zone_id: None,
            acoustic_space_id: None,
            label: format!("Tile_{gx}_{gy}"),
            water_height: None,
            water_id: None,
            extra_water_planes: Vec::new(),
            terrain_heights: Some(vec![6000.0; 33 * 33]),
            batches: vec![MeshBatch {
                vertices: verts,
                indices,
                texture_path: Some("textures\\landscape\\mojave.dds".into()),
                alpha_mode: AlphaMode::Opaque,
                double_sided: false,
                unlit: false,
                layer: 0,
                aabb: Aabb::EMPTY,
                max_draw_dist: 0.0,
                material: crate::MaterialProps::default(),
            }],
            enabled_script_refs: Vec::new(),
            collider_tris: Vec::new(),
            point_lights: Vec::new(),
            doors: Vec::new(),
            swing_doors: Vec::new(),
            actors: Vec::new(),
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: Vec::new(),
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: Vec::new(),
            refrs_total: 10,
            refrs_rendered: 10,
            persistent_refrs: 1,
            nifs_failed: 0,
            last_used_tick: 0,
        }
    }

    #[test]
    fn sliding_window_diff_unloads_trailing_edge_and_loads_leading_edge() {
        let mut loaded = HashSet::new();
        for gy in -1..=1 {
            for gx in -19..=-17 {
                loaded.insert((gx, gy));
            }
        }
        assert_eq!(loaded.len(), 9);

        // Step east from (-18, 0) to (-17, 0): should drop x=-19 (3 cells) and load x=-16 (3 cells)
        let (unload, load) = diff_streaming_window(&loaded, (-17, 0), 1);
        assert_eq!(unload, vec![(-19, -1), (-19, 0), (-19, 1)]);
        assert_eq!(load, vec![(-16, -1), (-16, 0), (-16, 1)]);

        // Step diagonally from (-18, 0) to (-17, -1): drops 5 cells, loads 5 cells
        let (unload_d, load_d) = diff_streaming_window(&loaded, (-17, -1), 1);
        assert_eq!(unload_d.len(), 5);
        assert_eq!(load_d.len(), 5);
    }

    #[test]
    fn world_pos_to_grid_handles_negative_mojave_coordinates() {
        assert_eq!(world_pos_to_grid(-71000.0, 500.0), (-18, 0));
        assert_eq!(world_pos_to_grid(-73728.0, 0.0), (-18, 0));
        assert_eq!(world_pos_to_grid(-73729.0, -1.0), (-19, -1));
    }

    fn test_esm() -> EsmIndex {
        EsmIndex::from_parts(
            std::path::PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        )
    }

    #[test]
    fn controlled_model_keeps_one_complete_copy_across_overlapping_tiles() {
        let (_, scene) = WorldStreamer::open_with_tile_loader(
            &test_esm(), "Test", 0, 0, 1, &mut NifCache::new(), 0, |x, y| {
                if !matches!((x, y), (0, 0) | (1, -1)) { return Ok(None); }
                let mut chunk = synthetic_chunk(x, y, 3);
                chunk.activators.push(ActivatorInstance {
                    form_id: 42, base_id: 11, edid: String::new(), name: String::new(),
                    pos: Vec3::ZERO, aabb: Aabb::EMPTY, is_radio: false, radio_starts_on: false,
                });
                let mut part = chunk.batches[0].clone();
                part.material.visibility_ref = 42;
                chunk.batches.extend([part.clone(), part]);
                chunk.collider_tris.push(([Vec3::ZERO, Vec3::X, Vec3::Y], 0, 42));
                Ok(Some(chunk))
            },
        ).unwrap();
        assert_eq!(scene.activators.len(), 1);
        assert_eq!(scene.batches.len(), 4); // two ordinary batches and two controlled parts
        assert_eq!(scene.collider.triangle_count(), 1);
        assert!(scene.collider.is_ref_disabled(42));
    }

    #[test]
    fn tagged_triangles_follow_only_the_assembled_window_even_when_old_tiles_are_cached() {
        let mut cache = NifCache::new();
        let tile = |x, y| {
            let mut chunk = synthetic_chunk(x, y, 3);
            chunk.collider_tris.push(([Vec3::ZERO, Vec3::X, Vec3::Y], 0, (x + 100) as u32));
            Ok(Some(chunk))
        };
        let (mut streamer, old) = WorldStreamer::open_with_tile_loader(
            &test_esm(), "Test", 0, 0, 1, &mut cache, 0, tile,
        ).unwrap();
        assert!(old.collider.has_tagged_triangles(99) && old.collider.has_tagged_triangles(101));
        assert!(!old.collider.has_tagged_triangles(102));
        let (_, shifted) = streamer.update_for_player_with_loader(
            Vec3::new(1.5 * CELL_SIZE, 0.5 * CELL_SIZE, 0.0), &mut cache, 0, tile,
        ).unwrap();
        let new = shifted.unwrap();
        assert!(new.collider.has_tagged_triangles(101) && new.collider.has_tagged_triangles(102));
        assert!(!new.collider.has_tagged_triangles(99));
        assert!(old.collider.has_tagged_triangles(99));
    }

    #[test]
    fn streaming_memory_budget_evicts_tiles_across_18_steps_and_stays_under_256_mib() {
        let esm = test_esm();
        let mut nif_cache = NifCache::new();
        let sim_gpu_vram = 48 * 1024 * 1024; // Simulated 48 MiB GPU texture cache
        let (mut streamer, initial_scene) = WorldStreamer::open_with_tile_loader(
            &esm,
            "WastelandNV",
            -18,
            0,
            1,
            &mut nif_cache,
            sim_gpu_vram,
            |gx, gy| Ok(Some(synthetic_chunk(gx, gy, 24_000))),
        )
        .unwrap();
        assert_eq!(initial_scene.stats.cells_loaded, 9);

        // Walk 18 consecutive grid steps south-east toward Primm / Nipton / Novac
        for step in 1..=18 {
            let cx = -18 + step;
            let cy = -(step / 2);
            let pos = Vec3::new(
                (cx as f32 + 0.5) * CELL_SIZE,
                (cy as f32 + 0.5) * CELL_SIZE,
                6000.0,
            );
            let (upd, scene_opt) = streamer
                .update_for_player_with_loader(pos, &mut nif_cache, sim_gpu_vram, |gx, gy| {
                    Ok(Some(synthetic_chunk(gx, gy, 24_000)))
                })
                .unwrap();
            assert!(upd.shifted);
            assert!(scene_opt.is_some());
            assert!(
                streamer.chunks.len() <= MAX_CACHED_TILES_DEFAULT,
                "cached tiles {} exceeded cap {}",
                streamer.chunks.len(),
                MAX_CACHED_TILES_DEFAULT
            );
        }

        let stats = streamer.budget_stats();
        assert!(
            stats.evicted_tiles > 20,
            "Expected substantial tile evictions over 18 steps, got {}",
            stats.evicted_tiles
        );
        assert!(
            stats.peak_total_bytes < STREAMING_MEMORY_BUDGET_BYTES,
            "Peak memory {:.2} MiB exceeded 256 MiB budget!",
            stats.peak_total_mib()
        );
    }
}
