//! Compact binary serializer & instant loader for pre-baked scenes (`cells/<key>.obcell`).
//!
//! Stores static `MeshBatch`es (with snorm8 normals and u16 indices whenever `verts <= 65535`),
//! `PointLight`s, `DoorInstance`s, skinned `ActorInstance`s, `WorldItemInstance`s,
//! `ContainerInstance`s, `WaterPlane`, `TerrainHeightMap`, pre-built `SpatialCollider` grid,
//! `CameraSpawn`, and `SceneStats`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, Write};

mod actor_index;
use std::path::Path;

use flate2::write::ZlibEncoder;
use flate2::{Compression, Decompress, FlushDecompress};

use openbryo_formats::esm::{
    FurnitureKind, LockData, NavMeshDoorPortal, NavMeshExtConn, NavMeshRecord, NavMeshTriangle,
    LIGH_FLAG_FLICKER,
};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::nif::{
    NifFurnitureMarker, NifParticleEmitter, NifSkeleton, ParticleEmitterShape, SkeletonNode,
};
use openbryo_formats::{FormatError, Result};
use openbryo_world::actors::{
    ActorInstance, ActorSkinRig, SkinBatchRig,
};
use openbryo_world::effects::SceneParticleEmitter;
use openbryo_world::gameplay::PlacedExplosive;
use openbryo_world::physics::{ColliderTri, SpatialCollider};
use openbryo_world::scene::{
    refr_transform, ActivatorInstance, CameraSpawn, ContainerInstance, DoorCellTarget,
    DoorInstance, FurnitureInstance, PointLight, Scene, SceneMarker, SceneSoundEmitter, SceneStats,
    SwingDoorInstance, SwingDoorPart, TargetBottleInstance, TerminalInstance, TriggerVolume,
    WaterPlane, WorldItemInstance,
};
use openbryo_world::streaming::CellChunk;
use openbryo_world::terrain::{GrassInstance, GrassPatch, TerrainHeightMap};
use openbryo_world::{AlphaMode, MaterialProps, MeshBatch, Vertex};

use crate::binio::{BinReader, BinWriter};
use crate::obstm::{StaticMeshInstance, StaticMeshPack, WorldItemMeshRef};
use crate::optimize::{compute_rebatch_bucket, sort_rebatched, RebatchKey, UNIFIED_PROP_DRAW_DIST};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBCELL_MAGIC: &[u8; 8] = b"OBCEL01\0";
/// On-disk zlib-compressed `.obcell` v9+ envelope: `b"OBC9"` + `u32` uncompressed byte length + zlib stream.
pub const OBCELL_ZLIB_MAGIC: &[u8; 4] = b"OBC9";
/// First `.obcell` schema version storing quantized SoA batches, `statics.obstm` instances,
/// and omitting redundant `SpatialCollider` spatial hash buckets on disk.
pub const OBCELL_INSTANCED_VERSION: u32 = 17;

const POS_QUANT_MAX_SPAN: f32 = 16384.0;
const UV_QUANT_MAX_SPAN: f32 = 128.0;
const INSTANCE_RECORD_BYTES: usize = 37;

/// Lightweight inspection result returned by [`inspect_scene_instances`].
#[derive(Clone, Debug, Default)]
pub struct SceneInstanceInspection {
    pub version: u32,
    pub unique_batches: usize,
    pub instances: Vec<StaticMeshInstance>,
    pub unique_mesh_ids: usize,
}

/// Encode a full `Scene` into compact zlib-compressed `.obcell` bytes (`OBC9` envelope),
/// storing all `scene.batches` as quantized unique batches and all collider triangles inline.
pub fn encode_scene(scene: &Scene) -> Vec<u8> {
    encode_scene_with_statics(scene, &[], None, scene.collider.raw_triangles())
}

/// Encode a `Scene` in Pack v17 instanced format referencing shared meshes in `statics.obstm`.
pub fn encode_scene_with_statics(
    scene: &Scene,
    static_instances: &[StaticMeshInstance],
    item_mesh_refs: Option<&HashMap<u32, WorldItemMeshRef>>,
    extra_collider_tris: &[ColliderTri],
) -> Vec<u8> {
    let mut spans = Vec::with_capacity(scene.actors.len());
    let raw = encode_cell(scene, static_instances, item_mesh_refs, extra_collider_tris, &mut spans);
    actor_index::encode(&raw, &spans, &scene.actors).unwrap_or_else(|| compress_obc9(&raw))
}

fn compress_obc9(raw: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::default());
    let _ = enc.write_all(raw);
    let compressed = enc.finish().unwrap_or_else(|_| raw.to_vec());
    let mut out = Vec::with_capacity(8 + compressed.len());
    out.extend_from_slice(OBCELL_ZLIB_MAGIC);
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&compressed);
    out
}

/// Encode a full `Scene` into uncompressed inner `.obcell` v17 bytes (used internally & for size comparison).
pub fn encode_scene_raw(scene: &Scene) -> Vec<u8> {
    encode_scene_raw_v17(scene, &[], None, scene.collider.raw_triangles())
}

/// Encode a `Scene` into uncompressed inner `.obcell` v17 bytes with optional shared static & item instances.
pub fn encode_scene_raw_v17(
    scene: &Scene,
    static_instances: &[StaticMeshInstance],
    item_mesh_refs: Option<&HashMap<u32, WorldItemMeshRef>>,
    extra_collider_tris: &[ColliderTri],
) -> Vec<u8> {
    encode_cell(scene, static_instances, item_mesh_refs, extra_collider_tris, &mut Vec::new())
}

fn encode_cell(
    scene: &Scene,
    static_instances: &[StaticMeshInstance],
    item_mesh_refs: Option<&HashMap<u32, WorldItemMeshRef>>,
    extra_collider_tris: &[ColliderTri],
    spans: &mut Vec<std::ops::Range<usize>>,
) -> Vec<u8> {
    let mut w = BinWriter::with_capacity(512 * 1024);
    w.write_bytes(OBCELL_MAGIC);
    w.write_u32(PACK_SCHEMA_VERSION);

    // Header & environment
    w.write_str(&scene.name);
    w.write_str(&scene.display_name);
    w.write_opt_u32(scene.cell_form_id);
    w.write_opt_u32(scene.cell_owner_id);
    w.write_bool(scene.is_interior);
    w.write_vec3(scene.sun_dir);
    w.write_f32x3(scene.sun_color);
    w.write_f32x3(scene.ambient_color);
    w.write_f32x3(scene.sky_color);
    w.write_f32x3(scene.ground_color);
    w.write_f32x3(scene.fog_color);
    w.write_f32(scene.fog_near);
    w.write_f32(scene.fog_far);

    // Default camera spawn
    w.write_vec3(scene.default_camera.pos);
    w.write_f32(scene.default_camera.yaw_deg);
    w.write_f32(scene.default_camera.pitch_deg);

    // Water plane
    match scene.water {
        Some(wp) => {
            w.write_u8(1);
            w.write_f32(wp.height);
            w.write_f32(wp.min_x);
            w.write_f32(wp.max_x);
            w.write_f32(wp.min_y);
            w.write_f32(wp.max_y);
        }
        None => w.write_u8(0),
    }

    // Unique per-cell batches (quantized SoA in v17) + shared static mesh instances
    write_mesh_batches_quantized(&mut w, &scene.batches);
    w.write_u32(static_instances.len() as u32);
    for inst in static_instances {
        w.write_u32(inst.mesh_id);
        w.write_u32(inst.refr_form_id);
        w.write_f32x3(inst.pos);
        w.write_f32x3(inst.rot);
        w.write_f32(inst.scale);
        let flags = u8::from(inst.collidable)
            | ((inst.lod_tier & 0x03) << 1)
            | (u8::from(inst.initially_disabled) << 3);
        w.write_u8(flags);
    }

    // Point lights
    w.write_u32(scene.point_lights.len() as u32);
    for pl in &scene.point_lights {
        w.write_vec3(pl.pos);
        w.write_f32x3(pl.color);
        w.write_f32(pl.radius);
        w.write_f32(pl.intensity);
        w.write_bool(pl.flicker);
        w.write_f32(pl.phase);
        // Pack v27+: `LIGH::DATA.falloff`
        w.write_f32(pl.falloff);
        // Pack v31+: `LIGH::DATA.flags`
        w.write_u32(pl.flags);
    }

    // Interactive XTEL doors
    w.write_u32(scene.doors.len() as u32);
    for d in &scene.doors {
        w.write_u32(d.form_id);
        w.write_str(&d.name);
        w.write_vec3(d.pos);
        w.write_aabb(&d.aabb);
        w.write_u32(d.dest_door_ref_id);
        w.write_vec3(d.dest_pos);
        w.write_f32x3(d.dest_rot);
        match &d.dest_target {
            None => w.write_u8(0),
            Some(DoorCellTarget::Interior { edid }) => {
                w.write_u8(1);
                w.write_str(edid);
            }
            Some(DoorCellTarget::Exterior { world_edid, gx, gy }) => {
                w.write_u8(2);
                w.write_str(world_edid);
                w.write_i32(*gx);
                w.write_i32(*gy);
            }
        }
        w.write_str(&d.dest_cell_name);
        w.write_opt_str(d.open_sound_path.as_deref());
        write_opt_lock(&mut w, d.lock);
        w.write_opt_u32(d.owner_id);
    }

    // Pre-skinned actor instances
    w.write_u32(scene.actors.len() as u32);
    for a in &scene.actors {
        let start = w.len();
        w.write_u32(a.form_id);
        w.write_u32(a.base_id);
        w.write_opt_u32(a.race_id);
        w.write_str(&a.name);
        w.write_str(&a.edid);
        w.write_bool(a.is_creature);
        w.write_bool(a.is_female);
        w.write_u32(a.services);
        w.write_f32(a.max_hp);
        w.write_f32(a.attack_damage);
        w.write_f32(a.dt);
        // Pack <= v31 `hostile_by_default` / `FactionGroup` / `ActorRaidRole` slots (retired in M12;
        // hostility now comes from ESM faction data at runtime). Kept zeroed for layout compat.
        w.write_bool(false);
        w.write_u8(0);
        w.write_bool(a.has_ranged_weapon);
        w.write_u8(0);
        w.write_u32(a.loot_items.len() as u32);
        for &(fid, qty) in &a.loot_items {
            w.write_u32(fid);
            w.write_u32(qty);
        }
        w.write_transform(&a.transform);
        w.write_aabb(&a.local_aabb);
        w.write_f32(a.local_height);
        w.write_aabb(&a.aabb);
        w.write_u32(a.triangle_count as u32);
        w.write_f32(a.phase);
        write_mesh_batches_quantized(&mut w, &a.batches);
        write_opt_skin_rig_v17(&mut w, a.skin_rig.as_ref());
        spans.push(start..w.len());
    }

    // Loose pickable world items (v17 references statics.obstm when available, else quantized inline batches)
    w.write_u32(scene.world_items.len() as u32);
    for it in &scene.world_items {
        w.write_u32(it.form_id);
        w.write_u32(it.base_id);
        w.write_str(&it.name);
        w.write_vec3(it.pos);
        w.write_aabb(&it.aabb);
        w.write_opt_u32(it.owner_id);
        if let Some(mref) = item_mesh_refs.and_then(|m| m.get(&it.form_id)) {
            w.write_u8(1);
            w.write_u32(mref.mesh_id);
            w.write_f32x3(mref.rot);
            w.write_f32(mref.scale);
            w.write_f32(mref.max_draw_dist);
        } else {
            w.write_u8(0);
            write_mesh_batches_quantized(&mut w, &it.batches);
        }
    }

    // Containers
    w.write_u32(scene.containers.len() as u32);
    for c in &scene.containers {
        w.write_u32(c.form_id);
        w.write_u32(c.base_id);
        w.write_str(&c.name);
        w.write_vec3(c.pos);
        w.write_aabb(&c.aabb);
        w.write_opt_str(c.open_sound_path.as_deref());
        w.write_u32(c.initial_items.len() as u32);
        for &(fid, qty) in &c.initial_items {
            w.write_u32(fid);
            w.write_u32(qty);
        }
        write_opt_lock(&mut w, c.lock);
        w.write_opt_u32(c.owner_id);
    }

    // Activators (e.g. Vit-o-matic Vigor Tester, Campfire, Forage Herbs, World Radios)
    w.write_u32(scene.activators.len() as u32);
    for act in &scene.activators {
        w.write_u32(act.form_id);
        w.write_u32(act.base_id);
        w.write_str(&act.edid);
        w.write_str(&act.name);
        w.write_vec3(act.pos);
        w.write_aabb(&act.aabb);
        w.write_bool(act.is_radio);
        w.write_bool(act.radio_starts_on);
    }

    // Terminals (`TERM`)
    w.write_u32(scene.terminals.len() as u32);
    for t in &scene.terminals {
        w.write_u32(t.form_id);
        w.write_u32(t.base_id);
        w.write_str(&t.edid);
        w.write_str(&t.name);
        w.write_vec3(t.pos);
        w.write_aabb(&t.aabb);
        w.write_u8(t.difficulty);
        w.write_bool(t.unlocked_by_default);
        w.write_opt_u32(t.linked_ref_id);
    }

    // Interactive Furniture (`FURN` Chairs, Benches, Beds)
    w.write_u32(scene.furniture.len() as u32);
    for f in &scene.furniture {
        w.write_u32(f.form_id);
        w.write_u32(f.base_id);
        w.write_str(&f.edid);
        w.write_str(&f.name);
        w.write_u8(f.kind.as_u8());
        w.write_vec3(f.pos);
        w.write_f32(f.rot_z);
        w.write_aabb(&f.aabb);
        w.write_opt_u32(f.owner_id);
    }

    // Shootable Target Bottles
    w.write_u32(scene.target_bottles.len() as u32);
    for tb in &scene.target_bottles {
        w.write_u32(tb.form_id);
        w.write_u32(tb.base_id);
        w.write_str(&tb.name);
        w.write_vec3(tb.pos);
        w.write_aabb(&tb.aabb);
        write_mesh_batches_quantized(&mut w, &tb.batches);
    }

    // NavMeshes (`NAVM`)
    w.write_u32(scene.navmeshes.len() as u32);
    for nav in &scene.navmeshes {
        w.write_u32(nav.form_id);
        w.write_u32(nav.version);
        w.write_u32(nav.cell_id);
        w.write_u32(nav.vertices.len() as u32);
        for v in &nav.vertices {
            w.write_f32x3(*v);
        }
        w.write_u32(nav.triangles.len() as u32);
        for t in &nav.triangles {
            w.write_u16(t.verts[0]);
            w.write_u16(t.verts[1]);
            w.write_u16(t.verts[2]);
            w.write_u16(t.neighbors[0]);
            w.write_u16(t.neighbors[1]);
            w.write_u16(t.neighbors[2]);
            w.write_u32(t.flags);
        }
        w.write_u32(nav.external_conns.len() as u32);
        for ec in &nav.external_conns {
            w.write_u32(ec.flags);
            w.write_u32(ec.target_navm_id);
            w.write_u16(ec.target_tri);
        }
        // Pack v21+: `NVDP` door portal triangle links
        w.write_u32(nav.door_portals.len() as u32);
        for dp in &nav.door_portals {
            w.write_u32(dp.door_ref_id);
            w.write_u16(dp.tri_idx);
        }
    }

    // Living World Markers & Furniture (`REFR` patrol chains, chairs, quest markers)
    w.write_u32(scene.markers.len() as u32);
    for mk in &scene.markers {
        w.write_u32(mk.form_id);
        w.write_str(&mk.edid);
        w.write_vec3(mk.pos);
        w.write_f32(mk.rot_z);
        w.write_bool(mk.is_furniture);
        w.write_u8(mk.furniture_kind.as_u8());
        w.write_opt_u32(mk.linked_ref_id);
        match mk.patrol_idle_secs {
            Some(s) => {
                w.write_u8(1);
                w.write_f32(s);
            }
            None => w.write_u8(0),
        }
        w.write_bool(mk.is_patrol_point);
    }

    // Scripted `XPRM` Trigger Volumes (`TriggerBox` / `TriggerSphere`)
    w.write_u32(scene.triggers.len() as u32);
    for tv in &scene.triggers {
        w.write_u32(tv.form_id);
        w.write_u32(tv.base_id);
        w.write_str(&tv.edid);
        w.write_str(&tv.base_edid);
        w.write_u32(tv.script_id);
        w.write_vec3(tv.pos);
        w.write_f32x3(tv.rot);
        w.write_f32x3(tv.half_extents);
        w.write_u32(tv.prim_type);
    }

    // Projected 2D building footprints for Pip-Boy Local Map
    w.write_u32(scene.building_footprints.len() as u32);
    for fp in &scene.building_footprints {
        w.write_f32(fp[0]);
        w.write_f32(fp[1]);
        w.write_f32(fp[2]);
        w.write_f32(fp[3]);
    }

    // SpatialCollider v17: terrain heightfield + optional extra non-instanced triangles (grid rebuilt on load)
    write_collider_v17(&mut w, scene.collider.terrain(), extra_collider_tris);

    // Stats
    write_stats(&mut w, &scene.stats);

    // Pack v21+ trailing water metadata: primary water `WATR` FormID + `PWAT` extra water planes
    w.write_opt_u32(scene.water.and_then(|wp| wp.water_id));
    w.write_u32(scene.extra_water_planes.len() as u32);
    for wp in &scene.extra_water_planes {
        w.write_f32(wp.height);
        w.write_f32(wp.min_x);
        w.write_f32(wp.max_x);
        w.write_f32(wp.min_y);
        w.write_f32(wp.max_y);
        w.write_opt_u32(wp.water_id);
    }

    // Pack v22+ trailing non-`XTEL` swinging doors
    w.write_u32(scene.swing_doors.len() as u32);
    for sd in &scene.swing_doors {
        w.write_u32(sd.refr_form_id);
        w.write_u32(sd.base_id);
        w.write_str(&sd.name);
        w.write_vec3(sd.pos);
        w.write_f32(sd.rot_z);
        w.write_aabb(&sd.aabb);
        w.write_opt_str(sd.open_sound_path.as_deref());
        w.write_opt_str(sd.close_sound_path.as_deref());
        write_opt_lock(&mut w, sd.lock);
        w.write_opt_u32(sd.owner_id);
    }

    // Pack v23+ trailing actor M9b metadata (initially_dead + equipped_weapon_id) & BSFurnitureMarkers
    w.write_u32(scene.actors.len() as u32);
    for a in &scene.actors {
        w.write_u8(u8::from(a.initially_dead));
        w.write_opt_u32(a.equipped_weapon_id);
    }
    w.write_u32(scene.furniture.len() as u32);
    for f in &scene.furniture {
        w.write_u16(f.markers.len().min(u16::MAX as usize) as u16);
        for fm in f.markers.iter().take(u16::MAX as usize) {
            w.write_vec3(fm.offset);
            w.write_f32(fm.orientation_rad);
            w.write_u8(fm.pos_ref_1);
            w.write_u8(fm.pos_ref_2);
        }
    }

    // Pack v24+ trailing placed `SOUN` world emitters
    w.write_u32(scene.sound_emitters.len() as u32);
    for em in &scene.sound_emitters {
        w.write_u32(em.refr_form_id);
        w.write_u32(em.sound_id);
        w.write_f32x3(em.pos);
        w.write_bool(em.radius_override.is_some());
        if let Some(rad) = em.radius_override {
            w.write_f32(rad);
        }
    }

    // Pack v26+ trailing animated swinging/sliding door parts (`rot`, `scale`, `open_duration`, `parts`)
    w.write_u32(scene.swing_doors.len() as u32);
    for sd in &scene.swing_doors {
        w.write_f32x3(sd.rot);
        w.write_f32(sd.scale);
        w.write_f32(sd.open_duration);
        w.write_u16(sd.parts.len().min(u16::MAX as usize) as u16);
        for part in sd.parts.iter().take(u16::MAX as usize) {
            w.write_transform(&part.parent_xform);
            w.write_transform(&part.closed_local);
            w.write_transform(&part.open_local);
            write_mesh_batches(&mut w, &part.batches);
        }
    }

    // Pack v28+ trailing `NiPSys` / `ADDN` particle emitters & instanced `GRAS` grass patches
    w.write_u32(scene.particle_emitters.len() as u32);
    for pe in &scene.particle_emitters {
        w.write_f32x3(pe.world_pos);
        w.write_opt_u32(pe.sound_id);
        let em = &pe.emitter;
        w.write_str(&em.name);
        w.write_vec3(em.offset);
        match em.shape {
            ParticleEmitterShape::Box {
                width,
                height,
                depth,
            } => {
                w.write_u8(0);
                w.write_f32(width);
                w.write_f32(height);
                w.write_f32(depth);
            }
            ParticleEmitterShape::Cylinder { radius, height } => {
                w.write_u8(1);
                w.write_f32(radius);
                w.write_f32(height);
            }
            ParticleEmitterShape::Sphere { radius } => {
                w.write_u8(2);
                w.write_f32(radius);
            }
        }
        w.write_f32(em.birth_rate);
        w.write_f32(em.speed);
        w.write_f32(em.speed_variation);
        w.write_f32(em.declination);
        w.write_f32(em.declination_variation);
        w.write_f32(em.planar_angle);
        w.write_f32(em.planar_angle_variation);
        w.write_f32(em.initial_radius);
        w.write_f32(em.radius_variation);
        w.write_f32(em.life_span);
        w.write_f32(em.life_span_variation);
        w.write_f32(em.grow_time);
        w.write_f32(em.fade_time);
        w.write_vec3(em.gravity);
        for c in em.color_start {
            w.write_f32(c);
        }
        for c in em.color_mid {
            w.write_f32(c);
        }
        for c in em.color_end {
            w.write_f32(c);
        }
        w.write_f32(em.color_mid_t);
        w.write_u16(em.max_particles);
        w.write_opt_str(em.texture_path.as_deref());
        w.write_bool(em.additive);
    }

    w.write_u32(scene.grass_patches.len() as u32);
    for gp in &scene.grass_patches {
        w.write_u32(gp.grass_id);
        w.write_str(&gp.model_path);
        w.write_f32(gp.wave_period);
        w.write_f32(gp.color_range);
        write_mesh_batches(&mut w, &gp.batches);
        w.write_u32(gp.instances.len() as u32);
        for inst in &gp.instances {
            for f in inst.pos_scale {
                w.write_f32(f);
            }
            w.write_bytes(&inst.yaw_tint_phase);
        }
    }

    // Pack v29+ trailing cell `XEZN` / `XCAS` and placed `PGRE` armed explosives
    w.write_opt_u32(scene.encounter_zone_id);
    w.write_opt_u32(scene.acoustic_space_id);
    w.write_u32(scene.placed_explosives.len() as u32);
    for pe in &scene.placed_explosives {
        w.write_vec3(pe.pos);
        w.write_u32(pe.owner_ref_id);
        w.write_opt_u32(pe.weapon_id);
        w.write_opt_u32(pe.expl_id);
        w.write_f32(pe.radius);
        w.write_f32(pe.base_damage);
        w.write_opt_f32(pe.fuse_remaining);
        w.write_opt_u32(pe.attached_actor_ref_id);
        w.write_opt_u32(pe.ref_form_id);
        w.write_f32(pe.proximity_radius);
        w.write_f32(pe.arm_delay_secs);
        w.write_bool(pe.armed);
    }

    w.into_bytes()
}

