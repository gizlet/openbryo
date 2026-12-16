//! Crisp built-in 2D bitmap HUD renderer (zero external font files, single draw call per frame).

use std::mem::size_of;
use std::os::raw::c_void;

use crate::gl::*;
use crate::shader::HudProgram;

const ATLAS_W: usize = 128;
const ATLAS_H: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrosshairTarget {
    None,
    Door,
    Actor,
}

#[derive(Clone, Debug)]
pub struct HudState {
    pub telemetry: String,
    pub prompt: Option<String>,
    pub target: CrosshairTarget,
    pub toast: Option<String>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HudVertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [u8; 4],
}

pub struct HudRenderer {
    program: HudProgram,
    atlas_tex: GLuint,
    vao: GLuint,
    vbo: GLuint,
}

impl HudRenderer {
    pub fn new(gl: &Gl) -> Result<Self, String> {
        let program = HudProgram::build(gl)?;
        let atlas_rgba = build_font_atlas_rgba();

        let mut atlas_tex = 0;
        let mut vao = 0;
        let mut vbo = 0;
        let stride = size_of::<HudVertex>() as GLsizei;

        unsafe {
            (gl.GenTextures)(1, &mut atlas_tex);
            (gl.BindTexture)(GL_TEXTURE_2D, atlas_tex);
            (gl.PixelStorei)(GL_UNPACK_ALIGNMENT, 1);
            (gl.TexImage2D)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                ATLAS_W as GLsizei,
                ATLAS_H as GLsizei,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                atlas_rgba.as_ptr() as *const c_void,
            );
            (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

            (gl.GenVertexArrays)(1, &mut vao);
            (gl.BindVertexArray)(vao);
            (gl.GenBuffers)(1, &mut vbo);
            (gl.BindBuffer)(GL_ARRAY_BUFFER, vbo);

            (gl.EnableVertexAttribArray)(0);
            (gl.VertexAttribPointer)(0, 2, GL_FLOAT, GL_FALSE, stride, std::ptr::null());
            (gl.EnableVertexAttribArray)(1);
            (gl.VertexAttribPointer)(1, 2, GL_FLOAT, GL_FALSE, stride, 8 as *const c_void);
            (gl.EnableVertexAttribArray)(2);
            (gl.VertexAttribPointer)(
                2,
                4,
                GL_UNSIGNED_BYTE,
                GL_TRUE,
                stride,
                16 as *const c_void,
            );

            (gl.BindVertexArray)(0);
        }

        Ok(Self {
            program,
            atlas_tex,
            vao,
            vbo,
        })
    }

