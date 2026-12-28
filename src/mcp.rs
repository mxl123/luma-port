use crate::{video::Frame, Hub};
use anyhow::{ensure, Result};
use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    schemars::JsonSchema,
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    ErrorData, ServerHandler,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{sync::Arc, time::Instant};

type Reply = Result<CallToolResult, ErrorData>;

pub async fn serve(hub: Hub, port: u16, token: &str, ready: impl FnOnce(u16)) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let port = listener.local_addr()?.port();
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(64 * 1024)
        .with_allowed_hosts([format!("127.0.0.1:{port}"), format!("localhost:{port}")])
        .enforce_origin_validation();
    let api = Phone {
        hub,
        tool_router: Phone::tool_router(),
    };
    let service: StreamableHttpService<Phone, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(api.clone()), Default::default(), config);
    let router = axum::Router::new().route_service(&format!("/mcp/{token}"), service);
    ready(port);
    axum::serve(listener, router).await?;
    Ok(())
}

#[derive(Clone)]
struct Phone {
    hub: Hub,
    tool_router: ToolRouter<Self>,
}

macro_rules! params {
    ($t:ident { $($n:ident : $ty:ty),* }) => {
        #[derive(Deserialize,Serialize,JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct $t { $( $n: $ty, )* }
    }
}
params!(Point { x: f64, y: f64 });
params!(VerifyPointer { recover: Option<bool> });
params!(Tap { x:f64, y:f64, fast: Option<bool>, observe:Option<bool>, observe_region:Option<[f64;4]>, max_side:Option<u32> });
params!(Hold { x:f64, y:f64, ms: Option<u64> });
params!(Swipe { x1:f64, y1:f64, x2:f64, y2:f64, duration_ms:Option<u64> });
params!(Scroll { dy:i32, dx:Option<i32> });
params!(TypeText { text: String });
params!(Key { combo: String });
params!(Screenshot { max_side:Option<u32>, fresh:Option<bool> });
params!(Watch { timeout_ms:Option<u64>, settle_ms:Option<u64>, max_side:Option<u32> });
params!(ScreenSize {
    width: u32,
    height: u32
});

fn success(val: Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(val.to_string())])
}
fn fail(e: anyhow::Error) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))])
}

impl Phone {
    fn info(&self) -> Value {
        let (w, h) = self.hub.size();
        let stream = self.hub.video.info();
        let suggested = self.hub.video.latest().ok().and_then(|f| {
            let (fw, fh) = f.rgb.dimensions();
            self.hub.control.suggest_size(fw, fh)
        });
        json!({
            "width": w,
            "height": h,
            "paused": self.hub.control.paused(),
            "fast_taps_allowed": self.hub.control.mcp_estimates_allowed(),
            "input_latency_ms": crate::metrics::input_latency_ms(&self.hub.activity, &self.hub.control.timings),
            "coordinate_origin": "top-left",
            "stream": stream,
            "profiles": self.hub.control.profiles(),
            "presets": crate::control::PHONE_PRESETS,
            "suggested_size": suggested,
        })
    }
    fn finish(&self, name: &'static str, start: Instant, result: Result<CallToolResult>) -> Reply {
        self.hub
            .record(false, name, start.elapsed(), result.is_ok());
        Ok(result.unwrap_or_else(fail))
    }

