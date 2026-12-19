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
    fog_params: vec4<f32>,
    shadow_params: vec4<f32>,
    light_rel_rad: array<vec4<f32>, 8>,
    light_col_int: array<vec4<f32>, 8>,
    light_falloff: array<vec4<f32>, 2>,
};

struct WorldDraw {
    model: mat4x4<f32>,
    params: vec4<f32>,
    emissive_spec: vec4<f32>,
    mat_params: vec4<f32>,
    efsh_fill: vec4<f32>,
    efsh_edge: vec4<f32>,
};

struct SkinBones {
    // Up to 96 bones stored as 3 row-major vec4 rows each (288 * 16 = 4,608 B).
    mats: array<vec4<f32>, 288>,
};

@group(0) @binding(0) var<uniform> u_frame: WorldFrame;
@group(0) @binding(1) var<uniform> u_draw: WorldDraw;
@group(0) @binding(2) var<uniform> u_bones: SkinBones;

@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;
@group(1) @binding(2) var u_norm_tex: texture_2d<f32>;
@group(1) @binding(3) var u_norm_smp: sampler;
@group(1) @binding(4) var u_glow_tex: texture_2d<f32>;
@group(1) @binding(5) var u_glow_smp: sampler;
@group(1) @binding(6) var u_shadow_tex: texture_2d<f32>;
@group(1) @binding(7) var u_shadow_smp: sampler;

struct SkinnedVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) bone_indices: vec4<u32>,
    @location(5) bone_weights: vec4<f32>,
};

struct SkinnedPosNrm {
    pos: vec3<f32>,
    normal: vec3<f32>,
};

fn apply_bone(idx: u32, pos4: vec4<f32>, nrm: vec3<f32>) -> SkinnedPosNrm {
    let b = min(idx, 95u) * 3u;
    let r0 = u_bones.mats[b];
    let r1 = u_bones.mats[b + 1u];
    let r2 = u_bones.mats[b + 2u];
    var out: SkinnedPosNrm;
    out.pos = vec3<f32>(dot(r0, pos4), dot(r1, pos4), dot(r2, pos4));
    out.normal = vec3<f32>(dot(r0.xyz, nrm), dot(r1.xyz, nrm), dot(r2.xyz, nrm));
    return out;
}

fn skin_vertex(pos: vec3<f32>, nrm: vec3<f32>, bi: vec4<u32>, bw: vec4<f32>) -> SkinnedPosNrm {
    let w_sum = bw.x + bw.y + bw.z + bw.w;
    if (w_sum <= 1e-4) {
        var passthrough: SkinnedPosNrm;
        passthrough.pos = pos;
        passthrough.normal = nrm;
        return passthrough;
    }
    let w = bw / w_sum;
    let p4 = vec4<f32>(pos, 1.0);
    var acc_p = vec3<f32>(0.0);
    var acc_n = vec3<f32>(0.0);
    if (w.x > 0.0) {
        let b0 = apply_bone(bi.x, p4, nrm);
        acc_p = acc_p + b0.pos * w.x;
        acc_n = acc_n + b0.normal * w.x;
    }
    if (w.y > 0.0) {
        let b1 = apply_bone(bi.y, p4, nrm);
        acc_p = acc_p + b1.pos * w.y;
        acc_n = acc_n + b1.normal * w.y;
    }
    if (w.z > 0.0) {
        let b2 = apply_bone(bi.z, p4, nrm);
        acc_p = acc_p + b2.pos * w.z;
        acc_n = acc_n + b2.normal * w.z;
    }
    if (w.w > 0.0) {
        let b3 = apply_bone(bi.w, p4, nrm);
        acc_p = acc_p + b3.pos * w.w;
        acc_n = acc_n + b3.normal * w.w;
    }
    let nlen = length(acc_n);
    var out: SkinnedPosNrm;
    out.pos = acc_p;
    out.normal = select(vec3<f32>(0.0, 0.0, 1.0), acc_n / max(nlen, 1e-6), nlen > 1e-6);
    return out;
}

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

