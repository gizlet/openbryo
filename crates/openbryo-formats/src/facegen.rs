//! Pure-Rust FaceGen `.egm` (`FREGM002`) and `.tri` (`FRTRI003`) binary morph parsers
//! and bind-pose / lip-sync vertex morph evaluators for Fallout: New Vegas heads.

use crate::lip::LipPose;
use crate::math::Vec3;
use crate::{FormatError, Result};

const EGM_MAGIC: &[u8; 8] = b"FREGM002";
const TRI_MAGIC: &[u8; 8] = b"FRTRI003";
const HEADER_LEN: usize = 64;

#[inline]
fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn f32_le(b: &[u8]) -> f32 {
    f32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn i16_le(b: &[u8]) -> i16 {
    i16::from_le_bytes([b[0], b[1]])
}

/// One quantized delta morph channel in a FaceGen `.egm` file.
#[derive(Clone, Debug)]
pub struct EgmMorph {
    pub scale: f32,
    pub deltas: Vec<[i16; 3]>,
}

/// Parsed FaceGen `.egm` (`FREGM002`) geometry morph basis (typically 50 symmetric + 30 asymmetric).
///
/// Note: In Fallout: New Vegas, `head*.egm` stores `nif_vertex_count + tri_stat_vertex_count`
/// vertices, where the leading `0..nif_vertex_count` vertices match `head*.nif` and `head*.tri`
/// 1-to-1 in identical vertex order.
#[derive(Clone, Debug)]
pub struct EgmFile {
    pub num_vertices: usize,
    pub sym_morphs: Vec<EgmMorph>,
    pub asym_morphs: Vec<EgmMorph>,
}

impl EgmFile {
    /// Apply `NPC_` `FGGS` (symmetric) and `FGGA` (asymmetric) morph weights to `positions` once
    /// in bind pose, clamping each vertex's total displacement magnitude to `max_vertex_disp`
    /// (world units) so extreme/corrupt weights can never explode a head.
    ///
    /// Returns the maximum vertex displacement applied across all vertices.
    pub fn apply_to_positions(
        &self,
        positions: &mut [Vec3],
        fggs: Option<&[f32; 50]>,
        fgga: Option<&[f32; 30]>,
        max_vertex_disp: f32,
    ) -> f32 {
        if positions.is_empty() || positions.len() > self.num_vertices {
            return 0.0;
        }
        if fggs.is_none() && fgga.is_none() {
            return 0.0;
        }

        let nv = positions.len();
        let mut accum = vec![[0.0f32; 3]; nv];

        if let Some(weights) = fggs {
            let count = weights.len().min(self.sym_morphs.len());
            for (w, morph) in weights[..count].iter().copied().zip(&self.sym_morphs) {
                if !w.is_finite() || w.abs() <= 1e-6 || !morph.scale.is_finite() {
                    continue;
                }
                let k = w.clamp(-12.0, 12.0) * morph.scale;
                for (dst, d) in accum.iter_mut().zip(&morph.deltas[..nv]) {
                    dst[0] += (d[0] as f32) * k;
                    dst[1] += (d[1] as f32) * k;
                    dst[2] += (d[2] as f32) * k;
                }
            }
        }

        if let Some(weights) = fgga {
            let count = weights.len().min(self.asym_morphs.len());
            for (w, morph) in weights[..count].iter().copied().zip(&self.asym_morphs) {
                if !w.is_finite() || w.abs() <= 1e-6 || !morph.scale.is_finite() {
                    continue;
                }
                let k = w.clamp(-12.0, 12.0) * morph.scale;
                for (dst, d) in accum.iter_mut().zip(&morph.deltas[..nv]) {
                    dst[0] += (d[0] as f32) * k;
                    dst[1] += (d[1] as f32) * k;
                    dst[2] += (d[2] as f32) * k;
                }
            }
        }

        let max_d = max_vertex_disp.max(0.01);
        let mut max_applied = 0.0f32;
        for (p, d) in positions.iter_mut().zip(&accum) {
            if !d[0].is_finite() || !d[1].is_finite() || !d[2].is_finite() {
                continue;
            }
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if len <= 1e-7 {
                continue;
            }
            let scale = if len > max_d { max_d / len } else { 1.0 };
            let applied = len * scale;
            if applied > max_applied {
                max_applied = applied;
            }
            p.x += d[0] * scale;
            p.y += d[1] * scale;
            p.z += d[2] * scale;
        }
        max_applied
    }
}

/// Parse a binary FaceGen `.egm` (`FREGM002`) file.
pub fn parse_egm(data: &[u8]) -> Result<EgmFile> {
    if data.len() < HEADER_LEN {
        return Err(FormatError::InvalidData("EGM file shorter than 64-byte header".into()));
    }
    if &data[0..8] != EGM_MAGIC {
        return Err(FormatError::InvalidData("invalid EGM magic (expected FREGM002)".into()));
    }
    let num_vertices = u32_le(&data[8..12]) as usize;
    let num_sym = u32_le(&data[12..16]) as usize;
    let num_asym = u32_le(&data[16..20]) as usize;

    if num_vertices == 0 || num_vertices > 200_000 {
        return Err(FormatError::InvalidData(format!(
            "unreasonable EGM vertex count {num_vertices}"
        )));
    }
    let morph_stride = 4usize
        .checked_add(num_vertices.checked_mul(6).ok_or_else(|| {
            FormatError::InvalidData("EGM morph stride overflow".into())
        })?)
        .ok_or_else(|| FormatError::InvalidData("EGM morph stride overflow".into()))?;
    let total_morphs = num_sym
        .checked_add(num_asym)
        .ok_or_else(|| FormatError::InvalidData("EGM morph count overflow".into()))?;
    let expected = HEADER_LEN
        .checked_add(total_morphs.checked_mul(morph_stride).ok_or_else(|| {
            FormatError::InvalidData("EGM total size overflow".into())
        })?)
        .ok_or_else(|| FormatError::InvalidData("EGM total size overflow".into()))?;
    if data.len() < expected {
        return Err(FormatError::InvalidData(format!(
            "truncated EGM file: {} < expected {expected}",
            data.len()
        )));
    }

    let mut pos = HEADER_LEN;
    let mut read_morphs = |count: usize| -> Vec<EgmMorph> {
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let scale = f32_le(&data[pos..pos + 4]);
            pos += 4;
            let mut deltas = Vec::with_capacity(num_vertices);
            for _ in 0..num_vertices {
                let dx = i16_le(&data[pos..pos + 2]);
                let dy = i16_le(&data[pos + 2..pos + 4]);
                let dz = i16_le(&data[pos + 4..pos + 6]);
                pos += 6;
                deltas.push([dx, dy, dz]);
            }
            out.push(EgmMorph { scale, deltas });
        }
        out
    };

    let sym_morphs = read_morphs(num_sym);
    let asym_morphs = read_morphs(num_asym);

    Ok(EgmFile {
        num_vertices,
        sym_morphs,
        asym_morphs,
    })
}

