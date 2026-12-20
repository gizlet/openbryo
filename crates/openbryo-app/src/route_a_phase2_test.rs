//! Route A · Phase 2 (`--test-route-a-phase2`) Full-Game `SCDA` Coverage,
//! All-10 `Begin` Object Lifecycle Blocks, and Generic Cross-Cell Portal Navigation E2E!
//!
//! Verifies across Raw EN `Data/`, Raw ZH `--esm`, and Standalone Full-Chinese `PackedData-zh`:
//! 1. Full-game `FalloutNV.esm` `SCDA` corpus coverage (`>= 99.0%` dynamic statement & combined calls);
//! 2. All 10 remaining `Begin` object lifecycle event blocks (`OnAdd`, `OnEquip`, `OnUnequip`,
//!    `OnDrop`, `OnCombatEnd`, `OnPackageStart`, `OnPackageDone`, `OnPackageEnd`,
//!    `ScriptEffectStart`/`Update`/`Finish`, `OnDestructionStageChange`) firing live against
//!    real `FalloutNV.esm` records;
//! 3. `CellPortalGraph` multi-hop BFS across Mojave `XTEL` doors
//!    (`GSDocMitchellHouse -> Goodsprings -> GSProspectorSaloonInterior` = 2 hops);
//! 4. Saloon Cobb↔Trudy argument -> Joe Cobb walks along Saloon `NAVM` to the real front door,
//!    crosses out of `GSProspectorSaloonInterior`, disappears on Saloon reload (zero duplication!),
//!    and spawns alive outside in `Goodsprings` via `WorldActorRegistry`;
//! 5. Sleep/time-skip off-screen scheduled cross-cell transitions (`EasyPete`: Saloon Eat 12:30 <->
//!    Goodsprings porch chair 15:00 <-> Easy Pete's House Sleep 23:00);
//! 6. Seamless follower cross-cell portal transition (Sunny Smiles + Cheyenne crossing an `XTEL`
//!    door with the Courier onto valid `NAVM`) + full `SaveData` JSON roundtrip persistence, plus
//!    real `ShowMap`, `EnableFastTravel`, `CompleteAllObjectives`, `SetPCEnemyOfFaction`, and
//!    `SetBroadcastState` `SCDA` execution!

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{CompiledScript, EsmIndex};
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::director::ScriptDirector;
use openbryo_world::identity::{is_cheyenne, is_joe_cobb, is_sunny_smiles, is_trudy};
use openbryo_world::portal::{
    reconcile_scene_actors, simulate_scheduled_portal_transitions, sync_reconciled_runtimes,
    transfer_followers_through_portal, ActorTemplateCache, CellPortalGraph,
};
use openbryo_world::radiant::{PackageLifecycleKind, RadiantAiState};
use openbryo_world::rpg::{ActorAiState, ActorRuntime, RpgState};
use openbryo_world::save::SaveData;
use openbryo_world::scene::{CellTarget, DoorCellTarget, NifCache, Scene};
use openbryo_world::script::{
    audit_esm_scda_coverage, script_begin_blocks, ScriptContext, ScriptVm, BLOCK_ON_ADD,
    BLOCK_ON_COMBAT_END, BLOCK_ON_DESTRUCTION_STAGE_CHANGE, BLOCK_ON_DROP, BLOCK_ON_EQUIP,
    BLOCK_ON_PACKAGE_DONE, BLOCK_ON_PACKAGE_END, BLOCK_ON_PACKAGE_START, BLOCK_ON_UNEQUIP,
    BLOCK_SCRIPT_EFFECT_FINISH, BLOCK_SCRIPT_EFFECT_START, BLOCK_SCRIPT_EFFECT_UPDATE,
    FN_COMPLETE_ALL_OBJECTIVES, FN_COMPLETE_QUEST, FN_ENABLE_FAST_TRAVEL, FN_SET_BROADCAST_STATE,
    FN_SET_PC_ENEMY_OF_FACTION, FN_SHOW_MAP, PLAYER_REF_ID,
};

use crate::{load_door_destination_any, load_scene_any};

#[allow(clippy::too_many_arguments)]
fn step_world_tick(
    dt: f32,
    hour: f32,
    player_pos: Vec3,
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    radiant: &mut RadiantAiState,
    director: &mut ScriptDirector,
    runtimes: &mut [ActorRuntime],
) -> openbryo_world::director::DirectorTickOutput {
    let rad_ev = radiant.step(dt, hour, player_pos, false, None, scene, esm, rpg, runtimes);
    let rad_out =
        director.apply_radiant_events(&rad_ev, scene, esm, rpg, radiant, runtimes, player_pos, hour);
    let mut dir_out = director.step(dt, hour, player_pos, scene, esm, rpg, radiant, runtimes);
    dir_out.merge(rad_out);
    dir_out
}

