mod chrome;
mod controls;
#[cfg(debug_assertions)]
mod demo;
mod diagnostics;
mod illustration;
mod input;
mod jobs;
#[cfg(target_os = "macos")]
pub(crate) mod mac_activity;
mod motion;
use jobs::Task;
mod panel;
mod reconnect;
mod reduce;
mod stage;
#[cfg(test)]
pub(crate) mod tests;
mod theme;
mod window;
pub(crate) use window::viewport;

use crate::{
    board,
    control::Link,
    mcp, receiver,
    settings::{secret, Reconnect, Settings},
    video::Size,
    Hub,
};
use anyhow::Result;
use eframe::egui::*;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicU8, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant},
};
use theme::*;

#[derive(PartialEq, Eq, Clone, Copy, Hash)]
enum Page {
    Desk,
    Settings,
    Mcp,
}

enum Outcome {
    Linked(Value, Size, Option<Reconnect>),
    Connected(Value, Size),
    Disconnected,
    Board(board::Info),
    Done(String),
}
enum Msg {
    Air(receiver::Event),
    Attached(bool),
    AdaptiveTier(receiver::QualityTier),
    Stopped(Option<String>),
    Server(Result<u16>),
    Job(Result<Outcome>),
    Ports(Result<Vec<board::Port>>, bool),
    SaveFailed(String),
}

#[derive(Clone, Copy)]
struct SizeChange {
    size: Size,
    source: Size,
    stream: Option<u64>,
    retries: u8,
    ready: Instant,
}

impl SizeChange {
    fn current(self, hub: &Hub) -> bool {
        self.stream == hub.video.preview().0.map(|f| f.epoch)
    }

    fn retry(&mut self, error: &anyhow::Error) -> bool {
        // A controller operation can occupy the link across the first frame.
        // Never repeat validation, disk or transport failures.
        if self.retries >= 4 || !error.to_string().starts_with("busy:") {
            return false;
        }
        self.ready = Instant::now() + Duration::from_millis(200 << self.retries);
        self.retries += 1;
        true
    }
}

#[derive(Default)]
struct BoardUi {
    retry: reconnect::Retry,
    restored: bool,
    ports: Vec<board::Port>,
    scanning: bool,
    expanded: bool,
    pointer_open: bool,
    last_scan: Option<Instant>,
    address: String,
    key: String,
    port: String,
    info: Option<board::Info>,
    ssid: String,
    password: String,
    confirm: bool,
    progress: Option<Arc<AtomicU8>>,
}

pub struct Desktop {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    hub: Hub,
    prefs: Settings,
    writer: Option<crate::settings::Writer>,
    ctx: Context,
    panel: Option<Page>,
    server: Option<Result<u16>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    display: Arc<receiver::AdaptiveDisplay>,
    air: String,
    error: Option<String>,
    receiver_error: Option<String>,
    notice: Option<(String, Instant)>,
    pin_visible: bool,
    compatibility: bool,
    restart_air: bool,
    stopping: bool,
    task: Option<Task>,
    task_start: Instant,
    route_check: Option<Instant>,
    board: BoardUi,
    wifi: bool,
    device: Option<Value>,
    size: Size,
    synced_size: Size,
    profiles: Vec<crate::control::ProfileSummary>,
    detected_model: Option<String>,
    suggested: Option<Size>,
    manual_size_override: bool,
    size_change: Option<SizeChange>,
    auto_sized_epoch: Option<u64>,
    auto_cal_attempt: Option<(u64, Size)>,
    auto_cal_note: Option<String>,
    stage_rect: Option<Rect>,
    motion: motion::Motion,
    artwork: illustration::Artwork,
    preview: Option<TextureHandle>,
    seq: u64,
    pointer_down: Option<input::Capture>,
    input: input::PreviewInput,
    typing: String,
    typed: Arc<AtomicUsize>,
    refocus_text: bool,
    shortcut_keys: bool,
    show_diagnostics: bool,
    preview_window: diagnostics::PreviewWindow,
    #[cfg(target_os = "macos")]
    mirror_activity: Option<mac_activity::MirrorActivity>,
    renderer: &'static str,
    #[cfg(debug_assertions)]
    debug_frame: usize,
    #[cfg(debug_assertions)]
    replay: Option<demo::Replay>,
    // Drop only after the writer has flushed and the session is stopped.
    _instance: Option<std::fs::File>,
}

