//! End-to-end behavioral verification for Full-Duplex S2S Realtime Chat Mode
//! + Cerebellum Bridge ("Two Conversation Ports + One Cerebellum Hub").

mod common;

use base64::Engine;
use futures::{SinkExt, StreamExt};
use hm_core::api::AppState;
use hm_core::gateway::{CoreFrame, DuplexState, GatewayFrame, HelloDevice};
use hm_core::llm::fake::FakeLlm;
use hm_core::speech::MockTts;
use hm_core::tool::mocks::MockInject;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

struct TestGateway {
    wr: tokio::sync::Mutex<tokio::net::tcp::OwnedWriteHalf>,
    rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<CoreFrame>>,
}

impl TestGateway {
    async fn connect(port: u16) -> Self {
        Self::connect_devices(port, &["dot2-d"]).await
    }

    async fn connect_devices(port: u16, device_ids: &[&str]) -> Self {
        let mut stream = None;
        for _ in 0..60 {
            match TcpStream::connect(("127.0.0.1", port)).await {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(30)).await,
            }
        }
        let stream = stream.expect("gateway listener came up");
        let (rd, wr) = stream.into_split();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(rd).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(frame) = serde_json::from_str::<CoreFrame>(&line) {
                    let _ = tx.send(frame);
                }
            }
        });
        let gw = Self {
            wr: tokio::sync::Mutex::new(wr),
            rx: tokio::sync::Mutex::new(rx),
        };
        gw.send(&GatewayFrame::Hello {
            protocol: 0,
            supported_versions: vec![0],
            min_protocol: 0,
            gateway: "fake-gateway 0.0.58".into(),
            gateway_version: "0.0.58".into(),
            devices: device_ids
                .iter()
                .map(|id| HelloDevice {
                    stable_id: (*id).into(),
                    model: "AEOBC".into(),
                    firmware: None,
                    capabilities: vec![
                        "audio_in".into(),
                        "audio_out".into(),
                        "volume".into(),
                        "stop".into(),
                        "play_stream".into(),
                    ],
                    audio_profile: "fireos_builtin_speaker".into(),
                    wifi_ssid: None,
                    default_kws_threshold: None,
                    default_kws_score: None,
                })
                .collect(),
            aec_tail_ms: Some(160),
            profile_version: None,
            auth_token: None,
        })
        .await;
        gw
    }

    async fn send(&self, frame: &GatewayFrame) {
        let line = serde_json::to_string(frame).unwrap() + "\n";
        let mut w = self.wr.lock().await;
        w.write_all(line.as_bytes()).await.unwrap();
    }

    async fn recv(&self) -> Option<CoreFrame> {
        self.rx.lock().await.recv().await
    }
}

async fn spawn_app_with_gateway(llm: FakeLlm) -> (String, Arc<AppState>, TestGateway) {
    let state = AppState::with_overrides(
        Arc::new(hm_core::store::Store::open_in_memory().unwrap()),
        PathBuf::from("./data-test"),
        MockInject::default(),
        Some(Arc::new(llm)),
        Some(Arc::new(MockTts::default())),
        None,
        None,
    );
    state.store.allow_loopback_public_for_test();
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = gw_listener.local_addr().unwrap().port();
    drop(gw_listener);
    state.start_gateway_listener(([127, 0, 0, 1], gw_port).into());
    tokio::time::sleep(Duration::from_millis(50)).await;
    let gw = TestGateway::connect(gw_port).await;
    let app = hm_core::api::router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), state, gw)
}

struct MockS2sServer {
    url: String,
    received_audio_frames: Arc<Mutex<usize>>,
    received_audio_peaks: Arc<Mutex<Vec<i16>>>,
    received_tool_results: Arc<Mutex<Vec<(String, String)>>>,
    saw_close: Arc<Mutex<bool>>,
    trigger_tx: tokio::sync::mpsc::UnboundedSender<Value>,
}

async fn spawn_mock_s2s_server() -> MockS2sServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received_audio_frames = Arc::new(Mutex::new(0usize));
    let received_audio_peaks = Arc::new(Mutex::new(Vec::<i16>::new()));
    let received_tool_results = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let saw_close = Arc::new(Mutex::new(false));
    let (trigger_tx, trigger_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let trigger_rx = Arc::new(tokio::sync::Mutex::new(trigger_rx));

    let audio_c = received_audio_frames.clone();
    let peaks_c = received_audio_peaks.clone();
    let tool_c = received_tool_results.clone();
    let close_c = saw_close.clone();

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let audio_c = audio_c.clone();
            let peaks_c = peaks_c.clone();
            let tool_c = tool_c.clone();
            let close_c = close_c.clone();
            let trigger_rx = trigger_rx.clone();
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut tx, mut rx) = ws.split();
                // Wait for session.create
                if let Some(Ok(Message::Text(txt))) = rx.next().await {
                    let v: Value = serde_json::from_str(txt.as_str()).unwrap_or_default();
                    if v["type"] == "session.create" {
                        let _ = tx
                            .send(Message::Text(
                                json!({
                                    "type": "session.created",
                                    "event_id": "evt_1",
                                    "session": { "id": "mock-s2s-session-1" }
                                })
                                .to_string()
                                .into(),
                            ))
                            .await;
                    }
                }
                let mut rx_trigger = trigger_rx.lock().await;
                loop {
                    tokio::select! {
                        maybe_in = rx.next() => {
                            let Some(Ok(msg)) = maybe_in else { break };
                            let Message::Text(txt) = msg else { continue };
                            let Ok(v) = serde_json::from_str::<Value>(txt.as_str()) else { continue };
                            match v["type"].as_str().unwrap_or_default() {
                                "input_audio_buffer.append" => {
                                    *audio_c.lock().unwrap() += 1;
                                    let peak = v["audio"]
                                        .as_str()
                                        .and_then(|b64| {
                                            base64::engine::general_purpose::STANDARD
                                                .decode(b64)
                                                .ok()
                                        })
                                        .map(|raw| {
                                            raw.chunks_exact(2)
                                                .map(|c| {
                                                    i16::from_le_bytes([c[0], c[1]])
                                                        .saturating_abs()
                                                })
                                                .max()
                                                .unwrap_or(0)
                                        })
                                        .unwrap_or(0);
                                    peaks_c.lock().unwrap().push(peak);
                                }
                                "conversation.item.create" => {
                                    if let Some(items) = v["items"].as_array() {
                                        for item in items {
                                            if item["role"] == "tool" {
                                                let cid = item["call_id"].as_str().unwrap_or_default().to_string();
                                                let text = item["content"][0]["text"].as_str().unwrap_or_default().to_string();
                                                tool_c.lock().unwrap().push((cid, text));
                                            }
                                        }
                                    }
                                }
                                "session.close" => {
                                    *close_c.lock().unwrap() = true;
                                    let _ = tx.send(Message::Text(json!({"type":"session.closed"}).to_string().into())).await;
                                    break;
                                }
                                _ => {}
                            }
                        }
                        maybe_trig = rx_trigger.recv() => {
                            if let Some(ev) = maybe_trig {
                                let _ = tx.send(Message::Text(ev.to_string().into())).await;
                            }
                        }
                    }
                }
            });
        }
    });

    MockS2sServer {
        url: format!("ws://{addr}/v1/realtime"),
        received_audio_frames,
        received_audio_peaks,
        received_tool_results,
        saw_close,
        trigger_tx,
    }
}

