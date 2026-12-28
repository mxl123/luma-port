// Modified by LumaPort: prefilter colours, split merged rings and verify their motion.
//! Colour-ring pointer detection.
//!
//! With iOS *Settings > Accessibility > Pointer Control > Color* (a coloured border) and a larger
//! pointer, the AssistiveTouch pointer is a saturated ring (measured: red, ≈42 pt outer diameter,
//! ≈3 pt thick, H≈338°–17°, S≥0.6, V 0.38–0.88). Grey-disc template matching is unreliable over
//! dark keys; a saturated ring is not. The steps: threshold HSV → connected components (8-connected,
//! bridged over small JPEG gaps) → keep roughly circular, ring-shaped components of the expected
//! size → centre of the bounding box.

use image::RgbImage;
use std::ops::Range;

use crate::geometry::ScreenMap;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RingColor {
    /// Hue range in degrees `[from, to]`, wrapping through 0 when `from > to` (red: 335 → 20).
    pub hue_deg: [f64; 2],
    /// Minimum saturation (0–1) and value (0–1) of a border pixel.
    pub min_sat: f64,
    pub min_val: f64,
    /// Outer diameter of the ring in points, and the accepted relative deviation.
    pub outer_diameter_pt: f64,
    /// Ring thickness in points (measured ≈3). Used for clipped-ring fitting and as a
    /// bounded thickness prior when recovering rings connected to coloured background.
    pub thickness_pt: f64,
    pub size_tol: f64,
    /// Minimum ring circularity score (1 - radial std / mean radius) in 0–1.
    pub min_circularity: f64,
}

impl Default for RingColor {
    fn default() -> Self {
        Self { hue_deg: [335.0, 20.0], min_sat: 0.55, min_val: 0.3, outer_diameter_pt: 42.0, thickness_pt: 3.0, size_tol: 0.35, min_circularity: 0.8 }
    }
}

/// A found ring: centre in frame pixels and a 0–1 score.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingHit {
    pub x_px: f64,
    pub y_px: f64,
    pub score: f32,
    /// Interior, directly measured ring with support all around the centre. Snapped
    /// outlines, edge fits and recovered annuli never qualify for early arrival.
    pub ordinary: bool,
    /// Background-recovered shape: never press without active motion verification.
    pub requires_motion_verification: bool,
    /// Measured outer radius, used only for active differential evidence.
    pub outer_radius_px: f64,
    /// The ring is cut off by the screen edge; the centre comes from an arc fit with the radius
    /// fixed to the known ring size instead of the bounding box.
    pub clipped: bool,
}

fn hue_sat_val(p: &image::Rgb<u8>) -> (f64, f64, f64) {
    let (r, g, b) = (p[0] as f64 / 255.0, p[1] as f64 / 255.0, p[2] as f64 / 255.0);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let h = if d <= 1e-9 {
        0.0
    } else if mx == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, if mx <= 1e-9 { 0.0 } else { d / mx }, mx)
}

/// Cheap necessary conditions. The original HSV calculation decides acceptance,
/// including exact threshold ties and custom hue ranges.
struct ColourFilter<'a> {
    ring: &'a RingColor,
    red_only: bool,
    min_value: u8,
    min_chroma: [u8; 256],
}

impl<'a> ColourFilter<'a> {
    fn new(ring: &'a RingColor) -> Self {
        let [lo, hi] = ring.hue_deg;
        Self {
            ring,
            // Every hue in 300°..360° or 0°..60° has red as a maximal channel.
            red_only: lo >= 300.0 && hi <= 60.0,
            min_value: (ring.min_val * 255.0).floor() as u8,
            // Round down so a borderline pixel still reaches the precise HSV comparison.
            min_chroma: std::array::from_fn(|v| (v as f64 * ring.min_sat).floor() as u8),
        }
    }

    #[inline]
    fn matches(&self, &[r, g, b]: &[u8; 3]) -> bool {
        let max = r.max(g).max(b);
        if max < self.min_value || (self.red_only && r != max)
            || max - r.min(g).min(b) < self.min_chroma[max as usize]
        {
            return false;
        }
        let (h, s, v) = hue_sat_val(&image::Rgb([r, g, b]));
        s >= self.ring.min_sat && v >= self.ring.min_val && self.ring.hue_ok(h)
    }
}

/// Why a connected component was not accepted as the pointer ring.
#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(test, derive(PartialEq))]
pub struct Reject {
    pub reason: &'static str,
    /// Bounding-box centre and size in points.
    pub x_pt: f64,
    pub y_pt: f64,
    pub w_pt: f64,
    pub h_pt: f64,
    pub n_px: usize,
    /// Measured values behind the verdict (e.g. `rim=0.62 circ=0.71`).
    pub note: String,
}

/// Diagnostics of one ring search: what was in the mask and why candidates were dropped.
/// Only filled by [`RingColor::find_all_diag`]; the normal path does not pay for it.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[cfg_attr(test, derive(PartialEq))]
pub struct RingDiag {
    /// Pixels passing the hue/saturation/value test.
    pub mask_px: usize,
    /// Connected components with at least 20 mask pixels.
    pub components: usize,
    /// Components below 20 pixels (JPEG specks, text anti-aliasing).
    pub tiny: usize,
    pub accepted: usize,
    pub reason_counts: std::collections::BTreeMap<&'static str, usize>,
    /// The largest rejected components (at most 6), biggest first.
    pub rejects: Vec<Reject>,
}

impl RingDiag {
    fn reject(&mut self, r: Reject) {
        *self.reason_counts.entry(r.reason).or_default() += 1;
        self.rejects.push(r);
        self.rejects.sort_by(|a, b| b.n_px.cmp(&a.n_px));
        self.rejects.truncate(6);
    }

    /// One-word explanation for logs and tool results.
    pub fn verdict(&self) -> String {
        if self.accepted > 0 {
            return "found".into();
        }
        if self.mask_px == 0 {
            return "no_ring_coloured_pixels".into();
        }
        if self.components == 0 {
            return "only_tiny_specks".into();
        }
        let top = self.reason_counts.iter().max_by_key(|(_, n)| **n).map(|(r, _)| *r).unwrap_or("none");
        format!("rejected:{top}")
    }
}

impl RingColor {
    /// A looser copy for a *local* re-detect around a predicted position, where the prior makes
    /// false positives unlikely: lower saturation/value floors, wider size and roundness limits.
    pub fn relaxed(&self) -> RingColor {
        RingColor {
            min_sat: self.min_sat * 0.75,
            min_val: self.min_val * 0.8,
            size_tol: (self.size_tol + 0.25).min(0.8),
            min_circularity: (self.min_circularity - 0.15).max(0.5),
            ..self.clone()
        }
    }

    fn hue_ok(&self, h: f64) -> bool {
        let [a, b] = self.hue_deg;
        if a <= b {
            h >= a && h <= b
        } else {
            h >= a || h <= b
        }
    }

    /// All ring candidates (best score first), excluding those whose centre lies in an
    /// `exclude_pt` rectangle.
    pub fn find_all(&self, img: &RgbImage, map: &ScreenMap, exclude_pt: &[[f64; 4]]) -> Vec<RingHit> {
        self.find_impl(img, map, exclude_pt, None)
    }

    /// Like [`find_all`](Self::find_all), also reporting why components were rejected.
    pub fn find_all_diag(&self, img: &RgbImage, map: &ScreenMap, exclude_pt: &[[f64; 4]]) -> (Vec<RingHit>, RingDiag) {
        let mut d = RingDiag::default();
        let hits = self.find_impl(img, map, exclude_pt, Some(&mut d));
        d.accepted = hits.len();
        (hits, d)
    }

    fn find_impl(&self, img: &RgbImage, map: &ScreenMap, exclude_pt: &[[f64; 4]], mut diag: Option<&mut RingDiag>) -> Vec<RingHit> {
        let (w, h) = (img.width() as usize, img.height() as usize);
        if w == 0 || h == 0 { return Vec::new(); }
        let mut mask = vec![false; w * h];
        // Half-open bounds of the original colour pixels. Empty rows stay w..0.
        let mut spans = vec![w..0; h];
        let filter = ColourFilter::new(self);
        let mut mask_px = 0usize;
        let pixels = img.as_raw().as_chunks::<3>().0;
        for ((row, colours), span) in mask.chunks_exact_mut(w).zip(pixels.chunks_exact(w)).zip(&mut spans) {
            for (x, (slot, rgb)) in row.iter_mut().zip(colours).enumerate() {
                if filter.matches(rgb) {
                    *slot = true;
                    span.start = span.start.min(x);
                    span.end = x + 1;
                    mask_px += 1;
                }
            }
        }
        if let Some(d) = diag.as_deref_mut() {
            d.mask_px = mask_px;
        }
        if mask_px == 0 {
            return Vec::new();
        }
        self.find_mask(&mask, &spans, map, exclude_pt, diag, Some(img))
    }

