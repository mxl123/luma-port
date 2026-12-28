//! One long-lived board connection for the desktop and all MCP sessions.
//! Call blocking operations on a worker. A competing input fails immediately,
//! so a delayed tap cannot run unexpectedly on a later screen.

mod chinese;
mod frames;
pub use chinese::validate_text;
mod gesture;
mod verification;
pub use gesture::Gesture;
mod profile;

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        Arc, Mutex, MutexGuard, RwLock,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, ensure, Context, Result};
use iphone_mcp_action::Actions;
use iphone_mcp_link::{Client, LinkError};
use serde::Deserialize;
use serde_json::{json, Value};

use frames::{FrameReader, Guard, Snapshot};
pub use profile::{
    default_size, list_profiles, preset_label, suggest_for_frame, suggest_for_model,
    ProfileSummary, SizeSuggestion, PHONE_PRESETS,
};

pub enum Link {
    Serial(String),
    KnownUsb(crate::board::UsbTarget),
    Tcp { address: String, token: String },
}

impl Link {
    fn open(self) -> Result<(Client, Option<crate::board::UsbTarget>)> {
        match self {
            Self::Serial(port) => crate::board::open_usb(&port, None),
            Self::KnownUsb(target) => crate::board::open_usb(&target.port, Some(&target)),
            Self::Tcp { address, token } => {
                ensure!(
                    !address.trim().is_empty(),
                    "请输入 ESP32 的主机名或 IP 地址"
                );
                ensure!(
                    !token.is_empty() && token.len() <= 128,
                    "请填写设备的 Wi-Fi 控制令牌"
                );
                Ok((Client::tcp_with_token(address.trim(), Some(token)), None))
            }
        }
    }
}

struct Session {
    actions: Actions,
    guard: Arc<Guard>,
    last_pointer: Option<Instant>,
    route: Option<HidRoute>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HidRoute {
    Usb,
    // Older firmware has no counter. A changed counter also catches a
    // disconnect and reconnect that both happened between desktop polls.
    Ble(Option<u64>),
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    fast: bool,
}

#[derive(Clone)]
pub struct Control {
    state: Arc<Mutex<State>>,
    link_loss: Arc<AtomicBool>,
    pub(crate) timings: crate::metrics::History,
    // Odd = paused. Incrementing on *both* transitions means even a quick
    // pause/resume invalidates an old gesture that is still waiting for I/O.
    epoch: Arc<AtomicU64>,
    dir: PathBuf,
    dimensions: Arc<RwLock<crate::Size>>,
    latest: FrameReader,
    frame_notifications: Option<crate::Video>,
    input_allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    estimate_grant: Arc<Mutex<Option<InputSession>>>,
    verification: Arc<Mutex<Option<(InputSession, Value)>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct InputSession {
    input_epoch: u64,
    stream: u64,
    dimensions: crate::Size,
}

impl Control {
    pub fn new(
        config_dir: PathBuf,
        latest: impl Fn() -> Result<Snapshot> + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Arc::default(),
            link_loss: Arc::default(),
            timings: Default::default(),
            epoch: Arc::default(),
            dir: config_dir,
            dimensions: Arc::new(RwLock::new((430, 932))),
            latest: Arc::new(latest),
            frame_notifications: None,
            input_allowed: Arc::new(|| true),
            estimate_grant: Arc::default(),
            verification: Arc::default(),
        }
    }

    pub fn with_screen(self, size: crate::Size) -> Self {
        *self.dimensions.write().unwrap() = size;
        self
    }

    pub fn size(&self) -> crate::Size {
        *self.dimensions.read().unwrap()
    }

    pub fn from_video(dir: PathBuf, video: crate::Video) -> Self {
        let source = video.clone();
        let mut control = Self::new(dir, move || {
            let f = source.latest()?;
            Ok((f.rgb.clone(), f.time, f.seq, f.epoch))
        });
        control.frame_notifications = Some(video.clone());
        control.input_allowed = Arc::new(move || video.input_allowed());
        control
    }

    pub fn input_epoch(&self) -> u64 {
        self.epoch.load(SeqCst)
    }

    pub fn interrupt(&self) {
        self.epoch.fetch_add(2, SeqCst);
    }

    pub fn paused(&self) -> bool {
        self.epoch.load(SeqCst) & 1 != 0
    }

    pub fn set_paused(&self, paused: bool) {
        let mut old = self.epoch.load(SeqCst);
        while (old & 1 != 0) != paused {
            match self
                .epoch
                .compare_exchange(old, old.wrapping_add(1), SeqCst, SeqCst)
            {
                Ok(_) => return,
                Err(current) => old = current,
            }
        }
    }

