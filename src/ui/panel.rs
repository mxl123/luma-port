use super::*;
use crate::receiver::QualityMode;

impl Desktop {
    pub(super) fn open_panel(&mut self, page: Option<Page>) {
        if self.panel == page {
            return;
        }
        if matches!(self.task, Some(Task::Flash | Task::Configure)) {
            self.toast("正在写入控制板，请等待完成");
            return;
        }
        self.cancel_pointer();
        self.board.confirm = false;
        self.panel = page;
        self.ctx.request_repaint();
    }

    pub(super) fn inspector(&mut self, ui: &mut Ui, current: Page) {
        let c = colors(ui);
        let width = ui.available_width();
        ui.horizontal(|ui| {
            if let Some(next) = segments(
                ui,
                width - 40.,
                current,
                &[
                    (Page::Desk, "操控"),
                    (Page::Settings, "设置"),
                    (Page::Mcp, "MCP"),
                ],
            ) {
                self.open_panel(Some(next));
            }
            if icon_button(ui, Icon::Panel, "收起侧栏").clicked() {
                self.open_panel(None);
            }
        });
        ui.add_space(4.);
        let compact = ui.ctx().content_rect().height() < 520.;
        let footer = Rect::from_min_size(
            pos2(ui.max_rect().left(), ui.max_rect().bottom() - 31.),
            vec2(width, 31.),
        );
        let area = Rect::from_min_max(
            ui.cursor().min,
            pos2(
                footer.right(),
                if compact {
                    ui.max_rect().bottom()
                } else {
                    footer.top() - 9.
                },
            ),
        );
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.set_clip_rect(area.expand2(vec2(2., 2.)).intersect(ui.clip_rect()));
            if area.height() < 550. {
                ui.spacing_mut().item_spacing.y = 6.;
                ui.spacing_mut().scroll.floating = false;
                ui.spacing_mut().scroll.bar_width = 4.;
            }
            ScrollArea::vertical()
                .id_salt(current)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width());
                    match current {
                        Page::Desk => self.desk(ui),
                        Page::Settings => self.settings_page(ui),
                        Page::Mcp => self.mcp_page(ui),
                    }
                    ui.add_space(3.);
                });
        });
        if compact {
            return;
        }
        let task = self.visible_task();
        let latest = self.hub.activity.latest().filter(|_| current != Page::Mcp);
        if task.is_none() && latest.is_none() && self.device.is_none() {
            return;
        }
        ui.painter()
            .hline(footer.x_range(), footer.top(), Stroke::new(1_f32, c.line));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(footer.translate(vec2(0., 6.)))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                if let Some(task) = task {
                    ui.add(Spinner::new().size(14.).color(c.accent));
                    note(ui, task.label());
                } else if let Some(item) = latest {
                    dot(ui, if item.ok { c.online } else { c.error });
                    let operation = match item.name {
                        "pointer" => "手势",
                        "calibrate" => "校准",
                        "verify_pointer" => "验证指针",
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
                }
                if self.device.is_none() {
                    return;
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
            note(ui, "控制板处于下载模式，请在「设置」中刷写固件。");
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
        let route = self.device.as_ref().and_then(|data| data["route"].as_str());
        if let Some(route @ ("ble" | "usb")) = route {
            let status = if route == "ble" {
                "蓝牙 HID"
            } else {
                "USB HID"
            };
            self.connected_desk(ui, status);
            return;
        }
        let status = if self.device.is_some() {
            "等待手机配对"
        } else if self.prefs.reconnect.is_some() {
            "自动重连中"
        } else if self.task == Some(Task::Connect) {
            "连接中"
        } else {
            "未连接"
        };
        section(ui, Icon::Board, "ESP32 控制板", status, false);
        if self.device.is_some() {
            note(ui, "请在 iPhone 蓝牙设置中配对，再检查连接。");
            self.board_details(ui);
            return;
        }
        if let Some(target) = &self.prefs.reconnect {
            note(
                ui,
                match target {
                    Reconnect::Usb(_) => "等待上次连接的 USB 控制板，请检查数据线。",
                    Reconnect::Wifi => "等待上次连接的 Wi-Fi 控制板，请检查网络。",
                },
            );
            if ui.add_enabled(idle, Button::new("停止自动重连")).clicked() {
                self.forget_board();
            }
            return;
        }
        ui.add_enabled_ui(idle, |ui| {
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
            if valid || self.wifi || !self.board.ports.is_empty() {
                ui.add_enabled_ui(valid, |ui| {
                    if primary(ui, "连接控制板").clicked() {
                        self.connect();
                    }
                });
            }
            if self.wifi && !valid {
                note(ui, "首次使用，请在「设置」中通过 USB 配置 Wi-Fi。");
            } else if !self.wifi && self.board.ports.is_empty() {
                note(ui, "用 USB 数据线接入控制板，插入后自动检测。");
            } else if valid {
                note(ui, "下次启动时自动重连。手动断开后停止重连。");
            }
        });
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        let idle = self.task.is_none();
        let live = self.hub.video.latest().is_ok();
        let ready = self.can_input();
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
        rule(ui);
        self.board_page(ui);
    }

    fn typing_issue(&self) -> Option<String> {
        if self.typing.is_empty() {
            return None;
        }
        if self.typing.chars().any(char::is_control) {
            return Some("请只输入单行文字。".into());
        }
        if let Err(error) = crate::control::validate_text(&self.typing) {
            return Some(error.to_string());
        }
        if self.typing.is_ascii() {
            return None;
        }
        if !crate::ocr::available() {
            return Some(
                if cfg!(windows) {
                    "请安装 Windows 简体中文文字识别语言包并重启应用。"
                } else {
                    "此系统暂不支持中文输入。"
                }
                .into(),
            );
        }
        if !self
            .hub
            .video
            .latest()
            .is_ok_and(|f| !f.map(self.size).landscape())
        {
            return Some("中文输入需要竖屏投屏，请先连接并确认镜像。".into());
        }
        None
    }

    pub(super) fn text_input(&mut self, ui: &mut Ui, ready: bool) {
        let mut issue = None;
        ui.horizontal(|ui| {
            // Enter accepts the local IME candidate. Only an explicit click
            // may send a Chinese draft, even on the frame the IME commits.
            let ime = ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_))));
            let allow_enter = !ime && self.typing.is_ascii();
            let edit = TextEdit::singleline(&mut self.typing)
                .return_key(allow_enter.then_some(KeyboardShortcut::new(Modifiers::NONE, Key::Enter)))
                .hint_text("输入中文、英文或数字")
                .margin(Margin::symmetric(9, 8))
                .desired_width((ui.available_width() - 79.).max(60.));
            let response = ui
                .add_enabled(ready && self.task != Some(Task::Type), edit)
                .on_hover_text("先点选 iPhone 输入框。英文用英文键盘，按回车发送。中文用简体中文全拼，点「发送」。")
                .on_disabled_hover_text("先连接并配对控制板，恢复操控后即可输入");
            issue = self.typing_issue();
            let can_send = ready && self.task.is_none() && !self.typing.is_empty() && issue.is_none();
            let enter = allow_enter && self.typing.is_ascii()
                && response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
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
            let (_, count, total) = self.text_progress();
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
        } else if let Some(reason) = issue {
            ui.colored_label(colors(ui).error, reason);
        } else if !self.typing.is_ascii() {
            note(ui, "请点选 iPhone 输入框，切到简体中文全拼，保持候选可见。点「发送」输入单行文字，最多 128 个字符。");
        }
        if self.shortcut_keys && self.device.is_some() {
            ui.add_enabled_ui(ready && self.task.is_none(), |ui| {
                if ui
                    .add_enabled(
                        self.hub.video.latest().is_ok(),
                        Button::new("切换手机输入法").min_size(vec2(ui.available_width(), 30.)),
                    )
                    .on_hover_text("向 iPhone 发送 Ctrl + 空格。请在投屏中确认已切到所需输入法。")
                    .on_disabled_hover_text("先确认投屏、恢复操控，并等待当前操作结束。")
                    .clicked()
                {
                    self.action("key", json!({"combo":"ctrl+space"}));
                }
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
            ui.add_space(4.);
            CollapsingHeader::new("Wi-Fi 配置").show(ui, |ui| {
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
            });
            let flash = CollapsingHeader::new("固件更新").show(ui, |ui| {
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
                                    Button::new(
                                        RichText::new("确认型号并刷写").color(Color32::WHITE),
                                    )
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
            if flash.body_returned.is_none() {
                self.board.confirm = false;
            }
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
        note(ui, "地址含访问密钥，仅供本机使用。");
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
            ui.horizontal(|ui| {
                let label = "允许本次投屏使用快速估算";
                let grant = ui.checkbox(&mut enabled, "");
                grant.widget_info(|| {
                    WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), enabled, label)
                });
                ui.label(label);
                if grant.changed() {
                    if let Err(e) = self.hub.control.allow_mcp_estimates(enabled) {
                        self.toast(e.to_string());
                    }
                }
            });
        });
        note(
            ui,
            if enabled {
                "客户端需指定 fast=true。快速点击可能偏移，仅用于低风险的大按钮。"
            } else {
                "竖屏校准后可启用。暂停或重连后恢复视觉校正。"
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
