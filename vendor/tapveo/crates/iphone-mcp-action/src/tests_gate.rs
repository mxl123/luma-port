//! The action-level gate: hold flag, raw-line rules, permits, TOCTOU, audit. Exhaustive tables:
//! every dangerous case must be refused (and nothing press-class reach the board), every safe
//! case must pass.

use std::sync::{Arc, Mutex};

use iphone_mcp_motion::{humanize::Humanizer, Point};

use crate::gate::*;
use crate::tests::*;
use crate::{Actions, TapOptions};

type Seen = Arc<Mutex<Vec<(GateAction, Phase, Option<Point>, bool)>>>;
type Rule = Box<dyn FnMut(&GateAction, &GateCtx) -> Decision + Send>;

struct FakeGate {
    armed: bool,
    rule: Rule,
    seen: Seen,
}

impl FakeGate {
    fn new(armed: bool, rule: impl FnMut(&GateAction, &GateCtx) -> Decision + Send + 'static) -> (Self, Seen) {
        let seen: Seen = Arc::default();
        (Self { armed, rule: Box::new(rule), seen: seen.clone() }, seen)
    }
}

impl Gate for FakeGate {
    fn armed(&self) -> bool { self.armed }
    fn app(&self) -> Option<String> { Some("fake".into()) }
    fn check(&mut self, a: &GateAction, ctx: &GateCtx) -> Decision {
        self.seen.lock().unwrap().push((a.clone(), ctx.phase, ctx.pointer, ctx.frame.is_some()));
        (self.rule)(a, ctx)
    }
}

fn allow() -> Decision { Decision::Allow { page: Some("p".into()) } }
fn deny(zone: &str) -> Decision { Decision::Deny(Denial::new("guard_denied", zone, "p", "test")) }

/// Lines the board received that can press/type/act (anything but diagnostics and release).
fn acting(rig: &Rig) -> Vec<String> {
    rig.sent().into_iter().filter(|l| !matches!(classify_line(l), LineClass::Diagnostic | LineClass::Release)).collect()
}

fn denial_of(e: &anyhow::Error) -> Denial {
    e.downcast_ref::<GuardDenied>().unwrap_or_else(|| panic!("not a GuardDenied: {e:#}")).0.clone()
}

// ---- line classification --------------------------------------------------------------------

#[test]
fn every_dangerous_protocol_verb_is_press_class_in_any_spelling() {
    for l in [
        "press left", "PRESS left", "  press left", "\tpress\tleft", "click left 60", "Click right", "type hello", "TYPE x", "key enter", "key cmd+space",
        "consumer home", "Consumer volup", "scroll 3 0", "SCROLL -5 0",
    ] {
        assert!(matches!(classify_line(l), LineClass::Press(_)), "{l:?}");
    }
    for l in ["reboot", "wifi ssid x", "unpair", "token set abc", "pressx left", "", "   ", "clickleft", "0click", "serial", "ble on"] {
        assert!(matches!(classify_line(l), LineClass::Unknown), "{l:?} must not be treated as harmless");
    }
    for l in ["ping", "status", "version", "ver", "help", "selftest", "move 5 0", "home", "pace 10 auto", "MOVE 1 1"] {
        assert_eq!(classify_line(l), LineClass::Diagnostic, "{l:?}");
    }
    assert_eq!(classify_line("release left"), LineClass::Release);
}

// ---- emergency hold -------------------------------------------------------------------------

#[test]
fn hold_refuses_every_acting_operation_and_sends_nothing() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    engage_hold(a.state_dir(), "test").unwrap();
    let before = rig.sent().len();
    let results: Vec<(&str, anyhow::Result<()>)> = vec![
        ("tap", a.tap(215.0, 466.0).map(|_| ())),
        ("long_press", a.long_press(215.0, 466.0, 600).map(|_| ())),
        ("swipe", a.swipe(215.0, 700.0, 215.0, 300.0, 400).map(|_| ())),
        ("type", a.type_text("hello").map(|_| ())),
        ("key", a.key("enter")),
        ("scroll", a.scroll(3, 0)),
        ("home_screen", a.home_screen()),
        ("raw click", a.raw("click left 60").map(|_| ())),
        ("raw press", a.raw("press left").map(|_| ())),
        ("raw type", a.raw("type hi").map(|_| ())),
        ("raw key", a.raw("key enter").map(|_| ())),
        ("raw consumer", a.raw("consumer home").map(|_| ())),
        ("raw unknown", a.raw("reboot").map(|_| ())),
    ];
    for (name, r) in results {
        let e = r.expect_err(name);
        assert_eq!(denial_of(&e).code, "safety_hold", "{name}");
    }
    assert!(acting(&rig).is_empty(), "hold leaked: {:?}", acting(&rig));
    assert_eq!(rig.sent().len(), before, "a held tap must not even move the pointer");
    // Diagnostics and release stay available while held.
    assert!(a.raw("status").is_ok());
    assert!(a.raw("release left").is_ok());
    assert!(a.raw("move 1 1").is_ok());
    // Release the hold: normal operation resumes.
    assert!(release_hold(a.state_dir()).unwrap());
    assert!(!release_hold(a.state_dir()).unwrap(), "releasing twice is harmless");
    a.key("enter").unwrap();
    assert_eq!(acting(&rig), vec!["key enter"]);
}

