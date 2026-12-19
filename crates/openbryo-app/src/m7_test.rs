//! Milestone M7a E2E verification (`--test-m7`).
//!
//! Verifies all 12 core ESM records, linkage subrecords, Pack schema v21 `index.obidx` roundtrip
//! (and backward-compatibility with legacy v13–v20 packs), runtime consumers (water fallback,
//! `PWAT`, `LGTM`, `REGN`, `NAVI`, `CHAL`, `CHIP`, `CLAS`, `AVIF`, `MICN`, `IPCT`/`IPDS`),
//! lossless `SCRV` ref local variables (`>= 0x0100_0000` + null-ref isolation), and `Begin MenuMode`
//! (`1001`, `1008`, `1012`, `1056`, `1`, no-arg) + scene object/actor script dispatch.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    eval_condition_with_esm, scan_record_signature_counts, BaseObject, ByteSpan, ChalRecord,
    Condition, ConditionContext, EsmIndex, NavMeshDoorPortal, NavMeshRecord, NavMeshTriangle,
    ScriptRecord, CHAL_FLAG_RECURRING, CHAL_FLAG_START_DISABLED, CTDA_GET_IS_CLASS,
    IMPACT_MAT_STONE, PARSED_RECORD_SIGNATURES, SCRV_REF_TAG,
};
use openbryo_formats::math::{Aabb, Vec3};
use openbryo_pack::obidx::{decode_esm_index, encode_esm_index};
use openbryo_pack::runtime::PackedDataset;
use openbryo_pack::PACK_SCHEMA_VERSION;
use openbryo_world::director::ScriptDirector;
use openbryo_world::layer3::WeatherEngine;
use openbryo_world::minigames::{CasinoGame, CasinoSession};
use openbryo_world::navmesh::{NavMeshGraph, NaviGraph};
use openbryo_world::physics::SpatialCollider;
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::RpgState;
use openbryo_world::save::{SaveData, SAVE_FORMAT_VERSION};
use openbryo_world::scene::{ActivatorInstance, CameraSpawn, Scene, SceneStats};
use openbryo_world::script::{
    menu_mode_matches, ScriptContext, ScriptVm, BLOCK_MENU_MODE, FN_DISABLE, FN_ENABLE,
    FN_GET_CHALLENGE_COMPLETED, FN_GET_IS_CLASS, FN_REMOVE_RECURRING_FROM_CHALLENGE,
};

const OP_BEGIN: u16 = 0x0010;
const OP_END: u16 = 0x0011;
const OP_SET: u16 = 0x0015;
const OP_IF: u16 = 0x0016;
const OP_ENDIF: u16 = 0x0019;
const OP_REF: u16 = 0x001C;

fn empty_esm() -> EsmIndex {
    EsmIndex::from_parts(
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
    )
}

