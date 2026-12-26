//! Interior and exterior cell scene loader, NIF instancing, static spatial batching,
//! collision geometry extraction, point lights, interactive `XTEL` doors, water, and actors.

use std::collections::{HashMap, HashSet};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    DoorOwner, EsmIndex, FurnitureKind, LockData, NavMeshRecord, PlacedActor, PlacedGrenadeRef,
    PlacedRef,
};
use openbryo_formats::math::{Aabb, Mat3, Quat, Transform, Vec3};
use openbryo_formats::nif::{
    is_solid_world_layer, parse_nif, parse_nif_door_parts, NifAlphaMode, NifDoorModel, NifFile,
};
use openbryo_formats::{normalize_vfs_path, FormatError, Result};

use crate::actors::{build_actor_instances, ActorInstance};
use crate::effects::SceneParticleEmitter;
use crate::gameplay::PlacedExplosive;
use crate::physics::{SpatialCollider, PLAYER_STAND_EYE};
use crate::terrain::{
    build_land_batches, scatter_land_grass, GrassInstance, GrassPatch, TerrainHeightMap, CELL_SIZE,
};
use crate::{AlphaMode, MaterialKey, MaterialProps, MeshBatch, Vertex};

const BATCH_CHUNK_SIZE: f32 = 2048.0;
const NIF_CACHE_MAX_ENTRIES: usize = 512;
pub const SMALL_CLUTTER_DRAW_DIST: f32 = 1800.0;
pub const MEDIUM_PROP_DRAW_DIST: f32 = 3400.0;

/// Reusable cross-cell NIF parse cache (bounded to keep 1 GiB handheld RAM safe).
#[derive(Default)]
pub struct NifCache {
    entries: HashMap<String, (u64, Option<NifFile>)>,
    door_models: HashMap<String, Option<NifDoorModel>>,
    clock: u64,
    script_textures: Option<std::sync::Arc<crate::script::ScriptTextures>>,
}

impl NifCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Share the compiled swap inventory between raw cells and offline mesh baking.
    pub fn script_textures(&mut self, esm: &EsmIndex) -> std::sync::Arc<crate::script::ScriptTextures> {
        self.script_textures.get_or_insert_with(|| {
            std::sync::Arc::new(crate::script::ScriptTextures::collect(esm))
        }).clone()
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

    /// Parse controller data only when a placement's compiled script uses
    /// model animation. The static packer reuses this cached copy.
    fn ensure_model_motion(&mut self, vfs: &Vfs, path: &str) {
        if let Some((_, Some(nif))) = self.entries.get_mut(path) {
            if nif.motion.is_none() {
                nif.motion = vfs.read(path).ok().and_then(|bytes| {
                    openbryo_formats::nif::motion::parse_model_motion(&bytes).ok().flatten()
                });
            }
        }
    }

    pub fn ensure_loaded(&mut self, vfs: &Vfs, path: &str) {
        if !self.entries.contains_key(path) {
            let parsed = vfs
                .read(path)
                .ok()
                .and_then(|bytes| parse_nif(&bytes).ok());
            self.insert(path.to_string(), parsed);
        }
    }

    pub fn ensure_door_model(&mut self, vfs: &Vfs, path: &str) {
        if !self.door_models.contains_key(path) {
            let parsed = vfs
                .read(path)
                .ok()
                .and_then(|bytes| parse_nif_door_parts(&bytes).ok());
            self.door_models.insert(path.to_string(), parsed);
        }
    }

    pub fn get_with_door_model(
        &mut self,
        path: &str,
    ) -> (Option<&NifFile>, Option<&NifDoorModel>) {
        if self.entries.contains_key(path) {
            self.clock += 1;
            let tick = self.clock;
            if let Some(entry) = self.entries.get_mut(path) {
                entry.0 = tick;
            }
        }
        let nif = self.entries.get(path).and_then(|(_, n)| n.as_ref());
        let dm = self.door_models.get(path).and_then(|d| d.as_ref());
        (nif, dm)
    }

    pub fn get_door_model(&mut self, vfs: &Vfs, path: &str) -> Option<&NifDoorModel> {
        self.ensure_door_model(vfs, path);
        self.door_models.get(path).and_then(|d| d.as_ref())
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

    /// Approximate heap byte footprint of all cached parsed `NifFile`s.
    pub fn approx_bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|(k, (_, nif_opt))| {
                let mut b = k.len() + 64;
                if let Some(nif) = nif_opt {
                    for m in &nif.meshes {
                        b += m.positions.len() * 12
                            + m.normals.len() * 12
                            + m.uvs.len() * 8
                            + m.colors.len() * 4
                            + m.indices.len() * 4
                            + m.node_name.len()
                            + m.diffuse_texture.as_ref().map(|s| s.len()).unwrap_or(0);
                    }
                }
                b
            })
            .sum()
    }

    /// Evict oldest LRU `NifCache` entries until `approx_bytes() <= max_bytes`.
    /// Returns the number of evicted NIF entries.
    pub fn enforce_byte_budget(&mut self, max_bytes: usize) -> usize {
        let mut total = self.approx_bytes();
        if total <= max_bytes {
            return 0;
        }
        let mut entries_with_size: Vec<(u64, String, usize)> = self
            .entries
            .iter()
            .map(|(k, (t, nif_opt))| {
                let mut b = k.len() + 64;
                if let Some(nif) = nif_opt {
                    for m in &nif.meshes {
                        b += m.positions.len() * 12
                            + m.normals.len() * 12
                            + m.uvs.len() * 8
                            + m.colors.len() * 4
                            + m.indices.len() * 4;
                    }
                }
                (*t, k.clone(), b)
            })
            .collect();
        entries_with_size.sort_unstable_by_key(|(t, _, _)| *t);
        let mut evicted = 0usize;
        for (_, key, sz) in entries_with_size {
            if total <= max_bytes {
                break;
            }
            if self.entries.remove(&key).is_some() {
                total = total.saturating_sub(sz);
                evicted += 1;
            }
        }
        evicted
    }

    /// Decode any uncached NIF paths in parallel across up to 4 worker threads (zero external deps).
    /// Existing hits in `paths` are touched before insertion and pinned against eviction for this
    /// batch so a full cache never evicts meshes needed by the cell currently being built.
    pub fn preload_parallel(&mut self, vfs: &Vfs, paths: &[String]) -> usize {
        for p in paths {
            if let Some(entry) = self.entries.get_mut(p.as_str()) {
                self.clock += 1;
                entry.0 = self.clock;
            }
        }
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
            self.clock += 1;
            let tick = self.clock;
            self.entries.insert(path, (tick, parsed));
        }
        if self.entries.len() > NIF_CACHE_MAX_ENTRIES {
            let pinned: HashSet<&str> = paths.iter().map(String::as_str).collect();
            let remove_count = self
                .entries
                .len()
                .saturating_sub(NIF_CACHE_MAX_ENTRIES)
                .max(self.entries.len() / 5);
            let mut ages: Vec<(u64, String)> = self
                .entries
                .iter()
                .filter(|(k, _)| !pinned.contains(k.as_str()))
                .map(|(k, (t, _))| (*t, k.clone()))
                .collect();
            ages.sort_unstable_by_key(|(t, _)| *t);
            for (_, k) in ages.into_iter().take(remove_count) {
                self.entries.remove(&k);
            }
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
    /// Effective `XOWN` owner FormID (`NPC_` or `FACT`), inheriting `CELL::XOWN` when unset on `REFR`.
    pub owner_id: Option<u32>,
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
    /// Effective `XOWN` owner FormID (`NPC_` or `FACT`), inheriting `CELL::XOWN` when unset on `REFR`.
    pub owner_id: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct ActivatorInstance {
    pub form_id: u32,
    pub base_id: u32,
    pub edid: String,
    pub name: String,
    pub pos: Vec3,
    pub aabb: Aabb,
    /// True if this `ACTI`/`TACT` is an interactive tabletop/world radio.
    pub is_radio: bool,
    /// Initial on/off state for tabletop radios (`true` for `StartON` / Goodsprings Saloon radio).
    pub radio_starts_on: bool,
}

impl ActivatorInstance {
    pub fn is_radio(&self) -> bool {
        self.is_radio
    }

    /// `true` when the activator's object script opens the S.P.E.C.I.A.L. editor
    /// (`ShowLoveTesterMenuParams`), i.e. a Vit-o-matic style vigor tester.
    pub fn is_vigor_tester(&self, esm: &EsmIndex) -> bool {
        esm.resolve_object_script(self.base_id)
            .and_then(|sid| esm.scripts.get(&sid))
            .map(|sc| crate::script::scda_calls_function(&sc.bytecode, crate::script::FN_SHOW_LOVE_TESTER_MENU_PARAMS))
            .unwrap_or(false)
    }

    /// Hint only. The VM must still evaluate the actual OnActivate branches.
    pub fn opens_recipe_menu(&self, esm: &EsmIndex) -> bool {
        esm.resolve_object_script(self.base_id).and_then(|id| esm.scripts.get(&id)).is_some_and(|sc| {
            crate::script::scda_calls_function(&sc.bytecode, crate::script::FN_SHOW_RECIPE_MENU)
        })
    }

    pub fn is_campfire(&self, esm: &EsmIndex) -> bool {
        self.opens_recipe_menu(esm)
            && esm.resolve_object_script(self.base_id).and_then(|id| esm.scripts.get(&id)).is_some_and(|sc| {
                sc.refs.iter().any(|id| {
                    esm.recipe_categories
                        .get(id)
                        .is_some_and(|c| c.edid.eq_ignore_ascii_case("CampfireRecipes"))
                })
            })
    }
}

/// Interactive `TERM` computer terminal placed in a cell (e.g. Goodsprings Schoolhouse Terminal).
#[derive(Clone, Debug)]
pub struct TerminalInstance {
    pub form_id: u32,
    pub base_id: u32,
    pub edid: String,
    pub name: String,
    pub pos: Vec3,
    pub aabb: Aabb,
    /// `DNAM[0]`: `0=Very Easy, 1=Easy, 2=Average, 3=Hard, 4=Very Hard`.
    pub difficulty: u8,
    pub unlocked_by_default: bool,
    /// Optional `XLKR` linked reference FormID (e.g. Goodsprings Schoolhouse Safe `0x001164C0`).
    pub linked_ref_id: Option<u32>,
}

/// Placed hit-sensitive prop. Scripts belong to the base, locals to the reference.
#[derive(Clone, Debug)]
pub struct TargetBottleInstance {
    pub form_id: u32,
    /// Packs through v32 omitted the base. Zero means legacy resolution is needed.
    pub base_id: u32,
    pub name: String,
    pub pos: Vec3,
    pub aabb: Aabb,
    pub batches: Vec<MeshBatch>,
}

/// Interactive `FURN` furniture reference placed in a cell (Chair, Bench/Couch/Booth, or Bed)
/// for player sitting/sleeping and Local Map landmarks.
#[derive(Clone, Debug)]
pub struct FurnitureInstance {
    pub form_id: u32,
    pub base_id: u32,
    pub edid: String,
    pub name: String,
    pub kind: FurnitureKind,
    pub pos: Vec3,
    pub rot_z: f32,
    pub aabb: Aabb,
    /// Owner FormID for beds (`REFR::XOWN` or `CELL::XOWN`); `None` for public chairs/benches.
    pub owner_id: Option<u32>,
    /// Optional `BSFurnitureMarker` seat/entry offsets parsed from the furniture's NIF (Pack v23+).
    pub markers: Vec<openbryo_formats::nif::NifFurnitureMarker>,
}

/// Living World marker or furniture reference (`REFR` patrol point, `FURN` chair/bed, or named quest marker)
/// stored on `Scene` (and serialized into `.obcell`) for data-driven Radiant AI in both Raw & Packed modes.
#[derive(Clone, Debug)]
pub struct SceneMarker {
    pub form_id: u32,
    pub edid: String,
    pub pos: Vec3,
    pub rot_z: f32,
    /// `true` when base object is a `FURN` (chair, stool, couch, bed, bar lean marker).
    pub is_furniture: bool,
    pub furniture_kind: FurnitureKind,
    pub linked_ref_id: Option<u32>,
    pub patrol_idle_secs: Option<f32>,
    pub is_patrol_point: bool,
}

/// Authentic Gamebryo `XPRM` TriggerBox / TriggerSphere volume attached to a scripted `ACTI` `REFR`
/// (e.g. `GSJoeCobbTriggerRef`, `VCG01DocMitchellCouchTriggerREF`, `VCG02SunnyPatrolTriggerREF`).
#[derive(Clone, Debug)]
pub struct TriggerVolume {
    pub form_id: u32,
    pub base_id: u32,
    pub edid: String,
    pub base_edid: String,
    pub script_id: u32,
    pub pos: Vec3,
    pub rot: [f32; 3],
    pub half_extents: [f32; 3],
    /// `1` = Box, `2` = Sphere.
    pub prim_type: u32,
}

impl TriggerVolume {
    /// Exact 3D oriented bounding box (or sphere) containment test for a world point.
    pub fn contains_point(&self, p: Vec3) -> bool {
        let rel = p.sub(self.pos);
        let local = Mat3::from_refr_euler(self.rot[0], self.rot[1], self.rot[2])
            .transpose()
            .mul_vec3(rel);
        let hx = self.half_extents[0].max(1.0);
        let hy = self.half_extents[1].max(1.0);
        let hz = self.half_extents[2].max(1.0);
        if self.prim_type == 2 {
            let nx = local.x / hx;
            let ny = local.y / hy;
            let nz = local.z / hz;
            (nx * nx + ny * ny + nz * nz) <= 1.0
        } else {
            local.x.abs() <= hx && local.y.abs() <= hy && local.z.abs() <= hz
        }
    }

    /// Test whether a standing actor capsule at `foot_pos` (`z .. z+96`) intersects this trigger volume.
    pub fn contains_actor(&self, foot_pos: Vec3) -> bool {
        self.contains_point(Vec3::new(foot_pos.x, foot_pos.y, foot_pos.z + 48.0))
            || self.contains_point(foot_pos)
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
    pub falloff: f32,
    pub flicker: bool,
    pub phase: f32,
    /// Raw `LIGH::DATA` bitflags (Pack v31+; synthesized from `flicker` on v13–v30).
    pub flags: u32,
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
    pub owner_id: Option<u32>,
}

impl DoorInstance {
    /// XTEL instances predate storing the base ID. Prefer the source REFR's
    /// NAME, even when many different scripts share one localized display name.
    pub fn activation_base(&self, esm: &EsmIndex) -> Option<u32> {
        if let Some(&base) = esm.door_bases.get(&self.form_id) {
            return esm.base_objects.get(&base).filter(|obj| &obj.sig == b"DOOR").map(|_| base);
        }
        // Older packs may still have the original plugin mounted, or one unique label.
        if esm.path().is_file() {
            let contents = match *esm.door_owners.get(&self.form_id)? {
                DoorOwner::Interior { cell_idx } => {
                    esm.load_cell_meta_contents(esm.interior_cells.get(cell_idx)?)
                }
                DoorOwner::World { world_idx } => esm.load_persistent_in_bounds(
                    esm.worlds.get(world_idx)?,
                    self.pos.x - 1.0,
                    self.pos.x + 1.0,
                    self.pos.y - 1.0,
                    self.pos.y + 1.0,
                ),
            };
            if let Some(r) = contents.ok()?.refrs.into_iter().find(|r| r.form_id == self.form_id) {
                return Some(r.base_id);
            }
        }
        let mut candidates = esm
            .base_objects
            .values()
            .filter(|base| &base.sig == b"DOOR" && !base.full_name.is_empty() && base.full_name == self.name);
        let id = candidates.next()?.form_id;
        candidates.next().is_none().then_some(id)
    }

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
                return format!("[A/E] Unlock {} [{}]", self.name, crate::gameplay::lock_label(lock.level, false));
            }
        }
        self.prompt_text()
    }
}

