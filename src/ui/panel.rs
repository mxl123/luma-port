use super::*;
use crate::receiver::QualityMode;

impl Desktop {
    pub(super) fn open_panel(&mut self, page: Option<Page>) {
        if self.panel == page {
            return;
        }
        if matches!(self.task, Some(Task::Flash | Task::Configure)) {
            self.toast(msg::WRITING);
            return;
        }
        self.cancel_pointer();
        self.board.confirm = false;
        self.panel = page;
        self.ctx.request_repaint();
    }

    pub(super) fn inspector(&mut self, ui: &mut Ui, current: Page) {
        let t = self.labels();
        let c = colors(ui);
        let width = ui.available_width();
        ui.horizontal(|ui| {
            if let Some(next) = segments(
                ui,
                width - 40.,
                current,
                &[
                    (Page::Desk, t.controls),
                    (Page::Settings, t.settings),
                    (Page::Mcp, "MCP"),
                ],
            ) {
                self.open_panel(Some(next));
            }
            if icon_button(ui, Icon::Panel, t.collapse_sidebar).clicked() {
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
                    note(ui, task.label(t));
                } else if let Some(item) = latest {
                    dot(ui, if item.ok { c.online } else { c.error });
                    let operation = match item.name {
                        "pointer" => t.gesture,
                        "calibrate" => t.calibration,
                        "verify_pointer" => t.verify_pointer,
                        "scroll" => t.scroll,
                        "type" => t.type_text,
                        "key" => t.key,
                        "status" => t.status,
                        "home_screen" => t.home_screen,
                        "pointer_home" => t.home_pointer,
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
                    .on_hover_text(t.elapsed_hint);
                }
                if self.device.is_none() {
                    return;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.hub.control.paused() {
                        ui.colored_label(c.accent, t.paused);
                    } else if note_width(ui, t.pause_shortcut) <= ui.available_width() {
                        note(ui, t.pause_shortcut);
                    }
                });
            },
        );
    }

