//! P0: call tracing. One JSON object per line (`*.jsonl`), one file per process.
//!
//! Purpose: answer "where does the wall-clock time go?" from real sessions. Every MCP tool call /
//! CLI action is a `tool` event with its duration; the **gaps between** consecutive tool events
//! are time spent outside this process (the agent's own thinking/LLM round trips), which
//! [`summarize`] reports separately from the time the host was busy.
//!
//! Tracing never fails an action: I/O errors are logged once and the sink is dropped.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// How many trace files to keep in the directory (oldest are removed when a new one opens).
pub const KEEP_FILES: usize = 40;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    /// Wall-clock start, ms since the Unix epoch.
    pub t_start_ms: u64,
    pub dur_ms: f64,
    /// `tool` (an MCP tool / CLI action), `gate` (safety decision), `stream`, `skill`, …
    pub kind: String,
    pub name: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub err: Option<String>,
    #[serde(default)]
    pub detail: Value,
}

struct Sink {
    file: File,
    path: PathBuf,
}

/// Cheap to clone; a disabled trace is a no-op.
#[derive(Clone, Default)]
pub struct Trace {
    sink: Option<Arc<Mutex<Option<Sink>>>>,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Trace {
    pub fn disabled() -> Self {
        Self { sink: None }
    }

    /// `IPHONE_MCP_TRACE_DIR`, else `$XDG_CACHE_HOME/iphone-mcp/trace`, else `~/.cache/iphone-mcp/trace`.
    pub fn default_dir() -> Option<PathBuf> {
        if let Some(d) = std::env::var_os("IPHONE_MCP_TRACE_DIR") {
            return Some(PathBuf::from(d));
        }
        if let Some(d) = std::env::var_os("XDG_CACHE_HOME") {
            return Some(PathBuf::from(d).join("iphone-mcp/trace"));
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/iphone-mcp/trace"))
    }

    /// `IPHONE_MCP_TRACE=0` turns it off; `on` forces it on when `default_on` is false.
    pub fn from_env(default_on: bool) -> Self {
        let on = match std::env::var("IPHONE_MCP_TRACE").ok().as_deref() {
            Some("0") | Some("off") | Some("false") => false,
            Some(_) => true,
            None => default_on,
        };
        if !on {
            return Self::disabled();
        }
        match Self::default_dir() {
            Some(d) => Self::open(&d).unwrap_or_else(|e| {
                log::warn!("trace disabled: {e:#}");
                Self::disabled()
            }),
            None => Self::disabled(),
        }
    }

    /// Open a new `trace-<ms>-<pid>.jsonl` in `dir` (created if missing).
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        prune(dir, KEEP_FILES.saturating_sub(1));
        let path = dir.join(format!("trace-{}-{}.jsonl", now_ms(), std::process::id()));
        let file = File::create(&path).with_context(|| format!("create {}", path.display()))?;
        Ok(Self { sink: Some(Arc::new(Mutex::new(Some(Sink { file, path })))) })
    }

    pub fn enabled(&self) -> bool {
        self.sink.is_some()
    }

    pub fn path(&self) -> Option<PathBuf> {
        let s = self.sink.as_ref()?.lock().ok()?;
        s.as_ref().map(|s| s.path.clone())
    }

    pub fn record(&self, ev: &Event) {
        let Some(sink) = &self.sink else { return };
        let Ok(mut g) = sink.lock() else { return };
        let Some(s) = g.as_mut() else { return };
        let line = match serde_json::to_string(ev) {
            Ok(l) => l,
            Err(_) => return,
        };
        if let Err(e) = writeln!(s.file, "{line}") {
            log::warn!("trace write failed ({e}); tracing stops");
            *g = None;
        }
    }

    /// Start timing something; call [`Span::finish`] (or one of its shortcuts) when done.
    pub fn span(&self, kind: &str, name: &str) -> Span {
        Span { trace: self.clone(), kind: kind.into(), name: name.into(), t0: Instant::now(), t_start_ms: now_ms() }
    }

    /// Instantaneous event (duration 0).
    pub fn note(&self, kind: &str, name: &str, ok: bool, detail: Value) {
        self.record(&Event { t_start_ms: now_ms(), dur_ms: 0.0, kind: kind.into(), name: name.into(), ok, err: None, detail });
    }
}

pub struct Span {
    trace: Trace,
    kind: String,
    name: String,
    t0: Instant,
    t_start_ms: u64,
}

impl Span {
    pub fn elapsed_ms(&self) -> f64 {
        self.t0.elapsed().as_secs_f64() * 1000.0
    }

    pub fn finish(self, ok: bool, err: Option<String>, detail: Value) {
        let ev = Event { t_start_ms: self.t_start_ms, dur_ms: self.elapsed_ms(), kind: self.kind, name: self.name, ok, err, detail };
        self.trace.record(&ev);
    }

