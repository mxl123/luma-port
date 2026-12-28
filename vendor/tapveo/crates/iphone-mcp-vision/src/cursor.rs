// Modified by LumaPort: partial legacy settings and single-pass live ring diagnostics.
//! AssistiveTouch pointer detection.
//!
//! The pointer is a translucent grey disc (size set in AssistiveTouch > Pointer Style). We match
//! a zero-mean disc/annulus template with normalised cross-correlation (NCC) on a downscaled
//! grey image, then refine at full resolution. Two optional priors make it robust:
//! * `prev` frame: only places that changed are candidates (the pointer moved; static round
//!   icons do not), so take a frame before and after a small move;
//! * `hint`: the predicted position from motion; search a window around it first.

use image::RgbImage;

use crate::geometry::ScreenMap;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CursorDetector {
    /// Pointer diameter in points (measured on an iPhone 16 Plus mirror: ≈17 pt).
    pub diameter_pt: f64,
    /// Minimum |NCC| to accept a detection.
    pub min_score: f32,
    /// Half-size of the search window around a hint, in points.
    pub search_radius_pt: f64,
    /// Grey-level change (0–255) counted as "moved" when a previous frame is given.
    pub diff_threshold: f32,
    /// Minimum directional consistency (0–1) of the disc contrast, see `isotropy`.
    /// Used when a motion prior exists (diff mask or hint window).
    pub min_isotropy: f32,
    /// Used for a blind whole-frame search.
    pub min_isotropy_global: f32,
    /// Rectangles `[x0, y0, x1, y1]` in points where grey-disc candidates are ignored, e.g. the
    /// AssistiveTouch menu button (a big grey disc that looks like the pointer). Empty by default.
    #[serde(default)]
    pub exclude_pt: Vec<[f64; 4]>,
    /// With a hint, discount a candidate's score by `1/(1+(d/hint_scale_pt)^2)` (d = distance to
    /// the hint) when picking the best one, so a mediocre match where the pointer is expected beats
    /// a strong look-alike far away. 0 = off. 80 works on a real home screen (hover highlights).
    #[serde(default)]
    pub hint_scale_pt: f64,
    /// Colour-ring mode (a coloured pointer border, see [`crate::ring::RingColor`]). When set,
    /// only rings are accepted; grey-disc exclusions do not apply.
    #[serde(default)]
    pub ring: Option<crate::ring::RingColor>,
}

fn pick_hit(hits: &[crate::ring::RingHit], map: &ScreenMap, hint: Option<(f64, f64)>) -> Option<Detection> {
    // Several rings (should not happen): prefer the one nearest the hint.
    let pick = match hint {
        Some((hx, hy)) => hits.iter().min_by(|a, b| {
            let d = |h: &crate::ring::RingHit| {
                let (x, y) = map.px_to_pt(h.x_px, h.y_px);
                (x - hx).powi(2) + (y - hy).powi(2)
            };
            d(a).total_cmp(&d(b))
        }),
        None => hits.first(),
    }?;
    let (x_pt, y_pt) = map.px_to_pt(pick.x_px, pick.y_px);
    Some(Detection { x_px: pick.x_px, y_px: pick.y_px, x_pt, y_pt, score: pick.score, requires_motion_verification: pick.requires_motion_verification })
}