#[tokio::test]
async fn s2s_full_duplex_chat_barge_in_cerebellum_dispatch_and_kws_retreat() {
    let mock_s2s = spawn_mock_s2s_server().await;
    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let client = reqwest::Client::new();

    // Configure local realtime S2S pointing to our mock WS server.
    let put_resp = client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 120
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), 200);
    let rt_status: Value = put_resp.json().await.unwrap();
    assert_eq!(rt_status["enabled"], true);
    assert_eq!(rt_status["provider"], "local");
    assert_eq!(rt_status["ready"], true);

    // Health test endpoint verifies real WS session.create -> session.created -> session.close.
    let probe: Value = client
        .post(format!("{base}/api/v0/config/services/realtime/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe["ok"], true, "probe failed: {probe}");
    assert_eq!(probe["session_id"], "mock-s2s-session-1");

    // Gateway advertises full duplex capability (booting in half).
    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "half".into(),
            negotiated: "half".into(),
            effective: "half".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Start S2S via API; gateway responds to ModeSet("full") with effective="full".
    let base_c = base.clone();
    let start_task = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!("{base_c}/api/v0/voice/s2s/dot2-d/start"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    });

    // Gateway receives ModeSet("full") and confirms effective="full".
    let mut saw_mode_full = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(CoreFrame::ModeSet {
            device,
            duplex_requested,
        })) = tokio::time::timeout(Duration::from_millis(200), gw.recv()).await
        {
            if device == "dot2-d" && duplex_requested == "full" {
                saw_mode_full = true;
                gw.send(&GatewayFrame::ModeReport {
                    device: "dot2-d".into(),
                    duplex: DuplexState {
                        capability: "full".into(),
                        requested: "full".into(),
                        negotiated: "full".into(),
                        effective: "full".into(),
                    },
                    aec: Default::default(),
                })
                .await;
                break;
            }
        }
    }
    assert!(saw_mode_full, "gateway should receive ModeSet(full)");

    let started = start_task.await.unwrap();
    assert_eq!(started["ok"], true, "start failed: {started}");

    // Wait for S2S session to become active and receive upstream paced audio.
    let pcm_block = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 2560]);
    for seq in 1..=4 {
        gw.send(&GatewayFrame::AudioChunk {
            device: "dot2-d".into(),
            origin: Default::default(),
            seq,
            ts: seq * 80,
            format: "s16le".into(),
            sample_rate: 16000,
            channels: 1,
            layout: "mono".into(),
            pcm_b64: pcm_block.clone(),
            vad_speech: None,
            vad_prob: None,
            echo_gated: Some(false),
        })
        .await;
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if *mock_s2s.received_audio_frames.lock().unwrap() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        *mock_s2s.received_audio_frames.lock().unwrap() > 0,
        "S2S provider must receive paced 20 ms 16 kHz PCM frames"
    );

    // 1. S2S streams 24 kHz PCM audio down -> Gateway receives PlayBegin(24000) + PlayChunk.
    let pcm_out = base64::engine::general_purpose::STANDARD.encode(vec![1u8; 9600]);
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.started" }))
        .unwrap();
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.delta", "delta": pcm_out }))
        .unwrap();

    let mut saw_begin = false;
    let mut saw_chunk = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_begin && saw_chunk) {
        if let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(200), gw.recv()).await {
            match f {
                CoreFrame::PlayBegin { audio, .. } => {
                    assert_eq!(audio.sample_rate, 24000);
                    assert_eq!(audio.format, "pcm_s16le");
                    saw_begin = true;
                }
                CoreFrame::PlayChunk { .. } => {
                    saw_chunk = true;
                }
                _ => {}
            }
        }
    }
    assert!(
        saw_begin && saw_chunk,
        "expected PlayBegin(24k) + PlayChunk"
    );

    // 2. S2S detects user speech started -> Core immediately sends Stop to flush ALSA.
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "conversation.item.input_audio_transcription.started" }))
        .unwrap();
    let mut saw_stop = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(CoreFrame::Stop { .. })) =
            tokio::time::timeout(Duration::from_millis(200), gw.recv()).await
        {
            saw_stop = true;
            break;
        }
    }
    assert!(
        saw_stop,
        "user speech during S2S playback must trigger immediate Stop"
    );

    // 3. S2S dispatches a command to the Cerebellum -> Core runs clock fast-path and sends tool output back!
    mock_s2s
        .trigger_tx
        .send(json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "text": "现在几点了"
        }))
        .unwrap();
    mock_s2s
        .trigger_tx
        .send(json!({
            "type": "response.function_call_arguments.done",
            "items": [{
                "call_id": "call-clock-1",
                "name": "dispatch_home_command",
                "arguments": "{\"intent\":\"现在几点了\"}"
            }]
        }))
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if !mock_s2s.received_tool_results.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let results = mock_s2s.received_tool_results.lock().unwrap().clone();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, "call-clock-1");
    assert!(
        results[0].1.contains('点') || results[0].1.contains(':'),
        "cerebellum clock reply should contain time: {:?}",
        results[0].1
    );

    // 4. Offline KWS retreat word immediately closes S2S and returns device to half duplex.
    gw.send(&GatewayFrame::Keyword {
        device: "dot2-d".into(),
        origin: Default::default(),
        seq: 99,
        keyword: "退下吧".into(),
        ts: 10_000,
        fed_ms: None,
        self_heard: false,
        class: None,
        rms_dbfs: Some(-20.0),
        snr_db: None,
        lag_ms: None,
        bundle_id: None,
        kws_generation: None,
        kws_tier: None,
        wake_dur_ms: None,
        max_gap_ms: None,
        l2_passed: None,
    })
    .await;

    let mut saw_mode_half = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saw_mode_half {
        if let Ok(Some(CoreFrame::ModeSet {
            device,
            duplex_requested,
        })) = tokio::time::timeout(Duration::from_millis(150), gw.recv()).await
        {
            if device == "dot2-d" && duplex_requested == "half" {
                saw_mode_half = true;
            }
        }
    }
    assert!(
        !state.voice.is_s2s_active("dot2-d"),
        "KWS retreat must stop S2S"
    );
    assert!(
        *mock_s2s.saw_close.lock().unwrap(),
        "KWS retreat must close the provider session"
    );
    assert!(
        saw_mode_half,
        "S2S exit must send a real ModeSet(half) to the gateway"
    );
}

