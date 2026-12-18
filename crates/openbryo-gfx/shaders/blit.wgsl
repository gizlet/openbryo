struct BlitUniforms {
    // (origin_top_left: 1.0 on Vulkan, 0.0 on GL)
    flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_blit: BlitUniforms;
@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct BlitOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> BlitOut {
    let pos = vec2<f32>(
        select(-1.0, 3.0, vid == 1u),
        select(-1.0, 3.0, vid == 2u),
    );
    let v = select(pos.y * 0.5 + 0.5, 0.5 - pos.y * 0.5, u_blit.flags.x > 0.5);
    var out: BlitOut;
    out.uv = vec2<f32>(pos.x * 0.5 + 0.5, v);
    out.clip_pos = vec4<f32>(pos, 0.0, 1.0);
    return out;
}

@fragment
fn fs_main(inp: BlitOut) -> @location(0) vec4<f32> {
    return vec4<f32>(textureSample(u_tex, u_smp, inp.uv).rgb, 1.0);
}
