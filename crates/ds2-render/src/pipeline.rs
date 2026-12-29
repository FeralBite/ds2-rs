//! `wgpu` scene pipeline, GPU mesh/texture uploaders, and instanced draw submission.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use ds2_formats::{
    DdsImage, DdsPixelFormat, Flver2, FlverMaterial, FlverVertex, flver::normalized_diffuse_stem,
};
use glam::{Mat3, Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::{CameraUniform, DEPTH_FORMAT, RenderError, Renderer};

const DEBUG_LINE_WGSL: &str = r#"
struct CameraUniform {
    view_proj: mat4x4<f32>,
    eye_position: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> camera: CameraUniform;

struct LineVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct LineVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_line(in: LineVertexInput) -> LineVertexOutput {
    var out: LineVertexOutput;
    out.clip_position = camera.view_proj * vec4<f32>(in.position, 1.0);
    out.color = in.color;
    return out;
}

@vertex
fn vs_hud(in: LineVertexInput) -> LineVertexOutput {
    return LineVertexOutput(vec4<f32>(in.position, 1.0), in.color);
}

@fragment
fn fs_hud(in: LineVertexOutput) -> @location(0) vec4<f32> {
    if in.color.a >= 0.0 { return in.color; }
    let dimensions = vec2<f32>(textureDimensions(icon));
    return textureLoad(icon, vec2<i32>(in.color.xy * dimensions), 0);
}
@group(0) @binding(1) var icon: texture_2d<f32>;

@fragment
fn fs_line(in: LineVertexOutput) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

/// Axis-aligned bounding box rendered as a wireframe overlay when `F2` debug mode is enabled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DebugAabbInput {
    pub min: Vec3,
    pub max: Vec3,
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct DebugLineVertex {
    position: [f32; 3],
    color: [f32; 4],
}

/// Screen rectangles in normalized top-left coordinates.
#[derive(Default)]
pub struct Hud(Vec<DebugLineVertex>, Vec<(u32, u32)>);
fn hud_binding(
    renderer: &Renderer,
    pipeline: &ScenePipeline,
    view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    renderer
        .device()
        .create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("HUD image"),
            layout: &pipeline.hud_pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(view),
            }],
        })
}
impl Hud {
    /// Convert a pixel-space atlas slice to normalized UV origin and extent.
    pub fn sprite(
        &mut self,
        id: u32,
        rect: [f32; 4],
        [width, height]: [f32; 2],
        [x, y, w, h]: [f32; 4],
    ) {
        if w > 0. && h > 0. && x >= 0. && y >= 0. && x + w <= width && y + h <= height {
            self.image(id, rect, [x / width, y / height, w / width, h / height]);
        }
    }
    pub fn image(&mut self, id: u32, rect: [f32; 4], [u, v, w, h]: [f32; 4]) {
        let start = self.0.len();
        self.bar(rect, 1., [0.; 4]);
        // Negative alpha tags textured vertices. Solid rectangles reuse the
        // previous binding, preserving draw order without extra state changes.
        for (vertex, [x, y]) in self.0[start..].iter_mut().zip([
            [u, v],
            [u, v + h],
            [u + w, v],
            [u + w, v],
            [u, v + h],
            [u + w, v + h],
        ]) {
            vertex.color = [x, y, 0., -1.];
        }
        self.1.push((start as u32, id));
    }

    pub fn bar(&mut self, [x, y, w, h]: [f32; 4], fill: f32, color: [f32; 4]) {
        let fill = fill.clamp(0., 1.);
        if !fill.is_finite() || fill == 0. {
            return;
        }
        let l = x * 2. - 1.;
        let r = l + 2. * w * fill;
        let t = 1. - 2. * y;
        let b = t - 2. * h;
        self.0.extend(
            [[l, t], [l, b], [r, t], [r, t], [l, b], [r, b]].map(|[x, y]| DebugLineVertex {
                position: [x, y, 0.],
                color,
            }),
        );
    }
}

#[test]
fn hud_clamps_fill() {
    for (ratio, count, right) in [
        (-1., 0, 0.),
        (0., 0, 0.),
        (f32::NAN, 0, 0.),
        (0.5, 6, 0.),
        (1.5, 6, 1.),
    ] {
        let mut hud = Hud::default();
        hud.bar([0., 0., 1., 1.], ratio, [1.; 4]);
        assert_eq!(hud.0.len(), count);
        if count > 0 {
            assert_eq!(hud.0[5].position, [right, -1., 0.]);
        }
    }
}

impl DebugLineVertex {
    const ATTRIBUTES: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x4,
    ];

    fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

/// Default alpha-cutout threshold for `_alp` / `_edge` materials.
pub const DEFAULT_ALPHA_CUTOFF: f32 = 0.5;

/// One entry in the vertex shader's runtime-sized, read-only skinning palette.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuBone {
    pub matrix: [[f32; 4]; 4],
    // Real and dual xyzw. A zero real part selects matrix skinning for scaled poses.
    pub rigid: [[f32; 4]; 2],
}

impl From<Mat4> for GpuBone {
    fn from(src: Mat4) -> Self {
        let basis = Mat3::from_mat4(src);
        let rigid = if basis.determinant() > 0.
            && (basis.transpose() * basis).abs_diff_eq(Mat3::IDENTITY, 1e-4)
        {
            let q = glam::Quat::from_mat3(&basis).normalize();
            let t = glam::Quat::from_vec4(src.w_axis.truncate().extend(0.));
            [q.to_array(), ((t * q) * 0.5).to_array()]
        } else {
            [[0.; 4]; 2]
        };
        Self {
            matrix: src.to_cols_array_2d(),
            rigid,
        }
    }
}

/// Reserve every FLVER slot even when the first pose is empty. A storage
/// binding needs at least one entry, including for rigid geometry.
pub fn pack_palette(matrices: &[Mat4], slots: usize) -> Vec<GpuBone> {
    let mut palette: Vec<_> = matrices
        .iter()
        .take(slots)
        .copied()
        .map(GpuBone::from)
        .collect();
    palette.resize(slots.max(1), GpuBone::from(Mat4::IDENTITY));
    palette
}

/// Composes an attached weapon/shield world matrix from the character's world transform and a
/// `FLVER2` `Dummy` socket matrix in character-local space.
pub fn compose_attached_weapon_matrix(character_world: Mat4, socket_local: Mat4) -> Mat4 {
    character_world * socket_local
}

/// Packed GPU vertex matching `VertexInput` in `shader.wgsl` (88 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv0: [f32; 2],
    pub color: [f32; 4],
    pub bone_indices: [u32; 4],
    pub bone_weights: [f32; 4],
    pub secondary_uv: [f32; 2],
}

impl GpuVertex {
    const ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x3,
        2 => Float32x2,
        3 => Float32x4,
        11 => Uint32x4,
        12 => Float32x4,
        13 => Float32x2,
    ];

    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

/// Per-instance world and normal matrices matching `InstanceInput` in `shader.wgsl` (112 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct InstanceTransform {
    pub model_cols: [[f32; 4]; 4],
    pub normal_cols: [[f32; 4]; 3],
}

impl InstanceTransform {
    const ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
        4 => Float32x4,
        5 => Float32x4,
        6 => Float32x4,
        7 => Float32x4,
        8 => Float32x4,
        9 => Float32x4,
        10 => Float32x4,
    ];

    pub fn from_mat4(model: Mat4) -> Self {
        let upper = Mat3::from_mat4(model);
        let normal_mat = if upper.determinant().abs() > 1e-6 {
            upper.inverse().transpose()
        } else {
            upper
        };
        Self {
            model_cols: model.to_cols_array_2d(),
            normal_cols: [
                normal_mat.x_axis.extend(0.0).to_array(),
                normal_mat.y_axis.extend(0.0).to_array(),
                normal_mat.z_axis.extend(0.0).to_array(),
            ],
        }
    }

    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

/// Directional + hemisphere ambient lighting uniform (64 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct LightingUniform {
    pub sun_direction: [f32; 4],
    pub sun_color: [f32; 4],
    pub sky_ambient: [f32; 4],
    pub ground_ambient: [f32; 4],
}

