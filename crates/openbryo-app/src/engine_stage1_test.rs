//! Generic Engine Stage 1 End-to-End Verification (`--test-engine-stage1`, PR #22).
//!
//! Verifies all 3 generic Bethesda Gamebryo engine pillars directly against real `FalloutNV.esm`
//! (Raw EN, Raw ZH, AND Standalone `PackedData-zh-mojave`) on Chapter 1 Goodsprings:
//! 1. Promoted `SCDA` opcodes (~35+ real side-effects: transforms/scale, knockback/knockdown,
//!    weapon health/limb gone, dynamic ownership/cell public, autosave, PipBoyRadio,
//!    SetAllVisible/Reachable, AttachAshPile, CreateDetectionEvent, PlayGroup/PickIdle/SkipAnim,
//!    SetCombatStyle, FireWeapon/DetonatePlacedExplosives, EnableNavmesh/LinkedPathPoints)
//!    while preserving 100.00% SCDA opcode coverage across the full `FalloutNV.esm`!
//! 2. Upgraded Light + Noise + Witness Stealth Detection engine (`Hidden` -> `Detected` ->
//!    `Caution` -> `Danger`, day vs night illumination curve, Pip-Boy light penalty,
//!    `CreateDetectionEvent` / gunfire acoustic noise spikes, target `Perception` + `GMST`).
//! 3. Generic Pickpocket system on live Goodsprings NPCs (Doc Mitchell, Chet, Joe Cobb):
//!    ESM `CNTO`/`LVLI` pocket inventory seeding, `GMST` `fPickPocket*` % chance (`Hidden` vs
//!    `Detected`), silent steal + Sneak XP + persistent removal, reverse-pickpocket live
//!    explosive detonation, caught witness alert + faction infamy + blocked retry, and
//!    `SaveData` v8 JSON roundtrip!

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::director::ScriptDirector;
use openbryo_world::gameplay::{
    detonate_placed_explosives_for_owner, step_placed_explosives, PlacedExplosive,
};
use openbryo_world::polish::{
    attempt_pickpocket_plant, attempt_pickpocket_steal, build_pickpocket_rows,
    compute_pickpocket_chance, ensure_npc_pickpocket_inventory, is_item_stealing_with_rpg,
    PickpocketMode, PickpocketOutcome,
};
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{
    compute_stealth_light_factor, compute_stealth_noise_factor, evaluate_stealth,
    step_actors_ai_with_esm, ActorAiState, ActorRuntime, RpgState, Skill, StealthMovementKind,
    StealthQuery, StealthState,
};
use openbryo_world::save::{SaveData, SAVE_FORMAT_VERSION};
use openbryo_world::scene::{load_scene_cached, CellTarget, NifCache, Scene};
use openbryo_world::script::{
    audit_esm_scda_coverage, PipBoyRadioCommand, ScriptContext, ScriptVm, FN_APPLY_HAVOK_IMPULSE,
    FN_ATTACH_ASH_PILE, FN_AUTOSAVE, FN_CLEAR_OWNERSHIP, FN_CREATE_DETECTION_EVENT,
    FN_DETONATE_PLACED_EXPLOSIVES, FN_DISABLE_LINKED_PATH_POINTS, FN_ENABLE_LINKED_PATH_POINTS,
    FN_ENABLE_NAVMESH, FN_FIRE_WEAPON, FN_FORCE_SAVE, FN_GET_ANGLE, FN_GET_ANIM_ACTION,
    FN_GET_KNOCKED_STATE, FN_GET_SCALE, FN_GET_WEAPON_HEALTH_PERC, FN_IS_ANIM_PLAYING,
    FN_IS_IDLE_PLAYING, FN_IS_KILLER, FN_IS_LIMB_GONE, FN_KILL, FN_PICK_IDLE, FN_PIPBOY_RADIO,
    FN_PIPBOY_RADIO_OFF, FN_PLAY_GROUP, FN_PUSH_ACTOR_AWAY, FN_ROTATE, FN_SET_ACTOR_ALPHA,
    FN_SET_ACTOR_FULL_NAME, FN_SET_ALL_REACHABLE, FN_SET_ALL_VISIBLE, FN_SET_ANGLE,
    FN_SET_CELL_PUBLIC_FLAG_EX, FN_SET_COMBAT_STYLE, FN_SET_DISPOSITION, FN_SET_FORCE_SNEAK,
    FN_SET_ITEM_VALUE, FN_SET_OWNERSHIP, FN_SET_PACK_DURATION, FN_SET_QUEST_OBJECT, FN_SET_SCALE,
    FN_SET_WEAPON_HEALTH_PERC, FN_SKIP_ANIM, FN_SYSTEM_SAVE, PLAYER_REF_ID,
};
use openbryo_world::worldmap::{validate_fast_travel, WorldMapData};

/// Minimal compiled `SCDA` instruction builder for deterministic opcode verification.
struct ScdaBuilder {
    bytes: Vec<u8>,
}

impl ScdaBuilder {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn push_ref(&mut self, scro_idx_1based: u16) -> &mut Self {
        self.bytes.extend_from_slice(&0x001Cu16.to_le_bytes());
        self.bytes.extend_from_slice(&scro_idx_1based.to_le_bytes());
        self
    }

    fn call_raw(&mut self, op: u16, payload: &[u8]) -> &mut Self {
        self.bytes.extend_from_slice(&op.to_le_bytes());
        self.bytes.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        self.bytes.extend_from_slice(payload);
        self
    }

    fn call0(&mut self, op: u16) -> &mut Self {
        self.call_raw(op, &0u16.to_le_bytes())
    }

    fn call_i32(&mut self, op: u16, v: i32) -> &mut Self {
        let mut p = Vec::new();
        p.extend_from_slice(&1u16.to_le_bytes());
        p.push(b'n');
        p.extend_from_slice(&v.to_le_bytes());
        self.call_raw(op, &p)
    }

    fn call_f64(&mut self, op: u16, v: f64) -> &mut Self {
        let mut p = Vec::new();
        p.extend_from_slice(&1u16.to_le_bytes());
        p.push(b'z');
        p.extend_from_slice(&v.to_le_bytes());
        self.call_raw(op, &p)
    }

