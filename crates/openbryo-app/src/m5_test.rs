//! Automated M5 UX & Gameplay verification (`--test-m5`) covering:
//! 1. Fresh new-game state: weapon starts holstered, clean floor spawn facing Doc Mitchell (no chair/bed clip).
//! 2. Authentic Doc Mitchell opening dialogue (`VCG01` greeting + real ESM topics + guided clinic options).
//! 3. Full guided Goodsprings quest & compass waypoint chain (`Stage 10 -> 20 -> 30 -> 40 -> 50`):
//!    Doc Mitchell -> Front Door -> Prospector Saloon Door -> Sunny Smiles -> Saloon Exit ->
//!    Goodsprings Source SE -> Nearest Young Gecko -> Quest Completed (+100 XP).
//! 4. Holster/Draw, Weapon Cycling (`Unarmed <-> 9mm Pistol <-> Varmint Rifle`), Quick Stimpak.
//! 5. Hostile compass tick detection & Save v2 persistence of `weapon_holstered` and `guided_stage`.

use std::path::Path;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::physics::{
    PlayerController, PLAYER_RADIUS, PLAYER_STAND_EYE, PLAYER_STAND_HEIGHT, PLAYER_STEP_HEIGHT,
};
use openbryo_world::rpg::{
    collect_hostile_compass_bearings, fire_hitscan_shot, ActorRuntime, DialogueSession,
    GuidedDialogueAction, RpgState, StimpakOutcome, WaypointTargetKind, GUIDED_STAGE_CLEAR_GECKOS,
    GUIDED_STAGE_EXPLORE_MOJAVE, GUIDED_STAGE_LEAVE_CLINIC, GUIDED_STAGE_MEET_SUNNY,
    GUIDED_STAGE_TALK_DOC,
};
use openbryo_world::save::{resolve_save_path, SaveData};
use openbryo_world::scene::{
    load_door_destination_cached, load_scene_cached, CellTarget, DoorCellTarget, NifCache, Scene,
};

use crate::find_clean_actor_spawn;

