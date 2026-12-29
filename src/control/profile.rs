use crate::i18n::{msg, Message};
use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use iphone_mcp_action::{config, Config, SourceKind};
use iphone_mcp_motion::{MotionConfig, RecoveryPolicy, Screen};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PhonePreset {
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProfileSummary {
    pub width: u32,
    pub height: u32,
    pub calibrated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SizeSuggestion {
    pub width: u32,
    pub height: u32,
    // MCP has historically returned one string, independent of UI preferences.
    #[serde(serialize_with = "serialize_label")]
    pub label: Message,
    pub calibrated: bool,
}

fn serialize_label<S: serde::Serializer>(
    label: &Message,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(label)
}

pub const PHONE_PRESETS: &[PhonePreset] = &[
    PhonePreset {
        label: "iPhone SE / 8",
        width: 375,
        height: 667,
    },
    PhonePreset {
        label: "iPhone 8 Plus",
        width: 414,
        height: 736,
    },
    PhonePreset {
        label: "iPhone 13 mini / X",
        width: 375,
        height: 812,
    },
    PhonePreset {
        label: "iPhone 11 / XR",
        width: 414,
        height: 896,
    },
    PhonePreset {
        label: "iPhone 14 / 13 / 12",
        width: 390,
        height: 844,
    },
    PhonePreset {
        label: "iPhone 16 / 15 / 14 Pro",
        width: 393,
        height: 852,
    },
    PhonePreset {
        label: "iPhone 16 Pro",
        width: 402,
        height: 874,
    },
    PhonePreset {
        label: "iPhone 14 Plus / 13 PM",
        width: 428,
        height: 926,
    },
    PhonePreset {
        label: "iPhone 16 Plus / 15 PM",
        width: 430,
        height: 932,
    },
    PhonePreset {
        label: "iPhone 16 Pro Max",
        width: 440,
        height: 956,
    },
];

fn legacy(dir: &Path) -> PathBuf {
    dir.with_file_name("iphone-mcp")
}

fn profiles_dir(dir: &Path) -> PathBuf {
    dir.join("profiles")
}

fn profile_path(dir: &Path, width: u32, height: u32) -> PathBuf {
    profiles_dir(dir).join(format!("{width}x{height}.toml"))
}

pub fn valid_size(width: u32, height: u32) -> bool {
    (100..=4096).contains(&width) && (width..=4096).contains(&height)
}

pub fn default_size(dir: &Path) -> (u32, u32) {
    [dir.to_owned(), legacy(dir)]
        .into_iter()
        .find_map(|folder| MotionConfig::load(&folder.join("motion.toml")).ok())
        .map(|m| (m.screen.w as u32, m.screen.h as u32))
        .filter(|&(w, h)| valid_size(w, h))
        .unwrap_or((430, 932))
}

pub fn save(dir: &Path, motion: &MotionConfig) -> Result<()> {
    let (w, h) = (
        motion.screen.w.round() as u32,
        motion.screen.h.round() as u32,
    );
    ensure!(valid_size(w, h), msg::VALID_SIZE);
    ensure!(
        usable(
            motion,
            Screen {
                w: w as f64,
                h: h as f64
            }
        ),
        msg::BAD_CALIBRATION
    );
    let body = format!("# lumaport motion profile ({w}x{h})\n{}", motion.to_toml()?);
    // Load prefers this per-resolution file. Commit it before the legacy mirror.
    let profiles = profiles_dir(dir);
    let filename = format!("{w}x{h}.toml");
    let path = profiles.join(&filename);
    let previous = match fs::read(&path) {
        Ok(old) => Some(old),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).context(msg::PROFILE_READ),
    };
    crate::settings::atomic_write(&profiles, &filename, body.as_bytes())
        .context(msg::PROFILE_SAVE)?;
    if let Err(e) = crate::settings::atomic_write(dir, "motion.toml", body.as_bytes()) {
        // The controller serializes writers. Never leave a rejected candidate
        // as the preferred profile when the mirror could not be written.
        match previous {
            Some(data) => crate::settings::atomic_write(&profiles, &filename, &data)?,
            None => fs::remove_file(path)?,
        }
        return Err(e).context(msg::CALIBRATION_SAVE);
    }
    Ok(())
}

pub fn list_profiles(dir: &Path) -> Vec<ProfileSummary> {
    let mut out = Vec::new();
    let mut push_unique = |m: MotionConfig| {
        let (w, h) = (m.screen.w.round() as u32, m.screen.h.round() as u32);
        if !valid_size(w, h)
            || !usable(
                &m,
                Screen {
                    w: w as f64,
                    h: h as f64,
                },
            )
        {
            return;
        }
        if let Some(existing) = out
            .iter_mut()
            .find(|p: &&mut ProfileSummary| p.width == w && p.height == h)
        {
            existing.calibrated |= m.calibrated;
        } else {
            out.push(ProfileSummary {
                width: w,
                height: h,
                calibrated: m.calibrated,
            });
        }
    };
    if let Ok(entries) = fs::read_dir(profiles_dir(dir)) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("toml") {
                if let Ok(m) = MotionConfig::load(&path) {
                    push_unique(m);
                }
            }
        }
    }
    if let Ok(m) = MotionConfig::load(&dir.join("motion.toml")) {
        push_unique(m);
    }
    out.sort_by_key(|p| (p.width, p.height));
    out
}

