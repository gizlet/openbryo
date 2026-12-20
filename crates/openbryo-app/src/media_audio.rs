//! Milestone M8a generic media & 3D spatial audio helpers for `openbryo-app`.
//!
//! Keeps all `.obvid` streaming video audio, `PlayBink` resolution, `SOUN` metadata playback,
//! material footsteps, 5 Hz placed `SOUN` emitters + `REGN::RDSD` ambience, 3D tabletop radios,
//! multi-plugin voice resolution, radio DJ scheduling, and Ending/Credits creation data-driven
//! and cleanly isolated from the main event loop.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    fnv_voice_rel_path, EsmIndex, IMPACT_MAT_DIRT, IMPACT_MAT_GRASS, IMPACT_MAT_HOLLOW_METAL,
    IMPACT_MAT_METAL, IMPACT_MAT_STONE, IMPACT_MAT_WATER, IMPACT_MAT_WOOD,
};
use openbryo_formats::lip::LipTrack;
use openbryo_formats::nif::havok_material_to_impact;
use openbryo_gfx::audio::{
    compute_spatial_gains, decode_audio_bytes_auto, AudioBus, AudioClip, AudioEngine,
    Mp3PlaylistSource, OggStreamSource, PcmSource, OUTPUT_CHANNELS, OUTPUT_SAMPLE_RATE,
};
use openbryo_pack::obvid::{ObvidAudioKind, ObvidReader};
use openbryo_pack::obvox::{is_empty_vorbis, response_sound};
use openbryo_pack::runtime::{find_file_case_insensitive, normalize_video_stem, PackedDataset};
use openbryo_world::director::SceneSpeechStartEvent;
use openbryo_world::music::{RadioDjLine, RadioManager};
use openbryo_world::polish::is_world_radio_on;
use openbryo_world::rpg::{ActorAiState, ActorRuntime, RpgState};
use openbryo_world::save::UserSettings;
use openbryo_world::scene::Scene;
use openbryo_world::script::SoundPlayRequest;

use crate::frontend::{EndingOverlayState, IntroVideoState};

/// Snapshot of the player's audio listener pose & environment for spatial attenuation/panning.
#[derive(Clone, Copy, Debug)]
pub struct AudioListener {
    pub pos: [f32; 3],
    pub yaw_rad: f32,
    pub hour: f32,
    pub submerged: bool,
}

/// Apply all 5 persisted volume sliders from `UserSettings` to `AudioEngine`.
pub fn apply_settings_volumes(audio: &mut AudioEngine, settings: &UserSettings) {
    audio.set_master_volume(settings.master_volume as f32 / 100.0);
    audio.set_music_volume(settings.music_volume as f32 / 100.0);
    audio.set_sfx_volume(settings.sfx_volume as f32 / 100.0);
    audio.set_voice_volume(settings.voice_volume as f32 / 100.0);
    audio.set_radio_volume(settings.radio_volume as f32 / 100.0);
}

/// Play a `SOUN` record (respecting `min_dist`, `max_dist`, `static_gain`, `freq_adj`,
/// `is_random_freq`, `is_2d`, `is_active_at_hour`, `mute_when_submerged`) or a fallback path.
#[allow(clippy::too_many_arguments)]
pub fn play_soun_or_path(
    audio: &mut AudioEngine,
    vfs: &Vfs,
    esm: &EsmIndex,
    sound_id: Option<u32>,
    fallback_spec: Option<&str>,
    emitter_pos: Option<[f32; 3]>,
    is_3d: bool,
    base_gain: f32,
    bus: AudioBus,
    listener: AudioListener,
) {
    let soun = sound_id
        .filter(|&id| id != 0)
        .and_then(|id| esm.sounds.get(&id));
    let spec = soun
        .map(|s| s.filename.as_str())
        .filter(|s| !s.is_empty())
        .or(fallback_spec);
    let Some(spec) = spec else {
        return;
    };

    let (mut gain, mut rate, force_2d, min_d, max_d) = if let Some(sr) = soun {
        if !sr.is_active_at_hour(listener.hour) {
            return;
        }
        if listener.submerged && sr.mute_when_submerged() {
            return;
        }
        let sg = sr.static_gain();
        if sg <= 0.001 {
            return;
        }
        (
            (base_gain * sg).clamp(0.0, 1.5),
            sr.base_pitch_rate(),
            sr.is_2d(),
            sr.min_dist_units(),
            sr.max_dist_units(),
        )
    } else {
        (base_gain.clamp(0.0, 1.5), 1.0, false, 120.0, 1400.0)
    };

    if soun.is_some_and(|s| s.is_random_freq()) {
        rate *= audio.random_pitch_jitter(0.05);
    }
    if listener.submerged && !force_2d {
        gain *= 0.45;
    }

    let (gl, gr) = if is_3d && !force_2d {
        if let Some(ep) = emitter_pos {
            compute_spatial_gains(listener.pos, listener.yaw_rad, ep, min_d, max_d, gain)
        } else {
            (gain, gain)
        }
    } else {
        (gain, gain)
    };
    if gl <= 0.0005 && gr <= 0.0005 {
        return;
    }
    audio.play_vfs_sound_random(vfs, spec, gl, gr, rate, bus);
}

