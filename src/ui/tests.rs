//! Drive real egui button events through the desktop and the loopback ESP32.
//! Do not start discovery, touch a user profile, or require physical devices.
use super::*;

fn desktop() -> Desktop {
    let ctx = Context::default();
    setup(&ctx);
    let dir = std::env::temp_dir().join(format!("lumaport-layout-{}", secret()));
    let mut prefs = Settings::create(&dir);
    prefs.language = Language::Chinese;
    prefs.size = (414, 736);
    Desktop::with_settings(&ctx, dir, prefs, None)
}

fn pass(app: &mut Desktop, events: Vec<Event>) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(840., 850.))),
        events,
        ..Default::default()
    };
    let _ = app.ctx.clone().run(input, |ctx| {
        app.poll();
        CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| app.stage(ui));
    });
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drag_reaches_esp_before_pointer_up() -> Result<()> {
    let mut app = desktop();
    let (tx, rx) = mpsc::channel();
    let worker = crate::integration::watched_board(&app.hub, move |line| {
        let _ = tx.send(line.to_owned());
    })?;
    app.device = Some(json!({"route":"ble","calibrated":true}));
    app.hub.video.publish(414, 736, vec![50; 414 * 736 * 3]);
    let start = pos2(420., 500.);
    let end = pos2(420., 370.);
    pass(&mut app, vec![Event::PointerMoved(start)]);
    pass(&mut app, vec![button(start, true)]);
    pass(&mut app, vec![Event::PointerMoved(end)]);
    // Give the host time to locate the start. No mouse-up was sent.
    let mut pressed = false;
    let mut moved_down = false;
    let until = Instant::now() + Duration::from_millis(600);
    while Instant::now() < until && !moved_down {
        pass(&mut app, vec![]);
        for line in rx.try_iter() {
            pressed |= line == "press left";
            moved_down |= pressed && line.starts_with("move ");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    pass(&mut app, vec![button(end, false)]);
    let until = Instant::now() + Duration::from_secs(2);
    while app.task.is_some() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(5)).await;
        pass(&mut app, vec![]);
    }
    app.hub.control.disconnect()?;
    let lines = worker.join().unwrap()?;
    assert!(moved_down, "no drag reached ESP32 until release: {lines:?}");
    assert_eq!(lines.iter().filter(|l| *l == "press left").count(), 1);
    assert_eq!(lines.iter().filter(|l| *l == "release left").count(), 1);
    assert!(!lines.iter().any(|l| l.starts_with("click ")));
    Ok(())
}

