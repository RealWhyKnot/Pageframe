// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::ffi::c_void;
use std::num::NonZeroIsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex, Weak};
use std::thread;

use ::vello::{AaConfig, Glyph, RenderParams, Scene as VelloScene};
use kurbo::{Affine, Circle, Rect};
use peniko::{
    Blob, Color, Fill, FontData, Gradient, ImageAlphaType, ImageBrush, ImageData, ImageFormat,
};
use web_time::{Duration, Instant};
use wgpu::rwh::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle,
    Win32WindowHandle, WindowHandle as RawHandle,
};
use wgpu::{Limits, TextureFormat, TextureUsages};

use super::options::{GpuContext, VelloRendererOptions, renderer_key};
use super::{ActiveRenderState, FrameStatus, RenderState, VelloWindowRenderer};
use crate::WindowRenderer;
use crate::vello::backends::BackendChoice;
use crate::vello::shared::{DevicePool, Registry, SharedRenderer, WeakList, lock};
use crate::wgpu_context::DeviceHandle;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        pos_x: i32,
        pos_y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *mut c_void,
    ) -> isize;
    fn IsWindowVisible(window: isize) -> i32;
}

struct HiddenWindow(NonZeroIsize);

impl HiddenWindow {
    fn new() -> Arc<Self> {
        let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
        let width = i32::try_from(WIDTH).unwrap_or(0);
        let height = i32::try_from(HEIGHT).unwrap_or(0);
        // SAFETY: `class` is a NUL-terminated UTF-16 string that outlives the call and every other argument is a plain value or null.
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                width,
                height,
                0,
                0,
                0,
                std::ptr::null_mut(),
            )
        };
        let window = NonZeroIsize::new(window).expect("a hidden test window");
        // SAFETY: `window` is a valid window handle this thread just created.
        assert_eq!(unsafe { IsWindowVisible(window.get()) }, 0);
        Arc::new(Self(window))
    }
}