#[tokio::test]
async fn s2s_rejects_half_only_device_and_supports_explicit_stop() {
    let mock_s2s = spawn_mock_s2s_server().await;
    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let client = reqwest::Client::new();

    let put_resp = client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 120
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), 200);

    // 1. Half-only device (e.g. LX06 or non-AEC): ModeSet("full") negotiates back to "half".
    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "half".into(),
            requested: "half".into(),
            negotiated: "half".into(),
            effective: "half".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let base_c = base.clone();
    let reject_task = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!("{base_c}/api/v0/voice/s2s/dot2-d/start"))
            .send()
            .await
            .unwrap()
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(CoreFrame::ModeSet {
            device,
            duplex_requested,
        })) = tokio::time::timeout(Duration::from_millis(150), gw.recv()).await
        {
            if device == "dot2-d" && duplex_requested == "full" {
                gw.send(&GatewayFrame::ModeReport {
                    device: "dot2-d".into(),
                    duplex: DuplexState {
                        capability: "half".into(),
                        requested: "full".into(),
                        negotiated: "half".into(),
                        effective: "half".into(),
                    },
                    aec: Default::default(),
                })
                .await;
                break;
            }
        }
    }
    let reject_resp = reject_task.await.unwrap();
    assert_eq!(reject_resp.status(), 400);
    assert!(!state.voice.is_s2s_active("dot2-d"));

    // 2. Full-capable device: start, verify GET /api/v0/voice/mode exposes live s2s, then explicit stop.
    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "full".into(),
            negotiated: "full".into(),
            effective: "full".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let start_resp = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start_resp.status(), 200);

    let mode_json: Value = client
        .get(format!("{base}/api/v0/mode"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dev = mode_json["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == "dot2-d")
        .unwrap();
    assert_eq!(dev["s2s"]["active"], true);
    assert_eq!(dev["s2s"]["provider"], "local");

    let stop_json: Value = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/stop"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stop_json["stopped"], true);
    assert!(!state.voice.is_s2s_active("dot2-d"));
}

#[tokio::test]
async fn s2s_ignores_kws_wake_word_and_exits_on_external_media_preserving_playback() {
    let mock_s2s = spawn_mock_s2s_server().await;
    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let fake_music = common::spawn_fake_music().await;
    common::configure_music(&state.store, &fake_music, true, false, true, true);
    let client = reqwest::Client::new();

    client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 120
        }))
        .send()
        .await
        .unwrap();

    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "full".into(),
            negotiated: "full".into(),
            effective: "full".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let start_resp = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start_resp.status(), 200);
    assert!(state.voice.is_s2s_active("dot2-d"));

    // 1. Offline KWS wake word during S2S must be ignored (must NOT fire half-duplex wake ack).
    gw.send(&GatewayFrame::Keyword {
        device: "dot2-d".into(),
        origin: Default::default(),
        seq: 1,
        keyword: "小瑞小瑞".into(),
        ts: 1_000,
        fed_ms: None,
        self_heard: false,
        class: None,
        rms_dbfs: Some(-18.0),
        snr_db: None,
        lag_ms: None,
        bundle_id: None,
        kws_generation: None,
        kws_tier: Some("real".into()),
        wake_dur_ms: None,
        max_gap_ms: None,
        l2_passed: Some(true),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        state.voice.is_s2s_active("dot2-d"),
        "wake word during S2S must NOT stop S2S or hijack into half-duplex"
    );
    // ...and must not have played the half-duplex wake ack ("我在") or any other voice
    // play toward the gateway: the mock provider sent no audio, so any PlayBegin here
    // is the half-duplex wake path leaking into the S2S session.
    let mut leaked_wake_play = false;
    while let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(250), gw.recv()).await {
        if matches!(f, CoreFrame::PlayBegin { .. } | CoreFrame::Play { .. }) {
            leaked_wake_play = true;
        }
    }
    assert!(
        !leaked_wake_play,
        "wake word during S2S must not trigger a half-duplex wake ack play"
    );

    // 2. External media playback starting on dot2-d (any caller: console, resume, schedule)
    //    must auto-exit S2S WITHOUT stopping the newly started music.
    let search_ctx = hm_core::tool::ToolCtx::new(
        "s2s-media-search",
        "s2s-media",
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .with_provenance(Some("dot2-d".into()), None);
    let found = state
        .registry
        .call("music.search", json!({ "query": "晚风" }), &search_ctx)
        .await;
    assert_eq!(found.status, hm_core::tool::ToolStatus::Completed);
    let state_c = state.clone();
    let play_task = tokio::spawn(async move {
        state_c
            .registry
            .call(
                "music.play",
                json!({ "source": "library", "id": "t01" }),
                &search_ctx,
            )
            .await
    });

    let mut media_task_id: Option<String> = None;
    let mut saw_media_stop = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(150), gw.recv()).await {
            match f {
                CoreFrame::PlayBegin {
                    task_id, channel, ..
                } if channel.as_deref() == Some("media") => {
                    media_task_id = Some(task_id.clone());
                    gw.send(&GatewayFrame::PlayReceipt {
                        task_id: task_id.clone(),
                        stage: "accepted".into(),
                        detail: None,
                        ts: hm_core::id::now_ms(),
                    })
                    .await;
                    gw.send(&GatewayFrame::PlayReceipt {
                        task_id,
                        stage: "streaming".into(),
                        detail: None,
                        ts: hm_core::id::now_ms(),
                    })
                    .await;
                }
                CoreFrame::Stop { task_id, .. } => {
                    if media_task_id.as_deref() == Some(task_id.as_str()) {
                        saw_media_stop = true;
                    }
                }
                _ => {}
            }
        }
        if media_task_id.is_some() && !state.voice.is_s2s_active("dot2-d") {
            break;
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), play_task).await;
    assert!(media_task_id.is_some(), "expected media PlayBegin");
    assert!(
        !state.voice.is_s2s_active("dot2-d"),
        "external media start must auto-exit S2S"
    );
    assert!(
        !saw_media_stop,
        "S2S exit on media_started must NOT stop the newly started music"
    );
}

#[tokio::test]
async fn s2s_multi_device_isolation_zero_cross_talk() {
    let mock_s2s = spawn_mock_s2s_server().await;
    let state = AppState::with_overrides(
        Arc::new(hm_core::store::Store::open_in_memory().unwrap()),
        PathBuf::from("./data-test"),
        MockInject::default(),
        Some(Arc::new(FakeLlm::new(vec![]))),
        Some(Arc::new(MockTts::default())),
        None,
        None,
    );
    state.store.allow_loopback_public_for_test();
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = gw_listener.local_addr().unwrap().port();
    drop(gw_listener);
    state.start_gateway_listener(([127, 0, 0, 1], gw_port).into());
    tokio::time::sleep(Duration::from_millis(50)).await;
    let gw = TestGateway::connect_devices(gw_port, &["dot2-a", "dot2-b"]).await;
    let app = hm_core::api::router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 120
        }))
        .send()
        .await
        .unwrap();

    for dev in ["dot2-a", "dot2-b"] {
        gw.send(&GatewayFrame::ModeReport {
            device: dev.into(),
            duplex: DuplexState {
                capability: "full".into(),
                requested: if dev == "dot2-a" { "full" } else { "half" }.into(),
                negotiated: if dev == "dot2-a" { "full" } else { "half" }.into(),
                effective: if dev == "dot2-a" { "full" } else { "half" }.into(),
            },
            aec: Default::default(),
        })
        .await;
    }
    tokio::time::sleep(Duration::from_millis(80)).await;

    let start_a = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-a/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start_a.status(), 200);
    assert!(state.voice.is_s2s_active("dot2-a"));
    assert!(!state.voice.is_s2s_active("dot2-b"));

    // Stream S2S output and barge-in: every frame must target dot2-a, NEVER dot2-b.
    // Sequenced (not fire-and-forget) so the assertion is deterministic under CI load.
    let pcm_out = base64::engine::general_purpose::STANDARD.encode(vec![2u8; 4800]);
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.started" }))
        .unwrap();
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.delta", "delta": pcm_out }))
        .unwrap();

    let mut a_play_task_id: Option<String> = None;
    let mut saw_a_stop = false;
    let mut saw_b_cross_talk = false;
    let mut barge_sent = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !(a_play_task_id.is_some() && saw_a_stop) {
        if let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(150), gw.recv()).await {
            match f {
                CoreFrame::PlayBegin {
                    device, task_id, ..
                } => {
                    if device == "dot2-a" {
                        a_play_task_id = Some(task_id);
                    } else if device == "dot2-b" {
                        saw_b_cross_talk = true;
                    }
                }
                CoreFrame::PlayChunk { .. } if a_play_task_id.is_some() && !barge_sent => {
                    barge_sent = true;
                    mock_s2s
                        .trigger_tx
                        .send(json!({
                            "type": "conversation.item.input_audio_transcription.started"
                        }))
                        .unwrap();
                }
                CoreFrame::Stop { .. } if a_play_task_id.is_some() => {
                    saw_a_stop = true;
                }
                CoreFrame::ModeSet {
                    device,
                    duplex_requested,
                } if device == "dot2-b" && duplex_requested == "full" => {
                    saw_b_cross_talk = true;
                }
                _ => {}
            }
        }
    }
    assert!(
        a_play_task_id.is_some(),
        "dot2-a must receive the S2S PlayBegin"
    );
    assert!(saw_a_stop, "dot2-a must receive the barge-in Stop");
    assert!(
        !saw_b_cross_talk,
        "dot2-b must have zero cross-talk from dot2-a S2S session"
    );

    // Offline status on dot2-a closes dot2-a S2S cleanly.
    gw.send(&GatewayFrame::DeviceStatus {
        device: "dot2-a".into(),
        online: false,
        reason: "control_lost".into(),
        descriptor: None,
        northbound: None,
    })
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && state.voice.is_s2s_active("dot2-a") {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(!state.voice.is_s2s_active("dot2-a"));
}

