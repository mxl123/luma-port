use super::*;
use iphone_mcp_link::LineTransport;
use std::io;

fn swipe() -> Value {
    json!({"x1":120,"y1":300,"x2":120,"y2":640,"duration_ms":220})
}

/// Inject failure at the exact command boundary, independently of drag pacing.
struct BrokenRelease {
    lines: Arc<Mutex<Vec<String>>>,
    reply: Option<String>,
}

impl LineTransport for BrokenRelease {
    fn send_line(&mut self, line: &str) -> io::Result<()> {
        self.lines.lock().unwrap().push(line.to_owned());
        self.reply = Some(match line {
            "status" => "ok route=ble ble=secured interval_ms=auto(15)".to_owned(),
            "release left" => return Err(io::ErrorKind::BrokenPipe.into()),
            _ => "ok".to_owned(),
        });
        Ok(())
    }

    fn recv_line(&mut self, _: Duration) -> io::Result<Option<String>> {
        Ok(self.reply.take())
    }

    fn describe(&self) -> String {
        "mock".into()
    }
}

#[test]
fn lost_release_pauses_and_drops_the_link_without_replaying() -> Result<()> {
    let f = Fixture::new();
    let (c, rig, _) = gesture_fixture(&f);
    c.set_fast(true)?;
    let lines = rig.lines.clone();
    c.connect_with(
        || {
            Ok(Client::new(move || {
                Ok(Box::new(BrokenRelease {
                    lines: lines.clone(),
                    reply: None,
                }))
            }))
        },
        430,
        932,
    )?;
    let err = c.call("swipe", &swipe()).unwrap_err();
    assert_eq!(rig.count("press left"), 1);
    assert_eq!(rig.count("release left"), 1);
    assert!(
        matches!(err.downcast_ref::<LinkError>(), Some(LinkError::Io { .. })),
        "{err:#}"
    );
    assert!(err.to_string().contains("无法确认按键已松开"));
    assert!(c.paused());
    assert!(c.take_link_loss());
    c.set_paused(false);
    assert!(c.call("key", &json!({"combo":"escape"})).is_err());
    assert_eq!(rig.count("key "), 0);
    Ok(())
}

#[test]
fn rejected_press_and_release_revoke_fast_taps_and_keep_pause_after_reconnect() -> Result<()> {
    let f = Fixture::new();
    profile::save(
        &f.dir(),
        &MotionConfig {
            calibrated: true,
            ..Default::default()
        },
    )?;
    let (c, rig, _) = gesture_fixture(&f);
    c.set_fast(true)?;
    c.connect_with(
        || {
            Ok(Client::new(|| {
                Ok(Box::new(MockTransport::new(|line| {
                    vec![match line {
                        "status" => "ok route=ble ble=secured",
                        "press left" => "err press_failed",
                        "release left" => "err release_failed",
                        _ => "ok",
                    }
                    .into()]
                })))
            }))
        },
        430,
        932,
    )?;
    c.allow_mcp_estimates(true)?;
    assert!(c.mcp_estimates_allowed());
    let error = c.call("swipe", &swipe()).unwrap_err();
    assert!(error.to_string().contains("press_failed"));
    assert_eq!(
        error
            .downcast_ref::<LinkError>()
            .and_then(LinkError::device_code),
        Some("release_failed")
    );
    assert!(c.take_link_loss());
    assert!(!c.mcp_estimates_allowed());
    rig.connect(&c, |_| {})?;
    assert!(c.paused());
    assert!(c.call("key", &json!({"combo":"escape"})).is_err());
    assert_eq!(rig.count("key "), 0);
    Ok(())
}

#[test]
fn rotation_during_swipe_stops_remaining_moves_even_if_portrait_returns() -> Result<()> {
    for rotate_back in [true, false] {
        let f = Fixture::new();
        let hub = crate::Hub::new(f.dir(), (430, 932));
        hub.video.publish(430, 932, vec![180; 430 * 932 * 3]);
        let c = &hub.control;
        c.set_fast(true)?;
        let video = hub.video.clone();
        let rig = Rig::default();
        let pressed = AtomicBool::new(false);
        rig.connect(c, move |line| {
            if line == "press left" {
                pressed.store(true, SeqCst);
            } else if line.starts_with("move ") && pressed.swap(false, SeqCst) {
                video.publish(932, 430, vec![200; 430 * 932 * 3]);
                if rotate_back {
                    video.publish(430, 932, vec![220; 430 * 932 * 3]);
                }
            }
        })?;
        let result = c.call("swipe", &swipe());
        let lines = rig.lines.lock().unwrap();
        let down = lines.iter().position(|s| s == "press left").unwrap();
        let first = lines[down + 1..]
            .iter()
            .position(|s| s.starts_with("move "))
            .unwrap();
        assert_eq!(&lines[down + 2 + first..], ["release left"]);
        assert!(result.is_err());
        drop(lines);
        if rotate_back {
            let before = rig.count("home");
            c.call("move_to", &json!({"x":120, "y":350}))?;
            assert_eq!(rig.count("home"), before + 1);
        }
    }
    Ok(())
}
