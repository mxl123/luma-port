mod panel;
mod stage;
mod theme;

use crate::{
    board,
    control::Link,
    mcp, receiver,
    settings::{secret, Settings},
    video::Size,
    Hub,
};
use anyhow::Result;
use eframe::egui::*;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant},
};
use theme::*;

#[derive(PartialEq, Eq, Clone, Copy, Hash)]
enum Page {
    Desk,
    Board,
    Mcp,
}

enum Outcome {
    Ports(Vec<board::Port>),
    Connected(Value, Size),
    Disconnected,
    Board(board::Info),
    Done(String),
}
enum Msg {
    Air(receiver::Event),
    Stopped(Option<String>),
    Server(Result<u16>),
    Job(Result<Outcome>),
}

#[derive(Default)]
struct BoardUi {
    ports: Vec<board::Port>,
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
    ctx: Context,
    page: Page,
    server: Option<Result<u16>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    air: String,
    error: Option<String>,
    notice: Option<(String, Instant)>,
    pin_visible: bool,
    compatibility: bool,
    restart_air: bool,
    task: Option<&'static str>,
    board: BoardUi,
    wifi: bool,
    fast: bool,
    device: Option<Value>,
    size: Size,
    synced_size: Size,
    profiles: Vec<crate::control::ProfileSummary>,
    preview: Option<TextureHandle>,
    seq: u64,
    pointer_down: Option<(Pos2, Instant, u64)>,
    focus: bool,
    #[cfg(debug_assertions)]
    debug_frame: usize,
}