/// One animated moving leaf/panel of an in-cell non-`XTEL` swinging/sliding door.
#[derive(Clone, Debug)]
pub struct SwingDoorPart {
    /// Transform from door NIF root space into this animated node's parent space.
    pub parent_xform: Transform,
    /// Local transform of this animated node when closed (`progress = 0.0`).
    pub closed_local: Transform,
    /// Local transform of this animated node when open (`progress = 1.0`).
    pub open_local: Transform,
    /// Visual meshes belonging to this moving door leaf in its local pivot space.
    pub batches: Vec<MeshBatch>,
}

/// Non-`XTEL` in-cell swinging/sliding door whose tagged collider triangles toggle open/closed in O(1)
/// and whose animated leaves interpolate smoothly from `closed_local` to `open_local`.
#[derive(Clone, Debug)]
pub struct SwingDoorInstance {
    pub refr_form_id: u32,
    pub base_id: u32,
    pub name: String,
    pub pos: Vec3,
    pub rot: [f32; 3],
    pub rot_z: f32,
    pub scale: f32,
    pub open_duration: f32,
    pub aabb: Aabb,
    pub open_sound_path: Option<String>,
    pub close_sound_path: Option<String>,
    pub lock: Option<LockData>,
    pub owner_id: Option<u32>,
    pub is_open: bool,
    pub open_progress: f32,
    pub parts: Vec<SwingDoorPart>,
}

/// Smoothstep + SLERP interpolation between two local transforms (shared by swing door rendering & AABBs).
#[inline]
pub fn lerp_transform_smooth(a: &Transform, b: &Transform, progress: f32) -> Transform {
    let s = progress.clamp(0.0, 1.0);
    let u = s * s * (3.0 - 2.0 * s);
    let q0 = Quat::from_mat3(&a.rotation);
    let q1 = Quat::from_mat3(&b.rotation);
    Transform {
        translation: a.translation.lerp(b.translation, u),
        rotation: q0.slerp(q1, u).to_mat3(),
        scale: a.scale + (b.scale - a.scale) * u,
    }
}

impl SwingDoorInstance {
    /// Evaluate the door's world-space AABB at an arbitrary `progress` in `0.0..=1.0`,
    /// using the exact smoothstep + SLERP leaf transform as the renderer.
    pub fn world_aabb_at(&self, progress: f32) -> Aabb {
        if self.parts.is_empty() {
            return self.aabb;
        }
        let base_xform = refr_transform(self.pos.to_array(), self.rot, self.scale);
        let mut out = Aabb::EMPTY;
        for part in &self.parts {
            let local_xf = lerp_transform_smooth(&part.closed_local, &part.open_local, progress);
            let world_xf = base_xform
                .combine(&part.parent_xform)
                .combine(&local_xf);
            for batch in &part.batches {
                if !batch.aabb.is_valid() {
                    continue;
                }
                let mn = batch.aabb.min;
                let mx = batch.aabb.max;
                let corners = [
                    Vec3::new(mn.x, mn.y, mn.z),
                    Vec3::new(mx.x, mn.y, mn.z),
                    Vec3::new(mn.x, mx.y, mn.z),
                    Vec3::new(mx.x, mx.y, mn.z),
                    Vec3::new(mn.x, mn.y, mx.z),
                    Vec3::new(mx.x, mn.y, mx.z),
                    Vec3::new(mn.x, mx.y, mx.z),
                    Vec3::new(mx.x, mx.y, mx.z),
                ];
                for c in corners {
                    out.expand(world_xf.transform_point(c));
                }
            }
        }
        if out.is_valid() {
            out
        } else {
            self.aabb
        }
    }

    /// World-space AABB at the door's current `self.open_progress`.
    pub fn current_world_aabb(&self) -> Aabb {
        self.world_aabb_at(self.open_progress)
    }

    /// Conservative swept world-space AABB covering closed (`0.0`), mid-swing (`0.5`), and open (`1.0`) poses.
    pub fn swept_world_aabb(&self) -> Aabb {
        if self.parts.is_empty() {
            return self.aabb;
        }
        let mut out = self.aabb;
        for prog in [0.0f32, 0.5, 1.0] {
            let b = self.world_aabb_at(prog);
            if b.is_valid() {
                out.expand(b.min);
                out.expand(b.max);
            }
        }
        out
    }

    pub fn prompt_text_with_lock(&self, unlocked: bool) -> String {
        if !unlocked && !self.is_open {
            if let Some(lock) = self.lock {
                return format!("[A/E] Unlock {} [{}]", self.name, crate::gameplay::lock_label(lock.level, false));
            }
        }
        if self.is_open {
            format!("[A/E] Close {}", self.name)
        } else {
            format!("[A/E] Open {}", self.name)
        }
    }
}

