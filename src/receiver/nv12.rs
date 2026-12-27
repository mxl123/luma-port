//! Convert a locked, potentially cropped NV12 surface straight into the owned
//! RGB frame shared by preview, vision and MCP. No native RGB scratch or copy.
use super::Picture;
use std::ffi::c_void;
use yuv::{yuv_nv12_to_rgb, YuvBiPlanarImage, YuvConversionMode, YuvRange, YuvStandardMatrix};

#[derive(Default)]
pub(super) struct Output(pub Option<Picture>);

impl Output {
    pub fn as_ptr(&mut self) -> *mut c_void {
        std::ptr::from_mut(self).cast()
    }
}

// SAFETY: the native decoders receive an exclusive Output for one synchronous
// call. A Windows format change can invalidate an already decoded older sample.
#[unsafe(no_mangle)]
unsafe extern "C" fn luma_clear_picture(out: *mut c_void) {
    unsafe {
        (*out.cast::<Output>()).0 = None;
    }
}

// SAFETY: the native caller keeps both planes locked, supplies at least
// (rows - 1) * stride + width readable bytes per plane, and never retains out.
#[unsafe(no_mangle)]
unsafe extern "C" fn luma_store_nv12(
    out: *mut c_void,
    y: *const u8,
    y_stride: usize,
    uv: *const u8,
    uv_stride: usize,
    width: usize,
    height: usize,
) -> i32 {
    if out.is_null()
        || y.is_null()
        || uv.is_null()
        || !(2..=4096).contains(&width)
        || !(2..=4096).contains(&height)
        || (width | height) & 1 != 0
        || width * height > 4096 * 2160
        || !(width..=16384).contains(&y_stride)
        || !(width..=16384).contains(&uv_stride)
    {
        return 0;
    }
    // Do not include the last row's trailing padding: after an aperture crop
    // that memory may already be outside the media buffer.
    let plane = |ptr, stride, rows: usize| unsafe {
        std::slice::from_raw_parts(ptr, (rows - 1) * stride + width)
    };
    let y = plane(y, y_stride, height);
    let uv = plane(uv, uv_stride, height / 2);
    let mut rgb = vec![0; width * height * 3];
    // The SIMD converter consumes whole strides. When a native row is
    // padded, the last two visible rows may have no trailing pad to borrow.
    let rows = if y_stride == width && uv_stride == width {
        height
    } else {
        height - 2
    };
    if rows > 0 {
        let planes = YuvBiPlanarImage {
            y_plane: &y[..rows * y_stride],
            y_stride: y_stride as u32,
            uv_plane: &uv[..rows / 2 * uv_stride],
            uv_stride: uv_stride as u32,
            width: width as u32,
            height: rows as u32,
        };
        if yuv_nv12_to_rgb(
            &planes,
            &mut rgb[..rows * width * 3],
            (width * 3) as u32,
            YuvRange::Limited,
            YuvStandardMatrix::Bt601,
            YuvConversionMode::Balanced,
        )
        .is_err()
        {
            return 0;
        }
    }
    for row in rows..height {
        let chroma = &uv[row / 2 * uv_stride..];
        for x in 0..width {
            let u = i32::from(chroma[x & !1]) - 128;
            let v = i32::from(chroma[x | 1]) - 128;
            let luma = 298 * (i32::from(y[row * y_stride + x]) - 16) + 128;
            let pixel = (row * width + x) * 3;
            for (i, offset) in [409 * v, -100 * u - 208 * v, 516 * u]
                .into_iter()
                .enumerate()
            {
                rgb[pixel + i] = ((luma + offset) >> 8).clamp(0, 255) as u8;
            }
        }
    }
    unsafe {
        (*out.cast::<Output>()).0 = Some((width as u32, height as u32, rgb));
    }
    1
}

#[test]
fn cropped_nv12_padded_strides_and_small_tail_match_bt601() {
    // The last row ends immediately after the last visible pixel.
    for w in [2usize, 26, 34, 322, 884] {
        let h = 10;
        let ys = w + 18;
        let uvs = w + 14;
        let y: Vec<u8> = (0..(h - 1) * ys + w)
            .map(|i| (16 + i % 220) as u8)
            .collect();
        let uv: Vec<u8> = (0..(h / 2 - 1) * uvs + w)
            .map(|i| (16 + i * 7 % 225) as u8)
            .collect();
        let mut output = Output::default();
        assert_eq!(
            unsafe { luma_store_nv12(output.as_ptr(), y.as_ptr(), ys, uv.as_ptr(), uvs, w, h) },
            1
        );
        let (width, height, rgb) = output.0.as_ref().unwrap();
        assert_eq!(
            (*width, *height, rgb.len()),
            (w as u32, h as u32, w * h * 3)
        );
        for row in 0..h {
            for col in 0..w {
                let luma = (i32::from(y[row * ys + col]) - 16) * 298 + 128;
                let at = row / 2 * uvs + (col & !1);
                let (u, v) = (i32::from(uv[at]) - 128, i32::from(uv[at + 1]) - 128);
                for (i, color) in [409 * v, -100 * u - 208 * v, 516 * u]
                    .into_iter()
                    .enumerate()
                {
                    let expected = ((color + luma) >> 8).clamp(0, 255) as u8;
                    assert!(
                        rgb[(row * w + col) * 3 + i].abs_diff(expected) <= 1,
                        "w={w}, row={row}, col={col}, channel={i}, expected={expected}, got={}",
                        rgb[(row * w + col) * 3 + i]
                    );
                }
            }
        }
        unsafe {
            luma_clear_picture(output.as_ptr());
        }
        assert!(output.0.is_none());
        assert_eq!(
            unsafe { luma_store_nv12(output.as_ptr(), y.as_ptr(), w - 1, uv.as_ptr(), uvs, w, h) },
            0
        );
    }
}
