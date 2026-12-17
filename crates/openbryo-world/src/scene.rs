//! Interior and exterior cell scene loader, NIF instancing, static spatial batching,
//! collision geometry extraction, point lights, interactive `XTEL` doors, water, and actors.

use std::collections::{HashMap, HashSet};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{CellLighting, DoorOwner, EsmIndex, LockData, PlacedActor, PlacedRef};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::nif::{parse_nif, NifAlphaMode, NifFile};
use openbryo_formats::{FormatError, Result};

use crate::actors::{build_actor_instances, ActorInstance};
use crate::physics::{SpatialCollider, PLAYER_STAND_EYE};
use crate::terrain::{build_land_batches, TerrainHeightMap, CELL_SIZE};
use crate::{AlphaMode, MeshBatch, Vertex};

const BATCH_CHUNK_SIZE: f32 = 2048.0;
const NIF_CACHE_MAX_ENTRIES: usize = 512;
pub const SMALL_CLUTTER_DRAW_DIST: f32 = 1800.0;
pub const MEDIUM_PROP_DRAW_DIST: f32 = 3400.0;

/// Reusable cross-cell NIF parse cache (bounded to keep 1 GiB handheld RAM safe).
#[derive(Default)]
pub struct NifCache {
    entries: HashMap<String, (u64, Option<NifFile>)>,
    clock: u64,
}

impl NifCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, path: &str) -> bool {
        self.entries.contains_key(path)
    }

    pub fn get(&mut self, path: &str) -> Option<&Option<NifFile>> {
        if self.entries.contains_key(path) {
            self.clock += 1;
            let tick = self.clock;
            if let Some(entry) = self.entries.get_mut(path) {
                entry.0 = tick;
                return Some(&entry.1);
            }
        }
        None
    }

    pub fn insert(&mut self, path: String, nif: Option<NifFile>) {
        self.clock += 1;
        let tick = self.clock;
        self.entries.insert(path, (tick, nif));
        if self.entries.len() > NIF_CACHE_MAX_ENTRIES {
            // Evict oldest ~20% to amortize eviction cost
            let remove_count = self.entries.len() / 5;
            let mut ages: Vec<(u64, String)> = self
                .entries
                .iter()
                .map(|(k, (t, _))| (*t, k.clone()))
                .collect();
            ages.sort_unstable_by_key(|(t, _)| *t);
            for (_, k) in ages.into_iter().take(remove_count) {
                self.entries.remove(&k);
            }
        }
    }

    /// Decode any uncached NIF paths in parallel across up to 4 worker threads (zero external deps).
    pub fn preload_parallel(&mut self, vfs: &Vfs, paths: &[String]) -> usize {
        let missing: Vec<&String> = paths
            .iter()
            .filter(|p| !self.entries.contains_key(p.as_str()))
            .collect();
        if missing.is_empty() {
            return 0;
        }
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2)
            .min(missing.len());

        let results: Vec<(String, Option<NifFile>)> = if workers <= 1 || missing.len() < 4 {
            missing
                .iter()
                .map(|p| {
                    let parsed = vfs
                        .read(p)
                        .ok()
                        .and_then(|bytes| parse_nif(&bytes).ok());
                    ((*p).clone(), parsed)
                })
                .collect()
        } else {
            let chunk_size = missing.len().div_ceil(workers);
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(workers);
                for chunk in missing.chunks(chunk_size) {
                    handles.push(s.spawn(move || {
                        chunk
                            .iter()
                            .map(|p| {
                                let parsed = vfs
                                    .read(p)
                                    .ok()
                                    .and_then(|bytes| parse_nif(&bytes).ok());
                                ((*p).clone(), parsed)
                            })
                            .collect::<Vec<_>>()
                    }));
                }
                let mut merged = Vec::with_capacity(missing.len());
                for h in handles {
                    if let Ok(part) = h.join() {
                        merged.extend(part);
                    }
                }
                merged
            })
        };

        let mut failed = 0usize;
        for (path, parsed) in results {
            if parsed.is_none() {
                failed += 1;
            }
            self.insert(path, parsed);
        }
        failed
    }
}

#[derive(Clone, Debug)]
pub struct WorldItemInstance {
    pub form_id: u32,
    pub base_id: u32,
    pub name: String,
    pub pos: Vec3,
    pub aabb: Aabb,
    pub batches: Vec<MeshBatch>,
}

#[derive(Clone, Debug)]
pub struct ContainerInstance {
    pub form_id: u32,
    pub base_id: u32,
    pub name: String,
    pub pos: Vec3,
    pub aabb: Aabb,
    pub open_sound_path: Option<String>,
    pub initial_items: Vec<(u32, u32)>,
    pub lock: Option<LockData>,
}

#[derive(Clone, Debug)]
pub struct ActivatorInstance {
    pub form_id: u32,
    pub base_id: u32,
    pub edid: String,
    pub name: String,
    pub pos: Vec3,
    pub aabb: Aabb,
}

