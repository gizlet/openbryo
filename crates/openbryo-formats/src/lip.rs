//! Pure-Rust Bethesda Fallout: New Vegas `.lip` (FaceFX binary v1) lip-sync parser,
//! PCM speech-envelope fallback, and compact 20 Hz quantized serialization (`.oblip`).
//!
//! ## FNV Binary `.lip` v1 Layout (little-endian)
//! - Header (12 bytes uncompressed):
//!   - `version: u32` (`1`)
//!   - `uncompressed_size: u32` (`16 + 8 + num_frames * 132`)
//!   - `is_compressed: u32` (`1` = zero-RLE byte stream starting at offset 12, `0` = raw)
//! - Zero-RLE payload (when `is_compressed == 1`):
//!   - Byte `0x00` followed by `u16` LE `run_len` emits `run_len` zero bytes.
//!   - Any other byte is emitted verbatim.
//! - Decoded payload (`8 + num_frames * 132` bytes):
//!   - `num_frames: u32`
//!   - `start_frame: i32` (typically negative pre-roll offset at 30 Hz, e.g. `-5`)
//!   - `frames: [[f32; 33]; num_frames]` sampled at 30 fps:
//!     - `0..16`: 16 FaceGen phonemes/visemes (`Aah`, `BigAah`, `BMP`, `ChJSh`, `DST`, `Eee`,
//!       `Eh`, `FV`, `I`, `K`, `N`, `Oh`, `OohQ`, `R`, `Th`, `W`)
//!     - `16..18`: `BlinkLeft`, `BlinkRight`
//!     - `18..22`: `BrowDownLeft`, `BrowDownRight`, `BrowInLeft`, `BrowInRight`
//!     - `22..24`: `BrowUpLeft`, `BrowUpRight`
//!     - `24..28`: `LookDown`, `LookLeft`, `LookRight`, `LookUp`
//!     - `28..30`: `SquintLeft`, `SquintRight`
//!     - `30..33`: `HeadPitch`, `HeadRoll`, `HeadYaw` (radians)

use std::io::{Read, Write};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;

use crate::{FormatError, Result};

/// Standard Bethesda FaceFX sample rate (30 Hz).
pub const LIP_FRAME_RATE: f32 = 30.0;
/// Number of `f32` channels per decoded FNV `.lip` frame.
pub const LIP_CHANNEL_COUNT: usize = 33;
/// Default compact serialization sample rate (20 Hz).
pub const COMPACT_LIP_RATE_HZ: u8 = 20;
const MAX_DECODED_LIP_BYTES: usize = 32 * 1024 * 1024;
const COMPACT_MAGIC: &[u8; 4] = b"OLIP";

/// Canonical 16 Bethesda FaceGen lip-sync viseme names (indices `0..16`).
pub const VISEME_NAMES: [&str; 16] = [
    "Aah", "BigAah", "BMP", "ChJSh", "DST", "Eee", "Eh", "FV", "I", "K", "N", "Oh", "OohQ", "R",
    "Th", "W",
];

/// Mapping `(jaw_open, lip_round, lip_wide)` weights for each of the 16 canonical visemes.
const VISEME_WEIGHTS: [(f32, f32, f32); 16] = [
    (0.78, 0.12, 0.18), // 0: Aah
    (1.00, 0.18, 0.22), // 1: BigAah
    (0.00, 0.05, 0.10), // 2: BMP (bilabial closed)
    (0.24, 0.55, 0.12), // 3: ChJSh
    (0.22, 0.05, 0.35), // 4: DST
    (0.34, 0.00, 0.92), // 5: Eee
    (0.62, 0.08, 0.50), // 6: Eh
    (0.12, 0.00, 0.42), // 7: FV
    (0.45, 0.04, 0.72), // 8: I
    (0.38, 0.10, 0.20), // 9: K
    (0.18, 0.04, 0.28), // 10: N
    (0.72, 0.95, 0.00), // 11: Oh
    (0.36, 1.00, 0.00), // 12: OohQ
    (0.30, 0.52, 0.12), // 13: R
    (0.20, 0.00, 0.38), // 14: Th
    (0.28, 0.90, 0.00), // 15: W
];

/// One sampled lip-sync & facial-expression frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LipFrame {
    pub time_s: f32,
    pub jaw_open: f32,
    pub lip_round: f32,
    pub lip_wide: f32,
    pub blink: f32,
    pub brow_raise: f32,
    pub head_pitch: f32,
    pub head_yaw: f32,
    pub head_roll: f32,
    pub dominant_viseme: u8,
}

