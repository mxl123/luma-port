//! No real serial port, network board, phone or user profile is touched.
use super::*;
use image::{Rgb, RgbImage};
use iphone_mcp_link::mock::MockTransport;
use iphone_mcp_motion::{MotionConfig, Screen};
use std::{fs, time::SystemTime};

mod chinese;
mod swipe;
mod verification;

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
fn tap_tracks_ble_interval_without_shortening_long_presses() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    c.set_fast(true)?;
    let interval = Arc::new(AtomicU64::new(15));
    let value = interval.clone();
    c.connect_with(
        || {
            Ok(Client::new(move || {
                let current = value.clone();
                Ok(Box::new(MockTransport::new(move |line| {
                    if line == "status" {
                        vec![format!(
                            "ok route=ble ble=secured ble_interval_ms={}",
                            current.load(SeqCst)
                        )]
                    } else {
                        vec!["ok".into()]
                    }
                })))
            }))
        },
        430,
        932,
    )?;
    let target = json!({"x":200,"y":400});
    for (ms, hold) in [(15, 30), (8, 30), (20, 40), (30, 45), (0, 45)] {
        interval.store(ms, SeqCst);
        c.call("status", &json!({}))?;
        assert_eq!(c.call("tap", &target)?["hold_ms"], hold);
        assert_eq!(
            c.call("long_press", &json!({"x":200,"y":400,"ms":700}))?["hold_ms"],
            700
        );
    }
    Ok(())
}

#[test]
fn long_press_preserves_every_supported_duration_on_the_wire() -> Result<()> {
    let fixture = Fixture::new();
    let c = fixture.controller();
    let rig = Rig::default();
    c.set_fast(true)?;
    rig.connect(&c, |_| {})?;
    for ms in [0, 2001] {
        assert!(c
            .call("long_press", &json!({"x":180,"y":300,"ms":ms}))
            .is_err());
    }
    assert_eq!(rig.count("click"), 0);
    for ms in [1, 99, 100, 2000] {
        let data = c.call("long_press", &json!({"x":180,"y":300,"ms":ms}))?;
        assert_eq!(data["hold_ms"], ms);
        assert_eq!(
            rig.lines.lock().unwrap().last(),
            Some(&format!("click left {ms}"))
        );
    }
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
fn estimated_taps_refresh_from_a_settled_ring_and_recover_large_drift_visually() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    *rig.position.lock().unwrap() = (100, 200);
    let phone = rig.clone();
    let seq = AtomicU64::new(0);
    let c = Control::new(f.dir(), move || {
        let (x, y) = *phone.position.lock().unwrap();
        Ok((ring(x, y), SystemTime::now(), seq.fetch_add(1, SeqCst), 1))
    });
    profile::save(
        &f.dir(),
        &MotionConfig {
            calibrated: true,
            ..Default::default()
        },
    )?;
    c.set_fast(true)?;
    rig.connect(&c, |_| {})?;
    let tap = |x| c.call("tap", &json!({"x":x,"y":200}));
    assert_eq!(tap(160)?["mode"], "open_loop");
    rig.position.lock().unwrap().0 += 3;
    std::thread::sleep(Duration::from_millis(200));
    let refreshed = tap(210)?;
    assert_eq!(refreshed["mode"], "open_loop");
    assert_eq!(refreshed["timing"]["reused_pointer"], false);
    assert_eq!(refreshed["timing"]["stages"][0]["kind"], "move");
    assert!((rig.position.lock().unwrap().0 - 210).abs() <= 1);
    rig.position.lock().unwrap().0 += 50;
    std::thread::sleep(Duration::from_millis(200));
    let recovered = tap(150)?;
    assert_eq!(recovered["mode"], "closed_loop");
    assert!(recovered["error_pt"].as_f64().unwrap() <= 3.);
    assert_eq!(rig.count("home"), 0);
    assert_eq!(rig.count("click "), 3);
    Ok(())
}