#[test]
#[ignore = "run with cargo test --release --locked preview_benchmark -- --ignored --nocapture"]
fn preview_benchmark() {
    let mut app = desktop();
    let pixels = iphone_mcp_vision::synth::background(884, 1920, 24).into_raw();
    let mut samples = Vec::new();
    for i in 0..110 {
        app.hub.video.publish(884, 1920, pixels.clone());
        let start = Instant::now();
        pass(&mut app, vec![]);
        let elapsed = start.elapsed().as_micros();
        assert_eq!(app.seq, i + 1);
        if i >= 10 {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    println!(
        "884x1920 desktop preview, CPU only (100 frames): p50={} µs, p95={} µs",
        samples[49], samples[94]
    );
}

#[test]
fn preview_pixels_match_egui_at_unaligned_widths() {
    for w in [2, 3, 7, 31, 33, 180, 321, 664, 884, 1920] {
        let h = 13;
        let pixels: Vec<_> = (0..w * h * 3).map(|i| (i * 67 % 255) as u8).collect();
        let img = super::stage::preview_image(w, h, &pixels);
        assert_eq!(
            img,
            ColorImage::from_rgb([w as usize, h as usize], &pixels),
            "width {w}"
        );
    }
}

#[test]
fn reduced_texture_averages_all_four_rgb_samples_even_at_vector_tails() {
    for w in (2usize..=62).step_by(2).chain([608, 860, 884, 1920]) {
        let h = 10;
        let pixels: Vec<u8> = (0..w * h * 3)
            .map(|i| (i.wrapping_mul(97) ^ (i >> 2)) as u8)
            .collect();
        let mut rgba = vec![0; w * h];
        super::reduce::half(&pixels, &mut rgba, w);
        for (index, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
            let y = index / (w / 2);
            let x = index % (w / 2);
            let first = (2 * y * w + 2 * x) * 3;
            let channel = |c: usize| {
                let sum: u16 = [0, 3, w * 3, w * 3 + 3]
                    .iter()
                    .map(|offset| u16::from(pixels[first + c + offset]))
                    .sum();
                ((sum + 2) / 4) as u8
            };
            assert_eq!(
                pixel,
                &[channel(0), channel(1), channel(2), 255],
                "width {w}, index {index}"
            );
        }
    }
}

#[test]
fn reducing_the_preview_keeps_the_approved_original_and_resizes_while_idle() -> Result<()> {
    let mut app = desktop();
    let (w, h) = (884, 1920);
    let pixels = iphone_mcp_vision::synth::background(w, h, 24).into_raw();
    app.hub.video.publish(w, h, pixels.clone());
    pass(&mut app, vec![]);
    assert_eq!(app.preview.as_ref().unwrap().size(), [442, 960]);
    let report = app.report()["preview"].clone();
    let frame = app.hub.video.latest()?;
    assert_eq!(frame.rgb.as_raw(), &pixels);
    let copied = app
        .ctx
        .clone()
        .run(RawInput::default(), |ctx| app.copy_frame(ctx));
    let expected = ColorImage::from_rgb([884, 1920], &pixels);
    assert!(copied
        .platform_output
        .commands
        .iter()
        .any(|c| { matches!(c, OutputCommand::CopyImage(image) if image == &expected) }));
    // Moving an idle window onto a HiDPI screen must restore the original
    // without waiting for another frame or double-counting a UI update.
    app.ctx.set_pixels_per_point(2.);
    pass(&mut app, vec![]);
    pass(&mut app, vec![]);
    assert_eq!(app.preview.as_ref().unwrap().size(), [884, 1920]);
    assert_eq!(app.report()["preview"], report);
    app.ctx.set_pixels_per_point(1.);
    pass(&mut app, vec![]);
    pass(&mut app, vec![]);
    assert_eq!(app.preview.as_ref().unwrap().size(), [442, 960]);
    app.hub.video.publish(885, 1921, vec![25; 885 * 1921 * 3]);
    pass(&mut app, vec![]);
    assert_eq!(app.preview.as_ref().unwrap().size(), [885, 1921]);
    Ok(())
}

struct Preview {
    app: Desktop,
    rx: Receiver<String>,
    worker: std::thread::JoinHandle<Result<Vec<String>>>,
}

impl Preview {
    fn new() -> Result<Self> {
        let mut app = desktop();
        let (tx, rx) = mpsc::channel();
        let worker = crate::integration::watched_board(&app.hub, move |line| {
            let _ = tx.send(line.to_owned());
        })?;
        app.device = Some(json!({"route":"ble","calibrated":true}));
        app.hub.video.publish(414, 736, vec![50; 414 * 736 * 3]);
        assert!(app.panel.is_none());
        app.manual_size_override = true;
        let mut p = Self { app, rx, worker };
        p.frame(vec![Event::PointerMoved(pos2(420., 385.))], true);
        Ok(p)
    }
    fn frame(&mut self, events: Vec<Event>, focused: bool) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 740.))),
            events,
            focused,
            ..Default::default()
        };
        let _ = self.app.ctx.clone().run(input, |ctx| self.app.render(ctx));
    }
    fn events(&mut self, events: Vec<Event>) {
        self.frame(events, true);
    }
    async fn idle(&mut self) {
        tokio::time::timeout(Duration::from_secs(3), async {
            while self.app.task.is_some() {
                tokio::time::sleep(Duration::from_millis(4)).await;
                self.events(vec![]);
            }
        })
        .await
        .expect("worker did not finish");
    }
    fn finish(self) -> Result<Vec<String>> {
        self.app.hub.control.disconnect()?;
        self.worker.join().unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn diagnostics_moves_the_pointer_only_after_explicit_request() -> Result<()> {
    let mut p = Preview::new()?;
    p.app.board.restored = true;
    p.app.show_diagnostics = true;
    let render = |app: &mut Desktop, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 740.))),
            events,
            ..Default::default()
        };
        app.ctx.clone().run(input, |ctx| app.render(ctx))
    };
    let click = |app: &mut Desktop| {
        // Let the modal measure its scroll area before testing hit targets.
        render(app, vec![]);
        render(app, vec![]);
        let at = render(app, vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(t) if t.galley.text() == "验证并修复指针" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("verification button in diagnostics");
        render(app, vec![Event::PointerMoved(at)]);
        render(app, vec![button(at, true)]);
        render(app, vec![button(at, false)]);
        assert!(app.show_diagnostics, "modal closed by click at {at:?}");
    };
    p.app.pause(true);
    click(&mut p.app);
    assert!(p.app.task.is_none());
    assert!(p.rx.try_iter().all(|line| line == "status"));
    p.app.pause(false);
    assert!(p.app.can_input());
    click(&mut p.app);
    assert!(p.app.task == Some(Task::VerifyPointer));
    p.idle().await;
    // A static picture cannot establish movement, even with a saved profile.
    assert!(render(&mut p.app, vec![]).shapes.iter().any(|s| {
        matches!(&s.shape, Shape::Text(t) if t.galley.text().contains("投屏画面未更新"))
    }));
    assert_eq!(p.app.report()["desktop"]["verify_pointer"]["failed"], 1);
    let lines = p.finish()?;
    assert!(lines.iter().any(|line| line.starts_with("move ")));
    assert_eq!(lines.last().map(String::as_str), Some("status"));
    assert!(lines.iter().all(|line| matches!(
        line.split_whitespace().next(),
        Some("status" | "move" | "pace")
    )));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_downsampling_does_not_change_esp_motion_or_clicks() -> Result<()> {
    async fn run(multiplier: u32) -> Result<Vec<String>> {
        let mut p = Preview::new()?;
        let (w, h) = (414 * multiplier, 736 * multiplier);
        p.app
            .hub
            .video
            .publish(w, h, vec![50; w as usize * h as usize * 3]);
        let at = pos2(517., 213.);
        p.events(vec![Event::PointerMoved(at)]);
        let size = p.app.preview.as_ref().unwrap().size();
        assert_eq!(
            size,
            if multiplier == 1 {
                [414, 736]
            } else {
                [621, 1104]
            }
        );
        p.events(vec![button(at, true), button(at, false)]);
        p.idle().await;
        let frames: Vec<_> = p
            .finish()?
            .into_iter()
            .filter(|v| v.starts_with("move ") || v.starts_with("click "))
            .collect();
        assert!(frames.iter().any(|s| s.starts_with("move ")), "{frames:?}");
        assert_eq!(
            frames
                .iter()
                .filter(|s| s.starts_with("click left"))
                .count(),
            1,
            "{frames:?}"
        );
        Ok(frames)
    }
    assert_eq!(run(1).await?, run(3).await?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn click_with_both_edges_in_one_input_frame_is_sent_once() -> Result<()> {
    let mut p = Preview::new()?;
    let pos = pos2(420., 385.);
    p.events(vec![button(pos, true), button(pos, false)]);
    p.idle().await;
    assert!(p.app.error.is_none(), "{:?}", p.app.error);
    let lines = p.finish()?;
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("click left")).count(),
        1,
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.starts_with("press ")));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hold_releases_once_on_escape_focus_loss_exit_or_stream_change() -> Result<()> {
    let mut p = Preview::new()?;
    let pos = pos2(420., 385.);
    for reason in ["exit", "lost focus", "new session", "escape"] {
        p.events(vec![Event::PointerMoved(pos)]);
        p.events(vec![button(pos, true)]);
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if p.rx.try_iter().any(|l| l == "press left") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
                p.events(vec![]);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no press for {reason}, {:?}", p.app.error));
        match reason {
            "exit" => p.events(vec![Event::PointerGone]),
            "lost focus" => p.frame(vec![], false),
            "new session" => {
                p.app.hub.video.reset(false);
                p.app.hub.video.publish(414, 736, vec![0; 414 * 736 * 3]);
                p.events(vec![]);
            }
            _ => {
                p.events(vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]);
                assert!(p.app.hub.control.paused());
                assert!(p.app.panel.is_none());
            }
        }
        p.events(vec![button(pos, false)]);
        p.idle().await;
        assert!(p.app.pointer_down.is_none());
        assert!(p.app.input.pending.is_none());
        assert_eq!(
            p.rx.try_iter().filter(|l| l == "release left").count(),
            1,
            "{reason}"
        );
    }
    let lines = p.finish()?;
    assert_eq!(lines.iter().filter(|l| *l == "press left").count(), 4);
    assert!(!lines.iter().any(|l| l.starts_with("click ")), "{lines:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wheel_accumulates_subpixel_steps_and_drops_stale_or_modified_input() -> Result<()> {
    let mut p = Preview::new()?;
    let wheel = |dy, modifiers| Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., dy),
        modifiers,
    };
    p.events(vec![
        wheel(100., Modifiers::CTRL),
        wheel(-15., Modifiers::NONE),
    ]);
    p.events(vec![wheel(-18., Modifiers::NONE)]);
    p.idle().await;
    p.events(vec![wheel(-28., Modifiers::NONE)]);
    p.events(vec![Event::PointerGone]);
    p.events(vec![
        Event::PointerMoved(pos2(420., 385.)),
        wheel(-6., Modifiers::NONE),
    ]);
    p.idle().await;
    p.events(vec![wheel(999., Modifiers::NONE)]);
    p.idle().await;
    let lines = p.finish()?;
    let scrolls: Vec<_> = lines
        .iter()
        .filter(|l| l.starts_with("scroll "))
        .map(String::as_str)
        .collect();
    assert_eq!(scrolls, ["scroll 1 0", "scroll -6 0"]);
    Ok(())
}

