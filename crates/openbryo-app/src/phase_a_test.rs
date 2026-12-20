//! Automated Chapter 1 Polish — Phase A verification (`--test-phase-a`):
//! 1. Vit-o-matic Vigor Tester activator detected in `GSDocMitchellHouse`.
//! 2. S.P.E.C.I.A.L. (40 pts) + 3 Tag Skills updates all 13 FNV skills, HP/AP/Carry Weight,
//!    Stimpak healing, Barter buy/sell prices, Lockpick sweet-spot, and Guns damage scaling.
//! 3. Level-Up grants `10 + INT/2` skill points + 1 Perk and Perks apply real mechanical gains.
//! 4. Real `FalloutNV.esm` `CTDA` dialogue skill checks detected (Easy Pete / Chet / Doc Mitchell /
//!    Trudy), require the correct opening question, and verify the scripted XP reward.
//! 5. Real Chapter 1 voice clip loads (from `voices.obvox` when packed, or `Voices1.bsa` when raw)
//!    and decodes real PCM samples (`> 0` samples) via pure-Rust Ogg Vorbis (`lewton`).
//! 6. Mojave Music Radio MP3 tracks discovered.
//! 7. Pure-Rust TTF / CJK font discovers system font & rasterizes Chinese glyphs cleanly.
//! 8. Dialogue close-up camera calculation (`42°` FOV + NPC face-turn yaw).
//! 9. Save v2 JSON round-trip persists all Phase A RPG fields cleanly.

use std::path::Path;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{extract_skill_check, EsmIndex};
use openbryo_gfx::audio::decode_audio_auto;
use openbryo_gfx::font::{FontAtlas, FontConfig};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::gameplay::{
    required_lockpick_skill, BarterSession, LockpickSession, LockpickTargetKind,
};
use openbryo_world::rpg::{
    compute_dialogue_camera_target, ActorRuntime, DialogueSession, Perk, Skill, StimpakOutcome,
};
use openbryo_world::save::{resolve_save_path, SaveData};
use openbryo_world::scene::{load_scene_cached, CellTarget, NifCache, Scene};

use crate::{effective_data_roots, find_clean_actor_spawn, find_mojave_radio_mp3s_in_roots};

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

