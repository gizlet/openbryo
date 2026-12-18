struct HudUniforms {
    // (width, height, 0.0, 0.0)
    screen: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_hud: HudUniforms;
@group(1) @binding(0) var u_atlas: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct HudIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct HudOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(inp: HudIn) -> HudOut {
    let ndc = vec2<f32>(
        (inp.pos.x / max(u_hud.screen.x, 1.0)) * 2.0 - 1.0,
        1.0 - (inp.pos.y / max(u_hud.screen.y, 1.0)) * 2.0,
    );
    var out: HudOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = inp.uv;
    out.color = inp.color;
    return out;
}

@fragment
fn fs_main(inp: HudOut) -> @location(0) vec4<f32> {
    return textureSample(u_atlas, u_smp, inp.uv) * inp.color;
}