impl Default for LightingUniform {
    fn default() -> Self {
        Self {
            // Warm Majula sunset key light
            sun_direction: [0.55, 0.45, -0.70, 0.0],
            sun_color: [1.0, 0.88, 0.72, 1.35],
            sky_ambient: [0.42, 0.46, 0.54, 1.0],
            ground_ambient: [0.22, 0.20, 0.18, 1.0],
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    alpha_cutoff: f32,
    splat: u32,
    blended: u32,
    unlit: u32,
    scales: [[f32; 2]; 2],
}

/// GPU-resident texture + view.
pub struct GpuTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub format: wgpu::TextureFormat,
}

/// Uploads a decoded [`DdsImage`] to the GPU, using native BCn when supported or software `RGBA8`
/// fallback otherwise.
pub fn upload_dds_texture(
    renderer: &Renderer,
    label: &str,
    dds: &DdsImage,
    srgb_diffuse: bool,
) -> Result<GpuTexture, RenderError> {
    let can_native_bc = dds.format.is_compressed()
        && renderer.supports_bc_compression()
        && dds.width >= 4
        && dds.height >= 4
        && dds.width.is_multiple_of(4)
        && dds.height.is_multiple_of(4);

    let base_extent = wgpu::Extent3d {
        width: dds.width.max(1),
        height: dds.height.max(1),
        depth_or_array_layers: 1,
    };

    if can_native_bc {
        let wgpu_format = native_bc_format(dds.format, srgb_diffuse);
        let max_mips = base_extent.max_mips(wgpu::TextureDimension::D2) as usize;
        let mip_count = dds.mips.len().clamp(1, max_mips) as u32;

        let texture = renderer.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: base_extent,
            mip_level_count: mip_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });

        let block_bytes = dds.format.block_bytes() as u32;
        for mip in dds.mips.iter().take(mip_count as usize) {
            let physical = base_extent
                .mip_level_size(mip.level, wgpu::TextureDimension::D2)
                .physical_size(wgpu_format);
            let blocks_x = (physical.width / 4).max(1);
            let blocks_y = (physical.height / 4).max(1);
            renderer.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: mip.level,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &mip.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(blocks_x * block_bytes),
                    rows_per_image: Some(blocks_y),
                },
                physical,
            );
        }

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        return Ok(GpuTexture {
            texture,
            view,
            format: wgpu_format,
        });
    }

    // Software RGBA8 fallback (for Backends::NOOP, non-4px-aligned BC textures, or uncompressed RGBA/BGRA)
    let wgpu_format = if srgb_diffuse {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    let max_mips = base_extent.max_mips(wgpu::TextureDimension::D2) as usize;
    let mip_count = dds.mips.len().clamp(1, max_mips) as u32;

    let texture = renderer.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: base_extent,
        mip_level_count: mip_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });

    for level in 0..mip_count as usize {
        let mip = &dds.mips[level];
        let rgba8 = dds.decode_mip_to_rgba8(level)?;
        let mip_extent = base_extent.mip_level_size(mip.level, wgpu::TextureDimension::D2);
        renderer.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: mip.level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba8,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(mip.width * 4),
                rows_per_image: Some(mip.height),
            },
            mip_extent,
        );
    }

    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Ok(GpuTexture {
        texture,
        view,
        format: wgpu_format,
    })
}

fn native_bc_format(format: DdsPixelFormat, srgb_diffuse: bool) -> wgpu::TextureFormat {
    match format {
        DdsPixelFormat::Bc1RgbaUnorm { srgb } => {
            if srgb || srgb_diffuse {
                wgpu::TextureFormat::Bc1RgbaUnormSrgb
            } else {
                wgpu::TextureFormat::Bc1RgbaUnorm
            }
        }
        DdsPixelFormat::Bc2RgbaUnorm { srgb } => {
            if srgb || srgb_diffuse {
                wgpu::TextureFormat::Bc2RgbaUnormSrgb
            } else {
                wgpu::TextureFormat::Bc2RgbaUnorm
            }
        }
        DdsPixelFormat::Bc3RgbaUnorm { srgb } => {
            if srgb || srgb_diffuse {
                wgpu::TextureFormat::Bc3RgbaUnormSrgb
            } else {
                wgpu::TextureFormat::Bc3RgbaUnorm
            }
        }
        DdsPixelFormat::Bc5RgUnorm => wgpu::TextureFormat::Bc5RgUnorm,
        DdsPixelFormat::Bc5RgSnorm => wgpu::TextureFormat::Bc5RgSnorm,
        DdsPixelFormat::Bc7RgbaUnorm { srgb } => {
            if srgb || srgb_diffuse {
                wgpu::TextureFormat::Bc7RgbaUnormSrgb
            } else {
                wgpu::TextureFormat::Bc7RgbaUnorm
            }
        }
        DdsPixelFormat::Rgba8Unorm { srgb } | DdsPixelFormat::Bgra8Unorm { srgb, .. } => {
            if srgb || srgb_diffuse {
                wgpu::TextureFormat::Rgba8UnormSrgb
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            }
        }
    }
}

fn fallback_textures(renderer: &Renderer) -> Vec<GpuTexture> {
    [255, 0]
        .map(|value| {
            let extent = wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            };
            let texture = renderer.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("ds2-fallback-tex"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                texture_binding_view_dimension: None,
                view_formats: &[],
            });
            let pixel = [value; 4];
            renderer.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &pixel,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(1),
                },
                extent,
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            GpuTexture {
                texture,
                view,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
            }
        })
        .into()
}

/// Shared `wgpu` render pipelines and bind group layouts for `FLVER2` scenes.
pub struct ScenePipeline {
    pub pipeline_culled: wgpu::RenderPipeline,
    pub pipeline_double_sided: wgpu::RenderPipeline,
    pub blended_culled: wgpu::RenderPipeline,
    pub blended_double_sided: wgpu::RenderPipeline,
    hud_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    pub debug_line_pipeline: wgpu::RenderPipeline,
    pub camera_buffer: wgpu::Buffer,
    pub lighting_buffer: wgpu::Buffer,
    pub global_bind_group: wgpu::BindGroup,
    pub material_bind_group_layout: wgpu::BindGroupLayout,
    pub bone_bind_group_layout: wgpu::BindGroupLayout,
    pub identity_bone_bind_group: wgpu::BindGroup,
    pub sampler: wgpu::Sampler,
}

impl ScenePipeline {
    /// Creates the WGSL shader module and culled / double-sided pipelines for `color_format`.
    pub fn new(renderer: &Renderer, color_format: wgpu::TextureFormat) -> Self {
        let device = renderer.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ds2-scene-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let global_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ds2-global-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let material_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("ds2-material-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });

        let bone_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("ds2-bone-bgl"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ds2-scene-pipeline-layout"),
            bind_group_layouts: &[
                Some(&global_layout),
                Some(&material_bind_group_layout),
                Some(&bone_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let make_pipeline = |label: &str, cull_mode: Option<wgpu::Face>, blended: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(GpuVertex::layout()), Some(InstanceTransform::layout())],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode,
                    unclipped_depth: false,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(!blended),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: color_format,
                        blend: Some(if blended {
                            wgpu::BlendState::ALPHA_BLENDING
                        } else {
                            wgpu::BlendState::REPLACE
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };

        let pipeline_culled =
            make_pipeline("ds2-scene-pipeline-culled", Some(wgpu::Face::Back), false);
        let pipeline_double_sided = make_pipeline("ds2-scene-pipeline-double-sided", None, false);
        let blended_culled = make_pipeline("ds2-blend-culled", Some(wgpu::Face::Back), true);
        let blended_double_sided = make_pipeline("ds2-blend-double-sided", None, true);

        let debug_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ds2-debug-line-shader"),
            source: wgpu::ShaderSource::Wgsl(DEBUG_LINE_WGSL.into()),
        });
        let debug_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("ds2-debug-line-pipeline-layout"),
                bind_group_layouts: &[Some(&global_layout)],
                immediate_size: 0,
            });
        let make_overlay = |depth: Option<wgpu::CompareFunction>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ds2-overlay-pipeline"),
                layout: depth.map(|_| &debug_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &debug_shader,
                    entry_point: Some(if depth.is_some() { "vs_line" } else { "vs_hud" }),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(DebugLineVertex::layout())],
                },
                primitive: wgpu::PrimitiveState {
                    topology: if depth.is_some() {
                        wgpu::PrimitiveTopology::LineList
                    } else {
                        wgpu::PrimitiveTopology::TriangleList
                    },
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    unclipped_depth: false,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil: depth.map(|compare| wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(compare),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &debug_shader,
                    entry_point: Some(if depth.is_some() { "fs_line" } else { "fs_hud" }),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: color_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };

        let debug_line_pipeline = make_overlay(Some(wgpu::CompareFunction::LessEqual));
        let overlay_pipeline = make_overlay(Some(wgpu::CompareFunction::Always));
        let hud_pipeline = make_overlay(None);
        let camera_init = CameraUniform::from_matrix(Mat4::IDENTITY, glam::Vec3::ZERO);
        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ds2-camera-uniform"),
            contents: bytemuck::bytes_of(&camera_init),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let lighting_init = LightingUniform::default();
        let lighting_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ds2-lighting-uniform"),
            contents: bytemuck::bytes_of(&lighting_init),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let global_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ds2-global-bg"),
            layout: &global_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lighting_buffer.as_entire_binding(),
                },
            ],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ds2-diffuse-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let identity_palette = GpuBone::from(Mat4::IDENTITY);
        let identity_bone_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ds2-identity-bones"),
            contents: bytemuck::bytes_of(&identity_palette),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let identity_bone_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ds2-identity-bone-bg"),
            layout: &bone_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: identity_bone_buffer.as_entire_binding(),
            }],
        });

        Self {
            pipeline_culled,
            pipeline_double_sided,
            blended_culled,
            blended_double_sided,
            debug_line_pipeline,
            overlay_pipeline,
            hud_pipeline,
            camera_buffer,
            lighting_buffer,
            global_bind_group,
            material_bind_group_layout,
            bone_bind_group_layout,
            identity_bone_bind_group,
            sampler,
        }
    }
}

