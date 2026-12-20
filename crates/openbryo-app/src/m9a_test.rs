//! Milestone M9a E2E verification (`--test-m9a`).
//!
//! Verifies:
//! 1. Havok `bhk*` collision parsing & `BSFurnitureMarker` extraction on live FNV NIFs
//!    (exact `HAVOK_TO_NIF = 6.999125` alignment, 0 NaN/Inf, `Fallout3Layer` filtering, bulk scan).
//! 2. Pack schema v22 `statics.obstm` + `.obcell` roundtrip preserving `has_bhk`, Havok triangles,
//!    material tags, and `swing_doors` (plus backward-compatibility with legacy Pack v20 `.obstm`/`.obcell`).
//! 3. Physics controller hygiene: 38° slope climb (no snag), 75° steep terrain rejection, multi-point
//!    uncrouch headroom & step-snap ceiling block, exact capsule-segment vs thin horizontal bar,
//!    fall damage calculation & landing velocity, `set_ref_disabled` O(1) toggle, oversized triangle
//!    (`>64` cells) hit, visited-triangle dedup & material tag queries.
//! 4. Water & swimming: `Scene::water_at`, hysteresis (enter >= 68, exit < 56), 3D swim vertical
//!    control, breath drain/drowning (`25 + 3 * END`), and `WATR` damage flag.
//! 5. Unified facing & walking `Look`/`SayTo` head-tracking: humanoid vs creature `actor_facing_yaw_rad`
//!    / `actor_forward_xy` roundtrip, combat target facing alignment, walking & seated NPCs preserving
//!    root `yaw_rad` while turning `head_yaw_rad` with verified sign against `skeleton.nif`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{EsmIndex, WatrRecord, IMPACT_MAT_METAL, IMPACT_MAT_WOOD};
use openbryo_formats::kf::parse_kf;
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::nif::{
    havok_material_to_impact, is_solid_world_layer, parse_nif, parse_nif_skeleton, HAVOK_TO_NIF,
};
use openbryo_pack::obcell::{decode_scene_with_statics, encode_scene_with_statics};
use openbryo_pack::obstm::{
    StaticCollisionTri, StaticMesh, StaticMeshInstance, StaticMeshPack, StaticMeshWriter,
};
use openbryo_pack::runtime::PackedDataset;
use openbryo_pack::PACK_SCHEMA_VERSION;
use openbryo_world::actors::ActorInstance;
use openbryo_world::physics::{
    compute_fall_damage, MoveInput, PlayerController, SpatialCollider, PLAYER_RADIUS,
    PLAYER_STAND_HEIGHT,
};
use openbryo_world::radiant::{
    actor_facing_yaw_rad, actor_forward_xy, apply_actor_gaze_toward, wrap_angle_rad,
};
use openbryo_world::rpg::{
    step_actors_ai, ActorAiState, ActorRuntime, RpgState,
};
use openbryo_world::scene::{
    load_scene_cached, CameraSpawn, CellTarget, NifCache, Scene, SceneStats, SwingDoorInstance,
    WaterPlane,
};
use openbryo_world::terrain::TerrainHeightMap;
use openbryo_world::{AlphaMode, MeshBatch, Vertex};

fn add_quad(col: &mut SpatialCollider, a: Vec3, b: Vec3, c: Vec3, d: Vec3, mat: u8, rid: u32) {
    col.add_triangle_tagged(a, b, c, mat, rid);
    col.add_triangle_tagged(a, c, d, mat, rid);
}

fn empty_scene(collider: SpatialCollider) -> Scene {
    Scene {
        name: "M9aTest".into(),
        display_name: "M9aTest".into(),
        cell_form_id: Some(0x100),
        cell_owner_id: None,
        encounter_zone_id: None,
        acoustic_space_id: None,
        is_interior: true,
        sun_dir: Vec3::Z,
        sun_color: [1.0; 3],
        ambient_color: [0.5; 3],
        sky_color: [0.5; 3],
        ground_color: [0.3; 3],
        fog_color: [0.5; 3],
        fog_near: 1000.0,
        fog_far: 5000.0,
        batches: Vec::new(),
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
        water: None,
        extra_water_planes: Vec::new(),
        collider,
        default_camera: CameraSpawn {
            pos: Vec3::ZERO,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
        },
        stats: SceneStats::default(),
    }
}

fn make_test_actor(fid: u32, pos: Vec3, is_creature: bool, _hostile: bool) -> ActorInstance {
    ActorInstance {
        form_id: fid,
        base_id: fid,
        race_id: None,
        name: format!("Actor_{fid}"),
        edid: format!("Actor_{fid}"),
        is_creature,
        is_female: false,
        services: 0,
        max_hp: 100.0,
        attack_damage: 10.0,
        dt: 0.0,
        has_ranged_weapon: false, equipped_weapon_id: None, initially_dead: false,
        loot_items: Vec::new(),
        transform: Transform {
            translation: pos,
            rotation: Mat3::IDENTITY,
            scale: 1.0,
        },
        local_aabb: Aabb {
            min: Vec3::new(-20.0, -20.0, 0.0),
            max: Vec3::new(20.0, 20.0, if is_creature { 60.0 } else { 124.0 }),
        },
        local_height: if is_creature { 60.0 } else { 124.0 },
        aabb: Aabb {
            min: pos.add(Vec3::new(-20.0, -20.0, 0.0)),
            max: pos.add(Vec3::new(20.0, 20.0, if is_creature { 60.0 } else { 124.0 })),
        },
        triangle_count: 0,
        phase: 0.0,
        batches: Vec::new(),
        skin_rig: None,
    }
}