struct SizingBoard {
    wait: Receiver<()>,
    release: Sender<()>,
    worker: std::thread::JoinHandle<Result<Vec<String>>>,
}

// Stall the first status query after the simulated board has connected.
fn sizing_board(app: &mut Desktop) -> Result<SizingBoard> {
    let (entered, wait) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let queries = std::cell::Cell::new(0);
    let board = crate::integration::watched_board(&app.hub, move |line| {
        if line == "status" {
            queries.set(queries.get() + 1);
            if queries.get() == 2 {
                entered.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        }
    })?;
    app.device = Some(json!({"route":"ble","calibrated":true}));
    app.hub.control.set_paused(true);
    app.hub.video.publish(414, 736, vec![0; 414 * 736 * 3]);
    Ok(SizingBoard {
        wait,
        release,
        worker: board,
    })
}

async fn finish_size(app: &mut Desktop) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while app.task.is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
            app.poll();
        }
    })
    .await
    .expect("screen-size worker did not finish");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn size_change_from_the_previous_phone_cannot_disable_new_phone_detection() -> Result<()> {
    let mut app = desktop();
    let board = sizing_board(&mut app)?;
    app.apply_size((375, 667), false);
    board.wait.recv_timeout(Duration::from_secs(3))?;
    app.hub.video.clear();
    app.tx
        .send(Msg::Air(receiver::Event::Disconnected))
        .unwrap();
    app.tx
        .send(Msg::Air(receiver::Event::ClientInfo {
            model: "iPhone15,2".into(),
        }))
        .unwrap();
    app.hub.video.publish(786, 1704, vec![0; 786 * 1704 * 3]);
    app.poll();
    board.release.send(())?;
    finish_size(&mut app).await;
    assert_eq!(app.hub.size(), (414, 736));
    assert!(!app.manual_size_override);
    app.maybe_auto_adapt();
    finish_size(&mut app).await;
    assert_eq!(app.hub.size(), (393, 852));
    app.hub.control.disconnect()?;
    assert!(board
        .worker
        .join()
        .unwrap()?
        .iter()
        .all(|line| line == "status"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_the_receiver_drops_manual_size_even_if_disconnect_is_ignored() -> Result<()> {
    let mut app = desktop();
    let (stop, rx) = tokio::sync::oneshot::channel();
    app.stop = Some(stop);
    app.hub.video.publish(414, 736, vec![0; 414 * 736 * 3]);
    app.apply_size((375, 667), false);
    finish_size(&mut app).await;
    assert!(app.manual_size_override);
    app.stop_air(false);
    rx.await?;
    app.tx
        .send(Msg::Air(receiver::Event::Disconnected))
        .unwrap();
    app.tx.send(Msg::Stopped(None)).unwrap();
    app.poll();
    // Mimic reception from a new phone without starting an AirPlay listener.
    app.hub.video.reset(false);
    app.tx
        .send(Msg::Air(receiver::Event::ClientInfo {
            model: "iPhone15,2".into(),
        }))
        .unwrap();
    app.hub.video.publish(786, 1704, vec![0; 786 * 1704 * 3]);
    app.poll();
    app.maybe_auto_adapt();
    finish_size(&mut app).await;
    assert_eq!(app.hub.size(), (393, 852));
    Ok(())
}

async fn first_frame_while_busy(app: &mut Desktop) -> Result<SizingBoard> {
    let board = sizing_board(app)?;
    let control = app.hub.control.clone();
    let query = std::thread::spawn(move || control.call("status", &json!({})));
    board.wait.recv_timeout(Duration::from_secs(3))?;
    app.tx
        .send(Msg::Air(receiver::Event::ClientInfo {
            model: "iPhone15,2".into(),
        }))
        .unwrap();
    app.poll();
    app.maybe_auto_adapt();
    finish_size(app).await;
    assert_eq!(app.hub.size(), (414, 736));
    board.release.send(())?;
    query.join().unwrap()?;
    Ok(board)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_first_frame_retries_model_size_without_another_frame() -> Result<()> {
    let mut app = desktop();
    let board = first_frame_while_busy(&mut app).await?;
    // The phone has gone still. No new model report or video frame will arrive.
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.maybe_auto_adapt();
    finish_size(&mut app).await;
    assert_eq!(app.hub.size(), (393, 852));
    assert!(app.error.is_none());
    app.hub.control.disconnect()?;
    assert!(board
        .worker
        .join()
        .unwrap()?
        .iter()
        .all(|line| line == "status"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_first_frame_does_not_overwrite_a_later_manual_selection() -> Result<()> {
    let mut app = desktop();
    let board = first_frame_while_busy(&mut app).await?;
    app.apply_size((375, 667), false);
    finish_size(&mut app).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.maybe_auto_adapt();
    finish_size(&mut app).await;
    assert_eq!(app.hub.size(), (375, 667));
    app.hub.control.disconnect()?;
    assert_eq!(
        board.worker.join().unwrap()?,
        ["status", "status", "status"]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_size_change_does_not_disable_future_adaptation() -> Result<()> {
    let mut app = desktop();
    app.apply_size((2, 4), false);
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        app.poll();
        if app.task.is_none() {
            break;
        }
    }
    assert!(app.error.is_some());
    assert_eq!(app.hub.size(), (414, 736));
    assert!(!app.manual_size_override);
    app.tx
        .send(Msg::Air(receiver::Event::ClientInfo {
            model: "unrecognized".into(),
        }))
        .unwrap();
    app.hub.video.publish(780, 1688, vec![0; 780 * 1688 * 3]);
    app.poll();
    app.maybe_auto_adapt();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        app.poll();
        if app.task.is_none() {
            break;
        }
    }
    assert_eq!(app.hub.size(), (390, 844));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_error_clears_stale_device_and_secrets_stay_out_of_errors() -> Result<()> {
    let mut p = Preview::new()?;
    p.app.typing = "text in progress".into();
    p.app.action("status", json!({}));
    p.idle().await;
    p.app.hub.control.disconnect()?;
    let err = iphone_mcp_link::LinkError::NotConnected("host-private-token".into());
    p.app.tx.send(Msg::Job(Err(err.into()))).unwrap();
    p.app.poll();
    assert!(p.app.device.is_none());
    assert!(p.app.typing.is_empty());
    let e = p.app.error.as_ref().unwrap().text(p.app.prefs.language);
    assert!(!e.contains("host-private-token"));
    assert!(e.contains("连接"));
    p.finish()?;
    Ok(())
}

pub(crate) fn headless_preview(hub: Hub) -> impl FnMut() -> u64 {
    let mut app = desktop();
    app.hub = hub;
    app.manual_size_override = true;
    move || {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1088., 748.))),
            ..Default::default()
        };
        let _ = app.ctx.clone().run(input, |ctx| app.render(ctx));
        app.seq
    }
}

#[test]
fn detected_model_uses_the_active_language_without_changing_the_stream() {
    let mut app = desktop();
    app.tx
        .send(Msg::Air(receiver::Event::ClientInfo {
            model: "iPhone12,8".into(),
        }))
        .unwrap();
    app.poll();
    let render = |app: &mut Desktop, events| {
        let input = RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(560., 630.))),
            ..Default::default()
        };
        app.ctx.clone().run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| app.inspector(ui, Page::Settings));
        })
    };
    let at = render(&mut app, vec![])
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "设备尺寸与指针归零" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap();
    render(&mut app, vec![Event::PointerMoved(at)]);
    render(&mut app, vec![button(at, true)]);
    render(&mut app, vec![button(at, false)]);
    for (lang, model) in [
        (Language::Chinese, "iPhone SE (第 2 代)"),
        (Language::English, "iPhone SE (2nd gen.)"),
    ] {
        app.prefs.language = lang;
        assert!(
            render(&mut app, vec![]).shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::Text(t) if t.galley.text().contains(model))
            }),
            "missing {model}"
        );
    }
}