    async fn picture(
        &self,
        f: Arc<Frame>,
        side: Option<u32>,
        extra: Value,
    ) -> Result<CallToolResult> {
        let size = self.hub.size();
        let side = side.unwrap_or(1024);
        let epoch = f.epoch;
        let mut shot = if let Some(cached) = f.screenshot_cached(size, side) {
            cached
        } else {
            let permit = self
                .hub
                .encoders
                .clone()
                .try_acquire_owned()
                .map_err(|_| anyhow::anyhow!("screenshot busy, retry shortly"))?;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                f.screenshot(size, side)
            })
            .await??
        };
        ensure!(
            self.hub.video.latest()?.epoch == epoch && self.hub.size() == size,
            "mirror session changed"
        );
        if !extra.is_null() {
            shot.meta["result"] = extra;
        }
        Ok(CallToolResult::success(vec![
            ContentBlock::image(shot.data, "image/jpeg"),
            ContentBlock::text(shot.meta.to_string()),
        ]))
    }

    async fn action(&self, name: &'static str, args: Value) -> Reply {
        let start = Instant::now();
        let ctrl = self.hub.control.clone();
        let epoch = ctrl.input_epoch();
        let result = tokio::task::spawn_blocking(move || ctrl.call_at(name, &args, epoch))
            .await
            .map_err(anyhow::Error::from)
            .and_then(|v| v);
        let ok = result
            .as_ref()
            .is_ok_and(|v| name != "verify_pointer" || v["verified"] == true);
        self.hub.record(false, name, start.elapsed(), ok);
        Ok(result.map(success).unwrap_or_else(fail))
    }

    async fn observe_tap(&self, p: Tap) -> Result<CallToolResult> {
        let observe = p.observe != Some(false)
            && (p.observe == Some(true) || p.observe_region.is_some() || p.max_side.is_some());
        ensure!(
            observe || (p.observe_region.is_none() && p.max_side.is_none()),
            "observe_region and max_side require observation"
        );
        ensure!(
            (128..=2160).contains(&p.max_side.unwrap_or(1024)),
            "max_side must be 128..2160"
        );
        let ctrl = self.hub.control.clone();
        let epoch = ctrl.input_epoch();
        let size = self.hub.size();
        let video = self.hub.video.clone();
        let prior = video.latest()?;
        let region = p
            .observe_region
            .map(|r| crate::video::Region::new(&prior, size, r))
            .transpose()?;
        let (val, before) = tokio::task::spawn_blocking(move || {
            ctrl.tap_observed(epoch, (p.x, p.y), size, video, prior, p.fast == Some(true))
        })
        .await??;

        if !observe {
            return Ok(success(val));
        }
        // An acknowledged click must never be reported as a failed input if
        // observation or encoding fails. It must not be repeated automatically.
        let wait = Instant::now();
        let after = async {
            let (changed, frame) = match region {
                Some(r) => self.hub.video.region_change(before, r).await?,
                None => self.hub.video.change(850, 80, Some(before)).await?,
            };
            ensure!(size == self.hub.size(), "mapping changed after tap");
            self.picture(
                frame,
                p.max_side,
                json!({
                    "action": val, "changed": changed, "observe_ms":wait.elapsed().as_millis()
                }),
            )
            .await
        }
        .await;
        Ok(after
            .unwrap_or_else(|e| success(json!({"action":val,"observation_error":e.to_string()}))))
    }

    async fn watch(&self, p: Watch, picture: bool) -> Reply {
        let start = Instant::now();
        let result = async {
            let timeout = p.timeout_ms.unwrap_or(3000);
            let (changed, f) = self
                .hub
                .video
                .change(timeout, p.settle_ms.unwrap_or(120.min(timeout)), None)
                .await?;
            let val =
                json!({"changed":changed,"seq":f.seq,"elapsed_ms":start.elapsed().as_millis()});
            if picture {
                self.picture(f, p.max_side, val).await
            } else {
                Ok(success(val))
            }
        }
        .await;
        self.finish(
            if picture {
                "observe_change"
            } else {
                "wait_change"
            },
            start,
            result,
        )
    }
}

