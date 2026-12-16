//! Pure-Rust Khronos OpenGL ES 3.0 ETC2 RGB8 (`0x9274`) & ETC2 RGBA8 EAC (`0x9278`)
//! block encoder, exact spec-compliant decoder, and alpha-aware mipmap chain generator.
//!
//! - `Etc2Format::Rgb8`: 8 bytes per 4×4 block (`0.5 B/px`), strictly valid ETC1/ETC2
//!   Individual + Differential blocks (zero T/H/Planar overflow ambiguity across GLES 3.0 GPUs).
//! - `Etc2Format::Rgba8Eac`: 16 bytes per 4×4 block (`1.0 B/px`), 8-byte EAC 8-bit alpha
//!   block followed by 8-byte ETC2 RGB8 color block.

/// Hardware-native OpenGL ES 3.0 ETC2 texture format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Etc2Format {
    /// `GL_COMPRESSED_RGB8_ETC2` (`0x9274`): 8 bytes / 4×4 block = 0.5 bytes/pixel.
    Rgb8 = 0,
    /// `GL_COMPRESSED_RGBA8_ETC2_EAC` (`0x9278`): 16 bytes / 4×4 block = 1.0 bytes/pixel.
    Rgba8Eac = 1,
}

impl Etc2Format {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Rgb8),
            1 => Some(Self::Rgba8Eac),
            _ => None,
        }
    }

    #[inline]
    pub const fn block_bytes(self) -> usize {
        match self {
            Self::Rgb8 => 8,
            Self::Rgba8Eac => 16,
        }
    }

    #[inline]
    pub const fn has_alpha(self) -> bool {
        matches!(self, Self::Rgba8Eac)
    }
}

/// Complete mip-chained ETC2 payload ready for direct `glCompressedTexImage2D` upload.
#[derive(Clone, Debug)]
pub struct EncodedEtc2Texture {
    pub width: u32,
    pub height: u32,
    pub mip_count: u8,
    pub format: Etc2Format,
    /// Tightly concatenated compressed mip levels `0..mip_count` (down to 1×1).
    pub data: Vec<u8>,
}

