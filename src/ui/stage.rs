use super::*;
use crate::video::Frame as VideoFrame;

const NIGHT: Color32 = Color32::from_rgb(13, 32, 48);
const FADE: Color32 = Color32::from_rgb(164, 189, 204);
const CHROME: Color32 = Color32::from_rgb(29, 55, 73);
const LINE: Color32 = Color32::from_rgb(44, 70, 88);

fn label(p: &Painter, at: Pos2, align: Align2, text: impl ToString, size: f32, col: Color32) {
    p.text(at, align, text, FontId::proportional(size), col);
}

fn art(p: &Painter, c: Pos2) {
    for i in (1..=10).rev() {
        let t = i as u8;
        p.circle_filled(
            c,
            12. * i as f32,
            Color32::from_rgb(13, 32 + (10 - t) * 4, 48 + (10 - t) * 3),
        );
    }
    for r in [75., 105.] {
        p.circle_stroke(c, r, Stroke::new(1_f32, Color32::from_rgb(30, 69, 84)));
    }
    for (x, y, col) in [
        (-83., -33., MINT),
        (64., -68., AMBER),
        (85., 36., MINT),
        (-55., 65., FADE),
    ] {
        let pt = c + vec2(x, y);
        p.line_segment(
            [pt - vec2(3., 0.), pt + vec2(3., 0.)],
            Stroke::new(1.4_f32, col),
        );
        p.line_segment(
            [pt - vec2(0., 3.), pt + vec2(0., 3.)],
            Stroke::new(1.4_f32, col),
        );
    }
    let monitor = Rect::from_center_size(c + vec2(10., -9.), vec2(100., 71.));
    p.rect(
        monitor,
        10,
        NIGHT,
        Stroke::new(3_f32, MINT),
        StrokeKind::Inside,
    );
    p.rect_filled(monitor.shrink(7.), 6, CHROME);
    p.line_segment(
        [c + vec2(9., 26.), c + vec2(9., 36.)],
        Stroke::new(3_f32, MINT),
    );
    p.line_segment(
        [c + vec2(-9., 36.), c + vec2(27., 36.)],
        Stroke::new(3_f32, MINT),
    );
    let phone = Rect::from_center_size(c + vec2(-35., 11.), vec2(46., 83.));
    p.rect_filled(phone.expand(5.), 14, NIGHT);
    p.rect(
        phone,
        10,
        NIGHT,
        Stroke::new(3_f32, WHITE),
        StrokeKind::Inside,
    );
    p.rect_filled(
        Rect::from_center_size(c + vec2(-35., -22.), vec2(14., 4.)),
        2,
        WHITE,
    );
    p.rect_filled(
        Rect::from_center_size(c + vec2(-35., 44.), vec2(16., 2.)),
        1,
        FADE,
    );
    for r in [11., 20., 29.] {
        let points = (0..=24)
            .map(|i| {
                let a = std::f32::consts::FRAC_PI_2 * i as f32 / 24.;
                c + vec2(2. + r * a.cos(), 11. - r * a.sin())
            })
            .collect::<Vec<_>>();
        p.add(Shape::line(points, Stroke::new(3_f32, AMBER)));
    }
    p.circle_filled(c + vec2(2., 11.), 3., AMBER);
}