impl Default for CursorDetector {
    fn default() -> Self {
        Self { diameter_pt: 17.0, min_score: 0.45, search_radius_pt: 120.0, diff_threshold: 10.0, min_isotropy: -0.5, min_isotropy_global: 0.35, exclude_pt: Vec::new(), hint_scale_pt: 0.0, ring: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Detection {
    pub x_px: f64,
    pub y_px: f64,
    pub x_pt: f64,
    pub y_pt: f64,
    pub score: f32,
    pub requires_motion_verification: bool,
}

struct Gray {
    w: usize,
    h: usize,
    v: Vec<f32>,
}

impl Gray {
    fn from_rgb(img: &RgbImage, k: usize) -> Self {
        let (w, h) = (img.width() as usize / k, img.height() as usize / k);
        let mut v = vec![0f32; w * h];
        let raw = img.as_raw();
        let iw = img.width() as usize;
        let norm = 1.0 / (k * k) as f32;
        for y in 0..h {
            for x in 0..w {
                let mut s = 0f32;
                for yy in y * k..y * k + k {
                    let row = yy * iw;
                    for xx in x * k..x * k + k {
                        let i = (row + xx) * 3;
                        s += 0.299 * raw[i] as f32 + 0.587 * raw[i + 1] as f32 + 0.114 * raw[i + 2] as f32;
                    }
                }
                v[y * w + x] = s * norm;
            }
        }
        Self { w, h, v }
    }
    #[inline]
    fn at(&self, x: usize, y: usize) -> f32 {
        self.v[y * self.w + x]
    }
}

struct Template {
    /// (dx, dy, weight)
    taps: Vec<(i32, i32, f32)>,
    norm: f32,
    reach: i32,
}

impl Template {
    fn new(r: f64) -> Self {
        let outer = 1.6 * r;
        let reach = outer.ceil() as i32;
        let (mut ins, mut outs) = (vec![], vec![]);
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let d = ((dx * dx + dy * dy) as f64).sqrt();
                if d <= r * 0.9 {
                    ins.push((dx, dy));
                } else if d >= r * 1.1 && d <= outer {
                    outs.push((dx, dy));
                }
            }
        }
        let (wi, wo) = (1.0 / ins.len().max(1) as f32, -1.0 / outs.len().max(1) as f32);
        let mut taps: Vec<_> = ins.into_iter().map(|(x, y)| (x, y, wi)).collect();
        taps.extend(outs.into_iter().map(|(x, y)| (x, y, wo)));
        let norm = taps.iter().map(|t| t.2 * t.2).sum::<f32>().sqrt();
        Self { taps, norm, reach }
    }

    /// Signed NCC at (cx, cy); caller guarantees the template fits.
    fn ncc(&self, g: &Gray, cx: usize, cy: usize) -> f32 {
        let (mut num, mut s, mut s2) = (0f32, 0f32, 0f32);
        for &(dx, dy, w) in &self.taps {
            let p = g.at((cx as i32 + dx) as usize, (cy as i32 + dy) as usize);
            num += w * p;
            s += p;
            s2 += p * p;
        }
        let n = self.taps.len() as f32;
        let var = (s2 - s * s / n).max(0.0);
        if var < n * 4.0 {
            return 0.0; // flat patch: nothing there
        }
        num / (var.sqrt() * self.norm)
    }
}

impl CursorDetector {
    /// Find the pointer. `hint` is the expected position in points; if nothing is found near
    /// it, the whole frame is searched.
    pub fn detect(&self, img: &RgbImage, map: &ScreenMap, hint: Option<(f64, f64)>, prev: Option<&RgbImage>) -> Option<Detection> {
        self.detect_opts(img, map, hint, prev, true)
    }

    /// Ring mode only: detect and also report why candidates were rejected. In grey-disc mode this
    /// is plain [`detect`](Self::detect) without diagnostics.
    pub fn detect_diag(&self, img: &RgbImage, map: &ScreenMap, hint: Option<(f64, f64)>) -> (Option<Detection>, Option<crate::ring::RingDiag>) {
        let Some(ring) = &self.ring else { return (self.detect(img, map, hint, None), None) };
        let (hits, diag) = ring.find_all_diag(img, map, &[]);
        (pick_hit(&hits, map, hint), Some(diag))
    }

    /// Live tracking without a prior image. The flag only describes a single complete
    /// ring in the whole frame, before any hint-based ranking. A miss includes its
    /// diagnostics from this same search. Grey-disc tracking stays local with a hint.
    pub fn detect_live(
        &self,
        img: &RgbImage,
        map: &ScreenMap,
        hint: Option<(f64, f64)>,
    ) -> (Option<Detection>, bool, Option<crate::ring::RingDiag>) {
        let Some(ring) = &self.ring else {
            return (self.detect_opts(img, map, hint, None, hint.is_none()), false, None);
        };
        let (hits, diag) = ring.find_all_diag(img, map, &[]);
        let unique = matches!(hits.as_slice(), [hit] if hit.ordinary);
        (pick_hit(&hits, map, hint), unique, Some(diag))
    }

