//! No real serial port, network board, phone or user profile is touched.
use super::*;
use image::{Rgb, RgbImage};
use iphone_mcp_link::mock::MockTransport;
use iphone_mcp_motion::{MotionConfig, Screen};
use std::{fs, time::SystemTime};

#[derive(Default, Clone)]
struct Rig {
    lines: Arc<Mutex<Vec<String>>>,
    position: Arc<Mutex<(i32, i32)>>,
}

impl Rig {
    fn connect(
        &self,
        controller: &Control,
        hook: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Value> {
        let hook = Arc::new(hook);
        let fake = self.clone();
        controller.connect_with(
            || {
                Ok(Client::new(move || {
                    let (rig, hook) = (fake.clone(), hook.clone());
                    Ok(Box::new(MockTransport::new(move |line| {
                        rig.lines.lock().unwrap().push(line.to_string());
                        hook(line);
                        if line == "status" {
                            return vec![
                                "# ble secured".into(),
                                "ok route=ble ble=secured interval_ms=auto(15)".into(),
                            ];
                        }
                        if let Some(movement) = line.strip_prefix("move ") {
                            let (x, y) = movement.split_once(' ').unwrap();
                            let mut p = rig.position.lock().unwrap();
                            p.0 += x.parse::<i32>().unwrap();
                            p.1 += y.parse::<i32>().unwrap();
                        }
                        vec!["ok".into()]
                    })))
                }))
            },
            430,
            932,
        )
    }

    fn count(&self, prefix: &str) -> usize {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with(prefix))
            .count()
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        Self(std::env::temp_dir().join(format!(
            "lumaport-control-{}-{}",
            std::process::id(),
            ID.fetch_add(1, SeqCst)
        )))
    }
    fn dir(&self) -> PathBuf {
        self.0.join("lumaport")
    }

