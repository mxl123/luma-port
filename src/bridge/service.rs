use super::{
    process::{self, Endpoint, Startup},
    wire::{self, Request, Snapshot, IO_TIMEOUT},
};
use crate::{
    receiver::{self, AdaptiveDisplay, Event},
    video::{Frame, Video},
};
use anyhow::{Context, Result};
use std::{
    net::Ipv4Addr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{oneshot, watch, Notify, Semaphore},
    time::{timeout, Instant},
};

const IDLE_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct State {
    session: u64,
    phase: Event,
    model: Option<String>,
    frame: Option<Arc<Frame>>,
    confirmed: bool,
}

#[derive(Clone)]
pub(super) struct Feed {
    latest: watch::Sender<State>,
    delivered: Arc<AtomicU64>,
    video: Video,
    display: Arc<AdaptiveDisplay>,
    compatibility: bool,
}

impl Feed {
    pub(super) fn new(start: &Startup) -> Self {
        Self {
            latest: watch::channel(State {
                session: 1,
                phase: Event::Ready,
                model: None,
                frame: None,
                confirmed: false,
            })
            .0,
            delivered: Arc::default(),
            video: Video::for_receiver(),
            display: Arc::new(AdaptiveDisplay::new(start.quality)),
            compatibility: start.pin.is_none(),
        }
    }

    pub(super) fn status(&self, event: Event) {
        self.latest.send_modify(|s| match event {
            Event::ClientInfo { model } => {
                s.model = (model.len() <= 128).then_some(model);
            }
            Event::Disconnected => {
                self.video.clear();
                s.session += 1;
                s.confirmed = false;
                s.frame = None;
                s.model = None;
                s.phase = Event::Disconnected;
            }
            phase => s.phase = phase,
        });
    }

    pub(super) fn frame(&self, w: u32, h: u32, rgb: Vec<u8>, bytes: usize, decode: Duration) {
        if let Some((health, moving)) = self.video.publish_with_bytes(w, h, rgb, bytes, decode) {
            self.display.observe_network(health, moving);
        }
        if let Ok(frame) = self.video.latest() {
            self.latest.send_modify(|s| s.frame = Some(frame));
        }
    }

    async fn client(&self, mut io: TcpStream, token: &str, stop: &Notify) -> Result<()> {
        timeout(IO_TIMEOUT, wire::authenticate(&mut io, token)).await??;
        let mut rx = self.latest.subscribe();
        rx.mark_changed();
        let mut sent = None;
        loop {
            match timeout(IO_TIMEOUT, wire::read::<Request>(&mut io)).await?? {
                Request::Stop => {
                    io.write_u8(1).await?;
                    stop.notify_one();
                    return Ok(());
                }
                Request::Next { quality, confirm } => {
                    if self.display.mode() != quality {
                        self.display.set_mode(quality);
                    }
                    if let Some(id) = confirm {
                        self.latest.send_if_modified(|s| {
                            if self.compatibility
                                && s.session == id
                                && s.frame.is_some()
                                && !s.confirmed
                            {
                                s.confirmed = true;
                                true
                            } else {
                                false
                            }
                        });
                    }
                }
            }
            // Heartbeats detect a dead peer even when iOS stops emitting video.
            let _ = timeout(Duration::from_millis(400), rx.changed()).await;
            let state = rx.borrow_and_update().clone();
            let frame = state.frame.filter(|f| sent != Some(f.seq));
            let header = Snapshot {
                session: state.session,
                compatibility: self.compatibility,
                confirmed: state.confirmed,
                phase: state.phase,
                model: state.model,
                quality: self.display.mode(),
                tier: self.display.tier(),
                frame: frame.as_deref().map(Into::into),
            };
            timeout(IO_TIMEOUT, async {
                wire::send(&mut io, &header).await?;
                if let Some(frame) = frame {
                    io.write_all(frame.rgb.as_raw()).await?;
                    self.delivered.fetch_max(header.session, Ordering::Relaxed);
                    sent = Some(frame.seq);
                }
                anyhow::Ok(())
            })
            .await??;
        }
    }

    pub(super) async fn serve(&self, listener: TcpListener, token: String) -> Result<()> {
        let stop = Arc::new(Notify::new());
        let slots = Arc::new(Semaphore::new(8));
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut last_use = Instant::now();
        loop {
            tokio::select! {
                _ = stop.notified() => return Ok(()),
                _ = tick.tick() => {
                    let state = self.latest.borrow();
                    let shown = self.delivered.load(Ordering::Relaxed);
                    if self.latest.receiver_count() > 0 {
                        last_use = Instant::now();
                    } else if shown != 0 && shown != state.session {
                        // A detached receiver is retained for this sender only.
                        return Ok(());
                    } else if state.frame.is_some() && shown == state.session {
                        last_use = Instant::now();
                    } else if last_use.elapsed() >= IDLE_GRACE {
                        return Ok(());
                    }
                }
                accepted = listener.accept() => {
                    let (io, _) = accepted?;
                    if let Ok(slot) = slots.clone().try_acquire_owned() {
                        let (feed, token, stop) = (self.clone(), token.clone(), stop.clone());
                        tokio::spawn(async move {
                            let _slot = slot;
                            // A failed or closed client must never stop AirPlay.
                            let _ = feed.client(io, &token, &stop).await;
                        });
                    }
                }
            }
        }
    }
}

pub(super) async fn run(start: Startup) -> Result<()> {
    let owner = process::claim(&start.dir)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let endpoint = Endpoint {
        pid: std::process::id(),
        port: listener.local_addr()?.port(),
        token: crate::settings::secret(),
    };
    let feed = Feed::new(&start);
    let frames = feed.clone();
    let status = feed.clone();
    let name = if feed.compatibility {
        "LumaPort Link"
    } else {
        "LumaPort"
    };
    let (halt, shutdown) = oneshot::channel();
    let ready = Arc::new(Notify::new());
    let signal = ready.clone();
    let air = receiver::run(
        name.into(),
        start.pin,
        feed.display.clone(),
        move |w, h, rgb, bytes, decode| frames.frame(w, h, rgb, bytes, decode),
        move |event| {
            if event == Event::Ready {
                signal.notify_one();
            }
            status.status(event);
        },
        shutdown,
    );
    tokio::pin!(air);
    tokio::select! {
        done = &mut air => return done,
        _ = ready.notified() => {}
    }
    // Publish only once the AirPlay listener itself is ready.
    owner.publish(&endpoint).context("无法保存接收器状态")?;
    #[cfg(target_os = "macos")]
    let _activity = crate::ui::mac_activity::MirrorActivity::begin();
    let result = feed.serve(listener, endpoint.token).await;
    let _ = halt.send(());
    air.await?;
    result
}
