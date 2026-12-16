//! Dual-target GLSL shaders: `#version 330 core` on macOS, `#version 300 es` (FP16-friendly) on Linux.

use std::ffi::CString;

use crate::gl::{
    Gl, GLint, GLuint, GL_COMPILE_STATUS, GL_FRAGMENT_SHADER, GL_INFO_LOG_LENGTH, GL_LINK_STATUS,
    GL_VERTEX_SHADER,
};

#[cfg(target_os = "macos")]
const SHADER_HEADER_VS: &str = "#version 330 core\n";
#[cfg(not(target_os = "macos"))]
const SHADER_HEADER_VS: &str = "#version 300 es\nprecision highp float;\nprecision mediump int;\n";

#[cfg(target_os = "macos")]
const SHADER_HEADER_FS: &str = "#version 330 core\n";
#[cfg(not(target_os = "macos"))]
const SHADER_HEADER_FS: &str = "#version 300 es\nprecision mediump float;\nprecision mediump int;\n";

const WORLD_VS_BODY: &str = r#"
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec4 a_color;

uniform mat4 u_mvp;
uniform vec3 u_cam_pos;

out vec3 v_normal;
out vec2 v_uv;
out vec4 v_color;
out float v_dist;

void main() {
    v_normal = a_normal;
    v_uv = a_uv;
    v_color = a_color;
    v_dist = length(a_pos - u_cam_pos);
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

const WORLD_FS_BODY: &str = r#"
in vec3 v_normal;
in vec2 v_uv;
in vec4 v_color;
in float v_dist;

uniform sampler2D u_tex;
uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform vec3 u_ambient_color;
uniform vec3 u_sky_color;
uniform vec3 u_ground_color;
uniform vec3 u_fog_color;
uniform vec2 u_fog_range;
uniform float u_alpha_ref;

out vec4 o_color;

void main() {
    vec4 tex = texture(u_tex, v_uv);
    float alpha = tex.a * v_color.a;
    if (u_alpha_ref > 0.0 && alpha < u_alpha_ref) {
        discard;
    }

    vec3 n = normalize(v_normal);
    if (!gl_FrontFacing) {
        n = -n;
    }

    float ndl = max(dot(n, u_sun_dir), 0.0);
    float back_fill = max(-dot(n, u_sun_dir), 0.0) * 0.14;
    float hemi = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
    vec3 amb = mix(u_ground_color, u_sky_color, hemi) * u_ambient_color;
    vec3 lit = tex.rgb * v_color.rgb * (amb + u_sun_color * (ndl + back_fill));

    float fog = clamp((v_dist - u_fog_range.x) / max(u_fog_range.y - u_fog_range.x, 1.0), 0.0, 1.0);
    vec3 final_rgb = mix(lit, u_fog_color, fog);
    o_color = vec4(final_rgb, alpha);
}
"#;

const SKY_VS_BODY: &str = r#"
out vec2 v_ndc;
void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    v_ndc = pos;
    gl_Position = vec4(pos, 0.9999, 1.0);
}
"#;

const SKY_FS_BODY: &str = r#"
in vec2 v_ndc;

uniform vec3 u_cam_forward;
uniform vec3 u_cam_right;
uniform vec3 u_cam_up;
uniform vec2 u_proj_scale; // (tan_half_fov * aspect, tan_half_fov)
uniform vec3 u_sun_dir;
uniform vec3 u_sky_top;
uniform vec3 u_sky_horizon;

out vec4 o_color;

void main() {
    vec3 dir = normalize(
        u_cam_forward
        + u_cam_right * (v_ndc.x * u_proj_scale.x)
        + u_cam_up * (v_ndc.y * u_proj_scale.y)
    );
    float h = clamp(dir.z, 0.0, 1.0);
    float t = pow(h, 0.55);
    vec3 col = mix(u_sky_horizon, u_sky_top, t);
    float sun_amt = max(dot(dir, u_sun_dir), 0.0);
    col += vec3(1.0, 0.88, 0.65) * (pow(sun_amt, 64.0) * 0.65 + pow(sun_amt, 8.0) * 0.14);
    o_color = vec4(col, 1.0);
}
"#;

pub struct WorldProgram {
    pub program: GLuint,
    pub u_mvp: GLint,
    pub u_cam_pos: GLint,
    pub u_tex: GLint,
    pub u_sun_dir: GLint,
    pub u_sun_color: GLint,
    pub u_ambient_color: GLint,
    pub u_sky_color: GLint,
    pub u_ground_color: GLint,
    pub u_fog_color: GLint,
    pub u_fog_range: GLint,
    pub u_alpha_ref: GLint,
}