/// Named differential morph target inside a FaceGen `.tri` (`FRTRI003`) file.
#[derive(Clone, Debug)]
pub struct TriDiffMorph {
    pub name: String,
    pub scale: f32,
    pub deltas: Vec<[i16; 3]>,
}

/// Named statistical/replacement vertex morph target inside a FaceGen `.tri` file
/// (used for `BlinkLeft`, `BlinkRight`, `SquintLeft`, `SquintRight`, `LookUp`/`LookDown`).
#[derive(Clone, Debug)]
pub struct TriStatMorph {
    pub name: String,
    pub vertex_indices: Vec<u32>,
    /// Per-indexed-vertex delta `target_pos - base_pos` precomputed from `mod_vertices`.
    pub deltas: Vec<[f32; 3]>,
}

/// Parsed FaceGen `.tri` (`FRTRI003`) facial expression / viseme morph archive.
#[derive(Clone, Debug)]
pub struct TriFile {
    pub num_vertices: usize,
    pub base_vertices: Vec<[f32; 3]>,
    pub tris: Vec<[u32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub diff_morphs: Vec<TriDiffMorph>,
    pub stat_morphs: Vec<TriStatMorph>,
}

impl TriFile {
    /// Look up a named diff morph (case-insensitive, with Bethesda `"Eee"` <-> `"Ee"` aliasing).
    pub fn find_diff_morph(&self, name: &str) -> Option<&TriDiffMorph> {
        self.diff_morphs.iter().find(|m| {
            m.name.eq_ignore_ascii_case(name)
                || (name.eq_ignore_ascii_case("Eee") && m.name.eq_ignore_ascii_case("Ee"))
                || (name.eq_ignore_ascii_case("Ee") && m.name.eq_ignore_ascii_case("Eee"))
        })
    }

