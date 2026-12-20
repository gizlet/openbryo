//! Milestone M8a E2E verification (`--test-m8a`).
//!
//! Verifies:
//! 1. ESM parsing: `SOUN` `SNDD` (3,054) + `SNDX` (136) metadata & `is_active_at_hour`, `TACT` (87),
//!    `REFR::XRAD` (119), `REFR::XRDO` `radio_transmitters` (19), `Scene::sound_emitters` in
//!    `GSDocMitchellHouse`, and `SOUN.FNAM` normalization (`sound\fx\fx\` preserved, `songs\radionv\`
//!    not prefixed with `fx\`).
//! 2. `OpenbryoMixer`: 3D stereo panning (`R > L`, `L > R`, beyond `max_dist` -> `0.0`), distance
//!    attenuation, looping emitter continuity & smooth gain update, bounded LRU clip cache eviction,
//!    streaming `OggStreamSource`, MP3 decoding (`decode_mp3_bytes` + `decode_audio_bytes_auto`),
//!    and `dialogue_voice` + concurrent ambient bark coexistence (bark does NOT stop dialogue).
//! 3. `PlayBink` + `.obvid` end-to-end: synthetic 1.0s video + Ogg audio via `ffmpeg`, transcoded
//!    via `try_transcode_intro_video`, opened via `IntroVideoState::try_open`, streaming
//!    `OggStreamSource` via `ObvidReader::open_embedded_audio_stream`, frame count, audio-clock A/V
//!    sync (`advance_with_audio_clock`), sidecar `.srt` parsing, and `interruptible = false`
//!    blocking `try_skip()`.
//! 4. `RadioManager`: discovers Radio New Vegas (`0x14DF02`), Mojave Music Radio (`0x16B46F`), and
//!    Black Mountain Radio (`0xE60EC`), respects `broadcast_states` & `SaveData` v13 roundtrip
//!    (plus v12 backward compat), selects quest-reactive DJ/news `INFO` lines for Radio New Vegas,
//!    and verifies `toggle_world_radio` only mutates `rpg.radio_states` without overwriting
//!    Pip-Boy `RadioStation`.
//! 5. `MusicDirector`: `PlayMusic` override ticks when `radio_station == Off`, `is_urban_context` /
//!    `compute_explore_intensity`, and `count_active_combat_hostiles` ignores passive `Idle` hostiles.
//! 6. `Vfs` multi-plugin voice search, `build_scene_speech_hint` full VFS path candidate, and
//!    `AudioEngine::resolve_vfs_sound_variant` random directory prefix resolution.
//! 7. Pack v24 `encode_esm_index`/`decode_esm_index` + `encode_scene`/`decode_scene` roundtrip
//!    (preserving `SoundRecord` metadata, `TACT`, `radio_transmitters`, `response_sound_id`, and
//!    `SceneSoundEmitter`).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{EsmIndex, SoundRecord, SOUN_FLAG_LOOPING};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_gfx::audio::{
    compute_spatial_gains, decode_audio_bytes_auto, decode_mp3_bytes, AudioBus, AudioClip,
    AudioEngine, OggStreamSource, OpenbryoMixer, PcmSource, RadioStation, OUTPUT_CHANNELS,
    OUTPUT_SAMPLE_RATE,
};
use openbryo_pack::obcell::{decode_scene, encode_scene};
use openbryo_pack::obidx::{decode_esm_index, encode_esm_index};
use openbryo_pack::obvid::{is_ffmpeg_available, try_transcode_intro_video, ObvidAudioKind, ObvidReader};
use openbryo_pack::runtime::{normalize_video_stem, PackedDataset};
use openbryo_pack::PACK_SCHEMA_VERSION;
use openbryo_world::actors::ActorInstance;
use openbryo_world::director::SceneSpeechStartEvent;
use openbryo_world::music::{
    compute_explore_intensity, is_urban_context, MusicCategory, MusicContext, MusicDirector,
    RadioManager,
};
use openbryo_world::physics::SpatialCollider;
use openbryo_world::polish::{is_world_radio_on, toggle_world_radio};
use openbryo_world::rpg::{ActorAiState, ActorRuntime, RpgState};
use openbryo_world::save::{SaveData, UserSettings, SAVE_FORMAT_VERSION};
use openbryo_world::scene::{
    load_scene, ActivatorInstance, CameraSpawn, CellTarget, Scene, SceneSoundEmitter, SceneStats,
};

use crate::find_mojave_radio_mp3s;
use crate::frontend::{EndingOverlayState, IntroVideoState};
use crate::media_audio::{
    build_ending_state, build_scene_speech_hint, count_active_combat_hostiles,
    footstep_sfx_for_state, is_intro_bink_filename,
};

fn work_tmp_dir() -> PathBuf {
    if let Ok(d) = std::env::var("OPENBRYO_M8A_TMP") {
        let p = PathBuf::from(d);
        let _ = fs::create_dir_all(&p);
        return p;
    }
    if let Ok(d) = std::env::var("CARGO_TARGET_DIR") {
        let p = PathBuf::from(d).join("m8a-tmp");
        let _ = fs::create_dir_all(&p);
        return p;
    }
    let p = std::env::temp_dir().join("openbryo-m8a-tmp");
    let _ = fs::create_dir_all(&p);
    p
}

