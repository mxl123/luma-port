//! Opt-in layout fixtures. Never open listeners, real settings, or device ports.
use super::*;

impl Desktop {
    pub(super) fn demo(ctx: &Context, folder: std::path::PathBuf) -> Self {
        let dir = folder.join("layout-test").join("lumaport");
        let mut prefs = Settings::create(&dir);
        prefs.pin = "2468".into();
        if let Ok(language) = std::env::var("LUMAPORT_TEST_LANGUAGE") {
            prefs.language = serde_json::from_value(Value::String(language)).unwrap_or_default();
        }
        let replay = std::env::var("LUMAPORT_TEST_REPLAY")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| (120..=36000).contains(n));
        if replay.is_some() {
            prefs.size = (414, 736);
        }
        let mut app = Self::with_settings(ctx, dir, prefs, None);
        ctx.set_theme(if std::env::var("LUMAPORT_TEST_DARK").is_ok() {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        });
        app.stop = Some(tokio::sync::oneshot::channel().0);
        app.server = Some(Ok(app.prefs.port));
        if let Some(count) = replay {
            app.panel = Some(Page::Desk);
            app.replay = Some(Replay::start(ctx.clone(), app.hub.video.clone(), count));
            app.device = Some(json!({"route":"ble", "calibrated":true, "endpoint":"Test pattern"}));
            app.manual_size_override = true;
        } else if std::env::var_os("LUMAPORT_TEST_FILM").is_some() {
            app.motion.enabled = true;
            app.motion.demo_time = Some(0.);
        }
        app
    }

    fn preview_pattern(&mut self, pending: bool) {
        self.panel = Some(Page::Desk);
        self.manual_size_override = true;
        self.compatibility = pending;
        self.detected_model = Some("iPhone 16 Plus".into());
        self.device = Some(json!({"route":"ble","ble":"secured","calibrated":true,
            "endpoint": if cfg!(windows) { "COM4" } else { "/dev/cu.usbmodem1101" }}));
        self.hub.video.reset(pending);
        let img = image::load_from_memory(include_bytes!("../../assets/brand/demo.png"))
            .expect("bundled test screen")
            .into_rgb8();
        self.hub
            .video
            .publish_with_bytes(860, 1864, img.into_raw(), 0, Duration::from_millis(2));
    }

    // Save frames produced by the real renderer. No desktop capture is needed.
    fn movie(&mut self, ctx: &Context, folder: &std::path::Path) {
        const FRAMES: usize = 315;
        // Windows may finish its first swap-chain resize after the first
        // render. Keep the demo clock at zero until the viewport settles.
        if ctx.will_discard() || ctx.cumulative_frame_nr() < 3 {
            ctx.request_repaint();
            return;
        }
        let done = ctx.input(|i| {
            let mut done = false;
            for event in &i.events {
                if let Event::Screenshot {
                    image, user_data, ..
                } = event
                {
                    if let Some(n) = user_data
                        .data
                        .as_ref()
                        .and_then(|d| d.downcast_ref::<usize>())
                    {
                        let path = folder.join(format!("{n:04}.rgba"));
                        std::fs::write(path, image.as_raw()).unwrap();
                        done |= *n + 1 == FRAMES;
                    }
                }
            }
            done
        });
        if done {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if self.debug_frame < FRAMES {
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(UserData::new(self.debug_frame)));
            self.debug_frame += 1;
            match self.debug_frame {
                81 => self.pin_visible = true,
                129 => {
                    self.pin_visible = false;
                    self.panel = Some(Page::Desk);
                    self.device = Some(json!({"route":"ble","calibrated":true}));
                }
                170 => self.preview_pattern(false),
                217 => self.pause(true),
                249 => self.pause(false),
                277 => self.open_panel(None),
                _ => {}
            }
            self.motion.demo_time = Some(self.debug_frame as f64 / 30.);
        }
        ctx.request_repaint();
    }

    pub(super) fn snapshot(&mut self, ctx: &Context) {
        let Ok(dir) = std::env::var("LUMAPORT_LAYOUT_TEST") else {
            return;
        };
        if let Some(replay) = &mut self.replay {
            if replay.update(self.seq, ctx.input(|i| i.focused)) {
                let ui_updates = replay.updates.len();
                let timing = replay.timing();
                let mut report = self.report();
                report["ui_updates"] = json!(ui_updates);
                report["replay_timing"] = timing;
                report["final_seq"] = json!(self.seq);
                let file = std::path::Path::new(&dir).join("replay.json");
                std::fs::write(file, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            return;
        }
        if self.motion.demo_time.is_some() {
            self.movie(ctx, std::path::Path::new(&dir));
            return;
        }
        if std::env::var_os("LUMAPORT_TEST_WINDOW").is_some() {
            return;
        }
        self.debug_frame += 1;
        let names = [
            "desk",
            "board",
            "mcp",
            "wifi",
            "pin",
            "live",
            "paused",
            "pending",
            "focus",
            "diagnostics",
            "keys",
            "error",
        ];
        let name = names[(self.debug_frame.saturating_sub(1) / 6).min(names.len() - 1)];
        if self.debug_frame <= names.len() * 6 && self.debug_frame % 6 == 4 {
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(UserData::new(name)));
        }
        ctx.input(|i| {
            for event in &i.events {
                if let Event::Screenshot {
                    image, user_data, ..
                } = event
                {
                    let Some(name) = user_data
                        .data
                        .as_ref()
                        .and_then(|d| d.downcast_ref::<&str>())
                    else {
                        continue;
                    };
                    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
                    image::save_buffer(
                        path,
                        image.as_raw(),
                        image.width() as u32,
                        image.height() as u32,
                        image::ColorType::Rgba8,
                    )
                    .unwrap();
                    if std::env::var_os("LUMAPORT_TEST_NATIVE").is_some() {
                        // Give the external title-bar check a stable OS surface.
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
            }
        });
        match self.debug_frame {
            6 => self.panel = Some(Page::Settings),
            12 => {
                self.panel = Some(Page::Mcp);
                for (key, ms) in [
                    ("screen_info", 1),
                    ("screenshot", 6),
                    ("tap", 192),
                    ("wait_change", 280),
                ] {
                    self.hub.record(false, key, Duration::from_millis(ms), true);
                }
            }
            18 => {
                self.hub.activity.clear();
                self.panel = Some(Page::Desk);
                self.wifi = true;
            }
            24 => {
                self.wifi = false;
                self.pin_visible = true;
                self.board.port = if cfg!(windows) {
                    "COM4".into()
                } else {
                    "/dev/cu.usbmodem1101".into()
                };
                self.board.ports = vec![board::Port {
                    name: self.board.port.clone(),
                    bootloader: false,
                }];
            }
            30 => self.preview_pattern(false),
            36 => self.hub.control.set_paused(true),
            42 => {
                self.hub.control.set_paused(false);
                self.preview_pattern(true);
            }
            48 => {
                self.preview_pattern(false);
                self.panel = None;
            }
            54 => {
                self.panel = Some(Page::Settings);
                self.show_diagnostics = true;
            }
            60 => {
                self.panel = Some(Page::Desk);
                self.show_diagnostics = false;
                self.shortcut_keys = true;
            }
            66 => {
                self.shortcut_keys = false;
                self.error = Some(msg::POINTER_LOST);
            }
            84.. => ctx.send_viewport_cmd(ViewportCommand::Close),
            _ => {}
        }
        ctx.request_repaint_after(Duration::from_millis(45));
    }
}

/// Compare uploads on a real, current graphics context. Include preparation
/// of egui's RGBA pixels, exclude the synthetic source and finish the upload
/// before sampling. Never run this benchmark on a normal application start.
pub(super) fn benchmark_upload(frame: &mut eframe::Frame) {
    use eframe::glow::{self, HasContext};
    let Some(gl) = frame.gl() else {
        eprintln!("Upload benchmark requires an OpenGL context");
        return;
    };
    let (w, h) = (884, 1920);
    let pixels: Vec<u8> = (0..(w * h * 3))
        .map(|n| ((n * 37 + n / 33) % 251) as u8)
        .collect();
    let mut direct = Vec::new();
    let mut normal = Vec::new();
    let mut simd = Vec::new();
    // SAFETY: Private textures on the current eframe context, restored before
    // returning. Slice lengths are exactly width * height * format channels.
    unsafe {
        let active = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D);
        let alignment = gl.get_parameter_i32(glow::UNPACK_ALIGNMENT);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        let textures = [
            gl.create_texture().unwrap(),
            gl.create_texture().unwrap(),
            gl.create_texture().unwrap(),
        ];
        for (index, tex) in textures.iter().enumerate() {
            gl.bind_texture(glow::TEXTURE_2D, Some(*tex));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            assert_eq!(gl.get_error(), glow::NO_ERROR, "texture {index}");
        }
        gl.finish();
        for i in 0..110 {
            for index in [i % 3, (i + 1) % 3, (i + 2) % 3] {
                gl.bind_texture(glow::TEXTURE_2D, Some(textures[index]));
                let start = Instant::now();
                let rgba;
                let (format, bytes) = if index == 0 {
                    (glow::RGB, pixels.as_slice())
                } else {
                    rgba = if index == 2 {
                        super::stage::preview_image(w as u32, h as u32, &pixels)
                    } else {
                        ColorImage::from_rgb([w as usize, h as usize], &pixels)
                    };
                    (glow::RGBA, rgba.as_raw())
                };
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    w,
                    h,
                    format,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(bytes)),
                );
                gl.finish();
                let time = start.elapsed().as_micros();
                assert_eq!(gl.get_error(), glow::NO_ERROR);
                if i >= 10 {
                    if index == 0 {
                        direct.push(time)
                    } else if index == 1 {
                        normal.push(time)
                    } else {
                        simd.push(time)
                    }
                }
            }
        }
        gl.bind_texture(glow::TEXTURE_2D, active);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, alignment);
        for texture in textures {
            gl.delete_texture(texture);
        }
    }
    for (label, mut times) in [("rgb", direct), ("egui", normal), ("simd", simd)] {
        times.sort_unstable();
        println!(
            "884x1920 GL upload, {label}: p50={} µs, p95={} µs",
            times[49], times[94]
        );
    }
}

