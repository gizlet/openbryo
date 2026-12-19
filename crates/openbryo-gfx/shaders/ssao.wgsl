struct SsaoUniforms {
    // (proj_scale_x, proj_scale_y, origin_top_left, max_depth = 2400.0)
    proj_flags: vec4<f32>,
    // (inv_w, inv_h, radius_world = 26.0, strength = 1.25)
    params: vec4<f32>,
    // (dir_x, dir_y, depth_reject = 18.0, fade_start = 1400.0)
    blur_fade: vec4<f32>,
    // (fade_end = 2200.0, bias = 1.2, 0.0, 0.0)
    extra: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_ssao: SsaoUniforms;
@group(1) @binding(0) var u_depth_norm: texture_2d<f32>;
@group(1) @binding(1) var u_dn_smp: sampler;
@group(1) @binding(2) var u_ao_tex: texture_2d<f32>;
@group(1) @binding(3) var u_ao_smp: sampler;

struct SsaoOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> SsaoOut {
    let pos = vec2<f32>(
        select(-1.0, 3.0, vid == 1u),
        select(-1.0, 3.0, vid == 2u),
    );
    let v = select(pos.y * 0.5 + 0.5, 0.5 - pos.y * 0.5, u_ssao.proj_flags.z > 0.5);
    var out: SsaoOut;
    out.uv = vec2<f32>(pos.x * 0.5 + 0.5, v);
    out.clip_pos = vec4<f32>(pos, 0.0, 1.0);
    return out;
}

fn unpack_depth16(rg: vec2<f32>) -> f32 {
    let hi = floor(rg.x * 255.0 + 0.5);
    let lo = floor(rg.y * 255.0 + 0.5);
    return (hi * 256.0 + lo) / 65535.0;
}

fn decode_oct_normal(enc: vec2<f32>) -> vec3<f32> {
    let f = enc * 2.0 - vec2<f32>(1.0);
    var n = vec3<f32>(f.x, f.y, 1.0 - abs(f.x) - abs(f.y));
    if (n.z < 0.0) {
        let sx = select(-1.0, 1.0, n.x >= 0.0);
        let sy = select(-1.0, 1.0, n.y >= 0.0);
        n = vec3<f32>((1.0 - abs(n.y)) * sx, (1.0 - abs(n.x)) * sy, n.z);
    }
    let len = length(n);
    return select(vec3<f32>(0.0, 0.0, 1.0), n / max(len, 1e-5), len > 1e-5);
}

@fragment
fn fs_ssao(inp: SsaoOut) -> @location(0) vec4<f32> {
    let dn = textureSampleLevel(u_depth_norm, u_dn_smp, inp.uv, 0.0);
    let d = unpack_depth16(dn.rg);
    // Sentinel bypass: sky (`d >= 0.995`) and 1st-person viewmodel (`d <= 0.0005`) get AO = 1.0.
    if (d >= 0.995 || d <= 0.0005) {
        return vec4<f32>(1.0);
    }

    let max_d = u_ssao.proj_flags.w;
    let eye_z = d * max_d;
    let dist_fade = 1.0 - smoothstep(u_ssao.blur_fade.w, u_ssao.extra.x, eye_z);
    if (dist_fade <= 0.005) {
        return vec4<f32>(1.0);
    }

    let proj_x = u_ssao.proj_flags.x;
    let proj_y = u_ssao.proj_flags.y;
    let otl = u_ssao.proj_flags.z;
    let ndc_x = inp.uv.x * 2.0 - 1.0;
    let ndc_y = select(inp.uv.y * 2.0 - 1.0, 1.0 - inp.uv.y * 2.0, otl > 0.5);
    let origin = vec3<f32>(ndc_x * proj_x * eye_z, ndc_y * proj_y * eye_z, -eye_z);
    let vn = decode_oct_normal(dn.ba);

    // 4x4 interleaved gradient noise (IGN) per half-res pixel rotates the 12-tap hemisphere spiral.
    let px = floor(inp.clip_pos.xy);
    let ign = fract(52.9829189 * fract(dot(px, vec2<f32>(0.06711056, 0.00583715))));
    let rot_ang = ign * 6.2831853;

    let up_ref = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(vn.y) > 0.92);
    let t_base = normalize(cross(up_ref, vn));
    let b_base = cross(vn, t_base);

    let radius = u_ssao.params.z;
    let bias = u_ssao.extra.y + eye_z * 0.0025;
    var occ = 0.0;

    for (var i: i32 = 0; i < 12; i = i + 1) {
        let fi = f32(i);
        let frac = (fi + 0.5) / 12.0;
        let r_scale = mix(0.20, 1.0, frac * frac);
        let phi = fi * 2.39996323 + rot_ang;
        let cos_theta = mix(0.18, 0.92, fract(fi * 0.6180339 + ign));
        let sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));

        let dir_v = (t_base * cos(phi) + b_base * sin(phi)) * sin_theta + vn * cos_theta;
        let sample_p = origin + dir_v * (radius * r_scale);
        let sample_ez = -sample_p.z;
        if (sample_ez <= 1.0) {
            continue;
        }
        let s_ndc_x = sample_p.x / (sample_ez * proj_x);
        let s_ndc_y = sample_p.y / (sample_ez * proj_y);
        let s_uv = vec2<f32>(
            s_ndc_x * 0.5 + 0.5,
            select(s_ndc_y * 0.5 + 0.5, 0.5 - s_ndc_y * 0.5, otl > 0.5),
        );
        if (s_uv.x < 0.0 || s_uv.x > 1.0 || s_uv.y < 0.0 || s_uv.y > 1.0) {
            continue;
        }
        let s_dn = textureSampleLevel(u_depth_norm, u_dn_smp, s_uv, 0.0);
        let s_d = unpack_depth16(s_dn.rg);
        if (s_d <= 0.0005 || s_d >= 0.995) {
            continue;
        }
        let scene_ez = s_d * max_d;
        let delta = sample_ez - scene_ez;
        let range_w = smoothstep(radius * 2.2, radius * 0.45, abs(eye_z - scene_ez));
        let hit = smoothstep(bias, bias + radius * 0.35, delta);
        occ = occ + hit * range_w;
    }

    let ao_raw = 1.0 - clamp((occ / 12.0) * u_ssao.params.w, 0.0, 0.76);
    let ao = mix(1.0, ao_raw, dist_fade);
    return vec4<f32>(ao, ao, ao, 1.0);
}