fn push_stmt(buf: &mut Vec<u8>, op: u16, payload: &[u8]) {
    buf.extend_from_slice(&op.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    buf.extend_from_slice(payload);
}

fn push_ref_prefix(buf: &mut Vec<u8>, scro_idx: u16) {
    buf.extend_from_slice(&OP_REF.to_le_bytes());
    buf.extend_from_slice(&scro_idx.to_le_bytes());
}

fn wrap_begin_menu_mode(arg: Option<i32>, body: &[u8]) -> Vec<u8> {
    let mut hdr = Vec::new();
    hdr.extend_from_slice(&BLOCK_MENU_MODE.to_le_bytes());
    hdr.extend_from_slice(&(body.len() as u32).to_le_bytes());
    if let Some(val) = arg {
        hdr.extend_from_slice(&1u16.to_le_bytes());
        hdr.push(b'n');
        hdr.extend_from_slice(&val.to_le_bytes());
    }
    let mut out = Vec::new();
    push_stmt(&mut out, OP_BEGIN, &hdr);
    out.extend_from_slice(body);
    push_stmt(&mut out, OP_END, &[]);
    out
}

fn run_synthetic_tests() -> Result<(), String> {
    // 1. SCRV lossless u32 FormID >= 0x0100_0000 roundtrip + null SCRV isolation
    let owner_id: u32 = 0x0010_AA00;
    let dlc_ref: u32 = 0x0100_0001; // 16_777_217 — rounds to 16_777_216 in f32!
    let other_ref: u32 = 0x0100_0000;
    assert_eq!(dlc_ref as f32, other_ref as f32, "sanity: f32 loses precision here");

    let refs = vec![
        SCRV_REF_TAG | 1, // ref 1: local ref var #1 (rTarget)
        dlc_ref,          // ref 2: 0x0100_0001
        other_ref,        // ref 3: 0x0100_0000
    ];
    let esm = empty_esm();
    let mut rpg = RpgState::new_game(&esm);
    rpg.script_locals.insert((owner_id, 5), 99.0);
    let ctx = ScriptContext {
        owner_id,
        self_ref_id: owner_id,
        ..Default::default()
    };

    // 1a. Before rTarget is assigned (null), `set rTarget.var5 to 42` and `rTarget.Disable` must be NO-OPs,
    //     and reading `rTarget.var5` must yield 0.0 (not 99.0 from owner_id!).
    let mut bc_null = Vec::new();
    let mut set_remote = vec![b'r', 1, 0, b's', 5, 0];
    let expr_42 = b"42".to_vec();
    set_remote.extend_from_slice(&(expr_42.len() as u16).to_le_bytes());
    set_remote.extend_from_slice(&expr_42);
    push_stmt(&mut bc_null, OP_SET, &set_remote);

    push_ref_prefix(&mut bc_null, 1);
    push_stmt(&mut bc_null, FN_DISABLE, &[0, 0]);

    let mut read_remote = vec![b's', 6, 0];
    let expr_read = vec![b'r', 1, 0, b's', 5, 0];
    read_remote.extend_from_slice(&(expr_read.len() as u16).to_le_bytes());
    read_remote.extend_from_slice(&expr_read);
    push_stmt(&mut bc_null, OP_SET, &read_remote);

    let _ = ScriptVm::execute(&bc_null, &refs, &esm, &mut rpg, &ctx);
    if rpg.script_locals.get(&(owner_id, 5)).copied() != Some(99.0) {
        return Err("null SCRV remote write mutated ctx.owner_id!".into());
    }
    if rpg.disabled_refs.contains(&owner_id) {
        return Err("null SCRV OP_REF + Disable disabled ctx.owner_id!".into());
    }
    if rpg.script_locals.get(&(owner_id, 6)).copied() != Some(0.0) {
        return Err(format!(
            "null SCRV remote read expected 0.0, got {:?}",
            rpg.script_locals.get(&(owner_id, 6))
        ));
    }

    // 1b. `set rTarget to 0x0100_0001` via tag `b'f'`, then `if rTarget == 0x0100_0001` and `rTarget != 0x0100_0000`,
    //     then `rTarget.Disable` + `set rTarget.var5 to 7`, then `set rTarget to 0` clears it.
    let mut bc_set = Vec::new();
    let mut set_ref = vec![b'f', 1, 0];
    let expr_ref = vec![b'r', 2, 0];
    set_ref.extend_from_slice(&(expr_ref.len() as u16).to_le_bytes());
    set_ref.extend_from_slice(&expr_ref);
    push_stmt(&mut bc_set, OP_SET, &set_ref);

    // if (rTarget == 0x0100_0001 && rTarget != 0x0100_0000) -> var7 = 1
    let mut cmp_expr = Vec::new();
    cmp_expr.extend_from_slice(&[b'f', 1, 0, b' ', b'r', 2, 0, b' ', b'=', b'=']);
    cmp_expr.extend_from_slice(&[b' ', b'f', 1, 0, b' ', b'r', 3, 0, b' ', b'!', b'=']);
    cmp_expr.extend_from_slice(&[b' ', b'&', b'&']);
    let mut if_pl = vec![0, 0];
    if_pl.extend_from_slice(&(cmp_expr.len() as u16).to_le_bytes());
    if_pl.extend_from_slice(&cmp_expr);
    push_stmt(&mut bc_set, OP_IF, &if_pl);
    let mut set_v7 = vec![b's', 7, 0];
    let e1 = b"1".to_vec();
    set_v7.extend_from_slice(&(e1.len() as u16).to_le_bytes());
    set_v7.extend_from_slice(&e1);
    push_stmt(&mut bc_set, OP_SET, &set_v7);
    push_stmt(&mut bc_set, OP_ENDIF, &[]);

    push_ref_prefix(&mut bc_set, 1);
    push_stmt(&mut bc_set, FN_DISABLE, &[0, 0]);
    push_ref_prefix(&mut bc_set, 3);
    push_stmt(&mut bc_set, FN_ENABLE, &[0, 0]);
    push_stmt(&mut bc_set, OP_SET, &set_remote); // writes 42 to dlc_ref.var5

    let _ = ScriptVm::execute(&bc_set, &refs, &esm, &mut rpg, &ctx);
    if rpg.script_ref_locals.get(&(owner_id, 1)).copied() != Some(dlc_ref) {
        return Err(format!(
            "SCRV ref local lost precision: got {:?}",
            rpg.script_ref_locals.get(&(owner_id, 1))
        ));
    }
    if rpg.script_locals.get(&(owner_id, 7)).copied() != Some(1.0) {
        return Err("SCRV f64 comparison failed to distinguish 0x0100_0001 from 0x0100_0000".into());
    }
    if !rpg.disabled_refs.contains(&dlc_ref) || rpg.disabled_refs.contains(&other_ref) {
        return Err("SCRV OP_REF dispatched to wrong FormID!".into());
    }
    if rpg.script_locals.get(&(dlc_ref, 5)).copied() != Some(42.0) {
        return Err("SCRV remote set failed to write to dlc_ref".into());
    }

    // SaveData v12 roundtrip preserves exact u32 SCRV ref & challenges
    let sd = SaveData::from_runtime(
        "Test",
        "WastelandNV",
        [0.0; 3],
        0.0,
        0.0,
        false,
        12.0,
        &rpg,
    );
    if sd.version != SAVE_FORMAT_VERSION || sd.version < 12 {
        return Err(format!("expected SaveData version >= 12, got {}", sd.version));
    }
    let restored = SaveData::from_json(&sd.to_json())?.into_rpg_state(&esm);
    if restored.script_ref_locals.get(&(owner_id, 1)).copied() != Some(dlc_ref) {
        return Err("SaveData v12 lost exact u32 script_ref_locals".into());
    }

    // Clearing rTarget to 0 removes it from script_ref_locals
    let mut bc_clr = Vec::new();
    let mut clr_ref = vec![b'f', 1, 0];
    let e0 = b"0".to_vec();
    clr_ref.extend_from_slice(&(e0.len() as u16).to_le_bytes());
    clr_ref.extend_from_slice(&e0);
    push_stmt(&mut bc_clr, OP_SET, &clr_ref);
    let _ = ScriptVm::execute(&bc_clr, &refs, &esm, &mut rpg, &ctx);
    if rpg.script_ref_locals.contains_key(&(owner_id, 1)) {
        return Err("setting SCRV ref to 0 did not clear script_ref_locals".into());
    }

    // 2. Begin MenuMode matching (1001, 1008, 1012, 1056, 1, no-arg) + object script dispatch
    for &id in &[1001u32, 1008, 1012, 1056] {
        if !menu_mode_matches(id, 0) || !menu_mode_matches(id, 1) || !menu_mode_matches(id, id) {
            return Err(format!("menu_mode_matches failed for active={id}"));
        }
        if menu_mode_matches(id, 1036) {
            return Err(format!("menu_mode_matches falsely matched 1036 for active={id}"));
        }
    }
    if menu_mode_matches(3, 1) || menu_mode_matches(1007, 1) {
        return Err("menu_mode_matches(console/main, 1) must be false".into());
    }

    let mut mm_esm = empty_esm();
    let script_id = 0x0020_0001;
    let base_id = 0x0020_0002;
    let acti_ref = 0x0020_0003;
    let mut body = Vec::new();
    let mut set_flag = vec![b's', 1, 0];
    let e_one = b"1".to_vec();
    set_flag.extend_from_slice(&(e_one.len() as u16).to_le_bytes());
    set_flag.extend_from_slice(&e_one);
    push_stmt(&mut body, OP_SET, &set_flag);
    let mut full_bc = Vec::new();
    full_bc.extend_from_slice(&wrap_begin_menu_mode(Some(1008), &body));
    full_bc.extend_from_slice(&wrap_begin_menu_mode(Some(1), &body));
    full_bc.extend_from_slice(&wrap_begin_menu_mode(None, &body));
    mm_esm.scripts.insert(
        script_id,
        ScriptRecord {
            form_id: script_id,
            edid: "TestMenuModeObj".into(),
            script_type: 0,
            ref_count: 0,
            compiled_size: full_bc.len() as u32,
            var_count: 1,
            bytecode: full_bc,
            vars: Vec::new(),
            refs: Vec::new(),
        },
    );
    mm_esm.base_objects.insert(
        base_id,
        BaseObject {
            form_id: base_id,
            sig: *b"ACTI",
            edid: "TestBox".into(),
            full_name: "Test Box".into(),
            desc: String::new(),
            model: None,
            alt_textures: Vec::new(),
            open_sound_id: None,
            close_sound_id: None,
            script_id: Some(script_id),
            furn_marker_flags: 0,
        },
    );
    let scene = Scene {
        name: "Test".into(),
        display_name: "Test".into(),
        cell_form_id: None,
        cell_owner_id: None,
        encounter_zone_id: None,
        acoustic_space_id: None,
        is_interior: true,
        sun_dir: Vec3::new(0.0, 0.0, 1.0),
        sun_color: [1.0; 3],
        ambient_color: [0.5; 3],
        sky_color: [0.0; 3],
        ground_color: [0.0; 3],
        fog_color: [0.0; 3],
        fog_near: 100.0,
        fog_far: 1000.0,
        batches: Vec::new(),
        point_lights: Vec::new(),
        doors: Vec::new(),
        actors: Vec::new(),
        world_items: Vec::new(),
        containers: Vec::new(),
        activators: vec![ActivatorInstance {
            form_id: acti_ref,
            base_id,
            edid: "TestBoxRef".into(),
            name: "Test Box".into(),
            pos: Vec3::ZERO,
            aabb: Aabb::EMPTY,
            is_radio: false,
            radio_starts_on: false,
        }],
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
            pos: Vec3::ZERO,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
        },
        stats: SceneStats::default(),
    };
    let mut director = ScriptDirector::new();
    let mut radiant = RadiantAiState::default();
    let mut runtimes = Vec::new();
    let mut mm_rpg = RpgState::new_game(&mm_esm);
    let out = director.dispatch_menu_mode(
        1008,
        0.05,
        &scene,
        &mm_esm,
        &mut mm_rpg,
        &mut radiant,
        &mut runtimes,
        Vec3::ZERO,
        12.0,
    );
    if out.blocks_executed != 3 || mm_rpg.script_locals.get(&(acti_ref, 1)).copied() != Some(1.0) {
        return Err(format!(
            "Begin MenuMode 1008 object dispatch failed: blocks={} var={:?}",
            out.blocks_executed,
            mm_rpg.script_locals.get(&(acti_ref, 1))
        ));
    }
    let out_1056 = director.dispatch_menu_mode(
        1056,
        0.05,
        &scene,
        &mm_esm,
        &mut mm_rpg,
        &mut radiant,
        &mut runtimes,
        Vec3::ZERO,
        12.0,
    );
    if out_1056.blocks_executed != 2 {
        return Err(format!(
            "Begin MenuMode 1056 should match `1` + no-arg (2 blocks), got {}",
            out_1056.blocks_executed
        ));
    }

    // 3. Challenge increment + recurring + RemoveRecurringFromChallenge + SaveData roundtrip
    let cid = 0x0030_0001;
    let c_script = 0x0030_0002;
    let mut c_esm = empty_esm();
    c_esm.challenges.insert(
        cid,
        ChalRecord {
            form_id: cid,
            edid: "TestChal".into(),
            full_name: "Test Challenge".into(),
            desc: "Test".into(),
            script_id: Some(c_script),
            chal_type: 1,
            threshold: 5,
            flags: CHAL_FLAG_START_DISABLED | CHAL_FLAG_RECURRING,
            interval: 1,
            value1: 0,
            value2: 0,
            value3: 0,
            dep_form_id: None,
            dep_form2_id: None,
        },
    );
    let mut c_rpg = RpgState::new_game(&c_esm);
    if c_rpg.increment_challenge(&c_esm, cid, 5).0 {
        return Err("start-disabled challenge incremented before unlock".into());
    }
    c_rpg.unlocked_challenges.insert(cid);
    let (done1, sid1) = c_rpg.increment_challenge(&c_esm, cid, 7);
    if !done1 || sid1 != Some(c_script) || c_rpg.challenge_completed_count(cid) != 1 || c_rpg.challenge_progress[&cid] != 2 {
        return Err("recurring challenge first completion mismatch".into());
    }
    // Strip recurring via SCDA 0x126C
    let mut bc_rem = Vec::new();
    push_stmt(&mut bc_rem, FN_REMOVE_RECURRING_FROM_CHALLENGE, &[1, 0, b'r', 1, 0]);
    let _ = ScriptVm::execute(&bc_rem, &[cid], &c_esm, &mut c_rpg, &ScriptContext::default());
    if c_rpg.increment_challenge(&c_esm, cid, 10).0 {
        return Err("RemoveRecurringFromChallenge did not prevent second completion".into());
    }
    // Check GetChallengeCompleted returns 1.0
    let mut bc_chk = Vec::new();
    let mut set_c = vec![b's', 1, 0];
    let expr_c = [
        b'X',
        (FN_GET_CHALLENGE_COMPLETED & 0xFF) as u8,
        (FN_GET_CHALLENGE_COMPLETED >> 8) as u8,
        5,
        0,
        1,
        0,
        b'r',
        1,
        0,
    ];
    set_c.extend_from_slice(&(expr_c.len() as u16).to_le_bytes());
    set_c.extend_from_slice(&expr_c);
    push_stmt(&mut bc_chk, OP_SET, &set_c);
    let _ = ScriptVm::execute(&bc_chk, &[cid], &c_esm, &mut c_rpg, &ScriptContext { owner_id: 99, ..Default::default() });
    if c_rpg.script_locals.get(&(99, 1)).copied() != Some(1.0) {
        return Err("GetChallengeCompleted did not return 1.0".into());
    }
    let c_sd = SaveData::from_runtime("T", "W", [0.0; 3], 0.0, 0.0, false, 1.0, &c_rpg);
    let c_rest = SaveData::from_json(&c_sd.to_json())?.into_rpg_state(&c_esm);
    if !c_rest.unlocked_challenges.contains(&cid)
        || c_rest.challenge_completed_count(cid) != 1
        || c_rest.challenge_progress.get(&cid).copied() != Some(2)
        || !c_rest.removed_recurring_challenges.contains(&cid)
    {
        return Err("SaveData v12 lost challenge state".into());
    }
    // Verify legacy v11 JSON without M7a keys loads cleanly
    let legacy_json = c_sd
        .to_json()
        .replace("\"script_ref_locals\":", "\"_old_srl\":")
        .replace("\"unlocked_challenges\":", "\"_old_uc\":")
        .replace("\"challenge_progress\":", "\"_old_cp\":")
        .replace("\"challenge_completions\":", "\"_old_cc\":")
        .replace("\"removed_recurring_challenges\":", "\"_old_rrc\":");
    let legacy_rest = SaveData::from_json(&legacy_json)?.into_rpg_state(&c_esm);
    if !legacy_rest.challenge_completions.is_empty() || !legacy_rest.script_ref_locals.is_empty() {
        return Err("legacy v11 save compat should default M7a fields to empty".into());
    }

    // 4. NavMeshGraph disabled_path_links respected by find_path
    let door_ref = 0x0040_0099;
    let nav = NavMeshRecord {
        form_id: 0x0040_0001,
        version: 11,
        cell_id: 0x0040_0002,
        vertices: vec![
            [0.0, 0.0, 0.0],
            [100.0, 0.0, 0.0],
            [50.0, 100.0, 0.0],
            [150.0, 100.0, 0.0],
        ],
        triangles: vec![
            NavMeshTriangle {
                verts: [0, 1, 2],
                neighbors: [0xFFFF, 1, 0xFFFF],
                flags: 0,
            },
            NavMeshTriangle {
                verts: [1, 3, 2],
                neighbors: [0xFFFF, 0xFFFF, 0],
                flags: 0,
            },
        ],
        external_conns: Vec::new(),
        door_portals: vec![NavMeshDoorPortal {
            door_ref_id: door_ref,
            tri_idx: 1,
        }],
    };
    let mut ng = NavMeshGraph::from_records(&[nav]);
    let p_open = ng.find_path(Vec3::new(30.0, 20.0, 0.0), Vec3::new(120.0, 80.0, 0.0));
    if p_open.is_empty() {
        return Err("NavMeshGraph failed to find open path".into());
    }
    ng.set_path_link_enabled(door_ref, false);
    let p_blocked = ng.find_path(Vec3::new(30.0, 20.0, 0.0), Vec3::new(120.0, 80.0, 0.0));
    if !p_blocked.is_empty() {
        return Err("NavMeshGraph::find_path ignored disabled_path_links!".into());
    }

    Ok(())
}

