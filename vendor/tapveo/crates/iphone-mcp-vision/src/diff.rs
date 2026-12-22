//! "Did the screen change?" — block-wise luma difference between two frames, for `wait_change`
//! and for deciding whether a stalled mirror is really static. Pointer rings are masked out by
//! the caller (they move between any two frames and would count as a change).

use image::RgbImage;

#[derive(Debug, Clone)]
pub struct ChangeOpts {
    /// Block edge in frame pixels.
    pub block_px: u32,
    /// A block counts as changed when its mean |Δluma| (0–255) exceeds this.
    pub block_threshold: f32,
    /// Rectangles `[x0, y0, x1, y1]` in frame pixels that are ignored (pointer, status-bar clock …).
    pub exclude_px: Vec<[f64; 4]>,
    /// Only blocks inside this rectangle (frame pixels) are compared.
    pub region_px: Option<[f64; 4]>,
}

impl Default for ChangeOpts {
    fn default() -> Self {
        Self { block_px: 16, block_threshold: 10.0, exclude_px: Vec::new(), region_px: None }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Change {
    /// Changed blocks / compared blocks.
    pub frac: f64,
    pub changed_blocks: usize,
    pub compared_blocks: usize,
    /// Bounding box of the changed blocks, frame pixels `[x0, y0, x1, y1]`.
    pub bbox_px: Option<[u32; 4]>,
    /// The frames have different sizes (rotation, mirror restart): everything changed.
    pub size_changed: bool,
}

fn luma(p: &image::Rgb<u8>) -> f32 {
    0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32
}

fn overlaps(r: &[f64; 4], x0: f64, y0: f64, x1: f64, y1: f64) -> bool {
    x0 < r[2] && x1 > r[0] && y0 < r[3] && y1 > r[1]
}

pub fn frame_change(a: &RgbImage, b: &RgbImage, o: &ChangeOpts) -> Change {
    if a.dimensions() != b.dimensions() {
        return Change { frac: 1.0, changed_blocks: 1, compared_blocks: 1, bbox_px: Some([0, 0, b.width(), b.height()]), size_changed: true };
    }
    let (w, h) = a.dimensions();
    let bs = o.block_px.max(2);
    let (mut changed, mut compared) = (0usize, 0usize);
    let mut bbox: Option<[u32; 4]> = None;
    let mut by = 0;
    while by < h {
        let mut bx = 0;
        while bx < w {
            let (x1, y1) = ((bx + bs).min(w), (by + bs).min(h));
            let (fx0, fy0, fx1, fy1) = (bx as f64, by as f64, x1 as f64, y1 as f64);
            let skip = o.exclude_px.iter().any(|r| overlaps(r, fx0, fy0, fx1, fy1)) || o.region_px.is_some_and(|r| !overlaps(&r, fx0, fy0, fx1, fy1));
            if !skip {
                compared += 1;
                let mut sum = 0.0f32;
                for y in by..y1 {
                    for x in bx..x1 {
                        sum += (luma(a.get_pixel(x, y)) - luma(b.get_pixel(x, y))).abs();
                    }
                }
                if sum / ((x1 - bx) * (y1 - by)) as f32 > o.block_threshold {
                    changed += 1;
                    let bb = bbox.get_or_insert([bx, by, x1, y1]);
                    bb[0] = bb[0].min(bx);
                    bb[1] = bb[1].min(by);
                    bb[2] = bb[2].max(x1);
                    bb[3] = bb[3].max(y1);
                }
            }
            bx += bs;
        }
        by += bs;
    }
    Change { frac: if compared == 0 { 0.0 } else { changed as f64 / compared as f64 }, changed_blocks: changed, compared_blocks: compared, bbox_px: bbox, size_changed: false }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn base() -> RgbImage {
        RgbImage::from_pixel(160, 320, Rgb([240, 240, 240]))
    }

    fn fill(img: &mut RgbImage, x0: u32, y0: u32, w: u32, h: u32, c: [u8; 3]) {
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                img.put_pixel(x, y, Rgb(c));
            }
        }
    }

    #[test]
    fn identical_frames_have_no_change() {
        let c = frame_change(&base(), &base(), &ChangeOpts::default());
        assert_eq!(c.changed_blocks, 0);
        assert_eq!(c.frac, 0.0);
        assert!(c.bbox_px.is_none());
    }

    #[test]
    fn small_jpeg_noise_is_ignored_but_a_real_change_is_found_with_its_bbox() {
        let a = base();
        let mut noisy = base();
        for (i, p) in noisy.pixels_mut().enumerate() {
            let d = (i % 5) as u8; // up to 4 levels
            *p = Rgb([240 - d, 240 - d, 240 - d]);
        }
        assert_eq!(frame_change(&a, &noisy, &ChangeOpts::default()).changed_blocks, 0);
        let mut b = noisy.clone();
        fill(&mut b, 32, 64, 48, 32, [20, 20, 20]);
        let c = frame_change(&a, &b, &ChangeOpts::default());
        assert_eq!(c.changed_blocks, 6); // 3 × 2 blocks of 16 px
        assert_eq!(c.bbox_px, Some([32, 64, 80, 96]));
        assert!((c.frac - 6.0 / 200.0).abs() < 1e-9);
    }

    #[test]
    fn excluded_and_out_of_region_areas_do_not_count() {
        let a = base();
        let mut b = base();
        fill(&mut b, 32, 64, 32, 32, [0, 0, 0]);
        let ex = ChangeOpts { exclude_px: vec![[20.0, 50.0, 80.0, 110.0]], ..Default::default() };
        assert_eq!(frame_change(&a, &b, &ex).changed_blocks, 0);
        let region = ChangeOpts { region_px: Some([0.0, 200.0, 160.0, 320.0]), ..Default::default() };
        let c = frame_change(&a, &b, &region);
        assert_eq!(c.changed_blocks, 0);
        assert!(c.compared_blocks < 200);
    }

    #[test]
    fn a_different_size_counts_as_a_full_change() {
        let c = frame_change(&base(), &RgbImage::new(320, 160), &ChangeOpts::default());
        assert!(c.size_changed);
        assert_eq!(c.frac, 1.0);
    }
}
