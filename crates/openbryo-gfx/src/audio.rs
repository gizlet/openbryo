//! Pure-Rust SDL2 audio mixer with zero-dependency WAV PCM decoding, pure-Rust Ogg Vorbis
//! voice-acting playback (`lewton`), and streaming MP3 / Mojave Radio playlist playback.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::lip::{LipPose, LipTrack};

use crate::sdl::SdlWindow;

pub const OUTPUT_SAMPLE_RATE: u32 = 44_100;
const OUTPUT_CHANNELS: usize = 2;
/// Target queued audio cushion (~160 ms of 44.1 kHz stereo S16 = ~28 KiB).
const TARGET_QUEUED_BYTES: u32 = (OUTPUT_SAMPLE_RATE as u32) * (OUTPUT_CHANNELS as u32) * 2 / 6;
const MIX_FRAMES_PER_CHUNK: usize = 1024;

/// Decoded PCM clip normalized to `OUTPUT_SAMPLE_RATE` stereo `i16`.
#[derive(Clone, Debug)]
pub struct AudioClip {
    pub samples: Vec<i16>,
}

impl AudioClip {
    /// Duration of this stereo 44.1 kHz clip in seconds.
    pub fn duration_secs(&self) -> f32 {
        (self.samples.len() / OUTPUT_CHANNELS) as f32 / (OUTPUT_SAMPLE_RATE as f32)
    }
}

/// Equal-power cosine crossfade gains `(outgoing_gain, incoming_gain)` for normalized progress `t in [0, 1]`.
pub fn compute_crossfade_gains(t: f32) -> (f32, f32) {
    let u = t.clamp(0.0, 1.0);
    let angle = u * std::f32::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}

/// Pure-Rust RIFF/WAVE PCM decoder (8/16/24-bit uncompressed PCM, 1 or 2 channels),
/// resampled to 44.1 kHz stereo `i16`.
pub fn decode_wav_pcm(bytes: &[u8]) -> Result<AudioClip, String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("invalid WAV header".into());
    }

    let mut pos = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut pcm_data: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let chunk_len =
            u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize;
        pos += 8;
        let end = pos.saturating_add(chunk_len).min(bytes.len());
        let chunk = &bytes[pos..end];

        if id == b"fmt " && chunk.len() >= 16 {
            audio_format = u16::from_le_bytes([chunk[0], chunk[1]]);
            channels = u16::from_le_bytes([chunk[2], chunk[3]]);
            sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            bits_per_sample = u16::from_le_bytes([chunk[14], chunk[15]]);
        } else if id == b"data" {
            pcm_data = Some(chunk);
        }

        // RIFF chunks are word-aligned (padded to even byte size).
        pos = end + (chunk_len & 1);
    }

    if audio_format != 1 {
        return Err(format!("unsupported WAV format tag {audio_format} (expected PCM=1)"));
    }
    if channels == 0 || channels > 2 || sample_rate == 0 {
        return Err(format!(
            "unsupported WAV channels={channels} sample_rate={sample_rate}"
        ));
    }
    let data = pcm_data.ok_or_else(|| "WAV missing data chunk".to_string())?;

    let mut src_stereo: Vec<i16> = Vec::new();
    match bits_per_sample {
        8 => {
            let step = channels as usize;
            let frames = data.len() / step;
            src_stereo.reserve(frames * 2);
            for f in 0..frames {
                let l = ((data[f * step] as i16) - 128) << 8;
                let r = if channels == 2 {
                    ((data[f * step + 1] as i16) - 128) << 8
                } else {
                    l
                };
                src_stereo.push(l);
                src_stereo.push(r);
            }
        }
        16 => {
            let step = (channels as usize) * 2;
            let frames = data.len() / step;
            src_stereo.reserve(frames * 2);
            for f in 0..frames {
                let o = f * step;
                let l = i16::from_le_bytes([data[o], data[o + 1]]);
                let r = if channels == 2 {
                    i16::from_le_bytes([data[o + 2], data[o + 3]])
                } else {
                    l
                };
                src_stereo.push(l);
                src_stereo.push(r);
            }
        }
        24 => {
            let step = (channels as usize) * 3;
            let frames = data.len() / step;
            src_stereo.reserve(frames * 2);
            for f in 0..frames {
                let o = f * step;
                let l = i16::from_le_bytes([data[o + 1], data[o + 2]]);
                let r = if channels == 2 {
                    i16::from_le_bytes([data[o + 4], data[o + 5]])
                } else {
                    l
                };
                src_stereo.push(l);
                src_stereo.push(r);
            }
        }
        _ => return Err(format!("unsupported WAV bit depth {bits_per_sample}")),
    }

    let samples = resample_stereo(&src_stereo, sample_rate, OUTPUT_SAMPLE_RATE);
    Ok(AudioClip { samples })
}

