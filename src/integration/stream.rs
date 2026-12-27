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

#[derive(Debug, Clone, Copy)]
struct StartDelay {
    // The preceding iteration was still busy when this frame became due.
    carried: Duration,
    // Time after max(entry, deadline) up to the actual send start.
    wait_overrun: Duration,
}

impl StartDelay {
    fn at(deadline: Instant, entry: Instant, began: Instant) -> Self {
        Self {
            carried: entry.saturating_duration_since(deadline),
            wait_overrun: began.saturating_duration_since(deadline.max(entry)),
        }
    }

    fn total(self) -> Duration {
        self.carried + self.wait_overrun
    }
}

struct Sent {
    seq: u64,
    start: StartDelay,
    decode: Duration,
    published: Instant,
    service: Duration,
}

impl Sent {
    fn elapsed(&self) -> Duration {
        self.start.total() + self.service
    }
}

#[test]
fn delayed_start_does_not_blame_previous_work_on_the_timer() {
    let t = Instant::now();
    let ms = Duration::from_millis;
    let deadline = t + ms(10);
    for (entry, began, previous, overrun) in [
        (0, 10, 0, 0),
        (3, 19, 0, 9),
        (10, 13, 0, 3),
        (25, 25, 15, 0),
        (25, 28, 15, 3),
    ] {
        let delay = StartDelay::at(deadline, t + ms(entry), t + ms(began));
        assert_eq!(delay.carried, ms(previous));
        assert_eq!(delay.wait_overrun, ms(overrun));
        assert_eq!(delay.total(), ms(began - 10));
    }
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
        let entry = Instant::now();
        thread::sleep(desired.saturating_duration_since(entry));
        let began = Instant::now();
        send(i as usize);
        let f = hub.video.latest()?;
        ensure!(f.seq == i + 1, "missing output for payload {i}");
        let x = 50 + (i as usize % 120) * 8 + 24;
        let y = 80 + ((i as i32 % 120) * 30 % 3300 - 1650).unsigned_abs() as usize + 24;
        let point = f.rgb.get_pixel(x as _, y as _);
        ensure!(point[0] > 200 && point[1] < 65, "stale cursor at frame {i}");
        let end = Instant::now();
        sent.push(Sent {
            seq: f.seq,
            start: StartDelay::at(desired, entry, began),
            decode: f.decode,
            published: f.at,
            service: end.duration_since(began),
        });
    }
    let (times, recovered) = ui.join().unwrap()?;
    ensure!(!times.is_empty(), "no preview samples");
    let slow = sent.iter().max_by_key(|s| s.elapsed()).unwrap();
    let worst = slow.elapsed();
    let (seq, wake, decode) = (slow.seq, slow.start.total(), slow.decode);
    println!("stream {count} frames at {fps} fps, full decode, final UI sequence {count}, advanced {recovered} frames after stall, maximum sender lag {worst:?}");
    println!("worst sender seq={seq} wake={wake:?} decode={decode:?} total={worst:?}");
    println!(
        "worst sender split carried={:?} wait_overrun={:?} service={:?}",
        slow.start.carried, slow.start.wait_overrun, slow.service
    );
    let mut total = Vec::with_capacity(times.len());
    let mut preview = Vec::with_capacity(times.len());
    for (seq, end) in times {
        // The warmup IDR is sequence 1. The first timed send is sequence 2.
        let Sent {
            seq: id, published, ..
        } = sent[seq as usize - 2];
        ensure!(seq == id && end >= published, "invalid display timestamp");
        total.push(end.saturating_duration_since(scheduled(seq - 1)));
        preview.push(end.duration_since(published));
    }
    let warmed = &sent[14..];
    for (name, samples) in [
        // Keep the original metric for comparisons with earlier runs.
        (
            "scheduled_to_wake",
            warmed.iter().map(|s| s.start.total()).collect(),
        ),
        ("carried", warmed.iter().map(|s| s.start.carried).collect()),
        (
            "wait_overrun",
            warmed.iter().map(|s| s.start.wait_overrun).collect(),
        ),
        ("sender_service", warmed.iter().map(|s| s.service).collect()),
        ("decode", warmed.iter().map(|s| s.decode).collect()),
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