    /// Look up a named stat morph (case-insensitive, e.g. `BlinkLeft`, `BlinkRight`).
    pub fn find_stat_morph(&self, name: &str) -> Option<&TriStatMorph> {
        self.stat_morphs
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// Apply active `.lip` viseme/blink/brow morph deltas into `positions` (which must be in the
    /// same local head mesh space & vertex count as `self.num_vertices`).
    ///
    /// Returns the maximum displacement magnitude applied.
    pub fn apply_lip_pose_deltas(
        &self,
        positions: &mut [Vec3],
        lip: LipPose,
        max_vertex_disp: f32,
    ) -> f32 {
        if positions.len() != self.num_vertices || self.num_vertices == 0 {
            return 0.0;
        }
        let nv = self.num_vertices;
        let mut accum = vec![[0.0f32; 3]; nv];
        let mut any = false;

        let mut add_diff = |morph_name: &str, weight: f32| {
            let w = weight.clamp(0.0, 1.25);
            if w <= 0.005 {
                return;
            }
            if let Some(m) = self.find_diff_morph(morph_name) {
                if m.scale.is_finite() && m.deltas.len() == nv {
                    let k = w * m.scale;
                    for (dst, d) in accum.iter_mut().zip(&m.deltas) {
                        dst[0] += (d[0] as f32) * k;
                        dst[1] += (d[1] as f32) * k;
                        dst[2] += (d[2] as f32) * k;
                    }
                    any = true;
                }
            }
        };

        // Dominant viseme driven by real FaceFX `.lip` frame when talking.
        let mouth_drive = (lip.jaw_open.max(lip.lip_round * 0.85).max(lip.lip_wide * 0.85))
            .clamp(0.0, 1.0);
        if lip.active && mouth_drive > 0.01 {
            let dom_name = lip.viseme_name();
            if dom_name.eq_ignore_ascii_case("BMP") {
                add_diff("BMP", (1.0 - lip.jaw_open).clamp(0.2, 0.8));
            } else {
                add_diff(dom_name, mouth_drive);
            }
            // Subtle secondary articulation from continuous jaw/round/wide channels.
            if !dom_name.eq_ignore_ascii_case("Aah") && !dom_name.eq_ignore_ascii_case("BigAah") {
                add_diff("Aah", lip.jaw_open * 0.30);
            }
            if !dom_name.eq_ignore_ascii_case("Oh") && !dom_name.eq_ignore_ascii_case("OohQ") {
                add_diff("Oh", lip.lip_round * 0.25);
            }
            if !dom_name.eq_ignore_ascii_case("Eee") {
                add_diff("Ee", lip.lip_wide * 0.25);
            }
        }

        if lip.brow_raise > 0.01 {
            let bw = lip.brow_raise.clamp(0.0, 1.0);
            add_diff("BrowUpLeft", bw);
            add_diff("BrowUpRight", bw);
        }

        if lip.blink > 0.01 {
            let bw = lip.blink.clamp(0.0, 1.0);
            for stat_name in ["BlinkLeft", "BlinkRight"] {
                if let Some(sm) = self.find_stat_morph(stat_name) {
                    for (&vi, d) in sm.vertex_indices.iter().zip(&sm.deltas) {
                        let idx = vi as usize;
                        if idx < nv {
                            accum[idx][0] += d[0] * bw;
                            accum[idx][1] += d[1] * bw;
                            accum[idx][2] += d[2] * bw;
                            any = true;
                        }
                    }
                }
            }
        }

        if !any {
            return 0.0;
        }

        let max_d = max_vertex_disp.max(0.01);
        let mut max_applied = 0.0f32;
        for (p, d) in positions.iter_mut().zip(&accum) {
            if !d[0].is_finite() || !d[1].is_finite() || !d[2].is_finite() {
                continue;
            }
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if len <= 1e-7 {
                continue;
            }
            let scale = if len > max_d { max_d / len } else { 1.0 };
            let applied = len * scale;
            if applied > max_applied {
                max_applied = applied;
            }
            p.x += d[0] * scale;
            p.y += d[1] * scale;
            p.z += d[2] * scale;
        }
        max_applied
    }
}

/// Parse a binary FaceGen `.tri` (`FRTRI003`) file.
pub fn parse_tri(data: &[u8]) -> Result<TriFile> {
    if data.len() < HEADER_LEN {
        return Err(FormatError::InvalidData("TRI file shorter than 64-byte header".into()));
    }
    if &data[0..8] != TRI_MAGIC {
        return Err(FormatError::InvalidData("invalid TRI magic (expected FRTRI003)".into()));
    }
    let num_vertices = u32_le(&data[8..12]) as usize;
    let num_tris = u32_le(&data[12..16]) as usize;
    let num_quads = u32_le(&data[16..20]) as usize;
    let num_uvs = u32_le(&data[28..32]) as usize;
    let num_diff = u32_le(&data[36..40]) as usize;
    let num_stat = u32_le(&data[40..44]) as usize;
    let num_stat_verts = u32_le(&data[44..48]) as usize;

    if num_vertices == 0 || num_vertices > 200_000 {
        return Err(FormatError::InvalidData(format!(
            "unreasonable TRI vertex count {num_vertices}"
        )));
    }

    let mut pos = HEADER_LEN;
    let ensure = |cur: usize, need: usize| -> Result<()> {
        if cur.checked_add(need).is_none_or(|end| end > data.len()) {
            return Err(FormatError::InvalidData(format!(
                "truncated TRI file at offset {cur} (need {need}, len {})",
                data.len()
            )));
        }
        Ok(())
    };

    ensure(pos, num_vertices * 12)?;
    let mut base_vertices = Vec::with_capacity(num_vertices);
    for _ in 0..num_vertices {
        base_vertices.push([
            f32_le(&data[pos..pos + 4]),
            f32_le(&data[pos + 4..pos + 8]),
            f32_le(&data[pos + 8..pos + 12]),
        ]);
        pos += 12;
    }

    ensure(pos, num_stat_verts * 12)?;
    let mut mod_vertices = Vec::with_capacity(num_stat_verts);
    for _ in 0..num_stat_verts {
        mod_vertices.push([
            f32_le(&data[pos..pos + 4]),
            f32_le(&data[pos + 4..pos + 8]),
            f32_le(&data[pos + 8..pos + 12]),
        ]);
        pos += 12;
    }

    ensure(pos, num_tris * 12)?;
    let mut tris = Vec::with_capacity(num_tris);
    for _ in 0..num_tris {
        tris.push([
            u32_le(&data[pos..pos + 4]),
            u32_le(&data[pos + 4..pos + 8]),
            u32_le(&data[pos + 8..pos + 12]),
        ]);
        pos += 12;
    }

    // Skip quad indices if present.
    ensure(pos, num_quads * 16)?;
    pos += num_quads * 16;

    let mut uvs = Vec::new();
    if num_uvs > 0 {
        ensure(pos, num_uvs * 8)?;
        uvs.reserve(num_uvs);
        for _ in 0..num_uvs {
            uvs.push([f32_le(&data[pos..pos + 4]), f32_le(&data[pos + 4..pos + 8])]);
            pos += 8;
        }
        // Skip UV triangle & quad index tables.
        ensure(pos, num_tris * 12 + num_quads * 16)?;
        pos += num_tris * 12 + num_quads * 16;
    }

    let mut diff_morphs = Vec::with_capacity(num_diff);
    for _ in 0..num_diff {
        ensure(pos, 4)?;
        let nlen = u32_le(&data[pos..pos + 4]) as usize;
        pos += 4;
        ensure(pos, nlen + 4 + num_vertices * 6)?;
        let raw_name = &data[pos..pos + nlen];
        let trimmed = raw_name
            .iter()
            .position(|&b| b == 0)
            .map(|i| &raw_name[..i])
            .unwrap_or(raw_name);
        let name = String::from_utf8_lossy(trimmed).into_owned();
        pos += nlen;
        let scale = f32_le(&data[pos..pos + 4]);
        pos += 4;
        let mut deltas = Vec::with_capacity(num_vertices);
        for _ in 0..num_vertices {
            deltas.push([
                i16_le(&data[pos..pos + 2]),
                i16_le(&data[pos + 2..pos + 4]),
                i16_le(&data[pos + 4..pos + 6]),
            ]);
            pos += 6;
        }
        diff_morphs.push(TriDiffMorph {
            name,
            scale,
            deltas,
        });
    }

    let mut stat_morphs = Vec::with_capacity(num_stat);
    let mut mod_cursor = 0usize;
    for _ in 0..num_stat {
        ensure(pos, 4)?;
        let nlen = u32_le(&data[pos..pos + 4]) as usize;
        pos += 4;
        ensure(pos, nlen + 4)?;
        let raw_name = &data[pos..pos + nlen];
        let trimmed = raw_name
            .iter()
            .position(|&b| b == 0)
            .map(|i| &raw_name[..i])
            .unwrap_or(raw_name);
        let name = String::from_utf8_lossy(trimmed).into_owned();
        pos += nlen;
        let cnt = u32_le(&data[pos..pos + 4]) as usize;
        pos += 4;
        ensure(pos, cnt * 4)?;
        let mut vertex_indices = Vec::with_capacity(cnt);
        let mut deltas = Vec::with_capacity(cnt);
        for _ in 0..cnt {
            let vi = u32_le(&data[pos..pos + 4]);
            pos += 4;
            let delta = if (vi as usize) < num_vertices && mod_cursor < mod_vertices.len() {
                let b = base_vertices[vi as usize];
                let t = mod_vertices[mod_cursor];
                [t[0] - b[0], t[1] - b[1], t[2] - b[2]]
            } else {
                [0.0; 3]
            };
            mod_cursor += 1;
            vertex_indices.push(vi);
            deltas.push(delta);
        }
        stat_morphs.push(TriStatMorph {
            name,
            vertex_indices,
            deltas,
        });
    }

    Ok(TriFile {
        num_vertices,
        base_vertices,
        tris,
        uvs,
        diff_morphs,
        stat_morphs,
    })
}

/// Derive a subtle, bounded RGB skin-tone tint multiplier (`0.88..=1.12`) from FaceGen `FGTS`
/// texture-space weights without allocating per-NPC dynamic textures (0 extra VRAM on Handheld).
pub fn fgts_skin_tint(fgts: Option<&[f32; 50]>) -> [f32; 3] {
    let Some(w) = fgts else {
        return [1.0, 1.0, 1.0];
    };
    let san = |v: f32| if v.is_finite() { v } else { 0.0 };
    // Leading FaceGen texture PCA modes correlate with overall lightness (0), warmth/redness (1..3),
    // and yellow/olive undertone (4..6). Keep modulation gentle so skin stays natural.
    let luma = (san(w[0]) * 0.035 + san(w[2]) * 0.015).tanh() * 0.08;
    let warm = (san(w[1]) * 0.03 + san(w[3]) * 0.02).tanh() * 0.05;
    let cool = (san(w[4]) * 0.025 + san(w[5]) * 0.015).tanh() * 0.04;
    [
        (1.0 + luma + warm).clamp(0.88, 1.12),
        (1.0 + luma + warm * 0.25 - cool * 0.25).clamp(0.88, 1.12),
        (1.0 + luma - warm * 0.45 + cool).clamp(0.88, 1.12),
    ]
}

/// Recompute area-weighted smooth vertex normals after applying FaceGen morphs.
pub fn recompute_smooth_normals(positions: &[Vec3], indices: &[u32]) -> Vec<Vec3> {
    let mut acc = vec![Vec3::ZERO; positions.len()];
    for tri in indices.chunks_exact(3) {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 >= positions.len() || i1 >= positions.len() || i2 >= positions.len() {
            continue;
        }
        let e1 = positions[i1].sub(positions[i0]);
        let e2 = positions[i2].sub(positions[i0]);
        let fnrm = e1.cross(e2);
        if fnrm.length_sq() > 1e-12 {
            acc[i0] = acc[i0].add(fnrm);
            acc[i1] = acc[i1].add(fnrm);
            acc[i2] = acc[i2].add(fnrm);
        }
    }
    acc.into_iter()
        .map(|n| {
            if n.length_sq() > 1e-10 {
                n.normalize_or_z()
            } else {
                Vec3::Z
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egm_and_tri_synthetic_roundtrip_and_morph_clamp() {
        // Synthetic 3-vertex EGM (1 sym morph, 1 asym morph)
        let mut egm_bytes = Vec::new();
        egm_bytes.extend_from_slice(EGM_MAGIC);
        egm_bytes.extend_from_slice(&3u32.to_le_bytes()); // nv
        egm_bytes.extend_from_slice(&1u32.to_le_bytes()); // nsym
        egm_bytes.extend_from_slice(&1u32.to_le_bytes()); // nasym
        egm_bytes.resize(HEADER_LEN, 0);
        // Sym morph 0: scale = 0.001, delta = (1000, 0, 0) => +1.0 per unit weight
        egm_bytes.extend_from_slice(&0.001f32.to_le_bytes());
        for _ in 0..3 {
            egm_bytes.extend_from_slice(&1000i16.to_le_bytes());
            egm_bytes.extend_from_slice(&0i16.to_le_bytes());
            egm_bytes.extend_from_slice(&0i16.to_le_bytes());
        }
        // Asym morph 0: scale = 0.001, delta = (0, 500, 0)
        egm_bytes.extend_from_slice(&0.001f32.to_le_bytes());
        for _ in 0..3 {
            egm_bytes.extend_from_slice(&0i16.to_le_bytes());
            egm_bytes.extend_from_slice(&500i16.to_le_bytes());
            egm_bytes.extend_from_slice(&0i16.to_le_bytes());
        }

        let egm = parse_egm(&egm_bytes).expect("parse synthetic EGM");
        assert_eq!(egm.num_vertices, 3);
        let mut verts = vec![Vec3::ZERO; 3];
        let mut fggs = [0.0f32; 50];
        fggs[0] = 1.5;
        let mut fgga = [0.0f32; 30];
        fgga[0] = -1.0;
        let disp = egm.apply_to_positions(&mut verts, Some(&fggs), Some(&fgga), 2.5);
        assert!((verts[0].x - 1.5).abs() < 1e-4);
        assert!((verts[0].y + 0.5).abs() < 1e-4);
        assert!(disp > 1.5 && disp <= 2.5);

        // Extreme outlier weight clamps cleanly to max_vertex_disp
        let mut verts2 = vec![Vec3::ZERO; 3];
        fggs[0] = 100.0;
        let disp2 = egm.apply_to_positions(&mut verts2, Some(&fggs), None, 2.0);
        assert!((disp2 - 2.0).abs() < 1e-4);

        // Synthetic 3-vertex TRI with 1 diff morph ("Ee") + 1 stat morph ("BlinkLeft")
        let mut tri_bytes = Vec::new();
        tri_bytes.extend_from_slice(TRI_MAGIC);
        tri_bytes.extend_from_slice(&3u32.to_le_bytes()); // nv
        tri_bytes.extend_from_slice(&1u32.to_le_bytes()); // ntri
        tri_bytes.extend_from_slice(&0u32.to_le_bytes()); // nquad
        tri_bytes.extend_from_slice(&0u32.to_le_bytes());
        tri_bytes.extend_from_slice(&0u32.to_le_bytes());
        tri_bytes.extend_from_slice(&0u32.to_le_bytes()); // nuv
        tri_bytes.extend_from_slice(&0u32.to_le_bytes()); // flags
        tri_bytes.extend_from_slice(&1u32.to_le_bytes()); // ndiff
        tri_bytes.extend_from_slice(&1u32.to_le_bytes()); // nstat
        tri_bytes.extend_from_slice(&1u32.to_le_bytes()); // nstat_verts
        tri_bytes.resize(HEADER_LEN, 0);
        // 3 base verts
        for v in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for c in v {
                tri_bytes.extend_from_slice(&c.to_le_bytes());
            }
        }
        // 1 stat mod vert (moves vert 1 to [1.0, 0.0, -0.4])
        for c in [1.0f32, 0.0, -0.4] {
            tri_bytes.extend_from_slice(&c.to_le_bytes());
        }
        // 1 tri
        for idx in [0u32, 1, 2] {
            tri_bytes.extend_from_slice(&idx.to_le_bytes());
        }
        // diff morph "Ee"
        tri_bytes.extend_from_slice(&3u32.to_le_bytes());
        tri_bytes.extend_from_slice(b"Ee\0");
        tri_bytes.extend_from_slice(&0.001f32.to_le_bytes());
        for _ in 0..3 {
            tri_bytes.extend_from_slice(&0i16.to_le_bytes());
            tri_bytes.extend_from_slice(&0i16.to_le_bytes());
            tri_bytes.extend_from_slice(&(-500i16).to_le_bytes());
        }
        // stat morph "BlinkLeft"
        tri_bytes.extend_from_slice(&10u32.to_le_bytes());
        tri_bytes.extend_from_slice(b"BlinkLeft\0");
        tri_bytes.extend_from_slice(&1u32.to_le_bytes());
        tri_bytes.extend_from_slice(&1u32.to_le_bytes());

        let tri = parse_tri(&tri_bytes).expect("parse synthetic TRI");
        assert!(tri.find_diff_morph("Eee").is_some());
        assert!(tri.find_stat_morph("BlinkLeft").is_some());

        let mut head = vec![Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)];
        let lip = LipPose {
            jaw_open: 0.6,
            lip_wide: 0.8,
            blink: 1.0,
            dominant_viseme: 5, // Eee
            active: true,
            ..Default::default()
        };
        let lip_disp = tri.apply_lip_pose_deltas(&mut head, lip, 2.0);
        assert!(lip_disp > 0.3);
        assert!(head[1].z < -0.5);
    }
}
