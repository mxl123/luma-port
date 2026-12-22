// Modified by LumaPort: share frame pixels in tests.
//! Foreground expectation: "is the phone showing what this action assumes?"
//!
//! An action (or a whole batch) can declare an [`Expect`]: either page names (as recognised by the
//! armed skill gate) or a similarity threshold against a reference frame. Before the action runs,
//! the newest *fresh* frame is compared with it. A mismatch refuses the action and engages the
//! emergency hold (only a person can release it): once the phone shows another app, every further
//! blind step is more likely to do damage than the one before.
//!
//! A re-check is **forced** for the first action of a session, after `recheck_after` (default 10 s)
//! without an action, and after a process restart (the state is per process on purpose). At a
//! forced point an action that declares nothing is refused (`foreground_unverified`, no hold:
//! nothing is known to be wrong, but nothing is known to be right either).
//!
//! * a per-action expectation ([`ForegroundState::set_next`]) is always verified;
//! * a session/batch expectation ([`ForegroundState::set_session`]) is verified at forced points;
//! * references retain features only, except when private raw-pair diagnostics are explicitly enabled.

use std::sync::Arc;
use std::time::{Duration, Instant};

use iphone_mcp_vision::image::RgbImage;
use iphone_mcp_vision::Frame;

/// Luma grid used for the similarity (columns × rows).
pub const GRID: (usize, usize) = (24, 52);
/// The status bar (clock, battery, signal) changes by itself: its rows are ignored (60 pt of 932).
pub const TOP_MASK_FRAC: f64 = 0.066;
pub const DEFAULT_MIN_SIM: f64 = 0.80;
/// Besides the shape (NCC) the overall brightness must be alike (dark ↔ light mode, a different app
/// with a similar layout).
pub const MAX_MEAN_DIFF: f64 = 0.30;
pub const DEFAULT_RECHECK: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Similarity {
    /// Normalised cross-correlation of the masked luma grids, −1…1.
    pub ncc: f64,
    /// Absolute difference of the mean luminance, 0…1.
    pub mean_diff: f64,
}

/// A reference picture reduced to its luma grid. Cheap to clone; holds no pixels.
#[derive(Debug, Clone)]
pub struct Reference {
    pub name: String,
    grid: Arc<Vec<f64>>,
    diagnostic: Option<Arc<DiagnosticReference>>,
}

/// Explicit opt-in for raw comparison evidence. Unset by default.
pub const DIAGNOSTIC_DIR_ENV: &str = "IPHONE_MCP_FOREGROUND_DUMP_DIR";
/// Process-wide file budget: enough for 256 references and 256 complete comparison pairs.
pub const MAX_DIAGNOSTIC_FILES: usize = 768;

struct DiagnosticBudget {
    remaining: std::sync::atomic::AtomicUsize,
    warned: std::sync::atomic::AtomicBool,
}

impl DiagnosticBudget {
    const fn new(files: usize) -> Self {
        Self { remaining: std::sync::atomic::AtomicUsize::new(files), warned: std::sync::atomic::AtomicBool::new(false) }
    }

    #[allow(deprecated)] // Keep the Rust 1.94 atomic spelling.
    fn reserve(&self, files: usize) -> bool {
        use std::sync::atomic::Ordering;
        if self.remaining.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(files)).is_ok() {
            return true;
        }
        if !self.warned.swap(true, Ordering::Relaxed) {
            log::warn!("foreground diagnostic file budget exhausted; further raw evidence is skipped");
        }
        false
    }
}

static DIAGNOSTIC_BUDGET: DiagnosticBudget = DiagnosticBudget::new(MAX_DIAGNOSTIC_FILES);

#[derive(Debug)]
struct DiagnosticReference {
    dir: std::path::PathBuf,
    path: std::path::PathBuf,
    dimensions: (u32, u32),
    source: serde_json::Value,
}

fn diagnostic_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{}-{now}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

