//! Pure-Rust Gamebryo NIF v20.2.0.7 `.kf` skeletal keyframe animation parser & sampler.
//!
//! Supports `NiControllerSequence`, `NiTransformInterpolator` + `NiTransformData`
//! (linear/quadratic/TBC quaternion keys, XYZ Euler rotation keys, translation & scale keys),
//! and `NiBSplineCompTransformInterpolator` / `NiBSplineTransformInterpolator` +
//! `NiBSplineData` + `NiBSplineBasisData` (exact clamped uniform cubic B-spline decoding).

use std::collections::HashMap;

use crate::math::{Quat, Vec3};
use crate::{FormatError, Result};

/// Sentinel magnitude above which Gamebryo marks an interpolator base channel as invalid/unset.
const SENTINEL_ABS: f32 = 1.0e30;

/// Sampled local-space bone transform at a given animation time.
/// Unspecified (`None`) channels preserve the skeleton's bind-pose local transform.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoneSample {
    pub translation: Option<Vec3>,
    pub rotation: Option<Quat>,
    pub scale: Option<f32>,
}

/// Keyframed local transform track for a single skeleton bone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoneTrack {
    pub priority: u8,
    pub base_translation: Option<Vec3>,
    pub base_rotation: Option<Quat>,
    pub base_scale: Option<f32>,
    pub rot_keys: Vec<(f32, Quat)>,
    pub trans_keys: Vec<(f32, Vec3)>,
    pub scale_keys: Vec<(f32, f32)>,
}

impl BoneTrack {
    pub fn sample(&self, time: f32) -> BoneSample {
        let rotation = if !self.rot_keys.is_empty() {
            Some(sample_quat_keys(&self.rot_keys, time))
        } else {
            self.base_rotation
        };
        let translation = if !self.trans_keys.is_empty() {
            Some(sample_vec3_keys(&self.trans_keys, time))
        } else {
            self.base_translation
        };
        let scale = if !self.scale_keys.is_empty() {
            Some(sample_f32_keys(&self.scale_keys, time))
        } else {
            self.base_scale
        };
        BoneSample {
            translation,
            rotation,
            scale,
        }
    }

    pub fn has_any_data(&self) -> bool {
        !self.rot_keys.is_empty()
            || !self.trans_keys.is_empty()
            || !self.scale_keys.is_empty()
            || self.base_rotation.is_some()
            || self.base_translation.is_some()
            || self.base_scale.is_some()
    }
}

/// Decoded `.kf` skeletal animation clip ready for real-time bone sampling.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KfClip {
    pub name: String,
    pub duration: f32,
    /// `0` = Loop (`CYCLE_LOOP`), `1` = Reverse, `2` = Clamp (`CYCLE_CLAMP`).
    pub cycle_type: u32,
    pub frequency: f32,
    /// Sequence blend weight from `NiControllerSequence` (defaults to `1.0`).
    pub weight: f32,
    /// Lowercase accumulation root bone name (typically `"bip01"`).
    pub accum_root: Option<String>,
    /// `NiTextKeyExtraData` events `(time_sec, label)` normalized so `start_time == 0.0`.
    pub text_keys: Vec<(f32, String)>,
    /// Map from lowercase bone name to keyframe track.
    pub tracks: HashMap<String, BoneTrack>,
}

impl KfClip {
    /// Wrap or clamp `time` according to `cycle_type` and `duration`.
    pub fn normalize_time(&self, raw_time: f32) -> f32 {
        let dur = self.duration;
        if dur <= 1e-4 {
            return 0.0;
        }
        let scaled = raw_time * if self.frequency > 0.01 { self.frequency } else { 1.0 };
        match self.cycle_type {
            2 => scaled.clamp(0.0, dur),
            1 => {
                let period = dur * 2.0;
                let t = scaled.rem_euclid(period);
                if t <= dur { t } else { period - t }
            }
            _ => scaled.rem_euclid(dur),
        }
    }

    /// Sample a single bone's local transform at `time` (case-insensitive bone lookup).
    pub fn sample_bone(&self, bone_name: &str, time: f32) -> Option<BoneSample> {
        let t = self.normalize_time(time);
        let key = bone_name.to_ascii_lowercase();
        self.tracks.get(&key).map(|tr| tr.sample(t))
    }

    /// Sample a single bone using an already-lowercased bone name.
    #[inline]
    pub fn sample_bone_lower(&self, bone_lower: &str, normalized_time: f32) -> Option<BoneSample> {
        self.tracks.get(bone_lower).map(|tr| tr.sample(normalized_time))
    }