/// Interpolated runtime facial/head expression pose sampled from a [`LipTrack`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LipPose {
    pub jaw_open: f32,
    pub lip_round: f32,
    pub lip_wide: f32,
    pub blink: f32,
    pub brow_raise: f32,
    pub head_pitch: f32,
    pub head_yaw: f32,
    pub head_roll: f32,
    pub dominant_viseme: u8,
    pub active: bool,
}

impl LipPose {
    #[inline]
    pub fn viseme_name(self) -> &'static str {
        VISEME_NAMES
            .get(self.dominant_viseme as usize)
            .copied()
            .unwrap_or("BMP")
    }

    /// Ease speech onsets and releases in real time. Preserve the independent eye blink
    /// envelope and retire the pose once the residual motion is imperceptible.
    pub fn approach(self, target: Self, dt: f32) -> Self {
        if !self.active && !target.active {
            return target;
        }
        let tau = if target.active { 0.022 } else { 0.045 };
        let mut pose = self.lerp(target, 1.0 - (-dt.max(0.0) / tau).exp());
        pose.blink = target.blink;
        if !target.active
            && pose
                .jaw_open
                .max(pose.lip_round)
                .max(pose.lip_wide)
                .max(pose.brow_raise)
                .max(pose.head_pitch.abs())
                .max(pose.head_roll.abs())
                .max(pose.head_yaw.abs())
                < 0.005
        {
            return target;
        }
        pose
    }

    #[inline]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let u = t.clamp(0.0, 1.0);
        let inv = 1.0 - u;
        Self {
            jaw_open: self.jaw_open * inv + other.jaw_open * u,
            lip_round: self.lip_round * inv + other.lip_round * u,
            lip_wide: self.lip_wide * inv + other.lip_wide * u,
            blink: self.blink * inv + other.blink * u,
            brow_raise: self.brow_raise * inv + other.brow_raise * u,
            head_pitch: self.head_pitch * inv + other.head_pitch * u,
            head_yaw: self.head_yaw * inv + other.head_yaw * u,
            head_roll: self.head_roll * inv + other.head_roll * u,
            dominant_viseme: if u < 0.5 {
                self.dominant_viseme
            } else {
                other.dominant_viseme
            },
            active: self.active || other.active,
        }
    }
}

/// Compact decoded lip-sync curve ready for runtime sampling or `.oblip` serialization.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LipTrack {
    /// Positive end duration of the track in audio-aligned seconds.
    pub duration: f32,
    /// Pre-roll offset in seconds (usually `<= 0.0` from FaceFX `start_frame / 30.0`).
    pub start_offset_s: f32,
    /// Chronologically sorted facial/viseme keyframes.
    pub samples: Vec<LipFrame>,
}

#[inline]
fn organic_blink_envelope(t: f32) -> f32 {
    // Asymmetric eyelid pulse (~210 ms): 60 ms brisk smoothstep close, 30 ms hold, 120 ms gentle open.
    if !(0.0..0.21).contains(&t) {
        return 0.0;
    }
    if t < 0.06 {
        let u = (t / 0.06).clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    } else if t < 0.09 {
        1.0
    } else {
        let u = ((0.21 - t) / 0.12).clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    }
}

/// Compute an organic periodic idle eye-blink envelope (`0.0..=1.0`) for an actor at `clock_s`.
/// Blinks roughly every ~3.9–4.9 seconds with an asymmetric 210 ms eyelid curve (60 ms close,
/// 30 ms hold, 120 ms open) and a natural double-blink (+380 ms) every 5th cycle.
pub fn periodic_eye_blink(clock_s: f32, phase_seed: f32) -> f32 {
    if !clock_s.is_finite() {
        return 0.0;
    }
    let period = 3.9 + (phase_seed.sin().abs() * 1.0);
    let shifted = clock_s + phase_seed * 1.73;
    let cycle = (shifted / period).floor() as i64;
    let t = shifted.rem_euclid(period);
    let primary = organic_blink_envelope(t);
    if cycle.rem_euclid(5) == 4 {
        primary.max(organic_blink_envelope(t - 0.38))
    } else {
        primary
    }
}

