//! Focus danger zones for the keyboard (Full Keyboard Access).
//!
//! With Full Keyboard Access on, Space/Enter *activate whatever has focus* — a toggle, a send
//! button, a delete. Pointer actions are protected by page-aware zones; keys need the same: this is
//! the interface plus the default refusal policy.
//!
//! Default policy (when switched on):
//! * a key that is not an activating key (Tab, arrows, Esc, cmd+h, …) always passes;
//! * Space / Enter / Return / keypad Enter on an **unknown page** are refused;
//! * on a known page they are refused if the focused element is listed as dangerous there;
//! * an unknown focus on a known page passes unless `strict_focus` is set.
//!
//! Where the focus is comes from a [`FocusDetector`] (e.g. the blue/orange FKA frame found in a
//! mirrored frame). None is shipped yet: the default detector reports `Unknown`.

use iphone_mcp_vision::Frame;

use crate::gate::{page_matches, Decision, Denial};

/// Keys that activate the focused element.
const ACTIVATING_KEYS: &[&str] = &["enter", "return", "kp_enter", "space"];

pub fn is_activating(combo: &str) -> bool {
    let c = combo.trim().to_ascii_lowercase().replace(' ', "");
    ACTIVATING_KEYS.contains(&c.rsplit('+').next().unwrap_or(""))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusState {
    /// Not known: no detector, no frame, or the focus frame was not found.
    Unknown,
    /// Nothing has keyboard focus.
    Nothing,
    /// The focused element, by the id the skill's layout gives it.
    Element(String),
}

pub trait FocusDetector: Send {
    fn focus(&mut self, frame: &Frame, page: Option<&str>) -> FocusState;
}

/// Reports `Unknown` always.
pub struct NoFocusDetector;
impl FocusDetector for NoFocusDetector {
    fn focus(&mut self, _frame: &Frame, _page: Option<&str>) -> FocusState {
        FocusState::Unknown
    }
}

#[derive(Debug, Clone)]
pub struct FocusDanger {
    /// Page pattern the entry applies to (`*` = everywhere).
    pub page: String,
    /// Element id pattern that must not be activated.
    pub element: String,
    pub why: String,
}

#[derive(Debug, Clone, Default)]
pub struct FocusPolicy {
    pub danger: Vec<FocusDanger>,
    /// Also refuse activating keys when the page is known but the focus is not.
    pub strict_focus: bool,
}

impl FocusPolicy {
    /// The policy the MCP server and a loaded skill start with: besides the unknown-page refusal, the
    /// status band (a Dynamic-Island live activity wears the focus ring too; activating it opens the app
    /// behind it) is never activated by a key.
    pub fn with_defaults() -> Self {
        Self {
            danger: vec![
                FocusDanger { page: "*".into(), element: "@status".into(), why: "the status band / Dynamic Island holds focus: Space/Enter would open the app behind the live activity".into() },
                // Measured on hardware: Space with the whole Settings list ringed opened the first row (Apple Account).
                FocusDanger { page: "*".into(), element: "@container".into(), why: "a whole list/page holds the ring: Space/Enter activates its highlighted first item, which is not visible as a ring".into() },
            ],
            // The ring is only drawn for a few seconds after a key and circles (the AssistiveTouch
            // button) are not detected: an activating key needs a positively located, harmless focus.
            strict_focus: true,
        }
    }

    pub fn decide(&self, combo: &str, page: Option<&str>, focus: &FocusState) -> Decision {
        if !is_activating(combo) {
            return Decision::Allow { page: page.map(str::to_string) };
        }
        let deny = |code: &str, zone: &str, why: String| Decision::Deny(Denial::new(code, zone, page.unwrap_or("unknown"), &why));
        let Some(p) = page else {
            return deny("page_unknown", "focus_unknown_page", format!("`{combo}` activates the focused element and the page is not known: refused (declare an expectation that matches, or use the pointer)"));
        };
        match focus {
            FocusState::Element(el) => {
                if let Some(d) = self.danger.iter().find(|d| page_matches(&d.page, p) && page_matches(&d.element, el)) {
                    return deny("guard_denied", "focus_danger", format!("`{combo}` would activate `{el}` on `{p}`: {}", d.why));
                }
            }
            FocusState::Nothing => {}
            FocusState::Unknown if self.strict_focus => {
                return deny("focus_unknown", "focus_unknown", format!("`{combo}` activates the focused element and the focus is not known on `{p}`: refused (strict focus)"));
            }
            FocusState::Unknown => {}
        }
        Decision::Allow { page: Some(p.to_string()) }
    }
}

// ---- the FKA focus ring ----------------------------------------------------------------------
//
// Measured on hardware (iOS, Full Keyboard Access, default blue): the focused element carries a
// bright-blue, ~4 px (frame pixels) hollow rounded rectangle — around a list row, the search field,
// a single button, or the whole scroll area right after the first Tab. Persistent extras exist: a
// Dynamic-Island live activity wears the same ring in the status band whatever has focus. Blue
// *filled* things (icons, toggles) share the hue, so a candidate must be hollow.

/// A focus-ring candidate, in screen points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl FocusRect {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn iou(&self, o: &FocusRect) -> f64 {
        let ix = (self.x + self.w).min(o.x + o.w) - self.x.max(o.x);
        let iy = (self.y + self.h).min(o.y + o.h) - self.y.max(o.y);
        if ix <= 0.0 || iy <= 0.0 {
            return 0.0;
        }
        let inter = ix * iy;
        inter / (self.w * self.h + o.w * o.h - inter)
    }
}

fn ring_pixel(p: &[u8; 3]) -> bool {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    (100..=190).contains(&r) && g >= 175 && b >= 235 && b - r >= 60
}

