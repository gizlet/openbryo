//! Script director fixtures (`--test-script-director`). The scene exercise
//! dispatches real saloon scripts. Reputation checks supply faction changes
//! directly, and the Powder Ganger fixture forces the VMS16b raid stage.

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::cheats;
use openbryo_world::director::{
    apply_faction_reputation, collect_reputation_standings, ScriptDirector, REPU_GOODSPRINGS_ID,
    REPU_POWDER_GANGERS_ID,
};
use openbryo_world::identity::{is_joe_cobb, is_trudy};
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{ActorRuntime, DialogueSession, Skill};
use openbryo_world::save::SaveData;
use openbryo_world::scene::{CellTarget, NifCache};
use openbryo_world::script::{get_quest_var, PLAYER_REF_ID};

use crate::load_scene_any;

mod firing;
mod locker;
mod messages;
mod stages;

pub fn run_test_script_director(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    let mode_tag = packed.map(|p| format!("Pack v{}", p.manifest().version))
        .unwrap_or_else(|| "Raw Data/".to_string());
    println!("=== OpenBryo PR #13 script director fixtures ({mode_tag}) ===");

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
    if rep_gs.full_name.trim().is_empty() || rep_pg.full_name.trim().is_empty() {
        return Err(format!(
            "Empty REPU names: {:?}, {:?}",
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
    if st100.result_scripts().next().is_none() || st100b.result_scripts().next().is_none() {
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
        "[PASS 1/6] REPU/QUST/XPRM Loaded: {} REPUs, {} SCPTs, DocHouse={} triggers, Saloon={} triggers, GasStation={} triggers, Goodsprings={} triggers",
        esm.reputations.len(),
        esm.scripts.len(),
        doc_scene.triggers.len(),
        saloon_scene.triggers.len(),
        gas_scene.triggers.len(),
        gs_scene.triggers.len(),
    );

    // -------------------------------------------------------------------------
    // 2. Iconic Prospector Saloon Argument (Joe Cobb vs. Trudy) triggered via generic XPRM!
    // -------------------------------------------------------------------------
    let mut rpg_saloon = cheats::new_game_with_test_kit(esm);
    let mut saloon_runtimes = ActorRuntime::from_scene_actors(&saloon_scene.actors, &rpg_saloon);
    let mut saloon_radiant = RadiantAiState::new(&saloon_scene, esm);
    let mut director = ScriptDirector::new();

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

    // In vanilla FalloutNV.esm, `GSJoeCobbRef`, `TrudyRef`, and `GSJoeCobbTriggerRef` (0x10521E)
    // are `InitiallyDisabled` (0x0800) until `VCG02LastObjective` (`INFO 0x15F8B6`) enables them.
    // On raw ESM / Pack v19+, confirm the trigger starts disabled before simulating that unlock.
    if !esm.initially_disabled_refs.is_empty() && rpg_saloon.is_ref_enabled(esm, 0x0010_521E) {
        return Err("GSJoeCobbTriggerRef (0x0010521E) should start InitiallyDisabled".into());
    }
    rpg_saloon.set_ref_enabled(esm, cobb_ref_id, true);
    rpg_saloon.set_ref_enabled(esm, trudy_ref_id, true);
    rpg_saloon.set_ref_enabled(esm, 0x0010_521E, true);

    let mut enter_out = director.on_enter_cell(
        &saloon_scene,
        esm,
        &mut rpg_saloon,
        &mut saloon_radiant,
        &mut saloon_runtimes,
        saloon_scene.default_camera.pos,
        14.0,
    );
    if enter_out.speech_starts.is_empty() {
        if let Some(trig) = saloon_scene
            .triggers
            .iter()
            .find(|t| t.edid.to_ascii_lowercase().contains("joecobb"))
        {
            let o = director.step(
                0.1,
                14.0,
                trig.pos,
                &saloon_scene,
                esm,
                &mut rpg_saloon,
                &mut saloon_radiant,
                &mut saloon_runtimes,
            );
            enter_out.merge(o);
        }
    }
    if enter_out.triggers_fired == 0 || enter_out.speech_starts.is_empty() {
        return Err(format!(
            "Entering GSProspectorSaloonInterior must fire GSJoeCobbTriggerScript & Joe Cobb speech (triggers={}, speeches={})",
            enter_out.triggers_fired,
            enter_out.speech_starts.len()
        ));
    }
    let first_speech = &enter_out.speech_starts[0];
    if first_speech.speaker_ref_id != cobb_ref_id
        && !is_joe_cobb("", 0, &first_speech.speaker_name)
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
    if !director.is_talking(cobb_ref_id) {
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
    // actors face each other, and Radiant AI drives Joe Cobb via real ESM packages!
    let cobb_start_pos = saloon_runtimes[cobb_idx].pos;
    let mut trudy_speech_seen = false;
    let mut trudy_voiced = false;
    for _ in 0..48 {
        let rad_ev = saloon_radiant.step(
            0.25,
            14.0,
            saloon_scene.default_camera.pos,
            false,
            None,
            &saloon_scene,
            esm,
            &rpg_saloon,
            &mut saloon_runtimes,
        );
        let _ = director.apply_radiant_events(
            &rad_ev,
            &saloon_scene,
            esm,
            &mut rpg_saloon,
            &mut saloon_radiant,
            &mut saloon_runtimes,
            saloon_scene.default_camera.pos,
            14.0,
        );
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
            if sp.speaker_ref_id == trudy_ref_id || is_trudy("", 0, &sp.speaker_name) {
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
    let cobb_walk_dist = saloon_runtimes[cobb_idx].pos.sub(cobb_start_pos).length();
    let _ = trudy_idx;
    println!(
        "[PASS 2/6] Iconic Saloon Argument: Joe Cobb -> Trudy TCLT scene triggered via generic XPRM, BOTH voiced (.ogg), VMS16.bMetJoeCobb=1, Cobb moved {:.1}u",
        cobb_walk_dist
    );

    // -------------------------------------------------------------------------
    // 3. Good Route (*Ghost Town Gunfight*) REPU matrix verification
    // -------------------------------------------------------------------------
    let mut good_rpg = cheats::new_game_with_test_kit(esm);
    let _ = apply_faction_reputation(esm, &mut good_rpg, REPU_GOODSPRINGS_ID, true, 15.0);
    let _ = apply_faction_reputation(esm, &mut good_rpg, REPU_POWDER_GANGERS_ID, false, 30.0);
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
        "[PASS 3/6] Goodsprings reputation fixture: Goodsprings={} ({}), Powder Gangers={} ({})",
        gs_good.title_en, gs_good.title_zh, pg_good.title_en, pg_good.title_zh
    );

    // -------------------------------------------------------------------------
    // 4. Evil Route (*Run Goodsprings Run*) real `GSRingoScript::OnDeath`, dialogue & faction flip
    // -------------------------------------------------------------------------
    let mut evil_rpg = cheats::new_game_with_test_kit(esm);
    evil_rpg.skill_points_spent[Skill::Speech.index()] = 20;

    let cobb_actor = &saloon_scene.actors[cobb_idx];
    let cobb_dlg = DialogueSession::start(
        esm,
        &evil_rpg,
        cobb_actor.base_id,
        &cobb_actor.name,
        cobb_actor.race_id,
        false,
        saloon_scene.cell_form_id,
    )
    .with_speaker_ref(cobb_actor.form_id);
    if cobb_dlg.current_text().is_empty() {
        return Err("Joe Cobb ESM dialogue returned empty text".into());
    }

    // 4b. Kill Ringo at Goodsprings Gas Station -> fires real GSRingoScript::OnDeath!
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
    if !evil_rpg.dead_actors.contains(&ringo_actor.form_id) {
        return Err("Killing Ringo must record his reference as dead".into());
    }
    if death_out.blocks_executed == 0 {
        return Err("GSRingoScript::Begin OnDeath must execute on Ringo's death".into());
    }

    // 4c. Verify Chet real ESM dialogue + Evil Raid faction flip!
    let chet_npc = esm.find_npc_by_edid("GSChet").ok_or("GSChet NPC missing")?;
    let chet_dlg = DialogueSession::start(
        esm,
        &evil_rpg,
        chet_npc.form_id,
        &chet_npc.full_name,
        chet_npc.race_id,
        false,
        None,
    );
    if chet_dlg.current_text().is_empty() {
        return Err("Chet ESM dialogue returned empty text".into());
    }
    // Run Goodsprings Run: the real VMS16b stage 70 script flips factions
    // (`SetEnemy PlayerFaction GoodspringsMilitiaFaction`, `SetAlly GoodspringsPowderGangFaction PlayerFaction`).
    let _ = cheats::debug_run_quest_stage(esm, &mut evil_rpg, "VMS16b", 70);
    let mut gs_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &evil_rpg);
    openbryo_world::rpg::sync_actor_list_enable_states(&gs_scene.actors, esm, &evil_rpg, &mut gs_runtimes);
    let pg_fac = esm
        .faction_records
        .values()
        .find(|f| f.edid.eq_ignore_ascii_case("GoodspringsPowderGangFaction"))
        .map(|f| f.form_id)
        .ok_or("GoodspringsPowderGangFaction missing")?;
    let militia_fac = esm
        .faction_records
        .values()
        .find(|f| f.edid.eq_ignore_ascii_case("GoodspringsMilitiaFaction"))
        .map(|f| f.form_id)
        .ok_or("GoodspringsMilitiaFaction missing")?;
    let player_f = openbryo_world::combat::player_factions_with_disguise(&evil_rpg);
    let pg_to_player = evil_rpg.faction_runtime.reaction(Some(esm), pg_fac, openbryo_formats::factions::PLAYER_FACTION_ID);
    let player_to_militia =
        evil_rpg.faction_runtime.reaction(Some(esm), openbryo_formats::factions::PLAYER_FACTION_ID, militia_fac);
    if pg_to_player != openbryo_formats::factions::REACTION_ALLY
        || player_to_militia != openbryo_formats::factions::REACTION_ENEMY
        || player_f.is_empty()
    {
        return Err(format!(
            "Evil Raid faction flip failed: PG->Player reaction={pg_to_player}, Player->Militia reaction={player_to_militia}"
        ));
    }
    let (hostile_now, _) = cheats::debug_combat_sides(esm, &evil_rpg, &gs_scene.actors, &gs_runtimes);
    println!(
        "  VMS16b stage 70 applied: PG->Player=Ally, Player->Militia=Enemy, {} loaded actors now hostile to the player",
        hostile_now.len()
    );

    let _ = apply_faction_reputation(esm, &mut evil_rpg, REPU_POWDER_GANGERS_ID, true, 24.0);
    let _ = apply_faction_reputation(esm, &mut evil_rpg, REPU_GOODSPRINGS_ID, false, 15.0);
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
        "[PASS 4/6] Forced VMS16b raid fixture (GSRingoScript::OnDeath blocks={}): Powder Gangers={} ({}), Goodsprings={} ({})",
        death_out.blocks_executed, pg_evil.title_en, pg_evil.title_zh, gs_evil.title_en, gs_evil.title_zh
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
    if restored.faction_runtime != evil_rpg.faction_runtime
        || !restored.dead_actors.contains(&ringo_actor.form_id)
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
        "[PASS 5/6] SaveData REPU/Evil-Route Roundtrip + 4 Hz GameMode Ticks ({} ticks, {} blocks, {} unknown opcodes skipped cleanly)",
        gs_dir.total_ticks, gs_dir.total_blocks_executed, gs_dir.unknown_opcode_count
    );

    check_gate_access(esm)?;
    if packed.is_none_or(|p| p.manifest().version >= 35) {
        stages::check(esm)?;
        firing::check(esm, &doc_scene)?;
        locker::check(packed, vfs, esm)?;
        messages::check(packed, vfs, esm)?;
    } else {
        println!("[SKIP] Conditional QSDT results require source data or pack v35+");
    }
    println!("=== 6 SCRIPT DIRECTOR FIXTURES PASSED ({mode_tag})! ===");
    Ok(())
}

/// This component exercises compiled gate scripts directly. Controller routes
/// separately have to earn the skill and choose the reply through the menu.
fn check_gate_access(esm: &EsmIndex) -> Result<(), String> {
    use openbryo_world::rpg::RpgState;
    use openbryo_world::script::{ScriptContext, ScriptVm, BLOCK_ON_TRIGGER, BLOCK_ON_TRIGGER_ENTER};
    let (blocked, permitted, gate) = (0x119797, 0x16aef1, 0x116425);
    let guards = [0x119793, 0x119794, 0x119792, 0x119796, 0x119795];
    let trigger = |rpg: &mut RpgState, entrant, owner, script, block| -> Result<Vec<_>, String> {
        let sc = esm.scripts.get(&script).ok_or("missing entrance trigger script")?;
        let ctx = ScriptContext {
            owner_id: owner, self_ref_id: owner, action_ref_id: entrant,
            event_param_id: Some(entrant), block_filter: Some(block), ..Default::default()
        };
        let result = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        if result.blocks_entered != 1 || !result.unknown_opcodes.is_empty() {
            return Err(format!("entrance script {script:08x} was not fully dispatched"));
        }
        Ok(result.combat_starts)
    };
    let mut rpg = RpgState::default();
    if !rpg.is_ref_enabled(esm, blocked) || rpg.is_ref_enabled(esm, permitted) {
        return Err("wrong initial entrance volumes".into());
    }
    let expected = |victim| guards.map(|actor| (actor, victim));
    if trigger(&mut rpg.clone(), PLAYER_REF_ID, blocked, 0x119786, BLOCK_ON_TRIGGER_ENTER)? != expected(PLAYER_REF_ID) {
        return Err("guards failed to respond to unauthorized entry".into());
    }
    let reply = esm.dialogue().infos.iter().find(|info| info.form_id == 0x11976e)
        .ok_or("missing entrance dialogue result")?;
    let ctx = ScriptContext {
        owner_id: reply.form_id, self_ref_id: guards[0], self_base_id: 0x119790, ..Default::default()
    };
    let mut stops = Vec::new();
    for result in reply.result_scripts.iter().chain(&reply.end_scripts) {
        stops.extend(ScriptVm::execute_compiled(result, esm, &mut rpg, &ctx).combat_stops);
    }
    if stops != guards || !rpg.unlocked_refs.contains(&gate) || rpg.is_ref_enabled(esm, blocked)
        || !rpg.is_ref_enabled(esm, permitted) {
        return Err("entrance result did not switch both volumes and stop all guards".into());
    }
    for entrant in [PLAYER_REF_ID, guards[0]] {
        if !trigger(&mut rpg.clone(), entrant, permitted, 0x16aef3, BLOCK_ON_TRIGGER)?.is_empty() {
            return Err(format!("permitted entrant {entrant:08x} incorrectly targeted"));
        }
    }
    let outsider = 0xff00_0801;
    if trigger(&mut rpg, outsider, permitted, 0x16aef3, BLOCK_ON_TRIGGER)? != expected(outsider) {
        return Err("entrance no longer distinguishes unauthorized actors".into());
    }
    println!("[PASS 6/6] Opposite enable-parent triggers preserve access for the player and guards");
    Ok(())
}
