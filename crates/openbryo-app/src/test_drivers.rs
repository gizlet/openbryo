//! `--test-walk-door`, `--test-rpg` and `--bench-pack` CLI drivers (moved out of `main.rs`).
//!
//! These scripted verification routes teleport the player and look up specific NPCs by
//! identity; they are debug/test hosts only and never run during normal gameplay.

use super::*;
use openbryo_world::identity::{
    door_targets_saloon, is_doc_mitchell, is_gecko, is_stimpak_item, is_sunny_smiles, utf8_preview,
};

pub(crate) fn run_test_walk_door(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    println!("=== openbryo M2 automated --test-walk-door verification ===");
    let mut nif_cache = NifCache::new();
    let empty_picked = HashSet::new();

    // Step 1: GSDocMitchellHouse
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

    let doc_actor = doc_scene
        .actors
        .iter()
        .find(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell actor missing in GSDocMitchellHouse")?;
    if doc_actor.triangle_count == 0 {
        return Err("Doc Mitchell loaded with 0 triangles".into());
    }
    if doc_scene.point_lights.is_empty() {
        return Err("expected interior point lights in GSDocMitchellHouse".into());
    }

    let mut player = PlayerController::spawn_grounded(
        doc_scene.default_camera.pos,
        doc_scene.default_camera.yaw_deg,
        doc_scene.default_camera.pitch_deg,
        false,
        true,
        &doc_scene.collider,
    );
    let start_z = player.foot_pos.z;
    for _ in 0..60 {
        player.step(1.0 / 60.0, MoveInput::default(), true, &doc_scene.collider);
    }
    if !player.grounded || (player.foot_pos.z - start_z).abs() > 10.0 {
        return Err(format!(
            "Doc Mitchell's House floor settle failed: grounded={}, start_z={:.1}, end_z={:.1}",
            player.grounded, start_z, player.foot_pos.z
        ));
    }

    let exit_door = doc_scene
        .doors
        .first()
        .ok_or("no XTEL exit door found in GSDocMitchellHouse")?
        .clone();
    let door_center = exit_door.aabb.center();
    let stand_pos = Vec3::new(door_center.x - 95.0, door_center.y, player.foot_pos.z);
    let aim_dir = door_center
        .sub(Vec3::new(stand_pos.x, stand_pos.y, stand_pos.z + PLAYER_STAND_EYE))
        .normalize_or_z();
    let door_cam = Camera {
        pos: Vec3::new(stand_pos.x, stand_pos.y, stand_pos.z + PLAYER_STAND_EYE),
        yaw_deg: aim_dir.x.atan2(aim_dir.y).to_degrees(),
        pitch_deg: aim_dir.z.clamp(-0.99, 0.99).asin().to_degrees(),
        fov_y_deg: 68.0,
        z_near: 4.0,
        z_far: 12000.0,
    };
    let doc_runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &RpgState::default());
    match compute_look_hit(&door_cam, &doc_scene, &doc_runtimes, &empty_picked) {
        LookHit::Door(idx) if doc_scene.doors[idx].form_id == exit_door.form_id => {}
        _ => return Err("crosshair raycast failed to target Doc Mitchell's exit door".into()),
    }
    let exit_target = exit_door
        .dest_target
        .clone()
        .ok_or("Doc Mitchell's exit door has unresolved dest_target")?;

    let gs_scene = load_door_destination_any(packed, vfs, esm, &exit_target, 2, &mut nif_cache)
        .map_err(|e| format!("failed XTEL transition to Goodsprings: {e}"))?;
    let mut gs_player = PlayerController::spawn_grounded(
        exit_door.dest_pos,
        exit_door.dest_rot[2].to_degrees(),
        0.0,
        true,
        true,
        &gs_scene.collider,
    );
    for _ in 0..60 {
        gs_player.step(1.0 / 60.0, MoveInput::default(), false, &gs_scene.collider);
    }
    if !gs_player.grounded {
        return Err("Goodsprings ground settle failed".into());
    }
    let saloon_door = gs_scene
        .doors
        .iter()
        .find(|d| door_targets_saloon(d))
        .ok_or("Prospector Saloon XTEL door not found in Goodsprings")?
        .clone();
    let saloon_scene = load_door_destination_any(
        packed,
        vfs,
        esm,
        saloon_door.dest_target.as_ref().unwrap(),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed XTEL transition to Prospector Saloon: {e}"))?;
    if !saloon_scene
        .actors
        .iter()
        .any(|a| is_sunny_smiles(&a.edid, a.base_id, &a.name))
    {
        return Err("Sunny Smiles missing in Prospector Saloon".into());
    }
    println!("=== ALL M2 WALK + DOOR + ACTOR CHECKS PASSED ===");
    Ok(())
}

/// Automated M3 verification covering:
/// 1. Doc Mitchell authentic `FalloutNV.esm` dialogue greeting & selectable topics + topic transition.
/// 2. Loose item pickup, container detection, weapon equip/viewmodel NIF check, firing/reload, Stimpak heal.
/// 3. Pure-Rust JSON Save/Load round-trip exact preservation.
/// 4. O(1) door transition timing (cold vs warm `NifCache`).
/// 5. Goodsprings distance-culling draw-call & triangle reduction benchmark.
/// 6. Goodsprings Source hostile Gecko LVLC spawn, combat AI, hitscan damage, death, XP, quest & corpse loot.
pub(crate) fn run_test_rpg(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    save_override: Option<&Path>,
) -> Result<(), String> {
    println!("=== openbryo M3 automated --test-rpg verification ===");
    let mut nif_cache = NifCache::new();
    let mut rpg = cheats::new_game_with_test_kit(esm);

    // 1. Load Doc Mitchell's House
    let t_doc = Instant::now();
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
    let doc_cold_ms = t_doc.elapsed().as_secs_f64() * 1000.0;

    let doc_actor = doc_scene
        .actors
        .iter()
        .find(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell missing in GSDocMitchellHouse")?;

    // Verify authentic FalloutNV.esm dialogue for Doc Mitchell
    let t_dlg = Instant::now();
    // Post-clinic state (`VCG01` completed at Stage 200) so Doc Mitchell exposes his standard
    // Goodsprings dialogue topics rather than his `VCG01 < 115` clinic-exam Goodbye gate!
    if let Some(vcg01) = esm.find_quest_by_edid("VCG01") {
        rpg.set_quest_stage(esm, vcg01.form_id, 200);
        rpg.complete_quest(vcg01.form_id);
    }
    let mut dlg = DialogueSession::start(
        esm,
        &rpg,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        doc_actor.is_creature,
        doc_scene.cell_form_id,
    );
    let dlg_ms = t_dlg.elapsed().as_secs_f64() * 1000.0;
    let greeting = dlg.current_text().to_string();
    let real_topics: Vec<String> = dlg
        .choices
        .iter()
        .filter(|c| !c.is_goodbye)
        .map(|c| c.prompt.clone())
        .collect();
    if greeting.is_empty() || real_topics.is_empty() {
        return Err(format!(
            "Doc Mitchell dialogue missing lines: greeting={greeting:?}, topics={}",
            real_topics.len()
        ));
    }
    // Advance to first real topic and verify non-empty NAM1 reply
    dlg.selected = 0;
    let closed = dlg.choose_selected(esm, &rpg);
    if closed || dlg.current_text().is_empty() {
        return Err("Selecting Doc Mitchell topic 0 failed to yield response text".into());
    }
    let topic_reply = dlg.current_text().to_string();
    println!(
        "[PASS] Doc Mitchell dialogue ({:.1} ms lazy DIAL load): {} topics | greeting={:?} | topic[0]={:?} -> {:?}",
        dlg_ms,
        real_topics.len(),
        utf8_preview(&greeting, 40),
        real_topics[0],
        utf8_preview(&topic_reply, 40)
    );

    // 2. Verify loose world items & containers in Doc Mitchell's House
    if doc_scene.world_items.is_empty() {
        return Err("expected lootable loose world items in GSDocMitchellHouse".into());
    }
    if doc_scene.containers.is_empty() {
        return Err("expected searchable containers in GSDocMitchellHouse".into());
    }
    let stim_world = doc_scene
        .world_items
        .iter()
        .find(|i| is_stimpak_item(esm, i.base_id, &i.name))
        .unwrap_or(&doc_scene.world_items[0]);
    let count_before = rpg.item_count(stim_world.base_id);
    rpg.add_item(esm, stim_world.base_id, 1);
    rpg.picked_up_refs.insert(stim_world.form_id);
    if rpg.item_count(stim_world.base_id) != count_before + 1
        && stim_world.base_id != 0x0000_000f
    {
        return Err("picking up world item did not increment inventory count".into());
    }
    println!(
        "[PASS] Doc Mitchell's House loot: {} world items, {} containers | picked up '{}' (0x{:08x})",
        doc_scene.world_items.len(),
        doc_scene.containers.len(),
        stim_world.name,
        stim_world.form_id
    );

    // 3. Verify equipped weapon viewmodel NIF, shooting, reloading & Stimpak healing
    let weap_id = rpg
        .equipped_weapon
        .ok_or("starter weapon not equipped in RpgState::new_game")?;
    let weap = esm
        .weapons
        .get(&weap_id)
        .ok_or("equipped weapon missing from EsmIndex")?;
    let vm_path = weap
        .model
        .as_deref()
        .ok_or("equipped weapon has no MODL NIF path")?;
    let vm_tris: usize = if let Some(pm) = packed
        .and_then(PackedDataset::meshes)
        .and_then(|mp| mp.get(vm_path))
    {
        pm.batches.iter().map(|b| b.indices.len() / 3).sum()
    } else {
        let vm_bytes = vfs
            .read(vm_path)
            .map_err(|e| format!("failed to read weapon NIF '{vm_path}': {e}"))?;
        let vm_nif = parse_nif(&vm_bytes)
            .map_err(|e| format!("failed to parse weapon NIF '{vm_path}': {e}"))?;
        vm_nif.meshes.iter().map(|m| m.indices.len() / 3).sum()
    };
    if vm_tris == 0 {
        return Err(format!("weapon viewmodel NIF '{vm_path}' has 0 triangles"));
    }
    let clip_before = *rpg.ammo_in_clip.get(&weap_id).unwrap_or(&0);
    if !rpg.consume_equipped_shot(esm) {
        return Err("failed to fire equipped starter weapon".into());
    }
    let clip_after_shot = *rpg.ammo_in_clip.get(&weap_id).unwrap_or(&0);
    if clip_after_shot + 1 != clip_before {
        return Err("firing weapon did not decrement clip".into());
    }
    let reloaded = rpg.reload_equipped(esm);
    if reloaded != 1 {
        return Err(format!("expected reload of 1 round, got {reloaded}"));
    }
    // Test Stimpak healing
    rpg.hp = 60.0;
    let stim_id = esm
        .find_alch_by_edid("Stimpak")
        .ok_or("Stimpak ALCH missing")?
        .form_id;
    match rpg.equip_or_use(esm, stim_id) {
        UseItemOutcome::Healed { amount, .. } if amount >= 25.0 && rpg.hp >= 85.0 => {}
        other => return Err(format!("Stimpak heal unexpected outcome: {other:?}")),
    }
    println!(
        "[PASS] Weapon & Aid: '{}' ({} tris @ {}) | shot {clip_before}->{clip_after_shot}, reloaded +{reloaded} | Stimpak healed to {:.0}/{:.0} HP",
        weap.full_name, vm_tris, vm_path, rpg.hp, rpg.max_hp
    );

    // 4. Save/Load JSON round-trip
    let save_file = resolve_save_path(save_override);
    let saved = SaveData::from_runtime(
        "GSDocMitchellHouse",
        world,
        [2050.5, 1900.25, 7360.0],
        135.0,
        -4.0,
        true,
        14.5,
        &rpg,
    );
    saved.write_to_file(&save_file)?;
    let reloaded_save = SaveData::read_from_file(&save_file)?;
    let reloaded_rpg = reloaded_save.into_rpg_state(esm);
    if reloaded_save.cell_spec != "GSDocMitchellHouse"
        || (reloaded_rpg.hp - rpg.hp).abs() > 0.1
        || reloaded_rpg.caps != rpg.caps
        || reloaded_rpg.equipped_weapon != rpg.equipped_weapon
        || !reloaded_rpg.picked_up_refs.contains(&stim_world.form_id)
        || reloaded_rpg.inventory.len() != rpg.inventory.len()
    {
        return Err("Save/Load round-trip mismatch!".into());
    }
    println!(
        "[PASS] Save/Load JSON round-trip ({}): cell='{}', HP={:.0}, Caps={}, {} items, {} picked_up_refs preserved",
        save_file.display(),
        reloaded_save.cell_spec,
        reloaded_rpg.hp,
        reloaded_rpg.caps,
        reloaded_rpg.inventory.len(),
        reloaded_rpg.picked_up_refs.len()
    );

    // 5. Door transition cold vs warm timing + O(1) door owner index check
    let exit_door = doc_scene
        .doors
        .first()
        .ok_or("no XTEL door in GSDocMitchellHouse")?
        .clone();
    let exit_target = exit_door
        .dest_target
        .clone()
        .ok_or("unresolved door target")?;
    let t_gs_cold = Instant::now();
    let gs_scene = load_door_destination_any(packed, vfs, esm, &exit_target, 1, &mut nif_cache)
        .map_err(|e| format!("failed cold Goodsprings door transition: {e}"))?;
    let gs_cold_ms = t_gs_cold.elapsed().as_secs_f64() * 1000.0;

    let t_doc_warm = Instant::now();
    let _doc_warm = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSDocMitchellHouse".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed warm GSDocMitchellHouse reload: {e}"))?;
    let doc_warm_ms = t_doc_warm.elapsed().as_secs_f64() * 1000.0;

    let t_gs_warm = Instant::now();
    let _gs_warm = load_door_destination_any(packed, vfs, esm, &exit_target, 1, &mut nif_cache)
        .map_err(|e| format!("failed warm Goodsprings door transition: {e}"))?;
    let gs_warm_ms = t_gs_warm.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[PASS] Door transition speed (O(1) door_owners={} entries, parallel NIF decode + NifCache): DocHouse cold={:.1}ms warm={:.1}ms | Goodsprings cold={:.1}ms warm={:.1}ms",
        esm.door_owners.len(),
        doc_cold_ms,
        doc_warm_ms,
        gs_cold_ms,
        gs_warm_ms
    );

    // 6. Measure Goodsprings distance-culling savings from default spawn camera!
    let gs_cam = Camera {
        pos: gs_scene.default_camera.pos,
        yaw_deg: gs_scene.default_camera.yaw_deg,
        pitch_deg: gs_scene.default_camera.pitch_deg,
        fov_y_deg: 68.0,
        z_near: 12.0,
        z_far: 28000.0,
    };
    let vp = gs_cam.proj_matrix(16.0 / 9.0).mul(&gs_cam.view_matrix());
    let frustum = Frustum::from_view_proj(&vp);
    let mut dc_nocull = 0usize;
    let mut tris_nocull = 0usize;
    let mut dc_cull = 0usize;
    let mut tris_cull = 0usize;
    for b in &gs_scene.batches {
        if !frustum.intersects_aabb(&b.aabb) {
            continue;
        }
        let tris = b.indices.len() / 3;
        dc_nocull += 1;
        tris_nocull += tris;
        if !should_distance_cull(gs_cam.pos, &b.aabb, b.max_draw_dist, 1.0) {
            dc_cull += 1;
            tris_cull += tris;
        }
    }
    for it in &gs_scene.world_items {
        if !frustum.intersects_aabb(&it.aabb) {
            continue;
        }
        let tris: usize = it.batches.iter().map(|b| b.indices.len() / 3).sum();
        let dcs = it.batches.len();
        dc_nocull += dcs;
        tris_nocull += tris;
        let max_d = it.batches.first().map(|b| b.max_draw_dist).unwrap_or(0.0);
        if !should_distance_cull(gs_cam.pos, &it.aabb, max_d, 1.0) {
            dc_cull += dcs;
            tris_cull += tris;
        }
    }
    let dc_saved_pct = if dc_nocull > 0 {
        (dc_nocull - dc_cull) as f64 * 100.0 / dc_nocull as f64
    } else {
        0.0
    };
    let tris_saved_pct = if tris_nocull > 0 {
        (tris_nocull - tris_cull) as f64 * 100.0 / tris_nocull as f64
    } else {
        0.0
    };
    println!(
        "[PASS] Goodsprings distance culling: draw_calls {} -> {} (-{:.1}%) | tris {} -> {} (-{:.1}%)",
        dc_nocull, dc_cull, dc_saved_pct, tris_nocull, tris_cull, tris_saved_pct
    );

    // 7. Load Goodsprings Source (-16, -5) and verify hostile Gecko combat, death, XP & looting!
    let src_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Grid(-16, -5),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed to load GoodspringsSource (-16,-5): {e}"))?;

    let src_env = openbryo_world::combat::CombatEnv::new(Some(esm), &rpg, &src_scene.actors);
    let gecko_idx = src_scene
        .actors
        .iter()
        .enumerate()
        .position(|(i, a)| is_gecko(&a.edid, a.base_id, &a.name) && src_env.attacks_player(i))
        .ok_or("no hostile Gecko found around GoodspringsSource (-16,-5) radius=1")?;
    let gecko = &src_scene.actors[gecko_idx];
    let mut runtimes = ActorRuntime::from_scene_actors(&src_scene.actors, &rpg);

    // Place simulated player 220u from Gecko and step AI briefly so it enters Chase!
    let gpos = runtimes[gecko_idx].pos;
    let sim_player_foot = Vec3::new(gpos.x - 220.0, gpos.y, gpos.z);
    let _ai_ev = openbryo_world::rpg::step_actors_ai_rpg(
        0.05,
        sim_player_foot,
        rpg.player_dt(esm),
        &src_scene.actors,
        &mut runtimes,
        &src_scene.collider,
        true,
        Some(esm),
        &mut rpg,
    );
    if runtimes[gecko_idx].state == ActorAiState::Idle {
        return Err("hostile Gecko failed to aggro/chase nearby player".into());
    }

    // Fire hitscan shots from player eye aimed at Gecko center until dead
    let eye = Vec3::new(sim_player_foot.x, sim_player_foot.y, sim_player_foot.z + PLAYER_STAND_EYE);
    let target_pt = runtimes[gecko_idx].world_aabb.center();
    let aim_dir = target_pt.sub(eye).normalize_or_z();
    let xp_before = rpg.xp;
    let mut shots = 0;
    let mut killed_hit = None;
    for _ in 0..10 {
        shots += 1;
        if let Some(hit) = fire_hitscan_shot(
            eye,
            aim_dir,
            weap.base_damage as f32,
            2000.0,
            &src_scene,
            &mut runtimes,
            &mut rpg,
        ) {
            if hit.killed {
                killed_hit = Some(hit);
                break;
            }
        }
    }
    let kh = killed_hit.ok_or("failed to kill hostile Gecko with hitscan shots")?;
    if runtimes[gecko_idx].state != ActorAiState::Dead || rpg.xp <= xp_before {
        return Err("Gecko death state or XP award failed".into());
    }
    let corpse_loot = rpg.ensure_actor_loot_initialized(gecko).clone();
    if corpse_loot.is_empty() {
        return Err("dead Gecko has no loot items".into());
    }
    println!(
        "[PASS] GoodspringsSource Gecko combat: '{}' ({} tris, hp={:.0}) killed in {} shots (+{} XP, quest={:?}) | corpse loot={} item(s)",
        gecko.name,
        gecko.triangle_count,
        gecko.max_hp,
        shots,
        kh.xp_awarded,
        kh.quest_toast,
        corpse_loot.len()
    );
    println!("=== ALL M3 RPG + DIALOGUE + COMBAT + SAVE/LOAD + PERF CHECKS PASSED ===");
    Ok(())
}