/// Pure-Rust Ogg Vorbis decoder (`lewton`) normalizing Fallout New Vegas `.ogg` voice clips
/// to `OUTPUT_SAMPLE_RATE` stereo `i16`.
pub fn decode_ogg_vorbis(bytes: &[u8]) -> Result<AudioClip, String> {
    if bytes.len() < 4 || &bytes[0..4] != b"OggS" {
        return Err("invalid OggS header".into());
    }
    let mut reader = lewton::inside_ogg::OggStreamReader::new(Cursor::new(bytes))
        .map_err(|e| format!("ogg vorbis header error: {e}"))?;
    let sample_rate = reader.ident_hdr.audio_sample_rate.max(8000);
    let channels = (reader.ident_hdr.audio_channels as usize).max(1);

    let mut src_stereo: Vec<i16> = Vec::new();
    while let Some(pck) = reader
        .read_dec_packet_itl()
        .map_err(|e| format!("ogg vorbis decode error: {e}"))?
    {
        if pck.is_empty() {
            continue;
        }
        if channels == 1 {
            src_stereo.reserve(pck.len() * 2);
            for s in pck {
                src_stereo.push(s);
                src_stereo.push(s);
            }
        } else {
            let frames = pck.len() / channels;
            src_stereo.reserve(frames * 2);
            for f in 0..frames {
                let o = f * channels;
                src_stereo.push(pck[o]);
                src_stereo.push(pck[o + 1]);
            }
        }
    }

    let samples = resample_stereo(&src_stereo, sample_rate, OUTPUT_SAMPLE_RATE);
    Ok(AudioClip { samples })
}

/// Auto-detect and decode Ogg Vorbis (`OggS`) or WAV (`RIFF`) voice/SFX bytes into 44.1 kHz stereo PCM.
pub fn decode_audio_auto(bytes: &[u8]) -> Result<AudioClip, String> {
    if bytes.len() >= 4 && &bytes[0..4] == b"OggS" {
        decode_ogg_vorbis(bytes)
    } else if bytes.len() >= 4 && &bytes[0..4] == b"RIFF" {
        decode_wav_pcm(bytes)
    } else {
        Err("unrecognized audio header (expected OggS or RIFF)".into())
    }
}

/// Linear-interpolation stereo resampler (`interleaved [L, R, L, R, ...]`).
pub fn resample_stereo(src: &[i16], src_rate: u32, dst_rate: u32) -> Vec<i16> {
    let src_frames = src.len() / 2;
    if src_frames == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return src.to_vec();
    }
    let dst_frames = (((src_frames as u64) * (dst_rate as u64)) / (src_rate as u64)).max(1) as usize;
    let ratio = (src_rate as f64) / (dst_rate as f64);
    let mut out = Vec::with_capacity(dst_frames * 2);
    for i in 0..dst_frames {
        let pos = (i as f64) * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - idx0 as f64) as f32;
        let l0 = src[idx0 * 2] as f32;
        let r0 = src[idx0 * 2 + 1] as f32;
        let l1 = src[idx1 * 2] as f32;
        let r1 = src[idx1 * 2 + 1] as f32;
        out.push((l0 + (l1 - l0) * frac).round().clamp(-32768.0, 32767.0) as i16);
        out.push((r0 + (r1 - r0) * frac).round().clamp(-32768.0, 32767.0) as i16);
    }
    out
}

struct ActiveVoice {
    samples: Vec<i16>,
    cursor: usize,
    gain: f32,
}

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

