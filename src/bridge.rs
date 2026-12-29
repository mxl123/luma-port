//! The desktop is a replaceable consumer. Only an explicit Stop tears down
//! the independent receiver. Dropping the desktop connection is a detach.
#[cfg(test)]
mod live_pointer;
mod process;
mod service;
#[cfg(test)]
mod tests;
mod wire;

use self::{
    process::{Endpoint, Startup},
    wire::{Request, Snapshot, IO_TIMEOUT},
};
use crate::i18n::msg;
use crate::{
    receiver::{AdaptiveDisplay, Event, QualityTier},
    settings::Settings,
    Hub,
};
use anyhow::{ensure, Context, Result};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{io::AsyncReadExt, net::TcpStream, sync::oneshot, time::timeout};

pub enum Update {
    Attached { compatibility: bool },
    Status(Event),
    Tier(QualityTier),
    Frame,
}

pub fn command() -> Option<i32> {
    let arg = std::env::args_os().nth(1)?;
    if arg != "--receiver-service" && arg != "--stop-receiver" {
        return None;
    }
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("receiver runtime")
        .block_on(async {
            if arg == "--receiver-service" {
                service::run(process::bootstrap()?).await
            } else {
                let dir = Settings::dir()?;
                if let Some(endpoint) = process::running(&dir)? {
                    shutdown(&endpoint, dir).await?;
                }
                Ok(())
            }
        });
    Some(if let Err(e) = result {
        eprintln!("LumaPort receiver: {e:#}");
        1
    } else {
        0
    })
}

async fn shutdown(endpoint: &Endpoint, dir: PathBuf) -> Result<()> {
    let mut io = wire::connect(endpoint).await?;
    timeout(IO_TIMEOUT, async {
        wire::send(&mut io, &Request::Stop).await?;
        ensure!(io.read_u8().await? == 1, msg::STOP_UNCONFIRMED);
        anyhow::Ok(())
    })
    .await??;
    // ACK precedes socket shutdown. Don't attach to the old listener when
    // switching between PIN and compatibility mode.
    let token = endpoint.token.clone();
    tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + IO_TIMEOUT;
        while process::running(&dir)?.is_some_and(|ep| ep.token == token) {
            ensure!(std::time::Instant::now() < deadline, msg::STOP_TIMEOUT);
            std::thread::sleep(Duration::from_millis(25));
        }
        Ok(())
    })
    .await?
}

pub async fn attach(
    hub: Hub,
    pin: Option<String>,
    display: Arc<AdaptiveDisplay>,
    notify: impl Fn(Update),
    mut stop: oneshot::Receiver<()>,
) -> Result<()> {
    let dir = Settings::dir()?;
    let mut previous = None;
    loop {
        let start = Startup {
            dir: dir.clone(),
            pin: pin.clone(),
            quality: display.mode(),
        };
        // Retry a lost IPC stream once. After a successful attachment, never
        // relaunch a service the operator may just have stopped externally.
        let reconnect = previous == Some(true);
        let ep = tokio::task::spawn_blocking(move || {
            if reconnect {
                process::running(&start.dir)?.context(msg::RECEIVER_STOPPED)
            } else {
                process::ensure_running(&start)
            }
        })
        .await??;
        let mut attached = false;
        let update = |event| {
            if matches!(event, Update::Attached { .. }) {
                attached = true;
            }
            notify(event);
        };
        tokio::select! {
            biased;
            wanted = &mut stop => {
                if wanted.is_ok() {
                    shutdown(&ep, dir).await?;
                }
                return Ok(());
            }
            result = stream(&ep, &hub, &display, update) => {
                if previous.is_some() {
                    return result.context(msg::RECEIVER_LOST);
                }
                hub.control.interrupt();
                hub.video.attached(true);
                notify(Update::Status(Event::Disconnected));
                previous = Some(attached);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

async fn stream(
    endpoint: &Endpoint,
    hub: &Hub,
    display: &AdaptiveDisplay,
    mut notify: impl FnMut(Update),
) -> Result<()> {
    let mut io = wire::connect(endpoint).await?;
    let mut previous = None;
    let mut phase = None;
    let mut model = None;
    let mut confirm = None;
    let mut pending = false;
    loop {
        let (snapshot, pixels) = timeout(IO_TIMEOUT, next(&mut io, display, confirm)).await??;
        let session = snapshot.session;
        let compatibility = snapshot.compatibility;
        if previous != Some(session) {
            if previous.is_some() {
                hub.control.interrupt();
                hub.video.clear();
                notify(Update::Status(Event::Disconnected));
            } else {
                hub.video.attached(compatibility);
                notify(Update::Attached { compatibility });
            }
            previous = Some(session);
            phase = None;
            model = None;
            pending = compatibility;
        }
        if model != snapshot.model {
            model = snapshot.model;
            if let Some(model) = &model {
                notify(Update::Status(Event::ClientInfo {
                    model: model.clone(),
                }));
            }
        }
        if display.sync_tier(snapshot.quality, snapshot.tier) {
            notify(Update::Tier(snapshot.tier));
        }
        if phase.as_ref() != Some(&snapshot.phase) {
            if snapshot.phase != Event::Disconnected {
                notify(Update::Status(snapshot.phase.clone()));
            }
            phase = Some(snapshot.phase);
        }
        if let (Some(info), Some(rgb)) = (snapshot.frame, pixels) {
            hub.video.receive(info, rgb)?;
            if pending && snapshot.confirmed {
                if let (Some(frame), true) = hub.video.preview() {
                    hub.video.confirm(frame.epoch);
                }
            }
            notify(Update::Frame);
        }
        // A desktop confirmation is valid only for this exact phone session.
        // If a disconnect races the request the receiver rejects the old id.
        pending &= !snapshot.confirmed;
        confirm = (pending && hub.video.input_allowed()).then_some(session);
    }
}

async fn next(
    io: &mut TcpStream,
    display: &AdaptiveDisplay,
    confirm: Option<u64>,
) -> Result<(Snapshot, Option<Vec<u8>>)> {
    let request = Request::Next {
        quality: display.mode(),
        confirm,
    };
    wire::send(io, &request).await?;
    let snapshot: Snapshot = wire::read(io).await?;
    let pixels = match &snapshot.frame {
        Some(info) => Some(wire::pixels(io, info).await?),
        None => None,
    };
    Ok((snapshot, pixels))
}