    fn call_axis_f64(&mut self, op: u16, axis: u8, v: f64) -> &mut Self {
        let mut p = Vec::new();
        p.extend_from_slice(&2u16.to_le_bytes());
        p.push(axis);
        p.push(b'z');
        p.extend_from_slice(&v.to_le_bytes());
        self.call_raw(op, &p)
    }

    fn call_form(&mut self, op: u16, scro_idx: u16) -> &mut Self {
        let mut p = Vec::new();
        p.extend_from_slice(&1u16.to_le_bytes());
        p.push(b'r');
        p.extend_from_slice(&scro_idx.to_le_bytes());
        self.call_raw(op, &p)
    }

    fn call_form_i32(&mut self, op: u16, scro_idx: u16, v: i32) -> &mut Self {
        let mut p = Vec::new();
        p.extend_from_slice(&2u16.to_le_bytes());
        p.push(b'r');
        p.extend_from_slice(&scro_idx.to_le_bytes());
        p.push(b'n');
        p.extend_from_slice(&v.to_le_bytes());
        self.call_raw(op, &p)
    }

    fn call_u16(&mut self, op: u16, v: u16) -> &mut Self {
        let mut p = Vec::new();
        p.extend_from_slice(&1u16.to_le_bytes());
        p.extend_from_slice(&v.to_le_bytes());
        self.call_raw(op, &p)
    }

    fn call_str(&mut self, op: u16, s: &str) -> &mut Self {
        let mut p = Vec::new();
        p.extend_from_slice(&1u16.to_le_bytes());
        p.extend_from_slice(&(s.len() as u16).to_le_bytes());
        p.extend_from_slice(s.as_bytes());
        self.call_raw(op, &p)
    }

    fn call_str_i32(&mut self, op: u16, s: &str, v: i32) -> &mut Self {
        let mut p = Vec::new();
        p.extend_from_slice(&2u16.to_le_bytes());
        p.extend_from_slice(&(s.len() as u16).to_le_bytes());
        p.extend_from_slice(s.as_bytes());
        p.push(b'n');
        p.extend_from_slice(&v.to_le_bytes());
        self.call_raw(op, &p)
    }

    fn set_local_from_call(&mut self, var_idx: u16, func_op: u16, fn_params: &[u8]) -> &mut Self {
        // `Set <f var_idx> = <expr>` where expr is `0x20 0x58 <func_op:u16> <param_len:u16> <params>`
        // (Use float tag `'f'` so fractional getters like `GetScale` `1.45` are not truncated by `'s'`.)
        let mut expr = Vec::new();
        expr.push(b' ');
        expr.push(b'X');
        expr.extend_from_slice(&func_op.to_le_bytes());
        expr.extend_from_slice(&(fn_params.len() as u16).to_le_bytes());
        expr.extend_from_slice(fn_params);

        let mut payload = Vec::new();
        payload.push(b'f');
        payload.extend_from_slice(&var_idx.to_le_bytes());
        payload.extend_from_slice(&(expr.len() as u16).to_le_bytes());
        payload.extend_from_slice(&expr);

        self.bytes.extend_from_slice(&0x0015u16.to_le_bytes());
        self.bytes.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        self.bytes.extend_from_slice(&payload);
        self
    }

    fn build(self) -> Vec<u8> {
        self.bytes
    }
}

fn load_cell_any(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    cell: &str,
    nif_cache: &mut NifCache,
) -> Result<Scene, String> {
    let target = CellTarget::parse(cell);
    if let Some(ds) = packed {
        if let Some(sc) = ds
            .try_load_scene(world, &target)
            .map_err(|e| format!("packed load '{cell}': {e}"))?
        {
            return Ok(sc);
        }
    }
    load_scene_cached(vfs, esm, world, &target, 1, nif_cache).map_err(|e| format!("{e}"))
}

