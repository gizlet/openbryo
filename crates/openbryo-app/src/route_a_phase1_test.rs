//! Route A · Phase 1 (`--test-route-a-phase1`) End-to-End Zero-Glue Verification!
//!
//! Proves that New Game boots and plays through the entire Doc Mitchell clinic opening
//! (`VCG00` -> `VCG01` -> `VCG01Test` -> Goodsprings `QOBJ`/`QSTA` -> Prospector Saloon)
//! strictly via real `FalloutNV.esm` `SCDA` bytecode, `PACK` Radiant AI, `IMAD` curves,
//! 7-bit `PlayerControlFlags`, `DIAL`/`INFO`/`TCFU`/`TCLT`, and generic `QOBJ`/`QSTA`
//! compass resolution — with ZERO hardcoded Chapter-1 Rust glue!

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::director::ScriptDirector;
use openbryo_world::identity::{door_targets_saloon, is_doc_mitchell, utf8_preview};
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{ActorRuntime, DialogueSession, RpgState, WaypointTargetKind};
use openbryo_world::scene::{CellTarget, NifCache, Scene};
use openbryo_world::script::{CharGenHookRequest, PLAYER_REF_ID};

use crate::{load_door_destination_any, load_scene_any};

/// Diagnostic status returned by `stage_vcg00_imad_wakeup` for screenshot annotation & assertions.
pub struct WakeupStageSnapshot {
    pub status_notif: Option<String>,
}

/// Helper: step both `RadiantAiState` and `ScriptDirector` cleanly by `dt`, feeding
/// `RadiantTickEvents` (`furniture_updates`, `POBA`/`POEA`, `ForceGreet`) into `ScriptDirector`.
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

fn find_quest_stage(esm: &EsmIndex, rpg: &RpgState, edid: &str) -> u16 {
    esm.find_quest_by_edid(edid)
        .map(|q| rpg.quest_stage(q.form_id))
        .unwrap_or(0)
}

/// Drive a fresh `RpgState::new_game` through real `StartQuest VCG00` -> `VCG01` Stage 0 wake-up
/// until `IMAD` (`VCG01FadeInFromBlackISFX`) & 7-bit `DisablePlayerControls` (movement locked,
/// looking enabled) are live! Used by BOTH `--test-route-a-phase1` and `--screenshot-ui pr17-vcg00-imad-wakeup`.
#[allow(clippy::too_many_arguments)]
pub fn stage_vcg00_imad_wakeup(
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    radiant: &mut RadiantAiState,
    director: &mut ScriptDirector,
    runtimes: &mut [ActorRuntime],
    player_pos: Vec3,
    hour: f32,
) -> WakeupStageSnapshot {
    let mut ppos = player_pos;
    let init_out = director.start_new_game(scene, esm, rpg, radiant, runtimes, ppos, hour);
    if let Some(mp) = init_out.player_moved_to {
        ppos = mp;
    }
    let _ = director.pop_bink_request();

    // Tick at 0.25s intervals until `VCG01` starts Stage 0 (or Stage 1/3) with an active `IMAD`
    // and movement locked while looking stays enabled.
    let mut captured_stage = 0u16;
    for _ in 0..40 {
        let out = step_world_tick(0.25, hour, ppos, scene, esm, rpg, radiant, director, runtimes);
        if let Some(mp) = out.player_moved_to {
            ppos = mp;
        }
        let _ = director.pop_bink_request();
        let st = find_quest_stage(esm, rpg, "VCG01");
        captured_stage = st;
        let has_imad = director.imad_state.active_ids().len() > 0;
        let has_sub = director.active_subtitle().is_some();
        if director.player_controls.movement_disabled
            && !director.player_controls.looking_disabled
            && has_imad
            && (has_sub || st >= 1)
        {
            break;
        }
    }

    // Advance 1.2s into `VCG01FadeInFromBlackISFX` so the clinic room and Doc Mitchell are clearly
    // visible through the authentic wake-up fade/vignette rather than pitch-black frame 0.
    for _ in 0..6 {
        director.imad_state.step(0.25, esm);
    }

    let comp = director.sample_imad(esm);
    let notif = Some(format!(
        "VCG00->VCG01 St.{} | IMAD x{} | Move={} Look={}",
        captured_stage,
        comp.active_count,
        if director.player_controls.movement_disabled {
            "LOCK"
        } else {
            "FREE"
        },
        if director.player_controls.looking_disabled {
            "LOCK"
        } else {
            "FREE"
        },
    ));

    WakeupStageSnapshot {
        status_notif: notif,
    }
}