fn frame_source(frame: Option<&Frame>) -> serde_json::Value {
    frame.map_or(serde_json::Value::Null, |f| serde_json::json!({
        "seq": f.seq,
        "captured_unix_ms": f.captured.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis()),
    }))
}

fn private_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn write_diagnostic_png(path: &std::path::Path, img: &RgbImage) -> anyhow::Result<()> {
    use iphone_mcp_vision::image::ImageEncoder;
    let file = private_file(path)?;
    iphone_mcp_vision::image::codecs::png::PngEncoder::new(file).write_image(
        img.as_raw(), img.width(), img.height(), iphone_mcp_vision::image::ExtendedColorType::Rgb8,
    )?;
    Ok(())
}

impl DiagnosticReference {
    fn save(dir: &std::path::Path, img: &RgbImage, source: serde_json::Value) -> anyhow::Result<Option<Self>> {
        if !DIAGNOSTIC_BUDGET.reserve(1) {
            return Ok(None);
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
        let metadata = std::fs::symlink_metadata(dir)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            anyhow::bail!("foreground diagnostic destination must be a private directory, not a symlink");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o7777 != 0o700 {
                anyhow::bail!("foreground diagnostic directory must already have mode 0700");
            }
        }
        let path = dir.join(format!("reference-{}.png", diagnostic_id()));
        write_diagnostic_png(&path, img)?;
        Ok(Some(Self { dir: dir.to_path_buf(), path, dimensions: img.dimensions(), source }))
    }

    fn compare(&self, name: &str, img: &RgbImage, source: serde_json::Value, similarity: Similarity, min_sim: f64) -> anyhow::Result<()> {
        use std::io::Write;
        if !DIAGNOSTIC_BUDGET.reserve(2) {
            return Ok(());
        }
        let id = diagnostic_id();
        let current = self.dir.join(format!("current-{id}.png"));
        write_diagnostic_png(&current, img)?;
        let metadata = serde_json::json!({
            "reference_name": name, "reference_image": self.path, "current_image": current,
            "reference_dimensions": self.dimensions, "current_dimensions": img.dimensions(),
            "reference_frame": self.source, "current_frame": source,
            "compared_unix_ms": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis(),
            "ncc": similarity.ncc, "mean_diff": similarity.mean_diff,
            "min_sim": min_sim, "max_mean_diff": MAX_MEAN_DIFF,
            "accepted": similarity.ncc >= min_sim && similarity.mean_diff <= MAX_MEAN_DIFF,
        });
        let mut file = private_file(&self.dir.join(format!("comparison-{id}.json")))?;
        file.write_all(serde_json::to_string_pretty(&metadata)?.as_bytes())?;
        Ok(())
    }
}

fn masked_grid(img: &RgbImage) -> Vec<f64> {
    let (gx, gy) = GRID;
    let (w, h) = (img.width().max(1), img.height().max(1));
    let first_row = (TOP_MASK_FRAC * gy as f64).ceil() as usize;
    let mut out = Vec::with_capacity(gx * (gy - first_row));
    for j in first_row..gy {
        let (y0, y1) = ((j * h as usize / gy) as u32, (((j + 1) * h as usize / gy) as u32).max((j * h as usize / gy) as u32 + 1).min(h));
        for i in 0..gx {
            let (x0, x1) = ((i * w as usize / gx) as u32, (((i + 1) * w as usize / gx) as u32).max((i * w as usize / gx) as u32 + 1).min(w));
            let (mut s, mut n) = (0.0f64, 0u32);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    let p = img.get_pixel(x, y).0;
                    s += 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
                    n += 1;
                    x += 2;
                }
                y += 2;
            }
            out.push(if n == 0 { 0.0 } else { s / f64::from(n) / 255.0 });
        }
    }
    out
}

fn ncc(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len()) as f64;
    if n < 1.0 {
        return 0.0;
    }
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        num += (x - ma) * (y - mb);
        da += (x - ma).powi(2);
        db += (y - mb).powi(2);
    }
    if da < 1e-9 || db < 1e-9 {
        // A flat picture has no shape: flat vs flat counts as alike, flat vs structure does not.
        return if da < 1e-9 && db < 1e-9 { 1.0 } else { 0.0 };
    }
    num / (da.sqrt() * db.sqrt())
}

