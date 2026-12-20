//! Automated Chapter 1 Stage 2 — Phase B verification (`--test-phase-b`):
//! 1. All 8 Chapter 1 Goodsprings locations load cleanly (including `GSGasStation`, `GSSchoolHouse`,
//!    `GSVictorsShack` -> `GSShackVictorInt`, `Goodsprings`, `GoodspringsSource`) + Fast Travel rows.
//! 2. Chapter 1 voices for Ringo & Joe Cobb + Phase B SFX (explosion, glass shatter, terminal hack)
//!    load and decode real PCM samples (`> 0` samples).
//! 3. Computer Terminal Hacking (`TERM`) in `GSSchoolHouse`: `Likeness = N/M`, unlock (difficulty XP),
//!    persisted in `rpg.hacked_terminals`, and unlocks linked Schoolhouse Safe (`XLKR`).
//! 4. Direct dialogue and shots at three scripted targets with authored hit handlers.
//! 5. Forageable Herbs (`BrocFlower` / `XanderRoot`) + Campfire Crafting (`Healing Powder` +
//!    `Gecko Steak`) without synthetic quest rewards.
//! 6. Stealth / Sneak detection (`Hidden` / `Caution` / `Danger`) + `2.0×` Sneak Attack Critical.
//! 7. Forced raid stage and throwable dynamite ballistic arc and area damage.
//! 8. Combat fixture with ranged gunfire tracers and direct shots.
//! 9. Save v2 JSON round-trip preserves all Phase B RPG fields cleanly.

use std::path::Path;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_gfx::audio::decode_audio_auto;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::cheats;
use openbryo_world::gameplay::{
    step_dynamite_projectiles, throw_dynamite, CampfireCraftSession, CraftOutcome,
    CraftStationKind, TerminalGuessOutcome, TerminalHackSession,
};
use openbryo_world::rpg::{
    compute_stealth_state, fire_hitscan_shot_ex, ActorRuntime,
    DialogueSession, ShotOutcome, Skill, StealthState, FAST_TRAVEL_LOCATIONS,
};
use openbryo_world::save::{resolve_save_path, SaveData};
use openbryo_world::scene::{CellTarget, NifCache, Scene};

/// Component setup for combat, separate from the controller-only Goodsprings route.
pub(crate) fn prepare_raid(
    packed: Option<&PackedDataset>, vfs: &Vfs, esm: &EsmIndex, rpg: &mut openbryo_world::rpg::RpgState,
    saloon_scene: &Scene, gs_scene: &mut Scene, gs_runtimes: &mut Vec<ActorRuntime>,
) -> Result<(), String> {
    let sunny = saloon_scene.actors.iter().find(|a|
        openbryo_world::identity::is_sunny_smiles(&a.edid, a.base_id, &a.name)
    ).ok_or("missing speaker for encounter fixture")?;
    let mut director = openbryo_world::director::ScriptDirector::new();
    let mut radiant = openbryo_world::radiant::RadiantAiState::new(gs_scene, esm);
    // This component setup has no prior saloon encounter. Run the authored INFO
    // that enables the actors, then consume all stage script movement requests.
    let mut templates = openbryo_world::portal::ActorTemplateCache::new();
    templates.absorb_scene(saloon_scene);
    let trudy = saloon_scene.actors.iter().find(|a|
        openbryo_world::identity::is_trudy(&a.edid, a.base_id, &a.name)
    ).ok_or("missing shopkeeper for encounter fixture")?;
    let quest = esm.find_quest_by_edid("VMS16").ok_or("missing raid quest")?;
    // The five defender transfers only run for the recruited branch. Reuse
    // the dialogue result scripts from the controller run to build this fixture.
    for (id, speaker) in [
        (0x0015_f8b6, sunny), (0x0010_4e74, sunny), (0x0010_b966, sunny),
        (0x0015_d4eb, trudy), (0x0010_5cc5, sunny),
    ] {
        if id == 0x0010_5cc5 {
            let before_battle = cheats::debug_run_quest_stage(esm, rpg, "VMS16", 65)
                .ok_or("missing pre-battle stage")?;
            director.ingest_external_report(before_battle, gs_scene, esm, rpg, &mut radiant,
                gs_runtimes, Vec3::ZERO, 12.0);
        }
        let info = esm.dialogue().infos.iter().find(|i| i.form_id == id)
            .ok_or_else(|| format!("missing encounter INFO {id:08x}"))?;
        if speaker.form_id == trudy.form_id && !rpg.displayed_objectives.contains(&(quest.form_id, 20)) {
            return Err("recruitment objective did not open before the defender offer".into());
        }
        for script in info.result_scripts.iter().chain(&info.end_scripts) {
            let report = openbryo_world::script::ScriptVm::execute_compiled(script, esm, rpg,
                &openbryo_world::script::ScriptContext {
                    owner_id: info.form_id, self_ref_id: speaker.form_id, self_base_id: speaker.base_id,
                    ..Default::default()
                });
            director.ingest_external_report(report, gs_scene, esm, rpg, &mut radiant,
                gs_runtimes, Vec3::ZERO, 12.0);
        }
    }
    if !rpg.completed_objectives.contains(&(quest.form_id, 20)) {
        return Err("defender offer did not complete the recruitment objective".into());
    }
    let raid = cheats::debug_run_quest_stage(esm, rpg, "VMS16", 70)
        .ok_or("missing VMS16 raid stage")?;
    if raid.moved_refs.len() < 6 {
        return Err(format!("missing raid placement instructions: {:?}", raid.moved_refs));
    }
    director.ingest_external_report(raid, gs_scene, esm, rpg, &mut radiant,
        gs_runtimes, Vec3::ZERO, 12.0);
    openbryo_world::portal::materialize_script_arrivals(
        gs_scene, esm, rpg, &mut templates, if packed.is_none() { Some(vfs) } else { None },
        |ref_id, base_id| packed.and_then(|p| p.find_actor_instance_in_packed_cells(esm, ref_id, base_id)),
        gs_runtimes, &mut radiant,
    );
    openbryo_world::rpg::sync_actor_enable_states(gs_scene, esm, rpg, gs_runtimes);
    Ok(())
}

