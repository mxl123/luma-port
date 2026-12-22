//! Offline replay of saved frames through the pointer detector (no device, no stream, no config
//! writes). Feeds on the frames `IPHONE_MCP_DUMP_DIR` saves, or any directory of PNG/JPEG
//! screenshots, and answers "which positions does the detector miss, and why?".
//!
//! Where is the pointer supposed to be? In order of preference: a `truth.csv` (`file,x,y` in
//! points), the `_h<x>_<y>_` hint that the closed loop puts in dumped file names, or nothing
//! (then the heat map is skipped and only the reason histogram is reported).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use iphone_mcp_vision::image;
use iphone_mcp_vision::ring::{Reject, RingDiag};
use iphone_mcp_vision::{CursorDetector, ScreenMap};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct ReplaySpec {
    pub dir: PathBuf,
    pub truth: Option<PathBuf>,
    /// Mapping size in points (the configured `screen`, default 430×932).
    pub screen: (f64, f64),
    pub cols: usize,
    pub rows: usize,
    /// A detection within this many points of the truth counts as a hit.
    pub tol_pt: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameResult {
    pub file: String,
    pub expected: Option<[f64; 2]>,
    pub found: Option<[f64; 2]>,
    pub score: Option<f32>,
    /// `found`, `no_ring_coloured_pixels`, `rejected:<reason>`, … (see [`RingDiag::verdict`]).
    pub verdict: String,
    pub error_pt: Option<f64>,
    /// The strict detector missed but the relaxed local re-detect (needs `expected`) finds it.
    pub relaxed_recovers: bool,
    pub rejects: Vec<Reject>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Cell {
    pub n: usize,
    pub hits: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplayReport {
    pub frames: Vec<FrameResult>,
    pub verdicts: BTreeMap<String, usize>,
    pub hits: usize,
    pub misses: usize,
    pub relaxed_recovers: usize,
    /// `rows × cols`, only cells that have at least one frame carry data; `None` without positions.
    pub heat: Option<Vec<Vec<Cell>>>,
    pub screen: [f64; 2],
}

fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"))
}

/// `…_h215_466_dnone.png` → (215, 466).
pub fn hint_from_name(name: &str) -> Option<(f64, f64)> {
    let i = name.find("_h")? + 2;
    let rest = &name[i..];
    let mut it = rest.split('_');
    let x: f64 = it.next()?.parse().ok()?;
    let y: f64 = it.next()?.parse().ok()?;
    Some((x, y))
}

fn read_truth(p: &Path) -> Result<BTreeMap<String, (f64, f64)>> {
    let text = std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
    let mut m = BTreeMap::new();
    for (i, l) in text.lines().enumerate() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') || (i == 0 && l.starts_with("file")) {
            continue;
        }
        let f: Vec<&str> = l.split(',').map(str::trim).collect();
        if f.len() < 3 {
            anyhow::bail!("{}:{}: want file,x,y", p.display(), i + 1);
        }
        m.insert(f[0].to_string(), (f[1].parse().context("x")?, f[2].parse().context("y")?));
    }
    Ok(m)
}

pub fn replay(det: &CursorDetector, spec: &ReplaySpec) -> Result<ReplayReport> {
    let truth = spec.truth.as_deref().map(read_truth).transpose()?.unwrap_or_default();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&spec.dir)
        .with_context(|| format!("read {}", spec.dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| is_image(p))
        .collect();
    files.sort();
    let (cols, rows) = (spec.cols.max(1), spec.rows.max(1));
    let mut heat = vec![vec![Cell::default(); cols]; rows];
    let mut any_pos = false;
    let mut rep = ReplayReport { frames: vec![], verdicts: BTreeMap::new(), hits: 0, misses: 0, relaxed_recovers: 0, heat: None, screen: [spec.screen.0, spec.screen.1] };
    for p in files {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
        let img = match image::open(&p) {
            Ok(i) => i.to_rgb8(),
            Err(e) => {
                log::warn!("skip {name}: {e}");
                continue;
            }
        };
        let map = ScreenMap::detect(&img, spec.screen.0, spec.screen.1);
        let expected = truth.get(&name).copied().or_else(|| hint_from_name(&name));
        let (d, diag) = det.detect_diag(&img, &map, expected);
        let diag = diag.unwrap_or_else(RingDiag::default);
        let verdict = if d.is_some() { "found".to_string() } else if det.ring.is_some() { diag.verdict() } else { "no_detection(grey_disc_mode)".to_string() };
        let found = d.map(|d| [d.x_pt, d.y_pt]);
        let error_pt = match (found, expected) {
            (Some(f), Some(e)) => Some(((f[0] - e.0).powi(2) + (f[1] - e.1).powi(2)).sqrt()),
            _ => None,
        };
        let relaxed_recovers = d.is_none() && expected.is_some_and(|e| det.detect_relaxed_near(&img, &map, e, 40.0).is_some());
        let hit = d.is_some() && error_pt.map_or(true, |e| e <= spec.tol_pt);
        if hit { rep.hits += 1 } else { rep.misses += 1 }
        rep.relaxed_recovers += usize::from(relaxed_recovers);
        *rep.verdicts.entry(verdict.clone()).or_default() += 1;
        if let Some(e) = expected {
            any_pos = true;
            let c = ((e.0 / spec.screen.0 * cols as f64).floor().max(0.0) as usize).min(cols - 1);
            let r = ((e.1 / spec.screen.1 * rows as f64).floor().max(0.0) as usize).min(rows - 1);
            heat[r][c].n += 1;
            heat[r][c].hits += usize::from(hit);
        }
        rep.frames.push(FrameResult {
            file: name,
            expected: expected.map(|e| [e.0, e.1]),
            found,
            score: d.map(|d| d.score),
            verdict,
            error_pt,
            relaxed_recovers,
            rejects: diag.rejects,
        });
    }
    rep.heat = any_pos.then_some(heat);
    Ok(rep)
}

