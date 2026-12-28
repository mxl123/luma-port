//! Loopback tests exercise the production HTTP router, MCP SDK, video cache,
//! authenticated TCP client and HID command layer. Neither the user's ports
//! nor any physical board are used.
use crate::{control::Link, mcp, Hub};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

const TOKEN: &str = "test-only-capability";
const VERSION: &str = "2025-06-18";
const TIMEOUT: Duration = Duration::from_secs(10);

async fn serve(check: impl FnOnce(Hub, u16) -> Result<()> + Send + 'static) -> Result<()> {
    serve_with(false, check).await
}

async fn serve_with(
    calibrated: bool,
    check: impl FnOnce(Hub, u16) -> Result<()> + Send + 'static,
) -> Result<()> {
    let root = std::env::temp_dir().join(format!("lumaport-http-{}", rand::random::<u64>()));
    let dir = root.join("lumaport");
    if calibrated {
        iphone_mcp_action::config::save_motion(
            &dir,
            &iphone_mcp_motion::MotionConfig {
                calibrated: true,
                screen: iphone_mcp_motion::Screen { w: 414., h: 736. },
                ..Default::default()
            },
        )?;
    }
    let hub = Hub::new(dir, (414, 736));
    let (ready, port) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(mcp::serve(hub.clone(), 0, TOKEN, move |p| {
        let _ = ready.send(p);
    }));
    let port = tokio::time::timeout(TIMEOUT, port).await??;
    let result = tokio::task::spawn_blocking(move || check(hub, port)).await;
    task.abort();
    if calibrated {
        std::fs::remove_dir_all(root)?;
    }
    result?
}

// This server returns fixed-length JSON. Keep one HTTP/1.1 socket open so the
// latency measurement includes real HTTP work but not a reconnect per request.
struct Client {
    socket: BufReader<TcpStream>,
    host: String,
    id: u64,
}

impl Client {
    fn open(port: u16) -> Result<Self> {
        let host = format!("127.0.0.1:{port}");
        let socket = TcpStream::connect(&host)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(TIMEOUT))?;
        socket.set_write_timeout(Some(TIMEOUT))?;
        Ok(Self {
            socket: BufReader::new(socket),
            host,
            id: 0,
        })
    }

    fn post(&mut self, token: &str, extra: &str, body: Value) -> Result<(u16, Vec<u8>)> {
        let body = body.to_string();
        let request = format!(
            "POST /mcp/{token} HTTP/1.1\r\nHost: {}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nMCP-Protocol-Version: {VERSION}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
            self.host, body.len()
        );
        self.socket.get_mut().write_all(request.as_bytes())?;
        let mut line = String::new();
        self.socket.read_line(&mut line)?;
        let code = line
            .split_whitespace()
            .nth(1)
            .context("no HTTP status")?
            .parse()?;
        let mut size = None;
        loop {
            line.clear();
            ensure!(self.socket.read_line(&mut line)? > 0, "incomplete headers");
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    size = Some(value.trim().parse::<usize>()?);
                }
            }
        }
        let mut response = vec![0; size.context("expected a fixed length response")?];
        self.socket.read_exact(&mut response)?;
        Ok((code, response))
    }

    fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let body = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params});
        let (code, bytes) = self.post(TOKEN, "", body)?;
        ensure!(
            code == 200,
            "{method} failed: HTTP {code} {}",
            String::from_utf8_lossy(&bytes)
        );
        let mut message: Value = serde_json::from_slice(&bytes)?;
        ensure!(
            message["id"] == self.id
                && message["jsonrpc"] == "2.0"
                && message.get("result").is_some(),
            "{method} failed: {}",
            message["error"]
        );
        Ok(message["result"].take())
    }

    fn initialize(&mut self) -> Result<()> {
        let info = self.rpc(
            "initialize",
            json!({
                "protocolVersion":VERSION,"capabilities":{},
                "clientInfo":{"name":"lumaport-test","version":"1"}
            }),
        )?;
        assert_eq!(info["protocolVersion"], VERSION);
        assert_eq!(info["serverInfo"]["name"], "lumaport");
        assert!(info["capabilities"]["tools"].is_object());
        let (code, _) = self.post(
            TOKEN,
            "",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )?;
        assert_eq!(code, 202);
        Ok(())
    }

    fn call(&mut self, name: &str, arguments: Value) -> Result<Value> {
        self.rpc("tools/call", json!({"name":name,"arguments":arguments}))
    }

    fn ok(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let result = self.call(name, arguments)?;
        ensure!(
            result["isError"] != true,
            "{name} returned {}",
            result["content"][0]["text"]
        );
        Ok(result)
    }
}