struct StartupNotice {
    already_running: bool,
}

impl eframe::App for StartupNotice {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let c = palette(ctx.style().visuals.dark_mode);
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas))
            .show(ctx, |ui| {
                let bar = ui
                    .max_rect()
                    .with_max_y(ui.max_rect().top() + window::height(ui));
                window::titlebar(ui, bar, bar.right(), false);
                let (title, tip) = if self.already_running {
                    (
                        "LumaPort 已在运行",
                        "请切回已打开的窗口操作。当前窗口未连接控制板。",
                    )
                } else {
                    (
                        "无法打开用户设置",
                        "请检查用户目录和 .config/lumaport 的读写权限，再重新打开。",
                    )
                };
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.5 - 70.).max(0.));
                    ui.heading(title);
                    ui.add_space(12.);
                    ui.colored_label(c.secondary, tip);
                    ui.add_space(22.);
                    if ui.button("关闭此窗口").clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                });
            });
    }
}

impl Desktop {
    pub fn open(cc: &eframe::CreationContext<'_>) -> Box<dyn eframe::App> {
        setup(&cc.egui_ctx);
        window::install(cc);
        #[cfg(debug_assertions)]
        if let Ok(folder) = std::env::var("LUMAPORT_LAYOUT_TEST") {
            let mut app = Self::demo(&cc.egui_ctx, folder.into());
            if cc.gl.is_none() {
                app.renderer = "wgpu";
            }
            return Box::new(app);
        }
        let (dir, instance) = match Settings::dir().and_then(|dir| {
            let instance = Settings::claim(&dir)?;
            Ok((dir, instance))
        }) {
            Ok(pair) => pair,
            Err(error) => {
                return Box::new(StartupNotice {
                    already_running: matches!(
                        error.downcast_ref(),
                        Some(std::fs::TryLockError::WouldBlock)
                    ),
                });
            }
        };
        let (prefs, error) = match Settings::load(&dir) {
            Ok(p) => (p, None),
            Err(e) => (
                Settings::create(&dir),
                Some(format!("未能载入设置，当前使用临时配置。{e:#}")),
            ),
        };
        let mut app = Self::with_settings(&cc.egui_ctx, dir.clone(), prefs, error);
        app._instance = Some(instance);
        if cc.gl.is_none() {
            app.renderer = "wgpu";
        }
        // A damaged settings file must survive temporary defaults and scans.
        if app.error.is_none() {
            let tx = app.tx.clone();
            match crate::settings::Writer::start(dir, move |error| {
                let _ = tx.send(Msg::SaveFailed(error));
            }) {
                Ok(writer) => app.writer = Some(writer),
                Err(e) => app.error = Some(format!("无法保存设置。{e}")),
            }
        }
        app.start_mcp();
        app.start_air(&cc.egui_ctx);
        app.scan();
        // One-time setup for launchers migrating an already selected board.
        // An existing remembered identity always takes precedence.
        if app.writer.is_some() && app.prefs.reconnect.is_none() {
            let mut args = std::env::args_os().skip(1);
            if args.next().is_some_and(|arg| arg == "--connect-usb") {
                if let Some(port) = args
                    .next()
                    .and_then(|arg| arg.into_string().ok())
                    .filter(|port| !port.trim().is_empty())
                {
                    app.open_board(Link::Serial(port), Task::Reconnect);
                }
            }
        }
        Box::new(app)
    }

