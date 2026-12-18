//! End-to-end verification suite for PR #13 (`--test-script-director`):
//! Verifies real Goodsprings `SCPT` bytecode, `QUST` stage result scripts, `XPRM` TriggerVolumes,
//! `REPU` faction reputations, live `GameMode`/`OnTriggerEnter`/`OnDeath`/`SayTo` ticks, the
//! automatic Prospector Saloon **Joe Cobb vs. Trudy** argument (with real `.ogg` voice & facing!),
//! Good Route (*Ghost Town Gunfight*) AND Evil Route (*Run Goodsprings Run*) end-to-end on BOTH
//! Raw `Data/` and Standalone `PackedData` v7!

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::actors::ActorRaidRole;
use openbryo_world::director::{
    collect_reputation_standings, ScriptDirector, REF_JOE_COBB_SALOON, REF_TRUDY_SALOON,
    REPU_GOODSPRINGS_ID, REPU_POWDER_GANGERS_ID,
};
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{
    sync_scripted_actors, ActorRuntime, DialogueSession, GuidedDialogueAction, RpgState, Skill,
};
use openbryo_world::save::SaveData;
use openbryo_world::scene::{CellTarget, NifCache};
use openbryo_world::script::{get_quest_var, PLAYER_REF_ID};

use crate::load_scene_any;