struct GpuSubmesh {
    display_group: u8,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    material_bg_idx: usize,
    blended: bool,
    center: glam::Vec3,
    cull_backfaces: bool,
}

struct GpuModel {
    submeshes: Vec<GpuSubmesh>,
    instance_buffer: wgpu::Buffer,
    transforms: Vec<Mat4>,
}

struct GpuSkinnedPart {
    display_mask: u64,
    palette_index: usize,
    submeshes: Vec<GpuSubmesh>,
    bone_buffer: wgpu::Buffer,
    bone_bind_group: wgpu::BindGroup,
}

struct GpuAttachedItem {
    submeshes: Vec<GpuSubmesh>,
    instance_buffer: wgpu::Buffer,
}

struct GpuActor {
    _textures: Vec<GpuTexture>,
    materials: Vec<wgpu::BindGroup>,
    instance_buffer: wgpu::Buffer,
    parts: Vec<GpuSkinnedPart>,
    attached_items: Vec<GpuAttachedItem>,
}

/// CPU-side model + instances descriptor passed into [`GpuScene::upload`].
pub struct SceneModelInput<'a> {
    pub name: &'a str,
    pub flver: &'a Flver2,
    pub instances: &'a [Mat4],
}

/// CPU-side skinned mesh part (e.g. armor piece) bound to a bone palette.
pub struct SkinnedMeshInput<'a> {
    /// Linear multiplier for shared human skin only.
    pub skin_tint: [f32; 3],
    pub name: &'a str,
    pub flver: &'a Flver2,
    pub skin_matrices: &'a [Mat4],
}

/// CPU-side rigid item (e.g. right-hand weapon) attached to a `FLVER2` `Dummy` socket.
pub struct AttachedItemInput<'a> {
    pub name: &'a str,
    pub flver: &'a Flver2,
    pub world_matrix: Mat4,
}

/// GPU-resident scene containing uploaded textures, materials, meshes, and instanced transforms.
pub struct GpuScene {
    pipeline: ScenePipeline,
    _textures: Vec<GpuTexture>,
    material_bind_groups: Vec<wgpu::BindGroup>,
    models: Vec<GpuModel>,
    actors: std::collections::BTreeMap<usize, GpuActor>,
    overlay: Option<wgpu::Buffer>,
    overlay_count: u32,
    hud: Option<wgpu::Buffer>,
    hud_count: u32,
    hud_images: HashMap<u32, Option<wgpu::BindGroup>>,
    hud_batches: Vec<(u32, u32)>,
    debug_line_buffer: Option<wgpu::Buffer>,
    debug_line_vertex_count: u32,
    debug_wireframe_visible: bool,
}

impl GpuScene {
    /// Uploads decoded `FLVER2` models, `DdsImage` textures, and instance transforms to the GPU.
    pub fn upload<'a>(
        renderer: &Renderer,
        color_format: wgpu::TextureFormat,
        textures_by_stem: &HashMap<String, DdsImage>,
        models_input: &[SceneModelInput<'a>],
    ) -> Result<Self, RenderError> {
        let pipeline = ScenePipeline::new(renderer, color_format);
        let device = renderer.device();

        let mut gpu_textures = fallback_textures(renderer);
        let mut textures = TextureIndex::new(textures_by_stem, false);

        let mut material_bind_groups = Vec::new();
        let mut mat_bg_cache = HashMap::new();

        let mut models = Vec::new();
        for input in models_input {
            if input.instances.is_empty() {
                continue;
            }

            let submeshes = upload_flver_submeshes(
                renderer,
                &pipeline,
                input.name,
                input.flver,
                None,
                &mut textures,
                &mut gpu_textures,
                &mut material_bind_groups,
                &mut mat_bg_cache,
            )?;
            if submeshes.is_empty() {
                continue;
            }

            let inst_data: Vec<InstanceTransform> = input
                .instances
                .iter()
                .copied()
                .map(InstanceTransform::from_mat4)
                .collect();
            let instance_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(input.name),
                contents: bytemuck::cast_slice(&inst_data),
                usage: wgpu::BufferUsages::VERTEX,
            });

