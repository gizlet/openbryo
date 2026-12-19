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
};

@group(0) @binding(0) var<uniform> u_water: WaterUniforms;
@group(1) @binding(0) var u_noise_tex: texture_2d<f32>;
@group(1) @binding(1) var u_noise_smp: sampler;

struct WaterOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_xy: vec2<f32>,
    @location(1) rel_pos: vec3<f32>,
    @location(2) dist: f32,
};

@vertex
fn vs_main(@location(0) pos: vec3<f32>) -> WaterOut {
    let rel = pos - u_water.cam_pos_time.xyz;
    var clip = u_water.view_proj * vec4<f32>(pos, 1.0);
    clip.z = clip.z * 0.5 + clip.w * 0.5;
    var out: WaterOut;
    out.clip_pos = clip;
    out.world_xy = pos.xy * 0.0022;
    out.rel_pos = rel;
    out.dist = length(rel);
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

    // Subtle analytical long-wave swell combined with dual-scrolling WATR noise ripples.
    let swell_x = sin(inp.world_xy.x * 14.0 + t * 1.3 + sin(inp.world_xy.y * 9.0 - t * 0.7)) * 0.065;
    let swell_y = cos(inp.world_xy.y * 16.0 - t * 1.5 + cos(inp.world_xy.x * 11.0 + t * 0.9)) * 0.065;
    let ripple_xy = mix(grad_xy, norm_xy, is_normal) + vec2<f32>(swell_x, swell_y);
    let n = normalize(vec3<f32>(ripple_xy.x, ripple_xy.y, 1.0));

    let v = normalize(-inp.rel_pos);
    let ndv = max(dot(n, v), 0.0);
    let fresnel = pow(max(1.0 - ndv, 1e-4), 3.0);

    // Data-driven WATR underwater fog/depth absorption transitioning shallow -> deep color.
    let wf_near = u_water.fog_range.z;
    let wf_far = max(u_water.fog_range.w, wf_near + 80.0);
    let depth_proxy = clamp((inp.dist * 0.55 - wf_near) / (wf_far - wf_near), 0.0, 1.0);
    let height_h = (s1.r + s2.r) * 0.5;
    let wave_mix = clamp(depth_proxy * 0.60 + height_h * 0.40, 0.0, 1.0);
    let water_body = mix(u_water.shallow_color.rgb, u_water.deep_color.rgb, wave_mix);

    // Fresnel sky + WATR reflection tint.
    let refl_sky = mix(u_water.sky_color.rgb, u_water.reflection_color.rgb, 0.35) * 0.95;
    let refl_amt = clamp((0.16 + fresnel * 0.74) * mix(0.45, 1.0, u_water.deep_color.w), 0.0, 0.88);
    let base = mix(water_body, refl_sky, refl_amt);

    // Crisp sun specular sparkle across ripple facets.
    let h = normalize(u_water.sun_dir.xyz + v);
    let spec_broad = pow(max(dot(n, h), 1e-4), 32.0) * 0.40;
    let spec_sharp = pow(max(dot(n, h), 1e-4), 140.0) * 1.35;
    let lit = base + u_water.sun_color.rgb * (spec_broad + spec_sharp);

    let fog = clamp(
        (inp.dist - u_water.fog_range.x) / max(u_water.fog_range.y - u_water.fog_range.x, 1.0),
        0.0,
        1.0,
    );
    let final_rgb = mix(lit, u_water.fog_color.rgb, fog);
    let base_op = clamp(u_water.shallow_color.w, 0.35, 0.96);
    let final_alpha = clamp(mix(base_op, 0.96, fresnel * 0.65 + fog * 0.35), 0.45, 0.96);
    return vec4<f32>(final_rgb, final_alpha);
}
