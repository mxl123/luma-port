// Modified by LumaPort: share frame pixels in tests.
//! Foreground expectation and keyboard-focus policy: the phone can be switched to another app
//! between two actions (a person picks it up, a link opens another app, a notification is tapped).
//! The action that follows must notice, refuse, and stop everything until a person releases the hold.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use iphone_mcp_vision::image::{Rgb, RgbImage};
use iphone_mcp_vision::{synth, Frame, FrameSource};

use crate::focus::*;
use crate::foreground::*;
use crate::gate::*;
use crate::tests::*;
use crate::{Actions, SourceKind};

fn app_a() -> RgbImage { synth::background(860, 1864, 5) }
fn app_b() -> RgbImage { synth::background(860, 1864, 9) }

/// A mirrored screen the test can switch to another app at any time.
#[derive(Clone)]
struct Screen {
    img: Arc<Mutex<RgbImage>>,
    seq: Arc<Mutex<u64>>,
    age: Duration,
}
impl Screen {
    fn new(img: RgbImage) -> Self { Self { img: Arc::new(Mutex::new(img)), seq: Arc::default(), age: Duration::ZERO } }
    fn show(&self, img: RgbImage) { *self.img.lock().unwrap() = img; }
}
impl FrameSource for Screen {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        let mut s = self.seq.lock().unwrap();
        *s += 1;
        Ok(Frame { image: self.img.lock().unwrap().clone().into(), captured: SystemTime::now() - self.age, seq: *s })
    }
    fn describe(&self) -> String { "switchable test screen".into() }
}

fn rig_actions(screen: &Screen) -> (Rig, Actions) {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions_cfg(&rig, false, matched_motion(&rig), |c| c.tap.closed_loop = false);
    a.frames = Some(Box::new(screen.clone()));
    (rig, a)
}

fn reference_a() -> Expect { Expect::reference(Reference::from_image("app-a", &app_a()), DEFAULT_MIN_SIM) }
fn denial_of(e: &anyhow::Error) -> Denial { e.downcast_ref::<GuardDenied>().unwrap_or_else(|| panic!("not a GuardDenied: {e:#}")).0.clone() }
fn acting(rig: &Rig) -> Vec<String> {
    rig.sent().into_iter().filter(|l| !matches!(classify_line(l), LineClass::Diagnostic | LineClass::Release)).collect()
}

// ---- the similarity -------------------------------------------------------------------------

#[test]
fn similarity_tolerates_a_pointer_and_a_ticking_status_bar_but_not_another_app() {
    let r = Reference::from_image("a", &app_a());
    let same = r.compare(&app_a());
    assert!(same.ncc > 0.999 && same.mean_diff < 1e-9);
    // The red pointer ring sits somewhere on the screen.
    let mut with_ring = app_a();
    synth::draw_pointer(&mut with_ring, 430.0, 900.0, 40.0);
    assert!(r.compare(&with_ring).ncc > 0.9, "{:?}", r.compare(&with_ring));
    // The clock in the status bar changes every minute: those rows are ignored.
    let mut ticking = app_a();
    synth::fill_rect(&mut ticking, 300, 0, 300, 90, Rgb([0, 0, 0]));
    assert!(r.compare(&ticking).ncc > 0.999);
    // Another app.
    assert!(r.compare(&app_b()).ncc < 0.5, "{:?}", r.compare(&app_b()));
    // Same layout, inverted (dark ↔ light): shape alone would match, brightness does not.
    let mut inverted = app_a();
    for p in inverted.pixels_mut() { p.0 = [255 - p.0[0], 255 - p.0[1], 255 - p.0[2]]; }
    let s = r.compare(&inverted);
    assert!(s.ncc < 0.0 || s.mean_diff > MAX_MEAN_DIFF, "{s:?}");
}

#[test]
fn a_flat_screen_matches_only_a_flat_reference() {
    let black = RgbImage::from_pixel(860, 1864, Rgb([0, 0, 0]));
    let r = Reference::from_image("black", &black);
    assert!(r.compare(&black).ncc >= 1.0);
    assert!(r.compare(&app_a()).ncc <= 0.0 + 1e-9);
    assert!(Reference::from_image("a", &app_a()).compare(&black).ncc <= 1e-9);
}

// ---- when a check happens -------------------------------------------------------------------

