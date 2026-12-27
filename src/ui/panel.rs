use super::*;
use crate::receiver::QualityMode;

impl Desktop {
    pub(super) fn inspector(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let width = ui.available_width();
        let (tabs, group) = ui.allocate_exact_size(vec2(width, 41.), Sense::hover());
        ui.painter()
            .hline(tabs.x_range(), tabs.bottom(), Stroke::new(1_f32, c.line));
        for (i, (page, icon, title)) in [
            (Page::Desk, Icon::Mirror, "操控"),
            (Page::Board, Icon::Board, "设备"),
            (Page::Mcp, Icon::Terminal, "MCP"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(
                tabs.min + vec2(width * i as f32 / 3., 0.),
                vec2(width / 3., tabs.height()),
            );
            let selected = page == self.page;
            let response = ui
                .interact(r, group.id.with(page), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, title)
            });
            if response.hovered() {
                ui.painter()
                    .rect_filled(r.shrink2(vec2(2., 4.)), 6, c.control);
            }
            if response.has_focus() {
                ui.painter().rect_stroke(
                    r.shrink(2.),
                    6,
                    Stroke::new(1.5_f32, c.accent),
                    StrokeKind::Inside,
                );
            }
            let color = if selected { c.accent } else { c.secondary };
            icon.paint(ui.painter(), r.center() - vec2(19., 3.), 18., color);
            ui.painter().text(
                r.center() + vec2(10., -3.),
                Align2::CENTER_CENTER,
                title,
                heading(14.),
                color,
            );
            if selected {
                ui.painter().rect_filled(
                    Rect::from_center_size(r.center_bottom(), vec2(r.width() - 20., 2.5)),
                    2,
                    c.accent,
                );
            }
            if response.clicked() {
                self.page = page;
                self.board.confirm = false;
            }
        }
        ui.add_space(9.);
        let footer = Rect::from_min_size(
            pos2(ui.max_rect().left(), ui.max_rect().bottom() - 31.),
            vec2(width, 31.),
        );
        let area = Rect::from_min_max(ui.cursor().min, pos2(footer.right(), footer.top() - 9.));
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.set_clip_rect(area.expand2(vec2(2., 2.)).intersect(ui.clip_rect()));
            if area.height() < 550. {
                ui.spacing_mut().item_spacing.y = 6.;
            }
            ScrollArea::vertical()
                .id_salt(self.page)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width());
                    match self.page {
                        Page::Desk => self.desk(ui, area.height() < 555.),
                        Page::Board => self.board_page(ui),
                        Page::Mcp => self.mcp_page(ui),
                    }
                    ui.add_space(3.);
                });
        });
        ui.painter()
            .hline(footer.x_range(), footer.top(), Stroke::new(1_f32, c.line));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(footer.translate(vec2(0., 6.)))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                if let Some(task) = self.task.filter(|t| {
                    *t != Task::CheckRoute && self.task_start.elapsed() >= Duration::from_millis(95)
                }) {
                    ui.add(Spinner::new().size(14.).color(c.accent));
                    note(ui, task.label());
                } else if let Some(item) = self.hub.activity.latest() {
                    dot(ui, if item.ok { c.online } else { c.error });
                    let operation = match item.name {
                        "pointer" => "手势",
                        "calibrate" => "校准",
                        "scroll" => "滚动",
                        "type" => "文字输入",
                        "key" => "按键",
                        "status" => "连接检查",
                        "home_screen" => "回主屏幕",
                        "pointer_home" => "指针归零",
                        _ => item.name,
                    };
                    let title = if item.local {
                        operation.to_owned()
                    } else {
                        format!("MCP · {}", item.name)
                    };
                    ui.add(
                        Label::new(
                            RichText::new(format!(
                                "{title}   {:.0} ms",
                                item.duration.as_secs_f64() * 1000.
                            ))
                            .size(12.)
                            .color(c.secondary),
                        )
                        .truncate(),
                    )
                    .on_hover_text("从本机开始处理到操作返回。手势包含鼠标按住的时间。");
                } else {
                    let online = matches!(self.server, Some(Ok(_)));
                    dot(ui, if online { c.online } else { c.secondary });
                    note(
                        ui,
                        if online {
                            "本机 MCP 在线"
                        } else if self.server.is_none() {
                            "MCP 启动中"
                        } else {
                            "MCP 未启动"
                        },
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.hub.control.paused() {
                        ui.colored_label(c.accent, "已暂停");
                    } else if ui.available_width() > 79. {
                        note(ui, "Esc  暂停操控");
                    }
                });
            },
        );
    }

    fn ports(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = if self.board.port.is_empty() {
                if self.board.scanning && self.board.ports.is_empty() {
                    "正在查找 USB 设备"
                } else if self.board.ports.is_empty() {
                    "未检测到 ESP32"
                } else {
                    "请选择控制板"
                }
            } else {
                &self.board.port
            };
            ComboBox::from_id_salt("usb")
                .width(ui.available_width() - 38.)
                .truncate()
                .selected_text(label)
                .show_ui(ui, |ui| {
                    if self.board.ports.is_empty() {
                        note(ui, "请用 USB 数据线接入控制板");
                    }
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
            note(ui, "控制板处于下载模式，请在「设备」中刷写固件。");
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

    fn desk(&mut self, ui: &mut Ui, compact: bool) {
        let idle = self.task.is_none();
        let connected = self.device.is_some();
        let live = self.hub.video.latest().is_ok();
        let ready = self.can_input();
        let calibrated = self
            .device
            .as_ref()
            .is_some_and(|d| d["calibrated"] == true);
        let route = self.device.as_ref().and_then(|data| data["route"].as_str());
        let status = match route {
            Some("ble") => "蓝牙 HID",
            Some("usb") => "USB HID",
            Some(_) => "等待手机配对",
            None if self.task == Some(Task::Connect) => "连接中",
            None => "未连接",
        };
        section(
            ui,
            Icon::Board,
            "ESP32 控制板",
            status,
            matches!(route, Some("ble" | "usb")),
        );
        ui.add_enabled_ui(idle, |ui| {
            if let Some(data) = &self.device {
                let endpoint = data["endpoint"].as_str().unwrap_or("ESP32");
                ui.add(Label::new(endpoint).truncate())
                    .on_hover_text(endpoint);
                if data["route"] == "none" {
                    note(ui, "请在 iPhone 蓝牙设置中配对，再检查连接。");
                }
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 8.) * 0.5;
                    if ui
                        .add(Button::new("检查连接").min_size(vec2(width, 30.)))
                        .clicked()
                    {
                        self.action("status", json!({}));
                    }
                    if ui
                        .add(Button::new("断开").min_size(vec2(width, 30.)))
                        .clicked()
                    {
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
                    field(ui, &mut self.board.address, "主机名或 IP 地址和端口", false);
                    field(ui, &mut self.board.key, "控制密钥", true);
                    !self.board.address.trim().is_empty() && !self.board.key.is_empty()
                } else {
                    self.ports(ui);
                    self.serial_ready()
                };
                ui.add_enabled_ui(valid, |ui| {
                    if primary(ui, "连接控制板").clicked() {
                        self.connect();
                    }
                });
                if self.wifi && !valid {
                    note(ui, "首次使用，请在「设备」中通过 USB 配置 Wi-Fi。");
                } else if !self.wifi && self.board.ports.is_empty() {
                    note(ui, "用 USB 数据线接入控制板，插入后自动检测。");
                }
            }
        });
        rule(ui);
        let state = if self.hub.control.paused() {
            "已暂停"
        } else if !self.hub.video.input_allowed() {
            "待确认"
        } else if calibrated {
            "已校准"
        } else if !live {
            "等待投屏"
        } else if !connected {
            "等待控制板"
        } else {
            "待校准"
        };
        section(ui, Icon::Pointer, "指针与键盘", state, calibrated && ready);
        let fast = self.fast();
        ui.add_enabled_ui(idle && ready && live, |ui| {
            if let Some(next) = segments(
                ui,
                ui.available_width(),
                fast,
                &[(false, "视觉校正"), (true, "快速估算")],
            ) {
                self.choose_mode(next);
            }
        });
        if let Some(warning) = &self.auto_cal_note {
            ui.colored_label(colors(ui).error, warning);
        } else if fast {
            ui.colored_label(
                colors(ui).accent,
                "仅对本窗口生效。可能出现偏移，精确点击请用视觉校正。",
            );
        } else if !self.hub.video.input_allowed() {
            note(ui, "核对手机画面，在预览下方确认本次投屏。");
        } else if self.hub.control.paused() {
            note(ui, "操控已暂停。可在预览右上角恢复。");
        } else if !ready || !live || !calibrated {
            note(ui, "在 iPhone 开启辅助触控，指针颜色设为红色。");
        } else {
            note(ui, "在画面上点击、长按、拖动或用滚轮滑动。");
        }
        // In short windows reserve room for quality and device size. Show the
        // inactive keyboard row as soon as a board is attached.
        if connected || !compact {
            ui.add_enabled_ui(idle && ready, |ui| {
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 8.) * 0.5;
                    if action_button(ui, "回主屏幕", w, Icon::Home).clicked() {
                        self.action("home_screen", json!({}));
                    }
                    ui.add_enabled_ui(live || !ready, |ui| {
                        if action_button(
                            ui,
                            if calibrated {
                                "重新校准"
                            } else {
                                "校准指针"
                            },
                            w,
                            Icon::Focus,
                        )
                        .on_hover_text("竖屏显示红色指针，校准期间请勿移动手机指针")
                        .clicked()
                        {
                            self.choose_mode(false);
                            self.action("calibrate", json!({}));
                        }
                    });
                });
            });
            self.text_input(ui, ready);
        }
        rule(ui);
        let mode = self.display.mode();
        let (w, _, fps) = self.display.tier().spec();
        let detail = if live {
            format!("下次长边  {w} px")
        } else {
            format!("最高 {fps} fps")
        };
        section(ui, Icon::Sliders, "投屏画质", &detail, false);
        if let Some(next) = segments(
            ui,
            ui.available_width(),
            mode,
            &[
                (QualityMode::Auto, "自动"),
                (QualityMode::High, "高清"),
                (QualityMode::Balanced, "均衡"),
                (QualityMode::Smooth, "低延迟"),
            ],
        ) {
            self.display.set_mode(next);
            self.prefs.quality = next;
            self.save();
            if live {
                self.toast(format!("已选{}，重新投屏后生效", next.label()));
            }
        }
        let model = match self.display.mode() {
            QualityMode::Auto => format!(
                "按画面流畅度选择画质，当前建议{}。",
                self.display.tier().label()
            ),
            QualityMode::High => "优先保留文字和图像细节，长边最高 1920 px。".into(),
            QualityMode::Balanced => "兼顾清晰度和流畅度，长边最高 1440 px。".into(),
            QualityMode::Smooth => "减轻网络和解码负担，长边最高 1080 px。".into(),
        };
        note(ui, model);
        ui.add_space(2.);
        CollapsingHeader::new("设备尺寸与指针归零")
            .id_salt("sizing")
            .show(ui, |ui| {
                ui.add_enabled_ui(idle, |ui| self.sizing(ui, ready));
            });
    }

    fn text_input(&mut self, ui: &mut Ui, ready: bool) {
        let mut supported = true;
        ui.horizontal(|ui| {
            if self.device.is_some() {
                ui.add_enabled_ui(ready, |ui| {
                    if icon_button(ui, Icon::Keyboard, "显示或隐藏常用按键").clicked() {
                        self.shortcut_keys = !self.shortcut_keys;
                    }
                });
            }
            let edit = TextEdit::singleline(&mut self.typing)
                .hint_text("输入英文、数字或符号")
                .margin(Margin::symmetric(9, 8))
                .desired_width((ui.available_width() - 79.).max(60.));
            let response = ui
                .add_enabled(ready && self.task != Some(Task::Type), edit)
                .on_hover_text("先点选 iPhone 输入框并切到英文键盘。按回车发送。")
                .on_disabled_hover_text("先连接并配对控制板，恢复操控后即可输入");
            supported = self.typing.len() <= 1024
                && self
                    .typing
                    .bytes()
                    .all(|b| b.is_ascii_graphic() || b == b' ');
            let can_send = ready && self.task.is_none() && !self.typing.is_empty() && supported;
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let submit = ui
                .add_enabled(can_send, Button::new("发送").min_size(vec2(52., 31.)))
                .clicked();
            if self.refocus_text && self.task.is_none() {
                self.refocus_text = false;
                if ready && ui.input(|i| i.focused) && ui.memory(|m| m.focused().is_none()) {
                    response.request_focus();
                }
            }
            if can_send && (enter || submit) {
                self.send_text(enter);
            }
        });
        if self.task == Some(Task::Type) && !self.typing.is_empty() {
            let count = self.typed.load(Ordering::Acquire);
            let total = self.typing.len();
            ui.horizontal(|ui| {
                ui.add(
                    ProgressBar::new(count as f32 / total as f32)
                        .text(format!("已确认 {count} / {total}"))
                        .desired_width(ui.available_width() - 70.),
                );
                if ui
                    .add_enabled(!self.hub.control.paused(), Button::new("停止"))
                    .clicked()
                {
                    self.pause(true);
                }
            });
        }
        if self.shortcut_keys && self.device.is_some() {
            ui.add_enabled_ui(ready && self.task.is_none(), |ui| {
                for row in [
                    [
                        ("回车", "enter"),
                        ("退格", "backspace"),
                        ("空格", "space"),
                        ("Tab", "tab"),
                    ],
                    [("←", "left"), ("↑", "up"), ("↓", "down"), ("→", "right")],
                ] {
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 3. * ui.spacing().item_spacing.x) / 4.;
                        for (title, combo) in row {
                            if ui
                                .add(Button::new(title).min_size(vec2(w, 30.)))
                                .on_hover_text(format!("发送按键 {combo}"))
                                .clicked()
                            {
                                self.action("key", json!({"combo":combo}));
                            }
                        }
                    });
                }
            });
        }
        if !supported {
            ui.colored_label(
                colors(ui).error,
                "仅支持英文键盘可输入的字符，最多 1024 个。",
            );
        }
    }

    fn sizing(&mut self, ui: &mut Ui, ready: bool) {
        let current = self
            .detected_model
            .as_deref()
            .filter(|_| !self.manual_size_override)
            .or_else(|| crate::control::preset_label(self.size.0, self.size.1))
            .unwrap_or("自定义");
        note(
            ui,
            if self.manual_size_override {
                "手动设置的竖屏坐标"
            } else {
                "自动识别竖屏坐标，可手动调整"
            },
        );
        let mut picked = None;
        ComboBox::from_id_salt("device-size")
            .width(ui.available_width())
            .truncate()
            .selected_text(format!("{current}  ·  {} × {}", self.size.0, self.size.1))
            .show_ui(ui, |ui| {
                for p in crate::control::PHONE_PRESETS {
                    let size = (p.width, p.height);
                    let suffix = if self
                        .profiles
                        .iter()
                        .any(|item| item.calibrated && (item.width, item.height) == size)
                    {
                        "  已校准"
                    } else {
                        ""
                    };
                    if ui
                        .selectable_label(
                            self.size == size,
                            format!("{}   {} × {}{suffix}", p.label, p.width, p.height),
                        )
                        .clicked()
                    {
                        picked = Some(size);
                    }
                }
            });
        if let Some(size) = picked.filter(|size| *size != self.size) {
            self.apply_size(size, false);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(ready, Button::new("指针归零"))
                .on_hover_text("移动到屏幕左上角")
                .clicked()
            {
                self.action("pointer_home", json!({}));
            }
            if self.manual_size_override && ui.button("恢复自动识别").clicked() {
                self.manual_size_override = false;
                self.detected_model = None;
                self.auto_sized_epoch = None;
            }
        });
    }
    fn board_page(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        if ui.available_height() < 560. {
            ui.spacing_mut().item_spacing.y = 7.;
        }
        ui.horizontal(|ui| {
            symbol(ui, Icon::Board, c.accent);
            ui.heading("USB 控制板");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("连接诊断").clicked() {
                    self.show_diagnostics = true;
                }
            });
        });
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
            ui.heading("Wi-Fi 配置");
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
            symbol(ui, Icon::Terminal, c.accent);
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
        note(ui, "仅监听本机。Streamable HTTP 地址含访问密钥，请勿分享。");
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
        ui.heading("点击定位");
        let mut enabled = self.hub.control.mcp_estimates_allowed();
        ui.add_enabled_ui(self.fast_available() || enabled, |ui| {
            if ui
                .checkbox(&mut enabled, "允许本次投屏使用快速估算")
                .changed()
            {
                if let Err(e) = self.hub.control.allow_mcp_estimates(enabled) {
                    self.toast(e.to_string());
                }
            }
        });
        note(
            ui,
            if enabled {
                "客户端需指定 fast=true。快速点击可能偏移，仅用于低风险的大按钮。"
            } else {
                "默认使用视觉校正。竖屏投屏并校准后可启用快速估算，暂停或重连后自动关闭。"
            },
        );
        rule(ui);
        section(ui, Icon::Clock, "调用记录", "最近 12 次", false);
        let history: Vec<_> = self
            .hub
            .activity
            .snapshot()
            .into_iter()
            .filter(|item| !item.local)
            .take(12)
            .collect();
        if history.is_empty() {
            note(ui, "接入后显示工具名称和耗时，不保存输入内容。");
        }
        for item in history {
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
