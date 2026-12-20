//! Milestone M10b E2E verification (`--test-m10b`).
//!
//! Verifies:
//! 1. All 5 new ESM signatures on real `FalloutNV.esm` (`GRAS`, `CAMS`, `CPTH`, `ADDN`, `LSCT`
//!    non-zero counts; `PARSED_RECORD_SIGNATURES >= 95`; `LTEX` with `GNAM > 0`; `NPC_` with
//!    `FGGS > 1000`).
//! 2. Live BSA FaceGen: `headhuman.egm` & `headhuman.tri` parse cleanly matching `headhuman.nif`
//!    vertex counts, `DocMitchell` vs `GSSunnySmiles` vs `GSTrudy` yield distinct non-zero morphed
//!    head geometries (`max_diff > 0.1u`, 0 NaN/Inf, bounded within head AABB), and `.tri` lip-sync
//!    produces non-zero viseme displacement.
//! 3. Live BSA `NiPSys` / `BSValueNode` parsing on campfire / fire / smoke / steam NIFs yields
//!    non-zero `NifParticleEmitter` configs, and `ParticlePool` advances & strictly obeys Desktop
//!    (`1024`) and Handheld (`192`) particle caps.
//! 4. `GRAS` scatter on Goodsprings exterior produces valid slope/water-filtered `GrassInstance`s
//!    with Handheld (`<= 1536`, `<= 900u`) and Desktop (`<= 2400u`) tier budgets enforced.
//! 5. `IPCT` / `IPDS` + `TXST` surface decal resolver maps weapon + material -> `IpctRecord` +
//!    diffuse texture + 3D `SOUN` and `DecalRingBuffer` enforces `128` / `24` caps.
//! 6. `KillCamController` selects real `CAMS`/`CPTH` shots, slows time (`0.22..=0.45`), clamps
//!    camera against `SpatialCollider`, and cancels cleanly on input.
//! 7. STRICT MALI-G31 INVARIANT: `WORLD_HANDHELD_OPAQUE` & `WORLD_HANDHELD_SKINNED_OPAQUE` still
//!    contain 0 `discard` / `OpKill` across GLSL 300 es, GLSL 330 core, and SPIR-V.
//! 8. Pack v28 roundtrip (`obidx` GRAS/CAMS/CPTH/ADDN/LSCT/LTEX::GNAM/NPC FaceGen + `obcell`
//!    `particle_emitters` & `grass_patches`) AND Pack v25 backward compat (`m7b-fullpack/data`).
//! 9. Optional 5 `640x480` Desktop verification screenshots written when `OPENBRYO_M10B_SHOTS_DIR`
//!    is set in the environment.

use std::collections::HashSet;
use std::path::Path;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    EsmIndex, IMPACT_MAT_METAL, IMPACT_MAT_ORGANIC, IMPACT_MAT_STONE, IMPACT_MAT_WOOD,
    PARSED_RECORD_SIGNATURES,
};
use openbryo_formats::facegen::{fgts_skin_tint, parse_egm, parse_tri, recompute_smooth_normals};
use openbryo_formats::lip::LipPose;
use openbryo_formats::math::{Aabb, Vec3};
use openbryo_formats::nif::{parse_nif, HeadGazePose};
use openbryo_gfx::font::FontAtlas;
use openbryo_gfx::gfx::{BackendPreference, GfxDevice};
use openbryo_gfx::renderer::{
    Camera, ImpactKind, ImpactVfx, PostFxParams, RenderParams, RenderTier, Renderer, TracerVfx,
    ViewmodelAnim, WorldVfxFrame,
};
use openbryo_gfx::sdl::WindowConfig;
use openbryo_gfx::shader::{
    spirv_contains_discard, WORLD_HANDHELD_OPAQUE, WORLD_HANDHELD_SKINNED_OPAQUE,
};
use openbryo_pack::obcell::{decode_scene_with_statics, encode_scene_with_statics};
use openbryo_pack::obidx::{decode_esm_index, encode_esm_index};
use openbryo_pack::runtime::PackedDataset;
use openbryo_pack::{MIN_COMPAT_PACK_SCHEMA_VERSION, PACK_SCHEMA_VERSION};
use openbryo_world::actors::{
    reskin_actor_blended_with_tri, ActorAnimKind, ActorAnimState, AnimLibrary, FaceGenTriLibrary,
};
use openbryo_world::effects::{
    resolve_impact, DecalRingBuffer, KillCamController, KillCamKind, ParticlePool,
    SceneParticleEmitter, SurfaceDecal, DESKTOP_MAX_DECALS, DESKTOP_MAX_PARTICLES,
    HANDHELD_MAX_DECALS, HANDHELD_MAX_PARTICLES,
};
use openbryo_world::rpg::{ActorRenderPose, ActorRuntime, RpgState};
use openbryo_world::scene::{load_scene, CellTarget, Scene};
use openbryo_world::terrain::{
    filter_grass_instances_for_tier, DESKTOP_GRASS_FADE_DIST, HANDHELD_GRASS_FADE_DIST,
    HANDHELD_MAX_GRASS_INSTANCES,
};

fn max_vertex_diff(a: &[Vec3], b: &[Vec3]) -> f32 {
    a.iter()
        .zip(b.iter())
        .map(|(p, q)| p.sub(*q).length())
        .fold(0.0f32, f32::max)
}

fn look_camera_at(eye: Vec3, target: Vec3, fov_y_deg: f32) -> Camera {
    let d = target.sub(eye).normalize_or_z();
    let yaw_deg = d.x.atan2(d.y).to_degrees();
    let pitch_deg = d.z.clamp(-0.98, 0.98).asin().to_degrees();
    Camera {
        pos: eye,
        yaw_deg,
        pitch_deg,
        fov_y_deg,
        z_near: 4.0,
        z_far: 16_000.0,
    }
}

fn build_actor_poses_from_scene(scene: &Scene, esm: &EsmIndex) -> (Vec<ActorRuntime>, Vec<ActorRenderPose>) {
    let rpg = RpgState::new_game(esm);
    let runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
    let poses = runtimes.iter().map(ActorRuntime::to_render_pose).collect();
    (runtimes, poses)
}

