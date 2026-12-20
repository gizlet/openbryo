//! Fallout: New Vegas software audio mixer & 3D spatial audio engine.
//!
//! Built directly on `SdlWindow` audio queues and reusable codec/resampling helpers from
//! `game_kit_host::audio` (without modifying `game-kit`), plus direct streaming `OggStreamSource`
//! (`lewton`) and MP3 decoding (`nanomp3`).
//!
//! Features:
//! - 5 independent volume buses (`master`, `music`, `sfx`, `voice`, `radio`) + smooth ducking
//! - Bounded `Arc<[i16]>` LRU clip cache (24 MiB default, zero `Vec<i16>` cloning on play)
//!   plus bounded 4,096-entry miss cache
//! - Up to 24 concurrent stereo-panned, pitch-shifted one-shot SFX voices
//! - Up to 8 concurrent looping world/ambience emitter voices keyed by `emitter_id`
//! - Exclusive primary `dialogue_voice` (clip or streaming `PcmSource`, e.g. `.obvid` Ogg audio)
//!   plus up to 2 concurrent 3D ambient bark / radio DJ voices
//! - Dual-stream equal-power crossfading music/radio slot supporting both `.mp3` and `.ogg`

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

use lewton::inside_ogg::OggStreamReader;
use openbryo_formats::bsa::Vfs;
use openbryo_formats::lip::{LipPose, LipTrack};

pub use game_kit_host::audio::{
    compute_crossfade_gains, decode_audio_auto, decode_ogg_vorbis, decode_wav_pcm, probe_mp3_file,
    resample_stereo, AudioClip, Mp3PlaylistSource, PcmSource, OUTPUT_CHANNELS, OUTPUT_SAMPLE_RATE,
};

use crate::sdl::SdlWindow;

/// Default maximum decoded PCM bytes retained in the `Arc<[i16]>` LRU clip cache (24 MiB).
pub const MAX_CLIP_CACHE_BYTES: usize = 24 * 1024 * 1024;
/// Maximum failed-lookup keys retained in the miss cache.
pub const MAX_MISS_CACHE_KEYS: usize = 4096;
/// Maximum concurrent one-shot SFX voices.
pub const MAX_SFX_VOICES: usize = 24;
/// Maximum concurrent looping world/ambience emitter voices.
pub const MAX_LOOP_EMITTERS: usize = 8;
/// Maximum concurrent 3D ambient bark / radio DJ voices (never interrupt primary dialogue).
pub const MAX_AMBIENT_VOICES: usize = 2;
/// Target queued audio cushion (~166 ms of 44.1 kHz stereo S16 ≈ 29 KiB).
const TARGET_QUEUED_BYTES: u32 = OUTPUT_SAMPLE_RATE * (OUTPUT_CHANNELS as u32) * 2 / 6;
const MIX_FRAMES_PER_CHUNK: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RadioStation {
    Off = 0,
    #[default]
    Ambient = 1,
    MojaveRadio = 2,
}

impl RadioStation {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Ambient,
            Self::Ambient => Self::MojaveRadio,
            Self::MojaveRadio => Self::Off,
        }
    }
}

/// Mixer bus controlling which independent volume slider scales a voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AudioBus {
    #[default]
    Sfx,
    Voice,
    Radio,
}

pub fn pretty_track_name(stem: &str) -> String {
    let mut s = stem.to_string();
    for prefix in ["MUS_", "mus_LOC_", "mus_"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_string();
            break;
        }
    }
    if let Some(rest) = s.strip_suffix("_mono") {
        s = rest.to_string();
    }
    s.replace('_', " ")
}

/// Trait alias for `Read + Seek + Send` streams backed by `OggStreamSource`.
pub trait ReadSeekSend: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeekSend for T {}

/// Incremental streaming Ogg Vorbis [`PcmSource`] backed by `lewton`.
///
/// Decodes one Vorbis packet at a time (resampling to 44.1 kHz stereo `i16`), avoiding eager
/// multi-megabyte PCM buffers for `.ogg` music and embedded `.obvid` cutscene audio.
pub struct OggStreamSource {
    reader: Option<OggStreamReader<Box<dyn ReadSeekSend>>>,
    sample_rate: u32,
    channels: usize,
    pending: Vec<i16>,
    pending_pos: usize,
    emitted_frames: u64,
    looping: bool,
    finished: bool,
    label: Option<String>,
}

impl OggStreamSource {
    pub fn open_reader(
        src: Box<dyn ReadSeekSend>,
        looping: bool,
        label: Option<String>,
    ) -> Result<Self, String> {
        let reader =
            OggStreamReader::new(src).map_err(|e| format!("ogg vorbis header error: {e}"))?;
        let sample_rate = reader.ident_hdr.audio_sample_rate.max(8000);
        let channels = (reader.ident_hdr.audio_channels as usize).max(1);
        Ok(Self {
            reader: Some(reader),
            sample_rate,
            channels,
            pending: Vec::new(),
            pending_pos: 0,
            emitted_frames: 0,
            looping,
            finished: false,
            label,
        })
    }

    pub fn open_file(path: &Path, looping: bool) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let label = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(ToString::to_string);
        Self::open_reader(Box::new(BufReader::new(file)), looping, label)
    }

    /// Total output playback seconds emitted so far (for A/V sync).
    pub fn elapsed_secs(&self) -> f32 {
        (self.emitted_frames as f32) / (OUTPUT_SAMPLE_RATE as f32)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn decode_next_packet(&mut self) -> bool {
        let mut rewound = false;
        loop {
            let Some(reader) = self.reader.as_mut() else {
                self.finished = true;
                return false;
            };
            match reader.read_dec_packet_itl() {
                Ok(Some(pck)) => {
                    if pck.is_empty() {
                        continue;
                    }
                    let src_stereo = if self.channels == 1 {
                        let mut st = Vec::with_capacity(pck.len() * 2);
                        for s in pck {
                            st.push(s);
                            st.push(s);
                        }
                        st
                    } else if self.channels == 2 {
                        pck
                    } else {
                        let frames = pck.len() / self.channels;
                        let mut st = Vec::with_capacity(frames * 2);
                        for f in 0..frames {
                            let o = f * self.channels;
                            st.push(pck[o]);
                            st.push(pck[o + 1]);
                        }
                        st
                    };
                    self.pending =
                        resample_stereo(&src_stereo, self.sample_rate, OUTPUT_SAMPLE_RATE);
                    self.pending_pos = 0;
                    if !self.pending.is_empty() {
                        return true;
                    }
                }
                Ok(None) => {
                    // Page zero contains headers, not audio. Reset decoder overlap and
                    // parse the headers again. Only retry once for a stream with no PCM.
                    if self.looping && !rewound {
                        let mut input = self.reader.take().unwrap().into_inner().into_inner();
                        if input.rewind().is_ok() {
                            self.reader = OggStreamReader::new(input).ok();
                            rewound = true;
                            continue;
                        }
                    }
                    self.finished = true;
                    return false;
                }
                Err(_) => {
                    self.finished = true;
                    return false;
                }
            }
        }
    }
}

impl PcmSource for OggStreamSource {
    fn read_stereo_i16(&mut self, out: &mut [i16]) -> usize {
        if self.finished {
            return 0;
        }
        let target = out.len() & !1;
        let mut written = 0usize;
        while written < target {
            if self.pending_pos >= self.pending.len() && !self.decode_next_packet() {
                break;
            }
            let avail = (self.pending.len() - self.pending_pos).min(target - written);
            out[written..written + avail]
                .copy_from_slice(&self.pending[self.pending_pos..self.pending_pos + avail]);
            self.pending_pos += avail;
            written += avail;
        }
        self.emitted_frames = self
            .emitted_frames
            .saturating_add((written / OUTPUT_CHANNELS) as u64);
        written
    }

    fn is_finished(&self) -> bool {
        self.finished
    }

    fn current_label(&self) -> Option<String> {
        self.label.clone()
    }

    fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }
}

/// Pure-Rust in-memory MP3 decoder (`nanomp3`) normalizing bytes to 44.1 kHz stereo `i16`.
pub fn decode_mp3_bytes(bytes: &[u8]) -> Result<AudioClip, String> {
    if bytes.len() < 4 {
        return Err("MP3 buffer too short".into());
    }
    let mut reader = nanomp3::Reader::<_, i16>::new(Cursor::new(bytes))
        .map_err(|e| format!("nanomp3 open error: {e:?}"))?;
    let sample_rate = reader.sample_rate().max(8000);
    let channels = reader
        .channels()
        .map(|c| c.num() as usize)
        .unwrap_or(2)
        .clamp(1, 2);
    let mut src_stereo: Vec<i16> = Vec::new();
    let mut buf = [0i16; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if channels == 1 {
                    src_stereo.reserve(n * 2);
                    for &s in &buf[..n] {
                        src_stereo.push(s);
                        src_stereo.push(s);
                    }
                } else {
                    let even = n & !1;
                    src_stereo.extend_from_slice(&buf[..even]);
                }
            }
            Err(_) => {
                if src_stereo.is_empty() {
                    return Err("nanomp3 decode error".into());
                }
                break;
            }
        }
    }
    if src_stereo.is_empty() {
        return Err("MP3 produced zero PCM samples".into());
    }
    let samples = resample_stereo(&src_stereo, sample_rate, OUTPUT_SAMPLE_RATE);
    Ok(AudioClip { samples })
}