            models.push(GpuModel {
                submeshes,
                instance_buffer,
                transforms: input.instances.to_vec(),
            });
        }

        let white = hud_binding(renderer, &pipeline, &gpu_textures[0].view);
        Ok(Self {
            hud_images: HashMap::from([(0, Some(white))]),
            hud_batches: vec![],
            pipeline,
            _textures: gpu_textures,
            material_bind_groups,
            models,
            actors: Default::default(),
            overlay: None,
            overlay_count: 0,
            hud: None,
            hud_count: 0,
            debug_line_buffer: None,
            debug_line_vertex_count: 0,
            debug_wireframe_visible: false,
        })
    }

    pub fn has_actor(&self, id: usize) -> bool {
        self.actors.contains_key(&id)
    }

    pub fn remove_actor(&mut self, id: usize) -> bool {
        self.actors.remove(&id).is_some()
    }

    /// Uploads a skinned character (multiple armor/body parts) and rigidly attached items
    /// (weapons/shields) to render alongside static map geometry.
    pub fn set_actor(
        &mut self,
        id: usize,
        renderer: &Renderer,
        textures_by_stem: &HashMap<String, DdsImage>,
        character_world: Mat4,
        parts_input: &[SkinnedMeshInput<'_>],
        attached_input: &[AttachedItemInput<'_>],
    ) -> Result<(), RenderError> {
        let device = renderer.device();
        let mut textures = TextureIndex::new(textures_by_stem, true);
        textures.scope_armor(parts_input);
        let mut actor_textures = fallback_textures(renderer);
        let mut materials = Vec::new();
        let mut mat_bg_cache = HashMap::new();

        let inst_data = [InstanceTransform::from_mat4(character_world)];
        let instance_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ds2-actor-instance"),
            contents: bytemuck::cast_slice(&inst_data),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });

        let mut parts = Vec::with_capacity(parts_input.len());
        for (palette_index, part) in parts_input.iter().enumerate() {
            let submeshes = upload_flver_submeshes(
                renderer,
                &self.pipeline,
                part.name,
                part.flver,
                Some(part.skin_tint),
                &mut textures,
                &mut actor_textures,
                &mut materials,
                &mut mat_bg_cache,
            )?;
            if submeshes.is_empty() {
                continue;
            }
            let palette = pack_palette(
                part.skin_matrices,
                part.flver.bones.len().max(part.skin_matrices.len()),
            );
            let bone_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ds2-actor-bone-palette"),
                contents: bytemuck::cast_slice(&palette),
                usage: wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST,
            });
            let bone_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ds2-actor-bone-bg"),
                layout: &self.pipeline.bone_bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: bone_buffer.as_entire_binding(),
                }],
            });
            parts.push(GpuSkinnedPart {
                display_mask: u64::MAX,
                palette_index,
                submeshes,
                bone_buffer,
                bone_bind_group,
            });
        }

        let mut attached_items = Vec::with_capacity(attached_input.len());
        for item in attached_input {
            let submeshes = upload_flver_submeshes(
                renderer,
                &self.pipeline,
                item.name,
                item.flver,
                None,
                &mut textures,
                &mut actor_textures,
                &mut materials,
                &mut mat_bg_cache,
            )?;
            if submeshes.is_empty() {
                continue;
            }
            let item_inst = [InstanceTransform::from_mat4(item.world_matrix)];
            let item_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(item.name),
                contents: bytemuck::cast_slice(&item_inst),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            });
            attached_items.push(GpuAttachedItem {
                submeshes,
                instance_buffer: item_buf,
            });
        }

        self.actors.insert(
            id,
            GpuActor {
                _textures: actor_textures,
                materials,
                instance_buffer,
                parts,
                attached_items,
            },
        );
        Ok(())
    }

    pub fn set_actor_display_masks(&mut self, id: usize, masks: &[u64]) {
        if let Some(actor) = self.actors.get_mut(&id) {
            for part in &mut actor.parts {
                part.display_mask = masks.get(part.palette_index).copied().unwrap_or(u64::MAX);
            }
        }
    }

    /// Updates the character's world matrix, per-part bone palettes, and attached item
    /// world matrices without rebuilding GPU geometry buffers.
    pub fn update_actor(
        &self,
        id: usize,
        renderer: &Renderer,
        character_world: Mat4,
        part_palettes: &[&[Mat4]],
        attached_worlds: &[Mat4],
    ) {
        let Some(actor) = self.actors.get(&id) else {
            return;
        };
        let char_inst = InstanceTransform::from_mat4(character_world);
        renderer
            .queue()
            .write_buffer(&actor.instance_buffer, 0, bytemuck::bytes_of(&char_inst));
        // Upload skips empty parts, but the CPU palettes retain the original order.
        for part in &actor.parts {
            let mats = part_palettes
                .get(part.palette_index)
                .copied()
                .unwrap_or_default();
            let palette = pack_palette(
                mats,
                part.bone_buffer.size() as usize / size_of::<GpuBone>(),
            );
            renderer
                .queue()
                .write_buffer(&part.bone_buffer, 0, bytemuck::cast_slice(&palette));
        }
        for (item, &world) in actor.attached_items.iter().zip(attached_worlds.iter()) {
            let inst = InstanceTransform::from_mat4(world);
            renderer
                .queue()
                .write_buffer(&item.instance_buffer, 0, bytemuck::bytes_of(&inst));
        }
    }

    /// Returns the number of uploaded GPU models.
    pub fn model_count(&self) -> usize {
        self.models.len()
    }

    /// Uploads axis-aligned wireframe bounding boxes for `F2` collision debug visualization.
    pub fn set_debug_aabbs(&mut self, renderer: &Renderer, aabbs: &[DebugAabbInput]) {
        self.set_debug_geometry(renderer, aabbs, std::iter::empty());
    }
    pub fn set_debug_geometry(
        &mut self,
        renderer: &Renderer,
        aabbs: &[DebugAabbInput],
        triangles: impl Iterator<Item = [glam::Vec3; 3]>,
    ) {
        let mut verts = Vec::with_capacity(aabbs.len() * 24);
        for [a, b, c] in triangles {
            for p in [a, b, b, c, c, a] {
                verts.push(DebugLineVertex {
                    position: (p + glam::Vec3::Y * 0.04).to_array(),
                    color: [0.15, 0.75, 1., 1.],
                });
            }
        }
        for box_in in aabbs {
            let min = box_in.min;
            let max = box_in.max;
            if !min.is_finite() || !max.is_finite() {
                continue;
            }
            let c = [
                [min.x, min.y, min.z],
                [max.x, min.y, min.z],
                [max.x, min.y, max.z],
                [min.x, min.y, max.z],
                [min.x, max.y, min.z],
                [max.x, max.y, min.z],
                [max.x, max.y, max.z],
                [min.x, max.y, max.z],
            ];
            let edges = [
                (0, 1),
                (1, 2),
                (2, 3),
                (3, 0),
                (4, 5),
                (5, 6),
                (6, 7),
                (7, 4),
                (0, 4),
                (1, 5),
                (2, 6),
                (3, 7),
            ];
            for (a, b) in edges {
                verts.push(DebugLineVertex {
                    position: c[a],
                    color: box_in.color,
                });
                verts.push(DebugLineVertex {
                    position: c[b],
                    color: box_in.color,
                });
            }
        }
        if verts.is_empty() {
            self.debug_line_buffer = None;
            self.debug_line_vertex_count = 0;
            return;
        }
        let buf = renderer
            .device()
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ds2-debug-aabb-lines"),
                contents: bytemuck::cast_slice(&verts),
                usage: wgpu::BufferUsages::VERTEX,
            });
        self.debug_line_buffer = Some(buf);
        self.debug_line_vertex_count = verts.len() as u32;
    }

    /// Stream combat volumes independently of the static map wireframe.
    pub fn combat_overlay(
        &mut self,
        renderer: &Renderer,
        camera: &CameraUniform,
        lock: Option<Vec3>,
        capsules: &[([Vec3; 2], f32, [f32; 4])],
    ) {
        let mut vertices = Vec::new();
        let mut line = |a: Vec3, b: Vec3, color| {
            vertices.extend([a, b].map(|p| DebugLineVertex {
                position: p.to_array(),
                color,
            }))
        };
        let circle = |i: usize| (i as f32 * std::f32::consts::TAU / 32.).sin_cos();
        if self.debug_wireframe_visible {
            for &([a, b], r, color) in capsules {
                // A zero-radius capsule is a single debug segment.
                if r == 0. {
                    line(a, b, color);
                    continue;
                }
                let axis = (b - a).normalize_or(Vec3::Y);
                let (u, v) = axis.any_orthonormal_pair();
                for i in 0..32 {
                    let offset = |j| {
                        let (s, c) = circle(j);
                        (u * s + v * c) * r
                    };
                    for p in [a, b] {
                        line(p + offset(i), p + offset(i + 1), color);
                    }
                    if i % 8 == 0 {
                        line(a + offset(i), b + offset(i), color);
                    }
                    if i < 16 {
                        for (p, d) in [(a, -axis), (b, axis)] {
                            for side in [u, v] {
                                let arc = |j| {
                                    let (s, c) = circle(j);
                                    p + (side * c + d * s) * r
                                };
                                line(arc(i), arc(i + 1), color);
                            }
                        }
                    }
                }
            }
        }
        if let Some(chest) = lock {
            // Billboard at constant screen size, even at the lock break distance.
            let vp = Mat4::from_cols_array_2d(&camera.view_proj);
            let inverse = vp.inverse();
            let center = vp * chest.extend(1.);
            if center.w > 0. {
                let right = inverse.x_axis.truncate().normalize();
                let up = inverse.y_axis.truncate();
                for (radius, color) in [
                    (0.023, [0., 0., 0., 1.]),
                    (0.020, [1., 1., 1., 1.]),
                    (0.017, [1., 1., 1., 1.]),
                    (0.014, [0., 0., 0., 1.]),
                ] {
                    let point = |i| {
                        let (s, c) = circle(i);
                        chest + (right * up.length() * c + up * s) * radius * center.w
                    };
                    for i in 0..32 {
                        line(point(i), point(i + 1), color);
                    }
                }
            }
        }
        self.overlay_count = vertices.len() as u32;
        Self::upload_overlay(renderer, &mut self.overlay, &vertices);
    }

    pub fn cache_hud_image(
        &mut self,
        renderer: &Renderer,
        id: u32,
        load: impl FnOnce() -> Option<DdsImage>,
    ) -> bool {
        self.hud_images
            .entry(id)
            .or_insert_with(|| {
                let image = load()?;
                if image.width.max(image.height)
                    > renderer.device().limits().max_texture_dimension_2d
                    || image.array_layers != 1
                {
                    return None;
                }
                let gpu = upload_dds_texture(renderer, "HUD", &image, true).ok()?;
                Some(hud_binding(renderer, &self.pipeline, &gpu.view))
            })
            .is_some()
    }

    pub fn set_hud(&mut self, renderer: &Renderer, hud: &Hud) {
        self.hud_count = hud.0.len() as u32;
        self.hud_batches.clear();
        self.hud_batches.push((0, 0));
        self.hud_batches.extend_from_slice(&hud.1);
        self.hud_batches.push((self.hud_count, 0));
        Self::upload_overlay(renderer, &mut self.hud, &hud.0);
    }

    fn upload_overlay(
        renderer: &Renderer,
        buffer: &mut Option<wgpu::Buffer>,
        vertices: &[DebugLineVertex],
    ) {
        if vertices.is_empty() {
            return;
        }
        let bytes = bytemuck::cast_slice(vertices);
        if buffer
            .as_ref()
            .is_none_or(|b| b.size() < bytes.len() as u64)
        {
            *buffer = Some(renderer.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("overlay vertices"),
                size: bytes.len().next_power_of_two() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        renderer
            .queue()
            .write_buffer(buffer.as_ref().unwrap(), 0, bytes);
    }

    /// Shows or hides the uploaded debug wireframe bounding boxes.
    pub fn set_debug_wireframe_visible(&mut self, visible: bool) {
        self.debug_wireframe_visible = visible;
    }

    /// Returns whether the debug wireframe overlay is currently enabled.
    pub fn debug_wireframe_visible(&self) -> bool {
        self.debug_wireframe_visible
    }

    /// Renders the scene into arbitrary color and depth views (used for both windowed & headless).
    pub fn render_to_views(
        &self,
        renderer: &Renderer,
        color_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        camera: &CameraUniform,
    ) {
        renderer
            .queue()
            .write_buffer(&self.pipeline.camera_buffer, 0, bytemuck::bytes_of(camera));

        let mut encoder =
            renderer
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ds2-scene-encoder"),
                });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ds2-scene-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.16,
                            g: 0.18,
                            b: 0.24,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_bind_group(0, &self.pipeline.global_bind_group, &[]);
            // Finish all depth writers (including the actor) before translucent draws.
            for blended in [false, true] {
                let mut draw = |mask: u64,
                                subs: &[GpuSubmesh],
                                instances: &wgpu::Buffer,
                                range: std::ops::Range<u32>,
                                bones: &wgpu::BindGroup,
                                materials: &[wgpu::BindGroup]| {
                    for sub in subs
                        .iter()
                        .filter(|s| s.blended == blended && mask & (1 << s.display_group) != 0)
                    {
                        let pipe = match (blended, sub.cull_backfaces) {
                            (false, true) => &self.pipeline.pipeline_culled,
                            (false, false) => &self.pipeline.pipeline_double_sided,
                            (true, true) => &self.pipeline.blended_culled,
                            (true, false) => &self.pipeline.blended_double_sided,
                        };
                        pass.set_pipeline(pipe);
                        pass.set_bind_group(1, &materials[sub.material_bg_idx], &[]);
                        pass.set_bind_group(2, bones, &[]);
                        pass.set_vertex_buffer(1, instances.slice(..));
                        pass.set_vertex_buffer(0, sub.vertex_buffer.slice(..));
                        pass.set_index_buffer(
                            sub.index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                        pass.draw_indexed(0..sub.index_count, 0, range.clone());
                    }
                };
                let identity = &self.pipeline.identity_bone_bind_group;
                if blended {
                    let view_proj = Mat4::from_cols_array_2d(&camera.view_proj);
                    let mut draws = Vec::new();
                    for model in &self.models {
                        for sub in model.submeshes.iter().filter(|s| s.blended) {
                            for (i, transform) in model.transforms.iter().enumerate() {
                                let center = transform.transform_point3(sub.center);
                                let depth = (view_proj * center.extend(1.)).z;
                                draws.push((depth, sub, &model.instance_buffer, i as u32));
                            }
                        }
                    }
                    draws.sort_by(|a, b| b.0.total_cmp(&a.0));
                    for (_, sub, buffer, i) in draws {
                        draw(
                            u64::MAX,
                            std::slice::from_ref(sub),
                            buffer,
                            i..i + 1,
                            identity,
                            &self.material_bind_groups,
                        );
                    }
                } else {
                    for model in &self.models {
                        draw(
                            u64::MAX,
                            &model.submeshes,
                            &model.instance_buffer,
                            0..model.transforms.len() as u32,
                            identity,
                            &self.material_bind_groups,
                        );
                    }
                }
                for actor in self.actors.values() {
                    for part in &actor.parts {
                        draw(
                            part.display_mask,
                            &part.submeshes,
                            &actor.instance_buffer,
                            0..1,
                            &part.bone_bind_group,
                            &actor.materials,
                        );
                    }
                    for item in &actor.attached_items {
                        draw(
                            u64::MAX,
                            &item.submeshes,
                            &item.instance_buffer,
                            0..1,
                            identity,
                            &actor.materials,
                        );
                    }
                }
            }

            if self.debug_wireframe_visible
                && self.debug_line_vertex_count > 0
                && let Some(line_buf) = &self.debug_line_buffer
            {
                pass.set_pipeline(&self.pipeline.debug_line_pipeline);
                pass.set_bind_group(0, &self.pipeline.global_bind_group, &[]);
                pass.set_vertex_buffer(0, line_buf.slice(..));
                pass.draw(0..self.debug_line_vertex_count, 0..1);
            }
            if self.overlay_count > 0
                && let Some(buffer) = &self.overlay
            {
                pass.set_pipeline(&self.pipeline.overlay_pipeline);
                pass.set_bind_group(0, &self.pipeline.global_bind_group, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..self.overlay_count, 0..1);
            }
        }

        if self.hud_count > 0
            && let Some(buffer) = &self.hud
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ds2-hud"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline.hud_pipeline);
            pass.set_vertex_buffer(0, buffer.slice(..));
            for pair in self.hud_batches.windows(2) {
                let (start, id) = pair[0];
                if let Some(Some(binding)) = self.hud_images.get(&id) {
                    pass.set_bind_group(0, binding, &[]);
                    pass.draw(start..pair[1].0, 0..1);
                }
            }
        }
        renderer.queue().submit(Some(encoder.finish()));
    }

    /// Acquires the next swapchain frame from `renderer`, draws the scene, and presents it.
    pub fn render_surface_frame(
        &self,
        renderer: &mut Renderer,
        camera: &CameraUniform,
    ) -> Result<bool, RenderError> {
        let Some((surface, depth_view)) = renderer.surface_and_depth_view() else {
            return Err(RenderError::UnsupportedSurface);
        };

        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                if let Some((w, h)) = renderer.surface_size() {
                    renderer.resize(w, h);
                }
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => {
                return Ok(false);
            }
        };

        let color_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.render_to_views(renderer, &color_view, depth_view, camera);
        renderer.queue().present(frame);
        Ok(true)
    }
}