fn state(enabled: bool) -> ForegroundState {
    let mut s = ForegroundState::default();
    s.cfg.enabled = enabled;
    s
}

#[test]
fn first_action_idle_gap_and_restart_force_a_check_and_a_declaration() {
    let t0 = Instant::now();
    let mut s = state(true);
    // First action, nothing declared: unverified.
    assert!(matches!(s.plan(t0), Need::Unverified));
    // A session expectation is checked at the first action ...
    s.set_session(Some(reference_a()));
    assert!(matches!(s.plan(t0), Need::Check(_)));
    s.proceed(t0, None);
    // ... not again while actions follow each other quickly ...
    assert!(matches!(s.plan(t0 + Duration::from_secs(9)), Need::Skip));
    s.proceed(t0 + Duration::from_secs(9), None);
    // ... but again after more than 10 s without an action (measured from the last one).
    assert!(matches!(s.plan(t0 + Duration::from_secs(18)), Need::Skip), "9 s after the last action is still inside the window");
    assert!(matches!(s.plan(t0 + Duration::from_secs(20)), Need::Check(_)));
    // A per-action expectation is always checked, forced or not.
    s.proceed(t0 + Duration::from_secs(20), None);
    s.set_next(Some(reference_a()));
    assert!(matches!(s.plan(t0 + Duration::from_secs(21)), Need::Check(_)));
    assert!(matches!(s.plan(t0 + Duration::from_secs(21)), Need::Skip), "the per-action expectation is consumed");
    // A new process starts from scratch: the first action is forced again.
    let mut restarted = state(true);
    restarted.set_session(Some(reference_a()));
    assert!(matches!(restarted.plan(t0 + Duration::from_secs(21)), Need::Check(_)));
    // Switched off (library default): nothing is required, but a declaration is still honoured.
    let mut off = state(false);
    assert!(matches!(off.plan(t0), Need::Skip));
    off.set_next(Some(reference_a()));
    assert!(matches!(off.plan(t0), Need::Check(_)));
}

#[test]
fn a_refusal_forces_the_next_action_to_be_verified_again() {
    let t0 = Instant::now();
    let mut s = state(true);
    s.set_session(Some(reference_a()));
    s.proceed(t0, Some(Verified::Reference { name: "app-a".into(), ncc: 1.0 }));
    assert!(matches!(s.plan(t0 + Duration::from_secs(1)), Need::Skip));
    assert_eq!(s.known_page(t0 + Duration::from_secs(1)).as_deref(), Some("ref:app-a"));
    assert_eq!(s.known_page(t0 + Duration::from_secs(30)), None, "a verification goes stale after the re-check interval");
    s.invalidate();
    assert!(matches!(s.plan(t0 + Duration::from_secs(2)), Need::Check(_)));
    assert_eq!(s.known_page(t0 + Duration::from_secs(2)), None);
}

// ---- the action level: the phone was switched to another app --------------------------------

#[test]
fn the_foreground_switching_to_another_app_stops_the_next_action_and_everything_after_it() {
    let screen = Screen::new(app_a());
    let (rig, mut a) = rig_actions(&screen);
    a.fg.set_session(Some(reference_a()));
    a.enable_foreground_guard();
    // App A is in front: the first action passes and is sent.
    a.key("tab").unwrap();
    assert_eq!(acting(&rig), vec!["key tab"]);
    // Somebody opens another app. Inside the window the session expectation is not re-checked ...
    screen.show(app_b());
    a.key("tab").unwrap();
    // ... a declared per-action expectation always is: refused, nothing sent, hold engaged.
    a.expect_next(Some(reference_a()));
    let n = acting(&rig).len();
    let e = a.key("tab").unwrap_err();
    let d = denial_of(&e);
    assert_eq!(d.code, "foreground_mismatch");
    assert!(d.why.contains("hold"), "{}", d.why);
    assert_eq!(acting(&rig).len(), n, "nothing may reach the board after the mismatch");
    assert!(hold_reason(a.state_dir()).unwrap().contains("foreground mismatch"));
    // The emergency stop covers every action, even with the right app back in front.
    screen.show(app_a());
    for (name, r) in [("tap", a.tap(100.0, 300.0).map(|_| ())), ("scroll", a.scroll(3, 0)), ("type", a.type_text("x").map(|_| ())), ("key", a.key("tab")), ("home", a.home_screen())] {
        assert_eq!(denial_of(&r.expect_err(name)).code, "safety_hold", "{name}");
    }
    assert_eq!(acting(&rig).len(), n);
    // Only a person can release it; afterwards the first action must be verified again.
    assert!(release_hold(a.state_dir()).unwrap());
    a.key("tab").unwrap();
    // The audit trail names the cause.
    let audit = std::fs::read_to_string(a.state_dir().join("audit.jsonl")).unwrap();
    assert!(audit.contains("foreground_mismatch"), "{audit}");
}