impl EncodedEtc2Texture {
    /// Slice `(mip_width, mip_height, compressed_bytes)` for a given mip level `0..mip_count`.
    pub fn mip_slice(&self, level: u8) -> Option<(u32, u32, &[u8])> {
        if level >= self.mip_count {
            return None;
        }
        let mut offset = 0usize;
        let mut w = self.width.max(1);
        let mut h = self.height.max(1);
        for cur in 0..self.mip_count {
            let sz = etc2_mip_byte_size(self.format, w, h);
            if cur == level {
                return self.data.get(offset..offset + sz).map(|s| (w, h, s));
            }
            offset += sz;
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        None
    }
}

/// Exact byte size of one ETC2 mip level of dimensions `(width, height)`.
#[inline]
pub fn etc2_mip_byte_size(format: Etc2Format, width: u32, height: u32) -> usize {
    let bw = ((width.max(1) as usize) + 3) / 4;
    let bh = ((height.max(1) as usize) + 3) / 4;
    bw * bh * format.block_bytes()
}

/// Total byte size of a mip chain starting at `(width, height)` with `mip_count` levels.
pub fn etc2_chain_byte_size(format: Etc2Format, width: u32, height: u32, mip_count: u8) -> usize {
    let mut total = 0usize;
    let mut w = width.max(1);
    let mut h = height.max(1);
    for _ in 0..mip_count {
        total += etc2_mip_byte_size(format, w, h);
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    total
}

/// Khronos GLES 3.0 Appendix C Table C.2 luminance modifier table.
/// Indexed by `[cw][mod_idx]` where `mod_idx = (msb << 1) | lsb`:
/// `0=(0,0) -> +small, 1=(0,1) -> +large, 2=(1,0) -> -small, 3=(1,1) -> -large`.
const ETC_MODIFIER_TABLE: [[i32; 4]; 8] = [
    [2, 8, -2, -8],
    [5, 17, -5, -17],
    [9, 29, -9, -29],
    [13, 42, -13, -42],
    [18, 60, -18, -60],
    [24, 80, -24, -80],
    [33, 106, -33, -106],
    [47, 183, -47, -183],
];

/// Khronos GLES 3.0 Appendix C Table C.8 EAC alpha modifier table (16 tables × 8 signed values).
const EAC_MODIFIER_TABLE: [[i32; 8]; 16] = [
    [-3, -6, -9, -15, 2, 5, 8, 14],
    [-3, -7, -10, -13, 2, 6, 9, 12],
    [-2, -5, -8, -13, 1, 4, 7, 12],
    [-2, -4, -6, -13, 1, 3, 5, 12],
    [-3, -6, -8, -12, 2, 5, 7, 11],
    [-3, -7, -9, -11, 2, 6, 8, 10],
    [-4, -7, -8, -11, 3, 6, 7, 10],
    [-3, -5, -8, -11, 2, 4, 7, 10],
    [-2, -6, -8, -10, 1, 5, 7, 9],
    [-2, -5, -8, -10, 1, 4, 7, 9],
    [-2, -4, -8, -10, 1, 3, 7, 9],
    [-2, -5, -7, -10, 1, 4, 6, 9],
    [-3, -4, -7, -10, 2, 3, 6, 9],
    [-1, -2, -3, -10, 0, 1, 2, 9],
    [-4, -6, -8, -9, 3, 5, 7, 8],
    [-3, -5, -7, -9, 2, 4, 6, 8],
];

/// Subblock pixel lists in column-major order `idx = x * 4 + y`:
/// - `flip == 0`: left 2×4 (`x in 0..2`) vs right 2×4 (`x in 2..4`)
/// - `flip == 1`: top 4×2 (`y in 0..2`) vs bottom 4×2 (`y in 2..4`)
const SUBBLOCK_VERTICAL: [[usize; 8]; 2] = [
    [0, 1, 2, 3, 4, 5, 6, 7],
    [8, 9, 10, 11, 12, 13, 14, 15],
];
const SUBBLOCK_HORIZONTAL: [[usize; 8]; 2] = [
    [0, 1, 4, 5, 8, 9, 12, 13],
    [2, 3, 6, 7, 10, 11, 14, 15],
];

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

#[inline]
fn expand4(v: u8) -> i32 {
    let v = (v & 0x0F) as i32;
    (v << 4) | v
}

#[inline]
fn expand5(v: u8) -> i32 {
    let v = (v & 0x1F) as i32;
    (v << 3) | (v >> 2)
}

#[inline]
fn quantize4(v: i32) -> u8 {
    ((v.clamp(0, 255) * 15 + 127) / 255) as u8
}

#[inline]
fn quantize5(v: i32) -> u8 {
    ((v.clamp(0, 255) * 31 + 127) / 255) as u8
}

/// Generate a full box-filtered mipmap chain down to 1×1 and encode every level to ETC2.
pub fn encode_etc2_mipchain(
    rgba: &[u8],
    width: u32,
    height: u32,
    has_alpha: bool,
) -> EncodedEtc2Texture {
    let w0 = width.max(1);
    let h0 = height.max(1);
    let format = if has_alpha {
        Etc2Format::Rgba8Eac
    } else {
        Etc2Format::Rgb8
    };

    // Count full mip levels down to 1×1 so GLES 3.0 texture completeness always holds.
    let mut mip_count = 1u8;
    {
        let mut tw = w0;
        let mut th = h0;
        while (tw > 1 || th > 1) && mip_count < 16 {
            tw = (tw / 2).max(1);
            th = (th / 2).max(1);
            mip_count += 1;
        }
    }

    let total_bytes = etc2_chain_byte_size(format, w0, h0, mip_count);
    let mut out = Vec::with_capacity(total_bytes);

    let mut cur_w = w0;
    let mut cur_h = h0;
    let mut owned_buf: Vec<u8>;
    let mut cur_rgba: &[u8] = rgba;

    for level in 0..mip_count {
        encode_etc2_level_into(cur_rgba, cur_w, cur_h, format, &mut out);
        if level + 1 < mip_count {
            let (nw, nh, down) = downsample_rgba_2x_alpha_aware(cur_rgba, cur_w, cur_h, has_alpha);
            cur_w = nw;
            cur_h = nh;
            owned_buf = down;
            cur_rgba = &owned_buf;
        }
    }

    EncodedEtc2Texture {
        width: w0,
        height: h0,
        mip_count,
        format,
        data: out,
    }
}

/// Encode a single RGBA8 mip level into ETC2 RGB8 or RGBA8 EAC blocks.
pub fn encode_etc2_level(rgba: &[u8], width: u32, height: u32, format: Etc2Format) -> Vec<u8> {
    let mut out = Vec::with_capacity(etc2_mip_byte_size(format, width, height));
    encode_etc2_level_into(rgba, width, height, format, &mut out);
    out
}

fn encode_etc2_level_into(
    rgba: &[u8],
    width: u32,
    height: u32,
    format: Etc2Format,
    out: &mut Vec<u8>,
) {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let bw = (w + 3) / 4;
    let bh = (h + 3) / 4;

    for by in 0..bh {
        for bx in 0..bw {
            // Gather 4×4 block in column-major order: `idx = px * 4 + py`.
            let mut rgb = [[0u8; 3]; 16];
            let mut alpha = [255u8; 16];
            for px in 0..4usize {
                let x = (bx * 4 + px).min(w - 1);
                for py in 0..4usize {
                    let y = (by * 4 + py).min(h - 1);
                    let src = (y * w + x) * 4;
                    let idx = px * 4 + py;
                    rgb[idx] = [rgba[src], rgba[src + 1], rgba[src + 2]];
                    alpha[idx] = rgba[src + 3];
                }
            }

            if format == Etc2Format::Rgba8Eac {
                let ablock = encode_eac_alpha_block(&alpha);
                out.extend_from_slice(&ablock);
            }
            let cblock = encode_etc_rgb_block(&rgb);
            out.extend_from_slice(&cblock);
        }
    }
}

/// Encode one 4×4 ETC1/ETC2 RGB8 color block (`pixels` indexed column-major `x*4 + y`).
fn encode_etc_rgb_block(pixels: &[[u8; 3]; 16]) -> [u8; 8] {
    // Fast path: solid uniform block.
    let p0 = pixels[0];
    if pixels.iter().all(|&p| p == p0) {
        return encode_solid_etc_rgb_block(p0);
    }

    let mut best_err = u64::MAX;
    let mut best_block = [0u8; 8];

    for &(flip, subblocks) in &[(false, SUBBLOCK_VERTICAL), (true, SUBBLOCK_HORIZONTAL)] {
        let m0 = subblock_mean(pixels, &subblocks[0]);
        let m1 = subblock_mean(pixels, &subblocks[1]);

        // 1. Differential mode (5-bit base + 3-bit signed delta in -4..=3)
        let r1 = quantize5(m0[0]);
        let g1 = quantize5(m0[1]);
        let b1 = quantize5(m0[2]);
        let r2_raw = quantize5(m1[0]);
        let g2_raw = quantize5(m1[1]);
        let b2_raw = quantize5(m1[2]);
        let dr = (r2_raw as i32 - r1 as i32).clamp(-4, 3);
        let dg = (g2_raw as i32 - g1 as i32).clamp(-4, 3);
        let db = (b2_raw as i32 - b1 as i32).clamp(-4, 3);
        let r2 = (r1 as i32 + dr).clamp(0, 31) as u8;
        let g2 = (g1 as i32 + dg).clamp(0, 31) as u8;
        let b2 = (b1 as i32 + db).clamp(0, 31) as u8;
        let dr = r2 as i32 - r1 as i32;
        let dg = g2 as i32 - g1 as i32;
        let db = b2 as i32 - b1 as i32;

        if (-4..=3).contains(&dr) && (-4..=3).contains(&dg) && (-4..=3).contains(&db) {
            let (cw0, idx0, err0) = best_subblock_fit(
                pixels,
                &subblocks[0],
                [expand5(r1), expand5(g1), expand5(b1)],
            );
            let (cw1, idx1, err1) = best_subblock_fit(
                pixels,
                &subblocks[1],
                [expand5(r2), expand5(g2), expand5(b2)],
            );
            let mut diff_err = err0 + err1;
            let mut br1 = r1;
            let mut bg1 = g1;
            let mut bb1 = b1;
            let mut bdr = dr;
            let mut bdg = dg;
            let mut bdb = db;
            let mut bcw0 = cw0;
            let mut bcw1 = cw1;
            let mut bidx0 = idx0;
            let mut bidx1 = idx1;

            // 1-step base-color refinement for Differential mode
            let ref0 = refine_base_mean(pixels, &subblocks[0], cw0, &idx0);
            let ref1 = refine_base_mean(pixels, &subblocks[1], cw1, &idx1);
            let nr1 = quantize5(ref0[0]);
            let ng1 = quantize5(ref0[1]);
            let nb1 = quantize5(ref0[2]);
            let ndr = (quantize5(ref1[0]) as i32 - nr1 as i32).clamp(-4, 3);
            let ndg = (quantize5(ref1[1]) as i32 - ng1 as i32).clamp(-4, 3);
            let ndb = (quantize5(ref1[2]) as i32 - nb1 as i32).clamp(-4, 3);
            let nr2 = (nr1 as i32 + ndr).clamp(0, 31) as u8;
            let ng2 = (ng1 as i32 + ndg).clamp(0, 31) as u8;
            let nb2 = (nb1 as i32 + ndb).clamp(0, 31) as u8;
            let ndr = nr2 as i32 - nr1 as i32;
            let ndg = ng2 as i32 - ng1 as i32;
            let ndb = nb2 as i32 - nb1 as i32;
            if (nr1 != r1 || ng1 != g1 || nb1 != b1 || ndr != dr || ndg != dg || ndb != db)
                && (-4..=3).contains(&ndr)
                && (-4..=3).contains(&ndg)
                && (-4..=3).contains(&ndb)
            {
                let (rcw0, ridx0, rerr0) = best_subblock_fit(
                    pixels,
                    &subblocks[0],
                    [expand5(nr1), expand5(ng1), expand5(nb1)],
                );
                let (rcw1, ridx1, rerr1) = best_subblock_fit(
                    pixels,
                    &subblocks[1],
                    [expand5(nr2), expand5(ng2), expand5(nb2)],
                );
                if rerr0 + rerr1 < diff_err {
                    diff_err = rerr0 + rerr1;
                    br1 = nr1;
                    bg1 = ng1;
                    bb1 = nb1;
                    bdr = ndr;
                    bdg = ndg;
                    bdb = ndb;
                    bcw0 = rcw0;
                    bcw1 = rcw1;
                    bidx0 = ridx0;
                    bidx1 = ridx1;
                }
            }

            if diff_err < best_err {
                best_err = diff_err;
                best_block = pack_differential_block(
                    [br1, bg1, bb1],
                    [bdr, bdg, bdb],
                    bcw0,
                    bcw1,
                    flip,
                    &subblocks,
                    &bidx0,
                    &bidx1,
                );
            }
        }

        // 2. Individual mode (independent 4-bit base colors per subblock)
        let ir1 = quantize4(m0[0]);
        let ig1 = quantize4(m0[1]);
        let ib1 = quantize4(m0[2]);
        let ir2 = quantize4(m1[0]);
        let ig2 = quantize4(m1[1]);
        let ib2 = quantize4(m1[2]);
        let (cw0, idx0, err0) = best_subblock_fit(
            pixels,
            &subblocks[0],
            [expand4(ir1), expand4(ig1), expand4(ib1)],
        );
        let (cw1, idx1, err1) = best_subblock_fit(
            pixels,
            &subblocks[1],
            [expand4(ir2), expand4(ig2), expand4(ib2)],
        );
        let mut ind_err = err0 + err1;
        let mut fi0 = [ir1, ig1, ib1];
        let mut fi1 = [ir2, ig2, ib2];
        let mut fcw0 = cw0;
        let mut fcw1 = cw1;
        let mut fidx0 = idx0;
        let mut fidx1 = idx1;

        let ref0 = refine_base_mean(pixels, &subblocks[0], cw0, &idx0);
        let ref1 = refine_base_mean(pixels, &subblocks[1], cw1, &idx1);
        let nfi0 = [quantize4(ref0[0]), quantize4(ref0[1]), quantize4(ref0[2])];
        let nfi1 = [quantize4(ref1[0]), quantize4(ref1[1]), quantize4(ref1[2])];
        if nfi0 != fi0 || nfi1 != fi1 {
            let (rcw0, ridx0, rerr0) = best_subblock_fit(
                pixels,
                &subblocks[0],
                [expand4(nfi0[0]), expand4(nfi0[1]), expand4(nfi0[2])],
            );
            let (rcw1, ridx1, rerr1) = best_subblock_fit(
                pixels,
                &subblocks[1],
                [expand4(nfi1[0]), expand4(nfi1[1]), expand4(nfi1[2])],
            );
            if rerr0 + rerr1 < ind_err {
                ind_err = rerr0 + rerr1;
                fi0 = nfi0;
                fi1 = nfi1;
                fcw0 = rcw0;
                fcw1 = rcw1;
                fidx0 = ridx0;
                fidx1 = ridx1;
            }
        }

        if ind_err < best_err {
            best_err = ind_err;
            best_block = pack_individual_block(
                fi0,
                fi1,
                fcw0,
                fcw1,
                flip,
                &subblocks,
                &fidx0,
                &fidx1,
            );
        }
    }

    best_block
}

fn encode_solid_etc_rgb_block(p: [u8; 3]) -> [u8; 8] {
    let r5 = quantize5(p[0] as i32);
    let g5 = quantize5(p[1] as i32);
    let b5 = quantize5(p[2] as i32);
    let base = [expand5(r5), expand5(g5), expand5(b5)];
    let mut best_err = i32::MAX;
    let mut best_cw = 0u8;
    let mut best_mi = 0u8;
    for (cw, mods) in ETC_MODIFIER_TABLE.iter().enumerate() {
        for (mi, &m) in mods.iter().enumerate() {
            let dr = clamp_u8(base[0] + m) as i32 - p[0] as i32;
            let dg = clamp_u8(base[1] + m) as i32 - p[1] as i32;
            let db = clamp_u8(base[2] + m) as i32 - p[2] as i32;
            let e = dr * dr + dg * dg + db * db;
            if e < best_err {
                best_err = e;
                best_cw = cw as u8;
                best_mi = mi as u8;
            }
        }
    }
    let msb_word: u16 = if (best_mi & 2) != 0 { 0xFFFF } else { 0 };
    let lsb_word: u16 = if (best_mi & 1) != 0 { 0xFFFF } else { 0 };
    [
        r5 << 3,
        g5 << 3,
        b5 << 3,
        (best_cw << 5) | (best_cw << 2) | 0x02,
        (msb_word >> 8) as u8,
        msb_word as u8,
        (lsb_word >> 8) as u8,
        lsb_word as u8,
    ]
}

#[inline]
fn subblock_mean(pixels: &[[u8; 3]; 16], indices: &[usize; 8]) -> [i32; 3] {
    let mut sr = 0i32;
    let mut sg = 0i32;
    let mut sb = 0i32;
    for &i in indices {
        sr += pixels[i][0] as i32;
        sg += pixels[i][1] as i32;
        sb += pixels[i][2] as i32;
    }
    [(sr + 4) / 8, (sg + 4) / 8, (sb + 4) / 8]
}

#[inline]
fn refine_base_mean(
    pixels: &[[u8; 3]; 16],
    indices: &[usize; 8],
    cw: u8,
    mod_idxs: &[u8; 8],
) -> [i32; 3] {
    let mods = &ETC_MODIFIER_TABLE[cw as usize];
    let mut sr = 0i32;
    let mut sg = 0i32;
    let mut sb = 0i32;
    for k in 0..8 {
        let p = pixels[indices[k]];
        let m = mods[mod_idxs[k] as usize];
        sr += p[0] as i32 - m;
        sg += p[1] as i32 - m;
        sb += p[2] as i32 - m;
    }
    [(sr + 4) / 8, (sg + 4) / 8, (sb + 4) / 8]
}

fn best_subblock_fit(
    pixels: &[[u8; 3]; 16],
    indices: &[usize; 8],
    base: [i32; 3],
) -> (u8, [u8; 8], u64) {
    let mut best_err = u64::MAX;
    let mut best_cw = 0u8;
    let mut best_mods = [0u8; 8];

    for (cw, mods) in ETC_MODIFIER_TABLE.iter().enumerate() {
        let cand: [[i32; 3]; 4] = [
            [
                clamp_u8(base[0] + mods[0]) as i32,
                clamp_u8(base[1] + mods[0]) as i32,
                clamp_u8(base[2] + mods[0]) as i32,
            ],
            [
                clamp_u8(base[0] + mods[1]) as i32,
                clamp_u8(base[1] + mods[1]) as i32,
                clamp_u8(base[2] + mods[1]) as i32,
            ],
            [
                clamp_u8(base[0] + mods[2]) as i32,
                clamp_u8(base[1] + mods[2]) as i32,
                clamp_u8(base[2] + mods[2]) as i32,
            ],
            [
                clamp_u8(base[0] + mods[3]) as i32,
                clamp_u8(base[1] + mods[3]) as i32,
                clamp_u8(base[2] + mods[3]) as i32,
            ],
        ];

        let mut total_err = 0u64;
        let mut chosen = [0u8; 8];
        for (slot, &pi) in indices.iter().enumerate() {
            let pr = pixels[pi][0] as i32;
            let pg = pixels[pi][1] as i32;
            let pb = pixels[pi][2] as i32;

            let mut pe = i32::MAX;
            let mut pm = 0u8;
            for (mi, c) in cand.iter().enumerate() {
                let dr = c[0] - pr;
                let dg = c[1] - pg;
                let db = c[2] - pb;
                let e = dr * dr + dg * dg + db * db;
                if e < pe {
                    pe = e;
                    pm = mi as u8;
                }
            }
            total_err += pe as u64;
            chosen[slot] = pm;
            if total_err >= best_err {
                break;
            }
        }
        if total_err < best_err {
            best_err = total_err;
            best_cw = cw as u8;
            best_mods = chosen;
            if best_err == 0 {
                break;
            }
        }
    }
    (best_cw, best_mods, best_err)
}

#[allow(clippy::too_many_arguments)]
fn pack_differential_block(
    base1: [u8; 3],
    delta: [i32; 3],
    cw0: u8,
    cw1: u8,
    flip: bool,
    subblocks: &[[usize; 8]; 2],
    idx0: &[u8; 8],
    idx1: &[u8; 8],
) -> [u8; 8] {
    let mut msb_word = 0u16;
    let mut lsb_word = 0u16;
    for k in 0..8 {
        let p0 = subblocks[0][k];
        if (idx0[k] & 2) != 0 {
            msb_word |= 1u16 << p0;
        }
        if (idx0[k] & 1) != 0 {
            lsb_word |= 1u16 << p0;
        }
        let p1 = subblocks[1][k];
        if (idx1[k] & 2) != 0 {
            msb_word |= 1u16 << p1;
        }
        if (idx1[k] & 1) != 0 {
            lsb_word |= 1u16 << p1;
        }
    }
    [
        (base1[0] << 3) | ((delta[0] & 0x07) as u8),
        (base1[1] << 3) | ((delta[1] & 0x07) as u8),
        (base1[2] << 3) | ((delta[2] & 0x07) as u8),
        (cw0 << 5) | (cw1 << 2) | 0x02 | u8::from(flip),
        (msb_word >> 8) as u8,
        msb_word as u8,
        (lsb_word >> 8) as u8,
        lsb_word as u8,
    ]
}

#[allow(clippy::too_many_arguments)]
fn pack_individual_block(
    base0: [u8; 3],
    base1: [u8; 3],
    cw0: u8,
    cw1: u8,
    flip: bool,
    subblocks: &[[usize; 8]; 2],
    idx0: &[u8; 8],
    idx1: &[u8; 8],
) -> [u8; 8] {
    let mut msb_word = 0u16;
    let mut lsb_word = 0u16;
    for k in 0..8 {
        let p0 = subblocks[0][k];
        if (idx0[k] & 2) != 0 {
            msb_word |= 1u16 << p0;
        }
        if (idx0[k] & 1) != 0 {
            lsb_word |= 1u16 << p0;
        }
        let p1 = subblocks[1][k];
        if (idx1[k] & 2) != 0 {
            msb_word |= 1u16 << p1;
        }
        if (idx1[k] & 1) != 0 {
            lsb_word |= 1u16 << p1;
        }
    }
    [
        (base0[0] << 4) | (base1[0] & 0x0F),
        (base0[1] << 4) | (base1[1] & 0x0F),
        (base0[2] << 4) | (base1[2] & 0x0F),
        (cw0 << 5) | (cw1 << 2) | u8::from(flip),
        (msb_word >> 8) as u8,
        msb_word as u8,
        (lsb_word >> 8) as u8,
        lsb_word as u8,
    ]
}

/// Encode one 4×4 EAC 8-bit alpha block (`alpha` indexed column-major `x*4 + y`).
fn encode_eac_alpha_block(alpha: &[u8; 16]) -> [u8; 8] {
    let mut min_a = 255u8;
    let mut max_a = 0u8;
    let mut only_binary = true;
    for &a in alpha {
        min_a = min_a.min(a);
        max_a = max_a.max(a);
        if a != 0 && a != 255 {
            only_binary = false;
        }
    }

    // Fast path 1: constant alpha block (table 13, idx 4 has modifier == 0, mul == 0 -> exact!)
    if min_a == max_a {
        let mut bits48 = 0u64;
        for i in 0..16 {
            bits48 |= 4u64 << (45 - 3 * i);
        }
        return pack_eac_block(min_a, 0, 13, bits48);
    }

    // Fast path 2: pure 1-bit cutout (0 or 255) -> exact 0 error!
    if only_binary {
        // table 0: idx 3 = -15, idx 7 = +14; base=128, mul=15 -> 128-225=0, 128+210=255.
        let mut bits48 = 0u64;
        for (i, &a) in alpha.iter().enumerate() {
            let idx = if a >= 128 { 7u64 } else { 3u64 };
            bits48 |= idx << (45 - 3 * i);
        }
        return pack_eac_block(128, 15, 0, bits48);
    }

    let span = (max_a as i32) - (min_a as i32);
    let mut best_err = u64::MAX;
    let mut best_base = min_a;
    let mut best_mul = 1u8;
    let mut best_tbl = 0u8;
    let mut best_bits = 0u64;

    for (tbl, mods) in EAC_MODIFIER_TABLE.iter().enumerate() {
        let t_min = mods[3];
        let t_max = mods[7];
        let t_span = t_max - t_min; // 17..=29
        let m0 = ((span + t_span / 2) / t_span).clamp(1, 15);
        let mul_cands = [
            (m0 - 1).max(1),
            m0,
            (m0 + 1).min(15),
        ];

        for &mul in &mul_cands {
            let b_lo = (min_a as i32) - t_min * mul;
            let b_hi = (max_a as i32) - t_max * mul;
            let base = ((b_lo + b_hi) / 2).clamp(0, 255);

            let mut lut = [0i32; 8];
            for k in 0..8 {
                lut[k] = (base + mods[k] * mul).clamp(0, 255);
            }

            let mut total_err = 0u64;
            let mut bits48 = 0u64;
            for (i, &a) in alpha.iter().enumerate() {
                let ai = a as i32;
                let mut pe = i32::MAX;
                let mut pk = 0u64;
                for (k, &v) in lut.iter().enumerate() {
                    let d = v - ai;
                    let e = d * d;
                    if e < pe {
                        pe = e;
                        pk = k as u64;
                    }
                }
                total_err += pe as u64;
                bits48 |= pk << (45 - 3 * i);
                if total_err >= best_err {
                    break;
                }
            }

            if total_err < best_err {
                best_err = total_err;
                best_base = base as u8;
                best_mul = mul as u8;
                best_tbl = tbl as u8;
                best_bits = bits48;
                if best_err == 0 {
                    return pack_eac_block(best_base, best_mul, best_tbl, best_bits);
                }
            }
        }
    }

    pack_eac_block(best_base, best_mul, best_tbl, best_bits)
}

#[inline]
fn pack_eac_block(base: u8, mul: u8, table: u8, bits48: u64) -> [u8; 8] {
    [
        base,
        ((mul & 0x0F) << 4) | (table & 0x0F),
        ((bits48 >> 40) & 0xFF) as u8,
        ((bits48 >> 32) & 0xFF) as u8,
        ((bits48 >> 24) & 0xFF) as u8,
        ((bits48 >> 16) & 0xFF) as u8,
        ((bits48 >> 8) & 0xFF) as u8,
        (bits48 & 0xFF) as u8,
    ]
}

/// Decode a single ETC2 RGB8 or ETC2 RGBA8 EAC mip level into tightly packed RGBA8 pixels.
/// Used on macOS (OpenGL 3.3 Core) to visually verify the exact ETC2-encoded payload.
pub fn decode_etc2_rgba(data: &[u8], width: u32, height: u32, format: Etc2Format) -> Vec<u8> {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let bw = (w + 3) / 4;
    let bh = (h + 3) / 4;
    let block_bytes = format.block_bytes();
    let mut out = vec![0u8; w * h * 4];

    for by in 0..bh {
        for bx in 0..bw {
            let off = (by * bw + bx) * block_bytes;
            if off + block_bytes > data.len() {
                break;
            }
            let (alpha_out, rgb_slice) = if format == Etc2Format::Rgba8Eac {
                (decode_eac_alpha_block(&data[off..off + 8]), &data[off + 8..off + 16])
            } else {
                ([255u8; 16], &data[off..off + 8])
            };
            let rgb_out = decode_etc_rgb_block(rgb_slice);

            for px in 0..4usize {
                let x = bx * 4 + px;
                if x >= w {
                    continue;
                }
                for py in 0..4usize {
                    let y = by * 4 + py;
                    if y >= h {
                        continue;
                    }
                    let idx = px * 4 + py;
                    let dst = (y * w + x) * 4;
                    out[dst] = rgb_out[idx][0];
                    out[dst + 1] = rgb_out[idx][1];
                    out[dst + 2] = rgb_out[idx][2];
                    out[dst + 3] = alpha_out[idx];
                }
            }
        }
    }
    out
}

fn decode_eac_alpha_block(block: &[u8]) -> [u8; 16] {
    let base = block[0] as i32;
    let mul = ((block[1] >> 4) & 0x0F) as i32;
    let tbl = (block[1] & 0x0F) as usize;
    let mods = &EAC_MODIFIER_TABLE[tbl];
    let bits48 = ((block[2] as u64) << 40)
        | ((block[3] as u64) << 32)
        | ((block[4] as u64) << 24)
        | ((block[5] as u64) << 16)
        | ((block[6] as u64) << 8)
        | (block[7] as u64);

    let mut out = [255u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        let code = ((bits48 >> (45 - 3 * i)) & 7) as usize;
        *slot = clamp_u8(base + mods[code] * mul);
    }
    out
}

fn decode_etc_rgb_block(block: &[u8]) -> [[u8; 3]; 16] {
    let diff = (block[3] & 0x02) != 0;
    let flip = (block[3] & 0x01) != 0;
    let cw0 = ((block[3] >> 5) & 0x07) as usize;
    let cw1 = ((block[3] >> 2) & 0x07) as usize;

    let (base0, base1) = if diff {
        let r1 = (block[0] >> 3) as i32;
        let dr = sign_extend_3(block[0] & 0x07);
        let g1 = (block[1] >> 3) as i32;
        let dg = sign_extend_3(block[1] & 0x07);
        let b1 = (block[2] >> 3) as i32;
        let db = sign_extend_3(block[2] & 0x07);
        let r2 = (r1 + dr).clamp(0, 31) as u8;
        let g2 = (g1 + dg).clamp(0, 31) as u8;
        let b2 = (b1 + db).clamp(0, 31) as u8;
        (
            [expand5(r1 as u8), expand5(g1 as u8), expand5(b1 as u8)],
            [expand5(r2), expand5(g2), expand5(b2)],
        )
    } else {
        let r1 = block[0] >> 4;
        let r2 = block[0] & 0x0F;
        let g1 = block[1] >> 4;
        let g2 = block[1] & 0x0F;
        let b1 = block[2] >> 4;
        let b2 = block[2] & 0x0F;
        (
            [expand4(r1), expand4(g1), expand4(b1)],
            [expand4(r2), expand4(g2), expand4(b2)],
        )
    };

    let msb_word = u16::from_be_bytes([block[4], block[5]]);
    let lsb_word = u16::from_be_bytes([block[6], block[7]]);

    let mut out = [[0u8; 3]; 16];
    let subblocks = if flip {
        &SUBBLOCK_HORIZONTAL
    } else {
        &SUBBLOCK_VERTICAL
    };

    for &(sb_idx, base, cw) in &[(0usize, base0, cw0), (1usize, base1, cw1)] {
        let mods = &ETC_MODIFIER_TABLE[cw];
        for &pi in &subblocks[sb_idx] {
            let msb = ((msb_word >> pi) & 1) as usize;
            let lsb = ((lsb_word >> pi) & 1) as usize;
            let m = mods[(msb << 1) | lsb];
            out[pi] = [
                clamp_u8(base[0] + m),
                clamp_u8(base[1] + m),
                clamp_u8(base[2] + m),
            ];
        }
    }

    out
}

#[inline]
fn sign_extend_3(v: u8) -> i32 {
    let v = (v & 0x07) as i32;
    if v >= 4 {
        v - 8
    } else {
        v
    }
}

/// 2×2 box filter downsampling with alpha-weighted RGB preservation to avoid dark halos on
/// alpha-cutout foliage, signs, and fences at lower mip levels.
fn downsample_rgba_2x_alpha_aware(
    src: &[u8],
    w: u32,
    h: u32,
    has_alpha: bool,
) -> (u32, u32, Vec<u8>) {
    let nw = (w / 2).max(1);
    let nh = (h / 2).max(1);
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..nh {
        let sy0 = (y * 2).min(h - 1) as usize;
        let sy1 = (y * 2 + 1).min(h - 1) as usize;
        for x in 0..nw {
            let sx0 = (x * 2).min(w - 1) as usize;
            let sx1 = (x * 2 + 1).min(w - 1) as usize;
            let idxs = [
                (sy0 * w as usize + sx0) * 4,
                (sy0 * w as usize + sx1) * 4,
                (sy1 * w as usize + sx0) * 4,
                (sy1 * w as usize + sx1) * 4,
            ];
            let out = (y as usize * nw as usize + x as usize) * 4;
            if has_alpha {
                let mut sum_a = 0u32;
                let mut wr = 0u32;
                let mut wg = 0u32;
                let mut wb = 0u32;
                for &p in &idxs {
                    let a = src[p + 3] as u32;
                    sum_a += a;
                    wr += src[p] as u32 * a;
                    wg += src[p + 1] as u32 * a;
                    wb += src[p + 2] as u32 * a;
                }
                if sum_a > 0 {
                    dst[out] = ((wr + sum_a / 2) / sum_a).min(255) as u8;
                    dst[out + 1] = ((wg + sum_a / 2) / sum_a).min(255) as u8;
                    dst[out + 2] = ((wb + sum_a / 2) / sum_a).min(255) as u8;
                } else {
                    for c in 0..3 {
                        let s = idxs.iter().map(|&p| src[p + c] as u32).sum::<u32>();
                        dst[out + c] = ((s + 2) / 4) as u8;
                    }
                }
                dst[out + 3] = ((sum_a + 2) / 4) as u8;
            } else {
                for c in 0..3 {
                    let s = idxs.iter().map(|&p| src[p + c] as u32).sum::<u32>();
                    dst[out + c] = ((s + 2) / 4) as u8;
                }
                dst[out + 3] = 255;
            }
        }
    }
    (nw, nh, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compute_psnr(orig: &[u8], dec: &[u8], include_alpha: bool) -> f64 {
        assert_eq!(orig.len(), dec.len());
        let mut mse = 0.0f64;
        let mut n = 0usize;
        for (a, b) in orig.chunks_exact(4).zip(dec.chunks_exact(4)) {
            let channels = if include_alpha { 4 } else { 3 };
            for c in 0..channels {
                let d = a[c] as f64 - b[c] as f64;
                mse += d * d;
                n += 1;
            }
        }
        mse /= n.max(1) as f64;
        if mse < 1e-9 {
            return 99.0;
        }
        10.0 * (255.0 * 255.0 / mse).log10()
    }

    #[test]
    fn etc2_rgb8_gradient_high_psnr_and_no_channel_swap() {
        let w = 64u32;
        let h = 64u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                rgba[i] = (x * 4) as u8; // Red ramp left->right
                rgba[i + 1] = (y * 4) as u8; // Green ramp top->bottom
                rgba[i + 2] = ((x + y) * 2).min(255) as u8;
                rgba[i + 3] = 255;
            }
        }

        let enc = encode_etc2_mipchain(&rgba, w, h, false);
        assert_eq!(enc.format, Etc2Format::Rgb8);
        assert_eq!(enc.mip_count, 7); // 64, 32, 16, 8, 4, 2, 1
        let (mw, mh, mip0) = enc.mip_slice(0).unwrap();
        assert_eq!((mw, mh), (64, 64));
        assert_eq!(mip0.len(), 16 * 16 * 8);

        let dec = decode_etc2_rgba(mip0, mw, mh, enc.format);
        let psnr = compute_psnr(&rgba, &dec, false);
        assert!(psnr > 34.0, "expected ETC2 RGB8 gradient PSNR > 34 dB, got {psnr:.2}");

        // Verify corner colors match (no RGB channel swap or XY transpose!)
        // Top-right (x=63, y=0): high R, low G
        let tr = ((0 * w + 63) * 4) as usize;
        assert!(dec[tr] > 235 && dec[tr + 1] < 16, "top-right color wrong: {:?}", &dec[tr..tr + 4]);
        // Bottom-left (x=0, y=63): low R, high G
        let bl = ((63 * w + 0) * 4) as usize;
        assert!(dec[bl] < 16 && dec[bl + 1] > 235, "bottom-left color wrong: {:?}", &dec[bl..bl + 4]);
    }

    #[test]
    fn etc2_rgba8_eac_cutout_and_gradient_alpha() {
        // 1. Pure 1-bit cutout (0 / 255) should decode with ZERO alpha error.
        let w = 16u32;
        let h = 16u32;
        let mut cutout = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let inside = (x >= 4 && x < 12) && (y >= 3 && y < 13);
                cutout[i] = if inside { 80 } else { 0 };
                cutout[i + 1] = if inside { 150 } else { 0 };
                cutout[i + 2] = if inside { 50 } else { 0 };
                cutout[i + 3] = if inside { 255 } else { 0 };
            }
        }
        let enc_cut = encode_etc2_mipchain(&cutout, w, h, true);
        let (_, _, m0) = enc_cut.mip_slice(0).unwrap();
        let dec_cut = decode_etc2_rgba(m0, w, h, Etc2Format::Rgba8Eac);
        for (a, b) in cutout.chunks_exact(4).zip(dec_cut.chunks_exact(4)) {
            assert_eq!(a[3], b[3], "cutout alpha must be exact 0 or 255");
        }