#[test]
fn hold_set_by_another_process_stops_an_action_already_in_flight_at_the_chokepoint() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.key("enter").unwrap(); // fine so far
    let dir = a.state_dir().to_path_buf();
    // A permit exists (guard passed) but the hold appears before the line is sent.
    a.guard_for_test_mint_click();
    engage_hold(&dir, "late").unwrap();
    let e = a.send_for_test("click left 60").unwrap_err();
    assert_eq!(denial_of(&e).code, "safety_hold");
    assert_eq!(acting(&rig), vec!["key enter"]);
}

// ---- raw lines when a gate is armed ---------------------------------------------------------

#[test]
fn an_armed_gate_blocks_every_non_diagnostic_raw_line() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let (g, seen) = FakeGate::new(true, |_, _| allow()); // even a gate that would allow cannot unlock raw
    a.set_gate(Box::new(g));
    for l in [
        "press left", "click left 60", "click right 60", "type secret", "key enter", "key cmd+enter", "consumer home", "scroll 5 0",
        "PRESS left", "  click left 60", "reboot", "wifi ssid x", "unpair", "token set x", "something new",
    ] {
        let e = a.raw(l).expect_err(l);
        assert_eq!(denial_of(&e).code, "raw_blocked", "{l}");
    }
    assert!(acting(&rig).is_empty(), "{:?}", acting(&rig));
    assert!(seen.lock().unwrap().is_empty(), "the raw rule is enforced by the host, not delegated to the gate");
    for l in ["status", "ping", "version", "move 5 0", "home", "pace 10 auto", "release left", "selftest"] {
        a.raw(l).unwrap_or_else(|e| panic!("{l}: {e:#}"));
    }
}

#[test]
fn without_an_armed_gate_raw_keeps_its_legacy_behaviour() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.raw("key enter").unwrap();
    a.raw("click left 60").unwrap();
    // An installed but unarmed gate is not consulted either.
    let (g, seen) = FakeGate::new(false, |_, _| deny("never"));
    a.set_gate(Box::new(g));
    a.raw("type x").unwrap();
    a.key("enter").unwrap();
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(acting(&rig), vec!["key enter", "click left 60", "type x", "key enter"]);
}

// ---- permit chokepoint ----------------------------------------------------------------------

#[test]
fn a_button_line_without_a_permit_never_reaches_the_board() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    for l in ["click left 60", "press left", "type x", "key enter", "consumer home", "scroll 1 0", "PRESS left", "  key a"] {
        let e = a.send_for_test(l).expect_err(l);
        assert_eq!(denial_of(&e).code, "no_permit", "{l}");
    }
    assert!(rig.sent().is_empty());
    // Non-button lines are not restricted at the chokepoint.
    a.send_for_test("move 1 1").unwrap();
    a.send_for_test("release left").unwrap();
}

#[test]
fn a_permit_is_one_shot_and_only_fits_its_own_verb() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.guard_for_test_mint_click();
    assert_eq!(denial_of(&a.send_for_test("key enter").unwrap_err()).code, "no_permit", "a click permit must not open key");
    a.send_for_test("click left 60").unwrap();
    assert_eq!(denial_of(&a.send_for_test("click left 60").unwrap_err()).code, "no_permit", "second use");
    assert_eq!(acting(&rig), vec!["click left 60"]);
}

#[test]
fn a_denied_check_clears_any_earlier_permit() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.guard_for_test_mint_click();
    engage_hold(a.state_dir(), "x").unwrap();
    let _ = a.key("enter");
    release_hold(a.state_dir()).unwrap();
    assert_eq!(denial_of(&a.send_for_test("click left 60").unwrap_err()).code, "no_permit");
}

#[test]
fn permits_do_not_outlive_the_action_that_minted_them() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.type_text("hi").unwrap(); // repeat permit
    assert_eq!(denial_of(&a.send_for_test("type leak").unwrap_err()).code, "no_permit");
    a.key("enter").unwrap();
    assert_eq!(denial_of(&a.send_for_test("key enter").unwrap_err()).code, "no_permit");
    a.scroll(2, 0).unwrap();
    assert_eq!(denial_of(&a.send_for_test("scroll 2 0").unwrap_err()).code, "no_permit");
    a.home_screen().unwrap();
    assert_eq!(denial_of(&a.send_for_test("consumer home").unwrap_err()).code, "no_permit");
    a.raw("key a").unwrap();
    assert_eq!(denial_of(&a.send_for_test("key a").unwrap_err()).code, "no_permit");
}

