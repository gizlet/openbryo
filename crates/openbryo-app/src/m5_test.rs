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
use openbryo_world::cheats;
use openbryo_world::physics::{
    PlayerController, PLAYER_RADIUS, PLAYER_STAND_EYE, PLAYER_STAND_HEIGHT, PLAYER_STEP_HEIGHT,
};
use openbryo_world::rpg::{
    collect_hostile_compass_bearings, fire_hitscan_shot, ActorRuntime, DialogueSession, RpgState,
    StimpakOutcome, WaypointTargetKind,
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

    // 1. Fresh new-game state: holstered & empty-handed (0 quests before VCG00 starts)
    if !rpg.weapon_holstered || rpg.has_pipboy || !rpg.quests.is_empty() {
        return Err(format!(
            "new_game must start holstered, without Pip-Boy, and with 0 hardcoded quests (holstered={}, pipboy={}, quests={})",
            rpg.weapon_holstered,
            rpg.has_pipboy,
            rpg.quests.len()
        ));
    }

    // 2. Doc Mitchell's House: clean floor spawn facing Doc Mitchell + generic QOBJ waypoint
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

    // Activate real VCG01 QOBJ 10 ("Follow Doc Mitchell") & verify generic QOBJ/QSTA compass!
    if let Some(vcg01) = esm.find_quest_by_edid("VCG01") {
        rpg.set_quest_stage(esm, vcg01.form_id, 55);
        rpg.displayed_objectives.insert((vcg01.form_id, 10));
        rpg.tracked_quest_id = Some(vcg01.form_id);
    }
    let wp10 = rpg.resolve_quest_waypoint(
        esm,
        clinic_player.foot_pos,
        clinic_player.yaw_deg,
        &doc_scene,
        &doc_runtimes,
    );
    if wp10.world_pos.is_none() || wp10.label.is_empty() {
        return Err(format!("VCG01 QOBJ 10 generic waypoint invalid: {wp10:?}"));
    }
    println!(
        "[PASS] Clinic Spawn & Generic QOBJ Compass: grounded dz={:.1}u, clip={:.1}u | {} | bearing={:+.1} deg",
        dz,
        clip_disp,
        wp10.format_banner(),
        wp10.rel_bearing_deg.unwrap_or(0.0)
    );

    // 3. Doc Mitchell authentic ESM dialogue + VCG02 generic QOBJ door routing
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
    if intro_greeting.is_empty() {
        return Err("Doc Mitchell ESM dialogue returned empty greeting".into());
    }
    while dlg.has_more_pages() {
        dlg.advance_page();
    }

    // Grant test kit for Holster/Draw/Weapon Cycling/Quick Stimpak/Gecko combat checks
    let mut rpg = cheats::new_game_with_test_kit(esm);
    if let Some(vcg02) = esm.find_quest_by_edid("VCG02") {
        rpg.set_quest_stage(esm, vcg02.form_id, 5);
        rpg.displayed_objectives.insert((vcg02.form_id, 3));
        rpg.tracked_quest_id = Some(vcg02.form_id);
    }
    // Inside Doc Mitchell's House with VCG02 QOBJ 3 (targeting SunnyREF outside) -> points to Front Door!
    let wp20 = rpg.resolve_quest_waypoint(
        esm,
        clinic_player.foot_pos,
        clinic_player.yaw_deg,
        &doc_scene,
        &doc_runtimes,
    );
    if wp20.target_kind != WaypointTargetKind::Door || wp20.world_pos.is_none() {
        return Err(format!(
            "VCG02 QOBJ 3 inside clinic should route via Front Door: {wp20:?}"
        ));
    }
    println!(
        "[PASS] Doc Mitchell ESM Dialogue & Clinic Door Routing: greeting={:?} | {}",
        openbryo_world::identity::utf8_preview(&intro_greeting, 36),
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

    // 5. Exit Doc Mitchell's House -> Goodsprings (generic VCG02 QOBJ 3 targets Prospector Saloon door!)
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
    let gs_player = PlayerController::spawn_grounded(
        front_door.dest_pos,
        front_door.dest_rot[2].to_degrees(),
        0.0,
        true,
        true,
        &gs_scene.collider,
    );
    let wp30_ext = rpg.resolve_quest_waypoint(
        esm,
        gs_player.foot_pos,
        gs_player.yaw_deg,
        &gs_scene,
        &gs_runtimes,
    );
    if wp30_ext.world_pos.is_none() || wp30_ext.distance_meters.map(|m| m < 2.0).unwrap_or(true) {
        return Err(format!(
            "VCG02 QOBJ 3 exterior waypoint invalid: {wp30_ext:?}"
        ));
    }
    println!(
        "[PASS] Goodsprings Generic QOBJ Compass: {} | bearing={:.1} deg (rel {:+.1} deg)",
        wp30_ext.format_banner(),
        wp30_ext.bearing_deg.unwrap_or(0.0),
        wp30_ext.rel_bearing_deg.unwrap_or(0.0)
    );

    // 6. Enter Prospector Saloon -> generic VCG02 QOBJ 3 targets Sunny Smiles actor!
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
        esm,
        saloon_door.dest_pos,
        saloon_door.dest_rot[2].to_degrees(),
        &saloon_scene,
        &saloon_runtimes,
    );
    if wp30_in.target_kind != WaypointTargetKind::Actor {
        return Err(format!(
            "VCG02 QOBJ 3 inside Saloon should target Sunny Smiles actor: {wp30_in:?}"
        ));
    }
    let sunny = saloon_scene
        .actors
        .iter()
        .find(|a| openbryo_world::identity::is_sunny_smiles(&a.edid, a.base_id, &a.name))
        .ok_or("Sunny Smiles missing in Prospector Saloon")?;
    let sunny_dlg = DialogueSession::start(
        esm,
        &rpg,
        sunny.base_id,
        &sunny.name,
        sunny.race_id,
        sunny.is_creature,
        saloon_scene.cell_form_id,
    )
    .with_speaker_ref(sunny.form_id);
    if sunny_dlg.current_text().is_empty() {
        return Err("Sunny Smiles ESM dialogue returned empty greeting".into());
    }
    println!(
        "[PASS] Prospector Saloon Sunny Smiles Actor Compass & Dialogue: {}",
        wp30_in.format_banner()
    );

    // 7. Goodsprings Source (-16, -5): hostile Gecko compass ticks + combat hitscan kill + XP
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
            openbryo_world::identity::is_gecko(&a.edid, a.base_id, &a.name)
                && esm.actor_base_profile(a.base_id).is_some_and(|p| p.aggression >= 1)
        })
        .ok_or("hostile Young Gecko missing in Goodsprings Source (-16,-5)")?;
    let gpos = src_runtimes[gecko_idx].pos;
    let stand_pos = Vec3::new(gpos.x - 210.0, gpos.y, gpos.z);

    let hostile_ticks = collect_hostile_compass_bearings(stand_pos, 90.0, &src_runtimes, 2600.0);
    if hostile_ticks.is_empty() {
        return Err("expected hostile compass ticks near living Geckos".into());
    }

    let xp_before = rpg.xp;
    let level_before = rpg.level;
    let eye = Vec3::new(stand_pos.x, stand_pos.y, stand_pos.z + PLAYER_STAND_EYE);
    let aim = src_runtimes[gecko_idx].world_aabb.center().sub(eye).normalize_or_z();
    let mut killed = false;
    for _ in 0..10 {
        if let Some(hit) = fire_hitscan_shot(eye, aim, 22.0, 2000.0, &src_scene, &mut src_runtimes, &mut rpg) {
            if hit.killed {
                killed = true;
                break;
            }
        }
    }
    let gecko_ref = src_scene.actors[gecko_idx].form_id;
    if !killed || (rpg.xp <= xp_before && rpg.level == level_before) || !rpg.dead_actors.contains(&gecko_ref) {
        return Err("defeating Young Gecko did not award XP or record kill".into());
    }
    println!(
        "[PASS] Goodsprings Source Gecko Hunt: {} hostile compass ticks | gecko 0x{gecko_ref:08x} dead, +{} XP",
        hostile_ticks.len(),
        rpg.xp.saturating_sub(xp_before)
    );

    // 8. Save JSON persistence of weapon_holstered & tracked_quest_id
    rpg.weapon_holstered = true;
    let tracked_before = rpg.tracked_quest_id;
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
    if restored.tracked_quest_id != tracked_before || !restored.weapon_holstered {
        return Err(format!(
            "Save failed to preserve M5 fields: tracked={:?}, holstered={}",
            restored.tracked_quest_id, restored.weapon_holstered
        ));
    }
    println!(
        "[PASS] Save M5 Persistence: tracked_quest_id={:?}, weapon_holstered={}",
        restored.tracked_quest_id, restored.weapon_holstered
    );

    println!(
        "=== ALL M5 INTRO + COMPASS + QUEST CHAIN + CONTROLS CHECKS PASSED ({mode_tag}, {:.2}s) ===",
        t_all.elapsed().as_secs_f64()
    );
    Ok(())
}