/// Build a raw compiled `SCDA` statement call (`opcode`, `args_payload`) without any `SCTX`.
fn build_stmt_bytecode(opcode: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&opcode.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Find any base object (or NPC/CREA) in `esm` whose attached `SCRI` contains `Begin <block_type>`,
/// returning `(base_id, optional_block_param)` so parameterized `Begin` headers match cleanly!
fn find_object_with_block(
    esm: &EsmIndex,
    wanted_block: u16,
    prefer_actor: bool,
) -> Option<(u32, Option<u32>)> {
    let check_script = |sid: u32| -> Option<Option<u32>> {
        let sc = esm.scripts.get(&sid)?;
        script_begin_blocks(sc)
            .into_iter()
            .find(|&(bt, _)| bt == wanted_block)
            .map(|(_, p)| p)
    };
    if prefer_actor {
        for (&nid, npc) in &esm.npcs {
            if let Some(p) = npc.script_id.and_then(check_script) {
                return Some((nid, p));
            }
        }
        for (&cid, crea) in &esm.creatures {
            if let Some(p) = crea.script_id.and_then(check_script) {
                return Some((cid, p));
            }
        }
    }
    for (&bid, obj) in &esm.base_objects {
        if let Some(p) = obj.script_id.and_then(check_script) {
            return Some((bid, p));
        }
    }
    if !prefer_actor {
        for (&nid, npc) in &esm.npcs {
            if let Some(p) = npc.script_id.and_then(check_script) {
                return Some((nid, p));
            }
        }
    }
    None
}

/// Find a real `MGEF` FormID whose attached script contains `Begin <wanted_block>`.
fn find_mgef_with_block(esm: &EsmIndex, wanted_block: u16) -> Option<u32> {
    for (&mid, mgef) in &esm.magic_effects {
        let Some(sid) = mgef.script_id else {
            continue;
        };
        let Some(sc) = esm.scripts.get(&sid) else {
            continue;
        };
        if script_begin_blocks(sc)
            .into_iter()
            .any(|(bt, _)| bt == wanted_block)
        {
            return Some(mid);
        }
    }
    None
}

/// Result of staging the Joe Cobb Saloon -> Goodsprings exterior cross-cell portal transition.
pub struct CobbCrossCellStage {
    pub cobb_ref_id: u32,
    pub cobb_idx_outside: usize,
    pub speech_lines_played: usize,
    pub last_speech: Option<(String, String)>,
    pub saloon_suppressed_on_reload: usize,
    pub goodsprings_spawned: usize,
}

/// Shared real-runtime staging function (used by BOTH `--test-route-a-phase2` AND
/// `--screenshot-ui pr18-cobb-crosscell`):
/// 1. Enters `GSProspectorSaloonInterior` & triggers the authentic Cobb↔Trudy argument;
/// 2. Steps real `ScriptDirector` + `RadiantAiState` until Joe Cobb walks along the Saloon `NAVM`
///    straight to the real Saloon front `XTEL` door (`dist <= 65u`) and exits into `Goodsprings`;
/// 3. Reloads `GSProspectorSaloonInterior` and confirms zero duplication (Joe Cobb suppressed!);
/// 4. Reconciles `gs_scene` (`Goodsprings` exterior) so Joe Cobb spawns alive right outside the Saloon!
#[allow(clippy::too_many_arguments)]
pub fn stage_cobb_crosscell_outside(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    portal_graph: &CellPortalGraph,
    templates: &mut ActorTemplateCache,
    rpg: &mut RpgState,
    gs_scene: &mut Scene,
    nif_cache: &mut NifCache,
) -> Result<CobbCrossCellStage, String> {
    let saloon_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSProspectorSaloonInterior".into()),
        1,
        nif_cache,
    )
    .map_err(|e| format!("Failed loading GSProspectorSaloonInterior: {e}"))?;
    templates.absorb_scene(&saloon_scene);

    let cobb_idx = saloon_scene
        .actors
        .iter()
        .position(|a| is_joe_cobb(&a.edid, a.base_id, &a.name))
        .ok_or("Joe Cobb missing in GSProspectorSaloonInterior")?;
    let trudy_idx = saloon_scene
        .actors
        .iter()
        .position(|a| is_trudy(&a.edid, a.base_id, &a.name))
        .ok_or("Trudy missing in GSProspectorSaloonInterior")?;
    let cobb_ref_id = saloon_scene.actors[cobb_idx].form_id;
    let trudy_ref_id = saloon_scene.actors[trudy_idx].form_id;

    // Unlock the post-`VCG02LastObjective` (`INFO 0x15F8B6`) Saloon standoff trio, which starts
    // `InitiallyDisabled` (0x0800) in vanilla FalloutNV.esm while Sunny's tutorial is active.
    rpg.set_ref_enabled(esm, cobb_ref_id, true);
    rpg.set_ref_enabled(esm, trudy_ref_id, true);
    rpg.set_ref_enabled(esm, 0x0010_521E, true);

    let mut runtimes = ActorRuntime::from_scene_actors(&saloon_scene.actors, rpg);
    let mut radiant = RadiantAiState::new_with_portal_graph(
        &saloon_scene,
        Some(std::sync::Arc::new(portal_graph.clone())),
    );
    let mut director = ScriptDirector::new();

    // Start native game quests (`VFreeformGoodsprings`, etc.) and enter Saloon!
    let _ = director.start_new_game(
        &saloon_scene,
        esm,
        rpg,
        &mut radiant,
        &mut runtimes,
        saloon_scene.default_camera.pos,
        15.5,
    );
    let mut speech_lines_played = 0usize;
    let mut last_speech: Option<(String, String)> = None;
    let enter_out = director.on_enter_cell(
        &saloon_scene,
        esm,
        rpg,
        &mut radiant,
        &mut runtimes,
        saloon_scene.default_camera.pos,
        15.5,
    );
    speech_lines_played += enter_out.speech_starts.len();
    if let Some(sp) = enter_out.speech_starts.last() {
        last_speech = Some((sp.speaker_name.clone(), sp.text.clone()));
    }

    // If spawn didn't overlap `GSJoeCobbTriggerRef`, step cleanly onto the trigger's center.
    let mut player_pos = saloon_scene.default_camera.pos;
    if speech_lines_played == 0 {
        if let Some(trig) = saloon_scene
            .triggers
            .iter()
            .find(|t| t.edid.to_ascii_lowercase().contains("joecobb"))
        {
            player_pos = trig.pos;
            let out = step_world_tick(
                0.20,
                15.5,
                player_pos,
                &saloon_scene,
                esm,
                rpg,
                &mut radiant,
                &mut director,
                &mut runtimes,
            );
            speech_lines_played += out.speech_starts.len();
            if let Some(sp) = out.speech_starts.last() {
                last_speech = Some((sp.speaker_name.clone(), sp.text.clone()));
            }
        }
    }

    // Step the authentic Saloon Cobb↔Trudy argument AND Joe Cobb's `GSJoeCobbLeavePackage` walk
    // through the real Saloon `NAVM` straight to the front `XTEL` door!
    let mut cobb_crossed_door = false;
    for _ in 0..420 {
        let out = step_world_tick(
            0.20,
            15.5,
            player_pos,
            &saloon_scene,
            esm,
            rpg,
            &mut radiant,
            &mut director,
            &mut runtimes,
        );
        speech_lines_played += out.speech_starts.len();
        if let Some(sp) = out.speech_starts.last() {
            last_speech = Some((sp.speaker_name.clone(), sp.text.clone()));
        }
        if out
            .portal_transitions
            .iter()
            .any(|t| t.actor_ref_id == cobb_ref_id)
        {
            cobb_crossed_door = true;
            break;
        }
    }

    if !cobb_crossed_door {
        let snap = radiant.actor_snapshot(cobb_idx);
        return Err(format!(
            "Joe Cobb did not cross Saloon XTEL door within 84s simulated time (speeches={speech_lines_played}, cobb_state={:?}, pack={:?}, pos={:?})",
            runtimes[cobb_idx].state,
            snap.map(|s| s.active_pack_edid),
            runtimes[cobb_idx].pos
        ));
    }
    if runtimes[cobb_idx].state != ActorAiState::Inactive {
        return Err(format!(
            "Joe Cobb must be Inactive inside Saloon after exiting door, got {:?}",
            runtimes[cobb_idx].state
        ));
    }

    // Verify ZERO duplication when reloading `GSProspectorSaloonInterior`!
    let mut saloon_reloaded = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSProspectorSaloonInterior".into()),
        1,
        nif_cache,
    )
    .map_err(|e| format!("Failed reloading GSProspectorSaloonInterior: {e}"))?;
    let (saloon_suppressed, _) = reconcile_scene_actors(
        &mut saloon_reloaded,
        esm,
        rpg,
        templates,
        if packed.is_none() { Some(vfs) } else { None },
        |aid, bid| packed.and_then(|p| p.find_actor_instance_in_packed_cells(esm, aid, bid)),
    );
    if saloon_reloaded
        .actors
        .iter()
        .any(|a| a.form_id == cobb_ref_id)
    {
        return Err("Joe Cobb still present after reloading GSProspectorSaloonInterior (duplicate actor!)".into());
    }

    // Reconcile `Goodsprings` exterior so Joe Cobb spawns cleanly outside Prospector Saloon!
    let (_, gs_spawned) = reconcile_scene_actors(
        gs_scene,
        esm,
        rpg,
        templates,
        if packed.is_none() { Some(vfs) } else { None },
        |aid, bid| packed.and_then(|p| p.find_actor_instance_in_packed_cells(esm, aid, bid)),
    );
    let cobb_idx_outside = gs_scene
        .actors
        .iter()
        .position(|a| a.form_id == cobb_ref_id)
        .ok_or("Joe Cobb did not spawn outside Prospector Saloon in Goodsprings after crossing door!")?;

    Ok(CobbCrossCellStage {
        cobb_ref_id,
        cobb_idx_outside,
        speech_lines_played,
        last_speech,
        saloon_suppressed_on_reload: saloon_suppressed,
        goodsprings_spawned: gs_spawned,
    })
}