#[test]
fn an_idle_gap_notices_a_switch_that_happened_while_nobody_was_acting() {
    let screen = Screen::new(app_a());
    let (rig, mut a) = rig_actions(&screen);
    a.fg.cfg.recheck_after = Duration::from_millis(40);
    a.fg.set_session(Some(reference_a()));
    a.key("tab").unwrap();
    screen.show(app_b());
    std::thread::sleep(Duration::from_millis(80));
    let e = a.key("tab").unwrap_err();
    assert_eq!(denial_of(&e).code, "foreground_mismatch");
    assert_eq!(acting(&rig), vec!["key tab"]);
    assert!(hold_reason(a.state_dir()).is_some());
}

#[test]
fn a_batch_script_checks_once_per_batch_and_a_restart_checks_again() {
    let screen = Screen::new(app_a());
    let (rig, mut a) = rig_actions(&screen);
    a.fg.set_session(Some(reference_a()));
    a.verify_foreground().unwrap(); // the batch's one check
    for _ in 0..5 { a.key("down").unwrap(); }
    assert_eq!(acting(&rig).len(), 5);
    // A "restart" (new Actions over the same board and the same switched screen) is checked again.
    screen.show(app_b());
    let (rig2, mut again) = rig_actions(&screen);
    again.fg.set_session(Some(reference_a()));
    assert_eq!(denial_of(&again.key("down").unwrap_err()).code, "foreground_mismatch");
    assert!(acting(&rig2).is_empty());
}

#[test]
fn every_acting_operation_refuses_when_the_declared_app_is_not_in_front() {
    for name in ["tap", "long_press", "swipe", "scroll", "type", "key", "home_screen", "move_to", "raw click", "raw key"] {
        let screen = Screen::new(app_b());
        let (rig, mut a) = rig_actions(&screen);
        a.expect_next(Some(reference_a()));
        let r: anyhow::Result<()> = match name {
            "tap" => a.tap(100.0, 300.0).map(|_| ()),
            "long_press" => a.long_press(100.0, 300.0, 600).map(|_| ()),
            "swipe" => a.swipe(215.0, 700.0, 215.0, 300.0, 300).map(|_| ()),
            "scroll" => a.scroll(3, 0),
            "type" => a.type_text("hello").map(|_| ()),
            "key" => a.key("enter"),
            "home_screen" => a.home_screen(),
            "move_to" => a.move_to(100.0, 300.0).map(|_| ()),
            "raw click" => a.raw("click left 60").map(|_| ()),
            _ => a.raw("key enter").map(|_| ()),
        };
        assert_eq!(denial_of(&r.expect_err(name)).code, "foreground_mismatch", "{name}");
        assert!(acting(&rig).is_empty(), "{name}: {:?}", acting(&rig));
        assert!(!rig.sent().iter().any(|l| l.starts_with("move")), "{name} must not even move the pointer: {:?}", rig.sent());
        assert!(hold_reason(a.state_dir()).is_some(), "{name}");
    }
}

#[test]
fn a_forced_check_without_a_declaration_is_refused_but_does_not_stop_the_phone() {
    let screen = Screen::new(app_a());
    let (rig, mut a) = rig_actions(&screen);
    a.enable_foreground_guard();
    let e = a.key("tab").unwrap_err();
    assert_eq!(denial_of(&e).code, "foreground_unverified");
    assert!(hold_reason(a.state_dir()).is_none(), "nothing is known to be wrong");
    assert!(acting(&rig).is_empty());
    a.expect_next(Some(reference_a()));
    a.key("tab").unwrap();
    // Inside the window nothing more is required.
    a.key("tab").unwrap();
    assert_eq!(acting(&rig), vec!["key tab", "key tab"]);
}