pub fn run_test_m9a(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    _data_dir: &Path,
) -> Result<(), String> {
    let t0 = Instant::now();
    println!("=== Milestone M9a E2E Verification ===");

    // 1. Constants & layer/material helpers
    if (HAVOK_TO_NIF - 6.999125).abs() > 1e-5 {
        return Err(format!("unexpected HAVOK_TO_NIF={HAVOK_TO_NIF}"));
    }
    for solid in [0u8, 1, 2, 3, 9, 10, 13, 17, 26, 27, 28, 32] {
        if !is_solid_world_layer(solid) {
            return Err(format!("expected Fallout3Layer {solid} to be solid"));
        }
    }
    for nonsolid in [4u8, 5, 6, 7, 8, 11, 12, 15, 19, 25, 30, 38] {
        if is_solid_world_layer(nonsolid) {
            return Err(format!("expected Fallout3Layer {nonsolid} to be non-solid"));
        }
    }
    if havok_material_to_impact(5) != IMPACT_MAT_METAL || havok_material_to_impact(9) != IMPACT_MAT_WOOD {
        return Err("havok_material_to_impact mismatch for metal/wood".into());
    }
    println!("[PASS] 1. HAVOK_TO_NIF, Fallout3Layer filtering, HavokMaterial mapping");

    // 2. Pack v22 statics.obstm + .obcell roundtrip (and optional v5.0.4 legacy pack compat)
    if PACK_SCHEMA_VERSION < 22 {
        return Err(format!("expected PACK_SCHEMA_VERSION >= 22, got {PACK_SCHEMA_VERSION}"));
    }
    let tmp_obstm = std::env::temp_dir().join("openbryo_m9a_roundtrip.obstm");
    let _ = fs::remove_file(&tmp_obstm);
    {
        let mut writer = StaticMeshWriter::create(&tmp_obstm).map_err(|e| format!("obstm create: {e}"))?;
        let vis_aabb = Aabb {
            min: Vec3::new(-50.0, -50.0, 0.0),
            max: Vec3::new(50.0, 50.0, 10.0),
        };
        // Intentionally empty visual collision (AlphaTest) to prove collider comes from Havok `collision_tris`!
        let vis_batch = MeshBatch {
            vertices: vec![
                Vertex { pos: [-50.0, -50.0, 99.0], normal: [0.0, 0.0, 1.0], uv: [0.0, 0.0], color: [255; 4] },
                Vertex { pos: [50.0, -50.0, 99.0], normal: [0.0, 0.0, 1.0], uv: [1.0, 0.0], color: [255; 4] },
                Vertex { pos: [0.0, 50.0, 99.0], normal: [0.0, 0.0, 1.0], uv: [0.5, 1.0], color: [255; 4] },
            ],
            indices: vec![0, 1, 2],
            texture_path: None,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            layer: 0,
            aabb: vis_aabb,
            max_draw_dist: 0.0,
            material: openbryo_world::MaterialProps::default(),
        };
        let sm = StaticMesh {
            aabb: vis_aabb,
            batches: vec![vis_batch],
            has_bhk: true,
            collision_tris: vec![
                StaticCollisionTri {
                    verts: [
                        Vec3::new(-50.0, -50.0, 0.0),
                        Vec3::new(50.0, -50.0, 0.0),
                        Vec3::new(50.0, 50.0, 0.0),
                    ],
                    material: 9, // Wood
                },
                StaticCollisionTri {
                    verts: [
                        Vec3::new(-50.0, -50.0, 0.0),
                        Vec3::new(50.0, 50.0, 0.0),
                        Vec3::new(-50.0, 50.0, 0.0),
                    ],
                    material: 5, // Metal
                },
            ],
        };
        let mid = writer.push_mesh("meshes\\test\\floor.nif".into(), 0, &sm).map_err(|e| e.to_string())?;
        assert_eq!(mid, 0);
        // Also test `has_bhk = true` with 0 solid tris (must NOT fall back to visual!)
        let sm_empty_bhk = StaticMesh {
            aabb: vis_aabb,
            batches: sm.batches.clone(),
            has_bhk: true,
            collision_tris: Vec::new(),
        };
        let _ = writer.push_mesh("meshes\\test\\clutter.nif".into(), 0, &sm_empty_bhk).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    let pack = StaticMeshPack::open(&tmp_obstm).map_err(|e| format!("obstm open: {e}"))?;
    let mut sc = empty_scene(SpatialCollider::default());
    sc.swing_doors.push(SwingDoorInstance {
        refr_form_id: 0x0012_3456,
        base_id: 0x0000_7777,
        name: "Test Door".into(),
        pos: Vec3::new(10.0, 20.0, 0.0),
        rot: [0.0, 0.0, 1.5],
        rot_z: 1.5,
        scale: 1.0,
        open_duration: 0.85,
        aabb: Aabb { min: Vec3::new(0.0, 0.0, 0.0), max: Vec3::new(20.0, 40.0, 120.0) },
        open_sound_path: Some("sound\\fx\\drs\\open.wav".into()),
        close_sound_path: Some("sound\\fx\\drs\\close.wav".into()),
        lock: None,
        owner_id: None,
        is_open: false,
        open_progress: 0.0,
        parts: Vec::new(),
    });
    let instances = vec![
        StaticMeshInstance {
            mesh_id: 0,
            refr_form_id: 0x0012_3456,
            pos: [0.0, 0.0, 0.0],
            rot: [0.0, 0.0, 0.0],
            scale: 1.0,
            lod_tier: 0,
            collidable: true,
            initially_disabled: false,
        },
        StaticMeshInstance {
            mesh_id: 1,
            refr_form_id: 0x0012_3457,
            pos: [200.0, 0.0, 0.0],
            rot: [0.0, 0.0, 0.0],
            scale: 1.0,
            lod_tier: 0,
            collidable: true,
            initially_disabled: false,
        },
    ];
    let encoded = encode_scene_with_statics(&sc, &instances, None, &[]);
    let decoded = decode_scene_with_statics(&encoded, Some(&pack)).map_err(|e| format!("obcell decode: {e}"))?;
    let _ = fs::remove_file(&tmp_obstm);
    if decoded.collider.triangle_count() != 2 {
        return Err(format!("expected 2 bhk collider tris (not visual fallback), got {}", decoded.collider.triangle_count()));
    }
    let mats: Vec<u8> = decoded.collider.raw_triangles().iter().map(|t| t.havok_material).collect();
    if mats != vec![9, 5] {
        return Err(format!("expected preserved materials [9, 5], got {mats:?}"));
    }
    if decoded.collider.raw_triangles()[0].v0.z.abs() > 0.1 {
        return Err("decoded collider used visual z=99 instead of bhk z=0".into());
    }
    if decoded.swing_doors.len() != 1 || decoded.swing_doors[0].refr_form_id != 0x0012_3456 {
        return Err("swing_doors roundtrip failed".into());
    }
    if let Some(ds) = packed {
        let ver = ds.manifest().version;
        let entry = ds
            .find_cell_for_target("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .ok_or_else(|| format!("packed v{ver} missing GSDocMitchellHouse"))?;
        let doc = ds
            .load_scene_entry(entry)
            .map_err(|e| format!("packed compat load failed (v{ver}): {e}"))?;
        if doc.collider.triangle_count() == 0 {
            return Err("legacy packed GSDocMitchellHouse had 0 collider triangles".into());
        }
        println!("[PASS] 2. Pack v22 obstm/obcell roundtrip + legacy Pack v{ver} compat ({} tris)", doc.collider.triangle_count());
    } else {
        println!("[PASS] 2. Pack v22 obstm/obcell roundtrip (bhk + materials + swing_doors, no visual fallback)");
    }

    // 3. Physics controller hygiene
    {
        // 3a. 38° walkable ramp (normal.z = cos(38°) = 0.788 >= 0.65)
        let mut col = SpatialCollider::default();
        add_quad(&mut col, Vec3::new(-200.0, -200.0, 0.0), Vec3::new(200.0, -200.0, 0.0), Vec3::new(200.0, 0.0, 0.0), Vec3::new(-200.0, 0.0, 0.0), 9, 0);
        let ramp_rise = 200.0 * 38.0_f32.to_radians().tan();
        add_quad(&mut col, Vec3::new(-200.0, 0.0, 0.0), Vec3::new(200.0, 0.0, 0.0), Vec3::new(200.0, 200.0, ramp_rise), Vec3::new(-200.0, 200.0, ramp_rise), 0, 0);
        let mut pl = PlayerController::spawn_grounded(Vec3::new(0.0, -60.0, 10.0), 0.0, 0.0, true, true, &col);
        if pl.ground_material != 9 {
            return Err(format!("expected wood material 9, got {}", pl.ground_material));
        }
        for _ in 0..80 {
            pl.step(1.0 / 60.0, MoveInput { forward: 1.0, ..Default::default() }, true, &col);
        }
        if pl.foot_pos.y < 100.0 || pl.foot_pos.z < 70.0 {
            return Err(format!("snagged on 38° ramp: pos={:?}", pl.foot_pos));
        }

        // 3b. Steep 75° terrain rejected by ground_height_below
        let mut tcells = HashMap::new();
        let mut heights = vec![0.0f32; 33 * 33];
        for y in 0..33 {
            for x in 0..33 {
                // Step 128u wide, rise 500u => atan(500/128) = 75.6°
                heights[y * 33 + x] = (x as f32) * 500.0;
            }
        }
        tcells.insert((0, 0), heights);
        let mut tcol = SpatialCollider::default();
        tcol.set_terrain(TerrainHeightMap::from_cells(tcells));
        if tcol.ground_height_below(640.0, 640.0, 10000.0, 10000.0).is_some() {
            return Err("steep 75° terrain was accepted as walkable".into());
        }

        // 3c. Uncrouch headroom block (ceiling at z=100 < PLAYER_STAND_HEIGHT=120)
        let mut ccol = SpatialCollider::default();
        add_quad(&mut ccol, Vec3::new(-100.0, -100.0, 0.0), Vec3::new(100.0, -100.0, 0.0), Vec3::new(100.0, 100.0, 0.0), Vec3::new(-100.0, 100.0, 0.0), 0, 0);
        add_quad(&mut ccol, Vec3::new(-100.0, 100.0, 100.0), Vec3::new(100.0, 100.0, 100.0), Vec3::new(100.0, -100.0, 100.0), Vec3::new(-100.0, -100.0, 100.0), 0, 0);
        let mut cpl = PlayerController::spawn_grounded(Vec3::new(0.0, 0.0, 5.0), 0.0, 0.0, true, true, &ccol);
        cpl.step(1.0 / 60.0, MoveInput { crouch: true, ..Default::default() }, true, &ccol);
        if !cpl.crouching { return Err("player failed to crouch".into()); }
        cpl.step(1.0 / 60.0, MoveInput { crouch: false, ..Default::default() }, true, &ccol);
        if !cpl.crouching { return Err("player uncrouched through z=100 low ceiling".into()); }
        // Multi-point check: offset ceiling hitting only +X edge at +14u
        let mut mcol = SpatialCollider::default();
        add_quad(&mut mcol, Vec3::new(-100.0, -100.0, 0.0), Vec3::new(100.0, -100.0, 0.0), Vec3::new(100.0, 100.0, 0.0), Vec3::new(-100.0, 100.0, 0.0), 0, 0);
        add_quad(&mut mcol, Vec3::new(12.0, 100.0, 100.0), Vec3::new(80.0, 100.0, 100.0), Vec3::new(80.0, -100.0, 100.0), Vec3::new(12.0, -100.0, 100.0), 0, 0);
        let mut mpl = PlayerController::spawn_grounded(Vec3::new(0.0, 0.0, 5.0), 0.0, 0.0, true, true, &mcol);
        mpl.step(1.0 / 60.0, MoveInput { crouch: true, ..Default::default() }, true, &mcol);
        mpl.step(1.0 / 60.0, MoveInput { crouch: false, ..Default::default() }, true, &mcol);
        if !mpl.crouching { return Err("multi-point uncrouch missed overhanging ceiling at +X".into()); }

        // 3d. Step-snap ceiling block (step up 20u under z=125 ceiling < 140)
        let mut scol = SpatialCollider::default();
        add_quad(&mut scol, Vec3::new(-100.0, -100.0, 0.0), Vec3::new(100.0, -100.0, 0.0), Vec3::new(100.0, 0.0, 0.0), Vec3::new(-100.0, 0.0, 0.0), 0, 0);
        add_quad(&mut scol, Vec3::new(-100.0, 0.0, 20.0), Vec3::new(100.0, 0.0, 20.0), Vec3::new(100.0, 100.0, 20.0), Vec3::new(-100.0, 100.0, 20.0), 0, 0);
        add_quad(&mut scol, Vec3::new(-100.0, 100.0, 125.0), Vec3::new(100.0, 100.0, 125.0), Vec3::new(100.0, -20.0, 125.0), Vec3::new(-100.0, -20.0, 125.0), 0, 0);
        let mut spl = PlayerController::spawn_grounded(Vec3::new(0.0, -10.0, 2.0), 0.0, 0.0, true, true, &scol);
        spl.foot_pos.y = 5.0; // over step, ceiling at 125 blocks snapping up from 0 to 20
        spl.step(1.0 / 60.0, MoveInput::default(), true, &scol);
        if spl.foot_pos.z > 5.0 {
            return Err(format!("step-snap pierced low ceiling: z={}", spl.foot_pos.z));
        }

        // 3e. Exact capsule-segment vs thin horizontal bar at y=40, z=54..55
        let mut bcol = SpatialCollider::default();
        add_quad(&mut bcol, Vec3::new(-100.0, 40.0, 54.0), Vec3::new(100.0, 40.0, 54.0), Vec3::new(100.0, 40.0, 55.0), Vec3::new(-100.0, 40.0, 55.0), 5, 0);
        let pushed = bcol.resolve_capsule_horizontal(Vec3::new(0.0, 30.0, 0.0), PLAYER_RADIUS, PLAYER_STAND_HEIGHT, 28.0);
        if pushed.y > 19.0 {
            return Err(format!("thin horizontal bar missed by capsule segment: pushed.y={}", pushed.y));
        }

        // 3f. Non-XTEL door set_ref_disabled toggle
        let mut dcol = SpatialCollider::default();
        add_quad(&mut dcol, Vec3::new(-100.0, 40.0, 0.0), Vec3::new(100.0, 40.0, 0.0), Vec3::new(100.0, 40.0, 120.0), Vec3::new(-100.0, 40.0, 120.0), 9, 0xDEAD_0001);
        let blocked = dcol.resolve_capsule_horizontal(Vec3::new(0.0, 30.0, 0.0), PLAYER_RADIUS, PLAYER_STAND_HEIGHT, 28.0);
        if blocked.y > 19.0 { return Err("closed door failed to block capsule".into()); }
        dcol.set_ref_disabled(0xDEAD_0001, true);
        let passed = dcol.resolve_capsule_horizontal(Vec3::new(0.0, 30.0, 0.0), PLAYER_RADIUS, PLAYER_STAND_HEIGHT, 28.0);
        if (passed.y - 30.0).abs() > 0.01 { return Err("disabled door still blocked capsule".into()); }
        dcol.set_ref_disabled(0xDEAD_0001, false);
        let reblocked = dcol.resolve_capsule_horizontal(Vec3::new(0.0, 30.0, 0.0), PLAYER_RADIUS, PLAYER_STAND_HEIGHT, 28.0);
        if reblocked.y > 19.0 { return Err("re-enabled door failed to block capsule".into()); }

        // 3g. Oversized triangle (> 64 * 128 = 8192) stored in large_tris & hit
        let mut lcol = SpatialCollider::default();
        lcol.add_triangle_tagged(Vec3::new(-6000.0, -6000.0, 50.0), Vec3::new(6000.0, -6000.0, 50.0), Vec3::new(0.0, 6000.0, 50.0), 5, 0);
        if lcol.large_triangle_count() != 1 {
            return Err("oversized triangle not recorded in large_tris".into());
        }
        let ghit = lcol.ground_height_below_with_mat(0.0, 0.0, 200.0, 300.0);
        if ghit.map(|(z, _, m)| (z, m)) != Some((50.0, 5)) {
            return Err(format!("oversized triangle ground miss: {ghit:?}"));
        }
        if lcol.raycast_hit_with_mat(Vec3::new(0.0, 0.0, 150.0), Vec3::new(0.0, 0.0, -1.0), 200.0).map(|x| x.3) != Some(5) {
            return Err("oversized triangle raycast miss".into());
        }

        // 3h. Fall damage curve + landing impact velocity
        if compute_fall_damage(340.0) != 0.0 || compute_fall_damage(550.0) != 0.0 {
            return Err("short fall incorrectly inflicted damage".into());
        }
        if compute_fall_damage(950.0) < 60.0 || compute_fall_damage(1250.0) < 150.0 {
            return Err("cliff fall damage too low".into());
        }
        let mut fcol = SpatialCollider::default();
        add_quad(&mut fcol, Vec3::new(-200.0, -200.0, 0.0), Vec3::new(200.0, -200.0, 0.0), Vec3::new(200.0, 200.0, 0.0), Vec3::new(-200.0, 200.0, 0.0), 0, 0);
        let mut fpl = PlayerController::spawn_grounded(Vec3::new(0.0, 0.0, 0.0), 0.0, 0.0, true, true, &fcol);
        fpl.foot_pos.z = 500.0;
        fpl.grounded = false;
        let mut peak_impact = 0.0f32;
        for _ in 0..120 {
            fpl.step(1.0 / 60.0, MoveInput::default(), true, &fcol);
            peak_impact = peak_impact.max(fpl.landed_impact_speed);
        }
        if peak_impact < 800.0 {
            return Err(format!("expected impact_speed > 800 from 500u drop, got {peak_impact}"));
        }
        println!("[PASS] 3. Physics hygiene (38° ramp, 75° cliff, uncrouch/step ceiling, capsule-bar, door toggle, large tri, fall={peak_impact:.0}u/s)");
    }

    // 4. Water & swimming
    {
        let mut wsc = empty_scene(SpatialCollider::default());
        wsc.water = Some(WaterPlane { height: 100.0, min_x: -500.0, max_x: 500.0, min_y: -500.0, max_y: 500.0, water_id: Some(1) });
        wsc.extra_water_planes.push(WaterPlane { height: 220.0, min_x: 0.0, max_x: 200.0, min_y: 0.0, max_y: 200.0, water_id: Some(2) });
        if wsc.water_at(50.0, 50.0).map(|w| w.height) != Some(220.0) {
            return Err("water_at did not return highest overlapping WaterPlane".into());
        }
        let mut wcol = SpatialCollider::default();
        add_quad(&mut wcol, Vec3::new(-500.0, -500.0, -200.0), Vec3::new(500.0, -500.0, -200.0), Vec3::new(500.0, 500.0, -200.0), Vec3::new(-500.0, 500.0, -200.0), 2, 0);
        let mut wpl = PlayerController::spawn_grounded(Vec3::new(0.0, 0.0, 35.0), 0.0, 0.0, true, true, &wcol);
        wpl.foot_pos.z = 35.0; // depth 65 < 68
        wpl.grounded = true;
        wpl.set_water_surface(Some((100.0, Some(1))));
        wpl.step(0.01, MoveInput::default(), false, &wcol);
        if wpl.is_swimming { return Err("entered swim too early at depth 65".into()); }
        wpl.foot_pos.z = 25.0; // depth 75 >= 68
        wpl.step(0.01, MoveInput::default(), false, &wcol);
        if !wpl.is_swimming { return Err("failed to enter swim at depth 75".into()); }
        wpl.foot_pos.z = 40.0; // depth 60 >= 56 -> hysteresis stays swimming
        wpl.step(0.01, MoveInput::default(), false, &wcol);
        if !wpl.is_swimming { return Err("swim hysteresis exited too early at depth 60".into()); }
        let z_before = wpl.foot_pos.z;
        for _ in 0..30 {
            wpl.step(1.0 / 30.0, MoveInput { crouch: true, ..Default::default() }, false, &wcol);
        }
        if wpl.foot_pos.z >= z_before - 20.0 || !wpl.is_underwater {
            return Err(format!("crouch-dive failed: z_before={z_before}, after={}, uw={}", wpl.foot_pos.z, wpl.is_underwater));
        }
        let z_deep = wpl.foot_pos.z;
        for _ in 0..20 {
            wpl.step(1.0 / 30.0, MoveInput { jump_pressed: true, ..Default::default() }, false, &wcol);
        }
        if wpl.foot_pos.z <= z_deep + 10.0 {
            return Err("jump swim-up failed".into());
        }
        wpl.foot_pos.z = 48.0; // depth 52 < 56 -> exit swim
        wpl.step(0.01, MoveInput::default(), false, &wcol);
        if wpl.is_swimming { return Err("failed to exit swim at depth 52".into()); }

        let mut rpg = RpgState::default();
        rpg.special[2] = 6; // END=6 -> 25 + 18 = 43s
        if (rpg.max_breath_secs() - 43.0).abs() > 1e-3 {
            return Err(format!("unexpected max_breath_secs={}", rpg.max_breath_secs()));
        }
        let watr = WatrRecord {
            form_id: 1, edid: "TestAcid".into(), full_name: String::new(), noise_tex: String::new(),
            opacity: 80, flags: 0x01, material: 8, ambient_sound_id: None, actor_effect_id: None,
            variant_ids: [None; 3], damage_per_sec: 12, shallow_color: [20, 70, 70, 255],
            deep_color: [10, 40, 40, 255], reflection_color: [0; 4], fog_near: 0.0, fog_far: 100.0,
        };
        if !watr.causes_damage() { return Err("WATR causes_damage flag mismatch".into()); }
        println!("[PASS] 4. Water & swimming (water_at, 68/56 hysteresis, 3D dive/rise, breath & WATR)");
    }

    // 5. Unified facing & walking/seated head-tracking
    {
        for is_creature in [false, true] {
            for k in 0..8 {
                let ang = (k as f32) * std::f32::consts::FRAC_PI_4;
                let (dx, dy) = (ang.cos(), ang.sin());
                let yaw = actor_facing_yaw_rad(dx, dy, is_creature);
                let (fx, fy) = actor_forward_xy(yaw, is_creature);
                if (fx - dx).hypot(fy - dy) > 1e-4 {
                    return Err(format!("facing roundtrip failed (creature={is_creature}, k={k})"));
                }
            }
        }
        // Combat target facing uses smooth `slerp_yaw_rad` toward `actor_facing_yaw_rad` for humanoids
        let hostile_npc = make_test_actor(10, Vec3::new(0.0, 0.0, 0.0), false, true);
        let rpg0 = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&[hostile_npc.clone()], &rpg0);
        // M12: hostility is faction/script driven; this synthetic actor has no FACT data, so put it
        // in combat with the player the way `StartCombat Player` does.
        rts[0].combat_target = Some(openbryo_world::script::PLAYER_REF_ID);
        for _ in 0..6 {
            let _ = step_actors_ai(
                0.05,
                Vec3::new(0.0, 200.0, 0.0),
                0.0,
                &[hostile_npc.clone()],
                &mut rts,
                &SpatialCollider::default(),
            );
        }
        let expected_yaw = actor_facing_yaw_rad(0.0, 200.0, false);
        if wrap_angle_rad(rts[0].yaw_rad - expected_yaw).abs() > 1e-3 {
            return Err(format!("combat humanoid yaw mismatch: got {}, expected {}", rts[0].yaw_rad, expected_yaw));
        }

        // Walking NPC with Look target to its RIGHT (+X when walking North +Y) keeps root yaw & turns head +
        let walk_yaw = actor_facing_yaw_rad(0.0, 1.0, false);
        rts[0].state = ActorAiState::Walk;
        rts[0].yaw_rad = walk_yaw;
        rts[0].head_yaw_rad = 0.0;
        for _ in 0..20 {
            apply_actor_gaze_toward(&mut rts[0], &hostile_npc, Vec3::new(200.0, 100.0, 104.0), 0.05, 6.0);
            rts[0].slew_head_gaze(0.05);
        }
        if wrap_angle_rad(rts[0].yaw_rad - walk_yaw).abs() > 1e-4 {
            return Err(format!("walking NPC root yaw drifted under Look: {} -> {}", walk_yaw, rts[0].yaw_rad));
        }
        if rts[0].head_yaw_rad <= 0.3 {
            return Err(format!("walking NPC head_yaw_rad should be positive (look RIGHT), got {}", rts[0].head_yaw_rad));
        }
        // Target to LEFT (-X) -> head_yaw_rad < 0
        for _ in 0..25 {
            apply_actor_gaze_toward(&mut rts[0], &hostile_npc, Vec3::new(-200.0, 100.0, 104.0), 0.05, 6.0);
            rts[0].slew_head_gaze(0.05);
        }
        if rts[0].head_yaw_rad >= -0.3 || wrap_angle_rad(rts[0].yaw_rad - walk_yaw).abs() > 1e-4 {
            return Err(format!("walking NPC left gaze failed: yaw={}, head={}", rts[0].yaw_rad, rts[0].head_yaw_rad));
        }
        // Seated NPC keeps root yaw locked
        rts[0].state = ActorAiState::Sit;
        rts[0].yaw_rad = walk_yaw;
        apply_actor_gaze_toward(&mut rts[0], &hostile_npc, Vec3::new(300.0, 0.0, 104.0), 0.1, 6.0);
        if wrap_angle_rad(rts[0].yaw_rad - walk_yaw).abs() > 1e-4 {
            return Err("seated NPC root yaw spun during gaze".into());
        }
        // Idle NPC with target >42° away pivots root yaw toward target
        rts[0].state = ActorAiState::Idle;
        rts[0].yaw_rad = walk_yaw;
        apply_actor_gaze_toward(&mut rts[0], &hostile_npc, Vec3::new(300.0, 0.0, 104.0), 0.1, 6.0);
        if wrap_angle_rad(rts[0].yaw_rad - walk_yaw).abs() < 0.2 {
            return Err("idle NPC failed to pivot root yaw when target >42° away".into());
        }

        // Verify skeleton.nif Bip01 Head turn sign when raw BSA is available
        if let (Ok(skel_bytes), Ok(kf_bytes)) = (
            vfs.read("meshes\\characters\\_male\\skeleton.nif"),
            vfs.read("meshes\\characters\\_male\\locomotion\\mtidle.kf")
                .or_else(|_| vfs.read("meshes\\characters\\_male\\locomotion\\male\\mtforward.kf"))
                .or_else(|_| vfs.read("meshes\\characters\\_male\\mtidle.kf")),
        ) {
            let skel = parse_nif_skeleton(&skel_bytes).map_err(|e| format!("skel parse: {e}"))?;
            let clip = parse_kf(&kf_bytes).map_err(|e| format!("kf parse: {e}"))?;
            let (base_b, _) = skel.evaluate_with_kf_lip(&clip, 0.0, true, 0.0, 0.0, 0.0, 0.0, 0.0);
            let (right_b, _) = skel.evaluate_with_kf_lip(&clip, 0.0, true, 0.0, 0.5, 0.0, 0.0, 0.0);
            if let (Some(h0), Some(h1)) = (base_b.get("bip01 head"), right_b.get("bip01 head")) {
                // Bip01 Head local +Y is face forward; turning RIGHT (CW from above) reduces cross_z(f0, f1) < 0!
                let f0 = h0.rotation.mul_vec3(Vec3::Y);
                let f1 = h1.rotation.mul_vec3(Vec3::Y);
                let cross_z = f0.x * f1.y - f0.y * f1.x;
                if cross_z >= -0.05 {
                    return Err(format!("skeleton.nif Bip01 Head +yaw did not turn CW/RIGHT: cross_z={cross_z:.4}"));
                }
                println!("[PASS] 5. Facing & head-tracking (verified skeleton.nif Bip01 Head CW cross_z={cross_z:.3})");
            } else {
                println!("[PASS] 5. Facing & head-tracking (skeleton.nif had no Bip01 Head)");
            }
        } else {
            println!("[PASS] 5. Facing & head-tracking (synthetic + combat + walk/sit/idle gaze)");
        }
    }

    // 6. Live FNV NIF `bhk*` & `BSFurnitureMarker` + scene audit (Raw VFS mode)
    if vfs.exists("meshes\\clutter\\toys\\ball01.nif") {
        let check_nif = |path: &str, expect_bhk: bool| -> Result<(usize, usize, Aabb, Aabb), String> {
            let bytes = vfs.read(path).map_err(|e| format!("read {path}: {e}"))?;
            let nif = parse_nif(&bytes).map_err(|e| format!("parse {path}: {e}"))?;
            if expect_bhk && !nif.has_bhk {
                return Err(format!("{path} expected has_bhk=true"));
            }
            let mut va = Aabb::EMPTY;
            for m in &nif.meshes {
                for &p in &m.positions {
                    va.expand(p);
                }
            }
            let mut ca = Aabb::EMPTY;
            for ct in &nif.collisions {
                for v in ct.verts {
                    if !(v.x.is_finite() && v.y.is_finite() && v.z.is_finite()) {
                        return Err(format!("{path} emitted non-finite collision vertex"));
                    }
                    ca.expand(v);
                }
            }
            Ok((nif.collisions.len(), nif.furniture_markers.len(), va, ca))
        };

        let (ball_n, _, ball_v, ball_c) = check_nif("meshes\\clutter\\toys\\ball01.nif", true)?;
        let ball_vr = (ball_v.max.x - ball_v.min.x) * 0.5;
        let ball_cr = (ball_c.max.x - ball_c.min.x) * 0.5;
        if ball_n == 0 || (ball_vr - ball_cr).abs() > 1.5 {
            return Err(format!("ball01 scale mismatch: vis_r={ball_vr:.2}, col_r={ball_cr:.2}"));
        }

        let (sign_n, _, sign_v, sign_c) = check_nif("meshes\\clutter\\deathclaw_sign\\nv_deathclawsign.nif", true)?;
        let (crate_n, _, crate_v, crate_c) = check_nif("meshes\\architecture\\nellis afb\\nvnelliscrate.nif", true)?;
        let (anvil_n, anvil_fm, anvil_v, anvil_c) = check_nif("meshes\\clutter\\junk\\anvil01.nif", true)?;
        let (raider_n, _, _, _) = check_nif("meshes\\armor\\raiderarmor01\\m\\go.nif", true)?;
        let (shack_n, _, shack_v, shack_c) = check_nif("meshes\\architecture\\goodsprings\\nv_shackvictor.nif", true)?;
        let (bus_n, _, bus_v, bus_c) = check_nif("meshes\\architecture\\freeside\\ramshacklebusdoor02.nif", true)?;
        if anvil_fm < 1 {
            return Err("anvil01.nif missing BSFurnitureMarker".into());
        }
        if vfs.exists("meshes\\dlc04\\furniture\\dlc04boardwalkbench02.nif") {
            let b = parse_nif(&vfs.read("meshes\\dlc04\\furniture\\dlc04boardwalkbench02.nif").unwrap()).unwrap();
            if b.furniture_markers.len() != 3 || (b.furniture_markers[0].orientation_rad - 3.141).abs() > 0.01 {
                return Err(format!("bench BSFurnitureMarker unexpected: {:?}", b.furniture_markers));
            }
        }
        // `anvil01.nif` root is named `FurnitureMarker22` (skipped by visual marker filter), so verify
        // its collision AABB directly against the verified NiNode-rotated+translated Havok hull.
        let _ = anvil_v;
        let anvil_expected_min = Vec3::new(-47.25, 21.54, 0.0);
        let anvil_expected_max = Vec3::new(48.13, 71.36, 57.91);
        let anvil_err = anvil_c
            .min
            .sub(anvil_expected_min)
            .length()
            .max(anvil_c.max.sub(anvil_expected_max).length());
        if anvil_err > 1.5 {
            return Err(format!("anvil01 bhkConvexVerticesShape AABB err={anvil_err:.2}u (got {anvil_c:?})"));
        }
        for (name, va, ca, tol) in [
            ("nv_deathclawsign", sign_v, sign_c, 20.0f32),
            ("nvnelliscrate", crate_v, crate_c, 15.0),
            ("nv_shackvictor", shack_v, shack_c, 45.0),
        ] {
            let dmin = va.min.sub(ca.min);
            let dmax = va.max.sub(ca.max);
            let worst = dmin.x.abs().max(dmin.y.abs()).max(dmin.z.abs()).max(dmax.x.abs()).max(dmax.y.abs()).max(dmax.z.abs());
            if worst > tol {
                return Err(format!("{name} AABB misalignment {worst:.1}u > {tol}u (vis={va:?}, col={ca:?})"));
            }
        }
        // `ramshacklebusdoor02.nif` combines the rotated door panel (`bhkConvexTransformShape`) matching
        // all 5 faces within ~3.5u plus a taller upper frame `bhkBoxShape` extending `max.z` to ~218.5.
        let bus_5face = (bus_v.min.x - bus_c.min.x).abs()
            .max((bus_v.min.y - bus_c.min.y).abs())
            .max((bus_v.min.z - bus_c.min.z).abs())
            .max((bus_v.max.x - bus_c.max.x).abs())
            .max((bus_v.max.y - bus_c.max.y).abs());
        if bus_5face > 6.0 || (bus_c.max.z - bus_v.max.z).abs() > 52.0 {
            return Err(format!("ramshacklebusdoor02 AABB mismatch (vis={bus_v:?}, col={bus_c:?})"));
        }

        // Verify raiderarmor01/m/go.nif is on OL_CLUTTER (layer 4 -> excluded by is_solid_world_layer)
        let raider = parse_nif(&vfs.read("meshes\\armor\\raiderarmor01\\m\\go.nif").unwrap()).unwrap();
        if raider.collisions.iter().any(|c| is_solid_world_layer(c.layer)) {
            return Err("raiderarmor01/m/go.nif should have 0 solid-world-layer tris".into());
        }

        // Bulk scan 650 NIFs from BSA for 0 panics & 0 NaN/Inf
        let sample_nifs = vfs.collect_matching_paths("meshes\\", ".nif", 650);
        let mut parsed_ok = 0usize;
        let mut with_bhk = 0usize;
        let mut total_bhk_tris = 0usize;
        for p in &sample_nifs {
            if let Ok(bytes) = vfs.read(p) {
                if let Ok(nif) = parse_nif(&bytes) {
                    parsed_ok += 1;
                    if nif.has_bhk {
                        with_bhk += 1;
                        total_bhk_tris += nif.collisions.len();
                    }
                    for ct in &nif.collisions {
                        for v in ct.verts {
                            if !(v.x.is_finite() && v.y.is_finite() && v.z.is_finite()) {
                                return Err(format!("bulk scan NaN/Inf in {p}"));
                            }
                        }
                    }
                }
            }
        }

        // Load GSDocMitchellHouse & check floor + actors
        let mut cache = NifCache::new();
        let doc = load_scene_cached(vfs, esm, "WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()), 0, &mut cache)
            .map_err(|e| format!("load GSDocMitchellHouse: {e}"))?;
        if doc.collider.triangle_count() == 0 {
            return Err("GSDocMitchellHouse has 0 collider tris".into());
        }
        let pl_doc = PlayerController::spawn_grounded(doc.default_camera.pos, doc.default_camera.yaw_deg, 0.0, false, true, &doc.collider);
        if !pl_doc.grounded {
            return Err("player not grounded in GSDocMitchellHouse with bhk* collider".into());
        }
        let mut non_zero_mats = 0usize;
        for t in doc.collider.raw_triangles() {
            if t.havok_material != 0 { non_zero_mats += 1; }
        }
        // Check actor floor alignment in GSDocMitchellHouse (Doc Mitchell stands on real bhk* floor).
        for a in &doc.actors {
            let p = a.transform.translation;
            if let Some((gz, _)) = doc.collider.ground_height_below(p.x, p.y, p.z + 48.0, 200.0) {
                let dz = p.z - gz;
                if dz < -12.0 || dz > 48.0 {
                    return Err(format!("GSDocMitchellHouse actor '{}' misaligned with bhk floor: z={:.1}, floor={:.1} (dz={:.1})", a.name, p.z, gz, dz));
                }
            }
        }

        // Regression check for two-sided Havok floor quads (`hkPackedNiTriStripsData`):
        // 1) Verify 100% of walkable NAVM triangle centroids across Goodsprings interiors have solid floor.
        for cell_name in [
            "GSDocMitchellHouse",
            "GSProspectorSaloonInterior",
            "GSSchoolHouse",
            "GSGeneralStore",
        ] {
            let sc = if cell_name == "GSDocMitchellHouse" {
                None
            } else {
                Some(
                    load_scene_cached(
                        vfs,
                        esm,
                        "WastelandNV",
                        &CellTarget::Name(cell_name.into()),
                        0,
                        &mut cache,
                    )
                    .map_err(|e| format!("load {cell_name}: {e}"))?,
                )
            };
            let target = sc.as_ref().unwrap_or(&doc);
            let mut total_nav_tris = 0usize;
            let mut missing_floor = 0usize;
            for nm in &target.navmeshes {
                for tri in &nm.triangles {
                    let v0 = nm.vertices[tri.verts[0] as usize];
                    let v1 = nm.vertices[tri.verts[1] as usize];
                    let v2 = nm.vertices[tri.verts[2] as usize];
                    let c = Vec3::new(
                        (v0[0] + v1[0] + v2[0]) / 3.0,
                        (v0[1] + v1[1] + v2[1]) / 3.0,
                        (v0[2] + v1[2] + v2[2]) / 3.0,
                    );
                    total_nav_tris += 1;
                    if target
                        .collider
                        .ground_height_below(c.x, c.y, c.z + 48.0, 128.0)
                        .is_none()
                    {
                        missing_floor += 1;
                    }
                }
            }
            if total_nav_tris == 0 || missing_floor > 0 {
                return Err(format!(
                    "{cell_name}: {missing_floor}/{total_nav_tris} NAVM centroids missing floor collision (two-sided bhk* regression)"
                ));
            }
        }
        // 2) Walk live `PlayerController::step()` from VCG01 bedside start toward Vigor Tester
        //    (previously fell into the void on step 1 across the bedroom tile's -Z diagonal!).
        let bed_start = doc
            .markers
            .iter()
            .find(|m| m.edid.eq_ignore_ascii_case("VCG01PlayerStartMarkerREF"))
            .map(|m| m.pos)
            .unwrap_or(Vec3::new(2257.04, 2318.22, 7360.0));
        let mut walk_pl =
            PlayerController::spawn_grounded(bed_start, 240.0, 0.0, true, true, &doc.collider);
        if !walk_pl.grounded {
            return Err("bedside player start not grounded in GSDocMitchellHouse".into());
        }
        let start_floor_z = walk_pl.foot_pos.z;
        for step_i in 0..90 {
            // Walk West-SW across the -Z diagonal and toward the hallway/living room
            walk_pl.yaw_deg = if step_i < 35 { 245.0 } else { 195.0 };
            walk_pl.step(
                1.0 / 60.0,
                MoveInput {
                    forward: 1.0,
                    ..MoveInput::default()
                },
                true,
                &doc.collider,
            );
            if !walk_pl.grounded || (walk_pl.foot_pos.z - start_floor_z).abs() > 36.0 {
                return Err(format!(
                    "player fell into void while walking from Doc Mitchell bedside at step {step_i}: pos={:?} grounded={} start_z={:.1}",
                    walk_pl.foot_pos, walk_pl.grounded, start_floor_z
                ));
            }
        }

        // Check Goodsprings exterior
        let gs = load_scene_cached(vfs, esm, "WastelandNV", &CellTarget::Name("Goodsprings".into()), 0, &mut cache)
            .map_err(|e| format!("load Goodsprings: {e}"))?;
        let pl_gs = PlayerController::spawn_grounded(gs.default_camera.pos, gs.default_camera.yaw_deg, 0.0, false, true, &gs.collider);
        if !pl_gs.grounded {
            return Err("player not grounded in Goodsprings with bhk* collider".into());
        }

        println!(
            "[PASS] 6. Live NIF bhk* audit (ball={ball_n}, sign={sign_n}, crate={crate_n}, anvil={anvil_n}/fm={anvil_fm}, raider={raider_n}, shack={shack_n}, bus={bus_n}; bulk {parsed_ok}/{} ok, {with_bhk} bhk, {total_bhk_tris} tris; doc={} tris / {non_zero_mats} tagged mat / {} swing doors; gs={} tris / {} swing doors)",
            sample_nifs.len(),
            doc.collider.triangle_count(),
            doc.swing_doors.len(),
            gs.collider.triangle_count(),
            gs.swing_doors.len(),
        );
    } else {
        println!("[SKIP] 6. Live NIF bhk* audit (no raw BSA mounted)");
    }

    println!("=== Milestone M9a PASSED in {:.2}s ===", t0.elapsed().as_secs_f32());
    Ok(())
}
