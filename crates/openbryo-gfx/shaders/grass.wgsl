struct WorldFrame {
    view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    cam_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    ambient_color: vec4<f32>,
    sky_color: vec4<f32>,
    ground_color: vec4<f32>,
    fog_color: vec4<f32>,
    // (fog_near, fog_far, num_lights, 0.0)
    fog_params: vec4<f32>,
    shadow_params: vec4<f32>,
    light_rel_rad: array<vec4<f32>, 8>,
    light_col_int: array<vec4<f32>, 8>,
    light_falloff: array<vec4<f32>, 2>,
};

struct GrassDraw {
    // (time_sec, wave_freq, fade_start, fade_end)
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_frame: WorldFrame;
@group(0) @binding(1) var<uniform> u_grass: GrassDraw;

@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct GrassIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    // Per-instance attributes (slot 1, 20 B/instance)
    @location(4) inst_pos_scale: vec4<f32>,
    @location(5) inst_yaw_tint_phase: vec4<f32>,
};

struct GrassOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color_lit: vec3<f32>,
    @location(2) fade_alpha: f32,
    @location(3) fog: f32,
};

fn gl_to_rhi_clip(clip_in: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(clip_in.x, clip_in.y, clip_in.z * 0.5 + clip_in.w * 0.5, clip_in.w);
}

fn eval_grass_vertex(inp: GrassIn, include_point_lights: bool) -> GrassOut {
    let yaw = inp.inst_yaw_tint_phase.x * 6.2831853;
    let phase = inp.inst_yaw_tint_phase.w * 6.2831853;
    let cy = cos(yaw);
    let sy = sin(yaw);
    let sc = inp.inst_pos_scale.w;

    // Rotate local grass tuft around +Z and apply uniform height scale
    let rx = (inp.pos.x * cy - inp.pos.y * sy) * sc;
    let ry = (inp.pos.x * sy + inp.pos.y * cy) * sc;
    let rz = inp.pos.z * sc;

    // Height-weighted wind sway (roots pinned at local z <= 0, tips sway smoothly)
    let sway_h = clamp(rz / 28.0, 0.0, 1.6);
    let wave = sin(
        u_grass.params.x * u_grass.params.y
            + phase
            + inp.inst_pos_scale.x * 0.02
            + inp.inst_pos_scale.y * 0.013,
    );
    let gust = sin(u_grass.params.x * (u_grass.params.y * 0.43) + inp.inst_pos_scale.x * 0.006);
    let wind_amt = (wave * 3.4 + gust * 1.4) * sway_h * sway_h;

    let world_p = vec3<f32>(
        inp.inst_pos_scale.x + rx + wind_amt,
        inp.inst_pos_scale.y + ry + wind_amt * 0.55,
        inp.inst_pos_scale.z + rz,
    );
    let rel = world_p - u_frame.cam_pos.xyz;
    let dist = length(rel);

    // Terrain vertex tint + subtle vertical root-to-tip ambient occlusion
    let tr = 0.5 + inp.inst_yaw_tint_phase.y * 0.75;
    let tg = 0.5 + inp.inst_yaw_tint_phase.z * 0.75;
    let tb = mix(tg, tr, 0.35) * 0.90;
    let ao = mix(0.68, 1.08, clamp(rz / 24.0, 0.0, 1.0));
    let tint = vec3<f32>(tr, tg, tb) * inp.color.rgb * ao;

    // Soft upward-biased grass normal for natural Mojave daylight shading + back-translucency
    let rn = normalize(vec3<f32>(
        inp.normal.x * cy - inp.normal.y * sy,
        inp.normal.x * sy + inp.normal.y * cy,
        max(inp.normal.z, 0.35),
    ));
    let sun_dir = u_frame.sun_dir.xyz;
    let ndl = max(dot(rn, sun_dir), 0.0) * 0.78 + 0.22;
    let hemi = clamp(rn.z * 0.5 + 0.5, 0.0, 1.0);
    let amb = mix(u_frame.ground_color.xyz, u_frame.sky_color.xyz, hemi) * u_frame.ambient_color.xyz;
    var light_sum = amb + u_frame.sun_color.xyz * ndl;

    if (include_point_lights) {
        let nlights = min(i32(u_frame.fog_params.z + 0.5), 4);
        for (var i: i32 = 0; i < 4; i = i + 1) {
            if (i < nlights) {
                let lr = u_frame.light_rel_rad[i];
                let lc = u_frame.light_col_int[i];
                let lvec = lr.xyz - rel;
                let ld = length(lvec);
                let rad = max(lr.w, 1.0);
                if (ld < rad) {
                    let att = (1.0 - ld / rad);
                    light_sum = light_sum + lc.rgb * (lc.w * att * att * 0.85);
                }
            }
        }
    }

    let lit = light_sum / (vec3<f32>(1.0) + light_sum * 0.20);
    let fade_start = u_grass.params.z;
    let fade_end = max(u_grass.params.w, fade_start + 1.0);
    let dist_fade = 1.0 - clamp((dist - fade_start) / (fade_end - fade_start), 0.0, 1.0);

    let fog_span = max(u_frame.fog_params.y - u_frame.fog_params.x, 1.0);
    let fog = clamp((dist - u_frame.fog_params.x) / fog_span, 0.0, 1.0);

    var out: GrassOut;
    out.clip_pos = gl_to_rhi_clip(u_frame.view_proj * vec4<f32>(world_p, 1.0));
    out.uv = inp.uv;
    out.color_lit = tint * lit;
    out.fade_alpha = dist_fade;
    out.fog = fog * fog;
    return out;
}

@vertex
fn vs_grass_desktop(inp: GrassIn) -> GrassOut {
    return eval_grass_vertex(inp, true);
}

@vertex
fn vs_grass_handheld(inp: GrassIn) -> GrassOut {
    return eval_grass_vertex(inp, false);
}

@fragment
fn fs_grass(inp: GrassOut) -> @location(0) vec4<f32> {
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let alpha = tex.a * inp.fade_alpha;
    if (alpha < 0.35) {
        discard;
    }
    let col = mix(tex.rgb * inp.color_lit, u_frame.fog_color.xyz, inp.fog);
    return vec4<f32>(col, 1.0);
}
