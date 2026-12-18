// Hide the console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ffmpeg;
mod theme;
mod ui;

use anyhow::{Context as _, Result};
use glow::HasContext;
use glutin::config::ConfigTemplateBuilder;
use glutin::context::{ContextAttributesBuilder, NotCurrentGlContext};
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::surface::{GlSurface, SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::DisplayBuilder;
use imgui_winit_support::{HiDpiMode, WinitPlatform};
use raw_window_handle::HasWindowHandle;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};
use winit::dpi::LogicalSize;
use winit::event::{Event, WindowEvent};
use winit::event_loop::{ControlFlow, EventLoop};
use winit::window::Window;

#[allow(deprecated)] // EventLoop::run keeps this short and is still supported.
fn main() -> Result<()> {
    let event_loop = EventLoop::new()?;

    // Window and OpenGL context.s
    let attributes = Window::default_attributes()
        .with_title("VidShrink")
        .with_inner_size(LogicalSize::new(720.0, 760.0));
    let (window, config) = DisplayBuilder::new()
        .with_window_attributes(Some(attributes))
        .build(&event_loop, ConfigTemplateBuilder::new(), |mut c| c.next().expect("no OpenGL config"))
        .map_err(|e| anyhow::anyhow!("OpenGL setup failed: {e}"))?;
    let window = window.context("no window")?;
    let handle = window.window_handle()?.as_raw();
    let context_attributes = ContextAttributesBuilder::new().build(Some(handle));
    let context = unsafe { config.display().create_context(&config, &context_attributes)? };
    let size = window.inner_size();
    let surface_attributes = SurfaceAttributesBuilder::<WindowSurface>::new().build(
        handle,
        NonZeroU32::new(size.width.max(1)).unwrap(),
        NonZeroU32::new(size.height.max(1)).unwrap(),
    );
    let surface = unsafe { config.display().create_window_surface(&config, &surface_attributes)? };
    let context = context.make_current(&surface)?;
    let _ = surface.set_swap_interval(&context, SwapInterval::Wait(NonZeroU32::MIN));
    let gl = unsafe {
        glow::Context::from_loader_function_cstr(|s| context.display().get_proc_address(s).cast())
    };

    // Dear ImGui.
    let mut imgui = imgui::Context::create();
    imgui.set_ini_filename(None);
    theme::apply(imgui.style_mut());
    let mut platform = WinitPlatform::new(&mut imgui);
    platform.attach_window(imgui.io_mut(), &window, HiDpiMode::Default);
    load_font(&mut imgui, window.scale_factor() as f32);
    let mut renderer = imgui_glow_renderer::AutoRenderer::new(gl, &mut imgui)
        .map_err(|e| anyhow::anyhow!("renderer setup failed: {e}"))?;

    let mut app = ui::App::default();
    // Supports dragging one or more videos onto the exe.
    for path in std::env::args_os().skip(1) {
        app.add(path.into());
    }

    let mut last_frame = Instant::now();
    event_loop.run(move |event, target| match event {
        Event::NewEvents(_) => {
            let now = Instant::now();
            imgui.io_mut().update_delta_time(now - last_frame);
            last_frame = now;
        }
        Event::AboutToWait => {
            // Redraw at ~30 fps; plenty for this UI and light on the CPU
            // that ffmpeg wants.
            let next = last_frame + Duration::from_millis(33);
            target.set_control_flow(ControlFlow::WaitUntil(next));
            if platform.prepare_frame(imgui.io_mut(), &window).is_ok() {
                window.request_redraw();
            }
        }
        Event::WindowEvent { event: WindowEvent::RedrawRequested, .. } => {
            unsafe {
                let [r, g, b, a] = theme::BG;
                renderer.gl_context().clear_color(r, g, b, a);
                renderer.gl_context().clear(glow::COLOR_BUFFER_BIT);
            }
            app.update(renderer.gl_context());
            let frame = imgui.frame();
            app.draw(frame);
            platform.prepare_render(frame, &window);
            if let Err(e) = renderer.render(imgui.render()) {
                eprintln!("render error: {e}");
            }
            if let Err(e) = surface.swap_buffers(&context) {
                eprintln!("swap error: {e}");
            }
        }
        Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
            app.shutdown();
            target.exit();
        }
        event => {
            if let Event::WindowEvent { event: WindowEvent::Resized(size), .. } = &event {
                if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
                    surface.resize(&context, w, h);
                }
            }
            if let Event::WindowEvent { event: WindowEvent::DroppedFile(path), .. } = &event {
                app.add(path.clone());
            }
            platform.handle_event(imgui.io_mut(), &window, &event);
        }
    })?;
    Ok(())
}

/// Use Segoe UI when present, rendered sharply on high-DPI screens.
fn load_font(imgui: &mut imgui::Context, scale: f32) {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    if let Ok(data) = std::fs::read(format!("{windir}\\Fonts\\segoeui.ttf")) {
        imgui.fonts().add_font(&[imgui::FontSource::TtfData {
            data: &data,
            size_pixels: (18.0 * scale).round(),
            config: None,
        }]);
        imgui.io_mut().font_global_scale = 1.0 / scale;
    }
}
