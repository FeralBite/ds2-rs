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
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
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

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) color: vec4<f32>,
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

    let world_pos = model * vec4<f32>(vert.position, 1.0);
    var out: VertexOutput;
    out.clip_position = camera.view_proj * world_pos;
    out.world_normal = normalize(normal_mat * vert.normal);
    out.uv0 = vert.uv0;
    out.color = vert.color;
    return out;
}

@fragment
fn fs_main(in: VertexOutput, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let texel = textureSample(diffuse_tex, diffuse_sampler, in.uv0);
    if (material.alpha_cutoff > 0.0 && texel.a < material.alpha_cutoff) {
        discard;
    }

    let n = normalize(select(-in.world_normal, in.world_normal, front_facing));
    let sun_dir = normalize(lighting.sun_direction.xyz);
    let ndotl = max(dot(n, sun_dir), 0.0);
    let hemi = mix(lighting.ground_ambient.rgb, lighting.sky_ambient.rgb, n.y * 0.5 + 0.5);
    let lit = texel.rgb * in.color.rgb * (hemi + lighting.sun_color.rgb * lighting.sun_color.w * ndotl);
    return vec4<f32>(lit, 1.0);
}
