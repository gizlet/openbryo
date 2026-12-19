struct ParticleFrame {
    view_proj: mat4x4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    // (cam_x, cam_y, cam_z, has_tex)
    cam_pos_flags: vec4<f32>,
    fog_color: vec4<f32>,
    // (fog_near, fog_far, 0.0, 0.0)
    fog_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_part: ParticleFrame;

@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct ParticleIn {
    @location(0) corner: vec2<f32>,
    @location(1) uv: vec2<f32>,
    // Per-instance attributes (slot 1, 32 B/instance)
    @location(2) pos_size: vec4<f32>,
    @location(3) color: vec4<f32>,
};

struct ParticleOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) fog: f32,
};

fn gl_to_rhi_clip(clip_in: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(clip_in.x, clip_in.y, clip_in.z * 0.5 + clip_in.w * 0.5, clip_in.w);
}

@vertex
fn vs_particle(inp: ParticleIn) -> ParticleOut {
    let rad = inp.pos_size.w;
    let world_p = inp.pos_size.xyz
        + u_part.cam_right.xyz * (inp.corner.x * rad)
        + u_part.cam_up.xyz * (inp.corner.y * rad);
    let dist = length(world_p - u_part.cam_pos_flags.xyz);
    let fog_span = max(u_part.fog_params.y - u_part.fog_params.x, 1.0);
    let fog = clamp((dist - u_part.fog_params.x) / fog_span, 0.0, 1.0);

    var out: ParticleOut;
    out.clip_pos = gl_to_rhi_clip(u_part.view_proj * vec4<f32>(world_p, 1.0));
    out.uv = inp.uv;
    out.color = inp.color;
    out.fog = fog * fog;
    return out;
}

@fragment
fn fs_particle_alpha(inp: ParticleOut) -> @location(0) vec4<f32> {
    let d = inp.uv * 2.0 - vec2<f32>(1.0);
    let r2 = dot(d, d);
    let radial = clamp(1.0 - r2, 0.0, 1.0);
    let soft = radial * radial;

    var rgb = inp.color.rgb;
    var alpha = inp.color.a * soft;
    if (u_part.cam_pos_flags.w > 0.5) {
        let tex = textureSample(u_tex, u_smp, inp.uv);
        let edge = 1.0 - smoothstep(0.65, 1.0, r2);
        rgb = tex.rgb * inp.color.rgb;
        alpha = tex.a * inp.color.a * edge;
    }
    let out_rgb = mix(rgb, u_part.fog_color.xyz, inp.fog);
    return vec4<f32>(out_rgb, clamp(alpha, 0.0, 1.0));
}

@fragment
fn fs_particle_additive(inp: ParticleOut) -> @location(0) vec4<f32> {
    let d = inp.uv * 2.0 - vec2<f32>(1.0);
    let r2 = dot(d, d);
    let radial = clamp(1.0 - r2, 0.0, 1.0);
    let soft = radial * radial;

    var rgb = inp.color.rgb;
    var alpha = inp.color.a * soft;
    if (u_part.cam_pos_flags.w > 0.5) {
        let tex = textureSample(u_tex, u_smp, inp.uv);
        let edge = 1.0 - smoothstep(0.65, 1.0, r2);
        rgb = tex.rgb * inp.color.rgb;
        alpha = tex.a * inp.color.a * edge;
    }
    let fog_atten = 1.0 - inp.fog * 0.65;
    return vec4<f32>(rgb * fog_atten, clamp(alpha, 0.0, 1.0));
}
