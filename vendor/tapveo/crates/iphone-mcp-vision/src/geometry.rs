//! Frame pixels ↔ iPhone logical points.

use image::RgbImage;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PxRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Maps the phone screen region inside a frame to logical points. UxPlay frames are usually
/// exactly the phone screen, but a sink may letterbox (black bars) — [`ScreenMap::detect`]
/// finds the non-black content rectangle.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScreenMap {
    pub content: PxRect,
    pub screen_w_pt: f64,
    pub screen_h_pt: f64,
}

impl ScreenMap {
    pub fn full(img: &RgbImage, w_pt: f64, h_pt: f64) -> Self {
        Self { content: PxRect { x: 0, y: 0, w: img.width(), h: img.height() }, screen_w_pt: w_pt, screen_h_pt: h_pt }
    }

    /// Trim uniform near-black borders. `w_pt × h_pt` is the portrait size; a frame whose content
    /// is landscape (the phone was rotated, or UxPlay sends the rotated picture) maps onto the
    /// swapped size (see [`ScreenMap::landscape`]). Falls back to the full frame when the content
    /// is too small (e.g. the phone shows a black screen) or matches neither aspect.
    pub fn detect(img: &RgbImage, w_pt: f64, h_pt: f64) -> Self {
        let (w, h) = img.dimensions();
        let full_for = |rw: u32, rh: u32| {
            if rw > rh {
                Self::full(img, h_pt, w_pt)
            } else {
                Self::full(img, w_pt, h_pt)
            }
        };
        let full = full_for(w, h);
        // A frame that already has the screen's aspect (UxPlay scales the picture to exactly the
        // phone screen) has no borders: trimming "black" margins would then crop the app's own black
        // UI (e.g. Calculator) and mis-map every point (measured: 1.072 instead of 1.158 px/pt).
        // Check the aspect ratio before scanning pixels so matching frames take O(1) time.
        let fa = w as f64 / h as f64;
        if (fa / (w_pt / h_pt) - 1.0).abs() <= 0.02 || (fa / (h_pt / w_pt) - 1.0).abs() <= 0.02 {
            return full;
        }
        let raw = img.as_raw();
        let stride = w as usize * 3;
        let bright = |x: u32, y: u32| {
            let i = y as usize * stride + x as usize * 3;
            raw[i] as u32 + raw[i + 1] as u32 + raw[i + 2] as u32 > 3 * 16
        };
        let row_has = |y: u32| (0..w).step_by(2).filter(|&x| bright(x, y)).count() > (w as usize / 200).max(1);
        let col_has = |x: u32| (0..h).step_by(2).filter(|&y| bright(x, y)).count() > (h as usize / 200).max(1);
        let top = (0..h).find(|&y| row_has(y));
        let bottom = (0..h).rev().find(|&y| row_has(y));
        let left = (0..w).find(|&x| col_has(x));
        let right = (0..w).rev().find(|&x| col_has(x));
        let (Some(t), Some(b), Some(l), Some(r)) = (top, bottom, left, right) else { return full };
        let rect = PxRect { x: l, y: t, w: r - l + 1, h: b - t + 1 };
        if rect.w < w / 4 || rect.h < h / 4 {
            return full;
        }
        let aspect = rect.w as f64 / rect.h as f64;
        let close = |want: f64| (aspect / want - 1.0).abs() <= 0.08;
        if close(w_pt / h_pt) {
            Self { content: rect, ..Self::full(img, w_pt, h_pt) }
        } else if close(h_pt / w_pt) {
            Self { content: rect, ..Self::full(img, h_pt, w_pt) }
        } else {
            full
        }
    }

    /// True when the mapped screen is wider than tall (the phone is in landscape).
    pub fn landscape(&self) -> bool {
        self.screen_w_pt > self.screen_h_pt
    }

    pub fn px_per_pt(&self) -> f64 {
        self.content.w as f64 / self.screen_w_pt
    }

    pub fn px_to_pt(&self, x: f64, y: f64) -> (f64, f64) {
        (
            (x - self.content.x as f64) * self.screen_w_pt / self.content.w as f64,
            (y - self.content.y as f64) * self.screen_h_pt / self.content.h as f64,
        )
    }

    pub fn pt_to_px(&self, x: f64, y: f64) -> (f64, f64) {
        (
            x * self.content.w as f64 / self.screen_w_pt + self.content.x as f64,
            y * self.content.h as f64 / self.screen_h_pt + self.content.y as f64,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_letterbox_and_maps() {
        // 1080x1920 frame, phone content 860x1864 centred-ish with black bars.
        let mut img = RgbImage::new(1080, 1920);
        for y in 28..28 + 1864 {
            for x in 110..110 + 860 {
                img.put_pixel(x, y, image::Rgb([200, 180, 160]));
            }
        }
        let m = ScreenMap::detect(&img, 430.0, 932.0);
        assert_eq!(m.content, PxRect { x: 110, y: 28, w: 860, h: 1864 });
        let (x, y) = m.px_to_pt(110.0 + 430.0, 28.0 + 932.0);
        assert!((x - 215.0).abs() < 1e-9 && (y - 466.0).abs() < 1e-9);
        let (px, py) = m.pt_to_px(x, y);
        assert!((px - 540.0).abs() < 1e-9 && (py - 960.0).abs() < 1e-9);
        assert!(!m.landscape());
        // A frame with exactly the screen's aspect is never trimmed, even with big black areas.
        let mut calc = RgbImage::new(498, 1080);
        for y in 500..900 {
            for x in 50..400 {
                calc.put_pixel(x, y, image::Rgb([200, 200, 200]));
            }
        }
        let m = ScreenMap::detect(&calc, 430.0, 932.0);
        assert_eq!(m.content, PxRect { x: 0, y: 0, w: 498, h: 1080 });
        // All black: full frame.
        assert_eq!(ScreenMap::detect(&RgbImage::new(100, 200), 430.0, 932.0).content.w, 100);
        // Landscape: 1920x886 frame fully covered.
        let mut ls = RgbImage::new(1920, 886);
        for p in ls.pixels_mut() {
            *p = image::Rgb([90, 120, 200]);
        }
        let m = ScreenMap::detect(&ls, 430.0, 932.0);
        assert!(m.landscape());
        assert_eq!((m.screen_w_pt, m.screen_h_pt), (932.0, 430.0));
        let (x, y) = m.px_to_pt(1920.0, 886.0);
        assert!((x - 932.0).abs() < 1e-9 && (y - 430.0).abs() < 1e-9);
    }
}
