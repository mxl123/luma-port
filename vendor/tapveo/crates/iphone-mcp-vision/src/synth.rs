//! Synthetic test frames: UI-like backgrounds and an AssistiveTouch-like pointer
//! (translucent grey disc with a slightly darker rim, anti-aliased).

use image::{Rgb, RgbImage};

pub struct Lcg(pub u64);
impl Lcg {
    pub fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    pub fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + self.next_u32() % (hi - lo).max(1)
    }
}

/// A "phone screen": vertical gradient, cards, text-like strokes, a few round icons.
pub fn background(w: u32, h: u32, seed: u64) -> RgbImage {
    let mut rng = Lcg(seed);
    let mut img = RgbImage::from_fn(w, h, |_, y| {
        let t = y as f32 / h as f32;
        Rgb([(240.0 - 60.0 * t) as u8, (240.0 - 30.0 * t) as u8, 250])
    });
    for _ in 0..12 {
        let (x0, y0) = (rng.range(0, w), rng.range(0, h));
        let (cw, ch) = (rng.range(w / 8, w / 2), rng.range(h / 30, h / 8));
        let c = Rgb([rng.range(30, 255) as u8, rng.range(30, 255) as u8, rng.range(30, 255) as u8]);
        fill_rect(&mut img, x0, y0, cw, ch, c);
    }
    for _ in 0..60 {
        let (x0, y0) = (rng.range(0, w), rng.range(0, h));
        let len = rng.range(w / 20, w / 4);
        fill_rect(&mut img, x0, y0, len, (h / 400).max(2), Rgb([20, 20, 30]));
    }
    img
}

pub fn fill_rect(img: &mut RgbImage, x0: u32, y0: u32, w: u32, h: u32, c: Rgb<u8>) {
    for y in y0..(y0 + h).min(img.height()) {
        for x in x0..(x0 + w).min(img.width()) {
            img.put_pixel(x, y, c);
        }
    }
}

fn blend(p: &mut Rgb<u8>, c: [f32; 3], a: f32) {
    for (v, c) in p.0.iter_mut().zip(c) {
        *v = (*v as f32 * (1.0 - a) + c * a).round().clamp(0.0, 255.0) as u8;
    }
}

/// Disc of radius `r` px at (cx, cy) — fill colour `fill` at opacity `alpha`, rim 1.5 px.
pub fn draw_disc(img: &mut RgbImage, cx: f64, cy: f64, r: f64, fill: [f32; 3], alpha: f32, rim: Option<([f32; 3], f32)>) {
    let (x0, x1) = ((cx - r - 2.0).floor().max(0.0) as u32, ((cx + r + 2.0).ceil() as u32).min(img.width() - 1));
    let (y0, y1) = ((cy - r - 2.0).floor().max(0.0) as u32, ((cy + r + 2.0).ceil() as u32).min(img.height() - 1));
    for y in y0..=y1 {
        for x in x0..=x1 {
            // 4x4 supersampling for coverage
            let (mut inside, mut on_rim) = (0, 0);
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f64 + (sx as f64 + 0.5) / 4.0 - cx;
                    let py = y as f64 + (sy as f64 + 0.5) / 4.0 - cy;
                    let d = (px * px + py * py).sqrt();
                    if d <= r {
                        inside += 1;
                        if d > r - 1.5 {
                            on_rim += 1;
                        }
                    }
                }
            }
            if inside == 0 {
                continue;
            }
            let p = img.get_pixel_mut(x, y);
            blend(p, fill, alpha * inside as f32 / 16.0);
            if let Some((rc, ra)) = rim {
                blend(p, rc, ra * on_rim as f32 / 16.0);
            }
        }
    }
}

/// AssistiveTouch-like pointer.
pub fn draw_pointer(img: &mut RgbImage, cx: f64, cy: f64, r: f64) {
    draw_disc(img, cx, cy, r, [110.0, 110.0, 110.0], 0.55, Some(([60.0, 60.0, 60.0], 0.5)));
}
