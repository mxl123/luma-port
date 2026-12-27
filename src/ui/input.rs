use super::*;
use crate::{control::Gesture, video::Frame as VideoFrame};
use iphone_mcp_motion::Point;
use iphone_mcp_vision::ScreenMap;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Binding {
    epoch: u64,
    stream: u64,
    size: Size,
    pixels: Size,
}

#[derive(Default)]
pub(super) struct PreviewInput {
    fast: Option<Binding>,
    pub(super) pending: Option<Arc<Gesture>>,
    scroll: Option<(Binding, Instant, Vec2)>,
    ripple: Option<(u64, Instant, Pos2)>,
}

impl PreviewInput {
    pub(super) fn clear_scroll(&mut self) {
        self.scroll = None;
    }

    pub(super) fn fast_reset(&mut self) {
        self.fast = None;
    }
}

pub(super) struct Capture {
    gesture: Arc<Gesture>,
    epoch: u64,
    image: Rect,
    pixels: Size,
    map: ScreenMap,
    start: Pos2,
    dragging: bool,
}

fn project(pos: Pos2, image: Rect, pixels: Size, map: &ScreenMap) -> Option<Point> {
    if !image.contains(pos) {
        return None;
    }
    let uv = (pos - image.min) / image.size();
    let (x, y) = map.px_to_pt(uv.x as f64 * pixels.0 as f64, uv.y as f64 * pixels.1 as f64);
    ((0.0..map.screen_w_pt).contains(&x) && (0.0..map.screen_h_pt).contains(&y))
        .then_some(Point::new(x, y))
}

impl Desktop {
    fn binding(&self, frame: &VideoFrame) -> Binding {
        Binding {
            epoch: self.hub.control.input_epoch(),
            stream: frame.epoch,
            size: self.hub.size(),
            pixels: frame.rgb.dimensions(),
        }
    }

    pub(super) fn fast_available(&self) -> bool {
        self.can_input()
            && self
                .device
                .as_ref()
                .is_some_and(|d| d["calibrated"] == true)
            && self
                .hub
                .video
                .latest()
                .is_ok_and(|f| !f.map(self.size).landscape())
    }

    pub(super) fn fast(&self) -> bool {
        self.input.fast.is_some_and(|binding| {
            self.fast_available()
                && self
                    .hub
                    .video
                    .latest()
                    .is_ok_and(|f| self.binding(&f) == binding)
        })
    }

    pub(super) fn choose_mode(&mut self, fast: bool) {
        if fast && !self.fast_available() {
            self.toast("请先连接控制板，竖屏投屏并完成指针校准");
            return;
        }
        self.input.fast = if fast {
            self.hub.video.latest().ok().map(|f| self.binding(&f))
        } else {
            None
        };
    }

    pub(super) fn sync_input(&mut self) {
        if self.input.fast.is_some() && !self.fast() {
            self.input.fast = None;
        }
        if !self.can_input() {
            self.cancel_pointer();
        }
    }

    pub(super) fn cancel_pointer(&mut self) {
        self.input.scroll = None;
        self.input.ripple = None;
        if let Some(pending) = self.input.pending.take() {
            pending.cancel();
        }
        if let Some(capture) = self.pointer_down.take() {
            capture.gesture.cancel();
        }
    }