/// Result of staging Sunny Smiles + Cheyenne crossing an `XTEL` door into `GSProspectorSaloonInterior`.
pub struct FollowerPortalStage {
    pub dest_scene: Scene,
    pub dest_runtimes: Vec<ActorRuntime>,
    pub dest_radiant: RadiantAiState,
    pub player_pos: Vec3,
    pub player_yaw_deg: f32,
    pub sunny_ref_id: u32,
    pub sunny_idx: usize,
    pub cheyenne_idx: Option<usize>,
    pub transferred_ids: Vec<u32>,
}

/// Shared real-runtime staging function (used by BOTH `--test-route-a-phase2` AND
/// `--screenshot-ui pr18-follower-portal`):
/// Marks Sunny Smiles as an active follower in `Goodsprings`, steps through the real Prospector
/// Saloon `XTEL` door, and transfers Sunny Smiles (+ Cheyenne) onto valid `NAVM` inside the Saloon!
#[allow(clippy::too_many_arguments)]
pub fn stage_follower_crosscell_portal(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    portal_graph: &CellPortalGraph,
    templates: &mut ActorTemplateCache,
    rpg: &mut RpgState,
    nif_cache: &mut NifCache,
) -> Result<FollowerPortalStage, String> {
    // Sunny Smiles & Cheyenne live natively inside `GSProspectorSaloonInterior` in `FalloutNV.esm`
    // (PR #28 removed the legacy synthetic exterior spawner). Recruit them there and escort them
    // through two real XTEL doors: Saloon -> Goodsprings exterior -> Goodsprings General Store!
    let saloon_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSProspectorSaloonInterior".into()),
        1,
        nif_cache,
    )
    .map_err(|e| format!("Failed loading GSProspectorSaloonInterior: {e}"))?;
    templates.absorb_scene(&saloon_scene);

    let sunny_idx_saloon = saloon_scene
        .actors
        .iter()
        .position(|a| is_sunny_smiles(&a.edid, a.base_id, &a.name))
        .ok_or("Sunny Smiles missing in GSProspectorSaloonInterior")?;
    let sunny_ref_id = saloon_scene.actors[sunny_idx_saloon].form_id;

    // Activate follower/teammate state BEFORE building runtimes (same flag `SetPlayerTeammate 1` / `VCG02` Follow sets).
    rpg.player_teammates.insert(sunny_ref_id);
    if let Some(ch) = saloon_scene
        .actors
        .iter()
        .find(|a| is_cheyenne(&a.edid, a.base_id, &a.name))
    {
        rpg.player_teammates.insert(ch.form_id);
    }

    let mut saloon_runtimes = ActorRuntime::from_scene_actors(&saloon_scene.actors, rpg);
    let saloon_radiant = RadiantAiState::new_with_portal_graph(
        &saloon_scene,
        Some(std::sync::Arc::new(portal_graph.clone())),
    );
    saloon_runtimes[sunny_idx_saloon].following_player = true;

    let saloon_exit = saloon_scene
        .doors
        .iter()
        .find(|d| matches!(d.dest_target, Some(DoorCellTarget::Exterior { .. })))
        .ok_or("No exterior XTEL door found in GSProspectorSaloonInterior")?;
    let exit_target = saloon_exit
        .dest_target
        .as_ref()
        .ok_or("Saloon exit door missing dest_target")?;
    let mut gs_scene = load_door_destination_any(packed, vfs, esm, exit_target, 1, nif_cache)
        .map_err(|e| format!("Failed loading Goodsprings via Saloon exit door: {e}"))?;
    templates.absorb_scene(&gs_scene);

    let _ = transfer_followers_through_portal(
        &saloon_scene,
        &saloon_runtimes,
        &saloon_radiant,
        &gs_scene,
        saloon_exit.dest_pos,
        saloon_exit.dest_rot[2],
        esm,
        rpg,
        templates,
    );
    let _ = reconcile_scene_actors(
        &mut gs_scene,
        esm,
        rpg,
        templates,
        if packed.is_none() { Some(vfs) } else { None },
        |aid, bid| packed.and_then(|p| p.find_actor_instance_in_packed_cells(esm, aid, bid)),
    );
    let sunny_idx_gs = gs_scene
        .actors
        .iter()
        .position(|a| a.form_id == sunny_ref_id)
        .ok_or("Sunny Smiles missing in Goodsprings exterior after Saloon exit")?;

    let mut gs_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, rpg);
    let mut gs_radiant = RadiantAiState::new_with_portal_graph(
        &gs_scene,
        Some(std::sync::Arc::new(portal_graph.clone())),
    );
    sync_reconciled_runtimes(&gs_scene, rpg, &mut gs_runtimes, &mut gs_radiant);
    gs_runtimes[sunny_idx_gs].following_player = true;

    // Find the real Goodsprings General Store (`GSGeneralStore`) exterior `XTEL` door — a cell
    // where neither Sunny Smiles nor Cheyenne exists natively, proving pure cross-cell injection!
    let store_door = gs_scene
        .doors
        .iter()
        .find(|d| {
            matches!(
                d.dest_target.as_ref(),
                Some(DoorCellTarget::Interior { edid }) if edid.eq_ignore_ascii_case("GSGeneralStore")
            )
        })
        .ok_or("No GSGeneralStore XTEL door found in Goodsprings")?;
    let dest_target = store_door
        .dest_target
        .as_ref()
        .ok_or("General Store door missing dest_target")?;

    let mut dest_scene = load_door_destination_any(packed, vfs, esm, dest_target, 1, nif_cache)
        .map_err(|e| format!("Failed loading GSGeneralStore via XTEL door: {e}"))?;

    let transferred_ids = transfer_followers_through_portal(
        &gs_scene,
        &gs_runtimes,
        &gs_radiant,
        &dest_scene,
        store_door.dest_pos,
        store_door.dest_rot[2],
        esm,
        rpg,
        templates,
    );
    if !transferred_ids.contains(&sunny_ref_id) {
        return Err(format!(
            "Sunny Smiles (0x{sunny_ref_id:08x}) was not transferred through XTEL door (transferred={transferred_ids:?})"
        ));
    }

    let (_, spawned) = reconcile_scene_actors(
        &mut dest_scene,
        esm,
        rpg,
        templates,
        if packed.is_none() { Some(vfs) } else { None },
        |aid, bid| packed.and_then(|p| p.find_actor_instance_in_packed_cells(esm, aid, bid)),
    );
    if spawned == 0 {
        return Err("Expected >= 1 transferred follower spawned in destination cell".into());
    }

    let mut dest_runtimes = ActorRuntime::from_scene_actors(&dest_scene.actors, rpg);
    let mut dest_radiant = RadiantAiState::new_with_portal_graph(
        &dest_scene,
        Some(std::sync::Arc::new(portal_graph.clone())),
    );
    sync_reconciled_runtimes(&dest_scene, rpg, &mut dest_runtimes, &mut dest_radiant);

    let sunny_idx = dest_scene
        .actors
        .iter()
        .position(|a| a.form_id == sunny_ref_id)
        .ok_or("Sunny Smiles not found in destination scene after portal transfer")?;
    let cheyenne_idx = dest_scene
        .actors
        .iter()
        .position(|a| is_cheyenne(&a.edid, a.base_id, &a.name));

    Ok(FollowerPortalStage {
        dest_scene,
        dest_runtimes,
        dest_radiant,
        player_pos: store_door.dest_pos,
        player_yaw_deg: store_door.dest_rot[2].to_degrees(),
        sunny_ref_id,
        sunny_idx,
        cheyenne_idx,
        transferred_ids,
    })
}