/// Auto-detect and decode Ogg Vorbis (`OggS`), WAV (`RIFF`), or MP3 (`ID3` / `0xFF 0xE0..`) bytes
/// into 44.1 kHz stereo `i16` PCM.
pub fn decode_audio_bytes_auto(bytes: &[u8]) -> Result<AudioClip, String> {
    if bytes.len() >= 4 && &bytes[0..4] == b"OggS" {
        return decode_ogg_vorbis(bytes);
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"RIFF" {
        return decode_wav_pcm(bytes);
    }
    if (bytes.len() >= 3 && &bytes[0..3] == b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
    {
        return decode_mp3_bytes(bytes);
    }
    decode_audio_auto(bytes).or_else(|_| decode_mp3_bytes(bytes))
}

/// Compute equal-power 3D stereo gains `(gain_l, gain_r)` using FNV's coordinate convention:
/// forward = `(sin yaw, cos yaw)`, right = `(cos yaw, -sin yaw)`.
///
/// - Inside `min_dist`: attenuation is `1.0` with a small `0.25` cross-ear bleed for headphone comfort.
/// - Between `min_dist` and `max_dist`: smooth quadratic rolloff to `0.0`.
/// - At or beyond `max_dist`: `(0.0, 0.0)`.
pub fn compute_spatial_gains(
    listener_pos: [f32; 3],
    listener_yaw_rad: f32,
    emitter_pos: [f32; 3],
    min_dist: f32,
    max_dist: f32,
    base_gain: f32,
) -> (f32, f32) {
    let base = base_gain.clamp(0.0, 1.5);
    let max_d = max_dist.max(1.0);
    let min_d = min_dist.clamp(0.0, max_d);
    if base <= 0.0 {
        return (0.0, 0.0);
    }
    let dx = emitter_pos[0] - listener_pos[0];
    let dy = emitter_pos[1] - listener_pos[1];
    let dz = emitter_pos[2] - listener_pos[2];
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if dist >= max_d {
        return (0.0, 0.0);
    }
    let atten = if dist <= min_d || (max_d - min_d) <= 1e-3 {
        1.0
    } else {
        let t = ((dist - min_d) / (max_d - min_d)).clamp(0.0, 1.0);
        (1.0 - t) * (1.0 - t)
    };
    let horiz = (dx * dx + dy * dy).sqrt();
    let pan = if horiz < 1e-3 {
        0.0
    } else {
        let right_x = listener_yaw_rad.cos();
        let right_y = -listener_yaw_rad.sin();
        ((dx * right_x + dy * right_y) / horiz).clamp(-1.0, 1.0)
    };
    let angle = (pan + 1.0) * 0.5 * std::f32::consts::FRAC_PI_2;
    let mut l = angle.cos();
    let mut r = angle.sin();
    let close = if min_d > 1.0 {
        (1.0 - dist / min_d).clamp(0.0, 1.0)
    } else if dist < 120.0 {
        (1.0 - dist / 120.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bleed = 0.25 * close;
    l = l.max(bleed);
    r = r.max(bleed);
    let g = atten * base;
    (g * l, g * r)
}

fn open_music_file_source(path: &Path, looping: bool) -> Option<Box<dyn PcmSource + Send>> {
    let is_ogg = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("ogg"))
        .unwrap_or(false);
    if is_ogg {
        return OggStreamSource::open_file(path, looping)
            .ok()
            .map(|s| Box::new(s) as Box<dyn PcmSource + Send>);
    }
    if let Some(mp3) = Mp3PlaylistSource::open(vec![path.to_path_buf()], looping) {
        return Some(Box::new(mp3));
    }
    // Fallback if an Ogg file lacks the .ogg extension
    OggStreamSource::open_file(path, looping)
        .ok()
        .map(|s| Box::new(s) as Box<dyn PcmSource + Send>)
}

/// Multi-file streaming playlist supporting mixed `.mp3` and `.ogg` tracks.
struct MixedPlaylistSource {
    tracks: Vec<PathBuf>,
    idx: usize,
    active: Box<dyn PcmSource + Send>,
    looping: bool,
    finished: bool,
}

impl MixedPlaylistSource {
    fn open(tracks: Vec<PathBuf>, looping: bool) -> Option<Self> {
        let tracks: Vec<PathBuf> = tracks.into_iter().filter(|p| p.is_file()).collect();
        for (idx, p) in tracks.iter().enumerate() {
            if let Some(active) = open_music_file_source(p, false) {
                return Some(Self {
                    tracks,
                    idx,
                    active,
                    looping,
                    finished: false,
                });
            }
        }
        None
    }

    fn advance(&mut self) -> bool {
        if self.tracks.is_empty() {
            self.finished = true;
            return false;
        }
        if !self.looping && self.idx + 1 >= self.tracks.len() {
            self.finished = true;
            return false;
        }
        for step in 1..=self.tracks.len() {
            let next = (self.idx + step) % self.tracks.len();
            if !self.looping && next <= self.idx {
                self.finished = true;
                return false;
            }
            if let Some(src) = open_music_file_source(&self.tracks[next], false) {
                self.idx = next;
                self.active = src;
                return true;
            }
        }
        self.finished = true;
        false
    }
}

impl PcmSource for MixedPlaylistSource {
    fn read_stereo_i16(&mut self, out: &mut [i16]) -> usize {
        if self.finished {
            return 0;
        }
        let target = out.len() & !1;
        let mut written = 0usize;
        while written < target {
            let n = self.active.read_stereo_i16(&mut out[written..target]);
            written += n;
            if n == 0 || self.active.is_finished() {
                if !self.advance() {
                    break;
                }
            }
        }
        written
    }

    fn is_finished(&self) -> bool {
        self.finished
    }

    fn current_label(&self) -> Option<String> {
        self.tracks
            .get(self.idx)?
            .file_stem()?
            .to_str()
            .map(ToString::to_string)
    }

    fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }
}

struct OneShotVoice {
    samples: Arc<[i16]>,
    pos_frames: f64,
    gain_l: f32,
    gain_r: f32,
    rate: f32,
    bus: AudioBus,
}

impl OneShotVoice {
    fn frame_count(&self) -> usize {
        self.samples.len() / OUTPUT_CHANNELS
    }

    /// Mix up to `frames` stereo frames into `accum`. Returns `true` if still playing.
    fn mix_into(&mut self, accum: &mut [i32], frames: usize, bus_scale: f32) -> bool {
        let total_frames = self.frame_count();
        if total_frames == 0 {
            return false;
        }
        let gl = self.gain_l * bus_scale;
        let gr = self.gain_r * bus_scale;
        let rate = self.rate.clamp(0.25, 4.0) as f64;
        if (rate - 1.0).abs() < 1e-4 {
            let cur = self.pos_frames as usize;
            if cur >= total_frames {
                return false;
            }
            let take = (total_frames - cur).min(frames);
            let src = &self.samples[cur * 2..(cur + take) * 2];
            for f in 0..take {
                accum[f * 2] += (src[f * 2] as f32 * gl) as i32;
                accum[f * 2 + 1] += (src[f * 2 + 1] as f32 * gr) as i32;
            }
            self.pos_frames = (cur + take) as f64;
            (cur + take) < total_frames
        } else {
            let mut pos = self.pos_frames;
            for f in 0..frames {
                let i0 = pos as usize;
                if i0 >= total_frames {
                    self.pos_frames = total_frames as f64;
                    return false;
                }
                let i1 = (i0 + 1).min(total_frames - 1);
                let frac = (pos - i0 as f64) as f32;
                let l0 = self.samples[i0 * 2] as f32;
                let r0 = self.samples[i0 * 2 + 1] as f32;
                let l1 = self.samples[i1 * 2] as f32;
                let r1 = self.samples[i1 * 2 + 1] as f32;
                accum[f * 2] += ((l0 + (l1 - l0) * frac) * gl) as i32;
                accum[f * 2 + 1] += ((r0 + (r1 - r0) * frac) * gr) as i32;
                pos += rate;
            }
            self.pos_frames = pos;
            (pos as usize) < total_frames
        }
    }
}

struct LoopEmitterVoice {
    id: u64,
    key: String,
    samples: Arc<[i16]>,
    pos_frames: f64,
    gain_l: f32,
    gain_r: f32,
    target_l: f32,
    target_r: f32,
    rate: f32,
    bus: AudioBus,
    active: bool,
}

impl LoopEmitterVoice {
    fn mix_into(&mut self, accum: &mut [i32], frames: usize, bus_scale: f32, slew: f32) -> bool {
        let total_frames = self.samples.len() / OUTPUT_CHANNELS;
        if total_frames == 0 {
            return false;
        }
        let tl = if self.active { self.target_l } else { 0.0 };
        let tr = if self.active { self.target_r } else { 0.0 };
        self.gain_l += (tl - self.gain_l) * slew;
        self.gain_r += (tr - self.gain_r) * slew;
        if !self.active && self.gain_l < 0.002 && self.gain_r < 0.002 {
            return false;
        }
        let gl = self.gain_l * bus_scale;
        let gr = self.gain_r * bus_scale;
        let rate = self.rate.clamp(0.25, 4.0) as f64;
        let tf_f = total_frames as f64;
        let mut pos = self.pos_frames;
        if (rate - 1.0).abs() < 1e-4 {
            let mut cur = (pos as usize) % total_frames;
            for f in 0..frames {
                accum[f * 2] += (self.samples[cur * 2] as f32 * gl) as i32;
                accum[f * 2 + 1] += (self.samples[cur * 2 + 1] as f32 * gr) as i32;
                cur += 1;
                if cur >= total_frames {
                    cur = 0;
                }
            }
            self.pos_frames = cur as f64;
        } else {
            for f in 0..frames {
                let i0 = (pos as usize) % total_frames;
                let i1 = (i0 + 1) % total_frames;
                let frac = (pos - pos.floor()) as f32;
                let l0 = self.samples[i0 * 2] as f32;
                let r0 = self.samples[i0 * 2 + 1] as f32;
                let l1 = self.samples[i1 * 2] as f32;
                let r1 = self.samples[i1 * 2 + 1] as f32;
                accum[f * 2] += ((l0 + (l1 - l0) * frac) * gl) as i32;
                accum[f * 2 + 1] += ((r0 + (r1 - r0) * frac) * gr) as i32;
                pos += rate;
                if pos >= tf_f {
                    pos -= tf_f;
                }
            }
            self.pos_frames = pos;
        }
        true
    }
}

enum DialogueVoice {
    Clip {
        samples: Arc<[i16]>,
        cursor: usize,
        gain: f32,
    },
    Stream {
        source: Box<dyn PcmSource + Send>,
        emitted_frames: u64,
        gain: f32,
        duration_secs: Option<f32>,
        scratch: Vec<i16>,
    },
}

struct PendingMusic {
    receiver: Receiver<Option<MusicSlot>>,
    path: PathBuf,
    fade: f32,
}

struct MusicSlot {
    source: Box<dyn PcmSource + Send>,
    gain: f32,
    fade_in: f32,
    fade_in_secs: f32,
    emitted_frames: u64,
    scratch: Vec<i16>,
}

impl MusicSlot {
    fn new(source: Box<dyn PcmSource + Send>, gain: f32, fade_in_secs: f32) -> Self {
        Self {
            source,
            gain: gain.clamp(0.0, 1.0),
            fade_in: if fade_in_secs <= 0.001 { 1.0 } else { 0.0 },
            fade_in_secs: fade_in_secs.max(0.01),
            emitted_frames: 0,
            scratch: Vec::new(),
        }
    }

    fn is_finished(&self) -> bool {
        self.source.is_finished()
    }

    fn mix_into(&mut self, accum: &mut [i32], extra_gain: f32) {
        if self.source.is_finished() || accum.is_empty() {
            return;
        }
        if self.scratch.len() < accum.len() {
            self.scratch.resize(accum.len(), 0);
        }
        let n = self.source.read_stereo_i16(&mut self.scratch[..accum.len()]);
        self.emitted_frames = self
            .emitted_frames
            .saturating_add((n / OUTPUT_CHANNELS) as u64);
        let fade_step = 1.0
            / (OUTPUT_SAMPLE_RATE as f32 * self.fade_in_secs.max(0.01) * OUTPUT_CHANNELS as f32);
        let base_gain = self.gain * extra_gain;
        for (dst, &sample) in accum[..n].iter_mut().zip(&self.scratch[..n]) {
            self.fade_in = (self.fade_in + fade_step).min(1.0);
            *dst += (sample as f32 * base_gain * self.fade_in) as i32;
        }
    }
}

/// Self-contained Openbryo software mixer with 5 volume buses, bounded `Arc<[i16]>` LRU cache,
/// 3D stereo panning, pitch shifting, 24 SFX, 8 looping emitters, streaming voice, and MP3/Ogg music.
pub struct OpenbryoMixer {
    device: Option<u32>,
    muted: bool,
    master_volume: f32,
    music_volume: f32,
    sfx_volume: f32,
    voice_volume: f32,
    radio_volume: f32,
    music_ducking: f32,
    music_target_ducking: f32,
    crossfade_secs: f32,
    is_radio_mode: bool,
    max_cache_bytes: usize,
    clip_cache: HashMap<String, (Arc<[i16]>, u64)>,
    clip_cache_bytes: usize,
    cache_tick: u64,
    miss_cache: HashSet<String>,
    voices: Vec<OneShotVoice>,
    loop_emitters: Vec<LoopEmitterVoice>,
    dialogue_voice: Option<DialogueVoice>,
    // SDL queues mixed PCM ahead of playback. After the last voice chunk, retain only
    // its frame count and the number of frames mixed after its final sample.
    queued_frames: u64,
    draining_voice: Option<(u64, u64)>,
    ambient_voices: Vec<OneShotVoice>,
    music: Option<MusicSlot>,
    fading_music: Option<(MusicSlot, f32, f32)>,
    pending_music: Option<PendingMusic>,
    active_music_path: Option<PathBuf>,
}

impl OpenbryoMixer {
    pub fn disabled() -> Self {
        Self::with_device(None)
    }

    pub fn try_open(window: &SdlWindow) -> Self {
        let dev = window.open_audio_device(OUTPUT_SAMPLE_RATE as i32, OUTPUT_CHANNELS as u8, 2048);
        Self::with_device(dev)
    }

    fn with_device(device: Option<u32>) -> Self {
        Self {
            device,
            muted: false,
            master_volume: 1.0,
            music_volume: 0.8,
            sfx_volume: 1.0,
            voice_volume: 1.0,
            radio_volume: 1.0,
            music_ducking: 1.0,
            music_target_ducking: 1.0,
            crossfade_secs: 1.2,
            is_radio_mode: false,
            max_cache_bytes: MAX_CLIP_CACHE_BYTES,
            clip_cache: HashMap::new(),
            clip_cache_bytes: 0,
            cache_tick: 0,
            miss_cache: HashSet::new(),
            voices: Vec::with_capacity(MAX_SFX_VOICES),
            loop_emitters: Vec::with_capacity(MAX_LOOP_EMITTERS),
            dialogue_voice: None,
            queued_frames: 0,
            draining_voice: None,
            ambient_voices: Vec::with_capacity(MAX_AMBIENT_VOICES),
            music: None,
            fading_music: None,
            pending_music: None,
            active_music_path: None,
        }
    }

    pub fn set_max_cache_bytes(&mut self, bytes: usize) {
        self.max_cache_bytes = bytes;
        self.evict_cache_to_fit(0);
    }

    pub fn cache_bytes(&self) -> usize {
        self.clip_cache_bytes
    }

    pub fn cache_len(&self) -> usize {
        self.clip_cache.len()
    }

    pub fn miss_cache_len(&self) -> usize {
        self.miss_cache.len()
    }

    pub fn set_master_volume(&mut self, vol: f32) {
        self.master_volume = vol.clamp(0.0, 1.0);
    }
    pub fn master_volume(&self) -> f32 {
        self.master_volume
    }
    pub fn set_music_volume(&mut self, vol: f32) {
        self.music_volume = vol.clamp(0.0, 1.0);
    }
    pub fn music_volume(&self) -> f32 {
        self.music_volume
    }
    pub fn set_sfx_volume(&mut self, vol: f32) {
        self.sfx_volume = vol.clamp(0.0, 1.0);
    }
    pub fn sfx_volume(&self) -> f32 {
        self.sfx_volume
    }
    pub fn set_voice_volume(&mut self, vol: f32) {
        self.voice_volume = vol.clamp(0.0, 1.0);
    }
    pub fn voice_volume(&self) -> f32 {
        self.voice_volume
    }
    pub fn set_radio_volume(&mut self, vol: f32) {
        self.radio_volume = vol.clamp(0.0, 1.0);
    }
    pub fn radio_volume(&self) -> f32 {
        self.radio_volume
    }
    pub fn set_music_ducking(&mut self, duck: f32) {
        self.music_target_ducking = duck.clamp(0.0, 1.0);
    }
    pub fn music_ducking(&self) -> f32 {
        self.music_ducking
    }
    pub fn set_crossfade_secs(&mut self, secs: f32) {
        self.crossfade_secs = secs.clamp(0.0, 8.0);
    }
    pub fn crossfade_secs(&self) -> f32 {
        self.crossfade_secs
    }
    pub fn set_radio_mode(&mut self, radio: bool) {
        self.is_radio_mode = radio;
    }
    pub fn is_radio_mode(&self) -> bool {
        self.is_radio_mode
    }
    pub fn is_active(&self) -> bool {
        self.device.is_some()
    }
    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn toggle_mute(&mut self, window: &SdlWindow) {
        self.muted = !self.muted;
        if self.muted {
            if let Some(dev) = self.device {
                window.clear_queued_audio(dev);
            }
        }
    }

    fn bus_gain(&self, bus: AudioBus) -> f32 {
        let master = self.master_volume.clamp(0.0, 1.0);
        match bus {
            AudioBus::Sfx => master * self.sfx_volume.clamp(0.0, 1.0),
            AudioBus::Voice => master * self.voice_volume.clamp(0.0, 1.0),
            AudioBus::Radio => master * self.radio_volume.clamp(0.0, 1.0),
        }
    }

    fn evict_cache_to_fit(&mut self, incoming: usize) {
        while self.clip_cache_bytes.saturating_add(incoming) > self.max_cache_bytes
            && !self.clip_cache.is_empty()
        {
            let Some(oldest_key) = self
                .clip_cache
                .iter()
                .min_by_key(|(_, (_, tick))| *tick)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((arc, _)) = self.clip_cache.remove(&oldest_key) {
                self.clip_cache_bytes = self
                    .clip_cache_bytes
                    .saturating_sub(arc.len() * std::mem::size_of::<i16>());
            }
        }
    }

    /// Look up or decode & insert an `Arc<[i16]>` PCM clip into the bounded LRU cache.
    pub fn get_or_load_clip<F>(&mut self, cache_key: &str, loader: F) -> Option<Arc<[i16]>>
    where
        F: FnOnce() -> Option<AudioClip>,
    {
        if self.miss_cache.contains(cache_key) {
            return None;
        }
        self.cache_tick = self.cache_tick.wrapping_add(1);
        let tick = self.cache_tick;
        if let Some((arc, last_tick)) = self.clip_cache.get_mut(cache_key) {
            *last_tick = tick;
            return Some(Arc::clone(arc));
        }
        match loader() {
            Some(clip) if !clip.samples.is_empty() => {
                let bytes = clip.samples.len() * std::mem::size_of::<i16>();
                let arc: Arc<[i16]> = Arc::from(clip.samples.into_boxed_slice());
                if bytes <= self.max_cache_bytes {
                    self.evict_cache_to_fit(bytes);
                    self.clip_cache_bytes += bytes;
                    self.clip_cache
                        .insert(cache_key.to_string(), (Arc::clone(&arc), tick));
                }
                Some(arc)
            }
            _ => {
                if self.miss_cache.len() >= MAX_MISS_CACHE_KEYS {
                    self.miss_cache.clear();
                }
                self.miss_cache.insert(cache_key.to_string());
                None
            }
        }
    }

    pub fn play_music_source(
        &mut self,
        source: Box<dyn PcmSource + Send>,
        gain: f32,
        crossfade_secs: f32,
        tag_path: Option<PathBuf>,
    ) {
        let fade = crossfade_secs.clamp(0.0, 8.0);
        self.active_music_path = tag_path;
        self.pending_music = None;
        if let Some(prev) = self.music.take() {
            if fade > 0.02 && !prev.is_finished() {
                self.fading_music = Some((prev, 0.0, fade));
            }
        }
        self.music = Some(MusicSlot::new(source, gain, fade.max(0.01)));
    }

    pub fn play_music_file(&mut self, path: &Path, gain: f32, crossfade_secs: f32, looping: bool) {
        let gain = gain.clamp(0.0, 1.0);
        let fade = crossfade_secs.clamp(0.0, 8.0);
        if self.pending_music.as_ref().is_some_and(|p| p.path == path) {
            return;
        }
        if self.active_music_path.as_deref() == Some(path) {
            if let Some(m) = self.music.as_mut().filter(|m| !m.is_finished()) {
                self.pending_music = None;
                m.gain = gain;
                m.source.set_looping(looping);
                return;
            }
        }
        if self.device.is_none() || !path.is_file() {
            return;
        }
        let owned = path.to_path_buf();
        let (tx, receiver) = mpsc::channel();
        self.pending_music = Some(PendingMusic {
            receiver,
            path: owned.clone(),
            fade,
        });
        let _ = std::thread::Builder::new()
            .name("openbryo-music-open".into())
            .spawn(move || {
                let slot = open_music_file_source(&owned, looping)
                    .map(|src| MusicSlot::new(src, gain, fade.max(0.15)));
                let _ = tx.send(slot);
            });
    }

    pub fn start_music_playlist(&mut self, paths: Vec<PathBuf>, gain: f32) {
        self.active_music_path = None;
        self.pending_music = None;
        if let Some(prev) = self.music.take() {
            if self.crossfade_secs > 0.02 && !prev.is_finished() {
                self.fading_music = Some((prev, 0.0, self.crossfade_secs.min(0.8)));
            }
        }
        if self.device.is_none() {
            return;
        }
        if let Some(src) = MixedPlaylistSource::open(paths, true) {
            self.music = Some(MusicSlot::new(Box::new(src), gain, 0.55));
        }
    }

    pub fn fade_out_music(&mut self, crossfade_secs: f32) {
        self.active_music_path = None;
        self.pending_music = None;
        let fade = crossfade_secs.clamp(0.0, 8.0);
        if let Some(prev) = self.music.take() {
            if fade > 0.02 && !prev.is_finished() {
                self.fading_music = Some((prev, 0.0, fade));
            }
        }
    }

    pub fn stop_music(&mut self) {
        self.music = None;
        self.fading_music = None;
        self.pending_music = None;
        self.active_music_path = None;
    }

    pub fn current_music_path(&self) -> Option<&Path> {
        self.pending_music
            .as_ref()
            .map(|p| p.path.as_path())
            .or(self.active_music_path.as_deref())
    }

    pub fn current_music_label(&self) -> Option<String> {
        self.music.as_ref().and_then(|m| m.source.current_label())
    }

    pub fn music_elapsed_secs(&self) -> Option<f32> {
        let m = self.music.as_ref()?;
        Some((m.emitted_frames as f32) / (OUTPUT_SAMPLE_RATE as f32))
    }

    pub fn is_music_finished(&self) -> bool {
        if self.pending_music.is_some() {
            return false;
        }
        self.music.as_ref().is_some_and(MusicSlot::is_finished)
    }

    pub fn has_music_slot(&self) -> bool {
        self.music.is_some() || self.pending_music.is_some()
    }

    pub fn play_voice_clip(&mut self, clip: AudioClip, gain: f32) {
        if self.device.is_none() || self.muted || clip.samples.is_empty() {
            return;
        }
        self.push_voice_clip_unchecked(clip, gain);
    }

    pub fn push_voice_clip_unchecked(&mut self, clip: AudioClip, gain: f32) {
        if clip.samples.is_empty() {
            return;
        }
        self.draining_voice = None;
        self.dialogue_voice = Some(DialogueVoice::Clip {
            samples: Arc::from(clip.samples.into_boxed_slice()),
            cursor: 0,
            gain: gain.clamp(0.0, 1.5),
        });
    }

    /// Play a streaming [`PcmSource`] on the exclusive voice slot (e.g. `.obvid` embedded Ogg).
    pub fn play_voice_stream(
        &mut self,
        source: Box<dyn PcmSource + Send>,
        gain: f32,
        duration_secs: Option<f32>,
    ) {
        if self.device.is_none() || self.muted {
            return;
        }
        self.push_voice_stream_unchecked(source, gain, duration_secs);
    }

    pub fn push_voice_stream_unchecked(
        &mut self,
        source: Box<dyn PcmSource + Send>,
        gain: f32,
        duration_secs: Option<f32>,
    ) {
        self.draining_voice = None;
        self.dialogue_voice = Some(DialogueVoice::Stream {
            source,
            emitted_frames: 0,
            gain: gain.clamp(0.0, 1.5),
            duration_secs,
            scratch: Vec::new(),
        });
    }

    pub fn stop_voice(&mut self) {
        self.dialogue_voice = None;
        self.draining_voice = None;
    }

    fn update_queue_depth(&mut self, frames: u64) {
        self.queued_frames = frames;
        if self
            .draining_voice
            .is_some_and(|(_, after)| after >= frames)
        {
            self.draining_voice = None;
        }
    }

    pub fn is_voice_playing(&self) -> bool {
        self.dialogue_voice.is_some() || self.draining_voice.is_some()
    }

    pub fn voice_elapsed_secs(&self) -> Option<f32> {
        let (mixed, after) = match self.dialogue_voice.as_ref() {
            Some(DialogueVoice::Clip { cursor, .. }) => ((*cursor / OUTPUT_CHANNELS) as u64, 0),
            Some(DialogueVoice::Stream { emitted_frames, .. }) => (*emitted_frames, 0),
            None => self.draining_voice?,
        };
        let heard = mixed.saturating_sub(self.queued_frames.saturating_sub(after));
        Some(heard as f32 / OUTPUT_SAMPLE_RATE as f32)
    }

    pub fn voice_duration_secs(&self) -> Option<f32> {
        if let Some((frames, _)) = self.draining_voice {
            return Some(frames as f32 / OUTPUT_SAMPLE_RATE as f32);
        }
        match self.dialogue_voice.as_ref()? {
            DialogueVoice::Clip { samples, .. } => {
                Some((samples.len() / OUTPUT_CHANNELS) as f32 / (OUTPUT_SAMPLE_RATE as f32))
            }
            DialogueVoice::Stream { duration_secs, .. } => *duration_secs,
        }
    }

    /// Play a 3D ambient bark or radio DJ voice without interrupting primary dialogue (max 2).
    pub fn play_ambient_voice_clip(
        &mut self,
        clip: AudioClip,
        gain_l: f32,
        gain_r: f32,
        bus: AudioBus,
    ) {
        if self.device.is_none() || self.muted || clip.samples.is_empty() {
            return;
        }
        self.push_ambient_voice_unchecked(clip, gain_l, gain_r, bus);
    }

    pub fn push_ambient_voice_unchecked(
        &mut self,
        clip: AudioClip,
        gain_l: f32,
        gain_r: f32,
        bus: AudioBus,
    ) {
        if clip.samples.is_empty() {
            return;
        }
        if self.ambient_voices.len() >= MAX_AMBIENT_VOICES {
            self.ambient_voices.remove(0);
        }
        self.ambient_voices.push(OneShotVoice {
            samples: Arc::from(clip.samples.into_boxed_slice()),
            pos_frames: 0.0,
            gain_l: gain_l.clamp(0.0, 1.5),
            gain_r: gain_r.clamp(0.0, 1.5),
            rate: 1.0,
            bus,
        });
    }

    pub fn stop_ambient_voices_on_bus(&mut self, bus: AudioBus) {
        self.ambient_voices.retain(|v| v.bus != bus);
    }

    pub fn is_ambient_voice_playing(&self) -> bool {
        !self.ambient_voices.is_empty()
    }

    pub fn is_radio_dj_playing(&self) -> bool {
        self.ambient_voices.iter().any(|v| v.bus == AudioBus::Radio)
    }

    pub fn active_ambient_voice_count(&self) -> usize {
        self.ambient_voices.len()
    }

    pub fn play_clip(&mut self, clip: AudioClip, gain: f32) {
        if self.device.is_none() || self.muted || clip.samples.is_empty() {
            return;
        }
        self.push_clip_unchecked(clip, gain);
    }

    pub fn push_clip_unchecked(&mut self, clip: AudioClip, gain: f32) {
        let g = gain.clamp(0.0, 1.5);
        self.push_arc_unchecked(
            Arc::from(clip.samples.into_boxed_slice()),
            g,
            g,
            1.0,
            AudioBus::Sfx,
        );
    }

    pub fn push_arc_unchecked(
        &mut self,
        samples: Arc<[i16]>,
        gain_l: f32,
        gain_r: f32,
        rate: f32,
        bus: AudioBus,
    ) {
        if samples.is_empty() || (gain_l <= 0.0005 && gain_r <= 0.0005) {
            return;
        }
        let peak = gain_l.max(gain_r).clamp(0.0, 1.5);
        if self.voices.len() >= MAX_SFX_VOICES {
            if let Some((q_idx, q_peak)) = self
                .voices
                .iter()
                .enumerate()
                .map(|(i, v)| (i, v.gain_l.max(v.gain_r)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
            {
                if peak >= q_peak {
                    self.voices.swap_remove(q_idx);
                } else {
                    return;
                }
            }
        }
        self.voices.push(OneShotVoice {
            samples,
            pos_frames: 0.0,
            gain_l: gain_l.clamp(0.0, 1.5),
            gain_r: gain_r.clamp(0.0, 1.5),
            rate: rate.clamp(0.25, 4.0),
            bus,
        });
    }

    pub fn active_sfx_count(&self) -> usize {
        self.voices.len()
    }

    pub fn play_cached_stereo<F>(
        &mut self,
        cache_key: &str,
        gain_l: f32,
        gain_r: f32,
        rate: f32,
        bus: AudioBus,
        loader: F,
    ) where
        F: FnOnce() -> Option<AudioClip>,
    {
        if self.device.is_none() || self.muted || (gain_l <= 0.0005 && gain_r <= 0.0005) {
            return;
        }
        if let Some(arc) = self.get_or_load_clip(cache_key, loader) {
            self.push_arc_unchecked(arc, gain_l, gain_r, rate, bus);
        }
    }

    pub fn play_cached_with<F>(&mut self, cache_key: &str, gain: f32, loader: F)
    where
        F: FnOnce() -> Option<AudioClip>,
    {
        self.play_cached_stereo(cache_key, gain, gain, 1.0, AudioBus::Sfx, loader);
    }

    /// Update or start a looping world emitter keyed by `emitter_id` without restarting playback.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_loop_emitter<F>(
        &mut self,
        emitter_id: u64,
        cache_key: &str,
        gain_l: f32,
        gain_r: f32,
        rate: f32,
        bus: AudioBus,
        loader: F,
    ) where
        F: FnOnce() -> Option<AudioClip>,
    {
        if self.device.is_none() || self.muted {
            return;
        }
        self.upsert_loop_emitter_unchecked(emitter_id, cache_key, gain_l, gain_r, rate, bus, loader);
    }

    /// Headless-safe version of [`Self::upsert_loop_emitter`] (used by tests & offline mixing).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_loop_emitter_unchecked<F>(
        &mut self,
        emitter_id: u64,
        cache_key: &str,
        gain_l: f32,
        gain_r: f32,
        rate: f32,
        bus: AudioBus,
        loader: F,
    ) where
        F: FnOnce() -> Option<AudioClip>,
    {
        if let Some(idx) = self.loop_emitters.iter().position(|e| e.id == emitter_id) {
            if self.loop_emitters[idx].key == cache_key {
                let em = &mut self.loop_emitters[idx];
                em.target_l = gain_l.clamp(0.0, 1.5);
                em.target_r = gain_r.clamp(0.0, 1.5);
                em.rate = rate.clamp(0.25, 4.0);
                em.bus = bus;
                em.active = true;
                return;
            }
            if let Some(arc) = self.get_or_load_clip(cache_key, loader) {
                let em = &mut self.loop_emitters[idx];
                em.key = cache_key.to_string();
                em.samples = arc;
                em.pos_frames = 0.0;
                em.target_l = gain_l.clamp(0.0, 1.5);
                em.target_r = gain_r.clamp(0.0, 1.5);
                em.rate = rate.clamp(0.25, 4.0);
                em.bus = bus;
                em.active = true;
            }
            return;
        }
        if gain_l <= 0.001 && gain_r <= 0.001 {
            return;
        }
        let Some(arc) = self.get_or_load_clip(cache_key, loader) else {
            return;
        };
        if self.loop_emitters.len() >= MAX_LOOP_EMITTERS {
            if let Some((q_idx, _)) = self
                .loop_emitters
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    let pa = if a.active { a.target_l.max(a.target_r) } else { -1.0 };
                    let pb = if b.active { b.target_l.max(b.target_r) } else { -1.0 };
                    pa.total_cmp(&pb)
                })
            {
                let cur_peak = self.loop_emitters[q_idx].target_l.max(self.loop_emitters[q_idx].target_r);
                if self.loop_emitters[q_idx].active && gain_l.max(gain_r) <= cur_peak {
                    return;
                }
                self.loop_emitters.swap_remove(q_idx);
            }
        }
        self.loop_emitters.push(LoopEmitterVoice {
            id: emitter_id,
            key: cache_key.to_string(),
            samples: arc,
            pos_frames: 0.0,
            gain_l: 0.0,
            gain_r: 0.0,
            target_l: gain_l.clamp(0.0, 1.5),
            target_r: gain_r.clamp(0.0, 1.5),
            rate: rate.clamp(0.25, 4.0),
            bus,
            active: true,
        });
    }

    /// Mark looping emitters matching `keep(id) == false` inactive so they fade out smoothly.
    pub fn retain_loop_emitters<F>(&mut self, mut keep: F)
    where
        F: FnMut(u64) -> bool,
    {
        for em in &mut self.loop_emitters {
            if !keep(em.id) {
                em.active = false;
            }
        }
    }

    pub fn stop_all_loop_emitters(&mut self) {
        self.loop_emitters.clear();
    }

    pub fn active_loop_emitter_count(&self) -> usize {
        self.loop_emitters.iter().filter(|e| e.active).count()
    }

    pub fn loop_emitter_cursor(&self, emitter_id: u64) -> Option<f64> {
        self.loop_emitters
            .iter()
            .find(|e| e.id == emitter_id)
            .map(|e| e.pos_frames)
    }

    pub fn poll_pending_music(&mut self) {
        // Keep playing the old stream until the new decoder actually opens. An I/O
        // delay or a bad replacement should not fade a working track into silence.
        let Some(pending) = &self.pending_music else {
            return;
        };
        let slot = match pending.receiver.try_recv() {
            Ok(Some(slot)) => slot,
            Err(mpsc::TryRecvError::Empty) => return,
            _ => {
                eprintln!("[music] failed to open {}", pending.path.display());
                self.pending_music = None;
                return;
            }
        };
        let pending = self.pending_music.take().unwrap();
        self.active_music_path = Some(pending.path);
        self.fading_music = self
            .music
            .replace(slot)
            .filter(|prev| pending.fade > 0.02 && !prev.is_finished())
            .map(|prev| (prev, 0.0, pending.fade));
    }

    pub fn pump(&mut self, window: &SdlWindow) {
        let Some(dev) = self.device else {
            return;
        };
        if self.muted {
            self.voices.clear();
            self.stop_voice();
            self.update_queue_depth(0);
            self.ambient_voices.clear();
            return;
        }
        self.poll_pending_music();
        while window.queued_audio_bytes(dev) < TARGET_QUEUED_BYTES {
            if self.voices.is_empty()
                && self.loop_emitters.is_empty()
                && self.dialogue_voice.is_none()
                && self.ambient_voices.is_empty()
                && self.music.is_none()
                && self.fading_music.is_none()
            {
                break;
            }
            let buf = self.mix_chunk(MIX_FRAMES_PER_CHUNK);
            if buf.is_empty() {
                break;
            }
            window.queue_audio(dev, &buf);
        }
        let bytes_per_frame = (OUTPUT_CHANNELS * std::mem::size_of::<i16>()) as u64;
        self.update_queue_depth(u64::from(window.queued_audio_bytes(dev)) / bytes_per_frame);
    }

    /// Mix `frames` stereo frames (`frames * 2` interleaved `i16` samples) and advance all voices.
    pub fn mix_chunk(&mut self, frames: usize) -> Vec<i16> {
        let total = frames * OUTPUT_CHANNELS;
        let mut accum = vec![0i32; total];
        if total == 0 {
            return Vec::new();
        }
        let master = self.master_volume.clamp(0.0, 1.0);
        let chunk_secs = (frames as f32) / (OUTPUT_SAMPLE_RATE as f32);

        let slew = (chunk_secs * 6.0).clamp(0.0, 1.0);
        self.music_ducking += (self.music_target_ducking - self.music_ducking) * slew;
        let voice_duck = if self.dialogue_voice.is_some() {
            0.35
        } else {
            1.0
        };
        let eff_duck = self.music_ducking.clamp(0.0, 1.0).min(voice_duck);
        let slot_vol = if self.is_radio_mode {
            self.radio_volume.clamp(0.0, 1.0)
        } else {
            self.music_volume.clamp(0.0, 1.0)
        };
        let music_scale = master * slot_vol * eff_duck;

        if let Some((mut out_slot, mut elapsed, dur)) = self.fading_music.take() {
            let t = (elapsed / dur.max(0.01)).clamp(0.0, 1.0);
            let (out_gain, _) = compute_crossfade_gains(t);
            if out_gain > 0.004 && !out_slot.is_finished() {
                out_slot.mix_into(&mut accum, music_scale * out_gain);
                elapsed += chunk_secs;
                if elapsed < dur && !out_slot.is_finished() {
                    self.fading_music = Some((out_slot, elapsed, dur));
                }
            }
        }
        if let Some(music) = &mut self.music {
            music.mix_into(&mut accum, music_scale);
        }

        // Primary exclusive dialogue / cutscene voice channel
        let voice_bus = master * self.voice_volume.clamp(0.0, 1.0);
        if let Some((_, after)) = &mut self.draining_voice {
            *after += frames as u64;
        }
        let mut finished_voice = None;
        if let Some(dv) = &mut self.dialogue_voice {
            match dv {
                DialogueVoice::Clip {
                    samples,
                    cursor,
                    gain,
                } => {
                    let avail = samples.len().saturating_sub(*cursor).min(total);
                    let g = *gain * voice_bus;
                    for (dst, &sample) in accum[..avail]
                        .iter_mut()
                        .zip(&samples[*cursor..*cursor + avail])
                    {
                        *dst += (sample as f32 * g) as i32;
                    }
                    *cursor += avail;
                    if *cursor >= samples.len() {
                        finished_voice = Some(((*cursor / OUTPUT_CHANNELS) as u64, avail));
                    }
                }
                DialogueVoice::Stream {
                    source,
                    emitted_frames,
                    gain,
                    scratch,
                    ..
                } => {
                    if scratch.len() < total {
                        scratch.resize(total, 0);
                    }
                    let n = source.read_stereo_i16(&mut scratch[..total]);
                    *emitted_frames =
                        emitted_frames.saturating_add((n / OUTPUT_CHANNELS) as u64);
                    let g = *gain * voice_bus;
                    for (dst, &sample) in accum[..n].iter_mut().zip(&scratch[..n]) {
                        *dst += (sample as f32 * g) as i32;
                    }
                    if source.is_finished() || n == 0 {
                        finished_voice = Some((*emitted_frames, n));
                    }
                }
            }
        }
        if let Some((mixed, written)) = finished_voice {
            self.dialogue_voice = None;
            if self.device.is_some() {
                self.draining_voice = Some((mixed, (frames - written / OUTPUT_CHANNELS) as u64));
            }
        }

        // Concurrent ambient barks / radio DJ voices
        let sfx_bus = self.bus_gain(AudioBus::Sfx);
        let radio_bus = self.bus_gain(AudioBus::Radio);
        self.ambient_voices.retain_mut(|v| {
            let bs = match v.bus {
                AudioBus::Sfx => sfx_bus,
                AudioBus::Voice => voice_bus,
                AudioBus::Radio => radio_bus,
            };
            v.mix_into(&mut accum, frames, bs)
        });

        // Looping 3D world/ambience emitters
        let loop_slew = (chunk_secs * 10.0).clamp(0.0, 1.0);
        self.loop_emitters.retain_mut(|em| {
            let bs = match em.bus {
                AudioBus::Sfx => sfx_bus,
                AudioBus::Voice => voice_bus,
                AudioBus::Radio => radio_bus,
            };
            em.mix_into(&mut accum, frames, bs, loop_slew)
        });

        // One-shot SFX pool
        self.voices.retain_mut(|v| {
            let bs = match v.bus {
                AudioBus::Sfx => sfx_bus,
                AudioBus::Voice => voice_bus,
                AudioBus::Radio => radio_bus,
            };
            v.mix_into(&mut accum, frames, bs)
        });

        accum
            .into_iter()
            .map(|s| s.clamp(i16::MIN as i32, i16::MAX as i32) as i16)
            .collect()
    }

    pub fn shutdown(&mut self, window: &SdlWindow) {
        if let Some(dev) = self.device.take() {
            window.close_audio_device(dev);
        }
    }
}

