//! Compact binary serializer & instant loader for pre-baked scenes (`cells/<key>.obcell`).
//!
//! Stores static `MeshBatch`es (with snorm8 normals and u16 indices whenever `verts <= 65535`),
//! `PointLight`s, `DoorInstance`s, skinned `ActorInstance`s, `WorldItemInstance`s,
//! `ContainerInstance`s, `WaterPlane`, `TerrainHeightMap`, pre-built `SpatialCollider` grid,
//! `CameraSpawn`, and `SceneStats`.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use flate2::write::ZlibEncoder;
use flate2::{Compression, Decompress, FlushDecompress};

use openbryo_formats::esm::{
    FurnitureKind, LockData, NavMeshExtConn, NavMeshRecord, NavMeshTriangle,
};
use openbryo_formats::nif::{NifSkeleton, SkeletonNode};
use openbryo_formats::{FormatError, Result};
use openbryo_world::actors::{
    ActorInstance, ActorRaidRole, ActorSkinRig, FactionGroup, SkinBatchRig,
};
use openbryo_world::physics::{ColliderTri, SpatialCollider};
use openbryo_world::scene::{
    ActivatorInstance, CameraSpawn, ContainerInstance, DoorCellTarget, DoorInstance,
    FurnitureInstance, PointLight, Scene, SceneMarker, SceneStats, TargetBottleInstance,
    TerminalInstance, TriggerVolume, WaterPlane, WorldItemInstance,
};
use openbryo_world::terrain::TerrainHeightMap;
use openbryo_world::{AlphaMode, MeshBatch, Vertex};

use crate::binio::{BinReader, BinWriter};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBCELL_MAGIC: &[u8; 8] = b"OBCEL01\0";
/// On-disk zlib-compressed `.obcell` v9 envelope: `b"OBC9"` + `u32` uncompressed byte length + zlib stream.
pub const OBCELL_ZLIB_MAGIC: &[u8; 4] = b"OBC9";

/// Encode a full `Scene` into compact zlib-compressed `.obcell` v9 bytes (`OBC9` envelope).
pub fn encode_scene(scene: &Scene) -> Vec<u8> {
    let raw = encode_scene_raw(scene);
    let mut enc = ZlibEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::default());
    let _ = enc.write_all(&raw);
    let compressed = enc.finish().unwrap_or_else(|_| raw.clone());
    let mut out = Vec::with_capacity(8 + compressed.len());
    out.extend_from_slice(OBCELL_ZLIB_MAGIC);
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&compressed);
    out
}

