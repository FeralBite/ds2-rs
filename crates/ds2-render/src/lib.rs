//! Cross-platform `wgpu` rendering backend for `ds2-rs`.

pub mod pipeline;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use thiserror::Error;
use tracing::info;

pub use pipeline::{
    AttachedItemInput, BonePaletteUniform, DEFAULT_ALPHA_CUTOFF, DebugAabbInput, GpuScene,
    GpuTexture, GpuVertex, InstanceTransform, LightingUniform, MAX_SKIN_BONES, SceneModelInput,
    ScenePipeline, SkinnedMeshInput, compose_attached_weapon_matrix, upload_dds_texture,
};

/// Depth buffer format used by all windowed and offscreen `ds2-render` passes.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Errors returned while initializing or operating the `wgpu` renderer.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no suitable GPU or software/noop wgpu adapter found")]
    NoAdapterFound,

    #[error("failed to request wgpu device: {0}")]
    RequestDevice(#[from] wgpu::RequestDeviceError),

    #[error("failed to create wgpu surface: {0}")]
    CreateSurface(#[from] wgpu::CreateSurfaceError),

    #[error("surface is not supported or not configured on this renderer")]
    UnsupportedSurface,

    #[error("asset format decode failure: {0}")]
    Format(#[from] ds2_formats::FormatError),
}

/// 16-byte aligned camera uniform buffer uploaded to GPU shaders.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable, PartialEq)]
pub struct CameraUniform {
    pub view_proj: [[f32; 4]; 4],
    pub eye_position: [f32; 4],
}

impl CameraUniform {
    /// Builds a [`CameraUniform`] from a `glam` view-projection matrix and eye position.
    pub fn from_matrix(view_proj: Mat4, eye: Vec3) -> Self {
        Self {
            view_proj: view_proj.to_cols_array_2d(),
            eye_position: [eye.x, eye.y, eye.z, 1.0],
        }
    }
}

/// Summary metadata about the active `wgpu` adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderBackendInfo {
    pub adapter_name: String,
    pub backend: String,
}

struct WindowedSurfaceState {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    _depth_texture: wgpu::Texture,
    depth_view: wgpu::TextureView,
}

/// Headless/windowed `wgpu` renderer owning the active instance, adapter, device, and queue.
pub struct Renderer {
    _instance: wgpu::Instance,
    _adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    info: RenderBackendInfo,
    supports_bc_compression: bool,
    surface_state: Option<WindowedSurfaceState>,
}

impl Renderer {
    /// Initializes a headless `wgpu` device, falling back to `Backends::NOOP` when allowed.
    pub fn new_headless(allow_noop_fallback: bool) -> Result<Self, RenderError> {
        let primary_instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let primary_adapter = pollster::block_on(primary_instance.request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                ..Default::default()
            },
        ));

        let (instance, adapter) = match primary_adapter {
            Ok(adapter) => (primary_instance, adapter),
            Err(_) if allow_noop_fallback => {
                let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
                desc.backends = wgpu::Backends::NOOP;
                desc.backend_options = wgpu::BackendOptions {
                    noop: wgpu::NoopBackendOptions {
                        enable: true,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let noop_instance = wgpu::Instance::new(desc);
                let adapter = pollster::block_on(noop_instance.request_adapter(
                    &wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::None,
                        compatible_surface: None,
                        force_fallback_adapter: true,
                        ..Default::default()
                    },
                ))
                .map_err(|_| RenderError::NoAdapterFound)?;
                (noop_instance, adapter)
            }
            Err(_) => return Err(RenderError::NoAdapterFound),
        };

        let adapter_info = adapter.get_info();
        let info = RenderBackendInfo {
            adapter_name: adapter_info.name.clone(),
            backend: format!("{:?}", adapter_info.backend),
        };
        info!(adapter = %info.adapter_name, backend = %info.backend, "initialized wgpu adapter");

        let supports_bc_compression = adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let required_features = if supports_bc_compression {
            wgpu::Features::TEXTURE_COMPRESSION_BC
        } else {
            wgpu::Features::empty()
        };

        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("ds2-render-device"),
                required_features,
                ..Default::default()
            }))?;

        Ok(Self {
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            info,
            supports_bc_compression,
            surface_state: None,
        })
    }

    /// Initializes a windowed `wgpu` renderer with a swapchain surface and `Depth32Float` buffer.
    pub fn new_windowed(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        Self::new_windowed_with_display(None, target, width, height)
    }

    /// Initializes a windowed `wgpu` renderer using an optional display handle (for Wayland/GLES).
    pub fn new_windowed_with_display(
        display: Option<Box<dyn wgpu::wgt::WgpuHasDisplayHandle>>,
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        let desc = match display {
            Some(d) => wgpu::InstanceDescriptor::new_with_display_handle(d),
            None => wgpu::InstanceDescriptor::new_without_display_handle(),
        };
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(target)?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .map_err(|_| RenderError::NoAdapterFound)?;

        let adapter_info = adapter.get_info();
        let info = RenderBackendInfo {
            adapter_name: adapter_info.name.clone(),
            backend: format!("{:?}", adapter_info.backend),
        };
        info!(adapter = %info.adapter_name, backend = %info.backend, "initialized windowed wgpu adapter");

        let supports_bc_compression = adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let required_features = if supports_bc_compression {
            wgpu::Features::TEXTURE_COMPRESSION_BC
        } else {
            wgpu::Features::empty()
        };

        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("ds2-render-windowed-device"),
                required_features,
                ..Default::default()
            }))?;

        let w = width.max(1);
        let h = height.max(1);
        let caps = surface.get_capabilities(&adapter);
        let mut config = surface
            .get_default_config(&adapter, w, h)
            .ok_or(RenderError::UnsupportedSurface)?;
        if let Some(srgb_fmt) = caps.formats.iter().copied().find(|f| {
            matches!(
                f,
                wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
            )
        }) {
            config.format = srgb_fmt;
        }
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&device, &config);

        let (depth_texture, depth_view) = create_depth_target(&device, w, h);

        Ok(Self {
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            info,
            supports_bc_compression,
            surface_state: Some(WindowedSurfaceState {
                surface,
                config,
                _depth_texture: depth_texture,
                depth_view,
            }),
        })
    }

    /// Reconfigures the swapchain surface and `Depth32Float` target on window resize.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if let Some(state) = &mut self.surface_state {
            state.config.width = width;
            state.config.height = height;
            state.surface.configure(&self.device, &state.config);
            let (depth_texture, depth_view) = create_depth_target(&self.device, width, height);
            state._depth_texture = depth_texture;
            state.depth_view = depth_view;
        }
    }

    /// Returns `true` when `TEXTURE_COMPRESSION_BC` is enabled on the active `wgpu` device.
    pub fn supports_bc_compression(&self) -> bool {
        self.supports_bc_compression
    }

    /// Returns the configured swapchain color format when windowed.
    pub fn surface_format(&self) -> Option<wgpu::TextureFormat> {
        self.surface_state.as_ref().map(|s| s.config.format)
    }

    /// Returns the configured swapchain dimensions `(width, height)` when windowed.
    pub fn surface_size(&self) -> Option<(u32, u32)> {
        self.surface_state
            .as_ref()
            .map(|s| (s.config.width, s.config.height))
    }

    pub(crate) fn surface_and_depth_view(
        &self,
    ) -> Option<(&wgpu::Surface<'static>, &wgpu::TextureView)> {
        self.surface_state
            .as_ref()
            .map(|s| (&s.surface, &s.depth_view))
    }

    /// Returns metadata describing the selected `wgpu` adapter and backend.
    pub fn backend_info(&self) -> &RenderBackendInfo {
        &self.info
    }

    /// Returns a reference to the `wgpu` logical device.
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Returns a reference to the `wgpu` command queue.
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }
}

