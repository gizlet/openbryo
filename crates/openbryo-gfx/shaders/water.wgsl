struct WaterUniforms {
    view_proj: mat4x4<f32>,
    // (cam_x, cam_y, cam_z, time)
    cam_pos_time: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    sky_color: vec4<f32>,
    fog_color: vec4<f32>,
    // (world_fog_near, world_fog_far, water_fog_near, water_fog_far)
    fog_range: vec4<f32>,
    // (shallow_r, shallow_g, shallow_b, opacity)
    shallow_color: vec4<f32>,
    // (deep_r, deep_g, deep_b, reflective)
    deep_color: vec4<f32>,
    // (refl_r, refl_g, refl_b, has_noise_tex)
    reflection_color: vec4<f32>,
    // (has_depth: 0|1, origin_top_left: 0|1, max_depth = 2400.0, 0.0)
    depth_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_water: WaterUniforms;
@group(1) @binding(0) var u_noise_tex: texture_2d<f32>;
@group(1) @binding(1) var u_noise_smp: sampler;
@group(1) @binding(2) var u_depth_tex: texture_2d<f32>;
@group(1) @binding(3) var u_depth_smp: sampler;

struct WaterOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_xy: vec2<f32>,
    @location(1) rel_pos: vec3<f32>,
    @location(2) dist: f32,
    @location(3) clip_xyw: vec3<f32>,
};

@vertex
fn vs_main(@location(0) pos: vec3<f32>) -> WaterOut {
    let rel = pos - u_water.cam_pos_time.xyz;
    let raw_clip = u_water.view_proj * vec4<f32>(pos, 1.0);
    var clip = raw_clip;
    clip.z = clip.z * 0.5 + clip.w * 0.5;
    var out: WaterOut;
    out.clip_pos = clip;
    out.world_xy = pos.xy * 0.0022;
    out.rel_pos = rel;
    out.dist = length(rel);
    // Perspective clip.w == linear eye_z for Mat4::perspective.
    out.clip_xyw = vec3<f32>(raw_clip.x, raw_clip.y, raw_clip.w);
    return out;
}

