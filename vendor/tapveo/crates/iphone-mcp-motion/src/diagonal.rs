// Modified by LumaPort: calibrated single-report, split-axis and diagonal plans.
//! LumaPort desktop only. The board splits each axis independently at ±step.
//! Acceleration can depend on the length of the resulting report vector, so
//! simply merging two independent displacements can badly overshoot a tap.
use super::*;

pub(super) struct Move {
    pub step: u8,
    pub counts: (i32, i32),
    pub predicted: Point,
}

#[derive(Clone, Copy)]
struct Leg {
    step: u8,
    count: i32,
    distance: f64,
}

impl Leg {
    fn regular(curve: &GainCurve, delta: f64) -> Option<Self> {
        let step = Motion::step_for(delta);
        let (count, distance) = curve.counts_for(delta, step);
        (count != 0).then_some(Self { step, count, distance })
    }

    fn reports(self) -> u32 {
        self.count.unsigned_abs().div_ceil(u32::from(self.step))
    }

    /// Only interpolate between measured 20- and 40-count samples. Keep fine
    /// adjustments and longer travel at their original pace.
    fn shortened(self, curve: &GainCurve, delta: f64) -> Option<Self> {
        if self.step != 20 || self.reports() <= 1
            || ![20., 40.].iter().all(|m| curve.points.iter().any(|p| p.0 == *m))
        {
            return None;
        }
        let (count, distance) = curve.counts_for(delta, 40);
        (21..=40).contains(&count.unsigned_abs()).then_some(Self { step: 40, count, distance })
    }
}

impl Motion {
    pub(super) fn interior(&self, point: Point) -> bool {
        let s = self.cfg.screen;
        (24.0..=s.w - 24.0).contains(&point.x) && (24.0..=s.h - 24.0).contains(&point.y)
    }

    /// A single calibrated report can double as a pointer wake. The caller
    /// must still observe the actual position after the ACK.
    pub(super) fn single_report(&self, from: Point, to: Point) -> Option<Move> {
        self.straight_report(from, to, 1.5, false)
    }

    /// Estimated moves have no visual correction. Keep both ends interior
    /// and include any skipped sub-point axis in the one-point error budget.
    pub(super) fn fast_single_report(&self, from: Point, to: Point) -> Option<Move> {
        if !self.interior(from) { return None; }
        self.straight_report(from, to, 1.0, false).filter(|plan| self.interior(plan.predicted))
    }

    /// If a single large report would miss, look for two reports that beat
    /// the original three or more. The board splits one command at this pace.
    pub(super) fn paired_reports(&self, from: Point, to: Point) -> Option<Move> {
        if !self.interior(from) { return None; }
        self.straight_report(from, to, 1.0, true).filter(|plan| self.interior(plan.predicted))
    }

    fn straight_report(&self, from: Point, to: Point, limit: f64, pair: bool) -> Option<Move> {
        if !self.desktop_vectors || !self.cfg.calibrated || self.needs_recalibration || !self.interior(to) {
            return None;
        }
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let horizontal = dy.abs() < 1.;
        let (d, curve) = if horizontal { (dx, &self.cfg.gain_x) }
            else if dx.abs() < 1. { (dy, &self.cfg.gain_y) }
            else { return None };
        if Self::step_for(d) != 20 { return None; }
        let baseline = Leg::regular(curve, d)?;
        let Leg { count, distance, step } = if pair {
            if baseline.reports() < 3 || ![20., 40.].iter().all(|m| curve.points.iter().any(|p| p.0 == *m)) {
                return None;
            }
            (21..=40).filter_map(|step| {
                let (count, distance) = curve.counts_for(d, step);
                let plan = Leg { count, distance, step };
                (plan.reports() == 2 && (distance - d).abs() <= (baseline.distance - d).abs() + 0.25)
                    .then_some(plan)
            }).min_by(|a, b| (a.distance - d).abs().total_cmp(&(b.distance - d).abs()))?
        } else { baseline.shortened(curve, d)? };
        let (counts, predicted) = if horizontal {
            ((count, 0), Point::new(from.x + distance, from.y))
        } else {
            ((0, count), Point::new(from.x, from.y + distance))
        };
        (predicted.dist(&to) <= self.cfg.eps_pt.min(limit))
            .then_some(Move { step, counts, predicted })
    }