impl Reference {
    pub fn from_image(name: &str, img: &RgbImage) -> Self {
        Self::from_image_source(name, img, None)
    }

    pub(crate) fn from_frame(name: &str, frame: &Frame) -> Self {
        Self::from_image_source(name, &frame.image, Some(frame))
    }

    fn from_image_source(name: &str, img: &RgbImage, frame: Option<&Frame>) -> Self {
        let dir = std::env::var_os(DIAGNOSTIC_DIR_ENV).filter(|s| !s.is_empty()).map(std::path::PathBuf::from);
        Self::from_image_diagnostic(name, img, frame, dir.as_deref())
    }

    fn from_image_diagnostic(name: &str, img: &RgbImage, frame: Option<&Frame>, dir: Option<&std::path::Path>) -> Self {
        let diagnostic = dir.and_then(|dir| {
            match DiagnosticReference::save(dir, img, frame_source(frame)) {
                Ok(d) => d.map(Arc::new),
                Err(e) => { log::warn!("foreground diagnostic reference unavailable: {e:#}"); None }
            }
        });
        Self { name: name.to_string(), grid: Arc::new(masked_grid(img)), diagnostic }
    }

    pub fn compare(&self, img: &RgbImage) -> Similarity {
        self.compare_source(img, None, DEFAULT_MIN_SIM)
    }

    fn compare_source(&self, img: &RgbImage, frame: Option<&Frame>, min_sim: f64) -> Similarity {
        let g = masked_grid(img);
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        let similarity = Similarity { ncc: ncc(&self.grid, &g), mean_diff: (mean(&self.grid) - mean(&g)).abs() };
        if let Some(diagnostic) = &self.diagnostic {
            if let Err(e) = diagnostic.compare(&self.name, img, frame_source(frame), similarity, min_sim) {
                log::warn!("foreground diagnostic comparison unavailable: {e:#}");
            }
        }
        similarity
    }
}

/// What an action expects to be in the foreground.
#[derive(Debug, Clone)]
pub enum Expect {
    /// One of these page names/patterns (`demo.detail`, `demo.*`, `*`, `!x`) as named by the armed
    /// gate. No gate, or a page the gate does not recognise, is a mismatch.
    Page(Vec<String>),
    /// Similarity with a reference frame of at least `min_sim` (and alike brightness).
    Reference { reference: Reference, min_sim: f64 },
}

impl Expect {
    pub fn reference(reference: Reference, min_sim: f64) -> Self {
        Expect::Reference { reference, min_sim: if min_sim.is_finite() { min_sim.clamp(0.3, 0.999) } else { DEFAULT_MIN_SIM } }
    }

