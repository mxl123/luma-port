use super::*;
use iphone_mcp_motion::{GainCurve, MotionConfig, Point};
use iphone_mcp_vision::{Frame, RingColor, ScreenMap};
use std::time::SystemTime;

enum Probe {
    NoFrames,
    NotSeen,
    Measured { gain: [f64; 2], error: f64 },
}

impl Probe {
    fn report(&self, calibrated: bool, drift: bool) -> Value {
        let outcome = match self {
            Self::NoFrames => "no_frames",
            Self::NotSeen => "not_seen",
            Self::Measured { .. } if !calibrated => "uncalibrated",
            Self::Measured { .. } if drift => "drift",
            Self::Measured { .. } => "verified",
        };
        let mut result =
            json!({"verified":outcome=="verified","recovered":false,"outcome":outcome});
        if let Self::Measured { error, .. } = self {
            result["error_pt"] = json!(error);
        }
        result
    }
}

struct Seen {
    frame: Frame,
    at: Point,
}

struct Observer {
    guard: Arc<Guard>,
    map: ScreenMap,
    ring: RingColor,
}

impl Observer {
    fn locate(&self, frame: &Frame) -> Option<Point> {
        let hits = self.ring.find_all(&frame.image, &self.map, &[]);
        let [one] = hits.as_slice() else { return None };
        let (x, y) = self.map.px_to_pt(one.x_px, one.y_px);
        Some(Point::new(x, y))
    }

    // Ignore pre-command images and wait for the cursor to settle. A static
    // phone may send just one new picture after the last HID report.
    fn settled(
        &self,
        seq: u64,
        since: SystemTime,
        from: Option<Point>,
    ) -> Result<std::result::Result<Seen, Probe>> {
        let start = Instant::now();
        let mut last = seq;
        let mut candidate: Option<(Instant, Seen)> = None;
        while start.elapsed() < Duration::from_millis(900) {
            let frame = self.guard.verification_frame()?;
            if frame.seq > last
                && frame.captured >= since
                && frame.age() < Duration::from_millis(600)
            {
                last = frame.seq;
                if let Some(at) = self
                    .locate(&frame)
                    .filter(|p| from.is_none_or(|f| f.dist(p) >= 4.0))
                {
                    if let Some((t, prev)) = &candidate {
                        if at.dist(&prev.at) <= 1.5 {
                            if t.elapsed() >= Duration::from_millis(42) {
                                return Ok(Ok(Seen { frame, at }));
                            }
                        } else {
                            candidate = Some((Instant::now(), Seen { frame, at }));
                        }
                    } else {
                        candidate = Some((Instant::now(), Seen { frame, at }));
                    }
                } else {
                    candidate = None;
                }
            }
            if candidate.as_ref().is_some_and(|(t, seen)| {
                t.elapsed() >= Duration::from_millis(135)
                    && seen.frame.age() < Duration::from_millis(600)
            }) {
                return Ok(Ok(candidate.unwrap().1));
            }
            std::thread::sleep(Duration::from_millis(9));
        }
        Ok(Err(if last == seq {
            Probe::NoFrames
        } else {
            Probe::NotSeen
        }))
    }

    fn moved(&self, from: &Seen, to: &Seen) -> bool {
        self.ring.verifies_displacement(
            &from.frame.image,
            &to.frame.image,
            &self.map,
            (from.at.x, from.at.y),
            (to.at.x, to.at.y),
        )
    }
}

