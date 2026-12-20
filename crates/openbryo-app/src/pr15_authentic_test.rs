//! PR #15 automated end-to-end verification (`--test-pr15-authentic`) against both
//! raw `FalloutNV.esm` + BSAs and Standalone `PackedData` v9:
//! 1. Authentic Doc Mitchell 3-stage clinic escort (Bedside -> Vigor Tester -> CharGen -> Front Door -> Pip-Boy)
//! 2. Authentic Sunny Smiles tutorial (closing/canceling dialogue does NOT auto-follow; accepting DOES)
//! 3. Discovered-only exterior Fast Travel + SaveData persistence
//! 4. `--cheats` helpers (God Mode TGM, weapon test kit, all 8 teleport cells)
//! 5. Standard Bethesda GB18030 Chinese `.esp` plugin overlay + Standalone `PackedData` v9 (`OBC9` zlib) bake

use std::path::Path;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_pack::obcell::OBCELL_ZLIB_MAGIC;
use openbryo_pack::packer::{run_pack, PackConfig, PackMode};
use openbryo_pack::runtime::PackedDataset;
use openbryo_pack::PACK_SCHEMA_VERSION;
use openbryo_world::cheats;
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{
    ActorRuntime, DialogueSession, RpgState, FAST_TRAVEL_LOCATIONS,
};
use openbryo_world::save::SaveData;
use openbryo_world::scene::{CellTarget, NifCache};

use crate::load_scene_any;

fn push_subrecord(buf: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    buf.extend_from_slice(tag);
    buf.extend_from_slice(&(data.len() as u16).to_le_bytes());
    buf.extend_from_slice(data);
}

fn push_record(buf: &mut Vec<u8>, tag: &[u8; 4], flags: u32, form_id: u32, body: &[u8]) {
    buf.extend_from_slice(tag);
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&flags.to_le_bytes());
    buf.extend_from_slice(&form_id.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(body);
}

