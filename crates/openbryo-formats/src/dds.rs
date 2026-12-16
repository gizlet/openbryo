//! Pure-Rust DDS parser with mip-level skipping, DXT1/DXT3/DXT5 and uncompressed decoders,
//! plus RGB565 compact conversion for 720p handheld VRAM budgets.

use crate::{FormatError, Result};

const DDS_MAGIC: &[u8; 4] = b"DDS ";
const DDPF_ALPHAPIXELS: u32 = 0x0000_0001;
const DDPF_FOURCC: u32 = 0x0000_0004;
const DDPF_RGB: u32 = 0x0000_0040;
const DDPF_LUMINANCE: u32 = 0x0002_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DdsPixelKind {
    Dxt1,
    Dxt3,
    Dxt5,
    Uncompressed {
        bpp: usize,
        r_mask: u32,
        g_mask: u32,
        b_mask: u32,
        a_mask: u32,
    },
}

#[derive(Clone, Debug)]
pub struct DecodedTexture {
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
    pub rgba: Vec<u8>,
}

impl DecodedTexture {
    /// Convert RGBA8 pixels to packed RGB565 (`u16`, 2 bytes/pixel) for opaque compact textures.
    pub fn to_rgb565(&self) -> Vec<u16> {
        let mut out = Vec::with_capacity((self.width * self.height) as usize);
        for px in self.rgba.chunks_exact(4) {
            let r = (px[0] as u16) >> 3;
            let g = (px[1] as u16) >> 2;
            let b = (px[2] as u16) >> 3;
            out.push((r << 11) | (g << 5) | b);
        }
        out
    }

    /// Convert RGBA8 pixels to packed RGBA4444 (`u16`, 2 bytes/pixel).
    pub fn to_rgba4444(&self) -> Vec<u16> {
        let mut out = Vec::with_capacity((self.width * self.height) as usize);
        for px in self.rgba.chunks_exact(4) {
            let r = (px[0] as u16) >> 4;
            let g = (px[1] as u16) >> 4;
            let b = (px[2] as u16) >> 4;
            let a = (px[3] as u16) >> 4;
            out.push((r << 12) | (g << 8) | (b << 4) | a);
        }
        out
    }

    /// Compute GPU VRAM bytes when uploaded with mipmaps (`* 4 / 3` approximation).
    pub fn estimated_gpu_bytes(&self, compact: bool, mipmapped: bool) -> usize {
        let bpp = if compact && !self.has_alpha { 2 } else { 4 };
        let base = (self.width as usize) * (self.height as usize) * bpp;
        if mipmapped {
            base + base / 3
        } else {
            base
        }
    }
}

