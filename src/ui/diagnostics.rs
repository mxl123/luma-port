//! Operator-initiated, local-only performance diagnostics. The export uses
//! timings and known enums. Never serialize settings, endpoints or a frame.
use super::*;
use crate::{
    metrics::{distribution, input_latency_ms},
    video::Frame as VideoFrame,
};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct PreviewWindow {
    epoch: Option<u64>,
    last: u64,
    samples: VecDeque<(Duration, Duration, u64)>,
}

impl PreviewWindow {
    pub(super) fn shows(&self, epoch: u64) -> bool {
        self.epoch == Some(epoch)
    }

    pub(super) fn register(&mut self, frame: &VideoFrame) {
        let skipped = if self.epoch == Some(frame.epoch) {
            frame.seq.saturating_sub(self.last + 1)
        } else {
            self.samples.clear();
            self.epoch = Some(frame.epoch);
            0
        };
        self.last = frame.seq;
        if self.samples.len() == 120 {
            self.samples.pop_front();
        }
        self.samples
            .push_back((frame.decode, frame.at.elapsed(), skipped));
    }

    fn report(&self) -> Value {
        json!({
            "decode": distribution(self.samples.iter().map(|s|s.0)),
            "publish_to_ui": distribution(self.samples.iter().map(|s|s.1)),
            "superseded_frames": self.samples.iter().map(|s|s.2).sum::<u64>()
        })
    }
}