/// Parse a Bethesda Fallout: New Vegas v1 binary `.lip` file.
pub fn parse_fnv_lip(bytes: &[u8]) -> Result<LipTrack> {
    LipTrack::parse_fnv_lip(bytes)
}

impl LipTrack {
    /// Parse a Bethesda Fallout: New Vegas v1 binary `.lip` buffer.
    pub fn parse_fnv_lip(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 12 {
            return Err(FormatError::InvalidData("truncated .lip header".into()));
        }
        let version = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if version != 1 {
            return Err(FormatError::Unsupported(format!(
                "unsupported .lip version {version} (expected 1)"
            )));
        }
        let uncompressed_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let is_compressed = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if is_compressed > 1 {
            return Err(FormatError::Unsupported(format!(
                "unsupported .lip compression flag {is_compressed}"
            )));
        }
        if uncompressed_size > MAX_DECODED_LIP_BYTES {
            return Err(FormatError::InvalidData(format!(
                ".lip uncompressed size {uncompressed_size} exceeds limit"
            )));
        }

        let decoded_owned: Vec<u8>;
        let decoded: &[u8] = if is_compressed == 1 {
            let expected = uncompressed_size.saturating_sub(16);
            let max_out = expected.saturating_add(4096).min(MAX_DECODED_LIP_BYTES);
            decoded_owned = decode_zero_rle(&bytes[12..], expected, max_out)?;
            &decoded_owned
        } else {
            &bytes[12..]
        };

        if decoded.len() < 8 {
            return Err(FormatError::InvalidData("truncated .lip frame header".into()));
        }
        let num_frames =
            u32::from_le_bytes([decoded[0], decoded[1], decoded[2], decoded[3]]) as usize;
        let start_frame = i32::from_le_bytes([decoded[4], decoded[5], decoded[6], decoded[7]]);
        let frame_stride = LIP_CHANNEL_COUNT * 4;
        let needed = 8usize
            .checked_add(
                num_frames
                    .checked_mul(frame_stride)
                    .ok_or_else(|| FormatError::InvalidData(".lip frame count overflow".into()))?,
            )
            .ok_or_else(|| FormatError::InvalidData(".lip payload size overflow".into()))?;
        if decoded.len() < needed {
            return Err(FormatError::InvalidData(format!(
                "truncated .lip payload: got {} bytes, need {} ({} frames)",
                decoded.len(),
                needed,
                num_frames
            )));
        }

        let mut samples = Vec::with_capacity(num_frames);
        let mut ch = [0.0f32; LIP_CHANNEL_COUNT];
        for fi in 0..num_frames {
            let base = 8 + fi * frame_stride;
            for c in 0..LIP_CHANNEL_COUNT {
                let o = base + c * 4;
                let v = f32::from_le_bytes([
                    decoded[o],
                    decoded[o + 1],
                    decoded[o + 2],
                    decoded[o + 3],
                ]);
                ch[c] = if v.is_finite() { v } else { 0.0 };
            }

            let mut jaw = 0.0f32;
            let mut round = 0.0f32;
            let mut wide = 0.0f32;
            let mut best_v = 2u8; // BMP (closed) default
            let mut best_w = 0.02f32;
            for v in 0..16 {
                let w = ch[v].clamp(0.0, 1.0);
                let (jw, rw, ww) = VISEME_WEIGHTS[v];
                jaw += w * jw;
                round += w * rw;
                wide += w * ww;
                if w > best_w {
                    best_w = w;
                    best_v = v as u8;
                }
            }
            // Bilabial closure (`BMP`) cleanly pinches the jaw shut during P/B/M plosives.
            let bmp = ch[2].clamp(0.0, 1.0);
            jaw = (jaw * (1.0 - 0.85 * bmp)).clamp(0.0, 1.0);
            round = round.clamp(0.0, 1.0);
            wide = wide.clamp(0.0, 1.0);

            let blink = (0.5 * (ch[16] + ch[17])).clamp(0.0, 1.0);
            let brow_raise = (0.5 * (ch[22] + ch[23])).clamp(0.0, 1.0);
            let head_pitch = ch[30].clamp(-0.6, 0.6);
            let head_roll = ch[31].clamp(-0.6, 0.6);
            let head_yaw = ch[32].clamp(-0.6, 0.6);

            let time_s = ((fi as i64) + (start_frame as i64)) as f32 / LIP_FRAME_RATE;
            samples.push(LipFrame {
                time_s,
                jaw_open: jaw,
                lip_round: round,
                lip_wide: wide,
                blink,
                brow_raise,
                head_pitch,
                head_yaw,
                head_roll,
                dominant_viseme: best_v,
            });
        }

        let start_offset_s = (start_frame as f32) / LIP_FRAME_RATE;
        let duration = if num_frames == 0 {
            0.0
        } else {
            let aligned_end = ((num_frames as i64) + (start_frame as i64)).max(1) as f32;
            (aligned_end / LIP_FRAME_RATE).max(1.0 / LIP_FRAME_RATE)
        };

        Ok(Self {
            duration,
            start_offset_s,
            samples,
        })
    }

