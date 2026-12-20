//! End-to-end verification suite for PR #14 (`--test-authentic-polish`):
//! Verifies Doc Mitchell clinic bed wake-up POV, real data-driven Pip-Boy Local Map (`NAVM` +
//! buildings + `XTEL` doors + NPCs), `XOWN` crimson-red Stealing (Hidden vs Witnessed,
//! GMST karma and no implicit town reputation), `FURN` Chair Sitting & Bed Sleeping
//! advancing time & shifting Radiant AI `PACK` schedules, interactive tabletop Radios, expressive
//! NPC speaking motion, and pure-Rust `Obvid` intro video container roundtrip — on BOTH Raw `Data/`
//! and Standalone `PackedData` v8!

use std::io::Cursor;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{EsmIndex, FurnitureKind, PACK_TYPE_SLEEP};
use openbryo_formats::math::Vec3;
use openbryo_pack::obvid::{ObvidAudioKind, ObvidReader, ObvidWriter};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::director::REPU_GOODSPRINGS_ID;
use openbryo_world::physics::PlayerController;
use openbryo_world::polish::{
    apply_sleep_or_wait, commit_theft, is_bed_owned, is_container_stealing, is_item_stealing,
    is_world_radio_on, step_speaking_motion, toggle_world_radio, WakeupPovState, LocalMapData,
    TheftOutcome,
};
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{ActorRuntime, RpgState};
use openbryo_world::scene::{CellTarget, NifCache};

use crate::{find_clean_actor_spawn, load_scene_any};