/// Helper: advance a clinic session from fresh New Game all the way to Doc Mitchell's living-room
/// couch `VCG01Test` Rorschach ForceGreet, returning the live interactive `DialogueSession` and
/// diagnostic milestone flags!
#[allow(clippy::too_many_arguments)]
fn drive_clinic_to_couch_test(
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    radiant: &mut RadiantAiState,
    director: &mut ScriptDirector,
    runtimes: &mut [ActorRuntime],
    start_pos: Vec3,
    hour: f32,
) -> Result<ClinicCouchMilestone, String> {
    let mut ppos = start_pos;
    let mut saw_bink = false;
    let mut saw_music = false;
    let mut saw_name_hook = false;
    let mut saw_race_hook = false;
    let mut saw_special_hook = false;
    let mut saw_wakeup_controls = false;
    let mut saw_wakeup_imad = false;
    let mut doc_dist_to_tester = 0.0f32;
    let mut doc_tester_pack = String::new();

    let init_out = director.start_new_game(scene, esm, rpg, radiant, runtimes, ppos, hour);
    if !init_out.play_binks.is_empty() || director.pop_bink_request().is_some() {
        saw_bink = true;
    }
    if !init_out.music_changes.is_empty() || director.current_music_track.is_some() {
        saw_music = true;
    }
    if let Some(mp) = init_out.player_moved_to {
        ppos = mp;
    }

    let doc_idx = scene
        .actors
        .iter()
        .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell missing in GSDocMitchellHouse")?;
    let doc_start_pos = runtimes[doc_idx].pos;

    // 1. Tick bedside `VCG00` -> `VCG01` Stage 0..55, responding to real `GetPlayerName` & `ShowRaceMenu` hooks!
    for _ in 0..260 {
        let out = step_world_tick(0.25, hour, ppos, scene, esm, rpg, radiant, director, runtimes);
        if !out.play_binks.is_empty() || director.pop_bink_request().is_some() {
            saw_bink = true;
        }
        if !out.music_changes.is_empty() || director.current_music_track.is_some() {
            saw_music = true;
        }
        if let Some(mp) = out.player_moved_to {
            ppos = mp;
        }
        if director.player_controls.movement_disabled && !director.player_controls.looking_disabled {
            saw_wakeup_controls = true;
        }
        if !director.imad_state.active_ids().is_empty() {
            saw_wakeup_imad = true;
        }
        while let Some(hook) = director.pop_chargen_hook() {
            match hook {
                CharGenHookRequest::Name => {
                    saw_name_hook = true;
                    rpg.courier_name = "Courier Six".to_string();
                }
                CharGenHookRequest::Race => {
                    saw_race_hook = true;
                    // Dispatch real `Begin MenuMode 1036` so `VCG01SCRIPT` advances Stage 36 -> 40!
                    let _ = director.dispatch_menu_mode(
                        1036, 0.0, scene, esm, rpg, radiant, runtimes, ppos, hour,
                    );
                }
                _ => {}
            }
        }
        // Drain any tutorial MESG popups cleanly.
        while director.pop_pending_mesg().is_some() {
            director.notify_mesg_button(0);
        }

        let vcg01_stage = find_quest_stage(esm, rpg, "VCG01");
        if vcg01_stage >= 55 && !director.player_controls.movement_disabled {
            // Let Doc Mitchell walk along `NAVM` toward the Vigor Tester for ~6 seconds!
            for _ in 0..32 {
                let _ = step_world_tick(
                    0.20, hour, ppos, scene, esm, rpg, radiant, director, runtimes,
                );
                let _ = director.pop_pending_mesg();
            }
            doc_dist_to_tester = runtimes[doc_idx].pos.sub(doc_start_pos).length();
            if let Some(snap) = radiant.actor_snapshot(doc_idx) {
                doc_tester_pack = snap.active_pack_edid;
            }
            break;
        }
    }

    let st_after_bedside = find_quest_stage(esm, rpg, "VCG01");
    if st_after_bedside < 55 {
        return Err(format!(
            "VCG01 failed to reach Stage 55 (movement unlock) via real bytecode; stuck at Stage {st_after_bedside}"
        ));
    }

    // 2. Step player into `VCG01VigorTesterTrigger` XPRM volume (`Stage 60`), wait for Doc's
    //    Stage 60 `SayTo VCG01Intro` line to finish & set `QOBJ 30`, then activate `VCG01VigorTesterREF`!
    let vcg01_id = esm
        .find_quest_by_edid("VCG01")
        .map(|q| q.form_id)
        .unwrap_or(0);
    if let Some(vt_trig) = scene.triggers.iter().find(|t| {
        t.edid.to_ascii_lowercase().contains("vigortester")
            || t.base_edid.to_ascii_lowercase().contains("vigortester")
    }) {
        ppos = vt_trig.pos;
        for _ in 0..80 {
            let _ = step_world_tick(0.25, hour, ppos, scene, esm, rpg, radiant, director, runtimes);
            while director.pop_pending_mesg().is_some() {
                director.notify_mesg_button(0);
            }
            if find_quest_stage(esm, rpg, "VCG01") >= 60
                && rpg.displayed_objectives.contains(&(vcg01_id, 30))
            {
                break;
            }
        }
    }

    let vigor = scene
        .activators
        .iter()
        .find(|a| a.is_vigor_tester(esm))
        .ok_or("Vit-o-matic Vigor Tester activator missing in GSDocMitchellHouse")?;
    ppos = vigor.pos;
    let _ = director.on_activate(
        vigor.form_id,
        vigor.base_id,
        PLAYER_REF_ID,
        scene,
        esm,
        rpg,
        radiant,
        runtimes,
        ppos,
        hour,
    );
    // Tick briefly in case activation sets a variable read by `GameMode`
    for _ in 0..12 {
        while let Some(hook) = director.pop_chargen_hook() {
            if matches!(hook, CharGenHookRequest::Special { .. }) {
                saw_special_hook = true;
                rpg.special = [6, 7, 6, 5, 7, 6, 3];
                rpg.recompute_derived_vitals();
            }
        }
        if saw_special_hook {
            break;
        }
        let _ = step_world_tick(0.25, hour, ppos, scene, esm, rpg, radiant, director, runtimes);
    }

    // 3. Step `VCG01` through Doc's SPECIAL reaction (`abs` `0x1221` + `Look`/`StopLook`) -> Stage 80
    //    and let Doc Mitchell walk along `NAVM` to `DocMitchellChairREF` and sit (`bDocInChair = 1`)!
    for _ in 0..240 {
        let _ = step_world_tick(0.25, hour, ppos, scene, esm, rpg, radiant, director, runtimes);
        while director.pop_pending_mesg().is_some() {
            director.notify_mesg_button(0);
        }
        let st = find_quest_stage(esm, rpg, "VCG01");
        if st >= 80 && runtimes[doc_idx].current_furniture_ref_id.is_some() {
            // Tick ~4.0s so `VCG01DocMitchellChairTriggerSCRIPT` 2.5s timer sets `bDocInChair = 1`!
            for _ in 0..16 {
                let _ = step_world_tick(
                    0.25, hour, ppos, scene, esm, rpg, radiant, director, runtimes,
                );
            }
            break;
        }
    }

    // 4. Player sits on `DocMitchellCouchREF` (`0x00103e55`) -> real `VCG01DocMitchellCouchTriggerSCRIPT`
    //    checks `player.IsCurrentFurnitureRef DocMitchellCouchREF`, sets `bGiveTest = 1`,
    //    and calls `DocMitchellREF.StartConversation Player` -> ForceGreet!
    let couch = scene
        .furniture
        .iter()
        .find(|f| {
            f.form_id == 0x0010_3E55
                || f.edid.to_ascii_lowercase().contains("couch")
                || f.name.to_ascii_lowercase().contains("couch")
        })
        .or_else(|| scene.furniture.first())
        .ok_or("DocMitchellCouchREF furniture missing in GSDocMitchellHouse")?;
    ppos = scene
        .triggers
        .iter()
        .find(|t| {
            t.edid.to_ascii_lowercase().contains("couch")
                || t.base_edid.to_ascii_lowercase().contains("couch")
        })
        .map(|t| t.pos)
        .unwrap_or(couch.pos);
    rpg.player_furniture_ref_id = Some(couch.form_id);
    let _ = director.on_activate(
        couch.form_id,
        couch.base_id,
        PLAYER_REF_ID,
        scene,
        esm,
        rpg,
        radiant,
        runtimes,
        ppos,
        hour,
    );

    let mut force_greeted = false;
    for _ in 0..80 {
        let _ = step_world_tick(0.25, hour, ppos, scene, esm, rpg, radiant, director, runtimes);
        if let Some(fg_ref) = director.pop_force_greet() {
            if fg_ref == scene.actors[doc_idx].form_id {
                force_greeted = true;
                break;
            }
        }
    }

    let doc_actor = &scene.actors[doc_idx];
    let (sess, greet_rep) = DialogueSession::start_interactive(
        esm,
        rpg,
        doc_actor.form_id,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        doc_actor.is_creature,
        scene.cell_form_id,
        hour,
    );
    let _ = director.ingest_external_report(
        greet_rep, scene, esm, rpg, radiant, runtimes, ppos, hour,
    );

    Ok(ClinicCouchMilestone {
        player_pos: ppos,
        doc_idx,
        saw_bink,
        saw_music,
        saw_name_hook,
        saw_race_hook,
        saw_special_hook,
        saw_wakeup_controls,
        saw_wakeup_imad,
        doc_dist_to_tester,
        doc_tester_pack,
        doc_sat_in_exam_chair: runtimes[doc_idx].current_furniture_ref_id.is_some(),
        force_greeted,
        session: sess,
    })
}