/// Non-blocking SDL2 software mixer paired with Gamebryo `.lip` lip-sync tracking,
/// cached `Vfs` directory-prefix variant lookup, and pseudo-random pitch/variant selection.
pub struct AudioEngine {
    mixer: OpenbryoMixer,
    active_lip_track: Option<LipTrack>,
    dialogue_page: Option<(u32, u8)>,
    prefix_cache: HashMap<String, Vec<String>>,
    rng_state: u64,
}

impl AudioEngine {
    pub fn disabled() -> Self {
        Self {
            mixer: OpenbryoMixer::disabled(),
            active_lip_track: None,
            dialogue_page: None,
            prefix_cache: HashMap::new(),
            rng_state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn try_open(window: &SdlWindow) -> Self {
        Self {
            mixer: OpenbryoMixer::try_open(window),
            active_lip_track: None,
            dialogue_page: None,
            prefix_cache: HashMap::new(),
            rng_state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn mixer(&self) -> &OpenbryoMixer {
        &self.mixer
    }

    pub fn mixer_mut(&mut self) -> &mut OpenbryoMixer {
        &mut self.mixer
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Return a deterministic pseudo-random pitch multiplier around `1.0` (e.g. `±5%`).
    pub fn random_pitch_jitter(&mut self, spread: f32) -> f32 {
        let u = ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32);
        1.0 + (u * 2.0 - 1.0) * spread.clamp(0.0, 0.25)
    }

    pub fn set_master_volume(&mut self, vol: f32) {
        self.mixer.set_master_volume(vol);
    }
    pub fn master_volume(&self) -> f32 {
        self.mixer.master_volume()
    }
    pub fn set_music_volume(&mut self, vol: f32) {
        self.mixer.set_music_volume(vol);
    }
    pub fn music_volume(&self) -> f32 {
        self.mixer.music_volume()
    }
    pub fn set_sfx_volume(&mut self, vol: f32) {
        self.mixer.set_sfx_volume(vol);
    }
    pub fn sfx_volume(&self) -> f32 {
        self.mixer.sfx_volume()
    }
    pub fn set_voice_volume(&mut self, vol: f32) {
        self.mixer.set_voice_volume(vol);
    }
    pub fn voice_volume(&self) -> f32 {
        self.mixer.voice_volume()
    }
    pub fn set_radio_volume(&mut self, vol: f32) {
        self.mixer.set_radio_volume(vol);
    }
    pub fn radio_volume(&self) -> f32 {
        self.mixer.radio_volume()
    }
    pub fn set_music_ducking(&mut self, duck: f32) {
        self.mixer.set_music_ducking(duck);
    }
    pub fn music_ducking(&self) -> f32 {
        self.mixer.music_ducking()
    }
    pub fn set_crossfade_secs(&mut self, secs: f32) {
        self.mixer.set_crossfade_secs(secs);
    }
    pub fn crossfade_secs(&self) -> f32 {
        self.mixer.crossfade_secs()
    }
    pub fn set_radio_mode(&mut self, radio: bool) {
        self.mixer.set_radio_mode(radio);
    }
    pub fn is_radio_mode(&self) -> bool {
        self.mixer.is_radio_mode()
    }
    pub fn is_active(&self) -> bool {
        self.mixer.is_active()
    }
    pub fn is_muted(&self) -> bool {
        self.mixer.is_muted()
    }
    pub fn toggle_mute(&mut self, window: &SdlWindow) {
        self.mixer.toggle_mute(window);
        if self.is_muted() {
            self.dialogue_page = None;
        }
    }

    pub fn play_music_track(&mut self, path: &Path, gain: f32, crossfade_secs: f32, looping: bool) {
        self.mixer.play_music_file(path, gain, crossfade_secs, looping);
    }
    pub fn fade_out_music(&mut self, crossfade_secs: f32) {
        self.mixer.fade_out_music(crossfade_secs);
    }
    pub fn start_music_file(&mut self, path: &Path, gain: f32) {
        let fade = self.mixer.crossfade_secs();
        self.mixer.play_music_file(path, gain, fade, true);
    }
    pub fn start_music_playlist(&mut self, paths: Vec<PathBuf>, gain: f32) {
        self.mixer.start_music_playlist(paths, gain);
    }
    pub fn stop_music(&mut self) {
        self.mixer.stop_music();
    }
    pub fn current_music_path(&self) -> Option<&Path> {
        self.mixer.current_music_path()
    }
    pub fn music_elapsed_secs(&self) -> Option<f32> {
        self.mixer.music_elapsed_secs()
    }
    pub fn is_music_finished(&self) -> bool {
        self.mixer.is_music_finished()
    }
    pub fn has_music_slot(&self) -> bool {
        self.mixer.has_music_slot()
    }
    pub fn current_music_track(&self) -> Option<String> {
        self.mixer
            .current_music_label()
            .map(|stem| pretty_track_name(&stem))
    }

    pub fn play_voice_clip(&mut self, clip: AudioClip, gain: f32) {
        self.active_lip_track = None;
        self.dialogue_page = None;
        self.mixer.play_voice_clip(clip, gain);
    }
    pub fn play_voice_stream(
        &mut self,
        source: Box<dyn PcmSource + Send>,
        gain: f32,
        duration_secs: Option<f32>,
    ) {
        self.active_lip_track = None;
        self.dialogue_page = None;
        self.mixer.play_voice_stream(source, gain, duration_secs);
    }
    pub fn play_ambient_voice_clip(
        &mut self,
        clip: AudioClip,
        gain_l: f32,
        gain_r: f32,
        bus: AudioBus,
    ) {
        self.mixer.play_ambient_voice_clip(clip, gain_l, gain_r, bus);
    }
    pub fn stop_ambient_voices_on_bus(&mut self, bus: AudioBus) {
        self.mixer.stop_ambient_voices_on_bus(bus);
    }
    pub fn is_ambient_voice_playing(&self) -> bool {
        self.mixer.is_ambient_voice_playing()
    }
    pub fn is_radio_dj_playing(&self) -> bool {
        self.mixer.is_radio_dj_playing()
    }
    pub fn stop_voice(&mut self) {
        self.mixer.stop_voice();
        self.dialogue_page = None;
        self.active_lip_track = None;
    }
    /// Only a naturally completed, audible dialogue page can continue to another
    /// response. A manual skip, replacement stream or muted line cancels the marker.
    pub fn play_dialogue_clip(
        &mut self,
        clip: AudioClip,
        lip: Option<LipTrack>,
        info: u32,
        number: u8,
    ) {
        self.play_voice_clip(clip, 1.0);
        if self.is_voice_playing() && !self.is_muted() {
            self.active_lip_track = lip;
            if self.master_volume() > 0.0 && self.voice_volume() > 0.0 {
                self.dialogue_page = Some((info, number));
            }
        }
    }

    pub fn take_finished_dialogue(&mut self) -> Option<(u32, u8)> {
        if self.is_voice_playing() {
            return None;
        }
        self.dialogue_page.take()
    }

    pub fn set_voice_lip_track(&mut self, track: Option<LipTrack>) {
        self.active_lip_track = track;
    }
    pub fn active_lip_track(&self) -> Option<&LipTrack> {
        self.active_lip_track.as_ref()
    }
    pub fn sample_voice_lip_pose(&self, fallback_elapsed: f32) -> LipPose {
        let Some(track) = self.active_lip_track.as_ref() else {
            return LipPose::default();
        };
        let t = self.voice_elapsed_secs().unwrap_or(fallback_elapsed);
        track.sample(t)
    }
    pub fn is_voice_playing(&self) -> bool {
        self.mixer.is_voice_playing()
    }
    pub fn voice_elapsed_secs(&self) -> Option<f32> {
        self.mixer.voice_elapsed_secs()
    }
    pub fn voice_duration_secs(&self) -> Option<f32> {
        self.mixer.voice_duration_secs()
    }

    /// Resolve a `SOUN.FNAM` path or directory prefix to a concrete VFS audio path, caching
    /// directory listings and picking a pseudo-random variant when multiple matches exist.
    pub fn resolve_vfs_sound_variant(&mut self, vfs: &Vfs, spec: &str) -> Option<String> {
        self.sound_variant(vfs, spec, None)
    }

    fn sound_variant(&mut self, vfs: &Vfs, spec: &str, emitter: Option<u64>) -> Option<String> {
        let norm = openbryo_formats::normalize_vfs_path(spec);
        if norm.is_empty() {
            return None;
        }
        let has_ext = norm.ends_with(".wav") || norm.ends_with(".ogg") || norm.ends_with(".mp3");
        if has_ext && vfs.exists(&norm) {
            return Some(norm);
        }
        if !self.prefix_cache.contains_key(&norm) {
            let list = vfs.sound_variants(&norm, usize::MAX);
            self.prefix_cache.insert(norm.clone(), list);
        }
        let count = self.prefix_cache.get(&norm)?.len();
        if count == 0 {
            return None;
        }
        // A 5 Hz position update must not restart a loop with a new random file.
        let idx = (emitter.unwrap_or_else(|| self.next_u64()) as usize) % count;
        self.prefix_cache.get(&norm).and_then(|v| v.get(idx).cloned())
    }

    /// Play a one-shot VFS WAV/OGG/MP3 (or random variant of a directory prefix).
    pub fn play_vfs_wav(&mut self, vfs: &Vfs, vfs_path: &str, gain: f32) {
        self.play_vfs_sound_random(vfs, vfs_path, gain, gain, 1.0, AudioBus::Sfx);
    }

    /// Play a stereo-panned, pitch-shifted one-shot VFS sound (supporting directory prefixes).
    pub fn play_vfs_sound_random(
        &mut self,
        vfs: &Vfs,
        spec: &str,
        gain_l: f32,
        gain_r: f32,
        rate: f32,
        bus: AudioBus,
    ) {
        if !self.mixer.is_active() || self.mixer.is_muted() || (gain_l <= 0.0005 && gain_r <= 0.0005)
        {
            return;
        }
        let Some(path) = self.resolve_vfs_sound_variant(vfs, spec) else {
            return;
        };
        self.mixer
            .play_cached_stereo(&path, gain_l, gain_r, rate, bus, || {
                vfs.read(&path)
                    .ok()
                    .and_then(|bytes| decode_audio_bytes_auto(&bytes).ok())
            });
    }

    /// Update or start a looping 3D VFS sound emitter keyed by `emitter_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_vfs_loop_emitter(
        &mut self,
        vfs: &Vfs,
        emitter_id: u64,
        spec: &str,
        gain_l: f32,
        gain_r: f32,
        rate: f32,
        bus: AudioBus,
    ) {
        if !self.mixer.is_active() || self.mixer.is_muted() {
            return;
        }
        let Some(path) = self.sound_variant(vfs, spec, Some(emitter_id)) else {
            return;
        };
        self.mixer
            .upsert_loop_emitter(emitter_id, &path, gain_l, gain_r, rate, bus, || {
                vfs.read(&path)
                    .ok()
                    .and_then(|bytes| decode_audio_bytes_auto(&bytes).ok())
            });
    }

    pub fn retain_loop_emitters<F>(&mut self, keep: F)
    where
        F: FnMut(u64) -> bool,
    {
        self.mixer.retain_loop_emitters(keep);
    }

    pub fn stop_all_loop_emitters(&mut self) {
        self.mixer.stop_all_loop_emitters();
    }

    pub fn pump(&mut self, window: &SdlWindow) {
        self.mixer.pump(window);
        if !self.mixer.is_voice_playing() {
            self.active_lip_track = None;
        }
    }

    pub fn shutdown(&mut self, window: &SdlWindow) {
        self.mixer.shutdown(window);
    }

    pub fn mix_chunk(&mut self, frames: usize) -> Vec<i16> {
        let out = self.mixer.mix_chunk(frames);
        if !self.mixer.is_voice_playing() {
            self.active_lip_track = None;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pcm16_wav(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data_bytes = (samples.len() * 2) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * (channels as u32) * 2;
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn wav_pcm16_mono_decodes_and_resamples_to_stereo_44k() {
        let src = vec![10_000i16; 160];
        let wav = make_pcm16_wav(16_000, 1, &src);
        let clip = decode_wav_pcm(&wav).unwrap();
        assert!(clip.samples.len() >= 860 && clip.samples.len() <= 900);
        assert_eq!(clip.samples[0], 10_000);
        assert_eq!(clip.samples[1], 10_000);
    }

    #[test]
    fn mixer_clamps_hot_voices_without_overflow() {
        let mut eng = AudioEngine::disabled();
        eng.mixer.push_clip_unchecked(
            AudioClip {
                samples: vec![25_000; 16],
            },
            1.0,
        );
        eng.mixer.push_clip_unchecked(
            AudioClip {
                samples: vec![25_000; 16],
            },
            1.0,
        );
        let mixed = eng.mix_chunk(8);
        assert_eq!(mixed.len(), 16);
        assert_eq!(mixed[0], i16::MAX);
        assert_eq!(eng.mixer.active_sfx_count(), 0);
    }

    #[test]
    fn loop_variant_survives_position_updates_and_other_sounds() {
        let mut engine = AudioEngine::disabled();
        let vfs = Vfs::empty();
        engine
            .prefix_cache
            .insert("amb".into(), vec!["a.ogg".into(), "b.ogg".into()]);
        let initial = engine.sound_variant(&vfs, "amb", Some(1)).unwrap();
        assert_ne!(initial, engine.sound_variant(&vfs, "amb", Some(2)).unwrap());
        for _ in 0..8 {
            let _ = engine.resolve_vfs_sound_variant(&vfs, "amb");
            assert_eq!(initial, engine.sound_variant(&vfs, "amb", Some(1)).unwrap());
        }
    }

    #[test]
    fn dialogue_continuation_only_follows_natural_completion() {
        let mut engine = AudioEngine::disabled();
        let clip = || AudioClip {
            samples: vec![4; 16],
        };
        engine.play_dialogue_clip(clip(), None, 100, 4);
        assert_eq!(engine.take_finished_dialogue(), None);
        // Simulate SDL consuming the final frames without opening a device.
        engine.mixer = OpenbryoMixer::with_device(Some(1));
        engine.play_dialogue_clip(clip(), None, 100, 4);
        engine.mix_chunk(8);
        assert_eq!(engine.take_finished_dialogue(), None);
        engine.mixer.update_queue_depth(0);
        assert_eq!(engine.take_finished_dialogue(), Some((100, 4)));
        assert_eq!(engine.take_finished_dialogue(), None);
        engine.play_dialogue_clip(clip(), None, 100, 7);
        engine.stop_voice();
        assert_eq!(engine.take_finished_dialogue(), None);
        engine.play_dialogue_clip(clip(), None, 100, 9);
        engine.play_voice_clip(clip(), 1.0);
        engine.mix_chunk(8);
        engine.mixer.update_queue_depth(0);
        assert_eq!(engine.take_finished_dialogue(), None);
    }

    #[test]
    fn delayed_or_failed_music_open_keeps_previous_track_audible() {
        struct Tone;
        impl PcmSource for Tone {
            fn read_stereo_i16(&mut self, out: &mut [i16]) -> usize {
                out.fill(1000);
                out.len()
            }
            fn is_finished(&self) -> bool {
                false
            }
            fn current_label(&self) -> Option<String> {
                None
            }
            fn set_looping(&mut self, _: bool) {}
        }
        let mut mixer = OpenbryoMixer::disabled();
        mixer.play_music_source(Box::new(Tone), 1.0, 0.0, Some("old".into()));
        for success in [false, true] {
            let (tx, receiver) = mpsc::channel();
            mixer.pending_music = Some(PendingMusic {
                receiver,
                path: "new".into(),
                fade: 0.5,
            });
            mixer.poll_pending_music();
            assert!(mixer.mix_chunk(512).iter().any(|&s| s != 0));
            let next = success.then(|| MusicSlot::new(Box::new(Tone), 1.0, 0.5));
            assert!(tx.send(next).is_ok());
            mixer.poll_pending_music();
            assert_eq!(mixer.fading_music.is_some(), success);
            assert_eq!(
                mixer.current_music_path(),
                Some(Path::new(if success { "new" } else { "old" }))
            );
            assert!(mixer.mix_chunk(512).iter().all(|&s| s > 0));
        }
    }

    #[test]
    fn audible_clock_includes_short_voice_queued_between_other_audio() {
        // No SDL calls. Simulate a pump with 200 old frames and a 100-frame line.
        let mut mixer = OpenbryoMixer::with_device(Some(1));
        mixer.push_voice_clip_unchecked(
            AudioClip {
                samples: vec![1000; 200],
            },
            1.0,
        );
        mixer.mix_chunk(64);
        mixer.update_queue_depth(264);
        assert_eq!(mixer.voice_elapsed_secs(), Some(0.0));
        mixer.mix_chunk(64);
        mixer.mix_chunk(64);
        mixer.update_queue_depth(142); // 50 remaining voice frames + 92 trailing frames
        assert!(mixer.is_voice_playing());
        assert_eq!(
            mixer.voice_elapsed_secs(),
            Some(50.0 / OUTPUT_SAMPLE_RATE as f32)
        );
        mixer.update_queue_depth(92);
        assert!(!mixer.is_voice_playing());
        assert_eq!(mixer.voice_elapsed_secs(), None);
    }

    #[test]
    fn voice_channel_replaces_without_overlap_and_rejects_bad_ogg() {
        let mut eng = AudioEngine::disabled();
        eng.mixer.push_voice_clip_unchecked(
            AudioClip {
                samples: vec![4000; 32],
            },
            1.0,
        );
        assert!(eng.is_voice_playing());
        eng.mixer.push_voice_clip_unchecked(
            AudioClip {
                samples: vec![1200; 16],
            },
            1.0,
        );
        let mixed = eng.mix_chunk(8);
        assert_eq!(mixed[0], 1200);
        assert!(!eng.is_voice_playing());
        assert!(decode_ogg_vorbis(b"not_ogg").is_err());
        assert_eq!(pretty_track_name("MUS_Big_Iron_mono"), "Big Iron");
    }

    #[test]
    fn master_and_bus_volumes_scale_mixed_output() {
        let mut eng = AudioEngine::disabled();
        eng.set_master_volume(0.5);
        eng.set_music_volume(0.25);
        eng.set_sfx_volume(0.5);
        assert!((eng.master_volume() - 0.5).abs() < 1e-4);
        assert!((eng.music_volume() - 0.25).abs() < 1e-4);
        eng.mixer.push_clip_unchecked(
            AudioClip {
                samples: vec![10_000; 16],
            },
            1.0,
        );
        let q = eng.mix_chunk(8);
        assert_eq!(q[0], 2_500);

        eng.set_master_volume(0.0);
        eng.mixer.push_clip_unchecked(
            AudioClip {
                samples: vec![10_000; 16],
            },
            1.0,
        );
        let silent = eng.mix_chunk(8);
        assert_eq!(silent[0], 0);
    }

    #[test]
    fn crossfade_gains_voice_elapsed_and_ducking() {
        let (o0, i0) = compute_crossfade_gains(0.0);
        let (om, im) = compute_crossfade_gains(0.5);
        let (o1, i1) = compute_crossfade_gains(1.0);
        assert!((o0 - 1.0).abs() < 1e-4 && i0.abs() < 1e-4);
        assert!((om * om + im * im - 1.0).abs() < 1e-4);
        assert!(o1.abs() < 1e-4 && (i1 - 1.0).abs() < 1e-4);

        let mut eng = AudioEngine::disabled();
        eng.mixer.push_voice_clip_unchecked(
            AudioClip {
                samples: vec![2000; OUTPUT_SAMPLE_RATE as usize * OUTPUT_CHANNELS],
            },
            1.0,
        );
        assert!((eng.voice_duration_secs().unwrap() - 1.0).abs() < 1e-3);
        assert!((eng.voice_elapsed_secs().unwrap() - 0.0).abs() < 1e-4);
        let _ = eng.mix_chunk(4410);
        assert!((eng.voice_elapsed_secs().unwrap() - 0.1).abs() < 1e-3);
        eng.set_music_ducking(0.35);
        for _ in 0..20 {
            let _ = eng.mix_chunk(1024);
        }
        assert!((eng.music_ducking() - 0.35).abs() < 0.05);
    }

    #[test]
    fn spatial_panning_and_attenuation_follow_fnv_axes() {
        // Yaw=0 faces +Y, right is +X.
        let (l_r, r_r) = compute_spatial_gains([0.0; 3], 0.0, [200.0, 0.0, 0.0], 50.0, 1000.0, 1.0);
        assert!(r_r > l_r * 5.0, "right emitter should pan right: L={l_r} R={r_r}");
        let (l_l, r_l) = compute_spatial_gains([0.0; 3], 0.0, [-200.0, 0.0, 0.0], 50.0, 1000.0, 1.0);
        assert!(l_l > r_l * 5.0, "left emitter should pan left: L={l_l} R={r_l}");
        let (l_f, r_f) = compute_spatial_gains([0.0; 3], 0.0, [0.0, 200.0, 0.0], 50.0, 1000.0, 1.0);
        assert!((l_f - r_f).abs() < 1e-4, "front emitter should center: L={l_f} R={r_f}");
        let (l_far, r_far) =
            compute_spatial_gains([0.0; 3], 0.0, [1500.0, 0.0, 0.0], 50.0, 1000.0, 1.0);
        assert_eq!((l_far, r_far), (0.0, 0.0));
        // Close-range bleed keeps opposite ear >= 0.1
        let (l_c, r_c) = compute_spatial_gains([0.0; 3], 0.0, [50.0, 0.0, 0.0], 200.0, 1000.0, 1.0);
        assert!(r_c > l_c && l_c >= 0.15, "close bleed expected: L={l_c} R={r_c}");
    }

    #[test]
    fn loop_emitter_continuity_and_lru_eviction_and_ambient_bark() {
        let mut mixer = OpenbryoMixer::disabled();
        // LRU cache with 64-byte cap (32 i16 samples)
        mixer.set_max_cache_bytes(64);
        let a = mixer
            .get_or_load_clip("a", || Some(AudioClip { samples: vec![1; 16] }))
            .unwrap();
        let _b = mixer
            .get_or_load_clip("b", || Some(AudioClip { samples: vec![2; 16] }))
            .unwrap();
        assert_eq!(mixer.cache_len(), 2);
        // Touch "a" so "b" is LRU
        let a2 = mixer.get_or_load_clip("a", || None).unwrap();
        assert!(Arc::ptr_eq(&a, &a2));
        // Insert "c" -> evicts "b"
        let _c = mixer
            .get_or_load_clip("c", || Some(AudioClip { samples: vec![3; 16] }))
            .unwrap();
        assert_eq!(mixer.cache_len(), 2);
        assert!(mixer.clip_cache.contains_key("a"));
        assert!(!mixer.clip_cache.contains_key("b"));
        assert!(mixer.clip_cache.contains_key("c"));

        // Looping emitter continuity across gain updates
        mixer.set_max_cache_bytes(MAX_CLIP_CACHE_BYTES);
        mixer.upsert_loop_emitter_unchecked(42, "loop1", 0.5, 0.5, 1.0, AudioBus::Sfx, || {
            Some(AudioClip { samples: vec![1000; 2000] })
        });
        let _ = mixer.mix_chunk(256);
        let c1 = mixer.loop_emitter_cursor(42).unwrap();
        assert!(c1 >= 256.0 && c1 < 257.0);
        mixer.upsert_loop_emitter_unchecked(42, "loop1", 0.9, 0.2, 1.0, AudioBus::Sfx, || {
            panic!("should reuse cached emitter without reloading");
        });
        assert!((mixer.loop_emitter_cursor(42).unwrap() - c1).abs() < 1e-6);

        // Ambient bark does NOT stop primary dialogue voice
        mixer.push_voice_clip_unchecked(AudioClip { samples: vec![2000; 4000] }, 1.0);
        mixer.push_ambient_voice_unchecked(
            AudioClip { samples: vec![1000; 2000] },
            0.5,
            0.8,
            AudioBus::Voice,
        );
        assert!(mixer.is_voice_playing());
        assert_eq!(mixer.active_ambient_voice_count(), 1);
        let _ = mixer.mix_chunk(100);
        assert!(mixer.is_voice_playing());
        assert_eq!(mixer.active_ambient_voice_count(), 1);
    }
}
