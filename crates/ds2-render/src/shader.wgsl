struct CameraUniform {
    view_proj: mat4x4<f32>,
    eye_position: vec4<f32>,
};

struct LightingUniform {
    sun_direction: vec4<f32>,
    sun_color: vec4<f32>,
    sky_ambient: vec4<f32>,
    ground_ambient: vec4<f32>,
};

struct MaterialUniform {
    alpha_cutoff: f32,
    splat: u32,
    blended: u32,
    unlit: u32,
    scale: vec2<f32>,
    scale2: vec2<f32>,
};

struct GpuBone {
    matrix: mat4x4<f32>,
    rigid: mat2x4<f32>,
};

@group(0) @binding(0)
var<uniform> camera: CameraUniform;

@group(0) @binding(1)
var<uniform> lighting: LightingUniform;

@group(1) @binding(0)
var diffuse_tex: texture_2d<f32>;

@group(1) @binding(1)
var diffuse_sampler: sampler;

@group(1) @binding(2)
var<uniform> material: MaterialUniform;

@group(1) @binding(3)
var diffuse_tex2: texture_2d<f32>;

@group(2) @binding(0)
var<storage, read> bone_palette: array<GpuBone>;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(11) bone_indices: vec4<u32>,
    @location(12) bone_weights: vec4<f32>,
    @location(13) secondary_uv: vec2<f32>,
};

struct InstanceInput {
    @location(4) model_col0: vec4<f32>,
    @location(5) model_col1: vec4<f32>,
    @location(6) model_col2: vec4<f32>,
    @location(7) model_col3: vec4<f32>,
    @location(8) normal_col0: vec4<f32>,
    @location(9) normal_col1: vec4<f32>,
    @location(10) normal_col2: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
    @location(1) uv0: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) secondary_uv: vec2<f32>,
};

fn rotate_by(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}

@vertex
fn vs_main(vert: VertexInput, inst: InstanceInput) -> VertexOutput {
    let model = mat4x4<f32>(
        inst.model_col0,
        inst.model_col1,
        inst.model_col2,
        inst.model_col3,
    );
    let normal_mat = mat3x3<f32>(
        inst.normal_col0.xyz,
        inst.normal_col1.xyz,
        inst.normal_col2.xyz,
    );

    var skinned_pos = vec4<f32>(vert.position, 1.0);
    var skinned_normal = vert.normal;
    let weights = vert.bone_weights;
    let ids = min(vert.bone_indices, vec4<u32>(arrayLength(&bone_palette) - 1u));
    let total = dot(weights, vec4<f32>(1.0));
    if (weights.x == 1.0 && total == 1.0) {
        // Static geometry and single-bone vertices need no blending.
        let skin = bone_palette[ids.x].matrix;
        skinned_pos = skin * skinned_pos;
        skinned_normal = (skin * vec4<f32>(vert.normal, 0.0)).xyz;
    } else if (total > 0.00001) {
        // Align quaternion hemispheres with the strongest influence before blending.
        var major = 0u;
        for (var i = 1u; i < 4u; i++) {
            if (weights[i] > weights[major]) { major = i; }
        }
        let anchor = bone_palette[ids[major]].rigid[0];
        var real = vec4<f32>(0.0);
        var dual = vec4<f32>(0.0);
        var rigid_pose = true;
        for (var i = 0u; i < 4u; i++) {
            if (weights[i] > 0.0) {
                let dq = bone_palette[ids[i]].rigid;
                rigid_pose = rigid_pose && dot(dq[0], dq[0]) > 0.5;
                let w = select(weights[i], -weights[i], dot(anchor, dq[0]) < 0.0);
                real += dq[0] * w;
                dual += dq[1] * w;
            }
        }
        if (rigid_pose) {
            let inv_len = inverseSqrt(dot(real, real));
            let q = real * inv_len;
            let d = dual * inv_len;
            // Vector part of 2*d*conjugate(q). The parallel component cancels.
            let offset = 2.0 * (q.w*d.xyz - d.w*q.xyz + cross(q.xyz, d.xyz));
            skinned_pos = vec4<f32>(rotate_by(q, vert.position) + offset, 1.0);
            skinned_normal = rotate_by(q, vert.normal);
        } else {
            let w = weights / total;
            let skin = bone_palette[ids.x].matrix * w.x + bone_palette[ids.y].matrix * w.y
                     + bone_palette[ids.z].matrix * w.z + bone_palette[ids.w].matrix * w.w;
            skinned_pos = skin * skinned_pos;
            skinned_normal = (skin * vec4<f32>(vert.normal, 0.0)).xyz;
        }
    }
    let world_pos = model * skinned_pos;
    var out: VertexOutput;
    out.clip_position = camera.view_proj * world_pos;
    out.world_normal = normalize(normal_mat * skinned_normal);
    out.uv0 = vert.uv0;
    out.secondary_uv = vert.secondary_uv;
    out.color = vert.color;
    return out;
}

@fragment
fn fs_main(in: VertexOutput, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    var texel = textureSample(diffuse_tex, diffuse_sampler, in.uv0 * material.scale);
    // Vertex alpha is either the terrain weight or the translucent opacity.
    let vertex_alpha = clamp(in.color.a, 0.0, 1.0);
    var opacity = vertex_alpha;
    if (material.splat != 0u) {
        let second = textureSample(diffuse_tex2, diffuse_sampler, in.secondary_uv * material.scale2);
        texel = mix(texel, second, vertex_alpha);
        opacity = 1.0;
    }
    if (material.alpha_cutoff > 0.0 && texel.a < material.alpha_cutoff) {
        discard;
    }

    let albedo = texel.rgb * in.color.rgb;
    let alpha = select(1.0, texel.a * opacity, material.blended != 0u);
    if (material.unlit != 0u) {
        return vec4<f32>(albedo, alpha);
    }

    let n = normalize(select(-in.world_normal, in.world_normal, front_facing));
    let sun_dir = normalize(lighting.sun_direction.xyz);
    let ndotl = max(dot(n, sun_dir), 0.0);
    let hemi = mix(lighting.ground_ambient.rgb, lighting.sky_ambient.rgb, n.y * 0.5 + 0.5);
    let lit = albedo * (hemi + lighting.sun_color.rgb * lighting.sun_color.w * ndotl);
    return vec4<f32>(lit, alpha);
}