    fn controller(&self) -> Control {
        Control::new(self.dir(), || bail!("no video"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn imports_only_compatible_motion_and_ring() -> Result<()> {
    let f = Fixture::new();
    let old = f.0.join("iphone-mcp");
    let profile = MotionConfig {
        screen: Screen { w: 414.0, h: 736.0 },
        calibrated: true,
        ..Default::default()
    };
    iphone_mcp_action::config::save_motion(&old, &profile)?;
    let legacy = "[link]\ntoken='do-not-copy'\n[vision.detector.ring]\nouter_diameter_pt=29.0\nthickness_pt=5.0";
    fs::write(old.join("config.toml"), legacy)?;
    assert_eq!(default_size(&f.dir()), (414, 736));
    assert!(!profile::load(&f.dir(), 430, 932)?.1.calibrated);
    let (cfg, motion) = profile::load(&f.dir(), 414, 736)?;
    assert!(motion.calibrated);
    assert_eq!(cfg.vision.detector.ring.unwrap().outer_diameter_pt, 29.0);
    assert!(cfg.link.token.is_none());
    assert!(!f.dir().join("config.toml").exists());
    assert_eq!(fs::read_to_string(old.join("config.toml"))?, legacy);
    assert_eq!(MotionConfig::load(&f.dir().join("motion.toml"))?, profile);
    Ok(())
}

#[test]
fn checked_mode_never_taps_without_mirror_and_bad_arguments_do_not_reach_board() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    let rig = Rig::default();
    assert!(c.call("status", &json!({})).is_err());
    let status = rig.connect(&c, |_| {})?;
    assert_eq!(status["route"], "ble");
    assert_eq!(status["fast"], false);
    for (tool, args) in [
        ("tap", json!({"x":200,"y":400})),
        ("swipe", json!({"x1":1,"y1":2,"x2":3,"y2":4})),
        ("key", json!({"combo":"enter\nreboot"})),
        ("type", json!({"text":"中文"})),
        ("scroll", json!({"dy":101})),
        ("scroll", json!({"dy":1,"bad":true})),
        ("raw", json!({"line":"reboot"})),
    ] {
        assert!(c.call(tool, &args).is_err());
    }
    assert_eq!(rig.lines.lock().unwrap().len(), 1);
    c.set_paused(true);
    assert_eq!(c.call("status", &json!({}))?["paused"], true);
    assert!(c.call("key", &json!({"combo":"enter"})).is_err());
    c.set_paused(false);
    c.call("type", &json!({"text":"hello\t!"}))?;
    assert_eq!(rig.count("type hello\\t!"), 1);
    c.call("key", &json!({"combo":"cmd+space"}))?;
    c.call("home_screen", &json!({}))?;
    c.call("scroll", &json!({"dy":2}))?;
    assert_eq!(rig.count("consumer home"), 1);
    assert_eq!(rig.count("key cmd+space"), 1);
    assert_eq!(rig.count("scroll 2 0"), 1);
    c.disconnect()?;
    assert!(c.call("status", &json!({})).is_err());
    Ok(())
}

#[test]
fn fast_mode_reuses_position_and_drops_it_on_pause() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    let rig = Rig::default();
    c.set_fast(true)?;
    rig.connect(&c, |_| {})?;
    let point = json!({"x":200.0,"y":400.0});
    assert_eq!(c.call("tap", &point)?["mode"], "open_loop");
    c.call("tap", &point)?;
    c.call("long_press", &json!({"x":201,"y":398,"ms":500}))?;
    assert_eq!(rig.count("home"), 1);
    assert_eq!(rig.count("click left 500"), 1);
    c.set_paused(true);
    c.set_paused(false);
    c.call("move_to", &point)?;
    assert_eq!(rig.count("home"), 2);
    c.set_fast(false)?;
    assert!(c.call("tap", &point).is_err());
    assert_eq!(rig.count("click"), 3);
    Ok(())
}

#[test]
fn pause_resume_during_move_cancels_press_and_other_clients_cannot_queue() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    let rig = Rig::default();
    c.set_fast(true)?;
    let peer = c.clone();
    rig.connect(&c, move |line| {
        if line.starts_with("move ") {
            assert!(peer
                .call("home_screen", &json!({}))
                .unwrap_err()
                .to_string()
                .contains("busy"));
            peer.set_paused(true);
            peer.set_paused(false);
        }
    })?;
    assert!(c.call("tap", &json!({"x":70,"y":100})).is_err());
    assert_eq!(rig.count("click"), 0);
    assert_eq!(rig.count("consumer"), 0);
    c.disconnect()?;
    Ok(())
}

#[test]
fn pause_in_swipe_always_releases_mouse_button() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    let rig = Rig::default();
    c.set_fast(true)?;
    let peer = c.clone();
    rig.connect(&c, move |line| {
        if line == "press left" {
            peer.set_paused(true);
        }
    })?;
    assert!(c
        .call("swipe", &json!({"x1":200,"y1":500,"x2":200,"y2":350}))
        .is_err());
    assert_eq!(rig.count("press left"), 1);
    assert_eq!(rig.count("release left"), 1);
    c.disconnect()?;
    Ok(())
}

fn ring(x: i32, y: i32) -> Arc<RgbImage> {
    let mut img = RgbImage::new(430, 932);
    for px in x - 21..=x + 21 {
        for py in y - 21..=y + 21 {
            if (18 * 18..=21 * 21).contains(&((px - x).pow(2) + (py - y).pow(2))) {
                img.put_pixel(px as u32, py as u32, Rgb([210, 20, 20]));
            }
        }
    }
    Arc::new(img)
}

#[test]
fn real_ring_detector_follows_simulated_hid_and_fast_path_uses_calibrated_steps() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    *rig.position.lock().unwrap() = (100, 200);
    let phone = rig.clone();
    let seq = AtomicU64::new(0);
    let c = Control::new(f.dir(), move || {
        let (x, y) = *phone.position.lock().unwrap();
        Ok((ring(x, y), SystemTime::now(), seq.fetch_add(1, SeqCst), 1))
    });
    let profile = MotionConfig {
        calibrated: true,
        ..Default::default()
    };
    iphone_mcp_action::config::save_motion(&f.dir(), &profile)?;
    rig.connect(&c, |_| {})?;
    let first = c.call("tap", &json!({"x":200,"y":400}))?;
    assert_eq!(first["mode"], "closed_loop");
    assert!(first["error_pt"].as_f64().unwrap() < 3.);
    let second = c.call("tap", &json!({"x":230,"y":435}))?;
    assert_eq!(second["timing"]["reused_pointer"], true);
    c.set_fast(true)?;
    c.call("tap", &json!({"x":250,"y":600}))?;
    assert_eq!(rig.count("home"), 0);
    assert_eq!(rig.count("click"), 3);
    assert!(rig.count("pace 40") >= 2);
    Ok(())
}

