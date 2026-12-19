struct ShadowUniforms {
    light_view_proj: mat4x4<f32>,
    model: mat4x4<f32>,
    // (alpha_ref, 0.0, 0.0, 0.0)
    params: vec4<f32>,
};

struct SkinBones {
    mats: array<vec4<f32>, 288>,
};

@group(0) @binding(0) var<uniform> u_shadow: ShadowUniforms;
@group(0) @binding(2) var<uniform> u_bones: SkinBones;

@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct VertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct SkinnedVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) bone_indices: vec4<u32>,
    @location(5) bone_weights: vec4<f32>,
};

struct ShadowOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) clip_zw: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) alpha: f32,
};

fn gl_to_rhi_clip(clip_in: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(clip_in.x, clip_in.y, clip_in.z * 0.5 + clip_in.w * 0.5, clip_in.w);
}

fn pack_depth24(depth: f32) -> vec4<f32> {
    let z = clamp(depth, 0.0, 0.999999);
    let v = floor(z * 16777215.0 + 0.5);
    let r = floor(v / 65536.0);
    let rem = v - r * 65536.0;
    let g = floor(rem / 256.0);
    let b = rem - g * 256.0;
    return vec4<f32>(r / 255.0, g / 255.0, b / 255.0, 1.0);
}

@vertex
fn vs_shadow(inp: VertexIn) -> ShadowOut {
    let world_p = u_shadow.model * vec4<f32>(inp.pos, 1.0);
    let clip = gl_to_rhi_clip(u_shadow.light_view_proj * world_p);
    var out: ShadowOut;
    out.clip_pos = clip;
    out.clip_zw = vec2<f32>(clip.z, clip.w);
    out.uv = inp.uv;
    out.alpha = inp.color.a;
    return out;
}

fn apply_bone_pos(idx: u32, p4: vec4<f32>) -> vec3<f32> {
    let b = min(idx, 95u) * 3u;
    let r0 = u_bones.mats[b];
    let r1 = u_bones.mats[b + 1u];
    let r2 = u_bones.mats[b + 2u];
    return vec3<f32>(dot(r0, p4), dot(r1, p4), dot(r2, p4));
}

@vertex
fn vs_shadow_skinned(inp: SkinnedVertexIn) -> ShadowOut {
    let w_sum = inp.bone_weights.x + inp.bone_weights.y + inp.bone_weights.z + inp.bone_weights.w;
    var sp = inp.pos;
    if (w_sum > 1e-4) {
        let w = inp.bone_weights / w_sum;
        let p4 = vec4<f32>(inp.pos, 1.0);
        sp = vec3<f32>(0.0);
        if (w.x > 0.0) { sp = sp + apply_bone_pos(inp.bone_indices.x, p4) * w.x; }
        if (w.y > 0.0) { sp = sp + apply_bone_pos(inp.bone_indices.y, p4) * w.y; }
        if (w.z > 0.0) { sp = sp + apply_bone_pos(inp.bone_indices.z, p4) * w.z; }
        if (w.w > 0.0) { sp = sp + apply_bone_pos(inp.bone_indices.w, p4) * w.w; }
    }
    let world_p = u_shadow.model * vec4<f32>(sp, 1.0);
    let clip = gl_to_rhi_clip(u_shadow.light_view_proj * world_p);
    var out: ShadowOut;
    out.clip_pos = clip;
    out.clip_zw = vec2<f32>(clip.z, clip.w);
    out.uv = inp.uv;
    out.alpha = inp.color.a;
    return out;
}

@fragment
fn fs_shadow_opaque(inp: ShadowOut) -> @location(0) vec4<f32> {
    let depth = clamp(inp.clip_zw.x / max(inp.clip_zw.y, 1e-5), 0.0, 1.0);
    return pack_depth24(depth);
}

@fragment
fn fs_shadow_alpha(inp: ShadowOut) -> @location(0) vec4<f32> {
    let tex = textureSample(u_tex, u_smp, inp.uv);
    let alpha = tex.a * inp.alpha;
    if (u_shadow.params.x > 0.0 && alpha < u_shadow.params.x) {
        discard;
    }
    let depth = clamp(inp.clip_zw.x / max(inp.clip_zw.y, 1e-5), 0.0, 1.0);
    return pack_depth24(depth);
}
