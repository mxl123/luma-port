// Modified by LumaPort: bound drift between explicitly requested estimates.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Estimate {
    pub from: Point,
    pub to: Point,
    pub ack: SystemTime,
    pub moves: u8,
}

impl Estimate {
    // An old picture of the starting point can arrive after the board ACK.
    // Give the mirror time to catch up, without ever sleeping for it.
    fn settled(self, captured: SystemTime) -> bool {
        captured.duration_since(self.ack).is_ok_and(|d| d >= Duration::from_millis(180))
    }

    fn accepts(self, p: Point) -> bool {
        self.to.dist(&p) <= 4.0 &&
            (self.to.dist(&self.from) < 2.0 || self.from.dist(&p) > self.to.dist(&p))
    }
}

pub(super) enum Start {
    Seen(Point),
    Remembered(Point, u8),
    Home,
    Visual,
}

impl Actions {
    pub(super) fn estimate_start(&mut self) -> Result<Start> {
        let pos = self.motion.position();
        let last = self.estimate.take().filter(|e| Some(e.to) == pos);
        let moves = last.map_or(0, |e| e.moves);
        let fallback = match pos {
            Some(_) if moves >= 8 => Start::Visual,
            Some(p) => Start::Remembered(p, moves),
            None => Start::Home,
        };
        let Some(src) = self.frames.as_deref_mut() else {
            if matches!(fallback, Start::Visual) { bail!("estimated movement needs a live frame"); }
            return Ok(fallback);
        };
        if self.cfg.vision.detector.ring.is_none() || (pos.is_some() && last.is_none()) {
            return Ok(fallback);
        }
        // An optional pre-move image does not replace the host's stream,
        // cancellation or freshness checks immediately before pressing.
        let Ok(f) = src.latest() else { return Ok(fallback) };
        if last.is_some_and(|e| !e.settled(f.captured)) || f.age() > Duration::from_millis(150) {
            return Ok(fallback);
        }
        let s = self.motion.cfg.screen;
        let map = ScreenMap::detect(&f.image, s.w, s.h);
        if map.landscape() { bail!("landscape frame during estimated move; not clicking"); }
        let (hit, complete, _) = self.cfg.vision.detector.detect_live(&f.image, &map, None);
        let Some(d) = hit.filter(|d| complete && !d.requires_motion_verification
            && f64::from(d.score) >= COMPLETE_RING_SCORE) else { return Ok(fallback) };
        let p = Point::new(d.x_pt, d.y_pt);
        if last.is_some_and(|e| !e.accepts(p)) {
            // A mismatch may be latency or another input device. Let the
            // visual loop locate and verify the real pointer before pressing.
            return Ok(Start::Visual);
        }
        Ok(Start::Seen(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_moves_reject_the_previous_origin_even_if_near_the_prediction() {
        let e = Estimate {
            from: Point::new(201., 300.), to: Point::new(204., 300.),
            ack: SystemTime::now(), moves: 2,
        };
        assert!(!e.settled(e.ack - Duration::from_millis(10)));
        assert!(!e.settled(e.ack + Duration::from_millis(120)));
        assert!(e.settled(e.ack + Duration::from_millis(250)));
        assert!(!e.accepts(e.from));
        assert!(!e.accepts(Point::new(202., 300.)));
        assert!(!e.accepts(Point::new(220., 300.)));
        assert!(e.accepts(Point::new(204., 299.)));
    }
}