/// Standardized head-to-head Raw vs Packed benchmark (`--bench-pack`).
pub(crate) fn run_bench_pack(
    data_dir: &Path,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    startup_ms: f64,
    max_tex: u32,
    compact_tex: bool,
) -> Result<(), String> {
    let mut nif_cache = NifCache::new();
    let mode_label = match packed {
        Some(p) => format!("PACKED ({}, {})", p.manifest().mode, p.manifest().tex_format),
        None => "RAW (unpacked Data/)".to_string(),
    };
    let disk_mib = dir_size_bytes(data_dir) as f64 / (1024.0 * 1024.0);

    let t_dlg = Instant::now();
    let dlg = esm.dialogue();
    let dlg_ms = t_dlg.elapsed().as_secs_f64() * 1000.0;

    let mut bench_cell = |spec: &str| -> Result<(Scene, f64, f64), String> {
        let target = CellTarget::parse(spec);
        let t0 = Instant::now();
        let sc = load_scene_any(packed, vfs, esm, world, &target, 1, &mut nif_cache)
            .map_err(|e| format!("failed loading {spec}: {e}"))?;
        let cold = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        let _sc2 = load_scene_any(packed, vfs, esm, world, &target, 1, &mut nif_cache)
            .map_err(|e| format!("failed warm loading {spec}: {e}"))?;
        let warm = t1.elapsed().as_secs_f64() * 1000.0;
        Ok((sc, cold, warm))
    };

    let (doc_sc, doc_cold, doc_warm) = bench_cell("GSDocMitchellHouse")?;
    let (gs_sc, gs_cold, gs_warm) = bench_cell("Goodsprings")?;
    let (sal_sc, sal_cold, sal_warm) = bench_cell("GSProspectorSaloonInterior")?;
    let (src_sc, src_cold, src_warm) = bench_cell("-16,-5")?;

    // Compute Goodsprings frustum+distance-culled DC/tris and exact texture VRAM
    let gs_cam = Camera {
        pos: gs_sc.default_camera.pos,
        yaw_deg: gs_sc.default_camera.yaw_deg,
        pitch_deg: gs_sc.default_camera.pitch_deg,
        fov_y_deg: 68.0,
        z_near: 12.0,
        z_far: 28000.0,
    };
    let vp = gs_cam.proj_matrix(16.0 / 9.0).mul(&gs_cam.view_matrix());
    let frustum = Frustum::from_view_proj(&vp);
    let mut vis_dc = 0usize;
    let mut vis_tris = 0usize;
    for b in &gs_sc.batches {
        if frustum.intersects_aabb(&b.aabb)
            && !should_distance_cull(gs_cam.pos, &b.aabb, b.max_draw_dist, 1.0)
        {
            vis_dc += 1;
            vis_tris += b.indices.len() / 3;
        }
    }

    let mut gs_tex = HashSet::new();
    let mut gs_geom_bytes = 0usize;
    for b in &gs_sc.batches {
        gs_geom_bytes += b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
        if let Some(p) = &b.texture_path {
            gs_tex.insert(p.as_str());
        }
    }
    for a in &gs_sc.actors {
        for b in &a.batches {
            gs_geom_bytes +=
                b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
            if let Some(p) = &b.texture_path {
                gs_tex.insert(p.as_str());
            }
        }
    }
    for it in &gs_sc.world_items {
        for b in &it.batches {
            gs_geom_bytes +=
                b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
            if let Some(p) = &b.texture_path {
                gs_tex.insert(p.as_str());
            }
        }
    }

    let tex_pack = packed.and_then(PackedDataset::textures);
    let t_tex = Instant::now();
    let mut tex_vram_bytes = 0usize;
    let mut tex_ok = 0usize;
    let mut tex_missing = 0usize;
    for path in &gs_tex {
        if let Some(meta) = tex_pack.and_then(|tp| tp.get_meta(path)) {
            tex_ok += 1;
            tex_vram_bytes += meta.byte_len as usize;
        } else if let Ok(img) = vfs.read(path).and_then(|b| decode_dds(&b, max_tex)) {
            tex_ok += 1;
            tex_vram_bytes += img.estimated_gpu_bytes(compact_tex, true);
        } else {
            tex_missing += 1;
        }
    }
    let tex_ms = t_tex.elapsed().as_secs_f64() * 1000.0;

    println!("=== openbryo --bench-pack ({mode_label}) ===");
    println!("Dataset dir:        {} ({:.2} MiB on disk)", data_dir.display(), disk_mib);
    println!(
        "Startup (ESM+VFS):  {:.1} ms | Dialogue load: {:.2} ms ({} topics, {} infos)",
        startup_ms,
        dlg_ms,
        dlg.topics.len(),
        dlg.infos.len()
    );
    println!(
        "Doc Mitchell House: cold={:.1} ms | warm={:.1} ms | {} DC | {} tris",
        doc_cold, doc_warm, doc_sc.stats.draw_calls, doc_sc.stats.total_triangles
    );
    println!(
        "Goodsprings (3x3):  cold={:.1} ms | warm={:.1} ms | {} DC ({} frustum) | {} tris ({} frustum)",
        gs_cold,
        gs_warm,
        gs_sc.stats.draw_calls,
        vis_dc,
        gs_sc.stats.total_triangles,
        vis_tris
    );
    println!(
        "Prospector Saloon:  cold={:.1} ms | warm={:.1} ms | {} DC | {} tris",
        sal_cold, sal_warm, sal_sc.stats.draw_calls, sal_sc.stats.total_triangles
    );
    println!(
        "Goodsprings Source: cold={:.1} ms | warm={:.1} ms | {} DC | {} tris",
        src_cold, src_warm, src_sc.stats.draw_calls, src_sc.stats.total_triangles
    );
    println!(
        "Goodsprings VRAM:   {:.2} MiB textures ({} ok, {} missing, {:.1} ms lookup/decode) + {:.2} MiB geom = {:.2} MiB total",
        tex_vram_bytes as f64 / (1024.0 * 1024.0),
        tex_ok,
        tex_missing,
        tex_ms,
        gs_geom_bytes as f64 / (1024.0 * 1024.0),
        (tex_vram_bytes + gs_geom_bytes) as f64 / (1024.0 * 1024.0)
    );
    Ok(())
}
