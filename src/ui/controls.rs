//! Controls shown only after a board has a live HID route.
use super::*;

impl Desktop {
    pub(super) fn board_details(&mut self, ui: &mut Ui) {
        if let Some(endpoint) = self.device.as_ref().and_then(|d| d["endpoint"].as_str()) {
            ui.add(Label::new(endpoint).truncate())
                .on_hover_text(endpoint);
        }
        ui.add_enabled_ui(self.task.is_none(), |ui| {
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
        });
    }

    pub(super) fn connected_desk(&mut self, ui: &mut Ui, status: &str) {
        let c = colors(ui);
        let compact = ui.ctx().content_rect().height() < 570.;
        if compact && self.shortcut_keys {
            let busy = self.task == Some(Task::Type);
            if ui
                .add_enabled(!busy, Button::new("收起键盘").frame_when_inactive(false))
                .clicked()
            {
                self.shortcut_keys = false;
            }
            self.text_input(ui, self.can_input());
            return;
        }
        let calibrated = self
            .device
            .as_ref()
            .is_some_and(|d| d["calibrated"] == true);
        let (row, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 36.), Sense::click());
        let response = response
            .on_hover_text("查看端口、检查连接或断开控制板")
            .on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::CollapsingHeader,
                true,
                self.board.expanded,
                "ESP32 连接详情",
            )
        });
        if response.clicked() {
            self.board.expanded = !self.board.expanded;
        }
        let p = ui.painter();
        if response.hovered() || response.has_focus() {
            p.rect_filled(row, 8, c.track);
        }
        let light = row.left_center() + vec2(8., 0.);
        p.circle_filled(light, 6., SIGNAL.gamma_multiply(0.15));
        p.circle_filled(light, 3., SIGNAL);
        p.text(
            light + vec2(12., 0.),
            Align2::LEFT_CENTER,
            "ESP32",
            FontId::proportional(13.),
            c.text,
        );
        let tip = row.right_center() - vec2(10., 0.);
        let dir = if self.board.expanded { -1. } else { 1. };
        p.add(Shape::line(
            vec![
                tip + vec2(-4., -2. * dir),
                tip + vec2(0., 2. * dir),
                tip + vec2(4., -2. * dir),
            ],
            Stroke::new(1.35_f32, c.secondary),
        ));
        let channel = if self.wifi { "Wi-Fi" } else { "USB" };
        p.text(
            tip - vec2(12., 0.),
            Align2::RIGHT_CENTER,
            format!("{channel}  ·  {status}"),
            FontId::proportional(11.5),
            c.secondary,
        );
        if self.board.expanded {
            self.board_details(ui);
        }
        ui.separator();
        if !self.hub.video.input_allowed() {
            note(ui, "核对画面，在预览下方确认本次投屏。");
            return;
        }
        let ready = self.can_input();
        let live = self.hub.video.latest().is_ok();
        let idle = self.task.is_none();
        if self.hub.control.paused() {
            note(ui, "操控已暂停，点「恢复操控」继续。");
        }
        if compact && self.board.pointer_open && ui.button("返回操控").clicked() {
            self.board.pointer_open = false;
        }
        if !self.shortcut_keys && (!compact || self.board.pointer_open) {
            if live && calibrated {
                let fast = self.fast();
                ui.add_enabled_ui(idle && ready && self.fast_available(), |ui| {
                    if let Some(next) = segments(
                        ui,
                        ui.available_width(),
                        fast,
                        &[(false, "视觉校正"), (true, "快速估算")],
                    ) {
                        self.choose_mode(next);
                    }
                });
                if fast {
                    note(ui, "快速估算可能偏移，精确点击请用视觉校正。");
                }
            }
            if live {
                if let Some(warning) = &self.auto_cal_note {
                    ui.colored_label(c.error, warning);
                } else if !calibrated {
                    note(ui, "在 iPhone 开启辅助触控，指针颜色设为红色。");
                }
            }
        }
        if compact && self.board.pointer_open {
            return;
        }
        if !compact {
            ui.add_space(6.);
        }
        let w = (ui.available_width() - 8.) * 0.5;
        let mut toggle_keys = false;
        ui.horizontal(|ui| {
            if shortcut(ui, "回主屏幕", Icon::Home, w, idle && ready, false).clicked() {
                self.action("home_screen", json!({}));
            }
            let label = if calibrated {
                "重新校准"
            } else {
                "校准指针"
            };
            if shortcut(ui, label, Icon::Focus, w, live && ready && idle, false)
                .on_hover_text("竖屏显示红色指针，校准期间请勿移动手机指针")
                .on_disabled_hover_text("先连接竖屏镜像并恢复操控")
                .clicked()
            {
                self.choose_mode(false);
                self.action("calibrate", json!({}));
            }
        });
        ui.horizontal(|ui| {
            if shortcut(
                ui,
                "键盘输入",
                Icon::Keyboard,
                w,
                ready && idle,
                self.shortcut_keys,
            )
            .clicked()
            {
                toggle_keys = true;
            }
            if shortcut(ui, "复制画面", Icon::Capture, w, live, false)
                .on_hover_text("将当前投屏原图复制到本机剪贴板")
                .on_disabled_hover_text("连接镜像后可复制")
                .clicked()
            {
                self.copy_frame(ui.ctx());
            }
        });
        if compact
            && ui
                .add(
                    Button::new("指针定位")
                        .min_size(vec2(ui.available_width(), 32.))
                        .frame_when_inactive(false),
                )
                .clicked()
        {
            self.board.pointer_open = true;
        }
        if toggle_keys {
            self.shortcut_keys = !self.shortcut_keys;
            self.refocus_text = self.shortcut_keys;
        }
        if self.shortcut_keys && !compact {
            ui.add_space(6.);
            self.text_input(ui, ready);
        }
    }

    pub(super) fn copy_frame(&mut self, ctx: &Context) {
        if let Some(frame) = self
            .hub
            .video
            .latest()
            .ok()
            .filter(|f| self.preview_window.shows(f.epoch))
        {
            let (w, h) = frame.rgb.dimensions();
            let image = super::stage::preview_image(w, h, frame.rgb.as_raw());
            // Recheck approval after preparing the pixels in case the phone changed.
            if self
                .hub
                .video
                .latest()
                .is_ok_and(|current| current.epoch == frame.epoch)
            {
                ctx.copy_image(image);
                self.toast("画面已发送到剪贴板");
                return;
            }
        }
        self.toast("投屏已变化，未复制画面");
    }
}

