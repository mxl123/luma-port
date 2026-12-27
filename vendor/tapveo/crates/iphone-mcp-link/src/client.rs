// Modified by LumaPort: before-write emergency stop hook and typing redaction.
//! Request/response client for the line protocol.
//!
//! Every command gets exactly one reply line starting with `ok` or `err`; lines starting with
//! `#` are asynchronous events and may arrive at any time (they are queued, never mistaken for a
//! reply). The client is synchronous and holds the transport exclusively — only one program can
//! own the serial port at a time.
//!
//! Reconnect policy: if the link is down (or broke during the last command) the next command
//! reopens it first. A command whose bytes may already have reached the board is **never**
//! re-sent automatically: replaying `type`/`click` could act twice on the phone.

use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime};

use crate::status::Status;
use crate::transport::LineTransport;

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("link not connected: {0}")]
    NotConnected(String),
    #[error("i/o error on {endpoint}: {source}")]
    Io { endpoint: String, source: std::io::Error },
    #[error("timeout after {0:?} waiting for reply to `{1}` (link resynchronises before the next command)")]
    Timeout(Duration, String),
    /// The firmware answered `err <code> [detail]`.
    #[error("device error: {code}{}", if .detail.is_empty() { String::new() } else { format!(" {}", .detail) })]
    Device { code: String, detail: String },
    #[error("bad command: {0}")]
    BadCommand(String),
}