// ---- gate decisions -------------------------------------------------------------------------

#[test]
fn a_denying_gate_stops_every_operation_before_anything_acts() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let (g, _) = FakeGate::new(true, |_, _| deny("z.all"));
    a.set_gate(Box::new(g));
    let results: Vec<(&str, anyhow::Result<()>)> = vec![
        ("tap", a.tap(215.0, 466.0).map(|_| ())),
        ("long_press", a.long_press(215.0, 466.0, 600).map(|_| ())),
        ("swipe", a.swipe(215.0, 700.0, 215.0, 300.0, 400).map(|_| ())),
        ("type", a.type_text("hello").map(|_| ())),
        ("key", a.key("enter")),
        ("scroll", a.scroll(3, 0)),
        ("home_screen", a.home_screen()),
    ];
    for (name, r) in results {
        let e = r.expect_err(name);
        let d = denial_of(&e);
        assert_eq!(d.zone, "z.all", "{name}");
        assert!(e.to_string().starts_with("guard_denied"), "{e}");
    }
    assert!(acting(&rig).is_empty(), "{:?}", acting(&rig));
    assert!(!rig.sent().iter().any(|l| l.starts_with("move") || l == "home"), "a refused action must not even move the pointer");
}

#[test]
fn need_confirm_is_a_refusal_because_no_confirmation_channel_exists() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let (g, _) = FakeGate::new(true, |_, _| Decision::NeedConfirm(Denial::new("needs_confirm", "z.c", "p", "ask a human")));
    a.set_gate(Box::new(g));
    let e = a.key("enter").unwrap_err();
    assert_eq!(denial_of(&e).code, "needs_confirm");
    assert!(acting(&rig).is_empty());
}

#[test]
fn an_allowing_gate_lets_actions_through_and_sees_pre_and_final_checks_with_the_observed_pointer() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let (g, seen) = FakeGate::new(true, |_, _| allow());
    a.set_gate(Box::new(g));
    a.tap(215.0, 466.0).unwrap();
    assert_eq!(rig.sent().last().unwrap(), "click left 60");
    let s = seen.lock().unwrap().clone();
    let phases: Vec<Phase> = s.iter().map(|x| x.1).collect();
    assert_eq!(phases, vec![Phase::Pre, Phase::Final]);
    assert!(matches!(s[0].0, GateAction::Tap { x, y, .. } if x == 215.0 && y == 466.0));
    let p = s[1].2.expect("the final check carries the observed pointer");
    assert!(p.dist(&Point::new(215.0, 466.0)) < 6.0, "{p:?}");
    assert!(s[1].3, "the final check carries a fresh frame");
}

#[test]
fn a_sampled_tap_in_a_forbidden_zone_is_denied_before_movement() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions_cfg(&rig, false, matched_motion(&rig), |c| {
        c.humanize.enabled = true;
        c.humanize.seed = Some(9);
    });
    let center = Point::new(215.0, 466.0);
    let radius = 20.0;
    let mut human = Humanizer::new(a.cfg.humanize.clone());
    let sampled = human.sample_tap_target(center.x, center.y, radius);
    let forbidden_radius = sampled.dist(&center) / 2.0;
    assert!(forbidden_radius > 0.0);
    let (g, seen) = FakeGate::new(true, move |action, _| match *action {
        GateAction::Tap { x, y, .. } if Point::new(x, y).dist(&sampled) < forbidden_radius => deny("z.sampled"),
        _ => allow(),
    });
    a.set_gate(Box::new(g));

    let before = rig.sent();
    let options = TapOptions { hit_radius: Some(radius), ..Default::default() };
    let err = a.tap_with(center.x, center.y, options).unwrap_err();
    assert_eq!(denial_of(&err).zone, "z.sampled");
    assert_eq!(rig.sent(), before);
    let checks = seen.lock().unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].1, Phase::Pre);
    assert!(matches!(checks[0].0, GateAction::Tap { x, y, .. } if Point::new(x, y) == sampled));
}