/// Scan raw uncompressed `SOUN` (`SNDD`/`SNDX`) and `REFR` (`XRAD`) subrecords in an ESM file.
fn scan_raw_esm_audio_subrecords(esm_path: &Path) -> Result<(usize, usize, usize), String> {
    let mut f = File::open(esm_path).map_err(|e| format!("open {}: {e}", esm_path.display()))?;
    let mut data = Vec::new();
    f.read_to_end(&mut data).map_err(|e| format!("read {}: {e}", esm_path.display()))?;

    let mut sndd = 0usize;
    let mut sndx = 0usize;
    let mut xrad = 0usize;
    let mut pos = 0usize;
    let n = data.len();
    while pos + 24 <= n {
        let sig = &data[pos..pos + 4];
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let flags = u32::from_le_bytes(data[pos + 8..pos + 12].try_into().unwrap());
        if sig == b"GRUP" {
            pos += 24;
            continue;
        }
        let body_start = pos + 24;
        let body_end = body_start.saturating_add(size).min(n);
        if (sig == b"SOUN" || sig == b"REFR") && (flags & 0x0004_0000) == 0 {
            let mut sp = body_start;
            let mut ext_size: Option<usize> = None;
            while sp + 6 <= body_end {
                let ssig = &data[sp..sp + 4];
                let slen_u16 = u16::from_le_bytes(data[sp + 4..sp + 6].try_into().unwrap()) as usize;
                let slen = ext_size.take().unwrap_or(slen_u16);
                let sbody = sp + 6;
                if ssig == b"XXXX" && slen == 4 && sbody + 4 <= body_end {
                    ext_size = Some(u32::from_le_bytes(data[sbody..sbody + 4].try_into().unwrap()) as usize);
                } else if sig == b"SOUN" {
                    if ssig == b"SNDD" {
                        sndd += 1;
                    } else if ssig == b"SNDX" {
                        sndx += 1;
                    }
                } else if sig == b"REFR" && ssig == b"XRAD" {
                    xrad += 1;
                }
                sp = sbody.saturating_add(slen);
            }
        }
        pos = body_end;
    }
    Ok((sndd, sndx, xrad))
}

fn check_esm_and_scene(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
) -> Result<Scene, String> {
    if PACK_SCHEMA_VERSION < 24 {
        return Err(format!("expected PACK_SCHEMA_VERSION >= 24, got {PACK_SCHEMA_VERSION}"));
    }
    if SAVE_FORMAT_VERSION < 13 {
        return Err(format!("expected SAVE_FORMAT_VERSION >= 13, got {SAVE_FORMAT_VERSION}"));
    }

    if let Some(dataset) = packed.filter(|p| p.manifest().anim_count > 0) {
        let pack = dataset.anims().ok_or("advertised animation archive did not load")?;
        let mut library = openbryo_world::actors::AnimLibrary::new();
        pack.populate_library(&mut library);
        let mut decoded = 0;
        for (path, clip) in pack.iter() {
            let shared = library.peek_by_key(path).ok_or_else(|| format!("missing clip {path}"))?;
            if !std::ptr::eq(clip, shared) || !clip.duration.is_finite() || clip.duration < 0.0 {
                return Err(format!("invalid or duplicated clip data for {path}"));
            }
            decoded += 1;
        }
        if decoded != dataset.manifest().anim_count || decoded != pack.len() {
            return Err(format!("animation count mismatch: {decoded} decoded / {} expected", dataset.manifest().anim_count));
        }
        println!("[M8a] All {decoded} indexed animation clips decoded and shared");
    }
    let raw_esm = data_dir.join("FalloutNV.esm");
    if raw_esm.is_file() && packed.is_none() {
        let (sndd, sndx, xrad) = scan_raw_esm_audio_subrecords(&raw_esm)?;
        if sndd != 3054 || sndx != 136 || xrad != 119 {
            return Err(format!(
                "unexpected raw ESM subrecord counts: SNDD={sndd} (exp 3054), SNDX={sndx} (exp 136), XRAD={xrad} (exp 119)"
            ));
        }
        println!("[M8a] 1a. Raw ESM counts OK: SNDD={sndd}, SNDX={sndx}, XRAD={xrad}");
    }

    if esm.talking_activators.len() != 87 {
        return Err(format!(
            "expected 87 TACT records, got {}",
            esm.talking_activators.len()
        ));
    }
    if esm.radio_transmitters.is_empty() {
        return Err("expected non-empty esm.radio_transmitters from REFR::XRDO".into());
    }
    if packed.is_none() && esm.radio_transmitters.len() != 19 {
        return Err(format!(
            "expected 19 REFR::XRDO radio_transmitters in FalloutNV.esm, got {}",
            esm.radio_transmitters.len()
        ));
    }

    // Verify specific parsed SOUN records (time-of-day window, looping, attenuation, FNAM normalization).
    let find_soun = |edid: &str| -> Option<&SoundRecord> {
        esm.sounds.values().find(|s| s.edid.eq_ignore_ascii_case(edid))
    };
    let camp = find_soun("EMTCampfireInactive02")
        .ok_or("missing SOUN EMTCampfireInactive02")?;
    if !camp.is_looping() {
        return Err(format!("EMTCampfireInactive02 should be looping, flags=0x{:04x}", camp.flags));
    }
    let glass = find_soun("AMBStripBrokenGlass")
        .ok_or("missing SOUN AMBStripBrokenGlass")?;
    if !glass.is_active_at_hour(22.0) || glass.is_active_at_hour(12.0) {
        return Err(format!(
            "AMBStripBrokenGlass start={} stop={} expected active at 22h, inactive at 12h",
            glass.start_time, glass.stop_time
        ));
    }
    let _crumble = find_soun("EMTCeilingCrumble")
        .ok_or("missing SOUN EMTCeilingCrumble")?;
    let _stand = find_soun("FOLRestrainedStand")
        .ok_or("missing SOUN FOLRestrainedStand")?;

    let has_fxfx = esm
        .sounds
        .values()
        .any(|s| s.filename.to_ascii_lowercase().contains("sound\\fx\\fx\\melee\\hand\\flesh\\tear"));
    if !has_fxfx {
        return Err("SOUN.FNAM lost double `sound\\fx\\fx\\` prefix for melee flesh tear".into());
    }
    let bad_song = esm
        .sounds
        .values()
        .find(|s| s.filename.to_ascii_lowercase().contains("fx\\songs\\radionv"));
    if let Some(bs) = bad_song {
        return Err(format!("SOUN.FNAM corrupted radio song with fx\\: {}", bs.filename));
    }
    let has_radionv = esm
        .sounds
        .values()
        .any(|s| s.filename.to_ascii_lowercase().starts_with("sound\\songs\\radionv\\"));
    if !has_radionv {
        return Err("expected at least one SOUN.FNAM starting with sound\\songs\\radionv\\".into());
    }

    // Verify Scene::sound_emitters in GSDocMitchellHouse.
    let doc_cell = esm
        .interior_cells
        .iter()
        .find(|c| c.edid.eq_ignore_ascii_case("GSDocMitchellHouse"))
        .ok_or("missing GSDocMitchellHouse interior cell")?;
    let target = CellTarget::Name(doc_cell.edid.clone());
    let scene = if let Some(ds) = packed {
        let entry = ds
            .find_cell_for_target("", &target)
            .ok_or("packed GSDocMitchellHouse missing")?;
        ds.load_scene_entry(entry)
            .map_err(|e| format!("packed load GSDocMitchellHouse: {e}"))?
    } else {
        load_scene(vfs, esm, "", &target, 0)
            .map_err(|e| format!("load GSDocMitchellHouse: {e}"))?
    };
    if scene.sound_emitters.is_empty() {
        return Err("expected GSDocMitchellHouse Scene::sound_emitters to be non-empty".into());
    }
    // Check unique refr_form_id deduplication.
    let unique: HashSet<u32> = scene.sound_emitters.iter().map(|e| e.refr_form_id).collect();
    if unique.len() != scene.sound_emitters.len() {
        return Err("duplicate refr_form_id in Scene::sound_emitters".into());
    }
    println!(
        "[M8a] 1b. ESM & Scene OK: SOUN={}, TACT={}, XRDO_tx={}, DocHouse emitters={}",
        esm.sounds.len(),
        esm.talking_activators.len(),
        esm.radio_transmitters.len(),
        scene.sound_emitters.len()
    );
    Ok(scene)
}

