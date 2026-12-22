//! Persistent motion settings + calibration (TOML).

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{GainCurve, Point};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    pub w: f64,
    pub h: f64,
}

impl Default for Screen {
    /// iPhone 16 Plus, portrait, logical points.
    fn default() -> Self {
        Self { w: 430.0, h: 932.0 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionConfig {
    pub screen: Screen,
    /// Counts per mouse report. Keep it fixed: changing it changes the effective gain.
    pub step: u8,
    /// Report interval; `None` = firmware `auto` (aligned to the BLE connection interval).
    pub interval_ms: Option<u16>,
    pub gain_x: GainCurve,
    pub gain_y: GainCurve,
    /// Where `home` leaves the pointer centre (pt). (0, 0) unless measured otherwise.
    pub home_origin: Point,
    /// Re-home before every open-loop move (no drift accumulation). Recommended until closed loop.
    pub rehome_every_move: bool,
    /// Closed loop: stop when within this many points.
    pub eps_pt: f64,
    pub max_corrections: u32,
    /// True once a calibration has been stored.
    pub calibrated: bool,
    /// Gain curves as calibrated (before online adaptation); the adaptation stays within 0.7-1.4x of them.
    pub base_gain_x: Option<GainCurve>,
    pub base_gain_y: Option<GainCurve>,
    /// Frame size (px) the calibration was made with; a different size (rotation, other phone or
    /// mirroring resolution) triggers an automatic recalibration.
    pub calib_frame: Option<(u32, u32)>,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            screen: Screen::default(),
            step: 10,
            interval_ms: None,
            gain_x: GainCurve::default(),
            gain_y: GainCurve::default(),
            home_origin: Point::new(0.0, 0.0),
            rehome_every_move: true,
            eps_pt: 3.0,
            max_corrections: 3,
            calibrated: false,
            base_gain_x: None,
            base_gain_y: None,
            calib_frame: None,
        }
    }
}

impl MotionConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let s =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        toml::from_str(&s).with_context(|| format!("parse {}", path.display()))
    }
    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }
}