/// Dispatch a script/director [`SoundPlayRequest`] (`PlaySound` / `PlaySound3D` / portal door).
pub fn play_sound_request(
    audio: &mut AudioEngine,
    vfs: &Vfs,
    esm: &EsmIndex,
    req: &SoundPlayRequest,
    listener: AudioListener,
) {
    let sid = if req.sound_id != 0 {
        Some(req.sound_id)
    } else {
        None
    };
    play_soun_or_path(
        audio,
        vfs,
        esm,
        sid,
        Some(req.filename.as_str()),
        req.pos,
        req.is_3d,
        0.78,
        AudioBus::Sfx,
        listener,
    );
}

/// Resolve a `sound\fx\fst\<mat>\<mode>\<side>\` prefix from Havok material, movement mode, and foot side,
/// falling back gracefully to compact wood/dirt WAVs on minimal packs.
pub fn footstep_sfx_for_state(
    vfs: &Vfs,
    mat: u8,
    mode: &str,
    is_left: bool,
    is_interior: bool,
    submerged_depth: f32,
) -> String {
    let side = if is_left { "left" } else { "right" };
    let mat_dir = if submerged_depth > 6.0 {
        Some("water")
    } else {
        match havok_material_to_impact(mat) {
            IMPACT_MAT_WOOD => Some("wood"),
            IMPACT_MAT_METAL | IMPACT_MAT_HOLLOW_METAL => Some("metal"),
            IMPACT_MAT_STONE => Some("stone"),
            IMPACT_MAT_GRASS => Some("grass"),
            IMPACT_MAT_WATER => Some("water"),
            IMPACT_MAT_DIRT => Some("dirt"),
            _ => None,
        }
    };
    if let Some(m) = mat_dir {
        let candidates = [
            format!("sound\\fx\\fst\\{m}\\{mode}\\{side}\\"),
            format!("sound\\fx\\fst\\{m}\\{mode}\\"),
            format!("sound\\fx\\fst\\{m}\\walk\\{side}\\"),
            format!("sound\\fx\\fst\\{m}\\walk\\"),
            format!("sound\\fx\\fst\\{m}\\"),
        ];
        for c in &candidates {
            if !vfs.sound_variants(c, 1).is_empty() {
                return c.clone();
            }
        }
        if m == "grass"
            && !vfs
                .sound_variants("sound\\fx\\fst\\dirt\\walk\\", 1)
                .is_empty()
        {
            return "sound\\fx\\fst\\dirt\\walk\\".to_string();
        }
    }
    if is_interior {
        "sound\\fx\\fst\\wood\\run\\left\\fst_wood_run_01.wav".to_string()
    } else {
        "sound\\fx\\fst\\dirt\\walk\\left\\fst_dirt_walk_01.wav".to_string()
    }
}

/// Start audio for an opened `.obvid` video using zero-copy streaming `OggStreamSource` for
/// embedded Ogg Vorbis (avoiding 42 MiB eager PCM decode stalls!) and case-insensitive lookup
/// for `ExternalPath` audio.
pub fn start_obvid_audio(
    vid: &mut IntroVideoState,
    data_roots: &[&Path],
    fallback_music: Option<&Path>,
    audio: &mut AudioEngine,
) {
    if vid.pause_audio || vid.mute_audio {
        audio.stop_music();
        audio.stop_voice();
    }
    audio.set_radio_mode(false);
    if vid.mute_audio {
        return;
    }
    match vid.audio_kind() {
        ObvidAudioKind::EmbeddedOgg => {
            audio.stop_music();
            if let Ok(Some((_, sub))) = ObvidReader::open_embedded_audio_stream(vid.file_path()) {
                if let Ok(src) = OggStreamSource::open_reader(
                    Box::new(sub),
                    false,
                    vid.file_path()
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(ToString::to_string),
                ) {
                    audio.play_voice_stream(Box::new(src), 0.85, Some(vid.duration_secs()));
                    return;
                }
            }
            play_embedded_clip(vid, audio);
        }
        ObvidAudioKind::EmbeddedWav => {
            audio.stop_music();
            play_embedded_clip(vid, audio);
        }
        ObvidAudioKind::ExternalPath => {
            let rel = vid.audio_path().replace('\\', "/");
            if let Some(found) = find_file_case_insensitive(data_roots, &rel) {
                audio.start_music_file(&found, 0.45);
            } else if let Some(p) = fallback_music {
                audio.start_music_file(p, 0.42);
            }
        }
        ObvidAudioKind::None => {
            if let Some(p) = fallback_music {
                audio.start_music_file(p, 0.42);
            }
        }
    }
}

