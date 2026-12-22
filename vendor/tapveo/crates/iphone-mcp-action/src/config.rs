// Modified by LumaPort: mark directly injected RGB frames as live.
//! User configuration (`~/.config/iphone-mcp/config.toml`, hand-edited) and calibration
//! (`~/.config/iphone-mcp/motion.toml`, written by `calibrate`).

use std::io::BufRead;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use iphone_mcp_motion::{LoopTuning, MotionConfig, ProbePolicy};
use iphone_mcp_vision::CursorDetector;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub link: LinkConfig,
    pub vision: VisionConfig,
    pub typing: TypingConfig,
    pub tap: TapConfig,
    pub humanize: iphone_mcp_motion::humanize::HumanConfig,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkConfig {
    /// Explicit transport overrides legacy inference from `tcp`.
    pub transport: Option<TransportKind>,
    /// Serial port; default: auto-discover USB 2886:0056 (or `$IPHONE_MCP_PORT`).
    pub port: Option<String>,
    /// Wi-Fi TCP `host:port`; defaults to iphone-mcp.local:7777.
    pub tcp: Option<String>,
    pub token: Option<String>,
    /// First line is used, with surrounding whitespace removed.
    pub token_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportKind {
    Serial,
    Tcp,
}

impl std::fmt::Debug for LinkConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkConfig")
            .field("transport", &self.transport)
            .field("port", &self.port)
            .field("tcp", &self.tcp)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("token_file", &self.token_file)
            .finish()
    }
}

impl LinkConfig {
    pub fn effective_transport(&self) -> TransportKind {
        self.transport.unwrap_or(if self.tcp.is_some() { TransportKind::Tcp } else { TransportKind::Serial })
    }

    pub fn tcp_address(&self) -> &str {
        self.tcp.as_deref().unwrap_or(DEFAULT_TCP_ADDR)
    }

    /// Resolve credentials without mutating the process environment.
    pub fn resolve_token_with_env(&self, mut env: impl FnMut(&str) -> Option<String>) -> Result<Option<String>> {
        if let Some(token) = &self.token {
            return Ok(Some(token.clone()));
        }
        if let Some(token) = env("IPHONE_MCP_TOKEN") {
            return Ok(Some(token));
        }
        match &self.token_file {
            None => Ok(None),
            Some(path) => {
                // Never attach file contents (or a parser error containing them) to errors.
                let file = std::fs::File::open(path)
                    .map_err(|_| anyhow::anyhow!("could not read TCP token file"))?;
                let mut first_line = String::new();
                std::io::BufReader::new(file).read_line(&mut first_line)
                    .map_err(|_| anyhow::anyhow!("could not read TCP token file"))?;
                Ok(Some(first_line.trim().to_string()))
            }
        }
    }
}

pub const DEFAULT_TCP_ADDR: &str = "iphone-mcp.local:7777";

/// Construct a lazy client. No serial port or TCP connection is opened here.
pub fn client_from_config(link: &LinkConfig) -> Result<iphone_mcp_link::Client> {
    client_from_config_with_env(link, |key| std::env::var(key).ok())
}

