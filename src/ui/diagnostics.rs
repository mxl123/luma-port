//! Operator-initiated, local-only performance diagnostics. The export uses
//! timings and known enums. Never serialize settings, endpoints or a frame.
use super::*;
use crate::{metrics::distribution, video::Frame as VideoFrame};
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
    pub(super) fn report(&self) -> Value {
        let route = match self.device.as_ref().and_then(|v| v["route"].as_str()) {
            Some("ble") => "ble",
            Some("usb") => "usb",
            Some(_) => "none",
            None => "disconnected",
        };
        json!({
            "version":env!("CARGO_PKG_VERSION"),
            "os":std::env::consts::OS,
            "arch":std::env::consts::ARCH,
            "renderer":self.renderer,
            "quality":self.display.mode(),
            "next_long_side":self.display.tier().spec().0,
            "stream":self.hub.video.info(),
            "preview":self.preview_window.report(),
            "route":route,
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
        ui.set_width(374.);
        ui.spacing_mut().item_spacing.y = 9.;
        section(
            ui,
            Icon::Clock,
            "连接诊断",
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
            if ui.button("复制诊断数据").clicked() {
                ui.ctx()
                    .copy_text(serde_json::to_string_pretty(&self.report()).unwrap());
                self.toast("已复制诊断数据");
                ui.close();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("关闭").clicked() {
                    ui.close();
                }
            });
        });
    }

    fn diagnostics_body(&self, ui: &mut Ui) {
        let c = colors(ui);
        if let Ok(frame) = self.hub.video.latest() {
            ui.label(format!(
                "{} × {}     ·     {}",
                frame.rgb.width(),
                frame.rgb.height(),
                if frame.at.elapsed().as_secs() > 1 {
                    "画面静止".to_owned()
                } else if frame.fps < 0.1 {
                    "采样中".to_owned()
                } else {
                    format!("{:.1} fps", frame.fps)
                }
            ));
            note(
                ui,
                format!(
                    "上一秒最大帧间隔 {} ms。静止画面可能暂停送帧。",
                    frame.max_gap_ms
                ),
            );
        } else {
            note(ui, "投屏后显示解码与预览耗时。");
        }
        let preview = self.preview_window.report();
        let commands = self.hub.control.timings.report(true);
        rule(ui);
        Grid::new("time_rows")
            .min_col_width(74.)
            .spacing(vec2(10., 7.))
            .show(ui, |ui| {
                for text in ["本机耗时", "中位数", "P95", "样本数"] {
                    ui.colored_label(c.secondary, text);
                }
                ui.end_row();
                for (title, item) in [
                    ("视频解码", &preview["decode"]),
                    ("预览准备", &preview["publish_to_ui"]),
                    ("鼠标移动", &commands["move"]),
                    ("单击应答", &commands["click"]),
                    ("连接检查", &commands["status"]),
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
        note(
            ui,
            "预览准备从解码完成计至界面提交纹理。控制板耗时含固件执行与应答，均不含手机显示延迟。",
        );
        note(
            ui,
            "仅统计最近 120 帧和各 64 条指令与操作。复制内容不含地址、密钥、输入内容或画面。",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