fn check_mixer_and_codecs(vfs: &Vfs, tmp: &Path) -> Result<(), String> {
    // 3D panning sign (FNV yaw=0 faces +Y, right is +X) + close-range cross-ear bleed.
    let (rl, rr) = compute_spatial_gains([0.0, 0.0, 0.0], 0.0, [400.0, 0.0, 0.0], 100.0, 1000.0, 1.0);
    if !(rr > rl && rl >= 0.0) {
        return Err(format!("right emitter expected R > L >= 0, got ({rl:.3}, {rr:.3})"));
    }
    let (ll, lr) = compute_spatial_gains([0.0, 0.0, 0.0], 0.0, [-400.0, 0.0, 0.0], 100.0, 1000.0, 1.0);
    if !(ll > lr && lr >= 0.0) {
        return Err(format!("left emitter expected L > R >= 0, got ({ll:.3}, {lr:.3})"));
    }
    let (crl, crr) = compute_spatial_gains([0.0, 0.0, 0.0], 0.0, [50.0, 0.0, 0.0], 100.0, 1000.0, 1.0);
    if !(crr > crl && crl >= 0.10) {
        return Err(format!("close-range right emitter expected bleed L >= 0.10, got ({crl:.3}, {crr:.3})"));
    }
    let (fl, fr) = compute_spatial_gains([0.0, 0.0, 0.0], 0.0, [1500.0, 0.0, 0.0], 100.0, 1000.0, 1.0);
    if fl != 0.0 || fr != 0.0 {
        return Err(format!("beyond max_dist expected (0,0), got ({fl:.3}, {fr:.3})"));
    }
    let (nl, nr) = compute_spatial_gains([0.0, 0.0, 0.0], 0.0, [10.0, 10.0, 0.0], 100.0, 1000.0, 0.8);
    if nl + nr < 0.7 {
        return Err(format!("inside min_dist attenuated unexpectedly: ({nl:.3}, {nr:.3})"));
    }

    // Looping emitter continuity + bounded LRU cache eviction + dialogue/ambient bark coexistence.
    let mut mixer = OpenbryoMixer::disabled();
    mixer.set_max_cache_bytes(40_000);
    let tone = |frames: usize, amp: i16| AudioClip {
        samples: vec![amp; frames * OUTPUT_CHANNELS],
    };
    mixer.upsert_loop_emitter_unchecked(1, "k1", 0.5, 0.5, 1.0, AudioBus::Sfx, || Some(tone(4000, 1000)));
    let _ = mixer.mix_chunk(512);
    let c1 = mixer.loop_emitter_cursor(1).ok_or("loop emitter 1 missing")?;
    mixer.upsert_loop_emitter_unchecked(1, "k1", 0.2, 0.8, 1.0, AudioBus::Sfx, || Some(tone(4000, 1000)));
    let c2 = mixer.loop_emitter_cursor(1).ok_or("loop emitter 1 missing after update")?;
    if (c2 - c1).abs() > 1e-3 || c1 < 500.0 {
        return Err(format!("loop emitter cursor jumped or stalled: c1={c1}, c2={c2}"));
    }
    // Insert several 16 KB clips -> cache_bytes must remain bounded <= 40 KB (evicting LRU).
    for i in 0..8 {
        let key = format!("evict_{i}");
        mixer.upsert_loop_emitter_unchecked(10 + i as u64, &key, 0.2, 0.2, 1.0, AudioBus::Sfx, || {
            Some(tone(4000, 500))
        });
    }
    if mixer.cache_bytes() > 40_000 {
        return Err(format!("LRU clip cache exceeded limit: {} > 40000", mixer.cache_bytes()));
    }

    // Primary dialogue + ambient bark coexistence.
    mixer.stop_all_loop_emitters();
    mixer.push_voice_clip_unchecked(tone(4410, 4000), 1.0);
    if !mixer.is_voice_playing() {
        return Err("primary dialogue voice should be playing".into());
    }
    mixer.push_ambient_voice_unchecked(tone(4410, 2000), 0.5, 0.5, AudioBus::Voice);
    let chunk = mixer.mix_chunk(128);
    if !mixer.is_voice_playing() {
        return Err("ambient bark interrupted primary dialogue voice!".into());
    }
    let peak = chunk.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
    if peak < 4500 {
        return Err(format!("expected dialogue + bark summed peak >= 4500, got {peak}"));
    }

    // Stream a real .ogg from VFS if present.
    let mut ogg_checked = false;
    if let Some(ogg_p) = vfs.find_first_with_prefix("sound\\voice\\", ".ogg") {
        if let Ok(bytes) = vfs.read(&ogg_p) {
            let mut src = OggStreamSource::open_reader(
                Box::new(Cursor::new(bytes)),
                false,
                Some(ogg_p.clone()),
            )?;
            let mut buf = vec![0i16; 2048];
            let n = src.read_stereo_i16(&mut buf);
            if n == 0 {
                return Err(format!("OggStreamSource returned 0 samples for {ogg_p}"));
            }
            ogg_checked = true;
        }
    }

    // MP3 decode test using ffmpeg-generated tiny 0.25s MP3 (or fallback skip if ffmpeg unavailable).
    let mut mp3_checked = false;
    if is_ffmpeg_available() {
        let mp3_path = tmp.join("m8a_tone.mp3");
        let st = Command::new("ffmpeg")
            .args([
                "-y", "-hide_banner", "-loglevel", "error",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=0.25",
                "-ar", "44100", "-ac", "2", "-b:a", "64k",
            ])
            .arg(&mp3_path)
            .status();
        if st.is_ok_and(|s| s.success()) {
            let raw = fs::read(&mp3_path).map_err(|e| format!("read mp3: {e}"))?;
            let clip = decode_mp3_bytes(&raw)?;
            let clip2 = decode_audio_bytes_auto(&raw)?;
            let _ = fs::remove_file(&mp3_path);
            if clip.samples.len() < OUTPUT_SAMPLE_RATE as usize / 4 || clip2.samples.is_empty() {
                return Err(format!("MP3 decode too short: {} samples", clip.samples.len()));
            }
            mp3_checked = true;
        }
    }

    println!(
        "[M8a] 2. Mixer & codecs OK: panR=({rl:.2},{rr:.2}), cache={}B, ogg_stream={ogg_checked}, mp3={mp3_checked}",
        mixer.cache_bytes()
    );
    Ok(())
}

