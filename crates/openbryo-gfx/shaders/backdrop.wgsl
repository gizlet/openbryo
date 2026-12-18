struct BackdropUniforms {
    // (uv_scale_x, uv_scale_y, uv_offset_x, uv_offset_y)
    uv_rect: vec4<f32>,
    // (darken, vignette, has_tex, 0.0)
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_bd: BackdropUniforms;
@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct BackdropOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) screen_uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> BackdropOut {
    let pos = vec2<f32>(
        select(-1.0, 3.0, vid == 1u),
        select(-1.0, 3.0, vid == 2u),
    );
    // Screen UV with (0,0) at top-left and (1,1) at bottom-right matching top-down DDS rows.
    var out: BackdropOut;
    out.screen_uv = vec2<f32>(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    out.clip_pos = vec4<f32>(pos, 0.0, 1.0);
    return out;
}

@fragment
fn fs_main(inp: BackdropOut) -> @location(0) vec4<f32> {
    let uv = clamp(inp.screen_uv * u_bd.uv_rect.xy + u_bd.uv_rect.zw, vec2<f32>(0.001), vec2<f32>(0.999));
    let sampled = textureSample(u_tex, u_smp, uv).rgb;

    var rgb: vec3<f32>;
    if (u_bd.params.z > 0.5) {
        rgb = sampled;
    } else {
        // Warm Mojave amber atmospheric fallback gradient when no texture is available
        let grad = clamp(inp.screen_uv.y, 0.0, 1.0);
        let top_col = vec3<f32>(0.08, 0.05, 0.03);
        let mid_col = vec3<f32>(0.24, 0.14, 0.05);
        let bot_col = vec3<f32>(0.05, 0.03, 0.02);
        rgb = select(
            mix(mid_col, bot_col, (grad - 0.55) / 0.45),
            mix(top_col, mid_col, grad / 0.55),
            grad < 0.55,
        );
    }

    // Subtle radial vignette + gentle bottom scrim so amber UI text stays crisp on bright art
    let centered = (inp.screen_uv - vec2<f32>(0.5)) * 2.0;
    let radial = smoothstep(0.35, 1.45, length(centered));
    let bottom_scrim = smoothstep(0.58, 1.0, inp.screen_uv.y) * 0.42;
    let scrim = clamp(u_bd.params.x + (radial * 0.48 + bottom_scrim) * u_bd.params.y, 0.0, 0.92);
    let final_rgb = mix(rgb, vec3<f32>(0.04, 0.028, 0.014), scrim);
    return vec4<f32>(final_rgb, 1.0);
}