    pub(super) fn gesture(&mut self, ui: &mut Ui, frame: &VideoFrame, image: Rect) {
        let input = ui
            .interact(image, ui.id().with("pointer"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::Crosshair);
        let (pos, pressed, released, focused) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.focused
                    && !i
                        .events
                        .iter()
                        .any(|event| matches!(event, Event::PointerGone)),
            )
        });
        let Some(pos) = pos.filter(|_| focused) else {
            self.cancel_pointer();
            return;
        };
        if input.hovered() && self.pointer_down.is_none() && !pressed && !released {
            self.wheel(ui, frame);
        } else {
            self.input.scroll = None;
        }
        if let Some((stream, time, at)) = self.input.ripple {
            let t = motion::ease_out(time.elapsed().as_secs_f32() / 0.60);
            if stream == frame.epoch && t < 1. && image.contains(at) {
                let color = SIGNAL.gamma_multiply(1. - t);
                ui.painter_at(image)
                    .circle_stroke(at, 18. * (0.30 + t), Stroke::new(2_f32, color));
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            } else {
                self.input.ripple = None;
            }
        }
        let pixels = frame.rgb.dimensions();
        if input.hovered() && image.contains(pos) {
            let map = frame.map(self.hub.size());
            if !map.landscape() {
                if let Some(target) = project(pos, image, pixels, &map) {
                    ui.ctx().set_cursor_icon(CursorIcon::None);
                    let p = ui.painter_at(image);
                    if self.prefs.pointer.guides {
                        guides(&p, image, pos, target);
                    }
                    super::illustration::cursor(&p, pos);
                }
            }
        }
        if pressed && input.hovered() && self.pointer_down.is_none() {
            if self.task.is_some() {
                self.toast("上个操作还在执行，本次未发送");
                return;
            }
            let size = self.hub.size();
            let map = frame.map(size);
            if map.landscape() {
                self.toast("请切换到竖屏再操作");
                return;
            }
            let down = ui
                .input(|i| {
                    i.events.iter().find_map(|event| match event {
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed: true,
                            ..
                        } => Some(*pos),
                        _ => None,
                    })
                })
                .unwrap_or(pos);
            let Some(from) = project(down, image, pixels, &map) else {
                return;
            };
            let hub = self.hub.clone();
            let gesture = hub
                .control
                .begin_gesture(from, frame.epoch, pixels, size, self.fast());
            self.input.ripple = None;
            self.pointer_down = Some(Capture {
                gesture: gesture.clone(),
                epoch: frame.epoch,
                image,
                pixels,
                map,
                start: down,
                dragging: false,
            });
            self.job(Task::Gesture, move || {
                let at = Instant::now();
                let result = hub.control.run_gesture(gesture);
                hub.record(true, "pointer", at.elapsed(), result.is_ok());
                result?;
                Ok(Outcome::Done(String::new()))
            });
        }
        let Some(capture) = &mut self.pointer_down else {
            return;
        };
        if capture.epoch != frame.epoch
            || capture.image != image
            || capture.pixels != pixels
            || !image.contains(pos)
        {
            self.cancel_pointer();
            return;
        }
        capture.dragging |= capture.start.distance(pos) > 5.;
        let at = if capture.dragging { pos } else { capture.start };
        let Some(target) = project(at, image, pixels, &capture.map) else {
            self.cancel_pointer();
            return;
        };
        capture.gesture.update(target, released);
        let p = ui.painter_at(image);
        p.circle_stroke(at, 10., Stroke::new(3_f32, Color32::from_black_alpha(140)));
        p.circle_stroke(at, 10., Stroke::new(1.6_f32, Color32::WHITE));
        if released {
            self.input.pending = Some(capture.gesture.clone());
            self.pointer_down = None;
            self.input.ripple = self
                .motion
                .enabled
                .then(|| (frame.epoch, Instant::now(), at));
            ui.ctx().request_repaint();
        }
    }

    fn wheel(&mut self, ui: &Ui, frame: &VideoFrame) {
        // One bounded high-resolution accumulator per burst. No inertial
        // replay into a later session, after a pause, or following a click.
        let binding = self.binding(frame);
        if self.task.is_some_and(|task| task != Task::Scroll) {
            self.input.scroll = None;
            return;
        }
        let delta = ui.input(|i| {
            i.events.iter().fold(Vec2::ZERO, |sum, event| match event {
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } if !modifiers.ctrl && !modifiers.command && !modifiers.alt => {
                    let scale = match unit {
                        MouseWheelUnit::Point => 1. / 32.,
                        MouseWheelUnit::Line => 1.,
                        MouseWheelUnit::Page => 6.,
                    };
                    sum - *delta * scale
                }
                _ => sum,
            })
        });
        let (_, mut when, mut ticks) = self
            .input
            .scroll
            .take()
            .filter(|(last, time, _)| {
                *last == binding && time.elapsed() < Duration::from_millis(120)
            })
            .unwrap_or((binding, Instant::now(), Vec2::ZERO));
        if delta != Vec2::ZERO {
            when = Instant::now();
            ticks += delta * self.prefs.pointer.scroll_factor();
        }
        ticks = ticks.clamp(Vec2::splat(-6.), Vec2::splat(6.));
        let lines = vec2(ticks.x.trunc(), ticks.y.trunc());
        if lines != Vec2::ZERO && self.task.is_none() {
            ticks -= lines;
            self.action("scroll", json!({"dy":lines.y as i32, "dx":lines.x as i32}));
        }
        if ticks != Vec2::ZERO {
            self.input.scroll = Some((binding, when, ticks));
        }
    }
}

fn guides(p: &Painter, image: Rect, pos: Pos2, point: Point) {
    for stroke in [
        Stroke::new(2_f32, Color32::from_black_alpha(82)),
        Stroke::new(1_f32, Color32::from_white_alpha(191)),
    ] {
        p.hline(image.x_range(), pos.y, stroke);
        p.vline(pos.x, image.y_range(), stroke);
    }
    let text = format!("{:.0}, {:.0}", point.x.floor(), point.y.floor());
    let label = p.layout_no_wrap(text, digits(11.), Color32::WHITE);
    let size = label.size() + vec2(12., 7.);
    if size.x > image.width() || size.y > image.height() {
        return;
    }
    let mut origin = pos + vec2(14., 18.);
    if origin.x + size.x > image.right() {
        origin.x = pos.x - size.x - 12.;
    }
    if origin.y + size.y > image.bottom() {
        origin.y = pos.y - size.y - 12.;
    }
    let rect = Rect::from_min_size(origin.max(image.min), size);
    p.rect_filled(rect, 6, Color32::from_black_alpha(200));
    p.galley(rect.center() - label.size() * 0.5, label, Color32::WHITE);
}