impl ContainerInstance {
    pub fn prompt_text_with_lock(&self, unlocked: bool) -> String {
        if !unlocked {
            if let Some(lock) = self.lock {
                return format!("[A/E] Unlock {} [{}]", self.name, crate::gameplay::lock_label(lock.level, false));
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
    /// Optional resolved `WATR` FormID (`CELL::XCWT`, `WRLD::NAM2`, or `PWAT::DNAM.water_id`).
    pub water_id: Option<u32>,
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

/// Placed world `SOUN` ambient emitter collected from cell `REFR`s (Pack v24+).
#[derive(Clone, Debug, PartialEq)]
pub struct SceneSoundEmitter {
    pub refr_form_id: u32,
    pub sound_id: u32,
    pub pos: [f32; 3],
    pub radius_override: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub name: String,
    pub display_name: String,
    pub cell_form_id: Option<u32>,
    pub cell_owner_id: Option<u32>,
    /// Milestone M11: Cell `XEZN` Encounter Zone FormID (clamps leveled spawns & `NeverResets`).
    pub encounter_zone_id: Option<u32>,
    /// Milestone M11: Cell `XCAS` Acoustic Space FormID (`ASPC` room-tone / reverb profile).
    pub acoustic_space_id: Option<u32>,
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
    /// Milestone M9a: non-`XTEL` in-cell swinging doors (collision toggled via `SpatialCollider::set_ref_disabled`).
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
    /// Milestone M8a: placed `SOUN` world emitters (enabled state checked dynamically against `RpgState`).
    pub sound_emitters: Vec<SceneSoundEmitter>,
    /// Milestone M10b: hardware-instanced exterior `GRAS` patches grouped by `GRAS` FormID.
    pub grass_patches: Vec<GrassPatch>,
    /// Milestone M10b: placed `NiPSys` / `ADDN` world particle emitters (Pack v28+).
    pub particle_emitters: Vec<SceneParticleEmitter>,
    /// Milestone M11: placed `PGRE` armed landmines / satchel charges spawned from cell children (Pack v29+).
    pub placed_explosives: Vec<PlacedExplosive>,
    /// Projected 2D XY AABBs `[min_x, min_y, max_x, max_y]` of major static buildings/structures
    /// for Pip-Boy Local Map clarity in both Raw and Standalone PackedData modes.
    pub building_footprints: Vec<[f32; 4]>,
    pub water: Option<WaterPlane>,
    /// Milestone M7a: placed `PWAT` water volumes (rendered in the water pass and tracked for physics).
    pub extra_water_planes: Vec<WaterPlane>,
    pub collider: SpatialCollider,
    pub default_camera: CameraSpawn,
    pub stats: SceneStats,
}

impl Scene {
    /// Sync animated `ACTI` interaction bounds (`aabb`) to their current
    /// `PlayGroup` `NiControllerSequence` pose so moving scripted objects
    /// (such as Bear Force One landing on the helipad) can be targeted where
    /// they actually sit rather than at their static bind pose.
    pub fn sync_object_group_bounds(&mut self, groups: &HashMap<u32, (u16, f32)>) {
        if groups.is_empty() {
            return;
        }
        for act in &mut self.activators {
            let Some(&(group, elapsed)) = groups.get(&act.form_id) else {
                continue;
            };
            let mut aabb = Aabb::EMPTY;
            for b in &self.batches {
                if b.material.visibility_ref != act.form_id {
                    continue;
                }
                let Some(motion) = b.material.motion.as_deref() else {
                    continue;
                };
                let Some(xf) = motion.sample(group, elapsed) else {
                    continue;
                };
                let (min, max) = (b.aabb.min, b.aabb.max);
                for x in [min.x, max.x] {
                    for y in [min.y, max.y] {
                        for z in [min.z, max.z] {
                            aabb.expand(xf.transform_point(Vec3::new(x, y, z)));
                        }
                    }
                }
            }
            if aabb.is_valid() {
                act.aabb = aabb;
            }
        }
    }

    /// Several interiors reuse a CELL water elevation far above the highest
    /// ceiling. Treat it as stale only with evidence from the built room, its
    /// collision and its navmesh. Keep separate placed PWAT volumes intact.
    /// Apply once at load so rendering, swimming and script queries agree.
    pub fn validate_interior_water(&mut self) {
        let Some(plane) = self.water else { return };
        if !self.is_interior || self.doors.is_empty() || !plane.height.is_finite() {
            return;
        }
        let ceiling = self.batches.iter().filter(|b| b.aabb.is_valid())
            .map(|b| b.aabb.max.z).fold(f32::NEG_INFINITY, f32::max);
        let solid = self.collider.raw_triangles().iter()
            .map(|t| t.max_z).fold(f32::NEG_INFINITY, f32::max);
        let walk = self.navmeshes.iter().flat_map(|nav| &nav.vertices)
            .map(|v| v[2]).fold(f32::NEG_INFINITY, f32::max);
        if [ceiling, solid, walk].into_iter().all(|z| {
            z.is_finite() && plane.height - z > crate::physics::PLAYER_STAND_HEIGHT
        }) {
            self.water = None;
        }
    }

    /// Return the highest active `WaterPlane` covering world XY `(x, y)` (checking both primary
    /// `self.water` and `self.extra_water_planes`).
    pub fn water_at(&self, x: f32, y: f32) -> Option<WaterPlane> {
        let mut best: Option<WaterPlane> = None;
        let mut consider = |wp: WaterPlane| {
            if x >= wp.min_x && x <= wp.max_x && y >= wp.min_y && y <= wp.max_y {
                if best.map(|b| wp.height > b.height).unwrap_or(true) {
                    best = Some(wp);
                }
            }
        };
        if let Some(wp) = self.water {
            consider(wp);
        }
        for &wp in &self.extra_water_planes {
            consider(wp);
        }
        best
    }

    /// Approximate CPU RAM footprint (bytes) of this assembled `Scene`.
    pub fn approx_bytes(&self) -> usize {
        let batch_bytes = |b: &MeshBatch| -> usize {
            b.vertices.len() * std::mem::size_of::<Vertex>()
                + b.indices.len() * std::mem::size_of::<u32>()
                + b.texture_path.as_ref().map(|s| s.len()).unwrap_or(0)
                + 96
        };
        let mut total = 1024usize;
        for b in &self.batches {
            total += batch_bytes(b);
        }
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
        total += self.collider.raw_triangles().len() * 48;
        total += self.collider.terrain().cells().len() * (33 * 33 * 4 + 64);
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
    pub material_key: MaterialKey,
}

pub(crate) struct BatchBuilder {
    first: usize,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub aabb: Aabb,
    pub material: MaterialProps,
}

impl BatchBuilder {
    fn new(material: MaterialProps, first: usize) -> Self {
        Self {
            first,
            vertices: Vec::new(),
            indices: Vec::new(),
            aabb: Aabb::EMPTY,
            material,
        }
    }
}

/// Recorded static NIF placement (`REFR`) captured during scene building for offline
/// geometry deduplication/instancing (`.obcell` v17 + `statics.obstm`) and future
/// per-reference visibility toggling (`Disable`/`Enable`/`XESP`).
#[derive(Clone, Debug)]
pub struct StaticMeshPlacement {
    pub refr_form_id: u32,
    pub model_path: String,
    /// Resolved `MODS` alternate diffuse textures `(submesh_index, tex_path)` sorted by index.
    pub alt_textures: Vec<(u16, String)>,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: f32,
    pub lod_tier: u8,
    pub collidable: bool,
    /// True when this static placement is initially disabled (e.g. `InitiallyDisabled` / `XESP`).
    pub initially_disabled: bool,
}

/// Recorded pickable `WorldItemInstance` NIF placement for offline instancing.
#[derive(Clone, Debug)]
pub struct WorldItemPlacement {
    pub refr_form_id: u32,
    pub model_path: String,
    /// Resolved `MODS` alternate diffuse textures `(submesh_index, tex_path)` sorted by index.
    pub alt_textures: Vec<(u16, String)>,
    pub rot: [f32; 3],
    pub scale: f32,
    pub max_draw_dist: f32,
}

/// Output of [`load_scene_for_packing`]: `scene.batches` retains only unique per-cell geometry
/// (such as exterior terrain heightmap batches), while reusable static `REFR`s are recorded in
/// `static_placements` and pickable items in `item_placements`.
#[derive(Clone, Debug)]
pub struct SceneBuildOutput {
    pub scene: Scene,
    pub static_placements: Vec<StaticMeshPlacement>,
    pub item_placements: Vec<WorldItemPlacement>,
    /// Raw static NIF triangles across all `static_placements` before local-mesh optimization.
    pub raw_static_triangles: usize,
    /// Distinct raw `BatchKey` buckets `static_placements` would have emitted before optimization.
    pub raw_static_draw_calls: usize,
}

#[derive(Default)]
pub(crate) struct StaticPlacementSink {
    pub static_placements: Vec<StaticMeshPlacement>,
    pub item_placements: Vec<WorldItemPlacement>,
    pub raw_static_triangles: usize,
    pub raw_batch_keys: HashSet<BatchKey>,
}

/// Build the exact Gamebryo `REFR` similarity transform (`p' = pos + scale * (R * p)`).
/// Shared between `emit_refr` (raw scene loading) and `.obcell` v17 instanced reconstruction.
#[inline]
pub fn refr_transform(pos: [f32; 3], rot: [f32; 3], scale: f32) -> Transform {
    Transform {
        translation: Vec3::new(pos[0], pos[1], pos[2]),
        rotation: Mat3::from_refr_euler(rot[0], rot[1], rot[2]),
        scale,
    }
}

/// Convert a parsed local-space `NifFile` (with optional resolved `(submesh_idx, tex_path)` `MODS`
/// alternate diffuse textures) into local-space `MeshBatch`es merged by material attributes.
pub fn build_local_nif_batches(
    nif: &NifFile,
    alt_textures: &[(u16, String)],
    scripts: &crate::script::ScriptTextures,
) -> (Aabb, Vec<MeshBatch>) {
    #[derive(Clone, PartialEq, Eq, Hash)]
    struct LocalKey {
        texture: Option<String>,
        alpha_mode: AlphaMode,
        double_sided: bool,
        unlit: bool,
        material_key: MaterialKey,
    }

    let mut grouped: HashMap<LocalKey, BatchBuilder> = HashMap::new();
    let mut union_aabb = Aabb::EMPTY;

    for (mesh_idx, mesh) in nif.meshes.iter().enumerate() {
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        let tex_path = alt_textures
            .iter()
            .find(|(idx, _)| *idx as usize == mesh_idx)
            .map(|(_, t)| t.clone())
            .or_else(|| mesh.diffuse_texture.clone());

        let alpha_mode = match mesh.alpha_mode {
            NifAlphaMode::Opaque => AlphaMode::Opaque,
            NifAlphaMode::AlphaTest(t) => AlphaMode::AlphaTest(t),
            NifAlphaMode::AlphaBlend => AlphaMode::AlphaBlend,
            NifAlphaMode::Additive => AlphaMode::Additive,
        };
        let mut material = MaterialProps::from_nif_mesh(mesh);
        material.texture_target = scripts.target(0, &mesh.node_name);
        material.motion = nif.motion.as_ref().and_then(|m| m.bind(&mesh.node_name, Transform::IDENTITY));

        let key = LocalKey {
            texture: tex_path,
            alpha_mode,
            double_sided: mesh.double_sided,
            unlit: mesh.unlit,
            material_key: material.key(),
        };
        let b = grouped.entry(key).or_insert_with(|| BatchBuilder::new(material, mesh_idx));
        let base_vert = b.vertices.len() as u32;
        b.vertices.reserve(mesh.positions.len());
        for i in 0..mesh.positions.len() {
            let p = mesh.positions[i];
            let n = mesh.normals[i];
            b.aabb.expand(p);
            union_aabb.expand(p);
            b.vertices.push(Vertex {
                pos: p.to_array(),
                normal: n.to_array(),
                uv: mesh.uvs[i].to_array(),
                color: mesh.colors[i],
            });
        }
        b.indices.reserve(mesh.indices.len());
        for &idx in &mesh.indices {
            b.indices.push(base_vert + idx);
        }
    }

    // Two materials can share a diffuse map and the same draw flags. Preserve
    // the first NIF occurrence for ties, including transparent surfaces.
    let mut groups: Vec<_> = grouped.into_iter().collect();
    groups.sort_unstable_by(|(a, lhs), (b, rhs)| {
        let rank = |m: AlphaMode| match m {
            AlphaMode::Opaque => 0u8,
            AlphaMode::TerrainSplat => 1,
            AlphaMode::AlphaTest(_) => 2,
            AlphaMode::AlphaBlend => 3,
            AlphaMode::Additive => 4,
        };
        rank(a.alpha_mode)
            .cmp(&rank(b.alpha_mode))
            .then_with(|| a.double_sided.cmp(&b.double_sided))
            .then_with(|| a.unlit.cmp(&b.unlit))
            .then_with(|| a.texture.cmp(&b.texture))
            .then_with(|| a.material_key.texture_target.cmp(&b.material_key.texture_target))
            .then_with(|| lhs.first.cmp(&rhs.first))
    });
    let out = groups
        .into_iter()
        .map(|(k, b)| MeshBatch {
            vertices: b.vertices,
            indices: b.indices,
            texture_path: k.texture,
            alpha_mode: k.alpha_mode,
            double_sided: k.double_sided,
            unlit: k.unlit,
            layer: 0,
            aabb: b.aabb,
            max_draw_dist: 0.0,
            material: b.material,
        })
        .collect();
    (union_aabb, out)
}

/// Build a `Scene` for offline Pack v17 instanced baking: static `REFR`s are captured in
/// `SceneBuildOutput::static_placements` instead of baked into world-space `Scene.batches`,
/// while collision, AABBs, camera spawns, doors, actors, and unique terrain batches remain exact.
pub fn load_scene_for_packing(
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> Result<SceneBuildOutput> {
    let mut sink = StaticPlacementSink::default();
    let scene = load_scene_inner(vfs, esm, world_edid, target, radius, nif_cache, Some(&mut sink))?;
    Ok(SceneBuildOutput {
        scene,
        static_placements: sink.static_placements,
        item_placements: sink.item_placements,
        raw_static_triangles: sink.raw_static_triangles,
        raw_static_draw_calls: sink.raw_batch_keys.len(),
    })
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
    load_scene_inner(vfs, esm, world_edid, target, radius, nif_cache, None)
}

fn load_scene_inner(
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
    sink: Option<&mut StaticPlacementSink>,
) -> Result<Scene> {
    match target {
        CellTarget::Name(name) => {
            if let Some(cell) = esm.find_interior_cell(name) {
                return load_interior_scene(vfs, esm, cell, nif_cache, sink);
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
                    sink,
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
                sink,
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
            "",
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
    mut static_sink: Option<&mut StaticPlacementSink>,
) -> Result<Scene> {
    let contents = esm.load_cell_meta_contents(cell)?;
    let placed_explosives: Vec<PlacedExplosive> = contents
        .placed_grenades
        .iter()
        .filter(|pg| !pg.initially_disabled)
        .map(|pg| PlacedExplosive::from_pgre(esm, pg))
        .collect();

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
    let mut swing_door_refrs: Vec<(&PlacedRef, Aabb)> = Vec::new();
    let mut world_items: Vec<WorldItemInstance> = Vec::new();
    let mut containers: Vec<ContainerInstance> = Vec::new();
    let mut activators: Vec<ActivatorInstance> = Vec::new();
    let mut terminals: Vec<TerminalInstance> = Vec::new();
    let mut furniture: Vec<FurnitureInstance> = Vec::new();
    let mut markers: Vec<SceneMarker> = Vec::new();
    let mut triggers: Vec<TriggerVolume> = Vec::new();
    let mut sound_emitters: Vec<SceneSoundEmitter> = Vec::new();
    let mut particle_emitters: Vec<SceneParticleEmitter> = Vec::new();
    let mut extra_water_planes: Vec<WaterPlane> = Vec::new();

    for (idx, refr) in contents.refrs.iter().enumerate() {
        if coc_spawn.is_none() {
            if let Some(cam) = try_marker_spawn(esm, refr) {
                coc_spawn = Some(cam);
            }
        }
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
                stats.refrs_rendered += 1;
            }
            continue;
        }
        if init_enabled {
            if let Some(pl) = try_extract_point_light(esm, refr, idx) {
                point_lights.push(pl);
            }
            extract_refr_particle_emitters(vfs, esm, refr, nif_cache, &mut particle_emitters);
        }
        let refr_aabb = emit_refr(
            vfs,
            esm,
            refr,
            cell.owner_id,
            false,
            nif_cache,
            &mut builders,
            &mut world_items,
            &mut collider,
            &mut world_aabb,
            static_sink.as_deref_mut(),
        );
        if !init_enabled {
            // Keep disabled containers, activators, and XTEL doors in the interaction
            // index so an authentic Enable from a later quest script can expose the
            // same authored ref. The interaction ray and collider still filter them
            // through is_ref_enabled.
            if let Some(aabb) = refr_aabb {
                if refr.xtel.is_some() {
                    door_refrs.push((refr, aabb));
                }
                if let Some(cont) = try_build_container(vfs, esm, refr, cell.owner_id, aabb) {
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
            continue;
        }
        if let Some(aabb) = refr_aabb {
            stats.refrs_rendered += 1;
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
            if let Some(cont) = try_build_container(vfs, esm, refr, cell.owner_id, aabb) {
                containers.push(cont);
            }
            if let Some(acti) = try_build_activator(esm, refr, aabb) {
                activators.push(acti);
            }
            if let Some(term) = try_build_terminal(esm, refr, aabb) {
                terminals.push(term);
            }
            if let Some(mut furn) = try_build_furniture(esm, refr, cell.owner_id, aabb) {
                furn.markers = lookup_furniture_markers(esm, refr, nif_cache);
                furniture.push(furn);
            }
        } else {
            if refr.xtel.is_some() {
                // Even if door NIF failed, keep a fallback interact AABB around the door position.
                let p = Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]);
                let fallback = Aabb {
                    min: p.sub(Vec3::new(40.0, 40.0, 0.0)),
                    max: p.add(Vec3::new(40.0, 40.0, 140.0)),
                };
                door_refrs.push((refr, fallback));
            }
            if let Some(furn) = try_build_furniture_fallback(esm, refr, cell.owner_id) {
                furniture.push(furn);
            }
        }
    }

    let doors = build_door_instances(vfs, esm, &door_refrs, cell.owner_id);
    let swing_doors =
        build_swing_door_instances(vfs, esm, nif_cache, &swing_door_refrs, cell.owner_id);
    let empty_terrain = TerrainHeightMap::default();
    // Use authored ACHR references, including XESP / initially-disabled state.
    let interior_actors = contents.actors;
    let actors = build_actor_instances(vfs, esm, &interior_actors, &empty_terrain);

    let batches = finalize_batches(builders, Vec::new());

    let water_id = esm.resolve_cell_water_id(cell, None);
    let water = esm.resolve_cell_water_height(cell, None).and_then(|wh| {
        if world_aabb.is_valid() {
            Some(WaterPlane {
                height: wh,
                min_x: world_aabb.min.x - 128.0,
                max_x: world_aabb.max.x + 128.0,
                min_y: world_aabb.min.y - 128.0,
                max_y: world_aabb.max.y + 128.0,
                water_id,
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

    let lighting = esm.resolve_cell_lighting(cell);
    // Compute authentic interior directional light direction from `CellLighting::dir_rot_xy` /
    // `dir_rot_z` (in degrees from `CELL::XCLL` / `LGTM::DATA`), falling back to `(0.35, 0.25, 0.90)`
    // only when both rotation fields are zero.
    let sun_dir = if lighting.dir_rot_xy != 0 || lighting.dir_rot_z != 0 {
        let az = (lighting.dir_rot_xy as f32).to_radians();
        let el = (lighting.dir_rot_z as f32).to_radians();
        // GECK `dir_rot_z` is pitch around X/Y where 270 deg points light downward (-Z -> +Z to light).
        let horiz = el.cos();
        let up = -el.sin();
        Vec3::new(
            az.cos() * horiz,
            az.sin() * horiz,
            if up.abs() < 0.12 { 0.35 } else { up },
        )
        .normalize_or_z()
    } else {
        Vec3::new(0.35, 0.25, 0.90).normalize_or_z()
    };
    let dir_fade = if lighting.dir_fade.is_finite() && lighting.dir_fade > 0.0 {
        lighting.dir_fade.clamp(0.20, 1.80)
    } else {
        1.0
    };
    let fog_power = if lighting.fog_power.is_finite() && lighting.fog_power > 0.05 {
        lighting.fog_power.clamp(0.35, 3.0)
    } else {
        1.0
    };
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
            ((lighting.directional[0] * 0.35 + 0.22) * dir_fade).min(0.65),
            ((lighting.directional[1] * 0.35 + 0.20) * dir_fade).min(0.60),
            ((lighting.directional[2] * 0.35 + 0.16) * dir_fade).min(0.55),
        ]
    } else {
        [
            ((lighting.directional[0] * 0.55 + 0.58) * dir_fade).min(1.05),
            ((lighting.directional[1] * 0.55 + 0.52) * dir_fade).min(0.98),
            ((lighting.directional[2] * 0.55 + 0.44) * dir_fade).min(0.90),
        ]
    };
    let base_fog_far = if lighting.fog_far > 400.0 {
        lighting.fog_far.max(3500.0)
    } else {
        5000.0
    };
    // Apply `fog_power` cleanly into the effective linear ramp (`fog_power > 1` delays fog onset;
    // `fog_power < 1` pulls fog denser).
    let fog_far = (base_fog_far * fog_power.powf(0.45)).clamp(2200.0, 12000.0);
    let fog_near = (lighting.fog_near.max(600.0) * fog_power.powf(0.30)).min(fog_far * 0.65);

    let display_name = if !cell.full_name.is_empty() {
        cell.full_name.clone()
    } else {
        cell.edid.clone()
    };

    let mut scene = Scene {
        name: cell.edid.clone(),
        display_name,
        cell_form_id: Some(cell.form_id),
        cell_owner_id: cell.owner_id,
        encounter_zone_id: cell.encounter_zone_id,
        acoustic_space_id: cell.acoustic_space_id,
        is_interior: true,
        sun_dir,
        sun_color: sun,
        ambient_color: ambient,
        sky_color: [0.92, 0.84, 0.72],
        ground_color: [0.36, 0.30, 0.24],
        fog_color: [
            (lighting.fog_color[0] * 0.45 + 0.06).min(0.28),
            (lighting.fog_color[1] * 0.45 + 0.05).min(0.25),
            (lighting.fog_color[2] * 0.45 + 0.04).min(0.22),
        ],
        fog_near,
        fog_far,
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
        target_bottles: Vec::new(),
        navmeshes: contents.navmeshes,
        markers,
        triggers,
        sound_emitters,
        grass_patches: Vec::new(),
        particle_emitters,
        placed_explosives,
        building_footprints: Vec::new(),
        water,
        extra_water_planes,
        collider,
        default_camera,
        stats,
    };
    scene.validate_interior_water();
    Ok(scene)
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
    mut static_sink: Option<&mut StaticPlacementSink>,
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
    let mut grass_by_id: HashMap<u32, Vec<GrassInstance>> = HashMap::new();
    let mut all_refrs: Vec<PlacedRef> = Vec::new();
    let mut all_actors: Vec<PlacedActor> = Vec::new();
    let mut all_navmeshes: Vec<NavMeshRecord> = Vec::new();
    let mut all_placed_grenades: Vec<PlacedGrenadeRef> = Vec::new();
    let mut seen_form_ids: HashSet<u32> = HashSet::new();
    let mut seen_actor_ids: HashSet<u32> = HashSet::new();
    let mut seen_navm_ids: HashSet<u32> = HashSet::new();
    let mut seen_pgre_ids: HashSet<u32> = HashSet::new();
    let mut water_height: Option<f32> = None;
    let mut water_id: Option<u32> = None;
    let mut per_cell_waters: Vec<((i32, i32), f32, Option<u32>)> = Vec::new();
    let mut center_cell_form_id: Option<u32> = None;
    let mut center_encounter_zone_id: Option<u32> = None;
    let mut center_acoustic_space_id: Option<u32> = None;

    for gy in min_gy..=max_gy {
        for gx in min_gx..=max_gx {
            let Some(&idx) = world.grid_index.get(&(gx, gy)) else {
                continue;
            };
            let cell = &world.cells[idx];
            stats.cells_loaded += 1;
            let cell_wh = esm.resolve_cell_water_height(cell, Some(world));
            let cell_wid = esm.resolve_cell_water_id(cell, Some(world));
            if let Some(wh) = cell_wh {
                per_cell_waters.push(((gx, gy), wh, cell_wid));
            }
            if gx == cx && cy == gy {
                water_height = cell_wh;
                water_id = cell_wid;
                center_cell_form_id = Some(cell.form_id);
                center_encounter_zone_id = cell.encounter_zone_id;
                center_acoustic_space_id = cell.acoustic_space_id;
            } else if water_height.is_none() && cell_wh.is_some() {
                water_height = cell_wh;
                water_id = cell_wid;
            }
            if cell.child_grup.is_none() && cell.overlay_child_grups.is_empty() {
                continue;
            }
            let contents = esm.load_cell_meta_contents(cell)?;
            if let Some(land) = contents.land.as_ref() {
                let lb = build_land_batches(esm, gx, gy, land, &mut height_map);
                if !lb.is_empty() {
                    stats.terrain_cells += 1;
                    terrain_batches.extend(lb);
                }
                scatter_land_grass(esm, gx, gy, land, &height_map, cell_wh, &mut grass_by_id);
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
            for navm in contents.navmeshes {
                if seen_navm_ids.insert(navm.form_id) {
                    all_navmeshes.push(navm);
                }
            }
            for pgre in contents.placed_grenades {
                if seen_pgre_ids.insert(pgre.form_id) {
                    all_placed_grenades.push(pgre);
                }
            }
        }
    }

    // Include worldspace persistent REFRs and ACHR/ACRE actors within loaded cell bounds.
    let persistent = esm.load_persistent_in_bounds(world, min_x, max_x, min_y, max_y)?;
    for pgre in persistent.placed_grenades {
        if seen_pgre_ids.insert(pgre.form_id) {
            all_placed_grenades.push(pgre);
        }
    }
    for refr in persistent.refrs {
        if seen_form_ids.insert(refr.form_id) {
            stats.persistent_refrs += 1;
            all_refrs.push(refr);
        }
    }
    let mut seen_base_ids: HashSet<u32> = HashSet::new();
    for actor in persistent.actors {
        if seen_actor_ids.insert(actor.form_id) {
            seen_base_ids.insert(actor.base_id);
            all_actors.push(actor);
        }
    }

    // Authentic Gamebryo low-process patrol placement: persistent actors staged in an adjacent
    // border cell whose active `PACK_TYPE_PATROL` `PLDT` target marker lies inside the loaded
    // cell grid (e.g., Victor `GSVictorRef` at (-18,-2) running `VGSVictorCircuitPatrol` through
    // Goodsprings (-18,0) via `0x0016adc6`) enter the scene at their in-grid patrol waypoint!
    let refr_pos_by_id: HashMap<u32, [f32; 3]> = all_refrs
        .iter()
        .map(|r| (r.form_id, r.pos))
        .collect();
    let border_persistent = esm.load_persistent_in_bounds(
        world,
        min_x - CELL_SIZE,
        max_x + CELL_SIZE,
        min_y - CELL_SIZE,
        max_y + CELL_SIZE,
    )?;
    for mut actor in border_persistent.actors {
        if seen_actor_ids.contains(&actor.form_id) || seen_base_ids.contains(&actor.base_id) {
            continue;
        }
        let patrol_start = esm
            .resolve_actor_packages(actor.base_id, actor.is_creature)
            .into_iter()
            .filter_map(|pid| esm.packages.get(&pid))
            .find(|p| p.package_type == openbryo_formats::esm::PACK_TYPE_PATROL)
            .and_then(|p| p.location)
            .and_then(|loc| refr_pos_by_id.get(&loc.loc_id).copied());
        if let Some(start_pos) = patrol_start {
            actor.pos = start_pos;
            seen_actor_ids.insert(actor.form_id);
            seen_base_ids.insert(actor.base_id);
            all_actors.push(actor);
        }
    }

    stats.persistent_refrs += esm.include_controlled_models(&mut all_refrs);
    stats.refrs_total = all_refrs.len();

    // Preload all unique uncached NIFs in parallel across up to 4 CPU cores.
    let needed_paths = collect_unique_nif_paths(esm, &all_refrs);
    stats.nifs_missing_or_failed += nif_cache.preload_parallel(vfs, &needed_paths);

    let mut builders: HashMap<BatchKey, BatchBuilder> = HashMap::new();
    let mut collider = SpatialCollider::default();
    let mut world_aabb = Aabb::EMPTY;
    let mut point_lights: Vec<PointLight> = Vec::new();
    let mut door_refrs: Vec<(&PlacedRef, Aabb)> = Vec::new();
    let mut swing_door_refrs: Vec<(&PlacedRef, Aabb)> = Vec::new();
    let mut world_items: Vec<WorldItemInstance> = Vec::new();
    let mut containers: Vec<ContainerInstance> = Vec::new();
    let mut activators: Vec<ActivatorInstance> = Vec::new();
    let mut terminals: Vec<TerminalInstance> = Vec::new();
    let mut furniture: Vec<FurnitureInstance> = Vec::new();
    let mut target_bottles: Vec<TargetBottleInstance> = Vec::new();
    let mut markers: Vec<SceneMarker> = Vec::new();
    let mut triggers: Vec<TriggerVolume> = Vec::new();
    let mut sound_emitters: Vec<SceneSoundEmitter> = Vec::new();
    let mut particle_emitters: Vec<SceneParticleEmitter> = Vec::new();
    let mut building_footprints: Vec<[f32; 4]> = Vec::new();
    let mut extra_water_planes: Vec<WaterPlane> = Vec::new();

    // Track center-cell architecture / buildings for smart ground-level walk spawn.
    let center_min_x = cx as f32 * CELL_SIZE;
    let center_max_x = (cx + 1) as f32 * CELL_SIZE;
    let center_min_y = cy as f32 * CELL_SIZE;
    let center_max_y = (cy + 1) as f32 * CELL_SIZE;
    let mut building_pts: Vec<Vec3> = Vec::new();
    let mut center_pts: Vec<Vec3> = Vec::new();

    for (idx, refr) in all_refrs.iter().enumerate() {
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
                stats.refrs_rendered += 1;
            }
            continue;
        }
        if init_enabled {
            if let Some(pl) = try_extract_point_light(esm, refr, idx) {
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
            &mut collider,
            &mut world_aabb,
            static_sink.as_deref_mut(),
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
                    static_sink.as_deref_mut(),
                );
            }
            continue;
        }
        if let Some(aabb) = refr_aabb {
            stats.refrs_rendered += 1;
            try_promote_scripted_target_bottle(
                esm,
                refr,
                &mut world_items,
                &mut target_bottles,
                static_sink.as_deref_mut(),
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

    let doors = build_door_instances(vfs, esm, &door_refrs, None);
    let swing_doors = build_swing_door_instances(vfs, esm, nif_cache, &swing_door_refrs, None);
    let actors = build_actor_instances(vfs, esm, &all_actors, &height_map);

    collider.set_terrain(height_map.clone());

    let batches = finalize_batches(builders, terrain_batches);
    let grass_patches = build_grass_patches(vfs, esm, nif_cache, grass_by_id);

    for ((gx, gy), cwh, cwid) in per_cell_waters {
        if water_height.map(|wh| (cwh - wh).abs() > 0.5).unwrap_or(false) {
            extra_water_planes.push(WaterPlane {
                height: cwh,
                min_x: gx as f32 * CELL_SIZE,
                max_x: (gx + 1) as f32 * CELL_SIZE,
                min_y: gy as f32 * CELL_SIZE,
                max_y: (gy + 1) as f32 * CELL_SIZE,
                water_id: cwid,
            });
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

    let placed_explosives: Vec<PlacedExplosive> = all_placed_grenades
        .iter()
        .filter(|pg| !pg.initially_disabled)
        .map(|pg| PlacedExplosive::from_pgre(esm, pg))
        .collect();

    Ok(Scene {
        name: format!("{label} ({cx},{cy})"),
        display_name: format!("{label} ({cx},{cy})"),
        cell_form_id: center_cell_form_id.or(Some(world.form_id)),
        cell_owner_id: None,
        encounter_zone_id: center_encounter_zone_id,
        acoustic_space_id: center_acoustic_space_id,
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
        navmeshes: all_navmeshes,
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
    // Milestone M12: no named-building special case; spawn generically from cell data.
    let _ = doors;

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

pub(crate) fn try_extract_sound_emitter(esm: &EsmIndex, refr: &PlacedRef) -> Option<SceneSoundEmitter> {
    if !esm.sounds.contains_key(&refr.base_id) {
        return None;
    }
    let radius_override = refr
        .primitive
        .as_ref()
        .map(|p| p.bounds[0].max(p.bounds[1]).max(p.bounds[2]))
        .filter(|&r| r > 1.0);
    Some(SceneSoundEmitter {
        refr_form_id: refr.form_id,
        sound_id: refr.base_id,
        pos: refr.pos,
        radius_override,
    })
}

pub(crate) fn try_extract_point_light(esm: &EsmIndex, refr: &PlacedRef, idx: usize) -> Option<PointLight> {
    let lrec = esm.lights.get(&refr.base_id)?;
    if lrec.is_off_by_default() || lrec.is_negative() || lrec.radius < 16.0 {
        return None;
    }
    // Scale radius & intensity so warm Fallout interior lamp pools match Gamebryo's cozy fill feel.
    let radius = (lrec.radius * 2.5 * refr.scale).clamp(110.0, 2600.0);
    let intensity = (lrec.fade * 1.08).clamp(0.35, 2.4);
    let mut falloff = if lrec.falloff.is_finite() && lrec.falloff > 0.05 {
        lrec.falloff.clamp(0.25, 4.0)
    } else {
        1.0
    };
    if lrec.is_spot_light() {
        falloff = falloff.max(1.6);
    }
    Some(PointLight {
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        color: lrec.color,
        radius,
        intensity,
        falloff,
        flicker: lrec.is_flicker(),
        phase: (idx as f32) * 2.13,
        flags: lrec.flags,
    })
}

pub(crate) fn build_door_instances(
    vfs: &Vfs,
    esm: &EsmIndex,
    door_refrs: &[(&PlacedRef, Aabb)],
    cell_owner_id: Option<u32>,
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
            .and_then(|soun| resolve_sound_path(vfs, &soun.filename));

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
            owner_id: refr.owner_id.or(cell_owner_id),
        });
    }
    out
}

pub(crate) fn build_swing_door_instances(
    vfs: &Vfs,
    esm: &EsmIndex,
    nif_cache: &mut NifCache,
    door_refrs: &[(&PlacedRef, Aabb)],
    cell_owner_id: Option<u32>,
) -> Vec<SwingDoorInstance> {
    let mut out = Vec::with_capacity(door_refrs.len());
    for &(refr, aabb) in door_refrs {
        if refr.xtel.is_some() {
            continue;
        }
        let Some(base) = esm.base_objects.get(&refr.base_id) else {
            continue;
        };
        if &base.sig != b"DOOR" {
            continue;
        }
        let name = if !base.full_name.is_empty() {
            base.full_name.clone()
        } else {
            "Door".to_string()
        };
        let open_sound_path = base
            .open_sound_id
            .and_then(|sid| esm.sounds.get(&sid))
            .and_then(|soun| resolve_sound_path(vfs, &soun.filename));
        let close_sound_path = base
            .close_sound_id
            .and_then(|sid| esm.sounds.get(&sid))
            .and_then(|soun| resolve_sound_path(vfs, &soun.filename));

        let mut parts = Vec::new();
        let mut open_duration = 0.85f32;
        if let Some(model_path) = base.model.as_deref() {
            if let Some(dm) = nif_cache.get_door_model(vfs, model_path) {
                if let Some(first) = dm.animated_parts.first() {
                    if first.duration.is_finite() && first.duration > 0.05 {
                        open_duration = first.duration.clamp(0.25, 4.0);
                    }
                }
                for ap in &dm.animated_parts {
                    let mut p_batches = Vec::with_capacity(ap.meshes.len());
                    for (mesh_idx, mesh) in ap.meshes.iter().enumerate() {
                        if mesh.positions.is_empty() || mesh.indices.is_empty() {
                            continue;
                        }
                        let mut tex_path = mesh.diffuse_texture.clone();
                        if !base.alt_textures.is_empty() {
                            if let Some(alt) = base.alt_textures.iter().find(|a| {
                                (!mesh.node_name.is_empty()
                                    && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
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
                            let p = mesh.positions[i];
                            sub_aabb.expand(p);
                            verts.push(Vertex {
                                pos: p.to_array(),
                                normal: mesh.normals[i].to_array(),
                                uv: mesh.uvs[i].to_array(),
                                color: mesh.colors[i],
                            });
                        }
                        p_batches.push(MeshBatch {
                            vertices: verts,
                            indices: mesh.indices.clone(),
                            texture_path: tex_path,
                            alpha_mode,
                            double_sided: mesh.double_sided,
                            unlit: mesh.unlit,
                            layer: 0,
                            aabb: sub_aabb,
                            max_draw_dist: 0.0,
                            material: MaterialProps::from_nif_mesh(mesh),
                        });
                    }
                    if !p_batches.is_empty() {
                        parts.push(SwingDoorPart {
                            parent_xform: ap.parent_xform,
                            closed_local: ap.closed_local,
                            open_local: ap.open_local,
                            batches: p_batches,
                        });
                    }
                }
            }
        }

        out.push(SwingDoorInstance {
            refr_form_id: refr.form_id,
            base_id: refr.base_id,
            name,
            pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
            rot: refr.rot,
            rot_z: refr.rot[2],
            scale: if refr.scale.is_finite() && refr.scale > 0.01 {
                refr.scale
            } else {
                1.0
            },
            open_duration,
            aabb,
            open_sound_path,
            close_sound_path,
            lock: refr.lock,
            owner_id: refr.owner_id.or(cell_owner_id),
            is_open: false,
            open_progress: 0.0,
            parts,
        });
    }
    out
}

fn resolve_sound_path(vfs: &Vfs, sound_path: &str) -> Option<String> {
    vfs.sound_variants(sound_path, 1).pop()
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
    // A modeled NOTE belongs to its placed reference, just like a loose book.
    // emit_refr still requires a real mesh and retains the ordinary enable/owner checks.
    matches!(sig, b"WEAP" | b"ARMO" | b"ALCH" | b"AMMO" | b"MISC" | b"BOOK" | b"NOTE" | b"INGR")
}

pub(crate) fn try_build_container(
    vfs: &Vfs,
    esm: &EsmIndex,
    refr: &PlacedRef,
    cell_owner_id: Option<u32>,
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
    let eczn_lvl = crate::rpg::effective_encounter_level(esm, refr.encounter_zone_id, 1);
    for (idx, &(item_id, count)) in cont.items.iter().enumerate() {
        if count <= 0 && esm.is_note(item_id) { continue; }
        let Some(concrete) = esm.resolve_leveled_item_for_level(
            item_id,
            eczn_lvl,
            refr.form_id.wrapping_add(idx as u32),
            4,
        ) else {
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
        .and_then(|soun| resolve_sound_path(vfs, &soun.filename));
    Some(ContainerInstance {
        form_id: refr.form_id,
        base_id: refr.base_id,
        name,
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        aabb,
        open_sound_path,
        initial_items,
        lock: refr.lock,
        owner_id: refr.owner_id.or(cell_owner_id),
    })
}

pub(crate) fn try_build_activator(
    esm: &EsmIndex,
    refr: &PlacedRef,
    aabb: Aabb,
) -> Option<ActivatorInstance> {
    let base = esm.base_objects.get(&refr.base_id)?;
    // TACT includes intercoms and PA speakers. Even an unnamed device may be
    // activated by a script and needs its reference, base and world position.
    let talking = &base.sig == b"TACT";
    if &base.sig != b"ACTI" && !talking {
        return None;
    }
    let is_radio = base.is_radio_object();
    // A placed action can be the only public label on a talking activator.
    // OBCELL already stores this per-placement display field. Never use the
    // editor ID or propagate a label to other placements sharing this base.
    let name = refr.activation_prompt.as_deref().unwrap_or(&base.full_name).trim();
    if name.is_empty() && !is_radio && !talking && !esm.scripted_disabled_refs.contains_key(&refr.form_id) {
        return None;
    }
    // Trigger volumes have primitive bounds and trigger events, not a name convention.
    if try_extract_trigger_volume(esm, refr).is_some() {
        return None;
    }
    let display = if refr.parent_activate_only {
        ""
    } else if name.is_empty() && is_radio {
        "Radio"
    } else {
        name
    };
    Some(ActivatorInstance {
        form_id: refr.form_id,
        base_id: refr.base_id,
        edid: base.edid.clone(),
        name: display.to_string(),
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        aabb,
        is_radio,
        radio_starts_on: is_radio && base.radio_starts_on(),
    })
}

pub(crate) fn try_build_furniture(
    esm: &EsmIndex,
    refr: &PlacedRef,
    cell_owner_id: Option<u32>,
    aabb: Aabb,
) -> Option<FurnitureInstance> {
    let base = esm.base_objects.get(&refr.base_id)?;
    let kind = base.furniture_kind()?;
    if kind == FurnitureKind::Other {
        return None;
    }
    let raw_name = base.full_name.trim();
    let name = if !raw_name.is_empty() {
        raw_name.to_string()
    } else {
        match kind {
            FurnitureKind::Bed => "Bed".to_string(),
            FurnitureKind::Bench => "Bench".to_string(),
            FurnitureKind::Chair => "Chair".to_string(),
            FurnitureKind::Other => return None,
        }
    };
    // Authentic FNV rule: public chairs/stools/benches are freely sittable; beds respect XOWN + CELL::XOWN.
    let owner_id = if kind.is_bed() {
        refr.owner_id.or(cell_owner_id)
    } else {
        None
    };
    Some(FurnitureInstance {
        form_id: refr.form_id,
        base_id: refr.base_id,
        edid: if !refr.edid.is_empty() {
            refr.edid.clone()
        } else {
            base.edid.clone()
        },
        name,
        kind,
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        rot_z: refr.rot[2],
        aabb,
        owner_id,
        markers: Vec::new(),
    })
}

pub(crate) fn lookup_furniture_markers(
    esm: &EsmIndex,
    refr: &PlacedRef,
    nif_cache: &mut NifCache,
) -> Vec<openbryo_formats::nif::NifFurnitureMarker> {
    let Some(base) = esm.base_objects.get(&refr.base_id) else {
        return Vec::new();
    };
    let Some(model) = base.model.as_deref() else {
        return Vec::new();
    };
    let key = openbryo_formats::normalize_vfs_path(model);
    nif_cache
        .get(&key)
        .and_then(|o| o.as_ref())
        .map(|nif| nif.furniture_markers.clone())
        .unwrap_or_default()
}

pub(crate) fn try_build_furniture_fallback(
    esm: &EsmIndex,
    refr: &PlacedRef,
    cell_owner_id: Option<u32>,
) -> Option<FurnitureInstance> {
    let base = esm.base_objects.get(&refr.base_id)?;
    let kind = base.furniture_kind()?;
    if kind == FurnitureKind::Other {
        return None;
    }
    let p = Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]);
    let half = if kind.is_bed() { 44.0 } else { 26.0 };
    let fallback = Aabb {
        min: Vec3::new(p.x - half, p.y - half, p.z - 8.0),
        max: Vec3::new(p.x + half, p.y + half, p.z + 52.0),
    };
    try_build_furniture(esm, refr, cell_owner_id, fallback)
}

pub(crate) fn try_extract_building_footprint(
    esm: &EsmIndex,
    refr: &PlacedRef,
    aabb: Aabb,
) -> Option<[f32; 4]> {
    let base = esm.base_objects.get(&refr.base_id)?;
    if &base.sig != b"STAT" && &base.sig != b"SCOL" {
        return None;
    }
    let model = base.model.as_deref()?;
    if !is_skyline_or_building_model(&base.sig, model) {
        return None;
    }
    let w = aabb.max.x - aabb.min.x;
    let h = aabb.max.y - aabb.min.y;
    if w < 110.0 || h < 110.0 || w > 3800.0 || h > 3800.0 {
        return None;
    }
    Some([aabb.min.x, aabb.min.y, aabb.max.x, aabb.max.y])
}

pub(crate) fn compact_building_footprints(mut fps: Vec<[f32; 4]>) -> Vec<[f32; 4]> {
    // Sort largest buildings first and deduplicate near-identical overlapping shells, capped at 72.
    fps.sort_by(|a, b| {
        let aa = (a[2] - a[0]) * (a[3] - a[1]);
        let bb = (b[2] - b[0]) * (b[3] - b[1]);
        bb.total_cmp(&aa)
    });
    let mut out: Vec<[f32; 4]> = Vec::with_capacity(fps.len().min(72));
    for fp in fps {
        let cx = 0.5 * (fp[0] + fp[2]);
        let cy = 0.5 * (fp[1] + fp[3]);
        let dup = out.iter().any(|o| {
            let ocx = 0.5 * (o[0] + o[2]);
            let ocy = 0.5 * (o[1] + o[3]);
            (cx - ocx).abs() < 48.0
                && (cy - ocy).abs() < 48.0
                && ((fp[2] - fp[0]) - (o[2] - o[0])).abs() < 96.0
        });
        if !dup {
            out.push(fp);
            if out.len() >= 72 {
                break;
            }
        }
    }
    out
}

pub(crate) fn try_build_terminal(
    esm: &EsmIndex,
    refr: &PlacedRef,
    aabb: Aabb,
) -> Option<TerminalInstance> {
    let term = esm.terminals.get(&refr.base_id)?;
    let name = if !term.full_name.trim().is_empty() {
        term.full_name.trim().to_string()
    } else if !term.edid.is_empty() {
        term.edid.clone()
    } else {
        "Terminal".to_string()
    };
    Some(TerminalInstance {
        form_id: refr.form_id,
        base_id: refr.base_id,
        edid: term.edid.clone(),
        name,
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        aabb,
        difficulty: term.difficulty,
        unlocked_by_default: term.is_unlocked_by_default(),
        linked_ref_id: refr.linked_ref_id,
    })
}

fn has_hit_script(esm: &EsmIndex, id: u32) -> bool {
    use crate::script::{inspect_scda_blocks, BLOCK_ON_HIT, BLOCK_ON_HIT_WITH};
    esm.base_objects.get(&id).filter(|b| b.sig == *b"MISC")
        .and_then(|b| b.script_id)
        .and_then(|sid| esm.scripts.get(&sid))
        .is_some_and(|sc| inspect_scda_blocks(&sc.bytecode).iter()
            .any(|&block| matches!(block, BLOCK_ON_HIT | BLOCK_ON_HIT_WITH)))
}

impl TargetBottleInstance {
    pub fn script_base(&self, esm: &EsmIndex) -> Option<u32> {
        if self.base_id != 0 {
            return Some(self.base_id);
        }
        // Old packs saved the localized item label and removed the original
        // pickup. Only recover an unambiguous, scripted match in that same ESM.
        let mut matches = esm.base_objects.values().filter(|base| {
            base.script_id.is_some() && base.sig == *b"MISC"
                && esm.item_display_name(base.form_id) == self.name
                && has_hit_script(esm, base.form_id)
        });
        let id = matches.next()?.form_id;
        matches.next().is_none().then_some(id)
    }
}

/// Recognize a hit target by its actual event handlers, independent of NIF name.
pub(crate) fn try_promote_scripted_target_bottle(
    esm: &EsmIndex,
    refr: &PlacedRef,
    world_items: &mut Vec<WorldItemInstance>,
    target_bottles: &mut Vec<TargetBottleInstance>,
    static_sink: Option<&mut StaticPlacementSink>,
) {
    if !has_hit_script(esm, refr.base_id) {
        return;
    }
    if world_items
        .last()
        .map(|it| it.form_id != refr.form_id)
        .unwrap_or(true)
    {
        return;
    }
    let item = world_items.pop().unwrap();
    if let Some(sink) = static_sink {
        if sink
            .item_placements
            .last()
            .map(|p| p.refr_form_id == refr.form_id)
            .unwrap_or(false)
        {
            sink.item_placements.pop();
        }
    }
    target_bottles.push(TargetBottleInstance {
        form_id: item.form_id,
        base_id: item.base_id,
        name: item.name,
        pos: item.pos,
        aabb: item.aabb,
        batches: item.batches,
    });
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
pub(crate) fn build_grass_patches(
    vfs: &Vfs,
    esm: &EsmIndex,
    nif_cache: &mut NifCache,
    mut by_grass: HashMap<u32, Vec<GrassInstance>>,
) -> Vec<GrassPatch> {
    let mut keys: Vec<u32> = by_grass.keys().copied().collect();
    keys.sort_unstable();
    let mut patches = Vec::new();
    for grass_id in keys {
        let Some(instances) = by_grass.remove(&grass_id) else {
            continue;
        };
        if instances.is_empty() {
            continue;
        }
        let Some(gras) = esm.grasses.get(&grass_id) else {
            continue;
        };
        let Some(model_path) = gras.model.as_deref() else {
            continue;
        };
        let norm_model = normalize_vfs_path(model_path);
        if !nif_cache.contains(&norm_model) {
            let parsed = vfs
                .read(&norm_model)
                .ok()
                .and_then(|bytes| parse_nif(&bytes).ok());
            nif_cache.insert(norm_model.clone(), parsed);
        }
        let Some(Some(nif)) = nif_cache.get(&norm_model) else {
            continue;
        };
        let mut batches = Vec::new();
        for mesh in &nif.meshes {
            if mesh.positions.is_empty() || mesh.indices.is_empty() {
                continue;
            }
            let mut verts = Vec::with_capacity(mesh.positions.len());
            let mut aabb = Aabb::EMPTY;
            for i in 0..mesh.positions.len() {
                let p = mesh.positions[i];
                let n = mesh.normals.get(i).copied().unwrap_or(Vec3::Z);
                let uv = mesh.uvs.get(i).copied().unwrap_or_default();
                let c = mesh.colors.get(i).copied().unwrap_or([255, 255, 255, 255]);
                aabb.expand(p);
                verts.push(Vertex {
                    pos: p.to_array(),
                    normal: n.to_array(),
                    uv: [uv.x, uv.y],
                    color: c,
                });
            }
            batches.push(MeshBatch {
                vertices: verts,
                indices: mesh.indices.clone(),
                texture_path: mesh.diffuse_texture.clone(),
                alpha_mode: AlphaMode::AlphaTest(90),
                double_sided: true,
                unlit: false,
                layer: 0,
                aabb,
                max_draw_dist: 0.0,
                material: MaterialProps::default(),
            });
        }
        if !batches.is_empty() {
            patches.push(GrassPatch {
                grass_id,
                model_path: norm_model,
                wave_period: gras.wave_period,
                color_range: gras.color_range,
                batches,
                instances,
            });
        }
    }
    patches
}

pub(crate) fn extract_refr_particle_emitters(
    vfs: &Vfs,
    esm: &EsmIndex,
    refr: &PlacedRef,
    nif_cache: &mut NifCache,
    out: &mut Vec<SceneParticleEmitter>,
) {
    if refr.is_map_marker {
        return;
    }
    let Some(base) = esm.base_objects.get(&refr.base_id) else {
        return;
    };
    let Some(model_path) = base.model.as_deref() else {
        return;
    };
    let norm = normalize_vfs_path(model_path);
    if !norm.ends_with(".nif") {
        return;
    }
    if !nif_cache.contains(&norm) {
        let parsed = vfs.read(&norm).ok().and_then(|b| parse_nif(&b).ok());
        nif_cache.insert(norm.clone(), parsed);
    }
    let (direct_emitters, addon_nodes) = match nif_cache.get(&norm) {
        Some(Some(nif)) => {
            if nif.particle_emitters.is_empty() && nif.addon_nodes.is_empty() {
                return;
            }
            (nif.particle_emitters.clone(), nif.addon_nodes.clone())
        }
        _ => return,
    };

    let xform = refr_transform(refr.pos, refr.rot, refr.scale);
    let scale = refr.scale.clamp(0.35, 3.0);

    for mut em in direct_emitters {
        let wp = xform.transform_point(em.offset);
        em.initial_radius = (em.initial_radius * scale).clamp(1.5, 250.0);
        out.push(SceneParticleEmitter {
            world_pos: wp.to_array(),
            emitter: em,
            sound_id: None,
        });
    }

    for addon in addon_nodes {
        let Some(addn) = esm.addon_node_by_index(addon.node_index) else {
            continue;
        };
        let Some(mps_model) = addn.model.as_deref() else {
            continue;
        };
        let mps_norm = normalize_vfs_path(mps_model);
        if !mps_norm.ends_with(".nif") {
            continue;
        }
        if !nif_cache.contains(&mps_norm) {
            let parsed = vfs.read(&mps_norm).ok().and_then(|b| parse_nif(&b).ok());
            nif_cache.insert(mps_norm.clone(), parsed);
        }
        let Some(Some(mps_nif)) = nif_cache.get(&mps_norm) else {
            continue;
        };
        let mps_emitters = mps_nif.particle_emitters.clone();
        for mut em in mps_emitters {
            let wp = xform.transform_point(addon.offset.add(em.offset));
            em.initial_radius = (em.initial_radius * scale).clamp(1.5, 250.0);
            out.push(SceneParticleEmitter {
                world_pos: wp.to_array(),
                emitter: em,
                sound_id: addn.sound_id,
            });
        }
    }
}

pub(crate) fn emit_refr(
    vfs: &Vfs,
    esm: &EsmIndex,
    refr: &PlacedRef,
    cell_owner_id: Option<u32>,
    spatial_chunking: bool,
    nif_cache: &mut NifCache,
    builders: &mut HashMap<BatchKey, BatchBuilder>,
    world_items: &mut Vec<WorldItemInstance>,
    collider: &mut SpatialCollider,
    world_aabb: &mut Aabb,
    mut static_sink: Option<&mut StaticPlacementSink>,
) -> Option<Aabb> {
    if refr.is_map_marker {
        return None;
    }
    let initially_enabled = is_refr_initially_enabled(esm, refr);
    let base = esm.base_objects.get(&refr.base_id)?;
    let is_pickable = is_pickable_item_sig(&base.sig);
    let xesp_scripted_acti = !initially_enabled
        && refr.enable_parent_id.is_some()
        && &base.sig == b"ACTI"
        && base.script_id.is_some()
        && !base.full_name.trim().is_empty();
    let script_visible = !initially_enabled
        && (esm.scripted_disabled_refs.contains_key(&refr.form_id)
            || xesp_scripted_acti
            || refr.xtel.is_some());
    if !initially_enabled && !script_visible && !is_pickable && static_sink.is_none() {
        return None;
    }
    let model_path = base.model.as_deref()?;
    let is_collision_marker =
        model_path.contains("\\collisionmarker") || model_path.contains("collisionbox");
    if !model_path.ends_with(".nif") || (is_marker_model_path(model_path) && !is_collision_marker) {
        return None;
    }

    nif_cache.ensure_loaded(vfs, model_path);
    let is_swing_door = &base.sig == b"DOOR" && refr.xtel.is_none() && initially_enabled;
    if is_swing_door {
        nif_cache.ensure_door_model(vfs, model_path);
    } else if script_visible
        && base
            .script_id
            .and_then(|id| esm.scripts.get(&id))
            .is_some_and(|sc| sc.has_model_groups() || sc.calls_on_self(0, 0x1013))
    {
        nif_cache.ensure_model_motion(vfs, model_path);
    }
    let scripts = nif_cache.script_textures(esm);
    let (nif_opt, door_model_opt) = nif_cache.get_with_door_model(model_path);
    let nif = nif_opt?;
    let xform = refr_transform(refr.pos, refr.rot, refr.scale);
    let add_to_collider = should_collide_base(&base.sig, model_path);

    // Non-XTEL swinging/sliding doors: emit Havok collision tagged with `refr.form_id`, emit
    // stationary frame `static_meshes` into static `builders`, and keep animated door leaves
    // exclusively in `SwingDoorInstance::parts` (never baked into `scene.batches`).
    if is_swing_door {
        if let Some(dm) = door_model_opt {
            if !dm.animated_parts.is_empty() {
                let use_bhk_collider = add_to_collider && nif.has_bhk;
                let use_visual_collider = add_to_collider && !nif.has_bhk;
                if use_bhk_collider {
                    for ct in &nif.collisions {
                        if !is_solid_world_layer(ct.layer) {
                            continue;
                        }
                        let v0 = xform.transform_point(ct.verts[0]);
                        let v1 = xform.transform_point(ct.verts[1]);
                        let v2 = xform.transform_point(ct.verts[2]);
                        collider.add_triangle_tagged(v0, v1, v2, ct.material, refr.form_id);
                    }
                }
                let (chunk_x, chunk_y) = if spatial_chunking {
                    (
                        (refr.pos[0] / BATCH_CHUNK_SIZE).floor() as i32,
                        (refr.pos[1] / BATCH_CHUNK_SIZE).floor() as i32,
                    )
                } else {
                    (0, 0)
                };
                let mut refr_aabb = Aabb::EMPTY;
                // Emit stationary frame meshes into normal static builders (`scene.batches`).
                for (mesh_idx, mesh) in dm.static_meshes.iter().enumerate() {
                    if mesh.positions.is_empty() || mesh.indices.is_empty() {
                        continue;
                    }
                    let mut tex_path = mesh.diffuse_texture.clone();
                    let mut material = MaterialProps::from_nif_mesh(mesh);
                    if !base.alt_textures.is_empty() {
                        if let Some(alt) = base.alt_textures.iter().find(|a| {
                            (!mesh.node_name.is_empty()
                                && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
                                || (a.index_3d >= 0 && a.index_3d as usize == mesh_idx)
                        }) {
                            if let Some((diff, norm, glow, mask)) = esm.resolve_txst_maps(alt.txst_id) {
                                if diff.is_some() {
                                    tex_path = diff;
                                }
                                if norm.is_some() {
                                    material.normal_map = norm;
                                }
                                if glow.is_some() {
                                    material.glow_map = glow;
                                }
                                if mask.is_some() {
                                    material.env_mask = mask;
                                }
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
                        lod_tier: 0,
                        texture: tex_path,
                        alpha_mode,
                        double_sided: mesh.double_sided,
                        unlit: mesh.unlit,
                        material_key: material.key(),
                    };
                    let mesh_collidable =
                        use_visual_collider && matches!(mesh.alpha_mode, NifAlphaMode::Opaque);
                    let first = builders.len();
                    let builder = builders
                        .entry(key)
                        .or_insert_with(|| BatchBuilder::new(material, first));
                    let base_vert = builder.vertices.len() as u32;
                    builder.vertices.reserve(mesh.positions.len());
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
                            collider.add_triangle_tagged(v0, v1, v2, 0, refr.form_id);
                        }
                    }
                }
                // Expand interaction AABB (and visual collider fallback if `!has_bhk`) over closed door leaves.
                for ap in &dm.animated_parts {
                    let part_world = xform.combine(&ap.parent_xform).combine(&ap.closed_local);
                    for mesh in &ap.meshes {
                        let mesh_collidable =
                            use_visual_collider && matches!(mesh.alpha_mode, NifAlphaMode::Opaque);
                        let mut transformed_pts = if mesh_collidable {
                            Vec::with_capacity(mesh.positions.len())
                        } else {
                            Vec::new()
                        };
                        for &lp in &mesh.positions {
                            let wp = part_world.transform_point(lp);
                            world_aabb.expand(wp);
                            refr_aabb.expand(wp);
                            if mesh_collidable {
                                transformed_pts.push(wp);
                            }
                        }
                        if mesh_collidable {
                            for tri in mesh.indices.chunks_exact(3) {
                                let v0 = transformed_pts[tri[0] as usize];
                                let v1 = transformed_pts[tri[1] as usize];
                                let v2 = transformed_pts[tri[2] as usize];
                                collider.add_triangle_tagged(v0, v1, v2, 0, refr.form_id);
                            }
                        }
                    }
                }
                // Record a static placement for the packer so `statics.obstm` preserves exact tagged
                // Havok `bhk*` collision on Pack v26 load (`obcell.rs` skips visual instancing for swing_doors).
                if let Some(sink) = static_sink.as_deref_mut() {
                    sink.static_placements.push(StaticMeshPlacement {
                        refr_form_id: refr.form_id,
                        model_path: normalize_vfs_path(model_path),
                        alt_textures: Vec::new(),
                        pos: refr.pos,
                        rot: refr.rot,
                        scale: refr.scale,
                        lod_tier: 0,
                        collidable: add_to_collider,
                        initially_disabled: false,
                    });
                }
                if refr_aabb.is_valid() {
                    return Some(refr_aabb);
                }
            }
        }
    }

    // Collision-only NIFs (e.g. `CollisionMarker` invisible walls or NIFs with zero visual meshes)
    // still emit their solid-layer Havok collision geometry into `SpatialCollider` and `static_sink`.
    if nif.meshes.is_empty() || is_collision_marker {
        if !is_pickable && add_to_collider && nif.has_bhk {
            if !initially_enabled {
                if let Some(sink) = static_sink.as_deref_mut() {
                    sink.static_placements.push(StaticMeshPlacement {
                        refr_form_id: refr.form_id,
                        model_path: normalize_vfs_path(model_path),
                        alt_textures: Vec::new(),
                        pos: refr.pos,
                        rot: refr.rot,
                        scale: refr.scale,
                        lod_tier: 0,
                        collidable: true,
                        initially_disabled: true,
                    });
                }
                return None;
            }
            let mut col_aabb = Aabb::EMPTY;
            let mut any_col = false;
            for ct in &nif.collisions {
                if !is_solid_world_layer(ct.layer) {
                    continue;
                }
                let v0 = xform.transform_point(ct.verts[0]);
                let v1 = xform.transform_point(ct.verts[1]);
                let v2 = xform.transform_point(ct.verts[2]);
                col_aabb.expand(v0);
                col_aabb.expand(v1);
                col_aabb.expand(v2);
                world_aabb.expand(v0);
                world_aabb.expand(v1);
                world_aabb.expand(v2);
                collider.add_triangle_tagged(v0, v1, v2, ct.material, refr.form_id);
                any_col = true;
            }
            if any_col {
                if let Some(sink) = static_sink.as_deref_mut() {
                    sink.static_placements.push(StaticMeshPlacement {
                        refr_form_id: refr.form_id,
                        model_path: normalize_vfs_path(model_path),
                        alt_textures: Vec::new(),
                        pos: refr.pos,
                        rot: refr.rot,
                        scale: refr.scale,
                        lod_tier: 0,
                        collidable: true,
                        initially_disabled: false,
                    });
                }
                return Some(col_aabb);
            }
        }
        return None;
    }

    // Loose pickable items (including XESP-gated quest props & scripted target bottles) stay in
    // `world_items` so runtime `Enable`/`Disable` (and `combined_hidden_refs`) toggles them live
    // without reloading the cell.
    if is_pickable {
        let mut item_batches = Vec::new();
        let mut item_aabb = Aabb::EMPTY;
        let mut resolved_alts: Vec<(u16, String)> = Vec::new();
        let item_draw_dist = if spatial_chunking {
            SMALL_CLUTTER_DRAW_DIST
        } else {
            0.0
        };
        for (mesh_idx, mesh) in nif.meshes.iter().enumerate() {
            if mesh.positions.is_empty() || mesh.indices.is_empty() {
                continue;
            }
            let mut tex_path = mesh.diffuse_texture.clone();
            let mut material = MaterialProps::from_nif_mesh(mesh);
            if !base.alt_textures.is_empty() {
                if let Some(alt) = base.alt_textures.iter().find(|a| {
                    (!mesh.node_name.is_empty() && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
                        || (a.index_3d >= 0 && a.index_3d as usize == mesh_idx)
                }) {
                    if let Some((diff, norm, glow, mask)) = esm.resolve_txst_maps(alt.txst_id) {
                        if let Some(resolved) = diff {
                            if static_sink.is_some() && mesh_idx <= u16::MAX as usize {
                                resolved_alts.push((mesh_idx as u16, resolved.clone()));
                            }
                            tex_path = Some(resolved);
                        }
                        if norm.is_some() {
                            material.normal_map = norm;
                        }
                        if glow.is_some() {
                            material.glow_map = glow;
                        }
                        if mask.is_some() {
                            material.env_mask = mask;
                        }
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
                max_draw_dist: item_draw_dist,
                material,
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
                owner_id: refr.owner_id.or(cell_owner_id),
            });
            if let Some(sink) = static_sink.as_deref_mut() {
                sink.item_placements.push(WorldItemPlacement {
                    refr_form_id: refr.form_id,
                    model_path: normalize_vfs_path(model_path),
                    alt_textures: resolved_alts,
                    rot: refr.rot,
                    scale: refr.scale,
                    max_draw_dist: item_draw_dist,
                });
            }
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

    let use_bhk_collider = add_to_collider && nif.has_bhk;
    let use_visual_collider = add_to_collider && !nif.has_bhk;
    let mut refr_aabb = Aabb::EMPTY;
    let mut emitted_any = false;
    let capturing_instances = static_sink.is_some();
    let mut resolved_alts: Vec<(u16, String)> = Vec::new();
    let can_instance = capturing_instances && nif.meshes.len() <= u16::MAX as usize;
    if !initially_enabled && !script_visible {
        if can_instance {
            for (mesh_idx, mesh) in nif.meshes.iter().enumerate() {
                if mesh.positions.is_empty() || mesh.indices.is_empty() || base.alt_textures.is_empty() {
                    continue;
                }
                if let Some(alt) = base.alt_textures.iter().find(|a| {
                    (!mesh.node_name.is_empty() && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
                        || (a.index_3d >= 0 && a.index_3d as usize == mesh_idx)
                }) {
                    if let Some(resolved) = esm.resolve_txst_diffuse(alt.txst_id) {
                        resolved_alts.push((mesh_idx as u16, resolved));
                    }
                }
            }
            if let Some(sink) = static_sink.as_deref_mut() {
                sink.static_placements.push(StaticMeshPlacement {
                    refr_form_id: refr.form_id,
                    model_path: normalize_vfs_path(model_path),
                    alt_textures: resolved_alts,
                    pos: refr.pos,
                    rot: refr.rot,
                    scale: refr.scale,
                    lod_tier,
                    collidable: add_to_collider,
                    initially_disabled: true,
                });
            }
        }
        return None;
    }
    let mut can_instance = can_instance;

    // Emit authoritative Havok `bhk*` collision once per ref (never fall back to visual mesh if `has_bhk`).
    if use_bhk_collider {
        for ct in &nif.collisions {
            if !is_solid_world_layer(ct.layer) {
                continue;
            }
            let v0 = xform.transform_point(ct.verts[0]);
            let v1 = xform.transform_point(ct.verts[1]);
            let v2 = xform.transform_point(ct.verts[2]);
            collider.add_triangle_tagged(v0, v1, v2, ct.material, refr.form_id);
        }
    }

    for (mesh_idx, mesh) in nif.meshes.iter().enumerate() {
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        // Apply ESM MODS alternate texture override if present.
        let mut tex_path = mesh.diffuse_texture.clone();
        let mut material = MaterialProps::from_nif_mesh(mesh);
        if script_visible {
            material.visibility_ref = refr.form_id;
            material.motion = nif.motion.as_ref().and_then(|m| m.bind(&mesh.node_name, xform));
        }
        material.texture_target = scripts.target(refr.form_id, &mesh.node_name);
        if !base.alt_textures.is_empty() {
            if let Some(alt) = base.alt_textures.iter().find(|a| {
                (!mesh.node_name.is_empty() && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
                    || (a.index_3d >= 0 && a.index_3d as usize == mesh_idx)
            }) {
                if let Some((diff, norm, glow, mask)) = esm.resolve_txst_maps(alt.txst_id) {
                    if let Some(resolved) = diff {
                        if can_instance {
                            resolved_alts.push((mesh_idx as u16, resolved.clone()));
                        }
                        tex_path = Some(resolved);
                    }
                    if norm.is_some() {
                        material.normal_map = norm;
                    }
                    if glow.is_some() {
                        material.glow_map = glow;
                    }
                    if mask.is_some() {
                        material.env_mask = mask;
                    }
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
            material_key: material.key(),
        };

        let mesh_collidable = use_visual_collider && matches!(mesh.alpha_mode, NifAlphaMode::Opaque);

        if can_instance {
            if let Some(sink) = static_sink.as_deref_mut() {
                sink.raw_static_triangles += mesh.indices.len() / 3;
                sink.raw_batch_keys.insert(key);
            }
            if mesh_collidable {
                let mut transformed_pts = Vec::with_capacity(mesh.positions.len());
                for &lp in &mesh.positions {
                    let wp = xform.transform_point(lp);
                    world_aabb.expand(wp);
                    refr_aabb.expand(wp);
                    transformed_pts.push(wp);
                }
                for tri in mesh.indices.chunks_exact(3) {
                    let v0 = transformed_pts[tri[0] as usize];
                    let v1 = transformed_pts[tri[1] as usize];
                    let v2 = transformed_pts[tri[2] as usize];
                    collider.add_triangle_tagged(v0, v1, v2, 0, refr.form_id);
                }
            } else {
                for &lp in &mesh.positions {
                    let wp = xform.transform_point(lp);
                    world_aabb.expand(wp);
                    refr_aabb.expand(wp);
                }
            }
        } else {
            let first = builders.len();
            let builder = builders.entry(key).or_insert_with(|| BatchBuilder::new(material, first));
            let base_vert = builder.vertices.len() as u32;
            builder.vertices.reserve(mesh.positions.len());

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
                    collider.add_triangle_tagged(v0, v1, v2, 0, refr.form_id);
                }
            }
            can_instance = false;
        }

        emitted_any = true;
    }

    if emitted_any && refr_aabb.is_valid() {
        if script_visible {
            collider.set_ref_disabled(refr.form_id, true);
        }
        if can_instance {
            if let Some(sink) = static_sink.as_deref_mut() {
                sink.static_placements.push(StaticMeshPlacement {
                    refr_form_id: refr.form_id,
                    model_path: normalize_vfs_path(model_path),
                    alt_textures: resolved_alts,
                    pos: refr.pos,
                    rot: refr.rot,
                    scale: refr.scale,
                    lod_tier,
                    collidable: add_to_collider,
                    initially_disabled: !initially_enabled,
                });
            }
        }
        Some(refr_aabb)
    } else {
        None
    }
}

/// Convert a placed `PWAT` (`Placeable Water`) `REFR` into an axis-aligned `WaterPlane`
/// derived from `PWAT::OBND`, `REFR::DATA` position/rotation, and `REFR::XSCL`.
pub(crate) fn try_extract_pwat_plane(esm: &EsmIndex, refr: &PlacedRef) -> Option<WaterPlane> {
    let pwat = esm.placeable_waters.get(&refr.base_id)?;
    let scale = if refr.scale.is_finite() && refr.scale > 0.01 {
        refr.scale
    } else {
        1.0
    };
    let x1 = pwat.obnd[0] as f32 * scale;
    let y1 = pwat.obnd[1] as f32 * scale;
    let z1 = pwat.obnd[2] as f32 * scale;
    let x2 = pwat.obnd[3] as f32 * scale;
    let y2 = pwat.obnd[4] as f32 * scale;
    let z2 = pwat.obnd[5] as f32 * scale;
    let yaw = -refr.rot[2];
    let (s, c) = yaw.sin_cos();
    let corners = [(x1, y1), (x2, y1), (x2, y2), (x1, y2)];
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (lx, ly) in corners {
        let wx = refr.pos[0] + lx * c - ly * s;
        let wy = refr.pos[1] + lx * s + ly * c;
        min_x = min_x.min(wx);
        max_x = max_x.max(wx);
        min_y = min_y.min(wy);
        max_y = max_y.max(wy);
    }
    if (max_x - min_x) < 1.0 || (max_y - min_y) < 1.0 {
        let half = 64.0 * scale;
        min_x = refr.pos[0] - half;
        max_x = refr.pos[0] + half;
        min_y = refr.pos[1] - half;
        max_y = refr.pos[1] + half;
    }
    Some(WaterPlane {
        height: refr.pos[2] + 0.5 * (z1 + z2),
        min_x,
        max_x,
        min_y,
        max_y,
        water_id: pwat.water_id,
    })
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
    // The subsequent stable draw sort can tie across placement buckets. The
    // packer may merge them, so even their internal vertex order matters.
    let mut builders: Vec<_> = builders.into_iter().collect();
    builders.sort_unstable_by_key(|(_, b)| b.first);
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
            material: b.material,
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
            .then_with(|| a.material.texture_target.cmp(&b.material.texture_target))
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

pub(crate) fn is_refr_initially_enabled(esm: &EsmIndex, refr: &PlacedRef) -> bool {
    if esm.enable_parents.contains_key(&refr.form_id) {
        esm.is_ref_initially_enabled(refr.form_id)
    } else if let Some(parent_id) = refr.enable_parent_id {
        if parent_id != 0 && parent_id != refr.form_id {
            esm.is_ref_initially_enabled(parent_id) ^ refr.xesp_opposite()
        } else {
            !refr.initially_disabled
        }
    } else {
        !refr.initially_disabled && !esm.initially_disabled_refs.contains(&refr.form_id)
    }
}

pub(crate) fn is_marker_model_path(model_path: &str) -> bool {
    model_path.contains("\\marker")
        || model_path.contains("editormarker")
        || model_path.starts_with("meshes\\markers\\")
        || model_path.contains("\\collisionmarker")
}

/// Extract a Living World `SceneMarker` if `refr` is a `FURN` (chair/bed/bar lean),
/// a patrol point (`XPRD`/`XPPA`/`XLKR`), or a named marker (`!edid.is_empty()`).
pub(crate) fn try_extract_scene_marker(esm: &EsmIndex, refr: &PlacedRef) -> Option<SceneMarker> {
    if refr.is_map_marker {
        return None;
    }
    let furniture_kind = esm
        .base_objects
        .get(&refr.base_id)
        .and_then(openbryo_formats::esm::BaseObject::furniture_kind)
        .unwrap_or(FurnitureKind::Other);
    let is_furniture = esm
        .base_objects
        .get(&refr.base_id)
        .map(|b| &b.sig == b"FURN")
        .unwrap_or(false);
    let is_patrol = refr.is_patrol_point || refr.patrol_idle_secs.is_some();
    let has_link = refr.linked_ref_id.is_some();
    let has_edid = !refr.edid.is_empty();
    if !(is_furniture || is_patrol || has_link || has_edid) {
        return None;
    }
    Some(SceneMarker {
        form_id: refr.form_id,
        edid: refr.edid.clone(),
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        rot_z: refr.rot[2],
        is_furniture,
        furniture_kind,
        linked_ref_id: refr.linked_ref_id,
        patrol_idle_secs: refr.patrol_idle_secs,
        is_patrol_point: is_patrol,
    })
}

/// Extract a scripted `XPRM` `TriggerVolume` (`1=Box` or `2=Sphere`) attached to a `REFR`.
pub(crate) fn try_extract_trigger_volume(esm: &EsmIndex, refr: &PlacedRef) -> Option<TriggerVolume> {
    let prim = refr.primitive?;
    if prim.prim_type != 1 && prim.prim_type != 2 && prim.prim_type != 4 {
        return None;
    }
    let script_id = match esm.resolve_object_script(refr.base_id) {
        Some(id) => id,
        None if esm
            .dialogue_target_locations
            .values()
            .any(|loc| loc.loc_type == 0 && loc.loc_id == refr.form_id) =>
        {
            0
        }
        None => return None,
    };
    let base_edid = esm
        .base_objects
        .get(&refr.base_id)
        .map(|b| b.edid.clone())
        .unwrap_or_default();
    Some(TriggerVolume {
        form_id: refr.form_id,
        base_id: refr.base_id,
        edid: refr.edid.clone(),
        base_edid,
        script_id,
        pos: Vec3::new(refr.pos[0], refr.pos[1], refr.pos[2]),
        rot: refr.rot,
        half_extents: prim.bounds,
        prim_type: if prim.prim_type == 2 { 2 } else { 1 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{
        LightRecord, LIGH_FLAG_FLICKER, LIGH_FLAG_NEGATIVE, LIGH_FLAG_PULSE_SLOW,
        LIGH_FLAG_SPOT_LIGHT,
    };
    use std::path::PathBuf;

    fn minimal_esm_with_light(light: LightRecord) -> EsmIndex {
        let mut esm = EsmIndex::from_parts(
            PathBuf::new(),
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
        );
        esm.lights.insert(light.form_id, light);
        esm
    }

    fn placed_ref(base_id: u32) -> PlacedRef {
        PlacedRef {
            form_id: 0x2001,
            base_id,
            edid: String::new(),
            activation_prompt: None,
            parent_activate_only: false,
            pos: [10.0, 20.0, 30.0],
            rot: [0.0; 3],
            scale: 1.0,
            is_map_marker: false,
            xtel: None,
            lock: None,
            owner_id: None,
            owner_rank: None,
            linked_ref_id: None,
            patrol_idle_secs: None,
            is_patrol_point: false,
            patrol_idle_id: None,
            enable_parent_id: None,
            enable_parent_flags: 0,
            initially_disabled: false,
            primitive: None,
            radio_radius: None,
            radio_range: None,
            encounter_zone_id: None,
        }
    }

    #[test]
    fn distinct_chunks_with_equal_draw_keys_keep_the_first_placement_order() {
        for _ in 0..12 {
            let mut builders = HashMap::new();
            for (first, chunk_x) in [4, -5, 1, 3].into_iter().enumerate() {
                let key = BatchKey {
                    chunk_x, chunk_y: 0, lod_tier: 0, texture: Some("same".into()),
                    alpha_mode: AlphaMode::AlphaTest(70), double_sided: false, unlit: false,
                    material_key: MaterialKey::default(),
                };
                let mut builder = BatchBuilder::new(MaterialProps::default(), first);
                builder.indices = vec![0, 0, 0];
                builder.vertices.push(Vertex { pos: [chunk_x as f32, 0., 0.], normal: [0., 0., 1.],
                    uv: [0.; 2], color: [255; 4] });
                builders.insert(key, builder);
            }
            let batches = finalize_batches(builders, vec![]);
            assert_eq!(batches.iter().map(|b| b.vertices[0].pos[0]).collect::<Vec<_>>(), [4., -5., 1., 3.]);
        }
    }

    #[test]
    fn unnamed_activators_require_their_own_prompt_for_manual_use() {
        let mut esm = minimal_esm_with_light(LightRecord {
            form_id: 1, edid: String::new(), radius: 1., color: [1.; 3], flags: 0, falloff: 1., fade: 1.,
        });
        for sig in [*b"ACTI", *b"TACT"] {
            esm.base_objects.insert(11, openbryo_formats::esm::BaseObject {
                form_id: 11, sig, edid: "NeverExposeMe".into(), full_name: String::new(),
                desc: String::new(), model: Some("button.nif".into()), alt_textures: vec![],
                open_sound_id: None, close_sound_id: None, script_id: Some(21), furn_marker_flags: 0,
            });
            let mut first = placed_ref(11);
            first.activation_prompt = Some("Request entry".into());
            let display = |r: &PlacedRef| try_build_activator(&esm, r, Aabb::EMPTY).map(|a| a.name);
            assert_eq!(display(&first).as_deref(), Some("Request entry"));
            let mut second = placed_ref(11);
            second.form_id += 1;
            assert!(display(&second).is_none_or(|name| name.is_empty()));
            first.parent_activate_only = true;
            assert!(display(&first).is_none_or(|name| name.is_empty()));
            esm.base_objects.get_mut(&11).unwrap().full_name = "Public name".into();
            first.parent_activate_only = false;
            assert_eq!(try_build_activator(&esm, &first, Aabb::EMPTY).unwrap().name, "Request entry");
            assert_eq!(try_build_activator(&esm, &second, Aabb::EMPTY).unwrap().name, "Public name");
        }
    }

    #[test]
    fn negative_light_is_excluded_and_spot_light_tightens_falloff() {
        let neg_rec = LightRecord {
            form_id: 0x10,
            edid: "DarkShadowCarver".into(),
            radius: 256.0,
            color: [1.0, 1.0, 1.0],
            flags: LIGH_FLAG_NEGATIVE,
            falloff: 1.0,
            fade: 1.0,
        };
        assert!(neg_rec.is_negative());
        let esm_neg = minimal_esm_with_light(neg_rec);
        assert!(
            try_extract_point_light(&esm_neg, &placed_ref(0x10), 0).is_none(),
            "Negative lights must never emit additive point lights"
        );

        let spot_rec = LightRecord {
            form_id: 0x11,
            edid: "SpotPulseLamp".into(),
            radius: 256.0,
            color: [1.0, 0.9, 0.7],
            flags: LIGH_FLAG_SPOT_LIGHT | LIGH_FLAG_PULSE_SLOW,
            falloff: 1.0,
            fade: 1.0,
        };
        assert!(spot_rec.is_spot_light());
        assert!(spot_rec.is_pulse_slow());
        assert!(spot_rec.is_flicker());
        let esm_spot = minimal_esm_with_light(spot_rec);
        let pl = try_extract_point_light(&esm_spot, &placed_ref(0x11), 3).expect("spot light");
        assert!(pl.falloff >= 1.6, "SpotLight must tighten falloff >= 1.6, got {}", pl.falloff);
        assert_eq!(pl.flags, LIGH_FLAG_SPOT_LIGHT | LIGH_FLAG_PULSE_SLOW);
        assert!(pl.flicker);

        let fire_rec = LightRecord {
            form_id: 0x12,
            edid: "CampfireLight".into(),
            radius: 256.0,
            color: [1.0, 0.6, 0.2],
            flags: LIGH_FLAG_FLICKER,
            falloff: 1.0,
            fade: 1.2,
        };
        assert!(fire_rec.is_flicker_fast());
    }

    #[test]
    fn swing_door_current_and_swept_world_aabb_track_leaf_rotation() {
        let leaf_batch = MeshBatch {
            vertices: Vec::new(),
            indices: Vec::new(),
            texture_path: None,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            layer: 0,
            aabb: Aabb {
                min: Vec3::new(0.0, -4.0, 0.0),
                max: Vec3::new(90.0, 4.0, 150.0),
            },
            max_draw_dist: 0.0,
            material: MaterialProps::default(),
        };
        let mut sd = SwingDoorInstance {
            refr_form_id: 0x300,
            base_id: 0x301,
            name: "Clinic Door".into(),
            pos: Vec3::new(100.0, 200.0, 0.0),
            rot: [0.0; 3],
            rot_z: 0.0,
            scale: 1.0,
            open_duration: 0.85,
            aabb: Aabb {
                min: Vec3::new(100.0, 196.0, 0.0),
                max: Vec3::new(190.0, 204.0, 150.0),
            },
            open_sound_path: None,
            close_sound_path: None,
            lock: None,
            owner_id: None,
            is_open: false,
            open_progress: 0.0,
            parts: vec![SwingDoorPart {
                parent_xform: Transform::IDENTITY,
                closed_local: Transform::IDENTITY,
                open_local: Transform {
                    translation: Vec3::ZERO,
                    rotation: Mat3::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_2),
                    scale: 1.0,
                },
                batches: vec![leaf_batch],
            }],
        };

        let closed = sd.current_world_aabb();
        assert!((closed.max.x - 190.0).abs() < 1e-3);
        assert!((closed.max.y - 204.0).abs() < 1e-3);

        sd.open_progress = 1.0;
        let open = sd.current_world_aabb();
        // Rotated +90 deg around Z: local +X (90) maps to world +Y (290).
        assert!((open.max.x - 104.0).abs() < 1e-2, "open max.x={}", open.max.x);
        assert!((open.max.y - 290.0).abs() < 1e-2, "open max.y={}", open.max.y);

        let swept = sd.swept_world_aabb();
        assert!(swept.max.x >= 189.9 && swept.max.y >= 289.9);
        // Mid-swing (45 deg) covers diagonal apex cleanly inside swept AABB.
        let mid = sd.world_aabb_at(0.5);
        assert!(swept.min.x <= mid.min.x + 1e-3 && swept.max.x >= mid.max.x - 1e-3);
        assert!(swept.min.y <= mid.min.y + 1e-3 && swept.max.y >= mid.max.y - 1e-3);
    }

    #[test]
    fn nif_cache_preload_parallel_never_evicts_active_cell_hits() {
        let mut cache = NifCache::new();
        let active_hit = "meshes\\clutter\\health\\firstaidkit01.nif".to_string();
        cache.insert(active_hit.clone(), None);
        for i in 1..NIF_CACHE_MAX_ENTRIES {
            cache.insert(format!("meshes\\filler\\prop_{i:04}.nif"), None);
        }
        assert_eq!(cache.len(), NIF_CACHE_MAX_ENTRIES);

        let vfs = Vfs::empty();
        let batch = vec![
            active_hit.clone(),
            "meshes\\clinic\\wall_new_01.nif".to_string(),
            "meshes\\clinic\\wall_new_02.nif".to_string(),
        ];
        cache.preload_parallel(&vfs, &batch);

        assert!(
            cache.contains(&active_hit),
            "oldest entry reused by the active cell must stay cached during preload_parallel"
        );
        assert!(cache.contains("meshes\\clinic\\wall_new_01.nif"));
        assert!(cache.contains("meshes\\clinic\\wall_new_02.nif"));
        assert!(cache.len() <= NIF_CACHE_MAX_ENTRIES);
    }
}
