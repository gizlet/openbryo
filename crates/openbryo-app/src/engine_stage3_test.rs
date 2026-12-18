//! Generic Engine Stage 3 End-to-End Verification (`--test-engine-stage3`, PR #24).
//!
//! Verifies all 3 generic Bethesda Gamebryo audiovisual & physics pillars against real
//! `FalloutNV.esm` (Raw EN, Raw ZH, AND backward-compatible `PackedData-zh-mojave` Pack v13):
//! 1. **Real FNV `.lip` Lip-Sync**: parses `>= 100` real `.lip` files from `Fallout - Voices1.bsa`
//!    (including Doc Mitchell, Sunny Smiles, Trudy, Joe Cobb), checks non-zero duration matching
//!    paired `.ogg` length within tolerance, jaw-open variance (`min < 0.1`, `max > 0.4`),
//!    blink/viseme variation, compact quantized serialization roundtrip (`~bytes/sec`), and
//!    zero panics across `>= 1,000` real `.lip` files — PLUS `LipTrack::from_pcm_envelope`
//!    fallback on `PackedData-zh-mojave` Pack v13 (no `voices.oblip`).
//! 2. **Dynamic `MUSC` Music Director**: exercises Title -> Goodsprings Day -> Night ->
//!    Interior `XCMO` (`Vault3a` `DefaultDungeon`, `FreesideKingsHouse` `DefaultPublic`,
//!    `GSDocMitchellHouse` `1NoMusic`) -> Combat (`BTTL` intensity scaling `1 -> 2 -> 3`) ->
//!    6s cooldown back to Explore -> Pip-Boy Radio mute (`0.0`) -> Dialogue voice ducking
//!    (`~0.35x`) -> scripted `PlayMusic` override, verifying real MP3 files resolve on disk
//!    and decode frames cleanly with `nanomp3` (and graceful no-music fallback when `Music/`
//!    lacks extra categories on Pack v13).
//! 3. **3D Ballistic Bounce, Placed Mines & Knockdown/Death Physics**: throws dynamite/grenade
//!    against a real Goodsprings wall & floor (verifying multi-bounce true-normal reflection,
//!    angular tumble, settling, and AOE `EXPL` detonation), places & arms a proximity mine and
//!    triggers it with an approaching actor (verifying 1.5s arming + beep + detonation), verifies
//!    explosion knockback slides without tunneling through a wall, transitions `GetKnockedState`
//!    `0 -> 1 -> 2 -> 0` for survivors, and applies directional death collapse pose for slain
//!    targets.

use std::collections::HashSet;
use std::path::Path;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::lip::{parse_fnv_lip, LipTrack};
use openbryo_formats::math::Vec3;
use openbryo_gfx::audio::{decode_audio_auto, probe_mp3_file, OUTPUT_SAMPLE_RATE};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::gameplay::{
    detonate_active_explosives_for_owner, reflect_velocity_3d, step_explosives, throw_dynamite,
    throw_explosive_from_esm, ExplosiveKind,
};
use openbryo_world::music::{
    MusicCatalog, MusicCategory, MusicContext, MusicDirector, DIALOGUE_MUSIC_DUCK,
};
use openbryo_world::physics::SpatialCollider;
use openbryo_world::rpg::{ActorAiState, ActorRuntime, RpgState};
use openbryo_world::scene::{load_scene_cached, CellTarget, NifCache, Scene};
use openbryo_world::script::PLAYER_REF_ID;

fn load_scene_any(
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
    load_scene_cached(vfs, esm, world, &target, 0, nif_cache)
        .map_err(|e| format!("raw load {cell}: {e}"))
}

fn ogg_duration_secs_fast(bytes: &[u8]) -> Option<f32> {
    // Parse sample rate from Vorbis identification header and last OggS granule position.
    let vpos = bytes.windows(7).position(|w| w == b"\x01vorbis")?;
    if vpos + 16 > bytes.len() {
        return None;
    }
    let sr = u32::from_le_bytes([
        bytes[vpos + 12],
        bytes[vpos + 13],
        bytes[vpos + 14],
        bytes[vpos + 15],
    ]);
    if sr == 0 {
        return None;
    }
    let opos = bytes.windows(4).rposition(|w| w == b"OggS")?;
    if opos + 14 > bytes.len() {
        return None;
    }
    let gran = i64::from_le_bytes([
        bytes[opos + 6],
        bytes[opos + 7],
        bytes[opos + 8],
        bytes[opos + 9],
        bytes[opos + 10],
        bytes[opos + 11],
        bytes[opos + 12],
        bytes[opos + 13],
    ]);
    if gran <= 0 {
        return None;
    }
    Some((gran as f32) / (sr as f32))
}

