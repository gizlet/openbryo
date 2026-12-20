//! Milestone M9b E2E verification (`--test-m9b`).
//!
//! Verifies:
//! 1. ESM parsing: `RGDL` (38), `IDLM` (211), `CREA.KFFZ` & `CREA.CSCR` (999), `WEAP.WNAM` (179),
//!    `WEAP.DNAM` `anim_type` / `reload_anim` / `attack_anim` / `fire_rate`, `EAMT` (6), and `89/108` sigs.
//! 2. `KfClip` `priority`, `weight`, `start_time` normalization, and `NiTextKeyExtraData` events.
//! 3. `with_relaxed_humanoid_arms` consistency (bone world cache matches evaluated node `local_xform`),
//!    bone deduplication & pre-indexed node lookup, and creature NIF skinning AABB sanity.
//! 4. `ActorAnimState` cross-fade blend, upper/lower-body split (legs stay in `Walk` while
//!    `Bip01 R UpperArm` follows `Attack`/`Reload`), one-shot `Attack` starts at `t=0` and completes,
//!    and `NiTextKeyExtraData` firing without wraparound double-trigger.
//! 5. `PlayIdle` & `PlayGroup` dispatch (`map_play_group_id_to_kind`, `map_play_group_name_to_kind`),
//!    `Sleep`/`Work` states lock root yaw during gaze, and initially-dead actor detection in `LegateCampTent`.
//! 6. Core 8 creature families (`nvgecko`, `nvsecuritron`, `deathclaw`, `radscorpion`, `ghoul`,
//!    `smspinebreaker`, `dog`, `eyebot`) resolve real skeletons + `.kf` clips, and ranged creatures
//!    (`nvsecuritron`, `eyebot`, `protectron`) have `has_ranged_weapon == true`.
//! 7. `FirstPersonRig` loads `_1stperson\skeleton.nif` + hand meshes + `Weapon` bone + core `.kf` clips;
//!    3rd-person spring-arm camera pulls forward when a wall is behind the player; `build_player_actor` succeeds.
//! 8. `NifRagdollRig` parsing (`bhkBlendCollisionObject` + `bhk*Constraint`) + terrain-conforming
//!    corpse slope settling tilts corpse on a sloped surface and stops floating.
//! 9. Pack v23 `index.obidx` & `anims.obanim` roundtrip (plus backward-compat loading when passed a legacy pack).

use std::path::Path;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    scan_record_signature_counts, EsmIndex, PlacedActor, PARSED_RECORD_SIGNATURES,
};
use openbryo_formats::kf::parse_kf;
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::nif::{
    parse_nif_skeleton, parse_nif_with_skeleton, ClipLayer, HeadGazePose, NifLoadOptions,
};
use openbryo_pack::obanim::{decode_anim_pack, encode_anim_pack};
use openbryo_pack::obidx::{decode_esm_index, encode_esm_index};
use openbryo_pack::runtime::PackedDataset;
use openbryo_pack::PACK_SCHEMA_VERSION;
use openbryo_world::actors::{
    build_actor_instances, build_player_actor, compute_corpse_slope_angles,
    creature_ranged_and_weapon, map_play_group_id_to_kind, map_play_group_name_to_kind,
    reskin_actor_blended, step_ragdoll_relax, ActorAnimKind, ActorAnimState, ActorInstance,
    AnimLibrary, FirstPersonRig, RagdollRuntimeState,
};
use openbryo_world::physics::{ColliderTri, PlayerController, SpatialCollider};
use openbryo_world::radiant::apply_actor_gaze_toward;
use openbryo_world::rpg::{ActorAiState, ActorRuntime, RpgState};
use openbryo_world::scene::{load_scene, CameraSpawn, CellTarget, Scene, SceneStats};
use openbryo_world::terrain::TerrainHeightMap;