/// Every hollow blue rectangle outline in the frame (largest first), in screen points.
pub fn find_focus_rings(img: &iphone_mcp_vision::image::RgbImage, logical: (f64, f64)) -> Vec<FocusRect> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 40 || h < 40 {
        return vec![];
    }
    // The pixel constants below were measured on 498x1080 mirror frames; scale them for other widths.
    let k = w as f64 / 498.0;
    let sc = |v: f64| ((v * k).round() as usize).max(1);
    let mut mask = vec![false; w * h];
    for (x, y, p) in img.enumerate_pixels() {
        mask[y as usize * w + x as usize] = ring_pixel(&p.0);
    }
    let mut seen = vec![false; w * h];
    let (sx, sy) = (logical.0 / w as f64, logical.1 / h as f64);
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !mask[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let (mut x0, mut y0, mut x1, mut y1, mut n) = (w, h, 0usize, 0usize, 0usize);
        let mut members = Vec::new();
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
            n += 1;
            members.push(i);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if mask[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
        if bw < sc(14.0) || bh < sc(14.0) || n * 5 < 6 * (bw + bh) {
            continue;
        }
        // Hollow: almost nothing in the interior (inset by the ring thickness).
        let t = sc(4.0).min(bw.min(bh) / 3);
        let inside = members.iter().filter(|&&i| {
            let (x, y) = (i % w, i / w);
            x >= x0 + t && x + t <= x1 && y >= y0 + t && y + t <= y1
        }).count();
        if inside * 10 > n {
            continue;
        }
        // A stroke, not a slab: a filled icon (a blue square with a white glyph looks hollow) has solid
        // areas where a 5-px cross fits entirely inside the mask; the ring's light core is only ~2 px thick.
        let solid = members.iter().filter(|&&i| {
            let (x, y) = (i % w, i / w);
            let r = sc(2.0);
            x >= r && y >= r && x + r < w && y + r < h
                && (1..=r).all(|d| mask[i - d] && mask[i + d] && mask[i - d * w] && mask[i + d * w])
        }).count();
        if solid * 10 > n {
            continue;
        }
        // Three of four sides present: the share of the side's length that has a ring pixel in its band.
        let band = t.max(bw.min(bh) / 3).max(3);
        let mut hit_top = vec![false; bw];
        let mut hit_bot = vec![false; bw];
        let mut hit_l = vec![false; bh];
        let mut hit_r = vec![false; bh];
        for &i in &members {
            let (x, y) = (i % w - x0, i / w - y0);
            if y < band { hit_top[x] = true; }
            if y + band >= bh { hit_bot[x] = true; }
            if x < band { hit_l[y] = true; }
            if x + band >= bw { hit_r[y] = true; }
        }
        let share = |v: &[bool]| v.iter().filter(|&&b| b).count() as f64 / v.len() as f64;
        // (three of four: a side can run off the screen edge or be hidden under another element)
        if [share(&hit_top), share(&hit_bot), share(&hit_l), share(&hit_r)].iter().filter(|&&s| s >= 0.7).count() < 3 {
            continue;
        }
        out.push(FocusRect { x: x0 as f64 * sx, y: y0 as f64 * sy, w: bw as f64 * sx, h: bh as f64 * sy });
    }
    out.sort_by(|a, b| (b.w * b.h).total_cmp(&(a.w * a.h)));
    out
}

/// A named screen rectangle a skill's layout gives a focusable element.
#[derive(Debug, Clone)]
pub struct FocusZone {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Finds the focus ring in the mirrored frame.
///
/// * exactly one ring below the status band → that is the focus;
/// * none there but a ring in the status band → the focus is the status-band element (`@status`);
/// * no ring at all → `Unknown` (a missed ring must never read as "nothing focused");
/// * several rings below the band → `Unknown` (ambiguous).
///
/// A ring around most of the screen is `@container` (a scroll view/list: the item inside is what a key would activate).
/// The element id is the layout zone the ring overlaps best (IoU ≥ 0.5), else `@x,y,w,h` in whole points.
pub struct RingFocusDetector {
    pub logical: (f64, f64),
    pub zones: Vec<FocusZone>,
    /// Rings whose top edge is above this (points) belong to the status band / Dynamic Island.
    pub status_band_pt: f64,
}

impl Default for RingFocusDetector {
    fn default() -> Self {
        Self { logical: (430.0, 932.0), zones: vec![], status_band_pt: 70.0 }
    }
}

impl FocusDetector for RingFocusDetector {
    fn focus(&mut self, frame: &Frame, _page: Option<&str>) -> FocusState {
        let rings = find_focus_rings(&frame.image, self.logical);
        let (band, body): (Vec<_>, Vec<_>) = rings.into_iter().partition(|r| r.y + r.h / 2.0 < self.status_band_pt);
        let ring = match (body.len(), band.len()) {
            (1, _) => body[0],
            (0, 0) => return FocusState::Unknown,
            (0, _) => return FocusState::Element("@status".into()),
            _ => return FocusState::Unknown,
        };
        if ring.w >= 0.8 * self.logical.0 && ring.h >= 0.4 * self.logical.1 {
            return FocusState::Element("@container".into());
        }
        let best = self.zones.iter().map(|z| (z, ring.iou(&FocusRect { x: z.x, y: z.y, w: z.w, h: z.h }))).filter(|(_, i)| *i >= 0.5).max_by(|a, b| a.1.total_cmp(&b.1));
        FocusState::Element(match best {
            Some((z, _)) => z.id.clone(),
            None => format!("@{},{},{},{}", ring.x.round(), ring.y.round(), ring.w.round(), ring.h.round()),
        })
    }
}