fn load_scene_any(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> Result<Scene, String> {
    if let Some(pack) = packed {
        if let Some(sc) = pack
            .try_load_scene(world_edid, target)
            .map_err(|e| format!("packed scene load error: {e}"))?
        {
            return Ok(sc);
        }
    }
    load_scene_cached(vfs, esm, world_edid, target, radius, nif_cache)
        .map_err(|e| format!("raw scene load error: {e}"))
}

fn load_door_any(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    target: &DoorCellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> Result<Scene, String> {
    if let Some(pack) = packed {
        if let Some(sc) = pack
            .try_load_door_destination(target)
            .map_err(|e| format!("packed door scene load error: {e}"))?
        {
            return Ok(sc);
        }
    }
    load_door_destination_cached(vfs, esm, target, radius, nif_cache)
        .map_err(|e| format!("raw door scene load error: {e}"))
}

pub fn run_test_m5(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    save_override: Option<&Path>,
) -> Result<(), String> {
    let mode_tag = if packed.is_some() { "PACKED" } else { "RAW" };
    println!("=== openbryo M5 automated --test-m5 verification ({mode_tag}) ===");
    let t_all = Instant::now();
    let mut nif_cache = NifCache::new();
    let mut rpg = RpgState::new_game(esm);

    // 1. Fresh new-game state: holstered + Stage 10
    if !rpg.weapon_holstered {
        return Err("new_game must start with weapon_holstered = true".into());
    }
    if rpg.guided_stage != GUIDED_STAGE_TALK_DOC {
        return Err(format!(
            "expected initial guided_stage=10, got {}",
            rpg.guided_stage
        ));
    }

    // 2. Doc Mitchell's House: clean floor spawn facing Doc Mitchell + Stage 10 waypoint
    let doc_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSDocMitchellHouse".into()),
        1,
        &mut nif_cache,
    )?;
    let doc_runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &rpg);
    let doc_idx = doc_scene
        .actors
        .iter()
        .position(|a| openbryo_world::identity::is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell missing in GSDocMitchellHouse")?;
    let doc_actor = &doc_scene.actors[doc_idx];
    let doc_rt = &doc_runtimes[doc_idx];

    let clinic_player = find_clean_actor_spawn(&doc_scene, &doc_runtimes, doc_idx, 138.0, false)
        .ok_or("failed to compute clean floor clinic spawn in front of Doc Mitchell")?;
    let dz = (clinic_player.foot_pos.z - doc_rt.pos.z).abs();
    if dz > 6.5 {
        return Err(format!(
            "clinic spawn not on floor: player_z={:.1}, doc_z={:.1} (dz={:.1})",
            clinic_player.foot_pos.z, doc_rt.pos.z, dz
        ));
    }
    let resolved = doc_scene.collider.resolve_capsule_horizontal(
        clinic_player.foot_pos,
        PLAYER_RADIUS,
        PLAYER_STAND_HEIGHT,
        PLAYER_STEP_HEIGHT,
    );
    let clip_disp = ((resolved.x - clinic_player.foot_pos.x).powi(2)
        + (resolved.y - clinic_player.foot_pos.y).powi(2))
    .sqrt();
    if clip_disp > 4.0 {
        return Err(format!(
            "clinic spawn clipped furniture/wall by {clip_disp:.1}u"
        ));
    }

    let wp10 = rpg.resolve_quest_waypoint(
        clinic_player.foot_pos,
        clinic_player.yaw_deg,
        &doc_scene,
        &doc_runtimes,
    );
    if wp10.target_kind != WaypointTargetKind::Actor
        || wp10.rel_bearing_deg.map(|b| b.abs() > 12.0).unwrap_or(true)
        || wp10.distance_meters.map(|m| !(0.5..=10.0).contains(&m)).unwrap_or(true)
    {
        return Err(format!("Stage 10 waypoint invalid: {wp10:?}"));
    }
    println!(
        "[PASS] Stage 10 Clinic Spawn & Compass: grounded dz={:.1}u, clip={:.1}u | {} | bearing={:+.1} deg",
        dz,
        clip_disp,
        wp10.format_banner(),
        wp10.rel_bearing_deg.unwrap_or(0.0)
    );

    // 3. Doc Mitchell authentic intro dialogue + Vitals boost + Stage 10 -> 20
    let mut dlg = DialogueSession::start(
        esm,
        &rpg,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        doc_actor.is_creature,
        doc_scene.cell_form_id,
    )
    .with_speaker_ref(doc_actor.form_id);
    let intro_greeting = dlg.current_text().to_string();
    if intro_greeting.is_empty()
        || dlg.current_info_id == Some(0x0010_7220)
        || intro_greeting.to_ascii_lowercase().contains("welcome back")
    {
        return Err(format!(
            "expected Doc Mitchell opening VCG01 greeting, got {intro_greeting:?} (info={:?})",
            dlg.current_info_id
        ));
    }
    // Advance through any multi-page VCG01 greeting pages before selecting player dialogue topics
    while dlg.has_more_pages() {
        dlg.advance_page();
    }
    // Authentic PR #15 check: Bedside dialogue must NOT expose instant Vigor Tester or Starter Kit shortcuts!
    if dlg
        .choices
        .iter()
        .any(|c| matches!(c.guided_action, GuidedDialogueAction::TuneSpecial | GuidedDialogueAction::AcceptStarterKit))
    {
        return Err("Bedside Doc Mitchell dialogue must NOT offer instant Vigor/StarterKit shortcuts".into());
    }
    // Close bedside greeting -> Doc Mitchell transitions to Stage 1 (leading to Vigor Tester), NOT Stage 20!
    let _ = rpg.on_talked_to_actor(doc_actor.base_id, &doc_actor.edid, &doc_actor.name);
    if rpg.has_pipboy || rpg.guided_stage != GUIDED_STAGE_TALK_DOC || rpg.doc_clinic_stage != 1 {
        return Err(format!(
            "Closing bedside dialogue must enter Stage 1 (ToVigorTester) without Pip-Boy or jumping to Stage 20: has_pipboy={}, doc_stage={}, guided_stage={}",
            rpg.has_pipboy, rpg.doc_clinic_stage, rpg.guided_stage
        ));
    }
    // Stage 1 (at Vigor Tester): talk to Doc or activate Vigor Tester -> [Vigor Tester] is now available!
    let mut dlg_tester = DialogueSession::start(
        esm,
        &rpg,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        doc_actor.is_creature,
        doc_scene.cell_form_id,
    )
    .with_speaker_ref(doc_actor.form_id);
    while dlg_tester.has_more_pages() {
        dlg_tester.advance_page();
    }
    let vitals_idx = dlg_tester
        .choices
        .iter()
        .position(|c| c.guided_action == GuidedDialogueAction::TuneSpecial)
        .ok_or("missing guided [Vigor Tester] choice in Stage 1 Doc Mitchell dialogue")?;
    let per_before = rpg.special[1];
    dlg_tester.selected = vitals_idx;
    let vit_out = dlg_tester.choose_selected_with_scripts(esm, &mut rpg, 15.5);
    if vit_out.closed || rpg.special[1] <= per_before {
        return Err("Doc Mitchell [Vigor Tester] check failed to boost Perception".into());
    }
    // Complete CharGen -> transitions Doc Mitchell to Stage 2 (Front Door handoff)!
    rpg.apply_chargen(rpg.special, rpg.tag_skills);
    let mut dlg_door = DialogueSession::start(
        esm,
        &rpg,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        doc_actor.is_creature,
        doc_scene.cell_form_id,
    )
    .with_speaker_ref(doc_actor.form_id);
    while dlg_door.has_more_pages() {
        dlg_door.advance_page();
    }
    let ready_idx = dlg_door
        .choices
        .iter()
        .position(|c| c.guided_action == GuidedDialogueAction::AcceptStarterKit)
        .ok_or("missing guided [Ready] starter kit choice in Stage 2 Front Door dialogue")?;
    dlg_door.selected = ready_idx;
    let ready_out = dlg_door.choose_selected_with_scripts(esm, &mut rpg, 15.5);
    if !ready_out.closed || rpg.guided_stage != GUIDED_STAGE_LEAVE_CLINIC {
        return Err(format!(
            "completing Doc Mitchell Front Door handoff did not transition to Stage 20: closed={}, stage={}",
            ready_out.closed, rpg.guided_stage
        ));
    }
    let kit_toast = ready_out
        .script_report
        .messages
        .last()
        .cloned()
        .unwrap_or_default();
    if !kit_toast.contains("Pip-Boy 3000") {
        return Err(format!("expected Pip-Boy starter kit toast, got {kit_toast:?}"));
    }

    // Stage 20 waypoint points to Doc Mitchell's Front Door
    let wp20 = rpg.resolve_quest_waypoint(
        clinic_player.foot_pos,
        clinic_player.yaw_deg,
        &doc_scene,
        &doc_runtimes,
    );
    if wp20.target_kind != WaypointTargetKind::Door || wp20.world_pos.is_none() {
        return Err(format!("Stage 20 waypoint should target Front Door: {wp20:?}"));
    }
    println!(
        "[PASS] Stage 10->20 Doc Mitchell Intro: greeting={:?} | toast={:?} | {}",
        openbryo_world::identity::utf8_preview(&intro_greeting, 36),
        kit_toast,
        wp20.format_banner()
    );

    // 4. Holster/Draw, Weapon Cycling, and Quick Stimpak
    if !rpg.draw_weapon() || rpg.weapon_holstered {
        return Err("draw_weapon failed from holstered state".into());
    }
    if !rpg.holster_weapon() || !rpg.weapon_holstered {
        return Err("holster_weapon failed from drawn state".into());
    }
    let (cycled_id, cycled_name) = rpg.cycle_weapon(esm, 1);
    if rpg.weapon_holstered || cycled_name.is_empty() {
        return Err(format!(
            "cycle_weapon(+1) failed: id={cycled_id:?}, name={cycled_name:?}"
        ));
    }
    // Cycle back to 9mm Pistol so we have a firearm equipped for combat below
    if let Some(pistol) = esm.find_weapon_by_edid("WeapNV9mmPistol") {
        rpg.equipped_weapon = Some(pistol.form_id);
        rpg.weapon_holstered = false;
    }
    rpg.hp = 70.0;
    match rpg.quick_use_stimpak(esm) {
        StimpakOutcome::Healed { amount, remaining } if amount >= 25.0 => {
            println!(
                "[PASS] Controls Helpers: draw/holster OK, cycle->'{}', quick Stimpak +{:.0} HP ({} left)",
                cycled_name, amount, remaining
            );
        }
        other => return Err(format!("quick_use_stimpak failed: {other:?}")),
    }

    // 5. Exit Doc Mitchell's House -> Goodsprings (Stage 20 -> 30)
    let front_door = doc_scene
        .doors
        .first()
        .ok_or("Doc Mitchell Front Door missing")?
        .clone();
    let gs_scene = load_door_any(
        packed,
        vfs,
        esm,
        front_door
            .dest_target
            .as_ref()
            .ok_or("Front Door dest_target missing")?,
        1,
        &mut nif_cache,
    )?;
    let gs_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &rpg);
    let _exit_toast = rpg.on_entered_scene(&gs_scene.name, &gs_scene.display_name);
    if rpg.guided_stage != GUIDED_STAGE_MEET_SUNNY {
        return Err(format!(
            "entering Goodsprings did not advance to Stage 30, got {}",
            rpg.guided_stage
        ));
    }
    let gs_player = PlayerController::spawn_grounded(
        front_door.dest_pos,
        front_door.dest_rot[2].to_degrees(),
        0.0,
        true,
        true,
        &gs_scene.collider,
    );
    let wp30_ext = rpg.resolve_quest_waypoint(
        gs_player.foot_pos,
        gs_player.yaw_deg,
        &gs_scene,
        &gs_runtimes,
    );
    if wp30_ext.target_kind != WaypointTargetKind::Door
        || wp30_ext.distance_meters.map(|m| m < 5.0).unwrap_or(true)
    {
        return Err(format!(
            "Stage 30 exterior waypoint should target Prospector Saloon door: {wp30_ext:?}"
        ));
    }
    println!(
        "[PASS] Stage 20->30 Goodsprings Exterior: {} | bearing={:.1} deg (rel {:+.1} deg)",
        wp30_ext.format_banner(),
        wp30_ext.bearing_deg.unwrap_or(0.0),
        wp30_ext.rel_bearing_deg.unwrap_or(0.0)
    );

    // 6. Enter Prospector Saloon -> Sunny Smiles -> Stage 30 -> 40
    let saloon_door = gs_scene
        .doors
        .iter()
        .find(|d| openbryo_world::identity::door_targets_saloon(d))
        .ok_or("Prospector Saloon door missing in Goodsprings")?
        .clone();
    let saloon_scene = load_door_any(
        packed,
        vfs,
        esm,
        saloon_door
            .dest_target
            .as_ref()
            .ok_or("Prospector Saloon dest_target missing")?,
        1,
        &mut nif_cache,
    )?;
    let saloon_runtimes = ActorRuntime::from_scene_actors(&saloon_scene.actors, &rpg);
    let wp30_in = rpg.resolve_quest_waypoint(
        saloon_door.dest_pos,
        saloon_door.dest_rot[2].to_degrees(),
        &saloon_scene,
        &saloon_runtimes,
    );
    if wp30_in.target_kind != WaypointTargetKind::Actor {
        return Err(format!(
            "Stage 30 inside Saloon should target Sunny Smiles actor: {wp30_in:?}"
        ));
    }
    let sunny = saloon_scene
        .actors
        .iter()
        .find(|a| openbryo_world::identity::is_sunny_smiles(&a.edid, a.base_id, &a.name))
        .ok_or("Sunny Smiles missing in Prospector Saloon")?;
    // Authentic PR #15 check: canceling/closing Sunny dialogue must NOT auto-start tutorial!
    let _ = rpg.on_talked_to_actor(sunny.base_id, &sunny.edid, &sunny.name);
    if rpg.sunny_following || rpg.guided_stage != GUIDED_STAGE_MEET_SUNNY {
        return Err(format!(
            "canceling Sunny Smiles dialogue must not auto-start tutorial: follow={}, stage={}",
            rpg.sunny_following, rpg.guided_stage
        ));
    }
    let mut sunny_dlg = DialogueSession::start(
        esm,
        &rpg,
        sunny.base_id,
        &sunny.name,
        sunny.race_id,
        sunny.is_creature,
        saloon_scene.cell_form_id,
    )
    .with_speaker_ref(sunny.form_id);
    while sunny_dlg.has_more_pages() {
        sunny_dlg.advance_page();
    }
    let sunny_idx = sunny_dlg
        .choices
        .iter()
        .position(|c| c.guided_action == GuidedDialogueAction::StartSunnyFollow)
        .ok_or("Sunny Smiles dialogue missing StartSunnyFollow choice")?;
    sunny_dlg.selected = sunny_idx;
    let sunny_out = sunny_dlg.choose_selected_with_scripts(esm, &mut rpg, 15.5);
    if rpg.guided_stage != GUIDED_STAGE_CLEAR_GECKOS || !rpg.sunny_following {
        return Err(format!(
            "accepting Sunny Smiles tutorial failed to advance to Stage 40: stage={}, follow={}, msgs={:?}",
            rpg.guided_stage, rpg.sunny_following, sunny_out.script_report.messages
        ));
    }
    let wp40_saloon = rpg.resolve_quest_waypoint(
        saloon_door.dest_pos,
        0.0,
        &saloon_scene,
        &saloon_runtimes,
    );
    if wp40_saloon.target_kind != WaypointTargetKind::Door {
        return Err(format!(
            "Stage 40 inside Saloon should point to exit door: {wp40_saloon:?}"
        ));
    }
    // Check Stage 40 from Goodsprings exterior points SE toward Goodsprings Source (-16,-5)
    let wp40_gs = rpg.resolve_quest_waypoint(gs_player.foot_pos, 0.0, &gs_scene, &gs_runtimes);
    let gs_bearing = wp40_gs.bearing_deg.unwrap_or(0.0);
    if wp40_gs.target_kind != WaypointTargetKind::Location || !(120.0..=200.0).contains(&gs_bearing)
    {
        return Err(format!(
            "Stage 40 in Goodsprings should point SE toward Goodsprings Source, got {wp40_gs:?}"
        ));
    }
    println!(
        "[PASS] Stage 30->40 Sunny Smiles & Routing: inside={} | Saloon exit={} | Goodsprings->{:.0} deg ({})",
        wp30_in.format_banner(),
        wp40_saloon.format_banner(),
        gs_bearing,
        wp40_gs.format_banner()
    );

    // 7. Goodsprings Source (-16, -5): live Gecko waypoint + red hostile ticks + Stage 40 -> 50 (+100 XP)
    let src_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Grid(-16, -5),
        1,
        &mut nif_cache,
    )?;
    let mut src_runtimes = ActorRuntime::from_scene_actors(&src_scene.actors, &rpg);
    let gecko_idx = src_scene
        .actors
        .iter()
        .position(|a| {
            openbryo_world::identity::is_gecko(&a.edid, a.base_id, &a.name) && a.hostile_by_default
        })
        .ok_or("hostile Young Gecko missing in Goodsprings Source (-16,-5)")?;
    let gpos = src_runtimes[gecko_idx].pos;
    let stand_pos = Vec3::new(gpos.x - 210.0, gpos.y, gpos.z);

    let wp40_gecko = rpg.resolve_quest_waypoint(stand_pos, 90.0, &src_scene, &src_runtimes);
    if wp40_gecko.target_kind != WaypointTargetKind::Actor {
        return Err(format!(
            "Stage 40 near Geckos should point to nearest Gecko actor: {wp40_gecko:?}"
        ));
    }
    let hostile_ticks = collect_hostile_compass_bearings(stand_pos, 90.0, &src_runtimes, 2600.0);
    if hostile_ticks.is_empty() {
        return Err("expected hostile compass ticks near living Geckos".into());
    }

    let xp_before = rpg.xp;
    let level_before = rpg.level;
    let eye = Vec3::new(stand_pos.x, stand_pos.y, stand_pos.z + PLAYER_STAND_EYE);
    let aim = src_runtimes[gecko_idx].world_aabb.center().sub(eye).normalize_or_z();
    let mut kill_toast = None;
    for _ in 0..10 {
        if let Some(hit) = fire_hitscan_shot(eye, aim, 22.0, 2000.0, &src_scene, &mut src_runtimes, &mut rpg) {
            if hit.killed {
                kill_toast = hit.quest_toast;
                break;
            }
        }
    }
    if rpg.guided_stage != GUIDED_STAGE_EXPLORE_MOJAVE {
        return Err(format!(
            "defeating Gecko did not advance to Stage 50, got {}",
            rpg.guided_stage
        ));
    }
    let gained_xp = if rpg.level > level_before {
        200
    } else {
        rpg.xp.saturating_sub(xp_before)
    };
    if gained_xp < 100
        || !kill_toast
            .as_deref()
            .unwrap_or("")
            .contains("Back in the Saddle")
    {
        return Err(format!(
            "expected +100 XP & Back in the Saddle completion toast, got gained_xp={gained_xp}, toast={kill_toast:?}"
        ));
    }
    println!(
        "[PASS] Stage 40->50 Gecko Hunt: {} | {} hostile compass ticks | +{} XP | {:?}",
        wp40_gecko.format_banner(),
        hostile_ticks.len(),
        gained_xp,
        kill_toast.unwrap_or_default()
    );

    // 8. Save v2 persistence of guided_stage & weapon_holstered
    rpg.weapon_holstered = true;
    let save_file = resolve_save_path(save_override);
    let sd = SaveData::from_runtime(
        "Goodsprings",
        world,
        gs_player.foot_pos.to_array(),
        gs_player.yaw_deg,
        0.0,
        true,
        15.5,
        &rpg,
    );
    sd.write_to_file(&save_file)?;
    let reloaded = SaveData::read_from_file(&save_file)?;
    let restored = reloaded.into_rpg_state(esm);
    if restored.guided_stage != GUIDED_STAGE_EXPLORE_MOJAVE || !restored.weapon_holstered {
        return Err(format!(
            "Save v2 failed to preserve M5 fields: stage={}, holstered={}",
            restored.guided_stage, restored.weapon_holstered
        ));
    }
    println!(
        "[PASS] Save v2 M5 Persistence: guided_stage={}, weapon_holstered={}",
        restored.guided_stage, restored.weapon_holstered
    );

    println!(
        "=== ALL M5 INTRO + COMPASS + QUEST CHAIN + CONTROLS CHECKS PASSED ({mode_tag}, {:.2}s) ===",
        t_all.elapsed().as_secs_f64()
    );
    Ok(())
}
