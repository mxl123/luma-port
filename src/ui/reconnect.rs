//! Restore a known board through the normal connection and status checks.
//! Never enqueue, resume or replay the input that discovered a broken link.
use super::*;

#[derive(Default)]
pub(super) struct Retry {
    delay: u64,
    after: Option<Instant>,
}

impl Retry {
    fn defer(&mut self) {
        self.delay = (self.delay * 2).clamp(1, 15);
        self.after = Some(Instant::now() + Duration::from_secs(self.delay));
    }
}

fn auth_rejected(error: &anyhow::Error) -> bool {
    // The link library redacts the server's reply and returns fixed messages.
    // Timeouts and a busy peer are transient, a rejected key is not.
    matches!(error.downcast_ref::<iphone_mcp_link::LinkError>(),
        Some(iphone_mcp_link::LinkError::NotConnected(reason))
            if reason.contains("TCP authentication") && !reason.contains("timed out"))
}

impl Desktop {
    pub(super) fn sync_pause(&mut self) {
        let paused = self.hub.control.paused();
        if self.prefs.paused != paused {
            self.prefs.paused = paused;
            self.save();
        }
    }

    pub(super) fn forget_board(&mut self) {
        self.board.retry = Retry::default();
        if self.prefs.reconnect.take().is_some() {
            self.save();
        }
    }

    pub(super) fn open_board(&mut self, link: Link, task: Task) {
        let wifi = matches!(link, Link::Tcp { .. });
        let size = self.size;
        let control = self.hub.control.clone();
        self.job(task, move || {
            let (data, usb) = control.connect(link, size.0, size.1)?;
            let target = if wifi {
                Some(Reconnect::Wifi)
            } else {
                usb.map(Reconnect::Usb)
            };
            Ok(Outcome::Linked(data, size, target))
        });
    }

    pub(super) fn update_device(&mut self, data: Value, size: Size) {
        self.route_check = Some(Instant::now());
        self.device = Some(data);
        self.size = size;
        self.synced_size = size;
        self.profiles = self.hub.control.profiles();
        self.auto_cal_note = None;
        if self.prefs.size != size {
            self.prefs.size = size;
            self.save();
        }
    }

    pub(super) fn linked(
        &mut self,
        data: Value,
        size: Size,
        target: Option<Reconnect>,
        automatic: bool,
    ) {
        self.board.retry = Retry::default();
        // Auto-calibration moves the pointer. Only start it on a manual link.
        self.board.restored = automatic;
        self.wifi = matches!(target, Some(Reconnect::Wifi));
        if self.wifi && !automatic {
            self.prefs.address = self.board.address.trim().to_owned();
            self.prefs.board_key = self.board.key.clone();
        }
        if let Some(Reconnect::Usb(usb)) = &target {
            self.board.port = usb.port.clone();
        }
        if !automatic || self.prefs.reconnect != target {
            self.prefs.reconnect = target;
            self.save();
        }
        self.update_device(data, size);
        if self.prefs.reconnect.is_none() {
            self.toast(msg::UNIDENTIFIED);
        } else if automatic {
            self.toast(msg::RECONNECTED);
        }
    }

    pub(super) fn retry_failed(&mut self, error: &anyhow::Error) {
        if self.prefs.reconnect.is_none() {
            // Explicit first connection by port. No identity to retry yet.
            self.handle_job_error(Some(Task::Connect), error);
        } else if auth_rejected(error) {
            self.forget_board();
            self.error = Some(msg::RETRY_REJECTED);
        } else {
            self.board.retry.defer();
        }
    }