#[test]
fn a_sampled_tap_uses_the_same_clamped_target_for_both_gate_checks() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions_cfg(&rig, false, matched_motion(&rig), |c| {
        c.humanize.enabled = true;
        c.humanize.seed = Some(9);
    });
    let radius = 20.0;
    let mut human = Humanizer::new(a.cfg.humanize.clone());
    let offset = human.sample_tap_target(0.0, 0.0, radius);
    assert_ne!(offset.x, 0.0);
    assert_ne!(offset.y, 0.0);
    let screen = a.motion.cfg.screen;
    let x = if offset.x < 0.0 { 0.0 } else { screen.w };
    let y = screen.h / 2.0;
    let expected = Point::new(x, y + offset.y);
    let (g, seen) = FakeGate::new(true, |_, _| allow());
    a.set_gate(Box::new(g));

    let options = TapOptions { hit_radius: Some(radius), ..Default::default() };
    let report = a.tap_with(x, y, options).unwrap();
    assert_eq!(report.motion.target, expected);
    let checks = seen.lock().unwrap();
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].1, Phase::Pre);
    assert_eq!(checks[1].1, Phase::Final);
    for (action, _, _, _) in checks.iter() {
        assert!(matches!(*action, GateAction::Tap { x, y, .. } if Point::new(x, y) == expected));
    }
}

#[test]
fn tap_with_checks_foreground_before_validating_options() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.enable_foreground_guard();
    let before = rig.sent();
    let options = TapOptions { hit_radius: Some(f64::NAN), park: Some(Point::new(-1.0, 300.0)) };
    let err = a.tap_with(215.0, 466.0, options).unwrap_err();
    assert_eq!(denial_of(&err).code, "foreground_unverified");
    assert_eq!(rig.sent(), before);
}

#[test]
fn toctou_a_gate_that_changes_its_mind_between_pre_and_final_blocks_the_click() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    // The page "changes" (e.g. a banner or navigation) after the early check.
    let (g, _) = FakeGate::new(true, |_, ctx| if ctx.phase == Phase::Final { deny("page_changed") } else { allow() });
    a.set_gate(Box::new(g));
    let e = a.tap(215.0, 466.0).unwrap_err();
    assert_eq!(denial_of(&e).zone, "page_changed");
    assert!(acting(&rig).is_empty(), "no click may follow a failed last-moment check: {:?}", acting(&rig));
    // Same for swipe: nothing pressed, nothing to release.
    let e = a.swipe(215.0, 700.0, 215.0, 300.0, 400).unwrap_err();
    assert_eq!(denial_of(&e).zone, "page_changed");
    assert!(acting(&rig).is_empty());
}

#[test]
fn a_stale_frame_is_not_handed_to_the_gate_so_the_page_is_unknown() {
    // Frameless session: the gate gets no frame and decides fail-closed on its own.
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let (g, seen) = FakeGate::new(true, |_, ctx| if ctx.frame.is_none() { deny("page_unknown") } else { allow() });
    a.set_gate(Box::new(g));
    let e = a.key("enter").unwrap_err();
    assert_eq!(denial_of(&e).zone, "page_unknown");
    assert!(!seen.lock().unwrap()[0].3);
}

#[test]
fn guard_check_is_a_dry_run() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let (g, _) = FakeGate::new(true, |act, _| if matches!(act, GateAction::Key { combo } if combo == "enter") { deny("z.enter") } else { allow() });
    a.set_gate(Box::new(g));
    assert!(matches!(a.guard_check(&GateAction::Key { combo: "enter".into() }), Decision::Deny(_)));
    assert!(matches!(a.guard_check(&GateAction::Key { combo: "down".into() }), Decision::Allow { .. }));
    assert!(rig.sent().is_empty());
    // A dry run never mints a permit.
    assert_eq!(denial_of(&a.send_for_test("key down").unwrap_err()).code, "no_permit");
}

// ---- audit ----------------------------------------------------------------------------------

fn audit_lines(a: &Actions) -> Vec<serde_json::Value> {
    std::fs::read_to_string(a.state_dir().join("audit.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn denials_and_armed_allows_are_audited_and_unarmed_traffic_leaves_no_trace() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.key("down").unwrap();
    assert!(audit_lines(&a).is_empty(), "legacy, unarmed use writes nothing");
    let (g, _) = FakeGate::new(true, |act, _| if matches!(act, GateAction::Key { combo } if combo == "enter") { deny("z.enter") } else { allow() });
    a.set_gate(Box::new(g));
    a.key("down").unwrap();
    let _ = a.key("enter");
    let lines = audit_lines(&a);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["decision"], "allow");
    assert_eq!(lines[0]["action"], "key");
    assert_eq!(lines[1]["decision"], "deny");
    assert_eq!(lines[1]["zone"], "z.enter");
    assert_eq!(lines[1]["app"], "fake");
}

#[test]
fn the_state_dir_is_inside_the_given_config_dir_so_tests_never_touch_the_users_config() {
    let rig = Rig::new(1.0, 0.0);
    let a = actions(&rig, false, matched_motion(&rig));
    assert!(a.state_dir().starts_with(&a.config_dir), "{:?} vs {:?}", a.state_dir(), a.config_dir);
    assert_ne!(a.config_dir, crate::config::config_dir());
}