    /// Synthesize a smooth 20 Hz lip-sync envelope directly from mono `i16` PCM audio when no
    /// paired `.lip` file is available (e.g. legacy Pack v13 without `voices.oblip`).
    pub fn from_pcm_envelope(samples: &[i16], sample_rate: u32) -> Self {
        Self::from_pcm_envelope_channels(samples, sample_rate, 1)
    }

    /// Synthesize a smooth 20 Hz lip-sync envelope from interleaved `i16` PCM audio (`channels >= 1`).
    pub fn from_pcm_envelope_channels(samples: &[i16], sample_rate: u32, channels: usize) -> Self {
        let ch = channels.max(1);
        let sr = sample_rate.max(1) as usize;
        let total_frames = samples.len() / ch;
        if total_frames == 0 {
            return Self::default();
        }
        let duration = (total_frames as f32) / (sr as f32);
        let rate_hz = COMPACT_LIP_RATE_HZ as usize;
        let hop = (sr / rate_hz).max(1);
        let num_bins = ((total_frames + hop - 1) / hop).max(1);

        let mut raw_rms = Vec::with_capacity(num_bins);
        let mut raw_zcr = Vec::with_capacity(num_bins);
        let mut peak_rms = 0.0f32;
        for b in 0..num_bins {
            let start = b * hop;
            let end = (start + hop).min(total_frames);
            let mut sum_sq = 0.0f64;
            let mut crossings = 0usize;
            let mut prev = 0.0f32;
            let count = (end - start).max(1);
            for f in start..end {
                let mut mono = 0.0f32;
                let base = f * ch;
                for c in 0..ch {
                    mono += (samples[base + c] as f32) / 32768.0;
                }
                mono /= ch as f32;
                sum_sq += (mono as f64) * (mono as f64);
                if f > start && ((mono >= 0.0 && prev < 0.0) || (mono < 0.0 && prev >= 0.0)) {
                    crossings += 1;
                }
                prev = mono;
            }
            let rms = (sum_sq / (count as f64)).sqrt() as f32;
            let zcr = (crossings as f32) / (count as f32);
            if rms > peak_rms {
                peak_rms = rms;
            }
            raw_rms.push(rms);
            raw_zcr.push(zcr);
        }

        // Adaptive gain normalization so quiet and loud voice lines both articulate cleanly,
        // while pure silence stays closed (`jaw_open == 0.0`).
        let norm = if peak_rms > 0.01 {
            1.0 / (peak_rms * 0.85)
        } else {
            0.0
        };

        let mut out = Vec::with_capacity(num_bins);
        let mut smooth_jaw = 0.0f32;
        for b in 0..num_bins {
            let time_s = (b as f32) / (rate_hz as f32);
            let energy = (raw_rms[b] * norm).clamp(0.0, 1.0);
            let gated = if energy < 0.08 {
                0.0
            } else {
                ((energy - 0.08) / 0.92).powf(0.8)
            };
            smooth_jaw = smooth_jaw * 0.32 + gated * 0.68;
            let zcr = raw_zcr[b];
            // High zero-crossing rate favors wide sibilants/front vowels (`Eee`/`DST`);
            // low zero-crossing rate favors open/rounded vowels (`Aah`/`Oh`).
            let (lip_wide, lip_round, dominant_viseme) = if smooth_jaw < 0.06 {
                (0.0, 0.0, 2u8)
            } else if zcr > 0.14 {
                ((smooth_jaw * 0.85).min(1.0), smooth_jaw * 0.12, 5u8)
            } else if zcr < 0.06 && smooth_jaw > 0.45 {
                (smooth_jaw * 0.15, (smooth_jaw * 0.72).min(1.0), 11u8)
            } else {
                (smooth_jaw * 0.28, smooth_jaw * 0.22, 0u8)
            };
            let brow_raise = if smooth_jaw > 0.55 {
                ((smooth_jaw - 0.55) * 1.1).clamp(0.0, 0.55)
            } else {
                0.0
            };
            out.push(LipFrame {
                time_s,
                jaw_open: smooth_jaw.clamp(0.0, 1.0),
                lip_round: lip_round.clamp(0.0, 1.0),
                lip_wide: lip_wide.clamp(0.0, 1.0),
                blink: 0.0,
                brow_raise,
                head_pitch: 0.0,
                head_yaw: 0.0,
                head_roll: 0.0,
                dominant_viseme,
            });
        }

        Self {
            duration,
            start_offset_s: 0.0,
            samples: out,
        }
    }