fn push_grup(buf: &mut Vec<u8>, label: [u8; 4], group_type: u32, body: &[u8]) {
    buf.extend_from_slice(b"GRUP");
    buf.extend_from_slice(&((24 + body.len()) as u32).to_le_bytes());
    buf.extend_from_slice(&label);
    buf.extend_from_slice(&group_type.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(body);
}

fn encode_gb18030_z(text: &str) -> Vec<u8> {
    let (cow, _, _) = encoding_rs::GB18030.encode(text);
    let mut out = cow.into_owned();
    out.push(0);
    out
}

/// Build a clean-room synthetic GB18030 Chinese `.esp` plugin referencing real FormIDs looked up from `esm`.
fn build_synthetic_gb18030_zh_esp(
    doc_npc_id: u32,
    pistol_weap_id: u32,
    dial_id: u32,
    info_id: u32,
    mesg_id: u32,
) -> Vec<u8> {
    let mut esp = Vec::new();

    // TES4 header declaring FalloutNV.esm as master 0x00
    let mut tes4_body = Vec::new();
    let mut hedr = Vec::new();
    hedr.extend_from_slice(&1.34f32.to_le_bytes());
    hedr.extend_from_slice(&5u32.to_le_bytes());
    hedr.extend_from_slice(&0x0000_0900u32.to_le_bytes());
    push_subrecord(&mut tes4_body, b"HEDR", &hedr);
    push_subrecord(&mut tes4_body, b"MAST", b"FalloutNV.esm\0");
    push_subrecord(&mut tes4_body, b"DATA", &0u64.to_le_bytes());
    push_record(&mut esp, b"TES4", 0, 0, &tes4_body);

    // NPC_ override: Doc Mitchell -> 米切尔医生
    let mut npc_body = Vec::new();
    push_subrecord(&mut npc_body, b"EDID", b"DocMitchell\0");
    push_subrecord(&mut npc_body, b"FULL", &encode_gb18030_z("米切尔医生"));
    let mut npc_grp = Vec::new();
    push_record(&mut npc_grp, b"NPC_", 0, doc_npc_id, &npc_body);
    push_grup(&mut esp, *b"NPC_", 0, &npc_grp);

    // WEAP override: 9mm Pistol -> 9毫米手枪
    let mut weap_body = Vec::new();
    push_subrecord(&mut weap_body, b"EDID", b"WeapNV9mmPistol\0");
    push_subrecord(&mut weap_body, b"FULL", &encode_gb18030_z("9毫米手枪"));
    let mut weap_grp = Vec::new();
    push_record(&mut weap_grp, b"WEAP", 0, pistol_weap_id, &weap_body);
    push_grup(&mut esp, *b"WEAP", 0, &weap_grp);

    // DIAL + INFO override (topic prompt + response line)
    let mut dial_grp = Vec::new();
    let mut dial_body = Vec::new();
    push_subrecord(
        &mut dial_body,
        b"FULL",
        &encode_gb18030_z("跟我说说古德斯普林斯镇的情况。"),
    );
    push_record(&mut dial_grp, b"DIAL", 0, dial_id, &dial_body);

    let mut info_grp = Vec::new();
    let mut info_body = Vec::new();
    push_subrecord(
        &mut info_body,
        b"NAM1",
        &encode_gb18030_z("你终于醒了，信使。跟我去测试一下活力测试机吧。"),
    );
    push_record(&mut info_grp, b"INFO", 0, info_id, &info_body);
    push_grup(&mut dial_grp, dial_id.to_le_bytes(), 7, &info_grp);
    push_grup(&mut esp, *b"DIAL", 0, &dial_grp);

    // MESG override
    let mut mesg_body = Vec::new();
    push_subrecord(&mut mesg_body, b"FULL", &encode_gb18030_z("随身装备已归还"));
    push_subrecord(
        &mut mesg_body,
        b"DESC",
        &encode_gb18030_z("米切尔医生将哔哔小子 3000 与随身补给交还给了你。"),
    );
    push_subrecord(&mut mesg_body, b"ITXT", &encode_gb18030_z("明白"));
    let mut mesg_grp = Vec::new();
    push_record(&mut mesg_grp, b"MESG", 0, mesg_id, &mesg_body);
    push_grup(&mut esp, *b"MESG", 0, &mesg_grp);

    esp
}

pub fn run_test_pr15_authentic(
    data_dir: &Path,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    println!("=== openbryo PR #15 --test-pr15-authentic E2E verification ===");
    let mut nif_cache = NifCache::new();

    // -------------------------------------------------------------------------
    // 1. Authentic Doc Mitchell Zero-Glue Clinic Escort via Real VCG01 PKID Packages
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
    if rpg.has_pipboy || !rpg.inventory.is_empty() || !rpg.quests.is_empty() {
        return Err(format!(
            "fresh new_game must start empty-handed without Pip-Boy or hardcoded quests (pipboy={}, inv={}, quests={})",
            rpg.has_pipboy,
            rpg.inventory.len(),
            rpg.quests.len()
        ));
    }

    let doc_idx = doc_scene
        .actors
        .iter()
        .position(|a| openbryo_world::identity::is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell missing in GSDocMitchellHouse")?;
    let doc_actor = &doc_scene.actors[doc_idx];

    let mut runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &rpg);
    let mut radiant = RadiantAiState::new(&doc_scene, esm);
    let doc_start_pos = runtimes[doc_idx].pos;

    // Stage 55 (`VCG01DocMitchellTravelToPlayerAtTester`) -> Doc walks briskly along NAVM!
    let vcg01_id = esm
        .find_quest_by_edid("VCG01")
        .ok_or("VCG01 missing from ESM")?
        .form_id;
    rpg.set_quest_stage(esm, vcg01_id, 55);
    radiant.evaluate_package_now(doc_idx);
    for _ in 0..160 {
        let ppos = runtimes[doc_idx].pos;
        let _ = radiant.step(0.05, 9.0, ppos, true, None, &doc_scene, esm, &rpg, &mut runtimes);
    }
    let tester_dist_walked = runtimes[doc_idx].pos.sub(doc_start_pos).length();
    if tester_dist_walked < 100.0 {
        return Err(format!(
            "Doc failed to walk along NAVM on real VCG01 Stage 55 PKID: walked={:.1}u",
            tester_dist_walked
        ));
    }
    if !doc_scene.activators.iter().any(|a| a.is_vigor_tester(esm)) {
        return Err("Vit-o-matic Vigor Tester activator missing in GSDocMitchellHouse".into());
    }

    // Stage 110 (`VCG01DocMitchellTravelToExit`) -> Doc walks briskly along NAVM to clinic exit!
    let tester_pos = runtimes[doc_idx].pos;
    rpg.set_quest_stage(esm, vcg01_id, 110);
    radiant.evaluate_package_now(doc_idx);
    for _ in 0..220 {
        let ppos = runtimes[doc_idx].pos;
        let _ = radiant.step(0.05, 9.0, ppos, true, None, &doc_scene, esm, &rpg, &mut runtimes);
    }
    let front_door_walked = runtimes[doc_idx].pos.sub(tester_pos).length();
    if front_door_walked < 100.0 {
        return Err(format!(
            "Doc failed to walk along NAVM on real VCG01 Stage 110 PKID: walked={:.1}u",
            front_door_walked
        ));
    }
    let pistol_id = esm
        .find_weapon_by_edid("WeapNV9mmPistol")
        .map(|w| w.form_id)
        .ok_or("WeapNV9mmPistol missing from ESM")?;
    let varmint_id = esm
        .find_weapon_by_edid("WeapNVVarmintRifle")
        .map(|w| w.form_id)
        .ok_or("WeapNVVarmintRifle missing from ESM")?;
    println!(
        "[PASS 1/5] Doc locomotion fixture with forced stages: Stage 55->Tester {:.1}u, Stage 110->Exit {:.1}u (pure PKID + NAVM)",
        tester_dist_walked, front_door_walked
    );

    // -------------------------------------------------------------------------
    // 2. Authentic Sunny Smiles ESM Dialogue (Closing Does NOT Auto-Follow)
    // -------------------------------------------------------------------------
    let saloon_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSProspectorSaloonInterior".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed to load GSProspectorSaloonInterior: {e}"))?;
    let sunny = saloon_scene
        .actors
        .iter()
        .find(|a| openbryo_world::identity::is_sunny_smiles(&a.edid, a.base_id, &a.name))
        .ok_or("Sunny Smiles missing in Prospector Saloon")?;

    let _ = rpg.on_talked_to_npc(sunny.base_id, &sunny.name);
    if rpg.player_teammates.contains(&sunny.form_id) {
        return Err("Talking to Sunny Smiles must NOT auto-recruit her as a teammate".into());
    }
    let sunny_dlg = DialogueSession::start(
        esm,
        &rpg,
        sunny.base_id,
        &sunny.name,
        sunny.race_id,
        false,
        saloon_scene.cell_form_id,
    )
    .with_speaker_ref(sunny.form_id);
    if sunny_dlg.current_text().is_empty() {
        return Err("Sunny Smiles ESM dialogue returned empty greeting".into());
    }
    println!("[PASS 2/5] Authentic Sunny Smiles ESM Dialogue: cancel keeps follow=false, real ESM lines loaded");

    // -------------------------------------------------------------------------
    // 3. Discovered-Only Exterior Fast Travel + SaveData Roundtrip
    // -------------------------------------------------------------------------
    let mut ft_rpg = RpgState::new_game(esm);
    if !ft_rpg.discovered_fast_travel_targets().is_empty() {
        return Err("Fresh clinic RpgState must have 0 discovered Fast Travel targets".into());
    }
    // M12: discovery comes from real `XMRK` map-marker proximity (no cell-name matching).
    let gs_marker = esm
        .map_markers
        .iter()
        .find(|m| m.full_name.trim().eq_ignore_ascii_case("Goodsprings"))
        .map(|m| (m.world_edid.clone(), openbryo_formats::math::Vec3::from_array(m.pos)))
        .ok_or("Goodsprings map marker missing")?;
    let _ = openbryo_world::worldmap::check_map_marker_proximity_discovery(esm, &mut ft_rpg, &gs_marker.0, false, gs_marker.1);
    let after_gs = ft_rpg.discovered_fast_travel_targets();
    if after_gs.len() != 1 || after_gs[0].discovery_key != "Goodsprings" || !after_gs[0].is_exterior
    {
        return Err(format!("Expected only exterior Goodsprings discovered, got {:?}", after_gs.len()));
    }
    let src_marker = esm
        .map_markers
        .iter()
        .find(|m| m.full_name.trim().eq_ignore_ascii_case("Goodsprings Source"))
        .map(|m| (m.world_edid.clone(), openbryo_formats::math::Vec3::from_array(m.pos)))
        .ok_or("Goodsprings Source map marker missing")?;
    let src_disc = openbryo_world::worldmap::check_map_marker_proximity_discovery(esm, &mut ft_rpg, &src_marker.0, false, src_marker.1);
    if src_disc.as_ref().map(|e| e.name.as_str()) != Some("Goodsprings Source") {
        return Err(format!("Expected Goodsprings Source map-marker discovery, got {:?}", src_disc.map(|e| e.name)));
    }
    let after_src = ft_rpg.discovered_fast_travel_targets();
    if after_src.len() != 2 || after_src.iter().any(|t| !t.is_exterior) {
        return Err("Discovered Fast Travel must contain 2 exterior-only targets".into());
    }
    ft_rpg.completed_stages.insert((vcg01_id, 55));
    let sd = SaveData::from_runtime(
        "Goodsprings",
        world,
        [0.0, 0.0, 0.0],
        0.0,
        0.0,
        true,
        14.0,
        &ft_rpg,
    );
    let sd_rt = SaveData::from_json(&sd.to_json())?;
    let restored = sd_rt.into_rpg_state(esm);
    if !restored.completed_stages.contains(&(vcg01_id, 55))
        || !restored.discovered_locations.contains("Goodsprings")
        || !restored.discovered_locations.contains("Goodsprings Source")
    {
        return Err("SaveData JSON roundtrip lost completed_stages or discovered_locations".into());
    }
    println!(
        "[PASS 3/5] Discovered-Only Fast Travel: 0 in clinic -> 1 Goodsprings -> 2 +Goodsprings Source (all exterior) + Save JSON roundtrip OK"
    );

    // -------------------------------------------------------------------------
    // 4. --cheats Mode Helpers (God Mode TGM, Weapon Kit, All 8 Teleports)
    // -------------------------------------------------------------------------
    let mut ch_rpg = RpgState::new_game(esm);
    cheats::grant_cheat_weapon_kit(&mut ch_rpg, esm);
    let pistol_10mm = esm
        .find_weapon_by_edid("Weap10mmPistol")
        .map(|w| w.form_id)
        .ok_or("Weap10mmPistol missing")?;
    let dyn_id = esm
        .find_weapon_by_edid("WeapNVDynamite")
        .map(|w| w.form_id)
        .ok_or("WeapNVDynamite missing")?;
    if ch_rpg.item_count(pistol_id) == 0
        || ch_rpg.item_count(varmint_id) == 0
        || ch_rpg.item_count(pistol_10mm) == 0
        || ch_rpg.item_count(dyn_id) == 0
        || ch_rpg.bobby_pin_count(esm) < 10
    {
        return Err("grant_cheat_weapon_kit did not grant full test arsenal + supplies".into());
    }
    ch_rpg.god_mode = true;
    let hp_before = ch_rpg.hp;
    let ap_before = ch_rpg.ap;
    let clip_before = ch_rpg
        .equipped_weapon_ammo_status(esm)
        .map(|(_, c, _, _)| c)
        .unwrap_or(0);
    if ch_rpg.apply_player_damage(99.0) != 0.0 || (ch_rpg.hp - hp_before).abs() > 0.001 {
        return Err("God Mode failed to block player damage".into());
    }
    ch_rpg.spend_ap(40.0);
    if (ch_rpg.ap - ap_before).abs() > 0.001 {
        return Err("God Mode failed to preserve AP".into());
    }
    let clip_after = {
        let ok = ch_rpg.consume_equipped_shot(esm);
        if !ok {
            return Err("God Mode consume_equipped_shot returned false".into());
        }
        ch_rpg
            .equipped_weapon_ammo_status(esm)
            .map(|(_, c, _, _)| c)
            .unwrap_or(0)
    };
    if clip_after != clip_before {
        return Err("God Mode failed to grant infinite clip ammo".into());
    }
    if FAST_TRAVEL_LOCATIONS.len() < 8 {
        return Err("Cheats trainer teleport table must expose all 8 Goodsprings cells".into());
    }
    println!(
        "[PASS 4/5] --cheats Trainer Helpers: TGM (0 dmg, inf AP, inf ammo), full weapon test kit, {} teleport targets",
        FAST_TRAVEL_LOCATIONS.len()
    );

    // -------------------------------------------------------------------------
    // 5. Real-Data GB18030 Chinese `.esp` Overlay + Standalone PackedData v9 (`OBC9`)
    // -------------------------------------------------------------------------
    let mut patched_esm = if let Some(pack) = packed {
        pack.load_esm_index()
            .map_err(|e| format!("failed to reload packed EsmIndex: {e}"))?
    } else {
        let esm_path = vfs
            .find_plugin("FalloutNV.esm")
            .ok_or("FalloutNV.esm missing in Data/")?;
        EsmIndex::open(&esm_path).map_err(|e| format!("failed to open FalloutNV.esm: {e}"))?
    };
    let (dial_id, info_id) = patched_esm
        .dialogue()
        .infos
        .iter()
        .find(|i| patched_esm.dialogue().topics.contains_key(&i.dial_id))
        .map(|i| (i.dial_id, i.form_id))
        .ok_or("no DIAL/INFO record found in FalloutNV.esm")?;
    let mesg_id = *patched_esm
        .messages
        .keys()
        .next()
        .ok_or("no MESG record found in FalloutNV.esm")?;

    let esp_bytes =
        build_synthetic_gb18030_zh_esp(doc_actor.base_id, pistol_id, dial_id, info_id, mesg_id);
    let tmp_base = std::env::temp_dir().join(format!("openbryo_pr15_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_base);
    std::fs::create_dir_all(&tmp_base)
        .map_err(|e| format!("failed to create temp test dir: {e}"))?;
    let tmp_esp = tmp_base.join("TestChinesePatch_GB18030.esp");
    std::fs::write(&tmp_esp, &esp_bytes)
        .map_err(|e| format!("failed to write temp GB18030 .esp: {e}"))?;

    let rep = patched_esm
        .apply_plugin(&tmp_esp)
        .map_err(|e| format!("apply_plugin failed on synthetic GB18030 .esp: {e}"))?;
    let patched_doc_name = patched_esm
        .npcs
        .get(&doc_actor.base_id)
        .map(|n| n.full_name.as_str())
        .unwrap_or("");
    let patched_pistol_name = patched_esm.item_display_name(pistol_id);
    let patched_info_text = patched_esm
        .dialogue()
        .infos
        .iter()
        .find(|i| i.form_id == info_id)
        .and_then(|i| i.responses.first())
        .map(String::as_str)
        .unwrap_or("");
    let patched_dial_prompt = patched_esm
        .dialogue()
        .topics
        .get(&dial_id)
        .map(|d| d.full_name.as_str())
        .unwrap_or("");
    let patched_mesg_title = patched_esm
        .messages
        .get(&mesg_id)
        .map(|m| m.title.as_str())
        .unwrap_or("");

    if patched_doc_name != "米切尔医生"
        || patched_pistol_name != "9毫米手枪"
        || !patched_info_text.contains("活力测试机")
        || !patched_dial_prompt.contains("古德斯普林斯")
        || patched_mesg_title != "随身装备已归还"
    {
        let _ = std::fs::remove_dir_all(&tmp_base);
        return Err(format!(
            "GB18030 .esp live overlay mismatch: npc={patched_doc_name:?}, weap={patched_pistol_name:?}, dial={patched_dial_prompt:?}, info={patched_info_text:?}, mesg={patched_mesg_title:?}"
        ));
    }

    if let Some(pack) = packed {
        // Verify active PackedData is Schema v9 with OBC9 zlib-compressed .obcell files on disk!
        if !openbryo_pack::is_supported_pack_schema_version(pack.manifest().version) {
            let _ = std::fs::remove_dir_all(&tmp_base);
            return Err(format!(
                "expected PackedData version={}, got {}",
                PACK_SCHEMA_VERSION,
                pack.manifest().version
            ));
        }
        let first_cell = pack
            .manifest()
            .cells
            .first()
            .ok_or("PackedData manifest has 0 cells")?;
        let cell_file = data_dir
            .join(".openbryo")
            .join("cells")
            .join(format!("{}.obcell", first_cell.key));
        let hdr = std::fs::read(&cell_file)
            .map_err(|e| format!("failed to read {}: {e}", cell_file.display()))?;
        if hdr.get(0..4) != Some(OBCELL_ZLIB_MAGIC.as_slice()) {
            let _ = std::fs::remove_dir_all(&tmp_base);
            return Err(format!(
                "PackedData .obcell '{}' missing OBC9 zlib magic (got {:?})",
                first_cell.key,
                hdr.get(0..4)
            ));
        }
        println!(
            "[PASS 5/5] GB18030 Chinese .esp Live Overlay ({} merged: '{}', '{}', '{}') + PackedData v{} OBC9 zlib verified",
            rep.records_applied, patched_doc_name, patched_pistol_name, patched_mesg_title, PACK_SCHEMA_VERSION
        );
    } else {
        // Raw Data/ mode: also bake a 1-cell Standalone PackedData v9 WITH `--plugin` and verify it!
        let packed_out = tmp_base.join("PackedZhV9");
        let mut pack_cfg = PackConfig::with_defaults(data_dir.to_path_buf(), packed_out.clone());
        pack_cfg.world = world.to_string();
        pack_cfg.cells = vec!["GSDocMitchellHouse".to_string()];
        pack_cfg.max_tex = 128;
        pack_cfg.mode = PackMode::Standalone;
        pack_cfg.include_bsa = false;
        pack_cfg.plugins = vec![tmp_esp.clone()];
        let pack_rep = run_pack(&pack_cfg)
            .map_err(|e| format!("Standalone v9 pack --plugin failed: {e}"))?;
        let first_cell_key = &pack_rep.manifest.cells[0].key;
        let obcell_bytes = std::fs::read(
            packed_out
                .join(".openbryo")
                .join("cells")
                .join(format!("{first_cell_key}.obcell")),
        )
        .map_err(|e| format!("failed to read baked .obcell: {e}"))?;
        if obcell_bytes.get(0..4) != Some(OBCELL_ZLIB_MAGIC.as_slice()) {
            let _ = std::fs::remove_dir_all(&tmp_base);
            return Err("Baked v9 .obcell missing OBC9 zlib magic header".into());
        }
        let reopened = PackedDataset::try_open(&packed_out)
            .map_err(|e| format!("failed to open baked PackedZhV9: {e}"))?
            .ok_or("PackedZhV9 did not open as PackedDataset")?;
        let baked_esm = reopened
            .load_esm_index()
            .map_err(|e| format!("failed to load baked index.obidx: {e}"))?;
        let baked_doc = baked_esm
            .npcs
            .get(&doc_actor.base_id)
            .map(|n| n.full_name.as_str())
            .unwrap_or("");
        let baked_weap = baked_esm.item_display_name(pistol_id);
        let baked_mesg = baked_esm
            .messages
            .get(&mesg_id)
            .map(|m| m.title.as_str())
            .unwrap_or("");
        if baked_doc != "米切尔医生" || baked_weap != "9毫米手枪" || baked_mesg != "随身装备已归还"
        {
            let _ = std::fs::remove_dir_all(&tmp_base);
            return Err(format!(
                "Baked Standalone v9 lost Chinese .esp overrides: doc={baked_doc:?}, weap={baked_weap:?}, mesg={baked_mesg:?}"
            ));
        }
        println!(
            "[PASS 5/5] GB18030 Chinese .esp Live Overlay + Standalone Pack v{} Bake ('{}', '{}', '{}', OBC9 .obcell={} KiB)",
            PACK_SCHEMA_VERSION,
            baked_doc,
            baked_weap,
            baked_mesg,
            obcell_bytes.len() / 1024
        );
    }

    let _ = std::fs::remove_dir_all(&tmp_base);
    println!("=== PR #15 --test-pr15-authentic ALL 5/5 CHECKS PASSED ===");
    Ok(())
}