fn dummy_actor(form_id: u32, pos: Vec3) -> ActorInstance {
    let local_aabb = Aabb {
        min: Vec3::new(-18.0, -18.0, 0.0),
        max: Vec3::new(18.0, 18.0, 128.0),
    };
    ActorInstance {
        form_id,
        base_id: 0x0000_0007,
        race_id: None,
        name: "TestNPC".into(),
        edid: "TestNPC".into(),
        is_creature: false,
        is_female: false,
        services: 0,
        max_hp: 100.0,
        attack_damage: 10.0,
        dt: 0.0,
        has_ranged_weapon: false,
        equipped_weapon_id: None,
        initially_dead: false,
        loot_items: Vec::new(),
        transform: Transform {
            translation: pos,
            rotation: Mat3::IDENTITY,
            scale: 1.0,
        },
        local_aabb,
        local_height: 128.0,
        aabb: Aabb {
            min: pos.add(local_aabb.min),
            max: pos.add(local_aabb.max),
        },
        triangle_count: 1,
        phase: 0.0,
        batches: Vec::new(),
        skin_rig: None,
    }
}

const CREATURE_FAMILIES: [(&str, bool); 9] = [
    ("nvgecko", false), ("nvsecuritron", true), ("deathclaw", false),
    ("radscorpion", false), ("ghoul", false), ("smspinebreaker", false),
    ("dog", false), ("eyebot", true), ("protectron", true),
];

/// Standalone packs omit the original NIF and KF files. Inspect the actual
/// decoded motion data separately from the source-only geometry checks.
fn check_packed_animations(pack: &PackedDataset, esm: &EsmIndex) -> Result<(), String> {
    let manifest = pack.manifest();
    if manifest.version < 23 {
        println!("M9b legacy schema opened (v{}), no v23 clip audit", manifest.version);
        return Ok(());
    }
    if esm.ragdolls.len() != 38 || esm.idle_markers.len() != 211 {
        return Err("incomplete packed ragdoll or idle marker table".into());
    }
    let archive = pack.anims().ok_or("missing packed animation archive")?;
    let mut motion = [[false; 2]; CREATURE_FAMILIES.len()];
    let mut count = 0;
    for (name, clip) in archive.iter() {
        count += 1;
        let Some(path) = name.strip_prefix("meshes\\creatures\\") else { continue };
        let Some((family, file)) = path.split_once('\\') else { continue };
        if file.contains('\\') || clip.tracks.is_empty() || !clip.duration.is_finite() || clip.duration <= 0.0 {
            continue;
        }
        if let Some(i) = CREATURE_FAMILIES.iter().position(|&(f, _)| f == family) {
            motion[i][0] |= file == "mtidle.kf";
            motion[i][1] |= file.contains("attack");
        }
    }
    if count != archive.len() || count != manifest.anim_count {
        return Err(format!("decoded {count} animations of {} advertised", manifest.anim_count));
    }
    for ((family, _), [idle, attack]) in CREATURE_FAMILIES.into_iter().zip(motion) {
        if !idle || !attack {
            return Err(format!("packed {family} missing usable motion: idle={idle} attack={attack}"));
        }
    }
    println!("Milestone M9b packed checks PASSED ({} clips, nine families, RGDL and IDLM)", count);
    Ok(())
}

