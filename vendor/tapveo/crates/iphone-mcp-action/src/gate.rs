//! The lowest-level safety gate.
//!
//! Every action that can press, type or otherwise act on the phone goes through
//! [`Actions::guard`](crate::Actions) before a single line is sent, and the link chokepoint
//! (`Actions::send`) refuses any press-class protocol line that has no matching one-shot permit.
//! So the MCP tools, the CLI, scripts and the skill executor all share one enforcement point and a
//! caller cannot reach the board with a button command by another route.
//!
//! Layers, strictest first:
//! 1. **hold** (`<state dir>/HOLD`): every press-class action is refused until released.
//! 2. **raw lines**: when an app gate is armed, `raw` only passes diagnostic/pointer lines.
//! 3. **app gate** ([`Gate`], implemented by the skills crate): page-aware zones, fail-closed.
//! 4. **permit**: the gate's `Allow` mints a one-shot permit that `send` consumes; a button line
//!    without a fresh permit is refused even if some code path forgot to ask the gate.
//!
//! Nothing here can be relaxed by a caller: there is no "force" argument and no confirm channel for
//! `deny`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use iphone_mcp_motion::Point;
use iphone_mcp_vision::Frame;
use serde::Serialize;

/// What the caller wants to do, in the vocabulary the gate understands (points are mapped pt).
#[derive(Debug, Clone, PartialEq)]
pub enum GateAction {
    Tap { x: f64, y: f64, hit_radius: f64 },
    LongPress { x: f64, y: f64, hold_ms: u64 },
    Swipe { x1: f64, y1: f64, x2: f64, y2: f64, duration_ms: u64 },
    TypeText { text: String },
    Key { combo: String },
    Scroll { dy: i32, dx: i32 },
    HomeScreen,
    /// A raw protocol line that is not diagnostic.
    Raw { line: String },
}

impl GateAction {
    pub fn kind(&self) -> &'static str {
        match self {
            GateAction::Tap { .. } => "tap",
            GateAction::LongPress { .. } => "long_press",
            GateAction::Swipe { .. } => "swipe",
            GateAction::TypeText { .. } => "type",
            GateAction::Key { .. } => "key",
            GateAction::Scroll { .. } => "scroll",
            GateAction::HomeScreen => "home_screen",
            GateAction::Raw { .. } => "raw",
        }
    }
}

/// When in the life of an action a check happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Before anything moves: cheap early refusal. Never mints a permit.
    Pre,
    /// Immediately before the button line, with the *observed* pointer and a fresh frame (TOCTOU).
    Final,
}

/// What the gate may look at.
#[derive(Clone)]
pub struct GateCtx {
    pub phase: Phase,
    /// Pointer position seen by the closed loop (Final phase of pointer actions).
    pub pointer: Option<Point>,
    /// Uncertainty radius of `pointer` in pt when it is only a *prediction* (a blind nudge: the
    /// pointer was never seen at the target). `None` = the pointer was observed.
    pub pointer_err: Option<f64>,
    /// The newest mirrored frame, only when it is recent enough to decide on (≤ 800 ms for a live
    /// source). `None` makes the page `unknown`, which an armed gate treats as the union of all
    /// forbidden zones.
    pub frame: Option<Frame>,
    /// Logical screen size in mapped pt (430×932 by default).
    pub screen: (f64, f64),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Denial {
    /// Machine-readable reason: `guard_denied`, `safety_hold`, `raw_blocked`, `no_permit`,
    /// `needs_confirm`, `page_unknown`, …
    pub code: String,
    /// Zone or rule id that fired.
    pub zone: String,
    pub page: String,
    pub why: String,
    pub how: String,
}

impl Denial {
    pub fn new(code: &str, zone: &str, page: &str, why: &str) -> Self {
        Self { code: code.into(), zone: zone.into(), page: page.into(), why: why.into(), how: "only a person can change this: edit the skill's safety files or release the hold; no tool argument bypasses the gate".into() }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow { page: Option<String> },
    Deny(Denial),
    /// Needs a human-issued confirmation. No channel exists yet: treated as a refusal.
    NeedConfirm(Denial),
}

/// Error returned (inside `anyhow`) for every refusal; downcast it for the structured fields.
#[derive(Debug, Clone)]
pub struct GuardDenied(pub Denial);

impl std::fmt::Display for GuardDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let d = &self.0;
        write!(f, "guard_denied: [{}] zone={} page={}: {}; not acting", d.code, d.zone, d.page, d.why)
    }
}
impl std::error::Error for GuardDenied {}

