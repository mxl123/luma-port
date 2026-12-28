//! The header and receiver controls stay fixed while the inspector opens and closes.
use super::*;

impl Desktop {
    pub(super) fn stage_header(&mut self, ui: &mut Ui, live: bool) -> f32 {
        let c = colors(ui);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(22.), Sense::hover());
        self.artwork.brand(ui.painter(), rect);
        ui.label(
            RichText::new("LumaPort")
                .font(heading(14.))
                .extra_letter_spacing(0.28),
        );
        let paused = self.hub.control.paused();
        if let Some(task) = self.visible_task().filter(|task| {
            (self.panel.is_none() || ui.ctx().content_rect().height() < 520.)
                && ui.available_width() >= 540.
                && !matches!(task, Task::Gesture | Task::Scroll | Task::Key)
        }) {
            ui.add(Spinner::new().size(14.).color(c.accent));
            ui.colored_label(c.secondary, task.label());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if toolbar_button(ui, "设置", 72., Icon::Settings)
                .on_hover_text("投屏、设备维护和 MCP")
                .clicked()
            {
                self.toggle_panel(Page::Settings);
            }
            let label = if self.device.is_some() {
                "ESP32 已连接"
            } else if self.prefs.reconnect.is_some() {
                "ESP32 重连中"
            } else {
                "连接 ESP32"
            };
            if toolbar_button(ui, label, 124., Icon::Board).clicked() {
                self.toggle_panel(Page::Desk);
            }
            if (!live || !self.hub.video.input_allowed())
                && (self.device.is_some() || paused)
                && super::stage::pause_button(ui, paused, c).clicked()
            {
                self.pause(!paused);
            }
            ui.available_rect_before_wrap().right()
        })
        .inner
    }

    fn toggle_panel(&mut self, page: Page) {
        self.open_panel((self.panel != Some(page)).then_some(page));
    }

    pub(super) fn inspector_view(&mut self, ui: &mut Ui, body: Rect, progress: f32) -> Rect {
        let expanded = self.panel.is_some();
        let width = if expanded {
            (body.width() * 0.292).clamp(280., 338.)
        } else if self.device.is_some() {
            52.
        } else {
            return body;
        };
        let left = body.right() - width;
        let bounds = Rect::from_min_max(pos2(left, body.top()), body.max);
        let p = ui.painter_at(bounds);
        let c = colors(ui);
        p.rect_filled(bounds, 0, c.panel);
        p.vline(left + 0.5, bounds.y_range(), Stroke::new(1_f32, c.line));
        if let Some(current) = self.panel {
            let content = bounds
                .shrink2(vec2(16., 16.))
                .translate(vec2(16. * (1. - progress), 0.));
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt("inspector")
                    .max_rect(content)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_clip_rect(bounds.intersect(ui.clip_rect()));
                    if progress < 0.1 {
                        ui.disable();
                    }
                    ui.set_opacity(progress);
                    self.inspector(ui, current);
                },
            );
        } else {
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt("rail")
                    .max_rect(bounds.shrink2(vec2(10., 14.)))
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    if icon_button(ui, Icon::Panel, "展开侧栏").clicked() {
                        self.open_panel(Some(Page::Desk));
                    }
                    ui.separator();
                    for (page, icon, label) in [
                        (Page::Desk, Icon::Pointer, "操控"),
                        (Page::Settings, Icon::Settings, "设置"),
                        (Page::Mcp, Icon::Terminal, "MCP"),
                    ] {
                        if icon_button(ui, icon, label).clicked() {
                            self.open_panel(Some(page));
                        }
                    }
                },
            );
        }
        Rect::from_min_max(body.min, pos2(left, body.bottom()))
    }

    pub(super) fn receiver_footer(&mut self, ui: &mut Ui, live: bool) {
        let c = colors(ui);
        if self.stop.is_none() && !self.stopping {
            return;
        }
        let mut change = false;
        ui.add_enabled_ui(!live && !self.stopping, |ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            for (icon, label, enabled, hint) in [
                (
                    Icon::Shield,
                    "配对码保护",
                    !self.compatibility,
                    "与兼容投屏互斥。开启后使用配对码接收",
                ),
                (
                    Icon::Mirror,
                    "兼容投屏",
                    self.compatibility,
                    "开启后免配对码，需本机确认。仅限可信网络",
                ),
            ] {
                symbol(ui, icon, c.secondary);
                ui.label(
                    RichText::new(label)
                        .size(12.)
                        .extra_letter_spacing(0.36)
                        .color(c.secondary),
                );
                change |= toggle(ui, label, enabled, self.motion.enabled)
                    .on_hover_text(hint)
                    .clicked();
                ui.add_space(12.);
            }
        })
        .response
        .on_disabled_hover_text("停止当前镜像后可切换接收方式");
        if change {
            self.stop_air(true);
            return;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if self.stop.is_some()
                && toolbar_button(ui, "停止接收", 96., Icon::Stop)
                    .on_hover_text("断开投屏并停止在局域网中广播。关闭窗口后仍保留当前投屏。")
                    .clicked()
            {
                self.stop_air(false);
            }
            if live && ui.available_width() > 165. {
                ui.label(
                    RichText::new("关闭窗口后继续投屏")
                        .size(12.)
                        .color(c.secondary),
                )
                .on_hover_text("重新打开可继续查看。要断开投屏，请点「停止接收」。");
            }
        });
    }
}

pub(super) fn toggle(ui: &mut Ui, label: &str, on: bool, animate: bool) -> Response {
    let (target, response) = ui.allocate_exact_size(vec2(34., 32.), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), on, label));
    let c = colors(ui);
    let p = ui.painter();
    let t = if animate {
        ui.ctx()
            .animate_bool_with_time(response.id.with(label), on, 0.2)
    } else {
        f32::from(on)
    };
    let track = Rect::from_center_size(target.center(), vec2(28., 16.));
    let base = c.secondary.lerp_to_gamma(c.canvas, 0.69);
    p.rect_filled(track, 9, base.lerp_to_gamma(c.text, t));
    if response.has_focus() {
        p.rect_stroke(
            track.expand(3.),
            12,
            Stroke::new(1.5_f32, c.text),
            StrokeKind::Outside,
        );
    }
    let x = track.left() + 8. + 12. * t;
    let knob = pos2(x, track.center().y);
    let radius = if response.is_pointer_button_down_on() {
        5.5
    } else {
        6.5
    };
    p.circle_filled(knob + vec2(0., 1.), radius, Color32::from_black_alpha(30));
    p.circle_filled(knob, radius, c.control);
    response.on_hover_cursor(CursorIcon::PointingHand)
}
