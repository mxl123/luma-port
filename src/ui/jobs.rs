//! Device work and its UI lifecycle. Task identity is independent of translated labels.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Task {
    CheckRoute,
    Connect,
    Reconnect,
    Disconnect,
    AutoCalibrate,
    Calibrate,
    VerifyPointer,
    Scroll,
    AutoSize,
    Size,
    Flash,
    Configure,
    Inspect,
    Gesture,
    Status,
    Type,
    Key,
    HomePointer,
    HomeScreen,
    Other,
}

impl Task {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::CheckRoute => "正在等待配对",
            Self::Connect => "正在连接",
            Self::Reconnect => "正在自动重连",
            Self::Disconnect => "正在释放连接",
            Self::AutoCalibrate => "正在自动校准指针",
            Self::Calibrate => "正在校准指针",
            Self::VerifyPointer => "正在验证指针",
            Self::Scroll => "正在滚动",
            Self::AutoSize => "正在自动适配设备",
            Self::Size => "正在切换分辨率",
            Self::Flash => "正在更新固件，请勿拔线",
            Self::Configure => "正在配置网络",
            Self::Inspect => "正在读取设备",
            Self::Gesture => "正在操控",
            Self::Status => "正在检查连接",
            Self::Type => "正在输入",
            Self::Key => "正在发送按键",
            Self::HomePointer => "正在归零",
            Self::HomeScreen => "正在返回主屏幕",
            Self::Other => "正在执行",
        }
    }
}

impl Desktop {
    pub(super) fn visible_task(&self) -> Option<Task> {
        self.task.filter(|task| {
            *task != Task::CheckRoute && self.task_start.elapsed() >= Duration::from_millis(120)
        })
    }