/// Encode a full `Scene` into uncompressed inner `.obcell` bytes (used internally & for size comparison).
pub fn encode_scene_raw(scene: &Scene) -> Vec<u8> {
    let mut w = BinWriter::with_capacity(4 * 1024 * 1024);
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

    // Static batches
    write_mesh_batches(&mut w, &scene.batches);

    // Point lights
    w.write_u32(scene.point_lights.len() as u32);
    for pl in &scene.point_lights {
        w.write_vec3(pl.pos);
        w.write_f32x3(pl.color);
        w.write_f32(pl.radius);
        w.write_f32(pl.intensity);
        w.write_bool(pl.flicker);
        w.write_f32(pl.phase);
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
        w.write_bool(a.hostile_by_default);
        w.write_u8(a.faction.as_u8());
        w.write_bool(a.has_ranged_weapon);
        w.write_u8(a.raid_role.as_u8());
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
        write_mesh_batches(&mut w, &a.batches);
        write_opt_skin_rig(&mut w, a.skin_rig.as_ref());
    }

    // Loose pickable world items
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
        w.write_str(&tb.name);
        w.write_vec3(tb.pos);
        w.write_aabb(&tb.aabb);
        write_mesh_batches(&mut w, &tb.batches);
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

    // SpatialCollider (terrain heightfield + solid triangles + pre-built 2D spatial grid)
    write_collider(&mut w, &scene.collider);

    // Stats
    write_stats(&mut w, &scene.stats);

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

/// Decode `.obcell` bytes (transparently inflating `OBC9` zlib-compressed v9 files with a
/// single pre-sized allocation) back into a complete `Scene` ready for physics & GPU upload.
pub fn decode_scene(bytes: &[u8]) -> Result<Scene> {
    if bytes.len() >= 8 && &bytes[0..4] == OBCELL_ZLIB_MAGIC {
        let uncomp_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        if uncomp_len == 0 || uncomp_len > 256 * 1024 * 1024 {
            return Err(FormatError::InvalidData(format!(
                "invalid OBC9 uncompressed size {uncomp_len}"
            )));
        }
        let mut raw = Vec::with_capacity(uncomp_len);
        let mut dec = Decompress::new(true);
        dec.decompress_vec(&bytes[8..], &mut raw, FlushDecompress::Finish)
            .map_err(|e| FormatError::InvalidData(format!("OBC9 zlib inflate failed: {e}")))?;
        return decode_scene_raw(&raw);
    }
    decode_scene_raw(bytes)
}

fn decode_scene_raw(bytes: &[u8]) -> Result<Scene> {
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

    let water = if r.read_u8()? != 0 {
        Some(WaterPlane {
            height: r.read_f32()?,
            min_x: r.read_f32()?,
            max_x: r.read_f32()?,
            min_y: r.read_f32()?,
            max_y: r.read_f32()?,
        })
    } else {
        None
    };

    let batches = read_mesh_batches(&mut r)?;

    let pl_len = r.read_u32()? as usize;
    let mut point_lights = Vec::with_capacity(pl_len);
    for _ in 0..pl_len {
        point_lights.push(PointLight {
            pos: r.read_vec3()?,
            color: r.read_f32x3()?,
            radius: r.read_f32()?,
            intensity: r.read_f32()?,
            flicker: r.read_bool()?,
            phase: r.read_f32()?,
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
        let hostile_by_default = r.read_bool()?;
        let faction = FactionGroup::from_u8(r.read_u8()?);
        let has_ranged_weapon = r.read_bool()?;
        let raid_role = ActorRaidRole::from_u8(r.read_u8()?);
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
        let abatches = read_mesh_batches(&mut r)?;
        let skin_rig = read_opt_skin_rig(&mut r)?;
        actors.push(ActorInstance {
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
            hostile_by_default,
            faction,
            has_ranged_weapon,
            raid_role,
            loot_items,
            transform,
            local_aabb,
            local_height,
            aabb,
            triangle_count,
            phase,
            batches: abatches,
            skin_rig,
        });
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
        let ibatches = read_mesh_batches(&mut r)?;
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
        });
    }

    let tb_len = r.read_u32()? as usize;
    let mut target_bottles = Vec::with_capacity(tb_len);
    for _ in 0..tb_len {
        target_bottles.push(TargetBottleInstance {
            form_id: r.read_u32()?,
            name: r.read_str()?,
            pos: r.read_vec3()?,
            aabb: r.read_aabb()?,
            batches: read_mesh_batches(&mut r)?,
        });
    }

    let nav_len = r.read_u32()? as usize;
    let mut navmeshes = Vec::with_capacity(nav_len);
    for _ in 0..nav_len {
        let form_id = r.read_u32()?;
        let version = r.read_u32()?;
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
        navmeshes.push(NavMeshRecord {
            form_id,
            version,
            cell_id,
            vertices,
            triangles,
            external_conns,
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

    let collider = read_collider(&mut r)?;
    let stats = read_stats(&mut r)?;

    Ok(Scene {
        name,
        display_name,
        cell_form_id,
        cell_owner_id,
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
        water,
        collider,
        default_camera,
        stats,
    })
}

pub fn read_scene_file<P: AsRef<Path>>(path: P) -> Result<Scene> {
    let bytes = fs::read(path.as_ref())?;
    decode_scene(&bytes)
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
            src_positions,
            src_normals,
            bone_indices,
            bone_weights,
        });
    }
    Ok(Some(ActorSkinRig {
        skeleton_path,
        skeleton,
        batch_rigs,
    }))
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
        });
    }
    Ok(out)
}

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
mod tests {
    use super::*;
    use openbryo_formats::math::{Aabb, Vec3};

    #[test]
    fn obcell_scene_roundtrip_preserves_geometry_collider_and_doors() {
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
        };
        let scene = Scene {
            name: "TestCell".into(),
            display_name: "Test Cell".into(),
            cell_form_id: Some(0x100),
            cell_owner_id: Some(0x0010_4C78),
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
                flicker: false,
                phase: 0.5,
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
            }],
            target_bottles: Vec::new(),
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
                external_conns: Vec::new(),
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
            building_footprints: vec![[-100.0, -100.0, 200.0, 200.0]],
            water: None,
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
        };

        let bytes = encode_scene(&scene);
        let raw_bytes = encode_scene_raw(&scene);
        assert_eq!(&bytes[0..4], OBCELL_ZLIB_MAGIC, "v9 .obcell must carry OBC9 magic");
        let stored_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        assert_eq!(stored_len, raw_bytes.len());
        let dec = decode_scene(&bytes).unwrap();
        assert_eq!(dec.name, "TestCell");
        assert_eq!(dec.batches.len(), 1);
        assert_eq!(dec.batches[0].indices, vec![0, 1, 2]);
        assert_eq!(dec.doors.len(), 1);
        assert_eq!(dec.doors[0].dest_cell_name, "Goodsprings");
        assert_eq!(dec.doors[0].lock.unwrap().level, 50);
        assert_eq!(dec.cell_owner_id, Some(0x0010_4C78));
        assert_eq!(dec.world_items.len(), 1);
        assert_eq!(dec.world_items[0].owner_id, Some(0x0010_4C78));
        assert_eq!(dec.activators.len(), 2);
        assert!(dec.activators[0].is_vigor_tester());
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
            building_footprints: Vec::new(),
            water: None,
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
}