/// Probe an MP3 file using pure-Rust `nanomp3`, verifying that it opens and decodes PCM samples.
/// Returns `(sample_rate, channels, initial_pcm_samples)`.
pub fn probe_mp3_file(path: &Path) -> Result<(u32, usize, usize), String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut reader = nanomp3::Reader::<_, i16>::new(BufReader::new(file))
        .map_err(|e| format!("nanomp3 open {}: {e:?}", path.display()))?;
    let sr = reader.sample_rate().max(8000);
    let ch = reader
        .channels()
        .map(|c| c.num() as usize)
        .unwrap_or(2)
        .clamp(1, 2);
    let mut buf = [0i16; 2048];
    let n = reader
        .read(&mut buf)
        .map_err(|e| format!("nanomp3 read {}: {e:?}", path.display()))?;
    Ok((sr, ch, n))
}

struct MusicStream {
    tracks: Vec<PathBuf>,
    track_idx: usize,
    reader: nanomp3::Reader<BufReader<File>, i16>,
    sample_rate: u32,
    channels: usize,
    pending: Vec<i16>,
    pending_pos: usize,
    gain: f32,
    /// Whether playback wraps/loops when reaching the end of the playlist (`false` for one-shot stingers).
    looping: bool,
    /// True once a non-looping stream has reached EOF.
    finished: bool,
    /// Smooth fade-in progress (`0.0..=1.0`) to prevent abrupt pops on track transitions.
    fade_in: f32,
    /// Fade-in duration in seconds.
    fade_in_secs: f32,
}

impl MusicStream {
    fn open_single(path: &Path) -> Option<(nanomp3::Reader<BufReader<File>, i16>, u32, usize)> {
        let file = File::open(path).ok()?;
        let reader = nanomp3::Reader::<_, i16>::new(BufReader::new(file)).ok()?;
        let sample_rate = reader.sample_rate().max(8000);
        let channels = reader.channels()?.num() as usize;
        Some((reader, sample_rate, channels.clamp(1, 2)))
    }

    fn open_playlist_ex(tracks: Vec<PathBuf>, gain: f32, looping: bool, fade_in_secs: f32) -> Option<Self> {
        let tracks: Vec<PathBuf> = tracks.into_iter().filter(|p| p.is_file()).collect();
        if tracks.is_empty() {
            return None;
        }
        for (idx, p) in tracks.iter().enumerate() {
            if let Some((reader, sample_rate, channels)) = Self::open_single(p) {
                return Some(Self {
                    tracks,
                    track_idx: idx,
                    reader,
                    sample_rate,
                    channels,
                    pending: Vec::new(),
                    pending_pos: 0,
                    gain,
                    looping,
                    finished: false,
                    fade_in: if fade_in_secs <= 0.001 { 1.0 } else { 0.0 },
                    fade_in_secs: fade_in_secs.max(0.01),
                });
            }
        }
        None
    }

    fn open_playlist(tracks: Vec<PathBuf>, gain: f32) -> Option<Self> {
        Self::open_playlist_ex(tracks, gain, true, 0.55)
    }

    fn current_track_name(&self) -> Option<String> {
        let path = self.tracks.get(self.track_idx)?;
        let stem = path.file_stem()?.to_str()?;
        Some(pretty_track_name(stem))
    }

    fn advance_track(&mut self) -> bool {
        if !self.looping && self.track_idx + 1 >= self.tracks.len() {
            self.finished = true;
            return false;
        }
        if self.tracks.len() <= 1 {
            return self.reader.seek(0).is_ok();
        }
        for step in 1..=self.tracks.len() {
            let next_idx = (self.track_idx + step) % self.tracks.len();
            if !self.looping && next_idx <= self.track_idx {
                self.finished = true;
                return false;
            }
            if let Some((reader, sr, ch)) = Self::open_single(&self.tracks[next_idx]) {
                self.track_idx = next_idx;
                self.reader = reader;
                self.sample_rate = sr;
                self.channels = ch;
                return true;
            }
        }
        self.finished = true;
        false
    }