    /// Local re-detect used after the strict detector lost the pointer: relaxed colour/shape
    /// limits, but only rings whose centre lies within `radius_pt` of the predicted `hint`.
    /// `None` without ring mode (the grey-disc matcher has its own windowed search).
    pub fn detect_relaxed_near(&self, img: &RgbImage, map: &ScreenMap, hint: (f64, f64), radius_pt: f64) -> Option<Detection> {
        let ring = self.ring.as_ref()?.relaxed();
        let hits: Vec<_> = ring
            .find_all(img, map, &[])
            .into_iter()
            .filter(|h| {
                let (x, y) = map.px_to_pt(h.x_px, h.y_px);
                ((x - hint.0).powi(2) + (y - hint.1).powi(2)).sqrt() <= radius_pt
            })
            .collect();
        pick_hit(&hits, map, Some(hint))
    }

    /// Like [`detect`](Self::detect); `global_fallback = false` searches only the hint window.
    pub fn detect_opts(
        &self,
        img: &RgbImage,
        map: &ScreenMap,
        hint: Option<(f64, f64)>,
        prev: Option<&RgbImage>,
        global_fallback: bool,
    ) -> Option<Detection> {
        if let Some(ring) = &self.ring {
            let mut hits = ring.find_all(img, map, &[]);
            // If multiple ring-like candidates exist and a previous frame is available,
            // prefer candidates whose pixels actually changed (the moving pointer vs static icons).
            if hits.len() > 1 {
                if let Some(prev_img) = prev.filter(|p| p.dimensions() == img.dimensions()) {
                    let (iw, ih) = (img.width() as i32, img.height() as i32);
                    let moved: Vec<_> = hits
                        .iter()
                        .copied()
                        .filter(|h| {
                            let r = (h.outer_radius_px.ceil() as i32).clamp(4, 48);
                            let cx = h.x_px.round() as i32;
                            let cy = h.y_px.round() as i32;
                            let mut changed = 0usize;
                            for y in (cy - r).max(0)..=(cy + r).min(ih - 1) {
                                for x in (cx - r).max(0)..=(cx + r).min(iw - 1) {
                                    let a = img.get_pixel(x as u32, y as u32);
                                    let b = prev_img.get_pixel(x as u32, y as u32);
                                    if a[0].abs_diff(b[0]) > 24
                                        || a[1].abs_diff(b[1]) > 24
                                        || a[2].abs_diff(b[2]) > 24
                                    {
                                        changed += 1;
                                        if changed >= 12 {
                                            return true;
                                        }
                                    }
                                }
                            }
                            false
                        })
                        .collect();
                    if !moved.is_empty() {
                        hits = moved;
                    }
                }
            }
            if hits.is_empty() {
                log::debug!("no colour ring found");
            }
            return pick_hit(&hits, map, hint);
        }
        let r_px = (self.diameter_pt / 2.0 * map.px_per_pt()).max(2.0);
        let k = ((r_px / 5.0).floor() as usize).max(1);
        let g = Gray::from_rgb(img, k);
        let gp = prev.filter(|p| p.dimensions() == img.dimensions()).map(|p| Gray::from_rgb(p, k));
        let t = Template::new(r_px / k as f64);

        // Candidate mask from the frame difference (dilated by the template reach).
        let moved: Option<Vec<bool>> = gp.as_ref().map(|gp| {
            let changed: Vec<bool> = g.v.iter().zip(&gp.v).map(|(a, b)| (a - b).abs() > self.diff_threshold).collect();
            dilate(&changed, g.w, g.h, (r_px / k as f64).ceil() as usize)
        });

        let window = hint.map(|(x, y)| {
            let (px, py) = map.pt_to_px(x, y);
            let rr = self.search_radius_pt * map.px_per_pt() / k as f64;
            let (cx, cy) = (px / k as f64, py / k as f64);
            ((cx - rr).max(0.0) as usize, (cy - rr).max(0.0) as usize, (cx + rr) as usize, (cy + rr) as usize)
        });

        let search = |win: Option<(usize, usize, usize, usize)>| -> Option<(usize, usize, f32)> {
            let reach = t.reach as usize;
            if g.w <= 2 * reach || g.h <= 2 * reach {
                return None;
            }
            let (mut x0, mut y0, mut x1, mut y1) = (reach, reach, g.w - reach - 1, g.h - reach - 1);
            if let Some((a, b, c, d)) = win {
                x0 = x0.max(a);
                y0 = y0.max(b);
                x1 = x1.min(c);
                y1 = y1.min(d);
            }
            // With a hint, rank candidates by score discounted with the distance from it: a mediocre
            // match where the pointer is expected beats a strong look-alike far away (hover
            // highlights, icons). The raw score still has to pass `min_score`.
            let hint_px = hint.map(|(x, y)| {
                let (px, py) = map.pt_to_px(x, y);
                (px / k as f64, py / k as f64)
            });
            let scale = self.hint_scale_pt.max(1e-6) * map.px_per_pt() / k as f64;
            let mut best: Option<(usize, usize, f32)> = None;
            let mut best_rank = 0f32;
            for cy in y0..=y1.max(y0) {
                for cx in x0..=x1.max(x0) {
                    if cx > x1 || cy > y1 {
                        continue;
                    }
                    if !self.exclude_pt.is_empty() {
                        let (xp, yp) = map.px_to_pt((cx * k) as f64, (cy * k) as f64);
                        if self.exclude_pt.iter().any(|r| xp >= r[0] && xp <= r[2] && yp >= r[1] && yp <= r[3]) {
                            continue;
                        }
                    }
                    if let Some(m) = &moved {
                        if !m[cy * g.w + cx] {
                            continue;
                        }
                    }
                    let s = t.ncc(&g, cx, cy).abs();
                    let rank = match (hint_px, win) {
                        (Some((hx, hy)), Some(_)) if self.hint_scale_pt > 0.0 => {
                            let d2 = ((cx as f64 - hx).powi(2) + (cy as f64 - hy).powi(2)) / (scale * scale);
                            s / (1.0 + d2 as f32)
                        }
                        _ => s,
                    };
                    if best.is_none() || rank > best_rank {
                        if s >= self.min_score {
                            best = Some((cx, cy, s));
                            best_rank = rank;
                        }
                    }
                }
            }
            best
        };

        let mut best = search(window).filter(|b| b.2 >= self.min_score);
        // With a motion prior (diff mask or hint window) a modest shape check suffices; a blind
        // whole-frame search must be stricter, UI corners can look disc-like to the NCC.
        let mut prior = moved.is_some() || window.is_some();
        if best.is_none() && window.is_some() && global_fallback {
            best = search(None).filter(|b| b.2 >= self.min_score);
            prior = moved.is_some();
        }
        let (cx, cy, score) = best?;

        // Refine at full resolution around the coarse hit.
        let (fx, fy) = if k > 1 {
            let gf = Gray::from_rgb(img, 1);
            let tf = Template::new(r_px);
            let reach = tf.reach as i64;
            let (bx, by) = ((cx * k + k / 2) as i64, (cy * k + k / 2) as i64);
            // The NCC peak is a small plateau; take the centroid of its top part (sub-pixel,
            // and not pulled to one side by background texture).
            let span = 2 * k as i64 + 2;
            let mut scores = Vec::new();
            for y in by - span..=by + span {
                for x in bx - span..=bx + span {
                    if x < reach || y < reach || x >= gf.w as i64 - reach || y >= gf.h as i64 - reach {
                        continue;
                    }
                    scores.push((x, y, tf.ncc(&gf, x as usize, y as usize).abs()));
                }
            }
            let max = scores.iter().map(|s| s.2).fold(0f32, f32::max);
            let (mut sx, mut sy, mut sw) = (0f64, 0f64, 0f64);
            for &(x, y, s) in &scores {
                if s >= max * 0.97 {
                    let w = (s - max * 0.97) as f64 + 1e-6;
                    sx += x as f64 * w;
                    sy += y as f64 * w;
                    sw += w;
                }
            }
            let bestf = if sw > 0.0 { (sx / sw, sy / sw) } else { (bx as f64, by as f64) };
            (bestf.0 + 0.5, bestf.1 + 0.5)
        } else {
            (cx as f64 + 0.5, cy as f64 + 0.5)
        };
        // Shape check: a disc differs from its surroundings in *every* direction; corners of
        // rectangles and text strokes only in some.
        let gf = Gray::from_rgb(img, 1);
        let iso = isotropy(&gf, fx - 0.5, fy - 0.5, r_px);
        let need = if prior { self.min_isotropy } else { self.min_isotropy_global };
        if iso < need {
            log::debug!("rejecting candidate at ({fx:.0},{fy:.0}) score {score:.2}: isotropy {iso:.2}");
            return None;
        }
        let (x_pt, y_pt) = map.px_to_pt(fx, fy);
        Some(Detection { x_px: fx, y_px: fy, x_pt, y_pt, score, requires_motion_verification: false })
    }
}

/// Contrast (inner disc minus surrounding ring) in 8 angular sectors. Returns
/// min/mean of the sector contrasts after aligning them to the overall sign; ≤ 0 if any
/// sector disagrees in sign. 1.0 = perfectly round blob.
fn isotropy(g: &Gray, cx: f64, cy: f64, r: f64) -> f32 {
    let mut sums = [[0f64; 2]; 8];
    let mut cnts = [[0u32; 2]; 8];
    let reach = (1.6 * r).ceil() as i64;
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let (x, y) = (cx.round() as i64 + dx, cy.round() as i64 + dy);
            if x < 0 || y < 0 || x >= g.w as i64 || y >= g.h as i64 {
                continue;
            }
            let (fx, fy) = (x as f64 - cx, y as f64 - cy);
            let d = (fx * fx + fy * fy).sqrt();
            let band = if d <= 0.85 * r && d >= 0.3 * r {
                0
            } else if d >= 1.15 * r && d <= 1.6 * r {
                1
            } else {
                continue;
            };
            let a = fy.atan2(fx) + std::f64::consts::PI;
            let s = ((a / (2.0 * std::f64::consts::PI) * 8.0) as usize).min(7);
            sums[s][band] += g.at(x as usize, y as usize) as f64;
            cnts[s][band] += 1;
        }
    }
    let mut c = Vec::with_capacity(8);
    for s in 0..8 {
        if cnts[s][0] == 0 || cnts[s][1] == 0 {
            return 0.0; // sector outside the frame: cannot verify
        }
        c.push(sums[s][0] / cnts[s][0] as f64 - sums[s][1] / cnts[s][1] as f64);
    }
    let mean: f64 = c.iter().sum::<f64>() / 8.0;
    if mean.abs() < 1.0 {
        return 0.0;
    }
    let min = c.iter().map(|v| v / mean).fold(f64::INFINITY, f64::min);
    min as f32
}

