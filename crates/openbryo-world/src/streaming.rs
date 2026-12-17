//! Seamless sliding-window exterior worldspace cell streaming across the Mojave Wasteland.
//!
//! Maintains a `HashMap<(i32, i32), CellChunk>` centered on the player's current grid cell
//! `(floor(x / 4096), floor(y / 4096))`. Crossing a cell boundary unloads only cells outside
//! the new window, loads ONLY the newly entered edge cells (1–3 cells for radius 1), and
//! rebuilds the active `Scene` + `SpatialCollider` while preserving player physics & kept actors.

use std::collections::{HashMap, HashSet};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{EsmIndex, NavMeshRecord, PlacedActor, PlacedRef};
use openbryo_formats::math::{Aabb, Vec3};
use openbryo_formats::{FormatError, Result};

use crate::actors::{build_actor_instances, ActorInstance};
use crate::physics::SpatialCollider;
use crate::rpg::{ActorRuntime, RpgState};
use crate::scene::{
    build_door_instances, collect_unique_nif_paths, compact_building_footprints,
    compute_exterior_walk_spawn, emit_refr, finalize_batches, finalize_stats,
    populate_goodsprings_phase_b_elements, populate_goodsprings_source_companions,
    try_build_activator, try_build_container, try_build_furniture, try_build_terminal,
    try_extract_building_footprint, try_extract_point_light, try_extract_scene_marker,
    try_extract_trigger_volume, ActivatorInstance, BatchBuilder, BatchKey, ContainerInstance,
    DoorInstance, FurnitureInstance, NifCache, PointLight, Scene, SceneMarker, SceneStats,
    TargetBottleInstance, TerminalInstance, TriggerVolume, WaterPlane, WorldItemInstance,
};
use crate::terrain::{build_land_batches, TerrainHeightMap, CELL_SIZE};
use crate::MeshBatch;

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

/// Single exterior grid cell `(gx, gy)` cached in memory for sliding-window streaming.
#[derive(Clone, Debug)]
pub struct CellChunk {
    pub grid: (i32, i32),
    pub cell_form_id: Option<u32>,
    pub label: String,
    pub water_height: Option<f32>,
    pub terrain_heights: Option<Vec<f32>>,
    pub batches: Vec<MeshBatch>,
    pub collider_tris: Vec<[Vec3; 3]>,
    pub point_lights: Vec<PointLight>,
    pub doors: Vec<DoorInstance>,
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
    pub building_footprints: Vec<[f32; 4]>,
    pub refrs_total: usize,
    pub refrs_rendered: usize,
    pub persistent_refrs: usize,
    pub nifs_failed: usize,
}

#[derive(Clone, Debug, Default)]
pub struct StreamUpdate {
    pub shifted: bool,
    pub old_center: (i32, i32),
    pub new_center: (i32, i32),
    pub unloaded_cells: Vec<(i32, i32)>,
    pub loaded_cells: Vec<(i32, i32)>,
}

/// Sliding-window exterior worldspace streamer.
pub struct WorldStreamer {
    pub world_edid: String,
    pub world_label: String,
    pub center_grid: (i32, i32),
    pub radius: i32,
    pub chunks: HashMap<(i32, i32), CellChunk>,
    /// Persistent worldspace REFRs & actors bucketed once by `(gx, gy)` to avoid re-scanning
    /// the persistent `GRUP` on every cell boundary crossing.
    persistent_refrs_by_cell: HashMap<(i32, i32), Vec<PlacedRef>>,
    persistent_actors_by_cell: HashMap<(i32, i32), Vec<PlacedActor>>,
    persistent_loaded: bool,
}

