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
    // (shadow_mode: 0=off 1=GL 2=VK_flipY, shadow_bias, shadow_fade_dist, inv_shadow_res)
    shadow_params: vec4<f32>,
    light_rel_rad: array<vec4<f32>, 8>,
    light_col_int: array<vec4<f32>, 8>,
    light_falloff: array<vec4<f32>, 2>,
};

struct WorldDraw {
    model: mat4x4<f32>,
    // (alpha_ref, unlit, efsh_edge_falloff, 0.0)
    params: vec4<f32>,
    // (emissive_r, emissive_g, emissive_b, spec_strength)
    emissive_spec: vec4<f32>,
    // (glossiness, has_normal_map, has_glow_map, env_scale)
    mat_params: vec4<f32>,
    // (r, g, b, alpha)
    efsh_fill: vec4<f32>,
    // (r, g, b, alpha)
    efsh_edge: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_frame: WorldFrame;
@group(0) @binding(1) var<uniform> u_draw: WorldDraw;

@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;
@group(1) @binding(2) var u_norm_tex: texture_2d<f32>;
@group(1) @binding(3) var u_norm_smp: sampler;
@group(1) @binding(4) var u_glow_tex: texture_2d<f32>;
@group(1) @binding(5) var u_glow_smp: sampler;
@group(1) @binding(6) var u_shadow_tex: texture_2d<f32>;
@group(1) @binding(7) var u_shadow_smp: sampler;

struct VertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

fn gl_to_rhi_clip(clip_in: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(clip_in.x, clip_in.y, clip_in.z * 0.5 + clip_in.w * 0.5, clip_in.w);
}

fn get_light_falloff(idx: i32) -> f32 {
    let v = select(u_frame.light_falloff[0], u_frame.light_falloff[1], idx >= 4);
    let m = idx & 3;
    if (m == 0) {
        return v.x;
    } else if (m == 1) {
        return v.y;
    } else if (m == 2) {
        return v.z;
    }
    return v.w;
}

fn unpack_depth24(c: vec4<f32>) -> f32 {
    let r = floor(c.r * 255.0 + 0.5);
    let g = floor(c.g * 255.0 + 0.5);
    let b = floor(c.b * 255.0 + 0.5);
    return (r * 65536.0 + g * 256.0 + b) / 16777215.0;
}

fn sample_shadow_pcf(world_pos: vec3<f32>, geo_n: vec3<f32>, dist: f32) -> f32 {
    if (u_frame.shadow_params.x < 0.5) {
        return 1.0;
    }
    let ndl_geo = max(dot(geo_n, u_frame.sun_dir.xyz), 0.0);
    // Normal-offset receiver bias prevents shadow acne on curved/sloped surfaces without Peter Panning.
    let recv_pos = world_pos + geo_n * (1.8 + 2.6 * (1.0 - ndl_geo));
    let light_clip = u_frame.light_view_proj * vec4<f32>(recv_pos, 1.0);
    let inv_w = 1.0 / max(abs(light_clip.w), 1e-5);
    let ndc = light_clip.xyz * inv_w;
    let cur_z = ndc.z * 0.5 + 0.5;
    let flip_y = u_frame.shadow_params.x > 1.5;
    let uv = vec2<f32>(
        ndc.x * 0.5 + 0.5,
        select(ndc.y * 0.5 + 0.5, 0.5 - ndc.y * 0.5, flip_y),
    );

    let texel = u_frame.shadow_params.w;
    let res = 1.0 / max(texel, 1e-6);
    let tpos = uv * res - vec2<f32>(0.5);
    let base = floor(tpos);
    let f = tpos - base;
    let bias = u_frame.shadow_params.y * (1.0 + 1.8 * (1.0 - ndl_geo));
    let ref_z = cur_z - bias;

    // C1-continuous 3x3 bilinear tent PCF (9 taps, weight sum = 4.0) for smooth soft penumbra.
    let wx = array<f32, 3>(1.0 - f.x, 1.0, f.x);
    let wy = array<f32, 3>(1.0 - f.y, 1.0, f.y);
    var vis = 0.0;
    for (var dy: i32 = 0; dy < 3; dy = dy + 1) {
        for (var dx: i32 = 0; dx < 3; dx = dx + 1) {
            let suv = clamp(
                (base + vec2<f32>(f32(dx) - 0.5, f32(dy) - 0.5)) * texel,
                vec2<f32>(0.0),
                vec2<f32>(1.0),
            );
            let sd = unpack_depth24(textureSampleLevel(u_shadow_tex, u_shadow_smp, suv, 0.0));
            let lit_tap = select(0.0, 1.0, ref_z <= sd);
            vis = vis + lit_tap * (wx[dx] * wy[dy] * 0.25);
        }
    }

    let edge = max(abs(ndc.x), abs(ndc.y));
    let edge_fade = smoothstep(0.84, 0.98, edge);
    let dist_fade = smoothstep(u_frame.shadow_params.z * 0.74, u_frame.shadow_params.z, dist);
    let out_z = select(0.0, 1.0, cur_z <= 0.001 || cur_z >= 0.999);
    let fade = clamp(max(max(edge_fade, dist_fade), out_z), 0.0, 1.0);
    return mix(vis, 1.0, fade);
}

fn perturb_normal_cotangent(
    n: vec3<f32>,
    dpx: vec3<f32>,
    dpy: vec3<f32>,
    duvx: vec2<f32>,
    duvy: vec2<f32>,
    norm_xy: vec2<f32>,
) -> vec3<f32> {
    let det = duvx.x * duvy.y - duvx.y * duvy.x;
    if (abs(det) < 1e-6) {
        return n;
    }
    let inv_det = 1.0 / det;
    let t_raw = (dpx * duvy.y - dpy * duvx.y) * inv_det;
    let t_ortho = t_raw - n * dot(n, t_raw);
    let t_len = length(t_ortho);
    if (t_len < 1e-5) {
        return n;
    }
    let t_vec = t_ortho / t_len;
    let b_raw = (dpy * duvx.x - dpx * duvy.x) * inv_det;
    let handed = select(-1.0, 1.0, dot(cross(n, t_vec), b_raw) >= 0.0);
    let b_vec = cross(n, t_vec) * handed;

    let ts_xy = norm_xy * 2.0 - vec2<f32>(1.0);
    let ts_z = sqrt(max(1.0 - dot(ts_xy, ts_xy), 0.04));
    let perturbed = t_vec * ts_xy.x + b_vec * ts_xy.y + n * ts_z;
    let plen = length(perturbed);
    return select(n, perturbed / max(plen, 1e-5), plen > 1e-5);
}

fn eval_lighting_handheld(n: vec3<f32>, rel: vec3<f32>) -> vec3<f32> {
    let sun_dir = u_frame.sun_dir.xyz;
    let ndl = max(dot(n, sun_dir), 0.0);
    let back_fill = max(-dot(n, sun_dir), 0.0) * 0.14;
    let hemi = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
    let amb = mix(u_frame.ground_color.xyz, u_frame.sky_color.xyz, hemi) * u_frame.ambient_color.xyz;
    var light_sum = amb + u_frame.sun_color.xyz * (ndl + back_fill);

    let nlights = min(i32(u_frame.fog_params.z + 0.5), 4);
    for (var i: i32 = 0; i < 4; i = i + 1) {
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
// Desktop path: normal mapping, Blinn-Phong specular, sky env reflection,
// glow/emissive maps, 4-tap PCF sun shadows, 8 dynamic point lights, EFSH.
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

fn shade_desktop(
    inp: DesktopOut,
    front_facing: bool,
    tex: vec4<f32>,
    norm_sample: vec4<f32>,
    glow_sample: vec4<f32>,
    dpx: vec3<f32>,
    dpy: vec3<f32>,
    duvx: vec2<f32>,
    duvy: vec2<f32>,
) -> vec4<f32> {
    let alpha = tex.a * inp.color.a;
    let len_n = length(inp.normal);
    var geo_n = select(vec3<f32>(0.0, 0.0, 1.0), inp.normal / max(len_n, 1e-6), len_n > 1e-6);
    if (!front_facing) {
        geo_n = -geo_n;
    }
    let world_pos = u_frame.cam_pos.xyz + inp.rel_pos;
    let shadow_vis = sample_shadow_pcf(world_pos, geo_n, inp.dist);

    let vlen = length(inp.rel_pos);
    let view_dir = select(vec3<f32>(0.0, 1.0, 0.0), -inp.rel_pos / max(vlen, 1e-5), vlen > 1e-5);

    var n = geo_n;
    if (u_draw.mat_params.y > 0.5) {
        n = perturb_normal_cotangent(geo_n, dpx, dpy, duvx, duvy, norm_sample.xy);
    }

    var lit: vec3<f32>;
    if (u_draw.params.y > 0.5) {
        lit = tex.rgb * inp.color.rgb * 1.35;
    } else {
        let sun_dir = u_frame.sun_dir.xyz;
        let ndl = max(dot(n, sun_dir), 0.0);
        let back_fill = max(-dot(n, sun_dir), 0.0) * 0.14;
        let hemi = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
        let amb = mix(u_frame.ground_color.xyz, u_frame.sky_color.xyz, hemi) * u_frame.ambient_color.xyz;
        var diff_sum = amb + u_frame.sun_color.xyz * (ndl * shadow_vis + back_fill);

        let gloss = max(u_draw.mat_params.x, 4.0);
        let spec_mask = select(0.32, norm_sample.a, u_draw.mat_params.y > 0.5);
        let spec_strength = u_draw.emissive_spec.w * spec_mask;

        var spec_sum = vec3<f32>(0.0);
        if (spec_strength > 0.005 && ndl > 0.0) {
            let h_sun = normalize(sun_dir + view_dir);
            let s_sun = pow(max(dot(n, h_sun), 1e-4), gloss) * shadow_vis;
            spec_sum = spec_sum + u_frame.sun_color.xyz * (s_sun * spec_strength * 0.72);
        }

        let nlights = min(i32(u_frame.fog_params.z + 0.5), 8);
        for (var i: i32 = 0; i < 8; i = i + 1) {
            if (i < nlights) {
                let lr = u_frame.light_rel_rad[i];
                let lc = u_frame.light_col_int[i];
                let lvec = lr.xyz - inp.rel_pos;
                let dist = length(lvec);
                let rad = max(lr.w, 1.0);
                if (dist < rad) {
                    let att_lin = max(1.0 - dist / rad, 1e-4);
                    let fall = clamp(get_light_falloff(i), 0.25, 4.0);
                    let att = pow(att_lin, 1.0 + fall);
                    let ldir = lvec / max(dist, 0.001);
                    let p_ndl = max(dot(n, ldir), 0.0);
                    let wrap_ndl = p_ndl * 0.78 + 0.22;
                    diff_sum = diff_sum + lc.rgb * (lc.w * att * wrap_ndl);
                    if (i < 4 && spec_strength > 0.005 && p_ndl > 0.0) {
                        let h_l = normalize(ldir + view_dir);
                        let s_l = pow(max(dot(n, h_l), 1e-4), gloss);
                        spec_sum = spec_sum + lc.rgb * (lc.w * att * s_l * spec_strength * 0.55);
                    }
                }
            }
        }

        let diff_comp = diff_sum / (vec3<f32>(1.0) + diff_sum * 0.24);
        lit = tex.rgb * inp.color.rgb * diff_comp + spec_sum;

        // Subtle analytical sky-hemisphere environment reflection on metallic/glossy surfaces.
        if (u_draw.mat_params.w > 0.01) {
            let r_dir = reflect(-view_dir, n);
            let r_hemi = clamp(r_dir.z * 0.5 + 0.5, 0.0, 1.0);
            let env_col = mix(u_frame.ground_color.xyz, u_frame.sky_color.xyz, r_hemi);
            let fres = pow(max(1.0 - max(dot(n, view_dir), 0.0), 1e-4), 3.0);
            let env_amt = u_draw.mat_params.w * (0.08 + 0.28 * fres) * max(spec_mask, 0.18);
            lit = lit + env_col * env_amt;
        }
    }

    // Emissive / glow map contribution (Strip neon signs, glowing consoles, lamps).
    let emis = u_draw.emissive_spec.rgb;
    if (u_draw.mat_params.z > 0.5) {
        let glow_tint = mix(vec3<f32>(1.0), tex.rgb, 0.72);
        let emis_eff = select(emis, vec3<f32>(1.0), max(emis.r, max(emis.g, emis.b)) < 0.01);
        lit = lit + glow_sample.rgb * glow_tint * emis_eff * 1.95;
    } else if (max(emis.r, max(emis.g, emis.b)) > 0.01) {
        lit = lit + tex.rgb * emis * 1.45;
    }

    // EFSH membrane fill & rim-edge glow overlay.
    if (u_draw.efsh_fill.a > 0.005 || u_draw.efsh_edge.a > 0.005) {
        let ndv = clamp(dot(n, view_dir), 0.0, 1.0);
        let falloff = max(u_draw.params.z, 0.15);
        let rim = pow(max(1.0 - ndv, 1e-4), falloff);
        lit = mix(lit, u_draw.efsh_fill.rgb, clamp(u_draw.efsh_fill.a * 0.60, 0.0, 0.85));
        lit = lit + u_draw.efsh_edge.rgb * (rim * u_draw.efsh_edge.a * 1.45);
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
    let dpx = dpdx(inp.rel_pos);
    let dpy = dpdy(inp.rel_pos);
    let duvx = dpdx(inp.uv);
    let duvy = dpdy(inp.uv);
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let norm_sample = textureSample(u_norm_tex, u_norm_smp, inp.uv);
    let glow_sample = textureSample(u_glow_tex, u_glow_smp, inp.uv);
    return shade_desktop(inp, front_facing, tex, norm_sample, glow_sample, dpx, dpy, duvx, duvy);
}

@fragment
fn fs_desktop_alpha(inp: DesktopOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let dpx = dpdx(inp.rel_pos);
    let dpy = dpdy(inp.rel_pos);
    let duvx = dpdx(inp.uv);
    let duvy = dpdy(inp.uv);
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let norm_sample = textureSample(u_norm_tex, u_norm_smp, inp.uv);
    let glow_sample = textureSample(u_glow_tex, u_glow_smp, inp.uv);
    let alpha = tex.a * inp.color.a;
    if (u_draw.params.x > 0.0 && alpha < u_draw.params.x) {
        discard;
    }
    return shade_desktop(inp, front_facing, tex, norm_sample, glow_sample, dpx, dpy, duvx, duvy);
}

// ---------------------------------------------------------------------------
// Handheld path (Mali-G31): per-vertex sun + hemisphere + 4 point lights + fog
// + vertex emissive/EFSH boost, with ZERO `discard` and 1 texture sample in
// the opaque fragment entry to preserve hardware Early-Z.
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
        light = inp.color.rgb * eval_lighting_handheld(n, rel);
    }

    // Zero-extra-sample emissive & EFSH visibility boost on Mali-G31 vertex stage.
    let emis = u_draw.emissive_spec.rgb;
    if (max(emis.r, max(emis.g, emis.b)) > 0.01) {
        light = light + emis * 1.15;
    }
    if (u_draw.efsh_fill.a > 0.005 || u_draw.efsh_edge.a > 0.005) {
        let ef_tint = u_draw.efsh_fill.rgb * (u_draw.efsh_fill.a * 0.75)
            + u_draw.efsh_edge.rgb * (u_draw.efsh_edge.a * 0.65);
        light = light + ef_tint;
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
