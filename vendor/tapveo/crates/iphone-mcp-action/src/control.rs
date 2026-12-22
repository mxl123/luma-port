//! Single-writer, bounded keyboard control. The caller must give this worker exclusive
//! ownership of the device command channel for the whole run. A blocking transport
//! cannot be interrupted. Cancellation is asynchronous: a state already selected for
//! sending, or in flight, may still reach the device after `stop` returns. The worker
//! sends stop when it regains control; device TTL is the fallback, not a hard real-time
//! guarantee.
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const RENEW: Duration = Duration::from_millis(100);
const FRAME_LIMIT: Duration = Duration::from_millis(300);
const RUN_LIMIT: Duration = Duration::from_secs(10);

/// Returns the text after `ok`, as `iphone_mcp_link::Client::command` does. Every error is
/// treated as an unknown I/O outcome: no command, including stop, is retried.
pub trait ControlTransport: Send + 'static {
    fn command(&mut self, line: &str) -> Result<String, String>;
}
impl<F> ControlTransport for F where F: FnMut(&str) -> Result<String, String> + Send + 'static {
    fn command(&mut self, line: &str) -> Result<String, String> { self(line) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyState { pub modifiers: u8, keys: Vec<u8> }
impl KeyState {
    pub fn new(modifiers: u8, keys: Vec<u8>) -> Result<Self, &'static str> {
        if keys.len() > 6 || keys.contains(&0) || keys.iter().enumerate().any(|(i, k)| keys[..i].contains(k)) {
            return Err("keys must contain at most six distinct nonzero usages");
        }
        Ok(Self { modifiers, keys })
    }
    fn wire_keys(&self) -> String {
        if self.keys.is_empty() { "-".into() } else { self.keys.iter().map(u8::to_string).collect::<Vec<_>>().join(",") }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum EndReason { Cancelled, StaleFrame, RunLimit, Transport(String), Protocol(String), SequenceExhausted }
struct Shared { state: KeyState, frame: Instant, cancelled: bool, revision: u64 }
struct Signal { shared: Mutex<Shared>, wake: Condvar }
/// Cloneable control plane; stop does not acquire the device/action lock.
#[derive(Clone)]
pub struct ControlHandle { signal: Arc<Signal> }
impl ControlHandle {
    pub fn set_state(&self, state: KeyState) {
        let mut s = self.signal.shared.lock().unwrap();
        if s.state != state { s.state = state; s.revision = s.revision.wrapping_add(1); self.signal.wake.notify_one(); }
    }
    /// Call only for a newly received frame, never for rereading a cached frame.
    pub fn new_frame(&self, received: Instant) {
        let mut s = self.signal.shared.lock().unwrap();
        if received > s.frame && received <= Instant::now() { s.frame = received; self.signal.wake.notify_one(); }
    }
    /// Request asynchronous cancellation without waiting for device I/O. A state
    /// already selected or in flight can still be delivered after this returns.
    pub fn stop(&self) {
        let mut s = self.signal.shared.lock().unwrap();
        s.cancelled = true;
        self.signal.wake.notify_one();
    }
}

/// Start with the receive time of an actual new frame. `ttl_ms` is 100..=500.
/// Join the returned thread to obtain the terminal reason. Do not reuse the transport
/// until it exits; a timed-out command may have reached the device.
pub fn start<T: ControlTransport>(transport: T, ttl_ms: u16, frame: Instant, initial: KeyState) -> Result<(ControlHandle, JoinHandle<EndReason>), &'static str> {
    if !(100..=500).contains(&ttl_ms) { return Err("TTL must be 100..=500 ms"); }
    if frame > Instant::now() { return Err("frame timestamp is in the future"); }
    let signal = Arc::new(Signal { shared: Mutex::new(Shared { state: initial, frame, cancelled: false, revision: 0 }), wake: Condvar::new() });
    let handle = ControlHandle { signal: signal.clone() };
    let thread = thread::spawn(move || run(transport, ttl_ms, signal));
    Ok((handle, thread))
}

fn begin_generation(reply: &str) -> Option<u32> {
    let v = reply.strip_prefix("generation=")?;
    if v.is_empty() || !v.bytes().all(|c| c.is_ascii_digit()) { return None; }
    v.parse::<u32>().ok().filter(|g| *g != 0)
}
fn reason(s: &Shared, now: Instant, started: Instant) -> Option<EndReason> {
    if s.cancelled { Some(EndReason::Cancelled) }
    else if now.duration_since(started) >= RUN_LIMIT { Some(EndReason::RunLimit) }
    else if now.saturating_duration_since(s.frame) >= FRAME_LIMIT { Some(EndReason::StaleFrame) }
    else { None }
}
fn run<T: ControlTransport>(mut transport: T, ttl_ms: u16, signal: Arc<Signal>) -> EndReason {
    let started = Instant::now();
    let renew_interval = RENEW.min(Duration::from_millis(u64::from(ttl_ms)) / 3);
    if let Some(end) = reason(&signal.shared.lock().unwrap(), started, started) { return end; }
    let reply = match transport.command(&format!("control_begin {ttl_ms}")) { Ok(r) => r, Err(e) => return EndReason::Transport(e) };
    let generation = match begin_generation(&reply) { Some(g) => g, None => return EndReason::Protocol("invalid begin response; lease may exist until TTL".into()) };
    let mut seq = 0u32;
    let mut next = Instant::now();
    let mut sent_revision = None;
    loop {
        let mut s = signal.shared.lock().unwrap();
        let now = Instant::now();
        if let Some(end) = reason(&s, now, started) {
            drop(s);
            return match transport.command(&format!("control_stop {generation}")) { Ok(_) => end, Err(e) => EndReason::Transport(e) };
        }
        if now >= next || sent_revision != Some(s.revision) {
            let Some(new_seq) = seq.checked_add(1) else {
                drop(s);
                return match transport.command(&format!("control_stop {generation}")) { Ok(_) => EndReason::SequenceExhausted, Err(e) => EndReason::Transport(e) };
            };
            seq = new_seq;
            let line = format!("control_state {generation} {seq} {} {}", s.state.modifiers, s.state.wire_keys());
            sent_revision = Some(s.revision);
            drop(s);
            let sent_at = Instant::now();
            if let Err(e) = transport.command(&line) { return EndReason::Transport(e); }
            next = sent_at + renew_interval;
        } else {
            let until = next.min(started + RUN_LIMIT).min(s.frame + FRAME_LIMIT);
            let wait = until.saturating_duration_since(now);
            s = signal.wake.wait_timeout(s, wait).unwrap().0;
            drop(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    #[test]
    fn validates_keys_and_generation() {
        assert!(KeyState::new(0, vec![0]).is_err());
        assert!(KeyState::new(0, vec![1, 1]).is_err());
        assert!(KeyState::new(0, vec![1, 2, 3, 4, 5, 6, 7]).is_err());
        assert_eq!(KeyState::new(255, vec![1, 255]).unwrap().wire_keys(), "1,255");
        assert_eq!(begin_generation("generation=4294967295"), Some(u32::MAX));
        for bad in ["generation=0", "generation=-1", "generation=4294967296", "generation=1 extra", "1"] { assert_eq!(begin_generation(bad), None); }
    }
    #[test]
    fn stale_frame_stops_and_renewals_increase_sequence() {
        let (tx, rx) = mpsc::channel();
        let t = move |line: &str| { tx.send(line.to_string()).unwrap(); Ok(if line.starts_with("control_begin") { "generation=5".into() } else { String::new() }) };
        let (_, join) = start(t, 300, Instant::now(), KeyState::new(2, vec![4]).unwrap()).unwrap();
        assert_eq!(join.join().unwrap(), EndReason::StaleFrame);
        let lines: Vec<_> = rx.iter().collect();
        assert_eq!(lines.first().unwrap(), "control_begin 300");
        assert_eq!(lines.last().unwrap(), "control_stop 5");
        assert!(lines.contains(&"control_state 5 1 2 4".into()));
        assert!(lines.contains(&"control_state 5 2 2 4".into()));
    }
    #[test]
    fn short_ttl_renews_before_expiry() {
        let (tx, rx) = mpsc::channel();
        let t = move |line: &str| {
            tx.send((line.to_string(), Instant::now())).unwrap();
            Ok(if line.starts_with("control_begin") { "generation=7".into() } else { String::new() })
        };
        let (handle, join) = start(t, 100, Instant::now(), KeyState::new(0, vec![4]).unwrap()).unwrap();
        let begin = rx.recv().unwrap();
        let first = rx.recv().unwrap();
        let second = rx.recv_timeout(Duration::from_millis(90)).unwrap();
        assert_eq!(begin.0, "control_begin 100");
        assert_eq!(first.0, "control_state 7 1 0 4");
        assert_eq!(second.0, "control_state 7 2 0 4");
        assert!(second.1.duration_since(first.1) < Duration::from_millis(100));
        handle.stop();
        assert_eq!(join.join().unwrap(), EndReason::Cancelled);
    }
    #[test]
    fn unknown_state_outcome_is_never_replayed_or_followed_by_stop() {
        let (tx, rx) = mpsc::channel();
        let t = move |line: &str| { tx.send(line.to_string()).unwrap(); if line.starts_with("control_begin") { Ok("generation=2".into()) } else { Err("timeout".into()) } };
        let (_, join) = start(t, 300, Instant::now(), KeyState::new(0, vec![]).unwrap()).unwrap();
        assert_eq!(join.join().unwrap(), EndReason::Transport("timeout".into()));
        assert_eq!(rx.iter().collect::<Vec<_>>(), vec!["control_begin 300", "control_state 2 1 0 -"]);
    }
    #[test]
    fn cancellation_can_precede_completion_of_in_flight_state() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        let t = move |line: &str| {
            if line.starts_with("control_begin") { return Ok("generation=9".into()); }
            if line.starts_with("control_state") {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                finished_tx.send(line.to_string()).unwrap();
            }
            Ok(String::new())
        };
        let (handle, join) = start(t, 300, Instant::now(), KeyState::new(0, vec![4]).unwrap()).unwrap();
        entered_rx.recv().unwrap();
        handle.stop();
        assert!(finished_rx.try_recv().is_err());
        release_tx.send(()).unwrap();
        assert_eq!(finished_rx.recv().unwrap(), "control_state 9 1 0 4");
        assert_eq!(join.join().unwrap(), EndReason::Cancelled);
    }
    #[test]
    fn cancellation_does_not_wait_for_blocked_io() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let t = move |line: &str| { if line.starts_with("control_begin") { entered_tx.send(()).unwrap(); release_rx.recv().unwrap(); Ok("generation=9".into()) } else { Ok(String::new()) } };
        let (h, join) = start(t, 300, Instant::now(), KeyState::new(0, vec![]).unwrap()).unwrap();
        entered_rx.recv().unwrap();
        h.stop();
        release_tx.send(()).unwrap();
        assert_eq!(join.join().unwrap(), EndReason::Cancelled);
    }
}
