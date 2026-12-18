struct WorldFrame {
    view_proj: mat4x4<f32>,
    cam_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    ambient_color: vec4<f32>,
    sky_color: vec4<f32>,
    ground_color: vec4<f32>,
    fog_color: vec4<f32>,
    // (fog_near, fog_far, num_lights, 0.0)
    fog_params: vec4<f32>,
    light_rel_rad: array<vec4<f32>, 8>,
    light_col_int: array<vec4<f32>, 8>,
};

struct WorldDraw {
    model: mat4x4<f32>,
    // (alpha_ref, unlit, 0.0, 0.0)
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_frame: WorldFrame;
@group(0) @binding(1) var<uniform> u_draw: WorldDraw;

@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct VertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

fn gl_to_rhi_clip(clip_in: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(clip_in.x, clip_in.y, clip_in.z * 0.5 + clip_in.w * 0.5, clip_in.w);
}

fn eval_lighting(n: vec3<f32>, rel: vec3<f32>, max_lights: i32) -> vec3<f32> {
    let sun_dir = u_frame.sun_dir.xyz;
    let ndl = max(dot(n, sun_dir), 0.0);
    let back_fill = max(-dot(n, sun_dir), 0.0) * 0.14;
    let hemi = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
    let amb = mix(u_frame.ground_color.xyz, u_frame.sky_color.xyz, hemi) * u_frame.ambient_color.xyz;
    var light_sum = amb + u_frame.sun_color.xyz * (ndl + back_fill);

    let nlights = min(i32(u_frame.fog_params.z + 0.5), max_lights);
    for (var i: i32 = 0; i < 8; i = i + 1) {
        if (i >= max_lights) {
            break;
        }
        if (i < nlights) {
            let lr = u_frame.light_rel_rad[i];
            let lc = u_frame.light_col_int[i];
            let lvec = lr.xyz - rel;
            let dist = length(lvec);
            let rad = max(lr.w, 1.0);
            if (dist < rad) {
                let att_lin = 1.0 - dist / rad;
                let att = att_lin * att_lin;
                let ldir = lvec / max(dist, 0.001);
                let wrap_ndl = max(dot(n, ldir), 0.0) * 0.78 + 0.22;
                light_sum = light_sum + lc.rgb * (lc.w * att * wrap_ndl);
            }
        }
    }

    return light_sum / (vec3<f32>(1.0) + light_sum * 0.18);
}

// ---------------------------------------------------------------------------
// Desktop path: per-pixel sun + hemisphere + up to 8 dynamic point lights.
// ---------------------------------------------------------------------------
struct DesktopOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) rel_pos: vec3<f32>,
    @location(4) dist: f32,
};

@vertex
fn vs_desktop(inp: VertexIn) -> DesktopOut {
    let world_p = u_draw.model * vec4<f32>(inp.pos, 1.0);
    let rel = world_p.xyz - u_frame.cam_pos.xyz;
    let m3 = mat3x3<f32>(
        u_draw.model[0].xyz,
        u_draw.model[1].xyz,
        u_draw.model[2].xyz,
    );
    var out: DesktopOut;
    out.clip_pos = gl_to_rhi_clip(u_frame.view_proj * world_p);
    out.normal = m3 * inp.normal;
    out.uv = inp.uv;
    out.color = inp.color;
    out.rel_pos = rel;
    out.dist = length(rel);
    return out;
}

fn shade_desktop(inp: DesktopOut, front_facing: bool, tex: vec4<f32>) -> vec4<f32> {
    let alpha = tex.a * inp.color.a;
    var lit: vec3<f32>;
    if (u_draw.params.y > 0.5) {
        lit = tex.rgb * inp.color.rgb * 1.45;
    } else {
        let len_n = length(inp.normal);
        var n = select(vec3<f32>(0.0, 0.0, 1.0), inp.normal / max(len_n, 1e-6), len_n > 1e-6);
        if (!front_facing) {
            n = -n;
        }
        lit = tex.rgb * inp.color.rgb * eval_lighting(n, inp.rel_pos, 8);
    }
    let fog = clamp(
        (inp.dist - u_frame.fog_params.x) / max(u_frame.fog_params.y - u_frame.fog_params.x, 1.0),
        0.0,
        1.0,
    );
    return vec4<f32>(mix(lit, u_frame.fog_color.xyz, fog), alpha);
}

@fragment
fn fs_desktop_opaque(inp: DesktopOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let tex = textureSample(u_tex, u_smp, inp.uv);
    return shade_desktop(inp, front_facing, tex);
}

@fragment
fn fs_desktop_alpha(inp: DesktopOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let alpha = tex.a * inp.color.a;
    if (u_draw.params.x > 0.0 && alpha < u_draw.params.x) {
        discard;
    }
    return shade_desktop(inp, front_facing, tex);
}

// ---------------------------------------------------------------------------
// Handheld path (Mali-G31): per-vertex sun + hemisphere + 4 point lights + fog,
// with zero `discard` in the opaque fragment entry to preserve hardware Early-Z.
// ---------------------------------------------------------------------------
struct HandheldOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) light: vec3<f32>,
    @location(2) alpha: f32,
    @location(3) fog: f32,
};

@vertex
fn vs_handheld(inp: VertexIn) -> HandheldOut {
    let world_p = u_draw.model * vec4<f32>(inp.pos, 1.0);
    let rel = world_p.xyz - u_frame.cam_pos.xyz;
    let dist = length(rel);

    var light: vec3<f32>;
    if (u_draw.params.y > 0.5) {
        light = inp.color.rgb * 1.45;
    } else {
        let m3 = mat3x3<f32>(
            u_draw.model[0].xyz,
            u_draw.model[1].xyz,
            u_draw.model[2].xyz,
        );
        let rn = m3 * inp.normal;
        let len_n = length(rn);
        let n = select(vec3<f32>(0.0, 0.0, 1.0), rn / max(len_n, 1e-6), len_n > 1e-6);
        light = inp.color.rgb * eval_lighting(n, rel, 4);
    }

    var out: HandheldOut;
    out.clip_pos = gl_to_rhi_clip(u_frame.view_proj * world_p);
    out.uv = inp.uv;
    out.light = light;
    out.alpha = inp.color.a;
    out.fog = clamp(
        (dist - u_frame.fog_params.x) / max(u_frame.fog_params.y - u_frame.fog_params.x, 1.0),
        0.0,
        1.0,
    );
    return out;
}

@fragment
fn fs_handheld_opaque(inp: HandheldOut) -> @location(0) vec4<f32> {
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let lit = tex.rgb * inp.light;
    return vec4<f32>(mix(lit, u_frame.fog_color.xyz, inp.fog), tex.a * inp.alpha);
}

@fragment
fn fs_handheld_alpha(inp: HandheldOut) -> @location(0) vec4<f32> {
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let alpha = tex.a * inp.alpha;
    if (u_draw.params.x > 0.0 && alpha < u_draw.params.x) {
        discard;
    }
    let lit = tex.rgb * inp.light;
    return vec4<f32>(mix(lit, u_frame.fog_color.xyz, inp.fog), alpha);
}