fn sample_shadow_pcf(world_pos: vec3<f32>, rel_pos: vec3<f32>, geo_n: vec3<f32>, dist: f32) -> f32 {
    let mode = u_frame.shadow_params.x;
    if (mode < 0.5) {
        return 1.0;
    }
    let is_int_spot = mode >= 2.5;
    let l0_vec = u_frame.light_rel_rad[0].xyz - rel_pos;
    let l0_dist = length(l0_vec);
    let l_dir = select(u_frame.sun_dir.xyz, l0_vec / max(l0_dist, 1e-3), is_int_spot);
    let ndl_geo = max(dot(geo_n, l_dir), 0.0);
    let n_off = select(1.8 + 2.6 * (1.0 - ndl_geo), 0.85 + 1.45 * (1.0 - ndl_geo), is_int_spot);
    let recv_pos = world_pos + geo_n * n_off;
    let light_clip = u_frame.light_view_proj * vec4<f32>(recv_pos, 1.0);
    if (light_clip.w <= 0.5) {
        return 1.0;
    }
    let inv_w = 1.0 / light_clip.w;
    let ndc = light_clip.xyz * inv_w;
    let cur_z = ndc.z * 0.5 + 0.5;
    let flip_y = (mode > 1.5 && mode < 2.5) || mode > 3.5;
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
    let fade_ref = select(dist, l0_dist, is_int_spot);
    let dist_fade = smoothstep(u_frame.shadow_params.z * 0.74, u_frame.shadow_params.z, fade_ref);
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
    let max_uv = max(length(duvx), length(duvy));
    if (max_uv < 1e-6) {
        return n;
    }
    let sduvx = duvx / max_uv;
    let sduvy = duvy / max_uv;
    let det = sduvx.x * sduvy.y - sduvx.y * sduvy.x;
    if (abs(det) < 1e-4) {
        return n;
    }
    let inv_det = 1.0 / det;
    let t_raw = (dpx * sduvy.y - dpy * sduvx.y) * inv_det;
    let t_ortho = t_raw - n * dot(n, t_raw);
    let t_len = length(t_ortho);
    if (t_len < 1e-5) {
        return n;
    }
    let t_vec = t_ortho / t_len;
    let b_raw = (dpy * sduvx.x - dpx * sduvy.x) * inv_det;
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
    let back_fill = max(-dot(n, sun_dir), 0.0) * 0.09;
    let hemi = clamp(n.z * 0.55 + 0.48, 0.0, 1.0);
    let amb = mix(u_frame.ground_color.xyz * 0.88, u_frame.sky_color.xyz * 1.06, hemi) * u_frame.ambient_color.xyz;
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

struct DesktopOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) rel_pos: vec3<f32>,
    @location(4) dist: f32,
};

