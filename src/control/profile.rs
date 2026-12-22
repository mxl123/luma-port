use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use iphone_mcp_action::{config, Config, SourceKind};
use iphone_mcp_motion::{MotionConfig, RecoveryPolicy, Screen};

fn legacy(dir: &Path) -> PathBuf {
    dir.with_file_name("iphone-mcp")
}

fn valid_size(width: u32, height: u32) -> bool {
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
    ensure!(
        valid_size(width, height),
        "请设置有效的竖屏坐标尺寸（100–4096）"
    );
    let screen = Screen {
        w: width as f64,
        h: height as f64,
    };
    let old = legacy(dir);
    let old_motion = MotionConfig::load(&old.join("motion.toml"))
        .ok()
        .filter(|m| usable(m, screen));
    let path = dir.join("motion.toml");
    let motion = if path.exists() {
        let local = MotionConfig::load(&path).context("无法读取当前标定数据")?;
        if local.screen == screen {
            ensure!(
                usable(&local, screen),
                "当前标定参数无效，请检查 motion.toml"
            );
            Some(local)
        } else {
            old_motion.clone()
        }
    } else if let Some(ref m) = old_motion {
        // Only transfer the measured coefficients. The old link, credentials,
        // frame commands, and input macros never become desktop settings.
        config::save_motion(dir, m).context("无法保存导入的指针标定")?;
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
        .unwrap_or_default();
    ensure!(
        (8.0..=128.0).contains(&ring.outer_diameter_pt)
            && (0.5..=20.0).contains(&ring.thickness_pt)
            && ring.thickness_pt < ring.outer_diameter_pt / 2.0
            && (0.0..1.0).contains(&ring.size_tol)
            && [ring.min_circularity, ring.min_sat, ring.min_val]
                .iter()
                .all(|x| (0.0..=1.0).contains(x))
            && ring.hue_deg.iter().all(|x| (0.0..=360.0).contains(x)),
        "指针圆环参数无效，请检查 config.toml"
    );
    config.vision.detector.ring = Some(ring);
    config.vision.source = SourceKind::InMemory;
    config.vision.stability.window_ms = 64;
    config.vision.stability.poll_ms = 8;
    config.vision.stability.idle_ms = 140;
    config.vision.stability.timeout_ms = 900;
    config.vision.stability.absent_ms = 260;
    config.tap.pre_click_ms = 8;
    config.tap.hold_ms = 45;
    config.tap.recovery = RecoveryPolicy::Local;
    config.tap.move_budget_ms = 3500;
    config.tap.edge_bottom_pt = screen.h - 20.0;
    config.tap.edge_approach = motion.calibrated;
    Ok((config, motion))
}
