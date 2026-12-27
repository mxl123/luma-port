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

#[derive(Default, Clone)]
pub struct History(Arc<Mutex<VecDeque<Sample>>>);

impl History {
    pub fn record(&self, local: bool, name: &'static str, duration: Duration, ok: bool) {
        let mut history = self.0.lock().unwrap();
        if history.len() == 64 {
            history.pop_back();
        }
        history.push_front(Sample {
            local,
            name,
            duration,
            ok,
        });
    }

    pub fn latest(&self) -> Option<Sample> {
        self.0.lock().unwrap().front().copied()
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    pub fn snapshot(&self) -> Vec<Sample> {
        self.0.lock().unwrap().iter().copied().collect()
    }

    pub fn report(&self, local: bool) -> Value {
        let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for sample in self.snapshot().into_iter().filter(|s| s.local == local) {
            groups.entry(sample.name).or_default().push(sample);
        }
        let mut result = json!({});
        for (name, group) in groups {
            let mut stats = distribution(group.iter().filter(|s| s.ok).map(|s| s.duration));
            stats["failed"] = json!(group.iter().filter(|s| !s.ok).count());
            result[name] = stats;
        }
        result
    }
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
    assert_eq!(h.report(true), json!({}));
}