    fn mix_into(&mut self, accum: &mut [i32], extra_gain: f32) {
        if self.finished {
            return;
        }
        let mut out_idx = 0usize;
        let fade_step = 1.0 / (OUTPUT_SAMPLE_RATE as f32 * self.fade_in_secs.max(0.01) * OUTPUT_CHANNELS as f32);
        while out_idx < accum.len() {
            if self.pending_pos >= self.pending.len() {
                let mut raw = [0i16; 4096];
                let n = match self.reader.read(&mut raw) {
                    Ok(0) => {
                        if !self.advance_track() {
                            break;
                        }
                        match self.reader.read(&mut raw) {
                            Ok(m) if m > 0 => m,
                            _ => break,
                        }
                    }
                    Ok(n) => n,
                    Err(_) => break,
                };
                let stereo = if self.channels == 1 {
                    let mut st = Vec::with_capacity(n * 2);
                    for &s in &raw[..n] {
                        st.push(s);
                        st.push(s);
                    }
                    st
                } else {
                    raw[..n].to_vec()
                };
                self.pending = resample_stereo(&stereo, self.sample_rate, OUTPUT_SAMPLE_RATE);
                self.pending_pos = 0;
                if self.pending.is_empty() {
                    break;
                }
            }
            let avail = (self.pending.len() - self.pending_pos).min(accum.len() - out_idx);
            let base_gain = self.gain * extra_gain;
            for k in 0..avail {
                self.fade_in = (self.fade_in + fade_step).min(1.0);
                let s = (self.pending[self.pending_pos + k] as f32 * base_gain * self.fade_in) as i32;
                accum[out_idx + k] += s;
            }
            self.pending_pos += avail;
            out_idx += avail;
        }
    }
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

/// Non-blocking SDL2 software mixer with smooth dual-stream music crossfading and incremental
/// pure-Rust MP3 streaming (`nanomp3`). Gracefully acts as a no-op if disabled or headless.
pub struct AudioEngine {
    device: Option<u32>,
    muted: bool,
    master_volume: f32,
    music_volume: f32,
    /// Current smoothly slewed external music ducking multiplier (`0.0..=1.0`).
    music_ducking: f32,
    /// Target external music ducking multiplier (`0.0..=1.0`, set by `MusicDirector`).
    music_target_ducking: f32,
    /// Default crossfade duration in seconds for music transitions.
    crossfade_secs: f32,
    clip_cache: HashMap<String, Option<AudioClip>>,
    voices: Vec<ActiveVoice>,
    dialogue_voice: Option<ActiveVoice>,
    music: Option<MusicStream>,
    /// Outgoing music stream fading out smoothly during a crossfade.
    fading_music: Option<(MusicStream, f32, f32)>,
    /// Non-blocking background stream opener so starting a 4 MB MP3 never stalls the 60 FPS loop.
    pending_music: Option<Receiver<Option<MusicStream>>>,
    /// Requested active track path (set immediately for duplicate suppression & headless checks).
    active_music_path: Option<PathBuf>,
    /// Active lip-sync curve synchronized with the currently playing dialogue/bark/SayTo voice.
    active_lip_track: Option<LipTrack>,
}

impl AudioEngine {
    pub fn disabled() -> Self {
        Self {
            device: None,
            muted: false,
            master_volume: 1.0,
            music_volume: 0.8,
            music_ducking: 1.0,
            music_target_ducking: 1.0,
            crossfade_secs: 1.2,
            clip_cache: HashMap::new(),
            voices: Vec::new(),
            dialogue_voice: None,
            music: None,
            fading_music: None,
            pending_music: None,
            active_music_path: None,
            active_lip_track: None,
        }
    }