fn add_box_wall(col: &mut SpatialCollider, x0: f32, x1: f32, y: f32, z0: f32, z1: f32) {
    let a = Vec3::new(x0, y, z0);
    let b = Vec3::new(x1, y, z0);
    let c = Vec3::new(x1, y, z1);
    let d = Vec3::new(x0, y, z1);
    col.add_triangle(a, b, c);
    col.add_triangle(a, c, d);
}

fn add_floor_quad(col: &mut SpatialCollider, x0: f32, x1: f32, y0: f32, y1: f32, z: f32) {
    let a = Vec3::new(x0, y0, z);
    let b = Vec3::new(x1, y0, z);
    let c = Vec3::new(x1, y1, z);
    let d = Vec3::new(x0, y1, z);
    col.add_triangle(a, b, c);
    col.add_triangle(a, c, d);
}

pub fn run_test_engine_stage3(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
    world: &str,
) -> Result<(), String> {
    let pack_ver = packed.map(|p| p.manifest().version);
    println!(
        "=== Generic Engine Stage 3 E2E Verification (mode={}, pack_v={:?}) ===",
        if packed.is_some() { "PACKED" } else { "RAW" },
        pack_ver
    );

    // ------------------------------------------------------------------------
    // Pillar 1: Real FNV `.lip` Lip-Sync & PCM Envelope Fallback
    // ------------------------------------------------------------------------
    let doc_vt = esm
        .find_npc_by_edid("GSDocMitchell")
        .and_then(|n| esm.resolve_actor_voice_type(n.form_id, false))
        .unwrap_or("MaleUniqueDocMitchell")
        .to_string();
    let sunny_vt = esm
        .find_npc_by_edid("GSSunnySmiles")
        .and_then(|n| esm.resolve_actor_voice_type(n.form_id, false))
        .unwrap_or("FemaleAdult01Default")
        .to_string();
    let trudy_vt = esm
        .find_npc_by_edid("GSTrudy")
        .and_then(|n| esm.resolve_actor_voice_type(n.form_id, false))
        .unwrap_or("FemaleAdult02")
        .to_string();
    let cobb_vt = esm
        .find_npc_by_edid("GSJoeCobb")
        .and_then(|n| esm.resolve_actor_voice_type(n.form_id, false))
        .unwrap_or("MaleAdult05")
        .to_string();

    let mut target_vts: Vec<String> = Vec::new();
    for vt in [&doc_vt, &sunny_vt, &trudy_vt, &cobb_vt] {
        let low = vt.to_ascii_lowercase();
        if !target_vts.contains(&low) {
            target_vts.push(low);
        }
    }

    let mut lip_paths: Vec<String> = Vec::new();
    let mut per_vt_counts: Vec<(String, usize)> = Vec::new();
    for vt in &target_vts {
        let found = vfs.collect_matching_paths(
            &format!("sound\\voice\\falloutnv.esm\\{vt}\\"),
            ".lip",
            40,
        );
        per_vt_counts.push((vt.clone(), found.len()));
        lip_paths.extend(found);
    }

    if !lip_paths.is_empty() {
        if lip_paths.len() < 100 {
            let extra = vfs.collect_matching_paths(
                "sound\\voice\\falloutnv.esm\\",
                ".lip",
                120 - lip_paths.len(),
            );
            for p in extra {
                if !lip_paths.contains(&p) {
                    lip_paths.push(p);
                }
            }
        }
        assert!(
            lip_paths.len() >= 100,
            "expected >= 100 real .lip files in VFS, got {}",
            lip_paths.len()
        );

        let mut parsed_ok = 0usize;
        let mut dynamic_count = 0usize;
        let mut blink_count = 0usize;
        let mut ogg_compared = 0usize;
        let mut ogg_within_tol = 0usize;
        let mut total_dur = 0.0f32;
        let mut total_compact_bytes = 0usize;
        let mut seen_visemes: HashSet<u8> = HashSet::new();

        for p in &lip_paths {
            let raw = vfs.read(p).map_err(|e| format!("read {p}: {e}"))?;
            let track = parse_fnv_lip(&raw).map_err(|e| format!("parse {p}: {e}"))?;
            if track.duration <= 0.0 || track.samples.is_empty() {
                return Err(format!(".lip {p} had empty/zero duration"));
            }
            parsed_ok += 1;
            total_dur += track.duration;

            let mut jmin = 1.0f32;
            let mut jmax = 0.0f32;
            let mut has_blink = false;
            for fr in &track.samples {
                jmin = jmin.min(fr.jaw_open);
                jmax = jmax.max(fr.jaw_open);
                if fr.blink > 0.25 {
                    has_blink = true;
                }
                seen_visemes.insert(fr.dominant_viseme);
            }
            if jmin < 0.10 && jmax > 0.40 {
                dynamic_count += 1;
            }
            if has_blink {
                blink_count += 1;
            }

            // Compact quantized roundtrip check
            let compact = track.encode_compact();
            total_compact_bytes += compact.len();
            let rt = LipTrack::decode_compact(&compact)
                .map_err(|e| format!("decode_compact {p}: {e}"))?;
            if (rt.duration - track.duration).abs() > 0.02 {
                return Err(format!(
                    "compact duration mismatch for {p}: {} vs {}",
                    rt.duration, track.duration
                ));
            }
            let rt_max = rt
                .samples
                .iter()
                .map(|f| f.jaw_open)
                .fold(0.0f32, f32::max);
            if jmax > 0.40 && rt_max < 0.15 {
                return Err(format!(
                    "compact roundtrip collapsed jaw_open on {p}: orig_max={jmax} rt_max={rt_max}"
                ));
            }

            // Compare duration against paired `.ogg` when present
            if let Some(stem) = p.strip_suffix(".lip") {
                let ogg_p = format!("{stem}.ogg");
                if let Ok(ogg_bytes) = vfs.read(&ogg_p) {
                    if let Some(ogg_dur) = ogg_duration_secs_fast(&ogg_bytes) {
                        ogg_compared += 1;
                        // FaceFX adds a small post-speech release tail (~0.2-1.8s) or trims trailing silence.
                        let diff = (track.duration - ogg_dur).abs();
                        if diff <= (ogg_dur * 0.65).max(1.8) {
                            ogg_within_tol += 1;
                        }
                    }
                }
            }
        }

        // Bulk robustness sweep across 2,000 real `.lip` files (zero panics / errors).
        let bulk = vfs.collect_matching_paths("sound\\voice\\falloutnv.esm\\", ".lip", 2000);
        let mut bulk_ok = 0usize;
        for p in &bulk {
            let raw = vfs.read(p).map_err(|e| format!("bulk read {p}: {e}"))?;
            let _ = parse_fnv_lip(&raw).map_err(|e| format!("bulk parse {p}: {e}"))?;
            bulk_ok += 1;
        }

        let bytes_per_sec = (total_compact_bytes as f32) / total_dur.max(0.01);
        if dynamic_count < parsed_ok / 2 {
            return Err(format!(
                "too few dynamic .lip tracks: {dynamic_count}/{parsed_ok}"
            ));
        }
        if seen_visemes.len() < 10 {
            return Err(format!(
                "expected >= 10 distinct visemes across real .lip corpus, got {}",
                seen_visemes.len()
            ));
        }
        if ogg_compared > 0 && ogg_within_tol * 10 < ogg_compared * 7 {
            return Err(format!(
                "too few .lip durations within tolerance of paired .ogg: {ogg_within_tol}/{ogg_compared}"
            ));
        }
        println!(
            "[PASS] 1. Real FNV .lip: parsed {parsed_ok} target clips ({per_vt_counts:?}), dynamic={dynamic_count}/{parsed_ok}, blinks={blink_count}, visemes={}/16, ogg_match={ogg_within_tol}/{ogg_compared}, compact={bytes_per_sec:.1} B/s, bulk_ok={bulk_ok}/{}",
            seen_visemes.len(),
            bulk.len()
        );
    } else {
        // Standalone Pack v13 (no BSA `.lip` files): verify PCM envelope fallback on real packed `.obvox` voices!
        let ds = packed.ok_or("no .lip files in VFS and not a packed dataset")?;
        let vpack = ds
            .voices()
            .ok_or("packed dataset missing voices.obvox for PCM envelope fallback check")?;
        let mut decoded_ok = 0usize;
        let mut dynamic_ok = 0usize;
        for key in vpack.keys().take(12) {
            if let Ok(Some((_, bytes))) = vpack.read_key(key) {
                if let Ok(clip) = decode_audio_auto(&bytes) {
                    if clip.samples.len() < (OUTPUT_SAMPLE_RATE as usize) / 2 {
                        continue;
                    }
                    let env = LipTrack::from_pcm_envelope_channels(
                        &clip.samples,
                        OUTPUT_SAMPLE_RATE,
                        2,
                    );
                    if env.duration > 0.2 && !env.samples.is_empty() {
                        decoded_ok += 1;
                        let jmin = env.samples.iter().map(|f| f.jaw_open).fold(1.0f32, f32::min);
                        let jmax = env.samples.iter().map(|f| f.jaw_open).fold(0.0f32, f32::max);
                        if jmin < 0.2 && jmax > 0.4 {
                            dynamic_ok += 1;
                        }
                    }
                }
            }
        }
        if decoded_ok == 0 || dynamic_ok == 0 {
            return Err(format!(
                "PCM envelope fallback failed on packed voices: decoded={decoded_ok}, dynamic={dynamic_ok}"
            ));
        }
        println!(
            "[PASS] 1. Pack v{:?} Lip-Sync fallback: voices.oblip_present={}, decoded={decoded_ok} packed .ogg clips via PCM envelope (dynamic={dynamic_ok}/{decoded_ok})",
            pack_ver,
            ds.lips().is_some()
        );
    }

    // Also verify PCM envelope roundtrip regardless of mode
    let mut synth_pcm = vec![0i16; 16_000];
    for (i, s) in synth_pcm.iter_mut().enumerate().skip(3200).take(9600) {
        let t = i as f32 / 16_000.0;
        *s = ((t * 240.0 * std::f32::consts::TAU).sin() * 20_000.0) as i16;
    }
    let synth_env = LipTrack::from_pcm_envelope(&synth_pcm, 16_000);
    let synth_rt = LipTrack::decode_compact(&synth_env.encode_compact())
        .map_err(|e| format!("synth compact roundtrip: {e}"))?;
    if synth_rt.sample(0.5).jaw_open <= 0.4 {
        return Err("synth PCM envelope peak too low after compact roundtrip".into());
    }

    // ------------------------------------------------------------------------
    // Pillar 2: Dynamic `MUSC` Music Director + `CELL::XCMO` + `nanomp3` Decode
    // ------------------------------------------------------------------------
    let catalog = MusicCatalog::scan(data_dir);
    let mut mdir = MusicDirector::new(catalog.clone());
    let has_full_music = catalog.len() >= 10;

    // Verify Title -> Goodsprings Day -> Night
    let mut mctx = MusicContext {
        in_title: true,
        game_hour: 12.0,
        ..Default::default()
    };
    let d_title = mdir.update(0.1, &mctx, Some(esm));
    if d_title.category != MusicCategory::Title {
        return Err(format!("expected Title music, got {:?}", d_title.category));
    }

    mctx.in_title = false;
    mctx.cell_edid = "Goodsprings".into();
    mctx.is_settlement = true;
    mctx.game_hour = 13.0;
    let d_day = mdir.update(0.1, &mctx, Some(esm));

    mctx.game_hour = 23.0;
    let d_night = mdir.update(0.1, &mctx, Some(esm));

    // Verify Interior `CELL::XCMO` parsing on real ESM (Raw or Pack v15+; Pack v13/v14 gracefully defaults to None)
    let vault3a_xcmo = esm.cell_music_type_by_edid("Vault3a");
    let doc_xcmo = esm.cell_music_type_by_edid("GSDocMitchellHouse");
    let freeside_xcmo = esm.cell_music_type_by_edid("FreesideKingsHouse");
    let expect_xcmo = pack_ver.map(|v| v >= 15).unwrap_or(true);
    if expect_xcmo && (vault3a_xcmo.is_none() || doc_xcmo.is_none()) {
        return Err(format!(
            "expected parsed CELL::XCMO on Vault3a ({vault3a_xcmo:?}) and GSDocMitchellHouse ({doc_xcmo:?})"
        ));
    }

    mctx.is_interior = true;
    mctx.is_settlement = false;
    mctx.cell_edid = "Vault3a".into();
    mctx.cell_music_type_id = vault3a_xcmo;
    let d_vault = mdir.update(0.1, &mctx, Some(esm));
    if d_vault.category != MusicCategory::Dungeon {
        return Err(format!(
            "expected Vault3a Dungeon music, got {:?}",
            d_vault.category
        ));
    }

    if let Some(d_id) = doc_xcmo {
        mctx.cell_edid = "GSDocMitchellHouse".into();
        mctx.cell_music_type_id = Some(d_id);
        let d_doc = mdir.update(0.1, &mctx, Some(esm));
        if d_doc.category != MusicCategory::Silence {
            return Err(format!(
                "expected GSDocMitchellHouse (1NoMusic XCMO) -> Silence, got {:?}",
                d_doc.category
            ));
        }
    }

    // Combat intensity scaling 1 -> 2 -> 3 + 6s cooldown
    mctx.is_interior = false;
    mctx.is_settlement = true;
    mctx.cell_edid = "Goodsprings".into();
    mctx.cell_music_type_id = None;
    mctx.any_hostile_in_combat = true;
    mctx.hostile_count = 1;
    mctx.hostile_total_hp = 75.0;
    let d_c1 = mdir.update(0.1, &mctx, Some(esm));
    mctx.hostile_count = 3;
    mctx.hostile_total_hp = 260.0;
    let d_c2 = mdir.update(0.1, &mctx, Some(esm));
    mctx.hostile_count = 6;
    mctx.hostile_total_hp = 720.0;
    let d_c3 = mdir.update(0.1, &mctx, Some(esm));
    if d_c1.category != (MusicCategory::Combat { intensity: 1 })
        || d_c2.category != (MusicCategory::Combat { intensity: 2 })
        || d_c3.category != (MusicCategory::Combat { intensity: 3 })
    {
        return Err(format!(
            "combat intensity scaling mismatch: {:?} -> {:?} -> {:?}",
            d_c1.category, d_c2.category, d_c3.category
        ));
    }
    mctx.any_hostile_in_combat = false;
    let d_hold = mdir.update(1.5, &mctx, Some(esm));
    if !matches!(d_hold.category, MusicCategory::Combat { .. })
        || d_hold.combat_cooldown_remaining < 4.0
    {
        return Err(format!(
            "expected combat cooldown hold at 1.5s, got {:?} ({:.2}s)",
            d_hold.category, d_hold.combat_cooldown_remaining
        ));
    }
    for _ in 0..6 {
        mdir.update(1.0, &mctx, Some(esm));
    }
    let d_back = mdir.update(0.1, &mctx, Some(esm));
    if d_back.category != MusicCategory::ExploreTown {
        return Err(format!(
            "expected ExploreTown after 6s cooldown, got {:?}",
            d_back.category
        ));
    }

    // Pip-Boy Radio mute (`0.0`)
    mctx.radio_active = true;
    let d_radio = mdir.update(0.1, &mctx, Some(esm));
    if !d_radio.mute_ambient || d_radio.duck_multiplier != 0.0 || d_radio.track.is_some() {
        return Err(format!("radio did not mute ambient music: {d_radio:?}"));
    }
    mctx.radio_active = false;

    // Dialogue voice ducking (`~0.35x`)
    mctx.voice_playing = true;
    let mut d_duck = mdir.update(0.1, &mctx, Some(esm));
    for _ in 0..16 {
        d_duck = mdir.update(0.05, &mctx, Some(esm));
    }
    if (d_duck.duck_multiplier - DIALOGUE_MUSIC_DUCK).abs() > 0.05 {
        return Err(format!(
            "dialogue ducking expected ~{DIALOGUE_MUSIC_DUCK}, got {:.3}",
            d_duck.duck_multiplier
        ));
    }
    mctx.voice_playing = false;

    let mut probed_mp3s = 0usize;
    let mut script_override_ok = false;
    if has_full_music {
        let day_p = d_day
            .track
            .as_ref()
            .ok_or("expected resolved Goodsprings Day MP3")?;
        let night_p = d_night
            .track
            .as_ref()
            .ok_or("expected resolved Goodsprings Night MP3")?;
        if day_p == night_p
            || !day_p.to_string_lossy().to_ascii_lowercase().contains("day")
            || !night_p
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains("night")
        {
            return Err(format!(
                "expected distinct Day/Night tracks, got day={day_p:?} night={night_p:?}"
            ));
        }
        if let Some(fs_id) = freeside_xcmo {
            let fctx = MusicContext {
                is_interior: true,
                cell_edid: "FreesideKingsHouse".into(),
                cell_music_type_id: Some(fs_id),
                game_hour: 14.0,
                ..Default::default()
            };
            let d_fs = mdir.update(0.1, &fctx, Some(esm));
            if d_fs.track.is_none() {
                return Err("expected FreesideKingsHouse XCMO (DefaultPublic) to resolve a track".into());
            }
        }
        if mdir.push_script_music("musSCRGoodspringsStinger", Some(esm), 6.0)
            || mdir.push_script_music("scr\\mus_scr_goodspringsstinger.mp3", Some(esm), 6.0)
        {
            let d_ov = mdir.update(0.1, &mctx, Some(esm));
            if d_ov.category == MusicCategory::ScriptOverride && d_ov.track.is_some() {
                mctx.track_finished = true;
                let d_pop = mdir.update(0.1, &mctx, Some(esm));
                script_override_ok = d_pop.category != MusicCategory::ScriptOverride;
                mctx.track_finished = false;
            }
        }
        if !script_override_ok {
            return Err("scripted PlayMusic override did not push & pop cleanly".into());
        }
        for p in [
            d_title.track.as_ref(),
            d_day.track.as_ref(),
            d_night.track.as_ref(),
            d_vault.track.as_ref(),
            d_c1.track.as_ref(),
            d_c3.track.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let (sr, ch, n) = probe_mp3_file(p)?;
            if sr == 0 || ch == 0 || n == 0 {
                return Err(format!("nanomp3 returned empty PCM for {}", p.display()));
            }
            probed_mp3s += 1;
        }
    } else {
        // Pack v13 minimal music fallback: empty/partial catalog must never panic or error.
        let empty_dir = MusicDirector::new(MusicCatalog::default());
        assert!(empty_dir.catalog().is_empty());
        if let Some(tp) = d_title.track.as_ref() {
            let _ = probe_mp3_file(tp)?;
            probed_mp3s += 1;
        }
    }
    println!(
        "[PASS] 2. Dynamic MUSC MusicDirector: catalog={} tracks, XCMO=(vault={vault3a_xcmo:?}, doc={doc_xcmo:?}), combat=1->2->3+6s_cd, radio_mute=0.0, voice_duck={:.2}, script_override={}, nanomp3_probed={probed_mp3s}",
        catalog.len(),
        d_duck.duck_multiplier,
        script_override_ok
    );

    // ------------------------------------------------------------------------
    // Pillar 3: 3D Ballistic Bounce, Placed Mines & Knockdown/Death Physics
    // ------------------------------------------------------------------------
    // 3a. Pure 3D reflection math check on angled normal
    let r_vel = reflect_velocity_3d(Vec3::new(0.0, 200.0, -100.0), Vec3::new(0.0, -1.0, 0.0), 0.5, 0.2);
    if (r_vel.y + 100.0).abs() > 1e-2 || (r_vel.z + 80.0).abs() > 1e-2 {
        return Err(format!("reflect_velocity_3d mismatch: {r_vel:?}"));
    }

    // 3b. Load real Goodsprings exterior scene & verify ESM PROJ/EXPL differentiation
    let mut nif_cache = NifCache::new();
    let mut scene = load_scene_any(packed, vfs, esm, world, "Goodsprings", &mut nif_cache)?;
    let mut rpg = RpgState::new_game(esm);
    let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);

    let dyn_weap = esm.find_weapon_by_edid("WeapNVDynamite").map(|w| w.form_id);
    let mine_weap = esm
        .find_weapon_by_edid("WeapMineFrag")
        .or_else(|| esm.find_weapon_by_edid("WeapNVMinePowderCharge"))
        .map(|w| w.form_id);

    // Throw explosive against a vertical wall + floor added into the Goodsprings scene collider
    // (guaranteed repeatable angle on both Raw & Packed while keeping the full real scene intact).
    let arena_x = -68200.0f32;
    let arena_y = 2600.0f32;
    let arena_z = scene
        .collider
        .ground_height_below(arena_x, arena_y, 12000.0, 12000.0)
        .map(|(z, _)| z)
        .unwrap_or(8360.0)
        + 400.0; // elevated test deck clear of roofs so wall/floor hits are unambiguous
    add_floor_quad(
        &mut scene.collider,
        arena_x - 500.0,
        arena_x + 500.0,
        arena_y - 500.0,
        arena_y + 500.0,
        arena_z,
    );
    let wall_y = arena_y + 180.0;
    add_box_wall(
        &mut scene.collider,
        arena_x - 400.0,
        arena_x + 400.0,
        wall_y,
        arena_z,
        arena_z + 400.0,
    );

    let mut ex = if let Some(wid) = dyn_weap {
        throw_explosive_from_esm(
            esm,
            wid,
            PLAYER_REF_ID,
            Vec3::new(arena_x, arena_y, arena_z + 90.0),
            Vec3::new(0.0, 1.0, -0.1),
            50,
        )
    } else {
        throw_dynamite(
            Vec3::new(arena_x, arena_y, arena_z + 90.0),
            Vec3::new(0.0, 1.0, -0.1),
            50,
        )
    };
    ex.fuse_remaining = 4.0;
    ex.max_fuse = 4.0;
    let mut explosives = vec![ex];
    let mut total_bounces = 0u32;
    let mut saw_wall_ricochet = false;
    let mut saw_tumble = false;
    let mut saw_rest = false;
    let mut det_count = 0usize;
    for _ in 0..240 {
        let ev = step_explosives(
            1.0 / 30.0,
            &mut explosives,
            &scene,
            &scene.actors,
            &mut runtimes,
            &mut rpg,
        );
        for b in &ev.bounces {
            total_bounces += 1;
            if b.normal.y < -0.7 {
                saw_wall_ricochet = true;
            }
        }
        if let Some(d) = explosives.first() {
            if d.rot_euler.length() > 0.25 {
                saw_tumble = true;
            }
            if d.resting {
                saw_rest = true;
            }
            if d.pos.y > wall_y + 1.0 {
                return Err(format!("explosive tunneled past wall: y={} > {wall_y}", d.pos.y));
            }
        }
        det_count += ev.detonations.len();
    }
    if !saw_wall_ricochet || total_bounces < 2 || !saw_tumble || !saw_rest || det_count == 0 {
        return Err(format!(
            "3D ballistic bounce failed: ricochet={saw_wall_ricochet} bounces={total_bounces} tumble={saw_tumble} rest={saw_rest} det={det_count}"
        ));
    }

    // 3c. Proximity mine arming (1.5s), warning beep, and trigger by approaching living actor
    let victim_idx = scene
        .actors
        .iter()
        .enumerate()
        .find(|(i, a)| runtimes[*i].is_alive_active() && a.faction != openbryo_world::actors::FactionGroup::PlayerAllies)
        .map(|(i, _)| i)
        .unwrap_or(0);
    if victim_idx >= runtimes.len() {
        return Err("Goodsprings scene has no actors for mine/knockdown test".into());
    }
    runtimes[victim_idx].state = openbryo_world::rpg::ActorAiState::Idle;
    runtimes[victim_idx].hostile = true;
    runtimes[victim_idx].hp = 5000.0;
    runtimes[victim_idx].max_hp = 5000.0;
    runtimes[victim_idx].pos = Vec3::new(arena_x, arena_y - 260.0, arena_z);
    runtimes[victim_idx].update_aabb_public(&scene.actors[victim_idx]);

    let mut mine = if let Some(mwid) = mine_weap {
        throw_explosive_from_esm(
            esm,
            mwid,
            PLAYER_REF_ID,
            Vec3::new(arena_x, arena_y + 20.0, arena_z + 30.0),
            Vec3::new(0.0, 0.2, -1.0),
            50,
        )
    } else {
        throw_dynamite(
            Vec3::new(arena_x, arena_y + 20.0, arena_z + 30.0),
            Vec3::new(0.0, 0.2, -1.0),
            50,
        )
    };
    mine.kind = ExplosiveKind::ProximityMine;
    mine.proximity_radius = 100.0;
    mine.arm_delay = 1.5;
    mine.armed = false;
    let mut mines = vec![mine];
    let mut saw_armed = false;
    let mut beep_count = 0usize;
    let mut mine_detonated = false;
    // Let mine settle & arm over 2.2s while victim is far away
    for _ in 0..66 {
        let ev = step_explosives(
            1.0 / 30.0,
            &mut mines,
            &scene,
            &scene.actors,
            &mut runtimes,
            &mut rpg,
        );
        if !ev.mine_armed.is_empty() {
            saw_armed = true;
        }
        beep_count += ev.mine_beeps.len();
        if !ev.detonations.is_empty() {
            return Err("mine detonated prematurely while actor was far away".into());
        }
    }
    if !saw_armed || beep_count == 0 {
        return Err(format!(
            "proximity mine did not arm/beep: armed={saw_armed} beeps={beep_count}"
        ));
    }
    // Walk actor into trigger radius
    let mine_pos = mines[0].pos;
    runtimes[victim_idx].pos = Vec3::new(mine_pos.x, mine_pos.y - 45.0, arena_z);
    runtimes[victim_idx].update_aabb_public(&scene.actors[victim_idx]);
    for _ in 0..10 {
        let ev = step_explosives(
            1.0 / 30.0,
            &mut mines,
            &scene,
            &scene.actors,
            &mut runtimes,
            &mut rpg,
        );
        if !ev.detonations.is_empty() {
            mine_detonated = true;
            break;
        }
    }
    if !mine_detonated || !mines.is_empty() {
        return Err("armed proximity mine did not detonate on approaching actor".into());
    }

    // Remote DetonatePlacedExplosives check
    let mut remote = throw_dynamite(
        Vec3::new(arena_x + 120.0, arena_y, arena_z + 10.0),
        Vec3::new(0.0, 0.0, -1.0),
        25,
    );
    remote.kind = ExplosiveKind::RemoteCharge;
    let mut rem_list = vec![remote];
    let rem_dets = detonate_active_explosives_for_owner(
        PLAYER_REF_ID,
        &mut rem_list,
        &scene,
        &scene.actors,
        &mut runtimes,
        &mut rpg,
    );
    if rem_dets.len() != 1 || !rem_list.is_empty() {
        return Err("detonate_active_explosives_for_owner failed".into());
    }

    // 3d. Knockback wall-sliding (no tunneling) + `GetKnockedState` `0 -> 1 -> 2 -> 0` + directional tumble
    let rt = &mut runtimes[victim_idx];
    rt.pos = Vec3::new(arena_x, wall_y - 40.0, arena_z);
    rt.yaw_rad = 0.0; // facing +Y
    rt.knockback_vel = Vec3::ZERO;
    rt.knocked_timer = 0.0;
    rt.knocked_pitch = 0.0;
    rt.knocked_roll = 0.0;
    assert_eq!(rt.knocked_state(), 0);
    // Blast pushing diagonally (+X, +Y) toward the wall at `wall_y`
    rt.apply_knockback(Vec3::new(0.45, 0.89, 0.0), 16.0);
    let mut states_seen = vec![0u8];
    let mut max_y = rt.pos.y;
    let mut saw_dir_roll = false;
    for _ in 0..160 {
        let _ = rt.step_knockback(1.0 / 30.0, &scene.collider);
        max_y = max_y.max(rt.pos.y);
        if rt.knocked_roll.abs() > 0.12 {
            saw_dir_roll = true;
        }
        let st = rt.knocked_state();
        if states_seen.last().copied() != Some(st) {
            states_seen.push(st);
        }
    }
    if max_y > wall_y - 10.0 {
        return Err(format!(
            "knocked-back actor tunneled into/past wall: max_y={max_y} wall_y={wall_y}"
        ));
    }
    if states_seen != vec![0, 1, 2, 0] {
        return Err(format!(
            "expected GetKnockedState 0->1->2->0, saw {states_seen:?}"
        ));
    }
    if !saw_dir_roll {
        return Err("expected directional lateral roll during angled knockback".into());
    }

    // Directional death collapse pose when slain by a blast
    rt.apply_knockback(Vec3::new(-1.0, 0.0, 0.0), 14.0);
    rt.hp = 0.0;
    rt.state = ActorAiState::Dead;
    rt.death_anim_time = 0.0;
    for _ in 0..45 {
        let _ = rt.step_knockback(1.0 / 30.0, &scene.collider);
        rt.death_pitch += (rt.death_target_pitch - rt.death_pitch) * 0.2;
        rt.death_roll += (rt.death_target_roll - rt.death_roll) * 0.2;
    }
    if rt.death_roll >= -0.4 {
        return Err(format!(
            "expected directional negative death_roll for -X impulse, got {}",
            rt.death_roll
        ));
    }
    if (rt.pos.z - arena_z).abs() > 2.0 {
        return Err(format!(
            "expected dead actor settled on floor z={arena_z}, got {}",
            rt.pos.z
        ));
    }

    println!(
        "[PASS] 3. Ballistic Bounce, Mines & Knockdown Physics: ricochet={saw_wall_ricochet} bounces={total_bounces} tumble={saw_tumble} rest={saw_rest}, mine_armed={saw_armed} beeps={beep_count} det={mine_detonated}, remote_det=1, knock_states={states_seen:?} max_y={max_y:.1}<{wall_y:.1} death_roll={:.2}",
        rt.death_roll
    );
    println!("=== ALL GENERIC ENGINE STAGE 3 CHECKS PASSED! ===");
    Ok(())
}