#[tool_router]
impl Phone {
    #[tool(
        description = "Query ESP32 HID connection, calibration, transport and the latest pointer_check for this session. Does not move the pointer."
    )]
    async fn status(&self) -> Reply {
        self.action("status", json!({})).await
    }

    #[tool(
        description = "Get portrait coordinate size, profiles, presets, mirror status and input_latency_ms. Timings separate desktop gestures, MCP taps (including optional observation), and board movement/click replies. Works even when disconnected."
    )]
    async fn screen_info(&self) -> Reply {
        self.finish("screen_info", Instant::now(), Ok(success(self.info())))
    }

    #[tool(
        description = "Switch portrait coordinate size (width, height in points, 100..=4096) and load its per-resolution calibration profile without disconnecting the board."
    )]
    async fn set_screen_size(&self, Parameters(p): Parameters<ScreenSize>) -> Reply {
        let start = Instant::now();
        let hub = self.hub.clone();
        let result = async move {
            let val = tokio::task::spawn_blocking(move || {
                let status = hub.control.set_screen_size(p.width, p.height)?;
                Ok::<Value, anyhow::Error>(status)
            })
            .await??;
            Ok(success(val))
        }
        .await;
        self.finish("set_screen_size", start, result)
    }

    #[tool(
        description = "Get mirror connection, frame sequence, size, frame age and measured FPS."
    )]
    async fn stream_status(&self) -> Reply {
        self.finish(
            "stream_status",
            Instant::now(),
            Ok(success(self.hub.video.info())),
        )
    }

    #[tool(
        description = "Get latest JPEG and coordinate mapping. max_side defaults to 1024 (128..2160). fresh rejects frames over 1.5 seconds old."
    )]
    async fn screenshot(&self, Parameters(p): Parameters<Screenshot>) -> Reply {
        let start = Instant::now();
        let result = async {
            let f = self.hub.video.latest()?;
            ensure!(
                !p.fresh.unwrap_or(false) || f.at.elapsed().as_millis() <= 1500,
                "no recent frame"
            );
            self.picture(f, p.max_side, Value::Null).await
        }
        .await;
        self.finish("screenshot", start, result)
    }

    #[tool(
        description = "Tap mapped x,y once with visual correction. Use fast=true only for large, low-risk targets when screen_info.fast_taps_allowed is true. Estimates can drift. Set observe=true for a screenshot, optionally max_side=128..2160 (default 1024). For the first visible result, supply observe_region=[x,y,width,height] in portrait points around the expected change, away from the pointer. Check changed and the JPEG. Do not repeat if observation fails."
    )]
    async fn tap(&self, Parameters(p): Parameters<Tap>) -> Reply {
        if p.observe_region.is_some()
            || p.max_side.is_some()
            || p.observe == Some(true)
            || p.fast == Some(true)
        {
            let start = Instant::now();
            let result = self.observe_tap(p).await;
            self.finish("tap", start, result)
        } else {
            self.action("tap", json!({"x":p.x,"y":p.y})).await
        }
    }

    #[tool(description = "Move the pointer to x,y without clicking.")]
    async fn move_to(&self, Parameters(p): Parameters<Point>) -> Reply {
        self.action("move_to", json!(p)).await
    }

    #[tool(
        description = "Move the pointer without clicking and verify its position in the mirror. Use a safe portrait screen with a visible red pointer. Set recover=true to allow one recalibration and recheck if needed (default false). Inspect verified and outcome before further input."
    )]
    async fn verify_pointer(&self, Parameters(p): Parameters<VerifyPointer>) -> Reply {
        self.action(
            "verify_pointer",
            json!({"recover":p.recover.unwrap_or(false)}),
        )
        .await
    }

    #[tool(description = "Press at x,y for 1–2000 milliseconds (ms defaults to 800).")]
    async fn long_press(&self, Parameters(p): Parameters<Hold>) -> Reply {
        self.action("long_press", json!(p)).await
    }

    #[tool(description = "Drag from x1,y1 to x2,y2. Optional duration_ms.")]
    async fn swipe(&self, Parameters(p): Parameters<Swipe>) -> Reply {
        self.action("swipe", json!(p)).await
    }

    #[tool(description = "Scroll wheel steps. Positive dy scrolls down.")]
    async fn scroll(&self, Parameters(p): Parameters<Scroll>) -> Reply {
        self.action("scroll", json!(p)).await
    }

    #[tool(
        name = "type",
        description = "Type into a focused text field. English keyboard accepts ASCII with Tab and newline. Windows Chinese OCR requires the iPhone Simplified Chinese Full Pinyin keyboard and a confirmed portrait mirror. Start with a Han character, up to 128 characters including digits, spaces and common Chinese punctuation. Matches numbered candidates and verifies the resulting Han text. On failure inspect the field and any pending composition before retrying."
    )]
    async fn type_text(&self, Parameters(p): Parameters<TypeText>) -> Reply {
        self.action("type", json!(p)).await
    }

    #[tool(
        description = "Send a key or combination such as enter, esc, backspace, ctrl+space or cmd+h."
    )]
    async fn key(&self, Parameters(p): Parameters<Key>) -> Reply {
        self.action("key", json!(p)).await
    }

    #[tool(description = "Go to the iPhone Home Screen.")]
    async fn home_screen(&self) -> Reply {
        self.action("home_screen", json!({})).await
    }

    #[tool(
        description = "Park pointer at the top left to restore a known origin without clicking."
    )]
    async fn pointer_home(&self) -> Reply {
        self.action("pointer_home", json!({})).await
    }

    #[tool(
        description = "Wait for a visible screen change from now. timeout_ms 1..15000, settle_ms defaults to 120."
    )]
    async fn wait_change(&self, Parameters(p): Parameters<Watch>) -> Reply {
        self.watch(p, false).await
    }

    #[tool(
        description = "Wait for a visible change from now and return the resulting JPEG even on timeout."
    )]
    async fn observe_change(&self, Parameters(p): Parameters<Watch>) -> Reply {
        self.watch(p, true).await
    }

    #[tool(description = "Block new HID actions until manually resumed in the LumaPort window.")]
    async fn safety_hold(&self) -> Reply {
        self.hub.control.set_paused(true);
        self.finish(
            "safety_hold",
            Instant::now(),
            Ok(success(json!({"paused":true}))),
        )
    }

    #[tool(description = "Check if phone input is paused.")]
    async fn safety_status(&self) -> Reply {
        self.finish(
            "safety_status",
            Instant::now(),
            Ok(success(json!({"paused":self.hub.control.paused()}))),
        )
    }
}