#[test]
fn active_warnings_follow_the_interface_language_without_echoing_device_data() {
    let mut app = desktop();
    app.tx
        .send(Msg::Job(Err(anyhow::anyhow!(
            "pointer not found: private-reply"
        ))))
        .unwrap();
    for (language, expected) in [
        (Language::Chinese, "未找到可靠的指针"),
        (Language::English, "Pointer not found"),
    ] {
        app.prefs.language = language;
        let mut found = false;
        for _ in 0..2 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720., 390.))),
                ..Default::default()
            };
            let output = app.ctx.clone().run(input, |ctx| app.render(ctx));
            for s in output.shapes {
                if let Shape::Text(t) = s.shape {
                    assert!(!t.galley.text().contains("private-reply"));
                    found |= t.galley.text().contains(expected);
                }
            }
        }
        assert!(found, "missing warning for {language:?}");
    }
}

#[test]
fn typed_and_serialized_errors_keep_their_actionable_details_in_both_languages() {
    let mut app = desktop();
    let blocked = iphone_mcp_link::LinkError::BadCommand(msg::ORIENTATION_CHANGED.to_string());
    app.handle_job_error(Some(Task::Gesture), &blocked.into());
    assert_eq!(app.error.as_ref(), Some(&msg::ORIENTATION_CHANGED));
    let flash = anyhow::anyhow!("serial port timeout").context(msg::FLASH_FAILED);
    app.handle_job_error(Some(Task::Flash), &flash);
    assert_eq!(app.error.as_ref(), Some(&msg::FLASH_FAILED));

    app.tx
        .send(Msg::Air(receiver::Event::Error(
            "视频解码失败 · 已切换备用解码器，等待关键帧".into(),
        )))
        .unwrap();
    app.poll();
    let warning = app.receiver_error.as_ref().unwrap();
    assert!(warning.text(Language::English).contains("keyframe"));
    assert!(warning.text(Language::Chinese).contains("等待关键帧"));
    for lang in [Language::English, Language::Chinese] {
        let unknown = msg::receiver_event("视频解码失败 · private-reply");
        assert!(!unknown.text(lang).contains("private-reply"));
    }
}