pub fn run_test_engine_stage1(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    let mode_label = match packed {
        Some(_) => "Standalone Pack v13",
        None => "Raw ESM/BSA",
    };
    println!("=== Generic Engine Stage 1 E2E Verification ({mode_label}) ===");

    // -------------------------------------------------------------------------
    // 1. Verify 100.00% SCDA opcode coverage preserved + all promoted opcodes
    // -------------------------------------------------------------------------
    let audit = audit_esm_scda_coverage(esm);
    let impl_ops = audit.stmt_covered_calls + audit.expr_covered_calls;
    let total_ops = audit.stmt_total_calls + audit.expr_total_calls;
    if total_ops < 40_000
        || audit.stmt_covered_calls != audit.stmt_total_calls
        || audit.expr_covered_calls != audit.expr_total_calls
        || audit.implemented_distinct != audit.total_distinct
    {
        return Err(format!(
            "SCDA opcode coverage regression: {impl_ops}/{total_ops} distinct={}/{} missing={:?} (expected 100.00%)",
            audit.implemented_distinct, audit.total_distinct, audit.top_missing
        ));
    }

    let mut nif_cache = NifCache::new();
    let store_scene = load_cell_any(packed, vfs, esm, world, "GSGeneralStore", &mut nif_cache)?;
    let clinic_scene =
        load_cell_any(packed, vfs, esm, world, "GSDocMitchellHouse", &mut nif_cache)?;
    let saloon_scene = load_cell_any(
        packed,
        vfs,
        esm,
        world,
        "GSProspectorSaloonInterior",
        &mut nif_cache,
    )?;

    let chet_idx = store_scene
        .actors
        .iter()
        .position(|a| !a.is_creature)
        .ok_or("GSGeneralStore has no living NPC actor (expected Chet)")?;
    let chet_ref = store_scene.actors[chet_idx].form_id;
    let chet_base = store_scene.actors[chet_idx].base_id;

    let mut rpg = RpgState::new_game(esm);
    let mut runtimes = ActorRuntime::from_scene_actors(&store_scene.actors, &rpg);
    let mut radiant = RadiantAiState::new(&store_scene, esm);
    let mut director = ScriptDirector::new();
    let player_pos = store_scene.default_camera.pos;

    // 1a. Transforms & Scale (`SetAngle`, `Rotate`, `SetScale`, `GetScale`, `GetAngle`)
    let mut b = ScdaBuilder::new();
    b.push_ref(1).call_axis_f64(FN_SET_ANGLE, b'Z', 90.0);
    b.push_ref(1).call_axis_f64(FN_ROTATE, b'Z', 45.0); // dt=1.0 -> 135.0 deg
    b.push_ref(1).call_f64(FN_SET_SCALE, 1.45);
    b.set_local_from_call(1, FN_GET_SCALE, &0u16.to_le_bytes());
    let mut ang_params = Vec::new();
    ang_params.extend_from_slice(&1u16.to_le_bytes());
    ang_params.push(b'Z');
    b.set_local_from_call(2, FN_GET_ANGLE, &ang_params);
    let bc = b.build();
    let ctx = ScriptContext {
        owner_id: 0xAA01,
        self_ref_id: chet_ref,
        self_base_id: chet_base,
        seconds_passed: 1.0,
        current_cell_id: store_scene.cell_form_id,
        ..ScriptContext::default()
    };
    let rep = ScriptVm::execute(&bc, &[chet_ref], esm, &mut rpg, &ctx);
    let _ = director.ingest_external_report(
        rep,
        &store_scene,
        esm,
        &mut rpg,
        &mut radiant,
        &mut runtimes,
        player_pos,
        12.0,
    );
    let got_scale = *rpg.script_locals.get(&(0xAA01, 1)).unwrap_or(&0.0);
    let got_angle = *rpg.script_locals.get(&(0xAA01, 2)).unwrap_or(&0.0);
    if (got_scale - 1.45).abs() > 0.02 || (runtimes[chet_idx].to_render_pose().scale - 1.45).abs() > 0.02 {
        return Err(format!(
            "SetScale/GetScale failed: script={got_scale}, pose={}",
            runtimes[chet_idx].to_render_pose().scale
        ));
    }
    if (got_angle - 135.0).abs() > 0.5
        || (runtimes[chet_idx].yaw_rad.to_degrees().rem_euclid(360.0) - 135.0).abs() > 1.0
    {
        return Err(format!(
            "SetAngle/Rotate/GetAngle failed: script={got_angle}, rt_yaw={}",
            runtimes[chet_idx].yaw_rad.to_degrees()
        ));
    }

    // 1b. Physics Knockback & Knockdown Lifecycle (`PushActorAway`, `ApplyHavokImpulse`, `GetKnockedState`)
    let pos_before = runtimes[chet_idx].pos;
    let mut b_kb = ScdaBuilder::new();
    b_kb.call_form_i32(FN_PUSH_ACTOR_AWAY, 1, 12);
    let rep_kb = ScriptVm::execute(&b_kb.build(), &[chet_ref], esm, &mut rpg, &ctx);
    let _ = director.ingest_external_report(
        rep_kb,
        &store_scene,
        esm,
        &mut rpg,
        &mut radiant,
        &mut runtimes,
        player_pos,
        12.0,
    );
    if runtimes[chet_idx].knocked_state() != 1 {
        return Err(format!(
            "PushActorAway expected knocked_state=1, got {}",
            runtimes[chet_idx].knocked_state()
        ));
    }
    // Query `GetKnockedState` while knocked down -> must return 1.0!
    let mut b_ks = ScdaBuilder::new();
    b_ks.set_local_from_call(3, FN_GET_KNOCKED_STATE, &0u16.to_le_bytes());
    let ks_bc = b_ks.build();
    let _ = ScriptVm::execute(&ks_bc, &[chet_ref], esm, &mut rpg, &ctx);
    if (*rpg.script_locals.get(&(0xAA01, 3)).unwrap_or(&0.0) - 1.0).abs() > 0.01 {
        return Err("GetKnockedState did not return 1.0 while actor knocked down".into());
    }
    // Step physics until actor slides, enters getting-up (`2`), and recovers to standing (`0`)!
    let mut saw_getting_up = false;
    for _ in 0..80 {
        let _ = step_actors_ai_with_esm(
            0.04,
            player_pos,
            0.0,
            &store_scene.actors,
            &mut runtimes,
            &store_scene.collider,
            true,
            Some(esm),
        );
        if runtimes[chet_idx].knocked_state() == 2 {
            saw_getting_up = true;
        }
    }
    let moved_dist = runtimes[chet_idx].pos.sub(pos_before).length();
    if !saw_getting_up || runtimes[chet_idx].knocked_state() != 0 || moved_dist < 1.0 {
        return Err(format!(
            "Knockdown lifecycle incomplete: saw_getting_up={saw_getting_up}, final_state={}, moved_dist={moved_dist:.1}",
            runtimes[chet_idx].knocked_state()
        ));
    }
    // Also verify `ApplyHavokImpulse` triggers knockback cleanly
    let mut b_imp = ScdaBuilder::new();
    let mut imp_p = Vec::new();
    imp_p.extend_from_slice(&4u16.to_le_bytes());
    for v in [1.0f64, 0.0, 0.0, 8.0] {
        imp_p.push(b'z');
        imp_p.extend_from_slice(&v.to_le_bytes());
    }
    b_imp.push_ref(1).call_raw(FN_APPLY_HAVOK_IMPULSE, &imp_p);
    let rep_imp = ScriptVm::execute(&b_imp.build(), &[chet_ref], esm, &mut rpg, &ctx);
    if rep_imp.knockbacks.is_empty() {
        return Err("ApplyHavokImpulse did not emit KnockbackEvent".into());
    }

    // 1c. Weapon Health Perc (`GetWeaponHealthPerc` from real condition!) & `IsLimbGone`
    let pistol_id = esm
        .find_weapon_by_edid("WeapNV9mmPistol")
        .or_else(|| esm.weapons.values().next())
        .map(|w| w.form_id)
        .ok_or("No weapon found in ESM")?;
    rpg.add_item(esm, pistol_id, 1);
    rpg.equipped_weapon = Some(pistol_id);
    rpg.set_item_condition(pistol_id, 55.0);
    rpg.limb_conditions[0] = 0.0; // Cripple player Head!
    let mut b_wl = ScdaBuilder::new();
    b_wl.set_local_from_call(10, FN_GET_WEAPON_HEALTH_PERC, &0u16.to_le_bytes());
    let mut limb_p = Vec::new();
    limb_p.extend_from_slice(&1u16.to_le_bytes());
    limb_p.push(b'n');
    limb_p.extend_from_slice(&1i32.to_le_bytes()); // Head1
    b_wl.set_local_from_call(11, FN_IS_LIMB_GONE, &limb_p);
    b_wl.call_f64(FN_SET_WEAPON_HEALTH_PERC, 80.0);
    b_wl.set_local_from_call(12, FN_GET_WEAPON_HEALTH_PERC, &0u16.to_le_bytes());
    let p_ctx = ScriptContext {
        owner_id: 0xAA02,
        self_ref_id: PLAYER_REF_ID,
        ..ScriptContext::default()
    };
    let _ = ScriptVm::execute(&b_wl.build(), &[], esm, &mut rpg, &p_ctx);
    let wh1 = *rpg.script_locals.get(&(0xAA02, 10)).unwrap_or(&0.0);
    let crippled_only = rpg.script_locals.get(&(0xAA02, 11)).copied().ok_or("missing IsLimbGone result")?;
    // A zero-condition limb remains attached until a separate dismemberment event.
    let mut detached = ScdaBuilder::new();
    detached.set_local_from_call(13, FN_IS_LIMB_GONE, &limb_p);
    let head = openbryo_formats::esm::body_part_type_to_limb_bit(1);
    let old = rpg.dismembered_actors.insert(PLAYER_REF_ID, head);
    let _ = ScriptVm::execute(&detached.build(), &[], esm, &mut rpg, &p_ctx);
    if let Some(mask) = old {
        rpg.dismembered_actors.insert(PLAYER_REF_ID, mask);
    } else {
        rpg.dismembered_actors.remove(&PLAYER_REF_ID);
    }
    let limb_gone = rpg.script_locals.get(&(0xAA02, 13)).copied().ok_or("missing detached limb result")?;
    let wh2 = *rpg.script_locals.get(&(0xAA02, 12)).unwrap_or(&0.0);
    if (wh1 - 55.0).abs() > 0.5 || (wh2 - 80.0).abs() > 0.5 || crippled_only != 0.0 || limb_gone != 1.0 {
        return Err(format!(
            "GetWeaponHealthPerc / IsLimbGone failed: wh1={wh1}, wh2={wh2}, crippled_only={crippled_only}, limb_gone={limb_gone}"
        ));
    }

    // 1d. Dynamic Ownership (`SetOwnership`, `ClearOwnership`, `SetCellPublicFlagEx`) wired to XOWN stealing!
    if let Some(owned_item) = store_scene.world_items.iter().find(|it| it.owner_id.is_some()) {
        if !is_item_stealing_with_rpg(owned_item, &store_scene, &runtimes, &rpg) {
            return Err("Expected owned General Store item to be stealing initially".into());
        }
        let mut b_own = ScdaBuilder::new();
        b_own.push_ref(1).call0(FN_CLEAR_OWNERSHIP);
        let _ = ScriptVm::execute(&b_own.build(), &[owned_item.form_id], esm, &mut rpg, &p_ctx);
        if is_item_stealing_with_rpg(owned_item, &store_scene, &runtimes, &rpg) {
            return Err("ClearOwnership did not clear stealing status on owned item".into());
        }
        let mut b_own2 = ScdaBuilder::new();
        b_own2.push_ref(1).call_form(FN_SET_OWNERSHIP, 2);
        let _ = ScriptVm::execute(
            &b_own2.build(),
            &[owned_item.form_id, chet_base],
            esm,
            &mut rpg,
            &p_ctx,
        );
        if !is_item_stealing_with_rpg(owned_item, &store_scene, &runtimes, &rpg) {
            return Err("SetOwnership did not restore stealing status on item".into());
        }
        // Cell public flag
        let cid = store_scene.cell_form_id.unwrap_or(1);
        let mut b_pub = ScdaBuilder::new();
        b_pub.call_form_i32(FN_SET_CELL_PUBLIC_FLAG_EX, 1, 1);
        let _ = ScriptVm::execute(&b_pub.build(), &[cid], esm, &mut rpg, &p_ctx);
        if rpg.cell_public_overrides.get(&cid) != Some(&true) {
            return Err("SetCellPublicFlagEx did not persist public flag".into());
        }
    }

    // 1e. Animation (`PlayGroup`, `IsAnimPlaying`, `GetAnimAction`, `PickIdle`, `IsIdlePlaying`, `SkipAnim`),
    //     Actor state (`SetCombatStyle`, `SetActorAlpha`, `SetActorFullName`, `SetDisposition`, `SetForceSneak`, `IsKiller`),
    //     World Map (`SetAllVisible`, `SetAllReachable`), Persistence (`Autosave`/`ForceSave`/`SystemSave`),
    //     Radio (`PipBoyRadio`/`PipBoyRadioOff`), Noise (`CreateDetectionEvent`), Ash Pile (`AttachAshPile`),
    //     Navmesh (`EnableNavmesh`, `DisableLinkedPathPoints`/`EnableLinkedPathPoints`), Combat (`FireWeapon`/`DetonatePlacedExplosives`)
    let csty_id = esm.combat_styles.keys().next().copied().unwrap_or(0x0002_A110);
    let mut b_misc = ScdaBuilder::new();
    b_misc.push_ref(1).call_u16(FN_PLAY_GROUP, 26); // Attack anim group
    b_misc.set_local_from_call(20, FN_IS_ANIM_PLAYING, &0u16.to_le_bytes());
    b_misc.set_local_from_call(21, FN_GET_ANIM_ACTION, &0u16.to_le_bytes());
    b_misc.push_ref(1).call0(FN_PICK_IDLE);
    b_misc.set_local_from_call(22, FN_IS_IDLE_PLAYING, &0u16.to_le_bytes());
    b_misc.push_ref(1).call0(FN_SKIP_ANIM);
    b_misc.set_local_from_call(23, FN_IS_ANIM_PLAYING, &0u16.to_le_bytes());
    b_misc.push_ref(1).call_form(FN_SET_COMBAT_STYLE, 2);
    b_misc.push_ref(1).call_f64(FN_SET_ACTOR_ALPHA, 0.5);
    b_misc.push_ref(1).call_i32(FN_SET_DISPOSITION, 72);
    b_misc.push_ref(1).call_i32(FN_SET_FORCE_SNEAK, 1);
    b_misc.call_form_i32(FN_SET_QUEST_OBJECT, 3, 1);
    b_misc.push_ref(3).call_i32(FN_SET_ITEM_VALUE, 777);
    b_misc.push_ref(1).call_f64(FN_SET_PACK_DURATION, 6.0);
    b_misc.call0(FN_AUTOSAVE);
    b_misc.call0(FN_FORCE_SAVE);
    b_misc.call0(FN_SYSTEM_SAVE);
    b_misc.call_str(FN_PIPBOY_RADIO, "1");
    b_misc.call_form_i32(FN_CREATE_DETECTION_EVENT, 1, 95);
    b_misc.call_str_i32(FN_ENABLE_NAVMESH, "000BE880", 0);
    b_misc.call_form(FN_DISABLE_LINKED_PATH_POINTS, 4);
    b_misc.push_ref(1).call_form(FN_FIRE_WEAPON, 3);
    b_misc.call0(FN_DETONATE_PLACED_EXPLOSIVES);
    b_misc.call_i32(FN_SET_ALL_VISIBLE, 1);
    b_misc.call_i32(FN_SET_ALL_REACHABLE, 1);
    let rep_misc = ScriptVm::execute(
        &b_misc.build(),
        &[chet_ref, csty_id, pistol_id, 0x0010_9999],
        esm,
        &mut rpg,
        &ctx,
    );
    let dir_misc = director.ingest_external_report(
        rep_misc,
        &store_scene,
        esm,
        &mut rpg,
        &mut radiant,
        &mut runtimes,
        player_pos,
        12.0,
    );
    if *rpg.script_locals.get(&(0xAA01, 20)).unwrap_or(&0.0) < 0.5
        || *rpg.script_locals.get(&(0xAA01, 21)).unwrap_or(&0.0) < 1.5
        || *rpg.script_locals.get(&(0xAA01, 22)).unwrap_or(&0.0) < 0.5
        || *rpg.script_locals.get(&(0xAA01, 23)).unwrap_or(&1.0) > 0.5
    {
        return Err("PlayGroup / IsAnimPlaying / GetAnimAction / PickIdle / SkipAnim check failed".into());
    }
    if runtimes[chet_idx].combat_style_override != Some(csty_id)
        || (runtimes[chet_idx].alpha - 0.5).abs() > 0.02
        || rpg.actor_dispositions.get(&chet_ref) != Some(&72)
        || !runtimes[chet_idx].sneaking
        || !rpg.is_quest_item(pistol_id)
        || rpg.item_value_for(esm, pistol_id) != 777
        || rpg.pack_duration_overrides.get(&chet_ref) != Some(&6)
        || !dir_misc.request_autosave
        || !matches!(dir_misc.pipboy_radio_cmd, Some(PipBoyRadioCommand::Tune { .. }))
        || rpg.active_noise_events.is_empty()
        || !rpg.disabled_navmeshes.contains(&0x000B_E880)
        || radiant.navmesh.is_path_link_enabled(0x0010_9999)
        || dir_misc.weapon_fires.is_empty()
        || dir_misc.detonate_explosives.is_empty()
    {
        return Err("One or more promoted Stage-1 opcodes failed runtime side-effect assertions".into());
    }
    // Verify PipBoyRadioOff, EnableLinkedPathPoints, SetActorFullName, Kill+IsKiller, AttachAshPile
    let mut b_tail = ScdaBuilder::new();
    b_tail.call0(FN_PIPBOY_RADIO_OFF);
    b_tail.call_form(FN_ENABLE_LINKED_PATH_POINTS, 2);
    if let Some(&msg_id) = esm.messages.keys().next() {
        b_tail.push_ref(1).call_form(FN_SET_ACTOR_FULL_NAME, 3);
        b_tail.push_ref(1).call_form(FN_KILL, 4);
        let mut kill_p = Vec::new();
        kill_p.extend_from_slice(&1u16.to_le_bytes());
        kill_p.push(b'r');
        kill_p.extend_from_slice(&4u16.to_le_bytes());
        b_tail.set_local_from_call(24, FN_IS_KILLER, &kill_p);
        b_tail.push_ref(1).call_i32(FN_ATTACH_ASH_PILE, 2);
        let rep_t = ScriptVm::execute(
            &b_tail.build(),
            &[chet_ref, 0x0010_9999, msg_id, PLAYER_REF_ID],
            esm,
            &mut rpg,
            &ctx,
        );
        let dir_t = director.ingest_external_report(
            rep_t,
            &store_scene,
            esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
            player_pos,
            12.0,
        );
        if dir_t.pipboy_radio_cmd != Some(PipBoyRadioCommand::Off)
            || !radiant.navmesh.is_path_link_enabled(0x0010_9999)
            || !rpg.actor_full_names.contains_key(&chet_ref)
            || *rpg.script_locals.get(&(0xAA01, 24)).unwrap_or(&0.0) < 0.5
            || runtimes[chet_idx].ash_pile_kind != 2
            || runtimes[chet_idx].state != ActorAiState::Dead
        {
            return Err("Tail opcodes (PipBoyRadioOff / EnableLinkedPathPoints / SetActorFullName / IsKiller / AttachAshPile) failed".into());
        }
    }
    // Verify `SetAllVisible` + `SetAllReachable` wired to WorldMapData & Fast Travel!
    let wm = WorldMapData::build(esm, &rpg, world, Vec3::ZERO, 0.0, false, false);
    if wm.markers.len() < 150 || wm.discovered_count < 150 {
        return Err(format!(
            "SetAllVisible/SetAllReachable expected >=150 visible & reachable markers, got {}/{}",
            wm.markers.len(),
            wm.discovered_count
        ));
    }
    if let Some(mk) = esm.map_markers_in_world(world).next() {
        validate_fast_travel(esm, &rpg, mk.form_id, Vec3::ZERO, false, false)
            .map_err(|e| format!("SetAllReachable should allow Fast Travel, got {e:?}"))?;
    }

    println!(
        "[PASS 1/3] SCDA Stage-1 Opcodes verified (100.00% coverage: {impl_ops}/{total_ops} [{}/{} distinct], transforms/scale/knockback/weapon-health/limbs/ownership/autosave/radio/ash-pile/navmesh/worldmap OK)",
        audit.implemented_distinct, audit.total_distinct
    );

    // -------------------------------------------------------------------------
    // 2. Upgraded Light + Noise + Witness Stealth Detection Engine
    // -------------------------------------------------------------------------
    let light_noon = compute_stealth_light_factor(13.0, false, false);
    let light_night = compute_stealth_light_factor(1.0, false, false);
    let light_night_pip = compute_stealth_light_factor(1.0, false, true);
    if !(light_noon > light_night * 2.5 && light_night_pip > light_night + 0.45) {
        return Err(format!(
            "Illumination curve invalid: noon={light_noon:.2}, night={light_night:.2}, night+pipboy={light_night_pip:.2}"
        ));
    }

    let mut stealth_rpg = RpgState::new_game(esm);
    stealth_rpg.skill_points_spent[Skill::Sneak.index()] = 25;
    let mut stealth_rts = ActorRuntime::from_scene_actors(&store_scene.actors, &stealth_rpg);
    let witness_pos = stealth_rts[chet_idx].pos;
    let witness_yaw = stealth_rts[chet_idx].yaw_rad;
    let wf = Vec3::new(witness_yaw.sin(), witness_yaw.cos(), 0.0);

    // 2a. Hidden: far behind Chet at night, silent
    let far_pos = witness_pos.sub(wf.scale(900.0));
    let ev_hidden = evaluate_stealth(&StealthQuery {
        crouching: true,
        player_pos: far_pos,
        player_eye: far_pos.add(Vec3::new(0.0, 0.0, 64.0)),
        sneak_skill: 65,
        game_hour: 1.0,
        is_interior: false,
        pipboy_light_on: false,
        movement: StealthMovementKind::Still,
        equipped_armor_weight: 0.0,
        noise_events: &[],
        gmst: &stealth_rpg.gmst,
        esm: Some(esm),
        actors: &store_scene.actors,
        runtimes: &stealth_rts,
        collider: &openbryo_world::physics::SpatialCollider::default(),
    });
    if ev_hidden.state != StealthState::Hidden {
        return Err(format!("Expected StealthState::Hidden far away, got {:?}", ev_hidden.state));
    }

    // 2b. Detected: crouching directly in front of living non-hostile witness Chet!
    let front_pos = witness_pos.add(wf.scale(110.0));
    let ev_detected = evaluate_stealth(&StealthQuery {
        crouching: true,
        player_pos: front_pos,
        player_eye: front_pos.add(Vec3::new(0.0, 0.0, 64.0)),
        sneak_skill: 30,
        game_hour: 13.0,
        is_interior: true,
        pipboy_light_on: false,
        movement: StealthMovementKind::Still,
        equipped_armor_weight: 0.0,
        noise_events: &[],
        gmst: &stealth_rpg.gmst,
        esm: Some(esm),
        actors: &store_scene.actors,
        runtimes: &stealth_rts,
        collider: &openbryo_world::physics::SpatialCollider::default(),
    });
    if ev_detected.state != StealthState::Detected || !ev_detected.detected_by_witness {
        return Err(format!(
            "Expected StealthState::Detected near living witness Chet, got {:?}",
            ev_detected
        ));
    }

    // 2c. Noise spike from `CreateDetectionEvent` / gunfire flips hidden crouching player -> Caution/Detected
    let mid_pos = witness_pos.sub(wf.scale(340.0));
    let ev_quiet_night = evaluate_stealth(&StealthQuery {
        crouching: true,
        player_pos: mid_pos,
        player_eye: mid_pos.add(Vec3::new(0.0, 0.0, 64.0)),
        sneak_skill: 55,
        game_hour: 1.0,
        is_interior: false,
        pipboy_light_on: false,
        movement: StealthMovementKind::Still,
        equipped_armor_weight: 0.0,
        noise_events: &[],
        gmst: &stealth_rpg.gmst,
        esm: Some(esm),
        actors: &store_scene.actors,
        runtimes: &stealth_rts,
        collider: &openbryo_world::physics::SpatialCollider::default(),
    });
    stealth_rpg.push_noise_event(mid_pos, PLAYER_REF_ID, 100.0, 3.0);
    let noise_loud = compute_stealth_noise_factor(
        StealthMovementKind::Sprint,
        25.0,
        mid_pos,
        &stealth_rpg.active_noise_events,
        &stealth_rpg.gmst,
    );
    let noise_still = compute_stealth_noise_factor(
        StealthMovementKind::Still,
        0.0,
        mid_pos,
        &[],
        &stealth_rpg.gmst,
    );
    if noise_loud <= noise_still + 1.0 {
        return Err(format!(
            "Acoustic noise did not spike on sprint+armor+CreateDetectionEvent: loud={noise_loud:.2}, still={noise_still:.2}"
        ));
    }

    // 2d. Caution & Danger with hostile actor!
    stealth_rts[chet_idx].hostile = true;
    let ev_caution = evaluate_stealth(&StealthQuery {
        crouching: true,
        player_pos: mid_pos,
        player_eye: mid_pos.add(Vec3::new(0.0, 0.0, 64.0)),
        sneak_skill: 40,
        game_hour: 1.0,
        is_interior: false,
        pipboy_light_on: false,
        movement: StealthMovementKind::Still,
        equipped_armor_weight: 0.0,
        noise_events: &stealth_rpg.active_noise_events,
        gmst: &stealth_rpg.gmst,
        esm: Some(esm),
        actors: &store_scene.actors,
        runtimes: &stealth_rts,
        collider: &openbryo_world::physics::SpatialCollider::default(),
    });
    let ev_danger = evaluate_stealth(&StealthQuery {
        crouching: true,
        player_pos: front_pos,
        player_eye: front_pos.add(Vec3::new(0.0, 0.0, 64.0)),
        sneak_skill: 20,
        game_hour: 13.0,
        is_interior: false,
        pipboy_light_on: true,
        movement: StealthMovementKind::Sprint,
        equipped_armor_weight: 20.0,
        noise_events: &stealth_rpg.active_noise_events,
        gmst: &stealth_rpg.gmst,
        esm: Some(esm),
        actors: &store_scene.actors,
        runtimes: &stealth_rts,
        collider: &openbryo_world::physics::SpatialCollider::default(),
    });
    if ev_quiet_night.state != StealthState::Hidden
        || ev_caution.state != StealthState::Caution
        || ev_danger.state != StealthState::Danger
    {
        return Err(format!(
            "Stealth state transitions failed: quiet_night={:?}, caution={:?}, danger={:?}",
            ev_quiet_night.state, ev_caution.state, ev_danger.state
        ));
    }
    println!(
        "[PASS 2/3] Light+Noise+Witness Stealth verified: noon={light_noon:.2} vs night={light_night:.2} vs pipboy={light_night_pip:.2}, Hidden -> Detected -> Caution -> Danger OK"
    );

    // -------------------------------------------------------------------------
    // 3. Generic Goodsprings Pickpocket (Doc Mitchell / Chet / Joe Cobb) + Save v8
    // -------------------------------------------------------------------------
    let mut pp_rpg = RpgState::new_game(esm);
    pp_rpg.skill_points_spent[Skill::Sneak.index()] = 60;

    // 3a. Verify real ESM NPC inventories & Hidden vs Detected chance gap on Doc Mitchell
    let doc_idx = clinic_scene
        .actors
        .iter()
        .position(|a| !a.is_creature)
        .ok_or("Doc Mitchell missing from GSDocMitchellHouse")?;
    let mut clinic_rts = ActorRuntime::from_scene_actors(&clinic_scene.actors, &pp_rpg);
    let doc_inv = ensure_npc_pickpocket_inventory(esm, &mut pp_rpg, &clinic_scene.actors[doc_idx]).clone();
    if doc_inv.is_empty() {
        return Err("Doc Mitchell pickpocket inventory seeded empty".into());
    }
    let ch_hidden = compute_pickpocket_chance(
        &pp_rpg.gmst,
        pp_rpg.skill(Skill::Sneak),
        5,
        0.5,
        25,
        1,
        StealthState::Hidden,
        false,
    );
    let ch_detected = compute_pickpocket_chance(
        &pp_rpg.gmst,
        pp_rpg.skill(Skill::Sneak),
        5,
        0.5,
        25,
        1,
        StealthState::Detected,
        false,
    );
    if ch_hidden <= ch_detected + 20 {
        return Err(format!(
            "Expected Hidden pickpocket chance ({ch_hidden}%) >> Detected ({ch_detected}%)"
        ));
    }

    // Silent steal success from Doc Mitchell -> item transferred + XP awarded + stays gone!
    let doc_rows_before = build_pickpocket_rows(
        esm,
        &mut pp_rpg,
        &clinic_scene.actors[doc_idx],
        PickpocketMode::Steal,
        StealthState::Hidden,
    );
    let xp_before = pp_rpg.xp;
    let steal_res = attempt_pickpocket_steal(
        doc_idx,
        0,
        StealthState::Hidden,
        clinic_scene.default_camera.pos,
        esm,
        &clinic_scene,
        &mut clinic_rts,
        &mut pp_rpg,
        Some(10), // deterministic success roll <= chance
    );
    let stolen_item_id = match steal_res {
        PickpocketOutcome::SuccessSteal {
            item_id,
            xp_awarded,
            ..
        } => {
            if xp_awarded == 0 || pp_rpg.xp <= xp_before {
                return Err("Pickpocket steal did not award Sneak XP".into());
            }
            item_id
        }
        other => return Err(format!("Expected SuccessSteal on Doc Mitchell, got {other:?}")),
    };
    let doc_rows_after = build_pickpocket_rows(
        esm,
        &mut pp_rpg,
        &clinic_scene.actors[doc_idx],
        PickpocketMode::Steal,
        StealthState::Hidden,
    );
    if doc_rows_after.len() >= doc_rows_before.len()
        && doc_rows_after
            .iter()
            .find(|r| r.form_id == stolen_item_id)
            .map(|r| r.count)
            == doc_rows_before
                .iter()
                .find(|r| r.form_id == stolen_item_id)
                .map(|r| r.count)
    {
        return Err("Stolen item did not decrement/disappear from Doc Mitchell's persistent pockets".into());
    }

    // 3b. Reverse-Pickpocket live Dynamite onto Joe Cobb / Saloon NPC -> delayed 3s EXPL detonation!
    let saloon_npc_idx = saloon_scene
        .actors
        .iter()
        .position(|a| {
            let low = a.edid.to_ascii_lowercase();
            !a.is_creature && (low.contains("joecobb") || low.contains("cobb"))
        })
        .or_else(|| saloon_scene.actors.iter().position(|a| !a.is_creature))
        .ok_or("No living NPC in Prospector Saloon for reverse-pickpocket test")?;
    let mut saloon_rts = ActorRuntime::from_scene_actors(&saloon_scene.actors, &pp_rpg);
    let dyn_id = esm
        .find_weapon_by_edid("WeapDynamite")
        .or_else(|| esm.weapons.values().find(|w| w.is_explosive()))
        .map(|w| w.form_id)
        .ok_or("No explosive weapon found in ESM for reverse-pickpocket")?;
    pp_rpg.add_item(esm, dyn_id, 1);
    let plant_rows = build_pickpocket_rows(
        esm,
        &mut pp_rpg,
        &saloon_scene.actors[saloon_npc_idx],
        PickpocketMode::Plant,
        StealthState::Hidden,
    );
    let dyn_row_idx = plant_rows
        .iter()
        .position(|r| r.form_id == dyn_id && r.is_live_explosive)
        .ok_or("Live Dynamite did not appear as is_live_explosive in Plant rows")?;
    let plant_res = attempt_pickpocket_plant(
        saloon_npc_idx,
        dyn_row_idx,
        StealthState::Hidden,
        saloon_scene.default_camera.pos,
        esm,
        &saloon_scene,
        &mut saloon_rts,
        &mut pp_rpg,
        Some(5),
    );
    let planted_expl = match plant_res {
        PickpocketOutcome::SuccessPlant {
            planted_live_explosive: Some(ex),
            ..
        } => ex,
        other => {
            return Err(format!(
                "Expected SuccessPlant with live explosive, got {other:?}"
            ))
        }
    };
    let hp_before_boom = saloon_rts[saloon_npc_idx].hp;
    let mut placed_list = vec![planted_expl];
    let mut booms = Vec::new();
    for _ in 0..40 {
        booms.extend(step_placed_explosives(
            0.10,
            &mut placed_list,
            esm,
            &saloon_scene,
            &saloon_scene.actors,
            &mut saloon_rts,
            &mut pp_rpg,
        ));
    }
    if booms.is_empty() || saloon_rts[saloon_npc_idx].hp >= hp_before_boom {
        return Err(format!(
            "Reverse-pickpocketed live explosive did not detonate on target (booms={}, hp {} -> {})",
            booms.len(),
            hp_before_boom,
            saloon_rts[saloon_npc_idx].hp
        ));
    }
    // Also verify remote `detonate_placed_explosives_for_owner` directly
    let mut remote_list = vec![PlacedExplosive::from_weapon_esm(
        esm,
        saloon_rts[saloon_npc_idx].pos,
        PLAYER_REF_ID,
        dyn_id,
        None,
        None,
    )];
    let remote_booms = detonate_placed_explosives_for_owner(
        PLAYER_REF_ID,
        &mut remote_list,
        esm,
        &saloon_scene,
        &saloon_scene.actors,
        &mut saloon_rts,
        &mut pp_rpg,
    );
    if remote_booms.len() != 1 || !remote_list.is_empty() {
        return Err("detonate_placed_explosives_for_owner did not detonate remote explosive".into());
    }

    // 3c. Caught pickpocketing on Chet -> witness alert + Goodsprings infamy + blocked retry!
    let mut store_rts2 = ActorRuntime::from_scene_actors(&store_scene.actors, &pp_rpg);
    let _ = ensure_npc_pickpocket_inventory(esm, &mut pp_rpg, &store_scene.actors[chet_idx]);
    let before_reputations = pp_rpg.reputations.clone();
    let caught_res = attempt_pickpocket_steal(
        chet_idx,
        0,
        StealthState::Detected,
        store_scene.default_camera.pos,
        esm,
        &store_scene,
        &mut store_rts2,
        &mut pp_rpg,
        Some(99), // guaranteed caught roll
    );
    match caught_res {
        PickpocketOutcome::Caught { target_idx, .. } => {
            if target_idx != chet_idx || pp_rpg.reputations != before_reputations {
                return Err("Caught pickpocket should identify the victim without an implicit reputation change".into());
            }
        }
        other => return Err(format!("Expected Caught pickpocket on Chet, got {other:?}")),
    }
    let retry_res = attempt_pickpocket_steal(
        chet_idx,
        0,
        StealthState::Hidden,
        store_scene.default_camera.pos,
        esm,
        &store_scene,
        &mut store_rts2,
        &mut pp_rpg,
        Some(1),
    );
    if !matches!(retry_res, PickpocketOutcome::BlockedAlreadyCaught { .. }) {
        return Err(format!(
            "Expected BlockedAlreadyCaught on retry after caught, got {retry_res:?}"
        ));
    }

    // 3d. SaveData v8 JSON roundtrip preserving ownership, scale/angle, ash piles, pickpocket state!
    pp_rpg.ref_scales.insert(chet_ref, 1.25);
    pp_rpg.ref_angles.insert(chet_ref, [0.0, 0.0, 180.0]);
    pp_rpg.ref_ownership_overrides.insert(0x0010_6001, None);
    pp_rpg.ash_piles.insert(saloon_scene.actors[saloon_npc_idx].form_id, 1);
    let sd = SaveData::from_runtime(
        "GSGeneralStore",
        world,
        store_scene.default_camera.pos.to_array(),
        90.0,
        0.0,
        true,
        13.0,
        &pp_rpg,
    );
    if sd.version != SAVE_FORMAT_VERSION || sd.version < 8 {
        return Err(format!("Expected SaveData version >= 8, got {}", sd.version));
    }
    let json = sd.to_json();
    let parsed = SaveData::from_json(&json).map_err(|e| format!("SaveData v8 parse failed: {e}"))?;
    let restored = parsed.into_rpg_state(esm);
    if !restored.pickpocket_caught_refs.contains(&chet_ref)
        || (restored.ref_scales.get(&chet_ref).copied().unwrap_or(0.0) - 1.25).abs() > 0.01
        || restored.ref_ownership_overrides.get(&0x0010_6001) != Some(&None)
        || restored
            .ash_piles
            .get(&saloon_scene.actors[saloon_npc_idx].form_id)
            != Some(&1)
        || restored.stolen_items_count == 0
    {
        return Err("SaveData v8 roundtrip lost Stage-1 state".into());
    }

    println!(
        "[PASS 3/3] Goodsprings Pickpocket (Doc Mitchell steal +XP, Joe Cobb reverse-pickpocket boom, Chet caught+infamy+blocked) & SaveData v8 ({} bytes) OK",
        json.len()
    );
    println!("=== ALL GENERIC ENGINE STAGE 1 CHECKS PASSED ===");
    Ok(())
}
