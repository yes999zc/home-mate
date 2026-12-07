//! Milestone M5 integration tests:
//! - End-to-end `AppState` + real loopback TCP gateway + real loopback mock VLM + `camera_look` tool
//! - SQLite `messages` & `trace_events` non-persistence of raw JPEG / `image_b64` / `data:image/`
//! - Per-device capability gating across system prompt, `tool_specs`, and `call_advertised`
//! - Vision config backup/export/import roundtrip & SSRF rejection

use axum::extract::ConnectInfo;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use futures::StreamExt;
use hm_core::agent::prompt::Delivery;
use hm_core::agent::{run_turn_authorized, run_turn_with_scope_and_wake, AgentEvent};
use hm_core::api::{
    apply_config_import, build_config_document, router, AppState, ConfigImportBody,
};
use hm_core::config::{VisionConfig, VISION_API_KEY_SECRET};
use hm_core::gateway::{CoreFrame, GatewayFrame, HelloDevice, CAMERA_CAPABILITY};
use hm_core::llm::{
    Finish, LlmClient, LlmError, LlmEvent, LlmStream, ToolSpec, WireMessage, WireToolCall,
};
use hm_core::store::Store;
use hm_core::task::CancellationScope;
use hm_core::tool::camera::VISION_NO_DEVICE;
use hm_core::tool::mocks::MockInject;
use hm_core::tool::{ToolCtx, ToolStatus};
use hm_core::working_memory::ScopeContext;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

static VISION_ENV_LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "hm-m5-cam-{tag}-{}-{}",
            std::process::id(),
            hm_core::id::next("D")
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_baseline_jpeg(width: u16, height: u16, extra_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + extra_bytes);
    out.extend_from_slice(&[0xFF, 0xD8]);
    out.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x0A, b'J', b'F', b'I', b'F', 0, 1, 1, 0]);
    out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 8]);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&[1, 1, 0x11, 0]);
    out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0]);
    out.resize(out.len() + extra_bytes, 0x55);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

async fn connect_mock_gateway(
    addr: std::net::SocketAddr,
    device_id: &str,
    caps: Vec<&str>,
) -> (
    BufReader<tokio::net::tcp::OwnedReadHalf>,
    tokio::net::tcp::OwnedWriteHalf,
) {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (rd, mut wr) = stream.into_split();
    let mut reader = BufReader::new(rd);

    let hello = GatewayFrame::Hello {
        protocol: hm_core::DEVICE_PROTOCOL_VERSION,
        min_protocol: hm_core::DEVICE_PROTOCOL_VERSION,
        supported_versions: vec![hm_core::DEVICE_PROTOCOL_VERSION],
        gateway: format!("gw-{device_id}"),
        gateway_version: "0.1.0".into(),
        devices: vec![HelloDevice {
            stable_id: device_id.into(),
            model: "esp32s3-box".into(),
            firmware: Some("0.1.0".into()),
            capabilities: caps.into_iter().map(String::from).collect(),
            audio_profile: "esp32s3-box-24k".into(),
            wifi_ssid: None,
            default_kws_threshold: None,
            default_kws_score: None,
        }],
        aec_tail_ms: None,
        profile_version: None,
        auth_token: None,
    };
    let mut line = serde_json::to_string(&hello).unwrap();
    line.push('\n');
    wr.write_all(line.as_bytes()).await.unwrap();

    let mut ack = String::new();
    reader.read_line(&mut ack).await.unwrap();
    assert!(ack.contains("hello_ack"), "expected hello_ack, got: {ack}");
    let mut ts = String::new();
    reader.read_line(&mut ts).await.unwrap();
    assert!(ts.contains("time_set"), "expected time_set, got: {ts}");
    (reader, wr)
}

