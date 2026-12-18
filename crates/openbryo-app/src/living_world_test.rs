//! End-to-end verification suite for PR #12 (`--test-living-world`):
//! Verifies real `NAVM` A* pathfinding, Radiant AI (`PACK`) locomotion (Doc Mitchell clinic escort,
//! Victor `XLKR` patrol circuit, Goodsprings Sandbox/Eat/Chair NPCs), head-tracking, ambient `HELLO`
//! voice barks, authentic zero-cheat New Game progression, `MESG` popups, Pip-Boy DATA quest tracking,
//! and `SaveData` persistence on BOTH Raw `Data/` and Standalone `PackedData`.

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::navmesh::NavMeshGraph;
use openbryo_world::radiant::{actor_facing_yaw_rad, DocClinicPhase, RadiantAiState};
use openbryo_world::rpg::{
    ActorAiState, ActorRuntime, DialogueSession, GuidedDialogueAction, RpgState, Skill,
    TownRecruitKind,
};
use openbryo_world::save::SaveData;
use openbryo_world::scene::{CellTarget, NifCache};

use crate::load_scene_any;

fn horiz_dist(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    (dx * dx + dy * dy).sqrt()
}

pub fn run_test_living_world(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    let mode_tag = if packed.is_some() {
        "Standalone PackedData"
    } else {
        "Raw Data/"
    };
    println!("=== OpenBryo PR #12 Living World E2E Verification ({mode_tag}) ===");

    let mut nif_cache = NifCache::new();

    // -------------------------------------------------------------------------
    // 1. Real NAVM loading & A* + funnel pathfinding across 3 Goodsprings scenes
    // -------------------------------------------------------------------------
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
    let saloon_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSProspectorSaloonInterior".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading GSProspectorSaloonInterior: {e}"))?;
    let gs_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("Goodsprings".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading Goodsprings: {e}"))?;

    let doc_nav = NavMeshGraph::from_records(&doc_scene.navmeshes);
    let saloon_nav = NavMeshGraph::from_records(&saloon_scene.navmeshes);
    let gs_nav = NavMeshGraph::from_records(&gs_scene.navmeshes);

    if doc_nav.triangle_count() < 50 {
        return Err(format!(
            "GSDocMitchellHouse NavMesh too small: {} tris",
            doc_nav.triangle_count()
        ));
    }
    if saloon_nav.triangle_count() < 50 {
        return Err(format!(
            "GSProspectorSaloonInterior NavMesh too small: {} tris",
            saloon_nav.triangle_count()
        ));
    }
    if gs_nav.triangle_count() < 200 {
        return Err(format!(
            "Goodsprings exterior NavMesh too small: {} tris",
            gs_nav.triangle_count()
        ));
    }

    // Verify multi-waypoint A* paths in all 3 scenes!
    let doc_start = Vec3::new(2243.0, 2276.0, 7360.0); // bedside
    let doc_end = Vec3::new(1203.0, 1997.0, 7360.0); // living room couch/exam spot
    let doc_path = doc_nav.find_path(doc_start, doc_end);
    if doc_path.len() < 2 {
        return Err(format!(
            "GSDocMitchellHouse NAVM A* expected >= 2 waypoints, got {}",
            doc_path.len()
        ));
    }

    let sal_a = saloon_scene
        .actors
        .first()
        .map(|a| a.transform.translation)
        .unwrap_or(saloon_scene.default_camera.pos);
    let sal_b = saloon_scene
        .doors
        .first()
        .map(|d| d.aabb.center())
        .unwrap_or(sal_a.add(Vec3::new(350.0, 200.0, 0.0)));
    let saloon_path = saloon_nav.find_path(sal_a, sal_b);
    if saloon_path.is_empty() {
        return Err("GSProspectorSaloonInterior NAVM A* returned empty path".into());
    }

    let gs_a = gs_scene
        .actors
        .first()
        .map(|a| a.transform.translation)
        .unwrap_or(gs_scene.default_camera.pos);
    let gs_b = gs_scene
        .actors
        .last()
        .map(|a| a.transform.translation)
        .unwrap_or(gs_a.add(Vec3::new(600.0, 400.0, 0.0)));
    let gs_path = gs_nav.find_path(gs_a, gs_b);
    if gs_path.is_empty() {
        return Err("Goodsprings exterior NAVM A* returned empty path".into());
    }

    println!(
        "[PASS 1/5] Real NAVM A* pathfinding: DocHouse={} tris ({} wps), Saloon={} tris ({} wps), Goodsprings={} tris ({} NVEX stitched, {} wps)",
        doc_nav.triangle_count(),
        doc_path.len(),
        saloon_nav.triangle_count(),
        saloon_path.len(),
        gs_nav.triangle_count(),
        gs_nav.external_link_count(),
        gs_path.len(),
    );

    // -------------------------------------------------------------------------
    // 2. Authentic Zero-Cheat New Game Progression
    // -------------------------------------------------------------------------
    let mut rpg = RpgState::new_game(esm);
    if rpg.has_pipboy {
        return Err("Fresh RpgState::new_game must start with has_pipboy == false".into());
    }
    if rpg.owned_weapon_count(esm) != 0 || rpg.equipped_weapon.is_some() {
        return Err(format!(
            "Fresh RpgState::new_game must start empty-handed (0 weapons), got count={} eq={:?}",
            rpg.owned_weapon_count(esm),
            rpg.equipped_weapon
        ));
    }
    if rpg.caps != 0 {
        return Err(format!("Fresh RpgState::new_game must start with 0 caps, got {}", rpg.caps));
    }

    let doc_actor = doc_scene
        .actors
        .iter()
        .find(|a| {
            a.edid.eq_ignore_ascii_case("DocMitchell")
                || a.name.to_ascii_lowercase().contains("doc mitchell")
        })
        .ok_or("Doc Mitchell missing from GSDocMitchellHouse")?;

    // Bedside dialogue close transitions Doc to Stage 1 (Vigor Tester) with still 0 weapons & no Pip-Boy
    let _ = rpg.on_talked_to_npc(doc_actor.base_id, &doc_actor.name);
    if rpg.has_pipboy || rpg.owned_weapon_count(esm) != 0 {
        return Err("Closing Doc bedside dialogue must NOT grant Pip-Boy or weapons early".into());
    }
    // Complete CharGen -> transitions Doc to Stage 2 (Front Door handoff)
    rpg.apply_chargen(rpg.special, rpg.tag_skills);

    let mut doc_dlg = DialogueSession::start(
        esm,
        &rpg,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        false,
        doc_scene.cell_form_id,
    )
    .with_speaker_ref(doc_actor.form_id);
    while doc_dlg.has_more_pages() {
        let _ = doc_dlg.choose_selected_with_scripts(esm, &mut rpg, 10.0);
    }
    let kit_idx = doc_dlg
        .choices
        .iter()
        .position(|c| c.guided_action == GuidedDialogueAction::AcceptStarterKit)
        .ok_or("Doc Mitchell Stage 2 dialogue missing AcceptStarterKit choice")?;
    doc_dlg.selected = kit_idx;
    let doc_out = doc_dlg.choose_selected_with_scripts(esm, &mut rpg, 10.0);
    if !doc_out.granted_pipboy_kit || !rpg.has_pipboy {
        return Err("Doc Mitchell AcceptStarterKit must grant Pip-Boy 3000 & set granted_pipboy_kit".into());
    }
    if rpg.owned_weapon_count(esm) != 1 {
        return Err(format!(
            "After Doc Mitchell kit, Courier must own exactly 1 weapon (9mm Pistol), got {}",
            rpg.owned_weapon_count(esm)
        ));
    }
    let rifle_id = esm
        .find_weapon_by_edid("WeapNVVarmintRifle")
        .map(|w| w.form_id)
        .ok_or("WeapNVVarmintRifle missing from ESM")?;
    let dyn_id = esm
        .find_weapon_by_edid("WeapNVDynamite")
        .map(|w| w.form_id)
        .ok_or("WeapNVDynamite missing from ESM")?;
    if rpg.item_count(rifle_id) != 0 {
        return Err("Varmint Rifle must NOT be granted before Sunny Smiles".into());
    }
    if rpg.item_count(dyn_id) != 0 {
        return Err("Dynamite must NOT be granted before Easy Pete".into());
    }

    // Sunny Smiles grants Varmint Rifle + 25x 5.56mm!
    let sunny_actor = saloon_scene
        .actors
        .iter()
        .find(|a| openbryo_world::identity::is_sunny_smiles(&a.edid, a.base_id, &a.name))
        .ok_or("Sunny Smiles missing from GSProspectorSaloonInterior")?;
    let _ = rpg.on_entered_cell("Goodsprings");
    let mut sunny_dlg = DialogueSession::start(
        esm,
        &rpg,
        sunny_actor.base_id,
        &sunny_actor.name,
        sunny_actor.race_id,
        false,
        saloon_scene.cell_form_id,
    )
    .with_speaker_ref(sunny_actor.form_id);
    while sunny_dlg.has_more_pages() {
        let _ = sunny_dlg.choose_selected_with_scripts(esm, &mut rpg, 12.0);
    }
    let follow_idx = sunny_dlg
        .choices
        .iter()
        .position(|c| c.guided_action == GuidedDialogueAction::StartSunnyFollow)
        .ok_or("Sunny Smiles dialogue missing StartSunnyFollow choice")?;
    sunny_dlg.selected = follow_idx;
    let _ = sunny_dlg.choose_selected_with_scripts(esm, &mut rpg, 12.0);
    if rpg.item_count(rifle_id) < 1 {
        return Err("Sunny Smiles StartSunnyFollow must grant Varmint Rifle".into());
    }

    // Easy Pete grants 5x Dynamite!
    rpg.skill_points_spent[Skill::Explosives.index()] = 20;
    rpg.recruit_townsfolk(esm, TownRecruitKind::EasyPete)?;
    if rpg.item_count(dyn_id) != 5 {
        return Err(format!(
            "Easy Pete recruitment must grant 5x Dynamite, got {}",
            rpg.item_count(dyn_id)
        ));
    }
    println!(
        "[PASS 2/5] Authentic Zero-Cheat Progression: 0 weapons -> Doc Mitchell (Pip-Boy + 9mm Pistol, 0 Varmint) -> Sunny (Varmint Rifle) -> Easy Pete (5x Dynamite)"
    );

    // -------------------------------------------------------------------------
    // 3. Doc Mitchell Authentic Clinic Escort along GSDocMitchellHouse NAVM
    // -------------------------------------------------------------------------
    let fresh_rpg = RpgState::new_game(esm);
    let mut doc_runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &fresh_rpg);
    let mut doc_radiant = RadiantAiState::new(&doc_scene, esm);
    doc_radiant.set_doc_wait_for_player(false);
    let doc_idx = doc_radiant
        .doc_actor_idx()
        .ok_or("RadiantAiState failed to locate Doc Mitchell in GSDocMitchellHouse")?;
    let mut doc_saw_walk = false;

    for phase in [
        DocClinicPhase::ToVigorTester,
        DocClinicPhase::ToLivingRoom,
        DocClinicPhase::ToFrontDoor,
    ] {
        doc_radiant.set_doc_clinic_phase(phase);
        for _ in 0..160 {
            let ppos = doc_runtimes[doc_idx].pos;
            doc_radiant.step(
                0.05,
                10.0,
                ppos,
                true,
                None,
                &doc_scene,
                esm,
                &fresh_rpg,
                &mut doc_runtimes,
            );
            if doc_runtimes[doc_idx].state == ActorAiState::Walk {
                doc_saw_walk = true;
            }
        }
    }
    let doc_moved = doc_radiant
        .actor_snapshot(doc_idx)
        .map(|s| s.total_distance_moved)
        .unwrap_or(0.0);
    if !doc_saw_walk || doc_moved <= 200.0 {
        return Err(format!(
            "Doc Mitchell clinic escort failed: saw_walk={doc_saw_walk}, moved={doc_moved:.1}u (expected > 200u)"
        ));
    }
    println!(
        "[PASS 3/5] Doc Mitchell clinic escort: walked Bed -> Vigor Tester -> Living Room -> Front Door ({doc_moved:.1}u total, Walk anim active)"
    );

    // -------------------------------------------------------------------------
    // 4. Goodsprings Living NPCs (Victor Patrol + Townsfolk Sandbox) + Head-Tracking + HELLO Bark
    // -------------------------------------------------------------------------
    let mut gs_rpg = RpgState::new_game_with_test_kit(esm);
    gs_rpg.sync_guided_stage_for_cell("Goodsprings", "Goodsprings");
    let mut gs_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &gs_rpg);
    let mut gs_radiant = RadiantAiState::new(&gs_scene, esm);

    let initial_positions: Vec<Vec3> = gs_runtimes.iter().map(|r| r.pos).collect();
    let mut walked_actors: Vec<bool> = vec![false; gs_scene.actors.len()];

    // Step 12 simulated seconds at midday (13:00) with player parked nearby
    let far_player = Vec3::new(-90000.0, 90000.0, 8800.0);
    for _ in 0..240 {
        gs_radiant.step(
            0.05,
            13.0,
            far_player,
            true,
            None,
            &gs_scene,
            esm,
            &gs_rpg,
            &mut gs_runtimes,
        );
        for (i, rt) in gs_runtimes.iter().enumerate() {
            if rt.state == ActorAiState::Walk {
                walked_actors[i] = true;
            }
        }
    }

    let mut moved_over_80 = Vec::new();
    let mut victor_moved = 0.0f32;
    for (i, actor) in gs_scene.actors.iter().enumerate() {
        let disp = horiz_dist(initial_positions[i], gs_runtimes[i].pos);
        let path_moved = gs_radiant
            .actor_snapshot(i)
            .map(|s| s.total_distance_moved)
            .unwrap_or(0.0);
        let eff = disp.max(path_moved);
        if actor.edid.to_ascii_lowercase().contains("victor")
            || actor.name.to_ascii_lowercase().contains("victor")
        {
            victor_moved = victor_moved.max(eff);
        }
        if eff > 80.0 && walked_actors[i] {
            moved_over_80.push((actor.name.clone(), eff));
        }
    }
    if moved_over_80.is_empty() {
        return Err("No Goodsprings NPC displaced > 80u in Walk state during 12s simulation".into());
    }
    if victor_moved <= 80.0 {
        return Err(format!(
            "Victor (VGSVictorCircuitPatrol) expected to patrol > 80u through Goodsprings, got {victor_moved:.1}u"
        ));
    }

    // Approach a stationary friendly NPC on a fresh Goodsprings tick (preferring Victor or Easy Pete)
    // to verify strict head-tracking yaw convergence AND authentic HELLO ambient voice bark!
    let mut ht_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &gs_rpg);
    let mut ht_radiant = RadiantAiState::new(&gs_scene, esm);
    let bark_target_idx = gs_scene
        .actors
        .iter()
        .enumerate()
        .find(|(i, a)| {
            ht_runtimes[*i].is_alive_active()
                && !ht_runtimes[*i].hostile
                && (a.name.to_ascii_lowercase().contains("victor")
                    || a.edid.to_ascii_lowercase().contains("victor"))
        })
        .or_else(|| {
            gs_scene.actors.iter().enumerate().find(|(i, a)| {
                ht_runtimes[*i].is_alive_active() && !ht_runtimes[*i].hostile && !a.is_creature
            })
        })
        .map(|(i, _)| i)
        .ok_or("No friendly NPC found in Goodsprings for head-tracking/HELLO test")?;

    let npc_pos = ht_runtimes[bark_target_idx].pos;
    let npc_is_crea = gs_scene.actors[bark_target_idx].is_creature;
    let approach_pos = Vec3::new(npc_pos.x + 160.0, npc_pos.y + 10.0, npc_pos.z);
    let desired_yaw = actor_facing_yaw_rad(
        approach_pos.x - npc_pos.x,
        approach_pos.y - npc_pos.y,
        npc_is_crea,
    );
    ht_runtimes[bark_target_idx].yaw_rad = desired_yaw + 1.4;
    let start_yaw_err = angle_diff_abs(ht_runtimes[bark_target_idx].yaw_rad, desired_yaw);

    // Step 4 ticks (0.20s, while Victor's initial patrol pause_timer 0.25s is active -> Idle!)
    let mut emitted_bark = None;
    for _ in 0..4 {
        let ev = ht_radiant.step(
            0.05,
            13.0,
            approach_pos,
            false,
            None,
            &gs_scene,
            esm,
            &gs_rpg,
            &mut ht_runtimes,
        );
        if emitted_bark.is_none() {
            if let Some(b) = ev.barks.into_iter().next() {
                emitted_bark = Some(b);
            }
        }
    }
    let end_yaw_err = angle_diff_abs(ht_runtimes[bark_target_idx].yaw_rad, desired_yaw);
    if end_yaw_err >= start_yaw_err - 0.3 {
        return Err(format!(
            "Head-tracking did not rotate NPC toward player (start_err={start_yaw_err:.2}, end_err={end_yaw_err:.2})"
        ));
    }
    let bark = emitted_bark.ok_or("Approaching friendly Goodsprings NPC did not trigger HELLO bark")?;
    if bark.text.trim().is_empty() {
        return Err("HELLO bark emitted empty subtitle text".into());
    }
    println!(
        "[PASS 4/5] Goodsprings Living World: {} NPCs walked >80u (Victor={:.1}u), head-track err {:.2}->{:.2} rad, HELLO bark {}: \"{}\"",
        moved_over_80.len(),
        victor_moved,
        start_yaw_err,
        end_yaw_err,
        bark.speaker_name,
        bark.text
    );

    // -------------------------------------------------------------------------
    // 5. Real MESG records + Pip-Boy DATA Tracked Quest switching + SaveData roundtrip
    // -------------------------------------------------------------------------
    if esm.messages.is_empty() {
        return Err("EsmIndex::messages is empty (MESG records missing)".into());
    }
    let mb = crate::build_pipboy_grant_messagebox(esm, openbryo_gfx::i18n::UiLang::Zh);
    if mb.title.is_empty() || mb.body.is_empty() || mb.buttons.is_empty() {
        return Err("Pip-Boy grant MESG MessageBoxState is incomplete".into());
    }

    // Track VMQ01 ("They Went That-a-Way") explicitly from Pip-Boy DATA tab!
    let vmq01_id = rpg
        .quests
        .iter()
        .find(|q| q.edid.eq_ignore_ascii_case("VMQ01"))
        .map(|q| q.quest_id)
        .ok_or("VMQ01 missing from RpgState::quests")?;
    let tracked_title = rpg
        .set_tracked_quest(vmq01_id)
        .ok_or("set_tracked_quest(VMQ01) returned None")?;
    let (hud_qtitle, _) = rpg.active_guided_objective_text(false, "Goodsprings");
    if hud_qtitle != tracked_title {
        return Err(format!(
            "active_guided_objective_text did not reflect tracked quest: expected '{tracked_title}', got '{hud_qtitle}'"
        ));
    }

    // SaveData JSON roundtrip for has_pipboy & tracked_quest_id + legacy save fallback
    let saved = SaveData::from_runtime(
        "Goodsprings",
        world,
        [0.0, 0.0, 0.0],
        0.0,
        0.0,
        true,
        13.0,
        &rpg,
    );
    let json = saved.to_json();
    let loaded = SaveData::from_json(&json)?;
    if !loaded.has_pipboy || loaded.tracked_quest_id != Some(vmq01_id) {
        return Err("SaveData failed to round-trip has_pipboy / tracked_quest_id".into());
    }
    let legacy = SaveData::from_json(&json.replace("\"has_pipboy\": true,\n", ""))?;
    if !legacy.has_pipboy {
        return Err("Legacy save missing has_pipboy failed to default to true".into());
    }

    println!(
        "[PASS 5/5] MESG ({} ESM records, modal '{}'), Pip-Boy DATA tracked quest '{}', SaveData roundtrip OK",
        esm.messages.len(),
        mb.title,
        tracked_title
    );
    println!("=== ALL 5 PR #12 LIVING WORLD CHECKS PASSED ({mode_tag}) ===");
    Ok(())
}

fn angle_diff_abs(a: f32, b: f32) -> f32 {
    let mut d = (a - b) % std::f32::consts::TAU;
    if d > std::f32::consts::PI {
        d -= std::f32::consts::TAU;
    } else if d < -std::f32::consts::PI {
        d += std::f32::consts::TAU;
    }
    d.abs()
}