/// Decode a DDS file, skipping top mip levels until `max(width, height) <= max_dim`.
pub fn decode_dds(data: &[u8], max_dim: u32) -> Result<DecodedTexture> {
    if data.len() < 128 || &data[0..4] != DDS_MAGIC {
        return Err(FormatError::InvalidData("bad DDS magic or truncated header".into()));
    }
    let header_size = u32_le(&data[4..8]);
    if header_size != 124 {
        return Err(FormatError::InvalidData(format!(
            "unexpected DDS header size {header_size}"
        )));
    }

    let height = u32_le(&data[12..16]).max(1);
    let width = u32_le(&data[16..20]).max(1);
    let mip_count = u32_le(&data[28..32]).max(1);

    // DDS_PIXELFORMAT starts at byte 76 (4 + 72)
    let pf_flags = u32_le(&data[80..84]);
    let fourcc = &data[84..88];
    let rgb_bit_count = u32_le(&data[88..92]);
    let r_mask = u32_le(&data[92..96]);
    let g_mask = u32_le(&data[96..100]);
    let b_mask = u32_le(&data[100..104]);
    let a_mask = u32_le(&data[104..108]);

    let mut payload_offset = 128usize;
    let kind = if (pf_flags & DDPF_FOURCC) != 0 {
        match fourcc {
            b"DXT1" => DdsPixelKind::Dxt1,
            b"DXT3" => DdsPixelKind::Dxt3,
            b"DXT5" => DdsPixelKind::Dxt5,
            b"DX10" => {
                if data.len() < 148 {
                    return Err(FormatError::InvalidData("truncated DX10 DDS header".into()));
                }
                let dxgi = u32_le(&data[128..132]);
                payload_offset = 148;
                match dxgi {
                    70 | 71 | 72 => DdsPixelKind::Dxt1,
                    73 | 74 | 75 => DdsPixelKind::Dxt3,
                    76 | 77 | 78 => DdsPixelKind::Dxt5,
                    28 | 29 => DdsPixelKind::Uncompressed {
                        bpp: 4,
                        r_mask: 0x0000_00FF,
                        g_mask: 0x0000_FF00,
                        b_mask: 0x00FF_0000,
                        a_mask: 0xFF00_0000,
                    },
                    87 | 91 => DdsPixelKind::Uncompressed {
                        bpp: 4,
                        r_mask: 0x00FF_0000,
                        g_mask: 0x0000_FF00,
                        b_mask: 0x0000_00FF,
                        a_mask: 0xFF00_0000,
                    },
                    _ => {
                        return Err(FormatError::Unsupported(format!(
                            "unsupported DX10 DXGI format {dxgi}"
                        )));
                    }
                }
            }
            _ => {
                return Err(FormatError::Unsupported(format!(
                    "unsupported DDS FourCC {:?}",
                    String::from_utf8_lossy(fourcc)
                )));
            }
        }
    } else if (pf_flags & (DDPF_RGB | DDPF_LUMINANCE)) != 0 {
        let bpp = (rgb_bit_count / 8) as usize;
        if bpp == 0 || bpp > 4 {
            return Err(FormatError::Unsupported(format!(
                "unsupported uncompressed DDS bit depth {rgb_bit_count}"
            )));
        }
        let am = if (pf_flags & DDPF_ALPHAPIXELS) != 0 {
            a_mask
        } else {
            0
        };
        let (rm, gm, bm) = if (pf_flags & DDPF_LUMINANCE) != 0 && g_mask == 0 && b_mask == 0 {
            (r_mask, r_mask, r_mask)
        } else {
            (r_mask, g_mask, b_mask)
        };
        DdsPixelKind::Uncompressed {
            bpp,
            r_mask: rm,
            g_mask: gm,
            b_mask: bm,
            a_mask: am,
        }
    } else {
        return Err(FormatError::Unsupported(format!(
            "unsupported DDS pixel format flags 0x{pf_flags:08x}"
        )));
    };

    // Walk mip chain and pick the highest-res mip with max(w, h) <= max_dim.
    let mut chosen_offset = payload_offset;
    let mut chosen_w = width;
    let mut chosen_h = height;

    let mut cur_offset = payload_offset;
    let mut cur_w = width;
    let mut cur_h = height;
    for mip in 0..mip_count {
        let level_bytes = mip_byte_size(kind, cur_w, cur_h);
        if cur_offset + level_bytes > data.len() {
            break;
        }
        chosen_offset = cur_offset;
        chosen_w = cur_w;
        chosen_h = cur_h;
        if max_dim == 0 || (cur_w <= max_dim && cur_h <= max_dim) {
            break;
        }
        cur_offset += level_bytes;
        cur_w = (cur_w / 2).max(1);
        cur_h = (cur_h / 2).max(1);
        if mip + 1 == mip_count {
            break;
        }
    }

    let need = mip_byte_size(kind, chosen_w, chosen_h);
    if chosen_offset + need > data.len() {
        return Err(FormatError::InvalidData(format!(
            "DDS payload truncated: need {need} bytes at {chosen_offset}, have {}",
            data.len()
        )));
    }
    let slice = &data[chosen_offset..chosen_offset + need];

    let (mut rgba, mut has_alpha) = match kind {
        DdsPixelKind::Dxt1 => decode_dxt1(slice, chosen_w, chosen_h),
        DdsPixelKind::Dxt3 => decode_dxt3(slice, chosen_w, chosen_h),
        DdsPixelKind::Dxt5 => decode_dxt5(slice, chosen_w, chosen_h),
        DdsPixelKind::Uncompressed {
            bpp,
            r_mask,
            g_mask,
            b_mask,
            a_mask,
        } => decode_uncompressed(slice, chosen_w, chosen_h, bpp, r_mask, g_mask, b_mask, a_mask),
    };

    // If the DDS had no mipmaps and still exceeds max_dim, box-filter downsample in software.
    let mut out_w = chosen_w;
    let mut out_h = chosen_h;
    if max_dim > 0 {
        while out_w > max_dim || out_h > max_dim {
            let (nw, nh, down) = downsample_rgba_2x(&rgba, out_w, out_h);
            out_w = nw;
            out_h = nh;
            rgba = down;
            if out_w == 1 && out_h == 1 {
                break;
            }
        }
    }
    if !has_alpha {
        has_alpha = rgba.chunks_exact(4).any(|p| p[3] < 255);
    }

    Ok(DecodedTexture {
        width: out_w,
        height: out_h,
        has_alpha,
        rgba,
    })
}