#[test]
fn screen_info_keeps_input_timings_separate_from_polling_and_private_data() {
    use std::time::Duration;
    let dir = std::env::temp_dir().join(crate::settings::secret());
    let phone = Phone {
        hub: Hub::new(dir, (414, 736)),
        tool_router: Phone::tool_router(),
    };
    let hub = &phone.hub;
    hub.record(true, "pointer", Duration::from_millis(250), true);
    hub.record(false, "tap", Duration::from_millis(180), true);
    hub.record(false, "tap", Duration::from_secs(2), false);
    hub.record(true, "private", Duration::from_secs(1), true);
    hub.control
        .timings
        .record(true, "move", Duration::from_millis(42), true);
    for _ in 0..70 {
        hub.record(false, "screen_info", Duration::ZERO, true);
        hub.control
            .timings
            .record(true, "status", Duration::ZERO, true);
    }
    assert_eq!(
        phone.info()["input_latency_ms"],
        json!({
            "desktop_pointer":{"samples":1,"failed":0,"p50_ms":250.,"p95_ms":250.},
            "mcp_tap":{"samples":1,"failed":1,"p50_ms":180.,"p95_ms":180.},
            "board_move":{"samples":1,"failed":0,"p50_ms":42.,"p95_ms":42.},
            "board_click":{"samples":0,"failed":0,"p50_ms":null,"p95_ms":null}
        })
    );
}

#[tool_handler(router=self.tool_router)]
impl ServerHandler for Phone {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("lumaport",env!("CARGO_PKG_VERSION")))
            .with_instructions("Controls a real iPhone. Inspect screenshot before acting. Map image_content_xywh to mapping_wh from the top left, using portrait coordinates. Send one action at a time. Check the result before continuing. Avoid retries after ambiguous device errors. Use tap with observe=true to see the result in one request. Pausing blocks new inputs until a person resumes in LumaPort.")
    }
}