impl LinkError {
    /// Firmware error code (`ble_not_connected`, `usb_host_is_pc`, …) if this is a device error.
    pub fn device_code(&self) -> Option<&str> {
        match self {
            LinkError::Device { code, .. } => Some(code),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Event {
    pub at: SystemTime,
    /// Full line without the leading `# `, e.g. `ble params interval_ms=15.00 …`.
    pub text: String,
}

type Opener = Box<dyn FnMut() -> std::io::Result<Box<dyn LineTransport>> + Send>;

type CommandTiming = Box<dyn Fn(&'static str, Duration, bool) + Send>;

pub struct Client {
    timing: Option<CommandTiming>,
    opener: Opener,
    before_send: Option<Box<dyn Fn(&str) -> Result<(), LinkError> + Send>>,
    transport: Option<Box<dyn LineTransport>>,
    events: VecDeque<Event>,
    /// A reply may still be in flight (previous command timed out).
    dirty: bool,
    interrupted: bool,
    pub base_timeout: Duration,
    max_events: usize,
}

fn safe_command(line: &str) -> &str {
    let mut words = line.split_whitespace();
    match (words.next(), words.next()) {
        (Some(cmd), _) if cmd.eq_ignore_ascii_case("auth") || cmd.eq_ignore_ascii_case("type") => "[redacted sensitive command]",
        (Some(cmd), Some("ssid" | "pass" | "token")) if cmd.eq_ignore_ascii_case("wifi") => "[redacted sensitive command]",
        _ => line,
    }
}

const MAX_LINE: usize = 500; // firmware MAX_LINE is 512 incl. newline

impl Client {
    /// `opener` is called to (re)open the transport, e.g. discover + open the serial port.
    pub fn new(opener: impl FnMut() -> std::io::Result<Box<dyn LineTransport>> + Send + 'static) -> Self {
        Self {
            opener: Box::new(opener),
            timing: None,
            before_send: None,
            transport: None,
            events: VecDeque::new(),
            dirty: false,
            interrupted: false,
            base_timeout: Duration::from_secs(3),
            max_events: 256,
        }
    }

    /// Client on the auto-discovered serial port (`$IPHONE_MCP_PORT`, or USB id 2886:0056),
    /// or on `port` if given.
    pub fn serial(port: Option<String>) -> Self {
        Self::new(move || {
            let path = match &port {
                Some(p) => p.clone(),
                None => crate::discover::find_firmware_port().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "no iphone-mcp board found (USB 2886:0056); plug it in or set IPHONE_MCP_PORT",
                    )
                })?,
            };
            Ok(Box::new(crate::transport::SerialTransport::open(&path)?) as Box<dyn LineTransport>)
        })
    }

    /// Client over authenticated Wi-Fi TCP (`host[:port]`, default port 7777).
    pub fn tcp(addr: impl Into<String>) -> Self {
        Self::tcp_with_token(addr, None)
    }

    /// Each connection (including reconnects) performs a fresh challenge-response handshake.
    pub fn tcp_with_token(addr: impl Into<String>, token: Option<String>) -> Self {
        let addr = addr.into();
        Self::new(move || {
            Ok(Box::new(crate::transport::TcpTransport::connect_with_token(&addr, token.as_deref())?) as Box<dyn LineTransport>)
        })
    }

    /// LumaPort can cancel a multi-command gesture at each write boundary.
    pub fn set_before_send(&mut self, check: impl Fn(&str) -> Result<(), LinkError> + Send + 'static) {
        self.before_send = Some(Box::new(check));
    }

    /// Check for a pause during a long drag without touching the transport.
    pub fn check_motion(&self) -> Result<(), LinkError> {
        if let Some(check) = &self.before_send { check("move")?; }
        Ok(())
    }

    /// Report host send-to-reply time. Never pass untrusted command strings,
    /// typed text, credentials, coordinates or firmware replies to diagnostics.
    pub fn set_command_timing(&mut self, report: impl Fn(&'static str, Duration, bool) + Send + 'static) {
        self.timing = Some(Box::new(report));
    }

    pub fn is_connected(&self) -> bool {
        self.transport.is_some()
    }

    pub fn endpoint(&self) -> String {
        self.transport.as_ref().map(|t| t.describe()).unwrap_or_else(|| "disconnected".into())
    }

    /// Open the link if needed.
    pub fn connect(&mut self) -> Result<(), LinkError> {
        if self.transport.is_none() {
            let t = (self.opener)().map_err(|e| LinkError::NotConnected(e.to_string()))?;
            log::info!("link up: {}", t.describe());
            self.transport = Some(t);
            self.interrupted = false;
            self.dirty = true; // drain the `# hello` / `# status` greeting
        }
        Ok(())
    }

    pub fn disconnect(&mut self) {
        self.transport = None;
    }

    /// Drain and return queued events (oldest first).
    pub fn take_events(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }

    fn push_event(&mut self, text: &str) {
        log::debug!("event: {text}");
        if self.events.len() >= self.max_events {
            self.events.pop_front();
        }
        self.events.push_back(Event { at: SystemTime::now(), text: text.to_string() });
    }

    /// Read lines for up to `wait`, queueing events and logging stray replies.
    pub fn pump(&mut self, wait: Duration) -> Result<(), LinkError> {
        self.connect()?;
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let t = self.transport.as_mut().expect("connected");
            match t.recv_line(left) {
                Ok(Some(line)) => {
                    if let Some(ev) = line.strip_prefix('#') {
                        self.push_event(ev.trim_start());
                    } else if !line.trim().is_empty() {
                        log::warn!("discarding stale reply: {line}");
                    }
                }
                Ok(None) => return Ok(()),
                Err(e) => return Err(self.io_fail(e)),
            }
            if left.is_zero() {
                return Ok(());
            }
        }
    }

    fn io_fail(&mut self, e: std::io::Error) -> LinkError {
        let endpoint = self.endpoint();
        self.transport = None;
        LinkError::Io { endpoint, source: e }
    }

    /// Default reply timeout for a command line.
    pub fn timeout_for(&self, line: &str) -> Duration {
        let mut it = line.split_whitespace();
        let cmd = it.next().unwrap_or("");
        let num = |s: Option<&str>| s.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0).unsigned_abs();
        let extra_ms: u64 = match cmd {
            // worst case ~3 reports per char at up to 200 ms each
            "type" => line.len() as u64 * 650,
            // ≥1 report per count at the slowest pace (step 1, 100 ms) is unrealistic; assume ≤ 30 ms/count
            "move" => (num(it.next()) + num(it.next())) * 30,
            "scroll" => (num(it.next()) + num(it.next())) * 220,
            "home" => 5_000,
            "click" => 2_000 + num(it.nth(1)).min(60_000),
            _ => 0,
        };
        self.base_timeout + Duration::from_millis(extra_ms.min(600_000))
    }

