//! Synchronous Windows H.264 decoder for one Annex B access unit per call.
//! The decoder owns its output until the next mutable call or drop.
use std::{ffi::c_void, io, ptr::NonNull};

#[repr(C)]
#[derive(Default)]
struct RawFrame {
    pixels: *const u8,
    width: u32,
    height: u32,
}

unsafe extern "C" {
    fn mf_create(out: *mut *mut c_void) -> i32;
    fn mf_decode(dec: *mut c_void, data: *const u8, len: u32, frame: *mut RawFrame) -> i32;
    fn mf_close(dec: *mut c_void);
}

pub struct Decoder {
    raw: NonNull<c_void>,
    headers: Vec<u8>,
}

// The transform runs in the implicit MTA held by CoIncrementMTAUsage.
// All native calls that touch the object require exclusive access.
unsafe impl Send for Decoder {}
unsafe impl Sync for Decoder {}

fn check(hr: i32) -> io::Result<()> {
    if hr < 0 {
        return Err(io::Error::other(format!(
            "Windows H.264 解码失败 (0x{hr:08X})"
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
    pub fn new() -> io::Result<Self> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: C++ sets raw on success and frees failed initializations.
        check(unsafe { mf_create(&mut raw) })?;
        let raw = NonNull::new(raw).ok_or_else(|| io::Error::other("无可用的 H.264 解码器"))?;
        Ok(Self {
            raw,
            headers: Vec::new(),
        })
    }

    pub fn decode(&mut self, data: &[u8]) -> io::Result<Option<Frame<'_>>> {
        if data.is_empty() || data.len() > 16 * 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // A standalone SPS/PPS must be submitted in the same sample as the
        // next picture. The receiver normalizes NALs to four-byte start codes.
        if data.starts_with(&[0, 0, 0, 1])
            && data.get(4).is_some_and(|b| b & 31 == 7)
            && !data
                .windows(4)
                .any(|s| s[..3] == [0, 0, 1] && matches!(s[3] & 31, 1..=5))
        {
            self.headers.clear();
            self.headers.extend_from_slice(data);
            return Ok(None);
        }
        let packet = if self.headers.is_empty() {
            data
        } else {
            self.headers.extend_from_slice(data);
            &self.headers
        };
        let mut raw = RawFrame::default();
        // SAFETY: the transform copies packet before returning and writes raw
        // only for this call. The borrowed frame prevents another call.
        let hr = unsafe {
            mf_decode(
                self.raw.as_ptr(),
                packet.as_ptr(),
                packet.len() as u32,
                &mut raw,
            )
        };
        self.headers.clear();
        check(hr)?;
        if raw.pixels.is_null() {
            return Ok(None);
        }
        let (w, h) = (raw.width as usize, raw.height as usize);
        if !(2..=4096).contains(&w) || !(2..=4096).contains(&h) || w * h > 4096 * 2160 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // SAFETY: the native decoder has initialized exactly w*h RGB triples.
        let rgb = unsafe { std::slice::from_raw_parts(raw.pixels, w * h * 3) };
        Ok(Some(Frame { w, h, rgb }))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: raw was returned by mf_create and is owned by this decoder.
        unsafe { mf_close(self.raw.as_ptr()) }
    }
}