@vertex
fn vs_desktop_skinned(inp: SkinnedVertexIn) -> DesktopOut {
    let sk = skin_vertex(inp.pos, inp.normal, inp.bone_indices, inp.bone_weights);
    let world_p = u_draw.model * vec4<f32>(sk.pos, 1.0);
    let rel = world_p.xyz - u_frame.cam_pos.xyz;
    let m3 = mat3x3<f32>(
        u_draw.model[0].xyz,
        u_draw.model[1].xyz,
        u_draw.model[2].xyz,
    );
    var out: DesktopOut;
    out.clip_pos = gl_to_rhi_clip(u_frame.view_proj * world_p);
    out.normal = m3 * sk.normal;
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
    let shadow_vis = sample_shadow_pcf(world_pos, inp.rel_pos, geo_n, inp.dist);

    let vlen = length(inp.rel_pos);
    let view_dir = select(vec3<f32>(0.0, 1.0, 0.0), -inp.rel_pos / max(vlen, 1e-5), vlen > 1e-5);

    var n = geo_n;
    if (u_draw.mat_params.y > 0.5) {
        n = perturb_normal_cotangent(geo_n, dpx, dpy, duvx, duvy, norm_sample.xy);
    }

    let flag_bits = i32(u_draw.params.w + 0.5);
    let is_skin = (flag_bits & 1) != 0;
    let has_env_mask = (flag_bits & 2) != 0;
    let is_int_spot = u_frame.shadow_params.x >= 2.5;
    let sun_shadow = select(shadow_vis, mix(0.45, 1.0, shadow_vis), is_int_spot);

    var lit: vec3<f32>;
    if (u_draw.params.y > 0.5) {
        lit = tex.rgb * inp.color.rgb * 1.35;
    } else {
        let sun_dir = u_frame.sun_dir.xyz;
        let raw_ndl = dot(n, sun_dir);
        let ndl = max(raw_ndl, 0.0);
        let back_fill = max(-raw_ndl, 0.0) * 0.08;
        let hemi = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
        let amb = mix(u_frame.ground_color.xyz, u_frame.sky_color.xyz, hemi) * u_frame.ambient_color.xyz;

        var diff_sum: vec3<f32>;
        if (is_skin) {
            let wrap_ndl = max((raw_ndl + 0.28) / 1.28, 0.0);
            let scatter = pow(clamp(1.0 - abs(raw_ndl), 0.0, 1.0), 2.5) * smoothstep(-0.35, 0.25, raw_ndl);
            let sss = vec3<f32>(0.24, 0.075, 0.035) * (scatter * sun_shadow);
            diff_sum = amb + u_frame.sun_color.xyz * (vec3<f32>(wrap_ndl * sun_shadow + back_fill) + sss);
        } else {
            diff_sum = amb + u_frame.sun_color.xyz * (ndl * sun_shadow + back_fill);
        }

        let gloss_raw = clamp(u_draw.mat_params.x, 4.0, 128.0);
        let gloss = select(gloss_raw, min(gloss_raw, 14.0), is_skin);
        let spec_norm = (gloss + 8.0) / 25.13274;
        let spec_mask = select(0.32, norm_sample.a, u_draw.mat_params.y > 0.5);
        let spec_base = select(u_draw.emissive_spec.w, min(u_draw.emissive_spec.w, 0.36), is_skin);
        let spec_strength = spec_base * spec_mask;
        let f0 = select(
            mix(0.05, 0.28, clamp(u_draw.mat_params.w * 0.65, 0.0, 1.0)),
            0.028,
            is_skin,
        );

        var spec_sum = vec3<f32>(0.0);
        if (spec_strength > 0.005 && ndl > 0.0) {
            let h_sun = normalize(sun_dir + view_dir);
            let vdh = max(dot(view_dir, h_sun), 0.0);
            let fres = f0 + (1.0 - f0) * pow(max(1.0 - vdh, 1e-4), 5.0);
            let s_sun = pow(max(dot(n, h_sun), 1e-4), gloss)
                * spec_norm
                * 3.14159
                * fres
                * smoothstep(0.0, 0.16, ndl)
                * sun_shadow;
            spec_sum = spec_sum + u_frame.sun_color.xyz * (s_sun * spec_strength * 0.85);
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
                    let p_raw_ndl = dot(n, ldir);
                    let p_ndl = max(p_raw_ndl, 0.0);
                    let p_vis = select(1.0, shadow_vis, is_int_spot && i == 0);
                    if (is_skin) {
                        let p_wrap = max((p_raw_ndl + 0.28) / 1.28, 0.0);
                        let p_scat = pow(clamp(1.0 - abs(p_raw_ndl), 0.0, 1.0), 2.5) * smoothstep(-0.35, 0.25, p_raw_ndl);
                        diff_sum = diff_sum + lc.rgb * (lc.w * att * p_vis) * (vec3<f32>(p_wrap) + vec3<f32>(0.22, 0.07, 0.03) * p_scat);
                    } else {
                        let wrap_ndl = p_ndl * 0.84 + 0.16;
                        diff_sum = diff_sum + lc.rgb * (lc.w * att * p_vis * wrap_ndl);
                    }
                    if (i < 4 && spec_strength > 0.005 && p_ndl > 0.0) {
                        let h_l = normalize(ldir + view_dir);
                        let vdh_l = max(dot(view_dir, h_l), 0.0);
                        let fres_l = f0 + (1.0 - f0) * pow(max(1.0 - vdh_l, 1e-4), 5.0);
                        let s_l = pow(max(dot(n, h_l), 1e-4), gloss)
                            * spec_norm
                            * 3.14159
                            * fres_l
                            * smoothstep(0.0, 0.16, p_ndl)
                            * p_vis;
                        spec_sum = spec_sum + lc.rgb * (lc.w * att * s_l * spec_strength * 0.72);
                    }
                }
            }
        }

        let diff_comp = diff_sum / (vec3<f32>(1.0) + diff_sum * 0.06);
        lit = tex.rgb * inp.color.rgb * diff_comp + spec_sum;

        if (is_skin) {
            let ndv = clamp(dot(n, view_dir), 0.0, 1.0);
            let skin_rim = pow(max(1.0 - ndv, 1e-4), 3.2) * 0.13;
            let diff_luma = clamp(dot(diff_comp, vec3<f32>(0.299, 0.587, 0.114)), 0.12, 1.1);
            let rim_tint = u_frame.sky_color.xyz * 0.45 + vec3<f32>(0.55, 0.36, 0.25);
            lit = lit + rim_tint * tex.rgb * (skin_rim * diff_luma);
        }

        if (u_draw.mat_params.w > 0.01) {
            let r_dir = reflect(-view_dir, n);
            let r_hemi = clamp(r_dir.z * 0.5 + 0.5, 0.0, 1.0);
            let env_col = mix(u_frame.ground_color.xyz, u_frame.sky_color.xyz, r_hemi);
            let ndv = clamp(dot(n, view_dir), 0.0, 1.0);
            let fres = 0.04 + 0.96 * pow(max(1.0 - ndv, 1e-4), 5.0);
            let mask = select(max(spec_mask, 0.18), glow_sample.r, has_env_mask);
            let env_amt = u_draw.mat_params.w * (0.10 + 0.42 * fres) * mask;
            lit = lit + env_col * env_amt;
        }
    }

    let emis = u_draw.emissive_spec.rgb;
    if (u_draw.mat_params.z > 0.5) {
        let glow_tint = mix(vec3<f32>(1.0), tex.rgb, 0.72);
        let emis_eff = select(emis, vec3<f32>(1.0), max(emis.r, max(emis.g, emis.b)) < 0.01);
        lit = lit + glow_sample.rgb * glow_tint * emis_eff * 1.95;
    } else if (max(emis.r, max(emis.g, emis.b)) > 0.01) {
        lit = lit + tex.rgb * emis * 1.45;
    }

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
fn fs_desktop_skinned_opaque(inp: DesktopOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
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
fn fs_desktop_skinned_alpha(inp: DesktopOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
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
// Handheld GPU-skinned path (Mali-G31): STRICTLY ZERO `discard` in opaque!
// ---------------------------------------------------------------------------
struct HandheldOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) light: vec3<f32>,
    @location(2) alpha: f32,
    @location(3) fog: f32,
};

