use super::*;

#[test]
fn a_hidden_pointer_can_escape_an_obscuring_icon_before_proof() -> Result<()> {
    let f = Fixture::new();
    let (_, rig, _) = setup(&f, 1.)?;
    let phone = rig.clone();
    let seq = AtomicU64::new(1);
    let c = Control::new(f.dir(), move || {
        let (x, y) = *phone.position.lock().unwrap();
        let image = if x < 210 {
            Arc::new(RgbImage::new(430, 932))
        } else {
            ring(x, y)
        };
        Ok((image, SystemTime::now(), seq.fetch_add(1, SeqCst), 1))
    });
    rig.connect(&c, |_| {})?;
    let result = c.call("verify_pointer", &json!({}))?;
    assert_eq!(result["outcome"], "verified");
    assert!(rig.count("move ") <= 7);
    Ok(())
}

fn setup(f: &Fixture, gain: f64) -> Result<(Control, Rig, Arc<AtomicU64>)> {
    let rig = Rig::default();
    *rig.position.lock().unwrap() = (191, 400);
    let phone = rig.clone();
    let seq = AtomicU64::new(1);
    let generation = Arc::new(AtomicU64::new(1));
    let source = generation.clone();
    let c = Control::new(f.dir(), move || {
        let (x, y) = *phone.position.lock().unwrap();
        Ok((
            ring(x, y),
            SystemTime::now(),
            seq.fetch_add(1, SeqCst),
            source.load(SeqCst),
        ))
    });
    if gain > 0. {
        profile::save(
            &f.dir(),
            &MotionConfig {
                calibrated: true,
                gain_x: iphone_mcp_motion::GainCurve::flat(gain),
                ..Default::default()
            },
        )?;
    }
    rig.connect(&c, |_| {})?;
    Ok((c, rig, generation))
}

#[test]
fn idle_mirror_needs_a_visible_wake_before_the_two_axis_check() -> Result<()> {
    let f = Fixture::new();
    let (_, rig, _) = setup(&f, 1.)?;
    let phone = rig.clone();
    let idle_at = SystemTime::now() - Duration::from_secs(2);
    let seq = AtomicU64::new(2);
    let awake = Arc::new(AtomicBool::new(false));
    let live = awake.clone();
    let c = Control::new(f.dir(), move || {
        let (x, y) = *phone.position.lock().unwrap();
        if !live.load(SeqCst) {
            return Ok((ring(x, y), idle_at, 1, 1));
        }
        Ok((ring(x, y), SystemTime::now(), seq.fetch_add(1, SeqCst), 1))
    });
    // Model an idle mirror that coalesces opposing reports within a refresh.
    let start = Mutex::new(None);
    rig.connect(&c, move |line| {
        if line.starts_with("move ") {
            let mut first = start.lock().unwrap();
            let elapsed = first.get_or_insert_with(Instant::now).elapsed();
            if elapsed >= Duration::from_millis(16) {
                awake.store(true, SeqCst);
            }
        }
    })?;
    let result = c.call("verify_pointer", &json!({}))?;
    assert_eq!(result["outcome"], "verified", "{result}");
    assert_eq!(*rig.position.lock().unwrap(), (191, 400));
    assert_eq!(rig.count("move "), 6);
    assert_eq!(rig.count("click "), 0);
    Ok(())
}

#[test]
fn proof_needs_both_axes_and_expires_on_phone_change() -> Result<()> {
    let f = Fixture::new();
    let (c, rig, generation) = setup(&f, 1.)?;
    c.allow_mcp_estimates(true)?;
    let result = c.call("verify_pointer", &json!({"recover":true}))?;
    assert_eq!(result["outcome"], "verified", "{result}");
    assert_eq!(result["verified"], true);
    assert_eq!(result["recovered"], false);
    assert!(result["error_pt"].as_f64().unwrap() < 1.);
    assert_eq!(c.pointer_check(), Some(result));
    assert!(!c.mcp_estimates_allowed());
    assert_eq!(*rig.position.lock().unwrap(), (191, 400));
    assert_eq!(rig.count("move "), 4);
    assert_eq!(rig.count("move 0 "), 2);
    assert!(rig.lines.lock().unwrap().iter().all(|line| matches!(
        line.split_whitespace().next(),
        Some("pace" | "move" | "status")
    )));
    generation.fetch_add(1, SeqCst);
    assert!(c.pointer_check().is_none());
    Ok(())
}

