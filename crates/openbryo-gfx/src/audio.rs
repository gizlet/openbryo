//! Fallout New Vegas audio wrapper over [`game_kit_host::audio`], adding
//! `RadioStation`, `.lip` lip-sync tracking, `Vfs` `.wav` lookup, and `MUS_*`
//! track-name formatting while keeping the software mixer in `game-kit-host`.

use std::path::{Path, PathBuf};

use game_kit_host::audio::AudioMixer;
use openbryo_formats::bsa::Vfs;
use openbryo_formats::lip::{LipPose, LipTrack};

pub use game_kit_host::audio::{
    compute_crossfade_gains, decode_audio_auto, decode_ogg_vorbis, decode_wav_pcm, probe_mp3_file,
    resample_stereo, AudioClip, OUTPUT_SAMPLE_RATE,
};

use crate::sdl::SdlWindow;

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

/// Non-blocking SDL2 software mixer paired with Gamebryo `.lip` lip-sync tracking.
pub struct AudioEngine {
    mixer: AudioMixer,
    active_lip_track: Option<LipTrack>,
}

impl AudioEngine {
    pub fn disabled() -> Self {
        Self {
            mixer: AudioMixer::disabled(),
            active_lip_track: None,
        }
    }

    pub fn try_open(window: &SdlWindow) -> Self {
        Self {
            mixer: AudioMixer::try_open(window),
            active_lip_track: None,
        }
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

    pub fn is_active(&self) -> bool {
        self.mixer.is_active()
    }

    pub fn is_muted(&self) -> bool {
        self.mixer.is_muted()
    }

    pub fn toggle_mute(&mut self, window: &SdlWindow) {
        self.mixer.toggle_mute(window);
    }

    pub fn play_music_track(&mut self, path: &Path, gain: f32, crossfade_secs: f32, looping: bool) {
        self.mixer
            .play_music_file(path, gain, crossfade_secs, looping);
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

    pub fn is_music_finished(&self) -> bool {
        self.mixer.is_music_finished()
    }

    pub fn current_music_track(&self) -> Option<String> {
        self.mixer
            .current_music_label()
            .map(|stem| pretty_track_name(&stem))
    }

    pub fn play_voice_clip(&mut self, clip: AudioClip, gain: f32) {
        self.mixer.play_voice_clip(clip, gain);
    }

    pub fn stop_voice(&mut self) {
        self.mixer.stop_voice();
        self.active_lip_track = None;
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

    pub fn play_vfs_wav(&mut self, vfs: &Vfs, vfs_path: &str, gain: f32) {
        self.mixer.play_cached_with(vfs_path, gain, || {
            vfs.read(vfs_path)
                .ok()
                .and_then(|bytes| decode_wav_pcm(&bytes).ok())
        });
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

    #[cfg(test)]
    fn mix_chunk(&mut self, frames: usize) -> Vec<i16> {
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
    use game_kit_host::audio::OUTPUT_CHANNELS;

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
    fn master_and_music_volume_scale_mixed_output() {
        let mut eng = AudioEngine::disabled();
        eng.set_master_volume(0.5);
        eng.set_music_volume(0.25);
        assert!((eng.master_volume() - 0.5).abs() < 1e-4);
        assert!((eng.music_volume() - 0.25).abs() < 1e-4);
        eng.mixer.push_clip_unchecked(
            AudioClip {
                samples: vec![10_000; 16],
            },
            1.0,
        );
        let half = eng.mix_chunk(8);
        assert_eq!(half[0], 5_000);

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
}
