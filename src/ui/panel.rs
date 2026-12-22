use super::*;

impl Desktop {
    pub(super) fn header(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            ui.add(Image::new(&self.logo).fit_to_exact_size(vec2(38., 38.)));
            ui.label(RichText::new("LumaPort").strong().size(23.));
            ui.add_space((ui.available_width() * 0.12).clamp(25., 110.));
            for (p, name) in [
                (Page::Desk, "投屏控制"),
                (Page::Board, "设备维护"),
                (Page::Mcp, "MCP 接入"),
            ] {
                let active = self.page == p && !self.focus;
                if btn(
                    ui,
                    name,
                    88.,
                    35.,
                    if active { SEA } else { WHITE },
                    if active { TEAL } else { MUTED },
                )
                .clicked()
                {
                    self.page = p;
                    self.focus = false;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let paused = self.hub.control.paused();
                let clicked = if paused {
                    btn(ui, "恢复操控", 96., 35., TEAL, WHITE)
                } else {
                    btn(ui, "暂停操控", 96., 35., RED_PALE, RED)
                };
                if clicked
                    .on_hover_text("Esc 暂停新的手机输入，仍可查看画面")
                    .clicked()
                {
                    self.hub.control.set_paused(!paused);
                }
                if ui.available_width() > 105. {
                    let on = matches!(self.server, Some(Ok(_)));
                    ui.label(
                        RichText::new(if on { "MCP 在线" } else { "MCP 离线" })
                            .size(13.)
                            .color(MUTED),
                    );
                    dot(ui, if on { TEAL } else { MUTED });
                }
            });
        });
    }

    fn ports(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = if self.board.port.is_empty() {
                "未发现控制板".to_owned()
            } else {
                self.board.port.clone()
            };
            ComboBox::from_id_salt("usb")
                .width(ui.available_width() - 68.)
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for port in &self.board.ports {
                        if ui
                            .selectable_value(&mut self.board.port, port.name.clone(), &port.name)
                            .changed()
                        {
                            self.board.info = None;
                            self.board.confirm = false;
                        }
                    }
                });
            if quiet(ui, "刷新").clicked() {
                self.scan();
            }
        });
        if self.bootloader() {
            note(ui, "设备处于下载模式，可在设备维护中刷写固件。");
        }
    }

    fn bootloader(&self) -> bool {
        self.board
            .ports
            .iter()
            .any(|p| p.name == self.board.port && p.bootloader)
    }
    fn serial_ready(&self) -> bool {
        !self.board.port.is_empty() && !self.bootloader()
    }

    pub(super) fn desk(&mut self, ui: &mut Ui) {
        let idle = self.task.is_none();
        let connected = self.device.is_some();
        ui.horizontal(|ui| {
            title(ui, "控制板");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                pill(ui, if connected { "已连接" } else { "未连接" }, connected)
            });
        });
        ui.add_enabled_ui(idle, |ui| {
            if let Some(data) = self.device.clone() {
                band(ui, |ui| {
                    let s = |k: &str| data[k].as_str().unwrap_or("—");
                    ui.label(RichText::new(s("endpoint")).strong());
                    note(
                        ui,
                        format!(
                            "HID  {}    ·    蓝牙  {}    ·    {}",
                            s("route"),
                            s("ble"),
                            if data["calibrated"] == true {
                                "已标定"
                            } else {
                                "未标定"
                            }
                        ),
                    );
                    ui.horizontal(|ui| {
                        if quiet(ui, "检查连接").clicked() {
                            self.action("status", json!({}));
                        }
                        if quiet(ui, "断开").clicked() {
                            self.disconnect();
                        }
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 8.) / 2.;
                    for (wifi, label) in [(false, "USB 串口"), (true, "Wi-Fi")] {
                        let active = self.wifi == wifi;
                        if btn(
                            ui,
                            label,
                            w,
                            33.,
                            if active { INK } else { PALE },
                            if active { WHITE } else { MUTED },
                        )
                        .clicked()
                        {
                            self.wifi = wifi;
                        }
                    }
                });
                if self.wifi {
                    field(
                        ui,
                        &mut self.prefs.address,
                        "IP 或主机名，例如 192.168.1.10:7777",
                        false,
                    );
                    field(ui, &mut self.prefs.board_key, "控制密钥", true);
                } else {
                    self.ports(ui);
                }
                let valid = if self.wifi {
                    !self.prefs.address.is_empty() && !self.prefs.board_key.is_empty()
                } else {
                    self.serial_ready()
                };
                ui.add_enabled_ui(valid, |ui| {
                    if primary(ui, "连接 ESP32").clicked() {
                        self.connect();
                    }
                });
            }
        });
        rule(ui);
        title(ui, "指针与手势");
        ui.horizontal(|ui| {
            ui.label("竖屏坐标");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled(
                    !connected && idle,
                    DragValue::new(&mut self.size.1)
                        .range(100..=4096)
                        .suffix(" pt"),
                );
                ui.label("×");
                ui.add_enabled(
                    !connected && idle,
                    DragValue::new(&mut self.size.0)
                        .range(100..=4096)
                        .suffix(" pt"),
                );
            });
        });
        ui.horizontal(|ui| {
            ui.label("定位方式");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for (fast, label) in [(true, "快速估算"), (false, "视觉校正")] {
                    let yes = fast == self.fast;
                    if btn(
                        ui,
                        label,
                        80.,
                        31.,
                        if yes { SEA } else { PALE },
                        if yes { TEAL } else { MUTED },
                    )
                    .clicked()
                    {
                        match self.hub.control.set_fast(fast) {
                            Ok(()) => self.fast = fast,
                            Err(e) => self.error = Some(e.to_string()),
                        }
                    }
                }
            });
        });
        note(
            ui,
            if self.fast {
                "复用指针位置，减少等待。估算会累积偏差，精细操作请切回视觉校正。"
            } else {
                "开启 iPhone 辅助触控，将指针颜色设为红色。应用会在点击前通过画面校正位置。"
            },
        );
        ui.add_enabled_ui(connected && idle && !self.hub.control.paused(), |ui| {
            ui.horizontal(|ui| {
                if quiet(ui, "标定指针")
                    .on_hover_text("需要正在投屏，将移动指针测量增益")
                    .clicked()
                {
                    self.action("calibrate", json!({}));
                }
                if quiet(ui, "指针归零").clicked() {
                    self.action("pointer_home", json!({}));
                }
                if quiet(ui, "回主屏幕").clicked() {
                    self.action("home_screen", json!({}));
                }
            });
        });
        rule(ui);
        ui.horizontal(|ui| {
            title(ui, "本机 MCP");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if btn(ui, "接入说明", 0., 30., WHITE, TEAL).clicked() {
                    self.page = Page::Mcp;
                }
            });
        });
        self.endpoint(ui);
        if let Some(call) = self.hub.activity.lock().unwrap().front() {
            note(
                ui,
                format!(
                    "最近调用   {}  ·  {:.1} ms",
                    call.name,
                    call.duration.as_secs_f64() * 1000.
                ),
            );
        }
    }

    pub(super) fn board_page(&mut self, ui: &mut Ui) {
        title(ui, "USB 设备维护");
        note(
            ui,
            "读取、配网和更新会断开当前操控连接。请通过 USB 数据线接入控制板。",
        );
        ui.add_enabled_ui(self.task.is_none(), |ui| {
            self.ports(ui);
            ui.add_enabled_ui(self.serial_ready(), |ui| {
                if quiet(ui, "读取固件与网络状态").clicked() {
                    self.maintenance("inspect");
                }
            });
            if let Some(info) = &self.board.info {
                band(ui, |ui| {
                    ui.label(format!("固件 {}    ·    Wi-Fi {}", info.version, info.wifi));
                    if info.wifi == "backoff" {
                        note(ui, "Wi-Fi 正在重试，请检查热点、密码和信号。");
                    }
                    note(
                        ui,
                        format!(
                            "{}   ·   TCP {}",
                            info.ip.as_deref().unwrap_or("暂无 IP"),
                            info.tcp
                        ),
                    );
                });
            }
            rule(ui);
            title(ui, "Wi-Fi 配置");
            field(ui, &mut self.board.ssid, "2.4 GHz 网络名称", false);
            field(ui, &mut self.board.password, "Wi-Fi 密码", true);
            note(
                ui,
                "网络密码仅发给控制板。应用会生成或复用控制密钥，供 Wi-Fi 连接使用。",
            );
            ui.add_enabled_ui(self.serial_ready() && !self.board.ssid.is_empty(), |ui| {
                if primary(ui, "写入 Wi-Fi 配置").clicked() {
                    self.maintenance("wifi");
                }
            });
            if !self.prefs.board_key.is_empty() && quiet(ui, "复制控制密钥").clicked() {
                ui.ctx().copy_text(self.prefs.board_key.clone());
                self.toast("已复制控制密钥");
            }
            rule(ui);
            title(ui, "固件更新");
            note(
                ui,
                format!(
                    "内置 Tapveo v{}   ·   Seeed XIAO ESP32-S3",
                    board::FIRMWARE_VERSION
                ),
            );
            ui.add_enabled_ui(!self.board.port.is_empty(), |ui| {
                if self.board.confirm {
                    ui.colored_label(
                        RED,
                        "将改写启动程序、分区表和系统。请先备份，更新中勿拔线或退出。",
                    );
                    ui.horizontal(|ui| {
                        if quiet(ui, "取消").clicked() {
                            self.board.confirm = false;
                        }
                        if btn(ui, "确认型号并刷写", 0., 32., RED, WHITE).clicked() {
                            self.maintenance("flash");
                        }
                    });
                } else if quiet(ui, "刷写内置固件").clicked() {
                    self.board.confirm = true;
                }
            });
        });
        if let Some(p) = &self.board.progress {
            ui.add(ProgressBar::new(p.load(Ordering::Relaxed) as f32 / 100.).show_percentage());
        }
    }

    fn endpoint(&mut self, ui: &mut Ui) {
        match &self.server {
            Some(Ok(port)) => {
                let port = *port;
                band(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("127.0.0.1:{port}"))
                                .monospace()
                                .size(15.),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if btn(ui, "复制地址", 0., 31., SEA, TEAL).clicked() {
                                ui.ctx().copy_text(self.prefs.url());
                                self.toast("已复制完整 MCP 地址，请勿公开分享");
                            }
                        });
                    });
                });
            }
            Some(Err(e)) => {
                ui.colored_label(RED, format!("监听失败。{e}"));
                ui.horizontal(|ui| {
                    ui.add(DragValue::new(&mut self.prefs.port).range(1025..=65535));
                    if quiet(ui, "重试").clicked() {
                        self.save();
                        self.start_mcp();
                    }
                });
            }
            None => note(ui, "正在启动本机服务…"),
        }
    }

    pub(super) fn mcp_page(&mut self, ui: &mut Ui) {
        title(ui, "连接 AI 客户端");
        note(ui, "应用运行期间，可让多个本机客户端共用同一条设备连接。");
        self.endpoint(ui);
        note(
            ui,
            "在客户端添加 Streamable HTTP 服务，粘贴完整地址。地址包含访问密钥，请勿公开分享。",
        );
        ui.add_enabled_ui(matches!(self.server, Some(Ok(_))), |ui| {
            if primary(ui, "复制 MCP 配置  ·  JSON").clicked() {
                ui.ctx().copy_text(
                    serde_json::to_string_pretty(
                        &json!({"mcpServers":{"lumaport":{"url":self.prefs.url()}}}),
                    )
                    .unwrap(),
                );
                self.toast("已复制 JSON 配置");
            }
            if quiet(ui, "复制 Codex 配置  ·  TOML").clicked() {
                ui.ctx().copy_text(format!(
                    "[mcp_servers.lumaport]\nurl = \"{}\"\n",
                    self.prefs.url()
                ));
                self.toast("已复制 Codex 配置");
            }
        });
        rule(ui);
        title(ui, "调用记录");
        note(ui, "仅记录本次运行中的操作名、结果和服务处理时间。");
        let history = self.hub.activity.lock().unwrap();
        if history.is_empty() {
            band(ui, |ui| note(ui, "等待客户端调用…"));
        }
        for item in history.iter().take(12) {
            ui.horizontal(|ui| {
                dot(ui, if item.ok { TEAL } else { RED });
                ui.monospace(item.name);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    note(ui, format!("{:.1} ms", item.duration.as_secs_f64() * 1000.))
                });
            });
        }
    }
}