#[test]
fn hidden_calibrated_cursor_gets_one_visible_wake_and_no_blind_click() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    let image = Arc::new(RgbImage::new(430, 932));
    let start = SystemTime::now();
    let c = Control::new(f.dir(), move || {
        let seq = start.elapsed().unwrap().as_millis() as u64 / 16;
        Ok((
            image.clone(),
            start + Duration::from_millis(seq * 16),
            seq,
            1,
        ))
    });
    let mut profile = MotionConfig {
        calibrated: true,
        ..Default::default()
    };
    profile.gain_x.points = vec![(5., 0.45), (10., 0.69), (20., 1.15)];
    profile::save(&f.dir(), &profile)?;
    rig.connect(&c, |_| {})?;
    assert!(c.call("tap", &json!({"x":200,"y":300})).is_err());
    assert_eq!(rig.count("move "), 2);
    assert_eq!(rig.count("move 10 0"), 1);
    assert_eq!(rig.count("move -10 0"), 1);
    assert_eq!(rig.count("click left"), 0);
    Ok(())
}

#[test]
fn live_frames_with_a_stationary_origin_never_authorize_a_click() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    let image = ring(150, 300);
    let start = SystemTime::now();
    let c = Control::new(f.dir(), move || {
        let seq = start.elapsed().unwrap().as_millis() as u64 / 16;
        Ok((
            image.clone(),
            start + Duration::from_millis(seq * 16),
            seq,
            1,
        ))
    });
    rig.connect(&c, |_| {})?;
    assert!(c.call("tap", &json!({"x":200.5,"y":300.5})).is_err());
    assert_eq!(rig.count("move "), 1);
    assert_eq!(rig.count("click left"), 0);
    Ok(())
}

#[test]
fn late_mirror_never_turns_the_unchanged_origin_into_a_second_move() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    *rig.position.lock().unwrap() = (150, 300);
    let phone = rig.clone();
    let issued = Arc::new(Mutex::new(None::<Instant>));
    let first = issued.clone();
    let start = SystemTime::now();
    let c = Control::new(f.dir(), move || {
        let visible = first
            .lock()
            .unwrap()
            .is_some_and(|at| at.elapsed() >= Duration::from_millis(360));
        let (x, y) = if visible {
            *phone.position.lock().unwrap()
        } else {
            (150, 300)
        };
        let seq = start.elapsed().unwrap().as_millis() as u64 / 16;
        Ok((ring(x, y), start + Duration::from_millis(seq * 16), seq, 1))
    });
    rig.connect(&c, move |line| {
        if line.starts_with("move ") {
            issued.lock().unwrap().get_or_insert_with(Instant::now);
        }
    })?;
    let result = c.call("tap", &json!({"x":200.5,"y":300.5}))?;
    assert_eq!(rig.count("move "), 1);
    assert_eq!(result["corrections"], 0);
    assert_eq!(rig.count("click left"), 1);
    Ok(())
}

#[test]
fn calibrated_short_axis_move_uses_one_report_and_verifies_landing() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    *rig.position.lock().unwrap() = (150, 300);
    let phone = rig.clone();
    let start = SystemTime::now();
    let c = Control::new(f.dir(), move || {
        let (x, y) = *phone.position.lock().unwrap();
        let seq = start.elapsed().unwrap().as_millis() as u64 / 16;
        Ok((ring(x, y), start + Duration::from_millis(seq * 16), seq, 1))
    });
    let mut profile = MotionConfig {
        calibrated: true,
        ..Default::default()
    };
    profile.gain_x.points = vec![(20., 1.), (40., 1.)];
    profile::save(&f.dir(), &profile)?;
    rig.connect(&c, |_| {})?;
    let result = c.call("tap", &json!({"x":184.5,"y":300.5}))?;
    let leg = &result["timing"]["stages"][1];
    assert_eq!(leg["step"], 40);
    assert_eq!(leg["counts"], json!([34, 0]));
    assert!(leg["frames"].as_u64().unwrap() >= 2);
    assert!(result["error_pt"].as_f64().unwrap() < 1.);
    assert_eq!(rig.count("click left"), 1);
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
    // A fast estimate is also tied to a live mirror. A slow movement
    // or lost sender can age the image between admission and the press.
    guard.begin_frames(false, Screen::default())?;
    assert!(guard.before_send("click left 45").is_err());
    assert!(guard.before_send("press left").is_err());
    assert!(guard.before_send("release left").is_ok());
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
    let ring = iphone_mcp_vision::RingColor {
        size_tol: 0.70,
        ..Default::default()
    };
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
    assert_eq!(pm16.label.to_string(), "iPhone 16 Pro Max");
    let se = suggest_for_model(&f.dir(), "iPhone12,8").unwrap();
    assert_eq!(json!(se)["label"], "iPhone SE (第 2 代)");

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
    let ring = iphone_mcp_vision::RingColor {
        outer_diameter_pt: 36.0,
        size_tol: 0.50,
        ..Default::default()
    };
    let hits = ring.find_all(&img, &map, &[]);
    assert_eq!(
        hits.len(),
        1,
        "expected only the real pointer ring, got {hits:?}"
    );
    let (cx, cy) = map.px_to_pt(hits[0].x_px, hits[0].y_px);
    assert!((cx - 61.0).abs() < 2.0 && (cy - 375.0).abs() < 2.0);
}

