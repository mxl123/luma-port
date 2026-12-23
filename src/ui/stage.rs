use super::*;
use crate::video::Frame as VideoFrame;

fn mirroring_symbol(p: &Painter, center: Pos2, c: Palette) {
    let screen = vec2(60., 42.);
    let offset = vec2(10., 8.);
    let back = Rect::from_center_size(center - offset, screen);
    let front = Rect::from_center_size(center + offset, screen);
    p.rect_stroke(
        back,
        9,
        Stroke::new(4_f32, c.accent.gamma_multiply(0.48)),
        StrokeKind::Inside,
    );
    p.rect_filled(front.expand(4.), 13, c.canvas);
    p.rect_stroke(front, 9, Stroke::new(4_f32, c.accent), StrokeKind::Inside);
}

fn tool(ui: &mut Ui, label: &str, color: Color32) -> Response {
    ui.add(Button::new(RichText::new(label).color(color)).frame_when_inactive(false))
}

fn pause_button(ui: &mut Ui, paused: bool, c: Palette) -> Response {
    let (action, color) = if paused {
        ("恢复操控", c.accent)
    } else {
        ("暂停操控", c.text)
    };
    let id = Id::new("play-pause");
    let button = Button::new((
        Atom::custom(id, Vec2::splat(13.)),
        RichText::new(action).color(color),
    ))
    .frame_when_inactive(false)
    .atom_ui(ui);
    if let Some(icon) = button.rect(id) {
        let center = icon.center();
        if paused {
            ui.painter().add(Shape::convex_polygon(
                vec![
                    center + vec2(-4., -6.),
                    center + vec2(6., 0.),
                    center + vec2(-4., 6.),
                ],
                color,
                Stroke::NONE,
            ));
        } else {
            for x in [-3., 3.] {
                ui.painter().rect_filled(
                    Rect::from_center_size(center + vec2(x, 0.), vec2(3.5, 12.)),
                    1,
                    color,
                );
            }
        }
    }
    button
        .response
        .on_hover_text("Esc 暂停新的手机输入，仍可查看画面")
}