#[test]
fn stream_change_and_stale_frames_are_rejected_before_press() -> Result<()> {
    let image = ring(150, 300);
    let generation = Arc::new(AtomicU64::new(1));
    let source = generation.clone();
    let guard = Guard::new(
        Arc::new(move || {
            Ok((
                image.clone(),
                SystemTime::UNIX_EPOCH,
                2,
                source.load(SeqCst),
            ))
        }),
        Arc::default(),
    );
    guard.begin_frames(true, Screen::default())?;
    assert!(guard.before_send("click left 45").is_err());
    generation.store(2, SeqCst);
    assert!(frames::source(guard.clone()).latest().is_err());
    assert!(guard.before_send("press left").is_err());
    assert!(guard.before_send("release left").is_ok());
    Ok(())
}

#[test]
fn multi_resolution_profiles_persist_hot_switch_and_suggest_from_frame() -> Result<()> {
    let f = Fixture::new();
    let p_pro = MotionConfig {
        screen: Screen { w: 393.0, h: 852.0 },
        calibrated: true,
        ..Default::default()
    };
    let p_plus = MotionConfig {
        screen: Screen { w: 430.0, h: 932.0 },
        calibrated: true,
        ..Default::default()
    };
    profile::save(&f.dir(), &p_pro)?;
    profile::save(&f.dir(), &p_plus)?;

    let list = list_profiles(&f.dir());
    assert_eq!(list.len(), 2);
    assert!(list
        .iter()
        .any(|p| p.width == 393 && p.height == 852 && p.calibrated));
    assert!(list
        .iter()
        .any(|p| p.width == 430 && p.height == 932 && p.calibrated));

    let c = f.controller();
    let rig = Rig::default();
    let initial = rig.connect(&c, |_| {})?;
    assert_eq!(initial["width"], 430);
    assert_eq!(initial["height"], 932);
    assert_eq!(initial["calibrated"], true);

    // Hot-switch to another calibrated phone resolution without disconnecting.
    let switched = c.set_screen_size(393, 852)?;
    assert_eq!(switched["width"], 393);
    assert_eq!(switched["height"], 852);
    assert_eq!(switched["calibrated"], true);

    // Hot-switch to an uncalibrated resolution loads a clean profile without clobbering saved ones.
    let uncal = c.set_screen_size(375, 667)?;
    assert_eq!(uncal["width"], 375);
    assert_eq!(uncal["height"], 667);
    assert_eq!(uncal["calibrated"], false);

    // Switching back restores the calibrated profile.
    let back = c.set_screen_size(430, 932)?;
    assert_eq!(back["calibrated"], true);

    // Invalid dimensions (landscape or out of range) are rejected.
    assert!(c.set_screen_size(932, 430).is_err());
    assert!(c.set_screen_size(50, 500).is_err());

    // Frame dimension auto-suggestion matches exact 2x/3x presets and non-standard screens.
    let s1 = suggest_for_frame(&f.dir(), 1179, 2556).unwrap();
    assert_eq!((s1.width, s1.height, s1.calibrated), (393, 852, true));
    let s2 = suggest_for_frame(&f.dir(), 750, 1334).unwrap();
    assert_eq!((s2.width, s2.height), (375, 667));
    let s3 = suggest_for_frame(&f.dir(), 1080, 2400).unwrap();
    assert_eq!((s3.width, s3.height), (360, 800));
    Ok(())
}

#[test]
fn snapped_ios_pointer_outline_is_detected_and_solid_red_icons_ignored() {
    let mut img = RgbImage::new(498, 1080);
    // Solid red app icon (must be ignored).
    for y in 220..300 {
        for x in 380..460 {
            img.put_pixel(x, y, Rgb([210, 25, 25]));
        }
    }
    // Hollow rounded-rect snapped pointer outline around an icon (~95x95 px, 4 px border).
    let (x0, y0, x1, y1) = (360u32, 935u32, 465u32, 1045u32);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let on_edge = (x - x0) < 4 || (x1 - x) < 4 || (y - y0) < 4 || (y1 - y) < 4;
            if on_edge {
                img.put_pixel(x, y, Rgb([215, 20, 20]));
            }
        }
    }
    let map = iphone_mcp_vision::ScreenMap::detect(&img, 430.0, 932.0);
    let mut ring = iphone_mcp_vision::RingColor::default();
    ring.size_tol = 0.70;
    let hits = ring.find_all(&img, &map, &[]);
    assert_eq!(hits.len(), 1);
    let (cx, cy) = map.px_to_pt(hits[0].x_px, hits[0].y_px);
    assert!((cx - 356.0).abs() < 4.0 && (cy - 854.0).abs() < 4.0);
}