    fn ports(&mut self, ui: &mut Ui) {
        let t = self.labels();
        ui.horizontal(|ui| {
            let label = if self.board.port.is_empty() {
                if self.board.scanning && self.board.ports.is_empty() {
                    t.scanning
                } else if self.board.ports.is_empty() {
                    t.no_esp
                } else {
                    t.pick_board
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
                        note(ui, t.usb_cable);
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
            if refresh(ui, t).clicked() {
                self.scan();
            }
        });
        if self.bootloader() {
            note(ui, t.bootloader);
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
        let t = self.labels();
        let idle = self.task.is_none();
        let route = self.device.as_ref().and_then(|data| data["route"].as_str());
        if let Some(route @ ("ble" | "usb")) = route {
            let status = if route == "ble" { t.ble_hid } else { "USB HID" };
            self.connected_desk(ui, status);
            return;
        }
        let status = if self.device.is_some() {
            t.pairing
        } else if self.prefs.reconnect.is_some() {
            t.auto_reconnect
        } else if self.task == Some(Task::Connect) {
            t.connecting
        } else {
            t.disconnected
        };
        section(ui, Icon::Board, t.board, status, false);
        if self.device.is_some() {
            note(ui, t.pair_hint);
            self.board_details(ui);
            return;
        }
        if let Some(target) = &self.prefs.reconnect {
            note(
                ui,
                match target {
                    Reconnect::Usb(_) => t.wait_usb,
                    Reconnect::Wifi => t.wait_wifi,
                },
            );
            if ui.add_enabled(idle, Button::new(t.stop_retry)).clicked() {
                self.forget_board();
            }
            return;
        }
        ui.add_enabled_ui(idle, |ui| {
            if let Some(wifi) = segments(
                ui,
                ui.available_width(),
                self.wifi,
                &[(false, t.serial), (true, "Wi-Fi")],
            ) {
                self.wifi = wifi;
            }
            let valid = if self.wifi {
                field(ui, &mut self.board.address, t.address_hint, false);
                field(ui, &mut self.board.key, t.control_key, true);
                !self.board.address.trim().is_empty() && !self.board.key.is_empty()
            } else {
                self.ports(ui);
                self.serial_ready()
            };
            if valid || self.wifi || !self.board.ports.is_empty() {
                ui.add_enabled_ui(valid, |ui| {
                    if primary(ui, t.connect_board).clicked() {
                        self.connect();
                    }
                });
            }
            if self.wifi && !valid {
                note(ui, t.wifi_setup);
            } else if !self.wifi && self.board.ports.is_empty() {
                note(ui, t.plug_in);
            } else if valid {
                note(ui, t.remember);
            }
        });
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        let t = self.labels();
        ui.heading(t.language);
        if let Some(language) = segments(
            ui,
            ui.available_width(),
            self.prefs.language,
            &[
                (Language::System, t.system),
                (Language::English, "English"),
                (Language::Chinese, "简体中文"),
            ],
        ) {
            self.prefs.language = language;
            self.save();
            ui.ctx().request_repaint();
        }
        rule(ui);
        let idle = self.task.is_none();
        let live = self.hub.video.latest().is_ok();
        let ready = self.can_input();
        let mode = self.display.mode();
        let (w, _, fps) = self.display.tier().spec();
        let detail = if live { t.next_size(w) } else { t.max_fps(fps) };
        section(ui, Icon::Sliders, t.video_quality, &detail, false);
        if let Some(next) = segments(
            ui,
            ui.available_width(),
            mode,
            &[
                (QualityMode::Auto, t.auto),
                (QualityMode::High, t.high),
                (QualityMode::Balanced, t.balanced),
                (QualityMode::Smooth, t.smooth),
            ],
        ) {
            self.display.set_mode(next);
            self.prefs.quality = next;
            self.save();
            if live {
                self.toast(msg::quality_changed(next));
            }
        }
        let model = match self.display.mode() {
            QualityMode::Auto => t.recommended(t.tier(self.display.tier())),
            QualityMode::High => t.high_hint.into(),
            QualityMode::Balanced => t.balanced_hint.into(),
            QualityMode::Smooth => t.smooth_hint.into(),
        };
        note(ui, model);
        ui.add_space(2.);
        CollapsingHeader::new(t.sizing)
            .id_salt("sizing")
            .show(ui, |ui| {
                ui.add_enabled_ui(idle, |ui| self.sizing(ui, ready));
            });
        rule(ui);
        self.board_page(ui);
    }

    fn typing_issue(&self) -> Option<String> {
        let t = self.labels();
        if self.typing.is_empty() {
            return None;
        }
        if self.typing.chars().any(char::is_control) {
            return Some(t.single_line.into());
        }
        if let Err(error) = crate::control::validate_text(&self.typing) {
            return Some(msg::from_error(&error).text(self.prefs.language).to_owned());
        }
        if self.typing.is_ascii() {
            return None;
        }
        if !crate::ocr::available() {
            return Some(
                if cfg!(windows) {
                    t.ocr_install
                } else {
                    t.no_chinese_input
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
            return Some(t.chinese_portrait.into());
        }
        None
    }

    pub(super) fn text_input(&mut self, ui: &mut Ui, ready: bool) {
        let t = self.labels();
        let mut issue = None;
        ui.horizontal(|ui| {
            // Enter accepts the local IME candidate. Only an explicit click
            // may send a Chinese draft, even on the frame the IME commits.
            let ime = ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_))));
            let allow_enter = !ime && self.typing.is_ascii();
            let edit = TextEdit::singleline(&mut self.typing)
                .return_key(
                    allow_enter.then_some(KeyboardShortcut::new(Modifiers::NONE, Key::Enter)),
                )
                .hint_text(t.type_hint)
                .margin(Margin::symmetric(9, 8))
                .desired_width((ui.available_width() - 79.).max(60.));
            let response = ui
                .add_enabled(ready && self.task != Some(Task::Type), edit)
                .on_hover_text(t.typing_help)
                .on_disabled_hover_text(t.typing_disabled);
            issue = self.typing_issue();
            let can_send =
                ready && self.task.is_none() && !self.typing.is_empty() && issue.is_none();
            let enter = allow_enter
                && self.typing.is_ascii()
                && response.lost_focus()
                && ui.input(|i| i.key_pressed(Key::Enter));
            let submit = ui
                .add_enabled(can_send, Button::new(t.send).min_size(vec2(52., 31.)))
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
                        .text(t.confirmed(count, total))
                        .desired_width(ui.available_width() - 70.),
                );
                if ui
                    .add_enabled(!self.hub.control.paused(), Button::new(t.stop))
                    .clicked()
                {
                    self.pause(true);
                }
            });
        } else if let Some(reason) = issue {
            ui.colored_label(colors(ui).error, reason);
        } else if !self.typing.is_ascii() {
            note(ui, t.chinese_help);
        }
        if self.shortcut_keys && self.device.is_some() {
            ui.add_enabled_ui(ready && self.task.is_none(), |ui| {
                if ui
                    .add_enabled(
                        self.hub.video.latest().is_ok(),
                        Button::new(t.switch_keyboard).min_size(vec2(ui.available_width(), 30.)),
                    )
                    .on_hover_text(t.switch_hint)
                    .on_disabled_hover_text(t.switch_disabled)
                    .clicked()
                {
                    self.action("key", json!({"combo":"ctrl+space"}));
                }
                for row in [
                    [
                        (t.enter, "enter"),
                        (t.backspace, "backspace"),
                        (t.space, "space"),
                        ("Tab", "tab"),
                    ],
                    [("←", "left"), ("↑", "up"), ("↓", "down"), ("→", "right")],
                ] {
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 3. * ui.spacing().item_spacing.x) / 4.;
                        for (title, combo) in row {
                            if ui
                                .add(Button::new(title).min_size(vec2(w, 30.)))
                                .on_hover_text(t.key_hint(combo))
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
        let t = self.labels();
        let current = self
            .detected_model
            .as_ref()
            .map(|model| model.text(self.prefs.language))
            .filter(|_| !self.manual_size_override)
            .or_else(|| crate::control::preset_label(self.size.0, self.size.1))
            .unwrap_or(t.custom);
        note(
            ui,
            if self.manual_size_override {
                t.manual_size
            } else {
                t.auto_size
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
                        t.calibrated_suffix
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
                .add_enabled(ready, Button::new(t.home_pointer))
                .on_hover_text(t.home_pointer_hint)
                .clicked()
            {
                self.action("pointer_home", json!({}));
            }
            if self.manual_size_override && ui.button(t.reset_size).clicked() {
                self.manual_size_override = false;
                self.detected_model = None;
                self.auto_sized_epoch = None;
            }
        });
    }
    fn board_page(&mut self, ui: &mut Ui) {
        let t = self.labels();
        let c = colors(ui);
        if ui.available_height() < 560. {
            ui.spacing_mut().item_spacing.y = 7.;
        }
        ui.horizontal(|ui| {
            symbol(ui, Icon::Board, c.accent);
            ui.heading(t.usb_board);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(t.diagnostics).clicked() {
                    self.show_diagnostics = true;
                }
            });
        });
        if self.device.is_some() {
            note(ui, t.maintenance_hint);
        }
        ui.add_enabled_ui(self.task.is_none(), |ui| {
            self.ports(ui);
            ui.add_enabled_ui(self.serial_ready(), |ui| {
                if ui.button(t.inspect).clicked() {
                    self.maintenance("inspect");
                }
            });
            if let Some(info) = &self.board.info {
                ui.label(t.firmware(&info.version, t.board_state(&info.wifi)));
                if info.wifi == "backoff" {
                    note(ui, t.wifi_backoff);
                }
                note(
                    ui,
                    format!(
                        "{}   ·   TCP {}",
                        info.ip.as_deref().unwrap_or(t.no_ip),
                        t.board_state(&info.tcp)
                    ),
                );
            }
            ui.add_space(4.);
            CollapsingHeader::new(t.wifi_config)
                .id_salt("wifi-config")
                .show(ui, |ui| {
                    field(ui, &mut self.board.ssid, t.ssid, false);
                    field(ui, &mut self.board.password, t.password, true);
                    ui.add_enabled_ui(self.serial_ready() && !self.board.ssid.is_empty(), |ui| {
                        if primary(ui, t.write_wifi)
                            .on_hover_text(t.write_wifi_hint)
                            .clicked()
                        {
                            self.maintenance("wifi");
                        }
                    });
                    if !self.prefs.board_key.is_empty() && ui.button(t.copy_key).clicked() {
                        ui.ctx().copy_text(self.prefs.board_key.clone());
                        self.toast(msg::KEY_COPIED);
                    }
                });
            let flash = CollapsingHeader::new(t.firmware_update)
                .id_salt("firmware-update")
                .show(ui, |ui| {
                    note(
                        ui,
                        format!(
                            "Tapveo v{}   ·   Seeed XIAO ESP32-S3",
                            board::FIRMWARE_VERSION
                        ),
                    );
                    ui.add_enabled_ui(!self.board.port.is_empty(), |ui| {
                        if self.board.confirm {
                            ui.colored_label(c.error, t.flash_warning);
                            ui.horizontal(|ui| {
                                if ui.button(t.cancel).clicked() {
                                    self.board.confirm = false;
                                }
                                if ui
                                    .add(
                                        Button::new(
                                            RichText::new(t.confirm_flash).color(Color32::WHITE),
                                        )
                                        .fill(RED),
                                    )
                                    .clicked()
                                {
                                    self.maintenance("flash");
                                }
                            });
                        } else if ui.button(t.flash).clicked() {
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
        let t = self.labels();
        let c = colors(ui);
        ui.horizontal(|ui| {
            symbol(ui, Icon::Terminal, c.accent);
            ui.heading(t.local_mcp);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (label, color) = match self.server {
                    Some(Ok(_)) => (t.online, c.online),
                    Some(Err(_)) => (t.offline, c.error),
                    None => (t.starting, c.secondary),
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
                            .button(t.copy_url)
                            .on_hover_text(t.copy_url_hint)
                            .clicked()
                        {
                            ui.ctx().copy_text(self.prefs.url());
                            self.toast(msg::URL_COPIED);
                        }
                    });
                });
            }
            Some(Err(_)) => {
                ui.colored_label(c.error, msg::LISTEN_FAILED.text(self.prefs.language));
                ui.horizontal(|ui| {
                    ui.add(DragValue::new(&mut self.prefs.port).range(1025..=65535));
                    if ui.button(t.retry).clicked() {
                        self.save();
                        self.start_mcp();
                    }
                });
            }
            None => (),
        }
    }

    fn mcp_page(&mut self, ui: &mut Ui) {
        let t = self.labels();
        self.endpoint(ui);
        note(ui, t.url_private);
        ui.add_enabled_ui(matches!(self.server, Some(Ok(_))), |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x) * 0.5;
                if ui
                    .add(Button::new(t.copy_json).min_size(vec2(width, 30.)))
                    .clicked()
                {
                    ui.ctx().copy_text(
                        serde_json::to_string_pretty(
                            &json!({"mcpServers":{"lumaport":{"url":self.prefs.url()}}}),
                        )
                        .unwrap(),
                    );
                    self.toast(msg::JSON_COPIED);
                }
                if ui
                    .add(Button::new(t.copy_toml).min_size(vec2(width, 30.)))
                    .on_hover_text("Codex TOML")
                    .clicked()
                {
                    ui.ctx().copy_text(format!(
                        "[mcp_servers.lumaport]\nurl = \"{}\"\n",
                        self.prefs.url()
                    ));
                    self.toast(msg::TOML_COPIED);
                }
            });
        });
        rule(ui);
        ui.heading(t.targeting);
        let mut enabled = self.hub.control.mcp_estimates_allowed();
        ui.add_enabled_ui(self.fast_available() || enabled, |ui| {
            ui.horizontal(|ui| {
                let label = t.allow_fast;
                let grant = ui.checkbox(&mut enabled, "");
                grant.widget_info(|| {
                    WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), enabled, label)
                });
                ui.label(label);
                if grant.changed() {
                    if let Err(e) = self.hub.control.allow_mcp_estimates(enabled) {
                        self.toast(msg::from_error(&e));
                    }
                }
            });
        });
        note(
            ui,
            if enabled {
                t.fast_enabled
            } else {
                t.fast_disabled
            },
        );
        rule(ui);
        section(ui, Icon::Clock, t.history, t.last_twelve, false);
        let history: Vec<_> = self
            .hub
            .activity
            .snapshot()
            .into_iter()
            .filter(|item| !item.local)
            .take(12)
            .collect();
        if history.is_empty() {
            note(ui, t.history_empty);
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
                            if item.ok { "" } else { t.failed },
                            item.duration.as_secs_f64() * 1000.
                        ),
                    )
                });
            });
        }
    }
}