#[test]
fn interrupted_text_keeps_only_the_unconfirmed_suffix() {
    let mut app = desktop();
    app.task = Some(Task::Type);
    app.typing = "confirmed suffix".into();
    app.typed.store(10, Ordering::Release);
    app.tx
        .send(Msg::Job(Err(anyhow::anyhow!("safety_hold"))))
        .unwrap();
    app.poll();
    assert_eq!(app.typing, "suffix");
    assert!(!app.refocus_text);
    assert!(!app
        .error
        .unwrap()
        .text(app.prefs.language)
        .contains("suffix"));
}

#[test]
fn interrupted_chinese_reports_characters_but_drains_confirmed_bytes() {
    let mut app = desktop();
    app.task = Some(Task::Type);
    app.typing = "中文123".into();
    app.typed.store("中文".len(), Ordering::Release);
    app.tx
        .send(Msg::Job(Err(anyhow::anyhow!(
            crate::control::InterruptedInput {
                reason: msg::HAN_NOT_FOUND,
                confirmed: 2
            }
        ))))
        .unwrap();
    app.poll();
    assert_eq!(app.typing, "123");
    let message = app.error.unwrap();
    let english = message.text(Language::English);
    assert!(english.contains("No matching candidate"));
    assert_eq!(english.matches("Confirmed 2 / 5").count(), 1);
    assert!(!english.contains("123"));
    let error = message.text(Language::Chinese);
    assert!(error.contains("2 / 5"), "{error}");
    assert_eq!(error.matches("已确认").count(), 1);
    assert!(error.contains("请检查全拼"), "{error}");
    assert!(!error.contains("123"));
}