    pub fn finish_result<T>(self, r: &Result<T>, detail: Value) {
        match r {
            Ok(_) => self.finish(true, None, detail),
            Err(e) => self.finish(false, Some(format!("{e:#}")), detail),
        }
    }
}

fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("trace-") && n.ends_with(".jsonl")))
        .collect();
    files.sort(); // names embed the start time in ms, same width until year 2286
    while files.len() > keep {
        let _ = fs::remove_file(files.remove(0));
    }
}

pub fn read_events(path: &Path) -> Result<Vec<Event>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    Ok(text.lines().filter(|l| !l.trim().is_empty()).filter_map(|l| serde_json::from_str(l).ok()).collect())
}

/// Newest trace file in `dir`.
pub fn latest_file(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    files.sort();
    files.pop()
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct Stat {
    pub n: usize,
    pub failed: usize,
    pub total_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Summary {
    pub tool_calls: usize,
    /// First tool start to last tool end.
    pub wall_ms: f64,
    /// Sum of tool durations (host busy).
    pub busy_ms: f64,
    /// Sum of gaps between consecutive tool calls (outside this process: agent/LLM/user).
    pub idle_gap_ms: f64,
    pub idle_gap_p50_ms: f64,
    pub idle_gap_p95_ms: f64,
    pub by_tool: BTreeMap<String, Stat>,
    /// Sums of numeric fields found under `detail.timing` (e.g. `wait_frame_ms`, `locate_ms`).
    pub timing_ms: BTreeMap<String, f64>,
    /// The five slowest tool calls: `(name, dur_ms, t_start_ms)`.
    pub slowest: Vec<(String, f64, u64)>,
}

fn pct(v: &mut Vec<f64>, p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
    v[rank.min(v.len()) - 1]
}

pub fn summarize(events: &[Event]) -> Summary {
    let mut tools: Vec<&Event> = events.iter().filter(|e| e.kind == "tool").collect();
    tools.sort_by_key(|e| e.t_start_ms);
    let mut s = Summary { tool_calls: tools.len(), ..Default::default() };
    let mut per: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut gaps = Vec::new();
    let mut prev_end: Option<f64> = None;
    for e in &tools {
        s.busy_ms += e.dur_ms;
        let st = s.by_tool.entry(e.name.clone()).or_default();
        st.n += 1;
        st.total_ms += e.dur_ms;
        st.failed += usize::from(!e.ok);
        per.entry(e.name.clone()).or_default().push(e.dur_ms);
        if let Some(pe) = prev_end {
            let gap = (e.t_start_ms as f64 - pe).max(0.0);
            gaps.push(gap);
            s.idle_gap_ms += gap;
        }
        prev_end = Some(prev_end.unwrap_or(0.0).max(e.t_start_ms as f64 + e.dur_ms));
        if let Some(obj) = e.detail.get("timing").and_then(Value::as_object) {
            for (k, v) in obj {
                if let Some(x) = v.as_f64() {
                    *s.timing_ms.entry(k.clone()).or_default() += x;
                }
            }
        }
    }
    for (name, mut v) in per {
        let st = s.by_tool.get_mut(&name).unwrap();
        st.max_ms = v.iter().cloned().fold(0.0, f64::max);
        st.p50_ms = pct(&mut v, 50.0);
        st.p95_ms = pct(&mut v, 95.0);
    }
    if let (Some(first), Some(last)) = (tools.first(), prev_end) {
        s.wall_ms = last - first.t_start_ms as f64;
    }
    s.idle_gap_p50_ms = pct(&mut gaps.clone(), 50.0);
    s.idle_gap_p95_ms = pct(&mut gaps, 95.0);
    let mut slow: Vec<_> = tools.iter().map(|e| (e.name.clone(), e.dur_ms, e.t_start_ms)).collect();
    slow.sort_by(|a, b| b.1.total_cmp(&a.1));
    slow.truncate(5);
    s.slowest = slow;
    s
}

impl Summary {
    pub fn render(&self) -> String {
        let pctf = |x: f64| if self.wall_ms > 0.0 { 100.0 * x / self.wall_ms } else { 0.0 };
        let mut o = format!(
            "tool calls {}  wall {:.1}s  host busy {:.1}s ({:.0}%)  gaps between calls {:.1}s ({:.0}%, p50 {:.1}s, p95 {:.1}s)\n",
            self.tool_calls, self.wall_ms / 1000.0, self.busy_ms / 1000.0, pctf(self.busy_ms),
            self.idle_gap_ms / 1000.0, pctf(self.idle_gap_ms), self.idle_gap_p50_ms / 1000.0, self.idle_gap_p95_ms / 1000.0
        );
        o += &format!("{:<16}{:>5}{:>5}{:>10}{:>9}{:>9}{:>9}\n", "tool", "n", "fail", "total s", "p50 ms", "p95 ms", "max ms");
        let mut rows: Vec<_> = self.by_tool.iter().collect();
        rows.sort_by(|a, b| b.1.total_ms.total_cmp(&a.1.total_ms));
        for (name, st) in rows {
            o += &format!("{:<16}{:>5}{:>5}{:>10.1}{:>9.0}{:>9.0}{:>9.0}\n", name, st.n, st.failed, st.total_ms / 1000.0, st.p50_ms, st.p95_ms, st.max_ms);
        }
        if !self.timing_ms.is_empty() {
            o += "inside tool calls (detail.timing): ";
            o += &self.timing_ms.iter().map(|(k, v)| format!("{k} {:.1}s", v / 1000.0)).collect::<Vec<_>>().join(", ");
            o += "\n";
        }
        o
    }
}

/// Compact projection of a JSON tool result for the trace (never the screenshot bytes).
pub fn detail_from_result_json(v: &Value) -> Value {
    let mut d = serde_json::Map::new();
    for k in ["mode", "error_pt", "timing", "hold_ms", "target", "state", "changed", "waited_ms"] {
        if let Some(x) = v.get(k) {
            d.insert(k.into(), x.clone());
        }
    }
    json!(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("iphone-mcp-trace-{tag}-{}-{}", std::process::id(), now_ms()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn ev(t: u64, dur: f64, name: &str, ok: bool, detail: Value) -> Event {
        Event { t_start_ms: t, dur_ms: dur, kind: "tool".into(), name: name.into(), ok, err: None, detail }
    }

    #[test]
    fn disabled_trace_is_a_noop() {
        let t = Trace::disabled();
        assert!(!t.enabled());
        t.span("tool", "tap").finish(true, None, json!({}));
        t.note("gate", "x", true, json!({}));
        assert!(t.path().is_none());
    }

    #[test]
    fn events_roundtrip_through_a_file() {
        let dir = tmpdir("rt");
        let t = Trace::open(&dir).unwrap();
        t.span("tool", "tap").finish(true, None, json!({"mode":"closed_loop"}));
        let r: Result<()> = Err(anyhow::anyhow!("boom"));
        t.span("tool", "swipe").finish_result(&r, json!({}));
        let evs = read_events(&t.path().unwrap()).unwrap();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].name, "tap");
        assert!(evs[0].ok && evs[0].dur_ms >= 0.0);
        assert!(!evs[1].ok);
        assert_eq!(evs[1].err.as_deref(), Some("boom"));
        assert_eq!(latest_file(&dir), t.path());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_files_are_pruned() {
        let dir = tmpdir("prune");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            fs::write(dir.join(format!("trace-{:013}-1.jsonl", 1000 + i)), "").unwrap();
        }
        fs::write(dir.join("notes.txt"), "keep").unwrap();
        prune(&dir, 2);
        let mut left: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, vec!["notes.txt", "trace-0000000001003-1.jsonl", "trace-0000000001004-1.jsonl"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn summary_separates_busy_time_from_gaps_between_calls() {
        let evs = vec![
            ev(1_000, 500.0, "screenshot", true, json!({"timing": {"wait_frame_ms": 400.0}})),
            ev(6_500, 2_000.0, "tap", true, json!({"timing": {"wait_frame_ms": 900.0, "locate_ms": 300.0}})),
            ev(12_000, 100.0, "tap", false, json!({})),
            Event { t_start_ms: 1_200, dur_ms: 5.0, kind: "gate".into(), name: "tap".into(), ok: true, err: None, detail: json!({}) },
        ];
        let s = summarize(&evs);
        assert_eq!(s.tool_calls, 3); // the gate event is not a tool call
        assert_eq!(s.wall_ms, 11_100.0);
        assert_eq!(s.busy_ms, 2_600.0);
        // gaps: 6500-1500 = 5000, 12000-8500 = 3500
        assert_eq!(s.idle_gap_ms, 8_500.0);
        assert_eq!(s.by_tool["tap"].n, 2);
        assert_eq!(s.by_tool["tap"].failed, 1);
        assert_eq!(s.by_tool["tap"].max_ms, 2_000.0);
        assert_eq!(s.timing_ms["wait_frame_ms"], 1_300.0);
        assert_eq!(s.slowest[0].0, "tap");
        assert!(s.render().contains("screenshot"));
    }

    #[test]
    fn overlapping_calls_never_give_negative_gaps() {
        let evs = vec![ev(0, 5_000.0, "a", true, json!({})), ev(1_000, 100.0, "b", true, json!({})), ev(6_000, 10.0, "c", true, json!({}))];
        let s = summarize(&evs);
        assert!(s.idle_gap_ms >= 0.0);
        assert_eq!(s.idle_gap_ms, 1_000.0); // only c starts after everything ended (5000 → 6000)
    }

    #[test]
    fn empty_summary_is_zero() {
        let s = summarize(&[]);
        assert_eq!(s.tool_calls, 0);
        assert_eq!(s.wall_ms, 0.0);
        assert!(!s.render().is_empty());
    }

    #[test]
    fn detail_projection_drops_everything_else() {
        let v = json!({"mode":"closed_loop","error_pt":1.5,"huge":"xxxx","timing":{"a":1}});
        let d = detail_from_result_json(&v);
        assert_eq!(d["mode"], "closed_loop");
        assert!(d.get("huge").is_none());
    }
}