impl Desktop {
    fn board_link(&self) -> &'static str {
        match self.device.as_ref().and_then(|v| v["endpoint"].as_str()) {
            Some(s) if s.starts_with("serial:") => "usb",
            Some(s) if s.starts_with("tcp:") => "wifi",
            _ if self.device.is_some() => "connected",
            _ if self.prefs.reconnect.is_some() => "reconnecting",
            _ => "disconnected",
        }
    }

    fn phone_route(&self) -> &'static str {
        match self.device.as_ref().and_then(|v| v["route"].as_str()) {
            Some("ble") => "ble",
            Some("usb") => "usb",
            Some(_) => "none",
            None => "disconnected",
        }
    }

    fn mirror_state(&self) -> &'static str {
        match self.hub.video.preview() {
            (None, _) => "disconnected",
            (Some(_), true) => "unconfirmed",
            (Some(_), false) => "connected",
        }
    }

    pub(super) fn report(&self) -> Value {
        json!({
            "version":env!("CARGO_PKG_VERSION"),
            "os":std::env::consts::OS,
            "arch":std::env::consts::ARCH,
            "renderer":self.renderer,
            "quality":self.display.mode(),
            "next_long_side":self.display.tier().spec().0,
            "stream":self.hub.video.info(),
            "preview":self.preview_window.report(),
            "board_link":self.board_link(),
            "route":self.phone_route(),
            "mirror":self.mirror_state(),
            "paused":self.hub.control.paused(),
            "calibrated":self.device.as_ref().is_some_and(|v|v["calibrated"]==true),
            "screen":self.hub.size(),
            "board_send_to_reply":self.hub.control.timings.report(true),
            "desktop":self.hub.activity.report(true),
            "mcp":self.hub.activity.report(false)
        })
    }

    pub(super) fn diagnostics(&mut self, ctx: &Context) {
        self.cancel_pointer();
        let id = Id::new("diagnostics");
        let card = Frame::popup(&ctx.style())
            .inner_margin(20)
            .corner_radius(14);
        let response = Modal::new(id)
            .frame(card)
            .area(Modal::default_area(id).fade_in(false))
            .show(ctx, |ui| self.diagnostics_card(ui));
        if response.should_close() {
            self.show_diagnostics = false;
        }
    }

    fn diagnostics_card(&mut self, ui: &mut Ui) {
        let t = self.labels();
        ui.set_width(374.);
        ui.spacing_mut().item_spacing.y = 9.;
        section(
            ui,
            Icon::Clock,
            t.diagnostics,
            concat!("v", env!("CARGO_PKG_VERSION")),
            false,
        );
        let max_body = (ui.ctx().content_rect().height() - 152.).max(130.);
        ScrollArea::vertical()
            .id_salt("diagnostic_body")
            .max_height(max_body)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                self.diagnostics_body(ui);
            });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.task.is_none() && self.device.is_some(),
                    Button::new(t.check_connection),
                )
                .on_hover_text(t.read_only)
                .clicked()
            {
                self.action("status", json!({}));
            }
            if ui.button(t.copy_report).clicked() {
                ui.ctx()
                    .copy_text(serde_json::to_string_pretty(&self.report()).unwrap());
                self.toast(msg::REPORT_COPIED);
                ui.close();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(t.close).clicked() {
                    ui.close();
                }
            });
        });
    }

    fn diagnostics_body(&mut self, ui: &mut Ui) {
        let t = self.labels();
        let c = colors(ui);
        let board = match self.board_link() {
            _ if self.task == Some(Task::Status) => t.checking,
            "usb" => t.usb_connected,
            "wifi" => t.wifi_connected,
            "connected" => t.connected,
            "reconnecting" => t.reconnecting,
            _ => t.disconnected,
        };
        let phone = match self.phone_route() {
            "ble" => t.ble_route,
            "usb" => t.usb_route,
            "none" => t.waiting_phone,
            _ => t.disconnected,
        };
        let stream = match self.mirror_state() {
            "unconfirmed" => t.unconfirmed,
            "connected" => t.mirroring,
            _ => t.disconnected,
        };
        let pointer = if self.hub.control.paused() {
            t.input_paused
        } else if self.device.is_none() {
            t.unchecked
        } else if self
            .device
            .as_ref()
            .is_some_and(|d| d["calibrated"] == true)
        {
            t.saved_calibration
        } else {
            t.uncalibrated
        };
        Grid::new("connection_state")
            .min_col_width(100.)
            .spacing(vec2(10., 6.))
            .show(ui, |ui| {
                for (name, state) in [
                    (t.board_link, board),
                    (t.phone_input, phone),
                    (t.screen_mirroring, stream),
                    (t.pointer_calibration, pointer),
                ] {
                    ui.colored_label(c.secondary, name);
                    ui.label(state);
                    ui.end_row();
                }
            });
        if self.phone_route() == "none" {
            note(ui, t.connect_bluetooth);
        } else if self.device.is_some() {
            note(ui, t.check_phone);
            self.pointer_verification(ui);
        }
        rule(ui);
        if let Ok(frame) = self.hub.video.latest() {
            ui.label(format!(
                "{} × {}     ·     {}",
                frame.rgb.width(),
                frame.rgb.height(),
                if frame.at.elapsed().as_secs() > 1 {
                    t.still.to_owned()
                } else if frame.fps < 0.1 {
                    t.sampling.to_owned()
                } else {
                    format!("{:.1} fps", frame.fps)
                }
            ));
            note(ui, t.frame_gap(frame.max_gap_ms));
        } else {
            note(ui, t.timings_hint);
        }
        let preview = self.preview_window.report();
        let timings = &self.hub.control.timings;
        let input = input_latency_ms(&self.hub.activity, timings);
        let status = timings.stats(true, "status");
        rule(ui);
        Grid::new("time_rows")
            .min_col_width(74.)
            .spacing(vec2(10., 7.))
            .show(ui, |ui| {
                for text in [t.local_time, t.median, "P95", t.samples] {
                    ui.colored_label(c.secondary, text);
                }
                ui.end_row();
                for (title, item) in [
                    (t.local_gesture, &input["desktop_pointer"]),
                    (t.mcp_tap, &input["mcp_tap"]),
                    (t.move_ack, &input["board_move"]),
                    (t.click_ack, &input["board_click"]),
                    (t.status, &status),
                    (t.video_decode, &preview["decode"]),
                    (t.preview, &preview["publish_to_ui"]),
                ] {
                    ui.label(title);
                    for p in ["p50_ms", "p95_ms"] {
                        if let Some(ms) = item[p].as_f64() {
                            ui.label(format!("{ms:.1} ms"));
                        } else {
                            ui.colored_label(c.secondary, "—");
                        }
                    }
                    ui.label(item["samples"].as_u64().unwrap_or(0).to_string());
                    ui.end_row();
                }
            });
        rule(ui);
        note(ui, t.timings_help);
        note(ui, t.report_help);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_distinguishes_board_phone_and_confirmed_mirror() {
        let ctx = Context::default();
        let dir = std::env::temp_dir().join(format!("lumaport-health-{}", secret()));
        let prefs = Settings::create(&dir);
        let mut app = Desktop::with_settings(&ctx, dir, prefs, None);
        assert_eq!(app.report()["board_link"], "disconnected");
        app.device = Some(json!({"route":"none","endpoint":"serial:private","ble":"advertising"}));
        assert_eq!(app.report()["board_link"], "usb");
        assert_eq!(app.report()["route"], "none");
        app.hub.video.reset(true);
        app.hub.video.publish(180, 320, vec![16; 180 * 320 * 3]);
        assert_eq!(app.report()["mirror"], "unconfirmed");
        let epoch = app.hub.video.preview().0.unwrap().epoch;
        assert!(app.hub.video.confirm(epoch));
        app.device = Some(json!({"route":"ble","endpoint":"tcp:private","calibrated":true}));
        let report = app.report();
        assert_eq!(report["board_link"], "wifi");
        assert_eq!(report["route"], "ble");
        assert_eq!(report["mirror"], "connected");
        assert!(!report.to_string().contains("private"));
        app.hub.video.stop();
        assert_eq!(app.report()["mirror"], "disconnected");
    }

    #[test]
    fn report_uses_known_fields_and_never_copies_private_values() {
        let ctx = Context::default();
        let dir = std::env::temp_dir().join(format!("lumaport-diag-{}", secret()));
        let mut settings = Settings::create(&dir);
        settings.board_key = "private_key".into();
        settings.address = "private_server".into();
        settings.mcp_key = "private_mcp".into();
        settings.pin = "private_pin".into();
        let mut app = Desktop::with_settings(&ctx, dir, settings, None);
        app.device = Some(json!({"route":"ble","endpoint":"private_address","ble":"private_ble"}));
        app.board.ssid = "private_network".into();
        app.typing = "private_text".into();
        app.error = Some("private_error".into());
        app.hub
            .control
            .timings
            .record(true, "keyboard", Duration::from_millis(28), true);
        app.hub
            .activity
            .record(false, "tap", Duration::from_millis(114), true);
        app.hub.video.publish(180, 320, vec![90; 180 * 320 * 3]);
        app.preview_window
            .register(&app.hub.video.latest().unwrap());
        let report = app.report();
        assert!(!report.to_string().contains("private"));
        assert_eq!(report["board_send_to_reply"]["keyboard"]["p50_ms"], 28.);
        assert_eq!(report["mcp"]["tap"]["p95_ms"], 114.);
        assert_eq!(report["preview"]["decode"]["samples"], 1);
    }
}