    fn with_settings(
        ctx: &Context,
        dir: std::path::PathBuf,
        prefs: Settings,
        error: Option<String>,
    ) -> Self {
        let motion = motion::Motion::new();
        if !motion.enabled {
            ctx.all_styles_mut(|s| s.animation_time = 0.);
        }
        let hub = Hub::new(dir, prefs.size);
        hub.control.set_paused(prefs.paused);
        let wifi = matches!(prefs.reconnect, Some(Reconnect::Wifi));
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            tx,
            rx,
            ctx: ctx.clone(),
            hub,
            size: prefs.size,
            synced_size: prefs.size,
            profiles: Vec::new(),
            panel: None,
            server: None,
            stop: None,
            display: Arc::new(receiver::AdaptiveDisplay::new(prefs.quality)),
            board: BoardUi {
                address: prefs.address.clone(),
                key: prefs.board_key.clone(),
                ..Default::default()
            },
            prefs,
            writer: None,
            air: String::new(),
            error,
            receiver_error: None,
            notice: None,
            pin_visible: false,
            compatibility: false,
            restart_air: false,
            stopping: false,
            task: None,
            task_start: Instant::now(),
            route_check: None,
            wifi,
            device: None,
            detected_model: None,
            suggested: None,
            manual_size_override: false,
            size_change: None,
            auto_sized_epoch: None,
            auto_cal_attempt: None,
            auto_cal_note: None,
            stage_rect: None,
            motion,
            artwork: illustration::Artwork::new(ctx),
            preview: None,
            seq: 0,
            pointer_down: None,
            input: Default::default(),
            typing: String::new(),
            typed: Arc::default(),
            refocus_text: false,
            shortcut_keys: false,
            show_diagnostics: false,
            preview_window: Default::default(),
            #[cfg(target_os = "macos")]
            mirror_activity: None,
            renderer: "OpenGL",
            #[cfg(debug_assertions)]
            debug_frame: 0,
            #[cfg(debug_assertions)]
            replay: None,
            _instance: None,
        };
        app.profiles = app.hub.control.profiles();
        app
    }

    fn save(&mut self) {
        if let Some(writer) = &self.writer {
            if let Err(e) = writer.save(&self.prefs) {
                self.error = Some(format!("未能保存设置。{e:#}"));
            }
        }
    }

    fn toast(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), Instant::now()));
    }

    fn start_mcp(&mut self) {
        self.server = None;
        let (mut hub, port, token, tx) = (
            self.hub.clone(),
            self.prefs.port,
            self.prefs.mcp_key.clone(),
            self.tx.clone(),
        );
        let ctx = self.ctx.clone();
        let wake = ctx.clone();
        hub.wake_desktop = Some(Arc::new(move || wake.request_repaint()));
        tokio::spawn(async move {
            if let Err(e) = mcp::serve(hub, port, &token, |p| {
                let _ = tx.send(Msg::Server(Ok(p)));
                ctx.request_repaint();
            })
            .await
            {
                let _ = tx.send(Msg::Server(Err(e)));
                ctx.request_repaint();
            }
        });
    }

    fn reset_adaptation(&mut self) {
        self.size_change = None;
        self.manual_size_override = false;
        self.detected_model = None;
        self.suggested = None;
        self.auto_sized_epoch = None;
        self.auto_cal_attempt = None;
        self.auto_cal_note = None;
    }

    fn stop_air(&mut self, switch: bool) {
        let Some(stop) = self.stop.take() else {
            return;
        };
        self.stopping = true;
        self.cancel_pointer();
        self.hub.control.interrupt();
        self.hub.video.stop();
        self.reset_adaptation();
        self.pin_visible = false;
        self.typing.clear();
        if switch {
            self.compatibility = !self.compatibility;
            self.restart_air = true;
            self.receiver_error = None;
        }
        self.air = "关闭中".into();
        let _ = stop.send(());
    }

    fn start_air(&mut self, ctx: &Context) {
        if self.stopping || self.stop.is_some() {
            return;
        }
        self.air = "启动中".into();
        self.receiver_error = None;
        self.hub.control.interrupt();
        self.reset_adaptation();
        self.hub.video.reset(true);
        self.pin_visible = false;
        let (stop, rx) = tokio::sync::oneshot::channel();
        self.stop = Some(stop);
        let tx = self.tx.clone();
        let out = tx.clone();
        let pin = (!self.compatibility).then(|| self.prefs.pin.clone());
        let display = self.display.clone();
        let hub = self.hub.clone();
        let state_changed = ctx.clone();
        let stopped = ctx.clone();
        tokio::spawn(async move {
            use crate::bridge::Update;
            let result = crate::bridge::attach(
                hub.clone(),
                pin,
                display,
                move |update| {
                    let message = match update {
                        Update::Status(e) => Some(Msg::Air(e)),
                        Update::Attached { compatibility } => Some(Msg::Attached(compatibility)),
                        Update::Tier(tier) => Some(Msg::AdaptiveTier(tier)),
                        Update::Frame => None,
                    };
                    if let Some(message) = message {
                        let _ = out.send(message);
                    }
                    state_changed.request_repaint();
                },
                rx,
            )
            .await;
            hub.control.interrupt();
            hub.video.stop();
            let _ = tx.send(Msg::Stopped(result.err().map(|e| format!("{e:#}"))));
            stopped.request_repaint();
        });
    }

    fn maybe_auto_adapt(&mut self) {
        if self.task.is_some() {
            return;
        }
        // A retry belongs to the original frame generation and initial size.
        // An explicit desktop selection replaces this request; a size change
        // through MCP also takes precedence.
        if let Some(change) = self.size_change.take() {
            if !self.manual_size_override
                && change.current(&self.hub)
                && self.hub.size() == change.source
            {
                if change.ready <= Instant::now() {
                    self.start_size_change(change, true);
                } else {
                    self.ctx.request_repaint_after(
                        change.ready.saturating_duration_since(Instant::now()),
                    );
                    self.size_change = Some(change);
                }
                return;
            }
        }
        // 1. Auto-detect screen size from the first confirmed frame if model wasn't reported.
        if let Ok(frame) = self.hub.video.latest() {
            if !self.manual_size_override {
                if let Some(size) = self.suggested.take().filter(|size| *size != self.size) {
                    self.apply_size(size, true);
                    return;
                }
            }
            if self.auto_sized_epoch != Some(frame.epoch) && !self.manual_size_override {
                self.auto_sized_epoch = Some(frame.epoch);
                if self.detected_model.is_none() {
                    let (fw, fh) = frame.rgb.dimensions();
                    if let Some(sug) = self.hub.control.suggest_size(fw, fh) {
                        self.detected_model = Some(sug.label.clone());
                        let (sw, sh) = (fw.min(fh) as f64, fw.max(fh) as f64);
                        let cur_aspect = self.size.0 as f64 / self.size.1.max(1) as f64;
                        let frame_aspect = sw / sh.max(1.0);
                        if (sug.width, sug.height) != self.size
                            && ((cur_aspect / frame_aspect - 1.0).abs() > 0.015
                                || [2u32, 3u32].into_iter().any(|s| {
                                    fw.min(fh).abs_diff(sug.width * s) <= 4
                                        && fw.max(fh).abs_diff(sug.height * s) <= 4
                                }))
                        {
                            self.apply_size((sug.width, sug.height), true);
                            return;
                        }
                    }
                }
            }

            // 2. Auto-calibrate pointer once when board is connected, mirror is confirmed & portrait,
            //    and this device profile is not yet calibrated.
            let needs_cal = self.device.as_ref().is_some_and(|d| {
                d["calibrated"] != true && matches!(d["route"].as_str(), Some("ble" | "usb"))
            });
            if needs_cal
                && !self.board.restored
                && !self.hub.control.paused()
                && !frame.map(self.size).landscape()
                && self.auto_cal_attempt != Some((frame.epoch, self.size))
            {
                self.auto_cal_attempt = Some((frame.epoch, self.size));
                self.auto_cal_note = None;
                self.auto_calibrate();
            }
        }
    }

    fn poll(&mut self) {
        while let Ok(message) = self.rx.try_recv() {
            match message {
                Msg::SaveFailed(e) => self.error = Some(e),
                Msg::Ports(result, manual) => {
                    self.board.scanning = false;
                    if self.board.progress.is_some() {
                        continue;
                    }
                    match result {
                        Ok(ports) => {
                            if ports != self.board.ports || manual {
                                self.board.ports = ports;
                                self.board.confirm = false;
                                if !self.board.ports.iter().any(|p| p.name == self.board.port) {
                                    self.board.port = match self.board.ports.as_slice() {
                                        [only] => only.name.clone(),
                                        _ => String::new(),
                                    };
                                    self.board.info = None;
                                }
                            }
                        }
                        Err(e) if manual => self.error = Some(format!("{e:#}")),
                        Err(_) => {}
                    }
                }
                Msg::Server(s) => self.server = Some(s),
                Msg::Attached(compatibility) => {
                    if !self.stopping {
                        self.compatibility = compatibility;
                    }
                }
                Msg::AdaptiveTier(tier) => {
                    self.toast(format!(
                        "已根据网络状况调整默认画质为「{}」（下次重连生效）",
                        tier.label()
                    ));
                }
                Msg::Stopped(err) => {
                    self.stop = None;
                    self.stopping = false;
                    self.hub.control.interrupt();
                    self.hub.video.stop();
                    self.reset_adaptation();
                    self.typing.clear();
                    self.air = "已停止".into();
                    self.receiver_error = err;
                    if std::mem::take(&mut self.restart_air) && self.receiver_error.is_none() {
                        self.start_air(&self.ctx.clone());
                    }
                }
                Msg::Air(_) if self.stopping => {}
                Msg::Air(e) => match e {
                    receiver::Event::Ready => self.air = "等待投屏".into(),
                    receiver::Event::Disconnected => {
                        self.typing.clear();
                        self.pin_visible = false;
                        self.air = "等待投屏".into();
                        self.reset_adaptation();
                    }
                    receiver::Event::PinPrompt => {
                        self.pin_visible = true;
                        self.air = "请在手机输入配对码".into();
                    }
                    receiver::Event::ClientInfo { model } => {
                        if !matches!(self.task, Some(Task::Size | Task::AutoSize)) {
                            self.size_change = None;
                        }
                        let suggestion = self.hub.control.suggest_for_model(&model);
                        self.suggested = suggestion.as_ref().map(|s| (s.width, s.height));
                        self.detected_model = suggestion.map(|s| s.label);
                        self.auto_sized_epoch = None;
                    }
                    receiver::Event::Negotiating => self.air = "正在连接".into(),
                    receiver::Event::WaitingVideo => self.air = "等待画面".into(),
                    receiver::Event::Connected => {
                        self.receiver_error = None;
                        self.pin_visible = false;
                        self.air = if self.compatibility && !self.hub.video.input_allowed() {
                            "待确认"
                        } else {
                            "正在投屏"
                        }
                        .into()
                    }
                    receiver::Event::Error(e) => self.receiver_error = Some(e),
                },
                Msg::Job(res) => {
                    self.pointer_down = None;
                    self.input.pending = None;
                    let prior = self.task.take();
                    let flashed = self.board.progress.take().is_some();
                    if matches!(prior, Some(Task::Size | Task::AutoSize)) {
                        let Some(mut change) = self.size_change.take() else {
                            continue;
                        };
                        // A late result must not reinstate the previous phone's override.
                        let expected = if res.is_ok() {
                            change.size
                        } else {
                            change.source
                        };
                        if !change.current(&self.hub) || expected != self.hub.size() {
                            continue;
                        }
                        if prior == Some(Task::AutoSize)
                            && res.as_ref().is_err_and(|e| change.retry(e))
                        {
                            self.size_change = Some(change);
                            continue;
                        }
                        if prior == Some(Task::AutoSize) && res.is_err() {
                            // Never auto-calibrate the old size after giving up.
                            self.auto_cal_attempt = change.stream.map(|id| (id, change.source));
                        }
                        if res.is_ok() && prior == Some(Task::Size) {
                            self.manual_size_override = true;
                        }
                    }
                    match res {
                        Err(e) if prior == Some(Task::Reconnect) => self.retry_failed(&e),
                        Err(_) if prior == Some(Task::CheckRoute) => {
                            // Busy input takes priority. A transport failure is
                            // handled below through Control::take_link_loss.
                        }
                        Err(e) => {
                            self.handle_job_error(prior, &e);
                            if prior == Some(Task::VerifyPointer) {
                                // Do not hide a transport error behind the diagnostics modal.
                                if self.error.is_some() {
                                    self.show_diagnostics = false;
                                }
                                if self.device.is_some() {
                                    self.action("check_route", json!({}));
                                }
                            }
                            if prior == Some(Task::Type) {
                                self.refocus_text = false;
                                let confirmed = self.typed.load(Ordering::Acquire);
                                let total = self.typing.len();
                                if confirmed > 0
                                    && confirmed <= total
                                    && self.typing.is_char_boundary(confirmed)
                                {
                                    self.typing.drain(..confirmed);
                                    let sent =
                                        format!("控制板已确认 {confirmed} / {total} 个字符。");
                                    self.error = Some(format!(
                                        "{sent}已保留未确认部分，请核对手机后再发送。"
                                    ));
                                } else if total > 0 && self.error.is_none() {
                                    self.toast("输入已中止，请先核对手机上已显示的内容。");
                                }
                            }
                        }
                        Ok(Outcome::Linked(data, size, target)) => {
                            self.linked(data, size, target, prior == Some(Task::Reconnect));
                        }
                        Ok(Outcome::Connected(data, _)) if prior == Some(Task::CheckRoute) => {
                            self.device = Some(data);
                        }
                        Ok(Outcome::Connected(data, size)) => {
                            self.update_device(data, size);
                            if prior == Some(Task::AutoCalibrate) {
                                self.toast("指针已自动校准");
                            } else if prior == Some(Task::Calibrate) {
                                self.toast("指针校准完成");
                            }
                        }
                        Ok(Outcome::Disconnected) => {
                            self.clear_device();
                            self.profiles = self.hub.control.profiles();
                        }
                        Ok(Outcome::Board(info)) => {
                            self.board.key = self.prefs.board_key.clone();
                            if let Some(ip) = &info.ip {
                                self.board.address = format!("{ip}:7777");
                                if prior == Some(Task::Configure) {
                                    self.prefs.address = self.board.address.clone();
                                    self.save();
                                }
                            }
                            self.board.info = Some(info);
                            self.toast("已更新控制板信息");
                        }
                        Ok(Outcome::Done(message)) => {
                            if prior == Some(Task::Type) {
                                self.typing.clear();
                            }
                            if !message.is_empty() {
                                self.toast(message);
                            }
                        }
                    }
                    if flashed {
                        self.board.port.clear();
                        self.board.ports.clear();
                    }
                }
            }
        }
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        #[cfg(debug_assertions)]
        if self.debug_frame == 0
            && std::env::var_os("LUMAPORT_LAYOUT_TEST").is_some()
            && std::env::var_os("LUMAPORT_TEST_UPLOAD").is_some()
        {
            self.debug_frame = 55;
            demo::benchmark_upload(_frame);
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        // A 720p display at 150% can leave only about 400 logical points
        // after Windows reserves the taskbar and window decorations.
        #[cfg(windows)]
        if ctx.cumulative_frame_nr() == 0 && self._instance.is_some() {
            let small = ctx.input(|i| {
                i.viewport()
                    .monitor_size
                    .is_some_and(|size| size.y < 772. || size.x < 980.)
            });
            if small {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
        }
        self.render(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.cancel_pointer();
        self.sync_pause();
        self.hub.control.set_paused(true);
        // Drop the subscription, leaving the phone's AirPlay socket alone.
        self.stop.take();
        self.hub.video.stop();
        let _ = self.hub.control.disconnect();
    }
}

impl Desktop {
    fn render(&mut self, ctx: &Context) {
        // Keep UI size synced when an MCP client changes screen size externally.
        let hub_size = self.hub.size();
        if hub_size != self.synced_size {
            self.synced_size = hub_size;
            self.size = hub_size;
            self.prefs.size = hub_size;
            self.profiles = self.hub.control.profiles();
            if let Some(data) = &mut self.device {
                data["calibrated"] = json!(self
                    .profiles
                    .iter()
                    .any(|p| p.calibrated && (p.width, p.height) == hub_size));
                data["width"] = json!(hub_size.0);
                data["height"] = json!(hub_size.1);
            }
            self.input.fast_reset();
            self.auto_cal_attempt = None;
            self.auto_cal_note = None;
            self.save();
        }
        self.poll();
        self.sync_pause();
        if self.panel != Some(Page::Desk) || ctx.input(|i| !i.focused || i.pointer.any_pressed()) {
            self.refocus_text = false;
        }
        self.check_board();
        if self
            .board
            .last_scan
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
            && self.task.is_none()
            && (self.panel == Some(Page::Settings)
                || (self.panel == Some(Page::Desk) && self.device.is_none() && !self.wifi))
        {
            self.refresh_ports(false);
        }
        self.maybe_auto_adapt();
        self.sync_input();
        ctx.request_repaint_after(Duration::from_millis(if self.task.is_some() {
            70
        } else {
            320
        }));
        if ctx.input(|i| i.viewport().close_requested()) && self.stopping {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.toast("正在停止接收");
        } else if ctx.input(|i| i.viewport().close_requested())
            && matches!(self.task, Some(Task::Flash | Task::Configure))
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.toast("正在写入控制板，请等待完成后再关闭");
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.device.is_some() || self.task.is_some() {
                // Emergency stop must never resize or move the target under the pointer.
                self.pause(true);
            } else if !self.show_diagnostics {
                self.open_panel(None);
            }
        }
        if !self.show_diagnostics
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Comma))
        {
            self.open_panel(Some(Page::Settings));
        }
        let c = palette(ctx.style().visuals.dark_mode);
        // Never add bottom panels that steal CentralPanel height and resize the mirrored screen.
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas))
            .show(ctx, |ui| self.stage(ui));

        // Anchor floating error and toast overlays over the stage so the mirror size never shifts.
        let stage = self
            .stage_rect
            .unwrap_or_else(|| ctx.input(|i| i.viewport_rect()));
        let overlay_w = (stage.width() - 32.).clamp(220., 520.);
        let mut toast_y = stage.bottom() - 62.;

        if let Some(error) = self.error.clone().or_else(|| self.receiver_error.clone()) {
            let resp = Area::new("err_overlay".into())
                .fade_in(false)
                .movable(false)
                .fixed_pos(pos2(stage.center().x, stage.bottom() - 62.))
                .pivot(Align2::CENTER_BOTTOM)
                .order(Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(c.panel)
                        .stroke(Stroke::new(1_f32, c.error.gamma_multiply(0.55)))
                        .corner_radius(10)
                        .shadow(Shadow {
                            offset: [0, 4],
                            blur: 14,
                            spread: 0,
                            color: Color32::from_black_alpha(64),
                        })
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(overlay_w - 28.);
                            ui.horizontal_top(|ui| {
                                let width = ui.available_width() - 60.;
                                ui.allocate_ui(vec2(width, 0.), |ui| {
                                    let text =
                                        RichText::new(jobs::short_message(&error)).color(c.error);
                                    ui.add(Label::new(text).wrap());
                                });
                                if ui.button("关闭").clicked() && self.error.take().is_none() {
                                    self.receiver_error = None;
                                }
                            });
                        });
                });
            toast_y = resp.response.rect.top() - 10.;
        }

        if let Some((text, when)) = &self.notice {
            if when.elapsed().as_secs_f32() < 3.5 {
                Area::new("toast".into())
                    .fade_in(false)
                    .movable(false)
                    .fixed_pos(pos2(stage.center().x, toast_y))
                    .pivot(Align2::CENTER_BOTTOM)
                    .order(Order::Tooltip)
                    .show(ctx, |ui| {
                        Frame::new()
                            .fill(c.text)
                            .inner_margin(Margin::symmetric(18, 10))
                            .corner_radius(10)
                            .show(ui, |ui| {
                                ui.set_max_width(overlay_w);
                                ui.colored_label(c.panel, text);
                            });
                    });
            } else {
                self.notice = None;
            }
        }
        if self.show_diagnostics {
            self.diagnostics(ctx);
        }
        #[cfg(debug_assertions)]
        self.snapshot(ctx);
    }
}
