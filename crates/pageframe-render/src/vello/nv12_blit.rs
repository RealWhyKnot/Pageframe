use wgpu::{
    AddressMode, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType,
    ColorTargetState, ColorWrites, CommandEncoder, Device, Extent3d, FilterMode, FragmentState,
    LoadOp, MultisampleState, Operations, Origin3d, PipelineLayoutDescriptor, PrimitiveState,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor,
    Sampler, SamplerBindingType, SamplerDescriptor, ShaderModuleDescriptor, ShaderSource,
    ShaderStages, StoreOp, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect,
    TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
    TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
};

use crate::Nv12ColorSpace;
use crate::wgpu_context::DeviceHandle;

const NV12_BLIT_SHADER: &str = r"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var out: VertexOutput;
    let x = f32((vertex_index << 1u) & 2u);
    let y = f32(vertex_index & 2u);
    out.position = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return out;
}

@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var uv_sampler: sampler;

fn sample_yuv(pos: vec2<f32>) -> vec3<f32> {
    let luma = textureLoad(y_tex, vec2<i32>(pos), 0).r;
    let dims = vec2<f32>(textureDimensions(y_tex));
    let uv = textureSampleLevel(uv_tex, uv_sampler, pos / dims, 0.0).rg;
    return vec3<f32>(luma, uv.x, uv.y);
}

fn finish_rgb(y_val: f32, cb: f32, cr: f32, coeff_rv: f32, coeff_gu: f32, coeff_gv: f32, coeff_bu: f32) -> vec4<f32> {
    let red = y_val + coeff_rv * cr;
    let green = y_val + coeff_gu * cb + coeff_gv * cr;
    let blue = y_val + coeff_bu * cb;
    return vec4<f32>(clamp(vec3<f32>(red, green, blue), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

@fragment
fn fs_bt709_limited(in: VertexOutput) -> @location(0) vec4<f32> {
    let yuv = sample_yuv(in.position.xy);
    let y_val = (yuv.x - 16.0 / 255.0) * (255.0 / 219.0);
    let cb = (yuv.y - 128.0 / 255.0) * (255.0 / 224.0);
    let cr = (yuv.z - 128.0 / 255.0) * (255.0 / 224.0);
    return finish_rgb(y_val, cb, cr, 1.5748, -0.18732427, -0.46812427, 1.8556);
}

@fragment
fn fs_bt709_full(in: VertexOutput) -> @location(0) vec4<f32> {
    let yuv = sample_yuv(in.position.xy);
    let cb = yuv.y - 128.0 / 255.0;
    let cr = yuv.z - 128.0 / 255.0;
    return finish_rgb(yuv.x, cb, cr, 1.5748, -0.18732427, -0.46812427, 1.8556);
}

@fragment
fn fs_bt601_limited(in: VertexOutput) -> @location(0) vec4<f32> {
    let yuv = sample_yuv(in.position.xy);
    let y_val = (yuv.x - 16.0 / 255.0) * (255.0 / 219.0);
    let cb = (yuv.y - 128.0 / 255.0) * (255.0 / 224.0);
    let cr = (yuv.z - 128.0 / 255.0) * (255.0 / 224.0);
    return finish_rgb(y_val, cb, cr, 1.402, -0.34413629, -0.71413629, 1.772);
}

@fragment
fn fs_bt601_full(in: VertexOutput) -> @location(0) vec4<f32> {
    let yuv = sample_yuv(in.position.xy);
    let cb = yuv.y - 128.0 / 255.0;
    let cr = yuv.z - 128.0 / 255.0;
    return finish_rgb(yuv.x, cb, cr, 1.402, -0.34413629, -0.71413629, 1.772);
}
";

pub(super) struct Nv12Staging {
    pub(super) y_texture: Texture,
    pub(super) uv_texture: Texture,
    pub(super) bind_group: BindGroup,
}

pub(super) struct Nv12Blitter {
    bt709_limited: RenderPipeline,
    bt709_full: RenderPipeline,
    bt601_limited: RenderPipeline,
    bt601_full: RenderPipeline,
    bind_group_layout: BindGroupLayout,
    uv_sampler: Sampler,
}

impl Nv12Blitter {
    pub(super) fn new(device: &Device) -> Self {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("pageframe-render nv12 blit shader"),
            source: ShaderSource::Wgsl(NV12_BLIT_SHADER.into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("pageframe-render nv12 blit bind group layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("pageframe-render nv12 blit pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let build = |entry: &str| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(ColorTargetState {
                        format: TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let uv_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("pageframe-render nv12 uv sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            bt709_limited: build("fs_bt709_limited"),
            bt709_full: build("fs_bt709_full"),
            bt601_limited: build("fs_bt601_limited"),
            bt601_full: build("fs_bt601_full"),
            bind_group_layout,
            uv_sampler,
        }
    }

    pub(super) fn create_staging(&self, device: &Device, width: u32, height: u32) -> Nv12Staging {
        let y_texture = device.create_texture(&TextureDescriptor {
            label: Some("pageframe-render nv12 y staging"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let uv_texture = device.create_texture(&TextureDescriptor {
            label: Some("pageframe-render nv12 uv staging"),
            size: Extent3d {
                width: width / 2,
                height: height / 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rg8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let y_view = y_texture.create_view(&TextureViewDescriptor::default());
        let uv_view = uv_texture.create_view(&TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("pageframe-render nv12 staging bind group"),
            layout: &self.bind_group_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&y_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&uv_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&self.uv_sampler),
                },
            ],
        });
        Nv12Staging {
            y_texture,
            uv_texture,
            bind_group,
        }
    }

    pub(super) fn blit(
        &self,
        encoder: &mut CommandEncoder,
        bind_group: &BindGroup,
        target: &TextureView,
        color_space: Nv12ColorSpace,
    ) {
        let pipeline = match color_space {
            Nv12ColorSpace::Bt709Limited => &self.bt709_limited,
            Nv12ColorSpace::Bt709Full => &self.bt709_full,
            Nv12ColorSpace::Bt601Limited => &self.bt601_limited,
            Nv12ColorSpace::Bt601Full => &self.bt601_full,
        };
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("pageframe-render nv12 blit pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

pub(super) fn write_nv12_planes(
    device_handle: &DeviceHandle,
    staging: &Nv12Staging,
    width: u32,
    height: u32,
    bytes: &[u8],
) {
    let y_len = usize::try_from(width)
        .unwrap_or(0)
        .saturating_mul(usize::try_from(height).unwrap_or(0));
    let uv_len = y_len / 2;
    let Some(y_bytes) = bytes.get(..y_len) else {
        return;
    };
    let Some(uv_bytes) = bytes.get(y_len..y_len + uv_len) else {
        return;
    };
    device_handle.queue.write_texture(
        TexelCopyTextureInfo {
            texture: &staging.y_texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        y_bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width),
            rows_per_image: Some(height),
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    device_handle.queue.write_texture(
        TexelCopyTextureInfo {
            texture: &staging.uv_texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        uv_bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width),
            rows_per_image: Some(height / 2),
        },
        Extent3d {
            width: width / 2,
            height: height / 2,
            depth_or_array_layers: 1,
        },
    );
}