    pub(super) fn job(
        &mut self,
        label: Task,
        work: impl FnOnce() -> Result<Outcome> + Send + 'static,
    ) {
        if self.task.is_some() {
            return;
        }
        self.task = Some(label);
        self.task_start = Instant::now();
        if !matches!(label, Task::CheckRoute | Task::Reconnect) {
            self.error = None;
        }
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

    pub(super) fn scan(&mut self) {
        self.refresh_ports(true);
    }

    pub(super) fn refresh_ports(&mut self, manual: bool) {
        if self._instance.is_none() || self.board.scanning || self.board.progress.is_some() {
            return;
        }
        self.board.scanning = true;
        self.board.last_scan = Some(Instant::now());
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        tokio::spawn(async move {
            let ports = tokio::task::spawn_blocking(board::ports)
                .await
                .unwrap_or_else(|e| Err(e.into()));
            let _ = tx.send(Msg::Ports(ports, manual));
            ctx.request_repaint();
        });
    }

    pub(super) fn connect(&mut self) {
        if self.task.is_some() {
            return;
        }
        self.forget_board();
        let link = if self.wifi {
            Link::Tcp {
                address: self.board.address.trim().to_owned(),
                token: self.board.key.clone(),
            }
        } else {
            Link::Serial(self.board.port.clone())
        };
        self.open_board(link, Task::Connect);
    }

    pub(super) fn apply_size(&mut self, size: Size, automatic: bool) {
        if self.task.is_some() {
            return;
        }
        let change = SizeChange {
            size,
            source: self.hub.size(),
            stream: self.hub.video.preview().0.map(|f| f.epoch),
            retries: 0,
            ready: Instant::now(),
        };
        self.start_size_change(change, automatic);
    }

    pub(super) fn start_size_change(&mut self, change: SizeChange, automatic: bool) {
        self.auto_cal_attempt = None;
        self.auto_cal_note = None;
        let hub = self.hub.clone();
        self.size_change = Some(change);
        let size = change.size;
        let epoch = hub.control.input_epoch();
        let connected = self.device.is_some();
        let label = if automatic {
            Task::AutoSize
        } else {
            Task::Size
        };
        self.job(label, move || {
            let val = hub.control.set_screen_size_if(size.0, size.1, || {
                change.current(&hub)
                    && hub.size() == change.source
                    && (change.stream.is_some() || hub.control.input_epoch() == epoch)
            })?;
            if connected {
                Ok(Outcome::Connected(val, size))
            } else if automatic {
                Ok(Outcome::Done(String::new()))
            } else {
                Ok(Outcome::Done(format!(
                    "已切换坐标尺寸为 {} × {}",
                    size.0, size.1
                )))
            }
        });
    }

    pub(super) fn disconnect(&mut self) {
        if self.task.is_some() {
            return;
        }
        self.forget_board();
        let c = self.hub.control.clone();
        self.job(Task::Disconnect, move || {
            c.disconnect()?;
            Ok(Outcome::Disconnected)
        });
    }

    pub(super) fn auto_calibrate(&mut self) {
        let hub = self.hub.clone();
        let epoch = hub.control.input_epoch();
        self.job(Task::AutoCalibrate, move || {
            let start = Instant::now();
            let res = hub.control.call_at("calibrate", &json!({}), epoch);
            hub.record(true, "calibrate", start.elapsed(), res.is_ok());
            res?;
            Ok(Outcome::Connected(
                hub.control.call("status", &json!({}))?,
                hub.size(),
            ))
        });
    }

    // Control reports a byte offset in the original text, never the number
    // of Pinyin keys sent. Keep truncation and the visible count in sync.
    pub(super) fn text_progress(&self) -> (usize, usize, usize) {
        let offset = self.typed.load(Ordering::Acquire);
        let prefix = self.typing.get(..offset).unwrap_or_default();
        (
            prefix.len(),
            prefix.chars().count(),
            self.typing.chars().count(),
        )
    }

    pub(super) fn send_text(&mut self, refocus: bool) {
        if self.task.is_some() || !self.can_input() || self.typing.is_empty() {
            return;
        }
        self.refocus_text = refocus;
        self.typed.store(0, Ordering::Release);
        let ack = self.typed.clone();
        let hub = self.hub.clone();
        let epoch = hub.control.input_epoch();
        let text = self.typing.clone();
        self.job(Task::Type, move || {
            let start = Instant::now();
            let result = hub
                .control
                .type_with_progress(&text, epoch, |count| ack.store(count, Ordering::Release));
            hub.record(true, "type", start.elapsed(), result.is_ok());
            result?;
            Ok(Outcome::Done(String::new()))
        });
    }

    pub(super) fn action(&mut self, name: &'static str, args: Value) {
        let hub = self.hub.clone();
        let label = match name {
            "check_route" => Task::CheckRoute,
            "calibrate" => Task::Calibrate,
            "verify_pointer" => Task::VerifyPointer,
            "status" => Task::Status,
            "key" => Task::Key,
            "scroll" => Task::Scroll,
            "pointer_home" => Task::HomePointer,
            "home_screen" => Task::HomeScreen,
            _ => Task::Other,
        };
        let name = if label == Task::CheckRoute {
            "status"
        } else {
            name
        };
        let epoch = hub.control.input_epoch();
        self.job(label, move || {
            let start = Instant::now();
            let res = hub.control.call_at(name, &args, epoch);
            if label != Task::CheckRoute {
                let ok = res
                    .as_ref()
                    .is_ok_and(|v| label != Task::VerifyPointer || v["verified"] == true);
                hub.record(true, name, start.elapsed(), ok);
            }
            let result = res?;
            if name == "status" {
                return Ok(Outcome::Connected(result, hub.size()));
            }
            if matches!(label, Task::Calibrate | Task::VerifyPointer) {
                return Ok(Outcome::Connected(
                    hub.control.call("status", &json!({}))?,
                    hub.size(),
                ));
            }
            Ok(Outcome::Done(String::new()))
        });
    }

    pub(super) fn maintenance(&mut self, kind: &str) {
        if self.task.is_some() {
            return;
        }
        // Provisioning can replace the identity or the remote endpoint.
        // Never transfer a saved connection to the newly configured board.
        if matches!(kind, "wifi" | "flash") {
            self.forget_board();
        }
        let c = self.hub.control.clone();
        let port = self.board.port.clone();
        let previous = self.device.take();
        let previous_check = self.route_check.take();
        self.board.info = None;
        match kind {
            "flash" => {
                self.board.confirm = false;
                let progress = Arc::new(AtomicU8::new(0));
                self.board.progress = Some(progress.clone());
                self.job(Task::Flash, move || {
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
                let persisted = self
                    .writer
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("请先修复本机设置文件"))
                    .and_then(|writer| writer.save_with_receipt(&self.prefs));
                let receipt = match persisted {
                    Ok(receipt) => receipt,
                    Err(e) => {
                        self.device = previous;
                        self.route_check = previous_check;
                        self.error = Some(format!("控制密钥保存失败。{e}"));
                        return;
                    }
                };
                let (ssid, pass, key) = (
                    self.board.ssid.clone(),
                    std::mem::take(&mut self.board.password),
                    self.prefs.board_key.clone(),
                );
                self.job(Task::Configure, move || {
                    use anyhow::Context;
                    c.disconnect()?;
                    receipt
                        .recv()
                        .context("设置写入任务已停止")?
                        .context("控制密钥保存失败，未写入控制板")?;
                    Ok(Outcome::Board(board::configure_wifi(
                        &port, &ssid, &pass, &key,
                    )?))
                });
            }
            _ => self.job(Task::Inspect, move || {
                c.disconnect()?;
                Ok(Outcome::Board(board::inspect(&port)?))
            }),
        }
    }

    pub(super) fn clear_device(&mut self) {
        self.cancel_pointer();
        self.input.fast_reset();
        self.typing.clear();
        self.refocus_text = false;
        self.shortcut_keys = false;
        self.board.expanded = false;
        self.board.pointer_open = false;
        self.device = None;
        self.board.restored = false;
        self.route_check = None;
        self.auto_cal_attempt = None;
        self.auto_cal_note = None;
    }

    pub(super) fn handle_job_error(&mut self, prior: Option<Task>, error: &anyhow::Error) {
        use iphone_mcp_link::LinkError;
        if prior == Some(Task::Type) {
            // The control layer supplies fixed Chinese messages. Never show
            // raw board replies, recognized text or submitted keys.
            let top = error.to_string();
            if top.starts_with("中文输入") {
                // Desktop reports confirmed / total after draining the prefix.
                let reason = if self.text_progress().0 > 0 {
                    top.split_once("。已确认 ").map_or(top.as_str(), |(s, _)| s)
                } else {
                    top.as_str()
                };
                self.error = Some(format!(
                    "{}。",
                    short_message(reason).trim_end_matches('。')
                ));
                return;
            }
        }
        let lower = format!("{error:#}").to_ascii_lowercase();
        let has = |patterns: &[&str]| patterns.iter().any(|s| lower.contains(s));
        let message = if has(&["无法确认按键已松开"]) {
            "未确认鼠标松开。请立即检查手机，必要时断开控制板并重新连接。"
        } else if has(&["已取消手势", "safety_hold", "拖动已回到起点"]) {
            // Pointer exit and deliberate pauses are expected cancellations.
            return;
        } else if has(&["no output route", "ble_not_connected", "usb_out_disabled"]) {
            if let Some(device) = &mut self.device {
                device["route"] = json!("none");
                self.route_check = Some(Instant::now());
                self.input.fast_reset();
            }
            "手机尚未连接控制板。请在 iPhone 蓝牙设置中完成配对。"
        } else if has(&[
            "auth_required",
            "unauthorized",
            "authentication",
            "bad_token",
            "auth_failed",
            "invalid token",
        ]) {
            "控制密钥验证失败。请检查地址和密钥，或通过 USB 重新配置 Wi-Fi。"
        } else if has(&[
            "pointer not found",
            "cursor not found",
            "pointer_lost",
            "no pointer",
            "weak pointer",
        ]) {
            "未找到可靠的指针。请开启辅助触控，将指针设为红色，然后重新校准。"
        } else if has(&["投屏画面过期", "镜像画面过旧"]) {
            "画面已停止更新，未发送按下操作。请在手机上滑动，确认预览同步后再试。"
        } else if has(&["busy:"]) {
            "控制板正在执行其他操作。请等待完成后再试。"
        } else if has(&["timeout", "timed out", "超时"]) {
            "控制板应答超时。请先检查手机上的执行结果，避免重复操作。"
        } else if matches!(
            error.downcast_ref::<LinkError>(),
            Some(LinkError::Io { .. } | LinkError::NotConnected(_))
        ) {
            if prior == Some(Task::Connect) {
                "控制板连接失败。请检查 USB 数据线、串口占用或 Wi-Fi 地址。"
            } else if self.prefs.reconnect.is_some() {
                self.clear_device();
                "已失去控制板连接。请先核对手机上的执行结果，避免重复操作。"
            } else {
                self.clear_device();
                "已失去控制板连接。请检查数据线或网络并重新连接。"
            }
        } else if prior == Some(Task::Type) {
            "文字输入未完成。请检查手机输入法和已输入的内容，再发送剩余部分。"
        } else if let Some(LinkError::Device { .. }) = error.downcast_ref::<LinkError>() {
            "控制板拒绝了操作。请检查蓝牙配对和固件版本。"
        } else {
            // Prefer our localized context to raw endpoint, OS and protocol details.
            let top = error.to_string();
            if top.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
                let clean = top.trim_start_matches("bad command: ");
                self.error = Some(short_message(clean));
                return;
            }
            "操作未完成。请检查投屏画面、控制板连接和指针校准。"
        };
        if prior == Some(Task::AutoCalibrate) && self.device.is_some() {
            self.auto_cal_note = Some(message.into());
        } else {
            self.error = Some(message.into());
        }
    }
}

pub(super) fn short_message(value: &str) -> String {
    let mut clean: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(150)
        .collect();
    if value.chars().count() > 150 {
        clean.push('…');
    }
    clean
}