@fragment
fn fs_main(inp: WaterOut) -> @location(0) vec4<f32> {
    let t = u_water.cam_pos_time.w;
    let uv1 = inp.world_xy * 1.15 + vec2<f32>(t * 0.042, t * 0.028);
    let uv2 = inp.world_xy * 2.05 + vec2<f32>(-t * 0.036, t * 0.051);
    let s1 = textureSample(u_noise_tex, u_noise_smp, uv1).rgb;
    let s2 = textureSample(u_noise_tex, u_noise_smp, uv2).rgb;
    let s1x = textureSample(u_noise_tex, u_noise_smp, uv1 + vec2<f32>(0.009, 0.0)).r;
    let s1y = textureSample(u_noise_tex, u_noise_smp, uv1 + vec2<f32>(0.0, 0.009)).r;
    let s2x = textureSample(u_noise_tex, u_noise_smp, uv2 + vec2<f32>(0.012, 0.0)).r;
    let s2y = textureSample(u_noise_tex, u_noise_smp, uv2 + vec2<f32>(0.0, 0.012)).r;

    // Auto-detect tangent normal map vs FNV grayscale height-noise DDS (e.g. GenaratedNoise01.dds).
    let is_normal = select(0.0, 1.0, abs(s1.b - s1.r) > 0.08 && s1.b > 0.55);
    let grad_xy = vec2<f32>((s1.r - s1x) + (s2.r - s2x), (s1.r - s1y) + (s2.r - s2y)) * 2.6;
    let norm_xy = ((s1.xy * 2.0 - vec2<f32>(1.0)) + (s2.xy * 2.0 - vec2<f32>(1.0))) * 0.22;

    // Distance-attenuated ripples suppress horizon aliasing and shimmer cleanly on both tiers.
    let ripple_fade = 1.0 - smoothstep(1400.0, 5200.0, inp.dist);
    let swell_x = sin(inp.world_xy.x * 14.0 + t * 1.3 + sin(inp.world_xy.y * 9.0 - t * 0.7)) * 0.075;
    let swell_y = cos(inp.world_xy.y * 16.0 - t * 1.5 + cos(inp.world_xy.x * 11.0 + t * 0.9)) * 0.075;
    let ripple_xy = (mix(grad_xy, norm_xy, is_normal) + vec2<f32>(swell_x, swell_y)) * mix(0.20, 1.0, ripple_fade);
    let n = normalize(vec3<f32>(ripple_xy.x, ripple_xy.y, 1.0));

    let v = normalize(-inp.rel_pos);
    let ndv = clamp(dot(n, v), 0.0, 1.0);
    // Physically accurate water Schlick Fresnel (F0 = 0.02).
    let fresnel = 0.02 + 0.98 * pow(max(1.0 - ndv, 1e-4), 5.0);

    let wf_near = u_water.fog_range.z;
    let wf_far = max(u_water.fog_range.w, wf_near + 80.0);
    let depth_proxy = clamp((inp.dist * 0.55 - wf_near) / (wf_far - wf_near), 0.0, 1.0);
    let height_h = (s1.r + s2.r) * 0.5;

    // Desktop depth-softened shoreline, Beer-Lambert absorption, and animated lapping foam.
    var shore_alpha = 1.0;
    var foam = 0.0;
    var body_mix = clamp(depth_proxy * 0.60 + height_h * 0.40, 0.0, 1.0);
    if (u_water.depth_params.x > 0.5 && inp.clip_xyw.z > 0.5) {
        let ndc_xy = inp.clip_xyw.xy / inp.clip_xyw.z;
        let otl = u_water.depth_params.y;
        let d_uv = clamp(
            vec2<f32>(
                ndc_xy.x * 0.5 + 0.5,
                select(ndc_xy.y * 0.5 + 0.5, 0.5 - ndc_xy.y * 0.5, otl > 0.5),
            ),
            vec2<f32>(0.0),
            vec2<f32>(1.0),
        );
        let dn = textureSampleLevel(u_depth_tex, u_depth_smp, d_uv, 0.0);
        let hi = floor(dn.r * 255.0 + 0.5);
        let lo = floor(dn.g * 255.0 + 0.5);
        let sd = (hi * 256.0 + lo) / 65535.0;
        let max_d = u_water.depth_params.z;
        // Guard against sky sentinel (`>= 0.990`), viewmodel sentinel (`<= 0.0005`), and water beyond depth prepass range!
        if (sd > 0.0005 && sd < 0.990 && inp.clip_xyw.z < max_d * 0.97) {
            let scene_ez = sd * max_d;
            let depth_valid = 1.0 - smoothstep(max_d * 0.84, max_d * 0.97, inp.clip_xyw.z);
            let water_depth = max(scene_ez - inp.clip_xyw.z, 0.0);
            shore_alpha = mix(1.0, smoothstep(0.0, 24.0, water_depth), depth_valid);
            let beer_lambert = 1.0 - exp(-water_depth * 0.012);
            let depth_body = clamp(beer_lambert * 0.85 + height_h * 0.15, 0.0, 1.0);
            body_mix = mix(body_mix, depth_body, depth_valid);
            let lap_wave = sin(water_depth * 0.36 - t * 2.6 + height_h * 5.0) * 0.5 + 0.5;
            let foam_band = smoothstep(34.0, 2.5, water_depth) * smoothstep(0.0, 3.0, water_depth);
            foam = foam_band * smoothstep(0.28, 0.74, height_h * 0.58 + lap_wave * 0.52) * 0.85 * depth_valid;
        } else {
            body_mix = clamp(max(depth_proxy, 0.72) * 0.78 + height_h * 0.22, 0.0, 1.0);
        }
    }

    let water_body = mix(u_water.shallow_color.rgb, u_water.deep_color.rgb, body_mix);

    // Fresnel sky + WATR reflection tint.
    let refl_sky = mix(u_water.sky_color.rgb, u_water.reflection_color.rgb, 0.35) * 0.98;
    let refl_amt = clamp((0.08 + fresnel * 0.84) * mix(0.45, 1.0, u_water.deep_color.w), 0.0, 0.90);
    let base = mix(water_body, refl_sky, refl_amt);

    // Crisp dual-lobe sun specular glitter across ripple facets.
    let h = normalize(u_water.sun_dir.xyz + v);
    let ndh = max(dot(n, h), 1e-4);
    let spec_broad = pow(ndh, 36.0) * 0.35;
    let spec_glitter = pow(ndh, 320.0) * 2.2 * mix(0.30, 1.0, ripple_fade);
    var lit = base + u_water.sun_color.rgb * (spec_broad + spec_glitter);

    if (foam > 0.005) {
        let foam_col = vec3<f32>(0.90, 0.93, 0.91) * (u_water.sun_color.rgb * 0.52 + u_water.sky_color.rgb * 0.28 + vec3<f32>(0.28));
        lit = mix(lit, foam_col, foam);
    }

    let fog = clamp(
        (inp.dist - u_water.fog_range.x) / max(u_water.fog_range.y - u_water.fog_range.x, 1.0),
        0.0,
        1.0,
    );
    let final_rgb = mix(lit, u_water.fog_color.rgb, fog);
    let base_op = clamp(u_water.shallow_color.w, 0.35, 0.96);
    let body_alpha = clamp(mix(base_op, 0.96, fresnel * 0.65 + fog * 0.35), 0.45, 0.96);
    let final_alpha = clamp(max(body_alpha * shore_alpha, foam * 0.85), 0.0, 0.96);
    return vec4<f32>(final_rgb, final_alpha);
}