impl Desktop {
    pub(super) fn stage(&mut self, ui: &mut Ui) {
        let area = ui.max_rect();
        self.stage_rect = Some(area);
        let (frame, waiting) = self.hub.video.preview();
        let pending = frame.as_ref().filter(|_| waiting).map(|f| f.epoch);
        let live = frame.is_some();
        let paused = self.hub.control.paused();
        let c = if live { DARK } else { colors(ui) };
        let view = area.shrink2(vec2(0., 56.));
        let p = ui.painter_at(area);

        if let Some(f) = &frame {
            p.rect_filled(area, 0, Color32::BLACK);
            let dims = f.rgb.dimensions();
            if self.seq != f.seq {
                let img = ColorImage::from_rgb([dims.0 as usize, dims.1 as usize], f.rgb.as_raw());
                if let Some(t) = &mut self.preview {
                    t.set(img, TextureOptions::LINEAR);
                } else {
                    self.preview =
                        Some(ui.ctx().load_texture("mirror", img, TextureOptions::LINEAR));
                }
                self.seq = f.seq;
            }
            let original = vec2(dims.0 as f32, dims.1 as f32);
            let scale = (view.width() / original.x).min(view.height() / original.y);
            let raw_image = Rect::from_center_size(view.center(), original * scale);
            let ppp = ui.ctx().pixels_per_point().max(1.0);
            let snap = |v: f32| (v * ppp).round() / ppp;
            let image = Rect::from_min_max(
                pos2(snap(raw_image.min.x), snap(raw_image.min.y)),
                pos2(snap(raw_image.max.x), snap(raw_image.max.y)),
            );
            if let Some(tex) = &self.preview {
                p.image(
                    tex.id(),
                    image,
                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                    Color32::WHITE,
                );
            }
            if waiting || paused || self.device.is_none() || self.task.is_some() {
                self.pointer_down = None;
            } else {
                self.gesture(ui, f, image);
            }
        } else {
            self.pointer_down = None;
            self.preview = None;
            self.empty_stage(ui, view, c);
        }

        if live {
            // A black video surround needs light toolbar controls in both appearances.
            ui.set_style(ui.ctx().style_of(Theme::Dark));
        }
        let controls = area.shrink2(vec2(14., INSET as f32));
        let top = Rect::from_min_size(controls.min, vec2(controls.width(), ROW_HEIGHT));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(top)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                if pause_button(ui, paused, c).clicked() {
                    self.hub.control.set_paused(!paused);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let help = if self.focus {
                        "显示面板"
                    } else {
                        "隐藏面板"
                    };
                    let response = ui.add(
                        Button::new("")
                            .min_size(vec2(34., 30.))
                            .frame_when_inactive(false),
                    );
                    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, help));
                    let icon = Rect::from_center_size(response.rect.center(), vec2(19., 15.));
                    let stroke = Stroke::new(1.5_f32, c.text);
                    p.rect_stroke(icon, 3, stroke, StrokeKind::Middle);
                    p.vline(icon.right() - 6., icon.y_range(), stroke);
                    if response.on_hover_text(help).clicked() {
                        self.focus = !self.focus;
                    }
                });
            },
        );
        let bottom = top.translate(vec2(0., controls.height() - top.height()));
        ui.scope_builder(
            UiBuilder::new()
                // A click begun on an old session must never approve a new one.
                .id_salt(("receiver", pending))
                .max_rect(bottom)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                if let Some(epoch) = pending {
                    let confirm =
                        Button::new(RichText::new("确认本次投屏").color(Color32::WHITE)).fill(BLUE);
                    if ui
                        .add(confirm)
                        .on_hover_text("核对手机画面后，允许 MCP 读取并操控本次投屏")
                        .clicked()
                        && self.hub.video.confirm(epoch)
                    {
                        self.air = "正在投屏".into();
                    }
                    ui.colored_label(c.secondary, "允许 MCP 截图和操控");
                } else if let Some(f) = frame {
                    let fps = if f.at.elapsed().as_secs() > 1 {
                        0.
                    } else {
                        f.fps
                    };
                    let net_color = match f.health {
                        crate::video::NetworkHealth::Good => c.online,
                        crate::video::NetworkHealth::Fair => Color32::from_rgb(245, 176, 45),
                        crate::video::NetworkHealth::Poor => c.error,
                    };
                    ui.add_space(8.);
                    dot(ui, net_color);
                    let detail = format!(
                        "{} × {}   ·   {:.0} fps   ·   {}",
                        f.rgb.width(),
                        f.rgb.height(),
                        fps,
                        f.health.label()
                    );
                    let tip = if self.device.is_some() {
                        format!(
                            "在画面中单击、长按或拖动 · 码率 {:.1} Mbps · 画质{}（{}）",
                            f.bitrate_mbps,
                            self.display.mode().label(),
                            self.display.tier().label()
                        )
                    } else {
                        format!(
                            "连接控制板后即可操作 · 码率 {:.1} Mbps · 画质{}（{}）",
                            f.bitrate_mbps,
                            self.display.mode().label(),
                            self.display.tier().label()
                        )
                    };
                    ui.colored_label(c.secondary, detail).on_hover_text(tip);
                } else if self.stop.is_some() && !self.compatibility {
                    let label = if self.pin_visible {
                        format!("配对码   {}    隐藏", self.prefs.pin)
                    } else {
                        "显示配对码".to_owned()
                    };
                    if tool(ui, &label, c.accent)
                        .on_hover_text("在 iPhone 提示时输入，仅在可信局域网内使用")
                        .clicked()
                    {
                        self.pin_visible = !self.pin_visible;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.receiver_controls(ui, live, c);
                });
            },
        );
    }

    fn empty_stage(&mut self, ui: &mut Ui, view: Rect, c: Palette) {
        let p = ui.painter_at(view);
        let center = view.center();
        let running = self.stop.is_some();
        let closing = self.air == "关闭中";
        let title = if running {
            if self.compatibility {
                "LumaPort Link"
            } else {
                "LumaPort"
            }
        } else if closing {
            "正在停止接收"
        } else {
            "已停止接收"
        };
        mirroring_symbol(&p, center - vec2(0., 54.), c);
        p.text(
            center + vec2(0., 14.),
            Align2::CENTER_CENTER,
            title,
            heading(26.),
            c.text,
        );
        if running {
            let hint = match self.air.as_str() {
                "等待投屏" => "在 iPhone 的「屏幕镜像」中选择此设备",
                status => status,
            };
            p.text(
                center + vec2(0., 49.),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(14.),
                c.secondary,
            );
            if self.compatibility {
                p.text(
                    center + vec2(0., 74.),
                    Align2::CENTER_CENTER,
                    "免配对码，仅限可信局域网，每次投屏需确认",
                    FontId::proportional(13.),
                    c.secondary,
                );
            } else if self.pin_visible {
                let spaced: String = self
                    .prefs
                    .pin
                    .chars()
                    .map(|ch| ch.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                p.text(
                    center + vec2(0., 88.),
                    Align2::CENTER_CENTER,
                    spaced,
                    heading(30.),
                    c.accent,
                );
            }
        } else if !closing {
            let rect = Rect::from_center_size(center + vec2(0., 65.), vec2(108., 34.));
            if ui
                .place(
                    rect,
                    Button::new(RichText::new("开启接收").color(Color32::WHITE)).fill(BLUE),
                )
                .clicked()
            {
                self.start_air(ui.ctx());
            }
        }
    }

    fn receiver_controls(&mut self, ui: &mut Ui, live: bool, c: Palette) {
        if self.stop.is_none() {
            return;
        }
        let stop = tool(ui, "停止接收", c.text).clicked();
        let switch = if live {
            false
        } else {
            let (line, _) = ui.allocate_exact_size(vec2(1., 14.), Sense::hover());
            ui.painter()
                .vline(line.center().x, line.y_range(), Stroke::new(1_f32, c.line));
            let (action, help) = if self.compatibility {
                ("切回配对码", "恢复配对码验证")
            } else {
                (
                    "兼容投屏",
                    "局域网设备可免配对码投屏。每次需确认后才允许 MCP 截图和操控。",
                )
            };
            tool(ui, action, c.text).on_hover_text(help).clicked()
        };
        if stop || switch {
            self.pin_visible = false;
            if switch {
                self.compatibility = !self.compatibility;
                self.restart_air = true;
                self.error = None;
            }
            self.air = "关闭中".into();
            if let Some(stop) = self.stop.take() {
                let _ = stop.send(());
            }
        }
    }

    fn gesture(&mut self, ui: &mut Ui, frame: &VideoFrame, rect: Rect) {
        let input = ui
            .interact(rect, ui.id().with("pointer"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::Crosshair);
        let (pos, pressed, released) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
            )
        });
        if pressed && input.hovered() {
            self.pointer_down = pos.map(|p| (p, Instant::now(), frame.epoch));
        }
        if !released {
            return;
        }
        let (Some(pos), Some((start, at, epoch))) = (pos, self.pointer_down.take()) else {
            return;
        };
        if epoch != frame.epoch || !rect.contains(pos) {
            return;
        }
        let map = frame.map(self.hub.size());
        if map.landscape() {
            self.toast("请切换到竖屏再操作");
            return;
        }
        let project = |p: Pos2| {
            let uv = (p - rect.min) / rect.size();
            map.px_to_pt(
                uv.x as f64 * frame.rgb.width() as f64,
                uv.y as f64 * frame.rgb.height() as f64,
            )
        };
        let (x, y) = project(start);
        let (x2, y2) = project(pos);
        if [(x, y), (x2, y2)]
            .iter()
            .any(|&(x, y)| x < 0. || y < 0. || x >= map.screen_w_pt || y >= map.screen_h_pt)
        {
            return;
        }
        let ms = at.elapsed().as_millis() as u64;
        if start.distance(pos) > 6. {
            self.action(
                "swipe",
                json!({"x1":x,"y1":y,"x2":x2,"y2":y2,"duration_ms":ms.clamp(100,1800)}),
            );
        } else if ms >= 500 {
            self.action("long_press", json!({"x":x,"y":y,"ms":ms.min(2000)}));
        } else {
            self.action("tap", json!({"x":x,"y":y}));
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn snapshot(&mut self, ctx: &Context) {
        let Ok(dir) = std::env::var("LUMAPORT_LAYOUT_TEST") else {
            return;
        };
        if self.hub.video.latest().is_ok() {
            return;
        }
        self.debug_frame += 1;
        if self.debug_frame == 6 {
            self.page = Page::Board;
        }
        if self.debug_frame == 10 {
            self.page = Page::Mcp;
        }
        if [4, 8, 12].contains(&self.debug_frame) {
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
        }
        ctx.input(|i| {
            for event in &i.events {
                if let Event::Screenshot { image, .. } = event {
                    let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
                    let path =
                        std::path::Path::new(&dir).join(format!("layout-{}.png", self.debug_frame));
                    image::save_buffer(
                        path,
                        &bytes,
                        image.width() as u32,
                        image.height() as u32,
                        image::ColorType::Rgba8,
                    )
                    .unwrap();
                }
            }
        });
        if self.debug_frame > 14 {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(90));
    }
}