    fn try_lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state.try_lock().map_err(|e| match e {
            std::sync::TryLockError::WouldBlock => {
                anyhow!("busy: 控制板正在执行其他操作，请等待结果")
            }
            std::sync::TryLockError::Poisoned(_) => anyhow!("控制器异常，请重启应用"),
        })
    }

    #[cfg(test)]
    pub fn set_fast(&self, fast: bool) -> Result<()> {
        let mut state = self.try_lock()?;
        if fast != state.fast {
            if let Some(session) = &mut state.session {
                session.reset_pointer(fast);
            }
            state.fast = fast;
        }
        Ok(())
    }

    /// Only the local operator can authorize estimated MCP taps, and only
    /// for the current calibrated, confirmed mirror. Individual requests must
    /// still explicitly select the estimate.
    pub fn allow_mcp_estimates(&self, allow: bool) -> Result<()> {
        if !allow {
            self.estimate_grant.lock().unwrap().take();
            self.interrupt();
            return Ok(());
        }
        let state = self.try_lock()?;
        let epoch = self.input_epoch();
        let session = state.session.as_ref().context("请先连接控制板")?;
        ensure!(session.route.is_some(), "请先连接手机与控制板");
        let m = &session.actions.motion().cfg;
        ensure!(m.calibrated, "请先校准指针");
        let (image, _, _, stream) = (self.latest)()?;
        ensure!(
            epoch & 1 == 0
                && (self.input_allowed)()
                && !iphone_mcp_vision::ScreenMap::detect(&image, m.screen.w, m.screen.h)
                    .landscape(),
            "请先确认竖屏投屏并恢复操控"
        );
        *self.estimate_grant.lock().unwrap() = Some(InputSession {
            input_epoch: epoch,
            stream,
            dimensions: image.dimensions(),
        });
        Ok(())
    }

    pub fn mcp_estimates_allowed(&self) -> bool {
        let mut grant = self.estimate_grant.lock().unwrap();
        if let Some(g) = *grant {
            if self.is_current(g) {
                return true;
            }
            *grant = None;
        }
        false
    }

    pub fn take_link_loss(&self) -> bool {
        self.link_loss.swap(false, SeqCst)
    }

    fn refresh_status(&self, state: &mut State) -> Result<Value> {
        let session = state
            .session
            .as_mut()
            .context("未连接 ESP32，请先在应用中连接控制板")?;
        let previous = session.route;
        let result = session.status(self.paused(), state.fast);
        if previous != session.route {
            self.interrupt();
            session.reset_pointer(state.fast);
        }
        let mut status = self.checked(state, result)?;
        status["pointer_check"] = self.pointer_check().unwrap_or(Value::Null);
        Ok(status)
    }

    // Never allow a future input to silently reopen a port that disappeared.
    // A new physical connection needs fresh target, calibration and route checks.
    fn checked<T>(&self, state: &mut State, result: Result<T>) -> Result<T> {
        let Err(error) = &result else { return result };
        let release_failed = error.is::<iphone_mcp_action::ReleaseFailed>();
        if release_failed {
            // A new connection cannot confirm button-up on the old one.
            // Keep the operator hold latched through automatic reconnection.
            self.set_paused(true);
        }
        if release_failed
            || matches!(
                error.downcast_ref::<LinkError>(),
                Some(LinkError::NotConnected(_) | LinkError::Io { .. } | LinkError::Timeout(..))
            )
        {
            state.session = None;
            self.interrupt();
            self.link_loss.store(true, SeqCst);
        }
        result
    }

    pub fn profiles(&self) -> Vec<ProfileSummary> {
        list_profiles(&self.dir)
    }

    #[cfg(test)]
    pub fn copy_ring_style(&self, source: &std::path::Path) -> Result<()> {
        // Use exactly the desktop's configured detector. Loading a missing
        // motion file could import a legacy profile, so never do it here.
        if source.join("motion.toml").is_file() {
            let (w, h) = self.size();
            let (config, _) = profile::load(source, w, h)?;
            let mut state = self.try_lock()?;
            state
                .session
                .as_mut()
                .context("no test board")?
                .actions
                .cfg
                .vision
                .detector
                .ring = config.vision.detector.ring;
        }
        Ok(())
    }

    pub fn suggest_size(&self, frame_w: u32, frame_h: u32) -> Option<SizeSuggestion> {
        suggest_for_frame(&self.dir, frame_w, frame_h)
    }

    pub fn suggest_for_model(&self, model: &str) -> Option<SizeSuggestion> {
        suggest_for_model(&self.dir, model)
    }