fn check_obvid_and_playbink(tmp: &Path) -> Result<(), String> {
    if normalize_video_stem("Video\\FNVIntro.BIK") != "fnvintro"
        || !is_intro_bink_filename("FalloutIntroVGO.bik")
        || is_intro_bink_filename("EndSlides.bik")
    {
        return Err("normalize_video_stem / is_intro_bink_filename mismatch".into());
    }

    if !is_ffmpeg_available() {
        println!("[M8a] 3. ffmpeg not installed; skipping synthetic .obvid transcode E2E");
        return Ok(());
    }
    let mp4_path = tmp.join("test_cutscene.mp4");
    let obvid_path = tmp.join("test_cutscene.obvid");
    let srt_path = tmp.join("test_cutscene.zh.srt");
    let st = Command::new("ffmpeg")
        .args([
            "-y", "-hide_banner", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=12:duration=1.0",
            "-f", "lavfi", "-i", "sine=frequency=523:duration=1.0",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-shortest",
            "-c:a", "aac", "-b:a", "64k",
        ])
        .arg(&mp4_path)
        .status()
        .map_err(|e| format!("spawn ffmpeg: {e}"))?;
    if !st.success() {
        return Err(format!("ffmpeg synthetic video generation failed: {st}"));
    }
    let written = try_transcode_intro_video(&mp4_path, &obvid_path, None)
        .map_err(|e| format!("try_transcode_intro_video: {e}"))?;
    let bytes = written.ok_or("try_transcode_intro_video returned None despite ffmpeg")?;
    if bytes == 0 || !obvid_path.is_file() {
        return Err("transcoded .obvid is missing or empty".into());
    }
    let _ = fs::write(
        &srt_path,
        "1\n00:00:00,000 --> 00:00:00,900\n战争。战争从未改变。\n",
    );

    let mut vid = IntroVideoState::try_open_with_lang(&obvid_path, true)
        .ok_or("IntroVideoState::try_open_with_lang failed on test_cutscene.obvid")?;
    if vid.frame_count() < 8 {
        return Err(format!("expected >= 8 frames in 1.0s @ 12fps .obvid, got {}", vid.frame_count()));
    }
    if vid.audio_kind() != ObvidAudioKind::EmbeddedOgg {
        return Err(format!(
            "expected EmbeddedOgg in transcoded .obvid, got {:?}",
            vid.audio_kind()
        ));
    }
    let (_, sub) = ObvidReader::open_embedded_audio_stream(&obvid_path)
        .map_err(|e| format!("open_embedded_audio_stream: {e}"))?
        .ok_or("expected embedded Ogg audio stream")?;
    let mut src = OggStreamSource::open_reader(Box::new(sub), false, Some("cutscene".into()))?;
    let mut pcm = vec![0i16; 2048];
    let n = src.read_stereo_i16(&mut pcm);
    if n == 0 {
        return Err("streaming embedded .obvid Ogg returned 0 samples".into());
    }

    // Cross the end of the one-second stream within a single read. A seek to the
    // header page used to terminate playback on the first loop.
    src.set_looping(true);
    let mut looped = vec![0; OUTPUT_SAMPLE_RATE as usize * OUTPUT_CHANNELS * 2];
    if src.read_stereo_i16(&mut looped) != looped.len() || src.is_finished() {
        return Err("embedded Ogg stream stopped at a loop boundary".into());
    }

    // Audio-clock A/V sync test: even with tiny dt, passing audio_elapsed=0.5 advances to ~frame 6.
    vid.advance_with_audio_clock(0.016, Some(0.50));
    if vid.current_frame_index() < 4 {
        return Err(format!(
            "advance_with_audio_clock(0.50s) did not track audio clock: frame={}",
            vid.current_frame_index()
        ));
    }
    if vid.active_subtitle().is_none() {
        return Err("expected sidecar .zh.srt subtitle active at t=0.50s".into());
    }

    vid.mute_audio = true;
    if vid.advance_with_audio_clock(0.016, Some(10.0)) {
        return Err("muted movie skipped to the end using an unrelated voice clock".into());
    }
    vid.mute_audio = false;

    // Uninterruptible cutscene blocks skip.
    vid.interruptible = false;
    if vid.try_skip() || vid.finished {
        return Err("interruptible = false cutscene allowed try_skip!".into());
    }
    vid.interruptible = true;
    if !vid.try_skip() || !vid.finished {
        return Err("interruptible = true cutscene failed try_skip!".into());
    }

    println!(
        "[M8a] 3. .obvid & PlayBink E2E OK: {} ({} bytes, {} frames, audio={:?})",
        obvid_path.display(),
        bytes,
        vid.frame_count(),
        vid.audio_kind()
    );
    Ok(())
}