    /// Sample an interpolated [`LipPose`] at playback time `time_s` (seconds).
    pub fn sample(&self, time_s: f32) -> LipPose {
        if self.samples.is_empty() || !time_s.is_finite() {
            return LipPose::default();
        }
        let first = self.samples[0];
        let last = *self.samples.last().unwrap();
        if time_s <= first.time_s {
            if time_s < first.time_s - 0.15 {
                return LipPose::default();
            }
            return frame_to_pose(first, true);
        }
        if time_s >= last.time_s {
            if time_s > last.time_s + 0.15 {
                return LipPose::default();
            }
            return frame_to_pose(last, false);
        }
        let idx = self.samples.partition_point(|f| f.time_s <= time_s);
        let i0 = idx.saturating_sub(1);
        let i1 = idx.min(self.samples.len() - 1);
        let f0 = self.samples[i0];
        let f1 = self.samples[i1];
        let span = (f1.time_s - f0.time_s).max(1e-5);
        let u = ((time_s - f0.time_s) / span).clamp(0.0, 1.0);
        frame_to_pose(f0, true).lerp(frame_to_pose(f1, true), u)
    }

    /// Sample [`LipPose`] at `time_s`, merging a gentle periodic blink when the track does not
    /// encode a blink at that instant.
    pub fn sample_with_auto_blink(&self, time_s: f32, clock_s: f32, phase_seed: f32) -> LipPose {
        let mut pose = self.sample(time_s);
        let auto_b = periodic_eye_blink(clock_s, phase_seed);
        if auto_b > pose.blink {
            pose.blink = auto_b;
        }
        pose
    }

