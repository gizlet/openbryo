//! Dual-target GLSL shaders: `#version 330 core` on macOS, `#version 300 es` (FP16-safe) on Linux.

use std::ffi::CString;

use crate::gl::{
    Gl, GLint, GLuint, GL_COMPILE_STATUS, GL_FRAGMENT_SHADER, GL_INFO_LOG_LENGTH, GL_LINK_STATUS,
    GL_VERTEX_SHADER,
};

pub const MAX_POINT_LIGHTS: usize = 8;

#[cfg(target_os = "macos")]
const SHADER_HEADER_VS: &str = "#version 330 core\n";
#[cfg(not(target_os = "macos"))]
const SHADER_HEADER_VS: &str = "#version 300 es\nprecision highp float;\nprecision mediump int;\n";

#[cfg(target_os = "macos")]
const SHADER_HEADER_FS: &str = "#version 330 core\n";
#[cfg(not(target_os = "macos"))]
const SHADER_HEADER_FS: &str = "#version 300 es\nprecision mediump float;\nprecision mediump int;\n";

#[cfg(target_os = "macos")]
const WORLD_VS_BODY: &str = r#"
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec4 a_color;

uniform mat4 u_view_proj;
uniform mat4 u_model;
uniform vec3 u_cam_pos;

out vec3 v_normal;
out vec2 v_uv;
out vec4 v_color;
out vec3 v_rel_pos;
out float v_dist;

void main() {
    vec4 world_p = u_model * vec4(a_pos, 1.0);
    vec3 rel = world_p.xyz - u_cam_pos;
    v_normal = mat3(u_model) * a_normal;
    v_uv = a_uv;
    v_color = a_color;
    v_rel_pos = rel;
    v_dist = length(rel);
    gl_Position = u_view_proj * world_p;
}
"#;

#[cfg(target_os = "macos")]
const WORLD_FS_OPAQUE_BODY: &str = r#"
in vec3 v_normal;
in vec2 v_uv;
in vec4 v_color;
in vec3 v_rel_pos;
in float v_dist;

uniform sampler2D u_tex;
uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform vec3 u_ambient_color;
uniform vec3 u_sky_color;
uniform vec3 u_ground_color;
uniform vec3 u_fog_color;
uniform vec2 u_fog_range;
uniform float u_unlit;
uniform int u_num_lights;
uniform vec4 u_light_rel_rad[8];
uniform vec4 u_light_col_int[8];

out vec4 o_color;

void main() {
    vec4 tex = texture(u_tex, v_uv);
    float alpha = tex.a * v_color.a;

    vec3 lit;
    if (u_unlit > 0.5) {
        lit = tex.rgb * v_color.rgb * 1.45;
    } else {
        vec3 n = normalize(v_normal);
        if (!gl_FrontFacing) {
            n = -n;
        }

        float ndl = max(dot(n, u_sun_dir), 0.0);
        float back_fill = max(-dot(n, u_sun_dir), 0.0) * 0.14;
        float hemi = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
        vec3 amb = mix(u_ground_color, u_sky_color, hemi) * u_ambient_color;
        vec3 light_sum = amb + u_sun_color * (ndl + back_fill);

        for (int i = 0; i < 8; i++) {
            if (i >= u_num_lights) {
                break;
            }
            vec3 lvec = u_light_rel_rad[i].xyz - v_rel_pos;
            float dist = length(lvec);
            float rad = max(u_light_rel_rad[i].w, 1.0);
            if (dist < rad) {
                float att = 1.0 - dist / rad;
                att = att * att;
                vec3 ldir = lvec / max(dist, 0.001);
                float wrap_ndl = max(dot(n, ldir), 0.0) * 0.78 + 0.22;
                light_sum += u_light_col_int[i].rgb * (u_light_col_int[i].w * att * wrap_ndl);
            }
        }

        vec3 toned_light = light_sum / (vec3(1.0) + light_sum * 0.18);
        lit = tex.rgb * v_color.rgb * toned_light;
    }

    float fog = clamp((v_dist - u_fog_range.x) / max(u_fog_range.y - u_fog_range.x, 1.0), 0.0, 1.0);
    vec3 final_rgb = mix(lit, u_fog_color, fog);
    o_color = vec4(final_rgb, alpha);
}
"#;