    pub fn draw(&self, gl: &Gl, width: i32, height: i32, state: &HudState) {
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let scale = if h >= 900.0 {
            2.0
        } else if h >= 540.0 {
            2.0
        } else {
            1.0
        };

        let mut verts: Vec<HudVertex> = Vec::with_capacity(2048);

        let bg_col = [18, 14, 10, 188];
        let border_col = [245, 178, 66, 225];
        let text_col = [255, 212, 118, 255];
        let shadow_col = [10, 7, 4, 220];

        // 1. Top-left compact telemetry bar
        if !state.telemetry.is_empty() {
            let pad_x = 12.0;
            let pad_y = 8.0;
            let tw = measure_text(&state.telemetry, scale);
            let th = 8.0 * scale;
            let bx = 16.0;
            let by = 14.0;
            let bw = tw + pad_x * 2.0;
            let bh = th + pad_y * 2.0;
            push_panel(&mut verts, bx, by, bw, bh, 2.0, bg_col, border_col);
            push_text_shadow(
                &mut verts,
                bx + pad_x,
                by + pad_y,
                scale,
                &state.telemetry,
                text_col,
                shadow_col,
            );
        }

        // 2. Center crosshair reticle
        let cx = (w * 0.5).floor();
        let cy = (h * 0.5).floor();
        let (ret_col, arm_len, gap) = match state.target {
            CrosshairTarget::None => ([255, 196, 88, 235], 8.0, 5.0),
            CrosshairTarget::Door => ([120, 255, 148, 255], 11.0, 6.0),
            CrosshairTarget::Actor => ([255, 236, 128, 255], 10.0, 5.0),
        };
        let thick = 2.0;
        // Dark outline behind arms for crisp legibility on bright desert skies
        let out_col = [14, 10, 6, 200];
        push_rect(&mut verts, cx - gap - arm_len - 1.0, cy - 2.0, arm_len + 2.0, thick + 2.0, out_col);
        push_rect(&mut verts, cx + gap - 1.0, cy - 2.0, arm_len + 2.0, thick + 2.0, out_col);
        push_rect(&mut verts, cx - 2.0, cy - gap - arm_len - 1.0, thick + 2.0, arm_len + 2.0, out_col);
        push_rect(&mut verts, cx - 2.0, cy + gap - 1.0, thick + 2.0, arm_len + 2.0, out_col);
        // Foreground reticle arms
        push_rect(&mut verts, cx - gap - arm_len, cy - 1.0, arm_len, thick, ret_col);
        push_rect(&mut verts, cx + gap, cy - 1.0, arm_len, thick, ret_col);
        push_rect(&mut verts, cx - 1.0, cy - gap - arm_len, thick, arm_len, ret_col);
        push_rect(&mut verts, cx - 1.0, cy + gap, thick, arm_len, ret_col);
        if state.target != CrosshairTarget::None {
            push_rect(&mut verts, cx - 1.0, cy - 1.0, 2.0, 2.0, ret_col);
        }

        // 3. Bottom-center interact prompt or target name
        if let Some(prompt) = state.prompt.as_deref() {
            if !prompt.is_empty() {
                let p_border = match state.target {
                    CrosshairTarget::Door => [120, 255, 148, 235],
                    _ => border_col,
                };
                let p_text = match state.target {
                    CrosshairTarget::Door => [186, 255, 198, 255],
                    _ => text_col,
                };
                let pad_x = 16.0;
                let pad_y = 9.0;
                let tw = measure_text(prompt, scale);
                let th = 8.0 * scale;
                let bw = tw + pad_x * 2.0;
                let bh = th + pad_y * 2.0;
                let bx = ((w - bw) * 0.5).floor();
                let by = (h - bh - 44.0).floor();
                push_panel(&mut verts, bx, by, bw, bh, 2.0, bg_col, p_border);
                push_text_shadow(
                    &mut verts,
                    bx + pad_x,
                    by + pad_y,
                    scale,
                    prompt,
                    p_text,
                    shadow_col,
                );
            }
        }

        // 4. Optional status toast (top-right)
        if let Some(toast) = state.toast.as_deref() {
            if !toast.is_empty() {
                let pad_x = 12.0;
                let pad_y = 8.0;
                let tw = measure_text(toast, scale);
                let th = 8.0 * scale;
                let bw = tw + pad_x * 2.0;
                let bh = th + pad_y * 2.0;
                let bx = (w - bw - 16.0).floor();
                let by = 14.0;
                push_panel(&mut verts, bx, by, bw, bh, 2.0, bg_col, border_col);
                push_text_shadow(
                    &mut verts,
                    bx + pad_x,
                    by + pad_y,
                    scale,
                    toast,
                    text_col,
                    shadow_col,
                );
            }
        }

        if verts.is_empty() {
            return;
        }

        unsafe {
            (gl.Disable)(GL_DEPTH_TEST);
            (gl.DepthMask)(GL_FALSE);
            (gl.Disable)(GL_CULL_FACE);
            (gl.Enable)(GL_BLEND);
            (gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);

            (gl.UseProgram)(self.program.program);
            (gl.Uniform2f)(self.program.u_screen_size, w, h);
            (gl.Uniform1i)(self.program.u_atlas, 0);
            (gl.ActiveTexture)(GL_TEXTURE0);
            (gl.BindTexture)(GL_TEXTURE_2D, self.atlas_tex);

            (gl.BindVertexArray)(self.vao);
            (gl.BindBuffer)(GL_ARRAY_BUFFER, self.vbo);
            (gl.BufferData)(
                GL_ARRAY_BUFFER,
                (verts.len() * size_of::<HudVertex>()) as GLsizeiptr,
                verts.as_ptr() as *const c_void,
                GL_DYNAMIC_DRAW,
            );
            (gl.DrawArrays)(GL_TRIANGLES, 0, verts.len() as GLsizei);

            (gl.BindVertexArray)(0);
            (gl.Disable)(GL_BLEND);
            (gl.DepthMask)(GL_TRUE);
            (gl.Enable)(GL_DEPTH_TEST);
        }
    }