fn mip_byte_size(kind: DdsPixelKind, w: u32, h: u32) -> usize {
    match kind {
        DdsPixelKind::Dxt1 => ((w as usize + 3) / 4).max(1) * ((h as usize + 3) / 4).max(1) * 8,
        DdsPixelKind::Dxt3 | DdsPixelKind::Dxt5 => {
            ((w as usize + 3) / 4).max(1) * ((h as usize + 3) / 4).max(1) * 16
        }
        DdsPixelKind::Uncompressed { bpp, .. } => (w as usize) * (h as usize) * bpp,
    }
}

#[inline]
fn rgb565_to_rgb8(c: u16) -> [u8; 3] {
    let r = ((c >> 11) & 0x1F) as u8;
    let g = ((c >> 5) & 0x3F) as u8;
    let b = (c & 0x1F) as u8;
    [(r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2)]
}

fn decode_dxt1(src: &[u8], width: u32, height: u32) -> (Vec<u8>, bool) {
    let bw = ((width as usize) + 3) / 4;
    let bh = ((height as usize) + 3) / 4;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut has_alpha = false;

    for by in 0..bh {
        for bx in 0..bw {
            let off = (by * bw + bx) * 8;
            let c0 = u16::from_le_bytes([src[off], src[off + 1]]);
            let c1 = u16::from_le_bytes([src[off + 2], src[off + 3]]);
            let bits = u32_le(&src[off + 4..off + 8]);

            let rgb0 = rgb565_to_rgb8(c0);
            let rgb1 = rgb565_to_rgb8(c1);
            let mut palette = [[0u8; 4]; 4];
            palette[0] = [rgb0[0], rgb0[1], rgb0[2], 255];
            palette[1] = [rgb1[0], rgb1[1], rgb1[2], 255];
            if c0 > c1 {
                palette[2] = [
                    ((2 * rgb0[0] as u16 + rgb1[0] as u16) / 3) as u8,
                    ((2 * rgb0[1] as u16 + rgb1[1] as u16) / 3) as u8,
                    ((2 * rgb0[2] as u16 + rgb1[2] as u16) / 3) as u8,
                    255,
                ];
                palette[3] = [
                    ((rgb0[0] as u16 + 2 * rgb1[0] as u16) / 3) as u8,
                    ((rgb0[1] as u16 + 2 * rgb1[1] as u16) / 3) as u8,
                    ((rgb0[2] as u16 + 2 * rgb1[2] as u16) / 3) as u8,
                    255,
                ];
            } else {
                palette[2] = [
                    ((rgb0[0] as u16 + rgb1[0] as u16) / 2) as u8,
                    ((rgb0[1] as u16 + rgb1[1] as u16) / 2) as u8,
                    ((rgb0[2] as u16 + rgb1[2] as u16) / 2) as u8,
                    255,
                ];
                palette[3] = [0, 0, 0, 0];
            }

            for py in 0..4 {
                let y = by * 4 + py;
                if y >= height as usize {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= width as usize {
                        continue;
                    }
                    let idx = ((bits >> (2 * (py * 4 + px))) & 3) as usize;
                    let col = palette[idx];
                    if col[3] < 255 {
                        has_alpha = true;
                    }
                    let dst = (y * width as usize + x) * 4;
                    out[dst..dst + 4].copy_from_slice(&col);
                }
            }
        }
    }
    (out, has_alpha)
}

fn decode_dxt3(src: &[u8], width: u32, height: u32) -> (Vec<u8>, bool) {
    let bw = ((width as usize) + 3) / 4;
    let bh = ((height as usize) + 3) / 4;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut has_alpha = false;

    for by in 0..bh {
        for bx in 0..bw {
            let off = (by * bw + bx) * 16;
            let alpha_bits = u64::from_le_bytes(src[off..off + 8].try_into().unwrap());
            let c0 = u16::from_le_bytes([src[off + 8], src[off + 9]]);
            let c1 = u16::from_le_bytes([src[off + 10], src[off + 11]]);
            let bits = u32_le(&src[off + 12..off + 16]);

            let rgb0 = rgb565_to_rgb8(c0);
            let rgb1 = rgb565_to_rgb8(c1);
            let palette = [
                rgb0,
                rgb1,
                [
                    ((2 * rgb0[0] as u16 + rgb1[0] as u16) / 3) as u8,
                    ((2 * rgb0[1] as u16 + rgb1[1] as u16) / 3) as u8,
                    ((2 * rgb0[2] as u16 + rgb1[2] as u16) / 3) as u8,
                ],
                [
                    ((rgb0[0] as u16 + 2 * rgb1[0] as u16) / 3) as u8,
                    ((rgb0[1] as u16 + 2 * rgb1[1] as u16) / 3) as u8,
                    ((rgb0[2] as u16 + 2 * rgb1[2] as u16) / 3) as u8,
                ],
            ];

            for py in 0..4 {
                let y = by * 4 + py;
                if y >= height as usize {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= width as usize {
                        continue;
                    }
                    let i = py * 4 + px;
                    let a4 = ((alpha_bits >> (4 * i)) & 0xF) as u8;
                    let a = (a4 << 4) | a4;
                    if a < 255 {
                        has_alpha = true;
                    }
                    let col = palette[((bits >> (2 * i)) & 3) as usize];
                    let dst = (y * width as usize + x) * 4;
                    out[dst] = col[0];
                    out[dst + 1] = col[1];
                    out[dst + 2] = col[2];
                    out[dst + 3] = a;
                }
            }
        }
    }
    (out, has_alpha)
}