#[cfg(target_os = "macos")]
const WORLD_FS_ALPHA_BODY: &str = r#"
in vec3 v_normal;
in vec2 v_uv;
in vec4 v_color;
in vec3 v_rel_pos;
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
uniform float u_unlit;
uniform int u_num_lights;
uniform vec4 u_light_rel_rad[8];
uniform vec4 u_light_col_int[8];

out vec4 o_color;

void main() {
    vec4 tex = texture(u_tex, v_uv);
    float alpha = tex.a * v_color.a;
    if (u_alpha_ref > 0.0 && alpha < u_alpha_ref) {
        discard;
    }

    vec3 lit;
    if (u_unlit > 0.5) {
        lit = tex.rgb * v_color.rgb * 1.45;
    } else {
        vec3 n = normalize(v_normal);
        if (!gl_FrontFacing) {
            n = -n;
        }

        float ndl = max(dot(n, u_sun_dir), 0.0);
        float back_fill = max(-dot(n, u_sun_dir), 0.0) * 0.14;
        float hemi = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
        vec3 amb = mix(u_ground_color, u_sky_color, hemi) * u_ambient_color;
        vec3 light_sum = amb + u_sun_color * (ndl + back_fill);

        for (int i = 0; i < 8; i++) {
            if (i >= u_num_lights) {
                break;
            }
            vec3 lvec = u_light_rel_rad[i].xyz - v_rel_pos;
            float dist = length(lvec);
            float rad = max(u_light_rel_rad[i].w, 1.0);
            if (dist < rad) {
                float att = 1.0 - dist / rad;
                att = att * att;
                vec3 ldir = lvec / max(dist, 0.001);
                float wrap_ndl = max(dot(n, ldir), 0.0) * 0.78 + 0.22;
                light_sum += u_light_col_int[i].rgb * (u_light_col_int[i].w * att * wrap_ndl);
            }
        }

        vec3 toned_light = light_sum / (vec3(1.0) + light_sum * 0.18);
        lit = tex.rgb * v_color.rgb * toned_light;
    }

    float fog = clamp((v_dist - u_fog_range.x) / max(u_fog_range.y - u_fog_range.x, 1.0), 0.0, 1.0);
    vec3 final_rgb = mix(lit, u_fog_color, fog);
    o_color = vec4(final_rgb, alpha);
}
"#;

// GLES 3.0 handheld path: evaluate sun + hemisphere + up to 4 nearest point lights + fog in the
// vertex shader, and split opaque (NO `discard` -> hardware Early-Z / FPZS on Mali-G31!) from
// alpha-tested geometry so the single Mali-G31 MC1 shader core spends minimal ALU per pixel.
#[cfg(not(target_os = "macos"))]
const WORLD_VS_BODY: &str = r#"
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec4 a_color;

uniform mat4 u_view_proj;
uniform mat4 u_model;
uniform vec3 u_cam_pos;
uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform vec3 u_ambient_color;
uniform vec3 u_sky_color;
uniform vec3 u_ground_color;
uniform vec2 u_fog_range;
uniform float u_unlit;
uniform int u_num_lights;
uniform vec4 u_light_rel_rad[8];
uniform vec4 u_light_col_int[8];

out vec2 v_uv;
out vec3 v_light;
out float v_alpha;
out float v_fog;

