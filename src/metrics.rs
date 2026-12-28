//! Short rolling windows in RAM. Never record arguments, replies or identifiers.
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Clone, Copy)]
pub struct Sample {
    pub name: &'static str,
    pub duration: Duration,
    pub ok: bool,
    pub local: bool,
}

const LIMIT: usize = 64;
type Window = VecDeque<Option<Duration>>;

#[derive(Default)]
struct Samples {
    // Retain the chronological list for the activity panel. Timings use a
    // separate window per fixed operation so polling cannot evict clicks.
    recent: VecDeque<Sample>,
    windows: BTreeMap<(bool, &'static str), Window>,
}

#[derive(Default, Clone)]
pub struct History(Arc<Mutex<Samples>>);

impl History {
    pub fn record(&self, local: bool, name: &'static str, duration: Duration, ok: bool) {
        let mut history = self.0.lock().unwrap();
        if history.recent.len() == LIMIT {
            history.recent.pop_back();
        }
        history.recent.push_front(Sample {
            local,
            name,
            duration,
            ok,
        });
        let window = history.windows.entry((local, name)).or_default();
        if window.len() == LIMIT {
            window.pop_front();
        }
        window.push_back(ok.then_some(duration));
    }

    pub fn latest(&self) -> Option<Sample> {
        self.0.lock().unwrap().recent.front().copied()
    }

    pub fn clear(&self) {
        *self.0.lock().unwrap() = Samples::default();
    }

    pub fn snapshot(&self) -> Vec<Sample> {
        self.0.lock().unwrap().recent.iter().copied().collect()
    }

    pub fn stats(&self, local: bool, name: &'static str) -> Value {
        let window = self.0.lock().unwrap().windows.get(&(local, name)).cloned();
        summarize(&window.unwrap_or_default())
    }

    pub fn report(&self, local: bool) -> Value {
        let windows = self.0.lock().unwrap().windows.clone();
        windows
            .into_iter()
            .filter(|((origin, _), _)| *origin == local)
            .map(|((_, name), window)| (name.to_owned(), summarize(&window)))
            .collect()
    }
}

fn summarize(window: &Window) -> Value {
    let mut stats = distribution(window.iter().flatten().copied());
    stats["failed"] = json!(window.iter().filter(|item| item.is_none()).count());
    stats
}

/// Public diagnostics are restricted to four aggregate timings. They contain
/// no command text, targets, identifiers or chronological activity.
pub fn input_latency_ms(activity: &History, board: &History) -> Value {
    json!({
        "desktop_pointer": activity.stats(true, "pointer"),
        "mcp_tap": activity.stats(false, "tap"),
        "board_move": board.stats(true, "move"),
        "board_click": board.stats(true, "click"),
    })
}

// Nearest-rank percentiles of successful samples only. Empty groups have
// no latency, as opposed to reporting an impossibly fast zero-ms success.
pub fn distribution(durations: impl Iterator<Item = Duration>) -> Value {
    let mut us: Vec<_> = durations.map(|d| d.as_micros()).collect();
    us.sort_unstable();
    let percent =
        |p: usize| (!us.is_empty()).then(|| us[(p * us.len()).div_ceil(100) - 1] as f64 / 1000.);
    json!({"samples":us.len(), "p50_ms":percent(50), "p95_ms":percent(95)})
}

#[test]
fn separate_operations_and_count_failures_outside_percentiles() {
    let h = History::default();
    for n in 1..=20 {
        h.record(true, "move", Duration::from_millis(n), true);
    }
    h.record(true, "move", Duration::from_secs(3), false);
    h.record(false, "move", Duration::from_secs(2), false);
    assert_eq!(
        h.report(true)["move"],
        json!({"samples":20, "failed":1, "p50_ms":10., "p95_ms":19.})
    );
    assert!(h.report(false)["move"]["p95_ms"].is_null());
    for _ in 0..75 {
        h.record(false, "tap", Duration::ZERO, true);
    }
    assert_eq!(h.snapshot().len(), 64);
    assert_eq!(h.report(true)["move"]["samples"], 20);
    assert_eq!(h.report(false)["tap"]["samples"], 64);
    assert_eq!(h.latest().unwrap().name, "tap");
    h.clear();
    assert!(h.snapshot().is_empty());
    assert_eq!(h.report(true), json!({}));
    assert_eq!(h.report(false), json!({}));
}
