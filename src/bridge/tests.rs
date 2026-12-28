//! No broadcast, real hardware, or user settings. Exercise real TCP and
//! replace the desktop process while the same producer continues publishing.
use super::*;
use crate::{receiver::QualityMode, settings::secret};
use service::Feed;
use tokio::{net::TcpListener, time::sleep};

fn config(compatibility: bool) -> Startup {
    Startup {
        dir: std::env::temp_dir().join(format!("lumaport-bridge-{}", secret())),
        pin: (!compatibility).then(|| "1234".to_owned()),
        quality: QualityMode::Auto,
    }
}

async fn start(start: &Startup) -> Result<(Feed, Endpoint, tokio::task::JoinHandle<Result<()>>)> {
    let owner = process::claim(&start.dir)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let ep = Endpoint {
        port: listener.local_addr()?.port(),
        pid: std::process::id(),
        token: secret(),
    };
    owner.publish(&ep)?;
    let feed = Feed::new(start);
    let service = feed.clone();
    let token = ep.token.clone();
    let task = tokio::spawn(async move {
        let _owner = owner;
        service.serve(listener, token).await
    });
    Ok((feed, ep, task))
}

fn picture(feed: &Feed, value: u8) {
    feed.frame(
        180,
        320,
        vec![value; 180 * 320 * 3],
        1024,
        Duration::from_millis(3),
    );
}

async fn desktop(dir: PathBuf, seq: u64, epoch: u64) -> Result<()> {
    let ep = process::running(&dir)?.context("missing receiver")?;
    assert_ne!(ep.pid, std::process::id());
    let hub = Hub::new(dir, (414, 736));
    let display = AdaptiveDisplay::new(QualityMode::Auto);
    let frame = tokio::sync::Notify::new();
    let model = std::cell::Cell::new(false);
    let session = stream(&ep, &hub, &display, |update| match update {
        Update::Frame => frame.notify_one(),
        Update::Status(Event::ClientInfo { model: name }) => model.set(name == "iPhone15,2"),
        _ => {}
    });
    tokio::select! {
        result = session => result?,
        ready = timeout(IO_TIMEOUT, frame.notified()) => ready?
    }
    let f = hub.video.latest()?;
    assert!(model.get());
    assert_eq!(f.seq, seq);
    assert_eq!(f.epoch, epoch);
    assert_eq!(f.rgb.get_pixel(0, 0)[0], seq as u8);
    assert_eq!(f.screenshot(hub.size(), 160)?.meta["seq"], seq);
    assert_eq!(f.decode, Duration::from_millis(3));
    if seq > 1 {
        assert!(f.at.elapsed() >= Duration::from_millis(1500));
        assert!(f.time.elapsed()? >= Duration::from_millis(1500));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_desktop_without_losing_the_mirror() -> Result<()> {
    const DIR: &str = "LUMAPORT_CHILD_TEST_DIR";
    const SEQ: &str = "LUMAPORT_CHILD_TEST_SEQ";
    const EPOCH: &str = "LUMAPORT_CHILD_TEST_EPOCH";
    if let Some(dir) = std::env::var_os(DIR) {
        return desktop(
            dir.into(),
            std::env::var(SEQ)?.parse()?,
            std::env::var(EPOCH)?.parse()?,
        )
        .await;
    }
    let start = config(false);
    let (feed, ep, task) = self::start(&start).await?;
    feed.status(Event::ClientInfo {
        model: "iPhone15,2".into(),
    });
    feed.status(Event::Connected);
    picture(&feed, 1);
    let mut first = wire::connect(&ep).await?;
    let display = AdaptiveDisplay::new(QualityMode::Auto);
    let (first_frame, _) = next(&mut first, &display, None).await?;
    let epoch = first_frame.frame.unwrap().epoch;
    drop(first);
    for seq in [1, 4] {
        if seq != 1 {
            for n in 2..=4 {
                picture(&feed, n);
            }
            // Outlive idle cleanup. Receiving a cached frame on reattachment
            // must not reset its age or require another phone keyframe.
            sleep(Duration::from_millis(5500)).await;
        }
        let exit = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "bridge::tests::restart_desktop_without_losing_the_mirror",
            ])
            .env(DIR, &start.dir)
            .env(SEQ, seq.to_string())
            .env(EPOCH, epoch.to_string())
            .status()?;
        assert!(exit.success());
        assert_eq!(process::running(&start.dir)?.unwrap().pid, ep.pid);
    }
    shutdown(&ep, start.dir.clone()).await?;
    task.await??;
    assert!(process::running(&start.dir)?.is_none());
    std::fs::remove_dir_all(start.dir)?;
    Ok(())
}