    // On a button the rim, the translucent disc and the background can all
    // pass the same hue filter. Look for a coherent stroke *within* the mask.
    // Retain the original hue, size, shape and exclusion checks. A result here
    // is never sufficient to click, calibrate or confirm early arrival.
    fn split_component(&self, img: &RgbImage, pts: &[(usize, usize)], bounds: [usize; 4],
        map: &ScreenMap, exclude_pt: &[[f64; 4]], recovered: &mut Vec<RingHit>) {
        let ppp = map.px_per_pt();
        let dmin = self.outer_diameter_pt * (1. - self.size_tol) * ppp;
        let min_pixels = (dmin * self.thickness_pt * ppp).max(20.) as usize;
        let [x0, y0, width, height] = bounds;
        if (width.min(height) as f64) < dmin || pts.len() < 2 * min_pixels { return; }
        // Bin just this rejected component. Unrelated icons and gradients
        // elsewhere on the screen must not consume the colour search budget.
        let rgb = |x: usize, y: usize| &img.get_pixel(x as u32, y as u32).0;
        let mut bins = vec![[0u32; 4]; 4096];
        for &(x, y) in pts {
            let [r, g, b] = rgb(x, y).map(u32::from);
            let bucket = ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4);
            let v = &mut bins[bucket as usize];
            v[0] += 1;
            v[1] += r;
            v[2] += g;
            v[3] += b;
        }
        let max_pixels = (std::f64::consts::PI * (self.outer_diameter_pt * (1. + self.size_tol) * ppp).powi(2)) as usize;
        bins.retain(|v| (min_pixels..=max_pixels).contains(&(v[0] as usize)));
        // Skip busy textures rather than silently selecting one of many colours.
        if bins.is_empty() || bins.len() > 16 { return; }
        let pad = (3. * self.thickness_pt * ppp).ceil() as usize + 5;
        let (w, h) = (width + 2 * pad, height + 2 * pad);
        let local = ScreenMap {
            content: crate::PxRect { x: 0, y: 0, w: w as u32, h: h as u32 },
            screen_w_pt: w as f64 / ppp, screen_h_pt: h as f64 / ppp,
        };
        let index = |x, y| (y - y0 + pad) * w + (x - x0) + pad;
        let mut layer = vec![false; w * h];
        for [n, r, g, b] in bins {
            let colour = [r, g, b].map(|c| (c / n) as u8);
            let mut rows = vec![w..0; h];
            let mut removed = 0;
            for &(x, y) in pts {
                let i = index(x, y);
                layer[i] = colour_distance(rgb(x, y), &colour) <= 16;
                if layer[i] {
                    let x = i % w;
                    let row = &mut rows[i / w];
                    row.start = row.start.min(x);
                    row.end = row.end.max(x + 1);
                } else { removed += 1; }
            }
            if removed < min_pixels { continue; }
            // Suppress isolated codec specks before the normal gap bridging.
            let specks: Vec<_> = pts.iter().map(|&(x, y)| index(x, y)).filter(|&i| layer[i]
                && [i - w, i + w, i - 1, i + 1].iter().filter(|&&j| layer[j]).count() < 2).collect();
            for i in specks { layer[i] = false; }
            // No source image on this pass: colour splitting never recurses.
            for mut hit in self.find_mask(&layer, &rows, &local, &[], None, None) {
                if !hit.ordinary && !hit.requires_motion_verification { continue; }
                hit.x_px += x0 as f64 - pad as f64;
                hit.y_px += y0 as f64 - pad as f64;
                let (x, y) = map.px_to_pt(hit.x_px, hit.y_px);
                if exclude_pt.iter().any(|r| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3])
                    || recovered.iter().any(|h| (h.x_px - hit.x_px).hypot(h.y_px - hit.y_px) <= 2. * ppp) { continue; }
                hit.ordinary = false;
                hit.requires_motion_verification = true;
                hit.score = hit.score.min(0.75);
                recovered.push(hit);
            }
        }
    }

    fn find_mask(&self, mask: &[bool], spans: &[Range<usize>], map: &ScreenMap,
        exclude_pt: &[[f64; 4]], mut diag: Option<&mut RingDiag>, source: Option<&RgbImage>) -> Vec<RingHit> {
        let h = spans.len();
        let w = mask.len() / h;
        let ppp = map.px_per_pt();
        // Label on a 1-px dilated copy (bridges JPEG gaps); measure on the original pixels.
        let mut dil = vec![false; mask.len()];
        let mut seeds = vec![w..0; h];
        for (y, span) in spans.iter().enumerate() {
            if span.is_empty() { continue; }
            // Include the rows above and below even when those rows had no colour.
            for row in &mut seeds[y.saturating_sub(1)..(y + 2).min(h)] {
                row.start = row.start.min(span.start.saturating_sub(1));
                row.end = row.end.max((span.end + 1).min(w));
            }
            for x in span.clone() {
                if mask[y * w + x] {
                    for dy in -1i64..=1 {
                        for dx in -1i64..=1 {
                            let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                                dil[ny as usize * w + nx as usize] = true;
                            }
                        }
                    }
                }
            }
        }
        let d_px = self.outer_diameter_pt * ppp;
        let (dmin, dmax) = (d_px * (1.0 - self.size_tol), d_px * (1.0 + self.size_tol));
        let mut out = Vec::new();
        let mut snapped = Vec::new();
        let mut recovered = Vec::new();
        let mut stack = Vec::new();
        for (sy, row) in seeds.into_iter().enumerate() {
            for sx in row {
                let i = sy * w + sx;
                if !dil[i] {
                    continue;
                }
                // Clearing enqueued pixels preserves the original mask for measurements.
                dil[i] = false;
                stack.push((sx, sy));
                let mut pts: Vec<(usize, usize)> = Vec::new();
                while let Some((x, y)) = stack.pop() {
                    if mask[y * w + x] {
                        pts.push((x, y));
                    }
                    for dy in -1i64..=1 {
                        for dx in -1i64..=1 {
                            let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                            if nx < 0 || ny < 0 || nx as usize >= w || ny as usize >= h {
                                continue;
                            }
                            let j = ny as usize * w + nx as usize;
                            if dil[j] {
                                dil[j] = false;
                                stack.push((nx as usize, ny as usize));
                            }
                        }
                    }
                }
                if pts.len() < 20 {
                    if let Some(d) = diag.as_deref_mut() {
                        d.tiny += 1;
                    }
                    continue;
                }
                if let Some(d) = diag.as_deref_mut() {
                    d.components += 1;
                }
                let (x0, x1) = (pts.iter().map(|p| p.0).min().unwrap() as f64, pts.iter().map(|p| p.0).max().unwrap() as f64);
                let (y0, y1) = (pts.iter().map(|p| p.1).min().unwrap() as f64, pts.iter().map(|p| p.1).max().unwrap() as f64);
                let (bw, bh) = (x1 - x0 + 1.0, y1 - y0 + 1.0);
                let mut rej = |reason: &'static str, note: String| {
                    if let Some(img) = source.filter(|_| reason != "excluded") {
                        let bounds = [x0 as usize, y0 as usize, bw as usize, bh as usize];
                        self.split_component(img, &pts, bounds, map, exclude_pt, &mut recovered);
                    }
                    if let Some(d) = diag.as_deref_mut() {
                        let (cxp, cyp) = map.px_to_pt((x0 + x1 + 1.0) / 2.0, (y0 + y1 + 1.0) / 2.0);
                        d.reject(Reject { reason, x_pt: cxp, y_pt: cyp, w_pt: bw / ppp, h_pt: bh / ppp, n_px: pts.len(), note });
                    }
                };
                // A ring touching the screen edge may be cut off, and the bounding box of a cut-off
                // ring is biased towards the inside (even when its size still passes the check
                // below): fit the visible arc instead. Interior rings never take this path.
                let at_edge = touches_edge(&map.content, x0, x1, y0, y1);
                if bw <= dmax && bh <= dmax && at_edge {
                    if let Some((fx, fy, score)) = self.fit_clipped(&pts, map) {
                        let (xp, yp) = map.px_to_pt(fx, fy);
                        if !exclude_pt.iter().any(|r| xp >= r[0] && xp <= r[2] && yp >= r[1] && yp <= r[3]) {
                            out.push(RingHit { x_px: fx, y_px: fy, score, ordinary: false, requires_motion_verification: false, outer_radius_px: d_px / 2.0, clipped: bw.min(bh) < 0.95 * d_px });
                        } else {
                            rej("excluded", "edge-clipped ring inside an exclusion rectangle".into());
                        }
                        continue;
                    }
                }
                let mut maybe_snapped = || {
                    let (w_pt, h_pt) = (bw / ppp, bh / ppp);
                    let aspect = bw / bh;
                    // Snapped iOS pointer animations morph the ring into a thin hollow rounded
                    // rectangle around an icon or button (at least ~52 pt on the larger side).
                    if w_pt.max(h_pt) < 52.0
                        || w_pt.min(h_pt) < 24.0
                        || w_pt > 160.0
                        || h_pt > 160.0
                        || !(0.30..=3.5).contains(&aspect)
                    {
                        return;
                    }
                    let area = bw * bh;
                    if pts.len() as f64 / area > 0.35 {
                        return;
                    }
                    let (cx, cy) = ((x0 + x1 + 1.0) / 2.0, (y0 + y1 + 1.0) / 2.0);
                    let mut r_sum = 0.0;
                    for &(px, py) in &pts {
                        r_sum += ((px as f64 + 0.5 - cx).powi(2) + (py as f64 + 0.5 - cy).powi(2)).sqrt();
                    }
                    let r_mean = r_sum / pts.len() as f64;
                    let mut r_var = 0.0;
                    for &(px, py) in &pts {
                        let d = ((px as f64 + 0.5 - cx).powi(2) + (py as f64 + 0.5 - cy).powi(2)).sqrt() - r_mean;
                        r_var += d * d;
                    }
                    let circ = 1.0 - (r_var / pts.len() as f64).sqrt() / r_mean.max(1e-6);
                    // Exclude pure oversized circles; snapped outlines have straight sides.
                    if circ >= 0.90 {
                        return;
                    }
                    let band = (self.thickness_pt * ppp * 2.5).clamp(4.0, 14.0);
                    let mut on_border = 0usize;
                    let (mut top_min, mut top_max) = (f64::INFINITY, f64::NEG_INFINITY);
                    let (mut bot_min, mut bot_max) = (f64::INFINITY, f64::NEG_INFINITY);
                    let (mut left_min, mut left_max) = (f64::INFINITY, f64::NEG_INFINITY);
                    let (mut right_min, mut right_max) = (f64::INFINITY, f64::NEG_INFINITY);
                    for &(px, py) in &pts {
                        let (fx, fy) = (px as f64, py as f64);
                        let dt = fy - y0;
                        let db = y1 - fy;
                        let dl = fx - x0;
                        let dr = x1 - fx;
                        if dt.min(db).min(dl).min(dr) <= band {
                            on_border += 1;
                        }
                        if dt <= band {
                            top_min = top_min.min(fx);
                            top_max = top_max.max(fx);
                        }
                        if db <= band {
                            bot_min = bot_min.min(fx);
                            bot_max = bot_max.max(fx);
                        }
                        if dl <= band {
                            left_min = left_min.min(fy);
                            left_max = left_max.max(fy);
                        }
                        if dr <= band {
                            right_min = right_min.min(fy);
                            right_max = right_max.max(fy);
                        }
                    }
                    let border_ratio = on_border as f64 / pts.len() as f64;
                    let span_ok = |lo: f64, hi: f64, total: f64| {
                        lo.is_finite() && (hi - lo + 1.0) / total >= 0.50
                    };
                    if border_ratio >= 0.90
                        && span_ok(top_min, top_max, bw)
                        && span_ok(bot_min, bot_max, bw)
                        && span_ok(left_min, left_max, bh)
                        && span_ok(right_min, right_max, bh)
                    {
                        let (xp, yp) = map.px_to_pt(cx, cy);
                        if !exclude_pt
                            .iter()
                            .any(|r| xp >= r[0] && xp <= r[2] && yp >= r[1] && yp <= r[3])
                        {
                            snapped.push(RingHit {
                                x_px: cx,
                                y_px: cy,
                                score: (border_ratio * 0.88).clamp(0.0, 0.9) as f32,
                                ordinary: false,
                                requires_motion_verification: false,
                                outer_radius_px: bw.max(bh) / 2.0,
                                clipped: false,
                            });
                        }
                    }
                };
                if bw < dmin || bw > dmax || bh < dmin || bh > dmax {
                    maybe_snapped();
                    rej("size_out_of_range", format!("bbox {:.1}x{:.1} pt, want {:.1}±{:.0}%", bw / ppp, bh / ppp, self.outer_diameter_pt, self.size_tol * 100.0));
                    continue;
                }
                if (bw / bh) < 0.75 || (bw / bh) > 1.33 {
                    maybe_snapped();
                    rej("aspect", format!("w/h {:.2}", bw / bh));
                    continue;
                }
                let (cx, cy) = ((x0 + x1 + 1.0) / 2.0, (y0 + y1 + 1.0) / 2.0);
                let radii: Vec<f64> = pts.iter().map(|&(x, y)| ((x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2)).sqrt()).collect();
                let mean = radii.iter().sum::<f64>() / radii.len() as f64;
                let max_r = radii.iter().copied().fold(0.0_f64, f64::max);
                let std = (radii.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / radii.len() as f64).sqrt();
                let half = bw.max(bh) / 2.0;
                // A ring has its pixels near the rim; a filled disc / blob has mean radius ≈ 0.67 R.
                let rim = mean / half;
                let circ = 1.0 - std / mean.max(1e-6);
                if rim < 0.8 {
                    rej("not_ring_shaped", format!("rim {rim:.2} (filled blob ≈0.67)"));
                    continue;
                }
                // A circle's pixels stay within ~1.05 * half-width of the centre; hollow rounded-square
                // app icons extend out to ~1.20–1.35 * half-width at their corners.
                if max_r / half > 1.12 {
                    maybe_snapped();
                    rej("square_corners", format!("max_r/half {:.2} > 1.12", max_r / half));
                    continue;
                }
                if circ < self.min_circularity {
                    maybe_snapped();
                    rej("low_circularity", format!("circ {circ:.2} < {:.2}", self.min_circularity));
                    continue;
                }
                let (xp, yp) = map.px_to_pt(cx, cy);
                if exclude_pt.iter().any(|r| xp >= r[0] && xp <= r[2] && yp >= r[1] && yp <= r[3]) {
                    rej("excluded", "inside an exclusion rectangle".into());
                    continue;
                }
                // Even an open arc can have a high circularity score. Require support in
                // all 16 sectors for early arrival without changing normal detection.
                let mut sectors = 0u16;
                for &(x, y) in &pts {
                    let angle = (y as f64 + 0.5 - cy).atan2(x as f64 + 0.5 - cx);
                    let sector = (angle * (16.0 / std::f64::consts::TAU)).floor() as i32;
                    sectors |= 1u16 << sector.rem_euclid(16);
                    if sectors == u16::MAX { break; }
                }
                out.push(RingHit {
                    x_px: cx, y_px: cy, score: circ.clamp(0.0, 1.0) as f32,
                    ordinary: !at_edge && sectors == u16::MAX, requires_motion_verification: false,
                    outer_radius_px: bw.max(bh) / 2.0, clipped: false,
                });
            }
        }
        // Colour-connected scenery can merge into a ring's outside while its enclosed hole
        // remains measurable. Recover only independently verified circular annuli, never a
        // prediction or a relaxed version of the component-shape thresholds.
        for hit in if out.is_empty() { self.find_enclosed_annuli(mask, w, spans, map) } else { Vec::new() } {
            let (xp, yp) = map.px_to_pt(hit.x_px, hit.y_px);
            if !exclude_pt.iter().any(|r| xp >= r[0] && xp <= r[2] && yp >= r[1] && yp <= r[3])
                && !out.iter().any(|other| (other.x_px - hit.x_px).hypot(other.y_px - hit.y_px) < 3.0 * ppp)
            {
                out.push(hit);
            }
        }
        // A competing logo must not become a unique, trusted detection.
        if !recovered.is_empty() {
            if recovered.len() != 1 || out.iter().any(|h|
                (h.x_px - recovered[0].x_px).hypot(h.y_px - recovered[0].y_px) > 2. * ppp) {
                return Vec::new();
            }
            return recovered;
        }
        if out.is_empty() && !snapped.is_empty() {
            out.extend(snapped);
        }
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        out
    }

    /// Active evidence for one button-free displacement. Candidate positions alone cannot
    /// establish motion: two stationary logos can otherwise be selected in succession.
    /// Require a unique ring in both frames, disappearing/appearing non-overlap arcs, and a
    /// stationary surrounding scene. The caller must also prove capture freshness and return.
    pub fn verifies_displacement(&self, before: &RgbImage, after: &RgbImage, map: &ScreenMap, from_pt: (f64, f64), to_pt: (f64, f64)) -> bool {
        if before.dimensions() != after.dimensions() { return false; }
        let a = self.find_all(before, map, &[]);
        let b = self.find_all(after, map, &[]);
        let ([a], [b]) = (a.as_slice(), b.as_slice()) else { return false; };
        let ppp = map.px_per_pt();
        let from = map.pt_to_px(from_pt.0, from_pt.1);
        let to = map.pt_to_px(to_pt.0, to_pt.1);
        if (a.x_px - from.0).hypot(a.y_px - from.1) > 2.0 * ppp
            || (b.x_px - to.0).hypot(b.y_px - to.1) > 2.0 * ppp
            || (a.outer_radius_px - b.outer_radius_px).abs() > 2.0 * ppp { return false; }
        let coloured = |img: &RgbImage, x: f64, y: f64| {
            if x < 0.0 || y < 0.0 || x >= img.width() as f64 || y >= img.height() as f64 { return false; }
            let (h, s, v) = hue_sat_val(img.get_pixel(x as u32, y as u32));
            self.hue_ok(h) && s >= self.min_sat && v >= self.min_val
        };
        let vanishes = |old: &RgbImage, new: &RgbImage, h: &RingHit, other: &RingHit| {
            let radius = h.outer_radius_px - self.thickness_pt * ppp * 0.5;
            let (mut support, mut changed) = (0, 0);
            for k in 0..64 {
                let angle = k as f64 * std::f64::consts::TAU / 64.0;
                let (x, y) = (h.x_px + radius * angle.cos(), h.y_px + radius * angle.sin());
                if (x - other.x_px).hypot(y - other.y_px) <= other.outer_radius_px + 1.5 { continue; }
                if coloured(old, x, y) {
                    support += 1;
                    if !coloured(new, x, y) {
                        changed += 1;
                    } else if h.requires_motion_verification || other.requires_motion_verification {
                        // On a similarly coloured control the HSV bit stays set.
                        // Require the old tone to leave AND to reappear at the
                        // same angle on the measured destination ring.
                        let next_radius = other.outer_radius_px - self.thickness_pt * ppp * 0.5;
                        let nx = other.x_px + next_radius * angle.cos();
                        let ny = other.y_px + next_radius * angle.sin();
                        let rim = &old.get_pixel(x as u32, y as u32).0;
                        let delta = colour_distance(rim, &new.get_pixel(x as u32, y as u32).0);
                        if delta >= 18 && coloured(new, nx, ny)
                            && colour_distance(rim, &new.get_pixel(nx as u32, ny as u32).0) <= 20 {
                            changed += 1;
                        }
                    }
                }
            }
            support >= 8 && changed * 5 >= support * 4
        };
        if !vanishes(before, after, a, b) || !vanishes(after, before, b, a) { return false; }
        let (mut tested, mut changed) = (0usize, 0usize);
        for y in (0..before.height()).step_by(4) {
            for x in (0..before.width()).step_by(4) {
                if [a, b].iter().any(|h| (x as f64 - h.x_px).hypot(y as f64 - h.y_px) <= h.outer_radius_px + 3.0) { continue; }
                tested += 1;
                let p = before.get_pixel(x, y);
                let q = after.get_pixel(x, y);
                changed += usize::from((0..3).any(|i| p[i].abs_diff(q[i]) > 40));
            }
        }
        tested > 0 && changed * 100 <= tested
    }

    /// Fit the *inner* boundary of a closed non-colour region. Unlike fitting the entire
    /// coloured component, this boundary cannot be pulled towards attached scenery.
    /// Four-connected holes and the original (undilated) mask deliberately fail closed on
    /// open/occluded rings. Existing edge-ring handling above remains responsible for edges.
    fn find_enclosed_annuli(&self, mask: &[bool], w: usize, spans: &[Range<usize>], map: &ScreenMap) -> Vec<RingHit> {
        let h = spans.len();
        let ppp = map.px_per_pt();
        let thick = self.thickness_pt * ppp;
        let dmin = self.outer_diameter_pt * ppp * (1.0 - self.size_tol);
        let dmax = self.outer_diameter_pt * ppp * (1.0 + self.size_tol);
        // Every pixel with a clear horizontal path to either edge is exterior.
        // Skip those spans instead of flood-filling most of a sparse frame. A
        // component reaching any skipped span is still open and must be rejected.
        let mut seen = vec![false; mask.len()];
        let mut stack = Vec::new();
        let mut hits = Vec::new();
        let mut fits = 0;
        let seeds = spans.iter().enumerate().flat_map(|(y, row)| y * w + row.start..y * w + row.end);
        for seed in seeds {
            if mask[seed] || seen[seed] { continue; }
            seen[seed] = true;
            stack.push(seed);
            let mut boundary = Vec::new();
            let mut area = 0usize;
            let mut edge = false;
            while let Some(i) = stack.pop() {
                let (x, y) = (i % w, i / w);
                area += 1;
                edge |= x == 0 || y == 0 || x + 1 == w || y + 1 == h;
                let mut rim = false;
                for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                    if nx >= w || ny >= h { continue; }
                    let j = ny * w + nx;
                    if mask[j] { rim = true; }
                    else if !spans[ny].contains(&nx) { edge = true; }
                    else if !seen[j] { seen[j] = true; stack.push(j); }
                }
                // Bound memory even for a large background region.
                if rim && boundary.len() <= (dmax * dmax) as usize {
                    boundary.push((x as f64 + 0.5, y as f64 + 0.5));
                }
            }
            if edge || area < 20 || area as f64 > std::f64::consts::PI * (dmax / 2.0).powi(2)
                || boundary.len() < 16 { continue; }
            fits += 1;
            // Fail closed on unusually busy frames rather than truncate competing evidence.
            if fits > 128 { return Vec::new(); }
            let Some((cx, cy, r)) = fit_circle_kasa(&boundary) else { continue; };
            // Boundary pixel centres lie about half a pixel inside the true hole edge.
            let inner = r + 0.5;
            let diameter = 2.0 * (inner + thick);
            if diameter + 2.0 * thick < dmin || diameter > dmax { continue; }
            if cx - inner - thick * 3.0 - 4.0 < map.content.x as f64
                || cy - inner - thick * 3.0 - 4.0 < map.content.y as f64
                || cx + inner + thick * 3.0 + 4.0 >= (map.content.x + map.content.w) as f64
                || cy + inner + thick * 3.0 + 4.0 >= (map.content.y + map.content.h) as f64 { continue; }
            let residual = (boundary.iter().map(|&(x,y)| ((x-cx).hypot(y-cy)-r).powi(2)).sum::<f64>() / boundary.len() as f64).sqrt();
            if residual > (0.06 * r).max(0.65) || 1.0 - residual / r < self.min_circularity { continue; }
            let fill = area as f64 / (std::f64::consts::PI * inner * inner);
            if !(0.88..=1.12).contains(&fill) { continue; }
            let at = |radius: f64, a: f64| {
                let x = (cx + radius * a.cos()).floor() as usize;
                let y = (cy + radius * a.sin()).floor() as usize;
                mask[y * w + x]
            };
            let mut edges = Vec::new();
            for k in 0..64 {
                let a = k as f64 * std::f64::consts::TAU / 64.0;
                let edge = (2..=((thick * 2.5 + 2.0) * 2.0) as usize)
                    .map(|i| inner + i as f64 * 0.5)
                    .find(|&r| !at(r, a) && !at(r + 0.5, a));
                edges.push(edge.unwrap_or(inner + thick * 3.0));
            }
            let mut sorted = edges.clone();
            sorted.sort_by(f64::total_cmp);
            let outer = sorted[32];
            let edge_tol = (0.06 * outer).max(1.0);
            // At least seven eighths of the observed outer edge must share one radius.
            // The allowance is raster quantisation plus a small relative fitting residual,
            // not a relaxation of the connected-component circularity threshold.
            let good_edges = edges.iter().filter(|&&e| (e - outer).abs() <= edge_tol).count();
            let measured_thick = outer - inner;
            if outer * 2.0 < dmin || outer * 2.0 > dmax
                || measured_thick < thick * 0.6 || measured_thick > thick * 2.0 + 1.0
                || inner / outer < 0.6 || good_edges < 56 { continue; }
            let mut supported = 0;
            let mut clean_outer = 0;
            let mut longest_gap = 0;
            let mut gap = 0;
            // Sample each sector twice for a wrap-aware maximum unsupported arc.
            for k in 0..128 {
                let a = (k % 64) as f64 * std::f64::consts::TAU / 64.0;
                let ok = !at(inner * 0.7, a)
                    && at(inner + measured_thick * 0.35, a)
                    && at(inner + measured_thick * 0.7, a);
                if ok { gap = 0; } else { gap += 1; longest_gap = longest_gap.max(gap); }
                if k < 64 {
                    supported += usize::from(ok);
                    clean_outer += usize::from(!at(outer + edge_tol + 0.5, a));
                }
            }
            // Near-complete inner/ring support; permit attached background only outside a
            // minority of sectors. A red block containing a circular hole is not a thin ring.
            if supported < 60 || longest_gap > 3 || clean_outer < 56 { continue; }
            // Background recovery is weaker evidence than an isolated component. Keep it
            // below the normal strong-confidence threshold even for a geometrically exact fit.
            hits.push(RingHit { x_px: cx, y_px: cy, score: (1.0 - residual / r).min(0.75) as f32, ordinary: false, requires_motion_verification: true, outer_radius_px: outer, clipped: false });
        }
        // No hint is available at this layer. Never let sort order choose between distinct
        // fallback annuli; callers must obtain a fresh, unambiguous observation instead.
        if hits.len() > 1 { Vec::new() } else { hits }
    }
}

