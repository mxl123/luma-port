//! Vision: where frames come from, how frame pixels map to iPhone points, and where the
//! AssistiveTouch pointer is. Pure Rust (`image` crate), no OpenCV.
//!
//! * [`source`]: the [`FrameSource`] trait and implementations
//!   - [`ImageFileSource`]: one image file, re-read on every grab. This is also the **live**
//!     path: UxPlay's GStreamer sink writes the newest frame to that file
//!     (`-vs "jpegenc ! multifilesink location=…/frame.jpg"`, see docs/vision.md).
//!   - [`DirSource`]: a directory of PNG/JPEG files (newest, or replay in order).
//!   - [`MjpegStreamSource`]: concatenated JPEGs from a pipe/FIFO or a child process stdout
//!     (e.g. `gst-launch-1.0 -q v4l2src … ! jpegenc ! fdsink` on a v4l2loopback device).
//! * [`geometry`]: [`ScreenMap`] between frame pixels and logical points (handles letterboxing).
//! * [`cursor`]: [`CursorDetector`] — disc template matching (normalised cross-correlation),
//!   optionally restricted to the frame difference and to a window around a predicted position.

pub mod cursor;
pub mod diff;
pub mod geometry;
pub mod ring;
pub mod source;
#[doc(hidden)]
pub mod synth;

pub use cursor::{CursorDetector, Detection};
pub use geometry::{PxRect, ScreenMap};
pub use ring::{RingColor, RingHit};
pub use source::{encode_image, DirSource, Frame, FrameSource, ImageFileSource, LiveFrame, LiveObserver, LiveSnapshot, MeasurementSubscription, MjpegStreamSource, StreamStats};
pub use image;