#[tokio::test]
async fn compatibility_consent_tracks_the_phone_not_the_desktop() -> Result<()> {
    let start = config(true);
    let (feed, ep, task) = self::start(&start).await?;
    feed.status(Event::Connected);
    picture(&feed, 10);
    let display = AdaptiveDisplay::new(QualityMode::Smooth);
    let hub = Hub::new(start.dir.clone(), (414, 736));
    let wake = tokio::sync::Notify::new();
    let link = stream(&ep, &hub, &display, |u| {
        if matches!(u, Update::Frame) {
            wake.notify_one();
        }
    });
    tokio::pin!(link);
    tokio::select! {
        r = &mut link => r?,
        _ = wake.notified() => {}
    }
    assert!(hub.video.latest().is_err());
    assert!(!hub.video.input_allowed());
    assert!(hub.video.confirm(hub.video.preview().0.unwrap().epoch));
    let mut inspect = wire::connect(&ep).await?;
    let session = timeout(IO_TIMEOUT, async {
        loop {
            tokio::select! {
                r = &mut link => r?,
                result = next(&mut inspect, &display, None) => {
                    let (s, _) = result?;
                    if s.confirmed {
                        assert_eq!(s.quality, QualityMode::Smooth);
                        break anyhow::Ok(s.session);
                    }
                }
            }
        }
    })
    .await??;
    let second = Hub::new(start.dir.clone(), (414, 736));
    let second_link = stream(&ep, &second, &display, |u| {
        if matches!(u, Update::Frame) {
            wake.notify_one();
        }
    });
    tokio::pin!(second_link);
    tokio::select! {
        r = &mut second_link => r?,
        _ = wake.notified() => {}
    }
    assert_eq!(second.video.latest()?.rgb.get_pixel(0, 0)[0], 10);
    let epoch = second.control.input_epoch();
    // Disconnect/reconnect entirely between client reads, same dimensions.
    feed.status(Event::Disconnected);
    feed.status(Event::Connected);
    picture(&feed, 90);
    let (new, _) = next(&mut inspect, &display, Some(session)).await?;
    assert_ne!(new.session, session);
    assert!(!new.confirmed);
    tokio::select! {
        r = &mut second_link => r?,
        _ = wake.notified() => {}
    }
    assert_ne!(second.control.input_epoch(), epoch);
    assert!(!second.video.input_allowed());
    assert!(second.video.latest().is_err());
    assert_eq!(second.video.preview().0.unwrap().rgb.get_pixel(0, 0)[0], 90);
    shutdown(&ep, start.dir.clone()).await?;
    task.await??;
    std::fs::remove_dir_all(start.dir)?;
    Ok(())
}

#[tokio::test]
async fn unauthenticated_peers_cannot_read_frames_or_stop_the_receiver() -> Result<()> {
    let start = config(false);
    let (feed, ep, task) = self::start(&start).await?;
    let mut wrong = ep.clone();
    wrong.token = secret();
    assert!(wire::connect(&wrong).await.is_err());
    let mut io = TcpStream::connect(("127.0.0.1", ep.port)).await?;
    wire::send(&mut io, &Request::Stop).await?;
    drop(io);
    picture(&feed, 17);
    let mut io = wire::connect(&ep).await?;
    let display = AdaptiveDisplay::new(QualityMode::Auto);
    let (_, pixels) = next(&mut io, &display, None).await?;
    assert_eq!(pixels.unwrap()[0], 17);
    shutdown(&ep, start.dir.clone()).await?;
    task.await??;
    std::fs::remove_dir_all(start.dir)?;
    Ok(())
}

#[tokio::test]
async fn detached_service_finishes_when_the_phone_disconnects() -> Result<()> {
    let start = config(false);
    let (feed, ep, task) = self::start(&start).await?;
    let mut io = wire::connect(&ep).await?;
    picture(&feed, 11);
    let display = AdaptiveDisplay::new(QualityMode::Auto);
    next(&mut io, &display, None).await?;
    drop(io);
    feed.status(Event::Disconnected);
    timeout(Duration::from_secs(3), task).await???;
    assert!(process::running(&start.dir)?.is_none());
    std::fs::remove_dir_all(start.dir)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "measure the real loopback RGB path in a release build"]
async fn full_size_loopback() -> Result<()> {
    let start = config(false);
    let (feed, ep, task) = self::start(&start).await?;
    let display = AdaptiveDisplay::new(QualityMode::Auto);
    let mut io = wire::connect(&ep).await?;
    let mut timings = Vec::new();
    for seq in 1..=200 {
        let rgb = vec![seq as u8; 1080 * 1920 * 3];
        feed.frame(1080, 1920, rgb, 4096, Duration::ZERO);
        let began = std::time::Instant::now();
        let (header, rgb) = next(&mut io, &display, None).await?;
        let rgb = rgb.unwrap();
        timings.push(began.elapsed());
        assert_eq!(header.frame.unwrap().seq, seq);
        assert_eq!(rgb.len(), 1080 * 1920 * 3);
        assert_eq!(rgb.last(), Some(&(seq as u8)));
    }
    timings.sort();
    println!(
        "1080x1920 loopback RGB n=200 p50={:?} p95={:?} max={:?}",
        timings[99], timings[189], timings[199]
    );
    shutdown(&ep, start.dir.clone()).await?;
    task.await??;
    std::fs::remove_dir_all(start.dir)?;
    Ok(())
}
