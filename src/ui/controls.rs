//! Controls shown only after a board has a live HID route.
use super::chrome::toggle;
use super::*;

impl Desktop {
    pub(super) fn board_details(&mut self, ui: &mut Ui) {
        let t = self.labels();
        if let Some(endpoint) = self.device.as_ref().and_then(|d| d["endpoint"].as_str()) {
            ui.add(Label::new(endpoint).truncate())
                .on_hover_text(endpoint);
        }
        ui.add_enabled_ui(self.task.is_none(), |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 8.) * 0.5;
                if ui
                    .add(Button::new(t.check_connection).min_size(vec2(width, 30.)))
                    .clicked()
                {
                    self.action("status", json!({}));
                }
                if ui
                    .add(Button::new(t.disconnect).min_size(vec2(width, 30.)))
                    .on_hover_text(t.disconnect_hint)
                    .clicked()
                {
                    self.disconnect();
                }
            });
        });
    }

    pub(super) fn connected_desk(&mut self, ui: &mut Ui, status: &str) {
        let t = self.labels();
        let c = colors(ui);
        let height = ui.ctx().content_rect().height();
        let compact = height < 570.;
        // Reserve the full keyboard and IME guidance before showing tool rows.
        if self.shortcut_keys && height < 650. {
            if height < 430. {
                ui.spacing_mut().item_spacing.y = 4.;
                ui.spacing_mut().interact_size.y = 26.;
            }
            let busy = self.task == Some(Task::Type);
            if ui
                .add_enabled(
                    !busy,
                    Button::new(t.hide_keyboard).frame_when_inactive(false),
                )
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
            .on_hover_text(t.show_details)
            .on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::CollapsingHeader,
                true,
                self.board.expanded,
                t.esp_details,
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
            note(ui, t.approve_preview);
            return;
        }
        let ready = self.can_input();
        let live = self.hub.video.latest().is_ok();
        let idle = self.task.is_none();
        if self.hub.control.paused() && !live {
            note(ui, t.paused_hint);
        }
        if compact && self.board.pointer_open && ui.button(t.back_to_controls).clicked() {
            self.board.pointer_open = false;
        }
        if !self.shortcut_keys && (!compact || self.board.pointer_open) {
            self.pointer_controls(ui);
            if live && calibrated {
                let fast = self.fast();
                ui.add_enabled_ui(idle && ready && self.fast_available(), |ui| {
                    if let Some(next) = segments(
                        ui,
                        ui.available_width(),
                        fast,
                        &[(false, t.visual), (true, t.fast)],
                    ) {
                        self.choose_mode(next);
                    }
                });
                if fast {
                    note(ui, t.fast_warning);
                }
            }
            if live {
                if let Some(warning) = &self.auto_cal_note {
                    ui.colored_label(c.error, warning.text(self.prefs.language));
                } else if !calibrated {
                    note(ui, t.red_pointer);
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
            if shortcut(ui, t.home_screen, Icon::Home, w, idle && ready, false).clicked() {
                self.action("home_screen", json!({}));
            }
            let label = if calibrated {
                t.recalibrate
            } else {
                t.calibrate
            };
            if shortcut(ui, label, Icon::Focus, w, live && ready && idle, false)
                .on_hover_text(t.calibrate_hint)
                .on_disabled_hover_text(t.portrait_required)
                .clicked()
            {
                self.choose_mode(false);
                self.action("calibrate", json!({}));
            }
        });
        if live && !self.shortcut_keys {
            self.pointer_verification(ui);
        }
        ui.horizontal(|ui| {
            if shortcut(
                ui,
                t.keyboard,
                Icon::Keyboard,
                w,
                ready && idle,
                self.shortcut_keys,
            )
            .clicked()
            {
                toggle_keys = true;
            }
            if shortcut(ui, t.copy_frame, Icon::Capture, w, live, false)
                .on_hover_text(t.copy_frame_hint)
                .on_disabled_hover_text(t.mirror_first)
                .clicked()
            {
                self.copy_frame(ui.ctx());
            }
        });
        if compact
            && ui
                .add(
                    Button::new(t.pointer_controls)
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

    pub(super) fn pointer_verification(&mut self, ui: &mut Ui) {
        let t = self.labels();
        let frame = self
            .hub
            .video
            .latest()
            .ok()
            .filter(|f| !f.map(self.size).landscape());
        let ready = self.can_input() && self.task.is_none() && frame.is_some();
        let running = self.task == Some(Task::VerifyPointer);
        let label = if running {
            t.verifying
        } else {
            t.verify_repair
        };
        if ui
            .add_enabled(
                ready,
                Button::new(label).min_size(vec2(ui.available_width(), 32.)),
            )
            .on_hover_text(t.repair_hint)
            .on_disabled_hover_text(t.verify_requirements)
            .clicked()
        {
            // An inconclusive result must not start a second automatic calibration.
            self.auto_cal_attempt = frame.map(|f| (f.epoch, self.size));
            self.action("verify_pointer", json!({"recover":true}));
        }
        if running {
            note(ui, t.keep_pointer_still);
            return;
        }
        note(ui, t.moves_only);
        if let Some(check) = self.hub.control.pointer_check() {
            let c = colors(ui);
            let valid = check["verified"] == true;
            let text = match check["outcome"].as_str() {
                Some("verified") if valid => t.verified,
                Some("recovered") if valid => t.recovered,
                Some("no_frames") => t.no_frames,
                Some("not_seen") => t.not_seen,
                Some("drift") => t.drift,
                Some("uncalibrated") => t.uncalibrated_hint,
                Some("recovery_failed") => t.repair_failed,
                _ => t.incomplete,
            };
            let message = match check["error_pt"].as_f64() {
                Some(pt) => t.max_error(text, pt),
                None => text.to_owned(),
            };
            ui.colored_label(if valid { c.online } else { c.error }, message);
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
                self.toast(msg::FRAME_COPIED);
                return;
            }
        }
        self.toast(msg::FRAME_CHANGED);
    }

    fn pointer_controls(&mut self, ui: &mut Ui) {
        let t = self.labels();
        let c = colors(ui);
        let old = self.prefs.pointer;
        let settings = &mut self.prefs.pointer;
        ui.add_space(8.);
        ui.horizontal(|ui| {
            ui.label(t.scroll_speed);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{}%", settings.scroll_percent))
                        .font(digits(11.5))
                        .color(c.secondary),
                );
            });
        });
        let finished = speed(ui, &mut settings.scroll_percent, t);
        ui.add_space(5.);
        for (label, value, caption) in [
            (t.guides, &mut settings.guides, Some(t.guides_hint)),
            (t.reverse, &mut settings.reverse, None),
        ] {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width(174.);
                    ui.spacing_mut().item_spacing.y = 1.;
                    ui.label(label);
                    if let Some(hint) = caption {
                        note(ui, hint);
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if toggle(ui, label, *value, self.motion.enabled).clicked() {
                        *value = !*value;
                    }
                });
            });
        }
        ui.add_space(4.);
        let changed = *settings != old;
        if changed {
            self.input.clear_scroll();
        }
        if finished || (changed && !ui.input(|i| i.pointer.primary_down())) {
            self.save();
        }
    }
}