/// A sculpted face can contain both baked face and shared scalp submeshes.
pub fn uses_shared_skin(mat: &FlverMaterial) -> bool {
    let shader = mat.mtd_path.rsplit(['/', '\\']).next().unwrap_or_default();
    shader.to_ascii_lowercase().starts_with("human[skin]")
        && mat
            .diffuse_texture_stem()
            .is_some_and(|stem| !stem.starts_with("fc_"))
}

pub fn material_skin_tint(mat: &FlverMaterial, tint: [f32; 3]) -> [f32; 3] {
    if uses_shared_skin(mat) { tint } else { [1.; 3] }
}

#[allow(clippy::too_many_arguments)]
fn upload_flver_submeshes(
    renderer: &Renderer,
    pipeline: &ScenePipeline,
    label: &str,
    flver: &Flver2,
    skinned_tint: Option<[f32; 3]>,
    textures: &mut TextureIndex<'_>,
    gpu_textures: &mut Vec<GpuTexture>,
    material_bind_groups: &mut Vec<wgpu::BindGroup>,
    mat_bg_cache: &mut HashMap<MaterialKey, usize>,
) -> Result<Vec<GpuSubmesh>, RenderError> {
    let device = renderer.device();
    let skinned = skinned_tint.is_some();
    let mut submeshes = Vec::new();
    for mesh in &flver.meshes {
        if mesh.vertices.is_empty() {
            continue;
        }
        let mat = flver.materials.get(mesh.material_index);
        let (mode, unlit) = material_properties(mat);
        let primary = textures.upload(
            renderer,
            gpu_textures,
            label,
            mat.and_then(|m| m.diffuse_layer(false)),
        )?;
        let secondary = if !skinned && primary.is_some() {
            textures.upload(
                renderer,
                gpu_textures,
                label,
                mat.and_then(|m| m.diffuse_layer(true)),
            )?
        } else {
            None
        };
        // Index zero is reserved exclusively for the generated neutral texture.
        let primary = primary.unwrap_or(Layer {
            index: usize::from(mode != AlphaMode::Opaque),
            scale: [1.0f32.to_bits(); 2],
        });
        let key = MaterialKey {
            primary,
            secondary,
            mode,
            unlit,
        };
        let material_bg_idx = get_or_create_material_bg(
            device,
            pipeline,
            gpu_textures,
            key,
            material_bind_groups,
            mat_bg_cache,
        );

        let has_base_lod = mesh.face_sets.iter().any(|fs| fs.is_base_lod());
        let mut culled_indices = Vec::new();
        let mut double_sided_indices = Vec::new();
        for fs in &mesh.face_sets {
            if has_base_lod && !fs.is_base_lod() {
                continue;
            }
            if fs.cull_backfaces {
                culled_indices.extend_from_slice(&fs.indices);
            } else {
                double_sided_indices.extend_from_slice(&fs.indices);
            }
        }
        if culled_indices.is_empty() && double_sided_indices.is_empty() {
            continue;
        }

        // Fold the constant linear factor into the existing per-actor vertex
        // colors. No texture copies or changes to shared FLVER vertices.
        let tint = skinned_tint
            .zip(mat)
            .map_or([1.; 3], |(t, m)| material_skin_tint(m, t));
        let tint = Vec3::from_array(tint).extend(1.);
        let secondary_uv = secondary_uv_mapper(mat.filter(|_| secondary.is_some()));
        let gpu_verts: Vec<GpuVertex> = mesh
            .vertices
            .iter()
            .map(|v| {
                let (bone_indices, bone_weights) = if skinned {
                    let (idx16, w) = mesh.resolve_vertex_skinning(v);
                    (
                        [
                            u32::from(idx16[0]),
                            u32::from(idx16[1]),
                            u32::from(idx16[2]),
                            u32::from(idx16[3]),
                        ],
                        w,
                    )
                } else {
                    ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
                };
                GpuVertex {
                    position: v.position.to_array(),
                    normal: v.normal.to_array(),
                    uv0: v.uv0.to_array(),
                    secondary_uv: secondary_uv(v),
                    color: (v.color * tint).to_array(),
                    bone_indices,
                    bone_weights,
                }
            })
            .collect();

        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(&gpu_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });

        for (cull_backfaces, indices) in [(true, culled_indices), (false, double_sided_indices)] {
            if indices.is_empty() {
                continue;
            }
            let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            submeshes.push(GpuSubmesh {
                display_group: mat.map_or(0, FlverMaterial::effective_display_group),
                vertex_buffer: vertex_buffer.clone(),
                index_buffer,
                index_count: indices.len() as u32,
                material_bg_idx,
                blended: mode == AlphaMode::Blend,
                center: if mode == AlphaMode::Blend {
                    mesh.vertices.iter().map(|v| v.position).sum::<glam::Vec3>()
                        / mesh.vertices.len() as f32
                } else {
                    glam::Vec3::ZERO
                },
                cull_backfaces,
            });
        }
    }
    Ok(submeshes)
}