/// End-to-end controller, gain curve and detector. The synthetic 60 Hz camera
/// reports HID motion 83 ms later. The board acknowledges each move in 15 ms
/// and each click after 45 ms. Report misses as well as elapsed time.
#[test]
#[ignore = "run with --release --ignored --nocapture"]
fn pointer_benchmark() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    *rig.position.lock().unwrap() = (100, 200);
    let start = Instant::now();
    let origin = SystemTime::now();
    let log = Arc::new(Mutex::new(vec![(Duration::ZERO, (100, 200))]));
    let frames = log.clone();
    let c = Control::new(f.dir(), move || {
        let seq = (start.elapsed().as_micros() / 16_667) as u64;
        let at = Duration::from_micros(seq * 16_667);
        let (_, (x, y)) = frames
            .lock()
            .unwrap()
            .iter()
            .rev()
            .copied()
            .find(|&(ts, _)| ts <= at)
            .unwrap();
        Ok((ring(x, y), origin + at, seq, 1))
    });
    profile::save(
        &f.dir(),
        &MotionConfig {
            calibrated: true,
            ..Default::default()
        },
    )?;
    let phone = rig.clone();
    rig.connect(&c, move |line| {
        if let Some(delta) = line.strip_prefix("move ") {
            let (dx, dy) = delta.split_once(' ').unwrap();
            let (x, y) = *phone.position.lock().unwrap();
            log.lock().unwrap().push((
                start.elapsed() + Duration::from_millis(83),
                (
                    x + dx.parse::<i32>().unwrap(),
                    y + dy.parse::<i32>().unwrap(),
                ),
            ));
            std::thread::sleep(Duration::from_millis(15));
        } else if line.starts_with("click ") {
            std::thread::sleep(Duration::from_millis(45));
        }
    })?;
    for fast in [false, true] {
        c.set_fast(fast)?;
        let mut samples = vec![];
        let mut hits = 0;
        for i in 0..20 {
            let (x, y) = if i % 2 == 0 { (232, 422) } else { (118, 312) };
            let at = Instant::now();
            let result = c.call("tap", &json!({"x":x,"y":y}))?;
            samples.push(at.elapsed().as_micros());
            if i == 1 {
                println!("fast={fast}, timing={}", result["timing"]);
            }
            let (a, b) = *rig.position.lock().unwrap();
            hits += usize::from((a - x).abs() <= 3 && (b - y).abs() <= 3);
            std::thread::sleep(Duration::from_millis(80));
        }
        samples.sort_unstable();
        println!(
            "simulated 60 Hz, fast={fast}, hits={hits}/20, p50={} µs, p95={} µs",
            samples[9], samples[18]
        );
        assert_eq!(hits, 20);
    }
    assert_eq!(rig.count("click left"), 40);
    Ok(())
}

