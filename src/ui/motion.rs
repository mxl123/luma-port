//! Time-based transitions. Progress never waits for a device command or a video frame.
use super::*;

const TICK: Duration = Duration::from_millis(16);

#[cfg(target_os = "macos")]
fn system_reduced() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(windows)]
fn system_reduced() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };
    let mut enabled: i32 = 1;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes a single BOOL to pvParam.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            std::ptr::addr_of_mut!(enabled).cast(),
            0,
        )
    };
    read != 0 && enabled == 0
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_reduced() -> bool {
    false
}

fn bezier(t: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    if !(0.0..1.0).contains(&t) || t == 0. {
        return t.clamp(0., 1.);
    }
    let value = |u: f32, a, b| 3. * u * (1. - u) * ((1. - u) * a + u * b) + u * u * u;
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..12 {
        let u = (lo + hi) * 0.5;
        if value(u, x1, x2) < t {
            lo = u;
        } else {
            hi = u;
        }
    }
    value((lo + hi) * 0.5, y1, y2)
}

pub(super) fn ease_out(t: f32) -> f32 {
    bezier(t, 0., 0., 0.58, 1.)
}

fn arrive(t: f32) -> f32 {
    bezier(t, 0.2, 0.8, 0.2, 1.)
}

pub(super) struct Motion {
    pub enabled: bool,
    #[cfg(debug_assertions)]
    pub demo_time: Option<f64>,
    overlay: Option<(bool, f64)>,
    panel: Option<f64>,
    code: Option<f64>,
    idle: Option<f64>,
    live: Option<(u64, f64)>,
}

impl Motion {
    pub fn new() -> Self {
        let enabled = !cfg!(test)
            && std::env::var_os("LUMAPORT_REDUCE_MOTION").is_none()
            && !system_reduced();
        #[cfg(debug_assertions)]
        let enabled = enabled
            && (std::env::var_os("LUMAPORT_LAYOUT_TEST").is_none()
                || std::env::var_os("LUMAPORT_TEST_MOTION").is_some());
        Self {
            enabled,
            #[cfg(debug_assertions)]
            demo_time: None,
            overlay: None,
            panel: None,
            code: None,
            idle: None,
            live: None,
        }
    }

    pub fn sample(
        &mut self,
        ctx: &Context,
        panel: bool,
        code: bool,
        stream: Option<u64>,
        running: bool,
    ) -> Progress {
        let (now, foreground) = ctx.input(|i| {
            (
                i.time,
                i.focused && !i.viewport().minimized.unwrap_or(false),
            )
        });
        #[cfg(debug_assertions)]
        let (now, foreground) = self.demo_time.map_or((now, foreground), |t| (t, true));
        if stream.is_none() {
            self.overlay = None;
        }
        self.advance(now, foreground, panel, code, stream, running)
    }

    fn advance(
        &mut self,
        now: f64,
        foreground: bool,
        panel: bool,
        code: bool,
        stream: Option<u64>,
        running: bool,
    ) -> Progress {
        let mut state = Progress::settled();
        if !self.enabled {
            return state;
        }
        if panel {
            state.panel = arrive(((now - *self.panel.get_or_insert(now)) / 0.32) as f32);
        } else {
            self.panel = None;
        }
        if let Some(epoch) = stream {
            self.idle = None;
            self.code = None;
            if self.live.is_none_or(|(current, _)| current != epoch) {
                self.live = Some((epoch, now));
            }
            if let Some((_, start)) = self.live {
                state.live = arrive(((now - start) / 0.5) as f32);
            }
        } else {
            self.live = None;
            if code {
                self.idle = None;
                let elapsed = (now - *self.code.get_or_insert(now)) as f32;
                for (n, digit) in state.digits.iter_mut().enumerate() {
                    *digit = ease_out((elapsed - n as f32 * 0.045) / 0.35);
                }
            } else {
                self.code = None;
                if running && foreground {
                    let phase = ((now - *self.idle.get_or_insert(now)) % 6. / 6.) as f32;
                    state.seek = bezier(phase / 0.38, 0.6, 0., 0.2, 1.);
                    state.pointer_opacity = (phase / 0.12).clamp(0., 1.);
                } else {
                    self.idle = None;
                }
            }
        }
        state
    }

    pub fn overlay(&mut self, ctx: &Context, paused: bool) -> f32 {
        if !self.enabled {
            return f32::from(paused);
        }
        let now = ctx.input(|i| i.time);
        #[cfg(debug_assertions)]
        let now = self.demo_time.unwrap_or(now);
        let (last, start) = self.overlay.get_or_insert((paused, f64::NEG_INFINITY));
        if *last != paused {
            // Reverse at the current opacity even on a rapid pause/resume.
            let previous = ((now - *start) / 0.30).clamp(0., 1.);
            *start = now - (1. - previous) * 0.30;
            *last = paused;
        }
        let amount = ((now - *start) / 0.30).clamp(0., 1.) as f32;
        if amount < 1. {
            ctx.request_repaint_after(TICK);
        }
        let t = if paused { amount } else { 1. - amount };
        t * t * (3. - 2. * t)
    }

    pub fn settle_preview(&mut self) {
        if let Some((_, started)) = &mut self.live {
            *started = f64::NEG_INFINITY;
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Progress {
    pub panel: f32,
    pub live: f32,
    pub seek: f32,
    pub pointer_opacity: f32,
    pub digits: [f32; 4],
}

impl Progress {
    fn settled() -> Self {
        Self {
            panel: 1.,
            live: 1.,
            seek: 1.,
            pointer_opacity: 1.,
            digits: [1.; 4],
        }
    }

    pub fn repaint(&self, ctx: &Context) {
        // During the 3.72s hold, rely on normal housekeeping updates.
        if self.panel < 1. || self.live < 1. || self.seek < 1. || self.digits[3] < 1. {
            ctx.request_repaint_after(TICK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_uses_elapsed_time_and_never_restarts_for_new_frames() {
        let mut m = Motion::new();
        assert!(!m.enabled);
        let stable = m.advance(0., true, true, true, None, true);
        assert_eq!((stable.panel, stable.digits), (1., [1.; 4]));
        m.enabled = true;
        let start = m.advance(0., true, false, false, None, true);
        assert_eq!((start.seek, start.pointer_opacity), (0., 0.));
        let middle = m.advance(1., true, false, false, None, true);
        assert!(middle.seek > 0. && middle.seek < 1. && middle.pointer_opacity == 1.);
        assert_eq!(m.advance(2.29, true, false, false, None, true).seek, 1.);
        assert_eq!(m.advance(6., true, false, false, None, true).seek, 0.);
        assert_eq!(m.advance(6.1, false, false, false, None, true).seek, 1.);
        let start = m.advance(7., true, true, true, None, true);
        assert_eq!((start.panel, start.digits), (0., [0.; 4]));
        let mid = m.advance(7.12, true, true, true, None, true);
        assert!(mid.digits[0] > mid.digits[1] && mid.digits[2] > mid.digits[3]);
        let done = m.advance(7.51, true, true, true, None, true);
        assert_eq!((done.panel, done.digits), (1., [1.; 4]));
        assert_eq!(m.advance(8., true, true, false, Some(1), true).live, 0.);
        assert_eq!(m.advance(8.51, true, false, false, Some(1), true).live, 1.);
        assert_eq!(m.advance(9., true, false, false, Some(2), true).live, 0.);
        m.settle_preview();
        assert_eq!(m.advance(9.01, true, false, false, Some(2), true).live, 1.);
    }
}