/// Shared staging function for real `SCDA` `ShowMap` / `EnableFastTravel` / `CompleteAllObjectives`
/// / `SetPCEnemyOfFaction` / `SetBroadcastState` showcase (used by BOTH `--test-route-a-phase2`
/// AND `--screenshot-ui pr18-scda-pipboy`)!
pub fn stage_scda_pipboy_showcase(esm: &EsmIndex, rpg: &mut RpgState) -> Result<String, String> {
    rpg.has_pipboy = true;

    // 1. Seed real quests from `FalloutNV.esm` (`VCG01`, `VCG02`, `VFreeformGoodsprings`)
    let vcg01 = esm
        .find_quest_by_edid("VCG01")
        .ok_or("VCG01 missing in ESM")?;
    let vcg02 = esm
        .find_quest_by_edid("VCG02")
        .ok_or("VCG02 missing in ESM")?;

    let mut add_quest = |q: &openbryo_formats::esm::QuestRecord, stage: u16| {
        if !rpg.quests.iter().any(|p| p.quest_id == q.form_id) {
            rpg.quests.push(openbryo_world::rpg::QuestProgress {
                quest_id: q.form_id,
                edid: q.edid.clone(),
                title: if !q.full_name.is_empty() {
                    q.full_name.clone()
                } else {
                    q.edid.clone()
                },
                stage: stage as i16,
                completed: false,
                objective: q
                    .objectives
                    .first()
                    .map(|o| o.text.clone())
                    .unwrap_or_default(),
            });
        }
        for obj in &q.objectives {
            rpg.displayed_objectives.insert((q.form_id, obj.index));
        }
    };
    add_quest(vcg01, 100);
    add_quest(vcg02, 10);
    if let Some(gsq) = esm.find_quest_by_edid("VFreeformGoodsprings") {
        add_quest(gsq, 10);
    }

    // 2. Execute REAL compiled `SCDA` bytecode for:
    //    - `CompleteAllObjectives VCG01` (`0x11ad`)
    //    - `EnableFastTravel 1` (`0x1111`)
    //    - `ShowMap <marker>` (`0x1055`) for multiple exterior landmarks
    //    - `SetPCEnemyOfFaction` (`0x10c6`)
    //    - `SetBroadcastState` (`0x11d5`)
    let mut scda = Vec::new();
    // CompleteAllObjectives ref#1 (VCG01) + CompleteQuest ref#1 (VCG01)
    let mut p_cao = Vec::new();
    p_cao.extend_from_slice(&1u16.to_le_bytes()); // 1 arg
    p_cao.push(b'r');
    p_cao.extend_from_slice(&1u16.to_le_bytes()); // ref slot 1
    scda.extend_from_slice(&build_stmt_bytecode(FN_COMPLETE_ALL_OBJECTIVES, &p_cao));
    scda.extend_from_slice(&build_stmt_bytecode(FN_COMPLETE_QUEST, &p_cao));

    // EnableFastTravel 1
    let mut p_ft = Vec::new();
    p_ft.extend_from_slice(&1u16.to_le_bytes());
    p_ft.push(b'n');
    p_ft.extend_from_slice(&1i32.to_le_bytes());
    scda.extend_from_slice(&build_stmt_bytecode(FN_ENABLE_FAST_TRAVEL, &p_ft));

    // ShowMap ref#2, 1
    let mut p_sm = Vec::new();
    p_sm.extend_from_slice(&2u16.to_le_bytes());
    p_sm.push(b'r');
    p_sm.extend_from_slice(&2u16.to_le_bytes());
    p_sm.push(b'n');
    p_sm.extend_from_slice(&1i32.to_le_bytes());
    scda.extend_from_slice(&build_stmt_bytecode(FN_SHOW_MAP, &p_sm));

    // SetPCEnemyOfFaction ref#3, 1
    let mut p_ef = Vec::new();
    p_ef.extend_from_slice(&2u16.to_le_bytes());
    p_ef.push(b'r');
    p_ef.extend_from_slice(&3u16.to_le_bytes());
    p_ef.push(b'n');
    p_ef.extend_from_slice(&1i32.to_le_bytes());
    scda.extend_from_slice(&build_stmt_bytecode(FN_SET_PC_ENEMY_OF_FACTION, &p_ef));

    // SetBroadcastState 1
    let mut p_bs = Vec::new();
    p_bs.extend_from_slice(&1u16.to_le_bytes());
    p_bs.push(b'n');
    p_bs.extend_from_slice(&1i32.to_le_bytes());
    scda.extend_from_slice(&build_stmt_bytecode(FN_SET_BROADCAST_STATE, &p_bs));

    // Pick a real Mojave persistent map marker (or fallback FormID) for ref#2
    let marker_id = esm
        .persistent_positions
        .iter()
        .find(|(_, p)| (p[0] - (-68500.0)).hypot(p[1] - 3200.0) < 4000.0)
        .map(|(&id, _)| id)
        .unwrap_or(0x0010_82C3);
    let powder_ganger_faction = esm
        .factions
        .iter()
        .find(|(_, edid)| edid.to_ascii_lowercase().contains("powderganger"))
        .map(|(&id, _)| id)
        .unwrap_or(0x0010_4C6E);

    let compiled = CompiledScript {
        bytecode: scda,
        refs: vec![vcg01.form_id, marker_id, powder_ganger_faction],
    };
    let ctx = ScriptContext {
        owner_id: vcg01.form_id,
        self_ref_id: 0x0010_D518,
        ..ScriptContext::default()
    };
    let rep = ScriptVm::execute_compiled(&compiled, esm, rpg, &ctx);
    if !rep.unknown_opcodes.is_empty() {
        return Err(format!(
            "Unexpected unknown opcodes in SCDA showcase: {:?}",
            rep.unknown_opcodes
        ));
    }
    if !rpg.fast_travel_enabled {
        return Err("EnableFastTravel 1 did not enable fast travel".into());
    }
    if !rpg.shown_map_markers.contains(&marker_id) {
        return Err("ShowMap did not record marker_id in rpg.shown_map_markers".into());
    }
    if !rpg.pc_enemy_factions.contains(&powder_ganger_faction) {
        return Err("SetPCEnemyOfFaction did not register enemy faction".into());
    }
    if !rpg.broadcast_states.get(&ctx.self_ref_id).copied().unwrap_or(false) {
        return Err("SetBroadcastState 1 did not activate broadcast state".into());
    }
    for obj in &vcg01.objectives {
        if !rpg.completed_objectives.contains(&(vcg01.form_id, obj.index)) {
            return Err(format!(
                "CompleteAllObjectives did not complete VCG01 objective #{}",
                obj.index
            ));
        }
    }

    // Also mark Goodsprings + Goodsprings Source + Gas Station discovered so Pip-Boy DATA shows
    // rich fast-travel rows cleanly alongside the completed/tracked quests!
    rpg.discover_location("Goodsprings");
    rpg.discover_location("Goodsprings Source");
    rpg.discover_location("Goodsprings Gas Station");
    rpg.set_tracked_quest(vcg02.form_id);

    let audit = audit_esm_scda_coverage(esm);
    Ok(format!(
        "SCDA {:.2}% ({}/{} calls) | ShowMap + CompleteAllObjectives",
        audit.stmt_coverage_pct,
        audit.stmt_covered_calls,
        audit.stmt_total_calls
    ))
}