/// The app-specific gate (page detection + zones). Implemented by the skills crate.
pub trait Gate: Send {
    /// Unarmed gates are not consulted (legacy behaviour).
    fn armed(&self) -> bool;
    fn app(&self) -> Option<String>;
    fn check(&mut self, action: &GateAction, ctx: &GateCtx) -> Decision;
    /// The page a frame shows, by this gate's own page detection (`None` = unknown or not supported).
    /// Used by the foreground expectation check.
    fn page_of(&mut self, _image: &iphone_mcp_vision::image::RgbImage) -> Option<String> {
        None
    }
}

/// Page-name pattern: exact, `prefix.*`, `*`, or `!negated`.
pub fn page_matches(pattern: &str, page: &str) -> bool {
    if let Some(neg) = pattern.strip_prefix('!') {
        return !page_matches(neg, page);
    }
    if pattern == "*" {
        return true;
    }
    match pattern.strip_suffix(".*") {
        Some(prefix) => page.strip_prefix(prefix).is_some_and(|r| r.starts_with('.')),
        None => pattern == page,
    }
}

// ---- protocol line classification ----------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineClass {
    /// Reads or pointer motion: harmless to the phone's apps.
    Diagnostic,
    /// Lifts a button or key: always allowed (a hold must never leave a button stuck down).
    Release,
    /// Can press, type, scroll or act: needs a gate decision and a permit.
    Press(Verb),
    /// A command this host does not know (firmware admin: wifi, reboot, unpair, token…).
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Press,
    Click,
    Type,
    Key,
    Consumer,
    Scroll,
}

pub fn classify_line(line: &str) -> LineClass {
    let word = line.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    match word.as_str() {
        "ping" | "status" | "version" | "ver" | "help" | "selftest" | "move" | "home" | "pace" => LineClass::Diagnostic,
        "release" => LineClass::Release,
        "press" => LineClass::Press(Verb::Press),
        "click" => LineClass::Press(Verb::Click),
        "type" => LineClass::Press(Verb::Type),
        "key" => LineClass::Press(Verb::Key),
        "consumer" => LineClass::Press(Verb::Consumer),
        "scroll" => LineClass::Press(Verb::Scroll),
        _ => LineClass::Unknown,
    }
}

// ---- permits -------------------------------------------------------------------------------

/// What a granted action may send. Created only by `Actions::guard`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PermitKind {
    Click,
    Press,
    /// `type` and `key` lines for the duration of one `type_text` call.
    Typing,
    Key,
    Consumer,
    Scroll,
    /// Exactly this raw line.
    Raw(String),
}

#[derive(Debug, Clone)]
pub(crate) struct Permit {
    pub kind: PermitKind,
    /// Valid for the whole action (cleared by the action wrapper) instead of one line.
    pub repeat: bool,
    pub at: Instant,
}

const PERMIT_TTL: Duration = Duration::from_secs(5);

impl Permit {
    pub fn new(kind: PermitKind, repeat: bool) -> Self {
        Self { kind, repeat, at: Instant::now() }
    }

    pub fn allows(&self, verb: Verb, line: &str) -> bool {
        if !self.repeat && self.at.elapsed() > PERMIT_TTL {
            return false;
        }
        match (&self.kind, verb) {
            (PermitKind::Click, Verb::Click) | (PermitKind::Press, Verb::Press) => true,
            (PermitKind::Typing, Verb::Type) | (PermitKind::Typing, Verb::Key) => true,
            (PermitKind::Key, Verb::Key) | (PermitKind::Consumer, Verb::Consumer) | (PermitKind::Scroll, Verb::Scroll) => true,
            (PermitKind::Raw(l), _) => l == line,
            _ => false,
        }
    }
}

// ---- hold flag and audit log ---------------------------------------------------------------

pub fn hold_path(state_dir: &Path) -> PathBuf {
    state_dir.join("HOLD")
}

/// Emergency stop: every press-class action is refused until [`release_hold`]. A file, so a second
/// process (`iphone-mcp hold`) can stop a running MCP server.
pub fn engage_hold(state_dir: &Path, reason: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    std::fs::write(hold_path(state_dir), format!("{reason}\n"))
}

pub fn release_hold(state_dir: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(hold_path(state_dir)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn hold_reason(state_dir: &Path) -> Option<String> {
    std::fs::read_to_string(hold_path(state_dir)).ok().map(|s| s.trim().to_string())
}

/// Append-only JSONL audit trail: `<state dir>/audit.jsonl`. Failures to write are logged, never fatal
/// (a full disk must not turn into a bypass *or* a crash mid-action).
pub fn audit(state_dir: &Path, rec: &serde_json::Value) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(state_dir);
    let path = state_dir.join("audit.jsonl");
    match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            let _ = writeln!(f, "{rec}");
        }
        Err(e) => log::warn!("audit log {} not writable: {e}", path.display()),
    }
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
