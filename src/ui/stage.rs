use super::*;

pub(super) fn preview_image(w: u32, h: u32, pixels: &[u8]) -> ColorImage {
    let dims = [w as usize, h as usize];
    let mut image = ColorImage::filled(dims, Color32::TRANSPARENT);
    if yuv::rgb_to_rgba(pixels, w * 3, image.as_raw_mut(), w * 4, w, h).is_err() {
        return ColorImage::from_rgb(dims, pixels);
    }
    image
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
    pub(super) fn can_input(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(|d| matches!(d["route"].as_str(), Some("ble" | "usb")))
            && !self.hub.control.paused()
            && self.hub.video.input_allowed()
    }

    pub(super) fn pause(&mut self, paused: bool) {
        self.cancel_pointer();
        self.hub.control.set_paused(paused);
    }

    pub(super) fn stage(&mut self, ui: &mut Ui) {
        let area = ui.max_rect();
        self.stage_rect = Some(area);
        let (frame, waiting) = self.hub.video.preview();
        let live = frame.is_some();
        #[cfg(target_os = "macos")]
        if !cfg!(test) {
            let recent = !waiting
                && frame
                    .as_ref()
                    .is_some_and(|f| f.at.elapsed() < Duration::from_secs(3));
            #[cfg(debug_assertions)]
            let recent = recent
                && !(self.replay.is_some()
                    && std::env::var_os("LUMAPORT_TEST_NO_ACTIVITY").is_some());
            if recent {
                self.mirror_activity
                    .get_or_insert_with(super::mac_activity::MirrorActivity::begin);
            } else {
                self.mirror_activity = None;
            }
        }
        let paused = self.hub.control.paused();
        if live {
            ui.set_style(ui.ctx().style_of(Theme::Dark));
        }
        let c = colors(ui);
        let compact = live && self.focus;
        let header = if compact {
            38.
        } else if live {
            48.
        } else {
            66.
        };
        let footer = if compact {
            34.
        } else if live {
            42.
        } else {
            56.
        };
        let view = Rect::from_min_max(area.min + vec2(0., header), area.max - vec2(0., footer));
        let p = ui.painter_at(area);
        if let Some(f) = &frame {
            p.rect_filled(area, 0, Color32::from_rgb(9, 15, 20));
            let dims = f.rgb.dimensions();
            if self.seq != f.seq {
                let img = preview_image(dims.0, dims.1, f.rgb.as_raw());
                if let Some(t) = &mut self.preview {
                    if t.size() == img.size {
                        t.set_partial([0, 0], img, TextureOptions::LINEAR);
                    } else {
                        t.set(img, TextureOptions::LINEAR);
                    }
                } else {
                    self.preview =
                        Some(ui.ctx().load_texture("mirror", img, TextureOptions::LINEAR));
                }
                self.seq = f.seq;
                self.preview_window.register(f);
            }
            let original = vec2(dims.0 as f32, dims.1 as f32);
            let scale = (view.width() / original.x).min(view.height() / original.y);
            let raw = Rect::from_center_size(view.center(), original * scale);
            let ppp = ui.ctx().pixels_per_point().max(1.0);
            let snap = |v: f32| (v * ppp).round() / ppp;
            let image = Rect::from_min_max(
                pos2(snap(raw.min.x), snap(raw.min.y)),
                pos2(snap(raw.max.x), snap(raw.max.y)),
            );
            if let Some(tex) = &self.preview {
                p.image(
                    tex.id(),
                    image,
                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                    Color32::WHITE,
                );
            }
            if waiting || self.show_diagnostics || !self.can_input() {
                self.cancel_pointer();
            } else {
                self.gesture(ui, f, image);
            }
        } else {
            self.cancel_pointer();
            if self.preview.take().is_some() {
                self.preview_window = Default::default();
            }
            self.empty_stage(ui, view, c);
        }

        let gutters = if compact { 12. } else { 19. };
        let top = Rect::from_min_size(
            area.min + vec2(gutters, 0.),
            vec2(area.width() - 2. * gutters, header),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(top)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.), Sense::hover());
                illustration::brand(&p, rect.center());
                ui.label(RichText::new("LumaPort").font(heading(17.)));
                let badge = if paused {
                    "已暂停"
                } else if live && waiting {
                    "待确认"
                } else if live && !self.can_input() {
                    "仅预览"
                } else if live {
                    "可操控"
                } else if self.air == "等待投屏" {
                    "接收已开启"
                } else {
                    &self.air
                };
                let space = ui.available_width();
                if space > 315. || paused {
                    ui.add_space(4.);
                    dot(
                        ui,
                        if paused || live && waiting {
                            Color32::from_rgb(234, 156, 46)
                        } else if live || self.stop.is_some() {
                            c.online
                        } else {
                            c.secondary
                        },
                    );
                    ui.colored_label(c.secondary, badge);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let help = if self.focus {
                        "显示侧栏"
                    } else {
                        "隐藏侧栏，放大画面"
                    };
                    if icon_button(ui, Icon::Panel, help).clicked() {
                        self.focus = !self.focus;
                    }
                    if pause_button(ui, paused, c).clicked() {
                        self.pause(!paused);
                    }
                    if live
                        && self.can_input()
                        && self.task.is_none_or(|label| label == Task::Gesture)
                    {
                        ui.add_enabled_ui(self.task.is_none(), |ui| {
                            if icon_button(ui, Icon::Home, "回到 iPhone 主屏幕").clicked() {
                                self.action("home_screen", json!({}));
                            }
                        });
                    }
                });
            },
        );
        let bottom =
            Rect::from_min_size(pos2(top.left(), view.bottom()), vec2(top.width(), footer));
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("receiver", frame.as_ref().map(|f| f.epoch)))
                .max_rect(bottom)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| self.stage_footer(ui, frame.as_deref(), waiting, c),
        );
    }

    fn stage_footer(
        &mut self,
        ui: &mut Ui,
        frame: Option<&crate::video::Frame>,
        waiting: bool,
        c: Palette,
    ) {
        let live = frame.is_some();
        if let Some(f) = frame.filter(|_| waiting) {
            let confirm =
                Button::new(RichText::new("确认本次投屏").color(Color32::WHITE)).fill(TEAL);
            if ui
                .add(confirm)
                .on_hover_text("请先核对画面，确认后才允许 MCP 读取和操控")
                .clicked()
                && self.hub.video.confirm(f.epoch)
            {
                self.air = "正在投屏".into();
            }
            ui.colored_label(c.secondary, "允许 MCP 截图和操控");
        } else if let Some(f) = frame {
            let idle = f.at.elapsed().as_secs() > 1;
            let color = match f.health {
                crate::video::NetworkHealth::Good => c.online,
                crate::video::NetworkHealth::Fair => Color32::from_rgb(245, 176, 45),
                crate::video::NetworkHealth::Poor => c.error,
            };
            dot(ui, if idle { c.secondary } else { color });
            let rate = if idle {
                "画面静止".to_owned()
            } else if f.fps < 0.1 {
                "采样中".to_owned()
            } else {
                format!("{:.0} fps", f.fps)
            };
            let stats = if ui.available_width() > 540. {
                format!(
                    "{} × {}    ·    {}    ·    解码 {:.1} ms",
                    f.rgb.width(),
                    f.rgb.height(),
                    rate,
                    f.decode.as_secs_f64() * 1000.
                )
            } else {
                format!("{} × {}   ·   {}", f.rgb.width(), f.rgb.height(), rate)
            };
            ui.colored_label(c.secondary,stats).on_hover_text(format!(
                    "{}，{:.1} Mbps\n上一秒最大帧间隔 {} ms，当前帧已到达 {} ms\n解码耗时仅包括本机处理。静止画面可能暂停送帧。",
                    f.health.label(),if idle {0.} else {f.bitrate_mbps}, f.max_gap_ms,f.at.elapsed().as_millis()));
        } else if self.stop.is_some() {
            if !self.compatibility {
                symbol(ui, Icon::Shield, c.accent);
                ui.colored_label(c.secondary, "配对码保护");
            } else {
                ui.colored_label(c.secondary, "需本机确认");
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            self.receiver_controls(ui, live, c)
        });
    }

    fn empty_stage(&mut self, ui: &mut Ui, view: Rect, c: Palette) {
        let p = ui.painter_at(view);
        let center = view.center() - vec2(0., 10.);
        let running = self.stop.is_some();
        let closing = self.stopping;
        let pairing = running && !self.compatibility && self.pin_visible;
        illustration::pairing(ui, center - vec2(0., 84.), running);
        let title = if closing {
            "正在停止接收"
        } else if !running {
            "接收已关闭"
        } else if pairing {
            "在 iPhone 上输入配对码"
        } else if self.air == "正在连接" || self.air == "等待画面" {
            "正在连接 iPhone"
        } else {
            "连接你的 iPhone"
        };
        p.text(
            center + vec2(0., 18.),
            Align2::CENTER_CENTER,
            title,
            heading(25.),
            c.text,
        );
        let label = |offset: f32, text: &str| {
            p.text(
                center + vec2(0., offset),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(14.),
                c.secondary,
            );
        };
        if running {
            if pairing {
                for (i, ch) in self.prefs.pin.chars().enumerate() {
                    let rect = Rect::from_center_size(
                        center + vec2((i as f32 - 1.5) * 50., 77.),
                        vec2(42., 50.),
                    );
                    p.rect(
                        rect,
                        8,
                        c.panel,
                        Stroke::new(1_f32, c.line),
                        StrokeKind::Inside,
                    );
                    p.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        ch,
                        heading(27.),
                        c.accent,
                    );
                }
            } else {
                label(58., "让 iPhone 和电脑接入同一网络");
                let name = if self.compatibility {
                    "LumaPort Link"
                } else {
                    "LumaPort"
                };
                label(82., &format!("在控制中心打开「屏幕镜像」，选择 {name}"));
            }
            if self.compatibility {
                label(132., "兼容模式免配对码，请仅在可信网络中使用");
            } else {
                let rect = Rect::from_center_size(center + vec2(0., 139.), vec2(142., 36.));
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::centered_and_justified(Direction::LeftToRight)),
                    |ui| {
                        let text = if pairing {
                            "隐藏配对码"
                        } else {
                            "显示配对码"
                        };
                        let id = Id::new("pair-code");
                        let btn = Button::new((
                            Atom::custom(id, vec2(17., 17.)),
                            RichText::new(text).color(c.accent).font(heading(14.)),
                        ))
                        .fill(c.panel)
                        .stroke(Stroke::new(1_f32, c.line))
                        .corner_radius(8)
                        .min_size(rect.size())
                        .atom_ui(ui);
                        if let Some(icon) = btn.rect(id) {
                            Icon::Key.paint(ui.painter(), icon.center(), 17., c.accent);
                        }
                        if btn
                            .response
                            .on_hover_text("仅在手机提示输入配对码时使用")
                            .clicked()
                        {
                            self.pin_visible = !pairing;
                        }
                    },
                );
            }
        } else if !closing {
            label(60., "开启后，局域网中的 iPhone 可发现 LumaPort");
            let rect = Rect::from_center_size(center + vec2(0., 113.), vec2(124., 36.));
            if ui
                .place(
                    rect,
                    Button::new(RichText::new("开启接收").color(Color32::WHITE))
                        .fill(TEAL)
                        .min_size(rect.size()),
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
        let stop = tool(ui, "停止接收", c.text)
            .on_hover_text("断开投屏并停止在局域网中广播")
            .clicked();
        let switch = if live {
            false
        } else {
            let (r, _) = ui.allocate_exact_size(vec2(1., 14.), Sense::hover());
            ui.painter()
                .vline(r.center().x, r.y_range(), Stroke::new(1_f32, c.line));
            let (action, help) = if self.compatibility {
                ("切回配对码", "恢复配对码验证")
            } else {
                (
                    "兼容投屏",
                    "适用于手机未弹出配对提示的情况。仅限可信网络，免配对码，需逐次确认。",
                )
            };
            tool(ui, action, c.text).on_hover_text(help).clicked()
        };
        if stop || switch {
            self.stop_air(switch);
        }
    }
}