fn shortcut(
    ui: &mut Ui,
    label: &str,
    icon: Icon,
    width: f32,
    enabled: bool,
    selected: bool,
) -> Response {
    if ui.ctx().content_rect().height() < 570. {
        return ui
            .add_enabled_ui(enabled, |ui| action_button(ui, label, width, icon))
            .inner;
    }
    ui.add_enabled_ui(enabled, |ui| {
        let (r, resp) = ui.allocate_exact_size(vec2(width, 64.), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, selected, label));
        let c = colors(ui);
        let p = ui.painter();
        let down = resp.is_pointer_button_down_on();
        let active = selected || resp.has_focus();
        let fill = if down {
            c.track
        } else if resp.hovered() || active {
            c.selected
        } else {
            c.control
        };
        let line = if active { c.accent } else { c.line };
        p.rect(r, 10, fill, Stroke::new(1_f32, line), StrokeKind::Inside);
        let top = r.min + vec2(14., if down { 13. } else { 12. });
        icon.paint(p, top + vec2(8., 8.), 18., c.secondary);
        p.text(
            top + vec2(0., 22.),
            Align2::LEFT_TOP,
            label,
            FontId::proportional(12.),
            c.text,
        );
        resp.on_hover_cursor(CursorIcon::PointingHand)
    })
    .inner
}
