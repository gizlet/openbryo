struct SkyUniforms {
    cam_forward: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    // (proj_scale_x, proj_scale_y, night_factor, 0.0)
    proj_night: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    moon_dir: vec4<f32>,
    sky_top: vec4<f32>,
    sky_mid: vec4<f32>,
    sky_horizon: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_sky: SkyUniforms;

struct SkyOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> SkyOut {
    let pos = vec2<f32>(
        select(-1.0, 3.0, vid == 1u),
        select(-1.0, 3.0, vid == 2u),
    );
    var out: SkyOut;
    out.ndc = pos;
    out.clip_pos = vec4<f32>(pos, 0.9999, 1.0);
    return out;
}

fn star_hash(p: vec3<f32>) -> f32 {
    var q = fract(p * vec3<f32>(127.1, 311.7, 74.7));
    q = q + dot(q, q.yzx + vec3<f32>(19.19));
    return fract((q.x + q.y) * q.z);
}

@fragment
fn fs_main(inp: SkyOut) -> @location(0) vec4<f32> {
    let dir = normalize(
        u_sky.cam_forward.xyz
        + u_sky.cam_right.xyz * (inp.ndc.x * u_sky.proj_night.x)
        + u_sky.cam_up.xyz * (inp.ndc.y * u_sky.proj_night.y)
    );
    let h = clamp(dir.z, 0.0, 1.0);
    let low = mix(u_sky.sky_horizon.xyz, u_sky.sky_mid.xyz, smoothstep(0.0, 0.24, h));
    var col = mix(low, u_sky.sky_top.xyz, smoothstep(0.18, 0.88, h));

    // Sun disc + warm atmospheric Mie scattering near horizon
    let sun_vis = smoothstep(-0.10, 0.08, u_sky.sun_dir.z);
    let sun_amt = max(dot(dir, u_sky.sun_dir.xyz), 1e-4);
    let horizon_warm = exp(-h * 4.2) * pow(sun_amt, 3.0);
    col = col + u_sky.sun_color.xyz * sun_vis * (
        pow(sun_amt, 240.0) * 1.45
        + pow(sun_amt, 28.0) * 0.38
        + horizon_warm * 0.42
    );

    // Desert night stars and moon
    let night_factor = u_sky.proj_night.z;
    if (night_factor > 0.01 && dir.z > 0.02) {
        let moon_amt = max(dot(dir, u_sky.moon_dir.xyz), 1e-4);
        col = col + vec3<f32>(0.82, 0.88, 1.0) * night_factor * (
            smoothstep(0.9985, 0.9993, moon_amt) * 1.15
            + pow(moon_amt, 24.0) * 0.16
        );
        let cell = floor(dir * 260.0);
        let sh = star_hash(cell);
        if (sh > 0.9945) {
            let bright = (sh - 0.9945) / 0.0055;
            col = col + vec3<f32>(0.92, 0.95, 1.0) * (bright * bright * night_factor * smoothstep(0.04, 0.30, dir.z) * 0.85);
        }
    }

    return vec4<f32>(col, 1.0);
}