#[test]
fn enter_does_not_send_chinese_or_ime_composition() {
    let mut app = desktop();
    app.device = Some(json!({"route":"ble","calibrated":true}));
    app.hub.video.publish(414, 736, vec![50; 414 * 736 * 3]);
    let keyboard = |app: &mut Desktop, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(350., 400.))),
            events,
            ..Default::default()
        };
        let _ = app.ctx.clone().run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| app.text_input(ui, true));
        });
    };
    let enter = || Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    app.refocus_text = true;
    app.typing = "中文".into();
    keyboard(&mut app, vec![]);
    assert!(app.ctx.wants_keyboard_input());
    keyboard(&mut app, vec![enter()]);
    assert!(app.task.is_none());
    assert_eq!(app.typing, "中文");
    assert!(app.ctx.wants_keyboard_input());
    app.typing = "zhong".into();
    keyboard(&mut app, vec![Event::Ime(ImeEvent::Disabled), enter()]);
    assert!(app.task.is_none());
    assert_eq!(app.typing, "zhong");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keyboard_switch_needs_a_confirmed_mirror_and_an_idle_controller() -> Result<()> {
    let mut p = Preview::new()?;
    p.app.open_panel(Some(Page::Desk));
    p.app.shortcut_keys = true;
    p.app.typing = "你好".into();
    let frame = |app: &mut Desktop, size, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        app.ctx.clone().run(input, |ctx| app.render(ctx))
    };
    let small = vec2(720., 390.);
    for size in [
        small,
        vec2(840., 570.),
        vec2(880., 650.),
        vec2(960., 690.),
        vec2(1920., 1080.),
    ] {
        for (language, labels) in [
            (
                Language::English,
                ["Send", "Switch Phone Keyboard", "Bksp", "→"],
            ),
            (Language::Chinese, ["发送", "切换手机输入法", "退格", "→"]),
        ] {
            p.app.prefs.language = language;
            frame(&mut p.app, size, vec![]);
            let output = frame(&mut p.app, size, vec![]);
            for label in labels {
                assert!(output.shapes.iter().any(|s| matches!(&s.shape,
                    Shape::Text(t) if t.galley.text() == label && s.clip_rect.contains_rect(t.visual_bounding_rect())
                )), "{label} clipped at {size:?}");
            }
        }
    }
    let click = |app: &mut Desktop| {
        frame(app, small, vec![]);
        let at = frame(app, small, vec![])
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "切换手机输入法" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("phone keyboard switch");
        frame(app, small, vec![Event::PointerMoved(at)]);
        frame(app, small, vec![button(at, true)]);
        frame(app, small, vec![button(at, false)]);
    };
    p.app.hub.video.clear();
    click(&mut p.app);
    assert!(p.app.task.is_none());
    p.app.hub.video.reset(true);
    p.app.hub.video.publish(414, 736, vec![50; 414 * 736 * 3]);
    click(&mut p.app);
    assert!(p.app.task.is_none());
    let epoch = p.app.hub.video.preview().0.unwrap().epoch;
    assert!(p.app.hub.video.confirm(epoch));
    p.app.task = Some(Task::Type);
    click(&mut p.app);
    assert!(p.app.task == Some(Task::Type));
    p.app.task = None;
    click(&mut p.app);
    assert!(p.app.task == Some(Task::Key));
    p.idle().await;
    assert_eq!(p.app.typing, "你好");
    let lines = p.finish()?;
    assert_eq!(lines.iter().filter(|l| *l == "key ctrl+space").count(), 1);
    Ok(())
}

#[test]
fn reconnect_clears_receiver_warning_without_losing_a_board_error() {
    let mut app = desktop();
    app.error = Some("board".into());
    app.tx
        .send(Msg::Air(receiver::Event::Error("stream".into())))
        .unwrap();
    app.poll();
    assert_eq!(app.receiver_error, Some(msg::RECEIVER_FAILED));
    app.tx.send(Msg::Air(receiver::Event::Connected)).unwrap();
    app.poll();
    assert!(app.receiver_error.is_none());
    assert_eq!(app.error, Some("board".into()));
}

#[test]
fn stop_fences_late_frames_and_events_before_async_shutdown() -> Result<()> {
    let mut app = desktop();
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    app.stop = Some(stop);
    app.tx
        .send(Msg::Air(receiver::Event::WaitingVideo))
        .unwrap();
    app.poll();
    assert!(app.connecting);
    app.hub.video.reset(true);
    app.hub.video.publish(180, 320, vec![100; 180 * 320 * 3]);
    let epoch = app.hub.video.preview().0.unwrap().epoch;
    assert!(app.hub.video.confirm(epoch));
    let input = app.hub.control.input_epoch();
    app.stop_air(false);
    stopped.try_recv()?;
    assert_ne!(app.hub.control.input_epoch(), input);
    assert!(app.stopping);
    assert!(app.hub.video.latest().is_err());
    app.hub.video.clear();
    app.hub.video.publish(180, 320, vec![90; 180 * 320 * 3]);
    app.tx.send(Msg::Air(receiver::Event::Connected)).unwrap();
    app.poll();
    assert!(app.hub.video.preview().0.is_none());
    assert!(!app.hub.video.input_allowed());
    assert!(!app.connecting);
    app.tx.send(Msg::Stopped(None)).unwrap();
    app.poll();
    assert!(!app.stopping);
    assert!(app.stop.is_none());
    Ok(())
}

#[test]
fn live_footer_keeps_the_receiver_switches_clear_at_small_widths() {
    let mut app = desktop();
    app.stop = Some(tokio::sync::oneshot::channel().0);
    app.prefs.language = Language::English;
    app.manual_size_override = true;
    app.hub.video.publish(180, 320, vec![60; 180 * 320 * 3]);
    for width in [720., 800., 960.] {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 390.))),
            ..Default::default()
        };
        let out = app.ctx.clone().run(input, |ctx| app.render(ctx));
        let label = |s: &str| {
            out.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(t) if t.galley.text() == s => Some(t.visual_bounding_rect()),
                _ => None,
            })
        };
        let switches = label("Compatibility mode").unwrap();
        let stop = label("Stop Receiving").unwrap();
        let hint = label("Mirroring continues when you close the window");
        if width >= 960. {
            assert!(hint.is_some());
        }
        if let Some(hint) = hint {
            assert!(
                hint.left() > switches.right() + 34.,
                "hint overlaps mode switch at {width}"
            );
            assert!(hint.right() < stop.left() - 16.);
        }
    }
}