impl WorldStreamer {
    /// Initialize a `WorldStreamer` centered at `(cx, cy)` and load the initial `(2r+1)x(2r+1)` grid.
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
            world_label,
            center_grid: (cx, cy),
            radius: radius.clamp(0, 4),
            chunks: HashMap::new(),
            persistent_refrs_by_cell: HashMap::new(),
            persistent_actors_by_cell: HashMap::new(),
            persistent_loaded: false,
        };

        streamer.load_persistent_buckets(esm)?;
        let r = streamer.radius;
        for gy in (cy - r)..=(cy + r) {
            for gx in (cx - r)..=(cx + r) {
                if let Some(chunk) = streamer.build_single_chunk(vfs, esm, gx, gy, nif_cache)? {
                    streamer.chunks.insert((gx, gy), chunk);
                }
            }
        }

        let scene = streamer.assemble_scene(nif_cache.len());
        Ok((streamer, scene))
    }

    /// Check the player's current world XY position; if they stepped into a new exterior cell,
    /// unload out-of-window chunks, load ONLY newly entered edge chunks, and rebuild `Scene`.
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

        // Verify the destination grid actually exists in the worldspace (or adjacent loaded cells do)
        let Some(world) = esm.find_world(&self.world_edid) else {
            return Ok((StreamUpdate::default(), None));
        };
        if !world.grid_index.contains_key(&new_center) {
            return Ok((StreamUpdate::default(), None));
        }

        let old_center = self.center_grid;
        let loaded_keys: HashSet<(i32, i32)> = self.chunks.keys().copied().collect();
        let (to_unload, to_load) = diff_streaming_window(&loaded_keys, new_center, self.radius);

        for key in &to_unload {
            self.chunks.remove(key);
        }

        let mut actually_loaded = Vec::new();
        for &(gx, gy) in &to_load {
            if let Some(chunk) = self.build_single_chunk(vfs, esm, gx, gy, nif_cache)? {
                self.chunks.insert((gx, gy), chunk);
                actually_loaded.push((gx, gy));
            }
        }

        self.center_grid = new_center;
        let scene = self.assemble_scene(nif_cache.len());

        Ok((
            StreamUpdate {
                shifted: true,
                old_center,
                new_center,
                unloaded_cells: to_unload,
                loaded_cells: actually_loaded,
            },
            Some(scene),
        ))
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
                rt.hp = prev.hp;
                rt.hostile = prev.hostile;
                rt.state = prev.state;
                rt.pos = prev.pos;
                rt.yaw_rad = prev.yaw_rad;
                rt.death_pitch = prev.death_pitch;
                rt.attack_cooldown = prev.attack_cooldown;
                rt.hurt_flash = prev.hurt_flash;
                rt.world_aabb = prev.world_aabb;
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
        let mut all_refrs: Vec<PlacedRef> = Vec::new();
        let mut all_actors: Vec<PlacedActor> = Vec::new();
        let mut navmeshes: Vec<NavMeshRecord> = Vec::new();
        let mut seen_refrs: HashSet<u32> = HashSet::new();
        let mut seen_actors: HashSet<u32> = HashSet::new();
        let mut terrain_heights = None;

        if let Some(span) = cell.child_grup {
            if let Ok(contents) = esm.load_cell_contents(span) {
                if let Some(land) = contents.land.as_ref() {
                    if let Some(h) = &land.heights {
                        terrain_heights = Some(h.clone());
                    }
                    let lb = build_land_batches(esm, gx, gy, land, &mut height_map);
                    terrain_batches.extend(lb);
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

        let refrs_total = all_refrs.len();
        let needed_paths = collect_unique_nif_paths(esm, &all_refrs);
        let nifs_failed = nif_cache.preload_parallel(vfs, &needed_paths);

        let mut builders: HashMap<BatchKey, BatchBuilder> = HashMap::new();
        let mut chunk_collider = SpatialCollider::default();
        let mut world_aabb = Aabb::EMPTY;
        let mut point_lights = Vec::new();
        let mut door_refrs: Vec<(&PlacedRef, Aabb)> = Vec::new();
        let mut world_items = Vec::new();
        let mut containers = Vec::new();
        let mut activators = Vec::new();
        let mut terminals = Vec::new();
        let mut furniture = Vec::new();
        let mut markers = Vec::new();
        let mut triggers = Vec::new();
        let mut building_footprints = Vec::new();
        let mut refrs_rendered = 0usize;

        for (i, refr) in all_refrs.iter().enumerate() {
            if let Some(mk) = try_extract_scene_marker(esm, refr) {
                markers.push(mk);
            }
            if let Some(tv) = try_extract_trigger_volume(esm, refr) {
                triggers.push(tv);
            }
            if let Some(pl) = try_extract_point_light(esm, refr, i) {
                point_lights.push(pl);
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
            );
            if let Some(aabb) = refr_aabb {
                refrs_rendered += 1;
                if refr.xtel.is_some() {
                    door_refrs.push((refr, aabb));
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
                if let Some(furn) = try_build_furniture(esm, refr, None, aabb) {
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
        let mut actors = build_actor_instances(vfs, esm, &all_actors, &height_map);
        let mut target_bottles = Vec::new();
        if self.world_edid.eq_ignore_ascii_case("WastelandNV") && gx == -18 && gy == 0 {
            populate_goodsprings_phase_b_elements(
                vfs,
                esm,
                &height_map,
                &mut chunk_collider,
                nif_cache,
                &mut builders,
                &mut world_items,
                &mut world_aabb,
                &mut activators,
                &mut target_bottles,
                &mut actors,
            );
        } else if self.world_edid.eq_ignore_ascii_case("WastelandNV") && gx == -16 && gy == -5 {
            populate_goodsprings_source_companions(vfs, esm, &height_map, &mut actors);
        }
        let batches = finalize_batches(builders, terrain_batches);
        let collider_tris: Vec<[Vec3; 3]> = chunk_collider
            .raw_triangles()
            .iter()
            .map(|t| [t.v0, t.v1, t.v2])
            .collect();

        Ok(Some(CellChunk {
            grid: (gx, gy),
            cell_form_id: Some(cell.form_id),
            label,
            water_height: cell.water_height,
            terrain_heights,
            batches,
            collider_tris,
            point_lights,
            doors,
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
            building_footprints,
            refrs_total,
            refrs_rendered,
            persistent_refrs,
            nifs_failed,
        }))
    }

    /// Combine all currently loaded `CellChunk`s into a single renderable/collidable `Scene`.
    pub fn assemble_scene(&self, nif_cache_len: usize) -> Scene {
        let (cx, cy) = self.center_grid;
        let r = self.radius;
        let min_x = (cx - r) as f32 * CELL_SIZE;
        let max_x = (cx + r + 1) as f32 * CELL_SIZE;
        let min_y = (cy - r) as f32 * CELL_SIZE;
        let max_y = (cy + r + 1) as f32 * CELL_SIZE;

        let mut keys: Vec<(i32, i32)> = self.chunks.keys().copied().collect();
        keys.sort_unstable();

        let mut tcells: HashMap<(i32, i32), Vec<f32>> = HashMap::new();
        let mut batches = Vec::new();
        let mut collider = SpatialCollider::default();
        let mut point_lights = Vec::new();
        let mut doors = Vec::new();
        let mut actors = Vec::new();
        let mut world_items = Vec::new();
        let mut containers = Vec::new();
        let mut activators = Vec::new();
        let mut terminals = Vec::new();
        let mut furniture = Vec::new();
        let mut target_bottles = Vec::new();
        let mut navmeshes = Vec::new();
        let mut markers = Vec::new();
        let mut triggers = Vec::new();
        let mut building_footprints = Vec::new();
        let mut water_height = None;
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
            } else if water_height.is_none() && ch.water_height.is_some() {
                water_height = ch.water_height;
            }
            batches.extend(ch.batches.iter().cloned());
            for &[v0, v1, v2] in &ch.collider_tris {
                collider.add_triangle(v0, v1, v2);
            }
            point_lights.extend(ch.point_lights.iter().copied());
            doors.extend(ch.doors.iter().cloned());
            actors.extend(ch.actors.iter().cloned());
            world_items.extend(ch.world_items.iter().cloned());
            containers.extend(ch.containers.iter().cloned());
            activators.extend(ch.activators.iter().cloned());
            terminals.extend(ch.terminals.iter().cloned());
            furniture.extend(ch.furniture.iter().cloned());
            target_bottles.extend(ch.target_bottles.iter().cloned());
            navmeshes.extend(ch.navmeshes.iter().cloned());
            markers.extend(ch.markers.iter().cloned());
            triggers.extend(ch.triggers.iter().cloned());
            building_footprints.extend(ch.building_footprints.iter().copied());
            stats.refrs_total += ch.refrs_total;
            stats.refrs_rendered += ch.refrs_rendered;
            stats.persistent_refrs += ch.persistent_refrs;
            stats.nifs_missing_or_failed += ch.nifs_failed;
        }

        let height_map = TerrainHeightMap::from_cells(tcells);
        collider.set_terrain(height_map);

        let center_chunk = self.chunks.get(&self.center_grid);
        let label = center_chunk
            .map(|c| c.label.clone())
            .unwrap_or_else(|| self.world_label.clone());
        let cell_form_id = center_chunk.and_then(|c| c.cell_form_id);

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

        let water = water_height.map(|wh| WaterPlane {
            height: wh,
            min_x,
            max_x,
            min_y,
            max_y,
        });

        Scene {
            name: format!("{label} ({cx},{cy})"),
            display_name: format!("{label} ({cx},{cy})"),
            cell_form_id,
            cell_owner_id: None,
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
            terminals,
            furniture,
            target_bottles,
            navmeshes,
            markers,
            triggers,
            building_footprints: compact_building_footprints(building_footprints),
            water,
            collider,
            default_camera,
            stats,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