pub fn client_from_config_with_env(
    link: &LinkConfig,
    env: impl FnMut(&str) -> Option<String>,
) -> Result<iphone_mcp_link::Client> {
    match link.effective_transport() {
        TransportKind::Serial => Ok(iphone_mcp_link::Client::serial(link.port.clone())),
        TransportKind::Tcp => Ok(iphone_mcp_link::Client::tcp_with_token(
            link.tcp_address().to_string(),
            link.resolve_token_with_env(env)?,
        )),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    #[default]
    None,
    /// In-process desktop frame reader, injected directly into Actions.
    InMemory,
    /// One image file re-read per grab (live: UxPlay `multifilesink` overwriting it).
    File,
    /// Directory of PNG/JPEG (newest file).
    Dir,
    /// Directory replayed in name order (offline tests).
    Replay,
    /// Concatenated JPEG stream from a FIFO path.
    Mjpeg,
    /// Shell command printing a concatenated JPEG stream on stdout.
    Command,
    /// TCP stream of concatenated JPEGs (UxPlay `-vs` tee → `tcpserversink`, see scripts/uxplay-live.sh).
    Tcp,
}

impl SourceKind {
    /// Frames come from a live stream (as opposed to files/replays used in tests).
    pub fn is_live(self) -> bool {
        matches!(self, Self::File | Self::Mjpeg | Self::Command | Self::Tcp | Self::InMemory)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VisionConfig {
    pub source: SourceKind,
    pub path: Option<PathBuf>,
    pub command: Option<String>,
    /// `host:port` for source = tcp.
    pub addr: String,
    /// Frames older than this are treated as "mirroring stopped".
    pub max_age_s: f64,
    /// After a move, wait this long for the mirrored picture to catch up before locating.
    pub settle_ms: u64,
    /// How long the pointer must hold still before the closed loop trusts a position.
    pub stability: StabilityConfig,
    pub detector: CursorDetector,
}

/// The stability window of live observations (`[vision.stability]`). The defaults are the values
/// the closed loop was validated with; shortening them trades safety margin for latency, so each
/// value is clamped to a range that keeps the "pointer has stopped" evidence meaningful.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StabilityConfig {
    /// Agreeing fresh detections must span at least this long (ms).
    pub window_ms: u64,
    /// ... and there must be at least this many of them.
    pub min_samples: usize,
    /// All samples in the window must lie within this distance of each other (pt).
    pub agree_pt: f64,
    /// A detected newest frame with no newer frame for this long also counts (iOS stops sending
    /// unchanged pictures) (ms).
    pub idle_ms: u64,
    /// Give up locating after this long (ms).
    pub timeout_ms: u64,
    /// A *blind* locate (no position hint) that has seen fresh frames but no pointer in any of
    /// them for this long gives up early (ms), so the caller can wake a hidden pointer instead
    /// of waiting out `timeout_ms`. Set it to `timeout_ms` or more to disable.
    pub absent_ms: u64,
    /// Frame poll interval (ms).
    pub poll_ms: u64,
}

impl Default for StabilityConfig {
    fn default() -> Self {
        Self { window_ms: 120, min_samples: 3, agree_pt: 2.0, idle_ms: 250, timeout_ms: 2500, absent_ms: 600, poll_ms: 15 }
    }
}

impl StabilityConfig {
    /// Clamp to safe ranges (never fewer than two samples, never a vanishing window).
    pub fn sanitized(self) -> Self {
        Self {
            window_ms: self.window_ms.clamp(40, 1000),
            min_samples: self.min_samples.clamp(2, 10),
            agree_pt: if self.agree_pt.is_finite() { self.agree_pt.clamp(0.5, 6.0) } else { 2.0 },
            idle_ms: self.idle_ms.clamp(100, 2000),
            timeout_ms: self.timeout_ms.clamp(500, 10_000),
            absent_ms: self.absent_ms.clamp(200, 10_000),
            poll_ms: self.poll_ms.clamp(5, 100),
        }
    }
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self { source: SourceKind::None, path: None, command: None, addr: DEFAULT_LIVE_ADDR.into(), max_age_s: 3.0, settle_ms: 200, stability: StabilityConfig::default(), detector: CursorDetector::default() }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TypingConfig {
    /// Key combos sent before every `type`, e.g. `["ctrl+space"]` to cycle the input source.
    /// Empty by default: blind toggles can just as well switch *away* from English.
    pub before_type: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TapConfig {
    /// Button hold time for a tap (AssistiveTouch: click = finger tap).
    pub hold_ms: u64,
    /// Use vision to correct the pointer before clicking, when a frame source is configured.
    pub closed_loop: bool,
    /// Pause between arriving at the target and pressing (lets the pointer settle).
    pub pre_click_ms: u64,
    /// When the pre-click excursion runs: `always` (default) or `on_doubt` (skip it for a
    /// confident detection on a demonstrably live stream).
    pub probe: ProbePolicy,
    /// `on_doubt`: minimum detector score (0–1) to skip the excursion.
    pub probe_min_confidence: f64,
    /// `on_doubt`: the newest frame must be at most this old (ms).
    pub probe_max_frame_age_ms: f64,
    /// Reuse the last observed pointer position for consecutive taps within this many ms
    /// (0 = off). Unset: 0 for one-shot CLI commands, [`SERVER_REUSE_POINTER_MS`] in the long-lived
    /// MCP server. An explicit value (including 0) is used everywhere. Set 0 when other programs also
    /// move the pointer (e.g. a second CLI process).
    pub reuse_pointer_ms: Option<u64>,
    /// When the pointer cannot be seen after a move: `home` (default, legacy: slam to the corner and
    /// re-measure, slow) or `local` (look again near the prediction with relaxed limits, wiggle once,
    /// never `home`).
    pub recovery: iphone_mcp_motion::RecoveryPolicy,
    /// Wall-clock budget of one positioning in ms (0 = unlimited, the default).
    pub move_budget_ms: u64,
    /// Taps and moves whose target lies in the band where the mirrored frame does not show the
    /// pointer (see `edge_top_pt` / `edge_bottom_pt`) go through a visible anchor at the same x and
    /// cover the rest blind with the calibrated gains, instead of failing with `pointer_lost`.
    pub edge_approach: bool,
    /// Targets with y below this (pt) are in the invisible top band. Measured 2026-10-30 on an
    /// iPhone 14 Pro mirror: the ring is found down to y=65 and lost at y<=60.
    pub edge_top_pt: f64,
    /// Targets with y above this (pt) are in the invisible bottom band. Measured: found up to y=920
    /// (error already 2 pt), lost at y>=922.
    pub edge_bottom_pt: f64,
    /// How far inside the visible area the anchor sits from `edge_top_pt` / `edge_bottom_pt`.
    pub edge_anchor_gap_pt: f64,
    /// Half-size of the tappable area assumed for an edge tap (status bar, home-indicator strip).
    /// The estimated blind-nudge error must not exceed it, and the safety gate treats the target as
    /// this big (before the move) / as big as the error bound (before the click).
    pub edge_hit_radius_pt: f64,
}

impl Default for TapConfig {
    fn default() -> Self {
        let t = LoopTuning::default();
        Self {
            hold_ms: 60,
            closed_loop: true,
            pre_click_ms: 30,
            probe: t.probe,
            probe_min_confidence: t.probe_min_confidence,
            probe_max_frame_age_ms: t.probe_max_frame_age_ms,
            reuse_pointer_ms: None,
            recovery: t.recovery,
            move_budget_ms: t.move_budget_ms,
            edge_approach: true,
            edge_top_pt: 68.0,
            edge_bottom_pt: 912.0,
            edge_anchor_gap_pt: 16.0,
            edge_hit_radius_pt: 10.0,
        }
    }
}

/// Default `reuse_pointer_ms` of the MCP server when the config does not set one.
pub const SERVER_REUSE_POINTER_MS: u64 = 3000;

impl TapConfig {
    /// Tuning for the MCP server: like [`tuning`](Self::tuning), but an unset `reuse_pointer_ms`
    /// becomes [`SERVER_REUSE_POINTER_MS`].
    pub fn tuning_for_server(&self) -> LoopTuning {
        let mut t = self.tuning();
        if self.reuse_pointer_ms.is_none() {
            t.reuse_pointer_ms = SERVER_REUSE_POINTER_MS;
        }
        t
    }

    pub fn tuning(&self) -> LoopTuning {
        LoopTuning {
            probe: self.probe,
            probe_min_confidence: self.probe_min_confidence.clamp(0.0, 1.0),
            probe_max_frame_age_ms: self.probe_max_frame_age_ms.max(0.0),
            reuse_pointer_ms: self.reuse_pointer_ms.unwrap_or(0).min(60_000),
            recovery: self.recovery,
            move_budget_ms: self.move_budget_ms.min(120_000),
        }
    }
}

/// Where `scripts/uxplay-live.sh` serves the JPEG stream.
pub const DEFAULT_LIVE_ADDR: &str = "127.0.0.1:7123";

/// Config directory: `$IPHONE_MCP_CONFIG_DIR`, else `$XDG_CONFIG_HOME/iphone-mcp` or
/// `~/.config/iphone-mcp`.
pub fn config_dir() -> PathBuf {
    if let Some(d) = iphone_mcp_link::env_var("IPHONE_MCP_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("iphone-mcp")
}

pub fn load_config(dir: &Path) -> Result<Config> {
    let p = dir.join("config.toml");
    if !p.exists() {
        return Ok(Config::default());
    }
    let s = std::fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
    parse_config(&s).with_context(|| format!("parse {}", p.display()))
}

/// Report a one-based location without retaining TOML diagnostics or credential source text.
pub fn parse_config(source: &str) -> Result<Config> {
    toml::from_str(source).map_err(|error: toml::de::Error| {
        let offset = error.span().map_or(0, |span| span.start);
        let (mut line, mut column) = (1, 1);
        for (_, ch) in source.char_indices().take_while(|(byte, _)| *byte < offset) {
            if ch == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
        anyhow::anyhow!("invalid host configuration TOML at line {line}, column {column}")
    })
}

pub fn load_motion(dir: &Path) -> Result<MotionConfig> {
    let p = dir.join("motion.toml");
    if !p.exists() {
        return Ok(MotionConfig::default());
    }
    MotionConfig::load(&p)
}

pub fn save_motion(dir: &Path, m: &MotionConfig) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let p = dir.join("motion.toml");
    let body = format!(
        "# iphone-mcp motion calibration (written by `iphone-mcp calibrate`; safe to edit)\n{}",
        m.to_toml()?
    );
    std::fs::write(&p, body)?;
    Ok(p)
}

/// Commented template for `iphone-mcp config init`.
pub const CONFIG_TEMPLATE: &str = r#"# iphone-mcp host configuration

[link]
transport = "serial"          # "tcp" for Wi-Fi; explicit choice overrides legacy tcp field
# tcp = "iphone-mcp.local:7777"
# token_file = "/path/to/token" # first line; config token > IPHONE_MCP_TOKEN > token_file
# token = ""                  # optional inline credential; keep this file private
# port = "/dev/ttyACM0"        # default: auto-discover USB 2886:0056 (or $IPHONE_MCP_PORT)

[vision]
source = "none"                # none | tcp | file | dir | replay | mjpeg | command
# addr = "127.0.0.1:7123"     # source = "tcp": JPEG stream served by scripts/uxplay-live.sh (live, recommended)
# path = "/run/user/1000/iphone-mcp/frame.jpg"   # for file / dir / replay / mjpeg
# command = "gst-launch-1.0 -q v4l2src device=/dev/video10 ! videoconvert ! jpegenc ! fdsink fd=1"
max_age_s = 3.0
settle_ms = 200

[vision.detector]
diameter_pt = 17.0             # AssistiveTouch pointer size (measured ≈17 pt)
min_score = 0.45
search_radius_pt = 120.0
diff_threshold = 10.0
min_isotropy = -0.5            # disc shape check (0-1) near the expected position
min_isotropy_global = 0.35     # ... for a blind whole-frame search
# Colour-ring mode: iOS Settings > Accessibility > Pointer Control > Color (border) + bigger pointer.
# A saturated ring is far easier to find than the grey disc. The grey-disc matcher stays as fallback.
# [vision.detector.ring]
# hue_deg = [335.0, 20.0]      # wraps through 0 when from > to (red)
# min_sat = 0.55
# min_val = 0.3
# outer_diameter_pt = 42.0     # measured with the larger pointer
# size_tol = 0.35
# min_circularity = 0.8

[typing]
before_type = []               # e.g. ["ctrl+space"]; see docs/host.md "输入法"

[tap]
hold_ms = 60
closed_loop = true
pre_click_ms = 30
# Efficiency knobs (defaults = the validated, conservative behaviour; see docs/performance.md):
# probe = "always"              # "on_doubt": skip the pre-click excursion for a confident, live observation
# probe_min_confidence = 0.85
# probe_max_frame_age_ms = 600
# What to do when the pointer is not visible after a move: "home" (legacy, slow) or "local"
# (relaxed re-detect near the prediction, one wiggle, never home). Default "home" until validated.
# recovery = "home"
# Wall-clock budget of one positioning in ms; 0 = unlimited.
# move_budget_ms = 0
# Pointer invisible near the screen's top/bottom edge: go through a visible anchor, then nudge blind.
# edge_approach = true
# edge_top_pt = 68.0            # targets above this y are blind (measured: visible from y=65, lost at 60)
# edge_bottom_pt = 912.0        # targets below this y are blind (measured: visible to 920, lost at 922)
# edge_anchor_gap_pt = 16.0
# edge_hit_radius_pt = 10.0     # the blind-nudge error bound must not exceed this
# reuse_pointer_ms = 0          # unset: 0 for CLI commands, 3000 in `iphone-mcp mcp`; explicit values win everywhere

# [vision.stability]            # when to trust a located pointer (values are clamped to safe ranges)
# window_ms = 120
# min_samples = 3
# agree_pt = 2.0
# idle_ms = 250
# timeout_ms = 2500
# absent_ms = 600               # blind locate: fresh frames but no pointer for this long -> wake it now
# poll_ms = 15

# Human-like input, off by default. Seeded for reproducibility; see docs/performance.md.
# [humanize]
# enabled = false
# seed = 12345
"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn template_parses() {
        let c: Config = toml::from_str(CONFIG_TEMPLATE).unwrap();
        assert_eq!(c.vision.source, SourceKind::None);
        assert_eq!(c.tap.hold_ms, 60);
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn transport_selection_and_defaults() {
        let default = LinkConfig::default();
        assert_eq!(default.effective_transport(), TransportKind::Serial);
        let legacy = parse_config("[link]\ntcp = '192.0.2.1:7777'").unwrap();
        assert_eq!(legacy.link.effective_transport(), TransportKind::Tcp);
        let explicit = parse_config("[link]\ntransport = 'serial'\ntcp = '192.0.2.1:7777'").unwrap();
        assert_eq!(explicit.link.effective_transport(), TransportKind::Serial);
        let tcp = parse_config("[link]\ntransport = 'tcp'").unwrap();
        assert_eq!(tcp.link.tcp_address(), "iphone-mcp.local:7777");
        assert!(!client_from_config_with_env(&tcp.link, |_| None).unwrap().is_connected());
        // Invalid paths must never be opened for serial transport.
        let serial = LinkConfig { token_file: Some("/missing/token".into()), ..default };
        assert!(!client_from_config_with_env(&serial, |_| panic!("serial looked up token")).unwrap().is_connected());
    }

    #[test]
    fn token_precedence_and_file_first_line() {
        let path = std::env::temp_dir().join(format!("iphone-mcp-token-test-{}", std::process::id()));
        std::fs::write(&path, b"  file-secret  \n\xffignored-secret\n").unwrap();
        let mut link = LinkConfig { token: Some("inline-secret".into()), token_file: Some(path.clone()), ..LinkConfig::default() };
        assert_eq!(link.resolve_token_with_env(|_| panic!("unexpected env read")).unwrap().as_deref(), Some("inline-secret"));
        link.token = None;
        assert_eq!(link.resolve_token_with_env(|key| { assert_eq!(key, "IPHONE_MCP_TOKEN"); Some("env-secret".into()) }).unwrap().as_deref(), Some("env-secret"));
        assert_eq!(link.resolve_token_with_env(|_| None).unwrap().as_deref(), Some("file-secret"));
        std::fs::remove_file(path).unwrap();
        let error = link.resolve_token_with_env(|_| None).unwrap_err();
        assert_eq!(error.to_string(), "could not read TCP token file");
    }

    #[test]
    fn secrets_are_redacted_from_debug_and_parse_errors() {
        let cfg = parse_config("[link]\ntoken = 'unique-secret'").unwrap();
        assert!(!format!("{cfg:?}").contains("unique-secret"));
        for (source, location) in [
            ("[link]\ntoken = ['unique-secret']", "line 2, column 9"),
            ("[link]\ntoken = 'unique-secret' oops", "line 2, column 25"),
            ("[link]\r\ntoken = '私密' oops", "line 2, column 14"),
        ] {
            let err = parse_config(source).unwrap_err();
            assert_eq!(err.to_string(), format!("invalid host configuration TOML at {location}"));
            for rendered in [format!("{err:#}"), format!("{err:?}")] {
                for sensitive in ["unique-secret", "私密", "token", "oops", "[link]"] {
                    assert!(!rendered.contains(sensitive));
                }
            }
        }
    }
}

/// Where runtime state (emergency-hold flag, audit log) lives. `$IPHONE_MCP_STATE_DIR`; otherwise
/// `~/.cache/iphone-mcp` when `config_dir` is the user's real config dir; otherwise (tests, custom
/// dirs) `<config_dir>/state` so nothing outside the given directory is touched.
pub fn state_dir_for(config_dir: &std::path::Path) -> PathBuf {
    if let Some(d) = iphone_mcp_link::env_var("IPHONE_MCP_STATE_DIR") {
        return PathBuf::from(d);
    }
    if config_dir == self::config_dir() {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
            .unwrap_or_else(|| PathBuf::from("."));
        return base.join("iphone-mcp");
    }
    config_dir.join("state")
}
