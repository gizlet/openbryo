struct PostFxUniforms {
    // (origin_top_left, bloom_strength, blur_strength, vignette_strength)
    flags: vec4<f32>,
    // (saturation, brightness, contrast, tint_amount)
    imgs_grade: vec4<f32>,
    // (tint_r, tint_g, tint_b, splatter_alpha)
    imgs_tint: vec4<f32>,
    // (fade_r, fade_g, fade_b, fade_a)
    imad_fade: vec4<f32>,
    // (tint_r, tint_g, tint_b, tint_a)
    imad_tint: vec4<f32>,
    // (inv_w, inv_h, 0.0, 0.0)
    texel: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_post: PostFxUniforms;
@group(1) @binding(0) var u_scene: texture_2d<f32>;
@group(1) @binding(1) var u_scene_smp: sampler;
@group(1) @binding(2) var u_bloom: texture_2d<f32>;
@group(1) @binding(3) var u_bloom_smp: sampler;

struct PostOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> PostOut {
    let pos = vec2<f32>(
        select(-1.0, 3.0, vid == 1u),
        select(-1.0, 3.0, vid == 2u),
    );
    let v = select(pos.y * 0.5 + 0.5, 0.5 - pos.y * 0.5, u_post.flags.x > 0.5);
    var out: PostOut;
    out.uv = vec2<f32>(pos.x * 0.5 + 0.5, v);
    out.clip_pos = vec4<f32>(pos, 0.0, 1.0);
    return out;
}

fn aces_curve(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(inp: PostOut) -> @location(0) vec4<f32> {
    var scene_col = textureSample(u_scene, u_scene_smp, inp.uv).rgb;

    // Authentic IMAD radial/box blur when blur_strength > 0.01 (e.g., concussion / clinic wake-up).
    let blur_amt = u_post.flags.z;
    if (blur_amt > 0.01) {
        let rad = u_post.texel.xy * (blur_amt * 5.5);
        let to_center = (inp.uv - vec2<f32>(0.5)) * (blur_amt * 0.025);
        var acc = scene_col * 0.28;
        acc = acc + textureSample(u_scene, u_scene_smp, inp.uv + vec2<f32>( rad.x,  0.0) - to_center).rgb * 0.12;
        acc = acc + textureSample(u_scene, u_scene_smp, inp.uv + vec2<f32>(-rad.x,  0.0) - to_center).rgb * 0.12;
        acc = acc + textureSample(u_scene, u_scene_smp, inp.uv + vec2<f32>( 0.0,  rad.y) - to_center).rgb * 0.12;
        acc = acc + textureSample(u_scene, u_scene_smp, inp.uv + vec2<f32>( 0.0, -rad.y) - to_center).rgb * 0.12;
        acc = acc + textureSample(u_scene, u_scene_smp, inp.uv + vec2<f32>( rad.x,  rad.y) * 0.7).rgb * 0.06;
        acc = acc + textureSample(u_scene, u_scene_smp, inp.uv + vec2<f32>(-rad.x,  rad.y) * 0.7).rgb * 0.06;
        acc = acc + textureSample(u_scene, u_scene_smp, inp.uv + vec2<f32>( rad.x, -rad.y) * 0.7).rgb * 0.06;
        acc = acc + textureSample(u_scene, u_scene_smp, inp.uv + vec2<f32>(-rad.x, -rad.y) * 0.7).rgb * 0.06;
        scene_col = acc;
    }

    let bloom_col = textureSample(u_bloom, u_bloom_smp, inp.uv).rgb;
    let combined = scene_col + bloom_col * u_post.flags.y;

    // Gentle exposure-balanced ACES filmic tone curve preserving midtone fidelity while smoothly
    // rolling off bright neon bloom & solar highlights.
    let aces_white = vec3<f32>(0.885);
    let mapped = aces_curve(combined * 1.12) / aces_white;
    var col = clamp(mix(combined, mapped, 0.55), vec3<f32>(0.0), vec3<f32>(1.0));

    // Authentic IMGS cinematic grading: brightness -> contrast -> saturation -> tint.
    let sat = u_post.imgs_grade.x;
    let bright = u_post.imgs_grade.y;
    let contrast = u_post.imgs_grade.z;
    let imgs_ta = u_post.imgs_grade.w;

    col = col * bright;
    col = (col - vec3<f32>(0.5)) * contrast + vec3<f32>(0.5);
    let luma = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722));
    col = mix(vec3<f32>(luma), col, sat);
    if (imgs_ta > 0.004) {
        col = mix(col, u_post.imgs_tint.rgb, clamp(imgs_ta * 0.42, 0.0, 0.65));
    }

    // IMAD tint & fade overlays.
    if (u_post.imad_tint.a > 0.004) {
        col = mix(col, u_post.imad_tint.rgb, clamp(u_post.imad_tint.a, 0.0, 0.85));
    }
    if (u_post.imad_fade.a > 0.004) {
        col = mix(col, u_post.imad_fade.rgb, clamp(u_post.imad_fade.a, 0.0, 1.0));
    }

    // Peripheral vignette & crimson hit/splatter edge glow.
    let centered = (inp.uv - vec2<f32>(0.5)) * 2.0;
    let r2 = dot(centered, centered);
    if (u_post.flags.w > 0.005) {
        let vig = smoothstep(0.35, 1.55, r2) * u_post.flags.w * 0.78;
        col = col * (1.0 - clamp(vig, 0.0, 0.82));
    }
    if (u_post.imgs_tint.a > 0.005) {
        let edge_red = smoothstep(0.45, 1.50, r2) * u_post.imgs_tint.a * 0.65;
        col = mix(col, vec3<f32>(0.58, 0.05, 0.03), clamp(edge_red, 0.0, 0.75));
    }

    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