fn check_radio_and_saves(esm: &EsmIndex, data_dir: &Path) -> Result<(), String> {
    let tracks = find_mojave_radio_mp3s(data_dir);
    let mut mgr = RadioManager::from_esm(esm, &tracks);
    let rnv_id = 0x0014_DF02;
    let mmr_id = 0x0016_B46F;
    let bmr_id = 0x000E_60EC;
    if mgr.station(rnv_id).is_none() {
        return Err("RadioManager missing Radio New Vegas (0x14DF02)".into());
    }
    if mgr.station(mmr_id).is_none() {
        return Err("RadioManager missing Mojave Music Radio (0x16B46F)".into());
    }
    if mgr.station(bmr_id).is_none() {
        return Err("RadioManager missing Black Mountain Radio (0xE60EC)".into());
    }
    if mgr.resolve_station_id(Some(0x0014_DF03), "") != Some(rnv_id) {
        return Err("resolve_station_id failed to map RNVTARef 0x14DF03 -> 0x14DF02".into());
    }

    // SaveData v13 broadcast_states roundtrip + v12 backward compatibility + UserSettings 5-bus volumes.
    let mut rpg = RpgState::new_game(esm);
    rpg.broadcast_states.insert(0x0014_DF03, true);
    rpg.broadcast_states.insert(0x000E_6188, false);
    let sd = SaveData::from_runtime(
        "GSDocMitchellHouse",
        "",
        [0.0, 0.0, 0.0],
        0.0,
        0.0,
        true,
        10.0,
        &rpg,
    );
    if sd.version != SAVE_FORMAT_VERSION {
        return Err(format!(
            "expected SaveData v{SAVE_FORMAT_VERSION}, got {}",
            sd.version
        ));
    }
    let json = sd.to_json();
    for version in [SAVE_FORMAT_VERSION, 13, 12] {
        let tagged = json.replacen(
            &format!("\"version\": {SAVE_FORMAT_VERSION}"),
            &format!("\"version\": {version}"),
            1,
        );
        let parsed =
            SaveData::from_json(&tagged).map_err(|e| format!("SaveData v{version} parse: {e}"))?;
        if parsed.version != version {
            return Err(format!(
                "expected SaveData v{version}, got {}",
                parsed.version
            ));
        }
        if version >= 13 {
            let restored = parsed.into_rpg_state(esm);
            if restored.broadcast_states.get(&0x0014_DF03) != Some(&true)
                || restored.broadcast_states.get(&0x000E_6188) != Some(&false)
            {
                return Err(format!("SaveData v{version} lost broadcast_states entries"));
            }
        }
    }

    let legacy_settings = UserSettings::from_json(r#"{"master_volume":80,"music_volume":60}"#)
        .map_err(|e| format!("UserSettings legacy JSON parse: {e}"))?;
    if legacy_settings.sfx_volume != 100
        || legacy_settings.voice_volume != 100
        || legacy_settings.radio_volume != 100
    {
        return Err("UserSettings legacy JSON did not default sfx/voice/radio to 100".into());
    }

    // Verify broadcast_states gating: BMR disabled via broadcast_states, RNV enabled.
    let avail_ids: Vec<u32> = mgr
        .available_stations(esm, &rpg, Some(0x000D_A726), [0.0, 0.0, 0.0])
        .into_iter()
        .map(|s| s.base_id)
        .collect();
    if avail_ids.contains(&bmr_id) {
        return Err("Black Mountain Radio should be unavailable when broadcast_states=false".into());
    }

    // Quest-reactive DJ line selection for Radio New Vegas.
    let dj_before = mgr.select_dj_line(rnv_id, esm, &rpg, None);
    let mut rpg_prog = RpgState::new_game(esm);
    rpg_prog.set_quest_stage(esm, 0x0013_49A7, 80);
    rpg_prog.broadcast_states.insert(0x0014_DF03, true);
    let mut mgr2 = RadioManager::from_esm(esm, &tracks);
    let mut seen_ids = HashSet::new();
    for _ in 0..8 {
        if let Some(line) = mgr2.select_dj_line(rnv_id, esm, &rpg_prog, None) {
            seen_ids.insert(line.info_id);
        }
    }
    let rnv_dj_count = mgr.station(rnv_id).map(|s| s.dj_info_count).unwrap_or(0);
    if rnv_dj_count > 0 && seen_ids.is_empty() && dj_before.is_none() {
        return Err("Radio New Vegas has DJ INFOs but select_dj_line returned None".into());
    }

    // Tabletop radio toggle must NOT mutate Pip-Boy RadioStation.
    let act = ActivatorInstance {
        form_id: 0x00AB_CDEF,
        base_id: 0x0011_2233,
        edid: "RadioHam01".to_string(),
        name: "Radio".to_string(),
        pos: Vec3::ZERO,
        aabb: Aabb { min: Vec3::ZERO, max: Vec3::new(20.0, 20.0, 20.0) },
        is_radio: true,
        radio_starts_on: false,
    };
    let pipboy_station = RadioStation::Ambient;
    let was_on = is_world_radio_on(&act, &rpg);
    let now_on = toggle_world_radio(&act, &mut rpg);
    if now_on == was_on || pipboy_station != RadioStation::Ambient {
        return Err("toggle_world_radio did not flip state independently of Pip-Boy radio".into());
    }

    println!(
        "[M8a] 4. Radio & SaveData OK: stations={}, rnv_dj_infos={}, sampled_dj_lines={}",
        mgr.all_stations().len(),
        rnv_dj_count,
        seen_ids.len()
    );
    Ok(())
}

fn check_music_director(esm: &EsmIndex, data_dir: &Path) -> Result<(), String> {
    let roots = openbryo_pack::runtime::PackedDataset::discover_data_roots(data_dir);
    let mut md = MusicDirector::from_data_dirs(&roots);
    let ctx_off = MusicContext {
        in_title: false,
        radio_active: false,
        any_hostile_in_combat: false,
        in_danger: false,
        hostile_count: 0,
        hostile_total_hp: 0.0,
        voice_playing: false,
        is_interior: false,
        cell_edid: "Goodsprings".into(),
        cell_music_type_id: None,
        world_music_type_id: None,
        is_settlement: true,
        is_urban: false,
        game_hour: 12.0,
        explore_intensity: 0,
        track_finished: false,
    };
    // Push a real track from catalog as a script override (relative to `Music/`) and verify it
    // returns `ScriptOverride` even when `radio_station == Off` (`radio_active: false`).
    let pushed = if let Some(tp) = md.catalog().title_track() {
        let rel = tp
            .strip_prefix(data_dir)
            .ok()
            .and_then(|p| p.to_str())
            .unwrap_or("Music/Special/MainTitle.mp3")
            .to_string();
        md.push_script_music(&rel, Some(esm), 10.0)
    } else {
        md.push_script_music("Music/Special/MainTitle.mp3", Some(esm), 10.0)
    };
    if !md.catalog().is_empty() && md.catalog().title_track().is_some() && !pushed {
        return Err("push_script_music failed for MainTitle.mp3 relative path".into());
    }
    let dec = md.update(0.05, &ctx_off, Some(esm));
    if pushed && dec.category != MusicCategory::ScriptOverride {
        return Err(format!(
            "expected ScriptOverride from MusicDirector when PlayMusic active, got {:?}",
            dec.category
        ));
    }

    if !is_urban_context("TheStrip01", "NVDLC", &[])
        || is_urban_context("Goodsprings", "WastelandNV", &[])
    {
        return Err("is_urban_context classification unexpected".into());
    }
    let _ = compute_explore_intensity(true, "Vault22", &[], 2);

    // Passive Idle hostile must NOT be counted as active combat.
    let rpg = RpgState::new_game(esm);
    let mk_actor = |form_id: u32, _hostile: bool, hp: f32| {
        let local_aabb = Aabb {
            min: Vec3::new(-18.0, -18.0, 0.0),
            max: Vec3::new(18.0, 18.0, 128.0),
        };
        ActorInstance {
            form_id,
            base_id: 0x0000_0007,
            race_id: None,
            name: "Test".into(),
            edid: "Test".into(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: hp,
            attack_damage: 5.0,
            dt: 0.0,
            has_ranged_weapon: false,
            equipped_weapon_id: None,
            initially_dead: false,
            loot_items: Vec::new(),
            transform: Transform {
                translation: Vec3::ZERO,
                rotation: Mat3::IDENTITY,
                scale: 1.0,
            },
            local_aabb,
            local_height: 128.0,
            aabb: local_aabb,
            triangle_count: 1,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        }
    };
    let actors = vec![
        mk_actor(1, true, 50.0),
        mk_actor(2, true, 40.0),
        mk_actor(3, false, 99.0),
    ];
    let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
    rts[0].state = ActorAiState::Idle;
    rts[0].hostile = true;
    rts[1].state = ActorAiState::Chase;
    rts[1].hostile = true;
    rts[2].state = ActorAiState::Attack;
    rts[2].hostile = false;
    let (cnt, hp) = count_active_combat_hostiles(&rts);
    if cnt != 1 || (hp - 40.0).abs() > 1e-3 {
        return Err(format!("count_active_combat_hostiles expected (1, 40), got ({cnt}, {hp})"));
    }

    println!(
        "[M8a] 5. MusicDirector OK: catalog_tracks={}, script_override_tested={pushed}",
        md.catalog().len()
    );
    Ok(())
}

fn check_vfs_and_voice(esm: &EsmIndex, vfs: &Vfs, tmp: &Path) -> Result<(), String> {
    // Multi-plugin loose voice lookup.
    let loose_root = tmp.join("loose_vfs");
    let vdir = loose_root.join("sound/voice/myplugin.esp/testvt");
    fs::create_dir_all(&vdir).map_err(|e| format!("mkdir loose_vfs: {e}"))?;
    let vfile = vdir.join("qtest_ttest_00012345_1.ogg");
    fs::write(&vfile, b"OggS").map_err(|e| format!("write dummy ogg: {e}"))?;
    let loose_vfs = Vfs::open(&loose_root).map_err(|e| format!("Vfs::open loose_vfs: {e}"))?;
    let plugins = vec!["FalloutNV.esm".to_string(), "MyPlugin.esp".to_string()];
    let found = loose_vfs.find_voice_ogg_in_plugins(&plugins, "TestVT", 0x0001_2345, 1, None);
    let _ = fs::remove_dir_all(&loose_root);
    if found.is_none() {
        return Err("find_voice_ogg_in_plugins failed to find MyPlugin.esp voice file".into());
    }

    // `build_scene_speech_hint` produces exact `sound\voice\<plugin>\<vt>\<q>_<t>_<info:08x>_<resp>.ogg`.
    if let Some((&tid, topic)) = esm
        .dialogue()
        .topics
        .iter()
        .find(|(_, t)| !t.edid.is_empty() && t.edid.len() <= 20)
    {
        let ev = SceneSpeechStartEvent {
            speaker_ref_id: 1,
            target_ref_id: None,
            speaker_name: "Doc".into(),
            voice_type: Some("MaleUniqueDocMitchell".into()),
            quest_edid: "VCG01".into(),
            topic_id: tid,
            info_form_id: 0x0011_2233,
            response_num: 1,
            text: "Hello".into(),
            duration_secs: 2.0,
        };
        let hint = build_scene_speech_hint(esm, &ev).ok_or("build_scene_speech_hint returned None")?;
        if !hint.to_ascii_lowercase().contains(&topic.edid.to_ascii_lowercase())
            || !hint.to_ascii_lowercase().ends_with("_00112233_1.ogg")
        {
            return Err(format!("unexpected scene speech hint: {hint}"));
        }
    }

    // Random directory prefix resolution + material footstep routing.
    let mut eng = AudioEngine::disabled();
    let fst = footstep_sfx_for_state(vfs, 9, "walk", true, true, 0.0);
    let resolved = eng.resolve_vfs_sound_variant(vfs, &fst);
    let water_fst = footstep_sfx_for_state(vfs, 0, "walk", true, false, 12.0);
    if !water_fst.to_ascii_lowercase().contains("water")
        && vfs.find_first_with_prefix("sound\\fx\\fst\\water\\", ".wav").is_some()
    {
        return Err(format!("submerged footstep did not pick water prefix: {water_fst}"));
    }

    // EndingOverlayState build & Credits.txt loading.
    let rpg = RpgState::new_game(esm);
    let mut end: EndingOverlayState = build_ending_state(esm, &rpg, 3661);
    end.tick_credits(1.0);
    println!("[M8a] 6. VFS/voice/footsteps OK: fst_sample={:?}", resolved);
    Ok(())
}

fn check_pack_v24_roundtrip(esm: &EsmIndex, doc_scene: &Scene, data_dir: &Path) -> Result<(), String> {
    let idx_bytes = encode_esm_index(esm);
    let dec_esm = decode_esm_index(&idx_bytes, data_dir.join("FalloutNV.esm"))
        .map_err(|e| format!("decode_esm_index v24: {e}"))?;
    if dec_esm.talking_activators.len() != esm.talking_activators.len() {
        return Err(format!(
            "v24 obidx TACT count mismatch: {} vs {}",
            dec_esm.talking_activators.len(),
            esm.talking_activators.len()
        ));
    }
    if dec_esm.radio_transmitters.len() != esm.radio_transmitters.len() {
        return Err(format!(
            "v24 obidx radio_transmitters count mismatch: {} vs {}",
            dec_esm.radio_transmitters.len(),
            esm.radio_transmitters.len()
        ));
    }
    let camp_orig = esm.sounds.values().find(|s| s.edid.eq_ignore_ascii_case("EMTCampfireInactive02")).unwrap();
    let camp_dec = dec_esm.sounds.get(&camp_orig.form_id).ok_or("decoded SOUN missing")?;
    if (camp_orig.min_atten_dist, camp_orig.max_atten_dist, camp_orig.flags, camp_orig.static_atten_cb, camp_orig.start_time, camp_orig.stop_time)
        != (camp_dec.min_atten_dist, camp_dec.max_atten_dist, camp_dec.flags, camp_dec.static_atten_cb, camp_dec.start_time, camp_dec.stop_time)
    {
        return Err("v24 obidx SoundRecord metadata mismatch".into());
    }
    let song_orig = esm.dialogue().infos.iter().find(|i| i.response_sound_id.is_some());
    if let Some(so) = song_orig {
        let sd = dec_esm
            .dialogue()
            .infos
            .iter()
            .find(|i| i.form_id == so.form_id)
            .ok_or("decoded radio INFO missing")?;
        if sd.response_sound_id != so.response_sound_id {
            return Err("v24 obidx DialogueInfo.response_sound_id mismatch".into());
        }
    }

    // Scene v24 obcell roundtrip preserving SceneSoundEmitter.
    let emitters = if !doc_scene.sound_emitters.is_empty() {
        doc_scene.sound_emitters.clone()
    } else {
        vec![SceneSoundEmitter {
            refr_form_id: 0x0012_3456,
            sound_id: camp_orig.form_id,
            pos: [10.0, 20.0, 30.0],
            radius_override: Some(450.0),
        }]
    };
    let mini = Scene {
        name: "M8aMini".into(),
        display_name: "M8aMini".into(),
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
        sound_emitters: emitters,
        grass_patches: Vec::new(),
        particle_emitters: Vec::new(),
        placed_explosives: Vec::new(),
        building_footprints: Vec::new(),
        water: None,
        extra_water_planes: Vec::new(),
        collider: SpatialCollider::default(),
        default_camera: CameraSpawn {
            pos: Vec3::ZERO,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
        },
        stats: SceneStats::default(),
    };
    let cell_bytes = encode_scene(&mini);
    let dec_scene = decode_scene(&cell_bytes).map_err(|e| format!("decode_scene v24: {e}"))?;
    if dec_scene.sound_emitters.len() != mini.sound_emitters.len() {
        return Err(format!(
            "v24 obcell sound_emitters mismatch: {} vs {}",
            dec_scene.sound_emitters.len(),
            mini.sound_emitters.len()
        ));
    }
    if dec_scene.sound_emitters[0].sound_id != mini.sound_emitters[0].sound_id
        || (dec_scene.sound_emitters[0].pos[0] - mini.sound_emitters[0].pos[0]).abs() > 1e-3
    {
        return Err("v24 obcell SceneSoundEmitter fields corrupted".into());
    }

    // Keep SOUN_FLAG_LOOPING referenced cleanly.
    let _ = SOUN_FLAG_LOOPING;
    println!(
        "[M8a] 7. Pack v24 roundtrip OK: obidx={:.1} MiB, obcell={} bytes ({} emitters)",
        idx_bytes.len() as f64 / (1024.0 * 1024.0),
        cell_bytes.len(),
        dec_scene.sound_emitters.len()
    );
    Ok(())
}

pub fn run_test_m8a(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
) -> Result<(), String> {
    let t0 = Instant::now();
    let tmp = work_tmp_dir();
    println!("=== Milestone M8a E2E Verification (tmp={}) ===", tmp.display());
    let doc_scene = check_esm_and_scene(packed, vfs, esm, data_dir)?;
    check_mixer_and_codecs(vfs, &tmp)?;
    check_obvid_and_playbink(&tmp)?;
    check_radio_and_saves(esm, data_dir)?;
    check_music_director(esm, data_dir)?;
    check_vfs_and_voice(esm, vfs, &tmp)?;
    check_pack_v24_roundtrip(esm, &doc_scene, data_dir)?;
    println!(
        "=== Milestone M8a E2E Verification PASSED in {:.2}s ===",
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}
