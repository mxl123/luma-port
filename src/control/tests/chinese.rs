use super::*;

#[test]
fn chinese_validates_the_whole_request_before_sending_and_never_blindly_selects() -> Result<()> {
    let f = Fixture::new();
    let hub = crate::Hub::new(f.dir(), (430, 932));
    let c = &hub.control;
    let rig = Rig::default();
    rig.connect(c, |_| {})?;
    assert!(validate_text("你好世界，中文测试123！").is_ok());
    for text in [
        "中文🙂",
        "测试\n",
        "中文\t",
        "中文abc",
        "123中文",
        &"汉".repeat(129),
    ] {
        assert!(validate_text(text).is_err());
        assert!(c.call("type", &json!({"text":text})).is_err());
    }
    assert!(c.call("type", &json!({"text":"中文"})).is_err());
    assert_eq!(rig.count("type "), 0);
    hub.video.publish(430, 932, vec![230; 430 * 932 * 3]);
    let e = c.call("type", &json!({"text":"你好世界"})).unwrap_err();
    assert_eq!(
        rig.count("type "),
        if crate::ocr::available() { 2 } else { 0 }
    );
    assert_eq!(rig.count("key "), 0);
    assert!(!format!("{e:#}").contains("你好世界"));
    Ok(())
}

#[test]
fn typing_permits_the_link_poll_but_never_a_real_move_or_enter() -> Result<()> {
    let frame = ring(150, 300);
    let guard = Guard::new(
        Arc::new(move || Ok((frame.clone(), SystemTime::now(), 1, 1))),
        Arc::default(),
    );
    guard.begin_frames(true, Screen::default())?;
    guard.composing(true);
    for command in ["type nihaoshi", "move", "type jie", "key 2"] {
        guard.before_send(command)?;
    }
    for command in ["move 0 1", "click left 45", "key enter", "key 12", "key 0"] {
        assert!(guard.before_send(command).is_err());
    }
    guard.admit(2);
    assert!(guard.before_send("move").is_err());
    Ok(())
}

#[test]
fn chinese_stops_between_pinyin_chunks_on_mirror_loss() -> Result<()> {
    if !crate::ocr::available() {
        return Ok(());
    }
    let f = Fixture::new();
    let hub = crate::Hub::new(f.dir(), (430, 932));
    let rig = Rig::default();
    let video = hub.video.clone();
    rig.connect(&hub.control, move |line| {
        if line.starts_with("type ") {
            video.stop();
        }
    })?;
    hub.video.publish(430, 932, vec![230; 430 * 932 * 3]);
    assert!(hub
        .control
        .call("type", &json!({"text":"你好世界"}))
        .is_err());
    assert_eq!(rig.count("type "), 1);
    assert_eq!(rig.count("key "), 0);
    Ok(())
}