    pub fn destroy(&mut self, gl: &Gl) {
        unsafe {
            (gl.DeleteBuffers)(1, &self.vbo);
            (gl.DeleteVertexArrays)(1, &self.vao);
            (gl.DeleteTextures)(1, &self.atlas_tex);
            (gl.DeleteProgram)(self.program.program);
        }
    }
}

fn measure_text(s: &str, scale: f32) -> f32 {
    s.chars().count() as f32 * 8.0 * scale
}

fn push_panel(
    out: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    border: f32,
    bg: [u8; 4],
    edge: [u8; 4],
) {
    push_rect(out, x, y, w, h, bg);
    // Top, bottom, left, right border strips
    push_rect(out, x, y, w, border, edge);
    push_rect(out, x, y + h - border, w, border, edge);
    push_rect(out, x, y, border, h, edge);
    push_rect(out, x + w - border, y, border, h, edge);
}

fn push_rect(out: &mut Vec<HudVertex>, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
    // Solid white texel inside unused cell (col=15, row=5)
    let u = 124.0 / ATLAS_W as f32;
    let v = 44.0 / ATLAS_H as f32;
    push_quad(out, x, y, x + w, y + h, u, v, u, v, color);
}

fn push_text_shadow(
    out: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    scale: f32,
    text: &str,
    color: [u8; 4],
    shadow: [u8; 4],
) {
    let off = (scale * 0.75).max(1.0);
    push_text(out, x + off, y + off, scale, text, shadow);
    push_text(out, x, y, scale, text, color);
}

