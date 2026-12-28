#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod board;
mod bridge;
mod control;
#[cfg(test)]
mod integration;
mod mcp;
mod metrics;
mod ocr;
mod receiver;
mod settings;
mod ui;
mod video;

use control::Control;
use std::{path::PathBuf, sync::Arc, time::Duration};
use video::{Size, Video};

#[derive(Clone)]
struct Hub {
    video: Video,
    control: Control,
    encoders: Arc<tokio::sync::Semaphore>,
    activity: metrics::History,
    wake_desktop: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Hub {
    fn new(dir: PathBuf, size: Size) -> Self {
        let video = Video::new();
        let source = video.clone();
        let gate = video.clone();
        let control = Control::new(dir, move || {
            let f = source.latest()?;
            Ok((f.rgb.clone(), f.time, f.seq, f.epoch))
        })
        .with_screen(size)
        .with_input_gate(move || gate.input_allowed());
        Self {
            video,
            control,
            encoders: Arc::new(tokio::sync::Semaphore::new(2)),
            activity: Default::default(),
            wake_desktop: None,
        }
    }
    fn size(&self) -> Size {
        self.control.size()
    }
    fn record(&self, local: bool, name: &'static str, duration: Duration, ok: bool) {
        self.activity.record(local, name, duration, ok);
        if !local && matches!(name, "safety_hold" | "set_screen_size") {
            if let Some(wake) = &self.wake_desktop {
                wake();
            }
        }
    }
}

fn main() -> eframe::Result {
    if let Some(code) = bridge::command() {
        std::process::exit(code);
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()
        .expect("Tokio");
    let _active = rt.enter();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/brand/icon.png"))
        .expect("bundled LumaPort icon");
    let initial = [960.0, 690.0];
    #[cfg(debug_assertions)]
    let initial = std::env::var("LUMAPORT_TEST_SIZE")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some([w.parse().ok()?, h.parse().ok()?])
        })
        .unwrap_or(initial);
    let options = eframe::NativeOptions {
        viewport: ui::viewport(
            eframe::egui::ViewportBuilder::default()
                .with_inner_size(initial)
                .with_min_inner_size([720., 390.])
                .with_icon(icon),
        ),
        ..Default::default()
    };
    #[cfg(debug_assertions)]
    let options = if std::env::var_os("LUMAPORT_LAYOUT_TEST").is_some()
        && std::env::var_os("LUMAPORT_TEST_BACKGROUND").is_some()
    {
        eframe::NativeOptions {
            viewport: options.viewport.with_active(false),
            ..options
        }
    } else {
        options
    };
    let result = launch(options);
    drop(_active);
    rt.shutdown_timeout(Duration::from_secs(3));
    result
}

fn launch(options: eframe::NativeOptions) -> eframe::Result {
    let started = std::cell::Cell::new(false);
    let run = |settings| {
        eframe::run_native(
            "LumaPort · 映控",
            settings,
            Box::new(|cc| {
                started.set(true);
                Ok(ui::Desktop::open(cc))
            }),
        )
    };
    #[cfg(windows)]
    {
        // OpenGL via WGL can be missing on Windows, especially over remote desktop.
        // Limit presentation latency on modern drivers and keep a legacy fallback.
        let mut gpu = options.clone();
        gpu.renderer = eframe::Renderer::Wgpu;
        // One frame in flight frequently blocked acquisition across two
        // refreshes. Two keeps vsync and lets the next upload overlap.
        gpu.wgpu_options.desired_maximum_frame_latency = Some(2);
        #[cfg(debug_assertions)]
        if std::env::var_os("LUMAPORT_LAYOUT_TEST").is_some() {
            match std::env::var("LUMAPORT_TEST_PRESENT").as_deref() {
                Ok("fifo1") => gpu.wgpu_options.desired_maximum_frame_latency = Some(1),
                Ok("immediate") => {
                    gpu.wgpu_options.desired_maximum_frame_latency = Some(1);
                    gpu.wgpu_options.present_mode = wgpu::PresentMode::AutoNoVsync;
                }
                _ => {}
            }
        }
        let gl = eframe::NativeOptions {
            renderer: eframe::Renderer::Glow,
            ..options
        };
        let (preferred, fallback) = match std::env::var("LUMAPORT_RENDERER").as_deref() {
            Ok("gl") => (gl, gpu),
            _ => (gpu, gl),
        };
        let result = run(preferred);
        // Never restart services, reopen a device or hide a runtime error.
        if let (Err(error), false) = (&result, started.get()) {
            eprintln!("Renderer initialization failed ({error}), trying the alternative");
            return run(fallback);
        }
        result
    }
    #[cfg(not(windows))]
    run(options)
}