/// Run the real window with synthetic H.264 input, allowing the renderer and
/// window system to apply their normal throttling and repaint behavior.
pub(super) struct Replay {
    count: usize,
    started: Instant,
    last: u64,
    updates: Vec<(u64, Instant)>,
    focused: usize,
    published: Arc<std::sync::Mutex<Vec<Instant>>>,
}

impl Replay {
    fn start(ctx: Context, video: crate::Video, count: usize) -> Self {
        let published = Arc::new(std::sync::Mutex::new(Vec::with_capacity(count)));
        let frames = published.clone();
        std::thread::spawn(move || {
            let mut send = crate::receiver::test_stream::moving_screen(video, move || {
                frames.lock().unwrap().push(Instant::now());
                ctx.request_repaint();
            });
            let start = Instant::now();
            for i in 0..count {
                let tick = start + Duration::from_nanos(i as u64 * 1_000_000_000 / 60);
                std::thread::sleep(tick.saturating_duration_since(Instant::now()));
                send(i);
            }
        });
        Self {
            count,
            started: Instant::now(),
            last: 0,
            updates: Vec::with_capacity(count),
            focused: 0,
            published,
        }
    }

    fn update(&mut self, seq: u64, focused: bool) -> bool {
        if self.last != seq {
            assert!(seq > self.last);
            self.updates.push((seq, Instant::now()));
            self.focused += usize::from(focused);
            self.last = seq;
        }
        seq as usize >= self.count || self.started.elapsed().as_secs() > self.count as u64 / 60 + 30
    }