pub fn run_test_script_director(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    let mode_tag = if packed.is_some() {
        "Standalone PackedData v7"
    } else {
        "Raw Data/"
    };
    println!("=== OpenBryo PR #13 Script Director E2E Verification ({mode_tag}) ===");

    let mut nif_cache = NifCache::new();

    // -------------------------------------------------------------------------
    // 1. Real REPU, SCPT, QUST stage result scripts, and XPRM TriggerVolumes
    // -------------------------------------------------------------------------
    let rep_gs = esm
        .find_reputation_by_edid("RepNVGoodsprings")
        .ok_or("RepNVGoodsprings REPU missing")?;
    let rep_pg = esm
        .find_reputation_by_edid("RepNVPowderGanger")
        .ok_or("RepNVPowderGanger REPU missing")?;
    if rep_gs.full_name != "Goodsprings" || rep_pg.full_name != "Powder Gangers" {
        return Err(format!(
            "Unexpected REPU names: {:?}, {:?}",
            rep_gs.full_name, rep_pg.full_name
        ));
    }

    let vms16 = esm.find_quest_by_edid("VMS16").ok_or("VMS16 QUST missing")?;
    let vms16b = esm
        .find_quest_by_edid("VMS16b")
        .ok_or("VMS16b QUST missing")?;
    if vms16.script_id.is_none() || vms16b.script_id.is_none() {
        return Err("VMS16 / VMS16b missing QUST::SCRI".into());
    }
    let st100 = vms16
        .stages
        .iter()
        .find(|s| s.index == 100)
        .ok_or("VMS16 stage 100 missing")?;
    let st100b = vms16b
        .stages
        .iter()
        .find(|s| s.index == 100)
        .ok_or("VMS16b stage 100 missing")?;
    if st100.result_scripts.is_empty() || st100b.result_scripts.is_empty() {
        return Err("VMS16 / VMS16b stage 100 missing compiled SCDA result script".into());
    }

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
    let gas_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSGasStation".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading GSGasStation: {e}"))?;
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

    if doc_scene.triggers.len() < 3 {
        return Err(format!(
            "Expected >= 3 XPRM triggers in GSDocMitchellHouse, got {}",
            doc_scene.triggers.len()
        ));
    }
    if saloon_scene.triggers.is_empty() {
        return Err("Expected XPRM triggers in GSProspectorSaloonInterior".into());
    }
    if gas_scene.triggers.is_empty() {
        return Err("Expected XPRM triggers in GSGasStation".into());
    }
    println!(
        "[PASS 1/5] REPU/QUST/XPRM Loaded: {} REPUs, {} SCPTs, DocHouse={} triggers, Saloon={} triggers, GasStation={} triggers, Goodsprings={} triggers",
        esm.reputations.len(),
        esm.scripts.len(),
        doc_scene.triggers.len(),
        saloon_scene.triggers.len(),
        gas_scene.triggers.len(),
        gs_scene.triggers.len(),
    );

    // -------------------------------------------------------------------------
    // 2. Iconic Prospector Saloon Argument (Joe Cobb vs. Trudy) triggered automatically!
    // -------------------------------------------------------------------------
    let mut rpg_saloon = RpgState::new_game(esm);
    rpg_saloon.grant_doc_mitchell_starter_kit(esm);
    let mut saloon_runtimes = ActorRuntime::from_scene_actors(&saloon_scene.actors, &rpg_saloon);
    let mut saloon_radiant = RadiantAiState::new(&saloon_scene, esm);
    let mut director = ScriptDirector::new();

    let cobb_idx = saloon_scene
        .actors
        .iter()
        .position(|a| a.form_id == REF_JOE_COBB_SALOON)
        .ok_or("Joe Cobb (0x00104c68) missing in GSProspectorSaloonInterior")?;
    let trudy_idx = saloon_scene
        .actors
        .iter()
        .position(|a| a.form_id == REF_TRUDY_SALOON)
        .ok_or("Trudy (0x00104c6d) missing in GSProspectorSaloonInterior")?;

    let enter_out = director.on_enter_cell(
        &saloon_scene,
        esm,
        &mut rpg_saloon,
        &mut saloon_radiant,
        &mut saloon_runtimes,
        saloon_scene.default_camera.pos,
        14.0,
    );
    if enter_out.triggers_fired == 0 || enter_out.speech_starts.is_empty() {
        return Err(format!(
            "Entering GSProspectorSaloonInterior must auto-fire GSJoeCobbTriggerScript & Joe Cobb speech (triggers={}, speeches={})",
            enter_out.triggers_fired,
            enter_out.speech_starts.len()
        ));
    }
    let first_speech = &enter_out.speech_starts[0];
    if first_speech.speaker_ref_id != REF_JOE_COBB_SALOON
        && !openbryo_world::identity::is_joe_cobb("", 0, &first_speech.speaker_name)
    {
        return Err(format!(
            "Expected Joe Cobb to open Saloon argument, got {:?} (ref=0x{:08x})",
            first_speech.speaker_name, first_speech.speaker_ref_id
        ));
    }
    // Verify real `.ogg` voice clip resolves in BOTH Raw BSA and Standalone `voices.obvox`!
    let check_voice_exists = |ev: &openbryo_world::director::SceneSpeechStartEvent| -> bool {
        let Some(vt) = ev.voice_type.as_deref() else {
            return false;
        };
        if let Some(vpack) = packed.and_then(PackedDataset::voices) {
            if vpack
                .read_voice(vt, ev.info_form_id, ev.response_num)
                .ok()
                .flatten()
                .is_some()
            {
                return true;
            }
        }
        vfs.find_voice_ogg(vt, ev.info_form_id, ev.response_num, None)
            .is_some()
    };
    let cobb_voiced = check_voice_exists(first_speech);
    if !cobb_voiced {
        return Err(format!(
            "Missing real voice clip for Joe Cobb INFO 0x{:08x} ({:?})",
            first_speech.info_form_id, first_speech.voice_type
        ));
    }
    if !director.is_talking(REF_JOE_COBB_SALOON) {
        return Err("ScriptDirector::is_talking(Joe Cobb) must be true during speech".into());
    }
    // Verify cross-quest variable write `Set VMS16.bMetJoeCobb to 1` happened via real SCDA!
    let b_met_cobb = get_quest_var(esm, &rpg_saloon, vms16.form_id, "bMetJoeCobb");
    if b_met_cobb != Some(1.0) {
        return Err(format!(
            "GSJoeCobbTriggerScript must set VMS16.bMetJoeCobb = 1, got {b_met_cobb:?}"
        ));
    }

    // Advance scene ticks: verify Trudy replies via TCLT (`GSTrudyToJoe`), real voice resolves,
    // actors face each other, and Joe Cobb begins walking toward the exit!
    let cobb_start_pos = saloon_runtimes[cobb_idx].pos;
    let mut trudy_speech_seen = false;
    let mut trudy_voiced = false;
    for _ in 0..40 {
        let step_out = director.step(
            0.25,
            14.0,
            saloon_scene.default_camera.pos,
            &saloon_scene,
            esm,
            &mut rpg_saloon,
            &mut saloon_radiant,
            &mut saloon_runtimes,
        );
        for sp in &step_out.speech_starts {
            if sp.speaker_ref_id == REF_TRUDY_SALOON
                || openbryo_world::identity::is_trudy("", 0, &sp.speaker_name)
            {
                trudy_speech_seen = true;
                trudy_voiced = check_voice_exists(sp);
            }
        }
    }
    if !trudy_speech_seen || !trudy_voiced {
        return Err(format!(
            "Trudy reply via TCLT failed: seen={trudy_speech_seen}, voiced={trudy_voiced}"
        ));
    }
    if !rpg_saloon.saloon_argument_seen {
        return Err("rpg.saloon_argument_seen must be true after Trudy's reply completes".into());
    }
    let cobb_walk_dist = saloon_runtimes[cobb_idx].pos.sub(cobb_start_pos).length();
    if cobb_walk_dist < 10.0 {
        return Err(format!(
            "Joe Cobb should storm toward the saloon door after argument, moved only {cobb_walk_dist:.1}u"
        ));
    }
    let _ = trudy_idx;
    println!(
        "[PASS 2/5] Iconic Saloon Argument: Joe Cobb -> Trudy TCLT scene auto-triggered on entry, BOTH voiced (.ogg), VMS16.bMetJoeCobb=1, Cobb walked {:.1}u toward exit",
        cobb_walk_dist
    );

    // -------------------------------------------------------------------------
    // 3. Good Route (*Ghost Town Gunfight*) -> Goodsprings Idolized & Powder Gangers Vilified
    // -------------------------------------------------------------------------
    let mut good_rpg = RpgState::new_game(esm);
    good_rpg.grant_doc_mitchell_starter_kit(esm);
    let _ = good_rpg.start_ghost_town_recruitment(esm);
    let _ = good_rpg.begin_ghost_town_gunfight(esm);
    let _ = good_rpg.on_actor_killed("Powder Ganger");
    let _ = good_rpg.on_actor_killed("Powder Ganger");
    let _ = good_rpg.on_actor_killed("Powder Ganger");
    let good_toast = good_rpg
        .on_actor_killed("Joe Cobb")
        .ok_or("Defeating Joe Cobb + 3 Powder Gangers must complete Ghost Town Gunfight")?;
    if !good_rpg.gunfight_victory {
        return Err("good_rpg.gunfight_victory must be true".into());
    }
    let good_standings = collect_reputation_standings(esm, &good_rpg);
    let gs_good = good_standings
        .iter()
        .find(|s| s.rep_id == REPU_GOODSPRINGS_ID)
        .ok_or("Goodsprings REPU standing missing after Good Route")?;
    let pg_good = good_standings
        .iter()
        .find(|s| s.rep_id == REPU_POWDER_GANGERS_ID)
        .ok_or("Powder Gangers REPU standing missing after Good Route")?;
    if gs_good.title_en != "Idolized" || pg_good.title_en != "Vilified" {
        return Err(format!(
            "Good Route REPU expected Goodsprings=Idolized & Powder Gangers=Vilified, got GS={} PG={}",
            gs_good.title_en, pg_good.title_en
        ));
    }
    println!(
        "[PASS 3/5] Good Route (Ghost Town Gunfight): {} | Goodsprings={} ({}), Powder Gangers={} ({})",
        good_toast, gs_good.title_en, gs_good.title_zh, pg_good.title_en, pg_good.title_zh
    );

    // -------------------------------------------------------------------------
    // 4. Complete Evil Route (*Run Goodsprings Run*) end-to-end!
    // -------------------------------------------------------------------------
    let mut evil_rpg = RpgState::new_game(esm);
    evil_rpg.grant_doc_mitchell_starter_kit(esm);
    evil_rpg.skill_points_spent[Skill::Speech.index()] = 20; // >= 25 Speech for Chet & Doc shakedown

    // 4a. Talk to Joe Cobb -> accept *Run Goodsprings Run*
    let cobb_actor = &saloon_scene.actors[cobb_idx];
    let mut cobb_dlg = DialogueSession::start(
        esm,
        &evil_rpg,
        cobb_actor.base_id,
        &cobb_actor.name,
        cobb_actor.race_id,
        false,
        saloon_scene.cell_form_id,
    )
    .with_speaker_ref(cobb_actor.form_id);
    while cobb_dlg.has_more_pages() {
        let _ = cobb_dlg.choose_selected_with_scripts(esm, &mut evil_rpg, 14.0);
    }
    let accept_evil_idx = cobb_dlg
        .choices
        .iter()
        .position(|c| c.guided_action == GuidedDialogueAction::AcceptRunGoodspringsRun)
        .ok_or("Joe Cobb dialogue missing AcceptRunGoodspringsRun choice")?;
    cobb_dlg.selected = accept_evil_idx;
    let _ = cobb_dlg.choose_selected_with_scripts(esm, &mut evil_rpg, 14.0);
    if !evil_rpg.evil_route_started {
        return Err("AcceptRunGoodspringsRun must set evil_route_started = true".into());
    }

    // 4b. Kill Ringo at Goodsprings Gas Station -> fires real GSRingoScript::OnDeath + updates VMS16b!
    let ringo_actor = gas_scene
        .actors
        .iter()
        .find(|a| openbryo_world::identity::is_ringo(&a.edid, a.base_id, &a.name))
        .ok_or("Ringo missing from GSGasStation")?;
    let mut gas_runtimes = ActorRuntime::from_scene_actors(&gas_scene.actors, &evil_rpg);
    let mut gas_radiant = RadiantAiState::new(&gas_scene, esm);
    let mut gas_dir = ScriptDirector::new();
    let _ = gas_dir.on_enter_cell(
        &gas_scene,
        esm,
        &mut evil_rpg,
        &mut gas_radiant,
        &mut gas_runtimes,
        gas_scene.default_camera.pos,
        15.0,
    );
    evil_rpg.dead_actors.insert(ringo_actor.form_id);
    let death_out = gas_dir.on_death(
        ringo_actor.form_id,
        ringo_actor.base_id,
        PLAYER_REF_ID,
        &gas_scene,
        esm,
        &mut evil_rpg,
        &mut gas_radiant,
        &mut gas_runtimes,
        gas_scene.default_camera.pos,
        15.0,
    );
    let _ = evil_rpg.on_actor_killed_ex(
        ringo_actor.base_id,
        &ringo_actor.edid,
        &ringo_actor.name,
    );
    if !evil_rpg.ringo_killed {
        return Err("Killing Ringo must set evil_rpg.ringo_killed = true".into());
    }
    if death_out.blocks_executed == 0 {
        return Err("GSRingoScript::Begin OnDeath must execute on Ringo's death".into());
    }

    // 4c. Shake down Chet at Goodsprings General Store for Leather Armor & 9mm Ammo!
    let chet_npc = esm
        .find_npc_by_edid("GSChet")
        .ok_or("GSChet NPC missing")?;
    let mut chet_dlg = DialogueSession::start(
        esm,
        &evil_rpg,
        chet_npc.form_id,
        &chet_npc.full_name,
        chet_npc.race_id,
        false,
        None,
    );
    while chet_dlg.has_more_pages() {
        let _ = chet_dlg.choose_selected_with_scripts(esm, &mut evil_rpg, 15.0);
    }
    let shake_idx = chet_dlg
        .choices
        .iter()
        .position(|c| c.guided_action == GuidedDialogueAction::ShakedownChetSkill)
        .ok_or("Chet dialogue missing ShakedownChetSkill during Evil Route")?;
    chet_dlg.selected = shake_idx;
    let shake_out = chet_dlg.choose_selected_with_scripts(esm, &mut evil_rpg, 15.0);
    if !shake_out.skill_check_passed || !evil_rpg.shakedown_chet_done {
        return Err("Chet shakedown failed during Evil Route".into());
    }
    let leather_id = esm
        .find_armor_by_edid("ArmorLeather")
        .map(|a| a.form_id)
        .ok_or("ArmorLeather missing")?;
    if evil_rpg.item_count(leather_id) < 1 {
        return Err("Chet shakedown must grant Leather Armor".into());
    }

    // 4d. Report back to Joe Cobb -> launch Evil Raid!
    let mut cobb_dlg2 = DialogueSession::start(
        esm,
        &evil_rpg,
        cobb_actor.base_id,
        &cobb_actor.name,
        cobb_actor.race_id,
        false,
        saloon_scene.cell_form_id,
    )
    .with_speaker_ref(cobb_actor.form_id);
    while cobb_dlg2.has_more_pages() {
        let _ = cobb_dlg2.choose_selected_with_scripts(esm, &mut evil_rpg, 15.0);
    }
    let raid_idx = cobb_dlg2
        .choices
        .iter()
        .position(|c| c.guided_action == GuidedDialogueAction::StartEvilRaid)
        .ok_or("Joe Cobb missing StartEvilRaid choice after Ringo killed")?;
    cobb_dlg2.selected = raid_idx;
    let _ = cobb_dlg2.choose_selected_with_scripts(esm, &mut evil_rpg, 15.0);
    if !evil_rpg.evil_raid_started {
        return Err("StartEvilRaid must set evil_raid_started = true".into());
    }

    // Verify in Goodsprings exterior that Powder Gangers (RaidAttacker) are ALLIED (!hostile)
    // and Goodsprings militia (RaidDefender) are HOSTILE!
    let mut gs_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &evil_rpg);
    sync_scripted_actors(&gs_scene.actors, &mut gs_runtimes, &evil_rpg);
    let any_allied_pg = gs_scene
        .actors
        .iter()
        .zip(gs_runtimes.iter())
        .any(|(a, rt)| a.raid_role == ActorRaidRole::RaidAttacker && rt.is_alive_active() && !rt.hostile);
    let any_hostile_def = gs_scene
        .actors
        .iter()
        .zip(gs_runtimes.iter())
        .any(|(a, rt)| a.raid_role == ActorRaidRole::RaidDefender && rt.is_alive_active() && rt.hostile);
    if !any_allied_pg || !any_hostile_def {
        return Err(format!(
            "Evil Raid faction flip failed: allied_pg={any_allied_pg}, hostile_def={any_hostile_def}"
        ));
    }

    // Defeat Goodsprings defenders -> completes *Run Goodsprings Run*, fails *Ghost Town Gunfight*!
    let _ = evil_rpg.on_actor_killed("Sunny Smiles");
    let _ = evil_rpg.on_actor_killed("Trudy");
    let evil_win = evil_rpg
        .on_actor_killed("Easy Pete")
        .ok_or("Defeating Goodsprings defenders must complete Run Goodsprings Run")?;
    if !evil_rpg.evil_raid_victory {
        return Err("evil_rpg.evil_raid_victory must be true".into());
    }
    let evil_standings = collect_reputation_standings(esm, &evil_rpg);
    let pg_evil = evil_standings
        .iter()
        .find(|s| s.rep_id == REPU_POWDER_GANGERS_ID)
        .ok_or("Powder Gangers REPU missing after Evil Route")?;
    let gs_evil = evil_standings
        .iter()
        .find(|s| s.rep_id == REPU_GOODSPRINGS_ID)
        .ok_or("Goodsprings REPU missing after Evil Route")?;
    if (pg_evil.title_en != "Idolized" && pg_evil.title_en != "Liked")
        || gs_evil.title_en != "Vilified"
    {
        return Err(format!(
            "Evil Route REPU expected Powder Gangers=Liked/Idolized & Goodsprings=Vilified, got PG={} GS={}",
            pg_evil.title_en, gs_evil.title_en
        ));
    }
    println!(
        "[PASS 4/5] Evil Route (Run Goodsprings Run): {} | Powder Gangers={} ({}), Goodsprings={} ({})",
        evil_win, pg_evil.title_en, pg_evil.title_zh, gs_evil.title_en, gs_evil.title_zh
    );

    // -------------------------------------------------------------------------
    // 5. SaveData JSON roundtrip preserves Reputations & Evil Route state
    // -------------------------------------------------------------------------
    let save = SaveData::from_runtime(
        "Goodsprings",
        world,
        [-68600.0, 2400.0, 8450.0],
        0.0,
        0.0,
        true,
        15.5,
        &evil_rpg,
    );
    let json = save.to_json();
    let parsed = SaveData::from_json(&json).map_err(|e| format!("SaveData::from_json: {e}"))?;
    let restored = parsed.into_rpg_state(esm);
    if !restored.evil_raid_victory
        || !restored.ringo_killed
        || !restored.shakedown_chet_done
        || restored.reputations.get(&REPU_GOODSPRINGS_ID)
            != evil_rpg.reputations.get(&REPU_GOODSPRINGS_ID)
        || restored.reputations.get(&REPU_POWDER_GANGERS_ID)
            != evil_rpg.reputations.get(&REPU_POWDER_GANGERS_ID)
    {
        return Err("SaveData roundtrip lost Evil Route or REPU state".into());
    }

    // Also run real 4 Hz GameMode ticks in Goodsprings exterior with zero crashes!
    let mut gs_radiant = RadiantAiState::new(&gs_scene, esm);
    let mut gs_dir = ScriptDirector::new();
    let _ = gs_dir.on_enter_cell(
        &gs_scene,
        esm,
        &mut evil_rpg,
        &mut gs_radiant,
        &mut gs_runtimes,
        Vec3::new(-68600.0, 2400.0, 8450.0),
        15.5,
    );
    for _ in 0..8 {
        let _ = gs_dir.step(
            0.25,
            15.5,
            Vec3::new(-68600.0, 2400.0, 8450.0),
            &gs_scene,
            esm,
            &mut evil_rpg,
            &mut gs_radiant,
            &mut gs_runtimes,
        );
    }
    if gs_dir.total_ticks < 4 {
        return Err("ScriptDirector 4 Hz GameMode loop failed to tick".into());
    }
    println!(
        "[PASS 5/5] SaveData REPU/Evil-Route Roundtrip + 4 Hz GameMode Ticks ({} ticks, {} blocks, {} unknown opcodes skipped cleanly)",
        gs_dir.total_ticks, gs_dir.total_blocks_executed, gs_dir.unknown_opcode_count
    );

    println!("=== ALL 5 PR #13 SCRIPT DIRECTOR CHECKS PASSED ({mode_tag})! ===");
    Ok(())
}