fn text(result: &Value) -> Result<Value> {
    let item = result["content"]
        .as_array()
        .context("missing content")?
        .iter()
        .find(|x| x["type"] == "text")
        .context("missing text")?;
    Ok(serde_json::from_str(
        item["text"].as_str().context("invalid text")?,
    )?)
}

fn image(result: &Value) -> Result<image::RgbImage> {
    let picture = &result["content"][0];
    assert_eq!(picture["mimeType"], "image/jpeg");
    let bytes = STANDARD.decode(picture["data"].as_str().context("missing JPEG")?)?;
    Ok(image::load_from_memory(&bytes)?.to_rgb8())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handshake_tools_and_access_boundaries() -> Result<()> {
    serve(|hub, port| {
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}});
        let mut foreign = Client::open(port)?;
        foreign.host = "untrusted.invalid".into();
        assert_eq!(foreign.post(TOKEN, "", body.clone())?.0, 403);
        assert_eq!(
            Client::open(port)?
                .post(TOKEN, "Origin: https://untrusted.invalid\r\n", body.clone())?
                .0,
            403
        );
        assert_eq!(Client::open(port)?.post("wrong-token", "", body)?.0, 404);
        let mut c = Client::open(port)?;
        c.initialize()?;
        let list = c.rpc("tools/list", json!({}))?;
        let tools = list["tools"].as_array().context("tools")?;
        for name in [
            "status",
            "screen_info",
            "set_screen_size",
            "stream_status",
            "screenshot",
            "tap",
            "move_to",
            "verify_pointer",
            "long_press",
            "swipe",
            "type",
            "key",
            "scroll",
            "home_screen",
            "pointer_home",
            "wait_change",
            "observe_change",
            "safety_hold",
            "safety_status",
        ] {
            assert!(
                tools
                    .iter()
                    .any(|t| t["name"] == name && t["inputSchema"].is_object()),
                "missing {name}"
            );
        }
        assert_eq!(text(&c.ok("screen_info", json!({}))?)?["width"], 414);
        assert!(text(&c.ok("screen_info", json!({}))?)?["presets"].is_array());
        assert_eq!(
            c.call("set_screen_size", json!({"width":932,"height":430}))?["isError"],
            true
        );
        let resized = text(&c.ok("set_screen_size", json!({"width":393,"height":852}))?)?;
        assert_eq!(resized["width"], 393);
        assert_eq!(resized["height"], 852);
        assert_eq!(text(&c.ok("screen_info", json!({}))?)?["width"], 393);
        c.ok("set_screen_size", json!({"width":414,"height":736}))?;
        assert_eq!(c.call("tap", json!({"x":100,"y":100}))?["isError"], true);
        assert_eq!(c.call("screenshot", json!({}))?["isError"], true);
        hub.video.publish(180, 320, vec![28; 180 * 320 * 3]);
        let shot = c.ok("screenshot", json!({"max_side":160}))?;
        assert_eq!(image(&shot)?.dimensions(), (90, 160));
        assert_eq!(text(&shot)?["mapping_wh"], json!([414.0, 736.0]));
        let video = hub.video.clone();
        let changed = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            video.publish(180, 320, vec![222; 180 * 320 * 3]);
        });
        let after = c.ok("observe_change", json!({"timeout_ms":2000,"settle_ms":40}))?;
        changed.join().unwrap();
        assert!(image(&after)?.get_pixel(0, 0)[0] > 200);
        assert_eq!(text(&after)?["result"]["changed"], true);
        hub.video.clear();
        assert_eq!(c.call("screenshot", json!({}))?["isError"], true);
        Ok(())
    })
    .await
}