void main() {
    vec4 world_p = u_model * vec4(a_pos, 1.0);
    vec3 rel = world_p.xyz - u_cam_pos;
    float dist = length(rel);

    if (u_unlit > 0.5) {
        v_light = a_color.rgb * 1.45;
    } else {
        vec3 n = normalize(mat3(u_model) * a_normal);
        float ndl = max(dot(n, u_sun_dir), 0.0);
        float back_fill = max(-dot(n, u_sun_dir), 0.0) * 0.14;
        float hemi = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
        vec3 amb = mix(u_ground_color, u_sky_color, hemi) * u_ambient_color;
        vec3 light_sum = amb + u_sun_color * (ndl + back_fill);

        int nlights = min(u_num_lights, 4);
        for (int i = 0; i < 4; i++) {
            if (i >= nlights) {
                break;
            }
            vec3 lvec = u_light_rel_rad[i].xyz - rel;
            float ldist = length(lvec);
            float rad = max(u_light_rel_rad[i].w, 1.0);
            if (ldist < rad) {
                float att = 1.0 - ldist / rad;
                att = att * att;
                vec3 ldir = lvec / max(ldist, 0.001);
                float wrap_ndl = max(dot(n, ldir), 0.0) * 0.78 + 0.22;
                light_sum += u_light_col_int[i].rgb * (u_light_col_int[i].w * att * wrap_ndl);
            }
        }
        vec3 toned = light_sum / (vec3(1.0) + light_sum * 0.18);
        v_light = a_color.rgb * toned;
    }

    v_uv = a_uv;
    v_alpha = a_color.a;
    v_fog = clamp((dist - u_fog_range.x) / max(u_fog_range.y - u_fog_range.x, 1.0), 0.0, 1.0);
    gl_Position = u_view_proj * world_p;
}
"#;

#[cfg(not(target_os = "macos"))]
const WORLD_FS_OPAQUE_BODY: &str = r#"
in vec2 v_uv;
in vec3 v_light;
in float v_alpha;
in float v_fog;

uniform sampler2D u_tex;
uniform vec3 u_fog_color;

out vec4 o_color;

void main() {
    vec4 tex = texture(u_tex, v_uv);
    vec3 lit = tex.rgb * v_light;
    o_color = vec4(mix(lit, u_fog_color, v_fog), tex.a * v_alpha);
}
"#;

#[cfg(not(target_os = "macos"))]
const WORLD_FS_ALPHA_BODY: &str = r#"
in vec2 v_uv;
in vec3 v_light;
in float v_alpha;
in float v_fog;

uniform sampler2D u_tex;
uniform vec3 u_fog_color;
uniform float u_alpha_ref;

out vec4 o_color;