#[test]
fn without_a_fresh_frame_nothing_can_be_verified() {
    let screen = Screen { age: Duration::from_secs(5), ..Screen::new(app_a()) };
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions_cfg(&rig, false, matched_motion(&rig), |c| { c.tap.closed_loop = false; c.vision.source = SourceKind::Tcp; });
    a.frames = Some(Box::new(screen));
    a.expect_next(Some(reference_a()));
    let e = a.key("tab").unwrap_err();
    assert_eq!(denial_of(&e).code, "foreground_unverified");
    assert!(acting(&rig).is_empty());
    assert!(hold_reason(a.state_dir()).is_none());
    // No frame source at all: same.
    let rig = Rig::new(1.0, 0.0);
    let mut b = actions(&rig, false, matched_motion(&rig));
    b.expect_next(Some(reference_a()));
    assert_eq!(denial_of(&b.key("tab").unwrap_err()).code, "foreground_unverified");
}

// ---- page expectations through the armed gate -----------------------------------------------

struct PagedGate(Arc<Mutex<Option<String>>>);
impl Gate for PagedGate {
    fn armed(&self) -> bool { true }
    fn app(&self) -> Option<String> { Some("paged".into()) }
    fn check(&mut self, _: &GateAction, _: &GateCtx) -> Decision { Decision::Allow { page: self.0.lock().unwrap().clone() } }
    fn page_of(&mut self, _: &RgbImage) -> Option<String> { self.0.lock().unwrap().clone() }
}

#[test]
fn a_page_expectation_follows_the_gates_own_page_detection() {
    let screen = Screen::new(app_a());
    let (rig, mut a) = rig_actions(&screen);
    let page = Arc::new(Mutex::new(Some("app.home".to_string())));
    a.set_gate(Box::new(PagedGate(page.clone())));
    a.fg.set_session(Some(Expect::Page(vec!["app.*".into()])));
    a.fg.cfg.recheck_after = Duration::from_millis(40);
    a.key("tab").unwrap();
    // Another app is in front: the gate no longer recognises the page.
    *page.lock().unwrap() = None;
    std::thread::sleep(Duration::from_millis(80));
    let e = a.key("tab").unwrap_err();
    let d = denial_of(&e);
    assert_eq!(d.code, "foreground_mismatch");
    assert!(d.page.contains("unknown"), "{d:?}");
    assert_eq!(acting(&rig), vec!["key tab"]);
    // A recognised page of a different skill does not satisfy the pattern either.
    release_hold(a.state_dir()).unwrap();
    *page.lock().unwrap() = Some("other.home".into());
    assert_eq!(denial_of(&a.key("tab").unwrap_err()).code, "foreground_mismatch");
    // Without any gate a page expectation can never be met.
    let (_, mut b) = rig_actions(&screen);
    b.expect_next(Some(Expect::Page(vec!["*".into()])));
    assert_eq!(denial_of(&b.key("tab").unwrap_err()).code, "foreground_mismatch");
}

// ---- keyboard focus -------------------------------------------------------------------------

#[test]
fn only_activating_keys_are_subject_to_the_focus_policy() {
    for k in ["space", "enter", "return", "kp_enter", "Space", "shift+enter", "ctrl+space", " enter "] { assert!(is_activating(k), "{k}"); }
    for k in ["tab", "shift+tab", "down", "esc", "cmd+h", "b", "left", "pageup", "backspace"] { assert!(!is_activating(k), "{k}"); }
}