    // Compare the entire run, including isolated stalls far outside the
    // 120-frame rolling diagnostics window. No pixels or input are logged.
    fn timing(&self) -> Value {
        fn intervals(stamps: impl Iterator<Item = Instant>) -> Value {
            let times: Vec<_> = stamps.collect();
            let gaps: Vec<_> = times.windows(2).map(|w| w[1] - w[0]).collect();
            let mut result = crate::metrics::distribution(gaps.iter().copied());
            result["over_33ms"] = json!(gaps.iter().filter(|d| d.as_millis() > 33).count());
            result["max_ms"] = json!(gaps.iter().max().map(|d| d.as_micros() as f64 / 1000.));
            result
        }
        let published = self.published.lock().unwrap();
        let mut skips: Vec<_> = self
            .updates
            .windows(2)
            .filter(|w| w[1].0 > w[0].0 + 1)
            .collect();
        skips.sort_by_key(|w| std::cmp::Reverse(w[1].0 - w[0].0));
        let events: Vec<_> = skips.iter().take(20).map(|w| {
            let (prior, current) = (w[0].0 as usize, w[1].0 as usize);
            let gaps = published.get(prior - 1..current).unwrap_or_default();
            json!({
                "after_seq": prior, "skipped": current - prior - 1,
                "ui_gap_ms":(w[1].1 - w[0].1).as_micros() as f64 / 1000.,
                "max_publish_gap_ms": gaps.windows(2).map(|pair| pair[1] - pair[0]).max().map(|d| d.as_micros() as f64 / 1000.)
            })
        }).collect();
        json!({
            "requested": self.count,
            "focused_updates": self.focused,
            "first_ui_seq":self.updates.first().map(|e|e.0),
            "published_intervals": intervals(published.iter().copied()),
            "publish_to_ui": crate::metrics::distribution(self.updates.iter().filter_map(|(seq, at)| {
                published.get(*seq as usize - 1).map(|p| at.saturating_duration_since(*p))
            })),
            "ui_intervals": intervals(self.updates.iter().map(|v| v.1)),
            "skip_events":skips.len(),
            "largest_skips": events,
        })
    }
}