    pub fn bone_count(&self) -> usize {
        self.tracks.len()
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.buf.len() {
            return Err(FormatError::InvalidData(format!(
                "KF unexpected EOF (need {n} bytes at {}, len {})",
                self.pos,
                self.buf.len()
            )));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        let _ = self.read_bytes(n)?;
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_i16(&mut self) -> Result<i16> {
        let b = self.read_bytes(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u16(&mut self) -> Result<u16> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_f32(&mut self) -> Result<f32> {
        let b = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_short_string(&mut self) -> Result<String> {
        let len = self.read_u8()? as usize;
        let raw = self.read_bytes(len)?;
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }

    fn read_sized_string(&mut self) -> Result<String> {
        let len = self.read_u32()? as usize;
        if len > self.remaining() {
            return Err(FormatError::InvalidData(format!(
                "KF string length {len} exceeds remaining {}",
                self.remaining()
            )));
        }
        let raw = self.read_bytes(len)?;
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }
}

struct ParsedBSplineData {
    float_cp: Vec<f32>,
    compact_cp: Vec<i16>,
}

/// Parse a Gamebryo NIF v20.2.0.7 `.kf` animation file into a unified `KfClip`.
pub fn parse_kf(data: &[u8]) -> Result<KfClip> {
    let newline = data
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| FormatError::InvalidData("KF missing header newline".into()))?;
    let mut r = Reader::new(&data[newline + 1..]);

    let version = r.read_u32()?;
    if version < 0x1402_0007 {
        return Err(FormatError::Unsupported(format!(
            "unsupported KF version 0x{version:08x}"
        )));
    }
    let _endian = r.read_u8()?;
    let user_version = r.read_u32()?;
    let num_blocks = r.read_u32()? as usize;
    let _user_version_2 = if user_version >= 10 { r.read_u32()? } else { 0 };

    if user_version >= 10 {
        let _author = r.read_short_string()?;
        let _proc = r.read_short_string()?;
        let _export = r.read_short_string()?;
    }

    let num_types = r.read_u16()? as usize;
    let mut type_names = Vec::with_capacity(num_types);
    for _ in 0..num_types {
        type_names.push(r.read_sized_string()?);
    }

    let mut block_type_indices = Vec::with_capacity(num_blocks);
    for _ in 0..num_blocks {
        block_type_indices.push(r.read_u16()? as usize);
    }

    let mut block_sizes = Vec::with_capacity(num_blocks);
    for _ in 0..num_blocks {
        block_sizes.push(r.read_u32()? as usize);
    }

    let num_strings = r.read_u32()? as usize;
    let _max_str_len = r.read_u32()?;
    let mut strings = Vec::with_capacity(num_strings);
    for _ in 0..num_strings {
        strings.push(r.read_sized_string()?);
    }

    let num_groups = r.read_u32()? as usize;
    r.skip(num_groups * 4)?;

    let mut block_slices = Vec::with_capacity(num_blocks);
    for &sz in &block_sizes {
        block_slices.push(r.read_bytes(sz)?);
    }

    let block_type = |idx: usize| -> &str {
        block_type_indices
            .get(idx)
            .and_then(|&ti| type_names.get(ti))
            .map(String::as_str)
            .unwrap_or("")
    };
    let resolve_str = |idx: i32| -> String {
        if idx >= 0 {
            strings.get(idx as usize).cloned().unwrap_or_default()
        } else {
            String::new()
        }
    };

    // Find the first NiControllerSequence block.
    let seq_idx = (0..num_blocks)
        .find(|&i| block_type(i) == "NiControllerSequence")
        .ok_or_else(|| FormatError::InvalidData("KF contains no NiControllerSequence".into()))?;

    let mut spline_cache: HashMap<usize, ParsedBSplineData> = HashMap::new();
    let mut basis_cache: HashMap<usize, usize> = HashMap::new();
    parse_controller_sequence_at(
        seq_idx,
        &block_slices,
        &block_type,
        &resolve_str,
        &mut spline_cache,
        &mut basis_cache,
    )
}

/// Decode all `NiControllerSequence` blocks embedded inside an already-parsed NIF header.
pub(crate) fn parse_controller_sequences_from_nif_blocks<'a>(
    type_names: &[String],
    block_type_indices: &[usize],
    block_slices: &[&'a [u8]],
    strings: &[String],
) -> Vec<KfClip> {
    let block_type = |idx: usize| -> &str {
        block_type_indices
            .get(idx)
            .and_then(|&ti| type_names.get(ti))
            .map(String::as_str)
            .unwrap_or("")
    };
    let resolve_str = |idx: i32| -> String {
        if idx >= 0 {
            strings.get(idx as usize).cloned().unwrap_or_default()
        } else {
            String::new()
        }
    };
    let mut spline_cache: HashMap<usize, ParsedBSplineData> = HashMap::new();
    let mut basis_cache: HashMap<usize, usize> = HashMap::new();
    let mut out = Vec::new();
    for seq_idx in 0..block_slices.len() {
        if block_type(seq_idx) == "NiControllerSequence" {
            if let Ok(clip) = parse_controller_sequence_at(
                seq_idx,
                block_slices,
                &block_type,
                &resolve_str,
                &mut spline_cache,
                &mut basis_cache,
            ) {
                out.push(clip);
            }
        }
    }
    out
}

fn parse_controller_sequence_at<'a, F, S>(
    seq_idx: usize,
    block_slices: &[&'a [u8]],
    block_type: &F,
    resolve_str: &S,
    spline_cache: &mut HashMap<usize, ParsedBSplineData>,
    basis_cache: &mut HashMap<usize, usize>,
) -> Result<KfClip>
where
    F: Fn(usize) -> &'a str,
    S: Fn(i32) -> String,
{
    let num_blocks = block_slices.len();
    let mut sr = Reader::new(block_slices[seq_idx]);
    let seq_name = resolve_str(sr.read_i32()?);
    let num_cb = sr.read_u32()? as usize;
    let _array_grow_by = sr.read_u32()?;

    let mut controlled_blocks: Vec<(String, i32, u8)> = Vec::with_capacity(num_cb.min(256));
    for _ in 0..num_cb {
        let mut interp_idx = sr.read_i32()?;
        let ctrl_idx = sr.read_i32()?;
        let priority = sr.read_u8()?;
        let node_name_idx = sr.read_i32()?;
        let _prop_type = sr.read_i32()?;
        let _ctrl_type = sr.read_i32()?;
        let _ctrl_id = sr.read_i32()?;
        let _interp_id = sr.read_i32()?;
        // Fallback: if ControlledBlock stores only a NiTransformController ref, grab its interpolator.
        if interp_idx < 0
            && ctrl_idx >= 0
            && (ctrl_idx as usize) < num_blocks
            && block_type(ctrl_idx as usize) == "NiTransformController"
        {
            let mut cr = Reader::new(block_slices[ctrl_idx as usize]);
            // NiTimeController: next(i32) + flags(u16) + freq(f32) + phase(f32) + start(f32) + stop(f32) + target(i32)
            // NiSingleInterpController: interpolator(i32)
            if cr.skip(4 + 2 + 16 + 4).is_ok() {
                if let Ok(ii) = cr.read_i32() {
                    interp_idx = ii;
                }
            }
        }
        let node_name = resolve_str(node_name_idx);
        controlled_blocks.push((node_name, interp_idx, priority));
    }

    let raw_weight = sr.read_f32()?;
    let weight = if raw_weight.is_finite() && raw_weight > 0.0 {
        raw_weight
    } else {
        1.0
    };
    let text_keys_idx = sr.read_i32()?;
    let cycle_type = sr.read_u32()?;
    let frequency = sr.read_f32()?;
    let start_time = sr.read_f32()?;
    let stop_time = sr.read_f32()?;
    let _manager = sr.read_i32()?;
    let accum_root_idx = sr.read_i32()?;
    let accum_root_str = resolve_str(accum_root_idx);
    let accum_root = if accum_root_str.is_empty() {
        None
    } else {
        Some(accum_root_str.to_ascii_lowercase())
    };
    let time_origin = if start_time.is_finite() && start_time.abs() < SENTINEL_ABS {
        start_time
    } else {
        0.0
    };
    let duration = (stop_time - time_origin).max(0.0);

    // Parse optional `NiTextKeyExtraData` events (`name: i32, num_keys: u32, [(time: f32, str_idx: i32)]`).
    let mut text_keys = Vec::new();
    if text_keys_idx >= 0
        && (text_keys_idx as usize) < num_blocks
        && block_type(text_keys_idx as usize) == "NiTextKeyExtraData"
    {
        let mut tr = Reader::new(block_slices[text_keys_idx as usize]);
        if tr.read_i32().is_ok() {
            if let Ok(cnt) = tr.read_u32() {
                let n = (cnt as usize).min(256);
                text_keys.reserve(n);
                for _ in 0..n {
                    let Ok(t) = tr.read_f32() else { break };
                    let Ok(sidx) = tr.read_i32() else { break };
                    let label = resolve_str(sidx);
                    if !label.is_empty() && t.is_finite() {
                        text_keys.push(((t - time_origin).max(0.0), label));
                    }
                }
            }
        }
    }

    let mut tracks: HashMap<String, BoneTrack> = HashMap::new();

    for (node_name, interp_idx, priority) in controlled_blocks {
        if node_name.is_empty() || interp_idx < 0 || (interp_idx as usize) >= num_blocks {
            continue;
        }
        let iidx = interp_idx as usize;
        let is_transform = block_type(iidx) == "NiTransformInterpolator";
        let track_opt = match block_type(iidx) {
            "NiTransformInterpolator" => {
                parse_transform_interpolator(block_slices[iidx], block_slices, block_type).ok()
            }
            "NiBSplineCompTransformInterpolator" => parse_bspline_comp_interpolator(
                block_slices[iidx],
                block_slices,
                block_type,
                spline_cache,
                basis_cache,
                duration,
            )
            .ok(),
            "NiBSplineTransformInterpolator" => parse_bspline_float_interpolator(
                block_slices[iidx],
                block_slices,
                block_type,
                spline_cache,
                basis_cache,
                duration,
            )
            .ok(),
            _ => None,
        };

        if let Some(mut tr) = track_opt {
            tr.priority = priority;
            if is_transform && time_origin.abs() > 1e-5 {
                for (t, _) in &mut tr.rot_keys {
                    *t = (*t - time_origin).max(0.0);
                }
                for (t, _) in &mut tr.trans_keys {
                    *t = (*t - time_origin).max(0.0);
                }
                for (t, _) in &mut tr.scale_keys {
                    *t = (*t - time_origin).max(0.0);
                }
            }
            if tr.has_any_data() {
                tracks.insert(node_name.to_ascii_lowercase(), tr);
            }
        }
    }

    Ok(KfClip {
        name: seq_name,
        duration,
        cycle_type,
        frequency: if frequency.is_finite() && frequency > 0.01 {
            frequency
        } else {
            1.0
        },
        weight,
        accum_root,
        text_keys,
        tracks,
    })
}

fn valid_vec3(x: f32, y: f32, z: f32) -> Option<Vec3> {
    if x.is_finite()
        && y.is_finite()
        && z.is_finite()
        && x.abs() < SENTINEL_ABS
        && y.abs() < SENTINEL_ABS
        && z.abs() < SENTINEL_ABS
    {
        Some(Vec3::new(x, y, z))
    } else {
        None
    }
}

fn valid_quat(w: f32, x: f32, y: f32, z: f32) -> Option<Quat> {
    if w.is_finite()
        && x.is_finite()
        && y.is_finite()
        && z.is_finite()
        && w.abs() < SENTINEL_ABS
        && x.abs() < SENTINEL_ABS
        && y.abs() < SENTINEL_ABS
        && z.abs() < SENTINEL_ABS
    {
        let len_sq = w * w + x * x + y * y + z * z;
        if len_sq > 1e-6 {
            return Some(Quat::new(w, x, y, z).normalize());
        }
    }
    None
}

fn valid_scale(s: f32) -> Option<f32> {
    if s.is_finite() && s.abs() < SENTINEL_ABS && s > 1e-4 && s < 100.0 {
        Some(s)
    } else {
        None
    }
}

fn parse_transform_interpolator<'a, F>(
    slice: &[u8],
    blocks: &[&'a [u8]],
    block_type: &F,
) -> Result<BoneTrack>
where
    F: Fn(usize) -> &'a str,
{
    let mut r = Reader::new(slice);
    let tx = r.read_f32()?;
    let ty = r.read_f32()?;
    let tz = r.read_f32()?;
    let qw = r.read_f32()?;
    let qx = r.read_f32()?;
    let qy = r.read_f32()?;
    let qz = r.read_f32()?;
    let sc = r.read_f32()?;
    let data_idx = r.read_i32()?;

    let mut track = BoneTrack {
        priority: 0,
        base_translation: valid_vec3(tx, ty, tz),
        base_rotation: valid_quat(qw, qx, qy, qz),
        base_scale: valid_scale(sc),
        rot_keys: Vec::new(),
        trans_keys: Vec::new(),
        scale_keys: Vec::new(),
    };

    if data_idx >= 0
        && (data_idx as usize) < blocks.len()
        && block_type(data_idx as usize) == "NiTransformData"
    {
        let _ = parse_transform_data(blocks[data_idx as usize], &mut track);
    }

    Ok(track)
}

fn parse_transform_data(slice: &[u8], track: &mut BoneTrack) -> Result<()> {
    let mut r = Reader::new(slice);

    // 1. Rotation keys
    let num_rot = r.read_u32()? as usize;
    if num_rot > 0 {
        let rot_type = r.read_u32()?;
        match rot_type {
            1 | 2 => {
                // LINEAR_KEY / QUADRATIC_KEY: (time, w, x, y, z)
                track.rot_keys.reserve(num_rot.min(512));
                for _ in 0..num_rot {
                    let t = r.read_f32()?;
                    let qw = r.read_f32()?;
                    let qx = r.read_f32()?;
                    let qy = r.read_f32()?;
                    let qz = r.read_f32()?;
                    if let Some(q) = valid_quat(qw, qx, qy, qz) {
                        track.rot_keys.push((t, q));
                    }
                }
            }
            3 => {
                // TBC_KEY: (time, w, x, y, z, t, b, c)
                track.rot_keys.reserve(num_rot.min(512));
                for _ in 0..num_rot {
                    let t = r.read_f32()?;
                    let qw = r.read_f32()?;
                    let qx = r.read_f32()?;
                    let qy = r.read_f32()?;
                    let qz = r.read_f32()?;
                    r.skip(12)?;
                    if let Some(q) = valid_quat(qw, qx, qy, qz) {
                        track.rot_keys.push((t, q));
                    }
                }
            }
            4 => {
                // XYZ_ROTATION_KEY: 3 separate float KeyGroups (X, Y, Z Euler radians)
                let kx = read_float_key_group(&mut r)?;
                let ky = read_float_key_group(&mut r)?;
                let kz = read_float_key_group(&mut r)?;
                let mut times: Vec<f32> = Vec::new();
                for &(t, _) in kx.iter().chain(ky.iter()).chain(kz.iter()) {
                    if !times.iter().any(|&ex| (ex - t).abs() < 1e-4) {
                        times.push(t);
                    }
                }
                times.sort_by(|a, b| a.total_cmp(b));
                for t in times {
                    let rx = if kx.is_empty() { 0.0 } else { sample_f32_keys(&kx, t) };
                    let ry = if ky.is_empty() { 0.0 } else { sample_f32_keys(&ky, t) };
                    let rz = if kz.is_empty() { 0.0 } else { sample_f32_keys(&kz, t) };
                    track.rot_keys.push((t, Quat::from_euler_xyz(rx, ry, rz)));
                }
            }
            _ => return Ok(()),
        }
    }

    // 2. Translation keys
    if r.remaining() < 4 {
        return Ok(());
    }
    let num_trans = r.read_u32()? as usize;
    if num_trans > 0 {
        let ttype = r.read_u32()?;
        track.trans_keys.reserve(num_trans.min(512));
        for _ in 0..num_trans {
            let t = r.read_f32()?;
            let x = r.read_f32()?;
            let y = r.read_f32()?;
            let z = r.read_f32()?;
            match ttype {
                1 => {}
                2 => r.skip(24)?, // forward + backward tangent Vec3s
                3 => r.skip(12)?, // TBC floats
                _ => return Ok(()),
            }
            if let Some(v) = valid_vec3(x, y, z) {
                track.trans_keys.push((t, v));
            }
        }
    }

    // 3. Scale keys
    if r.remaining() < 4 {
        return Ok(());
    }
    let num_scale = r.read_u32()? as usize;
    if num_scale > 0 {
        let stype = r.read_u32()?;
        track.scale_keys.reserve(num_scale.min(512));
        for _ in 0..num_scale {
            let t = r.read_f32()?;
            let v = r.read_f32()?;
            match stype {
                1 => {}
                2 => r.skip(8)?,
                3 => r.skip(12)?,
                _ => return Ok(()),
            }
            if let Some(sc) = valid_scale(v) {
                track.scale_keys.push((t, sc));
            }
        }
    }

    Ok(())
}

fn read_float_key_group(r: &mut Reader<'_>) -> Result<Vec<(f32, f32)>> {
    let n = r.read_u32()? as usize;
    if n == 0 {
        return Ok(Vec::new());
    }
    let ktype = r.read_u32()?;
    let mut out = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        let t = r.read_f32()?;
        let v = r.read_f32()?;
        match ktype {
            1 => {}
            2 => r.skip(8)?,
            3 => r.skip(12)?,
            _ => break,
        }
        if t.is_finite() && v.is_finite() {
            out.push((t, v));
        }
    }
    Ok(out)
}

fn get_spline_data<'a, F>(
    idx: i32,
    blocks: &[&'a [u8]],
    block_type: &F,
    cache: &mut HashMap<usize, ParsedBSplineData>,
) -> Option<usize>
where
    F: Fn(usize) -> &'a str,
{
    if idx < 0 || (idx as usize) >= blocks.len() {
        return None;
    }
    let u = idx as usize;
    if block_type(u) != "NiBSplineData" {
        return None;
    }
    if !cache.contains_key(&u) {
        let mut r = Reader::new(blocks[u]);
        let nf = r.read_u32().ok()? as usize;
        let mut float_cp = Vec::with_capacity(nf);
        for _ in 0..nf {
            float_cp.push(r.read_f32().ok()?);
        }
        let nc = r.read_u32().ok()? as usize;
        let mut compact_cp = Vec::with_capacity(nc);
        for _ in 0..nc {
            compact_cp.push(r.read_i16().ok()?);
        }
        cache.insert(u, ParsedBSplineData { float_cp, compact_cp });
    }
    Some(u)
}

fn get_basis_cp_count<'a, F>(
    idx: i32,
    blocks: &[&'a [u8]],
    block_type: &F,
    cache: &mut HashMap<usize, usize>,
) -> Option<usize>
where
    F: Fn(usize) -> &'a str,
{
    if idx < 0 || (idx as usize) >= blocks.len() {
        return None;
    }
    let u = idx as usize;
    if block_type(u) != "NiBSplineBasisData" {
        return None;
    }
    if let Some(&cnt) = cache.get(&u) {
        return Some(cnt);
    }
    let mut r = Reader::new(blocks[u]);
    let cnt = r.read_u32().ok()? as usize;
    cache.insert(u, cnt);
    Some(cnt)
}

#[allow(clippy::too_many_arguments)]
fn parse_bspline_comp_interpolator<'a, F>(
    slice: &[u8],
    blocks: &[&'a [u8]],
    block_type: &F,
    spline_cache: &mut HashMap<usize, ParsedBSplineData>,
    basis_cache: &mut HashMap<usize, usize>,
    seq_duration: f32,
) -> Result<BoneTrack>
where
    F: Fn(usize) -> &'a str,
{
    let mut r = Reader::new(slice);
    let start_time = r.read_f32()?;
    let stop_time = r.read_f32()?;
    let spline_idx = r.read_i32()?;
    let basis_idx = r.read_i32()?;

    let tx = r.read_f32()?;
    let ty = r.read_f32()?;
    let tz = r.read_f32()?;
    let qw = r.read_f32()?;
    let qx = r.read_f32()?;
    let qy = r.read_f32()?;
    let qz = r.read_f32()?;
    let sc = r.read_f32()?;

    let trans_off = r.read_i32()?;
    let rot_off = r.read_i32()?;
    let scale_off = r.read_i32()?;

    let trans_bias = r.read_f32()?;
    let trans_mult = r.read_f32()?;
    let rot_bias = r.read_f32()?;
    let rot_mult = r.read_f32()?;
    let scale_bias = r.read_f32()?;
    let scale_mult = r.read_f32()?;

    let mut track = BoneTrack {
        priority: 0,
        base_translation: valid_vec3(tx, ty, tz),
        base_rotation: valid_quat(qw, qx, qy, qz),
        base_scale: valid_scale(sc),
        rot_keys: Vec::new(),
        trans_keys: Vec::new(),
        scale_keys: Vec::new(),
    };

    let Some(skey) = get_spline_data(spline_idx, blocks, block_type, spline_cache) else {
        return Ok(track);
    };
    let Some(num_cp) = get_basis_cp_count(basis_idx, blocks, block_type, basis_cache) else {
        return Ok(track);
    };
    if num_cp < 2 {
        return Ok(track);
    }

    let sdata = &spline_cache[&skey];
    let dur = (stop_time - start_time).max(seq_duration).max(0.01);
    // Bake B-spline into compact uniformly-spaced keyframes (~15 Hz, 16..=256 samples)
    // for fast O(log K) playback & compact `.obanim` storage.
    let sample_count = ((dur * 15.0).ceil() as usize).clamp(16, 256).min(num_cp.max(2));

    let valid_off = |off: i32, stride: usize| -> Option<usize> {
        if off < 0 || off == 65535 {
            return None;
        }
        let u = off as usize;
        if u + num_cp * stride <= sdata.compact_cp.len() {
            Some(u)
        } else {
            None
        }
    };

    if let Some(off) = valid_off(rot_off, 4) {
        if rot_bias.abs() < SENTINEL_ABS && rot_mult.abs() < SENTINEL_ABS {
            track.rot_keys.reserve(sample_count);
            for si in 0..sample_count {
                let u = if sample_count > 1 {
                    si as f32 / (sample_count - 1) as f32
                } else {
                    0.0
                };
                let v = eval_cubic_bspline_compact::<4>(
                    &sdata.compact_cp[off..off + num_cp * 4],
                    num_cp,
                    u,
                    rot_bias,
                    rot_mult,
                );
                if let Some(q) = valid_quat(v[0], v[1], v[2], v[3]) {
                    track.rot_keys.push((u * dur, q));
                }
            }
        }
    }

    if let Some(off) = valid_off(trans_off, 3) {
        if trans_bias.abs() < SENTINEL_ABS && trans_mult.abs() < SENTINEL_ABS {
            track.trans_keys.reserve(sample_count);
            for si in 0..sample_count {
                let u = if sample_count > 1 {
                    si as f32 / (sample_count - 1) as f32
                } else {
                    0.0
                };
                let v = eval_cubic_bspline_compact::<3>(
                    &sdata.compact_cp[off..off + num_cp * 3],
                    num_cp,
                    u,
                    trans_bias,
                    trans_mult,
                );
                if let Some(tv) = valid_vec3(v[0], v[1], v[2]) {
                    track.trans_keys.push((u * dur, tv));
                }
            }
        }
    }

    if let Some(off) = valid_off(scale_off, 1) {
        if scale_bias.abs() < SENTINEL_ABS && scale_mult.abs() < SENTINEL_ABS {
            track.scale_keys.reserve(sample_count);
            for si in 0..sample_count {
                let u = if sample_count > 1 {
                    si as f32 / (sample_count - 1) as f32
                } else {
                    0.0
                };
                let v = eval_cubic_bspline_compact::<1>(
                    &sdata.compact_cp[off..off + num_cp],
                    num_cp,
                    u,
                    scale_bias,
                    scale_mult,
                );
                if let Some(sv) = valid_scale(v[0]) {
                    track.scale_keys.push((u * dur, sv));
                }
            }
        }
    }

    Ok(track)
}

#[allow(clippy::too_many_arguments)]
fn parse_bspline_float_interpolator<'a, F>(
    slice: &[u8],
    blocks: &[&'a [u8]],
    block_type: &F,
    spline_cache: &mut HashMap<usize, ParsedBSplineData>,
    basis_cache: &mut HashMap<usize, usize>,
    seq_duration: f32,
) -> Result<BoneTrack>
where
    F: Fn(usize) -> &'a str,
{
    let mut r = Reader::new(slice);
    let start_time = r.read_f32()?;
    let stop_time = r.read_f32()?;
    let spline_idx = r.read_i32()?;
    let basis_idx = r.read_i32()?;

    let tx = r.read_f32()?;
    let ty = r.read_f32()?;
    let tz = r.read_f32()?;
    let qw = r.read_f32()?;
    let qx = r.read_f32()?;
    let qy = r.read_f32()?;
    let qz = r.read_f32()?;
    let sc = r.read_f32()?;

    let trans_off = r.read_i32()?;
    let rot_off = r.read_i32()?;
    let scale_off = r.read_i32()?;

    let mut track = BoneTrack {
        priority: 0,
        base_translation: valid_vec3(tx, ty, tz),
        base_rotation: valid_quat(qw, qx, qy, qz),
        base_scale: valid_scale(sc),
        rot_keys: Vec::new(),
        trans_keys: Vec::new(),
        scale_keys: Vec::new(),
    };

    let Some(skey) = get_spline_data(spline_idx, blocks, block_type, spline_cache) else {
        return Ok(track);
    };
    let Some(num_cp) = get_basis_cp_count(basis_idx, blocks, block_type, basis_cache) else {
        return Ok(track);
    };
    if num_cp < 2 {
        return Ok(track);
    }

    let sdata = &spline_cache[&skey];
    let dur = (stop_time - start_time).max(seq_duration).max(0.01);
    let sample_count = ((dur * 15.0).ceil() as usize).clamp(16, 256).min(num_cp.max(2));

    let valid_off = |off: i32, stride: usize| -> Option<usize> {
        if off < 0 || off == 65535 {
            return None;
        }
        let u = off as usize;
        if u + num_cp * stride <= sdata.float_cp.len() {
            Some(u)
        } else {
            None
        }
    };

    if let Some(off) = valid_off(rot_off, 4) {
        track.rot_keys.reserve(sample_count);
        for si in 0..sample_count {
            let u = if sample_count > 1 {
                si as f32 / (sample_count - 1) as f32
            } else {
                0.0
            };
            let v = eval_cubic_bspline_float::<4>(&sdata.float_cp[off..off + num_cp * 4], num_cp, u);
            if let Some(q) = valid_quat(v[0], v[1], v[2], v[3]) {
                track.rot_keys.push((u * dur, q));
            }
        }
    }

    if let Some(off) = valid_off(trans_off, 3) {
        track.trans_keys.reserve(sample_count);
        for si in 0..sample_count {
            let u = if sample_count > 1 {
                si as f32 / (sample_count - 1) as f32
            } else {
                0.0
            };
            let v = eval_cubic_bspline_float::<3>(&sdata.float_cp[off..off + num_cp * 3], num_cp, u);
            if let Some(tv) = valid_vec3(v[0], v[1], v[2]) {
                track.trans_keys.push((u * dur, tv));
            }
        }
    }

    if let Some(off) = valid_off(scale_off, 1) {
        track.scale_keys.reserve(sample_count);
        for si in 0..sample_count {
            let u = if sample_count > 1 {
                si as f32 / (sample_count - 1) as f32
            } else {
                0.0
            };
            let v = eval_cubic_bspline_float::<1>(&sdata.float_cp[off..off + num_cp], num_cp, u);
            if let Some(sv) = valid_scale(v[0]) {
                track.scale_keys.push((u * dur, sv));
            }
        }
    }

    Ok(track)
}

/// Evaluate clamped uniform cubic B-spline basis weights `(first_cp_index, [w0, w1, w2, w3])`
/// matching Gamebryo's `NiBSplineBasis<float, 3>` open-uniform knot vector.
fn cubic_bspline_basis(num_cp: usize, u_norm: f32) -> (usize, [f32; 4]) {
    if num_cp <= 4 {
        let u = u_norm.clamp(0.0, 1.0);
        let om = 1.0 - u;
        return (
            0,
            [
                om * om * om,
                3.0 * u * om * om,
                3.0 * u * u * om,
                u * u * u,
            ],
        );
    }
    let degree = 3usize;
    let max_knot = (num_cp - degree) as f32;
    let t = (u_norm.clamp(0.0, 1.0)) * max_knot;

    // Clamped open uniform knot vector of length num_cp + degree + 1:
    // [0, 0, 0, 0, 1, 2, ..., max_knot-1, max_knot, max_knot, max_knot, max_knot]
    let knot = |i: usize| -> f32 {
        if i <= degree {
            0.0
        } else if i >= num_cp {
            max_knot
        } else {
            (i - degree) as f32
        }
    };

    let span = if t >= max_knot {
        num_cp - 1
    } else {
        (t.floor() as usize + degree).min(num_cp - 1)
    };

    // Cox-de Boor recurrence for degree 3
    let mut n = [0.0f32; 4];
    n[0] = 1.0;
    for d in 1..=3 {
        let mut next = [0.0f32; 4];
        for r in 0..d {
            let idx = span - d + 1 + r;
            let left = t - knot(idx);
            let right = knot(idx + d) - t;
            let denom = knot(idx + d) - knot(idx);
            if denom > 1e-6 {
                let saved = n[r] / denom;
                next[r] += right * saved;
                next[r + 1] += left * saved;
            }
        }
        n = next;
    }

    (span - 3, n)
}

fn eval_cubic_bspline_compact<const D: usize>(
    compact: &[i16],
    num_cp: usize,
    u: f32,
    bias: f32,
    mult: f32,
) -> [f32; D] {
    let (base, w) = cubic_bspline_basis(num_cp, u);
    let mut out = [0.0f32; D];
    for k in 0..4 {
        let ci = (base + k).min(num_cp - 1);
        let wk = w[k];
        for d in 0..D {
            let raw = compact[ci * D + d] as f32 / 32767.0;
            out[d] += wk * (bias + mult * raw);
        }
    }
    out
}

fn eval_cubic_bspline_float<const D: usize>(floats: &[f32], num_cp: usize, u: f32) -> [f32; D] {
    let (base, w) = cubic_bspline_basis(num_cp, u);
    let mut out = [0.0f32; D];
    for k in 0..4 {
        let ci = (base + k).min(num_cp - 1);
        let wk = w[k];
        for d in 0..D {
            out[d] += wk * floats[ci * D + d];
        }
    }
    out
}

fn sample_quat_keys(keys: &[(f32, Quat)], time: f32) -> Quat {
    if keys.len() == 1 || time <= keys[0].0 {
        return keys[0].1;
    }
    let last = keys.len() - 1;
    if time >= keys[last].0 {
        return keys[last].1;
    }
    let idx = keys.partition_point(|&(t, _)| t <= time).saturating_sub(1);
    let (t0, q0) = keys[idx];
    let (t1, q1) = keys[idx + 1];
    let dt = (t1 - t0).max(1e-5);
    q0.slerp(q1, ((time - t0) / dt).clamp(0.0, 1.0))
}

fn sample_vec3_keys(keys: &[(f32, Vec3)], time: f32) -> Vec3 {
    if keys.len() == 1 || time <= keys[0].0 {
        return keys[0].1;
    }
    let last = keys.len() - 1;
    if time >= keys[last].0 {
        return keys[last].1;
    }
    let idx = keys.partition_point(|&(t, _)| t <= time).saturating_sub(1);
    let (t0, v0) = keys[idx];
    let (t1, v1) = keys[idx + 1];
    let dt = (t1 - t0).max(1e-5);
    v0.lerp(v1, ((time - t0) / dt).clamp(0.0, 1.0))
}

fn sample_f32_keys(keys: &[(f32, f32)], time: f32) -> f32 {
    if keys.len() == 1 || time <= keys[0].0 {
        return keys[0].1;
    }
    let last = keys.len() - 1;
    if time >= keys[last].0 {
        return keys[last].1;
    }
    let idx = keys.partition_point(|&(t, _)| t <= time).saturating_sub(1);
    let (t0, v0) = keys[idx];
    let (t1, v1) = keys[idx + 1];
    let dt = (t1 - t0).max(1e-5);
    let frac = ((time - t0) / dt).clamp(0.0, 1.0);
    v0 + (v1 - v0) * frac
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized_str(s: &str) -> Vec<u8> {
        let mut out = (s.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(s.as_bytes());
        out
    }

    fn short_str(s: &str) -> Vec<u8> {
        let mut out = vec![(s.len() + 1) as u8];
        out.extend_from_slice(s.as_bytes());
        out.push(0);
        out
    }

    #[test]
    fn kf_parses_controller_sequence_and_samples_slerp_and_lerp() {
        // Build minimal valid NIF 20.2.0.7 .kf with:
        // Block 0: NiControllerSequence ("Idle", 1 controlled block "Bip01 Spine" -> block 1)
        // Block 1: NiTransformInterpolator -> data block 2
        // Block 2: NiTransformData (2 linear quat rot keys + 2 linear translation keys)
        let mut b0 = Vec::new();
        b0.extend_from_slice(&0i32.to_le_bytes()); // seq name = strings[0] ("Idle")
        b0.extend_from_slice(&1u32.to_le_bytes()); // num_cb = 1
        b0.extend_from_slice(&1u32.to_le_bytes()); // grow_by
        // ControlledBlock 0
        b0.extend_from_slice(&1i32.to_le_bytes()); // interp = block 1
        b0.extend_from_slice(&(-1i32).to_le_bytes()); // ctrl
        b0.push(20); // priority
        b0.extend_from_slice(&1i32.to_le_bytes()); // node_name = strings[1] ("Bip01 Spine")
        b0.extend_from_slice(&(-1i32).to_le_bytes()); // prop_type
        b0.extend_from_slice(&(-1i32).to_le_bytes()); // ctrl_type
        b0.extend_from_slice(&(-1i32).to_le_bytes()); // ctrl_id
        b0.extend_from_slice(&(-1i32).to_le_bytes()); // interp_id
        // Tail
        b0.extend_from_slice(&1.0f32.to_le_bytes()); // weight
        b0.extend_from_slice(&(-1i32).to_le_bytes()); // text_keys
        b0.extend_from_slice(&0u32.to_le_bytes()); // cycle_type = Loop
        b0.extend_from_slice(&1.0f32.to_le_bytes()); // freq
        b0.extend_from_slice(&0.0f32.to_le_bytes()); // start_time
        b0.extend_from_slice(&2.0f32.to_le_bytes()); // stop_time
        b0.extend_from_slice(&(-1i32).to_le_bytes()); // manager
        b0.extend_from_slice(&2i32.to_le_bytes()); // accum_root = strings[2] ("Bip01")
        b0.extend_from_slice(&0u16.to_le_bytes()); // anim_notes

        let mut b1 = Vec::new();
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] {
            b1.extend_from_slice(&v.to_le_bytes());
        }
        b1.extend_from_slice(&2i32.to_le_bytes()); // data = block 2

        let q0 = Quat::IDENTITY;
        let q1 = Quat::from_euler_xyz(0.0, 0.0, std::f32::consts::FRAC_PI_2);
        let mut b2 = Vec::new();
        // 2 linear rotation keys
        b2.extend_from_slice(&2u32.to_le_bytes());
        b2.extend_from_slice(&1u32.to_le_bytes());
        for (t, q) in [(0.0f32, q0), (2.0f32, q1)] {
            for v in [t, q.w, q.x, q.y, q.z] {
                b2.extend_from_slice(&v.to_le_bytes());
            }
        }
        // 2 linear translation keys
        b2.extend_from_slice(&2u32.to_le_bytes());
        b2.extend_from_slice(&1u32.to_le_bytes());
        for (t, p) in [(0.0f32, [0.0f32, 0.0, 10.0]), (2.0f32, [0.0, 0.0, 20.0])] {
            for v in [t, p[0], p[1], p[2]] {
                b2.extend_from_slice(&v.to_le_bytes());
            }
        }
        // 0 scale keys
        b2.extend_from_slice(&0u32.to_le_bytes());

        let types = [
            "NiControllerSequence",
            "NiTransformInterpolator",
            "NiTransformData",
        ];
        let strings = ["Idle", "Bip01 Spine", "Bip01"];
        let blocks = [&b0, &b1, &b2];

        let mut buf = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
        buf.extend_from_slice(&0x1402_0007u32.to_le_bytes());
        buf.push(1);
        buf.extend_from_slice(&11u32.to_le_bytes());
        buf.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        buf.extend_from_slice(&34u32.to_le_bytes());
        buf.extend_from_slice(&short_str("test"));
        buf.extend_from_slice(&short_str("test"));
        buf.extend_from_slice(&short_str("test"));
        buf.extend_from_slice(&(types.len() as u16).to_le_bytes());
        for t in types {
            buf.extend_from_slice(&sized_str(t));
        }
        for i in 0..blocks.len() {
            buf.extend_from_slice(&(i as u16).to_le_bytes());
        }
        for b in blocks {
            buf.extend_from_slice(&(b.len() as u32).to_le_bytes());
        }
        buf.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        buf.extend_from_slice(&16u32.to_le_bytes());
        for s in strings {
            buf.extend_from_slice(&sized_str(s));
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // num_groups
        for b in blocks {
            buf.extend_from_slice(b);
        }

        let clip = parse_kf(&buf).expect("parse synthetic .kf");
        assert_eq!(clip.name, "Idle");
        assert!((clip.duration - 2.0).abs() < 1e-4);
        assert_eq!(clip.accum_root.as_deref(), Some("bip01"));

        let s_mid = clip.sample_bone("Bip01 Spine", 1.0).unwrap();
        let tr = s_mid.translation.unwrap();
        assert!((tr.z - 15.0).abs() < 1e-3);
        let m = s_mid.rotation.unwrap().to_mat3();
        let rx = m.mul_vec3(Vec3::X);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        assert!((rx.x - half).abs() < 1e-3);
        assert!((rx.y - half).abs() < 1e-3);

        // Looping wrap: t=3.0 wraps to t=1.0
        let s_wrap = clip.sample_bone("bip01 spine", 3.0).unwrap();
        assert!((s_wrap.translation.unwrap().z - 15.0).abs() < 1e-3);
    }

    #[test]
    fn cubic_bspline_endpoints_match_first_and_last_control_point() {
        let cps: Vec<f32> = vec![
            1.0, 2.0, 3.0, //
            4.0, 5.0, 6.0, //
            7.0, 8.0, 9.0, //
            10.0, 11.0, 12.0, //
            13.0, 14.0, 15.0, //
            16.0, 17.0, 18.0, //
        ];
        let p0 = eval_cubic_bspline_float::<3>(&cps, 6, 0.0);
        let p1 = eval_cubic_bspline_float::<3>(&cps, 6, 1.0);
        assert!((p0[0] - 1.0).abs() < 1e-4 && (p0[2] - 3.0).abs() < 1e-4);
        assert!((p1[0] - 16.0).abs() < 1e-4 && (p1[2] - 18.0).abs() < 1e-4);
    }
}