/// Master Route A · Phase 2 E2E test entry point (`--test-route-a-phase2`).
pub fn run_test_route_a_phase2(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    println!("=== Route A · Phase 2 Full-Game SCDA + All-10 Begin Blocks + Cross-Cell Portal E2E ===");

    // -------------------------------------------------------------------------
    // 1. Full-Game `FalloutNV.esm` `SCDA` Corpus Coverage (`>= 99.0%`)
    // -------------------------------------------------------------------------
    let audit = audit_esm_scda_coverage(esm);
    println!(
        "[PASS 1/6] Full-Game SCDA Coverage: blobs={} distinct={}/{} stmt_calls={}/{} ({:.2}%) expr_calls={}/{} ({:.2}%) combined={:.2}% missing={:?}",
        audit.total_blobs,
        audit.implemented_distinct,
        audit.total_distinct,
        audit.stmt_covered_calls,
        audit.stmt_total_calls,
        audit.stmt_coverage_pct,
        audit.expr_covered_calls,
        audit.expr_total_calls,
        audit.expr_coverage_pct,
        audit.coverage_pct,
        &audit.top_missing[..audit.top_missing.len().min(5)],
    );
    if audit.total_blobs < 8_975 {
        return Err(format!(
            "Expected >= 8,975 compiled SCDA blobs in FalloutNV.esm, got {}",
            audit.total_blobs
        ));
    }
    if audit.stmt_coverage_pct < 99.0 {
        return Err(format!(
            "SCDA statement-call coverage {:.2}% < 99.0%! Top missing: {:?}",
            audit.stmt_coverage_pct, audit.top_missing
        ));
    }
    if audit.coverage_pct < 99.0 {
        return Err(format!(
            "SCDA combined coverage {:.2}% < 99.0%! Top missing: {:?}",
            audit.coverage_pct, audit.top_missing
        ));
    }

    // -------------------------------------------------------------------------
    // 2. All 10 Remaining `Begin` Object Lifecycle Event Blocks Firing Live
    // -------------------------------------------------------------------------
    let mut nif_cache = NifCache::new();
    let doc_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSDocMitchellHouse".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading GSDocMitchellHouse: {e}"))?;

    let mut rpg_blocks = RpgState::new_game(esm);
    let mut doc_runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &rpg_blocks);
    let portal_graph = std::sync::Arc::new(CellPortalGraph::from_esm(esm));
    let mut doc_radiant =
        RadiantAiState::new_with_portal_graph(&doc_scene, Some(portal_graph.clone()));
    let mut director = ScriptDirector::new();

    let (on_add_obj, on_add_param) = find_object_with_block(esm, BLOCK_ON_ADD, false)
        .ok_or("No real ESM object with Begin OnAdd (0x0003)")?;
    let (on_equip_obj, on_equip_param) = find_object_with_block(esm, BLOCK_ON_EQUIP, false)
        .ok_or("No real ESM object with Begin OnEquip (0x0004)")?;
    let (on_unequip_obj, on_unequip_param) = find_object_with_block(esm, BLOCK_ON_UNEQUIP, false)
        .ok_or("No real ESM object with Begin OnUnequip (0x0005)")?;
    let (on_drop_obj, on_drop_param) = find_object_with_block(esm, BLOCK_ON_DROP, false)
        .ok_or("No real ESM object with Begin OnDrop (0x0006)")?;
    let (on_combat_end_obj, _) = find_object_with_block(esm, BLOCK_ON_COMBAT_END, true)
        .ok_or("No real ESM actor with Begin OnCombatEnd (0x000C)")?;
    let (on_pkg_start_obj, on_pkg_start_param) =
        find_object_with_block(esm, BLOCK_ON_PACKAGE_START, true)
            .ok_or("No real ESM actor with Begin OnPackageStart (0x000F)")?;
    let (on_pkg_done_obj, on_pkg_done_param) =
        find_object_with_block(esm, BLOCK_ON_PACKAGE_DONE, true)
            .ok_or("No real ESM actor with Begin OnPackageDone/End (0x0010)")?;
    let mgef_start = find_mgef_with_block(esm, BLOCK_SCRIPT_EFFECT_START)
        .ok_or("No real ESM MGEF with Begin ScriptEffectStart (0x0011)")?;
    let mgef_update = find_mgef_with_block(esm, BLOCK_SCRIPT_EFFECT_UPDATE)
        .ok_or("No real ESM MGEF with Begin ScriptEffectUpdate (0x0013)")?;
    let mgef_finish = find_mgef_with_block(esm, BLOCK_SCRIPT_EFFECT_FINISH)
        .ok_or("No real ESM MGEF with Begin ScriptEffectFinish (0x0012)")?;

    let p0 = doc_scene.default_camera.pos;
    let _ = director.on_item_add(
        on_add_obj,
        on_add_param.unwrap_or(PLAYER_REF_ID),
        &doc_scene,
        esm,
        &mut rpg_blocks,
        &mut doc_radiant,
        &mut doc_runtimes,
        p0,
        15.0,
    );
    let _ = director.on_item_equip(
        on_equip_obj,
        on_equip_param.unwrap_or(PLAYER_REF_ID),
        &doc_scene,
        esm,
        &mut rpg_blocks,
        &mut doc_radiant,
        &mut doc_runtimes,
        p0,
        15.0,
    );
    let _ = director.on_item_unequip(
        on_unequip_obj,
        on_unequip_param.unwrap_or(PLAYER_REF_ID),
        &doc_scene,
        esm,
        &mut rpg_blocks,
        &mut doc_radiant,
        &mut doc_runtimes,
        p0,
        15.0,
    );
    let _ = director.on_item_drop(
        on_drop_obj,
        on_drop_param.unwrap_or(PLAYER_REF_ID),
        &doc_scene,
        esm,
        &mut rpg_blocks,
        &mut doc_radiant,
        &mut doc_runtimes,
        p0,
        15.0,
    );
    let _ = director.on_combat_end(
        on_combat_end_obj,
        on_combat_end_obj,
        &doc_scene,
        esm,
        &mut rpg_blocks,
        &mut doc_radiant,
        &mut doc_runtimes,
        p0,
        15.0,
    );
    let _ = director.on_package_lifecycle(
        on_pkg_start_obj,
        on_pkg_start_obj,
        on_pkg_start_param.unwrap_or(0),
        PackageLifecycleKind::Start,
        &doc_scene,
        esm,
        &mut rpg_blocks,
        &mut doc_radiant,
        &mut doc_runtimes,
        p0,
        15.0,
    );
    let _ = director.on_package_lifecycle(
        on_pkg_done_obj,
        on_pkg_done_obj,
        on_pkg_done_param.unwrap_or(0),
        PackageLifecycleKind::Done,
        &doc_scene,
        esm,
        &mut rpg_blocks,
        &mut doc_radiant,
        &mut doc_runtimes,
        p0,
        15.0,
    );
    let _ = director.on_package_lifecycle(
        on_pkg_done_obj,
        on_pkg_done_obj,
        on_pkg_done_param.unwrap_or(0),
        PackageLifecycleKind::End,
        &doc_scene,
        esm,
        &mut rpg_blocks,
        &mut doc_radiant,
        &mut doc_runtimes,
        p0,
        15.0,
    );
    // A script can be attached to a completely inert base. Choose a real,
    // enabled placement and its own health instead of guessing the damage.
    let handler = |base| {
        let script = esm.scripts.get(&esm.resolve_object_script(base)?)?;
        script_begin_blocks(script).into_iter().find(|&(kind, _)| kind == BLOCK_ON_DESTRUCTION_STAGE_CHANGE)
    };
    if esm.destruction.is_empty() {
        let (base, param) = esm.base_objects.keys().filter_map(|&base| Some((base, handler(base)?.1)))
            .min_by_key(|v| v.0).ok_or("No OnDestructionStageChange handler")?;
        println!("[legacy component only] No DEST table. Checking isolated handler dispatch without damage or campaign evidence.");
        director.on_destruction_stage_change(0x7F00_0001, base, param.unwrap_or(1) as u8,
            &doc_scene, esm, &mut rpg_blocks, &mut doc_radiant, &mut doc_runtimes, p0, 15.0);
    } else {
        let (id, base, health) = esm.destruction_refs.iter().filter_map(|(&id, placed)| {
            let base = placed.base_id;
            let profile = esm.destruction_profile(base)?;
            (rpg_blocks.is_ref_enabled(esm, id) && handler(base)?.1.is_none())
                .then_some((id, base, profile.health))
        }).min_by_key(|v| v.0).ok_or("No enabled scripted destruction profile")?;
        director.on_destruction_damage(id, base, health as f32, &doc_scene, esm, &mut rpg_blocks,
            &mut doc_radiant, &mut doc_runtimes, p0, 15.0);
    }
    let n_eff = director.enqueue_script_effects_for_form(
        PLAYER_REF_ID,
        0x0000_0007,
        mgef_start,
        esm,
        &mut rpg_blocks,
    ) + director.enqueue_script_effects_for_form(
        PLAYER_REF_ID,
        0x0000_0007,
        mgef_update,
        esm,
        &mut rpg_blocks,
    ) + director.enqueue_script_effects_for_form(
        PLAYER_REF_ID,
        0x0000_0007,
        mgef_finish,
        esm,
        &mut rpg_blocks,
    );
    if n_eff < 3 {
        return Err(format!("Expected 3 enqueued script effects, got {n_eff}"));
    }
    // Step 1.5s so Start, Update, AND Finish all fire cleanly and expire!
    for _ in 0..8 {
        let _ = director.step(
            0.20,
            15.0,
            p0,
            &doc_scene,
            esm,
            &mut rpg_blocks,
            &mut doc_radiant,
            &mut doc_runtimes,
        );
    }

    let required_blocks: &[(u16, &str)] = &[
        (BLOCK_ON_ADD, "OnAdd"),
        (BLOCK_ON_EQUIP, "OnEquip"),
        (BLOCK_ON_UNEQUIP, "OnUnequip"),
        (BLOCK_ON_DROP, "OnDrop"),
        (BLOCK_ON_COMBAT_END, "OnCombatEnd"),
        (BLOCK_ON_PACKAGE_START, "OnPackageStart"),
        (BLOCK_ON_PACKAGE_END, "OnPackageDone/End"),
        (BLOCK_SCRIPT_EFFECT_START, "ScriptEffectStart"),
        (BLOCK_SCRIPT_EFFECT_UPDATE, "ScriptEffectUpdate"),
        (BLOCK_SCRIPT_EFFECT_FINISH, "ScriptEffectFinish"),
        (BLOCK_ON_DESTRUCTION_STAGE_CHANGE, "OnDestructionStageChange"),
    ];
    for &(bt, name) in required_blocks {
        let cnt = director.block_type_counts.get(&bt).copied().unwrap_or(0);
        if cnt == 0 {
            return Err(format!(
                "Begin block {name} (0x{bt:04x}) did not fire live on real FalloutNV.esm script!"
            ));
        }
    }
    println!(
        "[PASS 2/6] All 10 Begin Lifecycle Blocks Fired Live on real FalloutNV.esm scripts ({} block-types tracked, {} active_effects remaining)",
        director.block_type_counts.len(),
        rpg_blocks.active_script_effects.len(),
    );

    // -------------------------------------------------------------------------
    // 3. `CellPortalGraph` Multi-Hop BFS Routing Across Mojave `XTEL` Doors
    // -------------------------------------------------------------------------
    if portal_graph.edge_count() < 1000 {
        return Err(format!(
            "Expected >= 1000 XTEL door portal edges, got {}",
            portal_graph.edge_count()
        ));
    }
    let doc_cid = esm
        .find_interior_cell("GSDocMitchellHouse")
        .ok_or("GSDocMitchellHouse cell meta missing")?
        .form_id;
    let saloon_cid = esm
        .find_interior_cell("GSProspectorSaloonInterior")
        .ok_or("GSProspectorSaloonInterior cell meta missing")?
        .form_id;
    let store_cid = esm
        .find_interior_cell("GSGeneralStore")
        .ok_or("GSGeneralStore cell meta missing")?
        .form_id;

    let doc_to_saloon = portal_graph
        .find_portal_path(doc_cid, saloon_cid, esm)
        .ok_or("CellPortalGraph failed to route GSDocMitchellHouse -> GSProspectorSaloonInterior")?;
    if doc_to_saloon.len() != 2 {
        return Err(format!(
            "Expected 2 portal hops (DocHouse -> Goodsprings -> Saloon), got {}",
            doc_to_saloon.len()
        ));
    }
    let saloon_to_store = portal_graph
        .find_portal_path(saloon_cid, store_cid, esm)
        .ok_or("CellPortalGraph failed to route GSProspectorSaloonInterior -> GSGeneralStore")?;
    if saloon_to_store.len() != 2 {
        return Err(format!(
            "Expected 2 portal hops (Saloon -> Goodsprings -> GeneralStore), got {}",
            saloon_to_store.len()
        ));
    }
    println!(
        "[PASS 3/6] CellPortalGraph BFS: {} XTEL edges, {} nodes; DocHouse->Saloon={} hops (via {}), Saloon->Store={} hops",
        portal_graph.edge_count(),
        portal_graph.node_count(),
        doc_to_saloon.len(),
        doc_to_saloon[0].dest_cell_name,
        saloon_to_store.len(),
    );

    // -------------------------------------------------------------------------
    // 4. Joe Cobb Saloon Argument -> Cross-Cell Door Walk -> Goodsprings Arrival
    // -------------------------------------------------------------------------
    let mut templates = ActorTemplateCache::new();
    let mut rpg_cobb = RpgState::new_game(esm);
    let mut gs_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("Goodsprings".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading Goodsprings: {e}"))?;

    let cobb_stage = stage_cobb_crosscell_outside(
        packed,
        vfs,
        esm,
        world,
        &portal_graph,
        &mut templates,
        &mut rpg_cobb,
        &mut gs_scene,
        &mut nif_cache,
    )?;
    let gs_cobb_rts = ActorRuntime::from_scene_actors(&gs_scene.actors, &rpg_cobb);
    if cobb_stage.cobb_ref_id == 0 || !gs_cobb_rts[cobb_stage.cobb_idx_outside].is_alive_active() {
        return Err("Joe Cobb spawned in Goodsprings is not alive/active!".into());
    }
    println!(
        "[PASS 4/6] Joe Cobb Cross-Cell Walk: {} Saloon speech lines -> crossed real XTEL door -> suppressed={} on Saloon reload -> spawned={} alive outside in Goodsprings at ({:.0}, {:.0}, {:.0})",
        cobb_stage.speech_lines_played,
        cobb_stage.saloon_suppressed_on_reload,
        cobb_stage.goodsprings_spawned,
        gs_scene.actors[cobb_stage.cobb_idx_outside].transform.translation.x,
        gs_scene.actors[cobb_stage.cobb_idx_outside].transform.translation.y,
        gs_scene.actors[cobb_stage.cobb_idx_outside].transform.translation.z,
    );

    // -------------------------------------------------------------------------
    // 5. Sleep / Time-Skip Scheduled Portal Transitions (`EasyPete` 12:30 / 15:00 / 23:00)
    // -------------------------------------------------------------------------
    let mut rpg_sched = RpgState::new_game(esm);
    let gs_clean = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("Goodsprings".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading clean Goodsprings: {e}"))?;
    templates.absorb_scene(&gs_clean);

    let easy_pete_id = esm
        .persistent_actors
        .values()
        .find(|a| a.edid.to_ascii_lowercase().contains("easypete"))
        .map(|a| a.ref_id)
        .or_else(|| {
            gs_clean
                .actors
                .iter()
                .find(|a| a.edid.to_ascii_lowercase().contains("easypete"))
                .map(|a| a.form_id)
        })
        .ok_or("Easy Pete persistent actor metadata missing in ESM")?;

    // 12:30 -> Easy Pete eats inside Prospector Saloon (`EasyPeteEat12x2`)!
    let moved_lunch =
        simulate_scheduled_portal_transitions(12.5, &gs_clean, &portal_graph, esm, &mut rpg_sched);
    let pete_lunch = rpg_sched
        .world_actors
        .get(easy_pete_id)
        .ok_or("Easy Pete did not move into Prospector Saloon at 12:30")?
        .clone();
    if pete_lunch.cell_id != saloon_cid
        && !pete_lunch
            .cell_name
            .eq_ignore_ascii_case("GSProspectorSaloonInterior")
    {
        return Err(format!(
            "Expected Easy Pete in GSProspectorSaloonInterior at 12:30, got '{}' (0x{:08x})",
            pete_lunch.cell_name, pete_lunch.cell_id
        ));
    }

    // Reconcile Saloon at 12:30 -> Easy Pete MUST be physically spawned inside Saloon!
    let mut saloon_lunch = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSProspectorSaloonInterior".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading Saloon for 12:30 check: {e}"))?;
    let (_, lunch_spawned) = reconcile_scene_actors(
        &mut saloon_lunch,
        esm,
        &rpg_sched,
        &mut templates,
        if packed.is_none() { Some(vfs) } else { None },
        |aid, bid| packed.and_then(|p| p.find_actor_instance_in_packed_cells(esm, aid, bid)),
    );
    if !saloon_lunch.actors.iter().any(|a| a.form_id == easy_pete_id) {
        return Err("Easy Pete missing inside Prospector Saloon at 12:30 after reconcile!".into());
    }

    // 23:00 -> Easy Pete sleeps inside Easy Pete's House (`EasyPeteSleepPackage`)!
    let moved_night =
        simulate_scheduled_portal_transitions(23.0, &gs_clean, &portal_graph, esm, &mut rpg_sched);
    let pete_night = rpg_sched
        .world_actors
        .get(easy_pete_id)
        .ok_or("Easy Pete placement missing at 23:00")?
        .clone();
    if pete_night.cell_id == saloon_cid {
        return Err(format!(
            "Expected Easy Pete to leave Saloon for his house at 23:00, still in '{}'",
            pete_night.cell_name
        ));
    }

    // 15:00 -> Easy Pete returns outside to Goodsprings porch chair (`EasyPeteChairPackage14x4`)!
    let moved_afternoon =
        simulate_scheduled_portal_transitions(15.0, &gs_clean, &portal_graph, esm, &mut rpg_sched);
    let pete_afternoon = rpg_sched
        .world_actors
        .get(easy_pete_id)
        .ok_or("Easy Pete placement missing at 15:00")?
        .clone();
    if pete_afternoon.cell_id == saloon_cid || pete_afternoon.cell_id == pete_night.cell_id {
        return Err(format!(
            "Expected Easy Pete back outdoors in Goodsprings at 15:00, got '{}'",
            pete_afternoon.cell_name
        ));
    }
    println!(
        "[PASS 5/6] Scheduled Cross-Cell Portal Transitions: EasyPete 12:30->{} (spawned={}) | 23:00->{} | 15:00->{} (moved={}/{}/{})",
        pete_lunch.cell_name,
        lunch_spawned,
        pete_night.cell_name,
        pete_afternoon.cell_name,
        moved_lunch,
        moved_night,
        moved_afternoon,
    );

    // -------------------------------------------------------------------------
    // 6. Seamless Follower Portal Transition (Sunny + Cheyenne) + SaveData Roundtrip + SCDA Showcase
    // -------------------------------------------------------------------------
    let mut rpg_follow = RpgState::new_game(esm);
    let scda_summary = stage_scda_pipboy_showcase(esm, &mut rpg_follow)?;
    let fstage = stage_follower_crosscell_portal(
        packed,
        vfs,
        esm,
        world,
        &portal_graph,
        &mut templates,
        &mut rpg_follow,
        &mut nif_cache,
    )?;
    if !fstage.dest_runtimes[fstage.sunny_idx].is_alive_active()
        || !fstage.dest_runtimes[fstage.sunny_idx].following_player
    {
        return Err("Sunny Smiles is not alive & following after portal transfer!".into());
    }
    if fstage.dest_radiant.navmesh.is_empty() {
        return Err("Destination cell NAVM is empty after follower portal transfer!".into());
    }
    let cheyenne_present = fstage.cheyenne_idx.is_some();

    // Full SaveData JSON roundtrip -> reload fresh destination scene -> Sunny + SCDA flags persist!
    let save_data = SaveData::from_runtime(
        &fstage.dest_scene.name,
        world,
        fstage.player_pos.to_array(),
        fstage.player_yaw_deg,
        0.0,
        true,
        15.5,
        &rpg_follow,
    );
    let json = save_data.to_json();
    let parsed = SaveData::from_json(&json)
        .map_err(|e| format!("SaveData Phase 2 JSON roundtrip failed: {e}"))?;
    let rpg_loaded = parsed.into_rpg_state(esm);
    if rpg_loaded.world_actors.get(fstage.sunny_ref_id).is_none() {
        return Err("Sunny Smiles WorldActorPlacement lost across SaveData JSON roundtrip!".into());
    }
    if rpg_loaded.shown_map_markers.is_empty()
        || rpg_loaded.pc_enemy_factions.is_empty()
        || !rpg_loaded.player_teammates.contains(&fstage.sunny_ref_id)
    {
        return Err("Phase 2 SCDA/teammate RPG state lost across SaveData JSON roundtrip!".into());
    }
    let mut store_after_load = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSGeneralStore".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed reloading GSGeneralStore after SaveData roundtrip: {e}"))?;
    let (_, spawned_after_load) = reconcile_scene_actors(
        &mut store_after_load,
        esm,
        &rpg_loaded,
        &mut templates,
        if packed.is_none() { Some(vfs) } else { None },
        |aid, bid| packed.and_then(|p| p.find_actor_instance_in_packed_cells(esm, aid, bid)),
    );
    if !store_after_load
        .actors
        .iter()
        .any(|a| a.form_id == fstage.sunny_ref_id)
    {
        return Err("Sunny Smiles not restored in GSGeneralStore after SaveData JSON reload!".into());
    }

    println!(
        "[PASS 6/6] Follower Cross-Cell Portal + SaveData v5 Roundtrip + SCDA Showcase: transferred={} (Sunny + Cheyenne={}), restored={} after JSON reload | {}",
        fstage.transferred_ids.len(),
        cheyenne_present,
        spawned_after_load,
        scda_summary,
    );
    println!("=== Route A · Phase 2 E2E: ALL 6 CHECKS PASSED ===");
    Ok(())
}