#[test]
fn thick_ring_repeats_use_live_frames_and_still_probe_after_pause() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    *rig.position.lock().unwrap() = (150, 300);
    let phone = rig.clone();
    let start = SystemTime::now();
    let c = Control::new(f.dir(), move || {
        let (x, y) = *phone.position.lock().unwrap();
        let seq = start.elapsed().unwrap().as_millis() as u64 / 16;
        let mut image = RgbImage::new(430, 932);
        // Reproduce the thick red iPhone pointer. A complete ring can
        // score below 0.91 because circularity depends on stroke width.
        for i in -15i32..=15 {
            for j in -15i32..=15 {
                if (100..=225).contains(&(i * i + j * j)) {
                    image.put_pixel((x + i) as u32, (y + j) as u32, Rgb([210, 20, 20]));
                }
            }
        }
        Ok((
            Arc::new(image),
            start + Duration::from_millis(seq * 16),
            seq,
            1,
        ))
    });
    rig.connect(&c, |_| {})?;
    let args = json!({"x":150,"y":300});
    let first = c.call("tap", &args)?;
    assert_eq!(first["timing"]["probe"], "run");
    let before = rig.count("move ");
    let again = c.call("tap", &args)?;
    assert_eq!(again["timing"]["probe"], "skipped_confident");
    assert_eq!(rig.count("move "), before);
    assert_eq!(rig.count("click left"), 2);
    c.set_paused(true);
    c.set_paused(false);
    assert_eq!(c.call("tap", &args)?["timing"]["probe"], "run");
    Ok(())
}

#[test]
fn only_a_recently_confirmed_repeat_avoids_an_extra_excursion() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    *rig.position.lock().unwrap() = (150, 300);
    let phone = rig.clone();
    let start = SystemTime::now();
    let c = Control::new(f.dir(), move || {
        let (x, y) = *phone.position.lock().unwrap();
        let seq = start.elapsed().unwrap().as_millis() as u64 / 16;
        Ok((ring(x, y), start + Duration::from_millis(seq * 16), seq, 1))
    });
    rig.connect(&c, |_| {})?;
    let args = json!({"x":150,"y":300});
    let first = c.call("tap", &args)?;
    assert_ne!(first["timing"]["probe"], "skipped_confident");
    let moves = rig.count("move ");
    assert!(moves >= 2);
    let again = c.call("tap", &args)?;
    assert_eq!(again["timing"]["probe"], "skipped_confident");
    assert_eq!(rig.count("move "), moves);
    c.set_paused(true);
    c.set_paused(false);
    c.call("tap", &args)?;
    assert!(rig.count("move ") > moves);
    assert_eq!(rig.count("click left"), 3);
    Ok(())
}

#[test]
fn interrupted_visual_lock_returns_immediately_and_cannot_click() -> Result<()> {
    let f = Fixture::new();
    let rig = Rig::default();
    let reads = Arc::new(AtomicU64::new(0));
    let source = reads.clone();
    let c = Control::new(f.dir(), move || {
        let n = source.fetch_add(1, SeqCst);
        if n > 1 {
            bail!("stream lost")
        }
        Ok((ring(150, 300), SystemTime::now(), n, 1))
    });
    rig.connect(&c, |_| {})?;
    let err = c.call("tap", &json!({"x":200,"y":400})).unwrap_err();
    assert!(format!("{err:#}").contains("stream lost"));
    assert_eq!(reads.load(SeqCst), 3);
    assert_eq!(rig.count("click"), 0);
    Ok(())
}

fn gesture_fixture(f: &Fixture) -> (Control, Rig, Arc<AtomicU64>) {
    let stream = Arc::new(AtomicU64::new(1));
    let epoch = stream.clone();
    let image = ring(120, 300);
    let c = Control::new(f.dir(), move || {
        Ok((image.clone(), SystemTime::now(), 1, epoch.load(SeqCst)))
    });
    (c, Rig::default(), stream)
}

fn gesture(c: &Control, fast: bool) -> Arc<Gesture> {
    c.begin_gesture(
        iphone_mcp_motion::Point::new(120., 300.),
        1,
        (430, 932),
        (430, 932),
        fast,
    )
}

#[test]
fn gesture_cancellation_stream_and_pause_all_lift_a_pressed_button() -> Result<()> {
    use iphone_mcp_motion::Point;
    for reason in 0..3 {
        let f = Fixture::new();
        let (c, rig, epoch) = gesture_fixture(&f);
        c.set_fast(true)?;
        let current = Arc::new(Mutex::new(None::<Arc<Gesture>>));
        let handle = current.clone();
        let ctrl = c.clone();
        rig.connect(&c, move |line| {
            if line == "press left" {
                match reason {
                    0 => handle.lock().unwrap().as_ref().unwrap().cancel(),
                    1 => {
                        epoch.fetch_add(1, SeqCst);
                    }
                    _ => {
                        ctrl.set_paused(true);
                        ctrl.set_paused(false);
                    }
                }
            }
        })?;
        let g = gesture(&c, false);
        *current.lock().unwrap() = Some(g.clone());
        g.update(Point::new(250., 410.), false);
        assert!(c.run_gesture(g).is_err());
        let commands = rig.lines.lock().unwrap();
        let down = commands
            .iter()
            .position(|line| line == "press left")
            .unwrap();
        assert_eq!(&commands[down + 1..], ["release left"]);
        drop(commands);
        c.disconnect()?;
    }
    Ok(())
}