#[tokio::test]
async fn s2s_config_export_import_roundtrip_and_factory_reset_stops_s2s() {
    let mock_s2s = spawn_mock_s2s_server().await;
    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let client = reqwest::Client::new();

    let put_resp = client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 90,
            "api_key": "sk-test-rt-secret"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), 200);

    let exported: Value = client
        .post(format!("{base}/api/v0/config/export?secrets=1"))
        .header("X-HM-Confirm-Secrets", "EXPORT_SECRETS")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exported["realtime"]["enabled"], true);
    assert_eq!(exported["realtime"]["provider"], "local");
    assert_eq!(exported["realtime"]["idle_timeout_secs"], 90);
    assert_eq!(exported["secrets"]["realtime.api_key"], "sk-test-rt-secret");

    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "full".into(),
            negotiated: "full".into(),
            effective: "full".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let start_resp = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start_resp.status(), 200);
    assert!(state.voice.is_s2s_active("dot2-d"));

    // Factory reset must stop active S2S and clear realtime config.
    let reset_resp = client
        .post(format!("{base}/api/v0/system/factory-reset"))
        .json(&json!({ "confirm": "FACTORY_RESET", "include_secrets": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(reset_resp.status(), 200);
    assert!(
        !state.voice.is_s2s_active("dot2-d"),
        "factory reset must stop all active S2S sessions"
    );

    let after_reset: Value = client
        .get(format!("{base}/api/v0/config/services/realtime"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_reset["enabled"], false);
    assert_eq!(after_reset["dedicated_api_key_set"], false);

    // Import exported backup -> restores realtime config + secret!
    let import_resp = client
        .post(format!("{base}/api/v0/config/import"))
        .json(&json!({
            "realtime": exported["realtime"],
            "secrets": { "realtime.api_key": exported["secrets"]["realtime.api_key"] }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(import_resp.status(), 200);

    let restored: Value = client
        .get(format!("{base}/api/v0/config/services/realtime"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored["enabled"], true);
    assert_eq!(restored["provider"], "local");
    assert_eq!(restored["endpoint"], mock_s2s.url);
    assert_eq!(restored["idle_timeout_secs"], 90);
    assert_eq!(restored["dedicated_api_key_set"], true);
}

#[tokio::test]
async fn s2s_routes_enforce_auth_for_unauthenticated_lan_peers() {
    async fn fake_lan_peer(
        mut req: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "192.168.1.9:54321".parse::<SocketAddr>().unwrap(),
        ));
        next.run(req).await
    }

    let state = AppState::with_overrides(
        Arc::new(hm_core::store::Store::open_in_memory().unwrap()),
        PathBuf::from("./data-test"),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );
    let _token = state
        .auth
        .provision("test")
        .expect("provision household token");
    let app = hm_core::api::router(state.clone()).layer(axum::middleware::from_fn(fake_lan_peer));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    for (method, path) in [
        ("GET", "/api/v0/config/services/realtime"),
        ("PUT", "/api/v0/config/services/realtime"),
        ("POST", "/api/v0/config/services/realtime/test"),
        ("POST", "/api/v0/voice/s2s/dot2-d/start"),
        ("POST", "/api/v0/voice/s2s/dot2-d/stop"),
    ] {
        let req = match method {
            "GET" => client.get(format!("{base}{path}")),
            "PUT" => client.put(format!("{base}{path}")).json(&json!({})),
            _ => client.post(format!("{base}{path}")),
        };
        let resp = req.send().await.unwrap();
        assert_eq!(
            resp.status(),
            401,
            "unauthenticated LAN {method} {path} must be rejected with 401"
        );
    }
}

#[tokio::test]
async fn s2s_started_while_music_plays_is_not_killed_by_the_stopped_music() {
    let mock_s2s = spawn_mock_s2s_server().await;
    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let fake_music = common::spawn_fake_music().await;
    common::configure_music(&state.store, &fake_music, true, false, true, true);
    let client = reqwest::Client::new();

    client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 120
        }))
        .send()
        .await
        .unwrap();
    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "half".into(),
            negotiated: "half".into(),
            effective: "full".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Music is already playing on dot2-d BEFORE S2S starts.
    let ctx = hm_core::tool::ToolCtx::new(
        "s2s-pre-music",
        "s2s-pre-music",
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .with_provenance(Some("dot2-d".into()), None);
    let found = state
        .registry
        .call("music.search", json!({ "query": "晚风" }), &ctx)
        .await;
    assert_eq!(found.status, hm_core::tool::ToolStatus::Completed);
    let state_c = state.clone();
    let play_task = tokio::spawn(async move {
        state_c
            .registry
            .call(
                "music.play",
                json!({ "source": "library", "id": "t01" }),
                &ctx,
            )
            .await
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut media_play_seen = false;
    while tokio::time::Instant::now() < deadline && !media_play_seen {
        if let Ok(Some(CoreFrame::PlayBegin {
            task_id, channel, ..
        })) = tokio::time::timeout(Duration::from_millis(150), gw.recv()).await
        {
            if channel.as_deref() == Some("media") {
                media_play_seen = true;
                for stage in ["accepted", "streaming"] {
                    gw.send(&GatewayFrame::PlayReceipt {
                        task_id: task_id.clone(),
                        stage: stage.into(),
                        detail: None,
                        ts: hm_core::id::now_ms(),
                    })
                    .await;
                }
            }
        }
    }
    assert!(media_play_seen, "music must be playing before S2S starts");
    let _ = tokio::time::timeout(Duration::from_secs(3), play_task).await;

    // Start S2S while the music is still registered (its stop receipt never arrives in
    // this test, exactly like a slow speaker): S2S must survive well past the first
    // watchdog ticks instead of closing itself with `media_started`.
    let base_c = base.clone();
    let start_task = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!("{base_c}/api/v0/voice/s2s/dot2-d/start"))
            .send()
            .await
            .unwrap()
            .status()
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline && !start_task.is_finished() {
        if let Ok(Some(CoreFrame::ModeSet {
            device,
            duplex_requested,
        })) = tokio::time::timeout(Duration::from_millis(100), gw.recv()).await
        {
            if device == "dot2-d" && duplex_requested == "full" {
                gw.send(&GatewayFrame::ModeReport {
                    device: "dot2-d".into(),
                    duplex: DuplexState {
                        capability: "full".into(),
                        requested: "full".into(),
                        negotiated: "full".into(),
                        effective: "full".into(),
                    },
                    aec: Default::default(),
                })
                .await;
            }
        }
    }
    assert_eq!(start_task.await.unwrap(), 200);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(
        state.voice.is_s2s_active("dot2-d"),
        "S2S started over already-playing (and just stopped) music must stay active"
    );
}

// ── Phase 1: Barge-in late-delta drop & Echo-Aware S2S Uplink Gate ───────────

fn tone_chunk(seq: u64, amp: i16, vad: Option<bool>, echo_gated: Option<bool>) -> GatewayFrame {
    let pcm: Vec<u8> = (0..1280).flat_map(|_| amp.to_le_bytes()).collect();
    GatewayFrame::AudioChunk {
        device: "dot2-d".into(),
        origin: Default::default(),
        seq,
        ts: seq * 80,
        format: "s16le".into(),
        sample_rate: 16000,
        channels: 1,
        layout: "mono".into(),
        pcm_b64: base64::engine::general_purpose::STANDARD.encode(pcm),
        vad_speech: vad,
        vad_prob: None,
        echo_gated,
    }
}

async fn start_local_s2s_on_dot2d(base: &str, gw: &TestGateway, s2s_url: &str) {
    let client = reqwest::Client::new();
    let put = client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": s2s_url,
            "idle_timeout_secs": 120
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), 200);

    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "half".into(),
            negotiated: "half".into(),
            effective: "half".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let base_c = base.to_string();
    let start_task = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!("{base_c}/api/v0/voice/s2s/dot2-d/start"))
            .send()
            .await
            .unwrap()
            .status()
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !start_task.is_finished() {
        if let Ok(Some(CoreFrame::ModeSet {
            device,
            duplex_requested,
        })) = tokio::time::timeout(Duration::from_millis(100), gw.recv()).await
        {
            if device == "dot2-d" && duplex_requested == "full" {
                gw.send(&GatewayFrame::ModeReport {
                    device: "dot2-d".into(),
                    duplex: DuplexState {
                        capability: "full".into(),
                        requested: "full".into(),
                        negotiated: "full".into(),
                        effective: "full".into(),
                    },
                    aec: Default::default(),
                })
                .await;
            }
        }
    }
    assert_eq!(start_task.await.unwrap(), 200);
}

#[tokio::test]
async fn s2s_barge_in_drops_late_in_flight_audio_deltas_until_next_start() {
    let mock_s2s = spawn_mock_s2s_server().await;
    let (base, _state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    start_local_s2s_on_dot2d(&base, &gw, &mock_s2s.url).await;

    let pcm_delta = base64::engine::general_purpose::STANDARD.encode(vec![42u8; 4800]);
    // 1. Assistant begins speaking and sends first delta -> PlayBegin #1.
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.started" }))
        .unwrap();
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.delta", "delta": pcm_delta }))
        .unwrap();

    let mut saw_first_begin = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_first_begin {
        if let Ok(Some(CoreFrame::PlayBegin { .. })) =
            tokio::time::timeout(Duration::from_millis(100), gw.recv()).await
        {
            saw_first_begin = true;
        }
    }
    assert!(
        saw_first_begin,
        "initial assistant audio must open PlayBegin"
    );

    // 2. User barges in -> Core emits Stop and activates drop_deltas_until_next_start.
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "conversation.item.input_audio_transcription.started" }))
        .unwrap();
    let mut saw_stop = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_stop {
        if let Ok(Some(CoreFrame::Stop { .. })) =
            tokio::time::timeout(Duration::from_millis(100), gw.recv()).await
        {
            saw_stop = true;
        }
    }
    assert!(saw_stop, "UserSpeechStarted must flush local speaker");

    // 3. Late in-flight deltas from the interrupted response arrive -> MUST NOT re-open PlayBegin!
    for _ in 0..3 {
        mock_s2s
            .trigger_tx
            .send(json!({ "type": "response.output_audio.delta", "delta": pcm_delta }))
            .unwrap();
    }
    let mut leaked_begin = false;
    while let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(300), gw.recv()).await {
        if matches!(f, CoreFrame::PlayBegin { .. } | CoreFrame::PlayChunk { .. }) {
            leaked_begin = true;
        }
    }
    assert!(
        !leaked_begin,
        "late in-flight AssistantAudioDelta after UserSpeechStarted must be dropped, never re-open playback"
    );

    // 4. Next response starts cleanly with AssistantAudioStarted -> PlayBegin #2 opens!
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.started" }))
        .unwrap();
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.delta", "delta": pcm_delta }))
        .unwrap();
    let mut saw_second_begin = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_second_begin {
        if let Ok(Some(CoreFrame::PlayBegin { .. })) =
            tokio::time::timeout(Duration::from_millis(100), gw.recv()).await
        {
            saw_second_begin = true;
        }
    }
    assert!(
        saw_second_begin,
        "new response after AssistantAudioStarted must resume playback normally"
    );
}