impl ActivatorInstance {
    pub fn is_vigor_tester(&self) -> bool {
        let low = format!("{} {}", self.edid, self.name).to_ascii_lowercase();
        low.contains("vigortester")
            || low.contains("vigor tester")
            || low.contains("vit-o-matic")
            || low.contains("vitomatic")
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CameraSpawn {
    /// Eye-level position (feet = `pos.z - PLAYER_STAND_EYE` in Walk mode).
    pub pos: Vec3,
    /// Degrees clockwise from North (+Y) toward East (+X).
    pub yaw_deg: f32,
    /// Degrees up (+Z) / down (-Z).
    pub pitch_deg: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct PointLight {
    pub pos: Vec3,
    pub color: [f32; 3],
    pub radius: f32,
    pub intensity: f32,
    pub flicker: bool,
    pub phase: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DoorCellTarget {
    Interior {
        edid: String,
    },
    Exterior {
        world_edid: String,
        gx: i32,
        gy: i32,
    },
}

#[derive(Clone, Debug)]
pub struct DoorInstance {
    pub form_id: u32,
    pub name: String,
    pub pos: Vec3,
    pub aabb: Aabb,
    pub dest_door_ref_id: u32,
    /// Destination foot position from `XTEL`.
    pub dest_pos: Vec3,
    /// Destination Euler rotation `(rx, ry, rz)` in radians from `XTEL`.
    pub dest_rot: [f32; 3],
    pub dest_target: Option<DoorCellTarget>,
    pub dest_cell_name: String,
    pub open_sound_path: Option<String>,
    pub lock: Option<LockData>,
}

impl DoorInstance {
    pub fn prompt_text(&self) -> String {
        if self.dest_cell_name.is_empty() {
            format!("[A/E] Open {}", self.name)
        } else {
            format!("[A/E] Open {} -> {}", self.name, self.dest_cell_name)
        }
    }

    pub fn prompt_text_with_lock(&self, unlocked: bool) -> String {
        if !unlocked {
            if let Some(lock) = self.lock {
                if lock.is_locked() {
                    return format!("[A/E] Unlock {} [{}]", self.name, lock.difficulty_label());
                }
            }
        }
        self.prompt_text()
    }
}

impl ContainerInstance {
    pub fn prompt_text_with_lock(&self, unlocked: bool) -> String {
        if !unlocked {
            if let Some(lock) = self.lock {
                if lock.is_locked() {
                    return format!("[A/E] Unlock {} [{}]", self.name, lock.difficulty_label());
                }
            }
        }
        format!("[A/E] Search {}", self.name)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WaterPlane {
    pub height: f32,
    pub min_x: f32,
    pub max_x: f32,
    pub min_y: f32,
    pub max_y: f32,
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
    pub point_lights: usize,
    pub doors_interactive: usize,
    pub actors_loaded: usize,
    pub actor_triangles: usize,
    pub collider_triangles: usize,
    pub world_items: usize,
    pub containers: usize,
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub name: String,
    pub display_name: String,
    pub cell_form_id: Option<u32>,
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
    pub point_lights: Vec<PointLight>,
    pub doors: Vec<DoorInstance>,
    pub actors: Vec<ActorInstance>,
    pub world_items: Vec<WorldItemInstance>,
    pub containers: Vec<ContainerInstance>,
    pub activators: Vec<ActivatorInstance>,
    pub water: Option<WaterPlane>,
    pub collider: SpatialCollider,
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
pub(crate) struct BatchKey {
    pub chunk_x: i32,
    pub chunk_y: i32,
    pub lod_tier: u8,
    pub texture: Option<String>,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub unlit: bool,
}

pub(crate) struct BatchBuilder {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub aabb: Aabb,
}

impl BatchBuilder {
    pub fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
            aabb: Aabb::EMPTY,
        }
    }
}

/// Build a renderable, collidable, interactive `Scene` using a fresh temporary NIF cache.
pub fn load_scene(
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
) -> Result<Scene> {
    let mut cache = NifCache::new();
    load_scene_cached(vfs, esm, world_edid, target, radius, &mut cache)
}

/// Build a renderable, collidable, interactive `Scene` reusing a cross-cell `NifCache`
/// and decoding uncached NIFs in parallel across up to 4 CPU cores.
pub fn load_scene_cached(
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> Result<Scene> {
    match target {
        CellTarget::Name(name) => {
            if let Some(cell) = esm.find_interior_cell(name) {
                return load_interior_scene(vfs, esm, cell, nif_cache);
            }
            if let Some((world, cell)) = esm.find_exterior_cell_by_edid(world_edid, name) {
                let (cx, cy) = cell.grid.ok_or_else(|| {
                    FormatError::InvalidData(format!("exterior cell '{name}' has no XCLC grid"))
                })?;
                let label = if !cell.full_name.is_empty() {
                    cell.full_name.as_str()
                } else if !cell.edid.is_empty() {
                    cell.edid.as_str()
                } else {
                    name.as_str()
                };
                return load_exterior_scene(
                    vfs,
                    esm,
                    world.edid.as_str(),
                    cx,
                    cy,
                    label,
                    radius,
                    nif_cache,
                );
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
            let label = if !cell.full_name.is_empty() {
                cell.full_name.clone()
            } else if !cell.edid.is_empty() {
                cell.edid.clone()
            } else if !world.full_name.is_empty() {
                world.full_name.clone()
            } else {
                world.edid.clone()
            };
            load_exterior_scene(
                vfs,
                esm,
                world.edid.as_str(),
                *cx,
                *cy,
                &label,
                radius,
                nif_cache,
            )
        }
    }
}

/// Load the scene targeted by an interactive door's `DoorCellTarget`.
pub fn load_door_destination(
    vfs: &Vfs,
    esm: &EsmIndex,
    target: &DoorCellTarget,
    radius: i32,
) -> Result<Scene> {
    let mut cache = NifCache::new();
    load_door_destination_cached(vfs, esm, target, radius, &mut cache)
}

/// Load a door destination scene reusing the session's `NifCache`.
pub fn load_door_destination_cached(
    vfs: &Vfs,
    esm: &EsmIndex,
    target: &DoorCellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> Result<Scene> {
    match target {
        DoorCellTarget::Interior { edid } => load_scene_cached(
            vfs,
            esm,
            "WastelandNV",
            &CellTarget::Name(edid.clone()),
            radius,
            nif_cache,
        ),
        DoorCellTarget::Exterior { world_edid, gx, gy } => load_scene_cached(
            vfs,
            esm,
            world_edid,
            &CellTarget::Grid(*gx, *gy),
            radius,
            nif_cache,
        ),
    }
}

fn load_interior_scene(
    vfs: &Vfs,
    esm: &EsmIndex,
    cell: &openbryo_formats::esm::CellMeta,
    nif_cache: &mut NifCache,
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

    // Preload all unique uncached NIFs across up to 4 CPU threads before building geometry.
    let needed_paths = collect_unique_nif_paths(esm, &contents.refrs);
    stats.nifs_missing_or_failed += nif_cache.preload_parallel(vfs, &needed_paths);

    let mut builders: HashMap<BatchKey, BatchBuilder> = HashMap::new();
    let mut collider = SpatialCollider::default();
    let mut world_aabb = Aabb::EMPTY;
    let mut coc_spawn: Option<CameraSpawn> = None;
    let mut point_lights: Vec<PointLight> = Vec::new();
    let mut door_refrs: Vec<(&PlacedRef, Aabb)> = Vec::new();
    let mut world_items: Vec<WorldItemInstance> = Vec::new();
    let mut containers: Vec<ContainerInstance> = Vec::new();
    let mut activators: Vec<ActivatorInstance> = Vec::new();

    for (idx, refr) in contents.refrs.iter().enumerate() {
        if coc_spawn.is_none() {
            if let Some(cam) = try_marker_spawn(esm, refr) {
                coc_spawn = Some(cam);
            }
        }
        if let Some(pl) = try_extract_point_light(esm, refr, idx) {
            point_lights.push(pl);
        }
        let refr_aabb = emit_refr(
            vfs,
            esm,
            refr,
            false,
            nif_cache,
            &mut builders,
            &mut world_items,
            &mut collider,
            &mut world_aabb,
        );
        if let Some(aabb) = refr_aabb {
            stats.refrs_rendered += 1;
            if refr.xtel.is_some() {
                door_refrs.push((refr, aabb));
            }
            if let Some(cont) = try_build_container(vfs, esm, refr, aabb) {
                containers.push(cont);
            }
            if let Some(acti) = try_build_activator(esm, refr, aabb) {
                activators.push(acti);
            }
        } else if refr.xtel.is_some() {
            // Even if door NIF failed, keep a fallback interact AABB around the door position.
            let p = Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]);
            let fallback = Aabb {
                min: p.sub(Vec3::new(40.0, 40.0, 0.0)),
                max: p.add(Vec3::new(40.0, 40.0, 140.0)),
            };
            door_refrs.push((refr, fallback));
        }
    }

    let doors = build_door_instances(vfs, esm, &door_refrs);
    let empty_terrain = TerrainHeightMap::default();
    let actors = build_actor_instances(vfs, esm, &contents.actors, &empty_terrain);

    let batches = finalize_batches(builders, Vec::new());

    let water = cell.water_height.and_then(|wh| {
        if world_aabb.is_valid() {
            Some(WaterPlane {
                height: wh,
                min_x: world_aabb.min.x - 128.0,
                max_x: world_aabb.max.x + 128.0,
                min_y: world_aabb.min.y - 128.0,
                max_y: world_aabb.max.y + 128.0,
            })
        } else {
            None
        }
    });

    finalize_stats(
        &batches,
        &actors,
        &world_items,
        &containers,
        &doors,
        &point_lights,
        &collider,
        nif_cache,
        &mut stats,
    );

    let default_camera = coc_spawn.unwrap_or_else(|| {
        // Prefer spawning near the first actor or interior entrance door if no COCMarkerHeading.
        if let Some(first_door) = doors.first() {
            let p = first_door.pos;
            let z = collider
                .ground_height_below(p.x, p.y, p.z + 96.0, 512.0)
                .map(|(gz, _)| gz)
                .unwrap_or(p.z);
            let target = actors
                .first()
                .map(|a| a.aabb.center())
                .unwrap_or_else(|| world_aabb.center());
            let dir = target.sub(Vec3::new(p.x, p.y, z + PLAYER_STAND_EYE)).normalize_or_z();
            CameraSpawn {
                pos: Vec3::new(p.x, p.y, z + PLAYER_STAND_EYE),
                yaw_deg: dir.x.atan2(dir.y).to_degrees(),
                pitch_deg: -4.0,
            }
        } else {
            let c = if world_aabb.is_valid() {
                world_aabb.center()
            } else {
                Vec3::ZERO
            };
            let z = if world_aabb.is_valid() {
                world_aabb.min.z + PLAYER_STAND_EYE
            } else {
                PLAYER_STAND_EYE
            };
            CameraSpawn {
                pos: Vec3::new(c.x, c.y - 160.0, z),
                yaw_deg: 0.0,
                pitch_deg: -5.0,
            }
        }
    });

    let lighting = cell.lighting.unwrap_or_else(CellLighting::default);
    // With real interior LIGH point lights now illuminating rooms, keep ambient & directional
    // fill moderate and warm so lamps create genuine warm Fallout light pools and shadows.
    let has_lights = !point_lights.is_empty();
    let ambient = if has_lights {
        [
            (lighting.ambient[0] * 0.50 + 0.24).min(0.62),
            (lighting.ambient[1] * 0.50 + 0.22).min(0.58),
            (lighting.ambient[2] * 0.50 + 0.19).min(0.54),
        ]
    } else {
        [
            (lighting.ambient[0] * 0.65 + 0.44).min(0.88),
            (lighting.ambient[1] * 0.65 + 0.40).min(0.84),
            (lighting.ambient[2] * 0.65 + 0.34).min(0.78),
        ]
    };
    let sun = if has_lights {
        [
            (lighting.directional[0] * 0.35 + 0.22).min(0.55),
            (lighting.directional[1] * 0.35 + 0.20).min(0.50),
            (lighting.directional[2] * 0.35 + 0.16).min(0.45),
        ]
    } else {
        [
            (lighting.directional[0] * 0.55 + 0.58).min(0.95),
            (lighting.directional[1] * 0.55 + 0.52).min(0.90),
            (lighting.directional[2] * 0.55 + 0.44).min(0.82),
        ]
    };
    let fog_far = if lighting.fog_far > 400.0 {
        lighting.fog_far.max(3500.0)
    } else {
        5000.0
    };

    let display_name = if !cell.full_name.is_empty() {
        cell.full_name.clone()
    } else {
        cell.edid.clone()
    };

    Ok(Scene {
        name: cell.edid.clone(),
        display_name,
        cell_form_id: Some(cell.form_id),
        is_interior: true,
        sun_dir: Vec3::new(0.35, 0.25, 0.90).normalize_or_z(),
        sun_color: sun,
        ambient_color: ambient,
        sky_color: [0.92, 0.84, 0.72],
        ground_color: [0.36, 0.30, 0.24],
        fog_color: [
            (lighting.fog_color[0] * 0.45 + 0.06).min(0.28),
            (lighting.fog_color[1] * 0.45 + 0.05).min(0.25),
            (lighting.fog_color[2] * 0.45 + 0.04).min(0.22),
        ],
        fog_near: lighting.fog_near.max(600.0).min(fog_far * 0.5),
        fog_far,
        batches,
        point_lights,
        doors,
        actors,
        world_items,
        containers,
        activators,
        water,
        collider,
        default_camera,
        stats,
    })
}

#[allow(clippy::too_many_arguments)]
fn load_exterior_scene(
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    cx: i32,
    cy: i32,
    label: &str,
    radius: i32,
    nif_cache: &mut NifCache,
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
    let mut all_actors: Vec<PlacedActor> = Vec::new();
    let mut seen_form_ids: HashSet<u32> = HashSet::new();
    let mut seen_actor_ids: HashSet<u32> = HashSet::new();
    let mut water_height: Option<f32> = None;
    let mut center_cell_form_id: Option<u32> = None;

    for gy in min_gy..=max_gy {
        for gx in min_gx..=max_gx {
            let Some(&idx) = world.grid_index.get(&(gx, gy)) else {
                continue;
            };
            let cell = &world.cells[idx];
            stats.cells_loaded += 1;
            if gx == cx && cy == gy {
                water_height = cell.water_height;
                center_cell_form_id = Some(cell.form_id);
            } else if water_height.is_none() && cell.water_height.is_some() {
                water_height = cell.water_height;
            }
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
            for actor in contents.actors {
                if seen_actor_ids.insert(actor.form_id) {
                    all_actors.push(actor);
                }
            }
        }
    }

    // Include worldspace persistent REFRs and ACHR/ACRE actors within loaded cell bounds.
    let persistent = esm.load_persistent_in_bounds(world, min_x, max_x, min_y, max_y)?;
    for refr in persistent.refrs {
        if seen_form_ids.insert(refr.form_id) {
            stats.persistent_refrs += 1;
            all_refrs.push(refr);
        }
    }
    for actor in persistent.actors {
        if seen_actor_ids.insert(actor.form_id) {
            all_actors.push(actor);
        }
    }

    stats.refrs_total = all_refrs.len();

    // Preload all unique uncached NIFs in parallel across up to 4 CPU cores.
    let needed_paths = collect_unique_nif_paths(esm, &all_refrs);
    stats.nifs_missing_or_failed += nif_cache.preload_parallel(vfs, &needed_paths);

    let mut builders: HashMap<BatchKey, BatchBuilder> = HashMap::new();
    let mut collider = SpatialCollider::default();
    let mut world_aabb = Aabb::EMPTY;
    let mut point_lights: Vec<PointLight> = Vec::new();
    let mut door_refrs: Vec<(&PlacedRef, Aabb)> = Vec::new();
    let mut world_items: Vec<WorldItemInstance> = Vec::new();
    let mut containers: Vec<ContainerInstance> = Vec::new();
    let mut activators: Vec<ActivatorInstance> = Vec::new();

    // Track center-cell architecture / buildings for smart ground-level walk spawn.
    let center_min_x = cx as f32 * CELL_SIZE;
    let center_max_x = (cx + 1) as f32 * CELL_SIZE;
    let center_min_y = cy as f32 * CELL_SIZE;
    let center_max_y = (cy + 1) as f32 * CELL_SIZE;
    let mut building_pts: Vec<Vec3> = Vec::new();
    let mut center_pts: Vec<Vec3> = Vec::new();

    for (idx, refr) in all_refrs.iter().enumerate() {
        if let Some(pl) = try_extract_point_light(esm, refr, idx) {
            point_lights.push(pl);
        }
        let refr_aabb = emit_refr(
            vfs,
            esm,
            refr,
            true,
            nif_cache,
            &mut builders,
            &mut world_items,
            &mut collider,
            &mut world_aabb,
        );
        if let Some(aabb) = refr_aabb {
            stats.refrs_rendered += 1;
            if refr.xtel.is_some() {
                door_refrs.push((refr, aabb));
            }
            if let Some(cont) = try_build_container(vfs, esm, refr, aabb) {
                containers.push(cont);
            }
            if let Some(acti) = try_build_activator(esm, refr, aabb) {
                activators.push(acti);
            }
            let p = Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]);
            if p.x >= center_min_x
                && p.x <= center_max_x
                && p.y >= center_min_y
                && p.y <= center_max_y
            {
                center_pts.push(p);
                if let Some(base) = esm.base_objects.get(&refr.base_id) {
                    if let Some(model) = base.model.as_deref() {
                        if model.contains("architecture\\")
                            || model.contains("\\house")
                            || model.contains("\\saloon")
                        {
                            building_pts.push(p);
                        }
                    }
                }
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

    let doors = build_door_instances(vfs, esm, &door_refrs);
    let actors = build_actor_instances(vfs, esm, &all_actors, &height_map);

    collider.set_terrain(height_map.clone());
    let batches = finalize_batches(builders, terrain_batches);

    let water = water_height.map(|wh| WaterPlane {
        height: wh,
        min_x,
        max_x,
        min_y,
        max_y,
    });

    finalize_stats(
        &batches,
        &actors,
        &world_items,
        &containers,
        &doors,
        &point_lights,
        &collider,
        nif_cache,
        &mut stats,
    );

    let default_camera = compute_exterior_walk_spawn(
        cx,
        cy,
        &building_pts,
        &center_pts,
        &doors,
        &actors,
        &collider,
    );

    Ok(Scene {
        name: format!("{label} ({cx},{cy})"),
        display_name: format!("{label} ({cx},{cy})"),
        cell_form_id: center_cell_form_id,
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
        actors,
        world_items,
        containers,
        activators,
        water,
        collider,
        default_camera,
        stats,
    })
}

pub(crate) fn compute_exterior_walk_spawn(
    cx: i32,
    cy: i32,
    building_pts: &[Vec3],
    center_pts: &[Vec3],
    doors: &[DoorInstance],
    actors: &[ActorInstance],
    collider: &SpatialCollider,
) -> CameraSpawn {
    // If Prospector Saloon / Easy Pete is nearby (Goodsprings town square), spawn on the dirt
    // road in front of the Prospector Saloon looking toward the Saloon porch & Easy Pete!
    if let Some(saloon_door) = doors.iter().find(|d| {
        d.dest_cell_name
            .to_ascii_lowercase()
            .contains("prospector saloon")
    }) {
        let sx = saloon_door.pos.x - 520.0;
        let sy = saloon_door.pos.y - 420.0;
        let gz = collider
            .ground_height_below(sx, sy, saloon_door.pos.z + 200.0, 1000.0)
            .map(|(z, _)| z)
            .or_else(|| collider.terrain().sample(sx, sy))
            .unwrap_or(saloon_door.pos.z);
        let eye = Vec3::new(sx, sy, gz + PLAYER_STAND_EYE);
        let look_at = Vec3::new(
            saloon_door.pos.x - 40.0,
            saloon_door.pos.y - 120.0,
            saloon_door.pos.z + 90.0,
        );
        let dir = look_at.sub(eye).normalize_or_z();
        return CameraSpawn {
            pos: eye,
            yaw_deg: dir.x.atan2(dir.y).to_degrees(),
            pitch_deg: dir.z.clamp(-0.6, 0.6).asin().to_degrees(),
        };
    }

    // Otherwise, stand at ground eye-height on open terrain facing the center building/actor cluster.
    let focus_set = if !building_pts.is_empty() {
        building_pts
    } else {
        center_pts
    };

    let (tx, ty, tz) = if let Some(first_actor) = actors.first() {
        let p = first_actor.transform.translation;
        (p.x, p.y, p.z)
    } else if !focus_set.is_empty() {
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
        let ground = collider
            .terrain()
            .sample(x, y)
            .unwrap_or((sz / n) as f32);
        (x, y, ground)
    } else {
        let x = (cx as f32 + 0.5) * CELL_SIZE;
        let y = (cy as f32 + 0.5) * CELL_SIZE;
        let ground = collider.terrain().sample(x, y).unwrap_or(0.0);
        (x, y, ground)
    };

    let cam_x = tx - 380.0;
    let cam_y = ty - 420.0;
    let cam_ground = collider
        .ground_height_below(cam_x, cam_y, tz + 300.0, 1200.0)
        .map(|(z, _)| z)
        .or_else(|| collider.terrain().sample(cam_x, cam_y))
        .unwrap_or(tz);
    let eye = Vec3::new(cam_x, cam_y, cam_ground + PLAYER_STAND_EYE);
    let target = Vec3::new(tx, ty, tz + 100.0);
    let dir = target.sub(eye).normalize_or_z();

    CameraSpawn {
        pos: eye,
        yaw_deg: dir.x.atan2(dir.y).to_degrees(),
        pitch_deg: dir.z.clamp(-0.6, 0.6).asin().to_degrees(),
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
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2] + PLAYER_STAND_EYE),
        yaw_deg: refr.rot[2].to_degrees(),
        pitch_deg: -4.0,
    })
}

pub(crate) fn try_extract_point_light(esm: &EsmIndex, refr: &PlacedRef, idx: usize) -> Option<PointLight> {
    let lrec = esm.lights.get(&refr.base_id)?;
    if lrec.is_off_by_default() || lrec.radius < 16.0 {
        return None;
    }
    // Scale radius & intensity so warm Fallout interior lamp pools match Gamebryo's cozy fill feel.
    let radius = (lrec.radius * 2.5 * refr.scale).clamp(110.0, 2600.0);
    let intensity = (lrec.fade * 1.08).clamp(0.35, 2.4);
    Some(PointLight {
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        color: lrec.color,
        radius,
        intensity,
        flicker: lrec.is_flicker(),
        phase: (idx as f32) * 2.13,
    })
}

pub(crate) fn build_door_instances(
    vfs: &Vfs,
    esm: &EsmIndex,
    door_refrs: &[(&PlacedRef, Aabb)],
) -> Vec<DoorInstance> {
    if door_refrs.is_empty() {
        return Vec::new();
    }
    let dest_ids: Vec<u32> = door_refrs
        .iter()
        .filter_map(|(r, _)| r.xtel.map(|x| x.dest_door_ref_id))
        .collect();
    let owners = esm.resolve_door_owners(&dest_ids);

    let mut out = Vec::with_capacity(door_refrs.len());
    for &(refr, aabb) in door_refrs {
        let Some(xtel) = refr.xtel else {
            continue;
        };
        let base = esm.base_objects.get(&refr.base_id);
        let name = base
            .and_then(|b| {
                if !b.full_name.is_empty() {
                    Some(b.full_name.clone())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "Door".to_string());

        let open_sound_path = base
            .and_then(|b| b.open_sound_id)
            .and_then(|sid| esm.sounds.get(&sid))
            .and_then(|soun| resolve_sound_wav_path(vfs, &soun.filename));

        let (dest_target, dest_cell_name) = match owners.get(&xtel.dest_door_ref_id) {
            Some(DoorOwner::Interior { cell_idx }) => {
                let cell = &esm.interior_cells[*cell_idx];
                let cname = if !cell.full_name.is_empty() {
                    cell.full_name.clone()
                } else {
                    cell.edid.clone()
                };
                (
                    Some(DoorCellTarget::Interior {
                        edid: cell.edid.clone(),
                    }),
                    cname,
                )
            }
            Some(DoorOwner::World { world_idx }) => {
                let world = &esm.worlds[*world_idx];
                let gx = (xtel.dest_pos[0] / CELL_SIZE).floor() as i32;
                let gy = (xtel.dest_pos[1] / CELL_SIZE).floor() as i32;
                let cname = world
                    .grid_index
                    .get(&(gx, gy))
                    .map(|&ci| &world.cells[ci])
                    .and_then(|c| {
                        if !c.full_name.is_empty() {
                            Some(c.full_name.clone())
                        } else if !c.edid.is_empty() {
                            Some(c.edid.clone())
                        } else {
                            None
                        }
                    })
                    .or_else(|| {
                        if !world.full_name.is_empty() {
                            Some(world.full_name.clone())
                        } else {
                            Some(world.edid.clone())
                        }
                    })
                    .unwrap_or_else(|| "Mojave Wasteland".to_string());
                (
                    Some(DoorCellTarget::Exterior {
                        world_edid: world.edid.clone(),
                        gx,
                        gy,
                    }),
                    cname,
                )
            }
            None => (None, String::new()),
        };

        out.push(DoorInstance {
            form_id: refr.form_id,
            name,
            pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
            aabb,
            dest_door_ref_id: xtel.dest_door_ref_id,
            dest_pos: Vec3::new(xtel.dest_pos[0], xtel.dest_pos[1], xtel.dest_pos[2]),
            dest_rot: xtel.dest_rot,
            dest_target,
            dest_cell_name,
            open_sound_path,
            lock: refr.lock,
        });
    }
    out
}

fn resolve_sound_wav_path(vfs: &Vfs, sound_path: &str) -> Option<String> {
    if sound_path.ends_with(".wav") && vfs.exists(sound_path) {
        return Some(sound_path.to_string());
    }
    if sound_path.ends_with('\\') || !sound_path.contains('.') {
        return vfs.find_first_with_prefix(sound_path, ".wav");
    }
    None
}

pub(crate) fn collect_unique_nif_paths(esm: &EsmIndex, refrs: &[PlacedRef]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for refr in refrs {
        if refr.is_map_marker {
            continue;
        }
        let Some(base) = esm.base_objects.get(&refr.base_id) else {
            continue;
        };
        let Some(model_path) = base.model.as_deref() else {
            continue;
        };
        if !model_path.ends_with(".nif") || is_marker_model_path(model_path) {
            continue;
        }
        if seen.insert(model_path) {
            out.push(model_path.to_string());
        }
    }
    out
}

fn is_pickable_item_sig(sig: &[u8; 4]) -> bool {
    matches!(sig, b"WEAP" | b"ARMO" | b"ALCH" | b"AMMO" | b"MISC" | b"BOOK")
}

pub(crate) fn try_build_container(
    vfs: &Vfs,
    esm: &EsmIndex,
    refr: &PlacedRef,
    aabb: Aabb,
) -> Option<ContainerInstance> {
    let cont = esm.containers.get(&refr.base_id)?;
    let name = if !cont.full_name.is_empty() {
        cont.full_name.clone()
    } else if !cont.edid.is_empty() {
        cont.edid.clone()
    } else {
        "Container".to_string()
    };
    let mut initial_items: Vec<(u32, u32)> = Vec::new();
    for &(item_id, count) in &cont.items {
        let Some(concrete) = esm.resolve_leveled_item(item_id, 4) else {
            continue;
        };
        let qty = count.clamp(1, 50) as u32;
        if let Some(ex) = initial_items.iter_mut().find(|(id, _)| *id == concrete) {
            ex.1 = ex.1.saturating_add(qty);
        } else {
            initial_items.push((concrete, qty));
        }
    }
    let open_sound_path = cont
        .open_sound_id
        .and_then(|sid| esm.sounds.get(&sid))
        .and_then(|soun| resolve_sound_wav_path(vfs, &soun.filename));
    Some(ContainerInstance {
        form_id: refr.form_id,
        base_id: refr.base_id,
        name,
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        aabb,
        open_sound_path,
        initial_items,
        lock: refr.lock,
    })
}

pub(crate) fn try_build_activator(
    esm: &EsmIndex,
    refr: &PlacedRef,
    aabb: Aabb,
) -> Option<ActivatorInstance> {
    let base = esm.base_objects.get(&refr.base_id)?;
    if &base.sig != b"ACTI" {
        return None;
    }
    let name = base.full_name.trim();
    if name.is_empty() {
        return None;
    }
    let low = format!("{} {}", base.edid, name).to_ascii_lowercase();
    // Skip invisible script triggers (e.g. VigorTesterTrigger / CouchTrigger)
    if low.contains("trigger") {
        return None;
    }
    Some(ActivatorInstance {
        form_id: refr.form_id,
        base_id: refr.base_id,
        edid: base.edid.clone(),
        name: name.to_string(),
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        aabb,
    })
}

fn is_skyline_or_building_model(sig: &[u8; 4], model_path: &str) -> bool {
    if sig == b"DOOR" || sig == b"SCOL" {
        return true;
    }
    model_path.contains("architecture\\")
        || model_path.contains("\\house")
        || model_path.contains("\\saloon")
        || model_path.contains("\\shack")
        || model_path.contains("\\bridge")
        || model_path.contains("\\tower")
        || model_path.contains("\\watertower")
        || model_path.contains("\\windmill")
        || model_path.contains("\\billboard")
}

fn is_small_foliage_or_clutter(model_path: &str) -> bool {
    model_path.contains("\\clutter\\")
        || model_path.contains("\\plants\\")
        || model_path.contains("\\grass\\")
        || model_path.contains("\\foliage\\")
        || model_path.contains("\\trash\\")
        || model_path.contains("\\rubble\\")
        || model_path.contains("\\debris\\")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_refr(
    _vfs: &Vfs,
    esm: &EsmIndex,
    refr: &PlacedRef,
    spatial_chunking: bool,
    nif_cache: &mut NifCache,
    builders: &mut HashMap<BatchKey, BatchBuilder>,
    world_items: &mut Vec<WorldItemInstance>,
    collider: &mut SpatialCollider,
    world_aabb: &mut Aabb,
) -> Option<Aabb> {
    if refr.is_map_marker {
        return None;
    }
    let base = esm.base_objects.get(&refr.base_id)?;
    let model_path = base.model.as_deref()?;
    if !model_path.ends_with(".nif") || is_marker_model_path(model_path) {
        return None;
    }

    let nif = nif_cache.get(model_path)?.as_ref()?;
    if nif.meshes.is_empty() {
        return None;
    }

    let xform = Transform {
        translation: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        rotation: Mat3::from_refr_euler(refr.rot[0], refr.rot[1], refr.rot[2]),
        scale: refr.scale,
    };

    // Loose pickable items become individual WorldItemInstances so picking them up hides them immediately.
    if is_pickable_item_sig(&base.sig) {
        let mut item_batches = Vec::new();
        let mut item_aabb = Aabb::EMPTY;
        for (mesh_idx, mesh) in nif.meshes.iter().enumerate() {
            if mesh.positions.is_empty() || mesh.indices.is_empty() {
                continue;
            }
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
                NifAlphaMode::Additive => AlphaMode::Additive,
            };
            let mut verts = Vec::with_capacity(mesh.positions.len());
            let mut sub_aabb = Aabb::EMPTY;
            for i in 0..mesh.positions.len() {
                let wp = xform.transform_point(mesh.positions[i]);
                let wn = xform.transform_normal(mesh.normals[i]);
                sub_aabb.expand(wp);
                item_aabb.expand(wp);
                world_aabb.expand(wp);
                verts.push(Vertex {
                    pos: wp.to_array(),
                    normal: wn.to_array(),
                    uv: mesh.uvs[i].to_array(),
                    color: mesh.colors[i],
                });
            }
            item_batches.push(MeshBatch {
                vertices: verts,
                indices: mesh.indices.clone(),
                texture_path: tex_path,
                alpha_mode,
                double_sided: mesh.double_sided,
                unlit: mesh.unlit,
                layer: 0,
                aabb: sub_aabb,
                max_draw_dist: if spatial_chunking {
                    SMALL_CLUTTER_DRAW_DIST
                } else {
                    0.0
                },
            });
        }
        if !item_batches.is_empty() && item_aabb.is_valid() {
            let name = esm.item_display_name(refr.base_id);
            world_items.push(WorldItemInstance {
                form_id: refr.form_id,
                base_id: refr.base_id,
                name,
                pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
                aabb: item_aabb,
                batches: item_batches,
            });
            return Some(item_aabb);
        }
        return None;
    }

    // Compute object world bounding radius for exterior prop distance-culling LOD tiers.
    let mut local_aabb = Aabb::EMPTY;
    for mesh in &nif.meshes {
        for &p in &mesh.positions {
            local_aabb.expand(p);
        }
    }
    let obj_radius = if local_aabb.is_valid() {
        local_aabb.max.sub(local_aabb.min).length() * 0.5 * refr.scale
    } else {
        200.0
    };
    let lod_tier = if !spatial_chunking || is_skyline_or_building_model(&base.sig, model_path) {
        0u8
    } else if obj_radius < 45.0 || (is_small_foliage_or_clutter(model_path) && obj_radius < 110.0) {
        2u8
    } else if obj_radius < 240.0 {
        1u8
    } else {
        0u8
    };

    let (chunk_x, chunk_y) = if spatial_chunking {
        let chunk_sz = if lod_tier > 0 {
            1024.0
        } else {
            BATCH_CHUNK_SIZE
        };
        (
            (refr.pos[0] / chunk_sz).floor() as i32,
            (refr.pos[1] / chunk_sz).floor() as i32,
        )
    } else {
        (0, 0)
    };

    let add_to_collider = should_collide_base(&base.sig, model_path);
    let mut refr_aabb = Aabb::EMPTY;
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
            NifAlphaMode::Additive => AlphaMode::Additive,
        };

        let key = BatchKey {
            chunk_x,
            chunk_y,
            lod_tier,
            texture: tex_path,
            alpha_mode,
            double_sided: mesh.double_sided,
            unlit: mesh.unlit,
        };

        let builder = builders.entry(key).or_insert_with(BatchBuilder::new);
        let base_vert = builder.vertices.len() as u32;
        builder.vertices.reserve(mesh.positions.len());

        let mesh_collidable = add_to_collider && matches!(mesh.alpha_mode, NifAlphaMode::Opaque);
        let mut transformed_pts = if mesh_collidable {
            Vec::with_capacity(mesh.positions.len())
        } else {
            Vec::new()
        };

        for i in 0..mesh.positions.len() {
            let wp = xform.transform_point(mesh.positions[i]);
            let wn = xform.transform_normal(mesh.normals[i]);
            builder.aabb.expand(wp);
            world_aabb.expand(wp);
            refr_aabb.expand(wp);
            if mesh_collidable {
                transformed_pts.push(wp);
            }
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

        if mesh_collidable {
            for tri in mesh.indices.chunks_exact(3) {
                let v0 = transformed_pts[tri[0] as usize];
                let v1 = transformed_pts[tri[1] as usize];
                let v2 = transformed_pts[tri[2] as usize];
                collider.add_triangle(v0, v1, v2);
            }
        }

        emitted_any = true;
    }

    if emitted_any && refr_aabb.is_valid() {
        Some(refr_aabb)
    } else {
        None
    }
}

fn should_collide_base(sig: &[u8; 4], model_path: &str) -> bool {
    let solid_sig = matches!(
        sig,
        b"STAT" | b"MSTT" | b"DOOR" | b"FURN" | b"SCOL" | b"ACTI" | b"CONT"
    );
    if !solid_sig {
        return false;
    }
    !(model_path.contains("\\plants\\")
        || model_path.contains("\\grass\\")
        || model_path.contains("\\foliage\\")
        || model_path.contains("\\decals\\")
        || model_path.contains("\\effects\\")
        || model_path.contains("\\fx\\")
        || model_path.contains("\\cobweb")
        || model_path.contains("\\rubble\\")
        || model_path.contains("\\trash\\"))
}

pub(crate) fn finalize_batches(
    builders: HashMap<BatchKey, BatchBuilder>,
    mut terrain_batches: Vec<MeshBatch>,
) -> Vec<MeshBatch> {
    let mut batches = Vec::with_capacity(builders.len() + terrain_batches.len());
    batches.append(&mut terrain_batches);
    for (key, b) in builders {
        if b.indices.is_empty() {
            continue;
        }
        let max_draw_dist = match key.lod_tier {
            2 => SMALL_CLUTTER_DRAW_DIST,
            1 => MEDIUM_PROP_DRAW_DIST,
            _ => 0.0,
        };
        batches.push(MeshBatch {
            vertices: b.vertices,
            indices: b.indices,
            texture_path: key.texture,
            alpha_mode: key.alpha_mode,
            double_sided: key.double_sided,
            unlit: key.unlit,
            layer: 0,
            aabb: b.aabb,
            max_draw_dist,
        });
    }
    // Sort deterministically: Opaque -> TerrainSplat (by layer) -> AlphaTest -> AlphaBlend.
    batches.sort_by(|a, b| {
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
    });
    batches
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_stats(
    batches: &[MeshBatch],
    actors: &[ActorInstance],
    world_items: &[WorldItemInstance],
    containers: &[ContainerInstance],
    doors: &[DoorInstance],
    point_lights: &[PointLight],
    collider: &SpatialCollider,
    nif_cache: &NifCache,
    stats: &mut SceneStats,
) {
    let mut unique_tex = HashSet::new();
    stats.nifs_cached = nif_cache.len();
    stats.draw_calls = batches.len()
        + actors.iter().map(|a| a.batches.len()).sum::<usize>()
        + world_items.iter().map(|i| i.batches.len()).sum::<usize>();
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
    for a in actors {
        stats.actor_triangles += a.triangle_count;
        stats.total_triangles += a.triangle_count;
        for b in &a.batches {
            stats.total_vertices += b.vertices.len();
            if let Some(p) = &b.texture_path {
                unique_tex.insert(p.as_str());
            }
        }
    }
    for item in world_items {
        for b in &item.batches {
            stats.total_vertices += b.vertices.len();
            stats.total_triangles += b.indices.len() / 3;
            if let Some(p) = &b.texture_path {
                unique_tex.insert(p.as_str());
            }
        }
    }
    stats.unique_textures = unique_tex.len();
    stats.actors_loaded = actors.len();
    stats.world_items = world_items.len();
    stats.containers = containers.len();
    stats.doors_interactive = doors.len();
    stats.point_lights = point_lights.len();
    stats.collider_triangles = collider.triangle_count();
}

fn is_marker_model_path(model_path: &str) -> bool {
    model_path.contains("\\marker")
        || model_path.contains("editormarker")
        || model_path.starts_with("meshes\\markers\\")
        || model_path.contains("\\collisionmarker")
}