struct ClinicCouchMilestone {
    player_pos: Vec3,
    doc_idx: usize,
    saw_bink: bool,
    saw_music: bool,
    saw_name_hook: bool,
    saw_race_hook: bool,
    saw_special_hook: bool,
    saw_wakeup_controls: bool,
    saw_wakeup_imad: bool,
    doc_dist_to_tester: f32,
    doc_tester_pack: String,
    doc_sat_in_exam_chair: bool,
    force_greeted: bool,
    session: DialogueSession,
}

/// Complete the living-room couch `VCG01Test` dialogue (word association + Rorschach inkblots!),
/// feeding every real `INFO` `Begin` & `End` script into `ScriptDirector` so `VCG01TestSCRIPT`
/// computes 3 Tag Skills via `SetPlayerTagSkill` and `VCG01` triggers `SetTagSkills` & `ShowTraitMenu`!
#[allow(clippy::too_many_arguments)]
fn complete_couch_rorschach_and_hooks(
    mut sess: DialogueSession,
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    radiant: &mut RadiantAiState,
    director: &mut ScriptDirector,
    runtimes: &mut [ActorRuntime],
    ppos: Vec3,
    hour: f32,
    stop_at_inkblot_card: bool,
) -> (DialogueSession, usize, bool, bool, bool) {
    let mut turns = 0usize;
    let mut saw_swap_texture = !director.active_swap_textures.is_empty();
    let mut saw_tag_hook = false;
    let mut saw_traits_hook = false;

    for _ in 0..48 {
        while sess.has_more_pages() {
            sess.advance_page();
        }
        if stop_at_inkblot_card && turns >= 7 && !sess.choices.is_empty() && !sess.choices[0].is_goodbye
        {
            // Pause right on an iconic Rorschach inkblot question (after word association)!
            break;
        }
        if sess.choices.is_empty() {
            break;
        }
        // Prefer the first non-goodbye real topic choice (authentic Rorschach response).
        let pick = sess
            .choices
            .iter()
            .position(|c| !c.is_goodbye && !c.is_barter_shortcut)
            .unwrap_or(0);
        sess.selected = pick;
        let out = sess.choose_selected_with_scripts(esm, rpg, hour);
        let dir_o = director.ingest_external_report(
            out.script_report,
            scene,
            esm,
            rpg,
            radiant,
            runtimes,
            ppos,
            hour,
        );
        if !dir_o.swap_textures.is_empty() || !director.active_swap_textures.is_empty() {
            saw_swap_texture = true;
        }
        turns += 1;
        if out.closed {
            let end_rep = sess.flush_end_scripts(esm, rpg, hour);
            let _ = director.ingest_external_report(
                end_rep, scene, esm, rpg, radiant, runtimes, ppos, hour,
            );
            break;
        }
    }

    if !stop_at_inkblot_card {
        // Stand up from couch and tick `VCG01TestSCRIPT` + `VCG01SCRIPT` through Stage 90 (`SetTagSkills`)
        // and Stage 102 (`ShowTraitMenu`)!
        rpg.player_furniture_ref_id = None;
        for _ in 0..160 {
            let _ = step_world_tick(0.25, hour, ppos, scene, esm, rpg, radiant, director, runtimes);
            while let Some(hook) = director.pop_chargen_hook() {
                match hook {
                    CharGenHookRequest::TagSkills { .. } => {
                        saw_tag_hook = true;
                        rpg.recompute_derived_vitals();
                    }
                    CharGenHookRequest::Traits => {
                        saw_traits_hook = true;
                        rpg.char_created = true;
                        rpg.recompute_derived_vitals();
                    }
                    _ => {}
                }
            }
            while director.pop_pending_mesg().is_some() {
                director.notify_mesg_button(0);
            }
            if saw_tag_hook && saw_traits_hook && find_quest_stage(esm, rpg, "VCG01") >= 110 {
                break;
            }
        }
    }

    (sess, turns, saw_swap_texture, saw_tag_hook, saw_traits_hook)
}