    pub fn set_screen_size(&self, width: u32, height: u32) -> Result<Value> {
        self.set_screen_size_if(width, height, || true)
    }

    pub fn set_screen_size_if(
        &self,
        width: u32,
        height: u32,
        current: impl Fn() -> bool,
    ) -> Result<Value> {
        let mut state = self.try_lock()?;
        ensure!(current(), "size target changed");
        let (config, motion) = profile::load(&self.dir, width, height)?;
        let calibrated = motion.calibrated;
        let fast = state.fast;
        // Complete all fallible work before publishing new coordinate geometry.
        // A concurrent input admitted on the old size must not run on the new one.
        let mut status = if state.session.is_some() {
            let status = self.refresh_status(&mut state)?;
            let session = state.session.as_mut().expect("successful status");
            if session.actions.motion().cfg.calibrated {
                profile::save(&self.dir, &session.actions.motion().cfg)?;
            }
            status
        } else {
            json!({"connected": false, "paused":self.paused(), "fast":fast})
        };
        ensure!(current(), "size target changed");
        if let Some(session) = &mut state.session {
            session.actions.replace_motion_profile(config, motion, fast);
            session.last_pointer = None;
        }
        *self.dimensions.write().unwrap() = (width, height);
        self.epoch.fetch_add(2, SeqCst);
        status["width"] = json!(width);
        status["height"] = json!(height);
        status["calibrated"] = json!(calibrated);
        status["pointer_check"] = Value::Null;
        Ok(status)
    }

