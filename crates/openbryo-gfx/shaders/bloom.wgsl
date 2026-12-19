struct BloomUniforms {
    // (texel_x, texel_y, threshold, soft_knee)
    params: vec4<f32>,
    // (dir_x, dir_y, origin_top_left, intensity)
    dir_flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_bloom: BloomUniforms;
@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct BloomOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> BloomOut {
    let pos = vec2<f32>(
        select(-1.0, 3.0, vid == 1u),
        select(-1.0, 3.0, vid == 2u),
    );
    let v = select(pos.y * 0.5 + 0.5, 0.5 - pos.y * 0.5, u_bloom.dir_flags.z > 0.5);
    var out: BloomOut;
    out.uv = vec2<f32>(pos.x * 0.5 + 0.5, v);
    out.clip_pos = vec4<f32>(pos, 0.0, 1.0);
    return out;
}

@fragment
fn fs_extract(inp: BloomOut) -> @location(0) vec4<f32> {
    let off = u_bloom.params.xy * 0.5;
    let c0 = textureSample(u_tex, u_smp, inp.uv + vec2<f32>(-off.x, -off.y)).rgb;
    let c1 = textureSample(u_tex, u_smp, inp.uv + vec2<f32>( off.x, -off.y)).rgb;
    let c2 = textureSample(u_tex, u_smp, inp.uv + vec2<f32>(-off.x,  off.y)).rgb;
    let c3 = textureSample(u_tex, u_smp, inp.uv + vec2<f32>( off.x,  off.y)).rgb;
    let c = (c0 + c1 + c2 + c3) * 0.25;

    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let max_ch = max(c.r, max(c.g, c.b));
    let bright = max(luma, max_ch * 0.88);
    let thresh = u_bloom.params.z;
    let knee = max(u_bloom.params.w, 0.01);
    let soft = clamp((bright - thresh + knee) / (2.0 * knee), 0.0, 1.0);
    let contrib = max(bright - thresh, 0.0) + soft * soft * knee * 0.5;
    let scale = (contrib / max(bright, 1e-4)) * u_bloom.dir_flags.w;
    return vec4<f32>(c * clamp(scale, 0.0, 2.5), 1.0);
}

@fragment
fn fs_blur(inp: BloomOut) -> @location(0) vec4<f32> {
    let step_uv = u_bloom.dir_flags.xy * u_bloom.params.xy;
    var sum = textureSample(u_tex, u_smp, inp.uv).rgb * 0.227027;
    sum = sum + textureSample(u_tex, u_smp, inp.uv + step_uv * 1.384615).rgb * 0.316216;
    sum = sum + textureSample(u_tex, u_smp, inp.uv - step_uv * 1.384615).rgb * 0.316216;
    sum = sum + textureSample(u_tex, u_smp, inp.uv + step_uv * 3.230769).rgb * 0.070270;
    sum = sum + textureSample(u_tex, u_smp, inp.uv - step_uv * 3.230769).rgb * 0.070270;
    return vec4<f32>(sum, 1.0);
}