#[test]
fn confirmation_fits_both_languages_at_minimum_size() {
    let mut app = desktop();
    app.manual_size_override = true;
    app.stop = Some(tokio::sync::oneshot::channel().0);
    app.open_panel(Some(Page::Desk));
    app.hub.video.reset(true);
    app.hub.video.publish(180, 320, vec![80; 180 * 320 * 3]);
    for language in [Language::Chinese, Language::English] {
        app.prefs.language = language;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720., 390.))),
            ..Default::default()
        };
        let out = app.ctx.clone().run(input, |ctx| app.render(ctx));
        let t = app.labels();
        for label in [t.confirm_session, t.approve_access] {
            assert!(
                out.shapes.iter().any(|s| matches!(&s.shape,
                    Shape::Text(text) if text.galley.text() == label && text.galley.rows.len() == 1
                        && s.clip_rect.contains_rect(text.visual_bounding_rect())
                )),
                "{label} must fit on one line"
            );
        }
        assert!(!app.hub.video.input_allowed());
    }
}

#[test]
fn language_switch_updates_the_open_window_and_survives_restart() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("lumaport-language-{}", secret()));
    let mut app = desktop();
    app.prefs.language = Language::Chinese;
    app.writer = Some(crate::settings::Writer::start(dir.clone(), |e| {
        panic!("{e}")
    })?);
    app.stop = Some(tokio::sync::oneshot::channel().0);
    app.open_panel(Some(Page::Settings));
    let pin = app.prefs.pin.clone();
    let key = app.prefs.mcp_key.clone();
    let render = |app: &mut Desktop, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720., 390.))),
            events,
            ..Default::default()
        };
        app.ctx.clone().run(input, |ctx| app.render(ctx))
    };
    let visible = |out: &FullOutput, label: &str| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t)
                    if t.galley.text() == label
                        && s.clip_rect.contains_rect(t.visual_bounding_rect()) =>
                {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing or clipped {label}"))
    };
    render(&mut app, vec![]);
    let system = Language::System.labels();
    for (choice, expected, title, quality) in [
        (
            "English",
            Language::English,
            "Connect your iPhone",
            "Video quality",
        ),
        (
            "System",
            Language::System,
            system.connect_iphone,
            system.video_quality,
        ),
        ("简体中文", Language::Chinese, "连接你的 iPhone", "投屏画质"),
        (
            "English",
            Language::English,
            "Connect your iPhone",
            "Video quality",
        ),
    ] {
        let at = visible(&render(&mut app, vec![]), choice);
        render(&mut app, vec![Event::PointerMoved(at)]);
        render(&mut app, vec![button(at, true)]);
        render(&mut app, vec![button(at, false)]);
        let out = render(&mut app, vec![]);
        assert_eq!(app.prefs.language, expected);
        visible(&out, title);
        visible(&out, quality);
        assert!(app.stop.is_some());
    }
    drop(app);
    let saved = Settings::load(&dir)?;
    assert_eq!(saved.language, Language::English);
    assert_eq!(saved.pin, pin);
    assert_eq!(saved.mcp_key, key);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn collapsed_window_exposes_connect_and_settings_at_all_supported_sizes() {
    for (width, height) in [
        (720., 390.),
        (840., 610.),
        (960., 690.),
        (1280., 720.),
        (1920., 1080.),
    ] {
        let mut app = desktop();
        app.stop = Some(tokio::sync::oneshot::channel().0);
        let frame = |app: &mut Desktop, events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
                events,
                focused: true,
                ..Default::default()
            };
            let _ = app.ctx.clone().run(input, |ctx| app.render(ctx));
        };
        let click = |app: &mut Desktop, pos: Pos2| {
            frame(app, vec![Event::PointerMoved(pos)]);
            frame(app, vec![button(pos, true)]);
            frame(app, vec![button(pos, false)]);
        };
        let key = |app: &mut Desktop, key: Key, modifiers: Modifiers| {
            for pressed in [true, false] {
                frame(
                    app,
                    vec![Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    }],
                );
            }
        };
        frame(&mut app, vec![]);
        assert!(app.panel.is_none());
        if height == 390. || height == 690. {
            let y = if height == 390. { 310. } else { 535. };
            let pin = app.prefs.pin.clone();
            assert_eq!(pin.len(), 4);
            click(&mut app, pos2(width * 0.5, y));
            assert!(app.pin_visible);
            click(&mut app, pos2(width * 0.5 + 126., y));
            assert!(!app.pin_visible);
            assert_eq!(pin, app.prefs.pin);
        }
        let shifted = super::window::insets(&app.ctx).1 - 16.;
        click(&mut app, pos2(width - 155. - shifted, 28.));
        assert!(app.panel == Some(Page::Desk), "connect at width {width}");
        click(
            &mut app,
            pos2(width - 113., if height < 540. { 74. } else { 82. }),
        );
        assert!(app.panel == Some(Page::Mcp), "MCP tab at width {width}");
        click(
            &mut app,
            pos2(width - 32., if height < 540. { 74. } else { 82. }),
        );
        assert!(app.panel.is_none(), "collapse at width {width}");
        key(&mut app, Key::Comma, Modifiers::COMMAND);
        assert!(app.panel == Some(Page::Settings));
        key(&mut app, Key::Escape, Modifiers::NONE);
        assert!(app.panel.is_none());
        assert!(!app.hub.control.paused());
        click(&mut app, pos2(width - 54. - shifted, 28.));
        assert!(
            app.panel == Some(Page::Settings),
            "settings at width {width}"
        );
    }
}

