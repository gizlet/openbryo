//! Milestone M8b E2E verification (`--test-m8b`).
//!
//! Covers all M8b gameplay interactions, unconsumed script hooks, 640×480 layout invariants,
//! ZH localization cleanup, and `--screenshot-ui` CLI validation against real `FalloutNV.esm`.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{EsmIndex, LockData, AIDT_SERVICE_REPAIR};
use openbryo_formats::math::Vec3;
use openbryo_gfx::hud::{
    measure_messagebox_max_x, messagebox_should_stack, vkbd_activate, vkbd_move,
    MessageBoxUiState, PauseAction, PauseMenuState, VkbdAction, VKBD_KEYS,
};
use openbryo_gfx::i18n::{lock_difficulty_label_localized, UiLang};
use openbryo_pack::PACK_SCHEMA_VERSION;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::director::ScriptDirector;
use openbryo_world::gameplay::{
    npc_offers_repair, npc_repair_cost, npc_repair_skill, CampfireCraftSession, CraftStationKind,
    LockpickSession, LockpickTargetKind, NpcRepairOutcome, NpcRepairSession, TerminalEntryMeta,
    TerminalHackSession,
};
use openbryo_world::layer3::eligible_esm_traits;
use openbryo_world::minigames::localized_minigame_default;
use openbryo_world::music::RadioManager;
use openbryo_world::physics::SpatialCollider;
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{Perk, RpgState, Skill, Trait};
use openbryo_world::scene::{CameraSpawn, Scene, SceneStats};
use openbryo_world::script::{
    ScriptContext, ScriptVm, FN_SHOW_BARBER_MENU, FN_SHOW_PLASTIC_SURGEON_MENU,
    FN_SHOW_REPAIR_MENU, FN_SHOW_WARNING, FN_UNLOCK,
};

fn empty_scene() -> Scene {
    Scene {
        name: "M8bTest".into(),
        display_name: "M8bTest".into(),
        cell_form_id: None,
        cell_owner_id: None,
        encounter_zone_id: None,
        acoustic_space_id: None,
        is_interior: true,
        sun_dir: Vec3::new(0.0, 0.0, 1.0),
        sun_color: [1.0; 3],
        ambient_color: [0.5; 3],
        sky_color: [0.0; 3],
        ground_color: [0.0; 3],
        fog_color: [0.0; 3],
        fog_near: 100.0,
        fog_far: 1000.0,
        batches: Vec::new(),
        point_lights: Vec::new(),
        doors: Vec::new(),
        actors: Vec::new(),
        world_items: Vec::new(),
        containers: Vec::new(),
        activators: Vec::new(),
        terminals: Vec::new(),
        furniture: Vec::new(),
        target_bottles: Vec::new(),
        navmeshes: Vec::new(),
        markers: Vec::new(),
        triggers: Vec::new(),
        sound_emitters: Vec::new(),
        grass_patches: Vec::new(),
        particle_emitters: Vec::new(),
        placed_explosives: Vec::new(),
        building_footprints: Vec::new(),
        water: None,
        extra_water_planes: Vec::new(),
        swing_doors: Vec::new(),
        collider: SpatialCollider::default(),
        default_camera: CameraSpawn {
            pos: Vec3::ZERO,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
        },
        stats: SceneStats::default(),
    }
}

fn push_stmt(buf: &mut Vec<u8>, opcode: u16, args: &[u8]) {
    buf.extend_from_slice(&opcode.to_le_bytes());
    buf.extend_from_slice(&(args.len() as u16).to_le_bytes());
    buf.extend_from_slice(args);
}