#[test]
fn drag_coalesces_a_blocked_burst_and_never_converts_a_cancelled_drag_to_click() -> Result<()> {
    use iphone_mcp_motion::Point;
    let f = Fixture::new();
    let (c, rig, _) = gesture_fixture(&f);
    c.set_fast(true)?;
    let current = Arc::new(Mutex::new(None::<Arc<Gesture>>));
    let handle = current.clone();
    rig.connect(&c, move |line| {
        if line == "press left" {
            let g = handle.lock().unwrap().as_ref().unwrap().clone();
            for i in 0..1000 {
                g.update(Point::new(120., 350. + (i % 100) as f64), false);
            }
            g.update(Point::new(120., 480.), true);
        }
    })?;
    let g = gesture(&c, false);
    *current.lock().unwrap() = Some(g.clone());
    g.update(Point::new(120., 330.), false);
    c.run_gesture(g)?;
    let commands = rig.lines.lock().unwrap();
    let down = commands
        .iter()
        .position(|line| line == "press left")
        .unwrap();
    assert!(
        commands[down + 1..]
            .iter()
            .filter(|line| line.starts_with("move "))
            .count()
            <= 2
    );
    assert_eq!(commands.last().unwrap(), "release left");
    drop(commands);
    let g = gesture(&c, false);
    g.update(Point::new(120., 350.), false);
    g.update(Point::new(120., 300.), true);
    assert!(c.run_gesture(g).is_err());
    assert_eq!(rig.count("click"), 0);
    Ok(())
}

#[test]
fn phone_route_changes_revoke_estimates_even_when_the_serial_link_survives() -> Result<()> {
    let f = Fixture::new();
    profile::save(
        &f.dir(),
        &MotionConfig {
            calibrated: true,
            ..Default::default()
        },
    )?;
    let hub = crate::Hub::new(f.dir(), (430, 932));
    hub.video.publish(430, 932, vec![127; 430 * 932 * 3]);
    let c = &hub.control;
    let reply = Arc::new(Mutex::new("ok route=ble ble=secured ble_disc_n=0"));
    let output = Arc::new(AtomicU64::new(0));
    let (board, sent) = (reply.clone(), output.clone());
    c.connect_with(
        || {
            Ok(Client::new(move || {
                let (board, sent) = (board.clone(), sent.clone());
                Ok(Box::new(MockTransport::new(move |line| {
                    if line == "status" {
                        vec![board.lock().unwrap().to_string()]
                    } else {
                        sent.fetch_add(1, SeqCst);
                        vec!["ok".to_owned()]
                    }
                })))
            }))
        },
        430,
        932,
    )?;
    c.allow_mcp_estimates(true)?;
    c.call("status", &json!({}))?;
    assert!(c.mcp_estimates_allowed());
    *reply.lock().unwrap() = "ok route=none ble=advertising ble_disc_n=1";
    c.call("status", &json!({}))?;
    assert!(!c.mcp_estimates_allowed());
    assert!(c.allow_mcp_estimates(true).is_err());
    *reply.lock().unwrap() = "ok route=ble ble=secured ble_disc_n=1";
    c.call("status", &json!({}))?;
    assert!(!c.mcp_estimates_allowed());
    c.allow_mcp_estimates(true)?;
    // The phone reconnects entirely between two normal status polls.
    *reply.lock().unwrap() = "ok route=ble ble=secured ble_disc_n=2";
    assert!(c
        .tap_observed(
            c.input_epoch(),
            (120., 300.),
            hub.size(),
            hub.video.clone(),
            hub.video.latest()?,
            true
        )
        .is_err());
    assert!(!c.mcp_estimates_allowed());
    assert_eq!(output.load(SeqCst), 0);
    c.allow_mcp_estimates(true)?;
    *reply.lock().unwrap() = "ok route=usb ble=secured ble_disc_n=2";
    c.call("status", &json!({}))?;
    assert!(!c.mcp_estimates_allowed());
    Ok(())
}

