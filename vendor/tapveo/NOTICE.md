# Tapveo Core components in LumaPort

Copyright 2026 Tapveo Contributors

This directory contains the link, motion, vision and action libraries, tests and a test fixture from [Tapveo Core](https://github.com/tapveo/core/tree/90224201bc008f96984e33631d3ba2736b8ba1c5/host), based on upstream commit `90224201bc008f96984e33631d3ba2736b8ba1c5`.

The [upstream repository license](https://github.com/tapveo/core/blob/90224201bc008f96984e33631d3ba2736b8ba1c5/LICENSE) is Apache License 2.0. The [upstream host workspace](https://github.com/tapveo/core/blob/90224201bc008f96984e33631d3ba2736b8ba1c5/host/Cargo.toml) declares MIT in its Cargo metadata. The reduced workspace here declares Apache-2.0 and includes a [copy of the repository license](LICENSE).

The XIAO ESP32-S3 firmware comes from a separate [v0.4.1 release](https://github.com/tapveo/core/releases/tag/v0.4.1). The [license text at that tag](../../firmware/LICENSE.tapveo-v0.4.1) includes the copyright notice reproduced above. See [third-party components](../../THIRD_PARTY.md) for the firmware source and build process.

## Changes in LumaPort

- Reduced the host workspace to four libraries. The desktop application provides in-memory frames and manages a shared connection to the control board.
- Adapted USB CDC discovery and startup for Windows COM ports, including the ESP32-S3 control-line sequence, and added discovery of macOS callout devices.
- Added cancellation checks before writes and between drag reports. Split text input into short chunks so pausing can stop further input. Redacted typed text and authentication data from timeout diagnostics, omitted action payloads from guard logs and removed automatic frame dumps.
- Shared decoded RGB buffers between the renderer and vision code. Added support for partial detector settings and updated tests to use shared frames and loopback connections.
- Moved desktop calibration out of individual taps. Avoided duplicate waits for acknowledged movement reports. The fast pointer mode uses calibrated motion and can start from a recently detected cursor ring.
- Adjusted live tracking to allow for mirroring delay before correcting off-target positions. The visual loop checks pointer identity and stops if local recovery cannot locate the pointer.

### Desktop changes in LumaPort 0.2.0

- Added optional acknowledged-command timing by category, interruptible motion waits, bounded serial reads, release on cancellation and a distinct ping reply to drain a late acknowledgment. These changes do not introduce automatic input retries.
- Added a desktop pointer path that can start positioning on mouse-down, stream drag positions, and release the mouse on cancellation. Added progress callbacks for acknowledged chunks of escaped ASCII input.
- Added session-bound frame sources, an early settle check for two consistent, fresh, high-confidence detections, and a recent-confirmation policy for repeated targets. Kept the slower recovery path for ambiguous detections.
- Added an opt-in, calibrated two-axis move for compatible gains, bounded report lengths and interior targets. Kept separate axis moves for edges, uncertainty or non-beneficial combinations. Added simulated motion and timing tests.
- Desktop long presses preserve the firmware's 1–2000 ms duration range. Button release failures retain their original error and are marked for the desktop to pause input and invalidate the connection.
- The firmware image and the device command set are unchanged.
- Combined short straight moves into one calibrated report when the predicted landing is within 1.5 points. The visual loop still measures the result before pressing.
- Shortened calibrated split-axis moves and added two-report plans for straight moves that would otherwise take at least three. A recent hidden cursor can wake with a single interior move, subject to post-move verification.
- Added bounded new-frame notifications, detection over sparse colour spans and consistent sample timing for bursty streams. Estimated taps use a tighter one-point planning budget, refresh their starting point from a settled ring and revert to visual positioning on large discrepancies or prolonged drift.
- Separated the two no-button wake reports and used a calibrated excursion where available. Wait for visible departure before correcting a delayed move.
- Filtered ring colours before exact HSV checks, skipped known exterior pixels and shared one search between live tracking and diagnostics. Added complete-ring checks for two-frame arrival and recent repeat confirmation on session-bound streams. Initial pointer searches can wake a hidden pointer sooner. No movement is confirmed by a pre-movement picture.
- Separated pointer rims from similarly coloured controls using local RGB differences. Recovered rings require a verified movement and return before pressing, including when the underlying control stays within the pointer's hue range.