    // A late reply after an interrupted read has no request ID. Send
    // emergency button-up immediately, use the distinct pong as an ordering
    // barrier, then confirm the idempotent release normally. Never replay HID
    // movements, presses, clicks or keystrokes.
    fn settle_interrupted(&mut self, next: &str) -> Result<(), LinkError> {
        let t = self.transport.as_mut().expect("connected");
        if matches!(next.split_whitespace().next(), Some("release" | "releaseall")) {
            if let Err(e) = t.send_line(next) { return Err(self.io_fail(e)); }
        }
        if let Err(e) = t.send_line("ping") { return Err(self.io_fail(e)); }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(self.io_fail(std::io::Error::new(std::io::ErrorKind::TimedOut,
                    "控制板未确认同步，请检查连接")));
            }
            match t.recv_line(left) {
                Ok(Some(reply)) if reply == "ok pong" => {
                    self.interrupted = false;
                    return Ok(());
                }
                Ok(_) => {}
                Err(e) => return Err(self.io_fail(e)),
            }
        }
    }

    /// Send one command and wait for its `ok`/`err` reply. Returns the text after `ok`.
    pub fn command(&mut self, line: &str) -> Result<String, LinkError> {
        let to = self.timeout_for(line);
        self.command_timeout(line, to)
    }

    pub fn command_timeout(&mut self, line: &str, timeout: Duration) -> Result<String, LinkError> {
        if line.contains('\n') || line.contains('\r') {
            return Err(LinkError::BadCommand("raw newline in command (use \\n escapes)".into()));
        }
        if line.len() > MAX_LINE {
            return Err(LinkError::BadCommand(format!("line too long ({} > {MAX_LINE} bytes)", line.len())));
        }
        self.connect()?;
        if self.interrupted {
            self.settle_interrupted(line)?;
        }
        if self.dirty {
            self.pump(Duration::from_millis(150))?;
            self.dirty = false;
        }
        if let Some(check) = &self.before_send { check(line)?; }
        log::debug!("> {}", safe_command(line));
        let start = Instant::now();
        let result = self.write_and_wait(line, timeout);
        if let Some(report) = &self.timing {
            let category = match line.split_ascii_whitespace().next() {
                Some("status") => "status",
                Some("home") => "home",
                Some("move") => "move",
                Some("click") => "click",
                Some("press") => "press",
                Some("release" | "releaseall") => "release",
                Some("scroll") => "scroll",
                Some("key" | "type") => "keyboard",
                _ => "other",
            };
            report(category, start.elapsed(), result.is_ok());
        }
        result
    }

    fn write_and_wait(&mut self, line: &str, timeout: Duration) -> Result<String, LinkError> {
        let t = self.transport.as_mut().expect("connected");
        if let Err(e) = t.send_line(line) {
            return Err(self.io_fail(e));
        }
        let interruptible = self.before_send.is_some() && matches!(line.split_whitespace().next(),
            Some("move" | "press" | "home" | "pace" | "scroll" | "type"));
        let deadline = Instant::now() + timeout;
        let mut waiting = false;
        loop {
            if waiting && interruptible {
                if let Err(e) = self.check_motion() {
                    self.interrupted = true;
                    return Err(e);
                }
            }
            waiting = true;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // TCP replies have no request IDs. A late reply cannot be safely
                // drained using a fixed quiet window; isolate the next command
                // in a fresh authenticated session without replaying this one.
                let reconnect = self.transport.as_ref().is_some_and(|t| t.reconnect_on_timeout());
                if reconnect { self.transport = None; }
                self.interrupted = !reconnect && self.before_send.is_some();
                self.dirty = !reconnect && !self.interrupted;
                return Err(LinkError::Timeout(timeout, safe_command(line).to_string()));
            }
            let t = self.transport.as_mut().expect("connected");
            let read = if interruptible { left.min(Duration::from_millis(40)) } else { left };
            match t.recv_line(read) {
                Ok(Some(reply)) => {
                    log::debug!("< {reply}");
                    if let Some(ev) = reply.strip_prefix('#') {
                        self.push_event(ev.trim_start());
                        continue;
                    }
                    if reply == "ok" || reply.starts_with("ok ") {
                        return Ok(reply.get(3..).unwrap_or("").to_string());
                    }
                    if reply == "err" || reply.starts_with("err ") {
                        let rest = reply.get(4..).unwrap_or("").trim();
                        let (code, detail) = rest.split_once(' ').unwrap_or((rest, ""));
                        return Err(LinkError::Device { code: code.to_string(), detail: detail.to_string() });
                    }
                    if !reply.trim().is_empty() {
                        log::warn!("ignoring unexpected line: {reply}");
                    }
                }
                Ok(None) => {}
                Err(e) => return Err(self.io_fail(e)),
            }
        }
    }

    pub fn status(&mut self) -> Result<Status, LinkError> {
        Ok(Status::parse(&self.command("status")?))
    }

    pub fn version(&mut self) -> Result<String, LinkError> {
        self.command("ver")
    }

    /// Poll `status` until BLE is secured (or timeout). Mirrors hidctl's `wait-ble`.
    pub fn wait_ble(&mut self, timeout: Duration) -> Result<Status, LinkError> {
        let deadline = Instant::now() + timeout;
        loop {
            let s = self.status()?;
            if s.ble_secured() || Instant::now() >= deadline {
                return Ok(s);
            }
            self.pump(Duration::from_millis(500))?;
        }
    }
}

