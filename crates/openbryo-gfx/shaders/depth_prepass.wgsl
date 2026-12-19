struct DepthFrameUniforms {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    // (max_depth = 2400.0, 0.0, 0.0, 0.0)
    params: vec4<f32>,
};

struct DepthDrawUniforms {
    model: mat4x4<f32>,
    // (sentinel_override: 0.0 normal | 1.0 viewmodel d=0, 0.0, 0.0, 0.0)
    params: vec4<f32>,
};

struct SkinBones {
    mats: array<vec4<f32>, 288>,
};

@group(0) @binding(0) var<uniform> u_frame: DepthFrameUniforms;
@group(0) @binding(1) var<uniform> u_draw: DepthDrawUniforms;
@group(0) @binding(2) var<uniform> u_bones: SkinBones;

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

struct DepthOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) view_n: vec3<f32>,
    @location(1) eye_z: f32,
};

struct SkinnedPosNrm {
    pos: vec3<f32>,
    normal: vec3<f32>,
};

fn gl_to_rhi_clip(clip_in: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(clip_in.x, clip_in.y, clip_in.z * 0.5 + clip_in.w * 0.5, clip_in.w);
}

fn apply_bone(idx: u32, pos4: vec4<f32>, nrm: vec3<f32>) -> SkinnedPosNrm {
    let b = min(idx, 95u) * 3u;
    let r0 = u_bones.mats[b];
    let r1 = u_bones.mats[b + 1u];
    let r2 = u_bones.mats[b + 2u];
    var out: SkinnedPosNrm;
    out.pos = vec3<f32>(dot(r0, pos4), dot(r1, pos4), dot(r2, pos4));
    out.normal = vec3<f32>(dot(r0.xyz, nrm), dot(r1.xyz, nrm), dot(r2.xyz, nrm));
    return out;
}

fn skin_vertex(pos: vec3<f32>, nrm: vec3<f32>, bi: vec4<u32>, bw: vec4<f32>) -> SkinnedPosNrm {
    let w_sum = bw.x + bw.y + bw.z + bw.w;
    if (w_sum <= 1e-4) {
        var passthrough: SkinnedPosNrm;
        passthrough.pos = pos;
        passthrough.normal = nrm;
        return passthrough;
    }
    let w = bw / w_sum;
    let p4 = vec4<f32>(pos, 1.0);
    var acc_p = vec3<f32>(0.0);
    var acc_n = vec3<f32>(0.0);
    if (w.x > 0.0) {
        let b0 = apply_bone(bi.x, p4, nrm);
        acc_p = acc_p + b0.pos * w.x;
        acc_n = acc_n + b0.normal * w.x;
    }
    if (w.y > 0.0) {
        let b1 = apply_bone(bi.y, p4, nrm);
        acc_p = acc_p + b1.pos * w.y;
        acc_n = acc_n + b1.normal * w.y;
    }
    if (w.z > 0.0) {
        let b2 = apply_bone(bi.z, p4, nrm);
        acc_p = acc_p + b2.pos * w.z;
        acc_n = acc_n + b2.normal * w.z;
    }
    if (w.w > 0.0) {
        let b3 = apply_bone(bi.w, p4, nrm);
        acc_p = acc_p + b3.pos * w.w;
        acc_n = acc_n + b3.normal * w.w;
    }
    let nlen = length(acc_n);
    var out: SkinnedPosNrm;
    out.pos = acc_p;
    out.normal = select(vec3<f32>(0.0, 0.0, 1.0), acc_n / max(nlen, 1e-6), nlen > 1e-6);
    return out;
}

fn project_depth_out(local_pos: vec3<f32>, local_nrm: vec3<f32>) -> DepthOut {
    let world_p = u_draw.model * vec4<f32>(local_pos, 1.0);
    let view_p = u_frame.view * world_p;
    let m3 = mat3x3<f32>(
        u_draw.model[0].xyz,
        u_draw.model[1].xyz,
        u_draw.model[2].xyz,
    );
    let v3 = mat3x3<f32>(
        u_frame.view[0].xyz,
        u_frame.view[1].xyz,
        u_frame.view[2].xyz,
    );
    var out: DepthOut;
    out.clip_pos = gl_to_rhi_clip(u_frame.view_proj * world_p);
    out.view_n = v3 * (m3 * local_nrm);
    out.eye_z = -view_p.z;
    return out;
}

@vertex
fn vs_static(inp: VertexIn) -> DepthOut {
    return project_depth_out(inp.pos, inp.normal);
}

@vertex
fn vs_skinned(inp: SkinnedVertexIn) -> DepthOut {
    let sk = skin_vertex(inp.pos, inp.normal, inp.bone_indices, inp.bone_weights);
    return project_depth_out(sk.pos, sk.normal);
}

@fragment
fn fs_depth_normal(inp: DepthOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    // 1st-person viewmodel sentinel (`d = 0.0`) suppresses SSAO halos on hands & firearms.
    if (u_draw.params.x > 0.5) {
        return vec4<f32>(0.0, 0.0, 0.5, 0.5);
    }
    let max_d = max(u_frame.params.x, 1.0);
    let d = clamp(inp.eye_z / max_d, 0.001, 0.994);
    let q = floor(d * 65535.0 + 0.5);
    let hi = floor(q / 256.0);
    let lo = q - hi * 256.0;

    let nlen = length(inp.view_n);
    var vn = select(vec3<f32>(0.0, 0.0, 1.0), inp.view_n / max(nlen, 1e-6), nlen > 1e-6);
    if (!front_facing) {
        vn = -vn;
    }
    // Octahedral 8+8-bit view-space normal packing into BA.
    let l1 = abs(vn.x) + abs(vn.y) + abs(vn.z);
    var oct = vn.xy / max(l1, 1e-5);
    if (vn.z < 0.0) {
        let sx = select(-1.0, 1.0, oct.x >= 0.0);
        let sy = select(-1.0, 1.0, oct.y >= 0.0);
        oct = vec2<f32>((1.0 - abs(oct.y)) * sx, (1.0 - abs(oct.x)) * sy);
    }
    let enc_n = clamp(oct * 0.5 + vec2<f32>(0.5), vec2<f32>(0.0), vec2<f32>(1.0));
    return vec4<f32>(hi / 255.0, lo / 255.0, enc_n.x, enc_n.y);
}