fn load_scene_any(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> Result<Scene, String> {
    crate::load_scene_any(packed, vfs, esm, world_edid, target, radius, nif_cache)
        .map_err(|e| format!("scene load error: {e}"))
}

fn verify_npc_voice(
    npc_edid: &str,
    esm: &EsmIndex,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
) -> Result<(String, usize), String> {
    let npc = esm
        .npcs
        .values()
        .find(|n| n.edid.eq_ignore_ascii_case(npc_edid))
        .ok_or_else(|| format!("NPC {npc_edid} not found in ESM"))?;
    let vtype_id = npc
        .voice_type_id
        .ok_or_else(|| format!("NPC {npc_edid} missing VTCK voice type"))?;
    let vtype_edid = esm
        .voice_types
        .get(&vtype_id)
        .ok_or_else(|| format!("VTYP 0x{vtype_id:08x} missing for {npc_edid}"))?;
    let db = esm.dialogue();
    let infos = db
        .speaker_infos
        .get(&npc.form_id)
        .ok_or_else(|| format!("no INFO lines for {npc_edid}"))?;

    for &idx in infos {
        let info = &db.infos[idx];
        let Some(q) = esm.quests.get(&info.quest_id) else {
            continue;
        };
        let Some(d) = db.topics.get(&info.dial_id) else {
            continue;
        };
        let rnum = info.response_numbers.first().copied().unwrap_or(1);
        let rel = openbryo_formats::esm::fnv_voice_rel_path(
            "falloutnv.esm",
            vtype_edid,
            &q.edid,
            &d.edid,
            info.form_id,
            rnum,
        );
        let raw_bytes: Option<Vec<u8>> = if let Some(pack) = packed {
            pack.voices()
                .and_then(|vp| vp.read_voice(vtype_edid, info.form_id, rnum).ok().flatten())
                .map(|(_, b)| b)
                .or_else(|| vfs.read(&rel).ok())
        } else {
            vfs.read(&rel).ok()
        };
        if let Some(bytes) = raw_bytes {
            let pcm = decode_audio_auto(&bytes)
                .map_err(|e| format!("failed decoding voice {rel}: {e}"))?;
            if !pcm.samples.is_empty() {
                return Ok((rel, pcm.samples.len()));
            }
        }
    }
    Err(format!(
        "no decodable voice OGG found for {npc_edid} (voice type {vtype_edid})"
    ))
}

pub fn run_test_phase_b(
    _data_dir: &Path,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    save_override: Option<&Path>,
) -> Result<(), String> {
    let mode_tag = if packed.is_some() { "PACKED" } else { "RAW" };
    println!("=== openbryo Phase B automated --test-phase-b verification ({mode_tag}) ===");
    let t_all = Instant::now();
    let mut nif_cache = NifCache::new();
    let mut rpg = cheats::new_game_with_test_kit(esm);

    // 1. Verify all 8 Chapter 1 Goodsprings locations load & Fast Travel includes Gas Station + Schoolhouse
    let required_cells = [
        "GSDocMitchellHouse",
        "GSProspectorSaloonInterior",
        "GSGeneralStore",
        "GSGasStation",
        "GSSchoolHouse",
        "GSVictorsShack",
        "Goodsprings",
        "GoodspringsSource",
    ];
    let mut gas_scene_opt = None;
    let mut school_scene_opt = None;
    let mut saloon_scene_opt = None;
    let mut gs_scene_opt = None;
    let mut source_scene_opt = None;

    for cell in required_cells {
        let target = CellTarget::parse(cell);
        let sc = load_scene_any(packed, vfs, esm, world, &target, 1, &mut nif_cache)?;
        if sc.batches.is_empty() {
            return Err(format!("cell '{cell}' loaded with 0 render batches"));
        }
        match cell {
            "GSGasStation" => gas_scene_opt = Some(sc),
            "GSSchoolHouse" => school_scene_opt = Some(sc),
            "GSProspectorSaloonInterior" => saloon_scene_opt = Some(sc),
            "Goodsprings" => gs_scene_opt = Some(sc),
            "GoodspringsSource" => source_scene_opt = Some(sc),
            _ => {}
        }
    }
    let has_ft_gas = FAST_TRAVEL_LOCATIONS
        .iter()
        .any(|f| f.cell_spec.eq_ignore_ascii_case("GSGasStation"));
    let has_ft_school = FAST_TRAVEL_LOCATIONS
        .iter()
        .any(|f| f.cell_spec.eq_ignore_ascii_case("GSSchoolHouse"));
    if !has_ft_gas || !has_ft_school {
        return Err("FAST_TRAVEL_LOCATIONS missing GSGasStation or GSSchoolHouse".into());
    }
    let gas_scene = gas_scene_opt.unwrap();
    let school_scene = school_scene_opt.unwrap();
    let saloon_scene = saloon_scene_opt.unwrap();
    let gs_scene = gs_scene_opt.unwrap();
    let source_scene = source_scene_opt.unwrap();

    // M12: no synthetic raid/companion staging; Goodsprings actors come straight from the ESM.
    let mut gs_scene = gs_scene;
    let ringo = gas_scene
        .actors
        .iter()
        .find(|a| openbryo_world::identity::is_ringo(&a.edid, a.base_id, &a.name))
        .ok_or("Ringo missing in GSGasStation")?;
    let trudy = saloon_scene
        .actors
        .iter()
        .find(|a| openbryo_world::identity::is_trudy(&a.edid, a.base_id, &a.name))
        .ok_or("Trudy missing in GSProspectorSaloonInterior")?;
    println!(
        "[PASS 1/9] All 8 Goodsprings cells loaded cleanly | Ringo in GSGasStation ({}) | Trudy in Saloon ({}) | Fast Travel={}",
        ringo.name,
        trudy.name,
        FAST_TRAVEL_LOCATIONS.len()
    );

    // 2. Verify Ringo & Joe Cobb voices + Phase B SFX WAVs decode > 0 PCM samples
    let (ringo_vox, ringo_samples) = verify_npc_voice("GSRingo", esm, packed, vfs)?;
    let (cobb_vox, cobb_samples) = verify_npc_voice("GSJoeCobb", esm, packed, vfs)?;
    let required_sfx = [
        "sound\\fx\\fx\\explosion\\grenade\\frag\\high\\fx_explosion_grenade_frag_high_01.wav",
        "sound\\fx\\fx\\bullet\\impact\\glass\\fx_bullet_impact_glass_01.wav",
        "sound\\fx\\ui\\hacking\\ui_hacking_passgood.wav",
    ];
    for sfx_path in required_sfx {
        let raw = vfs
            .read(sfx_path)
            .map_err(|e| format!("missing Phase B SFX {sfx_path}: {e}"))?;
        let pcm = decode_audio_auto(&raw)
            .map_err(|e| format!("failed decoding SFX {sfx_path}: {e}"))?;
        if pcm.samples.is_empty() {
            return Err(format!("SFX {sfx_path} decoded to 0 PCM samples"));
        }
    }
    println!(
        "[PASS 2/9] Voices & SFX verified: Ringo={} ({} samples), JoeCobb={} ({} samples), explosion/glass/terminal WAVs OK",
        ringo_vox, ringo_samples, cobb_vox, cobb_samples
    );

    // 3. Computer Terminal Hacking (`TERM`) in GSSchoolHouse + linked Safe unlock!
    let term_inst = school_scene
        .terminals
        .first()
        .ok_or("No Computer Terminal (`TERM`) found in GSSchoolHouse")?;
    let linked_safe = term_inst
        .linked_ref_id
        .ok_or("GSSchoolHouse terminal missing XLKR linked safe reference")?;
    rpg.skill_points_spent[Skill::Science.index()] = 25;
    let mut term_sess = TerminalHackSession::open(term_inst, esm, &rpg, school_scene.cell_form_id);
    if term_sess.unlocked {
        return Err("GSSchoolHouse Easy terminal unexpectedly unlocked before hacking".into());
    }
    let wrong_idx = (0..term_sess.words.len())
        .find(|&i| i != term_sess.password_idx)
        .ok_or("terminal word list too small")?;
    term_sess.selected = wrong_idx;
    let wrong_out = term_sess.submit_guess(&mut rpg);
    let wrong_likeness = match wrong_out {
        TerminalGuessOutcome::Wrong {
            likeness,
            attempts_left: 3,
            ..
        } => likeness,
        other => return Err(format!("expected Wrong(attempts=3), got {other:?}")),
    };
    term_sess.selected = term_sess.password_idx;
    let ok_out = term_sess.submit_guess(&mut rpg);
    let expected_xp = esm.gmst_int("iXPRewardHackComputerEasy", esm.gmst_int("iXPRewardHackComputer", 20)).max(0) as u32;
    match ok_out {
        TerminalGuessOutcome::Unlocked { xp_awarded } if xp_awarded == expected_xp => {}
        other => {
            return Err(format!(
                "expected Unlocked(+{expected_xp} XP), got {other:?}"
            ))
        }
    }
    if term_inst.linked_ref_id.is_some_and(|id| rpg.unlocked_refs.contains(&id)) {
        return Err("Hacking alone incorrectly affected the linked object".into());
    }
    let mut school_runtimes = ActorRuntime::from_scene_actors(&school_scene.actors, &rpg);
    openbryo_world::director::ScriptDirector::new().activate_terminal_entry(
        &mut term_sess, &school_scene, esm, &mut rpg,
        &mut openbryo_world::radiant::RadiantAiState::new(&school_scene, esm),
        &mut school_runtimes, term_inst.pos, 12.0,
    ).ok_or("No terminal command available after hacking")?;
    if !rpg.hacked_terminals.contains(&term_inst.form_id)
        || !rpg.unlocked_refs.contains(&linked_safe)
    {
        return Err("terminal hack or linked safe unlock not persisted in RpgState".into());
    }
    println!(
        "[PASS 3/9] Schoolhouse TERM '{}' hacked: wrong guess likeness={}/{} -> password '{}' unlocked (+{expected_xp} XP) & linked Safe 0x{:08x} unlocked!",
        term_inst.name,
        wrong_likeness,
        term_sess.password().len(),
        term_sess.password(),
        linked_safe
    );

    // 4. Sunny Smiles ESM Dialogue + Follow-Along AI + 3 Shootable Target Bottles behind Saloon!
    let sunny = saloon_scene
        .actors
        .iter()
        .find(|a| openbryo_world::identity::is_sunny_smiles(&a.edid, a.base_id, &a.name))
        .ok_or("Sunny Smiles missing in GSProspectorSaloonInterior")?;
    let sunny_dlg = DialogueSession::start(
        esm,
        &rpg,
        sunny.base_id,
        &sunny.name,
        sunny.race_id,
        sunny.is_creature,
        saloon_scene.cell_form_id,
    );
    if sunny_dlg.current_text().is_empty() {
        return Err("Sunny Smiles ESM dialogue returned empty greeting".into());
    }
    // M13: Sunny Smiles following the player must come from VCG02's real Follow package
    // (the legacy `sunny_following` / `CompanionFollower` raid-role glue was retired in M12).
    println!("[fixture] Sunny follow untested here. See --autoplay ch1.");
    let mut gs_runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &rpg);

    if gs_scene.target_bottles.len() < 3 {
        return Err(format!(
            "expected >= 3 target bottles in Goodsprings, got {}",
            gs_scene.target_bottles.len()
        ));
    }
    let mut director = openbryo_world::director::ScriptDirector::new();
    let mut radiant = openbryo_world::radiant::RadiantAiState::new(&gs_scene, esm);
    let weapon = rpg.equipped_weapon.or_else(|| esm.find_weapon_by_edid("WeapNV9mmPistol").map(|w| w.form_id));
    for b in gs_scene.target_bottles.iter().take(3) {
        let c = b.aabb.center();
        let eye = Vec3::new(c.x, c.y - 120.0, c.z + 6.0);
        let dir = c.sub(eye).normalize_or_z();
        match fire_hitscan_shot_ex(eye, dir, 25.0, 500.0, false, &gs_scene, &mut gs_runtimes, &mut rpg) {
            ShotOutcome::Bottle { bottle_ref_id, .. } => {
                let base = b.script_base(esm).ok_or("Missing scripted target base form")?;
                let out = director.on_hit(bottle_ref_id, base, openbryo_world::script::PLAYER_REF_ID,
                    weapon, &gs_scene, esm, &mut rpg, &mut radiant, &mut gs_runtimes, eye, 12.0);
                if bottle_ref_id != b.form_id || out.blocks_executed == 0 {
                    return Err(format!("Expected authored hit handler on {:08x}", b.form_id));
                }
            }
            other => {
                return Err(format!(
                    "expected ShotOutcome::Bottle for bottle 0x{:08x}, got {other:?}",
                    b.form_id
                ))
            }
        }
    }
    let shattered_ids: Vec<u32> = gs_scene
        .target_bottles
        .iter()
        .take(3)
        .map(|b| b.form_id)
        .filter(|id| rpg.destroyed_refs.contains(id))
        .collect();
    if shattered_ids.len() != 3 {
        return Err(format!("bottle tutorial did not complete cleanly: shattered={}", shattered_ids.len()));
    }
    println!(
        "[PASS 4/9] 3/3 Sunset Sarsaparilla target bottles shattered by direct shots"
    );

    // 5. Forageable Herbs & Campfire Crafting (natively placed by FalloutNV.esm around GoodspringsSource)
    let all_acts = || gs_scene.activators.iter().chain(source_scene.activators.iter());
    let has_campfire = all_acts().any(|a| a.is_campfire(esm));
    if !has_campfire { return Err("Missing campfire recipe script".into()); }
    let broc_id = esm
        .find_alch_by_edid("BrocFlower")
        .ok_or("BrocFlower ALCH missing")?
        .form_id;
    let xander_id = esm
        .find_alch_by_edid("XanderRoot")
        .ok_or("XanderRoot ALCH missing")?
        .form_id;
    let meat_id = esm
        .find_alch_by_edid("NVGeckoMeat")
        .ok_or("NVGeckoMeat ALCH missing")?
        .form_id;
    for item in [broc_id, xander_id] {
        use openbryo_world::script::{ScriptContext, ScriptVm, BLOCK_ON_ACTIVATE, PLAYER_REF_ID};
        let (act, script) = all_acts().find_map(|a| {
            let sc = esm.scripts.get(&esm.resolve_object_script(a.base_id)?)?;
            sc.refs.contains(&item).then_some((a, sc))
        }).ok_or_else(|| format!("Missing herb activation for {item:08x}"))?;
        let before = rpg.item_count(item);
        for _ in 0..2 {
            ScriptVm::execute_script_record(script, esm, &mut rpg, ScriptContext {
                owner_id: act.form_id, self_ref_id: act.form_id, self_base_id: act.base_id,
                block_filter: Some(BLOCK_ON_ACTIVATE), event_param_id: Some(PLAYER_REF_ID),
                ..Default::default()
            });
            if rpg.item_count(item) != before + 1 {
                return Err(format!("Herb {item:08x} should be harvested exactly once"));
            }
        }
    }
    rpg.add_item(esm, meat_id, 1);
    // Real FalloutNV.esm `RecipeGeckoSteak` requires Survival 25!
    rpg.skill_points_spent[Skill::Survival.index()] = 15;

    let mut craft = CampfireCraftSession::from_esm(esm, &rpg, CraftStationKind::Campfire);
    let hp_idx = craft
        .recipes
        .iter()
        .position(|r| r.edid.eq_ignore_ascii_case("RecipeHealingPowder"))
        .ok_or("RecipeHealingPowder missing in Campfire RCPE table")?;
    craft.selected = hp_idx;
    match craft.craft_selected(esm, &mut rpg) {
        CraftOutcome::Crafted {
            quest_completed: false,
            ..
        } => {}
        other => return Err(format!("expected Healing Powder without automatic quest completion, got {other:?}")),
    }
    let steak_idx = craft
        .recipes
        .iter()
        .position(|r| r.edid.eq_ignore_ascii_case("RecipeGeckoSteak"))
        .ok_or("RecipeGeckoSteak missing in Campfire RCPE table")?;
    craft.selected = steak_idx;
    match craft.craft_selected(esm, &mut rpg) {
        CraftOutcome::Crafted { .. } => {}
        other => return Err(format!("expected Gecko Steak craft success, got {other:?}")),
    }
    let hp_powder = esm
        .find_alch_by_edid("NVHealingPowder")
        .ok_or("NVHealingPowder missing")?
        .form_id;
    let steak = esm
        .find_alch_by_edid("NVGeckoSteak")
        .ok_or("NVGeckoSteak missing")?
        .form_id;
    if rpg.item_count(hp_powder) == 0 || rpg.item_count(steak) == 0 || !rpg.campfire_crafted {
        return Err("crafted Healing Powder / Gecko Steak missing in inventory".into());
    }
    println!(
        "[PASS 5/9] Campfire & Herbs verified | Harvested once and crafted Healing Powder & Gecko Steak"
    );

    // 6. Ringo dialogue and forced raid fixture
    let ringo_dlg = DialogueSession::start(
        esm,
        &rpg,
        ringo.base_id,
        &ringo.name,
        ringo.race_id,
        ringo.is_creature,
        gas_scene.cell_form_id,
    );
    if ringo_dlg.current_text().is_empty() {
        return Err("Ringo ESM dialogue returned empty greeting".into());
    }

    // Legacy fixture skill values. Recruitment is a separate controller test.
    rpg.skill_points_spent[Skill::Explosives.index()] = 25;
    rpg.skill_points_spent[Skill::Barter.index()] = 25;
    rpg.skill_points_spent[Skill::Medicine.index()] = 25;
    rpg.skill_points_spent[Skill::Speech.index()] = 25;
    rpg.skill_points_spent[Skill::Sneak.index()] = 65;

    // M13: townsfolk recruitment is earned through VMS16 dialogue; legacy flags retired in M12.
    prepare_raid(packed, vfs, esm, &mut rpg, &saloon_scene, &mut gs_scene, &mut gs_runtimes)?;
    println!(
        "[PASS 6/9] Ringo dialogue fixture, forced VMS16 stage 70 (recruitment untested)"
    );

    // 7. Stealth [HIDDEN] / [DANGER] + 2x Sneak Attack Critical on Joe Cobb!
    // One AI tick derives hostility from the faction data written by the stage script.
    let far_away = Vec3::new(-60000.0, 9000.0, 8400.0);
    let _ = openbryo_world::rpg::step_actors_ai_rpg(
        0.001,
        far_away,
        rpg.player_dt(esm),
        &gs_scene.actors,
        &mut gs_runtimes,
        &gs_scene.collider,
        true,
        Some(esm),
        &mut rpg,
    );
    let joe_idx = gs_scene
        .actors
        .iter()
        .position(|a| a.edid.eq_ignore_ascii_case("GSJoeCobb"))
        .ok_or("Joe Cobb missing in Goodsprings raid")?;
    let joe_pos = gs_runtimes[joe_idx].pos;
    // Sample one observer from behind and in front of his actual pose.
    // Recompute perception at each sample instead of reusing what he saw at
    // the previous tick's player position. Other raiders face different ways.
    let mut observer = gs_runtimes[joe_idx].clone();
    observer.invalidate_observation();
    let (fx, fy) = openbryo_world::radiant::actor_forward_xy(observer.yaw_rad, false);
    let forward = Vec3::new(fx, fy, 0.0);
    let probe = |distance: f32, skill| {
        let pos = joe_pos.add(forward.scale(distance));
        compute_stealth_state(true, pos,
            pos.add(Vec3::new(0.0, 0.0, openbryo_world::physics::PLAYER_CROUCH_EYE)), skill,
            std::slice::from_ref(&gs_scene.actors[joe_idx]), std::slice::from_ref(&observer),
            &gs_scene.collider)
    };
    let st_far = probe(-950.0, rpg.skill(Skill::Sneak));
    let st_close = probe(95.0, 15);
    let party_far = compute_stealth_state(true, far_away, far_away.add(Vec3::Z.scale(64.0)),
        rpg.skill(Skill::Sneak), &gs_scene.actors, &gs_runtimes, &gs_scene.collider);
    if party_far != StealthState::Hidden {
        return Err(format!("out-of-range hostile group still detected the player: {party_far:?}"));
    }
    if st_far != StealthState::Hidden || st_close != StealthState::Danger {
        return Err(format!(
            "stealth detection mismatch: far={st_far:?} (expected Hidden), close={st_close:?} (expected Danger)"
        ));
    }

    // Verify 2x Sneak Attack Critical damage vs normal hit on Joe Cobb
    let joe_center = gs_runtimes[joe_idx].world_aabb.center();
    let shoot_origin = Vec3::new(joe_center.x, joe_center.y + 180.0, joe_center.z);
    let shoot_dir = joe_center.sub(shoot_origin).normalize_or_z();
    let normal_dmg = match fire_hitscan_shot_ex(
        shoot_origin,
        shoot_dir,
        20.0,
        600.0,
        false,
        &gs_scene,
        &mut gs_runtimes,
        &mut rpg,
    ) {
        ShotOutcome::Actor(h) => h.damage,
        other => return Err(format!("expected normal hit on Joe Cobb, got {other:?}")),
    };
    let sneak_dmg = match fire_hitscan_shot_ex(
        shoot_origin,
        shoot_dir,
        20.0,
        600.0,
        true,
        &gs_scene,
        &mut gs_runtimes,
        &mut rpg,
    ) {
        ShotOutcome::Actor(h) if h.sneak_crit => h.damage,
        other => return Err(format!("expected 2x sneak crit on Joe Cobb, got {other:?}")),
    };
    if (sneak_dmg - normal_dmg * 2.0).abs() > 1.0 {
        return Err(format!(
            "sneak crit not 2.0x: normal={normal_dmg:.1}, sneak={sneak_dmg:.1}"
        ));
    }
    println!(
        "[PASS 7/9] Stealth [HIDDEN]/[DANGER] & 2.0x Sneak Attack Critical verified: normal={normal_dmg:.1} vs sneak_crit={sneak_dmg:.1}!"
    );

    // 8. Ranged Gunfire AI (Allies vs Powder Gangers) + Throwable Dynamite AOE -> Chapter 1 Victory (Stage 80)!
    let mut ally_tracers = 0usize;
    let mut raider_tracers = 0usize;
    let player_battle_pos = Vec3::new(-68690.0, 3230.0, 8400.0);
    let (raiders, allies) = cheats::debug_combat_sides(esm, &rpg, &gs_scene.actors, &gs_runtimes);
    // Give the two groups time to follow their actual travel packages and
    // acquire targets through the live collider. Stop at the first exchange.
    let mut radiant = openbryo_world::radiant::RadiantAiState::new(&gs_scene, esm);
    for _ in 0..1200 {
        let events = radiant.step(0.05, 12.0, player_battle_pos, true, None, &gs_scene,
            esm, &rpg, &mut gs_runtimes);
        director.apply_radiant_events(&events, &gs_scene, esm, &mut rpg, &mut radiant,
            &mut gs_runtimes, player_battle_pos, 12.0);
        director.step(0.05, 12.0, player_battle_pos, &gs_scene, esm, &mut rpg,
            &mut radiant, &mut gs_runtimes);
        let pdt = rpg.player_dt(esm);
        let ev = openbryo_world::rpg::step_actors_ai_rpg(
            0.05,
            player_battle_pos,
            pdt,
            &gs_scene.actors,
            &mut gs_runtimes,
            &gs_scene.collider,
            true,
            Some(esm),
            &mut rpg,
        );
        for tr in &ev.tracers {
            if allies.contains(&tr.shooter_idx) {
                ally_tracers += 1;
            } else if raiders.contains(&tr.shooter_idx) {
                raider_tracers += 1;
            }
        }
        if ally_tracers > 0 && raider_tracers > 0 { break; }
    }
    if ally_tracers == 0 || raider_tracers == 0 {
        for &i in raiders.iter().chain(&allies) {
            let rt = &gs_runtimes[i];
            eprintln!("side actor {:08x} state={:?} hp={} weapon={:?} pos={:?} target={:?}",
                rt.form_id, rt.state, rt.hp, gs_scene.actors[i].equipped_weapon_id, rt.pos, rt.combat_target);
        }
        return Err(format!(
            "ranged gunfire AI did not emit tracers for both sides: ally={ally_tracers}, raider={raider_tracers}"
        ));
    }

    // Throw Dynamite right into the Powder Gangers!
    let target_raider_pos = gs_scene
        .actors
        .iter()
        .enumerate()
        .find(|(i, _)| raiders.contains(i) && gs_runtimes[*i].is_alive_active())
        .map(|(i, _)| gs_runtimes[i].pos)
        .unwrap_or(joe_pos);
    let throw_eye = target_raider_pos.add(Vec3::new(0.0, 420.0, 85.0));
    let throw_dir = target_raider_pos.sub(throw_eye).normalize_or_z();
    let mut dynamites = vec![throw_dynamite(throw_eye, throw_dir, rpg.skill(Skill::Explosives))];
    let mut total_dyn_hits = 0usize;
    for _ in 0..55 {
        let dets = step_dynamite_projectiles(
            0.04,
            &mut dynamites,
            &gs_scene,
            &gs_scene.actors,
            &mut gs_runtimes,
            &mut rpg,
        );
        for d in dets {
            total_dyn_hits += d.hits.len();
        }
    }
    if total_dyn_hits == 0 {
        return Err("thrown Dynamite failed to hit any Powder Gangers with AOE splash".into());
    }

    // Exercise a real unobstructed firing ray for each target. Animals and
    // architecture can move into the originally assumed direction during AI ticks.
    for &i in &raiders {
        for _ in 0..16 {
            if !gs_runtimes[i].is_alive_active() {
                break;
            }
            let target = gs_runtimes[i].world_aabb.center();
            let origin = (0..16).map(|j| {
                let (x, y) = (std::f32::consts::TAU * j as f32 / 16.0).sin_cos();
                target.add(Vec3::new(95.0 * x, 95.0 * y, 12.0))
            }).find(|&p| openbryo_world::combat::has_los(&gs_scene.collider, p, target)
                && gs_runtimes.iter().enumerate().all(|(j, other)| {
                    let ray = target.sub(p);
                    j == i || !other.is_alive_active() || other.world_aabb
                        .intersects_ray(p, ray.normalize_or_z(), ray.length()).is_none()
                }))
                .ok_or_else(|| format!("no clear firing position on {:08x}", gs_scene.actors[i].form_id))?;
            let dir = target.sub(origin).normalize_or_z();
            match fire_hitscan_shot_ex(origin, dir, 38.0, 400.0, false, &gs_scene, &mut gs_runtimes, &mut rpg) {
                ShotOutcome::Actor(hit) if hit.actor_idx == i => {}
                other => return Err(format!("wrong hit on {:08x}: {other:?}", gs_scene.actors[i].form_id)),
            }
        }
    }
    let raiders_dead = raiders.iter().filter(|&&i| rpg.dead_actors.contains(&gs_scene.actors[i].form_id)).count();
    if raiders.is_empty() || raiders_dead < raiders.len() {
        return Err(format!(
            "Ghost Town Gunfight incomplete: {raiders_dead}/{} hostile actors dead",
            raiders.len()
        ));
    }
    println!(
        "[PASS 8/9] Forced-stage combat fixture. Ally tracers={}, Raider tracers={}, Dynamite AOE hits={} -> {} hostile actors defeated!",
        ally_tracers, raider_tracers, total_dyn_hits, raiders_dead
    );

    // 9. Save v4 JSON Round-Trip preserves all Phase B fields!
    let save_path = resolve_save_path(save_override);
    let sd = SaveData::from_runtime(
        "Goodsprings",
        world,
        [-68690.0, 3230.0, 8400.0],
        180.0,
        0.0,
        true,
        15.5,
        &rpg,
    );
    sd.write_to_file(&save_path)?;
    let loaded = SaveData::read_from_file(&save_path)?;
    let rt_rpg = loaded.into_rpg_state(esm);
    if !rt_rpg.hacked_terminals.contains(&term_inst.form_id)
        || shattered_ids.iter().any(|id| !rt_rpg.destroyed_refs.contains(id))
        || !rt_rpg.campfire_crafted
        || raiders.iter().any(|&i| !rt_rpg.dead_actors.contains(&gs_scene.actors[i].form_id))
    {
        return Err("Save JSON round-trip lost Phase B RPG state".into());
    }
    println!(
        "[PASS 9/9] Save JSON round-trip ({}) verified: hacked_terms={}, bottles={}/3, campfire={}, dead raiders persisted={}",
        save_path.display(),
        rt_rpg.hacked_terminals.len(),
        shattered_ids.len(),
        rt_rpg.campfire_crafted,
        raiders.len()
    );

    println!(
        "=== Phase B verification PASSED ({mode_tag}) in {:.2}s ===",
        t_all.elapsed().as_secs_f64()
    );
    Ok(())
}