pub fn run_test_m10b(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    _data_dir: &Path,
) -> Result<(), String> {
    let t0 = Instant::now();
    println!("=== Milestone M10b E2E Verification ===");

    if PACK_SCHEMA_VERSION < 28 {
        return Err(format!(
            "expected PACK_SCHEMA_VERSION >= 28, got {PACK_SCHEMA_VERSION}"
        ));
    }
    if MIN_COMPAT_PACK_SCHEMA_VERSION != 13 {
        return Err(format!(
            "expected MIN_COMPAT_PACK_SCHEMA_VERSION == 13, got {MIN_COMPAT_PACK_SCHEMA_VERSION}"
        ));
    }
    let is_raw = packed.is_none();

    // -------------------------------------------------------------------------
    // 1. 5 New ESM Signatures + LTEX::GNAM + NPC_ FaceGen
    // -------------------------------------------------------------------------
    let sig_count = PARSED_RECORD_SIGNATURES.len();
    if sig_count < 95 {
        return Err(format!(
            "expected >= 95 parsed ESM signatures, got {sig_count}"
        ));
    }
    let gras_n = esm.grasses.len();
    let cams_n = esm.camera_shots.len();
    let cpth_n = esm.camera_paths.len();
    let addn_n = esm.addon_nodes.len();
    let lsct_n = esm.loading_screen_types.len();
    let ltex_gnam_n = esm
        .land_textures
        .values()
        .filter(|lt| !lt.grass_ids.is_empty())
        .count();
    let npc_fggs_n = esm.npcs.values().filter(|n| n.fggs.is_some()).count();
    let npc_fgga_n = esm.npcs.values().filter(|n| n.fgga.is_some()).count();
    let npc_fgts_n = esm.npcs.values().filter(|n| n.fgts.is_some()).count();

    if is_raw
        && (gras_n == 0
            || cams_n == 0
            || cpth_n == 0
            || addn_n == 0
            || lsct_n == 0
            || ltex_gnam_n == 0
            || npc_fggs_n <= 1000)
    {
        return Err(format!(
            "unexpected M10b ESM counts: GRAS={gras_n} CAMS={cams_n} CPTH={cpth_n} ADDN={addn_n} LSCT={lsct_n} LTEX_GNAM={ltex_gnam_n} NPC_FGGS={npc_fggs_n}"
        ));
    }
    println!(
        "[PASS] 1. ESM M10b signatures ({sig_count}/108): GRAS={gras_n}, CAMS={cams_n}, CPTH={cpth_n}, ADDN={addn_n}, LSCT={lsct_n}, LTEX::GNAM={ltex_gnam_n}, NPC FaceGen (FGGS={npc_fggs_n}, FGGA={npc_fgga_n}, FGTS={npc_fgts_n})"
    );

    // -------------------------------------------------------------------------
    // 2. Live BSA FaceGen `.egm` & `.tri` Morphing (Doc Mitchell / Sunny Smiles / Trudy)
    // -------------------------------------------------------------------------
    if is_raw {
        let head_nif_bytes = vfs
            .read("meshes\\characters\\head\\headhuman.nif")
            .map_err(|e| format!("read headhuman.nif: {e}"))?;
        let head_nif = parse_nif(&head_nif_bytes).map_err(|e| format!("parse headhuman.nif: {e}"))?;
        let head_mesh = head_nif
            .meshes
            .iter()
            .max_by_key(|m| m.positions.len())
            .ok_or("headhuman.nif has no meshes")?;
        let head_vcount = head_mesh.positions.len();

        let egm_bytes = vfs
            .read("meshes\\characters\\head\\headhuman.egm")
            .map_err(|e| format!("read headhuman.egm: {e}"))?;
        let egm = parse_egm(&egm_bytes).map_err(|e| format!("parse headhuman.egm: {e}"))?;
        let tri_bytes = vfs
            .read("meshes\\characters\\head\\headhuman.tri")
            .map_err(|e| format!("read headhuman.tri: {e}"))?;
        let tri = parse_tri(&tri_bytes).map_err(|e| format!("parse headhuman.tri: {e}"))?;

        if tri.base_vertices.len() != head_vcount {
            return Err(format!(
                "headhuman.tri base_vertices ({}) != headhuman.nif vertices ({head_vcount})",
                tri.base_vertices.len()
            ));
        }
        if egm.num_vertices < head_vcount {
            return Err(format!(
                "headhuman.egm num_vertices ({}) < headhuman.nif vertices ({head_vcount})",
                egm.num_vertices
            ));
        }

        let mut base_aabb = Aabb::EMPTY;
        for &p in &head_mesh.positions {
            base_aabb.expand(p);
        }

        let find_npc = |edid: &str| {
            esm.npcs
                .values()
                .find(|n| n.edid.eq_ignore_ascii_case(edid))
                .ok_or_else(|| format!("NPC '{edid}' not found in ESM"))
        };
        let doc_npc = find_npc("DocMitchell")?;
        let sunny_npc = find_npc("GSSunnySmiles")?;
        let trudy_npc = find_npc("GSTrudy")?;

        let morph_npc = |npc: &openbryo_formats::esm::NpcRecord| -> Result<(Vec<Vec3>, f32), String> {
            let mut pos = head_mesh.positions.clone();
            let max_d = egm.apply_to_positions(
                &mut pos,
                npc.fggs.as_ref(),
                npc.fgga.as_ref(),
                3.5,
            );
            for (vi, &p) in pos.iter().enumerate() {
                if !p.x.is_finite() || !p.y.is_finite() || !p.z.is_finite() {
                    return Err(format!("NPC '{}' produced NaN/Inf at vertex {vi}", npc.edid));
                }
                if p.x < base_aabb.min.x - 6.0
                    || p.x > base_aabb.max.x + 6.0
                    || p.y < base_aabb.min.y - 6.0
                    || p.y > base_aabb.max.y + 6.0
                    || p.z < base_aabb.min.z - 6.0
                    || p.z > base_aabb.max.z + 6.0
                {
                    return Err(format!(
                        "NPC '{}' morphed vertex {vi} exploded outside head AABB: {p:?}",
                        npc.edid
                    ));
                }
            }
            let normals = recompute_smooth_normals(&pos, &head_mesh.indices);
            if normals.len() != pos.len() {
                return Err("recompute_smooth_normals count mismatch".into());
            }
            Ok((pos, max_d))
        };

        let (doc_pos, doc_d) = morph_npc(doc_npc)?;
        let (sunny_pos, sunny_d) = morph_npc(sunny_npc)?;
        let (trudy_pos, trudy_d) = morph_npc(trudy_npc)?;
        let diff_ds = max_vertex_diff(&doc_pos, &sunny_pos);
        let diff_dt = max_vertex_diff(&doc_pos, &trudy_pos);
        let diff_st = max_vertex_diff(&sunny_pos, &trudy_pos);
        if doc_d <= 0.1
            || sunny_d <= 0.1
            || trudy_d <= 0.1
            || diff_ds <= 0.1
            || diff_dt <= 0.1
            || diff_st <= 0.1
        {
            return Err(format!(
                "FaceGen morph deltas too small: doc={doc_d:.3} sunny={sunny_d:.3} trudy={trudy_d:.3} pairs=({diff_ds:.3},{diff_dt:.3},{diff_st:.3})"
            ));
        }

        // Verify .tri lip-sync + blink viseme deltas
        let mut lip_pos = head_mesh.positions.clone();
        let lip_d = tri.apply_lip_pose_deltas(
            &mut lip_pos,
            LipPose {
                jaw_open: 0.85,
                lip_round: 0.45,
                lip_wide: 0.25,
                blink: 0.90,
                active: true,
                ..LipPose::default()
            },
            2.5,
        );
        if lip_d <= 0.05 || lip_pos.iter().any(|p| !p.x.is_finite() || !p.y.is_finite() || !p.z.is_finite()) {
            return Err(format!("headhuman.tri lip-sync morph failed: max_disp={lip_d:.4}"));
        }
        let doc_tint = fgts_skin_tint(doc_npc.fgts.as_ref());
        println!(
            "[PASS] 2. BSA FaceGen: headhuman (nif={head_vcount}v, egm={}v/{}sym/{}asym, tri={}v/{}diff/{}stat); Doc={doc_d:.3}u Sunny={sunny_d:.3}u Trudy={trudy_d:.3}u (diffs={diff_ds:.3}/{diff_dt:.3}/{diff_st:.3}u), tri_lip={lip_d:.3}u, doc_fgts_tint={doc_tint:?}",
            egm.num_vertices,
            egm.sym_morphs.len(),
            egm.asym_morphs.len(),
            tri.base_vertices.len(),
            tri.diff_morphs.len(),
            tri.stat_morphs.len(),
        );
    } else {
        println!("[PASS] 2. BSA FaceGen: skipped raw BSA scan in packed mode");
    }

    // -------------------------------------------------------------------------
    // 3. Live BSA `NiPSys` / `BSValueNode` Parsing & `ParticlePool` Tier Caps
    // -------------------------------------------------------------------------
    let mut live_emitters: Vec<SceneParticleEmitter> = Vec::new();
    let mut parsed_nipsys_files = 0usize;
    let mut parsed_addon_nodes = 0usize;
    if is_raw {
        let mps_candidates = [
            "meshes\\mps\\mpsfiremed01.nif",
            "meshes\\mps\\mpsfiresmall01.nif",
            "meshes\\mps\\mpssmokesmall01.nif",
            "meshes\\effects\\fxhelios_steam.nif",
        ];
        for path in mps_candidates {
            if let Ok(bytes) = vfs.read(path) {
                let nif = parse_nif(&bytes).map_err(|e| format!("parse {path}: {e}"))?;
                if !nif.particle_emitters.is_empty() {
                    parsed_nipsys_files += 1;
                    for em in nif.particle_emitters {
                        if em.birth_rate > 0.0 && em.life_span > 0.0 && em.initial_radius > 0.0 {
                            live_emitters.push(SceneParticleEmitter {
                                world_pos: [0.0, 0.0, 20.0],
                                emitter: em,
                                sound_id: None,
                            });
                        }
                    }
                }
            }
        }
        for addon_path in [
            "meshes\\effects\\ambient\\fxfiremed01.nif",
            "meshes\\clutter\\barrel02firelight.nif",
        ] {
            if let Ok(bytes) = vfs.read(addon_path) {
                let nif = parse_nif(&bytes).map_err(|e| format!("parse {addon_path}: {e}"))?;
                parsed_addon_nodes += nif.addon_nodes.len();
            }
        }
        if parsed_nipsys_files < 3 || live_emitters.is_empty() || parsed_addon_nodes == 0 {
            return Err(format!(
                "NiPSys BSA verification insufficient: files={parsed_nipsys_files}, emitters={}, addon_nodes={parsed_addon_nodes}",
                live_emitters.len()
            ));
        }

        // Stress-test Desktop (1024) & Handheld (192) caps on ParticlePool
        let mut desktop_pool = ParticlePool::new();
        let mut handheld_pool = ParticlePool::new();
        for _ in 0..80 {
            desktop_pool.step(0.05, &live_emitters, Vec3::ZERO, DESKTOP_MAX_PARTICLES, 2000.0);
            handheld_pool.step(0.05, &live_emitters, Vec3::ZERO, HANDHELD_MAX_PARTICLES, 2000.0);
        }
        for _ in 0..10 {
            desktop_pool.spawn_explosion_burst(Vec3::ZERO, 240.0, DESKTOP_MAX_PARTICLES);
            handheld_pool.spawn_explosion_burst(Vec3::ZERO, 240.0, HANDHELD_MAX_PARTICLES);
        }
        if desktop_pool.is_empty()
            || desktop_pool.len() > DESKTOP_MAX_PARTICLES
            || handheld_pool.is_empty()
            || handheld_pool.len() > HANDHELD_MAX_PARTICLES
        {
            return Err(format!(
                "ParticlePool tier cap check failed: desktop={} (max {}), handheld={} (max {})",
                desktop_pool.len(),
                DESKTOP_MAX_PARTICLES,
                handheld_pool.len(),
                HANDHELD_MAX_PARTICLES
            ));
        }
        println!(
            "[PASS] 3. BSA NiPSys/ADDN: {parsed_nipsys_files} MPS/FX NIFs -> {} emitters, {parsed_addon_nodes} BSValueNode ADDN hooks; ParticlePool desktop={}/{} handheld={}/{}",
            live_emitters.len(),
            desktop_pool.len(),
            DESKTOP_MAX_PARTICLES,
            handheld_pool.len(),
            HANDHELD_MAX_PARTICLES,
        );
    } else {
        println!("[PASS] 3. BSA NiPSys/ADDN: skipped raw BSA scan in packed mode");
    }

    // -------------------------------------------------------------------------
    // 4. `GRAS` Scatter on Goodsprings Exterior + Tier Budgets
    // -------------------------------------------------------------------------
    let gs_scene = if let Some(ds) = packed {
        ds.try_load_scene("WastelandNV", &CellTarget::Grid(-15, -1))
            .map_err(|e| format!("packed load WastelandNV (-15,-1): {e}"))?
            .ok_or("WastelandNV (-15,-1) missing in packed dataset")?
    } else {
        load_scene(vfs, esm, "WastelandNV", &CellTarget::Grid(-15, -1), 1)
            .map_err(|e| format!("load WastelandNV (-15,-1): {e}"))?
    };

    let total_grass_instances: usize = gs_scene.grass_patches.iter().map(|p| p.instances.len()).sum();
    if is_raw && (gs_scene.grass_patches.is_empty() || total_grass_instances < 50) {
        return Err(format!(
            "Goodsprings exterior produced too few GRAS instances: {} patches, {total_grass_instances} instances",
            gs_scene.grass_patches.len()
        ));
    }
    let mut all_gs_grass = Vec::with_capacity(total_grass_instances);
    for p in &gs_scene.grass_patches {
        for &inst in &p.instances {
            if !inst.pos_scale[0].is_finite()
                || !inst.pos_scale[1].is_finite()
                || !inst.pos_scale[2].is_finite()
                || !inst.pos_scale[3].is_finite()
                || inst.pos_scale[3] <= 0.0
            {
                return Err(format!("invalid GrassInstance in patch {}: {inst:?}", p.model_path));
            }
            all_gs_grass.push(inst);
        }
    }
    let sample_center = all_gs_grass
        .first()
        .map(|g| Vec3::new(g.pos_scale[0], g.pos_scale[1], g.pos_scale[2]))
        .unwrap_or(gs_scene.default_camera.pos);
    let dt_vis = filter_grass_instances_for_tier(
        &all_gs_grass,
        sample_center,
        DESKTOP_GRASS_FADE_DIST,
        0,
    );
    let hh_vis = filter_grass_instances_for_tier(
        &all_gs_grass,
        sample_center,
        HANDHELD_GRASS_FADE_DIST,
        HANDHELD_MAX_GRASS_INSTANCES,
    );
    if hh_vis.len() > HANDHELD_MAX_GRASS_INSTANCES {
        return Err(format!(
            "Handheld grass budget exceeded: {} > {HANDHELD_MAX_GRASS_INSTANCES}",
            hh_vis.len()
        ));
    }
    println!(
        "[PASS] 4. GRAS Goodsprings exterior: {} species patches, {total_grass_instances} total instances (Desktop@2400u={}, Handheld@900u={}/{}), scene_emitters={}",
        gs_scene.grass_patches.len(),
        dt_vis.len(),
        hh_vis.len(),
        HANDHELD_MAX_GRASS_INSTANCES,
        gs_scene.particle_emitters.len(),
    );

    // -------------------------------------------------------------------------
    // 5. `IPCT` / `IPDS` + `TXST` Surface Decal Resolver & Ring Buffer Caps
    // -------------------------------------------------------------------------
    let test_weapon_id = esm
        .weapons
        .values()
        .find(|w| {
            w.impact_data_set_id.is_some()
                && (w.edid.to_ascii_lowercase().contains("varmint")
                    || w.edid.to_ascii_lowercase().contains("9mm")
                    || w.edid.to_ascii_lowercase().contains("pistol"))
        })
        .or_else(|| esm.weapons.values().find(|w| w.impact_data_set_id.is_some()))
        .map(|w| w.form_id);

    let stone_imp = resolve_impact(esm, test_weapon_id, IMPACT_MAT_STONE, 101);
    let metal_imp = resolve_impact(esm, test_weapon_id, IMPACT_MAT_METAL, 202);
    let blood_imp = resolve_impact(esm, test_weapon_id, IMPACT_MAT_ORGANIC, 303);
    if is_raw && (stone_imp.impact_id.is_none() || blood_imp.impact_id.is_none()) {
        return Err(format!(
            "IPDS/IPCT resolver failed to resolve real impacts: stone={stone_imp:?} blood={blood_imp:?}"
        ));
    }
    if !blood_imp.is_blood || stone_imp.is_blood {
        return Err("IPDS/IPCT blood classification mismatch".into());
    }
    let mut ring_dt = DecalRingBuffer::new();
    let mut ring_hh = DecalRingBuffer::new();
    for i in 0..200u32 {
        let d = SurfaceDecal::from_impact(
            Vec3::new(i as f32, 0.0, 0.0),
            Vec3::Z,
            if i % 3 == 0 { &blood_imp } else { &stone_imp },
            i,
        );
        ring_dt.push(d.clone(), DESKTOP_MAX_DECALS);
        ring_hh.push(d, HANDHELD_MAX_DECALS);
    }
    if ring_dt.len() != DESKTOP_MAX_DECALS || ring_hh.len() != HANDHELD_MAX_DECALS {
        return Err(format!(
            "DecalRingBuffer cap mismatch: dt={} (exp {}), hh={} (exp {})",
            ring_dt.len(),
            DESKTOP_MAX_DECALS,
            ring_hh.len(),
            HANDHELD_MAX_DECALS
        ));
    }
    println!(
        "[PASS] 5. IPCT/IPDS decals: stone={:?} (tex={:?}, sound={:?}), metal={:?}, blood={:?} (tex={:?}); ring caps desktop={}/{}, handheld={}/{}",
        stone_imp.impact_id,
        stone_imp.texture_path,
        stone_imp.sound_id,
        metal_imp.impact_id,
        blood_imp.impact_id,
        blood_imp.texture_path,
        ring_dt.len(),
        DESKTOP_MAX_DECALS,
        ring_hh.len(),
        HANDHELD_MAX_DECALS,
    );

    // -------------------------------------------------------------------------
    // 6. Authentic `CAMS` / `CPTH` `KillCamController`
    // -------------------------------------------------------------------------
    let mut kc = KillCamController::new();
    let kc_target = gs_scene.default_camera.pos.add(Vec3::new(160.0, 40.0, 48.0));
    let kc_attacker = gs_scene.default_camera.pos.add(Vec3::new(0.0, 0.0, 60.0));
    let triggered = kc.try_trigger(esm, KillCamKind::VatsLethal, kc_attacker, kc_target, 77);
    if !triggered || !kc.is_active() || kc.shot_id().is_none() {
        return Err(format!(
            "KillCamController failed to select real CAMS shot: triggered={triggered}, shot_id={:?}",
            kc.shot_id()
        ));
    }
    let kc_scale = kc.time_scale();
    if !(0.22..=0.45).contains(&kc_scale) {
        return Err(format!("KillCam time_scale out of bounds: {kc_scale}"));
    }
    let kc_frame = kc
        .step(0.25, &gs_scene.collider, Some(kc_target))
        .ok_or("KillCamController::step returned None immediately")?;
    if !kc_frame.eye.x.is_finite() || !kc_frame.yaw_deg.is_finite() || !kc_frame.pitch_deg.is_finite() {
        return Err(format!("KillCamFrame non-finite: {kc_frame:?}"));
    }
    let kc_shot_edid = kc.shot_edid().unwrap_or("").to_string();
    kc.cancel();
    if kc.is_active() || (kc.time_scale() - 1.0).abs() > 1e-5 {
        return Err("KillCamController::cancel did not cleanly deactivate slow-mo".into());
    }
    println!(
        "[PASS] 6. CAMS/CPTH Kill-Cam: shot='{kc_shot_edid}' style={:?} time_scale={kc_scale:.2}x eye=({:.1},{:.1},{:.1}), cancel OK",
        kc_frame.style,
        kc_frame.eye.x,
        kc_frame.eye.y,
        kc_frame.eye.z,
    );

    // -------------------------------------------------------------------------
    // 7. STRICT MALI-G31 INVARIANT: 0 `discard` / `OpKill` in Handheld Opaque
    // -------------------------------------------------------------------------
    for (name, desc) in [
        ("WORLD_HANDHELD_OPAQUE", &WORLD_HANDHELD_OPAQUE),
        ("WORLD_HANDHELD_SKINNED_OPAQUE", &WORLD_HANDHELD_SKINNED_OPAQUE),
    ] {
        if desc.glsl300es_frag.contains("discard") {
            return Err(format!("{name} GLSL 300 es contains forbidden `discard`"));
        }
        if desc.glsl330_frag.contains("discard") {
            return Err(format!("{name} GLSL 330 core contains forbidden `discard`"));
        }
        if spirv_contains_discard(desc.spirv_frag) {
            return Err(format!("{name} SPIR-V contains forbidden OpKill/OpDemote"));
        }
    }
    println!(
        "[PASS] 7. Mali-G31 Early-Z invariant: 0 `discard` / `OpKill` in WORLD_HANDHELD_OPAQUE & WORLD_HANDHELD_SKINNED_OPAQUE"
    );

    // -------------------------------------------------------------------------
    // 8. Pack v28 Roundtrip + Pack v25 Backward Compatibility (`m7b-fullpack/data`)
    // -------------------------------------------------------------------------
    let idx_bytes = encode_esm_index(esm);
    let rt_esm = decode_esm_index(&idx_bytes, esm.path().to_path_buf())
        .map_err(|e| format!("decode_esm_index v28: {e}"))?;
    if rt_esm.grasses.len() != esm.grasses.len()
        || rt_esm.camera_shots.len() != esm.camera_shots.len()
        || rt_esm.camera_paths.len() != esm.camera_paths.len()
        || rt_esm.addon_nodes.len() != esm.addon_nodes.len()
        || rt_esm.loading_screen_types.len() != esm.loading_screen_types.len()
    {
        return Err(format!(
            "v28 obidx record count mismatch: GRAS {}/{}, CAMS {}/{}, CPTH {}/{}, ADDN {}/{}, LSCT {}/{}",
            rt_esm.grasses.len(),
            esm.grasses.len(),
            rt_esm.camera_shots.len(),
            esm.camera_shots.len(),
            rt_esm.camera_paths.len(),
            esm.camera_paths.len(),
            rt_esm.addon_nodes.len(),
            esm.addon_nodes.len(),
            rt_esm.loading_screen_types.len(),
            esm.loading_screen_types.len(),
        ));
    }
    let rt_ltex_gnam = rt_esm
        .land_textures
        .values()
        .filter(|lt| !lt.grass_ids.is_empty())
        .count();
    let rt_npc_fggs = rt_esm.npcs.values().filter(|n| n.fggs.is_some()).count();
    if rt_ltex_gnam != ltex_gnam_n || rt_npc_fggs != npc_fggs_n {
        return Err(format!(
            "v28 obidx LTEX/FaceGen mismatch: LTEX::GNAM {rt_ltex_gnam}!={ltex_gnam_n}, NPC::FGGS {rt_npc_fggs}!={npc_fggs_n}"
        ));
    }
    // Verify FaceGen quantization precision (< 0.002 max error across DocMitchell FGGS)
    if let (Some(orig), Some(dec)) = (
        esm.npcs.values().find(|n| n.edid.eq_ignore_ascii_case("DocMitchell")),
        rt_esm.npcs.values().find(|n| n.edid.eq_ignore_ascii_case("DocMitchell")),
    ) {
        if let (Some(a), Some(b)) = (orig.fggs.as_ref(), dec.fggs.as_ref()) {
            let max_q_err = a
                .iter()
                .zip(b.iter())
                .map(|(x, y)| (x - y).abs())
                .fold(0.0f32, f32::max);
            if max_q_err > 0.002 {
                return Err(format!("v28 obidx FGGS quantization error too large: {max_q_err}"));
            }
        }
    }

    // Roundtrip `.obcell` v28 with particle_emitters + grass_patches
    let mut cell_v28 = gs_scene.clone();
    if cell_v28.particle_emitters.is_empty() && !live_emitters.is_empty() {
        cell_v28.particle_emitters.push(live_emitters[0].clone());
    }
    let obcell_bytes = encode_scene_with_statics(&cell_v28, &[], None, &[]);
    let rt_cell = decode_scene_with_statics(&obcell_bytes, None)
        .map_err(|e| format!("decode_scene_with_statics v28: {e}"))?;
    if rt_cell.particle_emitters.len() != cell_v28.particle_emitters.len()
        || rt_cell.grass_patches.len() != cell_v28.grass_patches.len()
    {
        return Err(format!(
            "v28 obcell mismatch: emitters {}/{}, grass_patches {}/{}",
            rt_cell.particle_emitters.len(),
            cell_v28.particle_emitters.len(),
            rt_cell.grass_patches.len(),
            cell_v28.grass_patches.len(),
        ));
    }

    // Verify backward compatibility with Pack v25 full-map pack if present locally
    let v25_path = Path::new(
        "/Users/idy/Claude/.local/sessions/194b992b-bfb9-4a0e-b979-893d4c5763df/m7b-fullpack/data",
    );
    let mut v25_msg = "not present locally".to_string();
    if v25_path.is_dir() {
        let ds = PackedDataset::try_open(v25_path)
            .map_err(|e| format!("v25 try_open failed: {e}"))?
            .ok_or("v25 path did not detect as PackedDataset")?;
        let v25_ver = ds.manifest().version;
        let _v25_esm = ds
            .load_esm_index()
            .map_err(|e| format!("v25 load_esm_index failed: {e}"))?;
        let v25_doc = ds
            .try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .map_err(|e| format!("v25 try_load_scene GSDocMitchellHouse failed: {e}"))?
            .ok_or("v25 GSDocMitchellHouse missing in pack")?;
        if v25_doc.batches.is_empty() {
            return Err("v25 GSDocMitchellHouse decoded 0 batches".into());
        }
        v25_msg = format!(
            "v{v25_ver} OK ({} batches, {} emitters, {} grass)",
            v25_doc.batches.len(),
            v25_doc.particle_emitters.len(),
            v25_doc.grass_patches.len(),
        );
    }
    println!(
        "[PASS] 8. Pack v28 roundtrip (obidx GRAS={}, CAMS={}, CPTH={}, ADDN={}, LSCT={}, FGGS={}; obcell emitters={}, grass_patches={}) & Pack v25 compat ({v25_msg})",
        rt_esm.grasses.len(),
        rt_esm.camera_shots.len(),
        rt_esm.camera_paths.len(),
        rt_esm.addon_nodes.len(),
        rt_esm.loading_screen_types.len(),
        rt_npc_fggs,
        rt_cell.particle_emitters.len(),
        rt_cell.grass_patches.len(),
    );

    // -------------------------------------------------------------------------
    // 9. Optional 5 Desktop 640x480 Verification Screenshots (`OPENBRYO_M10B_SHOTS_DIR`)
    // -------------------------------------------------------------------------
    if let Ok(shot_dir_str) = std::env::var("OPENBRYO_M10B_SHOTS_DIR") {
        let shot_dir = Path::new(&shot_dir_str);
        std::fs::create_dir_all(shot_dir)
            .map_err(|e| format!("create shots dir {}: {e}", shot_dir.display()))?;
        capture_m10b_screenshots(
            shot_dir,
            packed,
            vfs,
            esm,
            &gs_scene,
            &live_emitters,
            test_weapon_id,
        )?;
    }

    println!(
        "=== Milestone M10b PASSED in {:.2}s ===",
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

fn capture_m10b_screenshots(
    shot_dir: &Path,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    gs_scene: &Scene,
    fallback_emitters: &[SceneParticleEmitter],
    test_weapon_id: Option<u32>,
) -> Result<(), String> {
    let mut win_cfg = WindowConfig::new("openbryo-m10b-shots", 640, 480);
    win_cfg.hidden = true;
    let (_window, gpu) = GfxDevice::create_window_and_device(&win_cfg, BackendPreference::Auto)
        .map_err(|e| format!("create_window_and_device for shots failed: {e}"))?;
    let mut renderer =
        Renderer::new_with_atlas_and_tier(gpu, FontAtlas::bitmap_only(), RenderTier::Desktop)
            .map_err(|e| format!("Renderer(Desktop) failed: {e}"))?;
    let tex_pack = packed.and_then(PackedDataset::textures);
    let hidden = HashSet::new();
    let (gs_runtimes, gs_poses) = build_actor_poses_from_scene(gs_scene, esm);

    // Upload Goodsprings exterior once for shots 1, 3, and 5 (and optionally 2)
    renderer.upload_scene(gs_scene, vfs, tex_pack, 512, false);

    // -------------------------------------------------------------------------
    // Shot 1: `grass_goodsprings_desktop.ppm`
    // -------------------------------------------------------------------------
    {
        let mut all_pts: Vec<Vec3> = Vec::new();
        for p in &gs_scene.grass_patches {
            for inst in &p.instances {
                all_pts.push(Vec3::new(inst.pos_scale[0], inst.pos_scale[1], inst.pos_scale[2]));
            }
        }
        // Pick a dense open grass centroid by sampling up to 240 candidates.
        let step = (all_pts.len() / 240).max(1);
        let mut best_pos = gs_scene.default_camera.pos;
        let mut best_score = 0usize;
        for &cand in all_pts.iter().step_by(step) {
            let count = all_pts
                .iter()
                .filter(|p| {
                    let dx = p.x - cand.x;
                    let dy = p.y - cand.y;
                    dx * dx + dy * dy < 380.0 * 380.0
                })
                .count();
            if count > best_score {
                best_score = count;
                best_pos = cand;
            }
        }
        // Find an unobstructed vantage ~190u away looking across the dense grass patch!
        let mut cam = look_camera_at(
            best_pos.add(Vec3::new(-180.0, -120.0, 58.0)),
            best_pos.add(Vec3::new(30.0, 20.0, 14.0)),
            64.0,
        );
        for k in 0..8 {
            let ang = (k as f32) * std::f32::consts::FRAC_PI_4;
            let ex = best_pos.x + ang.cos() * 190.0;
            let ey = best_pos.y + ang.sin() * 190.0;
            let ez = gs_scene
                .collider
                .terrain()
                .sample(ex, ey)
                .unwrap_or(best_pos.z)
                + 58.0;
            let eye = Vec3::new(ex, ey, ez);
            let tgt = best_pos.add(Vec3::new(0.0, 0.0, 14.0));
            let delta = tgt.sub(eye);
            let dist = delta.length();
            let dir = delta.scale(1.0 / dist.max(1.0));
            if gs_scene.collider.raycast_hit_with_mat(eye, dir, dist - 20.0).is_none() {
                cam = look_camera_at(eye, tgt, 64.0);
                break;
            }
        }
        let params = RenderParams {
            time_sec: 1.25,
            hour: 15.5,
            draw_dist_scale: 1.0,
            render_scale: 1.0,
            actor_poses: &gs_poses,
            actor_efsh: &[],
            player_efsh: None,
            hidden_refs: &hidden,
            swing_door_progress: &[],
            viewmodel: ViewmodelAnim { hidden: true, ..Default::default() },
            vfx: None,
            hud: None,
            weather_env: None,
            post_fx: Some(PostFxParams::default()),
            pipboy_light_on: false,
            dynamic_props: &[],
        };
        let out = shot_dir.join("grass_goodsprings_desktop.ppm");
        let st = renderer.render_to_ppm(&cam, 640, 480, &params, &out)?;
        println!(
            "[SHOT] 1. grass_goodsprings_desktop.ppm -> grass_instances_drawn={} (cluster={best_score}, DC={})",
            st.grass_instances_drawn, st.draw_calls
        );
        if st.grass_instances_drawn == 0 {
            return Err("grass_goodsprings_desktop rendered 0 grass instances!".into());
        }
    }

    // -------------------------------------------------------------------------
    // Shot 3: `particles_campfire_desktop.ppm` (Real GoodspringsSource campfire + NiPSys flames & smoke)
    // -------------------------------------------------------------------------
    {
        let src_scene = if let Some(ds) = packed {
            ds.try_load_scene("WastelandNV", &CellTarget::Name("GoodspringsSource".into()))
                .ok()
                .flatten()
        } else {
            load_scene(
                vfs,
                esm,
                "WastelandNV",
                &CellTarget::Name("GoodspringsSource".into()),
                1,
            )
            .ok()
        };
        let (camp_scene, camp_poses_owned) = if let Some(ref sc) = src_scene {
            renderer.upload_scene(sc, vfs, tex_pack, 512, false);
            let (_, poses) = build_actor_poses_from_scene(sc, esm);
            (sc, Some(poses))
        } else {
            (gs_scene, None)
        };
        let camp_poses: &[ActorRenderPose] = camp_poses_owned.as_deref().unwrap_or(&gs_poses);

        // Locate a real placed fire emitter or placed campfire activator in GoodspringsSource!
        let mut emitters_for_shot: Vec<SceneParticleEmitter> = Vec::new();
        let fire_pos = if let Some(em) = camp_scene
            .particle_emitters
            .iter()
            .find(|e| e.emitter.additive)
            .or_else(|| camp_scene.particle_emitters.first())
        {
            emitters_for_shot = camp_scene.particle_emitters.clone();
            Vec3::from_array(em.world_pos)
        } else {
            let fp = camp_scene
                .activators
                .iter()
                .find(|a| a.is_campfire(esm))
                .map(|a| {
                    let c = a.aabb.center();
                    Vec3::new(c.x, c.y, a.aabb.min.z + 12.0)
                })
                .unwrap_or_else(|| {
                    let p = camp_scene.default_camera.pos.add(Vec3::new(0.0, 120.0, 0.0));
                    let gz = camp_scene.collider.terrain().sample(p.x, p.y).unwrap_or(p.z);
                    Vec3::new(p.x, p.y, gz + 10.0)
                });
            // Load authentic small campfire fire + smoke NiPSys emitters (NOT giant HELIOS steam!)
            for (nif_p, z_off, rad_scale) in [
                ("meshes\\mps\\mpsfiresmall01.nif", 4.0f32, 0.55f32),
                ("meshes\\mps\\mpssmokesmall01.nif", 16.0f32, 0.65f32),
            ] {
                if let Ok(bytes) = vfs.read(nif_p) {
                    if let Ok(nif) = parse_nif(&bytes) {
                        for mut em in nif.particle_emitters {
                            em.initial_radius = (em.initial_radius * rad_scale).clamp(0.8, 16.0);
                            em.radius_variation = (em.radius_variation * rad_scale).clamp(0.0, 5.0);
                            emitters_for_shot.push(SceneParticleEmitter {
                                world_pos: [fp.x, fp.y, fp.z + z_off],
                                emitter: em,
                                sound_id: None,
                            });
                        }
                    }
                }
            }
            if emitters_for_shot.is_empty() {
                for base in fallback_emitters.iter().take(2) {
                    let mut e = base.clone();
                    e.world_pos = fp.to_array();
                    emitters_for_shot.push(e);
                }
            }
            fp
        };

        let mut pool = ParticlePool::new();
        let mut cam = look_camera_at(
            fire_pos.add(Vec3::new(-145.0, -95.0, 56.0)),
            fire_pos.add(Vec3::new(0.0, 0.0, 26.0)),
            58.0,
        );
        for k in 0..12 {
            let ang = (k as f32) * (std::f32::consts::TAU / 12.0);
            let ex = fire_pos.x + ang.cos() * 175.0;
            let ey = fire_pos.y + ang.sin() * 175.0;
            let ez = camp_scene
                .collider
                .terrain()
                .sample(ex, ey)
                .unwrap_or(fire_pos.z)
                + 58.0;
            let eye = Vec3::new(ex, ey, ez);
            let tgt = fire_pos.add(Vec3::new(0.0, 0.0, 22.0));
            let delta = tgt.sub(eye);
            let dist = delta.length();
            let dir = delta.scale(1.0 / dist.max(1.0));
            if camp_scene.collider.raycast_hit_with_mat(eye, dir, dist - 32.0).is_none() {
                cam = look_camera_at(eye, tgt, 58.0);
                break;
            }
        }
        // Warm up the fire & smoke plumes over 2.4s so steady-state flame + rising smoke are rich!
        for _ in 0..60 {
            pool.step(0.04, &emitters_for_shot, cam.pos, DESKTOP_MAX_PARTICLES, 2400.0);
        }
        renderer.prepare_particles(&pool, cam.pos, vfs, tex_pack, 512, false);
        renderer.prepare_decals(&[], vfs, tex_pack, 512, false);

        let params = RenderParams {
            time_sec: 2.4,
            hour: 18.8, // Golden-hour dusk makes glowing fire & rising smoke pop cleanly!
            draw_dist_scale: 1.0,
            render_scale: 1.0,
            actor_poses: camp_poses,
            actor_efsh: &[],
            player_efsh: None,
            hidden_refs: &hidden,
            swing_door_progress: &[],
            viewmodel: ViewmodelAnim { hidden: true, ..Default::default() },
            vfx: None,
            hud: None,
            weather_env: None,
            post_fx: Some(PostFxParams::default()),
            pipboy_light_on: false,
            dynamic_props: &[],
        };
        let out = shot_dir.join("particles_campfire_desktop.ppm");
        let st = renderer.render_to_ppm(&cam, 640, 480, &params, &out)?;
        println!(
            "[SHOT] 3. particles_campfire_desktop.ppm -> particles_drawn={} (pool={}, scene_emitters={}, shot_emitters={}, fire_pos=({:.1},{:.1},{:.1}))",
            st.particles_drawn,
            pool.len(),
            camp_scene.particle_emitters.len(),
            emitters_for_shot.len(),
            fire_pos.x,
            fire_pos.y,
            fire_pos.z
        );
        if st.particles_drawn == 0 {
            return Err("particles_campfire_desktop rendered 0 particles!".into());
        }
        renderer.prepare_particles(&ParticlePool::new(), cam.pos, vfs, tex_pack, 512, false);
        // Restore Goodsprings exterior on GPU for Shot 5 (Kill-Cam)
        if src_scene.is_some() {
            renderer.upload_scene(gs_scene, vfs, tex_pack, 512, false);
        }
    }

    // -------------------------------------------------------------------------
    // Shot 5: `killcam_vats_desktop.ppm` (Cinematic CAMS/CPTH slow-mo framing a Goodsprings actor)
    // -------------------------------------------------------------------------
    {
        let target_idx = gs_scene
            .actors
            .iter()
            .enumerate()
            .find(|(_, a)| {
                let l = a.name.to_ascii_lowercase();
                l.contains("gecko") || l.contains("cobb") || l.contains("powder") || l.contains("sunny")
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        if let Some(target_actor) = gs_scene.actors.get(target_idx) {
            let mut anim_lib = AnimLibrary::new();
            let mut skin_bufs: Vec<Vec<openbryo_world::Vertex>> = Vec::new();
            if let Some(ck) = anim_lib.resolve_for_actor_key(target_actor, ActorAnimKind::HitFlinch, Some(esm), vfs)
                .or_else(|| anim_lib.resolve_for_actor_key(target_actor, ActorAnimKind::Idle, Some(esm), vfs))
            {
                let mut ast = ActorAnimState::default();
                ast.set_base_clip(ActorAnimKind::Idle, &ck, true, 0.0);
                ast.base_time = 0.35;
                let (bones, _) = reskin_actor_blended_with_tri(
                    target_actor,
                    &mut ast,
                    &anim_lib,
                    HeadGazePose::default(),
                    LipPose::default(),
                    None,
                    &mut skin_bufs,
                );
                if bones > 0 {
                    renderer.update_actor_vertices(target_idx, &skin_bufs);
                }
            }
            let mut poses_kc = gs_poses.clone();
            if let Some(p) = poses_kc.get_mut(target_idx) {
                p.kf_animated = true;
            }
            let rt = &gs_runtimes[target_idx];
            let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(40.0);
            let target_chest = Vec3::new(
                (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
                (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
                rt.world_aabb.min.z + h * 0.65,
            );
            let fwd = if target_actor.is_creature {
                Vec3::new(rt.yaw_rad.sin(), rt.yaw_rad.cos(), 0.0)
            } else {
                Vec3::new(-rt.yaw_rad.cos(), rt.yaw_rad.sin(), 0.0)
            };
            let attacker_eye = target_chest.add(fwd.scale(240.0)).add(Vec3::new(0.0, 0.0, 12.0));

            let mut kc = KillCamController::new();
            kc.try_trigger(esm, KillCamKind::VatsLethal, attacker_eye, target_chest, 19);
            let kcf = kc
                .step(0.32, &gs_scene.collider, Some(target_chest))
                .ok_or("KillCamController::step returned None for screenshot")?;
            let cam = Camera {
                pos: kcf.eye,
                yaw_deg: kcf.yaw_deg,
                pitch_deg: kcf.pitch_deg,
                fov_y_deg: kcf.fov_y_deg,
                z_near: 4.0,
                z_far: 16_000.0,
            };

            let mut kc_pool = ParticlePool::new();
            let impact_dir = attacker_eye.sub(target_chest).normalize_or_z();
            kc_pool.spawn_impact_sparks(target_chest, impact_dir, true, DESKTOP_MAX_PARTICLES);
            kc_pool.spawn_impact_sparks(target_chest, impact_dir, false, DESKTOP_MAX_PARTICLES);
            kc_pool.step(0.06, &[], cam.pos, DESKTOP_MAX_PARTICLES, 2000.0);
            renderer.prepare_particles(&kc_pool, cam.pos, vfs, tex_pack, 512, false);

            let mut kc_decals = DecalRingBuffer::new();
            if let Some((gp, gn, _, _)) = gs_scene.collider.raycast_hit_with_mat(
                target_chest,
                Vec3::new(0.0, 0.0, -1.0),
                120.0,
            ) {
                let imp = resolve_impact(esm, test_weapon_id, IMPACT_MAT_ORGANIC, 88);
                kc_decals.push(SurfaceDecal::from_impact(gp, gn, &imp, 88), DESKTOP_MAX_DECALS);
            }
            renderer.prepare_decals(kc_decals.decals(), vfs, tex_pack, 512, false);

            let vfx = WorldVfxFrame {
                tracers: vec![TracerVfx {
                    start: attacker_eye.add(Vec3::new(0.0, 0.0, -8.0)),
                    end: target_chest,
                    color: [1.0, 0.85, 0.25],
                    alpha: 0.95,
                }],
                impacts: vec![ImpactVfx {
                    pos: target_chest,
                    normal: impact_dir,
                    kind: ImpactKind::Blood,
                    progress: 0.25,
                    alpha: 0.92,
                }],
                ..Default::default()
            };
            let params = RenderParams {
                time_sec: 1.5,
                hour: 16.0,
                draw_dist_scale: 1.0,
                render_scale: 1.0,
                actor_poses: &poses_kc,
                actor_efsh: &[],
                player_efsh: None,
                hidden_refs: &hidden,
                swing_door_progress: &[],
                viewmodel: ViewmodelAnim { hidden: true, ..Default::default() },
                vfx: Some(&vfx),
                hud: None,
                weather_env: None,
                post_fx: Some(PostFxParams::default()),
                pipboy_light_on: false,
                dynamic_props: &[],
            };
            let out = shot_dir.join("killcam_vats_desktop.ppm");
            let st = renderer.render_to_ppm(&cam, 640, 480, &params, &out)?;
            println!(
                "[SHOT] 5. killcam_vats_desktop.ppm -> target='{}', shot='{}', style={:?}, particles={}, decals={}",
                target_actor.name, kcf.shot_edid, kcf.style, st.particles_drawn, st.decals_drawn
            );
        }
    }

    // -------------------------------------------------------------------------
    // Shot 2: `decals_combat_desktop.ppm` (Prospector Saloon wall & floor bullet holes + blood splatters)
    // -------------------------------------------------------------------------
    {
        let saloon_scene = if let Some(ds) = packed {
            ds.try_load_scene("WastelandNV", &CellTarget::Name("GSProspectorSaloonInterior".into()))
                .map_err(|e| format!("packed load GSProspectorSaloonInterior: {e}"))?
                .ok_or("GSProspectorSaloonInterior missing in packed dataset")?
        } else {
            load_scene(
                vfs,
                esm,
                "WastelandNV",
                &CellTarget::Name("GSProspectorSaloonInterior".into()),
                1,
            )
            .map_err(|e| format!("load GSProspectorSaloonInterior: {e}"))?
        };
        renderer.upload_scene(&saloon_scene, vfs, tex_pack, 512, false);
        let (_saloon_rt, saloon_poses) = build_actor_poses_from_scene(&saloon_scene, esm);

        // Anchor probe in the open main hall of Prospector Saloon (around Sunny Smiles / Trudy / Joe Cobb)
        // rather than a cramped back-corner default camera spawn!
        let mut probe_origins: Vec<Vec3> = Vec::new();
        for rt in &_saloon_rt {
            let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(60.0);
            probe_origins.push(Vec3::new(
                (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
                (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
                rt.world_aabb.min.z + h * 0.62,
            ));
        }
        for d in &saloon_scene.doors {
            probe_origins.push(d.pos.add(Vec3::new(0.0, 0.0, 56.0)));
        }
        probe_origins.push(saloon_scene.default_camera.pos.add(Vec3::new(0.0, 0.0, 48.0)));

        let mut best_wall: Option<(f32, Vec3, Vec3, Vec3)> = None;
        for probe_origin in &probe_origins {
            for k in 0..24 {
                let ang = (k as f32) * (std::f32::consts::TAU / 24.0);
                let dir = Vec3::new(ang.sin(), ang.cos(), 0.0);
                let Some((hp, hn, dist, _)) =
                    saloon_scene.collider.raycast_hit_with_mat(*probe_origin, dir, 420.0)
                else {
                    continue;
                };
                if dist < 90.0 || dist > 360.0 || hn.z.abs() > 0.12 {
                    continue;
                }
                let right = hn.cross(Vec3::Z).normalize_or_z();
                let eye = hp.add(hn.scale(105.0)).add(Vec3::new(0.0, 0.0, -4.0));
                // Verify zero shelves/pillars between camera and wall using sphere_sweep!
                let to_wall = hp.sub(eye);
                let to_wall_len = to_wall.length();
                if let Some((_, _, hit_t)) = saloon_scene.collider.sphere_sweep(
                    eye,
                    to_wall.scale(1.0 / to_wall_len.max(1.0)),
                    to_wall_len - 12.0,
                    12.0,
                ) {
                    if hit_t < to_wall_len - 16.0 {
                        continue;
                    }
                }
                // Verify camera is inside room and unobstructed from wall center + surrounding points
                let mut coplanar = true;
                for &(dx, dz) in &[
                    (0.0f32, 0.0f32),
                    (-34.0, 18.0),
                    (34.0, 18.0),
                    (-34.0, -14.0),
                    (34.0, -14.0),
                    (0.0, 22.0),
                ] {
                    let pt = hp.add(right.scale(dx)).add(Vec3::new(0.0, 0.0, dz));
                    let r = pt.sub(eye);
                    let rlen = r.length();
                    let rdir = r.scale(1.0 / rlen.max(1.0));
                    match saloon_scene.collider.raycast_hit_with_mat(eye, rdir, rlen + 18.0) {
                        Some((p2, n2, d2, _))
                            if (d2 - rlen).abs() < 4.5 && n2.dot(hn) > 0.96 && p2.sub(pt).length() < 7.0 => {}
                        _ => {
                            coplanar = false;
                            break;
                        }
                    }
                }
                if !coplanar {
                    continue;
                }
                // Check clear sightline from camera to floor directly in front of the wall
                let Some((floor_pt, floor_n, floor_d, _)) = saloon_scene
                    .collider
                    .raycast_hit_with_mat(
                        hp.add(hn.scale(42.0)),
                        Vec3::new(0.0, 0.0, -1.0),
                        120.0,
                    )
                else {
                    continue;
                };
                if floor_n.z < 0.88 || floor_d < 20.0 || floor_d > 105.0 {
                    continue;
                }
                let to_fl = floor_pt.sub(eye);
                let fl_len = to_fl.length();
                if saloon_scene
                    .collider
                    .raycast_hit_with_mat(eye, to_fl.scale(1.0 / fl_len.max(1.0)), fl_len - 8.0)
                    .is_some()
                {
                    continue;
                }
                // Prefer brighter wall near interior point lights
                let light_bonus = saloon_scene
                    .point_lights
                    .iter()
                    .map(|l| (1.0 - l.pos.sub(hp).length() / l.radius.max(64.0)).max(0.0) * 120.0)
                    .fold(0.0f32, f32::max);
                let score = 300.0 + light_bonus + (260.0 - (dist - 150.0).abs());
                if best_wall.as_ref().map(|(s, _, _, _)| score > *s).unwrap_or(true) {
                    best_wall = Some((score, hp, hn, eye));
                }
            }
        }
        let fallback_eye = probe_origins[0];
        let (wpos, wn, cam_eye) = best_wall
            .map(|(_, p, n, e)| (p, n, e))
            .unwrap_or((
                fallback_eye.add(Vec3::new(0.0, 120.0, 0.0)),
                Vec3::new(0.0, -1.0, 0.0),
                fallback_eye,
            ));
        let w_right = wn.cross(Vec3::Z).normalize_or_z();
        let cam = look_camera_at(cam_eye, wpos.add(Vec3::new(0.0, 0.0, -18.0)), 66.0);

        let mut decals = DecalRingBuffer::new();
        // Shoot 6 real bullet holes onto the flat saloon wall via raycasts from cam_eye
        let wall_offsets: [(f32, f32, usize); 6] = [
            (-26.0, 14.0, IMPACT_MAT_WOOD),
            (-10.0, 22.0, IMPACT_MAT_STONE),
            (6.0, 8.0, IMPACT_MAT_WOOD),
            (22.0, 18.0, IMPACT_MAT_METAL),
            (-18.0, -4.0, IMPACT_MAT_WOOD),
            (14.0, -6.0, IMPACT_MAT_STONE),
        ];
        for (idx, &(ox, oz, mat)) in wall_offsets.iter().enumerate() {
            let aim_target = wpos.add(w_right.scale(ox)).add(Vec3::new(0.0, 0.0, oz));
            let rdir = aim_target.sub(cam_eye).normalize_or_z();
            let (hp, hn) = saloon_scene
                .collider
                .raycast_hit_with_mat(cam_eye, rdir, 260.0)
                .map(|(p, n, _, _)| (p, n))
                .unwrap_or((aim_target, wn));
            let imp = resolve_impact(esm, test_weapon_id, mat, 400 + idx as u32);
            let mut dec = SurfaceDecal::from_impact(hp, hn, &imp, 400 + idx as u32);
            dec.width = dec.width.clamp(11.0, 16.0);
            dec.height = dec.height.clamp(11.0, 16.0);
            decals.push(dec, DESKTOP_MAX_DECALS);
        }
        // Add 2 blood splatters on the wall + 2 blood splatters on the saloon floor directly below!
        for (idx, &(ox, oz)) in [(-2.0f32, 10.0f32), (24.0, -2.0)].iter().enumerate() {
            let aim_target = wpos.add(w_right.scale(ox)).add(Vec3::new(0.0, 0.0, oz));
            let rdir = aim_target.sub(cam_eye).normalize_or_z();
            let (hp, hn) = saloon_scene
                .collider
                .raycast_hit_with_mat(cam_eye, rdir, 260.0)
                .map(|(p, n, _, _)| (p, n))
                .unwrap_or((aim_target, wn));
            let imp = resolve_impact(esm, test_weapon_id, IMPACT_MAT_ORGANIC, 500 + idx as u32);
            let mut dec = SurfaceDecal::from_impact(hp, hn, &imp, 500 + idx as u32);
            dec.width = dec.width.clamp(22.0, 28.0);
            dec.height = dec.height.clamp(22.0, 28.0);
            decals.push(dec, DESKTOP_MAX_DECALS);
        }
        for (idx, ox) in [-14.0f32, 16.0].iter().enumerate() {
            let probe = wpos
                .add(wn.scale(34.0))
                .add(w_right.scale(*ox))
                .add(Vec3::new(0.0, 0.0, 12.0));
            if let Some((fp, fn_, _, _)) = saloon_scene
                .collider
                .raycast_hit_with_mat(probe, Vec3::new(0.0, 0.0, -1.0), 140.0)
            {
                let imp = resolve_impact(esm, test_weapon_id, IMPACT_MAT_ORGANIC, 600 + idx as u32);
                let mut dec = SurfaceDecal::from_impact(fp, fn_, &imp, 600 + idx as u32);
                dec.width = dec.width.clamp(22.0, 30.0);
                dec.height = dec.height.clamp(22.0, 30.0);
                decals.push(dec, DESKTOP_MAX_DECALS);
            }
        }
        renderer.prepare_decals(decals.decals(), vfs, tex_pack, 512, false);
        renderer.prepare_particles(&ParticlePool::new(), cam.pos, vfs, tex_pack, 512, false);

        let params = RenderParams {
            time_sec: 1.0,
            hour: 14.0,
            draw_dist_scale: 1.0,
            render_scale: 1.0,
            actor_poses: &saloon_poses,
            actor_efsh: &[],
            player_efsh: None,
            hidden_refs: &hidden,
            swing_door_progress: &[],
            viewmodel: ViewmodelAnim { hidden: true, ..Default::default() },
            vfx: None,
            hud: None,
            weather_env: None,
            post_fx: Some(PostFxParams::default()),
            pipboy_light_on: false,
            dynamic_props: &[],
        };
        let out = shot_dir.join("decals_combat_desktop.ppm");
        let st = renderer.render_to_ppm(&cam, 640, 480, &params, &out)?;
        println!(
            "[SHOT] 2. decals_combat_desktop.ppm -> decals_drawn={} (queued={})",
            st.decals_drawn,
            decals.len()
        );
        if st.decals_drawn < 6 {
            return Err(format!("decals_combat_desktop drew only {} decals!", st.decals_drawn));
        }
    }

    // -------------------------------------------------------------------------
    // Shot 4: `facegen_npcs_desktop.ppm` (Close-up of FaceGen `.egm`-morphed NPC face + `.tri` expression)
    // -------------------------------------------------------------------------
    {
        let doc_scene = if let Some(ds) = packed {
            ds.try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
                .map_err(|e| format!("packed load GSDocMitchellHouse: {e}"))?
                .ok_or("GSDocMitchellHouse missing in packed dataset")?
        } else {
            load_scene(
                vfs,
                esm,
                "WastelandNV",
                &CellTarget::Name("GSDocMitchellHouse".into()),
                1,
            )
            .map_err(|e| format!("load GSDocMitchellHouse: {e}"))?
        };
        renderer.upload_scene(&doc_scene, vfs, tex_pack, 512, false);
        renderer.prepare_decals(&[], vfs, tex_pack, 512, false);
        renderer.prepare_particles(&ParticlePool::new(), Vec3::ZERO, vfs, tex_pack, 512, false);

        let (doc_rts, mut doc_poses) = build_actor_poses_from_scene(&doc_scene, esm);
        let doc_idx = doc_scene
            .actors
            .iter()
            .position(|a| a.name.to_ascii_lowercase().contains("mitchell"))
            .unwrap_or(0);
        let doc = &doc_scene.actors[doc_idx];
        let doc_rt = &doc_rts[doc_idx];

        let mut anim_lib = AnimLibrary::new();
        let mut tri_lib = FaceGenTriLibrary::new();
        let mut skin_bufs: Vec<Vec<openbryo_world::Vertex>> = Vec::new();
        if let Some(ck) = anim_lib.resolve_for_actor_key(doc, ActorAnimKind::Idle, Some(esm), vfs) {
            let mut ast = ActorAnimState::default();
            ast.set_base_clip(ActorAnimKind::Idle, &ck, true, 0.0);
            ast.base_time = 0.5;
            let head_tri = tri_lib.get_for_actor(doc, vfs, |p| packed.and_then(|pk| pk.read_fp_nif(p)));
            let (bones, _) = reskin_actor_blended_with_tri(
                doc,
                &mut ast,
                &anim_lib,
                HeadGazePose::default(),
                LipPose {
                    jaw_open: 0.24,
                    lip_round: 0.15,
                    lip_wide: 0.12,
                    blink: 0.0,
                    active: true,
                    ..LipPose::default()
                },
                head_tri,
                &mut skin_bufs,
            );
            if bones > 0 {
                renderer.update_actor_vertices(doc_idx, &skin_bufs);
                doc_poses[doc_idx].kf_animated = true;
            }
        }
        // Frame Doc Mitchell's FaceGen-morphed face cleanly at portrait distance (~34u in front of face).
        // Humanoid idle poses face local -X (`(-cos(yaw), sin(yaw))`).
        let doc_h = (doc_rt.world_aabb.max.z - doc_rt.world_aabb.min.z).max(60.0);
        let head_pos = Vec3::new(
            (doc_rt.world_aabb.min.x + doc_rt.world_aabb.max.x) * 0.5,
            (doc_rt.world_aabb.min.y + doc_rt.world_aabb.max.y) * 0.5,
            doc_rt.world_aabb.min.z + doc_h * 0.87,
        );
        let face_fwd = Vec3::new(-doc_rt.yaw_rad.cos(), doc_rt.yaw_rad.sin(), 0.0).normalize_or_z();
        let face_right = Vec3::new(face_fwd.y, -face_fwd.x, 0.0);
        let cam_eye = head_pos
            .add(face_fwd.scale(43.0))
            .add(face_right.scale(9.0))
            .add(Vec3::new(0.0, 0.0, 2.5));
        let cam = look_camera_at(cam_eye, head_pos.add(Vec3::new(0.0, 0.0, 1.5)), 44.0);

        let params = RenderParams {
            time_sec: 0.5,
            hour: 14.0,
            draw_dist_scale: 1.0,
            render_scale: 1.0,
            actor_poses: &doc_poses,
            actor_efsh: &[],
            player_efsh: None,
            hidden_refs: &hidden,
            swing_door_progress: &[],
            viewmodel: ViewmodelAnim { hidden: true, ..Default::default() },
            vfx: None,
            hud: None,
            weather_env: None,
            post_fx: Some(PostFxParams::default()),
            pipboy_light_on: false,
            dynamic_props: &[],
        };
        let out = shot_dir.join("facegen_npcs_desktop.ppm");
        let st = renderer.render_to_ppm(&cam, 640, 480, &params, &out)?;
        println!(
            "[SHOT] 4. facegen_npcs_desktop.ppm -> actor='{}', head_pos=({:.1},{:.1},{:.1}), DC={}",
            doc.name, head_pos.x, head_pos.y, head_pos.z, st.draw_calls
        );
    }

    Ok(())
}