impl WorldProgram {
    pub fn build(gl: &Gl) -> Result<Self, String> {
        let vs = format!("{SHADER_HEADER_VS}{WORLD_VS_BODY}");
        let fs = format!("{SHADER_HEADER_FS}{WORLD_FS_BODY}");
        let program = link_program(gl, &vs, &fs)?;
        Ok(Self {
            program,
            u_mvp: gl.uniform_location(program, "u_mvp"),
            u_cam_pos: gl.uniform_location(program, "u_cam_pos"),
            u_tex: gl.uniform_location(program, "u_tex"),
            u_sun_dir: gl.uniform_location(program, "u_sun_dir"),
            u_sun_color: gl.uniform_location(program, "u_sun_color"),
            u_ambient_color: gl.uniform_location(program, "u_ambient_color"),
            u_sky_color: gl.uniform_location(program, "u_sky_color"),
            u_ground_color: gl.uniform_location(program, "u_ground_color"),
            u_fog_color: gl.uniform_location(program, "u_fog_color"),
            u_fog_range: gl.uniform_location(program, "u_fog_range"),
            u_alpha_ref: gl.uniform_location(program, "u_alpha_ref"),
        })
    }
}

pub struct SkyProgram {
    pub program: GLuint,
    pub u_cam_forward: GLint,
    pub u_cam_right: GLint,
    pub u_cam_up: GLint,
    pub u_proj_scale: GLint,
    pub u_sun_dir: GLint,
    pub u_sky_top: GLint,
    pub u_sky_horizon: GLint,
}

impl SkyProgram {
    pub fn build(gl: &Gl) -> Result<Self, String> {
        let vs = format!("{SHADER_HEADER_VS}{SKY_VS_BODY}");
        let fs = format!("{SHADER_HEADER_FS}{SKY_FS_BODY}");
        let program = link_program(gl, &vs, &fs)?;
        Ok(Self {
            program,
            u_cam_forward: gl.uniform_location(program, "u_cam_forward"),
            u_cam_right: gl.uniform_location(program, "u_cam_right"),
            u_cam_up: gl.uniform_location(program, "u_cam_up"),
            u_proj_scale: gl.uniform_location(program, "u_proj_scale"),
            u_sun_dir: gl.uniform_location(program, "u_sun_dir"),
            u_sky_top: gl.uniform_location(program, "u_sky_top"),
            u_sky_horizon: gl.uniform_location(program, "u_sky_horizon"),
        })
    }
}

fn compile_shader(gl: &Gl, kind: u32, src: &str) -> Result<GLuint, String> {
    unsafe {
        let sh = (gl.CreateShader)(kind);
        let csrc = CString::new(src).map_err(|_| "shader source contains NUL".to_string())?;
        let ptr = csrc.as_ptr();
        let len = src.len() as GLint;
        (gl.ShaderSource)(sh, 1, &ptr, &len);
        (gl.CompileShader)(sh);

        let mut ok = 0;
        (gl.GetShaderiv)(sh, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut log_len = 0;
            (gl.GetShaderiv)(sh, GL_INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0u8; log_len.max(1) as usize];
            let mut written = 0;
            (gl.GetShaderInfoLog)(sh, buf.len() as GLint, &mut written, buf.as_mut_ptr() as *mut _);
            (gl.DeleteShader)(sh);
            let msg = String::from_utf8_lossy(&buf[..written.max(0) as usize]).into_owned();
            return Err(format!("shader compile error: {msg}"));
        }
        Ok(sh)
    }
}

fn link_program(gl: &Gl, vs_src: &str, fs_src: &str) -> Result<GLuint, String> {
    let vs = compile_shader(gl, GL_VERTEX_SHADER, vs_src)?;
    let fs = compile_shader(gl, GL_FRAGMENT_SHADER, fs_src).inspect_err(|_| unsafe {
        (gl.DeleteShader)(vs);
    })?;
    unsafe {
        let prog = (gl.CreateProgram)();
        (gl.AttachShader)(prog, vs);
        (gl.AttachShader)(prog, fs);
        (gl.LinkProgram)(prog);
        (gl.DeleteShader)(vs);
        (gl.DeleteShader)(fs);

        let mut ok = 0;
        (gl.GetProgramiv)(prog, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            let mut log_len = 0;
            (gl.GetProgramiv)(prog, GL_INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0u8; log_len.max(1) as usize];
            let mut written = 0;
            (gl.GetProgramInfoLog)(prog, buf.len() as GLint, &mut written, buf.as_mut_ptr() as *mut _);
            (gl.DeleteProgram)(prog);
            let msg = String::from_utf8_lossy(&buf[..written.max(0) as usize]).into_owned();
            return Err(format!("program link error: {msg}"));
        }
        Ok(prog)
    }
}