#[test]
fn space_and_enter_are_refused_on_an_unknown_page_and_on_a_dangerous_focus() {
    let pol = FocusPolicy {
        danger: vec![FocusDanger { page: "chat.*".into(), element: "send_btn".into(), why: "sends the message".into() }, FocusDanger { page: "*".into(), element: "delete.*".into(), why: "deletes".into() }],
        strict_focus: false,
    };
    let el = |s: &str| FocusState::Element(s.into());
    // Unknown page: every activating key is refused whatever the focus.
    for f in [FocusState::Unknown, FocusState::Nothing, el("harmless")] {
        match pol.decide("space", None, &f) { Decision::Deny(d) => assert_eq!(d.code, "page_unknown"), x => panic!("{x:?}") }
    }
    // Known page, dangerous focus.
    for (page, focus) in [("chat.thread", "send_btn"), ("settings.root", "delete.account"), ("x", "delete.all")] {
        match pol.decide("enter", Some(page), &el(focus)) { Decision::Deny(d) => assert_eq!(d.zone, "focus_danger", "{page}/{focus}"), x => panic!("{x:?}") }
    }
    // Known page, harmless / unknown / no focus.
    for f in [el("search_field"), FocusState::Unknown, FocusState::Nothing] {
        assert!(matches!(pol.decide("space", Some("chat.thread"), &f), Decision::Allow { .. }), "{f:?}");
    }
    assert!(matches!(pol.decide("space", Some("settings.root"), &el("send_btn")), Decision::Allow { .. }), "the danger is page specific");
    // Non-activating keys always pass, even on an unknown page with a dangerous focus.
    for k in ["tab", "down", "esc", "cmd+h"] { assert!(matches!(pol.decide(k, None, &el("send_btn")), Decision::Allow { .. }), "{k}"); }
    // Strict mode: an unknown focus on a known page is refused too.
    let strict = FocusPolicy { strict_focus: true, ..pol.clone() };
    match strict.decide("space", Some("chat.thread"), &FocusState::Unknown) { Decision::Deny(d) => assert_eq!(d.code, "focus_unknown"), x => panic!("{x:?}") }
    assert!(matches!(strict.decide("space", Some("chat.thread"), &FocusState::Nothing), Decision::Allow { .. }));
}

struct FixedFocus(FocusState);
impl FocusDetector for FixedFocus {
    fn focus(&mut self, _: &Frame, _: Option<&str>) -> FocusState { self.0.clone() }
}

#[test]
fn the_default_policy_blocks_space_and_enter_until_the_page_is_established() {
    let screen = Screen::new(app_a());
    let (rig, mut a) = rig_actions(&screen);
    a.enable_foreground_guard(); // MCP / skill default: policy on, a forced check needs a declaration
    // Unverified first action: refused for the foreground reason, before the key is even considered.
    assert_eq!(denial_of(&a.key("space").unwrap_err()).code, "foreground_unverified");
    // Verified against the reference of the screen in front: the page is now "ref:app-a". The default
    // policy is strict and the ring detector finds no ring in this frame: Space is still refused ...
    a.expect_next(Some(reference_a()));
    a.key("tab").unwrap();
    assert_eq!(denial_of(&a.key("space").unwrap_err()).code, "focus_unknown");
    // ... until the focus is positively located on something harmless.
    a.set_focus_detector(Box::new(FixedFocus(FocusState::Element("row.battery".into()))));
    a.key("space").unwrap();
    assert_eq!(acting(&rig), vec!["key tab", "key space"]);
    // With no verification at all (a library setup with only the focus policy on) the page is unknown:
    let (rig2, mut b) = rig_actions(&screen);
    b.set_focus_policy(Some(FocusPolicy::default()));
    assert_eq!(denial_of(&b.key("enter").unwrap_err()).code, "page_unknown");
    b.key("tab").unwrap(); // navigation keys are fine
    assert_eq!(acting(&rig2), vec!["key tab"]);
}

#[test]
fn a_detected_dangerous_focus_stops_space_even_on_a_verified_page() {
    let screen = Screen::new(app_a());
    let (rig, mut a) = rig_actions(&screen);
    a.set_focus_policy(Some(FocusPolicy { danger: vec![FocusDanger { page: "ref:app-a".into(), element: "toggle_vpn".into(), why: "changes the VPN".into() }], strict_focus: false }));
    a.set_focus_detector(Box::new(FixedFocus(FocusState::Element("toggle_vpn".into()))));
    a.expect_next(Some(reference_a()));
    let e = a.key("space").unwrap_err();
    assert_eq!(denial_of(&e).zone, "focus_danger");
    assert!(acting(&rig).is_empty());
    // Moving the focus is allowed, and so is activating something harmless.
    a.key("tab").unwrap();
    a.set_focus_detector(Box::new(FixedFocus(FocusState::Element("back".into()))));
    a.key("space").unwrap();
    assert_eq!(acting(&rig), vec!["key tab", "key space"]);
    let audit = std::fs::read_to_string(a.state_dir().join("audit.jsonl")).unwrap();
    assert!(audit.contains("focus_danger"), "{audit}");
}

// ---- a static screen on a live mirror sends no frames ---------------------------------------