async fn spawn_mock_vlm(
    answer_text: &str,
) -> (String, Arc<AtomicUsize>, Arc<Mutex<Option<Value>>>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let last_body = Arc::new(Mutex::new(None));
    let answer = answer_text.to_string();
    let hits_c = hits.clone();
    let body_c = last_body.clone();

    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let hits_c = hits_c.clone();
            let body_c = body_c.clone();
            let answer = answer.clone();
            async move {
                hits_c.fetch_add(1, Ordering::SeqCst);
                *body_c.lock().unwrap() = Some(body);
                (
                    StatusCode::OK,
                    Json(json!({
                        "choices": [{ "message": { "content": answer } }]
                    })),
                )
                    .into_response()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (
        format!("http://127.0.0.1:{}/v1", addr.port()),
        hits,
        last_body,
    )
}

struct InspectingLlm {
    recorded_prompts: Mutex<Vec<String>>,
    recorded_tools: Mutex<Vec<Vec<String>>>,
    call_count: AtomicUsize,
    invoke_wire_name: Mutex<Option<(String, String)>>,
    final_answer: String,
}

impl InspectingLlm {
    fn new(invoke_wire_name: Option<(String, String)>, final_answer: &str) -> Self {
        Self {
            recorded_prompts: Mutex::new(Vec::new()),
            recorded_tools: Mutex::new(Vec::new()),
            call_count: AtomicUsize::new(0),
            invoke_wire_name: Mutex::new(invoke_wire_name),
            final_answer: final_answer.to_string(),
        }
    }
}

#[async_trait::async_trait]
impl LlmClient for InspectingLlm {
    async fn chat_stream(
        &self,
        _model: &str,
        messages: Vec<WireMessage>,
        tools: &[ToolSpec],
    ) -> Result<LlmStream, LlmError> {
        if let Some(sys) = messages.first().and_then(|m| m.content.as_ref()) {
            self.recorded_prompts.lock().unwrap().push(sys.clone());
        }
        self.recorded_tools.lock().unwrap().push(
            tools
                .iter()
                .map(|t| t.canonical_name.clone())
                .collect::<Vec<_>>(),
        );

        let n = self.call_count.fetch_add(1, Ordering::SeqCst);
        let event = if n == 0 {
            if let Some((wire_override, args_json)) = self.invoke_wire_name.lock().unwrap().clone()
            {
                let wire = if wire_override == "AUTO_CAMERA_LOOK" {
                    tools
                        .iter()
                        .find(|t| t.canonical_name == "camera_look")
                        .expect("camera_look must be in advertised tool_specs")
                        .name
                        .clone()
                } else {
                    wire_override
                };
                LlmEvent::End {
                    finish: Finish::ToolCalls,
                    content: String::new(),
                    tool_calls: vec![WireToolCall {
                        id: "call_cam_1".into(),
                        name: wire,
                        arguments: args_json,
                    }],
                }
            } else {
                LlmEvent::End {
                    finish: Finish::Stop,
                    content: self.final_answer.clone(),
                    tool_calls: vec![],
                }
            }
        } else {
            LlmEvent::End {
                finish: Finish::Stop,
                content: self.final_answer.clone(),
                tool_calls: vec![],
            }
        };
        Ok(Box::pin(futures::stream::iter([event])))
    }
}

async fn run_device_turn(
    state: &Arc<AppState>,
    llm: Arc<InspectingLlm>,
    device_id: Option<&str>,
    text: &str,
) -> Vec<AgentEvent> {
    let mut env = (*state.agent_env().unwrap()).clone();
    env.llm = llm;
    let env = Arc::new(env);
    let cancel = Arc::new(CancellationScope::default());
    let scope = ScopeContext {
        device_id: device_id.map(str::to_string),
        ..Default::default()
    };
    let mut stream = Box::pin(run_turn_with_scope_and_wake(
        env,
        None,
        text.to_string(),
        "test".into(),
        Delivery::Text,
        cancel,
        scope,
        None,
        false,
    ));
    let mut events = Vec::new();
    while let Some(ev) = stream.next().await {
        events.push(ev);
    }
    events
}

#[tokio::test]
async fn camera_look_end_to_end_and_zero_image_persistence() {
    let dir = TempDir::new("e2e");
    let store = Arc::new(Store::open(&dir.0.join("hm.db")).unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::with_overrides(
        store.clone(),
        dir.0.clone(),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );

    let (vlm_url, vlm_hits, vlm_last_body) = spawn_mock_vlm("客厅茶几上放着一台笔记本电脑。").await;
    state
        .config
        .save_vision(
            VisionConfig {
                enabled: true,
                base_url: vlm_url,
                model: "qwen2.5-vl".into(),
                timeout_secs: 10,
                thinking: "disabled".into(),
            },
            Some("sk-vlm-e2e"),
            "test",
        )
        .unwrap();

    // Start real gateway TCP listener and attach a camera-capable device.
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    let hub = state.hub.clone();
    tokio::spawn(async move {
        if let Ok((stream, peer)) = gw_listener.accept().await {
            let _ = hub.serve_connection_from(stream, Some(peer)).await;
        }
    });
    let (mut gw_rd, mut gw_wr) =
        connect_mock_gateway(gw_addr, "esp32-desk", vec![CAMERA_CAPABILITY]).await;

    let jpg = make_baseline_jpeg(640, 480, 128);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
    let b64_srv = b64.clone();
    let gw_responder = tokio::spawn(async move {
        let task_id = loop {
            let mut line = String::new();
            let n = gw_rd.read_line(&mut line).await.unwrap();
            assert!(n > 0, "gateway socket closed before CameraCapture");
            let frame: CoreFrame = serde_json::from_str(&line).unwrap();
            if let CoreFrame::CameraCapture {
                task_id,
                device,
                max_width,
                quality,
            } = frame
            {
                assert_eq!(device, "esp32-desk");
                assert_eq!(max_width, 640);
                assert_eq!(quality, 12);
                break task_id;
            }
        };
        let reply = GatewayFrame::CameraFrame {
            task_id,
            device: "esp32-desk".into(),
            format: "jpeg".into(),
            width: 640,
            height: 480,
            image_b64: Some(b64_srv),
            error: None,
            ts_ms: 9999,
        };
        let mut wire = serde_json::to_string(&reply).unwrap();
        wire.push('\n');
        gw_wr.write_all(wire.as_bytes()).await.unwrap();
        (gw_rd, gw_wr)
    });

    let llm = Arc::new(InspectingLlm::new(
        Some((
            "AUTO_CAMERA_LOOK".into(),
            json!({ "question": "茶几上有什么？" }).to_string(),
        )),
        "客厅茶几上放着一台笔记本电脑。",
    ));
    let events = run_device_turn(&state, llm.clone(), Some("esp32-desk"), "帮我看看茶几").await;

    let (_gw_rd, _gw_wr) = gw_responder.await.unwrap();
    assert_eq!(vlm_hits.load(Ordering::SeqCst), 1);

    let sent_vlm = vlm_last_body.lock().unwrap().clone().unwrap();
    assert_eq!(
        sent_vlm["messages"][1]["content"][1]["image_url"]["url"],
        format!("data:image/jpeg;base64,{b64}")
    );

    let answer = events.iter().find_map(|e| match e {
        AgentEvent::Answer { text } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(answer.as_deref(), Some("客厅茶几上放着一台笔记本电脑。"));

    // Prompt and tool_specs included camera_look.
    let prompts = llm.recorded_prompts.lock().unwrap();
    assert!(prompts[0].contains("camera_look"));
    let specs = llm.recorded_tools.lock().unwrap();
    assert!(specs[0].iter().any(|n| n == "camera_look"));

    // Verify SQLite messages & trace_events contain ZERO raw JPEG/Base64/data:image!
    let db_dump: String = store
        .with(|c| {
            let mut out = String::new();
            let mut stmt1 = c.prepare("SELECT content, wire FROM messages")?;
            let rows1 = stmt1.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                ))
            })?;
            for row in rows1 {
                let (content, wire) = row?;
                out.push_str(&content);
                out.push_str(&wire);
            }
            let mut stmt2 = c.prepare("SELECT payload FROM trace_events")?;
            let rows2 = stmt2.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows2 {
                out.push_str(&row?);
            }
            Ok(out)
        })
        .unwrap();

    assert!(
        db_dump.contains("客厅茶几上放着一台笔记本电脑"),
        "expected tool description in trace/messages"
    );
    assert!(!db_dump.contains(&b64));
    assert!(!db_dump.contains("data:image/"));
    assert!(!db_dump.contains("image_b64"));
}