fn play_embedded_clip(vid: &mut IntroVideoState, audio: &mut AudioEngine) {
    match vid
        .read_embedded_audio()
        .and_then(|bytes| decode_audio_bytes_auto(&bytes).ok())
    {
        Some(clip) if !clip.samples.is_empty() => audio.play_voice_clip(clip, 0.85),
        _ => {
            audio.stop_voice();
            eprintln!(
                "[video] unreadable embedded audio in {}",
                vid.file_path().display()
            );
        }
    }
}

/// Resolve an in-game or front-end `PlayBink` `.obvid` path via `PackedDataset::video_path` or
/// case-insensitive `<data_dir>/Video/<stem>.obvid`. Logs once when a raw `.bik` exists without
/// a transcoded `.obvid`.
pub fn resolve_cutscene_video_path(
    filename: &str,
    packed: Option<&PackedDataset>,
    data_dir: &Path,
    logged_missing: &mut HashSet<String>,
) -> Option<PathBuf> {
    if let Some(p) = packed.and_then(|d| d.video_path(filename)) {
        return Some(p);
    }
    let stem = normalize_video_stem(filename);
    if stem.is_empty() {
        return None;
    }
    let mut roots: Vec<&Path> = vec![data_dir];
    if let Some(ds) = packed {
        for r in ds.data_roots() {
            if !roots.contains(&r) {
                roots.push(r);
            }
        }
    }
    let rel_obvid = format!("Video/{stem}.obvid");
    if let Some(found) = find_file_case_insensitive(&roots, &rel_obvid) {
        return Some(found);
    }
    let rel_packed = format!(".openbryo/videos/{stem}.obvid");
    if let Some(found) = find_file_case_insensitive(&roots, &rel_packed) {
        return Some(found);
    }
    if matches!(stem.as_str(), "fnvintro" | "intro" | "falloutintrovgo") {
        for rel in [
            ".openbryo/intro.obvid",
            "Video/FNVIntro.obvid",
            "Video/Intro.obvid",
            "Video/FalloutIntroVGO.obvid",
        ] {
            if let Some(found) = find_file_case_insensitive(&roots, rel) {
                return Some(found);
            }
        }
    }
    if logged_missing.insert(stem.clone()) {
        let raw = ["bik", "bk2"]
            .iter()
            .find_map(|ext| find_file_case_insensitive(&roots, &format!("Video/{stem}.{ext}")));
        if let Some(raw_bik) = raw {
            println!(
                "[VIDEO] raw {} found without .obvid; run `openbryo pack --include-videos all` to transcode (skipping cleanly)",
                raw_bik.display()
            );
        } else {
            println!("[VIDEO] cutscene '{filename}' not found on disk (skipping cleanly)");
        }
    }
    None
}

/// True if a `PlayBink` filename refers to the main opening intro video.
pub fn is_intro_bink_filename(filename: &str) -> bool {
    matches!(
        normalize_video_stem(filename).as_str(),
        "fnvintro" | "intro" | "falloutintrovgo"
    )
}

/// Build the generic Ending/Credits overlay from live `RpgState` + ESM quest metadata.
pub fn build_ending_state(
    esm: &EsmIndex,
    rpg: &RpgState,
    play_time_secs: u64,
) -> EndingOverlayState {
    let completed_quests = rpg.quests.iter().filter(|q| q.completed).count();
    // Detect an active or completed endgame / battle-of-Hoover-Dam / faction finale quest generically.
    let ending_quest_title = rpg
        .quests
        .iter()
        .rev()
        .find_map(|q| {
            let rec = esm.quests.get(&q.quest_id)?;
            let el = rec.edid.to_ascii_lowercase();
            let is_ending = el.starts_with("vmqend")
                || el.contains("eureka")
                || el.contains("veni")
                || el.contains("nogods")
                || el.contains("allornothing")
                || el.contains("endgame")
                || el.starts_with("vending");
            if is_ending && (!rec.full_name.is_empty() || !q.title.is_empty()) {
                Some(if !q.title.is_empty() {
                    q.title.clone()
                } else {
                    rec.full_name.clone()
                })
            } else {
                None
            }
        });
    EndingOverlayState::open(
        rpg.courier_name.clone(),
        rpg.level,
        play_time_secs,
        completed_quests,
        ending_quest_title,
    )
}

