use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use futures::{SinkExt, StreamExt};
use open_cast_rx::sendspin::{
    decode_b64url_32, fragment_message, AudioChunkFrame, DecodedFrame, Defragmenter, JsonEnvelope,
    NoiseHandshakePayload, NoiseInitiatorHandshake, PskCategory, StaticKeypair, MSG_TYPE_JSON,
    SENTINEL_PSK,
};
use open_cast_rx::{
    AudioStreamPacket, CastProtocolKind, CastSink, CastStateFeedback, CastTimeSyncSample,
    HostLifecycleEvent, MonotonicClock, PauseReason, StdMonotonicClock, StopReason,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

use crate::api::{apply_config_import, router, AppState, ConfigImportBody};
use crate::config::{
    redacted_server_host, validate_sendspin_url, SendspinConfig, UnitAcousticProfile,
    SENDSPIN_KEYPAIR_SECRET, SENDSPIN_PSK_SECRET,
};
use crate::sendspin::HmSendspinSink;
use crate::store::Store;
use crate::tool::mocks::MockInject;
use crate::tool::music::downmix_interleaved_to_mono;

async fn connect_mock_gateway(
    hub: Arc<crate::gateway::DeviceHub>,
    dev_id: &'static str,
    pcm_samples_out: Arc<Mutex<Vec<i16>>>,
    plays_started: Arc<AtomicUsize>,
    play_ends: Arc<AtomicUsize>,
    stops_seen: Arc<AtomicUsize>,
    last_volume: Arc<Mutex<Option<f64>>>,
) {
    connect_mock_gateway_from(
        hub,
        dev_id,
        None,
        pcm_samples_out,
        plays_started,
        play_ends,
        stops_seen,
        last_volume,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn connect_mock_gateway_from(
    hub: Arc<crate::gateway::DeviceHub>,
    dev_id: &'static str,
    reported_peer: Option<SocketAddr>,
    pcm_samples_out: Arc<Mutex<Vec<i16>>>,
    plays_started: Arc<AtomicUsize>,
    play_ends: Arc<AtomicUsize>,
    stops_seen: Arc<AtomicUsize>,
    last_volume: Arc<Mutex<Option<f64>>>,
) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let h = hub.clone();
    tokio::spawn(async move {
        let (sock, _) = l.accept().await.unwrap();
        let _ = h
            .serve_connection_from(sock, Some(reported_peer.unwrap_or(addr)))
            .await;
    });
    let sock = TcpStream::connect(addr).await.unwrap();
    let (rd, mut wr) = sock.into_split();
    let hello = json!({
        "type": "hello",
        "protocol": 2,
        "min_protocol": 0,
        "gateway": format!("mock-{dev_id}"),
        "gateway_version": "2.6.4",
        "devices": [{
            "stable_id": dev_id,
            "model": "mock-r1",
            "capabilities": ["audio_out", "stop", "play_stream", "volume"],
            "audio_profile": "mock"
        }]
    });
    wr.write_all(format!("{hello}\n").as_bytes()).await.unwrap();
    let mut lines = BufReader::new(rd).lines();
    // Wait for HelloAck (line 1); any subsequent ModeSet is handled in the loop.
    let _ = lines.next_line().await.unwrap().unwrap();
    tokio::spawn(async move {
        let wr = Arc::new(Mutex::new(wr));
        let mut current_tid = String::new();
        let mut sent_streaming = false;
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match v["type"].as_str() {
                Some("play_begin") => {
                    current_tid = v["task_id"].as_str().unwrap_or("").to_string();
                    sent_streaming = false;
                    plays_started.fetch_add(1, Ordering::SeqCst);
                    let ack = json!({"type":"play_receipt","task_id":current_tid,"stage":"accepted","ts":1});
                    let _ = wr
                        .lock()
                        .await
                        .write_all(format!("{ack}\n").as_bytes())
                        .await;
                }
                Some("play_chunk") => {
                    if let Some(b64) = v["audio_b64"].as_str() {
                        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) {
                            let samples: Vec<i16> = raw
                                .as_chunks::<2>()
                                .0
                                .iter()
                                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                                .collect();
                            pcm_samples_out.lock().await.extend_from_slice(&samples);
                        }
                    }
                    if !sent_streaming {
                        sent_streaming = true;
                        let st = json!({"type":"play_receipt","task_id":current_tid,"stage":"streaming","ts":2});
                        let _ = wr
                            .lock()
                            .await
                            .write_all(format!("{st}\n").as_bytes())
                            .await;
                    }
                }
                Some("play_end") => {
                    play_ends.fetch_add(1, Ordering::SeqCst);
                    let tid = v["task_id"].as_str().unwrap_or(&current_tid).to_string();
                    let fin = json!({"type":"play_finished","device":dev_id,"task_id":tid,"played_ms":80,"consumed_ms":80,"progress_basis":"consumed","ts":3});
                    let _ = wr
                        .lock()
                        .await
                        .write_all(format!("{fin}\n").as_bytes())
                        .await;
                }
                Some("stop") => {
                    stops_seen.fetch_add(1, Ordering::SeqCst);
                    let tid = v["task_id"].as_str().unwrap_or("");
                    let ack = json!({"type":"stop_receipt","task_id":tid,"stage":"device_confirmed","ts":4});
                    let _ = wr
                        .lock()
                        .await
                        .write_all(format!("{ack}\n").as_bytes())
                        .await;
                }
                Some("volume_set") => {
                    let tid = v["task_id"].as_str().unwrap_or("");
                    let val = v["value"].as_f64().unwrap_or(0.5);
                    *last_volume.lock().await = Some(val);
                    let ack = json!({"type":"volume_receipt","task_id":tid,"effective":val,"stage":"device_confirmed","ts":5});
                    let _ = wr
                        .lock()
                        .await
                        .write_all(format!("{ack}\n").as_bytes())
                        .await;
                }
                _ => {}
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
}

#[test]
fn stereo_to_mono_downmix_is_exact_and_overflow_safe() {
    assert!(downmix_interleaved_to_mono(&[100, 200], 0).is_empty());
    assert_eq!(
        downmix_interleaved_to_mono(&[100, -200, 300], 1),
        vec![100, -200, 300]
    );
    assert_eq!(
        downmix_interleaved_to_mono(&[1000, -1000, i16::MAX, i16::MAX, i16::MIN, i16::MIN], 2),
        vec![0, i16::MAX, i16::MIN]
    );
    assert_eq!(
        downmix_interleaved_to_mono(&[400, 800, 1200, 1600], 4),
        vec![1000]
    );
}

#[test]
fn sendspin_url_validation_enforces_lan_ssrf_and_self_port_blocks() {
    // Valid LAN WebSocket URLs.
    assert!(validate_sendspin_url("ws://192.168.1.168:8927/sendspin", false, 8930).is_ok());
    assert!(validate_sendspin_url("wss://music.local:8927/sendspin", false, 8930).is_ok());
    assert_eq!(
        redacted_server_host("ws://192.168.1.168:8927/sendspin"),
        "192.168.1.168:8927"
    );

    // Reject non-WS schemes, userinfo, query/fragment, public IP literals, IMDS.
    for bad in [
        "",
        "http://192.168.1.168:8927/sendspin",
        "file:///etc/passwd",
        "ws://user:pass@192.168.1.168:8927/sendspin",
        "ws://192.168.1.168:8927/sendspin?token=leak",
        "ws://8.8.8.8:8927/sendspin",
        "ws://169.254.169.254:8927/sendspin",
        "ws://[fe80::1]:8927/sendspin",
        "ws://127.0.0.1:8927/sendspin", // loopback forbidden when allow_loopback=false
    ] {
        assert!(
            validate_sendspin_url(bad, false, 8930).is_err(),
            "must reject {bad}"
        );
    }

    // With allow_loopback=true (tests), ephemeral loopback port is allowed,
    // but hm-core's own HTTP port is ALWAYS rejected.
    assert!(validate_sendspin_url("ws://127.0.0.1:8927/sendspin", true, 8930).is_ok());
    assert!(validate_sendspin_url("ws://127.0.0.1:8930/sendspin", true, 8930).is_err());
    assert!(validate_sendspin_url("ws://localhost:8930/sendspin", true, 8930).is_err());
}

#[tokio::test]
async fn sendspin_config_disabled_by_default_secret_clearing_and_auth_gate() {
    let dir = std::env::temp_dir().join(format!("hm-ss-cfg-{}", crate::id::now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let state = AppState::new(store.clone(), dir.clone(), MockInject::default(), None);

    // Disabled by default: zero network activity, psk_set=false.
    let initial = state.config.sendspin_status().unwrap();
    assert!(!initial.enabled);
    assert!(!initial.psk_set);
    assert!(initial.server_url.is_empty());
    let snap = state.sendspin.runtime_snapshot(&state);
    assert_eq!(snap["running"], false);
    assert_eq!(snap["connected"], false);

    // Enabling without server_url is rejected.
    assert!(state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: true,
                ..Default::default()
            },
            None,
            "test",
            8930,
        )
        .is_err());

    // Save valid LAN URL + write-only PSK: secret lives in vault only.
    let st1 = state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: false,
                server_url: "ws://192.168.1.50:8927/sendspin".into(),
                friendly_name: "Bedroom R1".into(),
                target_device: "r1-study".into(),
                unpaired_access: false,
                output_delay_ms: 40,
            },
            Some("super-secret-pairing-token"),
            "test",
            8930,
        )
        .unwrap();
    assert!(st1.psk_set);
    assert_eq!(st1.server_host, "192.168.1.50:8927");
    let raw_row = store.config_get("sendspin").unwrap().unwrap();
    assert!(!raw_row.contains("super-secret-pairing-token"));
    assert_eq!(
        store.secret_get(SENDSPIN_PSK_SECRET).unwrap().as_deref(),
        Some("super-secret-pairing-token")
    );

    // Changing server origin without passing a new PSK automatically clears old PSK.
    let st2 = state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: false,
                server_url: "ws://192.168.1.99:8927/sendspin".into(),
                friendly_name: "Bedroom R1".into(),
                target_device: "r1-study".into(),
                unpaired_access: true,
                output_delay_ms: 40,
            },
            None,
            "test",
            8930,
        )
        .unwrap();
    assert!(!st2.psk_set);
    assert!(store.secret_get(SENDSPIN_PSK_SECRET).unwrap().is_none());

    // Set PSK again, then disable + clear server_url -> PSK is deleted.
    let st3 = state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: false,
                server_url: "ws://192.168.1.99:8927/sendspin".into(),
                ..Default::default()
            },
            Some("second-secret-token"),
            "test",
            8930,
        )
        .unwrap();
    assert!(st3.psk_set);
    let st4 = state
        .config
        .save_sendspin_with_port(SendspinConfig::default(), None, "test", 8930)
        .unwrap();
    assert!(!st4.psk_set);
    assert!(store.secret_get(SENDSPIN_PSK_SECRET).unwrap().is_none());

    // Test (a): whitespace-only psk explicitly clears an existing stored secret.
    let st5 = state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: false,
                server_url: "ws://192.168.1.99:8927/sendspin".into(),
                ..Default::default()
            },
            Some("third-secret-token"),
            "test",
            8930,
        )
        .unwrap();
    assert!(st5.psk_set);
    let st6 = state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: false,
                server_url: "ws://192.168.1.99:8927/sendspin".into(),
                ..Default::default()
            },
            Some("   \t  "),
            "test",
            8930,
        )
        .unwrap();
    assert!(!st6.psk_set);
    assert!(store.secret_get(SENDSPIN_PSK_SECRET).unwrap().is_none());

    // Paired core: /api/v0/config/services/sendspin requires bearer token even under lan_gateway_exempt.
    let token = state.auth.provision("test-owner").unwrap();
    state.auth.set_lan_gateway_exempt(true).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = router(state.clone()).layer(axum::Extension(
        axum::extract::ConnectInfo::<SocketAddr>("192.168.1.20:54321".parse().unwrap()),
    ));
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    let client = reqwest::Client::new();

    let unauth = client
        .get(format!("http://{addr}/api/v0/config/services/sendspin"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);

    let authed = client
        .get(format!("http://{addr}/api/v0/config/services/sendspin"))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(authed.status().as_u16(), 200);
    let body: Value = authed.json().await.unwrap();
    assert_eq!(body["enabled"], false);
    assert_eq!(body["runtime"]["connected"], false);

    let status_resp = client
        .get(format!(
            "http://{addr}/api/v0/config/services/sendspin/status"
        ))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(status_resp.status().as_u16(), 200);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cast_sink_adapter_downmix_volume_cap_orthogonal_mute_and_barge_in_feedback() {
    let dir = std::env::temp_dir().join(format!("hm-ss-adapter-{}", crate::id::now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let state = AppState::new(store.clone(), dir.clone(), MockInject::default(), None);

    let pcm_out = Arc::new(Mutex::new(Vec::<i16>::new()));
    let plays = Arc::new(AtomicUsize::new(0));
    let ends = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let last_vol = Arc::new(Mutex::new(None));
    connect_mock_gateway(
        state.hub.clone(),
        "r1-study",
        pcm_out.clone(),
        plays.clone(),
        ends.clone(),
        stops.clone(),
        last_vol.clone(),
    )
    .await;

    // Configure per-unit volume_cap = 0.70 on r1-study.
    state
        .config
        .save_unit_acoustic_profile(
            "r1-study",
            UnitAcousticProfile {
                volume_cap: 0.70,
                ..Default::default()
            },
            "test",
        )
        .unwrap();

    let (feedback_tx, mut feedback_rx) = CastStateFeedback::channel(50, false, 0, 16);
    let clock = Arc::new(StdMonotonicClock::new());
    let sink = Arc::new(HmSendspinSink::new(
        "r1-study".into(),
        state.music.clone(),
        state.voice.clone(),
        feedback_tx,
        clock,
        50,
        false,
    ));

    // 1. Volume cap clamp + orthogonal mute.
    let (v1, m1) = sink.on_remote_volume(Some(95), None).await.unwrap();
    assert_eq!((v1, m1), (70, false));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!((last_vol.lock().await.unwrap() - 0.70).abs() < 0.01);

    let (v2, m2) = sink.on_remote_volume(None, Some(true)).await.unwrap();
    assert_eq!((v2, m2), (70, true));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!((last_vol.lock().await.unwrap() - 0.0).abs() < 0.001);

    // Changing volume while muted updates clamped target WITHOUT unmuting.
    let (v3, m3) = sink.on_remote_volume(Some(50), None).await.unwrap();
    assert_eq!((v3, m3), (50, true));
    assert!((last_vol.lock().await.unwrap() - 0.0).abs() < 0.001);

    // Unmuting restores the 50% level.
    let (v4, m4) = sink.on_remote_volume(None, Some(false)).await.unwrap();
    assert_eq!((v4, m4), (50, false));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!((last_vol.lock().await.unwrap() - 0.50).abs() < 0.01);

    // 2. Stereo 48 kHz PCM16 push -> mono downmix + 40 ms PlayChunk + PlayEnd.
    sink.on_stream_start(CastProtocolKind::Sendspin, 1, 48_000, 2, None)
        .await
        .unwrap();
    // 1920 stereo frames = 40 ms @ 48 kHz (L = +1000, R = +3000 => mono = +2000).
    let mut stereo = Vec::with_capacity(1920 * 2);
    for _ in 0..1920 {
        stereo.push(1000i16);
        stereo.push(3000i16);
    }
    sink.push_audio(AudioStreamPacket {
        stream_id: 1,
        sample_rate_hz: 48_000,
        channels: 2,
        samples: stereo,
        clock_anchor: None,
        end_of_stream: false,
    })
    .await
    .unwrap();
    sink.on_stream_end(1).await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if ends.load(Ordering::SeqCst) >= 1 && pcm_out.lock().await.len() >= 1920 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("gateway must receive downmixed PCM and PlayEnd");
    assert_eq!(plays.load(Ordering::SeqCst), 1);
    let captured = pcm_out.lock().await.clone();
    assert_eq!(captured.len(), 1920);
    assert!(captured.iter().all(|&s| s == 2000));

    // 3. Barge-in pause + trailing packets absorbed + resume + retreat under volume burst.
    sink.on_stream_start(CastProtocolKind::Sendspin, 2, 48_000, 2, None)
        .await
        .unwrap();
    sink.on_local_paused(PauseReason::VoiceTakeover);
    // Trailing in-flight packet during local pause must NOT fail the session.
    sink.push_audio(AudioStreamPacket {
        stream_id: 2,
        sample_rate_hz: 48_000,
        channels: 2,
        samples: vec![500, 500, 500, 500],
        clock_anchor: None,
        end_of_stream: false,
    })
    .await
    .unwrap();

    // Volume knob burst must never block or drop Retreat.
    for pct in 10..60 {
        sink.on_local_volume_changed(f64::from(pct) / 100.0);
    }
    sink.on_local_resumed();
    sink.on_local_stopped(StopReason::Retreat);

    let ev1 = feedback_rx.recv_lifecycle().await.unwrap();
    assert!(matches!(
        ev1,
        HostLifecycleEvent::LocalPaused {
            reason: PauseReason::VoiceTakeover,
            ..
        }
    ));
    let ev2 = feedback_rx.recv_lifecycle().await.unwrap();
    assert!(matches!(ev2, HostLifecycleEvent::LocalResumed { .. }));
    let ev3 = feedback_rx.recv_lifecycle().await.unwrap();
    assert!(matches!(
        ev3,
        HostLifecycleEvent::LocalStopped {
            reason: StopReason::Retreat,
            ..
        }
    ));

    // 4. Time-sync sample + defense-in-depth force_disconnected clears connected=false.
    sink.on_session_connected(CastProtocolKind::Sendspin, "Test MA")
        .await;
    sink.on_time_sync(CastTimeSyncSample {
        offset_us: 1234,
        uncertainty_us: 45,
        rtt_us: 800,
        synced: true,
    })
    .await;
    let t = sink.telemetry();
    assert!(t.connected);
    assert_eq!(t.time_sync.as_ref().unwrap().rtt_us, 800);
    sink.force_disconnected("forced_abort_test");
    assert!(!sink.telemetry().connected);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn sendspin_loopback_session_streams_audio_clamps_volume_syncs_clock_and_cancels_cleanly() {
    let dir = std::env::temp_dir().join(format!("hm-ss-e2e-{}", crate::id::now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(store.clone(), dir.clone(), MockInject::default(), None);

    let pcm_out = Arc::new(Mutex::new(Vec::<i16>::new()));
    let plays = Arc::new(AtomicUsize::new(0));
    let ends = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let last_vol = Arc::new(Mutex::new(None));
    connect_mock_gateway(
        state.hub.clone(),
        "r1-study",
        pcm_out.clone(),
        plays.clone(),
        ends.clone(),
        stops.clone(),
        last_vol.clone(),
    )
    .await;

    state
        .config
        .save_unit_acoustic_profile(
            "r1-study",
            UnitAcousticProfile {
                volume_cap: 0.70,
                ..Default::default()
            },
            "test",
        )
        .unwrap();

    // Start a real loopback Sendspin v1 Noise_KKpsk2 mock server.
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    let saw_clamped_vol = Arc::new(AtomicBool::new(false));
    let saw_pause_cmd = Arc::new(AtomicBool::new(false));
    let saw_play_cmd = Arc::new(AtomicBool::new(false));
    let saw_stop_cmd = Arc::new(AtomicBool::new(false));
    let saw_goodbye = Arc::new(AtomicBool::new(false));

    let srv_clamped = saw_clamped_vol.clone();
    let srv_pause = saw_pause_cmd.clone();
    let srv_play = saw_play_cmd.clone();
    let srv_stop = saw_stop_cmd.clone();
    let srv_goodbye = saw_goodbye.clone();
    tokio::spawn(async move {
        let Ok((tcp, _)) = ws_listener.accept().await else {
            return;
        };
        let mut ws = accept_async(tcp).await.unwrap();
        let server_kp = StaticKeypair::generate().unwrap();
        let server_clock = StdMonotonicClock::new();

        // 1. client/init -> server/init -> Noise KKpsk2 handshake.
        let client_init_raw = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => t.as_bytes().to_vec(),
            other => panic!("expected client/init text, got {other:?}"),
        };
        let client_init = JsonEnvelope::parse_bytes(&client_init_raw).unwrap();
        let client_id = client_init.payload["client_id"].as_str().unwrap();
        let client_pub = decode_b64url_32(client_id).unwrap();

        let server_init = JsonEnvelope::new(
            "server/init",
            &json!({ "server_id": server_kp.id(), "version": 1 }),
        )
        .unwrap();
        let server_init_raw = server_init.to_bytes().unwrap();
        ws.send(Message::Text(
            String::from_utf8(server_init_raw.clone()).unwrap().into(),
        ))
        .await
        .unwrap();

        let mut prologue = Vec::new();
        prologue.extend_from_slice(&client_init_raw);
        prologue.extend_from_slice(&server_init_raw);
        let mut init = NoiseInitiatorHandshake::new(
            &server_kp,
            &client_pub,
            &prologue,
            SENTINEL_PSK,
            PskCategory::Sentinel,
        )
        .unwrap();
        let msg1 = init.build_msg1().unwrap();
        let msg1_env = JsonEnvelope::new(
            "noise/handshake",
            &NoiseHandshakePayload {
                data: URL_SAFE_NO_PAD.encode(&msg1),
            },
        )
        .unwrap();
        ws.send(Message::Text(
            String::from_utf8(msg1_env.to_bytes().unwrap())
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();

        let msg2_raw = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => t.as_bytes().to_vec(),
            other => panic!("expected noise msg2, got {other:?}"),
        };
        let msg2_env = JsonEnvelope::parse_bytes(&msg2_raw).unwrap();
        let msg2_bytes = URL_SAFE_NO_PAD
            .decode(msg2_env.payload["data"].as_str().unwrap())
            .unwrap();
        let mut noise = init.process_msg2_and_finish(&msg2_bytes).unwrap();
        let mut defrag = Defragmenter::default();

        async fn send_json(
            ws: &mut tokio_tungstenite::WebSocketStream<TcpStream>,
            noise: &mut open_cast_rx::sendspin::NoiseSession,
            env: JsonEnvelope,
        ) {
            let frames = fragment_message(MSG_TYPE_JSON, &env.to_bytes().unwrap()).unwrap();
            for pt in frames {
                let ct = noise.encrypt(&pt).unwrap();
                ws.send(Message::Binary(ct.into())).await.unwrap();
            }
        }

        // 2. server/hello -> receive client/hello -> send server/activate.
        send_json(
            &mut ws,
            &mut noise,
            JsonEnvelope::new("server/hello", &json!({ "name": "Mock MA" })).unwrap(),
        )
        .await;
        let ch_bin = match ws.next().await.unwrap().unwrap() {
            Message::Binary(b) => b,
            other => panic!("expected client/hello, got {other:?}"),
        };
        let DecodedFrame::Json(ch) = defrag
            .push_plaintext(&noise.decrypt(&ch_bin).unwrap())
            .unwrap()
            .unwrap()
        else {
            panic!("expected json client/hello");
        };
        assert_eq!(ch.msg_type, "client/hello");

        send_json(
            &mut ws,
            &mut noise,
            JsonEnvelope::new(
                "server/activate",
                &json!({
                    "activities": ["playback"],
                    "active_roles": ["player@v1", "metadata@v1", "controller@v1"]
                }),
            )
            .unwrap(),
        )
        .await;

        // 3. Answer initial 8 client/time messages until client/state arrives.
        let mut saw_state = false;
        while !saw_state {
            let bin = match ws.next().await.unwrap().unwrap() {
                Message::Binary(b) => b,
                other => panic!("expected binary, got {other:?}"),
            };
            let DecodedFrame::Json(env) = defrag
                .push_plaintext(&noise.decrypt(&bin).unwrap())
                .unwrap()
                .unwrap()
            else {
                panic!("expected json");
            };
            match env.msg_type.as_str() {
                "client/time" => {
                    let t1 = env.payload["client_transmitted"].as_i64().unwrap();
                    let now_srv = server_clock.now_us() as i64 + 100_000;
                    send_json(
                        &mut ws,
                        &mut noise,
                        JsonEnvelope::new(
                            "server/time",
                            &json!({
                                "client_transmitted": t1,
                                "server_received": now_srv + 50,
                                "server_transmitted": now_srv + 70,
                            }),
                        )
                        .unwrap(),
                    )
                    .await;
                }
                "client/state" => saw_state = true,
                _ => {}
            }
        }

        // 4. Send controller state + metadata + stream/start + 40 ms stereo PCM + volume=95 cmd.
        send_json(
            &mut ws,
            &mut noise,
            JsonEnvelope::new(
                "server/state",
                &json!({
                    "controller": {
                        "supported_commands": ["play", "pause", "stop"],
                        "volume": 50,
                        "muted": false
                    },
                    "metadata": {
                        "timestamp": server_clock.now_us() as i64,
                        "title": "Test Song",
                        "artist": "Test Artist"
                    }
                }),
            )
            .unwrap(),
        )
        .await;

        send_json(
            &mut ws,
            &mut noise,
            JsonEnvelope::new(
                "stream/start",
                &json!({
                    "player": {
                        "codec": "pcm",
                        "sample_rate": 48000,
                        "channels": 2,
                        "bit_depth": 16
                    }
                }),
            )
            .unwrap(),
        )
        .await;

        // Binary player audio chunk: 1920 stereo PCM16 frames (L=1000, R=2000 -> mono=1500).
        let mut pcm_bytes = Vec::with_capacity(1920 * 4);
        for _ in 0..1920 {
            pcm_bytes.extend_from_slice(&1000i16.to_le_bytes());
            pcm_bytes.extend_from_slice(&2000i16.to_le_bytes());
        }
        let audio = AudioChunkFrame {
            timestamp_us: server_clock.now_us() as i64 + 200_000,
            send_ahead_us: 100_000,
            encoded_audio: pcm_bytes,
        };
        let ct = noise.encrypt(&audio.encode()).unwrap();
        ws.send(Message::Binary(ct.into())).await.unwrap();

        // Ask client to set volume=95 (must clamp to 70 via r1-study's volume_cap=0.70).
        send_json(
            &mut ws,
            &mut noise,
            JsonEnvelope::new(
                "server/command",
                &json!({ "player": { "command": "volume", "volume": 95 } }),
            )
            .unwrap(),
        )
        .await;

        // Read client responses (clamped client/state, controller pause, client/goodbye).
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Binary(bin) = msg else {
                continue;
            };
            let Ok(pt) = noise.decrypt(&bin) else {
                break;
            };
            let Ok(Some(DecodedFrame::Json(env))) = defrag.push_plaintext(&pt) else {
                continue;
            };
            match env.msg_type.as_str() {
                "client/state" => {
                    if env.payload["player"]["volume"].as_u64() == Some(70) {
                        srv_clamped.store(true, Ordering::SeqCst);
                    }
                }
                "client/command" => match env.payload["controller"]["command"].as_str() {
                    Some("pause") => srv_pause.store(true, Ordering::SeqCst),
                    Some("play") => srv_play.store(true, Ordering::SeqCst),
                    Some("stop") => srv_stop.store(true, Ordering::SeqCst),
                    _ => {}
                },
                "client/goodbye" => {
                    srv_goodbye.store(true, Ordering::SeqCst);
                    break;
                }
                _ => {}
            }
        }
    });

    // Boot SendspinService and enable it pointing at the loopback mock server.
    state
        .sendspin
        .start_background(state.clone(), SocketAddr::from(([127, 0, 0, 1], 8930)));
    state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: true,
                server_url: format!("ws://{ws_addr}/sendspin"),
                friendly_name: "Study R1".into(),
                target_device: "r1-study".into(),
                unpaired_access: true,
                output_delay_ms: 0,
            },
            None,
            "test",
            8930,
        )
        .unwrap();
    state.sendspin.reconcile_config();

    // Wait for connected + time_sync + downmixed PCM + clamped volume.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = state.sendspin.runtime_snapshot(&state);
            let connected = snap["connected"].as_bool().unwrap_or(false);
            let synced = snap["time_sync"]["synced"].as_bool().unwrap_or(false);
            let got_audio = pcm_out.lock().await.len() >= 1920;
            if connected && synced && got_audio && saw_clamped_vol.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("sendspin loopback session must connect, sync clock, stream audio, and clamp volume");

    let snap = state.sendspin.runtime_snapshot(&state);
    assert_eq!(snap["connected"], true);
    assert_eq!(snap["peer_name"], "Mock MA");
    assert_eq!(snap["active_target"], "r1-study");
    assert_eq!(snap["current_title"], "Test Song");
    assert_eq!(snap["volume_pct"], 70);
    assert_eq!(snap["scheduled_sync"], false);
    assert!(store.secret_get(SENDSPIN_KEYPAIR_SECRET).unwrap().is_some());
    assert!(pcm_out.lock().await.iter().all(|&s| s == 1500));

    // Test (f): Voice wake takeover pause -> auto_resume_takeover_paused -> retreat
    // must reach the Sendspin server via controller@v1 (`pause`, `play`, `stop`).
    let paused = state.music.pause_now("r1-study", "wake_takeover");
    assert!(
        paused.is_some(),
        "active Sendspin session must pause on wake"
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while !saw_pause_cmd.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("wake_takeover pause must reach Sendspin server via controller@v1");

    state
        .music
        .auto_resume_takeover_paused("r1-study", "follow_window_closed")
        .await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !saw_play_cmd.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("voice_resume must reach Sendspin server via controller@v1 play");

    let stopped = state.music.stop_now("r1-study", "retreat");
    assert!(
        stopped.is_some(),
        "active/paused Sendspin session must stop on retreat"
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while !saw_stop_cmd.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("retreat must reach Sendspin server via controller@v1 stop");

    // Test (c): SendspinService::shutdown() sends client/goodbye and clears connected=false
    // even while sendspin.enabled remains true (process shutdown path in main.rs).
    state.sendspin.shutdown().await;

    tokio::time::timeout(Duration::from_secs(3), async {
        while !saw_goodbye.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("SendspinService::shutdown() must send client/goodbye");
    let snap_after = state.sendspin.runtime_snapshot(&state);
    assert_eq!(snap_after["connected"], false);
    assert_eq!(snap_after["running"], false);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn config_import_rejects_invalid_sendspin_atomically_without_mutating_earlier_sections() {
    let dir = std::env::temp_dir().join(format!("hm-ss-import-{}", crate::id::now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let state = AppState::new(store.clone(), dir.clone(), MockInject::default(), None);

    assert!(!state.config.dlna().unwrap().enabled);

    // Import bundles a valid `dlna` change alongside an invalid `sendspin` section
    // (enabled=true with public IP literal). Pre-validation must reject the whole
    // import before `dlna` is written.
    let body: ConfigImportBody = serde_json::from_value(json!({
        "dlna": { "enabled": true, "name_prefix": "ShouldNotApply" },
        "sendspin": { "enabled": true, "server_url": "ws://8.8.8.8:8927/sendspin" }
    }))
    .unwrap();
    let err = match apply_config_import(&state, body, "import").await {
        Err(e) => e,
        Ok(_) => panic!("invalid sendspin must reject import"),
    };
    assert!(
        err.1 .0["error"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .contains("sendspin"),
        "expected sendspin validation error, got: {:?}",
        err
    );
    let dlna_after = state.config.dlna().unwrap();
    assert!(
        !dlna_after.enabled && dlna_after.name_prefix.is_empty(),
        "earlier dlna section must remain untouched on failed import"
    );

    // Also reject a sendspin PSK without server_url before writing earlier sections.
    let body_bad_psk: ConfigImportBody = serde_json::from_value(json!({
        "dlna": { "enabled": true, "name_prefix": "StillMustNotApply" },
        "sendspin": { "enabled": false, "server_url": "" },
        "secrets": { "sendspin.psk": "orphan-secret" }
    }))
    .unwrap();
    assert!(apply_config_import(&state, body_bad_psk, "import")
        .await
        .is_err());
    assert!(!state.config.dlna().unwrap().enabled);
    assert!(store.secret_get(SENDSPIN_PSK_SECRET).unwrap().is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn multi_gateway_ambiguity_refuses_auto_bind_and_volume_stage_never_crosstalks() {
    let dir = std::env::temp_dir().join(format!("hm-ss-multi-{}", crate::id::now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(store.clone(), dir.clone(), MockInject::default(), None);
    let _ = state.auth.provision("test-owner").unwrap();
    state.auth.set_lan_gateway_exempt(true).unwrap();
    for (dev_id, peer) in [
        ("lan-a", "192.168.1.50:40000"),
        ("lan-b", "192.168.1.51:40000"),
    ] {
        connect_mock_gateway_from(
            state.hub.clone(),
            dev_id,
            Some(peer.parse().unwrap()),
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(Mutex::new(None)),
        )
        .await;
    }

    // With empty target_device and 2 non-loopback gateways, Sendspin must refuse
    // silent auto-binding and report the clear ambiguity error.
    state
        .sendspin
        .start_background(state.clone(), SocketAddr::from(([127, 0, 0, 1], 8930)));
    state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: true,
                server_url: "ws://127.0.0.1:8927/sendspin".into(),
                friendly_name: "Multi Test".into(),
                target_device: String::new(),
                unpaired_access: true,
                output_delay_ms: 0,
            },
            None,
            "test",
            8930,
        )
        .unwrap();
    state.sendspin.reconcile_config();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let snap = state.sendspin.runtime_snapshot(&state);
            if snap["last_error"]
                .as_str()
                .is_some_and(|e| e.contains("multiple online audio_out gateways"))
            {
                assert!(snap["active_target"].is_null());
                assert_eq!(snap["running"], false);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("2+ non-loopback gateways must refuse auto-bind with ambiguity error");

    // Now bind explicitly to `lan-a` (whose snapshot has volume = None initially) and
    // trigger a volume_set on sibling `lan-b` (0.85). Because `read_device_volume("lan-a")`
    // is None, `lan-b`'s VolumeStage MUST NOT cross-talk into `lan-a`'s Sendspin sink!
    state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: true,
                server_url: "ws://127.0.0.1:1/sendspin".into(),
                friendly_name: "Explicit A".into(),
                target_device: "lan-a".into(),
                unpaired_access: true,
                output_delay_ms: 0,
            },
            None,
            "test",
            8930,
        )
        .unwrap();
    state.sendspin.reconcile_config();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let snap = state.sendspin.runtime_snapshot(&state);
            if snap["active_target"].as_str() == Some("lan-a") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("explicit target_device must bind lan-a");

    let vol_before = state.sendspin.runtime_snapshot(&state)["volume_pct"].as_u64();
    assert_eq!(vol_before, Some(50));

    // Change volume on sibling `lan-b` to 0.85 -> triggers DeviceEvent::VolumeStage { effective: 0.85 }.
    state.voice.set_volume("lan-b", 0.85).unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    let vol_after = state.sendspin.runtime_snapshot(&state)["volume_pct"].as_u64();
    assert_eq!(
        vol_after,
        Some(50),
        "sibling gateway VolumeStage must never cross-talk into lan-a when lan-a has no volume"
    );

    state.sendspin.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn sendspin_psk_authenticated_noise_handshake_succeeds_with_configured_psk() {
    let dir = std::env::temp_dir().join(format!("hm-ss-psk-{}", crate::id::now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(store.clone(), dir.clone(), MockInject::default(), None);

    connect_mock_gateway(
        state.hub.clone(),
        "r1-psk",
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(Mutex::new(None)),
    )
    .await;

    let psk_bytes = [0x42u8; 32];
    let psk_b64 = open_cast_rx::sendspin::encode_b64url_32(&psk_bytes);

    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    let saw_goodbye = Arc::new(AtomicBool::new(false));
    let srv_goodbye = saw_goodbye.clone();

    tokio::spawn(async move {
        let Ok((tcp, _)) = ws_listener.accept().await else {
            return;
        };
        let mut ws = accept_async(tcp).await.unwrap();
        let server_kp = StaticKeypair::generate().unwrap();

        let client_init_raw = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => t.as_bytes().to_vec(),
            other => panic!("expected client/init, got {other:?}"),
        };
        let client_init = JsonEnvelope::parse_bytes(&client_init_raw).unwrap();
        let client_pub =
            decode_b64url_32(client_init.payload["client_id"].as_str().unwrap()).unwrap();

        let server_init = JsonEnvelope::new(
            "server/init",
            &json!({ "server_id": server_kp.id(), "version": 1 }),
        )
        .unwrap();
        let server_init_raw = server_init.to_bytes().unwrap();
        ws.send(Message::Text(
            String::from_utf8(server_init_raw.clone()).unwrap().into(),
        ))
        .await
        .unwrap();

        let mut prologue = Vec::new();
        prologue.extend_from_slice(&client_init_raw);
        prologue.extend_from_slice(&server_init_raw);

        // Authenticate using the configured Pairing PSK (NOT SENTINEL_PSK).
        let mut init = NoiseInitiatorHandshake::new(
            &server_kp,
            &client_pub,
            &prologue,
            psk_bytes,
            PskCategory::Pairing,
        )
        .unwrap();
        let msg1 = init.build_msg1().unwrap();
        let msg1_env = JsonEnvelope::new(
            "noise/handshake",
            &NoiseHandshakePayload {
                data: URL_SAFE_NO_PAD.encode(&msg1),
            },
        )
        .unwrap();
        ws.send(Message::Text(
            String::from_utf8(msg1_env.to_bytes().unwrap())
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();

        let msg2_raw = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => t.as_bytes().to_vec(),
            other => panic!("expected noise msg2, got {other:?}"),
        };
        let msg2_env = JsonEnvelope::parse_bytes(&msg2_raw).unwrap();
        let msg2_bytes = URL_SAFE_NO_PAD
            .decode(msg2_env.payload["data"].as_str().unwrap())
            .unwrap();
        let mut noise = init.process_msg2_and_finish(&msg2_bytes).unwrap();
        let mut defrag = Defragmenter::default();

        let send_json = |noise: &mut open_cast_rx::sendspin::NoiseSession, env: JsonEnvelope| {
            let frames = fragment_message(MSG_TYPE_JSON, &env.to_bytes().unwrap()).unwrap();
            frames
                .into_iter()
                .map(|pt| Message::Binary(noise.encrypt(&pt).unwrap().into()))
                .collect::<Vec<_>>()
        };

        for m in send_json(
            &mut noise,
            JsonEnvelope::new("server/hello", &json!({ "name": "PSK MA" })).unwrap(),
        ) {
            ws.send(m).await.unwrap();
        }
        // Consume client/hello and stay open until client/goodbye.
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Binary(bin) = msg else {
                continue;
            };
            let Ok(pt) = noise.decrypt(&bin) else {
                break;
            };
            let Ok(Some(DecodedFrame::Json(env))) = defrag.push_plaintext(&pt) else {
                continue;
            };
            if env.msg_type == "client/hello" {
                for m in send_json(
                    &mut noise,
                    JsonEnvelope::new(
                        "server/activate",
                        &json!({ "activities": ["playback"], "active_roles": ["player@v1"] }),
                    )
                    .unwrap(),
                ) {
                    ws.send(m).await.unwrap();
                }
            } else if env.msg_type == "client/goodbye" {
                srv_goodbye.store(true, Ordering::SeqCst);
                break;
            }
        }
    });

    state
        .sendspin
        .start_background(state.clone(), SocketAddr::from(([127, 0, 0, 1], 8930)));
    state
        .config
        .save_sendspin_with_port(
            SendspinConfig {
                enabled: true,
                server_url: format!("ws://{ws_addr}/sendspin"),
                friendly_name: "PSK R1".into(),
                target_device: "r1-psk".into(),
                unpaired_access: true,
                output_delay_ms: 0,
            },
            Some(&psk_b64),
            "test",
            8930,
        )
        .unwrap();
    state.sendspin.reconcile_config();

    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let snap = state.sendspin.runtime_snapshot(&state);
            if snap["connected"] == true && snap["peer_name"] == "PSK MA" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Sendspin client must complete PSK-authenticated Noise handshake using sendspin.psk");

    state.sendspin.shutdown().await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while !saw_goodbye.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("PSK session shutdown must send client/goodbye");

    let _ = std::fs::remove_dir_all(&dir);
}