fn get_or_create_material_bg(
    device: &wgpu::Device,
    pipeline: &ScenePipeline,
    textures: &[GpuTexture],
    key: MaterialKey,
    material_bind_groups: &mut Vec<wgpu::BindGroup>,
    mat_bg_cache: &mut HashMap<MaterialKey, usize>,
) -> usize {
    if let Some(&existing) = mat_bg_cache.get(&key) {
        return existing;
    }
    let mat_uniform = key.uniform();
    let mat_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("ds2-material-uniform"),
        contents: bytemuck::bytes_of(&mat_uniform),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ds2-material-bg"),
        layout: &pipeline.material_bind_group_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&textures[key.primary.index].view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(
                    &textures[key.secondary.unwrap_or(key.primary).index].view,
                ),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&pipeline.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: mat_buf.as_entire_binding(),
            },
        ],
    });
    let idx = material_bind_groups.len();
    material_bind_groups.push(bg);
    mat_bg_cache.insert(key, idx);
    idx
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum AlphaMode {
    Opaque,
    Cutout,
    Blend,
}

// Majula m0990 maps its panorama and overlay independently. At the pole
// only UV1 is continuous across the panorama seam. Terrain shares UV0.
fn secondary_uv_mapper(mat: Option<&FlverMaterial>) -> impl Fn(&FlverVertex) -> [f32; 2] {
    let use_uv1 = mat
        .and_then(|m| m.mtd_path.rsplit(['/', '\\']).next())
        .is_some_and(|file| file.eq_ignore_ascii_case("NoLit[D][M].mtd"));
    move |v| if use_uv1 { v.uv1 } else { v.uv0 }.to_array()
}