    /// Encode this track into a compact 20 Hz quantized binary blob (`~30–45 bytes/sec` after
    /// zlib compression when beneficial).
    pub fn encode_compact(&self) -> Vec<u8> {
        let dur = self.duration.max(0.0);
        let rate_hz = COMPACT_LIP_RATE_HZ as f32;
        let count = if dur <= 0.0 || self.samples.is_empty() {
            0usize
        } else {
            ((dur * rate_hz).ceil() as usize + 1).min(u16::MAX as usize)
        };
        let mut raw = Vec::with_capacity(count * 2);
        for i in 0..count {
            let t = (i as f32) / rate_hz;
            let p = self.sample(t);
            // Pack each 20 Hz frame into 2 bytes (40 bytes/sec raw, ~28–36 bytes/sec compressed):
            // b0 = [jaw:5][round:3], b1 = [wide:3][blink:2][brow:3]
            let jaw5 = (p.jaw_open.clamp(0.0, 1.0) * 31.0).round() as u8;
            let round3 = (p.lip_round.clamp(0.0, 1.0) * 7.0).round() as u8;
            let wide3 = (p.lip_wide.clamp(0.0, 1.0) * 7.0).round() as u8;
            let blink2 = (p.blink.clamp(0.0, 1.0) * 3.0).round() as u8;
            let brow3 = (p.brow_raise.clamp(0.0, 1.0) * 7.0).round() as u8;
            raw.push((jaw5 << 3) | round3);
            raw.push((wide3 << 5) | (blink2 << 3) | brow3);
        }

        let mut flags = 0u8;
        let mut payload = raw.clone();
        if raw.len() >= 24 {
            let mut enc = ZlibEncoder::new(Vec::with_capacity(raw.len()), Compression::default());
            if enc.write_all(&raw).is_ok() {
                if let Ok(comp) = enc.finish() {
                    if comp.len() < raw.len() {
                        flags |= 0x01;
                        payload = comp;
                    }
                }
            }
        }

        let dur_ms = (dur * 1000.0).round().clamp(0.0, u32::MAX as f32) as u32;
        let mut out = Vec::with_capacity(12 + payload.len());
        out.extend_from_slice(COMPACT_MAGIC);
        out.push(1u8); // version
        out.push(flags);
        out.push(COMPACT_LIP_RATE_HZ);
        out.push(0u8); // reserved
        out.extend_from_slice(&(count as u16).to_le_bytes());
        out.extend_from_slice(&dur_ms.to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    /// Decode a compact `.oblip` blob created by [`LipTrack::encode_compact`].
    pub fn decode_compact(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 14 || &bytes[0..4] != COMPACT_MAGIC {
            return Err(FormatError::InvalidData("invalid compact OLIP header".into()));
        }
        let ver = bytes[4];
        if ver != 1 {
            return Err(FormatError::Unsupported(format!(
                "unsupported compact OLIP version {ver}"
            )));
        }
        let flags = bytes[5];
        let rate_hz = bytes[6].max(1) as f32;
        let count = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
        let dur_ms = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]);
        let expected_len = count * 2;
        let body = &bytes[14..];

        let owned: Vec<u8>;
        let raw: &[u8] = if (flags & 0x01) != 0 {
            let mut dec = ZlibDecoder::new(body);
            let mut buf = Vec::with_capacity(expected_len.min(1024 * 1024));
            dec.read_to_end(&mut buf)?;
            owned = buf;
            &owned
        } else {
            body
        };

        if raw.len() < expected_len {
            return Err(FormatError::InvalidData(format!(
                "truncated compact OLIP payload: got {}, expected {}",
                raw.len(),
                expected_len
            )));
        }

        let mut samples = Vec::with_capacity(count);
        for i in 0..count {
            let o = i * 2;
            let b0 = raw[o];
            let b1 = raw[o + 1];
            let jaw = ((b0 >> 3) & 0x1F) as f32 / 31.0;
            let round = (b0 & 0x07) as f32 / 7.0;
            let wide = ((b1 >> 5) & 0x07) as f32 / 7.0;
            let blink = ((b1 >> 3) & 0x03) as f32 / 3.0;
            let brow = (b1 & 0x07) as f32 / 7.0;
            let vis = if jaw < 0.06 {
                2 // BMP
            } else if round >= 0.55 && jaw >= 0.45 {
                11 // Oh
            } else if round >= 0.55 {
                12 // OohQ
            } else if wide >= 0.58 {
                5 // Eee
            } else if jaw >= 0.80 {
                1 // BigAah
            } else if jaw >= 0.38 {
                0 // Aah
            } else {
                4 // DST
            };
            samples.push(LipFrame {
                time_s: (i as f32) / rate_hz,
                jaw_open: jaw,
                lip_round: round,
                lip_wide: wide,
                blink,
                brow_raise: brow,
                head_pitch: 0.0,
                head_yaw: 0.0,
                head_roll: 0.0,
                dominant_viseme: vis,
            });
        }

        Ok(Self {
            duration: (dur_ms as f32) / 1000.0,
            start_offset_s: 0.0,
            samples,
        })
    }
}

#[inline]
fn frame_to_pose(f: LipFrame, active: bool) -> LipPose {
    LipPose {
        jaw_open: f.jaw_open,
        lip_round: f.lip_round,
        lip_wide: f.lip_wide,
        blink: f.blink,
        brow_raise: f.brow_raise,
        head_pitch: f.head_pitch,
        head_yaw: f.head_yaw,
        head_roll: f.head_roll,
        dominant_viseme: f.dominant_viseme,
        active,
    }
}

