//! A simulated iPhone pointer for tests and dry runs: per-report acceleration
//! `pt = counts · base · (1 + accel · |report vector|)`, clamped to the screen.

use anyhow::Result;

use crate::{CursorFeedback, MouseIo, Point, Screen};

#[derive(Debug, Clone)]
pub struct SimPhone {
    pub pos: Point,
    pub screen: Screen,
    pub base: f64,
    pub accel: f64,
    pub step: u8,
    pub pressed: bool,
    pub log: Vec<String>,
    /// Gaussian-free deterministic "noise": detector offset added to locate().
    pub locate_bias: Point,
}

impl SimPhone {
    pub fn new(base: f64, accel: f64) -> Self {
        Self {
            pos: Point::new(215.0, 466.0),
            screen: Screen::default(),
            base,
            accel,
            step: 10,
            pressed: false,
            log: vec![],
            locate_bias: Point::new(0.0, 0.0),
        }
    }
    /// True gain for one report of magnitude m.
    pub fn gain(&self, m: f64) -> f64 {
        self.base * (1.0 + self.accel * m)
    }
    fn report(&mut self, x: i32, y: i32) {
        let m = ((x * x + y * y) as f64).sqrt();
        let g = self.gain(m);
        self.pos.x = (self.pos.x + x as f64 * g).clamp(0.0, self.screen.w);
        self.pos.y = (self.pos.y + y as f64 * g).clamp(0.0, self.screen.h);
    }
}

impl MouseIo for SimPhone {
    fn set_pace(&mut self, step: u8, interval_ms: Option<u16>) -> Result<()> {
        self.step = step;
        self.log.push(format!(
            "pace {step} {}",
            interval_ms.map(|v| v.to_string()).unwrap_or("auto".into())
        ));
        Ok(())
    }
    /// Same splitting as the firmware: each report clamps both axes to ±step.
    fn move_rel(&mut self, mut dx: i32, mut dy: i32) -> Result<()> {
        self.log.push(format!("move {dx} {dy}"));
        let s = self.step as i32;
        while dx != 0 || dy != 0 {
            let (sx, sy) = (dx.clamp(-s, s), dy.clamp(-s, s));
            self.report(sx, sy);
            dx -= sx;
            dy -= sy;
        }
        Ok(())
    }
    fn home(&mut self) -> Result<()> {
        self.log.push("home".into());
        for _ in 0..40 {
            self.report(-127, -127);
        }
        Ok(())
    }
    fn press(&mut self) -> Result<()> {
        self.pressed = true;
        self.log.push("press".into());
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        self.pressed = false;
        self.log.push("release".into());
        Ok(())
    }
}

impl CursorFeedback for SimPhone {
    fn locate(&mut self, _hint: Option<Point>) -> Result<Option<Point>> {
        Ok(Some(Point::new(
            self.pos.x + self.locate_bias.x,
            self.pos.y + self.locate_bias.y,
        )))
    }
}

/// Shared handle so one simulated phone can serve as both `MouseIo` and `CursorFeedback`.
#[derive(Clone)]
pub struct SharedSim(pub std::rc::Rc<std::cell::RefCell<SimPhone>>);

impl SharedSim {
    pub fn new(sim: SimPhone) -> Self {
        Self(std::rc::Rc::new(std::cell::RefCell::new(sim)))
    }
    pub fn pos(&self) -> Point {
        self.0.borrow().pos
    }
}

impl MouseIo for SharedSim {
    fn set_pace(&mut self, step: u8, interval_ms: Option<u16>) -> Result<()> {
        self.0.borrow_mut().set_pace(step, interval_ms)
    }
    fn move_rel(&mut self, dx: i32, dy: i32) -> Result<()> {
        self.0.borrow_mut().move_rel(dx, dy)
    }
    fn home(&mut self) -> Result<()> {
        self.0.borrow_mut().home()
    }
    fn press(&mut self) -> Result<()> {
        self.0.borrow_mut().press()
    }
    fn release(&mut self) -> Result<()> {
        self.0.borrow_mut().release()
    }
}

impl CursorFeedback for SharedSim {
    fn locate(&mut self, hint: Option<Point>) -> Result<Option<Point>> {
        self.0.borrow_mut().locate(hint)
    }
}