/// Like a VFR mirror of a static screen: the newest frame is old until the pointer is nudged, and the
/// phone answers a nudge with a new frame. `answers = false` is a dead session.
struct Vfr { rig: Rig, img: RgbImage, answers: bool }
impl FrameSource for Vfr {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        let nudged = self.answers && self.rig.sent().iter().any(|l| l.starts_with("move"));
        let (age, seq) = if nudged { (Duration::ZERO, 2) } else { (Duration::from_secs(30), 1) };
        Ok(Frame { image: self.img.clone().into(), captured: SystemTime::now() - age, seq })
    }
    fn describe(&self) -> String { "static vfr test screen".into() }
}

fn vfr_actions(img: RgbImage, answers: bool) -> (Rig, Actions) {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions_cfg(&rig, false, matched_motion(&rig), |c| { c.tap.closed_loop = false; c.vision.source = SourceKind::Tcp; });
    a.frames = Some(Box::new(Vfr { rig: rig.clone(), img, answers }));
    (rig, a)
}

#[test]
fn a_static_screen_is_verified_through_a_pointer_nudge_and_a_dead_mirror_is_not() {
    let (rig, mut a) = vfr_actions(app_a(), true);
    a.expect_next(Some(reference_a()));
    a.key("tab").unwrap();
    assert!(rig.sent().iter().any(|l| l.starts_with("move")), "the nudge is what makes the phone send a frame: {:?}", rig.sent());
    assert_eq!(acting(&rig), vec!["key tab"]);
    // The nudge never clicks or types.
    assert!(!rig.sent().iter().any(|l| l.starts_with("click") || l.starts_with("press")), "{:?}", rig.sent());
    // The phone shows another app: the answer to the nudge says so.
    let (rig, mut a) = vfr_actions(app_b(), true);
    a.expect_next(Some(reference_a()));
    assert_eq!(denial_of(&a.key("tab").unwrap_err()).code, "foreground_mismatch");
    assert!(acting(&rig).is_empty());
    // A session that never answers (stalled mirror): no proof, no action, no hold.
    let (rig, mut a) = vfr_actions(app_a(), false);
    a.expect_next(Some(reference_a()));
    assert_eq!(denial_of(&a.key("tab").unwrap_err()).code, "foreground_unverified");
    assert!(acting(&rig).is_empty());
    assert!(hold_reason(a.state_dir()).is_none());
}

// ---- the FKA focus ring detector (synthetic frames at the real 498x1080 scale) ----------------

fn blank() -> RgbImage { RgbImage::from_pixel(498, 1080, Rgb([0, 0, 0])) }

/// A two-tone ring like the one measured on hardware: dark-blue edges around a light core, ~5 px.
fn draw_ring(img: &mut RgbImage, x: u32, y: u32, w: u32, h: u32) {
    for t in 0..5u32 {
        let c = if t == 2 || t == 3 { Rgb([140, 200, 255]) } else { Rgb([15, 150, 253]) };
        for xx in x + t..x + w - t { img.put_pixel(xx, y + t, c); img.put_pixel(xx, y + h - 1 - t, c); }
        for yy in y + t..y + h - t { img.put_pixel(x + t, yy, c); img.put_pixel(x + w - 1 - t, yy, c); }
    }
}
fn fill(img: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, c: Rgb<u8>) {
    for yy in y..y + h { for xx in x..x + w { img.put_pixel(xx, yy, c); } }
}
fn frame_of(image: RgbImage) -> Frame { Frame { image: image.into(), captured: SystemTime::now(), seq: 1 } }

#[test]
fn a_two_tone_ring_is_found_with_its_rectangle_in_points() {
    let mut img = blank();
    draw_ring(&mut img, 40, 990, 410, 48);
    let r = find_focus_rings(&img, (430.0, 932.0));
    assert_eq!(r.len(), 1, "{r:?}");
    // (the light core is the detected line: ~2 px inside the drawn outline)
    assert!((r[0].x - 40.0 * 430.0 / 498.0).abs() < 4.0 && (r[0].y - 990.0 * 932.0 / 1080.0).abs() < 4.0, "{:?}", r[0]);
    assert!((r[0].w - 410.0 * 430.0 / 498.0).abs() < 6.0 && (r[0].h - 48.0 * 932.0 / 1080.0).abs() < 6.0, "{:?}", r[0]);
}