impl ReplayReport {
    pub fn render(&self) -> String {
        let mut o = format!("{} frames: {} hit, {} miss; relaxed local re-detect would recover {} of the misses\n", self.frames.len(), self.hits, self.misses, self.relaxed_recovers);
        for (v, n) in &self.verdicts {
            o += &format!("  {n:>4}  {v}\n");
        }
        if let Some(h) = &self.heat {
            o += "hit rate by expected position (rows top→bottom; `  .` = no frames):\n";
            for row in h {
                for c in row {
                    if c.n == 0 {
                        o += "   .";
                    } else {
                        o += &format!("{:>4}", format!("{}%", 100 * c.hits / c.n));
                    }
                }
                o += "\n";
            }
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iphone_mcp_vision::RingColor;
    use iphone_mcp_vision::image;

    const PPP: f64 = 1.158;

    fn save_frame(dir: &Path, name: &str, ring_at_pt: Option<(f64, f64, [u8; 3])>) {
        let mut img = image::RgbImage::from_pixel(498, 1080, image::Rgb([235, 235, 240]));
        if let Some((x, y, rgb)) = ring_at_pt {
            let (cx, cy) = (x * PPP, y * PPP);
            for py in 0..img.height() {
                for px in 0..img.width() {
                    let d = ((px as f64 + 0.5 - cx).powi(2) + (py as f64 + 0.5 - cy).powi(2)).sqrt();
                    if d <= 21.0 * PPP && d >= 21.0 * PPP - 3.5 {
                        img.put_pixel(px, py, image::Rgb(rgb));
                    }
                }
            }
        }
        img.save(dir.join(name)).unwrap();
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("iphone-mcp-replay-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn det() -> CursorDetector {
        CursorDetector { ring: Some(RingColor::default()), ..Default::default() }
    }

    #[test]
    fn hint_names_are_parsed() {
        assert_eq!(hint_from_name("012_h215_466_dnone.png"), Some((215.0, 466.0)));
        assert_eq!(hint_from_name("003_s_d100_200_0.93.png"), None);
        assert_eq!(hint_from_name("x_hnohint_dnone.png"), None);
    }

    #[test]
    fn replay_reports_hits_misses_reasons_and_a_heat_map() {
        let dir = tmp("a");
        let red = [220, 30, 40];
        let pale = [200, 110, 110];
        // Frame sizes 498×1080 at 1.158 px/pt = 430×932.6 pt.
        save_frame(&dir, "001_h100_100_dnone.png", Some((100.0, 100.0, red)));
        save_frame(&dir, "002_h300_800_dnone.png", Some((300.0, 800.0, pale))); // strict miss, relaxed recovers
        save_frame(&dir, "003_h200_500_dnone.png", None); // nothing there at all
        let rep = replay(&det(), &ReplaySpec { dir: dir.clone(), truth: None, screen: (430.0, 932.0), cols: 2, rows: 2, tol_pt: 8.0 }).unwrap();
        assert_eq!(rep.frames.len(), 3);
        assert_eq!(rep.hits, 1);
        assert_eq!(rep.misses, 2);
        assert_eq!(rep.relaxed_recovers, 1);
        assert_eq!(rep.verdicts["found"], 1);
        assert_eq!(rep.verdicts["no_ring_coloured_pixels"], 2);
        assert!(rep.frames[0].error_pt.unwrap() < 3.0);
        let heat = rep.heat.as_ref().unwrap();
        assert_eq!((heat[0][0].n, heat[0][0].hits), (1, 1)); // (100,100) top-left
        assert_eq!((heat[1][1].n, heat[1][1].hits), (1, 0)); // (300,800) bottom-right
        assert_eq!((heat[1][0].n, heat[1][0].hits), (1, 0)); // (200,500): y 500/932 → row 1, x 200/430 → col 0
        assert!(rep.render().contains("miss"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn truth_csv_overrides_name_hints_and_a_wrong_position_is_a_miss() {
        let dir = tmp("b");
        save_frame(&dir, "a.png", Some((100.0, 100.0, [220, 30, 40])));
        std::fs::write(dir.join("truth.csv"), "file,x,y\na.png,300,300\n").unwrap();
        let rep = replay(&det(), &ReplaySpec { dir: dir.clone(), truth: Some(dir.join("truth.csv")), screen: (430.0, 932.0), cols: 3, rows: 3, tol_pt: 8.0 }).unwrap();
        assert_eq!(rep.frames[0].verdict, "found");
        assert!(rep.frames[0].error_pt.unwrap() > 100.0);
        assert_eq!((rep.hits, rep.misses), (0, 1));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_positions_means_no_heat_map_and_bad_truth_is_an_error() {
        let dir = tmp("c");
        save_frame(&dir, "a.png", Some((100.0, 100.0, [220, 30, 40])));
        let rep = replay(&det(), &ReplaySpec { dir: dir.clone(), truth: None, screen: (430.0, 932.0), cols: 3, rows: 3, tol_pt: 8.0 }).unwrap();
        assert!(rep.heat.is_none());
        std::fs::write(dir.join("t.csv"), "a.png,1\n").unwrap();
        assert!(replay(&det(), &ReplaySpec { dir: dir.clone(), truth: Some(dir.join("t.csv")), screen: (430.0, 932.0), cols: 3, rows: 3, tol_pt: 8.0 }).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