// Fixed test vector from Tapveo's protocol document. Reject any other reply.
// This simulated board acknowledges commands immediately, without physical HID.
fn board(hub: &Hub) -> Result<thread::JoinHandle<Result<Vec<String>>>> {
    watched_board(hub, |_| {})
}

pub(crate) fn board_handshake(mut socket: TcpStream) -> Result<BufReader<TcpStream>> {
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_nodelay(true)?;
    socket.write_all(b"# auth_required nonce=00112233445566778899aabbccddeeff\n")?;
    let mut reader = BufReader::new(socket);
    let mut auth = String::new();
    reader.read_line(&mut auth)?;
    ensure!(
        auth.trim_end() == "auth a46843faa15f961afff7c46288754e1b7c07f06b64770ee7ca35c5ef8157d2a3",
        "unexpected challenge response"
    );
    reader
        .get_mut()
        .write_all(b"ok auth\n# hello fw=iphone-mcp\n")?;
    Ok(reader)
}

pub(crate) fn watched_board(
    hub: &Hub,
    on_command: impl Fn(&str) + Send + 'static,
) -> Result<thread::JoinHandle<Result<Vec<String>>>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?.to_string();
    let video = hub.video.clone();
    let worker = thread::spawn(move || -> Result<_> {
        let mut reader = board_handshake(listener.accept()?.0)?;
        let mut received = Vec::new();
        loop {
            let mut command = String::new();
            if reader.read_line(&mut command)? == 0 {
                break;
            }
            let reply: &[u8] = if command.trim_end() == "status" {
                b"ok route=ble ble=secured interval_ms=auto(15)\n"
            } else {
                b"ok\n"
            };
            on_command(command.trim_end());
            received.push(command.trim_end().to_owned());
            reader.get_mut().write_all(reply)?;
            if command.starts_with("click left") && video.latest().is_ok() {
                // A screen update arriving *after* the HID reply.
                thread::sleep(Duration::from_millis(100));
                video.publish(180, 320, vec![229; 180 * 320 * 3]);
            }
        }
        Ok(received)
    });
    hub.control.set_fast(true)?;
    hub.control.connect(
        Link::Tcp {
            address,
            token: "test-token".into(),
        },
        414,
        736,
    )?;
    Ok(worker)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_screen_tap_waits_past_an_early_pointer_update() -> Result<()> {
    let video = crate::video::Video::new();
    video.publish(180, 320, vec![10; 180 * 320 * 3]);
    let prior = video.latest()?;
    let source = video.clone();
    let producer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let mut moved = vec![10; 180 * 320 * 3];
        moved[0..180 * 15 * 3].fill(64);
        source.publish(180, 320, moved);
        tokio::time::sleep(Duration::from_millis(145)).await;
        source.publish(180, 320, vec![230; 180 * 320 * 3]);
    });
    let (changed, result) = video.change(850, 80, Some(prior)).await?;
    producer.await?;
    assert!(changed && result.rgb.get_pixel(85, 170)[0] > 200);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn result_region_ignores_pointer_and_accepts_an_already_arrived_result() -> Result<()> {
    let video = crate::video::Video::new();
    video.publish(180, 320, vec![16; 180 * 320 * 3]);
    let before = video.latest()?;
    let area = crate::video::Region::new(&before, (414, 736), [100., 50., 80., 80.])?;
    let mut pixels = vec![16; 180 * 320 * 3];
    pixels[180 * 200 * 3..].fill(200);
    video.publish(180, 320, pixels);
    let source = video.clone();
    let result = tokio::spawn(async move { source.region_change(before, area).await });
    tokio::time::sleep(Duration::from_millis(45)).await;
    assert!(!result.is_finished());
    video.publish(180, 320, vec![230; 180 * 320 * 3]);
    let (_, f) = result.await??;
    assert_eq!(f.seq, 3);
    let area = crate::video::Region::new(&f, (414, 736), [100., 50., 80., 80.])?;
    video.publish(180, 320, vec![16; 180 * 320 * 3]);
    let (changed, f) = video.region_change(f, area).await?;
    assert!(changed && f.seq == 4);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn result_region_is_validated_before_hid_and_returns_first_change() -> Result<()> {
    serve(|hub, port| {
        let board = board(&hub)?;
        let mut c = Client::open(port)?;
        c.initialize()?;
        hub.video.publish(180, 320, vec![16; 180 * 320 * 3]);
        for rect in [[10, 10, 0, 25], [10, 720, 40, 40], [-1, 20, 10, 10]] {
            assert_eq!(
                c.call("tap", json!({"x":120,"y":410,"observe_region":rect}))?["isError"],
                true
            );
        }
        let reply = c.ok(
            "tap",
            json!({"x":120,"y":410,"observe":true, "observe_region":[264,130,125,90]}),
        )?;
        assert_eq!(text(&reply)?["result"]["changed"], true);
        assert!(image(&reply)?.get_pixel(130, 66)[0] > 200);
        hub.control.disconnect()?;
        let lines = board.join().unwrap()?;
        assert_eq!(lines.iter().filter(|s| s.starts_with("click")).count(), 1);
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pointer_check_requires_opt_in_for_recovery_and_respects_pause() -> Result<()> {
    serve(|hub, port| {
        let board = board(&hub)?;
        let mut c = Client::open(port)?;
        c.initialize()?;
        hub.video.publish(180, 320, vec![24; 180 * 320 * 3]);
        let initial = text(&c.ok("status", json!({}))?)?;
        assert_eq!(initial.get("pointer_check"), Some(&Value::Null));
        let report = text(&c.ok("verify_pointer", json!({}))?)?;
        assert_eq!(report["outcome"], "uncalibrated");
        assert_eq!(report["verified"], false);
        assert_eq!(report["recovered"], false);
        assert_eq!(text(&c.ok("status", json!({}))?)?["pointer_check"], report);
        c.ok("safety_hold", json!({}))?;
        assert_eq!(
            c.call("verify_pointer", json!({"recover":true}))?["isError"],
            true
        );
        assert!(text(&c.ok("status", json!({}))?)?["pointer_check"].is_null());
        hub.control.disconnect()?;
        let lines = board.join().unwrap()?;
        assert!(lines.iter().all(|line| line == "status"), "{lines:?}");
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_approval_is_scoped_to_one_mirror_session() -> Result<()> {
    serve(|hub, port| {
        let board = board(&hub)?;
        let mut client = Client::open(port)?;
        client.initialize()?;
        hub.video.reset(true);
        assert!(!hub.video.input_allowed());
        hub.video.publish(180, 320, vec![180; 180 * 320 * 3]);
        let (frame, pending) = hub.video.preview();
        let epoch = frame.unwrap().epoch;
        assert!(pending);
        assert_eq!(client.call("screenshot", json!({}))?["isError"], true);
        assert_eq!(
            client.call("key", json!({"combo":"enter"}))?["isError"],
            true
        );
        assert_eq!(
            client.call("tap", json!({"x":210,"y":310}))?["isError"],
            true
        );
        assert!(hub.video.confirm(epoch));
        assert!(!hub.video.confirm(epoch));
        client.ok("screenshot", json!({}))?;
        client.ok("key", json!({"combo":"enter"}))?;
        hub.video.clear();
        hub.video.publish(180, 320, vec![20; 180 * 320 * 3]);
        assert!(!hub.video.confirm(epoch));
        assert_eq!(
            client.call("key", json!({"combo":"enter"}))?["isError"],
            true
        );
        assert_eq!(client.call("screenshot", json!({}))?["isError"], true);
        hub.control.disconnect()?;
        let lines = board.join().unwrap()?;
        assert_eq!(
            lines.iter().filter(|s| s.as_str() == "key enter").count(),
            1
        );
        assert!(!lines.iter().any(|s| s.starts_with("click")));
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_clients_share_board_and_pause() -> Result<()> {
    serve(|hub, port| {
        let board = board(&hub)?;
        let (mut a, mut b) = (Client::open(port)?, Client::open(port)?);
        a.initialize()?;
        b.initialize()?;
        assert_eq!(text(&a.ok("status", json!({}))?)?["route"], "ble");
        a.ok("key", json!({"combo":"enter"}))?;
        hub.video.publish(180, 320, vec![30; 180 * 320 * 3]);
        let observed = b.ok("tap", json!({"x":210,"y":310,"observe":true}))?;
        assert!(image(&observed)?.get_pixel(0, 0)[0] > 200);
        assert_eq!(text(&observed)?["result"]["changed"], true);
        a.ok("safety_hold", json!({}))?;
        assert_eq!(text(&b.ok("safety_status", json!({}))?)?["paused"], true);
        assert_eq!(b.call("tap", json!({"x":215,"y":310}))?["isError"], true);
        hub.control.disconnect()?;
        let lines = board.join().unwrap()?;
        assert_eq!(
            lines.iter().filter(|s| s.starts_with("click left")).count(),
            1
        );
        assert_eq!(
            lines.iter().filter(|s| s.as_str() == "key enter").count(),
            1
        );
        assert!(lines.iter().any(|s| s.starts_with("move ")));
        Ok(())
    })
    .await
}

fn report(name: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let n = samples.len();
    let percentile = |p: usize| samples[(n * p).div_ceil(100) - 1].as_secs_f64() * 1000.;
    println!(
        "{name}  n={n}  p50={:.3} ms  p95={:.3} ms",
        percentile(50),
        percentile(95)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run with cargo test --release --locked integration::latency -- --ignored --nocapture"]
async fn latency() -> Result<()> {
    serve(|hub, port| {
        let board = board(&hub)?;
        let mut client = Client::open(port)?;
        client.initialize()?;
        for (name, args, n) in [
            ("screen_info", json!({}), 200),
            ("key", json!({"combo":"enter"}), 200),
            ("tap", json!({"x":210,"y":310}), 30),
        ] {
            client.ok(name, args.clone())?;
            let mut samples = Vec::with_capacity(n);
            for i in 0..n {
                let mut request = args.clone();
                if name == "tap" {
                    request["x"] = json!(if i % 2 == 0 { 120 } else { 210 });
                }
                let t = Instant::now();
                client.ok(name, request)?;
                samples.push(t.elapsed());
            }
            report(name, samples);
        }
        hub.control.disconnect()?;
        let lines = board.join().unwrap()?;
        assert_eq!(
            lines.iter().filter(|s| s.as_str() == "key enter").count(),
            201
        );
        assert_eq!(
            lines.iter().filter(|s| s.starts_with("click left")).count(),
            31
        );
        let pixels = iphone_mcp_vision::synth::background(608, 1080, 42).into_raw();
        for fresh in [true, false] {
            let mut samples = vec![];
            for index in 0..30 {
                if fresh {
                    hub.video.publish(608, 1080, pixels.clone());
                }
                let t = Instant::now();
                let shot = client.ok("screenshot", json!({}))?;
                samples.push(t.elapsed());
                assert_eq!(text(&shot)?["seq"], if fresh { index + 1 } else { 30 });
            }
            report(
                if fresh {
                    "new frame JPEG via MCP"
                } else {
                    "cached JPEG via MCP"
                },
                samples,
            );
        }
        Ok(())
    })
    .await
}

/// Run only when a real, idle USB controller was explicitly selected.
/// Sends ping/ver/wifi status/status. Does not send HID or configuration commands.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires LUMAPORT_TEST_PORT and an idle board"]
async fn read_only_usb_status() -> Result<()> {
    let path = std::env::var("LUMAPORT_TEST_PORT").context("set LUMAPORT_TEST_PORT")?;
    serve(move |hub, port| {
        let info = crate::board::inspect(&path)?;
        println!(
            "Firmware {} / Wi-Fi {} / TCP {}",
            info.version, info.wifi, info.tcp
        );
        let (status, _) = hub.control.connect(Link::Serial(path), 414, 736)?;
        println!("HID route {} / BLE {}", status["route"], status["ble"]);
        let mut c = Client::open(port)?;
        c.initialize()?;
        let mut samples = vec![];
        for _ in 0..30 {
            let started = Instant::now();
            let result = c.ok("status", json!({}))?;
            samples.push(started.elapsed());
            ensure!(text(&result)?["route"].is_string(), "missing route");
        }
        hub.control.disconnect()?;
        report("USB status via MCP", samples);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn observation_keeps_result_received_during_ack() -> Result<()> {
    let video = crate::video::Video::new();
    video.publish(180, 320, vec![16; 180 * 320 * 3]);
    let before = video.latest()?;
    // The phone already changed while the board was acknowledging the press.
    // A static AirPlay sender need not send any more frames.
    video.publish(180, 320, vec![192; 180 * 320 * 3]);
    let (changed, f) = tokio::time::timeout(
        Duration::from_millis(450),
        video.change(850, 80, Some(before)),
    )
    .await
    .context("waited for an unnecessary frame after the result arrived")??;
    assert!(changed);
    assert_eq!(f.seq, 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observe_uses_press_baseline_and_requested_image_size() -> Result<()> {
    serve(|hub, port| {
        hub.video.publish(180, 320, vec![12; 180 * 320 * 3]);
        let video = hub.video.clone();
        let board = watched_board(&hub, move |line| {
            if line.starts_with("move ") {
                // Pointer motion arrived before the click. The board fixture
                // sends the real (229) result 100 ms after clicking.
                video.publish(180, 320, vec![136; 180 * 320 * 3]);
            }
        })?;
        let mut c = Client::open(port)?;
        c.initialize()?;
        for args in [
            json!({"x":100,"y":280,"observe":true,"max_side":127}),
            json!({"x":100,"y":280,"observe":false,"max_side":256}),
        ] {
            assert_eq!(c.call("tap", args)?["isError"], true);
        }
        let result = c.ok(
            "tap",
            json!({"x":100,"y":280,"observe_region":[10,20,24,56]}),
        )?;
        assert!(
            image(&result)?.get_pixel(10, 10)[0] > 210,
            "returned pointer motion as the result"
        );
        hub.video.publish(180, 320, vec![12; 180 * 320 * 3]);
        let small = c.ok(
            "tap",
            json!({"x":110,"y":260,"observe":true,"max_side":160}),
        )?;
        assert_eq!(image(&small)?.dimensions(), (90, 160));
        assert_eq!(text(&small)?["result"]["changed"], true);
        hub.control.disconnect()?;
        let lines = board.join().unwrap()?;
        assert_eq!(lines.iter().filter(|s| s.starts_with("click")).count(), 2);
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fast_taps_need_local_consent_valid_calibration_and_an_unchanged_stream() -> Result<()> {
    for calibrated in [true, false] {
        serve_with(calibrated, move |hub, port| {
            let board = board(&hub)?;
            hub.control.set_fast(false)?;
            hub.video.publish(180, 320, vec![128; 180 * 320 * 3]);
            let mut client = Client::open(port)?;
            client.initialize()?;
            let args = json!({"x":180,"y":340,"fast":true,"observe":true,"max_side":256});
            assert_eq!(client.call("tap", args.clone())?["isError"], true);
            assert_eq!(hub.control.allow_mcp_estimates(true).is_ok(), calibrated);
            let info = text(&client.ok("screen_info", json!({}))?)?;
            assert_eq!(info["fast_taps_allowed"], calibrated);
            if calibrated {
                let result = client.ok("tap", args.clone())?;
                assert_eq!(text(&result)?["result"]["action"]["mode"], "open_loop");
                assert_eq!(image(&result)?.dimensions(), (144, 256));
                hub.control.set_paused(true);
                hub.control.set_paused(false);
                assert_eq!(client.call("tap", args.clone())?["isError"], true);
                hub.control.allow_mcp_estimates(true)?;
                hub.video.publish(320, 180, vec![48; 180 * 320 * 3]);
                hub.video.publish(180, 320, vec![48; 180 * 320 * 3]);
                assert_eq!(client.call("tap", args.clone())?["isError"], true);
                hub.control.allow_mcp_estimates(true)?;
                hub.video.clear();
                hub.video.publish(180, 320, vec![48; 180 * 320 * 3]);
            }
            assert_eq!(client.call("tap", args)?["isError"], true);
            hub.control.disconnect()?;
            let lines = board.join().unwrap()?;
            assert_eq!(
                lines.iter().filter(|l| l.starts_with("click")).count(),
                usize::from(calibrated)
            );
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn fade_extends_settling_and_cache_tracks_geometry() -> Result<()> {
    let video = crate::video::Video::new();
    video.publish(180, 320, vec![0; 180 * 320 * 3]);
    let first = video.latest()?;
    let a = first.screenshot((414, 736), 160)?;
    let b = first
        .screenshot_cached((393, 852), 160)
        .context("missing resized cache")?;
    assert_eq!(a.data, b.data);
    assert_ne!(a.meta["mapping_wh"], b.meta["mapping_wh"]);
    assert!(first.screenshot_cached((414, 736), 256).is_none());
    let source = video.clone();
    video.publish(180, 320, vec![120; 180 * 320 * 3]);
    let task = tokio::spawn(async move {
        for n in 1..=6 {
            tokio::time::sleep(Duration::from_millis(21)).await;
            source.publish(180, 320, vec![120 + n * 4; 180 * 320 * 3]);
        }
    });
    let (changed, frame) = video.change(850, 80, Some(first)).await?;
    task.await?;
    assert!(changed);
    assert_eq!(frame.rgb.get_pixel(0, 0)[0], 144);
    Ok(())
}

mod stream;

/// Include the HTTP client, command, wait, JPEG, response and JSON parse.
/// The shared loopback fixture publishes a complete result 100 ms after ACK.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "synthetic click-to-result latency"]
async fn feedback_latency() -> Result<()> {
    serve(|hub, port| {
        let worker = board(&hub)?;
        let mut client = Client::open(port)?;
        client.initialize()?;
        for region in [false, true] {
            let mut samples = Vec::with_capacity(12);
            for i in 0..13 {
                hub.video.publish(180, 320, vec![20; 180 * 320 * 3]);
                let mut args =
                    json!({"x": if i % 2 == 0 {120} else {210}, "y":310, "observe":true});
                if region {
                    args["observe_region"] = json!([264, 130, 125, 90]);
                }
                let t = Instant::now();
                let result = client.ok("tap", args)?;
                let elapsed = t.elapsed();
                // Check pixels after timing, every time. A stale or missing
                // image must fail the run instead of lowering the percentile.
                assert_eq!(text(&result)?["result"]["changed"], true);
                let rgb = image(&result)?;
                assert!(rgb.get_pixel(140, 70)[0] > 215);
                if i > 0 {
                    samples.push(elapsed);
                }
            }
            report(
                if region {
                    "tap observed region"
                } else {
                    "tap observed screen"
                },
                samples,
            );
        }
        hub.control.disconnect()?;
        let commands = worker.join().unwrap()?;
        assert_eq!(
            commands
                .iter()
                .filter(|s| s.starts_with("click left"))
                .count(),
            26
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn rotate_back_invalidates_old_screenshot_and_pending_approval() -> Result<()> {
    let video = crate::video::Video::new();
    video.reset(true);
    video.publish(180, 320, vec![16; 180 * 320 * 3]);
    let old = video.preview().0.unwrap().epoch;
    video.publish(320, 180, vec![16; 180 * 320 * 3]);
    assert!(!video.confirm(old));
    let current = video.preview().0.unwrap().epoch;
    assert!(video.confirm(current));
    let before = video.latest()?;
    video.publish(180, 320, vec![32; 180 * 320 * 3]);
    video.publish(320, 180, vec![240; 180 * 320 * 3]);
    assert!(video.input_allowed());
    assert_ne!(before.epoch, video.latest()?.epoch);
    assert!(video.change(150, 20, Some(before)).await.is_err());
    Ok(())
}