    pub fn disconnect(&self) -> Result<()> {
        // Stop a compound operation at the next command boundary, and wait for
        // button-up before the maintenance worker takes ownership of the port.
        self.epoch.fetch_add(2, SeqCst);
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow!("控制器异常，请重启应用"))?;
        if let Some(session) = &state.session {
            if session.actions.motion().cfg.calibrated {
                let _ = profile::save(&self.dir, &session.actions.motion().cfg);
            }
        }
        state.session = None;
        Ok(())
    }

    pub fn connect(
        &self,
        link: Link,
        width: u32,
        height: u32,
    ) -> Result<(Value, Option<crate::board::UsbTarget>)> {
        let (client, usb) = link.open()?;
        let status = self.connect_with(|| Ok(client), width, height)?;
        Ok((status, usb))
    }

    fn connect_with(
        &self,
        open: impl FnOnce() -> Result<Client>,
        width: u32,
        height: u32,
    ) -> Result<Value> {
        let mut state = self.try_lock()?;
        state.session = None;
        let (config, motion) = profile::load(&self.dir, width, height)?;
        let guard = Guard::new(self.latest.clone(), self.epoch.clone());
        let check = guard.clone();
        let input_allowed = self.input_allowed.clone();
        let mut client = open()?;
        let timings = self.timings.clone();
        timings.clear();
        client.set_command_timing(move |kind, elapsed, ok| timings.record(true, kind, elapsed, ok));
        client.set_before_send(move |line| {
            if !matches!(
                line.split_ascii_whitespace().next(),
                Some("status" | "release" | "releaseall")
            ) && !input_allowed()
            {
                return Err(LinkError::BadCommand(
                    "请在 LumaPort 窗口确认本次兼容投屏".into(),
                ));
            }
            check
                .before_send(line)
                .map_err(|e| LinkError::BadCommand(e.to_string()))
        });
        let frames = Some(match &self.frame_notifications {
            Some(video) => frames::live_source(guard.clone(), video.clone()),
            None => frames::source(guard.clone()),
        });
        let mut actions = Actions::new(config, motion, client, frames, self.dir.clone());
        actions.set_state_dir(self.dir.join("state"));
        actions.use_server_defaults();
        actions.configure_desktop_pointer(state.fast);
        let mut session = Session {
            actions,
            guard,
            last_pointer: None,
            route: None,
        };
        let status = session.status(self.paused(), state.fast)?;
        *self.dimensions.write().unwrap() = (width, height);
        self.epoch.fetch_add(2, SeqCst);
        state.session = Some(session);
        self.link_loss.store(false, SeqCst);
        Ok(status)
    }

    pub fn call(&self, tool: &str, args: &Value) -> Result<Value> {
        self.call_at(tool, args, self.input_epoch())
    }

    pub fn call_at(&self, tool: &str, args: &Value, epoch: u64) -> Result<Value> {
        let command: Command =
            serde_json::from_value(json!({(tool): args})).context("手机操控参数有误")?;
        if let Command::Type { text } = &command {
            if !text.is_ascii() {
                return self.type_chinese(text, epoch, |_| {});
            }
        }
        let mut state = self.try_lock()?;
        let fast = state.fast;
        if matches!(command, Command::Status {}) {
            return self.refresh_status(&mut state);
        }
        if let Command::VerifyPointer { recover } = command {
            let result = self.verify_pointer(&mut state, epoch, recover);
            return self.checked(&mut state, result);
        }
        let session = self.admit(&mut state, epoch, fast)?;
        if matches!(command, Command::Calibrate {}) {
            self.verification.lock().unwrap().take();
            self.estimate_grant.lock().unwrap().take();
        }
        let result = session.execute(command, fast, &self.dir);
        if result.is_err() {
            // An acknowledgement could have been lost after the board moved.
            session.reset_pointer(fast);
        }
        self.checked(&mut state, result)
    }

    pub fn type_with_progress(
        &self,
        text: &str,
        epoch: u64,
        confirmed: impl FnMut(usize),
    ) -> Result<()> {
        if !text.is_ascii() {
            return self.type_chinese(text, epoch, confirmed).map(|_| ());
        }
        ensure!(text.len() <= 1024, "单次输入最多 1024 个 ASCII 字符");
        let mut state = self.try_lock()?;
        let fast = state.fast;
        let session = self.admit(&mut state, epoch, fast)?;
        let result = session.actions.type_with_progress(text, confirmed);
        if result.is_err() {
            session.reset_pointer(fast);
        }
        self.checked(&mut state, result).map(|_| ())
    }

    pub fn tap_observed(
        &self,
        epoch: u64,
        target: (f64, f64),
        size: crate::Size,
        video: crate::Video,
        frame: Arc<crate::video::Frame>,
        estimate: bool,
    ) -> Result<(Value, Arc<crate::video::Frame>)> {
        let mut state = self.try_lock()?;
        if estimate {
            ensure!(
                self.mcp_estimates_allowed(),
                "请先在本机 MCP 面板允许本次投屏快速点击"
            );
            // Do not wait for the next periodic check before acting on an
            // estimate. A status change revokes the grant and stale inputs.
            self.refresh_status(&mut state)?;
            ensure!(
                self.mcp_estimates_allowed(),
                "控制板连接已变化，请重新允许快速点击"
            );
            ensure!(
                frame.at.elapsed() <= Duration::from_millis(1500),
                "镜像画面过旧，请刷新画面或使用视觉校正"
            );
        }
        let fast = state.fast || estimate;
        let session = self.admit(&mut state, epoch, fast)?;
        let screen = session.actions.motion().cfg.screen;
        ensure!(
            size == (screen.w as u32, screen.h as u32),
            "坐标尺寸已变化，请重新截图"
        );
        ensure!(
            !estimate || session.actions.motion().cfg.calibrated,
            "当前设备未校准"
        );
        session
            .guard
            .observe(Some(frames::Observation { video, frame }));
        let result = session.execute(
            Command::Tap {
                x: target.0,
                y: target.1,
            },
            fast,
            &self.dir,
        );
        let baseline = session
            .guard
            .observe(None)
            .expect("observation held under board lock")
            .frame;
        if result.is_err() {
            session.reset_pointer(fast);
        }
        Ok((self.checked(&mut state, result)?, baseline))
    }

    fn admit<'a>(&self, state: &'a mut State, epoch: u64, fast: bool) -> Result<&'a mut Session> {
        let session = state
            .session
            .as_mut()
            .context("未连接 ESP32，请先在应用中连接控制板")?;
        ensure!((self.input_allowed)(), "请在 LumaPort 窗口确认本次兼容投屏");
        ensure!(
            epoch & 1 == 0 && epoch == self.epoch.load(SeqCst),
            "safety_hold: 手机操控已暂停"
        );
        if session.guard.admit(epoch)
            || session.actions.cfg.tap.closed_loop == fast
            || (fast
                && session
                    .last_pointer
                    .is_some_and(|t| t.elapsed() > Duration::from_secs(3)))
        {
            session.reset_pointer(fast);
        }
        Ok(session)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Status {},
    VerifyPointer {
        #[serde(default)]
        recover: bool,
    },
    Tap {
        x: f64,
        y: f64,
    },
    MoveTo {
        x: f64,
        y: f64,
    },
    LongPress {
        x: f64,
        y: f64,
        ms: Option<u64>,
    },
    Swipe {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        duration_ms: Option<u64>,
    },
    Scroll {
        dy: i32,
        dx: Option<i32>,
    },
    Type {
        text: String,
    },
    Key {
        combo: String,
    },
    PointerHome {},
    HomeScreen {},
    Calibrate {},
}

impl Session {
    fn reset_pointer(&mut self, fast: bool) {
        self.last_pointer = None;
        self.actions.configure_desktop_pointer(fast);
    }

