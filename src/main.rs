#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod board;
mod control;
#[cfg(test)]
mod integration;
mod mcp;
mod receiver;
mod settings;
mod ui;
mod video;

use control::Control;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use video::{Size, Video};

#[derive(Clone)]
struct Hub {
    video: Video,
    control: Control,
    dimensions: Arc<RwLock<Size>>,
    encoders: Arc<tokio::sync::Semaphore>,
    activity: Arc<Mutex<VecDeque<Invocation>>>,
}

#[derive(Clone)]
struct Invocation {
    name: &'static str,
    duration: Duration,
    ok: bool,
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
        .with_input_gate(move || gate.input_allowed());
        Self {
            video,
            control,
            dimensions: Arc::new(RwLock::new(size)),
            encoders: Arc::new(tokio::sync::Semaphore::new(2)),
            activity: Default::default(),
        }
    }
    fn size(&self) -> Size {
        *self.dimensions.read().unwrap()
    }
    fn record(&self, name: &'static str, duration: Duration, ok: bool) {
        let mut history = self.activity.lock().unwrap();
        history.push_front(Invocation { name, duration, ok });
        history.truncate(64);
    }
}

fn main() -> eframe::Result {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()
        .expect("Tokio");
    let _active = rt.enter();
    let icon = eframe::egui::IconData {
        width: 256,
        height: 256,
        rgba: include_bytes!(concat!(env!("OUT_DIR"), "/icon.rgba")).to_vec(),
    };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1040., 732.])
            .with_min_inner_size([840., 610.])
            .with_icon(icon),
        ..Default::default()
    };
    let result = eframe::run_native(
        "LumaPort · 映控",
        options,
        Box::new(|cc| Ok(Box::new(ui::Desktop::new(cc)))),
    );
    drop(_active);
    rt.shutdown_timeout(Duration::from_secs(3));
    result
}