pub fn preset_label(width: u32, height: u32) -> Option<&'static str> {
    PHONE_PRESETS
        .iter()
        .find(|p| p.width == width && p.height == height)
        .map(|p| p.label)
}

/// Map an Apple hardware model identifier reported during AirPlay SETUP (e.g. `"iPhone17,2"`)
/// to its exact portrait logical point dimensions and friendly model name.
pub fn suggest_for_model(dir: &Path, model: &str) -> Option<SizeSuggestion> {
    let (label, width, height) = match model.trim() {
        // 375 x 667 (2x)
        "iPhone10,1" | "iPhone10,4" => ("iPhone 8".into(), 375, 667),
        "iPhone12,8" => (msg::SE_SECOND, 375, 667),
        "iPhone14,6" => (msg::SE_THIRD, 375, 667),
        // 414 x 736 (3x)
        "iPhone10,2" | "iPhone10,5" => ("iPhone 8 Plus".into(), 414, 736),
        // 375 x 812 (3x)
        "iPhone10,3" | "iPhone10,6" => ("iPhone X".into(), 375, 812),
        "iPhone11,2" => ("iPhone XS".into(), 375, 812),
        "iPhone12,3" => ("iPhone 11 Pro".into(), 375, 812),
        "iPhone13,1" => ("iPhone 12 mini".into(), 375, 812),
        "iPhone14,4" => ("iPhone 13 mini".into(), 375, 812),
        // 414 x 896
        "iPhone11,4" | "iPhone11,6" => ("iPhone XS Max".into(), 414, 896),
        "iPhone11,8" => ("iPhone XR".into(), 414, 896),
        "iPhone12,1" => ("iPhone 11".into(), 414, 896),
        "iPhone12,5" => ("iPhone 11 Pro Max".into(), 414, 896),
        // 390 x 844 (3x)
        "iPhone13,2" => ("iPhone 12".into(), 390, 844),
        "iPhone13,3" => ("iPhone 12 Pro".into(), 390, 844),
        "iPhone14,2" => ("iPhone 13 Pro".into(), 390, 844),
        "iPhone14,5" => ("iPhone 13".into(), 390, 844),
        "iPhone14,7" => ("iPhone 14".into(), 390, 844),
        "iPhone17,5" => ("iPhone 16e".into(), 390, 844),
        // 428 x 926 (3x)
        "iPhone13,4" => ("iPhone 12 Pro Max".into(), 428, 926),
        "iPhone14,3" => ("iPhone 13 Pro Max".into(), 428, 926),
        "iPhone14,8" => ("iPhone 14 Plus".into(), 428, 926),
        // 393 x 852 (3x)
        "iPhone15,2" => ("iPhone 14 Pro".into(), 393, 852),
        "iPhone15,4" => ("iPhone 15".into(), 393, 852),
        "iPhone16,1" => ("iPhone 15 Pro".into(), 393, 852),
        "iPhone17,3" => ("iPhone 16".into(), 393, 852),
        // 430 x 932 (3x)
        "iPhone15,3" => ("iPhone 14 Pro Max".into(), 430, 932),
        "iPhone15,5" => ("iPhone 15 Plus".into(), 430, 932),
        "iPhone16,2" => ("iPhone 15 Pro Max".into(), 430, 932),
        "iPhone17,4" => ("iPhone 16 Plus".into(), 430, 932),
        // 402 x 874 (3x)
        "iPhone17,1" => ("iPhone 16 Pro".into(), 402, 874),
        "iPhone18,1" => ("iPhone 17 Pro".into(), 402, 874),
        "iPhone18,3" => ("iPhone 17".into(), 402, 874),
        // 420 x 912 (3x)
        "iPhone18,4" => ("iPhone Air".into(), 420, 912),
        // 440 x 956 (3x)
        "iPhone17,2" => ("iPhone 16 Pro Max".into(), 440, 956),
        "iPhone18,2" => ("iPhone 17 Pro Max".into(), 440, 956),
        _ => return None,
    };
    let calibrated = list_profiles(dir)
        .iter()
        .any(|p| p.width == width && p.height == height && p.calibrated);
    Some(SizeSuggestion {
        width,
        height,
        label,
        calibrated,
    })
}