fn decode_dxt5(src: &[u8], width: u32, height: u32) -> (Vec<u8>, bool) {
    let bw = ((width as usize) + 3) / 4;
    let bh = ((height as usize) + 3) / 4;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut has_alpha = false;

    for by in 0..bh {
        for bx in 0..bw {
            let off = (by * bw + bx) * 16;
            let a0 = src[off];
            let a1 = src[off + 1];
            let mut a_lut = [0u8; 8];
            a_lut[0] = a0;
            a_lut[1] = a1;
            if a0 > a1 {
                for i in 1..7 {
                    a_lut[i + 1] = (((7 - i) as u16 * a0 as u16 + i as u16 * a1 as u16) / 7) as u8;
                }
            } else {
                for i in 1..5 {
                    a_lut[i + 1] = (((5 - i) as u16 * a0 as u16 + i as u16 * a1 as u16) / 5) as u8;
                }
                a_lut[6] = 0;
                a_lut[7] = 255;
            }
            let mut a_bits = 0u64;
            for k in 0..6 {
                a_bits |= (src[off + 2 + k] as u64) << (8 * k);
            }

            let c0 = u16::from_le_bytes([src[off + 8], src[off + 9]]);
            let c1 = u16::from_le_bytes([src[off + 10], src[off + 11]]);
            let bits = u32_le(&src[off + 12..off + 16]);
            let rgb0 = rgb565_to_rgb8(c0);
            let rgb1 = rgb565_to_rgb8(c1);
            let palette = [
                rgb0,
                rgb1,
                [
                    ((2 * rgb0[0] as u16 + rgb1[0] as u16) / 3) as u8,
                    ((2 * rgb0[1] as u16 + rgb1[1] as u16) / 3) as u8,
                    ((2 * rgb0[2] as u16 + rgb1[2] as u16) / 3) as u8,
                ],
                [
                    ((rgb0[0] as u16 + 2 * rgb1[0] as u16) / 3) as u8,
                    ((rgb0[1] as u16 + 2 * rgb1[1] as u16) / 3) as u8,
                    ((rgb0[2] as u16 + 2 * rgb1[2] as u16) / 3) as u8,
                ],
            ];

            for py in 0..4 {
                let y = by * 4 + py;
                if y >= height as usize {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= width as usize {
                        continue;
                    }
                    let i = py * 4 + px;
                    let a = a_lut[((a_bits >> (3 * i)) & 7) as usize];
                    if a < 255 {
                        has_alpha = true;
                    }
                    let col = palette[((bits >> (2 * i)) & 3) as usize];
                    let dst = (y * width as usize + x) * 4;
                    out[dst] = col[0];
                    out[dst + 1] = col[1];
                    out[dst + 2] = col[2];
                    out[dst + 3] = a;
                }
            }
        }
    }
    (out, has_alpha)
}

#[allow(clippy::too_many_arguments)]
fn decode_uncompressed(
    src: &[u8],
    width: u32,
    height: u32,
    bpp: usize,
    r_mask: u32,
    g_mask: u32,
    b_mask: u32,
    a_mask: u32,
) -> (Vec<u8>, bool) {
    let count = (width as usize) * (height as usize);
    let mut out = vec![0u8; count * 4];
    let mut has_alpha = false;

    for i in 0..count {
        let mut val = 0u32;
        for b in 0..bpp {
            val |= (src[i * bpp + b] as u32) << (8 * b);
        }
        let r = extract_channel(val, r_mask);
        let g = extract_channel(val, g_mask);
        let b = extract_channel(val, b_mask);
        let a = if a_mask != 0 {
            extract_channel(val, a_mask)
        } else {
            255
        };
        if a < 255 {
            has_alpha = true;
        }
        out[i * 4] = r;
        out[i * 4 + 1] = g;
        out[i * 4 + 2] = b;
        out[i * 4 + 3] = a;
    }
    (out, has_alpha)
}

