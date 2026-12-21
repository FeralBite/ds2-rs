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
    _pad: u32,
    scale: vec2<f32>,
    scale2: vec2<f32>,
};

struct BonePaletteUniform {
    bones: array<mat4x4<f32>, 128>,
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
var<uniform> bone_palette: BonePaletteUniform;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(11) bone_indices: vec4<u32>,
    @location(12) bone_weights: vec4<f32>,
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
};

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

    let wsum = vert.bone_weights.x + vert.bone_weights.y + vert.bone_weights.z + vert.bone_weights.w;
    var skin: mat4x4<f32>;
    if (wsum > 0.00001) {
        let i0 = min(vert.bone_indices.x, 127u);
        let i1 = min(vert.bone_indices.y, 127u);
        let i2 = min(vert.bone_indices.z, 127u);
        let i3 = min(vert.bone_indices.w, 127u);
        let inv_w = 1.0 / wsum;
        skin = bone_palette.bones[i0] * (vert.bone_weights.x * inv_w)
             + bone_palette.bones[i1] * (vert.bone_weights.y * inv_w)
             + bone_palette.bones[i2] * (vert.bone_weights.z * inv_w)
             + bone_palette.bones[i3] * (vert.bone_weights.w * inv_w);
    } else {
        skin = mat4x4<f32>(
            vec4<f32>(1.0, 0.0, 0.0, 0.0),
            vec4<f32>(0.0, 1.0, 0.0, 0.0),
            vec4<f32>(0.0, 0.0, 1.0, 0.0),
            vec4<f32>(0.0, 0.0, 0.0, 1.0),
        );
    }

    let skinned_pos = skin * vec4<f32>(vert.position, 1.0);
    let skin_rot = mat3x3<f32>(skin[0].xyz, skin[1].xyz, skin[2].xyz);
    let skinned_normal = skin_rot * vert.normal;

    let world_pos = model * skinned_pos;
    var out: VertexOutput;
    out.clip_position = camera.view_proj * world_pos;
    out.world_normal = normalize(normal_mat * skinned_normal);
    out.uv0 = vert.uv0;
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
        let second = textureSample(diffuse_tex2, diffuse_sampler, in.uv0 * material.scale2);
        texel = mix(texel, second, vertex_alpha);
        opacity = 1.0;
    }
    if (material.alpha_cutoff > 0.0 && texel.a < material.alpha_cutoff) {
        discard;
    }

    let n = normalize(select(-in.world_normal, in.world_normal, front_facing));
    let sun_dir = normalize(lighting.sun_direction.xyz);
    let ndotl = max(dot(n, sun_dir), 0.0);
    let hemi = mix(lighting.ground_ambient.rgb, lighting.sky_ambient.rgb, n.y * 0.5 + 0.5);
    let lit = texel.rgb * in.color.rgb * (hemi + lighting.sun_color.rgb * lighting.sun_color.w * ndotl);
    return vec4<f32>(lit, select(1.0, texel.a * opacity, material.blended != 0u));
}