fn push_text(
    out: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    scale: f32,
    text: &str,
    color: [u8; 4],
) {
    let step = 8.0 * scale;
    let mut cx = x;
    for ch in text.chars() {
        let code = ch as u32;
        let idx = if (0x20..=0x7E).contains(&code) {
            (code - 0x20) as usize
        } else {
            (b'?' - 0x20) as usize
        };
        if idx != 0 {
            let col = idx % 16;
            let row = idx / 16;
            let u0 = (col * 8) as f32 / ATLAS_W as f32;
            let v0 = (row * 8) as f32 / ATLAS_H as f32;
            let u1 = ((col + 1) * 8) as f32 / ATLAS_W as f32;
            let v1 = ((row + 1) * 8) as f32 / ATLAS_H as f32;
            push_quad(out, cx, y, cx + step, y + step, u0, v0, u1, v1, color);
        }
        cx += step;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_quad(
    out: &mut Vec<HudVertex>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    color: [u8; 4],
) {
    let tl = HudVertex { pos: [x0, y0], uv: [u0, v0], color };
    let tr = HudVertex { pos: [x1, y0], uv: [u1, v0], color };
    let br = HudVertex { pos: [x1, y1], uv: [u1, v1], color };
    let bl = HudVertex { pos: [x0, y1], uv: [u0, v1], color };
    out.extend_from_slice(&[tl, tr, br, tl, br, bl]);
}

/// Build the 128x48 RGBA8 font atlas from the embedded 8x8 ASCII bitmap table.
fn build_font_atlas_rgba() -> Vec<u8> {
    let mut rgba = vec![0u8; ATLAS_W * ATLAS_H * 4];
    for (idx, glyph) in FONT_8X8.iter().enumerate() {
        let col = idx % 16;
        let row = idx / 16;
        for gy in 0..8usize {
            let bits = glyph[gy];
            for gx in 0..8usize {
                if (bits & (0x80 >> gx)) != 0 {
                    let px = col * 8 + gx;
                    let py = row * 8 + gy;
                    let o = (py * ATLAS_W + px) * 4;
                    rgba[o] = 255;
                    rgba[o + 1] = 255;
                    rgba[o + 2] = 255;
                    rgba[o + 3] = 255;
                }
            }
        }
    }
    // Cell 95 (col=15, row=5): solid white block for rectangles/reticle
    for py in 40..48usize {
        for px in 120..128usize {
            let o = (py * ATLAS_W + px) * 4;
            rgba[o] = 255;
            rgba[o + 1] = 255;
            rgba[o + 2] = 255;
            rgba[o + 3] = 255;
        }
    }
    rgba
}

/// Clean-room 8x8 monochrome ASCII bitmap font covering 0x20 (' ') through 0x7E ('~').
/// Bit 7 (0x80) is leftmost pixel; bit 0 (0x01) is rightmost pixel.
const FONT_8X8: [[u8; 8]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // ' ' 0x20
    [0x18, 0x18, 0x18, 0x18, 0x18, 0x00, 0x18, 0x00], // '!'
    [0x66, 0x66, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00], // '"'
    [0x24, 0x7E, 0x24, 0x24, 0x7E, 0x24, 0x00, 0x00], // '#'
    [0x18, 0x3E, 0x60, 0x3C, 0x06, 0x7C, 0x18, 0x00], // '$'
    [0x62, 0x64, 0x08, 0x10, 0x26, 0x46, 0x00, 0x00], // '%'
    [0x30, 0x48, 0x30, 0x56, 0x44, 0x3A, 0x00, 0x00], // '&'
    [0x18, 0x18, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00], // '''
    [0x0C, 0x18, 0x30, 0x30, 0x30, 0x18, 0x0C, 0x00], // '('
    [0x30, 0x18, 0x0C, 0x0C, 0x0C, 0x18, 0x30, 0x00], // ')'
    [0x00, 0x44, 0x28, 0x7C, 0x28, 0x44, 0x00, 0x00], // '*'
    [0x00, 0x18, 0x18, 0x7E, 0x18, 0x18, 0x00, 0x00], // '+'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x30], // ','
    [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00], // '-'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00], // '.'
    [0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x00, 0x00], // '/'
    [0x3C, 0x66, 0x6E, 0x76, 0x66, 0x66, 0x3C, 0x00], // '0'
    [0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0x00], // '1'
    [0x3C, 0x66, 0x06, 0x1C, 0x30, 0x60, 0x7E, 0x00], // '2'
    [0x3C, 0x66, 0x06, 0x1C, 0x06, 0x66, 0x3C, 0x00], // '3'
    [0x0C, 0x1C, 0x3C, 0x6C, 0x7E, 0x0C, 0x0C, 0x00], // '4'
    [0x7E, 0x60, 0x7C, 0x06, 0x06, 0x66, 0x3C, 0x00], // '5'
    [0x3C, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x3C, 0x00], // '6'
    [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x30, 0x30, 0x00], // '7'
    [0x3C, 0x66, 0x66, 0x3C, 0x66, 0x66, 0x3C, 0x00], // '8'
    [0x3C, 0x66, 0x66, 0x3E, 0x06, 0x0C, 0x38, 0x00], // '9'
    [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x00, 0x00], // ':'
    [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x30, 0x00], // ';'
    [0x0C, 0x18, 0x30, 0x60, 0x30, 0x18, 0x0C, 0x00], // '<'
    [0x00, 0x00, 0x7E, 0x00, 0x7E, 0x00, 0x00, 0x00], // '='
    [0x30, 0x18, 0x0C, 0x06, 0x0C, 0x18, 0x30, 0x00], // '>'
    [0x3C, 0x66, 0x06, 0x1C, 0x18, 0x00, 0x18, 0x00], // '?'
    [0x3C, 0x66, 0x6E, 0x6A, 0x6E, 0x60, 0x3C, 0x00], // '@'
    [0x18, 0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x00], // 'A'
    [0x7C, 0x66, 0x66, 0x7C, 0x66, 0x66, 0x7C, 0x00], // 'B'
    [0x3C, 0x66, 0x60, 0x60, 0x60, 0x66, 0x3C, 0x00], // 'C'
    [0x78, 0x6C, 0x66, 0x66, 0x66, 0x6C, 0x78, 0x00], // 'D'
    [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x7E, 0x00], // 'E'
    [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x60, 0x00], // 'F'
    [0x3C, 0x66, 0x60, 0x6E, 0x66, 0x66, 0x3E, 0x00], // 'G'
    [0x66, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00], // 'H'
    [0x3C, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00], // 'I'
    [0x1E, 0x0C, 0x0C, 0x0C, 0x6C, 0x6C, 0x38, 0x00], // 'J'
    [0x66, 0x6C, 0x78, 0x70, 0x78, 0x6C, 0x66, 0x00], // 'K'
    [0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00], // 'L'
    [0x63, 0x77, 0x7F, 0x6B, 0x63, 0x63, 0x63, 0x00], // 'M'
    [0x66, 0x76, 0x7E, 0x7E, 0x6E, 0x66, 0x66, 0x00], // 'N'
    [0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00], // 'O'
    [0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60, 0x60, 0x00], // 'P'
    [0x3C, 0x66, 0x66, 0x66, 0x6A, 0x6C, 0x36, 0x00], // 'Q'
    [0x7C, 0x66, 0x66, 0x7C, 0x6C, 0x66, 0x66, 0x00], // 'R'
    [0x3C, 0x66, 0x60, 0x3C, 0x06, 0x66, 0x3C, 0x00], // 'S'
    [0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00], // 'T'
    [0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00], // 'U'
    [0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00], // 'V'
    [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00], // 'W'
    [0x66, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x66, 0x00], // 'X'
    [0x66, 0x66, 0x66, 0x3C, 0x18, 0x18, 0x18, 0x00], // 'Y'
    [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x7E, 0x00], // 'Z'
    [0x3C, 0x30, 0x30, 0x30, 0x30, 0x30, 0x3C, 0x00], // '['
    [0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x00, 0x00], // '\'
    [0x3C, 0x0C, 0x0C, 0x0C, 0x0C, 0x0C, 0x3C, 0x00], // ']'
    [0x18, 0x3C, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00], // '^'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7E, 0x00], // '_'
    [0x30, 0x18, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00], // '`'
    [0x00, 0x00, 0x3C, 0x06, 0x3E, 0x66, 0x3E, 0x00], // 'a'
    [0x60, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x7C, 0x00], // 'b'
    [0x00, 0x00, 0x3C, 0x66, 0x60, 0x66, 0x3C, 0x00], // 'c'
    [0x06, 0x06, 0x3E, 0x66, 0x66, 0x66, 0x3E, 0x00], // 'd'
    [0x00, 0x00, 0x3C, 0x66, 0x7E, 0x60, 0x3C, 0x00], // 'e'
    [0x1C, 0x30, 0x7C, 0x30, 0x30, 0x30, 0x30, 0x00], // 'f'
    [0x00, 0x00, 0x3E, 0x66, 0x66, 0x3E, 0x06, 0x3C], // 'g'
    [0x60, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x66, 0x00], // 'h'
    [0x18, 0x00, 0x38, 0x18, 0x18, 0x18, 0x3C, 0x00], // 'i'
    [0x0C, 0x00, 0x1C, 0x0C, 0x0C, 0x0C, 0x6C, 0x38], // 'j'
    [0x60, 0x60, 0x66, 0x6C, 0x78, 0x6C, 0x66, 0x00], // 'k'
    [0x38, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00], // 'l'
    [0x00, 0x00, 0x66, 0x7F, 0x6B, 0x63, 0x63, 0x00], // 'm'
    [0x00, 0x00, 0x7C, 0x66, 0x66, 0x66, 0x66, 0x00], // 'n'
    [0x00, 0x00, 0x3C, 0x66, 0x66, 0x66, 0x3C, 0x00], // 'o'
    [0x00, 0x00, 0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60], // 'p'
    [0x00, 0x00, 0x3E, 0x66, 0x66, 0x3E, 0x06, 0x06], // 'q'
    [0x00, 0x00, 0x7C, 0x66, 0x60, 0x60, 0x60, 0x00], // 'r'
    [0x00, 0x00, 0x3E, 0x60, 0x3C, 0x06, 0x7C, 0x00], // 's'
    [0x30, 0x30, 0x7C, 0x30, 0x30, 0x34, 0x18, 0x00], // 't'
    [0x00, 0x00, 0x66, 0x66, 0x66, 0x66, 0x3E, 0x00], // 'u'
    [0x00, 0x00, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00], // 'v'
    [0x00, 0x00, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00], // 'w'
    [0x00, 0x00, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x00], // 'x'
    [0x00, 0x00, 0x66, 0x66, 0x66, 0x3E, 0x06, 0x3C], // 'y'
    [0x00, 0x00, 0x7E, 0x0C, 0x18, 0x30, 0x7E, 0x00], // 'z'
    [0x0E, 0x18, 0x18, 0x70, 0x18, 0x18, 0x0E, 0x00], // '{'
    [0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00], // '|'
    [0x70, 0x18, 0x18, 0x0E, 0x18, 0x18, 0x70, 0x00], // '}'
    [0x32, 0x4C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // '~'
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_atlas_has_expected_size_and_solid_white_cell() {
        let rgba = build_font_atlas_rgba();
        assert_eq!(rgba.len(), ATLAS_W * ATLAS_H * 4);
        // Solid white pixel at (124, 44)
        let o = (44 * ATLAS_W + 124) * 4;
        assert_eq!(&rgba[o..o + 4], &[255, 255, 255, 255]);
        // Space (' ', cell 0) is transparent
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
    }
}