        // 2. Smooth RGBA gradient must preserve both RGB and alpha at high PSNR.
        let mut grad = vec![0u8; (32 * 32 * 4) as usize];
        for y in 0..32u32 {
            for x in 0..32u32 {
                let i = ((y * 32 + x) * 4) as usize;
                grad[i] = (x * 8) as u8;
                grad[i + 1] = 140;
                grad[i + 2] = (y * 8) as u8;
                grad[i + 3] = ((x * 4 + y * 4).min(255)) as u8;
            }
        }
        let enc_grad = encode_etc2_mipchain(&grad, 32, 32, true);
        let (_, _, g0) = enc_grad.mip_slice(0).unwrap();
        let dec_grad = decode_etc2_rgba(g0, 32, 32, Etc2Format::Rgba8Eac);
        let psnr_rgba = compute_psnr(&grad, &dec_grad, true);
        assert!(
            psnr_rgba > 35.0,
            "expected ETC2 RGBA8 EAC gradient PSNR > 35 dB, got {psnr_rgba:.2}"
        );
    }

    #[test]
    fn etc2_non_multiple_of_4_and_tiny_mips_roundtrip() {
        let rgba = vec![
            200, 100, 50, 255, //
            200, 100, 50, 255, //
            200, 100, 50, 255, //
            200, 100, 50, 255,
        ];
        let enc = encode_etc2_mipchain(&rgba, 2, 2, false);
        assert_eq!(enc.mip_count, 2); // 2x2 and 1x1
        let (w1, h1, s1) = enc.mip_slice(1).unwrap();
        assert_eq!((w1, h1), (1, 1));
        assert_eq!(s1.len(), 8);
        let dec = decode_etc2_rgba(s1, w1, h1, enc.format);
        assert!((dec[0] as i32 - 200).abs() <= 6);
        assert!((dec[1] as i32 - 100).abs() <= 6);
        assert!((dec[2] as i32 - 50).abs() <= 6);
        assert_eq!(dec[3], 255);
    }
}