fn colour_distance(a: &[u8; 3], b: &[u8; 3]) -> u8 {
    a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1])).max(a[2].abs_diff(b[2]))
}

/// True when the component's bounding box (inclusive pixel bounds) reaches the content edge.
fn touches_edge(c: &crate::geometry::PxRect, x0: f64, x1: f64, y0: f64, y1: f64) -> bool {
    let (l, t) = (c.x as f64, c.y as f64);
    let (r, b) = ((c.x + c.w) as f64 - 1.0, (c.y + c.h) as f64 - 1.0);
    x0 <= l + 1.0 || y0 <= t + 1.0 || x1 >= r - 1.0 || y1 >= b - 1.0
}

/// Algebraic (Kåsa) least-squares circle through `pts`: minimises Σ(x²+y²+Ax+By+C)².
/// Returns `(cx, cy, r)`, or `None` for (near-)collinear points.
pub fn fit_circle_kasa(pts: &[(f64, f64)]) -> Option<(f64, f64, f64)> {
    let n = pts.len() as f64;
    if pts.len() < 3 {
        return None;
    }
    let (mx, my) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
    let (mut suu, mut suv, mut svv, mut suuu, mut svvv, mut suvv, mut svuu) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for &(x, y) in pts {
        let (u, v) = (x - mx, y - my);
        suu += u * u;
        suv += u * v;
        svv += v * v;
        suuu += u * u * u;
        svvv += v * v * v;
        suvv += u * v * v;
        svuu += v * u * u;
    }
    let det = suu * svv - suv * suv;
    if det.abs() < 1e-9 * (suu * svv).abs().max(1e-12) {
        return None;
    }
    let (b1, b2) = (0.5 * (suuu + suvv), 0.5 * (svvv + svuu));
    let uc = (b1 * svv - b2 * suv) / det;
    let vc = (b2 * suu - b1 * suv) / det;
    let r = (uc * uc + vc * vc + (suu + svv) / n).sqrt();
    Some((mx + uc, my + vc, r))
}

