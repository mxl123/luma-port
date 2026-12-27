//! Sustained, hardware-independent contention test. The UI thread stalls
//! deliberately once to verify that obsolete pictures never queue up.
use super::*;
use std::sync::mpsc;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "release stress run with synthetic video and loopback clients"]
async fn sustained_preview() -> Result<()> {
    let fps = std::env::var("LUMAPORT_BENCH_FPS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60);
    let count = std::env::var("LUMAPORT_BENCH_FRAMES")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1200);
    ensure!(
        matches!(fps, 30 | 60) && (240..=36000).contains(&count),
        "expected 30/60 fps and 240..36000 frames"
    );
    serve(move |hub, port| replay(hub, port, count, fps)).await
}

fn replay(hub: Hub, port: u16, count: u64, fps: u64) -> Result<()> {
    let (wake, frames) = mpsc::sync_channel(1);
    let mut send = crate::receiver::test_stream::moving_screen(hub.video.clone(), move || {
        let _ = wake.try_send(());
    });
    let mut clients = vec![];
    send(0);
    ensure!(hub.video.latest()?.seq == 1, "missing IDR");
    let start = Instant::now() + Duration::from_millis(160);
    let scheduled = move |index: u64| start + Duration::from_nanos(1_000_000_000 * index / fps);
    let until = scheduled(count);
    for side in [640u32, 1024] {
        clients.push(thread::spawn(move || -> Result<_> {
            let mut client = Client::open(port)?;
            client.initialize()?;
            let mut timings = vec![];
            let mut seq = 0;
            thread::sleep(start.saturating_duration_since(Instant::now()));
            while Instant::now() < until {
                let at = Instant::now();
                let shot = client.ok("screenshot", json!({"max_side":side}))?;
                timings.push(at.elapsed());
                let next = text(&shot)?["seq"].as_u64().context("missing sequence")?;
                ensure!(next >= seq, "MCP frame went backwards");
                seq = next;
                if timings.len() % 25 == 1 {
                    ensure!(image(&shot)?.height() == side, "wrong cached side");
                }
                thread::sleep(Duration::from_millis(160).saturating_sub(at.elapsed()));
            }
            Ok((side, timings))
        }));
    }
    let view = hub.clone();
    let ui = thread::spawn(move || -> Result<_> {
        let mut paint = crate::ui::tests::headless_preview(view.clone());
        let mut last = 0;
        let mut recovery = None;
        let mut timings = vec![];
        while last < count {
            frames.recv_timeout(TIMEOUT)?;
            let seq = paint();
            if seq == last {
                continue;
            }
            ensure!(seq > last, "UI frame went backwards");
            if seq > 15 {
                timings.push((seq, Instant::now()));
            }
            last = seq;
            if seq >= count / 2 && recovery.is_none() {
                thread::sleep(Duration::from_millis(140));
                let current = view.video.latest()?.seq;
                let drawn = paint();
                ensure!(drawn >= current, "obsolete frame queued on recovery");
                recovery = Some(drawn - seq);
                last = drawn;
            }
        }
        Ok((timings, recovery.unwrap()))
    });
    // Join by sequence after the run. Sampling the latest frame again on the
    // UI thread can accidentally attribute a fast new frame to a slow old one.
    let mut sent = Vec::with_capacity(count as usize - 1);
    for i in 1..count {
        let desired = scheduled(i);
        thread::sleep(desired.saturating_duration_since(Instant::now()));
        let awake = Instant::now();
        send(i as usize);
        let f = hub.video.latest()?;
        ensure!(f.seq == i + 1, "missing output for payload {i}");
        let x = 50 + (i as usize % 120) * 8 + 24;
        let y = 80 + ((i as i32 % 120) * 30 % 3300 - 1650).unsigned_abs() as usize + 24;
        let point = f.rgb.get_pixel(x as _, y as _);
        ensure!(point[0] > 200 && point[1] < 65, "stale cursor at frame {i}");
        sent.push((
            f.seq,
            awake.saturating_duration_since(desired),
            f.decode,
            f.at,
            Instant::now().saturating_duration_since(desired),
        ));
    }
    let (times, recovered) = ui.join().unwrap()?;
    ensure!(!times.is_empty(), "no preview samples");
    let &(seq, wake, decode, _, worst) = sent.iter().max_by_key(|f| f.4).unwrap();
    println!("stream {count} frames at {fps} fps, full decode, final UI sequence {count}, advanced {recovered} frames after stall, maximum sender lag {worst:?}");
    println!("worst sender seq={seq} wake={wake:?} decode={decode:?} total={worst:?}");
    let mut total = Vec::with_capacity(times.len());
    let mut preview = Vec::with_capacity(times.len());
    for (seq, end) in times {
        // The warmup IDR is sequence 1. The first timed send is sequence 2.
        let &(id, _, _, published, _) = &sent[seq as usize - 2];
        ensure!(seq == id && end >= published, "invalid display timestamp");
        total.push(end.saturating_duration_since(scheduled(seq - 1)));
        preview.push(end.duration_since(published));
    }
    let warmed = &sent[14..];
    let wake: Vec<_> = warmed.iter().map(|f| f.1).collect();
    let decode: Vec<_> = warmed.iter().map(|f| f.2).collect();
    for (name, samples) in [
        ("scheduled_to_wake", wake),
        ("decode", decode),
        ("published_to_ui", preview),
        ("schedule_to_ui", total),
    ] {
        println!("{name} max={:?}", samples.iter().max().unwrap());
        report(name, samples);
    }
    for t in clients {
        let (side, times) = t.join().unwrap()?;
        ensure!(!times.is_empty(), "missing MCP samples");
        report(&format!("mcp_{side}"), times);
    }
    Ok(())
}