impl Session {
    fn probe(&mut self, cfg: &MotionConfig, step: u8, counts: i32) -> Result<Probe> {
        let frame = self.guard.verification_frame()?;
        let observer = Observer {
            guard: self.guard.clone(),
            map: ScreenMap::detect(&frame.image, cfg.screen.w, cfg.screen.h),
            ring: self
                .actions
                .cfg
                .vision
                .detector
                .ring
                .clone()
                .context(msg::NO_RING)?,
        };
        ensure!(!observer.map.landscape(), msg::KEEP_UPRIGHT);
        let interval = cfg
            .interval_ms
            .map_or_else(|| "auto".to_owned(), |v| v.to_string());
        self.actions.raw(&format!("pace {step} {interval}"))?;
        let mut origin = match observer
            .locate(&frame)
            .filter(|_| frame.age() < Duration::from_millis(600))
        {
            Some(at) => Seen { frame, at },
            None => {
                // Keep the two wake reports at least one display refresh
                // apart. An idle mirror can otherwise coalesce them and
                // send no frame. The wake itself never counts as proof.
                self.actions.raw("move 5 0")?;
                std::thread::sleep(Duration::from_millis(36));
                self.actions.raw("move -5 0")?;
                match observer.settled(frame.seq, SystemTime::now(), None)? {
                    Ok(seen) => seen,
                    Err(Probe::NotSeen) if step == 10 && counts == 20 => {
                        // An icon can obscure the red contour. Only after new
                        // images arrived, try one short shift out of the way.
                        let seq = self.guard.verification_frame()?.seq;
                        self.actions.raw("move 40 0")?;
                        match observer.settled(seq, SystemTime::now(), None)? {
                            Ok(seen) => seen,
                            Err(reason) => return Ok(reason),
                        }
                    }
                    Err(reason) => return Ok(reason),
                }
            }
        };
        let mut error = 0.0_f64;
        let mut gain = [0.; 2];
        // Fixed, short probes are bounded even with an invalid
        // gain model. Move toward the interior to avoid clamping at an edge.
        for (axis, horizontal) in [true, false].into_iter().enumerate() {
            let (x, y) = if horizontal {
                (
                    if origin.at.x < cfg.screen.w * 0.5 {
                        counts
                    } else {
                        -counts
                    },
                    0,
                )
            } else {
                (
                    0,
                    if origin.at.y < cfg.screen.h * 0.5 {
                        counts
                    } else {
                        -counts
                    },
                )
            };
            self.actions.raw(&format!("move {x} {y}"))?;
            let away =
                match observer.settled(origin.frame.seq, SystemTime::now(), Some(origin.at))? {
                    Ok(seen) => seen,
                    Err(reason) => return Ok(reason),
                };
            let dx = away.at.x - origin.at.x;
            let dy = away.at.y - origin.at.y;
            if dx * x as f64 + dy * y as f64 <= 0.
                || (if horizontal { dy } else { dx }).abs() > 3.
                || !observer.moved(&origin, &away)
            {
                return Ok(Probe::NotSeen);
            }
            self.actions.raw(&format!("move {} {}", -x, -y))?;
            let back = match observer.settled(away.frame.seq, SystemTime::now(), Some(away.at))? {
                Ok(seen) => seen,
                Err(reason) => return Ok(reason),
            };
            if back.at.dist(&origin.at) > 3. || !observer.moved(&away, &back) {
                return Ok(Probe::NotSeen);
            }
            // Both legs are independently confirmed. Average the forward
            // and reverse distances to reduce pixel quantisation noise.
            let travel = if horizontal {
                (away.at.x - (origin.at.x + back.at.x) * 0.5).abs()
            } else {
                (away.at.y - (origin.at.y + back.at.y) * 0.5).abs()
            };
            gain[axis] = travel / counts as f64;
            error = error.max(
                (dx - cfg.gain_x.displacement(x, step))
                    .hypot(dy - cfg.gain_y.displacement(y, step)),
            );
            origin = back;
        }
        Ok(Probe::Measured { gain, error })
    }
}

impl Control {
    pub(super) fn is_current(&self, key: InputSession) -> bool {
        self.input_epoch() == key.input_epoch
            && (self.input_allowed)()
            && (self.latest)().is_ok_and(|(image, _, _, stream)| {
                key.stream == stream && key.dimensions == image.dimensions()
            })
    }

    // Keep rendering and emergency pause independent of the board's operation lock.
    pub fn pointer_check(&self) -> Option<Value> {
        let mut cached = self.verification.lock().unwrap();
        let (key, report) = cached.as_ref()?;
        if self.is_current(*key) {
            return Some(report.clone());
        }
        cached.take();
        None
    }