pub fn run_test_m8b(
    packed: Option<&PackedDataset>,
    _vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
) -> Result<(), String> {
    println!("=== Milestone M8b E2E Verification ===");
    let mut passed = 0usize;
    let total = 12usize;

    // 0. Guard Pack schema version is at least 24.
    if PACK_SCHEMA_VERSION < 24 {
        return Err(format!(
            "PACK_SCHEMA_VERSION drifted: expected >= 24, got {PACK_SCHEMA_VERSION}"
        ));
    }

    // 1. FN_SHOW_REPAIR_MENU -> ScriptDirector -> NpcRepairSession (cap, cost, Barter discount, deduct, insufficient).
    {
        let mut bc = Vec::new();
        push_stmt(&mut bc, FN_SHOW_REPAIR_MENU, &[]);
        let mut rpg = RpgState::new_game(esm);
        let ctx = ScriptContext::default();
        let rep = ScriptVm::execute(&bc, &[], esm, &mut rpg, &ctx);
        if !rep.open_repair_menu {
            return Err("FN_SHOW_REPAIR_MENU did not set report.open_repair_menu".into());
        }
        let mut dir = ScriptDirector::new();
        let mut radiant = RadiantAiState::default();
        let mut runtimes = Vec::new();
        let scene = empty_scene();
        let out = dir.ingest_external_report(
            rep,
            &scene,
            esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
            Vec3::ZERO,
            12.0,
        );
        if !out.open_repair_menu {
            return Err("ScriptDirector did not forward open_repair_menu".into());
        }

        // Verify real AIDT repair service detection + Major Knight skill cap on raw ESM.
        if packed.is_none() {
            let repair_npcs = esm
                .npcs
                .values()
                .filter(|n| (n.services & AIDT_SERVICE_REPAIR) != 0)
                .count();
            if repair_npcs < 5 {
                return Err(format!(
                    "expected >= 5 NPCs with AIDT_SERVICE_REPAIR (0x0002_0000), got {repair_npcs}"
                ));
            }
            if let Some(mk) = esm
                .npcs
                .values()
                .find(|n| n.edid.eq_ignore_ascii_case("vMOMajorKnight"))
            {
                if !npc_offers_repair(esm, mk.form_id) {
                    return Err("Major Knight should offer repair service".into());
                }
                let cap = npc_repair_skill(esm, mk.form_id);
                if cap != 100 {
                    return Err(format!("Major Knight repair cap expected 100, got {cap}"));
                }
            }
        }

        let weap_id = esm
            .weapons
            .values()
            .find(|w| w.value >= 100)
            .map(|w| w.form_id)
            .ok_or("no weapon with value >= 100 found in ESM")?;
        rpg.add_item(esm, weap_id, 1);
        if let Some(it) = rpg.inventory.iter_mut().find(|i| i.form_id == weap_id) {
            it.condition = 40.0;
        }
        rpg.item_conditions.insert(weap_id, 40.0);

        let cost_low_barter = npc_repair_cost(esm, &rpg, weap_id, 40.0, 90.0);
        rpg.skill_points_spent[Skill::Barter.index()] = 80;
        let cost_high_barter = npc_repair_cost(esm, &rpg, weap_id, 40.0, 90.0);
        if cost_low_barter == 0 || cost_high_barter >= cost_low_barter {
            return Err(format!(
                "expected Barter discount on NPC repair cost: low={cost_low_barter}, high={cost_high_barter}"
            ));
        }

        let mut sess = NpcRepairSession::open_with_cap(0, "Major Knight", 90);
        let rows = sess.repairable_items(esm, &rpg);
        if rows.is_empty() || rows[0].cost != cost_high_barter {
            return Err(format!(
                "repairable_items mismatch: count={}, cost_expected={cost_high_barter}",
                rows.len()
            ));
        }
        rpg.caps = cost_high_barter.saturating_sub(1);
        match sess.repair_selected(esm, &mut rpg) {
            NpcRepairOutcome::InsufficientCaps { .. } => {}
            other => return Err(format!("expected InsufficientCaps, got {other:?}")),
        }
        rpg.caps = cost_high_barter + 25;
        match sess.repair_selected(esm, &mut rpg) {
            NpcRepairOutcome::Repaired { new_cond, cost, .. }
                if (new_cond - 90.0).abs() < 0.5 && cost == cost_high_barter => {}
            other => return Err(format!("expected Repaired to 90%, got {other:?}")),
        }
        if rpg.caps != 25 || (rpg.item_condition(weap_id) - 90.0).abs() >= 0.5 {
            return Err(format!(
                "post-repair state wrong: caps={}, cond={}",
                rpg.caps,
                rpg.item_condition(weap_id)
            ));
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: FN_SHOW_REPAIR_MENU + NpcRepairSession (cap, Barter discount, caps, repair)");
    }

    // 2. 2-pane Loot: deposit persists across reopen, unequips equipped gear, refuses quest items.
    {
        let mut rpg = RpgState::new_game(esm);
        let weap_id = esm
            .weapons
            .keys()
            .copied()
            .next()
            .ok_or("no weapon in ESM")?;
        let quest_item = esm
            .weapons
            .keys()
            .copied()
            .nth(1)
            .ok_or("need 2 weapons in ESM")?;
        rpg.add_item(esm, weap_id, 1);
        rpg.equipped_weapon = Some(weap_id);
        rpg.add_item(esm, quest_item, 1);
        rpg.quest_object_overrides.insert(quest_item, true);

        let cont_ref = 0x00F0_1234u32;
        if rpg.deposit_into_container(cont_ref, false, quest_item, 1) != 0 {
            return Err("deposit_into_container must refuse quest items".into());
        }
        if rpg.deposit_into_container(cont_ref, false, weap_id, 1) != 1 {
            return Err("deposit_into_container failed to store weapon".into());
        }
        if rpg.equipped_weapon.is_some() || rpg.item_count(weap_id) != 0 {
            return Err("deposited equipped weapon was not unequipped/removed".into());
        }
        let stored_cnt = rpg
            .container_contents
            .get(&cont_ref)
            .and_then(|v| v.iter().find(|i| i.form_id == weap_id))
            .map(|i| i.count)
            .unwrap_or(0);
        if stored_cnt != 1 {
            return Err(format!("stored item missing from container_contents: {stored_cnt}"));
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: 2-pane Loot deposit persists, unequips, and refuses quest items");
    }

    // 3. Pip-Boy Drop removes qty, unequips if equipped, reduces carry weight, refuses quest items.
    {
        let mut rpg = RpgState::new_game(esm);
        let weap_id = esm
            .weapons
            .values()
            .find(|w| w.weight >= 1.0)
            .map(|w| w.form_id)
            .ok_or("no weapon with weight >= 1.0")?;
        rpg.add_item(esm, weap_id, 2);
        rpg.equipped_weapon = Some(weap_id);
        let wt_before = rpg.carry_weight(esm);
        if rpg.drop_item(weap_id, 1) != 1 || rpg.item_count(weap_id) != 1 {
            return Err("drop_item(1) did not remove 1 copy".into());
        }
        if rpg.carry_weight(esm) >= wt_before {
            return Err("carry weight did not decrease after drop".into());
        }
        if rpg.drop_item(weap_id, 1) != 1 || rpg.equipped_weapon.is_some() {
            return Err("dropping final copy did not unequip weapon".into());
        }
        rpg.add_item(esm, weap_id, 1);
        rpg.quest_object_overrides.insert(weap_id, true);
        if rpg.drop_item(weap_id, 1) != 0 {
            return Err("drop_item must refuse quest items".into());
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: Pip-Boy drop_item removes qty, unequips, lowers weight, blocks quest items");
    }

    // 4. Pip-Boy Stats & Data data sources: 7 SPECIAL, 13 skills, NOTE parsing, RadioManager, CHAL.
    {
        let rpg = RpgState::new_game(esm);
        if rpg.effective_special().len() != 7 || rpg.all_skills().len() != 13 {
            return Err("SPECIAL/Skill counts mismatch".into());
        }
        if packed.is_none() {
            let text_notes = esm
                .notes
                .values()
                .filter(|n| n.note_type == 1 && !n.text.trim().is_empty())
                .count();
            if esm.notes.len() < 100 || text_notes < 50 {
                return Err(format!(
                    "expected >= 100 NOTE records (>= 50 text), got total={}, text={text_notes}",
                    esm.notes.len()
                ));
            }
        }
        let radio_mgr = RadioManager::from_esm(esm, &[]);
        if radio_mgr.all_stations().is_empty() {
            return Err("RadioManager discovered 0 stations for Pip-Boy Radio tab".into());
        }
        if esm.challenges.is_empty() {
            return Err("ESM has 0 CHAL records for Pip-Boy Challenges tab".into());
        }
        passed += 1;
        println!(
            "  [{passed}/{total}] PASS: Pip-Boy Stats/Data sources (7 SPECIAL, 13 skills, {} NOTE, {} stations, {} CHAL)",
            esm.notes.len(),
            radio_mgr.all_stations().len(),
            esm.challenges.len()
        );
    }

    // 5. MessageBox 5-button layout stacks vertically inside 640px width.
    {
        let mb = MessageBoxUiState {
            title: "幸运 38 号电梯".into(),
            body: "请选择前往楼层。".into(),
            buttons: vec![
                "大堂 (Lobby)".into(),
                "赌场楼层 (Casino Floor)".into(),
                "鸡尾酒廊 (Cocktail Lounge)".into(),
                "总统套房 (Presidential Suite)".into(),
                "顶层公寓 (Penthouse)".into(),
            ],
            selected: 1,
            icon_path: None,
        };
        if !messagebox_should_stack(&[90.0; 5], 10.0, 500.0) {
            return Err("5-button MessageBox must stack vertically".into());
        }
        let (min_x, max_x) = measure_messagebox_max_x(640.0, 480.0, UiLang::Zh, &mb);
        if min_x < 0.0 || max_x > 640.0 {
            return Err(format!("5-button MessageBox overflowed 640px: {min_x}..{max_x}"));
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: MessageBox 5-button layout fits 640px ({min_x:.1}..{max_x:.1})");
    }

    // 6. Terminal Chinese ITXT linked-safe unlock + SCDA FN_UNLOCK unlock + ZH status message.
    {
        let safe_ref = 0x00AA_BBCCu32;
        let mut rpg = RpgState::new_game(esm);
        let mut term = TerminalHackSession {
            terminal_ref_id: 0x00AA_0001,
            terminal_base_id: 0x00AA_0002,
            terminal_edid: "TestTermZh".into(),
            terminal_name: "测试终端".into(),
            difficulty: 0,
            required_science: 0,
            player_science: 50,
            linked_ref_id: Some(safe_ref),
            attempts_left: 4,
            max_attempts: 4,
            words: Vec::new(),
            password_idx: 0,
            tried: Vec::new(),
            selected: 0,
            history: Vec::new(),
            unlocked: true,
            locked_out: false,
            header_desc: "终端".into(),
            entries: vec![("解锁保险箱".into(), "已执行".into())],
            entry_meta: vec![TerminalEntryMeta::default()],
            selected_entry: 0,
            active_entry_body: None,
            body_scroll: 0,
            safe_unlocked: false,
            status_line: String::new(),
        };
        // A translated label alone must not authorize a linked lock change.
        term.activate_entry_localized(&mut rpg, true);
        if term.safe_unlocked || rpg.unlocked_refs.contains(&safe_ref) {
            return Err("Terminal text alone changed a linked lock".into());
        }
        push_stmt(&mut term.entry_meta[0].result_script, FN_UNLOCK, &[]);
        let msg = term
            .activate_entry_localized(&mut rpg, true)
            .ok_or("ZH terminal ITXT '解锁保险箱' did not unlock linked safe")?;
        if !term.safe_unlocked || !rpg.unlocked_refs.contains(&safe_ref) || !msg.contains("关联保险箱已解锁") {
            return Err(format!("ZH terminal unlock failed: safe={}, msg={msg:?}", term.safe_unlocked));
        }

        // Also verify SCDA FN_UNLOCK triggers even with arbitrary entry title.
        let safe_ref2 = 0x00AA_BBDDu32;
        let mut rpg2 = RpgState::new_game(esm);
        let mut scda = Vec::new();
        push_stmt(&mut scda, FN_UNLOCK, &[]);
        let mut term2 = term;
        term2.linked_ref_id = Some(safe_ref2);
        term2.safe_unlocked = false;
        term2.entries = vec![("诊断例程".into(), "OK".into())];
        term2.entry_meta = vec![TerminalEntryMeta {
            result_script: scda,
            ..Default::default()
        }];
        let _ = term2
            .activate_entry_localized(&mut rpg2, true)
            .ok_or("SCDA FN_UNLOCK entry did not unlock linked safe")?;
        if !rpg2.unlocked_refs.contains(&safe_ref2) {
            return Err("SCDA FN_UNLOCK did not insert safe_ref2 into unlocked_refs".into());
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: Terminal ZH status follows SCDA FN_UNLOCK, never ITXT alone");
    }

    // 7. PERK first-DATA parsing yields the exact 10 base FNV playable traits.
    {
        let traits = eligible_esm_traits(esm);
        if traits.len() != 10 {
            return Err(format!(
                "expected exact 10 playable base FNV traits from ESM PERK first-DATA, got {}",
                traits.len()
            ));
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: PERK first-DATA yields exact 10 playable base FNV traits");
    }

    // 8. Virtual keyboard navigation & typing (insert, space, backspace, confirm).
    {
        let mut buf = String::new();
        let mut cur = VKBD_KEYS.iter().position(|&k| k == "C").ok_or("missing C")?;
        if vkbd_activate(cur, &mut buf, 16) != VkbdAction::Inserted {
            return Err("vkbd insert failed".into());
        }
        cur = vkbd_move(cur, 1, 0);
        let _ = vkbd_activate(cur, &mut buf, 16);
        let spc = VKBD_KEYS.iter().position(|&k| k == "SPC").ok_or("missing SPC")?;
        let _ = vkbd_activate(spc, &mut buf, 16);
        let six = VKBD_KEYS.iter().position(|&k| k == "6").ok_or("missing 6")?;
        let _ = vkbd_activate(six, &mut buf, 16);
        if buf != "Cv 6" {
            return Err(format!("unexpected vkbd output: {buf:?}"));
        }
        let del = VKBD_KEYS.iter().position(|&k| k == "DEL").ok_or("missing DEL")?;
        if vkbd_activate(del, &mut buf, 16) != VkbdAction::Deleted || buf != "Cv " {
            return Err(format!("vkbd backspace failed: {buf:?}"));
        }
        let ok = VKBD_KEYS.iter().position(|&k| k == "OK").ok_or("missing OK")?;
        if vkbd_activate(ok, &mut buf, 16) != VkbdAction::Confirm {
            return Err("vkbd OK did not return Confirm".into());
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: Virtual keyboard D-pad navigation, insert, space, delete, confirm");
    }

    // 9. PauseAction::ToggleFreeFly hidden unless --cheats is enabled.
    {
        let normal = PauseMenuState::with_cheats(false);
        let cheat = PauseMenuState::with_cheats(true);
        if PauseAction::ALL.contains(&PauseAction::ToggleFreeFly)
            || !PauseAction::ALL_WITH_CHEATS.contains(&PauseAction::ToggleFreeFly)
        {
            return Err("PauseAction::ToggleFreeFly gating mismatch".into());
        }
        if normal.cheats_enabled || !cheat.cheats_enabled {
            return Err("PauseMenuState::with_cheats flag mismatch".into());
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: PauseAction::ToggleFreeFly hidden when cheats_enabled == false");
    }

    // 10. FN_SHOW_WARNING / FN_SHOW_BARBER_MENU / FN_SHOW_PLASTIC_SURGEON_MENU propagated without dropping.
    {
        let mut bc = Vec::new();
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        let w = b"M8bWarn";
        a.extend_from_slice(&(w.len() as u16).to_le_bytes());
        a.extend_from_slice(w);
        push_stmt(&mut bc, FN_SHOW_WARNING, &a);
        push_stmt(&mut bc, FN_SHOW_BARBER_MENU, &[]);
        push_stmt(&mut bc, FN_SHOW_PLASTIC_SURGEON_MENU, &[]);

        let mut rpg = RpgState::new_game(esm);
        let rep = ScriptVm::execute(&bc, &[], esm, &mut rpg, &ScriptContext::default());
        let mut dir = ScriptDirector::new();
        let mut radiant = RadiantAiState::default();
        let mut runtimes = Vec::new();
        let scene = empty_scene();
        let out = dir.ingest_external_report(
            rep,
            &scene,
            esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
            Vec3::ZERO,
            12.0,
        );
        if out.warning_messages != vec!["M8bWarn".to_string()]
            || !out.open_barber_menu
            || !out.open_plastic_surgeon_menu
        {
            return Err(format!(
                "script hook propagation failed: warn={:?}, barber={}, surgeon={}",
                out.warning_messages, out.open_barber_menu, out.open_plastic_surgeon_menu
            ));
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: FN_SHOW_WARNING / barber / plastic surgeon hooks propagated");
    }

    // 11. ZH localization assertions (Lockpick, Craft, no duplicate "神枪手", Blackjack "二十一点", defaults).
    {
        for (lvl, exp) in [
            (0u8, "已解锁"),
            (20, "非常简单"),
            (40, "简单"),
            (60, "中等"),
            (80, "困难"),
            (100, "非常困难"),
            (255, "需要钥匙"),
        ] {
            let got = lock_difficulty_label_localized(lvl, UiLang::Zh);
            if got != exp {
                return Err(format!("lock_difficulty_label_localized({lvl}) = {got:?}, expected {exp:?}"));
            }
        }
        let lp = LockpickSession::open_with_skill_localized(
            LockpickTargetKind::Container(0),
            0x1234,
            "箱子",
            LockData { level: 25, key_form_id: None, flags: 0 },
            30,
            true,
        );
        if !lp.status_hint.chars().any(|c| c as u32 > 127) {
            return Err(format!("LockpickSession ZH hint is not localized: {:?}", lp.status_hint));
        }
        let mut rpg = RpgState::new_game(esm);
        let mut craft = CampfireCraftSession::from_esm(esm, &rpg, CraftStationKind::Campfire);
        let _ = craft.craft_selected_localized(esm, &mut rpg, true);
        if !craft.recipes.is_empty() && !craft.status_line.chars().any(|c| c as u32 > 127) {
            return Err(format!("Craft ZH status_line is not localized: {:?}", craft.status_line));
        }

        // No duplicate "神枪手" across perks and traits.
        if UiLang::Zh.trait_name(Trait::TriggerDiscipline.id()) != "严控扳机" {
            return Err(format!(
                "TriggerDiscipline ZH expected '严控扳机', got {:?}",
                UiLang::Zh.trait_name(Trait::TriggerDiscipline.id())
            ));
        }
        let mut seen_zh = HashSet::new();
        for t in Trait::ALL {
            let n = UiLang::Zh.trait_name(t.id());
            if !seen_zh.insert(n) {
                return Err(format!("duplicate ZH trait name: {n:?}"));
            }
        }
        for p in Perk::ALL {
            let n = UiLang::Zh.perk_name(p.id());
            if n == "神枪手" && !matches!(p, Perk::Gunslinger) {
                return Err(format!("unexpected perk named '神枪手': {p:?}"));
            }
        }
        if localized_minigame_default("Mojave Casino", true) == "Mojave Casino" {
            return Err("localized_minigame_default failed to localize 'Mojave Casino'".into());
        }
        if localized_minigame_default("Mojave Starter Deck", true) == "Mojave Starter Deck" {
            return Err("localized_minigame_default failed to localize 'Mojave Starter Deck'".into());
        }
        if localized_minigame_default("Caravan Player", true) == "Caravan Player" {
            return Err("localized_minigame_default failed to localize 'Caravan Player'".into());
        }
        let minigames_src = include_str!("../../openbryo-world/src/minigames.rs");
        if minigames_src.contains("黑杰克") || !minigames_src.contains("二十一点") {
            return Err("minigames.rs must unify Blackjack ZH name to '二十一点'".into());
        }
        passed += 1;
        println!("  [{passed}/{total}] PASS: ZH localization (Lockpick, Craft, Trait/Perk uniqueness, 二十一点, defaults)");
    }

    // 12. Unknown --screenshot-ui returns exit code 2.
    {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
        let exe_name = exe
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if exe_name.starts_with("ld-linux") || exe_name.starts_with("ld-musl") {
            // When launched via a runtime dynamic loader (e.g. `gizlet-run`), `current_exe()`
            // resolves to the loader rather than `openbryo`; validate the CLI guard directly.
            if crate::is_known_screenshot_ui_mode("no-such-mode-m8b") {
                return Err("is_known_screenshot_ui_mode accepted 'no-such-mode-m8b'".into());
            }
            passed += 1;
            println!("  [{passed}/{total}] PASS: Unknown --screenshot-ui rejected (in-process guard under dynamic loader)");
        } else {
            let out = Command::new(exe)
                .arg("--data")
                .arg(data_dir)
                .arg("--screenshot-ui")
                .arg("no-such-mode-m8b")
                .output()
                .map_err(|e| format!("spawn child failed: {e}"))?;
            let code = out.status.code();
            let stderr = String::from_utf8_lossy(&out.stderr);
            if code != Some(2) || !stderr.contains("unknown --screenshot-ui") {
                return Err(format!(
                    "unknown --screenshot-ui expected exit 2, got code={code:?}, stderr={stderr:?}"
                ));
            }
            passed += 1;
            println!("  [{passed}/{total}] PASS: Unknown --screenshot-ui rejected with exit code 2");
        }
    }

    println!("=== Milestone M8b E2E: {passed}/{total} PASSED ===");
    Ok(())
}