pub fn suggest_for_frame(dir: &Path, frame_w: u32, frame_h: u32) -> Option<SizeSuggestion> {
    if frame_w == 0 || frame_h == 0 {
        return None;
    }
    let (fw, fh) = (frame_w.min(frame_h), frame_w.max(frame_h));
    let frame_aspect = fw as f64 / fh as f64;
    let profiles = list_profiles(dir);

    let exact_scale = |w: u32, h: u32| -> bool {
        [2u32, 3u32]
            .into_iter()
            .any(|s| fw.abs_diff(w.saturating_mul(s)) <= 4 && fh.abs_diff(h.saturating_mul(s)) <= 4)
    };
    let aspect_err = |w: u32, h: u32| -> f64 { ((w as f64 / h as f64) / frame_aspect - 1.0).abs() };

    // 1. Prefer exact pixel-scale match (2x/3x) among presets or saved profiles.
    if let Some(p) = PHONE_PRESETS
        .iter()
        .find(|p| exact_scale(p.width, p.height))
    {
        let calibrated = profiles
            .iter()
            .any(|s| s.width == p.width && s.height == p.height && s.calibrated);
        return Some(SizeSuggestion {
            width: p.width,
            height: p.height,
            label: p.label.into(),
            calibrated,
        });
    }
    if let Some(s) = profiles
        .iter()
        .filter(|s| s.calibrated && exact_scale(s.width, s.height))
        .min_by(|a, b| aspect_err(a.width, a.height).total_cmp(&aspect_err(b.width, b.height)))
    {
        return Some(SizeSuggestion {
            width: s.width,
            height: s.height,
            label: msg::saved_profile(s.width, s.height),
            calibrated: true,
        });
    }

    // 2. Otherwise prefer closest aspect ratio among calibrated profiles (<= 1.5% err).
    if let Some(s) = profiles
        .iter()
        .filter(|s| s.calibrated && aspect_err(s.width, s.height) <= 0.015)
        .min_by(|a, b| aspect_err(a.width, a.height).total_cmp(&aspect_err(b.width, b.height)))
    {
        let label = PHONE_PRESETS
            .iter()
            .find(|p| p.width == s.width && p.height == s.height)
            .map(|p| p.label.into())
            .unwrap_or_else(|| msg::saved_profile(s.width, s.height));
        return Some(SizeSuggestion {
            width: s.width,
            height: s.height,
            label,
            calibrated: true,
        });
    }

    // 3. Closest aspect ratio among standard presets (<= 2% err).
    if let Some(p) = PHONE_PRESETS
        .iter()
        .filter(|p| aspect_err(p.width, p.height) <= 0.02)
        .min_by(|a, b| aspect_err(a.width, a.height).total_cmp(&aspect_err(b.width, b.height)))
    {
        let calibrated = profiles
            .iter()
            .any(|s| s.width == p.width && s.height == p.height && s.calibrated);
        return Some(SizeSuggestion {
            width: p.width,
            height: p.height,
            label: p.label.into(),
            calibrated,
        });
    }

    // 4. Generic fallback for non-standard phones (e.g. Android or custom aspect).
    let scale = if fw >= 1000 {
        3.0
    } else if fw >= 640 {
        2.0
    } else {
        1.0
    };
    let w = ((fw as f64 / scale).round() as u32).clamp(100, 4096);
    let h = ((fh as f64 / scale).round() as u32).clamp(w, 4096);
    Some(SizeSuggestion {
        width: w,
        height: h,
        label: msg::estimated_size(w, h),
        calibrated: profiles
            .iter()
            .any(|s| s.width == w && s.height == h && s.calibrated),
    })
}