    /// Fallback for the first visually verified move when a joint XY report
    /// is unsuitable. Keep X then Y and return cumulative predicted positions.
    /// Never learn calibration gains from these interpolated moves.
    pub(super) fn split_reports(&self, from: Point, to: Point) -> Option<[Move; 2]> {
        if !self.desktop_vectors || !self.cfg.calibrated || self.needs_recalibration
            || !self.interior(from) || !self.interior(to)
        {
            return None;
        }
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        if dx.abs().min(dy.abs()) < 1.0 || (Self::step_for(dx) != 20 && Self::step_for(dy) != 20) {
            return None;
        }
        let (gx, gy) = (&self.cfg.gain_x, &self.cfg.gain_y);
        let (x, y) = (Leg::regular(gx, dx)?, Leg::regular(gy, dy)?);
        let (sx, sy) = (x.shortened(gx, dx), y.shortened(gy, dy));
        // Two individually accurate reports may exceed the combined budget.
        // In that case keep one ordinary leg. Prefer fewer reports, then less error.
        [(sx, sy), (sx, Some(y)), (Some(x), sy)]
            .into_iter()
            .filter_map(|(a, b)| {
                let (a, b) = (a?, b?);
                let mid = Point::new(from.x + a.distance, from.y);
                let end = Point::new(mid.x, mid.y + b.distance);
                let error = end.dist(&to);
                if error > self.cfg.eps_pt.min(1.5) || !self.interior(end) {
                    return None;
                }
                Some((a.reports() + b.reports(), error, [
                    Move { step: a.step, counts: (a.count, 0), predicted: mid },
                    Move { step: b.step, counts: (0, b.count), predicted: end },
                ]))
            })
            .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)))
            .map(|(_, _, moves)| moves)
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
    fn split_moves_preserve_axis_order_and_reduce_reports() -> Result<()> {
        let mut phone = SimPhone::new(1., 0.02);
        let motion = model(&phone);
        let from = phone.pos;
        for (dx, dy, pace) in [
            (60., -60., (40, 40)), // both legs can use one report
            (-65., 10., (40, 10)), // short vertical adjustment is unchanged
            (10., 67., (10, 40)),
            (-60., -75., (40, 20)), // second leg needs several reports
            (60., 100., (40, 40)), // long vertical leg keeps its normal pace
        ] {
            phone.pos = from;
            let to = Point::new(from.x + dx, from.y + dy);
            assert!(motion.diagonal(from, to).is_none());
            let [x, y] = motion.split_reports(from, to).expect("split move");
            assert_eq!((x.step, y.step), pace);
            assert_eq!((x.counts.1, y.counts.0), (0, 0));
            let ordinary = Leg::regular(&motion.cfg.gain_x, dx).unwrap().reports()
                + Leg::regular(&motion.cfg.gain_y, dy).unwrap().reports();
            let actual = x.counts.0.unsigned_abs().div_ceil(u32::from(x.step))
                + y.counts.1.unsigned_abs().div_ceil(u32::from(y.step));
            assert!(actual < ordinary);
            for leg in [x, y] {
                phone.set_pace(leg.step, None)?;
                phone.move_rel(leg.counts.0, leg.counts.1)?;
                assert!(phone.pos.dist(&leg.predicted) < 1e-6);
            }
            assert!(phone.pos.dist(&to) <= 1.5);
        }
        Ok(())
    }

    #[test]
    fn a_fast_tap_can_shorten_a_leg_but_parking_and_dragging_keep_their_pace() -> Result<()> {
        let mut io = SimPhone::new(1., 0.02);
        let mut motion = model(&io);
        let from = io.pos;
        let to = Point::new(from.x + 72., from.y);
        motion.estimate_from(&mut io, from, to)?;
        assert_eq!(io.log, ["pace 40 auto", "move 40 0"]);
        assert_eq!(motion.position(), Some(io.pos));
        assert!(motion.last_observed.is_none());
        io.log.clear();
        motion.park_from(&mut io, to, from)?;
        assert_eq!(io.step, 20);
        Ok(())
    }

    #[test]
    fn two_precise_reports_can_replace_three_when_one_would_miss() -> Result<()> {
        let mut io = SimPhone::new(1., 0.02);
        let motion = model(&io);
        let from = io.pos;
        let to = Point::new(from.x - 80., from.y);
        assert!(motion.single_report(from, to).is_none());
        let pair = motion.paired_reports(from, to).unwrap();
        assert_eq!(pair.counts.0.unsigned_abs().div_ceil(u32::from(pair.step)), 2);
        io.set_pace(pair.step, None)?;
        io.move_rel(pair.counts.0, pair.counts.1)?;
        assert!(io.pos.dist(&to) <= 1.);
        assert!(io.pos.dist(&pair.predicted) < 1e-6);
        assert!(motion.paired_reports(from, Point::new(from.x + 50., from.y)).is_none());
        Ok(())
    }

    #[test]
    fn split_respects_combined_error_budget_even_if_each_leg_fits() {
        let phone = SimPhone::new(1., 0.02);
        let mut motion = model(&phone);
        let from = phone.pos;
        let to = Point::new(from.x + 68., from.y + 68.);
        // One 38-count report predicts 66.88 pt. Both together miss by 1.58 pt.
        let [x, y] = motion.split_reports(from, to).unwrap();
        assert!(matches!((x.step, y.step), (40, 20) | (20, 40)));
        assert!(y.predicted.dist(&to) <= 1.5);
        motion.cfg.eps_pt = 1.;
        assert!(motion.split_reports(from, to).is_none());
    }

    #[test]
    fn fast_straight_plan_includes_the_skipped_axis_in_its_tighter_budget() {
        let phone = SimPhone::new(1., 0.02);
        let motion = model(&phone);
        let from = phone.pos;
        let to = Point::new(from.x + 60., from.y + 0.8);
        let leg = motion.fast_single_report(from, to).unwrap();
        assert_eq!(leg.counts, (35, 0));
        assert!(leg.predicted.dist(&to) <= 1.);
        let wider = Point::new(to.x, from.y + 0.95);
        assert!(motion.single_report(from, wider).is_some());
        assert!(motion.fast_single_report(from, wider).is_none());
        let vertical = Point::new(from.x + 0.5, from.y - 72.);
        assert_eq!(motion.fast_single_report(from, vertical).unwrap().counts, (0, -40));
        assert!(motion.fast_single_report(from, Point::new(to.x, from.y + 1.)).is_none());
        assert!(motion.fast_single_report(from, Point::new(from.x + 80., from.y)).is_none());
    }

    #[test]
    fn shortcuts_require_measured_calibration_and_interior_endpoints() {
        let phone = SimPhone::new(1., 0.02);
        let from = phone.pos;
        let excluded = |m: &Motion, p: Point, dx: f64| {
            assert!(m.split_reports(p, Point::new(p.x + dx, p.y + 10.)).is_none());
            assert!(m.fast_single_report(p, Point::new(p.x + dx, p.y)).is_none());
        };
        let mut motion = model(&phone);
        excluded(&motion, Point::new(20., 80.), 60.);
        excluded(&motion, Point::new(80., 80.), -60.);
        excluded(&motion, from, 90.);
        excluded(&motion, from, 20.);
        for missing in [20., 40.] {
            let mut partial = model(&phone);
            partial.cfg.gain_x.points.retain(|p| p.0 != missing);
            excluded(&partial, from, 60.);
        }
        motion.desktop_vectors = false;
        excluded(&motion, from, 60.);
        motion.desktop_vectors = true;
        motion.needs_recalibration = true;
        excluded(&motion, from, 60.);
        motion.needs_recalibration = false;
        motion.cfg.calibrated = false;
        excluded(&motion, from, 60.);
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
