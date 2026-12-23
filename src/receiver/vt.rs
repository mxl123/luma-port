//! Synchronous macOS VideoToolbox H.264 hardware decoder for one Annex B access unit per call.
//! The decoder owns its output buffer until the next mutable call or drop.
use std::{ffi::c_void, io, ptr::NonNull};

#[repr(C)]
#[derive(Default)]
struct VtFrame {
    pixels: *const u8,
    width: u32,
    height: u32,
}

unsafe extern "C" {
    fn vt_create(annex_b: *const u8, len: u32, out: *mut *mut c_void) -> i32;
    fn vt_decode(dec: *mut c_void, annex_b: *const u8, len: u32, frame: *mut VtFrame) -> i32;
    fn vt_close(dec: *mut c_void);
}

pub struct Decoder {
    raw: NonNull<c_void>,
}

// All native calls require exclusive mutable access through &mut self.
unsafe impl Send for Decoder {}
unsafe impl Sync for Decoder {}

fn check(status: i32) -> io::Result<()> {
    if status != 0 {
        return Err(io::Error::other(format!(
            "macOS VideoToolbox 解码失败 (OSStatus {status})"
        )));
    }
    Ok(())
}

pub struct Frame<'a> {
    w: usize,
    h: usize,
    rgb: &'a [u8],
}

impl Frame<'_> {
    pub fn into_rgb(self) -> super::Picture {
        (self.w as u32, self.h as u32, self.rgb.to_vec())
    }
}

impl Decoder {
    pub fn new(config: &[u8]) -> io::Result<Self> {
        if config.is_empty() || config.len() > 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut raw = std::ptr::null_mut();
        // SAFETY: vt_create initializes raw on success and frees on error.
        check(unsafe { vt_create(config.as_ptr(), config.len() as u32, &mut raw) })?;
        let raw =
            NonNull::new(raw).ok_or_else(|| io::Error::other("无可用的 VideoToolbox 解码器"))?;
        Ok(Self { raw })
    }

    pub fn decode(&mut self, data: &[u8]) -> io::Result<Option<Frame<'_>>> {
        if data.is_empty() || data.len() > 16 * 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut raw = VtFrame::default();
        // SAFETY: vt_decode borrows data for the duration of this call and
        // writes output into the decoder-owned RGB buffer.
        check(unsafe {
            vt_decode(
                self.raw.as_ptr(),
                data.as_ptr(),
                data.len() as u32,
                &mut raw,
            )
        })?;
        if raw.pixels.is_null() {
            return Ok(None);
        }
        let (w, h) = (raw.width as usize, raw.height as usize);
        if !(2..=4096).contains(&w) || !(2..=4096).contains(&h) || w * h > 4096 * 2160 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // SAFETY: vt_decode populated exactly w * h * 3 bytes of RGB data.
        let rgb = unsafe { std::slice::from_raw_parts(raw.pixels, w * h * 3) };
        Ok(Some(Frame { w, h, rgb }))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: raw was returned by vt_create and is owned exclusively by this Decoder.
        unsafe { vt_close(self.raw.as_ptr()) }
    }
}