    pub(super) fn verify_pointer(
        &self,
        state: &mut State,
        epoch: u64,
        recover: bool,
    ) -> Result<Value> {
        let (image, _, _, stream) = (self.latest)()?;
        let key = InputSession {
            input_epoch: epoch,
            stream,
            dimensions: image.dimensions(),
        };
        self.refresh_status(state)?;
        let fast = state.fast;
        let session = self.admit(state, epoch, false)?;
        ensure!(session.route.is_some(), msg::LINK_PHONE);
        session
            .guard
            .begin_frames(true, session.actions.motion().cfg.screen)?;
        self.verification.lock().unwrap().take();
        self.estimate_grant.lock().unwrap().take();
        ensure!(self.is_current(key), msg::VERIFY_AGAIN);
        session.guard.verifying(true);
        let result = self.check_and_recover(session, key, recover);
        session.guard.verifying(false);
        session.reset_pointer(fast);
        let report = result?;
        ensure!(self.is_current(key), msg::VERIFY_AGAIN);
        *self.verification.lock().unwrap() = Some((key, report.clone()));
        Ok(report)
    }

    pub(super) fn recheck(&self, session: &mut Session, key: InputSession) -> Result<()> {
        let route = session.route;
        let result = session.status(self.paused(), false);
        if session.route != route {
            self.interrupt();
        }
        result?;
        ensure!(self.is_current(key), msg::DEVICE_VERIFY);
        Ok(())
    }

    fn check_and_recover(
        &self,
        session: &mut Session,
        key: InputSession,
        recover: bool,
    ) -> Result<Value> {
        let old = session.actions.motion().cfg.clone();
        if !old.calibrated && !recover {
            return Ok(json!({"verified":false,"recovered":false,"outcome":"uncalibrated"}));
        }
        let probe = session.probe(&old, 10, 20)?;
        self.recheck(session, key)?;
        // Missing visual evidence must never cause a full calibration on
        // another phone. Require both departures and both inverse returns.
        let flagged = session.actions.motion().needs_recalibration;
        let drift = matches!(probe, Probe::Measured { error, .. }
            if error > 3.0 || !old.calibrated || flagged);
        if !recover || !drift {
            return Ok(probe.report(old.calibrated, drift));
        }
        let mut candidate = old;
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        // Sample complete HID reports only. Unlike manual calibration, the
        // recovery path measures short round trips near the proven position.
        for (step, counts) in [(2, 60), (5, 40), (10, 40), (20, 20), (40, 40)] {
            let sample = session.probe(&candidate, step, counts)?;
            self.recheck(session, key)?;
            let Probe::Measured { gain, .. } = sample else {
                return Ok(
                    json!({"verified":false,"outcome":"recovery_failed","recovered":false,"failed_step":step}),
                );
            };
            xs.push((f64::from(step), gain[0]));
            ys.push((f64::from(step), gain[1]));
        }
        candidate.gain_x = GainCurve::from_points(xs);
        candidate.gain_y = GainCurve::from_points(ys);
        candidate.base_gain_x = Some(candidate.gain_x.clone());
        candidate.base_gain_y = Some(candidate.gain_y.clone());
        candidate.calibrated = true;
        candidate.calib_frame = Some(key.dimensions);
        let verified = session.probe(&candidate, 10, 20)?;
        self.recheck(session, key)?;
        let Probe::Measured { error, .. } = verified else {
            return Ok(json!({"verified":false,"outcome":"recovery_failed","recovered":false}));
        };
        if error > 3.0 {
            return Ok(
                json!({"verified":false,"outcome":"recovery_failed","recovered":false,"error_pt":error}),
            );
        }
        profile::save(&self.dir, &candidate)?;
        let mut config = session.actions.cfg.clone();
        config.tap.edge_approach = true;
        session
            .actions
            .replace_motion_profile(config, candidate, false);
        Ok(json!({"verified":true,"outcome":"recovered","recovered":true,"error_pt":error}))
    }
}