#[tokio::test]
async fn per_device_capability_gating_blocks_plain_devices_anonymous_and_disabled_vision() {
    let dir = TempDir::new("gating");
    let store = Arc::new(Store::open(&dir.0.join("hm.db")).unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::with_overrides(
        store.clone(),
        dir.0.clone(),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );

    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    let hub = state.hub.clone();
    tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((stream, peer)) = gw_listener.accept().await {
                let h = hub.clone();
                tokio::spawn(async move {
                    let _ = h.serve_connection_from(stream, Some(peer)).await;
                });
            }
        }
    });

    let (_cam_rd, _cam_wr) =
        connect_mock_gateway(gw_addr, "esp32-cam", vec![CAMERA_CAPABILITY]).await;
    let (_plain_rd, _plain_wr) =
        connect_mock_gateway(gw_addr, "dot2-plain", vec!["remote_mute"]).await;

    // Discover the real wire name of `camera_look` from the raw catalog to test
    // forged wire tool calls against `call_advertised`.
    let camera_wire_name = state
        .registry
        .catalog()
        .unwrap()
        .specs()
        .into_iter()
        .find(|s| s.canonical_name == "camera_look")
        .expect("camera_look registered in catalog")
        .name;

    // Case 1: Vision unconfigured + camera device -> prompt shows vision unavailable,
    // `tool_specs` omits camera_look, forged wire call rejected with UNKNOWN_TOOL.
    let llm_unconf = Arc::new(InspectingLlm::new(
        Some((
            camera_wire_name.clone(),
            json!({ "question": "hi" }).to_string(),
        )),
        "ok",
    ));
    let events = run_device_turn(&state, llm_unconf.clone(), Some("esp32-cam"), "看看").await;
    let prompt_unconf = llm_unconf.recorded_prompts.lock().unwrap()[0].clone();
    assert!(prompt_unconf.contains("camera_look") || prompt_unconf.contains("vision"));
    assert!(!llm_unconf.recorded_tools.lock().unwrap()[0]
        .iter()
        .any(|n| n == "camera_look"));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { status, summary, .. }
            if status == "failed" && summary.contains("UNKNOWN_TOOL")
    )));

    // Enable Vision now.
    let (vlm_url, vlm_hits, _) = spawn_mock_vlm("ok").await;
    state
        .config
        .save_vision(
            VisionConfig {
                enabled: true,
                base_url: vlm_url,
                model: "qwen2.5-vl".into(),
                timeout_secs: 10,
                thinking: "disabled".into(),
            },
            Some("sk-vision"),
            "test",
        )
        .unwrap();

    // Case 2: Vision enabled + plain Dot2 device (no "camera" cap) ->
    // prompt omits vision/camera_look completely, tool_specs omits camera_look,
    // forged wire call rejected with UNKNOWN_TOOL, zero VLM HTTP calls.
    let llm_plain = Arc::new(InspectingLlm::new(
        Some((
            camera_wire_name.clone(),
            json!({ "question": "hi" }).to_string(),
        )),
        "ok",
    ));
    let events_plain = run_device_turn(&state, llm_plain.clone(), Some("dot2-plain"), "看看").await;
    let prompt_plain = llm_plain.recorded_prompts.lock().unwrap()[0].clone();
    assert!(!prompt_plain.contains("camera_look"));
    assert!(!prompt_plain.contains("vision"));
    assert!(!llm_plain.recorded_tools.lock().unwrap()[0]
        .iter()
        .any(|n| n == "camera_look"));
    assert!(events_plain.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { status, summary, .. }
            if status == "failed" && summary.contains("UNKNOWN_TOOL")
    )));

    // Case 3: Vision enabled + anonymous Web chat (`device_id == None`) ->
    // prompt omits vision/camera_look completely, tool_specs omits camera_look,
    // forged wire call rejected with UNKNOWN_TOOL.
    let llm_web = Arc::new(InspectingLlm::new(
        Some((camera_wire_name, json!({ "question": "hi" }).to_string())),
        "ok",
    ));
    let events_web = run_device_turn(&state, llm_web.clone(), None, "看看").await;
    let prompt_web = &llm_web.recorded_prompts.lock().unwrap()[0];
    assert!(!prompt_web.contains("camera_look"));
    assert!(!prompt_web.contains("vision"));
    assert!(!llm_web.recorded_tools.lock().unwrap()[0]
        .iter()
        .any(|n| n == "camera_look"));
    assert!(events_web.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { status, summary, .. }
            if status == "failed" && summary.contains("UNKNOWN_TOOL")
    )));
    assert_eq!(vlm_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn scope_binding_web_chat_cannot_expose_or_execute_camera_look() {
    let dir = TempDir::new("scope-binding");
    let store = Arc::new(Store::open(&dir.0.join("hm.db")).unwrap());
    store.allow_loopback_public_for_test();

    let (vlm_url, vlm_hits, _) = spawn_mock_vlm("ok").await;

    // Discover the real wire name of `camera_look` from a temporary state.
    let llm_http = Arc::new(InspectingLlm::new(None, "ok"));
    let state = AppState::with_overrides(
        store.clone(),
        dir.0.clone(),
        MockInject::default(),
        Some(llm_http.clone()),
        None,
        None,
        None,
    );
    state
        .config
        .save_vision(
            VisionConfig {
                enabled: true,
                base_url: vlm_url,
                model: "qwen2.5-vl".into(),
                timeout_secs: 10,
                thinking: "disabled".into(),
            },
            Some("sk-vision"),
            "test",
        )
        .unwrap();

    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    let hub = state.hub.clone();
    tokio::spawn(async move {
        if let Ok((stream, peer)) = gw_listener.accept().await {
            let _ = hub.serve_connection_from(stream, Some(peer)).await;
        }
    });
    let (_cam_rd, _cam_wr) =
        connect_mock_gateway(gw_addr, "esp32-cam", vec![CAMERA_CAPABILITY]).await;

    let camera_wire_name = state
        .registry
        .catalog()
        .unwrap()
        .specs()
        .into_iter()
        .find(|s| s.canonical_name == "camera_look")
        .expect("camera_look registered in catalog")
        .name;

    // Update llm_http to attempt a forged `camera_look` call over HTTP POST /api/v0/chat.
    *llm_http.invoke_wire_name.lock().unwrap() = Some((
        camera_wire_name.clone(),
        json!({ "question": "桌上有什么" }).to_string(),
    ));

    let token = state.auth.provision("cam-scope-admin").unwrap();
    let principal = state.execution.principal(&token).unwrap();
    let issued = state
        .execution
        .issue(&principal, None, Some("esp32-cam".into()), false)
        .unwrap();
    let binding_id = issued["binding_id"].as_str().unwrap().to_string();
    let (resolved_auth, session_id) = state
        .execution
        .resolve(&binding_id, &principal, None)
        .unwrap();
    assert_eq!(resolved_auth.physical_device_id(), None);
    assert_eq!(
        resolved_auth.scope().device_id.as_deref(),
        Some("esp32-cam")
    );

    // (a1) Direct `run_turn_authorized` with paired Web ScopeBinding authority:
    // prompt & tool_specs must omit vision/camera_look; forged wire call fails UNKNOWN_TOOL.
    let llm_auth = Arc::new(InspectingLlm::new(
        Some((
            camera_wire_name.clone(),
            json!({ "question": "桌上有什么" }).to_string(),
        )),
        "ok",
    ));
    let mut env = (*state.agent_env().unwrap()).clone();
    env.llm = llm_auth.clone();
    let mut stream = Box::pin(run_turn_authorized(
        Arc::new(env),
        Some(session_id),
        "帮我看看".into(),
        "console".into(),
        Delivery::Text,
        Arc::new(CancellationScope::default()),
        Ok(resolved_auth.clone()),
    ));
    let mut auth_events = Vec::new();
    while let Some(ev) = stream.next().await {
        auth_events.push(ev);
    }
    let auth_prompt = llm_auth.recorded_prompts.lock().unwrap()[0].clone();
    assert!(!auth_prompt.contains("camera_look"));
    assert!(!auth_prompt.contains("vision"));
    assert!(!llm_auth.recorded_tools.lock().unwrap()[0]
        .iter()
        .any(|n| n == "camera_look"));
    assert!(auth_events.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { status, summary, .. }
            if status == "failed" && summary.contains("UNKNOWN_TOOL")
    )));

    // (a2) End-to-end HTTP `POST /api/v0/chat` with `scope_binding_id`:
    let app = router(state.clone()).layer(axum::middleware::from_fn(
        move |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
            let peer: SocketAddr = "127.0.0.1:50099".parse().unwrap();
            req.extensions_mut().insert(ConnectInfo(peer));
            next.run(req).await
        },
    ));
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(http_listener, app).await;
    });

    let http_client = reqwest::Client::new();
    let resp = http_client
        .post(format!("http://{http_addr}/api/v0/chat"))
        .bearer_auth(&token)
        .json(&json!({
            "scope_binding_id": binding_id,
            "text": "帮我用摄像头看看"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let sse_body = resp.text().await.unwrap();
    assert!(
        sse_body.contains("UNKNOWN_TOOL"),
        "expected forged camera_look call over scoped /api/v0/chat to fail UNKNOWN_TOOL: {sse_body}"
    );
    let http_prompt = llm_http.recorded_prompts.lock().unwrap()[0].clone();
    assert!(!http_prompt.contains("camera_look"));
    assert!(!http_prompt.contains("vision"));
    assert!(!llm_http.recorded_tools.lock().unwrap()[0]
        .iter()
        .any(|n| n == "camera_look"));

    // (b) Defense-in-depth: direct `Registry::call("camera_look", ...)` with a ScopeBinding
    // Authority (`physical_device_id() == None`, `ctx.device_id == Some("esp32-cam")`)
    // must fail closed with VISION_NO_DEVICE and never hit VLM.
    let ctx_scope = ToolCtx::new("T-scope", "C-scope", Arc::new(AtomicBool::new(false)))
        .with_provenance(Some("esp32-cam".into()), None)
        .with_authority(resolved_auth);
    let direct_res = state
        .registry
        .call("camera_look", json!({ "question": "hi" }), &ctx_scope)
        .await;
    assert_eq!(direct_res.status, ToolStatus::Failed);
    assert_eq!(
        direct_res.error.as_ref().map(|e| e.code.as_str()),
        Some(VISION_NO_DEVICE)
    );
    assert_eq!(vlm_hits.load(Ordering::SeqCst), 0);

    // (c) Positive control: physical device turn (`physical_device_id() == Some("esp32-cam")`)
    // continues to expose `"vision"` and `"camera_look"`.
    let llm_phys = Arc::new(InspectingLlm::new(None, "ok"));
    let _phys_events = run_device_turn(&state, llm_phys.clone(), Some("esp32-cam"), "看看").await;
    let phys_prompt = &llm_phys.recorded_prompts.lock().unwrap()[0];
    assert!(phys_prompt.contains("camera_look"));
    assert!(llm_phys.recorded_tools.lock().unwrap()[0]
        .iter()
        .any(|n| n == "camera_look"));
}

#[tokio::test]
async fn vision_config_export_and_import_roundtrip_with_vault_secret() {
    let _env_guard = VISION_ENV_LOCK.read().await;
    let dir1 = TempDir::new("export-src");
    let store1 = Arc::new(Store::open(&dir1.0.join("hm.db")).unwrap());
    let state1 = AppState::with_overrides(
        store1,
        dir1.0.clone(),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );
    state1
        .config
        .save_vision(
            VisionConfig {
                enabled: true,
                base_url: "https://api.openai.com/v1".into(),
                model: "gpt-4o-mini".into(),
                timeout_secs: 30,
                thinking: "disabled".into(),
            },
            Some("sk-backup-vision-key"),
            "test",
        )
        .unwrap();

    let doc_no_secrets = build_config_document(&state1, false).unwrap();
    assert_eq!(doc_no_secrets["vision"]["enabled"], true);
    assert_eq!(doc_no_secrets["vision"]["model"], "gpt-4o-mini");
    assert_eq!(doc_no_secrets["vision"]["api_key_set"], true);
    assert!(doc_no_secrets.get("secrets").is_none());

    let doc_with_secrets = build_config_document(&state1, true).unwrap();
    assert_eq!(
        doc_with_secrets["secrets"][VISION_API_KEY_SECRET],
        "sk-backup-vision-key"
    );

    // Import into a clean second instance
    let dir2 = TempDir::new("export-dst");
    let store2 = Arc::new(Store::open(&dir2.0.join("hm.db")).unwrap());
    let state2 = AppState::with_overrides(
        store2,
        dir2.0.clone(),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );
    let body: ConfigImportBody = serde_json::from_value(json!({
        "vision": doc_with_secrets["vision"],
        "secrets": doc_with_secrets["secrets"],
    }))
    .unwrap();
    let outcome = apply_config_import(&state2, body, "import").await.unwrap();
    assert!(outcome.applied.contains(&"vision".to_string()));
    assert_eq!(state2.config.vision().unwrap().model, "gpt-4o-mini");
    assert_eq!(
        state2.config.vision_api_key().unwrap().as_deref(),
        Some("sk-backup-vision-key")
    );

    // SSRF rejection on import (allow_loopback = false)
    let bad_body: ConfigImportBody = serde_json::from_value(json!({
        "vision": {
            "enabled": true,
            "base_url": "http://169.254.169.254/v1",
            "model": "gpt-4o-mini",
            "timeout_secs": 20
        }
    }))
    .unwrap();
    assert!(apply_config_import(&state2, bad_body, "import")
        .await
        .is_err());
}

async fn spawn_test_http(state: Arc<AppState>, peer_ip: std::net::IpAddr) -> SocketAddr {
    let app = router(state).layer(axum::middleware::from_fn(
        move |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
            let peer = SocketAddr::new(peer_ip, 50099);
            req.extensions_mut().insert(ConnectInfo(peer));
            next.run(req).await
        },
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

#[tokio::test]
async fn vision_management_endpoints_primary_and_aliases_mask_secrets_block_ssrf_and_reset_history()
{
    use hm_core::tool::camera::VISION_UNCONFIGURED;
    let _env_guard = VISION_ENV_LOCK.read().await;
    let dir = TempDir::new("m6-vision-api");
    let store = Arc::new(Store::open(&dir.0.join("hm.db")).unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::with_overrides(
        store.clone(),
        dir.0.clone(),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );
    let token = state.auth.provision("vision-admin").unwrap();
    let addr_lan = spawn_test_http(state.clone(), "10.0.0.88".parse().unwrap()).await;
    let client = reqwest::Client::new();

    for (base_path, test_path) in [
        (
            "/api/v0/config/services/vision",
            "/api/v0/config/services/vision/test",
        ),
        ("/api/v0/services/vision", "/api/v0/services/vision/test"),
    ] {
        // Unauthenticated paired call from private LAN is rejected with 401.
        let unauth = client
            .get(format!("http://{addr_lan}{base_path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Initial unconfigured GET.
        let get_resp = client
            .get(format!("http://{addr_lan}{base_path}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(get_resp.status(), StatusCode::OK);
        let init: Value = get_resp.json().await.unwrap();
        assert_eq!(init["state"], "unconfigured");
        assert_eq!(init["api_key_set"], false);
        assert_eq!(init["ready"], false);

        // Unconfigured test probe makes zero HTTP calls.
        let probe_resp = client
            .post(format!("http://{addr_lan}{test_path}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(probe_resp.status(), StatusCode::OK);
        let probe_json: Value = probe_resp.json().await.unwrap();
        assert_eq!(probe_json["ok"], false);
        assert_eq!(probe_json["code"], VISION_UNCONFIGURED);
        assert_eq!(probe_json["http_requests"], 0);
    }

    // Enable lan_gateway_exempt=true: Vision management routes remain Bearer-only (401 without Bearer).
    state.auth.set_lan_gateway_exempt(true).unwrap();
    let exempt_unauth = client
        .get(format!("http://{addr_lan}/api/v0/config/services/vision"))
        .send()
        .await
        .unwrap();
    assert_eq!(exempt_unauth.status(), StatusCode::UNAUTHORIZED);
    let exempt_alias_put = client
        .put(format!("http://{addr_lan}/api/v0/services/vision"))
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(exempt_alias_put.status(), StatusCode::UNAUTHORIZED);

    // Save Vision config with a mock VLM and secret key via primary route.
    let (vlm_url, vlm_hits, _) = spawn_mock_vlm("OK").await;
    let secret = "sk-vision-m6-secret";
    let put_resp = client
        .put(format!("http://{addr_lan}/api/v0/config/services/vision"))
        .bearer_auth(&token)
        .json(&json!({
            "enabled": true,
            "base_url": vlm_url,
            "model": "qwen2.5-vl",
            "timeout_secs": 15,
            "api_key": secret
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    let saved: Value = put_resp.json().await.unwrap();
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["model"], "qwen2.5-vl");
    assert_eq!(saved["thinking"], "disabled");
    assert_eq!(saved["api_key_set"], true);
    assert_eq!(saved["ready"], true);
    assert_eq!(saved["state"], "ready");
    assert!(!serde_json::to_string(&saved).unwrap().contains(secret));

    // Invalid thinking value is rejected with 400.
    let bad_thinking = client
        .put(format!("http://{addr_lan}/api/v0/config/services/vision"))
        .bearer_auth(&token)
        .json(&json!({ "thinking": "turbo" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_thinking.status(), StatusCode::BAD_REQUEST);

    // Explicit `thinking: ""` updates and is preserved across partial PUTs that omit `thinking`, then restore to `"disabled"`.
    let set_empty: Value = client
        .put(format!("http://{addr_lan}/api/v0/config/services/vision"))
        .bearer_auth(&token)
        .json(&json!({ "thinking": "" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(set_empty["thinking"], "");
    let kept_empty: Value = client
        .put(format!("http://{addr_lan}/api/v0/config/services/vision"))
        .bearer_auth(&token)
        .json(&json!({ "timeout_secs": 18 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(kept_empty["thinking"], "");
    let restored_disabled: Value = client
        .put(format!("http://{addr_lan}/api/v0/config/services/vision"))
        .bearer_auth(&token)
        .json(&json!({ "timeout_secs": 15, "thinking": "disabled" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored_disabled["thinking"], "disabled");

    // Read back via alias GET and verify /api/v0/mode includes "vision", zero plaintext secret.
    let alias_get: Value = client
        .get(format!("http://{addr_lan}/api/v0/services/vision"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(alias_get, saved);
    let mode_json: Value = client
        .get(format!("http://{addr_lan}/api/v0/mode"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mode_json["vision"]["state"], "ready");
    assert_eq!(mode_json["vision"]["api_key_set"], true);

    // Vault encryption & config_history secret masking.
    let (enc_val, history_dump): (String, String) = store
        .with(|c| {
            let enc: String = c.query_row(
                "SELECT value FROM secrets WHERE name = ?1",
                [VISION_API_KEY_SECRET],
                |r| r.get(0),
            )?;
            let mut stmt = c.prepare("SELECT summary, payload FROM config_history")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                ))
            })?;
            let mut hist = String::new();
            for row in rows {
                let (s, p) = row?;
                hist.push_str(&s);
                hist.push_str(&p);
            }
            Ok((enc, hist))
        })
        .unwrap();
    assert!(
        enc_val.starts_with("enc:v1:"),
        "expected Vault ciphertext, got {enc_val}"
    );
    assert!(!history_dump.contains(secret));

    // Partial PUT omitting api_key preserves existing secret.
    let partial: Value = client
        .put(format!("http://{addr_lan}/api/v0/services/vision"))
        .bearer_auth(&token)
        .json(&json!({ "model": "gpt-4o" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(partial["enabled"], true);
    assert_eq!(partial["model"], "gpt-4o");
    assert_eq!(partial["api_key_set"], true);
    assert_eq!(
        state.config.vision_api_key().unwrap().as_deref(),
        Some(secret)
    );

    // Test probe succeeds against mock VLM via alias route.
    let test_ok: Value = client
        .post(format!("http://{addr_lan}/api/v0/services/vision/test"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(test_ok["ok"], true);
    assert_eq!(test_ok["http_requests"], 1);
    assert_eq!(vlm_hits.load(Ordering::SeqCst), 1);

    // Clearing api_key via empty string removes Vault secret while preserving URL/model.
    let cleared: Value = client
        .put(format!("http://{addr_lan}/api/v0/config/services/vision"))
        .bearer_auth(&token)
        .json(&json!({ "api_key": "" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cleared["api_key_set"], false);
    assert_eq!(cleared["model"], "gpt-4o");
    assert_eq!(state.config.vision_api_key().unwrap(), None);

    // SSRF & query/fragment/credential URL rejection leaves valid config intact.
    for bad_url in [
        "http://169.254.169.254/v1",
        "http://[2002:a9fe:a9fe::1]/v1",
        "http://[100::1]/v1",
        "https://api.openai.com/v1?foo=bar",
        "https://user:pass@api.openai.com/v1",
    ] {
        let bad = client
            .put(format!("http://{addr_lan}/api/v0/config/services/vision"))
            .bearer_auth(&token)
            .json(&json!({ "base_url": bad_url }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            bad.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad_url}"
        );
    }
    assert_eq!(state.config.vision().unwrap().base_url, vlm_url);

    // Capability-change history reset: seed device session + console session, toggle Vision disabled.
    state
        .sessions
        .append("dev:esp32-cam", "assistant", "我暂时不能看画面")
        .unwrap();
    state
        .sessions
        .append("console:main", "user", "保留控制台对话")
        .unwrap();
    let disabled: Value = client
        .put(format!("http://{addr_lan}/api/v0/config/services/vision"))
        .bearer_auth(&token)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(disabled["state"], "disabled");

    let (dev_msgs, console_msgs): (i64, i64) = store
        .with(|c| {
            let d: i64 = c.query_row(
                "SELECT COUNT(*) FROM messages WHERE session_id = 'dev:esp32-cam'",
                [],
                |r| r.get(0),
            )?;
            let k: i64 = c.query_row(
                "SELECT COUNT(*) FROM messages WHERE session_id = 'console:main'",
                [],
                |r| r.get(0),
            )?;
            Ok((d, k))
        })
        .unwrap();
    assert_eq!(
        dev_msgs, 0,
        "device history should reset on vision capability change"
    );
    assert_eq!(console_msgs, 1, "console session must remain intact");
}

#[tokio::test]
async fn device_camera_snapshot_endpoint_e2e_error_codes_auth_and_zero_persistence() {
    use hm_core::tool::camera::{
        VISION_CAPABILITY_MISSING, VISION_CAPTURE_FAILED, VISION_OFFLINE, VISION_TIMEOUT,
    };

    let dir = TempDir::new("m6-snapshot-api");
    let store = Arc::new(Store::open(&dir.0.join("hm.db")).unwrap());
    let state = AppState::with_overrides(
        store.clone(),
        dir.0.clone(),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );

    // Unpaired private LAN peer must be blocked from camera snapshot before pairing.
    let addr_lan = spawn_test_http(state.clone(), "10.0.0.88".parse().unwrap()).await;
    let client = reqwest::Client::new();
    let unpaired_lan = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/esp32-cam/camera/snapshot"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(unpaired_lan.status(), StatusCode::UNAUTHORIZED);

    // Pair Core & enable lan_gateway_exempt=true: snapshot stays Bearer-only (401 without Bearer).
    let token = state.auth.provision("snap-admin").unwrap();
    state.auth.set_lan_gateway_exempt(true).unwrap();
    let unauth_exempt = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/esp32-cam/camera/snapshot"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_exempt.status(), StatusCode::UNAUTHORIZED);

    // Unknown device -> 404 VISION_NO_DEVICE.
    let r_404 = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/no-such-cam/camera/snapshot"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r_404.status(), StatusCode::NOT_FOUND);
    let b_404: Value = r_404.json().await.unwrap();
    assert_eq!(b_404["code"], VISION_NO_DEVICE);

    // Gateway TCP listener for mock devices.
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    let hub = state.hub.clone();
    tokio::spawn(async move {
        while let Ok((stream, peer)) = gw_listener.accept().await {
            let h = hub.clone();
            tokio::spawn(async move {
                let _ = h.serve_connection_from(stream, Some(peer)).await;
            });
        }
    });

    let (_plain_rd, _plain_wr) =
        connect_mock_gateway(gw_addr, "dot2-plain", vec!["remote_mute"]).await;
    let (cam_rd, cam_wr) =
        connect_mock_gateway(gw_addr, "esp32-cam", vec![CAMERA_CAPABILITY]).await;

    // Device without camera capability -> 409 VISION_CAPABILITY_MISSING.
    let r_nocap = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/dot2-plain/camera/snapshot"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r_nocap.status(), StatusCode::CONFLICT);
    let b_nocap: Value = r_nocap.json().await.unwrap();
    assert_eq!(b_nocap["code"], VISION_CAPABILITY_MISSING);

    // Disconnect esp32-cam -> 409 VISION_OFFLINE.
    drop(cam_rd);
    drop(cam_wr);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while state
            .hub
            .device_online_with_cap("esp32-cam", CAMERA_CAPABILITY)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let r_offline = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/esp32-cam/camera/snapshot"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r_offline.status(), StatusCode::CONFLICT);
    let b_offline: Value = r_offline.json().await.unwrap();
    assert_eq!(b_offline["code"], VISION_OFFLINE);

    // Reconnect esp32-cam and verify empty POST + JSON POST + corrupt SOF2 (502).
    let (mut cam_rd, mut cam_wr) =
        connect_mock_gateway(gw_addr, "esp32-cam", vec![CAMERA_CAPABILITY]).await;

    let jpg = make_baseline_jpeg(640, 480, 96);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
    let b64_c = b64.clone();
    let responder = tokio::spawn(async move {
        let mut seen = Vec::new();
        for idx in 0..3 {
            let (task_id, max_width, quality) = loop {
                let mut line = String::new();
                let n = cam_rd.read_line(&mut line).await.unwrap();
                assert!(n > 0);
                let frame: CoreFrame = serde_json::from_str(&line).unwrap();
                if let CoreFrame::CameraCapture {
                    task_id,
                    device,
                    max_width,
                    quality,
                } = frame
                {
                    assert_eq!(device, "esp32-cam");
                    break (task_id, max_width, quality);
                }
            };
            seen.push((max_width, quality));
            let payload_b64 = if idx < 2 {
                b64_c.clone()
            } else {
                // Corrupt progressive SOF2 JPEG -> must fail 502 VISION_CAPTURE_FAILED.
                let mut bad = make_baseline_jpeg(640, 480, 32);
                let pos = bad.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
                bad[pos + 1] = 0xC2;
                base64::engine::general_purpose::STANDARD.encode(&bad)
            };
            let reply = GatewayFrame::CameraFrame {
                task_id,
                device: "esp32-cam".into(),
                format: "jpeg".into(),
                width: 640,
                height: 480,
                image_b64: Some(payload_b64),
                error: None,
                ts_ms: 1700000001000 + idx as u64,
            };
            let mut wire = serde_json::to_string(&reply).unwrap();
            wire.push('\n');
            cam_wr.write_all(wire.as_bytes()).await.unwrap();
        }
        (seen, cam_rd, cam_wr)
    });

    // 1) Empty POST (no body, no Content-Type) uses defaults (640, 12).
    let r_empty = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/esp32-cam/camera/snapshot"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r_empty.status(), StatusCode::OK);
    let j_empty: Value = r_empty.json().await.unwrap();
    assert_eq!(j_empty["ok"], true);
    assert_eq!(j_empty["device"], "esp32-cam");
    assert_eq!(j_empty["format"], "jpeg");
    assert_eq!(j_empty["width"], 640);
    assert_eq!(j_empty["height"], 480);
    assert_eq!(j_empty["bytes"], jpg.len());
    assert_eq!(j_empty["image_b64"], b64);
    assert!(j_empty["task_id"].as_str().is_some_and(|s| !s.is_empty()));

    // 2) JSON POST with custom clamped parameters.
    let r_json = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/esp32-cam/camera/snapshot"
        ))
        .bearer_auth(&token)
        .json(&json!({ "max_width": 320, "quality": 10 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_json.status(), StatusCode::OK);
    let j_json: Value = r_json.json().await.unwrap();
    assert_eq!(j_json["image_b64"], b64);

    // 3) Invalid SOF2 frame -> 502 VISION_CAPTURE_FAILED.
    let r_bad = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/esp32-cam/camera/snapshot"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r_bad.status(), StatusCode::BAD_GATEWAY);
    let j_bad: Value = r_bad.json().await.unwrap();
    assert_eq!(j_bad["code"], VISION_CAPTURE_FAILED);

    let (seen, _cam_rd, _cam_wr) = responder.await.unwrap();
    assert_eq!(seen, vec![(640, 12), (320, 10), (640, 12)]);

    // 4) Silent device past 8 s timeout -> 504 VISION_TIMEOUT.
    let r_timeout = client
        .post(format!(
            "http://{addr_lan}/api/v0/devices/esp32-cam/camera/snapshot"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r_timeout.status(), StatusCode::GATEWAY_TIMEOUT);
    let j_timeout: Value = r_timeout.json().await.unwrap();
    assert_eq!(j_timeout["code"], VISION_TIMEOUT);

    // 5) Zero SQLite or disk persistence of JPEG bytes or image_b64.
    let db_dump: String = store
        .with(|c| {
            let mut out = String::new();
            for sql in [
                "SELECT content, wire FROM messages",
                "SELECT payload, '' FROM trace_events",
                "SELECT key, value FROM config_kv",
                "SELECT summary, payload FROM config_history",
            ] {
                let mut stmt = c.prepare(sql)?;
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0).unwrap_or_default(),
                        r.get::<_, String>(1).unwrap_or_default(),
                    ))
                })?;
                for row in rows {
                    let (a, b) = row?;
                    out.push_str(&a);
                    out.push_str(&b);
                }
            }
            Ok(out)
        })
        .unwrap();
    assert!(!db_dump.contains(&b64));
    assert!(!db_dump.contains("data:image/"));
    for entry in std::fs::read_dir(&dir.0).unwrap() {
        let path = entry.unwrap().path();
        assert_ne!(
            path.extension().and_then(|s| s.to_str()),
            Some("jpg"),
            "unexpected jpeg file on disk: {path:?}"
        );
        assert_ne!(
            path.extension().and_then(|s| s.to_str()),
            Some("jpeg"),
            "unexpected jpeg file on disk: {path:?}"
        );
    }
}

#[tokio::test]
async fn vision_clear_key_shadows_env_var_and_export_omits_empty_secret() {
    struct EnvRestore(Option<String>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            if let Some(prev) = self.0.take() {
                std::env::set_var("VISION_API_KEY", prev);
            } else {
                std::env::remove_var("VISION_API_KEY");
            }
        }
    }

    let _env_guard = VISION_ENV_LOCK.write().await;
    let _restore = EnvRestore(std::env::var("VISION_API_KEY").ok());
    std::env::set_var("VISION_API_KEY", "sk-env-vision-resurrect-check");

    let dir = TempDir::new("m6-vision-env-clear");
    let store = Arc::new(Store::open(&dir.0.join("hm.db")).unwrap());
    let state = AppState::with_overrides(
        store.clone(),
        dir.0.clone(),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );

    // Before explicit clear, env var supplies the Vision API key.
    assert_eq!(
        state.config.vision_api_key().unwrap().as_deref(),
        Some("sk-env-vision-resurrect-check")
    );
    assert_eq!(
        state.config.vision_status().unwrap()["api_key_set"],
        json!(true)
    );

    // Explicit clear via Some("") stores a sealed empty sentinel and shadows env fallback.
    let cfg = VisionConfig {
        enabled: true,
        base_url: "https://api.openai.com/v1".into(),
        model: "gpt-4o-mini".into(),
        timeout_secs: 20,
        thinking: "disabled".into(),
    };
    let cleared = state
        .config
        .save_vision(cfg.clone(), Some(""), "console")
        .unwrap();
    assert_eq!(cleared["api_key_set"], json!(false));
    assert_eq!(
        state.config.vision_status().unwrap()["api_key_set"],
        json!(false)
    );
    assert_eq!(state.config.vision_api_key().unwrap(), None);

    // Startup backfill must also respect the empty sentinel and NOT resurrect VISION_API_KEY.
    let backfilled = state.config.backfill_env_secrets().unwrap();
    assert!(
        !backfilled
            .iter()
            .any(|entry| entry.starts_with(VISION_API_KEY_SECRET)),
        "cleared vision key must not be backfilled from env: {backfilled:?}"
    );
    assert_eq!(state.config.vision_api_key().unwrap(), None);

    // Vault backup export with secrets must omit the empty sentinel (no empty secret leak).
    let doc = build_config_document(&state, true).unwrap();
    assert_eq!(doc["vision"]["api_key_set"], json!(false));
    assert!(
        doc["secrets"].get(VISION_API_KEY_SECRET).is_none(),
        "exported secrets must not include empty vision.api_key sentinel: {}",
        doc["secrets"]
    );
}