pub fn run_test_m9b(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    _data_dir: &Path,
) -> Result<(), String> {
    let t0 = Instant::now();
    println!("=== Milestone M9b E2E Verification ===");

    if PACK_SCHEMA_VERSION < 23 {
        return Err(format!(
            "expected PACK_SCHEMA_VERSION >= 23, got {PACK_SCHEMA_VERSION}"
        ));
    }

    let is_raw = packed.is_none();

    // 1. ESM parsing verification
    if is_raw {
        let sig_counts = scan_record_signature_counts(esm.path())
            .map_err(|e| format!("scan_record_signature_counts: {e}"))?;
        let parsed_sigs = sig_counts
            .iter()
            .filter(|(s, _)| PARSED_RECORD_SIGNATURES.contains(s))
            .count();
        if parsed_sigs < 89 || sig_counts.len() != 108 {
            return Err(format!(
                "expected >= 89/108 parsed ESM sigs, got {parsed_sigs}/{}",
                sig_counts.len()
            ));
        }
        if esm.ragdolls.len() != 38 {
            return Err(format!("expected 38 RGDL records, got {}", esm.ragdolls.len()));
        }
        if esm.idle_markers.len() != 211 {
            return Err(format!(
                "expected 211 IDLM records, got {}",
                esm.idle_markers.len()
            ));
        }
        let cscr_cnt = esm.creatures.values().filter(|c| c.cscr.is_some()).count();
        let kffz_cnt = esm.creatures.values().filter(|c| !c.kffz.is_empty()).count();
        if cscr_cnt != 999 || kffz_cnt < 90 {
            return Err(format!(
                "expected CREA.CSCR=999 & KFFZ>=90, got CSCR={cscr_cnt}, KFFZ={kffz_cnt}"
            ));
        }
        let wnam_cnt = esm
            .weapons
            .values()
            .filter(|w| w.first_person_model_id.is_some())
            .count();
        let eamt_cnt = esm
            .weapons
            .values()
            .filter(|w| w.embedded_ammo.is_some())
            .count();
        if wnam_cnt != 179 || eamt_cnt != 6 {
            return Err(format!(
                "expected WEAP.WNAM=179 & EAMT=6, got WNAM={wnam_cnt}, EAMT={eamt_cnt}"
            ));
        }
        let pistol = esm
            .find_weapon_by_edid("WeapNV9mmPistol")
            .ok_or("missing WeapNV9mmPistol")?;
        if pistol.anim_type != 3 || esm.weapon_anim_prefix(pistol.form_id) != "1hp" {
            return Err(format!(
                "unexpected 9mm pistol anim_type={} pfx={}",
                pistol.anim_type,
                esm.weapon_anim_prefix(pistol.form_id)
            ));
        }
        if pistol.reload_anim != 11 || pistol.reload_anim_letter() != 'l' {
            return Err(format!(
                "expected 9mm pistol reload_anim=11 ('l'), got {}",
                pistol.reload_anim
            ));
        }
        if esm.ragdoll_for_actor(0x0000_0007, None).is_none() {
            return Err("expected ragdoll_for_actor(Player 0x7) -> NPCRagdoll".into());
        }
        if !esm.ragdolls.contains_key(&0x0017_626E)
            || esm.ragdolls[&0x0017_626E].body_part_data_id != Some(0x0017_626D)
        {
            return Err("RexRagdoll 0x17626e -> TNAM 0x17626d mismatch".into());
        }
        println!(
            "[PASS] 1. ESM: {parsed_sigs}/108 sigs, RGDL={}, IDLM={}, CREA.CSCR={cscr_cnt}, KFFZ={kffz_cnt}, WEAP.WNAM={wnam_cnt}, EAMT={eamt_cnt}",
            esm.ragdolls.len(),
            esm.idle_markers.len()
        );
    } else {
        println!(
            "[PASS] 1. Legacy/Packed ESM loaded cleanly (schema v{}, RGDL={}, IDLM={})",
            packed.unwrap().manifest().version,
            esm.ragdolls.len(),
            esm.idle_markers.len()
        );
        return check_packed_animations(packed.unwrap(), esm);
    }

    // 2. KfClip priority, weight, start_time normalization, and NiTextKeyExtraData
    let reload_bytes = vfs
        .read("meshes\\characters\\_1stperson\\1hpreloada.kf")
        .map_err(|e| format!("read 1hpreloada.kf: {e}"))?;
    let reload_clip = parse_kf(&reload_bytes).map_err(|e| format!("parse 1hpreloada.kf: {e}"))?;
    if reload_clip.weight <= 0.0 || reload_clip.text_keys.is_empty() {
        return Err(format!(
            "1hpreloada.kf missing weight/text_keys: w={} tk={:?}",
            reload_clip.weight, reload_clip.text_keys
        ));
    }
    if reload_clip.text_keys[0].0 < 0.0 || reload_clip.text_keys[0].0 > 0.01 {
        return Err(format!(
            "expected first text key at t=0.0, got {:?}",
            reload_clip.text_keys[0]
        ));
    }
    let atk_bytes = vfs
        .read("meshes\\characters\\_1stperson\\1hpattackrightis.kf")
        .or_else(|_| vfs.read("meshes\\characters\\_1stperson\\1hpattackright.kf"))
        .map_err(|e| format!("read 1hpattackright: {e}"))?;
    let atk_clip = parse_kf(&atk_bytes).map_err(|e| format!("parse 1hpattackright: {e}"))?;
    if !atk_clip.text_keys.iter().any(|(_, l)| l.eq_ignore_ascii_case("Hit")) {
        return Err(format!(
            "expected 'Hit' text key in 1hpattackright, got {:?}",
            atk_clip.text_keys
        ));
    }
    let walk_bytes = vfs
        .read("meshes\\characters\\_male\\locomotion\\male\\mtforward.kf")
        .map_err(|e| format!("read mtforward.kf: {e}"))?;
    let walk_clip = parse_kf(&walk_bytes).map_err(|e| format!("parse mtforward.kf: {e}"))?;
    if walk_clip.tracks.is_empty() || walk_clip.duration <= 0.1 {
        return Err("mtforward.kf failed to parse".into());
    }
    println!(
        "[PASS] 2. KF: 1hpreloada tk={} dur={:.2}s w={:.2}, 1hpattackright tk={}, mtforward tracks={}",
        reload_clip.text_keys.len(),
        reload_clip.duration,
        reload_clip.weight,
        atk_clip.text_keys.len(),
        walk_clip.tracks.len()
    );

    // 3. with_relaxed_humanoid_arms consistency + creature skinning AABB sanity + bone dedup/pre-index
    let male_skel_bytes = vfs
        .read("meshes\\characters\\_male\\skeleton.nif")
        .map_err(|e| format!("read _male/skeleton.nif: {e}"))?;
    let raw_skel = parse_nif_skeleton(&male_skel_bytes).map_err(|e| format!("{e}"))?;
    let relaxed = raw_skel.with_relaxed_humanoid_arms();
    let mut recomputed = Vec::new();
    let _ = relaxed.evaluate_blended_into(None, None, None, None, HeadGazePose::default(), &mut recomputed);
    for (i, node) in relaxed.nodes.iter().enumerate() {
        if node.name_lower.is_empty() {
            continue;
        }
        if let Some(&cached) = relaxed.bones.get(&node.name_lower) {
            let err = cached.translation.sub(recomputed[i].translation).length();
            if err > 0.05 {
                return Err(format!(
                    "with_relaxed_humanoid_arms mismatch on '{}': err={err:.4}",
                    node.name_lower
                ));
            }
        }
    }
    // Check creature NIF skinning AABBs don't explode (e.g. deathclaw, nvgecko, radscorpion, nvsecuritron).
    for (skel_p, mesh_p) in [
        ("meshes\\creatures\\nvgecko\\skeleton.nif", "meshes\\creatures\\nvgecko\\nvgecko.nif"),
        ("meshes\\creatures\\deathclaw\\skeleton.nif", "meshes\\creatures\\deathclaw\\deathclaw.nif"),
        ("meshes\\creatures\\radscorpion\\skeleton.nif", "meshes\\creatures\\radscorpion\\radscorpion.nif"),
        ("meshes\\creatures\\nvsecuritron\\skeleton.nif", "meshes\\creatures\\nvsecuritron\\nvsecuritron.nif"),
    ] {
        let sk = parse_nif_skeleton(&vfs.read(skel_p).map_err(|e| format!("{skel_p}: {e}"))?)
            .map_err(|e| format!("{e}"))?;
        let nf = parse_nif_with_skeleton(
            &vfs.read(mesh_p).map_err(|e| format!("{mesh_p}: {e}"))?,
            Some(&sk),
            NifLoadOptions::default(),
        )
        .map_err(|e| format!("{mesh_p}: {e}"))?;
        let mut aabb = Aabb::EMPTY;
        for m in &nf.meshes {
            for &p in &m.positions {
                if !p.x.is_finite() || !p.y.is_finite() || !p.z.is_finite() {
                    return Err(format!("{mesh_p} produced non-finite vertex"));
                }
                aabb.expand(p);
            }
        }
        let span = aabb.max.sub(aabb.min).length();
        if !aabb.is_valid() || span > 1200.0 || span < 10.0 {
            return Err(format!("{mesh_p} exploded/empty AABB span={span:.1}"));
        }
    }
    // Verify pre-indexed bone_node_indices on a built actor.
    let terrain = TerrainHeightMap::default();
    let player_actor = build_player_actor(vfs, esm, false, None, &[], Some(pistol_id(esm)), false, &terrain)
        .ok_or("build_player_actor returned None")?;
    let prig = player_actor.skin_rig.as_ref().ok_or("player_actor missing skin_rig")?;
    let total_bones: usize = prig.batch_rigs.iter().map(|b| b.bones.len()).sum();
    let indexed_ok = prig
        .batch_rigs
        .iter()
        .all(|b| b.bone_node_indices.len() == b.bones.len());
    if total_bones == 0 || !indexed_ok {
        return Err(format!("player_actor pre-index invalid: bones={total_bones} ok={indexed_ok}"));
    }
    println!(
        "[PASS] 3. Relaxed skeleton consistent (nodes={}), 4 creature NIF AABBs sane, player_actor bones={total_bones} pre-indexed",
        relaxed.nodes.len()
    );

    // 4. ActorAnimState cross-fade, upper/lower-body split, one-shot completion
    let mut anim_lib = AnimLibrary::new();
    let walk_key = anim_lib
        .ensure_key("meshes\\characters\\_male\\locomotion\\male\\mtforward.kf", vfs)
        .ok_or("load walk clip")?;
    let idle_key = anim_lib
        .ensure_key("meshes\\characters\\_male\\locomotion\\mtidle.kf", vfs)
        .ok_or("load idle clip")?;
    let reload_3p_key = anim_lib
        .ensure_key("meshes\\characters\\_male\\1hpreloada.kf", vfs)
        .ok_or("load 3p 1hpreloada.kf")?;

    let mut st = ActorAnimState::default();
    st.set_base_clip(ActorAnimKind::Idle, &idle_key, true, 0.2);
    st.set_base_clip(ActorAnimKind::Walk, &walk_key, true, 0.2);
    if st.blend_alpha != 0.0 || st.prev_base_clip_key.as_deref() != Some(idle_key.as_str()) {
        return Err("cross-fade did not start cleanly".into());
    }
    st.advance(0.10, &anim_lib);
    if !(0.4..=0.6).contains(&st.blend_alpha) {
        return Err(format!("expected blend_alpha ~0.5, got {}", st.blend_alpha));
    }
    st.advance(0.20, &anim_lib);
    if st.blend_alpha < 0.999 || st.prev_base_clip_key.is_some() {
        return Err("cross-fade did not finish cleanly".into());
    }
    // Trigger one-shot Reload upper-body overlay while walking.
    st.trigger_upper(&reload_3p_key, false);
    st.advance(0.25, &anim_lib);
    let mask = raw_skel.compute_upper_body_mask();
    let walk_c = anim_lib.peek_by_key(&walk_key).unwrap();
    let rel_c = anim_lib.peek_by_key(&reload_3p_key).unwrap();
    let mut w_only = Vec::new();
    let mut w_blended = Vec::new();
    raw_skel.evaluate_blended_into(
        Some(ClipLayer { clip: walk_c, time: st.base_time, looping: true, weight: 1.0 }),
        None,
        None,
        Some(&mask),
        HeadGazePose::default(),
        &mut w_only,
    );
    raw_skel.evaluate_blended_into(
        Some(ClipLayer { clip: walk_c, time: st.base_time, looping: true, weight: 1.0 }),
        None,
        Some(ClipLayer { clip: rel_c, time: st.upper_time, looping: false, weight: 1.0 }),
        Some(&mask),
        HeadGazePose::default(),
        &mut w_blended,
    );
    let l_thigh = raw_skel.find_node_index("bip01 l thigh").ok_or("no bip01 l thigh")?;
    let r_hand = raw_skel.find_node_index("bip01 r hand").ok_or("no bip01 r hand")?;
    let leg_diff = w_only[l_thigh].translation.sub(w_blended[l_thigh].translation).length();
    let hand_diff = w_only[r_hand].translation.sub(w_blended[r_hand].translation).length();
    if leg_diff > 0.05 || hand_diff < 1.0 {
        return Err(format!(
            "upper/lower split failed: leg_diff={leg_diff:.3} (want ~0), hand_diff={hand_diff:.3} (want >1)"
        ));
    }
    // Verify one-shot clears on completion.
    for _ in 0..40 {
        st.advance(0.1, &anim_lib);
    }
    if st.upper_clip_key.is_some() {
        return Err("one-shot upper clip did not clear on completion".into());
    }
    // Verify reskin_actor_blended works with pre-indexed player_actor.
    let mut pbufs = Vec::new();
    let (pb, _) = reskin_actor_blended(&player_actor, &mut st, &anim_lib, HeadGazePose::default(), Default::default(), &mut pbufs);
    if pb == 0 {
        return Err("reskin_actor_blended returned 0 animated bones".into());
    }
    println!("[PASS] 4. Mixer cross-fade, upper/lower split (leg_diff={leg_diff:.4}, hand_diff={hand_diff:.2}), one-shot completion");

    // 5. PlayIdle / PlayGroup / Sleep & Work gaze root-lock / LegateCampTent initially-dead actors
    if map_play_group_name_to_kind("Forward") != Some(ActorAnimKind::Walk)
        || map_play_group_name_to_kind("ReloadA") != Some(ActorAnimKind::Reload)
        || map_play_group_id_to_kind(3) != Some(ActorAnimKind::Walk)
        || map_play_group_id_to_kind(32) != Some(ActorAnimKind::RangedAttack)
    {
        return Err("PlayGroup mapping mismatch".into());
    }
    let act = dummy_actor(0x9001, Vec3::ZERO);
    let rpg = RpgState::default();
    let mut rts = ActorRuntime::from_scene_actors(&[act.clone()], &rpg);
    for state in [ActorAiState::Sleep, ActorAiState::Work] {
        rts[0].state = state;
        rts[0].yaw_rad = 0.0;
        apply_actor_gaze_toward(&mut rts[0], &act, Vec3::new(100.0, -50.0, 110.0), 0.5, 5.0);
        if rts[0].yaw_rad.abs() > 1e-4 {
            return Err(format!("{state:?} did not lock root yaw during gaze: {}", rts[0].yaw_rad));
        }
    }
    let legate_scene = load_scene(vfs, esm, "MojaveWasteland", &CellTarget::Name("LegateCampTent".into()), 0)
        .map_err(|e| format!("load LegateCampTent: {e}"))?;
    let legate_rts = ActorRuntime::from_scene_actors(&legate_scene.actors, &rpg);
    let dead_count = legate_rts.iter().filter(|r| r.state == ActorAiState::Dead).count();
    if dead_count < 3 {
        return Err(format!(
            "expected >=3 initially-dead actors in LegateCampTent, got {dead_count}/{}",
            legate_rts.len()
        ));
    }
    println!("[PASS] 5. PlayGroup mappings, Sleep/Work gaze lock, LegateCampTent initially-dead={dead_count}/{}", legate_rts.len());

    // 6. Core 8 creature families + ranged detection
    for (fam, expect_ranged) in CREATURE_FAMILIES {
        let skel_path = format!("meshes\\creatures\\{fam}\\skeleton.nif");
        let skel_bytes = vfs
            .read(&skel_path)
            .map_err(|e| format!("missing skeleton {skel_path}: {e}"))?;
        let skel = parse_nif_skeleton(&skel_bytes).map_err(|e| format!("{skel_path}: {e}"))?;
        if skel.bones.is_empty() {
            return Err(format!("{skel_path} has 0 bones"));
        }
        // Find a real CREA record in ESM using this skeleton family.
        let matching_crea: Vec<_> = esm
            .creatures
            .values()
            .filter(|c| {
                c.skeleton_model
                    .as_deref()
                    .is_some_and(|s| s.to_ascii_lowercase().replace('/', "\\").contains(&format!("\\{fam}\\")))
            })
            .collect();
        if matching_crea.is_empty() {
            return Err(format!("no CREA in ESM using family {fam}"));
        }
        // The archive contains dead-only variants and unplaced add-on templates.
        // Prefer a living, self-contained base and keep selection independent of hash order.
        let sample = matching_crea.iter().copied()
            .filter(|c| !c.starts_dead && !c.model_parts.is_empty())
            .min_by_key(|c| (c.template_id.is_some(), c.form_id))
            .ok_or_else(|| format!("no living {fam} base with model parts"))?;
        let placed = PlacedActor {
            form_id: 0x0F00_0001,
            is_creature: true,
            edid: sample.edid.clone(),
            base_id: sample.form_id,
            pos: [0.0; 3],
            rot: [0.0; 3],
            scale: 1.0,
            linked_ref_id: None,
            patrol_idle_secs: None,
            enable_parent_id: None,
            enable_parent_flags: 0,
            initially_disabled: false,
            starts_dead: false,
        };
        let built = build_actor_instances(vfs, esm, &[placed], &terrain);
        if built.len() != 1 || built[0].triangle_count == 0 || built[0].skin_rig.is_none() {
            return Err(format!("failed to build creature {fam} ({})", sample.edid));
        }
        let idle_k = anim_lib.resolve_for_actor_key(&built[0], ActorAnimKind::Idle, Some(esm), vfs);
        let atk_k = anim_lib.resolve_for_actor_key(&built[0], ActorAnimKind::Attack, Some(esm), vfs);
        if idle_k.is_none() || atk_k.is_none() {
            return Err(format!("creature {fam} missing anims: idle={idle_k:?} atk={atk_k:?}"));
        }
        if expect_ranged {
            let any_ranged = matching_crea
                .iter()
                .any(|c| creature_ranged_and_weapon(esm, c).0);
            if !any_ranged {
                return Err(format!("expected at least one ranged CREA in family {fam}"));
            }
        }
    }
    println!("[PASS] 6. All core 8+1 creature families resolve skeletons + .kf + ranged detection");

    // 7. FirstPersonRig + 3rd-person spring-arm camera wall pullback
    let mut fp = FirstPersonRig::load(vfs, false).ok_or("FirstPersonRig::load returned None")?;
    if fp.weapon_node_idx.is_none() || fp.hands_batches.is_empty() {
        return Err(format!(
            "FirstPersonRig missing weapon bone ({:?}) or hands ({})",
            fp.weapon_node_idx,
            fp.hands_batches.len()
        ));
    }
    let fp_idle = FirstPersonRig::resolve_clip("1hp", "idle", 'a', &mut anim_lib, vfs)
        .ok_or("missing _1stperson 1hp idle/aim")?;
    let fp_atk = FirstPersonRig::resolve_clip("1hp", "attack", 'a', &mut anim_lib, vfs)
        .ok_or("missing _1stperson 1hp attack")?;
    let fp_rel = FirstPersonRig::resolve_clip("1hp", "reload", 'a', &mut anim_lib, vfs)
        .ok_or("missing _1stperson 1hp reload")?;
    fp.anim_state.set_base_clip(ActorAnimKind::Idle, &fp_idle, true, 0.0);
    fp.anim_state.trigger_upper(&fp_atk, false);
    let (wrel, fpn) = fp.evaluate_weapon_rel_camera(0.05, &anim_lib);
    if wrel.is_none() || fpn == 0 {
        return Err(format!("FirstPersonRig evaluation failed: wrel={wrel:?} n={fpn}"));
    }
    let _ = fp_rel;

    // Wall directly behind player at y = -50 (player at origin facing +Y).
    let wall_tris = vec![
        ColliderTri::from_vertices(
            Vec3::new(-200.0, -50.0, -50.0),
            Vec3::new(200.0, -50.0, -50.0),
            Vec3::new(200.0, -50.0, 250.0),
        ),
        ColliderTri::from_vertices(
            Vec3::new(-200.0, -50.0, -50.0),
            Vec3::new(200.0, -50.0, 250.0),
            Vec3::new(-200.0, -50.0, 250.0),
        ),
    ];
    let collider = SpatialCollider::from_triangles_and_terrain(wall_tris, TerrainHeightMap::default());
    let pc = PlayerController::spawn_grounded(Vec3::ZERO, 0.0, 0.0, true, true, &collider);
    let fake_scene = Scene {
        name: "Test".into(),
        display_name: "Test".into(),
        cell_form_id: Some(0x100),
        cell_owner_id: None,
        encounter_zone_id: None,
        acoustic_space_id: None,
        is_interior: true,
        sun_dir: Vec3::Z,
        sun_color: [1.0; 3],
        ambient_color: [0.5; 3],
        sky_color: [0.5; 3],
        ground_color: [0.3; 3],
        fog_color: [0.5; 3],
        fog_near: 100.0,
        fog_far: 5000.0,
        batches: Vec::new(),
        point_lights: Vec::new(),
        doors: Vec::new(),
        swing_doors: Vec::new(),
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
        collider,
        default_camera: CameraSpawn {
            pos: Vec3::ZERO,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
        },
        stats: SceneStats::default(),
    };
    let cam3 = crate::compute_third_person_camera(&pc, &fake_scene, 175.0, 66.0);
    if cam3.pos.y < -45.0 {
        return Err(format!(
            "3rd-person camera clipped behind wall at y=-50: cam.pos={:?}",
            cam3.pos
        ));
    }
    println!(
        "[PASS] 7. FirstPersonRig (hands={}, bones={fpn}) & 3rd-person spring-arm pullback (cam.y={:.1} > -45)",
        fp.hands_batches.len(),
        cam3.pos.y
    );

    // 8. NifRagdollRig parsing + terrain-conforming corpse slope settling
    let rrig = raw_skel
        .ragdoll
        .as_ref()
        .ok_or("_male/skeleton.nif missing NifRagdollRig")?;
    if rrig.bodies.len() < 10 || rrig.constraints.len() < 10 {
        return Err(format!(
            "expected >=10 ragdoll bodies/constraints, got {}/{}",
            rrig.bodies.len(),
            rrig.constraints.len()
        ));
    }
    let (sp, sr, gz) = compute_corpse_slope_angles(Vec3::new(0.0, 0.0, 50.0), 0.0, 128.0, |x, y, _z| {
        Some(10.0 + 0.35 * y + 0.15 * x)
    });
    if sp.abs() < 0.25 || sr.abs() < 0.08 || gz != Some(10.0) {
        return Err(format!(
            "slope settling mismatch: pitch={sp:.3} roll={sr:.3} gz={gz:?}"
        ));
    }
    let mut rstate = RagdollRuntimeState::default();
    let mut posed = Vec::new();
    raw_skel.evaluate_death_collapse_into(1.0, false, &mut posed);
    for _ in 0..80 {
        step_ragdoll_relax(rrig, &mut rstate, &Transform::IDENTITY, 0.85, 0.033, &mut posed, |_, _, _| Some(0.0));
    }
    if !rstate.sleeping {
        return Err("ragdoll relax did not enter sleeping state".into());
    }
    println!(
        "[PASS] 8. Ragdoll rig (bodies={}, constraints={}), slope pitch={sp:.3} roll={sr:.3}, slept=true",
        rrig.bodies.len(),
        rrig.constraints.len()
    );

    // 9. Pack v23 index.obidx & anims.obanim roundtrip
    let idx_bytes = encode_esm_index(esm);
    let idx_dec = decode_esm_index(&idx_bytes, esm.path().to_path_buf())
        .map_err(|e| format!("decode_esm_index v23: {e}"))?;
    if idx_dec.ragdolls.len() != 38 || idx_dec.idle_markers.len() != 211 {
        return Err("v23 obidx roundtrip lost ragdolls or idle_markers".into());
    }
    let p_dec = idx_dec.find_weapon_by_edid("WeapNV9mmPistol").ok_or("missing 9mm after roundtrip")?;
    if p_dec.reload_anim != 11 || p_dec.first_person_model_id.is_none() {
        return Err("v23 obidx roundtrip lost WEAP WNAM/reload_anim".into());
    }
    let anim_bytes = encode_anim_pack(&[(
        "meshes\\characters\\_1stperson\\1hpreloada.kf".into(),
        reload_clip.clone(),
    )]);
    let anim_dec = decode_anim_pack(&anim_bytes).map_err(|e| format!("decode_anim_pack v23: {e}"))?;
    let c_dec = anim_dec
        .get("meshes\\characters\\_1stperson\\1hpreloada.kf")
        .ok_or("missing clip in decoded obanim")?;
    if c_dec.text_keys.len() != reload_clip.text_keys.len() || (c_dec.weight - reload_clip.weight).abs() > 1e-5 {
        return Err("v23 obanim roundtrip lost weight/text_keys".into());
    }
    println!(
        "[PASS] 9. Pack v23 roundtrip (obidx={} KiB, obanim={} KiB)",
        idx_bytes.len() / 1024,
        anim_bytes.len() / 1024
    );

    println!(
        "=== Milestone M9b ALL 9 CHECKS PASSED in {:.2}s ===",
        t0.elapsed().as_secs_f32()
    );
    Ok(())
}

fn pistol_id(esm: &EsmIndex) -> u32 {
    esm.find_weapon_by_edid("WeapNV9mmPistol")
        .map(|w| w.form_id)
        .unwrap_or(0)
}