#[test]
fn board_write_progress_stays_visible_and_leaving_settings_disarms_flash() {
    let mut app = desktop();
    app.open_panel(Some(Page::Settings));
    for task in [Task::Flash, Task::Configure] {
        app.task = Some(task);
        app.open_panel(None);
        assert!(app.panel == Some(Page::Settings));
        app.open_panel(Some(Page::Desk));
        assert!(app.panel == Some(Page::Settings));
    }
    app.task = None;
    app.board.confirm = true;
    app.open_panel(None);
    assert!(app.panel.is_none());
    assert!(!app.board.confirm);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn entrance_never_holds_or_duplicates_the_first_click() -> Result<()> {
    let mut p = Preview::new()?;
    let pos = pos2(420., 385.);
    p.app.motion.enabled = true;
    p.events(vec![Event::PointerMoved(pos2(14., 240.))]);
    p.events(vec![
        Event::PointerMoved(pos),
        button(pos, true),
        button(pos, false),
    ]);
    p.idle().await;
    let lines = p.finish()?;
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("click left")).count(),
        1,
        "{lines:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wheel_preferences_change_only_local_direction_and_gain() -> Result<()> {
    let mut p = Preview::new()?;
    p.app.prefs.pointer.reverse = true;
    p.app.prefs.pointer.scroll_percent = 150;
    p.events(vec![Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(2., -2.),
        modifiers: Modifiers::NONE,
    }]);
    p.idle().await;
    let lines = p.finish()?;
    let commands: Vec<_> = lines
        .iter()
        .filter(|l| l.starts_with("scroll "))
        .map(String::as_str)
        .collect();
    assert_eq!(commands, ["scroll -3 3"]);
    Ok(())
}

#[test]
fn clipboard_requires_an_approved_frame_from_the_visible_session() {
    let mut app = desktop();
    let context = app.ctx.clone();
    let copied = |app: &mut Desktop| {
        context
            .run(RawInput::default(), |ctx| app.copy_frame(ctx))
            .platform_output
            .commands
            .iter()
            .any(|v| matches!(v, OutputCommand::CopyImage(_)))
    };
    assert!(!copied(&mut app));
    app.hub.video.reset(true);
    app.hub.video.publish(18, 32, vec![30; 18 * 32 * 3]);
    pass(&mut app, vec![]);
    assert!(!copied(&mut app));
    assert!(app
        .hub
        .video
        .confirm(app.hub.video.preview().0.unwrap().epoch));
    assert!(copied(&mut app));
    app.hub.video.reset(false);
    app.hub.video.publish(18, 32, vec![41; 18 * 32 * 3]);
    assert!(!copied(&mut app));
    pass(&mut app, vec![]);
    assert!(copied(&mut app));
}

#[cfg(target_os = "macos")]
#[test]
fn title_bar_drags_and_double_clicks_do_not_open_controls() {
    let mut app = desktop();
    let context = app.ctx.clone();
    let mut run = |events| {
        let frame = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960., 690.))),
            events,
            focused: true,
            ..Default::default()
        };
        context.run(frame, |ctx| app.render(ctx)).viewport_output[&ViewportId::ROOT]
            .commands
            .clone()
    };
    let p = pos2(300., 24.);
    run(vec![]);
    run(vec![
        Event::PointerMoved(p),
        button(p, true),
        button(p, false),
    ]);
    let cmds = run(vec![button(p, true), button(p, false)]);
    assert!(
        cmds.iter()
            .any(|cmd| matches!(cmd, ViewportCommand::Maximized(true))),
        "{cmds:?}"
    );
    run(vec![button(p, true)]);
    let cmds = run(vec![Event::PointerMoved(pos2(345., 25.))]);
    assert!(
        cmds.iter()
            .any(|cmd| matches!(cmd, ViewportCommand::StartDrag)),
        "{cmds:?}"
    );
    assert!(app.panel.is_none());
}

#[cfg(windows)]
#[test]
fn window_close_button_honors_board_write_protection() {
    let mut app = desktop();
    let ctx = app.ctx.clone();
    let p = pos2(936., 23.);
    let click = |app: &mut Desktop, events| {
        let frame = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960., 690.))),
            events,
            focused: true,
            ..Default::default()
        };
        ctx.run(frame, |ctx| app.render(ctx)).viewport_output[&ViewportId::ROOT]
            .commands
            .iter()
            .any(|cmd| matches!(cmd, ViewportCommand::Close))
    };
    click(&mut app, vec![Event::PointerMoved(p)]);
    for task in [Some(Task::Flash), Some(Task::Configure), None] {
        app.task = task;
        assert_eq!(
            click(&mut app, vec![button(p, true), button(p, false)]),
            task.is_none()
        );
    }
}