/// Box dilation of a boolean mask (separable).
fn dilate(m: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let mut tmp = vec![false; m.len()];
    for y in 0..h {
        let mut last: Option<usize> = None;
        // forward/backward pass: distance to nearest set pixel in the row
        for x in 0..w {
            if m[y * w + x] {
                last = Some(x);
            }
            if last.is_some_and(|l| x - l <= r) {
                tmp[y * w + x] = true;
            }
        }
        let mut next: Option<usize> = None;
        for x in (0..w).rev() {
            if m[y * w + x] {
                next = Some(x);
            }
            if next.is_some_and(|n| n - x <= r) {
                tmp[y * w + x] = true;
            }
        }
    }
    let mut out = vec![false; m.len()];
    for x in 0..w {
        let mut last: Option<usize> = None;
        for y in 0..h {
            if tmp[y * w + x] {
                last = Some(y);
            }
            if last.is_some_and(|l| y - l <= r) {
                out[y * w + x] = true;
            }
        }
        let mut next: Option<usize> = None;
        for y in (0..h).rev() {
            if tmp[y * w + x] {
                next = Some(y);
            }
            if next.is_some_and(|n| n - y <= r) {
                out[y * w + x] = true;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::{background, draw_disc, draw_pointer};

    const W: u32 = 860; // 2 px per pt, like a 430×932 pt phone mirrored at ~860×1864
    const H: u32 = 1864;

    fn map(img: &RgbImage) -> ScreenMap {
        ScreenMap::full(img, 430.0, 932.0)
    }

    #[test]
    fn finds_pointer_on_ui_background() {
        let det = CursorDetector { diameter_pt: 22.0, ..CursorDetector::default() }; // synthetic pointer size
        for (seed, (x, y)) in [(1u64, (215.0, 466.0)), (2, (40.0, 60.0)), (3, (400.0, 900.0)), (4, (123.4, 777.7))] {
            let mut img = background(W, H, seed);
            draw_pointer(&mut img, x * 2.0, y * 2.0, 22.0);
            let d = det.detect(&img, &map(&img), None, None).expect("found");
            let err = ((d.x_pt - x).powi(2) + (d.y_pt - y).powi(2)).sqrt();
            eprintln!("seed {seed}: err {err:.2} pt score {:.2}", d.score);
            assert!(err < 2.0, "seed {seed}: want ({x},{y}) got ({:.1},{:.1}) score {:.2}", d.x_pt, d.y_pt, d.score);
        }
    }

    #[test]
    fn frame_difference_ignores_static_round_icons() {
        let det = CursorDetector { diameter_pt: 22.0, ..CursorDetector::default() }; // synthetic pointer size
        let mut base = background(W, H, 7);
        // A static round, grey, pointer-sized icon (a distractor that looks like the pointer).
        draw_disc(&mut base, 300.0, 300.0, 22.0, [90.0, 90.0, 90.0], 0.8, None);
        let mut before = base.clone();
        draw_pointer(&mut before, 600.0, 1400.0, 22.0);
        let mut after = base.clone();
        draw_pointer(&mut after, 640.0, 1400.0, 22.0);
        let d = det.detect(&after, &map(&after), None, Some(&before)).expect("found");
        assert!((d.x_px - 640.0).abs() < 3.0 && (d.y_px - 1400.0).abs() < 3.0, "{d:?}");
    }

    #[test]
    fn hint_window_prefers_nearby_match() {
        let det = CursorDetector { diameter_pt: 22.0, ..CursorDetector::default() }; // synthetic pointer size
        let mut img = background(W, H, 9);
        draw_disc(&mut img, 200.0, 200.0, 22.0, [110.0, 110.0, 110.0], 0.55, Some(([60.0, 60.0, 60.0], 0.5)));
        draw_pointer(&mut img, 700.0, 1600.0, 22.0);
        let d = det.detect(&img, &map(&img), Some((350.0, 800.0)), None).expect("found");
        assert!((d.x_pt - 350.0).abs() < 2.0 && (d.y_pt - 800.0).abs() < 2.0, "{d:?}");
    }

    #[test]
    fn rectangle_corners_are_not_pointers() {
        let det = CursorDetector { diameter_pt: 22.0, ..CursorDetector::default() }; // synthetic pointer size
        for seed in 1..=12u64 {
            let img = background(W, H, seed);
            if let Some(d) = det.detect(&img, &map(&img), None, None) {
                panic!("seed {seed}: false detection {d:?}");
            }
        }
    }

    #[test]
    fn no_pointer_no_detection() {
        let det = CursorDetector { diameter_pt: 22.0, ..CursorDetector::default() }; // synthetic pointer size
        let img = RgbImage::from_pixel(W, H, image::Rgb([240, 240, 240]));
        assert!(det.detect(&img, &map(&img), None, None).is_none());
    }

    #[test]
    fn ring_inside_grey_disc_exclusion_is_detected() {
        // Reuse the real Calculator ring fixture from the ring detector tests.
        let img = image::load_from_memory(include_bytes!("../tests/data/calc_ring.png")).unwrap().to_rgb8();
        let map = ScreenMap::full(&img, img.width() as f64 / 1.158, img.height() as f64 / 1.158);
        let (x, y) = map.px_to_pt(244.0, 131.0);
        let det = CursorDetector {
            ring: Some(crate::ring::RingColor::default()),
            exclude_pt: vec![[x - 5.0, y - 5.0, x + 5.0, y + 5.0]],
            ..Default::default()
        };
        let d = det.detect(&img, &map, None, None).expect("ring inside grey-disc exclusion");
        assert!((d.x_px - 244.0).abs() < 2.0 && (d.y_px - 131.0).abs() < 2.0, "{d:?}");
    }

    #[test]
    fn ring_mode_rejects_a_detectable_grey_pointer() {
        let mut img = RgbImage::from_pixel(200, 200, image::Rgb([240, 240, 240]));
        draw_pointer(&mut img, 100.0, 100.0, 22.0);
        let map = ScreenMap::full(&img, 100.0, 100.0);
        let mut det = CursorDetector { diameter_pt: 22.0, ..Default::default() };
        let d = det.detect(&img, &map, None, None).expect("ordinary grey-pointer mode");
        assert!((d.x_pt - 50.0).abs() < 2.0 && (d.y_pt - 50.0).abs() < 2.0, "{d:?}");
        let hint = Some((50.0, 50.0));
        let (hit, unique, diag) = det.detect_live(&img, &map, hint);
        assert_eq!(hit, det.detect_opts(&img, &map, hint, None, false));
        assert!(!unique && diag.is_none());

        det.ring = Some(crate::ring::RingColor::default());
        assert!(det.detect(&img, &map, None, None).is_none());
    }
}
