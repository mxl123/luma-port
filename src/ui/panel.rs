use super::*;

impl Desktop {
    pub(super) fn inspector(&mut self, ui: &mut Ui) {
        if let Some(page) = segments(
            ui,
            ui.available_width(),
            self.page,
            &[
                (Page::Desk, "投屏控制"),
                (Page::Board, "设备维护"),
                (Page::Mcp, "MCP 接入"),
            ],
        ) {
            self.page = page;
        }
        ui.add_space(12.);
        if let Some(msg) = self.task {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(msg);
            });
        }
        ScrollArea::vertical()
            .id_salt(self.page)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                match self.page {
                    Page::Desk => self.desk(ui),
                    Page::Board => self.board_page(ui),
                    Page::Mcp => self.mcp_page(ui),
                }
            });
    }

    fn ports(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = if self.board.port.is_empty() {
                "未发现串口"
            } else {
                &self.board.port
            };
            ComboBox::from_id_salt("usb")
                .width(ui.available_width() - 38.)
                .truncate()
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
            if refresh(ui).clicked() {
                self.scan();
            }
        });
        if self.bootloader() {
            note(ui, "下载模式，请在「设备维护」中刷写固件。");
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

    fn desk(&mut self, ui: &mut Ui) {
        let idle = self.task.is_none();
        let connected = self.device.is_some();
        ui.horizontal(|ui| {
            ui.heading("控制板");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if connected {
                    note(ui, "已连接");
                    dot(ui, colors(ui).online);
                } else if self.wifi || !self.board.port.is_empty() {
                    note(ui, "未连接");
                }
            });
        });
        ui.add_enabled_ui(idle, |ui| {
            if let Some(data) = &self.device {
                let s = |k: &str| data[k].as_str().unwrap_or("—");
                ui.label(s("endpoint"));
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
                    if ui.button("检查连接").clicked() {
                        self.action("status", json!({}));
                    }
                    if ui.button("断开").clicked() {
                        self.disconnect();
                    }
                });
            } else {
                if let Some(wifi) = segments(
                    ui,
                    ui.available_width(),
                    self.wifi,
                    &[(false, "USB 串口"), (true, "Wi-Fi")],
                ) {
                    self.wifi = wifi;
                }
                let valid = if self.wifi {
                    field(ui, &mut self.prefs.address, "IP 或主机名与端口", false);
                    field(ui, &mut self.prefs.board_key, "控制密钥", true);
                    !self.prefs.address.is_empty() && !self.prefs.board_key.is_empty()
                } else {
                    self.ports(ui);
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
        ui.horizontal(|ui| {
            ui.heading("手机适配");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let live_mirror = self.hub.video.latest().is_ok();
                if let Some(data) = &self.device {
                    if data["calibrated"] == true {
                        note(ui, "已就绪");
                        dot(ui, colors(ui).online);
                    } else if self.task == Some("正在自动校准指针") {
                        note(ui, "自动校准中");
                    } else if live_mirror {
                        note(ui, "待校准");
                    } else {
                        note(ui, "等待投屏");
                    }
                } else if live_mirror {
                    note(ui, "已投屏");
                    dot(ui, colors(ui).online);
                } else {
                    note(ui, "自动识别");
                }
            });
        });

        let model_desc = self
            .detected_model
            .clone()
            .or_else(|| {
                crate::control::preset_label(self.size.0, self.size.1).map(str::to_string)
            })
            .unwrap_or_else(|| "自定义设备".into());
        let mode_tag = if self.manual_size_override {
            "手动尺寸"
        } else {
            "自动适配"
        };
        ui.label(format!("{model_desc}  ({} × {})", self.size.0, self.size.1));
        note(ui, format!("设备型号与指针标定均按投屏画面{mode_tag}"));

        if let Some(warn) = self.auto_cal_note.clone() {
            ui.colored_label(colors(ui).error, warn);
            if ui
                .add_enabled(
                    idle && connected && self.hub.video.latest().is_ok() && !self.hub.control.paused(),
                    Button::new("重新自动校准"),
                )
                .clicked()
            {
                self.auto_cal_note = None;
                self.auto_calibrate();
            }
        }

        let disabled_hint = if !connected {
            Some("请先连接控制板")
        } else if !idle {
            Some("请等待当前操作完成")
        } else if !self.hub.video.input_allowed() {
            Some("请先确认本次投屏")
        } else if self.hub.control.paused() {
            Some("请先恢复操控")
        } else {
            None
        };
        ui.add_enabled_ui(disabled_hint.is_none(), |ui| {
            if ui
                .add(Button::new("回主屏幕").min_size(vec2(ui.available_width(), 30.)))
                .on_hover_text("返回 iPhone 主屏幕")
                .on_disabled_hover_text(disabled_hint.unwrap_or_default())
                .clicked()
            {
                self.action("home_screen", json!({}));
            }
        });

        rule(ui);
        self.endpoint(ui);
        if let Some(call) = self.hub.activity.lock().unwrap().front() {
            note(
                ui,
                format!(
                    "{}   ·   {:.1} ms",
                    call.name,
                    call.duration.as_secs_f64() * 1000.
                ),
            );
        }

        rule(ui);
        CollapsingHeader::new("高级选项")
            .default_open(false)
            .show(ui, |ui| {
                let current_mode = self.display.mode();
                ui.label("投屏画质");
                if let Some(next_mode) = segments(
                    ui,
                    ui.available_width(),
                    current_mode,
                    &[
                        (receiver::QualityMode::Auto, "自动"),
                        (receiver::QualityMode::High, "超清"),
                        (receiver::QualityMode::Balanced, "均衡"),
                        (receiver::QualityMode::Smooth, "流畅"),
                    ],
                ) {
                    self.display.set_mode(next_mode);
                    self.toast(format!(
                        "画质模式已设为「{}」（下次投屏连接生效）",
                        next_mode.label()
                    ));
                }
                let (dw, dh, dfps) = self.display.tier().spec();
                note(
                    ui,
                    format!(
                        "当前上限 {}×{} @ {}fps，自动模式会随网络波动调节",
                        dw, dh, dfps
                    ),
                );

                ui.add_space(6.);
                ui.add_enabled_ui(disabled_hint.is_none(), |ui| {
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - ui.spacing().item_spacing.x) * 0.5;
                        if ui
                            .add(Button::new("重新校准指针").min_size(vec2(width, 28.)))
                            .on_hover_text("通常会自动完成，仅在指针明显偏移时手动触发")
                            .clicked()
                        {
                            self.action("calibrate", json!({}));
                        }
                        if ui
                            .add(Button::new("指针归零").min_size(vec2(width, 28.)))
                            .on_hover_text("将指针移回屏幕左上角")
                            .clicked()
                        {
                            self.action("pointer_home", json!({}));
                        }
                    });
                });

                ui.add_space(6.);
                let saved_profiles = self.profiles.clone();
                let current_preset = crate::control::PHONE_PRESETS
                    .iter()
                    .find(|p| (p.width, p.height) == self.size)
                    .map(|p| format!("{} ({}×{})", p.label, p.width, p.height))
                    .unwrap_or_else(|| format!("自定义 ({}×{})", self.size.0, self.size.1));
                ui.label("手动覆盖设备尺寸");
                ui.add_enabled_ui(idle, |ui| {
                    let mut picked: Option<Size> = None;
                    ComboBox::from_id_salt("phone_preset")
                        .width(ui.available_width())
                        .truncate()
                        .selected_text(current_preset)
                        .show_ui(ui, |ui| {
                            for preset in crate::control::PHONE_PRESETS {
                                let calibrated = saved_profiles.iter().any(|s| {
                                    s.width == preset.width
                                        && s.height == preset.height
                                        && s.calibrated
                                });
                                let text = if calibrated {
                                    format!(
                                        "{} ({}×{}) · 已校准",
                                        preset.label, preset.width, preset.height
                                    )
                                } else {
                                    format!(
                                        "{} ({}×{})",
                                        preset.label, preset.width, preset.height
                                    )
                                };
                                if ui
                                    .selectable_label(
                                        self.size == (preset.width, preset.height),
                                        text,
                                    )
                                    .clicked()
                                {
                                    picked = Some((preset.width, preset.height));
                                }
                            }
                        });
                    if let Some(next) = picked {
                        if next != self.size {
                            self.apply_size(next, false);
                        }
                    }
                    if self.manual_size_override && ui.button("恢复自动识别").clicked() {
                        self.manual_size_override = false;
                        self.auto_sized_epoch = None;
                    }
                });
            });
    }

    fn board_page(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        if ui.available_height() < 560. {
            ui.spacing_mut().item_spacing.y = 7.;
        }
        ui.horizontal(|ui| ui.heading("USB 控制板"));
        if self.device.is_some() {
            note(ui, "维护将断开当前操控连接。");
        }
        ui.add_enabled_ui(self.task.is_none(), |ui| {
            self.ports(ui);
            ui.add_enabled_ui(self.serial_ready(), |ui| {
                if ui.button("读取状态").clicked() {
                    self.maintenance("inspect");
                }
            });
            if let Some(info) = &self.board.info {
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
            }
            rule(ui);
            ui.heading("Wi-Fi");
            field(ui, &mut self.board.ssid, "2.4 GHz 网络名称", false);
            field(ui, &mut self.board.password, "Wi-Fi 密码", true);
            ui.add_enabled_ui(self.serial_ready() && !self.board.ssid.is_empty(), |ui| {
                if primary(ui, "写入 Wi-Fi 配置")
                    .on_hover_text("密码仅通过 USB 发送至控制板，控制密钥保存在本机。")
                    .clicked()
                {
                    self.maintenance("wifi");
                }
            });
            if !self.prefs.board_key.is_empty() && ui.button("复制控制密钥").clicked() {
                ui.ctx().copy_text(self.prefs.board_key.clone());
                self.toast("已复制控制密钥");
            }
            rule(ui);
            ui.heading("固件更新");
            note(
                ui,
                format!(
                    "Tapveo v{}   ·   Seeed XIAO ESP32-S3",
                    board::FIRMWARE_VERSION
                ),
            );
            ui.add_enabled_ui(!self.board.port.is_empty(), |ui| {
                if self.board.confirm {
                    ui.colored_label(
                        c.error,
                        "将改写启动程序、分区表和系统。请先备份，更新中勿拔线或退出。",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("取消").clicked() {
                            self.board.confirm = false;
                        }
                        if ui
                            .add(
                                Button::new(RichText::new("确认型号并刷写").color(Color32::WHITE))
                                    .fill(RED),
                            )
                            .clicked()
                        {
                            self.maintenance("flash");
                        }
                    });
                } else if ui.button("刷写内置固件").clicked() {
                    self.board.confirm = true;
                }
            });
        });
        if let Some(p) = &self.board.progress {
            ui.add(ProgressBar::new(p.load(Ordering::Relaxed) as f32 / 100.).show_percentage());
        }
    }

    fn endpoint(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        ui.horizontal(|ui| {
            ui.heading("本机 MCP");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (label, color) = match self.server {
                    Some(Ok(_)) => ("在线", c.online),
                    Some(Err(_)) => ("离线", c.error),
                    None => ("启动中", c.secondary),
                };
                note(ui, label);
                dot(ui, color);
            });
        });
        match &self.server {
            Some(Ok(port)) => {
                let address = format!("127.0.0.1:{port}");
                ui.horizontal(|ui| {
                    ui.monospace(address);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button("复制地址")
                            .on_hover_text("复制含访问密钥的完整地址")
                            .clicked()
                        {
                            ui.ctx().copy_text(self.prefs.url());
                            self.toast("已复制地址，含密钥，请勿分享");
                        }
                    });
                });
            }
            Some(Err(e)) => {
                ui.colored_label(c.error, format!("监听失败。{e}"));
                ui.horizontal(|ui| {
                    ui.add(DragValue::new(&mut self.prefs.port).range(1025..=65535));
                    if ui.button("重试").clicked() {
                        self.save();
                        self.start_mcp();
                    }
                });
            }
            None => (),
        }
    }

    fn mcp_page(&mut self, ui: &mut Ui) {
        self.endpoint(ui);
        note(ui, "Streamable HTTP 地址含访问密钥，请勿分享。");
        ui.add_enabled_ui(matches!(self.server, Some(Ok(_))), |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x) * 0.5;
                if ui
                    .add(Button::new("复制 JSON").min_size(vec2(width, 30.)))
                    .clicked()
                {
                    ui.ctx().copy_text(
                        serde_json::to_string_pretty(
                            &json!({"mcpServers":{"lumaport":{"url":self.prefs.url()}}}),
                        )
                        .unwrap(),
                    );
                    self.toast("已复制 JSON 配置");
                }
                if ui
                    .add(Button::new("复制 Codex TOML").min_size(vec2(width, 30.)))
                    .clicked()
                {
                    ui.ctx().copy_text(format!(
                        "[mcp_servers.lumaport]\nurl = \"{}\"\n",
                        self.prefs.url()
                    ));
                    self.toast("已复制 Codex 配置");
                }
            });
        });
        rule(ui);
        ui.heading("调用记录");
        let history = self.hub.activity.lock().unwrap();
        if history.is_empty() {
            note(ui, "暂无调用");
        }
        for item in history.iter().take(12) {
            ui.horizontal(|ui| {
                let c = colors(ui);
                dot(ui, if item.ok { c.online } else { c.error });
                ui.monospace(item.name);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    note(
                        ui,
                        format!(
                            "{}{:.1} ms",
                            if item.ok { "" } else { "失败  " },
                            item.duration.as_secs_f64() * 1000.
                        ),
                    )
                });
            });
        }
    }
}
