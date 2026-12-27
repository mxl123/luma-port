//! Synchronous macOS VideoToolbox H.264 hardware decoder for one complete access unit per call.
use super::{nv12::Output, Picture};
use std::{ffi::c_void, io, ptr::NonNull};

unsafe extern "C" {
    fn vt_create(annex_b: *const u8, len: u32, out: *mut *mut c_void) -> i32;
    fn vt_decode(dec: *mut c_void, data: *const u8, len: u32, avcc: i32, frame: *mut c_void)
        -> i32;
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

    pub fn decode(&mut self, data: &[u8]) -> io::Result<Option<Picture>> {
        self.submit(data, false)
    }

    pub fn decode_avcc(&mut self, data: &[u8]) -> io::Result<Option<Picture>> {
        self.submit(data, true)
    }

    fn submit(&mut self, data: &[u8], avcc: bool) -> io::Result<Option<Picture>> {
        if data.is_empty() || data.len() > 16 * 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut output = Output::default();
        // SAFETY: decode reads the access unit and writes only to this
        // exclusive slot while the native pixel planes are locked.
        let status = unsafe {
            vt_decode(
                self.raw.as_ptr(),
                data.as_ptr(),
                data.len() as u32,
                i32::from(avcc),
                output.as_ptr(),
            )
        };
        check(status)?;
        Ok(output.0)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: raw was returned by vt_create and is owned exclusively by this Decoder.
        unsafe { vt_close(self.raw.as_ptr()) }
    }
}