impl Desktop {
    pub(super) fn stage(&mut self, ui: &mut Ui) {
        let area = ui.max_rect();
        let p = ui.painter_at(area);
        p.rect_filled(area, 16, NIGHT);
        let view = area.shrink2(vec2(12., 62.));
        let (frame, waiting) = self.hub.video.preview();
        let pending = frame.as_ref().filter(|_| waiting).map(|f| f.epoch);
        let live = frame.is_some();
        let paused = self.hub.control.paused();
        let top = area.left_top() + vec2(24., 29.);
        p.circle_filled(
            top,
            4.,
            if live {
                MINT
            } else if self.stop.is_some() {
                AMBER
            } else {
                FADE
            },
        );
        label(
            &p,
            top + vec2(13., 0.),
            Align2::LEFT_CENTER,
            format!("AirPlay    /    {}", self.air),
            14.,
            WHITE,
        );
        let focus = Rect::from_center_size(area.right_top() + vec2(-57., 29.), vec2(78., 31.));
        let zoom = ui
            .interact(focus, ui.id().with("focus"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        p.rect_filled(focus, 7, if zoom.hovered() { LINE } else { CHROME });
        label(
            &p,
            focus.center(),
            Align2::CENTER_CENTER,
            if self.focus {
                "显示面板"
            } else {
                "专注模式"
            },
            13.,
            WHITE,
        );
        if zoom.clicked() {
            self.focus = !self.focus;
        }
        if let Some(f) = frame {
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
            let image = Rect::from_center_size(view.center(), original * scale);
            if let Some(tex) = &self.preview {
                p.image(
                    tex.id(),
                    image,
                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                    WHITE,
                );
            }
            if view.width() > 475. {
                let fps = if f.at.elapsed().as_secs() > 1 {
                    0.
                } else {
                    f.fps
                };
                label(
                    &p,
                    focus.left_center() - vec2(16., 0.),
                    Align2::RIGHT_CENTER,
                    format!("{} × {}    {:.0} fps", dims.0, dims.1, fps),
                    13.,
                    FADE,
                );
            }
            if waiting || paused || self.device.is_none() || self.task.is_some() {
                self.pointer_down = None;
            } else {
                self.gesture(ui, &f, image);
            }
        } else {
            self.pointer_down = None;
            self.preview = None;
            let center = view.center();
            for x in -20i32..=20 {
                for y in -18i32..=18 {
                    let q = center + vec2(x as f32 * 24., y as f32 * 24.);
                    if view.shrink(6.).contains(q) && (x.abs() > 8 || y.abs() > 7) {
                        p.circle_filled(q, 0.9, Color32::from_rgb(31, 54, 69));
                    }
                }
            }
            let running = self.stop.is_some();
            if view.height() > 315. {
                art(&p, center - vec2(0., 63.));
            }
            let y = if view.height() > 315. { 59. } else { 0. };
            let a = center + vec2(0., y);
            label(
                &p,
                a,
                Align2::CENTER_CENTER,
                if running {
                    "将 iPhone 投到这里"
                } else {
                    "接收器已停止"
                },
                23.,
                WHITE,
            );
            if running {
                label(
                    &p,
                    a + vec2(0., 42.),
                    Align2::CENTER_CENTER,
                    if self.compatibility {
                        "免配对码，仅限可信局域网，每次连接需在此确认"
                    } else {
                        "连接同一个 Wi-Fi，打开 iPhone 控制中心"
                    },
                    14.,
                    FADE,
                );
                label(
                    &p,
                    a + vec2(0., 69.),
                    Align2::CENTER_CENTER,
                    if self.compatibility {
                        "轻点「屏幕镜像」，选择 LumaPort Link"
                    } else {
                        "轻点「屏幕镜像」，选择 LumaPort"
                    },
                    15.,
                    MINT,
                );
            } else {
                label(
                    &p,
                    a + vec2(0., 43.),
                    Align2::CENTER_CENTER,
                    "开启接收器后即可使用屏幕镜像",
                    14.,
                    FADE,
                );
            }
        }
        let y = area.bottom() - 31.;
        let w = area.width();
        p.hline(
            area.x_range().shrink(20.),
            y - 27.,
            Stroke::new(1_f32, LINE),
        );
        let left = pos2(area.left() + 20., y);
        if let Some(epoch) = pending {
            let rect = Rect::from_center_size(left + vec2(65., 0.), vec2(130., 32.));
            let approve = ui
                .interact(rect, ui.id().with(("confirm", epoch)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("核对手机画面后，允许 MCP 读取并操控本次投屏");
            p.rect_filled(rect, 7, MINT);
            label(
                &p,
                rect.center(),
                Align2::CENTER_CENTER,
                "确认本次投屏",
                14.,
                NIGHT,
            );
            label(
                &p,
                left + vec2(143., 0.),
                Align2::LEFT_CENTER,
                "将开放 MCP",
                13.,
                FADE,
            );
            if approve.clicked() && self.hub.video.confirm(epoch) {
                self.air = "正在投屏".into();
            }
        } else if live {
            let tip = if paused {
                "操控已暂停"
            } else if self.device.is_none() {
                "连接控制板后即可操作"
            } else {
                "单击轻点   ·   按住长按   ·   拖动滑动"
            };
            label(
                &p,
                left,
                Align2::LEFT_CENTER,
                tip,
                13.,
                if paused { AMBER } else { FADE },
            );
        } else if self.stop.is_some() && !self.compatibility {
            let rect = Rect::from_center_size(left + vec2(77., 0.), vec2(164., 31.));
            let response = ui
                .interact(rect, ui.id().with("pin"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("手机提示时输入。仅在可信局域网内使用。");
            let key = if self.pin_visible {
                format!("配对码   {}    隐藏", self.prefs.pin)
            } else {
                "配对码   • • • •    显示".into()
            };
            label(
                &p,
                left,
                Align2::LEFT_CENTER,
                key,
                14.,
                if response.hovered() { MINT } else { WHITE },
            );
            if response.clicked() {
                self.pin_visible = !self.pin_visible;
            }
        } else if self.stop.is_some() {
            label(
                &p,
                left,
                Align2::LEFT_CENTER,
                "兼容模式  ·  免配对码",
                14.,
                AMBER,
            );
        }
        if !live && self.stop.is_some() {
            let rect = Rect::from_center_size(pos2(area.right() - 174., y), vec2(104., 31.));
            let switch = ui.interact(rect, ui.id().with("mirror_mode"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if self.compatibility { "恢复手机输入配对码的接收方式" } else {
                    "输入配对码后仍无法连接时使用。局域网设备可直接投屏到本机，每次需确认后才会开放 MCP 画面和操控。"
                });
            p.rect_filled(rect, 7, CHROME);
            label(
                &p,
                rect.center(),
                Align2::CENTER_CENTER,
                if self.compatibility {
                    "切回配对码"
                } else {
                    "兼容投屏"
                },
                14.,
                MINT,
            );
            if switch.clicked() {
                if let Some(stop) = self.stop.take() {
                    self.pin_visible = false;
                    self.compatibility = !self.compatibility;
                    self.restart_air = true;
                    self.air = "关闭中".into();
                    self.error = None;
                    let _ = stop.send(());
                }
            }
        }
        let r = Rect::from_center_size(pos2(left.x + w - 89., y), vec2(96., 31.));
        let response = ui
            .interact(r, ui.id().with("air"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if response.hovered() {
            p.rect_filled(r, 8, CHROME);
        }
        label(
            &p,
            r.center(),
            Align2::CENTER_CENTER,
            if self.stop.is_some() {
                "停止接收"
            } else {
                "开启接收"
            },
            14.,
            MINT,
        );
        if response.clicked() {
            if let Some(stop) = self.stop.take() {
                self.pin_visible = false;
                self.air = "关闭中".into();
                let _ = stop.send(());
            } else if self.air != "关闭中" {
                self.start_air(ui.ctx());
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