fn material_properties(mat: Option<&FlverMaterial>) -> (AlphaMode, bool) {
    let Some(mat) = mat else {
        return (AlphaMode::Opaque, false);
    };
    let file = mat
        .mtd_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let name = mat.name.to_ascii_lowercase();
    // Majula m0990 clouds (kumo_04_d) and m1620 fog use generic material
    // names. Keep the distinct NoLit[D]_Alp_1bit horizon silhouettes cut out.
    let unlit = file.starts_with("nolit[")
        || [&file, &name]
            .iter()
            .any(|s| s.starts_with("sky_") || s.contains("skybox") || s.contains("cloud"));
    let mode = if file.contains("_add")
        || (file.contains("_alp") && !file.contains("_1bit"))
        || [&file, &name].iter().any(|s| {
            s.contains("cloud")
                || s.contains("skybox")
                || s.contains("_trans")
                || s.contains("alpha_blend")
                || s.contains("translucent")
                || s.contains("alphablend")
                || s.contains("_alp_blend")
                || s.contains("transparent")
        }) {
        AlphaMode::Blend
    } else if mat.uses_alpha_cutout() {
        AlphaMode::Cutout
    } else {
        AlphaMode::Opaque
    };
    (mode, unlit)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Layer {
    index: usize,
    // Hash exact uniform bits so different tiling cannot share a bind group.
    scale: [u32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MaterialKey {
    primary: Layer,
    secondary: Option<Layer>,
    mode: AlphaMode,
    unlit: bool,
}

impl MaterialKey {
    fn uniform(self) -> MaterialUniform {
        MaterialUniform {
            alpha_cutoff: if self.mode == AlphaMode::Cutout {
                DEFAULT_ALPHA_CUTOFF
            } else {
                0.0
            },
            splat: self.secondary.is_some() as u32,
            blended: (self.mode == AlphaMode::Blend) as u32,
            unlit: self.unlit as u32,
            scales: [
                self.primary.scale.map(f32::from_bits),
                self.secondary
                    .unwrap_or(self.primary)
                    .scale
                    .map(f32::from_bits),
            ],
        }
    }
}

fn armor_part(path: &str) -> Option<&'static str> {
    path.rsplit(['/', '\\']).find_map(|segment| {
        let prefix = segment.split(['_', '.']).next()?;
        if prefix.eq_ignore_ascii_case("fc") {
            return Some("fg");
        }
        ["hd", "bd", "am", "lg", "fg"]
            .into_iter()
            .find(|p| prefix.eq_ignore_ascii_case(p))
    })
}

struct TextureSource<'a> {
    dds: &'a DdsImage,
    uploaded: Option<usize>,
}

/// Uses the same scope and material rules as actor upload, without a GPU.
pub fn unresolved_actor_diffuses(
    parts: &[SkinnedMeshInput<'_>],
    textures: &HashMap<String, DdsImage>,
) -> Vec<String> {
    let mut index = TextureIndex::new(textures, true);
    index.scope_armor(parts);
    let mut missing = vec![];
    for part in parts {
        for mat in &part.flver.materials {
            if material_properties(Some(mat)).0 != AlphaMode::Blend
                && mat
                    .diffuse_texture_stem()
                    .is_none_or(|stem| index.resolve(part.name, stem).is_none())
            {
                missing.push(format!(
                    "{}: {:?} {}",
                    part.name,
                    mat.diffuse_texture_stem(),
                    mat.mtd_path
                ));
            }
        }
    }
    missing
}

type TextureKey = (Option<&'static str>, String);
struct TextureIndex<'a> {
    // Multiple entries with the same normalized name in one scope are ambiguous.
    entries: HashMap<TextureKey, Option<usize>>,
    prefixes: HashMap<TextureKey, Option<usize>>,
    sources: Vec<TextureSource<'a>>,
    player: bool,
}

impl<'a> TextureIndex<'a> {
    fn new(textures: &'a HashMap<String, DdsImage>, player: bool) -> Self {
        let mut entries = HashMap::new();
        let mut prefixes = HashMap::new();
        let mut sources = Vec::new();
        for (path, dds) in textures {
            let Some(stem) = normalized_diffuse_stem(path) else {
                continue;
            };
            let part = if player {
                armor_part(path.trim())
            } else {
                None
            };
            let index = sources.len();
            sources.push(TextureSource {
                dds,
                uploaded: None,
            });
            for scope in std::iter::once(None).chain(part.map(Some)) {
                entries
                    .entry((scope, stem.clone()))
                    .and_modify(|e| *e = None)
                    .or_insert(Some(index));
                // Dotted TPF variants may share a base name. Only accept a unique match.
                if player && let Some((prefix, _)) = stem.split_once('.') {
                    prefixes
                        .entry((scope, prefix.to_owned()))
                        .and_modify(|e| *e = None)
                        .or_insert(Some(index));
                }
            }
        }
        Self {
            entries,
            prefixes,
            sources,
            player,
        }
    }

    // The app can flatten multiple TPFs into one map. Assign a bare stem only
    // when a single armor part needs it. Never guess which duplicate survived.
    fn scope_armor(&mut self, parts: &[SkinnedMeshInput<'_>]) {
        let mut owners = HashMap::new();
        for part in parts {
            let Some(scope) = armor_part(part.name) else {
                continue;
            };
            for stem in part
                .flver
                .materials
                .iter()
                .filter_map(FlverMaterial::diffuse_texture_stem)
            {
                if armor_part(&stem).is_some()
                    || self.entries.contains_key(&(Some(scope), stem.clone()))
                {
                    continue;
                }
                owners
                    .entry(stem)
                    .and_modify(|owner| {
                        if *owner != Some(scope) {
                            *owner = None;
                        }
                    })
                    .or_insert(Some(scope));
            }
        }
        for (stem, owner) in owners {
            if owner.is_none() {
                self.entries.remove(&(None, stem));
            }
        }
    }

    fn resolve(&mut self, label: &str, stem: String) -> Option<&mut TextureSource<'a>> {
        let part = self.player.then(|| armor_part(label)).flatten();
        let lower = stem.to_ascii_lowercase();
        let lookup = |scope| {
            let key = (scope, lower.clone());
            self.entries
                .get(&key)
                .or_else(|| self.prefixes.get(&key))
                .copied()
        };
        let index = lookup(part).or_else(|| lookup(None))??;
        self.sources.get_mut(index)
    }

    fn upload(
        &mut self,
        renderer: &Renderer,
        textures: &mut Vec<GpuTexture>,
        label: &str,
        layer: Option<(String, glam::Vec2)>,
    ) -> Result<Option<Layer>, RenderError> {
        let Some((stem, scale)) = layer else {
            return Ok(None);
        };
        let player = self.player;
        let Some(source) = self.resolve(label, stem.clone()) else {
            return Ok(None);
        };
        let index = if let Some(index) = source.uploaded {
            index
        } else {
            // A failed material must not prevent the other parts of a live
            // actor from loading. Index zero is the neutral fallback.
            if source.dds.width.max(source.dds.height)
                > renderer.device().limits().max_texture_dimension_2d
            {
                println!("[warn] failed to load model {label}: oversized texture {stem}");
                return Ok(None);
            }
            let texture = match upload_dds_texture(renderer, &stem, source.dds, true) {
                Ok(texture) => texture,
                Err(error) if player => {
                    println!("[warn] failed to load model {label}: {stem} {error}");
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
            let index = textures.len();
            textures.push(texture);
            source.uploaded = Some(index);
            index
        };
        Ok(Some(Layer {
            index,
            scale: scale.to_array().map(f32::to_bits),
        }))
    }
}

impl Hud {
    /// Five columns of seven pixels per glyph. Batch contiguous runs into quads.
    pub fn text(&mut self, origin: [f32; 2], pixel: [f32; 2], text: &str, color: [f32; 4]) {
        for (i, ch) in text.chars().enumerate() {
            let columns = match ch.to_ascii_uppercase() {
                'A' => [126, 9, 9, 9, 126],
                'B' => [127, 73, 73, 73, 54],
                'C' => [62, 65, 65, 65, 34],
                'D' => [127, 65, 65, 34, 28],
                'E' => [127, 73, 73, 73, 65],
                'F' => [127, 9, 9, 9, 1],
                'G' => [62, 65, 73, 73, 122],
                'H' => [127, 8, 8, 8, 127],
                'I' => [0, 65, 127, 65, 0],
                'J' => [32, 64, 65, 63, 1],
                'K' => [127, 8, 20, 34, 65],
                'L' => [127, 64, 64, 64, 64],
                'M' => [127, 2, 12, 2, 127],
                'N' => [127, 4, 8, 16, 127],
                'O' => [62, 65, 65, 65, 62],
                'P' => [127, 9, 9, 9, 6],
                'Q' => [62, 65, 81, 33, 94],
                'R' => [127, 9, 25, 41, 70],
                'S' => [38, 73, 73, 73, 50],
                'T' => [1, 1, 127, 1, 1],
                'U' => [63, 64, 64, 64, 63],
                'V' => [31, 32, 64, 32, 31],
                'W' => [127, 32, 24, 32, 127],
                'X' => [99, 20, 8, 20, 99],
                'Y' => [3, 4, 120, 4, 3],
                'Z' => [97, 81, 73, 69, 67],
                '0' => [62, 81, 73, 69, 62],
                '1' => [0, 66, 127, 64, 0],
                '2' => [98, 81, 73, 73, 70],
                '3' => [34, 65, 73, 73, 54],
                '4' => [24, 20, 18, 127, 16],
                '5' => [39, 69, 69, 69, 57],
                '6' => [62, 73, 73, 73, 50],
                '7' => [1, 113, 9, 5, 3],
                '8' => [54, 73, 73, 73, 54],
                '9' => [38, 73, 73, 73, 62],
                ' ' => continue,
                '.' => [0, 96, 96, 0, 0],
                ',' => [0, 64, 48, 0, 0],
                ':' => [0, 54, 54, 0, 0],
                '-' | '–' | '—' => [8; 5],
                '/' => [32, 16, 8, 4, 2],
                '%' => [35, 19, 8, 100, 98],
                '+' => [8, 8, 62, 8, 8],
                '>' => [0, 65, 34, 20, 8],
                '(' | '[' => [0, 28, 34, 65, 0],
                ')' | ']' => [0, 65, 34, 28, 0],
                '\'' | '’' => [0, 0, 3, 0, 0],
                '"' => [0, 3, 0, 3, 0],
                '!' => [0, 0, 95, 0, 0],
                _ => [2, 1, 89, 5, 2],
            };
            for (x, bits) in columns.into_iter().enumerate() {
                let mut y = 0;
                while y < 7 {
                    if bits & (1 << y) == 0 {
                        y += 1;
                        continue;
                    }
                    let start = y;
                    while y < 7 && bits & (1 << y) != 0 {
                        y += 1;
                    }
                    self.bar(
                        [
                            origin[0] + (i * 6 + x) as f32 * pixel[0],
                            origin[1] + start as f32 * pixel[1],
                            pixel[0],
                            (y - start) as f32 * pixel[1],
                        ],
                        1.,
                        color,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::synthetic_bc1_dds_4x4;

    #[test]
    fn actors_keep_independent_gpu_palettes() {
        let renderer = Renderer::new_headless(true).unwrap();
        let mut scene = GpuScene::upload(
            &renderer,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &HashMap::new(),
            &[],
        )
        .unwrap();
        let mut body = crate::tests::synthetic_map();
        // Exercise slots beyond the old fixed uniform and start without a pose.
        body.bones.resize(257, body.bones[0].clone());
        body.header.bone_count = body.bones.len() as _;
        let parts = [SkinnedMeshInput {
            skin_tint: [1.; 3],
            name: "body",
            flver: &body,
            skin_matrices: &[],
        }];
        for id in 0..2 {
            scene
                .set_actor(id, &renderer, &HashMap::new(), Mat4::IDENTITY, &parts, &[])
                .unwrap();
        }
        let transforms = [Mat4::from_translation(Vec3::X), Mat4::from_rotation_y(1.)];
        for (id, m) in transforms.iter().enumerate() {
            let mut pose = vec![Mat4::IDENTITY; body.bones.len()];
            *pose.last_mut().unwrap() = *m;
            scene.update_actor(id, &renderer, *m, &[&pose], &[]);
        }
        let device = renderer.device();
        let size = (body.bones.len() * size_of::<GpuBone>()) as u64;
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size * 2,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        for id in 0..2 {
            encoder.copy_buffer_to_buffer(
                &scene.actors[&id].parts[0].bone_buffer,
                0,
                &read,
                id as u64 * size,
                size,
            );
        }
        renderer.queue().submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = read.slice(..).get_mapped_range().unwrap();
        for (data, m) in bytes.chunks_exact(size as usize).zip(transforms) {
            let entries: &[GpuBone] = bytemuck::cast_slice(data);
            assert_eq!(entries[127].matrix, Mat4::IDENTITY.to_cols_array_2d());
            assert_eq!(entries.last().unwrap().matrix, m.to_cols_array_2d());
            assert_eq!(entries.last().unwrap().rigid, GpuBone::from(m).rigid);
        }
    }

    #[test]
    fn skipped_part_does_not_shift_bone_uniforms() {
        let renderer = Renderer::new_headless(true).unwrap();
        let textures = HashMap::new();
        let mut scene = GpuScene::upload(
            &renderer,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &textures,
            &[],
        )
        .unwrap();
        let mut body = crate::tests::synthetic_map();
        body.materials[0].display_mask = Some(63);
        let mut empty = body.clone();
        empty.meshes.clear();
        let parts = [("empty", &empty), ("body", &body)].map(|(name, flver)| SkinnedMeshInput {
            skin_tint: [1.; 3],
            name,
            flver,
            skin_matrices: &[],
        });
        scene
            .set_actor(0, &renderer, &textures, Mat4::IDENTITY, &parts, &[])
            .unwrap();
        scene.set_actor_display_masks(0, &[0, 1 << 63]);
        let uploaded = &scene.actors[&0].parts;
        assert_eq!(uploaded.len(), 1);
        assert_eq!(uploaded[0].palette_index, 1);
        assert_eq!(uploaded[0].display_mask, 1 << 63);
        assert_eq!(uploaded[0].submeshes[0].display_group, 63);
        scene.set_actor_display_masks(0, &[]);
        assert_eq!(scene.actors[&0].parts[0].display_mask, u64::MAX);
    }

    #[test]
    fn texture_index_scopes_armor_and_requires_exact_stems() {
        let sources = [
            "hd_1010/cloth.dds",
            "BD_1010\\CLOTH.DDS",
            "am_1010_d",
            "fg_1001_m.tpf/Cloth.dds",
            "lg_1100_m.tpf/cloth.dds",
            "Candle_N",
            "candle_s",
            "props/CANDLE_D.dds",
        ]
        .map(|name| (name.into(), synthetic_bc1_dds_4x4()))
        .into();
        let mut index = TextureIndex::new(&sources, true);
        for (label, path) in [
            ("FG_1001_m.flv", "fg_1001_m.tpf/Cloth.dds"),
            ("lg_1100_m.flv", "lg_1100_m.tpf/cloth.dds"),
            ("HD_1010_m.flv", "hd_1010/cloth.dds"),
            ("bd_1010_m.flv", "BD_1010\\CLOTH.DDS"),
        ] {
            let source = index.resolve(label, "cloth".into()).unwrap();
            assert!(std::ptr::eq(source.dds, &sources[path]));
        }
        assert!(index.resolve("am_1010_m.flv", "cloth".into()).is_none());
        assert!(index.resolve("lg_1010_m.flv", "am_1010_d".into()).is_some());
        let mut map = TextureIndex::new(&sources, false);
        for miss in ["candle", "candle_n", "candle_s", "cloth", "missing"] {
            assert!(map.resolve("prop", miss.into()).is_none());
        }
        assert!(map.resolve("prop", "candle_d".into()).is_some());
    }

    #[test]
    fn majula_zenith_clouds_share_one_uv_across_the_panorama_seam() {
        let mut map = crate::tests::synthetic_map();
        let mat = &mut map.materials[0];
        mat.mtd_path = r"common\NoLit[D][M].mtd".into();
        let overlay = secondary_uv_mapper(Some(mat));
        // Packed coordinates of coincident m0990 cap vertices.
        for u in [-4229.0, -130.0] {
            let pole = FlverVertex {
                uv0: glam::Vec2::new(u, 1.0) / 2048.0,
                uv1: glam::Vec2::new(1022.0, 1044.0) / 2048.0,
                ..Default::default()
            };
            assert_eq!(overlay(&pole), [0.49902344, 0.5097656]);
        }
    }

    #[test]
    fn terrain_secondary_layer_keeps_primary_uv_even_with_a_second_channel() {
        let map = crate::tests::synthetic_map();
        let vertex = FlverVertex {
            uv0: glam::Vec2::new(-0.25, 1.5),
            uv1: glam::Vec2::new(0.5, 0.125),
            ..Default::default()
        };
        assert_eq!(
            secondary_uv_mapper(Some(&map.materials[0]))(&vertex),
            [-0.25, 1.5]
        );
    }

    #[test]
    fn majula_clouds_blend_but_horizon_stays_masked() {
        let mut map = crate::tests::synthetic_map();
        let mat = &mut map.materials[0];
        mat.name = "Material #7".into();
        mat.mtd_path = r"common\NoLit[D]_Alp.mtd".into();
        mat.textures[0].path = "kumo_04_d.tga".into();
        assert_eq!(material_properties(Some(mat)), (AlphaMode::Blend, true));
        mat.mtd_path = "NoLit[D]_Alp_1bit.mtd".into();
        assert_eq!(material_properties(Some(mat)), (AlphaMode::Cutout, true));
        for file in ["NoLit[D].mtd", "NoLit[D][M].mtd"] {
            mat.mtd_path = file.into();
            assert_eq!(material_properties(Some(mat)), (AlphaMode::Opaque, true));
        }
    }

    #[test]
    fn bespoke_resolves_unscoped_diffuses() {
        let stems = ["bd_custom_1_d", "fc_custom_d", "hr_custom_d", "wp_custom_d"];
        let mut sources = HashMap::from(stems.map(|s| (s.into(), synthetic_bc1_dds_4x4())));
        sources.insert("bd_custom_d.variant".into(), synthetic_bc1_dds_4x4());
        let mut index = TextureIndex::new(&sources, true);
        assert!(index.resolve("c9999.flv", "BD_CUSTOM_D".into()).is_some());
        for stem in stems {
            assert!(index.resolve("c9999.flv", stem.into()).is_some());
        }
    }

    #[test]
    fn flattened_stem_requires_a_unique_armor_owner() {
        let map = crate::tests::synthetic_map();
        let parts =
            ["hd_1010_m.flv", "fg_1001_m.flv", "bd_1010_m.flv"].map(|name| SkinnedMeshInput {
                skin_tint: [1.; 3],
                name,
                flver: &map,
                skin_matrices: &[],
            });
        let sources = HashMap::from([("Test_Diff.dds".into(), synthetic_bc1_dds_4x4())]);
        let mut unique = TextureIndex::new(&sources, true);
        unique.scope_armor(&parts[..1]);
        assert!(unique.resolve(parts[0].name, "test_diff".into()).is_some());
        let mut ambiguous = TextureIndex::new(&sources, true);
        ambiguous.scope_armor(&parts);
        for part in parts {
            assert!(ambiguous.resolve(part.name, "test_diff".into()).is_none());
        }
    }

    #[test]
    fn uploaded_materials_enable_splat_only_for_two_resolved_static_layers() {
        let renderer = Renderer::new_headless(true).unwrap();
        let pipeline = ScenePipeline::new(&renderer, wgpu::TextureFormat::Rgba8UnormSrgb);
        let mut map = crate::tests::synthetic_map();
        let mut second = map.materials[0].textures[0].clone();
        second.slot_type = "g_DiffuseTexture2".into();
        second.path = "Ring.02_D.tga".into();
        second.scale = glam::Vec2::new(2.0, 3.0);
        map.materials[0].textures.push(second);
        map.materials[1].mtd_path = "Sky_Cloud_Alp.mtd".into();
        map.materials[1].textures = vec![map.materials[0].textures[0].clone()];

        for (skinned, has_ring) in [(false, true), (false, false), (true, true)] {
            let mut sources = HashMap::from([("TEST_DIFF.dds".into(), synthetic_bc1_dds_4x4())]);
            if has_ring {
                sources.insert("terrain/ring.02_d".into(), synthetic_bc1_dds_4x4());
            }
            let mut cache = HashMap::new();
            let mut gpu = fallback_textures(&renderer);
            let subs = upload_flver_submeshes(
                &renderer,
                &pipeline,
                "model",
                &map,
                skinned.then_some([1.; 3]),
                &mut TextureIndex::new(&sources, false),
                &mut gpu,
                &mut vec![],
                &mut cache,
            )
            .unwrap();
            let uniform = |sub: &GpuSubmesh| {
                let (key, _) = cache
                    .iter()
                    .find(|(_, idx)| **idx == sub.material_bg_idx)
                    .unwrap();
                assert_ne!(key.primary.index, 0);
                key.uniform()
            };
            assert!(!subs[0].blended);
            let ground = uniform(&subs[0]);
            assert_eq!(ground.unlit, 0);
            assert_eq!(ground.splat, u32::from(!skinned && has_ring));
            if ground.splat != 0 {
                assert_eq!(ground.scales, [[1.0, 1.0], [2.0, 3.0]]);
            }
            assert!(subs[1].blended);
            let cloud = uniform(&subs[1]);
            assert_eq!(cloud.unlit, 1);
            assert_eq!(cloud.blended, 1);
            assert_eq!(cloud.alpha_cutoff, 0.0);
            assert_eq!(cloud.splat, 0);
        }
    }

    #[test]
    fn cloud_blending_overrides_cutout_but_preserves_foliage() {
        for (file, mode) in [
            ("Human[Hair][Ibl][decal].mtd", AlphaMode::Cutout),
            ("C[Ibl][DSB]_Add.mtd", AlphaMode::Blend),
            ("Sky_Cloud_Alp.mtd", AlphaMode::Blend),
            ("Translucent.mtd", AlphaMode::Blend),
            ("Grass_Alp_1bit.mtd", AlphaMode::Cutout),
            ("Terrain_Blend.mtd", AlphaMode::Opaque),
        ] {
            let mat = FlverMaterial {
                display_mask: None,
                name: String::new(),
                mtd_path: file.into(),
                flags: 0,
                textures: vec![],
            };
            assert_eq!(material_properties(Some(&mat)).0, mode);
        }
    }
}