/// Refine a centre with the radius held at `r0`: Gauss–Newton on Σ(|p-c| - r0)².
fn fit_centre_fixed_radius(pts: &[(f64, f64)], mut c: (f64, f64), r0: f64) -> (f64, f64) {
    for _ in 0..30 {
        let (mut a, mut b, mut d, mut g1, mut g2) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for &(x, y) in pts {
            let (dx, dy) = (c.0 - x, c.1 - y);
            let dist = (dx * dx + dy * dy).sqrt().max(1e-9);
            let (jx, jy) = (dx / dist, dy / dist);
            let e = dist - r0;
            a += jx * jx;
            b += jx * jy;
            d += jy * jy;
            g1 += jx * e;
            g2 += jy * e;
        }
        let lam = 1e-6 * (a + d);
        let (a, d) = (a + lam, d + lam);
        let det = a * d - b * b;
        if det.abs() < 1e-12 {
            break;
        }
        let (sx, sy) = (-(d * g1 - b * g2) / det, -(a * g2 - b * g1) / det);
        c = (c.0 + sx, c.1 + sy);
        if sx.abs() + sy.abs() < 1e-4 {
            break;
        }
    }
    c
}

impl RingColor {
    /// Centre of a ring cut off by the screen edge. Fits a circle to the visible arc: Kåsa
    /// initialises, then the centre is refined with the radius fixed to the known ring size
    /// (a short arc alone cannot pin down the radius). Returns `(x_px, y_px, score)`.
    fn fit_clipped(&self, pts: &[(usize, usize)], map: &ScreenMap) -> Option<(f64, f64, f32)> {
        let ppp = map.px_per_pt();
        let r0 = (self.outer_diameter_pt - self.thickness_pt).max(1.0) / 2.0 * ppp;
        let p: Vec<(f64, f64)> = pts.iter().map(|&(x, y)| (x as f64 + 0.5, y as f64 + 0.5)).collect();
        let (kx, ky, kr) = fit_circle_kasa(&p)?;
        // The free fit is only trusted for a start point: reject wildly different radii outright.
        let start = if kr > 0.5 * r0 && kr < 2.0 * r0 { (kx, ky) } else { (map.content.x as f64, map.content.y as f64) };
        let c = fit_centre_fixed_radius(&p, start, r0);
        let rms = (p.iter().map(|q| (((q.0 - c.0).powi(2) + (q.1 - c.1).powi(2)).sqrt() - r0).powi(2)).sum::<f64>() / p.len() as f64).sqrt();
        // Residual: a band of thickness t has std t/√12 ≈ 0.3 pt; allow generous slack.
        if rms > 0.15 * r0 {
            return None;
        }
        // Angular coverage of the arc seen from the fitted centre: at least ~80° (a screen corner
        // shows 90°); a short stroke would fit any circle.
        let mut ang: Vec<f64> = p.iter().map(|q| (q.1 - c.1).atan2(q.0 - c.0)).collect();
        ang.sort_by(f64::total_cmp);
        let mut max_gap = ang[0] + std::f64::consts::TAU - ang[ang.len() - 1];
        for w in ang.windows(2) {
            max_gap = max_gap.max(w[1] - w[0]);
        }
        let coverage = std::f64::consts::TAU - max_gap;
        if coverage < 80f64.to_radians() {
            return None;
        }
        // The pointer centre is clamped to the screen: far outside the content means a wrong fit.
        let m = 0.15 * r0;
        let (l, t) = (map.content.x as f64 - m, map.content.y as f64 - m);
        let (r, b) = ((map.content.x + map.content.w) as f64 + m, (map.content.y + map.content.h) as f64 + m);
        if c.0 < l || c.0 > r || c.1 < t || c.1 > b {
            return None;
        }
        let fit = (1.0 - rms / r0).clamp(0.0, 1.0);
        let score = fit * (0.7 + 0.3 * (coverage / std::f64::consts::PI).min(1.0));
        Some((c.0, c.1, score as f32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cursor::CursorDetector;

    /// Real mirrored Calculator frame from an earlier test phone (iPhone 14 Pro; 498×1080, rows 380..1000) with the red pointer ring over the
    /// AC/% keys and the orange AssistiveTouch button + orange keys on the right.
    fn real() -> (RgbImage, ScreenMap) {
        let img = image::load_from_memory(include_bytes!("../tests/data/calc_ring.png")).unwrap().to_rgb8();
        let map = ScreenMap::full(&img, img.width() as f64 / 1.158, img.height() as f64 / 1.158);
        (img, map)
    }

    #[test]
    fn finds_the_red_ring_and_nothing_else_on_a_real_frame() {
        let (img, map) = real();
        let hits = RingColor::default().find_all(&img, &map, &[]);
        assert_eq!(hits.len(), 1, "{hits:?}");
        // Measured by hand on the original frame: bbox x 220..267, y 487..534 (-380) → centre (244, 131).
        assert!((hits[0].x_px - 244.0).abs() < 2.0 && (hits[0].y_px - 131.0).abs() < 2.0, "{:?}", hits[0]);
        assert!(hits[0].score > 0.85, "{:?}", hits[0]);
    }

    #[test]
    fn exclude_rectangle_hides_the_ring() {
        let (img, map) = real();
        let (x, y) = map.px_to_pt(244.0, 131.0);
        let hits = RingColor::default().find_all(&img, &map, &[[x - 5.0, y - 5.0, x + 5.0, y + 5.0]]);
        assert!(hits.is_empty());
    }

    #[test]
    fn wrong_hue_or_size_finds_nothing() {
        let (img, map) = real();
        assert!(RingColor { hue_deg: [100.0, 140.0], ..Default::default() }.find_all(&img, &map, &[]).is_empty());
        assert!(RingColor { outer_diameter_pt: 20.0, ..Default::default() }.find_all(&img, &map, &[]).is_empty());
    }

    #[test]
    fn detector_prefers_ring_and_falls_back_without_one() {
        let (img, map) = real();
        let det = CursorDetector { ring: Some(RingColor::default()), ..Default::default() };
        let d = det.detect(&img, &map, None, None).expect("ring");
        assert!((d.x_px - 244.0).abs() < 2.0 && (d.y_px - 131.0).abs() < 2.0);
        // A frame without a ring: the ring mode yields nothing special and the old matcher runs (no panic).
        let blank = RgbImage::from_pixel(200, 400, image::Rgb([0, 0, 0]));
        let bm = ScreenMap::full(&blank, 200.0 / 1.158, 400.0 / 1.158);
        assert!(det.detect(&blank, &bm, None, None).is_none());
    }
}

#[cfg(test)]
mod diag_tests {
    use super::*;
    use crate::cursor::CursorDetector;

    const PPP: f64 = 1.158;

    fn frame() -> (RgbImage, ScreenMap) {
        let img = RgbImage::from_pixel(430, 900, image::Rgb([235, 235, 240]));
        let map = ScreenMap::full(&img, 430.0 / PPP, 900.0 / PPP);
        (img, map)
    }

    fn ring(img: &mut RgbImage, cx: f64, cy: f64, r_out: f64, thick: f64, rgb: [u8; 3]) {
        for y in 0..img.height() {
            for x in 0..img.width() {
                let d = ((x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2)).sqrt();
                if d <= r_out && d >= r_out - thick {
                    img.put_pixel(x, y, image::Rgb(rgb));
                }
            }
        }
    }

    const RED: [u8; 3] = [220, 30, 40];
    // Saturation 0.45 (strict floor 0.55, relaxed floor 0.41).
    const PALE: [u8; 3] = [200, 110, 110];

    #[test]
    fn prefilter_preserves_hsv_thresholds_and_custom_hues() {
        for ring in [
            RingColor::default(),
            RingColor::default().relaxed(),
            RingColor { hue_deg: [300.0, 60.0], min_val: 0.0, min_sat: 0.0, ..Default::default() },
            RingColor { hue_deg: [60.0, 300.0], min_val: 0.2, min_sat: 0.6, ..Default::default() },
            RingColor { hue_deg: [200.0, 120.0], min_val: 0.0, min_sat: 1.0, ..Default::default() },
        ] {
            let filter = ColourFilter::new(&ring);
            // Exercise all possible values and chromas, with ties and every dominant channel.
            for hi in 0..=u8::MAX {
                for lo in 0..=hi {
                    let mid = lo + (hi - lo) / 2;
                    for rgb in [[hi, mid, lo], [lo, hi, mid], [mid, lo, hi], [hi, hi, lo], [hi, lo, hi]] {
                        let (h, s, v) = hue_sat_val(&image::Rgb(rgb));
                        let expected = ring.hue_ok(h) && s >= ring.min_sat && v >= ring.min_val;
                        assert_eq!(filter.matches(&rgb), expected, "{ring:?}, {rgb:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn live_hint_keeps_global_ambiguity_and_reports_the_same_miss() {
        let (mut img, map) = frame();
        let det = CursorDetector { ring: Some(RingColor::default()), ..Default::default() };
        let (hit, unique, diag) = det.detect_live(&img, &map, None);
        assert!(hit.is_none() && !unique);
        assert_eq!(diag.unwrap().verdict(), "no_ring_coloured_pixels");

        ring(&mut img, 200.0, 300.0, 21.0 * PPP, 3.5, RED);
        let (hit, unique, diag) = det.detect_live(&img, &map, None);
        assert!(hit.is_some() && unique);
        assert_eq!(diag.unwrap().accepted, 1);

        ring(&mut img, 300.0, 420.0, 21.0 * PPP, 3.5, RED);
        let hint = Some(map.px_to_pt(300.0, 420.0));
        let (hit, unique, diag) = det.detect_live(&img, &map, hint);
        assert!(!unique);
        assert_eq!(diag.unwrap().accepted, 2);
        assert_eq!(hit, det.detect_opts(&img, &map, hint, None, false));
        assert!((hit.unwrap().x_px - 300.0).abs() < 1.0);
    }

    #[test]
    fn live_arrival_excludes_open_arcs_and_snapped_outlines() {
        let det = CursorDetector { ring: Some(RingColor::default()), ..Default::default() };
        let (mut arc, map) = frame();
        ring(&mut arc, 200.0, 300.0, 21.0 * PPP, 3.5, RED);
        for y in 270..300 {
            for x in 188..212 { arc.put_pixel(x, y, image::Rgb([0; 3])); }
        }
        let (hit, unique, _) = det.detect_live(&arc, &map, None);
        assert!(hit.is_some() && !unique);

        let (mut snapped, map) = frame();
        for y in 200..240 {
            for x in 100..200 {
                if !(103..197).contains(&x) || !(203..237).contains(&y) {
                    snapped.put_pixel(x, y, image::Rgb(RED));
                }
            }
        }
        let (hit, unique, _) = det.detect_live(&snapped, &map, None);
        assert!(hit.is_some() && !unique);
    }

    #[test]
    fn diag_reports_found_and_agrees_with_find_all() {
        let (mut img, map) = frame();
        ring(&mut img, 200.0, 300.0, 21.0 * PPP, 3.5, RED);
        let (hits, d) = RingColor::default().find_all_diag(&img, &map, &[]);
        assert_eq!(hits, RingColor::default().find_all(&img, &map, &[]));
        assert_eq!(hits.len(), 1);
        assert_eq!(d.accepted, 1);
        assert_eq!(d.verdict(), "found");
        assert!(d.mask_px > 100);
    }

    #[test]
    fn diag_names_the_reason_for_each_kind_of_rejection() {
        let (blank, map) = frame();
        let (_, d) = RingColor::default().find_all_diag(&blank, &map, &[]);
        assert_eq!(d.verdict(), "no_ring_coloured_pixels");

        // Too small a ring (diameter 20 pt instead of 42).
        let (mut img, map) = frame();
        ring(&mut img, 200.0, 300.0, 10.0 * PPP, 3.5, RED);
        let (hits, d) = RingColor::default().find_all_diag(&img, &map, &[]);
        assert!(hits.is_empty());
        assert_eq!(d.verdict(), "rejected:size_out_of_range");
        assert_eq!(d.rejects[0].reason, "size_out_of_range");
        assert!((d.rejects[0].x_pt - 200.0 / PPP).abs() < 2.0, "{:?}", d.rejects[0]);

        // A filled red disc of the right size: a blob, not a ring.
        let (mut img, map) = frame();
        ring(&mut img, 200.0, 300.0, 21.0 * PPP, 21.0 * PPP, RED);
        let (_, d) = RingColor::default().find_all_diag(&img, &map, &[]);
        assert_eq!(d.verdict(), "rejected:not_ring_shaped", "{d:?}");

        // Wide bar: aspect.
        let (mut img, map) = frame();
        for y in 300..312 {
            for x in 100..230 {
                img.put_pixel(x, y, image::Rgb(RED));
            }
        }
        let (_, d) = RingColor::default().find_all_diag(&img, &map, &[]);
        assert!(d.reason_counts.contains_key("size_out_of_range") || d.reason_counts.contains_key("aspect"), "{d:?}");

        // Specks only.
        let (mut img, map) = frame();
        for i in 0..5 {
            img.put_pixel(50 + i * 20, 50, image::Rgb(RED));
        }
        let (_, d) = RingColor::default().find_all_diag(&img, &map, &[]);
        assert_eq!(d.verdict(), "only_tiny_specks");
    }

    #[test]
    fn exclusion_is_reported_as_such() {
        let (mut img, map) = frame();
        ring(&mut img, 200.0, 300.0, 21.0 * PPP, 3.5, RED);
        let (x, y) = (200.0 / PPP, 300.0 / PPP);
        let (hits, d) = RingColor::default().find_all_diag(&img, &map, &[[x - 5.0, y - 5.0, x + 5.0, y + 5.0]]);
        assert!(hits.is_empty());
        assert_eq!(d.verdict(), "rejected:excluded");
    }

    #[test]
    fn relaxed_detection_recovers_a_pale_ring_only_near_the_prediction() {
        let (mut img, map) = frame();
        ring(&mut img, 200.0, 300.0, 21.0 * PPP, 3.5, PALE);
        let det = CursorDetector { ring: Some(RingColor::default()), ..Default::default() };
        // Strict mode misses it, and says why.
        let (strict, diag) = det.detect_diag(&img, &map, None);
        assert!(strict.is_none());
        assert_eq!(diag.unwrap().verdict(), "no_ring_coloured_pixels");
        // Relaxed local search finds it when the prediction is close …
        let hint = (200.0 / PPP + 8.0, 300.0 / PPP - 6.0);
        let d = det.detect_relaxed_near(&img, &map, hint, 30.0).expect("relaxed hit");
        assert!((d.x_px - 200.0).abs() < 2.0 && (d.y_px - 300.0).abs() < 2.0, "{d:?}");
        // … and not when it is far from where the pointer should be.
        assert!(det.detect_relaxed_near(&img, &map, (20.0, 20.0), 30.0).is_none());
        // Grey-disc mode has no relaxed ring search.
        assert!(CursorDetector::default().detect_relaxed_near(&img, &map, hint, 30.0).is_none());
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    const PPP: f64 = 1.158;
    const W: u32 = 430;
    const H: u32 = 900;

    fn map() -> ScreenMap {
        let img = RgbImage::new(W, H);
        ScreenMap::full(&img, W as f64 / PPP, H as f64 / PPP)
    }

    /// Dark frame with a red ring (outer diameter 42 pt, 3 pt thick, 4x4 supersampled) centred
    /// at `(cx_pt, cy_pt)`; whatever lies beyond the frame is simply not drawn (screen-edge clip).
    fn frame(cx_pt: f64, cy_pt: f64, filled: bool) -> RgbImage {
        let mut img = RgbImage::from_pixel(W, H, image::Rgb([24, 26, 34]));
        let (cx, cy) = (cx_pt * PPP, cy_pt * PPP);
        let (ro, ri) = (21.0 * PPP, if filled { 0.0 } else { 18.0 * PPP });
        for y in 0..H {
            for x in 0..W {
                if (x as f64 - cx).abs() > ro + 2.0 || (y as f64 - cy).abs() > ro + 2.0 {
                    continue;
                }
                let mut hit = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let (px, py) = (x as f64 + (sx as f64 + 0.5) / 4.0, y as f64 + (sy as f64 + 0.5) / 4.0);
                        let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                        if d <= ro && d >= ri {
                            hit += 1;
                        }
                    }
                }
                if hit >= 8 {
                    img.put_pixel(x, y, image::Rgb([225, 35, 50]));
                }
            }
        }
        img
    }

    fn locate(cx_pt: f64, cy_pt: f64) -> Option<(f64, f64, bool, f32)> {
        let m = map();
        let hits = RingColor::default().find_all(&frame(cx_pt, cy_pt, false), &m, &[]);
        let h = hits.first()?;
        if h.clipped { assert!(!h.ordinary); }
        let (x, y) = m.px_to_pt(h.x_px, h.y_px);
        Some((x, y, h.clipped, h.score))
    }

    fn assert_at(cx: f64, cy: f64, tol_pt: f64, want_clipped: bool) {
        let (x, y, clipped, score) = locate(cx, cy).unwrap_or_else(|| panic!("no ring found for ({cx},{cy})"));
        assert!(((x - cx).powi(2) + (y - cy).powi(2)).sqrt() <= tol_pt, "({cx},{cy}) -> ({x:.2},{y:.2})");
        assert_eq!(clipped, want_clipped, "({cx},{cy})");
        assert!(score > 0.5, "score {score}");
    }

    #[test]
    fn interior_rings_keep_the_bounding_box_path() {
        let (w, h) = (W as f64 / PPP, H as f64 / PPP);
        for (x, y) in [(100.0, 100.0), (w / 2.0, h / 2.0), (60.0, h - 80.0), (w - 50.0, 90.0)] {
            assert_at(x, y, 0.6, false);
        }
    }

    #[test]
    fn rings_cut_off_at_each_edge_are_fitted() {
        let (w, h) = (W as f64 / PPP, H as f64 / PPP);
        // Centre on the edge (half ring) and a little inside it (most of the ring visible).
        for (x, y) in [
            (w / 2.0, 0.0), (w / 2.0, 6.0), (w / 2.0, 12.0), // top
            (w / 2.0, h), (w / 2.0, h - 6.0), (w / 2.0, h - 12.0), // bottom
            (0.0, h / 2.0), (6.0, h / 2.0), (12.0, h / 2.0), // left
            (w, h / 2.0), (w - 6.0, h / 2.0), (w - 12.0, h / 2.0), // right
        ] {
            assert_at(x, y, 1.0, true);
        }
    }

    #[test]
    fn rings_in_the_corners_are_fitted() {
        let (w, h) = (W as f64 / PPP, H as f64 / PPP);
        for (x, y) in [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h), (5.0, 5.0), (w - 7.0, 4.0), (3.0, h - 8.0), (w - 6.0, h - 6.0)] {
            assert_at(x, y, 1.2, true);
        }
    }

    #[test]
    fn a_filled_blob_or_a_stripe_at_the_edge_is_not_a_ring() {
        let m = map();
        let (w, _h) = (W as f64 / PPP, H as f64 / PPP);
        // Filled red half-disc on the top edge.
        assert!(RingColor::default().find_all(&frame(w / 2.0, 0.0, true), &m, &[]).is_empty());
        // A thin red bar along the left edge: no arc to speak of.
        let mut img = RgbImage::from_pixel(W, H, image::Rgb([24, 26, 34]));
        for y in 300..340 {
            for x in 0..4 {
                img.put_pixel(x, y, image::Rgb([225, 35, 50]));
            }
        }
        assert!(RingColor::default().find_all(&img, &m, &[]).is_empty());
    }

    #[test]
    fn kasa_recovers_a_circle_from_a_partial_arc() {
        let pts: Vec<(f64, f64)> = (0..60)
            .map(|i| {
                let a = (-20.0 + i as f64 * 2.0).to_radians();
                (100.0 + 25.0 * a.cos(), 40.0 + 25.0 * a.sin())
            })
            .collect();
        let (x, y, r) = fit_circle_kasa(&pts).unwrap();
        assert!((x - 100.0).abs() < 1e-6 && (y - 40.0).abs() < 1e-6 && (r - 25.0).abs() < 1e-6, "{x} {y} {r}");
        // Collinear points have no circle.
        assert!(fit_circle_kasa(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0), (3.0, 3.0)]).is_none());
    }

    #[test]
    fn a_ring_fully_visible_against_the_edge_is_located_and_not_marked_clipped() {
        // Centre 21 pt from the edge: the whole ring just touches the border.
        let (x, y, clipped, _) = locate(21.5, 400.0).unwrap();
        assert!(!clipped);
        assert!((x - 21.5).abs() < 1.0 && (y - 400.0).abs() < 1.0, "{x} {y}");
    }

    #[test]
    fn sweeping_the_ring_across_every_edge_stays_within_a_point() {
        let (w, h) = (W as f64 / PPP, H as f64 / PPP);
        let mut worst: f64 = 0.0;
        for i in 0..=14 {
            let d = i as f64 * 1.7 + 0.3; // distance of the centre from the edge, 0.3 .. 24 pt
            for (x, y) in [(150.3 + d, d), (97.7 + d, h - d), (d, 301.1 + d), (w - d, 211.9 + 2.0 * d)] {
                let (fx, fy, _, _) = locate(x, y).unwrap_or_else(|| panic!("no ring at ({x:.1},{y:.1})"));
                worst = worst.max(((fx - x).powi(2) + (fy - y).powi(2)).sqrt());
            }
        }
        assert!(worst <= 1.2, "worst error {worst:.2} pt");
    }
}

#[cfg(test)]
mod contaminated_tests {
    use super::*;

    const RED: image::Rgb<u8> = image::Rgb([210, 25, 40]);

    fn ring(img: &mut RgbImage, cx: f64, cy: f64) {
        for (x, y, p) in img.enumerate_pixels_mut() {
            let r = (x as f64 + 0.5 - cx).hypot(y as f64 + 0.5 - cy);
            if (11.5..=17.0).contains(&r) { *p = RED; }
        }
    }

    fn attached(img: &mut RgbImage, cx: u32, cy: u32) {
        ring(img, cx as f64, cy as f64);
        for y in cy - 2..cy + 2 {
            for x in cx + 15..cx + 43 { img.put_pixel(x, y, RED); }
        }
    }

    fn hits(img: &RgbImage) -> Vec<RingHit> {
        RingColor::default().find_all(img, &ScreenMap::full(img, img.width() as f64, img.height() as f64), &[])
    }

    // A 29 pt iOS pointer, including the translucent centre, on a saturated
    // button. The entire button passes the same hue test, even inside the rim.
    fn button(cx: f64, jpeg: bool) -> RgbImage {
        let img = RgbImage::from_fn(480, 360, |x, y| {
            let r = (x as f64 + 0.5 - cx * 2.).hypot(y as f64 + 0.5 - 180.);
            let bg = if (70..=410).contains(&x) && (140..220).contains(&y)
                && !(y > 166 && y < 194 && x % 32 < 4) {
                [255, 0, 60]
            } else { [250; 3] };
            image::Rgb(if r < 19. { bg.map(|v| v / 2 + 48) }
                else if r <= 29. { [244, 28, 48] } else { bg })
        });
        if !jpeg { return img; }
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 80).encode_image(&img).unwrap();
        image::load_from_memory(&bytes).unwrap().into_rgb8()
    }

    #[test]
    fn isolated_logo_must_not_hide_a_pointer_on_a_red_button() {
        let mut img = button(110., false);
        for (x, y, p) in img.enumerate_pixels_mut() {
            if (19.0..=29.0).contains(&(x as f64 - 70.).hypot(y as f64 - 70.)) {
                *p = RED;
            }
        }
        let map = ScreenMap::full(&img, 240., 180.);
        let detector = crate::CursorDetector {
            ring: Some(RingColor { outer_diameter_pt: 29., thickness_pt: 5., ..Default::default() }),
            ..Default::default()
        };
        let (hit, complete, _) = detector.detect_live(&img, &map, Some((110., 90.)));
        assert!(!complete && hit.is_none_or(|h| h.requires_motion_verification), "{hit:?}");
    }

    #[test]
    fn simultaneous_tone_changes_are_not_displacement() {
        let a = button(110., false);
        let mut b = button(121., false);
        for p in b.pixels_mut() {
            if p.0 == [244, 28, 48] { p.0 = [165, 10, 10]; }
        }
        let map = ScreenMap::full(&a, 240., 180.);
        let detector = RingColor { outer_diameter_pt: 29., thickness_pt: 5., ..Default::default() };
        assert_eq!(detector.find_all(&b, &map, &[]).len(), 1);
        assert!(!detector.verifies_displacement(&a, &b, &map, (110., 90.), (121., 90.)));
    }

    #[test]
    fn red_on_red_needs_a_measured_centre_and_a_real_displacement() {
        let detector = RingColor { outer_diameter_pt: 29., thickness_pt: 5., ..Default::default() };
        for jpeg in [false, true] {
            let a = button(110., jpeg);
            let b = button(121., jpeg);
            let map = ScreenMap::full(&a, 240., 180.);
            let (hits, d) = detector.find_all_diag(&a, &map, &[]);
            let [hit] = hits.as_slice() else { panic!("jpeg={jpeg} {hits:?} {d:?}"); };
            assert!((hit.x_px - 220.).hypot(hit.y_px - 180.) < 2., "{hit:?}");
            assert!(hit.requires_motion_verification && !hit.ordinary);
            assert!(detector.find_all(&a, &map, &[[105., 85., 115., 95.]]).is_empty());
            assert!(!detector.verifies_displacement(&a, &a, &map, (110., 90.), (121., 90.)));
            assert!(detector.verifies_displacement(&a, &b, &map, (110., 90.), (121., 90.)), "jpeg={jpeg}");
        }
    }

    // Reference pass scans every seed, including the whole exterior of each hole.
    fn compare_full_scan(img: &RgbImage, exclude: &[[f64; 4]]) -> Vec<RingHit> {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let map = ScreenMap::full(img, w as f64, h as f64);
        let detector = RingColor::default();
        let filter = ColourFilter::new(&detector);
        let mask: Vec<_> = img.pixels().map(|p| filter.matches(&p.0)).collect();
        let mut diag = RingDiag { mask_px: mask.iter().filter(|&&p| p).count(), ..Default::default() };
        let full = detector.find_mask(&mask, &vec![0..w; h], &map, exclude, Some(&mut diag), Some(img));
        diag.accepted = full.len();
        let (sparse, actual) = detector.find_all_diag(img, &map, exclude);
        assert_eq!(sparse, full);
        assert_eq!(actual, diag);
        sparse
    }

    #[test]
    fn sparse_rows_preserve_seed_order_edges_and_exclusions() {
        let mut img = RgbImage::new(257, 181);
        assert!(compare_full_scan(&img, &[]).is_empty());
        // Identical scores expose changes to row-major component order.
        ring(&mut img, 65., 90.);
        ring(&mut img, 183., 90.);
        for (x, y) in [(0, 0), (256, 180), (0, 180), (256, 0), (75, 9), (78, 12)] {
            img.put_pixel(x, y, RED);
        }
        let ordered = compare_full_scan(&img, &[]);
        assert_eq!(ordered.len(), 2);
        assert!(ordered[0].x_px < ordered[1].x_px);
        assert_eq!(compare_full_scan(&img, &[[60., 85., 70., 95.]]), vec![ordered[1]]);
        ring(&mut img, 0., 55.);
        ring(&mut img, 256., 130.);
        compare_full_scan(&img, &[]);
    }

    #[test]
    fn sparse_rows_preserve_enclosed_open_and_ambiguous_holes() {
        let mut img = RgbImage::new(240, 180);
        attached(&mut img, 60, 90);
        assert_eq!(compare_full_scan(&img, &[]).len(), 1);
        assert!(compare_full_scan(&img, &[[55., 85., 65., 95.]]).is_empty());
        let mut open = img.clone();
        for y in 72..80 { open.put_pixel(60, y, image::Rgb([0; 3])); }
        assert!(compare_full_scan(&open, &[]).is_empty());
        attached(&mut img, 160, 90);
        assert!(compare_full_scan(&img, &[]).is_empty());
    }

    #[test]
    fn attached_red_scenery_recovers_inner_circle_on_light_and_dark() {
        for bg in [[235, 235, 240], [25, 28, 30]] {
            let mut img = RgbImage::from_pixel(240, 180, image::Rgb(bg));
            attached(&mut img, 80, 90);
            let found = hits(&img);
            assert_eq!(found.len(), 1, "{found:?}");
            assert!((found[0].x_px - 80.0).hypot(found[0].y_px - 90.0) < 0.5);
            assert!(!found[0].clipped);
            assert!(!found[0].ordinary);
            assert!(found[0].requires_motion_verification);
            assert!(found[0].score <= 0.75);
            // The red tail makes the original component too wide; success is the fallback.
            let (_, d) = RingColor::default().find_all_diag(&img, &ScreenMap::full(&img, 240.0, 180.0), &[]);
            assert_eq!(d.reason_counts.get("size_out_of_range"), Some(&1));
        }
    }

    #[test]
    fn exterior_row_spans_do_not_seal_a_one_pixel_opening() {
        let bg = image::Rgb([235, 235, 240]);
        let mut img = RgbImage::from_pixel(240, 180, bg);
        attached(&mut img, 80, 90);
        assert_eq!(hits(&img).len(), 1);
        // The inner hole can now reach a blank row through this vertical slit.
        for y in 72..80 { img.put_pixel(80, y, bg); }
        assert!(hits(&img).is_empty());
    }

    #[test]
    fn attached_annulus_respects_exclusions() {
        let mut img = RgbImage::from_pixel(240, 180, image::Rgb([235, 235, 240]));
        attached(&mut img, 80, 90);
        assert!(RingColor::default().find_all(&img, &ScreenMap::full(&img, 240.0, 180.0), &[[75.0, 85.0, 85.0, 95.0]]).is_empty());
    }

    #[test]
    fn multiple_fallback_rings_are_ambiguous() {
        let mut img = RgbImage::from_pixel(240, 180, image::Rgb([235, 235, 240]));
        attached(&mut img, 60, 90);
        attached(&mut img, 160, 90);
        assert!(hits(&img).is_empty());
    }

    #[test]
    fn blocks_discs_square_text_and_circular_holes_are_not_annuli() {
        for shape in 0..4 {
            let mut img = RgbImage::from_pixel(240, 180, image::Rgb([235, 235, 240]));
            for y in 55..125 {
                for x in 45..115 {
                    let r = (x as f64 + 0.5 - 80.0).hypot(y as f64 + 0.5 - 90.0);
                    let red = match shape {
                        0 => true,
                        1 => r <= 17.0,
                        2 => (63..97).contains(&x) && (73..107).contains(&y)
                            && (!(67..93).contains(&x) || !(77..103).contains(&y)),
                        _ => r > 11.5,
                    };
                    if red { img.put_pixel(x, y, RED); }
                }
            }
            // Force the existing CC path to reject the square glyph (it intentionally
            // retains its historical thresholds); the fallback must not recover its hole.
            if shape == 2 {
                for x in 95..125 { img.put_pixel(x, 90, RED); }
            }
            assert!(hits(&img).is_empty(), "shape {shape}");
        }
    }

    #[test]
    fn differential_proof_rejects_static_candidate_switches_and_scene_changes() {
        let mut before = RgbImage::from_pixel(240, 180, image::Rgb([235, 235, 240]));
        ring(&mut before, 80.0, 90.0);
        let mut after = RgbImage::from_pixel(240, 180, image::Rgb([235, 235, 240]));
        ring(&mut after, 92.0, 90.0);
        let map = ScreenMap::full(&before, 240.0, 180.0);
        let detector = RingColor::default();
        assert!(detector.verifies_displacement(&before, &after, &map, (80.0, 90.0), (92.0, 90.0)));
        assert!(detector.verifies_displacement(&after, &before, &map, (92.0, 90.0), (80.0, 90.0)));
        assert!(!detector.verifies_displacement(&before, &before, &map, (80.0, 90.0), (92.0, 90.0)));
        // Two static rings cannot satisfy a requested switch, even if a hint picks one.
        ring(&mut before, 130.0, 90.0);
        assert!(!detector.verifies_displacement(&before, &before, &map, (80.0, 90.0), (130.0, 90.0)));
        let mut changed_scene = RgbImage::from_pixel(240, 180, image::Rgb([24, 26, 30]));
        ring(&mut changed_scene, 92.0, 90.0);
        let mut original = RgbImage::from_pixel(240, 180, image::Rgb([235, 235, 240]));
        ring(&mut original, 80.0, 90.0);
        assert!(!detector.verifies_displacement(&original, &changed_scene, &map, (80.0, 90.0), (92.0, 90.0)));
    }

    #[test]
    fn half_occluded_ring_is_not_reconstructed_from_a_prior() {
        let mut img = RgbImage::from_pixel(240, 180, image::Rgb([235, 235, 240]));
        ring(&mut img, 80.0, 90.0);
        for y in 70..110 {
            for x in 80..105 { img.put_pixel(x, y, image::Rgb([235, 235, 240])); }
        }
        assert!(hits(&img).is_empty());
    }
}