/// Build the exact candidate VFS voice path `sound\voice\<plugin>\<vt>\<quest>_<topic>_<info:08x>_<resp>.ogg`
/// for a `SceneSpeechStartEvent` across the first matching plugin, avoiding a full-BSA linear scan.
pub fn build_scene_speech_hint(esm: &EsmIndex, ev: &SceneSpeechStartEvent) -> Option<String> {
    let vt = ev.voice_type.as_deref()?;
    if ev.quest_edid.is_empty() {
        return None;
    }
    let topic_edid = esm
        .dialogue()
        .topics
        .get(&ev.topic_id)
        .map(|t| t.edid.as_str())
        .filter(|s| !s.is_empty())?;
    let plugin = esm
        .loaded_plugins
        .get((ev.info_form_id >> 24) as usize)
        .map(String::as_str)
        .unwrap_or("falloutnv.esm");
    Some(fnv_voice_rel_path(
        plugin,
        vt,
        &ev.quest_edid,
        topic_edid,
        ev.info_form_id & 0x00ff_ffff,
        ev.response_num,
    ))
}

/// Resolve voice audio bytes + matched VFS path across `VoicePack` and ALL loaded plugin folders.
pub fn read_voice_multi_plugin(
    esm: &EsmIndex,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    vt: &str,
    info_id: u32,
    resp_num: u8,
    quest_edid: Option<&str>,
    topic_edid: Option<&str>,
    extra_hint: Option<&str>,
) -> Option<(Vec<u8>, Option<String>)> {
    if let Some(vpack) = packed.and_then(PackedDataset::voices) {
        match vpack.read_voice(vt, info_id, resp_num) {
            Ok(Some((_, bytes))) if !bytes.is_empty() => return Some((bytes, None)),
            Ok(None) => {}
            _ => eprintln!("[voice] unreadable packed key {vt}:{info_id:08x}:{resp_num}"),
        }
    }
    if let (Some(q), Some(t)) = (quest_edid.filter(|s| !s.is_empty()), topic_edid.filter(|s| !s.is_empty())) {
        let slot = ((info_id >> 24) & 0xFF) as usize;
        let local_id = info_id & 0x00FF_FFFF;
        if slot > 0 {
            if let Some(pl) = esm.loaded_plugins.get(slot) {
                let cand_local = fnv_voice_rel_path(pl, vt, q, t, local_id, resp_num);
                if let Ok(bytes) = vfs.read(&cand_local) {
                    return Some((bytes, Some(cand_local)));
                }
                let cand_full = fnv_voice_rel_path(pl, vt, q, t, info_id, resp_num);
                if let Ok(bytes) = vfs.read(&cand_full) {
                    return Some((bytes, Some(cand_full)));
                }
            }
        }
        let plugins: Vec<&str> = if esm.loaded_plugins.is_empty() {
            vec!["falloutnv.esm"]
        } else {
            esm.loaded_plugins.iter().map(String::as_str).collect()
        };
        for pl in plugins {
            let cand = fnv_voice_rel_path(pl, vt, q, t, info_id, resp_num);
            if let Ok(bytes) = vfs.read(&cand) {
                return Some((bytes, Some(cand)));
            }
        }
    }
    let found = vfs.find_voice_ogg_in_plugins(&esm.loaded_plugins, vt, info_id, resp_num, extra_hint)?;
    let bytes = vfs.read(&found).ok()?;
    Some((bytes, Some(found)))
}

/// Prefer the recorded performance. Only a missing recording or a verified
/// zero-frame placeholder may defer to the authored TRDT sound. A sound effect
/// has no speech visemes, even if an old pack paired a lip with its placeholder.
#[allow(clippy::too_many_arguments)]
pub fn resolve_response_audio(
    esm: &EsmIndex,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    audio: &mut AudioEngine,
    vt: Option<&str>,
    info_id: u32,
    resp_num: u8,
    quest_edid: Option<&str>,
    topic_edid: Option<&str>,
    extra_hint: Option<&str>,
    with_lips: bool,
) -> Option<(AudioClip, Option<LipTrack>)> {
    if let Some(vt) = vt.filter(|s| !s.is_empty()) {
        if let Some((bytes, matched)) = read_voice_multi_plugin(
            esm, packed, vfs, vt, info_id, resp_num, quest_edid, topic_edid, extra_hint,
        ) {
            let clip = decode_audio_bytes_auto(&bytes).ok()?;
            if !clip.samples.is_empty() {
                let lip = if with_lips {
                    crate::resolve_voice_lip_track(
                        esm,
                        vt,
                        info_id,
                        resp_num,
                        matched.as_deref(),
                        packed,
                        vfs,
                        Some(&clip.samples),
                    )
                } else {
                    None
                };
                return Some((clip, lip));
            }
            if !is_empty_vorbis(&bytes) {
                return None;
            }
        }
    }

    let info = esm
        .dialogue()
        .infos
        .iter()
        .find(|info| info.form_id == info_id)?;
    let (number, sound_id) = response_sound(info)?;
    if resp_num != number {
        return None;
    }
    let spec = &esm.sounds.get(&sound_id)?.filename;
    let preferred = audio.resolve_vfs_sound_variant(vfs, spec)?;
    let read = |path: &str| {
        let clip = decode_audio_bytes_auto(&vfs.read(path).ok()?).ok()?;
        (!clip.samples.is_empty()).then_some(clip)
    };
    let clip = read(&preferred).or_else(|| {
        vfs.sound_variants(spec, usize::MAX)
            .iter()
            .filter(|path| **path != preferred)
            .find_map(|path| read(path))
    })?;
    Some((clip, None))
}