    fn status(&mut self, paused: bool, fast: bool) -> Result<Value> {
        self.route = None;
        let reply = match self.actions.status() {
            Ok(reply) => reply,
            Err(e) => {
                self.reset_pointer(!self.actions.cfg.tap.closed_loop);
                return Err(e);
            }
        };
        ensure!(
            matches!(reply.get("route"), Some("usb" | "ble" | "none")),
            "控制板返回的状态与 Tapveo 固件不匹配"
        );
        self.route = match reply.route() {
            "usb" => Some(HidRoute::Usb),
            "ble" if matches!(reply.get("ble"), None | Some("secured")) => {
                let count = reply
                    .get("ble_disc_n")
                    .map(str::parse)
                    .transpose()
                    .context("控制板返回的状态与 Tapveo 固件不匹配")?;
                Some(HidRoute::Ble(count))
            }
            _ => None,
        };
        // For a short BLE interval leave two connection events for button down.
        // Unknown or slower links keep the 45 ms default. Explicit long presses
        // have their own requested duration and never use this value.
        self.actions.cfg.tap.hold_ms = reply
            .ble_interval_ms()
            .filter(|ms| matches!(self.route, Some(HidRoute::Ble(_))) && (7.5..22.5).contains(ms))
            .map_or(45, |ms| (2.0 * ms).ceil().max(30.0) as u64);
        let m = &self.actions.motion().cfg;
        let mut status = json!(reply.fields);
        status["endpoint"] = json!(self.actions.endpoint());
        status["paused"] = json!(paused);
        status["fast"] = json!(fast);
        status["calibrated"] = json!(m.calibrated);
        status["width"] = json!(m.screen.w as u32);
        status["height"] = json!(m.screen.h as u32);
        Ok(status)
    }

    fn execute(
        &mut self,
        command: Command,
        fast: bool,
        config_dir: &std::path::Path,
    ) -> Result<Value> {
        use Command::*;

        let homing = matches!(command, PointerHome {});
        let pointer = matches!(
            command,
            Tap { .. } | LongPress { .. } | MoveTo { .. } | Swipe { .. }
        );
        if pointer || matches!(command, Calibrate {}) {
            let visual = !fast || matches!(command, Calibrate {});
            if self
                .guard
                .begin_frames(visual, self.actions.motion().cfg.screen)?
            {
                self.reset_pointer(fast);
            }
        }
        let a = &mut self.actions;
        let response = match command {
            Status {} => bail!("status must be read without an input permit"),
            VerifyPointer { .. } => bail!("verification must bind the current stream and route"),
            Tap { x, y } => json!(a.tap(x, y)?),
            MoveTo { x, y } => json!(a.move_to(x, y)?),
            LongPress { x, y, ms } => {
                let ms = ms.unwrap_or(800);
                ensure!((1..=2000).contains(&ms), "长按时长范围为 1–2000 ms");
                json!(a.long_press(x, y, ms)?)
            }
            Swipe {
                x1,
                y1,
                x2,
                y2,
                duration_ms,
            } => {
                let ms = duration_ms.unwrap_or(300);
                ensure!((1..=5000).contains(&ms), "滑动时长范围为 1–5000 ms");
                json!(a.swipe(x1, y1, x2, y2, ms)?)
            }
            Scroll { dy, dx } => {
                let dx = dx.unwrap_or_default();
                ensure!(
                    (-100..=100).contains(&dx) && (-100..=100).contains(&dy),
                    "滚动范围为 -100 到 100"
                );
                a.scroll(dy, dx)?;
                json!({"ok":true})
            }
            Type { text } => {
                ensure!(text.len() <= 1024, "单次输入最多 1024 个 ASCII 字符");
                json!(a.type_text(&text)?)
            }
            Key { combo } => {
                ensure!(
                    combo.len() <= 80 && combo.bytes().all(|b| b.is_ascii_graphic()),
                    "请使用按键名称或组合键，例如 cmd+space"
                );
                a.key(&combo)?;
                json!({"ok":true})
            }
            HomeScreen {} => {
                a.home_screen()?;
                json!({"ok":true})
            }
            PointerHome {} => json!(a.pointer_home()?),
            Calibrate {} => {
                let (samples, _) = a.calibrate_vision(&[2, 5, 10, 20, 40], 0)?;
                a.cfg.tap.edge_approach = true;
                profile::save(config_dir, &a.motion().cfg)?;
                self.reset_pointer(fast);
                json!({"calibrated":true,"samples":samples})
            }
        };
        if pointer || homing {
            self.last_pointer = Some(Instant::now());
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests;