@vertex
fn vs_handheld_skinned(inp: SkinnedVertexIn) -> HandheldOut {
    let sk = skin_vertex(inp.pos, inp.normal, inp.bone_indices, inp.bone_weights);
    let world_p = u_draw.model * vec4<f32>(sk.pos, 1.0);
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
        let rn = m3 * sk.normal;
        let len_n = length(rn);
        let n = select(vec3<f32>(0.0, 0.0, 1.0), rn / max(len_n, 1e-6), len_n > 1e-6);
        light = inp.color.rgb * eval_lighting_handheld(n, rel);
    }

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
fn fs_handheld_skinned_opaque(inp: HandheldOut) -> @location(0) vec4<f32> {
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let lit = tex.rgb * inp.light;
    return vec4<f32>(mix(lit, u_frame.fog_color.xyz, inp.fog), tex.a * inp.alpha);
}

@fragment
fn fs_handheld_skinned_alpha(inp: HandheldOut) -> @location(0) vec4<f32> {
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let alpha = tex.a * inp.alpha;
    if (u_draw.params.x > 0.0 && alpha < u_draw.params.x) {
        discard;
    }
    let lit = tex.rgb * inp.light;
    return vec4<f32>(mix(lit, u_frame.fog_color.xyz, inp.fog), alpha);
}
