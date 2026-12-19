struct SkyUniforms {
    cam_forward: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    // (proj_scale_x, proj_scale_y, night_factor, time_sec)
    proj_night: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    moon_dir: vec4<f32>,
    sky_top: vec4<f32>,
    sky_mid: vec4<f32>,
    sky_horizon: vec4<f32>,
    // (r, g, b, cloud_speed)
    clouds_lower: vec4<f32>,
    // (r, g, b, cloud_coverage)
    clouds_upper: vec4<f32>,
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

fn hash21(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(123.34, 456.21));
    let r = q + dot(q, q + vec2<f32>(45.32));
    return fract(r.x * r.y);
}

fn vnoise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn cloud_fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    var amp = 0.52;
    for (var i: i32 = 0; i < 4; i = i + 1) {
        sum = sum + vnoise2(p) * amp;
        p = vec2<f32>(p.x * 1.92 - p.y * 0.62, p.x * 0.62 + p.y * 1.92) + vec2<f32>(7.3, 11.7);
        amp = amp * 0.50;
    }
    return sum;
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

    // Animated layered Mojave clouds driven by WTHR clouds_lower / clouds_upper / cloud_speed.
    let cloud_cov = u_sky.clouds_upper.w;
    if (dir.z > 0.015 && cloud_cov > 0.01) {
        let t = u_sky.proj_night.w;
        let speed = max(u_sky.clouds_lower.w, 0.04) * 0.045;
        let plane = dir.xy / (dir.z + 0.22);
        let drift_lo = vec2<f32>(t * speed, t * speed * 0.37);
        let drift_hi = vec2<f32>(-t * speed * 0.55, t * speed * 0.65);

        let n_lo = cloud_fbm(plane * 1.25 + drift_lo);
        let n_hi = cloud_fbm(plane * 2.35 + drift_hi + vec2<f32>(19.4, 4.1));
        let lo_mask = smoothstep(0.46, 0.78, n_lo) * cloud_cov;
        let hi_mask = smoothstep(0.52, 0.84, n_hi) * (cloud_cov * 0.65);

        let horizon_fade = smoothstep(0.02, 0.22, dir.z);
        let silver = pow(sun_amt, 8.0) * sun_vis * 0.45;
        let lo_col = mix(u_sky.clouds_lower.rgb, u_sky.clouds_upper.rgb, clamp(n_lo * 0.85, 0.0, 1.0))
            + u_sky.sun_color.rgb * silver;
        let hi_col = u_sky.clouds_upper.rgb + u_sky.sun_color.rgb * (silver * 0.65);

        col = mix(col, hi_col, clamp(hi_mask * horizon_fade * 0.52, 0.0, 0.65));
        col = mix(col, lo_col, clamp(lo_mask * horizon_fade * 0.68, 0.0, 0.78));
    }

    return vec4<f32>(col, 1.0);
}