/// Count hostiles actively engaged in combat (`Chase | Attack`), ignoring passive/distant `Idle` hostiles.
pub fn count_active_combat_hostiles(runtimes: &[ActorRuntime]) -> (usize, f32) {
    let mut count = 0usize;
    let mut total_hp = 0.0f32;
    for rt in runtimes {
        if rt.is_alive_active()
            && rt.hostile
            && matches!(rt.state, ActorAiState::Chase | ActorAiState::Attack)
        {
            count += 1;
            total_hp += rt.hp.max(0.0);
        }
    }
    (count, total_hp)
}

/// Decode a compact 14-second seamless preview clip from an MP3 radio track for 3D tabletop radio
/// looping emitters (~2.5 MiB cached once via `Arc<[i16]>` — safe for 1 GiB handhelds).
fn decode_tabletop_radio_loop(path: &Path) -> Option<AudioClip> {
    let mut src = Mp3PlaylistSource::open(vec![path.to_path_buf()], true)?;
    let max_frames = (OUTPUT_SAMPLE_RATE as usize) * 14;
    let mut samples = vec![0i16; max_frames * OUTPUT_CHANNELS];
    let mut filled = 0usize;
    while filled < samples.len() {
        let n = src.read_stereo_i16(&mut samples[filled..]);
        if n == 0 {
            break;
        }
        filled += n;
    }
    samples.truncate(filled & !1);
    let frames = samples.len() / OUTPUT_CHANNELS;
    if frames < 1024 {
        return None;
    }
    // Short 0.15s edge fade to avoid audible loop clicks.
    let fade = ((OUTPUT_SAMPLE_RATE as usize) / 7).min(frames / 8).max(1);
    for i in 0..fade {
        let t = (i as f32) / (fade as f32);
        let j = frames - 1 - i;
        samples[i * 2] = (samples[i * 2] as f32 * t) as i16;
        samples[i * 2 + 1] = (samples[i * 2 + 1] as f32 * t) as i16;
        samples[j * 2] = (samples[j * 2] as f32 * t) as i16;
        samples[j * 2 + 1] = (samples[j * 2 + 1] as f32 * t) as i16;
    }
    Some(AudioClip { samples })
}

const EMITTER_TAG_SOUN: u64 = 0x1000_0000_0000_0000;
const EMITTER_TAG_REGN: u64 = 0x2000_0000_0000_0000;
const EMITTER_TAG_RADIO: u64 = 0x3000_0000_0000_0000;
const EMITTER_TAG_ASPC: u64 = 0x4000_0000_0000_0000;

/// Resolve the active `ASPC` Acoustic Space record for `scene` (`CELL::XCAS`).
pub fn resolve_scene_acoustic_space<'a>(
    scene: &Scene,
    esm: &'a EsmIndex,
) -> Option<&'a openbryo_formats::esm::AspcRecord> {
    scene
        .acoustic_space_id
        .and_then(|aid| esm.acoustic_spaces.get(&aid))
}

/// Throttled (~5 Hz) manager for placed `SOUN` emitters, `REGN::RDSD` ambient beds/one-shots,
/// and 3D proximity tabletop world radios, plus NPC footstep stride fallback.
#[derive(Default)]
pub struct WorldAmbienceState {
    accum: f32,
    oneshot_accum: f32,
    rng: u64,
    npc_stride: HashMap<u32, (f32, [f32; 3], bool)>,
    pub player_left_foot: bool,
    pub player_was_grounded: bool,
}

impl WorldAmbienceState {
    pub fn new() -> Self {
        Self {
            accum: 0.2,
            oneshot_accum: 2.0,
            rng: 0xA24B_AED4_963E_E407,
            npc_stride: HashMap::new(),
            player_left_foot: true,
            player_was_grounded: true,
        }
    }

    pub fn reset_for_cell(&mut self, audio: &mut AudioEngine) {
        self.accum = 0.2;
        self.oneshot_accum = 2.0;
        self.npc_stride.clear();
        audio.stop_all_loop_emitters();
    }

