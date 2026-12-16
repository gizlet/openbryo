//! Pure-Rust SDL2 audio mixer with zero-dependency WAV PCM decoding and streaming MP3 playback.

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use openbryo_formats::bsa::Vfs;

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

struct MusicStream {
    reader: nanomp3::Reader<BufReader<File>, i16>,
    sample_rate: u32,
    channels: usize,
    pending: Vec<i16>,
    pending_pos: usize,
    gain: f32,
}

impl MusicStream {
    fn open(path: &Path, gain: f32) -> Option<Self> {
        let file = File::open(path).ok()?;
        let reader = nanomp3::Reader::<_, i16>::new(BufReader::new(file)).ok()?;
        let sample_rate = reader.sample_rate().max(8000);
        let channels = reader.channels()?.num() as usize;
        Some(Self {
            reader,
            sample_rate,
            channels: channels.clamp(1, 2),
            pending: Vec::new(),
            pending_pos: 0,
            gain,
        })
    }

    fn mix_into(&mut self, accum: &mut [i32]) {
        let mut out_idx = 0usize;
        while out_idx < accum.len() {
            if self.pending_pos >= self.pending.len() {
                let mut raw = [0i16; 4096];
                let n = match self.reader.read(&mut raw) {
                    Ok(0) => {
                        let _ = self.reader.seek(0);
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
            for k in 0..avail {
                let s = (self.pending[self.pending_pos + k] as f32 * self.gain) as i32;
                accum[out_idx + k] += s;
            }
            self.pending_pos += avail;
            out_idx += avail;
        }
    }
}

/// Non-blocking SDL2 software mixer. Gracefully acts as a no-op if disabled or headless.
pub struct AudioEngine {
    device: Option<u32>,
    muted: bool,
    clip_cache: HashMap<String, Option<AudioClip>>,
    voices: Vec<ActiveVoice>,
    music: Option<MusicStream>,
}

impl AudioEngine {
    pub fn disabled() -> Self {
        Self {
            device: None,
            muted: false,
            clip_cache: HashMap::new(),
            voices: Vec::new(),
            music: None,
        }
    }

    pub fn try_open(window: &SdlWindow) -> Self {
        let device = window.open_audio_device(OUTPUT_SAMPLE_RATE as i32, OUTPUT_CHANNELS as u8, 2048);
        Self {
            device,
            muted: false,
            clip_cache: HashMap::new(),
            voices: Vec::new(),
            music: None,
        }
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

    /// Start looping a loose MP3 music track from disk (e.g. `Data/Music/LOC/DesertExploration/...`).
    pub fn start_music_file(&mut self, path: &Path, gain: f32) {
        if self.device.is_none() {
            return;
        }
        self.music = MusicStream::open(path, gain.clamp(0.0, 1.0));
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
            return;
        }

        // Fill up to ~160 ms of queued audio without blocking.
        while window.queued_audio_bytes(dev) < TARGET_QUEUED_BYTES {
            if self.voices.is_empty() && self.music.is_none() {
                break;
            }
            let buf = self.mix_chunk(MIX_FRAMES_PER_CHUNK);
            if buf.is_empty() {
                break;
            }
            window.queue_audio(dev, &buf);
        }
    }

    fn mix_chunk(&mut self, frames: usize) -> Vec<i16> {
        let total = frames * OUTPUT_CHANNELS;
        let mut accum = vec![0i32; total];

        if let Some(music) = &mut self.music {
            music.mix_into(&mut accum);
        }

        self.voices.retain_mut(|v| {
            let avail = (v.samples.len().saturating_sub(v.cursor)).min(total);
            for i in 0..avail {
                accum[i] += (v.samples[v.cursor + i] as f32 * v.gain) as i32;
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
}