@fragment
fn fs_blur(inp: SsaoOut) -> @location(0) vec4<f32> {
    let center_dn = textureSampleLevel(u_depth_norm, u_dn_smp, inp.uv, 0.0);
    let c_d = unpack_depth16(center_dn.rg);
    if (c_d >= 0.995 || c_d <= 0.0005) {
        return vec4<f32>(1.0);
    }

    let max_d = u_ssao.proj_flags.w;
    let c_ez = c_d * max_d;
    let reject = max(u_ssao.blur_fade.z, 1.0);
    let step_uv = u_ssao.blur_fade.xy * u_ssao.params.xy;

    let weights = array<f32, 5>(0.12, 0.22, 0.32, 0.22, 0.12);
    var acc = 0.0;
    var w_sum = 0.0;
    for (var i: i32 = 0; i < 5; i = i + 1) {
        let off = f32(i - 2);
        let suv = clamp(inp.uv + step_uv * off, vec2<f32>(0.0), vec2<f32>(1.0));
        let t_dn = textureSampleLevel(u_depth_norm, u_dn_smp, suv, 0.0);
        let t_d = unpack_depth16(t_dn.rg);
        if (t_d > 0.0005 && t_d < 0.995) {
            let dz = abs(t_d * max_d - c_ez);
            let dw = smoothstep(reject, reject * 0.18, dz);
            let w = weights[i] * dw;
            let t_ao = textureSampleLevel(u_ao_tex, u_ao_smp, suv, 0.0).r;
            acc = acc + t_ao * w;
            w_sum = w_sum + w;
        }
    }
    let out_ao = select(1.0, acc / max(w_sum, 1e-4), w_sum > 1e-4);
    return vec4<f32>(out_ao, out_ao, out_ao, 1.0);
}
