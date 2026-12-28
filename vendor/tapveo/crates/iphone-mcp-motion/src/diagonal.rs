// Modified by LumaPort: calibrated single-report and diagonal plans.
//! LumaPort desktop only. The board splits each axis independently at ±step.
//! Acceleration can depend on the length of the resulting report vector, so
//! simply merging two independent displacements can badly overshoot a tap.
use super::*;

pub(super) struct Move {
    pub step: u8,
    pub counts: (i32, i32),
    pub predicted: Point,
}

impl Motion {
    /// A short straight leg normally uses 20-count reports. Use a single
    /// calibrated report if it predicts a landing inside half the 3 pt goal.
    /// The caller must still observe the actual position after the ACK.
    pub(super) fn single_report(&self, from: Point, to: Point) -> Option<Move> {
        if !self.desktop_vectors || !self.cfg.calibrated || self.needs_recalibration {
            return None;
        }
        let s = self.cfg.screen;
        if to.x.min(to.y).min(s.w - to.x).min(s.h - to.y) < 24. {
            return None;
        }
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let horizontal = dy.abs() < 1.;
        let (d, curve) = if horizontal { (dx, &self.cfg.gain_x) }
            else if dx.abs() < 1. { (dy, &self.cfg.gain_y) }
            else { return None };
        if Self::step_for(d) != 20 || ![20., 40.].iter().all(|m| curve.points.iter().any(|p| p.0 == *m)) {
            return None;
        }
        let (count, distance) = curve.counts_for(d, 40);
        if !(21..=40).contains(&count.abs()) || curve.counts_for(d, 20).0.abs() <= 20 {
            return None;
        }
        let (counts, predicted) = if horizontal {
            ((count, 0), Point::new(from.x + distance, from.y))
        } else {
            ((0, count), Point::new(from.x, from.y + distance))
        };
        (predicted.dist(&to) <= self.cfg.eps_pt.min(1.5))
            .then_some(Move { step: 40, counts, predicted })
    }

    /// Only combine if the two acceleration models agree on a precise landing
    /// and the board submits fewer reports. Keep edge targeting, probes,
    /// calibration and approach nudges on the original one-axis path.
    pub(super) fn diagonal(&self, from: Point, to: Point) -> Option<Move> {
        if !self.desktop_vectors || !self.cfg.calibrated || self.needs_recalibration {
            return None;
        }
        let s = self.cfg.screen;
        if to.x.min(to.y).min(s.w - to.x).min(s.h - to.y) < 24. {
            return None;
        }
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        if !dx.is_finite() || !dy.is_finite() || dx.abs().min(dy.abs()) < 1. {
            return None;
        }
        let (gx, gy) = (&self.cfg.gain_x, &self.cfg.gain_y);
        let (sx, sy) = (Self::step_for(dx), Self::step_for(dy));
        // Do not accelerate a fine adjustment to the other axis' coarse pace.
        if sx != sy {
            return None;
        }
        let (ax, px) = gx.counts_for(dx, sx);
        let (ay, py) = gy.counts_for(dy, sy);
        // 28*sqrt(2) stays inside the 40-count calibration sample.
        let step = sx.min(28);
        let (cx, ux) = gx.counts_for(dx, step);
        let (cy, uy) = gy.counts_for(dy, step);
        let reports = |n: i32, cap: u8| n.unsigned_abs().div_ceil(cap as u32);
        let joint = reports(cx, step).max(reports(cy, step));
        if cx == 0
            || cy == 0
            || ax == 0
            || ay == 0
            || joint > 48
            || joint >= reports(ax, sx) + reports(ay, sy)
        {
            return None;
        }
        let (mut x, mut y) = (cx, cy);
        let mut predicted = from;
        for _ in 0..joint {
            let limit = step as i32;
            let (a, b) = (x.clamp(-limit, limit), y.clamp(-limit, limit));
            x -= a;
            y -= b;
            let magnitude = ((a * a + b * b) as f64).sqrt();
            for curve in [gx, gy] {
                if curve.points.len() > 1 && curve.points.last()?.0 < magnitude {
                    return None;
                }
            }
            predicted.x += a as f64 * gx.gain(magnitude);
            predicted.y += b as f64 * gy.gain(magnitude);
        }
        let baseline = Point::new(from.x + px, from.y + py);
        let independent = Point::new(from.x + ux, from.y + uy);
        let max_error = (baseline.dist(&to) + 0.25).min(1.);
        (predicted.dist(&independent) <= 0.35
            && predicted.dist(&to) <= max_error
            && independent.dist(&to) <= max_error)
            .then_some(Move {
                step,
                counts: (cx, cy),
                predicted,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimPhone;

    fn model(phone: &SimPhone) -> Motion {
        let curve = GainCurve::from_points(
            [1., 2., 5., 10., 20., 40.]
                .into_iter()
                .map(|m| (m, phone.gain(m)))
                .collect(),
        );
        let mut motion = Motion::new(MotionConfig {
            calibrated: true,
            gain_x: curve.clone(),
            gain_y: curve,
            ..Default::default()
        });
        motion.desktop_vectors = true;
        motion
    }

    #[test]
    fn requires_calibration_interior_targets_and_matching_models() {
        let from = Point::new(60., 80.);
        let to = Point::new(200., 220.);
        let mut motion = model(&SimPhone::new(1., 0.));
        assert!(motion.diagonal(from, to).is_some());
        assert!(motion.diagonal(from, Point::new(10., 380.)).is_none());
        motion.cfg.calibrated = false;
        assert!(motion.diagonal(from, to).is_none());
        assert!(model(&SimPhone::new(1., 0.025))
            .diagonal(from, to)
            .is_none());
    }

    #[test]
    fn matches_firmware_splitting_for_flat_and_accelerating_curves() -> Result<()> {
        let mut combined = 0;
        let mut separate = 0;
        for accel in [0., 0.001, 0.004, 0.012, 0.03] {
            let mut phone = SimPhone::new(0.86, accel);
            let motion = model(&phone);
            for i in 1..=1000 {
                let goal = Point::new(30. + (i * 137 % 366) as f64, 30. + (i * 89 % 870) as f64);
                let Some(plan) = motion.diagonal(phone.pos, goal) else {
                    phone.pos = goal;
                    separate += 1;
                    continue;
                };
                combined += 1;
                phone.set_pace(plan.step, None)?;
                phone.move_rel(plan.counts.0, plan.counts.1)?;
                assert!(phone.pos.dist(&plan.predicted) < 1e-6);
                assert!(phone.pos.dist(&goal) <= 1.);
            }
        }
        assert!(combined > 500 && separate > 500);
        Ok(())
    }
}