/// Escape text for the firmware `type` command (`\n`, `\t`, `\\`).
pub fn escape_type_text(text: &str) -> String {
    let mut s = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\t' => s.push_str("\\t"),
            c => s.push(c),
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockTransport;

    fn client_with(handler: impl FnMut(&str) -> Vec<String> + Send + Clone + 'static) -> Client {
        Client::new(move || Ok(Box::new(MockTransport::new(handler.clone())) as Box<dyn LineTransport>))
    }

    #[test]
    fn pause_while_waiting_releases_before_draining_a_late_reply() {
        use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
        let paused = Arc::new(AtomicBool::new(false));
        let flag = paused.clone();
        let commands = Arc::new(Mutex::new(Vec::new()));
        let writes = commands.clone();
        let mut c = client_with(move |line| {
            writes.lock().unwrap().push(line.to_owned());
            match line {
                "move 0 300" => {
                    flag.store(true, Ordering::Release);
                    vec![]
                }
                "release left" => vec!["ok".into()],
                // The command lost its reply, followed by a stale event.
                "ping" => vec!["ok stale".into(), "# ble params".into(), "ok pong".into()],
                "status" => vec!["ok route=ble".into()],
                _ => panic!("unexpected command"),
            }
        });
        c.set_before_send(move |line| {
            if paused.load(Ordering::Acquire) && line.starts_with("move") {
                return Err(LinkError::BadCommand("pause".into()));
            }
            Ok(())
        });
        let err = c.command_timeout("move 0 300", Duration::from_millis(450)).unwrap_err();
        assert!(matches!(err, LinkError::BadCommand(_)), "{err}");
        c.command("release left").unwrap();
        assert_eq!(c.command("status").unwrap(), "route=ble");
        let lines = commands.lock().unwrap();
        assert_eq!(&lines[..2], ["move 0 300","release left"]);
        assert_eq!(lines.iter().filter(|v| v.starts_with("move")).count(),1);
        assert_eq!(lines.iter().filter(|v| v.as_str()=="ping").count(),1);
    }

    #[test]
    fn sensitive_timeouts_are_redacted() {
        for command in [
            "wifi ssid secret", "wifi pass secret", "wifi token secret", "auth secret",
            "WIFI ssid secret", "WiFi pass secret", "WIFI token secret", "AUTH secret",
        ] {
            let mut client = client_with(|_| vec![]);
            let error = client.command_timeout(command, Duration::from_millis(1)).unwrap_err();
            assert!(!error.to_string().contains("secret"));
            assert!(!format!("{error:?}").contains("secret"));
            assert_eq!(safe_command(command), "[redacted sensitive command]");
        }
    }

    #[test]
    fn ok_err_and_events() {
        let mut c = client_with(|l: &str| match l {
            "ping" => vec!["# ble params interval_ms=15.00".into(), "ok pong".into()],
            "move 1 2" => vec!["err ble_not_connected".into()],
            _ => vec!["err unknown_command x".into()],
        });
        assert_eq!(c.command("ping").unwrap(), "pong");
        let ev = c.take_events();
        assert_eq!(ev.len(), 1);
        assert!(ev[0].text.starts_with("ble params"));
        let e = c.command("move 1 2").unwrap_err();
        assert_eq!(e.device_code(), Some("ble_not_connected"));
        let e = c.command("zzz").unwrap_err();
        match e {
            LinkError::Device { code, detail } => {
                assert_eq!(code, "unknown_command");
                assert_eq!(detail, "x");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn timeout_then_resync() {
        // First reply comes late (on the next read); client must not confuse it with the next reply.
        let mut n = 0;
        let mut c = client_with(move |l: &str| {
            n += 1;
            match (n, l) {
                (1, "slow") => vec![],
                (_, "ping") => vec!["ok pong".into()],
                _ => vec![],
            }
        });
        let e = c.command_timeout("slow", Duration::from_millis(30)).unwrap_err();
        assert!(matches!(e, LinkError::Timeout(..)));
        assert_eq!(c.command("ping").unwrap(), "pong");
    }

    #[test]
    fn reconnects_after_io_error_without_resend() {
        use std::sync::{Arc, Mutex};
        let opens = Arc::new(Mutex::new(0));
        let sent = Arc::new(Mutex::new(Vec::<String>::new()));
        let (o2, s2) = (opens.clone(), sent.clone());
        let mut c = Client::new(move || {
            *o2.lock().unwrap() += 1;
            let first = *o2.lock().unwrap() == 1;
            let s3 = s2.clone();
            let mut t = MockTransport::new(move |l: &str| {
                s3.lock().unwrap().push(l.to_string());
                vec!["ok".into()]
            });
            if first {
                t.fail_after_sends = Some(1); // the link dies right after the first write
            }
            Ok(Box::new(t) as Box<dyn LineTransport>)
        });
        assert!(c.command("click").is_err());
        assert!(!c.is_connected());
        assert_eq!(c.command("status").unwrap(), "");
        assert_eq!(*opens.lock().unwrap(), 2);
        assert_eq!(*sent.lock().unwrap(), vec!["click".to_string(), "status".to_string()]);
    }

    #[test]
    fn rejects_bad_lines_and_escapes() {
        let mut c = client_with(|_| vec!["ok".into()]);
        assert!(matches!(c.command("type a\nb"), Err(LinkError::BadCommand(_))));
        assert!(matches!(c.command(&"x".repeat(600)), Err(LinkError::BadCommand(_))));
        assert_eq!(escape_type_text("a\\b\nc\td"), "a\\\\b\\nc\\td");
    }

    #[test]
    fn timeouts_scale_with_work() {
        let c = client_with(|_| vec![]);
        assert!(c.timeout_for("type hello world") > c.timeout_for("status"));
        assert!(c.timeout_for("move 1000 0") > c.timeout_for("move 10 0"));
    }
}