#[test]
fn maps_apple_model_identifiers_to_exact_portrait_logical_sizes() {
    let f = Fixture::new();
    let pm16 = suggest_for_model(&f.dir(), "iPhone17,2").unwrap();
    assert_eq!((pm16.width, pm16.height), (440, 956));
    assert_eq!(pm16.label, "iPhone 16 Pro Max");

    let pro14 = suggest_for_model(&f.dir(), "iPhone15,2").unwrap();
    assert_eq!((pro14.width, pro14.height), (393, 852));

    let ip13 = suggest_for_model(&f.dir(), "iPhone14,5").unwrap();
    assert_eq!((ip13.width, ip13.height), (390, 844));

    assert!(suggest_for_model(&f.dir(), "UnknownDevice1,1").is_none());
}

#[test]
fn circular_pointer_ignores_hollow_red_square_app_icons_and_tiny_folder_icons() {
    // Reproduce a real iPhone 16 Pro Home Screen (884x1920 -> 402x874 pt, ~2.2 px/pt)
    // containing a 64 pt hollow red square app icon, a 13 pt mini folder icon, and a 29 pt red pointer ring.
    let (w, h) = (884u32, 1920u32);
    let mut img = RgbImage::new(w, h);
    let ppp = w as f64 / 402.0;

    // 1. Hollow red square app icon (~64x64 pt, 6 px border) at (248, 623) pt.
    let (sx0, sy0, sx1, sy1) = (
        (216.0 * ppp) as u32,
        (591.0 * ppp) as u32,
        (280.0 * ppp) as u32,
        (655.0 * ppp) as u32,
    );
    for y in sy0..=sy1 {
        for x in sx0..=sx1 {
            if (x - sx0) < 6 || (sx1 - x) < 6 || (y - sy0) < 6 || (sy1 - y) < 6 {
                img.put_pixel(x, y, Rgb([210, 20, 20]));
            }
        }
    }

    // 2. Tiny red ring (~13 pt) inside a folder at (155, 206) pt.
    let (tx, ty) = ((155.0 * ppp) as i32, (206.0 * ppp) as i32);
    for y in ty - 16..=ty + 16 {
        for x in tx - 16..=tx + 16 {
            let d = (((x - tx).pow(2) + (y - ty).pow(2)) as f64).sqrt();
            if (11.0..=14.5).contains(&d) {
                img.put_pixel(x as u32, y as u32, Rgb([205, 20, 20]));
            }
        }
    }

    // 3. Real 29 pt AssistiveTouch red pointer ring at (61, 375) pt.
    let (px, py) = ((61.0 * ppp) as i32, (375.0 * ppp) as i32);
    let r_outer = 14.5 * ppp;
    let r_inner = 10.5 * ppp;
    for y in py - 40..=py + 40 {
        for x in px - 40..=px + 40 {
            let d = (((x - px).pow(2) + (y - py).pow(2)) as f64).sqrt();
            if (r_inner..=r_outer).contains(&d) {
                img.put_pixel(x as u32, y as u32, Rgb([190, 18, 18]));
            }
        }
    }

    let map = iphone_mcp_vision::ScreenMap::detect(&img, 402.0, 874.0);
    let mut ring = iphone_mcp_vision::RingColor::default();
    ring.outer_diameter_pt = 36.0;
    ring.size_tol = 0.50;
    let hits = ring.find_all(&img, &map, &[]);
    assert_eq!(
        hits.len(),
        1,
        "expected only the real pointer ring, got {hits:?}"
    );
    let (cx, cy) = map.px_to_pt(hits[0].x_px, hits[0].y_px);
    assert!((cx - 61.0).abs() < 2.0 && (cy - 375.0).abs() < 2.0);
}
