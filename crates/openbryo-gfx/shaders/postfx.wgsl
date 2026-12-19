struct PostFxUniforms {
    // (origin_top_left, bloom_strength, blur_strength, vignette_strength)
    flags: vec4<f32>,
    // (saturation, brightness, contrast, tint_amount)
    imgs_grade: vec4<f32>,
    // (tint_r, tint_g, tint_b, splatter_alpha)
    imgs_tint: vec4<f32>,
    // (fade_r, fade_g, fade_b, fade_a)
    imad_fade: vec4<f32>,
    // (tint_r, tint_g, tint_b, tint_a)
    imad_tint: vec4<f32>,
    // (inv_w, inv_h, 0.0, 0.0)
    texel: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_post: PostFxUniforms;
@group(1) @binding(0) var u_scene: texture_2d<f32>;
@group(1) @binding(1) var u_scene_smp: sampler;
@group(1) @binding(2) var u_bloom: texture_2d<f32>;
@group(1) @binding(3) var u_bloom_smp: sampler;
@group(1) @binding(4) var u_ssao: texture_2d<f32>;
@group(1) @binding(5) var u_ssao_smp: sampler;

struct PostOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> PostOut {
    let pos = vec2<f32>(
        select(-1.0, 3.0, vid == 1u),
        select(-1.0, 3.0, vid == 2u),
    );
    let v = select(pos.y * 0.5 + 0.5, 0.5 - pos.y * 0.5, u_post.flags.x > 0.5);
    var out: PostOut;
    out.uv = vec2<f32>(pos.x * 0.5 + 0.5, v);
    out.clip_pos = vec4<f32>(pos, 0.0, 1.0);
    return out;
}

fn fxaa_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

fn aces_curve(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.085;
    let c = 2.43;
    let d = 0.59;
    let e = 0.10;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(inp: PostOut) -> @location(0) vec4<f32> {
    let texel = u_post.texel.xy;
    var scene_col = textureSampleLevel(u_scene, u_scene_smp, inp.uv, 0.0).rgb;

    // Authentic IMAD radial/box blur when blur_strength > 0.01 (concussion / clinic wake-up).
    let blur_amt = u_post.flags.z;
    if (blur_amt > 0.01) {
        let rad = texel * (blur_amt * 5.5);
        let to_center = (inp.uv - vec2<f32>(0.5)) * (blur_amt * 0.025);
        var acc = scene_col * 0.28;
        acc = acc + textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>( rad.x,  0.0) - to_center, 0.0).rgb * 0.12;
        acc = acc + textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>(-rad.x,  0.0) - to_center, 0.0).rgb * 0.12;
        acc = acc + textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>( 0.0,  rad.y) - to_center, 0.0).rgb * 0.12;
        acc = acc + textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>( 0.0, -rad.y) - to_center, 0.0).rgb * 0.12;
        acc = acc + textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>( rad.x,  rad.y) * 0.7, 0.0).rgb * 0.06;
        acc = acc + textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>(-rad.x,  rad.y) * 0.7, 0.0).rgb * 0.06;
        acc = acc + textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>( rad.x, -rad.y) * 0.7, 0.0).rgb * 0.06;
        acc = acc + textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>(-rad.x, -rad.y) * 0.7, 0.0).rgb * 0.06;
        scene_col = acc;
    } else {
        // FXAA 3.11 + zero-extra-tap RCAS-lite micro-contrast sharpening before bloom & native HUD.
        let col_n = textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>(0.0, -texel.y), 0.0).rgb;
        let col_s = textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>(0.0,  texel.y), 0.0).rgb;
        let col_e = textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>( texel.x, 0.0), 0.0).rgb;
        let col_w = textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>(-texel.x, 0.0), 0.0).rgb;

        let luma_m = fxaa_luma(scene_col);
        let luma_n = fxaa_luma(col_n);
        let luma_s = fxaa_luma(col_s);
        let luma_e = fxaa_luma(col_e);
        let luma_w = fxaa_luma(col_w);

        let luma_min = min(luma_m, min(min(luma_n, luma_s), min(luma_e, luma_w)));
        let luma_max = max(luma_m, max(max(luma_n, luma_s), max(luma_e, luma_w)));
        let luma_range = luma_max - luma_min;

        if (luma_range >= max(0.0312, luma_max * 0.125)) {
            let luma_nw = fxaa_luma(textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>(-texel.x, -texel.y), 0.0).rgb);
            let luma_ne = fxaa_luma(textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>( texel.x, -texel.y), 0.0).rgb);
            let luma_sw = fxaa_luma(textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>(-texel.x,  texel.y), 0.0).rgb);
            let luma_se = fxaa_luma(textureSampleLevel(u_scene, u_scene_smp, inp.uv + vec2<f32>( texel.x,  texel.y), 0.0).rgb);

            let luma_ns = luma_n + luma_s;
            let luma_we = luma_w + luma_e;
            let luma_l_corners = luma_sw + luma_nw;
            let luma_r_corners = luma_se + luma_ne;
            let luma_t_corners = luma_nw + luma_ne;
            let luma_b_corners = luma_sw + luma_se;

            let edge_h = abs(-2.0 * luma_w + luma_l_corners)
                + abs(-2.0 * luma_m + luma_ns) * 2.0
                + abs(-2.0 * luma_e + luma_r_corners);
            let edge_v = abs(-2.0 * luma_n + luma_t_corners)
                + abs(-2.0 * luma_m + luma_we) * 2.0
                + abs(-2.0 * luma_s + luma_b_corners);
            let is_horiz = edge_h >= edge_v;

            let luma1 = select(luma_w, luma_n, is_horiz);
            let luma2 = select(luma_e, luma_s, is_horiz);
            let grad1 = abs(luma1 - luma_m);
            let grad2 = abs(luma2 - luma_m);
            let is1_steepest = grad1 >= grad2;
            let grad_scaled = 0.25 * max(grad1, grad2);

            var step_len = select(texel.x, texel.y, is_horiz);
            var luma_local_avg = 0.5 * (luma2 + luma_m);
            if (is1_steepest) {
                step_len = -step_len;
                luma_local_avg = 0.5 * (luma1 + luma_m);
            }

            var cur_uv = inp.uv;
            if (is_horiz) {
                cur_uv.y = cur_uv.y + step_len * 0.5;
            } else {
                cur_uv.x = cur_uv.x + step_len * 0.5;
            }

            let off_dir = select(vec2<f32>(0.0, texel.y), vec2<f32>(texel.x, 0.0), is_horiz);
            var uv1 = cur_uv - off_dir;
            var uv2 = cur_uv + off_dir;
            var luma_end1 = fxaa_luma(textureSampleLevel(u_scene, u_scene_smp, uv1, 0.0).rgb) - luma_local_avg;
            var luma_end2 = fxaa_luma(textureSampleLevel(u_scene, u_scene_smp, uv2, 0.0).rgb) - luma_local_avg;
            var reached1 = abs(luma_end1) >= grad_scaled;
            var reached2 = abs(luma_end2) >= grad_scaled;

            let steps = array<f32, 5>(1.0, 1.5, 2.0, 2.0, 4.0);
            for (var s: i32 = 0; s < 5; s = s + 1) {
                if (!reached1) {
                    uv1 = uv1 - off_dir * steps[s];
                    luma_end1 = fxaa_luma(textureSampleLevel(u_scene, u_scene_smp, uv1, 0.0).rgb) - luma_local_avg;
                    reached1 = abs(luma_end1) >= grad_scaled;
                }
                if (!reached2) {
                    uv2 = uv2 + off_dir * steps[s];
                    luma_end2 = fxaa_luma(textureSampleLevel(u_scene, u_scene_smp, uv2, 0.0).rgb) - luma_local_avg;
                    reached2 = abs(luma_end2) >= grad_scaled;
                }
            }

            let d1 = select(inp.uv.y - uv1.y, inp.uv.x - uv1.x, is_horiz);
            let d2 = select(uv2.y - inp.uv.y, uv2.x - inp.uv.x, is_horiz);
            let is_dir1 = d1 < d2;
            let dist_final = min(d1, d2);
            let span = max(d1 + d2, 1e-5);
            let pixel_off = -dist_final / span + 0.5;

            let is_m_lt = luma_m < luma_local_avg;
            let correct_var = (select(luma_end2, luma_end1, is_dir1) < 0.0) != is_m_lt;
            var final_off = select(0.0, pixel_off, correct_var);

            let luma_avg = (1.0 / 12.0) * (2.0 * (luma_ns + luma_we) + luma_l_corners + luma_r_corners);
            let sub1 = clamp(abs(luma_avg - luma_m) / max(luma_range, 1e-5), 0.0, 1.0);
            let sub2 = (-2.0 * sub1 + 3.0) * sub1 * sub1;
            let sub_off = sub2 * sub2 * 0.65;
            final_off = max(final_off, sub_off);

            var aa_uv = inp.uv;
            if (is_horiz) {
                aa_uv.y = aa_uv.y + final_off * step_len;
            } else {
                aa_uv.x = aa_uv.x + final_off * step_len;
            }
            scene_col = textureSampleLevel(u_scene, u_scene_smp, aa_uv, 0.0).rgb;
        }

        // Clamped RCAS-lite micro-contrast sharpening on non-edge pixels (zero ringing).
        let min_c = min(scene_col, min(min(col_n, col_s), min(col_e, col_w)));
        let max_c = max(scene_col, max(max(col_n, col_s), max(col_e, col_w)));
        let avg_nb = (col_n + col_s + col_e + col_w) * 0.25;
        let sharp_amt = 0.15 * (1.0 - smoothstep(0.0312, 0.14, luma_range));
        scene_col = clamp(scene_col + (scene_col - avg_nb) * sharp_amt, min_c, max_c);
    }

    // Luma-protected half-res bilateral SSAO (keeps neon signs & highlights vibrant while grounding corners/furniture).
    let ao_raw = textureSampleLevel(u_ssao, u_ssao_smp, inp.uv, 0.0).r;
    let scene_luma = dot(scene_col, vec3<f32>(0.2126, 0.7152, 0.0722));
    let ao_weight = mix(1.0, 0.25, smoothstep(0.55, 1.25, scene_luma));
    scene_col = scene_col * mix(1.0, ao_raw, ao_weight);

    let bloom_col = textureSampleLevel(u_bloom, u_bloom_smp, inp.uv, 0.0).rgb;
    let combined = max(scene_col + bloom_col * u_post.flags.y, vec3<f32>(0.0));

    // Full calibrated linear-space ACES filmic tone curve (toe-calibrated to preserve dark night
    // detail while giving crisp sunlit contrast and silky neon/solar highlight roll-off).
    let lin = combined * combined;
    let mapped_lin = aces_curve(lin * 0.72);
    var col = sqrt(clamp(mapped_lin, vec3<f32>(0.0), vec3<f32>(1.0)));

    // Subtle warm-highlight / cool-shadow Mojave split-tone before authentic IMGS grading.
    let tone_luma = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722));
    let shadow_w = 1.0 - smoothstep(0.05, 0.48, tone_luma);
    let hi_w = smoothstep(0.45, 0.92, tone_luma);
    col = col
        * mix(vec3<f32>(1.0), vec3<f32>(0.95, 0.97, 1.04), shadow_w * 0.45)
        * mix(vec3<f32>(1.0), vec3<f32>(1.03, 1.00, 0.96), hi_w * 0.45);

    // Authentic IMGS cinematic grading: brightness -> contrast -> saturation -> tint.
    let sat = u_post.imgs_grade.x;
    let bright = u_post.imgs_grade.y;
    let contrast = u_post.imgs_grade.z;
    let imgs_ta = u_post.imgs_grade.w;

    col = col * bright;
    col = (col - vec3<f32>(0.5)) * contrast + vec3<f32>(0.5);
    let luma = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722));
    col = mix(vec3<f32>(luma), col, sat);
    if (imgs_ta > 0.004) {
        col = mix(col, u_post.imgs_tint.rgb, clamp(imgs_ta * 0.42, 0.0, 0.65));
    }

    // IMAD tint & fade overlays.
    if (u_post.imad_tint.a > 0.004) {
        col = mix(col, u_post.imad_tint.rgb, clamp(u_post.imad_tint.a, 0.0, 0.85));
    }
    if (u_post.imad_fade.a > 0.004) {
        col = mix(col, u_post.imad_fade.rgb, clamp(u_post.imad_fade.a, 0.0, 1.0));
    }

    // Gentle baseline cinematic vignette (~0.10, additive with IMAD vignette) & hit/splatter crimson edge.
    let centered = (inp.uv - vec2<f32>(0.5)) * 2.0;
    let r2 = dot(centered, centered);
    let total_vig = clamp(0.10 + u_post.flags.w * 0.78, 0.0, 0.85);
    let vig = smoothstep(0.42, 1.65, r2) * total_vig;
    col = col * (1.0 - clamp(vig, 0.0, 0.82));
    if (u_post.imgs_tint.a > 0.005) {
        let edge_red = smoothstep(0.45, 1.50, r2) * u_post.imgs_tint.a * 0.65;
        col = mix(col, vec3<f32>(0.58, 0.05, 0.03), clamp(edge_red, 0.0, 0.75));
    }

    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