pub fn write_scene_file<P: AsRef<Path>>(scene: &Scene, path: P) -> Result<usize> {
    let bytes = encode_scene(scene);
    if let Some(parent) = path.as_ref().parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path.as_ref(), &bytes)?;
    Ok(bytes.len())
}

pub fn write_scene_file_with_statics<P: AsRef<Path>>(
    scene: &Scene,
    static_instances: &[StaticMeshInstance],
    item_mesh_refs: Option<&HashMap<u32, WorldItemMeshRef>>,
    extra_collider_tris: &[ColliderTri],
    path: P,
) -> Result<usize> {
    let bytes = encode_scene_with_statics(scene, static_instances, item_mesh_refs, extra_collider_tris);
    if let Some(parent) = path.as_ref().parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path.as_ref(), &bytes)?;
    Ok(bytes.len())
}

fn inflate_obc9_if_needed<'a>(bytes: &'a [u8]) -> Result<std::borrow::Cow<'a, [u8]>> {
    if bytes.len() >= 8 && &bytes[0..4] == OBCELL_ZLIB_MAGIC {
        let uncomp_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        if uncomp_len == 0 || uncomp_len > 256 * 1024 * 1024 {
            return Err(FormatError::InvalidData(format!(
                "invalid OBC9 uncompressed size {uncomp_len}"
            )));
        }
        let mut raw = Vec::with_capacity(uncomp_len);
        let mut dec = Decompress::new(true);
        let status = dec.decompress_vec(&bytes[8..], &mut raw, FlushDecompress::Finish)
            .map_err(|e| FormatError::InvalidData(format!("OBC9 zlib inflate failed: {e}")))?;
        if status != flate2::Status::StreamEnd || raw.len() != uncomp_len {
            return Err(FormatError::InvalidData("incomplete OBC9 stream or length mismatch".into()));
        }
        return Ok(std::borrow::Cow::Owned(raw));
    }
    Ok(std::borrow::Cow::Borrowed(bytes))
}

/// Decode `.obcell` bytes (transparently inflating `OBC9` zlib-compressed files) without a
/// `StaticMeshPack` (valid for legacy v13–v16 cells and v17 cells with zero instanced references).
pub fn decode_scene(bytes: &[u8]) -> Result<Scene> {
    decode_scene_with_statics(bytes, None)
}

/// Decode `.obcell` bytes (v13–v19), resolving shared `StaticMeshInstance` and pickable item
/// references against `statics` (`statics.obstm`) and rebuilding the spatial collision grid on load.
pub fn decode_scene_with_statics(bytes: &[u8], statics: Option<&StaticMeshPack>) -> Result<Scene> {
    let raw = inflate_obc9_if_needed(bytes)?;
    decode_scene_raw(&raw, statics, None)
}

/// Decode `.obcell` bytes (v13–v19), filtering v17+ `StaticMeshInstance` entries through `is_enabled`
/// (receiving each instance's `refr_form_id`) so disabled `XESP` / `Disable` static refs are omitted
/// and newly enabled ones are reconstructed cleanly.
pub fn decode_scene_with_statics_filtered<F: Fn(u32) -> bool>(
    bytes: &[u8],
    statics: Option<&StaticMeshPack>,
    is_enabled: F,
) -> Result<Scene> {
    let raw = inflate_obc9_if_needed(bytes)?;
    decode_scene_raw(&raw, statics, Some(&is_enabled))
}

/// Inspect the schema version and `StaticMeshInstance` table of an `.obcell` without decoding
/// shared mesh geometry or building the full `Scene`.
pub fn inspect_scene_instances(bytes: &[u8]) -> Result<SceneInstanceInspection> {
    let raw = inflate_obc9_if_needed(bytes)?;
    let mut r = BinReader::new(&raw);
    let magic = r.read_array::<8>()?;
    if &magic != OBCELL_MAGIC {
        return Err(FormatError::InvalidData("bad .obcell magic".into()));
    }
    let version = r.read_u32()?;
    if !is_supported_pack_schema_version(version) {
        return Err(FormatError::Unsupported(format!(
            "unsupported .obcell schema version {version}"
        )));
    }
    let _ = r.read_str()?;
    let _ = r.read_str()?;
    let _ = r.read_opt_u32()?;
    let _ = r.read_opt_u32()?;
    let _ = r.read_bool()?;
    let _ = r.read_slice(12 * 6 + 8 + 12 + 8)?;
    if r.read_u8()? != 0 {
        let _ = r.read_slice(20)?;
    }
    if version < OBCELL_INSTANCED_VERSION {
        let unique_batches = r.read_u32()? as usize;
        return Ok(SceneInstanceInspection {
            version,
            unique_batches,
            instances: Vec::new(),
            unique_mesh_ids: 0,
        });
    }
    let unique = read_mesh_batches_quantized(&mut r)?;
    let instances = read_static_instances(&mut r)?;
    let mut uniq_ids: HashSet<u32> = HashSet::with_capacity(instances.len() / 2 + 1);
    for inst in &instances {
        uniq_ids.insert(inst.mesh_id);
    }
    Ok(SceneInstanceInspection {
        version,
        unique_batches: unique.len(),
        instances,
        unique_mesh_ids: uniq_ids.len(),
    })
}

fn read_static_instances(r: &mut BinReader<'_>) -> Result<Vec<StaticMeshInstance>> {
    let len = r.read_u32()? as usize;
    let byte_len = len
        .checked_mul(INSTANCE_RECORD_BYTES)
        .ok_or_else(|| FormatError::InvalidData("static instance count overflow".into()))?;
    let bytes = r.read_slice(byte_len)?;
    let mut out = Vec::with_capacity(len);
    for ch in bytes.chunks_exact(INSTANCE_RECORD_BYTES) {
        let f = |off: usize| f32::from_le_bytes([ch[off], ch[off + 1], ch[off + 2], ch[off + 3]]);
        let mesh_id = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
        let refr_form_id = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        let pos = [f(8), f(12), f(16)];
        let rot = [f(20), f(24), f(28)];
        let scale = f(32);
        let flags = ch[36];
        out.push(StaticMeshInstance {
            mesh_id,
            refr_form_id,
            pos,
            rot,
            scale,
            collidable: (flags & 0x01) != 0,
            lod_tier: (flags >> 1) & 0x03,
            initially_disabled: (flags & 0x08) != 0,
        });
    }
    Ok(out)
}

fn read_actor(r: &mut BinReader<'_>, is_v17: bool) -> Result<ActorInstance> {
    let form_id = r.read_u32()?;
    let base_id = r.read_u32()?;
    let race_id = r.read_opt_u32()?;
    let name = r.read_str()?;
    let edid = r.read_str()?;
    let is_creature = r.read_bool()?;
    let is_female = r.read_bool()?;
    let services = r.read_u32()?;
    let max_hp = r.read_f32()?;
    let attack_damage = r.read_f32()?;
    let dt = r.read_f32()?;
    // Retired Pack <= v31 glue slots (`hostile_by_default`, `FactionGroup`, `ActorRaidRole`).
    let _legacy_hostile = r.read_bool()?;
    let _legacy_faction = r.read_u8()?;
    let has_ranged_weapon = r.read_bool()?;
    let _legacy_raid_role = r.read_u8()?;
    let loot_len = r.read_u32()? as usize;
    let mut loot_items = Vec::with_capacity(loot_len);
    for _ in 0..loot_len {
        loot_items.push((r.read_u32()?, r.read_u32()?));
    }
    let transform = r.read_transform()?;
    let local_aabb = r.read_aabb()?;
    let local_height = r.read_f32()?;
    let aabb = r.read_aabb()?;
    let triangle_count = r.read_u32()? as usize;
    let phase = r.read_f32()?;
    let (abatches, skin_rig) = if is_v17 {
        (read_mesh_batches_quantized(r)?, read_opt_skin_rig_v17(r)?)
    } else {
        (read_mesh_batches(r)?, read_opt_skin_rig(r)?)
    };
    Ok(ActorInstance {
        form_id,
        base_id,
        race_id,
        name,
        edid,
        is_creature,
        is_female,
        services,
        max_hp,
        attack_damage,
        dt,
        has_ranged_weapon,
        equipped_weapon_id: None,
        initially_dead: false,
        loot_items,
        transform,
        local_aabb,
        local_height,
        aabb,
        triangle_count,
        phase,
        batches: abatches,
        skin_rig,
    })
}

// Actor metadata lives after the collider in v23+. Share the exact same decoder up
// to that point, but never pull in static assets or bake collision for a lookup.
enum CellRead {
    Scene,
    Actors,
    Chunk((i32, i32)),
}

enum DecodedCell {
    Full(Box<Scene>),
    Actors(Vec<ActorInstance>),
    Chunk(Box<CellChunk>),
}

/// A streamer rebuilds the collision grid once for the whole active window.
/// Keep the chunk decoder private so a caller expecting a playable scene can
/// never receive one without its spatial index.
pub(crate) fn decode_chunk(
    bytes: &[u8],
    statics: Option<&StaticMeshPack>,
    is_enabled: &dyn Fn(u32) -> bool,
    grid: (i32, i32),
) -> Result<CellChunk> {
    let raw = inflate_obc9_if_needed(bytes)?;
    match decode_cell(&raw, statics, Some(is_enabled), CellRead::Chunk(grid))? {
        DecodedCell::Chunk(chunk) => Ok(*chunk),
        _ => unreachable!("streaming chunk requested"),
    }
}

fn decode_scene_raw(
    bytes: &[u8],
    statics: Option<&StaticMeshPack>,
    is_enabled: Option<&dyn Fn(u32) -> bool>,
) -> Result<Scene> {
    match decode_cell(bytes, statics, is_enabled, CellRead::Scene)? {
        DecodedCell::Full(scene) => Ok(*scene),
        _ => unreachable!("full scene requested"),
    }
}

/// Exact reference and base-template lookup share the same bounded file access.
/// A legacy OBC9 stream without a seek directory needs one sequential inflate.
pub(crate) fn read_cell_actor(path: &Path, id: u32, by_base: bool) -> Result<Option<ActorInstance>> {
    let key = if by_base { actor_index::Key::Base(id) } else { actor_index::Key::Reference(id) };
    let mut file = fs::File::open(path)?;
    if let Some(actor) = actor_index::lookup(&mut file, key) {
        return Ok(Some(actor));
    }
    file.rewind()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(decode_scene_actors(&bytes)?.into_iter().find(|a| key.matches(a.form_id, a.base_id)))
}

pub(crate) fn decode_scene_actors(bytes: &[u8]) -> Result<Vec<ActorInstance>> {
    let raw = inflate_obc9_if_needed(bytes)?;
    match decode_cell(&raw, None, None, CellRead::Actors)? {
        DecodedCell::Actors(actors) => Ok(actors),
        _ => unreachable!("only actors requested"),
    }
}