pub fn run_test_authentic_polish(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    let mode_tag = if packed.is_some() {
        "Standalone PackedData v8"
    } else {
        "Raw Data/"
    };
    println!("=== OpenBryo PR #14 Authentic Polish E2E Verification ({mode_tag}) ===");

    let mut nif_cache = NifCache::new();

    // Load starter cells cleanly (works identically on Raw Data/ and PackedData v8)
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
    let store_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSGeneralStore".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading GSGeneralStore: {e}"))?;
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
    let victor_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSShackVictorInt".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("Failed loading GSShackVictorInt: {e}"))?;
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

    let mut rpg = RpgState::new_game(esm);

    // -------------------------------------------------------------------------
    // 1. Clinic Bed Wake-Up POV Sequence (~2.4s: supine +48° -> blink -> standing 0°)
    // -------------------------------------------------------------------------
    let doc_runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &rpg);
    let doc_idx = doc_scene
        .actors
        .iter()
        .position(|a| openbryo_world::identity::is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell missing in GSDocMitchellHouse")?;
    let mut stand_player = find_clean_actor_spawn(&doc_scene, &doc_runtimes, doc_idx, 138.0, false)
        .unwrap_or_else(|| {
            PlayerController::spawn_grounded(
                doc_scene.default_camera.pos,
                doc_scene.default_camera.yaw_deg,
                0.0,
                false,
                true,
                &doc_scene.collider,
            )
        });
    stand_player.pitch_deg = 0.0;

    let mut wakeup = WakeupPovState::from_stand_pose(&doc_scene, &stand_player);
    let s0 = wakeup.sample();
    if (s0.pitch_deg - 48.0).abs() > 0.5 {
        return Err(format!(
            "Clinic wake-up start pitch expected ~+48°, got {:.1}°",
            s0.pitch_deg
        ));
    }
    if s0.eye_pos.z >= stand_player.eye_pos().z - 20.0 {
        return Err(format!(
            "Clinic wake-up bed eye height ({:.1}) should start well below standing ({:.1})",
            s0.eye_pos.z,
            stand_player.eye_pos().z
        ));
    }
    let s_blink = wakeup.tick(0.68);
    if s_blink.eyelid_alpha < 0.70 {
        return Err(format!(
            "Expected waking eyelid blink peak at t=0.68s, got alpha={:.2}",
            s_blink.eyelid_alpha
        ));
    }
    let mut s_end = s_blink;
    for _ in 0..36 {
        s_end = wakeup.tick(0.05);
    }
    if !s_end.finished || s_end.pitch_deg.abs() > 0.5 || s_end.eyelid_alpha > 0.01 {
        return Err(format!(
            "Clinic wake-up did not finish cleanly: finished={} pitch={:.2} alpha={:.2}",
            s_end.finished, s_end.pitch_deg, s_end.eyelid_alpha
        ));
    }
    println!(
        "[PASS] Clinic Bed Wake-Up POV: supine {:.1}° (z={:.1}) -> blink (alpha={:.2}) -> standing {:.1}° (z={:.1}) in 2.4s",
        s0.pitch_deg, s0.eye_pos.z, s_blink.eyelid_alpha, s_end.pitch_deg, s_end.eye_pos.z
    );

    // -------------------------------------------------------------------------
    // 2. Real Data-Driven Pip-Boy Local Map (GSDocMitchellHouse + Goodsprings)
    // -------------------------------------------------------------------------
    let doc_map = LocalMapData::build(
        &doc_scene,
        stand_player.foot_pos,
        stand_player.yaw_deg,
        &doc_runtimes,
        doc_scene.doors.first().map(|d| [d.pos.x, d.pos.y]),
        Some(doc_idx),
    );
    if doc_map.nav_tris.len() <= 20 || doc_map.border_edges.len() <= 10 || doc_map.doors.is_empty() {
        return Err(format!(
            "Doc clinic LocalMap incomplete: polys={} borders={} doors={}",
            doc_map.nav_tris.len(),
            doc_map.border_edges.len(),
            doc_map.doors.len()
        ));
    }

    let gs_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &rpg);
    let gs_map = LocalMapData::build(
        &gs_scene,
        gs_scene.default_camera.pos,
        gs_scene.default_camera.yaw_deg,
        &gs_runtimes,
        gs_scene.doors.first().map(|d| [d.pos.x, d.pos.y]),
        None,
    );
    if gs_map.nav_tris.len() <= 20 || gs_map.doors.is_empty() || gs_map.buildings.is_empty() {
        return Err(format!(
            "Goodsprings LocalMap incomplete: polys={} doors={} buildings={}",
            gs_map.nav_tris.len(),
            gs_map.doors.len(),
            gs_map.buildings.len()
        ));
    }
    println!(
        "[PASS] Pip-Boy Local Map: Doc Clinic ({} polys, {} walls, {} doors, {} NPCs) | Goodsprings ({} polys, {} walls, {} buildings, {} doors, {} NPCs)",
        doc_map.nav_tris.len(),
        doc_map.border_edges.len(),
        doc_map.doors.len(),
        doc_map.npcs.len(),
        gs_map.nav_tris.len(),
        gs_map.border_edges.len(),
        gs_map.buildings.len(),
        gs_map.doors.len(),
        gs_map.npcs.len(),
    );

    // -------------------------------------------------------------------------
    // 3. XOWN Red-Text Stealing (Hidden vs Witnessed + Goodsprings REPU Infamy)
    // -------------------------------------------------------------------------
    let mut store_runtimes = ActorRuntime::from_scene_actors(&store_scene.actors, &rpg);
    let chet_idx = store_scene
        .actors
        .iter()
        .position(|a| openbryo_world::identity::is_chet(&a.edid, a.base_id, &a.name))
        .ok_or("Chet missing in GSGeneralStore")?;

    let owned_item = store_scene
        .world_items
        .iter()
        .find(|it| is_item_stealing(it, &store_scene, &store_runtimes))
        .ok_or("Expected at least one XOWN owned loose item in GSGeneralStore")?;
    let owned_cont = store_scene
        .containers
        .iter()
        .find(|c| is_container_stealing(c, &store_scene, &store_runtimes))
        .ok_or("Expected at least one XOWN owned container in GSGeneralStore")?;

    // Doc Mitchell's House items remain free to take (authentic FNV exception)
    if let Some(clinic_item) = doc_scene.world_items.first() {
        if is_item_stealing(clinic_item, &doc_scene, &doc_runtimes) {
            return Err(format!(
                "Doc Mitchell clinic item '{}' should be permitted, not stealing!",
                clinic_item.name
            ));
        }
    }

    // Case A: Stealing while Hidden (far / sneaking out of sight) -> 0 infamy
    let chet_saved_pos = store_runtimes[chet_idx].pos;
    store_runtimes[chet_idx].pos = Vec3::new(chet_saved_pos.x + 1200.0, chet_saved_pos.y, chet_saved_pos.z);
    let infamy_0 = rpg
        .reputations
        .get(&REPU_GOODSPRINGS_ID)
        .map(|&(_, inf)| inf)
        .unwrap_or(0.0);
    let karma = |state: &RpgState| state.script_locals.get(&(0x14, 0xFF20)).copied().unwrap_or_default();
    let start_karma = karma(&rpg);
    let penalty = esm.gmst_float("fKarmaModStealing", 0.0);
    let hidden_out = commit_theft(
        esm, owned_item.owner_id,
        &owned_item.name,
        true,
        owned_item.pos,
        Vec3::new(owned_item.pos.x, owned_item.pos.y, owned_item.pos.z + 64.0),
        &store_scene,
        &mut store_runtimes,
        &mut rpg,
    );
    if !matches!(hidden_out, TheftOutcome::Silent { .. }) {
        return Err("Expected Hidden theft away from Chet to succeed silently".into());
    }
    let infamy_after_hidden = rpg
        .reputations
        .get(&REPU_GOODSPRINGS_ID)
        .map(|&(_, inf)| inf)
        .unwrap_or(0.0);
    if (infamy_after_hidden - infamy_0).abs() > 0.01 {
        return Err("Hidden theft must incur 0 Goodsprings infamy".into());
    }

    // Case B: the owner must see the theft.
    store_runtimes[chet_idx].pos = chet_saved_pos;
    let detected_pos = Vec3::new(chet_saved_pos.x + 90.0, chet_saved_pos.y - 40.0, chet_saved_pos.z);
    let wit_out1 = commit_theft(
        esm, owned_item.owner_id,
        &owned_item.name,
        false,
        detected_pos,
        Vec3::new(detected_pos.x, detected_pos.y, detected_pos.z + 108.0),
        &store_scene,
        &mut store_runtimes,
        &mut rpg,
    );
    match &wit_out1 {
        TheftOutcome::Witnessed {
            witness_name,
            turned_hostile,
            ..
        } => {
            let expected_chet = &store_scene.actors[chet_idx];
            if witness_name != &expected_chet.name
                && !openbryo_world::identity::is_chet("", 0, witness_name)
            {
                return Err(format!(
                    "Expected Chet ('{}') as witness, got '{witness_name}'",
                    expected_chet.name
                ));
            }
            if *turned_hostile {
                return Err("First witnessed theft should warn before turning hostile".into());
            }
        }
        _ => return Err("Expected theft right beside Chet to be witnessed!".into()),
    }
    let infamy_after_wit = rpg
        .reputations
        .get(&REPU_GOODSPRINGS_ID)
        .map(|&(_, inf)| inf)
        .unwrap_or(0.0);
    if infamy_after_wit != infamy_0 || penalty >= 0.0 || karma(&rpg) != start_karma + penalty * 2.0 {
        return Err("Theft should apply authored karma without unrelated REPU changes".into());
    }

    let wit_out2 = commit_theft(
        esm, owned_cont.owner_id,
        &owned_cont.name,
        false,
        detected_pos,
        Vec3::new(detected_pos.x, detected_pos.y, detected_pos.z + 108.0),
        &store_scene,
        &mut store_runtimes,
        &mut rpg,
    );
    if !matches!(wit_out2, TheftOutcome::Witnessed { turned_hostile: false, .. })
        || store_runtimes[chet_idx].hostile || karma(&rpg) != start_karma + penalty * 3.0
    {
        return Err("A theft count alone must not provoke combat".into());
    }
    println!("[PASS] XOWN hidden and witnessed theft, GMST karma, no fixed infamy or hostility");

    // -------------------------------------------------------------------------
    // 4. Bed Sleeping (12h) -> Full HP + Clock +12h + Radiant AI Schedule Shift
    // -------------------------------------------------------------------------
    let victor_runtimes = ActorRuntime::from_scene_actors(&victor_scene.actors, &rpg);
    let unowned_bed = victor_scene
        .furniture
        .iter()
        .find(|f| f.kind == FurnitureKind::Bed && !is_bed_owned(f, &victor_scene, &victor_runtimes))
        .ok_or("Expected unowned sleepable Bed in GSShackVictorInt")?;
    let owned_chet_bed = store_scene
        .furniture
        .iter()
        .find(|f| f.kind == FurnitureKind::Bed && is_bed_owned(f, &store_scene, &store_runtimes))
        .ok_or("Expected Chet's owned Bed in GSGeneralStore")?;

    // Reset Chet non-hostile for clean daytime -> nighttime Radiant AI schedule verification
    let mut rpg_sleep = RpgState::new_game(esm);
    rpg_sleep.hp = 45.0;
    let mut store_rt_sched = ActorRuntime::from_scene_actors(&store_scene.actors, &rpg_sleep);
    let mut store_radiant = RadiantAiState::new(&store_scene, esm);
    let mut hour = 10.0f32;
    let _ = store_radiant.step(
        0.05,
        hour,
        store_scene.default_camera.pos,
        true,
        None,
        &store_scene,
        esm,
        &rpg_sleep,
        &mut store_rt_sched,
    );
    let day_pack = store_radiant
        .actor_snapshot(chet_idx)
        .ok_or("Missing Chet Radiant snapshot")?;

    let sleep_out = apply_sleep_or_wait(
        true,
        12,
        &mut hour,
        store_scene.default_camera.pos,
        &store_scene,
        esm,
        &mut rpg_sleep,
        &mut store_radiant,
        &mut store_rt_sched,
    );
    let night_pack = store_radiant
        .actor_snapshot(chet_idx)
        .ok_or("Missing Chet night Radiant snapshot")?;

    if (hour - 22.0).abs() > 0.05 {
        return Err(format!("Expected hour 22.0 after 12h sleep from 10:00, got {hour:.2}"));
    }
    if (rpg_sleep.hp - rpg_sleep.max_hp).abs() > 0.05 || sleep_out.hp_restored <= 0.0 {
        return Err(format!(
            "Expected full HP restore after sleeping: hp={:.1}/{:.1}",
            rpg_sleep.hp, rpg_sleep.max_hp
        ));
    }
    if day_pack.active_pack_edid == night_pack.active_pack_edid
        || night_pack.active_pack_type != PACK_TYPE_SLEEP
    {
        return Err(format!(
            "Expected Chet Radiant AI schedule to shift to Sleep at 22:00: day='{}' -> night='{}' (type={})",
            day_pack.active_pack_edid, night_pack.active_pack_edid, night_pack.active_pack_type
        ));
    }
    println!(
        "[PASS] Bed Sleep & Radiant AI Schedule: unowned '{}' (Victor's Shack) / owned '{}' (Chet) | 10:00 -> {:.0}:00 | HP 45 -> {:.0} | Chet PACK '{}' -> '{}'",
        unowned_bed.name,
        owned_chet_bed.name,
        hour,
        rpg_sleep.hp,
        day_pack.active_pack_edid,
        night_pack.active_pack_edid
    );

    // -------------------------------------------------------------------------
    // 5. Chair Sitting, Interactive Tabletop Radios, Speaking Motion & Obvid
    // -------------------------------------------------------------------------
    let chair = doc_scene
        .furniture
        .iter()
        .find(|f| f.kind.is_sittable())
        .ok_or("Expected sittable FURN Chair/Bench in GSDocMitchellHouse")?;
    let before_eye_z = stand_player.eye_pos().z;
    stand_player.sit_on(chair.pos, chair.rot_z, chair.aabb);
    let seated_eye_z = stand_player.eye_pos().z;
    if !stand_player.is_seated || seated_eye_z >= before_eye_z - 15.0 {
        return Err(format!(
            "Sitting on '{}' should lower eye height: before={:.1}, seated={:.1}",
            chair.name, before_eye_z, seated_eye_z
        ));
    }
    stand_player.stand_up();
    if stand_player.is_seated || (stand_player.eye_pos().z - before_eye_z).abs() > 0.2 {
        return Err("Standing up from chair did not restore standing eye height".into());
    }

    let radio = saloon_scene
        .activators
        .iter()
        .find(|a| a.is_radio())
        .or_else(|| victor_scene.activators.iter().find(|a| a.is_radio()))
        .ok_or("Expected interactive tabletop Radio ACTI in Saloon or Victor's Shack")?;
    let r0 = is_world_radio_on(radio, &rpg);
    let r1 = toggle_world_radio(radio, &mut rpg);
    let r2 = toggle_world_radio(radio, &mut rpg);
    if r1 == r0 || r2 != r0 {
        return Err("World radio toggle failed to flip ON/OFF cleanly".into());
    }

    // Expressive speaking motion envelope
    let mut sp_lvl = 0.0f32;
    let mut sp_phase = 0.0f32;
    let mut max_nod = 0.0f32;
    for _ in 0..24 {
        let off = step_speaking_motion(true, 0.04, &mut sp_lvl, &mut sp_phase);
        max_nod = max_nod.max(off.head_pitch_rad.abs());
    }
    if sp_lvl < 0.95 || max_nod < 0.04 {
        return Err(format!("Speaking motion failed to ramp: lvl={sp_lvl:.2}, nod={max_nod:.3}"));
    }
    for _ in 0..24 {
        let _ = step_speaking_motion(false, 0.04, &mut sp_lvl, &mut sp_phase);
    }
    if sp_lvl > 0.02 {
        return Err(format!("Speaking motion failed to damp when silent: lvl={sp_lvl:.2}"));
    }

    // Pure-Rust Obvid intro video container roundtrip
    let mut vid_buf = Cursor::new(Vec::new());
    let mut vw = ObvidWriter::new(
        &mut vid_buf,
        64,
        48,
        12,
        1,
        ObvidAudioKind::ExternalPath,
        "Music/Special/mus_endgameslideshow.mp3".into(),
    )
    .map_err(|e| format!("ObvidWriter init failed: {e}"))?;
    let frame_a = vec![180u8; 64 * 48 * 4];
    let frame_b = vec![96u8; 64 * 48 * 4];
    vw.push_rgba_frame(&frame_a)
        .map_err(|e| format!("ObvidWriter frame 0 failed: {e}"))?;
    vw.push_rgba_frame(&frame_b)
        .map_err(|e| format!("ObvidWriter frame 1 failed: {e}"))?;
    let vid_len = vw
        .finish(None)
        .map_err(|e| format!("ObvidWriter finish failed: {e}"))?;
    let mut vr = ObvidReader::from_bytes(vid_buf.into_inner())
        .map_err(|e| format!("ObvidReader open failed: {e}"))?;
    let mut dec = Vec::new();
    vr.decode_frame_rgba(1, &mut dec)
        .map_err(|e| format!("ObvidReader decode failed: {e}"))?;
    if vr.frame_count() != 2 || dec.len() != 64 * 48 * 4 {
        return Err("ObvidReader decoded unexpected frame count or size".into());
    }

    println!(
        "[PASS] Chair Sit ('{}' eye {:.1} -> {:.1} -> {:.1}) | Radio '{}' toggle ({} -> {} -> {}) | Speaking Nod ({:.1}°) | Obvid roundtrip ({} B, 2 frames)",
        chair.name,
        before_eye_z,
        seated_eye_z,
        stand_player.eye_pos().z,
        radio.edid,
        r0,
        r1,
        r2,
        max_nod.to_degrees(),
        vid_len,
    );
    println!("=== ALL PR #14 AUTHENTIC POLISH E2E CHECKS PASSED ({mode_tag}) ===");
    Ok(())
}