#[inline]
fn extract_channel(val: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    let raw = (val & mask) >> shift;
    if max_val == 255 {
        raw as u8
    } else if max_val == 0 {
        0
    } else {
        ((raw as u64 * 255) / max_val as u64) as u8
    }
}

fn downsample_rgba_2x(src: &[u8], w: u32, h: u32) -> (u32, u32, Vec<u8>) {
    let nw = (w / 2).max(1);
    let nh = (h / 2).max(1);
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..nh {
        let sy0 = (y * 2).min(h - 1) as usize;
        let sy1 = (y * 2 + 1).min(h - 1) as usize;
        for x in 0..nw {
            let sx0 = (x * 2).min(w - 1) as usize;
            let sx1 = (x * 2 + 1).min(w - 1) as usize;
            let p00 = (sy0 * w as usize + sx0) * 4;
            let p10 = (sy0 * w as usize + sx1) * 4;
            let p01 = (sy1 * w as usize + sx0) * 4;
            let p11 = (sy1 * w as usize + sx1) * 4;
            let out = (y as usize * nw as usize + x as usize) * 4;
            for c in 0..4 {
                let sum = src[p00 + c] as u16
                    + src[p10 + c] as u16
                    + src[p01 + c] as u16
                    + src[p11 + c] as u16;
                dst[out + c] = (sum / 4) as u8;
            }
        }
    }
    (nw, nh, dst)
}

#[inline]
fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_dds_header(w: u32, h: u32, mips: u32, fourcc: &[u8; 4]) -> Vec<u8> {
        let mut buf = vec![0u8; 128];
        buf[0..4].copy_from_slice(DDS_MAGIC);
        buf[4..8].copy_from_slice(&124u32.to_le_bytes());
        buf[12..16].copy_from_slice(&h.to_le_bytes());
        buf[16..20].copy_from_slice(&w.to_le_bytes());
        buf[28..32].copy_from_slice(&mips.to_le_bytes());
        buf[76..80].copy_from_slice(&32u32.to_le_bytes());
        buf[80..84].copy_from_slice(&DDPF_FOURCC.to_le_bytes());
        buf[84..88].copy_from_slice(fourcc);
        buf
    }

    #[test]
    fn dds_dxt1_mip_skip_and_rgb565_compact() {
        // 8x8 DXT1 (mip 0: 4 blocks = 32B) + 4x4 DXT1 (mip 1: 1 block = 8B)
        let mut dds = make_dds_header(8, 8, 2, b"DXT1");
        // Mip 0 dummy blocks
        dds.extend_from_slice(&[0u8; 32]);
        // Mip 1 solid pure red (c0 = 0xF800, c1 = 0x0000, all indices = 0 -> c0)
        dds.extend_from_slice(&0xF800u16.to_le_bytes());
        dds.extend_from_slice(&0x0000u16.to_le_bytes());
        dds.extend_from_slice(&0u32.to_le_bytes());

        let tex = decode_dds(&dds, 4).unwrap();
        assert_eq!(tex.width, 4);
        assert_eq!(tex.height, 4);
        assert!(!tex.has_alpha);
        assert_eq!(&tex.rgba[0..4], &[255, 0, 0, 255]);

        let rgb565 = tex.to_rgb565();
        assert_eq!(rgb565.len(), 16);
        assert_eq!(rgb565[0], 0xF800);
    }

    #[test]
    fn dds_dxt5_decodes_alpha_and_color() {
        let mut dds = make_dds_header(4, 4, 1, b"DXT5");
        // Alpha block: a0=128, a1=0, all indices = 0 -> 128
        dds.push(128);
        dds.push(0);
        dds.extend_from_slice(&[0u8; 6]);
        // Color block: c0 = pure green 0x07E0, c1 = 0x0000, all indices = 0
        dds.extend_from_slice(&0x07E0u16.to_le_bytes());
        dds.extend_from_slice(&0x0000u16.to_le_bytes());
        dds.extend_from_slice(&0u32.to_le_bytes());

        let tex = decode_dds(&dds, 512).unwrap();
        assert!(tex.has_alpha);
        assert_eq!(&tex.rgba[0..4], &[0, 255, 0, 128]);
    }
}