#[test]
fn calibrated_preview_estimates_do_not_leak_to_mcp() -> Result<()> {
    use iphone_mcp_motion::Point;
    let f = Fixture::new();
    let (c, rig, _) = gesture_fixture(&f);
    rig.connect(&c, |_| {})?;
    let g = gesture(&c, true);
    g.update(Point::new(120., 300.), true);
    assert!(c.run_gesture(g).is_err());
    assert_eq!(rig.count("click"), 0);
    c.disconnect()?;
    profile::save(
        &f.dir(),
        &MotionConfig {
            calibrated: true,
            ..Default::default()
        },
    )?;
    rig.connect(&c, |_| {})?;
    let g = gesture(&c, true);
    g.update(Point::new(120., 300.), true);
    c.run_gesture(g)?;
    assert_eq!(rig.count("click"), 1);
    assert_eq!(c.call("status", &json!({}))?["fast"], false);
    let old = c.input_epoch();
    c.set_screen_size(390, 844)?;
    assert_eq!(c.size(), (390, 844));
    assert!(c.call_at("key", &json!({"combo":"enter"}), old).is_err());
    assert_eq!(rig.count("key "), 0);
    Ok(())
}

#[test]
fn lost_link_cannot_silently_reopen_or_replay_input() -> Result<()> {
    let f = Fixture::new();
    let control = f.controller();
    let opened = Arc::new(AtomicU64::new(0));
    let links = opened.clone();
    control.connect_with(
        || {
            Ok(Client::new(move || {
                links.fetch_add(1, SeqCst);
                let mut board = MockTransport::new(|_| vec!["ok route=ble ble=secured".into()]);
                board.fail_after_sends = Some(2);
                Ok(Box::new(board))
            }))
        },
        430,
        932,
    )?;
    let epoch = control.input_epoch();
    assert!(control.call("status", &json!({})).is_err());
    assert!(control.take_link_loss());
    assert!(!control.take_link_loss());
    assert_ne!(control.input_epoch(), epoch);
    assert!(control.call("key", &json!({"combo":"escape"})).is_err());
    assert_eq!(opened.load(SeqCst), 1);
    let board = Rig::default();
    board.connect(&control, |_| {})?;
    assert!(control
        .call_at("key", &json!({"combo":"escape"}), epoch)
        .is_err());
    assert_eq!(board.count("key "), 0);
    Ok(())
}

#[test]
fn calibrated_linear_diagonal_takes_one_move_without_bypassing_target_checks() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    let board = Rig::default();
    profile::save(
        &f.dir(),
        &MotionConfig {
            calibrated: true,
            ..Default::default()
        },
    )?;
    c.set_fast(true)?;
    board.connect(&c, |_| {})?;
    c.call("move_to", &json!({"x":100,"y":320}))?;
    let before = board.count("move ");
    c.call("tap", &json!({"x":204,"y":424}))?;
    assert_eq!(board.count("move ") - before, 1);
    assert_eq!(board.count("click "), 1);
    assert!(c.call("tap", &json!({"x":-20,"y":405})).is_err());
    assert_eq!(board.count("click "), 1);
    Ok(())
}

#[test]
fn typing_progress_counts_unescaped_characters_and_stops_after_pause() -> Result<()> {
    let fixture = Fixture::new();
    let ctrl = fixture.controller();
    let board = Rig::default();
    board.connect(&ctrl, |_| {})?;
    let mut offsets = vec![];
    ctrl.type_with_progress("ab\\cd efghi", ctrl.input_epoch(), |offset| {
        offsets.push(offset)
    })?;
    assert_eq!(offsets, [7, 11]);
    assert_eq!(board.count("type ab\\\\cd e"), 1);
    let count = board.count("type ");
    let epoch = ctrl.input_epoch();
    let stopped = ctrl.type_with_progress("12345678not_sent", epoch, |offset| {
        assert_eq!(offset, 8);
        ctrl.set_paused(true);
    });
    assert!(stopped.is_err());
    assert_eq!(board.count("type "), count + 1);
    assert_eq!(board.count("type not_sent"), 0);
    assert!(!ctrl.timings.report(true).to_string().contains("12345678"));
    Ok(())
}
