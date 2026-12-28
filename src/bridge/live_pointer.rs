//! Opt-in hardware test. Leave the confirmed, safe portrait mirror running
//! and close the desktop. Never start, confirm or stop a receiver here.
use super::*;
use crate::{control::Link, receiver::QualityMode, settings::Reconnect};
use anyhow::{anyhow, bail};
use serde_json::json;
use std::{env, fs};

// Read only these fields. Settings::load would create a missing settings file.
#[derive(serde::Deserialize)]
struct Setup {
    paused: bool,
    reconnect: Reconnect,
    size: crate::video::Size,
    quality: QualityMode,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live iPhone pointer movement requires MOVE_ONLY consent and an explicit USB port"]
async fn isolated_pointer_recovery() -> Result<()> {
    ensure!(
        env::var("LUMAPORT_TEST_POINTER_RECOVERY").as_deref() == Ok("MOVE_ONLY"),
        "pointer movement not authorized"
    );
    let port = env::var("LUMAPORT_TEST_PORT").context("USB port required")?;
    let real_dir = Settings::dir()?;
    let _lease = Settings::claim(&real_dir).context("close the desktop first")?;
    let setup: Setup = serde_json::from_reader(fs::File::open(real_dir.join("settings.json"))?)
        .map_err(|_| anyhow!("invalid desktop settings"))?;
    let Reconnect::Usb(target) = setup.reconnect else {
        bail!("saved USB target required");
    };
    let (w, h) = setup.size;
    ensure!(
        !setup.paused && !port.trim().is_empty() && target.port == port,
        "paused or USB port mismatch"
    );
    ensure!((100..=4096).contains(&w) && w < h && h <= 4096);
    let ep = process::running(&real_dir)?.context("no running receiver")?;
    let display = AdaptiveDisplay::new(setup.quality);
    let mut io = wire::connect(&ep).await?;
    let (snapshot, _) = timeout(IO_TIMEOUT, next(&mut io, &display, None)).await??;
    drop(io);
    ensure!(!snapshot.compatibility || snapshot.confirmed);
    let prior = snapshot.frame.context("no current mirror")?;

    // Isolate both the profile and its sibling legacy import directory.
    let root = env::temp_dir().join(format!("lumaport-probe-{}", crate::settings::secret()));
    fs::create_dir(&root)?;
    let hub = Hub::new(root.join("lumaport"), (w, h));
    let test = hub.clone();
    let mut worker = tokio::task::spawn_blocking(move || -> Result<f64> {
        let control = &test.control;
        let (status, usb) = control
            .connect(Link::KnownUsb(target), w, h)
            .map_err(|_| anyhow!("USB identity check failed"))?;
        ensure!(usb.is_some_and(|u| u.port == port), "USB port changed");
        ensure!(
            status["route"] == "ble" && status["ble"] == "secured",
            "secured BLE required"
        );
        ensure!(status["calibrated"] == false && control.profiles().is_empty());
        control.copy_ring_style(&real_dir)?;
        let epoch = control.input_epoch();
        loop {
            ensure!(!control.paused() && control.input_epoch() == epoch);
            if let Ok(frame) = test.video.latest() {
                ensure!(frame.epoch == prior.epoch && !frame.map((w, h)).landscape());
                if frame.seq > prior.seq && frame.at.elapsed() < Duration::from_millis(600) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let report = control
            .call_at("verify_pointer", &json!({"recover":true}), epoch)
            .map_err(|_| anyhow!("pointer check interrupted"))?;
        ensure!(
            report["outcome"] == "recovered"
                && report["verified"] == true
                && report["recovered"] == true,
            "outcome={} step={}",
            report["outcome"],
            report["failed_step"]
        );
        ensure!(control
            .profiles()
            .iter()
            .any(|p| p.calibrated && (p.width, p.height) == (w, h)));
        report["error_pt"].as_f64().context("missing pointer error")
    });

    // Race the reader directly, with no detached task that could keep moving
    // after its mirror disappears. Never pass a Stop request to the receiver.
    let result = tokio::select! {
        biased;
        _ = stream(&ep, &hub, &display, |event| {
            if matches!(event, Update::Status(Event::Disconnected | Event::Error(_))) {
                hub.control.set_paused(true);
            }
        }) => None,
        _ = tokio::time::sleep(Duration::from_secs(45)) => None,
        result = &mut worker => Some(result),
    };
    hub.control.interrupt();
    hub.control.set_paused(true);
    hub.video.clear();
    let Some(result) = result else {
        let _ = worker.await;
        bail!("mirror ended or recovery timed out");
    };
    let error = result??;
    ensure!((0.0..=3.0).contains(&error), "pointer error out of range");
    println!("outcome=recovered error_pt={error:.2}");
    Ok(())
}
