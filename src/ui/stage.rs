use super::*;

pub(super) fn preview_image(w: u32, h: u32, pixels: &[u8]) -> ColorImage {
    let dims = [w as usize, h as usize];
    let mut image = ColorImage::filled(dims, Color32::TRANSPARENT);
    if yuv::rgb_to_rgba(pixels, w * 3, image.as_raw_mut(), w * 4, w, h).is_err() {
        return ColorImage::from_rgb(dims, pixels);
    }
    image
}

pub(super) fn pause_button(ui: &mut Ui, paused: bool, c: Palette) -> Response {
    let (action, color) = if paused {
        ("恢复操控", c.panel)
    } else {
        ("暂停操控", c.text)
    };
    let id = Id::new("play-pause");
    let button = Button::new((
        Atom::custom(id, Vec2::splat(13.)),
        RichText::new(action).color(color),
    ))
    .min_size(vec2(118., ui.available_height().clamp(32., 40.)))
    .corner_radius(10)
    .fill(if paused { c.accent } else { c.panel })
    .stroke(Stroke::new(1_f32, c.line))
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
    button.response.on_hover_text(if paused {
        "恢复手机输入"
    } else {
        "Esc 暂停新的手机输入，仍可查看画面"
    })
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
        let c = colors(ui);
        let top = window::height(ui);
        let bottom = if area.height() < 540. { 40. } else { 48. };
        let body = Rect::from_min_max(area.min + vec2(0., top), area.max - vec2(0., bottom));
        let divider = Stroke::new(1_f32, c.line);
        let p = ui.painter_at(area);
        p.hline(area.x_range(), body.top(), divider);
        p.hline(area.x_range(), body.bottom(), divider);

        let motion = self.motion.sample(
            ui.ctx(),
            self.panel.is_some(),
            self.pin_visible && !self.compatibility,
            frame.as_ref().map(|f| f.epoch),
            self.stop.is_some(),
        );
        motion.repaint(ui.ctx());
        let view = self.inspector_view(ui, body, motion.panel);
        self.stage_rect = Some(view);
        if let Some(f) = &frame {
            self.live_stage(ui, view, f, waiting, motion.live);
        } else {
            self.cancel_pointer();
            if self.preview.take().is_some() {
                self.preview_window = Default::default();
            }
            self.empty_stage(ui, view, c, motion);
        }

        let bar = |name, rect| {
            UiBuilder::new()
                .id_salt(name)
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center))
        };
        let header = Rect::from_min_max(area.min, pos2(area.right(), body.top()));
        let (left, right) = window::insets(ui.ctx());
        let content = Rect::from_min_max(header.min + vec2(left, 0.), header.max - vec2(right, 0.));
        let actions = ui
            .scope_builder(bar("header", content), |ui| self.stage_header(ui, live))
            .inner;
        let writing = matches!(self.task, Some(Task::Flash | Task::Configure));
        if window::titlebar(ui, header, actions, writing || self.stopping) {
            self.toast(if self.stopping {
                "正在停止接收"
            } else {
                "正在写入控制板，请等待完成后再关闭"
            });
        }
        let footer = Rect::from_min_max(
            pos2(area.left() + 20., body.bottom()),
            area.max - vec2(16., 0.),
        );
        ui.scope_builder(bar("footer", footer), |ui| self.receiver_footer(ui, live));
    }

    fn live_stage(
        &mut self,
        ui: &mut Ui,
        view: Rect,
        f: &crate::video::Frame,
        waiting: bool,
        mut entrance: f32,
    ) {
        let dims = f.rgb.dimensions();
        let short = view.height() < 450.;
        let pad = if short { 8. } else { 18. };
        let height = if short { 34. } else { 40. };
        let bezel = if short { 4. } else { 7. };
        let mut space = view.shrink(pad);
        space.max.y -= height + pad;
        space = space.shrink(bezel);
        let original = vec2(dims.0 as f32, dims.1 as f32);
        let scale = (space.width() / original.x).min(space.height() / original.y);
        let target = Rect::from_center_size(space.center(), original * scale);
        let ppp = ui.ctx().pixels_per_point().max(1.0);
        // With at least 2.5 source pixels per physical pixel a bilinear sample misses
        // detail between taps. Prefilter once and upload 1/4 of the bytes.
        // Size against the settled viewport so the entrance animation cannot
        // trigger a second texture allocation. Pointer mapping always uses the original.
        let mut size = [dims.0 as usize, dims.1 as usize];
        let reduce = scale * ppp <= 0.4 && dims.0.is_multiple_of(2) && dims.1.is_multiple_of(2);
        if reduce {
            size = size.map(|n| n / 2);
        }
        let new_frame = self.seq != f.seq;
        if new_frame || self.preview.as_ref().is_none_or(|t| t.size() != size) {
            let img = if reduce {
                let mut img = ColorImage::filled(size, Color32::TRANSPARENT);
                super::reduce::half(f.rgb.as_raw(), img.as_raw_mut(), dims.0 as usize);
                img
            } else {
                preview_image(dims.0, dims.1, f.rgb.as_raw())
            };
            if let Some(t) = &mut self.preview {
                if t.size() == size {
                    t.set_partial([0, 0], img, TextureOptions::LINEAR);
                } else {
                    t.set(img, TextureOptions::LINEAR);
                }
            } else {
                self.preview = Some(ui.ctx().load_texture("mirror", img, TextureOptions::LINEAR));
            }
            if new_frame {
                self.seq = f.seq;
                self.preview_window.register(f);
            }
        }
        // The input surface must be stable before a press. A moving shell
        // should never keep a gesture from reaching the board.
        if entrance < 1.
            && ui.input(|i| {
                i.pointer
                    .latest_pos()
                    .is_some_and(|at| target.expand(16.).contains(at))
            })
        {
            self.motion.settle_preview();
            entrance = 1.;
        }
        let snap = |v: f32| (v * ppp).round() / ppp;
        let raw = Rect::from_center_size(
            target.center() + vec2(0., 12. * (1. - entrance)),
            target.size() * (0.98 + 0.02 * entrance),
        );
        let image = Rect::from_min_max(
            pos2(snap(raw.min.x), snap(raw.min.y)),
            pos2(snap(raw.max.x), snap(raw.max.y)),
        );
        let mut p = ui.painter_at(view);
        p.set_opacity(entrance);
        let shell = image.expand(bezel);
        // Round only the hardware bezel. Every source pixel, including
        // square corners from an older phone or a landscape stream, remains visible.
        let radius = (bezel * 3.35).round() as u8;
        for (offset, blur, shrink, alpha) in [([24, 30], 50, 18u8, 99), ([4, 6], 12, 4, 72)] {
            let shadow = Shadow {
                offset,
                blur,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(20, 20, 30, alpha),
            };
            let inset = shrink.min(radius - 1);
            p.add(shadow.as_shape(shell.shrink(f32::from(inset)), radius - inset));
        }
        p.rect(
            shell,
            radius,
            Color32::from_rgb(16, 17, 21),
            Stroke::new(1_f32, Color32::from_gray(59)),
            StrokeKind::Inside,
        );
        if let Some(tex) = &self.preview {
            p.image(
                tex.id(),
                image,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
        }
        let shade = self
            .motion
            .overlay(ui.ctx(), self.hub.control.paused() && !waiting);
        if shade > 0. {
            let mut p = p.clone();
            p.set_opacity(shade * entrance);
            p.rect_filled(image, 0, Color32::from_black_alpha(114));
            for x in [-3., 3.] {
                p.rect_filled(
                    Rect::from_center_size(image.center() + vec2(x, -12.), vec2(2., 12.)),
                    1,
                    Color32::WHITE,
                );
            }
            p.text(
                image.center() + vec2(0., 11.),
                Align2::CENTER_CENTER,
                "操控已暂停",
                FontId::proportional(13.),
                Color32::WHITE,
            );
        }
        if waiting || self.show_diagnostics || !self.can_input() {
            self.cancel_pointer();
        } else {
            self.gesture(ui, f, image);
        }
        let center = pos2(view.center().x, view.bottom() - pad - height * 0.5);
        let row_width = (view.width() - 24.).min(if waiting { 290. } else { 414. });
        let rect = Rect::from_center_size(center, vec2(row_width, height));
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("live", f.epoch, waiting))
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| self.live_controls(ui, f, waiting),
        );
    }

    fn live_controls(&mut self, ui: &mut Ui, f: &crate::video::Frame, waiting: bool) {
        let c = colors(ui);
        if waiting {
            if prominent(ui, "确认本次投屏", vec2(116., 32.))
                .on_hover_text("请先核对画面，确认后才允许 MCP 读取和操控")
                .clicked()
                && self.hub.video.confirm(f.epoch)
            {
                self.air = "正在投屏".into();
            }
            note(ui, "允许 MCP 截图和操控");
            return;
        }
        let paused = self.hub.control.paused();
        let idle = f.at.elapsed().as_secs() > 1;
        let color = match f.health {
            crate::video::NetworkHealth::Good => SIGNAL,
            crate::video::NetworkHealth::Fair => Color32::from_rgb(228, 155, 35),
            crate::video::NetworkHealth::Poor => c.error,
        };
        let rate = if idle {
            "画面静止".to_owned()
        } else if f.fps < 0.1 {
            "采样中".to_owned()
        } else {
            format!("{:.0} fps", f.fps)
        };
        let detail = if let Some(model) = &self.detected_model {
            model.clone()
        } else {
            format!("{} × {}", f.rgb.width(), f.rgb.height())
        };
        let (bounds, _) = ui.allocate_exact_size(vec2(12., 14.), Sense::hover());
        let radius = if self.motion.enabled && !idle && !paused && ui.input(|i| i.focused) {
            let t = ui.input(|i| i.time) as f32 * std::f32::consts::PI;
            7. - t.cos()
        } else {
            6.
        };
        let dot = if idle || paused { c.secondary } else { color };
        ui.painter()
            .circle_filled(bounds.center(), radius, dot.gamma_multiply(0.14));
        ui.painter().circle_filled(bounds.center(), 3., dot);
        let button = if self.device.is_some() || paused {
            118.
        } else {
            144.
        };
        let available = (ui.available_width() - button - 12.).max(45.);
        let decode = format!("解码 {:.1} ms", f.decode.as_secs_f64() * 1000.);
        // Retain the refresh state at every width. Avoid truncating a number or unit.
        let choices = [
            format!("{detail}  {decode}  {rate}"),
            format!("{decode}  {rate}"),
            rate,
        ];
        let layout = choices
            .into_iter()
            .map(|s| ui.painter().layout_no_wrap(s, digits(11.), c.secondary))
            .find(|g| g.size().x <= available);
        let (rect, response) = ui.allocate_exact_size(vec2(available, 32.), Sense::hover());
        if let Some(line) = layout {
            ui.painter().galley(
                rect.left_center() - vec2(0., line.size().y * 0.5),
                line,
                c.secondary,
            );
        }
        response
        .on_hover_text(format!(
            "{detail} · {} × {}，{}，{:.1} Mbps，解码 {:.1} ms\n上一秒最大帧间隔 {} ms，当前帧已到达 {} ms",
            f.rgb.width(),
            f.rgb.height(),
            f.health.label(),
            if idle { 0. } else { f.bitrate_mbps },
            f.decode.as_secs_f64() * 1000.,
            f.max_gap_ms,
            f.at.elapsed().as_millis()
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if self.device.is_some() || paused {
                if pause_button(ui, paused, c).clicked() {
                    self.pause(!paused);
                }
            } else if action_button(ui, "连接 ESP32 以操控", button, Icon::Board).clicked() {
                self.open_panel(Some(Page::Desk));
            }
        });
    }

    fn empty_stage(&mut self, ui: &mut Ui, view: Rect, c: Palette, progress: motion::Progress) {
        let p = ui.painter_at(view);
        let running = self.stop.is_some();
        let pairing = running && !self.compatibility && self.pin_visible;
        // Scale the illustration down first. Keep labels and click targets at native size.
        let short = view.height() < 450.;
        let scale = ((view.height() - 212.) / 378.).clamp(0.44, 1.);
        let center = view.center() - vec2(0., if short { 20. } else { 18. });
        let title_y = center.y + if short { 66. } else { 58. } * scale;
        let cx = center.x;
        self.artwork.pairing(
            &p,
            center - vec2(0., if short { 96. } else { 104. } * scale),
            scale,
            running,
            pairing,
            progress,
        );
        let title = if self.stopping {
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
        let title = spaced(
            &p,
            title,
            FontId::new(26., FontFamily::Name("title".into())),
            1.04,
            c.text,
        );
        p.galley(pos2(cx, title_y) - title.size() * 0.5, title, c.text);
        let action = pos2(cx, title_y + if short { 104. } else { 145. });
        if !running {
            if !self.stopping {
                p.text(
                    pos2(cx, title_y + 44.),
                    Align2::CENTER_CENTER,
                    "开启后，局域网中的 iPhone 可发现 LumaPort",
                    FontId::proportional(14.),
                    c.secondary,
                );
                if centered_action(ui, pos2(cx, title_y + 106.), "开启接收").clicked() {
                    self.start_air(ui.ctx());
                }
            }
            return;
        }

        let name = if self.compatibility {
            "LumaPort Link"
        } else {
            "LumaPort"
        };
        let mirror = format!("打开屏幕镜像，选择 {name}");
        let steps = ["让 iPhone 和这台电脑连接同一网络", &mirror];
        let lines =
            steps.map(|text| spaced(&p, text, FontId::proportional(14.), 0.42, c.secondary));
        let width = lines[0].size().x.max(lines[1].size().x);
        let left = cx - (width + 28.) * 0.5;
        for (i, line) in lines.into_iter().enumerate() {
            let y = title_y
                + if short {
                    34. + i as f32 * 24.
                } else {
                    45. + i as f32 * 32.
                };
            p.text(
                pos2(left, y),
                Align2::LEFT_CENTER,
                if i == 0 { "01" } else { "02" },
                digits(12.),
                c.secondary.lerp_to_gamma(c.canvas, 0.4),
            );
            p.galley(pos2(left + 28., y - line.size().y * 0.5), line, c.secondary);
        }
        if self.compatibility {
            p.text(
                action,
                Align2::CENTER_CENTER,
                "兼容模式免配对码，请仅在可信网络中使用",
                FontId::proportional(13.),
                c.secondary,
            );
        } else if pairing {
            // The receiver requires four digits. Showing the code does not change its lifetime.
            for (i, ch) in self.prefs.pin.chars().enumerate() {
                let digit = Rect::from_center_size(
                    action + vec2((i as f32 - 1.5) * 46., 6. * (1. - progress.digits[i])),
                    vec2(40., 48.),
                );
                let mut p = p.clone();
                p.set_opacity(progress.digits[i]);
                p.rect(
                    digit,
                    10,
                    c.panel,
                    Stroke::new(1_f32, c.line),
                    StrokeKind::Inside,
                );
                p.text(
                    digit.center(),
                    Align2::CENTER_CENTER,
                    ch,
                    digits(22.),
                    c.text,
                );
            }
            let hide = Rect::from_center_size(action + vec2(126., 0.), vec2(68., 36.));
            if ui
                .place(hide, Button::new("隐藏").frame_when_inactive(false))
                .on_hover_text("隐藏配对码")
                .clicked()
            {
                self.pin_visible = false;
            }
        } else if centered_action(ui, action, "显示配对码")
            .on_hover_text("仅在手机提示输入配对码时使用")
            .clicked()
        {
            self.pin_visible = true;
        }
    }
}

fn centered_action(ui: &mut Ui, center: Pos2, label: &str) -> Response {
    let rect = Rect::from_center_size(center, vec2(140., 48.));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| prominent(ui, label, rect.size()),
    )
    .inner
}
