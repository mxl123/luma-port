//! One long-lived board connection for the desktop and all MCP sessions.
//! Call blocking operations on a worker. A competing input fails immediately,
//! so a delayed tap cannot run unexpectedly on a later screen.

mod frames;
mod profile;

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc, Mutex, MutexGuard,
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
    Serial(Option<String>),
    Tcp { address: String, token: String },
}

impl Link {
    fn open(self) -> Result<Client> {
        Ok(match self {
            Self::Serial(port) => {
                let path = match port.filter(|p| !p.trim().is_empty()) {
                    Some(path) => path,
                    None => {
                        let mut boards = iphone_mcp_link::discover::list_ports()
                            .into_iter()
                            .filter(|p| p.is_firmware());
                        let first = boards
                            .next()
                            .context("未发现运行 Tapveo 固件的 ESP32，请检查 USB 数据线和固件")?;
                        ensure!(boards.next().is_none(), "发现多块控制板，请手动选定串口");
                        first.path
                    }
                };
                Client::serial(Some(path))
            }
            Self::Tcp { address, token } => {
                ensure!(
                    !address.trim().is_empty(),
                    "请输入 ESP32 的主机名或 IP 地址"
                );
                ensure!(
                    !token.is_empty() && token.len() <= 128,
                    "请填写设备的 Wi-Fi 控制令牌"
                );
                Client::tcp_with_token(address.trim(), Some(token))
            }
        })
    }
}

struct Session {
    actions: Actions,
    guard: Arc<Guard>,
    last_pointer: Option<Instant>,
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    fast: bool,
}

#[derive(Clone)]
pub struct Control {
    state: Arc<Mutex<State>>,
    // Odd = paused. Incrementing on *both* transitions means even a quick
    // pause/resume invalidates an old gesture that is still waiting for I/O.
    epoch: Arc<AtomicU64>,
    dir: PathBuf,
    latest: FrameReader,
    input_allowed: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Control {
    pub fn new(
        config_dir: PathBuf,
        latest: impl Fn() -> Result<Snapshot> + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Arc::default(),
            epoch: Arc::default(),
            dir: config_dir,
            latest: Arc::new(latest),
            input_allowed: Arc::new(|| true),
        }
    }

    pub fn with_input_gate(mut self, gate: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.input_allowed = Arc::new(gate);
        self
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

    pub fn profiles(&self) -> Vec<ProfileSummary> {
        list_profiles(&self.dir)
    }

    pub fn suggest_size(&self, frame_w: u32, frame_h: u32) -> Option<SizeSuggestion> {
        suggest_for_frame(&self.dir, frame_w, frame_h)
    }

    pub fn suggest_for_model(&self, model: &str) -> Option<SizeSuggestion> {
        suggest_for_model(&self.dir, model)
    }

    pub fn set_screen_size(&self, width: u32, height: u32) -> Result<Value> {
        let mut state = self.try_lock()?;
        let (config, motion) = profile::load(&self.dir, width, height)?;
        let calibrated = motion.calibrated;
        let fast = state.fast;
        if let Some(session) = &mut state.session {
            if session.actions.motion().cfg.calibrated {
                let _ = profile::save(&self.dir, &session.actions.motion().cfg);
            }
            session.actions.replace_motion_profile(config, motion, fast);
            session.last_pointer = None;
            return session.status(self.paused());
        }
        Ok(json!({
            "connected": false,
            "width": width,
            "height": height,
            "calibrated": calibrated,
            "paused": self.paused(),
            "fast": fast,
        }))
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

    pub fn connect(&self, link: Link, width: u32, height: u32) -> Result<Value> {
        self.connect_with(|| link.open(), width, height)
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
        let frames = Some(frames::source(guard.clone()));
        let mut actions = Actions::new(config, motion, client, frames, self.dir.clone());
        actions.set_state_dir(self.dir.join("state"));
        actions.use_server_defaults();
        actions.configure_desktop_pointer(state.fast);
        let mut session = Session {
            actions,
            guard,
            last_pointer: None,
        };
        let status = session.status(self.paused())?;
        state.session = Some(session);
        Ok(status)
    }

    pub fn call(&self, tool: &str, args: &Value) -> Result<Value> {
        let epoch = self.epoch.load(SeqCst);
        let command: Command =
            serde_json::from_value(json!({(tool): args})).context("手机操控参数有误")?;
        let mut state = self.try_lock()?;
        let fast = state.fast;
        let session = state
            .session
            .as_mut()
            .context("未连接 ESP32，请先在应用中连接控制板")?;
        if matches!(command, Command::Status {}) {
            return session.status(self.paused());
        }
        ensure!((self.input_allowed)(), "请在 LumaPort 窗口确认本次兼容投屏");
        ensure!(
            epoch & 1 == 0 && epoch == self.epoch.load(SeqCst),
            "safety_hold: 手机操控已暂停"
        );
        if session.guard.admit(epoch)
            || (fast
                && session
                    .last_pointer
                    .is_some_and(|t| t.elapsed() > Duration::from_secs(3)))
        {
            session.reset_pointer(fast);
        }
        let result = session.execute(command, fast, &self.dir);
        if result.is_err() {
            // An acknowledgement could have been lost after the board moved.
            session.reset_pointer(fast);
        }
        result
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Status {},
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

    fn status(&mut self, paused: bool) -> Result<Value> {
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
        let m = &self.actions.motion().cfg;
        let mut status = json!(reply.fields);
        status["endpoint"] = json!(self.actions.endpoint());
        status["paused"] = json!(paused);
        status["fast"] = json!(!self.actions.cfg.tap.closed_loop);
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