    pub fn describe(&self) -> String {
        match self {
            Expect::Page(p) => format!("page {}", p.join("|")),
            Expect::Reference { reference, min_sim } => format!("reference `{}` (sim ≥ {min_sim:.2})", reference.name),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verified {
    Page(String),
    Reference { name: String, ncc: f64 },
}

impl Verified {
    /// A name usable as "the page that is showing" by rules that need a known page.
    pub fn page_name(&self) -> String {
        match self {
            Verified::Page(p) => p.clone(),
            Verified::Reference { name, .. } => format!("ref:{name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mismatch {
    pub expected: String,
    pub found: String,
}

/// Pure comparison: `page` is what the gate calls the frame (if it can).
pub fn evaluate(expect: &Expect, frame: &Frame, page: Option<&str>) -> Result<Verified, Mismatch> {
    match expect {
        Expect::Page(pats) => match page {
            Some(p) if pats.iter().any(|pat| crate::gate::page_matches(pat, p)) => Ok(Verified::Page(p.to_string())),
            other => Err(Mismatch { expected: expect.describe(), found: format!("page {}", other.unwrap_or("unknown")) }),
        },
        Expect::Reference { reference, min_sim } => {
            let s = reference.compare_source(&frame.image, Some(frame), *min_sim);
            if s.ncc >= *min_sim && s.mean_diff <= MAX_MEAN_DIFF {
                Ok(Verified::Reference { name: reference.name.clone(), ncc: s.ncc })
            } else {
                Err(Mismatch { expected: expect.describe(), found: format!("sim {:.2}, brightness diff {:.2}", s.ncc, s.mean_diff) })
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ForegroundConfig {
    /// Require a declared expectation at forced points. Off by default (library/CLI); the MCP server
    /// and an armed skill switch it on. A declared expectation is verified either way.
    pub enabled: bool,
    pub recheck_after: Duration,
}

impl Default for ForegroundConfig {
    fn default() -> Self {
        Self { enabled: false, recheck_after: DEFAULT_RECHECK }
    }
}

/// What to do before an action.
#[derive(Debug, Clone)]
pub enum Need {
    Skip,
    Check(Expect),
    /// A check is due but nothing was declared.
    Unverified,
}

#[derive(Debug, Default)]
pub struct ForegroundState {
    pub cfg: ForegroundConfig,
    /// Named feature references (raw evidence is written only with explicit diagnostics).
    pub refs: std::collections::HashMap<String, Reference>,
    session: Option<Expect>,
    next: Option<Expect>,
    last_action: Option<Instant>,
    last_verified: Option<(Instant, Verified)>,
}

impl ForegroundState {
    pub fn set_session(&mut self, e: Option<Expect>) {
        self.session = e;
    }
    pub fn session(&self) -> Option<&Expect> {
        self.session.as_ref()
    }
    /// Expectation for the next action only.
    pub fn set_next(&mut self, e: Option<Expect>) {
        self.next = e;
    }
    pub fn next_declared(&self) -> bool {
        self.next.is_some()
    }

    /// First action of the session, or `recheck_after` since the last one.
    pub fn forced(&self, now: Instant) -> bool {
        self.last_action.map_or(true, |t| now.saturating_duration_since(t) > self.cfg.recheck_after)
    }

    pub fn plan(&mut self, now: Instant) -> Need {
        let forced = self.forced(now);
        if let Some(e) = self.next.take() {
            return Need::Check(e);
        }
        match (&self.session, forced) {
            (Some(e), true) => Need::Check(e.clone()),
            (None, true) if self.cfg.enabled => Need::Unverified,
            _ => Need::Skip,
        }
    }

    /// The action may go ahead (a passed check, or nothing was due).
    pub fn proceed(&mut self, now: Instant, verified: Option<Verified>) {
        self.last_action = Some(now);
        if let Some(v) = verified {
            self.last_verified = Some((now, v));
        }
    }

    /// After a refusal: the next action must be verified again, whatever the clock says.
    pub fn invalidate(&mut self) {
        self.last_action = None;
        self.last_verified = None;
    }

    /// The page the last passed check established, while it is still recent.
    /// What the newest successful check saw (page name or reference + similarity).
    pub fn last_verified(&self) -> Option<&Verified> {
        self.last_verified.as_ref().map(|(_, v)| v)
    }

    /// Make the next `plan` a forced point (a batch boundary).
    pub fn force_next_check(&mut self) {
        self.last_action = None;
    }

    pub fn known_page(&self, now: Instant) -> Option<String> {
        let (t, v) = self.last_verified.as_ref()?;
        (now.saturating_duration_since(*t) <= self.cfg.recheck_after).then(|| v.page_name())
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    use iphone_mcp_vision::{image, synth};

    #[test]
    fn foreground_diagnostic_budget_is_process_wide_bounded_and_reserves_pairs_atomically() {
        use std::sync::atomic::Ordering;
        let budget = Arc::new(DiagnosticBudget::new(768));
        let workers: Vec<_> = (0..8).map(|_| {
            let budget = budget.clone();
            std::thread::spawn(move || (0..100).filter(|_| budget.reserve(3)).count())
        }).collect();
        let admitted: usize = workers.into_iter().map(|w| w.join().unwrap()).sum();
        assert_eq!(admitted, 256);
        assert_eq!(budget.remaining.load(Ordering::Relaxed), 0);
        assert!(budget.warned.load(Ordering::Relaxed));
        assert!(!budget.reserve(1));
        assert_eq!(budget.remaining.load(Ordering::Relaxed), 0);
        let odd = DiagnosticBudget::new(1);
        assert!(!odd.reserve(2));
        assert_eq!(odd.remaining.load(Ordering::Relaxed), 1);
    }

    #[cfg(unix)]
    #[test]
    fn foreground_diagnostic_refuses_shared_directory_without_changing_permissions_or_guard() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("foreground-shared-{}", diagnostic_id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let img = synth::background(240, 520, 5);
        let reference = Reference::from_image_diagnostic("shared", &img, None, Some(&dir));
        assert!(reference.diagnostic.is_none());
        assert!(reference.compare(&img).ncc > 0.999999);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o755);
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn foreground_diagnostic_disabled_retains_features_without_writing_files() {
        let dir = std::env::temp_dir().join(format!("foreground-disabled-{}", diagnostic_id()));
        let img = synth::background(240, 520, 5);
        let reference = Reference::from_image_diagnostic("disabled", &img, None, None);
        assert!(reference.diagnostic.is_none());
        assert!(reference.compare(&img).ncc > 0.999999);
        assert!(!dir.exists());
    }

    #[test]
    fn foreground_diagnostic_records_exact_raw_pair_and_actual_decision_metadata() {
        let dir = std::env::temp_dir().join(format!("foreground-pair-{}", diagnostic_id()));
        let old = Frame { image: synth::background(240, 520, 5).into(), seq: 41, captured: std::time::UNIX_EPOCH + Duration::from_secs(100) };
        let current = Frame { image: synth::background(240, 520, 9).into(), seq: 42, captured: std::time::UNIX_EPOCH + Duration::from_secs(101) };
        let reference = Reference::from_image_diagnostic("label/never-used-as-path", &old.image, Some(&old), Some(&dir));
        let expected = Reference::from_image_diagnostic("plain", &old.image, None, None).compare(&current.image);
        assert!(expected.ncc < DEFAULT_MIN_SIM);
        let result = evaluate(&Expect::reference(reference, 0.95), &current, None);
        assert!(result.is_err());
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files.len(), 3);
        let metadata_path = files.iter().find(|p| p.extension().is_some_and(|x| x == "json")).unwrap();
        let metadata: serde_json::Value = serde_json::from_slice(&std::fs::read(metadata_path).unwrap()).unwrap();
        assert_eq!(metadata["reference_name"], "label/never-used-as-path");
        assert_eq!(metadata["reference_frame"]["seq"], 41);
        assert_eq!(metadata["current_frame"]["seq"], 42);
        assert_eq!(metadata["reference_frame"]["captured_unix_ms"], 100000);
        assert_eq!(metadata["current_frame"]["captured_unix_ms"], 101000);
        assert_eq!(metadata["reference_dimensions"], serde_json::json!([240, 520]));
        assert_eq!(metadata["current_dimensions"], serde_json::json!([240, 520]));
        assert!((metadata["ncc"].as_f64().unwrap() - expected.ncc).abs() < 1e-14);
        assert!((metadata["mean_diff"].as_f64().unwrap() - expected.mean_diff).abs() < 1e-14);
        assert_eq!(metadata["min_sim"], 0.95);
        assert_eq!(metadata["accepted"], false);
        assert_eq!(image::open(metadata["reference_image"].as_str().unwrap()).unwrap().to_rgb8(), *old.image);
        assert_eq!(image::open(metadata["current_image"].as_str().unwrap()).unwrap().to_rgb8(), *current.image);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
            for path in &files {
                assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
