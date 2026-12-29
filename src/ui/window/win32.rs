//! Keep the native resizable window and its system menu. winit makes the
//! entire client area available, so report the title and resize zones to USER32.
use super::*;
use std::{cell::Cell, num::NonZeroIsize};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

pub(super) const BUTTON: f32 = 46.;

#[derive(Clone, Copy)]
struct Zones {
    // All values in device pixels, including egui zoom.
    actions: i32,
    height: i32,
    button: i32,
    grip: i32,
}

// One top-level viewport. Rendering and messages both run on its GUI thread.
// Do not hand a pointer into UI state to a reentrant window procedure.
thread_local! {
    static ZONES: Cell<Option<Zones>> = const { Cell::new(None) };
}

impl Zones {
    fn hit(self, x: i32, y: i32, width: i32, height: i32, maximized: bool) -> u32 {
        if !maximized {
            let edge = self.grip;
            match (x < edge, x >= width - edge, y < edge, y >= height - edge) {
                (true, _, true, _) => return HTTOPLEFT,
                (_, true, true, _) => return HTTOPRIGHT,
                (true, _, _, true) => return HTBOTTOMLEFT,
                (_, true, _, true) => return HTBOTTOMRIGHT,
                (true, _, _, _) => return HTLEFT,
                (_, true, _, _) => return HTRIGHT,
                (_, _, true, _) => return HTTOP,
                (_, _, _, true) => return HTBOTTOM,
                _ => {}
            }
        }
        if y < self.height {
            let right = width - x;
            if right > self.button && right <= 2 * self.button {
                return HTMAXBUTTON;
            }
            if x < self.actions && right > 3 * self.button {
                return HTCAPTION;
            }
        }
        HTCLIENT
    }
}

pub(super) fn install(hwnd: NonZeroIsize) -> bool {
    // SAFETY: eframe provides a live HWND on the calling window thread.
    // No reference data is borrowed. The hook removes itself on destruction.
    unsafe { SetWindowSubclass(hwnd.get() as HWND, Some(procedure), 1, 0) != 0 }
}

