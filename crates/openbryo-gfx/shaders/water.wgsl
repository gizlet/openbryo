struct WaterUniforms {
    view_proj: mat4x4<f32>,
    // (cam_x, cam_y, cam_z, time)
    cam_pos_time: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    sky_color: vec4<f32>,
    fog_color: vec4<f32>,
    // (fog_near, fog_far, 0.0, 0.0)
    fog_range: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_water: WaterUniforms;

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
    out.world_xy = pos.xy * 0.012;
    out.rel_pos = rel;
    out.dist = length(rel);
    return out;
}

@fragment
fn fs_main(inp: WaterOut) -> @location(0) vec4<f32> {
    let t = u_water.cam_pos_time.w;
    let w1 = sin(inp.world_xy.x * 3.1 + t * 1.4 + sin(inp.world_xy.y * 2.2 - t * 0.8));
    let w2 = cos(inp.world_xy.y * 4.3 - t * 1.7 + cos(inp.world_xy.x * 2.7 + t * 1.1));
    let n = normalize(vec3<f32>(w1 * 0.09, w2 * 0.09, 1.0));
    let v = normalize(-inp.rel_pos);
    let fresnel = pow(max(1.0 - max(dot(n, v), 0.0), 1e-4), 3.0);

    let deep_tint = vec3<f32>(0.11, 0.24, 0.26);
    let shallow_tint = vec3<f32>(0.22, 0.38, 0.36);
    let base = mix(deep_tint, shallow_tint, 0.5 + 0.25 * (w1 + w2));
    let refl = mix(base, u_water.sky_color.xyz * 0.85, clamp(0.22 + fresnel * 0.62, 0.0, 0.85));

    let h = normalize(u_water.sun_dir.xyz + v);
    let spec = pow(max(dot(n, h), 1e-4), 48.0) * 0.75;
    let lit = refl + u_water.sun_color.xyz * spec;

    let fog = clamp(
        (inp.dist - u_water.fog_range.x) / max(u_water.fog_range.y - u_water.fog_range.x, 1.0),
        0.0,
        1.0,
    );
    let final_rgb = mix(lit, u_water.fog_color.xyz, fog);
    return vec4<f32>(final_rgb, clamp(0.68 + fresnel * 0.24, 0.65, 0.92));
}