/// Creates a `Depth32Float` texture and view for `(width, height)`.
pub fn create_depth_target(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ds2-depth-buffer"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use ds2_formats::{
        DdsImage, Flver2, FlverBone, FlverFaceSet, FlverHeader, FlverMaterial, FlverMesh,
        FlverTextureSlot, FlverVertex,
    };
    use glam::{Vec2, Vec4};

    use super::*;

    pub(super) fn synthetic_bc1_dds_4x4() -> DdsImage {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"DDS ");
        buf.extend_from_slice(&124u32.to_le_bytes());
        buf.extend_from_slice(&0x1007u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 44]);
        buf.extend_from_slice(&32u32.to_le_bytes());
        buf.extend_from_slice(&0x4u32.to_le_bytes());
        buf.extend_from_slice(b"DXT1");
        buf.extend_from_slice(&[0u8; 20]);
        buf.extend_from_slice(&0x1000u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 16]);
        buf.extend_from_slice(&[0xFFu8; 8]);
        DdsImage::parse(&buf).unwrap()
    }

    #[test]
    fn camera_uniform_is_16_byte_aligned() {
        assert_eq!(std::mem::size_of::<CameraUniform>() % 16, 0);
        let uniform = CameraUniform::from_matrix(Mat4::IDENTITY, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(uniform.eye_position, [1.0, 2.0, 3.0, 1.0]);
        assert_eq!(bytemuck::bytes_of(&uniform).len(), 80);
    }

    #[test]
    fn initializes_headless_renderer_with_noop_fallback() {
        let renderer = Renderer::new_headless(true).expect("headless/noop renderer should init");
        assert!(!renderer.backend_info().backend.is_empty());
    }

    pub(super) fn synthetic_map() -> Flver2 {
        Flver2 {
            header: FlverHeader {
                big_endian: false,
                version: 0x20010,
                data_offset: 0,
                data_size: 0,
                dummy_count: 0,
                material_count: 2,
                bone_count: 1,
                mesh_count: 2,
                vertex_buffer_count: 2,
                bounding_min: Vec3::NEG_ONE,
                bounding_max: Vec3::ONE,
            },
            unicode: true,
            dummies: vec![],
            materials: vec![
                FlverMaterial {
                    display_mask: None,
                    name: "OpaqueMat".to_owned(),
                    mtd_path: "GI_M[DB].mtd".to_owned(),
                    flags: 0,
                    textures: vec![FlverTextureSlot {
                        slot_type: "g_DiffuseTexture".to_owned(),
                        path: r"N:\FRPG2\data\Model\map\m10_04_00_00\tex\test_diff.tga".to_owned(),
                        scale: Vec2::ONE,
                    }],
                },
                FlverMaterial {
                    display_mask: None,
                    name: "FoliageMat".to_owned(),
                    mtd_path: "GI_Grass[D]_Alp_1bit.mtd".to_owned(),
                    flags: 0,
                    textures: vec![],
                },
            ],
            bones: vec![FlverBone {
                name: "root".to_owned(),
                parent_index: -1,
                child_index: -1,
                next_sibling_index: -1,
                prev_sibling_index: -1,
                translation: Vec3::ZERO,
                rotation: Vec3::ZERO,
                scale: Vec3::ONE,
            }],
            meshes: vec![
                FlverMesh {
                    is_dynamic: false,
                    material_index: 0,
                    default_bone_index: 0,
                    bone_indices: vec![],
                    vertices: vec![
                        FlverVertex {
                            position: Vec3::new(-1.0, 0.0, 2.0),
                            uv0: Vec2::new(0.0, 0.0),
                            ..Default::default()
                        },
                        FlverVertex {
                            position: Vec3::new(1.0, 0.0, 2.0),
                            uv0: Vec2::new(1.0, 0.0),
                            ..Default::default()
                        },
                        FlverVertex {
                            position: Vec3::new(0.0, 1.0, 2.0),
                            uv0: Vec2::new(0.5, 1.0),
                            ..Default::default()
                        },
                    ],
                    face_sets: vec![FlverFaceSet {
                        flags: 0,
                        triangle_strip: false,
                        cull_backfaces: true,
                        indices: vec![0, 1, 2],
                    }],
                },
                FlverMesh {
                    is_dynamic: false,
                    material_index: 1,
                    default_bone_index: 0,
                    bone_indices: vec![],
                    vertices: vec![
                        FlverVertex {
                            position: Vec3::new(-0.5, 0.0, 3.0),
                            color: Vec4::ONE,
                            ..Default::default()
                        },
                        FlverVertex {
                            position: Vec3::new(0.5, 0.0, 3.0),
                            color: Vec4::ONE,
                            ..Default::default()
                        },
                        FlverVertex {
                            position: Vec3::new(0.0, 1.0, 3.0),
                            color: Vec4::ONE,
                            ..Default::default()
                        },
                    ],
                    face_sets: vec![FlverFaceSet {
                        flags: 0,
                        triangle_strip: false,
                        cull_backfaces: false,
                        indices: vec![0, 1, 2],
                    }],
                },
            ],
        }
    }

    #[test]
    fn validates_headless_shader_pipeline_and_flver_tpf_render_pass() {
        render_map(synthetic_map());
    }

    #[test]
    fn validates_terrain_splat_and_blended_cloud_pipelines() {
        let mut map = synthetic_map();
        map.materials[0].textures.push(FlverTextureSlot {
            slot_type: "g_DiffuseTexture2".into(),
            path: "ring.tga".into(),
            scale: Vec2::splat(2.0),
        });
        map.meshes[0].vertices[0].color.w = 0.25;
        map.materials[1].mtd_path = "Sky_Cloud_Alp.mtd".into();
        map.materials[1].textures = vec![map.materials[0].textures[0].clone()];
        render_map(map);
    }

    fn render_map(flver: Flver2) {
        let renderer = Renderer::new_headless(true).expect("headless/noop renderer should init");
        let color_format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let textures = HashMap::from([
            ("Test_DIFF.DDS".into(), synthetic_bc1_dds_4x4()),
            ("terrain/RING.dds".into(), synthetic_bc1_dds_4x4()),
        ]);
        let instances = [Mat4::IDENTITY];
        let scene = GpuScene::upload(
            &renderer,
            color_format,
            &textures,
            &[SceneModelInput {
                name: "m0000",
                flver: &flver,
                instances: &instances,
            }],
        )
        .expect("upload synthetic FLVER2 + TPF scene");
        assert_eq!(scene.model_count(), 1);

        let color_tex = renderer.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("ci-offscreen-color"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let (_depth_tex, depth_view) = create_depth_target(renderer.device(), 64, 64);

        let view = glam::camera::lh::view::look_to_mat4(Vec3::ZERO, Vec3::Z, Vec3::Y);
        let proj =
            glam::camera::lh::proj::directx::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        let cam = CameraUniform::from_matrix(proj * view, Vec3::ZERO);

        scene.render_to_views(&renderer, &color_view, &depth_view, &cam);
    }

    #[test]
    fn dual_quaternion_palette_preserves_radius_at_a_twisted_joint() {
        let pivot = Vec3::Y;
        let twist = Mat4::from_translation(pivot)
            * Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2)
            * Mat4::from_translation(-pivot);
        let palette = BonePaletteUniform::from_matrices(&[
            Mat4::IDENTITY,
            twist,
            Mat4::from_scale(Vec3::splat(2.)),
        ]);
        assert_eq!(palette.rigid[2], [[0.; 4]; 2]);
        let blend = |i: usize| {
            glam::Vec4::from_array(palette.rigid[0][i])
                + glam::Vec4::from_array(palette.rigid[1][i])
        };
        let real = blend(0);
        let q = glam::Quat::from_vec4(real.normalize());
        let d = glam::Quat::from_vec4(blend(1) / real.length());
        let offset = (d * q.conjugate()).xyz() * 2.;
        assert!((q * pivot + offset).abs_diff_eq(pivot, 1e-5));
        let radius = q * (pivot + Vec3::Y) + offset - pivot;
        assert!(radius.abs_diff_eq((Vec3::Y + Vec3::Z).normalize(), 1e-5));
    }

    #[test]
    fn validates_skeletal_skinning_palette_and_weapon_socket_render_pass() {
        let palette = BonePaletteUniform::from_matrices(&[
            Mat4::IDENTITY,
            Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)),
        ]);
        assert_eq!(
            std::mem::size_of::<BonePaletteUniform>(),
            MAX_SKIN_BONES * 96
        );
        assert_eq!(palette.bones[1][3][1], 2.0);

        let char_world = Mat4::from_translation(Vec3::new(10.0, 0.0, -5.0));
        let socket_local = Mat4::from_translation(Vec3::new(0.5, 1.2, 0.3));
        let weapon_world = compose_attached_weapon_matrix(char_world, socket_local);
        let tip = weapon_world.transform_point3(Vec3::ZERO);
        assert!((tip - Vec3::new(10.5, 1.2, -4.7)).length() < 1e-4);

        let renderer = Renderer::new_headless(true).expect("headless/noop renderer should init");
        let color_format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let textures = HashMap::new();
        let mut scene =
            GpuScene::upload(&renderer, color_format, &textures, &[]).expect("empty scene upload");

        let dummy_part = Flver2 {
            header: FlverHeader {
                big_endian: false,
                version: 0x20010,
                data_offset: 0,
                data_size: 0,
                dummy_count: 0,
                material_count: 1,
                bone_count: 1,
                mesh_count: 1,
                vertex_buffer_count: 1,
                bounding_min: Vec3::NEG_ONE,
                bounding_max: Vec3::ONE,
            },
            unicode: true,
            dummies: vec![],
            materials: vec![FlverMaterial {
                display_mask: None,
                name: "Body".to_owned(),
                mtd_path: "C_M.mtd".to_owned(),
                flags: 0,
                textures: vec![],
            }],
            bones: vec![FlverBone {
                name: "Root".to_owned(),
                parent_index: -1,
                child_index: -1,
                next_sibling_index: -1,
                prev_sibling_index: -1,
                translation: Vec3::ZERO,
                rotation: Vec3::ZERO,
                scale: Vec3::ONE,
            }],
            meshes: vec![FlverMesh {
                is_dynamic: true,
                material_index: 0,
                default_bone_index: 0,
                bone_indices: vec![0],
                vertices: vec![
                    FlverVertex {
                        position: Vec3::new(-0.2, 0.0, 0.0),
                        bone_indices: [0, 0, 0, 0],
                        bone_weights: [1.0, 0.0, 0.0, 0.0],
                        ..Default::default()
                    },
                    FlverVertex {
                        position: Vec3::new(0.2, 0.0, 0.0),
                        bone_indices: [0, 0, 0, 0],
                        bone_weights: [1.0, 0.0, 0.0, 0.0],
                        ..Default::default()
                    },
                    FlverVertex {
                        position: Vec3::new(0.0, 1.0, 0.0),
                        bone_indices: [0, 0, 0, 0],
                        bone_weights: [1.0, 0.0, 0.0, 0.0],
                        ..Default::default()
                    },
                ],
                face_sets: vec![FlverFaceSet {
                    flags: 0,
                    triangle_strip: false,
                    cull_backfaces: false,
                    indices: vec![0, 1, 2],
                }],
            }],
        };

        let skin_mats = [Mat4::from_translation(Vec3::new(0.0, 0.25, 0.0))];
        scene
            .set_actor(
                0,
                &renderer,
                &textures,
                char_world,
                &[SkinnedMeshInput {
                    skin_tint: [1.; 3],
                    name: "player_body",
                    flver: &dummy_part,
                    skin_matrices: &skin_mats,
                }],
                &[AttachedItemInput {
                    name: "right_weapon",
                    flver: &dummy_part,
                    world_matrix: weapon_world,
                }],
            )
            .expect("upload player actor");

        let color_tex = renderer.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("ci-skinned-color"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let (_depth_tex, depth_view) = create_depth_target(renderer.device(), 64, 64);
        let view =
            glam::camera::lh::view::look_to_mat4(Vec3::new(10.0, 1.0, -8.0), Vec3::Z, Vec3::Y);
        let proj =
            glam::camera::lh::proj::directx::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        let cam = CameraUniform::from_matrix(proj * view, Vec3::new(10.0, 1.0, -8.0));
        scene.set_debug_aabbs(
            &renderer,
            &[DebugAabbInput {
                min: Vec3::new(-1.0, 0.0, -1.0),
                max: Vec3::new(1.0, 2.0, 1.0),
                color: [0.2, 0.9, 0.35, 1.0],
            }],
        );
        scene.set_debug_wireframe_visible(true);
        assert!(scene.debug_wireframe_visible());
        let mut hud = pipeline::Hud::default();
        hud.bar([0.1, 0.1, 0.5, 0.1], 0.5, [1., 0., 0., 0.8]);
        scene.set_hud(&renderer, &hud);
        scene.render_to_views(&renderer, &color_view, &depth_view, &cam);
    }
}