    pub fn try_open(window: &SdlWindow) -> Self {
        let device = window.open_audio_device(OUTPUT_SAMPLE_RATE as i32, OUTPUT_CHANNELS as u8, 2048);
        Self {
            device,
            muted: false,
            master_volume: 1.0,
            music_volume: 0.8,
            music_ducking: 1.0,
            music_target_ducking: 1.0,
            crossfade_secs: 1.2,
            clip_cache: HashMap::new(),
            voices: Vec::new(),
            dialogue_voice: None,
            music: None,
            fading_music: None,
            pending_music: None,
            active_music_path: None,
            active_lip_track: None,
        }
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

    /// Set the target music ducking multiplier (`0.0..=1.0`), smoothly slewed inside the mixer.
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

    /// Transition smoothly to a background music track on disk using a non-blocking background
    /// file opener and equal-power crossfade (`crossfade_secs`). Skips reopen if `path` is already playing.
    pub fn play_music_track(&mut self, path: &Path, gain: f32, crossfade_secs: f32, looping: bool) {
        let gain = gain.clamp(0.0, 1.0);
        let fade = crossfade_secs.clamp(0.0, 8.0);
        if self.active_music_path.as_deref() == Some(path)
            && (self.music.as_ref().map(|m| !m.finished).unwrap_or(false)
                || self.pending_music.is_some())
        {
            if let Some(m) = &mut self.music {
                m.gain = gain;
                m.looping = looping;
            }
            return;
        }
        self.active_music_path = Some(path.to_path_buf());
        self.pending_music = None;
        if let Some(prev) = self.music.take() {
            if fade > 0.02 && !prev.finished {
                self.fading_music = Some((prev, 0.0, fade));
            }
        }
        if self.device.is_none() || !path.is_file() {
            return;
        }
        let owned = path.to_path_buf();
        let (tx, rx) = mpsc::channel();
        self.pending_music = Some(rx);
        let _ = std::thread::Builder::new()
            .name("openbryo-music-open".into())
            .spawn(move || {
                let stream = MusicStream::open_playlist_ex(vec![owned], gain, looping, fade.max(0.15));
                let _ = tx.send(stream);
            });
    }

    /// Smoothly fade out the currently playing music stream over `crossfade_secs`.
    pub fn fade_out_music(&mut self, crossfade_secs: f32) {
        self.active_music_path = None;
        self.pending_music = None;
        let fade = crossfade_secs.clamp(0.0, 8.0);
        if let Some(prev) = self.music.take() {
            if fade > 0.02 && !prev.finished {
                self.fading_music = Some((prev, 0.0, fade));
            }
        }
    }

    /// Start looping a loose MP3 music track from disk (e.g. `Data/Music/LOC/DesertExploration/...`).
    pub fn start_music_file(&mut self, path: &Path, gain: f32) {
        let fade = self.crossfade_secs;
        self.play_music_track(path, gain, fade, true);
    }

    /// Start looping a playlist of MP3 tracks (e.g. Mojave Music Radio).
    pub fn start_music_playlist(&mut self, paths: Vec<PathBuf>, gain: f32) {
        self.active_music_path = None;
        self.pending_music = None;
        if let Some(prev) = self.music.take() {
            if self.crossfade_secs > 0.02 && !prev.finished {
                self.fading_music = Some((prev, 0.0, self.crossfade_secs.min(0.8)));
            }
        }
        if self.device.is_none() {
            return;
        }
        self.music = MusicStream::open_playlist(paths, gain.clamp(0.0, 1.0));
    }

    pub fn stop_music(&mut self) {
        self.music = None;
        self.fading_music = None;
        self.pending_music = None;
        self.active_music_path = None;
    }

    pub fn current_music_path(&self) -> Option<&Path> {
        self.active_music_path.as_deref()
    }

    /// Returns `true` when a non-looping music track (e.g. scripted stinger) finished playback.
    pub fn is_music_finished(&self) -> bool {
        if self.pending_music.is_some() {
            return false;
        }
        self.music.as_ref().map(|m| m.finished).unwrap_or(false)
    }

    pub fn current_music_track(&self) -> Option<String> {
        self.music.as_ref().and_then(MusicStream::current_track_name)
    }

    /// Play a decoded NPC dialogue voice clip on the dedicated voice channel (stops any previous line).
    pub fn play_voice_clip(&mut self, clip: AudioClip, gain: f32) {
        if self.device.is_none() || self.muted || clip.samples.is_empty() {
            return;
        }
        self.dialogue_voice = Some(ActiveVoice {
            samples: clip.samples,
            cursor: 0,
            gain: gain.clamp(0.0, 1.5),
        });
    }

    /// Stop any active NPC dialogue voice line immediately (e.g. on page advance or dialogue exit).
    pub fn stop_voice(&mut self) {
        self.dialogue_voice = None;
        self.active_lip_track = None;
    }

    /// Attach a decoded `.lip` (or PCM-envelope) track synchronized to the active voice line.
    pub fn set_voice_lip_track(&mut self, track: Option<LipTrack>) {
        self.active_lip_track = track;
    }

    /// Return the currently attached voice [`LipTrack`], if any.
    pub fn active_lip_track(&self) -> Option<&LipTrack> {
        self.active_lip_track.as_ref()
    }

    /// Sample the active voice's [`LipPose`] at live playback elapsed time (or `fallback_elapsed`
    /// when running headless without an SDL2 audio device).
    pub fn sample_voice_lip_pose(&self, fallback_elapsed: f32) -> LipPose {
        let Some(track) = self.active_lip_track.as_ref() else {
            return LipPose::default();
        };
        let t = self.voice_elapsed_secs().unwrap_or(fallback_elapsed);
        track.sample(t)
    }

    pub fn is_voice_playing(&self) -> bool {
        self.dialogue_voice.is_some()
    }

    /// Elapsed playback time in seconds for the currently playing dialogue voice clip.
    pub fn voice_elapsed_secs(&self) -> Option<f32> {
        let dv = self.dialogue_voice.as_ref()?;
        Some((dv.cursor / OUTPUT_CHANNELS) as f32 / (OUTPUT_SAMPLE_RATE as f32))
    }

    /// Total duration in seconds for the currently playing dialogue voice clip.
    pub fn voice_duration_secs(&self) -> Option<f32> {
        let dv = self.dialogue_voice.as_ref()?;
        Some((dv.samples.len() / OUTPUT_CHANNELS) as f32 / (OUTPUT_SAMPLE_RATE as f32))
    }

    /// Play a one-shot `.wav` clip from the VFS (cached after first decode).
    pub fn play_vfs_wav(&mut self, vfs: &Vfs, vfs_path: &str, gain: f32) {
        if self.device.is_none() || self.muted {
            return;
        }
        if !self.clip_cache.contains_key(vfs_path) {
            let decoded = vfs
                .read(vfs_path)
                .ok()
                .and_then(|bytes| decode_wav_pcm(&bytes).ok());
            self.clip_cache.insert(vfs_path.to_string(), decoded);
        }
        if let Some(Some(clip)) = self.clip_cache.get(vfs_path) {
            if self.voices.len() < 8 {
                self.voices.push(ActiveVoice {
                    samples: clip.samples.clone(),
                    cursor: 0,
                    gain: gain.clamp(0.0, 1.5),
                });
            }
        }
    }

    /// Pump mixed audio into SDL2's playback queue (call once per frame).
    pub fn pump(&mut self, window: &SdlWindow) {
        let Some(dev) = self.device else {
            return;
        };
        if self.muted {
            self.voices.clear();
            self.dialogue_voice = None;
            return;
        }

        self.poll_pending_music();
        // Fill up to ~160 ms of queued audio without blocking.
        while window.queued_audio_bytes(dev) < TARGET_QUEUED_BYTES {
            if self.voices.is_empty()
                && self.dialogue_voice.is_none()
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
    }

    fn poll_pending_music(&mut self) {
        if let Some(rx) = &self.pending_music {
            match rx.try_recv() {
                Ok(stream) => {
                    self.music = stream;
                    self.pending_music = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending_music = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn mix_chunk(&mut self, frames: usize) -> Vec<i16> {
        let total = frames * OUTPUT_CHANNELS;
        let mut accum = vec![0i32; total];
        let master = self.master_volume.clamp(0.0, 1.0);
        let chunk_secs = (frames as f32) / (OUTPUT_SAMPLE_RATE as f32);

        // Smoothly slew external music ducking (~0.25s attack/release) and combine with voice ducking.
        let slew = (chunk_secs * 6.0).clamp(0.0, 1.0);
        self.music_ducking += (self.music_target_ducking - self.music_ducking) * slew;
        let voice_duck = if self.dialogue_voice.is_some() { 0.35 } else { 1.0 };
        let eff_duck = self.music_ducking.clamp(0.0, 1.0).min(voice_duck);
        let music_scale = master * self.music_volume.clamp(0.0, 1.0) * eff_duck;

        if let Some((mut out_stream, mut elapsed, dur)) = self.fading_music.take() {
            let t = (elapsed / dur.max(0.01)).clamp(0.0, 1.0);
            let (out_gain, _) = compute_crossfade_gains(t);
            if out_gain > 0.004 && !out_stream.finished {
                out_stream.mix_into(&mut accum, music_scale * out_gain);
                elapsed += chunk_secs;
                if elapsed < dur && !out_stream.finished {
                    self.fading_music = Some((out_stream, elapsed, dur));
                }
            }
        }
        if let Some(music) = &mut self.music {
            music.mix_into(&mut accum, music_scale);
        }

        if let Some(dv) = &mut self.dialogue_voice {
            let avail = (dv.samples.len().saturating_sub(dv.cursor)).min(total);
            let gain = dv.gain * master;
            for i in 0..avail {
                accum[i] += (dv.samples[dv.cursor + i] as f32 * gain) as i32;
            }
            dv.cursor += avail;
            if dv.cursor >= dv.samples.len() {
                self.dialogue_voice = None;
                self.active_lip_track = None;
            }
        }

        self.voices.retain_mut(|v| {
            let avail = (v.samples.len().saturating_sub(v.cursor)).min(total);
            let gain = v.gain * master;
            for i in 0..avail {
                accum[i] += (v.samples[v.cursor + i] as f32 * gain) as i32;
            }
            v.cursor += avail;
            v.cursor < v.samples.len()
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
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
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
        let src = vec![10_000i16; 160]; // 10 ms at 16 kHz mono
        let wav = make_pcm16_wav(16_000, 1, &src);
        let clip = decode_wav_pcm(&wav).unwrap();
        // ~441 stereo frames = ~882 samples
        assert!(clip.samples.len() >= 860 && clip.samples.len() <= 900);
        assert_eq!(clip.samples[0], 10_000);
        assert_eq!(clip.samples[1], 10_000);
    }

    #[test]
    fn mixer_clamps_hot_voices_without_overflow() {
        let mut eng = AudioEngine::disabled();
        eng.voices.push(ActiveVoice {
            samples: vec![25_000; 16],
            cursor: 0,
            gain: 1.0,
        });
        eng.voices.push(ActiveVoice {
            samples: vec![25_000; 16],
            cursor: 0,
            gain: 1.0,
        });
        let mixed = eng.mix_chunk(8);
        assert_eq!(mixed.len(), 16);
        assert_eq!(mixed[0], i16::MAX);
        assert!(eng.voices.is_empty());
    }

    #[test]
    fn voice_channel_replaces_without_overlap_and_rejects_bad_ogg() {
        let mut eng = AudioEngine::disabled();
        eng.dialogue_voice = Some(ActiveVoice {
            samples: vec![4000; 32],
            cursor: 0,
            gain: 1.0,
        });
        assert!(eng.is_voice_playing());
        // Replacing stops old clip immediately
        eng.dialogue_voice = Some(ActiveVoice {
            samples: vec![1200; 16],
            cursor: 0,
            gain: 1.0,
        });
        let mixed = eng.mix_chunk(8);
        assert_eq!(mixed[0], 1200);
        assert!(!eng.is_voice_playing());
        assert!(decode_ogg_vorbis(b"not_ogg").is_err());
        assert_eq!(pretty_track_name("MUS_Big_Iron_mono"), "Big Iron");
    }

    #[test]
    fn master_and_music_volume_scale_mixed_output() {
        let mut eng = AudioEngine::disabled();
        eng.set_master_volume(0.5);
        eng.set_music_volume(0.25);
        assert!((eng.master_volume() - 0.5).abs() < 1e-4);
        assert!((eng.music_volume() - 0.25).abs() < 1e-4);
        eng.voices.push(ActiveVoice {
            samples: vec![10_000; 16],
            cursor: 0,
            gain: 1.0,
        });
        let half = eng.mix_chunk(8);
        assert_eq!(half[0], 5_000);

        eng.set_master_volume(0.0);
        eng.voices.push(ActiveVoice {
            samples: vec![10_000; 16],
            cursor: 0,
            gain: 1.0,
        });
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
        eng.dialogue_voice = Some(ActiveVoice {
            samples: vec![2000; OUTPUT_SAMPLE_RATE as usize * OUTPUT_CHANNELS],
            cursor: 0,
            gain: 1.0,
        });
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
}
