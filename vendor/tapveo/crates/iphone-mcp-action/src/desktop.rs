//! LumaPort local interaction. The worker owns the board for the whole
//! gesture, including release. Only the newest destination is requested.
use super::*;

struct Pressed<'a>(&'a mut Actions, bool);

impl Pressed<'_> {
    fn release(&mut self) -> Result<()> {
        self.1 = false;
        self.0.send("release left").context("无法确认按键已松开，请检查控制板")?;
        Ok(())
    }
}

impl Drop for Pressed<'_> {
    fn drop(&mut self) {
        if self.1 {
            let _ = self.release();
        }
    }
}

impl Actions {
    /// Position once on mouse-down. A short, already released tap uses the
    /// firmware's atomic click. For a hold or drag, submit movement immediately
    /// and lift on release, cancellation, timeout, transport error or unwind.
    pub fn desktop_pointer(
        &mut self,
        from: Point,
        mut latest: impl FnMut() -> Result<(Point, bool)>,
    ) -> Result<()> {
        if !self.desktop || self.gate_armed() {
            bail!("当前策略不允许实时拖动");
        }
        let started = Instant::now();
        self.foreground_gate("swipe")?;
        let swipe = |to: Point| gate::GateAction::Swipe {
            x1: from.x, y1: from.y, x2: to.x, y2: to.y, duration_ms: 10_000,
        };
        self.guard(swipe(from), gate::Phase::Pre, None)?;
        let mut start = self.move_to(from.x, from.y)?;
        let approach = self.edge_approach(from.x, from.y);
        let (mut target, mut up) = latest()?;
        if up && target == from {
            let hit_radius = approach.as_ref().map_or(0.0, |a| a.hit_radius_pt);
            self.guard(gate::GateAction::Tap { x: from.x, y: from.y, hit_radius }, gate::Phase::Pre, None)?;
            self.click_positioned(start, self.cfg.tap.hold_ms, "tap", approach.as_ref(), None, started)?;
            return Ok(());
        }
        self.motion.check_on_screen(target)?;
        if start.error_pt.is_some_and(|e| e > MAX_CLICK_ERROR_PT) {
            bail!("指针偏离起点，已取消按下操作");
        }
        if start.mode == "blind_nudge"
            && self.motion.last_blind_bound().unwrap_or(f64::INFINITY)
                > approach.as_ref().map_or(0.0, |a| a.hit_radius_pt)
        {
            bail!("边缘定位误差过大，已取消按下操作");
        }
        let proof = self.verify_weak_pointer_before_press(&mut start)?;
        let mut position = start.observed.unwrap_or(start.predicted);
        self.guard(swipe(target), gate::Phase::Final, Some(position))?;
        self.recheck_pointer_proof(&start, proof)?;
        // Even a failed press may have reached the board. Always try button-up.
        let mut pressed = Pressed(self, true);
        let result = (|| -> Result<()> {
            pressed.0.send("press left")?;
            let mut last_target = from;
            loop {
                if target != last_target && position.dist(&target) >= 1.0 {
                    let actions = &mut *pressed.0;
                    position = actions.motion.park_from(
                        &mut ClientMouse(&mut actions.client), position, target,
                    )?;
                }
                if up { return Ok(()); }
                last_target = target;
                (target, up) = latest()?;
            }
        })();
        let release = pressed.release();
        if result.is_err() || release.is_err() {
            pressed.0.motion.forget();
        }
        release?;
        result
    }
}