    pub(super) fn check_board(&mut self) {
        if self.hub.control.take_link_loss() && self.device.is_some() {
            self.clear_device();
            if self.prefs.reconnect.is_none() {
                self.error.get_or_insert(msg::DISCONNECTED);
            }
        }
        if self.task.is_some() || self.pointer_down.is_some() || self.input.pending.is_some() {
            return;
        }
        if let Some(device) = &self.device {
            let seconds = if device["route"] == "none" { 2 } else { 5 };
            if self
                .route_check
                .is_some_and(|at| at.elapsed() >= Duration::from_secs(seconds))
            {
                self.route_check = Some(Instant::now());
                self.action("check_route", json!({}));
            }
            return;
        }
        if self.board.retry.after.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let link = match &self.prefs.reconnect {
            None => return,
            Some(Reconnect::Usb(usb)) => Link::KnownUsb(usb.clone()),
            Some(Reconnect::Wifi) => {
                if self.prefs.address.trim().is_empty()
                    || self.prefs.board_key.is_empty()
                    || self.prefs.board_key.len() > 128
                {
                    self.forget_board();
                    self.error = Some(msg::CHECK_WIFI);
                    return;
                }
                Link::Tcp {
                    address: self.prefs.address.clone(),
                    token: self.prefs.board_key.clone(),
                }
            }
        };
        self.open_board(link, Task::Reconnect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Writer;
    use eframe::App;
    use std::{
        io::{BufRead, Write},
        net::TcpListener,
        path::Path,
    };

    fn desktop(dir: &Path) -> Result<Desktop> {
        let mut app =
            Desktop::with_settings(&Context::default(), dir.into(), Settings::load(dir)?, None);
        app.writer = Some(Writer::start(dir.into(), |_| panic!("save failed"))?);
        Ok(app)
    }

    async fn finish(app: &mut Desktop) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while app.task.is_some() {
            app.poll();
            assert!(Instant::now() < deadline, "board task did not finish");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remember_after_success_restore_on_restart_and_forget_on_disconnect() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("lumaport-reconnect-{}", secret()));
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?.to_string();
        let board = std::thread::spawn(move || -> Result<()> {
            for n in 0..3 {
                let mut peer = crate::integration::board_handshake(listener.accept()?.0)?;
                let mut line = String::new();
                peer.read_line(&mut line)?;
                assert_eq!(line.trim(), "status");
                peer.get_mut().write_all(b"ok route=ble ble=secured\n")?;
                if n == 1 {
                    // Drop an idle link. No input should be required to recover.
                    continue;
                }
                line.clear();
                assert_eq!(peer.read_line(&mut line)?, 0, "unexpected board command");
            }
            Ok(())
        });
        let mut first = desktop(&dir)?;
        first.wifi = true;
        first.board.address = address;
        first.board.key = "test-token".into();
        first.connect();
        assert!(first.prefs.reconnect.is_none());
        finish(&mut first).await;
        assert!(matches!(first.prefs.reconnect, Some(Reconnect::Wifi)));
        first.pause(true);
        first.on_exit(None);
        drop(first);

        let mut second = desktop(&dir)?;
        assert!(second.hub.control.paused());
        second.check_board();
        finish(&mut second).await;
        assert!(second.device.is_some() && second.board.restored);
        assert!(second.hub.control.paused());
        second.pause(false);
        second.hub.video.publish(180, 320, vec![127; 180 * 320 * 3]);
        second.manual_size_override = true;
        second.maybe_auto_adapt();
        assert!(
            second.task.is_none(),
            "restoring a board must not move the pointer"
        );
        let epoch = second.hub.control.input_epoch();
        second.route_check = Some(Instant::now() - Duration::from_secs(6));
        second.check_board();
        finish(&mut second).await;
        second.check_board();
        finish(&mut second).await;
        assert!(second.device.is_some() && second.board.restored);
        assert_ne!(second.hub.control.input_epoch(), epoch);
        assert!(!second.hub.control.mcp_estimates_allowed());
        second.disconnect();
        finish(&mut second).await;
        second.check_board();
        assert!(second.task.is_none() && second.device.is_none());
        second.on_exit(None);
        drop(second);
        board.join().unwrap()?;

        let mut third = desktop(&dir)?;
        assert!(!third.hub.control.paused());
        assert!(third.prefs.reconnect.is_none());
        assert!(!third.prefs.board_key.is_empty());
        third.check_board();
        assert!(third.task.is_none(), "credentials alone must not reconnect");
        drop(third);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejected_key_disables_retries_without_exposing_the_reply() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("lumaport-auth-{}", secret()));
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let mut app = desktop(&dir)?;
        app.prefs.reconnect = Some(Reconnect::Wifi);
        app.prefs.address = listener.local_addr()?.to_string();
        app.prefs.board_key = "private-token".into();
        app.save();
        let worker = std::thread::spawn(move || -> Result<()> {
            listener
                .accept()?
                .0
                .write_all(b"err locked private-reply\n")?;
            Ok(())
        });
        app.check_board();
        finish(&mut app).await;
        worker.join().unwrap()?;
        assert!(app.prefs.reconnect.is_none());
        app.check_board();
        assert!(app.task.is_none());
        assert!(!app
            .error
            .as_ref()
            .unwrap()
            .text(app.prefs.language)
            .contains("private"));
        drop(app);
        assert!(Settings::load(&dir)?.reconnect.is_none());
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn transient_failure_backs_off_without_touching_the_saved_target() {
        let mut retry = Retry::default();
        for delay in [1, 2, 4, 8, 15, 15] {
            retry.defer();
            assert_eq!(retry.delay, delay);
            assert!(retry.after.unwrap() > Instant::now());
        }
        for reason in [
            "TCP authentication timed out",
            "TCP device busy",
            "network unavailable",
        ] {
            let error = iphone_mcp_link::LinkError::NotConnected(reason.into());
            assert!(!auth_rejected(&error.into()));
        }
    }
}