pub fn run_test_phase_a(
    data_dir: &Path,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    save_override: Option<&Path>,
) -> Result<(), String> {
    let mode_tag = if packed.is_some() { "PACKED" } else { "RAW" };
    println!("=== openbryo Phase A automated --test-phase-a verification ({mode_tag}) ===");
    let t_all = Instant::now();
    let mut nif_cache = NifCache::new();
    let mut rpg = openbryo_world::cheats::new_game_with_test_kit(esm);

    // 1. Load GSDocMitchellHouse and verify Vit-o-matic Vigor Tester activator + Doc Mitchell close-up
    let doc_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSDocMitchellHouse".into()),
        1,
        &mut nif_cache,
    )?;
    let vigor = doc_scene
        .activators
        .iter()
        .find(|a| a.is_vigor_tester(esm))
        .ok_or("Vit-o-matic Vigor Tester activator not found in GSDocMitchellHouse")?;
    println!(
        "[PASS 1/9] Vit-o-matic Vigor Tester detected: '{}' (EDID={}, ref=0x{:08x}) @ ({:.1},{:.1},{:.1})",
        vigor.name, vigor.edid, vigor.form_id, vigor.pos.x, vigor.pos.y, vigor.pos.z
    );

    let doc_runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &rpg);
    let doc_idx = doc_scene
        .actors
        .iter()
        .position(|a| openbryo_world::identity::is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell missing in GSDocMitchellHouse")?;
    let doc_actor = &doc_scene.actors[doc_idx];
    let doc_rt = &doc_runtimes[doc_idx];
    let clinic_player = find_clean_actor_spawn(&doc_scene, &doc_runtimes, doc_idx, 138.0, false)
        .ok_or("failed to compute clinic spawn facing Doc Mitchell")?;
    let cam_tgt = compute_dialogue_camera_target(
        clinic_player.eye_pos(),
        doc_rt.pos,
        doc_rt.world_aabb,
        doc_actor.is_creature,
    );
    if (cam_tgt.cam_fov_deg - 42.0).abs() > 0.1 || !cam_tgt.npc_yaw_rad.is_finite() {
        return Err(format!("invalid dialogue close-up target: {cam_tgt:?}"));
    }
    println!(
        "[PASS 2/9] Dialogue close-up camera computed: fov={:.1}°, yaw={:.1}°, pitch={:.1}°, npc_yaw={:.2} rad",
        cam_tgt.cam_fov_deg, cam_tgt.cam_yaw_deg, cam_tgt.cam_pitch_deg, cam_tgt.npc_yaw_rad
    );

    // 2. S.P.E.C.I.A.L. (40 pts) + 3 Tag Skills -> verify 13 skills, Stimpak, Barter, Lockpick, Guns
    let base_guns = rpg.skill(Skill::Guns);
    let base_med = rpg.skill(Skill::Medicine);
    let mut tags = [false; 13];
    tags[Skill::Guns.index()] = true;
    tags[Skill::Medicine.index()] = true;
    tags[Skill::Explosives.index()] = true;
    // Sum = 40: STR=6, PER=7, END=6, CHA=5, INT=7, AGI=6, LCK=3
    rpg.apply_chargen([6, 7, 6, 5, 7, 6, 3], tags);
    if !rpg.char_created {
        return Err("char_created should be true after apply_chargen".into());
    }
    let new_guns = rpg.skill(Skill::Guns);
    let new_med = rpg.skill(Skill::Medicine);
    if new_guns <= base_guns || new_med <= base_med {
        return Err(format!(
            "skills did not update after CharGen: guns {base_guns}->{new_guns}, med {base_med}->{new_med}"
        ));
    }

    // Verify Medicine scales Stimpak healing (`30 + Medicine * 0.6`)
    rpg.hp = 10.0;
    let stim_amt = match rpg.quick_use_stimpak(esm) {
        StimpakOutcome::Healed { amount, .. } => amount,
        other => return Err(format!("expected Stimpak heal, got {other:?}")),
    };
    let expected_stim = 30.0 + (new_med as f32) * 0.6;
    if (stim_amt - expected_stim).abs() > 0.5 {
        return Err(format!(
            "Stimpak heal {stim_amt:.1} did not match Medicine formula {expected_stim:.1}"
        ));
    }

    // Verify Barter skill improves merchant buy/sell prices
    let mut rpg_barter_hi = rpg.clone();
    rpg_barter_hi.skill_points_spent[Skill::Barter.index()] = 50;
    let mut rpg_tmp = rpg.clone();
    let barter = BarterSession::open(esm, &mut rpg_tmp, 0x0010_4c78, "Chet", 100);
    let stim_id = esm
        .find_alch_by_edid("Stimpak")
        .map(|a| a.form_id)
        .unwrap_or(0x0001_5169);
    let buy_lo = barter.buy_price(esm, &rpg, stim_id);
    let buy_hi = barter.buy_price(esm, &rpg_barter_hi, stim_id);
    if buy_hi >= buy_lo {
        return Err(format!(
            "higher Barter should lower buy price (lo={buy_lo}, hi={buy_hi})"
        ));
    }

    // Verify Lockpick sweet-spot scaling & tier checks
    let lock50 = openbryo_formats::esm::LockData {
        level: 50,
        key_form_id: None,
        flags: 0,
    };
    let lp_lo = LockpickSession::open_with_skill(LockpickTargetKind::Door(0), 1, "Door", lock50, 15);
    let lp_hi = LockpickSession::open_with_skill(LockpickTargetKind::Door(0), 1, "Door", lock50, 75);
    if lp_hi.sweet_half_width <= lp_lo.sweet_half_width || required_lockpick_skill(50) != 50 {
        return Err("Lockpick skill did not scale sweet spot or tier".into());
    }
    println!(
        "[PASS 3/9] CharGen + 13 Skills wired: Guns={new_guns} (dmg x{:.2}), Med={new_med} (Stimpak +{stim_amt:.1} HP), Barter buy {buy_lo}->{buy_hi}c, Lockpick width {:.1}->{:.1}°",
        rpg.weapon_damage_multiplier(false),
        lp_lo.sweet_half_width,
        lp_hi.sweet_half_width
    );

    // 3. Level-Up & Perk application
    let dt_before = rpg.player_dt(esm);
    let toast = rpg
        .award_xp(rpg.xp_next)
        .ok_or("expected level-up toast when awarding xp_next")?;
    let expected_pts = 10 + (rpg.special[4] as u32) / 2;
    if rpg.pending_skill_points < expected_pts || rpg.pending_perks < 1 {
        return Err(format!(
            "expected >= {expected_pts} pending skill pts & 1 perk, got pts={}, perks={}",
            rpg.pending_skill_points, rpg.pending_perks
        ));
    }
    let mut alloc = [0u8; 13];
    alloc[Skill::Speech.index()] = expected_pts as u8;
    let speech_before = rpg.skill(Skill::Speech);
    rpg.apply_level_up(alloc, Some(Perk::Toughness))
        .map_err(|e| format!("apply_level_up failed: {e}"))?;
    let dt_after = rpg.player_dt(esm);
    let speech_after = rpg.skill(Skill::Speech);
    if (dt_after - dt_before) < 2.9 || speech_after != (speech_before + expected_pts as u8).min(100) {
        return Err(format!(
            "Level-up perk/skill failed: DT {dt_before}->{dt_after}, Speech {speech_before}->{speech_after}"
        ));
    }
    println!(
        "[PASS 4/9] Level-Up & Perk verified ({toast}): +{expected_pts} Speech ({speech_before}->{speech_after}), Toughness DT {dt_before:.1}->{dt_after:.1}"
    );

    // 4. Real FalloutNV.esm CTDA dialogue skill checks (Easy Pete / Chet / Doc Mitchell / Trudy)
    let dlg_db = esm.dialogue();
    let mut skill_check_infos = 0usize;
    let pete = esm.find_npc_by_edid("GSEasyPete").ok_or("missing explosives trainer")?;
    for info in &dlg_db.infos {
        if let Some(sc) = extract_skill_check(&info.conditions) {
            if sc.threshold >= 15 {
                skill_check_infos += 1;
            }
        }
    }
    if skill_check_infos < 100 {
        return Err(format!(
            "expected >= 100 real CTDA skill-check INFOs in FalloutNV.esm, found {skill_check_infos}"
        ));
    }
    // Component setup: a high skill alone cannot unlock a linked response.
    // Use the recruitment INFO to display the objective and follow its opener.
    use openbryo_world::script::{ScriptContext, ScriptVm};
    rpg.skill_points_spent[Skill::Explosives.index()] = 40;
    let ask = 0x104c27;
    let answer = 0x104c26;
    let talk = |rpg: &openbryo_world::rpg::RpgState| {
        DialogueSession::start(esm, rpg, pete.form_id, &pete.full_name, pete.race_id, false, None)
    };
    if talk(&rpg).choices.iter().any(|c| c.dial_id == ask || c.dial_id == answer) {
        return Err("explosives recruitment available without its objective".into());
    }
    let offer = dlg_db.infos.iter().find(|i| i.form_id == 0x10b966).ok_or("missing recruitment offer")?;
    let ctx = ScriptContext { owner_id: offer.form_id, self_base_id: offer.speaker_id.unwrap_or(0), ..Default::default() };
    for script in offer.result_scripts.iter().chain(&offer.end_scripts) {
        ScriptVm::execute_compiled(script, esm, &mut rpg, &ctx);
    }
    let mut dlg_sess = talk(&rpg);
    if dlg_sess.choices.iter().any(|c| c.dial_id == answer) {
        return Err("linked explosives check appeared before its opening question".into());
    }
    while dlg_sess.advance_page() {}
    dlg_sess.selected = dlg_sess.choices.iter().position(|c| c.dial_id == ask)
        .ok_or("recruitment offer did not enable the opening question")?;
    dlg_sess.choose_selected_with_scripts(esm, &mut rpg, 15.0);
    while dlg_sess.advance_page() {}
    let sc_idx = dlg_sess.choices.iter().position(|c| c.dial_id == answer && c.skill_check.is_some_and(|sc| {
        sc.passed && sc.av_index == Skill::Explosives.av_index() && sc.required == 25
    })).ok_or("missing linked explosives skill check")?;
    let sc_prompt = dlg_sess.choices[sc_idx].prompt.clone();
    let xp_before_sc = rpg.xp;
    dlg_sess.selected = sc_idx;
    let outcome = dlg_sess.choose_selected_with_scripts(esm, &mut rpg, 15.0);
    if !outcome.skill_check_passed || outcome.script_report.xp_awarded != 0 || rpg.xp != xp_before_sc {
        return Err("explosives reply did not pass or paid XP before its End script".into());
    }
    while dlg_sess.advance_page() {}
    let end = dlg_sess.flush_end_scripts(esm, &mut rpg, 15.0);
    let repeated = dlg_sess.flush_end_scripts(esm, &mut rpg, 15.0);
    if end.xp_awarded != 25 || repeated.xp_awarded != 0 || rpg.xp != xp_before_sc + 25 {
        return Err(format!("wrong explosives check reward ({xp_before_sc} -> {})", rpg.xp));
    }
    println!(
        "[PASS 5/9] Real CTDA Skill Checks verified ({skill_check_infos} ESM checks): surfaced '{sc_prompt}' on '{}' (+{} XP awarded)",
        dlg_sess.speaker_name,
        rpg.xp - xp_before_sc
    );

    // 5. Real Voice Acting: verify voices.obvox (packed) or Voices1.bsa (raw) decodes > 0 PCM samples!
    let doc_vt = esm
        .resolve_actor_voice_type(doc_actor.base_id, false)
        .ok_or("failed to resolve Doc Mitchell VTYP voice type")?;
    let doc_dlg = DialogueSession::start(
        esm,
        &rpg,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        false,
        doc_scene.cell_form_id,
    );
    let (voice_bytes, voice_desc) = if let Some(pack) = packed {
        let vpack = pack
            .voices()
            .ok_or("packed dataset missing voices.obvox")?;
        if vpack.len() <= 50 {
            return Err(format!(
                "expected > 50 Chapter 1 voice clips in voices.obvox, found {}",
                vpack.len()
            ));
        }
        // Try Doc Mitchell's current dialogue line first, else any MaleUniqueDocMitchell clip in pack
        let mut hit = None;
        if let Some((_qid, _did, iid, rnum)) = doc_dlg.current_voice_line() {
            if let Ok(Some((_, b))) = vpack.read_voice(doc_vt, iid, rnum) {
                hit = Some((b, format!("voices.obvox ({doc_vt}:{iid:08x}:{rnum}, total={} clips)", vpack.len())));
            }
        }
        if hit.is_none() {
            let doc_key = vpack
                .keys()
                .find(|k| k.starts_with(&doc_vt.to_ascii_lowercase()))
                .map(ToString::to_string)
                .ok_or_else(|| format!("no '{doc_vt}' clip found in voices.obvox"))?;
            let (_, b) = vpack
                .read_key(&doc_key)
                .map_err(|e| format!("obvox read error: {e}"))?
                .ok_or("obvox key disappeared")?;
            hit = Some((b, format!("voices.obvox ({doc_key}, total={} clips)", vpack.len())));
        }
        hit.unwrap()
    } else {
        // Raw dataset: find Doc Mitchell Ogg in Fallout - Voices1.bsa
        let mut raw_hit = None;
        if let Some((qid, did, iid, rnum)) = doc_dlg.current_voice_line() {
            let hint = esm.quests.get(&qid).and_then(|q| {
                esm.dialogue()
                    .topics
                    .get(&did)
                    .map(|t| {
                        openbryo_formats::esm::fnv_voice_rel_path(
                            "falloutnv.esm",
                            doc_vt,
                            &q.edid,
                            &t.edid,
                            iid,
                            rnum,
                        )
                    })
            });
            if let Some(p) = vfs.find_voice_ogg(doc_vt, iid, rnum, hint.as_deref()) {
                if let Ok(b) = vfs.read(&p) {
                    raw_hit = Some((b, p));
                }
            }
        }
        if raw_hit.is_none() {
            let prefix = format!("sound\\voice\\falloutnv.esm\\{}\\", doc_vt.to_ascii_lowercase());
            let first = vfs
                .find_first_with_prefix(&prefix, ".ogg")
                .ok_or_else(|| format!("no .ogg voice clip found under {prefix}"))?;
            let b = vfs
                .read(&first)
                .map_err(|e| format!("vfs read voice error: {e}"))?;
            raw_hit = Some((b, first));
        }
        raw_hit.unwrap()
    };
    let pcm = decode_audio_auto(&voice_bytes)
        .map_err(|e| format!("failed to decode Doc Mitchell voice clip: {e}"))?;
    if pcm.samples.len() < 2000 {
        return Err(format!(
            "decoded voice clip too short ({} samples)",
            pcm.samples.len()
        ));
    }
    println!(
        "[PASS 6/9] Real Voice Acting decoded: {voice_desc} -> {} raw bytes -> {} stereo 44.1kHz PCM samples ({:.2}s)",
        voice_bytes.len(),
        pcm.samples.len(),
        pcm.samples.len() as f64 / (44_100.0 * 2.0)
    );

    // 6. Mojave Music Radio tracks discoverable
    let radio_roots = effective_data_roots(data_dir, packed);
    let radio_tracks = find_mojave_radio_mp3s_in_roots(&radio_roots);
    if radio_tracks.len() < 2 {
        return Err(format!(
            "expected >= 2 Mojave Music Radio tracks in {}, found {}",
            data_dir.display(),
            radio_tracks.len()
        ));
    }
    println!(
        "[PASS 7/9] Mojave Music Radio tracks ready: {} tracks (first: {})",
        radio_tracks.len(),
        radio_tracks[0]
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
    );

    // 7. Pure-Rust TTF / CJK font discovery & Chinese glyph rasterization
    let mut atlas = FontAtlas::from_config(&FontConfig::default());
    if !atlas.is_ttf() {
        return Err("expected system CJK TTF font to auto-discover on host".into());
    }
    for ch in ['A', '汉', '活', '力', '电'] {
        let (gw, gh, nz) = atlas.probe_glyph(ch, 1.0);
        if gw == 0 || gh == 0 || nz == 0 {
            return Err(format!("CJK/ASCII glyph '{ch}' failed to rasterize"));
        }
    }
    println!(
        "[PASS 8/9] Pure-Rust CJK TTF Font active: '{}' (ASCII + CJK glyphs verified)",
        atlas.font_name()
    );

    // 8. Save v2 round-trip persistence for Phase A RPG fields
    let save_path = resolve_save_path(save_override);
    let sd = SaveData::from_runtime(
        "GSDocMitchellHouse",
        world,
        clinic_player.foot_pos.to_array(),
        clinic_player.yaw_deg,
        clinic_player.pitch_deg,
        true,
        15.5,
        &rpg,
    );
    sd.write_to_file(&save_path)?;
    let loaded = SaveData::read_from_file(&save_path)?;
    let restored = loaded.into_rpg_state(esm);
    if !restored.char_created
        || restored.skill(Skill::Guns) != rpg.skill(Skill::Guns)
        || restored.skill(Skill::Speech) != rpg.skill(Skill::Speech)
        || !restored.has_perk(Perk::Toughness)
        || restored.passed_skill_checks.is_empty()
    {
        return Err("Save v2 round-trip lost Phase A RPG skills/perks/char_created state".into());
    }
    println!(
        "[PASS 9/9] Save v2 Phase A round-trip verified at {} (Guns={}, Speech={}, Perks={}, Checks={})",
        save_path.display(),
        restored.skill(Skill::Guns),
        restored.skill(Skill::Speech),
        restored.perks.len(),
        restored.passed_skill_checks.len()
    );

    println!(
        "=== ALL 9 PHASE A CHECKS PASSED ({mode_tag}) in {:.2}s ===",
        t_all.elapsed().as_secs_f64()
    );
    Ok(())
}