fn decode_zero_rle(src: &[u8], expected_hint: usize, max_out: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(expected_hint.min(max_out));
    let mut i = 0usize;
    while i < src.len() {
        let b = src[i];
        if b == 0 {
            if i + 2 >= src.len() {
                return Err(FormatError::InvalidData(
                    "truncated zero-RLE run in .lip".into(),
                ));
            }
            let run = u16::from_le_bytes([src[i + 1], src[i + 2]]) as usize;
            let new_len = out.len().saturating_add(run);
            if new_len > max_out {
                return Err(FormatError::InvalidData(
                    ".lip zero-RLE expansion exceeded cap".into(),
                ));
            }
            out.resize(new_len, 0);
            i += 3;
        } else {
            if out.len() >= max_out {
                return Err(FormatError::InvalidData(
                    ".lip decoded payload exceeded cap".into(),
                ));
            }
            out.push(b);
            i += 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_zero_rle(src: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < src.len() {
            if src[i] == 0 {
                let mut run = 0usize;
                while i + run < src.len() && src[i + run] == 0 && run < u16::MAX as usize {
                    run += 1;
                }
                out.push(0);
                out.extend_from_slice(&(run as u16).to_le_bytes());
                i += run;
            } else {
                out.push(src[i]);
                i += 1;
            }
        }
        out
    }

    fn make_synthetic_fnv_lip(start_frame: i32, frames: &[[f32; LIP_CHANNEL_COUNT]], compress: bool) -> Vec<u8> {
        let mut payload = Vec::with_capacity(8 + frames.len() * LIP_CHANNEL_COUNT * 4);
        payload.extend_from_slice(&(frames.len() as u32).to_le_bytes());
        payload.extend_from_slice(&start_frame.to_le_bytes());
        for fr in frames {
            for &v in fr {
                payload.extend_from_slice(&v.to_le_bytes());
            }
        }
        let uncomp_size = (16 + payload.len()) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&(if compress { 1u32 } else { 0u32 }).to_le_bytes());
        if compress {
            out.extend_from_slice(&encode_zero_rle(&payload));
        } else {
            out.extend_from_slice(&payload);
        }
        out
    }

    #[test]
    fn parse_synthetic_fnv_lip_compressed_and_raw() {
        let mut frames = vec![[0.0f32; LIP_CHANNEL_COUNT]; 35];
        // Frame 5 (t = 0.0s with start_frame = -5): silence
        // Frames 14..=16 (t = 0.30..0.37s with start_frame = -5): BigAah vowel + brow raise
        frames[14][1] = 0.85;
        frames[15][1] = 0.95;
        frames[16][1] = 0.85;
        frames[15][22] = 0.6;
        frames[15][23] = 0.6;
        frames[15][30] = 0.08;
        // Frame 20 (t = 0.500s): BMP bilabial closure overrides open
        frames[20][0] = 0.8;
        frames[20][2] = 1.0;
        // Frame 25 (t = 0.667s): OohQ round + blink
        frames[25][12] = 0.9;
        frames[25][16] = 1.0;
        frames[25][17] = 1.0;

        for compress in [true, false] {
            let blob = make_synthetic_fnv_lip(-5, &frames, compress);
            let track = parse_fnv_lip(&blob).expect("parse_fnv_lip");
            assert_eq!(track.samples.len(), 35);
            assert!((track.duration - 1.0).abs() < 1e-4, "dur={}", track.duration);
            let p_open = track.sample(10.0 / 30.0);
            assert!(p_open.jaw_open > 0.85, "jaw={}", p_open.jaw_open);
            assert!(p_open.brow_raise > 0.5);
            assert_eq!(p_open.dominant_viseme, 1); // BigAah
            assert!((p_open.head_pitch - 0.08).abs() < 1e-4);

            let p_bmp = track.sample(15.0 / 30.0);
            assert!(p_bmp.jaw_open < 0.2, "BMP should close jaw, got {}", p_bmp.jaw_open);

            let p_round = track.sample(20.0 / 30.0);
            assert!(p_round.lip_round > 0.8);
            assert!(p_round.blink > 0.95);
            assert_eq!(p_round.viseme_name(), "OohQ");

            let compact = track.encode_compact();
            let decoded = LipTrack::decode_compact(&compact).expect("decode_compact");
            assert!((decoded.duration - track.duration).abs() < 0.01);
            let d_open = decoded.sample(10.0 / 30.0);
            assert!(d_open.jaw_open > 0.45, "roundtrip jaw={}", d_open.jaw_open);
        }
    }

    #[test]
    fn pose_release_is_frame_rate_independent_and_keeps_blinks() {
        let open = LipPose {
            active: true,
            jaw_open: 1.0,
            ..Default::default()
        };
        let rest = LipPose {
            blink: 0.8,
            ..Default::default()
        };
        let half = open.approach(rest, 0.03);
        assert!(half.active && half.jaw_open > 0.0 && half.jaw_open < 1.0);
        assert_eq!(half.blink, 0.8);
        assert!(
            (half.approach(rest, 0.03).jaw_open - open.approach(rest, 0.06).jaw_open).abs() < 1e-5
        );
        assert_eq!(half.approach(rest, 0.3), rest);
    }

    #[test]
    fn pcm_envelope_fallback_tracks_speech_bursts() {
        let sr = 16_000u32;
        let mut pcm = vec![0i16; sr as usize]; // 1.0s
        // First 0.25s silence, middle 0.5s 220 Hz sine wave, last 0.25s silence
        for i in (sr / 4)..(3 * sr / 4) {
            let t = i as f32 / sr as f32;
            pcm[i as usize] = ((t * 220.0 * std::f32::consts::TAU).sin() * 18_000.0) as i16;
        }
        let track = LipTrack::from_pcm_envelope(&pcm, sr);
        assert!((track.duration - 1.0).abs() < 0.01);
        assert!(track.sample(0.1).jaw_open < 0.05);
        assert!(track.sample(0.5).jaw_open > 0.55);
        assert!(track.sample(0.95).jaw_open < 0.15);
    }

    #[test]
    fn rejects_invalid_or_truncated_lip() {
        assert!(parse_fnv_lip(&[0u8; 4]).is_err());
        assert!(parse_fnv_lip(&[2, 0, 0, 0, 24, 0, 0, 0, 1, 0, 0, 0]).is_err());
        // Truncated RLE run
        assert!(parse_fnv_lip(&[1, 0, 0, 0, 24, 0, 0, 0, 1, 0, 0, 0, 0, 5]).is_err());
        assert!(LipTrack::decode_compact(b"NOPE").is_err());
    }

    #[test]
    fn parse_real_fnv_bsa_lips_when_present() {
        let data_dir = std::path::Path::new(
            "/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data",
        );
        if !data_dir.join("Fallout - Voices1.bsa").is_file() {
            return;
        }
        let vfs = crate::bsa::Vfs::open(data_dir).expect("open VFS");
        let paths = vfs.collect_matching_paths(
            "sound\\voice\\falloutnv.esm\\maleuniquedocmitchell\\",
            ".lip",
            120,
        );
        assert!(paths.len() >= 100, "expected >= 100 Doc Mitchell .lip files");
        let mut dynamic = 0usize;
        for p in &paths {
            let raw = vfs.read(p).expect("read .lip");
            let tr = parse_fnv_lip(&raw).expect("parse real .lip");
            assert!(tr.duration > 0.0 && !tr.samples.is_empty());
            let jmin = tr.samples.iter().map(|f| f.jaw_open).fold(1.0f32, f32::min);
            let jmax = tr.samples.iter().map(|f| f.jaw_open).fold(0.0f32, f32::max);
            if jmin < 0.1 && jmax > 0.4 {
                dynamic += 1;
            }
            let rt = LipTrack::decode_compact(&tr.encode_compact()).expect("roundtrip");
            assert!((rt.duration - tr.duration).abs() < 0.02);
        }
        assert!(dynamic >= 80, "dynamic={dynamic}/{}", paths.len());
    }

    #[test]
    fn periodic_eye_blink_is_asymmetric_and_double_blinks_every_fifth_cycle() {
        // phase_seed = 0 -> period = 3.9s, shifted = clock_s
        // Close (0..0.06s), hold (0.06..0.09s), slower open (0.09..0.21s).
        let b_mid_close = periodic_eye_blink(0.03, 0.0);
        let b_hold = periodic_eye_blink(0.075, 0.0);
        let b_early_open = periodic_eye_blink(0.15, 0.0);
        let b_after = periodic_eye_blink(0.23, 0.0);
        assert!((b_mid_close - 0.5).abs() < 0.05, "mid-close={b_mid_close}");
        assert!((b_hold - 1.0).abs() < 1e-4, "hold={b_hold}");
        assert!((b_early_open - 0.5).abs() < 0.05, "mid-open at 0.15s={b_early_open}");
        assert_eq!(b_after, 0.0);
        // Normal cycle 0 has NO second blink at +0.38s.
        assert_eq!(periodic_eye_blink(0.455, 0.0), 0.0);
        // 5th cycle (cycle index 4 -> t_start = 4 * 3.9 = 15.6s) fires double-blink at +0.38s (+0.075s hold)!
        let fifth_base = 4.0 * 3.9;
        assert!((periodic_eye_blink(fifth_base + 0.075, 0.0) - 1.0).abs() < 1e-4);
        assert!(
            (periodic_eye_blink(fifth_base + 0.38 + 0.075, 0.0) - 1.0).abs() < 1e-4,
            "every 5th cycle must emit natural double-blink at +0.38s"
        );
    }
}