#[test]
fn only_confirmed_drift_recovers_once_and_saves_the_rechecked_profile() -> Result<()> {
    let f = Fixture::new();
    let (c, rig, _) = setup(&f, 0.45)?;
    let result = c.call("verify_pointer", &json!({}))?;
    assert_eq!(result["outcome"], "drift");
    assert_eq!(rig.count("move "), 4);
    assert_eq!(profile::load(&f.dir(), 430, 932)?.1.gain_x.gain(10.), 0.45);
    let repaired = c.call("verify_pointer", &json!({"recover":true}))?;
    assert_eq!(repaired["outcome"], "recovered", "{repaired}");
    assert_eq!(repaired["recovered"], true);
    assert_eq!(repaired["verified"], true);
    assert_eq!(profile::load(&f.dir(), 430, 932)?.1.gain_x.gain(10.), 1.);
    let moves = rig.count("move ");
    assert_eq!(
        c.call("verify_pointer", &json!({"recover":true}))?["outcome"],
        "verified"
    );
    assert_eq!(rig.count("move "), moves + 4);
    assert!(rig.lines.lock().unwrap().iter().all(|line| matches!(
        line.split_whitespace().next(),
        Some("pace" | "move" | "status")
    )));
    Ok(())
}

#[test]
fn changing_size_never_reports_an_old_proof() -> Result<()> {
    let f = Fixture::new();
    let (c, _, _) = setup(&f, 1.)?;
    assert_eq!(c.call("verify_pointer", &json!({}))?["verified"], true);
    assert!(c.set_screen_size(414, 736)?["pointer_check"].is_null());
    assert!(c.pointer_check().is_none());
    Ok(())
}

#[test]
fn no_live_motion_means_no_repair_and_no_false_pass() -> Result<()> {
    let f = Fixture::new();
    for frozen in [true, false] {
        let seq = AtomicU64::new(1);
        let c = Control::new(f.dir(), move || {
            Ok((
                ring(175, 300),
                SystemTime::now(),
                if frozen { 1 } else { seq.fetch_add(1, SeqCst) },
                1,
            ))
        });
        let rig = Rig::default();
        rig.connect(&c, |_| {})?;
        let result = c.call("verify_pointer", &json!({"recover":true}))?;
        assert_eq!(
            result["outcome"],
            if frozen { "no_frames" } else { "not_seen" }
        );
        assert_eq!(rig.count("move "), 1);
        assert_eq!(rig.count("pace 2 "), 0);
        assert!(!f.dir().join("motion.toml").exists());
    }
    Ok(())
}

#[test]
fn cancelled_or_replaced_mirror_stops_the_next_probe() -> Result<()> {
    let f = Fixture::new();
    let (c, rig, generation) = setup(&f, 1.)?;
    rig.connect(&c, move |line| {
        if line.starts_with("move ") {
            generation.fetch_add(1, SeqCst);
        }
    })?;
    assert!(c.call("verify_pointer", &json!({"recover":true})).is_err());
    assert_eq!(rig.count("move "), 1);
    assert!(c.pointer_check().is_none());
    Ok(())
}

#[test]
fn failed_mirror_write_keeps_the_previous_profile() -> Result<()> {
    let f = Fixture::new();
    let old = MotionConfig {
        calibrated: true,
        ..Default::default()
    };
    profile::save(&f.dir(), &old)?;
    let path = f.dir().join("motion.toml");
    fs::rename(&path, f.dir().join("old.toml"))?;
    fs::create_dir(&path)?;
    let mut changed = old.clone();
    changed.gain_y = iphone_mcp_motion::GainCurve::flat(0.72);
    assert!(profile::save(&f.dir(), &changed).is_err());
    assert_eq!(profile::load(&f.dir(), 430, 932)?.1, old);
    Ok(())
}

#[test]
fn lost_pointer_after_measurement_never_replaces_the_old_profile() -> Result<()> {
    let f = Fixture::new();
    let (_, rig, _) = setup(&f, 0.45)?;
    let before = fs::read(f.dir().join("motion.toml"))?;
    let screen = rig.clone();
    let seq = AtomicU64::new(1);
    // Lose the live ring when the final calibration check starts.
    let observed = Arc::new(AtomicBool::new(false));
    let set = observed.clone();
    let c = Control::new(f.dir(), move || {
        let image = if set.load(SeqCst) {
            Arc::new(RgbImage::new(430, 932))
        } else {
            let (x, y) = *screen.position.lock().unwrap();
            ring(x, y)
        };
        Ok((image, SystemTime::now(), seq.fetch_add(1, SeqCst), 1))
    });
    let after_fit = AtomicBool::new(false);
    rig.connect(&c, move |line| {
        if line.starts_with("pace 40 ") {
            after_fit.store(true, SeqCst);
        }
        if after_fit.load(SeqCst) && line == "status" {
            observed.store(true, SeqCst);
        }
    })?;
    let result = c.call("verify_pointer", &json!({"recover":true}))?;
    assert_eq!(result["outcome"], "recovery_failed", "{result}");
    assert_eq!(rig.count("pace 2 "), 1);
    assert_eq!(fs::read(f.dir().join("motion.toml"))?, before);
    assert_eq!(profile::load(&f.dir(), 430, 932)?.1.gain_x.gain(10.), 0.45);
    c.disconnect()?;
    assert_eq!(fs::read(f.dir().join("motion.toml"))?, before);
    Ok(())
}