impl Desktop {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup(&cc.egui_ctx);
        let dir = Settings::dir();
        let (prefs, error) = match Settings::load(&dir) {
            Ok(p) => (p, None),
            Err(e) => (
                Settings::create(&dir),
                Some(format!("未能载入设置，当前使用临时配置。{e:#}")),
            ),
        };
        let hub = Hub::new(dir, prefs.size);
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            tx,
            rx,
            ctx: cc.egui_ctx.clone(),
            hub,
            size: prefs.size,
            synced_size: prefs.size,
            profiles: Vec::new(),
            prefs,
            page: Page::Desk,
            server: None,
            stop: None,
            air: String::new(),
            error,
            notice: None,
            pin_visible: false,
            compatibility: false,
            restart_air: false,
            task: None,
            board: BoardUi::default(),
            wifi: false,
            fast: false,
            device: None,
            preview: None,
            seq: 0,
            pointer_down: None,
            focus: false,
            #[cfg(debug_assertions)]
            debug_frame: 0,
        };
        app.profiles = app.hub.control.profiles();
        app.start_mcp();
        app.start_air(&cc.egui_ctx);
        let settings_error = app.error.take();
        app.scan();
        app.error = settings_error;
        app
    }

    fn save(&mut self) {
        if let Err(e) = self.prefs.save(&Settings::dir()) {
            self.error = Some(format!("未能保存设置。{e:#}"));
        }
    }

    fn toast(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), Instant::now()));
    }

    fn start_mcp(&mut self) {
        self.server = None;
        let (hub, port, token, tx) = (
            self.hub.clone(),
            self.prefs.port,
            self.prefs.mcp_key.clone(),
            self.tx.clone(),
        );
        tokio::spawn(async move {
            if let Err(e) = mcp::serve(hub, port, &token, |p| {
                let _ = tx.send(Msg::Server(Ok(p)));
            })
            .await
            {
                let _ = tx.send(Msg::Server(Err(e)));
            }
        });
    }

    fn start_air(&mut self, ctx: &Context) {
        self.air = "启动中".into();
        self.hub.video.reset(self.compatibility);
        let name = if self.compatibility {
            "LumaPort Link"
        } else {
            "LumaPort"
        };
        let (stop, rx) = tokio::sync::oneshot::channel();
        self.stop = Some(stop);
        let (tx, out, video, pin, ctx) = (
            self.tx.clone(),
            self.tx.clone(),
            self.hub.video.clone(),
            (!self.compatibility).then(|| self.prefs.pin.clone()),
            ctx.clone(),
        );
        let clear = video.clone();
        tokio::spawn(async move {
            let result = receiver::run(
                name.into(),
                pin,
                move |w, h, rgb| {
                    video.publish(w, h, rgb);
                    ctx.request_repaint();
                },
                move |e| {
                    if e == receiver::Event::Disconnected {
                        clear.clear();
                    }
                    let _ = out.send(Msg::Air(e));
                },
                rx,
            )
            .await;
            let _ = tx.send(Msg::Stopped(result.err().map(|e| format!("{e:#}"))));
        });
    }

    fn job(
        &mut self,
        label: &'static str,
        work: impl FnOnce() -> Result<Outcome> + Send + 'static,
    ) {
        if self.task.is_some() {
            return;
        }
        self.task = Some(label);
        self.error = None;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(work)
                .await
                .unwrap_or_else(|e| Err(e.into()));
            let _ = tx.send(Msg::Job(result));
            ctx.request_repaint();
        });
    }

    fn scan(&mut self) {
        self.job("正在查找设备", || Ok(Outcome::Ports(board::ports()?)));
    }

    fn connect(&mut self) {
        let link = if self.wifi {
            Link::Tcp {
                address: self.prefs.address.clone(),
                token: self.prefs.board_key.clone(),
            }
        } else {
            Link::Serial(Some(self.board.port.clone()))
        };
        let size = self.size;
        let hub = self.hub.clone();
        self.job("正在连接", move || {
            let val = hub.control.connect(link, size.0, size.1)?;
            *hub.dimensions.write().unwrap() = size;
            Ok(Outcome::Connected(val, size))
        });
    }

    fn apply_size(&mut self, size: Size) {
        self.size = size;
        let hub = self.hub.clone();
        let connected = self.device.is_some();
        self.job("正在切换分辨率", move || {
            let val = hub.control.set_screen_size(size.0, size.1)?;
            *hub.dimensions.write().unwrap() = size;
            if connected {
                Ok(Outcome::Connected(val, size))
            } else {
                Ok(Outcome::Done(format!(
                    "已切换坐标尺寸为 {} × {}",
                    size.0, size.1
                )))
            }
        });
        if !connected {
            self.synced_size = size;
            self.prefs.size = size;
            self.save();
        }
    }

    fn disconnect(&mut self) {
        let c = self.hub.control.clone();
        self.job("正在释放连接", move || {
            c.disconnect()?;
            Ok(Outcome::Disconnected)
        });
    }

    fn action(&mut self, name: &'static str, args: Value) {
        let hub = self.hub.clone();
        let label = if name == "calibrate" {
            "正在标定，请勿移动指针"
        } else {
            "正在执行"
        };
        self.job(label, move || {
            let start = Instant::now();
            let res = hub.control.call(name, &args);
            hub.record(name, start.elapsed(), res.is_ok());
            let result = res?;
            if name == "status" {
                return Ok(Outcome::Connected(result, hub.size()));
            }
            if name == "calibrate" {
                return Ok(Outcome::Connected(
                    hub.control.call("status", &json!({}))?,
                    hub.size(),
                ));
            }
            Ok(Outcome::Done(String::new()))
        });
    }

    fn maintenance(&mut self, kind: &str) {
        let c = self.hub.control.clone();
        let port = self.board.port.clone();
        let previous = self.device.take();
        self.board.info = None;
        match kind {
            "flash" => {
                self.board.confirm = false;
                let progress = Arc::new(AtomicU8::new(0));
                self.board.progress = Some(progress.clone());
                self.job("正在更新固件，请勿拔线", move || {
                    c.disconnect()?;
                    Ok(Outcome::Done(board::flash(&port, move |v| {
                        progress.store(v, Ordering::Relaxed)
                    })?))
                });
            }
            "wifi" => {
                if self.prefs.board_key.is_empty() {
                    self.prefs.board_key = secret();
                }
                if let Err(e) = self.prefs.save(&Settings::dir()) {
                    self.device = previous;
                    self.error = Some(format!("控制密钥保存失败。{e}"));
                    return;
                }
                let (ssid, pass, key) = (
                    self.board.ssid.clone(),
                    std::mem::take(&mut self.board.password),
                    self.prefs.board_key.clone(),
                );
                self.job("正在配置网络", move || {
                    c.disconnect()?;
                    Ok(Outcome::Board(board::configure_wifi(
                        &port, &ssid, &pass, &key,
                    )?))
                });
            }
            _ => self.job("正在读取设备", move || {
                c.disconnect()?;
                Ok(Outcome::Board(board::inspect(&port)?))
            }),
        }
    }

    fn poll(&mut self) {
        while let Ok(message) = self.rx.try_recv() {
            match message {
                Msg::Server(s) => self.server = Some(s),
                Msg::Stopped(err) => {
                    self.stop = None;
                    self.hub.video.clear();
                    self.air = "已停止".into();
                    if let Some(e) = err {
                        self.error = Some(e);
                    }
                    if std::mem::take(&mut self.restart_air) {
                        self.start_air(&self.ctx.clone());
                    }
                }
                Msg::Air(e) => match e {
                    receiver::Event::Ready | receiver::Event::Disconnected => {
                        self.air = "等待投屏".into()
                    }
                    receiver::Event::Negotiating => self.air = "正在连接".into(),
                    receiver::Event::WaitingVideo => self.air = "等待画面".into(),
                    receiver::Event::Connected => {
                        self.air = if self.compatibility {
                            "待确认"
                        } else {
                            "正在投屏"
                        }
                        .into()
                    }
                    receiver::Event::Error(e) => self.error = Some(e),
                },
                Msg::Job(res) => {
                    let prior = self.task.take();
                    let flashed = self.board.progress.take().is_some();
                    match res {
                        Err(e) => self.error = Some(format!("{e:#}")),
                        Ok(Outcome::Ports(ports)) => {
                            self.board.ports = ports;
                            if !self.board.ports.iter().any(|p| p.name == self.board.port) {
                                self.board.port = self
                                    .board
                                    .ports
                                    .first()
                                    .map(|p| p.name.clone())
                                    .unwrap_or_default();
                                self.board.info = None;
                            }
                            self.board.confirm = false;
                        }
                        Ok(Outcome::Connected(data, size)) => {
                            self.device = Some(data);
                            self.size = size;
                            self.synced_size = size;
                            self.prefs.size = size;
                            self.profiles = self.hub.control.profiles();
                            self.save();
                            if prior == Some("正在标定，请勿移动指针") {
                                self.toast("指针标定完成");
                            }
                        }
                        Ok(Outcome::Disconnected) => {
                            self.device = None;
                            self.profiles = self.hub.control.profiles();
                        }
                        Ok(Outcome::Board(info)) => {
                            if let Some(ip) = &info.ip {
                                self.prefs.address = format!("{ip}:7777");
                                self.save();
                            }
                            self.board.info = Some(info);
                            self.toast("已更新控制板信息");
                        }
                        Ok(Outcome::Done(message)) => {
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
        // Keep UI size synced only when an MCP client changes screen size externally.
        let hub_size = self.hub.size();
        if hub_size != self.synced_size {
            self.synced_size = hub_size;
            self.size = hub_size;
            self.prefs.size = hub_size;
            self.profiles = self.hub.control.profiles();
            self.save();
        }
        self.poll();
        ctx.request_repaint_after(Duration::from_millis(if self.task.is_some() {
            70
        } else {
            320
        }));
        if ctx.input(|i| i.viewport().close_requested()) && self.board.progress.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.toast("固件更新中，请保持程序运行");
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.focus {
                self.focus = false;
            } else {
                self.hub.control.set_paused(true);
            }
        }
        let c = palette(ctx.style().visuals.dark_mode);
        if let Some(error) = self.error.clone() {
            TopBottomPanel::bottom("err")
                .frame(
                    Frame::new()
                        .fill(c.panel)
                        .inner_margin(Margin::symmetric(16, 8)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("关闭").clicked() {
                            self.error = None;
                        }
                        ui.add(Label::new(RichText::new(error).color(c.error)).wrap());
                    });
                });
        }
        if !self.focus {
            SidePanel::right("settings")
                .exact_width(340.)
                .resizable(false)
                .frame(Frame::new().fill(c.panel).inner_margin(INSET))
                .show(ctx, |ui| self.inspector(ui));
        }
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas))
            .show(ctx, |ui| self.stage(ui));
        if let Some((text, when)) = &self.notice {
            if when.elapsed().as_secs_f32() < 3.5 {
                Area::new("toast".into())
                    .anchor(Align2::CENTER_BOTTOM, [0., -22.])
                    .order(Order::Tooltip)
                    .show(ctx, |ui| {
                        Frame::new()
                            .fill(c.text)
                            .inner_margin(Margin::symmetric(18, 10))
                            .corner_radius(10)
                            .show(ui, |ui| {
                                ui.colored_label(c.panel, text);
                            });
                    });
            } else {
                self.notice = None;
            }
        }
        #[cfg(debug_assertions)]
        self.snapshot(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.hub.control.set_paused(true);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = self.hub.control.disconnect();
    }
}