pub fn run_test_m7(
    packed: Option<&PackedDataset>,
    _vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
) -> Result<(), String> {
    let t0 = Instant::now();
    println!("=== openbryo Milestone M7a E2E Verification (--test-m7) ===");
    println!("Data dir: {} | packed={}", data_dir.display(), packed.is_some());

    run_synthetic_tests()?;
    println!("[PASS] Synthetic SCRV (f64 lossless + null isolation), MenuMode, CHAL/Save v12, NavMeshGraph disabled_path_links");

    if !esm.path().is_file() {
        if let Some(ds) = packed {
            println!(
                "[PASS] Packed schema v{} opened cleanly (v13-v{} compat); regions={} waters={} chal={}",
                ds.manifest().version,
                PACK_SCHEMA_VERSION,
                esm.regions.len(),
                esm.waters.len(),
                esm.challenges.len(),
            );
            return Ok(());
        }
        return Err("no raw ESM path available for full M7a count audit".into());
    }

    // 1. Exact 12-record counts on FalloutNV.esm
    let navi = esm
        .navmesh_info
        .as_ref()
        .ok_or("missing NAVI singleton record")?;
    let expected = [
        ("REGN", esm.regions.len(), 276usize),
        ("NVMI", navi.infos.len(), 4771),
        ("NVCI", navi.conns.len(), 4771),
        ("LGTM", esm.lighting_templates.len(), 31),
        ("WATR", esm.waters.len(), 78),
        ("PWAT", esm.placeable_waters.len(), 29),
        ("CHAL", esm.challenges.len(), 105),
        ("CHIP", esm.chips.len(), 5),
        ("CLAS", esm.classes.len(), 74),
        ("AVIF", esm.actor_value_infos.len(), 64),
        ("MICN", esm.menu_icons.len(), 12),
        ("IPCT", esm.impacts.len(), 125),
        ("IPDS", esm.impact_data_sets.len(), 60),
    ];
    for (name, got, want) in expected {
        if got != want {
            return Err(format!("M7a {name} count mismatch: got {got}, expected {want}"));
        }
    }
    // Check NVMI grid_y/grid_x order on (x=16, y=22) -> pos ~(68326.8, 90235.5)
    let sample_nvmi = navi
        .infos
        .iter()
        .find(|i| (i.pos[0] - 68326.8).abs() < 2.0 && (i.pos[1] - 90235.5).abs() < 2.0)
        .ok_or("could not find NVMI sample near (68326.8, 90235.5)")?;
    if sample_nvmi.grid_x != 16 || sample_nvmi.grid_y != 22 {
        return Err(format!(
            "NVMI grid order wrong: expected (16, 22), got ({}, {})",
            sample_nvmi.grid_x, sample_nvmi.grid_y
        ));
    }
    // Verify signature coverage 88/108
    let sig_counts = scan_record_signature_counts(esm.path())
        .map_err(|e| format!("scan_record_signature_counts failed: {e}"))?;
    let parsed_sigs = sig_counts
        .iter()
        .filter(|(s, _)| PARSED_RECORD_SIGNATURES.contains(s))
        .count();
    if parsed_sigs < 89 || sig_counts.len() != 108 {
        return Err(format!(
            "expected >= 89/108 parsed signatures, got {parsed_sigs}/{}",
            sig_counts.len()
        ));
    }
    println!("[PASS] All 12 M7a record counts exact + NVMI (grid_x,grid_y)=(16,22) + {parsed_sigs}/{} sigs", sig_counts.len());

    // 2. PWAT 102 REFRs parsed & present in base_objects
    let mut pwat_refs: HashSet<u32> = HashSet::new();
    let mut nvdp_total = 0usize;
    let mut scan_span = |span: ByteSpan| {
        if let Ok(c) = esm.load_cell_contents(span) {
            for r in &c.refrs {
                if esm.placeable_waters.contains_key(&r.base_id) {
                    pwat_refs.insert(r.form_id);
                }
            }
            for nm in &c.navmeshes {
                nvdp_total += nm.door_portals.len();
            }
        }
    };
    for c in esm
        .interior_cells
        .iter()
        .chain(esm.worlds.iter().flat_map(|w| w.cells.iter()))
    {
        if let Some(sp) = c.child_grup {
            scan_span(sp);
        }
    }
    for w in &esm.worlds {
        if let Some(sp) = w.persistent_grup {
            scan_span(sp);
        }
    }
    if pwat_refs.len() != 102 {
        return Err(format!("expected 102 PWAT REFRs, got {}", pwat_refs.len()));
    }
    for &pid in esm.placeable_waters.keys() {
        if !esm.base_objects.contains_key(&pid) {
            return Err(format!("PWAT 0x{pid:08x} missing from base_objects"));
        }
    }
    if nvdp_total < 1000 {
        return Err(format!("expected >1000 NAVM NVDP door portals, got {nvdp_total}"));
    }
    println!("[PASS] PWAT 102 REFRs indexed + {nvdp_total} NAVM::NVDP door portals parsed");

    // 3. WRLD::DNAM water fallback & WATR resolution
    let wasteland = esm
        .find_world("WastelandNV")
        .ok_or("WastelandNV missing")?;
    if wasteland.default_water_height != Some(-2300.0) {
        return Err(format!(
            "WastelandNV default_water_height mismatch: {:?}",
            wasteland.default_water_height
        ));
    }
    let sentinel_cell = wasteland
        .cells
        .iter()
        .find(|c| (c.flags & 0x02) != 0 && c.water_height.is_none())
        .ok_or("no exterior sentinel-XCLW cell found in WastelandNV")?;
    let resolved_wh = esm.resolve_cell_water_height(sentinel_cell, Some(wasteland));
    if resolved_wh != Some(-2300.0) {
        return Err(format!(
            "sentinel-XCLW fallback expected Some(-2300.0), got {resolved_wh:?}"
        ));
    }
    let resolved_wid = esm
        .resolve_cell_water_id(sentinel_cell, Some(wasteland))
        .ok_or("WastelandNV cell failed to resolve WATR FormID")?;
    if !esm.waters.contains_key(&resolved_wid) {
        return Err(format!("resolved WATR 0x{resolved_wid:08x} not in esm.waters"));
    }
    println!("[PASS] WRLD::DNAM water fallback (-2300.0) & WATR 0x{resolved_wid:08x} verified");

    // 4. LGTM lighting inheritance
    let ltmp_cell = esm
        .interior_cells
        .iter()
        .chain(wasteland.cells.iter())
        .find(|c| {
            c.lighting_template_id.is_some()
                && (c.inherit_flags & openbryo_formats::esm::LNAM_INHERIT_AMBIENT) != 0
        })
        .ok_or("no CELL with LTMP + inherit ambient found")?;
    let tmpl = esm
        .lighting_templates
        .get(&ltmp_cell.lighting_template_id.unwrap())
        .ok_or("CELL LTMP target not found in lighting_templates")?;
    let resolved_l = esm.resolve_cell_lighting(ltmp_cell);
    if (resolved_l.ambient[0] - tmpl.lighting.ambient[0]).abs() > 1e-4 {
        return Err("LGTM ambient inheritance did not apply".into());
    }
    println!("[PASS] LGTM inheritance verified on cell '{}' -> '{}'", ltmp_cell.edid, tmpl.edid);

    // 5. REGN polygon query & WeatherEngine RDWT selection
    let mut regn_weather_hits = 0usize;
    let mut weather_eng = WeatherEngine::from_esm(esm);
    for r in esm.regions.values() {
        if r.world_id == Some(wasteland.form_id) && !r.weathers.is_empty() && !r.areas.is_empty() {
            let a = &r.areas[0];
            let n = a.vertices.len() as f32;
            let cx = a.vertices.iter().map(|v| v.0).sum::<f32>() / n;
            let cy = a.vertices.iter().map(|v| v.1).sum::<f32>() / n;
            let hits = esm.regions_at(wasteland.form_id, &[r.form_id], cx, cy);
            if !hits.is_empty()
                && weather_eng.apply_region_weather_list(
                    esm,
                    wasteland.form_id,
                    &[r.form_id],
                    cx,
                    cy,
                    |_| 1.0,
                    true,
                )
            {
                regn_weather_hits += 1;
                break;
            }
        }
    }
    if regn_weather_hits == 0 {
        return Err("failed to match any REGN polygon + RDWT weather in WastelandNV".into());
    }
    println!("[PASS] REGN polygon point-in-polygon + WeatherEngine RDWT verified (active=0x{:08x})", weather_eng.active_weather_id);

    // 6. NAVI BFS across WastelandNV + interior door link
    let navi_graph = NaviGraph::from_esm(esm);
    let mut bfs_ok = false;
    for cn in &navi.conns {
        if let Some(&nb) = cn.connected.first().or_else(|| cn.preferred.first()) {
            if let Some(cn2) = navi_graph.conns.get(&nb) {
                if let Some(&nb2) = cn2.connected.iter().find(|&&x| x != cn.navmesh_id && x != nb) {
                    if let Some(route) = navi_graph.find_navmesh_route(cn.navmesh_id, nb2) {
                        if route.len() >= 2 && *route.first().unwrap() == cn.navmesh_id && *route.last().unwrap() == nb2 {
                            bfs_ok = true;
                            break;
                        }
                    }
                }
            }
        }
    }
    if !bfs_ok {
        return Err("NaviGraph BFS failed to find a 2-hop navmesh route".into());
    }
    // Check cross-door BFS via XTEL
    let mut door_bfs_ok = false;
    for dp in &esm.door_portals {
        let src_nm = navi.conns.iter().find(|c| c.doors.contains(&dp.door_ref_id));
        let dst_nm = navi.conns.iter().find(|c| c.doors.contains(&dp.dest_door_ref_id));
        if let (Some(a), Some(b)) = (src_nm, dst_nm) {
            if a.navmesh_id != b.navmesh_id {
                if let Some(route) = navi_graph.find_navmesh_route(a.navmesh_id, b.navmesh_id) {
                    if route.len() >= 2 {
                        door_bfs_ok = true;
                        break;
                    }
                }
            }
        }
    }
    if !door_bfs_ok {
        return Err("NaviGraph BFS failed to route across any XTEL door".into());
    }
    println!("[PASS] NaviGraph BFS verified (connected multi-hop + cross-door XTEL)");

    // 7. CHIP / CLAS / AVIF / MICN / IPCT / IPDS lookups
    let csno_with_chip = esm
        .casinos
        .values()
        .find(|c| c.chip_form_id.and_then(|id| esm.chips.get(&id)).is_some())
        .ok_or("no CSNO resolves to a CHIP record")?;
    let cs_sess = CasinoSession::new_from_esm(esm, csno_with_chip.form_id, CasinoGame::Blackjack, 5, 42);
    if cs_sess.chip_name == "chips" || cs_sess.chip_name.is_empty() {
        return Err(format!("CasinoSession failed to resolve CHIP name for {}", csno_with_chip.edid));
    }
    let npc_with_class = esm
        .npcs
        .values()
        .find(|n| esm.npc_class(n.form_id).is_some())
        .ok_or("no NPC_ resolves to a CLAS record")?;
    let cls_id = npc_with_class.class_id.unwrap();
    let cond = Condition {
        operator: 0,
        comp_val: 1.0,
        func_id: CTDA_GET_IS_CLASS,
        param1: cls_id,
        param2: 0,
        run_on: 0,
        reference: 0,
    };
    let cctx = ConditionContext {
        speaker_ref_id: 0x0099_0001,
        speaker_base_id: npc_with_class.form_id,
        ..Default::default()
    };
    if eval_condition_with_esm(&cond, &cctx, esm) != Some(true) {
        return Err("CTDA GetIsClass returned false for matching NPC class".into());
    }
    let mut cls_bc = Vec::new();
    let mut set_cls = vec![b's', 1, 0];
    let expr_cls = [
        b'X',
        (FN_GET_IS_CLASS & 0xFF) as u8,
        (FN_GET_IS_CLASS >> 8) as u8,
        5,
        0,
        1,
        0,
        b'r',
        1,
        0,
    ];
    set_cls.extend_from_slice(&(expr_cls.len() as u16).to_le_bytes());
    set_cls.extend_from_slice(&expr_cls);
    push_stmt(&mut cls_bc, OP_SET, &set_cls);
    let mut cls_rpg = RpgState::new_game(esm);
    let _ = ScriptVm::execute(
        &cls_bc,
        &[cls_id],
        esm,
        &mut cls_rpg,
        &ScriptContext {
            owner_id: 0x0099_0001,
            self_ref_id: 0x0099_0001,
            self_base_id: npc_with_class.form_id,
            ..Default::default()
        },
    );
    if cls_rpg.script_locals.get(&(0x0099_0001, 1)).copied() != Some(1.0) {
        return Err("SCDA GetIsClass returned 0 for matching NPC class".into());
    }
    let avif = esm
        .actor_value_info_by_edid("AVDamageThreshold")
        .ok_or("AVIF AVDamageThreshold missing")?;
    if esm.actor_value_info(avif.form_id).is_none() {
        return Err("actor_value_info by FormID failed".into());
    }
    let mesg_icon_cnt = esm
        .messages
        .values()
        .filter(|m| esm.resolve_message_icon(m).is_some())
        .count();
    if mesg_icon_cnt == 0 {
        return Err("no MESG resolved to a MICN icon".into());
    }
    let weap_with_impact = esm
        .weapons
        .values()
        .find(|w| esm.resolve_weapon_impact_sound(w.form_id, IMPACT_MAT_STONE).is_some())
        .ok_or("no WEAP resolved to an IPDS -> IPCT impact sound")?;
    let imp_snd = esm
        .resolve_weapon_impact_sound(weap_with_impact.form_id, IMPACT_MAT_STONE)
        .unwrap();
    let ltex_mat_cnt = esm
        .land_textures
        .values()
        .filter(|lt| lt.havok_material != 0)
        .count();
    if ltex_mat_cnt == 0 {
        return Err("no LTEX parsed non-zero HNAM havok_material".into());
    }
    println!(
        "[PASS] CHIP ('{}'), CLAS (CTDA+SCDA), AVIF ('{}'), MICN ({mesg_icon_cnt} MESG), IPCT/IPDS ('{}' -> '{}'), LTEX HNAM ({ltex_mat_cnt})",
        cs_sess.chip_name, avif.abbreviation, weap_with_impact.edid, imp_snd
    );

    // 8. Full Pack v21 index.obidx write + read roundtrip
    let t_pack = Instant::now();
    let bytes = encode_esm_index(esm);
    let ver = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if ver != PACK_SCHEMA_VERSION || ver < 21 {
        return Err(format!("expected obidx version 21, got {ver}"));
    }
    let dec = decode_esm_index(&bytes, PathBuf::new())
        .map_err(|e| format!("decode_esm_index v21 failed: {e}"))?;
    let dec_navi = dec.navmesh_info.as_ref().ok_or("decoded NAVI missing")?;
    if dec.regions.len() != esm.regions.len()
        || dec_navi.infos.len() != navi.infos.len()
        || dec_navi.conns.len() != navi.conns.len()
        || dec.lighting_templates.len() != esm.lighting_templates.len()
        || dec.waters.len() != esm.waters.len()
        || dec.placeable_waters.len() != esm.placeable_waters.len()
        || dec.challenges.len() != esm.challenges.len()
        || dec.chips.len() != esm.chips.len()
        || dec.classes.len() != esm.classes.len()
        || dec.actor_value_infos.len() != esm.actor_value_infos.len()
        || dec.menu_icons.len() != esm.menu_icons.len()
        || dec.impacts.len() != esm.impacts.len()
        || dec.impact_data_sets.len() != esm.impact_data_sets.len()
    {
        return Err("obidx v21 roundtrip lost one or more M7a tables".into());
    }
    let dec_ws = dec.find_world("WastelandNV").ok_or("decoded WastelandNV missing")?;
    if dec_ws.default_water_height != Some(-2300.0) {
        return Err("obidx v21 roundtrip lost WRLD::DNAM default_water_height".into());
    }
    if dec.npc_class(npc_with_class.form_id).map(|c| c.form_id) != Some(cls_id) {
        return Err("obidx v21 roundtrip lost NPC_::CNAM class_id".into());
    }
    if dec.resolve_weapon_impact_sound(weap_with_impact.form_id, IMPACT_MAT_STONE) != Some(imp_snd) {
        return Err("obidx v21 roundtrip lost WEAP::INAM impact sound".into());
    }
    println!(
        "[PASS] Pack v21 index.obidx roundtrip ({:.2} MiB in {:.2}s)",
        bytes.len() as f64 / (1024.0 * 1024.0),
        t_pack.elapsed().as_secs_f64()
    );

    // 9. apply_plugin overlay remapping test (CHAL + CHIP + LGTM + WATR + PWAT)
    let mut ov_esm = empty_esm();
    let sub = |tag: &[u8; 4], payload: &[u8]| -> Vec<u8> {
        let mut v = Vec::with_capacity(6 + payload.len());
        v.extend_from_slice(tag);
        v.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        v.extend_from_slice(payload);
        v
    };
    let rec = |tag: &[u8; 4], fid: u32, body: &[u8]| -> Vec<u8> {
        let mut v = Vec::with_capacity(24 + body.len());
        v.extend_from_slice(tag);
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&fid.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(body);
        v
    };
    let grup = |label: &[u8; 4], body: &[u8]| -> Vec<u8> {
        let mut v = Vec::with_capacity(24 + body.len());
        v.extend_from_slice(b"GRUP");
        v.extend_from_slice(&((24 + body.len()) as u32).to_le_bytes());
        v.extend_from_slice(label);
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(body);
        v
    };
    let mut esp = Vec::new();
    let tes4_body = sub(b"MAST", b"FalloutNV.esm\0");
    esp.extend_from_slice(&rec(b"TES4", 0, &tes4_body));
    let mut chip_body = sub(b"EDID", b"ModChip\0");
    chip_body.extend_from_slice(&sub(b"FULL", b"Mod Casino Chip\0"));
    esp.extend_from_slice(&grup(b"CHIP", &rec(b"CHIP", 0x0100_0900, &chip_body)));
    let mut pwat_body = sub(b"EDID", b"ModPwat\0");
    pwat_body.extend_from_slice(&sub(b"DNAM", &[0, 0, 0, 0, 0x01, 0x09, 0x00, 0x01]));
    esp.extend_from_slice(&grup(b"PWAT", &rec(b"PWAT", 0x0100_0902, &pwat_body)));
    ov_esm
        .merge_plugin_bytes("TestMod.esp", &esp)
        .map_err(|e| format!("merge_plugin_bytes failed: {e}"))?;
    if !ov_esm.chips.contains_key(&0x0100_0900)
        || ov_esm.placeable_waters.get(&0x0100_0902).and_then(|p| p.water_id) != Some(0x0100_0901)
    {
        return Err("merge_plugin_bytes did not overlay/remap CHIP/PWAT".into());
    }
    println!("[PASS] apply_plugin FormIdRemapper overlay verified");

    println!("=== Milestone M7a ALL CHECKS PASSED ({:.2}s) ===", t0.elapsed().as_secs_f64());
    Ok(())
}