pub(super) fn custom(ctx: &Context) -> bool {
    !ctx.data(|d| {
        d.get_temp::<bool>(Id::new("native-caption"))
            .unwrap_or(false)
    })
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    // SAFETY: invoked by comctl32 for this live HWND. All buffers are
    // stack-owned. Preserve signed coordinates on monitors left of the primary.
    unsafe {
        match msg {
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(procedure), id);
                ZONES.set(None);
            }
            WM_NCHITTEST | WM_NCMOUSEMOVE | WM_NCLBUTTONDOWN | WM_NCLBUTTONUP
            | WM_NCLBUTTONDBLCLK
                if msg == WM_NCHITTEST || wp == HTMAXBUTTON as usize =>
            {
                let mut pos = POINT {
                    x: lp as i16 as i32,
                    y: (lp >> 16) as i16 as i32,
                };
                if ScreenToClient(hwnd, &mut pos) != 0 {
                    if msg == WM_NCHITTEST {
                        let mut rect = RECT::default();
                        if let Some(zones) = ZONES.get() {
                            if GetClientRect(hwnd, &mut rect) != 0 {
                                return zones.hit(
                                    pos.x,
                                    pos.y,
                                    rect.right,
                                    rect.bottom,
                                    IsZoomed(hwnd) != 0,
                                ) as LRESULT;
                            }
                        }
                    } else {
                        // Report hover to Windows for Snap Layouts. Keep the
                        // caption glyph and its pressed state owned by egui.
                        let xy = ((pos.y as u16 as u32) << 16 | pos.x as u16 as u32) as isize;
                        DefSubclassProc(hwnd, WM_MOUSEMOVE, 0, xy);
                        if msg != WM_NCMOUSEMOVE {
                            let down = msg != WM_NCLBUTTONUP;
                            let event = if down { WM_LBUTTONDOWN } else { WM_LBUTTONUP };
                            return DefSubclassProc(hwnd, event, down as usize, xy);
                        }
                    }
                }
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

pub(super) fn controls(ui: &mut Ui, bar: Rect, actions: f32, writing: bool, t: &Labels) -> bool {
    let scale = ui.ctx().pixels_per_point();
    let px = |v: f32| (v * scale).round() as i32;
    ZONES.set(Some(Zones {
        actions: px(actions),
        height: px(bar.height()),
        button: px(BUTTON),
        grip: px(5.),
    }));
    let c = colors(ui);
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let zoom = if maximized { t.restore } else { t.maximize };
    let separator = pos2(bar.right() - 3. * BUTTON, bar.center().y);
    let p = ui.painter();
    p.vline(
        separator.x,
        separator.y - 9. ..=separator.y + 9.,
        Stroke::new(1_f32, c.line),
    );
    for (index, label) in [t.close, zoom, t.minimize].into_iter().enumerate() {
        let end = bar.right() - BUTTON * index as f32;
        let rect = bar.with_min_x(end - BUTTON).with_max_x(end);
        let response = ui.interact(rect, ui.id().with(("caption", index)), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
        let highlight =
            response.hovered() || response.has_focus() || response.is_pointer_button_down_on();
        let close = index == 0 && highlight;
        if highlight {
            let bg = if close {
                Color32::from_rgb(196, 43, 28)
            } else {
                c.track
            };
            let down = if response.is_pointer_button_down_on() {
                0.2
            } else {
                0.
            };
            p.rect_filled(rect, 0, bg.lerp_to_gamma(c.text, down));
        }
        let stroke = Stroke::new(1_f32, if close { Color32::WHITE } else { c.text });
        let mid = rect.center();
        let glyph = Rect::from_center_size(mid, Vec2::splat(10.));
        let square = |r| p.rect_stroke(r, 1, stroke, StrokeKind::Inside);
        match index {
            0 => {
                p.line_segment([glyph.left_top(), glyph.right_bottom()], stroke);
                p.line_segment([glyph.right_top(), glyph.left_bottom()], stroke);
            }
            1 if maximized => {
                let back = glyph.shrink(0.5).translate(vec2(1., -1.));
                let front = back.translate(vec2(-2., 2.));
                p.line_segment([pos2(back.left(), front.top()), back.left_top()], stroke);
                p.line_segment([back.left_top(), back.right_top()], stroke);
                p.line_segment([back.right_top(), back.right_bottom()], stroke);
                p.line_segment(
                    [back.right_bottom(), pos2(front.right(), back.bottom())],
                    stroke,
                );
                square(front);
            }
            1 => {
                square(glyph);
            }
            _ => {
                p.hline(glyph.x_range(), mid.y, stroke);
            }
        }
        if response.on_hover_text(label).clicked() {
            let cmd = match index {
                0 if writing => return true,
                0 => ViewportCommand::Close,
                1 => ViewportCommand::Maximized(!maximized),
                _ => ViewportCommand::Minimized(true),
            };
            ui.ctx().send_viewport_cmd(cmd);
        }
    }
    false
}

#[test]
fn native_hit_zones_follow_size_dpi_and_maximized_state() {
    for factor in [1., 1.25, 1.5, 2.] {
        let px = |v: f32| (v * factor).round() as i32;
        let zones = Zones {
            actions: px(590.),
            height: px(52.),
            button: px(BUTTON),
            grip: px(5.),
        };
        let hit = |x, y, max| zones.hit(px(x), px(y), px(960.), px(690.), max);
        assert_eq!(hit(3., 1., false), HTTOPLEFT);
        assert_eq!(hit(957., 688., false), HTBOTTOMRIGHT);
        assert_eq!(hit(3., 1., true), HTCAPTION);
        assert_eq!(hit(315., 26., false), HTCAPTION);
        assert_eq!(hit(601., 20., false), HTCLIENT);
        assert_eq!(hit(891., 25., false), HTMAXBUTTON);
        assert_eq!(hit(958., 1., true), HTCLIENT);
        assert_eq!(hit(28., 66., false), HTCLIENT);
    }
}