fn speed(ui: &mut Ui, value: &mut u16, t: &Labels) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 24.), Sense::click_and_drag());
    let c = colors(ui);
    let bar = rect.shrink2(vec2(7., 0.));
    if response.clicked() || response.dragged() {
        if let Some(pos) = response.interact_pointer_pos() {
            let t = ((pos.x - bar.left()) / bar.width()).clamp(0., 1.);
            *value = 50 + (t * 15.).round() as u16 * 10;
            response.request_focus();
        }
    }
    if response.has_focus() {
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
            *value = value.saturating_sub(10).max(50);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
            *value = value.saturating_add(10).min(200);
        }
    }
    if response.double_clicked() {
        *value = 100;
    }
    response.widget_info(|| WidgetInfo::slider(ui.is_enabled(), f64::from(*value), t.scroll_speed));
    let x = bar.left() + bar.width() * ((f32::from(*value) - 50.) / 150.).clamp(0., 1.);
    let mid = pos2(x, bar.center().y);
    let p = ui.painter();
    p.hline(bar.x_range(), mid.y, Stroke::new(2_f32, c.line));
    p.hline(bar.left()..=x, mid.y, Stroke::new(2_f32, c.text));
    let handle = Rect::from_center_size(mid, Vec2::splat(14.));
    p.rect(
        handle,
        4,
        c.control,
        Stroke::new(1.5_f32, c.text),
        StrokeKind::Inside,
    );
    if response.has_focus() || response.hovered() {
        p.rect_stroke(
            handle.expand(2.),
            5,
            Stroke::new(1.5_f32, c.line),
            StrokeKind::Outside,
        );
    }
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(t.speed_hint)
        .drag_stopped()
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
            .add_enabled_ui(enabled, |ui| {
                ui.spacing_mut().button_padding.x = 6.;
                action_button(ui, label, width, icon)
            })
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
