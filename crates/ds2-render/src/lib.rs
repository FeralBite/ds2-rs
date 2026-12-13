//! Cross-platform `wgpu` rendering backend for `ds2-rs`.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use thiserror::Error;
use tracing::info;

/// Errors returned while initializing or operating the `wgpu` renderer.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no suitable GPU or software/noop wgpu adapter found")]
    NoAdapterFound,

    #[error("failed to request wgpu device: {0}")]
    RequestDevice(#[from] wgpu::RequestDeviceError),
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

/// Headless/windowed `wgpu` renderer owning the active instance, adapter, device, and queue.
pub struct Renderer {
    _instance: wgpu::Instance,
    _adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    info: RenderBackendInfo,
}

impl Renderer {
    /// Initializes a headless `wgpu` device, falling back to `Backends::NOOP` when allowed.
    pub fn new_headless(allow_noop_fallback: bool) -> Result<Self, RenderError> {
        let primary_instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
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
                    noop: wgpu::NoopBackendOptions { enable: true, ..Default::default() },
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

        let (device, queue) = pollster::block_on(
            adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("ds2-render-device"),
                ..Default::default()
            }),
        )?;

        Ok(Self {
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            info,
        })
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