#[tokio::test]
async fn s2s_echo_gated_blocks_residual_and_opens_immediately_on_double_talk() {
    let mock_s2s = spawn_mock_s2s_server().await;
    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    start_local_s2s_on_dot2d(&base, &gw, &mock_s2s.url).await;

    // Wait for session.created so the 20 ms pacer is active.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if *mock_s2s.received_audio_frames.lock().unwrap() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // 1. Prime non-zero PCM while open (`echo_gated = Some(false)`), then transition
    //    `Some(false) -> Some(true)` and verify `GateSilence` immediately drains any
    //    already-queued PCM so subsequent gated frames emit pure silence.
    for seq in 1..=3 {
        gw.send(&tone_chunk(seq, 3500, Some(true), Some(false)))
            .await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    while tokio::time::Instant::now() < deadline {
        if mock_s2s
            .received_audio_peaks
            .lock()
            .unwrap()
            .iter()
            .any(|&p| p >= 3000)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Transition to gated: send 6 loud echo blocks (480 ms) marked `echo_gated = Some(true)`.
    for seq in 4..=9 {
        gw.send(&tone_chunk(seq, 3000, Some(true), Some(true)))
            .await;
        if seq == 4 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            mock_s2s.received_audio_peaks.lock().unwrap().clear();
        } else {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    let gated_peaks = mock_s2s.received_audio_peaks.lock().unwrap().clone();
    assert!(
        !gated_peaks.is_empty(),
        "pacer must keep emitting silence frames"
    );
    assert!(
        gated_peaks.iter().all(|&p| p == 0),
        "echo_gated=true must drain queued PCM via GateSilence and never leak echo: peaks={gated_peaks:?}"
    );
    let snap = state.voice.s2s_snapshot_for("dot2-d");
    assert_eq!(snap["echo"]["gated_blocks"], 6, "{snap}");

    // 2. Confirmed double-talk opens gate (`echo_gated = Some(false)`) with amplitude 4500.
    //    Must arrive at mock S2S immediately without waiting through any gated backlog.
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    for seq in 10..=12 {
        gw.send(&tone_chunk(seq, 4500, Some(true), Some(false)))
            .await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut saw_speech = false;
    while tokio::time::Instant::now() < deadline {
        if mock_s2s
            .received_audio_peaks
            .lock()
            .unwrap()
            .iter()
            .any(|&p| p >= 4000)
        {
            saw_speech = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_speech,
        "echo_gated=false must stream user speech immediately with zero backlog: peaks={:?}",
        mock_s2s.received_audio_peaks.lock().unwrap()
    );

    // 3. Active playback + barge-in (`UserSpeechStarted`) + Gateway `EchoHealth("unknown")`
    //    (emitted on `on_dac_drop()` right after Stop) + late `AssistantAudioDone` must NOT
    //    chop `echo_gated: Some(false)` barge-in speech.
    let pcm_delta = base64::engine::general_purpose::STANDARD.encode(vec![42u8; 4800]);
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.started" }))
        .unwrap();
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.delta", "delta": pcm_delta }))
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(CoreFrame::PlayBegin { .. })) =
            tokio::time::timeout(Duration::from_millis(100), gw.recv()).await
        {
            break;
        }
    }
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "conversation.item.input_audio_transcription.started" }))
        .unwrap();
    let mut stopped_task_id: Option<String> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(CoreFrame::Stop { task_id, .. })) =
            tokio::time::timeout(Duration::from_millis(100), gw.recv()).await
        {
            stopped_task_id = Some(task_id);
            break;
        }
    }
    let stopped_task_id = stopped_task_id.expect("Stop frame sent on barge-in");
    gw.send(&GatewayFrame::EchoHealth {
        device: "dot2-d".into(),
        health: "unknown".into(),
        degraded_ms: 0,
        reason: Some("idle_unlocked".into()),
    })
    .await;
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.done" }))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    for seq in 14..=16 {
        gw.send(&tone_chunk(seq, 5200, Some(true), Some(false)))
            .await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut saw_post_barge_speech = false;
    while tokio::time::Instant::now() < deadline {
        if mock_s2s
            .received_audio_peaks
            .lock()
            .unwrap()
            .iter()
            .any(|&p| p >= 5000)
        {
            saw_post_barge_speech = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_post_barge_speech,
        "EchoHealth(unknown) after Stop + late AssistantAudioDone must not gate barge-in speech: peaks={:?}",
        mock_s2s.received_audio_peaks.lock().unwrap()
    );

    // Confirm StopReceipt so hub_live.voice transitions cleanly back to idle for step 4.
    gw.send(&GatewayFrame::StopReceipt {
        task_id: stopped_task_id,
        stage: "stopped".into(),
        detail: None,
        played_ms: Some(80),
        consumed_ms: None,
        progress_basis: None,
    })
    .await;
    // Send one post-stop chunk so `hub_live.voice: true -> false` arms the 350 ms
    // post-play ALSA/reverb guard, then wait past the guard tail so device is truly idle.
    tokio::time::sleep(Duration::from_millis(40)).await;
    gw.send(&tone_chunk(17, 0, Some(false), None)).await;
    // 4. Legacy gateway fallback (`echo_gated = None`): idle with EchoHealth("unknown")
    //    must stay open, while EchoHealth("degraded") must fail closed.
    tokio::time::sleep(Duration::from_millis(400)).await;
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    for seq in 18..=20 {
        gw.send(&tone_chunk(seq, 6100, Some(true), None)).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut saw_legacy_idle = false;
    while tokio::time::Instant::now() < deadline {
        if mock_s2s
            .received_audio_peaks
            .lock()
            .unwrap()
            .iter()
            .any(|&p| p >= 6000)
        {
            saw_legacy_idle = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_legacy_idle,
        "legacy echo_gated=None while idle with EchoHealth(unknown) must stay open: peaks={:?}",
        mock_s2s.received_audio_peaks.lock().unwrap()
    );

    gw.send(&GatewayFrame::EchoHealth {
        device: "dot2-d".into(),
        health: "degraded".into(),
        degraded_ms: 80,
        reason: Some("ref_unlocked".into()),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    for seq in 21..=25 {
        gw.send(&tone_chunk(seq, 6500, Some(true), None)).await;
        if seq == 21 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            mock_s2s.received_audio_peaks.lock().unwrap().clear();
        } else {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let degraded_peaks = mock_s2s.received_audio_peaks.lock().unwrap().clone();
    assert!(
        !degraded_peaks.is_empty() && degraded_peaks.iter().all(|&p| p == 0),
        "legacy echo_gated=None with EchoHealth(degraded) must fail closed: peaks={degraded_peaks:?}"
    );
}

#[tokio::test]
async fn duplex_reading_tool_truth_and_lan_guard() {
    use hm_core::execution::Authority;
    use hm_core::tool::{Evidence, ToolCtx, ToolStatus};
    use std::sync::atomic::AtomicBool;

    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let mock_s2s = spawn_mock_s2s_server().await;
    let client = reqwest::Client::new();

    // Wait until Hello registers dot2-d on the hub (NO ModeReport yet).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if state.hub.online_device_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state.hub.online_device_count() > 0);

    assert!(
        state
            .registry
            .names()
            .iter()
            .any(|n| n == "system.duplex_reading"),
        "system.duplex_reading must be registered in production tool registry"
    );

    // 1. Before any ModeReport arrives, VoicePipeline reports effective="unknown",
    //    duplex_report_seq=0. ModeReadTool MUST return Unknown / DUPLEX_NOT_REPORTED
    //    and never fabricate "半双工日常模式".
    let ctx = ToolCtx::new("t-read-1", "c-read-1", Arc::new(AtomicBool::new(false)))
        .with_provenance(Some("dot2-d".into()), None);
    let res = state
        .registry
        .call("system.duplex_reading", json!({}), &ctx)
        .await;
    assert_eq!(
        res.status,
        ToolStatus::Unknown,
        "unreported device: {res:?}"
    );
    assert_eq!(res.evidence, Evidence::Unknown);
    assert_eq!(
        res.error.as_ref().map(|e| e.code.as_str()),
        Some("DUPLEX_NOT_REPORTED")
    );

    // 2. After ModeReport(half, capability=full), returns DeviceConfirmed half-duplex.
    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "half".into(),
            negotiated: "half".into(),
            effective: "half".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    let res = state
        .registry
        .call("system.duplex_reading", json!({}), &ctx)
        .await;
    assert_eq!(res.status, ToolStatus::Completed, "half mode: {res:?}");
    assert_eq!(res.evidence, Evidence::DeviceConfirmed);
    let body = res.result.as_ref().expect("result payload");
    assert_eq!(body["effective"], "half");
    assert_eq!(body["capability"], "full");
    assert_eq!(body["s2s_active"], false);
    assert_eq!(
        res.fact.as_ref().and_then(|f| f.value.as_deref()),
        Some("半双工日常模式")
    );

    // 3. Configure & start S2S in full duplex -> reports full + s2s_active=true.
    let resp = client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 300
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "full".into(),
            negotiated: "full".into(),
            effective: "full".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    let start = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start.status(), 200);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let r = state
            .registry
            .call("system.duplex_reading", json!({}), &ctx)
            .await;
        if r.status == ToolStatus::Completed
            && r.result.as_ref().and_then(|v| v["s2s_state"].as_str()) == Some("active")
        {
            let v = r.result.unwrap();
            assert_eq!(v["effective"], "full");
            assert_eq!(v["s2s_active"], true);
            assert_eq!(v["s2s_state"], "active");
            assert_eq!(
                r.fact.as_ref().and_then(|f| f.value.as_deref()),
                Some("全双工实时聊天模式")
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for s2s active in duplex_reading"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // 4. Unauthenticated LAN-exempt call targeting the loopback speaker is denied.
    let lan_auth = Authority::anonymous(state.store.clone(), Some("lan-requester".into()))
        .unwrap()
        .with_lan_exempt(true);
    let lan_ctx = ToolCtx::new("t-read-lan", "c-read-lan", Arc::new(AtomicBool::new(false)))
        .with_authority(lan_auth)
        .with_provenance(Some("dot2-d".into()), None);
    let denied = state
        .registry
        .call(
            "system.duplex_reading",
            json!({ "device": "dot2-d" }),
            &lan_ctx,
        )
        .await;
    assert_eq!(denied.status, ToolStatus::Failed);
    assert_eq!(
        denied.error.as_ref().map(|e| e.code.as_str()),
        Some("PAIRING_REQUIRED")
    );
}

#[tokio::test]
async fn s2s_preroll_led_truth_and_close_echo_stats() {
    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let mock_s2s = spawn_mock_s2s_server().await;
    let client = reqwest::Client::new();

    let resp = client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 300
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "full".into(),
            negotiated: "full".into(),
            effective: "full".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Drain any initial boot frames so state transitions are unambiguous.
    while tokio::time::timeout(Duration::from_millis(40), gw.recv())
        .await
        .is_ok()
    {}

    async fn recv_assistant_state(gw: &TestGateway, want: &str) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(CoreFrame::AssistantState { state, .. })) =
                tokio::time::timeout(Duration::from_millis(80), gw.recv()).await
            {
                if state == want {
                    return true;
                }
            }
        }
        false
    }

    // --- Part A: Fast S2S start -> SessionReady ("listening") -> immediate stop ("idle") ---
    // Proves `SessionReady` updates `st.assistant_last` via `push_assistant_state` so an
    // immediate stop (before any periodic tick) still emits `"idle"` (no stuck LED or uplink).
    let start1 = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start1.status(), 200);
    assert!(
        recv_assistant_state(&gw, "listening").await,
        "SessionReady must emit AssistantState(listening) via push_assistant_state"
    );

    let stop1 = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/stop"))
        .send()
        .await
        .unwrap();
    assert_eq!(stop1.status(), 200);
    assert!(
        recv_assistant_state(&gw, "idle").await,
        "Immediate S2S stop right after SessionReady must emit AssistantState(idle)"
    );

    // Re-report full duplex for Part B (stop_s2s_session sends ModeSet half).
    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "full".into(),
            negotiated: "full".into(),
            effective: "full".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    while tokio::time::timeout(Duration::from_millis(40), gw.recv())
        .await
        .is_ok()
    {}

    // --- Part B: 2-block (160 ms) pre-roll + LED truth across AssistantAudioDone/PlayFinished ---
    let start2 = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start2.status(), 200);
    assert!(recv_assistant_state(&gw, "listening").await);

    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.started" }))
        .unwrap();
    let audio_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 640]);
    mock_s2s
        .trigger_tx
        .send(json!({
            "type": "response.output_audio.delta",
            "delta": audio_b64
        }))
        .unwrap();

    // Expect PlayBegin AND AssistantState("speaking").
    let mut play_id: Option<String> = None;
    let mut saw_speaking = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && (play_id.is_none() || !saw_speaking) {
        if let Ok(Some(frame)) = tokio::time::timeout(Duration::from_millis(80), gw.recv()).await {
            match frame {
                CoreFrame::PlayBegin { task_id, .. } => play_id = Some(task_id),
                CoreFrame::AssistantState { state, .. } if state == "speaking" => {
                    saw_speaking = true;
                }
                _ => {}
            }
        }
    }
    let play_id = play_id.expect("PlayBegin received for S2S reply");
    assert!(
        saw_speaking,
        "AssistantAudioStarted must emit speaking via push_assistant_state"
    );

    // Send 3 distinct echo-gated blocks while playback is active (1100, 2200, 3300).
    // Upstream must receive only silence while gated.
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    gw.send(&tone_chunk(1, 1100, Some(true), Some(true))).await;
    gw.send(&tone_chunk(2, 2200, Some(true), Some(true))).await;
    gw.send(&tone_chunk(3, 3300, Some(true), Some(true))).await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    {
        let gated_peaks = mock_s2s.received_audio_peaks.lock().unwrap().clone();
        assert!(
            gated_peaks.iter().all(|&p| p == 0),
            "gated playback blocks must not leak upstream: {gated_peaks:?}"
        );
    }

    // Recover to open (`echo_gated = Some(false)`) on block 4 (4400): upstream must
    // receive 4400 immediately with ZERO pre-roll burst of the old gated blocks.
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    gw.send(&tone_chunk(4, 4400, Some(true), Some(false))).await;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    let mut nonzero_order: Vec<i16> = Vec::new();
    while tokio::time::Instant::now() < deadline {
        let peaks = mock_s2s.received_audio_peaks.lock().unwrap().clone();
        nonzero_order = peaks.into_iter().filter(|&p| p > 0).collect();
        if nonzero_order.contains(&4400) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        nonzero_order.contains(&4400),
        "recovered block 4400 must stream immediately, got {nonzero_order:?}"
    );
    for stale in [1100i16, 2200, 3300] {
        assert!(
            !nonzero_order.contains(&stale),
            "removed gate_preroll must NOT replay old gated block {stale}: {nonzero_order:?}"
        );
    }

    // Server finishes streaming (`response.output_audio.done`) BEFORE speaker finishes draining:
    // gateway gets PlayEnd, LED must STAY speaking (no premature listening).
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.done" }))
        .unwrap();
    let mut saw_play_end = false;
    let mut premature_listening = false;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(350);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(frame)) = tokio::time::timeout(Duration::from_millis(50), gw.recv()).await {
            match frame {
                CoreFrame::PlayEnd { task_id, .. } if task_id == play_id => saw_play_end = true,
                CoreFrame::AssistantState { state, .. } if state == "listening" => {
                    premature_listening = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_play_end, "AssistantAudioDone must send PlayEnd");
    assert!(
        !premature_listening,
        "LED must remain speaking until speaker PlayFinished arrives"
    );

    // Speaker finishes draining -> PlayFinished -> LED flips to listening cleanly with 0 stale rejects.
    gw.send(&GatewayFrame::PlayFinished {
        device: "dot2-d".into(),
        task_id: play_id,
        played_ms: 420,
        consumed_ms: Some(420),
        progress_basis: Some("dac_written".into()),
        ts: 12_000,
    })
    .await;
    assert!(
        recv_assistant_state(&gw, "listening").await,
        "PlayFinished must transition S2S LED from speaking back to listening"
    );

    // First post-PlayFinished chunk observes `hub_live.voice: true -> false` (arming the
    // 350 ms post-play guard tail); once the tail expires, send an idle un-gated block (5500).
    gw.send(&tone_chunk(5, 0, Some(false), Some(false))).await;
    tokio::time::sleep(Duration::from_millis(380)).await;
    gw.send(&tone_chunk(6, 5500, Some(true), Some(false))).await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Stop S2S -> AssistantState("idle") + s2s_session_closed voice event with echo stats.
    let stop2 = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/stop"))
        .send()
        .await
        .unwrap();
    assert_eq!(stop2.status(), 200);
    assert!(recv_assistant_state(&gw, "idle").await);

    let events = state.voice.recent(100);
    let stale_rejects: Vec<&Value> = events
        .iter()
        .filter(|e| e["kind"] == "stale_session_event_rejected")
        .collect();
    assert!(
        stale_rejects.is_empty(),
        "S2S PlayFinished must not produce stale_session_event_rejected: {stale_rejects:?}"
    );
    let closed_ev = events
        .iter()
        .find(|e| e["kind"] == "s2s_session_closed" && e["generation"] == 2)
        .expect("s2s_session_closed event recorded for generation 2");
    let echo = &closed_ev["echo"];
    assert!(
        echo["playing_blocks"].as_u64().unwrap_or(0) >= 4,
        "expected echo.playing_blocks >= 4, got {closed_ev}"
    );
    assert!(
        echo["idle_blocks"].as_u64().unwrap_or(0) >= 1,
        "expected echo.idle_blocks >= 1, got {closed_ev}"
    );
    assert!(
        echo["gated_blocks"].as_u64().unwrap_or(0) >= 3,
        "expected echo.gated_blocks >= 3, got {closed_ev}"
    );
    assert!(
        echo["double_talk_opens"].as_u64().unwrap_or(0) >= 1,
        "expected echo.double_talk_opens >= 1, got {closed_ev}"
    );
    assert_eq!(echo["degraded_blocks"].as_u64(), Some(0));
}

#[tokio::test]
async fn s2s_continuous_res_streaming_and_real_playback_guard_timing() {
    let (base, state, gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let mock_s2s = spawn_mock_s2s_server().await;
    let client = reqwest::Client::new();

    let resp = client
        .put(format!("{base}/api/v0/config/services/realtime"))
        .json(&json!({
            "enabled": true,
            "provider": "local",
            "endpoint": mock_s2s.url,
            "idle_timeout_secs": 300
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    gw.send(&GatewayFrame::ModeReport {
        device: "dot2-d".into(),
        duplex: DuplexState {
            capability: "full".into(),
            requested: "full".into(),
            negotiated: "full".into(),
            effective: "full".into(),
        },
        aec: Default::default(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let start = client
        .post(format!("{base}/api/v0/voice/s2s/dot2-d/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(start.status(), 200);
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Start assistant playback so `hub_live.voice == true`.
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.started" }))
        .unwrap();
    let audio_b64 = base64::engine::general_purpose::STANDARD.encode(vec![7u8; 4800]);
    mock_s2s
        .trigger_tx
        .send(json!({
            "type": "response.output_audio.delta",
            "delta": audio_b64
        }))
        .unwrap();

    let mut play_id: Option<String> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && play_id.is_none() {
        if let Ok(Some(CoreFrame::PlayBegin { task_id, .. })) =
            tokio::time::timeout(Duration::from_millis(80), gw.recv()).await
        {
            play_id = Some(task_id);
        }
    }
    let play_id = play_id.expect("PlayBegin received");

    // 1. Continuous RES streaming (`echo_gated: Some(false)` during healthy playback):
    //    every distinct speech block streams through immediately with zero gating.
    gw.send(&GatewayFrame::EchoHealth {
        device: "dot2-d".into(),
        health: "healthy".into(),
        degraded_ms: 0,
        reason: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    mock_s2s.received_audio_peaks.lock().unwrap().clear();

    for (idx, amp) in [(1u64, 1200i16), (2, 2400), (3, 3600), (4, 4800)] {
        gw.send(&tone_chunk(idx, amp, Some(true), Some(false)))
            .await;
        tokio::time::sleep(Duration::from_millis(85)).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(600);
    let mut seen_amps: Vec<i16> = Vec::new();
    while tokio::time::Instant::now() < deadline {
        seen_amps = mock_s2s
            .received_audio_peaks
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|&p| p > 0)
            .collect();
        if [1200, 2400, 3600, 4800]
            .iter()
            .all(|a| seen_amps.contains(a))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for amp in [1200i16, 2400, 3600, 4800] {
        assert!(
            seen_amps.contains(&amp),
            "continuous RES streaming must forward block amp={amp}, got {seen_amps:?}"
        );
    }
    let snap = state.voice.s2s_snapshot_for("dot2-d");
    assert_eq!(snap["echo"]["gated_blocks"], 0, "{snap}");
    assert_eq!(snap["echo"]["degraded_blocks"], 0, "{snap}");

    // 2. Degraded echo health during active playback sends GateSilence and recovers
    //    immediately without replaying any stale degraded audio.
    gw.send(&GatewayFrame::EchoHealth {
        device: "dot2-d".into(),
        health: "degraded".into(),
        degraded_ms: 80,
        reason: Some("ref_unlocked".into()),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    gw.send(&tone_chunk(5, 5100, Some(true), Some(false))).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    gw.send(&tone_chunk(6, 5200, Some(true), Some(false))).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    {
        let peaks = mock_s2s.received_audio_peaks.lock().unwrap().clone();
        assert!(
            peaks.iter().all(|&p| p == 0),
            "degraded EchoHealth must send GateSilence even if echo_gated=Some(false): {peaks:?}"
        );
    }

    gw.send(&GatewayFrame::EchoHealth {
        device: "dot2-d".into(),
        health: "healthy".into(),
        degraded_ms: 0,
        reason: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    gw.send(&tone_chunk(7, 5800, Some(true), Some(false))).await;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut rec_peaks: Vec<i16> = Vec::new();
    while tokio::time::Instant::now() < deadline {
        rec_peaks = mock_s2s
            .received_audio_peaks
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|&p| p > 0)
            .collect();
        if rec_peaks.contains(&5800) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        rec_peaks.contains(&5800),
        "recovery from degraded echo health must resume immediately: {rec_peaks:?}"
    );
    assert!(
        !rec_peaks.contains(&5100) && !rec_peaks.contains(&5200),
        "recovery must NOT replay stale gated/degraded blocks: {rec_peaks:?}"
    );

    // 3. Legacy `echo_gated: None` arms `playback_guard_until_ms` on `hub_live.voice: true -> false`
    //    (actual PlayFinished), NOT prematurely on cloud `AssistantAudioDone`.
    mock_s2s
        .trigger_tx
        .send(json!({ "type": "response.output_audio.done" }))
        .unwrap();
    // Wait > S2S_POST_PLAY_GUARD_MS (350 ms) while speaker is STILL playing (no PlayFinished yet).
    tokio::time::sleep(Duration::from_millis(420)).await;
    // Keep `last_playing_live == true` observed via a legacy chunk while still playing.
    gw.send(&tone_chunk(8, 6000, Some(true), None)).await;
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Now the physical speaker finishes draining -> `hub_live.voice` flips `true -> false`.
    gw.send(&GatewayFrame::PlayFinished {
        device: "dot2-d".into(),
        task_id: play_id,
        played_ms: 900,
        consumed_ms: Some(900),
        progress_basis: Some("dac_written".into()),
        ts: 15_000,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Immediately after PlayFinished (< 350 ms guard): legacy `echo_gated: None` MUST be gated!
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    gw.send(&tone_chunk(9, 6400, Some(true), None)).await;
    gw.send(&tone_chunk(10, 6500, Some(true), None)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    {
        let guard_peaks = mock_s2s.received_audio_peaks.lock().unwrap().clone();
        assert!(
            guard_peaks.iter().all(|&p| p == 0),
            "legacy echo_gated=None must be guarded for 350 ms AFTER PlayFinished (not early AssistantAudioDone): {guard_peaks:?}"
        );
    }

    // After the 350 ms post-PlayFinished guard expires, legacy `echo_gated: None` opens cleanly!
    tokio::time::sleep(Duration::from_millis(320)).await;
    mock_s2s.received_audio_peaks.lock().unwrap().clear();
    gw.send(&tone_chunk(11, 7200, Some(true), None)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut post_guard_open = false;
    while tokio::time::Instant::now() < deadline {
        if mock_s2s
            .received_audio_peaks
            .lock()
            .unwrap()
            .iter()
            .any(|&p| p >= 7000)
        {
            post_guard_open = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        post_guard_open,
        "legacy echo_gated=None must open after the 350 ms post-PlayFinished guard expires: peaks={:?}",
        mock_s2s.received_audio_peaks.lock().unwrap()
    );
}