void main() {
    vec4 tex = texture(u_tex, v_uv);
    float alpha = tex.a * v_alpha;
    if (u_alpha_ref > 0.0 && alpha < u_alpha_ref) {
        discard;
    }
    vec3 lit = tex.rgb * v_light;
    o_color = vec4(mix(lit, u_fog_color, v_fog), alpha);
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
uniform vec2 u_proj_scale;
uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform vec3 u_moon_dir;
uniform vec3 u_sky_top;
uniform vec3 u_sky_mid;
uniform vec3 u_sky_horizon;
uniform float u_night_factor;

out vec4 o_color;

float star_hash(vec3 p) {
    vec3 q = fract(p * vec3(127.1, 311.7, 74.7));
    q += dot(q, q.yzx + 19.19);
    return fract((q.x + q.y) * q.z);
}

void main() {
    vec3 dir = normalize(
        u_cam_forward
        + u_cam_right * (v_ndc.x * u_proj_scale.x)
        + u_cam_up * (v_ndc.y * u_proj_scale.y)
    );
    float h = clamp(dir.z, 0.0, 1.0);
    vec3 low = mix(u_sky_horizon, u_sky_mid, smoothstep(0.0, 0.24, h));
    vec3 col = mix(low, u_sky_top, smoothstep(0.18, 0.88, h));

    // Sun disc + warm atmospheric Mie scattering near horizon
    float sun_vis = smoothstep(-0.10, 0.08, u_sun_dir.z);
    float sun_amt = max(dot(dir, u_sun_dir), 0.0);
    float horizon_warm = exp(-h * 4.2) * pow(sun_amt, 3.0);
    col += u_sun_color * sun_vis * (
        pow(sun_amt, 240.0) * 1.45
        + pow(sun_amt, 28.0) * 0.38
        + horizon_warm * 0.42
    );

    // Desert night stars and moon
    if (u_night_factor > 0.01 && dir.z > 0.02) {
        float moon_amt = max(dot(dir, u_moon_dir), 0.0);
        col += vec3(0.82, 0.88, 1.0) * u_night_factor * (
            smoothstep(0.9985, 0.9993, moon_amt) * 1.15
            + pow(moon_amt, 24.0) * 0.16
        );
        vec3 cell = floor(dir * 260.0);
        float sh = star_hash(cell);
        if (sh > 0.9945) {
            float bright = (sh - 0.9945) / 0.0055;
            col += vec3(0.92, 0.95, 1.0) * (bright * bright * u_night_factor * smoothstep(0.04, 0.30, dir.z) * 0.85);
        }
    }

    o_color = vec4(col, 1.0);
}
"#;

const WATER_VS_BODY: &str = r#"
layout(location = 0) in vec3 a_pos;

uniform mat4 u_view_proj;
uniform vec3 u_cam_pos;

out vec2 v_world_xy;
out vec3 v_rel_pos;
out float v_dist;

void main() {
    vec3 rel = a_pos - u_cam_pos;
    v_world_xy = a_pos.xy * 0.012;
    v_rel_pos = rel;
    v_dist = length(rel);
    gl_Position = u_view_proj * vec4(a_pos, 1.0);
}
"#;

const WATER_FS_BODY: &str = r#"
in vec2 v_world_xy;
in vec3 v_rel_pos;
in float v_dist;

uniform float u_time;
uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform vec3 u_sky_color;
uniform vec3 u_fog_color;
uniform vec2 u_fog_range;

out vec4 o_color;

void main() {
    float w1 = sin(v_world_xy.x * 3.1 + u_time * 1.4 + sin(v_world_xy.y * 2.2 - u_time * 0.8));
    float w2 = cos(v_world_xy.y * 4.3 - u_time * 1.7 + cos(v_world_xy.x * 2.7 + u_time * 1.1));
    vec3 n = normalize(vec3(w1 * 0.09, w2 * 0.09, 1.0));
    vec3 v = normalize(-v_rel_pos);
    float fresnel = pow(1.0 - max(dot(n, v), 0.0), 3.0);

    vec3 deep_tint = vec3(0.11, 0.24, 0.26);
    vec3 shallow_tint = vec3(0.22, 0.38, 0.36);
    vec3 base = mix(deep_tint, shallow_tint, 0.5 + 0.25 * (w1 + w2));
    vec3 refl = mix(base, u_sky_color * 0.85, clamp(0.22 + fresnel * 0.62, 0.0, 0.85));

    vec3 h = normalize(u_sun_dir + v);
    float spec = pow(max(dot(n, h), 0.0), 48.0) * 0.75;
    vec3 lit = refl + u_sun_color * spec;

    float fog = clamp((v_dist - u_fog_range.x) / max(u_fog_range.y - u_fog_range.x, 1.0), 0.0, 1.0);
    vec3 final_rgb = mix(lit, u_fog_color, fog);
    o_color = vec4(final_rgb, clamp(0.68 + fresnel * 0.24, 0.65, 0.92));
}
"#;

const HUD_VS_BODY: &str = r#"
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_color;

uniform vec2 u_screen_size;

out vec2 v_uv;
out vec4 v_color;

void main() {
    vec2 ndc = vec2(
        (a_pos.x / max(u_screen_size.x, 1.0)) * 2.0 - 1.0,
        1.0 - (a_pos.y / max(u_screen_size.y, 1.0)) * 2.0
    );
    v_uv = a_uv;
    v_color = a_color;
    gl_Position = vec4(ndc, 0.0, 1.0);
}
"#;

const HUD_FS_BODY: &str = r#"
in vec2 v_uv;
in vec4 v_color;

uniform sampler2D u_atlas;

out vec4 o_color;

void main() {
    vec4 tex = texture(u_atlas, v_uv);
    o_color = tex * v_color;
}
"#;

const BLIT_VS_BODY: &str = r#"
out vec2 v_uv;
void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const BLIT_FS_BODY: &str = r#"
in vec2 v_uv;
uniform sampler2D u_tex;
out vec4 o_color;
void main() {
    o_color = vec4(texture(u_tex, v_uv).rgb, 1.0);
}
"#;

const BACKDROP_VS_BODY: &str = r#"
out vec2 v_screen_uv;
void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    // Screen UV with (0,0) at top-left and (1,1) at bottom-right to match top-down DDS rows.
    v_screen_uv = vec2(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const BACKDROP_FS_BODY: &str = r#"
in vec2 v_screen_uv;

uniform sampler2D u_tex;
uniform vec2 u_uv_scale;
uniform vec2 u_uv_offset;
uniform float u_darken;
uniform float u_vignette;
uniform float u_has_tex;

out vec4 o_color;

void main() {
    vec3 rgb;
    if (u_has_tex > 0.5) {
        vec2 uv = clamp(v_screen_uv * u_uv_scale + u_uv_offset, vec2(0.001), vec2(0.999));
        rgb = texture(u_tex, uv).rgb;
    } else {
        // Warm Mojave amber atmospheric fallback gradient when no texture is available
        float grad = clamp(v_screen_uv.y, 0.0, 1.0);
        vec3 top_col = vec3(0.08, 0.05, 0.03);
        vec3 mid_col = vec3(0.24, 0.14, 0.05);
        vec3 bot_col = vec3(0.05, 0.03, 0.02);
        rgb = (grad < 0.55)
            ? mix(top_col, mid_col, grad / 0.55)
            : mix(mid_col, bot_col, (grad - 0.55) / 0.45);
    }

    // Subtle radial vignette + gentle bottom scrim so amber UI text stays crisp on bright art
    vec2 centered = (v_screen_uv - vec2(0.5)) * 2.0;
    float radial = smoothstep(0.35, 1.45, length(centered));
    float bottom_scrim = smoothstep(0.58, 1.0, v_screen_uv.y) * 0.42;
    float scrim = clamp(u_darken + (radial * 0.48 + bottom_scrim) * u_vignette, 0.0, 0.92);
    vec3 final_rgb = mix(rgb, vec3(0.04, 0.028, 0.014), scrim);
    o_color = vec4(final_rgb, 1.0);
}
"#;

pub struct WorldProgram {
    pub program: GLuint,
    pub u_view_proj: GLint,
    pub u_model: GLint,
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
    pub u_unlit: GLint,
    pub u_num_lights: GLint,
    pub u_light_rel_rad: GLint,
    pub u_light_col_int: GLint,
}

impl WorldProgram {
    pub fn build(gl: &Gl, alpha_test: bool) -> Result<Self, String> {
        let vs = format!("{SHADER_HEADER_VS}{WORLD_VS_BODY}");
        let fs_body = if alpha_test {
            WORLD_FS_ALPHA_BODY
        } else {
            WORLD_FS_OPAQUE_BODY
        };
        let fs = format!("{SHADER_HEADER_FS}{fs_body}");
        let program = link_program(gl, &vs, &fs)?;
        Ok(Self {
            program,
            u_view_proj: gl.uniform_location(program, "u_view_proj"),
            u_model: gl.uniform_location(program, "u_model"),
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
            u_unlit: gl.uniform_location(program, "u_unlit"),
            u_num_lights: gl.uniform_location(program, "u_num_lights"),
            u_light_rel_rad: gl.uniform_location(program, "u_light_rel_rad[0]"),
            u_light_col_int: gl.uniform_location(program, "u_light_col_int[0]"),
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
    pub u_sun_color: GLint,
    pub u_moon_dir: GLint,
    pub u_sky_top: GLint,
    pub u_sky_mid: GLint,
    pub u_sky_horizon: GLint,
    pub u_night_factor: GLint,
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
            u_sun_color: gl.uniform_location(program, "u_sun_color"),
            u_moon_dir: gl.uniform_location(program, "u_moon_dir"),
            u_sky_top: gl.uniform_location(program, "u_sky_top"),
            u_sky_mid: gl.uniform_location(program, "u_sky_mid"),
            u_sky_horizon: gl.uniform_location(program, "u_sky_horizon"),
            u_night_factor: gl.uniform_location(program, "u_night_factor"),
        })
    }
}

pub struct WaterProgram {
    pub program: GLuint,
    pub u_view_proj: GLint,
    pub u_cam_pos: GLint,
    pub u_time: GLint,
    pub u_sun_dir: GLint,
    pub u_sun_color: GLint,
    pub u_sky_color: GLint,
    pub u_fog_color: GLint,
    pub u_fog_range: GLint,
}

impl WaterProgram {
    pub fn build(gl: &Gl) -> Result<Self, String> {
        let vs = format!("{SHADER_HEADER_VS}{WATER_VS_BODY}");
        let fs = format!("{SHADER_HEADER_FS}{WATER_FS_BODY}");
        let program = link_program(gl, &vs, &fs)?;
        Ok(Self {
            program,
            u_view_proj: gl.uniform_location(program, "u_view_proj"),
            u_cam_pos: gl.uniform_location(program, "u_cam_pos"),
            u_time: gl.uniform_location(program, "u_time"),
            u_sun_dir: gl.uniform_location(program, "u_sun_dir"),
            u_sun_color: gl.uniform_location(program, "u_sun_color"),
            u_sky_color: gl.uniform_location(program, "u_sky_color"),
            u_fog_color: gl.uniform_location(program, "u_fog_color"),
            u_fog_range: gl.uniform_location(program, "u_fog_range"),
        })
    }
}

pub struct HudProgram {
    pub program: GLuint,
    pub u_screen_size: GLint,
    pub u_atlas: GLint,
}

impl HudProgram {
    pub fn build(gl: &Gl) -> Result<Self, String> {
        let vs = format!("{SHADER_HEADER_VS}{HUD_VS_BODY}");
        let fs = format!("{SHADER_HEADER_FS}{HUD_FS_BODY}");
        let program = link_program(gl, &vs, &fs)?;
        Ok(Self {
            program,
            u_screen_size: gl.uniform_location(program, "u_screen_size"),
            u_atlas: gl.uniform_location(program, "u_atlas"),
        })
    }
}

pub struct BlitProgram {
    pub program: GLuint,
    pub u_tex: GLint,
}

impl BlitProgram {
    pub fn build(gl: &Gl) -> Result<Self, String> {
        let vs = format!("{SHADER_HEADER_VS}{BLIT_VS_BODY}");
        let fs = format!("{SHADER_HEADER_FS}{BLIT_FS_BODY}");
        let program = link_program(gl, &vs, &fs)?;
        Ok(Self {
            program,
            u_tex: gl.uniform_location(program, "u_tex"),
        })
    }
}

pub struct BackdropProgram {
    pub program: GLuint,
    pub u_tex: GLint,
    pub u_uv_scale: GLint,
    pub u_uv_offset: GLint,
    pub u_darken: GLint,
    pub u_vignette: GLint,
    pub u_has_tex: GLint,
}

impl BackdropProgram {
    pub fn build(gl: &Gl) -> Result<Self, String> {
        let vs = format!("{SHADER_HEADER_VS}{BACKDROP_VS_BODY}");
        let fs = format!("{SHADER_HEADER_FS}{BACKDROP_FS_BODY}");
        let program = link_program(gl, &vs, &fs)?;
        Ok(Self {
            program,
            u_tex: gl.uniform_location(program, "u_tex"),
            u_uv_scale: gl.uniform_location(program, "u_uv_scale"),
            u_uv_offset: gl.uniform_location(program, "u_uv_offset"),
            u_darken: gl.uniform_location(program, "u_darken"),
            u_vignette: gl.uniform_location(program, "u_vignette"),
            u_has_tex: gl.uniform_location(program, "u_has_tex"),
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