impl HasWindowHandle for HiddenWindow {
    fn window_handle(&self) -> Result<RawHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
        // SAFETY: test windows are never destroyed before their creating thread exits, which outlives every renderer that holds this handle.
        Ok(unsafe { RawHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for HiddenWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

fn open(registry: &'static Registry, config: VelloRendererOptions) -> VelloWindowRenderer {
    let context = GpuContext::with_pool(&config, BackendChoice::from_env(), |key| {
        DevicePool::shared_in(registry, key)
    });
    let mut renderer = VelloWindowRenderer::with_context(config, context);
    renderer.resume(HiddenWindow::new(), WIDTH, HEIGHT, || {});
    assert!(renderer.complete_resume());
    renderer
}

fn reopen(renderer: &mut VelloWindowRenderer) {
    renderer.suspend();
    assert!(!renderer.is_active());
    let window = renderer
        .window_handle
        .as_ref()
        .map(Arc::clone)
        .expect("a window to resume on");
    renderer.resume(window, WIDTH, HEIGHT, || {});
    assert!(renderer.complete_resume());
}

fn active(renderer: &VelloWindowRenderer) -> &ActiveRenderState {
    match &renderer.render_state {
        RenderState::Active(active) => active,
        RenderState::Pending { .. } | RenderState::Suspended => {
            panic!("the window renderer is not active")
        }
    }
}

fn device(renderer: &VelloWindowRenderer) -> &DeviceHandle {
    &active(renderer).render_surface.device_handle
}

fn shares_renderer(first: &VelloWindowRenderer, second: &VelloWindowRenderer) -> bool {
    Arc::ptr_eq(&active(first).renderer, &active(second).renderer)
}

struct Content {
    font: FontData,
    image: ImageData,
    color: Color,
    seed: u8,
}

fn pixels(seed: u8) -> Blob<u8> {
    let pixels: Vec<u8> = (0..32u8)
        .flat_map(|row| (0..32u8).flat_map(move |col| [col * 8, row * 8, seed, 255]))
        .collect();
    Blob::new(Arc::new(pixels))
}

fn image(seed: u8) -> ImageData {
    ImageData {
        data: pixels(seed),
        format: ImageFormat::Rgba8,
        alpha_type: ImageAlphaType::Alpha,
        width: 32,
        height: 32,
    }
}

fn content(seed: u8) -> Content {
    let font = std::fs::read(r"C:\Windows\Fonts\arial.ttf").expect("Arial to draw with");
    Content {
        font: FontData::new(Blob::new(Arc::new(font)), 0),
        image: image(seed),
        color: Color::from_rgb8(seed, 120, 255 - seed),
        seed,
    }
}

fn scene(content: &Content) -> VelloScene {
    let mut scene = VelloScene::new();
    let panel = Rect::new(10.0, 10.0, 150.0, 90.0);
    scene.fill(Fill::NonZero, Affine::IDENTITY, content.color, None, &panel);
    let gradient = Gradient::new_linear((160.0, 0.0), (320.0, 0.0))
        .with_stops([Color::from_rgb8(255, 0, 0), content.color]);
    let circle = Circle::new((230.0, 70.0), 55.0);
    scene.fill(Fill::NonZero, Affine::IDENTITY, &gradient, None, &circle);
    let kept = ImageBrush::new(content.image.clone());
    scene.draw_image(&kept, Affine::translate((20.0, 110.0)).pre_scale(2.0));
    let fresh = ImageBrush::new(image(content.seed));
    scene.draw_image(&fresh, Affine::translate((100.0, 110.0)));
    let glyphs = (0..14u8).map(|index| Glyph {
        id: 36 + u32::from(index) + u32::from(content.seed % 7),
        x: 16.0 + f32::from(index) * 20.0,
        y: 220.0,
    });
    scene
        .draw_glyphs(&content.font)
        .font_size(24.0)
        .brush(Color::BLACK)
        .draw(Fill::NonZero, glyphs);
    scene
}

fn present(renderer: &mut VelloWindowRenderer, scene: &VelloScene) {
    renderer.render(|painter| painter.inner.append(scene, None));
}

fn read_back(renderer: &VelloWindowRenderer, scene: &VelloScene) -> Vec<u8> {
    let active = active(renderer);
    let DeviceHandle { device, queue, .. } = &active.render_surface.device_handle;
    let size = wgpu::Extent3d {
        width: WIDTH,
        height: HEIGHT,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    lock(&active.renderer.vello)
        .render_to_texture(
            device,
            queue,
            scene,
            &view,
            &RenderParams {
                base_color: renderer.config.base_color,
                width: WIDTH,
                height: HEIGHT,
                antialiasing_method: renderer.config.antialiasing_method,
            },
        )
        .expect("render to the readback texture");
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(WIDTH * HEIGHT * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 4),
                rows_per_image: Some(HEIGHT),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("wait for the readback");
    buffer
        .slice(..)
        .get_mapped_range()
        .expect("the mapped readback")
        .to_vec()
}

fn alone(registry: &'static Registry, content: &Content) -> Vec<u8> {
    let mut renderer = open(registry, VelloRendererOptions::default());
    let scene = scene(content);
    present(&mut renderer, &scene);
    let pixels = read_back(&renderer, &scene);
    assert!(pixels.chunks(4).any(|pixel| pixel != [255, 255, 255, 255]));
    pixels
}

#[test]
#[ignore = "needs a GPU adapter"]
fn repeated_presentations_reuse_gpu_allocations() {
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    let mut renderer = open(&REGISTRY, VelloRendererOptions::default());
    let gpu = device(&renderer).device.clone();
    let content = content(37);
    let (mut warm_allocations, mut warm_bytes) = (0, 0);
    for frame in 0..90 {
        let scene = scene(&content);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match renderer.render_frame(|painter| painter.inner.append(&scene, None)) {
                FrameStatus::Presented => break,
                FrameStatus::Retry => std::thread::yield_now(),
                status => panic!("Hidden window could not present: {status:?}"),
            }
            assert!(Instant::now() < deadline, "GPU frame did not finish");
        }
        while active(&renderer).in_flight.load(Ordering::Acquire) > 0 {
            gpu.poll(wgpu::PollType::Poll).expect("poll GPU device");
            assert!(Instant::now() < deadline, "GPU submission did not finish");
            std::thread::yield_now();
        }
        if frame == 19 || frame == 89 {
            let report = gpu
                .generate_allocator_report()
                .expect("GPU allocation report");
            let allocations = report.allocations.len();
            let bytes = report.total_allocated_bytes;
            if frame == 19 {
                (warm_allocations, warm_bytes) = (allocations, bytes);
            } else {
                assert_eq!((allocations, bytes), (warm_allocations, warm_bytes));
            }
        }
    }
}

#[test]
#[ignore = "needs a GPU adapter"]
fn compatible_windows_share_one_instance_device_and_renderer() {
    static ALONE: Registry = Mutex::new(WeakList::new());
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    let (red, blue) = (content(40), content(200));
    let expected = [alone(&ALONE, &red), alone(&ALONE, &blue)];
    assert_ne!(expected[0], expected[1]);

    let mut first = open(&REGISTRY, VelloRendererOptions::default());
    let mut second = open(&REGISTRY, VelloRendererOptions::default());
    assert!(Arc::ptr_eq(
        &first.wgpu_context.pool,
        &second.wgpu_context.pool
    ));
    assert_eq!(lock(&REGISTRY).live(), 1);
    assert_eq!(first.wgpu_context.pool.device_count(), 1);
    assert_eq!(device(&first).instance, device(&second).instance);
    assert_eq!(device(&first).device, device(&second).device);
    assert!(shares_renderer(&first, &second));
    assert_ne!(
        active(&first).render_surface.surface,
        active(&second).render_surface.surface
    );

    for _ in 0..3 {
        for (renderer, content, expected) in [
            (&mut first, &red, &expected[0]),
            (&mut second, &blue, &expected[1]),
        ] {
            let scene = scene(content);
            present(renderer, &scene);
            assert!(read_back(renderer, &scene).eq(expected));
        }
    }
}

#[test]
#[ignore = "needs a GPU adapter"]
fn a_window_with_other_antialiasing_shares_the_device_but_not_the_renderer() {
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    let msaa = open(&REGISTRY, VelloRendererOptions::default());
    let area = VelloRendererOptions::default().antialiasing_method(AaConfig::Area);
    let mut area = open(&REGISTRY, area);
    assert!(Arc::ptr_eq(
        &msaa.wgpu_context.pool,
        &area.wgpu_context.pool
    ));
    assert_eq!(device(&msaa).device, device(&area).device);
    assert!(!shares_renderer(&msaa, &area));
    present(&mut area, &scene(&content(90)));
}

#[test]
#[ignore = "needs a GPU adapter"]
fn a_window_with_other_limits_gets_its_own_instance_and_device() {
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    let default = open(&REGISTRY, VelloRendererOptions::default());
    let limits = Limits {
        max_inter_stage_shader_variables: 15,
        ..Limits::default()
    };
    let limited = open(&REGISTRY, VelloRendererOptions::default().limits(limits));
    assert!(!Arc::ptr_eq(
        &default.wgpu_context.pool,
        &limited.wgpu_context.pool
    ));
    assert_eq!(lock(&REGISTRY).live(), 2);
    assert_ne!(device(&default).instance, device(&limited).instance);
    assert_eq!(default.wgpu_context.pool.device_count(), 1);
    assert_eq!(limited.wgpu_context.pool.device_count(), 1);
    assert!(!shares_renderer(&default, &limited));
}

#[test]
#[ignore = "needs a GPU adapter"]
fn the_last_window_releases_the_shared_state_and_a_new_window_builds_it_again() {
    static ALONE: Registry = Mutex::new(WeakList::new());
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    let green = content(120);
    let expected = alone(&ALONE, &green);

    let mut first = open(&REGISTRY, VelloRendererOptions::default());
    let mut second = open(&REGISTRY, VelloRendererOptions::default());
    let pool = Arc::downgrade(&first.wgpu_context.pool);
    let renderer = Arc::downgrade(&active(&first).renderer);
    first.suspend();
    assert!(renderer.upgrade().is_some());
    second.suspend();
    assert!(renderer.upgrade().is_none());
    assert!(pool.upgrade().is_some());
    reopen(&mut first);
    let renderer = Arc::downgrade(&active(&first).renderer);
    drop(first);
    assert!(pool.upgrade().is_some());
    drop(second);
    assert!(pool.upgrade().is_none());
    assert!(renderer.upgrade().is_none());
    assert_eq!(lock(&REGISTRY).live(), 0);

    let mut third = open(&REGISTRY, VelloRendererOptions::default());
    assert_eq!(lock(&REGISTRY).live(), 1);
    let scene = scene(&green);
    present(&mut third, &scene);
    assert!(read_back(&third, &scene).eq(&expected));
}

#[test]
#[ignore = "needs a GPU adapter"]
fn two_threads_render_through_one_renderer_and_keep_their_pixels() {
    static ALONE: Registry = Mutex::new(WeakList::new());
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    const FRAMES: usize = 60;
    let contents = [content(10), content(230)];
    let expected = [alone(&ALONE, &contents[0]), alone(&ALONE, &contents[1])];
    let windows = [
        open(&REGISTRY, VelloRendererOptions::default()),
        open(&REGISTRY, VelloRendererOptions::default()),
    ];
    assert!(shares_renderer(&windows[0], &windows[1]));
    let start = Barrier::new(2);
    thread::scope(|scope| {
        for ((mut renderer, content), expected) in windows.into_iter().zip(&contents).zip(&expected)
        {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for frame in 0..FRAMES {
                    let scene = scene(content);
                    present(&mut renderer, &scene);
                    assert!(
                        read_back(&renderer, &scene).eq(expected),
                        "frame {frame} of seed {} changed",
                        content.seed
                    );
                }
            });
        }
    });
}

#[test]
#[ignore = "needs a GPU adapter"]
fn suspending_and_resuming_one_window_leaves_the_other_rendering() {
    static ALONE: Registry = Mutex::new(WeakList::new());
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    const CYCLES: usize = 8;
    let (steady, cycled) = (content(60), content(180));
    let expected = [alone(&ALONE, &steady), alone(&ALONE, &cycled)];
    let mut first = open(&REGISTRY, VelloRendererOptions::default());
    let mut second = open(&REGISTRY, VelloRendererOptions::default());
    let shared: Weak<SharedRenderer> = Arc::downgrade(&active(&first).renderer);
    let done = AtomicBool::new(false);
    let frames = thread::scope(|scope| {
        let rendering = scope.spawn(|| {
            let mut frames = 0;
            while !done.load(Ordering::Acquire) || frames < 20 {
                let scene = scene(&steady);
                present(&mut first, &scene);
                assert!(read_back(&first, &scene).eq(&expected[0]), "frame {frames}");
                frames += 1;
            }
            frames
        });
        for _ in 0..CYCLES {
            reopen(&mut second);
            assert!(Weak::ptr_eq(
                &shared,
                &Arc::downgrade(&active(&second).renderer)
            ));
            let scene = scene(&cycled);
            present(&mut second, &scene);
            assert!(read_back(&second, &scene).eq(&expected[1]));
        }
        done.store(true, Ordering::Release);
        rendering.join().expect("the steady window kept rendering")
    });
    assert!(frames >= 20);
}

#[test]
#[ignore = "needs a GPU adapter"]
fn a_lost_device_is_not_handed_to_the_next_window() {
    static ALONE: Registry = Mutex::new(WeakList::new());
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    let yellow = content(250);
    let expected = alone(&ALONE, &yellow);
    let first = open(&REGISTRY, VelloRendererOptions::default());
    let lost = device(&first).device.clone();
    lost.destroy();
    let _ = lost.poll(wgpu::PollType::wait_indefinitely());
    let mut second = open(&REGISTRY, VelloRendererOptions::default());
    assert!(Arc::ptr_eq(
        &first.wgpu_context.pool,
        &second.wgpu_context.pool
    ));
    assert_ne!(device(&second).device, lost);
    assert!(!shares_renderer(&first, &second));
    assert_eq!(second.wgpu_context.pool.device_count(), 1);
    let scene = scene(&yellow);
    present(&mut second, &scene);
    assert!(read_back(&second, &scene).eq(&expected));
}

#[test]
#[ignore = "needs a GPU adapter"]
fn a_device_lost_while_a_window_attaches_does_not_return_to_the_pool() {
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    let options = VelloRendererOptions::default();
    let first = open(&REGISTRY, options.clone());
    let pool = Arc::clone(&first.wgpu_context.pool);
    let surface = pool
        .instance()
        .create_surface(HiddenWindow::new())
        .expect("a surface for the second window");
    let device = pool
        .compatible_device(&surface)
        .expect("the first window's device");
    device.handle.device.destroy();
    let _ = device
        .handle
        .device
        .poll(wgpu::PollType::wait_indefinitely());
    assert!(pool.compatible_device(&surface).is_none());
    let _attached = pool.attach(device, &surface, &renderer_key(&options));
    assert!(pool.compatible_device(&surface).is_none());
    assert_eq!(pool.device_count(), 0);
}