#[test]
fn filled_blue_artwork_and_icons_with_a_hollow_glyph_are_not_rings() {
    let mut img = blank();
    fill(&mut img, 40, 300, 40, 40, Rgb([0, 122, 255]));        // a flat blue icon
    fill(&mut img, 52, 312, 16, 16, Rgb([255, 255, 255]));      // with a white glyph hole
    fill(&mut img, 200, 300, 60, 30, Rgb([0, 122, 255]));       // a flat blue badge
    // a hollow flat-blue frame without the light core (a plain outline) is not a focus ring either
    for t in 0..5u32 {
        let c = Rgb([0, 122, 255]);
        for xx in 100 + t..300 - t { img.put_pixel(xx, 600 + t, c); img.put_pixel(xx, 659 - t, c); }
        for yy in 600 + t..660 - t { img.put_pixel(100 + t, yy, c); img.put_pixel(299 - t, yy, c); }
    }
    assert!(find_focus_rings(&img, (430.0, 932.0)).is_empty());
}

#[test]
fn the_detector_names_the_zone_or_the_rectangle_and_never_reads_a_missed_ring_as_nothing() {
    let zones = vec![FocusZone { id: "search".into(), x: 31.0, y: 854.0, w: 354.0, h: 41.0 }];
    let mut det = RingFocusDetector { zones, ..Default::default() };
    // no ring at all: unknown, not "nothing focused"
    assert_eq!(det.focus(&frame_of(blank()), None), FocusState::Unknown);
    // a ring on a listed zone
    let mut img = blank();
    draw_ring(&mut img, 36, 990, 410, 48);
    assert_eq!(det.focus(&frame_of(img), None), FocusState::Element("search".into()));
    // a ring on nothing listed: its rectangle
    let mut img = blank();
    draw_ring(&mut img, 40, 400, 200, 60);
    match det.focus(&frame_of(img), None) { FocusState::Element(e) => assert!(e.starts_with('@') && e.contains(','), "{e}"), x => panic!("{x:?}") }
    // two rings below the status band: ambiguous
    let mut img = blank();
    draw_ring(&mut img, 40, 400, 200, 60);
    draw_ring(&mut img, 40, 600, 200, 60);
    assert_eq!(det.focus(&frame_of(img), None), FocusState::Unknown);
}

#[test]
fn the_status_band_ring_is_ignored_while_something_else_has_it_and_blocks_space_when_alone() {
    let mut det = RingFocusDetector::default();
    let mut img = blank();
    draw_ring(&mut img, 126, 9, 209, 58); // the Dynamic Island pill
    draw_ring(&mut img, 40, 990, 410, 48);
    match det.focus(&frame_of(img), None) { FocusState::Element(e) => assert!(e.starts_with('@') && e != "@status", "{e}"), x => panic!("{x:?}") }
    let mut img = blank();
    draw_ring(&mut img, 126, 9, 209, 58);
    let st = det.focus(&frame_of(img), None);
    assert_eq!(st, FocusState::Element("@status".into()));
    // the default policy refuses Space on it, even on a known page
    match FocusPolicy::with_defaults().decide("space", Some("settings.root"), &st) { Decision::Deny(d) => assert_eq!(d.zone, "focus_danger"), x => panic!("{x:?}") }
    assert!(matches!(FocusPolicy::with_defaults().decide("tab", Some("settings.root"), &st), Decision::Allow { .. }));
}

#[test]
fn a_ring_around_a_whole_list_is_a_container_and_the_default_policy_refuses_space_on_it() {
    // Hardware: Space with the whole Settings list ringed activated the first row.
    let mut det = RingFocusDetector::default();
    let mut img = blank();
    draw_ring(&mut img, 3, 212, 493, 757);
    let st = det.focus(&frame_of(img), None);
    assert_eq!(st, FocusState::Element("@container".into()));
    match FocusPolicy::with_defaults().decide("space", Some("settings.root"), &st) { Decision::Deny(d) => assert_eq!(d.zone, "focus_danger"), x => panic!("{x:?}") }
    // the default policy is strict: an unlocated focus (ring faded, circle, no frame) is refused too
    match FocusPolicy::with_defaults().decide("enter", Some("settings.root"), &FocusState::Unknown) { Decision::Deny(d) => assert_eq!(d.zone, "focus_unknown"), x => panic!("{x:?}") }
    // a located, unlisted element passes
    assert!(matches!(FocusPolicy::with_defaults().decide("space", Some("settings.root"), &FocusState::Element("@40,400,200,60".into())), Decision::Allow { .. }));
}