    fn next_f32(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        ((x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / ((1u32 << 24) as f32)
    }

    /// Update placed `SOUN` looping emitters (up to 6 closest), `REGN::RDSD` beds/one-shots,
    /// and active 3D tabletop world radios (~5 Hz).
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        dt: f32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        vfs: &Vfs,
        audio: &mut AudioEngine,
        listener: AudioListener,
        region_ids: &[u32],
        world_id: u32,
        pipboy_radio_active: bool,
        tabletop_radio_track: Option<&Path>,
    ) {
        if !audio.is_active() {
            return;
        }
        self.accum += dt.max(0.0);
        self.oneshot_accum += dt.max(0.0);
        if self.accum < 0.20 {
            return;
        }
        self.accum = 0.0;

        let mut keep_ids: Vec<u64> = Vec::with_capacity(8);

        // 1. Up to 6 closest enabled placed `SOUN` looping emitters within `max_dist`.
        let mut candidates: Vec<(f32, u32, u32, [f32; 3], f32)> = Vec::new();
        for em in &scene.sound_emitters {
            if !esm.is_ref_enabled_with_overrides(em.refr_form_id, &rpg.enabled_refs, &rpg.disabled_refs)
            {
                continue;
            }
            let Some(sr) = esm.sounds.get(&em.sound_id) else {
                continue;
            };
            if !sr.is_looping() || !sr.is_active_at_hour(listener.hour) {
                continue;
            }
            if listener.submerged && sr.mute_when_submerged() {
                continue;
            }
            let max_d = em.radius_override.unwrap_or_else(|| sr.max_dist_units());
            let dx = em.pos[0] - listener.pos[0];
            let dy = em.pos[1] - listener.pos[1];
            let dz = em.pos[2] - listener.pos[2];
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 < max_d * max_d {
                candidates.push((d2, em.refr_form_id, em.sound_id, em.pos, max_d));
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, rid, sid, pos, max_d) in candidates.into_iter().take(6) {
            if let Some(sr) = esm.sounds.get(&sid) {
                let base = 0.45 * sr.static_gain() * if listener.submerged { 0.35 } else { 1.0 };
                let (gl, gr) = if sr.is_2d() {
                    (base, base)
                } else {
                    compute_spatial_gains(
                        listener.pos,
                        listener.yaw_rad,
                        pos,
                        sr.min_dist_units(),
                        max_d,
                        base,
                    )
                };
                if gl > 0.002 || gr > 0.002 {
                    let eid = EMITTER_TAG_SOUN | u64::from(rid);
                    keep_ids.push(eid);
                    audio.upsert_vfs_loop_emitter(
                        vfs,
                        eid,
                        &sr.filename,
                        gl,
                        gr,
                        sr.base_pitch_rate(),
                        AudioBus::Sfx,
                    );
                }
            }
        }

        // 2b. Milestone M11: `CELL::XCAS` -> `ASPC` Acoustic Space room-tone ambience loop.
        if let Some(aspc) = resolve_scene_acoustic_space(scene, esm) {
            if let Some(sid) = aspc.sound_for_hour(listener.hour) {
                if let Some(sr) = esm.sounds.get(&sid) {
                    if !(listener.submerged && sr.mute_when_submerged()) && keep_ids.len() < 8 {
                        let gain = (0.28 * sr.static_gain() * if listener.submerged { 0.35 } else { 1.0 })
                            .clamp(0.0, 0.45);
                        if gain > 0.002 {
                            let eid = EMITTER_TAG_ASPC | u64::from(sid);
                            if !keep_ids.contains(&eid) {
                                keep_ids.push(eid);
                                audio.upsert_vfs_loop_emitter(
                                    vfs,
                                    eid,
                                    &sr.filename,
                                    gain,
                                    gain,
                                    sr.base_pitch_rate(),
                                    AudioBus::Sfx,
                                );
                            }
                        }
                    }
                }
            }
        }

        // 2. `REGN::RDSD` ambient beds (up to 2) + periodic random 3D one-shots.
        let regions = if world_id != 0 && region_ids.is_empty() {
            esm.regions_at_world_pos(world_id, listener.pos[0], listener.pos[1])
        } else {
            esm.regions_at(world_id, region_ids, listener.pos[0], listener.pos[1])
        };
        let mut regn_beds = 0usize;
        let trigger_oneshot = self.oneshot_accum >= 4.0;
        if trigger_oneshot {
            self.oneshot_accum = 0.0;
        }
        let mut oneshot_pool: Vec<(u32, u32)> = Vec::new();
        for regn in regions {
            for rsd in &regn.sounds {
                let Some(sr) = esm.sounds.get(&rsd.sound_id) else {
                    continue;
                };
                if !sr.is_active_at_hour(listener.hour) {
                    continue;
                }
                if listener.submerged && sr.mute_when_submerged() {
                    continue;
                }
                if sr.is_looping() {
                    if regn_beds < 2 && keep_ids.len() < 8 {
                        let gain = (0.30 * sr.static_gain()).clamp(0.0, 0.5);
                        if gain > 0.002 {
                            let eid = EMITTER_TAG_REGN | u64::from(rsd.sound_id);
                            if !keep_ids.contains(&eid) {
                                keep_ids.push(eid);
                                audio.upsert_vfs_loop_emitter(
                                    vfs,
                                    eid,
                                    &sr.filename,
                                    gain,
                                    gain,
                                    sr.base_pitch_rate(),
                                    AudioBus::Sfx,
                                );
                                regn_beds += 1;
                            }
                        }
                    }
                } else if trigger_oneshot && rsd.chance > 0 {
                    oneshot_pool.push((rsd.sound_id, rsd.chance));
                }
            }
        }
        if trigger_oneshot && !oneshot_pool.is_empty() {
            let pick = (self.next_f32() * oneshot_pool.len() as f32) as usize % oneshot_pool.len();
            let (sid, chance) = oneshot_pool[pick];
            // Scale chance gently (FNV RDSD chances are typically 1..1000)
            let prob = ((chance as f32) / 100.0).clamp(0.05, 0.85);
            if self.next_f32() <= prob {
                let angle = self.next_f32() * std::f32::consts::TAU;
                let dist = 280.0 + self.next_f32() * 480.0;
                let off_pos = [
                    listener.pos[0] + angle.cos() * dist,
                    listener.pos[1] + angle.sin() * dist,
                    listener.pos[2] + 40.0,
                ];
                play_soun_or_path(
                    audio,
                    vfs,
                    esm,
                    Some(sid),
                    None,
                    Some(off_pos),
                    true,
                    0.35,
                    AudioBus::Sfx,
                    listener,
                );
            }
        }

        // 3. 3D proximity tabletop world radios (closest turned-on radio within 900u, ducked when Pip-Boy radio is active).
        if let Some(track_path) = tabletop_radio_track {
            let duck = if pipboy_radio_active { 0.15 } else { 1.0 };
            let mut closest_radio: Option<(f32, u32, [f32; 3])> = None;
            for act in &scene.activators {
                if !act.is_radio() || !is_world_radio_on(act, rpg) {
                    continue;
                }
                if !esm.is_ref_enabled_with_overrides(act.form_id, &rpg.enabled_refs, &rpg.disabled_refs)
                {
                    continue;
                }
                let p = act.aabb.center().to_array();
                let dx = p[0] - listener.pos[0];
                let dy = p[1] - listener.pos[1];
                let dz = p[2] - listener.pos[2];
                let d2 = dx * dx + dy * dy + dz * dz;
                if d2 < 900.0 * 900.0 {
                    if closest_radio.map(|(bd, _, _)| d2 < bd).unwrap_or(true) {
                        closest_radio = Some((d2, act.form_id, p));
                    }
                }
            }
            if let Some((_, rid, pos)) = closest_radio {
                let (gl, gr) = compute_spatial_gains(
                    listener.pos,
                    listener.yaw_rad,
                    pos,
                    90.0,
                    900.0,
                    0.42 * duck,
                );
                if gl > 0.002 || gr > 0.002 {
                    let eid = EMITTER_TAG_RADIO | u64::from(rid);
                    let key = format!("__tabletop_radio__:{}", track_path.display());
                    keep_ids.push(eid);
                    audio.mixer_mut().upsert_loop_emitter(
                        eid,
                        &key,
                        gl,
                        gr,
                        1.0,
                        AudioBus::Radio,
                        || decode_tabletop_radio_loop(track_path),
                    );
                }
            }
        }

        audio.retain_loop_emitters(|id| keep_ids.contains(&id));
    }

    /// Emit subtle 3D NPC footsteps from `NiTextKeyExtraData` `FootLeft`/`FootRight` events or
    /// stride distance fallback for nearby walking/running NPCs (within 900u).
    pub fn emit_npc_footsteps(
        &mut self,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        text_events: &[(u32, [f32; 3], bool, bool)],
        vfs: &Vfs,
        audio: &mut AudioEngine,
        listener: AudioListener,
    ) {
        if !audio.is_active() {
            return;
        }
        let mut fired_ids: HashSet<u32> = HashSet::new();
        for &(fid, pos, is_left, is_run) in text_events {
            fired_ids.insert(fid);
            let mode = if is_run { "run" } else { "walk" };
            let spec = footstep_sfx_for_state(vfs, 0, mode, is_left, scene.is_interior, 0.0);
            let (gl, gr) =
                compute_spatial_gains(listener.pos, listener.yaw_rad, pos, 80.0, 900.0, 0.16);
            if gl > 0.004 || gr > 0.004 {
                let rate = audio.random_pitch_jitter(0.06);
                audio.play_vfs_sound_random(vfs, &spec, gl, gr, rate, AudioBus::Sfx);
            }
        }
        // Stride fallback for nearby moving actors without text keys on this frame
        for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
            if !rt.is_alive_active()
                || !matches!(
                    rt.state,
                    ActorAiState::Walk | ActorAiState::Follow | ActorAiState::Chase
                )
            {
                self.npc_stride.remove(&a.form_id);
                continue;
            }
            let pos = rt.pos.to_array();
            let dx_l = pos[0] - listener.pos[0];
            let dy_l = pos[1] - listener.pos[1];
            if dx_l * dx_l + dy_l * dy_l > 850.0 * 850.0 {
                continue;
            }
            let entry = self.npc_stride.entry(a.form_id).or_insert((0.0, pos, true));
            let moved = ((pos[0] - entry.1[0]).powi(2) + (pos[1] - entry.1[1]).powi(2)).sqrt();
            entry.1 = pos;
            if fired_ids.contains(&a.form_id) {
                entry.0 = 0.0;
                continue;
            }
            let is_run = rt.state == ActorAiState::Chase;
            let stride_len = if is_run { 105.0 } else { 72.0 };
            entry.0 += moved;
            if entry.0 >= stride_len {
                entry.0 -= stride_len;
                let is_left = entry.2;
                entry.2 = !entry.2;
                let mode = if is_run { "run" } else { "walk" };
                let spec = footstep_sfx_for_state(vfs, 0, mode, is_left, scene.is_interior, 0.0);
                let (gl, gr) =
                    compute_spatial_gains(listener.pos, listener.yaw_rad, pos, 80.0, 850.0, 0.14);
                if gl > 0.004 || gr > 0.004 {
                    let rate = audio.random_pitch_jitter(0.06);
                    audio.play_vfs_sound_random(vfs, &spec, gl, gr, rate, AudioBus::Sfx);
                }
            }
        }
    }
}

/// Play a `RadioDjLine` on the `AudioBus::Radio` ambient voice channel (without cutting off NPC dialogue).
pub fn play_radio_dj_line(
    line: &RadioDjLine,
    esm: &EsmIndex,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    audio: &mut AudioEngine,
) -> Option<f32> {
    let (clip, _) = resolve_response_audio(
        esm,
        packed,
        vfs,
        audio,
        Some(&line.voice_type_edid),
        line.info_id,
        line.response_num,
        Some(&line.quest_edid),
        Some(&line.topic_edid),
        None,
        false,
    )?;
    let dur = clip.duration_secs();
    audio.play_ambient_voice_clip(clip, 0.85, 0.85, AudioBus::Radio);
    Some(dur)
}

/// Advance the active Pip-Boy radio station: when a song finishes and the station has a DJ,
/// query a quest-reactive `INFO` line and play it before launching the next track.
pub fn tick_active_radio_station(
    station_id: u32,
    radio_mgr: &mut RadioManager,
    esm: &EsmIndex,
    rpg: &RpgState,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    audio: &mut AudioEngine,
    current_cell_id: Option<u32>,
    waiting_for_dj: &mut bool,
    ambient_subtitle: &mut Option<(String, String, f64)>,
    now: f64,
) {
    if !audio.is_active() {
        return;
    }
    if *waiting_for_dj {
        if audio.is_radio_dj_playing() {
            return;
        }
        *waiting_for_dj = false;
        if let Some(trk) = radio_mgr.next_track_for_station(station_id) {
            audio.set_radio_mode(true);
            audio.play_music_track(&trk, 0.30, 0.45, false);
        }
        return;
    }
    if !audio.has_music_slot() || audio.is_music_finished() {
        // After every song on a station with a DJ, play a DJ/news line if eligible & voiced.
        let has_dj = radio_mgr
            .station(station_id)
            .is_some_and(|s| s.dj_info_count > 0);
        if has_dj && radio_mgr.songs_since_dj() >= 1 && !audio.is_voice_playing() {
            if let Some(line) = radio_mgr.select_dj_line(station_id, esm, rpg, current_cell_id) {
                if let Some(dur) = play_radio_dj_line(&line, esm, packed, vfs, audio) {
                    let st_name = radio_mgr
                        .station(station_id)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| "Radio".to_string());
                    if ambient_subtitle.as_ref().is_none_or(|(_, _, u)| now >= *u) {
                        *ambient_subtitle = Some((st_name, line.text, now + (dur.min(12.0) as f64)));
                    }
                    audio.stop_music();
                    *waiting_for_dj = true;
                    return;
                }
            }
        }
        if let Some(trk) = radio_mgr.next_track_for_station(station_id) {
            audio.set_radio_mode(true);
            audio.play_music_track(&trk, 0.30, 0.55, false);
        }
    }
}

#[cfg(test)]
mod response_tests;