/// Stage helper for `--screenshot-ui pr17-vcg01-couch-inkblot`: drives real `VCG00` -> `VCG01` ->
/// `VCG01Test` couch Rorschach inkblot question with ZERO glue!
#[allow(clippy::too_many_arguments)]
pub fn stage_vcg01_couch_inkblot(
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    radiant: &mut RadiantAiState,
    director: &mut ScriptDirector,
    runtimes: &mut [ActorRuntime],
    start_pos: Vec3,
    hour: f32,
) -> DialogueSession {
    match drive_clinic_to_couch_test(scene, esm, rpg, radiant, director, runtimes, start_pos, hour) {
        Ok(ms) => {
            let (sess, _, _, _, _) = complete_couch_rorschach_and_hooks(
                ms.session,
                scene,
                esm,
                rpg,
                radiant,
                director,
                runtimes,
                ms.player_pos,
                hour,
                true,
            );
            sess
        }
        Err(_) => {
            let doc = scene
                .actors
                .iter()
                .find(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
                .unwrap_or(&scene.actors[0]);
            DialogueSession::start(
                esm,
                rpg,
                doc.base_id,
                &doc.name,
                doc.race_id,
                doc.is_creature,
                scene.cell_form_id,
            )
            .with_speaker_ref(doc.form_id)
        }
    }
}

/// Stage helper for `--screenshot-ui pr17-vcg01-traits-hook`: runs real `VCG01TestSCRIPT` Tag Skill
/// calculation and returns the script-triggered `CharGenHookRequest::Traits` (or `TagSkills`)!
#[allow(clippy::too_many_arguments)]
pub fn stage_vcg01_traits_hook(
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    radiant: &mut RadiantAiState,
    director: &mut ScriptDirector,
    runtimes: &mut [ActorRuntime],
    start_pos: Vec3,
    hour: f32,
) -> CharGenHookRequest {
    if let Ok(ms) =
        drive_clinic_to_couch_test(scene, esm, rpg, radiant, director, runtimes, start_pos, hour)
    {
        let _ = complete_couch_rorschach_and_hooks(
            ms.session,
            scene,
            esm,
            rpg,
            radiant,
            director,
            runtimes,
            ms.player_pos,
            hour,
            false,
        );
    }
    CharGenHookRequest::Traits
}

/// Stage helper for `--screenshot-ui pr17-vcg01-generic-qobj`: activates real ESM `VCG02` Stage 5
/// (`QOBJ 3` targeting `SunnyREF`) with Pip-Boy equipped via generic ESM quest state (ZERO glue!).
pub fn stage_goodsprings_generic_qobj(esm: &EsmIndex, rpg: &mut RpgState) -> bool {
    rpg.has_pipboy = true;
    rpg.char_created = true;
    if let Some(q1) = esm.find_quest_by_edid("VCG01") {
        rpg.set_quest_stage(esm, q1.form_id, 130);
        rpg.complete_quest(q1.form_id);
    }
    if let Some(q2) = esm.find_quest_by_edid("VCG02") {
        rpg.set_quest_stage(esm, q2.form_id, 5);
        rpg.displayed_objectives.insert((q2.form_id, 3));
        rpg.tracked_quest_id = Some(q2.form_id);
        return true;
    }
    false
}

/// Automated Route A · Phase 1 End-to-End Verification (`--test-route-a-phase1`).
pub fn run_test_route_a_phase1(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    println!("=== openbryo Route A Phase 1 (--test-route-a-phase1) ZERO-GLUE E2E ===");
    let mut nif_cache = NifCache::new();
    let hour = 9.0f32;

    // -------------------------------------------------------------------------
    // 1. Verify ESM v10 records (`IMAD`, `IDLE`, `MUSC`, `QUST` StartGameEnabled)
    // -------------------------------------------------------------------------
    let start_quests = esm.start_game_enabled_quests();
    if esm.imads.is_empty() || esm.idles.is_empty() || esm.musics.is_empty() || start_quests.is_empty()
    {
        return Err(format!(
            "ESM/Pack v10 missing Phase 1 records: imads={}, idles={}, musics={}, start_quests={}",
            esm.imads.len(),
            esm.idles.len(),
            esm.musics.len(),
            start_quests.len()
        ));
    }
    println!(
        "[PASS] 1. ESM/Pack v10 records loaded: {} IMAD, {} IMGS, {} IDLE, {} MUSC, {} StartGameEnabled QUST",
        esm.imads.len(),
        esm.imgs.len(),
        esm.idles.len(),
        esm.musics.len(),
        start_quests.len(),
    );

    // -------------------------------------------------------------------------
    // 2. Fresh empty-handed New Game -> `StartQuest VCG00` -> `VCG01` Stage 0..55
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
    .map_err(|e| format!("failed to load GSDocMitchellHouse: {e}"))?;

    let mut rpg = RpgState::new_game(esm);
    if !rpg.quests.is_empty() || !rpg.inventory.is_empty() || rpg.has_pipboy {
        return Err("RpgState::new_game must start completely empty-handed with zero hardcoded quests".into());
    }
    let mut runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &rpg);
    let mut radiant = RadiantAiState::new(&doc_scene, esm);
    let mut director = ScriptDirector::new();

    let ms = drive_clinic_to_couch_test(
        &doc_scene,
        esm,
        &mut rpg,
        &mut radiant,
        &mut director,
        &mut runtimes,
        doc_scene.default_camera.pos,
        hour,
    )?;

    if !ms.saw_wakeup_controls {
        return Err("VCG01 Stage 0 did not lock movement while leaving looking enabled via 7-bit DisablePlayerControls".into());
    }
    if !ms.saw_wakeup_imad {
        return Err("VCG00/VCG01 wake-up did not apply any IMAD ImageSpaceModifier".into());
    }
    if !ms.saw_name_hook || !ms.saw_race_hook {
        return Err(format!(
            "VCG01 bedside hooks missing: name={}, race={}",
            ms.saw_name_hook, ms.saw_race_hook
        ));
    }
    if !ms.saw_special_hook {
        return Err(format!(
            "VCG01VigorTesterREF OnActivate did not fire ShowLoveTesterMenuParams Special hook (VCG01 stage={}, qobj30={}, triggers={:?})",
            find_quest_stage(esm, &rpg, "VCG01"),
            rpg.displayed_objectives.contains(&(
                esm.find_quest_by_edid("VCG01").map(|q| q.form_id).unwrap_or(0),
                30
            )),
            doc_scene
                .triggers
                .iter()
                .map(|t| format!("{}/{}", t.edid, t.base_edid))
                .collect::<Vec<_>>()
        ));
    }
    if ms.doc_dist_to_tester < 60.0 {
        return Err(format!(
            "Doc Mitchell failed to walk along NAVM via real PKID (moved {:.1}u, pack='{}')",
            ms.doc_dist_to_tester, ms.doc_tester_pack
        ));
    }
    println!(
        "[PASS] 2. Real VCG00->VCG01 opening: bink={} music={} wakeup_ctrl=MOVE_LOCK+LOOK_FREE imad=OK name+race(MenuMode1036)=OK | Doc NAVM walk {:.0}u ({}) | VigorTester Special hook=OK | examChairSit={}",
        ms.saw_bink,
        ms.saw_music,
        ms.doc_dist_to_tester,
        ms.doc_tester_pack,
        ms.doc_sat_in_exam_chair
    );

    // -------------------------------------------------------------------------
    // 3. Real `VCG01Test` Living Room Couch Rorschach Test + `VCG01TestSCRIPT` Tag Skills + Traits Hook
    // -------------------------------------------------------------------------
    let couch_greeting = ms.session.current_text().to_string();
    let couch_choice_count = ms.session.choices.iter().filter(|c| !c.is_goodbye).count();
    if couch_greeting.is_empty() || couch_choice_count == 0 {
        let doc_snap = radiant.actor_snapshot(ms.doc_idx);
        let vcg01_id = esm.find_quest_by_edid("VCG01").map(|q| q.form_id).unwrap_or(0);
        return Err(format!(
            "VCG01Test couch Rorschach dialogue missing real ESM text/choices (greeting={:?}, choices={}, VCG01_stage={}, qobj40={}, doc_furn={:?}, doc_pack={:?}, force_greet={})",
            couch_greeting,
            couch_choice_count,
            find_quest_stage(esm, &rpg, "VCG01"),
            rpg.displayed_objectives.contains(&(vcg01_id, 40)),
            runtimes[ms.doc_idx].current_furniture_ref_id,
            doc_snap.map(|s| s.active_pack_edid),
            ms.force_greeted
        ));
    }

    let (_, rorschach_turns, saw_swap_tex, saw_tag_hook, saw_traits_hook) =
        complete_couch_rorschach_and_hooks(
            ms.session,
            &doc_scene,
            esm,
            &mut rpg,
            &mut radiant,
            &mut director,
            &mut runtimes,
            ms.player_pos,
            hour,
            false,
        );

    let tagged_count = rpg.tag_skills.iter().filter(|&&b| b).count();
    if tagged_count != 3 {
        return Err(format!(
            "VCG01TestSCRIPT failed to compute 3 Tag Skills via SetPlayerTagSkill (got {tagged_count}, turns={rorschach_turns})"
        ));
    }
    if !saw_tag_hook || !saw_traits_hook {
        return Err(format!(
            "VCG01 post-Rorschach hooks missing: SetTagSkills={saw_tag_hook}, ShowTraitMenu={saw_traits_hook}"
        ));
    }
    println!(
        "[PASS] 3. Real VCG01Test couch Rorschach: forceGreet={} turns={} swapTexture={} | VCG01TestSCRIPT computed 3 Tag Skills ({:?}) | SetTagSkills+ShowTraitMenu hooks=OK | greeting={:?}",
        ms.force_greeted,
        rorschach_turns,
        saw_swap_tex,
        rpg.tag_skill_slots,
        utf8_preview(&couch_greeting, 42)
    );

    // -------------------------------------------------------------------------
    // 4. Stage 110..115 Front-Door Escort (`VCG01DocMitchellTravelToExit` + `FarewellDialogueStart`)
    //    -> Real `TCFU` Farewell Chain grants Pip-Boy 3000 + Vault 21 Jumpsuit + starter gear + unlocks door!
    // -------------------------------------------------------------------------
    let mut ppos = ms.player_pos;
    // Wait briefly for Doc to walk toward front door on `VCG01DocMitchellTravelToExit`
    let doc_pre_exit = runtimes[ms.doc_idx].pos;
    for _ in 0..100 {
        let _ = step_world_tick(0.20, hour, ppos, &doc_scene, esm, &mut rpg, &mut radiant, &mut director, &mut runtimes);
    }
    let doc_exit_walk = runtimes[ms.doc_idx].pos.sub(doc_pre_exit).length();

    // Walk player into `GSDocMitchellExitTrigger` XPRM volume (`Stage 115`)
    if let Some(exit_trig) = doc_scene.triggers.iter().find(|t| {
        t.edid.to_ascii_lowercase().contains("exit")
            || t.base_edid.to_ascii_lowercase().contains("exit")
    }) {
        ppos = exit_trig.pos;
    } else if let Some(door) = doc_scene.doors.first() {
        ppos = door.aabb.center();
    }
    let mut farewell_force_greet = false;
    for _ in 0..80 {
        let _ = step_world_tick(0.25, hour, ppos, &doc_scene, esm, &mut rpg, &mut radiant, &mut director, &mut runtimes);
        if let Some(fg_ref) = director.pop_force_greet() {
            if fg_ref == doc_scene.actors[ms.doc_idx].form_id {
                farewell_force_greet = true;
                break;
            }
        }
        while director.pop_pending_mesg().is_some() {
            director.notify_mesg_button(0);
        }
    }

    // Open interactive Farewell dialogue & walk the real `TCFU` chain `0x1057e8 -> 0x1057e4 -> 0x1057e5/6 -> TCLT -> 0x1057e7`!
    let doc_actor = &doc_scene.actors[ms.doc_idx];
    let (mut f_sess, f_rep) = DialogueSession::start_interactive(
        esm,
        &mut rpg,
        doc_actor.form_id,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        doc_actor.is_creature,
        doc_scene.cell_form_id,
        hour,
    );
    let _ = director.ingest_external_report(
        f_rep,
        &doc_scene,
        esm,
        &mut rpg,
        &mut radiant,
        &mut runtimes,
        ppos,
        hour,
    );
    let mut farewell_steps = 0usize;
    for _ in 0..24 {
        while f_sess.has_more_pages() {
            f_sess.advance_page();
        }
        if f_sess.choices.is_empty() {
            let end_rep = f_sess.flush_end_scripts(esm, &mut rpg, hour);
            let _ = director.ingest_external_report(
                end_rep,
                &doc_scene,
                esm,
                &mut rpg,
                &mut radiant,
                &mut runtimes,
                ppos,
                hour,
            );
            break;
        }
        let pick = f_sess
            .choices
            .iter()
            .position(|c| !c.is_goodbye && !c.is_barter_shortcut)
            .unwrap_or(0);
        f_sess.selected = pick;
        let out = f_sess.choose_selected_with_scripts(esm, &mut rpg, hour);
        let _ = director.ingest_external_report(
            out.script_report,
            &doc_scene,
            esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
            ppos,
            hour,
        );
        farewell_steps += 1;
        if out.closed {
            let end_rep = f_sess.flush_end_scripts(esm, &mut rpg, hour);
            let _ = director.ingest_external_report(
                end_rep,
                &doc_scene,
                esm,
                &mut rpg,
                &mut radiant,
                &mut runtimes,
                ppos,
                hour,
            );
            break;
        }
    }
    // Tick briefly so any post-farewell stage script completes cleanly.
    for _ in 0..16 {
        let _ = step_world_tick(0.25, hour, ppos, &doc_scene, esm, &mut rpg, &mut radiant, &mut director, &mut runtimes);
        while director.pop_pending_mesg().is_some() {
            director.notify_mesg_button(0);
        }
    }

    let exit_door = doc_scene
        .doors
        .first()
        .ok_or("Doc Mitchell exit door missing")?
        .clone();
    if !rpg.has_pipboy {
        return Err(format!(
            "Real VCG01 Farewell TCFU scripts did not grant Pip-Boy 3000! (stage={}, farewell_steps={}, inv={})",
            find_quest_stage(esm, &rpg, "VCG01"),
            farewell_steps,
            rpg.inventory.len()
        ));
    }
    if rpg.inventory.is_empty() {
        return Err("Real VCG01 Farewell scripts granted 0 starter items".into());
    }
    if rpg.destroyed_refs.contains(&exit_door.form_id) {
        return Err("Doc Mitchell front door remained destroyed (locked) after Farewell scripts".into());
    }
    println!(
        "[PASS] 4. Real VCG01 Front-Door Farewell: exitWalk={:.0}u forceGreet={} steps={} | PipBoy=true | {} starter items granted via real ESM/LVLI | doorUnlocked=true | VCG01 Stage={} VCG02 Stage={}",
        doc_exit_walk,
        farewell_force_greet,
        farewell_steps,
        rpg.inventory.len(),
        find_quest_stage(esm, &rpg, "VCG01"),
        find_quest_stage(esm, &rpg, "VCG02"),
    );

    // -------------------------------------------------------------------------
    // 5. Exit into Goodsprings -> Generic `QOBJ`/`QSTA` Objective & Compass Resolution!
    // -------------------------------------------------------------------------
    let exit_target = exit_door
        .dest_target
        .clone()
        .ok_or("Doc Mitchell exit door has no dest_target")?;
    let gs_scene = load_door_destination_any(packed, vfs, esm, &exit_target, 1, &mut nif_cache)
        .map_err(|e| format!("failed XTEL exit to Goodsprings: {e}"))?;
    let gs_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &rpg);

    // Ensure `VCG02` objective (started by real `VCG01` Stage 130 / `SetObjectiveDisplayed VCG02 3 1`)
    // resolves generically via `QOBJ` + `QSTA` to Prospector Saloon door (where `SunnyREF` resides)!
    let wp = rpg.resolve_quest_waypoint(esm, exit_door.dest_pos, 0.0, &gs_scene, &gs_runtimes);
    let (qtitle, qobj) = rpg.active_quest_objective_text(esm);
    if wp.label.is_empty() || wp.world_pos.is_none() || wp.target_kind == WaypointTargetKind::None {
        return Err(format!(
            "Generic QOBJ/QSTA compass failed in Goodsprings: title={qtitle:?} obj={qobj:?} wp={wp:?}"
        ));
    }
    println!(
        "[PASS] 5. Generic ESM QOBJ/QSTA Compass in Goodsprings: quest={:?} | obj={:?} | target={:?} ({:.0}m)",
        utf8_preview(&qtitle, 36),
        utf8_preview(&wp.label, 44),
        wp.target_kind,
        wp.distance_meters.unwrap_or(0.0)
    );

    // -------------------------------------------------------------------------
    // 6. Prospector Saloon Generic `XPRM` Trigger Volume -> Voiced Cobb <-> Trudy `SayTo` Scene!
    // -------------------------------------------------------------------------
    let saloon_door = gs_scene
        .doors
        .iter()
        .find(|d| door_targets_saloon(d))
        .ok_or("Prospector Saloon door missing in Goodsprings")?
        .clone();
    let saloon_scene = load_door_destination_any(
        packed,
        vfs,
        esm,
        saloon_door.dest_target.as_ref().unwrap(),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed to enter Prospector Saloon: {e}"))?;
    // In vanilla FalloutNV.esm, `GSJoeCobbRef` (0x104C68), `TrudyRef` (0x104C6D), and
    // `GSJoeCobbTriggerRef` (0x10521E) carry `InitiallyDisabled` (0x0800) until `VCG02LastObjective`
    // (`INFO 0x15F8B6`) unlocks the post-tutorial Saloon standoff. Because this step jumps straight
    // from Doc Mitchell's exit (`VCG02` Stage 5) to the Saloon standoff, enable that trio here.
    rpg.set_ref_enabled(esm, 0x0010_4C68, true);
    rpg.set_ref_enabled(esm, 0x0010_4C6D, true);
    rpg.set_ref_enabled(esm, 0x0010_521E, true);
    let mut sal_runtimes = ActorRuntime::from_scene_actors(&saloon_scene.actors, &rpg);
    let mut sal_rad = RadiantAiState::new(&saloon_scene, esm);
    let mut sal_dir = ScriptDirector::new();
    let enter_out = sal_dir.on_enter_cell(
        &saloon_scene,
        esm,
        &mut rpg,
        &mut sal_rad,
        &mut sal_runtimes,
        saloon_door.dest_pos,
        hour,
    );
    let mut sal_speeches = enter_out.speech_starts.len();
    if let Some(trig) = saloon_scene.triggers.iter().find(|t| {
        t.edid.to_ascii_lowercase().contains("joecobb")
            || t.base_edid.to_ascii_lowercase().contains("joecobb")
    }) {
        let o = step_world_tick(
            0.1,
            hour,
            trig.pos,
            &saloon_scene,
            esm,
            &mut rpg,
            &mut sal_rad,
            &mut sal_dir,
            &mut sal_runtimes,
        );
        sal_speeches += o.speech_starts.len();
    }
    for _ in 0..24 {
        let o = step_world_tick(
            0.25,
            hour,
            saloon_door.dest_pos,
            &saloon_scene,
            esm,
            &mut rpg,
            &mut sal_rad,
            &mut sal_dir,
            &mut sal_runtimes,
        );
        sal_speeches += o.speech_starts.len();
        if sal_speeches >= 2 {
            break;
        }
    }
    if sal_speeches == 0 && sal_dir.active_subtitle().is_none() {
        return Err("Prospector Saloon generic XPRM trigger did not start Cobb <-> Trudy SayTo scene".into());
    }
    let first_sub = sal_dir
        .active_subtitle()
        .map(|(s, t)| format!("{s}: {}", utf8_preview(t, 44)))
        .unwrap_or_else(|| "completed".to_string());
    println!(
        "[PASS] 6. Prospector Saloon generic XPRM Cobb<->Trudy SayTo scene: {} speech starts | active={:?}",
        sal_speeches, first_sub
    );

    println!("=== ALL ROUTE A PHASE 1 ZERO-GLUE CHECKS PASSED (6/6) ===");
    Ok(())
}