fn decode_cell(
    bytes: &[u8],
    statics: Option<&StaticMeshPack>,
    is_enabled: Option<&dyn Fn(u32) -> bool>,
    mode: CellRead,
) -> Result<DecodedCell> {
    let only_actors = matches!(mode, CellRead::Actors);
    let mut r = BinReader::new(bytes);
    let magic = r.read_array::<8>()?;
    if &magic != OBCELL_MAGIC {
        return Err(FormatError::InvalidData("bad .obcell magic".into()));
    }
    let version = r.read_u32()?;
    if !is_supported_pack_schema_version(version) {
        return Err(FormatError::Unsupported(format!(
            "unsupported .obcell schema version {version}"
        )));
    }
    let is_v17 = version >= OBCELL_INSTANCED_VERSION;

    let name = r.read_str()?;
    let display_name = r.read_str()?;
    let cell_form_id = r.read_opt_u32()?;
    let cell_owner_id = r.read_opt_u32()?;
    let is_interior = r.read_bool()?;
    let sun_dir = r.read_vec3()?;
    let sun_color = r.read_f32x3()?;
    let ambient_color = r.read_f32x3()?;
    let sky_color = r.read_f32x3()?;
    let ground_color = r.read_f32x3()?;
    let fog_color = r.read_f32x3()?;
    let fog_near = r.read_f32()?;
    let fog_far = r.read_f32()?;

    let default_camera = CameraSpawn {
        pos: r.read_vec3()?,
        yaw_deg: r.read_f32()?,
        pitch_deg: r.read_f32()?,
    };

    let mut water = if r.read_u8()? != 0 {
        Some(WaterPlane {
            height: r.read_f32()?,
            min_x: r.read_f32()?,
            max_x: r.read_f32()?,
            min_y: r.read_f32()?,
            max_y: r.read_f32()?,
            water_id: None,
        })
    } else {
        None
    };

    let (unique_batches, static_instances) = if is_v17 {
        let ub = read_mesh_batches_quantized(&mut r)?;
        let inst = read_static_instances(&mut r)?;
        (ub, inst)
    } else {
        (read_mesh_batches(&mut r)?, Vec::new())
    };

    let pl_len = r.read_u32()? as usize;
    let mut point_lights = Vec::with_capacity(pl_len);
    for _ in 0..pl_len {
        let pos = r.read_vec3()?;
        let color = r.read_f32x3()?;
        let radius = r.read_f32()?;
        let intensity = r.read_f32()?;
        let flicker = r.read_bool()?;
        let phase = r.read_f32()?;
        let falloff = if version >= 27 { r.read_f32()? } else { 1.0 };
        let flags = if version >= 31 {
            r.read_u32()?
        } else if flicker {
            LIGH_FLAG_FLICKER
        } else {
            0
        };
        point_lights.push(PointLight {
            pos,
            color,
            radius,
            intensity,
            flicker,
            phase,
            falloff,
            flags,
        });
    }

    let door_len = r.read_u32()? as usize;
    let mut doors = Vec::with_capacity(door_len);
    for _ in 0..door_len {
        let form_id = r.read_u32()?;
        let name = r.read_str()?;
        let pos = r.read_vec3()?;
        let aabb = r.read_aabb()?;
        let dest_door_ref_id = r.read_u32()?;
        let dest_pos = r.read_vec3()?;
        let dest_rot = r.read_f32x3()?;
        let dest_target = match r.read_u8()? {
            0 => None,
            1 => Some(DoorCellTarget::Interior { edid: r.read_str()? }),
            2 => Some(DoorCellTarget::Exterior {
                world_edid: r.read_str()?,
                gx: r.read_i32()?,
                gy: r.read_i32()?,
            }),
            tag => {
                return Err(FormatError::InvalidData(format!(
                    "invalid DoorCellTarget tag {tag}"
                )));
            }
        };
        let dest_cell_name = r.read_str()?;
        let open_sound_path = r.read_opt_str()?;
        let lock = read_opt_lock(&mut r)?;
        let owner_id = r.read_opt_u32()?;
        doors.push(DoorInstance {
            form_id,
            name,
            pos,
            aabb,
            dest_door_ref_id,
            dest_pos,
            dest_rot,
            dest_target,
            dest_cell_name,
            open_sound_path,
            lock,
            owner_id,
        });
    }

    let actor_len = r.read_u32()? as usize;
    let mut actors = Vec::with_capacity(actor_len);
    for _ in 0..actor_len {
        actors.push(read_actor(&mut r, is_v17)?);
    }

    if only_actors && (version < 23 || actors.is_empty()) {
        return Ok(DecodedCell::Actors(actors));
    }
    let item_len = r.read_u32()? as usize;
    let mut world_items = Vec::with_capacity(item_len);
    for _ in 0..item_len {
        let form_id = r.read_u32()?;
        let base_id = r.read_u32()?;
        let name = r.read_str()?;
        let pos = r.read_vec3()?;
        let aabb = r.read_aabb()?;
        let owner_id = r.read_opt_u32()?;
        let ibatches = if is_v17 {
            if r.read_u8()? != 0 {
                let mesh_id = r.read_u32()?;
                let rot = r.read_f32x3()?;
                let scale = r.read_f32()?;
                let max_draw_dist = r.read_f32()?;
                if only_actors {
                    // The item has no inline geometry. Its mesh is unrelated to the actor.
                    continue;
                }
                let sp = statics.ok_or_else(|| {
                    FormatError::InvalidData(
                        ".obcell v17 world item references statics.obstm, which is not loaded".into(),
                    )
                })?;
                let local = sp.get(mesh_id)?;
                let xf = refr_transform(pos.to_array(), rot, scale);
                let mut out = Vec::with_capacity(local.batches.len());
                for sb in &local.batches {
                    let mut verts = Vec::with_capacity(sb.vertices.len());
                    let mut sub_aabb = Aabb::EMPTY;
                    for v in &sb.vertices {
                        let wp = xf.transform_point(Vec3::from_array(v.pos));
                        let wn = xf.transform_normal(Vec3::from_array(v.normal));
                        sub_aabb.expand(wp);
                        verts.push(Vertex {
                            pos: wp.to_array(),
                            normal: wn.to_array(),
                            uv: v.uv,
                            color: v.color,
                        });
                    }
                    out.push(MeshBatch {
                        vertices: verts,
                        indices: sb.indices.clone(),
                        texture_path: sb.texture_path.clone(),
                        alpha_mode: sb.alpha_mode,
                        double_sided: sb.double_sided,
                        unlit: sb.unlit,
                        layer: 0,
                        aabb: sub_aabb,
                        max_draw_dist,
                        material: sb.material.clone(),
                    });
                }
                out
            } else {
                read_mesh_batches_quantized(&mut r)?
            }
        } else {
            read_mesh_batches(&mut r)?
        };
        world_items.push(WorldItemInstance {
            form_id,
            base_id,
            name,
            pos,
            aabb,
            batches: ibatches,
            owner_id,
        });
    }

    let cont_len = r.read_u32()? as usize;
    let mut containers = Vec::with_capacity(cont_len);
    for _ in 0..cont_len {
        let form_id = r.read_u32()?;
        let base_id = r.read_u32()?;
        let name = r.read_str()?;
        let pos = r.read_vec3()?;
        let aabb = r.read_aabb()?;
        let open_sound_path = r.read_opt_str()?;
        let ilen = r.read_u32()? as usize;
        let mut initial_items = Vec::with_capacity(ilen);
        for _ in 0..ilen {
            initial_items.push((r.read_u32()?, r.read_u32()?));
        }
        let lock = read_opt_lock(&mut r)?;
        let owner_id = r.read_opt_u32()?;
        containers.push(ContainerInstance {
            form_id,
            base_id,
            name,
            pos,
            aabb,
            open_sound_path,
            initial_items,
            lock,
            owner_id,
        });
    }

    let act_len = r.read_u32()? as usize;
    let mut activators = Vec::with_capacity(act_len);
    for _ in 0..act_len {
        let form_id = r.read_u32()?;
        let base_id = r.read_u32()?;
        let edid = r.read_str()?;
        let name = r.read_str()?;
        let pos = r.read_vec3()?;
        let aabb = r.read_aabb()?;
        let is_radio = r.read_bool()?;
        let radio_starts_on = r.read_bool()?;
        activators.push(ActivatorInstance {
            form_id,
            base_id,
            edid,
            name,
            pos,
            aabb,
            is_radio,
            radio_starts_on,
        });
    }

    let term_len = r.read_u32()? as usize;
    let mut terminals = Vec::with_capacity(term_len);
    for _ in 0..term_len {
        terminals.push(TerminalInstance {
            form_id: r.read_u32()?,
            base_id: r.read_u32()?,
            edid: r.read_str()?,
            name: r.read_str()?,
            pos: r.read_vec3()?,
            aabb: r.read_aabb()?,
            difficulty: r.read_u8()?,
            unlocked_by_default: r.read_bool()?,
            linked_ref_id: r.read_opt_u32()?,
        });
    }

    let furn_len = r.read_u32()? as usize;
    let mut furniture = Vec::with_capacity(furn_len);
    for _ in 0..furn_len {
        furniture.push(FurnitureInstance {
            form_id: r.read_u32()?,
            base_id: r.read_u32()?,
            edid: r.read_str()?,
            name: r.read_str()?,
            kind: FurnitureKind::from_u8(r.read_u8()?),
            pos: r.read_vec3()?,
            rot_z: r.read_f32()?,
            aabb: r.read_aabb()?,
            owner_id: r.read_opt_u32()?,
            markers: Vec::new(),
        });
    }

    let tb_len = r.read_u32()? as usize;
    let mut target_bottles = Vec::with_capacity(tb_len);
    for _ in 0..tb_len {
        target_bottles.push(TargetBottleInstance {
            form_id: r.read_u32()?,
            base_id: if version >= 33 { r.read_u32()? } else { 0 },
            name: r.read_str()?,
            pos: r.read_vec3()?,
            aabb: r.read_aabb()?,
            batches: if is_v17 {
                read_mesh_batches_quantized(&mut r)?
            } else {
                read_mesh_batches(&mut r)?
            },
        });
    }

    let nav_len = r.read_u32()? as usize;
    let mut navmeshes = Vec::with_capacity(nav_len);
    for _ in 0..nav_len {
        let form_id = r.read_u32()?;
        let nav_version = r.read_u32()?;
        let cell_id = r.read_u32()?;
        let vn = r.read_u32()? as usize;
        let mut vertices = Vec::with_capacity(vn);
        for _ in 0..vn {
            vertices.push(r.read_f32x3()?);
        }
        let tn = r.read_u32()? as usize;
        let mut triangles = Vec::with_capacity(tn);
        for _ in 0..tn {
            triangles.push(NavMeshTriangle {
                verts: [r.read_u16()?, r.read_u16()?, r.read_u16()?],
                neighbors: [r.read_u16()?, r.read_u16()?, r.read_u16()?],
                flags: r.read_u32()?,
            });
        }
        let en = r.read_u32()? as usize;
        let mut external_conns = Vec::with_capacity(en);
        for _ in 0..en {
            external_conns.push(NavMeshExtConn {
                flags: r.read_u32()?,
                target_navm_id: r.read_u32()?,
                target_tri: r.read_u16()?,
            });
        }
        let door_portals = if version >= 21 {
            let dn = r.read_u32()? as usize;
            let mut dps = Vec::with_capacity(dn);
            for _ in 0..dn {
                dps.push(NavMeshDoorPortal {
                    door_ref_id: r.read_u32()?,
                    tri_idx: r.read_u16()?,
                });
            }
            dps
        } else {
            Vec::new()
        };
        navmeshes.push(NavMeshRecord {
            form_id,
            version: nav_version,
            cell_id,
            vertices,
            triangles,
            external_conns,
            door_portals,
        });
    }

    let mk_len = r.read_u32()? as usize;
    let mut markers = Vec::with_capacity(mk_len);
    for _ in 0..mk_len {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let pos = r.read_vec3()?;
        let rot_z = r.read_f32()?;
        let is_furniture = r.read_bool()?;
        let furniture_kind = FurnitureKind::from_u8(r.read_u8()?);
        let linked_ref_id = r.read_opt_u32()?;
        let patrol_idle_secs = if r.read_u8()? != 0 {
            Some(r.read_f32()?)
        } else {
            None
        };
        let is_patrol_point = r.read_bool()?;
        markers.push(SceneMarker {
            form_id,
            edid,
            pos,
            rot_z,
            is_furniture,
            furniture_kind,
            linked_ref_id,
            patrol_idle_secs,
            is_patrol_point,
        });
    }

    let tv_len = r.read_u32()? as usize;
    let mut triggers = Vec::with_capacity(tv_len);
    for _ in 0..tv_len {
        let form_id = r.read_u32()?;
        let base_id = r.read_u32()?;
        let edid = r.read_str()?;
        let base_edid = r.read_str()?;
        let script_id = r.read_u32()?;
        let pos = r.read_vec3()?;
        let rot = r.read_f32x3()?;
        let half_extents = r.read_f32x3()?;
        let prim_type = r.read_u32()?;
        triggers.push(TriggerVolume {
            form_id,
            base_id,
            edid,
            base_edid,
            script_id,
            pos,
            rot,
            half_extents,
            prim_type,
        });
    }

    let fp_len = r.read_u32()? as usize;
    let mut building_footprints = Vec::with_capacity(fp_len);
    for _ in 0..fp_len {
        building_footprints.push([r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?]);
    }

    let collider_v17_raw = if is_v17 {
        Some(read_collider_v17(&mut r)?)
    } else {
        None
    };
    let legacy_collider = if !is_v17 {
        Some(read_collider(&mut r)?)
    } else {
        None
    };
    let mut stats = read_stats(&mut r)?;
    let extra_water_planes = if version >= 21 && r.remaining() >= 5 {
        let primary_water_id = r.read_opt_u32()?;
        if let Some(wp) = water.as_mut() {
            wp.water_id = primary_water_id;
        }
        let ew_len = r.read_u32()? as usize;
        let mut ews = Vec::with_capacity(ew_len);
        for _ in 0..ew_len {
            ews.push(WaterPlane {
                height: r.read_f32()?,
                min_x: r.read_f32()?,
                max_x: r.read_f32()?,
                min_y: r.read_f32()?,
                max_y: r.read_f32()?,
                water_id: r.read_opt_u32()?,
            });
        }
        ews
    } else {
        Vec::new()
    };
    let mut swing_doors = if version >= 22 && r.remaining() >= 4 {
        let sd_len = r.read_u32()? as usize;
        let mut sds = Vec::with_capacity(sd_len.min(4096));
        for _ in 0..sd_len {
            let refr_form_id = r.read_u32()?;
            let base_id = r.read_u32()?;
            let name = r.read_str()?;
            let pos = r.read_vec3()?;
            let rot_z = r.read_f32()?;
            let aabb = r.read_aabb()?;
            let open_sound_path = r.read_opt_str()?;
            let close_sound_path = r.read_opt_str()?;
            let lock = read_opt_lock(&mut r)?;
            let owner_id = r.read_opt_u32()?;
            sds.push(SwingDoorInstance {
                refr_form_id,
                base_id,
                name,
                pos,
                rot: [0.0, 0.0, rot_z],
                rot_z,
                scale: 1.0,
                open_duration: 0.85,
                aabb,
                open_sound_path,
                close_sound_path,
                lock,
                owner_id,
                is_open: false,
                open_progress: 0.0,
                parts: Vec::new(),
            });
        }
        sds
    } else {
        Vec::new()
    };
    if version >= 23 && r.remaining() >= 4 {
        let an = r.read_u32()? as usize;
        for i in 0..an {
            let dead = r.read_u8()? != 0;
            let wid = r.read_opt_u32()?;
            if let Some(a) = actors.get_mut(i) {
                a.initially_dead = dead;
                a.equipped_weapon_id = wid;
            }
        }
        if only_actors {
            return Ok(DecodedCell::Actors(actors));
        }
        if r.remaining() >= 4 {
            let fn_cnt = r.read_u32()? as usize;
            for i in 0..fn_cnt {
                let mn = r.read_u16()? as usize;
                let mut mlist = Vec::with_capacity(mn.min(64));
                for _ in 0..mn {
                    mlist.push(NifFurnitureMarker {
                        offset: r.read_vec3()?,
                        orientation_rad: r.read_f32()?,
                        pos_ref_1: r.read_u8()?,
                        pos_ref_2: r.read_u8()?,
                    });
                }
                if let Some(f) = furniture.get_mut(i) {
                    f.markers = mlist;
                }
            }
        }
    }
    let mut sound_emitters = Vec::new();
    if version >= 24 && r.remaining() >= 4 {
        let en = r.read_u32()? as usize;
        sound_emitters.reserve(en.min(4096));
        for _ in 0..en {
            let refr_form_id = r.read_u32()?;
            let sound_id = r.read_u32()?;
            let pos = r.read_f32x3()?;
            let has_rad = r.read_bool()?;
            let radius_override = if has_rad { Some(r.read_f32()?) } else { None };
            sound_emitters.push(SceneSoundEmitter {
                refr_form_id,
                sound_id,
                pos,
                radius_override,
            });
        }
    }
    if version >= 26 && r.remaining() >= 4 {
        let sd_cnt = r.read_u32()? as usize;
        for i in 0..sd_cnt {
            let rot = r.read_f32x3()?;
            let scale = r.read_f32()?;
            let open_duration = r.read_f32()?;
            let pcnt = r.read_u16()? as usize;
            let mut parts = Vec::with_capacity(pcnt.min(32));
            for _ in 0..pcnt {
                let parent_xform = r.read_transform()?;
                let closed_local = r.read_transform()?;
                let open_local = r.read_transform()?;
                let p_batches = read_mesh_batches(&mut r)?;
                parts.push(SwingDoorPart {
                    parent_xform,
                    closed_local,
                    open_local,
                    batches: p_batches,
                });
            }
            if let Some(sd) = swing_doors.get_mut(i) {
                sd.rot = rot;
                sd.scale = if scale.is_finite() && scale > 0.01 {
                    scale
                } else {
                    1.0
                };
                sd.open_duration = if open_duration.is_finite() && open_duration > 0.05 {
                    open_duration.clamp(0.25, 4.0)
                } else {
                    0.85
                };
                sd.parts = parts;
            }
        }
    }
    let mut particle_emitters = Vec::new();
    let mut grass_patches = Vec::new();
    if version >= 28 && r.remaining() >= 4 {
        let pn = r.read_u32()? as usize;
        particle_emitters.reserve(pn.min(2048));
        for _ in 0..pn {
            let world_pos = r.read_f32x3()?;
            let sound_id = r.read_opt_u32()?;
            let name = r.read_str()?;
            let offset = r.read_vec3()?;
            let shape_kind = r.read_u8()?;
            let shape = match shape_kind {
                0 => ParticleEmitterShape::Box {
                    width: r.read_f32()?,
                    height: r.read_f32()?,
                    depth: r.read_f32()?,
                },
                1 => ParticleEmitterShape::Cylinder {
                    radius: r.read_f32()?,
                    height: r.read_f32()?,
                },
                _ => ParticleEmitterShape::Sphere {
                    radius: r.read_f32()?,
                },
            };
            let birth_rate = r.read_f32()?;
            let speed = r.read_f32()?;
            let speed_variation = r.read_f32()?;
            let declination = r.read_f32()?;
            let declination_variation = r.read_f32()?;
            let planar_angle = r.read_f32()?;
            let planar_angle_variation = r.read_f32()?;
            let initial_radius = r.read_f32()?;
            let radius_variation = r.read_f32()?;
            let life_span = r.read_f32()?;
            let life_span_variation = r.read_f32()?;
            let grow_time = r.read_f32()?;
            let fade_time = r.read_f32()?;
            let gravity = r.read_vec3()?;
            let color_start = [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?];
            let color_mid = [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?];
            let color_end = [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?];
            let color_mid_t = r.read_f32()?;
            let max_particles = r.read_u16()?;
            let texture_path = r.read_opt_str()?;
            let additive = r.read_bool()?;
            particle_emitters.push(SceneParticleEmitter {
                world_pos,
                sound_id,
                emitter: NifParticleEmitter {
                    name,
                    offset,
                    shape,
                    birth_rate,
                    speed,
                    speed_variation,
                    declination,
                    declination_variation,
                    planar_angle,
                    planar_angle_variation,
                    initial_radius,
                    radius_variation,
                    life_span,
                    life_span_variation,
                    grow_time,
                    fade_time,
                    gravity,
                    color_start,
                    color_mid,
                    color_end,
                    color_mid_t,
                    max_particles,
                    texture_path,
                    additive,
                },
            });
        }
        if r.remaining() >= 4 {
            let gn = r.read_u32()? as usize;
            grass_patches.reserve(gn.min(256));
            for _ in 0..gn {
                let grass_id = r.read_u32()?;
                let model_path = r.read_str()?;
                let wave_period = r.read_f32()?;
                let color_range = r.read_f32()?;
                let batches = read_mesh_batches(&mut r)?;
                let in_cnt = r.read_u32()? as usize;
                let mut instances = Vec::with_capacity(in_cnt.min(65536));
                for _ in 0..in_cnt {
                    let pos_scale = [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?];
                    let yaw_tint_phase = r.read_array::<4>()?;
                    instances.push(GrassInstance {
                        pos_scale,
                        yaw_tint_phase,
                    });
                }
                grass_patches.push(GrassPatch {
                    grass_id,
                    model_path,
                    wave_period,
                    color_range,
                    batches,
                    instances,
                });
            }
        }
    }
    let mut encounter_zone_id = None;
    let mut acoustic_space_id = None;
    let mut placed_explosives = Vec::new();
    if version >= 29 && r.remaining() >= 2 {
        encounter_zone_id = r.read_opt_u32()?;
        acoustic_space_id = r.read_opt_u32()?;
        if r.remaining() >= 4 {
            let pen = r.read_u32()? as usize;
            placed_explosives.reserve(pen.min(1024));
            for _ in 0..pen {
                let pos = r.read_vec3()?;
                let owner_ref_id = r.read_u32()?;
                let weapon_id = r.read_opt_u32()?;
                let expl_id = r.read_opt_u32()?;
                let radius = r.read_f32()?;
                let base_damage = r.read_f32()?;
                let fuse_remaining = r.read_opt_f32()?;
                let attached_actor_ref_id = r.read_opt_u32()?;
                let ref_form_id = r.read_opt_u32()?;
                let proximity_radius = r.read_f32()?;
                let arm_delay_secs = r.read_f32()?;
                let armed = r.read_bool()?;
                placed_explosives.push(PlacedExplosive {
                    pos,
                    owner_ref_id,
                    weapon_id,
                    expl_id,
                    radius,
                    base_damage,
                    fuse_remaining,
                    attached_actor_ref_id,
                    ref_form_id,
                    proximity_radius,
                    arm_delay_secs,
                    armed,
                });
            }
        }
    }

    if only_actors {
        // Transitional v23 files may not contain the optional metadata tail.
        return Ok(DecodedCell::Actors(actors));
    }
    let mut chunk_collision = None;
    let (batches, collider) = if let Some((terrain, mut collider_tris)) = collider_v17_raw {
        let batches = if static_instances.is_empty() {
            unique_batches
        } else {
            let sp = statics.ok_or_else(|| {
                FormatError::InvalidData(
                    ".obcell v17 contains static mesh instances but statics.obstm is absent".into(),
                )
            })?;
            // A scripted, initially hidden ACTI and its linked placement must
            // remain independently drawable when GameMode changes visibility.
            let mut script_refs: HashSet<u32> = activators.iter().filter_map(|a| {
                static_instances.iter().any(|i| i.initially_disabled && i.refr_form_id == a.form_id)
                    .then_some(a.form_id)
            }).collect();
            for a in &activators {
                if script_refs.contains(&a.form_id) {
                    if let Some(link) = markers.iter().find(|m| m.form_id == a.form_id).and_then(|m| m.linked_ref_id) {
                        script_refs.insert(link);
                    }
                }
            }
            let inst_active = |inst: &StaticMeshInstance| -> bool {
                if let Some(pred) = is_enabled {
                    inst.refr_form_id == 0 || pred(inst.refr_form_id)
                } else {
                    !inst.initially_disabled
                }
            };
            let est_col_tris: usize = static_instances
                .iter()
                .filter(|inst| inst.collidable && inst_active(inst))
                .filter_map(|inst| sp.meta(inst.mesh_id).map(|m| m.opaque_triangle_count as usize))
                .sum();
            collider_tris.reserve(est_col_tris);

            let mut swing_door_by_ref: HashMap<u32, usize> =
                HashMap::with_capacity(swing_doors.len());
            for (idx, sd) in swing_doors.iter().enumerate() {
                if sd.refr_form_id != 0 {
                    swing_door_by_ref.insert(sd.refr_form_id, idx);
                }
            }

            let mut batch_map: HashMap<RebatchKey, MeshBatch> =
                HashMap::with_capacity(unique_batches.len() + 64);
            for mut b in unique_batches {
                if b.indices.is_empty() || b.vertices.is_empty() {
                    continue;
                }
                let is_prop_tier = !is_interior && b.max_draw_dist > 0.0;
                if is_prop_tier {
                    b.max_draw_dist = UNIFIED_PROP_DRAW_DIST;
                }
                let (bx, by) = compute_rebatch_bucket(
                    b.aabb.center(),
                    is_interior,
                    is_prop_tier,
                    b.alpha_mode,
                    b.layer,
                );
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
                match batch_map.get_mut(&key) {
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
                        batch_map.insert(key, b);
                    }
                }
            }

            for inst in &static_instances {
                let visibility_ref = if inst.initially_disabled && script_refs.contains(&inst.refr_form_id) {
                    inst.refr_form_id
                } else { 0 };
                if visibility_ref == 0 && !inst_active(inst) {
                    continue;
                }
                let mesh = sp.get(inst.mesh_id)?;
                let xf = refr_transform(inst.pos, inst.rot, inst.scale);
                let use_bhk_collider = inst.collidable && mesh.has_bhk;
                let use_visual_collider = inst.collidable && !mesh.has_bhk;
                if use_bhk_collider {
                    for ct in &mesh.collision_tris {
                        let v0 = xf.transform_point(ct.verts[0]);
                        let v1 = xf.transform_point(ct.verts[1]);
                        let v2 = xf.transform_point(ct.verts[2]);
                        let cross = v1.sub(v0).cross(v2.sub(v0));
                        let area2 = cross.length();
                        if area2.is_finite() && area2 >= 1e-2 {
                            collider_tris.push(ColliderTri {
                                v0,
                                v1,
                                v2,
                                normal: cross.scale(1.0 / area2),
                                min_x: v0.x.min(v1.x).min(v2.x),
                                max_x: v0.x.max(v1.x).max(v2.x),
                                min_y: v0.y.min(v1.y).min(v2.y),
                                max_y: v0.y.max(v1.y).max(v2.y),
                                min_z: v0.z.min(v1.z).min(v2.z),
                                max_z: v0.z.max(v1.z).max(v2.z),
                                havok_material: ct.material,
                                refr_form_id: inst.refr_form_id,
                            });
                        }
                    }
                }

                // Exclude swinging door instances from static batch_map (both v26 where animated
                // parts live in `swing_doors[i].parts`, and legacy v22..v25 where we synthesize
                // an edge-hinged SwingDoorPart directly from `statics.obstm`).
                if let Some(&sd_idx) = swing_door_by_ref.get(&inst.refr_form_id) {
                    if use_visual_collider {
                        for sb in &mesh.batches {
                            if !matches!(sb.alpha_mode, AlphaMode::Opaque) {
                                continue;
                            }
                            for tri in sb.indices.chunks_exact(3) {
                                let i0 = tri[0] as usize;
                                let i1 = tri[1] as usize;
                                let i2 = tri[2] as usize;
                                if i0 < sb.vertices.len()
                                    && i1 < sb.vertices.len()
                                    && i2 < sb.vertices.len()
                                {
                                    let v0 = xf.transform_point(Vec3::from_array(sb.vertices[i0].pos));
                                    let v1 = xf.transform_point(Vec3::from_array(sb.vertices[i1].pos));
                                    let v2 = xf.transform_point(Vec3::from_array(sb.vertices[i2].pos));
                                    let cross = v1.sub(v0).cross(v2.sub(v0));
                                    let area2 = cross.length();
                                    if area2.is_finite() && area2 >= 1e-2 {
                                        collider_tris.push(ColliderTri {
                                            v0,
                                            v1,
                                            v2,
                                            normal: cross.scale(1.0 / area2),
                                            min_x: v0.x.min(v1.x).min(v2.x),
                                            max_x: v0.x.max(v1.x).max(v2.x),
                                            min_y: v0.y.min(v1.y).min(v2.y),
                                            max_y: v0.y.max(v1.y).max(v2.y),
                                            min_z: v0.z.min(v1.z).min(v2.z),
                                            max_z: v0.z.max(v1.z).max(v2.z),
                                            havok_material: 0,
                                            refr_form_id: inst.refr_form_id,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    if swing_doors[sd_idx].parts.is_empty() {
                        swing_doors[sd_idx].rot = inst.rot;
                        swing_doors[sd_idx].scale = if inst.scale.is_finite() && inst.scale > 0.01 {
                            inst.scale
                        } else {
                            1.0
                        };
                        let mut local_aabb = Aabb::EMPTY;
                        for sb in &mesh.batches {
                            for v in &sb.vertices {
                                local_aabb.expand(Vec3::from_array(v.pos));
                            }
                        }
                        if local_aabb.is_valid() {
                            let dx = local_aabb.max.x - local_aabb.min.x;
                            let dy = local_aabb.max.y - local_aabb.min.y;
                            let hinge = if dx >= dy {
                                Vec3::new(
                                    local_aabb.min.x,
                                    0.5 * (local_aabb.min.y + local_aabb.max.y),
                                    0.0,
                                )
                            } else {
                                Vec3::new(
                                    0.5 * (local_aabb.min.x + local_aabb.max.x),
                                    local_aabb.min.y,
                                    0.0,
                                )
                            };
                            let mut part_batches = Vec::with_capacity(mesh.batches.len());
                            for sb in &mesh.batches {
                                if sb.vertices.is_empty() || sb.indices.is_empty() {
                                    continue;
                                }
                                let mut pb = sb.clone();
                                pb.aabb = Aabb::EMPTY;
                                for v in &mut pb.vertices {
                                    let shifted = Vec3::from_array(v.pos).sub(hinge);
                                    pb.aabb.expand(shifted);
                                    v.pos = shifted.to_array();
                                }
                                part_batches.push(pb);
                            }
                            if !part_batches.is_empty() {
                                swing_doors[sd_idx].parts.push(SwingDoorPart {
                                    parent_xform: Transform::IDENTITY,
                                    closed_local: Transform {
                                        translation: hinge,
                                        rotation: Mat3::IDENTITY,
                                        scale: 1.0,
                                    },
                                    open_local: Transform {
                                        translation: hinge,
                                        rotation: Mat3::from_axis_angle(
                                            Vec3::Z,
                                            95.0_f32.to_radians(),
                                        ),
                                        scale: 1.0,
                                    },
                                    batches: part_batches,
                                });
                            }
                        }
                    }
                    continue;
                }

                let is_prop_tier = !is_interior && inst.lod_tier > 0;
                let max_draw_dist = if is_prop_tier {
                    UNIFIED_PROP_DRAW_DIST
                } else {
                    0.0
                };
                for sb in &mesh.batches {
                    if sb.vertices.is_empty() || sb.indices.is_empty() {
                        continue;
                    }
                    let (bx, by) = compute_rebatch_bucket(
                        Vec3::from_array(inst.pos),
                        is_interior,
                        is_prop_tier,
                        sb.alpha_mode,
                        sb.layer,
                    );
                    let mut material_key = sb.material.key();
                    material_key.visibility_ref = visibility_ref;
                    if visibility_ref == 0 { material_key.motion_node = None; }
                    if let Some(target) = &mut material_key.texture_target {
                        target.reference = inst.refr_form_id;
                    }
                    let key = RebatchKey {
                        bucket_x: bx,
                        bucket_y: by,
                        is_prop_tier,
                        texture: sb.texture_path.clone(),
                        alpha_mode: sb.alpha_mode,
                        double_sided: sb.double_sided,
                        unlit: sb.unlit,
                        layer: sb.layer,
                        material_key,
                    };
                    let dst = batch_map.entry(key).or_insert_with(|| MeshBatch {
                        vertices: Vec::with_capacity(sb.vertices.len()),
                        indices: Vec::with_capacity(sb.indices.len()),
                        texture_path: sb.texture_path.clone(),
                        alpha_mode: sb.alpha_mode,
                        double_sided: sb.double_sided,
                        unlit: sb.unlit,
                        layer: sb.layer,
                        aabb: Aabb::EMPTY,
                        max_draw_dist,
                        material: {
                            let mut material = sb.material.clone();
                            material.visibility_ref = visibility_ref;
                            if visibility_ref == 0 {
                                material.motion = None;
                            } else if let Some(binding) = &mut material.motion {
                                binding.placement = xf;
                            }
                            if let Some(target) = &mut material.texture_target {
                                target.reference = inst.refr_form_id;
                            }
                            material
                        },
                    });
                    let base = dst.vertices.len();
                    let base_u32 = base as u32;
                    dst.vertices.reserve(sb.vertices.len());
                    for v in &sb.vertices {
                        let wp = xf.transform_point(Vec3::from_array(v.pos));
                        let wn = xf.transform_normal(Vec3::from_array(v.normal));
                        dst.aabb.expand(wp);
                        dst.vertices.push(Vertex {
                            pos: wp.to_array(),
                            normal: wn.to_array(),
                            uv: v.uv,
                            color: v.color,
                        });
                    }
                    dst.indices.reserve(sb.indices.len());
                    for &idx in &sb.indices {
                        dst.indices.push(base_u32 + idx);
                    }
                    if use_visual_collider && matches!(sb.alpha_mode, AlphaMode::Opaque) {
                        for tri in sb.indices.chunks_exact(3) {
                            let i0 = base + tri[0] as usize;
                            let i1 = base + tri[1] as usize;
                            let i2 = base + tri[2] as usize;
                            if i0 < dst.vertices.len()
                                && i1 < dst.vertices.len()
                                && i2 < dst.vertices.len()
                            {
                                let v0 = Vec3::from_array(dst.vertices[i0].pos);
                                let v1 = Vec3::from_array(dst.vertices[i1].pos);
                                let v2 = Vec3::from_array(dst.vertices[i2].pos);
                                let cross = v1.sub(v0).cross(v2.sub(v0));
                                let area2 = cross.length();
                                if area2.is_finite() && area2 >= 1e-2 {
                                    collider_tris.push(ColliderTri {
                                        v0,
                                        v1,
                                        v2,
                                        normal: cross.scale(1.0 / area2),
                                        min_x: v0.x.min(v1.x).min(v2.x),
                                        max_x: v0.x.max(v1.x).max(v2.x),
                                        min_y: v0.y.min(v1.y).min(v2.y),
                                        max_y: v0.y.max(v1.y).max(v2.y),
                                        min_z: v0.z.min(v1.z).min(v2.z),
                                        max_z: v0.z.max(v1.z).max(v2.z),
                                        havok_material: 0,
                                        refr_form_id: inst.refr_form_id,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            let mut out: Vec<MeshBatch> = batch_map.into_values().collect();
            sort_rebatched(&mut out);
            out
        };
        if matches!(mode, CellRead::Chunk(_)) {
            chunk_collision = Some((terrain, collider_tris));
            (batches, SpatialCollider::default())
        } else {
            let mut collider = SpatialCollider::from_triangles_and_terrain(collider_tris, terrain);
            for batch in &batches {
                let id = batch.material.visibility_ref;
                if id != 0 && !is_enabled.is_some_and(|pred| pred(id)) {
                    collider.set_ref_disabled(id, true);
                }
            }
            (batches, collider)
        }
    } else {
        (unique_batches, legacy_collider.unwrap_or_default())
    };
    if is_v17 && !static_instances.is_empty() && matches!(mode, CellRead::Scene) {
        let mut unique_tex: HashSet<&str> = HashSet::new();
        let mut total_verts = 0usize;
        let mut total_tris = 0usize;
        let mut untextured = 0usize;
        for b in &batches {
            total_verts += b.vertices.len();
            total_tris += b.indices.len() / 3;
            match b.texture_path.as_deref() {
                Some(p) => {
                    unique_tex.insert(p);
                }
                None => untextured += 1,
            }
        }
        for a in &actors {
            total_tris += a.triangle_count;
            for b in &a.batches {
                total_verts += b.vertices.len();
                if let Some(p) = b.texture_path.as_deref() {
                    unique_tex.insert(p);
                }
            }
        }
        for it in &world_items {
            for b in &it.batches {
                total_verts += b.vertices.len();
                total_tris += b.indices.len() / 3;
                if let Some(p) = b.texture_path.as_deref() {
                    unique_tex.insert(p);
                }
            }
        }
        stats.draw_calls = batches.len()
            + actors.iter().map(|a| a.batches.len()).sum::<usize>()
            + world_items.iter().map(|i| i.batches.len()).sum::<usize>();
        stats.total_vertices = total_verts;
        stats.total_triangles = total_tris;
        stats.unique_textures = unique_tex.len();
        stats.untextured_batches = untextured;
        stats.collider_triangles = collider.triangle_count();
    }

    let mut scene = Scene {
        name,
        display_name,
        cell_form_id,
        cell_owner_id,
        encounter_zone_id,
        acoustic_space_id,
        is_interior,
        sun_dir,
        sun_color,
        ambient_color,
        sky_color,
        ground_color,
        fog_color,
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
        target_bottles,
        navmeshes,
        markers,
        triggers,
        sound_emitters,
        grass_patches,
        particle_emitters,
        placed_explosives,
        building_footprints,
        water,
        extra_water_planes,
        collider,
        default_camera,
        stats,
    };
    if let CellRead::Chunk(grid) = mode {
        let chunk = match chunk_collision {
            Some((terrain, tris)) => {
                let mut chunk = CellChunk::from_tile_parts(grid, scene, &terrain, &tris);
                if let Some(pred) = is_enabled {
                    chunk.capture_script_visibility(pred);
                }
                chunk
            }
            None => CellChunk::from_tile_scene(grid, scene),
        };
        return Ok(DecodedCell::Chunk(Box::new(chunk)));
    }
    scene.validate_interior_water();
    Ok(DecodedCell::Full(Box::new(scene)))
}

pub fn read_scene_file<P: AsRef<Path>>(path: P) -> Result<Scene> {
    let bytes = fs::read(path.as_ref())?;
    decode_scene(&bytes)
}

pub fn read_scene_file_with_statics<P: AsRef<Path>>(
    path: P,
    statics: Option<&StaticMeshPack>,
) -> Result<Scene> {
    let bytes = fs::read(path.as_ref())?;
    decode_scene_with_statics(&bytes, statics)
}

/// Read an `.obcell` file and filter v17+ `StaticMeshInstance` entries using `is_enabled`.
pub fn read_scene_file_with_statics_filtered<P: AsRef<Path>, F: Fn(u32) -> bool>(
    path: P,
    statics: Option<&StaticMeshPack>,
    is_enabled: F,
) -> Result<Scene> {
    let bytes = fs::read(path.as_ref())?;
    decode_scene_with_statics_filtered(&bytes, statics, is_enabled)
}

fn write_opt_lock(w: &mut BinWriter, lock: Option<LockData>) {
    match lock {
        Some(l) => {
            w.write_u8(1);
            w.write_u8(l.level);
            w.write_opt_u32(l.key_form_id);
            w.write_u8(l.flags);
        }
        None => w.write_u8(0),
    }
}

fn read_opt_lock(r: &mut BinReader<'_>) -> Result<Option<LockData>> {
    if r.read_u8()? == 0 {
        return Ok(None);
    }
    Ok(Some(LockData {
        level: r.read_u8()?,
        key_form_id: r.read_opt_u32()?,
        flags: r.read_u8()?,
    }))
}

#[cfg(test)]
fn write_opt_skin_rig(w: &mut BinWriter, rig: Option<&ActorSkinRig>) {
    let Some(rig) = rig else {
        w.write_u8(0);
        return;
    };
    w.write_u8(1);
    w.write_str(&rig.skeleton_path);
    w.write_opt_u32(rig.skeleton.root_idx.map(|i| i as u32));
    w.write_u32(rig.skeleton.nodes.len() as u32);
    for node in &rig.skeleton.nodes {
        w.write_str(&node.name_lower);
        w.write_transform(&node.local_xform);
        w.write_u32(node.children.len() as u32);
        for &ch in &node.children {
            w.write_u32(ch as u32);
        }
    }
    w.write_u32(rig.batch_rigs.len() as u32);
    for br in &rig.batch_rigs {
        w.write_u32(br.bones.len() as u32);
        for (bname, inv_bind) in &br.bones {
            w.write_str(bname);
            w.write_transform(inv_bind);
        }
        let vn = br.src_positions.len();
        w.write_u32(vn as u32);
        for i in 0..vn {
            let p = br.src_positions[i];
            let n = br.src_normals[i];
            let bi = br.bone_indices[i];
            let bw = br.bone_weights[i];
            w.write_f32(p[0]);
            w.write_f32(p[1]);
            w.write_f32(p[2]);
            w.write_i8((n[0] * 127.0).round().clamp(-127.0, 127.0) as i8);
            w.write_i8((n[1] * 127.0).round().clamp(-127.0, 127.0) as i8);
            w.write_i8((n[2] * 127.0).round().clamp(-127.0, 127.0) as i8);
            for b in bi {
                w.write_u16(b);
            }
            w.write_bytes(&bw);
        }
    }
}

fn read_opt_skin_rig(r: &mut BinReader<'_>) -> Result<Option<ActorSkinRig>> {
    if r.read_u8()? == 0 {
        return Ok(None);
    }
    let skeleton_path = r.read_str()?;
    let root_idx = r.read_opt_u32()?.map(|i| i as usize);
    let nn = r.read_u32()? as usize;
    let mut nodes = Vec::with_capacity(nn);
    for _ in 0..nn {
        let name_lower = r.read_str()?;
        let local_xform = r.read_transform()?;
        let cn = r.read_u32()? as usize;
        let mut children = Vec::with_capacity(cn);
        for _ in 0..cn {
            children.push(r.read_u32()? as usize);
        }
        nodes.push(SkeletonNode {
            name_lower,
            local_xform,
            children,
        });
    }
    let skeleton = NifSkeleton::from_nodes(nodes, root_idx);

    let bn = r.read_u32()? as usize;
    let mut batch_rigs = Vec::with_capacity(bn);
    for _ in 0..bn {
        let bone_n = r.read_u32()? as usize;
        let mut bones = Vec::with_capacity(bone_n);
        for _ in 0..bone_n {
            let bname = r.read_str()?;
            let inv_bind = r.read_transform()?;
            bones.push((bname, inv_bind));
        }
        let vn = r.read_u32()? as usize;
        // Per vertex: 12 (pos) + 3 (snorm8 normal) + 8 (4*u16 bone idx) + 4 (4*u8 weight) = 27 bytes
        let vbytes = r.read_slice(vn * 27)?;
        let mut src_positions = Vec::with_capacity(vn);
        let mut src_normals = Vec::with_capacity(vn);
        let mut bone_indices = Vec::with_capacity(vn);
        let mut bone_weights = Vec::with_capacity(vn);
        for ch in vbytes.chunks_exact(27) {
            let px = f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
            let py = f32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
            let pz = f32::from_le_bytes([ch[8], ch[9], ch[10], ch[11]]);
            let nx = (ch[12] as i8) as f32 / 127.0;
            let ny = (ch[13] as i8) as f32 / 127.0;
            let nz = (ch[14] as i8) as f32 / 127.0;
            let bi = [
                u16::from_le_bytes([ch[15], ch[16]]),
                u16::from_le_bytes([ch[17], ch[18]]),
                u16::from_le_bytes([ch[19], ch[20]]),
                u16::from_le_bytes([ch[21], ch[22]]),
            ];
            let bw = [ch[23], ch[24], ch[25], ch[26]];
            src_positions.push([px, py, pz]);
            src_normals.push([nx, ny, nz]);
            bone_indices.push(bi);
            bone_weights.push(bw);
        }
        batch_rigs.push(SkinBatchRig {
            bones,
            bone_node_indices: Vec::new(),
            src_positions,
            src_normals,
            bone_indices,
            bone_weights,
            body_part_mask: Vec::new(),
        });
    }
    Ok(Some(ActorSkinRig::new(
        skeleton_path,
        skeleton,
        batch_rigs,
    )))
}

#[inline]
fn quantize_u16(val: f32, min: f32, span: f32) -> u16 {
    if span <= 0.0 || !val.is_finite() {
        0
    } else {
        (((val - min) / span) * 65535.0)
            .round()
            .clamp(0.0, 65535.0) as u16
    }
}

#[inline]
fn dequantize_u16(q: u16, min: f32, max: f32, step: f32) -> f32 {
    if q == 0 {
        min
    } else if q == u16::MAX {
        max
    } else {
        min + (q as f32) * step
    }
}

fn write_opt_skin_rig_v17(w: &mut BinWriter, rig: Option<&ActorSkinRig>) {
    let Some(rig) = rig else {
        w.write_u8(0);
        return;
    };
    w.write_u8(1);
    w.write_str(&rig.skeleton_path);
    w.write_opt_u32(rig.skeleton.root_idx.map(|i| i as u32));
    w.write_u32(rig.skeleton.nodes.len() as u32);
    for node in &rig.skeleton.nodes {
        w.write_str(&node.name_lower);
        w.write_transform(&node.local_xform);
        w.write_u32(node.children.len() as u32);
        for &ch in &node.children {
            w.write_u32(ch as u32);
        }
    }
    w.write_u32(rig.batch_rigs.len() as u32);
    for br in &rig.batch_rigs {
        w.write_u32(br.bones.len() as u32);
        for (bname, inv_bind) in &br.bones {
            w.write_str(bname);
            w.write_transform(inv_bind);
        }
        let vn = br.src_positions.len();
        w.write_u32(vn as u32);
        if vn == 0 {
            continue;
        }
        let mut pmin = [f32::INFINITY; 3];
        let mut pmax = [f32::NEG_INFINITY; 3];
        let mut all_finite = true;
        for p in &br.src_positions {
            for c in 0..3 {
                if !p[c].is_finite() {
                    all_finite = false;
                } else {
                    pmin[c] = pmin[c].min(p[c]);
                    pmax[c] = pmax[c].max(p[c]);
                }
            }
        }
        let pspan = [pmax[0] - pmin[0], pmax[1] - pmin[1], pmax[2] - pmin[2]];
        let pos_u16 = all_finite
            && pmin[0].is_finite()
            && pspan[0].is_finite()
            && pspan[1].is_finite()
            && pspan[2].is_finite()
            && pspan[0] <= POS_QUANT_MAX_SPAN
            && pspan[1] <= POS_QUANT_MAX_SPAN
            && pspan[2] <= POS_QUANT_MAX_SPAN;
        let max_bone_idx = br
            .bone_indices
            .iter()
            .flat_map(|bi| bi.iter().copied())
            .max()
            .unwrap_or(0);
        let bone_u8 = max_bone_idx <= u8::MAX as u16;
        let has_part_mask = br.body_part_mask.len() == vn && br.body_part_mask.iter().any(|&m| m != 0);
        w.write_u8(
            u8::from(pos_u16) | (u8::from(bone_u8) << 1) | (u8::from(has_part_mask) << 2),
        );

        // SoA positions
        if pos_u16 {
            w.write_f32x3(pmin);
            w.write_f32x3(pmax);
            for p in &br.src_positions {
                w.write_u16(quantize_u16(p[0], pmin[0], pspan[0]));
                w.write_u16(quantize_u16(p[1], pmin[1], pspan[1]));
                w.write_u16(quantize_u16(p[2], pmin[2], pspan[2]));
            }
        } else {
            for p in &br.src_positions {
                w.write_f32x3(*p);
            }
        }
        // SoA normals
        for n in &br.src_normals {
            w.write_i8((n[0] * 127.0).round().clamp(-127.0, 127.0) as i8);
            w.write_i8((n[1] * 127.0).round().clamp(-127.0, 127.0) as i8);
            w.write_i8((n[2] * 127.0).round().clamp(-127.0, 127.0) as i8);
        }
        // SoA bone indices
        if bone_u8 {
            for bi in &br.bone_indices {
                w.write_bytes(&[bi[0] as u8, bi[1] as u8, bi[2] as u8, bi[3] as u8]);
            }
        } else {
            for bi in &br.bone_indices {
                for &b in bi {
                    w.write_u16(b);
                }
            }
        }
        // SoA bone weights
        for bw in &br.bone_weights {
            w.write_bytes(bw);
        }
        // Pack v29+: optional per-vertex `BSDismemberSkinInstance` body-part limb mask (1 byte/vert)
        if has_part_mask {
            w.write_bytes(&br.body_part_mask);
        }
    }
}

fn read_opt_skin_rig_v17(r: &mut BinReader<'_>) -> Result<Option<ActorSkinRig>> {
    if r.read_u8()? == 0 {
        return Ok(None);
    }
    let skeleton_path = r.read_str()?;
    let root_idx = r.read_opt_u32()?.map(|i| i as usize);
    let nn = r.read_u32()? as usize;
    let mut nodes = Vec::with_capacity(nn);
    for _ in 0..nn {
        let name_lower = r.read_str()?;
        let local_xform = r.read_transform()?;
        let cn = r.read_u32()? as usize;
        let mut children = Vec::with_capacity(cn);
        for _ in 0..cn {
            children.push(r.read_u32()? as usize);
        }
        nodes.push(SkeletonNode {
            name_lower,
            local_xform,
            children,
        });
    }
    let skeleton = NifSkeleton::from_nodes(nodes, root_idx);

    let bn = r.read_u32()? as usize;
    let mut batch_rigs = Vec::with_capacity(bn);
    for _ in 0..bn {
        let bone_n = r.read_u32()? as usize;
        let mut bones = Vec::with_capacity(bone_n);
        for _ in 0..bone_n {
            let bname = r.read_str()?;
            let inv_bind = r.read_transform()?;
            bones.push((bname, inv_bind));
        }
        let vn = r.read_u32()? as usize;
        if vn == 0 {
            batch_rigs.push(SkinBatchRig {
                bones,
                bone_node_indices: Vec::new(),
                src_positions: Vec::new(),
                src_normals: Vec::new(),
                bone_indices: Vec::new(),
                bone_weights: Vec::new(),
                body_part_mask: Vec::new(),
            });
            continue;
        }
        let flags = r.read_u8()?;
        let pos_u16 = (flags & 0x01) != 0;
        let bone_u8 = (flags & 0x02) != 0;
        let has_part_mask = (flags & 0x04) != 0;

        let mut src_positions = Vec::with_capacity(vn);
        if pos_u16 {
            let pmin = r.read_f32x3()?;
            let pmax = r.read_f32x3()?;
            let step = [
                (pmax[0] - pmin[0]) / 65535.0,
                (pmax[1] - pmin[1]) / 65535.0,
                (pmax[2] - pmin[2]) / 65535.0,
            ];
            let pbytes = r.read_slice(
                vn.checked_mul(6)
                    .ok_or_else(|| FormatError::InvalidData("skin pos len overflow".into()))?,
            )?;
            for ch in pbytes.chunks_exact(6) {
                src_positions.push([
                    dequantize_u16(u16::from_le_bytes([ch[0], ch[1]]), pmin[0], pmax[0], step[0]),
                    dequantize_u16(u16::from_le_bytes([ch[2], ch[3]]), pmin[1], pmax[1], step[1]),
                    dequantize_u16(u16::from_le_bytes([ch[4], ch[5]]), pmin[2], pmax[2], step[2]),
                ]);
            }
        } else {
            let pbytes = r.read_slice(
                vn.checked_mul(12)
                    .ok_or_else(|| FormatError::InvalidData("skin pos len overflow".into()))?,
            )?;
            for ch in pbytes.chunks_exact(12) {
                src_positions.push([
                    f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]),
                    f32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]),
                    f32::from_le_bytes([ch[8], ch[9], ch[10], ch[11]]),
                ]);
            }
        }

        let nbytes = r.read_slice(
            vn.checked_mul(3)
                .ok_or_else(|| FormatError::InvalidData("skin normal len overflow".into()))?,
        )?;
        let mut src_normals = Vec::with_capacity(vn);
        for ch in nbytes.chunks_exact(3) {
            src_normals.push([
                (ch[0] as i8) as f32 / 127.0,
                (ch[1] as i8) as f32 / 127.0,
                (ch[2] as i8) as f32 / 127.0,
            ]);
        }

        let mut bone_indices = Vec::with_capacity(vn);
        if bone_u8 {
            let bbytes = r.read_slice(
                vn.checked_mul(4)
                    .ok_or_else(|| FormatError::InvalidData("skin bone len overflow".into()))?,
            )?;
            for ch in bbytes.chunks_exact(4) {
                bone_indices.push([ch[0] as u16, ch[1] as u16, ch[2] as u16, ch[3] as u16]);
            }
        } else {
            let bbytes = r.read_slice(
                vn.checked_mul(8)
                    .ok_or_else(|| FormatError::InvalidData("skin bone len overflow".into()))?,
            )?;
            for ch in bbytes.chunks_exact(8) {
                bone_indices.push([
                    u16::from_le_bytes([ch[0], ch[1]]),
                    u16::from_le_bytes([ch[2], ch[3]]),
                    u16::from_le_bytes([ch[4], ch[5]]),
                    u16::from_le_bytes([ch[6], ch[7]]),
                ]);
            }
        }

        let wbytes = r.read_slice(
            vn.checked_mul(4)
                .ok_or_else(|| FormatError::InvalidData("skin weight len overflow".into()))?,
        )?;
        let mut bone_weights = Vec::with_capacity(vn);
        for ch in wbytes.chunks_exact(4) {
            bone_weights.push([ch[0], ch[1], ch[2], ch[3]]);
        }
        let body_part_mask = if has_part_mask {
            r.read_slice(vn)?.to_vec()
        } else {
            Vec::new()
        };

        batch_rigs.push(SkinBatchRig {
            bones,
            bone_node_indices: Vec::new(),
            src_positions,
            src_normals,
            bone_indices,
            bone_weights,
            body_part_mask,
        });
    }
    Ok(Some(ActorSkinRig::new(
        skeleton_path,
        skeleton,
        batch_rigs,
    )))
}

pub(crate) fn write_mesh_batches(w: &mut BinWriter, batches: &[MeshBatch]) {
    w.write_u32(batches.len() as u32);
    for b in batches {
        w.write_opt_str(b.texture_path.as_deref());
        match b.alpha_mode {
            AlphaMode::Opaque => {
                w.write_u8(0);
                w.write_u8(0);
            }
            AlphaMode::TerrainSplat => {
                w.write_u8(1);
                w.write_u8(0);
            }
            AlphaMode::AlphaTest(t) => {
                w.write_u8(2);
                w.write_u8(t);
            }
            AlphaMode::AlphaBlend => {
                w.write_u8(3);
                w.write_u8(0);
            }
            AlphaMode::Additive => {
                w.write_u8(4);
                w.write_u8(0);
            }
        }
        w.write_bool(b.double_sided);
        w.write_bool(b.unlit);
        w.write_i16(b.layer);
        w.write_aabb(&b.aabb);
        w.write_f32(b.max_draw_dist);

        // Compact 27-byte vertex encoding (snorm8 normals save 25% disk I/O with <0.45 deg error)
        w.write_u32(b.vertices.len() as u32);
        for v in &b.vertices {
            w.write_f32(v.pos[0]);
            w.write_f32(v.pos[1]);
            w.write_f32(v.pos[2]);
            w.write_i8((v.normal[0] * 127.0).round().clamp(-127.0, 127.0) as i8);
            w.write_i8((v.normal[1] * 127.0).round().clamp(-127.0, 127.0) as i8);
            w.write_i8((v.normal[2] * 127.0).round().clamp(-127.0, 127.0) as i8);
            w.write_f32(v.uv[0]);
            w.write_f32(v.uv[1]);
            w.write_bytes(&v.color);
        }

        // Compact u16 indices whenever vertices.len() <= 65535
        let use_u16 = b.vertices.len() <= 65535;
        w.write_bool(use_u16);
        w.write_u32(b.indices.len() as u32);
        if use_u16 {
            for &idx in &b.indices {
                w.write_u16(idx as u16);
            }
        } else {
            for &idx in &b.indices {
                w.write_u32(idx);
            }
        }
    }
}

pub(crate) fn read_mesh_batches(r: &mut BinReader<'_>) -> Result<Vec<MeshBatch>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let texture_path = r.read_opt_str()?;
        let am_tag = r.read_u8()?;
        let am_arg = r.read_u8()?;
        let alpha_mode = match am_tag {
            0 => AlphaMode::Opaque,
            1 => AlphaMode::TerrainSplat,
            2 => AlphaMode::AlphaTest(am_arg),
            3 => AlphaMode::AlphaBlend,
            4 => AlphaMode::Additive,
            _ => {
                return Err(FormatError::InvalidData(format!(
                    "invalid AlphaMode tag {am_tag}"
                )));
            }
        };
        let double_sided = r.read_bool()?;
        let unlit = r.read_bool()?;
        let layer = r.read_i16()?;
        let aabb = r.read_aabb()?;
        let max_draw_dist = r.read_f32()?;

        let vn = r.read_u32()? as usize;
        let vbytes = r.read_slice(vn * 27)?;
        let mut vertices = Vec::with_capacity(vn);
        for chunk in vbytes.chunks_exact(27) {
            let px = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let py = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            let pz = f32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
            let nx = (chunk[12] as i8) as f32 / 127.0;
            let ny = (chunk[13] as i8) as f32 / 127.0;
            let nz = (chunk[14] as i8) as f32 / 127.0;
            let u = f32::from_le_bytes([chunk[15], chunk[16], chunk[17], chunk[18]]);
            let v = f32::from_le_bytes([chunk[19], chunk[20], chunk[21], chunk[22]]);
            vertices.push(Vertex {
                pos: [px, py, pz],
                normal: [nx, ny, nz],
                uv: [u, v],
                color: [chunk[23], chunk[24], chunk[25], chunk[26]],
            });
        }

        let use_u16 = r.read_bool()?;
        let in_len = r.read_u32()? as usize;
        let mut indices = Vec::with_capacity(in_len);
        if use_u16 {
            let ibytes = r.read_slice(in_len * 2)?;
            for ch in ibytes.chunks_exact(2) {
                indices.push(u16::from_le_bytes([ch[0], ch[1]]) as u32);
            }
        } else {
            let ibytes = r.read_slice(in_len * 4)?;
            for ch in ibytes.chunks_exact(4) {
                indices.push(u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
            }
        }

        out.push(MeshBatch {
            vertices,
            indices,
            texture_path,
            alpha_mode,
            double_sided,
            unlit,
            layer,
            aabb,
            max_draw_dist,
            material: MaterialProps::default(),
        });
    }
    Ok(out)
}

/// Compact quantized SoA `MeshBatch` writer shared by `.obcell` v17 and `statics.obstm`.
///
/// Uses per-batch `f32` AABB + `u16` positions (auto-falling back to `f32` when span > `16384u`
/// or non-finite), `snorm8×3` normals, per-batch `f32` UV bounds + `u16` UVs (auto-falling back
/// to `f32` when span > `128.0` or non-finite), omitted colors when all `[255, 255, 255, 255]`,
/// and `u16` indices whenever `vertices.len() <= 65535`.
pub(crate) fn write_mesh_batches_quantized(w: &mut BinWriter, batches: &[MeshBatch]) {
    w.write_u32(batches.len() as u32);
    for b in batches {
        w.write_opt_str(b.texture_path.as_deref());
        match b.alpha_mode {
            AlphaMode::Opaque => {
                w.write_u8(0);
                w.write_u8(0);
            }
            AlphaMode::TerrainSplat => {
                w.write_u8(1);
                w.write_u8(0);
            }
            AlphaMode::AlphaTest(t) => {
                w.write_u8(2);
                w.write_u8(t);
            }
            AlphaMode::AlphaBlend => {
                w.write_u8(3);
                w.write_u8(0);
            }
            AlphaMode::Additive => {
                w.write_u8(4);
                w.write_u8(0);
            }
        }

        let mut pmin = [f32::INFINITY; 3];
        let mut pmax = [f32::NEG_INFINITY; 3];
        let mut umin = [f32::INFINITY; 2];
        let mut umax = [f32::NEG_INFINITY; 2];
        let mut pos_finite = true;
        let mut uv_finite = true;
        let mut all_white = true;
        for v in &b.vertices {
            for c in 0..3 {
                if !v.pos[c].is_finite() {
                    pos_finite = false;
                } else {
                    pmin[c] = pmin[c].min(v.pos[c]);
                    pmax[c] = pmax[c].max(v.pos[c]);
                }
            }
            for c in 0..2 {
                if !v.uv[c].is_finite() {
                    uv_finite = false;
                } else {
                    umin[c] = umin[c].min(v.uv[c]);
                    umax[c] = umax[c].max(v.uv[c]);
                }
            }
            if v.color != [255, 255, 255, 255] {
                all_white = false;
            }
        }
        let pspan = [pmax[0] - pmin[0], pmax[1] - pmin[1], pmax[2] - pmin[2]];
        let uspan = [umax[0] - umin[0], umax[1] - umin[1]];
        let pos_u16 = !b.vertices.is_empty()
            && pos_finite
            && pmin[0].is_finite()
            && pspan.iter().all(|&s| s.is_finite() && s <= POS_QUANT_MAX_SPAN);
        let uv_u16 = !b.vertices.is_empty()
            && uv_finite
            && umin[0].is_finite()
            && uspan.iter().all(|&s| s.is_finite() && s <= UV_QUANT_MAX_SPAN);
        let use_u16_idx = b.vertices.len() <= 65535;

        let has_material = b.material.has_material_payload();
        let flags = u8::from(b.double_sided)
            | (u8::from(b.unlit) << 1)
            | (u8::from(pos_u16) << 2)
            | (u8::from(uv_u16) << 3)
            | (u8::from(use_u16_idx) << 4)
            | (u8::from(all_white) << 5)
            | (u8::from(has_material) << 6)
            | (u8::from(b.material.is_skin) << 7);
        w.write_u8(flags);
        w.write_i16(b.layer);
        w.write_aabb(&b.aabb);
        w.write_f32(b.max_draw_dist);
        if has_material {
            w.write_opt_str(b.material.normal_map.as_deref());
            w.write_opt_str(b.material.glow_map.as_deref());
            w.write_opt_str(b.material.env_mask.as_deref());
            w.write_f32x3(b.material.emissive_color);
            w.write_f32(b.material.spec_strength);
            w.write_f32(b.material.glossiness);
            w.write_f32(b.material.env_scale);
        }

        w.write_u32(b.vertices.len() as u32);
        if !b.vertices.is_empty() {
            if pos_u16 {
                w.write_f32x3(pmin);
                w.write_f32x3(pmax);
                for v in &b.vertices {
                    w.write_u16(quantize_u16(v.pos[0], pmin[0], pspan[0]));
                    w.write_u16(quantize_u16(v.pos[1], pmin[1], pspan[1]));
                    w.write_u16(quantize_u16(v.pos[2], pmin[2], pspan[2]));
                }
            } else {
                for v in &b.vertices {
                    w.write_f32x3(v.pos);
                }
            }

            for v in &b.vertices {
                w.write_i8((v.normal[0] * 127.0).round().clamp(-127.0, 127.0) as i8);
                w.write_i8((v.normal[1] * 127.0).round().clamp(-127.0, 127.0) as i8);
                w.write_i8((v.normal[2] * 127.0).round().clamp(-127.0, 127.0) as i8);
            }

            if uv_u16 {
                w.write_f32(umin[0]);
                w.write_f32(umin[1]);
                w.write_f32(umax[0]);
                w.write_f32(umax[1]);
                for v in &b.vertices {
                    w.write_u16(quantize_u16(v.uv[0], umin[0], uspan[0]));
                    w.write_u16(quantize_u16(v.uv[1], umin[1], uspan[1]));
                }
            } else {
                for v in &b.vertices {
                    w.write_f32(v.uv[0]);
                    w.write_f32(v.uv[1]);
                }
            }

            if !all_white {
                for v in &b.vertices {
                    w.write_bytes(&v.color);
                }
            }
        }

        w.write_u32(b.indices.len() as u32);
        if use_u16_idx {
            for &idx in &b.indices {
                w.write_u16(idx as u16);
            }
        } else {
            for &idx in &b.indices {
                w.write_u32(idx);
            }
        }
    }
}

/// Decode compact quantized SoA `MeshBatch`es written by [`write_mesh_batches_quantized`].
pub(crate) fn read_mesh_batches_quantized(r: &mut BinReader<'_>) -> Result<Vec<MeshBatch>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let texture_path = r.read_opt_str()?;
        let am_tag = r.read_u8()?;
        let am_arg = r.read_u8()?;
        let alpha_mode = match am_tag {
            0 => AlphaMode::Opaque,
            1 => AlphaMode::TerrainSplat,
            2 => AlphaMode::AlphaTest(am_arg),
            3 => AlphaMode::AlphaBlend,
            4 => AlphaMode::Additive,
            _ => {
                return Err(FormatError::InvalidData(format!(
                    "invalid AlphaMode tag {am_tag}"
                )));
            }
        };
        let flags = r.read_u8()?;
        let double_sided = (flags & 0x01) != 0;
        let unlit = (flags & 0x02) != 0;
        let pos_u16 = (flags & 0x04) != 0;
        let uv_u16 = (flags & 0x08) != 0;
        let use_u16_idx = (flags & 0x10) != 0;
        let all_white = (flags & 0x20) != 0;
        let has_material = (flags & 0x40) != 0;
        let is_skin = (flags & 0x80) != 0;

        let layer = r.read_i16()?;
        let aabb = r.read_aabb()?;
        let max_draw_dist = r.read_f32()?;
        let material = if has_material {
            MaterialProps {
                visibility_ref: 0,
                motion: None,
                texture_target: None,
                normal_map: r.read_opt_str()?,
                glow_map: r.read_opt_str()?,
                env_mask: r.read_opt_str()?,
                emissive_color: r.read_f32x3()?,
                spec_strength: r.read_f32()?,
                glossiness: r.read_f32()?,
                env_scale: r.read_f32()?,
                is_skin,
            }
        } else {
            MaterialProps {
                is_skin,
                ..MaterialProps::default()
            }
        };

        let vn = r.read_u32()? as usize;
        let mut vertices = Vec::with_capacity(vn);
        if vn > 0 {
            let (pmin, pmax, pstep, pbytes) = if pos_u16 {
                let pmin = r.read_f32x3()?;
                let pmax = r.read_f32x3()?;
                let pstep = [
                    (pmax[0] - pmin[0]) / 65535.0,
                    (pmax[1] - pmin[1]) / 65535.0,
                    (pmax[2] - pmin[2]) / 65535.0,
                ];
                let pb = r.read_slice(
                    vn.checked_mul(6)
                        .ok_or_else(|| FormatError::InvalidData("batch pos len overflow".into()))?,
                )?;
                (pmin, pmax, pstep, pb)
            } else {
                let pb = r.read_slice(
                    vn.checked_mul(12)
                        .ok_or_else(|| FormatError::InvalidData("batch pos len overflow".into()))?,
                )?;
                ([0.0; 3], [0.0; 3], [0.0; 3], pb)
            };

            let nbytes = r.read_slice(
                vn.checked_mul(3)
                    .ok_or_else(|| FormatError::InvalidData("batch normal len overflow".into()))?,
            )?;

            let (umin, umax, ustep, ubytes) = if uv_u16 {
                let umin = [r.read_f32()?, r.read_f32()?];
                let umax = [r.read_f32()?, r.read_f32()?];
                let ustep = [
                    (umax[0] - umin[0]) / 65535.0,
                    (umax[1] - umin[1]) / 65535.0,
                ];
                let ub = r.read_slice(
                    vn.checked_mul(4)
                        .ok_or_else(|| FormatError::InvalidData("batch uv len overflow".into()))?,
                )?;
                (umin, umax, ustep, ub)
            } else {
                let ub = r.read_slice(
                    vn.checked_mul(8)
                        .ok_or_else(|| FormatError::InvalidData("batch uv len overflow".into()))?,
                )?;
                ([0.0; 2], [0.0; 2], [0.0; 2], ub)
            };

            let cbytes = if all_white {
                &[][..]
            } else {
                r.read_slice(
                    vn.checked_mul(4)
                        .ok_or_else(|| FormatError::InvalidData("batch color len overflow".into()))?,
                )?
            };

            for i in 0..vn {
                let pos = if pos_u16 {
                    let o = i * 6;
                    [
                        dequantize_u16(u16::from_le_bytes([pbytes[o], pbytes[o + 1]]), pmin[0], pmax[0], pstep[0]),
                        dequantize_u16(u16::from_le_bytes([pbytes[o + 2], pbytes[o + 3]]), pmin[1], pmax[1], pstep[1]),
                        dequantize_u16(u16::from_le_bytes([pbytes[o + 4], pbytes[o + 5]]), pmin[2], pmax[2], pstep[2]),
                    ]
                } else {
                    let o = i * 12;
                    [
                        f32::from_le_bytes([pbytes[o], pbytes[o + 1], pbytes[o + 2], pbytes[o + 3]]),
                        f32::from_le_bytes([pbytes[o + 4], pbytes[o + 5], pbytes[o + 6], pbytes[o + 7]]),
                        f32::from_le_bytes([pbytes[o + 8], pbytes[o + 9], pbytes[o + 10], pbytes[o + 11]]),
                    ]
                };
                let no = i * 3;
                let normal = [
                    (nbytes[no] as i8) as f32 / 127.0,
                    (nbytes[no + 1] as i8) as f32 / 127.0,
                    (nbytes[no + 2] as i8) as f32 / 127.0,
                ];
                let uv = if uv_u16 {
                    let o = i * 4;
                    [
                        dequantize_u16(u16::from_le_bytes([ubytes[o], ubytes[o + 1]]), umin[0], umax[0], ustep[0]),
                        dequantize_u16(u16::from_le_bytes([ubytes[o + 2], ubytes[o + 3]]), umin[1], umax[1], ustep[1]),
                    ]
                } else {
                    let o = i * 8;
                    [
                        f32::from_le_bytes([ubytes[o], ubytes[o + 1], ubytes[o + 2], ubytes[o + 3]]),
                        f32::from_le_bytes([ubytes[o + 4], ubytes[o + 5], ubytes[o + 6], ubytes[o + 7]]),
                    ]
                };
                let color = if all_white {
                    [255, 255, 255, 255]
                } else {
                    let o = i * 4;
                    [cbytes[o], cbytes[o + 1], cbytes[o + 2], cbytes[o + 3]]
                };
                vertices.push(Vertex { pos, normal, uv, color });
            }
        }

        let in_len = r.read_u32()? as usize;
        let mut indices = Vec::with_capacity(in_len);
        if use_u16_idx {
            let ibytes = r.read_slice(
                in_len
                    .checked_mul(2)
                    .ok_or_else(|| FormatError::InvalidData("batch idx len overflow".into()))?,
            )?;
            for ch in ibytes.chunks_exact(2) {
                indices.push(u16::from_le_bytes([ch[0], ch[1]]) as u32);
            }
        } else {
            let ibytes = r.read_slice(
                in_len
                    .checked_mul(4)
                    .ok_or_else(|| FormatError::InvalidData("batch idx len overflow".into()))?,
            )?;
            for ch in ibytes.chunks_exact(4) {
                indices.push(u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
            }
        }

        out.push(MeshBatch {
            vertices,
            indices,
            texture_path,
            alpha_mode,
            double_sided,
            unlit,
            layer,
            aabb,
            max_draw_dist,
            material,
        });
    }
    Ok(out)
}

#[cfg(test)]
fn write_collider(w: &mut BinWriter, col: &SpatialCollider) {
    // 1. Terrain heightmap cells
    let tcells = col.terrain().cells();
    let mut tkeys: Vec<(i32, i32)> = tcells.keys().copied().collect();
    tkeys.sort_unstable();
    w.write_u32(tkeys.len() as u32);
    for &(gx, gy) in &tkeys {
        w.write_i32(gx);
        w.write_i32(gy);
        let heights = &tcells[&(gx, gy)];
        w.write_u32(heights.len() as u32);
        for &h in heights {
            w.write_f32(h);
        }
    }

    // 2. Solid triangles (36 bytes per tri; normals & AABBs recomputed in one linear pass on load)
    let tris = col.raw_triangles();
    w.write_u32(tris.len() as u32);
    for t in tris {
        w.write_vec3(t.v0);
        w.write_vec3(t.v1);
        w.write_vec3(t.v2);
    }

    // 3. Pre-built 2D spatial grid
    let grid = col.raw_grid();
    let mut gkeys: Vec<(i32, i32)> = grid.keys().copied().collect();
    gkeys.sort_unstable();
    w.write_u32(gkeys.len() as u32);
    for &(gx, gy) in &gkeys {
        w.write_i32(gx);
        w.write_i32(gy);
        let list = &grid[&(gx, gy)];
        w.write_u32(list.len() as u32);
        for &ti in list {
            w.write_u32(ti);
        }
    }
}

fn read_collider(r: &mut BinReader<'_>) -> Result<SpatialCollider> {
    let tn = r.read_u32()? as usize;
    let mut tcells = HashMap::with_capacity(tn);
    for _ in 0..tn {
        let gx = r.read_i32()?;
        let gy = r.read_i32()?;
        let hlen = r.read_u32()? as usize;
        let hbytes = r.read_slice(hlen * 4)?;
        let mut heights = Vec::with_capacity(hlen);
        for ch in hbytes.chunks_exact(4) {
            heights.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
        }
        tcells.insert((gx, gy), heights);
    }
    let terrain = TerrainHeightMap::from_cells(tcells);

    let tri_len = r.read_u32()? as usize;
    let tbytes = r.read_slice(tri_len * 36)?;
    let mut triangles = Vec::with_capacity(tri_len);
    for ch in tbytes.chunks_exact(36) {
        let f = |off: usize| f32::from_le_bytes([ch[off], ch[off + 1], ch[off + 2], ch[off + 3]]);
        let v0 = openbryo_formats::math::Vec3::new(f(0), f(4), f(8));
        let v1 = openbryo_formats::math::Vec3::new(f(12), f(16), f(20));
        let v2 = openbryo_formats::math::Vec3::new(f(24), f(28), f(32));
        triangles.push(ColliderTri::from_vertices(v0, v1, v2));
    }

    let gn = r.read_u32()? as usize;
    let mut grid = HashMap::with_capacity(gn);
    for _ in 0..gn {
        let gx = r.read_i32()?;
        let gy = r.read_i32()?;
        let ln = r.read_u32()? as usize;
        let lbytes = r.read_slice(ln * 4)?;
        let mut list = Vec::with_capacity(ln);
        for ch in lbytes.chunks_exact(4) {
            list.push(u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
        }
        grid.insert((gx, gy), list);
    }

    Ok(SpatialCollider::from_raw(triangles, grid, terrain))
}

fn write_collider_v17(w: &mut BinWriter, terrain: &TerrainHeightMap, extra_tris: &[ColliderTri]) {
    let tcells = terrain.cells();
    let mut tkeys: Vec<(i32, i32)> = tcells.keys().copied().collect();
    tkeys.sort_unstable();
    w.write_u32(tkeys.len() as u32);
    for &(gx, gy) in &tkeys {
        w.write_i32(gx);
        w.write_i32(gy);
        let heights = &tcells[&(gx, gy)];
        w.write_u32(heights.len() as u32);
        for &h in heights {
            w.write_f32(h);
        }
    }

    // Extra non-instanced solid triangles (empty when baked via statics.obstm).
    // The 2D spatial hash grid is rebuilt on load with zero bytes stored on disk.
    w.write_u32(extra_tris.len() as u32);
    if extra_tris.is_empty() {
        return;
    }
    let mut pmin = [f32::INFINITY; 3];
    let mut pmax = [f32::NEG_INFINITY; 3];
    let mut all_finite = true;
    for t in extra_tris {
        for v in [t.v0, t.v1, t.v2] {
            let arr = v.to_array();
            for c in 0..3 {
                if !arr[c].is_finite() {
                    all_finite = false;
                } else {
                    pmin[c] = pmin[c].min(arr[c]);
                    pmax[c] = pmax[c].max(arr[c]);
                }
            }
        }
    }
    let pspan = [pmax[0] - pmin[0], pmax[1] - pmin[1], pmax[2] - pmin[2]];
    let pos_u16 = all_finite
        && pmin[0].is_finite()
        && pspan.iter().all(|&s| s.is_finite() && s <= POS_QUANT_MAX_SPAN);
    w.write_bool(pos_u16);
    if pos_u16 {
        w.write_f32x3(pmin);
        w.write_f32x3(pmax);
        for t in extra_tris {
            for v in [t.v0, t.v1, t.v2] {
                let arr = v.to_array();
                w.write_u16(quantize_u16(arr[0], pmin[0], pspan[0]));
                w.write_u16(quantize_u16(arr[1], pmin[1], pspan[1]));
                w.write_u16(quantize_u16(arr[2], pmin[2], pspan[2]));
            }
        }
    } else {
        for t in extra_tris {
            w.write_vec3(t.v0);
            w.write_vec3(t.v1);
            w.write_vec3(t.v2);
        }
    }
}

fn read_collider_v17(r: &mut BinReader<'_>) -> Result<(TerrainHeightMap, Vec<ColliderTri>)> {
    let tn = r.read_u32()? as usize;
    let mut tcells = HashMap::with_capacity(tn);
    for _ in 0..tn {
        let gx = r.read_i32()?;
        let gy = r.read_i32()?;
        let hlen = r.read_u32()? as usize;
        let hbytes = r.read_slice(
            hlen.checked_mul(4)
                .ok_or_else(|| FormatError::InvalidData("terrain height len overflow".into()))?,
        )?;
        let mut heights = Vec::with_capacity(hlen);
        for ch in hbytes.chunks_exact(4) {
            heights.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
        }
        tcells.insert((gx, gy), heights);
    }
    let terrain = TerrainHeightMap::from_cells(tcells);

    let tri_len = r.read_u32()? as usize;
    if tri_len == 0 {
        return Ok((terrain, Vec::new()));
    }
    let pos_u16 = r.read_bool()?;
    let mut triangles = Vec::with_capacity(tri_len);
    if pos_u16 {
        let pmin = r.read_f32x3()?;
        let pmax = r.read_f32x3()?;
        let pstep = [
            (pmax[0] - pmin[0]) / 65535.0,
            (pmax[1] - pmin[1]) / 65535.0,
            (pmax[2] - pmin[2]) / 65535.0,
        ];
        let tbytes = r.read_slice(
            tri_len
                .checked_mul(18)
                .ok_or_else(|| FormatError::InvalidData("collider tri len overflow".into()))?,
        )?;
        for ch in tbytes.chunks_exact(18) {
            let v = |off: usize| {
                Vec3::new(
                    dequantize_u16(u16::from_le_bytes([ch[off], ch[off + 1]]), pmin[0], pmax[0], pstep[0]),
                    dequantize_u16(u16::from_le_bytes([ch[off + 2], ch[off + 3]]), pmin[1], pmax[1], pstep[1]),
                    dequantize_u16(u16::from_le_bytes([ch[off + 4], ch[off + 5]]), pmin[2], pmax[2], pstep[2]),
                )
            };
            triangles.push(ColliderTri::from_vertices(v(0), v(6), v(12)));
        }
    } else {
        let tbytes = r.read_slice(
            tri_len
                .checked_mul(36)
                .ok_or_else(|| FormatError::InvalidData("collider tri len overflow".into()))?,
        )?;
        for ch in tbytes.chunks_exact(36) {
            let f = |off: usize| f32::from_le_bytes([ch[off], ch[off + 1], ch[off + 2], ch[off + 3]]);
            let v0 = Vec3::new(f(0), f(4), f(8));
            let v1 = Vec3::new(f(12), f(16), f(20));
            let v2 = Vec3::new(f(24), f(28), f(32));
            triangles.push(ColliderTri::from_vertices(v0, v1, v2));
        }
    }
    Ok((terrain, triangles))
}

fn write_stats(w: &mut BinWriter, s: &SceneStats) {
    w.write_u32(s.cells_loaded as u32);
    w.write_u32(s.terrain_cells as u32);
    w.write_u32(s.refrs_total as u32);
    w.write_u32(s.refrs_rendered as u32);
    w.write_u32(s.persistent_refrs as u32);
    w.write_u32(s.nifs_cached as u32);
    w.write_u32(s.nifs_missing_or_failed as u32);
    w.write_u32(s.draw_calls as u32);
    w.write_u32(s.total_vertices as u32);
    w.write_u32(s.total_triangles as u32);
    w.write_u32(s.unique_textures as u32);
    w.write_u32(s.untextured_batches as u32);
    w.write_u32(s.point_lights as u32);
    w.write_u32(s.doors_interactive as u32);
    w.write_u32(s.actors_loaded as u32);
    w.write_u32(s.actor_triangles as u32);
    w.write_u32(s.collider_triangles as u32);
    w.write_u32(s.world_items as u32);
    w.write_u32(s.containers as u32);
}

fn read_stats(r: &mut BinReader<'_>) -> Result<SceneStats> {
    Ok(SceneStats {
        cells_loaded: r.read_u32()? as usize,
        terrain_cells: r.read_u32()? as usize,
        refrs_total: r.read_u32()? as usize,
        refrs_rendered: r.read_u32()? as usize,
        persistent_refrs: r.read_u32()? as usize,
        nifs_cached: r.read_u32()? as usize,
        nifs_missing_or_failed: r.read_u32()? as usize,
        draw_calls: r.read_u32()? as usize,
        total_vertices: r.read_u32()? as usize,
        total_triangles: r.read_u32()? as usize,
        unique_textures: r.read_u32()? as usize,
        untextured_batches: r.read_u32()? as usize,
        point_lights: r.read_u32()? as usize,
        doors_interactive: r.read_u32()? as usize,
        actors_loaded: r.read_u32()? as usize,
        actor_triangles: r.read_u32()? as usize,
        collider_triangles: r.read_u32()? as usize,
        world_items: r.read_u32()? as usize,
        containers: r.read_u32()? as usize,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use openbryo_formats::math::{Aabb, Vec3};

    pub(crate) fn fixture_scene() -> Scene {
        let mut collider = SpatialCollider::default();
        collider.add_triangle(
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::new(100.0, 0.0, 10.0),
            Vec3::new(0.0, 100.0, 10.0),
        );
        let batch = MeshBatch {
            vertices: vec![
                Vertex {
                    pos: [0.0, 0.0, 10.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    color: [255, 250, 240, 255],
                },
                Vertex {
                    pos: [100.0, 0.0, 10.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                    color: [255, 250, 240, 255],
                },
                Vertex {
                    pos: [0.0, 100.0, 10.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                    color: [255, 250, 240, 255],
                },
            ],
            indices: vec![0, 1, 2],
            texture_path: Some("textures\\test\\floor.dds".into()),
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            layer: 0,
            aabb: Aabb {
                min: Vec3::new(0.0, 0.0, 10.0),
                max: Vec3::new(100.0, 100.0, 10.0),
            },
            max_draw_dist: 0.0,
            material: MaterialProps::default(),
        };
        Scene {
            name: "TestCell".into(),
            display_name: "Test Cell".into(),
            cell_form_id: Some(0x100),
            cell_owner_id: Some(0x0010_4C78),
            encounter_zone_id: None,
            acoustic_space_id: None,
            is_interior: true,
            sun_dir: Vec3::Z,
            sun_color: [1.0, 0.9, 0.8],
            ambient_color: [0.3, 0.3, 0.3],
            sky_color: [0.8, 0.8, 0.9],
            ground_color: [0.4, 0.3, 0.2],
            fog_color: [0.1, 0.1, 0.1],
            fog_near: 500.0,
            fog_far: 5000.0,
            batches: vec![batch],
            point_lights: vec![PointLight {
                pos: Vec3::new(10.0, 10.0, 80.0),
                color: [1.0, 0.8, 0.5],
                radius: 400.0,
                intensity: 1.2,
                falloff: 1.0,
                flicker: false,
                phase: 0.5,
                flags: 0,
            }],
            doors: vec![DoorInstance {
                form_id: 0x555,
                name: "Wooden Door".into(),
                pos: Vec3::new(50.0, 50.0, 10.0),
                aabb: Aabb {
                    min: Vec3::new(30.0, 30.0, 10.0),
                    max: Vec3::new(70.0, 70.0, 120.0),
                },
                dest_door_ref_id: 0x666,
                dest_pos: Vec3::new(-70000.0, 1000.0, 8400.0),
                dest_rot: [0.0, 0.0, 1.5],
                dest_target: Some(DoorCellTarget::Exterior {
                    world_edid: "WastelandNV".into(),
                    gx: -18,
                    gy: 0,
                }),
                dest_cell_name: "Goodsprings".into(),
                open_sound_path: Some("sound\\fx\\drs\\open.wav".into()),
                lock: Some(LockData {
                    level: 50,
                    key_form_id: None,
                    flags: 0,
                }),
                owner_id: Some(0x0010_4C78),
            }],
            actors: Vec::new(),
            world_items: vec![WorldItemInstance {
                form_id: 0x0017_8DB2,
                base_id: 0x000E_3778,
                name: "Silenced .22 Pistol".into(),
                pos: Vec3::new(25.0, 25.0, 30.0),
                aabb: Aabb {
                    min: Vec3::new(20.0, 20.0, 28.0),
                    max: Vec3::new(30.0, 30.0, 34.0),
                },
                batches: Vec::new(),
                owner_id: Some(0x0010_4C78),
            }],
            containers: Vec::new(),
            activators: vec![
                ActivatorInstance {
                    form_id: 0x0010_4c13,
                    base_id: 0x0010_4c0a,
                    edid: "VCG01VigorTester".into(),
                    name: "Vit-o-matic Vigor Tester".into(),
                    pos: Vec3::new(1883.0, 1763.0, 7360.0),
                    aabb: Aabb {
                        min: Vec3::new(1860.0, 1740.0, 7360.0),
                        max: Vec3::new(1906.0, 1786.0, 7450.0),
                    },
                    is_radio: false,
                    radio_starts_on: false,
                },
                ActivatorInstance {
                    form_id: 0x0010_9007,
                    base_id: 0x0010_9008,
                    edid: "GoodspringsRadio".into(),
                    name: "Radio".into(),
                    pos: Vec3::new(40.0, 40.0, 45.0),
                    aabb: Aabb {
                        min: Vec3::new(34.0, 34.0, 40.0),
                        max: Vec3::new(46.0, 46.0, 52.0),
                    },
                    is_radio: true,
                    radio_starts_on: true,
                },
            ],
            terminals: vec![TerminalInstance {
                form_id: 0x0011_a30a,
                base_id: 0x0006_4b87,
                edid: "DefaultUnlockTermDESK1Easy".into(),
                name: "Terminal".into(),
                pos: Vec3::new(487.6, -1862.8, 3403.1),
                aabb: Aabb {
                    min: Vec3::new(470.0, -1880.0, 3400.0),
                    max: Vec3::new(505.0, -1845.0, 3440.0),
                },
                difficulty: 1,
                unlocked_by_default: false,
                linked_ref_id: Some(0x0011_64c0),
            }],
            furniture: vec![FurnitureInstance {
                form_id: 0x0010_9991,
                base_id: 0x0010_9992,
                edid: "NVbedtwin01".into(),
                name: "Bed".into(),
                kind: FurnitureKind::Bed,
                pos: Vec3::new(60.0, 60.0, 10.0),
                rot_z: 1.57,
                aabb: Aabb {
                    min: Vec3::new(30.0, 40.0, 10.0),
                    max: Vec3::new(90.0, 80.0, 45.0),
                },
                owner_id: None,
                markers: Vec::new(),
            }],
            target_bottles: vec![TargetBottleInstance {
                form_id: 90, base_id: 42, name: "test prop".into(), pos: Vec3::ZERO,
                aabb: Aabb::EMPTY, batches: Vec::new(),
            }],
            navmeshes: vec![NavMeshRecord {
                form_id: 0x0010_8724,
                version: 11,
                cell_id: 0x100,
                vertices: vec![[0.0, 0.0, 10.0], [100.0, 0.0, 10.0], [100.0, 100.0, 10.0]],
                triangles: vec![NavMeshTriangle {
                    verts: [0, 1, 2],
                    neighbors: [0xFFFF, 0xFFFF, 0xFFFF],
                    flags: 0,
                }],
                external_conns: Vec::new(), door_portals: Vec::new()
            }],
            markers: vec![SceneMarker {
                form_id: 0x0010_4c0e,
                edid: "VCG01DocMarkerFaceTesterREF".into(),
                pos: Vec3::new(50.0, 50.0, 10.0),
                rot_z: 1.5,
                is_furniture: false,
                furniture_kind: FurnitureKind::Other,
                linked_ref_id: Some(0x0010_55b7),
                patrol_idle_secs: Some(3.0),
                is_patrol_point: true,
            }],
            triggers: vec![TriggerVolume {
                form_id: 0x0010_521e,
                base_id: 0x0010_521d,
                edid: "GSJoeCobbTriggerRef".into(),
                base_edid: "GSJoeCobbTrigger".into(),
                script_id: 0x0010_521f,
                pos: Vec3::new(-225.9, -255.9, 3570.0),
                rot: [0.0, 0.0, 0.0],
                half_extents: [143.5, 598.2, 110.0],
                prim_type: 1,
            }],
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: vec![[-100.0, -100.0, 200.0, 200.0]],
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
            collider,
            default_camera: CameraSpawn {
                pos: Vec3::new(20.0, 20.0, 118.0),
                yaw_deg: 45.0,
                pitch_deg: -5.0,
            },
            stats: SceneStats {
                draw_calls: 1,
                total_vertices: 3,
                total_triangles: 1,
                collider_triangles: 1,
                ..Default::default()
            },
        }
    }

    #[test]
    fn actor_only_read_keeps_equipment_and_does_not_load_prop_meshes() {
        let mut scene = fixture_scene();
        let actor = ActorInstance {
            form_id: 700,
            base_id: 123,
            race_id: Some(1),
            name: "Fixture".into(),
            edid: "FixtureNPC".into(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 16.0,
            attack_damage: 5.0,
            dt: 2.0,
            has_ranged_weapon: true,
            equipped_weapon_id: Some(55),
            initially_dead: true,
            loot_items: vec![(23, 5)],
            transform: Transform::IDENTITY,
            local_aabb: scene.batches[0].aabb,
            local_height: 125.0,
            aabb: scene.batches[0].aabb,
            triangle_count: 1,
            phase: 0.2,
            batches: scene.batches.clone(),
            skin_rig: None,
        };
        scene.actors.push(actor.clone());
        scene.actors.push(ActorInstance {
            form_id: 701, initially_dead: false, equipped_weapon_id: None, ..actor
        });
        let by_id = HashMap::from([(scene.world_items[0].form_id, WorldItemMeshRef {
            mesh_id: 4, rot: [0.0; 3], scale: 1.0, max_draw_dist: 200.0,
        })]);
        let bytes = encode_scene_with_statics(&scene, &[], Some(&by_id), &[]);
        // A full read would require statics.obstm for the item.
        assert!(decode_scene(&bytes).is_err());
        let actors = decode_scene_actors(&bytes).unwrap();
        let mut file = std::io::Cursor::new(&bytes);
        let first = actor_index::lookup(&mut file, actor_index::Key::Base(123)).unwrap();
        assert_eq!(first.form_id, 700);
        assert_eq!(first.equipped_weapon_id, Some(55));
        assert!(first.initially_dead);
        let second = actor_index::lookup(&mut file, actor_index::Key::Reference(701)).unwrap();
        assert!(!second.initially_dead);
        assert_eq!(second.equipped_weapon_id, None);
        assert_eq!(second.batches[0].indices, actors[1].batches[0].indices);
        assert!(actor_index::lookup(&mut file, actor_index::Key::Reference(702)).is_none());
        let mut damaged_index = bytes.clone();
        let end = damaged_index.len();
        damaged_index[end - 17] ^= 1;
        let mut file = std::io::Cursor::new(&damaged_index);
        assert!(actor_index::lookup(&mut file, actor_index::Key::Reference(701)).is_none());
        assert_eq!(decode_scene_actors(&damaged_index).unwrap()[1].form_id, 701);
        let raw = encode_scene_raw_v17(&scene, &[], Some(&by_id), &[]);
        assert_eq!(inflate_obc9_if_needed(&bytes).unwrap().as_ref(), raw);
        let old = compress_obc9(&raw);
        assert_eq!(decode_scene_actors(&old).unwrap()[0].equipped_weapon_id, Some(55));
        assert_eq!(actors.len(), 2);
        assert_eq!(actors[0].form_id, 700);
        assert!(actors[0].initially_dead);
        assert_eq!(actors[0].equipped_weapon_id, Some(55));
        assert_eq!(actors[0].loot_items, [(23, 5)]);
        assert_eq!(actors[0].batches[0].indices, [0, 1, 2]);
        assert_eq!(actors[1].form_id, 701);
        assert!(!actors[1].initially_dead);
        assert_eq!(actors[1].equipped_weapon_id, None);
        let mut invalid_len = bytes.clone();
        invalid_len[4] ^= 1;
        assert!(decode_scene_actors(&invalid_len).is_err());
        assert!(decode_scene_actors(&bytes[..bytes.len() / 2]).is_err());
    }

    #[test]
    fn stale_interior_height_requires_room_geometry_and_preserves_local_water() {
        let mut room = fixture_scene();
        room.is_interior = true;
        let plane = WaterPlane {height: 10000., min_x: -50., max_x: 50., min_y: -50., max_y: 50., water_id: Some(91)};
        room.water = Some(plane);
        room.extra_water_planes = vec![WaterPlane { height: 16., ..plane }];
        assert!(!room.navmeshes.is_empty());
        let decoded = decode_scene(&encode_scene(&room)).unwrap();
        assert!(decoded.water.is_none());
        assert_eq!(decoded.water_at(10., 10.).unwrap().height, 16.);
        room.is_interior = false;
        room.validate_interior_water();
        assert_eq!(room.water.unwrap().height, 10000.);
        room.is_interior = true;
        let navmeshes = std::mem::take(&mut room.navmeshes);
        room.validate_interior_water();
        assert!(room.water.is_some());
        room.navmeshes = navmeshes;
        room.water = Some(WaterPlane { height: 70., ..plane });
        room.validate_interior_water();
        assert_eq!(room.water_at(10., 10.).unwrap().height, 70.);
    }

    #[test]
    fn streaming_matches_scene_conversion_for_legacy_and_current_collision_data() {
        let mut scene = fixture_scene();
        let grid = (-18, 0);
        scene.is_interior = false;
        scene
            .collider
            .set_terrain(TerrainHeightMap::from_cells(HashMap::from([(
                grid,
                vec![14.0; 33 * 33],
            )])));
        // The legacy fixture writer deliberately emits no doors or markers.
        for (bytes, objects) in [
            (encode_scene_legacy(&scene, 16), 0),
            (encode_scene(&scene), 1),
        ] {
            let old = CellChunk::from_tile_scene(grid, decode_scene(&bytes).unwrap());
            let new = decode_chunk(&bytes, None, &|_| true, grid).unwrap();
            assert_eq!(old.collider_tris.len(), 1);
            assert_eq!(new.collider_tris, old.collider_tris);
            assert_eq!(new.terrain_heights, old.terrain_heights);
            assert_eq!(new.terrain_heights.as_deref().unwrap()[0], 14.0);
            assert_eq!((new.doors.len(), new.markers.len()), (objects, objects));
            assert!(new
                .doors
                .iter()
                .map(|d| d.form_id)
                .eq(old.doors.iter().map(|d| d.form_id)));
            let markers = |chunk: &CellChunk| {
                chunk
                    .markers
                    .iter()
                    .map(|m| (m.form_id, m.linked_ref_id))
                    .collect::<Vec<_>>()
            };
            assert_eq!(markers(&new), markers(&old));
            assert_eq!(new.batches[0].indices, old.batches[0].indices);
            assert!(decode_chunk(&bytes[..bytes.len() / 2], None, &|_| true, grid).is_err());
        }
    }

    #[test]
    fn obcell_scene_roundtrip_preserves_geometry_collider_and_doors() {
        let scene = fixture_scene();
        let bytes = encode_scene(&scene);
        let raw_bytes = encode_scene_raw(&scene);
        assert_eq!(&bytes[0..4], OBCELL_ZLIB_MAGIC, "v9 .obcell must carry OBC9 magic");
        let stored_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        assert_eq!(stored_len, raw_bytes.len());
        let dec = decode_scene(&bytes).unwrap();
        assert_eq!(dec.name, "TestCell");
        assert_eq!(dec.target_bottles[0].form_id, 90);
        assert_eq!(dec.target_bottles[0].base_id, 42);
        assert_eq!(dec.batches.len(), 1);
        assert_eq!(dec.batches[0].indices, vec![0, 1, 2]);
        assert_eq!(dec.doors.len(), 1);
        assert_eq!(dec.doors[0].dest_cell_name, "Goodsprings");
        assert_eq!(dec.doors[0].lock.unwrap().level, 50);
        assert_eq!(dec.cell_owner_id, Some(0x0010_4C78));
        assert_eq!(dec.world_items.len(), 1);
        assert_eq!(dec.world_items[0].owner_id, Some(0x0010_4C78));
        assert_eq!(dec.activators.len(), 2);
        assert_eq!(dec.activators[0].base_id, 0x0010_4c0a);
        assert!(dec.activators[1].is_radio());
        assert!(dec.activators[1].radio_starts_on);
        assert_eq!(dec.furniture.len(), 1);
        assert_eq!(dec.furniture[0].kind, FurnitureKind::Bed);
        assert_eq!(dec.building_footprints.len(), 1);
        assert_eq!(dec.terminals.len(), 1);
        assert_eq!(dec.terminals[0].linked_ref_id, Some(0x0011_64c0));
        assert_eq!(dec.navmeshes.len(), 1);
        assert_eq!(dec.navmeshes[0].triangles.len(), 1);
        assert_eq!(dec.markers.len(), 1);
        assert_eq!(dec.markers[0].edid, "VCG01DocMarkerFaceTesterREF");
        assert_eq!(dec.markers[0].patrol_idle_secs, Some(3.0));
        assert_eq!(dec.triggers.len(), 1);
        assert_eq!(dec.triggers[0].edid, "GSJoeCobbTriggerRef");
        assert_eq!(dec.triggers[0].script_id, 0x0010_521f);
        assert!(dec.triggers[0].contains_point(Vec3::new(-225.9, -255.9, 3570.0)));
        assert_eq!(dec.collider.triangle_count(), 1);
        let (gz, _) = dec.collider.ground_height_below(20.0, 20.0, 50.0, 100.0).unwrap();
        assert!((gz - 10.0).abs() < 1e-3);
    }

    #[test]
    fn obcell_v9_zlib_achieves_major_size_reduction_on_mesh_geometry() {
        let mut verts = Vec::with_capacity(4096);
        let mut indices = Vec::with_capacity(6144);
        for i in 0..4096u32 {
            let x = (i % 64) as f32 * 16.0;
            let y = (i / 64) as f32 * 16.0;
            verts.push(Vertex {
                pos: [x, y, 10.0],
                normal: [0.0, 0.0, 1.0],
                uv: [x * 0.01, y * 0.01],
                color: [255, 255, 255, 255],
            });
        }
        for r in 0..63u32 {
            for c in 0..63u32 {
                let a = r * 64 + c;
                indices.extend_from_slice(&[a, a + 1, a + 64, a + 1, a + 65, a + 64]);
            }
        }
        let scene = Scene {
            name: "BigTerrainCell".into(),
            display_name: "Big Terrain".into(),
            cell_form_id: Some(0x1000),
            cell_owner_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            is_interior: false,
            sun_dir: Vec3::new(0.4, 0.5, 0.7),
            sun_color: [1.0, 0.9, 0.8],
            ambient_color: [0.3, 0.3, 0.3],
            sky_color: [0.5, 0.6, 0.8],
            ground_color: [0.4, 0.35, 0.3],
            fog_color: [0.6, 0.55, 0.5],
            fog_near: 500.0,
            fog_far: 9000.0,
            batches: vec![MeshBatch {
                vertices: verts,
                indices,
                texture_path: Some("textures\\landscape\\dirt.dds".into()),
                alpha_mode: AlphaMode::Opaque,
                double_sided: false,
                unlit: false,
                layer: 0,
                aabb: Aabb {
                    min: Vec3::new(0.0, 0.0, 10.0),
                    max: Vec3::new(1024.0, 1024.0, 10.0),
                },
                max_draw_dist: 0.0,
                material: MaterialProps::default(),
            }],
            point_lights: Vec::new(),
            doors: Vec::new(),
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
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::new(100.0, 100.0, 80.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };

        let raw = encode_scene_raw(&scene);
        let zbytes = encode_scene(&scene);
        assert_eq!(&zbytes[0..4], OBCELL_ZLIB_MAGIC);
        assert!(
            zbytes.len() * 2 < raw.len(),
            "expected > 50% zlib reduction on .obcell geometry, got z={} vs raw={}",
            zbytes.len(),
            raw.len()
        );
        let dec = decode_scene(&zbytes).unwrap();
        assert_eq!(dec.batches[0].vertices.len(), 4096);
        assert_eq!(dec.batches[0].indices.len(), 63 * 63 * 6);
    }

    /// Encode a `Scene` in the exact legacy v13–v16 wire layout for backward-compatibility tests.
    fn encode_scene_legacy(scene: &Scene, version: u32) -> Vec<u8> {
        let mut w = BinWriter::with_capacity(64 * 1024);
        w.write_bytes(OBCELL_MAGIC);
        w.write_u32(version);
        w.write_str(&scene.name);
        w.write_str(&scene.display_name);
        w.write_opt_u32(scene.cell_form_id);
        w.write_opt_u32(scene.cell_owner_id);
        w.write_bool(scene.is_interior);
        w.write_vec3(scene.sun_dir);
        w.write_f32x3(scene.sun_color);
        w.write_f32x3(scene.ambient_color);
        w.write_f32x3(scene.sky_color);
        w.write_f32x3(scene.ground_color);
        w.write_f32x3(scene.fog_color);
        w.write_f32(scene.fog_near);
        w.write_f32(scene.fog_far);
        w.write_vec3(scene.default_camera.pos);
        w.write_f32(scene.default_camera.yaw_deg);
        w.write_f32(scene.default_camera.pitch_deg);
        match scene.water {
            Some(wp) => {
                w.write_u8(1);
                w.write_f32(wp.height);
                w.write_f32(wp.min_x);
                w.write_f32(wp.max_x);
                w.write_f32(wp.min_y);
                w.write_f32(wp.max_y);
            }
            None => w.write_u8(0),
        }
        write_mesh_batches(&mut w, &scene.batches);
        w.write_u32(0); // point_lights
        w.write_u32(0); // doors
        w.write_u32(scene.actors.len() as u32);
        for a in &scene.actors {
            w.write_u32(a.form_id);
            w.write_u32(a.base_id);
            w.write_opt_u32(a.race_id);
            w.write_str(&a.name);
            w.write_str(&a.edid);
            w.write_bool(a.is_creature);
            w.write_bool(a.is_female);
            w.write_u32(a.services);
            w.write_f32(a.max_hp);
            w.write_f32(a.attack_damage);
            w.write_f32(a.dt);
            w.write_bool(false);
            w.write_u8(0);
            w.write_bool(a.has_ranged_weapon);
            w.write_u8(0);
            w.write_u32(0);
            w.write_transform(&a.transform);
            w.write_aabb(&a.local_aabb);
            w.write_f32(a.local_height);
            w.write_aabb(&a.aabb);
            w.write_u32(a.triangle_count as u32);
            w.write_f32(a.phase);
            write_mesh_batches(&mut w, &a.batches);
            write_opt_skin_rig(&mut w, a.skin_rig.as_ref());
        }
        w.write_u32(scene.world_items.len() as u32);
        for it in &scene.world_items {
            w.write_u32(it.form_id);
            w.write_u32(it.base_id);
            w.write_str(&it.name);
            w.write_vec3(it.pos);
            w.write_aabb(&it.aabb);
            w.write_opt_u32(it.owner_id);
            write_mesh_batches(&mut w, &it.batches);
        }
        w.write_u32(0); // containers
        w.write_u32(0); // activators
        w.write_u32(0); // terminals
        w.write_u32(0); // furniture
        w.write_u32(0); // target_bottles
        w.write_u32(0); // navmeshes
        w.write_u32(0); // markers
        w.write_u32(0); // triggers
        w.write_u32(0); // building_footprints
        write_collider(&mut w, &scene.collider);
        write_stats(&mut w, &scene.stats);
        compress_obc9(w.as_bytes())
    }

    #[test]
    fn obcell_v17_instanced_roundtrip_matches_legacy_v16_and_raycast() {
        use crate::obstm::{write_static_mesh_pack, StaticMesh};

        let local_verts = vec![
            Vertex { pos: [-50.0, -50.0, 0.0], normal: [0.0, 0.0, 1.0], uv: [-12.5, -4.0], color: [255, 255, 255, 255] },
            Vertex { pos: [50.0, -50.0, 0.0], normal: [0.0, 0.0, 1.0], uv: [24.75, -4.0], color: [255, 255, 255, 255] },
            Vertex { pos: [50.0, 50.0, 0.0], normal: [0.0, 0.0, 1.0], uv: [24.75, 12.25], color: [255, 255, 255, 255] },
            Vertex { pos: [-50.0, 50.0, 0.0], normal: [0.0, 0.0, 1.0], uv: [-12.5, 12.25], color: [255, 255, 255, 255] },
        ];
        let local_aabb = Aabb {
            min: Vec3::new(-50.0, -50.0, 0.0),
            max: Vec3::new(50.0, 50.0, 0.0),
        };
        let local_mesh = StaticMesh {
            aabb: local_aabb,
            batches: vec![MeshBatch {
                vertices: local_verts.clone(),
                indices: vec![0, 1, 2, 0, 2, 3],
                texture_path: Some("textures\\test\\tile.dds".into()),
                alpha_mode: AlphaMode::Opaque,
                double_sided: false,
                unlit: false,
                layer: 0,
                aabb: local_aabb,
                max_draw_dist: 0.0,
                material: MaterialProps::default(),
            }],
            has_bhk: false,
            collision_tris: Vec::new(),
        };

        let obstm_path = std::env::temp_dir().join(format!(
            "openbryo_obcell_v17_rt_{}.obstm",
            std::process::id()
        ));
        write_static_mesh_pack(
            &obstm_path,
            &[("meshes\\test\\tile.nif".into(), 0, local_mesh.clone())],
        )
        .unwrap();
        let pack = StaticMeshPack::open(&obstm_path).unwrap();

        let instances = vec![
            StaticMeshInstance {
                mesh_id: 0,
                refr_form_id: 0x0010_0001,
                pos: [100.0, 200.0, 50.0],
                rot: [0.0, 0.0, 0.35],
                scale: 1.0,
                lod_tier: 0,
                collidable: true,
                initially_disabled: false,
            },
            StaticMeshInstance {
                mesh_id: 0,
                refr_form_id: 0x0010_0002,
                pos: [320.0, 210.0, 80.0],
                rot: [0.25, -0.15, 1.1],
                scale: 1.5,
                lod_tier: 0,
                collidable: true,
                initially_disabled: false,
            },
            StaticMeshInstance {
                mesh_id: 0,
                refr_form_id: 0x0010_0003,
                pos: [100.0, 200.0, 90.0],
                rot: [0.0, 0.0, 0.0],
                scale: 0.8,
                lod_tier: 0,
                collidable: false, // non-collidable overhang must NOT intercept raycast!
                initially_disabled: false,
            },
        ];

        // Build direct v16-style scene by transforming vertices explicitly.
        let mut direct_verts = Vec::new();
        let mut direct_indices = Vec::new();
        let mut direct_aabb = Aabb::EMPTY;
        let mut direct_col = SpatialCollider::default();
        for inst in &instances {
            let xf = refr_transform(inst.pos, inst.rot, inst.scale);
            let base = direct_verts.len() as u32;
            for v in &local_verts {
                let wp = xf.transform_point(Vec3::from_array(v.pos));
                let wn = xf.transform_normal(Vec3::from_array(v.normal));
                direct_aabb.expand(wp);
                direct_verts.push(Vertex {
                    pos: wp.to_array(),
                    normal: wn.to_array(),
                    uv: v.uv,
                    color: v.color,
                });
            }
            for &idx in &[0u32, 1, 2, 0, 2, 3] {
                direct_indices.push(base + idx);
            }
            if inst.collidable {
                for tri in [[0usize, 1, 2], [0, 2, 3]] {
                    direct_col.add_triangle(
                        Vec3::from_array(direct_verts[base as usize + tri[0]].pos),
                        Vec3::from_array(direct_verts[base as usize + tri[1]].pos),
                        Vec3::from_array(direct_verts[base as usize + tri[2]].pos),
                    );
                }
            }
        }

        let item_pos = [500.0, 600.0, 40.0];
        let item_rot = [0.0, 0.0, 0.75];
        let item_xf = refr_transform(item_pos, item_rot, 0.5);
        let item_verts: Vec<Vertex> = local_verts
            .iter()
            .map(|v| Vertex {
                pos: item_xf.transform_point(Vec3::from_array(v.pos)).to_array(),
                normal: item_xf.transform_normal(Vec3::from_array(v.normal)).to_array(),
                uv: v.uv,
                color: v.color,
            })
            .collect();
        let item = WorldItemInstance {
            form_id: 0x0020_0001,
            base_id: 0x0001_0001,
            name: "Tile Item".into(),
            pos: Vec3::from_array(item_pos),
            aabb: local_aabb,
            batches: vec![MeshBatch {
                vertices: item_verts.clone(),
                indices: vec![0, 1, 2, 0, 2, 3],
                texture_path: Some("textures\\test\\tile.dds".into()),
                alpha_mode: AlphaMode::Opaque,
                double_sided: false,
                unlit: false,
                layer: 0,
                aabb: local_aabb,
                max_draw_dist: 0.0,
                material: MaterialProps::default(),
            }],
            owner_id: None,
        };

        let make_base = |batches: Vec<MeshBatch>, collider: SpatialCollider| Scene {
            name: "InstTest".into(),
            display_name: "Inst Test".into(),
            cell_form_id: Some(0x999),
            cell_owner_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            is_interior: true,
            sun_dir: Vec3::Z,
            sun_color: [1.0; 3],
            ambient_color: [0.4; 3],
            sky_color: [0.5; 3],
            ground_color: [0.3; 3],
            fog_color: [0.2; 3],
            fog_near: 100.0,
            fog_far: 2000.0,
            batches,
            point_lights: Vec::new(),
            doors: Vec::new(),
            actors: Vec::new(),
            world_items: vec![item.clone()],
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
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
            collider,
            default_camera: CameraSpawn {
                pos: Vec3::new(100.0, 200.0, 150.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };

        let v16_scene = make_base(
            vec![MeshBatch {
                vertices: direct_verts,
                indices: direct_indices,
                texture_path: Some("textures\\test\\tile.dds".into()),
                alpha_mode: AlphaMode::Opaque,
                double_sided: false,
                unlit: false,
                layer: 0,
                aabb: direct_aabb,
                max_draw_dist: 0.0,
                material: MaterialProps::default(),
            }],
            direct_col,
        );
        let v17_scene = make_base(Vec::new(), SpatialCollider::default());
        let mut item_refs = HashMap::new();
        item_refs.insert(
            0x0020_0001,
            WorldItemMeshRef {
                mesh_id: 0,
                rot: item_rot,
                scale: 0.5,
                max_draw_dist: 0.0,
            },
        );

        let v16_bytes = encode_scene_legacy(&v16_scene, 16);
        let v13_bytes = encode_scene_legacy(&v16_scene, 13);
        let v17_bytes = encode_scene_with_statics(&v17_scene, &instances, Some(&item_refs), &[]);

        // Inspect v17 instances without loading statics.obstm.
        let insp = inspect_scene_instances(&v17_bytes).unwrap();
        assert_eq!(insp.version, PACK_SCHEMA_VERSION);
        assert_eq!(insp.unique_batches, 0);
        assert_eq!(insp.instances.len(), 3);
        assert_eq!(insp.unique_mesh_ids, 1);
        assert_eq!(insp.instances[0].refr_form_id, 0x0010_0001);
        assert_eq!(insp.instances[1].refr_form_id, 0x0010_0002);
        assert_eq!(insp.instances[2].refr_form_id, 0x0010_0003);
        assert!(insp.instances[0].collidable);
        assert!(!insp.instances[2].collidable);

        // Decode legacy v13 & v16 and instanced v17.
        let dec13 = decode_scene(&v13_bytes).unwrap();
        let dec16 = decode_scene(&v16_bytes).unwrap();
        let dec17 = decode_scene_with_statics(&v17_bytes, Some(&pack)).unwrap();
        assert_eq!(dec13.batches.len(), 1);
        assert_eq!(dec16.batches.len(), 1);
        assert_eq!(dec17.batches.len(), 1, "v17 must merge all 3 instances into 1 draw call");
        assert_eq!(dec17.batches[0].vertices.len(), dec16.batches[0].vertices.len());
        assert_eq!(dec17.batches[0].indices.len(), dec16.batches[0].indices.len());

        for (v6, v7) in dec16.batches[0].vertices.iter().zip(dec17.batches[0].vertices.iter()) {
            for c in 0..3 {
                assert!(
                    (v6.pos[c] - v7.pos[c]).abs() < 0.05,
                    "pos mismatch axis {c}: v16={} v17={}",
                    v6.pos[c],
                    v7.pos[c]
                );
            }
            for c in 0..2 {
                assert!(
                    (v6.uv[c] - v7.uv[c]).abs() < 0.002,
                    "uv mismatch axis {c}: v16={} v17={}",
                    v6.uv[c],
                    v7.uv[c]
                );
            }
        }

        // Verify collider count & raycast parity (skipping non-collidable overhang at z=90).
        assert_eq!(dec17.collider.triangle_count(), 4);
        assert_eq!(dec16.collider.triangle_count(), 4);
        let (_, n16, t16) = dec16
            .collider
            .raycast_hit(Vec3::new(100.0, 200.0, 200.0), Vec3::new(0.0, 0.0, -1.0), 500.0)
            .unwrap();
        let (_, n17, t17) = dec17
            .collider
            .raycast_hit(Vec3::new(100.0, 200.0, 200.0), Vec3::new(0.0, 0.0, -1.0), 500.0)
            .unwrap();
        assert!((t16 - t17).abs() < 0.05, "raycast dist mismatch: {t16} vs {t17}");
        assert!(n16.dot(n17) > 0.999, "raycast normal mismatch: {n16:?} vs {n17:?}");

        let (_, rn16, rt16) = dec16
            .collider
            .raycast_hit(Vec3::new(320.0, 210.0, 250.0), Vec3::new(0.0, 0.0, -1.0), 500.0)
            .unwrap();
        let (_, rn17, rt17) = dec17
            .collider
            .raycast_hit(Vec3::new(320.0, 210.0, 250.0), Vec3::new(0.0, 0.0, -1.0), 500.0)
            .unwrap();
        assert!((rt16 - rt17).abs() < 0.05, "tilted raycast mismatch: {rt16} vs {rt17}");
        assert!(rn16.dot(rn17) > 0.999, "tilted normal mismatch: {rn16:?} vs {rn17:?}");

        // Verify WorldItemInstance reconstructed via statics.obstm.
        assert_eq!(dec17.world_items.len(), 1);
        assert_eq!(dec17.world_items[0].batches.len(), 1);
        for (iv_exp, iv_got) in item_verts
            .iter()
            .zip(dec17.world_items[0].batches[0].vertices.iter())
        {
            for c in 0..3 {
                assert!((iv_exp.pos[c] - iv_got.pos[c]).abs() < 0.05);
            }
        }

        // Ordinary surfaces above still coalesce. Script-addressable nodes
        // keep the instance reference after shared mesh expansion and rebatching.
        let mut named = local_mesh.clone();
        named.batches[0].material.texture_target = Some(Box::new(openbryo_world::TextureTarget {
            reference: 0, node: "panel:0".to_string(),
        }));
        let named_path = obstm_path.with_extension("named.obstm");
        write_static_mesh_pack(&named_path, &[("test.nif".into(), 0, named)]).unwrap();
        let named_pack = StaticMeshPack::open(&named_path).unwrap();
        let expanded = decode_scene_with_statics(&v17_bytes, Some(&named_pack)).unwrap();
        let mut refs: Vec<_> = expanded.batches.iter().map(|b| {
            let target = b.material.texture_target.as_deref().unwrap();
            assert_eq!(target.node, "panel:0");
            target.reference
        }).collect();
        refs.sort_unstable();
        assert_eq!(refs, [0x0010_0001, 0x0010_0002, 0x0010_0003]);
        let _ = std::fs::remove_file(named_path);

        // Missing statics.obstm on an instanced v17 cell must return a clean error.
        assert!(decode_scene(&v17_bytes).is_err());

        // Pack v19 `initially_disabled` bit 0x08 & filtered decoding.
        let mut gated = instances.clone();
        gated[1].initially_disabled = true;
        let v19_bytes = encode_scene_with_statics(&v17_scene, &gated, Some(&item_refs), &[]);
        let insp19 = inspect_scene_instances(&v19_bytes).unwrap();
        assert!(!insp19.instances[0].initially_disabled);
        assert!(insp19.instances[1].initially_disabled);
        let unfiltered = decode_scene_with_statics(&v19_bytes, Some(&pack)).unwrap();
        let all_on = decode_scene_with_statics_filtered(&v19_bytes, Some(&pack), |_| true).unwrap();
        let only_first = decode_scene_with_statics_filtered(&v19_bytes, Some(&pack), |id| {
            id == 0x0010_0001
        })
        .unwrap();
        assert!(all_on.stats.total_triangles > unfiltered.stats.total_triangles);
        assert!(unfiltered.stats.total_triangles > only_first.stats.total_triangles);

        // A dormant ACTI and its XLKR keep separate geometry and collision
        // state even when both reference the same shared mesh. An unrelated
        // disabled instance must still be omitted by the normal filter.
        let mut scripted = v17_scene.clone();
        for inst in &mut gated { inst.initially_disabled = true; }
        let device = gated[0].refr_form_id;
        let linked = gated[1].refr_form_id;
        scripted.activators.push(ActivatorInstance {
            form_id: device, base_id: 11, edid: String::new(), name: "Relay".into(),
            pos: Vec3::from_array(gated[0].pos), aabb: local_aabb, is_radio: false, radio_starts_on: false,
        });
        scripted.markers.push(SceneMarker {
            form_id: device, edid: String::new(), pos: Vec3::from_array(gated[0].pos), rot_z: 0.,
            is_furniture: false, furniture_kind: FurnitureKind::Other, linked_ref_id: Some(linked),
            is_patrol_point: false, patrol_idle_secs: None,
        });
        let bytes = encode_scene_with_statics(&scripted, &gated, Some(&item_refs), &[]);
        let off = decode_scene_with_statics_filtered(&bytes, Some(&pack), |_| false).unwrap();
        let refs: HashSet<_> = off.batches.iter().map(|b| b.material.visibility_ref).collect();
        assert_eq!(refs, HashSet::from([device, linked]));
        assert_eq!(off.markers[0].linked_ref_id, Some(linked));
        assert!(off.collider.is_ref_disabled(device) && off.collider.is_ref_disabled(linked));
        let on = decode_scene_with_statics_filtered(&bytes, Some(&pack), |id| id == linked).unwrap();
        assert!(on.collider.is_ref_disabled(device) && !on.collider.is_ref_disabled(linked));
        for enabled in [0, device, linked] {
            let visible = |id| id == enabled;
            let full = decode_scene_with_statics_filtered(&bytes, Some(&pack), visible).unwrap();
            let expected = CellChunk::from_tile_scene((0, 0), full);
            let chunk = decode_chunk(&bytes, Some(&pack), &visible, (0, 0)).unwrap();
            assert_eq!(chunk.collider_tris, expected.collider_tris);
            assert_eq!(chunk.enabled_script_refs, expected.enabled_script_refs);
            assert_eq!(chunk.enabled_script_refs, if enabled == 0 { vec![] } else { vec![enabled] });
            assert_eq!(chunk.markers[0].linked_ref_id, Some(linked));
            let refs = |c: &CellChunk| {
                c.batches
                    .iter()
                    .map(|b| (b.material.visibility_ref, b.indices.len(), b.vertices.len()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(refs(&chunk), refs(&expected));
        }

        let _ = fs::remove_file(&obstm_path);
    }
}