fn usable(m: &MotionConfig, screen: Screen) -> bool {
    m.screen == screen
        && (1..=127).contains(&m.step)
        && m.interval_ms.is_none_or(|ms| (1..=100).contains(&ms))
        && (0.1..=15.0).contains(&m.eps_pt)
        && (0.0..=screen.w).contains(&m.home_origin.x)
        && (0.0..=screen.h).contains(&m.home_origin.y)
        && [
            Some(&m.gain_x),
            Some(&m.gain_y),
            m.base_gain_x.as_ref(),
            m.base_gain_y.as_ref(),
        ]
        .into_iter()
        .flatten()
        .all(|c| {
            !c.points.is_empty()
                && c.points.windows(2).all(|a| a[0].0 < a[1].0)
                && c.points.iter().all(|(step, gain)| {
                    (1.0..=127.0).contains(step) && (0.01..=100.0).contains(gain)
                })
        })
}

pub(super) fn load(dir: &Path, width: u32, height: u32) -> Result<(Config, MotionConfig)> {
    ensure!(valid_size(width, height), msg::VALID_SIZE);
    let screen = Screen {
        w: width as f64,
        h: height as f64,
    };
    let old = legacy(dir);
    let old_motion = MotionConfig::load(&old.join("motion.toml"))
        .ok()
        .filter(|m| usable(m, screen));
    let per_res_path = profile_path(dir, width, height);
    let path = dir.join("motion.toml");
    let motion = if per_res_path.exists() {
        let local = MotionConfig::load(&per_res_path).context(msg::PROFILE_READ)?;
        ensure!(usable(&local, screen), msg::invalid_profile(width, height));
        Some(local)
    } else if path.exists() {
        let local = MotionConfig::load(&path).context(msg::CALIBRATION_READ)?;
        if local.screen == screen {
            ensure!(usable(&local, screen), msg::CALIBRATION_CONFIG);
            Some(local)
        } else {
            old_motion.clone()
        }
    } else if let Some(ref m) = old_motion {
        // Only transfer the measured coefficients. The old link, credentials,
        // frame commands, and input macros never become desktop settings.
        save(dir, m).context(msg::IMPORT_FAILED)?;
        Some(m.clone())
    } else {
        None
    }
    .unwrap_or_else(|| MotionConfig {
        screen,
        ..Default::default()
    });

    let mut config = Config::default();
    let old_ring = old_motion.and_then(|_| config::load_config(&old).ok()?.vision.detector.ring);
    let ring = config::load_config(dir)?
        .vision
        .detector
        .ring
        .or(old_ring)
        .unwrap_or_else(|| {
            // Cover iOS AssistiveTouch pointer sizes (~18–54 pt) without swallowing
            // 13 pt folder mini-icons or 60–64 pt Home Screen app icons.
            iphone_mcp_vision::RingColor {
                outer_diameter_pt: 36.0,
                size_tol: 0.50,
                ..Default::default()
            }
        });
    ensure!(
        (8.0..=128.0).contains(&ring.outer_diameter_pt)
            && (0.5..=20.0).contains(&ring.thickness_pt)
            && ring.thickness_pt < ring.outer_diameter_pt / 2.0
            && (0.0..1.0).contains(&ring.size_tol)
            && [ring.min_circularity, ring.min_sat, ring.min_val]
                .iter()
                .all(|x| (0.0..=1.0).contains(x))
            && ring.hue_deg.iter().all(|x| (0.0..=360.0).contains(x)),
        msg::RING_CONFIG
    );
    config.vision.detector.ring = Some(ring);
    config.vision.source = SourceKind::InMemory;
    config.vision.stability.window_ms = 48;
    config.vision.stability.poll_ms = 4;
    config.vision.stability.idle_ms = 120;
    config.vision.stability.timeout_ms = 900;
    config.vision.stability.absent_ms = 240;
    config.tap.probe = iphone_mcp_motion::ProbePolicy::ConfirmedRepeat;
    config.tap.pre_click_ms = 0;
    config.tap.hold_ms = 45;
    config.tap.recovery = RecoveryPolicy::Local;
    config.tap.move_budget_ms = 3500;
    config.tap.edge_bottom_pt = screen.h - 20.0;
    config.tap.edge_approach = motion.calibrated;
    Ok((config, motion))
}
